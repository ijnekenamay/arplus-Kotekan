// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal hardware diagnostic: blink the USER LED (PC7) forever.
//!
//! No RTIC, no audio, no QSPI, no clock setup — the core runs on the
//! reset HSI clock. If this image (flashed to internal flash at
//! 0x08000000, same memory.x/flip-link layout as the real firmware)
//! does not blink, the problem is the board, power, or flashing
//! path, not the firmware. If it blinks but the groovebox image
//! shows nothing, the groovebox image is at fault. See README
//! "Diagnostic images".
#![no_main]
#![no_std]

use arplus_firmware as _;
use arplus_firmware::boot_led; // Panic/HardFault LED patterns.

#[cortex_m_rt::entry]
fn main() -> ! {
    // ~0.5 s on / ~0.5 s off at the 64 MHz reset HSI clock
    // (cortex_m::asm::delay counts core cycles, roughly).
    loop {
        boot_led::user_led_on();
        cortex_m::asm::delay(32_000_000);
        boot_led::user_led_off();
        cortex_m::asm::delay(32_000_000);
    }
}
