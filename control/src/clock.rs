// SPDX-License-Identifier: GPL-3.0-or-later
//! Sample-accurate phase and tempo logic for the groovebox clock.
//! Input edges are observed by the 1 kHz control loop and timestamped in samples.
//!
//! The sequencer is click-driven only (owner decision 2026-12-18): there
//! is no tap tempo and no internal clock. Without external pulses on the
//! TRIGGER input nothing runs; clock presence is run/stop (spec 3.3).

pub const CONTROL_TICK_HZ: u32 = 1_000;
pub const STEPS_PER_BAR: u32 = 16;
pub const PPQN_OPTIONS: [u8; 5] = [1, 2, 4, 8, 24];

const Q32_ONE: u64 = 1_u64 << 32;
const BEATS_PER_BAR: u8 = 4;
const STEPS_PER_BEAT: u64 = 4;
const MAX_INTERVAL_SAMPLES: u64 = u32::MAX as u64 / 4;
const SMOOTHING_SHIFT: u32 = 2;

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
    /// A click pulse has been seen and the stop timeout has not expired.
    /// This is the only run state: no click, no sequencer.
    click_present: bool,
    quarter_period_q32: u64,
    last_external_sample: Option<u64>,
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
    /// Sustained tempo-ratio change detection (batch 6.5): the last
    /// raw external edge (accepted or rejected) and the spacing before
    /// it. Two consecutive consistent spacings that disagree with the
    /// predicted interval are a tempo change, not a missing/double
    /// pulse. `uncredited_edges` counts rejected edges since the last
    /// accepted one and `suspect_overcredit` the extra pulses credited
    /// by a missing-pulse classification, so the re-anchor can keep
    /// the pulse count exact.
    last_edge_sample: Option<u64>,
    last_spacing: Option<u64>,
    uncredited_edges: u64,
    suspect_overcredit: u64,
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
            click_present: false,
            quarter_period_q32: 0,
            last_external_sample: None,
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
            last_edge_sample: None,
            last_spacing: None,
            uncredited_edges: 0,
            suspect_overcredit: 0,
            microtiming_offset_samples: 0,
            event_pending: false,
            wait_for_external_beat: false,
        })
    }

    pub fn is_running(&self) -> bool {
        self.click_present && self.quarter_period_q32 != 0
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
    ///
    /// Robustness guards: an edge arriving sooner than half the predicted
    /// pulse interval (or within two control ticks of the previous accepted
    /// edge) is a double edge / bounce and is ignored entirely. An edge
    /// arriving after roughly two predicted intervals means one pulse was
    /// dropped: the position advances by two pulses and the tempo estimate
    /// observes half the gap, so a single missing pulse neither shifts the
    /// bar position nor collapses the tempo estimate.
    ///
    /// Sustained ratio changes are distinguished from single anomalies
    /// by consistency: two consecutive edge spacings that agree with
    /// each other (within 20%) but disagree with the predicted interval
    /// (ratio outside 0.75..=1.5) re-anchor the tempo estimate to the
    /// new spacing immediately, with the pulse count kept exact. This
    /// covers instant halving/doubling and clock-divider switches,
    /// which the single-anomaly guards alone misread forever (halving
    /// as repeated missing pulses, >2x speedup as double edges).
    pub fn on_external_pulse(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.expire_external(sample);

        if self.click_present {
            if let Some(last) = self.last_external_sample {
                let spacing = sample - self.last_edge_sample.unwrap_or(last);
                if !self.wait_for_external_beat
                    && self.quarter_period_q32 != 0
                    && self.is_sustained_ratio_change(spacing)
                {
                    let quarter_interval = spacing
                        .checked_mul(self.ppqn as u64)
                        .ok_or(ClockError::InvalidInterval)?;
                    if quarter_interval == 0 || quarter_interval > MAX_INTERVAL_SAMPLES {
                        return Err(ClockError::InvalidInterval);
                    }
                    self.quarter_period_q32 = quarter_interval << 32;
                    let advance =
                        (self.uncredited_edges + 1).saturating_sub(self.suspect_overcredit);
                    self.uncredited_edges = 0;
                    self.suspect_overcredit = 0;
                    self.advance_external_position(sample, advance, true)?;
                    self.last_external_sample = Some(sample);
                    self.last_edge_sample = Some(sample);
                    self.last_spacing = Some(spacing);
                    self.last_advanced_sample = Some(sample);
                    return Ok(());
                }
                let interval = sample - last;
                let Some(pulses) = self.classify_external_interval(interval) else {
                    // Double edge: leave position, tempo, and the
                    // last-accepted timestamp untouched so the next real
                    // edge is still measured against the previous real
                    // one. The raw edge is still recorded: a train of
                    // consistent "double edges" is a tempo speedup.
                    self.uncredited_edges = (self.uncredited_edges + 1).min(64);
                    self.last_edge_sample = Some(sample);
                    self.last_spacing = Some(spacing);
                    return Ok(());
                };
                let quarter_interval = interval
                    .checked_mul(self.ppqn as u64)
                    .ok_or(ClockError::InvalidInterval)?
                    / pulses;
                self.observe_interval(quarter_interval)?;
                self.suspect_overcredit = pulses - 1;
                self.uncredited_edges = 0;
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
                    self.advance_external_position(sample, pulses, false)?;
                }
                self.last_edge_sample = Some(sample);
                self.last_spacing = Some(spacing);
            }
        } else {
            self.quarter_period_q32 = 0;
            self.external_pulse_count = 0;
            self.clear_ratio_trackers();
            self.reset_bar(sample);
            self.last_edge_sample = Some(sample);
        }

        self.click_present = true;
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

    /// Two consecutive consistent spacings outside the predicted
    /// interval's 0.75..=1.5 band: a sustained tempo-ratio change.
    /// Single missing/double pulses produce one anomalous spacing
    /// followed by a normal one, so they never satisfy this.
    fn is_sustained_ratio_change(&self, spacing: u64) -> bool {
        let Some(previous) = self.last_spacing else {
            return false;
        };
        let bounce_floor = (self.sample_rate / CONTROL_TICK_HZ * 2) as u64;
        if spacing < bounce_floor || previous < bounce_floor {
            return false;
        }
        // Consistent within 20%: 0.8 <= spacing/previous <= 1.2.
        if spacing.saturating_mul(5) < previous.saturating_mul(4)
            || spacing.saturating_mul(5) > previous.saturating_mul(6)
        {
            return false;
        }
        let predicted = ((self.quarter_period_q32 >> 32) / self.ppqn as u64).max(1);
        spacing.saturating_mul(4) < predicted.saturating_mul(3)
            || spacing.saturating_mul(2) > predicted.saturating_mul(3)
    }

    fn clear_ratio_trackers(&mut self) {
        self.last_edge_sample = None;
        self.last_spacing = None;
        self.uncredited_edges = 0;
        self.suspect_overcredit = 0;
    }

    /// Reset to a bar head (RESET button / RS/NX jack, spec 3.3). While
    /// the click is running, the next pulse becomes the bar head, so the
    /// reset lands exactly on the external grid; steps between the reset
    /// and that pulse are not emitted. Without a click this only zeroes
    /// the position, which the first pulse would do anyway.
    pub fn reset(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.clear_ratio_trackers();
        self.reset_bar(sample);
        self.last_advanced_sample = Some(sample);
        self.wait_for_external_beat = self.click_present;
        self.event_pending = false;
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
    /// arrives. Input edges (`on_external_pulse`, `reset`) are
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
        // Expiry is judged on observed time, not the lookahead horizon:
        // the horizon runs up to a grid delay into the future and must not
        // declare a stop before it has actually happened.
        self.expire_external(sample);
        self.advance_phase(horizon)?;
        if self.last_advanced_sample.is_none_or(|last| horizon > last) {
            self.last_advanced_sample = Some(horizon);
        }

        if !self.click_present || self.wait_for_external_beat {
            return Ok(None);
        }

        let events_per_beat = STEPS_PER_BEAT * self.subdivisions_per_step as u64;
        if self.event_pending {
            let event = self.event_at(0)?;
            if event.sample <= horizon {
                self.event_pending = false;
                self.next_event = 1;
                return Ok(Some(event));
            }
            return Ok(None);
        }

        if self.quarter_period_q32 == 0 || self.next_event >= events_per_beat {
            // Beat boundaries come only from click pulses: without the
            // next pulse the sequencer stalls at the beat end instead
            // of free-running.
            return Ok(None);
        }

        let event = self.event_at(self.next_event)?;
        if event.sample > horizon {
            return Ok(None);
        }
        self.next_event += 1;
        Ok(Some(event))
    }

    fn check_time(&self, sample: u64) -> Result<(), ClockError> {
        if self.last_observed_sample.is_some_and(|last| sample < last) {
            return Err(ClockError::TimeWentBackwards);
        }
        Ok(())
    }

    /// How many predicted pulse intervals an external gap represents, or
    /// `None` for a double edge that should be ignored. Without a tempo
    /// estimate yet, only the absolute bounce floor (two control ticks)
    /// applies.
    fn classify_external_interval(&self, interval: u64) -> Option<u64> {
        if interval < (self.sample_rate / CONTROL_TICK_HZ * 2) as u64 {
            return None;
        }
        if self.quarter_period_q32 == 0 {
            return Some(1);
        }
        // Whole-sample prediction is plenty for ratio thresholds.
        let predicted = ((self.quarter_period_q32 >> 32) / self.ppqn as u64).max(1);
        if interval.saturating_mul(2) < predicted {
            return None;
        }
        // Round to the nearest whole number of pulse intervals: a gap of
        // 1.5-2.5 predicted intervals is one missing pulse, while a
        // gradual ritardando (each gap only slightly longer than the last)
        // stays at one pulse and is tracked by the tempo estimate. The
        // stop timeout bounds this to 1 or 2 in practice; the clamp only
        // guards against a stale estimate.
        let pulses = (interval + predicted / 2) / predicted;
        Some(pulses.clamp(1, 64))
    }

    /// Advance the bar position by `pulses` accepted external pulses.
    /// With `anchor`, the beat start is re-anchored at `sample` even
    /// mid-beat (tempo-ratio re-anchor, where the grid itself moved);
    /// without it, mid-beat pulses only resync the phase so event
    /// times do not jitter with edge timing.
    fn advance_external_position(
        &mut self,
        sample: u64,
        pulses: u64,
        anchor: bool,
    ) -> Result<(), ClockError> {
        let total = self.external_pulse_count as u64 + pulses;
        let beats = total / self.ppqn as u64;
        let remainder = (total % self.ppqn as u64) as u8;
        self.external_pulse_count = remainder;
        // quarter_period * remainder / ppqn, split to stay in u64
        // (remainder < ppqn, so the first term is below quarter_period).
        let remainder_q32 = self.quarter_period_q32 / self.ppqn as u64 * remainder as u64
            + self.quarter_period_q32 % self.ppqn as u64 * remainder as u64 / self.ppqn as u64;
        if beats == 0 && !anchor {
            self.phase_q32 = remainder_q32;
            return Ok(());
        }
        for _ in 0..beats {
            self.advance_beat()?;
        }
        // When a missing pulse is being compensated, the beat started
        // before this edge: backdate the beat start by the remainder
        // pulses and skip events whose grid time is already past, so the
        // recovery does not flam late steps. With remainder 0 this is the
        // ordinary beat-boundary anchor at `sample`.
        let remainder_whole = remainder_q32 >> 32;
        let remainder_fraction = remainder_q32 as u32;
        if remainder_fraction == 0 {
            self.beat_start_sample = sample.saturating_sub(remainder_whole);
            self.beat_start_fraction = 0;
        } else {
            self.beat_start_sample = sample.saturating_sub(remainder_whole + 1);
            self.beat_start_fraction = remainder_fraction.wrapping_neg();
        }
        self.phase_q32 = remainder_q32;
        let events_per_beat = STEPS_PER_BEAT * self.subdivisions_per_step as u64;
        let next_event = (remainder as u64 * events_per_beat).div_ceil(self.ppqn as u64);
        if beats == 0 {
            // Mid-beat re-anchor: never re-emit an event already sent
            // into the lookahead window, and skip a beat head whose
            // grid time is already past.
            self.next_event = self.next_event.max(next_event);
            if next_event > 0 {
                self.event_pending = false;
            }
        } else {
            self.next_event = next_event;
            self.event_pending = next_event == 0;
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
        if !self.click_present {
            return;
        }
        let Some(last) = self.last_external_sample else {
            return;
        };
        let timeout = if self.quarter_period_q32 == 0 {
            // No interval measured yet: wait long enough for a slow first
            // interval (3 s covers 1 PPQN down to just above 20 BPM)
            // before giving up on the external clock.
            self.sample_rate as u64 * 3
        } else {
            // 2.5 pulse intervals: one missing pulse (a 2-interval gap)
            // plus ritardando margin must not declare a stop, while a
            // real stop is still declared promptly. The next edge after a
            // stop restarts at the bar head; clock presence is run/stop.
            ((self.quarter_period_q32 >> 32) * 5 / (2 * self.ppqn as u64))
                .max((self.sample_rate / CONTROL_TICK_HZ * 2) as u64)
        };
        if sample.saturating_sub(last) >= timeout {
            self.click_present = false;
            self.quarter_period_q32 = 0;
            self.last_external_sample = None;
            self.clear_ratio_trackers();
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
            // Predicted interval rescales; old spacings are not
            // comparable for ratio-change detection.
            self.last_spacing = None;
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
                self.last_spacing = None;
            }
        } else {
            self.beat_in_bar += 1;
        }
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

    /// Click at 120 BPM / 1 PPQN (pulse every 24,000 samples), pulses
    /// at 0 (bar head) and 24,000 (beat 1) with steps 0-4 drained, so
    /// the tempo estimate is established. Next pulse due at 48,000.
    fn started_click_clock(subdivisions: u32) -> ClockEngine {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.set_subdivisions_per_step(subdivisions).unwrap();
        clock.on_external_pulse(0).unwrap();
        clock.on_external_pulse(24_000).unwrap();
        while clock.poll(24_000).unwrap().is_some() {}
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
    fn no_click_no_steps() {
        // Batch 6.6: tap tempo and the internal clock are gone. Without
        // click pulses the sequencer never issues steps, however long
        // it is polled, and reset alone does not start it.
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        assert!(!clock.is_running());
        assert_eq!(clock.tempo_milli_bpm(), None);
        for sample in (0..480_000).step_by(48) {
            assert!(clock.poll(sample).unwrap().is_none());
        }
        clock.reset(480_000).unwrap();
        assert!(clock.poll(480_000).unwrap().is_none());
        assert!(!clock.is_running());

        // The first click pulse anchors the bar head; the second
        // establishes the tempo and the beat continues.
        clock.on_external_pulse(528_000).unwrap();
        let event = clock.poll(528_000).unwrap().expect("bar head should fire");
        assert_eq!((event.bar, event.step, event.sample), (0, 0, 528_000));
        clock.on_external_pulse(552_000).unwrap();
        assert!(clock.is_running());
        // Interpolation steps 1-3 drain first, then step 4 on the pulse.
        let mut last = None;
        while let Some(event) = clock.poll(552_000).unwrap() {
            last = Some(event);
        }
        let event = last.expect("step 4 should fire");
        assert_eq!((event.step, event.sample), (4, 552_000));
    }

    #[test]
    fn fixed_point_phase_stays_within_one_sample_after_one_thousand_bars() {
        let mut clock = started_click_clock(1);
        let mut target_event = None;
        for beat in 2..=4_000_u64 {
            let sample = beat * 24_000;
            clock.on_external_pulse(sample).unwrap();
            while let Some(event) = clock.poll(sample).unwrap() {
                if event.bar == 1_000 && event.step == 0 {
                    target_event = Some(event);
                }
            }
        }
        assert_eq!(clock.bar, 1_000, "bar={}", clock.bar);
        let event = target_event.expect("the 1000th bar head should be emitted");
        assert_eq!(event.sample, 1_000 * 96_000);
    }

    #[test]
    fn subdivisions_include_all_requested_integer_values() {
        for subdivisions in [3, 4, 5, 7, 9] {
            let mut clock = started_click_clock(subdivisions);
            // Helper drained beat 0; run from beat 1 through the bar head.
            let first = 4 * subdivisions;
            let events_per_bar = STEPS_PER_BAR * subdivisions;
            for index in first + 1..first + events_per_bar {
                let beat = index as u64 / (4 * subdivisions as u64);
                let within_beat = index as u64 % (4 * subdivisions as u64);
                let sample = beat * 24_000 + within_beat * 24_000 / (4 * subdivisions as u64);
                if within_beat == 0 && beat > 1 {
                    clock.on_external_pulse(sample).unwrap();
                }
                let event = clock.poll(sample).unwrap().expect("event should be due");
                assert_eq!(event.step as u32, (index / subdivisions) % STEPS_PER_BAR);
                assert_eq!(event.subdivision, index % subdivisions);
            }
        }
    }

    #[test]
    fn subdivision_changes_take_effect_at_the_next_bar_head() {
        let mut clock = started_click_clock(3);
        clock.set_subdivisions_per_step(5).unwrap();
        assert_eq!(clock.subdivisions_per_step(), 5);

        for beat in 2..4_u64 {
            let sample = beat * 24_000;
            clock.on_external_pulse(sample).unwrap();
            while clock.poll(sample).unwrap().is_some() {}
        }
        clock.on_external_pulse(96_000).unwrap();
        let event = clock.poll(96_000).unwrap().expect("bar head should fire");
        assert_eq!((event.bar, event.step, event.subdivision), (1, 0, 0));
        assert_eq!(clock.subdivisions_per_step, 5);
        assert_eq!(clock.next_event, 1);
        assert!(!clock.event_pending);
        let next_event = clock
            .poll(96_000 + 24_000 / 20)
            .unwrap()
            .expect("new subdivision should be active");
        assert_eq!((next_event.step, next_event.subdivision), (0, 1));
    }

    #[test]
    fn microtiming_offsets_event_samples() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.set_microtiming_offset_samples(-7);
        clock.on_external_pulse(96_100).unwrap();
        let event = clock.poll(96_100).unwrap().expect("first pulse anchors");
        assert_eq!(event.sample, 96_093);
        clock.on_external_pulse(120_100).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));

        // Reset while running: nothing emits until the next pulse,
        // which becomes the bar head on the external grid.
        clock.reset(130_000).unwrap();
        clock.set_microtiming_offset_samples(9);
        assert!(clock.poll(130_000).unwrap().is_none());
        clock.on_external_pulse(144_100).unwrap();
        let event = clock
            .poll(144_109)
            .unwrap()
            .expect("next pulse restarts at the bar head");
        assert_eq!((event.bar, event.step, event.sample), (0, 0, 144_109));
    }

    #[test]
    fn click_starts_and_stops_without_edges() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();

        clock.on_external_pulse(48_000).unwrap();
        assert_eq!(
            clock.poll(48_000).unwrap().unwrap().step,
            0,
            "first click pulse anchors the bar"
        );
        clock.on_external_pulse(72_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let event = clock.poll(72_000).unwrap().expect("click beat should fire");
        assert_eq!(event.step, 4);

        clock.reset(80_000).unwrap();
        assert!(clock.poll(80_000).unwrap().is_none());
        clock.on_external_pulse(96_000).unwrap();
        let reset_event = clock
            .poll(96_000)
            .unwrap()
            .expect("next click beat should restart at the bar head");
        assert_eq!((reset_event.bar, reset_event.step), (0, 0));

        // A 1.5-interval gap (36,000 samples at 1 PPQN) must not declare a
        // stop: one missing pulse or a ritardando looks like this.
        let _ = clock.poll(132_000).unwrap();
        assert!(clock.is_running());
        // A real stop is declared at 2.5 intervals (60,000 samples):
        // clock presence is run/stop, and nothing free-runs afterwards.
        assert!(clock.poll(156_000).unwrap().is_none());
        assert!(!clock.is_running());
        assert!(clock.poll(480_000).unwrap().is_none());
    }

    #[test]
    fn external_double_edges_are_ignored() {
        // Default 4 PPQN, 120 BPM at 48 kHz: pulse every 6,000 samples.
        let mut clock = ClockEngine::new(48_000).unwrap();
        for edge in 0..=4 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            let event = clock.poll(sample).unwrap().expect("step edge should fire");
            assert_eq!(event.step, edge as u8);
        }
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));

        // Bounce 500 samples after the beat edge, and another inside the
        // two-tick floor: neither moves the position or the tempo.
        clock.on_external_pulse(24_500).unwrap();
        clock.on_external_pulse(24_550).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        assert!(clock.poll(24_550).unwrap().is_none());

        // The next real edge is measured against the last real one.
        clock.on_external_pulse(30_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let event = clock.poll(30_000).unwrap().expect("step 5 should fire");
        assert_eq!((event.step, event.sample), (5, 30_000));
    }

    #[test]
    fn external_missing_pulse_preserves_position_and_tempo() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        for edge in 0..=4 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            let _ = clock.poll(sample).unwrap();
        }
        // The 30,000 pulse is dropped; interpolation still emits step 5.
        let event = clock.poll(30_000).unwrap().expect("step 5 interpolates");
        assert_eq!((event.step, event.sample), (5, 30_000));

        clock.on_external_pulse(36_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let event = clock.poll(36_000).unwrap().expect("step 6 should fire");
        assert_eq!((event.step, event.sample), (6, 36_000));

        clock.on_external_pulse(42_000).unwrap();
        let event = clock.poll(42_000).unwrap().expect("step 7 should fire");
        assert_eq!(event.step, 7);
        clock.on_external_pulse(48_000).unwrap();
        let event = clock.poll(48_000).unwrap().expect("step 8 should fire");
        assert_eq!((event.step, event.sample), (8, 48_000));
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
    }

    #[test]
    fn external_missing_beat_pulse_skips_past_events() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        for edge in 0..=3 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            let _ = clock.poll(sample).unwrap();
        }
        // The beat-boundary pulse at 24,000 is dropped. Recovery at
        // 30,000 lands on step 5; step 4 is skipped rather than flammed
        // late, and the bar position is preserved.
        clock.on_external_pulse(30_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let event = clock.poll(30_000).unwrap().expect("step 5 should fire");
        assert_eq!((event.step, event.sample), (5, 30_000));
        clock.on_external_pulse(36_000).unwrap();
        let event = clock.poll(36_000).unwrap().expect("step 6 should fire");
        assert_eq!(event.step, 6);
    }

    #[test]
    fn external_ritardando_is_tracked_not_treated_as_missing() {
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.on_external_pulse(0).unwrap();
        let _ = clock.poll(0).unwrap();
        clock.on_external_pulse(24_000).unwrap();
        let event = clock.poll(24_000).unwrap().expect("beat 1 should fire");
        assert_eq!(event.step, 4);

        // One interval 1.4x longer: a slowdown, not a missing pulse. The
        // position advances by one beat and the tempo estimate follows.
        clock.on_external_pulse(57_600).unwrap();
        assert!(clock.is_running());
        let event = clock.poll(57_600).unwrap().expect("beat 2 should fire");
        assert_eq!(event.step, 8);
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!((100_000..120_000).contains(&tempo), "tempo={tempo}");
    }

    #[test]
    fn external_slow_first_interval_still_starts() {
        // 1 PPQN at 30 BPM: the first interval is 2 s, longer than the
        // old 1 s first-pulse timeout.
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.set_ppqn(1).unwrap();
        clock.on_external_pulse(0).unwrap();
        let _ = clock.poll(0).unwrap();
        clock.on_external_pulse(96_000).unwrap();
        assert!(clock.is_running());
        assert_eq!(clock.tempo_milli_bpm(), Some(30_000));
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
        // 4 PPQN, pulse every 6,000 samples; change to 8 mid-bar.
        let mut clock = ClockEngine::new(48_000).unwrap();
        for edge in 0..=1 {
            clock.on_external_pulse(edge * 6_000).unwrap();
            let _ = clock.poll(edge * 6_000).unwrap();
        }
        clock.set_ppqn(8).unwrap();
        assert_eq!(clock.ppqn(), 8);
        assert_eq!(clock.ppqn, 4);

        for edge in 2..16 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            while clock.poll(sample).unwrap().is_some() {}
        }
        clock.on_external_pulse(96_000).unwrap();
        let event = clock
            .poll(96_000)
            .unwrap()
            .expect("next bar head should fire");
        assert_eq!((event.bar, event.step), (1, 0));
        assert_eq!(clock.ppqn, 8);
        assert_eq!(clock.pending_ppqn, None);
    }

    #[test]
    fn poll_ahead_emits_events_before_their_grid_sample() {
        // 120 BPM at 48 kHz, 1 PPQN: quarter = 24,000 samples,
        // step = 6,000. Helper drained steps 0-4; next pulse at 48,000.
        let mut clock = started_click_clock(1);
        clock.on_external_pulse(48_000).unwrap();
        let mut beat = None;
        while let Some(event) = clock.poll_ahead(48_000, 48_000).unwrap() {
            beat = Some(event);
        }
        let beat = beat.expect("beat should fire");
        assert_eq!((beat.step, beat.sample), (8, 48_000));

        // 480 samples (the maximum Pocket offset at this tempo) before the
        // step-9 grid time, a lookahead poll already emits step 9, while a
        // plain poll at the same instant does not.
        let now = 54_000 - 480;
        assert!(clock.poll(now).unwrap().is_none());
        let step9 = clock
            .poll_ahead(now, now + 480)
            .unwrap()
            .expect("lookahead should emit step 9 early");
        assert_eq!((step9.step, step9.sample), (9, 54_000));

        // Input edges timestamped at the current sample still work after
        // the phase has been advanced into the lookahead window: reset
        // plus the next pulse re-anchors the bar instead of failing as
        // time travel.
        clock.reset(now + 48).unwrap();
        assert!(clock.poll_ahead(now + 48, now + 48).unwrap().is_none());
        clock.on_external_pulse(72_000).unwrap();
        let reanchored = clock
            .poll_ahead(72_000, 72_000)
            .unwrap()
            .expect("next pulse should restart the bar");
        assert_eq!((reanchored.bar, reanchored.step), (0, 0));
        assert_eq!(reanchored.sample, 72_000);
    }

    /// External clock at 120 BPM / 4 PPQN (pulse every 6,000 samples),
    /// run to step 8 at sample 48,000, draining events along the way.
    fn started_external_clock() -> (ClockEngine, [u8; 32], usize) {
        let mut clock = ClockEngine::new(48_000).unwrap();
        let mut steps = [0_u8; 32];
        let mut count = 0;
        for edge in 0..=8 {
            let sample = edge * 6_000;
            clock.on_external_pulse(sample).unwrap();
            while let Some(event) = clock.poll(sample).unwrap() {
                steps[count] = event.step;
                count += 1;
            }
        }
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        (clock, steps, count)
    }

    fn drain_steps(
        clock: &mut ClockEngine,
        sample: u64,
        steps: &mut [u8; 32],
        count: &mut usize,
    ) -> Option<ClockEvent> {
        let mut last = None;
        while let Some(event) = clock.poll(sample).unwrap() {
            steps[*count] = event.step;
            *count += 1;
            last = Some(event);
        }
        last
    }

    #[test]
    fn external_instant_halving_reanchors_within_two_pulses() {
        // Batch 6.5 audit: instant halving was classified as a missing
        // pulse on every gap, so the sequencer ran at the old tempo
        // forever. Two consistent 12,000-sample spacings must snap the
        // estimate to 60 BPM with the pulse count exact.
        let (mut clock, mut steps, mut count) = started_external_clock();
        clock.on_external_pulse(60_000).unwrap();
        drain_steps(&mut clock, 60_000, &mut steps, &mut count);
        clock.on_external_pulse(72_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(60_000));
        drain_steps(&mut clock, 72_000, &mut steps, &mut count);
        clock.on_external_pulse(84_000).unwrap();
        let event = drain_steps(&mut clock, 84_000, &mut steps, &mut count)
            .expect("step 11 should fire on the new grid");
        assert_eq!((event.step, event.sample), (11, 84_000));
        assert_eq!(clock.tempo_milli_bpm(), Some(60_000));
        // No duplicated or skipped steps through the transition.
        assert_eq!(&steps[..count], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
    }

    #[test]
    fn external_instant_doubling_reanchors_within_two_pulses() {
        let (mut clock, mut steps, mut count) = started_external_clock();
        clock.on_external_pulse(51_000).unwrap();
        drain_steps(&mut clock, 51_000, &mut steps, &mut count);
        clock.on_external_pulse(54_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(240_000));
        let event = drain_steps(&mut clock, 54_000, &mut steps, &mut count)
            .expect("step 10 should fire on the new grid");
        assert_eq!((event.step, event.sample), (10, 54_000));
        clock.on_external_pulse(57_000).unwrap();
        let event =
            drain_steps(&mut clock, 57_000, &mut steps, &mut count).expect("step 11 should fire");
        assert_eq!((event.step, event.sample), (11, 57_000));
        // Step 9's new-grid time (51,000) was already past when the
        // ratio was confirmed; it is skipped, never duplicated.
        assert_eq!(&steps[..count], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11]);
    }

    #[test]
    fn external_speedup_beyond_double_reanchors_within_two_pulses() {
        // 2.1x jump (6,000 -> 2,857 samples/pulse): the first edge is
        // rejected as a double edge, the second consistent spacing
        // re-anchors. Previously this stuck near half speed for ~42
        // pulses with the position ~21 pulses behind.
        let (mut clock, mut steps, mut count) = started_external_clock();
        clock.on_external_pulse(50_857).unwrap();
        drain_steps(&mut clock, 50_857, &mut steps, &mut count);
        clock.on_external_pulse(53_714).unwrap();
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!((250_000..=253_000).contains(&tempo), "tempo={tempo}");
        let event = drain_steps(&mut clock, 53_714, &mut steps, &mut count)
            .expect("step 10 should fire on the new grid");
        assert_eq!((event.step, event.sample), (10, 53_714));
        assert_eq!(&steps[..count], &[0, 1, 2, 3, 4, 5, 6, 7, 8, 10]);
    }

    #[test]
    fn external_tripling_reanchors_within_two_pulses() {
        // 120 -> 360 BPM (clock-divider switch): spacing 2,000.
        let (mut clock, mut steps, mut count) = started_external_clock();
        clock.on_external_pulse(50_000).unwrap();
        drain_steps(&mut clock, 50_000, &mut steps, &mut count);
        clock.on_external_pulse(52_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(360_000));
        let event = drain_steps(&mut clock, 52_000, &mut steps, &mut count)
            .expect("step 10 should fire on the new grid");
        assert_eq!((event.step, event.sample), (10, 52_000));
        clock.on_external_pulse(54_000).unwrap();
        let event =
            drain_steps(&mut clock, 54_000, &mut steps, &mut count).expect("step 11 should fire");
        assert_eq!((event.step, event.sample), (11, 54_000));
    }

    #[test]
    fn poll_ahead_with_shrinking_horizon_does_not_go_backwards() {
        let mut clock = started_click_clock(1);
        let first = clock.poll_ahead(24_000, 36_000).unwrap().unwrap();
        assert_eq!(first.step, 5);
        // Horizon shrinks (tempo sped up): no error, no duplicate events.
        // Steps 6-7 interpolate within the beat; step 8 comes with the
        // next pulse at 48,000.
        let mut steps = [0_u8; 8];
        let mut count = 0;
        for now in (24_000..48_000).step_by(48) {
            while let Some(event) = clock.poll_ahead(now, now + 480).unwrap() {
                steps[count] = event.step;
                count += 1;
            }
        }
        assert_eq!(&steps[..count], &[6, 7]);
        clock.on_external_pulse(48_000).unwrap();
        let mut last = None;
        while let Some(event) = clock.poll(48_000).unwrap() {
            last = Some(event);
        }
        assert_eq!(last.expect("step 8 should fire").step, 8);
    }
}
