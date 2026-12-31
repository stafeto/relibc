//! Timers whose notice is a function run in a thread (SIGEV_THREAD).
//!
//! The clock service of stafeto delivers signals; a timer that asks for a
//! thread is kept by the library instead: a helper thread of the timer sleeps until the time of the timer (a futex wait with a deadline on
//! CLOCK_MONOTONIC), and at each expiry runs the function in a thread of its
//! own, detached, as the notification attributes say. No signal number is
//! used. The identifier of such a timer is the address of its object with
//! bit 62 set; the identifiers of the clock service are small numbers. A
//! child of `fork` does not have the timer (timers are not inherited).
//!
//! The timers on a CPU-time clock (of the process, of a thread) are kept
//! here as well, with any notice (a signal, a function, none): the service
//! cannot tell when a process has used some processor time. The helper
//! looks at the clock, and sleeps by the fourth of the time that is left
//! (at least a millisecond), since the time of a clock cannot pass faster
//! than that. `setitimer` on ITIMER_VIRTUAL and ITIMER_PROF is such a
//! timer on the clock of the process, which sends SIGVTALRM or SIGPROF.
//!
//! A timer on a CPU-time clock whose notice is a signal has a place in the
//! timer table of the process service as well (`remote`), with no deadline
//! there: at each expiry the helper tells the service how many expiries it
//! counted since its last word (the ones it missed plus one), and the service
//! sends the signal as for its own timers: code SI_TIMER, merged with a
//! signal that waits, the overrun count in `timer_getoverrun`. The place
//! counts in the timers of the process.

use super::timer_left::time_left;
use crate::platform::sys::timer_fire;
use alloc::{boxed::Box, sync::Arc};
use core::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
};

use crate::{
    error::Errno,
    header::{
        aio,
        bits_sigset_t::sigset_t,
        errno::{EINVAL, EPERM},
        pthread::{
            PTHREAD_EXPLICIT_SCHED, pthread_attr_destroy, pthread_attr_init,
            pthread_attr_setinheritsched, pthread_attr_setschedparam, pthread_attr_setschedpolicy,
            pthread_create, pthread_detach, pthread_getcpuclockid, pthread_self,
        },
        sched::{SCHED_FIFO, sched_param},
        signal::{SIG_BLOCK, SIGEV_NONE, SIGEV_SIGNAL, SIGEV_THREAD, pthread_sigmask, sigevent, sigfillset},
        time::{
            CLOCK_MONOTONIC, CLOCK_PROCESS_CPUTIME_ID, CLOCK_REALTIME, CLOCK_THREAD_CPUTIME_ID,
            TIMER_ABSTIME, itimerspec, timespec,
        },
    },
    out::Out,
    platform::{
        Pal, Sys,
        types::{c_int, c_void, clockid_t, pthread_attr_t, pthread_t, timer_t},
    },
    sync::{
        Mutex, futex_wait, futex_wake,
        section::SectionGuard,
    },
};

/// For stafeto's probes, which no shipped library has:
/// `stafeto_probe_timer_locked` runs a function under the lock of the thread
/// timers, and `stafeto_probe_timer_hold` has the next `timer_settime` or
/// `timer_gettime` on one run a function with that lock free:
/// `timer_settime` between reading its clock and its hold, `timer_gettime`
/// between its hold and reading the clock. `stafeto_probe_timer_gap` has the
/// helper run a function once between the disarm of a one-shot timer and the
/// signal of its expiry.
#[cfg(feature = "probe-timer-hold")]
mod probe {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static HOLD: AtomicUsize = AtomicUsize::new(0);
    static GAP: AtomicUsize = AtomicUsize::new(0);

    /// cbindgen:ignore
    #[unsafe(no_mangle)]
    pub extern "C" fn stafeto_probe_timer_gap(run: extern "C" fn()) {
        GAP.store(run as usize, Ordering::Release);
    }

    pub(super) fn gap() {
        let run = GAP.swap(0, Ordering::AcqRel);
        if run != 0 {
            let run = unsafe { core::mem::transmute::<usize, extern "C" fn()>(run) };
            run();
        }
    }

