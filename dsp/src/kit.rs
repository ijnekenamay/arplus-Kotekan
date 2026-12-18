// SPDX-License-Identifier: GPL-3.0-or-later
//! Six-voice kit personalities, relative macros, and a shared sympathy bridge.
use crate::ClampF32;

use crate::dc_blocker::DCBlocker;
use crate::memory_manager::MemoryManager;
use crate::percussion::{Error as PercussionError, ModalMode, PairSide, Parameters, Percussion};
use crate::Random;

pub const VOICE_COUNT: usize = 6;

const BUS_FREQUENCIES: [f32; 3] = [110.0, 220.0, 330.0];
const BUS_WEIGHTS: [f32; 3] = [1.0, 0.45, 0.2];
const BUS_DECAY_SECONDS: f32 = 0.18;
const BUS_SEND_GAIN: f32 = 0.5;
const BUS_RETURN_GAIN: f32 = 0.5;
/// Kit output level. A solo voice at full velocity peaks around -24 dBFS
/// and all six voices retriggered together stay below -6 dBFS (batch 4
/// measurements in AGENT_NOTES); the previous 0.5/6 put a solo hit near
/// -46 dBFS. The clamp in `next_sample` is a safety net, not the limiter.
const MIX_GAIN: f32 = 0.9;
const OMBAK_FROM_MATERIAL: bool = false;
/// Default ombak macro value: pair difference 10 cents (about 1.3 Hz
/// beat at 232 Hz) out of the 40-cent maximum. Final range is a
/// listening decision (spec 6.6.2).
const INDEPENDENT_OMBAK: f32 = 0.25;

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
        let material =
            (personality.material_bias + (self.material - 0.5) * 0.8).clamp_f32(0.0, 1.0);
        let strike = (personality.exciter + self.strike - 0.5).clamp_f32(0.0, 1.0);
        let sympathy_body_multiplier = 0.25 + 1.5 * self.sympathy_body;
        let decay_multiplier = 0.25 + 1.5 * self.decay;
        let decay = ((decay_multiplier - 0.25) / 1.75).clamp_f32(0.0, 1.0);
        let is_pair = matches!(personality.role, Role::KotekanUpper | Role::KotekanLower);
        let ombak = resolve_ombak(self.material, self.ombak, is_pair, OMBAK_FROM_MATERIAL);
        (
            Parameters {
                size: personality.base_size,
                material,
                strike,
                decay,
                body: (personality.body * sympathy_body_multiplier).clamp_f32(0.0, 1.0),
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
    if from_material { material } else { independent }.clamp_f32(0.0, 1.0)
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
    dc_blockers: [DCBlocker; 2],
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
            dc_blockers: [
                DCBlocker::with_sample_rate(sample_rate),
                DCBlocker::with_sample_rate(sample_rate),
            ],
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
        if velocity == 0 {
            // A zero-velocity hit is silent: no strike, and any ring from
            // a previous hit is left alone (it is not a mute).
            return Ok(());
        }
        let (parameters, tune_semitones) = self.macros.resolve(personality);
        // Velocity is amplitude, with a 1.5-power curve for dynamics:
        // sequencer ghosts (~104) sit about 11 dB under accents (~240),
        // where the previous strike scaling gave only ~4 dB.
        let normalized = velocity as f32 / u8::MAX as f32;
        let amplitude_scale = normalized * libm::sqrtf(normalized);
        let voice = &mut self.voices[index];
        voice.set_pair_side(match personality.role {
            Role::KotekanUpper => PairSide::Upper,
            Role::KotekanLower => PairSide::Lower,
            _ => PairSide::Upper,
        });
        voice.trigger_with_amplitude(
            parameters,
            gate_seconds,
            tune_semitones,
            personality.mode_ratio_offset,
            amplitude_scale,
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

        // Clamp is a safety net; loop gain is bounded by design through
        // the per-voice Q compensation in `Percussion::inject_sympathy`.
        let bridge_output = self
            .bridge
            .tick(bridge_input * BUS_SEND_GAIN)
            .clamp_f32(-1.0, 1.0);
        for index in 0..VOICE_COUNT {
            self.voices[index]
                .inject_sympathy(bridge_output * self.sympathy_sends[index] * BUS_RETURN_GAIN);
        }

        let mid = (left + right) * 0.5;
        let side = (left - right) * self.width;
        // Body/bus modes can drift DC (measured mean up to 1e-4 over a
        // hit before this blocker); block it at the kit output.
        (
            self.dc_blockers[0]
                .tick((mid + side) * MIX_GAIN)
                .clamp_f32(-1.0, 1.0),
            self.dc_blockers[1]
                .tick((mid - side) * MIX_GAIN)
                .clamp_f32(-1.0, 1.0),
        )
    }

    fn update_routing(&mut self) {
        for index in 0..VOICE_COUNT {
            let personality = self.kit.voices[index];
            let sympathy_body_multiplier = 0.25 + 1.5 * self.macros.sympathy_body;
            self.sympathy_sends[index] =
                (personality.sympathy_send * sympathy_body_multiplier).clamp_f32(0.0, 1.0);
            let pan = personality.pan;
            self.pan_gains[index] = [
                libm::sqrtf((1.0 - pan) * 0.5),
                libm::sqrtf((1.0 + pan) * 0.5),
            ];
            // Idle voices (never triggered, or hand mute completed) are
            // configured so they ring sympathetically (spec 4.3.4);
            // unchanged parameters skip the reconfiguration.
            let (parameters, tune_semitones) = self.macros.resolve(personality);
            let voice = &mut self.voices[index];
            voice.set_pair_side(match personality.role {
                Role::KotekanUpper => PairSide::Upper,
                Role::KotekanLower => PairSide::Lower,
                _ => PairSide::Upper,
            });
            // All macros act continuously (review D-4): idle voices
            // are configured for sympathy, ringing voices glide to
            // the new Tune/Material/Strike/Ombak, and Decay/Body use
            // their smoothed paths. Sympathy sends above are already
            // continuous. Ombak has no panel control (spec undecided
            // item 14: material-linked vs independent); it follows
            // this path whenever the macro value changes.
            voice.set_continuous_macros(parameters, tune_semitones, personality.mode_ratio_offset);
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
            // Peak-normalized: resonance gain 1.0 per mode. The previous
            // (1-r)^2 scaling made the bus ~33 dB down at 110 Hz, so
            // sympathy was inaudible at any macro setting.
            mode.configure_peak_normalized(*frequency, BUS_DECAY_SECONDS, sample_rate, 1.0);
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
    #[test]
    fn kit_levels_are_musical_and_never_clip() {
        // Batch 4 (review D-2): a solo hit used to peak near -46 dBFS and
        // the full kit near -37 dBFS. Now a solo voice peaks in the
        // -34..-20 dBFS range and the worst case (all voices, max macros,
        // width 1, retrigger every 50 ms) stays well under clipping.
        let mut solo_memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut solo_memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(7);
        engine
            .trigger_voice_with_velocity(2, 255, 2.0, &mut random)
            .unwrap();
        let mut solo_peak = 0.0f32;
        let mut dc_sum = 0.0f32;
        for _ in 0..24_000 {
            let (left, _) = engine.next_sample();
            solo_peak = solo_peak.max(left.abs());
            dc_sum += left;
        }
        assert!((0.02..=0.1).contains(&solo_peak), "solo peak={solo_peak}");
        assert!(
            (dc_sum / 24_000.0).abs() < 1e-5,
            "kit output DC={}",
            dc_sum / 24_000.0
        );

        for tune in [0.0, 0.5, 1.0] {
            let mut tune_memory = memory();
            let mut engine = KitEngine::<6>::new(48_000.0, &mut tune_memory, &METAL_KIT).unwrap();
            engine
                .set_macros(MacroValues {
                    tune,
                    material: 1.0,
                    strike: 1.0,
                    sympathy_body: 1.0,
                    decay: 1.0,
                    ombak: 1.0,
                })
                .unwrap();
            engine.set_width(1.0).unwrap();
            let mut random = TestRandom::new(1234);
            let mut peak = 0.0f32;
            for index in 0..192_000 {
                if index % 2_400 == 0 {
                    for voice in 0..VOICE_COUNT {
                        engine
                            .trigger_voice_with_velocity(voice, 255, 2.0, &mut random)
                            .unwrap();
                    }
                }
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(peak < 0.5, "tune={tune}, worst-case peak={peak}");
            // After retriggers stop the sympathy loop must decay, not
            // sustain: RMS 1-2 s after the last hit is far under the
            // driven level (a sustaining loop measured RMS ~0.6).
            for _ in 0..48_000 {
                engine.next_sample();
            }
            let mut tail_energy = 0.0f32;
            for _ in 0..48_000 {
                let (left, _) = engine.next_sample();
                tail_energy += left * left;
            }
            let tail_rms = libm::sqrtf(tail_energy / 48_000.0);
            assert!(tail_rms < 0.0005, "tune={tune}, tail RMS={tail_rms}");
        }
    }

    #[test]
    fn unstruck_voices_ring_sympathetically() {
        // Spec 4.3.4: one hit makes the other voices ring faintly, from
        // the very first hit (idle configuration), at a level well under
        // the struck voice.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine
            .set_macros(MacroValues {
                sympathy_body: 1.0,
                decay: 1.0,
                ..MacroValues::default()
            })
            .unwrap();
        let mut random = TestRandom::new(7);
        engine
            .trigger_voice_with_velocity(0, 255, 2.0, &mut random)
            .unwrap();
        let mut peak_activity = [0.0f32; VOICE_COUNT];
        for index in 0..96_000 {
            engine.next_sample();
            if index % 480 == 0 {
                for (peak, level) in peak_activity.iter_mut().zip(engine.voice_activity()) {
                    *peak = peak.max(level);
                }
            }
        }
        assert!(peak_activity[0] > 0.01, "struck activity={peak_activity:?}");
        for (voice, activity) in peak_activity.iter().enumerate().skip(1) {
            assert!(
                *activity > 0.0002,
                "voice {voice} did not ring sympathetically: {peak_activity:?}"
            );
            assert!(
                *activity < peak_activity[0] * 0.25,
                "voice {voice} sympathy too loud: {peak_activity:?}"
            );
        }
    }
    #[test]
    fn velocity_is_amplitude_and_zero_is_silent() {
        // Batch 4 (review D-3): velocity used to scale strike, so
        // velocity 0 still sounded at ~1/3 amplitude and the whole
        // dynamics range was ~10 dB. Now velocity 0 does not strike,
        // and amplitude follows a 1.5-power curve.
        let render_velocity = |velocity: u8| {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
            let mut random = TestRandom::new(7);
            engine
                .trigger_voice_with_velocity(2, velocity, 2.0, &mut random)
                .unwrap();
            let mut output = std::vec![0.0; 24_000];
            for sample in output.iter_mut() {
                *sample = engine.next_sample().0;
            }
            output
        };
        let silent = render_velocity(0);
        assert!(
            silent.iter().all(|sample| *sample == 0.0),
            "velocity 0 must be exactly silent"
        );

        let rms = |samples: &[f32]| {
            libm::sqrtf(samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32)
        };
        let full = render_velocity(255);
        let ghost = render_velocity(104);
        let accent = render_velocity(240);
        let quiet = render_velocity(32);
        // Ghost vs accent: (104/240)^1.5 = 0.285, about -11 dB.
        let ghost_ratio = rms(&ghost) / rms(&accent);
        assert!(
            (0.22..=0.36).contains(&ghost_ratio),
            "ghost/accent RMS ratio={ghost_ratio}"
        );
        assert!(
            rms(&quiet) / rms(&full) < 0.1,
            "velocity 32 RMS ratio={}",
            rms(&quiet) / rms(&full)
        );
        // Same seed: velocity scales amplitude without changing timbre,
        // so the waveform is a scalar multiple up to the voice soft
        // limiter's slight compression near peaks (<1% here).
        let half = render_velocity(128);
        let expected = (128.0f32 / 255.0) * libm::sqrtf(128.0 / 255.0);
        for (scaled, reference) in half.iter().zip(full.iter()) {
            assert!(
                (scaled - reference * expected).abs() < 0.001,
                "velocity changed the waveform shape: {scaled} vs {}",
                reference * expected
            );
        }
    }

    #[test]
    fn external_resonant_input_does_not_clip_and_burst_still_speaks() {
        // Batch 6.5 audit: external excitation had no Q compensation, so
        // a sustained resonant tone clipped immediately (69 Hz sine at
        // amplitude 0.1 reached 0 dBFS at default macros, 95,586 Hz).
        // The envelope-bounded excitation must keep sustained input
        // bounded at any level/decay while a percussive burst still
        // excites the voice audibly.
        let mut worst = 0.0f32;
        for sample_rate in [48_000.0, 95_586.0] {
            for decay in [0.0, 0.5, 1.0] {
                for sympathy_body in [0.5, 1.0] {
                    for frequency in [68.7, 110.0, 190.0] {
                        for amplitude in [0.1, 1.0] {
                            let mut memory = memory();
                            let mut engine =
                                KitEngine::<6>::new(sample_rate, &mut memory, &METAL_KIT).unwrap();
                            engine
                                .set_macros(MacroValues {
                                    decay,
                                    sympathy_body,
                                    ..MacroValues::default()
                                })
                                .unwrap();
                            let mut peak = 0.0f32;
                            let total = sample_rate as usize;
                            for index in 0..total {
                                let input = amplitude
                                    * libm::sinf(
                                        2.0 * core::f32::consts::PI * frequency * index as f32
                                            / sample_rate,
                                    );
                                engine.inject_external_excitation(input);
                                let (left, right) = engine.next_sample();
                                assert!(left.is_finite() && right.is_finite());
                                peak = peak.max(left.abs()).max(right.abs());
                            }
                            worst = worst.max(peak);
                        }
                    }
                }
            }
        }
        assert!(worst < 0.9, "worst sustained peak={worst}");

        // Percussive burst: 5 ms decaying noise at amplitude 0.8, then
        // silence. The voice must ring audibly (well above the bounded
        // sustained level is not required; above -40 dBFS is).
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(0xB01257);
        let burst_samples = (95_586.0 * 0.005) as usize;
        let mut peak = 0.0f32;
        for index in 0..95_586 {
            if index < burst_samples {
                let envelope = libm::expf(-3.0 * index as f32 / burst_samples as f32);
                engine.inject_external_excitation(0.8 * envelope * random.normal() * 0.577);
            }
            let (left, right) = engine.next_sample();
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak > 0.01, "burst excitation inaudible: peak={peak}");
        assert!(peak < 0.9, "burst excitation clipped: peak={peak}");
    }

    #[test]
    fn sympathy_returns_after_hand_mute() {
        // Batch 6.5 audit: sympathy only worked until each voice's
        // first strike; once gated and muted, voices never returned to
        // idle, so spec 4.3.4 did not hold in steady playing. After
        // the hand mute completes the voice must be receptive again.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine
            .set_macros(MacroValues {
                sympathy_body: 1.0,
                decay: 1.0,
                ..MacroValues::default()
            })
            .unwrap();
        let mut random = TestRandom::new(7);
        engine.trigger_all(0.05, &mut random).unwrap();
        // Let every gate expire and every hand mute complete (and the
        // activity followers forget the initial hits).
        for _ in 0..96_000 {
            engine.next_sample();
        }
        let baseline = engine.voice_activity();
        engine
            .trigger_voice_with_velocity(2, 255, 2.0, &mut random)
            .unwrap();
        let mut peak_activity = [0.0f32; VOICE_COUNT];
        for index in 0..96_000 {
            engine.next_sample();
            if index % 480 == 0 {
                for (peak, level) in peak_activity.iter_mut().zip(engine.voice_activity()) {
                    *peak = peak.max(level);
                }
            }
        }
        assert!(peak_activity[2] > 0.01, "struck activity={peak_activity:?}");
        for voice in [0, 1, 3, 4, 5] {
            assert!(
                peak_activity[voice] > baseline[voice] * 10.0
                    && peak_activity[voice] > 0.00005,
                "voice {voice} did not ring after mute: baseline={baseline:?} peak={peak_activity:?}"
            );
            assert!(
                peak_activity[voice] < peak_activity[2] * 0.25,
                "voice {voice} sympathy too loud: {peak_activity:?}"
            );
        }
        // The loop must decay, not sustain, once hits stop.
        for _ in 0..48_000 {
            engine.next_sample();
        }
        let mut tail_energy = 0.0f32;
        for _ in 0..48_000 {
            let (left, _) = engine.next_sample();
            tail_energy += left * left;
        }
        let tail_rms = libm::sqrtf(tail_energy / 48_000.0);
        assert!(tail_rms < 0.0005, "sympathy tail sustains: RMS={tail_rms}");
    }

    #[test]
    fn decay_ramp_while_ringing_keeps_sympathy_bounded() {
        // Batch 6.5 audit: sympathy Q compensation was computed at
        // trigger-time Decay only, so raising Decay mid-ring raised
        // modal Q uncompensated (loop gain up to ~7x, eating the
        // oscillation margin). Compensation now tracks set_decay.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine
            .set_macros(MacroValues {
                sympathy_body: 1.0,
                decay: 0.0,
                ..MacroValues::default()
            })
            .unwrap();
        let mut random = TestRandom::new(0xDEC0DE);
        engine.trigger_all(10.0, &mut random).unwrap();
        let mut peak = 0.0f32;
        // Ramp Decay 0 -> 1 over 0.5 s while ringing, retriggering to
        // keep energy in the loop, then hold at maximum for 2 s.
        for step in 0..=50 {
            engine
                .set_macros(MacroValues {
                    sympathy_body: 1.0,
                    decay: step as f32 / 50.0,
                    ..MacroValues::default()
                })
                .unwrap();
            if step % 10 == 0 {
                engine.trigger_all(10.0, &mut random).unwrap();
            }
            for _ in 0..480 {
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
            }
        }
        for index in 0..96_000 {
            if index % 24_000 == 0 {
                engine.trigger_all(10.0, &mut random).unwrap();
            }
            let (left, right) = engine.next_sample();
            assert!(left.is_finite() && right.is_finite());
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak < 0.9, "decay ramp peak={peak}");
        // After hits stop the loop decays instead of sustaining.
        for _ in 0..48_000 {
            engine.next_sample();
        }
        let mut tail_energy = 0.0f32;
        for _ in 0..48_000 {
            let (left, _) = engine.next_sample();
            tail_energy += left * left;
        }
        let tail_rms = libm::sqrtf(tail_energy / 48_000.0);
        assert!(tail_rms < 0.0005, "sympathy tail sustains: RMS={tail_rms}");
    }

    #[test]
    fn maximum_sympathy_is_stable_across_decay_range() {
        // Batch 6.5 audit: at Decay 0 / maximum Sympathy the loop
        // self-oscillated to clipping (batch 4 measured margin only at
        // long decay). One strike, gate held open, no retriggers: the
        // tail must decay at every decay setting.
        for decay in [0.0, 0.25, 0.5, 1.0] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
            engine
                .set_macros(MacroValues {
                    sympathy_body: 1.0,
                    decay,
                    ..MacroValues::default()
                })
                .unwrap();
            let mut random = TestRandom::new(7);
            engine
                .trigger_voice_with_velocity(0, 255, 10.0, &mut random)
                .unwrap();
            let mut peak = 0.0f32;
            for _ in 0..96_000 {
                let (left, right) = engine.next_sample();
                peak = peak.max(left.abs()).max(right.abs());
            }
            let mut tail_energy = 0.0f32;
            for _ in 0..24_000 {
                let (left, _) = engine.next_sample();
                tail_energy += left * left;
            }
            let tail_rms = libm::sqrtf(tail_energy / 24_000.0);
            assert!(peak < 0.9, "decay={decay}: peak={peak}");
            assert!(
                tail_rms < 0.001,
                "decay={decay}: sympathy tail sustains, RMS={tail_rms}"
            );
        }
    }

    #[test]
    fn idle_voices_skip_reconfigure_when_macros_unchanged() {
        // Batch 6.5 audit: configure_idle ran the full mode
        // configuration on every 1 kHz macro update while any voice
        // was untriggered, inside the audio interrupt.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let counts = |engine: &KitEngine<6>| {
            let mut counts = [0; VOICE_COUNT];
            for (count, voice) in counts.iter_mut().zip(engine.voices.iter()) {
                *count = voice.idle_configure_count();
            }
            counts
        };
        let initial = counts(&engine);
        assert!(initial.iter().all(|count| *count == 1), "{initial:?}");
        for _ in 0..100 {
            engine.set_macros(MacroValues::default()).unwrap();
        }
        assert_eq!(counts(&engine), initial);
        // Decay/body-only moves act continuously and must not trigger
        // the full reconfiguration either.
        engine
            .set_macros(MacroValues {
                decay: 0.9,
                sympathy_body: 0.9,
                ..MacroValues::default()
            })
            .unwrap();
        assert_eq!(counts(&engine), initial);
        // A tuning change reconfigures each idle voice exactly once.
        engine
            .set_macros(MacroValues {
                tune: 0.75,
                decay: 0.9,
                sympathy_body: 0.9,
                ..MacroValues::default()
            })
            .unwrap();
        let tuned = counts(&engine);
        assert!(
            tuned
                .iter()
                .zip(initial.iter())
                .all(|(after, before)| *after == before + 1),
            "{tuned:?} vs {initial:?}"
        );
        // After a strike and completed hand mute, the voice returns to
        // idle and reconfigures once (zero-jitter tuning), then caches.
        let mut random = TestRandom::new(3);
        engine.trigger_voice(0, 0.05, &mut random).unwrap();
        for _ in 0..24_000 {
            engine.next_sample();
        }
        engine
            .set_macros(MacroValues {
                tune: 0.75,
                decay: 0.9,
                sympathy_body: 0.9,
                ..MacroValues::default()
            })
            .unwrap();
        let returned = counts(&engine);
        assert_eq!(returned[0], tuned[0] + 1, "{returned:?} vs {tuned:?}");
        assert_eq!(&returned[1..], &tuned[1..]);
        engine
            .set_macros(MacroValues {
                tune: 0.75,
                decay: 0.9,
                sympathy_body: 0.9,
                ..MacroValues::default()
            })
            .unwrap();
        assert_eq!(counts(&engine), returned);
    }
}
