//! Delay lines.

/// A power-of-two ring buffer read at a distance behind the newest sample.
#[derive(Clone, Debug, Default)]
pub(crate) struct DelayLine {
    data: Vec<f32>,
    mask: usize,
    /// Index of the newest sample.
    head: usize,
}

impl DelayLine {
    /// Allocates room for delays up to `max_delay` samples, interpolation included.
    pub fn new(max_delay: usize) -> Self {
        let len = (max_delay + 4).next_power_of_two();
        Self {
            data: vec![0.0; len],
            mask: len - 1,
            head: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, x: f32) {
        self.head = (self.head + 1) & self.mask;
        self.data[self.head] = x;
    }

    /// The sample `delay` pushes ago; 0 is the newest.
    #[inline]
    pub fn read(&self, delay: usize) -> f32 {
        self.data[self.head.wrapping_sub(delay) & self.mask]
    }

    #[inline]
    pub fn read_linear(&self, delay: f32) -> f32 {
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let a = self.read(whole);
        a + (self.read(whole + 1) - a) * frac
    }

    /// Four-point Hermite interpolation. `delay` must be at least 1.
    #[inline]
    pub fn read_cubic(&self, delay: f32) -> f32 {
        let whole = delay as usize;
        let t = delay - whole as f32;
        let y0 = self.read(whole.wrapping_sub(1));
        let y1 = self.read(whole);
        let y2 = self.read(whole + 1);
        let y3 = self.read(whole + 2);
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + y1
    }

    pub fn clear(&mut self) {
        self.data.fill(0.0);
    }
}

/// A fixed whole-sample delay over interleaved channels, used to line a dry signal up with the
/// latency of the wet one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Align {
    data: Vec<f32>,
    pos: usize,
}

impl Align {
    pub fn new(channels: usize, delay: usize) -> Self {
        Self {
            data: vec![0.0; channels * delay],
            pos: 0,
        }
    }

    /// Pushes one sample and returns the one from `delay` frames earlier. Call it once per channel,
    /// in channel order, for every frame.
    #[inline]
    pub fn tick(&mut self, x: f32) -> f32 {
        if self.data.is_empty() {
            return x;
        }
        let y = std::mem::replace(&mut self.data[self.pos], x);
        self.pos += 1;
        if self.pos == self.data.len() {
            self.pos = 0;
        }
        y
    }

    pub fn clear(&mut self) {
        self.data.fill(0.0);
        self.pos = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_was_written() {
        let mut d = DelayLine::new(100);
        for n in 0..1000 {
            d.push(n as f32);
        }
        assert_eq!(d.read(0), 999.0);
        assert_eq!(d.read(100), 899.0);
        assert!((d.read_linear(10.25) - 988.75).abs() < 1e-3);
        assert!((d.read_cubic(10.25) - 988.75).abs() < 1e-3);
    }

    #[test]
    fn align_delays_by_whole_frames() {
        let mut a = Align::new(2, 3);
        let out: Vec<f32> = (0..12).map(|n| a.tick(n as f32)).collect();
        assert_eq!(&out[..6], &[0.0; 6]);
        assert_eq!(&out[6..], &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
    }
}
