# Hardware Validation Checklist

Run these checks manually on a Patch SM. No hardware was flashed during
implementation (batches 1–9 included). Flash the groovebox firmware with
`make flash-groovebox` (ST-Link) or `make flash-dfu-groovebox` (DFU) —
plain `make flash` writes the legacy firmware. Record the firmware commit
with every result.

## Bring-up and load gates

1. **First light / listening stress test.** With the current groovebox
   build, run about 160 BPM for 5 minutes with Density at maximum, all six
   voices active, and Strike, Sympathy+Body, and Decay high. During
   playback, operate the knobs and switch GROUP. Record the firmware
   commit, tempo, duration, PASS/FAIL, and observations. Pass only if
   there are no audio interruptions, dropouts, or audible noise.
2. **Cyclemon — before Phase 9.** DWT measurement is deferred while no
   probe is available. Before Phase 9, use the cyclemon LED meter under
   the same worst-case load and record its indication. Keep the maximum
   at or below 60% of the audio-block budget; if it exceeds the limit or
   the meter cannot be interpreted, stop for a human decision.
3. During the six-voice stress interval, verify audio remains finite and
   unclipped; listen for unexpected silence or persistent ringing after
   gates close.

## Clock (click required since batch 6.6)

4. Verify nothing runs without a click: no tap tempo, no internal clock.
   External TRIGGER pulses start the clock; the first pulse is the bar
   head and tempo is established by the second pulse. Check the feel when
   the click starts mid-bar, and re-align with a RESET short press (next
   pulse becomes the bar head) or the RS/NX jack in Reset mode.
5. Verify stopped clocks stop new events while existing voices ring out,
   and that a single missing pulse or a bounced/double edge does not
   disturb position or tempo. From a real sequencer, switch clock
   division and jump tempo instantly (halving/doubling): the sequencer
   should re-anchor within a couple of pulses without sticking at the
   old or half tempo.
6. Grid delay feel (batch 2): the audible grid is delayed by the maximum
   Pocket offset (about 10 ms at 120 BPM, 20 ms at 60, 5 ms at 240).
   Play against the click source and judge whether the fixed delay is
   noticeable, especially at slow tempos and with Pocket at zero.
7. In the RESET-long-press settings menu, confirm RS/NX defaults to
   Reset and can be changed to Gesture; confirm settings (including
   PPQN) can be changed before the click starts, and that entering or
   leaving settings while running does not jump tempo or bar position.

## Sound (batches 4, 4.5, 6.5)

8. Modal/body balance: the modal bank should now be clearly audible
   against the string/body. Judge solo level (-24..-33 dBFS) against the
   output chain, ombak beat rate (default about 1.3 Hz, max about 5 Hz),
   and Decay/Body knobs turned while voices ring.
9. Gate tails: phrase endings should ring to natural decay (especially
   colotomic at slow tempos, 2 s gate at 60 BPM); shimmer's one-step
   gate should not feel too dry at fast tempos (62.5 ms at 240 BPM).
   Sympathy should be audible in steady playing (about 28 dB under the
   struck voice), not only before the first strike, and should not
   self-oscillate at Decay 0 / maximum Sympathy.
10. Ghost steps should sit audibly below normal hits (about -9 dB) and
    accents above them.
11. BURST INPUT: percussive bursts excite voice 1; a sustained tone or
    drone at a resonant frequency rings bounded instead of clipping or
    squashing. Confirm QUANT outputs a 0-to-5 V trigger for voice 1
    (not pitch CV), aligned to the audible hit, and measure pulse width
    on a scope.

## Controls and display

12. Verify each knob mapping: TONE/Tune, CHORD/Pattern, CUTOFF/Material,
    RESON./Sympathy+Body, CONTOUR/Strike, SIZE/Density, STRINGS/Scene,
    PLUCK/Decay, TONIC/Pocket, WIDTH/Width. Slowly sweep TONIC around a
    fixed position and confirm Pocket does not wander from noise.
13. Verify CV assignment can control Density, Scene, Decay, Pocket, and
    Width; verify TONE CV calibration still works and remains stored.
14. Verify GROUP changes only at the next bar head and SCALE still cycles
    scale groups. Western plays the Wood & Blip kit (Phase 9);
    Arab/Indian/Japanese still play the Metal kit with their scale group. Verify ARP cycles the six implemented
    template slots (Straight/Wobble/Broken/Polymeter/Kotekan/Colotomic;
    reserved 7/8 are skipped) and the LED row shows the slot number for
    about half a second after each press. Audition Broken odd-step
    ghosts and Polymeter phase drift (Key voice realigns after 9 bars).
15. Verify LEDs show voice activity and decaying tails, pending-switch
    blinking, confirmation flash, and the existing long-press value
    display. (LEDs are binary; no brightness levels or silhouette yet.)
16. With Gesture selected, verify Irama cycles unity -> double -> half
    -> unity at bar heads only, double-time is audible even at Density
    maximum (ornament ghost), and repeated pulses before a boundary
    advance multiple states without an immediate step or stuck state.
    Confirm non-Metal culture selections do nothing. Also verify
    Scene/Pattern pots do not flicker near boundaries, Pattern changes
    commit at the next bar head, and turning Tune/Material/Strike while
    a voice rings bends it without clicks (batch 8).
