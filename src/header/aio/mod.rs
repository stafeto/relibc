//! `aio.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/aio.h.html>.
//!
//! A request joins the queue of its descriptor and a thread of the library
//! carries the queue's requests out in order, one at a time; the thread ends
//! with the queue. A read of a descriptor that may keep it for ever (a pipe, a
//! socket, a terminal) has a queue of its own, so it holds back no write, also
//! when the peer waits for that write: such a descriptor may have two queues.
//! A request that has not begun can be cancelled. The end of
//! a request is published in the control block (`aio_error`, `aio_return`),
//! wakes `aio_suspend` and `lio_listio` and then notifies as the request's
//! `sigevent` asks. The queues are not inherited by a child of `fork`.
//!
//! A notice the system refuses for the moment stays with the thread of its
//! queue, which tries it again between the requests, oldest first, for a
//! second. A thread the function of SIGEV_THREAD needs is asked for again only
//! on EAGAIN. A notice not yet accepted is lost at `exec` and `exit`, and the
//! stack a program gives in the attributes stays the program's until the
//! notice has ended.
//!
//! `close`, `dup2` and `dup3` retire the queue of the number before it changes
//! hands (`retire`): the requests that have not begun end with ECANCELED, and
//! the one that runs ends on its own file. For a regular file, a block device,
//! a directory and a fast socket the call waits for that request. It waits as
//! long as the request takes: there is no time limit, also in a signal handler,
//! and a signal does not end the wait. Any other descriptor (a pipe, a socket,
//! a terminal) may keep a request for ever, so that request runs on a
//! duplicate of its own. A file that is waited for has no duplicate: the close
//! of any descriptor of a file drops the record locks the process holds on it.
//!
//! A request submitted while `close` waits gets a queue of its own, which
//! `close` retires too, in `RETIRE_PASSES` passes at most. Two gaps stay, and
//! a request submitted in one of them is the program's race with its own
//! `close`: between the last pass and the change of the number, and while a
//! first request has not yet made its queue.
//!
//! `close` is async-signal-safe. In a signal handler it takes no lock and
//! makes no memory call: it marks the queue and waits on the word of the
//! running request. The requests behind it are cancelled by the next call that
//! may take the lock (`settle`): a submission, `aio_cancel`, `aio_error`,
//! `aio_suspend`, the wait of `lio_listio`, a later `close`, or the thread of
//! the queue when the running request has ended.
//!
//! Limits of this: a loop that closes every number closes the duplicate of a
//! running request too; a `dup2` or `dup3` that fails after the queue was
//! retired leaves it cancelled; a handler that already runs at the first
//! request of the process is not counted; and every queue has a thread, so
//! about 60 queues at once is what the places for threads allow (about 30
//! sockets that are read and written), beside AIO_MAX.

use alloc::{boxed::Box, collections::VecDeque, vec::Vec};
use core::{
    mem::MaybeUninit,
    ptr,
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

#[cfg(stafeto)]
use crate::header::pthread::with_cleanup;
// Declared there: a declaration here would go into `aio.h`.
#[cfg(stafeto)]
use crate::platform::sys::{
    stafeto_fd_data, stafeto_in_handler, stafeto_sigqueue_asyncio, stafeto_track_handlers,
};
use crate::{
    error::Errno,
    header::{
        bits_sigset_t::sigset_t,
        errno::{EAGAIN, EBADF, ECANCELED, EINPROGRESS, EINTR, EINVAL, EIO, ESPIPE, ETIMEDOUT},
        fcntl::{F_DUPFD_CLOEXEC, F_GETFL, O_APPEND, O_DSYNC, O_SYNC, fcntl},
        pthread::{pthread_create, pthread_detach},
        signal::{
            SIG_BLOCK, SIG_SETMASK, SIGEV_SIGNAL, SIGEV_THREAD, pthread_sigmask, sigevent,
            sigfillset, sigqueue, sigval,
        },
        sys_stat::{S_IFBLK, S_IFDIR, S_IFMT, S_IFREG, fstat, stat},
        time::{CLOCK_MONOTONIC, clock_gettime, nanosleep, timespec},
        unistd::{fdatasync, fsync, getpid, pread, pwrite, read, write},
    },
    out::Out,
    platform::{
        self, Pal, Sys,
        types::{
            c_char, c_int, c_long, c_ulonglong, c_void, off_t, pid_t, pthread_attr_t, pthread_t,
            size_t, ssize_t,
        },
    },
    sync::{Mutex, futex_wake},
};

/// The first number of a fast socket of the layer (`<stafeto/fast.h>`).
const FAST_BASE: c_int = 1 << 20;

pub const AIO_CANCELED: c_int = 0;
pub const AIO_NOTCANCELED: c_int = 1;
pub const AIO_ALLDONE: c_int = 2;

pub const LIO_READ: c_int = 0;
pub const LIO_WRITE: c_int = 1;
pub const LIO_NOP: c_int = 2;

pub const LIO_WAIT: c_int = 0;
pub const LIO_NOWAIT: c_int = 1;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/aio.h.html>.
#[repr(C)]
pub struct aiocb {
    // The layout of musl 1.2.5 for aarch64 (series 0.10): 168 bytes, aio_offset at 128.
    pub aio_fildes: c_int,
    pub aio_lio_opcode: c_int,
    pub aio_reqprio: c_int,
    pub aio_buf: *mut c_void,
    pub aio_nbytes: size_t,
    pub aio_sigevent: sigevent,
    __td: *mut c_void,
    __lock: [c_int; 2],
    /// The error of the request: 0 or an error number.
    __error: c_int,
    /// The value the operation gave.
    __return: ssize_t,
    pub aio_offset: off_t,
    __next: *mut c_void,
    __prev: *mut c_void,
    __dummy4: [c_char; 16],
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<aiocb>() == 168);
    assert!(core::mem::offset_of!(aiocb, aio_offset) == 128);
    assert!(core::mem::offset_of!(aiocb, aio_sigevent) == 32);
    assert!(core::mem::offset_of!(aiocb, aio_buf) == 16);
};

