// SPDX-License-Identifier: GPL-3.0-or-later
use arplus_dsp::kit::MacroValues;

use crate::clock::{ClockEngine, ClockEvent, PPQN_OPTIONS};
use crate::groovebox_settings::{GrooveboxSettings, RsnxJackMode};
use crate::inputs::Inputs;
use crate::parameters::CvAssignment;
use crate::sequencer::{
    max_pocket_offset_samples, PatternSource, SequenceEvent, SequenceParameters, Sequencer,
    Template, MAX_EVENTS_PER_STEP, METAL_SEQUENCER_KIT,
};

const SAMPLE_RATE: u32 = 95_586;
const MAX_TICK_EVENTS: usize = MAX_EVENTS_PER_STEP;
const DEFAULT_TEMPO_MILLI_BPM: u64 = 120_000;
const SETTINGS_HOLD_TICKS: usize = 1_000;
/// Holding RESET this long (past the settings toggle at
/// `SETTINGS_HOLD_TICKS`) stops the internal clock. There is no dedicated
/// Run/Stop control: external clock presence is run/stop, tap tempo starts
/// the internal clock, and this hold stops it.
const STOP_HOLD_TICKS: usize = 2_000;
/// Poll horizon margin beyond the grid delay: one control tick plus one
/// audio block. The audible grid is delayed by exactly the maximum Pocket
/// offset magnitude (see `max_pocket_offset_samples`); this margin only
/// makes events be *emitted* earlier so a maximally negative offset still
/// reaches the audio queue before its sample arrives. It adds no latency.
const EMISSION_MARGIN_SAMPLES: u64 = (SAMPLE_RATE / 1_000 + 1) as u64 + 64;

const METAL_GROUP: u8 = 0;
const IRAMA_HALF: u8 = 0;
const IRAMA_DOUBLE: u8 = u8::MAX;

trait Gesture {
    fn request(&mut self);
    fn on_bar_head(&mut self, irama: &mut u8);
}

#[derive(Default)]
struct MetalGesture {
    queued_toggle: bool,
}

impl MetalGesture {
    fn cancel_pending(&mut self) {
        self.queued_toggle = false;
    }
}

impl Gesture for MetalGesture {
    fn request(&mut self) {
        self.queued_toggle = !self.queued_toggle;
    }

    fn on_bar_head(&mut self, irama: &mut u8) {
        if self.queued_toggle {
            *irama = if *irama > 127 {
                IRAMA_HALF
            } else {
                IRAMA_DOUBLE
            };
            self.queued_toggle = false;
        }
    }
}

struct StubGesture;

impl Gesture for StubGesture {
    fn request(&mut self) {}

