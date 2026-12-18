// SPDX-License-Identifier: GPL-3.0-or-later
//! Groovebox settings record stored in QSPI flash.
//!
//! Format v5 (current), 64 bytes, little-endian:
//!
//! ```text
//! offset  size  field
//! 0       4     magic "GBST"
//! 4       1     format version (5)
//! 5       1     RS/NX jack mode (0 = Reset, 1 = Gesture)
//! 6       1     external clock PPQN (1, 2, 4, 8, or 24)
//! 7       1     culture sphere + 1 (batch 9; 0 = unset, startup
//!               culture)
//! 8       4     sequence number (u32, grows with every save)
//! 12      1     flat scale index + 1 (batch 9; 0 = unset, culture
//!               default scale)
//! 13      1     loop window, packed (phrase lock batch; was
//!               reserved-zero in v2, so v2 records decode as the
//!               full 16-step / 4-bar window)
//! 14      1     phrase lock present (0/1)
//! 15      1     lock Density at capture
//! 16      1     lock Scene index at capture
//! 17      1     lock Irama at capture
//! 18      1     lock template slot (1..=8)
//! 19      1     lock loop window, packed
//! 20      8     lock Euclidean spec: (k_max, rotation) x
//!               foundation / pair / key / shimmer
//! 28      6     lock voice velocities
//! 34      1     Ombak base value (params batch; 0..=255,
//!               default 64 = the previous fixed 0.25)
//! 35      1     Rotation base value (steps, 0..=15)
//! 36      1     Probability base value (0..=255, default 255)
//! 37      1     Interaction base value (advanced batch;
//!               0..=255, default 128; 0 = previous behavior)
//! 38      24    reserved (0)
//! 62      2     CRC-16/USB over bytes [0..62)
//! ```
//!
//! Format v4 was identical except byte 37 was reserved zero;
//! it decodes with the Interaction default (128). Format v3
//! additionally had bytes 34..37 reserved zero and decodes
//! with the parameter defaults above.
//!
//! Packed window: bits 0..3 index `WINDOW_STEP_WIDTHS`
//! (16/12/8/6/4), bits 3..5 index `WINDOW_BAR_COUNTS` (4/2/1).
//! Out-of-range packed values decode as the full window, and a
//! lock block with out-of-range fields decodes as no lock,
//! rather than rejecting the whole record.
//!
//! Format v2 (legacy, read-only) was 16 bytes: the same header
//! through offset 13 (reserved-zero there), CRC over [0..14).
//! It decodes with the full window and no lock. Format v1 was
//! 8 bytes: magic, version 1, jack mode, CRC over the first 6
//! bytes; it decodes with PPQN 4 and sequence 0.
//!
//! The record lives in two flash sectors (A/B slots). Each save writes
//! the slot that does not hold the newest valid record, with the
//! sequence incremented, so a power loss mid-erase/write leaves the
//! previous settings intact in the other slot. [`newest`] picks the
//! winning slot at load time.

use crc::{Crc, CRC_16_USB};

use crate::clock::PPQN_OPTIONS;
use crate::sequencer::{
    LoopWindow, PatternSpec, PhraseLock, RoleSpec, Template, WINDOW_BAR_COUNTS, WINDOW_STEP_WIDTHS,
};

const MAGIC: [u8; 4] = *b"GBST";
const VERSION: u8 = 5;
const V4_VERSION: u8 = 4;
const V3_VERSION: u8 = 3;
const V2_VERSION: u8 = 2;
const LEGACY_VERSION: u8 = 1;
const LEGACY_SIZE: usize = 8;
const CRC: Crc<u16> = Crc::<u16>::new(&CRC_16_USB);

