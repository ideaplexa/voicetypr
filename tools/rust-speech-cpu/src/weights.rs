use crate::kernels::matmul::{F32Weights, Q8Rows, Q8Weights};
use std::collections::BTreeMap;
use std::sync::Arc;

#[path = "weights/sha256.rs"]
mod sha256;
pub use sha256::digest;

pub const SOURCE_REVISION: &str = "541d1f99c6b0c3cd0b11a95167540bb8edefd82b";
pub const SOURCE_SHA256: &str = "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d";
pub const NEMO_REVISION: &str = "2381f42f6979449b5b99538f8f80135831009b51";
pub const MAGIC: &[u8; 4] = b"GGUF";
pub const VERSION: u32 = 3;
pub const ARCHITECTURE: &str = "voicetypr-parakeet-tdt";
pub const SEMANTICS: &str = "nemo240_eval_reflect_plus1;compat=nemo_masked,ggml_pinned;mono16000;full_context_buffered;prompt=blank8192;durations=0,1,2,3,4;greedy_batch_label_looping;max_symbols_per_frame=10;chunking=none;dense_row_major_original;stencils_out_kernel_channels_or_kernel_channels;static_stencil_layout_at_conversion;no_tied_aliases;calibration=none;rowq8=experimental_dense_weights_and_dynamic_activation_rows;ffn_attention_joint_only;other_weights_f32";
const MAX_METADATA: usize = 4 * 1024 * 1024;
const MAX_DIRECTORY: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Header,
    Bounds,
    Hash,
    Metadata,
    Tensor,
    Shape,
    NonFinite,
    Allocation,
    Limit,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Header => "weights_header",
            Self::Bounds => "weights_bounds",
            Self::Hash => "weights_hash",
            Self::Metadata => "weights_metadata",
            Self::Tensor => "weights_tensor",
            Self::Shape => "weights_shape",
            Self::NonFinite => "weights_nonfinite",
            Self::Allocation => "weights_allocation",
            Self::Limit => "weights_limit",
        })
    }
}
impl std::error::Error for Error {}

pub(crate) enum TensorData {
    F32(Arc<F32Weights>),
    RowQ8(Arc<Q8Weights>),
    I64(Vec<i64>),
    #[cfg(feature = "affine-bench")]
    PackedAffine,
}
pub(crate) struct Tensor {
    pub shape: Vec<usize>,
    pub data: TensorData,
}
pub struct Weights {
    metadata: BTreeMap<String, Vec<u8>>,
    tensors: BTreeMap<String, Tensor>,
}

impl TensorData {
    #[cfg(feature = "affine-bench")]
    pub(crate) fn affine_projection(&self) -> bool {
        matches!(self, Self::RowQ8(_) | Self::PackedAffine)
    }
}

#[cfg(feature = "affine-bench")]
#[path = "weights/compact.rs"]
pub(crate) mod compact;
#[cfg(feature = "affine-bench")]
pub(crate) use compact::COMPACT_W7_BYTES;
#[cfg(feature = "affine-bench")]
pub use compact::COMPACT_W7_SHA;

struct Reader<'a> {
    data: &'a [u8],
    cursor: usize,
}
impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, cursor: 0 }
    }
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self.cursor.checked_add(count).ok_or(Error::Bounds)?;
        let result = self.data.get(self.cursor..end).ok_or(Error::Bounds)?;
        self.cursor = end;
        Ok(result)
    }
    fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| Error::Bounds)?,
        ))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| Error::Bounds)?,
        ))
    }
    fn usize64(&mut self) -> Result<usize, Error> {
        usize::try_from(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| Error::Bounds)?,
        ))
        .map_err(|_| Error::Bounds)
    }
    fn name(&mut self) -> Result<String, Error> {
        let n = self.u16()? as usize;
        if n == 0 || n > 128 {
            return Err(Error::Bounds);
        }
        let bytes = self.take(n)?;
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._".contains(b))
        {
            return Err(Error::Metadata);
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| Error::Metadata)
    }
    fn string(&mut self, maximum: usize) -> Result<&'a [u8], Error> {
        let len = self.usize64()?;
        if len > maximum {
            return Err(Error::Bounds);
        }
        self.take(len)
    }
    fn gguf_name(&mut self) -> Result<String, Error> {
        let bytes = self.string(128)?;
        if bytes.is_empty()
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
        {
            return Err(Error::Metadata);
        }
        String::from_utf8(bytes.to_vec()).map_err(|_| Error::Metadata)
    }
    fn done(&self) -> bool {
        self.cursor == self.data.len()
    }
}

