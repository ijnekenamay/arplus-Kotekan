# Hardware Validation Checklist

Run these checks manually on a Patch SM. No hardware was flashed during implementation.

1. **CPU gate — do this before Phase 7.** From `firmware/`, run `DEFMT_LOG=info cargo +1.86.0 run --release --features "groovebox profiling"` with the configured probe. This programs/runs the board and starts all six Metal voices at maximum macros with a 10-second gate. Record DWT `avg`, `max`, and `last` cycle counts. The callback budget is `64 / 95586 * 480000000` cycles; keep the worst-case callback at or below 60% of that budget. If it exceeds the budget, stop and decide with the human owner before continuing.
2. Verify audio remains finite and unclipped during the six-voice stress interval; listen for dropped callbacks, unexpected silence, or persistent ringing after gates close.
3. Verify external TRIGGER pulses start the clock, RESET jack returns to the bar head, RESET button taps establish internal tempo, external clock takes priority, and stopped clocks stop new events while existing voices ring out.
4. Verify each knob mapping: TONE/Tune, CHORD/Pattern, CUTOFF/Material, RESON./Sympathy+Body, CONTOUR/Strike, SIZE/Density, STRINGS/Scene, PLUCK/Decay, TONIC/Pocket, WIDTH/Width. Slowly sweep TONIC around a fixed position and confirm Pocket does not wander from noise.
5. Verify CV assignment can control Density, Scene, Decay, Pocket, and Width; verify TONE CV calibration still works and remains stored.
6. With an external audio source patched to BURST INPUT, trigger voice 1 and verify the input excites the resonator. Confirm QUANT outputs a 0-to-5 V trigger for voice 1 (not pitch CV) and measure the pulse width on a scope.
7. Verify GROUP changes only at the next bar head, SCALE still cycles scale groups, and unavailable culture kits fall back to Metal. Verify ARP cycles all eight template slots and RESET realigns the sequence.
8. Verify LEDs show voice activity and decaying tails, the idle 8-step silhouette, pending-switch blinking, confirmation flash, and the existing long-press value display.
9. Load a pre-groovebox saved record and verify input/output calibration remains intact. Confirm groovebox-only controls do not rewrite the saved legacy parameter record.
