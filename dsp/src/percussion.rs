// SPDX-License-Identifier: GPL-3.0-or-later
//! A single, unallocated metal percussion voice for host and firmware use.
use crate::ClampF32;

use crate::memory_manager::MemoryManager;
use crate::ring_buffer::RingBuffer;
use crate::Random;

pub const METAL_MODE_RATIOS: [f32; 4] = [1.0, 2.76, 5.40, 8.93];
pub const MEMBRANE_MODE_RATIOS: [f32; 6] = [1.0, 1.59, 2.14, 2.30, 2.65, 2.92];

const MAX_MODES: usize = MEMBRANE_MODE_RATIOS.len();
const EXCITER_QUEUE: usize = 64;
const MAX_BURST: usize = 64;
/// Reference rate the per-sample shaping constants were tuned at.
/// The hardware engine runs at a quarter of this; coefficients are
/// rescaled so corners/time constants stay put instead of the
/// instrument silently retuning itself (2026-12-18 round 9).
const REFERENCE_SAMPLE_RATE: f32 = 95_586.0;

fn sr_alpha(alpha_ref: f32, sample_rate: f32) -> f32 {
    1.0 - libm::powf(1.0 - alpha_ref, REFERENCE_SAMPLE_RATE / sample_rate)
}
const BODY_MODE_COUNT: usize = 3;
const BODY_MODE_RATIOS: [f32; BODY_MODE_COUNT] = [1.0, 1.83, 3.10];
const BODY_MODE_WEIGHTS: [f32; BODY_MODE_COUNT] = [1.0, 0.50, 0.24];
/// Alternating emphasis (character-peakiness batch): partials
/// 1/3/5 stand proud of 2/4/6, a formant-like comb that gives
/// each voice a recognisable spectral fingerprint instead of a
/// smooth generic decay slope.
const MODE_WEIGHTS: [f32; MAX_MODES] = [0.86, 0.42, 0.55, 0.30, 0.34, 0.16];
/// Impulse-response peak of one modal mode before `MODE_WEIGHTS` and strike
/// coupling. Chosen so the modal bank sits within a few dB of the KS string
/// instead of ~30 dB below it (batch 4 measurements in AGENT_NOTES).
const MODAL_PEAK: f32 = 0.4;
/// Steady-state resonance gain of one body mode before `BODY_MODE_WEIGHTS`
/// and the voice's body amount. Peak-normalized, so the body balance no
/// longer depends on pitch (previously ~32x at 95 Hz, ~3x at 960 Hz).
const BODY_PEAK_GAIN: f32 = 1.95;
/// Gate-off hand mute (spec 4.3.3): output fades over this many seconds
/// while the internal resonance is damped to rest over
/// `MUTE_DAMP_SECONDS`, instead of the previous one-sample zeroing that
/// clicked and left the resonance running inaudibly.
const MUTE_FADE_SECONDS: f32 = 0.003;
const MUTE_DAMP_SECONDS: f32 = 0.04;
/// External excitation (BURST INPUT) base gain for percussive input.
/// The modal bank's steady-state gain is ~0.2/(1-r) (about 1000x for
/// the colotomic voice at default decay), so sustained resonant input
/// at base gain clips immediately. Instead of plain Q compensation
/// (which would make percussive bursts inaudible on high-Q voices),
/// injected excitation energy is budget-limited: a leaky integrator
/// of |excitation| with the resonator buildup time constant
/// (decay_seconds / LN_1000) caps the coherent buildup, and the budget
/// itself scales with (1-r) so the bounded steady-state level is
/// decay-independent. A short burst still passes largely at base
/// gain; a sustained tone settles to a bounded ring. Constants are
/// set from measurement (batch 6.5; coefficient raised 65 -> 400
/// in the sound-variation batch, when Metal's longer character
/// decay shrank (1-r) enough to budget a burst to near-silence):
/// resonant sine at amplitude 1.0 peaks at 0.40 worst-case across
/// decay/sympathy/sample-rate, and a 5 ms noise burst rings
/// audibly above -40 dBFS. A cubic soft limiter on the voice output is
/// the final safety net (also bounds the sympathy loop).
const EXTERNAL_BASE_GAIN: f32 = 0.16;
const EXTERNAL_BUDGET_COEF: f32 = 400.0;
/// Voice-output soft limiter threshold: output saturates smoothly at
/// 2/3 of this. Solo hits peak near 0.1, so normal playing is
/// untouched; only external-drive/sympathy extremes compress.
const VOICE_SOFT_LIMIT: f32 = 0.7;
/// Low-register gain trim reference: voices at/above this pitch are
/// untrimmed; below it the trim falls as (f / reference)^0.75,
/// floored at 0.42. Hardware round 7 (2026-12-18) raised the
/// reference 110 -> 160 Hz and deepened the curve after the
/// owner still heard loud, distorted lows on the Patch SM:
/// at 55 Hz the trim is now ~0.45 (was 0.71, about -4 dB more)
/// and the 110 Hz foundation is trimmed too (~0.76). Measured 2026-12-18 (low-band clipping report): solo low
/// voices peak only around -25 dBFS and the soft limiter is inactive,
/// but 97% of a 55 Hz hit's energy sits in the fundamental band and
/// <120 Hz carried 61% of the groove demo's energy. After peak
/// normalization that near-sine fundamental reads as clipping/boom on
/// playback systems, masking the partials that carry pitch and attack.
/// Trimming the low register (and its body contribution, below)
/// restores balance without touching mid/high voices.
const LOW_TRIM_REFERENCE_HZ: f32 = 160.0;
const LOW_TRIM_FLOOR: f32 = 0.42;

fn low_register_trim(frequency: f32) -> f32 {
    libm::powf(
        (frequency / LOW_TRIM_REFERENCE_HZ).clamp_f32(0.0, 1.0),
        0.75,
    )
    .max(LOW_TRIM_FLOOR)
}

fn low_body_scale(frequency: f32) -> f32 {
    (frequency / LOW_TRIM_REFERENCE_HZ).clamp_f32(0.35, 1.0)
}
const LN_1000: f32 = 6.907_755;
const LN_2: f32 = core::f32::consts::LN_2;
const TWO_PI: f32 = 2.0 * core::f32::consts::PI;
/// Lowest pitch the Tune macro can reach. The size mapping still anchors
/// at 55 Hz (below), so kit pitches do not move; only the clamp drops,
/// letting the colotomic voice (69 Hz) use the full -12 semitone Tune
/// range instead of saturating at about -4 (review D-5). At 192 kHz the
/// 4096-sample delay line floors the pitch near 47 Hz instead.
const MIN_FREQUENCY: f32 = 30.0;
const SIZE_MIN_FREQUENCY: f32 = 55.0;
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Parameters {
    pub size: f32,
    /// Explicit fundamental pitch in Hz from the kit tuning (Phase 7:
    /// tonic + scale degree). Zero derives the pitch from `size`
    /// instead, which is the pre-Phase-7 behavior direct users and
    /// tests rely on. `size` still drives decay/register character
    /// either way.
    pub pitch_hz: f32,
    pub material: f32,
    pub strike: f32,
    /// Normalized strike position along the resonator (syxg-inspired
    /// batch item 7): 0 is near the edge, 1 toward the centre. The
    /// kit engine maps the Strike macro (CONT. pot/CV) onto this
    /// axis as well as exciter hardness, so one panel control moves
    /// both how hard and where the voice is struck. Mode gains get
    /// comb notches from sin(n*pi*p) at trigger/configure time.
    pub strike_position: f32,
    pub decay: f32,
    pub body: f32,
    pub glide: f32,
    pub ombak: f32,
    /// Kit character (sound-variation batch): fixed per-kit
    /// physical traits, resolved by the kit engine from the kit's
    /// character table. Neutral values (the defaults) reproduce
    /// the pre-batch voice exactly, so direct users and tests that
    /// do not set them hear no change. All are applied at
    /// trigger/configure time; none adds per-sample
    /// transcendentals.
    /// Inharmonic-stretch multiplier: >1 clangorous (Metal),
    /// <1 tidy (Tabla).
    pub stretch: f32,
    /// Frequency-dependent damping multiplier: >1 darkens fast
    /// (Wood), <1 keeps high partials ringing (Metal).
    pub damping: f32,
    /// Blend of mode ratios toward the harmonic series 1,2,3,...
    /// (Tabla's singing partials). 0 = nominal metal/membrane
    /// ratios.
    pub harmonic: f32,
    /// Mechanical strike-noise level multiplier (Wood highest).
    pub noise: f32,
    /// Per-hit jitter multiplier (pitch/level/position): hand
    /// irregularity, low for tuned metal, high for skin/wood.
    pub jitter: f32,
    /// Amplitude-dependent tension pitch multiplier (membranes
    /// highest).
    pub tension: f32,
    /// Absolute decay-time multiplier on top of the Decay macro
    /// mapping (which is itself per-kit in the kit engine).
    pub decay_scale: f32,
    /// Body-resonance decay-time multiplier (Taiko longest).
    pub body_decay_scale: f32,
    /// Fixed per-kit lowpass cutoff in Hz (0 = open/bypass).
    /// This is the kit's spectral fingerprint, not a panel
    /// macro: Material/CUTOFF stays the playable brightness axis
    /// on top of it.
    pub filter_cutoff_hz: f32,
    /// Fixed filter resonance (Q) at the cutoff.
    pub filter_q: f32,
    /// KS string share of the resonator mix (modal share is the
    /// complement): membranes keep string pitch, metal/wood are
    /// modal objects first.
    pub string_mix: f32,
    /// Body (shell) base frequency at the largest size, Hz. The
    /// shell does not retune with every note; size interpolates
    /// it upward for smaller instruments.
    pub body_base_hz: f32,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            size: 0.5,
            pitch_hz: 0.0,
            material: 0.25,
            strike: 0.5,
            strike_position: 0.5,
            decay: 0.5,
            body: 0.25,
            glide: 0.0,
            ombak: 0.0,
            stretch: 1.0,
            damping: 1.0,
            harmonic: 0.0,
            noise: 1.0,
            jitter: 1.0,
            tension: 1.0,
            decay_scale: 1.0,
            body_decay_scale: 1.0,
            filter_cutoff_hz: 0.0,
            filter_q: 0.707,
            string_mix: 0.52,
            body_base_hz: 120.0,
        }
    }
}

impl Parameters {
    fn is_valid(self) -> bool {
        (self.pitch_hz == 0.0
            || (self.pitch_hz.is_finite() && (20.0..=4_000.0).contains(&self.pitch_hz)))
            && [
                self.size,
                self.material,
                self.strike,
                self.strike_position,
                self.decay,
                self.body,
                self.glide,
                self.ombak,
                self.harmonic,
            ]
            .iter()
            .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
            && [
                self.stretch,
                self.damping,
                self.noise,
                self.jitter,
                self.tension,
            ]
            .iter()
            .all(|value| value.is_finite() && (0.0..=3.0).contains(value))
            && self.decay_scale.is_finite()
            && (0.2..=2.5).contains(&self.decay_scale)
            && self.body_decay_scale.is_finite()
            && (0.2..=3.0).contains(&self.body_decay_scale)
            && (self.filter_cutoff_hz == 0.0
                || (self.filter_cutoff_hz.is_finite()
                    && (400.0..=16_000.0).contains(&self.filter_cutoff_hz)))
            && self.filter_q.is_finite()
            && (0.3..=4.0).contains(&self.filter_q)
            && self.string_mix.is_finite()
            && (0.0..=1.0).contains(&self.string_mix)
            && self.body_base_hz.is_finite()
            && (40.0..=600.0).contains(&self.body_base_hz)
    }
}

/// Per-hit articulation multipliers from the sequencer's context
/// model (syxg-inspired batch item 2): repetition softening,
/// velocity-trend brightness, and interval/phrase decay shaping.
/// All ones is a neutral hit. Ranges are validated at trigger time
/// and clamped in the kit engine, so a bad value can only soften
/// or brighten a hit, never destabilize a resonator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Articulation {
    pub attack: f32,
    pub brightness: f32,
    pub decay: f32,
}

impl Default for Articulation {
    fn default() -> Self {
        Self {
            attack: 1.0,
            brightness: 1.0,
            decay: 1.0,
        }
    }
}

