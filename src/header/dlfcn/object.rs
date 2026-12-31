//! The object and the symbol that hold an address, for `dladdr`.
//!
//! The loader places the program and libc.so where their files say and leaves
//! the addresses of the dynamic section as they are: every address here is the
//! one of the file.

use super::Dl_info_t;
use crate::{
    header::{
        elf::{
            DT_GNU_HASH, DT_STRTAB, DT_SYMTAB, Elf64_Dyn, Elf64_Phdr, Elf64_Sym, PT_DYNAMIC,
            PT_LOAD, STT_FUNC, STT_GNU_IFUNC, STT_OBJECT,
        },
        sys_auxv::getauxval,
    },
    platform::{
        self,
        auxv_defs::{AT_BASE, AT_PHDR, AT_PHNUM},
        types::c_char,
    },
};

/// The section index of an absolute symbol, which has no address in an object.
const SHN_ABS: u16 = 0xFFF1;

/// What `dladdr` says of `addr`, None when neither object holds it.
///
/// # Safety
/// The auxiliary vector is the loader's.
pub(super) unsafe fn find(addr: usize) -> Option<Dl_info_t> {
    let value = |key: usize| getauxval(key as _) as usize;
    let (phdr, phnum, base) = (value(AT_PHDR), value(AT_PHNUM), value(AT_BASE));
    // SAFETY: the loader mapped the program headers of both objects; e_phoff
    // is at 32 and e_phnum at 56 of libc.so's ELF header.
    unsafe {
        let program = core::slice::from_raw_parts(phdr as *const Elf64_Phdr, phnum);
        // SAFETY: the start of a process sets the name before the program runs.
        let name = platform::program_invocation_name;
        if let Some(found) = in_object(addr, program, name) {
            return Some(found);
        }
        if base == 0 {
            return None;
        }
        let header = base as *const u8;
        let offset = header.add(32).cast::<u64>().read_unaligned() as usize;
        let count = usize::from(header.add(56).cast::<u16>().read_unaligned());
        let library = core::slice::from_raw_parts((base + offset) as *const Elf64_Phdr, count);
        in_object(addr, library, c"/lib/libc.so".as_ptr().cast_mut())
    }
}

/// # Safety
/// `headers` are those of a mapped object.
unsafe fn in_object(addr: usize, headers: &[Elf64_Phdr], name: *mut c_char) -> Option<Dl_info_t> {
    let loads = || {
        headers
            .iter()
            .filter(|header| header.p_type as usize == PT_LOAD)
    };
    loads().find(|header| addr.wrapping_sub(header.p_vaddr as usize) < header.p_memsz as usize)?;
    let lowest = loads().map(|header| header.p_vaddr as usize).min()?;
    // SAFETY: the object's own tables.
    let symbol = unsafe { nearest(addr, headers) };
    let (symbol_name, start) = symbol.unwrap_or((core::ptr::null(), 0));
    Some(Dl_info_t {
        dli_fname: name,
        dli_fbase: lowest as *mut _,
        dli_sname: symbol_name,
        dli_saddr: start as *mut _,
    })
}

/// The defined function or object of the dynamic symbol table that holds
/// `addr` (of several, the one with the largest address): its name and address.
///
/// # Safety
/// `headers` are those of a mapped object.
unsafe fn nearest(addr: usize, headers: &[Elf64_Phdr]) -> Option<(*const c_char, usize)> {
    let dynamic = headers
        .iter()
        .find(|header| header.p_type as usize == PT_DYNAMIC)?;
    let (mut symbols, mut strings, mut hash) = (0usize, 0usize, 0usize);
    let mut entry = dynamic.p_vaddr as *const Elf64_Dyn;
    // SAFETY: the dynamic section ends in an entry with the tag 0.
    unsafe {
        while (*entry).d_tag != 0 {
            let address = (*entry).d_un.d_ptr as usize;
            match (*entry).d_tag as usize {
                DT_SYMTAB => symbols = address,
                DT_STRTAB => strings = address,
                DT_GNU_HASH => hash = address,
                _ => {}
            }
            entry = entry.add(1);
        }
    }
    if symbols == 0 || strings == 0 || hash == 0 {
        return None;
    }
    let mut best: Option<(*const c_char, usize)> = None;
    // SAFETY: the tables the linker wrote.
    unsafe {
        for index in 1..count(hash as *const u32) {
            let symbol = &*(symbols as *const Elf64_Sym).add(index);
            let kind = usize::from(symbol.st_info & 0xF);
            let value = symbol.st_value as usize;
            if symbol.st_shndx == 0
                || symbol.st_shndx == SHN_ABS
                || !matches!(kind, STT_OBJECT | STT_FUNC | STT_GNU_IFUNC)
                || value > addr
                // An address past the end of a symbol is not of it.
                || (addr != value && addr - value >= symbol.st_size as usize)
                || best.is_some_and(|(_, start)| value <= start)
            {
                continue;
            }
            best = Some(((strings + symbol.st_name as usize) as *const c_char, value));
        }
    }
    best
}

/// The number of symbols of the table that a GNU hash table describes: one past
/// the end of the chain of the highest bucket.
///
/// # Safety
/// `table` is a GNU hash table.
unsafe fn count(table: *const u32) -> usize {
    // SAFETY: the header of four words, the filter of `words` 64-bit words,
    // the buckets and the chains.
    unsafe {
        let buckets = *table as usize;
        let first = *table.add(1) as usize;
        let words = *table.add(2) as usize;
        let bucket = table.add(4 + 2 * words);
        let chain = bucket.add(buckets);
        let mut last = (0..buckets)
            .map(|i| *bucket.add(i) as usize)
            .max()
            .unwrap_or(0);
        if last < first {
            return first;
        }
        while *chain.add(last - first) & 1 == 0 {
            last += 1;
        }
        last + 1
    }
}
