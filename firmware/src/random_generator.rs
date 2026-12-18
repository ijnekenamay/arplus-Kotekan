// SPDX-License-Identifier: GPL-3.0-or-later
use stm32h7xx_hal::rng::{ErrorKind, Rng};

/// Audio-path randomness. The hardware RNG `value()` busy-waits
/// on DRDY per read, and a single strike draws up to ~54 values
/// (jitter + burst + mechanical noise) inside the audio ISR —
/// variable-latency waits exactly where DMA repeats come from
/// (round-9 CPU audit). Seed a xorshift32 from the hardware RNG
/// once at init and draw from that; noise character is
/// indistinguishable, latency is a few ALU ops.
pub struct RandomGenerator {
    rng: Rng,
    state: u32,
}

impl RandomGenerator {
    pub fn from_rng(mut rng: Rng) -> Self {
        use daisy::hal::rng::RngCore;
        let mut seed = 0x9E37_79B9_u32;
        for _ in 0..2 {
            if let Ok(x) = RngCore::<u16>::gen(&mut rng) {
                seed = (seed << 16) | x as u32;
            }
        }
        if seed == 0 {
            seed = 0x9E37_79B9;
        }
        Self { rng, state: seed }
    }

    pub fn u16(&mut self) -> Result<u16, ErrorKind> {
        use daisy::hal::rng::RngCore;
        RngCore::<u16>::gen(&mut self.rng)
    }

    fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        x
    }
}

impl arplus_dsp::Random for RandomGenerator {
    /// Uniform in [0, 1) — the documented `Random` contract.
    fn normal(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }
}