    fn on_bar_head(&mut self, _irama: &mut u8) {}
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScheduledTrigger {
    pub sample: u64,
    pub voice: u8,
    pub velocity: u8,
    pub macros: MacroValues,
    pub width: f32,
}

#[derive(Clone, Copy)]
pub struct GrooveboxOutput {
    pub macros: MacroValues,
    pub width: f32,
    pub triggers: [ScheduledTrigger; MAX_TICK_EVENTS],
    pub trigger_count: u8,
    pub led_levels: [u8; 8],
    pub quant_trigger: bool,
    pub fault: bool,
    pub pending_switch: bool,
    pub confirming: bool,
    pub settings_mode: bool,
}

impl Default for GrooveboxOutput {
    fn default() -> Self {
        Self {
            macros: MacroValues::default(),
            width: 0.5,
            triggers: [ScheduledTrigger::default(); MAX_TICK_EVENTS],
            trigger_count: 0,
            led_levels: [0; 8],
            quant_trigger: false,
            fault: false,
            pending_switch: false,
            confirming: false,
            settings_mode: false,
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
    quant_due_sample: Option<u64>,
    macros: MacroValues,
    width: f32,
    density: u8,
    scene: u8,
    pocket: f32,
    pocket_target: f32,
    pocket_initialized: bool,
    pattern_index: u8,
    template: Template,
    pending_group: Option<u8>,
    group: u8,
    activity: [u8; 6],
    tick: u32,
    confirm_ticks: u8,
    settings_mode: bool,
    reset_long_press_handled: bool,
    reset_stop_handled: bool,
    reset_pressed_in_settings: bool,
    settings_select_rsnx: bool,
    settings: GrooveboxSettings,
    settings_dirty: bool,
    irama: u8,
    metal_gesture: MetalGesture,
    sequence_position: (u64, u8),
    last_clock_step: Option<u8>,
    step_offset: u8,
    fault: bool,
}

impl GrooveboxController {
    pub fn with_settings(seed: u64, settings: GrooveboxSettings) -> Self {
        let (clock, clock_failed) = match ClockEngine::new(SAMPLE_RATE) {
            Ok(clock) => (Some(clock), false),
            Err(_) => (None, true),
        };
        let (sequencer, sequencer_failed) = match Sequencer::new(
            PatternSource::Preset(0),
            seed as u32,
            Template::Straight,
            METAL_SEQUENCER_KIT,
        ) {
            Ok(sequencer) => (Some(sequencer), false),
            Err(_) => (None, true),
        };

        Self {
            clock,
            sequencer,
            seed: seed as u32,
            sample: 0,
            poll_horizon: 0,
            quant_due_sample: None,
            macros: MacroValues::default(),
            width: 0.5,
            density: u8::MAX,
            scene: 0,
            pocket: 0.5,
            pocket_target: 0.5,
            pocket_initialized: false,
            pattern_index: 0,
            template: Template::Straight,
            pending_group: None,
            group: 0,
            activity: [0; 6],
            tick: 0,
            confirm_ticks: 0,
            settings_mode: false,
            reset_long_press_handled: false,
            reset_stop_handled: false,
            reset_pressed_in_settings: false,
            settings_select_rsnx: false,
            settings,
            settings_dirty: false,
            irama: 128,
            metal_gesture: MetalGesture::default(),
            sequence_position: (0, 15),
            last_clock_step: None,
            step_offset: 0,
            fault: clock_failed || sequencer_failed,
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
    /// audible grid is delayed by exactly the maximum Pocket offset
    /// magnitude at the current tempo (`max_pocket_offset_samples`, 8% of a
    /// step — 955 samples ≈ 10 ms at 120 BPM and this sample rate), and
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
                RsnxJackMode::Reset => {
                    if let Some(clock) = self.clock.as_mut() {
                        self.fault |= clock.reset(self.sample).is_err();
                        self.sequence_position = (0, 15);
                        self.last_clock_step = None;
                        self.step_offset = 0;
                    }
                }
                RsnxJackMode::Gesture => request_gesture(self.group, &mut self.metal_gesture),
            }
        }
        if let Some(clock) = self.clock.as_mut() {
            if inputs.gates.trigger.triggered() {
                self.fault |= clock.on_external_pulse(self.sample).is_err();
            }
        }

        let mut output = GrooveboxOutput {
            macros: self.macros,
            width: self.width,
            ..GrooveboxOutput::default()
        };
        if let (Some(clock), Some(sequencer)) = (self.clock.as_mut(), self.sequencer.as_ref()) {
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
                    if let Some(group) = self.pending_group.take() {
                        self.group = group;
                        self.confirm_ticks = 20;
                    }
                }
                apply_bar_head_gesture(event, self.group, &mut self.irama, &mut self.metal_gesture);
                let base_step = event.step;
                let event = map_clock_step(event, self.step_offset);
                if event.subdivision == 0 {
                    self.last_clock_step = Some(base_step);
                    self.sequence_position = (event.bar, event.step);
                }
                let parameters = SequenceParameters {
                    density: self.density,
                    scene_index: self.scene,
                    pocket: (self.pocket * u8::MAX as f32) as u8,
                    irama: self.irama,
                    step_length_samples,
                };
                if !append_sequence_events(
                    sequencer,
                    &mut output,
                    event,
                    parameters,
                    self.macros,
                    self.width,
                    grid_delay,
                    &mut self.quant_due_sample,
                ) {
                    self.fault = true;
                }
            }
        }

        // Fire the QUANT pulse when the voice-0 trigger actually sounds on
        // the delayed grid, not when it was emitted into the lookahead.
        if self.quant_due_sample.is_some_and(|due| due <= self.sample) {
            output.quant_trigger = true;
            self.quant_due_sample = None;
        }

        output.led_levels = self.led_levels();
        output.fault = self.fault;
        output.pending_switch = self.pending_group.is_some();
        output.confirming = self.confirm_ticks > 0;
        output.settings_mode = self.settings_mode;
        self.fault = false;
        output
    }