    /// cbindgen:ignore
    #[unsafe(no_mangle)]
    pub extern "C" fn stafeto_probe_timer_hold(run: extern "C" fn()) {
        HOLD.store(run as usize, Ordering::Release);
    }

    /// cbindgen:ignore
    #[unsafe(no_mangle)]
    pub extern "C" fn stafeto_probe_timer_locked(run: extern "C" fn()) {
        let _timers = super::timers();
        run();
    }

    pub(super) fn held() {
        let run = HOLD.swap(0, Ordering::AcqRel);
        if run != 0 {
            let run = unsafe { core::mem::transmute::<usize, extern "C" fn()>(run) };
            run();
        }
    }
}

/// Set in the identifier of a timer of this module.
const TAG: usize = 1 << 62;
/// Set in it too for a timer on processor time: `timer_settime` reads the
/// clock of the timer before it takes the lock. The rest of the identifier is
/// the address of the timer.
const ON_CPU: usize = 1 << 61;
const ADDRESS: usize = !(TAG | ON_CPU);
const NANOS: u64 = 1_000_000_000;

struct Inner {
    armed: bool,
    /// The next expiry (ns) on the clock `base` names.
    next: u64,
    /// `next` is a time of CLOCK_REALTIME: the timer was armed with an absolute time of it
    /// and expires when the calendar reaches it, however the clock is slewed or set.
    calendar: bool,
    /// The period (ns), 0 for a timer that fires once.
    interval: u64,
    /// The expiries that came while the previous notice was not yet given.
    overrun: c_int,
    /// SIGEV_THREAD: the expiries no notice has been given for (one was
    /// running, or its thread was refused); the next notice takes them, as
    /// soon as none is running.
    coalesced: u64,
    /// The time (ns, CLOCK_MONOTONIC) before which the helper does not try
    /// `coalesced` again after a refusal. An expiry of a periodic timer that
    /// comes first takes them with it.
    held: u64,
}

struct Timer {
    clock: clockid_t,
    /// The clock is a CPU-time clock: `next` is in its nanoseconds.
    cpu: bool,
    event: sigevent,
    /// Read and written under the lock of the thread timers alone (`find`).
    inner: UnsafeCell<Inner>,
    /// The `timer_t` of the place in the service, 0 when the timer has none.
    remote: AtomicUsize,
    /// The helper has disarmed this one-shot timer and its signal does not
    /// exist yet. Set under the lock of the timers. A read or a setting waits
    /// for the signal, so that no call shows the expiry before it.
    firing: AtomicBool,
    /// Counts the settings of the timer: an expiry counted under an old one
    /// gives no notice.
    epoch: AtomicU32,
    gone: AtomicBool,
    /// The threads of SIGEV_THREAD notices that have not ended, and the word
    /// the helper sleeps on: a setting, a deletion and the end of a notice
    /// ring it. A thread
    /// is made for an expiry and the helper may make them faster than
    /// they run (they start on its processor, at its level): while
    /// `MAX_NOTICES` are alive the expiries are coalesced into the overrun
    /// of the next notice.
    notices: Arc<aio::Notices>,
}

/// The notice threads of one timer that may be alive together.
const MAX_NOTICES: u32 = 1;

/// How long the helper of a timer waits after a refused notice thread before
/// it asks again (ns).
const RETRY: u64 = 10_000_000;

unsafe impl Send for Timer {}
unsafe impl Sync for Timer {}

/// Whether `clock` is a CPU-time clock: of the process (2), of the calling
/// thread (3), or of a thread (low bits 6).
pub fn is_cpu(clock: clockid_t) -> bool {
    clock == CLOCK_PROCESS_CPUTIME_ID
        || clock == CLOCK_THREAD_CPUTIME_ID
        || (clock > 0 && clock & 7 == 6)
}

