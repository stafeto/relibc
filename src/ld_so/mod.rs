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

const NO_MASTER: Master = Master {
    ptr: ptr::null_mut(),
    image_size: 0,
    segment_size: 0,
    offset: 0,
};

/// The templates of static TLS: the executable's alone, or on stafeto, for a
/// dynamically linked program with a `PT_TLS` of its own, the program's and
/// after it the shared C library's.
static mut STATIC_TCB_MASTERS: [Master; 2] = [NO_MASTER; 2];

/// The mark of a shared C library that lays out two static templates.
/// stafeto's loader gives a program's `PT_TLS` to a libc.so that exports this
/// name, and refuses the program otherwise: an older library would start it
/// with wrong initial values.
#[cfg(stafeto)]
#[unsafe(no_mangle)]
pub static __stafeto_static_tls_two: u8 = 1;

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

    // A dynamically linked stafeto program has two templates when it has a
    // PT_TLS of its own. Without one, the loader's header of the shared C
    // library alone is searched.
    #[cfg(stafeto)]
    if let Some(library) = tls_opt
        && let (Some(phdr), Some(phnum)) = (phdr_opt, phnum_opt)
        && phent_opt == Some(SIZEOF_PHDR64)
        && let Some(program) = (0..phnum)
            .map(|i| unsafe { program_header(phdr + SIZEOF_PHDR64 * i) })
            .find(|header| header.p_type == elf::PT_TLS)
    {
        unsafe { two_module_init(&program, &program_header(library)) };
        return;
    }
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
                let master = Master {
                    ptr: p_vaddr as *const u8,
                    image_size: p_filesz,
                    segment_size: p_memsz,
                    offset: valign,
                };
                (*ptr::addr_of_mut!(STATIC_TCB_MASTERS))[0] = master;
                #[cfg(stafeto)]
                native_tcb::record(1, p_align);

                let tcb = Tcb::new(vsize).expect("failed to allocate TCB");
                tcb.masters_ptr = ptr::addr_of_mut!(STATIC_TCB_MASTERS).cast::<Master>();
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

/// The fields of a `PT_TLS` program header of the program or of the shared C
/// library.
#[cfg(stafeto)]
struct TlsHeader {
    p_type: u32,
    p_vaddr: usize,
    p_filesz: usize,
    p_memsz: usize,
    p_align: usize,
}

/// # Safety
/// `at` is the address of a mapped `Elf64_Phdr`.
#[cfg(stafeto)]
unsafe fn program_header(at: usize) -> TlsHeader {
    let ph = unsafe { &*(at as *const ProgramHeader64<Endianness>) };
    let endian = Endianness::default();
    TlsHeader {
        p_type: ph.p_type(endian),
        p_vaddr: ph.p_vaddr(endian) as usize,
        p_filesz: ph.p_filesz(endian) as usize,
        p_memsz: ph.p_memsz(endian) as usize,
        p_align: ph.p_align(endian) as usize,
    }
}

/// The main thread of a dynamically linked program with a `PT_TLS`: the
/// program's block at `max(16, p_align)` from the thread pointer, where lld
/// put it in the program's local-exec code, and libc.so's after it, where the
/// loader's relocations point (`native_tcb::module_offsets`). The thread
/// pointer is the start of the page-aligned TLS region, so any alignment up to
/// the page size is kept for both. A header that no linker writes ends the
/// start with 125.
///
/// # Safety
/// The single-threaded start of a process; both headers name mapped memory.
#[cfg(stafeto)]
unsafe fn two_module_init(program: &TlsHeader, library: &TlsHeader) {
    let page_size = Sys::getpagesize();
    for header in [program, library] {
        let align = header.p_align.max(1);
        if header.p_type != elf::PT_TLS
            || align > page_size
            || !align.is_power_of_two()
            || header.p_vaddr % align != 0
            || header.p_filesz > header.p_memsz
        {
            Sys::exit(125);
        }
    }
    let Some((at_program, at_library, end)) = native_tcb::module_offsets(
        program.p_memsz,
        program.p_align,
        library.p_memsz,
        library.p_align,
    ) else {
        Sys::exit(125);
    };
    // The thread pointer is the start of the region.
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    tcb::set_tls_region_at_tp();
    unsafe {
        let masters = ptr::addr_of_mut!(STATIC_TCB_MASTERS);
        for (slot, (header, offset)) in
            [(program, at_program), (library, at_library)].into_iter().enumerate()
        {
            (*masters)[slot] = Master {
                ptr: header.p_vaddr as *const u8,
                image_size: header.p_filesz,
                segment_size: header.p_memsz,
                offset,
            };
        }
        native_tcb::record(2, program.p_align);
        let Ok(tcb) = Tcb::new(end) else {
            Sys::exit(125);
        };
        tcb.masters_ptr = masters.cast::<Master>();
        tcb.masters_len = 2 * mem::size_of::<Master>();
        if tcb.copy_masters().is_err() {
            Sys::exit(125);
        }
        tcb.activate();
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
