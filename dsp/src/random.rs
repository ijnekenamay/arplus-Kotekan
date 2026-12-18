// SPDX-License-Identifier: GPL-3.0-or-later

/// Randomness source for excitation. Despite the historical
/// name, `normal()` returns a uniform value in [0, 1) — the
/// legacy Karplus code relies on that range, and percussion
/// converts to zero-mean itself (`bounded_normal`). Round-9
/// audit: host test doubles returned zero-mean values while
/// firmware returned [0, 1), so host renders did not match
/// hardware exciter distribution; the contract is now explicit
/// and test doubles follow it.
pub trait Random {
    fn normal(&mut self) -> f32;
}
