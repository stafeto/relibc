//! Dynamic loading and linking.

// FIXME(andypython): remove this when #![allow(warnings, unused_variables)] is
// dropped from src/lib.rs.
#![warn(warnings, unused_variables)]

use core::{mem, ptr};
use object::{
    Endianness,
    elf::{self, ProgramHeader32, ProgramHeader64},
    read::elf::ProgramHeader,
};

use self::tcb::{Master, Tcb};
use crate::{
    header::sys_auxv::{AT_NULL, AT_PHDR, AT_PHENT, AT_PHNUM},
    platform::{Pal, Sys},
    start::Stack,
};

pub const PATH_SEP: char = ':';

mod access;
pub mod debug;
pub mod dso;
pub mod linker;
pub mod start;
pub mod tcb;
#[cfg(stafeto)]
pub mod native_tcb;

static mut STATIC_TCB_MASTER: Master = Master {
    ptr: ptr::null_mut(),
    image_size: 0,
    segment_size: 0,
    offset: 0,
};

#[inline(never)]
fn static_init(
    sp: &'static Stack,
    #[cfg(target_os = "redox")] thr_fd: redox_rt::proc::FdGuardUpper,
) {
    const SIZEOF_PHDR64: usize = mem::size_of::<ProgramHeader64<Endianness>>();
    const SIZEOF_PHDR32: usize = mem::size_of::<ProgramHeader32<Endianness>>();

    let mut phdr_opt = None;
    let mut phent_opt = None;
    let mut phnum_opt = None;
    #[cfg(stafeto)]
    let mut tls_opt = None;

    let mut auxv = sp.auxv();
    loop {
        let (kind, value) = unsafe { *auxv };
        if kind == AT_NULL {
            break;
        }

        match kind {
            AT_PHDR => phdr_opt = Some(value),
            AT_PHENT => phent_opt = Some(value),
            AT_PHNUM => phnum_opt = Some(value),
            #[cfg(stafeto)]
            crate::platform::auxv_defs::AT_STAFETO_TLS => tls_opt = Some(value),
            _ => (),
        }

        auxv = unsafe { auxv.add(1) };
    }

    // A dynamically linked stafeto program has no PT_TLS: the loader names
    // the one header of the shared C library, which alone is searched.
    #[cfg(stafeto)]
    let (phdr, phent, phnum) = match tls_opt {
        Some(header) => (header, SIZEOF_PHDR64, 1),
        None => (
            phdr_opt.expect("failed to find AT_PHDR"),
            phent_opt.expect("failed to find AT_PHENT"),
            phnum_opt.expect("failed to find AT_PHNUM"),
        ),
    };
    #[cfg(not(stafeto))]
    let phdr = phdr_opt.expect("failed to find AT_PHDR");
    #[cfg(not(stafeto))]
    let phent = phent_opt.expect("failed to find AT_PHENT");
    #[cfg(not(stafeto))]
    let phnum = phnum_opt.expect("failed to find AT_PHNUM");

    for i in 0..phnum {
        let ph_addr = phdr + phent * i;
        let endian = Endianness::default();
        let (p_align, p_filesz, p_memsz, p_type, p_vaddr) = match phent {
            SIZEOF_PHDR64 => unsafe {
                let ph = &*(ph_addr as *const ProgramHeader64<Endianness>);
                (
                    ph.p_align(endian) as usize,
                    ph.p_filesz(endian) as usize,
                    ph.p_memsz(endian) as usize,
                    ph.p_type(endian),
                    ph.p_vaddr(endian) as usize,
                )
            },

            SIZEOF_PHDR32 => unsafe {
                let ph = &*(ph_addr as *const ProgramHeader32<Endianness>);
                (
                    ph.p_align(endian) as usize,
                    ph.p_filesz(endian) as usize,
                    ph.p_memsz(endian) as usize,
                    ph.p_type(endian),
                    ph.p_vaddr(endian) as usize,
                )
            },
            _ => panic!("unknown AT_PHENT size {}", phent),
        };

        let page_size = Sys::getpagesize();
        let voff = p_vaddr % page_size;
        // let vaddr = ph.p_vaddr as usize - voff;
        let vsize = (p_memsz + voff).div_ceil(page_size) * page_size;

        // The loader named a header that is no PT_TLS: its fault, and the
        // process ends with the code of a refused start.
        #[cfg(stafeto)]
        if tls_opt.is_some() && p_type != elf::PT_TLS {
            Sys::exit(125);
        }

        if p_type == elf::PT_TLS {
            // The thread pointer sits `max(16, p_align)` below the block, which
            // starts on a page: any alignment up to the page size is kept, and
            // a header lld could not have placed ends the start.
            if p_align > 4096
                || (p_align > 1 && !p_align.is_power_of_two())
                || (p_align > 1 && p_vaddr % p_align != 0)
            {
                Sys::exit(125);
            }
            #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
            tcb::set_tls_gap(p_align);
            let valign = if p_align > 0 {
                p_memsz.div_ceil(p_align) * p_align
            } else {
                p_memsz
            };

            unsafe {
                STATIC_TCB_MASTER.ptr = p_vaddr as *const u8;
                STATIC_TCB_MASTER.image_size = p_filesz;
                STATIC_TCB_MASTER.segment_size = p_memsz;
                #[cfg(stafeto)]
                native_tcb::record_align(p_align);
                STATIC_TCB_MASTER.offset = valign;

                let tcb = Tcb::new(vsize).expect("failed to allocate TCB");
                tcb.masters_ptr = ptr::addr_of_mut!(STATIC_TCB_MASTER);
                tcb.masters_len = mem::size_of::<Master>();
                tcb.copy_masters().expect("failed to copy TLS master data");
                tcb.activate(
                    #[cfg(target_os = "redox")]
                    Some(thr_fd),
                );
            }

            //TODO: Warning on multiple TLS sections?
            return;
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "redox"))]
pub unsafe fn init(
    sp: &'static Stack,
    #[cfg(target_os = "redox")] thr_fd: redox_rt::proc::FdGuardUpper,
) {
    let tp: usize;

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        const ARCH_GET_FS: usize = 0x1003;
        let mut val = 0usize;
        syscall!(ARCH_PRCTL, ARCH_GET_FS, &raw mut val);
        tp = val;
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "mrs {}, tpidr_el0",
            out(reg) tp,
        );
    }
    #[cfg(all(target_os = "redox", target_arch = "x86"))]
    {
        let mut env = syscall::EnvRegisters::default();

        {
            let file = thr_fd
                .dup_into_upper(b"regs/env")
                .expect("failed to open handle for process registers");

            file.read(&mut env).expect("failed to read gsbase");
        }

        tp = env.gsbase as usize;
    }
    #[cfg(all(target_os = "redox", target_arch = "x86_64"))]
    {
        let mut env = syscall::EnvRegisters::default();

        {
            let file = thr_fd
                .dup_into_upper(b"regs/env")
                .expect("failed to open handle for process registers");

            file.read(&mut env).expect("failed to read fsbase");
        }

        tp = env.fsbase as usize;
    }
    #[cfg(all(target_os = "redox", target_arch = "riscv64"))]
    unsafe {
        core::arch::asm!(
            "mv {}, tp",
            out(reg) tp,
        );
    }

    if tp == 0 {
        static_init(
            sp,
            #[cfg(target_os = "redox")]
            thr_fd,
        );
    } else {
        // The thread fd must already be present in the already existing TCB. Don't close it.
        #[cfg(target_os = "redox")]
        core::mem::forget(thr_fd);
    }
}

pub unsafe fn fini() {
    if let Some(tcb) = unsafe { Tcb::current() }
        && !tcb.linker_ptr.is_null()
    {
        let linker = unsafe { (*tcb.linker_ptr).lock() };
        linker.fini();
    }
}
