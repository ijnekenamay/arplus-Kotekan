// SPDX-License-Identifier: GPL-3.0-or-later
use crc::{Crc, CRC_16_USB};

const MAGIC: [u8; 4] = *b"GBST";
const VERSION: u8 = 1;
const CRC: Crc<u16> = Crc::<u16>::new(&CRC_16_USB);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum RsnxJackMode {
    #[default]
    Reset = 0,
    Gesture = 1,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GrooveboxSettings {
    pub rsnx_jack_mode: RsnxJackMode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidGrooveboxSettings {
    Magic,
    Version,
    Mode,
    Crc,
}

impl GrooveboxSettings {
    pub const SIZE: usize = 8;

    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = VERSION;
        bytes[5] = self.rsnx_jack_mode as u8;
        let crc = CRC.checksum(&bytes[..6]);
        bytes[6..].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: [u8; Self::SIZE]) -> Result<Self, InvalidGrooveboxSettings> {
        if bytes[..4] != MAGIC {
            return Err(InvalidGrooveboxSettings::Magic);
        }
        if bytes[4] != VERSION {
            return Err(InvalidGrooveboxSettings::Version);
        }
        let rsnx_jack_mode = match bytes[5] {
            0 => RsnxJackMode::Reset,
            1 => RsnxJackMode::Gesture,
            _ => return Err(InvalidGrooveboxSettings::Mode),
        };
        let stored_crc = u16::from_le_bytes([bytes[6], bytes[7]]);
        if CRC.checksum(&bytes[..6]) != stored_crc {
            return Err(InvalidGrooveboxSettings::Crc);
        }
        Ok(Self { rsnx_jack_mode })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_both_jack_modes() {
        for rsnx_jack_mode in [RsnxJackMode::Reset, RsnxJackMode::Gesture] {
            let settings = GrooveboxSettings { rsnx_jack_mode };
            assert_eq!(
                GrooveboxSettings::from_bytes(settings.to_bytes()),
                Ok(settings)
            );
        }
    }

    #[test]
    fn settings_reject_corrupt_or_unknown_records() {
        let mut bytes = GrooveboxSettings {
            rsnx_jack_mode: RsnxJackMode::Gesture,
        }
        .to_bytes();
        bytes[7] ^= 0x80;
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Crc)
        );

        bytes[7] ^= 0x80;
        bytes[5] = 2;
        assert_eq!(
            GrooveboxSettings::from_bytes(bytes),
            Err(InvalidGrooveboxSettings::Mode)
        );
    }
}
