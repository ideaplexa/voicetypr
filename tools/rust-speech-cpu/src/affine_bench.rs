use std::{collections::BTreeMap, path::Path, sync::Arc};

use crate::{digest, kernels::matmul::affine::AffineWeights, Error};

pub const TABLE_SHA256: &str = "29ce76f768e567b9aaba818feb106cba78c19785e4ec998e72448bc72e998f00";
const TABLE_BYTES: u64 = 536_695_320;

pub(crate) struct Fixture {
    weights: BTreeMap<String, Arc<AffineWeights>>,
    a7_layers: u32,
    reduced_range: bool,
    k4_layers: bool,
}

pub(crate) fn load(path: &Path) -> Result<Arc<Fixture>, Error> {
    let mode = std::env::var("VT_V7_REPLAY").unwrap_or_else(|_| "baseline".into());
    let a7_layers = match mode.as_str() {
        "baseline" | "w7" => 0,
        "a7" => 0xff_ffff ^ (1 << 17),
        other => u32::from_str_radix(other.strip_prefix("mix-").ok_or(Error::Model)?, 16)
            .map_err(|_| Error::Model)?,
    };
    if a7_layers > 0xff_ffff || a7_layers & (1 << 17) != 0 {
        return Err(Error::Model);
    }
    let reduced_range = mode != "baseline";
    let k4_layers = reduced_range && std::env::var_os("VT_V7_WIDENED").is_none();
    let with_pointwise = std::env::var_os("VT_V7_KEEP_F32_POINTWISE").is_none();
    let bytes = checked_table(path, TABLE_BYTES, TABLE_SHA256)?;
    let mut weights = parse(&bytes, b"VCAFF001", 219, 128, k4_layers, |name| {
        !reduced_range || layer_index(name).is_none_or(|i| i == 17 || a7_layers & (1 << i) != 0)
    })?;
    drop(bytes);
    if reduced_range && a7_layers.count_ones() < 23 {
        let w7 = std::env::var_os("VT_V7_W7_WEIGHTS").ok_or(Error::Model)?;
        let bytes = checked_table(
            Path::new(&w7),
            580_946_138,
            option_env!("VT_V7_W7_SHA").ok_or(Error::Model)?,
        )?;
        weights.extend(parse(&bytes, b"VCAFF007", 253, 64, k4_layers, |name| {
            layer_index(name).is_some_and(|i| i != 17 && a7_layers & (1 << i) == 0)
                && (with_pointwise || !name.contains(".conv.pointwise_conv"))
        })?);
    }
    if reduced_range && a7_layers != 0 && with_pointwise {
        let p8 = std::env::var_os("VT_V7_P8_WEIGHTS").ok_or(Error::Model)?;
        let bytes = checked_table(
            Path::new(&p8),
            72_707_316,
            option_env!("VT_V7_P8_SHA").ok_or(Error::Model)?,
        )?;
        weights.extend(parse(&bytes, b"VCPOINT8", 46, 128, k4_layers, |name| {
            layer_index(name).is_some_and(|i| a7_layers & (1 << i) != 0)
        })?);
    }
    Ok(Arc::new(Fixture {
        weights,
        a7_layers,
        reduced_range,
        k4_layers,
    }))
}

fn checked_table(path: &Path, length: u64, hash: &str) -> Result<Vec<u8>, Error> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|_| Error::Model)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length as usize + 1)
        .map_err(|_| Error::Limit)?;
    file.take(length + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Model)?;
    if bytes.len() as u64 != length
        || digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            != hash
    {
        return Err(Error::Model);
    }
    Ok(bytes)
}

fn layer_index(name: &str) -> Option<u32> {
    let i: u32 = name
        .strip_prefix("encoder.layers.")?
        .split('.')
        .next()?
        .parse()
        .ok()?;
    (i < 24).then_some(i)
}

impl Fixture {
    pub(crate) fn compact_w7(weights: BTreeMap<String, Arc<AffineWeights>>) -> Arc<Self> {
        Arc::new(Self {
            weights,
            a7_layers: 0,
            reduced_range: true,
            k4_layers: true,
        })
    }

    pub(crate) fn weight(&self, name: &str) -> Option<Arc<AffineWeights>> {
        self.weights.get(name).cloned()
    }

    pub(crate) fn activation_max(&self, name: &str) -> i32 {
        if layer_index(name).is_some_and(|i| self.a7_layers & (1 << i) != 0) {
            127
        } else {
            255
        }
    }

    pub(crate) fn pointwise(&self, name: &str) -> bool {
        self.reduced_range
            && name.contains(".conv.pointwise_conv")
            && self.weights.contains_key(name)
    }

    pub(crate) fn k4(&self, name: &str) -> bool {
        self.k4_layers && layer_index(name).is_some_and(|i| i != 17)
    }

    pub(crate) fn uses_k4(&self) -> bool {
        self.k4_layers
    }
}

fn parse(
    mut rest: &[u8],
    magic: &[u8; 8],
    count: usize,
    midpoint: u8,
    k4_layers: bool,
    include: impl Fn(&str) -> bool,
) -> Result<BTreeMap<String, Arc<AffineWeights>>, Error> {
    fn u32(rest: &mut &[u8]) -> Result<usize, Error> {
        let word = rest.split_off(..4).ok_or(Error::Model)?;
        Ok(u32::from_le_bytes(word.try_into().map_err(|_| Error::Model)?) as usize)
    }
    if rest.split_off(..8).ok_or(Error::Model)? != magic || u32(&mut rest)? != count {
        return Err(Error::Model);
    }
    let mut weights = BTreeMap::new();
    for _ in 0..count {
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
        let scale_bytes = rest.split_off(..4 * n).ok_or(Error::Model)?;
        if !include(name) {
            continue;
        }
        let scales: Vec<f32> = scale_bytes
            .chunks_exact(4)
            .map(|x| f32::from_le_bytes(x.try_into().unwrap()))
            .collect();
        let k4 = k4_layers && layer_index(name).is_some_and(|i| i != 17);
        let packed = AffineWeights::pack_range(values, &scales, zero_points, k, midpoint, k4)
            .map_err(|_| Error::Model)?;
        if weights.insert(name.to_owned(), Arc::new(packed)).is_some() {
            return Err(Error::Model);
        }
    }
    if !rest.is_empty() {
        return Err(Error::Model);
    }
    Ok(weights)
}
