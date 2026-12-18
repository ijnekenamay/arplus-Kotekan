# Kotekan

Alternative firmware for the [zlosynth arplus](https://zlosynth.com/arplus)
module: a 6-voice physical-modeling ethnic percussion groovebox. Instead of
the original quantizer/arpeggiator/string synthesizer, Kotekan turns the
module into a rhythm instrument built around complementary interlocking
(kotekan), colotomic cycle structure, and microtiming (Pocket).

<p align="center">
   <img src="modules.jpg" alt="Photo of the arplus module hardware" />
</p>

* 6 percussion voices: Karplus-Strong string + modal resonator bank + body,
  with sympathetic resonance between voices
* External click required: the sequencer runs only while a clock is present
  on TRIGGER (1/2/4/8/24 PPQN, persisted). No tap tempo, no internal clock
* Groove templates (straight, kotekan complementary splitting, colotomic
  cycle, ...), pattern presets, density thinning, mute scenes, Pocket
  microtiming with lookahead scheduling
* External audio input (BURST INPUT) as a custom excitation source
* QUANT. output: voice-1 trigger out
* Based around Electro-Smith's [Daisy Patch SM](https://www.electro-smith.com/daisy/patch-sm) platform
* Programmed in Rust

## Current state

All five culture kit vertical slices are implemented — Metal
(microtonal), Wood & Blip (Western, Phase 9), Taiko & Kane
(Japanese, Phase 10), Skin (Arab, Phase 11), and Tabla (Indian,
Phase 12, with the layakari subdivision gesture) — with the
sequencer/clock engine, settings menu, and persistence. GROUP
culture-sphere linkage (kit + scale group switching together) and
the Phase 7 tuning connection (`scale_degree`, 33 scales
including slendro/pelog approximations) are implemented. See the
roadmap and status annotations
in [docs/groovebox-spec.md](docs/groovebox-spec.md) (§12) and the interim
review in [docs/review-2026-12-18.md](docs/review-2026-12-18.md).

The original arplus firmware is still in the tree and builds when the
`groovebox` Cargo feature is off.

## Build, test, flash

See [DEVELOPMENT.md](DEVELOPMENT.md). In short:

```sh
make test-groovebox        # groovebox control tests
make check-groovebox-size  # groovebox build + 120 KiB flash load gate
make flash-groovebox       # flash groovebox firmware via ST-Link
make flash-dfu-groovebox   # flash groovebox firmware via DFU
```

> **Warning:** plain `make flash` / `make flash-dfu` write the **legacy**
> arplus firmware, not Kotekan.

A prebuilt groovebox image for the Daisy Patch SM is committed at the
repository root: [`kotekan-groovebox.bin`](kotekan-groovebox.bin)
(118,656 bytes, built 2026-12-18 from `c133f9d` with features
`idle-measuring,groovebox` — the same feature set as
`make flash-groovebox`, so CPU idle headroom can be checked on
hardware; SHA-256
`71325d03365b560e1cf6a24bc1fd1994303c5d438447c85cdefcb1f090a365cd`).
Flash it to internal flash at `0x08000000`, e.g. via DFU:
`dfu-util -a 0 -s 0x08000000:leave -D kotekan-groovebox.bin -d ,0483:df11`,
or rebuild and flash in one step with `make flash-groovebox` /
`make flash-dfu-groovebox` (the DFU target rebuilds without
`idle-measuring`).

With the Daisy Web Programmer (flash.daisy.audio), use the
**File Upload** tab and put the Patch SM into STM32 ROM DFU mode
(hold BOOT, press and release RESET, release BOOT), then select
**DFU in FS Mode** in the device picker. The programmer shows
"This file appears to be an invalid Daisy binary." for this image —
the same warning the upstream arplus release binary triggers. It is
a validation heuristic that does not expect this Rust/flip-link
image's vector table (initial SP `0x2000bad0` in DTCM rather than
the top of DTCM, reset `0x08000299`); the image itself is a valid
internal-flash image, so proceed past the warning and flash it.
Do **not** flash it via the Daisy Bootloader device or the
Bootloader tab: this image is linked for internal flash
(`0x08000000`), not for QSPI/SRAM bootloader execution, and the
firmware uses the QSPI flash for settings/saves.

Documentation: [specification](docs/groovebox-spec.md) (Japanese),
[quick manual](docs/quick-manual.md) (Japanese, draft),
[agent notes](docs/AGENT_NOTES.md),
[hardware checklist](docs/HW_CHECKLIST.md),
[repository map](docs/REPO_MAP.md).

# License

Software of Kotekan is distributed under the terms of the General Public
License version 3 or later. See [LICENSE-SOFTWARE](LICENSE-SOFTWARE) for
details.

Schematics and PCB layout are distributed under the terms of Creative Commons
BY-SA. See [LICENSE-HARDWARE](LICENSE-HARDWARE) for details.

The manual is also distributed under the terms of Creative Commons BY-SA. See
[LICENSE-MANUAL](LICENSE-MANUAL) for details.

See [NOTICE](NOTICE) for attribution of the upstream arplus project this
firmware is derived from.

# Derivative work

This project is open-source. As long as you comply with the license, you're
free to study the code, copy it, modify it, build your own module, and even
sell it.

However, if you choose to sell your own build, please do not use the name
"Zlosynth" on the panel, and clearly state in the description that it is
a clone.

# Changelog

Read the [CHANGELOG.md](CHANGELOG.md) to learn about changes introduced in each
release.

# Versioning

See [VERSIONING.md](VERSIONING.md) to find detailed information about versioning
of the project and compatability between its software and hardware.

# Development

See [DEVELOPMENT.md](DEVELOPMENT.md) to find some basic commands to interact
with the project. To learn more, read the code. A good place to start would be
[firmware/src/main.rs](firmware/src/main.rs),
[control/src/groovebox.rs](control/src/groovebox.rs), and
[dsp/src/kit.rs](dsp/src/kit.rs).