// The state word of a control block (`__error`): zero for a block that no
// request was made with, then the request in progress, the request that
// ended (3 and the error number), and its end taken by `aio_return`.
const NEW: c_int = 0;
const RUNNING: c_int = 1;
const TAKEN: c_int = 2;
const ENDED: c_int = 3;

/// The requests that wait or run at most ({AIO_MAX}).
pub const AIO_MAX: c_int = 128;

/// What a queued request does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Write,
    /// `aio_fsync` with O_SYNC.
    Sync,
    /// `aio_fsync` with O_DSYNC.
    DataSync,
}

/// The end of a `lio_listio` list that was started with LIO_NOWAIT and a
/// `sigevent`: the last request to end notifies. `left` counts the requests
/// that have not ended, and one for the call itself while it is queueing.
struct Group {
    left: AtomicUsize,
    notice: Notice,
}

/// A notice to give later: the `sigevent` and the thread attributes it points
/// to, as they were when the request was made. The program may change or
/// destroy them once it sees the end.
struct Notice {
    event: sigevent,
    attributes: Option<pthread_attr_t>,
}

impl Notice {
    /// # Safety
    /// The attributes of a SIGEV_THREAD `event` are null or initialized.
    unsafe fn of(event: &sigevent) -> Notice {
        // Deliberate breakage `break-aio-attr-by-pointer`: the pointer is read
        // when the notice is given.
        let attributes = if event.sigev_notify == SIGEV_THREAD
            && !event.sigev_notify_attributes.is_null()
            && !cfg!(feature = "break-aio-attr-by-pointer")
        {
            Some(unsafe { ptr::read(event.sigev_notify_attributes) })
        } else {
            None
        };
        Notice {
            event: event.clone(),
            attributes,
        }
    }
}

struct Job {
    cb: *mut aiocb,
    kind: Kind,
    group: *mut Group,
    notice: Notice,
}

/// The requests of one descriptor, in order, and the thread that carries
/// them out.
struct Lane {
    fd: c_int,
    /// The queue of the reads of a descriptor that is not `bounded`.
    reads: bool,
    /// The slot of the lane in `SLOTS`, which also names it.
    slot: usize,
    jobs: VecDeque<Job>,
    /// A request of the lane has begun and has not ended.
    running: bool,
}

struct State {
    lanes: Vec<Lane>,
    /// The process the lanes belong to: a child of `fork` has none of the
    /// threads.
    owner: pid_t,
}

// The pointers are the callers' control blocks, which they keep until the
// request ends.
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State {
    lanes: Vec::new(),
    owner: 0,
});

/// What `close` reads of a lane with no lock.
struct Slot {
    /// `FREE`, or `IN_USE` with the number of the lane and a serial, and
    /// `CLOSED` once the number was retired.
    word: AtomicU64,
    /// How the request that runs holds the number.
    running: AtomicU32,
}

const FREE: u64 = 0;
const IN_USE: u64 = 1 << 62;
const CLOSED: u64 = 1 << 63;

// The states of `Slot::running`.
/// No request runs, or the one that runs is on a duplicate of its own.
const IDLE: u32 = 0;
/// A request has begun and the kind of its descriptor is not known yet.
const STARTING: u32 = 1;
/// The request that runs uses the number.
const ON_NUMBER: u32 = 2;
/// The request is done with the number; its end is not published yet.
const ENDING: u32 = 3;

/// The lanes at most: those of the requests that are outstanding, and those
/// whose threads are about to end.
const SLOT_COUNT: usize = 2 * AIO_MAX as usize;

static SLOTS: [Slot; SLOT_COUNT] = [const {
    Slot {
        word: AtomicU64::new(FREE),
        running: AtomicU32::new(IDLE),
    }
}; SLOT_COUNT];

/// The slots in use: zero in a program that never used this module, which
/// pays one load of this word for `close`, `dup2` and `dup3`.
static LIVE: AtomicUsize = AtomicUsize::new(0);

static SERIAL: AtomicU32 = AtomicU32::new(0);

/// A `close` in a signal handler marked a queue and left its requests for the
/// next call that may take the lock.
static STALE: AtomicBool = AtomicBool::new(false);

/// The passes of `retire` at most, so that a thread that submits without end on
/// a number being closed does not hold `close` for ever.
const RETIRE_PASSES: usize = 16;

/// The layer's `fcntl` command: F_DUPFD with close-on-exec and close-on-fork
/// set in the same step.
const F_DUPFD_PRIVATE: c_int = 1101;

/// The minimum number of the duplicate of a running request: above the
/// numbers a program counts on, where the limit of the process allows.
const COPY_MINIMUM: c_int = 512;

fn closed(slot: usize) -> bool {
    SLOTS[slot].word.load(Ordering::SeqCst) & CLOSED != 0
}

fn set_running(slot: usize, state: u32) {
    SLOTS[slot].running.store(state, Ordering::SeqCst);
    futex_wake(&SLOTS[slot].running, i32::MAX);
}

/// A free slot for the lane of `fd`, marked in use. The caller holds the lock
/// of the lanes.
fn take_slot(fd: c_int) -> Option<usize> {
    let at = SLOTS
        .iter()
        .position(|s| s.word.load(Ordering::Relaxed) == FREE)?;
    let serial = u64::from(SERIAL.fetch_add(1, Ordering::Relaxed) & 0x3fff_ffff);
    SLOTS[at].running.store(IDLE, Ordering::Relaxed);
    LIVE.fetch_add(1, Ordering::SeqCst);
    SLOTS[at].word.store(
        IN_USE | serial << 32 | u64::from(fd as u32),
        Ordering::SeqCst,
    );
    Some(at)
}

