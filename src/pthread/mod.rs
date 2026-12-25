//! Relibc Threads, or RLCT.

use core::{
    cell::UnsafeCell,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[cfg(not(stafeto))]
use alloc::collections::BTreeMap;
#[cfg(target_os = "redox")]
use redox_rt::{
    RtTcb,
    arch::{STACK_SIZE, STACK_TOP},
};

#[cfg(not(stafeto))]
use crate::header::sys_mman;
use crate::{
    error::Errno,
    header::{errno::*, pthread as header, sched::sched_param},
    ld_so::tcb::Tcb,
    platform::{
        Pal, Sys,
        types::{c_int, c_void, clockid_t, pthread_t},
    },
};

use crate::sync::{Mutex, waitval::Waitval};

/// The main thread's stack: its lowest address and its size. On stafeto the
/// loader made it right under the top of the lower half and the layer's map
/// holds it; a program with no such piece (a boot image's) gives a null base
/// and size 0.
#[cfg(target_os = "linux")]
fn main_stack() -> (*mut c_void, usize) {
    #[cfg(stafeto)]
    if let Some((base, size)) = crate::platform::sys::main_stack() {
        return (base, size);
    }
    (ptr::null_mut(), 0)
}

/// Called only by the main thread, as part of relibc_start.
pub unsafe fn init() {
    //TODO: what is the best way to get these values?
    #[cfg(target_os = "redox")]
    let (stack_base, stack_size) = ((STACK_TOP - STACK_SIZE) as *mut c_void, STACK_SIZE);
    #[cfg(target_os = "linux")]
    let (stack_base, stack_size) = main_stack();

    let thread = Pthread {
        waitval: Waitval::new(),
        has_enabled_cancelation: AtomicBool::new(false),
        has_queued_cancelation: AtomicBool::new(false),
        flags: PthreadFlags::empty().bits().into(),
        registered: core::sync::atomic::AtomicU32::new(1),

        //index: FIRST_THREAD_IDX,

        // TODO: set these values on Linux as well
        stack_base,
        stack_size,
        stack_guard: 0,

        tcb_selfref: UnsafeCell::new(core::ptr::null_mut()),

        os_tid: UnsafeCell::new(Sys::current_os_tid()),
    };

    let current_tcb = unsafe { Tcb::current() }.expect("no TCB present for main thread");
    current_tcb.pthread = thread;
    unsafe {
        current_tcb.pthread.tcb_selfref.get().write(current_tcb);
    }
}

//static NEXT_INDEX: AtomicU32 = AtomicU32::new(FIRST_THREAD_IDX + 1);
//const FIRST_THREAD_IDX: usize = 1;

pub unsafe fn terminate_from_main_thread() {
    // The table is held at the ceiling of the process while up to 127
    // threads are asked to cancel: acceptable at the end of the process.
    for tcb in thread_table().values() {
        let _ = unsafe { cancel(&(*tcb.0).pthread) };
    }
}

bitflags::bitflags! {
    pub struct PthreadFlags: usize {
        const DETACHED = 1;
        /// The thread passed the point where it decides between posting
        /// its value and freeing itself (stafeto: the later of detach and
        /// that point frees it).
        const EXITED = 2;
        /// The stack belongs to the application (pthread_attr_setstack):
        /// the thread's end gives none of it back.
        const APP_STACK = 4;
    }
}

#[derive(Debug)]
pub struct Pthread {
    pub(crate) waitval: Waitval<Retval>,
    pub(crate) has_queued_cancelation: AtomicBool,
    pub(crate) has_enabled_cancelation: AtomicBool,
    pub(crate) flags: AtomicUsize,
    /// 0 until the creator has put the thread in the table of threads. On
    /// stafeto the creator does it before it starts the thread, so no thread
    /// waits for it.
    pub(crate) registered: core::sync::atomic::AtomicU32,

    pub(crate) stack_base: *mut c_void,
    pub(crate) stack_size: usize,
    /// The bytes of guard area below `stack_base` (stafeto), mapped with it.
    pub(crate) stack_guard: usize,

    pub(crate) tcb_selfref: UnsafeCell<*mut Tcb>,

    pub os_tid: UnsafeCell<OsTid>,
}

#[derive(Clone, Copy, Debug, Default, Ord, Eq, PartialOrd, PartialEq)]
pub struct OsTid {
    #[cfg(target_os = "redox")]
    pub thread_fd: usize,
    #[cfg(target_os = "linux")]
    pub thread_id: usize,
}

unsafe impl Send for Pthread {}
unsafe impl Sync for Pthread {}

#[derive(Clone, Copy, Debug)]
pub struct Retval(pub *mut c_void);

struct MmapGuard {
    page_start: *mut c_void,
    mmap_size: usize,
}
impl Drop for MmapGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = Sys::munmap(self.page_start, self.mmap_size);
        }
    }
}

