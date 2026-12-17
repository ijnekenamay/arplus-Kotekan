// SPDX-License-Identifier: GPL-3.0-or-later

#![no_main]
#![no_std]

use arplus_dsp::kit::{KitEngine, MacroValues, METAL_KIT, VOICE_COUNT};
use arplus_dsp::{MemoryManager, Random};
use cortex_m_rt::entry;
use daisy::hal::prelude::*;
use daisy::pac::DWT;

use defmt_rtt as _;
use panic_probe as _;

const SAMPLE_RATE: f32 = 96_000.0;
const REPORT_CALLBACKS: u32 = 1_000;
const RETRIGGER_EVERY: u32 = 128;
const GATE_SECONDS: f32 = 10.0;

#[link_section = ".sram"]
static mut MEMORY: [core::mem::MaybeUninit<u32>; 96 * 1024] =
    unsafe { core::mem::MaybeUninit::uninit().assume_init() };

struct FixedRandom;

impl Random for FixedRandom {
    fn normal(&mut self) -> f32 {
        0.0
    }
}

#[entry]
fn main() -> ! {
    let mut core = match cortex_m::Peripherals::take() {
        Some(peripherals) => peripherals,
        None => halt("Core peripherals unavailable"),
    };
    let device = match daisy::pac::Peripherals::take() {
        Some(peripherals) => peripherals,
        None => halt("Device peripherals unavailable"),
    };

    core.SCB.enable_icache();
    core.SCB.enable_dcache(&mut core.CPUID);
    let board = match daisy::Board::take() {
        Some(board) => board,
        None => halt("Board unavailable"),
    };
    let clocks = daisy::board_freeze_clocks!(board, device);
    let _system_clock = clocks.clocks.sys_ck();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    let mut memory = MemoryManager::from(unsafe { &mut MEMORY[..] });
    let mut engine = match KitEngine::<6>::new(SAMPLE_RATE, &mut memory, &METAL_KIT) {
        Ok(engine) => engine,
        Err(_) => halt("Kit engine initialization failed"),
    };
    if engine
        .set_macros(MacroValues {
            tune: 1.0,
            material: 1.0,
            strike: 1.0,
            sympathy_body: 1.0,
            decay: 1.0,
            ombak: 0.5,
        })
        .is_err()
    {
        halt("Kit macro initialization failed");
    }
    if engine.set_width(1.0).is_err() {
        halt("Kit width initialization failed");
    }

    let mut random = FixedRandom;
    if !profile_case(&mut engine, &mut random, 1) {
        halt("Single-voice profiling failed");
    }
    loop {
        if !profile_case(&mut engine, &mut random, VOICE_COUNT as u8) {
            halt("Six-voice profiling failed");
        }
    }
}

fn profile_case(
    engine: &mut KitEngine<'static, 6>,
    random: &mut FixedRandom,
    active_voices: u8,
) -> bool {
    let mut last_trigger_cycles = 0;
    if !trigger_voices(engine, random, active_voices, &mut last_trigger_cycles) {
        return false;
    }

    let mut block = [(0.0, 0.0); 64];
    let mut sum_cycles = 0_u64;
    let mut max_cycles = 0_u32;
    let mut last_cycles = 0_u32;

    for callback in 0..REPORT_CALLBACKS {
        let start = DWT::cycle_count();
        for sample in &mut block {
            *sample = engine.next_sample();
        }
        core::hint::black_box(&block);
        last_cycles = DWT::cycle_count().wrapping_sub(start);
        sum_cycles += u64::from(last_cycles);
        max_cycles = max_cycles.max(last_cycles);

        if (callback + 1) % RETRIGGER_EVERY == 0
            && !trigger_voices(engine, random, active_voices, &mut last_trigger_cycles)
        {
            return false;
        }
    }

    let average_cycles = (sum_cycles / u64::from(REPORT_CALLBACKS)) as u32;
    defmt::info!(
        "kit profile voices={} avg64={} max64={} last64={} avg_sample={} trigger={}",
        active_voices,
        average_cycles,
        max_cycles,
        last_cycles,
        average_cycles / 64,
        last_trigger_cycles
    );
    true
}

fn trigger_voices(
    engine: &mut KitEngine<'static, 6>,
    random: &mut FixedRandom,
    active_voices: u8,
    last_trigger_cycles: &mut u32,
) -> bool {
    let start = DWT::cycle_count();
    for voice in 0..active_voices {
        if engine
            .trigger_voice(usize::from(voice), GATE_SECONDS, random)
            .is_err()
        {
            defmt::error!("Kit voice trigger failed");
            return false;
        }
    }
    *last_trigger_cycles = DWT::cycle_count().wrapping_sub(start);
    true
}

fn halt(message: &'static str) -> ! {
    defmt::error!("{}", message);
    loop {
        cortex_m::asm::wfi();
    }
}
