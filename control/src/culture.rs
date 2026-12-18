// SPDX-License-Identifier: GPL-3.0-or-later
//! Culture spheres (spec 4.4.3/4.4.5): GROUP selects a culture,
//! which links a kit and a scale group. SCALE then cycles every
//! scale across all groups without changing the kit.
//!
//! All five culture kits exist (Metal, Wood & Blip Phase 9,
//! Taiko & Kane Phase 10, Skin Phase 11, Tabla Phase 12).
//! Adding a kit later is a table change here (one `kit` field),
//! not a code change.

use arplus_dsp::kit::Tuning;

use crate::scales::{GroupId, Scales};
use crate::sequencer::{
    SequencerKit, METAL_SEQUENCER_KIT, SKIN_SEQUENCER_KIT, TABLA_SEQUENCER_KIT,
    TAIKO_KANE_SEQUENCER_KIT, WOOD_BLIP_SEQUENCER_KIT,
};

/// Kit tonic reference. Voice 0 of the Metal kit sits on the tonic
/// (degree 0, octave 0); the sympathy bus modes are 2x/4x/6x this.
pub const TONIC_HZ: f32 = 55.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GestureKind {
    /// Irama cycle (spec 6.6.2), the microtonal/Metal gesture.
    Irama,
    /// Layakari subdivision cycle (spec 6.6.3, Phase 12): the
    /// Next gesture cycles subdivisions per step 1 -> 3 -> 5 ->
    /// 7 -> 9 -> 1, landing at the next bar head (sam).
    Layakari,
    /// No gesture yet for this culture (Western/Japanese/Arab
    /// candidates are memos only, spec 6.6.3).
    Stub,
}

#[derive(Clone, Copy)]
pub struct CultureSphere {
    pub name: &'static str,
    pub kit_name: &'static str,
    pub kit: SequencerKit,
    pub scale_group: GroupId,
    /// Scale index within the group that GROUP selection resets to
    /// (spec 4.4.5: GROUP sets kit + scale group as initial values;
    /// pressing GROUP again returns to the initial scale).
    pub default_scale: usize,
    /// LED silhouette (spec 4.4.4 examples).
    pub silhouette: [bool; 8],
    pub gesture: GestureKind,
}

const fn silhouette(pattern: u8) -> [bool; 8] {
    let mut leds = [false; 8];
    let mut index = 0;
    while index < 8 {
        leds[index] = pattern & (0x80 >> index) != 0;
        index += 1;
    }
    leds
}

/// The five culture spheres in spec 4.4.3 table order. GROUP cycles
/// in this order; the power-on culture is microtonal/Metal, the
/// first slice built (spec 10.1).
pub const CULTURES: [CultureSphere; 5] = [
    CultureSphere {
        name: "Western",
        kit_name: "Wood & Blip",
        kit: WOOD_BLIP_SEQUENCER_KIT,
        scale_group: GroupId::Diatonic,
        default_scale: 0, // Ionian
        silhouette: silhouette(0b1000_1000),
        gesture: GestureKind::Stub,
    },
    CultureSphere {
        name: "Arab",
        kit_name: "Skin",
        kit: SKIN_SEQUENCER_KIT,
        scale_group: GroupId::Maqam,
        default_scale: 1, // Hijaz (spec 5 example)
        silhouette: silhouette(0b1010_1010),
        gesture: GestureKind::Stub,
    },
    CultureSphere {
        name: "Indian",
        kit_name: "Tabla",
        kit: TABLA_SEQUENCER_KIT,
        scale_group: GroupId::Melakarta,
        default_scale: 2, // Mayamalavagowla
        silhouette: silhouette(0b1011_0100),
        gesture: GestureKind::Layakari,
    },
    CultureSphere {
        name: "Japanese",
        kit_name: "Taiko & Kane",
        kit: TAIKO_KANE_SEQUENCER_KIT,
        scale_group: GroupId::Japanese,
        default_scale: 0, // Hirajoshi (spec 5 example)
        silhouette: silhouette(0b1001_0010),
        gesture: GestureKind::Stub,
    },
    CultureSphere {
        name: "Microtonal",
        kit_name: "Metal",
        kit: METAL_SEQUENCER_KIT,
        scale_group: GroupId::Full,
        default_scale: 3, // Slendro approximation (spec 6.6.2)
        silhouette: silhouette(0b1110_1110),
        gesture: GestureKind::Irama,
    },
];

