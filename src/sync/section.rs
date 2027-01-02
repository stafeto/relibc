//! A lock taken inside a section at the process's ceiling, stafeto's
//! `Section`: the holder is not delayed by threads of a level below its
//! waiters' (the lock cannot inherit a level), and the handler of a signal
//! runs after the section ends, so a handler may take the lock too.

use super::{
    Mutex, MutexGuard, futex_wait,
    mutex::{LOCKED, WAITING},
};
use crate::{
    ld_so::tcb::{OsSpecific, Tcb},
    platform::sys::{Section, deferred_deliver},
};
use core::{
    mem::offset_of,
    sync::atomic::{AtomicU32, Ordering},
};
use generic_rt::GenericTcb;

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

// The layer's thread block, as posix-thread lays it out: `flags` at 24 in the
// block, the block at `os_specific` in the TCB. The layer asserts the same
// offset and bits.
const FLAGS_OFFSET: usize = 24;
const DEPTH_SHIFT: u32 = 22;
const DEPTH_ONE: u32 = 1 << DEPTH_SHIFT;
const ENTRY_DEFERRED: u32 = 1 << 2;
const _: () = assert!(offset_of!(GenericTcb<OsSpecific>, os_specific) == 32);

/// The flags word of the calling thread's block; none before the thread has a
/// TCB.
fn flags() -> Option<&'static AtomicU32> {
    if cfg!(feature = "break-malloc-plain-lock") {
        return None;
    }
    // SAFETY: the TCB lives while its thread runs, and the word is atomic.
    unsafe {
        let tcb = Tcb::current()?;
        let block = (&raw const tcb.generic.os_specific).cast::<u8>();
        Some(&*block.add(FLAGS_OFFSET).cast::<AtomicU32>())
    }
}

/// A critical section of depth only, inlined: a signal's handler waits for the
/// end of the outermost one, with no call of the layer unless a signal came
/// meanwhile. The holder keeps its level: a lock taken in it does not protect
/// against priority inversion.
pub(crate) struct LightSection {
    flags: Option<&'static AtomicU32>,
    outermost: bool,
}

impl LightSection {
    #[inline]
    fn enter() -> Self {
        let flags = flags();
        let outermost = flags
            .map(|flags| flags.fetch_add(DEPTH_ONE, Ordering::SeqCst) >> DEPTH_SHIFT == 0)
            .unwrap_or(false);
        LightSection { flags, outermost }
    }
}

impl Drop for LightSection {
    #[inline]
    fn drop(&mut self) {
        if let Some(flags) = self.flags {
            let old = flags.fetch_sub(DEPTH_ONE, Ordering::SeqCst);
            if old >> DEPTH_SHIFT == 1 && old & ENTRY_DEFERRED != 0 {
                deferred_deliver();
            }
        }
    }
}

/// A lock held in a light section; the lock goes first, then the section.
pub(crate) struct LightGuard<'a, T> {
    guard: MutexGuard<'a, T>,
    section: LightSection,
}

impl<T> LightGuard<'_, T> {
    /// Whether this is the thread's only section: it may wait for a service
    /// after the guard drops.
    pub(crate) fn outermost(&self) -> bool {
        self.section.outermost
    }
}

impl<T> core::ops::Deref for LightGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> core::ops::DerefMut for LightGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// Takes `lock` inside a light section. As `lock_in_section`, a thread waits
/// for the lock outside its section.
#[inline]
pub(crate) fn lock_in_light_section<T>(lock: &Mutex<T>) -> LightGuard<'_, T> {
    loop {
        let section = LightSection::enter();
        if let Some(guard) = lock.try_lock() {
            return LightGuard { guard, section };
        }
        drop(section);
        wait_for(lock);
    }
}

/// Ends the light section of a lock that `fork` kept, with no delivery: fork
/// delivers the signals itself, once relibc's locks are all free.
pub(crate) fn leave_kept_light_section() {
    if let Some(flags) = flags() {
        flags.fetch_sub(DEPTH_ONE, Ordering::SeqCst);
    }
}
