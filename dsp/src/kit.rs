// SPDX-License-Identifier: GPL-3.0-or-later
//! Six-voice kit personalities, relative macros, and a shared sympathy bridge.
use crate::ClampF32;

use crate::dc_blocker::DCBlocker;
use crate::memory_manager::MemoryManager;
pub use crate::percussion::Articulation;
use crate::percussion::{Error as PercussionError, ModalMode, PairSide, Parameters, Percussion};
use crate::Random;

pub const VOICE_COUNT: usize = 6;

/// Sympathy bus mode ratios over the tuning tonic (spec undecided
/// item 8, resolved in batch 9): at the default 55 Hz tonic these
/// are the previous fixed 110/220/330 Hz.
const BUS_TONIC_RATIOS: [f32; 3] = [2.02, 3.97, 6.13];
const BUS_WEIGHTS: [f32; 3] = [0.58, 0.40, 0.18];
const BUS_DECAY_SECONDS: f32 = 0.14;
const BUS_SEND_GAIN: f32 = 0.95;
/// Raised from 0.65 when harmonic gating (item 1) multiplied
/// send/return by coupling <= 1. Hardware round 7 trimmed
/// only the 110 Hz bus mode weight (1.0 -> 0.65): cutting the
/// return gain too starved sympathy audibility in tests,
/// and low receivers are already output-trimmed.
const BUS_RETURN_GAIN: f32 = 1.15;
/// Kit output level. Hardware round 6 (2026-12-18): first real
/// Patch SM audition was loud and distorted even though host
/// peaks never reached the 0.5 hard clamp (measured worst case
/// at 95,586 Hz, all voices full velocity every 25 ms, macros
/// maxed, sustained external excitation: peak 0.39, RMS 0.079).
/// Eurorack outputs are hot and the dense groove RMS reads far
/// louder than peak figures suggest, so the mix is halved
/// (-6 dB vs the previous 1.35) and a soft limiter (identity
/// below the knee, asymptote at OUTPUT_LIMIT) replaces the
/// hard clamp as the ceiling. Hardware round 7 owner
/// correction: overall volume was about right or slightly
/// small; the problem is distortion and a beepy tone, not
/// level. So the mix goes slightly UP (0.675 -> 0.78) to
/// compensate the deeper low-register trim, and the limiter
/// knee/ceiling rise to 0.16/0.28 so the limiter itself
/// waveshapes less (a low knee on heavy lows is a distortion
/// source, not a cure). Round 8: owner reports the round-7
/// level is now small (recording RMS halved vs round 6) and
/// the remaining distortion was residual DMA repeats, not
/// level, so the mix rises to 1.15 (+3.4 dB) with knee/limit
/// 0.24/0.42 to restore level with headroom. Round 9 raised
/// mix/knee/limit to 1.25/0.30/0.48 with the character pass;
/// owner auditioned it on hardware: sounds good, could be
/// louder. Round 10 scales mix, knee, and limit by x1.5
/// (+3.5 dB) together, so the limiter character and the
/// typical-groove-below-knee relationship are unchanged and
/// only the absolute level rises. Host worst case (all
/// voices full velocity every 25 ms, macros maxed, sustained
/// external excitation) peaked 0.289 at the old gain, i.e.
/// ~0.43 after scaling, still below the 0.45 knee and far
/// under the 0.72 asymptote. Round 11: owner wants another
/// ~+3 dB with slight distortion remaining. Mix and knee
/// scale x1.41 (2.65/0.64) but the asymptote caps at 0.90
/// (x1.41 would breach DAC full scale); worst-case Metal
/// peak 0.433 -> ~0.61 stays below the knee, so measured
/// operation remains purely linear and the limiter adds no
/// distortion. The remaining distortion hunt found the
/// per-voice cubic limiter discontinuous at its identity
/// boundary (see percussion::soft_limit).
const MIX_GAIN: f32 = 2.65;
/// Soft-limiter knee: below this the output is exact.
const OUTPUT_KNEE: f32 = 0.64;
/// Soft-limiter asymptote: output magnitude never reaches this.
const OUTPUT_LIMIT: f32 = 0.90;

/// Rational soft limiter: identity below OUTPUT_KNEE, then
/// smoothly approaching OUTPUT_LIMIT with unit slope at the
/// knee. Cheap (one division), no transcendentals, and
/// NaN-free for finite input.
fn soft_limit_output(sample: f32) -> f32 {
    let magnitude = sample.abs();
    if magnitude <= OUTPUT_KNEE {
        sample
    } else {
        let excess = (magnitude - OUTPUT_KNEE) / (OUTPUT_LIMIT - OUTPUT_KNEE);
        let limited = OUTPUT_KNEE + (OUTPUT_LIMIT - OUTPUT_KNEE) * (excess / (1.0 + excess));
        if sample < 0.0 {
            -limited
        } else {
            limited
        }
    }
}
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoicePersonality {
    pub base_size: f32,
    /// Scale degree within the octave (Phase 7, spec undecided item
    /// 5): 0 is the tonic, values wrap by the current scale's length,
    /// so the same personality retunes musically in every scale.
    pub scale_degree: i8,
    /// Octave register above the tuning tonic. Kept separate from
    /// the degree so switching between 5-, 7-, and 24-note scales
    /// preserves each voice's register instead of collapsing the
    /// pitch toward the tonic.
    pub octave: i8,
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

/// Fixed physical character of a kit (sound-variation batch,
/// 2026-12-18): the traits that make the five kits different
/// instruments rather than one engine with different tables.
/// None of these is a panel macro; the playable axes
/// (Material/CUTOFF, Strike, Decay, Sympathy/Body) act on top,
/// with per-kit response ranges below so turning a knob does not
/// collapse the kits into each other. Neutral values (all
/// multipliers 1, harmonic 0, ranges covering the old mapping,
/// filter open) reproduce the pre-batch behavior.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KitCharacter {
    /// Inharmonic stretch multiplier (Metal clangorous, Tabla tidy).
    pub stretch: f32,
    /// Frequency-dependent damping multiplier (Wood darkens fast).
    pub damping: f32,
    /// Mode-ratio blend toward the harmonic series (Tabla sings).
    pub harmonic: f32,
    /// Mechanical strike-noise multiplier (Wood driest).
    pub noise: f32,
    /// Per-hit jitter multiplier (skin/wood irregular, metal precise).
    pub jitter: f32,
    /// Amplitude-tension pitch multiplier (membranes highest).
    pub tension: f32,
    /// Pitch-glide amount multiplier (Tabla bayan largest).
    pub glide: f32,
    /// How much strike velocity deepens the pitch glide
    /// (Skin's pitch moves with the hand).
    pub velocity_glide: f32,
    /// Body amount multiplier (Taiko/Skin weight, Wood little).
    pub body: f32,
    /// Sympathy send multiplier (Metal most, Taiko/Wood restrained).
    pub sympathy: f32,
    /// Absolute decay-time multiplier.
    pub decay: f32,
    /// Body-resonance decay multiplier (Taiko longest).
    pub body_decay: f32,
    /// Per-voice individuality spread within the kit (decay /
    /// material / body variation across the six voices).
    pub voice_spread: f32,
    /// Material macro travel: material = bias + (macro-0.5)*range.
    pub material_range: f32,
    /// Strike macro travel: strike = exciter + (macro-0.5)*range.
    pub strike_range: f32,
    /// Decay macro mapping: decay parameter at macro 0 and 1.
    /// Metal never fully dries out; Wood never rings long.
    pub decay_range: [f32; 2],
    /// Fixed lowpass cutoff (Hz): the kit's spectral fingerprint
    /// at identical macro settings.
    pub filter_cutoff_hz: f32,
    /// Fixed filter resonance (Q).
    pub filter_q: f32,
    /// KS string share of the resonator mix (see Parameters).
    pub string_mix: f32,
    /// Shell base frequency at largest size, Hz.
    pub body_base_hz: f32,
}

impl KitCharacter {
    fn is_valid(self) -> bool {
        [
            self.stretch,
            self.damping,
            self.noise,
            self.jitter,
            self.tension,
            self.glide,
            self.velocity_glide,
            self.body,
            self.sympathy,
            self.decay,
            self.body_decay,
            self.voice_spread,
            self.material_range,
            self.strike_range,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=3.0).contains(value))
            && self.harmonic.is_finite()
            && (0.0..=1.0).contains(&self.harmonic)
            && self.decay_range[0].is_finite()
            && self.decay_range[1].is_finite()
            && (0.0..=1.0).contains(&self.decay_range[0])
            && (0.0..=1.0).contains(&self.decay_range[1])
            && self.decay_range[0] <= self.decay_range[1]
            && self.filter_cutoff_hz.is_finite()
            && (400.0..=16_000.0).contains(&self.filter_cutoff_hz)
            && self.filter_q.is_finite()
            && (0.3..=4.0).contains(&self.filter_q)
            && self.string_mix.is_finite()
            && (0.0..=1.0).contains(&self.string_mix)
            && self.body_base_hz.is_finite()
            && (40.0..=600.0).contains(&self.body_base_hz)
    }
}

/// Per-voice individuality directions, scaled by the kit's
/// `voice_spread` (character-peakiness batch, 2026-12-19).
/// Owner feedback: six voices read as one sound at six pitches,
/// density changed but there was no depth. Each voice is now a
/// distinct physical object: its own filter cutoff/resonance,
/// shell size, modal stretch/damping, excitation noise, string
/// share, strike position, and a few cents of pitch individuality
/// (inside the scale). The kotekan pair (voices 2/3) sits at
/// opposite ends of nearly every axis so upper/lower read as two
/// instruments, not one voice panned twice.
#[derive(Clone, Copy)]
struct VoiceSpread {
    decay: f32,
    material: f32,
    body: f32,
    filter: f32,
    resonance: f32,
    body_freq: f32,
    stretch: f32,
    damping: f32,
    noise: f32,
    string: f32,
    detune_cents: f32,
    position: f32,
}

const VOICE_SPREAD: [VoiceSpread; VOICE_COUNT] = [
    VoiceSpread {
        decay: 0.9,
        material: -0.6,
        body: 1.0,
        filter: -0.7,
        resonance: 0.4,
        body_freq: -0.8,
        stretch: -0.4,
        damping: 0.5,
        noise: -0.5,
        string: 0.3,
        detune_cents: -6.0,
        position: -0.5,
    },
    VoiceSpread {
        decay: -0.7,
        material: 0.45,
        body: -0.8,
        filter: 0.55,
        resonance: -0.3,
        body_freq: 0.7,
        stretch: 0.35,
        damping: -0.4,
        noise: 0.4,
        string: -0.25,
        detune_cents: 5.0,
        position: 0.35,
    },
    VoiceSpread {
        decay: 0.75,
        material: 1.0,
        body: 0.5,
        filter: 0.9,
        resonance: 0.9,
        body_freq: 1.0,
        stretch: 0.8,
        damping: -0.7,
        noise: 0.7,
        string: -0.5,
        detune_cents: -11.0,
        position: 0.8,
    },
    VoiceSpread {
        decay: -1.0,
        material: -0.9,
        body: -0.7,
        filter: -0.75,
        resonance: -0.7,
        body_freq: -0.9,
        stretch: -0.7,
        damping: 0.55,
        noise: -0.6,
        string: 0.45,
        detune_cents: 9.0,
        position: -0.8,
    },
    VoiceSpread {
        decay: 0.55,
        material: 0.7,
        body: 0.3,
        filter: 0.65,
        resonance: 0.6,
        body_freq: 0.55,
        stretch: 0.5,
        damping: -0.5,
        noise: 0.55,
        string: -0.35,
        detune_cents: -4.0,
        position: 0.55,
    },
    VoiceSpread {
        decay: -0.45,
        material: -0.75,
        body: -0.55,
        filter: -0.55,
        resonance: -0.5,
        body_freq: -0.65,
        stretch: -0.5,
        damping: 0.65,
        noise: -0.45,
        string: 0.3,
        detune_cents: 13.0,
        position: -0.65,
    },
];

/// Front-back placement per voice: (delay milliseconds, level).
/// Foundation/key sit in front, colotomic/shimmer behind, the
/// kotekan pair at different depths. Sub-millisecond delays at
/// engine rate are cheap (one ring read/write per voice) and
/// give the ensemble depth a pure pan law cannot.
const VOICE_DEPTH: [(f32, f32); VOICE_COUNT] = [
    (0.55, 0.92),
    (0.05, 1.05),
    (0.25, 1.00),
    (0.38, 0.97),
    (0.12, 1.03),
    (0.70, 0.88),
];

#[derive(Clone, Copy, Debug)]
pub struct KitDefinition {
    pub name: &'static str,
    pub character: KitCharacter,
    /// Velocity-to-brightness range (syxg-inspired batch): the
    /// exciter/modal brightness multiplier at velocity 0 and at
    /// full velocity. Weak hits are rounder, not just quieter;
    /// each kit sets how wide that timbral swing is.
    pub velocity_brightness: [f32; 2],
    pub voices: [VoicePersonality; VOICE_COUNT],
}

impl KitDefinition {
    fn is_valid(self) -> bool {
        self.character.is_valid()
            && self
                .velocity_brightness
                .iter()
                .all(|value| value.is_finite() && (0.2..=1.6).contains(value))
            && self.velocity_brightness[0] <= self.velocity_brightness[1]
            && self.voices.iter().all(|voice| {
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
                    && (-2..=4).contains(&voice.octave)
                    && voice.mode_ratio_offset.is_finite()
                    && (-1.0..=1.0).contains(&voice.mode_ratio_offset)
                    && voice.pan.is_finite()
                    && (-1.0..=1.0).contains(&voice.pan)
            })
    }
}

/// Kit tuning (Phase 7): a tonic plus the scale's cumulative cents
/// within one octave (`cents[0] == 0`, strictly increasing, all
/// below 1200). Microtonal scales are represented exactly at cent
/// resolution; the control crate builds these from the 31-scale
/// library (quarter-tone steps) plus the slendro/pelog
/// approximations of spec 6.6.2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tuning {
    pub tonic_hz: f32,
    pub cents: [i16; 24],
    pub len: u8,
}

impl Tuning {
    pub fn new(tonic_hz: f32, cents: &[i16]) -> Option<Self> {
        if !tonic_hz.is_finite() || !(20.0..=1_000.0).contains(&tonic_hz) {
            return None;
        }
        if cents.is_empty() || cents.len() > 24 || cents[0] != 0 {
            return None;
        }
        if cents.windows(2).any(|pair| pair[1] <= pair[0]) || cents[cents.len() - 1] >= 1200 {
            return None;
        }
        let mut table = [0_i16; 24];
        table[..cents.len()].copy_from_slice(cents);
        Some(Self {
            tonic_hz,
            cents: table,
            len: cents.len() as u8,
        })
    }

    /// 12-tone equal temperament at the given tonic; the engine
    /// default before the controller publishes a culture tuning.
    pub fn chromatic(tonic_hz: f32) -> Self {
        let mut cents = [0_i16; 24];
        for (index, cent) in cents.iter_mut().take(12).enumerate() {
            *cent = index as i16 * 100;
        }
        Self {
            tonic_hz,
            cents,
            len: 12,
        }
    }

    fn is_valid(self) -> bool {
        // Public fields: guard len before slicing (len 0 or >24
        // would panic / divide by zero downstream).
        (1..=24).contains(&self.len)
            && Self::new(self.tonic_hz, &self.cents[..self.len as usize]).is_some()
    }

    /// Cents above the tonic for a personality's degree/octave.
    pub fn degree_cents(self, scale_degree: i8, octave: i8) -> f32 {
        let index = (scale_degree as i32).rem_euclid(self.len as i32) as usize;
        octave as f32 * 1200.0 + self.cents[index] as f32
    }

    /// Fundamental frequency for a degree/octave plus a continuous
    /// transpose (the Tune macro, in cents).
    pub fn frequency(self, scale_degree: i8, octave: i8, transpose_cents: f32) -> f32 {
        let cents = self.degree_cents(scale_degree, octave) + transpose_cents;
        self.tonic_hz * libm::expf(cents * core::f32::consts::LN_2 / 1200.0)
    }
}

