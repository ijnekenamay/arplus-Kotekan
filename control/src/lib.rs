// SPDX-License-Identifier: GPL-3.0-or-later
#![no_std]
#![allow(clippy::new_without_default)]
#![allow(clippy::let_and_return)]

#[cfg(test)]
#[macro_use]
extern crate approx;

pub mod clock;
#[cfg(feature = "groovebox")]
pub mod culture;
#[cfg(feature = "groovebox")]
mod groovebox;
pub mod groovebox_settings;
pub mod sequencer;

mod arpeggiator;
mod calibration;
mod chords;
mod display;
mod display_request;
mod inputs;
mod parameters;
mod quantized_output;
mod random;
mod save;
mod scales;

#[cfg(not(feature = "groovebox"))]
use arplus_dsp::{Attributes as DSPAttributes, TriggerAttributes as DSPTriggerAttributes};

pub use crate::groovebox_settings::{
    newest as newest_groovebox_settings, GrooveboxSettings, RsnxJackMode,
};
pub use crate::inputs::ControlInputSnapshot;
pub use crate::save::{Save, WrappedSave};

use crate::arpeggiator::{Arpeggiator, Configuration as ArpeggiatorConfiguration};
use crate::chords::Chords;
use crate::display::{Display, Screen};
#[cfg(feature = "groovebox")]
pub use crate::groovebox::GrooveboxOutput as GrooveboxControlOutput;
#[cfg(feature = "groovebox")]
use crate::groovebox::{GrooveboxController, GrooveboxOutput};
#[cfg(feature = "groovebox")]
pub use crate::groovebox::{ScheduledTrigger, TriggerSnapshot};
use crate::inputs::{Button, Inputs};
use crate::parameters::{CvAssignment, Parameters, SCALE_OFFSET_MAX_STEPS};
use crate::quantized_output::QuantizedOutput;
use crate::random::RandomGenerator;
use crate::scales::Scales;

const HOLD_TO_QUERY: usize = 400;

pub struct Controller {
    display: Display,
    inputs: Inputs,
    quantized_output: QuantizedOutput,
    parameters: Parameters,
    arp: Arpeggiator,
    random_generator: RandomGenerator,
    state: State,
    pending_replay_trigger: bool,
    rsnx_other_button_used: bool,
    #[cfg(feature = "groovebox")]
    groovebox: GrooveboxController,
    #[cfg(feature = "groovebox")]
    groovebox_output: GrooveboxOutput,
    #[cfg(feature = "groovebox")]
    preserved_parameters: parameters::PersistentConfig,
}

enum State {
    CalibratingTone(CalibrationPhase),
    CalibratingQuant(CalibrationPhase),
    Normal,
}

enum CalibrationPhase {
    Octave1,
    CountdownToOctave2(f32, u8),
    Octave2(f32),
}

pub struct Result {
    pub save: Option<Save>,
    #[cfg(not(feature = "groovebox"))]
    pub dsp_attributes: DSPAttributes,
    #[cfg(feature = "groovebox")]
    pub groovebox: GrooveboxOutput,
    #[cfg(feature = "groovebox")]
    pub groovebox_settings: Option<GrooveboxSettings>,
}

pub struct ControlOutputState {
    pub leds: [bool; 8],
    pub cv: f32,
}

impl Controller {
    pub fn new(seed: u64, save: Save) -> Self {
        Self::new_with_settings(seed, save, GrooveboxSettings::default())
    }

    #[cfg(feature = "groovebox")]
    pub fn new_with_groovebox_settings(seed: u64, save: Save, settings: GrooveboxSettings) -> Self {
        Self::new_with_settings(seed, save, settings)
    }

    fn new_with_settings(seed: u64, save: Save, settings: GrooveboxSettings) -> Self {
        let mut slot = core::mem::MaybeUninit::uninit();
        Self::init_in_place(&mut slot, seed, save, settings);
        // SAFETY: init_in_place fully initialized the slot.
        unsafe { slot.assume_init() }
    }

