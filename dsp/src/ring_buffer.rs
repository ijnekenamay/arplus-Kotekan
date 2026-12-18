// SPDX-License-Identifier: GPL-3.0-or-later
//! Write to and read from a ring buffer, keeping data in a static slice.

use core::fmt;
use core::ptr;
use core::sync::atomic;

use crate::math;
use crate::memory_manager::MemoryManager;

pub struct RingBuffer {
    buffer: &'static mut [f32],
    mask: usize,
    write_index: usize,
}

impl fmt::Debug for RingBuffer {
    fn fmt(&self, fmt: &mut fmt::Formatter) -> fmt::Result {
        write!(fmt, "RingBuffer(write_index: {})", self.write_index,)
    }
}

impl defmt::Format for RingBuffer {
    fn format(&self, fmt: defmt::Formatter) {
        defmt::write!(fmt, "RingBuffer(write_index: {})", self.write_index,);
    }
}

impl From<&'static mut [f32]> for RingBuffer {
    fn from(buffer: &'static mut [f32]) -> Self {
        assert!(is_power_of_2(buffer.len()));
        let mask = buffer.len() - 1;
        Self {
            buffer,
            mask,
            write_index: 0,
        }
    }
}

impl RingBuffer {
    pub fn new_from_memory_manager(memory_manager: &mut MemoryManager, size: usize) -> Self {
        let slice = memory_manager
            .allocate(math::upper_power_of_two(size))
            .unwrap();
        RingBuffer::from(slice)
    }

    pub fn write(&mut self, value: f32) {
        self.write_index = (self.write_index + 1) & self.mask;
        self.buffer[self.write_index] = value;
    }

    pub fn peek(&self, relative_index: usize) -> f32 {
        let index = self.write_index.wrapping_sub(relative_index) & self.mask;
        self.buffer[index]
    }

    pub fn peek_interpolated(&self, relative_index: f32) -> f32 {
        // Fast path for the audio hot loop: delay positions are
        // always positive, and three libm calls per voice per
        // sample (floor/ceil/modf) were a measurable ISR cost.
        if relative_index >= 0.0 && relative_index.is_finite() {
            let index_a = relative_index as usize;
            let fract = relative_index - index_a as f32;
            let a = self.peek(index_a);
            if fract == 0.0 {
                return a;
            }
            let b = self.peek(index_a + 1);
            return a + (b - a) * fract;
        }
        let index_a = libm::floorf(relative_index) as usize;
        let a = self.peek(index_a);

        let index_b = libm::ceilf(relative_index) as usize;
        let b = self.peek(index_b);

        let diff = b - a;
        let root = if relative_index < 0.0 { b } else { a };

        let fract = libm::modff(relative_index).0;
        root + diff * fract
    }

    pub fn peek_interpolated_with_fraction(&self, integer_index: usize, fraction: f32) -> f32 {
        let a = self.peek(integer_index);
        let b = self.peek(integer_index + 1);
        a + (b - a) * fraction
    }

    /// Zero the buffer with a plain fill (no volatile writes), for
    /// bringing a muted voice to rest in the audio callback.
    pub fn clear(&mut self) {
        self.buffer.fill(0.0);
    }

    pub fn reset(&mut self) {
        for x in self.buffer.iter_mut() {
            unsafe {
                ptr::write_volatile(x, 0.0);
            }
            atomic::compiler_fence(atomic::Ordering::SeqCst);
        }
    }
}

fn is_power_of_2(n: usize) -> bool {
    if n == 1 {
        return true;
    } else if n % 2 != 0 || n == 0 {
        return false;
    }

    is_power_of_2(n / 2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::MaybeUninit;

    #[test]
    fn check_power_of_2() {
        assert!(is_power_of_2(1));
        assert!(is_power_of_2(2));
        assert!(is_power_of_2(8));
        assert!(is_power_of_2(1024));

        assert!(!is_power_of_2(3));
        assert!(!is_power_of_2(10));
    }

    #[test]
    #[should_panic]
    fn initialize_buffer_with_invalid_size() {
        static mut MEMORY: [MaybeUninit<u32>; 16] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });
        let slice = memory_manager.allocate(3).unwrap();
        let _buffer = RingBuffer::from(slice);
    }

    #[test]
    fn initialize_buffer() {
        static mut MEMORY: [MaybeUninit<u32>; 16] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });

        let slice = memory_manager.allocate(8).unwrap();
        let _buffer = RingBuffer::from(slice);
    }

    #[test]
    fn write_to_buffer() {
        static mut MEMORY: [MaybeUninit<u32>; 16] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });

        let slice = memory_manager.allocate(8).unwrap();
        let mut buffer = RingBuffer::from(slice);

        buffer.write(1.0);
    }

    #[test]
    fn read_from_buffer() {
        static mut MEMORY: [MaybeUninit<u32>; 16] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });

        let slice = memory_manager.allocate(8).unwrap();
        let mut buffer = RingBuffer::from(slice);

        buffer.write(1.0);
        buffer.write(2.0);
        buffer.write(3.0);

        assert_relative_eq!(buffer.peek(0), 3.0);
        assert_relative_eq!(buffer.peek(1), 2.0);
        assert_relative_eq!(buffer.peek(2), 1.0);
    }

    #[test]
    fn cached_interpolation_matches_dynamic_for_positive_delays() {
        static mut MEMORY: [MaybeUninit<u32>; 16] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });
        let slice = memory_manager.allocate(8).unwrap();
        let mut buffer = RingBuffer::from(slice);

        for value in 1..=8 {
            buffer.write(value as f32);
        }
        for delay in [0.25, 2.75, 7.5] {
            let integer_index = delay as usize;
            let fraction = delay - integer_index as f32;
            assert_relative_eq!(
                buffer.peek_interpolated(delay),
                buffer.peek_interpolated_with_fraction(integer_index, fraction)
            );
        }
    }

    #[test]
    fn follow_reads_and_writes_throughout_the_buffer() {
        static mut MEMORY: [MaybeUninit<u32>; 4] = unsafe { MaybeUninit::uninit().assume_init() };
        let mut memory_manager = MemoryManager::from(unsafe { &mut MEMORY[..] });

        let slice = memory_manager.allocate(4).unwrap();
        let mut buffer = RingBuffer::from(slice);

        buffer.write(1.0);
        assert_eq!(buffer.peek(0) as usize, 1);

        buffer.write(2.0);
        assert_eq!(buffer.peek(0) as usize, 2);
        assert_eq!(buffer.peek(1) as usize, 1);

        buffer.write(3.0);
        assert_eq!(buffer.peek(0) as usize, 3);
        assert_eq!(buffer.peek(1) as usize, 2);
        assert_eq!(buffer.peek(2) as usize, 1);

        buffer.write(4.0);
        assert_eq!(buffer.peek(0) as usize, 4);
        assert_eq!(buffer.peek(1) as usize, 3);
        assert_eq!(buffer.peek(2) as usize, 2);
        assert_eq!(buffer.peek(3) as usize, 1);

        buffer.write(5.0);
        assert_eq!(buffer.peek(0) as usize, 5);
        assert_eq!(buffer.peek(1) as usize, 4);
        assert_eq!(buffer.peek(2) as usize, 3);
        assert_eq!(buffer.peek(3) as usize, 2);

        buffer.write(6.0);
        assert_eq!(buffer.peek(0) as usize, 6);
        assert_eq!(buffer.peek(1) as usize, 5);
        assert_eq!(buffer.peek(2) as usize, 4);
        assert_eq!(buffer.peek(3) as usize, 3);
    }
}
