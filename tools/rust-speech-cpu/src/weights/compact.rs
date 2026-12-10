use super::{
    digest, expected_shapes, f32_values, hex,
    models::{self, ModelPins},
    sha256::Digest,
    storage_shape, validate_source_metadata, Error, Metadata, Reader, Tensor, TensorData, Weights,
};
use crate::{
    affine_bench::Fixture,
    kernels::matmul::{affine::AffineWeights, F32Weights, Q8Rows, Q8Weights},
};
use std::{collections::BTreeMap, sync::Arc};

const TABLE_PACKED_BYTES: usize = 508_594_394;
const RETAINED_BYTES: usize = 174_238_062;
const TYPES: [(&str, usize); 7] = [
    ("converter.sha256", 64),
    ("model_config.yaml", 161386),
    ("precision.txt", 41),
    ("source.txt", 0),
    ("tokenizer.model", 360916),
    ("tokenizer.vocab", 101024),
    ("vocab.txt", 46772),
];

fn sections(data: &[u8]) -> Result<([&[u8]; 3], &'static ModelPins), Error> {
    let mut r = Reader::new(data);
    if r.take(8)? != b"VCW7PK01" || r.u32()? != 1 || r.u32()? != 0 {
        return Err(Error::Header);
    }
    let sizes = [r.usize64()?, r.usize64()?, r.usize64()?];
    let hashes = [r.take(32)?, r.take(32)?, r.take(32)?];
    let table = hex(r.take(32)?);
    let model = models::MODELS
        .into_iter()
        .find(|m| m.compact_w7_table_sha256 == table)
        .ok_or(Error::Hash)?;
    if sizes
        != [
            model.compact_w7_metadata_bytes,
            RETAINED_BYTES,
            TABLE_PACKED_BYTES,
        ]
    {
        return Err(Error::Bounds);
    }
    let parts = [r.take(sizes[0])?, r.take(sizes[1])?, r.take(sizes[2])?];
    if !r.done() || parts.iter().zip(hashes).any(|(x, h)| digest(x) != h) {
        return Err(Error::Hash);
    }
    Ok((parts, model))
}

fn load_metadata(bytes: &[u8], model: &ModelPins) -> Result<Metadata, Error> {
    let mut r = Reader::new(bytes);
    if r.u32()? as usize != TYPES.len() {
        return Err(Error::Metadata);
    }
    let mut result = BTreeMap::new();
    for (name, size) in TYPES {
        let size = if name == "source.txt" {
            model.source_txt.len()
        } else {
            size
        };
        if r.u16()? as usize != name.len()
            || r.usize64()? != size
            || r.take(name.len())? != name.as_bytes()
        {
            return Err(Error::Metadata);
        }
        result.insert(name.to_owned(), r.take(size)?.to_vec());
    }
    if !r.done() {
        return Err(Error::Metadata);
    }
    validate_source_metadata(&result)?;
    if result.get("source.txt").map(Vec::as_slice) != Some(model.source_txt.as_bytes()) {
        return Err(Error::Metadata);
    }
    Ok(result)
}

fn unpack_codes(bytes: &[u8], count: usize) -> Result<Vec<u8>, Error> {
    if !count.is_multiple_of(8) || bytes.len() != (count / 8) * 7 {
        return Err(Error::Bounds);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| Error::Allocation)?;
    for chunk in bytes.chunks_exact(7) {
        let word = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], 0,
        ]);
        out.extend((0..8).map(|i| ((word >> (7 * i)) & 127) as u8));
    }
    Ok(out)
}

fn w7_scope(name: &str) -> bool {
    name.strip_prefix("encoder.layers.")
        .is_some_and(|s| !s.starts_with("17."))
        && (name.contains(".feed_forward")
            || name.contains(".self_attn.linear_")
            || name.contains(".conv.pointwise_conv"))
}

