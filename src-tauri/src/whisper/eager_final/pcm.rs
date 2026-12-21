use super::*;

pub(super) struct Pcm {
    pub(super) resampler: Option<StreamingResampler>,
    pub(super) buffer: Vec<f32>,
    pub(super) base: usize,
    pub(super) total: usize,
    pub(super) retain_from: usize,
    pub(super) eof: bool,
    pub(super) hash: Sha256,
}

impl Pcm {
    pub(super) fn new(rate: u32) -> Result<Self, Reason> {
        let resampler = (rate != 16_000)
            .then(|| StreamingResampler::new(rate as usize))
            .transpose()
            .map_err(|_| Reason::InputFormat)?;
        Ok(Self {
            resampler,
            buffer: Vec::with_capacity(
                native::WINDOW + native::LOOKAHEAD + native::HISTORY + CHUNK_FRAMES,
            ),
            base: 0,
            total: 0,
            retain_from: 0,
            eof: false,
            hash: Sha256::new(),
        })
    }

    pub(super) fn extend(&mut self, data: &[f32]) {
        update_hash(&mut self.hash, data);
        let skip = self.retain_from.saturating_sub(self.total).min(data.len());
        self.total += data.len();
        self.base += skip;
        self.buffer.extend_from_slice(&data[skip..]);
    }

    pub(super) fn push(&mut self, samples: &[i16]) -> Result<(), Reason> {
        let mono: Vec<_> = samples
            .iter()
            .map(|&s| f32::from(s) / f32::from(i16::MAX))
            .collect();
        if let Some(resampler) = self.resampler.as_mut() {
            let output = resampler.push(&mono).map_err(|_| Reason::InputFormat)?;
            self.extend(&output);
        } else {
            self.extend(&mono);
        }
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<(), Reason> {
        if let Some(resampler) = self.resampler.take() {
            self.extend(&resampler.finish().map_err(|_| Reason::InputFormat)?);
        }
        self.eof = true;
        Ok(())
    }

    pub(super) fn fill(
        &mut self,
        rx: &mpsc::Receiver<Vec<i16>>,
        signals: &Signals,
        need: usize,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), Reason> {
        if self.eof {
            return Ok(());
        }
        while self.total < need || signals.eof.load(Ordering::Acquire) {
            if signals.dropped.load(Ordering::Acquire) {
                return Err(Reason::TapGap);
            }
            if cancelled() {
                return Err(Reason::Cancelled);
            }
            let msg = if signals.eof.load(Ordering::Acquire) {
                match rx.try_recv() {
                    Ok(v) => Ok(v),
                    Err(_) => return self.flush(),
                }
            } else {
                rx.recv_timeout(TICK)
            };
            match msg {
                Ok(v) => {
                    signals.queued.fetch_sub(v.len(), Ordering::AcqRel);
                    self.push(&v)?
                }
                Err(mpsc::RecvTimeoutError::Disconnected)
                    if signals.eof.load(Ordering::Acquire) =>
                {
                    return self.flush()
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Reason::TapGap),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
        Ok(())
    }

    pub(super) fn recycle(
        &mut self,
        previous: Option<native::Window>,
        first: usize,
    ) -> Result<(), Reason> {
        if let Some(mut previous) = previous {
            previous.samples.append(&mut previous.lookahead);
            self.buffer = previous.samples;
        }
        let start = first
            .min(self.total)
            .checked_sub(self.base)
            .ok_or(Reason::Native)?;
        self.buffer.drain(..start);
        self.base += start;
        self.retain_from = first;
        Ok(())
    }

    pub(super) fn window(&mut self, first: usize, need: usize) -> Result<native::Window, Reason> {
        let available = self.total.min(need);
        let end = available.checked_sub(self.base).ok_or(Reason::Native)?;
        debug_assert!(need - first <= native::WINDOW + native::LOOKAHEAD + native::HISTORY);
        if end > self.buffer.len() {
            return Err(Reason::Native);
        }
        let lookahead = self.buffer.split_off(end);
        Ok(native::Window {
            samples: std::mem::take(&mut self.buffer),
            available,
            eof: self.eof,
            lookahead,
        })
    }

    pub(super) fn matches(&self, wav: &[f32]) -> bool {
        let mut digest = Sha256::new();
        update_hash(&mut digest, wav);
        self.eof && wav.len() == self.total && digest.finalize() == self.hash.clone().finalize()
    }
}

pub(super) fn update_hash(hash: &mut Sha256, data: &[f32]) {
    for chunk in data.chunks(256) {
        let mut bytes = [0; 1024];
        for (src, dst) in chunk.iter().zip(bytes.chunks_exact_mut(4)) {
            dst.copy_from_slice(&src.to_le_bytes());
        }
        hash.update(&bytes[..chunk.len() * 4]);
    }
}
