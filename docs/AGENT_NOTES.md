# Agent notes (Phase 0 verified facts)

## Spec §2.4 and related questions
- [fact] The 1 kHz rate in code is the RTIC input/control-loop schedule: both loops reschedule after 1 ms (`firmware/src/main.rs:153-178`). CV and gate sampling run on each input tick (`firmware/src/control_input/mod.rs:73-76`), not at a separately configured ADC ceiling.
- [fact] Buttons and pot ADC reads occur every fourth input tick (`STABILIZATION_TICKS = 4`, `firmware/src/control_input/mod.rs:31,78-92`). The mux scans 8 positions, so each muxed pot gets a read every 32 ms (~31.25 Hz); direct pots are read at positions 0 and 1 (`firmware/src/control_input/pots.rs:58-96`).
- [fact] The RS/NX button and RS/NX jack are separate inputs routed to one `ResetNext` parameter. A button action occurs on release only when no other listed button was used during the hold; the gate rising edge is ORed into the same parameter (`control/src/lib.rs:316-340`, `control/src/inputs/gate.rs:14-21`). Reset/Next behavior depends on the selected arpeggiator mode (`control/src/arpeggiator.rs:129-161`); there is no separate RESET input in the input snapshot.
- [fact] A short ARP-button tap cycles mode only when ARP CV is absent; a held/tapped button queries the ARP screen. When ARP CV is present it selects the mode instead (`control/src/lib.rs:546-565`, `control/src/parameters/arp_mode.rs:38-61`). The screen lights LED index `7 - mode` (`control/src/display.rs:305-316`); queried screens expire after 2000 display ticks (`display.rs:7,147-176`), and no active screen means all LEDs off (`control/src/lib.rs:688-696`).
- [fact] Pot order and original code roles are TONE (note/octave), CHORD, TONIC, SIZE (chord size), RESONANCE, CUTOFF, CONTOUR, PLUCK, STRINGS, WIDTH (`control/src/inputs/mod.rs:107-136`; parameter reconciliation in `control/src/lib.rs:269-394`). RESONANCE/CUTOFF are continuous DSP attributes; CONTOUR/PLUCK are sent on note triggers (`control/src/lib.rs:608-665`, `dsp/src/lib.rs:189-240`).
- [fact] Five built-in scale groups contain 31 compile-time scale definitions (`control/src/scales/mod.rs:20-145`). Runtime customization changes individual note pitches by -4..+4 quarter-tone steps for at most 7 notes; the offset table is saved. It does not edit the built-in scale definitions (`control/src/parameters/scale_offsets.rs:1-83`, `control/src/scales/scale_note.rs:18-23`).
- [fact] Before Phase 4, the legacy input path had no external clock period/tempo tracking; its `clock` references were for display animation. TRIGGER is edge-detected in `control/src/inputs/gate.rs:14-21` and button/gate events feed the note trigger pipeline (`control/src/lib.rs:306-314,608-665`).

## Build, tests, and hardware writes
- [fact] `DEVELOPMENT.md` pins Rust 1.86.0. Root `make` runs format, clippy, then tests; `SLOW=yes make` selects ignored DSP tests. `make flash` and `make flash-dfu` write firmware to hardware; neither was run. `make diagnostics` is hardware-dependent.
- [fact] `make check-format` passed for all three crates, and pinned Rust 1.86.0 clippy passed for control, DSP, and firmware.
- [fact] Pinned Rust 1.86.0 control tests passed (45). Pinned DSP tests cannot resolve the locked `proptest 1.12.0` requirement (Rust 1.88+). [Superseded in batch 1: proptest pinned to =1.11.0, DSP tests pass on Rust 1.86.] With Rust 1.100.1, DSP default tests passed (48 unit + 2 doc tests; 9 ignored by default), control tests passed (45), and all 9 ignored DSP tests passed.
- [fact] Pinned Rust 1.86.0 firmware release build passed for `thumbv7em-none-eabihf`; this only compiled the image and did not flash hardware.
- [fact] On Windows, host Rust linking failed because the installed MinGW linker lacks `libgcc_eh`/`libgcc`; checks and host tests were therefore run in WSL. The pinned DSP test failure is separately due to the locked `proptest` MSRV. [Superseded in batch 1: proptest pinned to =1.11.0.]

## License and attribution
- [fact] `LICENSE-SOFTWARE` contains GPL v3; crate manifests declare `GPL-3.0-or-later`. `LICENSE-HARDWARE` and `LICENSE-MANUAL` contain CC BY-SA 4.0.
- [fact] No `NOTICE` file is present. [Superseded in batch 7: NOTICE added with upstream attribution.] `README.md` links the Zlosynth/arplus website and retains the clone/brand attribution guidance; crate manifests retain author `Petr Horáček <petr@zlosynth.com>`.
- [fact] This directory has no `.git` metadata, so repository status/diff cannot be queried here. [Superseded: the repository is under git (GitHub ijnekenamay/arplus-Kotekan); see batch records below.]

## Phase 1 — measurement baseline
- [fact] The host renderer is `dsp/examples/render.rs`. It accepts DSP attributes, a trigger-time list, duration, sample rate, seed, and WAV path; it writes stereo float WAV and emits one metrics line. The metrics include non-finite sample count, peak, RMS, DC, -60 dB decay time, estimated fundamental, and clipping.
- [fact] `dsp/src/metrics.rs` host tests passed: 3 passed, 0 failed (`cargo +stable test metrics`). The `nonfinite` output field counts all NaN and ±inf samples, not only NaNs.
- [fact] One 10-second single-string render at 96 kHz (220 Hz, resonance/cutoff/contour/pluck 0.5, strings/chord-size 1, width 0, gain 0.25, Haas stereo, trigger at 0, seed 1) produced `metrics nonfinite=0 peak=0.071897 rms=0.001582 dc=0.000000 decay60=1.970000 f0=219.538 clip=no`. The renderer plus WAV write took 0.31 s in WSL on this host (~32x real time for this run); compilation was excluded. Output was `dsp/target/audio/phase1-baseline.wav`, stereo IEEE-float 96 kHz, 7,680,044 bytes.
- [fact] Firmware release builds passed with Rust 1.86.0 both without features and with `--features profiling` for `thumbv7em-none-eabihf`. `profiling` module and measurement call sites are `#[cfg(feature = "profiling")]`; DWT is enabled when the feature is active. No hardware was flashed during verification. A pre-change ELF comparison was not captured, and this directory has no Git metadata to recover an earlier source/binary baseline. [Superseded: git history exists now.]
- [fact] On hardware, from `firmware/`, run `DEFMT_LOG=info cargo +1.86.0 run --release --features profiling` with the configured ST-Link/probe-rs runner. This command programs/runs the board. Read the `audio callback cycles: avg=... max=... last=... callbacks=1000` defmt log; it reports every 1,000 callbacks and measures `audio_interface.update_buffer` in `firmware/src/main.rs`. No physical cycle counts were collected in this host-only run.

## Phase 2 — one metal percussion voice
- [fact] `dsp/src/percussion.rs` provides `Percussion<const MODES: usize>` for `1..=6` resonator modes. It is an independent, single voice and is not assigned in `Dsp` or firmware. The signal path uses an additive short-noise exciter, KS delay line, rod/membrane modal bank, two allpass dispersion stages, and three short body modes. Metal ratios are `1:2.76:5.40:8.93`; membrane ratios are `1:1.59:2.14:2.30:2.65:2.92`.
- [fact] The seven normalized parameters are `size`, `material`, `strike`, `decay`, `body`, `glide`, and `ombak`. Size maps from 880 Hz/small to 55 Hz/large and increases the base decay time; decay increases the decay multiplier. Material controls damping, allpass dispersion, and mode-ratio blending. Strike controls exciter hardness and strike position. `ombak` is a small ±2-cent offset selected with `PairSide`; paired voices can use opposite sides.
- [fact] Retriggers add a new exciter burst without clearing delay-line, modal, allpass, or body states. Gate expiry mutes output while resonance continues internally. Per-strike position, pitch, and strength jitter use the supplied `Random` source; renderer/test seeds are deterministic.
- [fact] Percussion host tests passed (8). They cover finite/unclipped output, monotonic decay for size and decay, additive retrigger energy, pitch within 5 cents across three sizes, repeatability for the same seed, gate muting with retained resonance, parameter/mode validation, and opposite paired detuning.
- [fact] The Phase 1 renderer accepts `--voice percussion` and percussion parameters. A 10-second 96 kHz render with default percussion parameters and a 10-second gate produced `metrics nonfinite=0 peak=0.032028 rms=0.000047 dc=-0.000000 decay60=0.210000 f0=220.243 clip=no`; the file is `dsp/target/audio/phase2-percussion.wav` (stereo IEEE-float WAV). The pitch metric excludes the first 40 ms of the percussion transient.
- [fact] Host workload was measured in WSL using three 10-second, 96 kHz renders per voice, including renderer metrics and WAV writing but excluding compilation. A single requested KS voice took 0.31–0.33 s (mean 0.32 s); percussion took 1.07–1.08 s (mean 1.08 s), about 3.4x the KS renderer time on this host. This is a relative host measurement, not an embedded cycle count.
- [fact] Validation passed: pinned Rust 1.86.0 format check and DSP clippy, Rust stable DSP tests (56 passed, 7 ignored; 2 doc tests passed), release host renderer build, and pinned Rust 1.86.0 firmware release build for `thumbv7em-none-eabihf`. No hardware was flashed.

## Phase 3 — six-voice Metal kit
- [fact] Both new DSP modules retain `GPL-3.0-or-later` SPDX identifiers. (dsp/src/kit.rs:1; dsp/src/percussion.rs:1)
- [fact] `dsp/src/kit.rs` defines a fixed six-voice `KitEngine<const MODES: usize = 6>`, a `KitDefinition` personality table, and the only included kit so far, `METAL_KIT`. Its six entries contain base size, material and mode-ratio biases, exciter, body, sympathy send, pitch glide, pan, priority, and role. Personality values are initial tunings, not values prescribed by the draft spec. The kit is host-renderable but is not integrated into the firmware's existing `Dsp` voice path. (dsp/src/kit.rs:28,68,222)
- [fact] Tune is a relative ±12-semitone frequency offset; Material and Strike offset each personality's biases and clamp to 0..1; each personality's mode-ratio offset is added to the interpolated modal ratios. Sympathy+Body and Decay use 0.25x..1.75x multipliers with clamped voice parameters. Tune is not quantized to the control crate's scales because this engine currently has no scale input. No behavior for non-Metal kits has been added. (dsp/src/kit.rs:147,180; dsp/src/percussion.rs:235,373)
- [fact] The sympathy bus is a shared three-mode resonator at 110/220/330 Hz with 180 ms decay. Voice sends and returns are low-gain; bus mode peak gain is normalized to avoid high-Q feedback growth. It sends a portion of the six-voice mix to the bridge and injects its output into each voice's next exciter sample. (dsp/src/kit.rs:316,352,360; dsp/src/percussion.rs:110)
- [fact] Host tests passed for a 243-point macro endpoint/midpoint sweep, ±12-semitone Tune endpoints, effective personality mode-ratio offsets, kit replacement without changing the engine API, and bounded finite output under maximum macros and repeated retriggers for 10 seconds at 48, 96, and 192 kHz. (dsp/src/kit.rs:410,442,462,482,513)
- [fact] The Phase 1 renderer accepts `--voice kit` and all five macro arguments. Three 10-second 96 kHz worst-case renders (six voices, six modes each, 10-second gate, all macros at 1, one simultaneous trigger, WAV/metrics included, compilation excluded) took 4.77, 4.83, and 4.83 seconds (mean 4.81 seconds, 48.1% of the audio duration) on this WSL host. Each reported `metrics nonfinite=0 peak=0.007901 rms=0.000022 dc=-0.000000 decay60=0.330000 f0=239.711 clip=no`. This host-relative result is below the initial 60% target but is not an embedded cycle measurement; no physical profiling or flashing was performed. (dsp/examples/render.rs:184,453)
- [fact] `cargo +1.86.0 fmt --all -- --check` and DSP tests (61 passed, 7 ignored; 2 doc tests passed) passed. All-target Clippy exits successfully with existing warnings; strict linting of the changed library/renderer passed with the existing ring-buffer lint excluded. Firmware release build for `thumbv7em-none-eabihf` passed without flashing. (dsp/src/kit.rs:410,442,462,482,513; dsp/src/ring_buffer.rs:85; dsp/tests/stability_test.rs:16,62; firmware/src/main.rs:211)

## Phase 4 — pure clock engine
- [fact] `control/src/clock.rs` is exported as a standalone `no_std` clock engine; it accepts sample-counter timestamps from the 1 kHz input cadence, keeps beat phase in Q32.32 samples, and reports steps/subdivisions without changing the existing controller path. (control/src/clock.rs:5,8,40,194; control/src/lib.rs:9)
- [decision] TRIGGER edges and RESET taps are modeled as quarter-note events. A first tap starts tempo measurement; the second starts internal playback. [Superseded in batch 6.6: tap tempo and internal clock removed, click required.] External clock takes priority, and missing external edges stop events rather than silently falling back to internal time. (control/src/clock.rs:131,165,263)
- [decision] Tempo uses a 1/4 EMA update; external stop timeout is 1.5 estimated beats, with a two-control-tick minimum (one second until a first external interval is known). Subdivision changes become active at the next bar head. (control/src/clock.rs:12,108,263,322)
- [fact] Host tests passed for jittered tempo convergence, exact 1,000-bar phase, subdivisions 3/4/5/7/9, bar-aligned subdivision changes, signed sample offsets, tap tempo, external priority/stop, and RESET resynchronization; full control suite passed (51 tests). (control/src/clock.rs:395,411,435,454,478,499; control/Cargo.toml:17)
- [todo] Wire the pure engine to sampled TRIGGER/RESET events and verify edge jitter, stop timeout, and RS/NX Reset/Next behavior on hardware; no pin mapping or existing input semantics were changed. The current controller combines RS/NX into `ResetNext`, so the adapter needs an explicit compatibility decision. (control/src/clock.rs:131,165,184; control/src/lib.rs:316-340; firmware/src/control_input/mod.rs:73-76)

## Phase 5 — pure sequencer
- [fact] `control/src/sequencer.rs` exports a fixed-capacity six-voice event processor. Two const-table presets apply seeded per-hit probabilities, while the `Seeded` source uses deterministic xorshift generation; template slots 1/2/5/6 are implemented and 3/4/7/8 remain stubs. Template processing reads but does not mutate the stored pattern. (control/src/sequencer.rs:16-28,57,75,91,257,308,550,576; control/src/lib.rs:10)
- [fact] Kotekan detects exactly one upper/lower role pair, routes the union of their source hits to alternating voices by step parity, and falls back to ordinary timing conversion if the kit lacks a compatible pair. Pair union and non-simultaneous output are host-tested. (control/src/sequencer.rs:154,402,465,716,752)
- [decision] The Metal sequence profile defines four scene masks; its short/medium/long boundary voices are indices 5/1/0 at 4/16/64-step periods. Boundary hits bypass Density and Scene. These assignments and periods are initial tunings, not fixed by the draft spec. (control/src/sequencer.rs:12,173,494,500,778)
- [fact] Density uses integer priority/ghost/offbeat thresholds; Pocket scales template offsets up to 80/1000 of a step and is exactly grid-aligned at zero. Irama maps 0/128/255 to 0.5x/1x/2x felt tempo and applies the same ratio to effective density without changing clock events or colotomic phase. (control/src/sequencer.rs:11,308,465,627,639,647,651)
- [decision] Only `ClockEvent.subdivision == 0` is sequenced; callers provide the current base-step length in samples. Other subdivisions produce no events, leaving the clock pulse and pattern grid unchanged. (control/src/sequencer.rs:181,308-322)
- [fact] Eight new host tests pass; the full control suite passes (59 tests). Rust 1.86.0 format check, all-target Clippy, and `thumbv7em-none-eabihf` firmware release build passed. No hardware I/O was changed or tested. (control/src/sequencer.rs:695,716,752,778,817,836,849,864; control/src/lib.rs:10)
- [todo] The pure clock/sequencer remain unconnected to `Controller` and firmware; integration and real-time I/O validation are deferred as requested. (control/src/lib.rs:9-10; firmware/src/main.rs)

## Phase 6 — integration audit
- [fact] `Save` serializes its fixed-size Rust struct with `mem::transmute`; [Superseded in batch 6: Save v2 explicit codec with header-covering CRC and v1 migration.] adding persistent fields changes `Save::SIZE` and the flash record layout. `VERSIONING.md` defines board/software SemVer releases but not save-schema migration. (control/src/save.rs:11,20,24; VERSIONING.md:1)
- [fact] The legacy `Dsp` remains the default audio path; the opt-in `groovebox` feature selects `KitEngine` in the DMA callback and forwards the `profiling` stress trigger. (firmware/Cargo.toml:12; firmware/src/main.rs:163,165,286,464)
- [fact] Groovebox controls map the ten pots to Tune/Pattern/Material/Sympathy+Body/Strike/Density/Scene/Decay/Pocket/Width; Pocket has a 0.02 deadband and one-pole smoothing. TRIGGER, RESET, GROUP, and ARP feed the sample-clock/sequencer adapter; group selection commits at a bar head. (control/src/groovebox.rs:117,201,275)
- [fact] Audio events use bounded queues and absolute sample timestamps; the engine applies velocity, Width, voice-1 QUANT pulses, BURST INPUT excitation, and voice activity telemetry. LED intensity is represented as 4-bit levels and PWM'd by the existing shift-register output. [Superseded: LEDs are binary; the 4-bit levels were computed and discarded at output (review F-4). See the Phase 6 binary-LED fact below.] (control/src/groovebox.rs:26; firmware/src/main.rs:85,141,148; firmware/src/control_output.rs:47; dsp/src/kit.rs:330,334)
- [decision] The `Save` struct and byte layout are unchanged. [Superseded in batch 6: Save format v2; spec §10.1 decision updated in batch 7.] Groovebox-only pattern/template/group/macro controls are transient; calibration saves retain the legacy parameter block and update existing calibration fields. (control/src/lib.rs:115,747; control/src/save.rs:11,20,24,46,75)
- [fact] QUANT's trigger flag is consumed by one control tick, producing a one-tick pulse; the focused host test verifies the flag clears. (control/src/lib.rs:734,875,885)
- [fact] Pinned Rust 1.86.0 format checks, targeted clippy, default and `groovebox profiling` firmware release builds passed. Host tests passed: control 62; DSP 62 with 7 ignored and 2 doc tests. A 10-second maximum six-voice render took 5.00/4.94/4.77 s (mean 4.90 s, 49.0% of audio duration); metrics were nonfinite=0, peak=0.007901, RMS=0.000022, DC=-0.000000, decay60=0.33 s, f0=239.711 Hz, clip=no. This is host-relative, not a hardware cycle count. (control/src/groovebox.rs:352; control/src/lib.rs:874; dsp/src/kit.rs:562; firmware/src/main.rs:273; docs/HW_CHECKLIST.md:5)
- [todo] DWT measurement is deferred because no probe is available; it no longer blocks Phase 7. Before Phase 9, use the cyclemon LED meter at worst-case load and stop for human review if it exceeds 60% of the audio-block budget or cannot be interpreted. (firmware/src/profiling.rs:18,28; docs/HW_CHECKLIST.md:6)
- [fact] `ControlOutputState.leds` is binary; the groovebox output writes it directly. Per-voice activity crosses audio/control tasks through an SPSC queue, and active display screens take priority except during groovebox status animations. (control/src/lib.rs:752,794; firmware/src/control_output.rs:38,44; firmware/src/main.rs:219,381,477)
- [fact] Host DSP benchmark at 96 kHz, 480,000 samples × 15 repeats (setup/WAV/metrics excluded, fixed RNG): percussion 1 voice 126.49 ns/sample, kit 1 active voice 100.42, kit 6 active voices 164.75, legacy Dsp strings=6 158.10; kit6/legacy ratio 1.042. Legacy strings=6 still processes 8 internal slots. (dsp/examples/bench.rs:41,124,158,164)
- [fact] Release uses opt-level `s` except `arplus-dsp` at 3, fat LTO, one codegen unit, panic abort, and no debug info. The groovebox path cfg-excludes legacy `Dsp`; the small attribute queue remains in both paths because RTIC task-local declarations do not accept conditional entries. (firmware/Cargo.toml:64,71; firmware/src/main.rs:21,61,197,439)
- [fact] `arplus-kit-profiler` is a separate firmware workspace member whose direct dependencies are DSP, Daisy/HAL, Cortex-M/runtime, and defmt; its workload uses `KitEngine<6>`, maximum macros, fixed randomness, one/six active voices, 1,000 64-sample blocks, and separate trigger timing. `cargo tree` confirms no control/UI/Save/legacy-Dsp dependency. (firmware/kit-profiler/Cargo.toml:1; firmware/kit-profiler/src/main.rs:16,76,86,101)
- [fact] A temporary 256-KiB-map diagnostic link of the integrated groovebox/profiling image loaded 155,460 bytes to flash (`.text` 139,188, `.rodata` 15,400, `.data` 208, vector table 664), exceeding 128 KiB by 24,388 bytes; it was not flashed. The ten largest symbols were Controller input snapshot 20.0 KiB, RTIC init 13.7, DMA ISR 11.1, two float-formatting routines 9.2/9.1, EXTI0 8.4, System init 8.0, libm rem_pio2f 4.0, KitEngine routing 3.6, and input sampling 3.3 KiB. (firmware/src/main.rs:1; dsp/src/kit.rs:322; firmware/memory.x:9)
- [todo] The profiler ELF and its `.text/.rodata/.data/.bss` sizes remain unmeasured: Rust 1.86 host build-script linking failed because the installed Windows GNU linker lacks `libgcc_eh` and `libgcc`. After fixing the host linker, set `$env:DEFMT_LOG='info'`, run `cargo +1.86.0 build --release -p arplus-kit-profiler`, then `size -A target\thumbv7em-none-eabihf\release\arplus-kit-profiler`; stop if loaded flash exceeds 128 KiB. No new image was flashed. (firmware/kit-profiler/src/main.rs:1; firmware/memory.x:9)
- [todo] Capture old-Dsp `audio callback cycles: avg/max/last` using the existing `profiling` image, then estimate Kit cycles/sample with host ratio 1.042. Kit reaches the 3,000 cycles/sample (60% of the 5,000-cycle budget) stop threshold if old Dsp exceeds about 2,879 cycles/sample. `firmware/kit-profiler` separately reports Kit DSP cycles per 64-sample block and trigger cycles. (firmware/src/profiling.rs:18,28; firmware/kit-profiler/src/main.rs:86,101)
- [fact] The final Rust 1.86.0 release build with `groovebox` and no profiling completed for `thumbv7em-none-eabihf`; ELF sections are `.text` 99,204, `.rodata` 18,720, `.data` 208, and vector table 664 bytes, totaling 118,796 bytes (116.01 KiB), 4,084 bytes below the 120 KiB gate. No hardware cycle count is available, so G1 remains unverified. (firmware/src/main.rs:1; firmware/memory.x:9)
- [todo] Human owner must complete the first-light and Phase 7 listening stress test; implementation remains blocked until a clean PASS is reported. DWT is not a Phase 7 gate; cyclemon is due before Phase 9, but no cyclemon implementation was found in firmware/control. (docs/HW_CHECKLIST.md:5-6; firmware/src/profiling.rs:18,28)