/// The policy and priority the layer holds for the next thread of the
/// caller go when `create` ends, whatever way it ends.
#[cfg(stafeto)]
struct NextSched;
#[cfg(stafeto)]
impl Drop for NextSched {
    fn drop(&mut self) {
        let _ = crate::platform::sys::thread_next_sched(-1, &sched_param::with_priority(0));
    }
}

pub(crate) unsafe fn create(
    attrs: Option<&header::RlctAttr>,
    start_routine: extern "C" fn(arg: *mut c_void) -> *mut c_void,
    arg: *mut c_void,
) -> Result<pthread_t, Errno> {
    let attrs = attrs.cloned().unwrap_or_default();

    // stafeto: PTHREAD_EXPLICIT_SCHED gives the new thread the policy and
    // priority of the attributes; the layer takes them when it makes the
    // thread, before the thread starts. PTHREAD_INHERIT_SCHED leaves it the
    // creator's. EINVAL and EPERM come from the layer's check.
    #[cfg(stafeto)]
    let _next_sched = {
        if i32::from(attrs.inheritsched) == header::PTHREAD_EXPLICIT_SCHED {
            crate::platform::sys::thread_next_sched(
                i32::from(attrs.schedpolicy),
                &attrs.param(),
            )?;
        }
        NextSched
    };

    #[cfg(not(target_os = "redox"))]
    let current_sigmask = 0_u64;
    #[cfg(target_os = "redox")]
    let current_sigmask =
        redox_rt::signal::get_sigmask().expect("failed to obtain sigprocmask for caller");

    // Create a locked mutex, unlocked by the thread after it has started.
    // stafeto: the creator waits for nothing of the new thread (the layer
    // took the signal mask into the thread's block), so there is none.
    #[cfg(not(stafeto))]
    let synchronization_mutex = unsafe { Mutex::locked(current_sigmask) };
    #[cfg(not(stafeto))]
    let synchronization_mutex = &synchronization_mutex;
    #[cfg(stafeto)]
    let _ = current_sigmask;

    // A stack the application gave keeps its size: rounding it up to a page
    // would start the thread beyond the end of the memory it was given.
    // pthread_attr_setstack checked that both ends are 16-byte aligned.
    // A size under what a thread needs to start (PTHREAD_STACK_MIN is the
    // 2048 bytes of musl) gets that much.
    const STACK_FLOOR: usize = 16 * 1024;
    let stack_size = if attrs.stack != 0 {
        attrs.stacksize
    } else {
        attrs
            .stacksize
            .max(STACK_FLOOR)
            .next_multiple_of(Sys::getpagesize())
    };

    // stafeto: the guard of a stack relibc maps is a hole just below it: no
    // mapping, no memory and no entry of the kernel's table, so that a stack
    // that overflows faults. A stack the application gave has none.
    #[cfg(stafeto)]
    let guard = if attrs.stack == 0 {
        attrs.guardsize.next_multiple_of(Sys::getpagesize())
    } else {
        0
    };
    #[cfg(not(stafeto))]
    let guard = 0;
    let stack_base = if attrs.stack != 0 {
        attrs.stack as *mut c_void
    } else {
        #[cfg(stafeto)]
        let map = || crate::platform::sys::stack_map(stack_size, guard);
        #[cfg(not(stafeto))]
        let map = || unsafe {
            sys_mman::mmap(
                core::ptr::null_mut(),
                stack_size + guard,
                sys_mman::PROT_READ | sys_mman::PROT_WRITE,
                sys_mman::MAP_PRIVATE | sys_mman::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        #[allow(unused_mut)]
        let mut ret = map();
        // stafeto: the stacks of threads that ended are given back by a
        // collection, which this call made only after the stack: where the
        // memory is short, collect first and try once more.
        #[cfg(stafeto)]
        if ret.is_err() {
            crate::platform::sys::collect();
            ret = map();
        }
        #[cfg(stafeto)]
        let Ok(base) = ret else {
            // "Insufficient resources"
            return Err(Errno(EAGAIN));
        };
        #[cfg(not(stafeto))]
        let base = {
            if ret as isize == -1 {
                return Err(Errno(EAGAIN));
            }
            // The lowest pages lose their access: a stack that overflows
            // faults there.
            if guard != 0 {
                unsafe { sys_mman::mprotect(ret, guard, sys_mman::PROT_NONE) };
            }
            unsafe { ret.add(guard) }
        };
        base
    };

    let mut flags = PthreadFlags::empty();
    if attrs.stack != 0 {
        flags |= PthreadFlags::APP_STACK;
    }
    match i32::from(attrs.detachstate) {
        header::PTHREAD_CREATE_DETACHED => flags |= PthreadFlags::DETACHED,
        header::PTHREAD_CREATE_JOINABLE => (),

        other => unreachable!("unknown detachstate {}", other),
    }

    // Only a stack relibc mapped is its to unmap: the memory of an
    // application stack stays the application's when creation fails
    // (XSH 2.9.8).
    let stack_raii = (attrs.stack == 0).then(|| MmapGuard {
        page_start: unsafe { stack_base.sub(guard) },
        mmap_size: stack_size + guard,
    });

    let current_tcb = unsafe { Tcb::current() }.expect("no TCB!");
    // The lack of a resource for the thread's block is EAGAIN (XSH
    // pthread_create); ENOMEM is not in its list.
    let new_tcb = unsafe { Tcb::new(current_tcb.tls_len) }.map_err(|_| Errno(EAGAIN))?;
    new_tcb.pthread.flags = flags.bits().into();
    new_tcb.pthread.stack_base = stack_base;
    new_tcb.pthread.stack_size = stack_size;
    new_tcb.pthread.stack_guard = guard;

    // Native page-local metadata ends with the parent; static image masters
    // remain valid through this child's independent lifetime.
    #[cfg(stafeto)]
    let (masters_ptr, masters_len) = crate::ld_so::native_tcb::child_masters(current_tcb);
    #[cfg(not(stafeto))]
    let (masters_ptr, masters_len) = (current_tcb.masters_ptr, current_tcb.masters_len);
    new_tcb.masters_ptr = masters_ptr;
    new_tcb.masters_len = masters_len;
    new_tcb.linker_ptr = current_tcb.linker_ptr;

    let stack_end = unsafe { stack_base.add(stack_size) };
    let mut stack = stack_end.cast::<usize>();
    {
        let mut push = |value: usize| {
            stack = unsafe { stack.sub(1) };
            unsafe { stack.write(value) };
        };

        if cfg!(target_arch = "aarch64") {
            // Aarch64 requires the stack to be 16 byte aligned after
            // the call instruction, unlike x86 which requires it to be
            // aligned before the call instruction. As such push an
            // extra word on the stack to align the stack to 16 bytes.
            push(0);
        }
        push(0);
        push(0);
        #[cfg(not(stafeto))]
        push(ptr::from_ref(synchronization_mutex) as usize);
        #[cfg(stafeto)]
        push(0);
        push(ptr::from_mut(new_tcb) as usize);

        push(arg as usize);
        push(start_routine as usize);

        push(new_thread_shim as *const () as usize);
    }

    let Ok(os_tid) = (unsafe { Sys::rlct_clone(stack, &mut new_tcb.os_specific) }) else {
        // The platform has freed the TCB: it takes it with rlct_clone and
        // gives it up itself when no thread comes of it.
        return Err(Errno(EAGAIN));
    };

    // stafeto: the thread is made and stopped. The creator writes what the
    // thread's entry needs (its number, its place in the table of threads,
    // the registration) and only then runs it, so it waits for nothing of
    // the new thread, whatever its level.
    #[cfg(stafeto)]
    {
        let pthread = &raw const new_tcb.pthread as *mut _;
        unsafe { new_tcb.pthread.os_tid.get().write(os_tid) };
        // The table is held from the insertion to the end of the start, at
        // the ceiling of the process: no walk of the table (the end of the
        // process cancels the threads in it) meets the entry of a thread
        // whose TCB a refused start has freed, the new thread cannot run
        // ahead of the creator, and no handler leaves the stretch between
        // the making and the start of the thread.
        let mut table = thread_table();
        table.insert(os_tid, ForceSendSync(new_tcb));
        new_tcb.pthread.registered.store(1, Ordering::SeqCst);
        if let Err(errno) = unsafe { Sys::rlct_start(os_tid) } {
            // The platform rolled the thread back and freed its TCB: take
            // it out of the table (the stack goes with `stack_raii`).
            table.remove(&os_tid);
            return Err(errno);
        }
        drop(table);
        core::mem::forget(stack_raii);
        return Ok(pthread);
    }

    #[cfg(not(stafeto))]
    {
        core::mem::forget(stack_raii);

        let _ = synchronization_mutex.lock();

        OS_TID_TO_PTHREAD
            .lock()
            .insert(os_tid, ForceSendSync(new_tcb));

        // The thread may go on now.
        let registered = &raw const new_tcb.pthread.registered;
        unsafe { (*registered).store(1, Ordering::SeqCst) };
        crate::sync::futex_wake(unsafe { &*registered }, 1);

        Ok(&raw const new_tcb.pthread as *mut _)
    }
}

/// A shim to wrap thread entry points in logic to set up TLS, for example
unsafe extern "C" fn new_thread_shim(
    entry_point: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    arg: *mut c_void,
    tcb: *mut Tcb,
    #[cfg_attr(stafeto, allow(unused_variables))] synchronization_mutex: *const Mutex<u64>,
) -> ! {
    let tcb = unsafe { tcb.as_mut() }.expect("non-null TLS is required");

    #[cfg(not(target_os = "redox"))]
    {
        unsafe { tcb.activate() };
    }
    #[cfg(target_os = "redox")]
    {
        // `thr_fd` in `tcb` is set by [`Sys::rlct_clone`] *before* jumping to
        // the entry point of the new thread.
        unsafe {
            tcb.activate(None);
        }
        redox_rt::signal::setup_sighandler(&tcb.os_specific, false);
    }

    #[cfg(target_os = "redox")]
    let procmask = unsafe { (&*synchronization_mutex).as_ptr().read() };

    unsafe { tcb.copy_masters() }.unwrap();

    // stafeto: the creator wrote `os_tid` before it started the thread.
    #[cfg(not(stafeto))]
    unsafe {
        tcb.pthread.os_tid.get().write(Sys::current_os_tid())
    };

    // The thread's entry of signals, once its TLS is ready for a handler.
    #[cfg(stafeto)]
    crate::platform::sys::thread_started();

    #[cfg(not(stafeto))]
    unsafe {
        (&*synchronization_mutex).manual_unlock()
    };

    #[cfg(target_os = "redox")]
    {
        redox_rt::signal::set_sigmask(Some(procmask), None)
            .expect("failed to set procmask in child thread");
    }

    let retval = unsafe { entry_point(arg) };

    unsafe { exit_current_thread(Retval(retval)) }
}
/// What a `pthread_t` that join or detach is given stands for (stafeto).
#[cfg(stafeto)]
enum Standing {
    /// A thread that is there.
    Live,
    /// A detached thread that ended and was freed lately.
    Detached,
    /// None: it was joined.
    Gone,
}

/// The last detached threads that ended, by the address of their `Pthread`.
#[cfg(stafeto)]
static ENDED_DETACHED: Mutex<([usize; 32], usize)> = Mutex::new(([0; 32], 0));
/// The last threads that were joined, by the address of their `Pthread`.
#[cfg(stafeto)]
static JOINED: Mutex<([usize; 32], usize)> = Mutex::new(([0; 32], 0));

#[cfg(stafeto)]
fn standing(thread: &Pthread) -> Standing {
    let address = thread as *const Pthread as usize;
    // The calling thread is there, whether its creator put it in the table
    // yet or not.
    if current_thread().is_some_and(|own| core::ptr::eq(own, thread)) {
        return Standing::Live;
    }
    let live = thread_table()
        .values()
        .any(|tcb| core::ptr::eq(unsafe { &(*tcb.0).pthread }, thread));
    if live {
        Standing::Live
    } else if ENDED_DETACHED.lock().0.contains(&address) {
        Standing::Detached
    } else if JOINED.lock().0.contains(&address) {
        Standing::Gone
    } else {
        // A thread the layer started itself is not in the table.
        Standing::Live
    }
}

/// The end of a detached thread is remembered, so that a join or a detach
/// of it that comes later says EINVAL and not ESRCH.
#[cfg(stafeto)]
fn remember_detached(thread: &Pthread) {
    let mut ended = ENDED_DETACHED.lock();
    let at = ended.1 % 32;
    ended.0[at] = thread as *const Pthread as usize;
    ended.1 += 1;
}

pub unsafe fn join(thread: &Pthread) -> Result<Retval, Errno> {
    // stafeto: pthread_join is a cancellation point that acts on a pending
    // request when it is called, whether or not the target has ended
    // (POSIX.1-2024 2.9.5.2; musl does the same).
    #[cfg(stafeto)]
    unsafe {
        testcancel()
    };
    #[cfg(stafeto)]
    match standing(thread) {
        Standing::Live => {}
        Standing::Detached => return Err(Errno(EINVAL)),
        Standing::Gone => return Err(Errno(ESRCH)),
    }
    // We don't have to return EDEADLK, but unlike e.g. pthread_t lifetime checking, it's a
    // relatively easy check.
    if core::ptr::eq(
        thread,
        current_thread().expect("current thread not present"),
    ) {
        return Err(Errno(EDEADLK));
    }

    // A thread that is detached cannot be joined (EINVAL).
    #[cfg(stafeto)]
    if thread.flags.load(Ordering::Acquire) & PthreadFlags::DETACHED.bits() != 0 {
        return Err(Errno(EINVAL));
    }

    // Waitval starts locked, and is unlocked when the thread finishes.
    // stafeto: pthread_join is a cancellation point (POSIX).
    #[cfg(stafeto)]
    let retval = *thread.waitval.wait_cancellable();
    #[cfg(not(stafeto))]
    let retval = *thread.waitval.wait();

    // We have now awaited the thread and received its return value. POSIX states that the
    // pthread_t of this thread, will no longer be valid. In practice, we can thus deallocate the
    // thread state.

    #[cfg(stafeto)]
    {
        let mut joined = JOINED.lock();
        let at = joined.1 % 32;
        joined.0[at] = thread as *const Pthread as usize;
        joined.1 += 1;
    }
    unsafe { dealloc_thread(thread) };

    Ok(retval)
}

pub unsafe fn detach(thread: &Pthread) -> Result<(), Errno> {
    #[cfg(stafeto)]
    match standing(thread) {
        Standing::Live => {}
        Standing::Detached => return Err(Errno(EINVAL)),
        Standing::Gone => return Err(Errno(ESRCH)),
    }
    let previous = thread
        .flags
        .fetch_or(PthreadFlags::DETACHED.bits(), Ordering::AcqRel);
    // stafeto: a thread that already ended joinable is freed by its
    // detach; nothing else would join it.
    #[cfg(stafeto)]
    if previous & PthreadFlags::DETACHED.bits() != 0 {
        // Already detached: not a joinable thread (EINVAL).
        return Err(Errno(EINVAL));
    }
    #[cfg(stafeto)]
    if previous & PthreadFlags::EXITED.bits() != 0 {
        unsafe { dealloc_thread(thread) };
    }
    #[cfg(not(stafeto))]
    let _ = previous;
    Ok(())
}

pub fn current_thread() -> Option<&'static Pthread> {
    unsafe { Tcb::current().map(|p| &p.pthread) }
}

/// A cancellation point that runs `before` when the thread is about to end
/// (stafeto): the semaphore passes a wake on.
#[cfg(stafeto)]
pub unsafe fn testcancel_before(before: impl FnOnce()) {
    if crate::platform::sys::testcancel() {
        before();
        unsafe { cancel_current_thread() };
    }
}

pub unsafe fn testcancel() {
    // stafeto: the request and the state live in the platform's thread
    // block; it says whether this point acts.
    #[cfg(stafeto)]
    {
        if crate::platform::sys::testcancel() {
            unsafe { cancel_current_thread() };
        }
        return;
    }
    let this_thread = current_thread().expect("current thread not present");

    if this_thread.has_queued_cancelation.load(Ordering::Acquire)
        && this_thread.has_enabled_cancelation.load(Ordering::Acquire)
    {
        unsafe { cancel_current_thread() };
    }
}

pub unsafe fn exit_current_thread(retval: Retval) -> ! {
    // stafeto: a leaving thread is no longer cancellable, so a cleanup
    // handler or key destructor that reaches a cancellation point carries
    // on; one that asks finds the state disabled.
    #[cfg(stafeto)]
    let _ = crate::platform::sys::set_cancel_state(header::PTHREAD_CANCEL_DISABLE);
    // Run pthread_cleanup_push/pthread_cleanup_pop destructors.
    unsafe { header::run_destructor_stack() };

    unsafe { header::tls::run_all_destructors() };

    // Robust mutexes the thread still holds say EOWNERDEAD to the next owner.
    crate::sync::pthread_mutex::release_held_robust();

    let this = current_thread().expect("failed to obtain current thread when exiting");
    // The mapping of the stack includes its guard area.
    let mut stack_base = unsafe { this.stack_base.byte_sub(this.stack_guard) };
    let mut stack_size = this.stack_size + this.stack_guard;

    // No signal handler and no cancellation from here on: the thread runs
    // past its destructors, and its TCB is given away below.
    #[cfg(stafeto)]
    crate::platform::sys::thread_leaving();

    // dealloc_thread() or waitval.post() might unmaps the tcb so extract the thread_fd now
    #[cfg(target_os = "redox")]
    let status_fd = {
        let _guard = redox_rt::signal::tmp_disable_signals();
        let thread_fd = RtTcb::current().thread_fd();
        thread_fd.dup_into_upper(b"status").unwrap()
    };

    // stafeto: setting EXITED and reading DETACHED in one step pairs with
    // detach, so exactly one of the two frees a detached thread.
    #[cfg(stafeto)]
    let flags = this
        .flags
        .fetch_or(PthreadFlags::EXITED.bits(), Ordering::AcqRel);
    #[cfg(not(stafeto))]
    let flags = this.flags.load(Ordering::Acquire);
    // A stack of the application is not unmapped by the thread's end.
    if flags & PthreadFlags::APP_STACK.bits() != 0 {
        stack_base = ptr::null_mut();
        stack_size = 0;
    }
    if flags & PthreadFlags::DETACHED.bits() != 0 {
        // stafeto: the creator entered the thread in the table of threads
        // before it started it, so the thread ends without waiting for it.
        // When detached, the thread state no longer makes any sense, and can immediately be
        // deallocated.
        unsafe { dealloc_thread(this) };
    } else {
        // When joinable, the return value should be made available to other threads.
        unsafe { this.waitval.post(retval) };
    }

    #[cfg(target_os = "redox")]
    unsafe {
        redox_rt::thread::exit_this_thread_inner(stack_base.cast(), stack_size, status_fd)
    }
    unsafe { Sys::exit_thread(stack_base.cast(), stack_size) }
}

unsafe fn dealloc_thread(thread: &Pthread) {
    #[cfg(stafeto)]
    if thread.flags.load(Ordering::Acquire) & PthreadFlags::DETACHED.bits() != 0 {
        remember_detached(thread);
    }
    // TODO: How should this be handled on Linux?
    unsafe {
        thread_table().remove(&thread.os_tid.get().read());
    }
    // The platform frees the TCB and the stack once the thread ended.
    #[cfg(stafeto)]
    crate::platform::sys::thread_release(unsafe { thread.os_tid.get().read() });
    #[cfg(target_os = "redox")]
    unsafe {
        let tcb = thread.tcb_selfref.get().read();
        if !tcb.is_null() {
            loop {
                match syscall::funmap(tcb as usize, syscall::PAGE_SIZE) {
                    Ok(_) => break,
                    // might be not guarded by tmp_disable_signals()
                    Err(syscall::Error { errno: EINTR }) => continue,
                    Err(e) => log::warn!("Cannot dealloc_thread: {e:?}"),
                }
            }
        }
    }
}
pub const SIGRT_RLCT_CANCEL: usize = 33;
pub const SIGRT_RLCT_TIMER: usize = 34;

unsafe extern "C" fn cancel_sighandler(_: c_int) {
    unsafe { cancel_current_thread() };
}
unsafe fn cancel_current_thread() {
    // Terminate the thread
    unsafe { exit_current_thread(Retval(header::PTHREAD_CANCELED)) };
}

pub unsafe fn cancel(thread: &Pthread) -> Result<(), Errno> {
    // stafeto: deferred cancellation by the platform, with no signal.
    #[cfg(stafeto)]
    return crate::platform::sys::cancel(unsafe { thread.os_tid.get().read() });
    // TODO: What order should these atomic bools be accessed in?
    thread.has_queued_cancelation.store(true, Ordering::Release);

    if thread.has_enabled_cancelation.load(Ordering::Acquire) {
        (unsafe { Sys::rlct_kill(thread.os_tid.get().read(), SIGRT_RLCT_CANCEL) })?;
    }

    Ok(())
}

pub fn set_sched_param(
    thread: &Pthread,
    policy: c_int,
    param: &sched_param,
) -> Result<(), Errno> {
    // stafeto: the policy and priority of the thread go to the layer, which
    // puts the thread at the tail of its new level (XSH 2.8.4).
    #[cfg(stafeto)]
    return crate::platform::sys::thread_sched_set(
        unsafe { thread.os_tid.get().read() },
        policy,
        param,
        true,
    );
    #[cfg(not(stafeto))]
    {
        let _ = (thread, policy, param);
        Ok(())
    }
}
pub fn set_sched_priority(thread: &Pthread, prio: c_int) -> Result<(), Errno> {
    // stafeto: pthread_setschedprio keeps the policy and the rules of the
    // position (raised: tail, unchanged: stays, lowered: head).
    #[cfg(stafeto)]
    return crate::platform::sys::thread_sched_set(
        unsafe { thread.os_tid.get().read() },
        -1,
        &sched_param::with_priority(prio),
        false,
    );
    #[cfg(not(stafeto))]
    {
        let _ = (thread, prio);
        Ok(())
    }
}
pub fn set_cancel_state(state: c_int) -> Result<c_int, Errno> {
    #[cfg(stafeto)]
    return crate::platform::sys::set_cancel_state(state);
    let this_thread = current_thread().expect("current thread not present");

    let was_cancelable = match state {
        header::PTHREAD_CANCEL_ENABLE => {
            let old = this_thread
                .has_enabled_cancelation
                .swap(true, Ordering::Release);

            if this_thread.has_queued_cancelation.load(Ordering::Acquire) {
                unsafe {
                    cancel_current_thread();
                }
            }
            old
        }
        header::PTHREAD_CANCEL_DISABLE => this_thread
            .has_enabled_cancelation
            .swap(false, Ordering::Release),

        _ => return Err(Errno(EINVAL)),
    };

    Ok(match was_cancelable {
        true => header::PTHREAD_CANCEL_ENABLE,
        false => header::PTHREAD_CANCEL_DISABLE,
    })
}
pub fn set_cancel_type(ty: c_int) -> Result<c_int, Errno> {
    #[cfg(stafeto)]
    return crate::platform::sys::set_cancel_type(ty);
    #[cfg_attr(
        not(stafeto),
        expect(unused_variables, reason = "function not yet fully implemented")
    )]
    let this_thread = current_thread().expect("current thread not present");

    // TODO
    match ty {
        header::PTHREAD_CANCEL_DEFERRED => (),
        header::PTHREAD_CANCEL_ASYNCHRONOUS => (),

        _ => return Err(Errno(EINVAL)),
    }
    Ok(header::PTHREAD_CANCEL_DEFERRED)
}
pub fn get_cpu_clkid(thread: &Pthread) -> Result<clockid_t, Errno> {
    #[cfg(stafeto)]
    return Ok(crate::platform::sys::thread_cpu_clock(unsafe {
        thread.os_tid.get().read()
    }));
    #[cfg(not(stafeto))]
    {
        let _ = thread;
        Err(Errno(ENOENT))
    }
}
pub fn get_sched_param(thread: &Pthread) -> Result<(c_int, sched_param), Errno> {
    #[cfg(stafeto)]
    return crate::platform::sys::thread_sched_get(
        // SAFETY: the thread's `os_tid` is set before the `Pthread` is shared.
        unsafe { thread.os_tid.get().read() },
    );
    #[cfg(not(stafeto))]
    {
        let _ = thread;
        Err(Errno(ENOSYS))
    }
}

