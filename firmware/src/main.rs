// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]
#![no_std]

use arplus_firmware as _; // Global logger and panicking behavior.

/// USER LED on before anything else, via raw GPIO (RTIC 1.x has no
/// `#[pre_init]`, so this is cortex-m-rt's, which runs before RAM
/// initialization; the raw register writes touch no statics). If the
/// board shows no LED at all after flashing, execution never reached
/// firmware (power/flashing); if it lights and stays lit, init died
/// before the version blink took over. Legacy firmware gets the
/// same brief boot LED, then its normal blink pattern.
#[cortex_m_rt::pre_init]
unsafe fn pre_init() {
    arplus_firmware::boot_led::user_led_on();
}

#[rtic::app(device = stm32h7xx_hal::pac, peripherals = true, dispatchers = [EXTI0, EXTI1, EXTI2])]
mod app {
    use core::mem::MaybeUninit;

    use arplus_firmware::random_generator::RandomGenerator;
    use fugit::ExtU64;
    use heapless::spsc::{Consumer, Producer, Queue};
    use systick_monotonic::Systick;

    use arplus_control::{ControlInputSnapshot, Controller, GrooveboxSettings, Save};
    #[cfg(feature = "groovebox")]
    use arplus_control::{GrooveboxControlOutput, ScheduledTrigger, TriggerSnapshot};
    #[cfg(feature = "groovebox")]
    use arplus_dsp::kit::{ExternalExcitationGate, KitEngine, MacroValues, METAL_KIT};
    use arplus_dsp::Attributes as DspAttributes;
    #[cfg(feature = "groovebox")]
    use arplus_dsp::ClampF32;
    #[cfg(not(feature = "groovebox"))]
    use arplus_dsp::Dsp;
    use arplus_dsp::MemoryManager;
    use arplus_firmware::audio::{AudioInterface, SAMPLE_RATE};
    use arplus_firmware::audio_probe::AudioProbeInterface;
    use arplus_firmware::control_input::ControlInputInterface;
    use arplus_firmware::control_output::ControlOutputInterface;
    use arplus_firmware::flash_memory::FlashMemoryInterface;
    use arplus_firmware::queue_utils;
    use arplus_firmware::startup_sequence;
    use arplus_firmware::system::System;
    use arplus_firmware::version_indicator::VersionIndicator;

    // Blinks on the PCB's LED signalize the current revision.
    const BLINKS: u8 = 1;
    #[cfg(feature = "groovebox")]
    const MAX_PENDING_TRIGGERS: usize = 80;

    /// Audio sample counter published by the DMA task (priority 4) and read
    /// by the control task (priority 3) as the groovebox's single time
    /// source. The writer cannot be preempted by the reader, and the reader
    /// copies the value with interrupts disabled, so the 64-bit value is
    /// never observed torn.
    static mut AUDIO_SAMPLE_CURSOR: u64 = 0;

    #[cfg(feature = "groovebox")]
    fn publish_audio_sample_cursor(cursor: u64) {
        unsafe {
            AUDIO_SAMPLE_CURSOR = cursor;
        }
    }

    fn audio_sample_cursor() -> u64 {
        cortex_m::interrupt::free(|_| unsafe { AUDIO_SAMPLE_CURSOR })
    }

    #[link_section = ".sram"]
    static mut MEMORY: [MaybeUninit<u32>; 96 * 1024] =
        unsafe { MaybeUninit::uninit().assume_init() };

    // Large objects live in AXI SRAM statics, constructed in place
    // during init, and are handed to RTIC tasks as `&'static mut`.
    // They must not travel by value through the init frame or sit in
    // DTCM .bss: flip-link puts the stack below .data/.bss/.uninit
    // in the 128 KiB DTCM, so every DTCM byte shrinks the stack, and
    // the 2026-12-18 groovebox image had an 82,880 B init frame
    // against a 47,728 B stack (silent lockup before the first LED
    // write). Measured frames are gated by hack/check_stack_frames.py
    // (`make check-groovebox-stack`); keep new large state here.
    #[link_section = ".sram"]
    static mut CONTROLLER: MaybeUninit<Controller> = MaybeUninit::uninit();
    #[link_section = ".sram"]
    static mut DSP: MaybeUninit<AudioDsp> = MaybeUninit::uninit();
    #[link_section = ".sram"]
    static mut DSP_ATTRIBUTES_QUEUE: MaybeUninit<Queue<DspAttributes, 8>> = MaybeUninit::uninit();
    #[cfg(feature = "groovebox")]
    #[link_section = ".sram"]
    static mut GROOVEBOX_OUTPUT_QUEUE: MaybeUninit<Queue<GrooveboxControlOutput, 8>> =
        MaybeUninit::uninit();
    #[cfg(feature = "groovebox")]
    #[link_section = ".sram"]
    static mut VOICE_ACTIVITY_QUEUE: MaybeUninit<Queue<[u8; 6], 8>> = MaybeUninit::uninit();
    #[link_section = ".sram"]
    static mut INPUT_SNAPSHOT_QUEUE: MaybeUninit<Queue<ControlInputSnapshot, 8>> =
        MaybeUninit::uninit();
    #[link_section = ".sram"]
    static mut SAVE_QUEUE: MaybeUninit<Queue<Save, 8>> = MaybeUninit::uninit();
    #[cfg(feature = "groovebox")]
    #[link_section = ".sram"]
    static mut SETTINGS_QUEUE: MaybeUninit<Queue<GrooveboxSettings, 8>> = MaybeUninit::uninit();

