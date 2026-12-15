use super::{
    expected_shapes, f32_values, hex,
    models::{self, ModelPins},
    sha256::Digest,
    storage_shape, validate_source_metadata, Error, Metadata, Reader, Tensor, TensorData, Weights,
};
use crate::kernels::matmul::{self, affine::AffineWeights, F32Weights, Q8Rows, Q8Weights};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(feature = "arm-bench")]
#[path = "w8.rs"]
mod w8;
#[cfg(feature = "arm-bench")]
pub use w8::{RowQ8Model, RowQ8Pack, ROWQ8_PACKS};

pub const COMPACT_W7_BYTES: usize = 683_503_278;
pub const COMPACT_W7_SHA: &str = "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148";
pub const COMPACT_W7_TABLE_SHA: &str =
    "f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e";
const TABLE_PACKED_BYTES: usize = 508_594_394;
pub(super) const METADATA_BYTES: usize = 670_654;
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

fn sections<'a>(
    data: &'a [u8],
    expected_sizes: [usize; 3],
    table_sha: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<[&'a [u8]; 3], Error> {
    let mut r = Reader::new(data);
    if r.take(8)? != b"VCW7PK01" || r.u32()? != 1 || r.u32()? != 0 {
        return Err(Error::Header);
    }
    let sizes = [r.usize64()?, r.usize64()?, r.usize64()?];
    if sizes != expected_sizes {
        return Err(Error::Bounds);
    }
    let hashes = [r.take(32)?, r.take(32)?, r.take(32)?];
    if hex(r.take(32)?) != table_sha {
        return Err(Error::Hash);
    }
    let parts = [r.take(sizes[0])?, r.take(sizes[1])?, r.take(sizes[2])?];
    if !r.done() {
        return Err(Error::Hash);
    }
    for (part, hash) in parts.iter().zip(hashes) {
        if digest_cancelable(part, cancelled)? != hash {
            return Err(Error::Hash);
        }
    }
    Ok(parts)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), Error> {
    if cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn digest_cancelable(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<[u8; 32], Error> {
    let mut hash = Digest::new();
    for chunk in bytes.chunks(1024 * 1024) {
        check_cancelled(cancelled)?;
        hash.update(chunk);
    }
    check_cancelled(cancelled)?;
    Ok(hash.finish())
}

fn load_metadata(bytes: &[u8], model: &ModelPins) -> Result<Metadata, Error> {
    let result = read_metadata(bytes, model)?;
    validate_source_metadata(&result, model.source_txt)?;
    Ok(result)
}

fn read_metadata(bytes: &[u8], model: &ModelPins) -> Result<Metadata, Error> {
    read_metadata_source(bytes, model.source_txt)
}

fn read_metadata_source(bytes: &[u8], expected_source: &str) -> Result<Metadata, Error> {
    let mut r = Reader::new(bytes);
    if r.u32()? as usize != TYPES.len() {
        return Err(Error::Metadata);
    }
    let mut result = BTreeMap::new();
    for (name, size) in TYPES {
        let size = if name == "source.txt" {
            expected_source.len()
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
    if !r.done() || result.get("source.txt").map(Vec::as_slice) != Some(expected_source.as_bytes())
    {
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
    expected: &mut BTreeMap<String, Vec<usize>>,
    tensors: &mut BTreeMap<String, Tensor>,
    table_sha: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), Error> {
    let mut r = Reader::new(bytes);
    let count = parse_w7_header(&mut r)?;
    if count as usize != expected.keys().filter(|name| w7_scope(name)).count() {
        return Err(Error::Header);
    }
    let mut canonical = Digest::new();
    canonical.update(b"VCAFF007");
    canonical.update(&count.to_le_bytes());
    for _ in 0..count {
        check_cancelled(cancelled)?;
        let (key, (n, k), data) = parse_w7_tensor(&mut r, &mut canonical)?;
        let full = format!("{key}.weight");
        if !w7_scope(&full) {
            return Err(Error::Tensor);
        }
        let shape = expected.remove(&full).ok_or(Error::Tensor)?;
        if shape.first() != Some(&n) || shape[1..].iter().product::<usize>() != k {
            return Err(Error::Shape);
        }
        tensors.insert(
            full.clone(),
            Tensor {
                shape: storage_shape(&full, &shape),
                data,
            },
        );
    }
    if !r.done() || hex(&canonical.finish()) != table_sha {
        return Err(Error::Hash);
    }
    Ok(())
}

fn parse_w7_header(r: &mut Reader<'_>) -> Result<u32, Error> {
    if r.take(8)? != b"VCPAK007" {
        return Err(Error::Header);
    }
    r.u32()
}

fn parse_w7_tensor<'a>(
    r: &mut Reader<'a>,
    canonical: &mut Digest,
) -> Result<(&'a str, (usize, usize), TensorData), Error> {
    let start = r.cursor;
    let name_len = r.u32()? as usize;
    let n = r.u32()? as usize;
    let k = r.u32()? as usize;
    if !(1..=128).contains(&name_len) || !(1..=8198).contains(&n) || !(1..=4096).contains(&k) {
        return Err(Error::Shape);
    }
    let name = std::str::from_utf8(r.take(name_len)?).map_err(|_| Error::Metadata)?;
    canonical.update(&r.data[start..r.cursor]);
    let values = unpack_codes(r.take(n * k / 8 * 7)?, n * k)?;
    let zero_points = r.take(n)?;
    let scales = r.take(n * 4)?;
    canonical.update(&values);
    canonical.update(zero_points);
    canonical.update(scales);
    let scales = f32_values(scales)?;
    let data = if name.contains(".conv.pointwise_conv") {
        TensorData::F32(Arc::new(pointwise_weights(
            &values,
            zero_points,
            &scales,
            k,
        )?))
    } else {
        TensorData::PackedAffine(
            AffineWeights::pack_range(&values, &scales, zero_points, k, 64, true)
                .map_err(|_| Error::Tensor)?,
        )
    };
    Ok((name, (n, k), data))
}

/// Pointwise-conv weights stay W7 codes in the pack and run as F32, so their
/// inputs are never quantized: each weight is `(code - zero_point) * scale`,
/// kept only as the fast GEMM panel.
fn pointwise_weights(
    codes: &[u8],
    zero_points: &[u8],
    scales: &[f32],
    k: usize,
) -> Result<F32Weights, Error> {
    if zero_points.iter().any(|&z| z > 127) || scales.iter().any(|&s| s <= 0.0) {
        return Err(Error::Tensor);
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(codes.len())
        .map_err(|_| Error::Allocation)?;
    for ((row, &zero_point), &scale) in codes.chunks_exact(k).zip(zero_points).zip(scales) {
        values.extend(
            row.iter()
                .map(|&code| (i32::from(code) - i32::from(zero_point)) as f32 * scale),
        );
    }
    F32Weights::panel_only(values, zero_points.len(), k).map_err(|error| match error {
        matmul::Error::NonFinite => Error::NonFinite,
        matmul::Error::Allocation => Error::Allocation,
        _ => Error::Tensor,
    })
}

fn load_retained(
    bytes: &[u8],
    expected: &mut BTreeMap<String, Vec<usize>>,
    tensors: &mut BTreeMap<String, Tensor>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), Error> {
    let mut r = Reader::new(bytes);
    if r.u32()? as usize != expected.len() {
        return Err(Error::Tensor);
    }
    for (name, shape) in std::mem::take(expected) {
        check_cancelled(cancelled)?;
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
                TensorData::I64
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
    pub(crate) fn load_compact_w7(
        bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        if !models::MODELS
            .iter()
            .any(|model| model.compact_w7.bytes == bytes.len())
        {
            return Err(Error::Hash);
        }
        let model = models::by_compact_w7(bytes.len(), &hex(&digest_cancelable(bytes, cancelled)?))
            .ok_or(Error::Hash)?;
        let [metadata, retained, w7] = sections(
            bytes,
            [
                model.compact_w7_metadata_bytes,
                RETAINED_BYTES,
                TABLE_PACKED_BYTES,
            ],
            model.compact_w7_table_sha256,
            cancelled,
        )?;
        let metadata = load_metadata(metadata, model)?;
        let mut expected = expected_shapes();
        let mut tensors = BTreeMap::new();
        load_w7(
            w7,
            &mut expected,
            &mut tensors,
            model.compact_w7_table_sha256,
            cancelled,
        )?;
        load_retained(retained, &mut expected, &mut tensors, cancelled)?;
        let model = Self { metadata, tensors };
        model.validate_parakeet()?;
        Ok(model)
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) type W7Record<'a> = (&'a str, usize, usize, &'a [u8], &'a [u8], &'a [f32]);

/// Serializes W7 records `(name, n, k, codes, zero_points, scales)` into one
/// table section and loads it exactly as a pack's table is loaded.
#[cfg(all(test, target_arch = "x86_64"))]
pub(crate) fn load_w7_records(records: &[W7Record<'_>]) -> Result<BTreeMap<String, Tensor>, Error> {
    let count = (records.len() as u32).to_le_bytes();
    let mut canonical = [b"VCAFF007".as_slice(), &count].concat();
    let mut table = [b"VCPAK007".as_slice(), &count].concat();
    let mut expected = BTreeMap::new();
    for &(name, n, k, codes, zero_points, scales) in records {
        let mut header = Vec::new();
        for field in [name.len(), n, k] {
            header.extend_from_slice(&(field as u32).to_le_bytes());
        }
        header.extend_from_slice(name.as_bytes());
        let scales: Vec<u8> = scales.iter().flat_map(|x| x.to_le_bytes()).collect();
        canonical.extend([&header, codes, zero_points, &scales].concat());
        table.extend_from_slice(&header);
        for chunk in codes.chunks_exact(8) {
            let word = chunk
                .iter()
                .rev()
                .fold(0u64, |word, &code| (word << 7) | u64::from(code));
            table.extend_from_slice(&word.to_le_bytes()[..7]);
        }
        table.extend_from_slice(zero_points);
        table.extend_from_slice(&scales);
        expected.insert(format!("{name}.weight"), vec![n, k, 1]);
    }
    let mut tensors = BTreeMap::new();
    let sha = hex(&super::digest(&canonical));
    load_w7(&table, &mut expected, &mut tensors, &sha, &|| false)?;
    Ok(tensors)
}

#[cfg(test)]
mod tests {
    use super::super::digest;
    use super::*;

    #[test]
    fn compact_hash_cancelled_before_processing_next_chunk() {
        use std::cell::Cell;

        let calls = Cell::new(0);
        let cancelled = || {
            calls.set(calls.get() + 1);
            calls.get() == 2
        };
        let bytes = vec![0x67; 1024 * 1024 + 19];
        assert_eq!(digest_cancelable(&bytes, &cancelled), Err(Error::Cancelled));
        assert_eq!(calls.get(), 2);
        assert_eq!(
            digest_cancelable(&bytes, &|| false).unwrap(),
            digest(&bytes)
        );
    }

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
        let sizes = [METADATA_BYTES, RETAINED_BYTES, TABLE_PACKED_BYTES];
        assert!(sections(&[], sizes, COMPACT_W7_TABLE_SHA, &|| false).is_err());
        let mut data = b"VCW7PK01".to_vec();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for n in [METADATA_BYTES, 0, TABLE_PACKED_BYTES] {
            data.extend_from_slice(&(n as u64).to_le_bytes());
        }
        assert!(sections(&data, sizes, COMPACT_W7_TABLE_SHA, &|| false).is_err());
    }

    #[test]
    fn own_v3_compact_bundle_matches_bench_bits() {
        use crate::kernels::matmul::{self, affine};

        const NAME: &str = "encoder.layers.0.self_attn.linear_q";
        const K: usize = 8;
        const N: usize = 16;
        let manifest = expected_shapes();
        assert_eq!(manifest.len(), 725);
        assert_eq!(manifest.keys().filter(|name| w7_scope(name)).count(), 253);

        let mut header = Vec::new();
        for field in [NAME.len(), N, K] {
            header.extend_from_slice(&(field as u32).to_le_bytes());
        }
        header.extend_from_slice(NAME.as_bytes());
        let bench_codes: Vec<u8> = (0..128).collect();
        let bench_zero_points: Vec<u8> = (56..72).collect();
        let bench_scales: Vec<f32> = (1..=16).map(|n| n as f32 / 64.0).collect();
        let scale_bytes: Vec<_> = bench_scales.iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut bench = [b"VCAFF007".as_slice(), &1u32.to_le_bytes(), &header].concat();
        bench.extend_from_slice(&bench_codes);
        bench.extend_from_slice(&bench_zero_points);
        bench.extend_from_slice(&scale_bytes);
        let table_sha = hex(&digest(&bench));

        let mut table = [b"VCPAK007".as_slice(), &1u32.to_le_bytes(), &header].concat();
        for codes in bench_codes.chunks_exact(8) {
            let packed = codes
                .iter()
                .rev()
                .fold(0u64, |word, &code| (word << 7) | u64::from(code));
            table.extend_from_slice(&packed.to_le_bytes()[..7]);
        }
        table.extend_from_slice(&bench_zero_points);
        table.extend_from_slice(&scale_bytes);

        let retained_name = "joint.pred.weight";
        let mut retained = 1u32.to_le_bytes().to_vec();
        retained.extend_from_slice(&(retained_name.len() as u16).to_le_bytes());
        retained.extend_from_slice(&[1, 2]);
        for n in [12u64, 1, 8] {
            retained.extend_from_slice(&n.to_le_bytes());
        }
        retained.extend_from_slice(retained_name.as_bytes());
        let joint: [i8; 8] = [-90, 45, 59, -14, 127, 0, -127, 26];
        retained.extend(joint.map(|x| x as u8));
        retained.extend_from_slice(&0.125f32.to_le_bytes());

        let parts = [b"fixture metadata".as_slice(), &retained, &table];
        let sizes = parts.map(<[u8]>::len);
        let mut data = b"VCW7PK01".to_vec();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for n in sizes {
            data.extend_from_slice(&(n as u64).to_le_bytes());
        }
        for bytes in parts {
            data.extend_from_slice(&digest(bytes));
        }
        data.extend_from_slice(&digest(&bench));
        data.extend(parts.into_iter().flatten());

        let [metadata, retained, w7] = sections(&data, sizes, &table_sha, &|| false).unwrap();
        assert_eq!(metadata, b"fixture metadata");
        let affine_name = format!("{NAME}.weight");
        let mut expected = BTreeMap::from([
            (affine_name.clone(), vec![N, K]),
            (retained_name.to_owned(), vec![1, K]),
        ]);
        let mut loaded = BTreeMap::new();
        load_w7(w7, &mut expected, &mut loaded, &table_sha, &|| false).unwrap();
        load_retained(retained, &mut expected, &mut loaded, &|| false).unwrap();
        let TensorData::PackedAffine(actual) = &loaded[&affine_name].data else {
            panic!("expected W7")
        };
        let TensorData::RowQ8(actual_joint) = &loaded[retained_name].data else {
            panic!("expected RowQ8")
        };
        let bench_weights = affine::AffineWeights::pack_range(
            &bench_codes,
            &bench_scales,
            &bench_zero_points,
            K,
            64,
            true,
        )
        .unwrap();
        let bench_joint = Q8Weights::new(Q8Rows {
            rows: 1,
            cols: K,
            scales: vec![0.125],
            values: joint.to_vec(),
        })
        .unwrap();
        let x = [-2.0, -1.0, -0.75, 0.0, 0.25, 0.5, 1.25, 2.0];
        let run = |weights| {
            let a = affine::AffineActivations::quantize_range(
                &x,
                1,
                K,
                false,
                matmul::Backend::Avx2,
                255,
                true,
            )
            .unwrap();
            let mut out = [0.0; N];
            affine::linear_affine_widened(&a, weights, 0..1, None, &mut out, matmul::Backend::Avx2)
                .unwrap();
            out.map(f32::to_bits)
        };
        if matmul::Backend::Avx2.is_supported() {
            assert_eq!(run(actual), run(&bench_weights));
        }
        let q = matmul::quantize_rows(&x, 1, K).unwrap();
        let run_joint = |weights| {
            let mut out = [0.0];
            matmul::linear_q8_weights(&q, weights, None, &mut out, matmul::Backend::Scalar)
                .unwrap();
            out[0].to_bits()
        };
        assert_eq!(run_joint(actual_joint), run_joint(&bench_joint));

        *data.last_mut().unwrap() ^= 1;
        assert!(matches!(
            sections(&data, sizes, &table_sha, &|| false),
            Err(Error::Hash)
        ));
    }

    fn metadata_blob(source_txt: &str) -> Vec<u8> {
        let mut data = (TYPES.len() as u32).to_le_bytes().to_vec();
        for (name, size) in TYPES {
            let value = if name == "source.txt" {
                source_txt.as_bytes().to_vec()
            } else {
                vec![b'0'; size]
            };
            data.extend_from_slice(&(name.len() as u16).to_le_bytes());
            data.extend_from_slice(&(value.len() as u64).to_le_bytes());
            data.extend_from_slice(name.as_bytes());
            data.extend_from_slice(&value);
        }
        data
    }

    fn pack_header(model: &ModelPins, table_sha: &str) -> Vec<u8> {
        let mut data = b"VCW7PK01".to_vec();
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        for n in pinned_sizes(model) {
            data.extend_from_slice(&(n as u64).to_le_bytes());
        }
        data.extend_from_slice(&[0; 96]);
        data.extend(
            (0..table_sha.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&table_sha[i..i + 2], 16).unwrap()),
        );
        data
    }

    fn pinned_sizes(model: &ModelPins) -> [usize; 3] {
        [
            model.compact_w7_metadata_bytes,
            RETAINED_BYTES,
            TABLE_PACKED_BYTES,
        ]
    }

    fn pinned_sections<'a>(data: &'a [u8], model: &ModelPins) -> Result<[&'a [u8]; 3], Error> {
        sections(
            data,
            pinned_sizes(model),
            model.compact_w7_table_sha256,
            &|| false,
        )
    }

    #[test]
    fn ultra_pack_selects_ultra_pins() {
        let ultra = &models::PARAKEET_ULTRA;
        let selected = models::by_compact_w7(683_503_489, ultra.compact_w7.sha256).unwrap();
        assert_eq!(selected.name, "parakeet-ultra");
        assert_eq!(
            selected.compact_w7.sha256,
            "5c29b7ab6ea1a0a9843484002d738d33a5ce27e85d10c96b1715be8dfb3cb00e"
        );
        assert_eq!(
            selected.compact_w7_table_sha256,
            "3283545133b11b47a951bbe31ddc13b62cbfc682d02b530090999346adf614e0"
        );
        assert!(models::by_compact_w7(683_503_489, COMPACT_W7_SHA).is_none());
        assert!(models::by_compact_w7(COMPACT_W7_BYTES, ultra.compact_w7.sha256).is_none());
        assert_eq!(
            hex(&digest(ultra.source_txt.as_bytes())),
            "789a17bc613f21733863594afe28f54d081c3f8d1a28775312480d78b43458d6"
        );

        let header = pack_header(selected, selected.compact_w7_table_sha256);
        assert_eq!(
            pinned_sections(&header, selected).err(),
            Some(Error::Bounds)
        );
        assert_eq!(
            pinned_sections(&header, &models::PARAKEET_V3).err(),
            Some(Error::Bounds)
        );

        let metadata = metadata_blob(selected.source_txt);
        assert_eq!(metadata.len(), selected.compact_w7_metadata_bytes);
        let metadata = read_metadata(&metadata, selected).unwrap();
        assert_eq!(metadata["source.txt"], ultra.source_txt.as_bytes());
        assert!(metadata["source.txt"].starts_with(b"Moondream parakeet-ultra\n"));
    }

    #[test]
    fn unknown_table_hash_is_rejected() {
        let unknown = "5a".repeat(32);
        for model in models::MODELS {
            assert_eq!(
                pinned_sections(&pack_header(model, &unknown), model).err(),
                Some(Error::Hash)
            );
            assert!(models::by_compact_w7(model.compact_w7.bytes, &unknown).is_none());
        }
        let (v3, ultra) = (&models::PARAKEET_V3, &models::PARAKEET_ULTRA);
        assert_eq!(
            pinned_sections(&pack_header(ultra, v3.compact_w7_table_sha256), ultra).err(),
            Some(Error::Hash)
        );
        assert_eq!(
            pinned_sections(&pack_header(v3, ultra.compact_w7_table_sha256), v3).err(),
            Some(Error::Hash)
        );
    }

    #[test]
    fn source_txt_must_match_selected_model() {
        let (v3, ultra) = (&models::PARAKEET_V3, &models::PARAKEET_ULTRA);
        assert_eq!(
            read_metadata(&metadata_blob(v3.source_txt), ultra).err(),
            Some(Error::Metadata)
        );
        assert_eq!(
            read_metadata(&metadata_blob(ultra.source_txt), v3).err(),
            Some(Error::Metadata)
        );
        for model in models::MODELS {
            assert!(read_metadata(&metadata_blob(model.source_txt), model).is_ok());
            let mut tampered = model.source_txt.as_bytes().to_vec();
            tampered[0] ^= 1;
            let tampered = String::from_utf8(tampered).unwrap();
            assert_eq!(
                read_metadata(&metadata_blob(&tampered), model).err(),
                Some(Error::Metadata)
            );
        }
    }

    #[test]
    fn v3_pack_identity_unchanged() {
        let v3 = &models::PARAKEET_V3;
        let selected = models::by_compact_w7(683_503_278, COMPACT_W7_SHA).unwrap();
        assert_eq!(selected.name, "parakeet-v3");
        assert_eq!(selected.compact_w7.bytes, 683_503_278);
        assert_eq!(
            selected.compact_w7.sha256,
            "b40944502cb3c16589681aa0743f73cce8195da042cf60de7c560aaf9fcf4148"
        );
        assert_eq!(
            selected.compact_w7_table_sha256,
            "f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e"
        );
        assert_eq!(selected.compact_w7_metadata_bytes, 670_654);
        let source = format!("NVIDIA parakeet-tdt-0.6b-v3\nrevision={}\nsha256={}\nbytes=2509332480\nlicense=CC-BY-4.0\narchive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision={}\n", "541d1f99c6b0c3cd0b11a95167540bb8edefd82b", "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d", "2381f42f6979449b5b99538f8f80135831009b51");
        assert_eq!(v3.source_txt, source);
        assert_eq!(v3.source_txt.len(), 282);
        assert_eq!(
            hex(&digest(v3.source_txt.as_bytes())),
            "7c73ab32f04a1bfb686076ed362740210c98e5cd0019c0322888c478f1a40d75"
        );
        let metadata = metadata_blob(v3.source_txt);
        assert_eq!(metadata.len(), METADATA_BYTES);
        assert_eq!(
            read_metadata(&metadata, v3).unwrap()["source.txt"],
            source.as_bytes()
        );
        assert!(pinned_sections(&pack_header(v3, COMPACT_W7_TABLE_SHA), v3)
            .is_err_and(|error| error == Error::Bounds));
    }
}
