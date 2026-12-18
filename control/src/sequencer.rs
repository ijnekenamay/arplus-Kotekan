// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-capacity, host-testable sequencing transforms for the groovebox.

use arplus_dsp::kit::{KitDefinition, Role, METAL_KIT, VOICE_COUNT};

pub const STEPS_PER_BAR: u8 = 16;
pub const MAX_SCENES: usize = 8;
pub const MAX_EVENTS_PER_STEP: usize = VOICE_COUNT + 4;

const VOICE_MASK: u8 = (1_u8 << VOICE_COUNT) - 1;
#[derive(Clone, Copy)]
struct TemplateParameters {
    max_offset_milli_steps: i16,
    kotekan_pair_offset_milli_steps: i16,
    colotomic_periods: [u64; 3],
    colotomic_velocities: [u8; 3],
}

const TEMPLATE_PARAMETERS: TemplateParameters = TemplateParameters {
    max_offset_milli_steps: 80,
    kotekan_pair_offset_milli_steps: 24,
    colotomic_periods: [4, 16, 64],
    colotomic_velocities: [112, 176, 240],
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Template {
    Straight,
    RominimalWobble,
    Stub3,
    Stub4,
    Kotekan,
    ColotomicCycle,
    Stub7,
    Stub8,
}

impl Template {
    pub fn from_slot(slot: u8) -> Result<Self, SequencerError> {
        match slot {
            1 => Ok(Self::Straight),
            2 => Ok(Self::RominimalWobble),
            3 => Ok(Self::Stub3),
            4 => Ok(Self::Stub4),
            5 => Ok(Self::Kotekan),
            6 => Ok(Self::ColotomicCycle),
            7 => Ok(Self::Stub7),
            8 => Ok(Self::Stub8),
            _ => Err(SequencerError::InvalidTemplate),
        }
    }

    pub const fn slot(self) -> u8 {
        match self {
            Self::Straight => 1,
            Self::RominimalWobble => 2,
            Self::Stub3 => 3,
            Self::Stub4 => 4,
            Self::Kotekan => 5,
            Self::ColotomicCycle => 6,
            Self::Stub7 => 7,
            Self::Stub8 => 8,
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

#[derive(Clone, Copy)]
struct PatternPreset {
    hits: [u16; VOICE_COUNT],
    ghosts: [u16; VOICE_COUNT],
    accents: [u16; VOICE_COUNT],
    probabilities: [u8; VOICE_COUNT],
    velocities: [u8; VOICE_COUNT],
}

const PATTERN_PRESETS: [PatternPreset; 2] = [
    PatternPreset {
        hits: [0x0101, 0x1111, 0x5555, 0xAAAA, 0x4444, 0x8888],
        ghosts: [0, 0, 0, 0, 0x4444, 0x8888],
        accents: [0x0101, 0x1111, 0x1111, 0x0000, 0, 0],
        probabilities: [255, 224, 208, 208, 168, 144],
        velocities: [240, 216, 184, 176, 128, 112],
    },
    PatternPreset {
        hits: [0x0101, 0x1111, 0x3333, 0xCCCC, 0x4444, 0x8888],
        ghosts: [0, 0, 0, 0, 0x4444, 0x8888],
        accents: [0x0101, 0x1111, 0x1111, 0x0000, 0, 0],
        probabilities: [255, 208, 192, 192, 144, 120],
        velocities: [240, 208, 184, 176, 120, 104],
    },
];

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SequenceParameters {
    pub density: u8,
    pub scene_index: u8,
    pub pocket: u8,
    pub irama: u8,
    pub step_length_samples: u32,
}

impl Default for SequenceParameters {
    fn default() -> Self {
        Self {
            density: u8::MAX,
            scene_index: 0,
            pocket: 0,
            irama: 128,
            step_length_samples: 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SequenceEvent {
    pub voice: u8,
    pub velocity: u8,
    pub time_offset_samples: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
    boundary: bool,
}

impl CandidateEvent {
    const EMPTY: Self = Self {
        voice: 0,
        velocity: 0,
        offset_milli_steps: 0,
        priority: 0,
        ghost: false,
        boundary: false,
    };
}

pub struct Sequencer {
    pattern: Pattern,
    template: Template,
    kit: SequencerKit,
}

impl Sequencer {
    pub fn new(
        source: PatternSource,
        seed: u32,
        template: Template,
        kit: SequencerKit,
    ) -> Result<Self, SequencerError> {
        kit.validate()?;
        let pattern = match source {
            PatternSource::Preset(index) => {
                let preset = PATTERN_PRESETS
                    .get(index as usize)
                    .ok_or(SequencerError::InvalidPattern)?;
                materialize_preset(*preset, seed)
            }
            PatternSource::Seeded => generate_pattern(seed),
        };
        Ok(Self {
            pattern,
            template,
            kit,
        })
    }

    pub fn set_pattern(&mut self, source: PatternSource, seed: u32) -> Result<(), SequencerError> {
        self.pattern = match source {
            PatternSource::Preset(index) => {
                let preset = PATTERN_PRESETS
                    .get(index as usize)
                    .ok_or(SequencerError::InvalidPattern)?;
                materialize_preset(*preset, seed)
            }
            PatternSource::Seeded => generate_pattern(seed),
        };
        Ok(())
    }

    pub fn set_template(&mut self, template: Template) {
        self.template = template;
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

    pub fn process(
        &self,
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
        if clock_event.subdivision != 0 {
            return Ok(output);
        }
        let absolute_step = clock_event
            .bar
            .checked_mul(STEPS_PER_BAR as u64)
            .and_then(|bar_start| bar_start.checked_add(clock_event.step as u64))
            .ok_or(SequencerError::TimeOverflow)?;
        let step_bit = 1_u16 << clock_event.step;
        let mut candidates = [CandidateEvent::EMPTY; MAX_EVENTS_PER_STEP];
        let mut candidate_count = 0;
        let kotekan_pair = if self.template == Template::Kotekan {
            self.kit.kotekan_pair()
        } else {
            None
        };

        if let Some((upper, lower)) = kotekan_pair {
            self.add_pattern_voices(
                clock_event.step,
                step_bit,
                Some((upper, lower)),
                &mut candidates,
                &mut candidate_count,
            )?;
        } else {
            self.add_pattern_voices(
                clock_event.step,
                step_bit,
                None,
                &mut candidates,
                &mut candidate_count,
            )?;
        }

        if self.template == Template::RominimalWobble
            && clock_event.step % 4 == 2
            && !candidates[..candidate_count]
                .iter()
                .any(|candidate| candidate.voice == 5)
        {
            self.push_candidate(
                &mut candidates,
                &mut candidate_count,
                self.candidate(5, 40, true, false, clock_event.step, None),
            )?;
        }

        if self.template == Template::ColotomicCycle {
            self.add_colotomic_boundaries(absolute_step, &mut candidates, &mut candidate_count)?;
        }

        let effective_density = effective_density(parameters.density, parameters.irama);
        let scene_mask = self.kit.scene_masks[parameters.scene_index as usize];
        for candidate in candidates.iter().take(candidate_count) {
            if !candidate.boundary
                && effective_density
                    < density_threshold(candidate.priority, candidate.ghost, clock_event.step)
            {
                continue;
            }
            if !candidate.boundary && scene_mask & (1_u8 << candidate.voice) == 0 {
                continue;
            }
            let offset = offset_samples(
                candidate.offset_milli_steps,
                parameters.step_length_samples,
                parameters.pocket,
            )?;
            output.push(SequenceEvent {
                voice: candidate.voice,
                velocity: candidate.velocity,
                time_offset_samples: offset,
            })?;
        }
        Ok(output)
    }

    fn add_pattern_voices(
        &self,
        step: u8,
        step_bit: u16,
        kotekan_pair: Option<(usize, usize)>,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
    ) -> Result<(), SequencerError> {
        if let Some((upper, lower)) = kotekan_pair {
            let pair_hits = self.pattern.hits[upper] & step_bit != 0
                || self.pattern.hits[lower] & step_bit != 0;
            if pair_hits {
                let voice = if step % 2 == 0 { upper } else { lower };
                let upper_hit = self.pattern.hits[upper] & step_bit != 0;
                let lower_hit = self.pattern.hits[lower] & step_bit != 0;
                let velocity = [
                    upper_hit.then(|| self.pattern_velocity(upper, step_bit, step)),
                    lower_hit.then(|| self.pattern_velocity(lower, step_bit, step)),
                ]
                .into_iter()
                .flatten()
                .max()
                .unwrap_or(0);
                let ghost = (!upper_hit || self.pattern.ghosts[upper] & step_bit != 0)
                    && (!lower_hit || self.pattern.ghosts[lower] & step_bit != 0);
                self.push_candidate(
                    candidates,
                    candidate_count,
                    self.candidate(voice, velocity, ghost, false, step, kotekan_pair),
                )?;
            }
        }

        for voice in 0..VOICE_COUNT {
            if kotekan_pair
                .map(|(upper, lower)| voice == upper || voice == lower)
                .unwrap_or(false)
                || self.pattern.hits[voice] & step_bit == 0
            {
                continue;
            }
            let ghost = self.pattern.ghosts[voice] & step_bit != 0;
            let velocity = self.pattern_velocity(voice, step_bit, step);
            self.push_candidate(
                candidates,
                candidate_count,
                self.candidate(voice, velocity, ghost, false, step, kotekan_pair),
            )?;
        }
        Ok(())
    }

    fn pattern_velocity(&self, voice: usize, step_bit: u16, step: u8) -> u8 {
        let mut velocity = self.pattern.velocities[voice];
        let accent = self.pattern.accents[voice] & step_bit != 0;
        if accent {
            velocity = velocity.saturating_add(32);
        }
        if self.template == Template::RominimalWobble && step % 4 == 0 {
            velocity = velocity.saturating_add(16);
        }
        // Ghost steps are quiet hits, not just density-thinning
        // candidates: half velocity is about -9 dB under a normal hit
        // and ~-12 dB under an accent through the 1.5-power velocity
        // curve. An accent on the same step wins over the ghost flag.
        if !accent && self.pattern.ghosts[voice] & step_bit != 0 {
            velocity = (velocity / 2).max(1);
        }
        velocity
    }

    fn candidate(
        &self,
        voice: usize,
        velocity: u8,
        ghost: bool,
        boundary: bool,
        step: u8,
        kotekan_pair: Option<(usize, usize)>,
    ) -> CandidateEvent {
        let offset_milli_steps = match self.template {
            Template::RominimalWobble => wobble_offset(step, voice),
            Template::Kotekan => match kotekan_pair {
                Some((upper, _)) if voice == upper => {
                    TEMPLATE_PARAMETERS.kotekan_pair_offset_milli_steps
                }
                Some((_, lower)) if voice == lower => {
                    -TEMPLATE_PARAMETERS.kotekan_pair_offset_milli_steps
                }
                Some(_) => wobble_offset(step, voice),
                None => wobble_offset(step, voice),
            },
            _ => 0,
        };
        CandidateEvent {
            voice: voice as u8,
            velocity,
            offset_milli_steps: if boundary { 0 } else { offset_milli_steps },
            priority: self.kit.definition.voices[voice].priority,
            ghost,
            boundary,
        }
    }

    fn add_colotomic_boundaries(
        &self,
        absolute_step: u64,
        candidates: &mut [CandidateEvent; MAX_EVENTS_PER_STEP],
        candidate_count: &mut usize,
    ) -> Result<(), SequencerError> {
        for level in 0..TEMPLATE_PARAMETERS.colotomic_periods.len() {
            if absolute_step % TEMPLATE_PARAMETERS.colotomic_periods[level] != 0 {
                continue;
            }
            if let Some(voice) = self.kit.colotomic_voices[level] {
                self.push_candidate(
                    candidates,
                    candidate_count,
                    self.candidate(
                        voice as usize,
                        TEMPLATE_PARAMETERS.colotomic_velocities[level],
                        false,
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
            existing.boundary |= candidate.boundary;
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

fn materialize_preset(preset: PatternPreset, seed: u32) -> Pattern {
    let mut pattern = Pattern {
        hits: [0; VOICE_COUNT],
        ghosts: [0; VOICE_COUNT],
        accents: preset.accents,
        velocities: preset.velocities,
    };
    let mut random = seed.wrapping_add(0x9E37_79B9);
    for step in 0..STEPS_PER_BAR {
        let step_bit = 1_u16 << step;
        for voice in 0..VOICE_COUNT {
            if preset.hits[voice] & step_bit == 0 {
                continue;
            }
            random = next_random(random);
            if (random >> 24) as u8 <= preset.probabilities[voice] {
                pattern.hits[voice] |= step_bit;
                if preset.ghosts[voice] & step_bit != 0 {
                    pattern.ghosts[voice] |= step_bit;
                }
            }
        }
    }
    pattern
}

fn generate_pattern(seed: u32) -> Pattern {
    let mut pattern = Pattern {
        hits: [0; VOICE_COUNT],
        ghosts: [0; VOICE_COUNT],
        accents: [0; VOICE_COUNT],
        velocities: [240, 216, 184, 176, 128, 112],
    };
    let mut random = seed.wrapping_add(0x9E37_79B9);
    for step in 0..STEPS_PER_BAR {
        let step_bit = 1_u16 << step;
        for voice in 0..VOICE_COUNT {
            random = next_random(random);
            let roll = (random >> 24) as u8;
            let chance = match voice {
                0 if step % 8 == 0 => 255,
                0 => 12,
                1 if step % 4 == 0 => 190,
                1 => 38,
                2 | 3 => 144,
                4 => 78,
                _ => 54,
            };
            if roll <= chance {
                pattern.hits[voice] |= step_bit;
                if (voice >= 4 && step % 2 != 0) || (random & 0x0F00) < 0x0400 {
                    pattern.ghosts[voice] |= step_bit;
                }
            }
            if step % 4 == 0 && voice <= 2 {
                pattern.accents[voice] |= step_bit;
            }
        }
    }
    pattern
}

fn next_random(mut value: u32) -> u32 {
    value ^= value << 13;
    value ^= value >> 17;
    value ^= value << 5;
    value
}

fn wobble_offset(step: u8, voice: usize) -> i16 {
    if (step as usize + voice) % 2 == 0 {
        TEMPLATE_PARAMETERS.max_offset_milli_steps
    } else {
        -TEMPLATE_PARAMETERS.max_offset_milli_steps
    }
}

fn density_threshold(priority: u8, ghost: bool, step: u8) -> u8 {
    let priority = priority.clamp(1, 6);
    let mut threshold = 1 + (6 - priority) * 32;
    if ghost {
        threshold += 64;
    }
    if step % 2 != 0 {
        threshold += 16;
    }
    threshold
}

fn irama_ratio_q8(irama: u8) -> u16 {
    if irama <= 127 {
        128 + (irama as u16 * 128 / 127)
    } else {
        256 + ((irama - 128) as u16 * 256 / 127)
    }
}

fn effective_density(density: u8, irama: u8) -> u8 {
    ((density as u16 * irama_ratio_q8(irama)) / 256).min(u8::MAX as u16) as u8
}

pub fn felt_tempo_milli_bpm(base_tempo_milli_bpm: u64, irama: u8) -> Result<u64, SequencerError> {
    let tempo = base_tempo_milli_bpm as u128 * irama_ratio_q8(irama) as u128 / 256;
    u64::try_from(tempo).map_err(|_| SequencerError::TimeOverflow)
}

fn offset_samples(
    offset_milli_steps: i16,
    step_length_samples: u32,
    pocket: u8,
) -> Result<i32, SequencerError> {
    let numerator = step_length_samples as i64 * offset_milli_steps as i64 * pocket as i64;
    let offset = numerator / 255_000;
    i32::try_from(offset).map_err(|_| SequencerError::TimeOverflow)
}

/// Largest magnitude, in samples, of a Pocket time offset for a step of
/// `step_length_samples`.
///
/// Wobble voices carry ±`max_offset_milli_steps` (80 milli-steps = 8% of a
/// step), scaled by the Pocket knob (0..=255), so the bound is
/// `floor(step_length * 80 * 255 / 255_000) = floor(step_length * 2 / 25)`.
/// The Kotekan pair offset (24 milli-steps) and boundary voices (0) are
/// smaller, so this bounds every negative offset the sequencer can emit.
/// The groovebox delays the audible grid by exactly this amount — the
/// minimum that lets negative offsets sound early relative to the grid
/// without ever being scheduled in the past.
pub fn max_pocket_offset_samples(step_length_samples: u32) -> u32 {
    (step_length_samples as u64 * 2 / 25) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ClockEvent;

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
        }
    }

    #[test]
    fn identical_seed_produces_identical_pattern_and_events() {
        let first = sequencer(
            PatternSource::Seeded,
            0x1234_5678,
            Template::RominimalWobble,
        );
        let second = sequencer(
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
        // thinning; ghost and normal hits were 0 dB apart. Preset 0
        // voices 4/5 are all-ghost (hits == ghosts).
        let sequencer = sequencer(PatternSource::Preset(0), 0x1357, Template::Straight);
        let ghost = sequencer.pattern_velocity(4, 1 << 2, 2);
        let ghost_shimmer = sequencer.pattern_velocity(5, 1 << 3, 3);
        let normal = sequencer.pattern_velocity(2, 1 << 2, 2);
        let accent = sequencer.pattern_velocity(2, 1 << 0, 0);
        assert_eq!(ghost, 64);
        assert_eq!(ghost_shimmer, 56);
        assert_eq!(normal, 184);
        assert_eq!(accent, 216);
        assert!(ghost < normal && normal < accent);
        // Through the 1.5-power velocity curve, ghost sits roughly
        // 12 dB under accent: (64/216)^1.5 = 0.16.
        let ratio = (ghost as f32 / accent as f32).powf(1.5);
        assert!((0.1..0.25).contains(&ratio), "ghost/accent ratio={ratio}");
        // The emitted events carry the ghost velocity too.
        let events = sequencer.process(event(0, 2), params(255, 0, 0)).unwrap();
        let voice4 = events
            .as_slice()
            .iter()
            .find(|event| event.voice == 4)
            .expect("voice 4 hits step 2");
        assert_eq!(voice4.velocity, 64);
    }

    #[test]
    fn kotekan_partitions_pair_hits_without_losing_their_union() {
        let sequencer = sequencer(PatternSource::Preset(0), 0x1357, Template::Kotekan);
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
        let sequencer =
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
        let sequencer = sequencer(PatternSource::Preset(1), 0xCAFE, Template::ColotomicCycle);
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
        assert_eq!(before_reset.as_slice().len(), 1);
        assert_eq!(before_reset.as_slice()[0].voice, 5);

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
        let sequencer = sequencer(PatternSource::Preset(0), 0xABCD, Template::ColotomicCycle);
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
        let sequencer = sequencer(PatternSource::Preset(0), 0xAA55, Template::RominimalWobble);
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
            // Wobble at full Pocket attains the bound exactly.
            assert_eq!(
                offset_samples(
                    -TEMPLATE_PARAMETERS.max_offset_milli_steps,
                    step_length,
                    u8::MAX
                )
                .unwrap(),
                -bound,
                "step_length={step_length}"
            );
            assert_eq!(
                offset_samples(
                    TEMPLATE_PARAMETERS.max_offset_milli_steps,
                    step_length,
                    u8::MAX
                )
                .unwrap(),
                bound,
                "step_length={step_length}"
            );
            // The Kotekan pair offset never exceeds it.
            assert!(
                offset_samples(
                    -TEMPLATE_PARAMETERS.kotekan_pair_offset_milli_steps,
                    step_length,
                    u8::MAX
                )
                .unwrap()
                    >= -bound,
                "step_length={step_length}"
            );
        }
        // 120 BPM at 48 kHz: a 16th-note step is 6,000 samples, so the
        // largest Pocket offset is 480 samples (10 ms).
        assert_eq!(max_pocket_offset_samples(6_000), 480);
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
        let sequencer = sequencer(PatternSource::Preset(0), 7, Template::Straight);
        assert_eq!(
            sequencer.process(event(0, 0), params(255, 4, 0)),
            Err(SequencerError::InvalidScene)
        );
        let mut subdivided = event(0, 0);
        subdivided.subdivision = 1;
        assert!(sequencer
            .process(subdivided, params(255, 0, 0))
            .unwrap()
            .as_slice()
            .is_empty());
    }
}
