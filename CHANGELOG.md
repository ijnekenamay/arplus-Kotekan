# Changelog

All notable changes to this project will be documented in this file. See
[VERSIONING.md](VERSIONING.md) for more information about versioning and
backwards compatibility.

## Unreleased

* Kotekan: onset-noise batch + CI removal (2026-12-19) —
  owner reported slight noise at sounding on hardware and
  asked to stop GitHub Actions (workflow deleted; local
  gates documented in DEVELOPMENT.md). The mechanical
  strike-noise layer had no attack ramp (full envelope on
  sample 0, a front-loaded 1-6 kHz puff whose step also
  fed upsampler pre-ringing); it now ramps in over
  ~0.35 ms, sits ~4 dB lower, and follows amplitude^0.75
  so ghosts are not relatively noisier. The exciter burst
  attack floor is 4 samples (quarter-rate tick through the
  KS string on high voices) with exact burst-energy
  compensation. Isolated-hit onset max-delta median
  -33% on host renders. Load 119,048/122,880 (headroom
  3,832), stack gate OK. New `kotekan-groovebox.bin`
  (119,056 bytes).

* Kotekan: LED indication batch (2026-12-19) — owner feedback:
  lock/window state was not readable from the panel LEDs
  (LED 6 doubled as click flash and narrowed marker, transient
  displays overwrote the lock marker, steps/bars bar graphs
  were identical shapes shown for 0.5 s). Now LEDs 6/7 are
  reserved markers (narrowed/locked) overlaid on every
  non-settings display; a click pulse inverts LED 6 for 60 ms
  (flash on when full, blink off when narrowed). Holding
  STEREO shows an on-demand state readout alternating every
  700 ms: steps page (bar 1-5 for widths 4/6/8/12/16, LED 5
  off) and bars page (bar 1-3 for 1/2/4 bars, LED 5 on);
  window chords force their page and show the readout for
  1.2 s; lock/unlock confirmation also 1.2 s with markers
  preserved. Quick-manual LED legend rewritten. Load
  118,768/122,880 (headroom 4,112), stack gate OK. New
  `kotekan-groovebox.bin` (118,776 bytes).

* Kotekan: advanced experimental batch (2026-12-19) — owner
  memo evaluated in `docs/advanced-experimental.md`
  (adopt/integrate/reject). INTERACTION macro (assignable CV
  appended after Probability; settings sixth TONE zone;
  persisted GBST v5 byte 37, default 128, v4 migrates to
  default; 0 = previous behavior exactly) scales: Directed
  Sympathy (affinity matrix learned from co-ringing strikes,
  effective coupling = static x bounded [0.65, 1.35] factor,
  clamp 1.2), Ghost Memory (per-voice heat thins hot voices
  via Probability, neglected recover; resets at locked cycle
  head), Tihai Engine (armed INTERACTION >= 96; 3 statements
  in final cycle span, landing hit exactly on cycle head,
  structural priority, scene-respecting). QUANT audit: path
  verified end-to-end (voice 0 -> 0/+5 V DAC pulse, step/4
  clamped 10-25 ms, audible timing); voice 0 now exempt from
  Probability/Ghost Memory thinning so the jack pulses
  whenever the foundation speaks. Load 118,444/122,880
  (headroom 4,436), stack gate OK. New
  `kotekan-groovebox.bin` (118,448 bytes).

* Kotekan: character peakiness + extreme width (2026-12-19) —
  owner feedback: voices too similar, no depth. Per-voice
  spread now covers filter cutoff/resonance, shell size, modal
  stretch/damping, excitation noise, string share, strike
  position, and pitch individuality; front-back depth via
  per-voice sub-ms delay + level. Kit characters pushed
  peakier (fixed filter Q 1.25-2.0 with per-voice resonance
  spread, wider stretch/damping/noise/decay/velocity-brightness
  ranges, alternating modal partial emphasis, stronger body
  modes). Width knob top third is extreme (edge panning, side
  x3.4, stretched delays); <=0.65 unchanged, mono-compatible.
  New `kotekan-groovebox.bin` (115,656 bytes).