pub const CULTURE_COUNT: usize = CULTURES.len();
/// Power-on culture: microtonal/Metal (spec 10.1, first kit built).
pub const STARTUP_CULTURE: usize = 4;

const SCALE_GROUPS: [GroupId; Scales::GROUPS] = [
    GroupId::Diatonic,
    GroupId::Maqam,
    GroupId::Melakarta,
    GroupId::Japanese,
    GroupId::Full,
];

/// Total scales across all groups: the arplus 31 plus the
/// slendro/pelog approximations added in batch 9.
pub fn scale_count(scales: &Scales) -> usize {
    SCALE_GROUPS
        .iter()
        .map(|group| scales.number_of_scales(*group))
        .sum()
}

/// Flat SCALE-cycle index -> (group, index within group). The cycle
/// order is group order, then library order within the group.
pub fn scale_at(scales: &Scales, flat: usize) -> Option<(GroupId, usize)> {
    let mut remaining = flat;
    for group in SCALE_GROUPS {
        let count = scales.number_of_scales(group);
        if remaining < count {
            return Some((group, remaining));
        }
        remaining -= count;
    }
    None
}

/// (group, index within group) -> flat SCALE-cycle index.
pub fn flat_index(scales: &Scales, group: GroupId, index: usize) -> Option<usize> {
    if index >= scales.number_of_scales(group) {
        return None;
    }
    let mut flat = index;
    for earlier in SCALE_GROUPS {
        if earlier == group {
            return Some(flat);
        }
        flat += scales.number_of_scales(earlier);
    }
    None
}

/// Default flat scale index for a culture (what GROUP resets to).
pub fn culture_default_scale(scales: &Scales, culture: usize) -> usize {
    let sphere = &CULTURES[culture % CULTURE_COUNT];
    flat_index(scales, sphere.scale_group, sphere.default_scale).unwrap_or(0)
}