fn f32_values(bytes: &[u8]) -> Result<Vec<f32>, Error> {
    if !bytes.len().is_multiple_of(4) {
        return Err(Error::Shape);
    }
    let mut values = Vec::new();
    values
        .try_reserve_exact(bytes.len() / 4)
        .map_err(|_| Error::Allocation)?;
    for chunk in bytes.chunks_exact(4) {
        let value = f32::from_le_bytes(chunk.try_into().map_err(|_| Error::Bounds)?);
        if !value.is_finite() {
            return Err(Error::NonFinite);
        }
        values.push(value);
    }
    Ok(values)
}

impl Weights {
    #[cfg(feature = "affine-bench")]
    pub(crate) fn benchmark_layer17(
        path: &std::path::Path,
    ) -> Result<BTreeMap<String, Tensor>, Error> {
        use std::io::{Read, Seek, SeekFrom};

        let mut file = std::fs::File::open(path).map_err(|_| Error::Bounds)?;
        if file.metadata().map_err(|_| Error::Bounds)?.len() != 2_509_144_992 {
            return Err(Error::Bounds);
        }
        let mut header = vec![0; MAX_METADATA + MAX_DIRECTORY + 32];
        file.read_exact(&mut header).map_err(|_| Error::Bounds)?;
        let mut reader = Reader::new(&header);
        if reader.take(4)? != MAGIC || reader.u32()? != VERSION {
            return Err(Error::Header);
        }
        let count = reader.usize64()?;
        let meta = reader.usize64()?;
        if !(725..=944).contains(&count) || meta != 13 {
            return Err(Error::Header);
        }
        let (metadata, hashes, _) = parse_metadata(&mut reader, meta)?;
        if metadata.get("precision.txt").map(Vec::as_slice) != Some(b"f32_original_v1") {
            return Err(Error::Metadata);
        }
        let mut selected = BTreeMap::new();
        let expected = expected_shapes();
        for _ in 0..count {
            let name = reader.gguf_name()?;
            let rank = reader.u32()? as usize;
            if !(1..=4).contains(&rank) {
                return Err(Error::Shape);
            }
            let mut shape = (0..rank)
                .map(|_| reader.usize64())
                .collect::<Result<Vec<_>, _>>()?;
            shape.reverse();
            let kind = reader.u32()?;
            let offset = reader.usize64()?;
            if name.starts_with("encoder.layers.17.")
                && q8_eligible(&name, &shape)
                && (kind != 0
                    || expected.get(&name) != Some(&shape)
                    || selected.insert(name, (shape, offset)).is_some())
            {
                return Err(Error::Tensor);
            }
        }
        if selected.len() != 9 {
            return Err(Error::Tensor);
        }
        let payload = align32(reader.cursor)?;
        selected
            .into_iter()
            .map(|(name, (shape, offset))| {
                file.seek(SeekFrom::Start(
                    payload.checked_add(offset).ok_or(Error::Bounds)? as u64,
                ))
                .map_err(|_| Error::Bounds)?;
                let mut bytes = vec![0; shape[0] * shape[1] * 4];
                file.read_exact(&mut bytes).map_err(|_| Error::Bounds)?;
                if hashes.get(&name).map(Vec::as_slice) != Some(digest(&bytes).as_slice()) {
                    return Err(Error::Hash);
                }
                let values = F32Weights::new(f32_values(&bytes)?).map_err(|_| Error::NonFinite)?;
                Ok((
                    name,
                    Tensor {
                        shape,
                        data: TensorData::F32(Arc::new(values)),
                    },
                ))
            })
            .collect()
    }

