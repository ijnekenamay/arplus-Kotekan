// SPDX-License-Identifier: GPL-3.0-or-later
//! Host offline renderer for the Karplus-Strong, percussion, and Metal kit.
//!
//! Renders a single-voice (or multi-string) patch to `target/audio/*.wav` and
//! prints a one-line metrics summary to stdout.
//!
//! Usage:
//! `cargo run --example render -- --frequency 220 --strings 1 --triggers 0 --seconds 3`

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process;

use arplus_dsp::kit::{KitEngine, MacroValues, METAL_KIT};
use arplus_dsp::metrics::analyze;
use arplus_dsp::percussion::{Parameters as PercussionParameters, Percussion};
use arplus_dsp::{Attributes, Dsp, MemoryManager, Random, StereoMode, TriggerAttributes};

const BLOCK_LENGTH: usize = 64;
const CONTROL_RATE: f32 = 1_000.0;
const MEMORY_WORDS: usize = 96 * 1024;

struct Config {
    voice: Voice,
    seconds: f32,
    sample_rate: f32,
    frequency: f32,
    resonance: f32,
    cutoff: f32,
    contour: f32,
    pluck: f32,
    strings: usize,
    chord_size: usize,
    width: f32,
    gain: f32,
    stereo: StereoMode,
    triggers: Vec<f32>,
    seed: u64,
    output: String,
    size: f32,
    material: f32,
    strike: f32,
    decay: f32,
    body: f32,
    glide: f32,
    ombak: f32,
    gate: f32,
    tune_macro: f32,
    material_macro: f32,
    strike_macro: f32,
    sympathy_body_macro: f32,
    decay_macro: f32,
}

#[derive(Clone, Copy)]
enum Voice {
    KarplusStrong,
    Percussion,
    MetalKit,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            voice: Voice::KarplusStrong,
            seconds: 2.0,
            sample_rate: 96_000.0,
            frequency: 220.0,
            resonance: 0.5,
            cutoff: 0.5,
            contour: 0.5,
            pluck: 0.5,
            strings: 1,
            chord_size: 1,
            width: 0.0,
            gain: 0.25,
            stereo: StereoMode::Haas,
            triggers: vec![0.0],
            seed: 1,
            output: "target/audio/render.wav".to_owned(),
            size: 0.5,
            material: 0.25,
            strike: 0.5,
            decay: 0.5,
            body: 0.25,
            glide: 0.0,
            ombak: 0.0,
            gate: 0.5,
            tune_macro: 0.5,
            material_macro: 0.5,
            strike_macro: 0.5,
            sympathy_body_macro: 0.5,
            decay_macro: 0.5,
        }
    }
}

struct DeterministicRandom {
    state: u64,
    spare: Option<f32>,
}

impl DeterministicRandom {
    fn new(seed: u64) -> Self {
        Self {
            state: seed,
            spare: None,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn next_unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 0.5) / ((1u64 << 53) as f64)
    }
}

impl Random for DeterministicRandom {
    fn normal(&mut self) -> f32 {
        if let Some(value) = self.spare.take() {
            return value;
        }
        let u1 = self.next_unit();
        let u2 = self.next_unit();
        let radius = (-2.0 * u1.ln()).sqrt();
        let angle = 2.0 * std::f64::consts::PI * u2;
        self.spare = Some((radius * angle.sin()) as f32);
        (radius * angle.cos()) as f32
    }
}

