# Hardware Validation Checklist

Run these checks manually on a Patch SM. No hardware was flashed during implementation.

1. **Phase 7 entry gate — human first-light and listening stress test.** With the current groovebox build, run about 160 BPM for 5 minutes with Density at maximum, all six voices active, and Strike, Sympathy+Body, and Decay high. During playback, operate the knobs and switch culture groups. Record the firmware commit, tempo, duration, PASS/FAIL, and observations. Pass only if there are no audio interruptions, dropouts, or audible noise; otherwise stop Phase 7.
2. **Cyclemon — before Phase 9.** DWT measurement is deferred while no probe is available. Before Phase 9, use the cyclemon LED meter under the same worst-case load and record its indication. Keep the maximum at or below 60% of the audio-block budget; if it exceeds the limit or the meter cannot be interpreted, stop for a human decision.
3. During the six-voice stress interval, verify audio remains finite and unclipped; listen for unexpected silence or persistent ringing after gates close.
4. Verify external TRIGGER pulses start the clock, RESET jack returns to the bar head, RESET button taps establish internal tempo, external clock takes priority, and stopped clocks stop new events while existing voices ring out.
5. Verify each knob mapping: TONE/Tune, CHORD/Pattern, CUTOFF/Material, RESON./Sympathy+Body, CONTOUR/Strike, SIZE/Density, STRINGS/Scene, PLUCK/Decay, TONIC/Pocket, WIDTH/Width. Slowly sweep TONIC around a fixed position and confirm Pocket does not wander from noise.
6. Verify CV assignment can control Density, Scene, Decay, Pocket, and Width; verify TONE CV calibration still works and remains stored.
7. With an external audio source patched to BURST INPUT, trigger voice 1 and verify the input excites the resonator. Confirm QUANT outputs a 0-to-5 V trigger for voice 1 (not pitch CV) and measure the pulse width on a scope.
8. Verify GROUP changes only at the next bar head, SCALE still cycles scale groups, and unavailable culture kits fall back to Metal. Verify ARP cycles all eight template slots and RESET realigns the sequence.
9. Verify LEDs show voice activity and decaying tails, the idle 8-step silhouette, pending-switch blinking, confirmation flash, and the existing long-press value display.
10. Load a pre-groovebox saved record and verify input/output calibration remains intact. Confirm groovebox-only controls do not rewrite the saved legacy parameter record.