    pub fn set_voice_activity(&mut self, activity: [u8; 6]) {
        self.activity = activity;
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
        let pattern =
            (libm::floorf(sum_cv(inputs.pots.chord.value(), inputs.cvs.chord.value()) * 2.0) as u8)
                .min(1);

        if let Some(value) = inputs.cvs.tone.value() {
            self.macros.tune = (tone + value * 0.5).clamp(0.0, 1.0);
        } else {
            self.macros.tune = tone.clamp(0.0, 1.0);
        }
        match cv_assignment {
            CvAssignment::Tonic => density = sum_cv(density, inputs.cvs.assignable.value()),
            CvAssignment::Size => scene = sum_cv(scene, inputs.cvs.assignable.value()),
            CvAssignment::Arp | CvAssignment::Pluck => {
                decay = sum_cv(decay, inputs.cvs.assignable.value())
            }
            CvAssignment::Group => {
                pocket_target = sum_cv(pocket_target, inputs.cvs.assignable.value())
            }
            CvAssignment::Scale => width = sum_cv(width, inputs.cvs.assignable.value()),
            CvAssignment::Strings => scene = sum_cv(scene, inputs.cvs.assignable.value()),
            CvAssignment::Width => width = sum_cv(width, inputs.cvs.assignable.value()),
        }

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
        self.macros.sympathy_body = sympathy_body;
        self.macros.decay = decay.clamp(0.0, 1.0);
        self.width = width.clamp(0.0, 1.0);
        self.density = (density.clamp(0.0, 1.0) * u8::MAX as f32) as u8;
        self.scene = ((scene.clamp(0.0, 1.0) * 4.0) as u8).min(3);

        if pattern != self.pattern_index {
            if let Some(sequencer) = self.sequencer.as_mut() {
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
        if inputs.buttons.arp.clicked() {
            self.template =
                Template::from_slot(self.template.slot() % 8 + 1).unwrap_or(Template::Straight);
            if let Some(sequencer) = self.sequencer.as_mut() {
                sequencer.set_template(self.template);
            }
        }
        if inputs.buttons.group.clicked() {
            let current = self.pending_group.unwrap_or(self.group);
            self.pending_group = Some(current.wrapping_add(1) % 6);
        }
    }

    fn update_settings_input(&mut self, inputs: &Inputs) {
        let button = &inputs.buttons.rsnx;
        if self.settings_mode {
            self.settings_select_rsnx = inputs.pots.tone.value() >= 0.5;
        }
        if button.clicked() {
            self.reset_pressed_in_settings = self.settings_mode;
            self.reset_long_press_handled = false;
            self.reset_stop_handled = false;
            // Tap tempo measures the press edge, not the release, so hold
            // duration does not jitter the tempo. If this press turns into
            // a settings long-press, the tap is a stale-series start and
            // leaves a running clock undisturbed (see ClockEngine::on_tap).
            if !self.settings_mode {
                if let Some(clock) = self.clock.as_mut() {
                    self.fault |= clock.on_tap(self.sample).is_err();
                }
            }
        }
        if button.pressed()
            && button.held_for() >= SETTINGS_HOLD_TICKS
            && !self.reset_long_press_handled
        {
            self.settings_mode = !self.settings_mode;
            self.reset_long_press_handled = true;
        }
        if button.pressed() && button.held_for() >= STOP_HOLD_TICKS && !self.reset_stop_handled {
            self.reset_stop_handled = true;
            if let Some(clock) = self.clock.as_mut() {
                clock.stop_internal();
            }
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
        if pressed_in_settings && self.settings_mode {
            self.cycle_selected_setting();
        }
    }

    fn cycle_selected_setting(&mut self) {
        if !self.settings_select_rsnx {
            if let Some(clock) = self.clock.as_mut() {
                let current = clock.ppqn();
                let index = PPQN_OPTIONS
                    .iter()
                    .position(|value| *value == current)
                    .unwrap_or(2);
                let next = PPQN_OPTIONS[(index + 1) % PPQN_OPTIONS.len()];
                self.fault |= clock.set_ppqn(next).is_err();
            }
        } else {
            self.settings.rsnx_jack_mode = match self.settings.rsnx_jack_mode {
                RsnxJackMode::Reset => RsnxJackMode::Gesture,
                RsnxJackMode::Gesture => RsnxJackMode::Reset,
            };
            self.settings_dirty = true;
        }
    }

    fn led_levels(&mut self) -> [u8; 8] {
        if self.settings_mode {
            let mut levels = [0; 8];
            if self.settings_select_rsnx {
                levels[if self.settings.rsnx_jack_mode == RsnxJackMode::Gesture {
                    1
                } else {
                    0
                }] = 15;
                levels[6] = 15;
            } else {
                let ppqn = self.clock.as_ref().map(|clock| clock.ppqn()).unwrap_or(4);
                let index = PPQN_OPTIONS
                    .iter()
                    .position(|value| *value == ppqn)
                    .unwrap_or(2);
                levels[index] = 15;
                levels[7] = 15;
            }
            return levels;
        }
        if self.pending_group.is_some() && self.tick % 500 < 250 {
            return [0; 8];
        }
        if self.confirm_ticks > 0 {
            self.confirm_ticks -= 1;
            return [0; 8];
        }
        let mut levels = [0; 8];
        if self.activity.iter().any(|level| *level > 0) {
            levels[..6].copy_from_slice(&self.activity);
        } else if let Some(sequencer) = self.sequencer.as_ref() {
            for (step, level) in levels.iter_mut().enumerate() {
                let mask = (1_u16 << (step * 2)) | (1_u16 << (step * 2 + 1));
                if sequencer.pattern().hits.iter().any(|hits| hits & mask != 0) {
                    *level = 8;
                }
            }
        }
        levels
    }
}

fn push_trigger(
    output: &mut GrooveboxOutput,
    event_sample: u64,
    event: SequenceEvent,
    macros: MacroValues,
    width: f32,
    grid_delay: u64,
    quant_due_sample: &mut Option<u64>,
) -> bool {
    let index = output.trigger_count as usize;
    if index >= output.triggers.len() {
        return false;
    }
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
        macros,
        width,
    };
    output.trigger_count += 1;
    if event.voice == 0 {
        *quant_due_sample = Some(match *quant_due_sample {
            Some(due) => due.min(audible_sample),
            None => audible_sample,
        });
    }
    true
}

fn request_gesture(group: u8, metal_gesture: &mut MetalGesture) {
    if group == METAL_GROUP {
        metal_gesture.request();
    } else {
        let mut stub = StubGesture;
        stub.request();
    }
}

fn apply_bar_head_gesture(
    event: ClockEvent,
    group: u8,
    irama: &mut u8,
    metal_gesture: &mut MetalGesture,
) {
    if event.step != 0 || event.subdivision != 0 {
        return;
    }
    if group == METAL_GROUP {
        metal_gesture.on_bar_head(irama);
    } else {
        metal_gesture.cancel_pending();
        let mut stub = StubGesture;
        stub.on_bar_head(irama);
    }
}

fn map_clock_step(mut event: ClockEvent, offset: u8) -> ClockEvent {
    let shifted_step = event.step as u16 + offset as u16;
    event.bar = event.bar.saturating_add((shifted_step / 16) as u64);
    event.step = (shifted_step % 16) as u8;
    event
}

#[allow(clippy::too_many_arguments)]
fn append_sequence_events(
    sequencer: &Sequencer,
    output: &mut GrooveboxOutput,
    event: ClockEvent,
    parameters: SequenceParameters,
    macros: MacroValues,
    width: f32,
    grid_delay: u64,
    quant_due_sample: &mut Option<u64>,
) -> bool {
    let Ok(events) = sequencer.process(event, parameters) else {
        return false;
    };
    for sequence_event in events.as_slice() {
        if !push_trigger(
            output,
            event.sample,
            *sequence_event,
            macros,
            width,
            grid_delay,
            quant_due_sample,
        ) {
            return false;
        }
    }
    true
}

fn sum_cv(pot: f32, cv: Option<f32>) -> f32 {
    (pot + cv.unwrap_or(0.0) / 5.0).clamp(0.0, 1.0)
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
    fn pending_group_applies_at_the_next_bar_head() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 0);
        assert_eq!(controller.group, 0);
        assert_eq!(controller.pending_group, Some(1));

        let first_tap = controller.sample;
        let second_tap = first_tap + 24_000;
        let clock = controller.clock.as_mut().unwrap();
        clock.on_tap(first_tap).unwrap();
        clock.on_tap(second_tap).unwrap();
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Tonic, second_tap);

