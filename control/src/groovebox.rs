// SPDX-License-Identifier: GPL-3.0-or-later
use arplus_dsp::kit::{Articulation, KitDefinition, MacroValues, Role, Tuning};
use arplus_dsp::ClampF32;

use crate::clock::{ClockEngine, ClockEvent, PPQN_OPTIONS};
use crate::culture::{
    culture_default_scale, scale_count, tuning_for_scale, GestureKind, CULTURES, CULTURE_COUNT,
    STARTUP_CULTURE,
};
use crate::groovebox_settings::{GrooveboxSettings, RsnxJackMode};
use crate::inputs::Inputs;
use crate::parameters::CvAssignment;
use crate::scales::Scales;
use crate::sequencer::{
    felt_tempo_milli_bpm, max_pocket_offset_samples, LoopWindow, PatternSource, SequenceEvent,
    SequenceParameters, Sequencer, Template, MAX_EVENTS_PER_STEP,
};

const SAMPLE_RATE: u32 = 95_586;
/// One tick can emit several steps when the lookahead horizon
/// crosses step boundaries at fast tempos, each with ornaments.
const MAX_TICK_EVENTS: usize = MAX_EVENTS_PER_STEP * 2 + 8;
const DEFAULT_TEMPO_MILLI_BPM: u64 = 120_000;
const SETTINGS_HOLD_TICKS: usize = 1_000;
/// Poll horizon margin beyond the grid delay: one control tick plus one
/// audio block. The audible grid is delayed by exactly the maximum Pocket
/// offset magnitude (see `max_pocket_offset_samples`); this margin only
/// makes events be *emitted* earlier so a maximally negative offset still
/// reaches the audio queue before its sample arrives. It adds no latency.
const EMISSION_MARGIN_SAMPLES: u64 = (SAMPLE_RATE / 1_000 + 1) as u64 + 64;

/// Irama states (spec 6.6.2): half-time, unity, double-time. The
/// Next gesture cycles unity -> double -> half -> unity at bar
/// heads, so 1x is always reachable again (review K-5: the old
/// half/double toggle could never return to 1x).
const IRAMA_HALF: u8 = 0;
const IRAMA_UNITY: u8 = 128;
const IRAMA_DOUBLE: u8 = u8::MAX;
/// QUANT gate width bounds: at least 10 ms so modules that ignore
/// 1 ms pulses still register it (review F-5), at most 25 ms, and
/// otherwise a quarter of the step so it stays a pulse at slow
/// tempos. Aligned to the audible voice-0 trigger (batch 2).
const QUANT_MIN_SAMPLES: u64 = SAMPLE_RATE as u64 / 100;
const QUANT_MAX_SAMPLES: u64 = SAMPLE_RATE as u64 / 40;

trait Gesture {
    fn request(&mut self);
    fn on_bar_head(&mut self, irama: &mut u8);
}

#[derive(Default)]
struct MetalGesture {
    queued_steps: u8,
}

impl MetalGesture {
    fn cancel_pending(&mut self) {
        self.queued_steps = 0;
    }
}

impl Gesture for MetalGesture {
    fn request(&mut self) {
        self.queued_steps = self.queued_steps.saturating_add(1);
    }

    fn on_bar_head(&mut self, irama: &mut u8) {
        for _ in 0..self.queued_steps {
            *irama = match *irama {
                IRAMA_UNITY => IRAMA_DOUBLE,
                IRAMA_DOUBLE => IRAMA_HALF,
                _ => IRAMA_UNITY,
            };
        }
        self.queued_steps = 0;
    }
}

/// Layakari states (spec 6.6.3, Phase 12): subdivisions per
/// step cycle 1 -> 3 -> 5 -> 7 -> 9 -> 1. The clock engine
/// itself pends a subdivision change to the next bar head
/// (sam), so a request computes the target immediately and the
/// caller hands it to the clock; repeated requests before the
/// bar head advance multiple states, last pending value wins.
const LAYAKARI_CYCLE: [u32; 5] = [1, 3, 5, 7, 9];
/// Settings-mode Ombak base steps: 0, 1/8, 1/4 (default, the
/// previous fixed value), 3/8, 1/2, 3/4, full.
const OMBAK_OPTIONS: [u8; 7] = [0, 32, 64, 96, 128, 192, 255];
/// Settings-mode Probability base steps: 1.0 (default), 0.9,
/// 0.8, 0.65, 0.5, 0.35.
const PROBABILITY_OPTIONS: [u8; 6] = [255, 230, 204, 166, 128, 89];
/// INTERACTION base options (advanced batch): 0 = previous
/// behavior, 128 = default, 255 = full dynamism/memory/tihai.
const INTERACTION_OPTIONS: [u8; 6] = [0, 64, 128, 166, 204, 255];

fn cycle_value(current: u8, options: &[u8]) -> u8 {
    let index = options
        .iter()
        .position(|value| *value == current)
        .unwrap_or(0);
    options[(index + 1) % options.len()]
}

#[derive(Default)]
struct LayakariGesture {
    index: usize,
}

impl LayakariGesture {
    fn request(&mut self) -> u32 {
        self.index = (self.index + 1) % LAYAKARI_CYCLE.len();
        LAYAKARI_CYCLE[self.index]
    }

    fn reset(&mut self) {
        self.index = 0;
    }

    #[cfg(test)]
    fn subdivisions(&self) -> u32 {
        LAYAKARI_CYCLE[self.index]
    }
}

struct StubGesture;

impl Gesture for StubGesture {
    fn request(&mut self) {}

    fn on_bar_head(&mut self, _irama: &mut u8) {}
}

/// Kit/tuning/macro snapshot a trigger was emitted with. A culture
/// switch committed at the bar head applies to bar-head hits at
/// their audible time, while already-queued hits keep the kit they
/// were emitted with (spec 4.4.5 ring-out).
///
/// Snapshots live once per output tick (at most two: macros/width
/// are constant within a tick and kit/tuning change at most once,
/// at a bar-head commit), and each trigger references one by index.
/// Embedding the snapshot in every trigger made `ScheduledTrigger`
/// ~120 B and `GrooveboxOutput` ~4.9 KB; by-value copies of those
/// through the RTIC init/control/audio frames overflowed the
/// flip-link stack and the groovebox image never booted on hardware
/// (2026-12-18). Keep this type small; see
/// hack/check_stack_frames.py.
#[derive(Clone, Copy, Debug)]
pub struct TriggerSnapshot {
    pub macros: MacroValues,
    pub width: f32,
    pub kit: &'static KitDefinition,
    pub tuning: Tuning,
}

impl TriggerSnapshot {
    fn same_as(self, other: Self) -> bool {
        core::ptr::eq(self.kit, other.kit)
            && self.tuning == other.tuning
            && self.macros == other.macros
            && self.width == other.width
    }
}

impl Default for TriggerSnapshot {
    fn default() -> Self {
        Self {
            macros: MacroValues::default(),
            width: 0.0,
            kit: &CULTURES[STARTUP_CULTURE].kit.definition,
            tuning: Tuning::default(),
        }
    }
}

/// Snapshot slots per output tick; see `TriggerSnapshot`.
pub const MAX_TRIGGER_SNAPSHOTS: usize = 2;

// Stack-safety size budgets (2026-12-18 boot failure): these types
// travel by value through task frames and queues, so their sizes
// are capped at compile time. Raise only with a fresh stack-frame
// measurement (hack/check_stack_frames.py).
const _: () = assert!(core::mem::size_of::<ScheduledTrigger>() <= 32);
const _: () = assert!(core::mem::size_of::<GrooveboxOutput>() <= 2048);

#[derive(Clone, Copy, Debug)]
pub struct ScheduledTrigger {
    pub sample: u64,
    pub voice: u8,
    pub velocity: u8,
    /// Hand-mute gate length in seconds, fixed at emission time from the
    /// step length and voice role (see `gate_seconds`). A tempo change
    /// after emission does not retime an already-ringing voice.
    pub gate_seconds: f32,
    /// Context articulation from the sequencer (item 2).
    pub articulation: Articulation,
    /// Flam/drag grace note preceding its accent (item 5).
    pub ornament: bool,
    /// Index into `GrooveboxOutput::snapshots`.
    pub snapshot: u8,
}

impl Default for ScheduledTrigger {
    fn default() -> Self {
        Self {
            sample: 0,
            voice: 0,
            velocity: 0,
            gate_seconds: 0.1,
            articulation: Articulation::default(),
            ornament: false,
            snapshot: 0,
        }
    }
}

/// Gate length (spec 4.3.3: gate = hand mute) as a count of 16th-note
/// steps, by voice role. The spec defines no per-role lengths, so these
/// are conventional musical defaults: structural colotomic voices ring
/// half a bar, foundation/key a beat, the interlocking kotekan pair two
/// steps (each voice's own interlock period, so the hand lands only
/// after the phrase ends), shimmer one step. Re-triggers add energy
/// without resetting resonance (spec 4.3.1) and extend the gate, so the
/// gate mainly shapes phrase endings and sparse voices.
fn gate_steps(role: Role) -> f32 {
    // Doubled in the sound batch (2026-12-18): the previous gates
    // hand-muted tails at 1-8 steps, which read as dry electronic
    // percussion in the demo render. Longer gates let the modal
    // tail and sympathy ring between hits; retriggers still
    // extend, and phrase endings still mute.
    match role {
        Role::Colotomic => 16.0,
        Role::Foundation | Role::Key => 8.0,
        Role::KotekanUpper | Role::KotekanLower => 4.0,
        Role::Shimmer => 2.0,
    }
}

/// Gate length in seconds for a hit emitted at the current step length.
/// Clamped so extreme tempos neither choke the attack (30 ms floor) nor
/// leave a voice ringing for many seconds after a phrase (4 s ceiling,
/// reached by the colotomic voice at 30 BPM).
fn gate_seconds(role: Role, step_length_samples: u32) -> f32 {
    let step_seconds = step_length_samples as f32 / SAMPLE_RATE as f32;
    (gate_steps(role) * step_seconds).clamp_f32(0.03, 4.0)
}

#[derive(Clone, Copy)]
pub struct GrooveboxOutput {
    pub macros: MacroValues,
    pub width: f32,
    pub triggers: [ScheduledTrigger; MAX_TICK_EVENTS],
    pub trigger_count: u8,
    /// Emission snapshots referenced by `ScheduledTrigger::snapshot`.
    pub snapshots: [TriggerSnapshot; MAX_TRIGGER_SNAPSHOTS],
    pub snapshot_count: u8,
    /// Binary LEDs: the hardware is a shift register with no PWM
    /// path and the spec decision is binary (section 10.1), so no
    /// brightness levels are computed only to be discarded at the
    /// output stage (review F-4).
    pub leds: [bool; 8],
    /// QUANT gate level (held for the pulse width, not one tick).
    pub quant_gate: bool,
    /// Felt tempo including the Irama ratio (spec 6.6.2), for
    /// display/diagnostics; the click period itself never changes.
    pub felt_tempo_milli_bpm: u64,
    pub fault: bool,
    pub pending_switch: bool,
    pub confirming: bool,
    pub settings_mode: bool,
    /// Current culture's kit and scale tuning, published every tick
    /// so idle voices adopt a switch even when no trigger is queued.
    pub kit: &'static KitDefinition,
    pub tuning: Tuning,
    /// Committed culture sphere and flat scale index (display/tests).
    pub culture: u8,
    pub scale: u8,
    /// Phrase lock engaged (display/tests).
    pub locked: bool,
    /// Current loop window (display/tests).
    pub window: LoopWindow,
    /// Live Ombak amount 0..=1 (base + assignable CV).
    pub ombak: f32,
    /// Live Rotation in steps 0..=15 (base + assignable CV).
    pub rotation: u8,
    /// Live Probability 0..=255 (base + assignable CV).
    pub probability: u8,
    /// Live INTERACTION 0..=1 (base + assignable CV).
    pub interaction: f32,
}

impl Default for GrooveboxOutput {
    fn default() -> Self {
        Self {
            macros: MacroValues::default(),
            width: 0.5,
            triggers: [ScheduledTrigger::default(); MAX_TICK_EVENTS],
            trigger_count: 0,
            snapshots: [TriggerSnapshot::default(); MAX_TRIGGER_SNAPSHOTS],
            snapshot_count: 0,
            leds: [false; 8],
            quant_gate: false,
            felt_tempo_milli_bpm: DEFAULT_TEMPO_MILLI_BPM,
            fault: false,
            pending_switch: false,
            confirming: false,
            settings_mode: false,
            kit: &CULTURES[STARTUP_CULTURE].kit.definition,
            tuning: Tuning::default(),
            culture: STARTUP_CULTURE as u8,
            scale: 0,
            locked: false,
            window: LoopWindow::default(),
            ombak: 0.25,
            rotation: 0,
            probability: u8::MAX,
            interaction: 0.5,
        }
    }
}

