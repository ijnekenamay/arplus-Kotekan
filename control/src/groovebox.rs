// SPDX-License-Identifier: GPL-3.0-or-later
use arplus_dsp::kit::MacroValues;

use crate::clock::{ClockEngine, ClockEvent, PPQN_OPTIONS};
use crate::groovebox_settings::{GrooveboxSettings, RsnxJackMode};
use crate::inputs::Inputs;
use crate::parameters::CvAssignment;
use crate::sequencer::{
    PatternSource, SequenceEvent, SequenceParameters, Sequencer, Template, MAX_EVENTS_PER_STEP,
    METAL_SEQUENCER_KIT,
};

const SAMPLE_RATE: u32 = 95_586;
const MAX_TICK_EVENTS: usize = MAX_EVENTS_PER_STEP;
const DEFAULT_TEMPO_MILLI_BPM: u64 = 120_000;
const SETTINGS_HOLD_TICKS: usize = 1_000;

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
    sample: u64,
    sample_remainder: u32,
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
            sample_remainder: 0,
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

    pub fn update(&mut self, inputs: &Inputs, cv_assignment: CvAssignment) -> GrooveboxOutput {
        self.tick = self.tick.wrapping_add(1);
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

        let mut output = GrooveboxOutput::default();
        output.macros = self.macros;
        output.width = self.width;
        if let (Some(clock), Some(sequencer)) = (self.clock.as_mut(), self.sequencer.as_ref()) {
            for _ in 0..16 {
                let event = match clock.poll(self.sample) {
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
                let tempo = clock
                    .tempo_milli_bpm()
                    .unwrap_or(DEFAULT_TEMPO_MILLI_BPM)
                    .max(1);
                let step_length_samples =
                    ((SAMPLE_RATE as u64 * 60_000) / (tempo * 4)).clamp(1, u32::MAX as u64) as u32;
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
                ) {
                    self.fault = true;
                }
            }
        }

        output.led_levels = self.led_levels();
        output.fault = self.fault;
        output.pending_switch = self.pending_group.is_some();
        output.confirming = self.confirm_ticks > 0;
        output.settings_mode = self.settings_mode;
        self.fault = false;
        self.advance_sample_clock();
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
        if pressed_in_settings && self.settings_mode {
            self.cycle_selected_setting();
        } else if !pressed_in_settings && !self.settings_mode {
            if let Some(clock) = self.clock.as_mut() {
                self.fault |= clock.on_tap(self.sample).is_err();
            }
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

    fn advance_sample_clock(&mut self) {
        self.sample += (SAMPLE_RATE / 1_000) as u64;
        self.sample_remainder += SAMPLE_RATE % 1_000;
        if self.sample_remainder >= 1_000 {
            self.sample += 1;
            self.sample_remainder -= 1_000;
        }
    }
}

fn push_trigger(
    output: &mut GrooveboxOutput,
    event_sample: u64,
    event: SequenceEvent,
    macros: MacroValues,
    width: f32,
) -> bool {
    let index = output.trigger_count as usize;
    if index >= output.triggers.len() {
        return false;
    }
    let offset_sample = if event.time_offset_samples < 0 {
        event_sample.saturating_sub(event.time_offset_samples.unsigned_abs() as u64)
    } else {
        event_sample.saturating_add(event.time_offset_samples as u64)
    };
    output.triggers[index] = ScheduledTrigger {
        sample: offset_sample,
        voice: event.voice,
        velocity: event.velocity,
        macros,
        width,
    };
    output.trigger_count += 1;
    output.quant_trigger |= event.voice == 0;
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

fn append_sequence_events(
    sequencer: &Sequencer,
    output: &mut GrooveboxOutput,
    event: ClockEvent,
    parameters: SequenceParameters,
    macros: MacroValues,
    width: f32,
) -> bool {
    let Ok(events) = sequencer.process(event, parameters) else {
        return false;
    };
    for sequence_event in events.as_slice() {
        if !push_trigger(output, event.sample, *sequence_event, macros, width) {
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
        controller.update(&inputs, CvAssignment::Tonic);
        assert_eq!(controller.pocket_target, 0.2);

        let mut pots = [0.2; 10];
        pots[2] = 0.21;
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);
        assert_eq!(controller.pocket_target, 0.2);

        pots[2] = 0.8;
        inputs.apply_input_snapshot(snapshot(pots, [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);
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
        controller.update(&inputs, CvAssignment::Tonic);
        assert_eq!(controller.group, 0);
        assert_eq!(controller.pending_group, Some(1));

        let first_tap = controller.sample;
        let second_tap = first_tap + 24_000;
        let clock = controller.clock.as_mut().unwrap();
        clock.on_tap(first_tap).unwrap();
        clock.on_tap(second_tap).unwrap();
        controller.sample = second_tap;
        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        let output = controller.update(&inputs, CvAssignment::Tonic);

        assert_eq!(controller.group, 1);
        assert_eq!(controller.pending_group, None);
        assert!(output.quant_trigger);
    }

    #[test]
    fn rsnx_button_does_not_reset_an_external_clock() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();

        let mut initial = snapshot([0.5; 10], [false; 7]);
        initial.gates[1] = true;
        inputs.apply_input_snapshot(initial);
        controller.update(&inputs, CvAssignment::Tonic);

        let mut group_buttons = [false; 7];
        group_buttons[3] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], group_buttons));
        controller.sample = 1_000;
        controller.update(&inputs, CvAssignment::Tonic);
        assert_eq!(controller.pending_group, Some(1));

        let mut rsnx_buttons = [false; 7];
        rsnx_buttons[1] = true;
        inputs.apply_input_snapshot(snapshot([0.5; 10], rsnx_buttons));
        controller.sample = 6_000;
        controller.update(&inputs, CvAssignment::Tonic);

        inputs.apply_input_snapshot(snapshot([0.5; 10], [false; 7]));
        controller.sample = 11_000;
        controller.update(&inputs, CvAssignment::Tonic);

        let mut next_beat = snapshot([0.5; 10], [false; 7]);
        next_beat.gates[1] = true;
        inputs.apply_input_snapshot(next_beat);
        controller.sample = 12_000;
        controller.update(&inputs, CvAssignment::Tonic);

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
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.1; 10], buttons));
            output = controller.update(&inputs, CvAssignment::Tonic);
        }
        assert!(output.settings_mode);

        inputs.apply_input_snapshot(snapshot([0.1; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);
        inputs.apply_input_snapshot(snapshot([0.1; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic);
        inputs.apply_input_snapshot(snapshot([0.1; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);

        assert_eq!(controller.clock.as_ref().unwrap().ppqn(), 8);
        assert!(controller.settings_mode);
    }

    #[test]
    fn settings_menu_can_select_rsnx_gesture_mode() {
        let mut controller = GrooveboxController::with_settings(1, GrooveboxSettings::default());
        let mut inputs = inputs();
        let mut buttons = [false; 7];
        buttons[1] = true;
        for _ in 0..SETTINGS_HOLD_TICKS {
            inputs.apply_input_snapshot(snapshot([0.9; 10], buttons));
            controller.update(&inputs, CvAssignment::Tonic);
        }
        inputs.apply_input_snapshot(snapshot([0.9; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);
        inputs.apply_input_snapshot(snapshot([0.9; 10], buttons));
        controller.update(&inputs, CvAssignment::Tonic);
        inputs.apply_input_snapshot(snapshot([0.9; 10], [false; 7]));
        controller.update(&inputs, CvAssignment::Tonic);

        assert_eq!(controller.settings.rsnx_jack_mode, RsnxJackMode::Gesture);
        assert_eq!(
            controller.take_settings_update(),
            Some(GrooveboxSettings {
                rsnx_jack_mode: RsnxJackMode::Gesture
            })
        );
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
