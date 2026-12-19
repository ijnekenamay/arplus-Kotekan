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

> **Warning:** the previous prebuilt image (104,960 bytes, SHA-256
> `64515dc8…`) booted on hardware with a solid USER LED, dead panel,
> and **continuous full-scale noise on the stereo output** — turn
> mixer/headphone volume fully down before first power-up with any
> new image. The current image adds a hard output clamp, startup
> mute/fade, and fault handlers that stop the audio DMA before
> blinking, so a fault can no longer leave DMA looping the
> unzeroed TX buffer.

A prebuilt groovebox image for the Daisy Patch SM is committed at the
repository root: [`kotekan-groovebox.bin`](kotekan-groovebox.bin)
(118,776 bytes, built 2026-12-19 with the `groovebox` feature only;
SHA-256
`3e2736d739526cc5a462c73b1adf71ae842a66ad466cbf6c6d678527bff5604a`).
LED indication batch: the top two panel LEDs are reserved state
markers (top = locked, second from top = narrowed) surviving
transient displays, click pulses invert the second-from-top LED, and holding STEREO shows an alternating
steps/bars state readout (see docs/quick-manual.md 4.4).
Advanced batch: INTERACTION macro (assignable CV + settings
base, GBST v5) scaling Directed Sympathy (learned affinity
network), Ghost Memory (history-thinned probability), and
Tihai (3-statement landing on the cycle head); QUANT audit:
voice 0 exempt from probability/memory thinning so the jack
pulses reliably (0->+5 V, 10-25 ms, audible timing).
Hardware rounds 7-8: owner recordings showed DMA-buffer
repeats from audio ISR overrun (round 6: 72% of energy in
500-1000 Hz; round 7 half-rate engine: 27%, repeats mostly
but not fully gone). The kit engine now runs at quarter rate
(23,896 Hz) with Catmull-Rom cubic interpolation up to the
hardware rate, about 1.4x the legacy DSP cost.
Round 9 (pre-emptive, before flashing round 8): inaudible-voice
sleep (sympathy kept all six voices at full CPU cost; host
sustained kit6 748 ns/engine-sample, ~0.83x legacy per hardware
sample at quarter rate), sample-rate-compensated excitation/
noise/slew constants (quarter rate had silently retuned the
instrument), modal fundamental no longer detuned against the KS
string, shell body from instrument size not pitch, per-kit
string mix and filter retune, burst level rate compensation
(quarter rate measured 6-9 dB down), trigger snapshot setter
cache in the audio ISR. Demos: kotekan-all-kits-v3 /
kotekan-groove-v4 (2026-12-18, quarter-rate engine simulation).
Round 10: owner auditioned round 9 on hardware ("sounds good,
could be louder"), so mix gain, limiter knee/limit, and the
firmware safety limiter all scale x1.5 (+3.5 dB) together;
limiter character and low-end balance unchanged, host
worst-case peak 0.43 (Metal) still below the 0.45 knee.
Round 11: owner asked for still more level with slight
distortion remaining. Mix/knee scale x1.41 (+3 dB) to
2.65/0.64, asymptotes cap at 0.90 (kit and firmware safety
0.72/0.90) below DAC full scale; worst-case Metal peak
0.61 stays below the knee. Distortion hunt found the
per-voice cubic limiter discontinuous at its 0.25 identity
boundary (~4% downward step per crossing) -- replaced with
a C1 rational curve; modal Nyquist fade squared for less
quarter-rate alias harshness; Catmull-Rom upsampling
replaced with 4x polyphase windowed-sinc (images
-29..-14 dBc -> roughly -60 dBc).
Round 12 (character peakiness): owner feedback that the six
voices read as one sound at six pitches with no depth. Each
voice now has its own filter cutoff/resonance, shell size,
modal stretch/damping, excitation noise, string share, strike
position, pitch individuality (cents), and front-back depth
(sub-ms delay + level); kit characters are more extreme
(resonant fixed filters Q 1.25-2.0, wider stretch/damping/
noise/decay ranges, alternating modal partial emphasis).
Width knob: typical settings unchanged, top third is extreme
(hard edge panning, side level x3.4, stretched delays) while
the mid signal never changes, so mono stays compatible.
Demos: kotekan-all-kits-v4 / kotekan-groove-v5 /
kotekan-width-sweep (2026-12-19).
Flash it to internal flash at `0x08000000`, e.g. via DFU:
`dfu-util -a 0 -s 0x08000000:leave -D kotekan-groovebox.bin -d ,0483:df11`,
or rebuild and flash in one step with `make flash-groovebox` /
`make flash-dfu-groovebox`. (`make flash-groovebox` additionally
enables `idle-measuring` for CPU headroom checks over RTT; the
prebuilt bin is the clean groovebox build. To build the
idle-measuring variant as a bin:
`cd firmware && cargo +1.86.0 build --release --features idle-measuring,groovebox`,
then objcopy `target/thumbv7em-none-eabihf/release/main` to binary.)

On power-up the USER LED lights immediately (raw GPIO in
`pre_init`, before RTIC init), then the version blink takes over
and the panel LEDs show the pattern preview even without a click.
The sequencer itself needs an external click on the TRIGGER jack
(PPQN 4 = 16th notes by default; set PPQN 1 for a quarter-note
clock). Each received pulse flashes the second-from-top panel
LED briefly, so clock reception is visible before any sound. A USER LED stuck on means init died; repeating double
flash = panic, triple flash = HardFault.

Jack mapping (panel label -> Patch SM pin -> function):
TRIGGER -> GATE_IN_2 (PG14) -> sequencer click (PPQN);
RS/NX -> GATE_IN_1 (PG13) -> reset/next or gesture;
BURST INPUT -> audio in L -> external excitation (percussive
input only, fail-safe gated; it is not a clock input).
The panel LEDs form a vertical column: the bottom six are voice
activity / pattern preview (bottom = voice 1, upward to voice 6);
the top two are phrase-lock (top) and click-flash/window
(second from top) indicators.

With the Daisy Web Programmer (flash.daisy.audio), use the
**File Upload** tab and put the Patch SM into STM32 ROM DFU mode
(hold BOOT, press and release RESET, release BOOT), then select
**DFU in FS Mode** in the device picker. The programmer shows
"This file appears to be an invalid Daisy binary." for this image —
the same warning the upstream arplus release binary triggers. It is
a validation heuristic that does not expect this Rust/flip-link
image's vector table (initial SP `0x2001f410` in DTCM rather than
the top of DTCM, reset `0x08000299`); the image itself is a valid
internal-flash image, so proceed past the warning and flash it.
Do **not** flash it via the Daisy Bootloader device or the
Bootloader tab: this image is linked for internal flash
(`0x08000000`), not for QSPI/SRAM bootloader execution, and the
firmware uses the QSPI flash for settings/saves.

