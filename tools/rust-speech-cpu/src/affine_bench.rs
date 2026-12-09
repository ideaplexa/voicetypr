use std::{collections::BTreeMap, path::Path, sync::Arc};

use crate::{digest, kernels::matmul::affine::AffineWeights, Error};

pub const TABLE_SHA256: &str = "29ce76f768e567b9aaba818feb106cba78c19785e4ec998e72448bc72e998f00";
const TABLE_BYTES: u64 = 536_695_320;

pub(crate) struct Fixture {
    weights: BTreeMap<String, Arc<AffineWeights>>,
}

pub(crate) fn load(path: &Path) -> Result<Arc<Fixture>, Error> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|_| Error::Model)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(TABLE_BYTES as usize + 1)
        .map_err(|_| Error::Limit)?;
    file.take(TABLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Model)?;
    if bytes.len() as u64 != TABLE_BYTES
        || digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != TABLE_SHA256
    {
        return Err(Error::Model);
    }
    Ok(Arc::new(Fixture {
        weights: parse(&bytes)?,
    }))
}

impl Fixture {
    pub(crate) fn weight(&self, name: &str) -> Option<Arc<AffineWeights>> {
        self.weights.get(name).cloned()
    }
}

fn parse(mut rest: &[u8]) -> Result<BTreeMap<String, Arc<AffineWeights>>, Error> {
    fn u32(rest: &mut &[u8]) -> Result<usize, Error> {
        let word = rest.split_off(..4).ok_or(Error::Model)?;
        Ok(u32::from_le_bytes(word.try_into().map_err(|_| Error::Model)?) as usize)
    }
    if rest.split_off(..8).ok_or(Error::Model)? != b"VCAFF001" || u32(&mut rest)? != 219 {
        return Err(Error::Model);
    }
    let mut weights = BTreeMap::new();
    for _ in 0..219 {
        let name_len = u32(&mut rest)?;
        let n = u32(&mut rest)?;
        let k = u32(&mut rest)?;
        if !(1..=128).contains(&name_len) || !(1..=8198).contains(&n) || !(1..=4096).contains(&k) {
            return Err(Error::Model);
        }
        let name = std::str::from_utf8(rest.split_off(..name_len).ok_or(Error::Model)?)
            .map_err(|_| Error::Model)?;
        let values = rest.split_off(..n * k).ok_or(Error::Model)?;
        let zero_points = rest.split_off(..n).ok_or(Error::Model)?;
        let scales: Vec<f32> = rest
            .split_off(..4 * n)
            .ok_or(Error::Model)?
            .chunks_exact(4)
            .map(|x| f32::from_le_bytes(x.try_into().unwrap()))
            .collect();
        let packed =
            AffineWeights::pack(values, &scales, zero_points, k).map_err(|_| Error::Model)?;
        if weights.insert(name.to_owned(), Arc::new(packed)).is_some() {
            return Err(Error::Model);
        }
    }
    if !rest.is_empty() {
        return Err(Error::Model);
    }
    Ok(weights)
}