    /// Initialize an SRAM static in place and return it as
    /// `&'static mut`. A macro, not a function: passing the value
    /// by value to a helper (even `#[inline(always)]`) materialized
    /// every large object in the init frame first (72,664 B frame
    /// measured 2026-12-18); expanding `MaybeUninit::write` at the
    /// call site lets construction land directly in the static.
    /// Called exactly once per static, from init, interrupts masked.
    macro_rules! init_static {
        ($slot:expr, $value:expr $(,)?) => {
            unsafe { (*$slot).write($value) }
        };
    }

    // 1 kHz granularity for task scheduling.
    #[monotonic(binds = SysTick, default = true)]
    type Mono = Systick<1000>;

    /// A scheduled trigger plus the emission snapshot it referenced
    /// in its output tick, resolved at enqueue time so pending
    /// triggers keep their kit/tuning/macros across a culture switch
    /// (spec 4.4.5 ring-out).
    #[cfg(feature = "groovebox")]
    #[derive(Clone, Copy, Default)]
    struct PendingTrigger {
        trigger: ScheduledTrigger,
        snapshot: TriggerSnapshot,
    }

    #[cfg(feature = "groovebox")]
    struct GrooveboxAudio {
        engine: KitEngine<'static, 6>,
        pending: [PendingTrigger; MAX_PENDING_TRIGGERS],
        pending_len: usize,
        external_gate: ExternalExcitationGate,
        sample_cursor: u64,
        last_activity_tick: u64,
        /// Engine output history for Catmull-Rom cubic
        /// interpolation up to the hardware rate. Round 7 ran
        /// the engine at SAMPLE_RATE/2 after recording analysis
        /// showed ~750 Hz periodicity (whole DMA buffer
        /// repeating = audio ISR overrun). Round 8 recording:
        /// repeats mostly gone (500-1000 Hz energy 72% -> 27%,
        /// lag-64 autocorrelation 0.73 -> 0.25) but still
        /// present (loud-block repeat fraction 55% -> 3.6%),
        /// so half rate is still too heavy with all six voices
        /// sympathy-woken plus control/input. Quarter rate
        /// (23,896 Hz) puts the engine at ~1.4x legacy cost
        /// instead of ~2.8x; kit lowpass cutoffs are <= 9 kHz,
        /// under the 11.9 kHz engine Nyquist. Cubic (not
        /// Round 11: 4x polyphase windowed-sinc interpolation
        /// (16 taps/phase) replaces Catmull-Rom, whose images
        /// of 5-8 kHz content were only -29..-14 dBc (audit
        /// simulation) -- an always-present inharmonic sheen.
        /// ~8 engine samples of latency (~0.33 ms) is inaudible.
        interp_hist: [(f32, f32); 16],
        /// Last snapshot actually applied to the engine; trigger
        /// application skips the setter chain when unchanged
        /// (routing is the expensive part in the audio ISR).
        last_snapshot: Option<TriggerSnapshot>,
    }

    #[cfg(feature = "groovebox")]
    struct GrooveboxControlEndpoint {
        output_producer: Producer<'static, GrooveboxControlOutput, 8>,
        activity_consumer: Consumer<'static, [u8; 6], 8>,
    }

    #[cfg(not(feature = "groovebox"))]
    struct GrooveboxControlEndpoint;

    #[cfg(feature = "groovebox")]
    struct GrooveboxAudioEndpoint {
        output_consumer: Consumer<'static, GrooveboxControlOutput, 8>,
        activity_producer: Producer<'static, [u8; 6], 8>,
    }

    #[cfg(not(feature = "groovebox"))]
    struct GrooveboxAudioEndpoint;

    #[cfg(feature = "groovebox")]
    impl GrooveboxAudio {
        /// Apply kit/tuning/macros/width from a control output.
        /// Split from trigger enqueue so a backlog of queued
        /// outputs applies state only once (from the newest):
        /// each setter can re-run routing (~65-90k cycles on
        /// hardware), and draining up to 8 queued outputs with
        /// full setter chains amplified audio-ISR overrun.
        fn apply_state(&mut self, output: &GrooveboxControlOutput) {
            // Culture/scale selection (spec 4.4.5): idle voices adopt
            // the new kit/tuning at once; ringing voices ring out
            // with their struck personality inside the engine, and
            // queued triggers re-apply their own snapshot below.
            if self
                .engine
                .apply_snapshot(output.kit, output.tuning, output.macros, output.width)
                .is_err()
            {
                defmt::error!("Failed to apply groovebox state");
            }
            self.last_snapshot = Some(TriggerSnapshot {
                macros: output.macros,
                width: output.width,
                kit: output.kit,
                tuning: output.tuning,
            });
        }

        fn enqueue_triggers(&mut self, output: &GrooveboxControlOutput) {
            for trigger in output.triggers.iter().take(output.trigger_count as usize) {
                if self.pending_len == self.pending.len() {
                    defmt::error!("Groovebox audio trigger queue overflow");
                    break;
                }
                let snapshot = output
                    .snapshots
                    .get(trigger.snapshot as usize)
                    .copied()
                    .unwrap_or_default();
                let mut index = self.pending_len;
                while index > 0 && self.pending[index - 1].trigger.sample > trigger.sample {
                    index -= 1;
                }
                // Block-shift the tail instead of copying element by
                // element in the audio interrupt.
                self.pending.copy_within(index..self.pending_len, index + 1);
                self.pending[index] = PendingTrigger {
                    trigger: *trigger,
                    snapshot,
                };
                self.pending_len += 1;
            }
        }