fn load_w7(
    bytes: &[u8],
    table_sha256: &str,
    expected: &mut BTreeMap<String, Vec<usize>>,
    tensors: &mut BTreeMap<String, Tensor>,
) -> Result<Arc<Fixture>, Error> {
    let mut r = Reader::new(bytes);
    if r.take(8)? != b"VCPAK007" || r.u32()? != 253 {
        return Err(Error::Header);
    }
    let mut canonical = Digest::new();
    canonical.update(b"VCAFF007");
    canonical.update(&253u32.to_le_bytes());
    let mut table = BTreeMap::new();
    for _ in 0..253 {
        let start = r.cursor;
        let name_len = r.u32()? as usize;
        let n = r.u32()? as usize;
        let k = r.u32()? as usize;
        if !(1..=128).contains(&name_len) || !(1..=8198).contains(&n) || !(1..=4096).contains(&k) {
            return Err(Error::Shape);
        }
        let key = std::str::from_utf8(r.take(name_len)?).map_err(|_| Error::Metadata)?;
        let full = format!("{key}.weight");
        if !w7_scope(&full) {
            return Err(Error::Tensor);
        }
        let shape = expected.remove(&full).ok_or(Error::Tensor)?;
        if shape.first() != Some(&n) || shape[1..].iter().product::<usize>() != k {
            return Err(Error::Shape);
        }
        canonical.update(&bytes[start..r.cursor]);
        let values = unpack_codes(r.take(n * k / 8 * 7)?, n * k)?;
        let zp = r.take(n)?;
        let scale = r.take(n * 4)?;
        canonical.update(&values);
        canonical.update(zp);
        canonical.update(scale);
        let packed = AffineWeights::pack_range(&values, &f32_values(scale)?, zp, k, 64, true)
            .map_err(|_| Error::Tensor)?;
        table.insert(key.to_owned(), Arc::new(packed));
        tensors.insert(
            full.clone(),
            Tensor {
                shape: storage_shape(&full, &shape),
                data: TensorData::PackedAffine,
            },
        );
    }
    if !r.done() || hex(&canonical.finish()) != table_sha256 {
        return Err(Error::Hash);
    }
    Ok(Fixture::compact_w7(table))
}

fn load_retained(
    bytes: &[u8],
    expected: &mut BTreeMap<String, Vec<usize>>,
    tensors: &mut BTreeMap<String, Tensor>,
) -> Result<(), Error> {
    let mut r = Reader::new(bytes);
    if r.u32()? != 472 || expected.len() != 472 {
        return Err(Error::Tensor);
    }
    for (name, shape) in std::mem::take(expected) {
        let shape = storage_shape(&name, &shape);
        let n = r.u16()? as usize;
        let kind = r.take(1)?[0];
        let rank = r.take(1)?[0] as usize;
        let len = r.usize64()?;
        if n != name.len() || rank != shape.len() {
            return Err(Error::Shape);
        }
        for &d in &shape {
            if r.usize64()? != d {
                return Err(Error::Shape);
            }
        }
        if r.take(n)? != name.as_bytes() {
            return Err(Error::Tensor);
        }
        let payload = r.take(len)?;
        let count = shape.iter().product::<usize>();
        let data = match kind {
            0 if rank != 0
                && !(name.starts_with("joint.") && name.ends_with(".weight"))
                && len == count * 4 =>
            {
                TensorData::F32(Arc::new(
                    F32Weights::new(f32_values(payload)?).map_err(|_| Error::NonFinite)?,
                ))
            }
            1 if rank == 2
                && name.starts_with("joint.")
                && name.ends_with(".weight")
                && len == count + 4 * shape[0] =>
            {
                let values = &payload[..count];
                let scales = f32_values(&payload[count..])?;
                if values.contains(&128) || scales.iter().any(|&v| v <= 0.) {
                    return Err(Error::Tensor);
                }
                let mut signed = Vec::new();
                signed
                    .try_reserve_exact(count)
                    .map_err(|_| Error::Allocation)?;
                signed.extend(values.iter().map(|&v| v as i8));
                TensorData::RowQ8(Arc::new(
                    Q8Weights::new(Q8Rows {
                        rows: shape[0],
                        cols: shape[1],
                        values: signed,
                        scales,
                    })
                    .map_err(|_| Error::Tensor)?,
                ))
            }
            2 if rank == 0 && len == 8 => {
                let value = i64::from_le_bytes(payload.try_into().map_err(|_| Error::Bounds)?);
                if value < 0 {
                    return Err(Error::Tensor);
                }
                TensorData::I64(vec![value])
            }
            _ => return Err(Error::Tensor),
        };
        tensors.insert(name, Tensor { shape, data });
    }
    if !r.done() {
        return Err(Error::Bounds);
    }
    Ok(())
}

