//! Bound concurrent read-only Git for Windows processes across background workers.
//! A launcher and its helpers can briefly commit ~37 MiB per query. Three leave
//! headroom for the window and history under the 250 MiB process-tree budget.
//! Explicit writes and the persistent Linux worker have separate lifetimes.
use super::Cancel;
use std::{
    sync::{Condvar, Mutex},
    time::Duration,
};

struct Slots {
    available: Mutex<usize>,
    ready: Condvar,
}

pub(super) struct Permit<'a>(&'a Slots);

pub(super) fn acquire(cancel: &Cancel) -> Option<Permit<'static>> {
    static READS: Slots = Slots::new(3);
    READS.acquire(cancel)
}

impl Slots {
    const fn new(count: usize) -> Self {
        Self {
            available: Mutex::new(count),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self, cancel: &Cancel) -> Option<Permit<'_>> {
        let mut free = self.available.lock().unwrap_or_else(|e| e.into_inner());
        while !cancel.cancelled() {
            if *free > 0 {
                *free -= 1;
                return Some(Permit(self));
            }
            // Cancel is an atomic flag, so do not wait indefinitely for a slot.
            (free, _) = self
                .ready
                .wait_timeout(free, Duration::from_millis(10))
                .unwrap_or_else(|e| e.into_inner());
        }
        None
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.available.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[test]
    fn cancelled_reader_can_leave_while_all_slots_are_held() {
        let slots = Slots::new(1);
        let held = slots.acquire(&Cancel::default()).unwrap();
        let token = Cancel::default();
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| tx.send(slots.acquire(&token).is_some()).unwrap());
            assert_eq!(
                rx.recv_timeout(Duration::from_millis(30)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            token.cancel();
            let result = rx.recv_timeout(Duration::from_secs(2));
            drop(held);
            assert_eq!(result, Ok(false));
        });
        assert!(slots.acquire(&token).is_none());
        assert!(slots.acquire(&Cancel::default()).is_some());
    }
}
