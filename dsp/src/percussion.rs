// SPDX-License-Identifier: GPL-3.0-or-later
//! A single, unallocated metal percussion voice for host and firmware use.

use crate::memory_manager::MemoryManager;
use crate::ring_buffer::RingBuffer;
use crate::Random;

pub const METAL_MODE_RATIOS: [f32; 4] = [1.0, 2.76, 5.40, 8.93];
pub const MEMBRANE_MODE_RATIOS: [f32; 6] = [1.0, 1.59, 2.14, 2.30, 2.65, 2.92];

const MAX_MODES: usize = MEMBRANE_MODE_RATIOS.len();
const EXCITER_QUEUE: usize = 32;
const MAX_BURST: usize = 16;
const BODY_MODE_COUNT: usize = 3;
const BODY_MODE_RATIOS: [f32; BODY_MODE_COUNT] = [1.37, 2.11, 3.43];
const BODY_MODE_WEIGHTS: [f32; BODY_MODE_COUNT] = [1.0, 0.48, 0.23];
const MODE_WEIGHTS: [f32; MAX_MODES] = [1.0, 0.62, 0.40, 0.27, 0.18, 0.13];
const LN_1000: f32 = 6.907_755;
const LN_2: f32 = core::f32::consts::LN_2;
const TWO_PI: f32 = 2.0 * core::f32::consts::PI;
const MIN_FREQUENCY: f32 = 55.0;
const MAX_FREQUENCY: f32 = 880.0;
const MAX_DELAY_SAMPLES: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidSampleRate,
    InvalidParameters,
    InvalidGateLength,
    InvalidModeCount,
    InvalidRandomValue,
    NotEnoughMemory,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairSide {
    Upper,
    Lower,
}

#[derive(Clone, Copy, Debug)]
pub struct Parameters {
    pub size: f32,
    pub material: f32,
    pub strike: f32,
    pub decay: f32,
    pub body: f32,
    pub glide: f32,
    pub ombak: f32,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            size: 0.5,
            material: 0.25,
            strike: 0.5,
            decay: 0.5,
            body: 0.25,
            glide: 0.0,
            ombak: 0.0,
        }
    }
}

