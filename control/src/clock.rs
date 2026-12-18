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
/// A tap arriving more than this long after the previous one starts a new
/// tap series instead of averaging with stale taps. The effective expiry
/// is the larger of this and 1.5 current periods, so slow tempos can
/// still be tapped.
const TAP_EXPIRY_SECONDS: u64 = 2;
/// Taps closer together than this are button bounce, not tempo (100 ms is
/// 600 BPM, above any musical tap tempo).
const TAP_MIN_INTERVAL_MS: u64 = 100;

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
    /// Events with grid sample before this are consumed silently.
    /// Set by a deferred tap commit so steps between the press edge
    /// and the commit (release) do not burst-emit in the past.
    event_floor_sample: u64,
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
            last_edge_sample: None,
            last_spacing: None,
            uncredited_edges: 0,
            suspect_overcredit: 0,
            microtiming_offset_samples: 0,
            event_pending: false,
            wait_for_external_beat: false,
            event_floor_sample: 0,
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

        if self.source == ClockSource::External {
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
                    self.uncredited_edges += 1;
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
            self.source = ClockSource::External;
            self.quarter_period_q32 = 0;
            self.last_tap_sample = None;
            self.external_pulse_count = 0;
            self.clear_ratio_trackers();
            self.reset_bar(sample);
            self.last_edge_sample = Some(sample);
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

    /// RESET-button taps establish or adjust the internal quarter-note
    /// tempo. Callers timestamp the press edge, not the release, so hold
    /// duration does not jitter the measurement.
    ///
    /// A tap after a long pause starts a new series: it is only recorded,
    /// leaving a running internal clock's tempo and phase untouched, and
    /// the next tap sets the tempo and restarts the bar.
    pub fn on_tap(&mut self, sample: u64) -> Result<(), ClockError> {
        self.on_tap_at(sample, sample)
    }

    /// Deferred tap commit: the press edge was at `press_sample`, but
    /// the caller only decided it was a tap (not a long-press) at
    /// `now`. The interval is measured press-to-press and the bar is
    /// anchored at the press edge, so grid phase is exact; steps whose
    /// grid time fell between press and commit are skipped instead of
    /// burst-emitting in the past. This lets the caller distinguish a
    /// tap from a settings/stop long-press without the long-press's
    /// initial press disturbing tempo or bar (batch 6.5 audit).
    pub fn on_tap_at(&mut self, press_sample: u64, now: u64) -> Result<(), ClockError> {
        self.check_time(now)?;
        self.last_observed_sample = Some(now);
        self.expire_external(now);
        if self.source == ClockSource::External {
            return Ok(());
        }
        let press_sample = press_sample.min(now);

        if let Some(last) = self.last_tap_sample {
            let gap = press_sample.saturating_sub(last);
            if gap < self.sample_rate as u64 * TAP_MIN_INTERVAL_MS / 1_000 {
                // Bounce: keep the series timing from the real tap.
                return Ok(());
            }
            let period_samples = self.quarter_period_q32 >> 32;
            let expiry = (self.sample_rate as u64 * TAP_EXPIRY_SECONDS)
                .max(period_samples + period_samples / 2);
            if gap <= expiry {
                self.observe_interval(gap)?;
                self.source = ClockSource::Internal;
                self.reset_bar(press_sample);
                self.event_pending = true;
                self.event_floor_sample = now;
                self.last_advanced_sample = Some(press_sample);
            }
            // A stale tap falls through and only re-arms the series; a
            // running internal clock keeps playing undisturbed.
        }
        self.last_tap_sample = Some(press_sample);
        Ok(())
    }

    /// Stop the internal clock. The tempo estimate is retained so a later
    /// tap series restarts near the previous tempo. External clock is not
    /// affected: its presence is run/stop, so the next edge would restart
    /// it anyway.
    pub fn stop_internal(&mut self) {
        if self.source != ClockSource::Internal {
            return;
        }
        self.source = ClockSource::Stopped;
        self.last_tap_sample = None;
        self.event_pending = false;
        self.next_event = 0;
        self.phase_q32 = 0;
    }

    /// Reset to a bar head without changing the selected clock source or tempo.
    pub fn reset(&mut self, sample: u64) -> Result<(), ClockError> {
        self.check_time(sample)?;
        self.last_observed_sample = Some(sample);
        self.clear_ratio_trackers();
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
        // Expiry is judged on observed time, not the lookahead horizon:
        // the horizon runs up to a grid delay into the future and must not
        // declare a stop before it has actually happened.
        self.expire_external(sample);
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
                if (event.sample as i64 - self.microtiming_offset_samples as i64)
                    < self.event_floor_sample as i64
                {
                    // Deferred tap commit: this beat head's grid time
                    // fell before the commit; skip it silently.
                    self.event_pending = false;
                    self.next_event = 1;
                    continue;
                }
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
            if (event.sample as i64 - self.microtiming_offset_samples as i64)
                < self.event_floor_sample as i64
            {
                self.next_event += 1;
                continue;
            }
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
        if self.source != ClockSource::External {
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
            self.source = ClockSource::Stopped;
            self.quarter_period_q32 = 0;
            self.last_external_sample = None;
            self.last_tap_sample = None;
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
        self.event_floor_sample = 0;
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
    fn tap_after_long_pause_starts_a_new_series() {
        let mut clock = started_internal_clock(1);
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let _ = clock.poll(24_000).unwrap();

        // One press minutes later (here 200,000 samples): it must not
        // average with the stale taps or reset the bar.
        clock.on_tap(224_000).unwrap();
        assert_eq!(clock.source(), ClockSource::Internal);
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        let mut last = None;
        while let Some(event) = clock.poll(224_000).unwrap() {
            last = Some(event);
        }
        let last = last.expect("internal clock kept playing");
        assert_eq!((last.bar, last.step), (2, 1));

        // The second tap of the new series sets the tempo and restarts
        // the bar.
        clock.on_tap(254_000).unwrap();
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!((110_000..120_000).contains(&tempo), "tempo={tempo}");
        let event = clock.poll(254_000).unwrap().expect("bar restarts");
        assert_eq!((event.bar, event.step, event.sample), (0, 0, 254_000));
    }

    #[test]
    fn deferred_tap_commit_anchors_bar_at_press_edge() {
        // Batch 6.5 audit: a press that becomes a long-press must not
        // count as a tap, so the caller commits on release with the
        // press-edge timestamp. Interval and grid phase come from the
        // press edge; steps between press and commit are skipped.
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.on_tap_at(0, 2_400).unwrap();
        clock.on_tap_at(24_000, 26_400).unwrap();
        assert_eq!(clock.source(), ClockSource::Internal);
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
        // Step 0's grid time (24,000) fell before the commit; the
        // first emitted event is step 1 on the press-anchored grid.
        assert!(clock.poll(26_400).unwrap().is_none());
        let event = clock.poll(30_000).unwrap().expect("step 1 should fire");
        assert_eq!((event.bar, event.step, event.sample), (0, 1, 30_000));
    }

    #[test]
    fn tap_bounce_does_not_disturb_the_series() {
        let mut clock = started_internal_clock(1);
        clock.on_tap(25_000).unwrap();
        clock.on_tap(48_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));
    }

    #[test]
    fn slow_tap_tempo_expiry_scales_with_period() {
        // 30 BPM: period 96,000 samples (2 s). A 130,000-sample gap is
        // over the fixed 2 s expiry but within 1.5 periods, so it still
        // counts as a tap in the same series.
        let mut clock = ClockEngine::new(48_000).unwrap();
        clock.on_tap(0).unwrap();
        clock.on_tap(96_000).unwrap();
        assert_eq!(clock.tempo_milli_bpm(), Some(30_000));
        clock.on_tap(226_000).unwrap();
        let tempo = clock.tempo_milli_bpm().unwrap();
        assert!(tempo < 30_000, "tempo={tempo}");
        let event = clock.poll(226_000).unwrap().expect("bar restarts");
        assert_eq!((event.bar, event.step), (0, 0));
    }

    #[test]
    fn stop_internal_stops_and_taps_restart() {
        let mut clock = started_internal_clock(1);
        let _ = clock.poll(24_000).unwrap();
        clock.stop_internal();
        assert_eq!(clock.source(), ClockSource::Stopped);
        assert!(!clock.is_running());
        assert!(clock.poll(48_000).unwrap().is_none());

        // A single tap only re-arms the series; the second restarts near
        // the retained tempo.
        clock.on_tap(96_000).unwrap();
        assert_eq!(clock.source(), ClockSource::Stopped);
        clock.on_tap(120_000).unwrap();
        assert_eq!(clock.source(), ClockSource::Internal);
        assert_eq!(clock.tempo_milli_bpm(), Some(120_000));

        // Stop does not fight an external clock.
        clock.on_external_pulse(144_000).unwrap();
        clock.stop_internal();
        assert_eq!(clock.source(), ClockSource::External);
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

        // A 1.5-interval gap (36,000 samples at 1 PPQN) must not declare a
        // stop: one missing pulse or a ritardando looks like this.
        let _ = clock.poll(132_000).unwrap();
        assert_eq!(clock.source(), ClockSource::External);
        assert!(clock.is_running());
        // A real stop is declared at 2.5 intervals (60,000 samples).
        assert!(clock.poll(156_000).unwrap().is_none());
        assert_eq!(clock.source(), ClockSource::Stopped);
        assert!(!clock.is_running());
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
        assert_eq!(clock.source(), ClockSource::External);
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
        assert_eq!(clock.source(), ClockSource::External);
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