fn now(clock: clockid_t) -> u64 {
    let mut at = MaybeUninit::<timespec>::uninit();
    let _ = Sys::clock_gettime(clock, Out::from_uninit_mut(&mut at));
    let at = unsafe { at.assume_init() };
    (at.tv_sec.max(0) as u64)
        .saturating_mul(NANOS)
        .saturating_add(at.tv_nsec.max(0) as u64)
}

/// The clocks the helper of a timer may count on, read before the lock of the
/// timers is taken. A reading a little older than a setting is harmless: the
/// helper finds its expiry not yet due and sleeps again.
#[derive(Clone, Copy)]
struct Clocks {
    mono: u64,
    /// CLOCK_REALTIME, for a timer on it.
    real: u64,
    /// The timer's own clock, for one on processor time.
    own: u64,
}

impl Clocks {
    fn read(clock: clockid_t, cpu: bool) -> Self {
        Clocks {
            mono: now(CLOCK_MONOTONIC),
            real: if clock == CLOCK_REALTIME {
                now(CLOCK_REALTIME)
            } else {
                0
            },
            own: if cpu { now(clock) } else { 0 },
        }
    }

    /// The time on the clock `next` of a timer is on.
    fn at(&self, cpu: bool, calendar: bool) -> u64 {
        if cpu {
            self.own
        } else if calendar {
            self.real
        } else {
            self.mono
        }
    }
}

/// The longest sleep of the helper for a time of the calendar: a set of the clock is noticed
/// within it.
const LOOK: u64 = 100_000_000;

fn to_ns(at: &timespec) -> u64 {
    (at.tv_sec.max(0) as u64)
        .saturating_mul(NANOS)
        .saturating_add(at.tv_nsec.max(0) as u64)
}

fn to_timespec(ns: u64) -> timespec {
    timespec {
        tv_sec: (ns / NANOS) as _,
        tv_nsec: (ns % NANOS) as _,
    }
}

fn valid(at: &timespec) -> bool {
    at.tv_sec >= 0 && (0..NANOS as i64).contains(&(at.tv_nsec as i64))
}

/// The thread timers a process may have at once.
const PLACES: usize = 128;

/// Counts the signals of one-shot timers that the helpers have given; a call
/// that waits for one sleeps on it (`Timer::firing`).
static FIRED: AtomicU32 = AtomicU32::new(0);

/// The addresses of the timers that exist (made, not yet freed by their
/// helper), 0 for a free place. Its lock is the one lock of the thread
/// timers: it guards the table and the state of every timer, so a call finds
/// a timer, checks it and changes it in one hold. The holder runs in a
/// section (`lock_in_section`): a handler of a signal may call `timer_gettime`,
/// `timer_getoverrun` or `timer_settime`. Under it: no allocation (the
/// allocator's lock is a plain one), no message to a service, no clock read.
/// A child of `fork` has no timers: the helpers are not in it.
struct Table([usize; PLACES]);

static TIMERS: Mutex<Table> = Mutex::new(Table([0; PLACES]));

fn timers() -> SectionGuard<'static, Table> {
    #[cfg(feature = "break-timer-section")]
    return SectionGuard {
        guard: TIMERS.lock(),
        section: None,
    };
    #[cfg(not(feature = "break-timer-section"))]
    crate::sync::section::lock_in_section(&TIMERS)
}

/// The timer of an identifier of this module and its state, if it is one,
/// exists and is not deleted. Both live as long as the hold of the lock: the
/// helper frees a timer after it took it out of the table.
fn find<'a>(table: &'a mut Table, id: timer_t) -> Option<(&'a Timer, &'a mut Inner)> {
    let id = id as usize;
    if id & TAG == 0 {
        return None;
    }
    let address = id & ADDRESS;
    if address == 0 || !table.0.contains(&address) {
        return None;
    }
    let timer = unsafe { &*(address as *const Timer) };
    if timer.gone.load(Ordering::Acquire) {
        return None;
    }
    Some((timer, unsafe { &mut *timer.inner.get() }))
}