pub struct GrooveboxController {
    clock: Option<ClockEngine>,
    sequencer: Option<Sequencer>,
    seed: u32,
    /// Latest audio sample count injected via `update`. This is the only
    /// time source: control timing derives from the audio clock, so no
    /// drift can accumulate between the two.
    sample: u64,
    /// Monotonic lookahead horizon last polled; never shrinks, so a tempo
    /// increase cannot move the horizon backwards.
    poll_horizon: u64,
    /// Audible sample of the next voice-0 trigger, for aligning the QUANT
    /// pulse with the delayed grid instead of the emission tick.
    /// Pending QUANT pulses as (audible due sample, gate end sample).
    /// A small queue, not a single slot, so two voice-0 hits inside
    /// one lookahead window each produce their pulse.
    quant_queue: [(u64, u64); 4],
    quant_queue_len: usize,
    quant_until_sample: u64,
    macros: MacroValues,
    width: f32,
    density: u8,
    density_value: f32,
    density_target: f32,
    density_initialized: bool,
    scene: u8,
    pocket: f32,
    pocket_target: f32,
    pocket_initialized: bool,
    pattern_index: u8,
    pending_pattern: Option<u8>,
    template: Template,
    template_display_ticks: u16,
    scales: Scales,
    culture: usize,
    pending_culture: Option<usize>,
    /// Flat scale-cycle index across all groups (spec 4.4.5).
    scale: usize,
    pending_scale: Option<usize>,
    /// LED pattern shown briefly after a culture/scale commit
    /// (silhouette or binary scale index, spec 4.4.4).
    switch_display: Option<([bool; 8], u16)>,
    activity: [u8; 6],
    /// Ticks left to flash the click-reception LED (diagnostic:
    /// owner can see clock pulses arriving on TRIGGER).
    click_flash_ticks: u16,
    tick: u32,
    settings_mode: bool,
    reset_long_press_handled: bool,
    reset_pressed_in_settings: bool,
    /// Settings-mode item selected by the TONE pot zone:
    /// 0 PPQN, 1 RS/NX, 2 Ombak, 3 Rotation, 4 Probability,
    /// 5 Interaction.
    settings_item: u8,
    /// Live parameter values (persisted base + assignable CV),
    /// recomputed every control tick in `update_controls`.
    ombak: f32,
    rotation: u8,
    probability: u8,
    interaction: f32,
    settings: GrooveboxSettings,
    settings_dirty: bool,
    irama: u8,
    metal_gesture: MetalGesture,
    layakari_gesture: LayakariGesture,
    sequence_position: (u64, u8),
    last_clock_step: Option<u8>,
    fault: bool,
    /// STEREO button chord state (phrase lock / loop window):
    /// a short tap toggles the lock; holding STEREO and tapping
    /// ARP cycles window steps, GROUP cycles window bars. The
    /// chord suppresses the tap-toggle on release.
    stereo_chord_used: bool,
    /// STEREO currently held: the LED column shows the lock/window
    /// state readout (alternating steps/bars pages) while held,
    /// so the current state is readable on demand instead of
    /// only in the brief change confirmation (owner feedback
    /// 2026-12-19).
    stereo_held: bool,
    /// Readout page forced after a window chord (true = bars
    /// page) and ticks left before page alternation resumes.
    readout_bars_page: bool,
    readout_page_hold_ticks: u16,
}

impl GrooveboxController {
    pub fn with_settings(seed: u64, settings: GrooveboxSettings) -> Self {
        let mut slot = core::mem::MaybeUninit::uninit();
        Self::init_in_place(&mut slot, seed, settings);
        // SAFETY: init_in_place fully initialized the slot.
        unsafe { slot.assume_init() }
    }