    #[cfg(feature = "affine-bench")]
    pub(crate) fn apply_benchmark_layer17(
        &mut self,
        replacements: BTreeMap<String, Tensor>,
    ) -> Result<(), Error> {
        for (name, tensor) in &replacements {
            let before = self.tensor(name)?;
            if !matches!(before.data, TensorData::RowQ8(_)) || before.shape != tensor.shape {
                return Err(Error::Tensor);
            }
        }
        self.tensors.extend(replacements);
        Ok(())
    }

    pub fn load(bytes: &[u8], max_weight_bytes: usize) -> Result<Self, Error> {
        if bytes.len() > 3_000_000_000 {
            return Err(Error::Bounds);
        }
        let mut reader = Reader::new(bytes);
        if reader.take(4)? != MAGIC || reader.u32()? != VERSION {
            return Err(Error::Header);
        }
        let count = reader.usize64()?;
        if !(725..=944).contains(&count) {
            return Err(Error::Header);
        }
        let kv_count = reader.usize64()?;
        if kv_count != 13 {
            return Err(Error::Metadata);
        }
        let (metadata, hashes, payload_hash) = parse_metadata(&mut reader, kv_count)?;
        let expected = expected_shapes();
        let directory_start = reader.cursor;
        let mut descriptors = BTreeMap::new();
        let mut next_offset = 0;
        let mut resident_bytes = 0usize;
        for _ in 0..count {
            let name = reader.gguf_name()?;
            let rank = reader.u32()? as usize;
            if rank == 0 || rank > 4 {
                return Err(Error::Shape);
            }
            let mut shape = Vec::new();
            let mut elements = 1usize;
            for _ in 0..rank {
                let dimension = reader.usize64()?;
                if dimension == 0 || dimension > 8198 {
                    return Err(Error::Shape);
                }
                elements = elements.checked_mul(dimension).ok_or(Error::Shape)?;
                shape.push(dimension);
            }
            shape.reverse();
            let kind = reader.u32()?;
            let offset = reader.usize64()?;
            let element_bytes = match kind {
                0 => 4,
                24 => 1,
                27 => 8,
                _ => return Err(Error::Tensor),
            };
            let length = elements.checked_mul(element_bytes).ok_or(Error::Shape)?;
            if offset != next_offset {
                return Err(Error::Bounds);
            }
            next_offset = align32(offset.checked_add(length).ok_or(Error::Bounds)?)?;
            resident_bytes = resident_bytes.checked_add(length).ok_or(Error::Bounds)?;
            if resident_bytes > max_weight_bytes {
                return Err(Error::Limit);
            }
            if reader.cursor - directory_start > MAX_DIRECTORY
                || descriptors.contains_key(&name)
                || !hashes.contains_key(&name)
            {
                return Err(Error::Bounds);
            }
            descriptors.insert(
                name,
                Descriptor {
                    shape,
                    kind,
                    offset,
                    length,
                },
            );
        }
        if hashes.len() != descriptors.len() {
            return Err(Error::Tensor);
        }
        validate_descriptors(&descriptors, &expected)?;
        let data_start = align32(reader.cursor)?;
        let padding = data_start - reader.cursor;
        if reader.take(padding)?.iter().any(|x| *x != 0) {
            return Err(Error::Bounds);
        }
        let payload = reader.take(next_offset)?;
        if !reader.done() || hex(&digest(payload)) != payload_hash {
            return Err(Error::Hash);
        }
        for (name, entry) in &descriptors {
            let storage = entry.bytes(payload)?;
            if hashes.get(name).map(Vec::as_slice) != Some(digest(storage).as_slice()) {
                return Err(Error::Hash);
            }
            let end = entry.offset + entry.length;
            if payload[end..align32(end)?].iter().any(|x| *x != 0) {
                return Err(Error::Bounds);
            }
        }
        let mut tensors = BTreeMap::new();
        for (name, shape) in expected {
            let data = if let Some(entry) = descriptors.get(&name) {
                let storage = entry.bytes(payload)?;
                if entry.kind == 27 {
                    let value = i64::from_le_bytes(storage.try_into().map_err(|_| Error::Bounds)?);
                    if value < 0 {
                        return Err(Error::Tensor);
                    }
                    TensorData::I64(vec![value])
                } else {
                    TensorData::F32(Arc::new(
                        F32Weights::new(f32_values(storage)?).map_err(|_| Error::NonFinite)?,
                    ))
                }
            } else {
                let values = descriptors
                    .get(&format!("{name}.rowq8_values"))
                    .ok_or(Error::Tensor)?
                    .bytes(payload)?;
                let scales = f32_values(
                    descriptors
                        .get(&format!("{name}.rowq8_scales"))
                        .ok_or(Error::Tensor)?
                        .bytes(payload)?,
                )?;
                if scales.iter().any(|x| *x <= 0.0) || values.contains(&128) {
                    return Err(Error::Tensor);
                }
                let mut owned = Vec::new();
                owned
                    .try_reserve_exact(values.len())
                    .map_err(|_| Error::Allocation)?;
                owned.extend(values.iter().map(|x| *x as i8));
                TensorData::RowQ8(Arc::new(
                    Q8Weights::new(Q8Rows {
                        rows: shape[0],
                        cols: shape[1],
                        values: owned,
                        scales,
                    })
                    .map_err(|_| Error::Tensor)?,
                ))
            };
            let shape = storage_shape(&name, &shape);
            tensors.insert(name, Tensor { shape, data });
        }
        let result = Self { metadata, tensors };
        result.validate_parakeet()?;
        Ok(result)
    }

