// SPDX-License-Identifier: GPL-3.0-or-later
//! Groovebox settings record stored in QSPI flash.
//!
//! Format v2 (current), 16 bytes, little-endian:
//!
//! ```text
//! offset  size  field
//! 0       4     magic "GBST"
//! 4       1     format version (2)
//! 5       1     RS/NX jack mode (0 = Reset, 1 = Gesture)
//! 6       1     external clock PPQN (1, 2, 4, 8, or 24)
//! 7       1     culture sphere + 1 (batch 9; 0 = unset, startup
//!               culture). Was reserved-zero, so pre-batch-9 records
//!               decode as unset and old firmware ignores the byte.
//! 8       4     sequence number (u32, grows with every save)
//! 12      1     flat scale index + 1 (batch 9; 0 = unset, culture
//!               default scale)
//! 13      1     reserved (0)
//! 14      2     CRC-16/USB over bytes [0..14)
//! ```
//!
//! Format v1 (legacy, read-only) was 8 bytes: magic, version 1, jack
//! mode, CRC-16/USB over the first 6 bytes. It had no PPQN (the clock
//! fell back to 4 PPQN on every power cycle) and no sequence number,
//! so it decodes with PPQN 4 and sequence 0.
//!
//! The record lives in two flash sectors (A/B slots). Each save writes
//! the slot that does not hold the newest valid record, with the
//! sequence incremented, so a power loss mid-erase/write leaves the
//! previous settings intact in the other slot. [`newest`] picks the
//! winning slot at load time.

use crc::{Crc, CRC_16_USB};

use crate::clock::PPQN_OPTIONS;

const MAGIC: [u8; 4] = *b"GBST";
const VERSION: u8 = 2;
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
}

impl Default for GrooveboxSettings {
    fn default() -> Self {
        Self {
            rsnx_jack_mode: RsnxJackMode::default(),
            ppqn: DEFAULT_PPQN,
            culture: None,
            scale: None,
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
    pub const SIZE: usize = 16;

    pub fn to_bytes(self, sequence: u32) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = VERSION;
        bytes[5] = self.rsnx_jack_mode as u8;
        bytes[6] = self.ppqn;
        bytes[7] = self.culture.map(|culture| culture + 1).unwrap_or(0);
        bytes[12] = self.scale.map(|scale| scale + 1).unwrap_or(0);
        bytes[8..12].copy_from_slice(&sequence.to_le_bytes());
        let crc = CRC.checksum(&bytes[..14]);
        bytes[14..].copy_from_slice(&crc.to_le_bytes());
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
            VERSION => Self::from_bytes_v2(bytes),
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
            },
            sequence,
        ))
    }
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
        let crc = CRC.checksum(&bytes[..14]);
        bytes[14..].copy_from_slice(&crc.to_le_bytes());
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
        bytes[15] ^= 0x80;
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
        let crc = CRC.checksum(&bytes[..14]);
        bytes[14..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Mode)
        );

        let mut bytes = settings(RsnxJackMode::Gesture, 24).to_bytes(3);
        bytes[6] = 3;
        let crc = CRC.checksum(&bytes[..14]);
        bytes[14..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Ppqn)
        );

        // Erased flash and garbage.
        assert!(GrooveboxSettings::from_bytes([0xFF; 16]).is_err());
        assert!(GrooveboxSettings::from_bytes([0; 16]).is_err());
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
            newest([older, [0xFF; 16]]),
            Some((settings(RsnxJackMode::Reset, 8), 5, 0))
        );
    }

    #[test]
    fn newest_migrates_legacy_slot_and_prefers_v2() {
        let legacy = legacy_bytes(RsnxJackMode::Gesture);
        assert_eq!(
            newest([legacy, [0xFF; 16]]),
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
        assert_eq!(newest([[0xFF; 16], [0xFF; 16]]), None);
        assert_eq!(newest([[0; 16], [0xFF; 16]]), None);
    }
}
