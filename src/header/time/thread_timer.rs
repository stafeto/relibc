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
use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    mem::MaybeUninit,
    ops::Deref,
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
    sync::{Mutex, MutexGuard, futex_wait},
};

/// For stafeto's probes: a function the next `timer_settime` on a timer of
/// this module runs after it has found the timer and before it locks it. No
/// shipped library has it.
#[cfg(feature = "probe-timer-hold")]
mod probe {
    use core::sync::atomic::{AtomicUsize, Ordering};

    static HOLD: AtomicUsize = AtomicUsize::new(0);

    /// cbindgen:ignore
    #[unsafe(no_mangle)]
    pub extern "C" fn stafeto_probe_timer_hold(run: extern "C" fn()) {
        HOLD.store(run as usize, Ordering::Release);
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
    /// `coalesced` again after a refusal; `u64::MAX`: the next expiry of a
    /// periodic timer does.
    held: u64,
}

struct Timer {
    clock: clockid_t,
    /// The clock is a CPU-time clock: `next` is in its nanoseconds.
    cpu: bool,
    event: sigevent,
    inner: Mutex<Inner>,
    /// The `timer_t` of the place in the service, 0 when the timer has none.
    remote: AtomicUsize,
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
    /// The calls in progress on the timer: the helper frees it when there is
    /// none. Only the helper frees, since a caller may be a signal handler.
    users: AtomicU32,
}

/// The notice threads of one timer that may be alive together.
const MAX_NOTICES: u32 = 1;

/// How long the helper of a timer that fires once waits after a refused
/// notice thread before it asks again (ns).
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

/// The clock `next` of a timer is on.
fn base(timer: &Timer, inner: &Inner) -> clockid_t {
    if timer.cpu {
        timer.clock
    } else if inner.calendar {
        CLOCK_REALTIME
    } else {
        CLOCK_MONOTONIC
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

/// A call in progress on a timer. Its drop is the call's last touch of the
/// timer, so it is declared before the guard of the timer's lock.
struct Use(&'static Timer);

impl Deref for Use {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.0
    }
}

impl Drop for Use {
    fn drop(&mut self) {
        self.0.users.fetch_sub(1, Ordering::Release);
    }
}

/// The lock of a timer that is not deleted.
fn lock_live(timer: &Timer) -> Option<MutexGuard<'_, Inner>> {
    let inner = timer.inner.lock();
    #[cfg(feature = "break-timer-gone")]
    return Some(inner);
    #[cfg(not(feature = "break-timer-gone"))]
    (!timer.gone.load(Ordering::Acquire)).then_some(inner)
}

/// The addresses of the timers that exist (made, not yet freed by their
/// helper). A child of `fork` has none: the helpers are not in it. `fork`
/// takes this lock after the one of ITIMERS and before the locks of the timers.
static REGISTRY: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// The timer of an identifier of this module, if it is one and exists. It
/// stays until the returned value goes, whatever another thread does; a
/// deleted one says `gone` under its lock.
fn timer_of(id: timer_t) -> Option<Use> {
    let id = id as usize;
    if id & TAG == 0 {
        return None;
    }
    let address = id & !TAG;
    let registry = REGISTRY.lock();
    if !registry.contains(&address) {
        return None;
    }
    // The helper takes this lock to unregister before it looks at `users`.
    let timer = unsafe { &*(address as *const Timer) };
    timer.users.fetch_add(1, Ordering::Relaxed);
    Some(Use(timer))
}

fn unregister(address: usize) {
    let mut registry = REGISTRY.lock();
    if let Some(at) = registry.iter().position(|&a| a == address) {
        registry.swap_remove(at);
    }
}

/// `fork`, in the parent before the copy: the locks of the timers (ITIMERS,
/// REGISTRY, each timer's), always in this order, so that no thread of the
/// parent holds one in the child. The helpers wait on them meanwhile.
pub(crate) unsafe fn fork_prepare() {
    unsafe {
        ITIMERS.manual_lock();
        let registry = REGISTRY.manual_lock();
        for &address in registry.iter() {
            (*(address as *const Timer)).inner.manual_lock();
        }
    }
}

unsafe fn fork_release() {
    unsafe {
        let registry = &*REGISTRY.as_ptr();
        for &address in registry.iter() {
            (*(address as *const Timer)).inner.manual_unlock();
        }
        REGISTRY.manual_unlock();
        ITIMERS.manual_unlock();
    }
}

/// `fork`, in the parent after the copy.
pub(crate) unsafe fn fork_parent() {
    unsafe { fork_release() };
}

/// `fork`, in the child: the timers are not inherited, and the helpers that
/// kept them are not in the child.
pub(crate) unsafe fn fork_child() {
    unsafe {
        fork_release();
        REGISTRY.lock().clear();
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
/// threads. A notice that is still running keeps the expiries, and its end
/// wakes the helper, so the function never runs beside itself and the notices
/// stay in order.
fn give(timer: &Timer, seen: u32, count: u64) {
    let mut inner = timer.inner.lock();
    // A new setting made since the count was taken (it raised the epoch
    // under the lock) ends the expiry of the old.
    if timer.epoch.load(Ordering::SeqCst) != seen {
        return;
    }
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
    drop(inner);
    if unsafe { aio::notify_event_counted(&timer.event, Some(timer.notices.clone())) } {
        return;
    }
    // A refused notice leaves its expiry and its overrun to a later one,
    // unless a new setting ended them meanwhile.
    let mut inner = timer.inner.lock();
    if timer.epoch.load(Ordering::SeqCst) == seen {
        inner.coalesced = inner
            .coalesced
            .saturating_add(overrun as u64)
            .saturating_add(1);
        inner.held = if inner.interval > 0 {
            u64::MAX
        } else {
            now(CLOCK_MONOTONIC).saturating_add(RETRY)
        };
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
        let until = {
            let mut inner = timer.inner.lock();
            if timer.gone.load(Ordering::Acquire) {
                drop(inner);
                unregister(arg as usize);
                // Nobody gets a new use of an unregistered timer.
                #[cfg(not(feature = "break-timer-users"))]
                while timer.users.load(Ordering::Acquire) != 0 {
                    let look = to_timespec(now(CLOCK_MONOTONIC) + 1_000_000);
                    futex_wait(&timer.users, timer.users.load(Ordering::Acquire), Some(&look));
                }
                drop(unsafe { Box::from_raw(arg.cast::<Timer>()) });
                return ptr::null_mut();
            }
            let seen = timer.epoch.load(Ordering::SeqCst);
            let at = if inner.armed {
                now(base(timer, &inner))
            } else {
                0
            };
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
                    if timer.event.sigev_notify != SIGEV_THREAD {
                        inner.overrun = 0;
                    }
                    1
                };
                drop(inner);
                // A new setting made since the count was taken (it raised
                // the epoch under the lock) ends the expiry of the old: no
                // notice of the old setting comes after the new one.
                if timer.epoch.load(Ordering::SeqCst) != seen {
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
                continue;
            }
            if waiting && inner.held != u64::MAX && now(CLOCK_MONOTONIC) >= inner.held {
                drop(inner);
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
                Some(now(CLOCK_MONOTONIC) + (left / 4).max(1_000_000))
            } else if inner.calendar {
                Some(now(CLOCK_MONOTONIC) + (inner.next - at).min(LOOK))
            } else {
                Some(inner.next)
            };
            if waiting && inner.held != u64::MAX {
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
        inner: Mutex::new(Inner {
            armed: false,
            calendar: false,
            next: 0,
            interval: 0,
            overrun: 0,
            coalesced: 0,
            held: 0,
        }),
        remote: AtomicUsize::new(0),
        epoch: AtomicU32::new(0),
        gone: AtomicBool::new(false),
        notices: Arc::new(aio::Notices::default()),
        users: AtomicU32::new(0),
    }));
    let id = (timer as usize | TAG) as timer_t;
    REGISTRY.lock().push(timer as usize);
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
                unregister(timer as usize);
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
        unregister(timer as usize);
        drop(unsafe { Box::from_raw(timer) });
        return Err(Errno(crate::header::errno::EAGAIN));
    }
    unsafe { pthread_detach(thread.assume_init()) };
    Ok(id)
}

fn remaining(timer: &Timer, inner: &Inner) -> itimerspec {
    let at = now(base(timer, inner));
    let quiet = timer.event.sigev_notify == SIGEV_NONE;
    itimerspec {
        it_interval: to_timespec(inner.interval),
        it_value: to_timespec(time_left(inner.armed, inner.next, inner.interval, at, quiet)),
    }
}

pub fn gettime(id: timer_t) -> Option<itimerspec> {
    let timer = timer_of(id)?;
    let inner = lock_live(&timer)?;
    Some(remaining(&timer, &inner))
}

pub fn getoverrun(id: timer_t) -> Option<c_int> {
    let timer = timer_of(id)?;
    let inner = lock_live(&timer)?;
    let remote = timer.remote.load(Ordering::Acquire);
    if remote != 0 {
        drop(inner);
        // The service counts the overrun of the signal it sends.
        return Some(Sys::timer_getoverrun(remote as timer_t).unwrap_or(0));
    }
    Some(inner.overrun)
}

pub fn delete(id: timer_t) -> Option<()> {
    let timer = timer_of(id)?;
    // A second deletion finds `gone` under the lock and answers as for no
    // timer, so the place in the service is given back once.
    let inner = lock_live(&timer)?;
    let remote = timer.remote.load(Ordering::Acquire);
    timer.gone.store(true, Ordering::Release);
    changed(&timer);
    drop(inner);
    if remote != 0 {
        let _ = Sys::timer_delete(remote as timer_t);
    }
    Some(())
}

/// The old setting, or the error number for a value that is no good.
pub fn settime(id: timer_t, flags: c_int, value: &itimerspec) -> Option<Result<itimerspec, Errno>> {
    let timer = timer_of(id)?;
    if !valid(&value.it_value) || !valid(&value.it_interval) {
        return Some(Err(Errno(EINVAL)));
    }
    #[cfg(feature = "probe-timer-hold")]
    probe::held();
    let mut inner = lock_live(&timer)?;
    let old = remaining(&timer, &inner);
    let mono = now(if timer.cpu { timer.clock } else { CLOCK_MONOTONIC });
    if value.it_value.tv_sec == 0 && value.it_value.tv_nsec == 0 {
        inner.armed = false;
        inner.coalesced = 0;
        inner.held = 0;
    } else {
        let given = to_ns(&value.it_value);
        let absolute = flags & TIMER_ABSTIME != 0;
        inner.calendar = absolute && !timer.cpu && timer.clock == CLOCK_REALTIME;
        inner.next = if absolute {
            given
        } else {
            mono.saturating_add(given)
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
    timer.epoch.fetch_add(1, Ordering::SeqCst);
    drop(inner);
    timer.notices.ring();
    if remote != 0 {
        // A new setting starts a new signal: the service forgets the overrun
        // of the last (a disarming of its place, which never arms).
        let _ = Sys::timer_settime(remote as timer_t, 0, &itimerspec::default(), None);
    }
    Some(Ok(old))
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
            table[index] = (me, id & !TAG);
            (id & !TAG) as *const Timer
        }
    };
    drop(table);
    let timer = unsafe { &*timer };
    let before = {
        let inner = timer.inner.lock();
        remaining(timer, &inner)
    };
    if set {
        let value = itimerspec {
            it_interval: to_timespec(interval_ns),
            it_value: to_timespec(value_ns),
        };
        let id = (timer as *const Timer as usize | TAG) as timer_t;
        settime(id, 0, &value);
        if value_ns == 0 {
            // A zero setting takes the timer off, interval and all.
            timer.inner.lock().interval = 0;
        }
    }
    Ok([to_ns(&before.it_value), to_ns(&before.it_interval)])
}