impl Default for Tuning {
    fn default() -> Self {
        Self::chromatic(55.0)
    }
}

pub const METAL_KIT: KitDefinition = KitDefinition {
    name: "Metal",
    velocity_brightness: [0.45, 1.40],
    character: KitCharacter {
        stretch: 2.35,
        damping: 0.30,
        harmonic: 0.0,
        noise: 0.75,
        jitter: 0.5,
        tension: 0.4,
        glide: 0.6,
        velocity_glide: 0.2,
        body: 0.45,
        sympathy: 1.05,
        decay: 1.30,
        body_decay: 1.25,
        voice_spread: 1.0,
        material_range: 1.15,
        strike_range: 0.95,
        decay_range: [0.25, 1.0],
        filter_cutoff_hz: 8500.0,
        filter_q: 1.25,
        string_mix: 0.22,
        body_base_hz: 105.0,
    },
    voices: [
        VoicePersonality {
            base_size: 0.92,
            scale_degree: 0,
            octave: 0,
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
            scale_degree: 0,
            octave: 1,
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
            base_size: 0.54,
            scale_degree: 1,
            octave: 2,
            material_bias: 0.18,
            mode_ratio_offset: 0.02,
            exciter: 0.55,
            body: 0.32,
            sympathy_send: 0.48,
            pitch_glide: 0.10,
            pan: -0.50,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            base_size: 0.42,
            scale_degree: 1,
            octave: 2,
            material_bias: 0.48,
            mode_ratio_offset: 0.07,
            exciter: 0.90,
            body: 0.16,
            sympathy_send: 0.32,
            pitch_glide: 0.05,
            pan: 0.50,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            base_size: 0.25,
            scale_degree: 0,
            octave: 3,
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
            scale_degree: 3,
            octave: 3,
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

/// Western culture kit (Phase 9, spec 4.4.3): "Wood & Blip", the
/// minimal-house slice. Voice sketch from the spec: 1 short dry
/// low, 2/3 wood, 4 click, 5/6 high tuned blips. Roles keep the
/// shared template skeleton (colotomic / foundation / kotekan pair
/// / key / shimmer) so templates, gate lengths, and scenes work
/// unchanged; the kotekan pair is wood (upper) against click
/// (lower), a complementary wood/click line. Degrees are chosen
/// for the culture's home scale (Ionian): tonic low, fifth
/// foundation, third/fifth wood-click pair, tonic/third blips.
/// Sizes are small (short decays) and sympathy sends low: dry and
/// sparse against Metal's long ring (spec 4.4.4 silhouette).
pub const WOOD_BLIP_KIT: KitDefinition = KitDefinition {
    name: "Wood & Blip",
    velocity_brightness: [0.35, 1.15],
    character: KitCharacter {
        stretch: 0.55,
        damping: 1.65,
        harmonic: 0.05,
        noise: 1.28,
        jitter: 1.9,
        tension: 0.5,
        glide: 0.8,
        velocity_glide: 0.3,
        body: 0.32,
        sympathy: 0.65,
        decay: 0.68,
        body_decay: 0.45,
        voice_spread: 1.8,
        material_range: 0.65,
        strike_range: 1.25,
        decay_range: [0.0, 0.50],
        filter_cutoff_hz: 4200.0,
        filter_q: 1.8,
        string_mix: 0.28,
        body_base_hz: 210.0,
    },
    voices: [
        VoicePersonality {
            // Short, dry low: tonic with a pitch-drop glide.
            base_size: 0.35,
            scale_degree: 0,
            octave: 0,
            material_bias: 0.08,
            mode_ratio_offset: -0.04,
            exciter: 0.55,
            body: 0.45,
            sympathy_send: 0.35,
            pitch_glide: 0.30,
            pan: 0.0,
            priority: 6,
            role: Role::Colotomic,
        },
        VoicePersonality {
            // Wood foundation on the fifth.
            base_size: 0.30,
            scale_degree: 4,
            octave: 1,
            material_bias: 0.10,
            mode_ratio_offset: -0.02,
            exciter: 0.65,
            body: 0.30,
            sympathy_send: 0.30,
            pitch_glide: 0.04,
            pan: -0.20,
            priority: 5,
            role: Role::Foundation,
        },
        VoicePersonality {
            // Wood block, kotekan upper (third).
            base_size: 0.22,
            scale_degree: 2,
            octave: 2,
            material_bias: 0.14,
            mode_ratio_offset: 0.0,
            exciter: 0.72,
            body: 0.22,
            sympathy_send: 0.20,
            pitch_glide: 0.02,
            pan: -0.40,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            // Dry click, kotekan lower (fifth): hardest exciter,
            // almost no body, shortest decay in the kit.
            base_size: 0.05,
            scale_degree: 4,
            octave: 2,
            material_bias: 0.28,
            mode_ratio_offset: 0.06,
            exciter: 0.95,
            body: 0.05,
            sympathy_send: 0.10,
            pitch_glide: 0.0,
            pan: 0.40,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            // Tuned blip on the tonic, two octaves over the low.
            base_size: 0.18,
            scale_degree: 0,
            octave: 3,
            material_bias: 0.38,
            mode_ratio_offset: 0.04,
            exciter: 0.82,
            body: 0.10,
            sympathy_send: 0.20,
            pitch_glide: 0.03,
            pan: 0.20,
            priority: 2,
            role: Role::Key,
        },
        VoicePersonality {
            // High tuned blip (third), the shimmer role.
            base_size: 0.15,
            scale_degree: 2,
            octave: 3,
            material_bias: 0.48,
            mode_ratio_offset: 0.08,
            exciter: 0.78,
            body: 0.12,
            sympathy_send: 0.15,
            pitch_glide: 0.05,
            pan: -0.10,
            priority: 1,
            role: Role::Shimmer,
        },
    ],
};

/// Japanese culture kit (Phase 10, spec 4.4.3): "Taiko & Kane".
/// Voice sketch from the spec: 1 large taiko low, 2 mid taiko,
/// 3 shime-daiko high skin, 4 wood, 5 kane (metal bell), 6 high
/// metal. Roles keep the shared skeleton; the kotekan pair is
/// shime skin (upper) against wood (lower). Degrees are chosen
/// for the home scale (Hirajoshi, cents 0/200/300/700/800):
/// tonic low, fifth foundation, second/third pair, flattened
/// sixth kane, tonic shimmer two registers up. Skin voices are
/// large-bodied with low material bias; the kane pair carries the
/// metal ring and the sympathy sends, so the kit reads as skin
/// and wood punctuated by bell metal.
pub const TAIKO_KANE_KIT: KitDefinition = KitDefinition {
    name: "Taiko & Kane",
    velocity_brightness: [0.40, 1.30],
    character: KitCharacter {
        stretch: 0.70,
        damping: 1.35,
        harmonic: 0.05,
        noise: 1.05,
        jitter: 1.3,
        tension: 1.65,
        glide: 1.30,
        velocity_glide: 0.5,
        body: 1.25,
        sympathy: 0.85,
        decay: 1.12,
        body_decay: 1.80,
        voice_spread: 1.5,
        material_range: 0.75,
        strike_range: 1.05,
        decay_range: [0.05, 0.85],
        filter_cutoff_hz: 2600.0,
        filter_q: 1.35,
        string_mix: 0.50,
        body_base_hz: 72.0,
    },
    voices: [
        VoicePersonality {
            // Large taiko: tonic, biggest body in the kit.
            base_size: 0.85,
            scale_degree: 0,
            octave: 0,
            material_bias: 0.05,
            mode_ratio_offset: -0.03,
            exciter: 0.50,
            body: 0.65,
            sympathy_send: 0.50,
            pitch_glide: 0.10,
            pan: 0.0,
            priority: 6,
            role: Role::Colotomic,
        },
        VoicePersonality {
            // Mid taiko foundation on the fifth.
            base_size: 0.60,
            scale_degree: 3,
            octave: 1,
            material_bias: 0.08,
            mode_ratio_offset: -0.02,
            exciter: 0.60,
            body: 0.50,
            sympathy_send: 0.40,
            pitch_glide: 0.05,
            pan: -0.20,
            priority: 5,
            role: Role::Foundation,
        },
        VoicePersonality {
            // Shime-daiko: tight high skin, kotekan upper.
            base_size: 0.35,
            scale_degree: 1,
            octave: 2,
            material_bias: 0.12,
            mode_ratio_offset: 0.0,
            exciter: 0.80,
            body: 0.30,
            sympathy_send: 0.30,
            pitch_glide: 0.02,
            pan: -0.40,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            // Wood (hyoshigi-like), kotekan lower: dry, hard.
            base_size: 0.22,
            scale_degree: 2,
            octave: 2,
            material_bias: 0.20,
            mode_ratio_offset: 0.02,
            exciter: 0.88,
            body: 0.18,
            sympathy_send: 0.20,
            pitch_glide: 0.0,
            pan: 0.40,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            // Kane bell: flattened sixth, long metal ring.
            base_size: 0.45,
            scale_degree: 4,
            octave: 2,
            material_bias: 0.50,
            mode_ratio_offset: 0.06,
            exciter: 0.70,
            body: 0.25,
            sympathy_send: 0.45,
            pitch_glide: 0.03,
            pan: 0.20,
            priority: 2,
            role: Role::Key,
        },
        VoicePersonality {
            // High metal shimmer on the tonic.
            base_size: 0.16,
            scale_degree: 0,
            octave: 3,
            material_bias: 0.45,
            mode_ratio_offset: 0.10,
            exciter: 0.45,
            body: 0.22,
            sympathy_send: 0.35,
            pitch_glide: 0.05,
            pan: -0.10,
            priority: 1,
            role: Role::Shimmer,
        },
    ],
};

/// Arab culture kit (Phase 11, spec 4.4.3): "Skin", hand-played
/// membranes at the center. Voice sketch from the spec: 1 large
/// low membrane (udu-pot-like), 2 mid-low conga, 3 mid-high
/// bongo, 4 dry wood click, 5 tuned blip (key/tongue), 6 metal
/// shimmer. Roles keep the shared skeleton; the kotekan pair is
/// bongo (upper) against rim click (lower) — the dum/tak contrast
/// of spec 6.6.3 mapped onto low membrane vs edge click. Degrees
/// are chosen for the home scale (Hijaz, cents
/// 0/100/400/500/700/800/1000): tonic low with a pot-like pitch
/// bend, fifth foundation, major-third/fourth pair, minor-sixth
/// tongue, flat-second shimmer. Membranes are body-heavy with
/// the lowest material biases of any kit; only the tongue and
/// shimmer ring metallic.
pub const SKIN_KIT: KitDefinition = KitDefinition {
    name: "Skin",
    velocity_brightness: [0.30, 1.10],
    character: KitCharacter {
        stretch: 0.38,
        damping: 0.62,
        harmonic: 0.28,
        noise: 1.22,
        jitter: 1.8,
        tension: 2.0,
        glide: 1.50,
        velocity_glide: 1.0,
        body: 1.18,
        sympathy: 0.85,
        decay: 0.82,
        body_decay: 1.55,
        voice_spread: 1.9,
        material_range: 0.55,
        strike_range: 1.15,
        decay_range: [0.02, 0.62],
        filter_cutoff_hz: 3800.0,
        filter_q: 2.0,
        string_mix: 0.58,
        body_base_hz: 88.0,
    },
    voices: [
        VoicePersonality {
            // Large low membrane (udu pot): tonic, pitch bend.
            base_size: 0.70,
            scale_degree: 0,
            octave: 0,
            material_bias: 0.04,
            mode_ratio_offset: -0.04,
            exciter: 0.45,
            body: 0.70,
            sympathy_send: 0.45,
            pitch_glide: 0.28,
            pan: 0.0,
            priority: 6,
            role: Role::Colotomic,
        },
        VoicePersonality {
            // Mid-low conga foundation on the fifth.
            base_size: 0.50,
            scale_degree: 4,
            octave: 1,
            material_bias: 0.06,
            mode_ratio_offset: -0.02,
            exciter: 0.65,
            body: 0.55,
            sympathy_send: 0.40,
            pitch_glide: 0.08,
            pan: -0.25,
            priority: 5,
            role: Role::Foundation,
        },
        VoicePersonality {
            // Mid-high bongo, kotekan upper (major third).
            base_size: 0.32,
            scale_degree: 2,
            octave: 2,
            material_bias: 0.10,
            mode_ratio_offset: 0.0,
            exciter: 0.80,
            body: 0.35,
            sympathy_send: 0.30,
            pitch_glide: 0.03,
            pan: -0.40,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            // Dry rim click, kotekan lower (fourth): the tak.
            base_size: 0.16,
            scale_degree: 3,
            octave: 2,
            material_bias: 0.25,
            mode_ratio_offset: 0.04,
            exciter: 0.92,
            body: 0.10,
            sympathy_send: 0.15,
            pitch_glide: 0.0,
            pan: 0.40,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            // Tuned tongue blip (minor sixth).
            base_size: 0.30,
            scale_degree: 5,
            octave: 2,
            material_bias: 0.45,
            mode_ratio_offset: 0.05,
            exciter: 0.65,
            body: 0.20,
            sympathy_send: 0.35,
            pitch_glide: 0.04,
            pan: 0.20,
            priority: 2,
            role: Role::Key,
        },
        VoicePersonality {
            // Metal shimmer on the flat second, high register.
            base_size: 0.18,
            scale_degree: 1,
            octave: 3,
            material_bias: 0.50,
            mode_ratio_offset: 0.10,
            exciter: 0.50,
            body: 0.28,
            sympathy_send: 0.30,
            pitch_glide: 0.05,
            pan: -0.10,
            priority: 1,
            role: Role::Shimmer,
        },
    ],
};

/// Indian culture kit (Phase 12, spec 4.4.3): "Tabla" (working
/// name). Voice sketch from the spec: 1 low bayan-like membrane
/// with large pitch glide, 2 mid membrane, 3 high tabla-like
/// membrane (integer-ratio-leaning), 4-6 undecided — filled here
/// as 4 rim click (kinar edge), 5 tuned tongue/key, 6 high
/// metal shimmer (manjira-like), mirroring the other kits'
/// skeleton so templates and scenes work unchanged. The kotekan
/// pair is high tabla (upper) against rim click (lower).
/// Degrees are chosen for the home scale (Mayamalavagowla,
/// cents 0/100/400/500/700/800/1100): tonic bayan, fifth dayan,
/// major-third/fourth pair, minor-sixth key, major-seventh
/// shimmer. The bayan carries the largest pitch glide of any
/// voice (the spec's defining trait); membranes stay low-bias
/// and body-heavy, the shimmer rings metallic.
pub const TABLA_KIT: KitDefinition = KitDefinition {
    name: "Tabla",
    velocity_brightness: [0.60, 1.35],
    character: KitCharacter {
        stretch: 0.18,
        damping: 0.68,
        harmonic: 0.85,
        noise: 1.00,
        jitter: 1.4,
        tension: 1.45,
        glide: 1.55,
        velocity_glide: 0.7,
        body: 1.0,
        sympathy: 1.00,
        decay: 0.92,
        body_decay: 1.05,
        voice_spread: 1.6,
        material_range: 0.70,
        strike_range: 1.25,
        decay_range: [0.12, 0.90],
        filter_cutoff_hz: 5200.0,
        filter_q: 1.45,
        string_mix: 0.65,
        body_base_hz: 155.0,
    },
    voices: [
        VoicePersonality {
            // Bayan: tonic, largest pitch glide in any kit.
            base_size: 0.75,
            scale_degree: 0,
            octave: 0,
            material_bias: 0.05,
            mode_ratio_offset: -0.04,
            exciter: 0.50,
            body: 0.60,
            sympathy_send: 0.50,
            pitch_glide: 0.50,
            pan: -0.15,
            priority: 6,
            role: Role::Colotomic,
        },
        VoicePersonality {
            // Dayan mid membrane on the fifth.
            base_size: 0.45,
            scale_degree: 4,
            octave: 1,
            material_bias: 0.08,
            mode_ratio_offset: -0.02,
            exciter: 0.70,
            body: 0.45,
            sympathy_send: 0.40,
            pitch_glide: 0.15,
            pan: 0.15,
            priority: 5,
            role: Role::Foundation,
        },
        VoicePersonality {
            // High tabla, kotekan upper (major third):
            // integer-ratio-leaning modes (small negative offset
            // counteracts the material stretch).
            base_size: 0.30,
            scale_degree: 2,
            octave: 2,
            material_bias: 0.15,
            mode_ratio_offset: -0.03,
            exciter: 0.85,
            body: 0.30,
            sympathy_send: 0.35,
            pitch_glide: 0.05,
            pan: -0.40,
            priority: 4,
            role: Role::KotekanUpper,
        },
        VoicePersonality {
            // Rim click (kinar), kotekan lower (fourth).
            base_size: 0.15,
            scale_degree: 3,
            octave: 2,
            material_bias: 0.30,
            mode_ratio_offset: 0.04,
            exciter: 0.95,
            body: 0.08,
            sympathy_send: 0.15,
            pitch_glide: 0.0,
            pan: 0.40,
            priority: 4,
            role: Role::KotekanLower,
        },
        VoicePersonality {
            // Tuned tongue/key (minor sixth).
            base_size: 0.28,
            scale_degree: 5,
            octave: 2,
            material_bias: 0.40,
            mode_ratio_offset: 0.05,
            exciter: 0.78,
            body: 0.18,
            sympathy_send: 0.30,
            pitch_glide: 0.04,
            pan: 0.20,
            priority: 2,
            role: Role::Key,
        },
        VoicePersonality {
            // High metal shimmer (major seventh), manjira-like.
            base_size: 0.18,
            scale_degree: 6,
            octave: 3,
            material_bias: 0.55,
            mode_ratio_offset: 0.10,
            exciter: 0.55,
            body: 0.26,
            sympathy_send: 0.30,
            pitch_glide: 0.05,
            pan: -0.10,
            priority: 1,
            role: Role::Shimmer,
        },
    ],
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MacroValues {
    pub tune: f32,
    pub material: f32,
    pub strike: f32,
    pub sympathy_body: f32,
    pub decay: f32,
    pub ombak: f32,
    /// INTERACTION macro (advanced batch): Directed Sympathy
    /// network dynamism. 0 = static coupling (previous
    /// behavior exactly).
    pub interaction: f32,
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
            interaction: 0.0,
        }
    }
}

impl MacroValues {
    /// True when every macro moved less than the routing deadband
    /// since `other`. The control task republishes macro values at
    /// 1 kHz; knob/CV jitter below this step (~1.2 cents of Tune)
    /// must not re-run routing in the audio interrupt (hardware
    /// boot failure 2026-12-18: unconditional routing starved the
    /// control task before it could write the panel LEDs).
    /// Skipped values are not stored, so slow drift accumulates
    /// against the stored values and crosses the deadband.
    fn approx_eq(self, other: Self) -> bool {
        // Wide enough that pot/CV jitter at the 1 kHz republication
        // rate does not re-run routing (~65-90k cycles on
        // hardware) constantly; voice parameters slew per sample,
        // so steps of this size are inaudible. Skipped values are
        // not stored, so real travel still accumulates across it.
        const DEADBAND: f32 = 1.0 / 256.0;
        (self.tune - other.tune).abs() < DEADBAND
            && (self.material - other.material).abs() < DEADBAND
            && (self.strike - other.strike).abs() < DEADBAND
            && (self.sympathy_body - other.sympathy_body).abs() < DEADBAND
            && (self.decay - other.decay).abs() < DEADBAND
            && (self.ombak - other.ombak).abs() < DEADBAND
            && (self.interaction - other.interaction).abs() < DEADBAND
    }

    fn is_valid(self) -> bool {
        [
            self.tune,
            self.material,
            self.strike,
            self.sympathy_body,
            self.decay,
            self.ombak,
            self.interaction,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
    }

    /// Resolve macros against a personality and the current tuning.
    /// The Tune macro is the kit reference pitch (spec 5: TONE is
    /// the tonic transpose, +-12 semitones, continuous so it bends
    /// ringing voices); the scale degree itself never moves.
    fn resolve(
        self,
        personality: VoicePersonality,
        character: KitCharacter,
        voice_index: usize,
        tuning: Tuning,
    ) -> (Parameters, f32) {
        let tune_semitones = (self.tune - 0.5) * 24.0;
        let spread = character.voice_spread;
        let voice = VOICE_SPREAD[voice_index % VOICE_COUNT];
        // Pitch individuality: a few cents per voice, inside the
        // scale, so unisons/octaves beat like separate objects.
        let pitch_hz = tuning.frequency(
            personality.scale_degree,
            personality.octave,
            tune_semitones * 100.0 + voice.detune_cents * 0.7 * spread,
        );
        // Macro response ranges are per-kit: the same knob travel
        // moves Metal's material twice as far as Skin's, Wood's
        // decay range ends where Metal's is still warming up, so
        // kits stay distinct at every knob position. On top of
        // that, every voice is spread around the kit character
        // (filter/shell/stretch/damping/noise/string/position),
        // so density changes reveal different instruments, not
        // more copies of one sound.
        let material = (personality.material_bias
            + (self.material - 0.5) * character.material_range
            + voice.material * 0.08 * spread)
            .clamp_f32(0.0, 1.0);
        let strike = (personality.exciter
            + (self.strike - 0.5) * character.strike_range
            + voice.noise * 0.07 * spread)
            .clamp_f32(0.0, 1.0);
        let sympathy_body_multiplier = 0.25 + 1.5 * self.sympathy_body;
        let decay = character.decay_range[0]
            + (character.decay_range[1] - character.decay_range[0]) * self.decay;
        let is_pair = matches!(personality.role, Role::KotekanUpper | Role::KotekanLower);
        let ombak = resolve_ombak(self.material, self.ombak, is_pair, OMBAK_FROM_MATERIAL);
        (
            Parameters {
                size: personality.base_size,
                pitch_hz,
                material,
                strike,
                // CONT. is one panel axis: low = edge strike (dark,
                // comb-notched), high = centre strike (fuller,
                // brighter). Each voice also has its own habitual
                // strike position around the macro.
                strike_position: (self.strike + voice.position * 0.16 * spread).clamp_f32(0.0, 1.0),
                decay,
                body: (personality.body
                    * sympathy_body_multiplier
                    * character.body
                    * (1.0 + voice.body * 0.30 * spread))
                    .clamp_f32(0.0, 1.0),
                glide: (personality.pitch_glide
                    * character.glide
                    * (1.0 + voice.body * 0.20 * spread))
                    .clamp_f32(0.0, 1.0),
                ombak,
                stretch: (character.stretch * (1.0 + voice.stretch * 0.22 * spread))
                    .clamp_f32(0.0, 3.0),
                damping: (character.damping * (1.0 + voice.damping * 0.25 * spread))
                    .clamp_f32(0.0, 3.0),
                harmonic: (character.harmonic - voice.stretch * 0.05 * spread).clamp_f32(0.0, 1.0),
                noise: (character.noise * (1.0 + voice.noise * 0.35 * spread)).clamp_f32(0.0, 3.0),
                jitter: (character.jitter * (1.0 + voice.noise * 0.30 * spread))
                    .clamp_f32(0.0, 3.0),
                tension: (character.tension * (1.0 + voice.body * 0.25 * spread))
                    .clamp_f32(0.0, 3.0),
                decay_scale: (character.decay * (1.0 + voice.decay * 0.22 * spread))
                    .clamp_f32(0.2, 2.5),
                body_decay_scale: (character.body_decay * (1.0 + voice.body * 0.35 * spread))
                    .clamp_f32(0.2, 3.0),
                filter_cutoff_hz: (character.filter_cutoff_hz
                    * libm::expf(voice.filter * 0.30 * spread))
                .clamp_f32(400.0, 16_000.0),
                filter_q: (character.filter_q * (1.0 + voice.resonance * 0.35 * spread))
                    .clamp_f32(0.3, 4.0),
                string_mix: (character.string_mix + voice.string * 0.16 * spread)
                    .clamp_f32(0.0, 1.0),
                body_base_hz: (character.body_base_hz
                    * libm::expf(voice.body_freq * 0.30 * spread))
                .clamp_f32(40.0, 600.0),
            },
            // Transpose is already inside pitch_hz; the percussion
            // transpose input stays 0 so it is not applied twice.
            0.0,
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
    InvalidTuning,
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

/// Fail-safe gate for continuous BURST INPUT excitation.
///
/// The panel probe decides "nothing patched" by detecting its own
/// normalling sequence in the audio input. If that detection ever
/// fails (audio overrun repeating stale RX halves is enough), the
/// unpatched input carries the probe square wave, and injecting it
/// continuously rings voice 0 as a loud sustained beep while the
/// sympathy bus wakes every voice (2026-12-18 hardware round 5:
/// loud beep, dead knobs/clock, clock into BURST reacted).
/// Injection therefore requires all of: probe reporting a patched
/// input continuously for ~50 ms, a real signal level above a
/// noise floor, and it passes through a DC blocker at reduced
/// gain. A sustained level alone (probe/DC) decays out of the
/// envelope follower's transient window and stops injecting.
pub struct ExternalExcitationGate {
    stable_blocks: u32,
    envelope: f32,
    slow_envelope: f32,
    dc: f32,
    open: bool,
}

impl Default for ExternalExcitationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ExternalExcitationGate {
    /// Blocks (64 samples) of continuous "patched" before opening.
    const STABLE_BLOCKS: u32 = 75;
    /// Minimum block peak for a plausible patched signal.
    const LEVEL_FLOOR: f32 = 0.02;
    /// Injection gain relative to the raw input sample.
    const GAIN: f32 = 0.5;

    pub fn new() -> Self {
        Self {
            stable_blocks: 0,
            envelope: 0.0,
            slow_envelope: 0.0,
            dc: 0.0,
            open: false,
        }
    }

    /// Decide injection for one audio block from its left-input
    /// peak and the probe's patched report. Call once per block
    /// before rendering it.
    pub fn update_block(&mut self, input_connected: bool, block_peak: f32) -> bool {
        if input_connected {
            self.stable_blocks = self.stable_blocks.saturating_add(1);
        } else {
            self.stable_blocks = 0;
        }
        let peak = if block_peak.is_finite() {
            block_peak.abs()
        } else {
            0.0
        };
        // Fast envelope tracks transients; slow envelope tracks a
        // sustained level. Injection needs a transient above the
        // sustained floor, so a steady probe square / DC offset
        // cannot keep the gate open.
        self.envelope = peak.max(self.envelope * 0.90);
        self.slow_envelope += (peak - self.slow_envelope) * 0.01;
        self.open = self.stable_blocks >= Self::STABLE_BLOCKS
            && self.envelope > Self::LEVEL_FLOOR
            && self.envelope > self.slow_envelope * 1.5;
        self.open
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// DC-block and scale one input sample for injection.
    pub fn process_sample(&mut self, sample: f32) -> f32 {
        if !sample.is_finite() {
            return 0.0;
        }
        self.dc += (sample - self.dc) * 0.0013;
        (sample - self.dc) * Self::GAIN
    }
}

/// Width curve (owner request 2026-12-19): typical settings
/// (<= 0.65, the demo position) behave as before — personality
/// pans at full value at 0.65, side level proportional — while
/// the top third of the knob is deliberately extreme: pans are
/// driven to the edges, side level more than triples, and the
/// side/depth delays stretch. Mono compatibility is structural:
/// the mid signal never changes, side cancels in mono, and even
/// a hard-panned voice remains in the mid at half amplitude.
fn width_extreme(width: f32) -> f32 {
    ((width - 0.65) / 0.35).clamp_f32(0.0, 1.0)
}

fn width_pan_scale(width: f32) -> f32 {
    if width <= 0.65 {
        width / 0.65
    } else {
        let t = width_extreme(width);
        1.0 + t * t * 1.2
    }
}

fn width_side_gain(width: f32) -> f32 {
    if width <= 0.65 {
        width * 0.7
    } else {
        let t = width_extreme(width);
        0.455 + t * t * 1.1
    }
}

/// A fixed six-voice engine. Kit changes replace data, not the public API.
pub struct KitEngine<'a, const MODES: usize = 6> {
    voices: [Percussion<MODES>; VOICE_COUNT],
    kit: &'a KitDefinition,
    tuning: Tuning,
    /// Personality/tuning each voice was struck with. A kit or scale
    /// switch applies to idle voices and future strikes immediately,
    /// while ringing voices ring out with their struck personality
    /// (spec 4.4.5: the previous kit's resonance is not cut).
    active_personalities: [VoicePersonality; VOICE_COUNT],
    active_tunings: [Tuning; VOICE_COUNT],
    /// Kit character each voice was struck with (ring-out rule
    /// applies to character too: a ringing Taiko keeps its dark
    /// fixed filter while the new kit's idle voices adopt theirs).
    active_characters: [KitCharacter; VOICE_COUNT],
    sample_rate: f32,
    macros: MacroValues,
    sympathy_sends: [f32; VOICE_COUNT],
    /// Cached per-voice bus send weights (harmonic agreement with
    /// the receptive receivers), recomputed only when the
    /// receptive mask or the coupling matrix changes instead of
    /// per sample.
    send_weights: [f32; VOICE_COUNT],
    send_weight_mask: u8,
    /// Harmonic-gated sympathy coupling (item 1): coupling[source]
    /// [receiver] from the pitch ratio between the two voices.
    /// Near-integer ratios couple strongly; inharmonic relations
    /// couple at a low floor, so the shared resonance agrees with
    /// the scale instead of washing over it.
    sympathy_coupling: [[f32; VOICE_COUNT]; VOICE_COUNT],
    /// Directed Sympathy affinity (advanced batch): learned
    /// co-ringing relations in 0..=1. Striking a voice while
    /// another rings raises their affinity; every strike decays
    /// all affinities, so unused relations fade. Effective
    /// coupling scales the static harmonic matrix by a bounded
    /// factor (see `effective_coupling`); INTERACTION = 0 is
    /// the static network exactly.
    sympathy_affinity: [[f32; VOICE_COUNT]; VOICE_COUNT],
    /// Voice pitches the coupling matrix was last computed from;
    /// routing recomputes the matrix only when a pitch actually
    /// moved, not on every macro/kit republication.
    coupling_frequencies: [f32; VOICE_COUNT],
    /// Idle/ringing state routing last observed per voice. A voice
    /// finishing its hand mute (or being struck) changes which
    /// personality routing applies, so routing re-runs on a state
    /// flip even when kit/macros are unchanged. Flips are latched
    /// in `next_sample`/trigger, not only observed by setters, so
    /// a strike-and-mute between republications is not missed.
    routing_idle_state: [bool; VOICE_COUNT],
    routing_dirty: bool,
    /// Test observable: how often routing actually ran.
    #[cfg(test)]
    routing_update_count: usize,
    /// Most recently struck voice: its harmonic relations gate the
    /// bus return, since it is the energy currently entering the
    /// shared resonance. -1 before the first strike.
    last_struck: i8,
    pan_gains: [[f32; 2]; VOICE_COUNT],
    /// Per-voice front-back depth: short delay ring + base delay
    /// in samples (VOICE_DEPTH). One read/write per voice per
    /// sample; no allocation, no transcendentals.
    voice_delay: [[f32; 32]; VOICE_COUNT],
    voice_delay_index: [usize; VOICE_COUNT],
    voice_delay_samples: [usize; VOICE_COUNT],
    activity: [f32; VOICE_COUNT],
    width: f32,
    bridge: SympathyBus,
    /// Short delay on the stereo side signal (~0.25 ms) so the
    /// width is decorrelated rather than a pure level difference
    /// (sound batch 2026-12-18).
    side_delay: [f32; 64],
    side_delay_index: usize,
    side_delay_samples: usize,
    side_lp: f32,
    side_lp_alpha: f32,
    activity_decay: f32,
    dc_blockers: [DCBlocker; 2],
}

impl<'a, const MODES: usize> KitEngine<'a, MODES> {
    pub fn new(
        sample_rate: f32,
        memory: &mut MemoryManager,
        kit: &'a KitDefinition,
    ) -> Result<Self, Error> {
        let mut slot = core::mem::MaybeUninit::uninit();
        Self::init_in_place(&mut slot, sample_rate, memory, kit)?;
        // SAFETY: init_in_place fully initialized the slot.
        Ok(unsafe { slot.assume_init() })
    }

    /// Construct in place, field by field, without materializing
    /// the engine (or its six voices) as a by-value temporary.
    /// Firmware init uses this for its SRAM static: at opt-level
    /// "z" by-value construction of large objects summed into an
    /// init frame that overflowed the flip-link stack (2026-12-18
    /// hardware boot failure). On error the slot is left partially
    /// initialized and must not be used or dropped.
    pub fn init_in_place<'s>(
        slot: &'s mut core::mem::MaybeUninit<Self>,
        sample_rate: f32,
        memory: &mut MemoryManager,
        kit: &'a KitDefinition,
    ) -> Result<&'s mut Self, Error> {
        if !kit.is_valid() {
            return Err(Error::InvalidKit);
        }
        let engine = slot.as_mut_ptr();
        // SAFETY: each field is written exactly once before the
        // engine reference is formed at the end.
        unsafe {
            for index in 0..VOICE_COUNT {
                core::ptr::write(
                    core::ptr::addr_of_mut!((*engine).voices[index]),
                    Percussion::new(sample_rate, memory)?,
                );
            }
            core::ptr::write(core::ptr::addr_of_mut!((*engine).kit), kit);
            core::ptr::write(core::ptr::addr_of_mut!((*engine).tuning), Tuning::default());
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).active_personalities),
                kit.voices,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).active_tunings),
                [Tuning::default(); VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).active_characters),
                [kit.character; VOICE_COUNT],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).sample_rate), sample_rate);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).macros),
                MacroValues::default(),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).sympathy_sends),
                [0.0; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).send_weights),
                [0.0; VOICE_COUNT],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).send_weight_mask), 0xFF);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).sympathy_coupling),
                [[1.0; VOICE_COUNT]; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).sympathy_affinity),
                [[0.0; VOICE_COUNT]; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).coupling_frequencies),
                [0.0; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).routing_idle_state),
                [true; VOICE_COUNT],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).routing_dirty), false);
            #[cfg(test)]
            core::ptr::write(core::ptr::addr_of_mut!((*engine).routing_update_count), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*engine).last_struck), -1);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).pan_gains),
                [[0.0; 2]; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).voice_delay),
                [[0.0; 32]; VOICE_COUNT],
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).voice_delay_index),
                [0; VOICE_COUNT],
            );
            let mut delay_samples = [0_usize; VOICE_COUNT];
            for (index, (delay_ms, _level)) in VOICE_DEPTH.iter().enumerate() {
                delay_samples[index] = ((sample_rate * delay_ms / 1000.0) as usize).clamp(0, 31);
            }
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).voice_delay_samples),
                delay_samples,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).activity),
                [0.0; VOICE_COUNT],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).width), 0.5);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).bridge),
                SympathyBus::new(sample_rate),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).side_delay), [0.0; 64]);
            core::ptr::write(core::ptr::addr_of_mut!((*engine).side_delay_index), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).side_delay_samples),
                ((sample_rate * 0.00018) as usize).clamp(1, 63),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*engine).side_lp), 0.0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).side_lp_alpha),
                1.0 - libm::expf(-2.0 * core::f32::consts::PI * 1_800.0 / sample_rate),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*engine).activity_decay),
                libm::expf(-1.0 / (0.2 * sample_rate)),
            );
            for index in 0..2 {
                core::ptr::write(
                    core::ptr::addr_of_mut!((*engine).dc_blockers[index]),
                    DCBlocker::with_sample_rate(sample_rate),
                );
            }
            let engine = &mut *engine;
            engine.update_routing();
            Ok(engine)
        }
    }

    pub fn kit_name(&self) -> &'static str {
        self.kit.name
    }

    /// Switch kit (culture sphere, spec 4.4.5). Idle voices adopt
    /// the new personalities at once; ringing voices keep the
    /// personality they were struck with until their hand mute
    /// completes, so the previous kit rings out over the new one.
    /// All coefficient changes slew per sample (review D-7), so the
    /// switch itself does not click.
    pub fn set_kit(&mut self, kit: &'a KitDefinition) -> Result<(), Error> {
        if !kit.is_valid() {
            return Err(Error::InvalidKit);
        }
        // The control task republishes the current kit every
        // millisecond; routing is transcendentals, so an unchanged
        // kit (and no idle-state flip) is a comparison only.
        if core::ptr::eq(self.kit, kit) && !self.routing_dirty {
            return Ok(());
        }
        self.kit = kit;
        self.update_routing();
        Ok(())
    }

    pub fn tuning(&self) -> Tuning {
        self.tuning
    }

    /// Switch scale tuning (GROUP/SCALE, spec 4.4.5/5). Same
    /// ring-out rule as `set_kit`. The sympathy bus follows the
    /// tonic (spec undecided item 8): its modes sit at 2x/4x/6x the
    /// tonic, which at the default 55 Hz tonic is the previous
    /// fixed 110/220/330 Hz.
    pub fn set_tuning(&mut self, tuning: Tuning) -> Result<(), Error> {
        if !tuning.is_valid() {
            return Err(Error::InvalidTuning);
        }
        if tuning == self.tuning && !self.routing_dirty {
            return Ok(());
        }
        self.tuning = tuning;
        self.bridge.set_tonic(tuning.tonic_hz, self.sample_rate);
        self.update_routing();
        Ok(())
    }

    pub fn set_macros(&mut self, macros: MacroValues) -> Result<(), Error> {
        if !macros.is_valid() {
            return Err(Error::InvalidMacros);
        }
        if macros.approx_eq(self.macros) && !self.routing_dirty {
            return Ok(());
        }
        self.macros = macros;
        self.update_routing();
        Ok(())
    }

    /// Apply kit/tuning/macros/width as one batch, routing at
    /// most once. Firmware snapshot application previously ran
    /// up to three routing passes per trigger/block (audit
    /// round 9: routing is 20-28% of an audio block on hardware).
    pub fn apply_snapshot(
        &mut self,
        kit: &'a KitDefinition,
        tuning: Tuning,
        macros: MacroValues,
        width: f32,
    ) -> Result<(), Error> {
        if !kit.is_valid() {
            return Err(Error::InvalidKit);
        }
        if !tuning.is_valid() {
            return Err(Error::InvalidTuning);
        }
        if !macros.is_valid() {
            return Err(Error::InvalidMacros);
        }
        let changed = !core::ptr::eq(self.kit, kit)
            || tuning != self.tuning
            || !macros.approx_eq(self.macros)
            || self.routing_dirty;
        self.kit = kit;
        if tuning != self.tuning {
            self.bridge.set_tonic(tuning.tonic_hz, self.sample_rate);
        }
        self.tuning = tuning;
        self.macros = macros;
        self.set_width(width)?;
        if changed {
            self.update_routing();
        }
        Ok(())
    }

    /// Effective Directed Sympathy coupling: static harmonic
    /// matrix scaled by learned affinity and INTERACTION.
    /// Bounded multiplier [0.65, 1.35] before the 1.2 clamp;
    /// INTERACTION = 0 returns the static value exactly.
    fn effective_coupling(&self, source: usize, receiver: usize) -> f32 {
        let base = self.sympathy_coupling[source][receiver];
        let interaction = self.macros.interaction;
        if interaction <= 0.0 || source == receiver {
            return base;
        }
        let affinity = self.sympathy_affinity[source][receiver];
        (base * (1.0 - 0.35 * interaction + 0.70 * interaction * affinity)).clamp_f32(0.0, 1.2)
    }

    /// Learn co-ringing relations at strike time: receivers
    /// still ringing (activity above floor) gain affinity
    /// toward the struck voice; all affinities decay slightly
    /// on every strike so the network keeps evolving instead
    /// of saturating. Trigger-time O(36), no per-sample work.
    fn learn_sympathy_affinity(&mut self, struck: usize) {
        if self.macros.interaction <= 0.0 {
            return;
        }
        for source in 0..VOICE_COUNT {
            for receiver in 0..VOICE_COUNT {
                self.sympathy_affinity[source][receiver] *= 0.995;
            }
        }
        for receiver in 0..VOICE_COUNT {
            if receiver == struck {
                continue;
            }
            let ringing = (self.activity[receiver] * 24.0).clamp_f32(0.0, 1.0);
            if ringing > 0.02 {
                let affinity = &mut self.sympathy_affinity[struck][receiver];
                *affinity += (1.0 - *affinity) * 0.18 * ringing;
            }
        }
        // Send weights depend on effective coupling now.
        self.send_weight_mask = 0xFF;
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
        self.trigger_voice_articulated(
            index,
            velocity,
            gate_seconds,
            Articulation::default(),
            random,
        )
    }

    /// Strike with sequencer articulation context (item 2):
    /// repetition softening, trend brightness, and decay shaping
    /// ride along with the hit.
    pub fn trigger_voice_articulated(
        &mut self,
        index: usize,
        velocity: u8,
        gate_seconds: f32,
        articulation: Articulation,
        random: &mut impl Random,
    ) -> Result<(), Error> {
        let personality = *self.kit.voices.get(index).ok_or(Error::InvalidVoiceIndex)?;
        if velocity == 0 {
            // A zero-velocity hit is silent: no strike, and any ring from
            // a previous hit is left alone (it is not a mute).
            return Ok(());
        }
        let (mut parameters, tune_semitones) =
            self.macros
                .resolve(personality, self.kit.character, index, self.tuning);
        if self.active_personalities[index] != personality
            || self.active_tunings[index] != self.tuning
            || self.active_characters[index] != self.kit.character
        {
            self.routing_dirty = true;
        }
        self.active_personalities[index] = personality;
        self.active_tunings[index] = self.tuning;
        self.active_characters[index] = self.kit.character;
        // Velocity is amplitude, with a 1.5-power curve for dynamics:
        // sequencer ghosts (~104) sit about 11 dB under accents (~240),
        // where the previous strike scaling gave only ~4 dB.
        let normalized = velocity as f32 / u8::MAX as f32;
        // Velocity glide (kit character): a harder hand bends
        // the membrane pitch further (Skin most, Metal barely).
        parameters.glide = (parameters.glide
            * (0.7 + 0.6 * normalized * self.kit.character.velocity_glide))
            .clamp_f32(0.0, 1.0);
        let amplitude_scale = normalized * libm::sqrtf(normalized);
        // Velocity brightness (item 6): per-kit range table, sqrt
        // interpolation so the timbral swing is mostly spent by
        // mid velocity.
        let [bright_low, bright_high] = self.kit.velocity_brightness;
        let brightness_scale = bright_low + (bright_high - bright_low) * libm::sqrtf(normalized);
        self.learn_sympathy_affinity(index);
        self.last_struck = index as i8;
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
            brightness_scale,
            articulation,
            random,
        )?;
        Ok(())
    }

    pub fn set_width(&mut self, width: f32) -> Result<(), Error> {
        if !width.is_finite() || !(0.0..=1.0).contains(&width) {
            return Err(Error::InvalidWidth);
        }
        // Pan gains are width-scaled in routing; only re-route
        // when the knob actually moved (jitter deadband, same
        // discipline as macros).
        if (width - self.width).abs() >= 1.0 / 256.0 {
            self.width = width;
            self.routing_dirty = true;
        }
        Ok(())
    }

    pub fn voice_activity(&self) -> [f32; VOICE_COUNT] {
        self.activity
    }

    pub fn inject_external_excitation(&mut self, sample: f32) {
        self.last_struck = 0;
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
        if !self.routing_dirty
            && self
                .voices
                .iter()
                .zip(self.routing_idle_state.iter())
                .any(|(voice, routed)| voice.is_idle() != *routed)
        {
            self.routing_dirty = true;
        }
        // Route once per idle/personality flip, here, rather than
        // on the next setter republication: republication of
        // unchanged state then never changes audio (bit-identical
        // test), and firmware snapshot application cannot stack
        // multiple routing passes into one block (round-9 audit).
        if self.routing_dirty {
            self.update_routing();
        }
        // Refresh cached send weights when the receptive set
        // changes (gate open/close), not per sample.
        let mut receptive_mask = 0u8;
        for index in 0..VOICE_COUNT {
            if self.voices[index].is_receptive() {
                receptive_mask |= 1 << index;
            }
        }
        if receptive_mask != self.send_weight_mask {
            self.send_weight_mask = receptive_mask;
            for index in 0..VOICE_COUNT {
                // Send weight: how harmonically this voice agrees
                // with the currently receptive receivers.
                let mut weight = 0.0;
                let mut receivers = 0.0;
                for receiver in 0..VOICE_COUNT {
                    if receiver != index && receptive_mask & (1 << receiver) != 0 {
                        weight += self.effective_coupling(index, receiver);
                        receivers += 1.0;
                    }
                }
                self.send_weights[index] = if receivers > 0.0 {
                    weight / receivers
                } else {
                    0.0
                };
            }
        }
        // Whole-kit sleep: every voice rested and the bus quiet
        // means exact silence; zero the output filter states so
        // their asymptotic tails do not keep the kit (and the
        // activity LEDs) technically awake forever.
        if self.voices.iter().all(|voice| voice.is_rested())
            && self.bridge.state_peak() < 2.0e-6
            && self
                .voice_delay
                .iter()
                .flatten()
                .all(|sample| sample.abs() < 2.0e-6)
        {
            for level in self.activity.iter_mut() {
                *level *= self.activity_decay;
            }
            self.side_lp = 0.0;
            self.side_delay = [0.0; 64];
            self.voice_delay = [[0.0; 32]; VOICE_COUNT];
            self.dc_blockers[0].reset();
            self.dc_blockers[1].reset();
            return (0.0, 0.0);
        }
        let mut left = 0.0;
        let mut right = 0.0;
        let mut bridge_input = 0.0;
        // Depth delays stretch in the width knob's extreme zone.
        let depth_scale = 1.0 + width_extreme(self.width);
        for index in 0..VOICE_COUNT {
            let raw = self.voices[index].next_sample();
            // Front-back depth: back voices arrive later and
            // slightly quieter (level folded into pan gains).
            let delay = ((self.voice_delay_samples[index] as f32 * depth_scale) as usize).min(31);
            let write = self.voice_delay_index[index];
            self.voice_delay[index][write] = raw;
            let read = (write + 32 - delay) % 32;
            let sample = self.voice_delay[index][read];
            self.voice_delay_index[index] = (write + 1) % 32;
            self.activity[index] = sample.abs().max(self.activity[index] * self.activity_decay);
            if sample != 0.0 && receptive_mask & (1 << index) != 0 {
                bridge_input += sample * self.sympathy_sends[index] * self.send_weights[index];
            }
            left += sample * self.pan_gains[index][0];
            right += sample * self.pan_gains[index][1];
        }

        // Clamp is a safety net; loop gain is bounded by design through
        // the per-voice Q compensation in `Percussion::inject_sympathy`.
        // A non-finite bus state resets instead of injecting NaN into
        // every voice forever (clamp_f32 passes NaN through).
        // Bus sleep: no input and inaudible state costs nothing.
        let mut bridge_output = if bridge_input.abs() < 1.0e-6 && self.bridge.state_peak() < 2.0e-6
        {
            0.0
        } else {
            self.bridge.tick(bridge_input * BUS_SEND_GAIN)
        };
        if !bridge_output.is_finite() {
            self.bridge.reset();
            bridge_output = 0.0;
        }
        let bridge_output = bridge_output.clamp_f32(-1.0, 1.0);
        // Bus noise floor: below this, do not wake rested voices.
        if bridge_output.abs() >= 2.0e-5 {
            for index in 0..VOICE_COUNT {
                if !self.voices[index].is_receptive() {
                    continue;
                }
                // Return gate: the last struck voice's harmonic
                // relation to this receiver. Inharmonic receivers hear
                // only the floor coupling; octave/fifth relations ring.
                let coupling = if self.last_struck >= 0 {
                    self.effective_coupling(self.last_struck as usize, index)
                } else {
                    1.0
                };
                self.voices[index].inject_sympathy(
                    bridge_output * self.sympathy_sends[index] * BUS_RETURN_GAIN * coupling,
                );
            }
        }

        let mid = (left + right) * 0.5;
        // Side lowpassed + scaled: full-band delayed side combs
        // at ~2.4/7.2 kHz and reads as phasey cheap width.
        self.side_lp +=
            self.side_lp_alpha * ((left - right) * width_side_gain(self.width) - self.side_lp);
        let side_raw = self.side_lp;
        let side_delay =
            ((self.side_delay_samples as f32 * (1.0 + width_extreme(self.width) * 2.0)) as usize)
                .min(63);
        let read_index = (self.side_delay_index + 64 - side_delay) % 64;
        let side = self.side_delay[read_index];
        self.side_delay[self.side_delay_index] = side_raw;
        self.side_delay_index = (self.side_delay_index + 1) % 64;
        // Body/bus modes can drift DC (measured mean up to 1e-4 over a
        // hit before this blocker); block it at the kit output.
        let left_out = self.dc_blockers[0].tick((mid + side) * MIX_GAIN);
        let right_out = self.dc_blockers[1].tick((mid - side) * MIX_GAIN);
        if !left_out.is_finite() || !right_out.is_finite() {
            // Last-resort recovery: a NaN in blocker state would
            // otherwise silence/poison the output permanently.
            self.dc_blockers[0].reset();
            self.dc_blockers[1].reset();
            return (0.0, 0.0);
        }
        (soft_limit_output(left_out), soft_limit_output(right_out))
    }

    fn update_routing(&mut self) {
        #[cfg(test)]
        {
            self.routing_update_count += 1;
        }
        self.routing_dirty = false;
        self.send_weight_mask = 0xFF;
        for (index, (_delay_ms, depth_level)) in VOICE_DEPTH.iter().enumerate() {
            let depth_level = *depth_level;
            self.routing_idle_state[index] = self.voices[index].is_idle();
            // Idle voices follow the current kit/tuning; ringing
            // voices keep their struck personality/tuning so a
            // culture switch rings out instead of morphing mid-hit
            // (spec 4.4.5). Macros still act on both, continuously.
            let idle = self.voices[index].is_idle();
            let personality = if idle {
                self.kit.voices[index]
            } else {
                self.active_personalities[index]
            };
            let tuning = if idle {
                self.tuning
            } else {
                self.active_tunings[index]
            };
            let character = if idle {
                self.kit.character
            } else {
                self.active_characters[index]
            };
            let sympathy_body_multiplier = 0.25 + 1.5 * self.macros.sympathy_body;
            self.sympathy_sends[index] =
                (personality.sympathy_send * sympathy_body_multiplier * character.sympathy)
                    .clamp_f32(0.0, 1.0);
            // Width-scaled pan (extreme zone drives voices to
            // the edges) times the voice's depth level.
            let pan = (personality.pan * width_pan_scale(self.width)).clamp_f32(-1.0, 1.0);
            self.pan_gains[index] = [
                libm::sqrtf((1.0 - pan) * 0.5) * depth_level,
                libm::sqrtf((1.0 + pan) * 0.5) * depth_level,
            ];
            // Idle voices (never triggered, or hand mute completed) are
            // configured so they ring sympathetically (spec 4.3.4);
            // unchanged parameters skip the reconfiguration.
            let (parameters, tune_semitones) =
                self.macros.resolve(personality, character, index, tuning);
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
        // Harmonic coupling matrix from current voice pitches
        // (idle voices at the current kit/tuning, ringing voices
        // at their struck personality/tuning, Tune transpose
        // included). Control-rate only: update_routing runs on
        // macro/kit/tuning changes, never per sample.
        let tune_cents = (self.macros.tune - 0.5) * 2400.0;
        let mut frequencies = [0.0; VOICE_COUNT];
        for (index, frequency) in frequencies.iter_mut().enumerate() {
            let idle = self.voices[index].is_idle();
            let personality = if idle {
                self.kit.voices[index]
            } else {
                self.active_personalities[index]
            };
            let tuning = if idle {
                self.tuning
            } else {
                self.active_tunings[index]
            };
            *frequency = tuning.frequency(personality.scale_degree, personality.octave, tune_cents);
        }
        // The matrix depends only on voice pitches: skip it when
        // no pitch moved (the common case for Decay/Body/Material
        // knob travel, which still needs the routing above).
        let pitches_moved = frequencies
            .iter()
            .zip(self.coupling_frequencies.iter())
            .any(|(new, old)| *old <= 0.0 || (new / old - 1.0).abs() >= 0.001);
        if pitches_moved {
            self.coupling_frequencies = frequencies;
            for source in 0..VOICE_COUNT {
                for receiver in 0..VOICE_COUNT {
                    self.sympathy_coupling[source][receiver] = if source == receiver {
                        1.0
                    } else {
                        harmonic_coupling(frequencies[source], frequencies[receiver])
                    };
                }
            }
        }
    }
}

