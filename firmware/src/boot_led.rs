// SPDX-License-Identifier: GPL-3.0-or-later
//! Raw-GPIO USER LED (PC7 on the Daisy Patch SM) for boot and fault
//! visibility. The 2026-12-18 groovebox image died before any LED pin
//! was configured, so "no LED at all" was indistinguishable from a
//! dead board. These helpers touch only RCC/GPIOC registers, need no
//! HAL state, and run before RTIC init (`#[pre_init]`), in the panic
//! handler, and in the HardFault handler. Normal firmware later
//! reconfigures PC7 through the HAL (`LedUser`) for the version
//! blink, which takes over from the boot state.

/// RCC base (STM32H750); AHB4ENR at +0xE0, GPIOCEN is bit 2.
const RCC_AHB4ENR: *mut u32 = 0x5802_44E0 as *mut u32;
/// GPIOC base; MODER at +0x00, BSRR at +0x18.
const GPIOC_MODER: *mut u32 = 0x5802_0800 as *mut u32;
const GPIOC_BSRR: *mut u32 = 0x5802_0818 as *mut u32;
const LED_PIN: u32 = 7;

/// Configure PC7 as a push-pull output and switch the USER LED on.
/// Safe to call repeatedly and before clocks/peripherals are set up;
/// the register writes are idempotent.
pub fn user_led_on() {
    unsafe {
        // Enable the GPIOC clock, then read back so the write has
        // landed before touching GPIOC (RCC write latency).
        RCC_AHB4ENR.write_volatile(RCC_AHB4ENR.read_volatile() | (1 << 2));
        let _ = RCC_AHB4ENR.read_volatile();
        // MODER7 = 01 (general-purpose output); OTYPER/OSPEEDR/PUPDR
        // reset defaults are push-pull / low speed / no pull.
        let moder = GPIOC_MODER.read_volatile();
        GPIOC_MODER.write_volatile((moder & !(0b11 << (LED_PIN * 2))) | (0b01 << (LED_PIN * 2)));
        GPIOC_BSRR.write_volatile(1 << LED_PIN);
    }
}

pub fn user_led_off() {
    unsafe {
        GPIOC_BSRR.write_volatile(1 << (LED_PIN + 16));
    }
}

/// Rough busy-wait. The core runs at 64 MHz (HSI) before clock setup
/// and up to 480 MHz after, so delays are order-of-magnitude only;
/// that is fine for fault patterns.
fn delay(cycles: u32) {
    cortex_m::asm::delay(cycles);
}

/// Fault pattern, never returns: `blinks` short flashes, a pause,
/// repeat. Panic uses 2, HardFault uses 3, so the two are
/// distinguishable on the bench without a probe.
pub fn fault_blink(blinks: u32) -> ! {
    cortex_m::interrupt::disable();
    loop {
        for _ in 0..blinks {
            user_led_on();
            delay(8_000_000);
            user_led_off();
            delay(8_000_000);
        }
        delay(48_000_000);
    }
}
