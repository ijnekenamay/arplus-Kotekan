// SPDX-License-Identifier: GPL-3.0-or-later
//! Persistent settings record ("Save") stored in QSPI flash.
//!
//! Format v2 (current), all integers little-endian:
//!
//! ```text
//! offset  size  field
//! 0       4     magic "KSAV"
//! 4       1     format version (2)
//! 5       1     reserved (0)
//! 6       4     sequence number (u32, grows with every save)
//! 10      80    20 selected values (u32 each, order in `selected_values`)
//! 90      280   scale offsets (i8, [group][scale][step] = [5][8][7])
//! 370     8     tone CV calibration (offset f32, scaling f32)
//! 378     8     quantized output calibration (offset f32, scaling f32)
//! 386     2     CRC-16/USB over bytes [0..386)
//! ```
//!
//! The CRC covers the header (magic, version, sequence) as well as the
//! payload. Decoding validates every field's range, so corrupt data is
//! rejected instead of producing an invalid `Save`.
//!
//! Format v1 (legacy, read-only): the raw `repr(Rust)` memory image of
//! `Save` as written by the old transmute-based serializer on
//! thumbv7em (376 bytes), followed by sequence u32 at 376, token u16
//! (= 1) at 380, and CRC-16/USB over the first 376 bytes at 382; 384
//! bytes total. Field offsets inside the image were measured from the
//! actual type layout (see `OLD_*` constants) and are pinned here as
//! the on-flash definition. A v1 record is accepted only if token and
//! CRC match and every field passes the same range validation as v2,
//! which also guards against layout drift in the firmware that wrote
//! it. New saves are always written as v2, so existing settings
//! migrate on the first save after an update.

use crc::{Crc, CRC_16_USB};

use crate::inputs::PersistentConfig as InputsPersistentConfig;
use crate::parameters::PersistentConfig as ParametersPersistentConfig;
use crate::quantized_output::PersistentConfig as QuantizedOutputConfig;

/// Subset of control structures needed for recovery after restart.
#[derive(Debug, Default, Clone, Copy, PartialEq, defmt::Format)]
pub struct Save {
    pub parameters: ParametersPersistentConfig,
    pub inputs: InputsPersistentConfig,
    pub quantized_output: QuantizedOutputConfig,
}

const MAGIC: [u8; 4] = *b"KSAV";
const FORMAT_VERSION: u8 = 2;
const CRC: Crc<u16> = Crc::<u16>::new(&CRC_16_USB);

const SELECTED_COUNT: usize = 20;
const OFFSETS_COUNT: usize = 5 * 8 * 7;
const PAYLOAD_SIZE: usize = SELECTED_COUNT * 4 + OFFSETS_COUNT + 16;
const HEADER_SIZE: usize = 10;

/// Largest legitimate selected value. The widest parameter is the scale
/// note (6 octaves * 24 steps = 144); everything else is far smaller.
const MAX_SELECTED_VALUE: u32 = 255;
/// Scale offsets are quarter-tone steps in -4..=4.
const MAX_OFFSET: i8 = 4;

pub struct InvalidData;

/// A `Save` plus its sequence number, as stored in flash.
#[derive(Clone, Copy)]
pub struct WrappedSave {
    save: Save,
    version: u32,
}

impl WrappedSave {
    /// Size of a v2 record as written by [`WrappedSave::to_bytes`].
    pub const SIZE: usize = HEADER_SIZE + PAYLOAD_SIZE + 2;
    /// Bytes to read from flash to cover both v1 and v2 records.
    pub const READ_SIZE: usize = Self::SIZE;

    pub fn new(save: Save, version: u32) -> Self {
        Self { save, version }
    }

    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = FORMAT_VERSION;
        bytes[6..10].copy_from_slice(&self.version.to_le_bytes());

        let payload = &mut bytes[HEADER_SIZE..HEADER_SIZE + PAYLOAD_SIZE];
        for (i, value) in selected_values(&self.save).iter().enumerate() {
            payload[i * 4..i * 4 + 4].copy_from_slice(&(*value as u32).to_le_bytes());
        }
        let offsets_at = SELECTED_COUNT * 4;
        for (i, offset) in flatten_offsets(&self.save).iter().enumerate() {
            payload[offsets_at + i] = *offset as u8;
        }
        let calib_at = offsets_at + OFFSETS_COUNT;
        for (i, calibration) in calibrations(&self.save).iter().enumerate() {
            let at = calib_at + i * 8;
            payload[at..at + 4].copy_from_slice(&calibration.0.to_le_bytes());
            payload[at + 4..at + 8].copy_from_slice(&calibration.1.to_le_bytes());
        }