/// Puts a new timer in the table: false when it has no free place.
fn register(address: usize) -> bool {
    let mut table = timers();
    let Some(place) = table.0.iter_mut().find(|place| **place == 0) else {
        return false;
    };
    *place = address;
    true
}

fn unregister(table: &mut Table, address: usize) {
    for place in &mut table.0 {
        if *place == address {
            *place = 0;
        }
    }
}

/// `fork`, in the parent before the copy: the lock of ITIMERS, so that no
/// thread of the parent holds it in the child. The lock of the timers is not
/// taken: the child makes it anew.
pub(crate) unsafe fn fork_prepare() {
    unsafe {
        ITIMERS.manual_lock();
    }
}

/// `fork`, in the parent after the copy.
pub(crate) unsafe fn fork_parent() {
    unsafe { ITIMERS.manual_unlock() };
}

/// `fork`, in the child: the timers are not inherited, and the helpers that
/// kept them are not in the child. Its only thread writes an empty table and a
/// free lock.
pub(crate) unsafe fn fork_child() {
    unsafe {
        ITIMERS.manual_unlock();
        TIMERS.as_ptr().write(Table([0; PLACES]));
        TIMERS.lock.atomic.store(0, Ordering::SeqCst);
    }
}

pub fn is_thread_timer(id: timer_t) -> bool {
    id as usize & TAG != 0
}

fn changed(timer: &Timer) {
    timer.epoch.fetch_add(1, Ordering::SeqCst);
    timer.notices.ring();
}

/// SIGEV_THREAD: a notice for the `count` expiries just counted and for those
/// that wait, under the setting `seen`. The helper is the only maker of these
/// threads, and it alone calls this, for its own timer. A notice that is still
/// running keeps the expiries, and its end wakes the helper, so the function
/// never runs beside itself and the notices stay in order.
fn give(timer: &Timer, seen: u32, count: u64) {
    let overrun = {
        let _timers = timers();
        // A new setting made since the count was taken (it raised the epoch
        // under the lock) ends the expiry of the old.
        if timer.epoch.load(Ordering::SeqCst) != seen {
            return;
        }
        let inner = unsafe { &mut *timer.inner.get() };
        let total = inner.coalesced.saturating_add(count);
        if total == 0 || timer.notices.alive.load(Ordering::Acquire) >= MAX_NOTICES {
            inner.coalesced = total;
            return;
        }
        let overrun = (total - 1).min(i32::MAX as u64) as c_int;
        inner.overrun = overrun;
        inner.coalesced = 0;
        inner.held = 0;
        timer.notices.alive.fetch_add(1, Ordering::AcqRel);
        overrun
    };
    if unsafe { aio::notify_event_counted(&timer.event, Some(timer.notices.clone())) } {
        return;
    }
    // A refused notice leaves its expiry and its overrun to a later one,
    // unless a new setting ended them meanwhile.
    let held = now(CLOCK_MONOTONIC).saturating_add(RETRY);
    let _timers = timers();
    if timer.epoch.load(Ordering::SeqCst) == seen {
        let inner = unsafe { &mut *timer.inner.get() };
        inner.coalesced = inner
            .coalesced
            .saturating_add(overrun as u64)
            .saturating_add(1);
        inner.held = held;
    }
}

/// The helper is done with the expiry of a one-shot timer: the calls that
/// wait for its signal go on.
fn fired(timer: &Timer) {
    if timer.firing.swap(false, Ordering::AcqRel) {
        FIRED.fetch_add(1, Ordering::SeqCst);
        futex_wake(&FIRED, i32::MAX);
    }
}

/// The hold of the lock of the timers for a call that reads or sets the timer
/// `id`: it comes once no signal of an expiry of the timer is on its way.
fn settled(id: timer_t) -> SectionGuard<'static, Table> {
    loop {
        let seen = FIRED.load(Ordering::SeqCst);
        let mut table = timers();
        let waits = find(&mut table, id)
            .is_some_and(|(timer, _)| timer.firing.load(Ordering::Acquire));
        if !waits {
            return table;
        }
        drop(table);
        futex_wait(&FIRED, seen, None);
    }
}

