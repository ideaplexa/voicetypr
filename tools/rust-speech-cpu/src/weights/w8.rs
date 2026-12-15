use super::super::{models, validate_source_metadata};
use super::*;
use crate::kernels::matmul::Backend;

const ULTRA_SOURCE: &str = concat!(
    "Moondream parakeet-ultra\n",
    "revision=73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b\n",
    "base=NVIDIA parakeet-tdt-0.6b-v3\n",
    "base_revision=541d1f99c6b0c3cd0b11a95167540bb8edefd82b\n",
    "sha256=4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2\n",
    "bytes=2509322240\nlicense=CC-BY-4.0\n",
    "archive_nemo=2.3.0rc5\noracle_nemo=2.4.0\n",
    "oracle_revision=2381f42f6979449b5b99538f8f80135831009b51\n",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowQ8Model {
    ParakeetV3,
    ParakeetUltra,
}

#[derive(Clone, Copy, Debug)]
pub struct RowQ8Pack {
    pub model: RowQ8Model,
    pub bytes: usize,
    pub sha256: &'static str,
}

pub const ROWQ8_PACKS: [RowQ8Pack; 2] = [
    RowQ8Pack {
        model: RowQ8Model::ParakeetV3,
        bytes: 972_559_283,
        sha256: "b4ff6b2fc07508f34887add42896d09fca1d4c0549db05f30176ac46062183b0",
    },
    RowQ8Pack {
        model: RowQ8Model::ParakeetUltra,
        bytes: 972_559_368,
        sha256: "2328e0b79dc4937db6b79f32baef537e29023a5553938d87b62ad068d66cda49",
    },
];

impl RowQ8Model {
    fn source(self) -> &'static str {
        match self {
            Self::ParakeetV3 => models::PARAKEET_V3.source_txt,
            Self::ParakeetUltra => ULTRA_SOURCE,
        }
    }
}

fn pinned_pack(bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Result<RowQ8Model, Error> {
    if !ROWQ8_PACKS.iter().any(|pack| pack.bytes == bytes.len()) {
        return Err(Error::Hash);
    }
    let digest = hex(&digest_cancelable(bytes, cancelled)?);
    ROWQ8_PACKS
        .iter()
        .find(|pack| pack.bytes == bytes.len() && pack.sha256 == digest)
        .map(|pack| pack.model)
        .ok_or(Error::Hash)
}

fn scope(name: &str) -> bool {
    w7_scope(name) && !name.contains(".conv.pointwise_conv")
}

impl Weights {
    pub(crate) fn load_rowq8(
        bytes: &[u8],
        backend: Backend,
        int8_sme: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(Self, RowQ8Model), Error> {
        let source = pinned_pack(bytes, cancelled)?;
        let mut r = Reader::new(bytes);
        if r.take(8)? != b"VCW8PK01" {
            return Err(Error::Header);
        }
        let meta = r.usize64()?;
        let retained = r.usize64()?;
        let expected_source = source.source();
        let metadata = read_metadata_source(r.take(meta)?, expected_source)?;
        validate_source_metadata(&metadata, expected_source)?;
        let retained = r.take(retained)?;
        let mut expected = expected_shapes();
        let mut tensors = BTreeMap::new();
        let k4 = matches!(
            backend,
            Backend::Neon | Backend::NeonDotprod | Backend::NeonI8mm
        );
        let count = r.u32()? as usize;
        if count != expected.keys().filter(|name| scope(name)).count() {
            return Err(Error::Header);
        }
        for _ in 0..count {
            check_cancelled(cancelled)?;
            let id_len = r.u16()? as usize;
            let n = r.u32()? as usize;
            let k = r.u32()? as usize;
            let name = std::str::from_utf8(r.take(id_len)?).map_err(|_| Error::Tensor)?;
            if !scope(name) {
                return Err(Error::Tensor);
            }
            let shape = expected.remove(name).ok_or(Error::Tensor)?;
            if shape.as_slice() != [n, k] {
                return Err(Error::Shape);
            }
            let values = r.take(n * k)?;
            let zero_points = r.take(n)?;
            let scales = f32_values(r.take(n * 4)?)?;
            let map = |err| match err {
                crate::kernels::matmul::Error::Allocation => Error::Allocation,
                _ => Error::Tensor,
            };
            let packed = if int8_sme {
                #[cfg(kleidiai_sme)]
                {
                    AffineWeights::pack_sme_u8(values, &scales, zero_points, k, 128).map_err(map)?
                }
                #[cfg(not(kleidiai_sme))]
                return Err(Error::Tensor);
            } else {
                AffineWeights::pack_for_backend(values, &scales, zero_points, k, 128, k4, backend)
                    .map_err(map)?
            };
            tensors.insert(
                name.to_owned(),
                Tensor {
                    shape,
                    data: TensorData::PackedAffine(packed),
                },
            );
        }
        if !r.done() {
            return Err(Error::Bounds);
        }
        load_retained(retained, &mut expected, &mut tensors, cancelled)?;
        let model = Self { metadata, tensors };
        model.validate_parakeet()?;
        Ok((model, source))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rowq8_accepts_only_the_two_pinned_packs() {
        assert_eq!(pinned_pack(&[0; 64], &|| false), Err(Error::Hash));
        let wrong_bytes_at_pinned_size = vec![0; ROWQ8_PACKS[0].bytes];
        assert_eq!(
            pinned_pack(&wrong_bytes_at_pinned_size, &|| false),
            Err(Error::Hash)
        );
        assert_ne!(ROWQ8_PACKS[0].sha256, ROWQ8_PACKS[1].sha256);
        assert_eq!(ROWQ8_PACKS[0].model, RowQ8Model::ParakeetV3);
        assert_eq!(ROWQ8_PACKS[1].model, RowQ8Model::ParakeetUltra);
        assert_eq!(
            RowQ8Model::ParakeetV3.source(),
            models::PARAKEET_V3.source_txt
        );
        assert_ne!(
            RowQ8Model::ParakeetUltra.source(),
            models::PARAKEET_V3.source_txt
        );
    }
}
