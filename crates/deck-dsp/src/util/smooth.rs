//! Linear parameter ramps.

/// Default ramp for parameter changes.
pub const SMOOTH_MS: f32 = 20.0;

/// A value that moves to its target in a straight line over a fixed time.
#[derive(Clone, Copy, Debug)]
pub struct Smoothed {
    current: f32,
    target: f32,
    step: f32,
    remaining: u32,
    ramp: u32,
}

impl Smoothed {
    pub fn new(value: f32) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
            ramp: 1,
        }
    }

    /// Sets the ramp length and finishes a ramp in progress.
    pub fn prepare(&mut self, sample_rate: f32, ms: f32) {
        self.ramp = ((sample_rate * ms * 0.001) as u32).max(1);
        self.finish();
    }

    pub fn set(&mut self, target: f32) {
        if target != self.target {
            self.target = target;
            self.remaining = self.ramp;
            self.step = (target - self.current) / self.ramp as f32;
        }
    }

    pub fn finish(&mut self) {
        self.current = self.target;
        self.remaining = 0;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            } else {
                self.current += self.step;
            }
        }
        self.current
    }

    #[inline]
    pub fn is_moving(&self) -> bool {
        self.remaining > 0
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.current
    }

    pub fn target(&self) -> f32 {
        self.target
    }
}