        assert_eq!(controller.group, 1);
        assert_eq!(controller.pending_group, None);
        // The bar-head voice-0 trigger sounds one grid delay after the grid
        // (480 samples at this tempo); QUANT aligns with the audible time,
        // not with the emission tick.
        assert!(!output.quant_trigger);
        let voice0 = output
            .triggers
            .iter()
            .take(output.trigger_count as usize)
            .find(|trigger| trigger.voice == 0)
            .expect("voice 0 hits the bar head");
        assert_eq!(voice0.sample, second_tap + 480);
        let output = controller.update(&inputs, CvAssignment::Tonic, second_tap + 480);
        assert!(output.quant_trigger);
    }

    #[test]
    fn rsnx_button_does_not_reset_an_external_clock() {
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
        assert_eq!(controller.pending_group, Some(1));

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

        assert_eq!(controller.group, 0);
        assert_eq!(controller.pending_group, Some(1));
    }

    #[test]
    fn reset_long_press_opens_volatile_settings_and_cycles_ppqn() {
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
    }

    #[test]
    fn reset_tap_measures_press_edge_and_long_hold_stops_internal() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;

        // Press at 0, hold 100 ticks, release; press at 48,000, hold 10
        // ticks, release. Press-to-press is 48,000 samples; release-to-
        // release would be 39,360 and give a different tempo.
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 0);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 9_600);
        inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, 48_000);
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, 48_960);

        let clock = controller.clock.as_ref().unwrap();
        assert!(clock.is_running());
        assert_eq!(clock.tempo_milli_bpm(), Some(95_586 * 60_000 / 48_000));

        // Holding RESET past the settings toggle to STOP_HOLD_TICKS stops
        // the internal clock.
        let mut sample = 96_000;
        for _ in 0..STOP_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.5; 10], buttons));
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        assert!(!controller.clock.as_ref().unwrap().is_running());
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
    }

    #[test]
    fn settings_menu_can_select_rsnx_gesture_mode() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;
        let mut sample = 0;
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.9; 10], buttons));
            controller.update(&inputs, CvAssignment::Tonic, sample);
            sample += 96;
        }
        inputs.apply_input_snapshot(snapshot([0.9; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample);
        inputs.apply_input_snapshot(snapshot([0.9; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic, sample + 96);
        inputs.apply_input_snapshot(snapshot([0.9; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic, sample + 192);

        assert_eq!(controller.settings.rsnx_jack_mode, RsnxJackMode::Gesture);
        assert_eq!(
            controller.take_settings_update(),
            Some(GrooveboxSettings {
                rsnx_jack_mode: RsnxJackMode::Gesture
            })
        );
    }

    // 120 BPM at SAMPLE_RATE: quarter = 47,793 samples, step = 11,948
    // samples, maximum Pocket offset / grid delay = 955 samples (~10 ms).
    const TEST_QUARTER: u64 = 47_793;
    const TEST_GRID_DELAY: u64 = 955;

    fn started_controller(template: Template) -> (GrooveboxController, Inputs) {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        controller.template = template;
        controller
            .sequencer
            .as_mut()
            .unwrap()
            .set_template(template);
        let clock = controller.clock.as_mut().unwrap();
        clock.on_tap(0).unwrap();
        clock.on_tap(TEST_QUARTER).unwrap();
        let mut inputs = inputs();
        // tone, chord (pattern 0), tonic (Pocket max), chord_size (density
        // max), resonance, cutoff, contour, pluck, strings (scene 0), width
        inputs.apply_input_snapshot(snapshot(
            [0.5, 0.0, 1.0, 1.0, 0.5, 0.5, 0.5, 0.5, 0.0, 0.5],
            [false; 7],
        ));
        (controller, inputs)
    }

    fn step_boundary(step: u64) -> u64 {
        TEST_QUARTER + (step / 4) * TEST_QUARTER + (TEST_QUARTER * (step % 4)) / 4
    }

    /// Pocket offset of an audible trigger sample relative to its step grid.
    fn grid_offset(audible: u64) -> i64 {
        let rel = audible - TEST_GRID_DELAY;
        let approx = (rel.saturating_sub(TEST_QUARTER) * 4) / TEST_QUARTER;
        for step in approx.saturating_sub(2)..=approx + 2 {
            let boundary = step_boundary(step);
            if rel == boundary {
                return 0;
            }
            if rel + TEST_GRID_DELAY == boundary {
                return -(TEST_GRID_DELAY as i64);
            }
            if rel == boundary + TEST_GRID_DELAY {
                return TEST_GRID_DELAY as i64;
            }
        }
        panic!("trigger at {audible} does not align with any step boundary");
    }

    #[test]
    fn push_trigger_applies_offset_and_grid_delay_exactly() {
        for (offset, expected) in [
            (-955, 100_000),
            (0, 100_955),
            (300, 101_255),
            (955, 101_910),
        ] {
            let mut output = GrooveboxOutput::default();
            let mut quant_due = None;
            assert!(push_trigger(
                &mut output,
                100_000,
                SequenceEvent {
                    voice: 1,
                    velocity: 100,
                    time_offset_samples: offset,
                },
                MacroValues::default(),
                0.5,
                TEST_GRID_DELAY,
                &mut quant_due,
            ));
            assert_eq!(output.triggers[0].sample, expected);
            assert_eq!(quant_due, None);
        }
    }

    #[test]
    fn negative_pocket_offsets_sound_early_relative_to_delayed_grid() {
        let (mut controller, inputs) = started_controller(Template::RominimalWobble);
        let mut early = 0;
        let mut late = 0;
        let mut sample = TEST_QUARTER;
        // Two bars of 1 kHz control ticks at full Pocket.
        for _ in 0..4_000 {
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                // The lookahead emitted it before it must sound: a negative
                // offset is never clamped into the past.
                assert!(
                    trigger.sample >= sample,
                    "trigger at {} emitted at {sample}",
                    trigger.sample
                );
                match grid_offset(trigger.sample) {
                    offset if offset == -(TEST_GRID_DELAY as i64) => early += 1,
                    offset if offset == TEST_GRID_DELAY as i64 => late += 1,
                    offset => panic!("unexpected wobble offset {offset}"),
                }
            }
            sample += 96;
        }
        // Half the wobble voices sound a full grid delay early, half late.
        assert!(early > 0, "no early triggers");
        assert!(late > 0, "no late triggers");
    }

    #[test]
    fn zero_offset_triggers_stay_on_the_delayed_grid() {
        let (mut controller, inputs) = started_controller(Template::Straight);
        let mut triggers = 0;
        let mut sample = TEST_QUARTER;
        for _ in 0..4_000 {
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                // Exactly grid + grid delay: relative timing unchanged.
                assert_eq!(grid_offset(trigger.sample), 0);
                triggers += 1;
            }
            sample += 96;
        }
        assert!(triggers > 0);
    }

    #[test]
    fn control_timing_tracks_audio_sample_count_without_drift() {
        let (mut controller, inputs) = started_controller(Template::Straight);
        // Control ticks jitter and average 96 samples instead of the exact
        // 95.586: a synthetic 1 kHz sample clock would drift ~26,000
        // samples (~270 ms) over this run. Deriving time from the audio
        // sample count keeps every trigger exactly on the grid.
        let increments = [80_u64, 112, 96, 96];
        let mut sample = TEST_QUARTER;
        let mut last_injected = sample;
        let mut triggers = 0;
        for tick in 0..60_000 {
            let output = controller.update(&inputs, CvAssignment::Tonic, sample);
            last_injected = sample;
            for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                assert_eq!(grid_offset(trigger.sample), 0);
                triggers += 1;
            }
            sample += increments[tick % increments.len()];
        }
        assert_eq!(controller.sample, last_injected);
        assert!(triggers > 500, "triggers={triggers}");
    }

    #[test]
    fn metal_gesture_applies_only_at_bar_heads_and_toggles_half_double() {
        let mut irama = IRAMA_HALF;
        let mut gesture = MetalGesture::default();
        request_gesture(METAL_GROUP, &mut gesture);
        assert_eq!(irama, IRAMA_HALF);

        apply_bar_head_gesture(clock_event(1, 1), METAL_GROUP, &mut irama, &mut gesture);
        assert_eq!(irama, IRAMA_HALF);
        apply_bar_head_gesture(clock_event(1, 0), METAL_GROUP, &mut irama, &mut gesture);
        assert_eq!(irama, IRAMA_DOUBLE);

        request_gesture(METAL_GROUP, &mut gesture);
        apply_bar_head_gesture(clock_event(2, 0), METAL_GROUP, &mut irama, &mut gesture);
        assert_eq!(irama, IRAMA_HALF);
    }

    #[test]
    fn repeated_gesture_requests_coalesce_and_other_groups_are_noops() {
        let mut irama = IRAMA_HALF;
        let mut gesture = MetalGesture::default();
        request_gesture(METAL_GROUP, &mut gesture);
        request_gesture(METAL_GROUP, &mut gesture);
        apply_bar_head_gesture(clock_event(1, 0), METAL_GROUP, &mut irama, &mut gesture);
        assert_eq!(irama, IRAMA_HALF);

        request_gesture(1, &mut gesture);
        apply_bar_head_gesture(clock_event(2, 0), 1, &mut irama, &mut gesture);
        assert_eq!(irama, IRAMA_HALF);
    }

    fn clock_event(bar: u64, step: u8) -> ClockEvent {
        ClockEvent {
            bar,
            step,
            subdivision: 0,
            sample: 0,
        }
    }
}