/// The slot of a lane that is gone. The caller holds the lock of the lanes.
fn free_slot(slot: usize) {
    SLOTS[slot].word.store(FREE, Ordering::SeqCst);
    set_running(slot, IDLE);
    LIVE.fetch_sub(1, Ordering::SeqCst);
}

fn free_all_slots() {
    for slot in &SLOTS {
        slot.word.store(FREE, Ordering::SeqCst);
        slot.running.store(IDLE, Ordering::SeqCst);
    }
    LIVE.store(0, Ordering::SeqCst);
    STALE.store(false, Ordering::SeqCst);
}

/// Takes the requests that have not begun out of `jobs` and ends them with
/// ECANCELED. The notices go to `told`, for after the lock.
unsafe fn cancel_queued(jobs: &mut VecDeque<Job>, told: &mut Vec<Job>) {
    while let Some(job) = jobs.pop_front() {
        unsafe { publish(job.cb, ECANCELED, -1) };
        told.push(job);
    }
}

/// Whether any queue exists.
#[cfg(stafeto)]
pub(crate) fn in_use() -> bool {
    LIVE.load(Ordering::SeqCst) != 0
}

/// Whether `word` is a lane of the number `fd`.
fn of_number(word: u64, fd: c_int) -> bool {
    word & (IN_USE | u64::from(u32::MAX)) == IN_USE | u64::from(fd as u32)
}

/// Marks every lane of the number that is not marked yet: whether there was one.
#[cfg(stafeto)]
fn mark(fd: c_int) -> bool {
    let mut marked = false;
    for slot in &SLOTS {
        let mut word = slot.word.load(Ordering::SeqCst);
        while of_number(word, fd) && word & CLOSED == 0 {
            match slot.word.compare_exchange(
                word,
                word | CLOSED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => {
                    marked = true;
                    break;
                }
                Err(now) => word = now,
            }
        }
    }
    marked
}

/// Waits until no marked lane of the number has a request on the number. A
/// signal handler does not wait for the publication of its end, which takes
/// the lock.
#[cfg(stafeto)]
fn wait_for_number(fd: c_int, handler: bool) {
    for slot in &SLOTS {
        loop {
            let word = slot.word.load(Ordering::SeqCst);
            if !of_number(word, fd) || word & CLOSED == 0 {
                break;
            }
            let running = slot.running.load(Ordering::SeqCst);
            let wait = match running {
                STARTING | ON_NUMBER => true,
                ENDING => !handler,
                _ => false,
            };
            // Deliberate breakage `break-aio-close-no-wait`.
            if !wait || cfg!(feature = "break-aio-close-no-wait") && running != STARTING {
                break;
            }
            let _ = unsafe {
                Sys::futex_wait(
                    ptr::from_ref(&slot.running).cast_mut().cast(),
                    running,
                    None,
                )
            };
        }
    }
}

/// Ends the requests that have not begun in the marked lanes, and tells of
/// them. Signals are blocked all along: a handler that left by `siglongjmp`
/// would keep the lock of the lanes.
#[cfg(stafeto)]
fn sweep() {
    let before = block_signals();
    let mut told = Vec::new();
    {
        let mut state = lock();
        STALE.store(false, Ordering::SeqCst);
        for lane in &mut state.lanes {
            if closed(lane.slot) {
                unsafe { cancel_queued(&mut lane.jobs, &mut told) };
            }
        }
    }
    for job in told {
        unsafe { tell(job) };
    }
    unsafe { pthread_sigmask(SIG_SETMASK, &before, ptr::null_mut()) };
}

/// The work a `close` in a handler left, done by a call that may take the lock.
fn settle() {
    // Deliberate breakage `break-aio-closed-kept`: it is left to the thread of
    // the queue.
    #[cfg(stafeto)]
    if STALE.load(Ordering::SeqCst)
        && !cfg!(feature = "break-aio-closed-kept")
        && unsafe { stafeto_in_handler() } == 0
    {
        sweep();
    }
}

/// `close`, `dup2` and `dup3`, before the number `fd` changes hands.
#[cfg(stafeto)]
pub(crate) fn retire(fd: c_int) {
    if LIVE.load(Ordering::SeqCst) == 0 {
        return;
    }
    // Deliberate breakage `break-aio-close-keeps-queue`: the queue of the
    // number stays as it is.
    if cfg!(feature = "break-aio-close-keeps-queue") {
        return;
    }
    let marked = mark(fd);
    if !marked && !STALE.load(Ordering::SeqCst) {
        return;
    }
    // Deliberate breakage `break-aio-close-handler-locks`: a handler takes
    // the lock of the lanes, which the thread under it may hold.
    let handler =
        !cfg!(feature = "break-aio-close-handler-locks") && unsafe { stafeto_in_handler() } != 0;
    if handler {
        let mut found = marked;
        let mut passes = 0;
        while found {
            STALE.store(true, Ordering::SeqCst);
            // A waiter in `aio_suspend` looks again and cancels the rest.
            EPOCH.fetch_add(1, Ordering::SeqCst);
            futex_wake(&EPOCH, i32::MAX);
            wait_for_number(fd, true);
            passes += 1;
            found = passes <= RETIRE_PASSES && mark(fd);
        }
        return;
    }
    // A request submitted during a wait has a lane of its own: pass again
    // until a pass finds none.
    for _ in 0..RETIRE_PASSES {
        sweep();
        wait_for_number(fd, false);
        if !mark(fd) {
            return;
        }
    }
    sweep();
    wait_for_number(fd, false);
}

/// Whether the request has ended (a block that was never used has not).
fn ended(cb: *const aiocb) -> bool {
    state_of(cb).load(Ordering::Acquire) >= ENDED
}

/// Counts the ends of requests: a waiter sleeps while it is unchanged.
static EPOCH: AtomicU32 = AtomicU32::new(0);

