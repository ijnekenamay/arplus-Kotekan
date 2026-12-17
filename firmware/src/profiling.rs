// SPDX-License-Identifier: GPL-3.0-or-later
//! Audio callback cycle profiling, compiled only with the `profiling` feature.

use core::sync::atomic::{AtomicU32, Ordering};

use daisy::pac::DWT;

const REPORT_EVERY: u32 = 1_000;

static MAX_CYCLES: AtomicU32 = AtomicU32::new(0);
static SUM_CYCLES: AtomicU32 = AtomicU32::new(0);
static CALLBACKS: AtomicU32 = AtomicU32::new(0);

pub fn cycle_count() -> u32 {
    DWT::cycle_count()
}

pub fn record(start: u32) {
    let elapsed = DWT::cycle_count().wrapping_sub(start);
    MAX_CYCLES.fetch_max(elapsed, Ordering::Relaxed);
    let sum = SUM_CYCLES
        .fetch_add(elapsed, Ordering::Relaxed)
        .wrapping_add(elapsed);
    let callbacks = CALLBACKS.fetch_add(1, Ordering::Relaxed).wrapping_add(1);

    if callbacks % REPORT_EVERY == 0 {
        defmt::info!(
            "audio callback cycles: avg={} max={} last={} callbacks={}",
            sum / callbacks,
            MAX_CYCLES.swap(0, Ordering::Relaxed),
            elapsed,
            callbacks
        );
        SUM_CYCLES.store(0, Ordering::Relaxed);
        CALLBACKS.store(0, Ordering::Relaxed);
    }
}
