use crate::kernels::matmul::{affine::AffineWeights, F32Weights, Q8Weights};
use std::collections::BTreeMap;
use std::sync::Arc;

#[path = "weights/sha256.rs"]
mod sha256;
use sha256::digest;

const SOURCE_REVISION: &str = "541d1f99c6b0c3cd0b11a95167540bb8edefd82b";
const SOURCE_SHA256: &str = "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d";
const NEMO_REVISION: &str = "2381f42f6979449b5b99538f8f80135831009b51";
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
    Cancelled,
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
            Self::Cancelled => "weights_cancelled",
        })
    }
}
impl std::error::Error for Error {}

pub(crate) enum TensorData {
    F32(Arc<F32Weights>),
    RowQ8(Arc<Q8Weights>),
    I64,
    PackedAffine(AffineWeights),
}
pub(crate) struct Tensor {
    pub shape: Vec<usize>,
    pub data: TensorData,
}
pub struct Weights {
    metadata: BTreeMap<String, Vec<u8>>,
    tensors: BTreeMap<String, Tensor>,
}

#[path = "weights/compact.rs"]
pub(crate) mod compact;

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
    #[cfg(test)]
    pub(crate) fn from_tensors(tensors: BTreeMap<String, Tensor>) -> Self {
        Self {
            metadata: BTreeMap::new(),
            tensors,
        }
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
        if recipe != b"rowq8_dense_activation_q8_experimental_v1" {
            return Err(Error::Metadata);
        }
        Ok(())
    }
}

type Metadata = BTreeMap<String, Vec<u8>>;

fn v3_source() -> String {
    format!("NVIDIA parakeet-tdt-0.6b-v3\nrevision={SOURCE_REVISION}\nsha256={SOURCE_SHA256}\nbytes=2509332480\nlicense=CC-BY-4.0\narchive_nemo=2.3.0rc5\noracle_nemo=2.4.0\noracle_revision={NEMO_REVISION}\n")
}
fn validate_source_metadata(result: &Metadata, expected_source: &str) -> Result<(), Error> {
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

fn expected_shapes() -> BTreeMap<String, Vec<usize>> {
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
