/// Fixed-capacity zero-allocation rolling time-series ring buffer.

#[derive(Clone, Debug)]
pub struct RingHistory<const N: usize> {
    buf: [f32; N],
    head: usize,
    len: usize,
}

impl<const N: usize> RingHistory<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0.0; N],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, value: f32) {
        let v = if value.is_finite() { value } else { 0.0 };
        self.buf[self.head] = v;
        self.head = (self.head + 1) % N;
        if self.len < N {
            self.len += 1;
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[allow(dead_code)]
    pub fn latest(&self) -> f32 {
        if self.len == 0 {
            0.0
        } else {
            let idx = (self.head + N - 1) % N;
            self.buf[idx]
        }
    }

    pub fn max_val(&self) -> f32 {
        let mut m = 0.0f32;
        for i in 0..self.len {
            let v = self.get(i);
            if v > m {
                m = v;
            }
        }
        m
    }

    #[allow(dead_code)]
    pub fn avg_val(&self) -> f32 {
        if self.len == 0 {
            return 0.0;
        }
        let mut sum = 0.0f64;
        for i in 0..self.len {
            sum += self.get(i) as f64;
        }
        (sum / self.len as f64) as f32
    }

    /// Returns the `i`-th oldest sample (`0` is oldest, `len - 1` is newest).
    #[inline]
    pub fn get(&self, i: usize) -> f32 {
        debug_assert!(i < self.len);
        let start = if self.len == N { self.head } else { 0 };
        self.buf[(start + i) % N]
    }

    /// Copies samples in chronological order into `out` without reallocating if capacity exists.
    pub fn copy_chronological(&self, out: &mut Vec<f32>) {
        out.clear();
        out.reserve(self.len);
        for i in 0..self.len {
            out.push(self.get(i));
        }
    }
}
