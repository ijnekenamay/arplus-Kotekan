// SPDX-License-Identifier: GPL-3.0-or-later
//! Sample-accurate phase and tempo logic for the groovebox clock.
//! Input edges are observed by the 1 kHz control loop and timestamped in samples.

pub const CONTROL_TICK_HZ: u32 = 1_000;
pub const STEPS_PER_BAR: u32 = 16;
pub const PPQN_OPTIONS: [u8; 5] = [1, 2, 4, 8, 24];

const Q32_ONE: u64 = 1_u64 << 32;
const BEATS_PER_BAR: u8 = 4;
const STEPS_PER_BEAT: u64 = 4;
const MAX_INTERVAL_SAMPLES: u64 = u32::MAX as u64 / 4;
const SMOOTHING_SHIFT: u32 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockSource {
    Stopped,
    External,
    Internal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockError {
    InvalidSampleRate,
    InvalidSubdivision,
    InvalidPpqn,
    InvalidInterval,
    TimeWentBackwards,
    TimeJumpTooLarge,
    TimeOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClockEvent {
    pub bar: u64,
    pub step: u8,
    pub subdivision: u32,
    pub sample: u64,
}

/// Pure clock logic. Timestamps are monotonically increasing audio sample counts.
pub struct ClockEngine {
    sample_rate: u32,
    source: ClockSource,
    quarter_period_q32: u64,
    last_external_sample: Option<u64>,
    last_tap_sample: Option<u64>,
    /// Latest timestamp at which an input edge or poll was observed. Observed
    /// timestamps must be monotonic; phase may additionally be advanced
    /// ahead of them by `poll_ahead` lookahead.
    last_observed_sample: Option<u64>,
    /// Timestamp the beat phase has been advanced to. May be ahead of the
    /// latest observed timestamp when polling with lookahead.
    last_advanced_sample: Option<u64>,
    phase_q32: u64,
    beat_start_sample: u64,
    beat_start_fraction: u32,
    bar: u64,
    beat_in_bar: u8,
    next_event: u64,
    subdivisions_per_step: u32,
    pending_subdivisions: Option<u32>,
    ppqn: u8,
    pending_ppqn: Option<u8>,
    external_pulse_count: u8,
    microtiming_offset_samples: i32,
    event_pending: bool,
    wait_for_external_beat: bool,
}

impl ClockEngine {
    pub fn new(sample_rate: u32) -> Result<Self, ClockError> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(ClockError::InvalidSampleRate);
        }

        Ok(Self {
            sample_rate,
            source: ClockSource::Stopped,
            quarter_period_q32: 0,
            last_external_sample: None,
            last_tap_sample: None,
            last_observed_sample: None,
            last_advanced_sample: None,
            phase_q32: 0,
            beat_start_sample: 0,
            beat_start_fraction: 0,
            bar: 0,
            beat_in_bar: 0,
            next_event: 0,
            subdivisions_per_step: 1,
            pending_subdivisions: None,
            ppqn: 4,
            pending_ppqn: None,
            external_pulse_count: 0,
            microtiming_offset_samples: 0,
            event_pending: false,
            wait_for_external_beat: false,
        })
    }

    pub fn source(&self) -> ClockSource {
        self.source
    }

    pub fn is_running(&self) -> bool {
        self.source != ClockSource::Stopped && self.quarter_period_q32 != 0
    }

    pub fn tempo_milli_bpm(&self) -> Option<u64> {
        if self.quarter_period_q32 == 0 {
            return None;
        }
        let numerator = 60_u128 * self.sample_rate as u128 * 1_000 * Q32_ONE as u128;
        Some((numerator / self.quarter_period_q32 as u128) as u64)
    }

    pub fn subdivisions_per_step(&self) -> u32 {
        self.pending_subdivisions
            .unwrap_or(self.subdivisions_per_step)
    }

    pub fn ppqn(&self) -> u8 {
        self.pending_ppqn.unwrap_or(self.ppqn)
    }

    pub fn set_ppqn(&mut self, ppqn: u8) -> Result<(), ClockError> {
        if !PPQN_OPTIONS.contains(&ppqn) {
            return Err(ClockError::InvalidPpqn);
        }
        if self.is_running()
            && !(self.beat_in_bar == 0
                && self.phase_q32 == 0
                && self.next_event == 0
                && self.event_pending)
        {
            self.pending_ppqn = Some(ppqn);
        } else {
            self.ppqn = ppqn;
            self.pending_ppqn = None;
            self.external_pulse_count = 0;
        }
        Ok(())
    }

    pub fn set_subdivisions_per_step(&mut self, subdivisions: u32) -> Result<(), ClockError> {
        if subdivisions == 0 {
            return Err(ClockError::InvalidSubdivision);
        }
        if self.is_running()
            && !(self.beat_in_bar == 0
                && self.phase_q32 == 0
                && self.next_event == 0
                && self.event_pending)
        {
            self.pending_subdivisions = Some(subdivisions);
        } else {
            self.subdivisions_per_step = subdivisions;
            self.pending_subdivisions = None;
        }
        Ok(())
    }

    pub fn set_microtiming_offset_samples(&mut self, offset: i32) {
        self.microtiming_offset_samples = offset;
    }

    /// External TRIGGER edges are counted according to the selected PPQN.
    pub fn on_external_pulse(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.expire_external(sample);

        if self.source == ClockSource::External {
            if let Some(last) = self.last_external_sample {
                let quarter_interval = (sample - last)
                    .checked_mul(self.ppqn as u64)
                    .ok_or(ClockError::InvalidInterval)?;
                self.observe_interval(quarter_interval)?;
                if self.wait_for_external_beat {
                    self.beat_in_bar = 0;
                    self.bar = 0;
                    self.wait_for_external_beat = false;
                    self.external_pulse_count = 0;
                    self.beat_start_sample = sample;
                    self.beat_start_fraction = 0;
                    self.phase_q32 = 0;
                    self.next_event = 0;
                    self.event_pending = true;
                } else {
                    let pulse_count = self.external_pulse_count + 1;
                    if pulse_count >= self.ppqn {
                        self.external_pulse_count = 0;
                        self.advance_beat()?;
                        self.beat_start_sample = sample;
                        self.beat_start_fraction = 0;
                        self.phase_q32 = 0;
                        self.next_event = 0;
                        self.event_pending = true;
                    } else {
                        self.external_pulse_count = pulse_count;
                        self.phase_q32 = ((self.quarter_period_q32 as u128 * pulse_count as u128)
                            / self.ppqn as u128) as u64;
                    }
                }
            }
        } else {
            self.source = ClockSource::External;
            self.quarter_period_q32 = 0;
            self.last_tap_sample = None;
            self.external_pulse_count = 0;
            self.reset_bar(sample);
        }

        self.source = ClockSource::External;
        self.last_external_sample = Some(sample);
        self.last_advanced_sample = Some(sample);
        if self.quarter_period_q32 == 0 {
            self.phase_q32 = 0;
            self.beat_start_sample = sample;
            self.beat_start_fraction = 0;
            self.next_event = 0;
            self.event_pending = true;
        }
        Ok(())
    }

    /// RESET-button taps establish or adjust the internal quarter-note tempo.
    pub fn on_tap(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.expire_external(sample);
        if self.source == ClockSource::External {
            return Ok(());
        }

        if let Some(last) = self.last_tap_sample {
            self.observe_interval(sample - last)?;
            self.source = ClockSource::Internal;
            self.reset_bar(sample);
            self.event_pending = true;
        }
        self.last_tap_sample = Some(sample);
        self.last_advanced_sample = Some(sample);
        Ok(())
    }

    /// Reset to a bar head without changing the selected clock source or tempo.
    pub fn reset(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.reset_bar(sample);
        self.last_advanced_sample = Some(sample);
        self.wait_for_external_beat = self.source == ClockSource::External;
        self.event_pending = self.source == ClockSource::Internal;
        Ok(())
    }

    /// Poll once per controller update; repeat at the same timestamp to drain due events.
    pub fn poll(&mut self, sample: u64) -> Result<Option<ClockEvent>, ClockError> {
        self.poll_ahead(sample, sample)
    }

    /// Poll with lookahead: emit events whose grid sample is at or before
    /// `horizon`, where `horizon >= sample` is how far ahead of the current
    /// audio sample the caller wants events scheduled. This lets the caller
    /// apply negative microtiming offsets to an event before its grid time
    /// arrives. Input edges (`on_external_pulse`, `on_tap`, `reset`) are
    /// still timestamped with the current sample and re-anchor the phase
    /// there; events already emitted into the lookahead window are not
    /// recalled. Repeat at the same timestamps to drain due events.
    pub fn poll_ahead(
        &mut self,
        sample: u64,
        horizon: u64,
    ) -> Result<Option<ClockEvent>, ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        let horizon = horizon.max(sample);
        self.expire_external(horizon);
        self.advance_phase(horizon)?;
        if self.last_advanced_sample.is_none_or(|last| horizon > last) {
            self.last_advanced_sample = Some(horizon);
        }

        if self.source == ClockSource::Stopped || self.wait_for_external_beat {
            return Ok(None);
        }

        let events_per_beat = STEPS_PER_BEAT * self.subdivisions_per_step as u64;
        loop {
            if self.event_pending {
                let event = self.event_at(0)?;
                if event.sample <= horizon {
                    self.event_pending = false;
                    self.next_event = 1;
                    return Ok(Some(event));
                }
                return Ok(None);
            }

            if self.quarter_period_q32 == 0 {
                return Ok(None);
            }

            if self.next_event >= events_per_beat {
                if self.phase_q32 < self.quarter_period_q32 {
                    return Ok(None);
                }
                if self.source == ClockSource::External {
                    return Ok(None);
                }
                self.phase_q32 -= self.quarter_period_q32;
                self.add_period_to_beat_start()?;
                self.advance_beat()?;
                self.next_event = 0;
                self.event_pending = true;
                continue;
            }

            let event = self.event_at(self.next_event)?;
            if event.sample > horizon {
                return Ok(None);
            }
            self.next_event += 1;
            return Ok(Some(event));
        }
    }

    fn check_time(&self, sample: u64) -> Result<(), ClockError> {
        if self.last_observed_sample.is_some_and(|last| sample < last) {
            return Err(ClockError::TimeWentBackwards);
        }
        Ok(())
    }

    fn observe_interval(&mut self, interval_samples: u64) -> Result<(), ClockError> {
        if interval_samples == 0 || interval_samples > MAX_INTERVAL_SAMPLES {
            return Err(ClockError::InvalidInterval);
        }
        let measured = interval_samples << 32;
        if self.quarter_period_q32 == 0 {
            self.quarter_period_q32 = measured;
        } else if measured >= self.quarter_period_q32 {
            self.quarter_period_q32 += (measured - self.quarter_period_q32) >> SMOOTHING_SHIFT;
        } else {
            self.quarter_period_q32 -= (self.quarter_period_q32 - measured) >> SMOOTHING_SHIFT;
        }
        Ok(())
    }

    fn expire_external(&mut self, sample: u64) {
        if self.source != ClockSource::External {
            return;
        }
        let Some(last) = self.last_external_sample else {
            return;
        };
        let timeout = if self.quarter_period_q32 == 0 {
            self.sample_rate as u64
        } else {
            (((self.quarter_period_q32 as u128 * 3 / (2 * self.ppqn as u128)) >> 32)
                .min(u64::MAX as u128) as u64)
                .max((self.sample_rate / CONTROL_TICK_HZ * 2) as u64)
        };
        if sample.saturating_sub(last) >= timeout {
            self.source = ClockSource::Stopped;
            self.quarter_period_q32 = 0;
            self.last_external_sample = None;
            self.last_tap_sample = None;
            self.event_pending = false;
            self.next_event = 0;
            self.phase_q32 = 0;
            self.last_advanced_sample = Some(sample);
        }
    }

    fn advance_phase(&mut self, sample: u64) -> Result<(), ClockError> {
        if !self.is_running() {
            return Ok(());
        }
        let Some(last) = self.last_advanced_sample else {
            return Ok(());
        };
        // A shrinking lookahead horizon (tempo sped up) leaves the phase
        // already advanced past `sample`; there is nothing to add.
        let Some(elapsed) = sample.checked_sub(last) else {
            return Ok(());
        };
        if elapsed > u32::MAX as u64 {
            return Err(ClockError::TimeJumpTooLarge);
        }
        let elapsed_q32 = elapsed
            .checked_mul(Q32_ONE)
            .ok_or(ClockError::TimeOverflow)?;
        self.phase_q32 = self
            .phase_q32
            .checked_add(elapsed_q32)
            .ok_or(ClockError::TimeOverflow)?;
        Ok(())
    }

    fn reset_bar(&mut self, sample: u64) {
        self.phase_q32 = 0;
        self.beat_start_sample = sample;
        self.beat_start_fraction = 0;
        self.bar = 0;
        self.beat_in_bar = 0;
        self.next_event = 0;
        self.external_pulse_count = 0;
        if let Some(subdivisions) = self.pending_subdivisions.take() {
            self.subdivisions_per_step = subdivisions;
        }
        if let Some(ppqn) = self.pending_ppqn.take() {
            self.ppqn = ppqn;
        }
        self.wait_for_external_beat = false;
    }

    fn advance_beat(&mut self) -> Result<(), ClockError> {
        if self.beat_in_bar + 1 == BEATS_PER_BAR {
            self.beat_in_bar = 0;
            self.bar = self.bar.checked_add(1).ok_or(ClockError::TimeOverflow)?;
            if let Some(subdivisions) = self.pending_subdivisions.take() {
                self.subdivisions_per_step = subdivisions;
            }
            if let Some(ppqn) = self.pending_ppqn.take() {
                self.ppqn = ppqn;
            }
        } else {
            self.beat_in_bar += 1;
        }
        Ok(())
    }

    fn add_period_to_beat_start(&mut self) -> Result<(), ClockError> {
        let fraction = self.beat_start_fraction as u64 + (self.quarter_period_q32 as u32) as u64;
        let carry = fraction >> 32;
        let whole = (self.quarter_period_q32 >> 32)
            .checked_add(carry)
            .ok_or(ClockError::TimeOverflow)?;
        self.beat_start_sample = self
            .beat_start_sample
            .checked_add(whole)
            .ok_or(ClockError::TimeOverflow)?;
        self.beat_start_fraction = fraction as u32;
        Ok(())
    }

    fn event_at(&self, index: u64) -> Result<ClockEvent, ClockError> {
        let subdivisions = self.subdivisions_per_step as u64;
        let events_per_beat = STEPS_PER_BEAT * subdivisions;
        let boundary_q32 = if index == 0 || self.quarter_period_q32 == 0 {
            0
        } else {
            ((self.quarter_period_q32 as u128 * index as u128) / events_per_beat as u128) as u64
        };
        let fraction = self.beat_start_fraction as u64 + (boundary_q32 as u32) as u64;
        let whole = (boundary_q32 >> 32)
            .checked_add(fraction >> 32)
            .ok_or(ClockError::TimeOverflow)?;
        let base_sample = self
            .beat_start_sample
            .checked_add(whole)
            .ok_or(ClockError::TimeOverflow)?;
        let sample = if self.microtiming_offset_samples < 0 {
            base_sample.saturating_sub((-i64::from(self.microtiming_offset_samples)) as u64)
        } else {
            base_sample
                .checked_add(self.microtiming_offset_samples as u64)
                .ok_or(ClockError::TimeOverflow)?
        };
        let step = self.beat_in_bar as u64 * STEPS_PER_BEAT + index / subdivisions;
        Ok(ClockEvent {
            bar: self.bar,
            step: step as u8,
            subdivision: (index % subdivisions) as u32,
            sample,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started_internal_clock(subdivisions: u32) -> ClockEngine {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_subdivisions_per_step(subdivisions).unwrap();
        clock.on_tap(0).unwrap();
        clock.on_tap(24_000).unwrap();
        clock
    }

    #[test]
    fn jittered_external_clock_converges_to_tempo() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        let jitter_ticks = [0_i64, 1, -1, 2, -2, 1, -1, 0];
        let mut sample = 0_i64;
        for index in 0..80 {
            if index > 0 {
                let jitter = jitter_ticks[index % jitter_ticks.len()];
                sample += (125 + jitter) * 48;
            }
            clock.on_external_pulse(sample as u64).unwrap();
        }
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!((119_000..=121_000).contains(&tempo), "tempo={tempo}");
    }

    #[test]
    fn fixed_point_phase_stays_within_one_sample_after_one_thousand_bars() {
        let mut clock = started_internal_clock(1);
        let start = 24_000_u64;
        let _ = clock.poll(start).unwrap();
        let target = start + 1_000 * 4 * 24_000;
        let mut target_event = None;
        for _ in 0..(STEPS_PER_BAR as usize * 1_001 + 1) {
            if let Some(event) = clock.poll(target).unwrap() {
                if event.bar == 1_000 && event.step == 0 {
                    target_event = Some(event);
                    break;
                }
            }
        }
        assert_eq!(
            clock.bar, 1_000,
            "bar={}, next_event={}",
            clock.bar, clock.next_event
        );
        let event = target_event.expect("the 1000th bar head should be emitted");
        assert_eq!(event.sample, target);
    }

    #[test]
    fn subdivisions_include_all_requested_integer_values() {
        for subdivisions in [3, 4, 5, 7, 9] {
            let mut clock = started_internal_clock(subdivisions);
            let start = 24_000_u64;
            let _ = clock.poll(start).unwrap();
            let events_per_bar = STEPS_PER_BAR * subdivisions;
            for index in 1..events_per_bar {
                let beat = index as u64 / (4 * subdivisions as u64);
                let within_beat = index as u64 % (4 * subdivisions as u64);
                let sample =
                    start + beat * 24_000 + within_beat * 24_000 / (4 * subdivisions as u64);
                let event = clock.poll(sample).unwrap().expect("event should be due");
                assert_eq!(event.step as u32, index / subdivisions);
                assert_eq!(event.subdivision, index % subdivisions);
            }
        }
    }

    #[test]
    fn subdivision_changes_take_effect_at_the_next_bar_head() {
        let mut clock = started_internal_clock(3);
        let start = 24_000_u64;
        let _ = clock.poll(start).unwrap();
        clock.set_subdivisions_per_step(5).unwrap();
        assert_eq!(clock.subdivisions_per_step(), 5);

        for sample in (start + 48..start + 96_000).step_by(48) {
            while clock.poll(sample).unwrap().is_some() {}
        }
        let next_bar = start + 96_000;
        let event = clock.poll(next_bar).unwrap().expect("bar head should fire");
        assert_eq!((event.bar, event.step, event.subdivision), (1, 0, 0));
        assert_eq!(clock.subdivisions_per_step, 5);
        assert_eq!(clock.next_event, 1);
        assert!(!clock.event_pending);
        let next_event = clock
            .poll(next_bar + 24_000 / 20)
            .unwrap()
            .expect("new subdivision should be active");
        assert_eq!((next_event.step, next_event.subdivision), (0, 1));
    }

    #[test]
    fn tap_tempo_converges_and_microtiming_offsets_samples() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        for sample in [100_u64, 24_100, 48_100, 72_100, 96_100] {
            clock.on_tap(sample).unwrap();
        }
        assert_eq!(clock.source(), ClockSource::Internal);
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));

        clock.set_microtiming_offset_samples(-7);
        let event = clock.poll(96_100).unwrap().expect("tap starts the bar");
        assert_eq!(event.sample, 96_093);
        clock.reset(120_100).unwrap();
        clock.set_microtiming_offset_samples(9);
        let event = clock
            .poll(120_109)
            .unwrap()
            .expect("reset returns to bar head");
        assert_eq!(event.sample, 120_109);
    }

    #[test]
    fn external_clock_takes_priority_and_stops_without_edges() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.on_tap(0).unwrap();
        clock.on_tap(24_000).unwrap();
        assert_eq!(clock.source(), ClockSource::Internal);

        clock.on_external_pulse(48_000).unwrap();
        assert_eq!(clock.source(), ClockSource::External);
        assert_eq!(
            clock.poll(48_000).unwrap().unwrap().step,
            0,
            "first external pulse anchors the bar"
        );
        clock.on_tap(60_000).unwrap();
        assert_eq!(clock.source(), ClockSource::External);
        clock.on_external_pulse(72_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let event = clock
            .poll(72_000)
            .unwrap()
            .expect("external beat should fire");
        assert_eq!(event.step, 4);

        clock.reset(80_000).unwrap();
        assert!(clock.poll(80_000).unwrap().is_none());
        clock.on_external_pulse(96_000).unwrap();
        let reset_event = clock
            .poll(96_000)
            .unwrap()
            .expect("next external beat should restart at the bar head");
        assert_eq!((reset_event.bar, reset_event.step), (0, 0));

        assert!(clock.poll(132_000).unwrap().is_none());
        assert_eq!(clock.source(), ClockSource::Stopped);
        assert!(!clock.is_running());
    }

    #[test]
    fn ppqn_defaults_to_four_and_accepts_only_supported_values() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        assert_eq!(clock.ppqn(), 4);
        for ppqn in PPQN_OPTIONS {
            clock.set_ppqn(ppqn).unwrap();
            assert_eq!(clock.ppqn(), ppqn);
        }
        assert_eq!(clock.set_ppqn(3), Err(ClockError::InvalidPpqn));
    }

    #[test]
    fn external_ppqn_counts_edges_as_fractional_beats() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.on_external_pulse(0).unwrap();
        assert_eq!(clock.poll(0).unwrap().unwrap().step, 0);

        for edge in 1..=4 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            let event = clock.poll(sample).unwrap().expect("step edge should fire");
            assert_eq!(event.step, (edge as u8).min(4));
        }
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
    }

    #[test]
    fn ppqn_change_takes_effect_at_the_next_bar_head() {
        let mut clock = started_internal_clock(1);
        let start = 24_000_u64;
        clock.poll(start).unwrap().expect("bar head should fire");
        clock.set_ppqn(8).unwrap();
        assert_eq!(clock.ppqn(), 8);
        assert_eq!(clock.ppqn, 4);

        let next_bar = start + 96_000;
        for sample in (start + 48..next_bar).step_by(48) {
            while clock.poll(sample).unwrap().is_some() {}
        }
        let event = clock
            .poll(next_bar)
            .unwrap()
            .expect("next bar head should fire");
        assert_eq!((event.bar, event.step), (1, 0));
        assert_eq!(clock.ppqn, 8);
        assert_eq!(clock.pending_ppqn, None);
    }

    #[test]
    fn poll_ahead_emits_events_before_their_grid_sample() {
        // 120 BPM at 48 kHz: quarter = 24,000 samples, step = 6,000.
        let mut clock = started_internal_clock(1);
        let start = 24_000_u64;
        let bar_head = clock
            .poll_ahead(start, start)
            .unwrap()
            .expect("bar head should fire");
        assert_eq!((bar_head.step, bar_head.sample), (0, start));

        // 480 samples (the maximum Pocket offset at this tempo) before the
        // step-1 grid time, a lookahead poll already emits step 1, while a
        // plain poll at the same instant does not.
        let now = start + 6_000 - 480;
        assert!(clock.poll(now).unwrap().is_none());
        let step1 = clock
            .poll_ahead(now, now + 480)
            .unwrap()
            .expect("lookahead should emit step 1 early");
        assert_eq!((step1.step, step1.sample), (1, start + 6_000));

        // Input edges timestamped at the current sample still work after
        // the phase has been advanced into the lookahead window: a tap
        // re-anchors the bar there instead of failing as time travel.
        clock.on_tap(now + 48).unwrap();
        let reanchored = clock
            .poll_ahead(now + 48, now + 48)
            .unwrap()
            .expect("tap should restart the bar");
        assert_eq!((reanchored.bar, reanchored.step), (0, 0));
        assert_eq!(reanchored.sample, now + 48);
    }

    #[test]
    fn poll_ahead_with_shrinking_horizon_does_not_go_backwards() {
        let mut clock = started_internal_clock(1);
        let start = 24_000_u64;
        let first = clock.poll_ahead(start, start + 12_000).unwrap().unwrap();
        assert_eq!(first.step, 0);
        // Horizon shrinks (tempo sped up): no error, no duplicate events.
        let mut steps = [0_u8; 8];
        let mut count = 0;
        for now in (start..start + 24_000).step_by(48) {
            while let Some(event) = clock.poll_ahead(now, now + 480).unwrap() {
                steps[count] = event.step;
                count += 1;
            }
        }
        assert_eq!(&steps[..count], &[1, 2, 3, 4]);
    }
}