        fn process(
            &mut self,
            buffer: &mut [(f32, f32); arplus_firmware::audio::BLOCK_LENGTH],
            random: &mut RandomGenerator,
            input_connected: bool,
        ) {
            // Fail-safe external excitation gate (see
            // ExternalExcitationGate): never inject the probe
            // normalling signal or a sustained DC/square level.
            let block_peak = buffer
                .iter()
                .map(|sample| sample.0.abs())
                .fold(0.0_f32, f32::max);
            let external_open = self.external_gate.update_block(input_connected, block_peak);
            // Degradation guard: applying a trigger runs kit/
            // tuning/macro setters plus exciter fill; cap how many
            // land in one block so a trigger flood can never blow
            // the block budget and freeze the panel (excess stays
            // queued for the next block, ~0.67 ms later).
            let mut applied_triggers = 0_usize;
            // Quarter-rate engine: one engine sample per four
            // output frames, Catmull-Rom interpolated. Triggers
            // due within the group land on the group.
            for (group_index, group) in buffer.chunks_exact_mut(4).enumerate() {
                let current_sample = self.sample_cursor + (group_index * 4 + 3) as u64;
                while applied_triggers < 8
                    && self.pending_len > 0
                    && self.pending[0].trigger.sample <= current_sample
                {
                    applied_triggers += 1;
                    let pending = self.pending[0];
                    let trigger = pending.trigger;
                    let snapshot = pending.snapshot;
                    self.pending.copy_within(1..self.pending_len, 0);
                    self.pending_len -= 1;
                    // Apply the trigger's kit/tuning snapshot at its
                    // audible time, so a bar-head culture switch
                    // lands exactly on the bar head even though
                    // control emitted it a grid delay earlier.
                    let snapshot_changed = match self.last_snapshot {
                        Some(last) => {
                            !core::ptr::eq(last.kit, snapshot.kit)
                                || last.tuning != snapshot.tuning
                                || last.macros != snapshot.macros
                                || last.width != snapshot.width
                        }
                        None => true,
                    };
                    if snapshot_changed {
                        if self
                            .engine
                            .apply_snapshot(
                                snapshot.kit,
                                snapshot.tuning,
                                snapshot.macros,
                                snapshot.width,
                            )
                            .is_err()
                        {
                            defmt::error!("Failed to apply scheduled groovebox snapshot");
                        }
                        self.last_snapshot = Some(snapshot);
                    }
                    if self
                        .engine
                        .trigger_voice_articulated(
                            trigger.voice as usize,
                            trigger.velocity,
                            trigger.gate_seconds,
                            trigger.articulation,
                            random,
                        )
                        .is_err()
                    {
                        defmt::error!("Failed to trigger scheduled groovebox voice");
                    }
                }
                // The probe detector starts in the "not detected"
                // state and needs ~32 blocks to lock onto the
                // probe sequence on an unpatched input; injecting
                // before that rings voice 0 with the probe square
                // wave at boot (and stale RX halves under overrun
                // can re-trigger misdetection). Only inject after
                // the first half second.
                if external_open && self.sample_cursor > (SAMPLE_RATE / 2) as u64 {
                    // Decimate the input group by averaging.
                    let excitation = self
                        .external_gate
                        .process_sample((group[0].0 + group[1].0 + group[2].0 + group[3].0) * 0.25);
                    self.engine.inject_external_excitation(excitation);
                }
                let current = self.engine.next_sample();
                self.interp_hist.copy_within(1.., 0);
                self.interp_hist[15] = current;
                for (offset, frame) in group.iter_mut().enumerate() {
                    *frame = polyphase_upsample(&self.interp_hist, offset);
                }
            }
            // Startup mute + fade-in: the first ~0.25 s after audio
            // start is silent, then gain ramps over ~0.25 s, so a
            // misbehaving engine state at boot cannot blast the
            // outputs before control has run.
            let gain = startup_gain(self.sample_cursor);
            if gain < 1.0 {
                for sample in buffer.iter_mut() {
                    sample.0 *= gain;
                    sample.1 *= gain;
                }
            }
            self.sample_cursor += buffer.len() as u64;
        }

        fn take_voice_activity(&mut self) -> Option<[u8; 6]> {
            let control_tick = self.sample_cursor * 1_000 / SAMPLE_RATE as u64;
            if control_tick == self.last_activity_tick {
                return None;
            }
            self.last_activity_tick = control_tick;
            Some(
                self.engine
                    .voice_activity()
                    .map(|level| (level * 250.0).clamp_f32(0.0, 15.0) as u8),
            )
        }
    }

    /// 4x polyphase windowed-sinc upsampling coefficients
    /// (Blackman window, 10.5 kHz cutoff at the 23,896 Hz
    /// engine rate, each phase normalized to unity DC gain).
    /// Replaces Catmull-Rom (round 11 distortion audit: its
    /// first image of 5-8 kHz content was only -29..-14 dBc,
    /// returning exciter/mechanical-noise HF as inharmonic
    /// 15.9-18.9 kHz sheen; windowed sinc pushes images to
    /// roughly -60 dBc). 16 taps/phase stereo is ~32 MAC per
    /// output frame, negligible against the block budget.
    #[cfg(feature = "groovebox")]
    const POLYPHASE: [[f32; 16]; 4] = [
        [
            -0.0000000, -0.0006841, 0.0047210, -0.0162485, 0.0387184, -0.0704483, 0.1022903,
            0.8787854, 0.1183015, -0.0949632, 0.0619082, -0.0318878, 0.0122979, -0.0031463,
            0.0003555, 0.0000000,
        ],
        [
            -0.0000000, -0.0008571, 0.0043980, -0.0111765, 0.0169370, -0.0063857, -0.0661446,
            0.7997814, 0.3674987, -0.1540656, 0.0707546, -0.0268950, 0.0070343, -0.0007109,
            -0.0001687, -0.0000000,
        ],
        [
            -0.0000000, -0.0006450, 0.0022301, -0.0020207, -0.0084488, 0.0465295, -0.1516043,
            0.6139593, 0.6139593, -0.1516043, 0.0465295, -0.0084488, -0.0020207, 0.0022301,
            -0.0006450, -0.0000000,
        ],
        [
            -0.0000000, -0.0001687, -0.0007109, 0.0070343, -0.0268950, 0.0707546, -0.1540656,
            0.3674987, 0.7997814, -0.0661446, -0.0063857, 0.0169370, -0.0111765, 0.0043980,
            -0.0008571, -0.0000000,
        ],
    ];