impl Parameters {
    fn is_valid(self) -> bool {
        [
            self.size,
            self.material,
            self.strike,
            self.decay,
            self.body,
            self.glide,
            self.ombak,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ModalMode {
    coefficient: f32,
    radius_squared: f32,
    input_gain: f32,
    y1: f32,
    y2: f32,
}

impl ModalMode {
    pub(crate) const fn new() -> Self {
        Self {
            coefficient: 0.0,
            radius_squared: 0.0,
            input_gain: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    pub(crate) fn configure(&mut self, frequency: f32, decay_seconds: f32, sample_rate: f32) {
        let radius = libm::expf(-LN_1000 / (sample_rate * decay_seconds));
        let frequency = frequency.min(sample_rate * 0.45);
        self.coefficient = 2.0 * radius * libm::cosf(TWO_PI * frequency / sample_rate);
        self.radius_squared = radius * radius;
        self.input_gain = (1.0 - radius) * 0.8;
    }

    pub(crate) fn normalize_peak_gain(&mut self) {
        self.input_gain *= 1.0 - libm::sqrtf(self.radius_squared);
    }

    pub(crate) fn tick(&mut self, input: f32) -> f32 {
        let output =
            self.coefficient * self.y1 - self.radius_squared * self.y2 + self.input_gain * input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }
}

#[derive(Clone, Copy)]
struct Allpass {
    coefficient: f32,
    x1: f32,
    y1: f32,
}

impl Allpass {
    const fn new() -> Self {
        Self {
            coefficient: 0.0,
            x1: 0.0,
            y1: 0.0,
        }
    }

    fn tick(&mut self, input: f32) -> f32 {
        let output = self.coefficient * input + self.x1 - self.coefficient * self.y1;
        self.x1 = input;
        self.y1 = output;
        output
    }
}

/// One percussion voice. `MODES` selects the maximum number of resonator modes
/// compiled into the voice and must be in `1..=6`.
pub struct Percussion<const MODES: usize = 6> {
    sample_rate: f32,
    string: RingBuffer,
    write_delay: f32,
    target_delay: f32,
    target_frequency: f32,
    glide_samples: usize,
    glide_remaining: usize,
    glide_step: f32,
    glide_depth: f32,
    feedback: f32,
    previous_delayed: f32,
    excitation: [f32; EXCITER_QUEUE],
    excitation_index: usize,
    allpass: [Allpass; 2],
    modes: [ModalMode; MODES],
    mode_gains: [f32; MODES],
    body_modes: [ModalMode; BODY_MODE_COUNT],
    body_amount: f32,
    gate_remaining: usize,
    detune_sign: f32,
}

impl<const MODES: usize> Percussion<MODES> {
    pub fn new(sample_rate: f32, memory: &mut MemoryManager) -> Result<Self, Error> {
        if !sample_rate.is_finite() || !(8_000.0..=192_000.0).contains(&sample_rate) {
            return Err(Error::InvalidSampleRate);
        }
        if MODES == 0 || MODES > MAX_MODES {
            return Err(Error::InvalidModeCount);
        }

        let delay_memory = memory
            .allocate(MAX_DELAY_SAMPLES)
            .map_err(|_| Error::NotEnoughMemory)?;
        Ok(Self {
            sample_rate,
            string: RingBuffer::from(delay_memory),
            write_delay: 2.0,
            target_delay: 2.0,
            target_frequency: MIN_FREQUENCY,
            glide_samples: 0,
            glide_remaining: 0,
            glide_step: 0.0,
            glide_depth: 0.0,
            feedback: 0.0,
            previous_delayed: 0.0,
            excitation: [0.0; EXCITER_QUEUE],
            excitation_index: 0,
            allpass: [Allpass::new(); 2],
            modes: [ModalMode::new(); MODES],
            mode_gains: [0.0; MODES],
            body_modes: [ModalMode::new(); BODY_MODE_COUNT],
            body_amount: 0.0,
            gate_remaining: 0,
            detune_sign: 1.0,
        })
    }

    /// Select opposite detuning polarities when constructing a paired voice.
    pub fn set_pair_side(&mut self, side: PairSide) {
        self.detune_sign = match side {
            PairSide::Upper => 1.0,
            PairSide::Lower => -1.0,
        };
    }

    /// Strike the voice. Resonator states are retained; the new exciter burst
    /// is added to any burst already queued and the gate is reopened.
    pub fn trigger(
        &mut self,
        parameters: Parameters,
        gate_seconds: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        self.trigger_transposed(parameters, gate_seconds, 0.0, random)
    }

    pub(crate) fn trigger_transposed(
        &mut self,
        parameters: Parameters,
        gate_seconds: f32,
        tune_semitones: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        self.trigger_with_offsets(parameters, gate_seconds, tune_semitones, 0.0, random)
    }

    pub(crate) fn trigger_with_offsets(
        &mut self,
        parameters: Parameters,
        gate_seconds: f32,
        tune_semitones: f32,
        mode_ratio_offset: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        if !parameters.is_valid() {
            return Err(Error::InvalidParameters);
        }
        if !tune_semitones.is_finite()
            || tune_semitones.abs() > 24.0
            || !(-1.0..=1.0).contains(&mode_ratio_offset)
        {
            return Err(Error::InvalidParameters);
        }
        if !gate_seconds.is_finite() || gate_seconds < 0.0 {
            return Err(Error::InvalidGateLength);
        }

        let position_jitter = bounded_normal(random)? * 0.003;
        let pitch_jitter = bounded_normal(random)? * 0.2;
        let strength_jitter = bounded_normal(random)? * 0.01;

        let burst_length = 2 + libm::roundf((1.0 - parameters.strike) * 14.0) as usize;
        let amplitude = (0.055 + parameters.strike * 0.12) * (1.0 + strength_jitter);
        let mut burst = [0.0; MAX_BURST];
        let mut previous_noise = 0.0;
        for (index, sample) in burst.iter_mut().take(burst_length).enumerate() {
            let noise = bounded_normal(random)?;
            let envelope = libm::expf(-5.0 * index as f32 / burst_length as f32);
            let color = noise - previous_noise * (0.12 + parameters.strike * 0.72);
            previous_noise = noise;
            *sample = color * envelope * amplitude;
        }

        let size_frequency =
            MAX_FREQUENCY * libm::expf(libm::logf(MIN_FREQUENCY / MAX_FREQUENCY) * parameters.size);
        let pitch_cents = pitch_jitter + self.detune_sign * parameters.ombak * 2.0;
        let frequency =
            size_frequency * libm::expf(pitch_cents * LN_2 / 1200.0 + tune_semitones * LN_2 / 12.0);
        self.target_frequency = frequency.clamp(MIN_FREQUENCY, self.sample_rate * 0.4);
        self.target_delay = delay_for_frequency(self.sample_rate, self.target_frequency);

        let base_decay = 0.06 + parameters.size * 0.29;
        let decay_multiplier = 0.25 + parameters.decay * 1.75;
        let material_decay = 1.2 - parameters.material * 0.4;
        let decay_seconds = base_decay * decay_multiplier * material_decay;
        self.feedback = libm::expf(-LN_1000 / (decay_seconds * self.target_frequency).max(0.001));
        self.feedback = self.feedback.clamp(0.0, 0.999_99);

        self.glide_samples = (self.sample_rate * 0.02) as usize;
        self.glide_depth = parameters.glide * 0.03;
        self.glide_remaining = if parameters.glide > 0.0 {
            self.glide_samples
        } else {
            0
        };
        let initial_frequency = self.target_frequency * (1.0 + self.glide_depth);
        self.write_delay = delay_for_frequency(self.sample_rate, initial_frequency);
        self.glide_step = (self.target_delay - self.write_delay) / self.glide_samples as f32;

        self.configure_modes(
            parameters,
            decay_seconds,
            position_jitter,
            mode_ratio_offset,
        );
        self.configure_body_modes(decay_seconds);
        let dispersion = 0.05 + parameters.material * 0.6;
        self.allpass[0].coefficient = dispersion;
        self.allpass[1].coefficient = -dispersion * 0.55;

        for (index, sample) in burst.iter().take(burst_length).enumerate() {
            let slot = (self.excitation_index + index) % EXCITER_QUEUE;
            self.excitation[slot] += sample;
        }
        self.body_amount = parameters.body;
        self.gate_remaining = libm::roundf(gate_seconds * self.sample_rate) as usize;
        Ok(())
    }

    /// Advance the resonators by one sample, returning silence after the gate
    /// expires while allowing the internal resonance to continue.
    pub fn next_sample(&mut self) -> f32 {
        if self.glide_remaining > 0 {
            if self.glide_remaining < self.glide_samples {
                self.write_delay += self.glide_step;
            }
            self.glide_remaining -= 1;
        } else {
            self.write_delay = self.target_delay;
        }

        let excitation = self.excitation[self.excitation_index];
        self.excitation[self.excitation_index] = 0.0;
        self.excitation_index = (self.excitation_index + 1) % EXCITER_QUEUE;
        let delayed = self.string.peek_interpolated(self.write_delay);
        let loop_sample = 0.5 * (delayed + self.previous_delayed) * self.feedback;
        self.string.write(loop_sample + excitation);
        self.previous_delayed = delayed;

        let modal = self
            .modes
            .iter_mut()
            .zip(self.mode_gains.iter())
            .map(|(mode, gain)| mode.tick(excitation) * gain)
            .sum::<f32>();
        let resonator = delayed * 0.65 + modal * 0.35;
        let first_dispersion = self.allpass[0].tick(resonator);
        let dispersed_resonator = self.allpass[1].tick(first_dispersion);

        let body = self
            .body_modes
            .iter_mut()
            .zip(BODY_MODE_WEIGHTS.iter())
            .map(|(mode, weight)| mode.tick(dispersed_resonator) * weight)
            .sum::<f32>();
        let output = dispersed_resonator + body * self.body_amount * 0.35;

        if self.gate_remaining == 0 {
            0.0
        } else {
            self.gate_remaining -= 1;
            output
        }
    }

    pub fn process(&mut self, output: &mut [f32]) {
        for sample in output {
            *sample = self.next_sample();
        }
    }

    pub(crate) fn inject_sympathy(&mut self, sample: f32) {
        self.excitation[self.excitation_index] += sample;
    }

    pub(crate) fn inject_external(&mut self, sample: f32) {
        if sample.is_finite() {
            self.excitation[self.excitation_index] += sample.clamp(-1.0, 1.0) * 0.1;
        }
    }

    fn configure_modes(
        &mut self,
        parameters: Parameters,
        decay_seconds: f32,
        position_jitter: f32,
        mode_ratio_offset: f32,
    ) {
        let strike_position = (0.14 + parameters.strike * 0.28 + position_jitter).clamp(0.05, 0.48);
        for index in 0..MODES {
            let metal_ratio = METAL_MODE_RATIOS
                .get(index)
                .copied()
                .unwrap_or(MEMBRANE_MODE_RATIOS[index]);
            let membrane_ratio = MEMBRANE_MODE_RATIOS[index];
            let ratio = (metal_ratio
                + (membrane_ratio - metal_ratio) * parameters.material
                + mode_ratio_offset)
                .max(0.25);
            let frequency = self.target_frequency * ratio;
            self.modes[index].configure(frequency, decay_seconds, self.sample_rate);

            let material_presence = if index < METAL_MODE_RATIOS.len() {
                1.0
            } else {
                parameters.material
            };
            let strike_coupling =
                libm::fabsf(libm::sinf(core::f32::consts::PI * ratio * strike_position));
            self.mode_gains[index] = MODE_WEIGHTS[index] * material_presence * strike_coupling;
        }
    }

    fn configure_body_modes(&mut self, decay_seconds: f32) {
        let body_decay = (0.055 + decay_seconds * 0.08).clamp(0.04, 0.16);
        for (mode, ratio) in self.body_modes.iter_mut().zip(BODY_MODE_RATIOS.iter()) {
            mode.configure(self.target_frequency * ratio, body_decay, self.sample_rate);
        }
    }
}

fn bounded_normal(random: &mut impl Random) -> Result<f32, Error> {
    let value = random.normal();
    if value.is_finite() {
        Ok(value.clamp(-3.0, 3.0))
    } else {
        Err(Error::InvalidRandomValue)
    }
}

fn delay_for_frequency(sample_rate: f32, frequency: f32) -> f32 {
    let period = sample_rate / frequency;
    let angular_frequency = TWO_PI * frequency / sample_rate;
    // Account for RingBuffer's pre-write advance and the loop averaging filter.
    let mut delay = period - 1.6;
    for _ in 0..3 {
        let fraction = delay - libm::floorf(delay);
        let phase = libm::atan2f(
            fraction * libm::sinf(angular_frequency),
            1.0 - fraction + fraction * libm::cosf(angular_frequency),
        );
        delay = period - 1.6 - phase / angular_frequency;
    }
    delay.clamp(2.0, (MAX_DELAY_SAMPLES - 2) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::analyze;
    use core::mem::MaybeUninit;
    extern crate std;
    use std::boxed::Box;
    use std::vec::Vec;

    struct TestRandom {
        state: u64,
    }

    impl TestRandom {
        fn new(seed: u64) -> Self {
            Self { state: seed }
        }
    }

    impl Random for TestRandom {
        fn normal(&mut self) -> f32 {
            self.state = self
                .state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let value = (self.state >> 40) as f32 / (1u32 << 24) as f32;
            (value * 2.0 - 1.0) * 1.732
        }
    }

    fn voice<const MODES: usize>() -> Percussion<MODES> {
        let storage = std::vec![MaybeUninit::<u32>::uninit(); 8_192].into_boxed_slice();
        let storage = Box::leak(storage);
        let mut memory = MemoryManager::from(storage);
        Percussion::new(48_000.0, &mut memory).unwrap()
    }

    fn render<const MODES: usize>(
        parameters: Parameters,
        gate_seconds: f32,
        seed: u64,
        sample_count: usize,
    ) -> Vec<f32> {
        let mut voice = voice::<MODES>();
        let mut random = TestRandom::new(seed);
        voice
            .trigger(parameters, gate_seconds, &mut random)
            .unwrap();
        let mut output = std::vec![0.0; sample_count];
        voice.process(&mut output);
        output
    }

    fn decay(parameters: Parameters) -> f32 {
        let output = render::<6>(parameters, 2.0, 17, 96_000);
        analyze(&output, 48_000.0)
            .decay_to_60db_seconds
            .expect("rendered signal should reach -60 dB")
    }

    #[test]
    fn output_is_finite_and_not_clipped() {
        let output = render::<6>(Parameters::default(), 1.0, 1, 48_000);
        let metrics = analyze(&output, 48_000.0);
        assert_eq!(metrics.non_finite_samples, 0);
        assert_eq!(metrics.clipped_samples, 0);

        let extremes = Parameters {
            size: 0.0,
            material: 1.0,
            strike: 1.0,
            decay: 1.0,
            body: 1.0,
            glide: 1.0,
            ombak: 1.0,
        };
        let output = render::<6>(extremes, 1.0, 2, 48_000);
        assert_eq!(analyze(&output, 48_000.0).non_finite_samples, 0);
    }

    #[test]
    fn decay_increases_with_size_and_decay() {
        let small = decay(Parameters {
            size: 0.1,
            decay: 0.5,
            ..Parameters::default()
        });
        let large = decay(Parameters {
            size: 0.9,
            decay: 0.5,
            ..Parameters::default()
        });
        let short = decay(Parameters {
            size: 0.5,
            decay: 0.1,
            ..Parameters::default()
        });
        let long = decay(Parameters {
            size: 0.5,
            decay: 0.9,
            ..Parameters::default()
        });
        assert!(large > small, "large={large}, small={small}");
        assert!(long > short, "long={long}, short={short}");
    }

    #[test]
    fn retrigger_adds_energy_without_clearing_resonance() {
        let parameters = Parameters::default();
        let mut uninterrupted = voice::<6>();
        let mut retriggered = voice::<6>();
        let mut random_a = TestRandom::new(7);
        let mut random_b = TestRandom::new(7);
        uninterrupted
            .trigger(parameters, 1.0, &mut random_a)
            .unwrap();
        retriggered.trigger(parameters, 1.0, &mut random_b).unwrap();
        for _ in 0..512 {
            uninterrupted.next_sample();
            retriggered.next_sample();
        }
        retriggered.trigger(parameters, 1.0, &mut random_b).unwrap();

        let mut baseline_energy = 0.0;
        let mut retrigger_energy = 0.0;
        for _ in 0..1024 {
            let baseline = uninterrupted.next_sample();
            let retrigger = retriggered.next_sample();
            baseline_energy += baseline * baseline;
            retrigger_energy += retrigger * retrigger;
        }
        assert!(
            retrigger_energy > baseline_energy * 1.1,
            "retrigger energy={retrigger_energy}, baseline={baseline_energy}"
        );
    }

    #[test]
    fn pitch_is_within_five_cents_of_size_pitch() {
        for size in [0.05, 0.5, 0.95] {
            let parameters = Parameters {
                size,
                material: 0.0,
                decay: 1.0,
                body: 0.0,
                glide: 0.0,
                ombak: 0.0,
                ..Parameters::default()
            };
            let output = render::<6>(parameters, 1.0, 23, 24_000);
            let steady_start = (0.04 * 48_000.0) as usize;
            let measured = analyze(&output[steady_start..], 48_000.0)
                .fundamental_hz
                .unwrap();
            let expected =
                MAX_FREQUENCY * libm::expf(libm::logf(MIN_FREQUENCY / MAX_FREQUENCY) * size);
            let cents = 1200.0 * libm::log2f(measured / expected);
            assert!(
                cents.abs() <= 5.0,
                "size={size}, measured={measured} Hz, expected={expected} Hz, error={cents} cents"
            );
        }
    }

    #[test]
    fn pair_side_gives_ombak_opposite_pitch_offsets() {
        let parameters = Parameters {
            ombak: 1.0,
            ..Parameters::default()
        };
        let mut upper = voice::<6>();
        let mut lower = voice::<6>();
        lower.set_pair_side(PairSide::Lower);
        let mut upper_random = TestRandom::new(31);
        let mut lower_random = TestRandom::new(31);
        upper.trigger(parameters, 1.0, &mut upper_random).unwrap();
        lower.trigger(parameters, 1.0, &mut lower_random).unwrap();
        let cents = 1200.0 * libm::log2f(upper.target_frequency / lower.target_frequency);
        assert!((cents - 4.0).abs() < 0.01, "pair offset={cents} cents");
    }

    #[test]
    fn output_is_repeatable_for_the_same_seed() {
        let parameters = Parameters::default();
        let first = render::<6>(parameters, 0.4, 99, 20_000);
        let second = render::<6>(parameters, 0.4, 99, 20_000);
        assert_eq!(first, second);
    }

    #[test]
    fn a_closed_gate_mutes_output_but_keeps_resonator_running() {
        let mut short_gate_voice = voice::<4>();
        let mut random = TestRandom::new(11);
        short_gate_voice
            .trigger(Parameters::default(), 0.01, &mut random)
            .unwrap();
        for _ in 0..480 {
            assert_ne!(short_gate_voice.next_sample(), 0.0);
        }
        for _ in 0..480 {
            assert_eq!(short_gate_voice.next_sample(), 0.0);
        }

        let mut long_gate_voice = voice::<4>();
        let mut long_gate_random = TestRandom::new(11);
        long_gate_voice
            .trigger(Parameters::default(), 0.1, &mut long_gate_random)
            .unwrap();
        for _ in 0..480 {
            long_gate_voice.next_sample();
        }
        assert_ne!(long_gate_voice.next_sample(), 0.0);

        short_gate_voice
            .trigger(Parameters::default(), 0.01, &mut random)
            .unwrap();
        assert_ne!(short_gate_voice.next_sample(), 0.0);
    }

    #[test]
    fn parameters_and_mode_limits_are_checked() {
        assert_eq!(
            Percussion::<7>::new(
                48_000.0,
                &mut MemoryManager::from(Box::leak(
                    std::vec![MaybeUninit::<u32>::uninit(); 8_192].into_boxed_slice()
                ))
            )
            .err(),
            Some(Error::InvalidModeCount)
        );

        let mut voice = voice::<1>();
        let mut random = TestRandom::new(4);
        let invalid = Parameters {
            size: f32::NAN,
            ..Parameters::default()
        };
        assert_eq!(
            voice.trigger(invalid, 0.1, &mut random),
            Err(Error::InvalidParameters)
        );
    }

    #[test]
    fn glide_smoothly_reaches_target_without_per_sample_recalculation() {
        let mut voice = voice::<6>();
        let mut random = TestRandom::new(9);
        let parameters = Parameters {
            glide: 1.0,
            ..Parameters::default()
        };
        voice.trigger(parameters, 1.0, &mut random).unwrap();
        let glide_samples = voice.glide_samples;
        let initial_delay = voice.write_delay;
        let target_delay = voice.target_delay;
        let step = voice.glide_step;

        voice.next_sample();
        assert_eq!(voice.write_delay, initial_delay);
        for _ in 1..glide_samples {
            voice.next_sample();
        }
        assert_eq!(voice.glide_remaining, 0);
        assert!((voice.write_delay - target_delay).abs() <= step.abs() * 1.5 + 1e-4);

        voice.next_sample();
        assert_eq!(voice.write_delay, target_delay);
    }
}