fn lock() -> crate::sync::MutexGuard<'static, State> {
    let mut state = STATE.lock();
    let me = getpid();
    if state.owner != me {
        state.lanes.clear();
        free_all_slots();
        state.owner = me;
    }
    state
}

/// `fork`, in the parent before the copy: no thread of the parent holds the
/// lock of the lanes in the child. (The lock comes before the locks of the
/// timers, which the notice of a request may take.)
#[cfg(stafeto)]
pub(crate) unsafe fn fork_prepare() {
    unsafe { STATE.manual_lock() };
}

/// `fork`, in the parent after the copy.
#[cfg(stafeto)]
pub(crate) unsafe fn fork_parent() {
    unsafe { STATE.manual_unlock() };
}

/// `fork`, in the child: it has none of the threads of the lanes.
#[cfg(stafeto)]
pub(crate) unsafe fn fork_child() {
    unsafe {
        let state = &mut *STATE.as_ptr();
        state.lanes.clear();
        free_all_slots();
        state.owner = getpid();
        STATE.manual_unlock();
    }
}

fn state_of(cb: *const aiocb) -> &'static AtomicI32 {
    unsafe { AtomicI32::from_ptr(ptr::addr_of!((*cb).__error).cast_mut()) }
}

/// Tells of the end as a sigevent asks: a signal to the process, or the
/// function of SIGEV_THREAD run in a thread of its own.
pub(crate) unsafe fn notify_event(event: &sigevent) {
    let _ = unsafe { notify_event_counted(event, None) };
}

/// The notice threads of one timer: how many have not ended, and the word
/// the timer's helper sleeps on.
#[derive(Default)]
pub(crate) struct Notices {
    pub(crate) alive: AtomicU32,
    pub(crate) bell: AtomicU32,
}

impl Notices {
    /// Wakes the helper to look at its timer.
    pub(crate) fn ring(&self) {
        self.bell.fetch_add(1, Ordering::SeqCst);
        futex_wake(&self.bell, 1);
    }

    /// A notice thread ended, or was refused.
    fn ended(&self) {
        self.alive.fetch_sub(1, Ordering::AcqRel);
        self.ring();
    }
}

#[cfg(stafeto)]
extern "C" fn notice_ended(raw: *mut c_void) {
    let notices = unsafe { alloc::sync::Arc::from_raw(raw.cast_const().cast::<Notices>()) };
    notices.ended();
}

/// `notify_event` for a timer: `flight` counts the threads of its notices
/// that have not ended (the caller raised it for this one; the thread's end,
/// or a refused creation, lowers it). False when the thread of the function
/// was refused: the notice was not given.
pub(crate) unsafe fn notify_event_counted(
    event: &sigevent,
    flight: Option<alloc::sync::Arc<Notices>>,
) -> bool {
    unsafe { notify(event, flight) }.is_ok()
}

/// The notice of `event`: the error of `pthread_create` when the thread of the
/// function was refused.
unsafe fn notify(event: &sigevent, flight: Option<alloc::sync::Arc<Notices>>) -> Result<(), c_int> {
    if event.sigev_notify == SIGEV_SIGNAL && event.sigev_signo != 0 {
        sigqueue(getpid(), event.sigev_signo, event.sigev_value);
    }
    #[cfg(stafeto)]
    if event.sigev_notify == SIGEV_THREAD
        && let Some(function) = event.sigev_notify_function
    {
        type Call = (
            extern "C" fn(sigval),
            sigval,
            Option<alloc::sync::Arc<Notices>>,
        );
        extern "C" fn run(arg: *mut c_void) -> *mut c_void {
            let (function, value, flight) = *unsafe { Box::from_raw(arg.cast::<Call>()) };
            // The count of the timer's live notices goes down when the thread
            // ends, whether the function returns, calls pthread_exit or is
            // cancelled: a cleanup handler under those of the function does
            // it, and nothing can refuse it. The destructors of the thread's
            // keys run after, so the next notice may run beside them.
            match flight {
                Some(notices) => {
                    let raw = alloc::sync::Arc::into_raw(notices)
                        .cast::<c_void>()
                        .cast_mut();
                    with_cleanup(notice_ended, raw, || function(value));
                    notice_ended(raw);
                }
                None => function(value),
            }
            ptr::null_mut()
        }
        let call = Box::into_raw(Box::new((function, event.sigev_value, flight)));
        let mut thread = MaybeUninit::<pthread_t>::uninit();
        let made = unsafe {
            pthread_create(
                thread.as_mut_ptr(),
                event.sigev_notify_attributes.cast_const().cast(),
                run,
                call.cast(),
            )
        };
        if made == 0 {
            unsafe { pthread_detach(thread.assume_init()) };
        } else {
            let call = unsafe { Box::from_raw(call) };
            if let Some(flight) = &call.2 {
                flight.ended();
            }
            return Err(made);
        }
    }
    Ok(())
}

/// Publishes the end of a request: the value, then the error, which tells a
/// reader that the value is there; then the waiters are woken.
unsafe fn publish(cb: *mut aiocb, error: c_int, value: ssize_t) {
    unsafe { ptr::addr_of_mut!((*cb).__return).write_volatile(value) };
    state_of(cb).store(ENDED + error, Ordering::Release);
    EPOCH.fetch_add(1, Ordering::SeqCst);
    futex_wake(&EPOCH, i32::MAX);
}

/// A request of a list that was not queued: its end, which wakes the waiters as
/// any end does.
unsafe fn refused(cb: *mut aiocb, error: c_int) {
    // Deliberate breakage `break-aio-refused-silent`: the waiters sleep on.
    if cfg!(feature = "break-aio-refused-silent") {
        unsafe { (*cb).__return = -1 };
        state_of(cb).store(ENDED + error, Ordering::Release);
        return;
    }
    unsafe { publish(cb, error, -1) };
}