        let crc = CRC.checksum(&bytes[..Self::SIZE - 2]);
        bytes[Self::SIZE - 2..].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    /// Decode a record read from flash, accepting both the current v2
    /// format and legacy v1 records (migration).
    ///
    /// # Errors
    ///
    /// `InvalidData` when the bytes are not a valid record of either
    /// format: bad magic/token, unsupported version, CRC mismatch,
    /// truncated input, or a field outside its valid range.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, InvalidData> {
        if bytes.len() >= 4 && bytes[..4] == MAGIC {
            Self::from_bytes_v2(bytes)
        } else {
            Self::from_bytes_v1(bytes)
        }
    }

    fn from_bytes_v2(bytes: &[u8]) -> Result<Self, InvalidData> {
        if bytes.len() < Self::SIZE || bytes[4] != FORMAT_VERSION {
            return Err(InvalidData);
        }
        let stored_crc = u16::from_le_bytes([bytes[Self::SIZE - 2], bytes[Self::SIZE - 1]]);
        if CRC.checksum(&bytes[..Self::SIZE - 2]) != stored_crc {
            return Err(InvalidData);
        }
        let version = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
        let payload = &bytes[HEADER_SIZE..HEADER_SIZE + PAYLOAD_SIZE];

        let mut selected = [0u32; SELECTED_COUNT];
        for (i, value) in selected.iter_mut().enumerate() {
            *value = u32::from_le_bytes([
                payload[i * 4],
                payload[i * 4 + 1],
                payload[i * 4 + 2],
                payload[i * 4 + 3],
            ]);
        }
        let offsets_at = SELECTED_COUNT * 4;
        let mut offsets = [0i8; OFFSETS_COUNT];
        for (i, offset) in offsets.iter_mut().enumerate() {
            *offset = payload[offsets_at + i] as i8;
        }
        let calib_at = offsets_at + OFFSETS_COUNT;
        let mut calib = [(0.0f32, 0.0f32); 2];
        for (i, pair) in calib.iter_mut().enumerate() {
            let at = calib_at + i * 8;
            pair.0 = f32::from_le_bytes([
                payload[at],
                payload[at + 1],
                payload[at + 2],
                payload[at + 3],
            ]);
            pair.1 = f32::from_le_bytes([
                payload[at + 4],
                payload[at + 5],
                payload[at + 6],
                payload[at + 7],
            ]);
        }
        Ok(Self {
            save: build_save(selected, offsets, calib)?,
            version,
        })
    }

    fn from_bytes_v1(bytes: &[u8]) -> Result<Self, InvalidData> {
        // Legacy layout (thumbv7em repr(Rust) image + trailer). See the
        // module documentation. Offsets are byte positions of each
        // selected value (u32 LE) inside the 376-byte image, in the
        // same order as `selected_values`.
        const OLD_SELECTED_OFFSETS: [usize; SELECTED_COUNT] = [
            0,   // chord.group
            4,   // chord.chord
            296, // scale.note
            300, // scale.octave
            304, // scale.pot_tonic
            308, // scale.cv_tonic
            312, // scale.button_group
            316, // scale.cv_group
            320, // scale.button_scale
            324, // scale.cv_scale
            328, // scale.selected_scale_per_group[0]
            332, // [1]
            336, // [2]
            340, // [3]
            344, // [4]
            8,   // arp_mode.toggle
            12,  // arp_mode.discrete
            348, // stereo_mode.toggle
            352, // cv_mapping.toggle
            356, // strings.length
        ];
        const OLD_OFFSETS_AT: usize = 16;
        const OLD_IMAGE_SIZE: usize = 376;
        const OLD_TOKEN: u16 = 1;

        if bytes.len() < OLD_IMAGE_SIZE + 8 {
            return Err(InvalidData);
        }
        let token = u16::from_le_bytes([bytes[380], bytes[381]]);
        if token != OLD_TOKEN {
            return Err(InvalidData);
        }
        let stored_crc = u16::from_le_bytes([bytes[382], bytes[383]]);
        if CRC.checksum(&bytes[..OLD_IMAGE_SIZE]) != stored_crc {
            return Err(InvalidData);
        }
        let version = u32::from_le_bytes([bytes[376], bytes[377], bytes[378], bytes[379]]);

        let read_u32 = |at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let read_f32 = |at: usize| f32::from_bits(read_u32(at));

        let mut selected = [0u32; SELECTED_COUNT];
        for (value, at) in selected.iter_mut().zip(OLD_SELECTED_OFFSETS) {
            *value = read_u32(at);
        }
        let mut offsets = [0i8; OFFSETS_COUNT];
        for (i, offset) in offsets.iter_mut().enumerate() {
            *offset = bytes[OLD_OFFSETS_AT + i] as i8;
        }
        let calib = [
            (read_f32(360), read_f32(364)),
            (read_f32(368), read_f32(372)),
        ];
        Ok(Self {
            save: build_save(selected, offsets, calib)?,
            version,
        })
    }

    pub fn save(&self) -> Save {
        self.save
    }

    pub fn version(&self) -> u32 {
        self.version
    }
}

