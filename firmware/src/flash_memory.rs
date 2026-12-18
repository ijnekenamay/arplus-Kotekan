// SPDX-License-Identifier: GPL-3.0-or-later
pub use daisy::flash::Flash;

use arplus_control::{newest_groovebox_settings, GrooveboxSettings, Save, WrappedSave};

const NUM_SECTORS: usize = 2048;
const SAVE_SIZE_IN_SECTORS: usize = 2;
/// Groovebox settings A/B slots. Slot 0 is where the legacy v1 record
/// lives, so existing settings migrate in place. Both sectors are odd:
/// the legacy `Save` rotation only ever writes even sectors, so the
/// slots can never be overwritten by it. `Flash::write` erases the
/// whole 4 KiB sector before writing, which is why the slots must be
/// in different sectors: a power loss mid-write destroys only the slot
/// being written, and the previous settings survive in the other one.
const GROOVEBOX_SETTINGS_SECTORS: [usize; 2] = [NUM_SECTORS - 1, NUM_SECTORS - 3];

const _: () = assert!(GROOVEBOX_SETTINGS_SECTORS[0] % SAVE_SIZE_IN_SECTORS != 0);
const _: () = assert!(GROOVEBOX_SETTINGS_SECTORS[1] % SAVE_SIZE_IN_SECTORS != 0);
const _: () = assert!(GrooveboxSettings::SIZE <= (1 << 12));
const _: () = assert!(WrappedSave::READ_SIZE <= (1 << 12));

pub struct FlashMemoryInterface {
    flash: Flash,
    version: u32,
    /// Slot holding the newest valid groovebox settings record, and
    /// its sequence number. The next save writes the other slot with
    /// the sequence incremented.
    settings_slot: usize,
    settings_sequence: u32,
}

impl FlashMemoryInterface {
    pub fn new(flash: Flash) -> Self {
        Self {
            flash,
            version: 0,
            // No valid record known yet: first save goes to slot 0
            // with sequence 1.
            settings_slot: 1,
            settings_sequence: 0,
        }
    }

    pub fn save(&mut self, save: Save) {
        defmt::info!("Saving version={:?}", self.version);
        defmt::debug!("Saving save={:?}", save);
        let data = WrappedSave::new(save, self.version).to_bytes();
        self.flash.write(
            sector_address((self.version as usize * SAVE_SIZE_IN_SECTORS) % NUM_SECTORS),
            &data,
        );
        self.version = self.version.wrapping_add(1);
    }

    pub fn load(&mut self) -> Save {
        let mut latest_store: Option<WrappedSave> = None;

        for i in 0..NUM_SECTORS {
            if i % SAVE_SIZE_IN_SECTORS != 0 {
                continue;
            }

            let mut store_buffer = [0; WrappedSave::READ_SIZE];

            self.flash.read(sector_address(i), &mut store_buffer);

            if let Ok(store) = WrappedSave::from_bytes(&store_buffer) {
                if let Some(latest) = latest_store {
                    if store.version() > latest.version() {
                        latest_store = Some(store);
                    }
                } else {
                    latest_store = Some(store);
                }
            }
        }
        if let Some(latest) = latest_store {
            let save = latest.save();
            defmt::info!("Loaded save version={:?}: {:?}", latest.version(), save);
            self.version = latest.version().wrapping_add(1);
            save
        } else {
            defmt::info!("No valid save was found");
            Save::default()
        }
    }

    pub fn load_groovebox_settings(&mut self) -> GrooveboxSettings {
        let mut slots = [[0; GrooveboxSettings::SIZE]; 2];
        for (slot, sector) in slots.iter_mut().zip(GROOVEBOX_SETTINGS_SECTORS) {
            self.flash.read(sector_address(sector), slot);
        }
        match newest_groovebox_settings(slots) {
            Some((settings, sequence, slot)) => {
                defmt::info!(
                    "Loaded groovebox settings slot={:?} sequence={:?}",
                    slot,
                    sequence
                );
                self.settings_slot = slot;
                self.settings_sequence = sequence;
                settings
            }
            None => {
                defmt::warn!("No valid groovebox settings record; using defaults");
                GrooveboxSettings::default()
            }
        }
    }

    pub fn save_groovebox_settings(&mut self, settings: GrooveboxSettings) {
        let slot = 1 - self.settings_slot;
        let sequence = self.settings_sequence.wrapping_add(1);
        defmt::info!(
            "Saving groovebox settings slot={:?} sequence={:?}",
            slot,
            sequence
        );
        self.flash.write(
            sector_address(GROOVEBOX_SETTINGS_SECTORS[slot]),
            &settings.to_bytes(sequence),
        );
        self.settings_slot = slot;
        self.settings_sequence = sequence;
    }
}

fn sector_address(sector_index: usize) -> u32 {
    (sector_index << 12) as u32
}