/// The request that runs in the lane of `slot` has ended with `error` and
/// `value`: published, then told as its `sigevent` and the end of its list
/// ask. The control block is not touched after it is published (the caller
/// may free it), so the notification is copied first. The lane is idle in the
/// same step that publishes the end, so `aio_cancel` counts a request as
/// running exactly as long as `aio_error` does, and never while its notice is
/// on the way.
unsafe fn finish_running(slot: usize, job: Job, error: c_int, value: ssize_t, held: &mut Held) {
    {
        let mut state = lock();
        if let Some(lane) = state.lanes.iter_mut().find(|l| l.slot == slot) {
            lane.running = false;
        }
        unsafe { publish(job.cb, error, value) };
        set_running(slot, IDLE);
    }
    unsafe { held.add(job) };
}

/// The notices of a request whose end is published, tried once: for a
/// program's own thread, in `aio_cancel`, `close` or `lio_listio`. The lock of
/// the lanes is free: a notice makes a thread or sends a signal. A refused
/// notice is lost, and `aio_error` still tells the end.
unsafe fn tell(job: Job) {
    let _ = unsafe { deliver(&job.notice) };
    if let Some(notice) = unsafe { group_done(job.group) } {
        let _ = unsafe { deliver(&notice) };
    }
}

/// How long the thread of a queue sleeps between two tries of a refused notice
/// when it has no request.
const NOTICE_NAP_NS: c_long = 10_000_000;

/// The notice of `event`: the error of the refusal.
unsafe fn send(event: &sigevent) -> Result<(), c_int> {
    if event.sigev_notify == SIGEV_SIGNAL && event.sigev_signo != 0 {
        return queue_signal(event);
    }
    unsafe { notify(event, None) }
}

/// The signal of a notice, with SI_ASYNCIO for its code.
fn queue_signal(event: &sigevent) -> Result<(), c_int> {
    // Deliberate breakage `break-aio-notice-code`: the code of sigqueue.
    #[cfg(stafeto)]
    if !cfg!(feature = "break-aio-notice-code") {
        // The bytes of the union, as the program stored them.
        let value = unsafe { event.sigev_value.sival_ptr } as usize as u64;
        let result = unsafe { stafeto_sigqueue_asyncio(event.sigev_signo, value) };
        return if result < 0 { Err(-result) } else { Ok(()) };
    }
    platform::ERRNO.set(0);
    if sigqueue(getpid(), event.sigev_signo, event.sigev_value) == 0 {
        Ok(())
    } else {
        Err(platform::ERRNO.get())
    }
}

/// One try of the notice, with the attributes the request kept.
unsafe fn deliver(notice: &Notice) -> Result<(), c_int> {
    let mut event = notice.event.clone();
    // A copy of the request's copy: `pthread_attr_t` is plain data.
    let mut attributes = notice
        .attributes
        .as_ref()
        .map(|kept| unsafe { ptr::read(kept) });
    if let Some(attributes) = &mut attributes {
        event.sigev_notify_attributes = attributes;
    }
    unsafe { send(&event) }
}

/// The notice of the list `group` belongs to, when this request ends the list.
unsafe fn group_done(group: *mut Group) -> Option<Notice> {
    if group.is_null() {
        return None;
    }
    if unsafe { (*group).left.fetch_sub(1, Ordering::AcqRel) } == 1 {
        Some(unsafe { Box::from_raw(group) }.notice)
    } else {
        None
    }
}

fn now() -> timespec {
    let mut now = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { clock_gettime(CLOCK_MONOTONIC, &mut now) };
    now
}

fn nap() {
    let nap = timespec {
        tv_sec: 0,
        tv_nsec: NOTICE_NAP_NS,
    };
    unsafe { nanosleep(&nap, ptr::null_mut()) };
}

/// The notices a queue's thread has not got rid of, oldest first, each with the
/// end of its patience, a second after it was put here.
#[derive(Default)]
struct Held(VecDeque<(Notice, timespec)>);

impl Held {
    /// The notices of a request whose end is published.
    unsafe fn add(&mut self, job: Job) {
        self.push(job.notice);
        if let Some(notice) = unsafe { group_done(job.group) } {
            self.push(notice);
        }
        unsafe { self.give() };
    }

    fn push(&mut self, notice: Notice) {
        let mut until = now();
        until.tv_sec += 1;
        self.0.push_back((notice, until));
    }

    /// Gives what the system takes, in order: the first refusal for the moment
    /// ends the pass, unless the patience with that notice is over. It does
    /// not sleep. Deliberate breakage `break-aio-notice-once`: one try each.
    unsafe fn give(&mut self) {
        while let Some((notice, until)) = self.0.front() {
            let refused = unsafe { deliver(notice) } == Err(EAGAIN);
            let late = {
                let at = now();
                (at.tv_sec, at.tv_nsec) >= (until.tv_sec, until.tv_nsec)
            };
            if refused && !late && !cfg!(feature = "break-aio-notice-once") {
                // Deliberate breakage `break-aio-notice-naps`: the requests
                // wait with the notice.
                if cfg!(feature = "break-aio-notice-naps") {
                    nap();
                    continue;
                }
                return;
            }
            self.0.pop_front();
        }
    }

    /// Gives the rest before the thread ends.
    unsafe fn finish(&mut self) {
        while !self.0.is_empty() {
            unsafe { self.give() };
            if !self.0.is_empty() {
                nap();
            }
        }
    }
}

/// Blocks every signal: the mask as it was.
fn block_signals() -> sigset_t {
    let mut set = MaybeUninit::<sigset_t>::uninit();
    let mut before = MaybeUninit::<sigset_t>::zeroed();
    unsafe {
        sigfillset(set.as_mut_ptr());
        pthread_sigmask(SIG_BLOCK, set.as_ptr(), before.as_mut_ptr());
        before.assume_init()
    }
}