extern "C" fn helper(arg: *mut c_void) -> *mut c_void {
    let mut set = MaybeUninit::<sigset_t>::uninit();
    unsafe {
        sigfillset(set.as_mut_ptr());
        pthread_sigmask(SIG_BLOCK, set.as_ptr(), ptr::null_mut());
    }
    let timer = unsafe { &*(arg as *const Timer) };
    loop {
        // Read before the look at the timer: a ring after it ends the wait.
        let rung = timer.notices.bell.load(Ordering::SeqCst);
        let clocks = Clocks::read(timer.clock, timer.cpu);
        let until = {
            let mut table = timers();
            if timer.gone.load(Ordering::Acquire) {
                unregister(&mut table, arg as usize);
                drop(table);
                // No call holds a timer outside the lock: it can go.
                drop(unsafe { Box::from_raw(arg.cast::<Timer>()) });
                return ptr::null_mut();
            }
            let seen = timer.epoch.load(Ordering::SeqCst);
            let inner = unsafe { &mut *timer.inner.get() };
            let at = clocks.at(timer.cpu, inner.calendar);
            // Expiries that wait for a notice, with none running.
            let waiting = inner.coalesced > 0
                && timer.notices.alive.load(Ordering::Acquire) < MAX_NOTICES;
            if inner.armed && at >= inner.next {
                let count = if inner.interval > 0 {
                    let missed = (at - inner.next) / inner.interval;
                    inner.next += (missed + 1) * inner.interval;
                    // The overrun of a SIGEV_THREAD notice is set when the
                    // notice is made (`give`).
                    if timer.event.sigev_notify != SIGEV_THREAD {
                        inner.overrun = missed.min(i32::MAX as u64) as c_int;
                    }
                    missed.saturating_add(1)
                } else {
                    inner.armed = false;
                    // A SIGEV_THREAD notice allocates, and a call of a handler
                    // may not wait for that.
                    #[cfg(not(feature = "break-timer-firing"))]
                    timer.firing.store(
                        timer.event.sigev_notify == SIGEV_SIGNAL && timer.event.sigev_signo != 0
                            || timer.remote.load(Ordering::Acquire) != 0,
                        Ordering::Release,
                    );
                    if timer.event.sigev_notify != SIGEV_THREAD {
                        inner.overrun = 0;
                    }
                    1
                };
                drop(table);
                #[cfg(feature = "probe-timer-hold")]
                probe::gap();
                // A new setting made since the count was taken (it raised
                // the epoch under the lock) ends the expiry of the old: no
                // notice of the old setting comes after the new one.
                if timer.epoch.load(Ordering::SeqCst) != seen {
                    fired(timer);
                    continue;
                }
                let remote = timer.remote.load(Ordering::Acquire);
                if remote != 0 {
                    timer_fire(remote, count);
                } else if timer.event.sigev_notify == SIGEV_THREAD {
                    give(timer, seen, count);
                } else {
                    unsafe { aio::notify_event(&timer.event) };
                }
                fired(timer);
                continue;
            }
            if waiting && clocks.mono >= inner.held {
                drop(table);
                give(timer, seen, 0);
                continue;
            }
            let until = if !inner.armed {
                None
            } else if timer.cpu {
                // Its time cannot pass faster than the time of the
                // monotonic clock: look again after a part of the time
                // that is left.
                let left = inner.next - at;
                Some(clocks.mono + (left / 4).max(1_000_000))
            } else if inner.calendar {
                Some(clocks.mono + (inner.next - at).min(LOOK))
            } else {
                Some(inner.next)
            };
            if waiting {
                Some(until.map_or(inner.held, |until| until.min(inner.held)))
            } else {
                until
            }
        };
        let deadline = until.map(to_timespec);
        futex_wait(&timer.notices.bell, rung, deadline.as_ref());
    }
}

