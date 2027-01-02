use core::{
    alloc::{GlobalAlloc, Layout},
    cell::SyncUnsafeCell,
    cmp,
    mem::align_of,
    ptr::{copy_nonoverlapping, write_bytes},
};

mod sys;
use super::types::{c_void, max_align_t, size_t};
use crate::{ALLOCATOR, sync::Mutex};
use dlmalloc::DlmallocCApi;

pub type Dlmalloc = DlmallocCApi<sys::System>;

#[expect(clippy::declare_interior_mutable_const)]
pub const NEWALLOCATOR: Allocator = Allocator::new();

pub struct Allocator(SyncUnsafeCell<Mutex<Dlmalloc>>);

impl Allocator {
    #[expect(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self(SyncUnsafeCell::new(Mutex::new(Dlmalloc::new(
            sys::System::new(),
        ))))
    }

    pub fn get(&self) -> *const Mutex<Dlmalloc> {
        self.0.get()
    }
}

/// The allocator's lock. On stafeto the holder is in a critical section: a
/// signal's handler waits for the end of the call, so it may allocate, and no
/// `siglongjmp` leaves the lock taken. A handler waits longer while a
/// `realloc` moves a large block.
#[cfg(stafeto)]
#[inline]
fn lock(allocator: &Mutex<Dlmalloc>) -> crate::sync::section::LightGuard<'_, Dlmalloc> {
    crate::sync::section::lock_in_light_section(allocator)
}

#[cfg(not(stafeto))]
#[inline]
fn lock(allocator: &Mutex<Dlmalloc>) -> crate::sync::MutexGuard<'_, Dlmalloc> {
    allocator.lock()
}

/// An allocation from `allocator`. On stafeto a failed one is made once more
/// after the memory of ended threads came back: that collection can wait for
/// services, so it runs outside the section (the layer's `mmap` skips its own
/// inside one).
#[inline]
fn allocate<T>(allocator: &Mutex<Dlmalloc>, take: impl Fn(&mut Dlmalloc) -> *mut T) -> *mut T {
    #[cfg(not(stafeto))]
    {
        take(&mut lock(allocator))
    }
    #[cfg(stafeto)]
    {
        let (got, outermost) = {
            let mut guard = lock(allocator);
            let got = take(&mut guard);
            (got, guard.outermost())
        };
        if !got.is_null() || !outermost || cfg!(feature = "break-malloc-no-collect") {
            return got;
        }
        crate::platform::sys::collect();
        take(&mut lock(allocator))
    }
}

/// fork's prepare handler on stafeto (pthread_atfork): the forking thread
/// takes the allocator's lock, so that no other thread holds it in the
/// copy the child gets. It keeps the lock's section too.
#[cfg(stafeto)]
pub extern "C" fn fork_lock_allocator() {
    // SAFETY: the allocator lives as long as the process.
    core::mem::forget(lock(unsafe { &*ALLOCATOR.get() }));
}

/// fork's parent and child handler on stafeto: the lock goes again.
#[cfg(stafeto)]
pub extern "C" fn fork_unlock_allocator() {
    unsafe { (*ALLOCATOR.get()).manual_unlock() };
}

unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() <= align_of::<max_align_t>() {
            unsafe { allocate(&*self.get(), |a| a.malloc(layout.size())) }
        } else {
            unsafe { allocate(&*self.get(), |a| a.memalign(layout.align(), layout.size())) }
        }
    }

    #[inline]
    #[expect(
        unused_variables,
        reason = "Layout part of GlobalAlloc trait but Dlmalloc free() doesn't require it"
    )]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { lock(&*self.get()).free(ptr) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { self.alloc(layout) };
        if !ptr.is_null() && unsafe { lock(&*self.get()).calloc_must_clear(ptr) } {
            unsafe { write_bytes(ptr, 0, layout.size()) };
        }
        ptr
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.align() <= align_of::<max_align_t>() {
            unsafe { allocate(&*self.get(), |a| a.realloc(ptr, new_size)) }
        } else {
            let new =
                unsafe { self.alloc(Layout::from_size_align_unchecked(new_size, layout.align())) };
            let old_size = layout.size();

            if !new.is_null() {
                let size = cmp::min(old_size, new_size);
                unsafe { copy_nonoverlapping(ptr, new, size) };
            }

            unsafe { lock(&*self.get()).free(ptr) };

            new
        }
    }
}

pub unsafe fn alloc(size: size_t) -> *mut c_void {
    unsafe { allocate(&*ALLOCATOR.get(), |a| a.malloc(size)) }.cast()
}

pub unsafe fn alloc_align(size: size_t, alignment: size_t) -> *mut c_void {
    unsafe { allocate(&*ALLOCATOR.get(), |a| a.memalign(alignment, size)) }.cast()
}

pub unsafe fn realloc(ptr: *mut c_void, size: size_t) -> *mut c_void {
    if ptr.is_null() {
        unsafe { allocate(&*ALLOCATOR.get(), |a| a.malloc(size)) }.cast()
    } else {
        unsafe { allocate(&*ALLOCATOR.get(), |a| a.realloc(ptr.cast(), size)) }.cast()
    }
}

pub unsafe fn free(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    unsafe { lock(&*ALLOCATOR.get()).free(ptr.cast()) }
}

pub unsafe fn alloc_usable_size(ptr: *mut c_void) -> size_t {
    if ptr.is_null() {
        return 0;
    }
    unsafe { lock(&*ALLOCATOR.get()).usable_size(ptr.cast()) }
}
