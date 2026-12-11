//! Reads one string value from the GGUF metadata header without loading tensors.

const MAX_KEYS: usize = 64;

pub(crate) struct BadHeader;

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BadHeader> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(BadHeader)?;
        self.0 = tail;
        Ok(head)
    }
    fn u32(&mut self) -> Result<u32, BadHeader> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| BadHeader)?,
        ))
    }
    fn size(&mut self) -> Result<usize, BadHeader> {
        let v = u64::from_le_bytes(self.take(8)?.try_into().map_err(|_| BadHeader)?);
        usize::try_from(v).map_err(|_| BadHeader)
    }
    fn text(&mut self, limit: usize) -> Result<&'a str, BadHeader> {
        let n = self.size()?;
        if n > limit {
            return Err(BadHeader);
        }
        std::str::from_utf8(self.take(n)?).map_err(|_| BadHeader)
    }
}

pub(crate) fn meta_text<'a>(bytes: &'a [u8], wanted: &str) -> Result<&'a str, BadHeader> {
    let mut r = Reader(bytes);
    if r.take(4)? != b"GGUF" || r.u32()? != 3 {
        return Err(BadHeader);
    }
    let _tensors = r.size()?;
    let keys = r.size()?;
    if keys > MAX_KEYS {
        return Err(BadHeader);
    }
    for _ in 0..keys {
        let key = r.text(256)?;
        match r.u32()? {
            8 => {
                let v = r.text(4 << 20)?;
                if key == wanted {
                    return Ok(v);
                }
            }
            4 => {
                r.u32()?;
            }
            _ => return Err(BadHeader),
        }
    }
    Err(BadHeader)
}