17. Compare both `OMBAK_FROM_MATERIAL` compile-time settings at matched
    macro values. Record the selected mode and listening notes before
    making it the default.
18. Audition Metal voice personalities, Kotekan/Colotomic templates, and
    Irama's half/double density. Record whether the sound and CPU margin
    are acceptable, then make the G2 decision.

## Persistence (batch 6)

19. Load a pre-groovebox saved record and verify input/output calibration
    remains intact after the first boot on the new firmware (Save v1 →
    v2 migration). If calibration resets to defaults, the old record's
    layout may have drifted — report it rather than recalibrating
    silently.
20. Change PPQN in the settings menu, wait at least 10 seconds, and
    power-cycle: the chosen PPQN must be restored (it was volatile
    before batch 6). Likewise change RS/NX to Gesture, wait 10 seconds,
    power-cycle, and confirm the mode is restored and legacy calibration
    data remains intact.

## Culture spheres and tuning (batch 9)

21. GROUP cycles the five culture spheres: while the click runs the
    incoming silhouette blinks at ~2 Hz and the switch lands on the
    next bar head (scale resets to the culture default); with the
    click stopped it applies immediately. Arab/Indian/Japanese keep
    the Metal kit for now — verify the tuning change is audible;
    Western switches to Wood & Blip
    (e.g. microtonal/slendro vs Japanese/Hirajoshi) and that ringing
    voices ring out across the switch without clicks or pitch jumps.
22. SCALE cycles all 33 scales across groups (binary index blinks
    while pending); kit/culture must not change. Spot-check
    microtonal scales (Hijaz neutral notes, slendro/pelog
    approximations) against a tuner at Tune center: voice 0 tonic
    55 Hz, voice 4 440 Hz in slendro. Tune knob bends the whole
    kit ±12 semitones continuously, including ringing voices.
23. Select a culture/scale, wait at least 10 seconds, power-cycle:
    the selection must be restored. With settings erased, startup
    must be microtonal/Metal in slendro approximation.

## Western slice / Wood & Blip (Phase 9)

22. GROUP to Western: the sparse silhouette blinks pending and the
    kit lands on the next bar head with the scale reset to Ionian;
    the previous kit rings out over the switch. Voices: 1 short
    dry low (55 Hz tonic), 2 wood fifth, 3 wood block, 4 dry
    click, 5/6 tuned blips (440/554 Hz at Tune center — tuner
    spot-check). Judge whether it works as a minimal-house tool
    (the Phase 9 question, spec 12.4): dry enough against Metal,
    click not harsh, blips tuned and not piercing, scenes sparse
    enough (full / groove / blips / minimal), sympathy faint but
    present, external burst/drone input bounded. Switch back to
    Microtonal and confirm Metal is unchanged.

## Japanese slice / Taiko & Kane (Phase 10)

24. GROUP to Japanese: silhouette (3+3+2) blinks pending, kit
    lands on the next bar head with scale reset to Hirajoshi,
    previous kit rings out. Voices: 1 large taiko (55 Hz tonic),
    2 mid taiko (fifth), 3 shime skin, 4 wood, 5 kane bell
    (349 Hz), 6 high metal (440 Hz at Tune center — tuner
    spot-check). Judge: skin/wood body against Metal's ring,
    kane bell not piercing, shime/wood kotekan pair reads as
    complementary line, scenes (full / skin-wood groove / bells
    over low / minimal triangle), sympathy present, external
    burst/drone bounded. Switch back to Microtonal, Metal
    unchanged.

## Arab slice / Skin (Phase 11)

25. GROUP to Arab: even-silhouette blinks pending, kit lands on
    the next bar head with scale reset to Hijaz, previous kit
    rings out. Voices: 1 large low membrane (55 Hz tonic, pot
    pitch bend), 2 conga fifth, 3 bongo, 4 rim click (the tak),
    5 tongue blip (349 Hz), 6 metal shimmer (466 Hz at Tune
    center — tuner spot-check; Hijaz augmented second between
    voices 3/4 region). Judge: membrane body vs Metal ring,
    dum/tak contrast (low vs rim click), tongue/shimmer not
    piercing, scenes (full / membranes / dum-tak skeleton /
    tongue over low), sympathy present, external burst/drone
    bounded. Switch back to Microtonal, Metal unchanged.

## Indian slice / Tabla + layakari (Phase 12)

26. GROUP to Indian: asymmetric silhouette blinks pending, kit
    lands on the next bar head with scale reset to
    Mayamalavagowla, previous kit rings out. Voices: 1 bayan
    (55 Hz tonic, largest pitch glide — bend audible), 2 dayan
    fifth, 3 high tabla, 4 rim click, 5 tongue key (349 Hz),
    6 high metal shimmer (831 Hz at Tune center — tuner
    spot-check). With RS/NX in Gesture mode, pulse Next
    repeatedly: subdivision ornament ghosts cycle 3/5/7/9 per
    step, landing at bar heads, and return to 1; leaving the
    Indian culture resets subdivisions to 1 (no ornament leak
    into other kits). Judge: bayan bend, membrane body,
    layakari density feel at 7/9 (not muddy), scenes (full /
    hand-drum core / ring over bayan / minimal triangle),
    sympathy present, external burst/drone bounded. Switch
    back to Microtonal, Metal unchanged.
