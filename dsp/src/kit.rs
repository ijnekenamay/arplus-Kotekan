// SPDX-License-Identifier: GPL-3.0-or-later
//! Six-voice kit personalities, relative macros, and a shared sympathy bridge.

use crate::memory_manager::MemoryManager;
use crate::percussion::{Error as PercussionError, ModalMode, PairSide, Parameters, Percussion};
use crate::Random;

pub const VOICE_COUNT: usize = 6;

const BUS_FREQUENCIES: [f32; 3] = [110.0, 220.0, 330.0];
const BUS_WEIGHTS: [f32; 3] = [1.0, 0.45, 0.2];
const BUS_DECAY_SECONDS: f32 = 0.18;
const BUS_SEND_GAIN: f32 = 0.06;
const BUS_RETURN_GAIN: f32 = 0.06;
const MIX_GAIN: f32 = 0.5 / VOICE_COUNT as f32;
const OMBAK_FROM_MATERIAL: bool = false;
const INDEPENDENT_OMBAK: f32 = 0.5;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Colotomic,
    Foundation,
    KotekanUpper,
    KotekanLower,
    Key,
    Shimmer,
}

#[derive(Clone, Copy, Debug)]
pub struct VoicePersonality {
    pub base_size: f32,
    pub material_bias: f32,
    pub mode_ratio_offset: f32,
    pub exciter: f32,
    pub body: f32,
    pub sympathy_send: f32,
    pub pitch_glide: f32,
    pub pan: f32,
    pub priority: u8,
    pub role: Role,
}

#[derive(Clone, Copy, Debug)]
pub struct KitDefinition {
    pub name: &'static str,
    pub voices: [VoicePersonality; VOICE_COUNT],
}

impl KitDefinition {
    fn is_valid(self) -> bool {
        self.voices.iter().all(|voice| {
            [
                voice.base_size,
                voice.material_bias,
                voice.exciter,
                voice.body,
                voice.sympathy_send,
                voice.pitch_glide,
            ]
            .iter()
            .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
                && voice.mode_ratio_offset.is_finite()
                && (-1.0..=1.0).contains(&voice.mode_ratio_offset)
                && voice.pan.is_finite()
                && (-1.0..=1.0).contains(&voice.pan)
        })
    }
}

pub const METAL_KIT: KitDefinition = KitDefinition {
    name: "Metal",
    voices: [
        VoicePersonality {
            base_size: 0.92,
            material_bias: 0.12,
            mode_ratio_offset: 0.0,
            exciter: 0.35,
            body: 0.50,
            sympathy_send: 0.70,
            pitch_glide: 0.18,
            pan: 0.0,
            priority: 6,
            role: Role::Colotomic,
        },
        VoicePersonality {
            base_size: 0.72,
            material_bias: 0.22,
            mode_ratio_offset: 0.0,
            exciter: 0.45,
            body: 0.32,
            sympathy_send: 0.55,
            pitch_glide: 0.12,
            pan: -0.25,
            priority: 5,
            role: Role::Foundation,
        },
        VoicePersonality {
            base_size: 0.48,
            material_bias: 0.32,
            mode_ratio_offset: 0.04,
            exciter: 0.72,
            body: 0.24,
            sympathy_send: 0.4,
            pitch_glide: 0.08,
            pan: -0.45,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            base_size: 0.48,
            material_bias: 0.32,
            mode_ratio_offset: 0.04,
            exciter: 0.72,
            body: 0.24,
            sympathy_send: 0.4,
            pitch_glide: 0.08,
            pan: 0.45,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            base_size: 0.25,
            material_bias: 0.42,
            mode_ratio_offset: 0.08,
            exciter: 0.82,
            body: 0.18,
            sympathy_send: 0.25,
            pitch_glide: 0.04,
            pan: 0.2,
            priority: 2,
            role: Role::Key,
        },
        VoicePersonality {
            base_size: 0.08,
            material_bias: 0.65,
            mode_ratio_offset: 0.15,
            exciter: 0.62,
            body: 0.35,
            sympathy_send: 0.3,
            pitch_glide: 0.12,
            pan: 0.0,
            priority: 1,
            role: Role::Shimmer,
        },
    ],
};

#[derive(Clone, Copy, Debug)]
pub struct MacroValues {
    pub tune: f32,
    pub material: f32,
    pub strike: f32,
    pub sympathy_body: f32,
    pub decay: f32,
    pub ombak: f32,
}

impl Default for MacroValues {
    fn default() -> Self {
        Self {
            tune: 0.5,
            material: 0.5,
            strike: 0.5,
            sympathy_body: 0.5,
            decay: 0.5,
            ombak: INDEPENDENT_OMBAK,
        }
    }
}