impl Weights {
    pub(crate) fn load_compact_w7(bytes: &[u8]) -> Result<(Self, Arc<Fixture>), Error> {
        let ([metadata, retained, w7], model) = sections(bytes)?;
        let metadata = load_metadata(metadata, model)?;
        let mut expected = expected_shapes();
        let mut tensors = BTreeMap::new();
        let fixture = load_w7(
            w7,
            model.compact_w7_table_sha256,
            &mut expected,
            &mut tensors,
        )?;
        load_retained(retained, &mut expected, &mut tensors)?;
        let model = Self { metadata, tensors };
        model.validate_parakeet()?;
        Ok((model, fixture))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_w7_bit_packing_preserves_every_code() {
        let codes: Vec<u8> = (0..128).collect();
        let packed: Vec<u8> = codes
            .chunks_exact(8)
            .flat_map(|x| {
                let value = x
                    .iter()
                    .enumerate()
                    .fold(0u64, |acc, (i, &v)| acc | (u64::from(v) << (7 * i)));
                value.to_le_bytes()[..7].to_vec()
            })
            .collect();
        assert_eq!(unpack_codes(&packed, 128).unwrap(), codes);
        assert!(unpack_codes(&packed, 127).is_err());
        assert!(unpack_codes(&packed[..packed.len() - 1], 128).is_err());
    }

    #[test]
    fn compact_w7_bad_header_and_truncated_sections_fail_closed() {
        assert!(sections(&[]).is_err());
        let mut data = b"VCW7PK01".to_vec();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for n in [
            models::PARAKEET_V3.compact_w7_metadata_bytes,
            0,
            TABLE_PACKED_BYTES,
        ] {
            data.extend_from_slice(&(n as u64).to_le_bytes());
        }
        assert!(sections(&data).is_err());
        for model in models::MODELS {
            let mut header = data.clone();
            header.extend_from_slice(&[0; 96]);
            header.extend_from_slice(&hex_bytes(model.compact_w7_table_sha256));
            assert_eq!(sections(&header).err(), Some(Error::Bounds));
            let mut sizes = header.clone();
            sizes[24..32].copy_from_slice(&(RETAINED_BYTES as u64).to_le_bytes());
            assert_eq!(sections(&sizes).err(), Some(Error::Bounds));
        }
        let mut unknown = data.clone();
        unknown.extend_from_slice(&[0; 128]);
        assert_eq!(sections(&unknown).err(), Some(Error::Hash));
    }

    fn hex_bytes(value: &str) -> Vec<u8> {
        (0..value.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&value[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    #[ignore = "requires the verified 683 MB compact artifact"]
    fn compact_w7_loads_verified_real_artifact() {
        let path = std::env::var_os("VT_COMPACT_W7_TEST_FILE").expect("compact artifact required");
        let bytes = std::fs::read(path).expect("compact artifact read failed");
        let ([metadata, retained, w7], model) = sections(&bytes).expect("invalid sections");
        load_metadata(metadata, model).expect("invalid compact metadata");
        let mut expected = expected_shapes();
        let mut tensors = BTreeMap::new();
        load_w7(
            w7,
            model.compact_w7_table_sha256,
            &mut expected,
            &mut tensors,
        )
        .expect("invalid packed W7");
        load_retained(retained, &mut expected, &mut tensors)
            .expect("invalid compact retained tensors");
        assert_eq!(tensors.len(), 725);
    }
}