    pub(crate) fn tensor(&self, name: &str) -> Result<&Tensor, Error> {
        self.tensors.get(name).ok_or(Error::Tensor)
    }
    pub fn f32(&self, name: &str) -> Result<&[f32], Error> {
        match &self.tensor(name)?.data {
            TensorData::F32(x) => Ok(x),
            _ => Err(Error::Tensor),
        }
    }
    pub fn metadata(&self, name: &str) -> Option<&[u8]> {
        self.metadata.get(name).map(Vec::as_slice)
    }
    pub fn has_q8(&self) -> bool {
        self.tensors
            .values()
            .any(|x| matches!(x.data, TensorData::RowQ8(_)))
    }
    pub fn validate_parakeet(&self) -> Result<(), Error> {
        let expected = expected_shapes();
        if self.tensors.len() != expected.len() {
            return Err(Error::Shape);
        }
        for (name, shape) in &expected {
            if self.tensor(name)?.shape != storage_shape(name, shape) {
                return Err(Error::Shape);
            }
        }
        let recipe = self.metadata("precision.txt").ok_or(Error::Metadata)?;
        if recipe
            != if self.has_q8() {
                b"rowq8_dense_activation_q8_experimental_v1".as_slice()
            } else {
                b"f32_original_v1".as_slice()
            }
        {
            return Err(Error::Metadata);
        }
        Ok(())
    }
}

struct Descriptor {
    shape: Vec<usize>,
    kind: u32,
    offset: usize,
    length: usize,
}
impl Descriptor {
    fn bytes<'a>(&self, payload: &'a [u8]) -> Result<&'a [u8], Error> {
        payload
            .get(self.offset..self.offset.checked_add(self.length).ok_or(Error::Bounds)?)
            .ok_or(Error::Bounds)
    }
}
fn align32(value: usize) -> Result<usize, Error> {
    value
        .checked_add(31)
        .map(|n| n / 32 * 32)
        .ok_or(Error::Bounds)
}

