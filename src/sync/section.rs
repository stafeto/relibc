//! A lock taken inside a section at the process's ceiling, stafeto's
//! `Section`: the holder is not delayed by threads of a level below its
//! waiters' (the lock cannot inherit a level), and the handler of a signal
//! runs after the section ends, so a handler may take the lock too.

use super::{
    Mutex, MutexGuard, futex_wait,
    mutex::{LOCKED, WAITING},
};
use crate::platform::sys::Section;

/// The lock, held with its section. The guard drops before the section.
pub(crate) struct SectionGuard<'a, T> {
    pub(crate) guard: MutexGuard<'a, T>,
    pub(crate) section: Option<Section>,
}

impl<T> core::ops::Deref for SectionGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> core::ops::DerefMut for SectionGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// Takes `lock` inside a section.
pub(crate) fn lock_in_section<T>(lock: &Mutex<T>) -> SectionGuard<'_, T> {
    // A thread waits for the lock outside the section. fork holds the table
    // of threads across the stop of the other threads (`fork_lock`), and the
    // stop waits for every thread in a section to leave it: a waiter inside
    // its section would wait for the stopper, which waits for it (#979).
    // Outside the section, the wait counts as stopped.
    loop {
        let section = Section::enter();
        if let Some(guard) = lock.try_lock() {
            return SectionGuard {
                guard,
                section: Some(section),
            };
        }
        drop(section);
        wait_for(lock);
    }
}

/// Waits until `lock` is free, and leaves it untaken: the caller takes it
/// with `try_lock` in its next turn, inside its section. The word goes from
/// LOCKED to WAITING, so the holder's unlock wakes it.
fn wait_for<T>(lock: &Mutex<T>) {
    let word = &lock.lock.atomic;
    loop {
        match word.compare_exchange(
            LOCKED,
            WAITING,
            core::sync::atomic::Ordering::SeqCst,
            core::sync::atomic::Ordering::SeqCst,
        ) {
            Ok(_) | Err(WAITING) => {
                futex_wait(word, WAITING, None);
            }
            Err(_) => return,
        }
    }
}
