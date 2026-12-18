# Kotekan — Advanced Experimental Development: evaluation and design

Owner memo evaluated 2026-12-19 against the implementation at
`24bab65`. Principle, from the memo and kept throughout:
instrument coherence, playing pleasure, and simple operation
over feature count. No new controls; one INTERACTION macro
(assignable CV + persisted settings base, like
Ombak/Rotation/Probability) scales all three adopted features,
and INTERACTION = 0 reproduces the previous behavior exactly.

## Adopt / integrate / reject

| Idea | Verdict | Reason |
|---|---|---|
| Directed Sympathy | **Adopt** | Harmonic-gated coupling matrix already exists; making it evolve from performance history is a natural extension and directly serves "one sound calls another". |
| Ghost Memory | **Adopt** | Lightweight, deterministic, integrates with Probability/Density/Phrase Lock; "the past influences the future" at low cost. |
| Tihai Engine | **Adopt** | Integrates with the 4-bar phrasing fill; landing on the cycle head is testable and musically legible. |
| Living Tuning | Integrate (later) | Ombak, tension modulation, and pitch jitter already cover much of it; density/resonance-driven drift belongs inside Directed Sympathy, not as a separate control. |
| Moiré Rhythm | Integrate (later) | Phase-approach ghosts belong inside Polymeter/Rotation, not as a new mode. |
| Decay Cascade, Harmonic Collision | Integrate (later) | Internal events of the Directed Sympathy network; too thin alone. |
| Shadow Rhythm | Defer | Real value, but onset detection + counter-rhythm generation is a new control subsystem; stability validation is heavy. BURST external excitation already exists. |
| Rhythmic Gravity, Rhythmic Debt, Controlled Chaos, Asymmetric Loop | Reject for now | Effects overlap Pocket/Probability/phrasing; meaning of operation would blur. |

## INTERACTION macro

- Assignable CV list gains `Interaction` appended after
  `Probability` (persisted indices 0..=10 keep meaning).
- Settings mode gains a sixth TONE zone (Interaction), value
  cycled in steps, persisted in GBST v5 byte 37 (v4 and older
  records decode with the default base 128 ≈ 0.5; byte 37 was
  reserved-zero before).
- Live value = clamp(base + CV/5), same convention as the
  other assignable targets. It feeds both the DSP
  (`MacroValues::interaction`, Directed Sympathy dynamism) and
  the sequencer (`SequenceParameters::interaction`, Ghost
  Memory strength and Tihai arming).
- INTERACTION = 0 is exactly the previous instrument:
  static coupling, no memory bias, no tihai.

## 1. Directed Sympathy (dynamic resonance network)

The static harmonic coupling matrix stays the skeleton. On top
of it, an affinity matrix `affinity[source][receiver]` in
0..=1 learns from performance: when a voice is struck while
another voice is still ringing (activity above a floor), the
pair's affinity rises toward 1; every strike decays all
affinities slightly toward 0, so unused relations fade.
Effective coupling is

```
effective = clamp(base * (1 - 0.35*i + 0.70*i*affinity), 0, 1.2)
```

with `i` = INTERACTION. At `i = 0` this is the static matrix
bit-for-bit. The multiplier is bounded in [0.65, 1.35] before
the 1.2 clamp, affinity is bounded, and the bus return path
keeps its existing Q-compensated injection and clamps, so
feedback remains bounded by construction; tests sweep
Decay/Sympathy/INTERACTION extremes with repeated strikes and
assert finite, bounded output. Excitation is physical (bus
injection into resonators), never trigger-linked. Send
weights and the return gate both use effective coupling.
Affinity updates happen at trigger time only (no per-sample
matrix work); send weights refresh when affinity changes.

## 2. Ghost Memory

Per-voice heat accumulates from emitted hits (velocity
weighted, ghosts count less, boundary hits excluded) and
decays per step. A voice's effective probability is scaled by

```
factor = 1 + i * (0.25 * (1 - heat_norm) - 0.55 * heat_norm)
```

so frequently struck voices gradually thin out and neglected
voices recover (and, below probability 255, speak more
readily). Deterministic: heat derives only from emitted
events. While phrase-locked, memory resets at each cycle
head together with articulation context, so the frozen phrase
still repeats with only the probability hash varying; within
the cycle, memory shapes the phrase. RESET also clears it.

## 3. Tihai Engine

Armed when INTERACTION >= 96/255. In the fill bar of the
phrase cycle (last bar; with a 1-bar window, that bar), a
motif derived from current state — voices chosen by role
(Key, Kotekan upper, Shimmer; fallbacks by scene mask),
velocity from Density, spacing from the cycle width — is
stated three times in the final 12 steps of the cycle
(3 x 4-step statements at offsets 0/1/3 within each), each
repetition varying voice assignment and velocity
(softer/brighter, then strongest), and the landing hit is
emitted exactly on the next cycle head (step 0) as a
structural accent. With narrower windows the statement
length scales (width 12: 3 x 3 steps in the final 9; width 8:
3 x 2 in the final 6; width < 8: no tihai, the cycle is too
short to land from). Tihai events are structural priority:
they bypass Probability (like boundary hits) but respect
Scene; existing pattern hits at the same step merge (one hit
per voice, tihai velocity wins if higher). Phrase Lock: the
tihai is part of the cycle generation, so a locked phrase
includes it deterministically; INTERACTION stays live, so
lowering it below the threshold disarms the next cycle.
Landing accuracy is tested across window widths: the landing
event occurs at cycle step 0 and nowhere else.

## Event priority

Basic sequencer hits > Kotekan complement > structural
(tihai, colotomic boundary) > ghost/ornament. Tihai merges
into existing candidates rather than adding a parallel stream,
so basic events are never dropped to make room; output
capacity is unchanged.

## Performance / stability

- DSP: affinity update O(6) per strike; effective coupling
  O(1) per return injection; send-weight refresh O(36) on
  strike when INTERACTION > 0. No per-sample matrix work, no
  transcendentals added.
- Control: heat decay O(6) per step; tihai O(1) per step.
- Flash: settings byte + CV variant + small tables; size gate
  and stack gate must pass.