/// Carries a read or a write out; the position is the request's, and a file
/// that has none (a pipe, a terminal) is read or written where it is.
unsafe fn transfer(cb: *mut aiocb, kind: Kind, fd: c_int) -> (c_int, ssize_t) {
    let request = unsafe { &*cb };
    platform::ERRNO.set(0);
    // A file opened for appending gets the data at its end, wherever the
    // request's offset points.
    let append = kind == Kind::Write && unsafe { fcntl(fd, F_GETFL, 0) } & O_APPEND != 0;
    let mut done = unsafe {
        if append {
            write(fd, request.aio_buf, request.aio_nbytes)
        } else if kind == Kind::Read {
            pread(fd, request.aio_buf, request.aio_nbytes, request.aio_offset)
        } else {
            pwrite(fd, request.aio_buf, request.aio_nbytes, request.aio_offset)
        }
    };
    if done < 0 && platform::ERRNO.get() == ESPIPE {
        done = unsafe {
            if kind == Kind::Read {
                read(fd, request.aio_buf, request.aio_nbytes)
            } else {
                write(fd, request.aio_buf, request.aio_nbytes)
            }
        };
    }
    if done < 0 {
        (platform::ERRNO.get(), -1)
    } else {
        (0, done)
    }
}

/// Whether a request on `fd` ends in bounded time with no duplicate: a file,
/// a block device, a directory, or a fast socket, which never blocks and has
/// no duplicate. A bad descriptor ends at once with its error.
fn bounded(fd: c_int) -> bool {
    if fd >= FAST_BASE {
        return true;
    }
    // A file of `/data` is known from the layer's table: `fstat` would wait
    // behind a lease on the file, and `aio_read` with it.
    #[cfg(stafeto)]
    if unsafe { stafeto_fd_data(fd) } != 0 {
        return true;
    }
    let mut status = MaybeUninit::<stat>::uninit();
    if unsafe { fstat(fd, status.as_mut_ptr()) } != 0 {
        return true;
    }
    let kind = unsafe { status.assume_init() }.st_mode & S_IFMT;
    kind == S_IFREG || kind == S_IFBLK || kind == S_IFDIR
}

/// A duplicate of `fd` that a child of `fork` and a new program do not get,
/// or the error number.
fn copy_of(fd: c_int) -> Result<c_int, c_int> {
    // Deliberate breakage `break-aio-copy-on-fork`: a child gets it.
    let command = if cfg!(feature = "break-aio-copy-on-fork") {
        F_DUPFD_CLOEXEC
    } else {
        F_DUPFD_PRIVATE
    };
    // The platform's call: the variadic `fcntl` reads no argument for a
    // command it does not know. Deliberate breakage `break-aio-copy-low`: the
    // lowest free number.
    let minimum = if cfg!(feature = "break-aio-copy-low") {
        0
    } else {
        COPY_MINIMUM as c_ulonglong
    };
    Sys::fcntl(fd, command, minimum)
        .or_else(|_| Sys::fcntl(fd, command, 3))
        .map_err(|Errno(errno)| errno)
}

/// Carries a request out on `fd`.
unsafe fn operate(job: &Job, fd: c_int) -> (c_int, ssize_t) {
    match job.kind {
        Kind::Read | Kind::Write => unsafe { transfer(job.cb, job.kind, fd) },
        Kind::Sync | Kind::DataSync => {
            let flushed = if job.kind == Kind::Sync {
                fsync(fd)
            } else {
                fdatasync(fd)
            };
            if flushed < 0 {
                (platform::ERRNO.get(), -1)
            } else {
                (0, 0)
            }
        }
    }
}

/// Carries out the request that runs in the lane of `slot`, whose number is
/// `fd` and held by the state `STARTING`.
unsafe fn carry_out(slot: usize, fd: c_int, job: Job, held: &mut Held) {
    // The kind is asked once, here, and decides what `close` does.
    let (error, value) = if bounded(fd) {
        set_running(slot, ON_NUMBER);
        let end = unsafe { operate(&job, fd) };
        set_running(slot, ENDING);
        end
    } else {
        match copy_of(fd) {
            Ok(copy) => {
                set_running(slot, IDLE);
                let end = unsafe { operate(&job, copy) };
                // The layer's close: the duplicate has no queue.
                let _ = Sys::close(copy);
                end
            }
            // Never on the bare number. Deliberate breakage
            // `break-aio-close-bare-number`.
            Err(_) if cfg!(feature = "break-aio-close-bare-number") => unsafe { operate(&job, fd) },
            Err(errno) => {
                set_running(slot, ENDING);
                (errno, -1)
            }
        }
    };
    unsafe { finish_running(slot, job, error, value, held) };
}

/// The thread of a lane: its requests in order, and the end of the lane
/// when none is left or the number was retired. Notices the system refused are
/// tried between the requests; a lane with notices left stays while it is
/// open, so a new request waits one nap at most.
extern "C" fn worker(arg: *mut c_void) -> *mut c_void {
    block_signals();
    let slot = arg as usize;
    let mut held = Held::default();
    loop {
        let mut told = Vec::new();
        unsafe { held.give() };
        let job = {
            let mut state = lock();
            let Some(at) = state.lanes.iter().position(|l| l.slot == slot) else {
                break;
            };
            let fd = state.lanes[at].fd;
            let next = !state.lanes[at].jobs.is_empty();
            if !next && !held.0.is_empty() && !closed(slot) {
                None
            } else {
                let begins = next && {
                    // Held before the look at the mark: `retire` marks and then
                    // looks at this word.
                    set_running(slot, STARTING);
                    !closed(slot)
                };
                match begins.then(|| state.lanes[at].jobs.pop_front()).flatten() {
                    Some(job) => {
                        state.lanes[at].running = true;
                        Some((fd, job))
                    }
                    None => {
                        unsafe { cancel_queued(&mut state.lanes[at].jobs, &mut told) };
                        state.lanes.swap_remove(at);
                        free_slot(slot);
                        drop(state);
                        for job in told {
                            unsafe { held.add(job) };
                        }
                        break;
                    }
                }
            }
        };
        match job {
            Some((fd, job)) => unsafe { carry_out(slot, fd, job, &mut held) },
            None => nap(),
        }
    }
    unsafe { held.finish() };
    ptr::null_mut()
}