// TODO: Hash map?
// TODO: RwLock to improve perf?
static OS_TID_TO_PTHREAD: Mutex<ThreadTable> = Mutex::new(ThreadTable::new());

#[cfg(not(stafeto))]
type ThreadTable = BTreeMap<OsTid, ForceSendSync<*mut Tcb>>;

/// The places of the table on stafeto, twice the 64 the layer has for the
/// threads of a process: a thread gets its place there before its entry
/// (a start without one is EAGAIN) and gives it up after the entry goes, so
/// an entry always finds a place here.
#[cfg(stafeto)]
const TABLE_PLACES: usize = 128;

/// The table of threads on stafeto, with places of its own: nothing done
/// under it takes the allocator's lock. Its holder stands in a section,
/// where the stop of the other threads waits for it, and a thread that
/// stop already holds may hold the allocator's lock.
#[cfg(stafeto)]
struct ThreadTable([Option<(OsTid, ForceSendSync<*mut Tcb>)>; TABLE_PLACES]);

#[cfg(stafeto)]
impl ThreadTable {
    const fn new() -> Self {
        ThreadTable([None; TABLE_PLACES])
    }

    fn insert(&mut self, tid: OsTid, tcb: ForceSendSync<*mut Tcb>) {
        self.remove(&tid);
        let free = self.0.iter_mut().find(|place| place.is_none());
        *free.expect("relibc: the table of threads has no free place") = Some((tid, tcb));
    }

