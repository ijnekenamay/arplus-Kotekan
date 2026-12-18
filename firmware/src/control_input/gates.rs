// SPDX-License-Identifier: GPL-3.0-or-later
use crate::system::hal::gpio;

use super::debouncer::Debouncer;

const TRIGGERS: usize = 2;

#[derive(defmt::Format)]
pub struct Gates {
    triggers: [Trigger; TRIGGERS],
    pins: Pins,
}

#[derive(Debug, defmt::Format)]
pub struct Trigger {
    active: bool,
    debouncer: Debouncer<4>,
    /// Raw high seen since the last snapshot. Eurorack clock
    /// triggers can be 1-2 ms wide; the 4-sample majority
    /// debouncer at 1 kHz needs ~3 ms of high and silently
    /// swallows such pulses, so the raw edge is latched and
    /// OR-ed into the next snapshot (2026-12-18 hardware:
    /// clock input produced no sound at all). The clock
    /// engine's double-edge guard rejects bounce.
    latched: bool,
}

#[derive(defmt::Format)]
pub struct Pins {
    pub gate_1: Trigger1Pin,
    pub gate_2: Trigger2Pin,
}

pub type Trigger1Pin = gpio::gpiog::PG13<gpio::Input>;
pub type Trigger2Pin = gpio::gpiog::PG14<gpio::Input>;

impl Gates {
    pub fn new(pins: Pins) -> Self {
        Self {
            triggers: [Trigger::new(), Trigger::new()],
            pins,
        }
    }

    pub fn sample(&mut self) {
        self.triggers[0].set(self.pins.gate_1.is_low());
        self.triggers[1].set(self.pins.gate_2.is_low());
    }

    pub fn values(&mut self) -> [bool; TRIGGERS] {
        let values = [
            self.triggers[0].active || self.triggers[0].latched,
            self.triggers[1].active || self.triggers[1].latched,
        ];
        self.triggers[0].latched = false;
        self.triggers[1].latched = false;
        values
    }
}

impl Trigger {
    fn new() -> Self {
        Self {
            debouncer: Debouncer::new(),
            active: false,
            latched: false,
        }
    }

    fn set(&mut self, is_high: bool) {
        self.latched |= is_high;
        self.active = self.debouncer.update(is_high);
    }
}
