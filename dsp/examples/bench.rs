// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure DSP host benchmark; excludes WAV output and metrics analysis.

use std::hint::black_box;
use std::mem::MaybeUninit;
use std::time::Instant;

use arplus_dsp::kit::{KitEngine, MacroValues, METAL_KIT};
use arplus_dsp::percussion::{Parameters as PercussionParameters, Percussion};
use arplus_dsp::{Attributes, Dsp, MemoryManager, Random, StereoMode, TriggerAttributes};

const SAMPLE_RATE: f32 = 96_000.0;
const SAMPLE_COUNT: usize = 480_000;
const REPEATS: usize = 15;
const MEMORY_WORDS: usize = 96 * 1024;
const BLOCK_LENGTH: usize = 64;

struct FixedRandom;

impl Random for FixedRandom {
    fn normal(&mut self) -> f32 {
        black_box(0.25)
    }
}

fn memory_manager() -> MemoryManager {
    let memory = vec![MaybeUninit::<u32>::uninit(); MEMORY_WORDS].into_boxed_slice();
    MemoryManager::from(Box::leak(memory))
}

fn report_case(name: &str, mut run: impl FnMut() -> (f64, f32)) -> f64 {
    let mut elapsed_seconds = [0.0; REPEATS];
    let mut checksum = 0.0;
    for elapsed in &mut elapsed_seconds {
        let (seconds, sum) = run();
        *elapsed = seconds;
        checksum += sum;
    }

    elapsed_seconds.sort_by(|left, right| left.total_cmp(right));
    let median_seconds = elapsed_seconds[REPEATS / 2];
    let nanoseconds_per_sample = median_seconds * 1_000_000_000.0 / SAMPLE_COUNT as f64;
    let realtime_ratio = SAMPLE_COUNT as f64 / f64::from(SAMPLE_RATE) / median_seconds;
    println!(
        "dsp-bench case={name} samples={SAMPLE_COUNT} repeats={REPEATS} median_ns_per_sample={nanoseconds_per_sample:.2} realtime_x={realtime_ratio:.3} range_ns={:.2}..{:.2} checksum={:.6}",
        elapsed_seconds[0] * 1_000_000_000.0 / SAMPLE_COUNT as f64,
        elapsed_seconds[REPEATS - 1] * 1_000_000_000.0 / SAMPLE_COUNT as f64,
        black_box(checksum)
    );
    median_seconds
}

fn benchmark_percussion() -> f64 {
    report_case("percussion-1", || {
        let mut memory = memory_manager();
        let mut voice = Percussion::<6>::new(SAMPLE_RATE, &mut memory).unwrap();
        let mut random = FixedRandom;
        voice
            .trigger(
                PercussionParameters {
                    size: 0.5,
                    material: 0.5,
                    strike: 0.8,
                    decay: 1.0,
                    body: 1.0,
                    glide: 1.0,
                    ombak: 0.0,
                    ..PercussionParameters::default()
                },
                10.0,
                &mut random,
            )
            .unwrap();

        let start = Instant::now();
        let mut checksum = 0.0;
        for _ in 0..SAMPLE_COUNT {
            checksum += voice.next_sample();
        }
        (start.elapsed().as_secs_f64(), checksum)
    })
}

fn benchmark_kit(name: &'static str, voice_count: usize) -> f64 {
    report_case(name, || {
        let mut memory = memory_manager();
        let mut kit = KitEngine::<6>::new(SAMPLE_RATE, &mut memory, &METAL_KIT).unwrap();
        kit.set_macros(MacroValues {
            tune: 1.0,
            material: 1.0,
            strike: 1.0,
            sympathy_body: 1.0,
            decay: 1.0,
            ombak: 0.5,
            interaction: 0.0,
        })
        .unwrap();
        let mut random = FixedRandom;
        for index in 0..voice_count {
            kit.trigger_voice_with_velocity(index, u8::MAX, 10.0, &mut random)
                .unwrap();
        }

        let start = Instant::now();
        let mut checksum = 0.0;
        for _ in 0..SAMPLE_COUNT {
            let (left, right) = kit.next_sample();
            checksum += left + right;
        }
        (start.elapsed().as_secs_f64(), checksum)
    })
}

fn legacy_attributes(trigger: Option<TriggerAttributes>) -> Attributes {
    Attributes {
        resonance: 0.8,
        cutoff: 0.8,
        trigger,
        gain: 0.25,
        chord_size: 4,
        width: 0.5,
        stereo_mode: StereoMode::RootRest,
        strings: 6,
    }
}

fn benchmark_legacy_six_strings() -> f64 {
    report_case("legacy-dsp-6-strings", || {
        let mut memory = memory_manager();
        let mut dsp = Dsp::new(SAMPLE_RATE, &mut memory);
        let mut random = FixedRandom;
        let frequencies = [110.0, 138.59, 164.81, 220.0, 277.18, 329.63];
        for (index, frequency) in frequencies.into_iter().enumerate() {
            dsp.set_attributes(
                legacy_attributes(Some(TriggerAttributes {
                    frequency,
                    contour: 0.5,
                    pluck: 0.7,
                    is_root: index % 2 == 0,
                })),
                &mut random,
            );
        }
        dsp.set_attributes(legacy_attributes(None), &mut random);

        let mut buffer = [(0.0, 0.0); BLOCK_LENGTH];
        let start = Instant::now();
        let mut checksum = 0.0;
        for _ in 0..SAMPLE_COUNT / BLOCK_LENGTH {
            dsp.process(&mut buffer, false, &mut random);
            for &(left, right) in &buffer {
                checksum += left + right;
            }
        }
        (start.elapsed().as_secs_f64(), checksum)
    })
}

fn main() {
    println!(
        "dsp-bench sample_rate={} samples={} repeats={} (RNG stub; setup, WAV, and metrics excluded)",
        SAMPLE_RATE as u32, SAMPLE_COUNT, REPEATS
    );
    // Sustained groove: retrigger all voices every 0.25 s so the
    // inaudible-voice sleep cannot flatter the numbers; this is
    // the hardware worst case that repeated the DMA buffer.
    report_case("kit-6-sustained", || {
        let mut memory = memory_manager();
        let mut kit = KitEngine::<6>::new(SAMPLE_RATE, &mut memory, &METAL_KIT).unwrap();
        kit.set_macros(MacroValues {
            tune: 1.0,
            material: 1.0,
            strike: 1.0,
            sympathy_body: 1.0,
            decay: 1.0,
            ombak: 0.5,
            interaction: 0.0,
        })
        .unwrap();
        let mut random = FixedRandom;
        let start = Instant::now();
        let mut checksum = 0.0;
        for index in 0..SAMPLE_COUNT {
            if index % 24_000 == 0 {
                for voice in 0..6 {
                    kit.trigger_voice_with_velocity(voice, u8::MAX, 10.0, &mut random)
                        .unwrap();
                }
            }
            let (left, right) = kit.next_sample();
            checksum += left + right;
        }
        (start.elapsed().as_secs_f64(), checksum)
    });
    let _percussion_seconds = benchmark_percussion();
    let _kit_one_voice_seconds = benchmark_kit("kit-1-active-voice", 1);
    let kit_six_voice_seconds = benchmark_kit("kit-6-active-voices", 6);
    let legacy_six_string_seconds = benchmark_legacy_six_strings();
    println!(
        "dsp-bench host_ratio kit6_to_legacy6={:.3}",
        kit_six_voice_seconds / legacy_six_string_seconds
    );
}