impl Articulation {
    pub fn clamped(self) -> Self {
        Self {
            attack: if self.attack.is_finite() {
                self.attack.clamp_f32(0.5, 1.15)
            } else {
                1.0
            },
            brightness: if self.brightness.is_finite() {
                self.brightness.clamp_f32(0.5, 1.3)
            } else {
                1.0
            },
            decay: if self.decay.is_finite() {
                self.decay.clamp_f32(0.6, 1.3)
            } else {
                1.0
            },
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ModalMode {
    coefficient: f32,
    radius_squared: f32,
    input_gain: f32,
    /// Targets the coefficients slew toward per sample, so a
    /// retrigger with changed macros (Material/Tune/Decay) does not
    /// jump the pole positions of a ringing mode and click
    /// (review D-7). Snapped instantly only while the mode state is
    /// exactly at rest, where a jump cannot click.
    target_coefficient: f32,
    target_radius_squared: f32,
    target_input_gain: f32,
    slew: f32,
    y1: f32,
    y2: f32,
}

impl ModalMode {
    pub(crate) const fn new() -> Self {
        Self {
            coefficient: 0.0,
            radius_squared: 0.0,
            input_gain: 0.0,
            target_coefficient: 0.0,
            target_radius_squared: 0.0,
            target_input_gain: 0.0,
            slew: 0.002,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn configure_poles(&mut self, frequency: f32, decay_seconds: f32, sample_rate: f32) -> f32 {
        self.slew = sr_alpha(0.002, sample_rate);
        let radius = libm::expf(-LN_1000 / (sample_rate * decay_seconds));
        let frequency = frequency.min(sample_rate * 0.45);
        let theta = TWO_PI * frequency / sample_rate;
        self.target_coefficient = 2.0 * radius * libm::cosf(theta);
        self.target_radius_squared = radius * radius;
        if self.y1 == 0.0 && self.y2 == 0.0 {
            self.coefficient = self.target_coefficient;
            self.radius_squared = self.target_radius_squared;
        }
        // sin(theta) for the gain normalizations below; the frequency clamp
        // above keeps theta inside (0, 0.9*pi), so this stays positive.
        libm::sinf(theta).max(1e-6)
    }

    /// Configure for burst excitation: the impulse-response peak is
    /// `peak` regardless of frequency and decay time
    /// (h[n] = g * r^n * sin((n+1)theta) / sin(theta), so g = peak*sin(theta)).
    pub(crate) fn configure_impulse_normalized(
        &mut self,
        frequency: f32,
        decay_seconds: f32,
        sample_rate: f32,
        peak: f32,
    ) {
        let sin_theta = self.configure_poles(frequency, decay_seconds, sample_rate);
        self.target_input_gain = peak * sin_theta;
        if self.y1 == 0.0 && self.y2 == 0.0 {
            self.input_gain = self.target_input_gain;
        }
    }

    /// Configure for continuous drive: the steady-state gain at resonance
    /// is `peak_gain` regardless of frequency and decay time
    /// (|H(e^jtheta)| ~= g / ((1-r) * 2*sin(theta))).
    pub(crate) fn configure_peak_normalized(
        &mut self,
        frequency: f32,
        decay_seconds: f32,
        sample_rate: f32,
        peak_gain: f32,
    ) {
        let radius = libm::expf(-LN_1000 / (sample_rate * decay_seconds));
        let sin_theta = self.configure_poles(frequency, decay_seconds, sample_rate);
        self.target_input_gain = peak_gain * (1.0 - radius) * 2.0 * sin_theta;
        if self.y1 == 0.0 && self.y2 == 0.0 {
            self.input_gain = self.target_input_gain;
        }
    }

    pub(crate) fn tick(&mut self, input: f32) -> f32 {
        // Slew coefficients toward their targets (~10 ms time
        // constant at 48 kHz); no transcendentals per sample.
        //
        // The coefficient/radius pair must snap together once both
        // are close: near coefficient 2 / radius^2 1 (low pitch,
        // long decay) the per-sample slew increment falls below the
        // f32 ulp and each value stalls short of its target by a
        // different amount. Stalled independently, the coefficient
        // can end up above 1 + radius^2, which puts a pole outside
        // the unit circle; the state then grows exponentially to
        // inf/NaN (kit-switch NaN bug, 2026-12-18: Metal decay
        // 0.455 s -> Wood 0.228 s at 55 Hz stalled at coefficient
        // 1.999384 vs 1 + radius^2 = 1.999381). The snap threshold
        // exceeds the stall distance (ulp / (2 * SLEW) ~ 6e-5 at
        // coefficient 2), and snapping both in the same sample
        // keeps the stability margin of the target pair.
        let slew = self.slew;
        const SNAP: f32 = 0.000_06;
        // Settled fast path (the steady state while ringing):
        // coefficients already at targets, which satisfy the
        // stability invariant by construction.
        if self.coefficient == self.target_coefficient
            && self.radius_squared == self.target_radius_squared
            && self.input_gain == self.target_input_gain
        {
            let output = self.coefficient * self.y1 - self.radius_squared * self.y2
                + self.input_gain * input;
            self.y2 = self.y1;
            self.y1 = output;
            return output;
        }
        if (self.target_coefficient - self.coefficient).abs() <= SNAP
            && (self.target_radius_squared - self.radius_squared).abs() <= SNAP
        {
            self.coefficient = self.target_coefficient;
            self.radius_squared = self.target_radius_squared;
        } else {
            self.coefficient += (self.target_coefficient - self.coefficient) * slew;
            self.radius_squared += (self.target_radius_squared - self.radius_squared) * slew;
        }
        // Stability invariant as a guard: whatever the slew path,
        // the pole pair stays inside the unit circle. The target
        // margin 1 + radius^2 - coefficient is ~1.3e-5 for the
        // 55 Hz case above, so this clamp is inactive in normal
        // operation and only catches quantization corner cases.
        let limit = 1.0 + self.radius_squared - 0.000_001;
        self.coefficient = self.coefficient.clamp_f32(-limit, limit);
        if (self.target_input_gain - self.input_gain).abs() <= 0.000_000_1 {
            self.input_gain = self.target_input_gain;
        } else {
            self.input_gain += (self.target_input_gain - self.input_gain) * slew;
        }
        let output =
            self.coefficient * self.y1 - self.radius_squared * self.y2 + self.input_gain * input;
        self.y2 = self.y1;
        self.y1 = output;
        output
    }

    /// Snap coefficients to their targets and zero the state, for
    /// NaN/inf recovery: a diverged mode must not stay diverged.
    pub(crate) fn reset(&mut self) {
        self.coefficient = self.target_coefficient;
        self.radius_squared = self.target_radius_squared;
        self.input_gain = self.target_input_gain;
        self.rest();
    }

    /// Scale the state toward rest (hand mute). Multiplying y1/y2 by a
    /// factor below 1 each sample is equivalent to shrinking the pole
    /// radius by that factor.
    pub(crate) fn damp(&mut self, factor: f32) {
        self.y1 *= factor;
        self.y2 *= factor;
    }

    pub(crate) fn rest(&mut self) {
        self.y1 = 0.0;
        self.y2 = 0.0;
    }

    pub(crate) fn state_peak(&self) -> f32 {
        self.y1.abs().max(self.y2.abs())
    }
}

#[derive(Clone, Copy)]
struct Allpass {
    coefficient: f32,
    target_coefficient: f32,
    slew: f32,
    x1: f32,
    y1: f32,
}

impl Allpass {
    const fn new() -> Self {
        Self {
            coefficient: 0.0,
            target_coefficient: 0.0,
            slew: 0.002,
            x1: 0.0,
            y1: 0.0,
        }
    }

    fn tick(&mut self, input: f32) -> f32 {
        if self.coefficient != self.target_coefficient {
            self.coefficient += (self.target_coefficient - self.coefficient) * self.slew;
        }
        let output = self.coefficient * input + self.x1 - self.coefficient * self.y1;
        self.x1 = input;
        self.y1 = output;
        output
    }

    fn damp(&mut self, factor: f32) {
        self.x1 *= factor;
        self.y1 *= factor;
    }

    fn rest(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    fn reset(&mut self) {
        self.coefficient = self.target_coefficient;
        self.rest();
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
    glide_initial_delay: f32,
    glide_depth: f32,
    feedback: f32,
    feedback_target: f32,
    decay_base_seconds: f32,
    previous_delayed: f32,
    excitation: [f32; EXCITER_QUEUE],
    excitation_index: usize,
    /// Smoothed excitation for the string path: the shaped burst
    /// speaks through the modes at unity, but the string needs
    /// low-frequency area under the burst to carry the fundamental
    /// (sound batch 2026-12-18). One-pole state, no allocation.
    excitation_lp: f32,
    allpass: [Allpass; 2],
    modes: [ModalMode; MODES],
    mode_gains: [f32; MODES],
    mode_gain_targets: [f32; MODES],
    mode_frequencies: [f32; MODES],
    /// Per-mode decay-time factor (frequency-dependent damping):
    /// higher partials decay faster than the fundamental, as in a
    /// real stiff resonator. Stored so `set_decay` keeps the shape.
    mode_decay_factors: [f32; MODES],
    body_modes: [ModalMode; BODY_MODE_COUNT],
    body_frequencies: [f32; BODY_MODE_COUNT],
    last_decay: f32,
    body_amount: f32,
    body_amount_target: f32,
    /// Pitch-dependent body scaling (see `LOW_TRIM_REFERENCE_HZ`):
    /// stored so the continuous Body macro path applies the same
    /// scaling as `configure` instead of undoing it.
    body_pitch_scale: f32,
    /// Pitch-dependent output trim for the low register, slewed
    /// per sample toward `low_trim_target` so Tune bends do not
    /// step the level.
    low_trim: f32,
    low_trim_target: f32,
    macro_smooth: f32,
    sympathy_scale: f32,
    external_budget: f32,
    external_budget_state: f32,
    external_budget_leak: f32,
    gate_remaining: usize,
    /// True while the voice is not under a gate: never triggered yet, or
    /// hand mute has completed and the voice is sympathy-receptive
    /// again (spec 4.3.4). Idle voices follow macro changes via
    /// `configure_idle`; gated voices keep trigger-time parameters.
    idle: bool,
    /// Last parameters applied by `configure_idle`, so the 1 kHz macro
    /// update does not re-run the full mode configuration (dozens of
    /// transcendentals) inside the audio interrupt when nothing changed.
    idle_config: Option<(Parameters, f32, f32)>,
    /// Last parameters applied by `configure`, for continuous-macro
    /// change detection on a ringing voice.
    applied: Option<(Parameters, f32, f32)>,
    #[cfg(test)]
    idle_configure_count: usize,
    /// 0 = muted, 1 = gate open; output gain is sin^2(pi/2 * phase) so
    /// both ends of the fade have zero slope.
    gain_phase: f32,
    gain_step: f32,
    damp_factor: f32,
    damp_scale: f32,
    damp_scale_step: f32,
    mute_samples: usize,
    rested: bool,
    detune_sign: f32,
    /// Combined velocity/articulation brightness of the last strike
    /// (items 2/6): scales exciter colour, high-mode lifetime, and
    /// body amount. Retained across continuous-macro updates so a
    /// ringing voice keeps the brightness it was struck with.
    strike_brightness: f32,
    /// Per-hit decay multiplier from articulation context (item 2).
    articulation_decay: f32,
    /// Mechanical strike-noise layer (item 3): a short front-loaded
    /// high-passed noise burst layered over the exciter, filled at
    /// trigger time and played out sample by sample. Direct output
    /// only — it does not excite the resonators.
    mechanical_noise: [f32; 256],
    mechanical_noise_index: usize,
    mechanical_noise_remaining: usize,
    /// Gate-off body thunk (item 3): when the hand mute lands, a
    /// short decaying body resonance sounds instead of pure
    /// silence, turning the mute into a musical event.
    thunk_pending: bool,
    thunk_remaining: usize,
    /// Recursive thunk envelope (was a per-sample expf).
    thunk_envelope: f32,
    thunk_envelope_decay: f32,
    thunk_phase: f32,
    thunk_frequency: f32,
    thunk_level: f32,
    /// Amplitude-dependent tension (item 8): envelope set by strike
    /// amplitude, decaying over ~90 ms. While it lasts the pitch
    /// sits a few cents sharp and decay runs slightly faster, as
    /// in a tensioned membrane/string. Pitch-up is bounded and
    /// the extra damping only removes energy, so this cannot
    /// destabilize a resonator.
    tension_env: f32,
    tension_applied: f32,
    tension_decay: f32,
    /// Per-sample tension smoothing coefficient, precomputed
    /// (was a per-sample expf of a constant in next_sample).
    tension_smooth: f32,
    /// Kit tension multiplier from the last configure.
    tension_scale: f32,
    /// Kit decay multiplier from the last configure (external
    /// excitation budget compensation).
    decay_scale: f32,
    /// Body decay multiplier from the last configure, so the
    /// continuous Decay path keeps the kit's body ring time.
    body_decay_scale: f32,
    /// Fixed per-kit lowpass (sound-variation batch): RBJ biquad
    /// coefficients slew toward their targets per sample so a kit
    /// switch does not click; state is damped with the hand mute
    /// and zeroed at rest like every other resonator.
    filter_coeffs: [f32; 5],
    filter_coeff_targets: [f32; 5],
    filter_state: [f32; 4],
    /// Sample-rate-compensated coefficient slew (see
    /// REFERENCE_SAMPLE_RATE).
    slew: f32,
    /// Excitation lowpass coefficient, sr-compensated.
    excitation_lp_alpha: f32,
    string_mix: f32,
    loop_damp: f32,
    /// Output envelope + quiet counter for inaudible-voice sleep:
    /// sympathy can keep all six voices technically ringing at
    /// -80 dB forever, costing full CPU (kit-1 bench ~= kit-6).
    sleep_envelope: f32,
    quiet_samples: usize,
    thunk_osc: [f32; 2],
    thunk_rotator: [f32; 2],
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
            glide_initial_delay: 2.0,
            glide_depth: 0.0,
            feedback: 0.0,
            feedback_target: 0.0,
            decay_base_seconds: 0.1,
            previous_delayed: 0.0,
            excitation: [0.0; EXCITER_QUEUE],
            excitation_index: 0,
            excitation_lp: 0.0,
            allpass: [Allpass::new(); 2],
            modes: [ModalMode::new(); MODES],
            mode_gains: [0.0; MODES],
            mode_gain_targets: [0.0; MODES],
            mode_frequencies: [0.0; MODES],
            mode_decay_factors: [1.0; MODES],
            body_modes: [ModalMode::new(); BODY_MODE_COUNT],
            body_frequencies: [0.0; BODY_MODE_COUNT],
            last_decay: -1.0,
            body_amount: 0.0,
            body_amount_target: 0.0,
            body_pitch_scale: 1.0,
            low_trim: 1.0,
            low_trim_target: 1.0,
            macro_smooth: 1.0 - libm::expf(-1.0 / (0.005 * sample_rate)),
            sympathy_scale: 0.0,
            external_budget: 0.0,
            external_budget_state: 0.0,
            external_budget_leak: 0.0,
            gate_remaining: 0,
            idle: true,
            idle_config: None,
            applied: None,
            #[cfg(test)]
            idle_configure_count: 0,
            gain_phase: 0.0,
            gain_step: 1.0 / (MUTE_FADE_SECONDS * sample_rate),
            damp_factor: libm::expf(-LN_1000 / (MUTE_DAMP_SECONDS * sample_rate)),
            damp_scale: 1.0,
            damp_scale_step: libm::expf(-1.0 / (0.01 * sample_rate)),
            mute_samples: 0,
            rested: true,
            detune_sign: 1.0,
            strike_brightness: 1.0,
            articulation_decay: 1.0,
            mechanical_noise: [0.0; 256],
            mechanical_noise_index: 0,
            mechanical_noise_remaining: 0,
            thunk_pending: false,
            thunk_remaining: 0,
            thunk_envelope: 0.0,
            thunk_envelope_decay: libm::expf(-1.0 / (0.007 * sample_rate)),
            thunk_phase: 0.0,
            thunk_frequency: 120.0,
            thunk_level: 0.0,
            tension_env: 0.0,
            tension_applied: 0.0,
            tension_decay: libm::expf(-1.0 / (0.06 * sample_rate)),
            tension_smooth: 1.0 - libm::expf(-1.0 / (0.004 * sample_rate)),
            tension_scale: 1.0,
            decay_scale: 1.0,
            body_decay_scale: 1.0,
            // Bypass coefficients (y = x) until a kit configures
            // its fixed filter.
            filter_coeffs: [1.0, 0.0, 0.0, 0.0, 0.0],
            filter_coeff_targets: [1.0, 0.0, 0.0, 0.0, 0.0],
            filter_state: [0.0; 4],
            slew: sr_alpha(0.002, sample_rate),
            excitation_lp_alpha: sr_alpha(0.25, sample_rate),
            string_mix: 0.45,
            loop_damp: 0.5,
            sleep_envelope: 0.0,
            quiet_samples: 0,
            thunk_osc: [0.0, 1.0],
            thunk_rotator: [0.0, 1.0],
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
        self.trigger_with_amplitude(
            parameters,
            gate_seconds,
            tune_semitones,
            mode_ratio_offset,
            1.0,
            1.0,
            Articulation::default(),
            random,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn trigger_with_amplitude(
        &mut self,
        parameters: Parameters,
        gate_seconds: f32,
        tune_semitones: f32,
        mode_ratio_offset: f32,
        amplitude_scale: f32,
        brightness_scale: f32,
        articulation: Articulation,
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
        if !amplitude_scale.is_finite() || !(0.0..=1.0).contains(&amplitude_scale) {
            return Err(Error::InvalidParameters);
        }
        if !brightness_scale.is_finite() || !(0.2..=1.6).contains(&brightness_scale) {
            return Err(Error::InvalidParameters);
        }
        let articulation = articulation.clamped();
        self.strike_brightness = (brightness_scale * articulation.brightness).clamp_f32(0.3, 1.6);
        self.articulation_decay = articulation.decay;
        self.tension_env = amplitude_scale * amplitude_scale * articulation.attack;

        // Per-hit irregularity is a kit trait: tuned metal is
        // precise, hand-played skin/wood varies hit to hit.
        let position_jitter = bounded_normal(random)? * 0.005 * parameters.jitter;
        let pitch_jitter = bounded_normal(random)? * 5.0 * parameters.jitter;
        let strength_jitter = bounded_normal(random)? * 0.06 * parameters.jitter;

        // Contact time in seconds, not samples: at the quarter-rate
        // hardware engine a fixed sample count made the mallet four
        // times softer than tuned. Hard hits contact briefly, soft
        // hits (strike and velocity) stay longer and darker.
        let contact_seconds = (0.000_12 + (1.0 - parameters.strike) * 0.000_48)
            * (1.15 - 0.30 * libm::sqrtf(amplitude_scale));
        let burst_length = libm::roundf(contact_seconds * self.sample_rate)
            .clamp_f32(2.0, MAX_BURST as f32) as usize;
        // Strike sets exciter hardness (burst length/color, some level);
        // velocity is a separate amplitude scale, so velocity 0 is silent
        // instead of the previous ~1/3-amplitude floor (review D-3).
        // Burst energy compensation: fewer, wider-spaced burst
        // samples at the quarter-rate hardware engine delivered
        // ~6-9 dB less level than full rate (measured solo peaks).
        let rate_compensation = libm::sqrtf(REFERENCE_SAMPLE_RATE / self.sample_rate).min(2.0);
        let amplitude = (0.045 + parameters.strike * 0.09)
            * (1.0 + strength_jitter)
            * amplitude_scale
            * articulation.attack
            * rate_compensation;
        let mut burst = [0.0; MAX_BURST];
        // Exciter shaping (sound batch 2026-12-18): the raw burst
        // used to be high-passed noise fed straight into the modal
        // bank, producing single-sample HF spikes (measured crest
        // factor 32 dB and sample-to-sample jumps larger than the
        // peak itself in the polyrhythm demo — heard as clipping
        // even though the kit output peaked at -18 dBFS and the
        // voice soft limiter was essentially inactive). Rings-like
        // exciters are filtered noise bursts: one-pole lowpass with
        // strike- and velocity-dependent brightness, energy
        // compensation so hardness changes color more than level,
        // plus a small direct component for attack definition.
        let brightness =
            (0.12 + parameters.strike * 0.42) * (0.55 + 0.45 * libm::sqrtf(amplitude_scale));
        let alpha_ref = (brightness * (0.7 + 0.3 * self.strike_brightness)).clamp_f32(0.05, 0.85);
        let alpha = sr_alpha(alpha_ref, self.sample_rate);
        let compensation = libm::sqrtf((2.0 - alpha_ref) / alpha_ref).min(2.4);
        let direct = parameters.strike * parameters.strike * 0.004;
        let mut lowpass = 0.0;
        // Attack floor (onset-noise batch 2026-12-19): at the
        // quarter-rate engine the burst is only 2-7 samples and
        // the old 2-sample floor let it replay through the KS
        // string as a near-step tick one period after the modal
        // onset, worst on the high voices. A 4-sample floor
        // (~0.17 ms at quarter rate; already exceeded at full
        // rate, where nothing changes) softens that emergence;
        // the modal path still speaks immediately.
        let nominal_attack_samples = ((burst_length / 4) as f32).max(2.0);
        let attack_samples = nominal_attack_samples
            .max(4.0)
            .min(burst_length as f32)
            .max(2.0);
        // Contact attack ramp: a mallet does not deliver full
        // force in the first sample.
        let ramp = |index: usize, length: f32| {
            if (index as f32) < length {
                let phase = core::f32::consts::FRAC_PI_2 * index as f32 / length;
                let sine = libm::sinf(phase);
                sine * sine
            } else {
                1.0
            }
        };
        // Keep burst energy (and solo level / sympathy send)
        // where it was: the longer ramp removes area where the
        // envelope is largest, so rescale by the exact energy
        // ratio against the nominal ramp for this burst.
        let mut energy_new = 0.0;
        let mut energy_nominal = 0.0;
        for (index, sample) in burst.iter_mut().take(burst_length).enumerate() {
            let noise = bounded_normal(random)?;
            let envelope = libm::expf(-5.0 * index as f32 / burst_length as f32);
            lowpass += alpha * (noise - lowpass);
            let raw = (lowpass * compensation + noise * direct) * envelope;
            let shaped = raw * ramp(index, attack_samples);
            let nominal = raw * ramp(index, nominal_attack_samples);
            energy_new += shaped * shaped;
            energy_nominal += nominal * nominal;
            *sample = shaped * amplitude;
        }
        if energy_new > 0.0 && energy_nominal > energy_new {
            let attack_compensation = libm::sqrtf(energy_nominal / energy_new).min(2.0);
            for sample in burst.iter_mut().take(burst_length) {
                *sample *= attack_compensation;
            }
        }

        self.configure(
            parameters,
            tune_semitones,
            mode_ratio_offset,
            position_jitter,
            pitch_jitter,
            true,
        );

        for (index, sample) in burst.iter().take(burst_length).enumerate() {
            let slot = (self.excitation_index + index) % EXCITER_QUEUE;
            self.excitation[slot] += sample;
        }
        // Mechanical noise layer (item 3): the sound of the hand /
        // stick itself, front-loaded and high-passed so it adds
        // physical contact without low-band energy. Level is
        // velocity-proportional and deliberately small (~0.01 peak
        // at full velocity against a ~0.1 solo-voice peak).
        let noise_length = ((self.sample_rate * 0.0025) as usize).clamp(16, 240);
        // Contact noise is a kit trait (Wood driest/loudest, Metal
        // quietest); the clamp scales with it but stays bounded so
        // the attack crest cannot run away. Onset-noise batch
        // 2026-12-19 (owner: slight noise at sounding on
        // hardware): host A/B (noise on/off, same seed) showed
        // this layer as a front-loaded 1-6 kHz puff whose first
        // sample stepped straight to full envelope -- no contact
        // ramp, unlike the exciter burst -- and whose level law
        // (sqrt of amplitude) made ghost notes relatively
        // noisier than the body. It now ramps in over ~0.35 ms,
        // sits ~4 dB lower, and follows amplitude^0.75 so the
        // noise/body ratio stays roughly constant with velocity.
        // The step also fed the upsampler's pre-ringing in the
        // silence before the note; the ramp removes that too.
        let noise_level =
            0.0040 * parameters.noise * libm::powf(amplitude_scale, 0.75) * articulation.attack;
        let noise_clamp = (0.0075 * parameters.noise).clamp_f32(0.003, 0.016);
        let mut noise_lp = 0.0;
        // Recursive envelope instead of expf per sample: a trigger
        // fills up to 256 noise samples inside the audio
        // interrupt, and 256 libm expf calls were a measurable
        // slice of the block budget on hardware.
        let envelope_step = libm::expf(-1.0 / (0.0007 * self.sample_rate));
        let mut envelope = 1.0;
        let noise_hp_alpha = sr_alpha(0.18, self.sample_rate);
        let noise_attack_samples = libm::roundf(0.000_35 * self.sample_rate).max(2.0);
        for index in 0..noise_length {
            let noise = bounded_normal(random)?;
            noise_lp += noise_hp_alpha * (noise - noise_lp);
            let attack = if (index as f32) < noise_attack_samples {
                let phase = core::f32::consts::FRAC_PI_2 * index as f32 / noise_attack_samples;
                let sine = libm::sinf(phase);
                sine * sine
            } else {
                1.0
            };
            self.mechanical_noise[index] =
                ((0.8 * (noise - noise_lp) + 0.35 * noise_lp) * envelope * attack * noise_level)
                    .clamp_f32(-noise_clamp, noise_clamp);
            envelope *= envelope_step;
        }
        self.mechanical_noise_index = 0;
        self.mechanical_noise_remaining = noise_length;
        self.thunk_pending = false;
        self.thunk_remaining = 0;
        self.thunk_level = 0.0035 * libm::sqrtf(amplitude_scale) * articulation.attack;
        // Re-triggers extend the gate (spec 4.3.1 energy addition): a
        // shorter new gate (e.g. after a tempo increase) must not cut
        // the ring an earlier hit already promised. An idle voice's
        // open-ended gate becomes the finite hit gate.
        let new_gate = libm::roundf(gate_seconds * self.sample_rate) as usize;
        self.gate_remaining = if self.gate_remaining == usize::MAX {
            new_gate
        } else {
            self.gate_remaining.max(new_gate)
        };
        self.idle = false;
        self.idle_config = None;
        if self.rested && gate_seconds > 0.0 {
            // State is at rest, so opening the gate instantly cannot
            // click; this keeps the attack of a hit after a mute intact.
            self.gain_phase = 1.0;
        }
        self.damp_scale = 1.0;
        self.mute_samples = 0;
        self.quiet_samples = 0;
        self.sleep_envelope = 1.0;
        self.rested = false;
        Ok(())
    }

    /// Configure pitch/decay/modes without striking, so an idle voice
    /// can ring sympathetically (spec 4.3.4). The gate is left open
    /// indefinitely: an untouched string is free to resonate. No-op
    /// while the voice is gated/muting (macro changes keep their
    /// trigger-time semantics for played voices) and when the
    /// parameters are unchanged since the last idle configuration, so
    /// the 1 kHz macro update stays cheap in the audio interrupt.
    pub(crate) fn configure_idle(
        &mut self,
        parameters: Parameters,
        tune_semitones: f32,
        mode_ratio_offset: f32,
    ) {
        if !self.idle || !parameters.is_valid() {
            return;
        }
        let config = (parameters, tune_semitones, mode_ratio_offset);
        if let Some((cached, cached_tune, cached_offset)) = self.idle_config {
            // Decay and Body are excluded: they act continuously via
            // `set_decay`/`set_body_amount`, which the caller applies
            // right after this, so a decay/body-only macro move does
            // not need the full reconfiguration either.
            // Tolerances, not exact equality: exact comparison
            // made any macro jitter that crossed the engine
            // deadband pay a full ~84-libm-call reconfiguration
            // per idle voice in the audio interrupt. The cache is
            // intentionally not refreshed on a tolerated match,
            // so slow travel accumulates against it and eventually
            // reconfigures.
            let close = |a: f32, b: f32| (a - b).abs() < 0.01;
            let unchanged = close(cached.size, parameters.size)
                && (cached.pitch_hz == parameters.pitch_hz
                    || (cached.pitch_hz > 0.0
                        && parameters.pitch_hz > 0.0
                        && (parameters.pitch_hz / cached.pitch_hz - 1.0).abs() < 0.003))
                && close(cached.material, parameters.material)
                && close(cached.strike, parameters.strike)
                && close(cached.strike_position, parameters.strike_position)
                && close(cached.glide, parameters.glide)
                && close(cached.ombak, parameters.ombak)
                && close(cached.stretch, parameters.stretch)
                && close(cached.damping, parameters.damping)
                && close(cached.harmonic, parameters.harmonic)
                && close(cached.noise, parameters.noise)
                && close(cached.jitter, parameters.jitter)
                && close(cached.tension, parameters.tension)
                && close(cached.decay_scale, parameters.decay_scale)
                && close(cached.body_decay_scale, parameters.body_decay_scale)
                && (cached.filter_cutoff_hz - parameters.filter_cutoff_hz).abs() < 1.0
                && close(cached.filter_q, parameters.filter_q)
                && close(cached.string_mix, parameters.string_mix)
                && (cached.body_base_hz - parameters.body_base_hz).abs() < 1.0
                && (cached_tune - tune_semitones).abs() < 0.05
                && close(cached_offset, mode_ratio_offset);
            if unchanged {
                return;
            }
        }
        self.idle_config = Some(config);
        self.strike_brightness = 1.0;
        self.articulation_decay = 1.0;
        #[cfg(test)]
        {
            self.idle_configure_count += 1;
        }
        self.configure(
            parameters,
            tune_semitones,
            mode_ratio_offset,
            0.0,
            0.0,
            false,
        );
        self.glide_remaining = 0;
        self.write_delay = self.target_delay;
        self.gate_remaining = usize::MAX;
        self.gain_phase = 1.0;
        self.damp_scale = 1.0;
        // `rested` is preserved: configuring coefficients on a
        // zeroed voice creates no sound, and clearing it here made
        // every idle voice run the full per-sample path forever
        // (the idle fast path in `next_sample` never engaged).
        // A voice with ringing sympathy state is not rested and
        // stays that way until its mute completes.
    }

    /// True while the voice is receptive (never struck, or hand mute
    /// completed): the kit engine applies kit/tuning changes to idle
    /// voices immediately and lets ringing voices ring out with the
    /// personality they were struck with (spec 4.4.5).
    pub(crate) fn is_idle(&self) -> bool {
        self.idle
    }

    /// True while the voice can receive sympathy: gate open
    /// (ringing under a hit gate) or idle (hand lifted). During
    /// the hand mute itself the voice is damped and deaf.
    pub(crate) fn is_receptive(&self) -> bool {
        self.gate_remaining > 0
    }

    #[cfg(test)]
    pub(crate) fn idle_configure_count(&self) -> usize {
        self.idle_configure_count
    }

    /// Apply parameters. With `strike_glide`, the pitch-glide
    /// trajectory of a strike is armed; without it (idle/continuous
    /// macro updates) the delay simply slews to the new target.
    /// Nothing jumps while the voice is ringing: delay, mode
    /// coefficients/gains, allpass, feedback, and body amount all
    /// slew toward their targets per sample (review D-7).
    fn configure(
        &mut self,
        parameters: Parameters,
        tune_semitones: f32,
        mode_ratio_offset: f32,
        position_jitter: f32,
        pitch_jitter_cents: f32,
        strike_glide: bool,
    ) {
        self.applied = Some((parameters, tune_semitones, mode_ratio_offset));
        let size_frequency = MAX_FREQUENCY
            * libm::expf(libm::logf(SIZE_MIN_FREQUENCY / MAX_FREQUENCY) * parameters.size);
        // Ombak: up to +-20 cents per voice (pair difference 40 cents,
        // about a 5 Hz beat at the kotekan pair's 232 Hz). The previous
        // +-2 cents maxed out at a 0.5 Hz beat, below perception for
        // this purpose; spec 6.6.2 leaves the final range to listening.
        let pitch_cents = pitch_jitter_cents + self.detune_sign * parameters.ombak * 20.0;
        // Phase 7: an explicit tuning pitch (tonic + scale degree,
        // computed by the kit engine) replaces the size-derived
        // fundamental; jitter/ombak/transpose still apply on top.
        let base_frequency = if parameters.pitch_hz > 0.0 {
            parameters.pitch_hz
        } else {
            size_frequency
        };
        let frequency =
            base_frequency * libm::expf(pitch_cents * LN_2 / 1200.0 + tune_semitones * LN_2 / 12.0);
        self.target_frequency = frequency.clamp_f32(MIN_FREQUENCY, self.sample_rate * 0.4);
        self.target_delay = delay_for_frequency(self.sample_rate, self.target_frequency);

        let base_decay = 0.08 + parameters.size * 0.45;
        let decay_multiplier = 0.30 + parameters.decay * 2.2;
        let material_decay = 1.2 - parameters.material * 0.4;
        // Kit decay scale: the absolute ring-time character under
        // the (also per-kit) Decay macro mapping.
        self.decay_base_seconds = base_decay * material_decay * parameters.decay_scale;
        let decay_seconds = self.decay_base_seconds * decay_multiplier * self.articulation_decay;
        self.tension_scale = parameters.tension;
        self.decay_scale = parameters.decay_scale;
        self.body_decay_scale = parameters.body_decay_scale;
        self.last_decay = parameters.decay;
        self.feedback_target = self.feedback_for_decay(parameters.decay);
        if self.rested {
            self.feedback = self.feedback_target;
        }

        self.glide_samples = (self.sample_rate * 0.02) as usize;
        self.glide_depth = parameters.glide * 0.03;
        self.glide_remaining = if strike_glide && parameters.glide > 0.0 {
            self.glide_samples
        } else {
            0
        };
        let initial_frequency = self.target_frequency * (1.0 + self.glide_depth);
        self.glide_initial_delay = delay_for_frequency(self.sample_rate, initial_frequency);
        if self.rested {
            // Silent string: snapping the read position cannot click
            // and keeps the strike glide's starting pitch exact.
            self.write_delay = self.glide_initial_delay;
        }

        self.string_mix = parameters.string_mix;
        // Loop averaging is the KS brightness control: metal/wood
        // (low material) keep more HF per circulation instead of
        // sine-ifying; high pitches damp more to avoid alias ring.
        self.loop_damp = if self.target_frequency > 500.0 {
            0.5
        } else {
            0.50 - 0.22 * (1.0 - parameters.material)
        };
        self.configure_modes(
            parameters,
            decay_seconds,
            position_jitter,
            mode_ratio_offset,
        );
        self.configure_body_modes(parameters, decay_seconds);
        // Pitch-tracked fixed filter: low voices darker, high
        // voices keep attack air; capped below the upsampling
        // image region at quarter rate.
        let tracked_cutoff = if parameters.filter_cutoff_hz > 0.0 {
            (parameters.filter_cutoff_hz
                * libm::powf(self.target_frequency / 220.0, 0.25).clamp_f32(0.75, 1.35))
            .min(7_800.0)
        } else {
            0.0
        };
        self.filter_coeff_targets =
            lowpass_coeffs(tracked_cutoff, parameters.filter_q, self.sample_rate);
        if self.rested {
            self.filter_coeffs = self.filter_coeff_targets;
            self.filter_state = [0.0; 4];
        }
        // Dispersion corner in Hz terms: the allpass coefficient
        // for a given corner moves toward 1 as sample rate falls.
        let dispersion_ref = 0.03 + parameters.material * 0.35;
        let dispersion = 1.0
            - libm::powf(
                1.0 - dispersion_ref,
                REFERENCE_SAMPLE_RATE / self.sample_rate,
            );
        self.allpass[0].slew = self.slew;
        self.allpass[1].slew = self.slew;
        self.allpass[0].target_coefficient = dispersion;
        self.allpass[1].target_coefficient = -dispersion * 0.55;
        if self.rested {
            self.allpass[0].coefficient = dispersion;
            self.allpass[1].coefficient = -dispersion * 0.55;
        }

        self.body_pitch_scale = low_body_scale(self.target_frequency);
        self.body_amount_target = parameters.body
            * self.body_pitch_scale
            * (0.72 + 0.28 * self.strike_brightness).clamp_f32(0.6, 1.1);
        self.low_trim_target = low_register_trim(self.target_frequency);
        if self.rested {
            self.body_amount = self.body_amount_target;
            self.low_trim = self.low_trim_target;
        }
        self.update_decay_compensation(decay_seconds);
    }

    /// Q compensation for continuous-drive injections (sympathy and
    /// external excitation). Both drive the modal bank continuously,
    /// whose steady-state gain grows with Q (~1/(1-r)); scaling by
    /// (1-r) keeps loop/excitation gain bounded and roughly
    /// decay-independent. This must track the *current* decay: it is
    /// refreshed from `set_decay` as well as `configure`, otherwise
    /// raising Decay while ringing raises modal Q without compensation
    /// and eats the sympathy loop's oscillation margin.
    ///
    /// The sympathy constant is set from measurement: batch 4 used
    /// 320 (loudest ring about 22 dB under the struck voice), but the
    /// batch 6.5 audit found the loop self-oscillating at Decay 0 /
    /// maximum Sympathy, a corner batch 4 had not measured. At 160
    /// the ring sits about 28 dB under the struck voice and the loop
    /// is stable across the decay range (host test).
    fn update_decay_compensation(&mut self, decay_seconds: f32) {
        let one_minus_r = 1.0 - libm::expf(-LN_1000 / (self.sample_rate * decay_seconds));
        self.sympathy_scale = 160.0 * one_minus_r;
        // The budget keeps sustained input bounded; scaling it
        // partly back up with the kit decay scale keeps percussive
        // bursts audible on long-ring kits (Metal), whose smaller
        // (1-r) would otherwise budget a burst to near-silence.
        // Sustained bound is re-measured in the kit tests.
        self.external_budget =
            EXTERNAL_BUDGET_COEF * one_minus_r * libm::powf(self.decay_scale, 1.6);
        // External-excitation budget leak: the resonator buildup time
        // constant, so the budget state tracks how much coherent
        // energy the modes have absorbed.
        let buildup_seconds = (decay_seconds / LN_1000).clamp_f32(0.002, 0.15);
        self.external_budget_leak = libm::expf(-1.0 / (buildup_seconds * self.sample_rate));
    }

    /// Advance the resonators by one sample. After the gate expires the
    /// voice is hand-muted (spec 4.3.3): the output fades over
    /// `MUTE_FADE_SECONDS` and the internal resonance is damped to rest,
    /// so re-triggering does not resurrect the old ring.
    /// True while the voice is at exact rest (state zeroed after
    /// hand mute, or never struck) with nothing queued to sound.
    pub(crate) fn is_rested(&self) -> bool {
        // `rested` implies the excitation queue is zero: every
        // path that queues excitation (strike, sympathy, external)
        // clears `rested`, and mute completion / reset zero the
        // queue before setting it.
        self.rested && self.thunk_remaining == 0 && self.mechanical_noise_remaining == 0
    }

    pub fn next_sample(&mut self) -> f32 {
        // Idle fast path: a rested voice with no queued excitation
        // is exactly silent, so skip the modal bank / string /
        // body / filter work. This matters on hardware: six idle
        // voices at 95.6 kHz otherwise cost nearly as much as six
        // ringing ones, and the audio ISR (priority above control)
        // can starve control/LED tasks before the first click
        // (observed 2026-12-18: solid USER LED, dead panel, DMA
        // looping unwritten buffer garbage). Slew states simply
        // pause while rested; configure() snaps them for a silent
        // voice, and any injection clears `rested` before the
        // next sample, so nothing audible is skipped.
        if self.is_rested() {
            // Keep the excitation queue phase advancing so a later
            // strike queues its burst at the same relative offset
            // as it would have without the fast path, and snap the
            // slew states to their targets (silent, so no click)
            // so a retrigger after a mute starts from the same
            // state as a fresh voice.
            self.excitation_index = (self.excitation_index + 1) % EXCITER_QUEUE;
            self.feedback = self.feedback_target;
            self.body_amount = self.body_amount_target;
            self.low_trim = self.low_trim_target;
            self.mode_gains = self.mode_gain_targets;
            self.filter_coeffs = self.filter_coeff_targets;
            self.write_delay = self.target_delay;
            self.glide_remaining = 0;
            self.tension_env = 0.0;
            self.tension_applied = 0.0;
            self.external_budget_state = 0.0;
            return 0.0;
        }
        // Desired delay follows the strike-glide trajectory; the
        // actual read position slews toward it with a bounded step
        // so a retrigger with changed Tune/glide never jumps the
        // read position and clicks (review D-7). The bound is
        // fractional (pitch-rate limited), with a floor for high
        // voices.
        let mut desired_delay = if self.glide_remaining > 0 {
            let fraction = self.glide_remaining as f32 / self.glide_samples.max(1) as f32;
            self.glide_remaining -= 1;
            self.target_delay + (self.glide_initial_delay - self.target_delay) * fraction
        } else {
            self.target_delay
        };
        // Tension modulation (item 8): a hard strike briefly pulls
        // the pitch sharp (up to ~16 cents at full amplitude) and
        // it settles as the tension envelope decays. Shortening
        // the delay can only raise pitch; the slew bound below
        // keeps the change click-free.
        // Smooth the applied tension so the pitch rise itself
        // never steps the delay line (glide smoothness).
        self.tension_applied += (self.tension_env - self.tension_applied) * self.tension_smooth;
        if self.tension_applied > 0.001 {
            // Membranes pull sharp far more than tuned metal
            // (kit tension multiplier; neutral 1.0 = 16 cents).
            let tension_cents = 16.0 * self.tension_scale * self.tension_applied;
            desired_delay *= 1.0 - tension_cents * 0.000_578;
        }
        let max_delay_step =
            (self.write_delay * 0.0005 * (REFERENCE_SAMPLE_RATE / self.sample_rate)).max(0.02);
        self.write_delay +=
            (desired_delay - self.write_delay).clamp_f32(-max_delay_step, max_delay_step);

        let gate_open = self.gate_remaining > 0;
        if self.gate_remaining == 1 {
            // Last gated sample: the hand lands next sample. Arm
            // the body thunk (item 3) so the mute speaks.
            self.thunk_pending = true;
        }
        if self.gate_remaining != usize::MAX {
            self.gate_remaining = self.gate_remaining.saturating_sub(1);
        }
        if !gate_open && self.thunk_pending {
            self.thunk_pending = false;
            self.thunk_remaining = (self.sample_rate * 0.04) as usize;
            self.thunk_envelope = 1.0;
            self.thunk_phase = 0.0;
            self.thunk_frequency = (self.target_frequency * 1.37).clamp_f32(120.0, 380.0);
            let step = TWO_PI * self.thunk_frequency / self.sample_rate;
            self.thunk_osc = [0.0, 1.0];
            self.thunk_rotator = [libm::sinf(step), libm::cosf(step)];
        }
        if gate_open {
            self.gain_phase = (self.gain_phase + self.gain_step).min(1.0);
        } else {
            self.gain_phase = (self.gain_phase - self.gain_step).max(0.0);
        }

        self.feedback += (self.feedback_target - self.feedback) * self.macro_smooth;
        self.body_amount += (self.body_amount_target - self.body_amount) * self.macro_smooth;
        self.low_trim += (self.low_trim_target - self.low_trim) * self.macro_smooth;
        self.external_budget_state *= self.external_budget_leak;
        if self.tension_env > 0.001 {
            // Amplitude-dependent decay (item 8): extra damping
            // proportional to tension, at most ~0.35/s of added
            // decay rate. It only removes energy.
            let factor = 1.0 - 0.35 * self.tension_env / self.sample_rate;
            for mode in self.modes.iter_mut() {
                mode.damp(factor);
            }
            for mode in self.body_modes.iter_mut() {
                mode.damp(factor);
            }
            self.tension_env *= self.tension_decay;
        } else {
            self.tension_env = 0.0;
        }

        let excitation = self.excitation[self.excitation_index];
        self.excitation[self.excitation_index] = 0.0;
        self.excitation_index = (self.excitation_index + 1) % EXCITER_QUEUE;
        let delayed = self.string.peek_interpolated(self.write_delay);
        let loop_sample = ((1.0 - self.loop_damp) * delayed
            + self.loop_damp * self.previous_delayed)
            * self.feedback
            * self.damp_scale;
        self.excitation_lp += self.excitation_lp_alpha * (excitation - self.excitation_lp);
        self.string
            .write(loop_sample + excitation + self.excitation_lp * 1.9);
        self.previous_delayed = delayed;

        if self.mode_gains != self.mode_gain_targets {
            for (gain, target) in self
                .mode_gains
                .iter_mut()
                .zip(self.mode_gain_targets.iter())
            {
                *gain += (*target - *gain) * self.slew;
            }
        }
        let mut modal = 0.0;
        for (mode, gain) in self.modes.iter_mut().zip(self.mode_gains.iter()) {
            if *gain != 0.0 {
                modal += mode.tick(excitation) * gain;
            }
        }
        let resonator = delayed * self.string_mix + modal * (1.0 - self.string_mix);
        let first_dispersion = self.allpass[0].tick(resonator);
        let dispersed_resonator = self.allpass[1].tick(first_dispersion);

        let body = self
            .body_modes
            .iter_mut()
            .zip(BODY_MODE_WEIGHTS.iter())
            .map(|(mode, weight)| mode.tick(dispersed_resonator) * weight)
            .sum::<f32>();
        // Mechanical strike noise joins before the fixed filter:
        // it is part of the kit's spectral fingerprint (Wood's
        // loud contact is dark, Metal's quiet one is bright), so
        // it must not bypass the kit lowpass. The gate-off thunk
        // stays after, as the sound of the hand itself.
        let mut unfiltered = dispersed_resonator + body * self.body_amount;
        if self.mechanical_noise_remaining > 0 {
            unfiltered += self.mechanical_noise[self.mechanical_noise_index];
            self.mechanical_noise_index += 1;
            self.mechanical_noise_remaining -= 1;
        }
        // Fixed per-kit lowpass: the kit's spectral fingerprint.
        // Coefficients slew (~5 ms) so kit switches glide instead
        // of clicking.
        if self.filter_coeffs != self.filter_coeff_targets {
            for (coeff, target) in self
                .filter_coeffs
                .iter_mut()
                .zip(self.filter_coeff_targets.iter())
            {
                *coeff += (*target - *coeff) * self.slew;
            }
        }
        let [b0, b1, b2, a1, a2] = self.filter_coeffs;
        let output = b0 * unfiltered + b1 * self.filter_state[0] + b2 * self.filter_state[1]
            - a1 * self.filter_state[2]
            - a2 * self.filter_state[3];
        self.filter_state[1] = self.filter_state[0];
        self.filter_state[0] = unfiltered;
        self.filter_state[3] = self.filter_state[2];
        self.filter_state[2] = output;

        if !gate_open {
            // Hand mute: damp every resonator toward rest. The string
            // feedback scale decays with a 10 ms time constant; modal,
            // body, and dispersion states shrink by `damp_factor` per
            // sample (-60 dB in MUTE_DAMP_SECONDS). Once fully damped,
            // zero the state exactly so nothing denormal or resurrectable
            // remains.
            self.damp_scale *= self.damp_scale_step;
            self.excitation_lp *= self.damp_factor;
            for mode in self.modes.iter_mut() {
                mode.damp(self.damp_factor);
            }
            for mode in self.body_modes.iter_mut() {
                mode.damp(self.damp_factor);
            }
            for allpass in self.allpass.iter_mut() {
                allpass.damp(self.damp_factor);
            }
            for state in self.filter_state.iter_mut() {
                *state *= self.damp_factor;
            }
            self.mute_samples += 1;
            if !self.rested
                && self.mute_samples as f32 >= (MUTE_DAMP_SECONDS * 1.5) * self.sample_rate
            {
                for mode in self.modes.iter_mut() {
                    mode.rest();
                }
                for mode in self.body_modes.iter_mut() {
                    mode.rest();
                }
                for allpass in self.allpass.iter_mut() {
                    allpass.rest();
                }
                self.previous_delayed = 0.0;
                self.excitation_lp = 0.0;
                self.excitation = [0.0; EXCITER_QUEUE];
                self.string.clear();
                self.filter_state = [0.0; 4];
                self.rested = true;
                // Hand mute complete: the hand lifts and the voice
                // becomes sympathy-receptive again (spec 4.3.4), at
                // the bounded sympathy level. State is exactly zero,
                // so reopening the gate here cannot click; without
                // this, sympathy only worked until each voice's first
                // strike and was absent in steady playing.
                self.idle = true;
                self.gate_remaining = usize::MAX;
                self.gain_phase = 1.0;
                self.damp_scale = 1.0;
            }
        }

        if !output.is_finite() || !delayed.is_finite() {
            // Defense in depth: a diverged voice (the kit-switch
            // coefficient-stall bug reached inf/NaN through here)
            // resets to rest instead of poisoning the kit output
            // and sympathy bus forever. The soft limiter alone
            // cannot do this: it maps inf to its ceiling and lets
            // NaN through.
            self.reset_state();
            return 0.0;
        }
        // Steady state is gain_phase == 1 (or 0 muted): skip the
        // per-sample sinf there; the fade itself still uses it.
        let gain = if self.gain_phase >= 1.0 {
            1.0
        } else if self.gain_phase <= 0.0 {
            0.0
        } else {
            libm::sinf(core::f32::consts::FRAC_PI_2 * self.gain_phase)
        };
        let mut result = soft_limit(output) * gain * gain * self.low_trim;
        // The thunk (item 3) sits outside the hand-mute gain:
        // it is the sound of the mute itself.
        if self.thunk_remaining > 0 {
            let envelope = self.thunk_envelope;
            self.thunk_envelope *= self.thunk_envelope_decay;
            // Recursive oscillator (was two sinf per sample);
            // second harmonic from the double-angle identity.
            let [sine, cosine] = self.thunk_osc;
            let [step_sine, step_cosine] = self.thunk_rotator;
            self.thunk_osc = [
                sine * step_cosine + cosine * step_sine,
                cosine * step_cosine - sine * step_sine,
            ];
            result += (sine + 0.20 * 2.0 * sine * cosine) * envelope * self.thunk_level * 1.7;
            self.thunk_remaining -= 1;
        }
        // Inaudible-voice sleep: sympathy injection can keep a
        // voice ringing below -80 dB indefinitely at full CPU
        // cost. After ~85 ms under the floor with nothing queued,
        // rest exactly (state zeroed, sympathy-receptive again).
        self.sleep_envelope = result.abs().max(self.sleep_envelope * 0.999);
        if self.sleep_envelope < 1.0e-4
            && self.thunk_remaining == 0
            && self.mechanical_noise_remaining == 0
            && self.tension_env <= 0.001
        {
            self.quiet_samples += 1;
            if self.quiet_samples as f32 > self.sample_rate * 0.085 {
                let idle_config = self.idle_config;
                self.reset_state();
                self.idle_config = idle_config;
                return 0.0;
            }
        } else {
            self.quiet_samples = 0;
        }
        result
    }

    /// Zero every resonator state and snap coefficients to their
    /// targets, returning the voice to idle sympathy reception.
    fn reset_state(&mut self) {
        for mode in self.modes.iter_mut() {
            mode.reset();
        }
        for mode in self.body_modes.iter_mut() {
            mode.reset();
        }
        for allpass in self.allpass.iter_mut() {
            allpass.reset();
        }
        self.string.clear();
        self.previous_delayed = 0.0;
        self.excitation = [0.0; EXCITER_QUEUE];
        self.excitation_lp = 0.0;
        self.filter_coeffs = self.filter_coeff_targets;
        self.filter_state = [0.0; 4];
        self.external_budget_state = 0.0;
        self.feedback = self.feedback_target;
        self.body_amount = self.body_amount_target;
        self.low_trim = self.low_trim_target;
        self.gate_remaining = usize::MAX;
        self.idle = true;
        self.idle_config = None;
        self.gain_phase = 1.0;
        self.damp_scale = 1.0;
        self.mute_samples = 0;
        self.rested = true;
        self.mechanical_noise_remaining = 0;
        self.thunk_pending = false;
        self.thunk_remaining = 0;
        self.thunk_level = 0.0;
        self.tension_env = 0.0;
        self.tension_applied = 0.0;
        self.sleep_envelope = 0.0;
        self.quiet_samples = 0;
    }

    pub fn process(&mut self, output: &mut [f32]) {
        for sample in output {
            *sample = self.next_sample();
        }
    }

    pub(crate) fn inject_sympathy(&mut self, sample: f32) {
        if !sample.is_finite() {
            return;
        }
        // Clamp is a safety net against loop-gain surprises, not the
        // level-setting mechanism (that is `sympathy_scale`).
        let injection = (sample * self.sympathy_scale).clamp_f32(-0.05, 0.05);
        // Below audibility, do not wake a rested voice: waking all
        // six voices on bus noise defeats the idle fast path and
        // can saturate the audio ISR (2026-12-18 hardware).
        if injection.abs() < 5.0e-7 {
            return;
        }
        self.rested = false;
        self.excitation[self.excitation_index] += injection;
    }

    /// External excitation (BURST INPUT). Percussive input passes at
    /// `EXTERNAL_BASE_GAIN`; once the leaky injected-energy budget is
    /// spent, further excitation is scaled down so a sustained
    /// resonant tone settles to a bounded ring instead of clipping
    /// the modal bank (see `EXTERNAL_BUDGET`).
    pub(crate) fn inject_external(&mut self, sample: f32) {
        if !sample.is_finite() {
            return;
        }
        let mut injection = sample.clamp_f32(-1.0, 1.0) * EXTERNAL_BASE_GAIN;
        if self.external_budget_state > self.external_budget {
            injection *= self.external_budget / self.external_budget_state;
        }
        self.external_budget_state += injection.abs();
        if injection.abs() < 2.0e-6 {
            return;
        }
        self.rested = false;
        self.excitation[self.excitation_index] += injection;
    }

    fn feedback_for_decay(&self, decay: f32) -> f32 {
        let decay_seconds = self.decay_base_seconds * (0.30 + decay * 2.2);
        libm::expf(-LN_1000 / (decay_seconds * self.target_frequency).max(0.001))
            .clamp_f32(0.0, 0.999_99)
    }

    /// Continuous Decay macro (review D-4): retargets the string feedback
    /// (smoothed per sample in `next_sample`) and moves the modal/body
    /// pole radii of a ringing voice. State is preserved, so the decay
    /// rate changes without a click; feedback-only would be inaudible
    /// because the tail is modal-dominated.
    pub(crate) fn set_decay(&mut self, decay: f32) {
        if !decay.is_finite() {
            return;
        }
        let decay = decay.clamp_f32(0.0, 1.0);
        if (decay - self.last_decay).abs() < 0.001 {
            return;
        }
        self.last_decay = decay;
        self.feedback_target = self.feedback_for_decay(decay);
        let decay_seconds =
            self.decay_base_seconds * (0.30 + decay * 2.2) * self.articulation_decay;
        for ((mode, frequency), factor) in self
            .modes
            .iter_mut()
            .zip(self.mode_frequencies.iter())
            .zip(self.mode_decay_factors.iter())
        {
            if *frequency > 0.0 {
                mode.configure_impulse_normalized(
                    *frequency,
                    decay_seconds * factor,
                    self.sample_rate,
                    MODAL_PEAK,
                );
            }
        }
        let body_decay =
            ((0.07 + decay_seconds * 0.12) * self.body_decay_scale).clamp_f32(0.03, 0.45);
        for (mode, frequency) in self.body_modes.iter_mut().zip(self.body_frequencies.iter()) {
            if *frequency > 0.0 {
                mode.configure_peak_normalized(
                    *frequency,
                    body_decay,
                    self.sample_rate,
                    BODY_PEAK_GAIN,
                );
            }
        }
        // Sympathy/external Q compensation tracks the new decay, or
        // raising Decay mid-ring would raise modal Q uncompensated.
        self.update_decay_compensation(decay_seconds);
    }

    /// Continuous Body macro (review D-4): retargets the body amount of
    /// a ringing voice, smoothed per sample in `next_sample`.
    pub(crate) fn set_body_amount(&mut self, body: f32) {
        if body.is_finite() {
            self.body_amount_target = body.clamp_f32(0.0, 1.0) * self.body_pitch_scale;
        }
    }

    /// Continuous macros (review D-4 remainder): Tune, Material,
    /// Strike, and Ombak act on a ringing voice, not only at the
    /// next trigger. Tune bends the string/modal pitch (delay and
    /// coefficients slew per sample, so it glides instead of
    /// clicking); Material moves mode ratios, dispersion, and the
    /// decay base; Strike rebalances mode coupling gains. Decay and
    /// Body keep their dedicated continuous paths.
    ///
    /// Cost control (batch 6.5 lesson): reconfiguration runs
    /// transcendentals, so it only happens when a relevant macro
    /// moved past a deadband since the last applied values; the
    /// 1 kHz macro update with a still knob is a comparison only.
    pub(crate) fn set_continuous_macros(
        &mut self,
        parameters: Parameters,
        tune_semitones: f32,
        mode_ratio_offset: f32,
    ) {
        if !parameters.is_valid() || !tune_semitones.is_finite() {
            return;
        }
        if self.idle {
            self.configure_idle(parameters, tune_semitones, mode_ratio_offset);
            self.set_decay(parameters.decay);
            self.set_body_amount(parameters.body);
            return;
        }
        self.set_decay(parameters.decay);
        self.set_body_amount(parameters.body);
        let Some((applied, applied_tune, applied_offset)) = self.applied else {
            return;
        };
        // Pitch deadband is relative (~5 cents, matching the Tune
        // deadband below) so continuous Tune bends glide instead of
        // reconfiguring on every control tick.
        let pitch_changed = match (parameters.pitch_hz, applied.pitch_hz) {
            (0.0, 0.0) => false,
            (new, old) if new > 0.0 && old > 0.0 => (new / old - 1.0).abs() >= 0.003,
            _ => true,
        };
        let changed = pitch_changed
            || (parameters.size - applied.size).abs() >= 0.01
            || (parameters.material - applied.material).abs() >= 0.01
            || (parameters.strike - applied.strike).abs() >= 0.01
            || (parameters.strike_position - applied.strike_position).abs() >= 0.01
            || (parameters.glide - applied.glide).abs() >= 0.01
            || (parameters.ombak - applied.ombak).abs() >= 0.01
            || (parameters.stretch - applied.stretch).abs() >= 0.01
            || (parameters.damping - applied.damping).abs() >= 0.01
            || (parameters.harmonic - applied.harmonic).abs() >= 0.01
            || (parameters.decay_scale - applied.decay_scale).abs() >= 0.01
            || (parameters.body_decay_scale - applied.body_decay_scale).abs() >= 0.01
            || (parameters.filter_cutoff_hz - applied.filter_cutoff_hz).abs() >= 1.0
            || (parameters.filter_q - applied.filter_q).abs() >= 0.01
            || (tune_semitones - applied_tune).abs() >= 0.05
            || (mode_ratio_offset - applied_offset).abs() >= 0.01;
        if changed {
            self.configure(
                parameters,
                tune_semitones,
                mode_ratio_offset,
                0.0,
                0.0,
                false,
            );
        }
    }

    fn configure_modes(
        &mut self,
        parameters: Parameters,
        decay_seconds: f32,
        position_jitter: f32,
        mode_ratio_offset: f32,
    ) {
        // Excitation position (item 7): the Strike axis moves the
        // strike point from near the edge (0.06 of the length) to
        // near the centre (0.46). Mode gains below get comb
        // notches where sin(n*pi*p) vanishes.
        let strike_position =
            (0.06 + parameters.strike_position * 0.40 + position_jitter).clamp_f32(0.04, 0.48);
        for index in 0..MODES {
            let metal_ratio = METAL_MODE_RATIOS
                .get(index)
                .copied()
                .unwrap_or(MEMBRANE_MODE_RATIOS[index]);
            let membrane_ratio = MEMBRANE_MODE_RATIOS[index];
            // Per-voice individuality must not detune the
            // fundamental against the KS string (additive offset
            // put it up to ~253 cents sharp: two wrong pitches
            // beating, heard as cheap synth). Offset scales with
            // distance from the fundamental instead.
            let blended_ratio = metal_ratio + (membrane_ratio - metal_ratio) * parameters.material;
            let nominal_ratio = (blended_ratio
                + mode_ratio_offset * (blended_ratio - 1.0).max(0.0) * 0.20)
                .max(0.25);
            // Harmonic blend (kit character): Tabla's partials sit
            // near the integer series and sing a clear pitch;
            // Metal/Wood keep the nominal inharmonic ratios.
            let base_ratio =
                nominal_ratio + ((index + 1) as f32 - nominal_ratio) * parameters.harmonic;
            // Inharmonic stretching (stiffness): partials sit
            // progressively sharp of the nominal ratio, more so
            // with Material. At material 0.5 the top metal partial
            // (8.93) moves ~+4% (~70 cents) — the raw, slightly
            // clangorous spacing of a stiff bar/plate rather than a
            // tidy synth ratio table. The kit stretch multiplier
            // widens (Metal) or nearly removes (Tabla) this.
            let stretch = 1.0 + (0.008 + parameters.material * 0.024) * parameters.stretch;
            let ratio = libm::powf(base_ratio, stretch);
            let frequency = self.target_frequency * ratio;
            self.mode_frequencies[index] = frequency;
            // Frequency-dependent damping: the fundamental keeps
            // the full decay time; higher partials die faster
            // (top metal partial ~0.3x), so the tail darkens as it
            // rings instead of holding a static spectrum.
            let damping = (0.7 + parameters.material * 0.6) * parameters.damping;
            let mut decay_factor =
                1.0 / (1.0 + damping * 0.55 * libm::powf((ratio - 1.0).max(0.0), 0.7));
            // Velocity brightness (item 6): high modes live longer
            // on hard hits and die sooner on soft ones, so a weak
            // hit is rounder rather than merely quieter. The
            // fundamental is untouched.
            if index > 0 {
                decay_factor *= (0.55 + 0.45 * self.strike_brightness).clamp_f32(0.6, 1.15);
            }
            self.mode_decay_factors[index] = decay_factor;
            self.modes[index].configure_impulse_normalized(
                frequency,
                decay_seconds * decay_factor,
                self.sample_rate,
                MODAL_PEAK,
            );

            let material_presence = if index < METAL_MODE_RATIOS.len() {
                1.0
            } else {
                0.30 + 0.70 * parameters.material
            };
            // Fade modes approaching the engine Nyquist instead of
            // letting them pile onto the clamp frequency and alias
            // (quarter-rate hardware: images above ~7.5 kHz).
            // Squared (round 11): partials in the fade band are
            // suppressed more strongly, reducing quarter-rate
            // alias/image harshness; below the band unchanged.
            let nyquist_fade_linear = ((self.sample_rate * 0.42 - frequency)
                / (self.sample_rate * 0.15))
                .clamp_f32(0.0, 1.0);
            let nyquist_fade = nyquist_fade_linear * nyquist_fade_linear;
            // Comb notch from strike position: mode n is not
            // excited when the strike point sits on its node.
            // Floored at 0.30 so no partial vanishes entirely
            // (real membranes/bars are not ideal), and lightly
            // normalized so position changes colour more than level.
            let comb = libm::fabsf(libm::sinf(
                core::f32::consts::PI * (index + 1) as f32 * strike_position,
            ));
            let strike_coupling = (0.30 + 0.70 * comb) / (0.82 + 0.18 * parameters.strike_position);
            // Fundamental-mode trim in the low register: the 55 Hz
            // fundamental otherwise dominates the spectrum (~97% of
            // hit energy in the 40-70 Hz band, measured), so the
            // partials that define pitch/attack are masked. Scaling
            // only mode 0 below the reference pitch rebalances
            // toward the partials without thinning mid/high voices.
            let fundamental_trim = if index == 0 {
                0.55 + 0.45 * (self.target_frequency / LOW_TRIM_REFERENCE_HZ).clamp_f32(0.0, 1.0)
            } else {
                1.0
            };
            self.mode_gain_targets[index] = MODE_WEIGHTS[index]
                * material_presence
                * strike_coupling
                * fundamental_trim
                * nyquist_fade;
            if self.modes[index].y1 == 0.0 && self.modes[index].y2 == 0.0 {
                self.mode_gains[index] = self.mode_gain_targets[index];
            }
        }
    }

    fn configure_body_modes(&mut self, parameters: Parameters, decay_seconds: f32) {
        let body_decay =
            ((0.045 + decay_seconds * 0.08) * self.body_decay_scale).clamp_f32(0.03, 0.45);
        // Shell resonance from instrument size, not pitch: a shell
        // does not retune with every scale degree. Largest size
        // sits at the kit's body base; smaller instruments rise.
        let shell_base = parameters.body_base_hz * (1.0 + (1.0 - parameters.size) * 1.4);
        for ((mode, stored), ratio) in self
            .body_modes
            .iter_mut()
            .zip(self.body_frequencies.iter_mut())
            .zip(BODY_MODE_RATIOS.iter())
        {
            *stored = shell_base * ratio;
            mode.configure_peak_normalized(*stored, body_decay, self.sample_rate, BODY_PEAK_GAIN);
        }
    }
}

/// RBJ lowpass biquad coefficients [b0, b1, b2, a1, a2] for the
/// fixed per-kit filter. Cutoff 0 (or at/above Nyquist headroom)
/// is bypass. Computed at configure time only.
fn lowpass_coeffs(cutoff_hz: f32, q: f32, sample_rate: f32) -> [f32; 5] {
    if cutoff_hz <= 0.0 || cutoff_hz >= sample_rate * 0.45 {
        return [1.0, 0.0, 0.0, 0.0, 0.0];
    }
    let omega = TWO_PI * cutoff_hz / sample_rate;
    let alpha = libm::sinf(omega) / (2.0 * q);
    let cos = libm::cosf(omega);
    let a0 = 1.0 + alpha;
    [
        (1.0 - cos) * 0.5 / a0,
        (1.0 - cos) / a0,
        (1.0 - cos) * 0.5 / a0,
        -2.0 * cos / a0,
        (1.0 - alpha) / a0,
    ]
}

/// Voice soft limiter: identity below the knee, then a rational
/// curve approaching the ceiling with unit slope at the knee
/// (C1 continuous, like the kit output limiter). Round 11
/// distortion hunt: the previous cubic was discontinuous at its
/// 0.25 identity boundary -- identity returned 0.25 while the
/// cubic just above returned ~0.239, a ~4% downward step every
/// time a voice waveform crossed the boundary, i.e. a small
/// click/harmonic spray on loud hits at moderate level. The
/// ceiling matches the old cubic asymptote (2/3 * threshold).
fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.25;
    let ceiling = VOICE_SOFT_LIMIT * (2.0 / 3.0);
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        sample
    } else {
        let excess = (magnitude - KNEE) / (ceiling - KNEE);
        let limited = KNEE + (ceiling - KNEE) * (excess / (1.0 + excess));
        if sample < 0.0 {
            -limited
        } else {
            limited
        }
    }
}

fn bounded_normal(random: &mut impl Random) -> Result<f32, Error> {
    // `Random::normal` is uniform [0, 1); convert to zero-mean
    // with unit-ish variance (uniform scaled by sqrt(3)).
    let value = random.normal();
    if value.is_finite() {
        Ok(((value * 2.0 - 1.0) * 1.732).clamp_f32(-3.0, 3.0))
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
    delay.clamp_f32(2.0, (MAX_DELAY_SAMPLES - 2) as f32)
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
            value
        }
    }

    /// Round 11: the voice limiter must be continuous and
    /// monotone (the old cubic stepped down ~4% at 0.25).
    #[test]
    fn voice_soft_limit_is_continuous_and_monotone() {
        let mut previous = soft_limit(-2.0);
        let mut x = -2.0f32;
        while x < 2.0 {
            x += 0.0005;
            let y = soft_limit(x);
            assert!(y >= previous, "non-monotone at {x}: {previous} -> {y}");
            assert!(
                (y - previous).abs() <= 0.001,
                "discontinuity at {x}: {previous} -> {y}"
            );
            previous = y;
        }
        assert_eq!(soft_limit(0.25), 0.25);
        assert!(soft_limit(10.0) < VOICE_SOFT_LIMIT * (2.0 / 3.0));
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
    fn modal_coefficient_slew_reaches_target_without_crossing_stability() {
        // Regression (kit-switch NaN, 2026-12-18): slewing a 55 Hz
        // mode from Metal decay (0.455 s) to Wood decay (0.228 s) at
        // 95,586 Hz stalled in f32 quantization at coefficient
        // 1.999384 > 1 + radius^2 = 1.999381, putting a pole outside
        // the unit circle; the state then grew to inf/NaN. The pair
        // must snap to target together and keep a positive margin
        // at every sample of the transition.
        let sample_rate = 95_586.0;
        let mut mode = ModalMode::new();
        mode.configure_impulse_normalized(55.0, 0.455, sample_rate, MODAL_PEAK);
        // Excite so the state is nonzero (no snap-on-configure).
        mode.tick(1.0);
        mode.configure_impulse_normalized(55.0, 0.228, sample_rate, MODAL_PEAK);
        let mut peak = 0.0f32;
        for index in 0..sample_rate as usize {
            let output = mode.tick(0.0);
            assert!(output.is_finite());
            assert!(
                mode.coefficient < 1.0 + mode.radius_squared,
                "pole outside unit circle: coefficient={} radius_squared={}",
                mode.coefficient,
                mode.radius_squared
            );
            // Impulse peak is ~0.37; by the second half-second the
            // ring must have decayed away, not grown.
            if index >= sample_rate as usize / 2 {
                peak = peak.max(output.abs());
            }
        }
        assert_eq!(mode.coefficient, mode.target_coefficient);
        assert_eq!(mode.radius_squared, mode.target_radius_squared);
        assert!(peak < 0.01, "mode state grew instead of decaying: {peak}");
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
            ..Parameters::default()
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
        let mut random_a = TestRandom::new(13);
        let mut random_b = TestRandom::new(13);
        uninterrupted
            .trigger(parameters, 1.0, &mut random_a)
            .unwrap();
        retriggered.trigger(parameters, 1.0, &mut random_b).unwrap();
        for _ in 0..2_048 {
            uninterrupted.next_sample();
            retriggered.next_sample();
        }
        retriggered.trigger(parameters, 1.0, &mut random_b).unwrap();

        let mut baseline_energy = 0.0;
        let mut retrigger_energy = 0.0;
        for _ in 0..8192 {
            let baseline = uninterrupted.next_sample();
            let retrigger = retriggered.next_sample();
            baseline_energy += baseline * baseline;
            retrigger_energy += retrigger * retrigger;
        }
        assert!(
            retrigger_energy > baseline_energy * 1.05,
            "retrigger energy={retrigger_energy}, baseline={baseline_energy}"
        );
    }

    #[test]
    fn mechanical_noise_scales_with_velocity_and_thunk_is_small() {
        // Item 3: strike noise in the first 3 ms grows with
        // amplitude; gate-off thunk peaks small, low, and decays.
        let render = |amplitude: f32, gate: f32| {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(3);
            voice
                .trigger_with_amplitude(
                    Parameters::default(),
                    gate,
                    0.0,
                    0.0,
                    amplitude,
                    1.0,
                    Articulation::default(),
                    &mut random,
                )
                .unwrap();
            let mut output = std::vec![0.0f32; 48_000];
            voice.process(&mut output);
            output
        };
        let quiet = render(0.05, 1.0);
        let loud = render(1.0, 1.0);
        let peak = |window: &[f32]| window.iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(
            peak(&loud[..144]) > peak(&quiet[..144]) * 1.5,
            "strike noise loud {} quiet {}",
            peak(&loud[..144]),
            peak(&quiet[..144])
        );
        let muted = render(1.0, 0.02);
        let gate_end = 960;
        let thunk_peak = peak(&muted[gate_end + 480..gate_end + 2_400]);
        assert!(
            (0.0005..0.004).contains(&thunk_peak),
            "thunk peak {thunk_peak}"
        );
        assert!(
            muted[gate_end + 4_800..].iter().all(|s| *s == 0.0),
            "thunk must decay to exact rest"
        );
    }

    #[test]
    fn mechanical_noise_onset_is_ramped_not_a_step() {
        // Onset-noise batch 2026-12-19: the mechanical layer used
        // to start at full envelope on sample 0. Same-seed A/B
        // (noise on/off; draw count unchanged) isolates the
        // layer: its first sample must be ~0 and its onset slope
        // bounded, while the contact body stays audible.
        let render = |noise: f32| {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(7);
            voice
                .trigger_with_amplitude(
                    Parameters {
                        noise,
                        ..Parameters::default()
                    },
                    1.0,
                    0.0,
                    0.0,
                    1.0,
                    1.0,
                    Articulation::default(),
                    &mut random,
                )
                .unwrap();
            let mut output = std::vec![0.0f32; 4_800];
            voice.process(&mut output);
            output
        };
        let on = render(1.28);
        let off = render(0.0);
        let diff: Vec<f32> = on.iter().zip(&off).map(|(a, b)| a - b).collect();
        assert!(
            diff[0].abs() < 1e-6,
            "mechanical noise first sample steps: {}",
            diff[0]
        );
        let max_delta = diff[..144]
            .windows(2)
            .fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(max_delta < 0.005, "mechanical onset delta {max_delta}");
        let peak = diff[..240].iter().fold(0.0f32, |p, s| p.max(s.abs()));
        assert!(peak > 0.0005, "contact noise inaudible: peak {peak}");
    }

    #[test]
    fn excitation_position_moves_comb_notches() {
        // Item 7: strike position changes relative mode gains;
        // some mode is notched at one extreme vs the other.
        let gains = |position: f32| {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(3);
            voice
                .trigger(
                    Parameters {
                        strike_position: position,
                        ..Parameters::default()
                    },
                    1.0,
                    &mut random,
                )
                .unwrap();
            voice.mode_gain_targets
        };
        let edge = gains(0.0);
        let centre = gains(1.0);
        let mut max_ratio = 0.0f32;
        let mut min_ratio = f32::MAX;
        for (e, c) in edge.iter().zip(centre.iter()) {
            if *c > 1e-6 {
                max_ratio = max_ratio.max(e / c);
                min_ratio = min_ratio.min(e / c);
            }
        }
        assert!(
            max_ratio > 1.3 && min_ratio < 0.8,
            "comb movement max {max_ratio} min {min_ratio}"
        );
    }

    #[test]
    fn tension_modulation_settles_and_stays_bounded() {
        // Item 8: tension envelope decays to zero, delay returns
        // to target, output finite throughout.
        let mut voice = voice::<6>();
        let mut random = TestRandom::new(3);
        voice
            .trigger(
                Parameters {
                    decay: 1.0,
                    ..Parameters::default()
                },
                2.0,
                &mut random,
            )
            .unwrap();
        assert!(voice.tension_env > 0.9);
        for _ in 0..48_000 {
            assert!(voice.next_sample().is_finite());
        }
        assert_eq!(voice.tension_env, 0.0);
        assert!(
            (voice.write_delay - voice.target_delay).abs() < 0.05,
            "delay {} target {}",
            voice.write_delay,
            voice.target_delay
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
            let expected =
                MAX_FREQUENCY * libm::expf(libm::logf(SIZE_MIN_FREQUENCY / MAX_FREQUENCY) * size);
            // Goertzel scan around the expected fundamental. The metrics
            // autocorrelation estimator used here before now locks onto a
            // multiple of the period, because the modal bank (batch 4 gain
            // normalization) makes inharmonic partials audible.
            let steady = &output[steady_start..];
            let magnitude = |cents: f32| {
                let frequency = expected * libm::expf(cents * LN_2 / 1200.0);
                let omega = 2.0 * core::f64::consts::PI * f64::from(frequency) / 48_000.0;
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (index, sample) in steady.iter().enumerate() {
                    let phase = omega * index as f64;
                    re += f64::from(*sample) * phase.cos();
                    im -= f64::from(*sample) * phase.sin();
                }
                re * re + im * im
            };
            let mut best_cents: i32 = 0;
            let mut best_magnitude = 0.0f64;
            for cents in -30..=30 {
                let value = magnitude(cents as f32);
                if value > best_magnitude {
                    best_magnitude = value;
                    best_cents = cents;
                }
            }
            assert!(
                best_cents.abs() <= 5,
                "size={size}, expected={expected} Hz, spectral peak at {best_cents} cents"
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
        assert!((cents - 40.0).abs() < 0.1, "pair offset={cents} cents");
    }

    #[test]
    fn output_is_repeatable_for_the_same_seed() {
        let parameters = Parameters::default();
        let first = render::<6>(parameters, 0.4, 99, 20_000);
        let second = render::<6>(parameters, 0.4, 99, 20_000);
        assert_eq!(first, second);
    }

    #[test]
    fn gate_off_hand_mutes_without_click_and_reaches_rest() {
        // Batch 4 (review D-1): gate expiry used to zero the output in one
        // sample (click) while resonance kept running inaudibly. Now the
        // output fades over 3 ms and the resonance is damped to rest.
        let parameters = Parameters {
            size: 0.48,
            material: 0.32,
            strike: 0.72,
            decay: 1.0,
            body: 0.5,
            glide: 0.0,
            ombak: 0.0,
            ..Parameters::default()
        };
        for gate_seconds in [0.005, 0.015, 0.03, 0.05] {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(11);
            voice
                .trigger(parameters, gate_seconds, &mut random)
                .unwrap();
            let mut output = std::vec![0.0; 48_000];
            voice.process(&mut output);
            let gate_end = (gate_seconds * 48_000.0) as usize;
            let max_delta = |window: &[f32]| {
                window
                    .windows(2)
                    .map(|pair| (pair[1] - pair[0]).abs())
                    .fold(0.0f32, f32::max)
            };
            let before = max_delta(&output[gate_end.saturating_sub(240)..gate_end]);
            let during = max_delta(&output[gate_end..gate_end + 480]);
            assert!(
                during <= before,
                "gate={gate_seconds}: fade slope {during} exceeds signal slope {before}"
            );
            let tail_peak = output[gate_end + 480..gate_end + 4_800]
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            // Item 3: the hand mute now ends in an intentional
            // short body thunk (peak ~0.003), not pure silence;
            // it must stay small and be gone by 100 ms (exact
            // rest asserted below).
            assert!(
                tail_peak < 0.004,
                "gate={gate_seconds}: tail peak after mute {tail_peak}"
            );
            assert!(
                output[gate_end + 4_800..]
                    .iter()
                    .all(|sample| *sample == 0.0),
                "gate={gate_seconds}: muted voice not exactly at rest"
            );
        }
    }

    #[test]
    fn retrigger_after_mute_does_not_resurrect_old_resonance() {
        // After a hand mute completes, the voice is at exact rest: a new
        // hit with the same seed renders bit-identically to a fresh voice.
        let parameters = Parameters {
            decay: 1.0,
            body: 1.0,
            ..Parameters::default()
        };
        let mut muted = voice::<6>();
        let mut random = TestRandom::new(5);
        muted.trigger(parameters, 0.02, &mut random).unwrap();
        let mut sink = std::vec![0.0; 24_000];
        muted.process(&mut sink);
        let mut random = TestRandom::new(5);
        muted.trigger(parameters, 1.0, &mut random).unwrap();
        let mut after_mute = std::vec![0.0; 24_000];
        muted.process(&mut after_mute);

        let mut fresh = voice::<6>();
        let mut random = TestRandom::new(5);
        fresh.trigger(parameters, 1.0, &mut random).unwrap();
        let mut fresh_output = std::vec![0.0; 24_000];
        fresh.process(&mut fresh_output);

        assert_eq!(after_mute, fresh_output);
    }

    #[test]
    fn retrigger_during_mute_fade_is_click_free() {
        let parameters = Parameters::default();
        let mut muted_voice = voice::<6>();
        let mut random = TestRandom::new(11);
        muted_voice.trigger(parameters, 0.015, &mut random).unwrap();
        let mut output = std::vec![0.0; 720 + 48];
        muted_voice.process(&mut output);
        muted_voice.trigger(parameters, 1.0, &mut random).unwrap();
        let mut after = std::vec![0.0; 4_800];
        muted_voice.process(&mut after);
        let max_delta = |samples: &[f32]| {
            samples
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0f32, f32::max)
        };
        // The burst transient itself has steep slopes; the fade must not
        // add slope beyond what a fresh hit produces.
        let mut fresh = voice::<6>();
        let mut fresh_random = TestRandom::new(11);
        fresh.trigger(parameters, 1.0, &mut fresh_random).unwrap();
        let mut fresh_output = std::vec![0.0; 4_800];
        fresh.process(&mut fresh_output);
        assert!(
            max_delta(&after) <= max_delta(&fresh_output) * 1.5,
            "retrigger slope {} vs fresh {}",
            max_delta(&after),
            max_delta(&fresh_output)
        );
        assert!(after.iter().any(|sample| sample.abs() > 0.001));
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
        let target_delay = voice.target_delay;
        assert!(voice.write_delay < target_delay, "glide starts sharp");

        let mut previous = voice.write_delay;
        for _ in 0..glide_samples + 4_800 {
            voice.next_sample();
            // The read position never jumps: per-sample movement is
            // bounded by the fractional slew limit.
            assert!(
                (voice.write_delay - previous).abs() <= (previous * 0.0005).max(0.02) + 1e-6,
                "delay jumped {previous} -> {}",
                voice.write_delay
            );
            previous = voice.write_delay;
        }
        assert_eq!(voice.glide_remaining, 0);
        // Item 8 tension modulation still holds the delay
        // slightly short at this point (pitch settling from the
        // strike); it must be close and on the sharp side.
        assert!(
            voice.write_delay < target_delay && (voice.write_delay - target_delay).abs() < 0.6,
            "write_delay {} vs target {target_delay}",
            voice.write_delay
        );
    }

    #[test]
    fn retrigger_with_changed_macros_does_not_click() {
        // Review D-7 / batch 6.5 audit: retriggering while macros had
        // moved jumped write_delay and snapped body/feedback, with a
        // sample-to-sample delta ~12x the same-macro retrigger.
        let measure = |second: Parameters, second_tune: f32| {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(7);
            voice
                .trigger(Parameters::default(), 2.0, &mut random)
                .unwrap();
            for _ in 0..512 {
                voice.next_sample();
            }
            // Identical burst randomness for both retriggers.
            let mut retrigger_random = TestRandom::new(99);
            voice
                .trigger_with_offsets(second, 2.0, second_tune, 0.0, &mut retrigger_random)
                .unwrap();
            let mut previous = voice.next_sample();
            let mut max_delta = 0.0_f32;
            for _ in 0..4_800 {
                let sample = voice.next_sample();
                max_delta = max_delta.max((sample - previous).abs());
                previous = sample;
            }
            max_delta
        };
        let same = measure(Parameters::default(), 0.0);
        let changed = measure(
            Parameters {
                material: 1.0,
                strike: 1.0,
                decay: 1.0,
                body: 1.0,
                glide: 1.0,
                ombak: 1.0,
                ..Parameters::default()
            },
            12.0,
        );
        assert!(
            changed < same * 3.0 && changed < 0.05,
            "changed-macro retrigger delta {changed} vs same-macro {same}"
        );
    }

    #[test]
    fn continuous_macros_bend_ringing_voice_without_jumps() {
        let mut voice = voice::<6>();
        let mut random = TestRandom::new(11);
        voice
            .trigger(Parameters::default(), 2.0, &mut random)
            .unwrap();
        for _ in 0..512 {
            voice.next_sample();
        }
        let delay_before = voice.write_delay;
        let frequency_before = voice.target_frequency;
        // Tune up an octave, Material and Strike to extremes, while
        // ringing: targets move, the read position does not jump.
        voice.set_continuous_macros(
            Parameters {
                material: 1.0,
                strike: 1.0,
                ..Parameters::default()
            },
            12.0,
            0.0,
        );
        assert_eq!(voice.write_delay, delay_before);
        assert!(voice.target_frequency > frequency_before * 1.9);
        let mut previous = voice.next_sample();
        let mut max_delta = 0.0_f32;
        for _ in 0..24_000 {
            let sample = voice.next_sample();
            assert!(sample.is_finite());
            max_delta = max_delta.max((sample - previous).abs());
            previous = sample;
        }
        assert!(max_delta < 0.05, "continuous macro delta {max_delta}");
        // Delay slewed to roughly half (octave up).
        assert!(
            voice.write_delay < delay_before * 0.6,
            "delay {} -> {}",
            delay_before,
            voice.write_delay
        );
        // A still knob is a no-op: applied values unchanged, no
        // reconfiguration (deadband).
        let applied_before = voice.applied;
        voice.set_continuous_macros(
            Parameters {
                material: 1.0,
                strike: 1.0,
                ..Parameters::default()
            },
            12.0,
            0.0,
        );
        assert_eq!(voice.applied, applied_before);
    }

    fn component_rms(parameters: Parameters) -> (f32, f32, f32) {
        // The voice is linear for fixed parameters, so component signals
        // are exact differences of renders with parts zeroed after trigger.
        let render_variant = |zero_modes: bool, zero_body: bool| {
            let mut voice = voice::<6>();
            let mut random = TestRandom::new(42);
            voice.trigger(parameters, 2.0, &mut random).unwrap();
            if zero_modes {
                voice.mode_gains = [0.0; 6];
                voice.mode_gain_targets = [0.0; 6];
            }
            if zero_body {
                voice.body_amount = 0.0;
                voice.body_amount_target = 0.0;
            }
            let mut output = std::vec![0.0; 24_000];
            voice.process(&mut output);
            output
        };
        let full = render_variant(false, false);
        let no_body = render_variant(false, true);
        let ks_only = render_variant(true, true);
        let rms = |samples: &[f32]| {
            (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
        };
        let modal: Vec<f32> = no_body.iter().zip(&ks_only).map(|(a, b)| a - b).collect();
        let body: Vec<f32> = full.iter().zip(&no_body).map(|(a, b)| a - b).collect();
        (rms(&ks_only), rms(&modal), rms(&body))
    }

    #[test]
    fn modal_bank_and_body_are_audible_next_to_the_string() {
        // Batch 4 (review D-2): before gain normalization the modal bank
        // measured ~30 dB under the KS string and the body between -8 dB
        // (low voices) and -48 dB (high voices). Both must now sit in a
        // musically usable range at personality-like parameters. The
        // sound batch (2026-12-18) made the voice deliberately
        // modal-forward (Rings-like): the shaped exciter speaks less
        // through the string and more through the modes, so the modal
        // component may sit up to ~14 dB over the KS component while
        // the string fundamental remains clearly present. The
        // sound-variation batch routes mechanical noise through
        // the kit filter, lowering the KS-only render's noise
        // energy and nudging the ratio to ~14.2 dB; bound is 15.
        for (label, parameters) in [
            (
                "kotekan",
                Parameters {
                    size: 0.48,
                    material: 0.32,
                    strike: 0.72,
                    decay: 0.5,
                    body: 0.24,
                    glide: 0.08,
                    ombak: 0.5,
                    ..Parameters::default()
                },
            ),
            (
                "colotomic",
                Parameters {
                    size: 0.92,
                    material: 0.12,
                    strike: 0.35,
                    decay: 0.5,
                    body: 0.5,
                    glide: 0.18,
                    ombak: 0.0,
                    ..Parameters::default()
                },
            ),
            (
                "shimmer",
                Parameters {
                    size: 0.08,
                    material: 0.65,
                    strike: 0.62,
                    decay: 0.5,
                    body: 0.35,
                    glide: 0.12,
                    ombak: 0.0,
                    ..Parameters::default()
                },
            ),
        ] {
            let (ks, modal, body) = component_rms(parameters);
            let modal_db = 20.0 * libm::log10f(modal / ks);
            assert!(
                (-10.0..=15.0).contains(&modal_db),
                "{label}: modal {modal_db:.1} dB vs KS (ks={ks}, modal={modal})"
            );
            // Body at full amount must be clearly present on every voice.
            let (_, _, body_full) = component_rms(Parameters {
                body: 1.0,
                ..parameters
            });
            let body_db = 20.0 * libm::log10f(body_full / ks);
            assert!(
                body_db > -20.0,
                "{label}: body at amount 1 is {body_db:.1} dB vs KS"
            );
            assert!(body > 0.0, "{label}: body silent at personality amount");
        }
    }

    #[test]
    fn shaped_exciter_and_stretched_partials_keep_crest_musical() {
        // Sound batch 2026-12-18: the raw high-passed burst produced
        // single-sample HF spikes (demo crest 32 dB, sample jumps
        // larger than the peak, heard as clipping at -18 dBFS peak).
        // The shaped exciter + modal-forward mix must keep a solo
        // hit's crest factor and sample jumps in a musical range,
        // partials stretch sharp of the nominal ratios, and higher
        // partials decay faster than the fundamental.
        let parameters = Parameters {
            size: 0.48,
            material: 0.55,
            strike: 0.72,
            decay: 0.65,
            body: 0.4,
            ..Parameters::default()
        };
        let output = render::<6>(parameters, 2.0, 42, 96_000);
        let peak = output.iter().fold(0.0f32, |a, v| a.max(v.abs()));
        let rms = (output.iter().map(|v| v * v).sum::<f32>() / output.len() as f32).sqrt();
        let max_delta = output
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(peak > 0.01, "solo hit too quiet: peak={peak}");
        assert!(peak / rms < 48.0, "crest too spiky: peak={peak} rms={rms}");
        assert!(
            max_delta < peak * 1.2,
            "sample jump exceeds peak: delta={max_delta} peak={peak}"
        );

        let mut voice = voice::<6>();
        voice
            .trigger(parameters, 2.0, &mut TestRandom::new(42))
            .unwrap();
        let fundamental = voice.mode_frequencies[0];
        let top_ratio = voice.mode_frequencies[3] / fundamental;
        assert!(
            top_ratio > 5.28 * 1.02, // material-blended nominal ratio, stretched
            "partials not stretched: top ratio={top_ratio}"
        );
        assert_eq!(voice.mode_decay_factors[0], 1.0);
        assert!(
            voice.mode_decay_factors[3] < 0.5,
            "high partials must decay faster: factors={:?}",
            voice.mode_decay_factors
        );
    }

    #[test]
    fn modal_mode_normalizations_hold_across_frequency() {
        // Impulse-normalized: impulse-response peak ~= configured peak.
        // Peak-normalized: steady-state resonance gain ~= configured gain.
        for frequency in [69.0, 232.0, 700.0, 2_000.0] {
            let mut mode = ModalMode::new();
            mode.configure_impulse_normalized(frequency, 0.25, 48_000.0, 0.4);
            let mut peak = 0.0f32;
            for index in 0..48_000 {
                let input = if index == 0 { 1.0 } else { 0.0 };
                peak = peak.max(mode.tick(input).abs());
            }
            assert!(
                (0.3..=0.45).contains(&peak),
                "frequency={frequency}, impulse peak={peak}"
            );

            let mut mode = ModalMode::new();
            mode.configure_peak_normalized(frequency, 0.25, 48_000.0, 3.0);
            let mut peak = 0.0f32;
            for index in 0..96_000 {
                let input = libm::sinf(TWO_PI * frequency * index as f32 / 48_000.0);
                let output = mode.tick(input);
                if index >= 48_000 {
                    peak = peak.max(output.abs());
                }
            }
            assert!(
                (2.4..=3.6).contains(&peak),
                "frequency={frequency}, resonance gain={peak}"
            );
        }
    }
    #[test]
    fn decay_and_body_macros_act_on_a_ringing_voice() {
        // Review D-4: Decay (feedback) and Body amount used to be frozen
        // at trigger time. Changing them mid-ring must change the tail.
        let parameters = Parameters {
            size: 0.72,
            material: 0.22,
            strike: 0.45,
            decay: 0.5,
            body: 0.0,
            glide: 0.0,
            ombak: 0.0,
            ..Parameters::default()
        };
        let tail_rms = |adjust: fn(&mut Percussion<6>)| {
            let mut ringing = voice::<6>();
            let mut random = TestRandom::new(3);
            ringing.trigger(parameters, 2.0, &mut random).unwrap();
            let mut sink = std::vec![0.0; 2_400];
            ringing.process(&mut sink);
            adjust(&mut ringing);
            let mut tail = std::vec![0.0; 14_400];
            ringing.process(&mut tail);
            (tail.iter().map(|s| s * s).sum::<f32>() / tail.len() as f32).sqrt()
        };
        let decay_short = tail_rms(|voice| voice.set_decay(0.0));
        let decay_long = tail_rms(|voice| voice.set_decay(1.0));
        assert!(
            decay_long > decay_short * 1.5,
            "decay macro mid-ring: short={decay_short}, long={decay_long}"
        );
        let body_off = tail_rms(|voice| voice.set_body_amount(0.0));
        let body_on = tail_rms(|voice| voice.set_body_amount(1.0));
        assert!(
            body_on > body_off * 1.1,
            "body macro mid-ring: off={body_off}, on={body_on}"
        );
    }

    #[test]
    fn tune_reaches_minus_twelve_semitones_on_large_voices() {
        // Review D-5: the colotomic voice (size 0.92, ~69 Hz) used to
        // saturate at the 55 Hz clamp below about -4 semitones of Tune.
        let parameters = Parameters {
            size: 0.92,
            ombak: 0.0,
            glide: 0.0,
            ..Parameters::default()
        };
        let mut large = voice::<6>();
        let mut random = TestRandom::new(1);
        large
            .trigger_transposed(parameters, 1.0, -12.0, &mut random)
            .unwrap();
        let size_frequency =
            MAX_FREQUENCY * libm::expf(libm::logf(SIZE_MIN_FREQUENCY / MAX_FREQUENCY) * 0.92);
        let expected = size_frequency * 0.5;
        assert!(
            (large.target_frequency / expected - 1.0).abs() < 0.01,
            "target={} Hz, expected={expected} Hz",
            large.target_frequency
        );
        // Size mapping itself is unchanged: size 1.0 still anchors at 55 Hz.
        let mut largest = voice::<6>();
        let mut random = TestRandom::new(1);
        largest
            .trigger_transposed(
                Parameters {
                    size: 1.0,
                    ombak: 0.0,
                    glide: 0.0,
                    ..Parameters::default()
                },
                1.0,
                0.0,
                &mut random,
            )
            .unwrap();
        assert!((largest.target_frequency / 55.0 - 1.0).abs() < 0.01);
    }

    #[test]
    fn retrigger_extends_gate_instead_of_replacing_it() {
        // Batch 6.5 audit: gate_remaining was replaced on retrigger,
        // so a shorter new gate (tempo increase) cut a ring an earlier
        // hit had promised, contradicting the documented extension.
        let parameters = Parameters {
            decay: 1.0,
            ..Parameters::default()
        };
        let mut voice = voice::<6>();
        let mut random = TestRandom::new(5);
        voice.trigger(parameters, 1.0, &mut random).unwrap();
        let mut sink = std::vec![0.0; 4_800];
        voice.process(&mut sink);
        voice.trigger(parameters, 0.05, &mut random).unwrap();
        // 0.3 s after the retrigger the voice must still be ringing:
        // the first hit's gate has ~0.6 s left.
        let mut middle = std::vec![0.0; 14_400];
        voice.process(&mut middle);
        let middle_peak = middle.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
        assert!(
            middle_peak > 0.001,
            "gate was replaced, not extended: middle peak={middle_peak}"
        );
        // And it does mute once the extended gate expires (~1.0 s
        // after the first hit, plus mute completion).
        let mut tail = std::vec![0.0; 48_000];
        voice.process(&mut tail);
        assert!(
            tail[36_000..].iter().all(|sample| *sample == 0.0),
            "extended gate never muted"
        );
    }

    #[test]
    fn decay_compensation_tracks_set_decay() {
        // Batch 6.5 audit (item 6): sympathy Q compensation was frozen
        // at trigger-time Decay. It must follow set_decay so raising
        // Decay mid-ring does not raise modal Q uncompensated.
        let parameters = Parameters {
            decay: 0.0,
            ..Parameters::default()
        };
        let mut voice = voice::<6>();
        let mut random = TestRandom::new(5);
        voice.trigger(parameters, 2.0, &mut random).unwrap();
        let scale_short = voice.sympathy_scale;
        let budget_short = voice.external_budget;
        voice.set_decay(1.0);
        let scale_long = voice.sympathy_scale;
        // decay_seconds grows 8x from decay 0 to 1 (multiplier
        // 0.25 -> 2.0), so (1-r) and the compensation shrink ~8x.
        assert!(
            scale_long < scale_short / 4.0,
            "sympathy scale did not track decay: {scale_short} -> {scale_long}"
        );
        assert!(
            voice.external_budget < budget_short / 4.0,
            "external budget did not track decay"
        );
        voice.set_decay(0.0);
        assert!(
            (voice.sympathy_scale / scale_short - 1.0).abs() < 0.01,
            "sympathy scale did not return: {} vs {scale_short}",
            voice.sympathy_scale
        );
    }
}
