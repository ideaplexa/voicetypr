use super::*;
use crate::kernels::matmul::Backend;

pub const ROWQ8_BYTES: usize = 972_559_283;
pub const ROWQ8_SHA256: &str = "b4ff6b2fc07508f34887add42896d09fca1d4c0549db05f30176ac46062183b0";

fn scope(name: &str) -> bool {
    w7_scope(name) && !name.contains(".conv.pointwise_conv")
}

impl Weights {
    pub(crate) fn load_rowq8(
        bytes: &[u8],
        backend: Backend,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, Error> {
        if bytes.len() != ROWQ8_BYTES || hex(&digest_cancelable(bytes, cancelled)?) != ROWQ8_SHA256
        {
            return Err(Error::Hash);
        }
        let mut r = Reader::new(bytes);
        if r.take(8)? != b"VCW8PK01" {
            return Err(Error::Header);
        }
        let meta = r.usize64()?;
        let retained = r.usize64()?;
        let metadata = load_metadata(r.take(meta)?)?;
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
            let packed =
                AffineWeights::pack_for_backend(values, &scales, zero_points, k, 128, k4, backend)
                    .map_err(|err| match err {
                        crate::kernels::matmul::Error::Allocation => Error::Allocation,
                        _ => Error::Tensor,
                    })?;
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
        Ok(model)
    }
}