/// Harmonic agreement between two pitches: 1.0 at exact integer
/// ratios (unison, octave, fifth 3:2, ...), falling with cents
/// error from the nearest small-integer ratio to a 0.25 floor.
/// The 80-cent width means scale tones that merely sit near a
/// harmonic still couple audibly, while tritone-like relations
/// mostly do not.
fn harmonic_coupling(frequency_a: f32, frequency_b: f32) -> f32 {
    if frequency_a <= 0.0 || frequency_b <= 0.0 {
        return 0.25;
    }
    let ratio = if frequency_a >= frequency_b {
        frequency_a / frequency_b
    } else {
        frequency_b / frequency_a
    };
    // Score each small-integer ratio by cents error and partial
    // order: a 7:5 coincidence (tritone) is a much weaker
    // physical coupling than 2:1 or 3:2, even at zero error.
    // Target cents/weights are precomputed (unique ratios n/d
    // for n, d in 1..=8, n >= d, best order weight kept) and the
    // ratio's cents are computed once, so a pair costs one logf
    // plus expf only for targets within earshot — the previous
    // form ran 64 logf+expf+sqrtf per pair and, republished at
    // 1 kHz through routing, starved the hardware control task.
    let cents = 1200.0 * libm::logf(ratio) / core::f32::consts::LN_2;
    let mut best_score = 0.0f32;
    for (target_cents, order_weight) in HARMONIC_RATIO_TARGETS {
        let error = (cents - target_cents).abs();
        if error > 240.0 {
            // exp(-(240/80)^2) < 1.3e-4: inaudible contribution.
            continue;
        }
        let x = error / 80.0;
        let score = libm::expf(-x * x) * order_weight;
        if score > best_score {
            best_score = score;
        }
    }
    0.25 + 0.75 * best_score
}

