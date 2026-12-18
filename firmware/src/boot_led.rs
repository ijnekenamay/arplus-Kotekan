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

/// Stop the audio DMA streams and SAI1 via raw registers.
///
/// Safety: the DMA TX buffer lives in a NOLOAD section that is
/// never zeroed, so if firmware dies after audio start with
/// interrupts disabled, DMA keeps looping whatever garbage was in
/// RAM as full-scale noise (observed on hardware 2026-12-18:
/// continuous loud beep, dangerous to mixer/headphones). Killing
/// the streams and the SAI blocks silences the output regardless
/// of buffer contents. Addresses: DMA1 0x4002_0000 (S0CR +0x10,
/// S1CR +0x28, EN = bit 0), SAI1 0x4001_5800 (CHA CR1 +0x04,
/// CHB CR1 +0x24, SAIEN = bit 16) on STM32H750.
pub fn stop_audio() {
    const DMA1_S0CR: *mut u32 = 0x4002_0010 as *mut u32;
    const DMA1_S1CR: *mut u32 = 0x4002_0028 as *mut u32;
    const SAI1_CHA_CR1: *mut u32 = 0x4001_5804 as *mut u32;
    const SAI1_CHB_CR1: *mut u32 = 0x4001_5824 as *mut u32;
    unsafe {
        DMA1_S0CR.write_volatile(DMA1_S0CR.read_volatile() & !1);
        DMA1_S1CR.write_volatile(DMA1_S1CR.read_volatile() & !1);
        SAI1_CHA_CR1.write_volatile(SAI1_CHA_CR1.read_volatile() & !(1 << 16));
        SAI1_CHB_CR1.write_volatile(SAI1_CHB_CR1.read_volatile() & !(1 << 16));
    }
}

/// Fault pattern, never returns: `blinks` short flashes, a pause,
/// repeat. Panic uses 2, HardFault uses 3, so the two are
/// distinguishable on the bench without a probe. Audio is stopped
/// first so a fault can never leave DMA looping garbage at full
/// scale. Delays assume the 480 MHz run clock (~100 ms flashes);
/// the previous 8M-cycle flashes were ~17 ms and read as solid.
pub fn fault_blink(blinks: u32) -> ! {
    cortex_m::interrupt::disable();
    stop_audio();
    loop {
        for _ in 0..blinks {
            user_led_on();
            delay(48_000_000);
            user_led_off();
            delay(48_000_000);
        }
        delay(240_000_000);
    }
}