/// Queues a request whose descriptor is checked; the error number if not.
unsafe fn submit(cb: *mut aiocb, kind: Kind, group: *mut Group) -> Result<(), c_int> {
    let request = unsafe { &mut *cb };
    // A descriptor that is no good (or not open for the operation) is the
    // error of the request, which the transfer finds, and not of this call.
    if kind == Kind::Read || kind == Kind::Write {
        if request.aio_offset < 0 || request.aio_reqprio < 0 {
            return Err(EINVAL);
        }
        if request.aio_nbytes > isize::MAX as size_t {
            return Err(EINVAL);
        }
    }
    settle();
    request.__return = -1;
    state_of(cb).store(RUNNING, Ordering::Release);
    let fd = request.aio_fildes;
    // Deliberate breakage `break-aio-one-queue`: such a read joins the writes.
    let reads = !cfg!(feature = "break-aio-one-queue") && kind == Kind::Read && !bounded(fd);
    let mut state = lock();
    let outstanding: usize = state
        .lanes
        .iter()
        .map(|l| l.jobs.len() + usize::from(l.running))
        .sum();
    if outstanding >= AIO_MAX as usize {
        state_of(cb).store(NEW, Ordering::Release);
        return Err(EAGAIN);
    }
    let job = Job {
        cb,
        kind,
        group,
        notice: unsafe { Notice::of(&request.aio_sigevent) },
    };
    if let Some(lane) = state
        .lanes
        .iter_mut()
        .find(|l| l.fd == fd && l.reads == reads && !closed(l.slot))
    {
        lane.jobs.push_back(job);
        return Ok(());
    }
    // `close` asks whether it runs in a handler.
    #[cfg(stafeto)]
    unsafe {
        stafeto_track_handlers();
    }
    let Some(slot) = take_slot(fd) else {
        state_of(cb).store(NEW, Ordering::Release);
        return Err(EAGAIN);
    };
    let mut jobs = VecDeque::new();
    jobs.push_back(job);
    state.lanes.push(Lane {
        fd,
        reads,
        slot,
        jobs,
        running: false,
    });
    let mut thread = MaybeUninit::<pthread_t>::uninit();
    let made = unsafe {
        pthread_create(
            thread.as_mut_ptr(),
            ptr::null(),
            worker,
            slot as *mut c_void,
        )
    };
    if made != 0 {
        state.lanes.pop();
        free_slot(slot);
        state_of(cb).store(NEW, Ordering::Release);
        return Err(EAGAIN);
    }
    unsafe { pthread_detach(thread.assume_init()) };
    Ok(())
}