fn validate_descriptors(
    descriptors: &BTreeMap<String, Descriptor>,
    expected: &BTreeMap<String, Vec<usize>>,
) -> Result<(), Error> {
    let mut recognized = 0;
    for (name, shape) in expected {
        if let Some(entry) = descriptors.get(name) {
            let stored_shape = if shape.is_empty() {
                vec![1]
            } else {
                storage_shape(name, shape)
            };
            if entry.shape != stored_shape || entry.kind != if shape.is_empty() { 27 } else { 0 } {
                return Err(Error::Shape);
            }
            recognized += 1;
        } else if q8_eligible(name, shape) {
            let values = descriptors
                .get(&format!("{name}.rowq8_values"))
                .ok_or(Error::Tensor)?;
            let scales = descriptors
                .get(&format!("{name}.rowq8_scales"))
                .ok_or(Error::Tensor)?;
            if &values.shape != shape
                || values.kind != 24
                || scales.shape != [shape[0]]
                || scales.kind != 0
            {
                return Err(Error::Shape);
            }
            recognized += 2;
        } else {
            return Err(Error::Tensor);
        }
    }
    if recognized != descriptors.len() {
        return Err(Error::Tensor);
    }
    Ok(())
}

type Metadata = BTreeMap<String, Vec<u8>>;
fn parse_metadata(
    reader: &mut Reader<'_>,
    count: usize,
) -> Result<(Metadata, Metadata, String), Error> {
    let start = reader.cursor;
    let mut result = BTreeMap::new();
    let mut strings = BTreeMap::new();
    let mut integers = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..count {
        let name = reader.gguf_name()?;
        if !seen.insert(name.clone()) {
            return Err(Error::Metadata);
        }
        match reader.u32()? {
            4 => {
                integers.insert(name, reader.u32()?);
            }
            8 => {
                let value = reader.string(MAX_METADATA)?;
                strings.insert(
                    name,
                    std::str::from_utf8(value)
                        .map_err(|_| Error::Metadata)?
                        .to_owned(),
                );
            }
            9 => {
                if reader.u32()? != 0 {
                    return Err(Error::Metadata);
                }
                let bytes = reader.string(MAX_METADATA)?;
                let short = name
                    .strip_prefix("parakeet.")
                    .ok_or(Error::Metadata)?
                    .to_owned();
                result.insert(short, bytes.to_vec());
            }
            _ => return Err(Error::Metadata),
        }
        if reader.cursor - start > MAX_METADATA {
            return Err(Error::Bounds);
        }
    }
    if integers.len() != 2
        || strings.len() != 3
        || result.len() != 8
        || integers.get("general.alignment") != Some(&32)
        || integers.get("parakeet.schema_version") != Some(&1)
        || strings.get("general.architecture").map(String::as_str) != Some(ARCHITECTURE)
        || strings
            .get("parakeet.semantic_contract")
            .map(String::as_str)
            != Some(SEMANTICS)
    {
        return Err(Error::Metadata);
    }
    let payload_hash = strings
        .remove("parakeet.payload_sha256")
        .ok_or(Error::Metadata)?;
    if !valid_hex(payload_hash.as_bytes()) {
        return Err(Error::Metadata);
    }
    let hash_bytes = result.remove("tensor_hashes").ok_or(Error::Metadata)?;
    let mut hashes_reader = Reader::new(&hash_bytes);
    let hash_count = hashes_reader.u32()? as usize;
    if !(725..=944).contains(&hash_count) {
        return Err(Error::Metadata);
    }
    let mut hashes = BTreeMap::new();
    for _ in 0..hash_count {
        let name = hashes_reader.name()?;
        if hashes
            .insert(name, hashes_reader.take(32)?.to_vec())
            .is_some()
        {
            return Err(Error::Metadata);
        }
    }
    if !hashes_reader.done() {
        return Err(Error::Metadata);
    }
    validate_source_metadata(&result)?;
    Ok((result, hashes, payload_hash))
}

