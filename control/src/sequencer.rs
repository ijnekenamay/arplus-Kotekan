// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-capacity, host-testable sequencing transforms for the groovebox.

use arplus_dsp::kit::{
    Articulation, KitDefinition, Role, METAL_KIT, SKIN_KIT, TABLA_KIT, TAIKO_KANE_KIT, VOICE_COUNT,
    WOOD_BLIP_KIT,
};
use arplus_dsp::ClampF32;

pub const STEPS_PER_BAR: u8 = 16;
pub const MAX_SCENES: usize = 8;
/// Main hits (at most one per voice after merging) plus flam/drag
/// ornaments generated for the next step's accents.
pub const MAX_EVENTS_PER_STEP: usize = VOICE_COUNT + 10;

const VOICE_MASK: u8 = (1_u8 << VOICE_COUNT) - 1;
/// Pocket offset design range, in milli-steps (groove batch
/// 2026-12-18, resolving spec undecided item 6). The design is
/// deliberately asymmetric: swing/laid-back depth lives on the
/// positive side (+360 milli-steps = 36% of a step, past triplet
/// swing at full Pocket), while the negative (pushing) side is
/// capped at -140 milli-steps. Only the negative bound costs
/// latency — the audible grid is delayed by exactly that much
/// (see `max_pocket_offset_samples`) — so deep swing does not
/// mean a deep grid delay: 17.5 ms at 120 BPM, against 62.5 ms
/// for the spec's symmetric ~50% initial案 and 10 ms for the
/// previous symmetric 8%.
const MAX_NEGATIVE_OFFSET_MILLI_STEPS: i16 = 140;
const MAX_POSITIVE_OFFSET_MILLI_STEPS: i16 = 360;

const COLOTOMIC_VELOCITIES: [u8; 3] = [112, 176, 240];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Template {
    Straight,
    RominimalWobble,
    Broken,
    Polymeter,
    Kotekan,
    ColotomicCycle,
    Reserved7,
    Reserved8,
}

impl Template {
    pub fn from_slot(slot: u8) -> Result<Self, SequencerError> {
        match slot {
            1 => Ok(Self::Straight),
            2 => Ok(Self::RominimalWobble),
            3 => Ok(Self::Broken),
            4 => Ok(Self::Polymeter),
            5 => Ok(Self::Kotekan),
            6 => Ok(Self::ColotomicCycle),
            7 => Ok(Self::Reserved7),
            8 => Ok(Self::Reserved8),
            _ => Err(SequencerError::InvalidTemplate),
        }
    }

    pub const fn slot(self) -> u8 {
        match self {
            Self::Straight => 1,
            Self::RominimalWobble => 2,
            Self::Broken => 3,
            Self::Polymeter => 4,
            Self::Kotekan => 5,
            Self::ColotomicCycle => 6,
            Self::Reserved7 => 7,
            Self::Reserved8 => 8,
        }
    }
    /// Slots 7/8 are undecided in the spec (section 6.3) and are not
    /// implemented; they stay addressable by slot for compatibility
    /// but are excluded from button cycling so no press is a silent
    /// no-op indistinguishable from Straight (review K-6).
    pub const fn is_implemented(self) -> bool {
        !matches!(self, Self::Reserved7 | Self::Reserved8)
    }