impl MacroValues {
    fn is_valid(self) -> bool {
        [
            self.tune,
            self.material,
            self.strike,
            self.sympathy_body,
            self.decay,
            self.ombak,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
    }

    fn resolve(self, personality: VoicePersonality) -> (Parameters, f32) {
        let tune_semitones = (self.tune - 0.5) * 24.0;
        let material = (personality.material_bias + (self.material - 0.5) * 0.8).clamp(0.0, 1.0);
        let strike = (personality.exciter + self.strike - 0.5).clamp(0.0, 1.0);
        let sympathy_body_multiplier = 0.25 + 1.5 * self.sympathy_body;
        let decay_multiplier = 0.25 + 1.5 * self.decay;
        let decay = ((decay_multiplier - 0.25) / 1.75).clamp(0.0, 1.0);
        let is_pair = matches!(personality.role, Role::KotekanUpper | Role::KotekanLower);
        let ombak = resolve_ombak(self.material, self.ombak, is_pair, OMBAK_FROM_MATERIAL);
        (
            Parameters {
                size: personality.base_size,
                material,
                strike,
                decay,
                body: (personality.body * sympathy_body_multiplier).clamp(0.0, 1.0),
                glide: personality.pitch_glide,
                ombak,
            },
            tune_semitones,
        )
    }
}

fn resolve_ombak(material: f32, independent: f32, is_pair: bool, from_material: bool) -> f32 {
    if !is_pair {
        return 0.0;
    }
    if from_material { material } else { independent }.clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidKit,
    InvalidMacros,
    InvalidWidth,
    InvalidVoiceIndex,
    Voice(PercussionError),
}

impl From<PercussionError> for Error {
    fn from(error: PercussionError) -> Self {
        Self::Voice(error)
    }
}

/// A fixed six-voice engine. Kit changes replace data, not the public API.
pub struct KitEngine<'a, const MODES: usize = 6> {
    voices: [Percussion<MODES>; VOICE_COUNT],
    kit: &'a KitDefinition,
    macros: MacroValues,
    sympathy_sends: [f32; VOICE_COUNT],
    pan_gains: [[f32; 2]; VOICE_COUNT],
    activity: [f32; VOICE_COUNT],
    width: f32,
    bridge: SympathyBus,
}

impl<'a, const MODES: usize> KitEngine<'a, MODES> {
    pub fn new(
        sample_rate: f32,
        memory: &mut MemoryManager,
        kit: &'a KitDefinition,
    ) -> Result<Self, Error> {
        if !kit.is_valid() {
            return Err(Error::InvalidKit);
        }

        let mut engine = Self {
            voices: [
                Percussion::new(sample_rate, memory)?,
                Percussion::new(sample_rate, memory)?,
                Percussion::new(sample_rate, memory)?,
                Percussion::new(sample_rate, memory)?,
                Percussion::new(sample_rate, memory)?,
                Percussion::new(sample_rate, memory)?,
            ],
            kit,
            macros: MacroValues::default(),
            sympathy_sends: [0.0; VOICE_COUNT],
            pan_gains: [[0.0; 2]; VOICE_COUNT],
            activity: [0.0; VOICE_COUNT],
            width: 0.5,
            bridge: SympathyBus::new(sample_rate),
        };
        engine.update_routing();
        Ok(engine)
    }