/// The 20 selected values in payload order. This order is part of the
/// on-flash format; append new fields at the end under a new format
/// version instead of reordering.
fn selected_values(save: &Save) -> [usize; SELECTED_COUNT] {
    let p = &save.parameters;
    let s = &p.scale;
    [
        p.chord.group.selected_value,
        p.chord.chord.selected_value,
        s.note.selected_value,
        s.octave.selected_value,
        s.pot_tonic.selected_value,
        s.cv_tonic.selected_value,
        s.button_group.selected_value,
        s.cv_group.selected_value,
        s.button_scale.selected_value,
        s.cv_scale.selected_value,
        s.selected_scale_per_group[0],
        s.selected_scale_per_group[1],
        s.selected_scale_per_group[2],
        s.selected_scale_per_group[3],
        s.selected_scale_per_group[4],
        p.arp_mode.toggle.selected_value,
        p.arp_mode.discrete.selected_value,
        p.stereo_mode.toggle.selected_value,
        p.cv_mapping.toggle.selected_value,
        p.strings.length.selected_value,
    ]
}

fn flatten_offsets(save: &Save) -> [i8; OFFSETS_COUNT] {
    let mut flat = [0i8; OFFSETS_COUNT];
    let offsets = &save.parameters.scale_offsets.offsets;
    for group in 0..5 {
        for scale in 0..8 {
            for step in 0..7 {
                flat[(group * 8 + scale) * 7 + step] = offsets[group][scale][step];
            }
        }
    }
    flat
}

fn calibrations(save: &Save) -> [(f32, f32); 2] {
    let tone = save.inputs.tone_cv_calibration.calibration;
    let quantized = save.quantized_output.calibration;
    [
        (tone.offset, tone.scaling),
        (quantized.offset, quantized.scaling),
    ]
}