/// (target cents, order weight 1/sqrt(n*d)) for unique small
/// integer ratios, ascending.
const HARMONIC_RATIO_TARGETS: [(f32, f32); 22] = [
    (0.00, 1.000000),
    (231.17, 0.133631),
    (266.87, 0.154303),
    (315.64, 0.182574),
    (386.31, 0.223607),
    (498.04, 0.288675),
    (582.51, 0.169031),
    (701.96, 0.408248),
    (813.69, 0.158114),
    (884.36, 0.258199),
    (968.83, 0.188982),
    (1200.00, core::f32::consts::FRAC_1_SQRT_2),
    (1466.87, 0.218218),
    (1586.31, 0.316228),
    (1698.04, 0.204124),
    (1901.96, 0.577350),
    (2168.83, 0.267261),
    (2400.00, 0.500000),
    (2786.31, 0.447214),
    (3101.96, 0.408248),
    (3368.83, 0.377964),
    (3600.00, 0.353553),
];

struct SympathyBus {
    modes: [ModalMode; BUS_TONIC_RATIOS.len()],
}

impl SympathyBus {
    fn new(sample_rate: f32) -> Self {
        let mut bus = Self {
            modes: [ModalMode::new(); BUS_TONIC_RATIOS.len()],
        };
        bus.set_tonic(Tuning::default().tonic_hz, sample_rate);
        bus
    }