    /// One upsampled frame: `phase` 0..4 interpolates between
    /// hist[7] and hist[8] (8 engine samples of latency).
    #[cfg(feature = "groovebox")]
    fn polyphase_upsample(hist: &[(f32, f32); 16], phase: usize) -> (f32, f32) {
        let coeffs = &POLYPHASE[phase];
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        for (sample, coeff) in hist.iter().zip(coeffs.iter()) {
            left += sample.0 * coeff;
            right += sample.1 * coeff;
        }
        (left, right)
    }

    /// Startup mute/fade gain from the audio sample cursor:
    /// silent for the first quarter second, linear ramp over the
    /// next quarter second, then unity.
    #[cfg(feature = "groovebox")]
    fn startup_gain(sample_cursor: u64) -> f32 {
        let mute = (SAMPLE_RATE / 4) as u64;
        let ramp = (SAMPLE_RATE / 4) as u64;
        if sample_cursor < mute {
            0.0
        } else if sample_cursor >= mute + ramp {
            1.0
        } else {
            (sample_cursor - mute) as f32 / ramp as f32
        }
    }

    /// Output safety limiter applied to every rendered block,
    /// both firmware variants: non-finite samples become silence
    /// and magnitude soft-limits toward 0.90 (identity below the
    /// 0.72 knee), so no engine state can put full-scale
    /// garbage on the outputs and peaks round off instead of
    /// hard-clipping (hardware round 6, 2026-12-18; scaled
    /// x1.5 in round 10; round 11 raised knee/limit to
    /// 0.72/0.90 with the +3 dB gain-up, asymptote capped
    /// below DAC full scale). The
    /// groovebox engine soft-limits at 0.90 upstream and never
    /// reaches this knee in normal operation; legacy peaks
    /// soften rather than clip.
    fn clamp_output(buffer: &mut [(f32, f32); arplus_firmware::audio::BLOCK_LENGTH]) {
        #[cfg(feature = "diag-muted")]
        {
            for sample in buffer.iter_mut() {
                *sample = (0.0, 0.0);
            }
            return;
        }
        #[cfg(not(feature = "diag-muted"))]
        {
            fn soft_limit(sample: f32) -> f32 {
                const KNEE: f32 = 0.72;
                const LIMIT: f32 = 0.90;
                if !sample.is_finite() {
                    return 0.0;
                }
                let magnitude = sample.abs();
                if magnitude <= KNEE {
                    sample
                } else {
                    let excess = (magnitude - KNEE) / (LIMIT - KNEE);
                    let limited = KNEE + (LIMIT - KNEE) * (excess / (1.0 + excess));
                    if sample < 0.0 {
                        -limited
                    } else {
                        limited
                    }
                }
            }
            for sample in buffer.iter_mut() {
                sample.0 = soft_limit(sample.0);
                sample.1 = soft_limit(sample.1);
            }
        }
    }

    #[cfg(not(feature = "groovebox"))]
    type AudioDsp = Dsp;
    #[cfg(feature = "groovebox")]
    type AudioDsp = GrooveboxAudio;
    /// What RTIC locals hold: a reference into the SRAM static
    /// (`None` only if groovebox engine construction failed).
    #[cfg(not(feature = "groovebox"))]
    type DspLocal = &'static mut AudioDsp;
    #[cfg(feature = "groovebox")]
    type DspLocal = Option<&'static mut AudioDsp>;
    #[cfg(feature = "groovebox")]
    type SettingsProducer = Producer<'static, GrooveboxSettings, 8>;
    #[cfg(not(feature = "groovebox"))]
    type SettingsProducer = ();
    #[cfg(feature = "groovebox")]
    type SettingsConsumer = Consumer<'static, GrooveboxSettings, 8>;
    #[cfg(not(feature = "groovebox"))]
    type SettingsConsumer = ();

    #[derive(Clone, Copy, Default)]
    pub struct PersistenceCache {
        save: Option<Save>,
        #[cfg(feature = "groovebox")]
        groovebox_settings: Option<GrooveboxSettings>,
    }

    impl PersistenceCache {
        fn has_updates(self) -> bool {
            #[cfg(feature = "groovebox")]
            {
                self.save.is_some() || self.groovebox_settings.is_some()
            }
            #[cfg(not(feature = "groovebox"))]
            {
                self.save.is_some()
            }
        }
    }

    // In-place initializers for the SRAM statics. Each is
    // `#[inline(never)]` on purpose: at opt-level "z" the compiler
    // gives every by-value temporary its own non-overlapping frame
    // slot, so constructing all large objects inside RTIC init
    // summed their sizes into one giant frame (72,664 B measured
    // 2026-12-18 even with the objects themselves in SRAM).
    // Sequential helper calls reuse the same stack region, so the
    // init path depth is the largest single helper frame, not the
    // sum. The stack gate measures the result; keep new large
    // construction behind helpers like these.

    #[inline(never)]
    fn init_queue<T, const N: usize>(
        slot: *mut MaybeUninit<Queue<T, N>>,
    ) -> (Producer<'static, T, N>, Consumer<'static, T, N>) {
        init_static!(slot, Queue::new()).split()
    }