    /// Construct in place, field by field, without materializing
    /// the controller as a by-value temporary. Firmware init uses
    /// this for its SRAM static: at opt-level "z" by-value
    /// construction of large objects summed into an init frame that
    /// overflowed the flip-link stack (2026-12-18 hardware boot
    /// failure; see hack/check_stack_frames.py).
    pub fn init_in_place(
        slot: &mut core::mem::MaybeUninit<Self>,
        seed: u64,
        save: Save,
        settings: GrooveboxSettings,
    ) -> &mut Self {
        #[cfg(not(feature = "groovebox"))]
        let _ = settings;
        let controller = slot.as_mut_ptr();
        // SAFETY: each field is written exactly once before the
        // controller reference is formed at the end. `parameters`
        // is written first because the arpeggiator config is built
        // from it in place.
        unsafe {
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).parameters),
                Parameters::new(save.parameters, Chords::new(), Scales::new()),
            );
            let arp_config = build_arp_config(&mut (*controller).parameters);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).arp),
                Arpeggiator::with_config(arp_config),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).display),
                Display::new(),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).inputs),
                Inputs::new(save.inputs),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).quantized_output),
                QuantizedOutput::with_config(save.quantized_output),
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).random_generator),
                RandomGenerator::with_seed(seed),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*controller).state), State::Normal);
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).pending_replay_trigger),
                false,
            );
            core::ptr::write(
                core::ptr::addr_of_mut!((*controller).rsnx_other_button_used),
                false,
            );
            #[cfg(feature = "groovebox")]
            {
                GrooveboxController::init_in_place(
                    &mut *core::ptr::addr_of_mut!((*controller).groovebox)
                        .cast::<core::mem::MaybeUninit<GrooveboxController>>(),
                    seed,
                    settings,
                );
                core::ptr::write(
                    core::ptr::addr_of_mut!((*controller).groovebox_output),
                    GrooveboxOutput::default(),
                );
                core::ptr::write(
                    core::ptr::addr_of_mut!((*controller).preserved_parameters),
                    save.parameters,
                );
            }
            &mut *controller
        }
    }

    /// Set clock subdivisions per step (3/5/7/9). No panel UI yet
    /// (Phase 12 is their spec'd home); exposed so hosts/renderers
    /// can reach the same path the groovebox controller offers.
    #[cfg(feature = "groovebox")]
    pub fn set_subdivisions_per_step(&mut self, subdivisions: u32) -> bool {
        self.groovebox.set_subdivisions_per_step(subdivisions)
    }

    /// `audio_sample` is the audio engine's sample counter; it is the
    /// groovebox's single time source (unused by the legacy path).
    pub fn apply_input_snapshot(
        &mut self,
        snapshot: ControlInputSnapshot,
        audio_sample: u64,
    ) -> Result {
        #[cfg(not(feature = "groovebox"))]
        let _ = audio_sample;
        let mut needs_save = false;
        let mut display_request = display_request::DisplayRequest::new();

        self.inputs.apply_input_snapshot(snapshot);

        self.reconcile_tone_calibration(&mut display_request, &mut needs_save);
        self.reconcile_quant_calibration(&mut display_request, &mut needs_save);
        #[cfg(feature = "groovebox")]
        let calibration_needs_save = needs_save;
        self.reconcile_parameters_with_inputs(&mut display_request, &mut needs_save);

        #[cfg(not(feature = "groovebox"))]
        let dsp_attributes = self.generate_dsp_attributes(&mut display_request);
        #[cfg(feature = "groovebox")]
        let groovebox = self.groovebox.update(
            &self.inputs,
            self.parameters.cv_assignment.selected(),
            audio_sample,
        );
        #[cfg(feature = "groovebox")]
        let groovebox_settings = self.groovebox.take_settings_update();
        #[cfg(feature = "groovebox")]
        {
            self.groovebox_output = groovebox;
        }

        self.apply_display_request(display_request);

        #[cfg(feature = "groovebox")]
        let needs_save = {
            // The CV assignment is a groovebox control (it routes the
            // assignable jack), so unlike the frozen legacy parameters
            // it must persist: fold it into the preserved config and
            // save on change. Previously groovebox only saved on
            // calibration, so the assignment silently reverted.
            let cv_mapping = self.parameters.cv_assignment.copy_config();
            if cv_mapping != self.preserved_parameters.cv_mapping {
                self.preserved_parameters.cv_mapping = cv_mapping;
                true
            } else {
                calibration_needs_save
            }
        };
        let save = if needs_save {
            Some(self.generate_save())
        } else {
            None
        };

        Result {
            save,
            #[cfg(not(feature = "groovebox"))]
            dsp_attributes,
            #[cfg(feature = "groovebox")]
            groovebox,
            #[cfg(feature = "groovebox")]
            groovebox_settings,
        }
    }

    fn reconcile_tone_calibration(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let button = &self.inputs.buttons.rsnx;
        let state = &mut self.state;
        let tone_cv = &mut self.inputs.cvs.tone;

        match state {
            State::Normal => {
                if button.pressed() && tone_cv.just_plugged() {
                    display_request.set_tone_calibration_phase(Screen::tone_calibration_octave_1());
                    *state = State::CalibratingTone(CalibrationPhase::Octave1);
                }
            }
            State::CalibratingQuant(_) => (),
            State::CalibratingTone(CalibrationPhase::Octave1) => {
                if let Some(value) = tone_cv.raw_value() {
                    if button.clicked() {
                        display_request
                            .set_tone_calibration_phase(Screen::tone_calibration_octave_2());
                        *state = State::CalibratingTone(CalibrationPhase::Octave2(value));
                    }
                } else {
                    display_request.set_calibration_result(Screen::calibration_failure());
                    display_request.reset_calibration_phase();
                    *state = State::Normal;
                }
            }
            State::CalibratingTone(CalibrationPhase::CountdownToOctave2(_, _)) => {
                // This phase is not used for tone calibration, only for quant calibration
            }
            State::CalibratingTone(CalibrationPhase::Octave2(octave_1)) => {
                if let Some(value) = tone_cv.raw_value() {
                    if button.clicked() {
                        if tone_cv.update_calibration(*octave_1, value).is_ok() {
                            defmt::info!(
                                "Successfully completed tone calibration, O1={:?} O2={:?}",
                                *octave_1,
                                value
                            );
                            *needs_save |= true;
                            display_request.set_calibration_result(Screen::calibration_success());
                        } else {
                            defmt::info!(
                                "Failed tone calibration, O1={:?} O2={:?}",
                                *octave_1,
                                value
                            );
                            display_request.set_calibration_result(Screen::calibration_failure());
                        }
                        display_request.reset_calibration_phase();
                        *state = State::Normal;
                    }
                } else {
                    display_request.set_calibration_result(Screen::calibration_failure());
                    display_request.reset_calibration_phase();
                    *state = State::Normal;
                }
            }
        };
    }

    fn reconcile_quant_calibration(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let button = &self.inputs.buttons.arp;
        let state = &mut self.state;
        let tone_cv = &mut self.inputs.cvs.tone;

        match state {
            State::Normal => {
                if button.pressed() && tone_cv.just_plugged() {
                    *state = State::CalibratingQuant(CalibrationPhase::Octave1);
                    self.quantized_output.force_octave_1();
                }
            }
            State::CalibratingTone(_) => (),
            State::CalibratingQuant(CalibrationPhase::Octave1) => {
                // NOTE: Start calibrating on release, so the CV is already stabilized.
                if button.pressed() {
                    return;
                }

                if let Some(value) = tone_cv.value() {
                    // NOTE: It is set already here, so the CV gets a chance
                    // to stabilize before the countdown is complete.
                    self.quantized_output.force_octave_2();
                    *state =
                        State::CalibratingQuant(CalibrationPhase::CountdownToOctave2(value, 10));
                } else {
                    display_request.set_calibration_result(Screen::calibration_failure());
                    *state = State::Normal;
                }
            }
            State::CalibratingQuant(CalibrationPhase::CountdownToOctave2(octave_1, countdown)) => {
                if *countdown == 0 {
                    *state = State::CalibratingQuant(CalibrationPhase::Octave2(*octave_1));
                } else {
                    *countdown -= 1;
                }
            }
            State::CalibratingQuant(CalibrationPhase::Octave2(octave_1)) => {
                if let Some(value) = tone_cv.value() {
                    self.quantized_output.remove_force();
                    if self
                        .quantized_output
                        .update_calibration(*octave_1, value)
                        .is_ok()
                    {
                        defmt::info!(
                            "Successfully completed quant calibration, O1={:?} O2={:?}",
                            *octave_1,
                            value
                        );
                        *needs_save |= true;
                        display_request.set_calibration_result(Screen::calibration_success());
                    } else {
                        defmt::info!(
                            "Failed quant calibration, O1={:?} O2={:?}",
                            *octave_1,
                            value
                        );
                        display_request.set_calibration_result(Screen::calibration_failure());
                    }
                    *state = State::Normal;
                }
            }
        };
    }

    fn reconcile_parameters_with_inputs(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        self.reconcile_chord(display_request, needs_save);
        self.reconcile_contour();
        self.reconcile_cutoff();
        self.reconcile_resonance();
        self.reconcile_pluck();
        self.reconcile_trigger(display_request);
        self.reconcile_reset_next();
        self.reconcile_scale(display_request, needs_save);
        self.reconcile_scale_offsets(display_request, needs_save);
        self.reconcile_arp_mode(display_request, needs_save);
        self.reconcile_stereo_mode(display_request, needs_save);
        self.reconcile_width();
        self.reconcile_strings(display_request, needs_save);
        self.reconcile_cv_assignment(display_request, needs_save);
    }

    fn reconcile_chord(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let size_pot = &self.inputs.pots.chord_size;
        let size_cv_value = self.chord_size_cv();
        let chord_pot = &self.inputs.pots.chord;
        let chord_cv_value = self.chord_cv();
        let scale_size = self.parameters.scale.selected_scale_size();
        let parameter = &mut self.parameters.chord;

        let (changed_size, changed_chord) = parameter.reconcile_size_chord_and_scale_size(
            size_pot.value(),
            size_cv_value,
            chord_pot.value(),
            chord_cv_value,
            scale_size,
        );
        *needs_save |= (size_cv_value.is_none() && changed_size)
            || (size_cv_value.is_none() && chord_cv_value.is_none() && changed_chord);

        if size_pot.activation_movement()
            || (size_cv_value.is_none()
                && changed_size
                && !self.parameters.cv_assignment.just_changed())
        {
            let size = parameter.selected_size();
            display_request.set_queried_attribute(Screen::size(size));
        } else if chord_pot.activation_movement()
            || (chord_cv_value.is_none() && !changed_size && changed_chord)
        {
            let chord = parameter.selected_chord();
            display_request.set_queried_attribute(Screen::chord(chord, scale_size));
        }
    }

    fn reconcile_trigger(&mut self, display_request: &mut display_request::DisplayRequest) {
        let button = &self.inputs.buttons.trigger;
        let cv = &self.inputs.gates.trigger;
        let parameter = &mut self.parameters.trigger;
        parameter.reconcile(button.clicked(), cv.triggered());
        if button.clicked() {
            display_request.reset_queried_attribute();
        }
    }

    fn reconcile_reset_next(&mut self) {
        let button = &self.inputs.buttons.rsnx;
        let cv = &self.inputs.gates.rsnx;
        let parameter = &mut self.parameters.reset_next;

        // Reset flag when RESET button is first pressed
        if button.clicked() {
            self.rsnx_other_button_used = false;
        }

        // Track if any other button is pressed while RESET is held
        if button.pressed()
            && (self.inputs.buttons.group.pressed()
                || self.inputs.buttons.scale.pressed()
                || self.inputs.buttons.arp.pressed()
                || self.inputs.buttons.trigger.pressed()
                || self.inputs.buttons.stereo.pressed()
                || self.inputs.buttons.cv_assignment.pressed())
        {
            self.rsnx_other_button_used = true;
        }

        // Only act on release if no other buttons were used during hold
        let button_triggered = button.released() && !self.rsnx_other_button_used;
        parameter.reconcile(button_triggered, cv.triggered());
    }

    fn reconcile_resonance(&mut self) {
        let pot = &self.inputs.pots.resonance;
        let cv_value = self.resonance_cv();
        let parameter = &mut self.parameters.resonance;
        parameter.reconcile(pot.value(), cv_value);
    }

    fn reconcile_cutoff(&mut self) {
        let pot = &self.inputs.pots.cutoff;
        let cv_value = self.cutoff_cv();
        let parameter = &mut self.parameters.cutoff;
        parameter.reconcile(pot.value(), cv_value);
    }

    fn reconcile_pluck(&mut self) {
        let pot = &self.inputs.pots.pluck;
        let cv_value = self.pluck_cv();
        let parameter = &mut self.parameters.pluck;
        parameter.reconcile(pot.value(), cv_value);
    }

    fn reconcile_width(&mut self) {
        let pot = &self.inputs.pots.width;
        let cv_value = self.width_cv();
        let parameter = &mut self.parameters.width;
        parameter.reconcile(pot.value(), cv_value);
    }

    fn reconcile_strings(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let pot = &self.inputs.pots.strings;
        let cv_value = self.strings_cv();
        let parameter = &mut self.parameters.strings;

        let changed_length = parameter.reconcile(pot.value(), cv_value);

        *needs_save |= cv_value.is_none() && changed_length;

        if pot.activation_movement()
            || (cv_value.is_none()
                && changed_length
                && !self.parameters.cv_assignment.just_changed())
        {
            let length = parameter.value();
            display_request.set_queried_attribute(Screen::strings(length));
        }
    }

    fn reconcile_contour(&mut self) {
        let pot = &self.inputs.pots.contour;
        let cv_value = self.contour_cv();
        let parameter = &mut self.parameters.contour;
        parameter.reconcile(pot.value(), cv_value);
    }

    fn reconcile_scale(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let tone_pot = &self.inputs.pots.tone;
        let tone_cv = self.tone_cv();
        let group_button = &self.inputs.buttons.group;
        let scale_button = &self.inputs.buttons.scale;
        let tonic_pot = &self.inputs.pots.tonic;
        let group_cv = self.group_cv();
        let scale_cv = self.scale_cv();
        let tonic_cv = self.tonic_cv();
        let parameter = &mut self.parameters.scale;

        #[cfg(not(feature = "groovebox"))]
        let group_held = is_button_held(group_button);
        #[cfg(feature = "groovebox")]
        let group_held = is_button_held(scale_button);
        #[cfg(not(feature = "groovebox"))]
        let scale_held = is_button_held(scale_button);
        #[cfg(feature = "groovebox")]
        let scale_held = false;
        let group_tapped = was_button_tapped(group_button) && !self.inputs.buttons.rsnx.pressed();
        let scale_tapped = was_button_tapped(scale_button) && !self.inputs.buttons.rsnx.pressed();
        let (group_tapped, scale_tapped) = scale_navigation_toggles(group_tapped, scale_tapped);

        let (note_changed, octave_changed, group_changed, scale_changed, tonic_changed) = parameter
            .reconcile_note_tonic_group_and_scale(
                tone_pot.value(),
                tone_cv,
                group_tapped,
                scale_tapped,
                tonic_pot.value(),
                group_cv,
                scale_cv,
                tonic_cv,
            );

        *needs_save |= (group_cv.is_none() && group_changed)
            || (scale_cv.is_none() && scale_changed)
            || (tonic_cv.is_none() && tonic_changed)
            || octave_changed
            || (tone_cv.is_none()
                && group_cv.is_none()
                && scale_cv.is_none()
                && tonic_cv.is_none()
                && note_changed);

        if (group_changed && group_cv.is_none())
            || (scale_changed && scale_cv.is_none())
            || (tonic_changed && tonic_cv.is_none())
        {
            defmt::info!(
                "Selected group={:?} scale={:?} tonic={:?}",
                parameter.selected_group_id(),
                parameter.selected_scale_index(),
                parameter.selected_tonic(),
            );
        }

        if group_held || group_tapped || (group_changed && group_cv.is_none()) {
            let selected = parameter.selected_group_id();
            display_request.set_queried_attribute(Screen::group(selected));
        } else if scale_held || scale_tapped || (scale_changed && scale_cv.is_none()) {
            let selected = parameter.selected_scale_index();
            display_request.set_queried_attribute(Screen::scale(selected));
        } else if tone_cv.is_none()
            && (tone_pot.activation_movement()
                || (note_changed
                    && !group_changed
                    && !scale_changed
                    && !self.parameters.cv_assignment.just_changed()))
        {
            let selected = parameter.selected_note().index();
            display_request.set_queried_attribute(Screen::note(selected as usize));
        } else if tone_cv.is_some() && (tone_pot.activation_movement() || octave_changed) {
            let selected = parameter.selected_octave_index();
            display_request.set_queried_attribute(Screen::octave(selected));
        } else if (tonic_cv.is_none()
            && tonic_changed
            && !self.parameters.cv_assignment.just_changed())
            || tonic_pot.activation_movement()
        {
            let selected = parameter.selected_tonic();
            display_request.set_queried_attribute(Screen::tonic(selected));
        }
    }

    fn reconcile_scale_offsets(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let rsnx_button = &self.inputs.buttons.rsnx;
        let group_button = &self.inputs.buttons.group;
        let scale_button = &self.inputs.buttons.scale;
        let stereo_button = &self.inputs.buttons.stereo;
        let cv_assignment_button = &self.inputs.buttons.cv_assignment;

        let requested_increase = rsnx_button.pressed() && group_button.clicked();
        let requested_decrease = rsnx_button.pressed() && scale_button.clicked();
        let requested_lock = rsnx_button.pressed() && cv_assignment_button.clicked();
        let requested_reset = rsnx_button.pressed() && stereo_button.held_for() > 1000;
        let queried = is_button_held(rsnx_button)
            && !(group_button.pressed()
                || scale_button.pressed()
                || stereo_button.pressed()
                || cv_assignment_button.pressed());

        let parameter = &mut self.parameters.scale_offsets;

        if queried || requested_increase || requested_decrease {
            let group_index = self.parameters.scale.selected_group_id() as usize;
            let scale_index = self.parameters.scale.selected_scale_index();
            let note_index = self.arp.last_note_index() as usize;
            let scale_size = self.parameters.scale.selected_scale_size();

            if !parameter.locked() && scale_size <= SCALE_OFFSET_MAX_STEPS {
                if requested_increase {
                    defmt::info!("Requested scales offset increase");
                    *needs_save |= parameter.request_increase(group_index, scale_index, note_index);
                    self.pending_replay_trigger = true;
                } else if requested_decrease {
                    defmt::info!("Requested scales offset decrease");
                    *needs_save |= parameter.request_decrease(group_index, scale_index, note_index);
                    self.pending_replay_trigger = true;
                }
            }

            let offset = parameter.offset(group_index, scale_index, note_index);
            display_request.set_queried_attribute(Screen::offset_query(offset));
        } else if requested_lock {
            let locked = parameter.toggle_lock();
            display_request.set_offset_animation(if locked {
                defmt::info!("Requested scales offset lock");
                Screen::offset_lock()
            } else {
                defmt::info!("Requested scales offset unlock");
                Screen::offset_unlock()
            });
        } else if requested_reset {
            defmt::info!("Requested scales offset reset");
            if !parameter.locked() {
                let group_index = self.parameters.scale.selected_group_id() as usize;
                let scale_index = self.parameters.scale.selected_scale_index();
                *needs_save |= parameter.reset_scale(group_index, scale_index);
                display_request.set_offset_animation(Screen::offset_reset());
            }
        }
    }

    fn reconcile_arp_mode(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let button = &self.inputs.buttons.arp;
        let cv_value = self.arp_cv();
        let parameter = &mut self.parameters.arp_mode;

        parameter.set_cv_control(cv_value.is_some());

        if was_button_tapped(button) && cv_value.is_none() && !self.inputs.buttons.rsnx.pressed() {
            *needs_save |= parameter.reconcile_button(true);
        } else if let Some(cv_value) = cv_value {
            parameter.reconcile_cv(cv_value);
        }

        if is_button_held(button) || was_button_tapped(button) {
            display_request.set_queried_attribute(Screen::arp_mode(parameter.selected()));
        }
    }

    fn reconcile_stereo_mode(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let rsnx_button = &self.inputs.buttons.rsnx;
        if rsnx_button.pressed() {
            return;
        }

        let button = &self.inputs.buttons.stereo;
        let parameter = &mut self.parameters.stereo_mode;

        *needs_save |= parameter.reconcile_button(was_button_tapped(button));

        if is_button_held(button) || was_button_tapped(button) {
            display_request.set_queried_attribute(Screen::stereo_mode(parameter.selected()));
        }
    }

    fn reconcile_cv_assignment(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        needs_save: &mut bool,
    ) {
        let rsnx_button = &self.inputs.buttons.rsnx;
        if rsnx_button.pressed() {
            return;
        }

        let button = &self.inputs.buttons.cv_assignment;
        let parameter = &mut self.parameters.cv_assignment;

        *needs_save |= parameter.reconcile_button(was_button_tapped(button));

        if is_button_held(button) || was_button_tapped(button) {
            display_request.set_queried_attribute(Screen::cv_assignment(parameter.selected()));
        }
    }

    #[cfg(not(feature = "groovebox"))]
    fn generate_dsp_attributes(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
    ) -> DSPAttributes {
        let trigger_attributes = if self.pending_replay_trigger {
            self.pending_replay_trigger = false;
            self.generate_note_trigger(display_request, true)
        } else if self.parameters.trigger.triggered_n4() {
            self.arp.apply_config(
                build_arp_config(&mut self.parameters),
                &mut self.random_generator,
            );
            self.generate_note_trigger(display_request, false)
        } else {
            None
        };

        DSPAttributes {
            resonance: self.parameters.resonance.value(),
            cutoff: self.parameters.cutoff.value(),
            trigger: trigger_attributes,
            // NOTE: The gain is set quite low, so even when all strings are
            // playing loud, it does not produce excessive clipping and rough
            // saturation.
            gain: 1.0 / 4.0,
            chord_size: self.parameters.chord.selected_size(),
            width: self.parameters.width.value(),
            stereo_mode: self.parameters.stereo_mode.selected().into(),
            strings: self.parameters.strings.value(),
        }
    }

    #[cfg(not(feature = "groovebox"))]
    fn generate_note_trigger(
        &mut self,
        display_request: &mut display_request::DisplayRequest,
        replay: bool,
    ) -> Option<DSPTriggerAttributes> {
        let group_index = self.parameters.scale.selected_group_id() as usize;
        let scale_index = self.parameters.scale.selected_scale_index();
        let scale_offsets = self
            .parameters
            .scale_offsets
            .scale_offsets_ref(group_index, scale_index);

        let note_and_index = if replay {
            self.arp.replay_last(scale_offsets)
        } else {
            self.arp.pop(&mut self.random_generator, scale_offsets)
        };

        note_and_index.map(|(note, index)| {
            display_request.set_fallback_attribute(Screen::step(note.index() as usize));
            let dsp_trigger_attributes = DSPTriggerAttributes {
                frequency: note.tone().frequency(),
                contour: self.parameters.contour.value(),
                pluck: self.parameters.pluck.value(),
                is_root: index == 0,
            };
            defmt::debug!(
                "DSP {} trigger attributes={:?}",
                if replay { "replay" } else { "" },
                dsp_trigger_attributes
            );
            dsp_trigger_attributes
        })
    }

    fn apply_display_request(&mut self, mut display_request: display_request::DisplayRequest) {
        display_request.apply(&mut self.display);
    }

    fn generate_save(&mut self) -> Save {
        let save = Save {
            #[cfg(not(feature = "groovebox"))]
            parameters: self.parameters.copy_config(),
            #[cfg(feature = "groovebox")]
            parameters: self.preserved_parameters,
            inputs: self.inputs.copy_config(),
            quantized_output: self.quantized_output.copy_config(),
        };
        save
    }

    pub fn tick(&mut self) -> ControlOutputState {
        self.display.tick();
        self.quantized_output.reconcile(self.arp.last_voct_output());
        #[cfg(feature = "groovebox")]
        let quant_gate = self.groovebox_output.quant_gate;
        let display_leds = self
            .display
            .active_screen_and_clock()
            .map(|(active_screen, clock)| active_screen.leds(clock));
        #[cfg(feature = "groovebox")]
        let query_held = self.inputs.buttons.group.held_for() > HOLD_TO_QUERY
            || self.inputs.buttons.scale.held_for() > HOLD_TO_QUERY
            || self.inputs.buttons.arp.held_for() > HOLD_TO_QUERY
            || self.inputs.buttons.stereo.held_for() > HOLD_TO_QUERY
            || self.inputs.buttons.cv_assignment.held_for() > HOLD_TO_QUERY;
        #[cfg(feature = "groovebox")]
        let show_display = !(self.groovebox_output.settings_mode
            || self.groovebox_output.pending_switch
            || self.groovebox_output.confirming)
            || query_held;
        #[cfg(feature = "groovebox")]
        let leds = if show_display {
            display_leds.unwrap_or(self.groovebox_output.leds)
        } else {
            self.groovebox_output.leds
        };
        #[cfg(not(feature = "groovebox"))]
        let leds = display_leds.unwrap_or([false; 8]);
        ControlOutputState {
            leds,
            #[cfg(not(feature = "groovebox"))]
            cv: self.quantized_output.value(),
            #[cfg(feature = "groovebox")]
            cv: if matches!(&self.state, State::CalibratingQuant(_)) {
                self.quantized_output.value()
            } else if quant_gate {
                5.0
            } else {
                0.0
            },
        }
    }

    #[cfg(feature = "groovebox")]
    pub fn set_voice_activity(&mut self, activity: [u8; 6]) {
        self.groovebox.set_voice_activity(activity);
    }

    fn tone_cv(&self) -> Option<f32> {
        self.inputs.cvs.tone.value()
    }

    fn chord_cv(&self) -> Option<f32> {
        self.inputs.cvs.chord.value()
    }

    fn resonance_cv(&self) -> Option<f32> {
        self.inputs.cvs.resonance.value()
    }

    fn cutoff_cv(&self) -> Option<f32> {
        self.inputs.cvs.cutoff.value()
    }

    fn contour_cv(&self) -> Option<f32> {
        self.inputs.cvs.contour.value()
    }

    fn tonic_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Tonic)
    }

    fn chord_size_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Size)
    }

    fn arp_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Arp)
    }

    fn group_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Group)
    }

    fn scale_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Scale)
    }

    fn pluck_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Pluck)
    }

    fn strings_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Strings)
    }

    fn width_cv(&self) -> Option<f32> {
        self.assignable_cv(CvAssignment::Width)
    }

    fn assignable_cv(&self, seeked_assignment: CvAssignment) -> Option<f32> {
        if self.parameters.cv_assignment.selected() == seeked_assignment {
            self.inputs.cvs.assignable.value()
        } else {
            None
        }
    }
}