## Diagnostic images

Two diagnostic images are committed at the repository root, built
with the same toolchain/objcopy and the same memory layout. Flash
them the same way (internal flash `0x08000000`, DFU in FS Mode).
Test order when a board shows nothing:

1. [`kotekan-diag-blink.bin`](kotekan-diag-blink.bin) (1,972 bytes,
   SHA-256
   `e0be8f41dd4be7d454258c94f290412af7030e9227f9fc73e55559e889cf7929`):
   minimal USER LED blink (~0.5 s on/off), no audio/QSPI/RTIC.
   No blink = board, power, or flashing-path problem, not firmware.
2. [`kotekan-diag-legacy.bin`](kotekan-diag-legacy.bin) (68,576
   bytes, SHA-256
   `b31d780ec6b07401b79bb1e3866d0e6ccd52d81266d93dde9d4d4a7a8363e7ce`):
   the legacy arplus firmware. If blink works but this does not,
   suspect audio/QSPI/peripheral setup shared by both firmwares.
3. `kotekan-groovebox.bin` above. If legacy works but groovebox
   does not, the groovebox image is at fault; note the USER LED
   state (stuck on / double / triple flash) when reporting.
4. [`kotekan-diag-muted.bin`](kotekan-diag-muted.bin) (109,448
   bytes, SHA-256
   `74f4d2670194ab841ce12753411d54826ec2968376858f9199f8cb1495b99cda`):
   groovebox with audio output hard-muted (`diag-muted` feature),
   control/LED/clock alive. If the panel preview and clock work
   here but not in the normal image, the audio path is at fault;
   if the panel is still dead, control/init is at fault.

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