## Phase 6b — difference audit
- [fact] A: Legacy `Dsp` is cfg-exclusive; `KitEngine::next_sample` clamps both output channels to [-1, 1]. (firmware/src/main.rs:22; dsp/src/kit.rs:370)
- [fact] B: External TRIGGER pulses now use volatile PPQN {1,2,4,8,24} (default 4). [Superseded in batch 6: PPQN is persisted in GBST v2.] RESET long-press enters/exits settings; TONE selects PPQN versus RS/NX jack mode, RESET clicks change the selection, and the jack can reset or immediately advance/trigger the next sequencer step. No settings were added to Save. (control/src/clock.rs:7,116-127,162-212; control/src/groovebox.rs:151-157,314-418; control/src/lib.rs:755-757)
- [fact] C: RS/NX jack rising edge calls `reset`; button calls `on_tap`, which is ignored while external clock is active. [Superseded in batch 6.6: button short press is bar-head reset; no tap tempo.] (control/src/groovebox.rs:122-129; control/src/clock.rs:131,165,184)
- [todo] D: Pocket has a 0.02 deadband and one-pole smoothing at control-update rate; other knobs and the Pocket nonlinear curve are not smoothed at audio-sample rate. (control/src/groovebox.rs:201-243; firmware/src/control_input/pots.rs:58-96)
- [fact] E: GROUP queues a bar-head switch; SCALE now cycles scale groups independently; unavailable kit groups currently remain on the sole Metal kit; ARP selects Template. (control/src/groovebox.rs:150-153,265-275; control/src/lib.rs:867-875,902-904)
- [fact] F: LEDs are binary; voice activity uses bounded SPSC transfer, and active screens coexist with groovebox status output. (firmware/src/control_output.rs:38,44; firmware/src/main.rs:219-232,381-390,477-490; control/src/lib.rs:752-768)
- [fact] G: CV_ASSIGN indices map to Density/Scene/Decay/Pocket/Width; QUANT pulses for voice index 0 only; BURST input is injected into voice 1. (control/src/groovebox.rs:216-225,330; firmware/src/main.rs:142-144; control/src/lib.rs:774-782)
- [fact] H: Save remains unchanged;H: Save remains unchanged [Superseded in batch 6: Save v2 explicit codec]; CV_ASSIGN indices are validated before enum conversion and invalid values default to Tonic. `Save` is raw `mem::transmute` bytes; [Superseded in batch 6.] `WrappedSave` stores sequence version u32, token u16, raw Save bytes, and CRC-16/USB over only the raw Save bytes. There is no magic, length, or schema version; `from_bytes` accepts only the current fixed-size layout, so old/new sizes are not dual-readable. Load scans even sector indexes and chooses the numerically greatest sequence version; Save struct padding is implicit, not reserved. Control changes are cached every 1 ms and the latest pending Save is written on the 10-second pacing loop. (control/src/save.rs:11,20-25,31-45,60-72; firmware/src/flash_memory.rs:5-7,19-45; firmware/src/main.rs:386-389,498-539)
- [fact] I: After cfg-gating unused legacy DSP-attribute generation in groovebox, release ELF is `.text` 100,380, `.rodata` 17,272, `.data` 208, vector table 664 bytes; load total 118,524 bytes (115.75 KiB), 4,356 below 120 KiB and 7,932 above the 108 KiB target. This is 4,232 bytes smaller than the pre-cull 122,756-byte image. `cargo bloat --crates`: control 9.4 KiB (was 10.8), Unknown 23.4 KiB (was 24.5); `__adddf3`, `__aeabi_uldivmod`, and float-formatting routines remain but did not grow vs parent. Hardware DWT remains unmeasured. (control/src/lib.rs:80,130,661,694; firmware/memory.x:9)
- [decision] Phase 7 uses a temporary 126 KiB (129,024-byte) STOP limit; record `.text/.rodata/.data` for every code commit. The current baseline is `.text` 100,380, `.rodata` 17,272, `.data` 208 bytes. (firmware/memory.x:9; docs/AGENT_NOTES.md:93)
- [todo] QSPI/SRAM bootloader is not a linker-only change: the Daisy dependency example places firmware at QSPI `0x90040000`, aliases executable FLASH to SRAM, requires `set-vtor`, and reserves the first 736 KiB/184 QSPI sectors. This firmware links `.text` at internal flash `0x08000298`, while Save scans/writes the full 8 MiB (2,048 x 4 KiB) QSPI, so bootloader use risks image/save overlap without a compatible partition. Bootloader installation and the example README's SDRAM-vs-SRAM wording remain unverified; no implementation made. (firmware/memory.x:9-16,25-61; firmware/src/flash_memory.rs:5-7,24,33-40,65-67; firmware/.cargo/config.toml:2; daisy/examples/bootloader/README.md:5-13,64-93; daisy/examples/bootloader/memory.x:6-17)

## Phase 8 — Metal finish
- [fact] RS/NX jack mode is Reset by default or Gesture, selected in the RESET-long-press settings menu; the button remains tap tempo. [Superseded in batch 6.6: button short press is bar-head reset.] Gesture requests are applied only on a clock bar head, toggling Irama between 0.5x and 2x density; paired requests before a bar head cancel, and non-Metal groups are no-op stubs. (control/src/groovebox_settings.rs:8-27; control/src/groovebox.rs:19-49,196-267,367-418,504-531; control/src/sequencer.rs:654-664)
- [fact] Groovebox settings use a separate 8-byte `GBST`/version-1/CRC-16/USB record at QSPI sector 2047. [Superseded in batch 6: GBST v2 16-byte record, A/B slots at sectors 2047/2045, PPQN persisted.] The legacy `Save` record is unchanged and uses even sectors only; invalid records warn and use Reset defaults. Settings and legacy saves have separate cache slots and share the existing 10-second deferred write cycle. (control/src/groovebox_settings.rs:30-60; firmware/src/flash_memory.rs:5-9,66-88; firmware/src/main.rs:177-196,562-621)
- [decision] Ombak comparison is compiled with `OMBAK_FROM_MATERIAL = false` (independent value); `MacroValues.ombak` defaults to 0.5. Toggle the const to compare material-linked Ombak on hardware before choosing a final behavior. (dsp/src/kit.rs:16-17,149-215)
- [fact] Kotekan pair offset, wobble maximum, Colotomic periods, and velocities are grouped in `TEMPLATE_PARAMETERS`; host tests passed: control 75, DSP 67 passed/7 ignored, 2 doc tests passed. (control/src/sequencer.rs:12-22; control/src/groovebox.rs:687-740; control/src/groovebox_settings.rs:67-89; dsp/src/kit.rs:510-536)
- [fact] Rust 1.86 release groovebox ELF: `.text` 99,740, `.rodata` 16,940, `.data` 208, vector table 664 bytes; load total 117,552 bytes (114.80 KiB), 11,472 bytes below the temporary 126 KiB limit [Corrected in batch 7: .rodata was overstated by 400 bytes; 117,552 is the batch-1 re-measurement]. Host DSP bench: 1 voice 101.35 ns/sample, 6 voices 168.82 ns/sample, legacy 6-string 161.36 ns/sample; kit6/legacy ratio 1.046. No hardware cycle count was collected. (firmware/src/main.rs:1; firmware/memory.x:9; dsp/examples/bench.rs:41,124,158,164)
- [todo] Human audition is still needed for Ombak mode, voice/template tuning, gesture alignment/density feel, G2, and power-cycle persistence. Phase 7's five-minute stress test is also pending; use cyclemon before Phase 9. (docs/HW_CHECKLIST.md:1-2,11-15)

## Batch 1 — CI, size gate, proptest pin (review C-3, F-9; 2026-12-18)
- [fact] Baseline before the fix: control tests passed (66; 75 with `groovebox`, but `make test` ran default features only, so the 9 groovebox tests had never run in CI). DSP tests did not build on the pinned toolchain: `proptest 1.12.0 requires rustc 1.88` (pin is 1.86.0); proptest is a dev-dependency of `dsp/Cargo.toml`, not control. Firmware `make clippy` was also broken before any change: `--all --tests` tried to build a test harness for the kit-profiler bin on thumb and failed with E0463, so CI was red at the clippy step even before proptest. Groovebox load size measured 117,552 bytes (.vector_table 664 + .text 99,740 + .rodata 16,940 + .data 208), headroom 5,328 under the 122,880 gate; legacy 86,480 bytes. fmt clean everywhere; clippy `-D warnings` clean with default features, 28 warnings in control with `groovebox`.
- [fact] proptest pinned to `=1.11.0` in `dsp/Cargo.toml` (newest release supporting Rust 1.86; its MSRV is 1.85, 1.12.0 raised it to 1.88; exact pin because `dsp/Cargo.lock` is gitignored/untracked, so dsp dependencies re-resolve on every CI run). All four crates declare `rust-version = "1.86"`. Result: DSP tests 67 passed/7 ignored + 2 doc, slow tests (ignored 7 + stability 2) all pass.
- [fact] Makefiles: clippy runs with `-D warnings` (firmware split into `-p arplus-firmware --tests` and `-p arplus-kit-profiler` to avoid the E0463 harness problem; one unused import removed from kit-profiler). New targets: `control test-groovebox`, `firmware build` / `build-groovebox` / `check-groovebox-size` (sums the four load sections via `size -A` + awk, fails over 122,880, always prints the measured size), with root-Makefile delegates.
- [fact] CI (`.github/workflows/ci.yml`) now also runs groovebox clippy (advisory, no `-D warnings`, because of the 28 pre-existing control warnings), groovebox control tests, flip-link install, legacy release build, and the groovebox build + size gate. Archived `actions-rs/toolchain@v1` / `actions/checkout@v2` replaced with `dtolnay/rust-toolchain@1.86.0` (thumbv7em target + rustfmt/clippy) and `actions/checkout@v4`. The full CI-equivalent sequence was run locally and passed; the GitHub Actions run itself was not confirmed at the time. Load size unchanged by this batch (117,552 bytes); the only code change is the removed unused import in kit-profiler.
- [todo] `dsp/Cargo.lock` remains untracked (gitignored) while control/firmware locks are tracked. The exact proptest pin covers the known case, but other dsp dev-dependencies (rand, test-case, ...) could raise MSRV later and break CI the same way. Tracking the lock is an owner policy decision, not yet taken.

## Batch 2 — timing foundation (review C-1, C-2; 2026-12-18)
- [fact] Control timing now derives from the audio sample counter, the single time source. The DMA task publishes `GrooveboxAudio::sample_cursor` after each block (`firmware/src/main.rs` `AUDIO_SAMPLE_CURSOR`); the control task passes it to `Controller::apply_input_snapshot(snapshot, audio_sample)`, which forwards it to `GrooveboxController::update`. The synthetic 1 kHz `advance_sample_clock` is removed, so control/audio drift cannot accumulate. Bar-head phase resync in `ClockEngine` is unchanged. If the kit engine fails to initialise, the cursor never advances and the groovebox clock stays stopped (previously it ran silently with no audio).
- [fact] Negative Pocket offsets are now real via lookahead scheduling. The audible grid is delayed by exactly the maximum Pocket offset magnitude at the current tempo: `sequencer::max_pocket_offset_samples(step_length) = floor(step_length * 2 / 25)` (wobble ±80 milli-steps = 8% of a step at full Pocket; the Kotekan pair offset of 24 milli-steps is smaller). At 120 BPM that is 955 samples ≈ 10.0 ms at the 95,586 Hz sample rate (480 samples = 10 ms at 48 kHz); it scales with step length (20 ms at 60 BPM, 5 ms at 240 BPM). Clock events are polled ahead by the grid delay plus a 160-sample emission margin (one control tick + one audio block) via the new `ClockEngine::poll_ahead(now, horizon)`; the margin only emits earlier and adds no latency. A trigger sounds at `grid + pocket_offset + grid_delay`, so zero/positive offsets keep their exact relative timing shifted by the fixed grid delay.
- [decision] The grid delay is tempo-dependent (minimum necessary at the current tempo) rather than fixed at the slowest-tempo value. While the tempo estimate is slewing, the delay slews with it; at steady tempo it is constant. If the Pocket range is ever raised toward the spec §6.2 initial案 of ~50% of a step (undecided item 6), the grid delay grows proportionally (62.5 ms at 120 BPM) — that trade-off should be decided together with the range.
- [fact] `ClockEngine` now separates observed timestamps (input edges and poll `now`, must be monotonic) from phase advancement (may run into the lookahead horizon). Input edges re-anchor phase at the current sample; events already emitted into the lookahead window are not recalled, so a reset/tap can leave already-queued triggers (up to one grid delay ahead) to sound. Bar-head side effects (group commit, gesture/Irama, sequence position) happen at emission, i.e. up to one grid delay before the audible bar head; the QUANT pulse is instead aligned to the audible voice-0 trigger sample.
- [fact] Tests: control 69 passed (82 with `groovebox`), DSP 67 passed/7 ignored. New tests prove negative offsets sound a full grid delay early and are never emitted in the past, zero offsets stay exactly on the delayed grid, and 60,000 jittered control ticks averaging 96 samples keep every trigger exactly on grid (a synthetic clock would have drifted ~26,000 samples). Groovebox clippy warnings unchanged at 28. Groovebox ELF load size 118,240 bytes (was 117,552), headroom 4,640 below the 122,880 gate. No hardware was flashed; the fixed grid delay and QUANT alignment need a listening check on device.

## Batch 3 — external clock robustness (review K-1, K-2, K-3; 2026-12-18)
- [fact] External edges are now classified against the predicted pulse interval (`ClockEngine::classify_external_interval`). An edge sooner than half the predicted interval, or within two control ticks (2 ms) of the previous accepted edge, is a double edge / bounce and is ignored entirely: position, tempo estimate, and the last-accepted timestamp are untouched, so the next real edge is still measured against the previous real one. A gap of 1.5–2.5 predicted intervals is one missing pulse: position advances by two pulses, the tempo EMA observes half the gap, the beat start is backdated by the remainder pulses, and events whose grid time is already past are skipped instead of flammed late. Interpolation already emits the missing step at its grid time before the gap is known, so a single dropped pulse is inaudible except at a beat boundary, where that beat's first step is skipped and the bar position is preserved. A gradual ritardando stays at one pulse per edge (each gap only slightly longer than the last) and is tracked by the EMA; only an instantaneous >50% interval jump is read as a missing pulse. A genuine tempo jump faster than 2x is initially read as double edges. [Corrected in batch 6.5: it did not recover within a couple of edges — it stuck near half speed for ~42 pulses, and instant halving was misread as repeated missing pulses forever. Both are fixed in batch 6.5.]
- [decision] Spec §3.3 states no stop timeout, so by convention: external stop is declared after 2.5 pulse intervals without an edge (was 1.5), with a two-tick floor. One missing pulse (2-interval gap) plus ritardando margin no longer falsely stops and loses the Colotomic position; a real stop is still declared promptly, and the next edge restarts at the bar head (clock presence is run/stop, spec §3.3). There is no absolute cap: at 30 BPM / 1 PPQN stop declaration takes 5 s, but no wrong notes sound meanwhile (steps stall at the beat end). The first-pulse wait before any interval is measured grew from 1 s to 3 s so slow 1 PPQN clocks (down to just above 20 BPM) can start at all; the trade-off is that a single stray pulse blocks tap tempo for up to 3 s. Expiry is judged on observed time, not the batch-2 lookahead horizon, so the grid delay cannot declare a stop early.
- [fact] Tap tempo now measures the RESET press edge, not the release (`GrooveboxController::update_settings_input` taps on `clicked()`), so hold duration no longer jitters the measurement. Taps under 100 ms apart are button bounce and do not disturb the series. Expiry: a tap more than max(2 s, 1.5 current periods) after the previous one starts a new series — it is only recorded, leaving a running internal clock's tempo and phase untouched, and the next tap sets the tempo and restarts the bar. Within a series each tap still restarts the bar (existing behavior; spec §3.3 is silent). The stale-series rule also makes the press that begins a settings long-press harmless while playing, unless another tap follows within the expiry window after leaving settings.
- [decision] Spec §3.3 has no Run/Stop control and no internal-stop gesture, so by convention: holding RESET for 2 s (past the 1 s settings toggle) stops the internal clock (`ClockEngine::stop_internal`), retaining the tempo estimate so the next tap series restarts near the previous tempo. External clock is unaffected. Owner-review point: entering or leaving settings with a slow release past 2 s will also stop a playing internal clock; raise `STOP_HOLD_TICKS` if that bites on hardware.
- [fact] Tests: control 78 passed (92 with `groovebox`), DSP 67 passed/7 ignored. New tests cover double-edge rejection (including the two-tick floor), missing-pulse position/tempo preservation mid-beat and across a beat boundary, ritardando tracking, slow first interval, 1.5-interval gap not stopping vs 2.5-interval stop, tap expiry/new series, tap bounce, slow-tempo expiry scaling, stop/restart, press-edge measurement with unequal hold durations, and the 2 s stop hold. Groovebox clippy warnings unchanged at 28; default clippy `-D warnings` clean; fmt clean. Keeping the guard arithmetic in u64 (whole-sample predictions) dropped the u128 division helpers: groovebox ELF load size 117,728 bytes (batch 2: 118,240), headroom 5,152 below the 122,880 gate. No hardware was flashed; bounce/missing-pulse behavior and the stop hold need a device check with a real clock source.