fn validate_source_metadata(result: &Metadata) -> Result<(), Error> {
    for (name, hash) in [
        (
            "model_config.yaml",
            "eadae985ef97451402be2faef3b240c2cae7d9cc0362c5bd00e64dfc4265ed09",
        ),
        (
            "tokenizer.model",
            "eacec2b0a77f336d4a2ca4a25a7047575d3c2b74de47e997f4c205126ed3135e",
        ),
        (
            "tokenizer.vocab",
            "41130ff456706304a1adec782ccc9e003c4d417e8e324353d281be958cac4e17",
        ),
        (
            "vocab.txt",
            "3cde1409fd78783a79b29ed4d32da57c746993856f7c8263bcb905d2e5839db7",
        ),
    ] {
        let bytes = result.get(name).ok_or(Error::Metadata)?;
        if hex(&digest(bytes)) != hash {
            return Err(Error::Metadata);
        }
    }
    let expected_source = format!("NVIDIA parakeet-tdt-0.6b-v3\nrevision={SOURCE_REVISION}\nsha256={SOURCE_SHA256}\nbytes=2509332480\nlicense=CC-BY-4.0\narchive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision={NEMO_REVISION}\n");
    if result.get("source.txt").map(Vec::as_slice) != Some(expected_source.as_bytes()) {
        return Err(Error::Metadata);
    }
    if !result.contains_key("precision.txt") {
        return Err(Error::Metadata);
    }
    let converter = result.get("converter.sha256").ok_or(Error::Metadata)?;
    if !valid_hex(converter) {
        return Err(Error::Metadata);
    }
    Ok(())
}

fn valid_hex(bytes: &[u8]) -> bool {
    bytes.len() == 64
        && bytes
            .iter()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn storage_shape(name: &str, original: &[usize]) -> Vec<usize> {
    if name == "encoder.pre_encode.conv.2.weight" || name == "encoder.pre_encode.conv.5.weight" {
        vec![3, 3, 256]
    } else if name == "encoder.pre_encode.conv.0.weight" {
        vec![256, 3, 3, 1]
    } else if name == "encoder.pre_encode.conv.3.weight"
        || name == "encoder.pre_encode.conv.6.weight"
    {
        vec![256, 1, 1, 256]
    } else if name.ends_with(".conv.depthwise_conv.weight") {
        vec![9, 1024]
    } else {
        original.to_vec()
    }
}
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|b| {
            [
                DIGITS[(b >> 4) as usize] as char,
                DIGITS[(b & 15) as usize] as char,
            ]
        })
        .collect()
}

pub fn q8_eligible(name: &str, shape: &[usize]) -> bool {
    shape.len() == 2
        && name.ends_with(".weight")
        && (name.contains(".feed_forward")
            || name.contains(".self_attn.linear_")
            || name.starts_with("joint."))
}