* Kotekan: hardware round 11 gain/distortion — owner asked
  for still more level, slight distortion remaining. Mix
  gain 1.875 -> 2.65 and kit limiter knee 0.45 -> 0.64
  (x1.41, +3 dB); asymptotes cap at 0.90 instead of scaling
  past DAC full scale (kit limit 0.72 -> 0.90, firmware
  safety 0.63/0.84 -> 0.72/0.90). Host worst case: Metal
  peak 0.433 -> 0.613, RMS 0.082 -> 0.115, still below the
  knee; dense-groove peaks 0.23-0.35, low-band share
  13-19%. Distortion: per-voice cubic limiter was
  discontinuous at its 0.25 identity boundary (identity
  0.25 vs cubic ~0.239 just above, a ~4% step per crossing)
  — replaced with a C1 rational curve to the same ceiling,
  with a continuity/monotonicity regression test. Modal
  Nyquist fade squared (stronger suppression of partials in
  the 6.5-10 kHz fade band at quarter rate). Level-test
  bounds scaled x1.41. Catmull-Rom upsampling replaced
  with 4x polyphase windowed-sinc (16 taps/phase, images
  roughly -60 dBc vs -29..-14 dBc). New
  `kotekan-groovebox.bin` (113,344 bytes).

* Kotekan: hardware round 10 gain-up — owner auditioned the
  round-9 bin on hardware and asked for more level. Mix gain,
  kit limiter knee/limit (0.30/0.48 -> 0.45/0.72), and the
  firmware safety limiter (0.42/0.56 -> 0.63/0.84) all scale
  x1.5 (+3.5 dB) together, preserving limiter character,
  typical-groove-below-knee behavior, and low-end balance.
  Host worst case (all voices full velocity every 25 ms,
  macros maxed, sustained external excitation): Metal peak
  0.289 -> 0.433, RMS 0.054 -> 0.082; other kits peak
  0.23-0.37. Level-test bounds scaled x1.5 accordingly.

* Kotekan: hardware round 9 (pre-emptive; round-8 bin not yet
  flashed) — CPU: inaudible-voice sleep + whole-kit exact
  silence, zero-gain mode skip, bus sleep, thunk recursive
  oscillator, trigger snapshot setter cache; host sustained
  kit6 748 ns/engine-sample (~0.83x legacy per hardware sample
  at quarter rate, was ~1.4x). Character: sample-rate-
  compensated burst/noise/string-feed/slew/dispersion constants
  (quarter rate had retuned corners 4x), contact-time burst with
  attack ramp, modal fundamental detune fix (was up to ~253
  cents sharp of the KS string), mode weights/presence/Nyquist
  fade, per-kit string mix + loop damping, shell body from
  size not pitch, sympathy bus trim/detune, thunk velocity
  level, per-kit filter retune + pitch tracking, side-signal
  lowpass, limiter/mix rebalance, burst rate compensation
  (quarter rate measured 6-9 dB down solo). Robustness:
  quarter-rate worst-case test (retrigger flood + external +
  culture switch, bounded, tail sleeps to exact silence).
  New `kotekan-groovebox.bin` (113,152 bytes).

* Kotekan: hardware round 8 — round-7 bin still distorted and
  now small. New owner recording vs round 6: DMA repeats mostly
  gone (500-1000 Hz energy 72% -> 27%, lag-64 autocorrelation
  0.73 -> 0.25, loud-block repeat fraction 55% -> 3.6%) but
  still present, so half rate remains too heavy with all six
  voices sympathy-woken plus control/input (host kit6/legacy6
  = 5.5x; half rate still ~2.8x legacy). Fix: kit engine at
  quarter rate (23,896 Hz, ~1.4x legacy) with Catmull-Rom cubic
  interpolation to the hardware rate (kit lowpass <= 9 kHz is
  under the 11.9 kHz engine Nyquist); mix restored up
  (0.78 -> 1.15, +3.4 dB) with limiter knee/ceiling
  0.24/0.42. Six voices kept (owner's 5-voice idea evaluated:
  roles are structural; rate cut is the bigger lever). New
  `kotekan-groovebox.bin` (110,152 bytes).

* Kotekan: hardware round 7 — owner recording analysis: ~750 Hz
  periodicity dominating (72% of energy in 500-1000 Hz, autocorr
  lag 64 at 48 kHz) = whole 128-frame DMA buffer repeating from
  audio ISR overrun at 95,586 Hz (kit engine ~4.8x legacy DSP
  cost on host bench), heard as beepy/cheap distortion; lows in
  the recording were only ~8.5% of energy (host renders ~55%),
  so the beep, not low level, was the defect. Fix: kit engine
  runs at half rate (47,793 Hz) with linear interpolation to the
  hardware rate; deeper low-register trim (reference 110->160 Hz,
  55 Hz trim 0.71->0.45, fundamental/body scaling, 30 Hz output
  high-pass, 110 Hz sympathy-bus mode weight 1.0->0.65);
  overall mix slightly up (0.675->0.78, owner volume was about
  right/slightly small) and limiter knee/ceiling raised
  (0.15/0.25 -> 0.16/0.28) to reduce waveshaping; mechanical
  noise and direct excitation softened. New
  `kotekan-groovebox.bin` (109,824 bytes).