    /// Construct in place, field by field, without materializing
    /// the controller as a by-value temporary. Firmware init uses
    /// this for its SRAM static (see `KitEngine::init_in_place`
    /// for the stack-overflow background).
    pub fn init_in_place(
        slot: &mut core::mem::MaybeUninit<Self>,
        seed: u64,
        settings: GrooveboxSettings,
    ) -> &mut Self {
        let (mut clock, clock_failed) = match ClockEngine::new(SAMPLE_RATE) {
            Ok(clock) => (Some(clock), false),
            Err(_) => (None, true),
        };
        // Restore the persisted external-clock division. Settings
        // decoding already validated the value; ignore failure anyway
        // so a bad record can never wedge startup.
        if let Some(clock) = clock.as_mut() {
            let _ = clock.set_ppqn(settings.ppqn);
        }
        // Culture/scale resume from settings (spec 0.1); unset or
        // out-of-range values fall back to the startup culture
        // (microtonal/Metal) and its default scale.
        let scales = Scales::new();
        let culture = settings
            .culture
            .map(|culture| culture as usize)
            .filter(|culture| *culture < CULTURE_COUNT)
            .unwrap_or(STARTUP_CULTURE);
        let scale = settings
            .scale
            .map(|scale| scale as usize)
            .filter(|scale| *scale < scale_count(&scales))
            .unwrap_or_else(|| culture_default_scale(&scales, culture));
        let (mut sequencer, sequencer_failed) = match Sequencer::new(
            PatternSource::Preset(0),
            seed as u32,
            Template::Straight,
            CULTURES[culture].kit,
        ) {
            Ok(sequencer) => (Some(sequencer), false),
            Err(_) => (None, true),
        };
        // Resume the persisted loop window / frozen phrase.
        if let Some(sequencer) = sequencer.as_mut() {
            sequencer.restore(settings.window, settings.lock);
        }

        let controller = slot.as_mut_ptr();
        // SAFETY: each field is written exactly once before the
        // controller reference is formed at the end.
        unsafe {
            core::ptr::write(core::ptr::addr_of_mut!((*controller).clock), clock);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).sequencer), sequencer);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).seed), seed as u32);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).sample), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).poll_horizon), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).quant_queue),
                [(0, 0); 4],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).quant_queue_len), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).quant_until_sample), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).macros),
                MacroValues::default(),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).width), 0.5);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).density), u8::MAX);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).density_value), 1.0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).density_target), 1.0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).density_initialized),
                false,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).scene), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pocket), 0.5);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pocket_target), 0.5);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).pocket_initialized),
                false,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pattern_index), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pending_pattern), None);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).template),
                settings
                    .lock
                    .map(|lock| lock.template)
                    .unwrap_or(Template::Straight),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).template_display_ticks),
                0,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).scales), scales);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).culture), culture);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pending_culture), None);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).scale), scale);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).pending_scale), None);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).switch_display), None);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).activity), [0; 6]);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).click_flash_ticks), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).tick), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).settings_mode), false);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).reset_long_press_handled),
                false,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).reset_pressed_in_settings),
                false,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).settings_item), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).ombak),
                settings.ombak as f32 / 255.0,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).rotation),
                settings.rotation.min(15),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).probability),
                settings.probability,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).interaction),
                settings.interaction as f32 / 255.0,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).settings), settings);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).settings_dirty), false);
            core::ptr::write(core::ptr::addr_of_mut!((*controller).irama), IRAMA_UNITY);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).metal_gesture),
                MetalGesture::default(),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).layakari_gesture),
                LayakariGesture::default(),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).sequence_position),
                (0, 15),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).last_clock_step), None);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).fault),
                clock_failed || sequencer_failed,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).stereo_chord_used),
                false,
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).stereo_held), false);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).readout_bars_page),
                false,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).readout_page_hold_ticks),
                0,
            );
            &mut *controller
        }
    }

    /// Advance the controller by one control tick.
    ///
    /// `audio_sample` is the audio engine's sample counter (samples already
    /// rendered). It is the single source of truth for control timing: the
    /// clock, external-pulse timestamps, and scheduled trigger samples all
    /// live in this domain, so control/audio drift cannot accumulate.
    ///
    /// Scheduling uses lookahead so negative Pocket offsets are real: the
    /// audible grid is delayed by exactly the maximum negative Pocket
    /// offset magnitude at the current tempo
    /// (`max_pocket_offset_samples`, 14% of a step — 1,672 samples
    /// ≈ 17.5 ms at 120 BPM and this sample rate; the positive swing
    /// side reaches 36% and costs no latency), and
    /// clock events are polled that far ahead (plus a small emission
    /// margin). A trigger therefore sounds at
    /// `grid + pocket_offset + grid_delay`, never in the past; zero and
    /// positive offsets keep their exact relative timing, shifted by the
    /// fixed grid delay.
    pub fn update(
        &mut self,
        inputs: &Inputs,
        cv_assignment: CvAssignment,
        audio_sample: u64,
    ) -> GrooveboxOutput {
        self.tick = self.tick.wrapping_add(1);
        self.sample = self.sample.max(audio_sample);
        self.update_settings_input(inputs);
        self.update_controls(inputs, cv_assignment);

        if inputs.gates.rsnx.triggered() {
            match self.settings.rsnx_jack_mode {
                RsnxJackMode::Reset => self.reset_bar_position(),
                RsnxJackMode::Gesture => {
                    // Irama/Layakari are part of the frozen
                    // phrase while locked; the gesture is inert
                    // until unlock instead of queuing a jump.
                    if self.is_locked() {
                        // inert while locked
                    } else if let Some(subdivisions) = request_gesture(
                        CULTURES[self.culture].gesture,
                        &mut self.metal_gesture,
                        &mut self.layakari_gesture,
                    ) {
                        if let Some(clock) = self.clock.as_mut() {
                            let _ = clock.set_subdivisions_per_step(subdivisions);
                        }
                    }
                }
            }
        }
        if let Some(clock) = self.clock.as_mut() {
            if inputs.gates.trigger.triggered() {
                self.click_flash_ticks = 60;
                self.fault |= clock.on_external_pulse(self.sample).is_err();
            }
        }

        let mut output = GrooveboxOutput {
            macros: self.macros,
            width: self.width,
            ombak: self.ombak,
            rotation: self.rotation,
            probability: self.probability,
            interaction: self.interaction,
            ..GrooveboxOutput::default()
        };
        if let (Some(clock), Some(sequencer)) = (self.clock.as_mut(), self.sequencer.as_mut()) {
            let tempo = clock
                .tempo_milli_bpm()
                .unwrap_or(DEFAULT_TEMPO_MILLI_BPM)
                .max(1);
            let step_length_samples =
                ((SAMPLE_RATE as u64 * 60_000) / (tempo * 4)).clamp(1, u32::MAX as u64) as u32;
            // Minimum grid delay that makes the most negative Pocket offset
            // schedulable; polled ahead by the same amount plus the emission
            // margin so the trigger is emitted before it must sound.
            let grid_delay = max_pocket_offset_samples(step_length_samples) as u64;
            output.felt_tempo_milli_bpm = felt_tempo_milli_bpm(tempo, self.irama).unwrap_or(tempo);
            self.poll_horizon = self
                .poll_horizon
                .max(self.sample + grid_delay + EMISSION_MARGIN_SAMPLES);
            for _ in 0..16 {
                let event = match clock.poll_ahead(self.sample, self.poll_horizon) {
                    Ok(Some(event)) => event,
                    Ok(None) => break,
                    Err(_) => {
                        self.fault = true;
                        break;
                    }
                };
                if event.step == 0 && event.subdivision == 0 {
                    // Culture/scale switches commit at the bar head
                    // (spec 4.4.5), before this step's events are
                    // generated, so bar-head hits already use the
                    // new kit/scale. A pending culture wins over a
                    // pending scale (it resets the scale anyway).
                    if let Some(culture) = self.pending_culture.take() {
                        self.pending_scale = None;
                        // Inlined commit_culture: sequencer is
                        // borrowed from self in this loop.
                        self.culture = culture % CULTURE_COUNT;
                        // Layakari belongs to the Indian slice:
                        // entering or leaving it restarts the
                        // subdivision cycle at 1 (no ornament
                        // ghosts leak into other cultures).
                        self.layakari_gesture.reset();
                        let _ = clock.set_subdivisions_per_step(1);
                        if sequencer.set_kit(CULTURES[self.culture].kit).is_err() {
                            self.fault = true;
                        }
                        self.scale = culture_default_scale(&self.scales, self.culture);
                        self.switch_display = Some((CULTURES[self.culture].silhouette, 500));
                        self.settings.culture = Some(self.culture as u8);
                        self.settings.scale = Some(self.scale as u8);
                        self.settings_dirty = true;
                    } else if let Some(scale) = self.pending_scale.take() {
                        self.scale = scale % scale_count(&self.scales);
                        let mut leds = [false; 8];
                        for (index, led) in leds.iter_mut().enumerate() {
                            *led = self.scale & (0x80 >> index) != 0;
                        }
                        self.switch_display = Some((leds, 500));
                        self.settings.culture = Some(self.culture as u8);
                        self.settings.scale = Some(self.scale as u8);
                        self.settings_dirty = true;
                    }
                    // Pattern changes commit at the bar head (review
                    // K-8), so a pot move mid-bar never tears the
                    // current bar's pattern.
                    if let Some(pattern) = self.pending_pattern.take() {
                        // A pattern change is a generative change:
                        // it unlocks the frozen phrase first.
                        if sequencer.is_locked() {
                            sequencer.unlock();
                            self.settings.lock = None;
                            self.settings_dirty = true;
                        }
                        if sequencer
                            .set_pattern(PatternSource::Preset(pattern), self.seed)
                            .is_err()
                        {
                            self.fault = true;
                        } else {
                            self.pattern_index = pattern;
                        }
                    }
                }
                apply_bar_head_gesture(
                    event,
                    CULTURES[self.culture].gesture,
                    &mut self.irama,
                    &mut self.metal_gesture,
                );
                if event.subdivision == 0 {
                    self.last_clock_step = Some(event.step);
                    self.sequence_position = (event.bar, event.step);
                }
                let parameters = SequenceParameters {
                    density: self.density,
                    // Scene pot range is fixed at 4; a future kit may
                    // define fewer scenes.
                    scene_index: self.scene.min(sequencer.scene_count().saturating_sub(1)),
                    pocket: (self.pocket * u8::MAX as f32) as u8,
                    irama: self.irama,
                    step_length_samples,
                    rotation: self.rotation,
                    probability: self.probability,
                    interaction: (self.interaction * 255.0) as u8,
                };
                if !append_sequence_events(
                    sequencer,
                    &mut output,
                    event,
                    parameters,
                    self.macros,
                    self.width,
                    &CULTURES[self.culture].kit.definition,
                    tuning_for_scale(&self.scales, self.scale),
                    grid_delay,
                    &mut self.quant_queue,
                    &mut self.quant_queue_len,
                ) {
                    self.fault = true;
                }
            }
        }

        // QUANT gate: rises when a voice-0 trigger actually sounds
        // on the delayed grid (not at emission into the lookahead)
        // and holds for the pulse width queued with it.
        let mut index = 0;
        while index < self.quant_queue_len {
            let (due, until) = self.quant_queue[index];
            if due <= self.sample {
                self.quant_until_sample = self.quant_until_sample.max(until);
                self.quant_queue_len -= 1;
                self.quant_queue[index] = self.quant_queue[self.quant_queue_len];
            } else {
                index += 1;
            }
        }
        output.quant_gate = self.sample < self.quant_until_sample;

        output.leds = self.led_state();
        output.fault = self.fault;
        output.pending_switch = self.pending_culture.is_some() || self.pending_scale.is_some();
        output.confirming = self.switch_display.is_some();
        output.settings_mode = self.settings_mode;
        output.kit = &CULTURES[self.culture].kit.definition;
        output.tuning = tuning_for_scale(&self.scales, self.scale);
        output.culture = self.culture as u8;
        output.scale = self.scale as u8;
        output.locked = self.is_locked();
        output.window = self
            .sequencer
            .as_ref()
            .map(|sequencer| sequencer.window())
            .unwrap_or_default();
        self.fault = false;
        output
    }

    pub fn set_voice_activity(&mut self, activity: [u8; 6]) {
        self.activity = activity;
    }

    /// Set clock subdivisions per step (3/5/7/9 for mixed tuplets,
    /// spec 3.1). The panel path is the Indian culture's layakari
    /// gesture (Phase 12, RS/NX in Gesture mode); this API remains
    /// for hosts/renderers. Takes effect at the next bar head,
    /// per the clock engine.
    pub fn set_subdivisions_per_step(&mut self, subdivisions: u32) -> bool {
        match self.clock.as_mut() {
            Some(clock) => clock.set_subdivisions_per_step(subdivisions).is_ok(),
            None => false,
        }
    }

    pub fn take_settings_update(&mut self) -> Option<GrooveboxSettings> {
        if self.settings_dirty {
            self.settings_dirty = false;
            Some(self.settings)
        } else {
            None
        }
    }

    fn update_controls(&mut self, inputs: &Inputs, cv_assignment: CvAssignment) {
        if self.settings_mode {
            return;
        }
        let tone = inputs.pots.tone.value();
        let material = sum_cv(inputs.pots.cutoff.value(), inputs.cvs.cutoff.value());
        let strike = sum_cv(inputs.pots.contour.value(), inputs.cvs.contour.value());
        let sympathy_body = sum_cv(inputs.pots.resonance.value(), inputs.cvs.resonance.value());
        let mut decay = inputs.pots.pluck.value();
        let mut density = inputs.pots.chord_size.value();
        let mut scene = inputs.pots.strings.value();
        let mut pocket_target = inputs.pots.tonic.value();
        let mut width = inputs.pots.width.value();
        let pattern_value = sum_cv(inputs.pots.chord.value(), inputs.cvs.chord.value());
        // Params batch: Ombak / Rotation / Probability have no
        // free pot (all ten are assigned), so their base values
        // live in persisted settings (edited in settings mode)
        // and the assignable CV plays them live on top, with the
        // same clamp(base + CV/5) convention as every other
        // assignable target.
        let mut ombak = self.settings.ombak as f32 / 255.0;
        let mut rotation = self.settings.rotation.min(15) as f32 / 15.0;
        let mut probability = self.settings.probability as f32 / 255.0;
        let mut interaction = self.settings.interaction as f32 / 255.0;

        if let Some(value) = inputs.cvs.tone.value() {
            self.macros.tune = (tone + value * 0.5).clamp_f32(0.0, 1.0);
        } else {
            self.macros.tune = tone.clamp_f32(0.0, 1.0);
        }
        match cv_assignment {
            CvAssignment::Tonic => density = sum_cv(density, inputs.cvs.assignable.value()),
            CvAssignment::Size => scene = sum_cv(scene, inputs.cvs.assignable.value()),
            CvAssignment::Arp | CvAssignment::Pluck => {
                decay = sum_cv(decay, inputs.cvs.assignable.value())
            }
            // GROUP/SCALE CV scans the culture/scale selection
            // (spec 4.4.5), handled below where the pending-switch
            // state lives; the assignable CV does not also move a
            // macro.
            CvAssignment::Group | CvAssignment::Scale => {}
            CvAssignment::Strings => scene = sum_cv(scene, inputs.cvs.assignable.value()),
            CvAssignment::Width => width = sum_cv(width, inputs.cvs.assignable.value()),
            CvAssignment::Ombak => ombak = sum_cv(ombak, inputs.cvs.assignable.value()),
            CvAssignment::Rotation => rotation = sum_cv(rotation, inputs.cvs.assignable.value()),
            CvAssignment::Probability => {
                probability = sum_cv(probability, inputs.cvs.assignable.value())
            }
            CvAssignment::Interaction => {
                interaction = sum_cv(interaction, inputs.cvs.assignable.value())
            }
        }
        self.ombak = ombak.clamp_f32(0.0, 1.0);
        self.rotation = ((rotation.clamp_f32(0.0, 1.0) * 15.0) + 0.5) as u8;
        self.probability = (probability.clamp_f32(0.0, 1.0) * 255.0) as u8;
        self.interaction = interaction.clamp_f32(0.0, 1.0);

        if !self.pocket_initialized {
            self.pocket_target = pocket_target;
            self.pocket = pocket_target;
            self.pocket_initialized = true;
        } else {
            if (pocket_target - self.pocket_target).abs() >= 0.02 {
                self.pocket_target = pocket_target;
            }
            self.pocket += (self.pocket_target - self.pocket) * 0.1;
        }

        self.macros.material = material;
        self.macros.strike = strike;
        // Ombak is playable now (spec undecided item 14 resolved
        // as an independent parameter, not Material-linked).
        self.macros.ombak = self.ombak;
        self.macros.interaction = self.interaction;
        self.macros.sympathy_body = sympathy_body;
        self.macros.decay = decay.clamp_f32(0.0, 1.0);
        self.width = width.clamp_f32(0.0, 1.0);
        // Density gets the same treatment Pocket already had
        // (review K-8): a deadband against ADC jitter plus smoothing,
        // so the thinning boundary does not flicker at 31 Hz pot
        // sampling.
        let density = density.clamp_f32(0.0, 1.0);
        if !self.density_initialized {
            self.density_target = density;
            self.density_value = density;
            self.density_initialized = true;
        } else {
            if (density - self.density_target).abs() >= 0.02 {
                self.density_target = density;
            }
            self.density_value += (self.density_target - self.density_value) * 0.1;
        }
        self.density = (self.density_value * u8::MAX as f32) as u8;
        // Quantized pots (Scene, Pattern) switch with hysteresis
        // around each boundary instead of raw-value quantization.
        self.scene = quantized_with_hysteresis(scene, self.scene, 4);
        let pattern = quantized_with_hysteresis(
            pattern_value,
            self.pending_pattern.unwrap_or(self.pattern_index),
            2,
        );
        if pattern != self.pattern_index {
            // Committed at the next bar head in `update`.
            self.pending_pattern = Some(pattern);
        } else {
            self.pending_pattern = None;
        }
        // Phrase lock / loop window (STEREO button, unused by
        // the groovebox until now): tap toggles the lock;
        // STEREO held + ARP tap cycles window steps, + GROUP tap
        // cycles window bars. Chords suppress the tap-toggle.
        if inputs.buttons.stereo.clicked() {
            self.stereo_chord_used = false;
        }
        let stereo_held = inputs.buttons.stereo.pressed();
        self.stereo_held = stereo_held;
        if stereo_held && inputs.buttons.arp.clicked() {
            self.stereo_chord_used = true;
            self.cycle_window(true);
        } else if stereo_held && inputs.buttons.group.clicked() {
            self.stereo_chord_used = true;
            self.cycle_window(false);
        }
        if inputs.buttons.stereo.released()
            && !self.stereo_chord_used
            && inputs.buttons.stereo.released_after() < SETTINGS_HOLD_TICKS
        {
            self.toggle_lock();
        }
        if inputs.buttons.arp.clicked() && !stereo_held {
            // Cycle implemented templates only (slots 1-6); reserved
            // slots 7/8 are excluded so every press changes the
            // groove audibly, and the slot is shown on the LED column
            // for half a second (review K-6). A template change is
            // a generative change: it unlocks a frozen phrase.
            self.template = self.template.next_implemented();
            self.template_display_ticks = 500;
            if let Some(sequencer) = self.sequencer.as_mut() {
                if sequencer.is_locked() {
                    sequencer.unlock();
                    self.settings.lock = None;
                    self.settings_dirty = true;
                }
                sequencer.set_template(self.template);
            }
        }
        // GROUP cycles the five culture spheres (kit + scale group
        // linked, spec 4.4.5); SCALE cycles every scale across all
        // groups without changing the kit. Switches commit at the
        // next bar head while the click runs, and immediately when
        // it does not (there is no bar to tear, and the selection
        // must be reachable before the click starts).
        if inputs.buttons.group.clicked() && !stereo_held {
            // Culture switches keep a phrase lock: the frozen
            // notes replay on the new kit/scale.
            let current = self.pending_culture.unwrap_or(self.culture);
            self.request_culture((current + 1) % CULTURE_COUNT);
        }
        if inputs.buttons.scale.clicked() {
            let current = self.pending_scale.unwrap_or(self.scale);
            self.request_scale((current + 1) % scale_count(&self.scales));
        }
        if let Some(volts) = inputs.cvs.assignable.value() {
            let normalized = ((volts + 5.0) / 10.0).clamp_f32(0.0, 1.0);
            match cv_assignment {
                CvAssignment::Group => {
                    let current = self.pending_culture.unwrap_or(self.culture) as u8;
                    let selected =
                        quantized_with_hysteresis(normalized, current, CULTURE_COUNT as u8);
                    if selected as usize != self.culture {
                        self.request_culture(selected as usize);
                    }
                }
                CvAssignment::Scale => {
                    let count = scale_count(&self.scales);
                    let current = self.pending_scale.unwrap_or(self.scale) as u8;
                    let selected = quantized_with_hysteresis(normalized, current, count as u8);
                    if selected as usize != self.scale {
                        self.request_scale(selected as usize);
                    }
                }
                _ => {}
            }
        }
    }

    fn is_locked(&self) -> bool {
        self.sequencer
            .as_ref()
            .map(|sequencer| sequencer.is_locked())
            .unwrap_or(false)
    }

    /// STEREO tap: freeze the current phrase, or release it.
    /// Capture uses the live Density/Scene/Irama; the lock and
    /// its release persist immediately (settings dirty).
    fn toggle_lock(&mut self) {
        let scene = self.scene;
        let density = self.density;
        let irama = self.irama;
        if let Some(sequencer) = self.sequencer.as_mut() {
            if sequencer.is_locked() {
                sequencer.unlock();
                self.settings.lock = None;
                // Voice LEDs off, state markers show the new
                // state (LED 7 off = released, LED 6 = window).
                let mut leds = [false; 8];
                leds[6] = !sequencer.window().is_full();
                self.switch_display = Some((leds, 1_200));
            } else {
                let lock = sequencer.lock_phrase(density, scene, irama);
                self.settings.lock = Some(lock);
                // Voice LEDs on, LED 7 on = frozen.
                let mut leds = [true; 8];
                leds[6] = !sequencer.window().is_full();
                self.switch_display = Some((leds, 1_200));
            }
            self.settings_dirty = true;
        }
    }

    /// STEREO+ARP / STEREO+GROUP: cycle the loop window's step
    /// width / bar count. Commits at the next bar head inside
    /// the sequencer; persists immediately. The LED readout
    /// (1.2 s, and while STEREO stays held) is unambiguous:
    /// steps page = bar of 1..=5 on LEDs 0..5 for widths
    /// 4/6/8/12/16 with LED 5 off; bars page = bar of 1..=3
    /// for 1/2/4 bars with LED 5 on as the page marker.
    /// LEDs 6/7 always carry the narrowed/locked markers.
    fn cycle_window(&mut self, steps: bool) {
        if let Some(sequencer) = self.sequencer.as_mut() {
            let window = if steps {
                sequencer.window().next_steps()
            } else {
                sequencer.window().next_bars()
            };
            sequencer.set_window(window);
            self.settings.window = window;
            self.settings_dirty = true;
            self.readout_bars_page = !steps;
            self.readout_page_hold_ticks = 1_200;
            let leds = window_readout_leds(window, sequencer.is_locked(), !steps);
            self.switch_display = Some((leds, 1_200));
        }
    }

    fn clock_running(&self) -> bool {
        self.clock
            .as_ref()
            .map(|clock| clock.is_running())
            .unwrap_or(false)
    }

    fn request_culture(&mut self, culture: usize) {
        if self.clock_running() {
            self.pending_culture = Some(culture);
            self.pending_scale = None;
        } else {
            // Immediate commit must clear stale pending selections,
            // or they override this choice at the next bar head
            // after the click restarts (round-9 robustness audit).
            self.pending_culture = None;
            self.pending_scale = None;
            let kit = self.commit_culture(culture);
            if let Some(sequencer) = self.sequencer.as_mut() {
                if sequencer.set_kit(kit).is_err() {
                    self.fault = true;
                }
            }
        }
    }

    fn request_scale(&mut self, scale: usize) {
        if self.clock_running() {
            self.pending_scale = Some(scale);
        } else {
            self.pending_scale = None;
            self.commit_scale(scale);
        }
    }

    /// Apply a culture switch: sequencer kit, scale reset to the
    /// culture default, gesture follows the culture, selection
    /// persisted. Ringing voices keep their struck kit/tuning in
    /// the DSP engine (spec 4.4.5 ring-out).
    /// Returns the kit for the caller to apply to the sequencer
    /// (borrow split: the update loop holds the sequencer).
    fn commit_culture(&mut self, culture: usize) -> crate::sequencer::SequencerKit {
        self.culture = culture % CULTURE_COUNT;
        self.layakari_gesture.reset();
        if let Some(clock) = self.clock.as_mut() {
            let _ = clock.set_subdivisions_per_step(1);
        }
        self.scale = culture_default_scale(&self.scales, self.culture);
        self.switch_display = Some((CULTURES[self.culture].silhouette, 500));
        self.persist_selection();
        CULTURES[self.culture].kit
    }

    fn commit_scale(&mut self, scale: usize) {
        self.scale = scale % scale_count(&self.scales);
        let mut leds = [false; 8];
        for (index, led) in leds.iter_mut().enumerate() {
            *led = self.scale & (0x80 >> index) != 0;
        }
        self.switch_display = Some((leds, 500));
        self.persist_selection();
    }

    fn persist_selection(&mut self) {
        self.settings.culture = Some(self.culture as u8);
        self.settings.scale = Some(self.scale as u8);
        self.settings_dirty = true;
    }

    /// RESET button (RS/NX): short press resets to the bar head
    /// (spec 3.3), 1 s long-press toggles settings mode. The reset is
    /// committed on release only if the press stayed short, so the
    /// settings long-press never also resets the bar. There is no tap
    /// tempo and no internal clock (batch 6.6): without click pulses
    /// on TRIGGER the sequencer does not run, and settings remain
    /// reachable before the click starts.
    fn update_settings_input(&mut self, inputs: &Inputs) {
        let button = &inputs.buttons.rsnx;
        if self.settings_mode {
            // TONE pot zones select the settings item: six
            // zones, PPQN / RS/NX / Ombak / Rotation /
            // Probability / Interaction. RESET short-press
            // cycles the selected item's value.
            self.settings_item =
                ((inputs.pots.tone.value().clamp_f32(0.0, 0.999) * 6.0) as u8).min(5);
        }
        if button.clicked() {
            self.reset_pressed_in_settings = self.settings_mode;
            self.reset_long_press_handled = false;
        }
        if button.pressed()
            && button.held_for() >= SETTINGS_HOLD_TICKS
            && !self.reset_long_press_handled
        {
            self.settings_mode = !self.settings_mode;
            self.reset_long_press_handled = true;
        }
        if !button.released() {
            return;
        }

        if self.reset_long_press_handled {
            self.reset_long_press_handled = false;
            self.reset_pressed_in_settings = false;
            return;
        }

        let pressed_in_settings = self.reset_pressed_in_settings;
        self.reset_pressed_in_settings = false;
        if pressed_in_settings {
            if self.settings_mode {
                self.cycle_selected_setting();
            }
        } else {
            self.reset_bar_position();
        }
    }

    fn reset_bar_position(&mut self) {
        if let Some(clock) = self.clock.as_mut() {
            self.fault |= clock.reset(self.sample).is_err();
            self.sequence_position = (0, 15);
            self.last_clock_step = None;
        }
        // The next bar head is also the loop-window / locked
        // phrase cycle head.
        if let Some(sequencer) = self.sequencer.as_mut() {
            sequencer.reset_anchor();
        }
    }

    fn cycle_selected_setting(&mut self) {
        match self.settings_item {
            1 => {
                self.settings.rsnx_jack_mode = match self.settings.rsnx_jack_mode {
                    RsnxJackMode::Reset => RsnxJackMode::Gesture,
                    RsnxJackMode::Gesture => RsnxJackMode::Reset,
                };
                self.settings_dirty = true;
            }
            2 => {
                self.settings.ombak = cycle_value(self.settings.ombak, &OMBAK_OPTIONS);
                self.settings_dirty = true;
            }
            3 => {
                self.settings.rotation = (self.settings.rotation + 1) % 16;
                self.settings_dirty = true;
            }
            4 => {
                self.settings.probability =
                    cycle_value(self.settings.probability, &PROBABILITY_OPTIONS);
                self.settings_dirty = true;
            }
            5 => {
                self.settings.interaction =
                    cycle_value(self.settings.interaction, &INTERACTION_OPTIONS);
                self.settings_dirty = true;
            }
            _ => {
                if let Some(clock) = self.clock.as_mut() {
                    let current = clock.ppqn();
                    let index = PPQN_OPTIONS
                        .iter()
                        .position(|value| *value == current)
                        .unwrap_or(2);
                    let next = PPQN_OPTIONS[(index + 1) % PPQN_OPTIONS.len()];
                    self.fault |= clock.set_ppqn(next).is_err();
                    self.settings.ppqn = next;
                    self.settings_dirty = true;
                }
            }
        }
    }

    /// Binary LED column (spec 10.1 decision; the shift-register
    /// hardware has no PWM path, review F-4). Physical order:
    /// leds[0] is the bottom LED, leds[7] the top one, so the
    /// voice display occupies the bottom six and the reserved
    /// state markers (6 = narrowed/click, 7 = locked) are the
    /// top two.
    fn led_state(&mut self) -> [bool; 8] {
        let click_flash = self.click_flash_ticks > 0;
        self.click_flash_ticks = self.click_flash_ticks.saturating_sub(1);
        if self.settings_mode {
            // Settings display: LED position marks the selected
            // item (index 0..=5: PPQN / RS/NX / Ombak /
            // Rotation / Probability / Interaction); remaining
            // LEDs show the value index within its option list
            // (PPQN option, RS/NX mode, Ombak/Probability option)
            // or, for Rotation, the step count in binary on the
            // top four LEDs.
            let mut leds = [false; 8];
            leds[self.settings_item.min(5) as usize] = true;
            match self.settings_item {
                1 => {
                    leds[if self.settings.rsnx_jack_mode == RsnxJackMode::Gesture {
                        6
                    } else {
                        5
                    }] = true;
                }
                2 => {
                    let index = OMBAK_OPTIONS
                        .iter()
                        .position(|value| *value == self.settings.ombak)
                        .unwrap_or(2);
                    leds[5 + index.min(2)] = true;
                    if index >= 3 {
                        leds[7] = true;
                    }
                }
                3 => {
                    for bit in 0..4 {
                        leds[4 + bit] = self.settings.rotation & (1 << bit) != 0;
                    }
                }
                4 => {
                    let index = PROBABILITY_OPTIONS
                        .iter()
                        .position(|value| *value == self.settings.probability)
                        .unwrap_or(0);
                    leds[5 + index.min(2)] = true;
                    if index >= 3 {
                        leds[7] = true;
                    }
                }
                5 => {
                    // Item marker sits on LED 5; value index
                    // shows as a bar on LEDs 6..8 (0..=2 lit
                    // for option pairs).
                    let index = INTERACTION_OPTIONS
                        .iter()
                        .position(|value| *value == self.settings.interaction)
                        .unwrap_or(2);
                    if index >= 1 {
                        leds[6] = true;
                    }
                    if index >= 3 {
                        leds[7] = true;
                    }
                }
                _ => {
                    let ppqn = self.clock.as_ref().map(|clock| clock.ppqn()).unwrap_or(4);
                    let index = PPQN_OPTIONS
                        .iter()
                        .position(|value| *value == ppqn)
                        .unwrap_or(2);
                    leds[5 + index.min(2)] = true;
                }
            }
            return leds;
        }
        // STEREO held: on-demand lock/window state readout.
        // Pages alternate every 700 ms (steps bar, then bars
        // bar); a window chord forces its page for 1.2 s.
        // Holding past 1 s and releasing does not toggle the
        // lock, so this is a safe way to inspect the state.
        if self.stereo_held {
            let bars_page = if self.readout_page_hold_ticks > 0 {
                self.readout_page_hold_ticks -= 1;
                self.readout_bars_page
            } else {
                (self.tick / 700) % 2 == 1
            };
            let window = self
                .sequencer
                .as_ref()
                .map(|sequencer| sequencer.window())
                .unwrap_or_default();
            return window_readout_leds(window, self.is_locked(), bars_page);
        }
        if self.template_display_ticks > 0 {
            self.template_display_ticks -= 1;
            let mut leds = [false; 8];
            leds[(self.template.slot() - 1) as usize] = true;
            self.overlay_state_markers(&mut leds, click_flash);
            return leds;
        }
        // Committed switch: silhouette (culture) or binary index
        // (scale) shown steady for half a second (spec 4.4.4).
        if let Some((mut leds, ticks)) = self.switch_display {
            if ticks <= 1 {
                self.switch_display = None;
            } else {
                self.switch_display = Some((leds, ticks - 1));
            }
            // State markers survive transient displays: the
            // silhouette/binary readout uses LEDs 0..6, LEDs
            // 6/7 always mean narrowed/locked.
            self.overlay_state_markers(&mut leds, click_flash);
            return leds;
        }
        // Pending switch: the incoming silhouette/index blinks at
        // about 2 Hz until the bar head commits it (spec 4.4.4).
        if self.tick % 500 < 250 {
            if let Some(culture) = self.pending_culture {
                let mut leds = CULTURES[culture].silhouette;
                self.overlay_state_markers(&mut leds, click_flash);
                return leds;
            }
            if let Some(scale) = self.pending_scale {
                let mut leds = [false; 8];
                for (index, led) in leds.iter_mut().enumerate() {
                    *led = scale & (0x80 >> index) != 0;
                }
                self.overlay_state_markers(&mut leds, click_flash);
                return leds;
            }
        } else if self.pending_culture.is_some() || self.pending_scale.is_some() {
            // Blink-off phase: only the state markers remain,
            // so lock/window stay readable while waiting.
            let mut leds = [false; 8];
            self.overlay_state_markers(&mut leds, click_flash);
            return leds;
        }
        let mut leds = [false; 8];
        if self.activity.iter().any(|level| *level > 0) {
            for (led, level) in leds[..6].iter_mut().zip(self.activity.iter()) {
                *led = *level > 0;
            }
        } else if let Some(sequencer) = self.sequencer.as_ref() {
            for (step, led) in leds[..6].iter_mut().enumerate() {
                let mask = (1_u16 << (step * 2)) | (1_u16 << (step * 2 + 1));
                *led = sequencer.pattern().hits.iter().any(|hits| hits & mask != 0);
            }
        }
        self.overlay_state_markers(&mut leds, click_flash);
        leds
    }

    /// LEDs 6/7 are reserved state markers in every
    /// non-settings display: LED 7 steady = phrase locked,
    /// LED 6 steady = loop window narrowed. A click pulse
    /// inverts LED 6 for 60 ms (flash on when the window is
    /// full, blink off when narrowed), so click reception
    /// stays visible without masquerading as the narrowed
    /// state (owner feedback 2026-12-19).
    fn overlay_state_markers(&self, leds: &mut [bool; 8], click_flash: bool) {
        leds[7] = self.is_locked();
        let narrowed = self
            .sequencer
            .as_ref()
            .map(|sequencer| !sequencer.window().is_full())
            .unwrap_or(false);
        leds[6] = narrowed ^ click_flash;
    }
}

