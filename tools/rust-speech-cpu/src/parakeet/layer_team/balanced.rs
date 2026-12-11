use super::{Error, AFFINE_TILE};
use crate::handoff_trace as trace;
use rayon::prelude::*;
use std::{cell::RefCell, marker::PhantomData, ops::Range, sync::OnceLock};

const LANES: usize = 16;

pub(super) type Extrema = (f32, f32);

pub(super) fn merge(a: Extrema, b: Extrema) -> Extrema {
    (a.0.min(b.0), a.1.max(b.1))
}

thread_local! {
    static TILE: RefCell<Vec<f32>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn with_tile<T>(len: usize, f: impl FnOnce(&mut [f32]) -> T) -> T {
    TILE.with(|cell| {
        let mut tile = cell.borrow_mut();
        if tile.len() < len {
            tile.resize(len, 0.0);
        }
        f(&mut tile[..len])
    })
}

const UNITS_PER_THREAD: usize = 16;

/// Splits a `rows` x `cols` output into (row tile, column block) units, enough
/// for every worker to take several, and lets the workers steal them one by one.
pub(super) fn for_each_share<F>(rows: usize, cols: usize, f: F) -> Result<Extrema, Error>
where
    F: Fn(Range<usize>, Range<usize>) -> Result<Extrema, Error> + Sync,
{
    if rows == 0 || cols == 0 || !cols.is_multiple_of(LANES) {
        return Err(Error::Shape);
    }
    let tiles = rows.div_ceil(AFFINE_TILE);
    let panels = cols / LANES;
    let threads = rayon::current_num_threads().max(1);
    let blocks = (UNITS_PER_THREAD * threads)
        .div_ceil(tiles)
        .clamp(1, panels);
    let col = |b: usize| b * panels / blocks * LANES;
    (0..tiles * blocks)
        .into_par_iter()
        .with_max_len(1)
        .map(|unit| {
            let (tile, block) = (unit / blocks, unit % blocks);
            let r = tile * AFFINE_TILE..((tile + 1) * AFFINE_TILE).min(rows);
            trace::task(|| f(r, col(block)..col(block + 1)))
        })
        .try_reduce(|| (0.0, 0.0), |a, b| Ok(merge(a, b)))
}

/// One lazily built value per row tile, shared by every column block of that tile.
pub(super) struct PerTile<T>(Vec<OnceLock<Result<T, Error>>>);

impl<T> PerTile<T> {
    pub(super) fn new(rows: usize) -> Self {
        Self(
            (0..rows.div_ceil(AFFINE_TILE))
                .map(|_| OnceLock::new())
                .collect(),
        )
    }

    pub(super) fn get(
        &self,
        rows: &Range<usize>,
        build: impl FnOnce() -> Result<T, Error>,
    ) -> Result<&T, Error> {
        let cell = self.0.get(rows.start / AFFINE_TILE).ok_or(Error::Shape)?;
        cell.get_or_init(build).as_ref().map_err(|e| *e)
    }
}

/// A row-major matrix that share closures write through. Every writer must
/// touch only the (rows, cols) rectangle `for_each_share` handed it; the
/// rectangles of one call never overlap.
#[derive(Clone, Copy)]
pub(super) struct Shared<'a> {
    ptr: *mut f32,
    rows: usize,
    cols: usize,
    _buffer: PhantomData<&'a mut [f32]>,
}

unsafe impl Send for Shared<'_> {}
unsafe impl Sync for Shared<'_> {}

impl<'a> Shared<'a> {
    pub(super) fn new(buffer: &'a mut [f32], cols: usize) -> Result<Self, Error> {
        if cols == 0 || !buffer.len().is_multiple_of(cols) {
            return Err(Error::Shape);
        }
        Ok(Self {
            ptr: buffer.as_mut_ptr(),
            rows: buffer.len() / cols,
            cols,
            _buffer: PhantomData,
        })
    }

    pub(super) fn rows(&self) -> usize {
        self.rows
    }

    pub(super) fn cols(&self) -> usize {
        self.cols
    }

    pub(super) fn as_mut_ptr(&self) -> *mut f32 {
        self.ptr
    }

    /// # Safety
    /// No other thread may touch this row segment during the call.
    pub(super) unsafe fn with_segment<T>(
        &self,
        row: usize,
        cols: Range<usize>,
        f: impl FnOnce(&mut [f32]) -> T,
    ) -> Result<T, Error> {
        if row >= self.rows || cols.start > cols.end || cols.end > self.cols {
            return Err(Error::Shape);
        }
        let start = row * self.cols + cols.start;
        Ok(f(unsafe {
            std::slice::from_raw_parts_mut(self.ptr.add(start), cols.len())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_cover_every_cell_once_for_all_worker_counts() {
        for workers in [1, 2, 3, 5, 6, 7, 8, 12, 16] {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap();
            for rows in [1, 5, 6, 7, 13, 24, 125, 126, 250] {
                for cols in [16, 48, 512, 1024, 4096] {
                    let shares = std::sync::Mutex::new(Vec::new());
                    pool.install(|| {
                        for_each_share(rows, cols, |r, c| {
                            shares.lock().unwrap().push((r, c));
                            Ok((0.0, 0.0))
                        })
                    })
                    .unwrap();
                    let mut hits = vec![0u8; rows * cols];
                    for (r, c) in shares.into_inner().unwrap() {
                        assert!(r.start.is_multiple_of(AFFINE_TILE) && !r.is_empty());
                        assert!(c.start.is_multiple_of(LANES) && c.end.is_multiple_of(LANES));
                        for row in r {
                            for cell in &mut hits[row * cols + c.start..row * cols + c.end] {
                                *cell += 1;
                            }
                        }
                    }
                    assert!(hits.iter().all(|&h| h == 1), "{workers} {rows} {cols}");
                }
            }
        }
    }
}