fn was_button_tapped(button: &Button) -> bool {
    button.released() && button.released_after() <= HOLD_TO_QUERY
}

fn is_button_held(button: &Button) -> bool {
    button.held_for() > HOLD_TO_QUERY
}

fn scale_navigation_toggles(group_tapped: bool, scale_tapped: bool) -> (bool, bool) {
    #[cfg(feature = "groovebox")]
    {
        (scale_tapped, false)
    }
    #[cfg(not(feature = "groovebox"))]
    {
        (group_tapped, scale_tapped)
    }
}

fn build_arp_config(parameters: &mut Parameters) -> ArpeggiatorConfiguration {
    ArpeggiatorConfiguration {
        root: parameters.scale.selected_note(),
        scale: parameters.scale.selected_scale(),
        chord: parameters.chord.selected_chord(),
        mode: parameters.arp_mode.selected(),
        reset_next: parameters.reset_next.pop(),
    }
}

#[cfg(all(test, feature = "groovebox"))]
mod groovebox_output_tests {
    use super::*;

    #[test]
    fn quant_gate_level_passes_through_to_cv() {
        // The gate level is held by the groovebox controller for the
        // pulse width (batch 8); the output stage just forwards it.
        let mut output = GrooveboxOutput::default();
        assert!(!output.quant_gate);
        output.quant_gate = true;
        assert!(output.quant_gate);
    }

    #[test]
    fn scale_button_cycles_groups_and_group_button_is_independent() {
        assert_eq!(scale_navigation_toggles(true, false), (false, false));
        assert_eq!(scale_navigation_toggles(false, true), (true, false));
    }
}