/// Lock/window state readout frame. Steps page (`bars_page`
/// false): LEDs 0..5 bar of 1..=5 for widths 4/6/8/12/16,
/// LED 5 off. Bars page: LEDs 0..3 bar of 1..=3 for 1/2/4
/// bars, LED 5 on as page marker. LED 6 = window narrowed,
/// LED 7 = phrase locked, in both pages.
fn window_readout_leds(window: LoopWindow, locked: bool, bars_page: bool) -> [bool; 8] {
    let mut leds = [false; 8];
    let lit = if bars_page {
        match window.bars {
            1 => 1,
            2 => 2,
            _ => 3,
        }
    } else {
        match window.steps {
            4 => 1,
            6 => 2,
            8 => 3,
            12 => 4,
            _ => 5,
        }
    };
    for led in leds.iter_mut().take(lit) {
        *led = true;
    }
    leds[5] = bars_page;
    leds[6] = !window.is_full();
    leds[7] = locked;
    leds
}

fn quant_width_samples(step_length_samples: u32) -> u64 {
    (step_length_samples as u64 / 4).clamp(QUANT_MIN_SAMPLES, QUANT_MAX_SAMPLES)
}

#[allow(clippy::too_many_arguments)]
fn push_trigger(
    output: &mut GrooveboxOutput,
    event_sample: u64,
    event: SequenceEvent,
    macros: MacroValues,
    width: f32,
    kit: &'static KitDefinition,
    tuning: Tuning,
    grid_delay: u64,
    gate_seconds: f32,
    quant_width_samples: u64,
    quant_queue: &mut [(u64, u64); 4],
    quant_queue_len: &mut usize,
) -> bool {
    let index = output.trigger_count as usize;
    if index >= output.triggers.len() {
        return false;
    }
    let snapshot = TriggerSnapshot {
        macros,
        width,
        kit,
        tuning,
    };
    let snapshot_index = match output.snapshots[..output.snapshot_count as usize]
        .iter()
        .position(|existing| existing.same_as(snapshot))
    {
        Some(existing) => existing,
        None => {
            let slot = output.snapshot_count as usize;
            if slot >= output.snapshots.len() {
                // A third distinct snapshot in one tick would need
                // two kit/tuning commits inside a single update,
                // which the bar-head commit path cannot produce.
                return false;
            }
            output.snapshots[slot] = snapshot;
            output.snapshot_count += 1;
            slot
        }
    };
    // Audible time = grid + Pocket offset + grid delay. The grid delay is
    // the maximum negative offset magnitude, so this is never before the
    // grid sample and negative offsets sound early relative to the delayed
    // grid by their full amount.
    let audible_sample =
        (event_sample as i64 + event.time_offset_samples as i64 + grid_delay as i64).max(0) as u64;
    output.triggers[index] = ScheduledTrigger {
        sample: audible_sample,
        voice: event.voice,
        velocity: event.velocity,
        gate_seconds: gate_seconds * event.gate_scale_milli as f32 / 1000.0,
        articulation: event.articulation,
        ornament: event.gate_scale_milli < 1000,
        snapshot: snapshot_index as u8,
    };
    output.trigger_count += 1;
    if event.voice == 0 && *quant_queue_len < quant_queue.len() {
        quant_queue[*quant_queue_len] = (audible_sample, audible_sample + quant_width_samples);
        *quant_queue_len += 1;
    }
    true
}