pub fn expected_shapes() -> BTreeMap<String, Vec<usize>> {
    let mut shapes = BTreeMap::new();
    let mut put = |name: String, shape: &[usize]| {
        shapes.insert(name, shape.to_vec());
    };
    put("preprocessor.featurizer.window".into(), &[400]);
    put("preprocessor.featurizer.fb".into(), &[1, 128, 257]);
    put("encoder.pre_encode.out.weight".into(), &[1024, 4096]);
    put("encoder.pre_encode.out.bias".into(), &[1024]);
    for index in [0, 2, 3, 5, 6] {
        put(
            format!("encoder.pre_encode.conv.{index}.weight"),
            if index == 3 || index == 6 {
                &[256, 256, 1, 1]
            } else {
                &[256, 1, 3, 3]
            },
        );
        put(format!("encoder.pre_encode.conv.{index}.bias"), &[256]);
    }
    for layer in 0..24 {
        let prefix = format!("encoder.layers.{layer}");
        for norm in [
            "norm_feed_forward1",
            "norm_feed_forward2",
            "norm_self_att",
            "norm_conv",
            "norm_out",
        ] {
            for suffix in ["weight", "bias"] {
                put(format!("{prefix}.{norm}.{suffix}"), &[1024]);
            }
        }
        for ff in ["feed_forward1", "feed_forward2"] {
            put(format!("{prefix}.{ff}.linear1.weight"), &[4096, 1024]);
            put(format!("{prefix}.{ff}.linear2.weight"), &[1024, 4096]);
        }
        put(
            format!("{prefix}.conv.pointwise_conv1.weight"),
            &[2048, 1024, 1],
        );
        put(
            format!("{prefix}.conv.pointwise_conv2.weight"),
            &[1024, 1024, 1],
        );
        put(
            format!("{prefix}.conv.depthwise_conv.weight"),
            &[1024, 1, 9],
        );
        for suffix in ["weight", "bias", "running_mean", "running_var"] {
            put(format!("{prefix}.conv.batch_norm.{suffix}"), &[1024]);
        }
        put(format!("{prefix}.conv.batch_norm.num_batches_tracked"), &[]);
        for suffix in ["pos_bias_u", "pos_bias_v"] {
            put(format!("{prefix}.self_attn.{suffix}"), &[8, 128]);
        }
        for suffix in ["q", "k", "v", "out", "pos"] {
            put(
                format!("{prefix}.self_attn.linear_{suffix}.weight"),
                &[1024, 1024],
            );
        }
    }
    put("decoder.prediction.embed.weight".into(), &[8193, 640]);
    for layer in 0..2 {
        for source in ["ih", "hh"] {
            put(
                format!("decoder.prediction.dec_rnn.lstm.weight_{source}_l{layer}"),
                &[2560, 640],
            );
            put(
                format!("decoder.prediction.dec_rnn.lstm.bias_{source}_l{layer}"),
                &[2560],
            );
        }
    }
    for (name, input, output) in [
        ("joint.enc", 1024, 640),
        ("joint.pred", 640, 640),
        ("joint.joint_net.2", 640, 8198),
    ] {
        put(format!("{name}.weight"), &[output, input]);
        put(format!("{name}.bias"), &[output]);
    }
    shapes
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_original_manifest_and_quantization_scope() {
        let shapes = expected_shapes();
        assert_eq!(shapes.len(), 725);
        assert!(!q8_eligible(
            "decoder.prediction.embed.weight",
            &[8193, 640]
        ));
        assert!(!q8_eligible("encoder.pre_encode.out.weight", &[1024, 4096]));
        assert!(!q8_eligible(
            "encoder.layers.0.conv.pointwise_conv1.weight",
            &[2048, 1024, 1]
        ));
        assert!(q8_eligible(
            "encoder.layers.0.self_attn.linear_q.weight",
            &[1024, 1024]
        ));
    }
    #[test]
    fn malformed_buffer_returns_error_without_panicking() {
        for len in 0..80 {
            assert!(Weights::load(&vec![0; len], 3_000_000_000).is_err());
        }
        let mut header = Vec::new();
        header.extend_from_slice(MAGIC);
        header.extend_from_slice(&VERSION.to_le_bytes());
        header.extend_from_slice(&725u64.to_le_bytes());
        header.extend_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(
            Weights::load(&header, 3_000_000_000),
            Err(Error::Metadata) | Err(Error::Bounds)
        ));
    }
    #[test]
    fn rowq8_pairs_reject_missing_scales_wrong_axis_and_duplicate_float() {
        let name = "joint.enc.weight".to_string();
        let expected = BTreeMap::from([(name.clone(), vec![3, 2])]);
        let mut entries = BTreeMap::from([(
            format!("{name}.rowq8_values"),
            Descriptor {
                shape: vec![3, 2],
                kind: 24,
                offset: 0,
                length: 6,
            },
        )]);
        assert!(validate_descriptors(&entries, &expected).is_err());
        entries.insert(
            format!("{name}.rowq8_scales"),
            Descriptor {
                shape: vec![2],
                kind: 0,
                offset: 32,
                length: 8,
            },
        );
        assert!(validate_descriptors(&entries, &expected).is_err());
        entries.insert(
            format!("{name}.rowq8_scales"),
            Descriptor {
                shape: vec![3],
                kind: 0,
                offset: 32,
                length: 12,
            },
        );
        assert!(validate_descriptors(&entries, &expected).is_ok());
        entries.insert(
            name,
            Descriptor {
                shape: vec![3, 2],
                kind: 0,
                offset: 64,
                length: 24,
            },
        );
        assert!(validate_descriptors(&entries, &expected).is_err());
    }
}