/// A timer on `clock` that gives its notice as `event` (SIGEV_THREAD) asks.
pub fn create(clock: clockid_t, event: &sigevent) -> Result<timer_t, Errno> {
    let cpu = is_cpu(clock);
    if !cpu
        && ((clock != CLOCK_REALTIME && clock != CLOCK_MONOTONIC)
            || event.sigev_notify_function.is_none())
    {
        return Err(Errno(EINVAL));
    }
    if cpu && event.sigev_notify == SIGEV_THREAD && event.sigev_notify_function.is_none() {
        return Err(Errno(EINVAL));
    }
    // The clock of "the calling thread" is the one of the thread that
    // makes the timer, not of the helper that reads it.
    let clock = if clock == CLOCK_THREAD_CPUTIME_ID {
        let mut own: clockid_t = 0;
        if unsafe { pthread_getcpuclockid(pthread_self(), &mut own) } != 0 {
            return Err(Errno(EINVAL));
        }
        own
    } else {
        clock
    };
    let timer = Box::into_raw(Box::new(Timer {
        clock,
        cpu,
        event: event.clone(),
        inner: UnsafeCell::new(Inner {
            armed: false,
            calendar: false,
            next: 0,
            interval: 0,
            overrun: 0,
            coalesced: 0,
            held: 0,
        }),
        remote: AtomicUsize::new(0),
        firing: AtomicBool::new(false),
        epoch: AtomicU32::new(0),
        gone: AtomicBool::new(false),
        notices: Arc::new(aio::Notices::default()),
    }));
    let kind = if cpu { ON_CPU } else { 0 };
    let id = (timer as usize | TAG | kind) as timer_t;
    if !register(timer as usize) {
        drop(unsafe { Box::from_raw(timer) });
        return Err(Errno(crate::header::errno::EAGAIN));
    }
    // A signal with the number of the timer as its value (the default
    // notice) is a plain signal here.
    if unsafe { (*timer).event.sigev_notify } & 0xFF == SIGEV_SIGNAL {
        unsafe {
            if (*timer).event.sigev_notify & 0x100 != 0 {
                (*timer).event.sigev_value.sival_ptr = id.cast();
            }
            (*timer).event.sigev_notify = SIGEV_SIGNAL;
        }
    }
    // A signal on a CPU-time clock gets its place in the service (bit 9 of
    // the type: the library keeps the deadline); EAGAIN there is the share of
    // timers of the process.
    let (notify, signal) = unsafe { ((*timer).event.sigev_notify, (*timer).event.sigev_signo) };
    if cpu && notify == SIGEV_SIGNAL && signal != 0 {
        let mut remote_event = unsafe { (*timer).event.clone() };
        remote_event.sigev_notify = SIGEV_SIGNAL | 0x200;
        match Sys::timer_create(CLOCK_MONOTONIC, &remote_event) {
            Ok(remote) => unsafe { (*timer).remote.store(remote as usize, Ordering::Release) },
            Err(error) => {
                unregister(&mut timers(), timer as usize);
                drop(unsafe { Box::from_raw(timer) });
                return Err(error);
            }
        }
    }
    let mut thread = MaybeUninit::<pthread_t>::uninit();
    // A timer on processor time must fire while threads of a real-time policy
    // keep the processor, so its helper runs at the highest priority when the
    // caller may give it that (the superuser), else as the caller does.
    let mut made = EPERM;
    if cpu {
        let mut attr = MaybeUninit::<pthread_attr_t>::uninit();
        unsafe {
            if pthread_attr_init(attr.as_mut_ptr()) == 0 {
                let param = sched_param::with_priority(32);
                if pthread_attr_setinheritsched(attr.as_mut_ptr(), PTHREAD_EXPLICIT_SCHED) == 0
                    && pthread_attr_setschedpolicy(attr.as_mut_ptr(), SCHED_FIFO) == 0
                    && pthread_attr_setschedparam(attr.as_mut_ptr(), &param) == 0
                {
                    made = pthread_create(thread.as_mut_ptr(), attr.as_ptr(), helper, timer.cast());
                }
                pthread_attr_destroy(attr.as_mut_ptr());
            }
        }
    }
    if made != 0 {
        made = unsafe { pthread_create(thread.as_mut_ptr(), ptr::null(), helper, timer.cast()) };
    }
    if made != 0 {
        let remote = unsafe { (*timer).remote.load(Ordering::Acquire) };
        if remote != 0 {
            let _ = Sys::timer_delete(remote as timer_t);
        }
        unregister(&mut timers(), timer as usize);
        drop(unsafe { Box::from_raw(timer) });
        return Err(Errno(crate::header::errno::EAGAIN));
    }
    unsafe { pthread_detach(thread.assume_init()) };
    Ok(id)
}

