// SPDX-License-Identifier: GPL-3.0-or-later
#![no_main]
#![no_std]

use defmt_rtt as _;
use stm32h7xx_hal as _;

pub mod audio;
pub mod audio_probe;
pub mod boot_led;
pub mod control_input;
pub mod control_output;
pub mod flash_memory;
#[cfg(feature = "profiling")]
pub mod profiling;
pub mod queue_utils;
pub mod random_generator;
pub mod startup_sequence;
pub mod system;
pub mod version_indicator;

// Fault visibility without a probe: the previous handlers were a
// bare `udf` (panic-probe / defmt) and cortex-m-rt's default
// HardFault `b .`, both silent on hardware. Blink the USER LED
// instead: 2 flashes = panic, 3 flashes = HardFault. The trade-off
// is losing panic-probe's printed panic message over RTT; defmt
// logging up to the fault still works.
#[panic_handler]
fn panic_handler(_info: &core::panic::PanicInfo) -> ! {
    boot_led::fault_blink(2)
}

#[defmt::panic_handler]
fn defmt_panic() -> ! {
    boot_led::fault_blink(2)
}

#[cortex_m_rt::exception]
unsafe fn HardFault(_frame: &cortex_m_rt::ExceptionFrame) -> ! {
    boot_led::fault_blink(3)
}
