# Repository map

Two firmwares share this tree: the **Kotekan groovebox** (Cargo feature
`groovebox`) and the **legacy arplus** firmware (feature off). History of
how it got here: `docs/AGENT_NOTES.md`; design intent:
`docs/groovebox-spec.md`; interim review: `docs/review-2026-12-18.md`.

## Commands
- No root Cargo workspace; `control/`, `dsp/`, and `firmware/` are separate
  crates (`firmware/` is a workspace with the `kit-profiler` member).
  Rust is pinned to 1.86.0 (`rust-version = "1.86"` in every manifest;
  proptest is pinned `=1.11.0` in dsp because 1.12 needs Rust 1.88).
- `make` runs format, clippy (`-D warnings`, default features), and tests.
  `make check-format` checks formatting without rewriting files.
- Host tests: root `make test` (control + dsp, default features) and
  `make test-groovebox` (control with the groovebox feature — the
  sequencer/clock/settings tests live there). `SLOW=yes make test`
  selects ignored DSP tests in release mode.
- Firmware target is `thumbv7em-none-eabihf` (`firmware/.cargo/config.toml`).
  Build without writing hardware: `make build-firmware` (legacy) or
  `make build-groovebox` (groovebox).
- `make check-groovebox-size` builds the groovebox image and enforces the
  120 KiB flash load gate (`.vector_table + .text + .rodata + .data`
  ≤ 122,880 bytes). CI runs the same gate plus groovebox tests/clippy.
- Flashing: `make flash` / `make flash-dfu` write the **legacy** firmware;
  `make flash-groovebox` / `make flash-dfu-groovebox` write the groovebox
  firmware. `make bloat` / `make bloat-groovebox` show size breakdowns.
  `make diagnostics` is a hardware test. See DEVELOPMENT.md.

## Crates and dependencies
- `dsp` (`arplus-dsp`, `no_std`): audio DSP. Legacy path: `Dsp` in
  `dsp/src/lib.rs`, `KarplusStrong` in `dsp/src/karplus_strong.rs`.
  Groovebox path: `Percussion<const MODES>` in `dsp/src/percussion.rs`
  (KS string + modal bank + body, gate hand-mute, external excitation),
  `KitEngine<const MODES>` / `METAL_KIT` / `MacroValues` in
  `dsp/src/kit.rs` (six voices, sympathy bus), `ClampF32` in
  `dsp/src/math.rs`. Host renderer `dsp/examples/render.rs`, benchmark
  `dsp/examples/bench.rs`, `Metrics` in `dsp/src/metrics.rs` (tests /
  `offline` feature).
- `control` (`arplus-control`, `no_std`): input interpretation,
  parameters, arpeggiator, scales, display, save data. Groovebox logic:
  `clock::ClockEngine` (`control/src/clock.rs`, click-driven, PPQN,
  lookahead `poll_ahead`), `sequencer::Sequencer`
  (`control/src/sequencer.rs`, templates/Density/Scene/Pocket/Irama),
  `GrooveboxController` (`control/src/groovebox.rs`, pot mapping, gate
  policy, settings input), settings record
  (`control/src/groovebox_settings.rs`, GBST v2), save codec
  (`control/src/save.rs`, Save v2 + v1 migration). The `groovebox`
  feature gates the groovebox controller path; legacy `Controller` in
  `control/src/lib.rs` remains linked in both builds.
- `firmware` (`arplus-firmware`, `no_std`, RTIC/STM32H750): board setup,
  I/O sampling, scheduling, audio DMA, flash writes. Depends on both
  `control` and `dsp`; task entry points in `firmware/src/main.rs`.
  `firmware/kit-profiler` is a standalone DSP load profiler binary.
- Dependency path: `firmware -> control -> dsp`; `firmware -> dsp`.
  `hack/` contains scripts, not a crate. `hardware/` and `manual/` are
  the upstream arplus PCB/manual sources.

## Audio and control loops
- Control timing derives from the audio sample counter (single time
  source, batch 2): the DMA task publishes a sample cursor, the 1 kHz
  control task passes it into the controller, and triggers are scheduled
  ahead by the Pocket grid delay (lookahead) with absolute sample
  timestamps.
- The sequencer is click-driven: without external clock pulses on
  TRIGGER nothing runs (no tap tempo / internal clock since batch 6.6).
  RESET short press re-anchors the bar head at the next pulse; RESET
  long press (1 s) enters/exits the settings menu (PPQN, RS/NX mode).
- `input_collection_loop` runs every 1 ms; CVs/gates each tick, buttons
  and the pot mux every fourth tick (each muxed pot every 32 ms).
- Sample rate is `47_793 * 2` Hz (`firmware/src/audio.rs`); audio blocks
  are 64 frames. QUANT outputs the voice-1 trigger aligned to the
  audible hit; BURST INPUT excites voice 1.

## Persistence
- Legacy parameters + calibration: Save v2 record (explicit codec,
  header-covering CRC-16/USB, field validation) in even QSPI sectors,
  rotating; v1 records are read and migrated on first save
  (`control/src/save.rs`, `firmware/src/flash_memory.rs`).
- Groovebox settings (RS/NX mode, PPQN): GBST v2 record in A/B slots at
  QSPI sectors 2047/2045, newest-valid wins
  (`control/src/groovebox_settings.rs`).
- Writes are deferred on a 10-second pacing loop; change a setting and
  wait ~10 s before powering off.