    fn remove(&mut self, tid: &OsTid) {
        for place in &mut self.0 {
            if place.as_ref().is_some_and(|(own, _)| own == tid) {
                *place = None;
            }
        }
    }

    fn values(&self) -> impl Iterator<Item = &ForceSendSync<*mut Tcb>> {
        self.0.iter().flatten().map(|(_, tcb)| tcb)
    }

    fn retain(&mut self, mut keep: impl FnMut(&OsTid, &mut ForceSendSync<*mut Tcb>) -> bool) {
        for place in &mut self.0 {
            if place.as_mut().is_some_and(|(tid, tcb)| !keep(tid, tcb)) {
                *place = None;
            }
        }
    }
}

/// The table of threads taken for a stretch of work. On stafeto the holder
/// runs in a section at the process's ceiling (the lock cannot inherit a
/// level, so the holder must not be delayed by threads below its waiters).
struct TableGuard {
    // Drops before the section.
    guard: crate::sync::MutexGuard<'static, ThreadTable>,
    #[cfg(stafeto)]
    _section: crate::platform::sys::Section,
}

impl core::ops::Deref for TableGuard {
    type Target = ThreadTable;
    fn deref(&self) -> &ThreadTable {
        &self.guard
    }
}

impl core::ops::DerefMut for TableGuard {
    fn deref_mut(&mut self) -> &mut ThreadTable {
        &mut self.guard
    }
}