    pub fn kit_name(&self) -> &'static str {
        self.kit.name
    }

    pub fn set_kit(&mut self, kit: &'a KitDefinition) -> Result<(), Error> {
        if !kit.is_valid() {
            return Err(Error::InvalidKit);
        }
        self.kit = kit;
        self.update_routing();
        Ok(())
    }

    pub fn set_macros(&mut self, macros: MacroValues) -> Result<(), Error> {
        if !macros.is_valid() {
            return Err(Error::InvalidMacros);
        }
        self.macros = macros;
        self.update_routing();
        Ok(())
    }

    pub fn trigger_voice(
        &mut self,
        index: usize,
        gate_seconds: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        self.trigger_voice_with_velocity(index, u8::MAX, gate_seconds, random)
    }

    pub fn trigger_voice_with_velocity(
        &mut self,
        index: usize,
        velocity: u8,
        gate_seconds: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        let personality = *self.kit.voices.get(index).ok_or(Error::InvalidVoiceIndex)?;
        let (mut parameters, tune_semitones) = self.macros.resolve(personality);
        parameters.strike *= velocity as f32 / u8::MAX as f32;
        let voice = &mut self.voices[index];
        voice.set_pair_side(match personality.role {
            Role::KotekanUpper => PairSide::Upper,
            Role::KotekanLower => PairSide::Lower,
            _ => PairSide::Upper,
        });
        voice.trigger_with_offsets(
            parameters,
            gate_seconds,
            tune_semitones,
            personality.mode_ratio_offset,
            random,
        )?;
        Ok(())
    }

    pub fn set_width(&mut self, width: f32) -> Result<(), Error> {
        if !width.is_finite() || !(0.0..=1.0).contains(&width) {
            return Err(Error::InvalidWidth);
        }
        self.width = width;
        Ok(())
    }

    pub fn voice_activity(&self) -> [f32; VOICE_COUNT] {
        self.activity
    }

    pub fn inject_external_excitation(&mut self, sample: f32) {
        self.voices[0].inject_external(sample);
    }

    pub fn trigger_all(
        &mut self,
        gate_seconds: f32,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        for index in 0..VOICE_COUNT {
            self.trigger_voice(index, gate_seconds, random)?;
        }
        Ok(())
    }

    pub fn next_sample(&mut self) -> (f32, f32) {
        let mut left = 0.0;
        let mut right = 0.0;
        let mut bridge_input = 0.0;
        for index in 0..VOICE_COUNT {
            let sample = self.voices[index].next_sample();
            self.activity[index] = sample.abs().max(self.activity[index] * 0.9999);
            bridge_input += sample * self.sympathy_sends[index];
            left += sample * self.pan_gains[index][0];
            right += sample * self.pan_gains[index][1];
        }

        let bridge_output = self.bridge.tick(bridge_input * BUS_SEND_GAIN);
        for index in 0..VOICE_COUNT {
            self.voices[index]
                .inject_sympathy(bridge_output * self.sympathy_sends[index] * BUS_RETURN_GAIN);
        }

        let mid = (left + right) * 0.5;
        let side = (left - right) * self.width;
        (
            ((mid + side) * MIX_GAIN).clamp(-1.0, 1.0),
            ((mid - side) * MIX_GAIN).clamp(-1.0, 1.0),
        )
    }

    fn update_routing(&mut self) {
        for index in 0..VOICE_COUNT {
            let personality = self.kit.voices[index];
            let sympathy_body_multiplier = 0.25 + 1.5 * self.macros.sympathy_body;
            self.sympathy_sends[index] =
                (personality.sympathy_send * sympathy_body_multiplier).clamp(0.0, 1.0);
            let pan = personality.pan;
            self.pan_gains[index] = [
                libm::sqrtf((1.0 - pan) * 0.5),
                libm::sqrtf((1.0 + pan) * 0.5),
            ];
        }
    }
}

struct SympathyBus {
    modes: [ModalMode; BUS_FREQUENCIES.len()],
}

impl SympathyBus {
    fn new(sample_rate: f32) -> Self {
        let mut modes = [ModalMode::new(); BUS_FREQUENCIES.len()];
        for (mode, frequency) in modes.iter_mut().zip(BUS_FREQUENCIES.iter()) {
            mode.configure(*frequency, BUS_DECAY_SECONDS, sample_rate);
            mode.normalize_peak_gain();
        }
        Self { modes }
    }