    fn set_tonic(&mut self, tonic_hz: f32, sample_rate: f32) {
        for (mode, ratio) in self.modes.iter_mut().zip(BUS_TONIC_RATIOS.iter()) {
            // Peak-normalized: resonance gain 1.0 per mode. The previous
            // (1-r)^2 scaling made the bus ~33 dB down at 110 Hz, so
            // sympathy was inaudible at any macro setting. Coefficient
            // changes slew per sample, so retuning the bus mid-ring
            // glides instead of clicking.
            mode.configure_peak_normalized(tonic_hz * ratio, BUS_DECAY_SECONDS, sample_rate, 1.0);
        }
    }

    fn tick(&mut self, input: f32) -> f32 {
        self.modes
            .iter_mut()
            .zip(BUS_WEIGHTS.iter())
            .map(|(mode, weight)| mode.tick(input) * weight)
            .sum()
    }

    fn state_peak(&self) -> f32 {
        self.modes
            .iter()
            .map(|mode| mode.state_peak())
            .fold(0.0, f32::max)
    }

    fn reset(&mut self) {
        for mode in self.modes.iter_mut() {
            mode.reset();
        }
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
            value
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
                                    interaction: 0.0,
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
        // Phase 7: Tune is the tonic transpose. Voice 0 is degree 0 /
        // octave 0, so at the default 55 Hz tonic the pitch is
        // 27.5 / 55 / 110 Hz across the macro range, carried in
        // pitch_hz (the percussion transpose input stays 0).
        let personality = METAL_KIT.voices[0];
        let (low_parameters, low_tune) = MacroValues {
            tune: 0.0,
            ..MacroValues::default()
        }
        .resolve(personality, METAL_KIT.character, 0, Tuning::default());
        let (mid_parameters, _) =
            MacroValues::default().resolve(personality, METAL_KIT.character, 0, Tuning::default());
        let (high_parameters, high_tune) = MacroValues {
            tune: 1.0,
            ..MacroValues::default()
        }
        .resolve(personality, METAL_KIT.character, 0, Tuning::default());

        assert_eq!(low_parameters.size, personality.base_size);
        assert_eq!(high_parameters.size, personality.base_size);
        assert_eq!(low_tune, 0.0);
        assert_eq!(high_tune, 0.0);
        // Per-voice pitch individuality (a few cents) rides on
        // top of the transpose; the octave ratios stay exact.
        assert!((mid_parameters.pitch_hz / 55.0 - 1.0).abs() < 0.01);
        assert!((mid_parameters.pitch_hz / low_parameters.pitch_hz - 2.0).abs() < 0.01);
        assert!((high_parameters.pitch_hz / mid_parameters.pitch_hz - 2.0).abs() < 0.01);
    }

    #[test]
    fn tuning_degree_cents_wrap_by_scale_length_and_keep_register() {
        // Slendro approximation (spec 6.6.2): 250/250/250/250/200.
        let slendro = Tuning::new(55.0, &[0, 250, 500, 750, 1000]).unwrap();
        assert_eq!(slendro.degree_cents(0, 0), 0.0);
        assert_eq!(slendro.degree_cents(1, 2), 2650.0);
        // Degree wraps by scale length; octave register is separate,
        // so degree 5 in a 5-note scale is the tonic pitch class.
        assert_eq!(slendro.degree_cents(5, 0), 0.0);
        assert_eq!(slendro.degree_cents(-1, 1), 2200.0);
        // Metal voice pitches in its home tuning.
        let expected = [55.0, 110.0, 253.9, 253.9, 440.0, 678.6];
        for (voice, want) in METAL_KIT.voices.iter().zip(expected) {
            let got = slendro.frequency(voice.scale_degree, voice.octave, 0.0);
            assert!((got - want).abs() < 0.5, "got {got}, want {want}");
        }
        // Same personalities in a 7-note scale keep their registers
        // (no collapse toward the tonic as degree-span semantics
        // would cause in a 24-note scale).
        let quarter = Tuning::new(
            55.0,
            &[
                0, 50, 100, 150, 200, 250, 300, 350, 400, 450, 500, 550, 600, 650, 700, 750, 800,
                850, 900, 950, 1000, 1050, 1100, 1150,
            ],
        )
        .unwrap();
        let shimmer = METAL_KIT.voices[5];
        let hz = quarter.frequency(shimmer.scale_degree, shimmer.octave, 0.0);
        assert!(hz > 400.0, "shimmer collapsed to {hz} Hz"); // 479.8 Hz: octave 3 + 150 cents
                                                             // Invalid tunings are rejected.
        assert!(Tuning::new(55.0, &[]).is_none());
        assert!(Tuning::new(55.0, &[100]).is_none());
        assert!(Tuning::new(55.0, &[0, 0]).is_none());
        assert!(Tuning::new(55.0, &[0, 1200]).is_none());
        assert!(Tuning::new(f32::NAN, &[0]).is_none());
    }

    #[test]
    fn kit_switch_rings_out_and_does_not_click() {
        // Spec 4.4.5: the previous kit's resonance is not cut. A
        // ringing voice keeps its struck personality/tuning across
        // set_kit/set_tuning; the next strike uses the new ones.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(7);
        engine
            .trigger_voice_with_velocity(0, 255, 2.0, &mut random)
            .unwrap();
        let mut alternate = METAL_KIT;
        alternate.name = "Alternate";
        alternate.voices[0].base_size = 0.1;
        alternate.voices[0].octave = 3;
        let mut previous = 0.0f32;
        let mut max_delta = 0.0f32;
        for index in 0..48_000 {
            if index == 4_800 {
                engine.set_kit(&alternate).unwrap();
                engine
                    .set_tuning(Tuning::new(55.0, &[0, 200, 300, 700, 800]).unwrap())
                    .unwrap();
            }
            let (left, _) = engine.next_sample();
            if index > 0 {
                max_delta = max_delta.max((left - previous).abs());
            }
            previous = left;
        }
        // The switch happens mid-ring; coefficient slewing keeps the
        // sample-to-sample delta at ordinary ring levels.
        assert!(max_delta < 0.05, "kit switch clicked: delta={max_delta}");
        // Ringing voice kept its struck personality; idle voices
        // adopted the new kit.
        assert_eq!(engine.active_personalities[0].octave, 0);
        // Next strike captures the new personality/tuning.
        engine
            .trigger_voice_with_velocity(0, 255, 2.0, &mut random)
            .unwrap();
        assert_eq!(engine.active_personalities[0].octave, 3);
        assert_eq!(engine.tuning().len, 5);
        assert_eq!(
            engine.set_tuning(Tuning {
                tonic_hz: f32::NAN,
                cents: [0; 24],
                len: 1,
            }),
            Err(Error::InvalidTuning)
        );
    }