    /// Next implemented template in button-cycle order (1..=6).
    pub const fn next_implemented(self) -> Self {
        match self {
            Self::Straight => Self::RominimalWobble,
            Self::RominimalWobble => Self::Broken,
            Self::Broken => Self::Polymeter,
            Self::Polymeter => Self::Kotekan,
            Self::Kotekan => Self::ColotomicCycle,
            Self::ColotomicCycle | Self::Reserved7 | Self::Reserved8 => Self::Straight,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PatternSource {
    Preset(u8),
    Seeded,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SequencerError {
    InvalidPattern,
    InvalidTemplate,
    InvalidKit,
    InvalidScene,
    InvalidStep,
    InvalidStepLength,
    TimeOverflow,
    OutputOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pattern {
    pub hits: [u16; VOICE_COUNT],
    pub ghosts: [u16; VOICE_COUNT],
    pub accents: [u16; VOICE_COUNT],
    pub velocities: [u8; VOICE_COUNT],
}

/// Euclidean-nested pattern parameters (euclidean foundation
/// batch 2026-12-18, owner direction: break the four-on-the-floor
/// low end by making Euclidean rhythm the base for every voice
/// with rotated placement, and let Density morph the hit count
/// afterwards).
///
/// Every voice role is a Euclidean distribution over the 16-step
/// bar with a role-specific rotation, so no role sits on plain
/// four-on-the-floor by default — least of all the foundation:
/// preset 0's low voice is anchored on step 1 (an anticipation
/// after the downbeat the colotomic voice owns), and at the demo
/// density its five hits fall on steps 1/5/8/11/13, supporting
/// the groove from syncopated positions. The colotomic voice is
/// the one deliberate exception to morphing: it is E(2,16) at
/// rotation 0 (steps 0/8) with a fixed hit count, because its
/// job is to mark the cycle boundary the other voices lean
/// against (spec 4.4.1: boundary voices survive Density).
///
/// Density morphs each role's hit count k between 0 and the
/// role's `k_max` (see `hits_for_density`). Hits appear and
/// disappear in a fixed priority order (`EUCLIDEAN_ORDER`) whose
/// prefixes are near-Euclidean for every k — gaps differ from
/// the ideal 16/k by at most one step — so raising Density adds
/// hits that keep the distribution even instead of jumping to a
/// differently-shaped exact E(k,16) whose hits would relocate.
/// The order's k=3 prefix is a tresillo shape (gaps 7/5/4), so
/// sparse settings already lean syncopated. The Kotekan pair
/// shares one union line (its gaps are the point) split
/// complementarily between the pair, now rotated as a whole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoleSpec {
    /// Hit count at Density max; Density morphs k in 0..=k_max.
    pub k_max: u8,
    /// Rotation of the priority order, in steps. The first hit
    /// to appear as Density rises lands on this step.
    pub rotation: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PatternSpec {
    pub foundation: RoleSpec,
    pub pair: RoleSpec,
    pub key: RoleSpec,
    pub shimmer: RoleSpec,
    pub velocities: [u8; VOICE_COUNT],
}

/// Loop window (phrase lock / loop window batch 2026-12-18):
/// the performer can narrow the loop to fewer steps per bar
/// and/or fewer bars per phrase cycle. Step widths cycle
/// 16 -> 12 -> 8 -> 6 -> 4; bars cycle 4 -> 2 -> 1. Unlocked,
/// the Euclidean distribution is recomputed for the narrower
/// width (evenness preserved, density morph nesting kept via
/// per-width priority orders). Locked, narrowing crops the
/// exact captured fragment instead (see [`PhraseLock`]).
/// Polymeter ignores the window: its per-voice loop lengths
/// already define the cycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LoopWindow {
    pub steps: u8,
    pub bars: u8,
}

pub const WINDOW_STEP_WIDTHS: [u8; 5] = [16, 12, 8, 6, 4];
pub const WINDOW_BAR_COUNTS: [u8; 3] = [4, 2, 1];

impl Default for LoopWindow {
    fn default() -> Self {
        Self { steps: 16, bars: 4 }
    }
}

impl LoopWindow {
    pub fn new(steps: u8, bars: u8) -> Option<Self> {
        if WINDOW_STEP_WIDTHS.contains(&steps) && WINDOW_BAR_COUNTS.contains(&bars) {
            Some(Self { steps, bars })
        } else {
            None
        }
    }

    pub fn is_full(self) -> bool {
        self.steps == STEPS_PER_BAR && self.bars == 4
    }

    /// Next narrower step width, wrapping 4 -> 16.
    pub fn next_steps(self) -> Self {
        let index = WINDOW_STEP_WIDTHS
            .iter()
            .position(|width| *width == self.steps)
            .unwrap_or(0);
        Self {
            steps: WINDOW_STEP_WIDTHS[(index + 1) % WINDOW_STEP_WIDTHS.len()],
            bars: self.bars,
        }
    }

    /// Next bar count, cycling 4 -> 2 -> 1 -> 4.
    pub fn next_bars(self) -> Self {
        let index = WINDOW_BAR_COUNTS
            .iter()
            .position(|bars| *bars == self.bars)
            .unwrap_or(0);
        Self {
            steps: self.steps,
            bars: WINDOW_BAR_COUNTS[(index + 1) % WINDOW_BAR_COUNTS.len()],
        }
    }
}

/// A frozen phrase (phrase lock batch 2026-12-18). Locking
/// captures everything that decides *which notes play*: the
/// Euclidean role spec, Density/Scene/Irama at capture time,
/// the template, and the loop window. Playback regenerates
/// the captured cycle deterministically from these parameters
/// with a phrase-local position, so the cycle repeats exactly
/// (ornament hash and articulation state are cycle-local while
/// locked) no matter how Density/Scene move afterwards.
/// Pocket stays live: notes are frozen, timing feel is still
/// playable. Culture/scale switches keep the lock (the frozen
/// notes replay on the new kit/scale); template and pattern
/// changes unlock first (controller policy). Narrowing the
/// window while locked crops the exact fragment; widening
/// past the captured width does not invent notes — the cycle
/// keeps the captured length until unlock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PhraseLock {
    pub density: u8,
    pub scene_index: u8,
    pub irama: u8,
    pub template: Template,
    pub window: LoopWindow,
    pub spec: PatternSpec,
}

const PATTERN_PRESETS: [PatternSpec; 2] = [
    // Preset 0: foundation anchored on step 1 (never four
    // beats: k=5 at demo density = steps 1/5/8/11/13), dense
    // rotated pair union, key anticipations, shimmer sparkle.
    PatternSpec {
        foundation: RoleSpec {
            k_max: 6,
            rotation: 1,
        },
        pair: RoleSpec {
            k_max: 14,
            rotation: 2,
        },
        key: RoleSpec {
            k_max: 6,
            rotation: 5,
        },
        shimmer: RoleSpec {
            k_max: 9,
            rotation: 3,
        },
        velocities: [240, 216, 184, 176, 128, 112],
    },
    // Preset 1: foundation anchored on step 6 with downbeat and
    // half-bar support at high k (steps 0/2/6/8/10/13 at demo
    // density), slightly sparser pair, denser key/shimmer.
    PatternSpec {
        foundation: RoleSpec {
            k_max: 7,
            rotation: 6,
        },
        pair: RoleSpec {
            k_max: 13,
            rotation: 7,
        },
        key: RoleSpec {
            k_max: 7,
            rotation: 10,
        },
        shimmer: RoleSpec {
            k_max: 10,
            rotation: 12,
        },
        velocities: [240, 208, 184, 176, 120, 104],
    },
];

/// Hit-priority order for the Density morph: the first k entries
/// (rotated by the role's rotation) are the voice's hits at hit
/// count k. Chosen so every prefix is near-Euclidean — for
/// 2 <= k <= 15 the largest gap is at most ceil(16/k) + 1 and
/// the smallest at least floor(16/k) - 1 — while prefixes nest:
/// raising Density only ever adds hits, lowering it removes the
/// last-added first. Prefix shapes: k=2 gaps 7/9, k=3 tresillo
/// 7/5/4, k=5 gaps 4/3/3/2/4, k=7 gaps 3/2/2/3/2/2/2,
/// k=14 two gaps of 2 among 1s (exact E(14,16) distribution).
const EUCLIDEAN_ORDER: [u8; 16] = [0, 7, 12, 4, 10, 2, 14, 8, 5, 6, 11, 1, 13, 9, 3, 15];

/// Hit-priority orders for narrowed loop windows, same design
/// rule as `EUCLIDEAN_ORDER`: prefixes nest and stay
/// near-Euclidean for the width, with syncopated sparse shapes
/// (k=3 at width 12 is steps {0,4,7}, gaps 4/3/5).
const EUCLIDEAN_ORDER_12: [u8; 12] = [0, 7, 4, 10, 2, 8, 5, 11, 1, 6, 9, 3];
const EUCLIDEAN_ORDER_8: [u8; 8] = [0, 5, 3, 6, 2, 7, 1, 4];
const EUCLIDEAN_ORDER_6: [u8; 6] = [0, 4, 2, 5, 1, 3];
const EUCLIDEAN_ORDER_4: [u8; 4] = [0, 3, 1, 2];

fn euclidean_order(width: u8) -> &'static [u8] {
    match width {
        12 => &EUCLIDEAN_ORDER_12,
        8 => &EUCLIDEAN_ORDER_8,
        6 => &EUCLIDEAN_ORDER_6,
        4 => &EUCLIDEAN_ORDER_4,
        _ => &EUCLIDEAN_ORDER,
    }
}

/// Mask of the first `hits` priority-order steps, rotated,
/// within a loop window of `width` steps.
fn nested_mask_window(hits: u8, rotation: u8, width: u8) -> u16 {
    let mut mask = 0_u16;
    for step in euclidean_order(width).iter().take(hits.min(width) as usize) {
        mask |= 1_u16 << ((step + rotation) % width);
    }
    mask
}

#[cfg(test)]
fn nested_mask(hits: u8, rotation: u8) -> u16 {
    nested_mask_window(hits, rotation, STEPS_PER_BAR)
}

/// Role hit-count ceiling scaled to a narrower window, so
/// Density means roughly the same *proportion* of the loop at
/// any width (pair k_max 14 at width 16 -> 7 at width 8).
fn scaled_k_max(k_max: u8, width: u8) -> u8 {
    ((k_max as u16 * width as u16 + 15) / STEPS_PER_BAR as u16) as u8
}

/// Hit count for a role at morph density `morph` (0..=255):
/// linear in Density, rounded, monotonic, 0 at Density 0 and
/// `k_max` at Density max.
fn hits_for_density(k_max: u8, morph: u8) -> u8 {
    ((morph as u16 * k_max as u16 + 127) / 255) as u8
}

#[derive(Clone, Copy, Debug)]
pub struct SequencerKit {
    pub definition: KitDefinition,
    pub scene_masks: [u8; MAX_SCENES],
    pub scene_count: u8,
    pub colotomic_voices: [Option<u8>; 3],
}

impl SequencerKit {
    pub fn from_definition(
        definition: KitDefinition,
        scene_masks: [u8; MAX_SCENES],
        scene_count: u8,
        colotomic_voices: [Option<u8>; 3],
    ) -> Result<Self, SequencerError> {
        let kit = Self {
            definition,
            scene_masks,
            scene_count,
            colotomic_voices,
        };
        kit.validate()?;
        Ok(kit)
    }

    fn validate(self) -> Result<(), SequencerError> {
        if self.scene_count == 0 || self.scene_count as usize > MAX_SCENES {
            return Err(SequencerError::InvalidKit);
        }
        for scene in self.scene_masks.iter().take(self.scene_count as usize) {
            if scene & !VOICE_MASK != 0 {
                return Err(SequencerError::InvalidKit);
            }
        }
        for (index, voice) in self.colotomic_voices.iter().enumerate() {
            if let Some(voice) = voice {
                if *voice as usize >= VOICE_COUNT
                    || self.colotomic_voices[..index].contains(&Some(*voice))
                {
                    return Err(SequencerError::InvalidKit);
                }
            }
        }
        Ok(())
    }

    fn kotekan_pair(self) -> Option<(usize, usize)> {
        let mut upper = None;
        let mut lower = None;
        for (index, voice) in self.definition.voices.iter().enumerate() {
            match voice.role {
                Role::KotekanUpper if upper.is_none() => upper = Some(index),
                Role::KotekanUpper => return None,
                Role::KotekanLower if lower.is_none() => lower = Some(index),
                Role::KotekanLower => return None,
                _ => {}
            }
        }
        match (upper, lower) {
            (Some(upper), Some(lower)) if upper != lower => Some((upper, lower)),
            _ => None,
        }
    }
}

pub const METAL_SEQUENCER_KIT: SequencerKit = SequencerKit {
    definition: METAL_KIT,
    scene_masks: [0b11_1111, 0b00_1111, 0b11_0011, 0b10_1101, 0, 0, 0, 0],
    scene_count: 4,
    colotomic_voices: [Some(5), Some(1), Some(0)],
};

/// Western slice (Phase 9): Wood & Blip. Scenes are sparser than
/// Metal's (spec 4.4.4: sparse and minimal): full kit, low/wood/
/// click groove without blips, blips over the low, and a minimal
/// low + wood + high-blip triangle. Every scene keeps the
/// colotomic low (voice 0), per the scene principle of spec 6.5.
/// Colotomic hierarchy mirrors Metal's (shimmer short, foundation
/// mid, low long) so the Colotomic template lands the same way.
pub const WOOD_BLIP_SEQUENCER_KIT: SequencerKit = SequencerKit {
    definition: WOOD_BLIP_KIT,
    scene_masks: [0b11_1111, 0b00_1111, 0b11_0101, 0b10_0101, 0, 0, 0, 0],
    scene_count: 4,
    colotomic_voices: [Some(5), Some(1), Some(0)],
};

/// Japanese slice (Phase 10): Taiko & Kane. Scenes: full kit,
/// taiko trio + wood (skin/wood groove without bells), kane and
/// shimmer over the large taiko, and a minimal low/shime/kane
/// triangle. Every scene keeps voice 0 (spec 6.5); colotomic
/// hierarchy mirrors Metal.
pub const TAIKO_KANE_SEQUENCER_KIT: SequencerKit = SequencerKit {
    definition: TAIKO_KANE_KIT,
    scene_masks: [0b11_1111, 0b00_1111, 0b11_0001, 0b01_0101, 0, 0, 0, 0],
    scene_count: 4,
    colotomic_voices: [Some(5), Some(1), Some(0)],
};

/// Arab slice (Phase 11): Skin. Scenes: full kit, membranes +
/// rim click (hand-drum groove without tongue/shimmer), dum/tak
/// skeleton (low, conga, click), and tongue + shimmer over the
/// low membrane. Every scene keeps voice 0 (spec 6.5);
/// colotomic hierarchy mirrors Metal.
pub const SKIN_SEQUENCER_KIT: SequencerKit = SequencerKit {
    definition: SKIN_KIT,
    scene_masks: [0b11_1111, 0b00_1111, 0b00_1011, 0b11_0001, 0, 0, 0, 0],
    scene_count: 4,
    colotomic_voices: [Some(5), Some(1), Some(0)],
};

/// Indian slice (Phase 12): Tabla. Scenes: full kit, bayan +
/// dayan + high tabla + rim (the hand-drum core), bayan with
/// key/shimmer ring, and a minimal bayan/high-tabla/key
/// triangle. Every scene keeps voice 0 (spec 6.5); colotomic
/// hierarchy mirrors Metal.
pub const TABLA_SEQUENCER_KIT: SequencerKit = SequencerKit {
    definition: TABLA_KIT,
    scene_masks: [0b11_1111, 0b00_1111, 0b11_0001, 0b01_0101, 0, 0, 0, 0],
    scene_count: 4,
    colotomic_voices: [Some(5), Some(1), Some(0)],
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SequenceParameters {
    pub density: u8,
    pub scene_index: u8,
    pub pocket: u8,
    pub irama: u8,
    pub step_length_samples: u32,
    /// Rotation (params batch 2026-12-18): extra Euclidean
    /// placement rotation in steps, applied live to every
    /// non-colotomic role on top of its preset rotation. The
    /// colotomic anchor (steps 0 / half-window) never rotates:
    /// it is the gravity center the rotated voices lean against.
    /// Live even while phrase-locked, like Pocket: the frozen
    /// notes rotate as a whole. Wraps modulo the window width.
    pub rotation: u8,
    /// Probability (params batch): per-hit sounding probability
    /// 0..=255 (255 = always). Boundary/colotomic hits always
    /// sound. Deterministic hash of (seed, absolute step, voice,
    /// subdivision), so a locked phrase varies slightly each
    /// cycle yet is reproducible from the same start. Independent
    /// of Density (which decides which hits exist) and Scene
    /// (which voices are allowed): Probability decides whether
    /// an existing, allowed hit speaks this cycle.
    pub probability: u8,
    /// INTERACTION (advanced batch): Ghost Memory strength and
    /// Tihai arming (>= 96). 0 = previous behavior exactly.
    /// Live while phrase-locked, like Probability.
    pub interaction: u8,
}

impl Default for SequenceParameters {
    fn default() -> Self {
        Self {
            density: u8::MAX,
            scene_index: 0,
            pocket: 0,
            irama: 128,
            step_length_samples: 1,
            rotation: 0,
            probability: u8::MAX,
            interaction: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SequenceEvent {
    pub voice: u8,
    pub velocity: u8,
    pub time_offset_samples: i32,
    /// Context articulation (item 2): repetition softening, trend
    /// brightness, interval/phrase decay shaping.
    pub articulation: Articulation,
    /// Gate length scale in milli-units (ornaments ring shorter).
    pub gate_scale_milli: u16,
}

impl Default for SequenceEvent {
    fn default() -> Self {
        Self {
            voice: 0,
            velocity: 0,
            time_offset_samples: 0,
            articulation: Articulation::default(),
            gate_scale_milli: 1000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SequenceEvents {
    events: [SequenceEvent; MAX_EVENTS_PER_STEP],
    len: u8,
}

impl SequenceEvents {
    fn new() -> Self {
        Self {
            events: [SequenceEvent::default(); MAX_EVENTS_PER_STEP],
            len: 0,
        }
    }

    fn push(&mut self, event: SequenceEvent) -> Result<(), SequencerError> {
        if self.len as usize >= self.events.len() {
            return Err(SequencerError::OutputOverflow);
        }
        self.events[self.len as usize] = event;
        self.len += 1;
        Ok(())
    }

    pub fn as_slice(&self) -> &[SequenceEvent] {
        &self.events[..self.len as usize]
    }
}

#[derive(Clone, Copy)]
struct CandidateEvent {
    voice: u8,
    velocity: u8,
    offset_milli_steps: i16,
    priority: u8,
    ghost: bool,
    accent: bool,
    boundary: bool,
    /// Structural generated event (tihai): bypasses
    /// Probability like a boundary hit, but respects Scene.
    structural: bool,
}

impl CandidateEvent {
    const EMPTY: Self = Self {
        voice: 0,
        velocity: 0,
        offset_milli_steps: 0,
        priority: 0,
        ghost: false,
        accent: false,
        boundary: false,
        structural: false,
    };
}

pub struct Sequencer {
    /// Construction seed: pattern variation and the Probability
    /// hash derive from it, so behavior is reproducible.
    seed: u32,
    /// Euclidean role parameters; `pattern` is their
    /// materialization at the current Density morph value
    /// (full density until the first processed step), kept for
    /// the LED pattern display.
    spec: PatternSpec,
    pattern: Pattern,
    template: Template,
    kit: SequencerKit,
    /// Context-articulation state (item 2): last emitted hit step
    /// and repetition count per voice, plus a slow velocity EMA
    /// for trend (crescendo/decrescendo) detection. Deterministic:
    /// driven only by emitted events, reset with the pattern.
    last_hit_step: [Option<u64>; VOICE_COUNT],
    repeat_count: [u8; VOICE_COUNT],
    velocity_ema_milli: u32,
    velocity_trend_milli: i32,
    /// Ghost Memory (advanced batch): per-voice performance
    /// heat from recent emitted hits, decaying per step.
    /// Hot voices thin out via Probability, neglected voices
    /// recover. Deterministic from emitted events only.
    memory_heat: [f32; VOICE_COUNT],
    memory_last_step: Option<u64>,
    /// Tihai statements have sounded in this cycle; the
    /// landing hit is owed on the next cycle head.
    tihai_pending: bool,
    /// Loop window and its pending (bar-head) replacement.
    window: LoopWindow,
    pending_window: Option<LoopWindow>,
    /// Frozen phrase, if locked (see [`PhraseLock`]).
    lock: Option<PhraseLock>,
    /// Absolute step of the current window cycle's head. RESET
    /// and window changes re-anchor; the phrase position is
    /// always derived from steps elapsed since the anchor, so
    /// a narrowed window drifts against the 16-step click bar
    /// by design (12 steps against 4/4 is a 3-against-4 loop).
    anchor_step: Option<u64>,
}

/// Effective per-step context after applying the phrase lock
/// and loop window: which template/spec/parameters actually
/// generate notes, and the geometry they generate them in.
/// `pattern_width` is the width the Euclidean pattern is
/// built at (the captured width while locked); `cycle_width`
/// is the width the loop actually cycles at (narrower when a
/// locked phrase is cropped, never wider than captured).
#[derive(Clone, Copy)]
struct Effective {
    template: Template,
    spec: PatternSpec,
    parameters: SequenceParameters,
    pattern_width: u8,
    cycle_width: u8,
    bars: u8,
    locked: bool,
}

impl Effective {
    fn cycle_len(self) -> u64 {
        self.cycle_width as u64 * self.bars as u64
    }

    /// Phrase position for `elapsed` steps since the anchor:
    /// (phrase bar, step within the window, step within cycle).
    fn position(self, elapsed: u64) -> (u64, u8, u64) {
        let cycle_step = elapsed % self.cycle_len();
        (
            cycle_step / self.cycle_width as u64,
            (cycle_step % self.cycle_width as u64) as u8,
            cycle_step,
        )
    }
}

impl Sequencer {
    pub fn new(
        source: PatternSource,
        seed: u32,
        template: Template,
        kit: SequencerKit,
    ) -> Result<Self, SequencerError> {
        kit.validate()?;
        let spec = spec_for_source(source, seed)?;
        let pattern = build_pattern(&kit, &spec, u8::MAX);
        Ok(Self {
            seed,
            spec,
            pattern,
            template,
            kit,
            last_hit_step: [None; VOICE_COUNT],
            repeat_count: [0; VOICE_COUNT],
            velocity_ema_milli: 0,
            velocity_trend_milli: 0,
            memory_heat: [0.0; VOICE_COUNT],
            memory_last_step: None,
            tihai_pending: false,
            window: LoopWindow::default(),
            pending_window: None,
            lock: None,
            anchor_step: None,
        })
    }

    pub fn set_pattern(&mut self, source: PatternSource, seed: u32) -> Result<(), SequencerError> {
        self.spec = spec_for_source(source, seed)?;
        self.pattern = build_pattern(&self.kit, &self.spec, u8::MAX);
        Ok(())
    }

    pub fn set_template(&mut self, template: Template) {
        self.template = template;
    }

    /// Switch kit (culture sphere, spec 4.4.5). The controller
    /// commits this at a bar head; pattern/template are untouched,
    /// and role/scene/colotomic mapping follows the new kit
    /// definition from the next processed step.
    pub fn set_kit(&mut self, kit: SequencerKit) -> Result<(), SequencerError> {
        kit.validate()?;
        self.kit = kit;
        self.pattern = build_pattern(&self.kit, &self.spec, u8::MAX);
        Ok(())
    }

    pub fn kit(&self) -> &SequencerKit {
        &self.kit
    }

    pub fn scene_count(&self) -> u8 {
        self.kit.scene_count
    }

    pub fn pattern(&self) -> &Pattern {
        &self.pattern
    }

    /// Kit role of a voice, for gate-length policy in the controller.
    pub fn voice_role(&self, voice: u8) -> Option<Role> {
        self.kit
            .definition
            .voices
            .get(voice as usize)
            .map(|personality| personality.role)
    }

    pub fn window(&self) -> LoopWindow {
        self.pending_window.unwrap_or(self.window)
    }

    pub fn lock(&self) -> Option<PhraseLock> {
        self.lock
    }

    pub fn is_locked(&self) -> bool {
        self.lock.is_some()
    }

    /// Request a loop-window change. It commits at the next bar
    /// head (re-anchoring the cycle there) so a mid-bar gesture
    /// never tears the current loop; before the first step it
    /// applies immediately.
    pub fn set_window(&mut self, window: LoopWindow) {
        if self.anchor_step.is_none() {
            self.window = window;
            self.pending_window = None;
        } else {
            self.pending_window = Some(window);
        }
    }

    /// Freeze the current phrase: captures the live Density /
    /// Scene / Irama together with the current spec, template,
    /// and window. The cycle keeps its current anchor, so the
    /// phrase the performer just heard is the phrase that
    /// repeats.
    pub fn lock_phrase(&mut self, density: u8, scene_index: u8, irama: u8) -> PhraseLock {
        let lock = PhraseLock {
            density,
            scene_index,
            irama,
            template: self.template,
            window: self.window(),
            spec: self.spec,
        };
        self.lock = Some(lock);
        lock
    }

    pub fn unlock(&mut self) {
        self.lock = None;
    }

    /// Restore persisted window/lock at startup. A restored
    /// lock also restores its template so unlocking later
    /// returns to the captured groove, not the power-on one.
    pub fn restore(&mut self, window: LoopWindow, lock: Option<PhraseLock>) {
        self.window = window;
        self.pending_window = None;
        self.lock = lock;
        if let Some(lock) = lock {
            self.template = lock.template;
            self.spec = lock.spec;
        }
        self.anchor_step = None;
    }

    /// RESET: the next bar head becomes the window/lock cycle
    /// head, and articulation context restarts with it.
    pub fn reset_anchor(&mut self) {
        self.anchor_step = None;
        self.tihai_pending = false;
        self.reset_articulation();
    }

    fn reset_articulation(&mut self) {
        self.last_hit_step = [None; VOICE_COUNT];
        self.repeat_count = [0; VOICE_COUNT];
        self.velocity_ema_milli = 0;
        self.velocity_trend_milli = 0;
        // Ghost Memory restarts with the cycle while locked
        // (and on RESET), so a frozen phrase repeats with only
        // the probability hash varying.
        self.memory_heat = [0.0; VOICE_COUNT];
        self.memory_last_step = None;
    }

    /// Ghost Memory probability scale for one voice.
    fn memory_probability(&self, base: u8, voice: usize, interaction: u8) -> u8 {
        if interaction == 0 {
            return base;
        }
        let heat_norm = (self.memory_heat[voice] / 3.0).clamp_f32(0.0, 1.0);
        let i = interaction as f32 / 255.0;
        let factor = 1.0 + i * (0.25 * (1.0 - heat_norm) - 0.55 * heat_norm);
        (base as f32 * factor).clamp_f32(0.0, 255.0) as u8
    }

    /// Resolve lock + window into the effective context for
    /// one step. Pocket and step length always stay live.
    fn effective(&self, parameters: SequenceParameters) -> Effective {
        let template = self.lock.map(|lock| lock.template).unwrap_or(self.template);
        // Polymeter's per-voice loop lengths already define its
        // cycle; the window does not apply there.
        let window = if template == Template::Polymeter {
            LoopWindow::default()
        } else {
            self.window
        };
        match self.lock {
            Some(lock) => {
                let pattern_width = if template == Template::Polymeter {
                    STEPS_PER_BAR
                } else {
                    lock.window.steps
                };
                Effective {
                    template,
                    spec: lock.spec,
                    parameters: SequenceParameters {
                        density: lock.density,
                        scene_index: lock.scene_index.min(self.kit.scene_count.saturating_sub(1)),
                        pocket: parameters.pocket,
                        irama: lock.irama,
                        step_length_samples: parameters.step_length_samples,
                        // Rotation and Probability stay live while
                        // locked (like Pocket): rotation turns the
                        // frozen placement, probability lets the
                        // frozen phrase breathe cycle to cycle.
                        rotation: parameters.rotation,
                        probability: parameters.probability,
                        interaction: parameters.interaction,
                    },
                    pattern_width,
                    cycle_width: window.steps.min(pattern_width),
                    bars: window.bars.min(lock.window.bars),
                    locked: true,
                }
            }
            None => Effective {
                template,
                spec: self.spec,
                parameters,
                pattern_width: window.steps,
                cycle_width: window.steps,
                bars: window.bars,
                locked: false,
            },
        }
    }

    /// Pattern materialized for one phrase position: Euclidean
    /// build at the pattern width, cropped to the cycle width
    /// when a locked phrase is narrowed.
    fn pattern_at(&self, effective: Effective, phrase_bar: u64, step: u8) -> Pattern {
        let morph = morph_density(
            phrase_bar,
            step,
            effective.parameters,
            effective.cycle_width,
        );
        // No masking when cropping a locked phrase: phrase
        // rotations move pattern bits into the cropped step
        // range from outside it, and those hits are part of
        // the exact fragment. The crop is the step range
        // itself (`cycle_width`), not the pattern bits.
        build_pattern_window(
            &self.kit,
            &effective.spec,
            morph,
            effective.pattern_width,
            effective.parameters.rotation,
        )
    }

    fn morph_at(&self, effective: Effective, phrase_bar: u64, step: u8) -> u8 {
        morph_density(
            phrase_bar,
            step,
            effective.parameters,
            effective.cycle_width,
        )
    }

    pub fn process(
        &mut self,
        clock_event: crate::clock::ClockEvent,
        parameters: SequenceParameters,
    ) -> Result<SequenceEvents, SequencerError> {
        if clock_event.step >= STEPS_PER_BAR {
            return Err(SequencerError::InvalidStep);
        }
        if parameters.step_length_samples == 0 {
            return Err(SequencerError::InvalidStepLength);
        }
        if parameters.scene_index >= self.kit.scene_count {
            return Err(SequencerError::InvalidScene);
        }

        let mut output = SequenceEvents::new();
        let absolute_step = clock_event
            .bar
            .checked_mul(STEPS_PER_BAR as u64)
            .and_then(|bar_start| bar_start.checked_add(clock_event.step as u64))
            .ok_or(SequencerError::TimeOverflow)?;
        // Window changes commit at the bar head and re-anchor
        // the cycle there (RESET does the same via
        // `reset_anchor`): the narrowed loop starts cleanly on
        // a click bar head, then drifts against the bar by
        // design.
        if clock_event.step == 0 && clock_event.subdivision == 0 {
            if let Some(window) = self.pending_window.take() {
                self.window = window;
                self.anchor_step = Some(absolute_step);
            }
        }
        let anchor = match self.anchor_step {
            Some(anchor) if anchor <= absolute_step => anchor,
            _ => {
                let anchor = absolute_step - clock_event.step as u64;
                self.anchor_step = Some(anchor);
                anchor
            }
        };
        let elapsed = absolute_step - anchor;
        let effective = self.effective(parameters);
        let (phrase_bar, step, cycle_step) = effective.position(elapsed);
        // Locked cycles repeat exactly: articulation context
        // restarts at the cycle head instead of carrying the
        // previous cycle's tail into this one.
        if effective.locked && cycle_step == 0 && clock_event.subdivision == 0 {
            self.reset_articulation();
        }
        let mut candidates = [CandidateEvent::EMPTY; MAX_EVENTS_PER_STEP];
        let mut candidate_count = 0;
        let scene_mask = self.kit.scene_masks[effective.parameters.scene_index as usize];
        // Density morph (euclidean foundation batch): Density
        // (scaled by Irama) sets each role's Euclidean hit count
        // for this step — the captured Density while locked, so
        // knob/CV moves cannot alter the frozen phrase. The
        // phrase cycle nudges it per bar (relaxation bar
        // sparser, fill half denser).
        let morph = self.morph_at(effective, phrase_bar, step);
        let pattern = self.pattern_at(effective, phrase_bar, step);
        self.pattern = pattern;
        // Phrase cycle (groove batch): bars are not identical.
        // Rotations move the pair gaps and the key/shimmer lines
        // in the response bars, the last bar breathes then
        // fills. A narrowed bar window crops the cycle to its
        // first bars.
        let phrase = Phrase::for_bar(phrase_bar);
        // Ghost Memory decay: heat fades ~3% per step, so a
        // voice struck every step saturates while a neglected
        // voice recovers within a bar or two.
        if clock_event.subdivision == 0 {
            if let Some(last) = self.memory_last_step {
                let steps = elapsed.saturating_sub(last).min(64);
                let mut decay = 1.0f32;
                for _ in 0..steps {
                    decay *= 0.97;
                }
                for heat in self.memory_heat.iter_mut() {
                    *heat *= decay;
                }
            }
            self.memory_last_step = Some(elapsed);
        }

        if clock_event.subdivision != 0 {
            // Subdivision events (3/5/7/9 per step, spec 3.1/6.6.3)
            // carry a quiet ornament ghost on the shimmer voice, gated
            // by Density and Scene like any ghost. There is no panel
            // UI for subdivisions yet (the India slice, Phase 12, is
            // their spec'd home); the clock setting is reachable via
            // GrooveboxController::set_subdivisions_per_step, and this
            // path makes it audible instead of silently dropping the
            // events (review K-7).
            if morph >= 128 {
                if let Some(voice) = self.ornament_voice() {
                    self.push_candidate(
                        &mut candidates,
                        &mut candidate_count,
                        self.candidate(
                            effective.template,
                            voice,
                            32,
                            true,
                            false,
                            false,
                            step,
                            None,
                        ),
                    )?;
                }
            }
        } else {
            let kotekan_pair = if effective.template == Template::Kotekan {
                self.kit.kotekan_pair()
            } else {
                None
            };
            self.add_pattern_voices(
                effective,
                &pattern,
                step,
                elapsed,
                phrase,
                kotekan_pair,
                scene_mask,
                &mut candidates,
                &mut candidate_count,
            )?;

            // Phrase fill pickup: in the last bar of the cycle the
            // foundation anticipates the next cycle two steps
            // before the window head (step 14 at full width),
            // unless it already plays there. It is a
            // non-structural extra: Scene gating below still
            // applies, and it only speaks once the morph density
            // is musically awake.
            if phrase.foundation_pickup
                && effective.pattern_width >= 8
                && step == effective.pattern_width - 2
                && step < effective.cycle_width
                && morph >= 96
                && effective.template != Template::Polymeter
            {
                if let Some(voice) = self.voice_with_role(Role::Foundation) {
                    if !candidates[..candidate_count]
                        .iter()
                        .any(|candidate| candidate.voice as usize == voice)
                    {
                        let velocity = self.pattern_velocity(&pattern, voice, 1 << step, step);
                        self.push_candidate(
                            &mut candidates,
                            &mut candidate_count,
                            self.candidate(
                                effective.template,
                                voice,
                                velocity,
                                false,
                                false,
                                false,
                                step,
                                kotekan_pair,
                            ),
                        )?;
                    }
                }
            }

            // Template/Irama ornament ghosts. The voice is chosen by
            // role (Shimmer, else Key), not a hardcoded index, so a
            // future kit cannot silently break this (review K-9).
            let ornament = match effective.template {
                // Wobble: a soft ghost on the off-beat.
                Template::RominimalWobble if step % 4 == 2 => Some(40),
                // Broken (spec 6.3): extra ghosts on odd steps.
                Template::Broken if step % 2 == 1 => Some(40),
                _ => None,
            };
            // Irama double-time (spec 6.6.2): decoration density
            // doubles. Scaling the Density threshold alone is a dead
            // zone at Density max (everything already passes), so the
            // double state also adds an ornament ghost on steps where
            // the ornament voice is silent; it is density/scene gated
            // below like any ghost.
            let ornament = ornament.or(if effective.parameters.irama > 128 {
                Some(36)
            } else {
                None
            });
            // Decoration ghosts are extras beyond the Euclidean
            // base: they join only in the upper morph range, so
            // sparse Density settings stay truly sparse.
            let ornament = if morph >= 160 { ornament } else { None };
            if let (Some(velocity), Some(voice)) = (ornament, self.ornament_voice()) {
                if !candidates[..candidate_count]
                    .iter()
                    .any(|candidate| candidate.voice as usize == voice)
                {
                    self.push_candidate(
                        &mut candidates,
                        &mut candidate_count,
                        self.candidate(
                            effective.template,
                            voice,
                            velocity,
                            true,
                            false,
                            false,
                            step,
                            None,
                        ),
                    )?;
                }
            }

            self.add_tihai(
                effective,
                cycle_step,
                step,
                scene_mask,
                &mut candidates,
                &mut candidate_count,
            )?;

            if effective.template == Template::ColotomicCycle {
                self.add_colotomic_boundaries(
                    effective,
                    cycle_step,
                    &mut candidates,
                    &mut candidate_count,
                )?;
            }
        }

        // Phrase dynamics (item 4): apex anticipation pushes and
        // brightens toward the response/fill peak; post-apex bars
        // lay back, soften, and ring longer. Straight stays on
        // grid, so its offset component is suppressed there.
        let dynamics = phrase_dynamics(phrase_bar, step, phrase, effective.cycle_width);
        let mut emitted = [(0u8, 0u8, false, false); MAX_EVENTS_PER_STEP];
        let mut emitted_count = 0usize;
        for candidate in candidates.iter().take(candidate_count) {
            // No threshold thinning any more: the Density morph
            // already decided which Euclidean hits exist this
            // step. Scene remains a voice-combination gate.
            if !candidate.boundary && scene_mask & (1_u8 << candidate.voice) == 0 {
                continue;
            }
            // Probability: an existing, scene-allowed hit speaks
            // with the set probability, hashed deterministically
            // from (seed, absolute step, voice, subdivision) so
            // cycles differ but runs reproduce. Boundary and
            // colotomic-anchor hits always speak — the cycle
            // skeleton never drops. Dropped hits do not touch
            // articulation state.
            if !candidate.boundary
                && !candidate.structural
                // Voice 0 drives the QUANT trigger output; it is
                // skeleton, never probability/memory-thinned, so
                // the jack reliably pulses when the foundation
                // speaks (QUANT audit 2026-12-19).
                && candidate.voice != 0
                && self.kit.definition.voices[candidate.voice as usize].role != Role::Colotomic
                && !probability_passes(
                    self.memory_probability(
                        effective.parameters.probability,
                        candidate.voice as usize,
                        effective.parameters.interaction,
                    ),
                    self.seed,
                    elapsed,
                    candidate.voice,
                    (clock_event.subdivision & 0xff) as u8,
                )
            {
                continue;
            }
            // Phrase velocity contour: the last bar crescendos into
            // the fill; fill ghosts speak up. Deterministic, so the
            // ear learns the phrase shape.
            let mut velocity = candidate.velocity as u32;
            if !candidate.boundary {
                velocity = velocity * phrase.velocity_milli / 1000;
            }
            let fill_start = effective.cycle_width / 2;
            if phrase.fill && step >= fill_start {
                velocity = velocity * (100 + (step - fill_start) as u32 * 2) / 100;
            }
            if candidate.ghost && phrase.fill && step >= effective.cycle_width * 3 / 4 {
                velocity = velocity * 115 / 100;
            }
            let velocity = velocity.min(u8::MAX as u32) as u8;
            let (articulation, trend_offset) = if candidate.boundary || clock_event.subdivision != 0
            {
                (Articulation::default(), 0)
            } else {
                self.articulation_for(
                    candidate.voice as usize,
                    elapsed,
                    velocity,
                    candidate.ghost,
                    dynamics,
                    true,
                )
            };
            let phrase_offset = if candidate.boundary
                || matches!(
                    effective.template,
                    Template::Straight | Template::Reserved7 | Template::Reserved8
                ) {
                0
            } else {
                dynamics.offset_milli_steps + trend_offset
            };
            let offset_milli = (candidate.offset_milli_steps + phrase_offset).clamp(
                -MAX_NEGATIVE_OFFSET_MILLI_STEPS,
                MAX_POSITIVE_OFFSET_MILLI_STEPS,
            );
            let offset = offset_samples(
                offset_milli,
                parameters.step_length_samples,
                parameters.pocket,
            )?;
            output.push(SequenceEvent {
                voice: candidate.voice,
                velocity,
                time_offset_samples: offset,
                articulation,
                gate_scale_milli: 1000,
            })?;
            if emitted_count < emitted.len() {
                emitted[emitted_count] = (
                    candidate.voice,
                    velocity,
                    candidate.ghost,
                    candidate.boundary,
                );
                emitted_count += 1;
            }
        }
        // Ghost Memory learns from what actually sounded.
        if effective.parameters.interaction > 0 {
            for (voice, velocity, ghost, boundary) in emitted[..emitted_count].iter() {
                if *boundary {
                    continue;
                }
                let weight = *velocity as f32 / 255.0 * if *ghost { 0.4 } else { 1.0 };
                let heat = &mut self.memory_heat[*voice as usize];
                *heat = (*heat + weight).min(6.0);
            }
        }

        // Flam/drag/ruff ornaments (item 5) for the *next* step's
        // accents, generated one step early so they land before
        // the accent without extending the scheduler lookahead:
        // their offsets are positive within this step, so they can
        // never be scheduled in the past at any tempo/Pocket.
        if clock_event.subdivision == 0 {
            self.add_ornaments(
                effective,
                elapsed,
                cycle_step,
                absolute_step,
                scene_mask,
                &mut output,
            )?;
        }
        Ok(output)
    }

    /// Context articulation for one emitted hit (item 2).
    /// Repetition: same-voice hits within two steps progressively
    /// soften attack/brightness (max -28%), recovering after a
    /// gap. Trend: a slow velocity EMA distinguishes crescendo
    /// (brighter, pushing) from decrescendo (darker, laid back).
    /// Decay: short intervals choke the ring, long gaps let it
    /// bloom. Returns the articulation and a trend timing lean in
    /// milli-steps.
    fn articulation_for(
        &mut self,
        voice: usize,
        hit_step: u64,
        velocity: u8,
        ghost: bool,
        dynamics: PhraseDynamics,
        update_trend: bool,
    ) -> (Articulation, i16) {
        let interval = self.last_hit_step[voice].map(|last| hit_step.saturating_sub(last));
        match interval {
            Some(0..=2) => self.repeat_count[voice] = (self.repeat_count[voice] + 1).min(4),
            Some(3..=6) => self.repeat_count[voice] = self.repeat_count[voice].saturating_sub(1),
            _ => self.repeat_count[voice] = 0,
        }
        self.last_hit_step[voice] = Some(hit_step);
        let softening = (self.repeat_count[voice] as f32 * 0.07).min(0.28);

        if update_trend && !ghost {
            let velocity_milli = velocity as u32 * 1000;
            if self.velocity_ema_milli == 0 {
                self.velocity_ema_milli = velocity_milli;
                self.velocity_trend_milli = 0;
            } else {
                let diff = velocity_milli as i32 - self.velocity_ema_milli as i32;
                self.velocity_ema_milli =
                    (self.velocity_ema_milli as i32 + diff / 10).max(0) as u32;
                self.velocity_trend_milli = (diff / 4).clamp(-30_000, 30_000);
            }
        }
        // Trend factor -1..=1: +/-80 velocity units of sustained
        // deviation is a full crescendo/decrescendo lean.
        let trend = (self.velocity_trend_milli as f32 / 80_000.0).clamp_f32(-1.0, 1.0);
        let interval_decay = match interval {
            Some(0..=1) => 0.84,
            Some(2) => 0.90,
            Some(8..=15) => 1.06,
            Some(16..) => 1.12,
            _ => 1.0,
        };
        let articulation = Articulation {
            attack: (1.0 - softening) * dynamics.attack_milli as f32 / 1000.0,
            brightness: (1.0 - 0.8 * softening) * dynamics.brightness_milli as f32 / 1000.0
                * (1.0 + 0.10 * trend),
            decay: interval_decay * dynamics.decay_milli as f32 / 1000.0,
        }
        .clamped();
        let trend_offset = (-20.0 * trend) as i16;
        (articulation, trend_offset)
    }

    /// Grace-note ornaments before the next step's accent hits
    /// (item 5). The next step's candidates are peeked
    /// deterministically (the morph pattern and phrase for that
    /// step are known), filtered by Scene, and ornaments are
    /// emitted in this step with positive offsets. Occurrence is
    /// a deterministic hash gated by Density, Scene, and phrase
    /// position (fills ornament most).
    #[allow(clippy::too_many_arguments)]
    fn add_ornaments(
        &mut self,
        effective: Effective,
        elapsed: u64,
        cycle_step: u64,
        absolute_step: u64,
        scene_mask: u8,
        output: &mut SequenceEvents,
    ) -> Result<(), SequencerError> {
        let parameters = effective.parameters;
        if parameters.density < 64 {
            return Ok(());
        }
        // Peek the next position inside the window cycle; at the
        // cycle end the ornaments anticipate the cycle head.
        let next_cycle_step = (cycle_step + 1) % effective.cycle_len();
        let next_bar = next_cycle_step / effective.cycle_width as u64;
        let next_step = (next_cycle_step % effective.cycle_width as u64) as u8;
        let next_phrase = Phrase::for_bar(next_bar);
        let kotekan_pair = if effective.template == Template::Kotekan {
            self.kit.kotekan_pair()
        } else {
            None
        };
        let mut next_candidates = [CandidateEvent::EMPTY; MAX_EVENTS_PER_STEP];
        let mut next_count = 0;
        let next_pattern = self.pattern_at(effective, next_bar, next_step);
        self.add_pattern_voices(
            effective,
            &next_pattern,
            next_step,
            elapsed + 1,
            next_phrase,
            kotekan_pair,
            scene_mask,
            &mut next_candidates,
            &mut next_count,
        )?;
        if effective.template == Template::ColotomicCycle {
            self.add_colotomic_boundaries(
                effective,
                next_cycle_step,
                &mut next_candidates,
                &mut next_count,
            )?;
        }

        let base_probability_milli: u32 = match next_bar % 4 {
            0 => 300,
            1 => 200,
            2 => 450,
            _ => 750,
        };
        let mut probability = base_probability_milli * parameters.density as u32 / 255;
        if parameters.scene_index > 0 {
            probability = probability * 7 / 10;
        }
        // While locked the ornament hash is cycle-local, so the
        // same ornaments recur every cycle; unlocked it keeps
        // varying with absolute position as before.
        let (hash_step, hash_bar) = if effective.locked {
            (cycle_step, next_bar)
        } else {
            (absolute_step, (absolute_step + 1) / STEPS_PER_BAR as u64)
        };

        let mut ornaments_emitted = 0;
        // Highest-priority accents first, at most two voices.
        let mut selected = 0;
        for priority in (0..=6_u8).rev() {
            for candidate in next_candidates.iter().take(next_count) {
                if selected >= 2 || ornaments_emitted >= 4 {
                    return Ok(());
                }
                if candidate.priority != priority || !(candidate.accent || candidate.boundary) {
                    continue;
                }
                if !candidate.boundary && scene_mask & (1_u8 << candidate.voice) == 0 {
                    continue;
                }
                // No ornament for a main hit Probability will drop.
                if !candidate.boundary
                    && self.kit.definition.voices[candidate.voice as usize].role != Role::Colotomic
                    && !probability_passes(
                        parameters.probability,
                        self.seed,
                        elapsed + 1,
                        candidate.voice,
                        0,
                    )
                {
                    continue;
                }
                let hash = (hash_step.wrapping_mul(2_654_435_761)
                    ^ (candidate.voice as u64).wrapping_mul(40_503)
                    ^ hash_bar.wrapping_mul(97))
                    % 1000;
                if hash >= probability as u64 {
                    continue;
                }
                selected += 1;
                let mut count: usize = if next_phrase.fill {
                    2 + (hash % 2) as usize
                } else {
                    1 + ((hash >> 3) % 2) as usize
                };
                count = count.min(4 - ornaments_emitted);
                // Spacing ~38 ms at 120 BPM (32% of a step), capped
                // so the whole ornament group fits inside this step
                // at any tempo: lead <= 85% of the step.
                let step_length = parameters.step_length_samples as i32;
                let spacing = (step_length * 32 / 100).max(1);
                while count > 1 && spacing * count as i32 > step_length * 85 / 100 {
                    count -= 1;
                }
                let dynamics =
                    phrase_dynamics(next_bar, next_step, next_phrase, effective.cycle_width);
                let main_offset_milli =
                    (candidate.offset_milli_steps + dynamics.offset_milli_steps).clamp(
                        -MAX_NEGATIVE_OFFSET_MILLI_STEPS,
                        MAX_POSITIVE_OFFSET_MILLI_STEPS,
                    );
                let main_offset = offset_samples(
                    main_offset_milli,
                    parameters.step_length_samples,
                    parameters.pocket,
                )?;
                let ratios: &[u32] = match count {
                    1 => &[500],
                    2 => &[420, 560],
                    _ => &[400, 500, 600],
                };
                for (index, ratio) in ratios.iter().enumerate() {
                    let velocity = (candidate.velocity as u32 * ratio / 1000).clamp(1, 255) as u8;
                    let (mut articulation, _) = self.articulation_for(
                        candidate.voice as usize,
                        elapsed + 1,
                        velocity,
                        true,
                        PhraseDynamics::NEUTRAL,
                        false,
                    );
                    articulation.attack *= 0.88;
                    articulation.brightness *= 0.85;
                    articulation.decay *= 0.72;
                    let lead = spacing * (count - index) as i32;
                    let offset = (step_length + main_offset - lead).max(0);
                    output.push(SequenceEvent {
                        voice: candidate.voice,
                        velocity,
                        time_offset_samples: offset,
                        articulation: articulation.clamped(),
                        gate_scale_milli: 450,
                    })?;
                    ornaments_emitted += 1;
                }
            }
        }
        Ok(())
    }

    fn voice_with_role(&self, role: Role) -> Option<usize> {
        self.kit
            .definition
            .voices
            .iter()
            .position(|voice| voice.role == role)
    }

    /// Voice that carries ornament ghosts: the Shimmer role if the kit
    /// has one, else Key, else the last voice.
    fn ornament_voice(&self) -> Option<usize> {
        self.voice_with_role(Role::Shimmer)
            .or_else(|| self.voice_with_role(Role::Key))
            .or(Some(VOICE_COUNT - 1))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_pattern_voices(
        &self,
        effective: Effective,
        pattern: &Pattern,
        step: u8,
        elapsed: u64,
        phrase: Phrase,
        kotekan_pair: Option<(usize, usize)>,
        scene_mask: u8,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
    ) -> Result<(), SequencerError> {
        let width = effective.pattern_width;
        // Velocity contour follows the musical position. A
        // cropped locked fragment keeps its captured positions;
        // a recomputed narrow window stretches the 16-step
        // contour over the window.
        let contour_step = if effective.locked {
            step
        } else {
            (step as u16 * STEPS_PER_BAR as u16 / effective.cycle_width as u16) as u8
        };
        if let Some((upper, lower)) = kotekan_pair {
            // Phrase rotation moves the union line's gaps in the
            // response bar; assignment parity follows the pattern
            // step, so the alternation stays glued to the line.
            let pattern_step = (step + width - phrase.pair_rotation % width) % width;
            let pattern_bit = 1_u16 << pattern_step;
            let pair_hits =
                pattern.hits[upper] & pattern_bit != 0 || pattern.hits[lower] & pattern_bit != 0;
            if pair_hits {
                // Scene substitution (review K-9): if one pair voice is
                // muted by the scene, the other takes the whole union
                // line instead of half the steps vanishing. Spec 6.3
                // mini-mal usage ("mute one side") still works as a
                // timbre/phase change, and the complementary line
                // survives as one voice.
                let upper_audible = scene_mask & (1_u8 << upper) != 0;
                let lower_audible = scene_mask & (1_u8 << lower) != 0;
                let voice = match (upper_audible, lower_audible) {
                    (true, true) | (false, false) => {
                        if pattern_step % 2 == 0 {
                            upper
                        } else {
                            lower
                        }
                    }
                    (true, false) => upper,
                    (false, true) => lower,
                };
                let upper_hit = pattern.hits[upper] & pattern_bit != 0;
                let lower_hit = pattern.hits[lower] & pattern_bit != 0;
                let velocity = [
                    upper_hit
                        .then(|| self.pattern_velocity(pattern, upper, pattern_bit, contour_step)),
                    lower_hit
                        .then(|| self.pattern_velocity(pattern, lower, pattern_bit, contour_step)),
                ]
                .into_iter()
                .flatten()
                .max()
                .unwrap_or(0);
                let ghost = (!upper_hit || pattern.ghosts[upper] & pattern_bit != 0)
                    && (!lower_hit || pattern.ghosts[lower] & pattern_bit != 0);
                let accent = (upper_hit && pattern.accents[upper] & pattern_bit != 0)
                    || (lower_hit && pattern.accents[lower] & pattern_bit != 0);
                self.push_candidate(
                    candidates,
                    candidate_count,
                    self.candidate(
                        effective.template,
                        voice,
                        velocity,
                        ghost,
                        accent,
                        false,
                        step,
                        kotekan_pair,
                    ),
                )?;
            }
        }

        for voice in 0..VOICE_COUNT {
            if kotekan_pair
                .map(|(upper, lower)| voice == upper || voice == lower)
                .unwrap_or(false)
            {
                continue;
            }
            // Polymeter (spec 6.3 #4): each voice loops its pattern
            // with its own length, so phases drift against the bar
            // and realign only at the LCM. Structural voices keep
            // the 16-step bar. Phrase rotations do not apply here:
            // the drifting phase already phrases, and rotating
            // would fight the loop lengths. The loop window does
            // not apply either (see `effective`).
            let voice_bit = if effective.template == Template::Polymeter {
                let loop_length = polymeter_loop_length(self.kit.definition.voices[voice].role);
                let voice_step = (elapsed % loop_length) as u8;
                1_u16 << voice_step
            } else {
                let rotation = match self.kit.definition.voices[voice].role {
                    Role::Key => phrase.key_rotation,
                    Role::Shimmer => phrase.shimmer_rotation,
                    Role::KotekanUpper | Role::KotekanLower => phrase.pair_rotation,
                    _ => 0,
                };
                let pattern_step = (step + width - rotation % width) % width;
                1_u16 << pattern_step
            };
            if pattern.hits[voice] & voice_bit == 0 {
                continue;
            }
            let ghost = pattern.ghosts[voice] & voice_bit != 0;
            let accent = pattern.accents[voice] & voice_bit != 0;
            let velocity = self.pattern_velocity(pattern, voice, voice_bit, contour_step);
            self.push_candidate(
                candidates,
                candidate_count,
                self.candidate(
                    effective.template,
                    voice,
                    velocity,
                    ghost,
                    accent,
                    false,
                    step,
                    kotekan_pair,
                ),
            )?;
        }
        Ok(())
    }

    /// Velocity with a designed accent hierarchy (groove batch):
    /// the bar has a weight map (downbeat > half-bar > beats >
    /// offbeat 8ths > 16ths, with anticipation steps lifted), the
    /// accent flag adds on top, and ghosts sit at 55% — about
    /// -8 dB under the same step's normal hit through the
    /// 1.5-power velocity curve. An accent on the same step wins
    /// over the ghost flag.
    fn pattern_velocity(&self, pattern: &Pattern, voice: usize, step_bit: u16, step: u8) -> u8 {
        let base = pattern.velocities[voice] as u32;
        let mut velocity = base * ACCENT_CONTOUR_MILLI[step as usize] as u32 / 1000;
        let accent = pattern.accents[voice] & step_bit != 0;
        if accent {
            velocity += 24;
        } else if pattern.ghosts[voice] & step_bit != 0 {
            velocity = velocity * 55 / 100;
        }
        velocity.clamp(1, u8::MAX as u32) as u8
    }

    #[allow(clippy::too_many_arguments)]
    fn candidate(
        &self,
        template: Template,
        voice: usize,
        velocity: u8,
        ghost: bool,
        accent: bool,
        boundary: bool,
        step: u8,
        kotekan_pair: Option<(usize, usize)>,
    ) -> CandidateEvent {
        let role = self.kit.definition.voices[voice].role;
        // Correlated microtiming (groove batch): offsets are a
        // deterministic function of template, role, and step
        // position — the same every cycle, so the ear learns the
        // groove. Swing delays offbeats; voice character pushes
        // the kotekan upper and drags the lower (the pair skew is
        // the template's core, spec 6.3), shimmer lays back most.
        // Straight stays exactly on grid at any Pocket.
        let swing = swing_milli_steps(step);
        let character = character_milli_steps(role);
        let offset_milli_steps = match template {
            Template::Straight | Template::Reserved7 | Template::Reserved8 => 0,
            Template::RominimalWobble => {
                swing * 7 / 10 + character + wobble_milli_steps(step, voice)
            }
            Template::Broken => swing + character + broken_milli_steps(step, voice),
            Template::Kotekan => {
                if kotekan_pair
                    .map(|(upper, lower)| voice == upper || voice == lower)
                    .unwrap_or(false)
                {
                    character + swing * 3 / 5
                } else {
                    swing + character
                }
            }
            // Polymeter layers carry the same microtiming design;
            // Pocket audibly applies here too (owner feedback
            // 2026-12-18). Swing follows the bar step, so layers
            // lean together even as their loop phases drift.
            Template::Polymeter => swing + character,
            Template::ColotomicCycle => swing / 2 + character,
        };
        CandidateEvent {
            voice: voice as u8,
            velocity,
            offset_milli_steps: if boundary {
                0
            } else {
                offset_milli_steps.clamp(
                    -MAX_NEGATIVE_OFFSET_MILLI_STEPS,
                    MAX_POSITIVE_OFFSET_MILLI_STEPS,
                )
            },
            priority: self.kit.definition.voices[voice].priority,
            ghost,
            accent,
            boundary,
            structural: false,
        }
    }

    /// Tihai Engine (advanced batch): three statements of a
    /// motif derived from current state in the final span of
    /// the cycle, landing exactly on the next cycle head.
    /// Armed by INTERACTION >= 96. Structural priority:
    /// bypasses Probability, respects Scene, merges with
    /// existing pattern hits instead of displacing them.
    fn add_tihai(
        &mut self,
        effective: Effective,
        cycle_step: u64,
        step: u8,
        scene_mask: u8,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
    ) -> Result<(), SequencerError> {
        let width = effective.cycle_width;
        if effective.parameters.interaction < 96 || width < 8 {
            return Ok(());
        }
        // Landing: owed only if statements sounded last cycle.
        if cycle_step == 0 {
            if self.tihai_pending {
                self.tihai_pending = false;
                if let Some(voice) = self
                    .voice_with_role(Role::Foundation)
                    .or_else(|| self.voice_with_role(Role::Key))
                {
                    if scene_mask & (1_u8 << voice) != 0 {
                        let mut candidate = self.candidate(
                            effective.template,
                            voice,
                            240,
                            false,
                            true,
                            false,
                            step,
                            None,
                        );
                        candidate.structural = true;
                        candidate.offset_milli_steps = 0;
                        self.push_candidate(candidates, candidate_count, candidate)?;
                    }
                }
            }
            return Ok(());
        }
        let statement_len = (width / 4) as u64;
        let span = statement_len * 3;
        let cycle_len = effective.cycle_len();
        if cycle_step < cycle_len - span {
            return Ok(());
        }
        let pos = cycle_step - (cycle_len - span);
        let rep = (pos / statement_len) as usize;
        let offset = pos % statement_len;
        let is_hit =
            offset == 0 || offset == statement_len - 1 || (statement_len >= 4 && offset == 1);
        if !is_hit {
            return Ok(());
        }
        // Motif voices by role, rotated per repetition; Ghost
        // Memory breaks ties toward the least-heard voice.
        let roles = [Role::Key, Role::KotekanUpper, Role::Shimmer];
        let hit_index = if offset == 0 {
            0
        } else if offset == 1 && statement_len >= 4 {
            1
        } else {
            2
        };
        let mut chosen: Option<usize> = None;
        for turn in 0..roles.len() {
            let role = roles[(rep + hit_index + turn) % roles.len()];
            if let Some(voice) = self.voice_with_role(role) {
                if scene_mask & (1_u8 << voice) == 0 {
                    continue;
                }
                chosen = Some(match chosen {
                    None => voice,
                    Some(current) if self.memory_heat[voice] < self.memory_heat[current] - 1.0 => {
                        voice
                    }
                    Some(current) => current,
                });
                if turn == 0 {
                    break;
                }
            }
        }
        let Some(voice) = chosen else {
            return Ok(());
        };
        let density_scale = 0.55 + 0.45 * effective.parameters.density as f32 / 255.0;
        let rep_scale = [0.80f32, 0.95, 1.15][rep.min(2)];
        let velocity = (205.0 * density_scale * rep_scale).clamp_f32(1.0, 255.0) as u8;
        let mut candidate = self.candidate(
            effective.template,
            voice,
            velocity,
            false,
            rep == 2 && offset == statement_len - 1,
            false,
            step,
            None,
        );
        candidate.structural = true;
        self.push_candidate(candidates, candidate_count, candidate)?;
        self.tihai_pending = true;
        Ok(())
    }

    fn add_colotomic_boundaries(
        &self,
        effective: Effective,
        cycle_step: u64,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
    ) -> Result<(), SequencerError> {
        // Boundary periods scale with the window: beat, window
        // bar, and the full 4-bar cycle (4/16/64 at full width).
        let periods = [
            4_u64,
            effective.cycle_width as u64,
            effective.cycle_width as u64 * 4,
        ];
        for level in 0..periods.len() {
            if cycle_step % periods[level] != 0 {
                continue;
            }
            if let Some(voice) = self.kit.colotomic_voices[level] {
                self.push_candidate(
                    candidates,
                    candidate_count,
                    self.candidate(
                        effective.template,
                        voice as usize,
                        COLOTOMIC_VELOCITIES[level],
                        false,
                        true,
                        true,
                        0,
                        None,
                    ),
                )?;
            }
        }
        Ok(())
    }

    fn push_candidate(
        &self,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
        candidate: CandidateEvent,
    ) -> Result<(), SequencerError> {
        if let Some(existing) = candidates[..*candidate_count]
            .iter_mut()
            .find(|existing| existing.voice == candidate.voice)
        {
            existing.velocity = existing.velocity.max(candidate.velocity);
            existing.ghost &= candidate.ghost;
            existing.accent |= candidate.accent;
            existing.boundary |= candidate.boundary;
            existing.structural |= candidate.structural;
            if existing.boundary {
                existing.offset_milli_steps = 0;
                existing.ghost = false;
            }
            return Ok(());
        }
        if *candidate_count >= candidates.len() {
            return Err(SequencerError::OutputOverflow);
        }
        candidates[*candidate_count] = candidate;
        *candidate_count += 1;
        Ok(())
    }
}

/// Accent weight map of the 16-step bar, in milli-units. Downbeat
/// heaviest, half-bar next, beats, offbeat 8ths, then 16ths;
/// anticipation steps (3, 7, 11, 14, 15) are lifted so syncopation
/// speaks instead of mumbling.
const ACCENT_CONTOUR_MILLI: [u16; 16] = [
    1000, 600, 760, 680, // beat 1
    880, 600, 760, 680, // beat 2
    940, 600, 760, 680, // beat 3
    880, 600, 800, 720, // beat 4 (14/15 anticipate the next bar)
];

/// Per-step phrase dynamics (item 4), derived from the bar's
/// phrase shape plus position within the bar.
#[derive(Clone, Copy)]
struct PhraseDynamics {
    offset_milli_steps: i16,
    brightness_milli: u32,
    decay_milli: u32,
    attack_milli: u32,
}

impl PhraseDynamics {
    const NEUTRAL: Self = Self {
        offset_milli_steps: 0,
        brightness_milli: 1000,
        decay_milli: 1000,
        attack_milli: 1000,
    };
}

fn phrase_dynamics(bar: u64, step: u8, phrase: Phrase, width: u8) -> PhraseDynamics {
    let mut dynamics = PhraseDynamics {
        offset_milli_steps: phrase.offset_milli_steps,
        brightness_milli: phrase.brightness_milli,
        decay_milli: phrase.decay_milli,
        attack_milli: phrase.attack_milli,
    };
    match bar % 4 {
        // Apex approach: the second half of the response bar
        // pushes harder and brightens toward the fill.
        2 if step >= width / 2 => {
            dynamics.offset_milli_steps -= 15;
            dynamics.brightness_milli = 1080;
        }
        // Fill: post-apex relaxation gives way to the fill's
        // forward lean in the second half.
        3 if step >= width / 2 => {
            dynamics.offset_milli_steps = -25;
            dynamics.brightness_milli = 1040;
            dynamics.decay_milli = 950;
            dynamics.attack_milli = 1020;
        }
        _ => {}
    }
    dynamics
}

/// 4-bar phrase shape (groove batch). Deterministic: statement,
/// relaxation (sparser morph, see `morph_density`), response
/// (rotated lines), breath + fill.
#[derive(Clone, Copy)]
struct Phrase {
    pair_rotation: u8,
    key_rotation: u8,
    shimmer_rotation: u8,
    /// Bar-level velocity contour (milli-units), applied to
    /// non-boundary hits so the phrase shape is audible even at
    /// Density settings where nothing thins.
    velocity_milli: u32,
    /// Phrase dynamics (item 4): timing lean, brightness, decay,
    /// and attack shaping for this bar of the cycle. Apex bars
    /// push and brighten; relaxation bars lay back, soften, and
    /// ring longer. Offsets are milli-steps at full Pocket and
    /// ride inside the pocket bounds.
    offset_milli_steps: i16,
    brightness_milli: u32,
    decay_milli: u32,
    attack_milli: u32,
    fill: bool,
    foundation_pickup: bool,
}

impl Phrase {
    fn for_bar(bar: u64) -> Self {
        match bar % 4 {
            0 => Self {
                pair_rotation: 0,
                key_rotation: 0,
                shimmer_rotation: 0,
                velocity_milli: 1000,
                offset_milli_steps: 0,
                brightness_milli: 1000,
                decay_milli: 1000,
                attack_milli: 1000,
                fill: false,
                foundation_pickup: false,
            },
            1 => Self {
                pair_rotation: 0,
                key_rotation: 0,
                shimmer_rotation: 1,
                velocity_milli: 940,
                offset_milli_steps: 15,
                brightness_milli: 950,
                decay_milli: 1050,
                attack_milli: 970,
                fill: false,
                foundation_pickup: false,
            },
            2 => Self {
                // Response: the pair line's gaps move one step
                // (which also swaps which voice takes which
                // position), the key line answers from a rotated
                // position.
                pair_rotation: 1,
                key_rotation: 2,
                shimmer_rotation: 0,
                velocity_milli: 1030,
                offset_milli_steps: -20,
                brightness_milli: 1060,
                decay_milli: 980,
                attack_milli: 1020,
                fill: false,
                foundation_pickup: false,
            },
            _ => Self {
                pair_rotation: 0,
                key_rotation: 2,
                shimmer_rotation: 3,
                velocity_milli: 1000,
                offset_milli_steps: 20,
                brightness_milli: 960,
                decay_milli: 1100,
                attack_milli: 950,
                fill: true,
                foundation_pickup: true,
            },
        }
    }
}

/// Swing component: offbeat 16ths delay most, offbeat 8ths half.
/// At full Pocket the odd-step delay is 300 milli-steps, just
/// under triplet swing (333); with voice character on top the
/// laid-back voices reach the 360 cap.
fn swing_milli_steps(step: u8) -> i16 {
    match step % 4 {
        1 | 3 => 300,
        2 => 150,
        _ => 0,
    }
}

/// Per-role timing character at full Pocket: the kotekan upper
/// pushes, the lower drags (relative skew 190 milli-steps — the
/// pair's identity, spec 6.3), shimmer lays back most, structural
/// voices stay anchored.
fn character_milli_steps(role: Role) -> i16 {
    match role {
        Role::Colotomic => 0,
        Role::Foundation => -10,
        Role::KotekanUpper => -80,
        Role::KotekanLower => 110,
        Role::Key => 40,
        Role::Shimmer => 130,
    }
}

/// Small deterministic per-voice wobble for the Wobble template:
/// a fixed 4-step cycle per voice, not per-hit randomness.
fn wobble_milli_steps(step: u8, voice: usize) -> i16 {
    match (step as usize + voice) % 4 {
        0 => 30,
        1 => -30,
        2 => 15,
        _ => -15,
    }
}

/// Broken template irregularity: a fixed hash-like table over
/// (step, voice), same every bar, range -140..=+140 milli-steps
/// before clamping to the design bounds.
fn broken_milli_steps(step: u8, voice: usize) -> i16 {
    (((step as usize * 7 + voice * 5) % 9) as i16) * 35 - 140
}

/// Deterministic per-hit probability gate. The hash mixes the
/// sequencer seed with the absolute step (so successive cycles
/// of a locked phrase draw differently), voice, and subdivision;
/// same inputs always give the same answer, which keeps tests
/// and renders reproducible. Probability 255 always passes,
/// 0 never (boundary hits bypass this entirely at the call site).
fn probability_passes(probability: u8, seed: u32, step: u64, voice: u8, subdivision: u8) -> bool {
    if probability == u8::MAX {
        return true;
    }
    if probability == 0 {
        return false;
    }
    let mut hash = seed ^ 0x9E37_79B9;
    hash = next_random(hash ^ (step as u32).wrapping_mul(2_654_435_761));
    hash = next_random(hash ^ ((step >> 32) as u32).wrapping_mul(40_503));
    hash = next_random(
        hash ^ (voice as u32).wrapping_mul(0x85EB_CA6B)
            ^ (subdivision as u32).wrapping_mul(0x27D4_EB2F),
    );
    (hash >> 24) as u8 <= probability
}

/// Morph density for one step: Density scaled by Irama
/// (double-time pushes hit counts up, half-time pulls them
/// down), capped at full, then nudged by the 4-bar phrase —
/// the relaxation bar breathes sparser, the fill bar pulls
/// back then surges denser in its second half. This replaces
/// the old per-hit threshold shifts: phrase breathing now
/// adds/removes whole Euclidean hits in priority order.
fn morph_density(bar: u64, step: u8, parameters: SequenceParameters, width: u8) -> u8 {
    let base = effective_density(parameters.density, parameters.irama).min(255) as i16;
    let phrase_offset = match bar % 4 {
        1 => -12,
        3 if step >= width / 2 => 32,
        3 => -24,
        _ => 0,
    };
    (base + phrase_offset).clamp(0, 255) as u8
}

/// Materialize the pattern at morph density `morph`: each role
/// takes the first k priority-order steps at its rotation,
/// where k morphs with Density. Pure and cheap (table lookup),
/// so the sequencer rebuilds it per step and Density changes
/// commit continuously with no pattern reset.
fn build_pattern(kit: &SequencerKit, spec: &PatternSpec, morph: u8) -> Pattern {
    build_pattern_window(kit, spec, morph, STEPS_PER_BAR, 0)
}

/// Materialize at a loop-window width: role hit counts scale
/// with the width and placement recomputes from the width's
/// priority order, so a narrowed unlocked loop stays evenly
/// distributed instead of merely cropping the 16-step shape.
fn build_pattern_window(
    kit: &SequencerKit,
    spec: &PatternSpec,
    morph: u8,
    width: u8,
    rotation: u8,
) -> Pattern {
    let width_mask = ((1_u32 << width) - 1) as u16;
    let boundary_mask = (1_u16 << 0) | (1_u16 << (width / 2));
    let mut pattern = Pattern {
        hits: [0; VOICE_COUNT],
        ghosts: [0; VOICE_COUNT],
        accents: [0; VOICE_COUNT],
        velocities: spec.velocities,
    };
    let pair_union = nested_mask_window(
        hits_for_density(scaled_k_max(spec.pair.k_max, width), morph),
        spec.pair.rotation.wrapping_add(rotation),
        width,
    );
    for (voice, personality) in kit.definition.voices.iter().enumerate() {
        match personality.role {
            // Structural anchor: E(2,width) at rotation 0, fixed
            // hit count — the cycle boundary the rotated voices
            // lean against. Density never morphs it away.
            Role::Colotomic => {
                pattern.hits[voice] = boundary_mask;
                pattern.accents[voice] = boundary_mask;
            }
            Role::Foundation => {
                pattern.hits[voice] = nested_mask_window(
                    hits_for_density(scaled_k_max(spec.foundation.k_max, width), morph),
                    spec.foundation.rotation.wrapping_add(rotation),
                    width,
                );
                // Accents: the anchor hit (first to appear as
                // Density rises) plus any hit landing on the
                // window boundary.
                pattern.accents[voice] = pattern.hits[voice]
                    & (boundary_mask
                        | (1_u16 << (spec.foundation.rotation.wrapping_add(rotation) % width)));
            }
            // The union line, split complementarily: upper takes
            // even steps, lower odd steps. In the Kotekan template
            // the routing re-derives this from the union; in other
            // templates each side simply plays its half. Boundary
            // hits accent whichever side owns them.
            Role::KotekanUpper => {
                pattern.hits[voice] = pair_union & 0x5555 & width_mask;
                pattern.accents[voice] = pair_union & 0x0001;
            }
            Role::KotekanLower => {
                pattern.hits[voice] = pair_union & (0xAAAA & width_mask);
                pattern.accents[voice] = pair_union & (1_u16 << (width / 2));
            }
            Role::Key => {
                pattern.hits[voice] = nested_mask_window(
                    hits_for_density(scaled_k_max(spec.key.k_max, width), morph),
                    spec.key.rotation.wrapping_add(rotation),
                    width,
                );
                // Odd-step key hits are ghosts; even-step hits
                // speak, and the anchor hit accents.
                pattern.ghosts[voice] = pattern.hits[voice] & 0xAAAA;
                pattern.accents[voice] = pattern.hits[voice]
                    & (1_u16 << (spec.key.rotation.wrapping_add(rotation) % width));
            }
            Role::Shimmer => {
                pattern.hits[voice] = nested_mask_window(
                    hits_for_density(scaled_k_max(spec.shimmer.k_max, width), morph),
                    spec.shimmer.rotation.wrapping_add(rotation),
                    width,
                );
                pattern.ghosts[voice] = pattern.hits[voice];
            }
        }
    }
    pattern
}

/// Resolve a pattern source to Euclidean role parameters. The
/// seed rotates the decorative lines a little (deterministic
/// variation between power cycles / pattern reseeds); the
/// foundation and pair rotations are the preset's identity and
/// stay put.
fn spec_for_source(source: PatternSource, seed: u32) -> Result<PatternSpec, SequencerError> {
    match source {
        PatternSource::Preset(index) => {
            let mut spec = *PATTERN_PRESETS
                .get(index as usize)
                .ok_or(SequencerError::InvalidPattern)?;
            spec.key.rotation = (spec.key.rotation + (seed % 3) as u8) % STEPS_PER_BAR;
            spec.shimmer.rotation =
                (spec.shimmer.rotation + ((seed >> 3) % 4) as u8) % STEPS_PER_BAR;
            Ok(spec)
        }
        PatternSource::Seeded => {
            // Euclidean parameters drawn from musical ranges,
            // deterministic per seed. Foundation anchors come
            // from syncopated positions only, so a seeded low
            // voice never lands on four-on-the-floor either.
            let mut random = seed.wrapping_add(0x9E37_79B9);
            let mut draw = |span: u32| {
                random = next_random(random);
                (random >> 24) % span
            };
            Ok(PatternSpec {
                foundation: RoleSpec {
                    k_max: 5 + draw(3) as u8, // 5..=7
                    rotation: [1, 3, 6, 9, 11, 14][draw(6) as usize],
                },
                pair: RoleSpec {
                    k_max: 12 + draw(3) as u8, // 12..=14
                    rotation: draw(8) as u8,
                },
                key: RoleSpec {
                    k_max: 5 + draw(3) as u8, // 5..=7
                    rotation: draw(16) as u8,
                },
                shimmer: RoleSpec {
                    k_max: 8 + draw(3) as u8, // 8..=10
                    rotation: draw(16) as u8,
                },
                velocities: [240, 216, 184, 176, 128, 112],
            })
        }
    }
}

fn next_random(mut value: u32) -> u32 {
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    value
}

fn polymeter_loop_length(role: Role) -> u64 {
    match role {
        Role::Colotomic | Role::Foundation | Role::Shimmer => 16,
        Role::KotekanUpper => 5,
        Role::KotekanLower => 7,
        Role::Key => 9,
    }
}

fn irama_ratio_q8(irama: u8) -> u16 {
    if irama <= 127 {
        128 + (irama as u16 * 128 / 127)
    } else {
        256 + ((irama - 128) as u16 * 256 / 127)
    }
}

/// Effective density before the morph cap. Irama double-time can
/// push this past 255 (up to 510); `morph_density` caps it, and
/// the double state additionally adds an ornament ghost in
/// `process`, so it stays audible at Density max.
fn effective_density(density: u8, irama: u8) -> u16 {
    (density as u32 * irama_ratio_q8(irama) as u32 / 256) as u16
}

pub fn felt_tempo_milli_bpm(base_tempo_milli_bpm: u64, irama: u8) -> Result<u64, SequencerError> {
    let tempo = base_tempo_milli_bpm as u128 * irama_ratio_q8(irama) as u128 / 256;
    u64::try_from(tempo).map_err(|_| SequencerError::TimeOverflow)
}

/// Pocket knob curve (spec 6.2: exponential, fine resolution at
/// the subtle end). Returns a Q8 scale 0..=256 applied to the
/// design offsets: knob 0.25 -> 18% of design, 0.55 -> 29%,
/// 0.75 -> 52%, full -> 100%. The musical swing range sits in
/// the upper half of the knob without making the lower half
/// jumpy.
fn pocket_curve_q8(pocket: u8) -> u32 {
    if pocket == 0 {
        return 0;
    }
    if pocket == u8::MAX {
        return 256;
    }
    let x = pocket as f32 / u8::MAX as f32;
    let y = (libm::expf(2.2 * x) - 1.0) / (libm::expf(2.2) - 1.0);
    (y * 256.0 + 0.5) as u32
}

fn offset_samples(
    offset_milli_steps: i16,
    step_length_samples: u32,
    pocket: u8,
) -> Result<i32, SequencerError> {
    let numerator =
        step_length_samples as i64 * offset_milli_steps as i64 * pocket_curve_q8(pocket) as i64;
    let offset = numerator / 256_000;
    i32::try_from(offset).map_err(|_| SequencerError::TimeOverflow)
}

/// Largest negative Pocket offset magnitude, in samples, for a
/// step of `step_length_samples` — the lookahead bound.
///
/// Design offsets are clamped to
/// `-MAX_NEGATIVE_OFFSET_MILLI_STEPS..=MAX_POSITIVE_OFFSET_MILLI_STEPS`
/// milli-steps and scaled by the Pocket curve (max 256/256 at
/// full knob), so no emitted offset is ever below
/// `-floor(step_length * 140 / 1000)`. The groovebox delays the
/// audible grid by exactly this amount — the minimum that lets
/// pushing voices sound early relative to the grid without ever
/// being scheduled in the past. The positive (swing) side is
/// deeper (+360 milli-steps) and costs no latency. At 120 BPM
/// the grid delay is 17.5 ms (60 BPM: 35 ms, 240 BPM: 8.75 ms).
pub fn max_pocket_offset_samples(step_length_samples: u32) -> u32 {
    (step_length_samples as u64 * MAX_NEGATIVE_OFFSET_MILLI_STEPS as u64 / 1000) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use crate::clock::ClockEvent;
    use std::vec::Vec;

    fn sequencer(source: PatternSource, seed: u32, template: Template) -> Sequencer {
        Sequencer::new(source, seed, template, METAL_SEQUENCER_KIT).unwrap()
    }

    fn event(bar: u64, step: u8) -> ClockEvent {
        ClockEvent {
            bar,
            step,
            subdivision: 0,
            sample: (bar * STEPS_PER_BAR as u64 + step as u64) * 3_000,
        }
    }

    fn params(density: u8, scene_index: u8, pocket: u8) -> SequenceParameters {
        SequenceParameters {
            density,
            scene_index,
            pocket,
            irama: 128,
            step_length_samples: 3_000,
            rotation: 0,
            probability: u8::MAX,
            interaction: 0,
        }
    }

    #[test]
    fn identical_seed_produces_identical_pattern_and_events() {
        let mut first = sequencer(
            PatternSource::Seeded,
            0x1234_5678,
            Template::RominimalWobble,
        );
        let mut second = sequencer(
            PatternSource::Seeded,
            0x1234_5678,
            Template::RominimalWobble,
        );
        assert_eq!(first.pattern(), second.pattern());
        for step in 0..STEPS_PER_BAR {
            assert_eq!(
                first.process(event(0, step), params(192, 0, 180)).unwrap(),
                second.process(event(0, step), params(192, 0, 180)).unwrap()
            );
        }
    }

    #[test]
    fn ghost_steps_are_quieter_than_normal_and_accent_steps() {
        // Batch 6.5 audit: the ghost flag only affected density
        // thinning; ghost and normal hits were 0 dB apart. Groove
        // batch: velocity also follows the bar accent contour, so
        // the same voice speaks at different weights by position.
        // Euclidean foundation batch: preset 0, seed 0x1357 puts
        // key (rotation 6) hits on steps 0/2/6/8/10/13 (13 ghost)
        // and shimmer (rotation 5) ghosts incl. step 5, at full
        // morph density (the pattern cache before any step).
        let mut sequencer = sequencer(PatternSource::Preset(0), 0x1357, Template::Straight);
        let pattern = *sequencer.pattern();
        let ghost = sequencer.pattern_velocity(&pattern, 4, 1 << 13, 13);
        let ghost_shimmer = sequencer.pattern_velocity(&pattern, 5, 1 << 5, 5);
        let normal = sequencer.pattern_velocity(&pattern, 2, 1 << 2, 2);
        let accent = sequencer.pattern_velocity(&pattern, 2, 1 << 0, 0);
        // 128 * 600/1000 * 55/100 = 41; 112 * 600/1000 * 55/100 = 36;
        // 184 * 760/1000 = 139; 184 * 1000/1000 + 24 = 208.
        assert_eq!(ghost, 41);
        assert_eq!(ghost_shimmer, 36);
        assert_eq!(normal, 139);
        assert_eq!(accent, 208);
        assert!(ghost < normal && normal < accent);
        // Through the 1.5-power velocity curve, ghost sits roughly
        // 13 dB under accent: (41/208)^1.5 = 0.087.
        let ratio = (ghost as f32 / accent as f32).powf(1.5);
        assert!((0.05..0.2).contains(&ratio), "ghost/accent ratio={ratio}");
        // The emitted events carry the ghost velocity too.
        let events = sequencer.process(event(0, 13), params(255, 0, 0)).unwrap();
        let voice4 = events
            .as_slice()
            .iter()
            .find(|event| event.voice == 4 && event.gate_scale_milli == 1000)
            .expect("voice 4 hits step 13");
        assert_eq!(voice4.velocity, 41);
    }

    #[test]
    fn kotekan_partitions_pair_hits_without_losing_their_union() {
        let mut sequencer = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let pair = sequencer.kit.kotekan_pair().unwrap();
        let mut source_union = 0_u16;
        let mut output_union = 0_u16;
        for step in 0..STEPS_PER_BAR {
            let bit = 1_u16 << step;
            let original_hit =
                (sequencer.pattern.hits[pair.0] | sequencer.pattern.hits[pair.1]) & bit != 0;
            if original_hit {
                source_union |= bit;
            }
            let output = sequencer
                .process(event(0, step), params(u8::MAX, 0, 0))
                .unwrap();
            let mut pair_count = 0;
            let mut pair_voice = None;
            for item in output
                .as_slice()
                .iter()
                .filter(|item| item.voice as usize == pair.0 || item.voice as usize == pair.1)
            {
                pair_count += 1;
                pair_voice = Some(item.voice as usize);
            }
            assert!(pair_count <= 1, "step={step}");
            if let Some(voice) = pair_voice {
                output_union |= bit;
                assert_eq!(voice, if step % 2 == 0 { pair.0 } else { pair.1 });
            }
            assert_eq!(original_hit, pair_count != 0, "step={step}");
        }
        assert_eq!(source_union, output_union);
    }

    #[test]
    fn kotekan_falls_back_when_the_kit_has_no_compatible_pair() {
        let mut kit = METAL_SEQUENCER_KIT;
        kit.definition.voices[2].role = Role::Key;
        kit.definition.voices[3].role = Role::Key;
        let mut sequencer =
            Sequencer::new(PatternSource::Preset(0), 0x1357, Template::Kotekan, kit).unwrap();
        assert_eq!(sequencer.kit.kotekan_pair(), None);
        let step = 3;
        let output = sequencer
            .process(event(0, step), params(u8::MAX, 0, 0))
            .unwrap();
        let expected = (0..VOICE_COUNT).fold(0_u8, |mask, voice| {
            if sequencer.pattern.hits[voice] & (1_u16 << step) != 0 {
                mask | (1_u8 << voice)
            } else {
                mask
            }
        });
        let actual = output
            .as_slice()
            .iter()
            .fold(0_u8, |mask, item| mask | (1_u8 << item.voice));
        assert_eq!(actual, expected);
    }

    #[test]
    fn colotomic_hierarchy_realigns_at_reset_bar_head() {
        let mut sequencer = sequencer(PatternSource::Preset(1), 0xCAFE, Template::ColotomicCycle);
        let mut clock = crate::clock::ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.on_external_pulse(0).unwrap();
        clock.on_external_pulse(24_000).unwrap();
        clock.on_external_pulse(48_000).unwrap();
        let mut before_reset_event = None;
        while let Some(clock_event) = clock.poll(48_000).unwrap() {
            before_reset_event = Some(clock_event);
        }
        let before_reset = sequencer
            .process(
                before_reset_event.expect("step events should be emitted"),
                params(0, 1, 255),
            )
            .unwrap();
        // Euclidean foundation batch: at Density 0 the colotomic
        // anchor (voice 0, steps 0/8) still sounds alongside the
        // boundary hierarchy — boundary voices survive Density
        // (spec 4.4.1) instead of thinning away.
        assert_eq!(before_reset.as_slice().len(), 2);
        assert!(before_reset.as_slice().iter().any(|item| item.voice == 5));
        assert!(before_reset.as_slice().iter().any(|item| item.voice == 0));

        clock.reset(60_000).unwrap();
        assert!(clock.poll(60_000).unwrap().is_none());
        clock.on_external_pulse(72_000).unwrap();
        let reset_event = clock
            .poll(72_000)
            .unwrap()
            .expect("next click pulse after reset should emit a bar-head event");
        assert_eq!((reset_event.bar, reset_event.step), (0, 0));
        let after_reset = sequencer.process(reset_event, params(0, 1, 255)).unwrap();
        for voice in METAL_SEQUENCER_KIT.colotomic_voices.into_iter().flatten() {
            assert!(
                after_reset
                    .as_slice()
                    .iter()
                    .any(|item| item.voice == voice),
                "boundary voice {voice} missing after reset"
            );
        }
        assert_eq!(after_reset.as_slice().len(), 3);
    }

    #[test]
    fn density_is_monotonic_and_keeps_boundary_voices() {
        let mut sequencer = sequencer(PatternSource::Preset(0), 0xABCD, Template::ColotomicCycle);
        let mut previous_count = 0;
        for density in 0..=u8::MAX {
            let mut count = 0;
            for step in 0..STEPS_PER_BAR {
                count += sequencer
                    .process(event(0, step), params(density, 3, 0))
                    .unwrap()
                    .as_slice()
                    .len();
            }
            assert!(count >= previous_count, "density={density}");
            previous_count = count;
        }
        assert!(previous_count > 0);
    }

    #[test]
    fn pocket_zero_is_exactly_on_grid() {
        let mut sequencer = sequencer(PatternSource::Preset(0), 0xAA55, Template::RominimalWobble);
        let output = sequencer
            .process(event(0, 3), params(u8::MAX, 0, 0))
            .unwrap();
        assert!(!output.as_slice().is_empty());
        assert!(output
            .as_slice()
            .iter()
            .all(|item| item.time_offset_samples == 0));
    }

    #[test]
    fn max_pocket_offset_bounds_every_template_offset() {
        for step_length in [1_u32, 100, 6_000, 11_948, 47_793, 1_000_000] {
            let bound = max_pocket_offset_samples(step_length) as i32;
            // The negative design bound attains the lookahead bound
            // exactly at full Pocket; the positive (swing) side is
            // deeper and costs no latency.
            assert_eq!(
                offset_samples(-MAX_NEGATIVE_OFFSET_MILLI_STEPS, step_length, u8::MAX).unwrap(),
                -bound,
                "step_length={step_length}"
            );
            assert_eq!(
                offset_samples(MAX_POSITIVE_OFFSET_MILLI_STEPS, step_length, u8::MAX).unwrap(),
                (step_length as i64 * MAX_POSITIVE_OFFSET_MILLI_STEPS as i64 / 1000) as i32,
                "step_length={step_length}"
            );
        }
        // 120 BPM at 48 kHz: a 16th-note step is 6,000 samples
        // (125 ms), so the grid delay is 840 samples (17.5 ms) and
        // the deepest swing offset is 2,160 samples (45 ms).
        assert_eq!(max_pocket_offset_samples(6_000), 840);
        // Exhaustively: no template/bar/step/voice emits an offset
        // below the bound at any Pocket setting (batch 2 lookahead
        // correctness at the new depth).
        for template in [
            Template::Straight,
            Template::RominimalWobble,
            Template::Broken,
            Template::Polymeter,
            Template::Kotekan,
            Template::ColotomicCycle,
        ] {
            let mut seq = sequencer(PatternSource::Preset(0), 0x1357, template);
            for pocket in [0_u8, 64, 140, 200, 255] {
                let bound = max_pocket_offset_samples(3_000) as i32;
                for bar in 0..8 {
                    for step in 0..STEPS_PER_BAR {
                        let output = seq
                            .process(event(bar, step), params(255, 0, pocket))
                            .unwrap();
                        for item in output.as_slice() {
                            assert!(
                                item.time_offset_samples >= -bound,
                                "{template:?} pocket={pocket} bar={bar} step={step} offset {} below bound {}",
                                item.time_offset_samples,
                                -bound
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn pocket_curve_is_exponential_and_monotonic() {
        assert_eq!(pocket_curve_q8(0), 0);
        assert_eq!(pocket_curve_q8(255), 256);
        let mut previous = 0;
        for pocket in 0..=255_u8 {
            let scale = pocket_curve_q8(pocket);
            assert!(scale >= previous, "pocket={pocket}");
            previous = scale;
        }
        // Fine control at the subtle end, deep swing at the top:
        // quarter knob is under a fifth of the design offsets,
        // the demo position (0.55) is under a third.
        assert!(pocket_curve_q8(64) < 256 / 5);
        assert!(pocket_curve_q8(140) < 256 / 3);
        assert!(pocket_curve_q8(191) > 256 / 2);
    }

    #[test]
    fn polymeter_pocket_offsets_apply_within_lookahead_bound() {
        // Owner feedback 2026-12-18: Pocket did nothing in the
        // Polymeter template because its offsets were 0. Groove
        // batch: swing + voice character, asymmetric — the upper
        // pushes (negative on beats), laid-back layers exceed the
        // negative bound on the positive side, Pocket 0 stays
        // grid-exact, and nothing crosses the lookahead bound.
        let mut poly = sequencer(PatternSource::Preset(0), 0x1357, Template::Polymeter);
        let step_length = params(255, 0, 255).step_length_samples;
        let bound = max_pocket_offset_samples(step_length) as i32;
        let mut saw_push = false;
        let mut saw_deep_swing = false;
        for bar in 0..4 {
            for step in 0..STEPS_PER_BAR {
                let output = poly.process(event(bar, step), params(255, 0, 255)).unwrap();
                for item in output.as_slice() {
                    assert!(
                        item.time_offset_samples >= -bound,
                        "offset {} below lookahead bound {}",
                        item.time_offset_samples,
                        -bound
                    );
                    if item.voice == 2 && item.time_offset_samples < 0 {
                        saw_push = true;
                    }
                    if item.time_offset_samples > bound {
                        saw_deep_swing = true;
                    }
                }
                // Pocket 0 is grid-exact in this template too.
                let on_grid = poly.process(event(bar, step), params(255, 0, 0)).unwrap();
                assert!(on_grid
                    .as_slice()
                    .iter()
                    .all(|item| { item.gate_scale_milli < 1000 || item.time_offset_samples == 0 }));
            }
        }
        assert!(saw_push, "kotekan upper never pushes");
        assert!(saw_deep_swing, "no offset deeper than the grid delay");
    }

    #[test]
    fn all_template_slots_are_selectable_and_irama_is_smooth() {
        for slot in 1..=8 {
            assert_eq!(Template::from_slot(slot).unwrap().slot(), slot);
        }
        assert_eq!(Template::from_slot(0), Err(SequencerError::InvalidTemplate));
        assert_eq!(felt_tempo_milli_bpm(120_000, 0), Ok(60_000));
        assert_eq!(felt_tempo_milli_bpm(120_000, 128), Ok(120_000));
        assert_eq!(felt_tempo_milli_bpm(120_000, 255), Ok(240_000));
        assert!(
            felt_tempo_milli_bpm(120_000, 127).unwrap()
                <= felt_tempo_milli_bpm(120_000, 128).unwrap()
        );
    }

    #[test]
    fn invalid_scene_and_nonzero_subdivisions_are_handled_explicitly() {
        let mut sequencer = sequencer(PatternSource::Preset(0), 7, Template::Straight);
        assert_eq!(
            sequencer.process(event(0, 0), params(255, 4, 0)),
            Err(SequencerError::InvalidScene)
        );
        // Subdivision events carry a quiet ornament ghost on the
        // shimmer voice (review K-7), gated by Density/Scene.
        let mut subdivided = event(0, 0);
        subdivided.subdivision = 1;
        let output = sequencer.process(subdivided, params(255, 0, 0)).unwrap();
        assert_eq!(output.as_slice().len(), 1);
        assert_eq!(output.as_slice()[0].voice, 5);
        assert_eq!(output.as_slice()[0].velocity, 32);
        // Density 0 thins the ghost ornament away.
        assert!(sequencer
            .process(subdivided, params(0, 0, 0))
            .unwrap()
            .as_slice()
            .is_empty());
    }

    #[test]
    fn template_cycle_skips_reserved_slots() {
        let mut template = Template::Straight;
        let mut seen = [0_u8; 6];
        for slot in seen.iter_mut() {
            *slot = template.slot();
            template = template.next_implemented();
        }
        assert_eq!(seen, [1, 2, 3, 4, 5, 6]);
        assert_eq!(template, Template::Straight);
        assert!(!Template::Reserved7.is_implemented());
        assert!(!Template::Reserved8.is_implemented());
        assert!(Template::Broken.is_implemented());
        assert!(Template::Polymeter.is_implemented());
    }

    #[test]
    fn broken_adds_odd_step_ghosts_and_polymeter_drifts() {
        let mut broken = sequencer(PatternSource::Preset(0), 0x1357, Template::Broken);
        let mut straight = sequencer(PatternSource::Preset(0), 0x1357, Template::Straight);
        let count = |seq: &mut Sequencer| {
            (0..STEPS_PER_BAR)
                .map(|step| {
                    seq.process(event(0, step), params(255, 0, 0))
                        .unwrap()
                        .as_slice()
                        .len()
                })
                .sum::<usize>()
        };
        assert!(
            count(&mut broken) > count(&mut straight),
            "broken ghosts missing"
        );

        // Polymeter: the Key voice (loop 9) pattern phase at bar 1
        // differs from bar 0, while the 16-step voices repeat.
        let mut poly = sequencer(PatternSource::Preset(0), 0x1357, Template::Polymeter);
        let mut key_steps = |bar: u64| {
            (0..STEPS_PER_BAR)
                .filter(|step| {
                    poly.process(event(bar, *step), params(255, 0, 0))
                        .unwrap()
                        .as_slice()
                        .iter()
                        // Main hits only: flam ornaments (shorter
                        // gate) precede accents by hash and would
                        // blur the loop-phase comparison.
                        .any(|item| item.voice == 4 && item.gate_scale_milli == 1000)
                })
                .collect::<Vec<_>>()
        };
        assert_ne!(key_steps(0), key_steps(1));
        // After 9 bars the 9-step loop realigns with the bar.
        assert_eq!(key_steps(0), key_steps(9));
    }

    #[test]
    fn kotekan_scene_mute_substitutes_the_other_pair_voice() {
        // Scene 2 mask 0b11_0011 mutes voices 2 and 3 (the pair);
        // use a custom kit scene muting only the upper (voice 2).
        let mut kit = METAL_SEQUENCER_KIT;
        kit.scene_masks[1] = 0b11_1011; // voice 2 muted
        kit.scene_masks[2] = 0b11_0111; // voice 3 muted
        let mut sequencer =
            Sequencer::new(PatternSource::Preset(0), 0x1357, Template::Kotekan, kit).unwrap();
        for (scene, expected_voice) in [(1_u8, 3_u8), (2, 2)] {
            let mut union = 0_u16;
            for step in 0..STEPS_PER_BAR {
                let output = sequencer
                    .process(event(0, step), params(255, scene, 0))
                    .unwrap();
                for item in output.as_slice() {
                    assert_ne!(item.voice, 5 - expected_voice, "muted voice sounded");
                    if item.voice == expected_voice {
                        union |= 1_u16 << step;
                    }
                }
            }
            // The surviving voice carries the full union line.
            let source = sequencer.pattern.hits[2] | sequencer.pattern.hits[3];
            assert_eq!(union, source, "scene={scene}");
        }
    }

    #[test]
    fn density_morph_nests_hits_and_never_four_on_the_floor() {
        // Euclidean foundation batch (replaces the old
        // threshold-thinning order test): Density morphs each
        // role's Euclidean hit count, hits nesting in priority
        // order — raising Density only adds, lowering removes
        // last-added first — and the foundation never covers all
        // four beats at any density, preset, or seed.
        for source in [
            PatternSource::Preset(0),
            PatternSource::Preset(1),
            PatternSource::Seeded,
        ] {
            for seed in [0_u32, 0x1357, 0xABCD_EF01] {
                let seq = sequencer(source, seed, Template::Kotekan);
                let mut previous = build_pattern(&seq.kit, &seq.spec, 0);
                // Density 0: only the colotomic anchor remains.
                assert_eq!(previous.hits[0], 0x0101, "{source:?} seed={seed:#x}");
                for voice in 1..VOICE_COUNT {
                    assert_eq!(previous.hits[voice], 0, "{source:?} voice={voice}");
                }
                for morph in 1..=u8::MAX {
                    let pattern = build_pattern(&seq.kit, &seq.spec, morph);
                    for voice in 0..VOICE_COUNT {
                        assert_eq!(
                            pattern.hits[voice] & previous.hits[voice],
                            previous.hits[voice],
                            "{source:?} seed={seed:#x} morph={morph} voice={voice} not nested"
                        );
                        assert!(
                            pattern.hits[voice].count_ones() >= previous.hits[voice].count_ones(),
                            "{source:?} morph={morph} voice={voice} count fell"
                        );
                    }
                    // Foundation (voice 1 in every kit) never
                    // plays all four beats.
                    assert_ne!(
                        pattern.hits[1] & 0x1111,
                        0x1111,
                        "{source:?} seed={seed:#x} morph={morph} four-on-the-floor"
                    );
                    previous = pattern;
                }
            }
        }
        // Preset 0 at demo density (0.85 = 216): foundation k=5
        // on steps 1/5/8/11/13 — syncopated support, half-bar
        // anchor, no downbeat (the colotomic voice owns it).
        let seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let demo = build_pattern(&seq.kit, &seq.spec, 216);
        let foundation_steps: Vec<u8> = (0..16)
            .filter(|step| demo.hits[1] & (1_u16 << step) != 0)
            .collect();
        assert_eq!(foundation_steps, [1, 5, 8, 11, 13]);
        // Hit counts at the sweep densities used in the demo
        // renders (0.15 / 0.5 / 0.85): sparse to full.
        for (morph, expected) in [
            (38_u8, [2_u32, 1, 2, 1, 1]),
            (128, [2, 3, 7, 3, 5]),
            (216, [2, 5, 12, 5, 8]),
        ] {
            let pattern = build_pattern(&seq.kit, &seq.spec, morph);
            let counts = [
                pattern.hits[0].count_ones(),
                pattern.hits[1].count_ones(),
                (pattern.hits[2] | pattern.hits[3]).count_ones(),
                pattern.hits[4].count_ones(),
                pattern.hits[5].count_ones(),
            ];
            assert_eq!(counts, expected, "morph={morph}");
        }
        // Morph commits continuously: the next processed step
        // already reflects a Density change, no reset needed.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.process(event(0, 0), params(0, 0, 0)).unwrap();
        let sparse = seq.pattern().hits;
        seq.process(event(0, 1), params(255, 0, 0)).unwrap();
        let full = seq.pattern().hits;
        assert!(full[1].count_ones() > sparse[1].count_ones());
        assert_eq!(full[1] & sparse[1], sparse[1]);
    }

    #[test]
    fn irama_double_adds_ornament_at_density_max_and_half_thins() {
        let mut sequencer = sequencer(PatternSource::Preset(0), 0x1357, Template::Straight);
        let mut count = |density: u8, irama: u8| {
            (0..STEPS_PER_BAR)
                .map(|step| {
                    let mut p = params(density, 0, 0);
                    p.irama = irama;
                    sequencer
                        .process(event(0, step), p)
                        .unwrap()
                        .as_slice()
                        .len()
                })
                .sum::<usize>()
        };
        // At Density max the threshold scaling alone would be a dead
        // zone; the ornament ghost makes double-time audible there.
        assert!(count(255, 255) > count(255, 128));
        assert!(count(200, 0) < count(200, 128));
        assert_eq!(effective_density(255, 255), 510);
        assert_eq!(effective_density(255, 128), 255);
        assert_eq!(effective_density(255, 0), 127);
    }

    #[test]
    fn nested_masks_are_near_euclidean_for_every_hit_count() {
        // Euclidean foundation batch (replaces exact E(k,16)
        // masks): priority-order prefixes nest and stay
        // near-Euclidean — largest gap at most ceil(16/k)+1,
        // smallest at least floor(16/k)-1 — at any rotation.
        assert_eq!(nested_mask(0, 0), 0);
        assert_eq!(nested_mask(16, 0), 0xFFFF);
        // k=3 is a tresillo shape (gaps 7/5/4 from the anchor).
        assert_eq!(nested_mask(3, 0), (1 << 0) | (1 << 7) | (1 << 12));
        // Rotation moves every hit; counts are exact.
        for hits in 0..=16_u8 {
            for rotation in [0_u8, 1, 5, 15] {
                assert_eq!(nested_mask(hits, rotation).count_ones(), hits as u32);
            }
            if hits >= 2 {
                assert_eq!(
                    nested_mask(hits, 3),
                    nested_mask(hits, 0).rotate_left(3),
                    "hits={hits}"
                );
            }
        }
        // Nesting: each prefix contains the previous one.
        for hits in 1..16_u8 {
            assert_eq!(
                nested_mask(hits + 1, 2) & nested_mask(hits, 2),
                nested_mask(hits, 2),
                "hits={hits}"
            );
        }
        // Gap bounds across the density sweep's hit counts.
        for hits in 2..16_u8 {
            let mask = nested_mask(hits, 0);
            let steps: Vec<i32> = (0..16).filter(|step| mask & (1_u16 << step) != 0).collect();
            let gaps: Vec<i32> = steps
                .iter()
                .enumerate()
                .map(|(index, step)| {
                    let next = steps[(index + 1) % steps.len()];
                    (next - step).rem_euclid(16)
                })
                .collect();
            let ideal_ceil = (16 + hits as i32 - 1) / hits as i32;
            let ideal_floor = 16 / hits as i32;
            assert!(
                *gaps.iter().max().unwrap() <= ideal_ceil + 1,
                "hits={hits} gaps={gaps:?}"
            );
            assert!(
                *gaps.iter().min().unwrap() >= (ideal_floor - 1).max(1),
                "hits={hits} gaps={gaps:?}"
            );
        }
        // Density-to-k mapping is monotonic and exact at ends.
        for k_max in [6_u8, 9, 14] {
            assert_eq!(hits_for_density(k_max, 0), 0);
            assert_eq!(hits_for_density(k_max, 255), k_max);
            let mut previous = 0;
            for morph in 0..=u8::MAX {
                let hits = hits_for_density(k_max, morph);
                assert!(hits >= previous, "k_max={k_max} morph={morph}");
                previous = hits;
            }
        }
    }

    #[test]
    fn generated_patterns_have_gaps_and_anchored_structure() {
        for source in [
            PatternSource::Preset(0),
            PatternSource::Preset(1),
            PatternSource::Seeded,
        ] {
            let seq = sequencer(source, 0x1357, Template::Kotekan);
            let pattern = seq.pattern();
            // Colotomic anchored on steps 0/8; the foundation is
            // rotated off the beats (euclidean foundation batch:
            // no four-on-the-floor, anchor at its rotation).
            assert_eq!(pattern.hits[0], 0x0101, "{source:?}");
            assert_ne!(pattern.hits[1] & 0x1111, 0x1111, "{source:?}");
            assert_ne!(
                pattern.hits[1] & (1_u16 << seq.spec.foundation.rotation),
                0,
                "{source:?} foundation anchor missing"
            );
            // The pair union has air in it (was all 16 steps), the
            // two sides never collide, and the union is exactly
            // the rotated nested mask at full morph density.
            let union = pattern.hits[2] | pattern.hits[3];
            assert!(union.count_ones() < 16, "{source:?} union has no gaps");
            assert!(union.count_ones() >= 11, "{source:?} union too sparse");
            assert_eq!(pattern.hits[2] & pattern.hits[3], 0, "{source:?}");
            assert_eq!(
                union,
                nested_mask(seq.spec.pair.k_max, seq.spec.pair.rotation),
                "{source:?} union not the rotated Euclidean line"
            );
        }
        // Presets differ from each other; seed rotates decoration.
        let a = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let b = sequencer(PatternSource::Preset(1), 0x1357, Template::Kotekan);
        assert_ne!(a.pattern().hits, b.pattern().hits);
    }

    #[test]
    fn repetition_softens_and_recovers_with_gap() {
        // Item 2: same-voice hits within two steps progressively
        // soften attack/brightness (max -28%); a long gap recovers.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut attacks = std::vec::Vec::new();
        for step in 0..6_u64 {
            let (articulation, _) =
                seq.articulation_for(2, step, 160, false, PhraseDynamics::NEUTRAL, true);
            attacks.push(articulation.attack);
        }
        assert!(attacks[0] > 0.99, "first hit {attacks:?}");
        for pair in attacks.windows(2) {
            assert!(pair[1] <= pair[0], "softening {attacks:?}");
        }
        assert!(attacks[5] <= 0.73, "max softening {attacks:?}");
        let (recovered, _) = seq.articulation_for(2, 40, 160, false, PhraseDynamics::NEUTRAL, true);
        assert!(recovered.attack > 0.99, "recovery {}", recovered.attack);
        // Interval decay: immediate repeat chokes, long gap blooms.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.articulation_for(1, 0, 160, false, PhraseDynamics::NEUTRAL, true);
        let (choked, _) = seq.articulation_for(1, 1, 160, false, PhraseDynamics::NEUTRAL, true);
        let (bloomed, _) = seq.articulation_for(1, 40, 160, false, PhraseDynamics::NEUTRAL, true);
        assert!(choked.decay < 0.9, "choked decay {}", choked.decay);
        assert!(bloomed.decay > 1.05, "bloomed decay {}", bloomed.decay);
    }

    #[test]
    fn velocity_trend_leans_brightness_and_timing() {
        // Item 2: crescendo brightens and pushes; decrescendo
        // darkens and lays back.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut last = (Articulation::default(), 0_i16);
        for (index, velocity) in [60_u8, 90, 120, 150, 180, 210].iter().enumerate() {
            last = seq.articulation_for(
                index % VOICE_COUNT,
                (index * 4) as u64,
                *velocity,
                false,
                PhraseDynamics::NEUTRAL,
                true,
            );
        }
        assert!(
            last.0.brightness > 1.0,
            "crescendo brightness {}",
            last.0.brightness
        );
        assert!(last.1 < 0, "crescendo offset {}", last.1);
        for (index, velocity) in [180_u8, 150, 120, 90, 60, 40].iter().enumerate() {
            last = seq.articulation_for(
                index % VOICE_COUNT,
                100 + (index * 4) as u64,
                *velocity,
                false,
                PhraseDynamics::NEUTRAL,
                true,
            );
        }
        assert!(
            last.0.brightness < 1.0,
            "decrescendo brightness {}",
            last.0.brightness
        );
        assert!(last.1 > 0, "decrescendo offset {}", last.1);
    }

    #[test]
    fn phrase_dynamics_contour_across_four_bars() {
        // Item 4: statement neutral, relaxation laid back and
        // longer, apex approach pushing/bright, fill relax then
        // forward lean.
        let statement = phrase_dynamics(0, 8, Phrase::for_bar(0), 16);
        assert_eq!(statement.offset_milli_steps, 0);
        let relax = phrase_dynamics(1, 8, Phrase::for_bar(1), 16);
        assert!(relax.offset_milli_steps > 0 && relax.decay_milli > 1000);
        assert!(relax.brightness_milli < 1000 && relax.attack_milli < 1000);
        let apex = phrase_dynamics(2, 12, Phrase::for_bar(2), 16);
        assert!(
            apex.offset_milli_steps <= -30,
            "apex offset {}",
            apex.offset_milli_steps
        );
        assert!(apex.brightness_milli > 1000);
        let post_apex = phrase_dynamics(3, 2, Phrase::for_bar(3), 16);
        assert!(post_apex.offset_milli_steps > 0 && post_apex.decay_milli > 1000);
        let fill = phrase_dynamics(3, 13, Phrase::for_bar(3), 16);
        assert!(fill.offset_milli_steps < 0 && fill.brightness_milli > 1000);
    }

    #[test]
    fn ornaments_precede_accents_and_never_schedule_in_past() {
        // Item 5: grace ghosts land inside the step before their
        // accent (positive offset, shorter gate, softer velocity),
        // at every tempo/Pocket combination; fill bars ornament
        // more than relaxation bars.
        let mut fill_ornaments = 0;
        let mut relax_ornaments = 0;
        for step_length in [3_000_u32, 6_000, 11_948, 23_897] {
            for pocket in [0_u8, 140, 255] {
                let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
                for bar in 0..8_u64 {
                    for step in 0..STEPS_PER_BAR {
                        let mut parameters = params(255, 0, pocket);
                        parameters.step_length_samples = step_length;
                        let output = seq.process(event(bar, step), parameters).unwrap();
                        for item in output.as_slice() {
                            if item.gate_scale_milli < 1000 {
                                assert!(
                                    item.time_offset_samples >= 0,
                                    "ornament in past: {}",
                                    item.time_offset_samples
                                );
                                assert!(
                                    item.time_offset_samples <= step_length as i32,
                                    "ornament beyond step: {}",
                                    item.time_offset_samples
                                );
                                assert!(item.velocity >= 1);
                                if bar % 4 == 3 {
                                    fill_ornaments += 1;
                                }
                                if bar % 4 == 1 {
                                    relax_ornaments += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(fill_ornaments > 0, "no fill ornaments");
        assert!(
            fill_ornaments > relax_ornaments,
            "fill {fill_ornaments} vs relax {relax_ornaments}"
        );
        // Density low: no ornaments.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut count = 0;
        for bar in 0..4_u64 {
            for step in 0..STEPS_PER_BAR {
                let output = seq.process(event(bar, step), params(32, 0, 140)).unwrap();
                count += output
                    .as_slice()
                    .iter()
                    .filter(|item| item.gate_scale_milli < 1000)
                    .count();
            }
        }
        assert_eq!(count, 0);
    }

    #[test]
    fn phrase_cycle_varies_bars_and_repeats_every_four() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let bar_events = |bar: u64| {
            (0..STEPS_PER_BAR)
                .map(|step| {
                    seq.process(event(bar, step), params(216, 0, 140))
                        .unwrap()
                        .as_slice()
                        .iter()
                        .map(|item| (item.voice, item.velocity, item.time_offset_samples))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let bars: Vec<_> = (0..5).map(bar_events).collect();
        // No two consecutive bars identical; the cycle repeats.
        for pair in bars.windows(2) {
            assert_ne!(pair[0], pair[1]);
        }
        // The cycle repeats in voices/velocities; offsets may
        // lean a few samples with the velocity-trend state
        // (item 2), which is context, not pattern.
        for (first, repeat) in bars[0].iter().zip(bars[4].iter()) {
            assert_eq!(first.len(), repeat.len());
            for (a, b) in first.iter().zip(repeat.iter()) {
                assert_eq!((a.0, a.1), (b.0, b.1));
                assert!((a.2 - b.2).abs() <= 16, "offset drift {} vs {}", a.2, b.2);
            }
        }
        // Foundation pickup only in the fill bar (bar 3), step 14.
        let mut foundation_at = |bar: u64, step: u8| {
            seq.process(event(bar, step), params(255, 0, 0))
                .unwrap()
                .as_slice()
                .iter()
                .any(|item| item.voice == 1)
        };
        assert!(foundation_at(3, 14), "fill pickup missing");
        assert!(!foundation_at(0, 14), "pickup leaked into bar 0");
    }

    #[test]
    fn accent_hierarchy_orders_bar_positions() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Straight);
        // Same voice, same base: downbeat > half-bar > beat >
        // offbeat 8th > 16th, anticipation lifted over plain 16th.
        // Use a bit with no ghost/accent flags (voice 2, step 0
        // carries the pair accent, so compare contour directly).
        let contour = |step: u8| ACCENT_CONTOUR_MILLI[step as usize];
        assert!(contour(0) > contour(8));
        assert!(contour(8) > contour(4));
        assert!(contour(4) > contour(2));
        assert!(contour(2) > contour(1));
        assert!(contour(14) > contour(13));
        // And it reaches emitted velocities. Euclidean
        // foundation batch: the foundation is rotated off the
        // beats (preset 0 hits steps 1/3/5/8/11/13 at full
        // density, none on steps 0/4), so compare its half-bar
        // accent against an offbeat hit, and the colotomic
        // downbeat against its half-bar.
        let mut velocity_at = |voice: u8, step: u8| {
            seq.process(event(0, step), params(255, 0, 0))
                .unwrap()
                .as_slice()
                .iter()
                .find(|item| item.voice == voice && item.gate_scale_milli == 1000)
                .map(|item| item.velocity)
        };
        assert_eq!(velocity_at(1, 0), None, "foundation on downbeat");
        assert_eq!(velocity_at(1, 4), None, "foundation on beat 2");
        assert!(velocity_at(1, 8) > velocity_at(1, 5));
        assert!(velocity_at(0, 0) > velocity_at(0, 8));
    }

    #[test]
    fn microtiming_is_correlated_and_repeats_each_cycle() {
        // Offsets are a deterministic function of template/role/
        // step: identical bars give identical offsets, offbeats
        // lay back, the kotekan upper pushes against the lower.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut offsets = |bar: u64| {
            (0..STEPS_PER_BAR)
                .map(|step| {
                    seq.process(event(bar, step), params(255, 0, 255))
                        .unwrap()
                        .as_slice()
                        .iter()
                        .map(|item| (item.voice, item.time_offset_samples))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        // Correlated offsets repeat each cycle up to the small
        // velocity-trend lean (item 2).
        let first = offsets(0);
        let repeat = offsets(4);
        for (a_step, b_step) in first.iter().zip(repeat.iter()) {
            assert_eq!(a_step.len(), b_step.len());
            for (a, b) in a_step.iter().zip(b_step.iter()) {
                assert_eq!(a.0, b.0);
                assert!((a.1 - b.1).abs() <= 16, "offset drift {} vs {}", a.1, b.1);
            }
        }
        // At full Pocket the pair skew is wide: upper on an even
        // step pushes or sits near grid, lower on an odd step
        // drags deep.
        let upper = seq
            .process(event(0, 0), params(255, 0, 255))
            .unwrap()
            .as_slice()
            .iter()
            .find(|item| item.voice == 2)
            .map(|item| item.time_offset_samples);
        let lower = seq
            .process(event(0, 3), params(255, 0, 255))
            .unwrap()
            .as_slice()
            .iter()
            .find(|item| item.voice == 3)
            .map(|item| item.time_offset_samples);
        assert!(upper.unwrap() < 0, "upper should push: {upper:?}");
        assert!(lower.unwrap() > 0, "lower should drag: {lower:?}");
        assert!(lower.unwrap() - upper.unwrap() > 300);
    }
    fn run_steps(
        seq: &mut Sequencer,
        start_bar: u64,
        steps: u64,
        parameters: SequenceParameters,
    ) -> Vec<Vec<(u8, u8, u16, i32)>> {
        (0..steps)
            .map(|offset| {
                let absolute = start_bar * STEPS_PER_BAR as u64 + offset;
                seq.process(event(absolute / 16, (absolute % 16) as u8), parameters)
                    .unwrap()
                    .as_slice()
                    .iter()
                    .map(|item| {
                        (
                            item.voice,
                            item.velocity,
                            item.gate_scale_milli,
                            item.time_offset_samples,
                        )
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn phrase_lock_freezes_notes_across_density_scene_irama_sweep() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        // Generative cycle, then lock at demo density.
        let generative = run_steps(&mut seq, 0, 64, params(216, 0, 140));
        seq.lock_phrase(216, 0, 128);
        assert!(seq.is_locked());
        // Locked cycle 1 at capture settings repeats the
        // generative cycle's main notes exactly. (The ornament
        // anticipating the cycle head becomes cycle-local, so
        // it may differ from the generative one at the seam;
        // from here on it repeats with the cycle.)
        let locked_a = run_steps(&mut seq, 4, 64, params(216, 0, 140));
        let mains = |steps: &[Vec<(u8, u8, u16, i32)>]| {
            steps
                .iter()
                .map(|step| {
                    step.iter()
                        .filter(|item| item.2 == 1000)
                        .map(|item| (item.0, item.1))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(mains(&locked_a), mains(&generative));
        // Density/Scene/Irama swept hard: identical phrase.
        let mut swept = params(40, 2, 140);
        swept.irama = 255;
        let locked_b = run_steps(&mut seq, 8, 64, swept);
        assert_eq!(locked_b, locked_a);
        // Pocket stays live: same notes, different offsets.
        let locked_pocket = run_steps(&mut seq, 12, 64, params(40, 2, 0));
        for (a, b) in locked_a.iter().zip(locked_pocket.iter()) {
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(b.iter()) {
                assert_eq!((x.0, x.1, x.2), (y.0, y.1, y.2));
                if y.2 == 1000 {
                    assert_eq!(y.3, 0);
                }
            }
        }
        // Unlock resumes generation at the live settings.
        seq.unlock();
        let sparse = run_steps(&mut seq, 16, 64, params(40, 2, 140));
        let locked_count: usize = locked_a.iter().map(|step| step.len()).sum();
        let sparse_count: usize = sparse.iter().map(|step| step.len()).sum();
        assert!(sparse_count < locked_count);
    }

    #[test]
    fn loop_window_narrows_steps_and_bars_and_repeats() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.set_window(LoopWindow::new(12, 2).unwrap());
        assert_eq!(seq.window(), LoopWindow { steps: 12, bars: 2 });
        // 24-step cycle repeats exactly (main hits and
        // ornaments: hash varies unlocked, so compare main hits).
        let first = run_steps(&mut seq, 0, 24, params(216, 0, 140));
        let second = run_steps(&mut seq, 0, 24, params(216, 0, 140));
        // Second run continues at absolute step 24 (bar 1.5);
        // run_steps restarts bar numbering, so instead compare
        // a fresh sequencer's cycle with the continuation.
        let _ = second;
        let mut seq2 = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq2.set_window(LoopWindow::new(12, 2).unwrap());
        let cycle_a = run_steps(&mut seq2, 0, 24, params(216, 0, 140));
        let cycle_b: Vec<_> = (24..48_u64)
            .map(|absolute| {
                seq2.process(
                    event(absolute / 16, (absolute % 16) as u8),
                    params(216, 0, 140),
                )
                .unwrap()
                .as_slice()
                .iter()
                .filter(|item| item.gate_scale_milli == 1000)
                .map(|item| (item.voice, item.velocity))
                .collect::<Vec<_>>()
            })
            .collect();
        let cycle_a_main: Vec<_> = cycle_a
            .iter()
            .map(|step| {
                step.iter()
                    .filter(|item| item.2 == 1000)
                    .map(|item| (item.0, item.1))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(cycle_a_main, cycle_b);
        assert_eq!(first.len(), 24);
        // Colotomic anchor marks window head and half-window.
        let pattern = build_pattern_window(&seq.kit, &seq.spec, 216, 12, 0);
        assert_eq!(pattern.hits[0], (1 << 0) | (1 << 6));
        // Bars=1: statement bar only, every bar identical mains.
        let mut seq3 = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq3.set_window(LoopWindow::new(16, 1).unwrap());
        let bar_a = run_steps(&mut seq3, 0, 16, params(216, 0, 140));
        let bar_b = run_steps(&mut seq3, 1, 16, params(216, 0, 140));
        let mains = |bar: &Vec<Vec<(u8, u8, u16, i32)>>| {
            bar.iter()
                .map(|step| {
                    step.iter()
                        .filter(|item| item.2 == 1000)
                        .map(|item| (item.0, item.1))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(mains(&bar_a), mains(&bar_b));
    }

    #[test]
    fn window_priority_orders_stay_near_euclidean() {
        for width in WINDOW_STEP_WIDTHS {
            for hits in 2..width {
                let mask = nested_mask_window(hits, 0, width);
                assert_eq!(mask.count_ones(), hits as u32);
                // Nesting: raising density only adds hits.
                let bigger = nested_mask_window(hits + 1, 0, width);
                assert_eq!(bigger & mask, mask, "width={width} hits={hits}");
                let positions: Vec<u8> = (0..width)
                    .filter(|step| mask & (1_u16 << step) != 0)
                    .collect();
                let gaps: Vec<u8> = positions
                    .iter()
                    .enumerate()
                    .map(|(index, step)| {
                        let next = positions[(index + 1) % positions.len()];
                        (next + width - step) % width
                    })
                    .map(|gap| if gap == 0 { width } else { gap })
                    .collect();
                let max_gap = *gaps.iter().max().unwrap();
                let bound = (width + hits - 1) / hits + 1;
                assert!(
                    max_gap <= bound,
                    "width={width} hits={hits} max_gap={max_gap} bound={bound}"
                );
            }
        }
        // Pair complementarity inside a narrowed window.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.set_window(LoopWindow::new(12, 4).unwrap());
        let pattern = build_pattern_window(&seq.kit, &seq.spec, 255, 12, 0);
        assert_eq!(pattern.hits[2] & pattern.hits[3], 0);
        assert_eq!(
            (pattern.hits[2] | pattern.hits[3]) & !((1_u16 << 12) - 1),
            0
        );
    }

    #[test]
    fn narrowing_a_locked_phrase_crops_the_exact_fragment() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.lock_phrase(216, 0, 128);
        let full = run_steps(&mut seq, 0, 64, params(216, 0, 140));
        // Narrow to 8 steps / 2 bars; commits at next bar head
        // (absolute step 64), cycle becomes 16 steps.
        seq.set_window(LoopWindow::new(8, 2).unwrap());
        let cropped = run_steps(&mut seq, 4, 16, params(30, 1, 140));
        let mains = |steps: &[Vec<(u8, u8, u16, i32)>]| {
            steps
                .iter()
                .map(|step| {
                    step.iter()
                        .filter(|item| item.2 == 1000)
                        .map(|item| (item.0, item.1))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        // Cropped cycle = first 8 steps of bars 0 and 1, exact.
        let mut expected = mains(&full[0..8]);
        expected.extend(mains(&full[16..24]));
        assert_eq!(mains(&cropped), expected);
        // Widening past the captured width invents nothing:
        // lock captured at 12 steps keeps a 12-step cycle even
        // if the window widens to 16 while locked.
        let mut seq2 = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq2.set_window(LoopWindow::new(12, 4).unwrap());
        seq2.lock_phrase(216, 0, 128);
        let narrow = run_steps(&mut seq2, 0, 48, params(216, 0, 140));
        seq2.set_window(LoopWindow::new(16, 4).unwrap());
        let widened = run_steps(&mut seq2, 3, 48, params(216, 0, 140));
        assert_eq!(mains(&widened), mains(&narrow));
    }

    #[test]
    fn window_change_commits_at_bar_head_and_reset_reanchors() {
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let _ = run_steps(&mut seq, 0, 8, params(216, 0, 140));
        seq.set_window(LoopWindow::new(12, 4).unwrap());
        // Mid-bar steps still use the old window; the bar head
        // commits and re-anchors.
        let _ = run_steps(&mut seq, 0, 8, params(216, 0, 140));
        assert_eq!(seq.window().steps, 12);
        let at_head = seq.process(event(1, 0), params(216, 0, 140)).unwrap();
        assert!(!at_head.as_slice().is_empty());
        // RESET re-anchors: after reset_anchor the next bar
        // head is the cycle head (colotomic anchor sounds).
        seq.reset_anchor();
        let after_reset = seq.process(event(0, 0), params(216, 0, 140)).unwrap();
        assert!(after_reset.as_slice().iter().any(|item| item.voice == 0));
    }

    #[test]
    fn rotation_turns_voices_but_never_the_colotomic_anchor() {
        // Pattern level: rotation shifts every non-colotomic
        // role by the same step count; the anchor stays 0/8 and
        // hit counts (density morph) are unchanged.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let base = build_pattern_window(&seq.kit, &seq.spec, 216, 16, 0);
        for rotation in [1_u8, 4, 7, 15] {
            let turned = build_pattern_window(&seq.kit, &seq.spec, 216, 16, rotation);
            assert_eq!(turned.hits[0], base.hits[0], "anchor moved at {rotation}");
            assert_eq!(turned.hits[0], (1 << 0) | (1 << 8));
            for voice in [1_usize, 4, 5] {
                assert_eq!(
                    turned.hits[voice].count_ones(),
                    base.hits[voice].count_ones(),
                    "voice {voice} count changed at rotation {rotation}"
                );
            }
            // The kotekan pair's union count is preserved; an odd
            // rotation swaps which side carries more hits (the
            // parity split follows the rotated line).
            assert_eq!(
                turned.hits[2].count_ones() + turned.hits[3].count_ones(),
                base.hits[2].count_ones() + base.hits[3].count_ones()
            );
            // Pair complementarity survives rotation.
            assert_eq!(turned.hits[2] & turned.hits[3], 0);
        }
        // Rotation 16-equivalent wraps: rotation is modulo width.
        let wrapped = build_pattern_window(&seq.kit, &seq.spec, 216, 16, 16);
        assert_eq!(wrapped.hits, base.hits);
        // Event level: rotated placement differs, anchor hits
        // still land on steps 0 and 8 of every bar, and offsets
        // stay inside the step (no past scheduling introduced).
        let plain = run_steps(&mut seq, 0, 64, params(216, 0, 140));
        let mut seq2 = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut turned_params = params(216, 0, 140);
        turned_params.rotation = 4;
        let turned = run_steps(&mut seq2, 0, 64, turned_params);
        assert_ne!(plain, turned);
        for (step, events) in turned.iter().enumerate() {
            for item in events {
                assert!(
                    item.3 >= -3_000 && item.3 < 3_000,
                    "offset {} out of step",
                    item.3
                );
                if item.0 == 0 && item.2 == 1000 {
                    assert!(step % 16 == 0 || step % 16 == 8, "anchor at step {step}");
                }
            }
        }
    }

    #[test]
    fn rotation_and_probability_stay_live_while_locked() {
        // Locked phrase: Density/Scene are frozen, but Rotation
        // turns the frozen placement and Probability thins it,
        // cycle by cycle.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.lock_phrase(216, 0, 128);
        let frozen = run_steps(&mut seq, 0, 64, params(216, 0, 140));
        let mut rotated_params = params(30, 1, 140);
        rotated_params.rotation = 4;
        let rotated = run_steps(&mut seq, 4, 64, rotated_params);
        assert_ne!(frozen, rotated);
        // Anchor still on 0/8 while locked+rotated.
        for (step, events) in rotated.iter().enumerate() {
            for item in events {
                if item.0 == 0 && item.2 == 1000 {
                    assert!(step % 16 == 0 || step % 16 == 8);
                }
            }
        }
        // Probability 0 while locked: only boundary hits speak.
        let mut silent_params = params(216, 0, 140);
        silent_params.probability = 0;
        let boundary_only = run_steps(&mut seq, 8, 64, silent_params);
        let count: usize = boundary_only.iter().map(|step| step.len()).sum();
        assert!(count > 0, "boundary skeleton must keep speaking");
        for (step, events) in boundary_only.iter().enumerate() {
            for item in events {
                // Main hits only on the anchor; flam ornaments
                // anticipating an anchor hit may sit one step
                // before it (gate_scale 450).
                if item.2 == 1000 {
                    assert!(
                        step % 16 == 0 || step % 16 == 8,
                        "non-boundary main hit at step {step} voice {}",
                        item.0
                    );
                }
            }
        }
    }

    #[test]
    fn probability_is_deterministic_bounded_and_varies_per_cycle() {
        // Same seed + same start: identical thinning.
        let mut a = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut b = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut half = params(216, 0, 140);
        half.probability = 128;
        let run_a = run_steps(&mut a, 0, 128, half);
        let run_b = run_steps(&mut b, 0, 128, half);
        assert_eq!(run_a, run_b);
        // Locked phrase at probability 0.5: cycles differ from
        // each other and from the full phrase, but the boundary
        // skeleton is present in every cycle.
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        seq.lock_phrase(216, 0, 128);
        let full = run_steps(&mut seq, 0, 64, params(216, 0, 140));
        let cycle1 = run_steps(&mut seq, 4, 64, half);
        let cycle2 = run_steps(&mut seq, 8, 64, half);
        assert_ne!(cycle1, cycle2);
        let count =
            |steps: &[Vec<(u8, u8, u16, i32)>]| steps.iter().map(|step| step.len()).sum::<usize>();
        assert!(count(&cycle1) < count(&full));
        assert!(count(&cycle2) < count(&full));
        assert!(count(&cycle1) > 8);
        // Probability 255 is exactly the unthinned phrase.
        let cycle_full = run_steps(&mut seq, 12, 64, params(216, 0, 140));
        assert_eq!(cycle_full, full);
        // Hash-level bounds: 0 never passes, 255 always, and a
        // mid value passes roughly half of many draws.
        for step in 0..256_u64 {
            assert!(!probability_passes(0, 7, step, 2, 0));
            assert!(probability_passes(255, 7, step, 2, 0));
        }
        let passes = (0..4096_u64)
            .filter(|step| probability_passes(128, 7, *step, 2, 0))
            .count();
        assert!((1800..=2300).contains(&passes), "passes={passes}");
    }

    #[test]
    fn ghost_memory_thins_hot_voices_and_interaction_zero_is_exact() {
        // INTERACTION 0: identical to the pre-advanced behavior
        // even with probability below max.
        let mut base = params(216, 0, 140);
        base.probability = 200;
        let mut a = sequencer(PatternSource::Preset(0), 0x2468, Template::Kotekan);
        let mut b = sequencer(PatternSource::Preset(0), 0x2468, Template::Kotekan);
        assert_eq!(
            run_steps(&mut a, 0, 128, base),
            run_steps(&mut b, 0, 128, base)
        );
        // Full INTERACTION: memory accumulates and the phrase
        // thins relative to no-memory at the same probability.
        let mut memory = base;
        memory.interaction = 255;
        let mut c = sequencer(PatternSource::Preset(0), 0x2468, Template::Kotekan);
        let with_memory = run_steps(&mut c, 0, 256, memory);
        assert!(c.memory_heat.iter().any(|heat| *heat > 0.5));
        assert!(c.memory_heat.iter().all(|heat| *heat <= 6.0));
        let mut d = sequencer(PatternSource::Preset(0), 0x2468, Template::Kotekan);
        let without = run_steps(&mut d, 0, 256, base);
        let count =
            |steps: &[Vec<(u8, u8, u16, i32)>]| steps.iter().map(|step| step.len()).sum::<usize>();
        assert!(
            count(&with_memory) < count(&without),
            "memory {} vs plain {}",
            count(&with_memory),
            count(&without)
        );
        // Deterministic: same seed/start reproduces exactly.
        let mut e = sequencer(PatternSource::Preset(0), 0x2468, Template::Kotekan);
        assert_eq!(with_memory, run_steps(&mut e, 0, 256, memory));
        // Probability scale direction: hot < cold.
        let mut seq = sequencer(PatternSource::Preset(0), 1, Template::Kotekan);
        seq.memory_heat[2] = 6.0;
        assert!(seq.memory_probability(200, 2, 255) < 200);
        assert!(seq.memory_probability(200, 3, 255) > 200);
        assert_eq!(seq.memory_probability(200, 2, 0), 200);
    }

    #[test]
    fn tihai_lands_exactly_on_cycle_head() {
        for (width, bars) in [(16u8, 4u8), (12, 4), (8, 4), (16, 1), (12, 2)] {
            let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
            seq.set_window(LoopWindow { steps: width, bars });
            let mut armed = params(216, 0, 0);
            armed.interaction = 255;
            // Two full cycles of click bars; tihai span is in
            // the last window bar, landing on the next head.
            let cycle_len = width as u64 * bars as u64;
            let mut landing_velocities = Vec::new();
            let mut statement_hits = 0usize;
            for absolute in 0..(cycle_len * 2 + 16) {
                let events = seq
                    .process(event(absolute / 16, (absolute % 16) as u8), armed)
                    .unwrap();
                let cycle_step = absolute % cycle_len;
                if cycle_step == 0 && absolute > 0 {
                    for item in events.as_slice() {
                        if item.velocity == 240 {
                            landing_velocities.push(absolute);
                        }
                    }
                }
                let statement_len = (width / 4) as u64;
                if cycle_step >= cycle_len - statement_len * 3 {
                    statement_hits += events.as_slice().len();
                }
            }
            assert!(
                !landing_velocities.is_empty(),
                "width {width} bars {bars}: no landing"
            );
            assert!(
                landing_velocities.iter().all(|step| step % cycle_len == 0),
                "landing off head: {landing_velocities:?}"
            );
            assert!(statement_hits > 0);
        }
        // Disarmed below threshold: no tihai statements/landing
        // beyond the plain phrase (compare event counts).
        let mut plain = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        let mut disarmed = params(216, 0, 0);
        disarmed.interaction = 95;
        let plain_run = run_steps(&mut plain, 0, 128, params(216, 0, 0));
        let mut seq = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
        // Ghost memory is active at 95 but probability is 255,
        // so only tihai could add events; it must not.
        let disarmed_run = run_steps(&mut seq, 0, 128, disarmed);
        let count =
            |steps: &[Vec<(u8, u8, u16, i32)>]| steps.iter().map(|step| step.len()).sum::<usize>();
        assert!(count(&disarmed_run) <= count(&plain_run));
    }
}