* Kotekan: hardware round 6 — first real sound on hardware
  (trigger reacts, groove plays) but loud and distorted.
  Gain staging fix: kit mix gain halved 1.35 -> 0.675 (-6 dB),
  rational soft limiter at the kit output (identity below
  0.15, asymptote 0.25) instead of the hard clamp, and the
  firmware safety clamp softened the same way (knee 0.35,
  asymptote 0.5; NaN still silences, startup mute/fade and
  panic DMA stop unchanged). Measured at 95,586 Hz, all
  voices full velocity every 25 ms, macros maxed, sustained
  external excitation: worst peak 0.39 -> 0.18, RMS
  0.079 -> 0.039 (Metal; other kits lower), asserted by a
  new hardware worst-case test. New `kotekan-groovebox.bin`
  (109,720 bytes).

* Kotekan: hardware round 5 — with the round-4 image the panel
  was alive without clock, but inserting clock froze it with a
  loud beep; clock into BURST INPUT sounded per pulse (external
  excitation path alive, BURST is audio in, not a clock input).
  Fixes: input sampling task raised above audio/control so pots/
  buttons/clock can never starve; queued input snapshots are
  coalesced (newest pots/buttons/CVs, gate levels OR-ed) instead
  of running the controller up to 8x per tick; BURST excitation
  is fail-safe gated (stable patched detection + transient level
  + DC block + reduced gain) so probe normalling / sustained
  levels cannot ring voice 0 as a beep; sympathy/external
  injection no longer wakes rested voices below audibility;
  modal coefficient slew and delay interpolation fast paths
  (host kit-6 bench ~1377 -> ~1086 ns/sample); at most 8 trigger
  applications per audio block; output clamp tightened to 0.5.
  New `kotekan-groovebox.bin` (109,688 bytes).

* Kotekan: hardware round 4 — firmware booted but clock input
  produced no sound. Short Eurorack trigger pulses (1-2 ms) were
  swallowed twice over: the 4-sample majority gate debouncer at
  1 kHz needs ~3 ms of high, and the control loop consumed only
  the latest input snapshot, discarding a pulse that rose and
  fell between ticks. Gate raw edges are now latched into the
  next snapshot and every queued snapshot is processed. Each
  TRIGGER pulse also flashes the second-from-right panel LED
  for ~60 ms as a clock-reception diagnostic. New
  `kotekan-groovebox.bin` (109,600 bytes).

* Kotekan: hardware round 3 — the stack-fix image booted with a
  solid USER LED, dead panel, and continuous full-scale output
  noise. Audio ISR saturation/fault after DMA start starved
  control/version tasks and left DMA looping the unzeroed TX
  buffer. Fixes: idle-voice fast path in the DSP (idle engine
  host cost 83 -> ~10 ms per audio-second; `configure_idle` no
  longer clears `rested`), cached sympathy send weights, dsp
  back to opt-level 3, audio task priority equal to control
  (dropout instead of dead panel), hard output clamp and
  startup mute/fade, panic/HardFault handlers stop DMA/SAI
  before blinking (~100 ms flashes), DMA error no longer
  panics. New `kotekan-groovebox.bin` (109,592 bytes) and
  diagnostic `kotekan-diag-muted.bin` (output hard-muted,
  control/LED/clock alive) at the repository root. Turn volume
  fully down before first power-up with any new image.

* Kotekan: fix first-hardware-boot failure (no LED/sound/clock).
  Root cause was stack overflow in RTIC init: the init frame was
  82,880 bytes against a 47,728-byte flip-link stack, so the first
  push faulted below DTCM and the board lockuped silently before
  any LED pin was configured. Large objects (Controller,
  GrooveboxAudio/KitEngine) and all SPSC queues now live in AXI
  SRAM statics constructed in place field-by-field
  (`init_in_place`); trigger kit/tuning/macro snapshots are stored
  once per output tick instead of per trigger
  (`ScheduledTrigger` ~120 -> 32 bytes, `GrooveboxOutput`
  ~4.9 KB -> ~1.6 KB, compile-time size asserts). Measured after
  the fix (hack/check_stack_frames.py, gated in CI via
  `make check-groovebox-stack`): stack 128,016 bytes, init path
  11,880, worst task nesting 15,616. USER LED now lights in
  `pre_init` via raw GPIO; panic/HardFault blink it (2/3 flashes)
  instead of halting silently. Prebuilt `kotekan-groovebox.bin`
  rebuilt groovebox-only (104,960 bytes; idle-measuring is a
  separate build, see README), plus diagnostic images
  `kotekan-diag-blink.bin` and `kotekan-diag-legacy.bin` at the
  repository root. The earlier same-day routing-republication fix
  (unchanged kit/tuning/macro republication no longer re-runs
  routing in the audio interrupt; coupling matrix recomputes only
  when voice pitches move) is kept.