fn main() {
    let config = match parse_args(env::args().skip(1)) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!("usage: cargo run --example render -- [--voice ks|percussion|kit] [--frequency HZ] [--resonance 0..1] [--cutoff 0..1] [--contour 0..1] [--pluck 0..1] [--strings 1..6] [--chord-size 1..7] [--width 0..1] [--gain F32] [--size 0..1] [--material 0..1] [--strike 0..1] [--decay 0..1] [--body 0..1] [--glide 0..1] [--ombak 0..1] [--tune-macro 0..1] [--material-macro 0..1] [--strike-macro 0..1] [--sympathy-body-macro 0..1] [--decay-macro 0..1] [--gate S] [--stereo haas|rootrest|pingpong] [--triggers T1,T2,...] [--seconds S] [--sample-rate SR] [--seed U64] [--output PATH]");
            process::exit(2);
        }
    };

    let (left, right) = match render(&config) {
        Ok(channels) => channels,
        Err(message) => {
            eprintln!("error: {message}");
            process::exit(1);
        }
    };

    if let Err(message) = write_wav(
        &config.output,
        &left,
        &right,
        config.sample_rate.round() as u32,
    ) {
        eprintln!("error: {message}");
        process::exit(1);
    }

    let mut metrics = analyze(&left, config.sample_rate);
    if matches!(config.voice, Voice::Percussion | Voice::MetalKit) {
        let steady_start = (config.sample_rate * 0.04) as usize;
        if let Some(steady_signal) = left.get(steady_start..) {
            if !steady_signal.is_empty() {
                metrics.fundamental_hz = analyze(steady_signal, config.sample_rate).fundamental_hz;
            }
        }
    }
    let decay = metrics
        .decay_to_60db_seconds
        .map_or_else(|| "-".to_owned(), |value| format!("{value:.6}"));
    let fundamental = metrics
        .fundamental_hz
        .map_or_else(|| "-".to_owned(), |value| format!("{value:.3}"));
    println!(
        "metrics nonfinite={} peak={:.6} rms={:.6} dc={:.6} decay60={} f0={} clip={}",
        metrics.non_finite_samples,
        metrics.peak,
        metrics.rms,
        metrics.dc_offset,
        decay,
        fundamental,
        if metrics.clipped_samples > 0 {
            "yes"
        } else {
            "no"
        },
    );
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Config, String> {
    let mut config = Config::default();
    let mut args = args.peekable();
    while let Some(argument) = args.next() {
        if argument == "--help" || argument == "-h" {
            return Err("help requested".to_owned());
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {argument}"))?;
        match argument.as_str() {
            "--voice" => {
                config.voice = match value.as_str() {
                    "ks" => Voice::KarplusStrong,
                    "percussion" => Voice::Percussion,
                    "kit" => Voice::MetalKit,
                    other => return Err(format!("unknown voice: {other}")),
                };
            }
            "--seconds" => config.seconds = parse_f32(&value)?,
            "--sample-rate" => config.sample_rate = parse_f32(&value)?,
            "--frequency" => config.frequency = parse_f32(&value)?,
            "--resonance" => config.resonance = parse_f32(&value)?,
            "--cutoff" => config.cutoff = parse_f32(&value)?,
            "--contour" => config.contour = parse_f32(&value)?,
            "--pluck" => config.pluck = parse_f32(&value)?,
            "--strings" => config.strings = parse_number(&value)?,
            "--chord-size" => config.chord_size = parse_number(&value)?,
            "--width" => config.width = parse_f32(&value)?,
            "--gain" => config.gain = parse_f32(&value)?,
            "--size" => config.size = parse_f32(&value)?,
            "--material" => config.material = parse_f32(&value)?,
            "--strike" => config.strike = parse_f32(&value)?,
            "--decay" => config.decay = parse_f32(&value)?,
            "--body" => config.body = parse_f32(&value)?,
            "--glide" => config.glide = parse_f32(&value)?,
            "--ombak" => config.ombak = parse_f32(&value)?,
            "--gate" => config.gate = parse_f32(&value)?,
            "--tune-macro" => config.tune_macro = parse_f32(&value)?,
            "--material-macro" => config.material_macro = parse_f32(&value)?,
            "--strike-macro" => config.strike_macro = parse_f32(&value)?,
            "--sympathy-body-macro" => config.sympathy_body_macro = parse_f32(&value)?,
            "--decay-macro" => config.decay_macro = parse_f32(&value)?,
            "--stereo" => {
                config.stereo = match value.as_str() {
                    "haas" => StereoMode::Haas,
                    "rootrest" => StereoMode::RootRest,
                    "pingpong" => StereoMode::PingPong,
                    other => return Err(format!("unknown stereo mode: {other}")),
                };
            }
            "--triggers" => {
                let mut triggers = Vec::new();
                for part in value.split(',').filter(|part| !part.is_empty()) {
                    let time: f32 = part
                        .trim()
                        .parse()
                        .map_err(|_| format!("invalid trigger time: {part}"))?;
                    if !time.is_finite() || time < 0.0 {
                        return Err(format!("invalid trigger time: {part}"));
                    }
                    triggers.push(time);
                }
                triggers.sort_by(f32::total_cmp);
                config.triggers = triggers;
            }
            "--seed" => config.seed = parse_number(&value)?,
            "--output" => config.output = value,
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if !config.seconds.is_finite()
        || config.seconds <= 0.0
        || !config.sample_rate.is_finite()
        || config.sample_rate <= 0.0
    {
        return Err("seconds and sample-rate must be positive".to_owned());
    }
    if !config.frequency.is_finite() || config.frequency <= 0.0 {
        return Err("frequency must be positive".to_owned());
    }
    if config.triggers.is_empty() {
        return Err("triggers must not be empty".to_owned());
    }
    if matches!(config.voice, Voice::Percussion) {
        let percussion_parameters = PercussionParameters {
            size: config.size,
            material: config.material,
            strike: config.strike,
            decay: config.decay,
            body: config.body,
            glide: config.glide,
            ombak: config.ombak,
            ..PercussionParameters::default()
        };
        if ![
            percussion_parameters.size,
            percussion_parameters.material,
            percussion_parameters.strike,
            percussion_parameters.decay,
            percussion_parameters.body,
            percussion_parameters.glide,
            percussion_parameters.ombak,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
        {
            return Err("percussion parameters must be finite values in 0..1".to_owned());
        }
    }
    if matches!(config.voice, Voice::MetalKit)
        && ![
            config.tune_macro,
            config.material_macro,
            config.strike_macro,
            config.sympathy_body_macro,
            config.decay_macro,
        ]
        .iter()
        .all(|value| value.is_finite() && (0.0..=1.0).contains(value))
    {
        return Err("kit macros must be finite values in 0..1".to_owned());
    }
    if !matches!(config.voice, Voice::KarplusStrong)
        && (!config.gate.is_finite() || config.gate < 0.0)
    {
        return Err("gate must be finite and non-negative".to_owned());
    }
    Ok(config)
}

fn parse_f32(value: &str) -> Result<f32, String> {
    value
        .parse()
        .map_err(|_| format!("invalid number: {value}"))
}

fn parse_number<T: std::str::FromStr>(value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid number: {value}"))
}

fn render(config: &Config) -> Result<(Vec<f32>, Vec<f32>), String> {
    match config.voice {
        Voice::KarplusStrong => render_karplus_strong(config),
        Voice::Percussion => render_percussion(config),
        Voice::MetalKit => render_kit(config),
    }
}

fn render_karplus_strong(config: &Config) -> Result<(Vec<f32>, Vec<f32>), String> {
    let memory = vec![core::mem::MaybeUninit::<u32>::uninit(); MEMORY_WORDS].into_boxed_slice();
    let memory: &'static mut [_] = Box::leak(memory);
    let mut memory_manager = MemoryManager::from(memory);
    let mut dsp = Dsp::new(config.sample_rate, &mut memory_manager);
    let mut random = DeterministicRandom::new(config.seed);

    let total_frames = (config.seconds * config.sample_rate).round() as usize;
    let mut left = Vec::with_capacity(total_frames);
    let mut right = Vec::with_capacity(total_frames);
    let control_period = f64::from(config.sample_rate / CONTROL_RATE);
    let mut next_control = 0.0f64;
    let mut trigger_index = 0usize;

    for block in 0..total_frames.div_ceil(BLOCK_LENGTH) {
        let block_start = (block * BLOCK_LENGTH) as f64;
        let mut trigger = None;
        while next_control < block_start + BLOCK_LENGTH as f64 {
            let control_time = next_control / f64::from(config.sample_rate);
            while let Some(&trigger_time) = config.triggers.get(trigger_index) {
                if f64::from(trigger_time) <= control_time + 1e-9 {
                    trigger = Some(TriggerAttributes {
                        frequency: config.frequency,
                        contour: config.contour,
                        pluck: config.pluck,
                        is_root: true,
                    });
                    trigger_index += 1;
                } else {
                    break;
                }
            }
            next_control += control_period;
        }

        dsp.set_attributes(
            Attributes {
                resonance: config.resonance,
                cutoff: config.cutoff,
                trigger,
                gain: config.gain,
                chord_size: config.chord_size,
                width: config.width,
                stereo_mode: config.stereo,
                strings: config.strings,
            },
            &mut random,
        );

        let mut buffer = [(0.0f32, 0.0f32); BLOCK_LENGTH];
        dsp.process(&mut buffer, false, &mut random);
        for &(left_sample, right_sample) in &buffer {
            if left.len() >= total_frames {
                break;
            }
            left.push(left_sample);
            right.push(right_sample);
        }
    }

    Ok((left, right))
}

fn render_percussion(config: &Config) -> Result<(Vec<f32>, Vec<f32>), String> {
    let memory = vec![core::mem::MaybeUninit::<u32>::uninit(); MEMORY_WORDS].into_boxed_slice();
    let memory: &'static mut [_] = Box::leak(memory);
    let mut memory_manager = MemoryManager::from(memory);
    let mut voice = Percussion::<6>::new(config.sample_rate, &mut memory_manager)
        .map_err(|error| format!("percussion initialization failed: {error:?}"))?;
    let mut random = DeterministicRandom::new(config.seed);
    let parameters = PercussionParameters {
        size: config.size,
        material: config.material,
        strike: config.strike,
        decay: config.decay,
        body: config.body,
        glide: config.glide,
        ombak: config.ombak,
        ..PercussionParameters::default()
    };

    let total_frames = (config.seconds * config.sample_rate).round() as usize;
    let mut left = Vec::with_capacity(total_frames);
    let mut right = Vec::with_capacity(total_frames);
    let mut trigger_index = 0usize;
    for frame in 0..total_frames {
        let time = frame as f32 / config.sample_rate;
        while let Some(&trigger_time) = config.triggers.get(trigger_index) {
            if trigger_time > time {
                break;
            }
            voice
                .trigger(parameters, config.gate, &mut random)
                .map_err(|error| format!("percussion trigger failed: {error:?}"))?;
            trigger_index += 1;
        }
        let sample = voice.next_sample();
        left.push(sample);
        right.push(sample);
    }

    Ok((left, right))
}

fn render_kit(config: &Config) -> Result<(Vec<f32>, Vec<f32>), String> {
    let memory = vec![core::mem::MaybeUninit::<u32>::uninit(); MEMORY_WORDS].into_boxed_slice();
    let memory: &'static mut [_] = Box::leak(memory);
    let mut memory_manager = MemoryManager::from(memory);
    let mut kit = KitEngine::<6>::new(config.sample_rate, &mut memory_manager, &METAL_KIT)
        .map_err(|error| format!("kit initialization failed: {error:?}"))?;
    kit.set_macros(MacroValues {
        tune: config.tune_macro,
        material: config.material_macro,
        strike: config.strike_macro,
        sympathy_body: config.sympathy_body_macro,
        decay: config.decay_macro,
        ombak: config.ombak,
        interaction: 0.0,
    })
    .map_err(|error| format!("invalid kit macros: {error:?}"))?;
    let mut random = DeterministicRandom::new(config.seed);
    let total_frames = (config.seconds * config.sample_rate).round() as usize;
    let mut left = Vec::with_capacity(total_frames);
    let mut right = Vec::with_capacity(total_frames);
    let mut trigger_index = 0usize;
    for frame in 0..total_frames {
        let time = frame as f32 / config.sample_rate;
        while let Some(&trigger_time) = config.triggers.get(trigger_index) {
            if trigger_time > time {
                break;
            }
            kit.trigger_all(config.gate, &mut random)
                .map_err(|error| format!("kit trigger failed: {error:?}"))?;
            trigger_index += 1;
        }
        let (left_sample, right_sample) = kit.next_sample();
        left.push(left_sample);
        right.push(right_sample);
    }

    Ok((left, right))
}

fn write_wav(path: &str, left: &[f32], right: &[f32], sample_rate: u32) -> Result<(), String> {
    let path = Path::new(path);
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|error| format!("create dir: {error}"))?;
        }
    }
    let frames = left.len().min(right.len());
    let data_bytes = u32::try_from(frames * 2 * 4).map_err(|_| "audio too long".to_owned())?;
    let riff_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| "audio too long".to_owned())?;

    let file = File::create(path).map_err(|error| format!("create wav: {error}"))?;
    let mut writer = BufWriter::new(file);
    let mut write = |bytes: &[u8]| -> Result<(), String> {
        writer
            .write_all(bytes)
            .map_err(|error| format!("write wav: {error}"))
    };

    write(b"RIFF")?;
    write(&riff_size.to_le_bytes())?;
    write(b"WAVE")?;
    write(b"fmt ")?;
    write(&16u32.to_le_bytes())?;
    write(&3u16.to_le_bytes())?; // IEEE float
    write(&2u16.to_le_bytes())?; // stereo
    write(&sample_rate.to_le_bytes())?;
    write(&(sample_rate * 2 * 4).to_le_bytes())?;
    write(&(2u16 * 4).to_le_bytes())?;
    write(&32u16.to_le_bytes())?;
    write(b"data")?;
    write(&data_bytes.to_le_bytes())?;
    for index in 0..frames {
        write(&left[index].to_le_bytes())?;
        write(&right[index].to_le_bytes())?;
    }
    writer
        .flush()
        .map_err(|error| format!("flush wav: {error}"))?;
    Ok(())
}
