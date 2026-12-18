// SPDX-License-Identifier: GPL-3.0-or-later
pub fn upper_power_of_two(mut n: usize) -> usize {
    if n == 0 {
        return 0;
    }

    n -= 1;
    n |= n >> 1;
    n |= n >> 2;
    n |= n >> 4;
    n |= n >> 8;
    n |= n >> 16;
    n += 1;
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_f32_matches_clamp_for_valid_bounds() {
        for (x, min, max) in [
            (0.5, 0.0, 1.0),
            (-1.0, 0.0, 1.0),
            (2.0, 0.0, 1.0),
            (0.0, 0.0, 1.0),
            (1.0, 0.0, 1.0),
            (-0.0, 0.0, 1.0),
            (f32::INFINITY, 0.0, 1.0),
            (f32::NEG_INFINITY, -3.0, 3.0),
            (440.0, 30.0, 19_200.0),
        ] {
            assert_eq!(x.clamp_f32(min, max), x.clamp(min, max), "x={x}");
        }
        assert!(f32::NAN.clamp_f32(0.0, 1.0).is_nan());
    }

    #[test]
    fn rounding_as_expected() {
        assert_eq!(upper_power_of_two(0), 0);
        assert_eq!(upper_power_of_two(1), 1);
        assert_eq!(upper_power_of_two(3), 4);
        assert_eq!(upper_power_of_two(800), 1024);
    }
}

/// `f32::clamp` without the panic path.
///
/// `f32::clamp` panics on invalid bounds and formats the bounds with
/// `Debug` in that path, which pulls the whole `core::fmt` float
/// formatter (flt2dec/dragon/grisu, ~19 KiB) into the firmware image.
/// Every call site here uses constant, valid bounds, so the check buys
/// nothing. This is exactly `f32::clamp`'s arithmetic for valid bounds,
/// including NaN propagation: NaN comparisons are false, so NaN passes
/// through unchanged. Bounds must satisfy `min <= max` and be non-NaN;
/// violating that is a programming error this function does not check.
pub trait ClampF32 {
    fn clamp_f32(self, min: f32, max: f32) -> f32;
}

impl ClampF32 for f32 {
    #[inline]
    fn clamp_f32(self, min: f32, max: f32) -> f32 {
        if self < min {
            min
        } else if self > max {
            max
        } else {
            self
        }
    }
}