/// What a call copies of a timer in its hold. The time left is worked out from
/// it and a clock read after the hold, so the reading is never older than the
/// state: an older one would show a periodic timer, which its helper moved on
/// meanwhile, with more than its interval left.
struct Shown {
    clock: clockid_t,
    cpu: bool,
    armed: bool,
    calendar: bool,
    quiet: bool,
    next: u64,
    interval: u64,
}

impl Shown {
    fn copy(timer: &Timer, inner: &Inner) -> Self {
        Shown {
            clock: timer.clock,
            cpu: timer.cpu,
            armed: inner.armed,
            calendar: inner.calendar,
            quiet: timer.event.sigev_notify == SIGEV_NONE,
            next: inner.next,
            interval: inner.interval,
        }
    }

    /// The setting and the time left now. Called with the lock free.
    fn read(&self) -> itimerspec {
        let at = now(if self.cpu {
            self.clock
        } else if self.calendar {
            CLOCK_REALTIME
        } else {
            CLOCK_MONOTONIC
        });
        itimerspec {
            it_interval: to_timespec(self.interval),
            it_value: to_timespec(time_left(
                self.armed,
                self.next,
                self.interval,
                at,
                self.quiet,
            )),
        }
    }
}

/// The time now on the clock a relative setting of the timer `id` names counts
/// from, read with the lock free: None for an identifier of no thread timer. A
/// timer on processor time takes one hold of the lock for its clock, which
/// never changes.
fn base_of(id: timer_t) -> Option<u64> {
    let bits = id as usize;
    if bits & TAG == 0 {
        return None;
    }
    let clock = if bits & ON_CPU != 0 {
        find(&mut timers(), id)?.0.clock
    } else {
        CLOCK_MONOTONIC
    };
    Some(now(clock))
}

pub fn gettime(id: timer_t) -> Option<itimerspec> {
    let shown = {
        let mut table = settled(id);
        let (timer, inner) = find(&mut table, id)?;
        Shown::copy(timer, inner)
    };
    #[cfg(feature = "probe-timer-hold")]
    probe::held();
    Some(shown.read())
}

pub fn getoverrun(id: timer_t) -> Option<c_int> {
    let mut table = timers();
    let (timer, inner) = find(&mut table, id)?;
    let remote = timer.remote.load(Ordering::Acquire);
    let overrun = inner.overrun;
    drop(table);
    if remote != 0 {
        // The service counts the overrun of the signal it sends.
        return Some(Sys::timer_getoverrun(remote as timer_t).unwrap_or(0));
    }
    Some(overrun)
}

pub fn delete(id: timer_t) -> Option<()> {
    let remote = {
        let mut table = timers();
        let (timer, _) = find(&mut table, id)?;
        // The helper looks at `gone` under this lock and frees the timer
        // after it, so the flag and the wake-up are made under it.
        timer.gone.store(true, Ordering::Release);
        changed(timer);
        timer.remote.load(Ordering::Acquire)
    };
    // A second deletion finds `gone` and answers as for no timer, so the
    // place in the service is given back once.
    if remote != 0 {
        let _ = Sys::timer_delete(remote as timer_t);
    }
    Some(())
}