/// Waits until the table of threads is free, and leaves it untaken: the
/// caller takes it with `try_lock` in its next turn, inside its section.
/// The word goes from LOCKED to WAITING, so the holder's unlock wakes it.
#[cfg(stafeto)]
fn wait_for_table() {
    use crate::sync::mutex::{LOCKED, WAITING};
    let word = &OS_TID_TO_PTHREAD.lock.atomic;
    loop {
        match word.compare_exchange(LOCKED, WAITING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) | Err(WAITING) => {
                crate::sync::futex_wait(word, WAITING, None);
            }
            Err(_) => return,
        }
    }
}

/// The lock word of the table of threads (0 free, 1 locked, 2 locked with
/// waiters), for the probes of the process tests.
#[cfg(stafeto)]
#[unsafe(no_mangle)]
pub extern "C" fn stafeto_probe_thread_table_word() -> i32 {
    OS_TID_TO_PTHREAD.lock.atomic.load(Ordering::SeqCst)
}

fn thread_table() -> TableGuard {
    // stafeto: a thread waits for the table outside the section. fork holds
    // the table across the stop of the other threads (`fork_lock`), and the
    // stop waits for every thread in a section to leave it: a waiter inside
    // its section would wait for the stopper, which waits for it (#979).
    // Outside the section, the wait counts as stopped.
    #[cfg(stafeto)]
    loop {
        let section = crate::platform::sys::Section::enter();
        if let Some(guard) = OS_TID_TO_PTHREAD.try_lock() {
            return TableGuard {
                guard,
                _section: section,
            };
        }
        drop(section);
        wait_for_table();
    }
    #[cfg(not(stafeto))]
    TableGuard {
        guard: OS_TID_TO_PTHREAD.lock(),
    }
}

