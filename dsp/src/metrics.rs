// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline audio metrics used by the host renderer.
//!
//! The functions operate on sample slices without allocating memory, so they
//! can be shared between the host tooling and the `no_std` crate.

const DECIMATED_RATE: f32 = 24_000.0;
const MAX_WINDOW: usize = 2048;
const MAX_LAG: usize = 1024;
const MIN_FUNDAMENTAL_HZ: f32 = 30.0;
const MAX_FUNDAMENTAL_HZ: f32 = 2000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub non_finite_samples: usize,
    pub peak: f32,
    pub rms: f32,
    pub dc_offset: f32,
    pub decay_to_60db_seconds: Option<f32>,
    pub fundamental_hz: Option<f32>,
    pub clipped_samples: usize,
}

/// Analyze a mono sample buffer.
pub fn analyze(samples: &[f32], sample_rate: f32) -> Metrics {
    let mut non_finite_samples = 0usize;
    let mut finite_samples = 0usize;
    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    let mut sum_squares = 0.0f64;
    let mut clipped_samples = 0usize;

    for &sample in samples {
        if !sample.is_finite() {
            non_finite_samples += 1;
            continue;
        }
        finite_samples += 1;
        let magnitude = libm::fabsf(sample);
        if magnitude > peak {
            peak = magnitude;
        }
        if magnitude >= 1.0 {
            clipped_samples += 1;
        }
        let value = f64::from(sample);
        sum += value;
        sum_squares += value * value;
    }

    let (rms, dc_offset) = if finite_samples > 0 {
        let count = finite_samples as f64;
        (libm::sqrt(sum_squares / count) as f32, (sum / count) as f32)
    } else {
        (0.0, 0.0)
    };

    Metrics {
        non_finite_samples,
        peak,
        rms,
        dc_offset,
        decay_to_60db_seconds: decay_to_60db(samples, sample_rate),
        fundamental_hz: estimate_fundamental(samples, sample_rate),
        clipped_samples,
    }
}

fn decay_to_60db(samples: &[f32], sample_rate: f32) -> Option<f32> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }
    let window = ((sample_rate * 0.01) as usize).max(1);
    let window_count = samples.len() / window;
    if window_count == 0 {
        return None;
    }

    let mut max_rms = 0.0f32;
    for index in 0..window_count {
        let start = index * window;
        let rms = window_rms(&samples[start..start + window]);
        if rms > max_rms {
            max_rms = rms;
        }
    }
    if max_rms <= 0.0 {
        return None;
    }

    // -60 dB relative to the loudest envelope point: 10^(-60/20) = 0.001.
    let threshold = max_rms * 0.001;
    let mut last_loud = None;
    for index in 0..window_count {
        let start = index * window;
        let rms = window_rms(&samples[start..start + window]);
        if rms >= threshold {
            last_loud = Some(index);
        }
    }

    let last_loud = last_loud?;
    if last_loud + 1 >= window_count {
        return None;
    }
    Some(((last_loud + 1) * window) as f32 / sample_rate)
}