    #[test]
    fn external_gate_rejects_unpatched_and_sustained_levels() {
        // Unpatched (probe detected): never opens, any level.
        let mut gate = ExternalExcitationGate::new();
        for _ in 0..200 {
            assert!(!gate.update_block(false, 0.9));
        }
        // Patched but sustained steady level (probe square / DC
        // misdetection): transient window closes it again.
        let mut gate = ExternalExcitationGate::new();
        let mut opened = false;
        for _ in 0..400 {
            opened = gate.update_block(true, 0.5);
        }
        assert!(!opened, "sustained level must not keep gate open");
        // Patched with percussive transients: opens on hits.
        let mut gate = ExternalExcitationGate::new();
        for _ in 0..100 {
            gate.update_block(true, 0.0);
        }
        assert!(gate.update_block(true, 0.8));
        // DC is blocked and gain is reduced.
        let mut gate = ExternalExcitationGate::new();
        let mut out = 0.0;
        for _ in 0..20_000 {
            out = gate.process_sample(0.8);
        }
        assert!(out.abs() < 0.01);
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
                interaction: 0.0,
                ..MacroValues::default()
            }),
            Err(Error::InvalidMacros)
        );
        assert_eq!(
            engine.set_macros(MacroValues {
                ombak: 1.01,
                interaction: 0.0,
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
                    interaction: 0.0,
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
        // Round 11 gain-up (+3 dB): bounds scale x1.41 with MIX_GAIN.
        assert!((0.042..=0.25).contains(&solo_peak), "solo peak={solo_peak}");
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
                    interaction: 0.0,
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
            assert!(peak < 0.78, "tune={tune}, worst-case peak={peak}");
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
            // 0.002 allows the intentional gate-off thunks (item 3)
            // of six voices expiring in the window; a sustaining
            // loop measured ~0.6.
            assert!(tail_rms < 0.002, "tune={tune}, tail RMS={tail_rms}");
        }
    }

    #[test]
    fn low_register_voice_is_trimmed_and_clean_at_demo_settings() {
        // Low-band clipping report (2026-12-18): no actual clipping
        // (solo 55 Hz peak was 0.042, soft limiter inactive), but
        // 97% of the hit energy sat in the 40-70 Hz fundamental band
        // and <120 Hz carried 61% of the groove demo's energy, which
        // reads as boom/clipping after normalization. The low
        // register trim + body scaling must keep the colotomic voice
        // present but bounded: peak and RMS well under the previous
        // 0.042 / 0.0057, still clearly audible.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, &METAL_KIT).unwrap();
        engine.set_width(0.65).unwrap();
        engine
            .set_macros(MacroValues {
                tune: 0.5,
                material: 0.55,
                strike: 0.55,
                sympathy_body: 0.65,
                decay: 0.65,
                ombak: 0.25,
                interaction: 0.0,
            })
            .unwrap();
        let mut random = TestRandom::new(0x1234);
        engine
            .trigger_voice_with_velocity(0, 255, 2.0, &mut random)
            .unwrap();
        let mut peak = 0.0f32;
        let mut energy = 0.0f32;
        for _ in 0..95_586 {
            let (left, _) = engine.next_sample();
            assert!(left.is_finite());
            peak = peak.max(left.abs());
            energy += left * left;
        }
        let rms = libm::sqrtf(energy / 95_586.0);
        // Sound-variation batch: Metal's longer decay and
        // stronger sympathy raise the solo peak to ~0.034
        // (bound was 0.032); still well under the pre-trim
        // 0.042 with the soft limiter inactive. RMS rises to
        // ~0.0046 with the longer ring (bound was 0.0042, now
        // 0.0050); the low-band share is measured in the tour
        // render and stays in the controlled range.
        // Round 8 level restore (+3.4 dB mix): bounds scale
        // with MIX_GAIN; the low voice stays bounded and
        // audible, limiter inactive at solo level.
        // Round 10 gain-up (+3.5 dB): bounds scale x1.5.
        assert!(peak < 0.038, "low voice peak={peak}");
        assert!(peak > 0.013, "low voice lost weight, peak={peak}");
        assert!(rms < 0.0052, "low voice RMS={rms}");
        assert!(rms > 0.0013, "low voice too thin, RMS={rms}");
    }

    /// Shared kit measurement (Phases 9-12): solo peaks at vel 255
    /// in the kit's home tuning, worst-case retrigger peak and tail,
    /// faintest sympathy activity against the struck voice, and
    /// bounded sustained external excitation. Asserts the batch 4 /
    /// 6.5 / sound-batch bars; returns the numbers for the record.
    fn measure_kit(
        kit: &KitDefinition,
        tuning: Tuning,
        external_frequencies: [f32; 3],
    ) -> ([f32; VOICE_COUNT], f32, f32, f32) {
        let roles: [Role; VOICE_COUNT] = kit.voices.map(|voice| voice.role);
        assert_eq!(
            roles,
            [
                Role::Colotomic,
                Role::Foundation,
                Role::KotekanUpper,
                Role::KotekanLower,
                Role::Key,
                Role::Shimmer,
            ],
            "{} role skeleton",
            kit.name
        );
        let mut solo_peaks = [0.0f32; VOICE_COUNT];
        for voice in 0..VOICE_COUNT {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, kit).unwrap();
            engine.set_tuning(tuning).unwrap();
            let mut random = TestRandom::new(7);
            engine
                .trigger_voice_with_velocity(voice, 255, 2.0, &mut random)
                .unwrap();
            for _ in 0..48_000 {
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                solo_peaks[voice] = solo_peaks[voice].max(left.abs()).max(right.abs());
            }
        }
        for (voice, peak) in solo_peaks.iter().enumerate() {
            assert!(
                (0.013..=0.34).contains(peak), // round 11 +3 dB
                "{} voice {voice} solo peak={peak}",
                kit.name
            );
        }

        // Worst case: max macros, width 1, all voices retriggered
        // every 50 ms, Tune at both ends; tail must decay.
        let mut worst_peak = 0.0f32;
        for tune in [0.0, 1.0] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, kit).unwrap();
            engine.set_tuning(tuning).unwrap();
            engine
                .set_macros(MacroValues {
                    tune,
                    material: 1.0,
                    strike: 1.0,
                    sympathy_body: 1.0,
                    decay: 1.0,
                    ombak: 1.0,
                    interaction: 0.0,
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
            assert!(peak < 0.78, "{} tune={tune} worst peak={peak}", kit.name);
            worst_peak = worst_peak.max(peak);
            for _ in 0..48_000 {
                engine.next_sample();
            }
            let mut tail_energy = 0.0f32;
            for _ in 0..48_000 {
                let (left, _) = engine.next_sample();
                tail_energy += left * left;
            }
            let tail_rms = libm::sqrtf(tail_energy / 48_000.0);
            assert!(
                tail_rms < 0.002,
                "{} tune={tune} tail RMS={tail_rms}",
                kit.name
            );
        }

        // Sympathy: strike the low, the rest ring faintly (spec 4.3.4).
        let mut sympathy_memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut sympathy_memory, kit).unwrap();
        engine.set_tuning(tuning).unwrap();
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
        assert!(
            peak_activity[0] > 0.01,
            "{} struck activity={peak_activity:?}",
            kit.name
        );
        let mut faintest = f32::MAX;
        for (voice, activity) in peak_activity.iter().enumerate().skip(1) {
            // Harmonic gating (item 1): the faintest receiver is
            // the most inharmonic one and rings weaker by design.
            assert!(
                *activity > 0.00002,
                "{} voice {voice} did not ring sympathetically: {peak_activity:?}",
                kit.name
            );
            assert!(
                *activity < peak_activity[0] * 0.25,
                "{} voice {voice} sympathy too loud: {peak_activity:?}",
                kit.name
            );
            faintest = faintest.min(*activity);
        }

        // External excitation stays bounded (batch 6.5 budget limiter).
        for frequency in external_frequencies {
            let mut external_memory = memory();
            let mut engine = KitEngine::<6>::new(95_586.0, &mut external_memory, kit).unwrap();
            engine.set_tuning(tuning).unwrap();
            let mut peak = 0.0f32;
            for index in 0..95_586 {
                let input =
                    libm::sinf(2.0 * core::f32::consts::PI * frequency * index as f32 / 95_586.0);
                engine.inject_external_excitation(input);
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(
                peak < 0.9,
                "{} external {frequency} Hz peak={peak}",
                kit.name
            );
        }
        (solo_peaks, worst_peak, faintest, peak_activity[0])
    }

    fn assert_kit_pitches(kit: &KitDefinition, tuning: Tuning, expected_hz: [f32; VOICE_COUNT]) {
        for (voice, want) in kit.voices.iter().zip(expected_hz) {
            let got = tuning.frequency(voice.scale_degree, voice.octave, 0.0);
            assert!(
                (got - want).abs() < 0.5,
                "{} pitch got {got}, want {want}",
                kit.name
            );
        }
    }

    #[test]
    fn wood_blip_kit_levels_pitches_and_sympathy() {
        // Phase 9 (Western slice): Wood & Blip in its home tuning
        // (Ionian). Measured 2026-12-18: solo peaks at vel 255 are
        // -32/-26/-28/-23/-24/-25 dBFS (voices 1-6), worst case
        // (max macros, 50 ms retrigger) -12 dBFS, faintest
        // sympathy activity ~1e-4 against 0.034 struck.
        let ionian = Tuning::new(55.0, &[0, 200, 400, 500, 700, 900, 1100]).unwrap();
        assert_kit_pitches(
            &WOOD_BLIP_KIT,
            ionian,
            [55.0, 164.8, 277.2, 329.6, 440.0, 554.4],
        );
        measure_kit(&WOOD_BLIP_KIT, ionian, [55.0, 164.8, 440.0]);
    }

    #[test]
    fn taiko_kane_kit_levels_pitches_and_sympathy() {
        // Phase 10 (Japanese slice): Taiko & Kane in its home
        // tuning (Hirajoshi, cents 0/200/300/700/800).
        let hirajoshi = Tuning::new(55.0, &[0, 200, 300, 700, 800]).unwrap();
        assert_kit_pitches(
            &TAIKO_KANE_KIT,
            hirajoshi,
            [55.0, 164.8, 246.9, 261.6, 349.2, 440.0],
        );
        // Measured 2026-12-18: solo peaks -23/-22/-25/-25/-23/-21
        // dBFS, worst case -8.5 dBFS, faintest sympathy ~7e-4
        // against 0.073 struck.
        measure_kit(&TAIKO_KANE_KIT, hirajoshi, [55.0, 164.8, 349.2]);
    }

    #[test]
    fn skin_kit_levels_pitches_and_sympathy() {
        // Phase 11 (Arab slice): Skin in its home tuning (Hijaz,
        // cents 0/100/400/500/700/800/1000).
        let hijaz = Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1000]).unwrap();
        assert_kit_pitches(&SKIN_KIT, hijaz, [55.0, 164.8, 277.2, 293.7, 349.2, 466.2]);
        // Measured 2026-12-18: solo peaks -23/-24/-24/-24/-22/-22
        // dBFS, worst case -9.5 dBFS, faintest sympathy ~4.5e-4
        // against 0.071 struck.
        measure_kit(&SKIN_KIT, hijaz, [55.0, 164.8, 349.2]);
    }

    #[test]
    fn tabla_kit_levels_pitches_and_sympathy() {
        // Phase 12 (Indian slice): Tabla in its home tuning
        // (Mayamalavagowla, cents 0/100/400/500/700/800/1100).
        let maya = Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1100]).unwrap();
        assert_kit_pitches(&TABLA_KIT, maya, [55.0, 164.8, 277.2, 293.7, 349.2, 830.6]);
        // Measured 2026-12-18: solo peaks -23/-25/-26/-23/-21/-22
        // dBFS, worst case -9.6 dBFS, faintest sympathy ~5.4e-4
        // against 0.074 struck.
        measure_kit(&TABLA_KIT, maya, [55.0, 164.8, 349.2]);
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
            // Threshold lowered in batch 9: voice 0 now sits on the
            // 55 Hz tonic (was 68.7 Hz size-derived), so less of its
            // energy lands on the 110 Hz bus mode and the faintest
            // voice measures ~0.00019. Still >40 dB over silence and
            // far under the struck voice.
            assert!(
                *activity > 0.00005,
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
            (0.22..=0.40).contains(&ghost_ratio),
            "ghost/accent RMS ratio={ghost_ratio}"
        );
        assert!(
            rms(&quiet) / rms(&full) < 0.1,
            "velocity 32 RMS ratio={}",
            rms(&quiet) / rms(&full)
        );
        // Velocity also changes timbre by design (items 3+6:
        // mechanical noise scales with sqrt(amplitude), modal
        // brightness with the per-kit curve), so the waveform is
        // no longer a scalar multiple; the RMS ratio must still
        // track the amplitude curve.
        let half = render_velocity(128);
        let expected = (128.0f32 / 255.0) * libm::sqrtf(128.0 / 255.0);
        let half_ratio = rms(&half) / rms(&full);
        assert!(
            (expected * 0.6..=expected * 1.7).contains(&half_ratio),
            "half/full RMS ratio={half_ratio}, expected ~{expected}"
        );
    }

    #[test]
    fn harmonic_coupling_orders_ratios() {
        // Item 1: unison > octave > fifth > tritone > arbitrary.
        let unison = harmonic_coupling(110.0, 110.0);
        let octave = harmonic_coupling(55.0, 110.0);
        let fifth = harmonic_coupling(110.0, 165.0);
        let tritone = harmonic_coupling(110.0, 110.0 * 1.41421);
        let arbitrary = harmonic_coupling(110.0, 173.0);
        assert!(unison > 0.99, "unison {unison}");
        assert!(octave > fifth, "octave {octave} fifth {fifth}");
        assert!(fifth > tritone, "fifth {fifth} tritone {tritone}");
        assert!(
            tritone >= arbitrary,
            "tritone {tritone} arbitrary {arbitrary}"
        );
        assert!(arbitrary >= 0.25, "floor {arbitrary}");
    }

    #[test]
    fn harmonic_receivers_ring_stronger_than_inharmonic() {
        // Item 1 measurement: Metal/slendro, strike voice 0
        // (55 Hz); voice 1 sits an octave up, voice 5 far
        // inharmonic. The octave receiver must ring much
        // stronger.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine
            .set_macros(MacroValues {
                sympathy_body: 1.0,
                decay: 0.8,
                ..MacroValues::default()
            })
            .unwrap();
        let mut random = TestRandom::new(42);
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
        assert!(
            peak_activity[1] > peak_activity[5] * 4.0,
            "octave receiver {} vs inharmonic {}",
            peak_activity[1],
            peak_activity[5]
        );
    }

    #[test]
    fn velocity_brightness_changes_high_mode_lifetime() {
        // Item 6: hard hits keep high modes alive longer. Measure
        // the late/early RMS ratio of the difference (high-pass)
        // signal at ghost vs accent velocity, per kit table.
        for kit in [&METAL_KIT, &TABLA_KIT] {
            let ratio = |velocity: u8| {
                let mut memory = memory();
                let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, kit).unwrap();
                engine
                    .set_macros(MacroValues {
                        sympathy_body: 0.0,
                        decay: 0.8,
                        ..MacroValues::default()
                    })
                    .unwrap();
                let mut random = TestRandom::new(7);
                engine
                    .trigger_voice_with_velocity(4, velocity, 2.0, &mut random)
                    .unwrap();
                let mut samples = std::vec![0.0f32; 24_000];
                for sample in samples.iter_mut() {
                    *sample = engine.next_sample().0;
                }
                let high_rms = |window: &[f32]| {
                    libm::sqrtf(
                        window
                            .windows(2)
                            .map(|pair| (pair[1] - pair[0]).powi(2))
                            .sum::<f32>()
                            / window.len() as f32,
                    )
                };
                high_rms(&samples[12_000..24_000]) / high_rms(&samples[0..2_400]).max(1e-9)
            };
            let ghost = ratio(40);
            let accent = ratio(255);
            assert!(
                accent > ghost,
                "{} high-mode lifetime ghost {ghost} accent {accent}",
                kit.name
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
        // sustained level is not required; above -46 dBFS is, after
        // the round-6 -6 dB mix reduction).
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
        assert!(peak > 0.002, "burst excitation inaudible: peak={peak}");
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

    #[test]
    fn kit_switch_at_tune_center_does_not_diverge() {
        // Regression (demo render, 2026-12-18): Metal voice 0 struck,
        // kit switched to Wood & Blip + Ionian at Tune center (55 Hz
        // tonic), voice 0 retriggered, voice 2 struck every step.
        // Output went NaN ~1.9 s after the switch: the low voice's
        // modal coefficient slew stalled in f32 quantization above
        // 1 + radius^2, putting a pole outside the unit circle.
        let sample_rate = 95_586.0;
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(sample_rate, &mut memory, &METAL_KIT).unwrap();
        let macros = MacroValues {
            tune: 0.5,
            material: 0.55,
            strike: 0.55,
            sympathy_body: 0.65,
            decay: 0.65,
            ombak: 0.25,
            interaction: 0.0,
        };
        let slendro = Tuning::new(55.0, &[0, 240, 480, 720, 960]).unwrap();
        let ionian = Tuning::new(55.0, &[0, 200, 400, 500, 700, 900, 1100]).unwrap();
        engine.set_macros(macros).unwrap();
        engine.set_tuning(slendro).unwrap();
        engine.set_width(0.6).unwrap();
        let mut random = TestRandom::new(0x1234_5678);
        let mut peak = 0.0f32;
        for sample in 0..(sample_rate as u64 * 4) {
            let wood = sample >= 95_586;
            if sample % 96 == 0 {
                engine
                    .set_kit(if wood { &WOOD_BLIP_KIT } else { &METAL_KIT })
                    .unwrap();
                engine
                    .set_tuning(if wood { ionian } else { slendro })
                    .unwrap();
                engine.set_macros(macros).unwrap();
                engine.set_width(0.6).unwrap();
            }
            if sample == 1_000 || sample == 95_586 {
                engine
                    .trigger_voice_with_velocity(0, 255, 1.0, &mut random)
                    .unwrap();
            }
            if wood && sample % 11_948 == 0 {
                engine
                    .trigger_voice_with_velocity(2, 176, 0.25, &mut random)
                    .unwrap();
            }
            let (left, right) = engine.next_sample();
            assert!(
                left.is_finite() && right.is_finite(),
                "non-finite output at sample {sample}"
            );
            peak = peak.max(left.abs()).max(right.abs());
        }
        assert!(peak < 0.71, "peak={peak}");
    }

    #[test]
    fn repeated_kit_switches_across_tune_range_stay_finite() {
        // Switch Metal <-> Wood & Blip every second while retriggering
        // every voice on each step, across the full Tune range. The
        // coefficient-slew stall behind the NaN bug is worst at low
        // pitch / long decay, so Tune center and below matter most.
        let sample_rate = 95_586.0;
        let slendro = Tuning::new(55.0, &[0, 240, 480, 720, 960]).unwrap();
        let ionian = Tuning::new(55.0, &[0, 200, 400, 500, 700, 900, 1100]).unwrap();
        for tune in [0.0, 0.25, 0.5, 0.75, 1.0] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(sample_rate, &mut memory, &METAL_KIT).unwrap();
            let macros = MacroValues {
                tune,
                material: 0.55,
                strike: 0.55,
                sympathy_body: 0.65,
                decay: 0.65,
                ombak: 0.25,
                interaction: 0.0,
            };
            engine.set_macros(macros).unwrap();
            engine.set_tuning(slendro).unwrap();
            engine.set_width(0.6).unwrap();
            let mut random = TestRandom::new(0x5EED + tune.to_bits() as u64);
            let mut peak = 0.0f32;
            for sample in 0..(sample_rate as u64 * 6) {
                let wood = (sample / 95_586) % 2 == 1;
                if sample % 96 == 0 {
                    engine
                        .set_kit(if wood { &WOOD_BLIP_KIT } else { &METAL_KIT })
                        .unwrap();
                    engine
                        .set_tuning(if wood { ionian } else { slendro })
                        .unwrap();
                    engine.set_macros(macros).unwrap();
                }
                if sample % 11_948 == 0 {
                    for voice in 0..VOICE_COUNT {
                        engine
                            .trigger_voice_with_velocity(voice, 255, 0.25, &mut random)
                            .unwrap();
                    }
                }
                let (left, right) = engine.next_sample();
                assert!(
                    left.is_finite() && right.is_finite(),
                    "tune={tune}: non-finite output at sample {sample}"
                );
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(peak < 0.71, "tune={tune}, peak={peak}");
        }
    }

    #[test]
    fn cycling_all_five_kits_stays_finite() {
        // Phases 9-12: every culture kit switch (with its home
        // tuning) while all voices retrigger each step, at Tune
        // center and both extremes. Guards the coefficient-slew
        // NaN class across every kit pair in the cycle.
        let sample_rate = 95_586.0;
        let kits: [(&KitDefinition, Tuning); 5] = [
            (
                &METAL_KIT,
                Tuning::new(55.0, &[0, 240, 480, 720, 960]).unwrap(),
            ),
            (
                &WOOD_BLIP_KIT,
                Tuning::new(55.0, &[0, 200, 400, 500, 700, 900, 1100]).unwrap(),
            ),
            (
                &TAIKO_KANE_KIT,
                Tuning::new(55.0, &[0, 200, 300, 700, 800]).unwrap(),
            ),
            (
                &SKIN_KIT,
                Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1000]).unwrap(),
            ),
            (
                &TABLA_KIT,
                Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1100]).unwrap(),
            ),
        ];
        for tune in [0.0, 0.5, 1.0] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(sample_rate, &mut memory, &METAL_KIT).unwrap();
            let macros = MacroValues {
                tune,
                material: 0.55,
                strike: 0.55,
                sympathy_body: 0.65,
                decay: 0.65,
                ombak: 0.25,
                interaction: 0.0,
            };
            engine.set_macros(macros).unwrap();
            engine.set_width(0.6).unwrap();
            let mut random = TestRandom::new(0xC0FFEE + tune.to_bits() as u64);
            let mut peak = 0.0f32;
            // Two full cycles through all five kits, 1 s each.
            for sample in 0..(sample_rate as u64 * 10) {
                let (kit, tuning) = kits[(sample / 95_586) as usize % kits.len()];
                if sample % 96 == 0 {
                    engine.set_kit(kit).unwrap();
                    engine.set_tuning(tuning).unwrap();
                    engine.set_macros(macros).unwrap();
                }
                if sample % 11_948 == 0 {
                    for voice in 0..VOICE_COUNT {
                        engine
                            .trigger_voice_with_velocity(voice, 255, 0.25, &mut random)
                            .unwrap();
                    }
                }
                let (left, right) = engine.next_sample();
                assert!(
                    left.is_finite() && right.is_finite(),
                    "tune={tune}: non-finite output at sample {sample}"
                );
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(peak < 0.71, "tune={tune}, peak={peak}");
        }
    }

    #[test]
    fn kit_character_ordering_cannot_silently_regress() {
        // Sound-variation batch: kits differ in physical
        // character, not only table values. These orderings are
        // the design; a future table edit that collapses them
        // fails here instead of silently homogenizing the kits.
        let (metal, wood, taiko, skin, tabla) = (
            METAL_KIT.character,
            WOOD_BLIP_KIT.character,
            TAIKO_KANE_KIT.character,
            SKIN_KIT.character,
            TABLA_KIT.character,
        );
        // Inharmonicity: Metal clangorous, Tabla near-harmonic.
        assert!(metal.stretch > wood.stretch && wood.stretch > tabla.stretch);
        assert!(tabla.harmonic > skin.harmonic && skin.harmonic > metal.harmonic);
        // Decay: Metal rings longest, Wood driest, at both the
        // absolute scale and the Decay macro range ends.
        assert!(metal.decay > tabla.decay && tabla.decay > wood.decay);
        assert!(metal.decay_range[0] > wood.decay_range[0]);
        assert!(metal.decay_range[1] > taiko.decay_range[1]);
        assert!(taiko.decay_range[1] > wood.decay_range[1]);
        // Sympathy: Metal most, Taiko/Wood restrained.
        assert!(metal.sympathy > tabla.sympathy && tabla.sympathy > taiko.sympathy);
        // Contact noise and jitter: Wood/Skin hand-played, Metal precise.
        assert!(wood.noise > skin.noise && skin.noise > metal.noise);
        assert!(skin.jitter > tabla.jitter && tabla.jitter > metal.jitter);
        // Membrane tension/glide: Skin and Tabla bend most.
        assert!(skin.tension > taiko.tension && taiko.tension > metal.tension);
        assert!(tabla.glide > skin.glide && skin.glide > metal.glide);
        assert!(skin.velocity_glide > tabla.velocity_glide);
        // Body weight: Taiko/Skin heavy, Wood little.
        assert!(taiko.body > skin.body && skin.body > wood.body);
        assert!(taiko.body_decay > skin.body_decay && skin.body_decay > wood.body_decay);
        // Fixed filter fingerprint: Metal/Tabla open, Taiko dark.
        assert!(metal.filter_cutoff_hz > tabla.filter_cutoff_hz);
        assert!(tabla.filter_cutoff_hz > wood.filter_cutoff_hz);
        assert!(wood.filter_cutoff_hz > taiko.filter_cutoff_hz);
        // Peakiness: resonant fixed filters, Skin/Wood most
        // vocal, Metal smoothest; per-voice spread widest in
        // the hand-played kits.
        assert!(skin.filter_q > wood.filter_q && wood.filter_q > tabla.filter_q);
        assert!(tabla.filter_q > taiko.filter_q && taiko.filter_q > metal.filter_q);
        assert!(skin.voice_spread > wood.voice_spread);
        assert!(wood.voice_spread > tabla.voice_spread);
        assert!(tabla.voice_spread > taiko.voice_spread);
        assert!(taiko.voice_spread > metal.voice_spread);
        // Macro travel: Metal material moves widest, Skin narrowest.
        assert!(metal.material_range > taiko.material_range);
        assert!(taiko.material_range > skin.material_range);
        // Resolved bayan glide beats Skin low beats Metal low.
        let glide = |kit: &KitDefinition| {
            MacroValues::default()
                .resolve(kit.voices[0], kit.character, 0, Tuning::default())
                .0
                .glide
        };
        assert!(glide(&TABLA_KIT) > glide(&SKIN_KIT));
        assert!(glide(&SKIN_KIT) > glide(&METAL_KIT));
    }

    #[test]
    fn kit_character_separates_decay_and_brightness_at_identical_macros() {
        // Measured separation (sound-variation batch): at the
        // demo macros, voice 0 decay-to--60dB spans Wood ~0.3 s
        // to Metal ~1.2 s, and the high-frequency energy share
        // of a voice-2 hit orders Taiko darkest, Tabla brightest.
        let macros = MacroValues {
            tune: 0.5,
            material: 0.55,
            strike: 0.55,
            sympathy_body: 0.65,
            decay: 0.65,
            ombak: 0.25,
            interaction: 0.0,
        };
        let kits: [(&KitDefinition, Tuning); 5] = [
            (
                &METAL_KIT,
                Tuning::new(55.0, &[0, 240, 480, 720, 960]).unwrap(),
            ),
            (
                &WOOD_BLIP_KIT,
                Tuning::new(55.0, &[0, 200, 400, 500, 700, 900, 1100]).unwrap(),
            ),
            (
                &TAIKO_KANE_KIT,
                Tuning::new(55.0, &[0, 200, 300, 700, 800]).unwrap(),
            ),
            (
                &SKIN_KIT,
                Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1000]).unwrap(),
            ),
            (
                &TABLA_KIT,
                Tuning::new(55.0, &[0, 100, 400, 500, 700, 800, 1100]).unwrap(),
            ),
        ];
        let mut decays = [0.0f32; 5];
        let mut hf_share = [0.0f32; 5];
        for (index, (kit, tuning)) in kits.iter().enumerate() {
            for voice in [0_usize, 2] {
                let mut memory = memory();
                let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, kit).unwrap();
                engine.set_tuning(*tuning).unwrap();
                engine.set_macros(macros).unwrap();
                let mut random = TestRandom::new(7);
                engine
                    .trigger_voice_with_velocity(voice, 255, 4.0, &mut random)
                    .unwrap();
                let mut samples = std::vec![0.0f32; 96_000];
                for sample in samples.iter_mut() {
                    let (left, right) = engine.next_sample();
                    *sample = (left + right) * 0.5;
                }
                if voice == 0 {
                    decays[index] = analyze(&samples, 48_000.0)
                        .decay_to_60db_seconds
                        .unwrap_or(2.0);
                } else {
                    // Brightness proxy: first-difference energy
                    // share over the first 0.34 s.
                    let window = &samples[..16_384];
                    let total: f32 = window.iter().map(|s| s * s).sum();
                    let diff: f32 = window
                        .windows(2)
                        .map(|pair| (pair[1] - pair[0]).powi(2))
                        .sum();
                    hf_share[index] = diff / total.max(1e-12);
                }
            }
        }
        // Metal > Taiko > Tabla > Skin > Wood ring time.
        assert!(decays[0] > decays[2], "decays={decays:?}");
        assert!(decays[2] > decays[4], "decays={decays:?}");
        assert!(decays[4] > decays[3], "decays={decays:?}");
        assert!(decays[3] > decays[1] * 1.5, "decays={decays:?}");
        // Round 9 voicing: Tabla/Skin brightest (membrane attack
        // air restored), Wood/Taiko/Metal form the dark cluster
        // with Metal's long inharmonic tail instead of HF share.
        assert!(hf_share[4] > hf_share[3], "hf={hf_share:?}");
        assert!(hf_share[3] > hf_share[1], "hf={hf_share:?}");
        assert!(hf_share[1] > hf_share[0], "hf={hf_share:?}");
    }

    #[test]
    fn voices_are_individuals_and_width_max_is_extreme() {
        // Character-peakiness batch: the kotekan pair resolves
        // to audibly different instruments (filter, shell,
        // stretch, decay, position), and the width knob's top
        // third drives pans to the edges while width 0.65 keeps
        // personality pans and mono mid is untouched.
        let macros = MacroValues::default();
        let upper = macros
            .resolve(
                METAL_KIT.voices[2],
                METAL_KIT.character,
                2,
                Tuning::default(),
            )
            .0;
        let lower = macros
            .resolve(
                METAL_KIT.voices[3],
                METAL_KIT.character,
                3,
                Tuning::default(),
            )
            .0;
        assert!(upper.filter_cutoff_hz > lower.filter_cutoff_hz * 1.4);
        assert!(upper.body_base_hz > lower.body_base_hz * 1.4);
        assert!(upper.stretch > lower.stretch);
        assert!(upper.decay_scale > lower.decay_scale * 1.3);
        assert!(upper.strike_position > lower.strike_position + 0.2);
        assert!((upper.pitch_hz / lower.pitch_hz - 1.0).abs() > 0.005);

        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        engine.set_width(0.65).unwrap();
        engine.next_sample();
        let typical = engine.pan_gains;
        engine.set_width(1.0).unwrap();
        engine.next_sample();
        let extreme = engine.pan_gains;
        // Pair hard-panned at max width, moderate at 0.65.
        assert!(extreme[2][1] < 0.05 && extreme[3][0] < 0.05);
        assert!(typical[2][1] > 0.3 && typical[3][0] > 0.3);
        assert!(width_side_gain(1.0) > width_side_gain(0.65) * 3.0);
        assert_eq!(width_pan_scale(0.65), 1.0);
        // Mono compatibility: hard-panned voice still in mid.
        assert!((extreme[2][0] + extreme[2][1]) > 0.8);
    }

    #[test]
    fn unchanged_kit_and_macros_skip_routing() {
        // Hardware boot failure 2026-12-18: the control task
        // republishes kit/tuning/macros at 1 kHz and routing
        // (harmonic coupling matrix etc.) ran unconditionally in
        // the audio interrupt, starving the control task before
        // it could write the panel LEDs. Unchanged republication
        // must be a comparison only.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let baseline = engine.routing_update_count;
        for _ in 0..1000 {
            engine.set_kit(&METAL_KIT).unwrap();
            engine.set_tuning(Tuning::default()).unwrap();
            engine.set_macros(MacroValues::default()).unwrap();
        }
        assert_eq!(engine.routing_update_count, baseline);
        // Sub-deadband knob jitter also skips, and does not store,
        // so drift accumulates against the stored values.
        let jitter = MacroValues {
            tune: 0.5 + 1.0 / 4096.0,
            ..MacroValues::default()
        };
        engine.set_macros(jitter).unwrap();
        assert_eq!(engine.routing_update_count, baseline);
        // A real macro move routes exactly once.
        engine
            .set_macros(MacroValues {
                decay: 0.9,
                ..MacroValues::default()
            })
            .unwrap();
        assert_eq!(engine.routing_update_count, baseline + 1);
        // A kit switch routes; republishing it then skips.
        engine.set_kit(&WOOD_BLIP_KIT).unwrap();
        assert_eq!(engine.routing_update_count, baseline + 2);
        engine.set_kit(&WOOD_BLIP_KIT).unwrap();
        assert_eq!(engine.routing_update_count, baseline + 2);
    }

    #[test]
    fn idle_state_flip_reroutes_on_next_sample() {
        // A voice finishing its hand mute must adopt the current
        // kit for sympathy reception even if kit/macros never
        // changed: routing refreshes on the next sample after
        // the flip, so unchanged republication never reroutes.
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(0x1D1E);
        engine.trigger_voice(0, 0.01, &mut random).unwrap();
        engine.set_macros(MacroValues::default()).unwrap();
        let after_strike = engine.routing_update_count;
        // Run past gate + mute damp so the voice returns to idle.
        for _ in 0..48_000 {
            engine.next_sample();
        }
        // One routing for the strike flip, one for the mute flip.
        assert_eq!(engine.routing_update_count, after_strike + 2);
        // Settled again: further republication skips.
        engine.set_macros(MacroValues::default()).unwrap();
        assert_eq!(engine.routing_update_count, after_strike + 2);
    }

    #[test]
    fn coupling_matrix_tracks_tuning_and_tune() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(48_000.0, &mut memory, &METAL_KIT).unwrap();
        let before = engine.sympathy_coupling;
        // Decay-only macro move: routing runs, pitches do not
        // move, matrix is untouched.
        engine
            .set_macros(MacroValues {
                decay: 0.1,
                ..MacroValues::default()
            })
            .unwrap();
        assert_eq!(engine.sympathy_coupling, before);
        // Tune transpose moves every pitch by the same ratio, so
        // pairwise coupling is unchanged in value...
        engine
            .set_macros(MacroValues {
                tune: 0.75,
                decay: 0.1,
                ..MacroValues::default()
            })
            .unwrap();
        for source in 0..VOICE_COUNT {
            for receiver in 0..VOICE_COUNT {
                let diff =
                    (engine.sympathy_coupling[source][receiver] - before[source][receiver]).abs();
                assert!(diff < 0.01, "coupling[{source}][{receiver}] diff={diff}");
            }
        }
        // ...but a scale change moves relative pitches and the
        // matrix must follow.
        engine
            .set_tuning(Tuning::new(55.0, &[0, 300, 600, 900]).unwrap())
            .unwrap();
        assert_ne!(engine.sympathy_coupling, before);
    }

    #[test]
    fn republication_does_not_change_audio() {
        // Two identical engines; one gets 1 kHz republication of
        // unchanged kit/macros interleaved, the other does not.
        // Output must be bit-identical.
        let mut memory_a = memory();
        let mut memory_b = memory();
        let mut a = KitEngine::<6>::new(48_000.0, &mut memory_a, &METAL_KIT).unwrap();
        let mut b = KitEngine::<6>::new(48_000.0, &mut memory_b, &METAL_KIT).unwrap();
        let mut random_a = TestRandom::new(0xB17);
        let mut random_b = TestRandom::new(0xB17);
        a.trigger_all(0.5, &mut random_a).unwrap();
        b.trigger_all(0.5, &mut random_b).unwrap();
        // One republication for both (the post-strike routing the
        // firmware's next control tick performs), then only `a`
        // keeps republishing while gates are still open.
        a.set_macros(MacroValues::default()).unwrap();
        b.set_macros(MacroValues::default()).unwrap();
        for index in 0..19_200 {
            if index % 48 == 0 {
                a.set_kit(&METAL_KIT).unwrap();
                a.set_tuning(Tuning::default()).unwrap();
                a.set_macros(MacroValues::default()).unwrap();
            }
            assert_eq!(a.next_sample(), b.next_sample());
        }
    }

    /// Hardware gain-staging bound (round 6, 2026-12-18): at the
    /// Patch SM sample rate, all voices retriggered at full
    /// velocity every 25 ms with macros maxed plus sustained
    /// external excitation must stay below the output limiter
    /// ceiling with margin, for every kit.
    #[test]
    fn hardware_worst_case_peak_is_bounded() {
        for kit in [
            &METAL_KIT,
            &WOOD_BLIP_KIT,
            &TAIKO_KANE_KIT,
            &SKIN_KIT,
            &TABLA_KIT,
        ] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, kit).unwrap();
            engine
                .set_macros(MacroValues {
                    tune: 0.5,
                    material: 1.0,
                    strike: 1.0,
                    sympathy_body: 1.0,
                    decay: 1.0,
                    ombak: 1.0,
                    interaction: 0.0,
                })
                .unwrap();
            engine.set_width(1.0).unwrap();
            let mut random = TestRandom::new(0x6A17);
            let mut peak = 0.0f32;
            let mut energy = 0.0f64;
            let total = 95_586usize * 4;
            for index in 0..total {
                if index % 2_390 == 0 {
                    for voice in 0..VOICE_COUNT {
                        engine
                            .trigger_voice_with_velocity(voice, 255, 2.0, &mut random)
                            .unwrap();
                    }
                }
                // Sustained full-scale-ish external excitation.
                let phase = index as f32 * 440.0 / 95_586.0;
                engine.inject_external_excitation(0.8 * libm::sinf(phase * 6.283_185_5));
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
                energy += (left as f64) * (left as f64);
            }
            let rms = libm::sqrtf((energy / total as f64) as f32);
            std::println!(
                "{} hardware worst-case peak={peak:.4} rms={rms:.4}",
                kit.name
            );
            assert!(
                peak <= OUTPUT_LIMIT,
                "{} worst-case peak={peak} exceeds limiter ceiling",
                kit.name
            );
        }
    }

    /// Round 9 robustness at the actual hardware engine rate
    /// (quarter rate): worst-case retrigger flood + sustained
    /// external excitation + culture switch while ringing stays
    /// finite and bounded, and the tail eventually sleeps to
    /// exact silence instead of ringing at -80 dB forever.
    #[test]
    fn quarter_rate_worst_case_bounded_and_sleeps() {
        let rate = 95_586.0 / 4.0;
        for kit in [
            &METAL_KIT,
            &WOOD_BLIP_KIT,
            &TAIKO_KANE_KIT,
            &SKIN_KIT,
            &TABLA_KIT,
        ] {
            let mut memory = memory();
            let mut engine = KitEngine::<6>::new(rate, &mut memory, kit).unwrap();
            engine
                .set_macros(MacroValues {
                    tune: 1.0,
                    material: 1.0,
                    strike: 1.0,
                    sympathy_body: 1.0,
                    decay: 1.0,
                    ombak: 1.0,
                    interaction: 0.0,
                })
                .unwrap();
            engine.set_width(1.0).unwrap();
            let mut random = TestRandom::new(0x9E37);
            let mut peak = 0.0f32;
            let total = (rate * 4.0) as usize;
            for index in 0..total {
                if index % 597 == 0 {
                    for voice in 0..VOICE_COUNT {
                        engine
                            .trigger_voice_with_velocity(voice, 255, 2.0, &mut random)
                            .unwrap();
                    }
                }
                if index == total / 2 {
                    engine.set_kit(&TABLA_KIT).unwrap();
                }
                let phase = index as f32 * 440.0 / rate;
                engine.inject_external_excitation(0.8 * libm::sinf(phase * 6.283_185_5));
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite(), "{}", kit.name);
                peak = peak.max(left.abs()).max(right.abs());
            }
            assert!(peak <= OUTPUT_LIMIT, "{} peak={peak}", kit.name);
            // Tail: no new excitation; voices must sleep to exact
            // silence within a few seconds.
            let mut silent_run = 0usize;
            for _ in 0..(rate * 6.0) as usize {
                let (left, right) = engine.next_sample();
                if left == 0.0 && right == 0.0 {
                    silent_run += 1;
                } else {
                    silent_run = 0;
                }
            }
            assert!(
                silent_run > rate as usize / 2,
                "{} tail never slept (silent_run={silent_run})",
                kit.name
            );
        }
    }

    /// Hardware low-end bound (round 7, 2026-12-18): the owner
    /// still heard loud, distorted lows after round 6's -6 dB.
    /// Measure, per kit at the Patch SM rate, a typical dense
    /// groove (demo macros, role-pattern triggers at 120 BPM)
    /// and the round-6 worst case, reporting peak, RMS, and the
    /// <120 Hz energy share (one-pole lowpass estimate). Solo
    /// voice figures identify which voices carry the lows.
    #[test]
    fn hardware_low_band_is_bounded() {
        // One-pole lowpass coefficient for ~120 Hz at 95,586 Hz.
        let lp_coef = 1.0 - libm::expf(-2.0 * core::f32::consts::PI * 120.0 / 95_586.0);
        for kit in [
            &METAL_KIT,
            &WOOD_BLIP_KIT,
            &TAIKO_KANE_KIT,
            &SKIN_KIT,
            &TABLA_KIT,
        ] {
            // Solo voices at demo macros.
            for voice in 0..VOICE_COUNT {
                let mut memory = memory();
                let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, kit).unwrap();
                engine.set_width(0.65).unwrap();
                engine
                    .set_macros(MacroValues {
                        tune: 0.5,
                        material: 0.55,
                        strike: 0.55,
                        sympathy_body: 0.65,
                        decay: 0.65,
                        ombak: 0.25,
                        interaction: 0.0,
                    })
                    .unwrap();
                let mut random = TestRandom::new(0x1234);
                engine
                    .trigger_voice_with_velocity(voice, 255, 2.0, &mut random)
                    .unwrap();
                let mut peak = 0.0f32;
                let mut energy = 0.0f64;
                let mut low_energy = 0.0f64;
                let mut lp = 0.0f32;
                for _ in 0..95_586 {
                    let (left, _) = engine.next_sample();
                    peak = peak.max(left.abs());
                    energy += (left as f64) * (left as f64);
                    lp += lp_coef * (left - lp);
                    low_energy += (lp as f64) * (lp as f64);
                }
                let rms = libm::sqrtf((energy / 95_586.0) as f32);
                let low_share = (low_energy / energy.max(1e-12)) as f32;
                std::println!(
                    "{} solo v{voice} peak={peak:.4} rms={rms:.4} low120={:.1}%",
                    kit.name,
                    low_share * 100.0
                );
            }
            // Typical dense groove: 8 bars at 120 BPM, 16th steps,
            // role patterns approximating the Euclidean defaults at
            // Density 0.85 (colotomic 0/8, foundation 1/5/8/11/13,
            // kotekan pair alternating, key, shimmer).
            let patterns: [[bool; 16]; VOICE_COUNT] = [
                [
                    true, false, false, false, false, false, false, false, true, false, false,
                    false, false, false, false, false,
                ],
                [
                    false, true, false, false, false, true, false, false, true, false, false, true,
                    false, true, false, false,
                ],
                [
                    true, false, true, false, true, false, true, false, true, false, true, false,
                    true, false, true, false,
                ],
                [
                    false, true, false, true, false, true, false, true, false, true, false, true,
                    false, true, false, true,
                ],
                [
                    true, false, false, true, false, false, true, false, false, true, false, false,
                    true, false, false, false,
                ],
                [
                    false, true, true, false, true, false, true, true, false, true, false, true,
                    true, false, true, false,
                ],
            ];
            for (label, macros, worst) in [
                (
                    "groove",
                    MacroValues {
                        tune: 0.5,
                        material: 0.55,
                        strike: 0.55,
                        sympathy_body: 0.65,
                        decay: 0.65,
                        ombak: 0.25,
                        interaction: 0.0,
                    },
                    false,
                ),
                (
                    "worst",
                    MacroValues {
                        tune: 0.5,
                        material: 1.0,
                        strike: 1.0,
                        sympathy_body: 1.0,
                        decay: 1.0,
                        ombak: 1.0,
                        interaction: 0.0,
                    },
                    true,
                ),
            ] {
                let mut memory = memory();
                let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, kit).unwrap();
                engine.set_width(if worst { 1.0 } else { 0.65 }).unwrap();
                engine.set_macros(macros).unwrap();
                let mut random = TestRandom::new(0x6A17);
                let step_samples = 95_586usize / 8; // 16th at 120 BPM
                let total = step_samples * 16 * 8;
                let mut peak = 0.0f32;
                let mut energy = 0.0f64;
                let mut low_energy = 0.0f64;
                let mut lp = 0.0f32;
                let mut previous = 0.0f32;
                let mut max_jump = 0.0f32;
                for index in 0..total {
                    if index % step_samples == 0 {
                        let step = (index / step_samples) % 16;
                        for voice in 0..VOICE_COUNT {
                            if patterns[voice][step] {
                                engine
                                    .trigger_voice_with_velocity(voice, 230, 1.0, &mut random)
                                    .unwrap();
                            }
                        }
                    }
                    if worst {
                        let phase = index as f32 * 440.0 / 95_586.0;
                        engine.inject_external_excitation(0.8 * libm::sinf(phase * 6.283_185_5));
                    }
                    let (left, right) = engine.next_sample();
                    assert!(left.is_finite() && right.is_finite());
                    peak = peak.max(left.abs()).max(right.abs());
                    energy += (left as f64) * (left as f64);
                    lp += lp_coef * (left - lp);
                    low_energy += (lp as f64) * (lp as f64);
                    max_jump = max_jump.max((left - previous).abs());
                    previous = left;
                }
                let rms = libm::sqrtf((energy / total as f64) as f32);
                let low_share = (low_energy / energy.max(1e-12)) as f32;
                std::println!(
                    "{} {label} peak={peak:.4} rms={rms:.4} low120={:.1}% max_jump={max_jump:.4}",
                    kit.name,
                    low_share * 100.0
                );
                assert!(
                    low_share < 0.30,
                    "{} {label} low-band share={low_share}",
                    kit.name
                );
                assert!(peak <= OUTPUT_LIMIT, "{} {label} peak={peak}", kit.name);
                // Sample-to-sample jump bound: HF spikes/clicks
                // read as distortion even at moderate peak.
                assert!(max_jump < 0.050, "{} {label} max_jump={max_jump}", kit.name);
            }
        }
    }

    #[test]
    #[ignore = "benchmark: run with --ignored --nocapture"]
    fn bench_republication_cost() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(95_586.0, &mut memory, &METAL_KIT).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..100_000 {
            engine.set_kit(&METAL_KIT).unwrap();
            engine.set_tuning(Tuning::default()).unwrap();
            engine.set_macros(MacroValues::default()).unwrap();
        }
        let unchanged = start.elapsed();
        let start = std::time::Instant::now();
        for index in 0..10_000 {
            engine
                .set_macros(MacroValues {
                    tune: 0.5 + (index % 2) as f32 * 0.01,
                    ..MacroValues::default()
                })
                .unwrap();
        }
        let changed = start.elapsed();
        std::println!(
            "unchanged republication: {:?}/call; changed routing: {:?}/call",
            unchanged / 100_000,
            changed / 10_000
        );
    }

    #[test]
    fn directed_sympathy_affinity_learns_and_stays_bounded() {
        let mut memory = memory();
        let mut engine = KitEngine::<6>::new(23_896.0, &mut memory, &METAL_KIT).unwrap();
        let mut random = TestRandom::new(0xAFF1);
        // INTERACTION 0: static network, no learning.
        engine.trigger_voice(1, 0.5, &mut random).unwrap();
        for _ in 0..2_400 {
            engine.next_sample();
        }
        engine.trigger_voice(0, 0.5, &mut random).unwrap();
        assert!(engine.sympathy_affinity.iter().flatten().all(|a| *a == 0.0));
        let static_coupling = engine.effective_coupling(0, 1);
        assert_eq!(static_coupling, engine.sympathy_coupling[0][1]);

        // INTERACTION max: co-ringing strikes raise affinity
        // and effective coupling; extremes stay bounded.
        engine
            .set_macros(MacroValues {
                sympathy_body: 1.0,
                decay: 1.0,
                interaction: 1.0,
                ..MacroValues::default()
            })
            .unwrap();
        let mut peak = 0.0f32;
        for round in 0..40 {
            engine.trigger_voice(round % 6, 0.5, &mut random).unwrap();
            for _ in 0..1_200 {
                let (left, right) = engine.next_sample();
                assert!(left.is_finite() && right.is_finite());
                peak = peak.max(left.abs()).max(right.abs());
            }
        }
        assert!(peak < 1.0, "peak {peak}");
        assert!(engine
            .sympathy_affinity
            .iter()
            .flatten()
            .all(|a| (0.0..=1.0).contains(a)));
        assert!(engine.sympathy_affinity.iter().flatten().any(|a| *a > 0.05));
        for source in 0..VOICE_COUNT {
            for receiver in 0..VOICE_COUNT {
                assert!(engine.effective_coupling(source, receiver) <= 1.2);
            }
        }
        // Learned relation couples stronger than static would
        // at the same base when affinity is high.
        engine.sympathy_affinity[0][1] = 1.0;
        assert!(
            engine.effective_coupling(0, 1) > engine.sympathy_coupling[0][1],
            "learned {} vs static {}",
            engine.effective_coupling(0, 1),
            engine.sympathy_coupling[0][1]
        );
    }
}