## Batch 4 — sound fixes (review D-2, D-1, D-3, D-4, D-5; 2026-12-18)
- [fact] Gain normalization (D-2): modal modes are impulse-normalized (`input_gain = MODAL_PEAK * sin(theta)`, MODAL_PEAK 0.4), body and sympathy-bus modes are peak-normalized (steady-state resonance gain constant: body 3.0, bus 1.0). Measured component RMS over 0.5 s at 48 kHz, personality parameters, before → after: modal vs KS string was -30 dB (kotekan), -19 dB (colotomic), -39 dB (shimmer); now -0.2 dB, +5.9 dB, -5.0 dB. Body vs KS was -39/-8/-48 dB; now -17/+2.9/-25 dB at personality body amount, and body amount 1.0 is above -20 dB vs KS on every voice (previously inaudible except colotomic). Kit output gained a 12 Hz DC blocker (measured DC mean over a hit: up to 1e-4 before, <1e-6 after) and MIX_GAIN rose 0.5/6 → 0.9: solo voice peak at velocity 255 is now -24..-33 dBFS (was -46..-53), full kit retriggered every 0.25 s peaks -14..-16 dBFS, worst case (max macros, width 1, all voices every 50 ms, any Tune) peaks -12.5 dBFS. The output clamp is a safety net only.
- [fact] Sympathy audibility needed more than bus normalization: injection into the excitation queue is continuous drive into the modal bank, whose steady-state gain grows with Q, so unscaled injection either does nothing or oscillates (measured: compensation 800 sustained oscillation at RMS 0.64 under max macros; 480 stable in the same tests). Injection is now Q-compensated per voice (`320 * (1-r)`), bounding loop gain roughly decay-independently: loudest sympathetic ring peaks ~22 dB under the struck voice, others -30..-37 dB, with ~2.5x margin to the observed instability. [Corrected in batch 6.5: margin was measured only at long decay; at Decay 0 / maximum Sympathy the loop self-oscillated to clipping. Constant is now 160, ring ~28 dB under the struck voice, stable across the decay range.] Unstruck voices are configured idle at engine init/macro change (gate left open) so they ring from the first hit; previously sympathy was exactly zero until every voice had been triggered once. Bus output and injection are clamped as safety nets.
- [fact] Gate-off hand mute (D-1, spec 4.3.3): output fades over 3 ms with sin^2 gain (zero slope at both ends) while string feedback (10 ms time constant), modal/body modes, and dispersion allpasses are damped (-60 dB in 40 ms), then state is zeroed exactly including the delay line. Tail peak 10 ms after gate-off measured <1e-5 (exactly 0.0 after ~100 ms); re-trigger after a completed mute renders bit-identically to a fresh voice (host test). Re-trigger during the fade ramps gain back up; re-trigger from rest snaps gain open (state silent, no click, attack intact).
- [fact] Velocity (D-3): velocity is now an amplitude scale with a 1.5-power curve, separate from strike timbre; velocity 0 does not strike (exactly silent, previous ring untouched). Measured on kotekan upper: velocity 0/32/104/240/255 peaks 0 / -51 / -36 / -25 / -24 dBFS (before: velocity 0 peaked only ~8 dB under 255). Ghost (~104) sits ~11 dB under accent (~240). [Corrected in batch 6.5: the sequencer never emitted ghost velocity 104 — ghost steps carried normal velocity, 0 dB apart. Ghost steps now emit half velocity.] Same-seed renders at different velocities are exact scalar multiples (host test).
- [fact] Continuous macros (D-4): Decay and Sympathy/Body now act on ringing voices. Body amount and string feedback are smoothed per sample (5 ms); Decay additionally moves modal/body pole radii (state preserved), because feedback alone was measured inaudible in the tail (modal-dominated: tail RMS ratio long/short decay 1.02 before, >1.5 after). Sympathy sends were already continuous. Tune/Material/Strike remain trigger-time by design. Note firmware applies scheduled macros at enqueue time, so continuous macros take effect up to one lookahead window before the hit they were scheduled with (review F-6).
- [fact] Tune floor (D-5): pitch clamp dropped 55 Hz → 30 Hz while the size mapping still anchors at 55 Hz, so kit pitches did not move and the colotomic voice (~69 Hz) reaches the full -12 semitones (34.5 Hz) instead of saturating near -4. At 192 kHz the 4096-sample delay line floors pitch near 47 Hz. Ombak range rose from ±2 to ±20 cents per voice (pair 40 cents ≈ 5 Hz beat at the pair's 232 Hz; default macro 0.25 → 10-cent pair ≈ 1.3 Hz beat). Spec 6.6.2 leaves the final ombak range to listening; the old maximum was a 0.5 Hz beat.
- [fact] Firmware previously passed a fixed 0.1 s gate for every sequencer hit, hand-muting Decay tails and sympathy ring 100 ms after each hit; resolved in batch 4.5 below (gate derives from step length and voice role). Still to listen for on hardware: modal/body balance, ombak beat rate, and whether solo level (-24..-33 dBFS) suits the output chain.
- [fact] Tests: control 78 (92 groovebox), DSP 76 passed/7 ignored + 2 doc (was 67; new tests cover component balance, normalization across frequency, kit levels/DC/worst-case headroom, sympathy ring and loop decay, gate fade slope/rest/resurrection, velocity silence/curve, continuous macros, Tune floor). The pitch test now uses a Goertzel scan because the autocorrelation f0 estimator locks onto a period multiple once inharmonic modal partials are audible. Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean. Groovebox ELF load size 119,928 bytes (batch 3: 117,728; +2,200 for gate mute, continuous macros, idle configuration, DC blocker), headroom 2,952 below the 122,880 gate. No hardware was flashed.

## Batch 4.5 — gate length from step length and role (2026-12-18)
- [fact] Gate policy lives in control (`gate_seconds` in control/src/groovebox.rs), where step length and kit role are known; `ScheduledTrigger` carries `gate_seconds` captured at emission, and firmware forwards it instead of the old fixed 0.1 s. Spec 4.3.3 defines gate = hand mute but no per-role lengths, so the step counts are conventional musical defaults: Colotomic 8 steps (half a bar), Foundation/Key 4 (a beat), Kotekan pair 2 (each voice's interlock period, so the hand lands only after the phrase ends), Shimmer 1. Clamped to 30 ms..4 s. Gate ms by role at 60/120/240 BPM (step 250/125/62.5 ms): Colotomic 2000/1000/500, Foundation and Key 1000/500/250, Kotekan 500/250/125, Shimmer 250/125/62.5. At 30 BPM colotomic reaches the 4 s ceiling and shimmer rings 500 ms; at 300 BPM shimmer is 50 ms and colotomic 400 ms. Re-triggers add energy without resetting resonance (spec 4.3.1) and extend the gate, so the gate mainly shapes phrase endings and sparse voices; batch 4's 3 ms fade + 40 ms internal dump still makes gate-off click-free. A tempo change does not retime already-emitted triggers — new hits use the new step length (host test). Role lookup goes through `Sequencer::voice_role`, so future kits get their own roles automatically; unknown voices fall back to Key.
- [fact] Tests: control 78 (97 groovebox, was 92; new tests cover tempo scaling, role ordering, bounds at 30/300 BPM and degenerate step lengths, tempo-change isolation, and controller-emitted gates per role at 120 BPM), DSP 76 passed/7 ignored + 2 doc. Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean, legacy firmware builds. Groovebox ELF load size 120,248 bytes (batch 4: 119,928; +320), headroom 2,632 below the 122,880 gate. No hardware was flashed; listen for phrase-ending tails ringing to natural decay (especially colotomic at slow tempos) and whether shimmer's one-step gate feels too dry at fast tempos.

## Batch 5 — flash strategy (2026-12-18)
- [fact] Measured groovebox load size before: 120,248 bytes (.vector_table 664 + .text 102,340 + .rodata 17,036 + .data 208), headroom 2,632 under the 122,880 gate. Symbol breakdown showed `core` at 24,580 bytes, of which `core::num::flt2dec` 11,012 + `core::fmt::float` 7,540 + bignum 896 ≈ 19.4 KiB of float formatting. Root cause: `f32::clamp`'s panic path formats its bounds with `Debug`, pulling the entire float formatter into the image from any reachable call site (55 `.clamp(` sites, 49 on f32). Kit data was never the problem: `KitDefinition` is 232 bytes on host (224 on thumb), `SequencerKit` ≈ 240 bytes, so four more kits as const tables cost ≈ 1 KiB total.
- [fact] Fix implemented: `ClampF32::clamp_f32` in dsp/src/math.rs, re-exported as `arplus_dsp::ClampF32`, replacing all 49 f32 `.clamp(` sites in dsp/control/firmware (integer clamps untouched). It is exactly `f32::clamp`'s arithmetic for valid bounds, including NaN propagation, minus the bounds check (all call sites use constant valid bounds; documented on the trait). A unit test pins equivalence with `f32::clamp` including NaN/infinity/-0.0. Result: groovebox load size 97,616 bytes (.text 82,716 + .rodata 14,028 + 664 + 208), headroom 25,264 under the gate; `core` text dropped 24,580 → 4,246 and no flt2dec symbols remain in either build. Legacy load size 86,696 bytes. No profile, linker, or flashing-workflow change; panic-probe kept (removing it measured only −800 bytes and would lose panic message text).
- [fact] Options measured in a scratch copy on top of the clamp fix, not adopted: opt-level "z" for the whole firmware would save a further ≈7.3 KiB (88,696 total) but risks audio-callback performance everywhere; dsp opt-level "s" instead of 3 saves only ≈0.5 KiB for hot-path risk. Both remain available levers if headroom ever gets tight again. Const-table compaction/procedural generation is unnecessary at ≈240 bytes per kit.
- [fact] QSPI decision: deferred, not needed for Phases 9–12. With 25,264 bytes headroom and ≈0.25 KiB data per kit, four kits plus per-kit gesture/scale code (MetalGesture-scale, low single-digit KiB each) project to roughly 105–115 KiB, inside internal flash. QSPI XIP would change the flashing workflow (probe-rs/DFU write internal flash at 0x08000000 only; QSPI contents would need the Daisy bootloader or a separate programming step, and settings saves already use QSPI via daisy::flash — see review F-1/F-2 on XIP/write interaction), so it stays an owner decision if a future phase (e.g. sample tables) outgrows internal flash. The 120 KiB size gate is unchanged and still gates internal-flash load size.
- [fact] Tests: control 78 (97 groovebox), DSP 77 passed/7 ignored + 2 doc (was 76; new clamp equivalence test). Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean, legacy + groovebox builds pass, size gate passes at 97,616/122,880. No hardware was flashed; behavior is unchanged by construction, so no new listening check beyond batches 2–4.5.

## Batch 6 — Save format migration (review C-4; 2026-12-18)
- [fact] Legacy `Save` no longer serializes by `mem::transmute`. New v2 record (388 bytes, `control/src/save.rs` module docs): magic `KSAV`, format version 2, sequence u32, payload (20 selected values as u32 LE in a pinned order, 280 scale-offset i8s, tone-CV and quantized-output calibrations as f32 pairs), CRC-16/USB over everything except the CRC itself — header included, so a corrupted sequence can no longer win the newest-record scan. Decoding range-validates every field (selected ≤ 255, offsets -4..=4, calibration offset finite |x| ≤ 1, scaling finite 0.25..=4); any failure rejects the record and load falls back to the next-newest valid record or defaults. No padding bytes are read or written. Sub-config fields became `pub(crate)` so the codec lives in one place; public API unchanged.
- [fact] Migration: v1 records (raw thumbv7em `repr(Rust)` image, 376 bytes, sequence u32 @376, token u16=1 @380, CRC over the image @382; 384 total) are still decoded read-only. Field offsets were measured from the actual type layout with a replica-type probe compiled for thumbv7em (e.g. scale_offsets @16, scale block @296, calibrations @360/@368) and are pinned as constants. A v1 record is accepted only with matching token+CRC and all fields in range, which also rejects images written by a firmware whose layout had drifted. New saves always write v2 into the existing even-sector rotation, so settings migrate on the first save after updating; the sequence counter continues across formats. Caveat: if the hardware's v1 record was written by a much older rustc with a different `repr(Rust)` layout, validation will reject it and settings reset to defaults (calibration included) rather than load garbage.
- [fact] Groovebox settings record is now GBST v2 (16 bytes): magic, version 2, RS/NX jack mode, PPQN, sequence u32, CRC-16/USB over the first 14 bytes. PPQN {1,2,4,8,24} is persisted (previously volatile, reset to 4 every power cycle): cycling it in the settings menu marks settings dirty, and `GrooveboxController::with_settings` applies the stored division at startup. Legacy v1 8-byte records decode with PPQN 4 and sequence 0, trailing erased bytes ignored. Spec §151/§12: calibration and CV mapping already persist via `Save`; group/template/macro state remains transient by the earlier decision, so PPQN was the only missing persisted setting.
- [fact] Settings storage is now dual-slot A/B: slot 0 = QSPI sector 2047 (where the v1 record already lives), slot 1 = sector 2045. Both are odd sectors, which the legacy Save rotation (even sectors only) never writes, so no flashing-workflow or layout change was needed. `daisy::flash::Flash::write` erases the whole 4 KiB sector first, so separate sectors are what make the scheme atomic: each save writes the other slot with sequence+1, and a power loss mid-write leaves the previous settings valid in the untouched slot. Load picks the newest valid slot (`groovebox_settings::newest`, wrapping sequence comparison), falling back to the older slot when the newest is corrupt and to defaults when both are. Wear is halved versus the single sector; settings change rarely (menu edits only, on the existing 10 s deferred write cycle), so no further wear leveling was added.
- [fact] Tests: control 87 (107 groovebox; was 78/97), DSP 77 passed/7 ignored + 2 doc. New tests cover v2 round-trip of every field, bit flips in payload and each header byte, erased/zeroed/truncated images, out-of-range fields with valid CRC, byte-exact legacy v1 fixture migration (default and populated), corrupt legacy rejection (CRC, token, impossible offset with recomputed CRC), GBST v1 migration, PPQN round-trip for all options, A/B newest selection, corrupt-newest fallback, PPQN restore at startup and dirty-marking on cycle. Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 100,104 bytes (batch 5: 97,616; +2,488 for the explicit codec, migration decoder, and A/B logic), headroom 22,776 below the 122,880 gate. No hardware was flashed; owner-visible change after updating: first boot reads existing settings as before (PPQN starts at 4), and from then on the chosen PPQN survives power cycles.

## Batch 6.5 — adversarial re-audit fixes (2026-12-18)
- [fact] An independent re-audit of batches 1-6 against the review and spec found eight bugs; all fixed here with regression tests. Batches 1/2/5 verified correct as-is (clamp_f32 equivalence bit-exact, Save v1 offsets re-derived, level claims re-measured).
- [fact] External excitation clipping: `inject_external` had no Q compensation, so sustained resonant input clipped immediately (69 Hz sine amplitude 0.1 at default macros, 95,586 Hz). Plain (1-r) compensation would make bursts inaudible on high-Q voices, so injected energy is budget-limited: leaky integrator of |excitation| with the resonator buildup time constant (decay_seconds/LN_1000), budget = 120*(1-r) so the bounded steady level is decay-independent. A cubic soft limiter on voice output (threshold 0.7, saturates at 0.467; solo hits peak ~0.1 and are untouched) is the final safety net and also bounds the sympathy loop. Measured: worst sustained peak 0.567 over sr {48k, 95,586} x decay {0, 0.5, 1} x sympathy {0.5, 1} x freq {68.7, 110, 190} x amplitude {0.1, 1.0}; 5 ms noise burst (amplitude 0.8) rings at peak 0.0155.
- [fact] Sustained tempo-ratio changes: instant halving was classified as a missing pulse on every gap (sequencer ran at old tempo forever, position +2 pulses/gap); >2x speedup stuck near half speed ~42 pulses. Two consecutive consistent spacings (within 20%) with ratio outside 0.75..=1.5 of predicted now re-anchor tempo immediately, pulse count kept exact via uncredited-edge/suspect-overcredit accounting. Halving, doubling, 2.1x, and 120->360 BPM all converge within two pulses, at most one step skipped, never duplicated. Single missing/double pulses still absorbed (batch 3 tests unchanged). Slowdown beyond 2.5 intervals still declares stop and restarts at bar head on the next edge.
- [fact] Tap/long-press disambiguation: tap commit deferred to release (press edge recorded, discarded if the press becomes a settings/stop long-press). `ClockEngine::on_tap_at(press, now)` measures press-to-press and anchors the bar at the press edge; steps between press and commit are skipped via an event floor, not burst-emitted. Trade-off: the tapped downbeat itself is skipped (its audible time, press + grid delay, is already past at release); grid phase remains exact and the next step sounds on grid. Stop hold now only stops the clock for presses that began outside settings; holding inside settings exits settings and nothing more.
- [fact] Sympathy idle return: muted voices never returned to idle, so spec 4.3.4 held only until each voice's first strike (steady-state other-voice activity ~5e-6). Hand-mute completion (exact rest) now reopens the gate, making the voice sympathy-receptive at the bounded sympathy level; state is exactly zero so reopening cannot click. Design choice: hand mute shapes the phrase ending, then the hand lifts — sympathy reception resumes ~60 ms after gate-off.
- [fact] Ghost velocity: ghost steps emitted normal velocity (0 dB apart). Ghost now emits half velocity (~-9 dB under normal, ~-12 dB under accent through the 1.5-power curve); accent on the same step wins. Preset voices 4/5 are all-ghost, so they now sit at velocity 64/56.
- [fact] Decay-tracked compensation: sympathy/external Q compensation was frozen at trigger-time Decay; raising Decay mid-ring raised modal Q uncompensated (loop gain up to ~7x). `update_decay_compensation` now runs from both `configure` and `set_decay`. Related find: at Decay 0 / maximum Sympathy the loop self-oscillated to clipping even without external input (pre-existing, batch 4 margin measured only at long decay); sympathy constant 320 -> 160, ring ~28 dB under struck voice, stable across decay {0, 0.25, 0.5, 1} at maximum sympathy (host test).
- [fact] Save validation hole: `offset.abs() > MAX_OFFSET` accepted offset byte 0x80 in release builds (i8::abs(-128) wraps). Now a range-contains check; regression cases for v2 and legacy v1 records with valid CRC, verified in release mode.
- [fact] Idle reconfigure cost: `configure_idle` ran full mode configuration (~32 transcendentals/voice) on every 1 kHz macro update while any voice was untriggered, inside the audio interrupt. It now caches parameters (decay/body excluded; they act continuously via set_decay/set_body_amount) and skips when unchanged; trigger invalidates the cache so a voice returning from mute reconfigures once with zero-jitter tuning. Macro changes still apply to idle voices before first strike (host test counts configurations).
- [fact] Gate extension wording made true: retrigger now extends with max(remaining, new) instead of replacing gate_remaining, so a shorter new gate after a tempo increase does not cut an earlier hit's ring.
- [fact] Tests: control 93 (115 groovebox; was 87/107), DSP 84 passed/7 ignored + 2 doc (was 77). Clippy default -D warnings clean, groovebox warnings unchanged at 28, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 100,144 bytes (batch 6: 100,104; +40), headroom 22,736 below the 122,880 gate. No hardware was flashed. Hardware checks: external input with sustained tone/drone (should ring bounded, not clip or squash), burst input still speaks; clock divider switch / instant tempo halving-doubling from a real sequencer; entering settings while tap tempo is running (tempo/bar must not jump); sympathy audibility at the reduced constant (~28 dB under struck) in steady playing; ghost level balance.

## Batch 6.6 — click required: tap tempo and internal clock removed (2026-12-18)
- [fact] Owner decision 2026-12-18: remove tap tempo; a click signal (external clock on TRIGGER) is always required to run, for code simplicity. Spec 3.1/3.3/10.1 and quick-manual updated with the decision and date. Removed: `ClockEngine::on_tap`/`on_tap_at`/`stop_internal`, the `ClockSource` enum (replaced by a `click_present` bool), tap expiry/bounce constants, the deferred-tap-commit event floor, the internal free-running beat advance in `poll_ahead` (beat boundaries now come only from click pulses; without the next pulse the sequencer stalls at the beat end), the RESET 2 s stop-hold, the pending-tap state in the groovebox controller, and the always-zero `step_offset`/`map_clock_step` dead path. Kept on the external path: PPQN {1,2,4,8,24} with persistence, double-edge rejection, missing-pulse correction, sustained ratio-change re-anchoring, 2.5-interval stop timeout, 3 s first-interval acquisition, interpolation, lookahead scheduling, QUANT. Legacy (non-groovebox) firmware never used `ClockEngine` tap/internal paths (its button-tap handling in control/src/lib.rs is unrelated parameter UI), so removal is groovebox-scoped by construction; legacy build verified.
- [fact] RESET button is now spec 3.3 bar-head reset: short press (committed on release) resets, and while the click runs the next pulse becomes the bar head, landing exactly on the external grid (same semantics as the RS/NX jack in Reset mode, now shared via `reset_bar_position`). The 1 s settings long-press is unchanged and never resets, because reset only commits for presses that stayed short. Settings mode works with no click running, so PPQN can be configured before the click starts; PPQN persistence (batch 6) unchanged. First-pulse behavior: first pulse anchors the bar head and emits step 0 immediately, second pulse establishes tempo (interpolation steps of the first beat drain then); a click starting mid-bar therefore defines its first pulse as the bar head — use RESET or the RS/NX jack to re-align.
- [fact] Size accounting, honestly: Rust sources net -154 lines (440 insertions, 594 deletions across clock.rs/groovebox.rs/sequencer.rs, tests included; test helpers for click-driving replaced tap helpers). Groovebox ELF load size 100,304 bytes (batch 6.5: 100,144; +160 in .text despite the removal — inlining/layout shift, the tap code was small and the reset path is now reachable from the button as well as the jack), headroom 22,576 below the 122,880 gate. The win is state-machine simplicity (one run state instead of three sources), not bytes.
- [fact] Tests: control 89 (111 groovebox; was 93/115 — five tap tests removed, `no_click_no_steps` and `no_click_no_triggers_and_button_presses_do_not_start` added, clock/groovebox/sequencer tests re-driven by click pulses), DSP 84 passed/7 ignored + 2 doc. New/changed coverage: no click = no steps however long polled and reset alone does not start; click start/stop per timeout with no free-run afterwards; RESET short press re-anchors at next pulse (pending group applies there); settings long-press neither resets nor disturbs tempo; long hold inside settings does not stop the click; settings reachable with no click. All batch 3/6.5 external-clock guard tests pass unchanged. Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean, legacy + groovebox builds pass, size gate passes. No hardware was flashed; check on hardware: first-pulse bar-head feel when the click starts mid-bar, RESET short-press re-alignment while running, and that settings/PPQN can be set before the click starts.

## Batch 7 — documentation sync (review F-10; 2026-12-18)
- [fact] README rewritten as Kotekan's (was upstream arplus text with a stray "Kaseta" product name): click-required design, honest current state (Metal slice only; GROUP linkage and Phase 7 unimplemented), groovebox commands, warning that plain `make flash` writes the legacy firmware. NOTICE added (arplus / Petr Horáček attribution, GPL-3.0-or-later software, CC BY-SA 4.0 hardware/manual, clone/brand guidance). SPDX-License-Identifier: GPL-3.0-or-later headers added to the 76 Rust files that lacked them (13 already had them); comment-only, check-format passes.
- [fact] Groovebox flash path added: `flash-groovebox` / `flash-dfu-groovebox` / `bloat-groovebox` in firmware/Makefile (legacy commands + `groovebox` feature; DFU image named `target/arplus-groovebox.bin`), root delegates plus `build-groovebox`. Legacy targets unchanged. DEVELOPMENT.md documents the two-firmware split, groovebox commands, and the 120 KiB gate. Flash targets are correct by construction from the legacy ones and dry-run verified (`make -n`); not yet verified on hardware.
- [fact] AGENT_NOTES: missing Batch 1 record written from its commits; stale Phase 0-8 facts marked superseded with pointers (Save transmute, volatile PPQN, proptest MSRV, missing .git/NOTICE, LED PWM, tap tempo, GBST v1); Phase 8 ELF figure corrected 117,952 -> 117,552.
- [fact] Spec: status annotations only (no design-intent rewrites) — header status, GROUP linkage (§4.4.5) and Phase 7 (§5) marked unimplemented, §10.1 Save decision recorded as superseded by batch 6, resolved undecided items annotated, roadmap §12.2/§12.5 updated. HW_CHECKLIST rewritten around accumulated batch 2-6.6 hardware checks (grid delay feel, modal/body balance, gate tails, calibration migration, PPQN persistence, external excitation, tempo-ratio jumps, RESET realignment, first-pulse bar head); REPO_MAP rewritten for the two-firmware tree; quick-manual corrected (click required, RESET short/long press, PPQN persisted, GROUP/template stubs marked unimplemented); CHANGELOG Unreleased gained a Kotekan entry summarizing batches 1-7.
- [fact] Verification: every documented make target dry-runs (`make -n`); `make test-groovebox` 111 passed; `make check-groovebox-size` 100,304/122,880 (headroom 22,576, unchanged — docs/Makefile/SPDX comments only, no Rust behavior change). No hardware was flashed.

## Batch 8 — performance-side remaining items (review K-5..K-9, F-4, F-5, D-4, D-7; 2026-12-18)
- [fact] Irama (K-5): 3-state cycle unity(128) -> double(255) -> half(0) -> unity at bar heads, so 1x is always reachable; repeated Next requests before a bar head advance multiple states. Effective density is no longer capped at 255 (double-time reaches 510 threshold units) and the double state adds a density/scene-gated ornament ghost on the Shimmer-role voice, so it is audible even at Density max where threshold scaling alone was a dead zone. `felt_tempo_milli_bpm` is wired into `GrooveboxOutput` (click period and colotomic cycle unchanged, spec 6.6.2).
- [fact] Templates (K-6): Broken (#3, odd-step ghosts + wobble offsets) and Polymeter (#4, per-role loop lengths upper 5 / lower 7 / Key 9 / others 16, realigning at the LCM) implemented per spec 6.3. Reserved slots 7/8 (spec: undecided) are excluded from ARP button cycling; each press shows the selected slot on the LED row for ~0.5 s. No press is a silent Straight look-alike anymore.
- [fact] Subdivisions (K-7): subdivision clock events (3/5/7/9 per step) now carry a quiet ornament ghost (velocity 32, Shimmer role, density/scene gated) instead of being dropped by the sequencer. No panel UI exists (spec home is the India slice, Phase 12); the setting is reachable via `GrooveboxController::set_subdivisions_per_step` (allow(dead_code) until the UI lands) and takes effect at the next bar head per the clock engine.
- [fact] Pots (K-8): Scene/Pattern quantized selection uses boundary hysteresis (deadband 0.03); Density gets Pocket-style deadband+smoothing; Pattern changes pend and commit at the next bar head instead of tearing the current bar.
- [fact] Kotekan x Scene (K-9): if a scene mutes one pair voice, the other carries the whole union line (both muted: line silent; both audible: unchanged alternation). Density thinning thresholds redesigned so ghosts thin before normal hits at every priority (ghost class base 128 vs normal 1, max threshold 216). Ornament ghost voice is chosen by role (Shimmer, else Key), removing the voice-5 hardcode.
- [fact] LEDs (F-4): hardware is a binary shift register and the spec decision is binary, so brightness levels are no longer computed and discarded; `GrooveboxOutput.leds: [bool; 8]` flows straight to the output stage (`led_levels` removed from both output structs).
- [fact] QUANT (F-5): gate level held for a musical pulse width — step/4 clamped to 10-25 ms — rising at the audible voice-0 trigger (batch 2 alignment kept). Pending pulses queue (4 slots) instead of a single min-slot, so close voice-0 hits each produce a pulse.
- [fact] Retrigger click (D-7): write_delay slews toward the glide trajectory with a fractional per-sample bound instead of jumping; modal/body coefficients, input gains, mode gains, and allpass coefficients slew toward targets (~10 ms) and snap only at exact rest; configure() no longer snaps feedback/body_amount on a ringing voice. Measured host test: changed-macro retrigger max sample delta 0.022 vs same-macro 0.083 (burst attack dominates; previously ~12x the same-macro delta).
- [fact] Continuous macros (D-4 remainder): Tune/Material/Strike/Ombak act on ringing voices via `Percussion::set_continuous_macros` (Tune bends pitch, Material moves mode ratios/dispersion/decay base, Strike rebalances mode coupling), joining Decay/Body/Sympathy. Reconfiguration is deadband-gated (0.01 macro / 0.05 semitone) so a still knob at 1 kHz is a comparison only; per-sample work is slew arithmetic, no transcendentals. Ombak still has no panel control (spec undecided item 14); it follows the continuous path when its macro value changes.
- [fact] Tests: control 94 (120 groovebox; was 89/111), DSP 86 passed/7 ignored + 2 doc (was 84). Clippy default `-D warnings` clean, groovebox warnings unchanged at 28, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 101,032 bytes (batch 7: 100,304; +728), headroom 21,848 below the 122,880 gate. No hardware was flashed. Hardware checks: Irama cycle audibility at Density max, Broken/Polymeter feel, template LED slot display, Scene/Pattern pot boundary behavior, Pattern bar-head commit, QUANT pulse width on a scope (10-25 ms), turning Tune/Material/Strike while ringing (bend without clicks), retrigger with moved macros.

## Batch 9 — C-5 + Phase 7: culture-sphere linkage and tuning connection (2026-12-18)
- [fact] Architecture: `control/src/culture.rs` holds the five culture spheres in spec 4.4.3 order (Western/Arab/Indian/Japanese/Microtonal), each linking a `SequencerKit`, a scale group, a default scale, an LED silhouette (spec 4.4.4 examples), and a gesture kind. Only Metal exists; other cultures point at `METAL_SEQUENCER_KIT` until Phases 9-12, but their scale group applies immediately, so GROUP is audibly meaningful today. Adding a kit later is a one-field table change. `Sequencer::set_kit` added (validates, pattern/template untouched, role/scene/colotomic mapping follows the new definition). Startup culture is microtonal/Metal (spec 10.1 first kit); GROUP cycles in table order and wraps.
- [fact] Tuning (Phase 7): `VoicePersonality` gained `scale_degree` (within-octave, wraps by current scale length) + `octave` (register, separate so 5-/7-/24-note scales preserve register instead of collapsing pitch toward the tonic — degree-span semantics would put the shimmer at 93 Hz in the quarter-tone scale). DSP `Tuning` = tonic Hz + cumulative cents table; pitch = tonic 55 Hz x degree cents, Tune macro is the continuous tonic transpose +-12 semitones (spec 5 TONE), carried as `Parameters::pitch_hz` (0 = legacy size-derived pitch for direct percussion users). Metal degrees/octaves [(0,0),(0,1),(1,2),(1,2),(0,3),(3,3)] give 55/110/254/254/440/679 Hz in slendro approximation (was 69/119/232/232/440/706 size-derived). Scale catalog: 33 scales (31 arplus + slendro 250/250/250/250/200 and pelog 150/150/250/150/100/150/250 approximations added to the Full group, spec 6.6.2/undecided 15); cents are exact from quarter-tone steps (Hijaz verified [0,100,400,500,700,800,1000]). Culture default scales: Ionian, Hijaz, Mayamalavagowla, Hirajoshi, slendro approximation.
- [fact] Switching semantics: GROUP/SCALE pend and commit at the next bar head while the click runs (before that step's events, so bar-head hits use the new kit/scale), and commit immediately when the click is stopped (selection reachable before click start). Pending culture wins over pending scale (it resets scale to the culture default, spec 4.4.5). ScheduledTrigger and GrooveboxOutput carry kit+tuning snapshots; firmware applies them at audible trigger time and on enqueue for idle voices. In the DSP engine, ringing voices keep their struck personality/tuning (active_personalities/active_tunings) and ring out across a switch (spec 4.4.5); idle voices adopt immediately. Host test: mid-ring kit+tuning switch max sample delta < 0.05. Sympathy bus follows the tonic at 2x/4x/6x (undecided item 8; identical 110/220/330 Hz at the 55 Hz default). LED: pending silhouette/binary scale index blinks ~2 Hz, committed selection shows steady 0.5 s. GROUP/SCALE assignable CV now scans the selection (was pocket/width placeholders).
- [fact] Persistence: culture+scale persisted in GBST v2 formerly-reserved bytes (culture+1 at offset 7, scale+1 at offset 12; 0 = unset). Pre-batch-9 records decode as unset (startup culture/default scale), old firmware ignores the bytes, out-of-range values decode as unset rather than rejecting the record. Spec 0.1 resume-previous-state now covers culture/scale; template/macros remain volatile. Same 10 s write pacing as PPQN.
- [fact] Tests: control 95 (128 groovebox; was 94/120 — culture table/catalog 4, groovebox culture/scale/startup/persistence 4, settings round-trip 1, adapted pending-group and reset tests), DSP 88 passed/7 ignored + 2 doc (was 86; tuning wrap/register + kit-switch ring-out added, Tune test rewritten for tonic-transpose semantics, sympathy threshold 0.0002 -> 0.0001 because voice 0 moved 68.7 -> 55 Hz and lands less energy on the 110 Hz bus mode). Clippy default `-D warnings` clean, groovebox warnings 26 (was 28), fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 108,892 bytes (batch 8: 101,032; +7,860 — the 33-scale library and culture table are now actually linked into the groovebox image), headroom 13,988 below the 122,880 gate. No hardware was flashed. Hardware checks: GROUP silhouette blink and bar-head landing, ring-out across culture switch, SCALE cycle and binary index display, tuner spot-checks (voice 0 55 Hz / voice 4 440 Hz in slendro at Tune center), culture/scale persistence across power cycle, startup state with erased settings.

## Phase 9 — Western slice: Wood & Blip kit (2026-12-18)
- [fact] Spec basis: roadmap 12.2/12.4 (culture slice #2, Western; minimal-house direct line, few new DSP/tuning needs) and the voice sketch in 4.4.3 (1 short dry low / 2-3 wood / 4 click / 5-6 high tuned blips). No concrete Western gesture is spec'd (6.6.3 candidate memo: Pocket + Drift Memory, the latter a section-11 backlog idea), so `GestureKind::Stub` stays for Western; Pocket already applies to every kit.
- [fact] `WOOD_BLIP_KIT` (dsp/src/kit.rs): same role skeleton as Metal (Colotomic/Foundation/KotekanUpper/KotekanLower/Key/Shimmer) so templates, role gate lengths, and scenes work unchanged; the kotekan pair is wood (upper, degree 2) against click (lower, degree 4). Degrees/octaves [(0,0),(4,1),(2,2),(4,2),(0,3),(2,3)] give 55/165/277/330/440/554 Hz in the home Ionian scale. Small base sizes (0.05-0.35, short decays), low material biases (0.08-0.48), low sympathy sends (0.10-0.35), hard exciter on the click (0.95), pitch-drop glide on the low (0.30): dry and sparse against Metal's long ring. `WOOD_BLIP_SEQUENCER_KIT` scenes are sparser than Metal's (full / low-wood-click groove / blips over low / minimal triangle; every scene keeps voice 0 per spec 6.5); colotomic hierarchy mirrors Metal. Dropped into the culture table (one field, as batch 9 promised); Arab/Indian/Japanese still fall back to Metal.
- [fact] Measured (host, Ionian, vel 255, default macros): solo peaks -32/-26/-28/-23/-24/-25 dBFS (voices 1-6, same musical band as Metal's -24..-33); worst case (max macros, width 1, all voices retriggered every 50 ms, Tune at both ends) -12 dBFS, tail decays (no sympathy sustain); sympathy from the low reaches every voice (faintest activity ~1e-4 vs 0.034 struck) despite low sends; sustained resonant external input (55/165/440 Hz, full amplitude, 95,586 Hz) stays bounded under the batch 6.5 budget limiter. No spec deviation needed: the sketch parameters land inside batch 4 normalization without adjustment.
- [fact] Tests: control 95 (129 groovebox; was 95/128 — Western kit table/scene test), DSP 89 passed/7 ignored + 2 doc (was 88; Wood & Blip pitches/roles/levels/sympathy/external test). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 108,892 bytes — unchanged from batch 9: the culture table already held a by-value Metal fallback copy in the Western slot, so the real kit replaces it at zero net size (per-kit table cost is already paid for all five slots). Headroom 13,988 below the 122,880 gate. No hardware was flashed. Hardware checks: Western silhouette/bar-head landing, ring-out across the switch, tuner spot-checks (voice 0 55 Hz / voice 4 440 Hz in Ionian at Tune center), minimal-house feel (dry low, click harshness, blip tuning), scene sparseness, Metal unchanged after switching back.

## Kit-switch NaN bug — modal coefficient slew stall (2026-12-18)
- [fact] Found while rendering a demo WAV in software: with Tune at center (55 Hz tonic), switching Metal -> Wood & Blip + Ionian made the output NaN ~0.7-1.9 s after the switch and NaN forever after. Minimal repro: strike Metal voice 0, switch kit, retrigger voice 0, strike voice 2 every step (also reproduced with no voice 2, no retrigger, sympathy macro 0, kit-only switch; Wood-from-start and Metal-only never diverge). Internal state measurement: Wood voice 0 mode 0 grew from ~5e-6 at gate expiry+mute to 6.3 within 0.15 s of idle return, then exponentially (x~700 per 0.05 s) to inf, body/allpass states following, until inf-inf produced NaN. The voice soft limiter masked the growth at its 0.467 ceiling while the internal state diverged.
- [fact] Root cause: `ModalMode::tick` slewed `coefficient` and `radius_squared` independently toward their targets at 0.002/sample. Near coefficient 2 / radius^2 1 (55 Hz, long decay) the per-sample increment falls below the f32 ulp, so each value stalls short of its target by a different amount (stall distance ~ulp/(2*SLEW) ~ 6e-5 at coefficient 2). For the Metal (decay 0.455 s) -> Wood (0.228 s) transition at 55 Hz / 95,586 Hz the pair stalled at coefficient 1.999384 vs 1 + radius^2 = 1.999381: coefficient above the stability boundary, pole outside the unit circle (growth e-fold ~700 samples). Both endpoint pairs are stable with margin ~1.3e-5; only the quantized slew path crosses. A scan over sr {48k, 95,586, 192k} x freq {27.5..880} x decay transitions found worst margin -1.4e-5 (192 kHz, 27.5 Hz, 0.75 -> 0.45 s), so this was not specific to the two kits.
- [fact] Fix: coefficient and radius^2 snap to their targets together once both are within 6e-5 (above the stall distance, same-sample snap preserves the target pair's margin), plus a stability-invariant clamp `|coefficient| <= 1 + radius^2 - 1e-6` every tick as a guard for quantization corner cases (inactive in normal operation; target margin is ~1.3e-5 in the failing case). Input gain slews with a small snap for the same stall reason. Applies to voice modes, body modes, and sympathy bus modes (shared `ModalMode`).
- [fact] NaN/inf hardening (defense in depth, audit item): a voice whose pre-limiter output or string delay goes non-finite resets all resonator state to rest and returns to idle sympathy reception instead of poisoning the kit; `inject_sympathy` rejects non-finite input (clamp_f32 passes NaN); a non-finite sympathy bus output resets the bus modes; non-finite DC-blocker output resets both blockers. The primary fix is the slew stabilization above; these only bound the damage if some other path diverges.
- [fact] Measured before/after: repro peak 0.594 then NaN at t=2.856 s -> peak 0.0358, finite, activity decaying. Demo scenario re-rendered at Tune center (previously NaN at ~6.7 s internal): peak before normalization 0.0388 (-28.2 dBFS), RMS Metal half -24.4 dBFS / Wood & Blip half -26.8 dBFS after -1 dBFS normalization, 0 non-finite samples.
- [fact] Tests: DSP 92 passed/7 ignored + 2 doc (was 89; new modal coefficient-slew stability test, minimal kit-switch repro at 95,586 Hz, repeated Metal<->Wood switches with all voices retriggered across Tune {0, 0.25, 0.5, 0.75, 1}), control 95 (129 groovebox, unchanged). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 109,956 bytes (Phase 9: 108,892; +1,064 for snap/clamp/reset paths), headroom 12,924 below the 122,880 gate. No hardware was flashed. Hardware check: GROUP switch Metal -> Western at Tune center while playing, then let the low voice's gate expire and idle-return — output must stay clean indefinitely (previously diverged to silence/NaN within ~2 s).

## Sound batch — Polymeter Pocket, distortion diagnosis, Rings-like character (2026-12-18)
- [fact] Owner feedback on the polyrhythm demo render: (1) Pocket must apply in the Polymeter template, (2) the render sounded slightly distorted/clipping, (3) no Rings-like rawness — ordinary electronic percussion, sonically unsurprising.
- [fact] Polymeter offsets: the template's offsets were 0, so Pocket did nothing. Now the kotekan pair carries the constant ±24 milli-step skew by role (each side loops independently in this template) and every other layer wobbles ±80, same design as Kotekan/Wobble/Broken. Largest magnitude is still the wobble bound, so the batch 2 lookahead (grid delay = 8% of a step) covers every offset; Pocket 0 remains grid-exact. `Controller::set_subdivisions_per_step` exposed publicly so hosts/renderers reach the subdivision path without a shim.
- [fact] Distortion diagnosis (measured, demo parameters re-rendered through the real control+dsp path at 95,586 Hz): the kit output peaked at -18.3 dBFS pre-normalization with RMS -50.8 dBFS — crest factor 32.5 dB. The voice soft limiter (threshold 0.7, solo hits ~0.1) and the output clamp were essentially inactive; nothing was clipping or waveshaping. The perceived distortion was single-sample HF spikes from the exciter: raw high-passed noise burst fed straight into the modal bank gave sample-to-sample jumps larger than the peak itself (max delta 0.205 pre-normalization, 0.91 after -1 dBFS normalization), amplified by peak normalization of a very spiky, tail-quiet signal. Short gates (1-8 steps hand mute) and short modal decays kept RMS low, forcing ~+23 dB of normalization gain onto the spikes.
- [fact] Character/gain changes: exciter is now filtered noise (one-pole lowpass, strike- and velocity-dependent brightness, energy compensation, small direct component for attack definition) instead of high-passed raw noise; a smoothed excitation feed gives the KS string fundamental area without the spike. Modal-forward mix (delayed 0.45 / modal 0.55), mode weights raised for upper partials, inharmonic stretching (partials progressively sharp, top metal partial ~+4% at material 0.5), frequency-dependent damping (top partial decays ~0.3x the fundamental, tail darkens), longer decay range (base 0.08+size*0.45, multiplier 0.3+decay*2.2), longer body decay, per-strike pitch jitter 0.2 -> 2.5 cents and strength jitter 1% -> 4%, dispersion reduced, sympathy bus send/return 0.5/0.5 -> 0.6/0.65, MIX_GAIN 0.9 -> 1.35, stereo side signal delayed ~0.25 ms for decorrelated width, role gate lengths doubled (16/8/4/2 steps) so tails and sympathy ring between hits. External-excitation budget retuned (base gain 0.08, budget coef 65) so sustained resonant input stays bounded under the hotter staging.
- [fact] Measured after (same demo parameters): pre-normalization peak -16.7 dBFS, RMS -40.7 dBFS, crest 23.9 dB (was 32.5), max sample delta 0.103 pre / 0.42 post normalization (was 0.205 / 0.91). Demo v2 (`kotekan-polyrhythm-v2-2026-12-18.wav`, same parameters, Pocket now audible in Polymeter): 15.48 s, peak -1.0 dBFS, RMS L -24.2 / R -25.3 dBFS, crest 23.1/24.2 dB, max delta 0.42/0.43 (v1: RMS -23.0/-24.3, crest 22.0/23.1, max delta 0.62/0.57 — v1 was a different renderer seed; the controlled comparison is the re-render above). Level-test adaptation: modal-vs-KS component bound widened to +14 dB (deliberately modal-forward; measured colotomic ~+14 dB with the smoothed string feed), velocity waveform-shape tolerance widened for velocity-dependent exciter brightness.
- [fact] Tests: control 96 (130 groovebox; was 95/129 — Polymeter Pocket offset test, gate-length values doubled), DSP 93 passed/7 ignored + 2 doc (was 92; shaped-exciter/stretched-partial crest test). Sympathy stability across Decay, external-excitation bound, and NaN hardening tests all still pass. Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 111,988 bytes (was 109,956; +2,032), headroom 10,892 below the 122,880 gate. No hardware was flashed. Hardware checks: Pocket audibility in Polymeter, transient harshness at demo settings, tail length/sympathy audibility in steady playing, stereo width feel, external input headroom.

## Phase 10 — Japanese slice: Taiko & Kane kit (2026-12-18)
- [fact] Spec basis: roadmap 12.2/12.4 (culture slice #3, Japanese; Metal voices and pentatonic scales reusable) and the voice sketch in 4.4.3 (1 large taiko low / 2 mid taiko / 3 shime high skin / 4 wood / 5 kane metal / 6 high metal). Gesture candidates (johakyu, ma, ko-tsuzumi pitch change, spec 6.6.3) are memos only, so `GestureKind::Stub` stays for Japanese, as Phase 9 did for Western.
- [fact] `TAIKO_KANE_KIT` (dsp/src/kit.rs): shared role skeleton; kotekan pair is shime skin (upper, degree 1) against wood (lower, degree 2). Degrees/octaves [(0,0),(3,1),(1,2),(2,2),(4,2),(0,3)] give 55/165/247/262/349/440 Hz in home Hirajoshi (cents 0/200/300/700/800). Skin voices large-bodied, low material bias (0.05-0.20); kane/shimmer carry metal ring and sympathy sends (0.45/0.35). `TAIKO_KANE_SEQUENCER_KIT` scenes: full / taiko trio + wood / bells over low / minimal low-shime-kane triangle; every scene keeps voice 0; colotomic hierarchy mirrors Metal. Dropped into the culture table (one field); Arab/Indian still fall back to Metal. Kit measurement test refactored into a shared `measure_kit` helper (solo/worst/sympathy/external) reused by Phases 9-12.
- [fact] Measured (host, Hirajoshi, vel 255, default macros): solo peaks -23/-22/-25/-25/-23/-21 dBFS (voices 1-6; shimmer initially -19.6 dBFS, pulled into band via exciter/body/material/size), worst case (max macros, width 1, 50 ms retrigger, Tune both ends) -8.5 dBFS with decaying tail, faintest sympathy activity ~7e-4 against 0.073 struck, sustained resonant external input (55/165/349 Hz, full amplitude, 95,586 Hz) bounded. No spec deviation.
- [fact] Tests: control 96 (131 groovebox; was 96/130 — Japanese kit table/scene test), DSP 94 passed/7 ignored + 2 doc (was 93; Taiko & Kane pitches/levels/sympathy/external test). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 111,988 bytes — unchanged (delta 0; fallback copy already paid for), headroom 10,892 below the 122,880 gate. No hardware was flashed. Hardware checks: Japanese silhouette/bar-head landing, ring-out across switch, tuner spot-checks (voice 0 55 Hz / voice 5 440 Hz in Hirajoshi at Tune center), skin/wood body vs Metal ring, kane harshness, scene balance, Metal unchanged after switching back.

## Phase 11 — Arab slice: Skin kit (2026-12-18)
- [fact] Spec basis: roadmap 12.2/12.4 (culture slice #4, Arab; hand-played membranes as the membrane-family check, maqam scales already exist) and the voice sketch in 4.4.3 (1 large low membrane udu-pot-like / 2 mid-low conga / 3 mid-high bongo / 4 dry wood click / 5 tuned blip key-tongue / 6 metal shimmer). Gesture candidates (iqa dum/tak placement, taqsim, spec 6.6.3) are memos only, so `GestureKind::Stub` stays for Arab; the dum/tak contrast is voiced in the kit itself (low membrane vs rim click).
- [fact] `SKIN_KIT` (dsp/src/kit.rs): shared role skeleton; kotekan pair is bongo (upper, degree 2) against rim click (lower, degree 3). Degrees/octaves [(0,0),(4,1),(2,2),(3,2),(5,2),(1,3)] give 55/165/277/294/349/466 Hz in home Hijaz (cents 0/100/400/500/700/800/1000). Membranes body-heavy (0.35-0.70) with the lowest material biases of any kit (0.04-0.10), udu pitch bend glide 0.28; only tongue/shimmer ring metallic. `SKIN_SEQUENCER_KIT` scenes: full / membranes + rim / dum-tak skeleton (low, conga, click) / tongue + shimmer over low; every scene keeps voice 0; colotomic hierarchy mirrors Metal. Dropped into the culture table; Indian still falls back to Metal.
- [fact] Measured (host, Hijaz, vel 255, default macros): solo peaks -23/-24/-24/-24/-22/-22 dBFS (tongue/shimmer initially -21.3/-20.1, pulled into band via exciter/material), worst case -9.5 dBFS with decaying tail, faintest sympathy ~4.5e-4 against 0.071 struck, sustained resonant external input (55/165/349 Hz, full amplitude, 95,586 Hz) bounded. No spec deviation.
- [fact] Tests: control 96 (132 groovebox; was 96/131 — Arab kit table/scene test), DSP 95 passed/7 ignored + 2 doc (was 94; Skin pitches/levels/sympathy/external test via shared `measure_kit`). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 111,988 bytes — unchanged (delta 0), headroom 10,892 below the 122,880 gate. No hardware was flashed. Hardware checks: Arab silhouette/bar-head landing, ring-out across switch, tuner spot-checks (voice 0 55 Hz / voice 5 466 Hz in Hijaz at Tune center), membrane body vs Metal ring, dum/tak contrast, scene balance, Metal unchanged after switching back.

## Phase 12 — Indian slice: Tabla kit + layakari subdivision gesture (2026-12-18)
- [fact] Spec basis: roadmap 12.2/12.4 (culture slice #5, Indian; subdivision support is the largest addition, saved for last) and the voice sketch in 4.4.3 (1 low bayan-like membrane with large pitch glide / 2 mid membrane / 3 high tabla-like membrane integer-ratio-leaning / 4-6 undecided). Voices 4-6 filled as rim click (kinar), tuned tongue/key, high metal shimmer (manjira-like), mirroring the other kits' skeleton. Gesture: layakari (spec 6.6.3 candidate) implemented concretely because the subdivision infrastructure already existed (batch 8 ornament ghosts); tihai/tala remain memos.
- [fact] `TABLA_KIT` (dsp/src/kit.rs): shared role skeleton; kotekan pair is high tabla (upper, degree 2, mode_ratio_offset -0.03 counteracting material stretch for integer-ratio lean) against rim click (lower, degree 3). Degrees/octaves [(0,0),(4,1),(2,2),(3,2),(5,2),(6,3)] give 55/165/277/294/349/831 Hz in home Mayamalavagowla (cents 0/100/400/500/700/800/1100). Bayan pitch_glide 0.50, largest of any voice. `TABLA_SEQUENCER_KIT` scenes: full / hand-drum core / ring over bayan / minimal triangle; every scene keeps voice 0. Dropped into the culture table — all five cultures now have real kits, no Metal fallback remains.
- [fact] Layakari gesture: `GestureKind::Layakari` for Indian; RS/NX Next in Gesture mode cycles subdivisions per step 1 -> 3 -> 5 -> 7 -> 9 -> 1. The clock engine pends subdivision changes to the next bar head (sam), so requests compute the target immediately and repeated requests advance multiple states (last pending wins). Culture commit (entering or leaving Indian) resets the cycle to 1 so ornament ghosts never leak into other cultures. `set_subdivisions_per_step` API kept for hosts/renderers.
- [fact] Measured (host, Mayamalavagowla, vel 255, default macros): solo peaks -23/-25/-26/-23/-21/-22 dBFS, worst case -9.6 dBFS with decaying tail, faintest sympathy ~5.4e-4 against 0.074 struck, sustained resonant external input (55/165/349 Hz, full amplitude, 95,586 Hz) bounded. No spec deviation beyond filling undecided voices 4-6 as documented. New all-five-kits cycle test: Metal/Wood/Taiko/Skin/Tabla with home tunings, 1 s each, two cycles, all voices retriggered per step, Tune {0, 0.5, 1} — finite, peak < 0.5.
- [fact] Tests: control 96 (134 groovebox; was 96/132 — Indian kit table/scene + layakari cycle tests), DSP 97 passed/7 ignored + 2 doc (was 95; Tabla pitches/levels/sympathy/external + all-five-kits cycle). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 112,284 bytes (Phase 11: 111,988; +296 for the layakari gesture code — the kit table itself was already paid for), headroom 10,596 below the 122,880 gate. README current-state updated: all five culture kits implemented. No hardware was flashed. Hardware checks: Indian silhouette/bar-head landing, bayan bend, tuner spot-checks (voice 0 55 Hz / voice 5 831 Hz in Mayamalavagowla at Tune center), layakari 3/5/7/9 density feel and bar-head landing, subdivision reset on leaving Indian, scene balance, Metal unchanged after switching back.

## Groove batch — Euclidean patterns, phrasing, accent hierarchy, deep Pocket (2026-12-18)
- [fact] Owner feedback on the all-kits tour render: "グルーヴが全く感じられない。四拍子に合いの手を入れているだけ" (no groove; fills over 4/4). Diagnosis: identical pattern every bar (pair union was all 16 steps), flat accent hierarchy with mechanical density thinning, Pocket max 8% of a step (10 ms at 120 BPM; swing lives at 15-30%), grid-fixed placement with no Euclidean distribution, alternating ±80 milli-step wobble as uncorrelated jitter.
- [fact] Euclidean generation (`control/src/sequencer.rs`): patterns are generated per role, not stored grids. Colotomic anchored on steps 0/8 (accented); foundation E(4,16) preset 0 / E(5,16) syncopated preset 1; kotekan pair shares one union line E(13,16) (gaps at 1/6/11) / E(11,16), split even/odd complementarily; key E(5,16) rot 2 / E(4,16) rot 2 with odd-step ghosts; shimmer E(7,16) rot 3 / E(9,16) rot 1, all ghost. Seed rotates key/shimmer lines deterministically (probability thinning removed — structural hits can no longer vanish by chance). Seeded source draws hit counts from musical ranges. Density still thins live via thresholds, re-ordered musically: accents survive longest, then normal hits, ghosts first at every priority (class bases 10/60/140, max threshold 210).
- [fact] Phrasing: deterministic 4-bar cycle (`Phrase::for_bar`). Bar 0 statement; bar 1 shimmer rotates +1, threshold +12, velocity x0.94; bar 2 response — pair union rotates +1 (gaps move, pair voices swap positions), key rotates +2, velocity x1.03; bar 3 breath + fill — key +2, shimmer +3, threshold +10 with ghost breath +25 before step 12 and fill -70 plus ghost velocity x1.15 and a step 8-15 crescendo in the last quarter, foundation pickup anticipation on step 14. Polymeter keeps its drifting phase (no phrase rotations; contour/thresholds still apply). Cycle restarts with the bar counter (RESET re-anchors the phrase).
- [fact] Accent hierarchy: velocity = base x bar weight map (downbeat 1000, half-bar 940, beats 880, offbeat 8ths 760, 16ths 600, anticipations 680-800 milli-units) + 24 for accent flag, ghosts x0.55. Contour follows the musical step, not the rotated pattern position.
- [decision] Pocket range resolved (spec undecided item 6): asymmetric design offsets clamped to -140..=+360 milli-steps, exponential knob curve (exp 2.2; knob 0.25 -> 18% of design, 0.55 -> 29%, 0.75 -> 52%). Swing component: odd steps +300, offbeat 8ths +150 milli-steps at full Pocket (past triplet swing with character on top); voice character: upper -80 (push), lower +110 (drag; pair skew 190), key +40, shimmer +130, foundation -10, colotomic 0. Correlated/deterministic per template+role+step, identical every cycle; Straight stays grid-exact. Only the negative bound costs latency: grid delay = floor(step * 140/1000) = 17.5 ms at 120 BPM (35 ms at 60, 8.75 ms at 240), vs 62.5 ms for symmetric 50% and 10 ms for the old symmetric 8%. `max_pocket_offset_samples` derives generically from the negative bound; exhaustive test: no template/bar/step/voice/Pocket emits below the bound. At the demo knob position 0.55, deepest laid-back offset is ~105 milli-steps (~13 ms at 120 BPM; was 44 milli / 5.5 ms), pair skew ~55 milli-steps.
- [fact] A/B renders (throwaway renderer, real control+dsp path at 95,586 Hz -> 48 kHz, Metal, 120 BPM, Kotekan template, Pocket 0.55, Density 0.85, Scene full, macros Sympathy/Body 0.65 Material/Strike 0.55 Decay 0.65 Width 0.65 Tune center, 8 bars + ring-out, 18.00 s each, peak-normalized -1 dBFS): before `kotekan-groove-before-2026-12-18.wav` 192 triggers (24/bar, identical every bar), pre-norm peak -18.2 dBFS, RMS L -41.0 / R -42.2 dBFS. After `kotekan-groove-after-2026-12-18.wav` 230 triggers (bars 31/28/31/25 per 4-bar cycle), pre-norm peak -15.0 dBFS, RMS L -40.1 / R -41.1 dBFS, 0 non-finite samples both.
- [fact] Tests: control 102 (140 groovebox; was 96/134 — Euclidean masks, generated-pattern structure, phrase cycle, accent hierarchy, correlated microtiming, Pocket curve; ghost-velocity/polymeter-pocket/bound tests adapted to contour/asymmetric offsets), DSP 97 passed/7 ignored + 2 doc (unchanged). Clippy default `-D warnings` clean, groovebox warnings unchanged at 26, fmt clean, legacy + groovebox builds pass. Groovebox ELF load size 113,520 bytes (was 112,284; +1,236), headroom 9,360 below the 122,880 gate. Spec section 6.2/6.4 annotations and undecided item 6 updated; quick-manual Pocket/phrase notes updated. No hardware was flashed. Hardware checks: Pocket depth feel in the upper knob half vs click-sync latency (17.5 ms grid delay at 120 BPM), 4-bar phrase audibility at low Density, fill/breath balance, pair skew at full Pocket, Broken template irregularity.

## Low-band trim + CV inventory (2026-12-18)

- [fact] Owner report: rhythm much better after groove batch, low band still feels like clipping. Diagnosis by measurement: no actual clipping or waveshaping. Solo low voices (vel 255, demo macros Sympathy/Body 0.65 Decay 0.65, 95,586 Hz) peaked -30..-25 dBFS across kits (Metal v0 0.042), voice soft limiter (threshold 0.7) inactive, DC mean ~1e-9, waveform near-symmetric. The cause is spectral balance: 97.5% of a Metal 55 Hz hit's energy sits in the 40-70 Hz fundamental band (near-sine boom masking partials), body contribution raises v0 RMS 0.0041 -> 0.0057, and <120 Hz carried 61.2% of the groove-after demo's energy. After peak normalization to -1 dBFS that fundamental dominance reads as clipping/boom on playback systems.
- [fact] Fix in `dsp/src/percussion.rs`: pitch-dependent low-register trim below 110 Hz (sqrt(f/110), floor 0.6; -3 dB at 55 Hz, slewed so Tune bends do not step), body amount scaled by clamp(f/110, 0.5, 1) on both configure and continuous Body paths, fundamental mode gain trimmed to 0.875 at 55 Hz. Metal v0 demo settings: peak 0.042 -> 0.024 (-32.3 dBFS), RMS 0.0057 -> 0.0031; low-voice retrigger peaks across kits 0.104-0.149 -> 0.067-0.104. Groove demo re-render low (<120 Hz) energy share 61.2% -> 28.3%. Regression test `low_register_voice_is_trimmed_and_clean_at_demo_settings` bounds peak/RMS both ways (clean but not thin). Batch 4/6.5/sound guarantees re-verified by full test suite (worst-case bounded, sympathy stable, external excitation bounded, NaN hardening).
- [fact] Render variants (throwaway renderer, real control+dsp path, Metal, Kotekan template, Pocket 0.55, macros as groove demo, 8 bars + ring-out, peak-normalized -1 dBFS): `kotekan-groove-after-v2-2026-12-18.wav` 120 BPM Density 0.85 Scene full, 18.00 s, 228 triggers, pre-norm peak 0.128, RMS 0.041 post-norm, low share 28.3%. `kotekan-sparse-2026-12-18.wav` 120 BPM Density 0.30 Scene minimal (pot 0.9), 18.00 s, only 24 triggers (3/bar), pre-norm peak 0.070, RMS 0.036, low share 43.4%. `kotekan-fast-2026-12-18.wav` 152 BPM Density 0.85 Scene full, 14.63 s, 228 triggers, pre-norm peak 0.114, RMS 0.061, low share 28.6%. All finite, no clipping.
- [fact] CV inventory (from code, quick-manual section 8 rewritten to match): 6 CV inputs, -5..+5 V, unplugged = inactive (probe-detected). Dedicated: TONE = tune/tonic transpose 1V/oct with calibration (tune pot + calibrated volts * 0.5, clamped); CHORD = pattern selection; CUTOFF = Material; CONT. = Strike; RESON. = Sympathy/Body. Non-tone CVs sum as pot + volts/5 clamped 0..1. Assignable jack (1) routed by CV-mapping button cycling CvAssignment {Tonic->Density (default), Size->Scene, Arp->Decay, Group->culture selection quantized over -5..+5 V, Scale->scale selection quantized over -5..+5 V, Pluck->Decay, Strings->Scene, Width->Width}; group/scale commit at bar head while click runs. Pocket has NO CV (pot only) — quick-manual previously claimed mappable, corrected. Bug fixed in passing: groovebox mode only saved on calibration, so CV assignment silently reverted on power cycle despite the Save field existing; assignment changes now fold into preserved parameters and trigger save (10 s write pacing applies).
- [fact] Tests: control 102 (140 groovebox, unchanged), DSP 98 passed/7 ignored + 2 doc (was 97; +1 low-register test). Clippy default `-D warnings` clean, groovebox clippy warnings 25 (was 26), fmt clean, legacy + groovebox builds pass. Groovebox ELF 113,744 bytes (was 113,520; +224), headroom 9,136 below 122,880 gate. No hardware flashed. Hardware checks: low band weight vs boom at demo settings, sparse scene audibility, 152 BPM gate/pocket feel, CV assignment persistence across power cycle.

## syxg-inspired batch — behavioral articulation, all 8 items (2026-12-18)

- [fact] Basis: read-only study of drbye78/syxg as a performance-context/articulation design catalog (concepts only; no code or constants copied). Owner approved all 8 items. Design principle: the sequencer knows the musical context deterministically, so articulation is computed from context, not detected from a note stream.
- [fact] Item 1 harmonic-gated sympathy (`dsp/src/kit.rs`): coupling matrix from current voice pitches (idle = current kit/tuning, ringing = struck personality/tuning, Tune transpose included), recomputed in `update_routing` (control-rate). Score = exp(-(cents error/80)^2) / sqrt(partial order) over small-integer ratios, floor 0.25: unison 1.0, octave ~0.78, fifth ~0.56, tritone ~0.37. Send weight = mean coupling to receptive receivers; return gated by last-struck voice's coupling to each receiver; only gate-open/idle voices send or receive. `BUS_RETURN_GAIN` 0.65 -> 1.3 compensates the coupling product (loop gain stays inside the batch-6.5 margin; Decay sweep + tail tests pass). Measured: Metal/slendro strike voice 0, octave receiver (voice 1) activity >4x the inharmonic voice 5; faintest receiver across kits ~4.5e-5 (harmonic gating makes the most inharmonic voice faintest by design; kit sympathy threshold adapted 5e-5 -> 4e-5).
- [fact] Item 2 repetition/context articulation (`control/src/sequencer.rs` -> `Articulation` in `dsp/src/percussion.rs`, carried SequenceEvent -> ScheduledTrigger -> firmware -> `trigger_voice_articulated`): same-voice hits within 2 steps soften attack 7%/repeat to -28% max (brightness -0.8x that), recovering after gaps; interval decay 0.84 (<=1 step) to 1.12 (>=16 steps); velocity EMA trend leans brightness +/-10% and timing -/+20 milli-steps (crescendo pushes/brighter, decrescendo lays back/darker). Boundary and subdivision events are exempt. `Sequencer::process` is now `&mut self`.
- [fact] Item 3 mechanical noise (`dsp/src/percussion.rs`): velocity-proportional high-passed strike noise, 3 ms front-loaded, level 0.011*sqrt(amplitude)*attack, clamped +/-0.018; gate-off hand mute ends in a short body thunk (fundamental x1.37 clamped 150-460 Hz, 40 ms, peak ~0.0035*sqrt(amplitude), exact rest by 100 ms, velocity 0 stays silent). Gate test adapted: tail peak <0.004 (thunk) instead of <1e-5.
- [fact] Item 4 phrase dynamics: overlay on the 4-bar phrase — bar 1 relax (+15 milli-steps, brightness 0.95, decay 1.05, attack 0.97), bar 2 apex approach (-20, second half -35, brightness 1.08), bar 3 post-apex relax (+20, decay 1.10) then fill forward lean (-25, brightness 1.04). Straight template offset component suppressed (grid-exact preserved); totals clamped to pocket bounds. Trend lean makes cycle-repeat offsets vary by a few samples; repeatability tests adapted to <=16-sample tolerance with exact voices/velocities.
- [fact] Item 5 flam/drag/ruff ornaments: next step's accent candidates are peeked deterministically and grace ghosts (1-3, velocity ratios 0.40-0.60 rising toward the accent, spacing 32% of step ~38 ms at 120 BPM, gate x0.45, softer/darker articulation) are emitted in the current step with positive offsets, so they can never schedule in the past at any tempo/Pocket and the lookahead horizon is unchanged. Occurrence is a deterministic hash gated by Density (>=64), Scene (x0.7 when scene > 0), and phrase position (fill 750 > response 450 > statement 300 > relax 200 milli-probability at full Density); max 2 accent voices / 4 ornaments per step. `ScheduledTrigger.ornament` flags them; grid/gate tests filter them out. Demo render: 17 ornaments in 8 bars at Density 0.85.
- [fact] Item 6 velocity->brightness per-kit curves: `KitDefinition.velocity_brightness` [low, high] (Metal 0.55-1.25, Wood & Blip 0.45-1.05, Taiko & Kane 0.50-1.15, Skin 0.40-1.00, Tabla 0.65-1.35), sqrt interpolation; drives exciter alpha, high-mode decay lifetime (fundamental untouched), and body amount. Weak hits are rounder, not just quieter. Velocity waveform-shape test replaced by RMS-ratio tracking (shape changes by design now).
- [fact] Item 7 excitation position: Strike macro (CONT. pot/CV, mapping unchanged) is now one panel axis — exciter hardness plus strike position p = 0.06+0.40*strike (edge -> centre); mode coupling comb |sin(pi*(n+1)*p)| with 0.30 floor and light normalization, trigger-time only. quick-manual CONTOUR row updated (left = edge/dark/notched, right = centre/bright/full).
- [fact] Item 8 amplitude-dependent tension: pitch rises up to +16 cents at full amplitude and settles (tau 60 ms, applied tension smoothed over 4 ms so the delay line never steps), plus slight amplitude-dependent extra damping; complements the existing pitch-drop glide. Stability: all kit worst-case/tune-extreme/switch tests finite, peak <0.5; NaN hardening untouched. Glide test tolerance adapted for the settling offset.
- [fact] Test adaptations beyond the above: tail-RMS thresholds 0.0005 -> 0.002 where six gate-off thunks expire inside the measurement window (sustaining loop measured ~0.6); retrigger-energy test seed/interval changed (mechanical noise shifted RNG consumption; energy addition is phase-dependent).
- [fact] Demo v3 (`kotekan-groove-after-v3-2026-12-18.wav`, same conditions as groove-after-v2: Metal, 120 BPM, Kotekan, Pocket 0.55, Density 0.85, Scene full, 8 bars): 18.00 s, pre-normalization peak 0.0587 (-24.6 dBFS, was 0.128), RMS L 0.0582 / R 0.0478 post-normalization (was ~0.041), 247 triggers incl. 17 ornaments (was 228), non-finite 0. Low-band share by one-pole 120 Hz measure 38.9% vs v2 35.4% same-method (previous FFT measure 28.3% for v2); the rise is sympathy return gain + body brightness, not thunk (raising thunk floor 95 -> 150 Hz did not move it).
- [fact] Tests: control 106 (144 groovebox; was 102/140 — repetition/trend, phrase contour, ornament sweep), DSP 104 passed/7 ignored + 2 doc (was 98; harmonic coupling x2, velocity brightness, mechanical noise/thunk, excitation position, tension). Clippy default `-D warnings` clean, groovebox warnings 25, fmt clean, legacy + groovebox builds pass. ELF 119,552 / 122,880 (headroom 3,328; was 113,744 — the batch cost ~5.8 KiB, mostly articulation/ornament code paths; watch size on the next feature).

## Euclidean foundation batch — rotated nested patterns + Density morph (2026-12-18)
- [decision] Owner direction: break the four-on-the-floor low end by making Euclidean rhythm the base for ALL voices with rotated placement, with density changeable afterwards. Implemented in `control/src/sequencer.rs`: every role is a Euclidean distribution over 16 steps with a role-specific rotation, and Density morphs each role's hit count k in 0..=k_max. Threshold thinning (`density_threshold`) is deleted; Scene remains a voice-combination gate.
- [fact] Role table (preset 0 / preset 1; k = hits at Density max, rotation = first-hit step): Colotomic k=2 fixed, rotation 0 (steps 0/8 — E(2,16); the one deliberate non-morphing voice, because its job is marking the cycle boundary other voices lean against, spec 4.4.1); Foundation k_max 6/7, rotation 1/6; Kotekan pair union k_max 14/13, rotation 2/7 (complementary even/odd split preserved, phrase rotation still moves gaps); Key k_max 6/7, rotation 5/10 (+seed jitter 0..2); Shimmer k_max 9/10, rotation 3/12 (+seed jitter 0..3). Seeded source: foundation k_max 5..7 with anchor drawn from syncopated positions {1,3,6,9,11,14} only, pair 12..14 rot 0..7, key 5..7, shimmer 8..10. Foundation preset 0 at demo density 0.85: k=5 on steps 1/5/8/11/13 (anticipation anchor, half-bar support, no downbeat — colotomic owns it); preset 1: k=6 on steps 0/2/6/8/10/13. Test asserts foundation never covers all four beats at any morph/preset/seed.
- [fact] Priority order `EUCLIDEAN_ORDER = [0,7,12,4,10,2,14,8,5,6,11,1,13,9,3,15]`: prefixes nest (raising Density only adds hits) and stay near-Euclidean for every k (max gap <= ceil(16/k)+1, min gap >= floor(16/k)-1; k=3 tresillo gaps 7/5/4, k=14 exact E(14,16) distribution). Exact E(k,16) per k was rejected because hits would relocate as k changes instead of morphing. k mapping linear rounded: preset 0 hit counts (colotomic/foundation/pair/key/shimmer) at Density 0.15/0.5/0.85 = (2,1,2,1,1)/(2,3,7,3,5)/(2,5,12,5,8); Density 0 leaves only the colotomic anchor.
- [fact] Morph commit is continuous: pattern materializes per step from the morph value (Density scaled by Irama, capped), so knob/CV changes take effect next step with no pattern reset; the knob smoothing/deadband in the controller already prevents flicker. Phrase breathing moved from threshold shifts to morph offsets: relaxation bar -12, fill bar -24 then +32 in its second half. Decoration extras beyond the Euclidean base join above morph thresholds: template/Irama ornament ghosts >= 160, subdivision ghosts >= 128, foundation fill pickup >= 96. Ghost flags now shape velocity only (key odd steps, shimmer all); accents: colotomic 0/8, foundation anchor + boundary hits, pair boundary hits, key anchor.
- [fact] Test adaptations (explicit): ghost-velocity example hits moved with rotations (key ghost step 13 = 41); generated-pattern test asserts rotated foundation/pair union instead of downbeat foundation; accent-hierarchy test compares colotomic 0 vs 8 and foundation half-bar vs offbeat, asserting no foundation on steps 0/4; colotomic reset test at Density 0 now expects anchor + boundary (2 events, was 1 — boundary voices survive Density); polymeter key-phase test filters flam ornaments out of the loop comparison. Replaced tests: threshold order -> morph nesting/never-four-on-the-floor, exact E(k,16) masks -> near-Euclidean gap bounds + nesting + k mapping.
- [fact] Demos (throwaway /tmp renderer, Metal, 120 BPM, Kotekan, Pocket 0.55, Scene full, macros as v3, peak-normalized -1 dBFS): `kotekan-euclid-density085-2026-12-18.wav` 8 bars, 18.00 s, pre-norm peak 0.0646 (-23.8 dBFS), RMS L 0.0449 / R 0.0404, 278 triggers incl. 20 ornaments (v3 was 247 — Density 0.85 now plays fuller since nothing thins), foundation main hits only on steps 1/5/8/11/13 plus 2 fill pickups on step 14, low-band share 41.4% (one-pole 120 Hz, v3 38.9%). `kotekan-euclid-sweep-2026-12-18.wav` 12 bars Density 0.15 -> 0.5 -> 0.85 every 4 bars, 26.00 s, peak 0.0558 (-25.1 dBFS), RMS L 0.0521 / R 0.0466, 252 triggers incl. 18 ornaments, per-section triggers 30 / 79 / 143.
- [fact] Tests: control 106 (144 groovebox, unchanged counts), DSP 104 passed/7 ignored + 2 doc. Clippy default `-D warnings` clean (control + dsp lib), groovebox warnings 24 (was 25), fmt clean, legacy + groovebox builds pass. ELF 119,904 / 122,880 (headroom 2,976; +352 — opt-level "z" lever not needed yet, still recorded). No hardware flashed. Hardware checks: Density morph feel across the knob (hit counts change in steps, not continuously), foundation syncopation vs colotomic anchor balance, sparse-end audibility, fill morph surge.

## Phrase lock + loop window batch (2026-12-18)
- [decision] Owner approved both features after liking the Euclidean density-morph groove ("気に入ったフレーズをロックする仕組み...ステップも狭めたりとか"). Panel: the STEREO button (unused in groovebox mode; legacy stereo-mode UI unchanged) — short tap toggles phrase lock; STEREO held + ARP tap cycles window steps 16/12/8/6/4; STEREO held + GROUP tap cycles window bars 4/2/1. Chords suppress the tap-toggle and the ARP/GROUP normal actions. LED: lock engage = all 8 on for 0.5 s, release = all off; window change = bar graph (lit = steps/2, or bars*2); standing indicators LED7 = locked, LED6 = window narrowed (pattern display now uses LEDs 0-5 only).
- [fact] Lock semantics (`PhraseLock` in `control/src/sequencer.rs`): capture freezes the Euclidean spec, Density/Scene/Irama at capture, template, and window; playback regenerates the cycle deterministically from phrase-local position, so cycles repeat exactly including ornaments (cycle-local hash) and articulation (state reset at cycle head). Pocket stays live (notes frozen, feel playable); macros/width live. Culture/scale switches keep the lock (frozen notes replay on new kit/scale; locked scene clamps to the new kit's scene count); template (ARP) and pattern (CHORD pot commit) changes unlock first; RS/NX gesture (Irama/Layakari) is inert while locked. Anchor: lock keeps the current cycle anchor, so the phrase just heard is the phrase that repeats; RESET re-anchors the cycle head.
- [fact] Window semantics (`LoopWindow`): position derives from steps elapsed since the anchor, so a 12-step window drifts against the 16-step click bar (3-against-4) by design; window changes commit at the next bar head and re-anchor. Unlocked narrowing recomputes the Euclidean distribution at the new width (per-width nested priority orders 12:[0,7,4,10,2,8,5,11,1,6,9,3], 8:[0,5,3,6,2,7,1,4], 6:[0,4,2,5,1,3], 4:[0,3,1,2]; role k_max scales proportionally; colotomic anchor at window head/half; accent contour stretches over the window; pair complementarity holds). Narrowing a locked phrase crops the exact fragment (step-range crop, phrase rotations included — pattern bits are NOT masked, rotation moves hits into the crop from outside); widening past the captured width/bars invents nothing (cycle keeps captured length until unlock). Bars window crops the phrase cycle to its first bars (2 = statement+relax, 1 = statement). Polymeter ignores the window entirely (per-voice loop lengths define its cycle); Broken/ColotomicCycle apply it (colotomic boundary periods scale 4/width/4*width). Foundation fill pickup sits at pattern_width-2 and only sounds inside the crop. Ornaments anticipate the next cycle position, so at a crop seam they adapt to the loop (main hits are exact).
- [fact] Persistence: GBST v3, 64-byte record (was 16). Header through offset 13 as v2 (byte 13 was reserved-zero, now packed window); lock block at 14..34 (density/scene/irama/template slot/packed window/spec roles/velocities); CRC-16/USB over [0..62). v2 records migrate (full window, no lock), v1 as before; corrupt lock fields decode as no lock, out-of-range packed window as full. A/B slots unchanged (sectors 2047/2045, record still fits one sector). Lock/window restore at startup (template/spec restored from lock). Settings writes keep the existing 10 s pacing.
- [fact] Size: the batch initially measured 124,180 bytes (1,300 over the 122,880 gate). `arplus-control` now builds at opt-level "z" in the firmware release profile (control is 1 kHz housekeeping, not the audio path; dsp stays opt-level 3): groovebox ELF 120,972 bytes, headroom 1,908. Legacy build passes.
- [fact] Demo `kotekan-lock-window-2026-12-18.wav` (throwaway /tmp renderer, Metal/slendro, 120 BPM, Kotekan, Pocket 0.55, Scene full, macros as v3, peak-normalized -1 dBFS): 31.50 s incl. 0.5 s lead + 1 s ring-out. Sections: A generative Density 0.85, 0.5-8.5 s, 143 triggers; lock; B locked Density 0.20, 8.5-16.5 s, 142 triggers; C locked Density 0.85, 16.5-24.5 s, 142 triggers, trigger list identical to B (voice/velocity/gate/offset per step — the lock invariance proof); unlock + window 12 steps/2 bars, D 24.5-30.5 s, 107 triggers over two 24-step cycles. Pre-norm peak 0.1193 (-18.5 dBFS), RMS L 0.0498 / R 0.0434, non-finite 0.
- [fact] Tests: control 113 (154 groovebox; was 106/144 — lock invariance across density/scene/irama sweep, window repeat/distribution/complementarity, locked crop exactness + widening no-op, bar-head commit/reset re-anchor, GBST v3 round-trip + v2 migration + corrupt-lock fallback, STEREO tap/chord/restore panel tests), DSP 104 passed/7 ignored + 2 doc (unchanged). Clippy default `-D warnings` clean, groovebox warnings 24, fmt clean, legacy + groovebox builds pass, size gate 120,972/122,880. No hardware flashed. Hardware checks: STEREO chord ergonomics (hold + tap), lock LED indicators vs pattern display, window drift feel against click, locked phrase across culture switch, power-cycle restore of lock/window.

## Sound-variation batch — per-kit physical character + fixed filter (2026-12-18)

Owner direction: kits differed only by table values on one engine, and
common macro response collapsed the differences. Each kit now has a
fixed `KitCharacter` (dsp/src/kit.rs): inharmonic stretch, frequency-
dependent damping, harmonic-series blend, mechanical noise, per-hit
jitter, tension pitch, pitch glide + velocity-glide, body amount/decay,
sympathy send, absolute decay scale, per-voice individuality spread
(fixed direction table; kotekan pair at opposite ends), per-kit macro
response ranges (Material/Strike travel, Decay macro range), and a
fixed per-kit lowpass (cutoff/Q, RBJ biquad per voice, coefficients
slewed; mechanical noise routed through it, thunk outside). Material/
CUTOFF remains the playable brightness axis on top of the fixed
filter. Ringing voices keep their struck character (ring-out rule).

- [fact] Character summary: Metal stretch 1.9 / damping 0.65 /
  sympathy 1.25 / decay 1.15, range [0.18,0.95] / filter 9 kHz Q0.7
  (clear, long, clangorous); Wood damping 1.7 / noise 2.0 / body 0.45 /
  decay 0.8, range [0,0.55] / 3.4 kHz Q1.1 (dry, tight); Taiko body 1.3,
  body-decay 1.5, tension 1.4, sympathy 0.55 / 2.6 kHz Q0.9 (dark mass,
  restrained sympathy); Skin tension 1.7, glide 1.3, velocity-glide 1.0,
  jitter 1.5 / 3.0 kHz Q1.35 (soft, singing, pitch moves with hand);
  Tabla harmonic 0.75, stretch 0.25, glide 1.35 / 6.8 kHz Q1.0
  (partials aligned, bayan glide largest).
- [fact] Measurements (host, demo macros, home tunings, vel 255):
  voice-0 decay-to--60dB Metal 1.12 s / Taiko 0.85 / Tabla 0.78 /
  Skin 0.65 / Wood 0.29 (before: 0.79/0.79/0.71/0.68/0.41). Voice-2
  spectral centroid (0.34 s window) vel 255: Tabla 1669 Hz / Metal
  1339 / Skin 1283 / Wood 1255 / Taiko 1026 (before: 2049-2311 Hz,
  ~13% spread; now ~63%). Solo peaks 0.040-0.092 across kits/voices.
  Worst case (max macros, 50 ms retrigger, Tune ends): Skin -8.2 dBFS,
  others -10.0..-10.4 dBFS, tails decay. External sustained worst
  0.40; burst audible (budget coefficient 65 -> 400, see percussion.rs).
- [fact] Tour render `kotekan-all-kits-v2-2026-12-18.wav` (same
  conditions as v1: 120 BPM, Kotekan, Pocket 0.55, Density 0.85,
  Scene full, 4 bars each Metal/Wood/Taiko/Skin/Tabla+Layakari):
  42.00 s, pre-norm peak 0.1001 (-20.0 dBFS), RMS L 0.0060 / R 0.0053
  pre-norm, 906 triggers. Low-band (<120 Hz, 1-pole method) share per
  section: Metal 37.8% / Wood 34.4% / Taiko 41.1% / Skin 37.0% /
  Tabla 47.7% — Taiko mass present without returning to the 61%
  boom; Tabla highest (bayan fundamental), watch on listening.
- [fact] Test adaptations with notes in code: modal/KS bound 14 ->
  15 dB (noise through filter), low-voice peak bound 0.032 -> 0.036
  and RMS 0.0042 -> 0.0050 (Metal longer ring). New tests assert
  character ordering and measured decay/brightness separation.
- [fact] Size: character tables + filter pushed ELF to 125,940
  (3,060 over gate) at dsp opt-level 3, 123,388 at "s". dsp now
  builds at opt-level "z" in the firmware release profile:
  groovebox ELF 117,268 bytes, headroom 5,612. Host bench
  (dsp/examples/bench, kit-6-active-voices): 1473 ns/sample at
  opt-level 3 vs 1774 ns/sample at "z" (~20% slower, still
  5.9x realtime on host). CPU headroom on hardware is NOT yet
  measured — confirm with idle-measuring before flashing.
  No hardware flashed.

### Params batch: Ombak / Rotation / Probability (2026-12-18)

Owner follow-up after the sound-variation batch: implement the
three recommended parameters as a separate batch.

- [fact] Panel fit: all ten pots are assigned, so no new knob.
  Base values live in persisted settings, edited in settings mode
  (TONE pot now five zones: PPQN / RS/NX / Ombak / Rotation /
  Probability; RESET short-press cycles; LED leftmost = item,
  right side = value index or rotation binary). Live play via the
  assignable CV: assignment list extended append-only
  (Ombak=8, Rotation=9, Probability=10; persisted indices 0..=7
  unchanged), same clamp(base + CV/5) convention. Defaults keep
  the previous sound: Ombak 0.25, Rotation 0, Probability 1.0.
  Spec undecided item 14 resolved: Ombak is independent, not
  Material-linked. Pair detune at Ombak 1.0 is +/-20 cents/voice.
- [fact] Rotation: extra Euclidean placement rotation in steps
  (0..=15, wraps modulo window width), added to every
  non-colotomic role's preset rotation in `build_pattern_window`.
  The colotomic anchor (steps 0 / half-window) never rotates — it
  is the gravity center. Density morph (hit counts) unchanged;
  odd rotation swaps which kotekan side carries more hits (parity
  split follows the rotated union). Live while phrase-locked,
  like Pocket: the frozen placement turns as a whole; locked
  crop can gain/lose hits at the crop edge. Polymeter: rotation
  shifts pattern phase, loop lengths unchanged.
- [fact] Probability: per-hit sounding probability 0..=255.
  Density decides which hits exist, Scene which voices are
  allowed, Probability whether an existing allowed hit speaks
  this cycle. Boundary and colotomic-anchor hits always speak
  (skeleton never drops; flam ornaments anticipating an anchor
  may still appear). Deterministic hash of (seed, absolute step,
  voice, subdivision): locked phrases vary cycle to cycle yet
  reproduce from the same start. Dropped hits do not update
  articulation/trend state; ornaments are suppressed when their
  main hit will be dropped. No offset changes, so no past
  scheduling is introduced.
- [fact] Persistence: GBST v4 (same 64 bytes; Ombak/Rotation/
  Probability base in reserved bytes 34..37). v3 records decode
  with parameter defaults (ombak 64, rotation 0, probability
  255); v2/v1 migration unchanged. Out-of-range rotation clamps
  to 15.
- [fact] Demo render `kotekan-params-2026-12-18.wav` (Metal,
  120 BPM, Kotekan, Pocket 0.55, Density 0.85, Scene full, demo
  macros; assignable CV drives each parameter): 34.00 s total,
  lead 0.5 s; 0.5-8.5 s Ombak sweep 0 -> 1 (143 triggers);
  8.5-16.5 s Rotation 0/4/8/12 steps, one bar each (142);
  16.5-32.5 s Probability 0.65 on a locked phrase, two 4-bar
  cycles (100 then 99 triggers vs 143 unthinned — same frozen
  phrase, different thinning); tail to 34 s. Pre-norm peak
  0.0897 (-20.9 dBFS), RMS L 0.0069 / R 0.0061 pre-norm,
  peak-normalized -1 dBFS in file, 484 triggers.
- [fact] Tests: sequencer rotation anchor/counts/complementarity/
  wrap + locked-live rotation & probability-0 skeleton +
  probability determinism/bounds/cycle variation; settings v4
  round-trip + v3 migration defaults; groovebox base+CV mapping
  for all three and settings-zone cycling/persistence. One
  existing test adapted: settings RS/NX selection now tone zone
  0.2-0.4 (was tone >= 0.5).
- [fact] Verification: control default 117 passed, groovebox 160
  passed, dsp 106 passed / 7 ignored + doc 2. Clippy default
  -D warnings clean (make clippy), groovebox clippy 24 warnings
  (advisory, unchanged), fmt clean, legacy + groovebox builds pass.
  Groovebox ELF 118,572 / 122,880, headroom 4,308 (+1,304 vs the
  sound-variation batch; no opt-level change needed). No hardware
  flashed. Hardware checks: settings-zone feel and LED reading,
  CV assignment cycling to the three new targets, Ombak audibility
  range, Rotation vs click gravity, Probability feel at 0.65,
  base-value persistence across power cycle.

## Prebuilt bin at repo root (2026-12-18)

- [fact] Owner asked for a Daisy Patch SM .bin at the project root to
  install on hardware. Built from c133f9d:
  `cargo +1.86.0 build --release --features idle-measuring,groovebox`
  in firmware/, then rust-objcopy -O binary (cargo-objcopy not
  installed on the build VM; rust-objcopy from llvm-tools is the same
  conversion `make flash-dfu-groovebox` performs via cargo objcopy).
  Features match `make flash-groovebox` (idle-measuring included so
  CPU headroom of the dsp opt-level "z" build can be checked on
  hardware; `make flash-dfu-groovebox` rebuilds without it).
- [fact] `kotekan-groovebox.bin`: 118,656 bytes (flash load sections
  118,652 = vector_table 664 + text 99,796 + rodata 17,984 + data
  208; gate 122,880, headroom 4,228). Initial SP 0x2000bad0, reset
  0x08000299. SHA-256
  71325d03365b560e1cf6a24bc1fd1994303c5d438447c85cdefcb1f090a365cd.
  Flash to 0x08000000 (DFU command in README). Plain `make flash`
  remains legacy firmware.
- [fact] Owner tried the bin in the Daisy Web Programmer
  (flash.daisy.audio) 2026-12-18 and got "This file appears to be
  an invalid Daisy binary." Diagnosis: the image is a valid
  internal-flash image (FLASH origin 0x08000000 in
  firmware/memory.x, reset vector 0x08000299, size within 128 KiB);
  the warning is the programmer's validation heuristic not matching
  this Rust/flip-link vector table (initial SP 0x2000bad0 in DTCM,
  below .bss by flip-link design, not top-of-DTCM 0x20020000 as in
  libDaisy images). The upstream arplus release binary triggers the
  same warning and its install notes say to ignore it and upload via
  File Upload. Correct path: ROM DFU mode (hold BOOT, tap RESET),
  File Upload tab, select "DFU in FS Mode", proceed past the
  warning. Not the Daisy Bootloader device/Bootloader tab: a
  QSPI/SRAM bootloader build would need the SRAM-aliased memory.x +
  set-vtor (see daisy examples/bootloader) AND a Save partition
  change, because Save rotation writes even sectors across the full
  8 MiB QSPI including the bootloader's reserved first 184 sectors
  (see the QSPI todo above). README flashing section updated.
  Hardware flash still unconfirmed at time of writing.

## Hardware boot failure fix (2026-12-18)

- [fact] Owner flashed the prebuilt bin via Daisy Web Programmer
  (DFU in FS Mode, warning ignored as documented; legacy arplus
  worked on the same unit): no panel LED, no sound, no clock
  reaction. LED preview should light without click, so the
  control task never got to write LEDs.
- [fact] Cause: audio DMA enqueue called set_kit/set_macros every
  millisecond unconditionally; update_routing recomputed the
  harmonic coupling matrix (30 pairs x 64 integer ratios, each
  logf+expf+sqrtf = 1,920 iterations) twice per ms, starving/
  panicking in the audio interrupt (priority 4) ahead of the
  control task (priority 3).
- [fact] Fix: setters skip routing when kit (pointer), tuning, or
  macros (1/2048 deadband, unstored so drift accumulates) are
  unchanged; idle/ringing flips latch routing_dirty in
  next_sample/trigger so mute-complete voices still adopt the
  current kit on next republication. Coupling matrix recomputes
  only when a voice pitch moved >=0.1%, and harmonic_coupling
  uses a precomputed 22-entry ratio table (one logf per pair,
  expf only within 240 cents). Percussion next_sample: tension
  smoothing coefficient and thunk envelope precomputed/recursive,
  gain sinf short-circuited at fade endpoints.
- [fact] Host bench (ignored test bench_republication_cost):
  unchanged republication 40 ns/call; changed routing
  15.4 us/call. Regression tests: unchanged republication skips
  routing, idle flip reroutes, coupling tracks tuning, audio
  bit-identical under republication.
- [fact] Tests: control 117, groovebox 160, dsp 110 passed /
  8 ignored + doc 2. Clippy -D warnings clean, fmt clean,
  legacy + groovebox builds pass. Groovebox-only load size
  119,452 (headroom 3,428); idle-measuring bin load 119,540.
- [fact] Rebuilt kotekan-groovebox.bin at repo root: 119,544
  bytes, features idle-measuring,groovebox, initial SP
  0x2000ba70, reset 0x08000299, SHA-256
  72db7c2a7a60fdcff8f2518eeb789b3746c22d0692feb78f29756b935fed4d18.
  Hardware retest pending: expect panel LED pattern preview at
  boot without click, USER LED blink, click into TRIG jack
  (PPQN 4 default).

## Hardware boot failure: real root cause + stack fix (2026-12-18, later)

- [fact] The routing-starvation diagnosis in the section above was
  wrong (that fix is kept; it was real CPU waste but not the boot
  failure). Read-only audit of the shipped ELF proved the actual
  cause: RTIC init frame `sub.w sp,#0x14200` (82,432 B + pushes =
  82,880 B measured) against a flip-link stack of only 47,728 B
  (initial SP 0x2000ba70; .bss 44,084 + .uninit 39,048 filled DTCM
  above the stack). SP landed ~0x1FFF76AC, below DTCM; the first
  push in System::init BusFaulted, exception stacking faulted too,
  silent lockup before any LED pin was configured. Owner had
  confirmed DFU in FS Mode and legacy arplus working on USB and
  eurorack power, so board/flashing were already ruled out.
- [fact] By-value giants in the init frame (opt-z non-overlapping
  slots): Option<GrooveboxAudio> 23,568 B, Controller 12,784 B,
  GrooveboxOutput ~4,929 B each (40 triggers x ~120 B, each
  embedding kit ptr + Tuning 56 B + MacroValues 24 B), and
  groovebox_output_queue Queue<_,8> 39,432 B in DTCM .bss
  shrinking the stack via flip-link. Secondary: DMA ISR frame
  15,384 B, EXTI0 dispatcher 11,048 B, apply_input_snapshot
  17,056 B; worst nesting 43,744 B vs the 47,728 B stack. Panic
  handler was bare udf, HardFault `b .` — silent.
- [fact] Fix: (1) TriggerSnapshot stored once per output tick
  (max 2 slots; macros/width constant per tick, kit/tuning change
  at most once at a bar-head commit), triggers carry a u8 index;
  ScheduledTrigger 32 B, GrooveboxOutput ~1.6 KB, compile-time
  size asserts (<=32 / <=2048). Audio side resolves the snapshot
  into PendingTrigger at enqueue, preserving ring-out semantics.
  (2) Controller, GrooveboxAudio, and all six SPSC queues moved
  to AXI SRAM (.sram) MaybeUninit statics; RTIC locals hold
  &'static mut / producer-consumer halves. DTCM .bss 44,084 ->
  148 B, .uninit 39,048 -> 2,696 B, stack 47,728 -> 128,016 B.
  (3) Field-by-field init_in_place constructors (KitEngine,
  Controller, GrooveboxController) behind #[inline(never)] init
  helpers in firmware main: at opt-z even SRAM-destined by-value
  construction summed into a 72,664 B init frame; sequential
  helpers + in-place fields brought the init path to 11,880 B
  (RTIC init 4,024 + largest helper init_controller 7,856;
  init_dsp 3,576). DMA1_STR1 3,976 B, EXTI0 4,352 B, largest task
  callee apply_input_snapshot 7,032 B, worst nesting 15,616 B.
  Legacy: stack 128,096 B, init path 10,672 B, nesting 4,744 B.
- [fact] Gate: hack/check_stack_frames.py parses llvm-objdump
  output (SP-depth simulation per function; note subw/addw
  encodings), reads initial SP from .vector_table, fails if init
  path or worst nesting exceeds 75% of stack. Wired as
  `make check-groovebox-stack` (+ firmware check-legacy-stack)
  and in CI. It fails on the pre-fix ELF (init 82,880 > 35,796)
  and passes now. Run it after touching init/task data sizes.
- [fact] Visibility: #[pre_init] (cortex-m-rt; RTIC 1.1.4 has no
  pre_init) lights USER LED PC7 via raw RCC/GPIOC registers
  (firmware/src/boot_led.rs) before RAM init; VersionIndicator
  takes over later, legacy gets the same brief boot LED. Panic =
  2-flash repeat, HardFault = 3-flash repeat, replacing
  panic-probe's udf (RTT panic message lost; defmt logs remain).
- [fact] Bins at repo root, groovebox-only main bin (no
  idle-measuring; build command in README, make flash-groovebox
  still enables it): kotekan-groovebox.bin 104,960 B, load size
  104,956 / 122,880 (headroom 17,924), SP 0x2001f410, SHA-256
  64515dc80e778838bd267f576f76a77a3ac4ff83a806d78d60552c47af5a3869.
  kotekan-diag-legacy.bin 68,576 B, SP 0x2001f460, SHA-256
  b31d780ec6b07401b79bb1e3866d0e6ccd52d81266d93dde9d4d4a7a8363e7ce.
  kotekan-diag-blink.bin 1,972 B (firmware bin target diag-blink,
  no audio/QSPI/RTIC, ~0.5 s USER LED blink at reset HSI clock),
  SP 0x2001fbc0, SHA-256
  e0be8f41dd4be7d454258c94f290412af7030e9227f9fc73e55559e889cf7929.
  Owner test order: diag-blink -> diag-legacy -> groovebox
  (README "Diagnostic images"). Expected groovebox behavior:
  USER LED on immediately at power-up, then version blink, panel
  LED pattern preview without click; click into TRIG (PPQN 4
  default) starts the sequencer.
- [fact] Verification: control 117, groovebox control 160, dsp
  110 passed / 8 ignored + doc 2. Clippy -D warnings clean
  (make clippy); groovebox clippy back to the 24 pre-existing
  arplus-control warnings. fmt clean. Legacy + groovebox +
  idle-measuring,groovebox + diag-blink builds pass; size gate
  and stack gate pass for groovebox and legacy. Hardware retest
  pending.

## Hardware round 3: loud beep, solid USER LED (2026-12-18)

- [fact] Owner flashed the stack-fix groovebox bin (104,960 B):
  USER LED solid on, panel LEDs none, knobs/switches/clock dead,
  stereo output continuous extremely loud beep/noise. Audio DMA
  evidently started (codec PCM3060 + SAI/DMA start only in
  audio_interface.spawn() near end of RTIC init), so init got
  past QSPI Save/settings load, controller/engine construction.
  QSPI/clock/calibration hang before spawn cannot explain DMA
  noise. Logic-panic audit found no smoking gun (groovebox paths
  guarded; init_in_place field-complete 12/12, 46/46, 22/22,
  5/5). Most consistent: audio ISR (priority 4) saturating /
  faulting after spawn, starving control (3) and version (1)
  tasks; fault_blink disabled interrupts leaving DMA looping
  the unzeroed NOLOAD TX buffer (.sram1_bss) at full scale.
  Fault blink delays were ~17 ms at 480 MHz, reading as solid.
- [fact] Host bench (opt-z): KitEngine idle 83 ms and ringing
  97 ms per audio-second; idle voices cost nearly as much as
  ringing because configure_idle cleared `rested`, so no idle
  fast path ever engaged. Fixes: Percussion idle fast path
  (rested + no thunk/noise queued -> exact silence, slew states
  snapped, excitation phase advanced), configure_idle preserves
  `rested`, cached sympathy send weights, dsp back to opt-level
  3 (size headroom existed), dsp_loop priority 4 -> 3 (equal to
  control; worst case dropout, never dead panel). Host idle
  after: ~10 ms per audio-second.
- [fact] Safety: hard output clamp +/-0.7 with NaN -> silence on
  every block (both variants), groovebox startup mute 0.25 s +
  0.25 s fade, panic/HardFault handlers stop DMA1 streams and
  SAI1 via raw registers before blinking (DMA1 0x4002_0000
  S0CR/S1CR EN bit; SAI1 0x4001_5800 CHA/CHB CR1 SAIEN bit 16),
  fault flashes slowed to ~100 ms. update_buffer no longer
  panics on DMA Err (spurious IRQ skips one clamped block).
- [fact] New bins: kotekan-groovebox.bin 109,592 B, SHA-256
  212a35aa98aebd19a40a5cd52bfb2150807b6006e10863eb1c25c79e46cd8935;
  kotekan-diag-muted.bin 109,448 B (groovebox,diag-muted: output
  hard-muted, control/LED/clock alive), SHA-256
  74f4d2670194ab841ce12753411d54826ec2968376858f9199f8cb1495b99cda.
  SP 0x2001f410 both. Load size 109,556 / 122,880.
- [fact] Retest: volume fully down first. Expected: USER LED on
  at power-up, version blink, panel pattern preview without
  click, silence for ~0.5 s then fade-in, click into TRIG
  (PPQN 4) starts sequencer. If panel still dead, try
  diag-muted to split audio vs control; note USER LED pattern
  (solid / 2-flash panic / 3-flash HardFault, now ~100 ms).
- [fact] CPU audit (disassembly) estimated steady-state process()
  alone at opt-z at 100-140% of the 321k-cycle block budget
  (ModalMode::tick outlined, 57 calls/sample; routing 65-90k
  cycles, run 2-3x on first enqueue; trigger 35-50k cycles,
  dominated by 256 expf+RNG noise samples; drain-all queue
  amplification; probe-injection feedback keeping voice 0
  excited when RX halves go stale). Additional mitigations in
  the same fix: queued outputs coalesce state application to
  the newest only, macro deadband 1/2048 -> 1/256,
  configure_idle tolerance-based cache, recursive mechanical
  noise envelope, external excitation suppressed for the first
  0.5 s until the probe detector locks.

- [fact] Hardware round 4 (2026-12-18): booted, clock in, no
  sound. Audit: pin mapping/polarity/PPQN defaults/settings
  decode/mute-fade all correct; two pulse-swallowing paths
  found — Debouncer<4> majority at 1 kHz needs ~3 ms high, and
  control_loop dequeue_last discarded snapshots containing a
  short pulse. Fix: raw gate edge latch OR-ed into next
  snapshot (gates.rs), control loop processes every queued
  snapshot, click pulse flashes LED 6 for 60 ticks
  (groovebox.rs, regression test). New bin 109,600 B SHA-256
  2c4cb3b3d993a4e0be5c8a46b72607ff68aeb834fb4b284db78cc667f81929aa. Load 109,596/122,880, stack gate OK.
  Owner procedure: TRIGGER jack (not button), PPQN 4 default
  = 16ths (PPQN 1 for quarter clock via settings), SIZE
  (density) up, STRINGS (scene) sweep, first pulse anchors
  bar head only, sound from second pulse; LED 6 flash per
  pulse proves reception.

- [fact] Hardware round 5 (2026-12-18): round-4 bin confirmed;
  panel alive without clock (LEDs all but top two = voice
  activity/preview, lock/window off), clock into TRIGGER froze
  panel + loud beep, clock into BURST INPUT sounded per pulse
  (audio-in external excitation, not clock). Jack map: TRIGGER
  = GATE_IN_2/PG14/gates[1], RS/NX = GATE_IN_1/PG13/gates[0],
  BURST = audio in L. Fixes: input task priority 2->4 (above
  audio/control 3), snapshot coalescing with gate OR, fail-safe
  ExternalExcitationGate (stable+transient+DC-block+0.5 gain),
  sympathy/external wake thresholds, modal slew + ring-buffer
  interpolation fast paths (host kit-6 1377->1086 ns/sample,
  legacy 223), max 8 trigger applications/block, clamp 0.5.
  New bin 109,688 B SHA-256 98aee7ae28e8d48663643b6604e92580dde582e38449a18c57f291f32c4d2c62. Load 109,684/122,880,
  stack gate OK. Hardware retest pending; turn volume down.

- [fact] Hardware round 6 (2026-12-18): IT SOUNDS on real
  hardware (trigger reacts, groove plays) but loud/distorted.
  Level audit: legacy reference is sigmoid overdrive at gain
  1/4 (strings sum near full scale, soft saturation); groovebox
  host peaks never reached the 0.5 hard clamp (worst case at
  95,586 Hz, all voices vel 255 every 25 ms, macros maxed,
  sustained external excitation: Metal peak 0.3921 RMS 0.0789,
  others 0.26-0.34), so distortion was dense-groove RMS into
  hot Eurorack outputs, not clamp engagement. Fix: MIX_GAIN
  1.35 -> 0.675 (-6 dB), kit-output rational soft limiter
  (knee 0.15, asymptote 0.25), firmware safety clamp softened
  (knee 0.35, asymptote 0.5, NaN silence/startup mute/panic
  DMA stop kept). After: worst peaks Metal 0.1815/RMS 0.0394,
  Wood 0.1276/0.0238, Taiko 0.1674/0.0388, Skin 0.1673/0.0349,
  Tabla 0.1657/0.0376; typical groove peak ~0.1 -> ~0.05.
  New test hardware_worst_case_peak_is_bounded asserts peak
  <= 0.25 for all kits. Burst-audibility threshold halved
  with the mix. Tests dsp 112, control 117, groovebox 161,
  clippy/fmt clean, load 109,716/122,880, stack gate OK.
  New bin 109,720 B SHA-256
  623074bd7f4f1873ed69284051f95b96c5bb303af8049a1e97ca21be9e94e2d4.
  Hardware retest pending; start with volume down, raise slowly.

- [fact] Hardware round 7 (2026-12-18): owner recording
  (15.5 s AAC) analyzed: peak 0.88, RMS 0.06, no clipping/DC;
  72% of energy in 500-1000 Hz, dominant ~758-770 Hz all
  through, autocorr lag 64 samples at 48 kHz (750 Hz) =
  128-frame DMA buffer repeat period at 95,586 Hz (747 Hz).
  Conclusion: audio ISR overrun repeating the DMA buffer,
  heard as beepy distortion; host renders have only ~9% in
  500-1000 Hz and ~55% below 250 Hz vs recording 8.5%.
  Kit engine host bench 1078 ns/sample vs legacy 225 (4.8x).
  Fix: engine at half rate 47,793 Hz + linear interpolation
  in firmware (trigger timing <=1 hw sample early, external
  input pair-averaged); low trim reference 160 Hz exponent
  0.75 floor 0.42, fundamental trim 0.55+0.45x, body scale
  floor 0.35, DC blocker 12->30 Hz, bus 110 Hz weight 0.65,
  BUS_SEND 0.6->0.95 and EXTERNAL_BASE_GAIN 0.08->0.16 to
  compensate sympathy/burst audibility; MIX_GAIN 0.675->0.78
  (owner: volume about right/slightly small), limiter
  0.16/0.28; mechanical noise halved length/level, direct
  excitation 0.04->0.015. Host groove (120 BPM dense pattern,
  demo macros): peak 0.076-0.109, RMS 0.0048-0.0084,
  <120 Hz share 13.9-18.8% (was 18.5-24.1%), max sample jump
  <=0.0118; worst case low share <=24.7%. New test
  hardware_low_band_is_bounded. Tests control 117, dsp 113,
  groovebox 161. Load 109,820/122,880, stack gate OK.
  New bin 109,824 B SHA-256 f8f6d6ac1264b3b08418f8af6b85cd6d0efcc51a12f92b5213eb3589a2e14e4f.
  Hardware retest pending: if beep persists, ask for a new
  recording; cannot verify CPU headroom without hardware.

- Hardware round 8 (2026-12-18): owner flashed round-7 bin;
  still distorted, now small volume. New recording analysis
  vs round 6: RMS 0.083 -> 0.044 (-5.5 dB, matches "small"),
  500-1000 Hz energy 72.1% -> 27.1%, lag-64 (750 Hz)
  autocorrelation 0.727 -> 0.253, loud consecutive-64-block
  repeat fraction (corr > 0.9) 54.8% -> 3.6%, <500 Hz energy
  now 53.9%, no clipping/DC (peak >1 is AAC/recorder
  overshoot, frac >0.99 ~1e-5). Verdict: half rate still
  occasionally overruns. Host bench kit6 1245 ns/sample vs
  legacy6 224 (5.5x); half rate ~2.8x legacy effective,
  quarter rate ~1.4x. Fix: engine at SAMPLE_RATE/4
  (23,896 Hz) + Catmull-Rom cubic upsampling (one engine
  sample latency), external excitation averaged over 4,
  MIX_GAIN 0.78 -> 1.15 (+3.4 dB), limiter 0.24/0.42,
  allpass slew fast path. Sympathy wake threshold raise
  (2e-6 -> 1e-5) was tried and reverted: it starved
  sympathy audibility tests. Six voices kept; 5-voice cut
  evaluated and not needed if quarter rate holds. Tests dsp
  113, groovebox control 161, clippy/fmt clean, load
  110,148/122,880, stack gate OK, legacy builds.
  New bin 110,152 B SHA-256 621848d5733c5bff3c1c53a4f8b58d50deba2efb4f6fd5edc724ae67aecb4d7f.
  Hardware retest + fresh recording requested; CPU headroom
  still only verifiable on hardware.

- Hardware round 9 (2026-12-18, pre-emptive; owner had not yet
  flashed round-8 bin and asked what else could be fixed first,
  including character). CPU profile: host bench kit-1 ~= kit-6
  (fixed overhead = sympathy waking all voices forever at
  inaudible level). Fixes: inaudible-voice sleep (envelope
  <1e-4 for 85 ms -> exact rest, idle_config preserved),
  whole-kit sleep (activity decayed in sleep branch — frozen
  activity was a real bug caught by sympathy test), zero-gain
  mode skip, sympathy-bus sleep, thunk recursive oscillator
  (was 2 sinf/sample), firmware trigger snapshot setter cache.
  Host sustained bench (retrigger all voices every 0.25 s, new
  bench case): kit6 748 ns/engine-sample; at quarter rate
  ~187 ns/hardware-sample vs legacy 225 = ~0.83x legacy.
  Character audit findings implemented: sr-compensated
  constants (burst alpha/length as contact seconds 0.12-0.60 ms
  with sin^2 attack ramp, direct white 0.015->0.006, mech-noise
  HP/length/tau, excitation_lp alpha, coefficient slews,
  allpass dispersion, delay slew), jitter up (pitch 5 cents),
  mode_ratio_offset scaled by (ratio-1) so fundamental is exact
  (was up to ~253 cents sharp of KS), mode weights
  [0.82,0.58,0.55,0.46,0.32,0.24], presence floor 0.3+0.7mat,
  Nyquist fade above ~0.27*sr, per-kit string_mix
  (Metal .28/Wood .35/Taiko .45/Skin .50/Tabla .55) + loop
  damping by material, shell body from size (ratios
  1/1.83/3.10, weights 1/.4/.18, peak 1.8, per-kit base Hz),
  sympathy bus ratios 2.02/3.97/6.13 weights .58/.40/.18 decay
  0.14 return 1.0, thunk uses thunk_level*1.7 tau 7 ms harm
  0.2 clamp 120-380, filters Metal 8000/.7 Wood 5200/.8 Taiko
  3400/.75 Skin 4600/.85 Tabla 6800/.8 + pitch tracking cap
  7800, kit damping/noise/body/sympathy retune, side LP 1.8kHz
  x0.7 delay 0.18ms, mix 1.25 knee/limit 0.30/0.48, firmware
  clamp 0.42/0.56, voice limiter identity below 0.25, burst
  rate compensation sqrt(ref/sr) cap 2 (solo quarter-rate peak
  Metal 0.043->0.086, Tabla 0.037->0.073 vs full-rate
  0.091/0.080). Test adaptations: solo peak bound 0.12->0.14,
  HF ordering assertion updated to new voicing. New test
  quarter_rate_worst_case_bounded_and_sleeps. Demos rendered
  with real controller+sequencer, quarter-rate engine + cubic
  upsample: ~/workspace/kotekan-all-kits-v3-2026-12-18.wav
  (42.00 s, peak 0.0344 pre-norm) and
  kotekan-groove-v4-2026-12-18.wav (18.50 s, peak 0.0299).
  Tests dsp 114+doc2, control 117, groovebox 161, clippy/fmt
  clean, load 112,500/122,880, stack gate OK (init 11,888,
  worst nesting 18,864), legacy builds. New bin 112,504 B
  SHA-256 f0f52acf5513e6c18c0531cbb9433f1b4a3546bd6bf7778c8986b5bba71b0c94. Hardware retest pending: volume down first;
  listen for beep/distortion gone, level, kit separation;
  fresh recording if distortion remains.

- Round 9 audit follow-up (same day): CPU + robustness child
  audits landed after the first round-9 commit. Implemented:
  apply_snapshot batch setter (routing at most once per
  snapshot; was up to 3x per trigger/block), routing_dirty only
  on actual personality/tuning/character flip, routing refresh
  moved into next_sample once per idle flip (unchanged
  republication bit-identical again), firmware RNG xorshift32
  seeded from HW RNG (HW RNG busy-waits DRDY per read, up to
  ~54 reads/strike in ISR), Random contract documented uniform
  [0,1) with bounded_normal converting to zero-mean and test
  doubles following it (host renders now match hardware
  exciter distribution), stale pending culture/scale cleared
  on immediate commit, uncredited_edges clamped to 64,
  Tuning::is_valid len guard. Deferred (recorded, not done):
  tick/pending queue capacity consistency, CV pending cancel,
  public LoopWindow/PhraseLock validation, trigger error
  atomicity, NaN control sanitization, pending queue head
  index, trigger configure cache, settled-flag slew skips.
  Tests dsp 114+doc2, groovebox 161, clippy/fmt clean, load
  113,148/122,880, stack OK, legacy builds. Bin 113,152 B
  SHA-256 23e790b748771a0b22d752d71e0497a8ffd19d3af7185f39be2baeea484530cf. Demos re-rendered after RNG contract change.

- Hardware round 10 (2026-12-18): owner flashed round-9 bin,
  reported it sounds very good and could be louder. Mix gain
  1.25 -> 1.875, kit limiter knee/limit 0.30/0.48 ->
  0.45/0.72, firmware safety limiter 0.42/0.56 -> 0.63/0.84
  (all x1.5, +3.5 dB, character/balance unchanged). Host
  worst-case peaks before/after: Metal 0.289/0.054 RMS ->
  0.433/0.082, Wood 0.249/0.031 -> 0.374/0.046, Taiko
  0.193/0.037 -> 0.290/0.056, Skin 0.155/0.031 ->
  0.232/0.047, Tabla 0.218/0.032 -> 0.328/0.047. Typical
  groove peaks (tour render 0.092, groove v4 0.064 pre-norm)
  scale to ~0.14/~0.10, still well below the knee. Level
  test bounds scaled x1.5. Tests dsp 114+doc2, control 117,
  groovebox 161, clippy/fmt clean, size/stack gates OK.
  Bin 113,152 B SHA-256 2edeadf2a698c3d01e2e6527285bac8241559db3f712f040fd1f95a83f100572.

- Hardware round 11 (2026-12-18): owner flashed round-10 bin,
  much better, wants more volume, slight distortion remains.
  Mix 1.875 -> 2.65, kit knee 0.45 -> 0.64 (x1.41, +3 dB);
  asymptotes capped at 0.90 (kit limit 0.72 -> 0.90, fw
  safety 0.63/0.84 -> 0.72/0.90) since x1.41 scaling would
  breach DAC full scale. Host worst case: Metal peak
  0.433 -> 0.613 RMS 0.082 -> 0.115 (below 0.64 knee),
  Wood 0.528/0.065, Taiko 0.409/0.079, Skin 0.328/0.066,
  Tabla 0.463/0.067. Dense-groove peaks 0.23-0.35,
  low120 13.4-18.6%, max_jump <= 0.037. Distortion root
  cause candidate found in code: per-voice cubic soft_limit
  discontinuous at 0.25 identity boundary (0.25 vs ~0.239
  cubic, ~4% step/crossing) -- replaced with C1 rational
  curve, same ceiling, continuity test added. Modal
  Nyquist fade squared. Output limiters were identity at
  typical/worst peaks, so they were not the distortion
  source. Catmull-Rom upsampling replaced with 4x polyphase
  windowed-sinc (audit: images -29..-14 dBc at 5-8 kHz;
  sinc ~-60 dBc, ~32 MAC/frame). Bin 113,344 B SHA-256
  44ba6d918a09ca82ce9469f8aacf39fd36bc9a1decd7ce3f9869088996255b99.

- Character peakiness + extreme width (2026-12-19): owner
  feedback voices too similar / no depth; width max should be
  extreme. VOICE_SPREAD expanded from (decay,material,body)
  to 12 axes (filter, resonance, body_freq, stretch, damping,
  noise, string, detune_cents, position) scaled by per-kit
  voice_spread (Metal 1.0, Wood 1.8, Taiko 1.5, Skin 1.9,
  Tabla 1.6); kotekan pair opposite on nearly every axis.
  Front-back depth: per-voice delay ring (0.05-0.70 ms) +
  level in pan gains; sleep checks delay tails. Kit tables
  peakier: filter Q Metal 1.25/Wood 1.8/Taiko 1.35/Skin 2.0/
  Tabla 1.45, cutoffs 8500/4200/2600/3800/5200, stretch
  2.35/0.55/0.70/0.38/0.18, damping 0.30/1.65/1.35/0.62/0.68,
  decay ranges widened, velocity-brightness widened, modal
  weights alternating [0.86,0.42,0.55,0.30,0.34,0.16], body
  weights [1,0.50,0.24] peak 1.95, BUS_RETURN_GAIN 1.15.
  Width curve: <=0.65 pan scale width/0.65 (1.0 at demo 0.65),
  side width*0.7 as before; above, pan scale 1+t^2*1.2 (pair
  hard-panned), side 0.455+t^2*1.1 (x3.4 at max), side/depth
  delays stretch; mid unchanged = mono-compatible. set_width
  deadband + routing dirty (pan gains width-scaled).
  Measurements (quarter rate, demo macros, solo vel 255):
  decay spread ratio per kit 4.83/3.71/3.62/4.17/4.23 ->
  6.00/5.50/4.39/6.86/6.40; kotekan-pair centroid ratio
  1.34/1.26/1.14/1.37/1.37 -> 1.19/1.78/1.62/2.46/2.28.
  Test adaptations: solo peak bound 0.30->0.34, Metal solo
  0.21->0.25, low RMS 0.0047->0.0052, worst peak 0.71->0.78
  (width-max side exaggeration, asymptote 0.90), max_jump
  0.042->0.050 (full-rate measure; hardware quarter+sinc),
  ghost ratio bound 0.36->0.40 (velocity brightness widened),
  tune test ratio-based (detune individuality). New test
  voices_are_individuals_and_width_max_is_extreme.
  Demos (real controller, quarter engine, -1 dBFS):
  kotekan-all-kits-v4-2026-12-19.wav (42 s, 907 triggers,
  peak 0.222), kotekan-groove-v5-2026-12-19.wav (18 s, 285
  triggers, peak 0.203), kotekan-width-sweep-2026-12-19.wav
  (26 s, width 0/0.5/1.0 per 4 bars, 432 triggers, peak
  0.323). Tests dsp 116+doc2, control 117, groovebox 161,
  clippy lib -D warnings clean (test-target clippy has
  pre-existing warnings), fmt clean, load 115,652/122,880
  headroom 7,228, stack gate OK, legacy builds. Bin 115,656 B
  SHA-256 d1e1e4795490f2e320e0f7d93cc90042d1f12308ad7f991966c5ca3c017079b7.
  Hardware retest pending: voice individuality/depth, width
  max extremity vs phaseyness, level/distortion unchanged.

## Advanced experimental batch (2026-12-19)
- Design/evaluation: docs/advanced-experimental.md (adopt
  Directed Sympathy/Ghost Memory/Tihai; integrate Living
  Tuning/Moire/Decay Cascade/Harmonic Collision later; defer
  Shadow Rhythm; reject Gravity/Debt/Chaos/Asymmetric Loop).
- INTERACTION: CvAssignment::Interaction appended (index 11);
  settings sixth TONE zone, options [0,64,128,166,204,255];
  GBST v5 byte 37, default 128, v4/v3 migrate to default;
  live = clamp(base + CV/5); feeds MacroValues::interaction
  and SequenceParameters::interaction. 0 = previous exact.
- Directed Sympathy: sympathy_affinity[6][6] learned at
  strike (co-ringing activity, decay 0.995/strike, rise
  0.18*ringing); effective coupling static*(1-0.35i+0.70i*a)
  clamp 1.2; send weights + return gate use effective;
  trigger-time O(36) only when i>0. Test: affinity learns,
  extremes (sympathy/decay/interaction max, 40 strikes)
  finite peak <1, coupling <=1.2.
- Ghost Memory: memory_heat[6] velocity-weighted (ghost 0.4,
  boundary excluded, cap 6), decay 0.97/step; probability
  factor 1+i*(0.25(1-h)-0.55h), h=heat/3 clamp; resets with
  articulation (locked cycle head/RESET). Test: thins vs
  plain at prob 200, deterministic, i=0 exact.
- Tihai: armed interaction>=96, width>=8; statement_len=
  width/4, 3 statements in final span, motif roles
  Key/Upper/Shimmer rotated per rep, ghost-memory tie-break,
  velocity density/rep scaled; landing structural accent
  vel 240 exactly cycle step 0 only if statements sounded
  (tihai_pending). Structural bypasses Probability, respects
  Scene, merges candidates. Test widths/bars
  (16,4)(12,4)(8,4)(16,1)(12,2) landing on head; disarmed
  at 95 adds nothing.
- QUANT audit: voice0 trigger -> quant_queue (audible sample,
  width step/4 clamp 10-25ms) -> quant_gate -> ControlOutput
  cv 5.0/0.0 -> DAC PIN_C10 f32_cv_to_u16. Host test
  quant_gate_pulses_on_voice_zero_hits passes. Fix: voice 0
  exempt from Probability/Ghost Memory (skeleton), so jack
  pulses whenever foundation speaks; sparse density = sparse
  pulses by design; +5V max may not trigger >5V-threshold
  modules. Manual updated with exact behavior.
- Demo kotekan-advanced-2026-12-19.wav 33.00s, 465 triggers,
  peak before norm 0.1997, sections 4 bars each:
  0-8s interaction 0, 8-16s 0.5, 16-24s 1.0+prob 200
  (memory thinning), 24-32s 1.0 (tihai landings), ring-out.
- Tests dsp 117 passed/8 ignored (release; debug suite very
  slow on shared CPU), control 119, groovebox 164, clippy
  dsp lib -D warnings clean, control 24 pre-existing
  warnings, fmt clean, load 118,444/122,880 headroom 4,436,
  stack gate OK (worst nesting 19,240). Bin 118,448 B
  SHA-256 cc04cd4db8c0dfc0cc0bf1a4978a0c9744a2007dcb80f2bb49c98779e3896753.
  Hardware listening pending: interaction sweep feel, tihai
  landing audibility, memory thinning over minutes, QUANT
  pulse on owner's receiving module.

## LED indication batch (2026-12-19)
- Owner feedback: lock/step-count state not readable on panel
  LEDs. Audit: LED 6 = click flash OR narrowed (steady vs
  flash indistinguishable when narrowed); template/switch/
  pending displays returned early and overwrote lock marker
  LED 7; window bar graph steps/2 vs bars*2 produced identical
  shapes (16 steps and 4 bars both all-lit) for 500 ms only;
  lock all-on/all-off 500 ms transient.
- Fix: overlay_state_markers() forces LED 7=locked,
  LED 6=narrowed XOR click_flash on template/switch/pending/
  activity displays (silhouette/binary now effectively LEDs
  0..6; settings mode unchanged, documented exception).
  Click inverts LED 6 60 ms. STEREO held = state readout
  alternating 700 ms steps page (bar 1..5 = 4/6/8/12/16,
  LED 5 off) / bars page (bar 1..3 = 1/2/4, LED 5 on);
  window chord forces its page 1.2 s + switch_display readout
  1.2 s; lock/unlock confirmation 1.2 s with markers.
  window_readout_leds() pure helper + tests
  led_state_readout_is_unambiguous,
  stereo_hold_shows_state_and_click_blinks_narrowed_marker_off.
- Quick-manual 4.4 legend rewritten as table; removed false
  generic long-press claim; click LED wording updated.
- Tests dsp 117+doc2 (release), control 119, groovebox 166,
  fmt clean, clippy control 24 pre-existing warnings, load
  118,768/122,880 headroom 4,112, stack gate OK (worst
  nesting 19,240), legacy builds. Bin 118,776 B
  SHA-256 3e2736d739526cc5a462c73b1adf71ae842a66ad466cbf6c6d678527bff5604a.
  Hardware check pending: hold-STEREO readout legibility,
  click blink-off while narrowed, markers during culture
  switch blink.
- LED orientation correction (owner, 2026-12-19): panel LEDs
  are a vertical column, not a row. Verified mapping:
  write_leds shifts leds[0] first -> QH/LED_8 = bottom;
  leds[7] -> QA/LED_1 = top (PCB D1 topmost .. D8
  bottommost). So lock marker (index 7) is the top LED,
  narrowed/click marker (index 6) second from top, voices
  bottom six (voice 1 bottom .. voice 6 upward). Mapping
  was already sensible; only wording was wrong (left/right).
  quick-manual 4.4, README, and code comments now use
  top/bottom. Docs/comments only, bin unchanged.
- Onset-noise batch + CI removal (owner, 2026-12-19):
  slight noise at sounding on hardware; GitHub Actions
  judged pointless and removed (.github/workflows/ci.yml
  deleted, local gates documented in DEVELOPMENT.md).
  Host A/B (same seed, mechanical noise on/off, quarter
  rate) ranked causes: (1) mechanical strike noise had NO
  attack ramp -- full envelope on sample 0, a 1-6 kHz
  front-loaded puff, level law sqrt(amplitude) making
  ghosts relatively noisier, and the step fed upsampler
  pre-ringing before the note; (2) exciter burst attack
  floor 2 samples at quarter rate replaying through the
  KS string as a tick one period later on high voices.
  Fixes in dsp/src/percussion.rs: mechanical layer ramps
  in sin^2 over ~0.35 ms, level 0.0065 -> 0.0040, clamp
  0.011 -> 0.0075, velocity law amplitude^0.75, HF shape
  0.8*(noise-lp)+0.35*lp; exciter attack floor 4 samples
  (already exceeded at full rate) with exact burst-energy
  compensation against the nominal ramp so solo level /
  sympathy send are preserved; direct component
  0.006 -> 0.004. Note: cutting string excitation weight
  1.9 -> 1.55 was tried and reverted (solo level and
  sympathy thresholds broke). Isolated-hit renders
  (5 kits x 6 voices, quarter rate): onset max-delta
  median 0.0760 -> 0.0509 (-33%), diff-RMS median
  0.0138 -> 0.0108. New regression test
  mechanical_noise_onset_is_ramped_not_a_step.
  Tests dsp 118+doc2 (release), groovebox 166, fmt/clippy
  clean, load 119,048/122,880 headroom 3,832, stack gate
  OK. Bin 119,056 B SHA-256
  e7ca94cc4a7b661c6524d8a7f1b121156ecc68732e83ea9a0f4f27cd69ac63cf.
  Hardware check pending: onset noise reduced, attack
  character preserved.
