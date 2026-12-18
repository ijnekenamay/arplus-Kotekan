// SPDX-License-Identifier: GPL-3.0-or-later
//! DC component blocking filter.
//!
//! Based on <https://ccrma.stanford.edu/~jos/fp/DC_Blocker_Software_Implementations.html>.

/// Legacy pole, tuned by ear at 48 kHz (cutoff about 38 Hz).
const POLE: f32 = 0.995;
/// Cutoff for the kit output blocker. Raised 12 -> 30 Hz in
/// hardware round 7 as a gentle high-pass against sub/low boom
/// (about -1.5 dB at 55 Hz, more below), still leaving the
/// colotomic fundamental audible.
const KIT_CUTOFF_HZ: f32 = 30.0;

#[derive(Debug, defmt::Format)]
pub struct DCBlocker {
    pole: f32,
    x_m1: f32,
    y_m1: f32,
}

impl Default for DCBlocker {
    fn default() -> Self {
        Self::new()
    }
}

impl DCBlocker {
    pub fn new() -> Self {
        Self {
            pole: POLE,
            x_m1: 0.0,
            y_m1: 0.0,
        }
    }

    pub fn with_sample_rate(sample_rate: f32) -> Self {
        Self {
            pole: libm::expf(-2.0 * core::f32::consts::PI * KIT_CUTOFF_HZ / sample_rate),
            x_m1: 0.0,
            y_m1: 0.0,
        }
    }

    pub fn process(&mut self, buffer: &mut [f32]) {
        for x in buffer.iter_mut() {
            *x = self.tick(*x);
        }
    }

    pub(crate) fn reset(&mut self) {
        self.x_m1 = 0.0;
        self.y_m1 = 0.0;
    }

    pub(crate) fn tick(&mut self, x: f32) -> f32 {
        let y = x - self.x_m1 + self.pole * self.y_m1;
        self.x_m1 = x;
        self.y_m1 = y;
        y
    }
}