    #[cfg(feature = "groovebox")]
    #[inline(never)]
    fn init_controller(
        seed: u64,
        save: Save,
        settings: GrooveboxSettings,
    ) -> &'static mut Controller {
        // SAFETY: CONTROLLER is written once, here, during init.
        unsafe {
            Controller::init_in_place(
                &mut *core::ptr::addr_of_mut!(CONTROLLER),
                seed,
                save,
                settings,
            )
        }
    }

    #[cfg(not(feature = "groovebox"))]
    #[inline(never)]
    fn init_controller(seed: u64, save: Save) -> &'static mut Controller {
        // SAFETY: CONTROLLER is written once, here, during init.
        unsafe {
            Controller::init_in_place(
                &mut *core::ptr::addr_of_mut!(CONTROLLER),
                seed,
                save,
                GrooveboxSettings::default(),
            )
        }
    }

    #[cfg(not(feature = "groovebox"))]
    #[inline(never)]
    fn init_dsp(memory: &mut MemoryManager) -> DspLocal {
        init_static!(
            core::ptr::addr_of_mut!(DSP),
            Dsp::new(SAMPLE_RATE as f32, memory),
        )
    }

    #[cfg(feature = "groovebox")]
    #[inline(never)]
    fn init_dsp(memory: &mut MemoryManager, random_generator: &mut RandomGenerator) -> DspLocal {
        // Field-by-field into the static: only the KitEngine
        // construction temporary touches this frame.
        let slot = core::ptr::addr_of_mut!(DSP).cast::<GrooveboxAudio>();
        unsafe {
            for index in 0..MAX_PENDING_TRIGGERS {
                core::ptr::write(
                    core::ptr::addr_of_mut!((*slot).pending[index]),
                    PendingTrigger::default(),
                );
            }
            core::ptr::write(core::ptr::addr_of_mut!((*slot).pending_len), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*slot).external_gate),
                ExternalExcitationGate::new(),
            );
            core::ptr::write(core::ptr::addr_of_mut!((*slot).sample_cursor), 0);
            core::ptr::write(core::ptr::addr_of_mut!((*slot).last_activity_tick), 0);
            core::ptr::write(
                core::ptr::addr_of_mut!((*slot).interp_hist),
                [(0.0, 0.0); 16],
            );
            core::ptr::write(core::ptr::addr_of_mut!((*slot).last_snapshot), None);
        }
        // SAFETY: the engine field is written once, here, during
        // init; the other GrooveboxAudio fields were written above.
        let engine_slot = unsafe {
            &mut *core::ptr::addr_of_mut!((*slot).engine)
                .cast::<MaybeUninit<KitEngine<'static, 6>>>()
        };
        match KitEngine::<6>::init_in_place(
            engine_slot,
            (SAMPLE_RATE / 4) as f32,
            memory,
            &METAL_KIT,
        ) {
            Ok(engine) => {
                if engine.set_macros(MacroValues::default()).is_err() {
                    defmt::error!("Failed to initialize groovebox macros");
                }
                #[cfg(feature = "profiling")]
                {
                    let stress_macros = MacroValues {
                        tune: 1.0,
                        material: 1.0,
                        strike: 1.0,
                        sympathy_body: 1.0,
                        decay: 1.0,
                        ombak: 0.5,
                    };
                    if engine.set_macros(stress_macros).is_err() {
                        defmt::error!("Failed to set profiling macros");
                    }
                    if engine.trigger_all(10.0, random_generator).is_err() {
                        defmt::error!("Failed to start profiling stress voices");
                    }
                }
                #[cfg(not(feature = "profiling"))]
                let _ = random_generator;
                // SAFETY: all GrooveboxAudio fields are initialized.
                unsafe { Some(&mut *slot) }
            }
            Err(_) => {
                defmt::error!("Failed to initialize groovebox engine");
                None
            }
        }
    }

    #[shared]
    struct Shared {
        persistence_cache: PersistenceCache,
    }

    #[local]
    struct Local {
        audio_interface: AudioInterface,
        random_generator: RandomGenerator,
        flash_memory_interface: FlashMemoryInterface,
        control_input_interface: ControlInputInterface,
        control_output_interface: ControlOutputInterface,
        audio_probe_interface: AudioProbeInterface,
        dsp: DspLocal,
        controller: &'static mut Controller,
        version_indicator: VersionIndicator,
        dsp_attributes_producer: Producer<'static, DspAttributes, 8>,
        dsp_attributes_consumer: Consumer<'static, DspAttributes, 8>,
        groovebox_control_endpoint: GrooveboxControlEndpoint,
        groovebox_audio_endpoint: GrooveboxAudioEndpoint,
        control_input_snapshot_producer: Producer<'static, ControlInputSnapshot, 8>,
        control_input_snapshot_consumer: Consumer<'static, ControlInputSnapshot, 8>,
        save_producer: Producer<'static, Save, 8>,
        save_consumer: Consumer<'static, Save, 8>,
        settings_producer: SettingsProducer,
        settings_consumer: SettingsConsumer,
    }

    #[init]
    fn init(mut cx: init::Context) -> (Shared, Local, init::Monotonics) {
        defmt::info!("Starting the firmware, initializing resources");

        if cfg!(feature = "idle-measuring") || cfg!(feature = "profiling") {
            cx.core.DCB.enable_trace();
            cx.core.DWT.enable_cycle_counter();
        }

        // Queues are constructed in their SRAM statics (see the
        // statics above); `split` on a `&'static mut Queue` yields
        // the `'static` producer/consumer halves RTIC locals need.
        let (dsp_attributes_producer, dsp_attributes_consumer) =
            init_queue(core::ptr::addr_of_mut!(DSP_ATTRIBUTES_QUEUE));
        #[cfg(feature = "groovebox")]
        let (groovebox_output_producer, groovebox_output_consumer) =
            init_queue(core::ptr::addr_of_mut!(GROOVEBOX_OUTPUT_QUEUE));
        #[cfg(feature = "groovebox")]
        let (voice_activity_producer, voice_activity_consumer) =
            init_queue(core::ptr::addr_of_mut!(VOICE_ACTIVITY_QUEUE));
        #[cfg(feature = "groovebox")]
        let groovebox_control_endpoint = GrooveboxControlEndpoint {
            output_producer: groovebox_output_producer,
            activity_consumer: voice_activity_consumer,
        };
        #[cfg(feature = "groovebox")]
        let groovebox_audio_endpoint = GrooveboxAudioEndpoint {
            output_consumer: groovebox_output_consumer,
            activity_producer: voice_activity_producer,
        };
        #[cfg(not(feature = "groovebox"))]
        let groovebox_control_endpoint = GrooveboxControlEndpoint;
        #[cfg(not(feature = "groovebox"))]
        let groovebox_audio_endpoint = GrooveboxAudioEndpoint;
        let (control_input_snapshot_producer, control_input_snapshot_consumer) =
            init_queue(core::ptr::addr_of_mut!(INPUT_SNAPSHOT_QUEUE));
        let (save_producer, save_consumer) = init_queue(core::ptr::addr_of_mut!(SAVE_QUEUE));
        #[cfg(feature = "groovebox")]
        let (settings_producer, settings_consumer) =
            init_queue(core::ptr::addr_of_mut!(SETTINGS_QUEUE));
        #[cfg(not(feature = "groovebox"))]
        let (settings_producer, settings_consumer) = ((), ());

        let system = System::init(cx.core, cx.device);
        let mono = system.mono;
        let mut random_generator = system.random_generator;
        let mut audio_interface = system.audio_interface;
        let mut flash_memory_interface = system.flash_memory_interface;
        let mut control_input_interface = system.control_input_interface;
        let control_output_interface = system.control_output_interface;
        let audio_probe_interface = system.audio_probe_interface;

        startup_sequence::warm_up_control_input(&mut control_input_interface);
        let save = startup_sequence::retrieve_save(
            &mut control_input_interface,
            &mut flash_memory_interface,
        );
        #[cfg(feature = "groovebox")]
        let groovebox_settings = flash_memory_interface.load_groovebox_settings();
        let seed = u64::from_be_bytes(unsafe {
            // PANIC: This may fail in case the HAL fails to generate a random
            // number. In which case, it is ok to fail early here. So far that
            // never happened to me.
            core::mem::transmute::<[[u8; 2]; 4], [u8; 8]>([
                random_generator.u16().unwrap().to_be_bytes(),
                random_generator.u16().unwrap().to_be_bytes(),
                random_generator.u16().unwrap().to_be_bytes(),
                random_generator.u16().unwrap().to_be_bytes(),
            ])
        });
        defmt::debug!("Using seed={:?}", seed);
        #[cfg(feature = "groovebox")]
        let controller = init_controller(seed, save, groovebox_settings);
        #[cfg(not(feature = "groovebox"))]
        let controller = init_controller(seed, save);
        let mut stack_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });
        #[cfg(not(feature = "groovebox"))]
        let dsp = init_dsp(&mut stack_manager);
        #[cfg(feature = "groovebox")]
        let dsp = init_dsp(&mut stack_manager, &mut random_generator);
        let version_indicator = VersionIndicator::new(BLINKS, system.status_led);

        defmt::info!("Spawning tasks");

        audio_interface.spawn();
        version_indicator_loop::spawn().unwrap();
        control_loop::spawn().unwrap();
        input_collection_loop::spawn().unwrap();
        save_caching_loop::spawn().unwrap();
        save_pacing_loop::spawn().unwrap();

        (
            Shared {
                persistence_cache: PersistenceCache::default(),
            },
            Local {
                audio_interface,
                random_generator,
                flash_memory_interface,
                control_input_interface,
                control_output_interface,
                audio_probe_interface,
                dsp,
                controller,
                version_indicator,
                dsp_attributes_producer,
                dsp_attributes_consumer,
                groovebox_control_endpoint,
                groovebox_audio_endpoint,
                control_input_snapshot_producer,
                control_input_snapshot_consumer,
                save_producer,
                save_consumer,
                #[cfg(feature = "groovebox")]
                settings_producer,
                #[cfg(not(feature = "groovebox"))]
                settings_producer,
                #[cfg(feature = "groovebox")]
                settings_consumer,
                #[cfg(not(feature = "groovebox"))]
                settings_consumer,
            },
            init::Monotonics(mono),
        )
    }

    #[task(
        local = [
            control_input_interface,
            control_input_snapshot_producer,
        ],
        // Above audio/control (3): sampling is cheap (1 kHz ADC +
        // gate reads) and must never starve, or pots/buttons/clock
        // all appear dead while audio keeps running (2026-12-18
        // hardware round 5).
        priority = 4,
    )]
    fn input_collection_loop(cx: input_collection_loop::Context) {
        let control_input_interface = cx.local.control_input_interface;
        let control_input_snapshot_producer = cx.local.control_input_snapshot_producer;

        control_input_interface.sample();

        let _ = control_input_snapshot_producer.enqueue(control_input_interface.snapshot());

        // NOTE: This must be timed at the end. Otherwise, this task may get an interrupt
        // during sampling, which would then follow by immediate second execution of this
        // task, not giving enough time for the probe signal to propagate.
        input_collection_loop::spawn_after(1.millis()).ok().unwrap();
    }

    #[task(
        local = [
            controller,
            control_output_interface,
            dsp_attributes_producer,
            control_input_snapshot_consumer,
            save_producer,
            settings_producer,
            groovebox_control_endpoint,
        ],
        priority = 3,
    )]
    fn control_loop(cx: control_loop::Context) {
        control_loop::spawn_after(1.millis()).ok().unwrap();

        let controller = cx.local.controller;
        let control_output_interface = cx.local.control_output_interface;
        let _dsp_attributes_producer = cx.local.dsp_attributes_producer;
        let control_input_snapshot_consumer = cx.local.control_input_snapshot_consumer;
        let save_producer = cx.local.save_producer;
        #[cfg(feature = "groovebox")]
        let settings_producer = cx.local.settings_producer;
        #[cfg(not(feature = "groovebox"))]
        let _settings_producer = cx.local.settings_producer;
        #[cfg(feature = "groovebox")]
        let groovebox_control_endpoint = cx.local.groovebox_control_endpoint;

        queue_utils::warn_about_capacity("input_snapshot", control_input_snapshot_consumer);

        #[cfg(feature = "groovebox")]
        if let Some(activity) =
            queue_utils::dequeue_last(&mut groovebox_control_endpoint.activity_consumer)
        {
            controller.set_voice_activity(activity);
        }
        // Coalesce queued snapshots into one application: pots/
        // buttons/CVs from the newest, gate levels OR-ed across
        // the backlog so a short clock pulse that rose and fell
        // between control ticks still registers its edge
        // (2026-12-18 hardware: clock in, no sound), without
        // running the full controller up to 8x per tick under
        // backlog (which starved input sampling, round 5).
        let mut merged_snapshot = None;
        while let Some(snapshot) = control_input_snapshot_consumer.dequeue() {
            match &mut merged_snapshot {
                None => merged_snapshot = Some(snapshot),
                Some(merged) => {
                    let gates = [
                        merged.gates[0] || snapshot.gates[0],
                        merged.gates[1] || snapshot.gates[1],
                    ];
                    *merged = snapshot;
                    merged.gates = gates;
                }
            }
        }
        if let Some(snapshot) = merged_snapshot {
            let result = controller.apply_input_snapshot(snapshot, audio_sample_cursor());
            if let Some(save) = result.save {
                let _ = save_producer.enqueue(save);
            }
            #[cfg(feature = "groovebox")]
            if let Some(settings) = result.groovebox_settings {
                if settings_producer.enqueue(settings).is_err() {
                    defmt::error!("Groovebox settings queue overflow");
                }
            }
            #[cfg(not(feature = "groovebox"))]
            let _ = _dsp_attributes_producer.enqueue(result.dsp_attributes);
            #[cfg(feature = "groovebox")]
            {
                if result.groovebox.fault {
                    defmt::error!("Groovebox control reported a fault");
                }
                if groovebox_control_endpoint
                    .output_producer
                    .enqueue(result.groovebox)
                    .is_err()
                {
                    defmt::error!("Groovebox control queue overflow");
                }
            }
        }

        let desired_output_state = controller.tick();
        #[cfg(not(feature = "groovebox"))]
        control_output_interface.set_state(&desired_output_state);
        #[cfg(feature = "groovebox")]
        control_output_interface.set_groovebox_state(&desired_output_state);
    }

    // Priority 3, equal to control_loop, not above it: the
    // groovebox engine is far heavier than the legacy DSP, and at
    // priority 4 an overrunning audio ISR starved control/version
    // tasks entirely (2026-12-18 hardware: solid USER LED, dead
    // panel/knobs/clock, DMA looping unwritten buffer garbage at
    // full scale). Equal priority serializes audio and control:
    // worst case is an audio dropout, never a dead panel.
    #[task(
        binds = DMA1_STR1,
        local = [
            audio_interface,
            audio_probe_interface,
            random_generator,
            dsp,
            dsp_attributes_consumer,
            groovebox_audio_endpoint,
        ],
        priority = 3,
    )]
    fn dsp_loop(cx: dsp_loop::Context) {
        let audio_interface = cx.local.audio_interface;
        let audio_probe_interface = cx.local.audio_probe_interface;
        let random_generator = cx.local.random_generator;
        let dsp = cx.local.dsp;
        let dsp_attributes_consumer = cx.local.dsp_attributes_consumer;
        #[cfg(feature = "groovebox")]
        let groovebox_audio_endpoint = cx.local.groovebox_audio_endpoint;

        queue_utils::warn_about_capacity("dsp_attributes", dsp_attributes_consumer);

        // XXX: Selection happens already here to put as much distance between
        // the setting and reading in the next DSP cycle.
        audio_probe_interface.broadcaster.tick();

        #[cfg(not(feature = "groovebox"))]
        if let Some(attributes) = queue_utils::dequeue_last(dsp_attributes_consumer) {
            dsp.set_attributes(attributes, random_generator);
        }
        #[cfg(feature = "groovebox")]
        let _ = queue_utils::dequeue_last(dsp_attributes_consumer);
        #[cfg(feature = "groovebox")]
        {
            let mut latest_output = None;
            while let Some(output) = groovebox_audio_endpoint.output_consumer.dequeue() {
                if let Some(audio) = dsp.as_deref_mut() {
                    audio.enqueue_triggers(&output);
                }
                latest_output = Some(output);
            }
            if let (Some(audio), Some(output)) = (dsp.as_deref_mut(), latest_output.as_ref()) {
                audio.apply_state(output);
            }
        }

        #[cfg(feature = "profiling")]
        let profiling_start = arplus_firmware::profiling::cycle_count();
        audio_interface.update_buffer(|buffer| {
            audio_probe_interface.detector.write_from_left(buffer);
            #[cfg(not(feature = "groovebox"))]
            let input_connected = !audio_probe_interface.detector.detected();
            #[cfg(not(feature = "groovebox"))]
            dsp.process(buffer, input_connected, random_generator);
            #[cfg(feature = "groovebox")]
            let input_connected = !audio_probe_interface.detector.detected();
            #[cfg(feature = "groovebox")]
            if let Some(audio) = dsp.as_deref_mut() {
                audio.process(buffer, random_generator, input_connected);
            } else {
                for sample in buffer.iter_mut() {
                    *sample = (0.0, 0.0);
                }
            }
            clamp_output(buffer);
        });
        #[cfg(feature = "groovebox")]
        if let Some(audio) = dsp.as_deref_mut() {
            publish_audio_sample_cursor(audio.sample_cursor);
            if let Some(activity) = audio.take_voice_activity() {
                if groovebox_audio_endpoint
                    .activity_producer
                    .enqueue(activity)
                    .is_err()
                {
                    defmt::error!("Voice activity queue overflow");
                }
            }
        }
        #[cfg(feature = "profiling")]
        arplus_firmware::profiling::record(profiling_start);
    }

    #[task(
        local = [
            save_consumer,
            settings_consumer,
        ],
        shared = [
            persistence_cache,
        ],
        priority = 3,
    )]
    fn save_caching_loop(cx: save_caching_loop::Context) {
        save_caching_loop::spawn_after(1.millis()).ok().unwrap();

        let save_consumer = cx.local.save_consumer;
        let mut persistence_cache = cx.shared.persistence_cache;
        #[cfg(feature = "groovebox")]
        let settings_consumer = cx.local.settings_consumer;
        #[cfg(not(feature = "groovebox"))]
        let _settings_consumer = cx.local.settings_consumer;

        queue_utils::warn_about_capacity("save_consumer", save_consumer);

        if let Some(save) = queue_utils::dequeue_last(save_consumer) {
            persistence_cache.lock(|cache| {
                cache.save = Some(save);
            });
        }
        #[cfg(feature = "groovebox")]
        if let Some(settings) = queue_utils::dequeue_last(settings_consumer) {
            persistence_cache.lock(|cache| {
                cache.groovebox_settings = Some(settings);
            });
        }
    }

    #[task(
        shared = [
            persistence_cache,
        ],
        priority = 3,
    )]
    fn save_pacing_loop(mut cx: save_pacing_loop::Context) {
        save_pacing_loop::spawn_after(10.secs()).ok().unwrap();

        let pending = cx.shared.persistence_cache.lock(|cache| {
            let pending = *cache;
            *cache = PersistenceCache::default();
            pending
        });
        if pending.has_updates() {
            // NOTE: Lazy evalutation to avoid expensive logging
            #[allow(clippy::unnecessary_lazy_evaluations)]
            save_coroutine::spawn(pending)
                .unwrap_or_else(|_| defmt::warn!("Failed issuing store request"));
        }
    }

    #[task(
        local = [
            flash_memory_interface
        ]
    )]
    fn save_coroutine(cx: save_coroutine::Context, pending: PersistenceCache) {
        let flash_memory_interface = cx.local.flash_memory_interface;
        if let Some(save) = pending.save {
            flash_memory_interface.save(save);
        }
        #[cfg(feature = "groovebox")]
        if let Some(settings) = pending.groovebox_settings {
            flash_memory_interface.save_groovebox_settings(settings);
        }
    }

    #[task(
        local = [
            version_indicator
        ]
    )]
    fn version_indicator_loop(cx: version_indicator_loop::Context) {
        let version_indicator = cx.local.version_indicator;
        let required_sleep = version_indicator.cycle();
        version_indicator_loop::spawn_after(required_sleep).unwrap();
    }

    #[idle(local = [idling: u32 = 0, start: u32 = 0])]
    fn idle(cx: idle::Context) -> ! {
        if cfg!(feature = "idle-measuring") {
            use core::sync::atomic::{self, Ordering};
            use daisy::pac::DWT;

            const USECOND: u32 = 480;
            const TIME_LIMIT: u32 = USECOND * 10_000; // 0.01 second

            defmt::info!("Idle measuring is enabled");

            let idling: &'static mut u32 = cx.local.idling;
            let start: &'static mut u32 = cx.local.start;

            atomic::compiler_fence(Ordering::Acquire);
            *start = DWT::cycle_count();

            loop {
                cortex_m::interrupt::free(|_cs| {
                    cortex_m::asm::delay(USECOND);
                    *idling += USECOND;
                });

                if *idling >= TIME_LIMIT {
                    let now = DWT::cycle_count();
                    atomic::compiler_fence(Ordering::Release);

                    let elapsed = calculate_elapsed_dwt_ticks(now, start);

                    #[allow(clippy::cast_precision_loss)]
                    let idling_relative = *idling as f32 / elapsed as f32;
                    log_idle_time(idling_relative);

                    atomic::compiler_fence(Ordering::Acquire);
                    *start = DWT::cycle_count();
                    *idling = 0;
                }
            }
        } else {
            loop {
                cortex_m::asm::nop();
            }
        }
    }

    fn calculate_elapsed_dwt_ticks(now: u32, start: &mut u32) -> u32 {
        if now >= *start {
            now - *start
        } else {
            now + (u32::MAX - *start)
        }
    }

    fn log_idle_time(idling_relative: f32) {
        const IDLE_LIMIT: f32 = 0.1;
        let idling_percent = idling_relative * 100.0;
        if idling_relative < IDLE_LIMIT {
            defmt::warn!("Idle time={}% is below the limit", idling_percent);
        } else {
            defmt::debug!("Idle time={}%", idling_percent);
        }
    }
}