fn fail(errno: c_int) -> c_int {
    platform::ERRNO.set(errno);
    -1
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_read.html>.
///
/// # Safety
/// `aiocbp` points to a request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_read(aiocbp: *mut aiocb) -> c_int {
    match unsafe { submit(aiocbp, Kind::Read, ptr::null_mut()) } {
        Ok(()) => 0,
        Err(errno) => fail(errno),
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_write.html>.
///
/// # Safety
/// `aiocbp` points to a request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_write(aiocbp: *mut aiocb) -> c_int {
    match unsafe { submit(aiocbp, Kind::Write, ptr::null_mut()) } {
        Ok(()) => 0,
        Err(errno) => fail(errno),
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_fsync.html>.
///
/// # Safety
/// `aiocbp` points to a request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_fsync(operation: c_int, aiocbp: *mut aiocb) -> c_int {
    let kind = match operation {
        o if o == O_SYNC => Kind::Sync,
        o if o == O_DSYNC => Kind::DataSync,
        _ => return fail(EINVAL),
    };
    if unsafe { fcntl((*aiocbp).aio_fildes, F_GETFL, 0) } < 0 {
        return fail(EBADF);
    }
    match unsafe { submit(aiocbp, kind, ptr::null_mut()) } {
        Ok(()) => 0,
        Err(errno) => fail(errno),
    }
}

/// Sleeps until the count of ends is no longer `seen`, the `deadline`
/// (CLOCK_MONOTONIC) passes or a signal comes: 0, ETIMEDOUT or EINTR.
fn sleep_until_change(seen: u32, deadline: Option<&timespec>) -> c_int {
    match unsafe { Sys::futex_wait(ptr::from_ref(&EPOCH).cast_mut().cast(), seen, deadline) } {
        Err(Errno(EINTR)) => EINTR,
        Err(Errno(ETIMEDOUT)) if deadline.is_some() => ETIMEDOUT,
        _ => 0,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/lio_listio.html>.
///
/// # Safety
/// `list` holds `nent` pointers to requests or null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lio_listio(
    mode: c_int,
    list: *const *mut aiocb,
    nent: c_int,
    sig: *mut sigevent,
) -> c_int {
    if (mode != LIO_WAIT && mode != LIO_NOWAIT) || nent < 0 {
        return fail(EINVAL);
    }
    if nent > AIO_MAX {
        return fail(EINVAL);
    }
    let group = if mode == LIO_NOWAIT && !sig.is_null() {
        Box::into_raw(Box::new(Group {
            left: AtomicUsize::new(1),
            notice: unsafe { Notice::of(&*sig) },
        }))
    } else {
        ptr::null_mut()
    };
    let mut failed = false;
    let mut again = false;
    let mut queued: Vec<*mut aiocb> = Vec::new();
    for i in 0..nent as usize {
        let request = unsafe { *list.add(i) };
        if request.is_null() {
            continue;
        }
        let kind = match unsafe { (*request).aio_lio_opcode } {
            LIO_NOP => continue,
            LIO_READ => Kind::Read,
            LIO_WRITE => Kind::Write,
            _ => {
                // The block tells of the error; the list goes on.
                unsafe { refused(request, EINVAL) };
                failed = true;
                continue;
            }
        };
        if !group.is_null() {
            unsafe { (*group).left.fetch_add(1, Ordering::AcqRel) };
        }
        match unsafe { submit(request, kind, group) } {
            Ok(()) => queued.push(request),
            Err(errno) => {
                if !group.is_null() {
                    unsafe { (*group).left.fetch_sub(1, Ordering::AcqRel) };
                }
                unsafe { refused(request, errno) };
                if errno == EAGAIN {
                    again = true;
                } else {
                    failed = true;
                }
            }
        }
    }
    if let Some(notice) = unsafe { group_done(group) } {
        let _ = unsafe { deliver(&notice) };
    }
    if mode == LIO_WAIT {
        for request in &queued {
            loop {
                let seen = EPOCH.load(Ordering::SeqCst);
                settle();
                let state = state_of(*request).load(Ordering::Acquire);
                if state != RUNNING {
                    if state > ENDED {
                        failed = true;
                    }
                    break;
                }
                if sleep_until_change(seen, None) == EINTR {
                    return fail(EINTR);
                }
            }
        }
    }
    if again {
        return fail(EAGAIN);
    }
    if failed {
        return fail(EIO);
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_error.html>.
///
/// EINPROGRESS while the request runs, the error number of its end (0 for
/// success), and EINVAL for a block no request was made with or one whose
/// end `aio_return` took.
///
/// # Safety
/// `aiocbp` points to a control block.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_error(aiocbp: *const aiocb) -> c_int {
    settle();
    match state_of(aiocbp).load(Ordering::Acquire) {
        NEW | TAKEN => EINVAL,
        RUNNING => EINPROGRESS,
        state => state - ENDED,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_return.html>.
///
/// The value of the end, once: a second call, a block that was never used
/// and a request in progress give -1 and EINVAL.
///
/// # Safety
/// `aiocbp` points to a control block.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_return(aiocbp: *mut aiocb) -> ssize_t {
    let state = state_of(aiocbp);
    let seen = state.load(Ordering::Acquire);
    if seen < ENDED {
        return fail(EINVAL) as ssize_t;
    }
    let value = unsafe { ptr::addr_of!((*aiocbp).__return).read_volatile() };
    match state.compare_exchange(seen, TAKEN, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => value,
        Err(_) => fail(EINVAL) as ssize_t,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_cancel.html>.
///
/// # Safety
/// `aiocbp` is null or points to a request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_cancel(fildes: c_int, aiocbp: *mut aiocb) -> c_int {
    if unsafe { fcntl(fildes, F_GETFL, 0) } < 0 {
        return fail(EBADF);
    }
    if !aiocbp.is_null() {
        if unsafe { (*aiocbp).aio_fildes } != fildes {
            return fail(EINVAL);
        }
        if state_of(aiocbp).load(Ordering::Acquire) != RUNNING {
            return AIO_ALLDONE;
        }
    }
    settle();
    let mut told: Vec<Job> = Vec::new();
    let mut not_cancelled = false;
    {
        let mut state = lock();
        let mut cancelled: Vec<Job> = Vec::new();
        for lane in &mut state.lanes {
            if lane.fd != fildes || closed(lane.slot) {
                continue;
            }
            if aiocbp.is_null() {
                cancelled.extend(lane.jobs.drain(..));
                not_cancelled |= lane.running;
            } else if let Some(at) = lane.jobs.iter().position(|j| j.cb == aiocbp) {
                cancelled.extend(lane.jobs.remove(at));
            }
        }
        // A request whose number was closed runs in a lane that is not of this
        // number any longer.
        if !aiocbp.is_null() && cancelled.is_empty() {
            not_cancelled = state_of(aiocbp).load(Ordering::Acquire) == RUNNING;
        }
        // All of them leave the queue and end in one step under the lock, so
        // no other caller finds one that is in neither place.
        for job in cancelled {
            unsafe { publish(job.cb, ECANCELED, -1) };
            told.push(job);
        }
    }
    let any = !told.is_empty();
    for job in told {
        unsafe { tell(job) };
    }
    if not_cancelled {
        AIO_NOTCANCELED
    } else if any {
        AIO_CANCELED
    } else {
        AIO_ALLDONE
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aio_suspend.html>.
///
/// # Safety
/// `list` holds `nent` pointers to requests or null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aio_suspend(
    list: *const *const aiocb,
    nent: c_int,
    timeout: *const timespec,
) -> c_int {
    if nent < 0 {
        return fail(EINVAL);
    }
    let deadline = if timeout.is_null() {
        None
    } else {
        let t = unsafe { &*timeout };
        if t.tv_sec < 0 || !(0..1_000_000_000).contains(&t.tv_nsec) {
            return fail(EINVAL);
        }
        let mut now = MaybeUninit::<timespec>::uninit();
        let _ = Sys::clock_gettime(CLOCK_MONOTONIC, Out::from_uninit_mut(&mut now));
        let now = unsafe { now.assume_init() };
        let mut sec = now.tv_sec.saturating_add(t.tv_sec);
        let mut nsec = now.tv_nsec + t.tv_nsec;
        if nsec >= 1_000_000_000 {
            nsec -= 1_000_000_000;
            sec = sec.saturating_add(1);
        }
        Some(timespec {
            tv_sec: sec,
            tv_nsec: nsec,
        })
    };
    loop {
        let seen = EPOCH.load(Ordering::SeqCst);
        settle();
        for i in 0..nent as usize {
            let request = unsafe { *list.add(i) };
            if !request.is_null() && ended(request) {
                return 0;
            }
        }
        match sleep_until_change(seen, deadline.as_ref()) {
            0 => {}
            ETIMEDOUT => return fail(EAGAIN),
            errno => return fail(errno),
        }
    }
}