* Kotekan: prebuilt Daisy Patch SM image `kotekan-groovebox.bin`
  committed at the repository root (118,656 bytes, features
  `idle-measuring,groovebox`, from `c133f9d`) for first hardware
  installation; see README for checksum and flashing commands.
* Kotekan: Ombak / Rotation / Probability parameters. Ombak (pair
  detune, spec undecided item 14) is now an independent playable
  parameter; Rotation turns the Euclidean placement (colotomic
  anchor fixed, live while phrase-locked); Probability thins hits
  per cycle via a deterministic hash (anchor always sounds, locked
  phrases breathe). Base values are edited in settings mode (TONE
  pot zones), persisted in GBST v4, and played live via the
  assignable CV (assignment list extended to 11, old indices kept).
* Kotekan: per-kit physical character (stretch/damping/harmonic
  blend/noise/jitter/tension/glide/body/sympathy/decay, per-kit macro
  ranges, per-voice individuality) and a fixed per-kit lowpass
  fingerprint; dsp builds at opt-level "z" for the size gate.
* Increase PCB edge clearance.
* Kotekan groovebox firmware (alternative firmware, `groovebox` Cargo
  feature; not yet released or hardware-verified). Metal kit vertical
  slice: 6-voice physical-modeling percussion, click-driven sequencer
  (external clock required, no tap tempo / internal clock), groove
  templates, Pocket microtiming, settings menu with persisted PPQN,
  GROUP culture-sphere linkage (kit + scale group) and Phase 7
  tuning connection (scale degrees, slendro/pelog approximations),
  the Western Wood & Blip kit (Phase 9), and the Japanese
  Taiko & Kane kit (Phase 10), the Arab Skin kit (Phase 11),
  and the Indian Tabla kit with layakari subdivision gesture
  (Phase 12) — all five culture kits implemented.
  Fix batches 1-9 (2026-12-18, see docs/AGENT_NOTES.md): CI with
  groovebox build and 120 KiB size gate; lookahead timing and single
  time source; external-clock robustness; gain normalization, gate
  hand-mute, velocity curve, role-based gate lengths; flash size
  recovery (f32::clamp); Save format v2 with v1 migration and A/B
  settings slots; audit bug fixes; documentation sync including
  groovebox flash targets (`make flash-groovebox`); behavioral
  articulation batch (2026-12-18): harmonic-gated sympathy,
  repetition/trend articulation, mechanical strike noise and
  gate-off thunk, phrase dynamics, flam/drag ornaments,
  velocity-brightness kit curves, excitation position on the
  Strike axis, amplitude-dependent tension modulation;
  performance items:
  Irama 3-state cycle, Broken/Polymeter templates, subdivision
  ornaments, Kotekan scene substitution, pot hysteresis with
  bar-quantized Pattern, binary LEDs, QUANT gate hold, retrigger
  click reduction, continuous Tune/Material/Strike/Ombak macros.
  Groove batch: Euclidean pattern generation with complementary
  kotekan union line, deterministic 4-bar phrasing (response
  rotations, breath + fill), bar accent hierarchy, deep
  asymmetric Pocket (+36%/-14% of a step, exponential knob curve,
  correlated per-role microtiming).
  Euclidean foundation batch: every voice role is a rotated
  Euclidean distribution (foundation no longer four-on-the-floor)
  and Density morphs each role's hit count along a nested
  priority order instead of threshold thinning.
  Phrase lock + loop window batch: STEREO tap freezes the
  current phrase (Pocket stays live, culture/scale switches
  replay the frozen notes), STEREO+ARP/GROUP narrows the loop
  to 12/8/6/4 steps or 2/1 bars (Euclidean recompute unlocked,
  exact crop locked); lock and window persist (GBST v3).

## 1.0.1

* Use better footprints.

## 1.0.0

* I am happy with the result.
* Add support for root/rest, haas and ping pong output modes.
* Tweak resonance range to be responsive end to end.
* Change contour range to 0.0 to 0.4 seconds linear up to 12 o'clock and
  0.4 to 10 logarithmic above that.
* Rework the interface to provide more direct control over attributes.
* Make it possible to offset scale steps by up to 4 quarter notes in either
  direction.
* Allow using a custom "noise" burst source.
* Make it possible to control the number of strummed strings.
* Persist the last selected scale per group.
* Fix some pops and clicks.

## 0.1.1

* Fix ARP diagrams in the manual.
* Fix filter instability with long contour and high cutoff.

## 0.1.0

* The module is good to go for the first sound of testing.