fn window_rms(samples: &[f32]) -> f32 {
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for &sample in samples {
        if sample.is_finite() {
            let value = f64::from(sample);
            sum += value * value;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        libm::sqrt(sum / count as f64) as f32
    }
}

fn estimate_fundamental(samples: &[f32], sample_rate: f32) -> Option<f32> {
    if samples.len() < 64 || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }

    let mut peak = 0.0f32;
    for &sample in samples {
        let magnitude = libm::fabsf(sample);
        if magnitude > peak {
            peak = magnitude;
        }
    }
    if peak <= 0.0 {
        return None;
    }

    let start = samples
        .iter()
        .position(|sample| sample.is_finite() && libm::fabsf(*sample) > peak * 0.05)?;
    let factor = (libm::ceilf(sample_rate / DECIMATED_RATE) as usize).max(1);
    let effective_rate = sample_rate / factor as f32;
    let available = (samples.len() - start) / factor;
    if available < 64 {
        return None;
    }
    let sample_count = available.min(MAX_WINDOW);
    let min_lag = (libm::floorf(effective_rate / MAX_FUNDAMENTAL_HZ) as usize).max(1);
    let max_lag = (libm::ceilf(effective_rate / MIN_FUNDAMENTAL_HZ) as usize)
        .min(MAX_LAG)
        .min(sample_count / 2);
    if max_lag <= min_lag + 1 {
        return None;
    }

    let mut mean = 0.0f64;
    let mut mean_count = 0usize;
    for index in 0..sample_count {
        let sample = samples[start + index * factor];
        if sample.is_finite() {
            mean += f64::from(sample);
            mean_count += 1;
        }
    }
    if mean_count == 0 {
        return None;
    }
    mean /= mean_count as f64;

    let centered = |index: usize| -> f64 {
        let sample = samples[start + index * factor];
        if sample.is_finite() {
            f64::from(sample) - mean
        } else {
            0.0
        }
    };

    let overlap = sample_count - max_lag;
    let mut correlations = [0.0f32; MAX_LAG + 1];
    let mut best = f32::MIN;
    for (lag, slot) in correlations
        .iter_mut()
        .enumerate()
        .take(max_lag + 1)
        .skip(min_lag)
    {
        let mut xy = 0.0f64;
        let mut xx = 0.0f64;
        let mut yy = 0.0f64;
        for index in 0..overlap {
            let a = centered(index);
            let b = centered(index + lag);
            xy += a * b;
            xx += a * a;
            yy += b * b;
        }
        let norm = libm::sqrt(xx * yy);
        let correlation = if norm > 1e-12 {
            (xy / norm) as f32
        } else {
            0.0
        };
        *slot = correlation;
        if correlation > best {
            best = correlation;
        }
    }
    if best < 0.3 {
        return None;
    }

    // Prefer the shortest strong periodicity to avoid reporting an octave-down
    // subharmonic (multiples of the fundamental also correlate strongly).
    let mut chosen = None;
    for lag in min_lag..=max_lag {
        let candidate = correlations[lag];
        let is_local_peak = (lag == min_lag || candidate >= correlations[lag - 1])
            && (lag == max_lag || candidate >= correlations[lag + 1]);
        if is_local_peak && candidate >= best * 0.9 {
            chosen = Some(lag);
            break;
        }
    }
    let chosen = chosen.unwrap_or_else(|| {
        let mut index = min_lag;
        for lag in min_lag..=max_lag {
            if correlations[lag] > correlations[index] {
                index = lag;
            }
        }
        index
    });

    let refined_lag = if chosen > min_lag && chosen < max_lag {
        let before = f64::from(correlations[chosen - 1]);
        let at = f64::from(correlations[chosen]);
        let after = f64::from(correlations[chosen + 1]);
        let denominator = before - 2.0 * at + after;
        if libm::fabs(denominator) > 1e-9 {
            chosen as f64 + 0.5 * (before - after) / denominator
        } else {
            chosen as f64
        }
    } else {
        chosen as f64
    };

    if refined_lag <= 0.0 {
        None
    } else {
        Some(effective_rate / refined_lag as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_sine_reports_level_and_frequency() {
        const SAMPLE_RATE: f32 = 48_000.0;
        const FREQUENCY: f32 = 220.0;
        let mut buffer = [0.0f32; 24_000];
        for (index, sample) in buffer.iter_mut().enumerate() {
            let t = index as f32 / SAMPLE_RATE;
            *sample = 0.5 * libm::sinf(2.0 * core::f32::consts::PI * FREQUENCY * t);
        }

        let metrics = analyze(&buffer, SAMPLE_RATE);
        assert_eq!(metrics.non_finite_samples, 0);
        assert_eq!(metrics.clipped_samples, 0);
        assert!((metrics.peak - 0.5).abs() < 0.01);
        assert!((metrics.rms - 0.3536).abs() < 0.01);
        assert!(metrics.dc_offset.abs() < 0.001);
        assert!(metrics.decay_to_60db_seconds.is_none());
        let detected = metrics.fundamental_hz.unwrap();
        assert!((detected - FREQUENCY).abs() < 2.0);
    }

    #[test]
    fn analyze_detects_non_finite_and_clipping() {
        let mut buffer = [0.0f32; 1000];
        buffer[10] = 1.0;
        buffer[20] = -1.0;
        buffer[30] = 0.5;
        buffer[40] = f32::NAN;
        buffer[50] = f32::INFINITY;

        let metrics = analyze(&buffer, 48_000.0);
        assert_eq!(metrics.non_finite_samples, 2);
        assert_eq!(metrics.clipped_samples, 2);
        assert!((metrics.peak - 1.0).abs() < 1e-6);
        assert!(metrics.fundamental_hz.is_none());
    }

    #[test]
    fn analyze_measures_decay_to_minus_60_db() {
        const SAMPLE_RATE: f32 = 48_000.0;
        const FREQUENCY: f32 = 330.0;
        const DECAY_RATE: f32 = 7.0;
        let mut buffer = [0.0f32; 96_000];
        for (index, sample) in buffer.iter_mut().enumerate() {
            let t = index as f32 / SAMPLE_RATE;
            let envelope = (-DECAY_RATE * t).exp();
            *sample = envelope * libm::sinf(2.0 * core::f32::consts::PI * FREQUENCY * t);
        }

        let metrics = analyze(&buffer, SAMPLE_RATE);
        // Envelope falls by 60 dB at ln(1000) / DECAY_RATE ~= 0.987 s.
        let decay = metrics.decay_to_60db_seconds.unwrap();
        assert!((decay - 0.987).abs() < 0.15, "decay={decay}");
        let detected = metrics.fundamental_hz.unwrap();
        assert!((detected - FREQUENCY).abs() < 5.0, "f0={detected}");
    }
}
