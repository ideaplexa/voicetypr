use super::WIDTH;

pub(super) const QUERY_TILE: usize = 4;
#[cfg(any(test, target_arch = "x86_64", target_arch = "aarch64"))]
const HEAD_DIM: usize = 128;

pub(super) struct FastAttention {
    #[cfg(target_arch = "x86_64")]
    packed: x86::Packed,
    #[cfg(target_arch = "aarch64")]
    packed: arm::Packed,
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    unsupported: std::convert::Infallible,
}

impl FastAttention {
    pub(super) fn new(
        k: &[f32],
        p: &[f32],
        v: &[f32],
        frames: usize,
        valid: usize,
    ) -> Option<Self> {
        Self::build(k, p, v, frames, valid, false)
    }

    pub(super) fn new_team(
        k: &[f32],
        p: &[f32],
        v: &[f32],
        frames: usize,
        valid: usize,
    ) -> Option<Self> {
        Self::build(k, p, v, frames, valid, true)
    }

    fn build(
        k: &[f32],
        p: &[f32],
        v: &[f32],
        frames: usize,
        valid: usize,
        team: bool,
    ) -> Option<Self> {
        if valid == 0
            || valid > frames
            || k.len() != frames.checked_mul(WIDTH)?
            || v.len() != k.len()
            || p.len() != frames.checked_mul(2)?.checked_sub(1)?.checked_mul(WIDTH)?
        {
            return None;
        }
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma") {
            return Some(Self {
                packed: unsafe { x86::Packed::new(k, p, v, frames, valid, team) },
            });
        }
        #[cfg(target_arch = "aarch64")]
        return Some(Self {
            packed: unsafe { arm::Packed::new(k, p, v, frames, valid, team) },
        });
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let _ = team;
        #[cfg(not(target_arch = "aarch64"))]
        None
    }

    pub(super) fn scores(
        &self,
        q: &[f32],
        u: &[f32],
        b: &[f32],
        t: usize,
        head: usize,
        scores: &mut [f32],
    ) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        self.packed.scores(q, u, b, t, head, scores);
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = (q, u, b, t, head, scores);
            match self.unsupported {}
        }
    }

    pub(super) fn av(&self, probabilities: &[f32], t: usize, head: usize, context: &mut [f32]) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        self.packed.av(probabilities, t, head, context);
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = (probabilities, t, head, context);
            match self.unsupported {}
        }
    }

    pub(super) fn av_local(&self, probabilities: &[f32], head: usize, context: &mut [f32]) {
        #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
        self.packed.av_local(probabilities, head, context);
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = (probabilities, head, context);
            match self.unsupported {}
        }
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{HEAD_DIM, QUERY_TILE, WIDTH};
    use std::arch::x86_64::*;
    use std::mem::MaybeUninit;

    const HEADS: usize = WIDTH / HEAD_DIM;
    const PANEL: usize = 16;
    const MASKED: f32 = -10000.0;
    const SCALE: f32 = 11.313_708;

    pub(super) struct Packed {
        k: Vec<f32>,
        p: Vec<f32>,
        v: Vec<f32>,
        frames: usize,
        valid: usize,
    }

    impl Packed {
        #[target_feature(enable = "avx2,fma")]
        pub(super) unsafe fn new(
            k: &[f32],
            p: &[f32],
            v: &[f32],
            frames: usize,
            valid: usize,
            team: bool,
        ) -> Self {
            let positions = 2 * frames - 1;
            let mut pv = Box::<[f32]>::new_uninit_slice(valid * WIDTH);
            let panel_len = PANEL * valid;
            if team {
                use rayon::prelude::*;
                crate::handoff_trace::region(crate::handoff_trace::Site::AttentionPackV, || {
                    pv.par_chunks_mut(panel_len)
                        .enumerate()
                        .for_each(|(panel, dest)| {
                            crate::handoff_trace::task(|| unsafe {
                                pack_value_panel(v, valid, panel, dest)
                            })
                        })
                });
            } else {
                for (panel, dest) in pv.chunks_mut(panel_len).enumerate() {
                    pack_value_panel(v, valid, panel, dest);
                }
            }
            Self {
                k: pack_transposed(k, valid, team),
                p: pack_transposed(p, positions, team),
                v: pv.assume_init().into_vec(),
                frames,
                valid,
            }
        }

        fn rows(&self, t: usize, head: usize) -> usize {
            assert!(t < self.valid && head < HEADS);
            (self.valid - t).min(QUERY_TILE)
        }

        pub(super) fn scores(
            &self,
            q: &[f32],
            u: &[f32],
            b: &[f32],
            t: usize,
            head: usize,
            scores: &mut [f32],
        ) {
            let rows = self.rows(t, head);
            assert_eq!(q.len(), self.frames * WIDTH);
            assert_eq!(u.len(), WIDTH);
            assert_eq!(b.len(), WIDTH);
            assert_eq!(scores.len(), rows * self.frames);
            unsafe {
                match rows {
                    4 => self.score_tile::<4>(q, u, b, t, head, scores),
                    3 => self.score_tile::<3>(q, u, b, t, head, scores),
                    2 => self.score_tile::<2>(q, u, b, t, head, scores),
                    1 => self.score_tile::<1>(q, u, b, t, head, scores),
                    _ => unreachable!(),
                }
            }
        }

        #[target_feature(enable = "avx2,fma")]
        unsafe fn score_tile<const ROWS: usize>(
            &self,
            q: &[f32],
            u: &[f32],
            b: &[f32],
            t: usize,
            head: usize,
            scores: &mut [f32],
        ) {
            let start = head * HEAD_DIM;
            let mut qu = [[0.0; HEAD_DIM]; QUERY_TILE];
            let mut qb = [[0.0; HEAD_DIM]; QUERY_TILE];
            let scale = _mm256_set1_ps(SCALE);
            for r in 0..ROWS {
                let source = (t + r) * WIDTH + start;
                let query = &q[source..source + HEAD_DIM];
                for d in 0..HEAD_DIM {
                    qu[r][d] = query[d] + u[start + d];
                    qb[r][d] = query[d] + b[start + d];
                }
                scores[r * self.frames + self.valid..(r + 1) * self.frames].fill(MASKED);
            }
            let lhs_u = qu.each_ref().map(|row| row.as_ptr());
            let lhs_b = qb.each_ref().map(|row| row.as_ptr());
            let k = self
                .k
                .as_ptr()
                .add(head * self.valid.next_multiple_of(PANEL) * HEAD_DIM);
            for s in (0..self.valid).step_by(PANEL) {
                let panel = multiply::<ROWS>(lhs_u, k.add(s * HEAD_DIM), HEAD_DIM);
                let count = (self.valid - s).min(PANEL);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let dest = scores.as_mut_ptr().add(r * self.frames + s);
                    if count == PANEL {
                        _mm256_storeu_ps(dest, row[0]);
                        _mm256_storeu_ps(dest.add(8), row[1]);
                    } else {
                        let tail = lanes(row);
                        std::ptr::copy_nonoverlapping(tail.as_ptr(), dest, count);
                    }
                }
            }

            let pos_stride = (2 * self.frames - 1).next_multiple_of(PANEL);
            let p = self.p.as_ptr().add(head * pos_stride * HEAD_DIM);
            let shift = self.frames - 1 - t;
            let first = (shift + 1 - ROWS) / PANEL * PANEL;
            for pos in (first..shift + self.valid).step_by(PANEL) {
                let panel = multiply::<ROWS>(lhs_b, p.add(pos * HEAD_DIM), HEAD_DIM);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let offset = shift - r;
                    let start = pos.max(offset);
                    let end = (pos + PANEL).min(offset + self.valid);
                    if start >= end {
                        continue;
                    }
                    let dest = scores.as_mut_ptr().add(r * self.frames + start - offset);
                    if end - start == PANEL {
                        let low = _mm256_add_ps(_mm256_loadu_ps(dest), row[0]);
                        let high = _mm256_add_ps(_mm256_loadu_ps(dest.add(8)), row[1]);
                        _mm256_storeu_ps(dest, _mm256_div_ps(low, scale));
                        _mm256_storeu_ps(dest.add(8), _mm256_div_ps(high, scale));
                    } else {
                        let tail = lanes(row);
                        for (i, &x) in tail[start - pos..end - pos].iter().enumerate() {
                            *dest.add(i) = (*dest.add(i) + x) / SCALE;
                        }
                    }
                }
            }
        }

        pub(super) fn av(&self, probabilities: &[f32], t: usize, head: usize, context: &mut [f32]) {
            let rows = self.rows(t, head);
            assert_eq!(context.len(), self.frames * WIDTH);
            self.av_local(
                probabilities,
                head,
                &mut context[t * WIDTH..(t + rows) * WIDTH],
            );
        }

        pub(super) fn av_local(&self, probabilities: &[f32], head: usize, context: &mut [f32]) {
            let rows = context.len() / WIDTH;
            assert!(head < HEADS && (1..=QUERY_TILE).contains(&rows));
            assert_eq!(context.len(), rows * WIDTH);
            assert_eq!(probabilities.len(), rows * self.frames);
            unsafe {
                match rows {
                    4 => self.av_tile::<4>(probabilities, head, context),
                    3 => self.av_tile::<3>(probabilities, head, context),
                    2 => self.av_tile::<2>(probabilities, head, context),
                    1 => self.av_tile::<1>(probabilities, head, context),
                    _ => unreachable!(),
                }
            }
        }

        #[target_feature(enable = "avx2,fma")]
        unsafe fn av_tile<const ROWS: usize>(
            &self,
            probabilities: &[f32],
            head: usize,
            context: &mut [f32],
        ) {
            let lhs = std::array::from_fn(|r| {
                if r < ROWS {
                    probabilities.as_ptr().add(r * self.frames)
                } else {
                    probabilities.as_ptr()
                }
            });
            let start = head * HEAD_DIM;
            for d in (0..HEAD_DIM).step_by(PANEL) {
                let rhs = self.v.as_ptr().add((start + d) * self.valid);
                let panel = multiply::<ROWS>(lhs, rhs, self.valid);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let dest = context.as_mut_ptr().add(r * WIDTH + start + d);
                    _mm256_storeu_ps(dest, row[0]);
                    _mm256_storeu_ps(dest.add(8), row[1]);
                }
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2,fma")]
    unsafe fn multiply<const ROWS: usize>(
        lhs: [*const f32; QUERY_TILE],
        rhs: *const f32,
        depth: usize,
    ) -> [[__m256; 2]; QUERY_TILE] {
        let mut acc = [[_mm256_setzero_ps(); 2]; QUERY_TILE];
        for k in 0..depth {
            let low = _mm256_loadu_ps(rhs.add(k * PANEL));
            let high = _mm256_loadu_ps(rhs.add(k * PANEL + 8));
            for r in 0..ROWS {
                let a = _mm256_set1_ps(*lhs[r].add(k));
                acc[r][0] = _mm256_fmadd_ps(a, low, acc[r][0]);
                acc[r][1] = _mm256_fmadd_ps(a, high, acc[r][1]);
            }
        }
        acc
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn lanes(tile: [__m256; 2]) -> [f32; PANEL] {
        let mut out = [0.0; PANEL];
        _mm256_storeu_ps(out.as_mut_ptr(), tile[0]);
        _mm256_storeu_ps(out.as_mut_ptr().add(8), tile[1]);
        out
    }

    #[target_feature(enable = "avx2")]
    unsafe fn pack_value_panel(
        v: &[f32],
        valid: usize,
        panel: usize,
        dest: &mut [MaybeUninit<f32>],
    ) {
        let d = panel * PANEL;
        for s in 0..valid {
            let source = v.as_ptr().add(s * WIDTH + d);
            let dest = dest.as_mut_ptr().add(s * PANEL).cast::<f32>();
            _mm256_storeu_ps(dest, _mm256_loadu_ps(source));
            _mm256_storeu_ps(dest.add(8), _mm256_loadu_ps(source.add(8)));
        }
    }

    #[target_feature(enable = "avx2")]
    unsafe fn pack_transposed(input: &[f32], rows: usize, team: bool) -> Vec<f32> {
        let padded = rows.next_multiple_of(PANEL);
        let mut packed = Box::<[f32]>::new_uninit_slice(padded * WIDTH);
        if team {
            use rayon::prelude::*;
            crate::handoff_trace::region(crate::handoff_trace::Site::AttentionPackHead, || {
                packed
                    .par_chunks_mut(padded * HEAD_DIM)
                    .enumerate()
                    .for_each(|(head, dest)| {
                        crate::handoff_trace::task(|| unsafe { pack_head(input, rows, head, dest) })
                    })
            });
        } else {
            for (head, dest) in packed.chunks_mut(padded * HEAD_DIM).enumerate() {
                pack_head(input, rows, head, dest);
            }
        }
        packed.assume_init().into_vec()
    }

    #[target_feature(enable = "avx2")]
    unsafe fn pack_head(input: &[f32], rows: usize, head: usize, packed: &mut [MaybeUninit<f32>]) {
        {
            for row in (0..rows).step_by(PANEL) {
                let source = input.as_ptr().add(row * WIDTH + head * HEAD_DIM);
                let dest = packed.as_mut_ptr().add(row * HEAD_DIM);
                let count = (rows - row).min(PANEL);
                if count == PANEL {
                    for d in (0..HEAD_DIM).step_by(8) {
                        transpose8(source.add(d), dest.add(d * PANEL).cast());
                        transpose8(source.add(8 * WIDTH + d), dest.add(d * PANEL + 8).cast());
                    }
                } else {
                    for d in 0..HEAD_DIM {
                        for r in 0..count {
                            dest.add(d * PANEL + r)
                                .write(MaybeUninit::new(*source.add(r * WIDTH + d)));
                        }
                        for r in count..PANEL {
                            dest.add(d * PANEL + r).write(MaybeUninit::new(0.0));
                        }
                    }
                }
            }
        }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn transpose8(source: *const f32, dest: *mut f32) {
        let r: [__m256; 8] = std::array::from_fn(|i| _mm256_loadu_ps(source.add(i * WIDTH)));
        let a = [
            _mm256_unpacklo_ps(r[0], r[1]),
            _mm256_unpackhi_ps(r[0], r[1]),
            _mm256_unpacklo_ps(r[2], r[3]),
            _mm256_unpackhi_ps(r[2], r[3]),
            _mm256_unpacklo_ps(r[4], r[5]),
            _mm256_unpackhi_ps(r[4], r[5]),
            _mm256_unpacklo_ps(r[6], r[7]),
            _mm256_unpackhi_ps(r[6], r[7]),
        ];
        let b = [
            _mm256_shuffle_ps::<0x44>(a[0], a[2]),
            _mm256_shuffle_ps::<0xee>(a[0], a[2]),
            _mm256_shuffle_ps::<0x44>(a[1], a[3]),
            _mm256_shuffle_ps::<0xee>(a[1], a[3]),
            _mm256_shuffle_ps::<0x44>(a[4], a[6]),
            _mm256_shuffle_ps::<0xee>(a[4], a[6]),
            _mm256_shuffle_ps::<0x44>(a[5], a[7]),
            _mm256_shuffle_ps::<0xee>(a[5], a[7]),
        ];
        for i in 0..4 {
            _mm256_storeu_ps(
                dest.add(i * PANEL),
                _mm256_permute2f128_ps::<0x20>(b[i], b[i + 4]),
            );
            _mm256_storeu_ps(
                dest.add((i + 4) * PANEL),
                _mm256_permute2f128_ps::<0x31>(b[i], b[i + 4]),
            );
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod arm {
    use super::{HEAD_DIM, QUERY_TILE, WIDTH};
    use std::arch::aarch64::*;
    use std::mem::MaybeUninit;

    type Lanes8 = [float32x4_t; 2];

    #[inline]
    unsafe fn load8(source: *const f32) -> Lanes8 {
        [vld1q_f32(source), vld1q_f32(source.add(4))]
    }

    #[inline]
    unsafe fn store8(dest: *mut f32, value: Lanes8) {
        vst1q_f32(dest, value[0]);
        vst1q_f32(dest.add(4), value[1]);
    }

    #[inline]
    unsafe fn splat8(value: f32) -> Lanes8 {
        [vdupq_n_f32(value); 2]
    }

    #[inline]
    unsafe fn add8(a: Lanes8, b: Lanes8) -> Lanes8 {
        [vaddq_f32(a[0], b[0]), vaddq_f32(a[1], b[1])]
    }

    #[inline]
    unsafe fn div8(a: Lanes8, b: Lanes8) -> Lanes8 {
        [vdivq_f32(a[0], b[0]), vdivq_f32(a[1], b[1])]
    }

    #[inline]
    unsafe fn fma8(a: Lanes8, b: Lanes8, c: Lanes8) -> Lanes8 {
        [vfmaq_f32(c[0], a[0], b[0]), vfmaq_f32(c[1], a[1], b[1])]
    }

    const HEADS: usize = WIDTH / HEAD_DIM;
    const PANEL: usize = 16;
    const MASKED: f32 = -10000.0;
    const SCALE: f32 = 11.313_708;

    pub(super) struct Packed {
        k: Vec<f32>,
        p: Vec<f32>,
        v: Vec<f32>,
        frames: usize,
        valid: usize,
    }

    impl Packed {
        pub(super) unsafe fn new(
            k: &[f32],
            p: &[f32],
            v: &[f32],
            frames: usize,
            valid: usize,
            team: bool,
        ) -> Self {
            let positions = 2 * frames - 1;
            let mut pv = Box::<[f32]>::new_uninit_slice(valid * WIDTH);
            let panel_len = PANEL * valid;
            if team {
                use rayon::prelude::*;
                pv.par_chunks_mut(panel_len)
                    .enumerate()
                    .for_each(|(panel, dest)| unsafe { pack_value_panel(v, valid, panel, dest) });
            } else {
                for (panel, dest) in pv.chunks_mut(panel_len).enumerate() {
                    pack_value_panel(v, valid, panel, dest);
                }
            }
            Self {
                k: pack_transposed(k, valid, team),
                p: pack_transposed(p, positions, team),
                v: pv.assume_init().into_vec(),
                frames,
                valid,
            }
        }

        fn rows(&self, t: usize, head: usize) -> usize {
            assert!(t < self.valid && head < HEADS);
            (self.valid - t).min(QUERY_TILE)
        }

        pub(super) fn scores(
            &self,
            q: &[f32],
            u: &[f32],
            b: &[f32],
            t: usize,
            head: usize,
            scores: &mut [f32],
        ) {
            let rows = self.rows(t, head);
            assert_eq!(q.len(), self.frames * WIDTH);
            assert_eq!(u.len(), WIDTH);
            assert_eq!(b.len(), WIDTH);
            assert_eq!(scores.len(), rows * self.frames);
            unsafe {
                match rows {
                    4 => self.score_tile::<4>(q, u, b, t, head, scores),
                    3 => self.score_tile::<3>(q, u, b, t, head, scores),
                    2 => self.score_tile::<2>(q, u, b, t, head, scores),
                    1 => self.score_tile::<1>(q, u, b, t, head, scores),
                    _ => unreachable!(),
                }
            }
        }
        unsafe fn score_tile<const ROWS: usize>(
            &self,
            q: &[f32],
            u: &[f32],
            b: &[f32],
            t: usize,
            head: usize,
            scores: &mut [f32],
        ) {
            let start = head * HEAD_DIM;
            let mut qu = [[0.0; HEAD_DIM]; QUERY_TILE];
            let mut qb = [[0.0; HEAD_DIM]; QUERY_TILE];
            let scale = splat8(SCALE);
            for r in 0..ROWS {
                let source = (t + r) * WIDTH + start;
                let query = &q[source..source + HEAD_DIM];
                for d in 0..HEAD_DIM {
                    qu[r][d] = query[d] + u[start + d];
                    qb[r][d] = query[d] + b[start + d];
                }
                scores[r * self.frames + self.valid..(r + 1) * self.frames].fill(MASKED);
            }
            let lhs_u = qu.each_ref().map(|row| row.as_ptr());
            let lhs_b = qb.each_ref().map(|row| row.as_ptr());
            let k = self
                .k
                .as_ptr()
                .add(head * self.valid.next_multiple_of(PANEL) * HEAD_DIM);
            for s in (0..self.valid).step_by(PANEL) {
                let panel = multiply::<ROWS>(lhs_u, k.add(s * HEAD_DIM), HEAD_DIM);
                let count = (self.valid - s).min(PANEL);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let dest = scores.as_mut_ptr().add(r * self.frames + s);
                    if count == PANEL {
                        store8(dest, row[0]);
                        store8(dest.add(8), row[1]);
                    } else {
                        let tail = lanes(row);
                        std::ptr::copy_nonoverlapping(tail.as_ptr(), dest, count);
                    }
                }
            }

            let pos_stride = (2 * self.frames - 1).next_multiple_of(PANEL);
            let p = self.p.as_ptr().add(head * pos_stride * HEAD_DIM);
            let shift = self.frames - 1 - t;
            let first = (shift + 1 - ROWS) / PANEL * PANEL;
            for pos in (first..shift + self.valid).step_by(PANEL) {
                let panel = multiply::<ROWS>(lhs_b, p.add(pos * HEAD_DIM), HEAD_DIM);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let offset = shift - r;
                    let start = pos.max(offset);
                    let end = (pos + PANEL).min(offset + self.valid);
                    if start >= end {
                        continue;
                    }
                    let dest = scores.as_mut_ptr().add(r * self.frames + start - offset);
                    if end - start == PANEL {
                        let low = add8(load8(dest), row[0]);
                        let high = add8(load8(dest.add(8)), row[1]);
                        store8(dest, div8(low, scale));
                        store8(dest.add(8), div8(high, scale));
                    } else {
                        let tail = lanes(row);
                        for (i, &x) in tail[start - pos..end - pos].iter().enumerate() {
                            *dest.add(i) = (*dest.add(i) + x) / SCALE;
                        }
                    }
                }
            }
        }

        pub(super) fn av(&self, probabilities: &[f32], t: usize, head: usize, context: &mut [f32]) {
            let rows = self.rows(t, head);
            assert_eq!(context.len(), self.frames * WIDTH);
            self.av_local(
                probabilities,
                head,
                &mut context[t * WIDTH..(t + rows) * WIDTH],
            );
        }

        pub(super) fn av_local(&self, probabilities: &[f32], head: usize, context: &mut [f32]) {
            let rows = context.len() / WIDTH;
            assert!(head < HEADS && (1..=QUERY_TILE).contains(&rows));
            assert_eq!(context.len(), rows * WIDTH);
            assert_eq!(probabilities.len(), rows * self.frames);
            unsafe {
                match rows {
                    4 => self.av_tile::<4>(probabilities, head, context),
                    3 => self.av_tile::<3>(probabilities, head, context),
                    2 => self.av_tile::<2>(probabilities, head, context),
                    1 => self.av_tile::<1>(probabilities, head, context),
                    _ => unreachable!(),
                }
            }
        }
        unsafe fn av_tile<const ROWS: usize>(
            &self,
            probabilities: &[f32],
            head: usize,
            context: &mut [f32],
        ) {
            let lhs = std::array::from_fn(|r| {
                if r < ROWS {
                    probabilities.as_ptr().add(r * self.frames)
                } else {
                    probabilities.as_ptr()
                }
            });
            let start = head * HEAD_DIM;
            for d in (0..HEAD_DIM).step_by(PANEL) {
                let rhs = self.v.as_ptr().add((start + d) * self.valid);
                let panel = multiply::<ROWS>(lhs, rhs, self.valid);
                for (r, row) in panel.into_iter().enumerate().take(ROWS) {
                    let dest = context.as_mut_ptr().add(r * WIDTH + start + d);
                    store8(dest, row[0]);
                    store8(dest.add(8), row[1]);
                }
            }
        }
    }

    #[inline]
    unsafe fn multiply<const ROWS: usize>(
        lhs: [*const f32; QUERY_TILE],
        rhs: *const f32,
        depth: usize,
    ) -> [[Lanes8; 2]; QUERY_TILE] {
        let mut acc = [[splat8(0.0); 2]; QUERY_TILE];
        for k in 0..depth {
            let low = load8(rhs.add(k * PANEL));
            let high = load8(rhs.add(k * PANEL + 8));
            for r in 0..ROWS {
                let a = splat8(*lhs[r].add(k));
                acc[r][0] = fma8(a, low, acc[r][0]);
                acc[r][1] = fma8(a, high, acc[r][1]);
            }
        }
        acc
    }

    #[inline]
    unsafe fn lanes(tile: [Lanes8; 2]) -> [f32; PANEL] {
        let mut out = [0.0; PANEL];
        store8(out.as_mut_ptr(), tile[0]);
        store8(out.as_mut_ptr().add(8), tile[1]);
        out
    }

    unsafe fn pack_value_panel(
        v: &[f32],
        valid: usize,
        panel: usize,
        dest: &mut [MaybeUninit<f32>],
    ) {
        let d = panel * PANEL;
        for s in 0..valid {
            let source = v.as_ptr().add(s * WIDTH + d);
            let dest = dest.as_mut_ptr().add(s * PANEL).cast::<f32>();
            store8(dest, load8(source));
            store8(dest.add(8), load8(source.add(8)));
        }
    }

    unsafe fn pack_transposed(input: &[f32], rows: usize, team: bool) -> Vec<f32> {
        let padded = rows.next_multiple_of(PANEL);
        let mut packed = Box::<[f32]>::new_uninit_slice(padded * WIDTH);
        if team {
            use rayon::prelude::*;
            packed
                .par_chunks_mut(padded * HEAD_DIM)
                .enumerate()
                .for_each(|(head, dest)| unsafe { pack_head(input, rows, head, dest) });
        } else {
            for (head, dest) in packed.chunks_mut(padded * HEAD_DIM).enumerate() {
                pack_head(input, rows, head, dest);
            }
        }
        packed.assume_init().into_vec()
    }

    unsafe fn pack_head(input: &[f32], rows: usize, head: usize, packed: &mut [MaybeUninit<f32>]) {
        {
            for row in (0..rows).step_by(PANEL) {
                let source = input.as_ptr().add(row * WIDTH + head * HEAD_DIM);
                let dest = packed.as_mut_ptr().add(row * HEAD_DIM);
                let count = (rows - row).min(PANEL);
                for d in 0..HEAD_DIM {
                    for r in 0..count {
                        dest.add(d * PANEL + r)
                            .write(MaybeUninit::new(*source.add(r * WIDTH + d)));
                    }
                    for r in count..PANEL {
                        dest.add(d * PANEL + r).write(MaybeUninit::new(0.0));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(len: usize, state: &mut u32, scale: f32) -> Vec<f32> {
        (0..len)
            .map(|_| {
                *state ^= *state << 13;
                *state ^= *state >> 17;
                *state ^= *state << 5;
                ((*state >> 8) as f32 * (1.0 / 8_388_608.0) - 1.0) * scale
            })
            .collect()
    }

    fn check(got: f32, expected: f32, worst: &mut [f32; 2]) {
        let absolute = (got - expected).abs();
        let relative = absolute / expected.abs().max(0.25);
        assert!(
            absolute <= 0.002 && relative <= 0.002,
            "abs {absolute:e}, floored rel {relative:e}"
        );
        worst[0] = worst[0].max(absolute);
        worst[1] = worst[1].max(relative);
        if expected == 0.0 && got == 0.0 {
            assert_eq!(got.to_bits(), expected.to_bits());
        }
    }

    fn compare(frames: usize, valid: usize, seed: u32) -> [[f32; 2]; 2] {
        let mut state = seed.max(1);
        let (mut q, mut k, mut v, mut p, u, b) = (
            fill(frames * WIDTH, &mut state, 0.6),
            fill(frames * WIDTH, &mut state, 0.8),
            fill(frames * WIDTH, &mut state, 0.8),
            fill((2 * frames - 1) * WIDTH, &mut state, 0.8),
            fill(WIDTH, &mut state, 0.2),
            fill(WIDTH, &mut state, 0.2),
        );
        if seed == 0 {
            q.fill(-0.0);
            k.fill(-0.0);
            p.fill(-0.0);
            v.fill(-0.0);
        } else if seed == 1 {
            q.fill(1.0);
            k.fill(1.0e30);
            p.fill(-1.0e30);
            v.fill(1.0e30);
        } else if seed == 2 || seed == 3 {
            q.fill(0.25);
            k.fill(0.5);
            p.fill(0.5);
            v.fill(0.75);
            if seed == 3 {
                for (i, sample) in k.iter_mut().step_by(7).enumerate() {
                    *sample = f32::from_bits(0.5_f32.to_bits() + (i % 3) as u32);
                }
            }
        }
        k[valid * WIDTH..].fill(f32::NAN);
        v[valid * WIDTH..].fill(f32::NAN);
        p[..(frames - valid) * WIDTH].fill(f32::NAN);
        p[(frames - 1 + valid) * WIDTH..].fill(f32::NAN);
        let (u, b) = if matches!(seed, 1..=3) {
            (vec![0.0; WIDTH], vec![0.0; WIDTH])
        } else {
            (u, b)
        };
        let Some(packed) = FastAttention::new(&k, &p, &v, frames, valid) else {
            #[cfg(target_arch = "x86_64")]
            assert!(
                !std::is_x86_feature_detected!("avx2") || !std::is_x86_feature_detected!("fma")
            );
            return [[0.0; 2]; 2];
        };
        let mut worst = [[0.0; 2]; 2];
        for t in (0..valid).step_by(QUERY_TILE) {
            let rows = (valid - t).min(QUERY_TILE);
            let mut probabilities = vec![f32::NAN; rows * frames];
            for row in probabilities.chunks_exact_mut(frames) {
                if seed == 1 {
                    row[..valid].fill(0.0);
                    row[valid - 1] = 1.0;
                } else {
                    for (dst, x) in row[..valid].iter_mut().zip(fill(valid, &mut state, 1.0)) {
                        *dst = x.abs();
                    }
                    let sum: f32 = row[..valid].iter().sum();
                    for probability in &mut row[..valid] {
                        *probability /= sum;
                    }
                }
            }
            let mut context = vec![f32::NAN; frames * WIDTH];
            for head in 0..WIDTH / HEAD_DIM {
                let mut scores = vec![f32::NAN; rows * frames];
                packed.scores(&q, &u, &b, t, head, &mut scores);
                packed.av(&probabilities, t, head, &mut context);
                let start = head * HEAD_DIM;
                for r in 0..rows {
                    let query = t + r;
                    for s in 0..valid {
                        let relative = frames - 1 - query + s;
                        let (mut ac, mut bd) = (0.0, 0.0);
                        for d in start..start + HEAD_DIM {
                            let qa = q[query * WIDTH + d] + u[d];
                            let qb = q[query * WIDTH + d] + b[d];
                            ac += qa * k[s * WIDTH + d];
                            bd += qb * p[relative * WIDTH + d];
                        }
                        check(
                            scores[r * frames + s],
                            (ac + bd) / (128.0_f32).sqrt(),
                            &mut worst[0],
                        );
                    }
                    assert!(scores[r * frames + valid..(r + 1) * frames]
                        .iter()
                        .all(|&x| x == -10000.0));
                    for d in start..start + HEAD_DIM {
                        let mut reference = 0.0;
                        for s in 0..valid {
                            reference += probabilities[r * frames + s] * v[s * WIDTH + d];
                        }
                        check(context[query * WIDTH + d], reference, &mut worst[1]);
                    }
                }
            }
            assert!(context[..t * WIDTH].iter().all(|x| x.is_nan()));
            assert!(context[(t + rows) * WIDTH..].iter().all(|x| x.is_nan()));
        }
        worst
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn team_packing_preserves_score_and_context_bits() {
        #[cfg(target_arch = "x86_64")]
        if !std::is_x86_feature_detected!("avx2") || !std::is_x86_feature_detected!("fma") {
            return;
        }
        for threads in [1, 4, 8] {
            let pool = super::super::Pool::new(threads).unwrap();
            for (frames, valid) in [(1, 1), (7, 3), (17, 15), (33, 29)] {
                let mut seed = 49;
                let q = fill(frames * WIDTH, &mut seed, 0.6);
                let k = fill(frames * WIDTH, &mut seed, 0.8);
                let v = fill(frames * WIDTH, &mut seed, 0.8);
                let p = fill((2 * frames - 1) * WIDTH, &mut seed, 0.8);
                let u = fill(WIDTH, &mut seed, 0.2);
                let b = fill(WIDTH, &mut seed, 0.2);
                let serial = FastAttention::new(&k, &p, &v, frames, valid).unwrap();
                let team =
                    pool.install(|| FastAttention::new_team(&k, &p, &v, frames, valid).unwrap());
                for t in (0..valid).step_by(QUERY_TILE) {
                    let rows = (valid - t).min(QUERY_TILE);
                    let probabilities = fill(rows * frames, &mut seed, 0.3);
                    let mut expected = vec![0.0; frames * WIDTH];
                    let mut actual = vec![0.0; frames * WIDTH];
                    for head in 0..WIDTH / HEAD_DIM {
                        let mut scores = vec![0.0; rows * frames];
                        let mut team_scores = vec![0.0; rows * frames];
                        serial.scores(&q, &u, &b, t, head, &mut scores);
                        team.scores(&q, &u, &b, t, head, &mut team_scores);
                        assert!(scores
                            .iter()
                            .map(|x| x.to_bits())
                            .eq(team_scores.iter().map(|x| x.to_bits())));
                        serial.av(&probabilities, t, head, &mut expected);
                        team.av(&probabilities, t, head, &mut actual);
                    }
                    assert!(expected
                        .iter()
                        .map(|x| x.to_bits())
                        .eq(actual.iter().map(|x| x.to_bits())));
                }
            }
        }
    }

    #[test]
    fn products_match_pinned_reference_on_frame_shapes() {
        let mut max = [[(0.0_f32, 0); 2]; 2];
        for frames in [
            76, 81, 83, 86, 88, 100, 102, 115, 118, 125, 127, 128, 130, 133, 144, 148, 152, 162,
            196, 206, 219, 220,
        ] {
            let worst = compare(frames, frames, frames as u32 + 128);
            for product in 0..2 {
                for error in 0..2 {
                    if worst[product][error] > max[product][error].0 {
                        max[product][error] = (worst[product][error], frames);
                    }
                }
            }
        }
        println!(
            "(max error, frames); score [abs, relative] {:?}; AV [abs, relative] {:?}",
            max[0], max[1]
        );
    }

    #[test]
    fn products_handle_masks_shifts_and_short_tiles() {
        for (frames, valid, seed) in [
            (1, 1, 0),
            (7, 3, 1),
            (16, 16, 2),
            (17, 1, 3),
            (17, 1, 8),
            (17, 15, 4),
            (19, 17, 5),
            (21, 18, 6),
            (64, 63, 7),
        ] {
            compare(frames, valid, seed);
        }
        assert!(FastAttention::new(&[], &[], &[], 0, 0).is_none());
        assert!(FastAttention::new(&[], &[], &[], usize::MAX, 1).is_none());
    }
}
