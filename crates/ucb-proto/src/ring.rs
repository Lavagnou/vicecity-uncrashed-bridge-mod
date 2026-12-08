// SPDX-License-Identifier: GPL-3.0-or-later
//! Command ring with one producer (the client) and one consumer (the bridge).
//!
//! `tail` is written only by the producer, `head` only by the consumer; a slot is only
//! published (by advancing `tail`) once it is completely written.

use crate::command::{Command, DecodeError, EncodeError, RawCommand};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, Ordering};

pub const RING_SLOTS: u32 = 256;

#[repr(C)]
pub struct CommandRing {
    head: AtomicU32,
    tail: AtomicU32,
    slots: [UnsafeCell<RawCommand>; RING_SLOTS as usize],
}

// SAFETY: a slot is read by the consumer only after the producer has published it, and
// rewritten by the producer only after the consumer has released it (head/tail protocol).
unsafe impl Sync for CommandRing {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    Full,
    Encode(EncodeError),
}

impl CommandRing {
    /// Appends `c` to the ring. Single producer.
    pub fn push(&self, c: &Command) -> Result<(), PushError> {
        self.push_below(c, RING_SLOTS)
    }

    /// Appends `c` only while fewer than `limit` commands wait: a stream of low-priority
    /// commands (the city) leaves the rest of the ring to the drone's. Single producer.
    pub fn push_below(&self, c: &Command, limit: u32) -> Result<(), PushError> {
        let raw = c.encode().map_err(PushError::Encode)?;
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= limit.min(RING_SLOTS) {
            return Err(PushError::Full);
        }
        let slot = &self.slots[(tail % RING_SLOTS) as usize];
        // SAFETY: the slot is free (the consumer released it, see the full check above).
        unsafe { slot.get().write_volatile(raw) };
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Next command, or `None` if the ring is empty. Single consumer.
    pub fn pop(&self) -> Option<Result<Command, DecodeError>> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let slot = &self.slots[(head % RING_SLOTS) as usize];
        // SAFETY: the slot was published by the producer (head != tail).
        let raw = unsafe { slot.get().read_volatile() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(Command::decode(&raw))
    }

    #[cfg(test)]
    pub(crate) fn boxed() -> Box<Self> {
        let layout = std::alloc::Layout::new::<Self>();
        // SAFETY: an all-zero ring is a valid empty ring.
        unsafe { Box::from_raw(std::alloc::alloc_zeroed(layout).cast::<Self>()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;

    fn new_ring() -> Box<CommandRing> {
        // 128 KiB: too big for a test thread's stack
        CommandRing::boxed()
    }

    #[test]
    fn low_priority_commands_leave_room() {
        let r = new_ring();
        for i in 0..128 {
            r.push_below(&Command::RemoveShape { id: i }, 128).unwrap();
        }
        assert_eq!(
            r.push_below(&Command::RemoveShape { id: 999 }, 128)
                .unwrap_err(),
            PushError::Full,
            "the city stops at half the ring"
        );
        r.push(&Command::Shutdown)
            .expect("the drone's commands still fit");
        // 129 waiting: two taken by the bridge, and the city may add one again
        r.pop();
        r.pop();
        r.push_below(&Command::RemoveShape { id: 7 }, 128)
            .expect("room again");
    }

    #[test]
    fn ring_order_and_full() {
        let r = new_ring();
        for i in 0..256 {
            r.push(&Command::RemoveShape { id: i }).unwrap();
        }
        assert_eq!(r.push(&Command::Shutdown).unwrap_err(), PushError::Full);
        for i in 0..256 {
            assert_eq!(r.pop().unwrap().unwrap(), Command::RemoveShape { id: i });
        }
        assert!(r.pop().is_none());
    }

    #[test]
    fn ring_two_threads() {
        let r: &'static CommandRing = Box::leak(new_ring());
        let producer = std::thread::spawn(move || {
            for i in 0..10_000 {
                while r.push(&Command::RemoveShape { id: i }).is_err() {
                    std::hint::spin_loop();
                }
            }
        });
        let mut expected = 0;
        while expected < 10_000 {
            if let Some(c) = r.pop() {
                assert_eq!(c.unwrap(), Command::RemoveShape { id: expected });
                expected += 1;
            }
        }
        producer.join().unwrap();
        assert!(r.pop().is_none());
    }
}