/// Returns the subdivision count to hand to the clock for the
/// layakari gesture (the clock pends it to the next bar head);
/// other gestures queue internally and return `None`.
fn request_gesture(
    kind: GestureKind,
    metal_gesture: &mut MetalGesture,
    layakari_gesture: &mut LayakariGesture,
) -> Option<u32> {
    match kind {
        GestureKind::Irama => {
            metal_gesture.request();
            None
        }
        GestureKind::Layakari => Some(layakari_gesture.request()),
        GestureKind::Stub => {
            let mut stub = StubGesture;
            stub.request();
            None
        }
    }
}

fn apply_bar_head_gesture(
    event: ClockEvent,
    kind: GestureKind,
    irama: &mut u8,
    metal_gesture: &mut MetalGesture,
) {
    if event.step != 0 || event.subdivision != 0 {
        return;
    }
    if kind == GestureKind::Irama {
        metal_gesture.on_bar_head(irama);
    } else if kind == GestureKind::Layakari {
        // Subdivision changes were handed to the clock at request
        // time and pend to this bar head inside the clock engine.
        metal_gesture.cancel_pending();
    } else {
        metal_gesture.cancel_pending();
        let mut stub = StubGesture;
        stub.on_bar_head(irama);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_sequence_events(
    sequencer: &mut Sequencer,
    output: &mut GrooveboxOutput,
    event: ClockEvent,
    parameters: SequenceParameters,
    macros: MacroValues,
    width: f32,
    kit: &'static KitDefinition,
    tuning: Tuning,
    grid_delay: u64,
    quant_queue: &mut [(u64, u64); 4],
    quant_queue_len: &mut usize,
) -> bool {
    let Ok(events) = sequencer.process(event, parameters) else {
        return false;
    };
    for sequence_event in events.as_slice() {
        // Gate policy lives here, where step length and role are known;
        // the firmware only forwards the resulting length. Unknown voices
        // (cannot happen with a validated kit) get the key default.
        let role = sequencer
            .voice_role(sequence_event.voice)
            .unwrap_or(Role::Key);
        let gate = gate_seconds(role, parameters.step_length_samples);
        if !push_trigger(
            output,
            event.sample,
            *sequence_event,
            macros,
            width,
            kit,
            tuning,
            grid_delay,
            gate,
            quant_width_samples(parameters.step_length_samples),
            quant_queue,
            quant_queue_len,
        ) {
            return false;
        }
    }
    true
}

/// Quantized pot selection with hysteresis: the current index only
/// changes when the value crosses a boundary by more than the
/// deadband, so a pot resting near a boundary does not flicker
/// between selections (review K-8).
fn quantized_with_hysteresis(value: f32, current: u8, count: u8) -> u8 {
    const DEADBAND: f32 = 0.03;
    let value = value.clamp_f32(0.0, 1.0);
    let mut index = current.min(count - 1);
    while index + 1 < count && value > (index + 1) as f32 / count as f32 + DEADBAND {
        index += 1;
    }
    while index > 0 && value < index as f32 / count as f32 - DEADBAND {
        index -= 1;
    }
    index
}

fn sum_cv(pot: f32, cv: Option<f32>) -> f32 {
    (pot + cv.unwrap_or(0.0) / 5.0).clamp_f32(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::{ControlInputSnapshot, PersistentConfig};

    fn inputs() -> Inputs {
        Inputs::new(PersistentConfig::default())
    }

    fn snapshot(pots: [f32; 10], buttons: [bool; 7]) -> ControlInputSnapshot {
        ControlInputSnapshot {
            pots,
            buttons,
            cvs: [None; 6],
            gates: [false; 2],
        }
    }

    #[test]
    fn click_pulse_flashes_reception_led() {
        // Diagnostic (2026-12-18 hardware round 4): each TRIGGER
        // pulse flashes LED 6 briefly so the owner can see the
        // clock arriving even before the sequencer sounds.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Tonic, 0);
        assert!(!output.leds[6], "no click yet, no flash");

        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        let output = controller.update(&inputs, CvAssignment::Tonic, 96);
        assert!(output.leds[6], "click pulse must flash LED 6");
    }

    #[test]
    fn pocket_filters_large_moves_and_rejects_small_jitter() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        inputs.apply_input_snapshot(snapshot([0.2; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 0);
        assert_eq!(controller.pocket_target, 0.2);

        let mut pots = [0.2; 10];
        pots[2] = 0.21;
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 96);
        assert_eq!(controller.pocket_target, 0.2);

        pots[2] = 0.8;
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 192);
        assert_eq!(controller.pocket_target, 0.8);
        assert!(controller.pocket > 0.2 && controller.pocket < 0.8);
    }

    #[test]
    fn pending_culture_applies_at_the_next_bar_head() {
        // Batch 9 (spec 4.4.5): GROUP cycles five culture spheres,
        // commits at the bar head while the click runs, and resets
        // the scale to the culture default. Startup is microtonal.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        assert_eq!(controller.culture, STARTUP_CULTURE);
        let startup_scale = controller.scale;
        let mut inputs = inputs();

        // First click pulse anchors the bar head; second starts the
        // tempo. PPQN 1 for a simple grid.
        controller.clock.as_mut().unwrap().set_ppqn(1).unwrap();
        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        controller.update(&inputs, CvAssignment::Tonic, 0);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 96);
        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 96);
        assert!(controller.clock.as_ref().unwrap().is_running());

        // GROUP press mid-bar: pending Western (wrap from
        // microtonal), not yet committed, LED silhouette blinking.
        let mut buttons = [false; 7];
        buttons[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        let output = controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 192);
        assert_eq!(controller.culture, STARTUP_CULTURE);
        assert_eq!(controller.pending_culture, Some(0));
        assert!(output.pending_switch);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 288);

        // Run to the next bar head (4 quarters after sample 0),
        // feeding pulses exactly on quarter boundaries.
        let mut sample = TEST_QUARTER + 384;
        let mut next_pulse = 2 * TEST_QUARTER;
        let mut bar_head_output = None;
        while sample <= 4 * TEST_QUARTER {
            let mut snap = snapshot([0.5; 10], [false; 7]);
            if sample == next_pulse {
                snap.gates[1] = true;
                next_pulse += TEST_QUARTER;
            }
            inputs.apply_input_snapshot(snap);
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            if controller.culture == 0 && bar_head_output.is_none() {
                bar_head_output = Some(output);
            }
            sample = (sample + 96).min(next_pulse);
        }
        assert_eq!(controller.culture, 0);
        assert_eq!(controller.pending_culture, None);
        // Scale reset to the Western default (Ionian, flat 0), and
        // the selection is marked for persistence.
        assert_eq!(controller.scale, 0);
        assert_ne!(controller.scale, startup_scale);
        assert_eq!(controller.settings.culture, Some(0));
        assert_eq!(controller.settings.scale, Some(0));
        // Bar-head triggers carry the new tuning (Ionian cents).
        let output = bar_head_output.expect("culture committed at a bar head");
        assert_eq!(output.culture, 0);
        assert_eq!(
            &output.tuning.cents[..7],
            &[0, 200, 400, 500, 700, 900, 1100]
        );
    }

    #[test]
    fn group_and_scale_commit_immediately_when_click_stopped() {
        // No bar to tear before the click starts: selection must be
        // reachable (and audible in idle sympathy tuning) at once.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut group = [false; 7];
        group[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], group));
        let output = controller.update(&inputs, CvAssignment::Tonic, 0);
        assert_eq!(controller.culture, 0); // microtonal wraps to Western
        assert_eq!(controller.pending_culture, None);
        assert_eq!(output.leds, CULTURES[0].silhouette);

        // SCALE cycles across groups without changing the culture.
        let mut scale_button = [false; 7];
        scale_button[6] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 96);
        inputs.apply_input_snapshot(snapshot([0.5; 10], scale_button));
        controller.update(&inputs, CvAssignment::Tonic, 192);
        assert_eq!(controller.culture, 0);
        assert_eq!(controller.scale, 1); // Dorian
    }

    #[test]
    fn culture_cycle_wraps_through_five_and_scale_cycle_covers_all() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut sample = 0;
        let press = |controller: &mut GrooveboxController,
                     inputs: &mut Inputs,
                     button: usize,
                     sample: &mut u64| {
            let mut buttons = [false; 7];
            buttons[button] = true;
            inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
            controller.update(inputs, CvAssignment::Tonic, *sample);
            *sample += 96;
            inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
            controller.update(inputs, CvAssignment::Tonic, *sample);
            *sample += 96;
        };
        let mut seen = [controller.culture; 5];
        for slot in seen.iter_mut().skip(1) {
            press(&mut controller, &mut inputs, 3, &mut sample);
            *slot = controller.culture;
        }
        assert_eq!(seen, [4, 0, 1, 2, 3]);
        press(&mut controller, &mut inputs, 3, &mut sample);
        assert_eq!(controller.culture, STARTUP_CULTURE);

        // SCALE reaches every scale and wraps; kit/culture unchanged.
        let start_scale = controller.scale;
        for _ in 0..scale_count(&controller.scales) {
            press(&mut controller, &mut inputs, 6, &mut sample);
        }
        assert_eq!(controller.scale, start_scale);
        assert_eq!(controller.culture, STARTUP_CULTURE);
    }

    #[test]
    fn persisted_culture_and_scale_are_restored_at_startup() {
        let settings = GrooveboxSettings {
            culture: Some(3), // Japanese
            scale: Some(20),  // within Japanese group range check below
            ..GrooveboxSettings::default()
        };
        let controller = GrooveboxController::with_settings(1, settings);
        assert_eq!(controller.culture, 3);
        assert_eq!(controller.scale, 20);
        // Out-of-range values fall back to startup culture/default.
        let settings = GrooveboxSettings {
            culture: Some(9),
            scale: Some(60),
            ..GrooveboxSettings::default()
        };
        let controller = GrooveboxController::with_settings(1, settings);
        assert_eq!(controller.culture, STARTUP_CULTURE);
        assert_eq!(
            controller.scale,
            culture_default_scale(&controller.scales, STARTUP_CULTURE)
        );
    }

    #[test]
    fn rsnx_button_short_press_resets_running_click_to_bar_head() {
        // Batch 6.6: RESET's short press is a bar-head reset again
        // (spec 3.3), committed on release; the next click pulse
        // becomes the bar head.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();

        let mut initial = snapshot([0.5; 10], [false; 7]);
        initial.gates[1] = true;
        inputs.apply_input_snapshot(initial);
        controller.update(&inputs, CvAssignment::Tonic, 0);

        let mut group_buttons = [false; 7];
        group_buttons[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], group_buttons));
        controller.update(&inputs, CvAssignment::Tonic, 1_000);
        // Click has one pulse so far (not running yet): the culture
        // switch commits immediately instead of pending.
        assert_eq!(controller.culture, 0);
        assert_eq!(controller.pending_culture, None);

        let mut rsnx_buttons = [false; 7];
        rsnx_buttons[1] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], rsnx_buttons));
        controller.update(&inputs, CvAssignment::Tonic, 6_000);

        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 11_000);

        let mut next_beat = snapshot([0.5; 10], [false; 7]);
        next_beat.gates[1] = true;
        inputs.apply_input_snapshot(next_beat);
        controller.update(&inputs, CvAssignment::Tonic, 12_000);

        // The pulse after the reset is a bar head: position restarted.
        assert_eq!(controller.sequence_position, (0, 0));
        assert_eq!(controller.culture, 0);
        assert_eq!(controller.pending_culture, None);
    }

    #[test]
    fn no_click_no_triggers_and_button_presses_do_not_start() {
        // Batch 6.6: without click pulses nothing runs, and RESET
        // presses (the old tap tempo) do not start anything. Settings
        // remain reachable.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;
        let mut sample = 0;
        for _ in 0..4 {
            inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            assert_eq!(output.trigger_count, 0);
            sample += 96;
            inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            assert_eq!(output.trigger_count, 0);
            sample += TEST_QUARTER;
        }
        assert!(!controller.clock.as_ref().unwrap().is_running());
        // Long-press still opens settings with no click running.
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        assert!(controller.settings_mode);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
    }

    #[test]
    fn reset_long_press_opens_settings_and_cycles_ppqn() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;
        let mut output = GrooveboxOutput::default();
        let mut sample = 0;
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.1; 10], buttons));
            output = controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        assert!(output.settings_mode);

        inputs.apply_input_snapshot(snapshot([0.1; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        inputs.apply_input_snapshot(snapshot([0.1; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, sample + 96);
        inputs.apply_input_snapshot(snapshot([0.1; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample + 192);

        assert_eq!(controller.clock.as_ref().unwrap().ppqn(), 8);
        assert!(controller.settings_mode);
        // The new division is marked for persistence.
        assert_eq!(
            controller.take_settings_update(),
            Some(GrooveboxSettings {
                ppqn: 8,
                ..GrooveboxSettings::default()
            })
        );
    }

    #[test]
    fn persisted_ppqn_is_restored_at_startup() {
        let settings = GrooveboxSettings {
            ppqn: 24,
            ..GrooveboxSettings::default()
        };
        let controller = GrooveboxController::with_settings(1, settings);
        assert_eq!(controller.clock.as_ref().unwrap().ppqn(), 24);
        // Restoring does not itself dirty the settings.
        let mut controller = controller;
        assert_eq!(controller.take_settings_update(), None);
    }

    /// Start the click at 120 BPM / 1 PPQN (pulses at 0 and
    /// TEST_QUARTER), drain the first beat, return the next sample.
    /// The next pulse is due at 2 * TEST_QUARTER.
    fn click_start_120_bpm(controller: &mut GrooveboxController, inputs: &mut Inputs) -> u64 {
        controller.clock.as_mut().unwrap().set_ppqn(1).unwrap();
        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        controller.update(inputs, CvAssignment::Tonic, 0);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(inputs, CvAssignment::Tonic, 96);
        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        controller.update(inputs, CvAssignment::Tonic, TEST_QUARTER);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(inputs, CvAssignment::Tonic, TEST_QUARTER + 96);
        TEST_QUARTER + 192
    }

    /// Hold RESET for `ticks` control ticks starting at `sample`,
    /// feeding click pulses every TEST_QUARTER so the clock keeps
    /// running through the hold. Returns the next sample.
    fn hold_reset_with_click(
        controller: &mut GrooveboxController,
        inputs: &mut Inputs,
        mut sample: u64,
        ticks: usize,
    ) -> u64 {
        let mut buttons = [false; 7];
        buttons[1] = true;
        let mut next_pulse = (sample / TEST_QUARTER + 1) * TEST_QUARTER;
        for _ in 0..ticks {
            let mut snap = snapshot([0.5; 10], buttons);
            if sample >= next_pulse {
                snap.gates[1] = true;
                next_pulse += TEST_QUARTER;
            }
            inputs.apply_input_snapshot(snap);
            controller.update(inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        sample
    }

    #[test]
    fn settings_long_press_does_not_reset_or_disturb_click() {
        // The press beginning a settings long-press must not reset
        // the bar: reset commits on release only for short presses.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let sample = click_start_120_bpm(&mut controller, &mut inputs);
        assert_eq!(
            controller.clock.as_ref().unwrap().tempo_milli_bpm(),
            Some(120_000)
        );
        let position_before = controller.sequence_position;
        let sample =
            hold_reset_with_click(&mut controller, &mut inputs, sample, SETTINGS_HOLD_TICKS);
        assert!(controller.settings_mode);
        let clock = controller.clock.as_ref().unwrap();
        assert!(clock.is_running());
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!((119_000..=121_000).contains(&tempo), "tempo={tempo}");
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        // Release after the long-press did not reset: position kept
        // advancing from where it was, never back to a fresh bar 0
        // step 0 reset state.
        assert_ne!(controller.sequence_position, (0, 15));
        assert!(controller.sequence_position.0 >= position_before.0);
    }

    #[test]
    fn long_hold_inside_settings_does_not_stop_click() {
        // Holding RESET inside settings exits settings at the toggle;
        // continuing to hold (the old 2 s stop hold is gone) neither
        // stops the click nor resets the bar.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let sample = click_start_120_bpm(&mut controller, &mut inputs);
        let sample =
            hold_reset_with_click(&mut controller, &mut inputs, sample, SETTINGS_HOLD_TICKS);
        assert!(controller.settings_mode);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        let sample = hold_reset_with_click(&mut controller, &mut inputs, sample + 96, 2_000);
        assert!(!controller.settings_mode);
        assert!(controller.clock.as_ref().unwrap().is_running());
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        assert!(controller.clock.as_ref().unwrap().is_running());
    }

    #[test]
    fn settings_menu_can_select_rsnx_gesture_mode() {
        // Params batch: settings items are TONE-pot zones now
        // (PPQN / RSNX / Ombak / Rotation / Probability); tone
        // 0.3 selects RS/NX. Previously tone >= 0.5 did.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;
        let mut sample = 0;
        let pots = [0.3, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9, 0.9];
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot(pots, buttons));
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        inputs.apply_input_snapshot(snapshot(pots, buttons));
        controller.update(&inputs, CvAssignment::Tonic, sample + 96);
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample + 192);

        assert_eq!(controller.settings.rsnx_jack_mode, RsnxJackMode::Gesture);
        assert_eq!(
            controller.take_settings_update(),
            Some(GrooveboxSettings {
                rsnx_jack_mode: RsnxJackMode::Gesture,
                ..GrooveboxSettings::default()
            })
        );
    }

    // 120 BPM at SAMPLE_RATE: quarter = 47,793 samples, step = 11,948
    // samples, maximum negative Pocket offset / grid delay =
    // 11,948 * 140 / 1000 = 1,672 samples (~17.5 ms).
    const TEST_QUARTER: u64 = 47_793;
    const TEST_GRID_DELAY: u64 = 1_672;

    // tone, chord (pattern 0), tonic (Pocket max), chord_size (density
    // max), resonance, cutoff, contour, pluck, strings (scene 0), width
    const TEST_POTS: [f32; 10] = [0.5, 0.0, 1.0, 1.0, 0.5, 0.5, 0.5, 0.5, 0.0, 0.5];

    /// Controller with the click running at 120 BPM / 1 PPQN: pulses
    /// at 0 (bar head) and TEST_QUARTER, first beat drained. The next
    /// pulse is due at 2 * TEST_QUARTER.
    fn started_controller(template: Template) -> (GrooveboxController, Inputs) {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        controller.template = template;
        controller
            .sequencer
            .as_mut()
            .unwrap()
            .set_template(template);
        let clock = controller.clock.as_mut().unwrap();
        clock.set_ppqn(1).unwrap();
        clock.on_external_pulse(0).unwrap();
        clock.on_external_pulse(TEST_QUARTER).unwrap();
        let mut inputs = inputs();
        inputs.apply_input_snapshot(snapshot(TEST_POTS, [false; 7]));
        // Drain steps 0-4 so tests start from a clean grid.
        controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER);
        (controller, inputs)
    }

    /// Run control ticks from `start` to `end`, feeding a click pulse
    /// exactly on each TEST_QUARTER boundary (next due at
    /// 2 * TEST_QUARTER), and pass every output to `inspect` with the
    /// sample it was emitted at.
    fn run_with_click(
        controller: &mut GrooveboxController,
        inputs: &mut Inputs,
        start: u64,
        end: u64,
        inspect: &mut dyn FnMut(&GrooveboxOutput, u64),
    ) {
        let mut sample = start;
        let mut next_pulse = 2 * TEST_QUARTER;
        while sample < end {
            let mut snap = snapshot(TEST_POTS, [false; 7]);
            if sample == next_pulse {
                snap.gates[1] = true;
                next_pulse += TEST_QUARTER;
            }
            inputs.apply_input_snapshot(snap);
            let output = controller.update(inputs, CvAssignment::Tonic, sample);
            inspect(&output, sample);
            sample = (sample + 96).min(next_pulse);
        }
    }

    fn step_boundary(step: u64) -> u64 {
        (step / 4) * TEST_QUARTER + (TEST_QUARTER * (step % 4)) / 4
    }

    /// Pocket offset of an audible trigger sample relative to its
    /// step grid: audible = grid + offset + grid delay, and design
    /// offsets span -14%..=+36% of a step, so the nearest step
    /// boundary to (audible - grid delay) is the trigger's grid.
    fn grid_offset(audible: u64) -> i64 {
        let rel = audible as i64 - TEST_GRID_DELAY as i64;
        let approx = (rel.max(0) as u64 * 4) / TEST_QUARTER;
        let mut best = i64::MAX;
        for step in approx.saturating_sub(2)..=approx + 2 {
            let offset = rel - step_boundary(step) as i64;
            if offset.abs() < best.abs() {
                best = offset;
            }
        }
        best
    }

    #[test]
    fn push_trigger_applies_offset_and_grid_delay_exactly() {
        for (offset, expected) in [
            (-1_672, 100_000),
            (0, 101_672),
            (300, 101_972),
            (4_301, 105_973),
        ] {
            let mut output = GrooveboxOutput::default();
            let mut quant_queue = [(0, 0); 4];
            let mut quant_queue_len = 0;
            assert!(push_trigger(
                &mut output,
                100_000,
                SequenceEvent {
                    voice: 1,
                    velocity: 100,
                    time_offset_samples: offset,
                    articulation: Articulation::default(),
                    gate_scale_milli: 1000,
                },
                MacroValues::default(),
                0.5,
                &CULTURES[STARTUP_CULTURE].kit.definition,
                Tuning::default(),
                TEST_GRID_DELAY,
                0.25,
                1_000,
                &mut quant_queue,
                &mut quant_queue_len,
            ));
            assert_eq!(output.triggers[0].sample, expected);
            assert_eq!(output.triggers[0].gate_seconds, 0.25);
            assert_eq!(quant_queue_len, 0);
        }
    }

    // Step lengths in samples at SAMPLE_RATE: 30/60/120/240/300 BPM.
    const STEP_30_BPM: u32 = 47_793;
    const STEP_60_BPM: u32 = 23_896;
    const STEP_120_BPM: u32 = 11_948;
    const STEP_240_BPM: u32 = 5_974;
    const STEP_300_BPM: u32 = 4_779;

    #[test]
    fn gate_length_scales_with_step_duration() {
        // Halving the tempo doubles the gate, for every role.
        for role in [
            Role::Colotomic,
            Role::Foundation,
            Role::KotekanUpper,
            Role::KotekanLower,
            Role::Key,
            Role::Shimmer,
        ] {
            let slow = gate_seconds(role, STEP_60_BPM);
            let fast = gate_seconds(role, STEP_120_BPM);
            assert!(
                (slow - 2.0 * fast).abs() < 0.001,
                "{role:?}: 60 BPM gate {slow} != 2x 120 BPM gate {fast}"
            );
        }
        // Concrete values at 120 BPM (125 ms step).
        assert!((gate_seconds(Role::Colotomic, STEP_120_BPM) - 2.0).abs() < 0.01);
        assert!((gate_seconds(Role::KotekanUpper, STEP_120_BPM) - 0.5).abs() < 0.01);
        assert!((gate_seconds(Role::Shimmer, STEP_120_BPM) - 0.25).abs() < 0.01);
    }

    #[test]
    fn gate_length_orders_by_role() {
        for step in [STEP_60_BPM, STEP_120_BPM, STEP_240_BPM] {
            let colotomic = gate_seconds(Role::Colotomic, step);
            let foundation = gate_seconds(Role::Foundation, step);
            let kotekan = gate_seconds(Role::KotekanUpper, step);
            let shimmer = gate_seconds(Role::Shimmer, step);
            assert!(colotomic > foundation, "step {step}");
            assert!(foundation > kotekan, "step {step}");
            assert_eq!(kotekan, gate_seconds(Role::KotekanLower, step));
            assert!(kotekan > shimmer, "step {step}");
        }
    }

    #[test]
    fn gate_length_respects_bounds_at_extreme_tempos() {
        // 30 BPM: colotomic reaches the 4 s ceiling, shimmer rings 1.0 s —
        // far beyond the old fixed 0.1 s hand mute.
        assert!((gate_seconds(Role::Colotomic, STEP_30_BPM) - 4.0).abs() < 0.01);
        assert!((gate_seconds(Role::Shimmer, STEP_30_BPM) - 1.0).abs() < 0.01);
        // 300 BPM: even the shortest gate stays above the 30 ms floor, and
        // no role overruns by more than its step count.
        assert!((gate_seconds(Role::Shimmer, STEP_300_BPM) - 0.1).abs() < 0.01);
        assert!((gate_seconds(Role::Colotomic, STEP_300_BPM) - 0.8).abs() < 0.01);
        for step in [1, STEP_300_BPM, STEP_30_BPM, u32::MAX / 2] {
            for role in [Role::Colotomic, Role::Shimmer] {
                let gate = gate_seconds(role, step);
                assert!((0.03..=4.0).contains(&gate), "{role:?} step {step}: {gate}");
            }
        }
    }

    #[test]
    fn tempo_change_affects_new_triggers_only() {
        // The gate is captured into the trigger at emission; a later push
        // at a different tempo must not retime the earlier trigger.
        let mut output = GrooveboxOutput::default();
        let mut quant_queue = [(0, 0); 4];
        let mut quant_queue_len = 0;
        let event = SequenceEvent {
            voice: 2,
            velocity: 100,
            time_offset_samples: 0,
            articulation: Articulation::default(),
            gate_scale_milli: 1000,
        };
        let slow_gate = gate_seconds(Role::KotekanUpper, STEP_60_BPM);
        let fast_gate = gate_seconds(Role::KotekanUpper, STEP_240_BPM);
        assert!(push_trigger(
            &mut output,
            0,
            event,
            MacroValues::default(),
            0.5,
            &CULTURES[STARTUP_CULTURE].kit.definition,
            Tuning::default(),
            0,
            slow_gate,
            1_000,
            &mut quant_queue,
            &mut quant_queue_len,
        ));
        assert!(push_trigger(
            &mut output,
            100_000,
            event,
            MacroValues::default(),
            0.5,
            &CULTURES[STARTUP_CULTURE].kit.definition,
            Tuning::default(),
            0,
            fast_gate,
            1_000,
            &mut quant_queue,
            &mut quant_queue_len,
        ));
        assert_eq!(output.triggers[0].gate_seconds, slow_gate);
        assert_eq!(output.triggers[1].gate_seconds, fast_gate);
    }

    #[test]
    fn controller_emits_role_gates_at_current_tempo() {
        // started_controller clicks at 120 BPM; every emitted trigger
        // must carry the gate for its voice's role at that step length.
        let (mut controller, mut inputs) = started_controller(Template::Straight);
        let mut seen = [false; 6];
        let mut gates = [(0_u8, 0.0_f32); 256];
        let mut gate_count = 0;
        run_with_click(
            &mut controller,
            &mut inputs,
            TEST_QUARTER,
            TEST_QUARTER + 4_000 * 96,
            &mut |output, _sample| {
                for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                    // Ornaments ring at a scaled gate by design.
                    if trigger.ornament {
                        continue;
                    }
                    gates[gate_count] = (trigger.voice, trigger.gate_seconds);
                    gate_count += 1;
                }
            },
        );
        for (voice, gate) in gates[..gate_count].iter() {
            let role = controller
                .sequencer
                .as_ref()
                .unwrap()
                .voice_role(*voice)
                .unwrap();
            let expected = gate_seconds(role, STEP_120_BPM);
            assert!(
                (gate - expected).abs() < 0.01,
                "voice {voice} gate {gate} != {expected}"
            );
            seen[*voice as usize] = true;
        }
        assert!(
            seen.iter().filter(|hit| **hit).count() >= 3,
            "seen {seen:?}"
        );
    }

    #[test]
    fn negative_pocket_offsets_sound_early_relative_to_delayed_grid() {
        let (mut controller, mut inputs) = started_controller(Template::RominimalWobble);
        let mut early = 0;
        let mut late = 0;
        // Two bars of 1 kHz control ticks at full Pocket.
        run_with_click(
            &mut controller,
            &mut inputs,
            TEST_QUARTER,
            TEST_QUARTER + 4_000 * 96,
            &mut |output, sample| {
                for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                    // The lookahead emitted it before it must sound: a
                    // negative offset is never clamped into the past.
                    assert!(
                        trigger.sample >= sample,
                        "trigger at {} emitted at {sample}",
                        trigger.sample
                    );
                    if trigger.ornament {
                        // Grace notes precede their accent by
                        // design; the no-past assertion above is
                        // their scheduling guarantee.
                        continue;
                    }
                    let offset = grid_offset(trigger.sample);
                    assert!(
                        offset >= -(TEST_GRID_DELAY as i64),
                        "offset {offset} below lookahead bound"
                    );
                    if offset < 0 {
                        early += 1;
                    } else if offset > 0 {
                        late += 1;
                    }
                }
            },
        );
        // Pushing voices sound early relative to the delayed grid,
        // laid-back voices late; neither crosses the bound.
        assert!(early > 0, "no early triggers");
        assert!(late > 0, "no late triggers");
    }

    #[test]
    fn zero_offset_triggers_stay_on_the_delayed_grid() {
        let (mut controller, mut inputs) = started_controller(Template::Straight);
        let mut triggers = 0;
        run_with_click(
            &mut controller,
            &mut inputs,
            TEST_QUARTER,
            TEST_QUARTER + 4_000 * 96,
            &mut |output, _sample| {
                for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                    if trigger.ornament {
                        continue;
                    }
                    // Exactly grid + grid delay: relative timing unchanged.
                    assert_eq!(grid_offset(trigger.sample), 0);
                    triggers += 1;
                }
            },
        );
        assert!(triggers > 0);
    }

    #[test]
    fn control_timing_tracks_audio_sample_count_without_drift() {
        let (mut controller, mut inputs) = started_controller(Template::Straight);
        // Control ticks jitter and average 96 samples instead of the exact
        // 95.586: a synthetic 1 kHz sample clock would drift ~26,000
        // samples (~270 ms) over this run. Deriving time from the audio
        // sample count keeps every trigger exactly on the grid. Click
        // pulses are fed exactly on their grid boundaries.
        let increments = [80_u64, 112, 96, 96];
        let mut sample = TEST_QUARTER;
        let mut next_pulse = 2 * TEST_QUARTER;
        let mut last_injected = sample;
        let mut triggers = 0;
        for tick in 0..60_000 {
            while next_pulse <= sample {
                let mut snap = snapshot(TEST_POTS, [false; 7]);
                snap.gates[1] = true;
                inputs.apply_input_snapshot(snap);
                let output = controller.update(&inputs, CvAssignment::Tonic, next_pulse);
                for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                    if trigger.ornament {
                        continue;
                    }
                    assert_eq!(grid_offset(trigger.sample), 0);
                    triggers += 1;
                }
                next_pulse += TEST_QUARTER;
            }
            inputs.apply_input_snapshot(snapshot(TEST_POTS, [false; 7]));
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            last_injected = sample;
            for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                if trigger.ornament {
                    continue;
                }
                assert_eq!(grid_offset(trigger.sample), 0);
                triggers += 1;
            }
            sample += increments[tick % increments.len()];
        }
        assert_eq!(controller.sample, last_injected);
        assert!(triggers > 500, "triggers={triggers}");
    }

    #[test]
    fn metal_gesture_cycles_irama_through_unity_at_bar_heads() {
        // Batch 8 (review K-5): unity -> double -> half -> unity, so
        // 1x is always reachable; changes land only at bar heads.
        let mut irama = IRAMA_UNITY;
        let mut gesture = MetalGesture::default();
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        apply_bar_head_gesture(
            clock_event(1, 1),
            GestureKind::Irama,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_UNITY);
        apply_bar_head_gesture(
            clock_event(1, 0),
            GestureKind::Irama,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_DOUBLE);
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        apply_bar_head_gesture(
            clock_event(2, 0),
            GestureKind::Irama,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_HALF);
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        apply_bar_head_gesture(
            clock_event(3, 0),
            GestureKind::Irama,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_UNITY);
    }

    #[test]
    fn repeated_gesture_requests_advance_multiple_states() {
        let mut irama = IRAMA_UNITY;
        let mut gesture = MetalGesture::default();
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        apply_bar_head_gesture(
            clock_event(1, 0),
            GestureKind::Irama,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_HALF);
        // Other cultures remain no-ops and cancel pending metal steps.
        request_gesture(
            GestureKind::Irama,
            &mut gesture,
            &mut LayakariGesture::default(),
        );
        apply_bar_head_gesture(
            clock_event(2, 0),
            GestureKind::Stub,
            &mut irama,
            &mut gesture,
        );
        assert_eq!(irama, IRAMA_HALF);
    }

    #[test]
    fn layakari_gesture_cycles_subdivisions_and_resets() {
        // Phase 12 (spec 6.6.3): 1 -> 3 -> 5 -> 7 -> 9 -> 1;
        // repeated requests advance multiple states; reset (on
        // culture commit) returns to 1.
        let mut metal = MetalGesture::default();
        let mut layakari = LayakariGesture::default();
        assert_eq!(layakari.subdivisions(), 1);
        for want in [3, 5, 7, 9, 1, 3] {
            assert_eq!(
                request_gesture(GestureKind::Layakari, &mut metal, &mut layakari),
                Some(want)
            );
        }
        layakari.reset();
        assert_eq!(layakari.subdivisions(), 1);
        // Other gestures do not touch the layakari state.
        assert_eq!(
            request_gesture(GestureKind::Stub, &mut metal, &mut layakari),
            None
        );
        assert_eq!(layakari.subdivisions(), 1);
    }

    #[test]
    fn quantized_pots_have_hysteresis() {
        // Scene boundary at 0.25: jitter around it must not flicker.
        assert_eq!(quantized_with_hysteresis(0.26, 0, 4), 0);
        assert_eq!(quantized_with_hysteresis(0.29, 0, 4), 1);
        assert_eq!(quantized_with_hysteresis(0.24, 1, 4), 1);
        assert_eq!(quantized_with_hysteresis(0.21, 1, 4), 0);
        assert_eq!(quantized_with_hysteresis(1.0, 0, 4), 3);
        assert_eq!(quantized_with_hysteresis(0.0, 3, 4), 0);
        // Pattern boundary at 0.5.
        assert_eq!(quantized_with_hysteresis(0.52, 0, 2), 0);
        assert_eq!(quantized_with_hysteresis(0.54, 0, 2), 1);
        assert_eq!(quantized_with_hysteresis(0.48, 1, 2), 1);
    }

    #[test]
    fn quant_width_is_musical_and_bounded() {
        assert_eq!(quant_width_samples(11_948), QUANT_MAX_SAMPLES); // 120 BPM: step/4 capped at 25 ms
        assert_eq!(quant_width_samples(8_000), 2_000); // step/4 inside bounds
        assert_eq!(quant_width_samples(1_000), QUANT_MIN_SAMPLES);
        assert_eq!(quant_width_samples(1_000_000), QUANT_MAX_SAMPLES);
        assert!(QUANT_MIN_SAMPLES >= SAMPLE_RATE as u64 / 100);
    }

    #[test]
    fn pattern_change_commits_at_bar_head_and_template_cycle_shows_led() {
        let (mut controller, mut inputs) = started_controller(Template::Straight);
        // Move the Pattern pot (chord, index 1) to the second preset
        // mid-bar: it must pend, not tear the current bar.
        let mut pots = TEST_POTS;
        pots[1] = 0.9;
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 96);
        assert_eq!(controller.pattern_index, 0);
        assert_eq!(controller.pending_pattern, Some(1));
        // Run to the next bar head (4 quarters from 0); pattern
        // commits there.
        let mut sample = TEST_QUARTER + 192;
        let mut next_pulse = 2 * TEST_QUARTER;
        while sample <= 4 * TEST_QUARTER + 200 {
            let mut snap = snapshot(pots, [false; 7]);
            if sample >= next_pulse {
                snap.gates[1] = true;
                next_pulse += TEST_QUARTER;
            }
            inputs.apply_input_snapshot(snap);
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        assert_eq!(controller.pattern_index, 1);
        assert_eq!(controller.pending_pattern, None);

        // ARP button cycles implemented templates and shows the slot
        // on the LED column; reserved slots never appear.
        let mut seen = [0_u8; 6];
        for slot in seen.iter_mut() {
            let mut buttons = [false; 7];
            buttons[2] = true;
            inputs.apply_input_snapshot(snapshot(TEST_POTS, buttons));
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
            *slot = controller.template.slot();
            assert!(
                output.leds[(*slot - 1) as usize],
                "slot {slot} LED not shown"
            );
            inputs.apply_input_snapshot(snapshot(TEST_POTS, [false; 7]));
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        assert_eq!(seen, [2, 3, 4, 5, 6, 1]);
    }

    #[test]
    fn felt_tempo_follows_irama_state() {
        let (mut controller, mut inputs) = started_controller(Template::Straight);
        inputs.apply_input_snapshot(snapshot(TEST_POTS, [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 96);
        assert_eq!(output.felt_tempo_milli_bpm, 120_000);
        controller.irama = IRAMA_DOUBLE;
        let output = controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 192);
        assert_eq!(output.felt_tempo_milli_bpm, 240_000);
        controller.irama = IRAMA_HALF;
        let output = controller.update(&inputs, CvAssignment::Tonic, TEST_QUARTER + 288);
        assert_eq!(output.felt_tempo_milli_bpm, 60_000);
    }

    fn clock_event(bar: u64, step: u8) -> ClockEvent {
        ClockEvent {
            bar,
            step,
            subdivision: 0,
            sample: 0,
        }
    }
    #[test]
    fn stereo_tap_toggles_phrase_lock_and_persists_it() {
        // Button indices: 0 trigger, 1 rsnx, 2 arp, 3 group,
        // 4 stereo, 5 cv_assignment, 6 scale.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let tap_stereo = |controller: &mut GrooveboxController,
                          inputs: &mut Inputs,
                          sample: u64|
         -> GrooveboxOutput {
            let mut buttons = [false; 7];
            buttons[4] = true;
            inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
            controller.update(inputs, CvAssignment::Tonic, sample);
            inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
            controller.update(inputs, CvAssignment::Tonic, sample + 96)
        };
        let output = tap_stereo(&mut controller, &mut inputs, 0);
        assert!(output.locked);
        assert!(controller.is_locked());
        let saved = controller.take_settings_update().expect("lock persisted");
        assert!(saved.lock.is_some());
        // LED 7 is the standing lock indicator (after the brief
        // all-on confirmation display expires).
        let mut output = output;
        for tick in 0..600 {
            inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
            output = controller.update(&inputs, CvAssignment::Tonic, 192 + tick * 96);
        }
        assert!(output.leds[7]);
        assert!(!output.leds[6]);
        // Second tap releases and persists the release.
        let output = tap_stereo(&mut controller, &mut inputs, 100_000);
        assert!(!output.locked);
        let saved = controller.take_settings_update().expect("unlock persisted");
        assert_eq!(saved.lock, None);
    }

    #[test]
    fn stereo_chords_cycle_window_without_toggling_lock() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        // Hold STEREO, tap ARP: window steps 16 -> 12.
        let mut buttons = [false; 7];
        buttons[4] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 0);
        buttons[2] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        let output = controller.update(&inputs, CvAssignment::Tonic, 96);
        assert_eq!(output.window.steps, 12);
        assert!(!output.locked);
        // Release both: chord suppresses the lock tap-toggle.
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Tonic, 192);
        assert!(!output.locked);
        let saved = controller.take_settings_update().expect("window persisted");
        assert_eq!(saved.window.steps, 12);
        // Hold STEREO, tap GROUP: window bars 4 -> 2, and the
        // culture does not cycle.
        let culture = controller.culture;
        let mut buttons = [false; 7];
        buttons[4] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 288);
        buttons[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        let output = controller.update(&inputs, CvAssignment::Tonic, 384);
        assert_eq!(output.window, LoopWindow { steps: 12, bars: 2 });
        assert_eq!(controller.culture, culture);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 480);
        assert!(!controller.is_locked());
    }

    #[test]
    fn led_state_readout_is_unambiguous() {
        // Every (steps, bars, locked) state has a distinct
        // readout frame on each page, and the pages differ.
        let mut _frames = [[false; 8]; 60];
        let mut frame_count = 0;
        for steps in [16_u8, 12, 8, 6, 4] {
            for bars in [4_u8, 2, 1] {
                for locked in [false, true] {
                    let window = LoopWindow { steps, bars };
                    let steps_frame = window_readout_leds(window, locked, false);
                    let bars_frame = window_readout_leds(window, locked, true);
                    assert!(!steps_frame[5], "steps page marker off");
                    assert!(bars_frame[5], "bars page marker on");
                    assert_eq!(steps_frame[6], !window.is_full());
                    assert_eq!(steps_frame[7], locked);
                    assert_eq!(bars_frame[6], !window.is_full());
                    assert_eq!(bars_frame[7], locked);
                    _frames[frame_count] = steps_frame;
                    _frames[frame_count + 1] = bars_frame;
                    frame_count += 2;
                }
            }
        }
        // Each page encodes its own dimension unambiguously:
        // distinct widths give distinct steps bars, distinct
        // bar counts give distinct bars bars.
        let steps_bars: [[bool; 8]; 5] = [16_u8, 12, 8, 6, 4]
            .map(|steps| window_readout_leds(LoopWindow { steps, bars: 4 }, false, false));
        for (index, frame) in steps_bars.iter().enumerate() {
            for other in &steps_bars[index + 1..] {
                assert_ne!(frame[..5], other[..5]);
            }
        }
        let bars_bars: [[bool; 8]; 3] = [4_u8, 2, 1]
            .map(|bars| window_readout_leds(LoopWindow { steps: 16, bars }, false, true));
        for (index, frame) in bars_bars.iter().enumerate() {
            for other in &bars_bars[index + 1..] {
                assert_ne!(frame[..3], other[..3]);
            }
        }
        assert_eq!(frame_count, 60);
        // Spot-check the bar lengths.
        let frame = window_readout_leds(LoopWindow { steps: 12, bars: 2 }, true, false);
        assert_eq!(frame, [true, true, true, true, false, false, true, true]);
        let frame = window_readout_leds(LoopWindow { steps: 12, bars: 2 }, true, true);
        assert_eq!(frame, [true, true, false, false, false, true, true, true]);
    }

    #[test]
    fn stereo_hold_shows_state_and_click_blinks_narrowed_marker_off() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        // Narrow the window to 12 steps via STEREO+ARP.
        let mut buttons = [false; 7];
        buttons[4] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 0);
        buttons[2] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        let output = controller.update(&inputs, CvAssignment::Tonic, 96);
        // Held readout: steps page forced, 12 steps = 4 lit,
        // narrowed marker on, lock marker off.
        assert_eq!(
            output.leds,
            [true, true, true, true, false, false, true, false]
        );
        // Release both; narrowed marker stays steady.
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let mut output = controller.update(&inputs, CvAssignment::Tonic, 192);
        for tick in 0..1_300 {
            inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
            output = controller.update(&inputs, CvAssignment::Tonic, 288 + tick * 96);
        }
        assert!(output.leds[6], "narrowed marker steady");
        assert!(!output.leds[7], "not locked");
        // A click pulse blinks the narrowed marker off instead
        // of masquerading as it.
        let mut click = snapshot([0.5; 10], [false; 7]);
        click.gates[1] = true;
        inputs.apply_input_snapshot(click);
        let output = controller.update(&inputs, CvAssignment::Tonic, 200_000);
        assert!(!output.leds[6], "click inverts narrowed marker");
    }

    #[test]
    fn persisted_lock_and_window_are_restored_at_startup() {
        let mut sequencer_settings = GrooveboxSettings::default();
        sequencer_settings.window = LoopWindow::new(12, 2).unwrap();
        let mut controller = GrooveboxController::with_settings(1, sequencer_settings);
        assert_eq!(
            controller.sequencer.as_ref().unwrap().window(),
            LoopWindow { steps: 12, bars: 2 }
        );
        // Lock, persist, reboot from the saved record.
        controller.toggle_lock();
        let saved = controller.take_settings_update().unwrap();
        assert!(saved.lock.is_some());
        let rebooted = GrooveboxController::with_settings(1, saved);
        assert!(rebooted.is_locked());
        assert_eq!(rebooted.template, saved.lock.unwrap().template);
    }

    #[test]
    fn ombak_rotation_probability_base_plus_assignable_cv() {
        // Params batch: base values come from persisted
        // settings; the assignable CV adds on top with the
        // usual clamp(base + CV/5) convention. Defaults keep
        // the previous sound (ombak 0.25, rotation 0, prob 1).
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Ombak, 0);
        assert!((output.ombak - 0.25).abs() < 0.01);
        assert_eq!(output.rotation, 0);
        assert_eq!(output.probability, u8::MAX);
        assert!((output.macros.ombak - output.ombak).abs() < 1e-6);

        // +2.5 V on the assignable jack: ombak 0.25 -> 0.75.
        let mut snap = snapshot([0.5; 10], [false; 7]);
        snap.cvs[2] = Some(2.5);
        inputs.apply_input_snapshot(snap);
        let output = controller.update(&inputs, CvAssignment::Ombak, 96);
        assert!((output.ombak - 0.75).abs() < 0.01, "ombak {}", output.ombak);
        // Same voltage assigned to Rotation: 0 -> 0.5 -> step 8
        // (rounded), and to Probability from a 0.65 base.
        let output = controller.update(&inputs, CvAssignment::Rotation, 192);
        assert_eq!(output.rotation, 8);
        let mut settings = GrooveboxSettings::default();
        settings.probability = 166;
        settings.ombak = 128;
        settings.rotation = 4;
        let mut controller = GrooveboxController::with_settings(1, settings);
        let mut snap = snapshot([0.5; 10], [false; 7]);
        snap.cvs[2] = Some(-2.5);
        inputs.apply_input_snapshot(snap);
        let output = controller.update(&inputs, CvAssignment::Probability, 0);
        // 166/255 - 0.5 = 0.151 -> 38.
        assert!((output.probability as i32 - 38).abs() <= 1);
        // Unassigned targets fall back to their base values.
        assert!((output.ombak - 0.5).abs() < 0.01);
        assert_eq!(output.rotation, 4);
    }

    #[test]
    fn settings_zones_cycle_ombak_rotation_probability() {
        // TONE zones 2/3/4/5 select Ombak/Rotation/
        // Probability/Interaction (six zones); RESET
        // short-press cycles each value and persists.
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        controller.settings_mode = true;
        let mut inputs = inputs();
        let tap_reset =
            |controller: &mut GrooveboxController, inputs: &mut Inputs, tone: f32, sample: u64| {
                let mut pots = [0.5; 10];
                pots[0] = tone;
                let mut buttons = [false; 7];
                buttons[1] = true;
                inputs.apply_input_snapshot(snapshot(pots, buttons));
                controller.update(inputs, CvAssignment::Tonic, sample);
                inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
                controller.update(inputs, CvAssignment::Tonic, sample + 96)
            };
        // Ombak zone (tone 0.42): 64 -> 96.
        tap_reset(&mut controller, &mut inputs, 0.42, 0);
        assert_eq!(controller.settings.ombak, 96);
        // Rotation zone (tone 0.58): 0 -> 1 -> 2.
        tap_reset(&mut controller, &mut inputs, 0.58, 192);
        tap_reset(&mut controller, &mut inputs, 0.58, 384);
        assert_eq!(controller.settings.rotation, 2);
        // Probability zone (tone 0.75): 255 -> 230.
        tap_reset(&mut controller, &mut inputs, 0.75, 576);
        assert_eq!(controller.settings.probability, 230);
        // Interaction zone (tone 0.92): 128 -> 166.
        tap_reset(&mut controller, &mut inputs, 0.92, 768);
        assert_eq!(controller.settings.interaction, 166);
        let saved = controller.take_settings_update().expect("params persisted");
        assert_eq!(saved.ombak, 96);
        assert_eq!(saved.rotation, 2);
        assert_eq!(saved.probability, 230);
        assert_eq!(saved.interaction, 166);
    }

    #[test]
    fn quant_gate_pulses_on_voice_zero_hits() {
        // QUANT audit (2026-12-19): the jack must pulse when
        // voice 0 sounds. Feed PPQN-4 click (one pulse per
        // 16th step) at 120 BPM for two bars and require both
        // voice-0 triggers and quant_gate highs, with the gate
        // returning low between pulses.
        let mut controller = GrooveboxController::with_settings(7, GrooveboxSettings::default());
        let mut inputs = inputs();
        let step_samples = TEST_QUARTER / 4;
        let mut sample = 0u64;
        let mut next_pulse = 0u64;
        let mut voice_zero_triggers = 0usize;
        let mut quant_high_ticks = 0usize;
        let mut quant_low_ticks = 0usize;
        while sample <= TEST_QUARTER * 8 {
            let mut snap = snapshot([0.85; 10], [false; 7]);
            if sample >= next_pulse {
                snap.gates[1] = true;
                next_pulse += step_samples;
            }
            inputs.apply_input_snapshot(snap);
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            voice_zero_triggers += output.triggers[..output.trigger_count as usize]
                .iter()
                .filter(|trigger| trigger.voice == 0)
                .count();
            if output.quant_gate {
                quant_high_ticks += 1;
            } else {
                quant_low_ticks += 1;
            }
            sample += 96;
        }
        assert!(voice_zero_triggers > 0, "voice 0 must sound");
        assert!(quant_high_ticks > 0, "QUANT must pulse on voice-0 hits");
        assert!(quant_low_ticks > quant_high_ticks, "QUANT must return low");
    }
}