pub const DEFAULT_PPQN: u8 = 4;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum RsnxJackMode {
    #[default]
    Reset = 0,
    Gesture = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GrooveboxSettings {
    pub rsnx_jack_mode: RsnxJackMode,
    pub ppqn: u8,
    /// Culture sphere index (spec 4.4.5), persisted so the
    /// instrument resumes where it left off (spec 0.1). `None`
    /// before the first save: startup culture/scale apply.
    pub culture: Option<u8>,
    /// Flat scale-cycle index, persisted with the culture.
    pub scale: Option<u8>,
    /// Loop window (phrase lock batch), persisted so a narrowed
    /// loop resumes after a power cycle.
    pub window: LoopWindow,
    /// Frozen phrase, persisted so a locked phrase survives a
    /// power cycle. `None` when unlocked.
    pub lock: Option<PhraseLock>,
    /// Ombak base value 0..=255 (params batch, resolving spec
    /// undecided item 14): pair detune amount, default 64
    /// (0.25, the previous fixed value). Assignable CV adds on
    /// top live; the base is edited in settings mode.
    pub ombak: u8,
    /// Rotation base value in steps 0..=15: Euclidean placement
    /// rotation (colotomic anchor excluded).
    pub rotation: u8,
    /// Probability base value 0..=255 (255 = every hit speaks).
    pub probability: u8,
    /// Interaction base value 0..=255 (advanced batch): scales
    /// Directed Sympathy dynamism, Ghost Memory, and Tihai
    /// arming. Default 128; 0 = previous behavior exactly.
    /// Assignable CV adds on top live.
    pub interaction: u8,
}

impl Default for GrooveboxSettings {
    fn default() -> Self {
        Self {
            rsnx_jack_mode: RsnxJackMode::default(),
            ppqn: DEFAULT_PPQN,
            culture: None,
            scale: None,
            window: LoopWindow::default(),
            lock: None,
            ombak: 64,
            rotation: 0,
            probability: u8::MAX,
            interaction: 128,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidGrooveboxSettings {
    Magic,
    Version,
    Mode,
    Ppqn,
    Crc,
}

impl GrooveboxSettings {
    pub const SIZE: usize = 64;

    pub fn to_bytes(self, sequence: u32) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = VERSION;
        bytes[5] = self.rsnx_jack_mode as u8;
        bytes[6] = self.ppqn;
        bytes[7] = self.culture.map(|culture| culture + 1).unwrap_or(0);
        bytes[12] = self.scale.map(|scale| scale + 1).unwrap_or(0);
        bytes[13] = pack_window(self.window);
        bytes[34] = self.ombak;
        bytes[35] = self.rotation.min(15);
        bytes[36] = self.probability;
        bytes[37] = self.interaction;
        bytes[8..12].copy_from_slice(&sequence.to_le_bytes());
        if let Some(lock) = self.lock {
            bytes[14] = 1;
            bytes[15] = lock.density;
            bytes[16] = lock.scene_index;
            bytes[17] = lock.irama;
            bytes[18] = lock.template.slot();
            bytes[19] = pack_window(lock.window);
            let roles = [
                lock.spec.foundation,
                lock.spec.pair,
                lock.spec.key,
                lock.spec.shimmer,
            ];
            for (index, role) in roles.iter().enumerate() {
                bytes[20 + index * 2] = role.k_max;
                bytes[21 + index * 2] = role.rotation;
            }
            bytes[28..34].copy_from_slice(&lock.spec.velocities);
        }
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    /// Decode one slot's bytes. Returns the settings and the record's
    /// sequence number (0 for legacy v1 records). Bytes beyond a
    /// legacy record's 8 bytes are ignored, so a v1 record followed by
    /// erased flash (0xFF) still decodes.
    pub fn from_bytes(bytes: [u8; Self::SIZE]) -> Result<(Self, u32), InvalidGrooveboxSettings> {
        if bytes[..4] != MAGIC {
            return Err(InvalidGrooveboxSettings::Magic);
        }
        match bytes[4] {
            LEGACY_VERSION => Self::from_bytes_v1(bytes),
            V2_VERSION => Self::from_bytes_v2(bytes),
            V3_VERSION => Self::from_bytes_v3(bytes, false, false),
            V4_VERSION => Self::from_bytes_v3(bytes, true, false),
            VERSION => Self::from_bytes_v3(bytes, true, true),
            _ => Err(InvalidGrooveboxSettings::Version),
        }
    }

    fn from_bytes_v1(bytes: [u8; Self::SIZE]) -> Result<(Self, u32), InvalidGrooveboxSettings> {
        let rsnx_jack_mode = decode_mode(bytes[5])?;
        let stored_crc = u16::from_le_bytes([bytes[6], bytes[7]]);
        if CRC.checksum(&bytes[..LEGACY_SIZE - 2]) != stored_crc {
            return Err(InvalidGrooveboxSettings::Crc);
        }
        Ok((
            Self {
                rsnx_jack_mode,
                ppqn: DEFAULT_PPQN,
                culture: None,
                scale: None,
                window: LoopWindow::default(),
                lock: None,
                ..Self::default()
            },
            0,
        ))
    }

    fn from_bytes_v2(bytes: [u8; Self::SIZE]) -> Result<(Self, u32), InvalidGrooveboxSettings> {
        let stored_crc = u16::from_le_bytes([bytes[14], bytes[15]]);
        if CRC.checksum(&bytes[..14]) != stored_crc {
            return Err(InvalidGrooveboxSettings::Crc);
        }
        let rsnx_jack_mode = decode_mode(bytes[5])?;
        let ppqn = bytes[6];
        if !PPQN_OPTIONS.contains(&ppqn) {
            return Err(InvalidGrooveboxSettings::Ppqn);
        }
        let sequence = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        // Batch 9 fields in formerly reserved bytes. Out-of-range
        // values (corrupt or future format) decode as unset rather
        // than rejecting the whole record: PPQN/mode stay usable.
        let culture = match bytes[7] {
            0 => None,
            value @ 1..=5 => Some(value - 1),
            _ => None,
        };
        let scale = match bytes[12] {
            0 => None,
            value @ 1..=64 => Some(value - 1),
            _ => None,
        };
        Ok((
            Self {
                rsnx_jack_mode,
                ppqn,
                culture,
                scale,
                window: LoopWindow::default(),
                lock: None,
                ..Self::default()
            },
            sequence,
        ))
    }

    fn from_bytes_v3(
        bytes: [u8; Self::SIZE],
        has_params: bool,
        has_interaction: bool,
    ) -> Result<(Self, u32), InvalidGrooveboxSettings> {
        let stored_crc = u16::from_le_bytes([bytes[62], bytes[63]]);
        if CRC.checksum(&bytes[..62]) != stored_crc {
            return Err(InvalidGrooveboxSettings::Crc);
        }
        let rsnx_jack_mode = decode_mode(bytes[5])?;
        let ppqn = bytes[6];
        if !PPQN_OPTIONS.contains(&ppqn) {
            return Err(InvalidGrooveboxSettings::Ppqn);
        }
        let sequence = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let culture = match bytes[7] {
            0 => None,
            value @ 1..=5 => Some(value - 1),
            _ => None,
        };
        let scale = match bytes[12] {
            0 => None,
            value @ 1..=64 => Some(value - 1),
            _ => None,
        };
        Ok((
            Self {
                rsnx_jack_mode,
                ppqn,
                culture,
                scale,
                window: unpack_window(bytes[13]),
                lock: decode_lock(&bytes),
                // v3 records have reserved zeros here; parameter
                // defaults apply instead of ombak 0 / probability 0.
                ombak: if has_params { bytes[34] } else { 64 },
                rotation: if has_params { bytes[35].min(15) } else { 0 },
                probability: if has_params { bytes[36] } else { u8::MAX },
                // v4 records have reserved zero here; the
                // default applies instead of interaction 0.
                interaction: if has_interaction { bytes[37] } else { 128 },
            },
            sequence,
        ))
    }
}

fn pack_window(window: LoopWindow) -> u8 {
    let steps = WINDOW_STEP_WIDTHS
        .iter()
        .position(|width| *width == window.steps)
        .unwrap_or(0) as u8;
    let bars = WINDOW_BAR_COUNTS
        .iter()
        .position(|count| *count == window.bars)
        .unwrap_or(0) as u8;
    steps | (bars << 3)
}

fn unpack_window(byte: u8) -> LoopWindow {
    let steps = WINDOW_STEP_WIDTHS
        .get((byte & 0x07) as usize)
        .copied()
        .unwrap_or(16);
    let bars = WINDOW_BAR_COUNTS
        .get(((byte >> 3) & 0x03) as usize)
        .copied()
        .unwrap_or(4);
    LoopWindow { steps, bars }
}

/// Decode the lock block. Any out-of-range field (corrupt or
/// future format) decodes as no lock rather than rejecting the
/// whole record: PPQN/mode/window stay usable.
fn decode_lock(bytes: &[u8; GrooveboxSettings::SIZE]) -> Option<PhraseLock> {
    if bytes[14] != 1 {
        return None;
    }
    let template = Template::from_slot(bytes[18]).ok()?;
    let role = |index: usize| -> Option<RoleSpec> {
        let k_max = bytes[20 + index * 2];
        let rotation = bytes[21 + index * 2];
        if k_max > 16 || rotation >= 16 {
            return None;
        }
        Some(RoleSpec { k_max, rotation })
    };
    let mut velocities = [0_u8; 6];
    velocities.copy_from_slice(&bytes[28..34]);
    Some(PhraseLock {
        density: bytes[15],
        scene_index: bytes[16],
        irama: bytes[17],
        template,
        window: unpack_window(bytes[19]),
        spec: PatternSpec {
            foundation: role(0)?,
            pair: role(1)?,
            key: role(2)?,
            shimmer: role(3)?,
            velocities,
        },
    })
}

fn decode_mode(byte: u8) -> Result<RsnxJackMode, InvalidGrooveboxSettings> {
    match byte {
        0 => Ok(RsnxJackMode::Reset),
        1 => Ok(RsnxJackMode::Gesture),
        _ => Err(InvalidGrooveboxSettings::Mode),
    }
}

/// Pick the newest valid record from the two A/B slots. Returns the
/// settings, its sequence number, and which slot (0 or 1) it came
/// from, so the next save can write the other slot. `None` when
/// neither slot holds a valid record (fresh or fully corrupt flash).
pub fn newest(
    slots: [[u8; GrooveboxSettings::SIZE]; 2],
) -> Option<(GrooveboxSettings, u32, usize)> {
    let decoded = [
        GrooveboxSettings::from_bytes(slots[0]).ok(),
        GrooveboxSettings::from_bytes(slots[1]).ok(),
    ];
    match decoded {
        [Some(a), Some(b)] => {
            // Wrapping comparison: sequences only ever increment by
            // one per save, so the difference stays tiny.
            if (b.1.wrapping_sub(a.1) as i32) > 0 {
                Some((b.0, b.1, 1))
            } else {
                Some((a.0, a.1, 0))
            }
        }
        [Some(a), None] => Some((a.0, a.1, 0)),
        [None, Some(b)] => Some((b.0, b.1, 1)),
        [None, None] => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: RsnxJackMode, ppqn: u8) -> GrooveboxSettings {
        GrooveboxSettings {
            rsnx_jack_mode: mode,
            ppqn,
            culture: None,
            scale: None,
            window: LoopWindow::default(),
            lock: None,
            ombak: 64,
            rotation: 0,
            probability: u8::MAX,
            interaction: 128,
        }
    }

    #[test]
    fn culture_and_scale_round_trip_and_unset_decodes() {
        let original = GrooveboxSettings {
            culture: Some(4),
            scale: Some(32),
            ..settings(RsnxJackMode::Gesture, 24)
        };
        assert_eq!(
            GrooveboxSettings::from_bytes(original.to_bytes(7)),
            Ok((original, 7))
        );
        // Pre-batch-9 record: reserved bytes zero -> unset.
        let (decoded, _) =
            GrooveboxSettings::from_bytes(settings(RsnxJackMode::Reset, 4).to_bytes(1)).unwrap();
        assert_eq!(decoded.culture, None);
        assert_eq!(decoded.scale, None);
        // Out-of-range culture byte with valid CRC: unset, not error.
        let mut bytes = original.to_bytes(7);
        bytes[7] = 200;
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        let (decoded, _) = GrooveboxSettings::from_bytes(bytes).unwrap();
        assert_eq!(decoded.culture, None);
        assert_eq!(decoded.scale, Some(32));
    }

    fn legacy_bytes(mode: RsnxJackMode) -> [u8; GrooveboxSettings::SIZE] {
        // v1 record followed by erased flash, as on existing hardware.
        let mut bytes = [0xFF; GrooveboxSettings::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = LEGACY_VERSION;
        bytes[5] = mode as u8;
        let crc = CRC.checksum(&bytes[..6]);
        bytes[6..8].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    #[test]
    fn settings_round_trip_modes_ppqn_and_sequence() {
        for mode in [RsnxJackMode::Reset, RsnxJackMode::Gesture] {
            for ppqn in PPQN_OPTIONS {
                let original = settings(mode, ppqn);
                assert_eq!(
                    GrooveboxSettings::from_bytes(original.to_bytes(9)),
                    Ok((original, 9))
                );
            }
        }
    }

    #[test]
    fn default_ppqn_is_four() {
        assert_eq!(GrooveboxSettings::default().ppqn, 4);
    }

    #[test]
    fn legacy_v1_record_migrates_with_default_ppqn() {
        let (decoded, sequence) =
            GrooveboxSettings::from_bytes(legacy_bytes(RsnxJackMode::Gesture)).unwrap();
        assert_eq!(decoded, settings(RsnxJackMode::Gesture, DEFAULT_PPQN));
        assert_eq!(sequence, 0);
    }

    #[test]
    fn settings_reject_corrupt_or_unknown_records() {
        let mut bytes = settings(RsnxJackMode::Gesture, 24).to_bytes(3);
        bytes[63] ^= 0x80;
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Crc)
        );

        // Bit flip in the sequence (header) is CRC-covered in v2.
        let mut bytes = settings(RsnxJackMode::Gesture, 24).to_bytes(3);
        bytes[8] ^= 0x01;
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Crc)
        );

        // Unknown mode / PPQN with recomputed CRC are still rejected.
        let mut bytes = settings(RsnxJackMode::Gesture, 24).to_bytes(3);
        bytes[5] = 2;
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Mode)
        );

        let mut bytes = settings(RsnxJackMode::Gesture, 24).to_bytes(3);
        bytes[6] = 3;
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Ppqn)
        );

        // Erased flash and garbage.
        assert!(GrooveboxSettings::from_bytes([0xFF; GrooveboxSettings::SIZE]).is_err());
        assert!(GrooveboxSettings::from_bytes([0; GrooveboxSettings::SIZE]).is_err());
    }

    #[test]
    fn newest_picks_higher_sequence() {
        let a = settings(RsnxJackMode::Reset, 4).to_bytes(5);
        let b = settings(RsnxJackMode::Gesture, 24).to_bytes(6);
        assert_eq!(
            newest([a, b]),
            Some((settings(RsnxJackMode::Gesture, 24), 6, 1))
        );
        assert_eq!(
            newest([b, a]),
            Some((settings(RsnxJackMode::Gesture, 24), 6, 0))
        );
    }

    #[test]
    fn newest_falls_back_when_newest_slot_is_corrupt() {
        let older = settings(RsnxJackMode::Reset, 8).to_bytes(5);
        let mut corrupt_newer = settings(RsnxJackMode::Gesture, 24).to_bytes(6);
        corrupt_newer[10] ^= 0xFF; // power loss mid-write simulation
        assert_eq!(
            newest([older, corrupt_newer]),
            Some((settings(RsnxJackMode::Reset, 8), 5, 0))
        );
        // Erased slot (never written) behaves the same.
        assert_eq!(
            newest([older, [0xFF; GrooveboxSettings::SIZE]]),
            Some((settings(RsnxJackMode::Reset, 8), 5, 0))
        );
    }

    #[test]
    fn newest_migrates_legacy_slot_and_prefers_v2() {
        let legacy = legacy_bytes(RsnxJackMode::Gesture);
        assert_eq!(
            newest([legacy, [0xFF; GrooveboxSettings::SIZE]]),
            Some((settings(RsnxJackMode::Gesture, DEFAULT_PPQN), 0, 0))
        );
        let v2 = settings(RsnxJackMode::Reset, 1).to_bytes(1);
        assert_eq!(
            newest([legacy, v2]),
            Some((settings(RsnxJackMode::Reset, 1), 1, 1))
        );
    }

    #[test]
    fn newest_none_when_both_slots_invalid() {
        assert_eq!(
            newest([
                [0xFF; GrooveboxSettings::SIZE],
                [0xFF; GrooveboxSettings::SIZE]
            ]),
            None
        );
        assert_eq!(
            newest([
                [0; GrooveboxSettings::SIZE],
                [0xFF; GrooveboxSettings::SIZE]
            ]),
            None
        );
    }
    #[test]
    fn window_and_lock_round_trip() {
        let lock = PhraseLock {
            density: 216,
            scene_index: 1,
            irama: 128,
            template: Template::Kotekan,
            window: LoopWindow::new(12, 2).unwrap(),
            spec: PatternSpec {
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
        };
        let original = GrooveboxSettings {
            window: LoopWindow::new(8, 1).unwrap(),
            lock: Some(lock),
            ..settings(RsnxJackMode::Gesture, 24)
        };
        assert_eq!(
            GrooveboxSettings::from_bytes(original.to_bytes(11)),
            Ok((original, 11))
        );
        // Every window combination packs/unpacks.
        for steps in WINDOW_STEP_WIDTHS {
            for bars in WINDOW_BAR_COUNTS {
                let window = LoopWindow::new(steps, bars).unwrap();
                assert_eq!(unpack_window(pack_window(window)), window);
            }
        }
        // Corrupt lock field (valid CRC): no lock, record usable.
        let mut bytes = original.to_bytes(11);
        bytes[20] = 99; // foundation k_max out of range
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        let (decoded, _) = GrooveboxSettings::from_bytes(bytes).unwrap();
        assert_eq!(decoded.lock, None);
        assert_eq!(decoded.window, original.window);
    }

    #[test]
    fn legacy_v2_record_migrates_with_full_window_no_lock() {
        // v2 record followed by erased flash, as on existing
        // hardware: 16-byte header, CRC over [0..14).
        let mut bytes = [0xFF; GrooveboxSettings::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = V2_VERSION;
        bytes[5] = RsnxJackMode::Gesture as u8;
        bytes[6] = 8;
        bytes[7] = 5; // culture 4
        bytes[8..12].copy_from_slice(&42_u32.to_le_bytes());
        bytes[12] = 33; // scale 32
        bytes[13] = 0; // reserved
        let crc = CRC.checksum(&bytes[..14]);
        bytes[14..16].copy_from_slice(&crc.to_le_bytes());
        let (decoded, sequence) = GrooveboxSettings::from_bytes(bytes).unwrap();
        assert_eq!(sequence, 42);
        assert_eq!(decoded.ppqn, 8);
        assert_eq!(decoded.culture, Some(4));
        assert_eq!(decoded.scale, Some(32));
        assert_eq!(decoded.window, LoopWindow::default());
        assert_eq!(decoded.lock, None);
    }

    #[test]
    fn params_round_trip_and_v3_migrates_with_defaults() {
        // Params batch (GBST v4): Ombak/Rotation/Probability
        // base values persist in reserved bytes 34..37.
        let original = GrooveboxSettings {
            ombak: 192,
            rotation: 11,
            probability: 166,
            interaction: 204,
            ..settings(RsnxJackMode::Reset, 4)
        };
        assert_eq!(
            GrooveboxSettings::from_bytes(original.to_bytes(13)),
            Ok((original, 13))
        );
        // Out-of-range rotation byte clamps, record stays usable.
        let mut bytes = original.to_bytes(13);
        bytes[35] = 200;
        let crc = CRC.checksum(&bytes[..62]);
        bytes[62..].copy_from_slice(&crc.to_le_bytes());
        let (decoded, _) = GrooveboxSettings::from_bytes(bytes).unwrap();
        assert_eq!(decoded.rotation, 15);
        // v3 record (bytes 34..37 reserved zero): parameter
        // defaults apply — ombak 64 (previous fixed 0.25),
        // rotation 0, probability 255 — not zeros.
        let mut v3 = settings(RsnxJackMode::Gesture, 4).to_bytes(9);
        v3[4] = V3_VERSION;
        v3[34] = 0;
        v3[35] = 0;
        v3[36] = 0;
        let crc = CRC.checksum(&v3[..62]);
        v3[62..].copy_from_slice(&crc.to_le_bytes());
        let (decoded, sequence) = GrooveboxSettings::from_bytes(v3).unwrap();
        assert_eq!(sequence, 9);
        assert_eq!(decoded.ombak, 64);
        assert_eq!(decoded.rotation, 0);
        assert_eq!(decoded.probability, u8::MAX);
        assert_eq!(decoded.interaction, 128);
        // v4 record (byte 37 reserved zero): Interaction
        // default 128 applies, not 0.
        let mut v4 = original.to_bytes(14);
        v4[4] = V4_VERSION;
        v4[37] = 0;
        let crc = CRC.checksum(&v4[..62]);
        v4[62..].copy_from_slice(&crc.to_le_bytes());
        let (decoded, _) = GrooveboxSettings::from_bytes(v4).unwrap();
        assert_eq!(decoded.interaction, 128);
        assert_eq!(decoded.ombak, 192);
    }
}