    fn tick(&mut self, input: f32) -> f32 {
        self.modes
            .iter_mut()
            .zip(BUS_WEIGHTS.iter())
            .map(|(mode, weight)| mode.tick(input) * weight)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::analyze;
    use core::mem::MaybeUninit;
    extern crate std;
    use std::boxed::Box;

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

    fn memory() -> MemoryManager {
        let storage = std::vec![MaybeUninit::<u32>::uninit(); 32 * 1024].into_boxed_slice();
        MemoryManager::from(Box::leak(storage))
    }

    #[test]
    fn macro_sweep_is_finite_and_clamped() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(0x5EED);
        for tune in [0.0, 0.5, 1.0] {
            for material in [0.0, 0.5, 1.0] {
                for strike in [0.0, 0.5, 1.0] {
                    for sympathy_body in [0.0, 0.5, 1.0] {
                        for decay in [0.0, 0.5, 1.0] {
                            engine
                                .set_macros(MacroValues {
                                    tune,
                                    material,
                                    strike,
                                    sympathy_body,
                                    decay,
                                    ombak: 0.5,
                                })
                                .unwrap();
                            engine.trigger_all(0.05, &mut random).unwrap();
                            for _ in 0..64 {
                                let (left, right) = engine.next_sample();
                                assert!(left.is_finite() && right.is_finite());
                                assert!(left.abs() < 1.0 && right.abs() < 1.0);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn tune_macro_maps_to_twelve_semitone_offsets() {
        let personality = METAL_KIT.voices[0];
        let (low_parameters, low_tune) = MacroValues {
            tune: 0.0,
            ..MacroValues::default()
        }
        .resolve(personality);
        let (high_parameters, high_tune) = MacroValues {
            tune: 1.0,
            ..MacroValues::default()
        }
        .resolve(personality);

        assert_eq!(low_parameters.size, personality.base_size);
        assert_eq!(high_parameters.size, personality.base_size);
        assert_eq!(low_tune, -12.0);
        assert_eq!(high_tune, 12.0);
    }

    #[test]
    fn ombak_can_follow_material_or_use_its_independent_value() {
        assert_eq!(resolve_ombak(0.9, 0.2, true, true), 0.9);
        assert_eq!(resolve_ombak(0.9, 0.2, true, false), 0.2);
        assert_eq!(resolve_ombak(0.9, 0.2, false, true), 0.0);
    }

    #[test]
    fn ombak_macro_rejects_non_finite_and_out_of_range_values() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        assert_eq!(
            engine.set_macros(MacroValues {
                ombak: f32::NAN,
                ..MacroValues::default()
            }),
            Err(Error::InvalidMacros)
        );
        assert_eq!(
            engine.set_macros(MacroValues {
                ombak: 1.01,
                ..MacroValues::default()
            }),
            Err(Error::InvalidMacros)
        );
    }

    #[test]
    fn personality_mode_ratio_offset_changes_resonance() {
        let parameters = Parameters::default();
        let mut base_memory = memory();
        let mut offset_memory = memory();
        let mut base = Percussion::<6>::new(48_000.0, &mut base_memory).unwrap();
        let mut offset = Percussion::<6>::new(48_000.0, &mut offset_memory).unwrap();
        base.trigger_with_offsets(parameters, 0.1, 0.0, 0.0, &mut TestRandom::new(19))
            .unwrap();
        offset
            .trigger_with_offsets(parameters, 0.1, 0.0, 0.2, &mut TestRandom::new(19))
            .unwrap();

        let mut base_samples = [0.0; 1024];
        let mut offset_samples = [0.0; 1024];
        base.process(&mut base_samples);
        offset.process(&mut offset_samples);
        assert_ne!(base_samples, offset_samples);
    }

    #[test]
    fn maximum_sympathy_stays_bounded_across_sample_rates() {
        for sample_rate in [48_000.0, 96_000.0, 192_000.0] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(sample_rate, &mut memory, &METAL_KIT).unwrap();
            engine
                .set_macros(MacroValues {
                    tune: 1.0,
                    material: 1.0,
                    strike: 1.0,
                    sympathy_body: 1.0,
                    decay: 1.0,
                    ombak: 1.0,
                })
                .unwrap();
            let mut random = TestRandom::new(0xBADA55);
            engine.trigger_all(10.0, &mut random).unwrap();

            let mut peak = 0.0f32;
            let total_samples = sample_rate as usize * 10;
            for sample_index in 0..total_samples {
                if sample_index % (sample_rate as usize) == 0 && sample_index != 0 {
                    engine.trigger_all(10.0, &mut random).unwrap();
                }
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(peak < 1.0, "sample_rate={sample_rate}, peak={peak}");
        }
    }

    #[test]
    fn changing_kit_keeps_the_engine_api_and_finite_output() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let mut alternate = METAL_KIT;
        alternate.name = "Metal alternate";
        alternate.voices[0].base_size = 0.82;
        engine.set_kit(&alternate).unwrap();
        assert_eq!(engine.kit_name(), "Metal alternate");

        let mut random = TestRandom::new(73);
        engine.trigger_all(0.2, &mut random).unwrap();
        let mut output = [0.0; 256];
        for sample in &mut output {
            *sample = engine.next_sample().0;
        }
        assert_eq!(analyze(&output, 48_000.0).non_finite_samples, 0);
    }

    #[test]
    fn width_controls_stereo_spread_and_external_excitation_is_finite() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine.set_width(0.0).unwrap();
        let mut random = TestRandom::new(0xBEEF);
        engine.trigger_voice(0, 0.1, &mut random).unwrap();

        for _ in 0..256 {
            engine.inject_external_excitation(0.25);
            let (left, right) = engine.next_sample();
            assert!(left.is_finite() && right.is_finite());
            assert!((left - right).abs() < f32::EPSILON);
        }
        assert!(engine.voice_activity()[0] > 0.0);
        assert_eq!(engine.set_width(f32::NAN), Err(Error::InvalidWidth));
    }
}