/// Validate raw field values and assemble a `Save`. Any out-of-range
/// field rejects the whole record; the caller falls back to defaults.
fn build_save(
    selected: [u32; SELECTED_COUNT],
    offsets: [i8; OFFSETS_COUNT],
    calib: [(f32, f32); 2],
) -> Result<Save, InvalidData> {
    if selected.iter().any(|value| *value > MAX_SELECTED_VALUE) {
        return Err(InvalidData);
    }
    // Range-contains, not abs(): i8::abs(-128) wraps to -128 in
    // release builds and would pass an abs() > MAX check.
    if offsets
        .iter()
        .any(|offset| !(-MAX_OFFSET..=MAX_OFFSET).contains(offset))
    {
        return Err(InvalidData);
    }
    for (offset, scaling) in calib {
        // Calibration::try_new produces offset in -0.5..=0.5 and
        // scaling in ~0.53..=2.0; defaults are 0.0/1.0. Accept a
        // generous margin around both, reject NaN/infinity/garbage.
        if !offset.is_finite() || offset.abs() > 1.0 {
            return Err(InvalidData);
        }
        if !scaling.is_finite() || !(0.25..=4.0).contains(&scaling) {
            return Err(InvalidData);
        }
    }

    let mut save = Save::default();
    let p = &mut save.parameters;
    p.chord.group.selected_value = selected[0] as usize;
    p.chord.chord.selected_value = selected[1] as usize;
    p.scale.note.selected_value = selected[2] as usize;
    p.scale.octave.selected_value = selected[3] as usize;
    p.scale.pot_tonic.selected_value = selected[4] as usize;
    p.scale.cv_tonic.selected_value = selected[5] as usize;
    p.scale.button_group.selected_value = selected[6] as usize;
    p.scale.cv_group.selected_value = selected[7] as usize;
    p.scale.button_scale.selected_value = selected[8] as usize;
    p.scale.cv_scale.selected_value = selected[9] as usize;
    for i in 0..5 {
        p.scale.selected_scale_per_group[i] = selected[10 + i] as usize;
    }
    p.arp_mode.toggle.selected_value = selected[15] as usize;
    p.arp_mode.discrete.selected_value = selected[16] as usize;
    p.stereo_mode.toggle.selected_value = selected[17] as usize;
    p.cv_mapping.toggle.selected_value = selected[18] as usize;
    p.strings.length.selected_value = selected[19] as usize;
    for group in 0..5 {
        for scale in 0..8 {
            for step in 0..7 {
                p.scale_offsets.offsets[group][scale][step] =
                    offsets[(group * 8 + scale) * 7 + step];
            }
        }
    }
    save.inputs.tone_cv_calibration.calibration.offset = calib[0].0;
    save.inputs.tone_cv_calibration.calibration.scaling = calib[0].1;
    save.quantized_output.calibration.offset = calib[1].0;
    save.quantized_output.calibration.scaling = calib[1].1;
    Ok(save)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_save() -> Save {
        let mut save = Save::default();
        let p = &mut save.parameters;
        p.chord.group.selected_value = 3;
        p.chord.chord.selected_value = 5;
        p.scale.note.selected_value = 144;
        p.scale.octave.selected_value = 1;
        p.scale.pot_tonic.selected_value = 11;
        p.scale.cv_tonic.selected_value = 25;
        p.scale.button_group.selected_value = 4;
        p.scale.cv_group.selected_value = 2;
        p.scale.button_scale.selected_value = 7;
        p.scale.cv_scale.selected_value = 1;
        p.scale.selected_scale_per_group = [0, 1, 2, 3, 4];
        p.arp_mode.toggle.selected_value = 2;
        p.arp_mode.discrete.selected_value = 3;
        p.stereo_mode.toggle.selected_value = 1;
        p.cv_mapping.toggle.selected_value = 6;
        p.strings.length.selected_value = 5;
        p.scale_offsets.offsets[0][0][0] = -4;
        p.scale_offsets.offsets[4][7][6] = 4;
        p.scale_offsets.offsets[2][3][4] = -1;
        save.inputs.tone_cv_calibration.calibration.offset = -0.25;
        save.inputs.tone_cv_calibration.calibration.scaling = 1.5;
        save.quantized_output.calibration.offset = 0.125;
        save.quantized_output.calibration.scaling = 0.75;
        save
    }

    /// Build a legacy v1 record byte-for-byte as the old serializer
    /// wrote it on thumbv7em, from the same field values.
    fn legacy_bytes(save: &Save, version: u32) -> [u8; 384] {
        let mut bytes = [0u8; 384];
        let selected = selected_values(save);
        // Same order as selected_values, at the measured legacy offsets.
        let offsets = [
            0, 4, 296, 300, 304, 308, 312, 316, 320, 324, 328, 332, 336, 340, 344, 8, 12, 348, 352,
            356,
        ];
        for (value, at) in selected.iter().zip(offsets) {
            bytes[at..at + 4].copy_from_slice(&(*value as u32).to_le_bytes());
        }
        for (i, offset) in flatten_offsets(save).iter().enumerate() {
            bytes[16 + i] = *offset as u8;
        }
        for (i, calibration) in calibrations(save).iter().enumerate() {
            let at = 360 + i * 8;
            bytes[at..at + 4].copy_from_slice(&calibration.0.to_le_bytes());
            bytes[at + 4..at + 8].copy_from_slice(&calibration.1.to_le_bytes());
        }
        bytes[376..380].copy_from_slice(&version.to_le_bytes());
        bytes[380..382].copy_from_slice(&1u16.to_le_bytes());
        let crc = CRC.checksum(&bytes[..376]);
        bytes[382..384].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    #[test]
    fn round_trip_preserves_all_fields_and_version() {
        let save = sample_save();
        let bytes = WrappedSave::new(save, 42).to_bytes();
        let decoded = WrappedSave::from_bytes(&bytes).ok().unwrap();
        assert_eq!(decoded.save(), save);
        assert_eq!(decoded.version(), 42);
    }

    #[test]
    fn round_trip_default_save() {
        let bytes = WrappedSave::new(Save::default(), 0).to_bytes();
        let decoded = WrappedSave::from_bytes(&bytes).ok().unwrap();
        assert_eq!(decoded.save(), Save::default());
        assert_eq!(decoded.version(), 0);
    }

    #[test]
    fn rejects_bit_flip_in_payload() {
        let mut bytes = WrappedSave::new(sample_save(), 1).to_bytes();
        bytes[100] ^= 0x01;
        assert!(WrappedSave::from_bytes(&bytes).is_err());
    }

    #[test]
    fn rejects_bit_flip_in_header() {
        // Magic, version, reserved, and sequence are all CRC-covered
        // (or explicitly checked), unlike the legacy format.
        for at in [0, 4, 5, 6, 9] {
            let mut bytes = WrappedSave::new(sample_save(), 7).to_bytes();
            bytes[at] ^= 0x01;
            assert!(
                WrappedSave::from_bytes(&bytes).is_err(),
                "header byte {at} flip must be rejected"
            );
        }
    }

    #[test]
    fn rejects_erased_and_truncated_and_zeroed() {
        assert!(WrappedSave::from_bytes(&[0xFF; WrappedSave::READ_SIZE]).is_err());
        assert!(WrappedSave::from_bytes(&[0; WrappedSave::READ_SIZE]).is_err());
        let bytes = WrappedSave::new(sample_save(), 1).to_bytes();
        assert!(WrappedSave::from_bytes(&bytes[..100]).is_err());
        assert!(WrappedSave::from_bytes(&[]).is_err());
    }

    #[test]
    fn rejects_out_of_range_fields_even_with_valid_crc() {
        // Selected value beyond the legitimate maximum.
        let mut save = sample_save();
        save.parameters.scale.note.selected_value = 10_000;
        let bytes = WrappedSave::new(save, 1).to_bytes();
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // Scale offset beyond -4..=4.
        let mut save = sample_save();
        save.parameters.scale_offsets.offsets[1][2][3] = 9;
        let bytes = WrappedSave::new(save, 1).to_bytes();
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // Offset byte 0x80 (-128): i8::abs wraps in release builds,
        // so an abs-based check would accept it (batch 6.5 audit).
        let mut save = sample_save();
        save.parameters.scale_offsets.offsets[0][0][0] = i8::MIN;
        let bytes = WrappedSave::new(save, 1).to_bytes();
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // NaN calibration.
        let mut save = sample_save();
        save.inputs.tone_cv_calibration.calibration.scaling = f32::NAN;
        let bytes = WrappedSave::new(save, 1).to_bytes();
        assert!(WrappedSave::from_bytes(&bytes).is_err());
    }

    #[test]
    fn migrates_legacy_v1_record() {
        let save = sample_save();
        let bytes = legacy_bytes(&save, 1234);
        let decoded = WrappedSave::from_bytes(&bytes).ok().unwrap();
        assert_eq!(decoded.save(), save);
        assert_eq!(decoded.version(), 1234);
    }

    #[test]
    fn migrates_legacy_default_record() {
        let bytes = legacy_bytes(&Save::default(), 0);
        let decoded = WrappedSave::from_bytes(&bytes).ok().unwrap();
        assert_eq!(decoded.save(), Save::default());
    }

    #[test]
    fn rejects_corrupt_legacy_record() {
        let save = sample_save();

        // Bit flip in the image breaks the legacy CRC.
        let mut bytes = legacy_bytes(&save, 5);
        bytes[200] ^= 0x01;
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // Wrong token.
        let mut bytes = legacy_bytes(&save, 5);
        bytes[380] = 2;
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // Valid CRC but impossible field values (layout drift guard):
        // an offset byte outside -4..=4 with CRC recomputed.
        let mut bytes = legacy_bytes(&save, 5);
        bytes[16] = 0x7F;
        let crc = CRC.checksum(&bytes[..376]);
        bytes[382..384].copy_from_slice(&crc.to_le_bytes());
        assert!(WrappedSave::from_bytes(&bytes).is_err());

        // Offset byte 0x80 specifically: the i8::abs(-128) wrap case.
        let mut bytes = legacy_bytes(&save, 5);
        bytes[16] = 0x80;
        let crc = CRC.checksum(&bytes[..376]);
        bytes[382..384].copy_from_slice(&crc.to_le_bytes());
        assert!(WrappedSave::from_bytes(&bytes).is_err());
    }

    #[test]
    fn store_fits_in_two_pages() {
        // XXX: If this is changed, `firmware/src/flash_memory.rs:SAVE_SIZE_IN_SECTORS`
        // should be adjusted accordingly.
        let page_size = 256;
        assert!(WrappedSave::SIZE <= page_size * 2);
        assert!(WrappedSave::READ_SIZE <= page_size * 2);
    }
}