/// fork on stafeto: the forking thread takes the lock of the table of
/// threads, and lets it go in the parent; in the child, whose only thread
/// is the forking one, the table keeps that thread alone.
#[cfg(stafeto)]
pub(crate) fn fork_lock() {
    // The section ends in `fork_unlock_parent` or `fork_unlock_child`; the
    // wait for the table is outside it, as in `thread_table`.
    loop {
        let section = crate::platform::sys::Section::enter();
        if unsafe { OS_TID_TO_PTHREAD.manual_try_lock() }.is_ok() {
            core::mem::forget(section);
            return;
        }
        drop(section);
        wait_for_table();
    }
}
#[cfg(stafeto)]
pub(crate) fn fork_unlock_parent() {
    unsafe { OS_TID_TO_PTHREAD.manual_unlock() };
    drop(crate::platform::sys::Section);
}
#[cfg(stafeto)]
pub(crate) fn fork_unlock_child() {
    unsafe { OS_TID_TO_PTHREAD.manual_unlock() };
    let own = Sys::current_os_tid();
    thread_table().retain(|tid, _| *tid == own);
    drop(crate::platform::sys::Section);
}

#[derive(Clone, Copy)]
struct ForceSendSync<T>(T);
unsafe impl<T> Send for ForceSendSync<T> {}
unsafe impl<T> Sync for ForceSendSync<T> {}

/*pub(crate) fn current_thread_index() -> u32 {
    current_thread().expect("current thread not present").index
}*/

#[derive(Clone, Copy, Default, Debug)]
pub enum Pshared {
    #[default]
    Private,

    Shared,
}
impl Pshared {
    pub const fn from_raw(raw: c_int) -> Option<Self> {
        Some(match raw {
            header::PTHREAD_PROCESS_PRIVATE => Self::Private,
            header::PTHREAD_PROCESS_SHARED => Self::Shared,

            _ => return None,
        })
    }
    pub const fn raw(self) -> c_int {
        match self {
            Self::Private => header::PTHREAD_PROCESS_PRIVATE,
            Self::Shared => header::PTHREAD_PROCESS_SHARED,
        }
    }
}