/// Build the DSP tuning for a flat scale index: cumulative cents
/// from the library's quarter-tone steps (1 step = 50 cents), so
/// maqam quarter tones and the slendro/pelog approximations are
/// exact at cent resolution.
pub fn tuning_for_scale(scales: &Scales, flat: usize) -> Tuning {
    let Some((group, index)) = scale_at(scales, flat) else {
        return Tuning::default();
    };
    let Some(steps) = scales.scale_steps(group, index) else {
        return Tuning::default();
    };
    let mut cents = [0_i16; 24];
    let mut cumulative = 0_i16;
    for (slot, step) in cents.iter_mut().zip(steps.iter()) {
        *slot = cumulative;
        cumulative += *step as i16 * 50;
    }
    Tuning::new(TONIC_HZ, &cents[..steps.len()]).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_cultures_with_metal_startup_and_distinct_silhouettes() {
        assert_eq!(CULTURE_COUNT, 5);
        assert_eq!(CULTURES[STARTUP_CULTURE].name, "Microtonal");
        assert_eq!(CULTURES[STARTUP_CULTURE].kit_name, "Metal");
        assert_eq!(CULTURES[STARTUP_CULTURE].gesture, GestureKind::Irama);
        for (index, culture) in CULTURES.iter().enumerate() {
            for other in CULTURES.iter().skip(index + 1) {
                assert_ne!(culture.silhouette, other.silhouette);
            }
        }
    }

    #[test]
    fn western_culture_plays_wood_blip_kit() {
        // Phase 9: the Western slice drops its own kit into the
        // table (Japanese Phase 10, Arab Phase 11, Indian
        // Phase 12 followed; every culture has its own kit).
        let western = &CULTURES[0];
        assert_eq!(western.name, "Western");
        assert_eq!(western.kit_name, "Wood & Blip");
        assert_eq!(western.kit.definition.name, "Wood & Blip");
        // Every scene keeps the colotomic low (voice 0), spec 6.5.
        for mask in western
            .kit
            .scene_masks
            .iter()
            .take(western.kit.scene_count as usize)
        {
            assert_ne!(mask & 0b00_0001, 0, "scene {mask:06b} drops voice 0");
        }
        assert_eq!(CULTURES[STARTUP_CULTURE].kit.definition.name, "Metal");
    }

    #[test]
    fn japanese_culture_plays_taiko_kane_kit() {
        // Phase 10: the Japanese slice drops its own kit into the
        // table; every scene keeps the colotomic low (spec 6.5).
        let japanese = &CULTURES[3];
        assert_eq!(japanese.name, "Japanese");
        assert_eq!(japanese.kit_name, "Taiko & Kane");
        assert_eq!(japanese.kit.definition.name, "Taiko & Kane");
        for mask in japanese
            .kit
            .scene_masks
            .iter()
            .take(japanese.kit.scene_count as usize)
        {
            assert_ne!(mask & 0b00_0001, 0, "scene {mask:06b} drops voice 0");
        }
    }

    #[test]
    fn arab_culture_plays_skin_kit() {
        // Phase 11: the Arab slice drops its own kit into the
        // table; every scene keeps the colotomic low (spec 6.5).
        let arab = &CULTURES[1];
        assert_eq!(arab.name, "Arab");
        assert_eq!(arab.kit_name, "Skin");
        assert_eq!(arab.kit.definition.name, "Skin");
        for mask in arab
            .kit
            .scene_masks
            .iter()
            .take(arab.kit.scene_count as usize)
        {
            assert_ne!(mask & 0b00_0001, 0, "scene {mask:06b} drops voice 0");
        }
    }

    #[test]
    fn indian_culture_plays_tabla_kit_with_layakari() {
        // Phase 12: the Indian slice drops its own kit into the
        // table and carries the layakari gesture; every scene
        // keeps the colotomic low (spec 6.5). No culture falls
        // back to Metal anymore.
        let indian = &CULTURES[2];
        assert_eq!(indian.name, "Indian");
        assert_eq!(indian.kit_name, "Tabla");
        assert_eq!(indian.kit.definition.name, "Tabla");
        assert_eq!(indian.gesture, GestureKind::Layakari);
        for mask in indian
            .kit
            .scene_masks
            .iter()
            .take(indian.kit.scene_count as usize)
        {
            assert_ne!(mask & 0b00_0001, 0, "scene {mask:06b} drops voice 0");
        }
        for culture in &CULTURES {
            if culture.name != "Microtonal" {
                assert_ne!(culture.kit.definition.name, "Metal", "{}", culture.name);
            }
        }
    }

    #[test]
    fn scale_cycle_covers_every_scale_exactly_once() {
        let scales = Scales::new();
        // 31 arplus scales + slendro/pelog approximations.
        assert_eq!(scale_count(&scales), 33);
        for flat in 0..scale_count(&scales) {
            let (group, index) = scale_at(&scales, flat).unwrap();
            assert_eq!(flat_index(&scales, group, index), Some(flat));
            let tuning = tuning_for_scale(&scales, flat);
            assert_eq!(tuning.tonic_hz, TONIC_HZ);
            assert!(tuning.len >= 3);
        }
        assert_eq!(scale_at(&scales, 33), None);
    }

    #[test]
    fn culture_defaults_land_in_their_scale_groups() {
        let scales = Scales::new();
        for (index, culture) in CULTURES.iter().enumerate() {
            let flat = culture_default_scale(&scales, index);
            let (group, scale) = scale_at(&scales, flat).unwrap();
            assert_eq!(group, culture.scale_group, "{}", culture.name);
            assert_eq!(scale, culture.default_scale, "{}", culture.name);
        }
        // Startup: Metal kit in slendro approximation.
        let tuning = tuning_for_scale(&scales, culture_default_scale(&scales, STARTUP_CULTURE));
        assert_eq!(&tuning.cents[..5], &[0, 250, 500, 750, 1000]);
        assert_eq!(tuning.len, 5);
    }

    #[test]
    fn microtonal_scales_are_exact_in_cents() {
        let scales = Scales::new();
        // Hijaz (Arab default): S S3 S T S T T in quarter tones.
        let hijaz = tuning_for_scale(&scales, culture_default_scale(&scales, 1));
        assert_eq!(&hijaz.cents[..7], &[0, 100, 400, 500, 700, 800, 1000]);
        // Pelog approximation is the last scale in the cycle.
        let pelog = tuning_for_scale(&scales, 32);
        assert_eq!(&pelog.cents[..7], &[0, 150, 300, 550, 700, 800, 950]);
    }
}
