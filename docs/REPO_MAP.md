# Repository map (Phase 0)

## Commands
- No root Cargo workspace; `control/`, `dsp/`, and `firmware/` are separate crates.
- `make` runs format, clippy, and tests; `make check-format` checks formatting without rewriting files.
- Host tests are invoked by root `make test` (`control/` and `dsp/`). The current locked DSP dev dependency `proptest 1.12.0` requires Rust 1.88+, so its host tests need a newer compiler than the pinned 1.86.0; see `docs/AGENT_NOTES.md`. `SLOW=yes make test` selects ignored DSP tests in release mode.
- Firmware target is `thumbv7em-none-eabihf` (`firmware/.cargo/config.toml:1-10`). Build without writing hardware with `cd firmware && cargo +1.86.0 build --release --target thumbv7em-none-eabihf`.
- `make flash` runs the release firmware through probe-rs; `make flash-dfu` builds a binary and writes it with dfu-util. Both are hardware-writing commands; `make diagnostics` is a hardware test.

## Crates and dependencies
- `dsp` (`arplus-dsp`, `no_std`): audio DSP. `Dsp`, `Attributes`, `TriggerAttributes`, and `Dsp::process` are in `dsp/src/lib.rs:32-104`; `KarplusStrong` is in `dsp/src/karplus_strong.rs:26`. The independent, unallocated `Percussion<const MODES>` is in `dsp/src/percussion.rs:149`; Phase 3's `METAL_KIT`, `MacroValues`, and `KitEngine<const MODES>` are in `dsp/src/kit.rs:68,147,222`. Host renderer is `dsp/examples/render.rs:1,16,453`; `Metrics`/`analyze` are in `dsp/src/metrics.rs:14,25`, enabled for tests or the `offline` feature.
- `control` (`arplus-control`, `no_std`): input interpretation, parameters, arpeggiator, scales, display state, save data, and pure clock/sequencer logic. `clock::ClockEngine` uses fixed-point sample phase; `sequencer::Sequencer` transforms patterns into fixed-capacity events and both remain unwired to `Controller` (`control/src/clock.rs:40,194`; `control/src/sequencer.rs:173,257,308`; exports `control/src/lib.rs:9-10`). Main controller entry points are `Controller`/`apply_input_snapshot` (`control/src/lib.rs:37,88`) and `generate_dsp_attributes`/`tick` (`:608,688`).
- `firmware` (`arplus-firmware`, `no_std`, RTIC/STM32H750): board setup, I/O sampling, scheduling, audio DMA, and flash writes. It depends on both `control` and `dsp`; task entry points are in `firmware/src/main.rs`.
- Dependency path: `firmware -> control -> dsp`; `firmware -> dsp`. `hack/` contains scripts, not a crate.

## Audio callback
- `DMA1_STR1` dispatches `dsp_loop` (`firmware/src/main.rs:211`). It applies the latest queued DSP attributes, then calls `AudioInterface::update_buffer` (`firmware/src/audio.rs:40`).
- In the callback closure (`firmware/src/main.rs:230-233`), the audio probe checks the left input for external excitation, then `Dsp::process` renders the 64-frame stereo buffer (`dsp/src/lib.rs:104`).
- `Dsp::process` sums string voices, then applies stereo routing, DC blockers, and overdrive (`dsp/src/lib.rs:104-186`). Sample rate is `47_793 * 2` Hz (`firmware/src/audio.rs:10`).

## Controls and I/O
- `input_collection_loop` is scheduled every 1 ms (`firmware/src/main.rs:153-165`). CVs and gates are sampled each tick; buttons and the pot multiplexer are sampled each fourth tick (`firmware/src/control_input/mod.rs:31,73-96`).
- The eight-position pot mux advances every 4 ms, so each muxed pot is sampled once per 32 ms; direct pots are sampled on two of those positions (`firmware/src/control_input/pots.rs:58-96`).
- ADC/gate readers: CVs `firmware/src/control_input/cvs.rs:55`, gates `gates.rs:36`, pots `pots.rs:58`, buttons `buttons.rs:53`. Board pin assignments are in `firmware/src/system.rs:79-134`.
- `ControlInputSnapshot` and logical ordering are in `control/src/inputs/mod.rs:12-136`: pots TONE, CHORD, TONIC, SIZE, RESONANCE, CUTOFF, CONTOUR, PLUCK, STRINGS, WIDTH; buttons TRIGGER, RS/NX, ARP, GROUP, STEREO, CV_ASSIGN, SCALE.
- CV order is TONE, CHORD, assignable, CONTOUR, CUTOFF, RESONANCE; gates are RS/NX then TRIGGER (`control/src/inputs/mod.rs:12-60,107-136`).
- `control_loop` applies snapshots and writes `ControlOutputState` (`firmware/src/main.rs:177-198`). `set_state` shifts eight LEDs and drives the QUANT. DAC (`firmware/src/control_output.rs:37-57`). Screen LED patterns are in `control/src/display.rs:270-316`.
- Audio input/BURST detection is `firmware/src/audio_probe.rs`; audio DMA handling is `firmware/src/audio.rs:40`.

## Persistence, triggers, and scales
- Save data is `Save`/`WrappedSave` with token and CRC16-USB (`control/src/save.rs:11-86`); flash scan/write is `firmware/src/flash_memory.rs:5-61`. Runtime changes queue through `control_loop`, are cached, and are paced to flash at 10-second intervals (`firmware/src/main.rs:248-291`).
- TRIGGER button/gate is combined in `Controller::reconcile_trigger` (`control/src/lib.rs:306-314`) and delayed by four control-update stages (`control/src/parameters/trigger.rs:1-30`, `control/src/lib.rs:608-665`). RS/NX button/gate handling is `control/src/lib.rs:316-340`.
- `ResetNext` is passed to the arpeggiator (`control/src/lib.rs:772-776`, `control/src/arpeggiator.rs:129-161`). The legacy input path does not route TRIGGER events into the standalone clock or sequencer engines; neither is integrated into `Controller`/firmware.
- Built-in scales are static in `Scales::new` (`control/src/scales/mod.rs:20-145`): 5 groups, 31 scale definitions total. Note projection uses 24 quarter-tone steps (`control/src/scales/scale.rs` and `quarter_tones.rs`).
- User customization is per-note offsets, not editing scale definitions: `ScaleOffsets` stores 5 groups × 8 scales × 7 steps, each offset bounded to -4..+4 quarter-tone steps (`control/src/parameters/scale_offsets.rs:1-83`). Offsets are applied while selecting arpeggiator notes and included in persistent parameters.

## Karplus-Strong
- `KarplusStrong` (`dsp/src/karplus_strong.rs:26`) owns the delay-line string and loop filter. `trigger` (`:216`) sets frequency/excitation; `populate_add` (`:75`) renders and adds samples to stereo buffers.
- `Dsp::set_attributes` selects the string and triggers it (`dsp/src/lib.rs:189-262`). Related DSP modules include `phase_delay`, `state_variable_filter`, `ad_envelope`, `ring_buffer`, `dc_blocker`, and `overdrive`.