/// The old setting when `wanted` (else zero), or the error number for a value
/// that is no good.
pub fn settime(
    id: timer_t,
    flags: c_int,
    value: &itimerspec,
    wanted: bool,
) -> Option<Result<itimerspec, Errno>> {
    let base = base_of(id)?;
    #[cfg(feature = "probe-timer-hold")]
    probe::held();
    let mut table = settled(id);
    let Some((timer, inner)) = find(&mut table, id) else {
        // Deleted, perhaps since the clock was read.
        #[cfg(feature = "break-timer-gone")]
        return Some(Ok(itimerspec::default()));
        #[cfg(not(feature = "break-timer-gone"))]
        return None;
    };
    if !valid(&value.it_value) || !valid(&value.it_interval) {
        return Some(Err(Errno(EINVAL)));
    }
    let old = wanted.then(|| Shown::copy(timer, inner));
    if value.it_value.tv_sec == 0 && value.it_value.tv_nsec == 0 {
        // The interval goes with the setting, under the one hold of the lock.
        inner.armed = false;
        inner.interval = 0;
        inner.coalesced = 0;
        inner.held = 0;
    } else {
        let given = to_ns(&value.it_value);
        let absolute = flags & TIMER_ABSTIME != 0;
        inner.calendar = absolute && !timer.cpu && timer.clock == CLOCK_REALTIME;
        inner.next = if absolute {
            given
        } else {
            base.saturating_add(given)
        };
        inner.interval = to_ns(&value.it_interval);
        inner.overrun = 0;
        inner.coalesced = 0;
        inner.held = 0;
        inner.armed = true;
    }
    let remote = timer.remote.load(Ordering::Acquire);
    // The epoch rises under the lock: the helper that counted an expiry of
    // the old setting sees it before it gives the notice.
    changed(timer);
    drop(table);
    if remote != 0 {
        // A new setting starts a new signal: the service forgets the overrun
        // of the last (a disarming of its place, which never arms).
        let _ = Sys::timer_settime(remote as timer_t, 0, &itimerspec::default(), None);
    }
    Some(Ok(old.map(|old| old.read()).unwrap_or_default()))
}

/// The interval timers on processor time, ITIMER_VIRTUAL (1) and ITIMER_PROF
/// (2): one timer of this module for each, of the process that made it.
static ITIMERS: Mutex<[(c_int, usize); 2]> = Mutex::new([(0, 0); 2]);

/// Sets (`set`) or reads ITIMER_VIRTUAL or ITIMER_PROF (`which` 1 or 2): the
/// setting before, the time left and the interval in nanoseconds. The
/// timer sends SIGVTALRM or SIGPROF to the process when `value_ns` of the
/// time its threads ran have passed, and then every `interval_ns`.
pub fn interval_timer(which: c_int, set: bool, value_ns: u64, interval_ns: u64) -> Result<[u64; 2], Errno> {
    use crate::header::unistd::getpid;
    let index = which as usize - 1;
    let me = getpid();
    let mut table = ITIMERS.lock();
    let (owner, address) = table[index];
    // A child of fork has none of the helper threads.
    let existing = (owner == me && address != 0).then_some(address);
    let timer = match existing {
        Some(address) => address as *const Timer,
        None if !set => return Ok([0, 0]),
        None if value_ns == 0 => return Ok([0, 0]),
        None => {
            let mut event = unsafe { core::mem::zeroed::<sigevent>() };
            event.sigev_notify = SIGEV_SIGNAL;
            event.sigev_signo = if which == 1 { 26 } else { 27 };
            let id = create(CLOCK_PROCESS_CPUTIME_ID, &event)? as usize;
            table[index] = (me, id & ADDRESS);
            (id & ADDRESS) as *const Timer
        }
    };
    drop(table);
    let id = (timer as usize | TAG | ON_CPU) as timer_t;
    let before = if set {
        let value = itimerspec {
            it_interval: to_timespec(interval_ns),
            it_value: to_timespec(value_ns),
        };
        settime(id, 0, &value, true).and_then(Result::ok)
    } else {
        gettime(id)
    };
    let before = before.unwrap_or_default();
    Ok([to_ns(&before.it_value), to_ns(&before.it_interval)])
}
