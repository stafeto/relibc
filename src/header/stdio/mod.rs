//! `stdio.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdio.h.html>.

use alloc::{
    borrow::{Borrow, BorrowMut},
    boxed::Box,
    vec::Vec,
};
use core::{
    cmp,
    sync::atomic::Ordering,
    ffi::VaList as va_list,
    fmt::{self, Write as WriteFmt},
    mem,
    ops::{Deref, DerefMut},
    ptr, slice, str,
};

use crate::{
    c_str::CStr,
    c_vec::CVec,
    casting::{ByteLiteral, CCharPtrToU8Ptr},
    error::{ResultExt, ResultExtPtrMut},
    fs::File,
    header::{
        errno::{self, STR_ERROR},
        fcntl,
        pthread::RlctMutex,
        pwd, stdlib,
        string::{self, strlen, strncpy},
        unistd,
    },
    io::{self, BufRead, BufWriter, IntoInnerError, LineWriter, Read, Write},
    out::Out,
    platform::{
        self, ERRNO, Pal, Sys, WriteByte,
        types::{c_char, c_int, c_long, c_uint, c_ulonglong, c_void, off_t, size_t},
    },
};

pub use self::constants::*;
pub use crate::header::bits_fcntl::{SEEK_CUR, SEEK_END, SEEK_SET};
mod constants;

pub use self::default::*;
mod default;

pub use self::getdelim::*;
mod getdelim;

mod ext;
mod helpers;
pub(crate) mod memfile;
pub mod memstream;
pub mod printf;
pub mod scanf;
static mut TMPNAM_BUF: [c_char; L_tmpnam as usize + 1] = [0; L_tmpnam as usize + 1];

const BUFSIZ_USIZE: usize = BUFSIZ as usize;
enum Buffer<'a> {
    /// Borrowed from user-provided buffer
    Borrowed(&'a mut [u8]),
    /// Owned and maybe initialized
    Owned(Option<Vec<u8>>),
    /// Specifically disable buffering: one byte, so that a read through the
    /// buffer takes no more from the file than it gives
    Unbuffered([u8; 1]),
}

impl Buffer<'_> {
    pub fn need_init(&mut self) -> Option<&mut Vec<u8>> {
        match self {
            Buffer::Owned(x) if x.is_none() => {
                *x = Some(Vec::new());
                x.as_mut()
            }
            _ => None,
        }
    }
}

impl<'a> Deref for Buffer<'a> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        match self {
            Buffer::Borrowed(inner) => inner,
            Buffer::Owned(Some(inner)) => inner.borrow(),
            Buffer::Owned(None) => &[],
            Buffer::Unbuffered(byte) => byte,
        }
    }
}

impl<'a> DerefMut for Buffer<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Buffer::Borrowed(inner) => inner,
            Buffer::Owned(Some(inner)) => inner.borrow_mut(),
            Buffer::Owned(None) => &mut [],
            Buffer::Unbuffered(byte) => byte,
        }
    }
}

pub trait Pending {
    fn pending(&self) -> size_t;
}

impl<W: crate::io::Write> Pending for BufWriter<W> {
    fn pending(&self) -> size_t {
        self.buf.len() as size_t
    }
}

impl<W: crate::io::Write> Pending for LineWriter<W> {
    fn pending(&self) -> size_t {
        self.inner.buf.len() as size_t
    }
}

pub trait Writer: Write + Pending {
    fn purge(&mut self);
}

impl<W: crate::io::Write> Writer for BufWriter<W> {
    fn purge(&mut self) {
        self.buf.clear();
    }
}

impl<W: crate::io::Write> Writer for LineWriter<W> {
    fn purge(&mut self) {
        self.inner.buf.clear();
    }
}

pub enum FileInnerWriter {
    Buf(BufWriter<File>),
    Line(LineWriter<File>),
    Unbuffered(File),
}

impl FileInnerWriter {
    pub fn to_line_buffered(self) -> Self {
        match self {
            FileInnerWriter::Buf(buf_writer) => FileInnerWriter::Line(buf_writer.into()),
            FileInnerWriter::Unbuffered(writer) => FileInnerWriter::Line(LineWriter::new(writer)),
            line => line,
        }
    }
    pub fn to_byte_buffered(self) -> Self {
        match self {
            FileInnerWriter::Line(line_writer) => FileInnerWriter::Buf(line_writer.into()),
            FileInnerWriter::Unbuffered(writer) => FileInnerWriter::Buf(BufWriter::new(writer)),
            byte => byte,
        }
    }
    pub fn to_unbuffered(self) -> Self {
        let writer = match self {
            FileInnerWriter::Line(line_writer) => line_writer.into_inner(),
            FileInnerWriter::Buf(buf_writer) => buf_writer.into_inner(),
            unbuf => return unbuf,
        };
        FileInnerWriter::Unbuffered(match writer {
            Ok(writer) => writer,
            Err(IntoInnerError(writer, e)) => {
                log::warn!("to_unbuffered flush failure: {e:?}");
                writer
            }
        })
    }
    pub fn capacity(&self) -> usize {
        match self {
            Self::Line(line_writer) => line_writer.inner.buf.capacity(),
            Self::Buf(buf_writer) => buf_writer.buf.capacity(),
            Self::Unbuffered(_) => 0,
        }
    }
    pub fn set_capacity(&mut self, cap: usize) {
        match self {
            Self::Line(line_writer) => line_writer.inner.buf = Vec::with_capacity(cap),
            Self::Buf(buf_writer) => buf_writer.buf = Vec::with_capacity(cap),
            Self::Unbuffered(_) => {} // no op
        }
    }
}

impl Writer for FileInnerWriter {
    fn purge(&mut self) {
        match self {
            FileInnerWriter::Buf(buf_writer) => buf_writer.purge(),
            FileInnerWriter::Line(line_writer) => line_writer.purge(),
            FileInnerWriter::Unbuffered(_) => {} // no op
        }
    }
}

impl Pending for FileInnerWriter {
    fn pending(&self) -> size_t {
        match self {
            FileInnerWriter::Buf(buf_writer) => buf_writer.pending(),
            FileInnerWriter::Line(line_writer) => line_writer.pending(),
            FileInnerWriter::Unbuffered(_) => 0, // no op
        }
    }
}

impl crate::io::Write for FileInnerWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            FileInnerWriter::Buf(buf_writer) => buf_writer.write(buf),
            FileInnerWriter::Line(line_writer) => line_writer.write(buf),
            FileInnerWriter::Unbuffered(file) => file.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            FileInnerWriter::Buf(buf_writer) => buf_writer.flush(),
            FileInnerWriter::Line(line_writer) => line_writer.flush(),
            FileInnerWriter::Unbuffered(file) => file.flush(),
        }
    }
}

/// This struct gets exposed to the C API.
pub struct FILE {
    lock: RlctMutex,

    file: File,
    // pub for stdio_ext
    pub(crate) flags: c_int,

    // TODO: Is the read_buf dropped?
    read_buf: Buffer<'static>,

    read_pos: usize,
    read_size: usize,
    unget: Vec<u8>,
    // pub for stdio_ext
    pub(crate) writer: FileInnerWriter,

    // Optional pid for use with popen/pclose
    pid: Option<c_int>,

    // wchar support
    pub(crate) orientation: c_int,

    // A stream over memory (fmemopen, open_memstream) and where its buffer is
    pub(crate) mem: Option<memstream::MemKind>,

    // stafeto: while vfprintf formats on a stream with no buffer, the
    // buffer on its stack the text goes to (`Gather`); null otherwise.
    pub(crate) gather: *mut Gather,
}

/// The text of one call of vfprintf on a stream with no buffer, on the
/// stack of the call: no allocation on the way to stderr.
pub(crate) struct Gather {
    buf: [u8; GATHER],
    len: usize,
}

/// The bytes a stream with no buffer holds for one call of vfprintf.
const GATHER: usize = 512;

impl FILE {
    /// Writes what the gather buffer holds, if any, to the writer.
    fn flush_gather(&mut self) -> io::Result<()> {
        if self.gather.is_null() {
            return Ok(());
        }
        // SAFETY: vfprintf sets the pointer to its own buffer while it
        // runs, under the lock of the stream, and clears it before return.
        let gather = unsafe { &mut *self.gather };
        let len = core::mem::take(&mut gather.len);
        if let Err(err) = self.writer.write_all(&gather.buf[..len]) {
            self.flags |= F_ERR;
            return Err(err);
        }
        Ok(())
    }
}

impl Read for FILE {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let unget_read_size = cmp::min(out.len(), self.unget.len());
        for inner in out.iter_mut().take(unget_read_size) {
            *inner = self.unget.pop().unwrap();
        }
        if unget_read_size != 0 {
            return Ok(unget_read_size);
        }
        if matches!(self.read_buf, Buffer::Unbuffered(_)) && self.read_pos == self.read_size && !out.is_empty() {
            if self.flags & F_EOF != 0 {
                return Ok(0);
            }
            let read = self.file.read(out);
            return self.noted(read);
        }

        let len = {
            let buf = self.fill_buf()?;
            let len = buf.len().min(out.len());

            out[..len].copy_from_slice(&buf[..len]);
            len
        };
        self.consume(len);
        Ok(len)
    }
}

impl FILE {
    /// Sets the indicators by what a read of the file gave.
    fn noted(&mut self, read: io::Result<usize>) -> io::Result<usize> {
        match read {
            Ok(0) => self.flags |= F_EOF,
            Err(_) => self.flags |= F_ERR,
            Ok(_) => {}
        }
        read
    }
}

/// A byte pushed back comes first, by itself. While the end-of-file indicator
/// is set nothing more is asked of the file (POSIX, `fgetc()`).
impl BufRead for FILE {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if let Some(last) = self.unget.len().checked_sub(1) {
            return Ok(&self.unget[last..]);
        }
        if let Some(vec) = self.read_buf.need_init() {
            *vec = vec![0; BUFSIZ_USIZE];
        }
        if self.read_pos == self.read_size {
            self.read_size = 0;
            self.read_pos = 0;
            if self.flags & F_EOF != 0 {
                return Ok(&[]);
            }
            let read = self.file.read(&mut self.read_buf);
            self.read_size = self.noted(read)?;
        }
        Ok(&self.read_buf[self.read_pos..self.read_size])
    }
    fn consume(&mut self, i: usize) {
        if !self.unget.is_empty() {
            if i > 0 {
                self.unget.pop();
            }
            return;
        }
        self.read_pos = (self.read_pos + i).min(self.read_size);
    }
}

impl Write for FILE {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.gather.is_null() {
            // SAFETY: as in `flush_gather`.
            let room = GATHER - unsafe { (*self.gather).len };
            if buf.len() > room {
                self.flush_gather()?;
            }
            if buf.len() < GATHER {
                // SAFETY: as in `flush_gather`.
                let gather = unsafe { &mut *self.gather };
                gather.buf[gather.len..gather.len + buf.len()].copy_from_slice(buf);
                gather.len += buf.len();
                return Ok(buf.len());
            }
        }
        // A stream over a caller's buffer (fmemopen) ends with the buffer.
        let room = self.memory_room(buf.len());
        if room < buf.len() {
            self.flags |= F_ERR;
            platform::ERRNO.set(crate::header::errno::ENOSPC);
            if room == 0 {
                return Err(io::Error::from_raw_os_error(crate::header::errno::ENOSPC));
            }
            return self.writer.write(&buf[..room]);
        }
        match self.writer.write(buf) {
            Ok(n) => Ok(n),
            Err(err) => {
                self.flags |= F_ERR;
                Err(err)
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        if self.flags & F_CLOSED != 0 {
            return Ok(());
        }
        self.flush_gather()?;
        match self.writer.flush() {
            Ok(()) => Ok(()),
            Err(err) => {
                self.flags |= F_ERR;
                Err(err)
            }
        }
    }
}

impl WriteFmt for FILE {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_all(s.as_bytes()).map_err(|_| fmt::Error)
    }
}

impl WriteByte for FILE {
    fn write_u8(&mut self, c: u8) -> fmt::Result {
        self.write_all(&[c]).map_err(|_| fmt::Error)
    }
}

impl FILE {
    /// The lock of the stream is free again, in a forked child (as glibc
    /// does for its streams): a thread of the parent that held it is no
    /// thread of the child.
    #[cfg(stafeto)]
    pub(crate) fn reset_lock_after_fork(&mut self) {
        use crate::header::pthread::RlctMutexAttr;
        const MUTEX_ATTR: RlctMutexAttr = RlctMutexAttr::recursive();
        if let Ok(lock) = RlctMutex::new(&MUTEX_ATTR) {
            self.lock = lock;
        }
    }

    pub fn lock(&mut self) -> LockGuard<'_> {
        unsafe {
            flockfile(self);
        }
        LockGuard(self)
    }

    pub fn try_set_orientation(&mut self, mode: c_int) -> c_int {
        let stream = self.lock();
        stream.0.try_set_orientation_unlocked(mode)
    }

    pub fn try_set_orientation_unlocked(&mut self, mode: c_int) -> c_int {
        if self.orientation == 0 {
            self.orientation = match mode {
                1..=i32::MAX => 1,
                i32::MIN..=-1 => -1,
                0 => self.orientation,
            };
        }
        self.orientation
    }

    pub fn try_set_byte_orientation_unlocked(&mut self) -> core::result::Result<(), c_int> {
        match self.try_set_orientation_unlocked(-1) {
            i32::MIN..=-1 => Ok(()),
            x => Err(x),
        }
    }

    pub fn try_set_wide_orientation_unlocked(&mut self) -> core::result::Result<(), c_int> {
        match self.try_set_orientation_unlocked(1) {
            1..=i32::MAX => Ok(()),
            x => Err(x),
        }
    }

    /// A byte to be read again: the stream is not at its end any more.
    pub(crate) fn push_unget(&mut self, byte: u8) {
        self.unget.push(byte);
        self.flags &= !F_EOF;
    }

    pub fn purge(&mut self) {
        // Purge read buffer
        self.read_pos = 0;
        self.read_size = 0;
        // Purge unget
        self.unget.clear();
        // Purge write buffer
        self.writer.purge();
    }
}

pub struct LockGuard<'a>(&'a mut FILE);

impl<'a> Deref for LockGuard<'a> {
    type Target = FILE;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<'a> DerefMut for LockGuard<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl<'a> Drop for LockGuard<'a> {
    fn drop(&mut self) {
        unsafe {
            funlockfile(self.0);
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/clearerr.html>.
///
/// Clears EOF and ERR indicators on a stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearerr(stream: *mut FILE) {
    let mut stream = unsafe { (*stream).lock() };
    stream.flags &= !(F_EOF | F_ERR);
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ctermid.html>.
///
/// Generates a string that, when used as a pathname, refers to the current
/// controlling terminal for the current process. If a pathname is returned,
/// access to the file is not guaranteed.
///
/// If `s` is a null pointer, the string is generated in a static area, the
/// address of which is returned. If `s` is not a null pointer, `s` is assumed
/// to point to a character array of at least `L_ctermid` bytes; the string is
/// placed in this array and the value of `s` shall be returned. An empty
/// string shall be returned if the pathname that would refer to the
/// controlling terminal cannot be determined, or if the function is
/// unsuccessful.
///
/// # Safety
/// - The application shall not modify the string returned.
/// - The returned pointer might be invalidated or the string content might be
///   overwritten by a subsequent call to `ctermid()`.
/// - The returned pointer might be invalidated if the calling thread is
///   terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ctermid(s: *mut c_char) -> *mut c_char {
    static mut TERMID: [u8; L_ctermid] = *b"/dev/tty\0";

    if s.is_null() {
        return (&raw mut TERMID).cast::<c_char>();
    }

    unsafe { strncpy(s, (&raw mut TERMID).cast::<c_char>(), L_ctermid) }
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xsh/cuserid.html>
///
/// Marked legacy in SUS Version 2.
// #[unsafe(no_mangle)]
#[deprecated]
pub unsafe extern "C" fn cuserid(s: *mut c_char) -> *mut c_char {
    let mut buf: Vec<c_char> = vec![0; 256];
    let mut pwd: pwd::passwd = unsafe { mem::zeroed() };
    let mut pwdbuf: *mut pwd::passwd = unsafe { mem::zeroed() };
    if !s.is_null() {
        unsafe {
            *s.add(0) = 0;
        }
    }
    unsafe {
        pwd::getpwuid_r(
            unistd::geteuid(),
            &raw mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &raw mut pwdbuf,
        )
    };
    if pwdbuf.is_null() {
        return s;
    }

    if !s.is_null() {
        unsafe { strncpy(s, (*pwdbuf).pw_name, unistd::L_cuserid) };
        return s;
    }

    unsafe { (*pwdbuf).pw_name }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fclose.html>.
///
/// Close a file
/// This function does not guarentee that the file buffer will be flushed or that the file
/// descriptor will be closed, so if it is important that the file be written to, use `fflush()`
/// prior to using this function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fclose(stream: *mut FILE) -> c_int {
    let stream = unsafe { &mut *stream };
    unsafe { flockfile(stream) };

    let mut r = stream.flush().is_err();
    r = r || !stream.sync_memory();
    // TODO: better error handling
    let close = close_fd(*stream.file).map(|()| 0).or_minus_one_errno() == -1;
    r = r || close;
    // The descriptor is gone and its number may be another file's at once:
    // what the buffer still holds (a write that failed) is dropped and the
    // stream is marked closed, so that a flush by another thread (fflush(NULL)
    // between the unlock and the removal from the list) writes nothing.
    stream.writer.purge();
    stream.gather = ptr::null_mut();
    stream.mem = None;
    stream.flags |= constants::F_CLOSED;

    if stream.flags & constants::F_PERM == 0 {
        // Not one of stdin, stdout or stderr. The list is locked after the
        // stream is let go, as `fflush(NULL)` takes the list and then each
        // stream; the stream is freed once no walk of the list can reach it.
        let raw: *mut FILE = stream;
        unsafe { funlockfile(raw) };
        untrack(raw);
        let mut stream = unsafe { Box::from_raw(raw) };
        // Reference files aren't closed on drop, so pretend to be a reference
        stream.file.reference = true;
    } else {
        unsafe { funlockfile(stream) };
    }

    c_int::from(r)
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fdopen.html>.
///
/// Open a file from a file descriptor
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fdopen(fildes: c_int, mode: *const c_char) -> *mut FILE {
    // A number below zero is no descriptor (those below -1 are the content of
    // a stream over memory, which no program names).
    if fildes < 0 {
        platform::ERRNO.set(errno::EBADF);
        return ptr::null_mut();
    }
    helpers::_fdopen(fildes, unsafe { CStr::from_ptr(mode) })
        .map(Box::into_raw)
        .map(track)
        .or_errno_null_mut()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/feof.html>.
///
/// Check for EOF
#[unsafe(no_mangle)]
pub unsafe extern "C" fn feof(stream: *mut FILE) -> c_int {
    let stream = unsafe { (*stream).lock() };
    stream.flags & F_EOF
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ferror.html>.
///
/// Check for ERR
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ferror(stream: *mut FILE) -> c_int {
    let stream = unsafe { (*stream).lock() };
    stream.flags & F_ERR
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fflush.html>.
///
/// Flush output to stream, or sync read position
/// Ensure the file is unlocked before calling this function, as it will attempt to lock the file
/// itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fflush(stream: *mut FILE) -> c_int {
    if stream.is_null() {
        // All the streams that are open: the standard ones and those fopen,
        // fdopen, popen and the memory streams made.
        let mut failed = unsafe { fflush(stdout) } != 0;
        failed |= unsafe { fflush(stderr) } != 0;
        // The list stays locked for the walk, so that no stream is freed or
        // moved in it meanwhile (`fclose` takes the list after its stream).
        let open = OPEN_STREAMS.lock();
        for &open in open.iter() {
            let mut stream = unsafe { (*(open as *mut FILE)).lock() };
            failed |= stream.flush().is_err() || !stream.sync_memory();
            drop(stream);
        }
        drop(open);
        if failed {
            return EOF;
        }
    } else {
        let mut stream = unsafe { (*stream).lock() };
        if stream.flush().is_err() || !stream.sync_memory() {
            return EOF;
        }
    }

    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fgetc.html>.
///
/// Get a single char from a stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetc(stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    unsafe { getc_unlocked(&raw mut *stream) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fgetpos.html>.
///
/// Get the position of the stream and store it in pos
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetpos(stream: *mut FILE, pos: *mut fpos_t) -> c_int {
    let off = unsafe { ftello(stream) };
    if off < 0 {
        return -1;
    }
    unsafe {
        *pos = fpos_t {
            __pos: off,
            __reserved: 0,
        }
    };
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fgets.html>.
///
/// Get a string from the stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgets(
    original: *mut c_char,
    max: c_int,
    stream: *mut FILE,
) -> *mut c_char {
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return ptr::null_mut();
    }

    let mut out = original;
    let max = usize::try_from(max).expect("max should be positive");
    let mut left = max.saturating_sub(1); // Make space for the terminating NUL-byte
    // An array of one byte has room for the empty string alone.
    let mut wrote = max == 1;

    loop {
        if left == 0 {
            break;
        }

        // TODO: When NLL is a thing, this block can be flattened out
        let (read, exit) = {
            let Ok(buf) = stream.fill_buf() else {
                return ptr::null_mut();
            };
            if buf.is_empty() {
                break;
            }
            wrote = true;
            let len = buf.len().min(left);

            let newline = buf[..len].iter().position(|&c| c == b'\n');
            let len = newline.map(|i| i + 1).unwrap_or(len);

            unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), out.cast::<u8>(), len) };

            (len, newline.is_some())
        };

        stream.consume(read);

        out = unsafe { out.add(read) };
        left -= read;

        if exit {
            break;
        }
    }

    // At the end of the file with nothing read the array stays as it was.
    if wrote {
        // Write the NUL byte
        unsafe { *out = 0 };
    }
    if wrote { original } else { ptr::null_mut() }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fileno.html>.
///
/// Get the underlying file descriptor
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fileno(stream: *mut FILE) -> c_int {
    let stream = unsafe { (*stream).lock() };
    if memfile::is_memory(*stream.file) {
        // A stream over memory has no file descriptor.
        platform::ERRNO.set(errno::EBADF);
        return -1;
    }
    *stream.file
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/flockfile.html>.
///
/// Lock the file
/// Do not call any functions other than those with the `_unlocked` postfix while the file is
/// locked
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flockfile(file: *mut FILE) {
    if let Err(e) = unsafe { (*file).lock.lock() } {
        todo_error!(0, e, "flockfile error")
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fopen.html>.
///
/// Open the file in mode `mode`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fopen(filename: *const c_char, mode: *const c_char) -> *mut FILE {
    let initial_mode = unsafe { *mode };
    if initial_mode != ByteLiteral::cast_cchar(b'r')
        && initial_mode != ByteLiteral::cast_cchar(b'w')
        && initial_mode != ByteLiteral::cast_cchar(b'a')
    {
        platform::ERRNO.set(errno::EINVAL);
        return ptr::null_mut();
    }

    let flags = helpers::parse_mode_flags(unsafe { CStr::from_ptr(mode) });

    let new_mode = if flags & fcntl::O_CREAT == fcntl::O_CREAT {
        0o666
    } else {
        0
    };

    let fd = unsafe { fcntl::open(filename, flags, new_mode) };
    if fd < 0 {
        return ptr::null_mut();
    }

    if flags & fcntl::O_CLOEXEC > 0 {
        unsafe { fcntl::fcntl(fd, fcntl::F_SETFD, fcntl::FD_CLOEXEC as c_ulonglong) };
    }

    helpers::_fdopen(fd, unsafe { CStr::from_ptr(mode) })
        .map(Box::into_raw)
        .map(track)
        .inspect_err(|_| {
            // TODO: guard type
            if let Ok(()) = Sys::close(fd) {}; // TODO handle error
        })
        .or_errno_null_mut()
}

/// See <https://www.man7.org/linux/man-pages/man3/fpurge.3.html>.
///
/// Non-POSIX. From Solaris.
///
/// Clear the buffers of a stream
/// Ensure the file is unlocked before calling this function, as it will attempt to lock the file
/// itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __fpurge(stream: *mut FILE) -> c_int {
    if !stream.is_null() {
        let mut stream = unsafe { (*stream).lock() };
        stream.purge();
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fputc.html>.
///
/// Insert a character into the stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputc(c: c_int, stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    unsafe { putc_unlocked(c, &raw mut *stream) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fputs.html>.
///
/// Insert a string into a stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fputs(s: *const c_char, stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    let buf = unsafe { slice::from_raw_parts(CCharPtrToU8Ptr::cast_mut(s), strlen(s)) };

    if stream.write_all(buf).is_ok() { 0 } else { -1 }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fread.html>.
///
/// Read `nitems` of size `size` into `ptr` from `stream`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fread(
    ptr: *mut c_void,
    size: size_t,
    nitems: size_t,
    stream: *mut FILE,
) -> size_t {
    if size == 0 || nitems == 0 {
        return 0;
    }

    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return 0;
    }

    let buf = unsafe { slice::from_raw_parts_mut(ptr.cast::<u8>(), size * nitems) };
    let mut read = 0;
    while read < buf.len() {
        match stream.read(&mut buf[read..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n,
        }
    }
    (read / size) as size_t
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/freopen.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn freopen(
    filename: *const c_char,
    mode: *const c_char,
    stream: &mut FILE,
) -> *mut FILE {
    let mut flags = helpers::parse_mode_flags(unsafe { CStr::from_ptr(mode) });
    unsafe { flockfile(stream) };

    let _ = stream.flush();
    if filename.is_null() {
        // Reopen stream in new mode
        if flags & fcntl::O_CLOEXEC > 0 {
            unsafe {
                fcntl::fcntl(
                    *stream.file,
                    fcntl::F_SETFD,
                    c_ulonglong::try_from(fcntl::FD_CLOEXEC).expect("FD_CLOEXEC within bounds"),
                )
            };
        }
        flags &= !(fcntl::O_CREAT | fcntl::O_EXCL | fcntl::O_CLOEXEC);
        // The file is where the program read to, short of what the buffer held.
        let unread = stream.read_size - stream.read_pos;
        if unread != 0 {
            let _ = lseek(*stream.file, -(unread as off_t), SEEK_CUR);
        }
        if unsafe { fcntl::fcntl(*stream.file, fcntl::F_SETFL, flags as c_ulonglong) } < 0 {
            unsafe { funlockfile(stream) };
            unsafe { fclose(stream) };
            return ptr::null_mut();
        }
    } else {
        let new = unsafe { fopen(filename, mode) };
        if new.is_null() {
            unsafe { funlockfile(stream) };
            unsafe { fclose(stream) };
            return ptr::null_mut();
        }
        // SAFETY: Should be safe, new is not null
        let new = unsafe { &mut *new };
        if *new.file == *stream.file {
            new.file.fd = -1;
        } else if Sys::dup2(*new.file, *stream.file).or_minus_one_errno() == -1
            || unsafe {
                fcntl::fcntl(
                    *stream.file,
                    fcntl::F_SETFL,
                    (flags & fcntl::O_CLOEXEC) as c_ulonglong,
                )
            } < 0
        {
            unsafe { funlockfile(stream) };
            unsafe { fclose(new) };
            unsafe { fclose(stream) };
            return ptr::null_mut();
        }
        stream.flags = (stream.flags & constants::F_PERM) | new.flags;
        unsafe { fclose(new) };
    }
    // Nothing of the input before stays, and neither do the indicators.
    stream.read_pos = 0;
    stream.read_size = 0;
    stream.unget.clear();
    stream.flags &= !(F_EOF | F_ERR);
    stream.orientation = 0;
    unsafe { funlockfile(stream) };
    stream
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fseek.html>.
///
/// Seek to an offset `offset` from `whence`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseek(stream: *mut FILE, offset: c_long, whence: c_int) -> c_int {
    unsafe { fseeko(stream, off_t::from(offset), whence) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fseek.html>.
///
/// Seek to an offset `offset` from `whence`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fseeko(stream: *mut FILE, off: off_t, whence: c_int) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    unsafe { fseek_locked(&mut stream, off, whence) }
}

/// `lseek` of the descriptor of a stream, which is the content of a stream
/// over memory when the number is below -1.
pub(crate) fn lseek(fd: c_int, off: off_t, whence: c_int) -> crate::error::Result<off_t> {
    if memfile::is_memory(fd) {
        memfile::seek(fd, off, whence)
    } else {
        Sys::lseek(fd, off, whence)
    }
}

/// Closes the descriptor of a stream.
fn close_fd(fd: c_int) -> crate::error::Result<()> {
    if memfile::is_memory(fd) {
        memfile::close(fd);
        Ok(())
    } else {
        Sys::close(fd)
    }
}

pub unsafe fn fseek_locked(stream: &mut FILE, mut off: off_t, whence: c_int) -> c_int {
    if whence == SEEK_CUR {
        // Since it's a buffered writer, our actual cursor isn't where the user
        // thinks
        off -= (stream.read_size - stream.read_pos) as off_t;
    }

    // Flush write buffer before seek
    if stream.flush().is_err() || !stream.sync_memory() {
        return -1;
    }

    // Only a stream over a fixed buffer needs the place it leaves.
    let from = if matches!(stream.mem, Some(memstream::MemKind::Fixed { .. })) {
        lseek(*stream.file, 0, SEEK_CUR).unwrap_or(0)
    } else {
        0
    };
    if lseek(*stream.file, off, whence).or_minus_one_errno() < 0 {
        return -1;
    }
    if !stream.memory_seek_ok(from) {
        return -1;
    }

    stream.flags &= !(F_EOF | F_ERR);
    stream.read_pos = 0;
    stream.read_size = 0;
    stream.unget = Vec::new();
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fsetpos.html>.
///
/// Seek to a position `pos` in the file from the beginning of the file
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsetpos(stream: *mut FILE, pos: *const fpos_t) -> c_int {
    unsafe { fseeko(stream, (*pos).__pos, SEEK_SET) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ftell.html>.
///
/// Get the current position of the cursor in the file
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftell(stream: *mut FILE) -> c_long {
    unsafe { ftello(stream) as c_long }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ftell.html>.
///
/// Get the current position of the cursor in the file
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftello(stream: *mut FILE) -> off_t {
    let mut stream = unsafe { (*stream).lock() };
    unsafe { ftell_locked(&mut stream) }
}

pub unsafe extern "C" fn ftell_locked(stream: &mut FILE) -> off_t {
    let pos = lseek(*stream.file, 0, SEEK_CUR).or_minus_one_errno();
    if pos < 0 {
        return -1;
    }

    // Adjust for read buffer, ungetc, and write buffer
    pos - (stream.read_size - stream.read_pos) as off_t - stream.unget.len() as off_t
        + stream.writer.pending() as off_t
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/flockfile.html>.
///
/// Try to lock the file. Returns 0 for success, 1 for failure
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ftrylockfile(file: *mut FILE) -> c_int {
    if unsafe { (*file).lock.try_lock() }.is_ok() {
        0
    } else {
        1
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/flockfile.html>.
///
/// Unlock the file
#[unsafe(no_mangle)]
pub unsafe extern "C" fn funlockfile(file: *mut FILE) {
    if let Err(e) = unsafe { (*file).lock.unlock() } {
        todo_error!(0, e, "RELIBC: funlockfile error")
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fwrite.html>.
///
/// Write `nitems` of size `size` from `ptr` to `stream`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fwrite(
    ptr: *const c_void,
    size: size_t,
    nitems: size_t,
    stream: *mut FILE,
) -> size_t {
    if size == 0 || nitems == 0 {
        return 0;
    }
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return 0;
    }

    let buf = unsafe { slice::from_raw_parts(ptr.cast::<u8>(), size * nitems) };
    let mut written = 0;
    while written < buf.len() {
        match stream.write(&buf[written..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => written += n,
        }
    }
    (written / size) as size_t
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getc.html>.
///
/// Get a single char from a stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getc(stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    unsafe { getc_unlocked(&raw mut *stream) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getchar.html>.
///
/// Get a single char from `stdin`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getchar() -> c_int {
    unsafe { fgetc(&raw mut *stdin) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getc_unlocked.html>.
///
/// Get a char from a stream without locking the stream
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getc_unlocked(stream: *mut FILE) -> c_int {
    if unsafe { (*stream).try_set_byte_orientation_unlocked() }.is_err() {
        return -1;
    }

    unsafe { getc_raw(stream) }
}

/// A byte of the stream, whatever its orientation is.
pub(crate) unsafe fn getc_raw(stream: *mut FILE) -> c_int {
    let mut buf = [0];

    match unsafe { (*stream).read(&mut buf) } {
        Ok(0) | Err(_) => EOF,
        Ok(_) => c_int::from(buf[0]),
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getc_unlocked.html>.
///
/// Get a char from `stdin` without locking `stdin`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getchar_unlocked() -> c_int {
    unsafe { getc_unlocked(&raw mut *stdin) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/functions/gets.html>.
///
/// Marked obsolescent in issue 7.
/// `fgets` is recommended instead, which is what this implementation calls.
///
/// Get a string from `stdin`
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gets(s: *mut c_char) -> *mut c_char {
    unsafe { fgets(s, c_int::MAX, &raw mut *stdin) }
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xsh/getw.html>.
///
/// Was marked legacy and removed in issue 6.
///
/// Get an integer from `stream`
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getw(stream: *mut FILE) -> c_int {
    let mut ret: c_int = 0;
    if unsafe {
        fread(
            ptr::from_mut(&mut ret).cast::<c_void>(),
            mem::size_of_val(&ret),
            1,
            stream,
        )
    } > 0
    {
        ret
    } else {
        -1
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pclose.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pclose(stream: *mut FILE) -> c_int {
    // TODO: rusty error handling?
    let pid = {
        let mut stream = unsafe { (*stream).lock() };

        if let Some(pid) = stream.pid.take() {
            pid
        } else {
            ERRNO.set(errno::ECHILD);
            return -1;
        }
    };

    unsafe { fclose(stream) };

    let mut wstatus = 0;
    if Sys::waitpid(pid, Some(Out::from_mut(&mut wstatus)), 0).or_minus_one_errno() == -1 {
        return -1;
    }

    wstatus
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/perror.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn perror(s: *const c_char) {
    let err = ERRNO.get();
    let err_str =
        if err >= 0 && err < c_int::try_from(STR_ERROR.len()).expect("length within c_int::MAX") {
            STR_ERROR[usize::try_from(err.cast_unsigned())
                .expect("u32 to usize is fine on 32bit arches and above")]
        } else {
            "Unknown error"
        };
    // One write for the whole message.
    let mut w = platform::MessageWriter::new(2);

    // The prefix, `s`, is optional (empty or NULL) according to the spec
    match unsafe { CStr::from_nullable_ptr(s) }
        .and_then(|s_cstr| str::from_utf8(s_cstr.to_bytes()).ok())
    {
        Some(s_str) if !s_str.is_empty() => {
            let _ = w.write_fmt(format_args!("{}: {}\n", s_str, err_str));
        }
        _ => {
            let _ = w.write_fmt(format_args!("{}\n", err_str));
        }
    }
    let _ = w.finish();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/popen.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn popen(command: *const c_char, mode: *const c_char) -> *mut FILE {
    //TODO: share code with system

    let mode = unsafe { CStr::from_ptr(mode) };

    let mut cloexec = false;
    let mut write_opt = None;
    for b in mode.to_bytes().iter() {
        match b {
            b'e' => cloexec = true,
            b'r' if write_opt.is_none() => write_opt = Some(false),
            b'w' if write_opt.is_none() => write_opt = Some(true),
            _ => {
                ERRNO.set(errno::EINVAL);
                return ptr::null_mut();
            }
        }
    }

    let Some(write) = write_opt else {
        ERRNO.set(errno::EINVAL);
        return ptr::null_mut();
    };

    let mut pipes = [-1, -1];
    if unsafe { unistd::pipe(pipes.as_mut_ptr()) } != 0 {
        return ptr::null_mut();
    }

    let child_pid = unsafe { unistd::fork() };
    if child_pid == 0 {
        let command_nonnull = if command.is_null() {
            c"exit 0".as_ptr()
        } else {
            command.cast::<c_char>()
        };

        let shell = c"/bin/sh".as_ptr();

        let args = [c"sh".as_ptr(), c"-c".as_ptr(), command_nonnull, ptr::null()];

        // Setup up stdin or stdout
        //TODO: dup errors are ignored, should they be?
        {
            if write {
                match unistd::dup2(pipes[0], 0) {
                    0 => {}
                    _ => unsafe { stdlib::exit(127) },
                }
            } else {
                match unistd::dup2(pipes[1], 1) {
                    1 => {}
                    _ => unsafe { stdlib::exit(127) },
                }
            }

            unistd::close(pipes[0]);
            unistd::close(pipes[1]);
        }

        unsafe { unistd::execv(shell.cast::<c_char>(), args.as_ptr().cast::<*mut c_char>()) };

        unsafe { stdlib::exit(127) };

        unreachable!();
    } else if child_pid > 0 {
        let (fd, fd_mode): (_, CStr) = if write {
            unistd::close(pipes[0]);
            (pipes[1], if cloexec { c"we".into() } else { c"w".into() })
        } else {
            unistd::close(pipes[1]);
            (pipes[0], if cloexec { c"re".into() } else { c"r".into() })
        };

        helpers::_fdopen(fd, fd_mode)
            .map(|mut f| {
                f.pid = Some(child_pid);
                track(Box::into_raw(f))
            })
            .or_errno_null_mut()
    } else {
        ptr::null_mut()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/putc.html>.
///
/// Put a character `c` into `stream`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putc(c: c_int, stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    unsafe { putc_unlocked(c, &raw mut *stream) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/putchar.html>.
///
/// Put a character `c` into `stdout`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putchar(c: c_int) -> c_int {
    unsafe { fputc(c, &raw mut *stdout) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getc_unlocked.html>.
///
/// Put a character `c` into `stream` without locking `stream`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putc_unlocked(c: c_int, stream: *mut FILE) -> c_int {
    if unsafe { (*stream).try_set_byte_orientation_unlocked() }.is_err() {
        return -1;
    }

    match unsafe { (*stream).write(&[c as u8]) } {
        Ok(0) | Err(_) => EOF,
        Ok(_) => c,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getc_unlocked.html>.
///
/// Put a character `c` into `stdout` without locking `stdout`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putchar_unlocked(c: c_int) -> c_int {
    unsafe { putc_unlocked(c, stdout) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/puts.html>.
///
/// Put a string `s` into `stdout`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn puts(s: *const c_char) -> c_int {
    let mut stream = unsafe { (&mut *stdout).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    let buf = unsafe { slice::from_raw_parts(CCharPtrToU8Ptr::cast_mut(s), strlen(s)) };

    if stream.write_all(buf).is_err() {
        return -1;
    }
    if stream.write(b"\n").is_err() {
        return -1;
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xsh/putw.html>.
///
/// Marked legacy in SUS Version 2.
///
/// Put an integer `w` into `stream`
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putw(w: c_int, stream: *mut FILE) -> c_int {
    c_int::try_from(unsafe {
        fwrite(
            ptr::from_ref::<c_int>(&w).cast(),
            mem::size_of_val(&w),
            1,
            stream,
        )
    })
    .expect("output always fits in c_int")
        - 1
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/remove.html>.
///
/// Delete file or directory `path`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove(path: *const c_char) -> c_int {
    let path = unsafe { CStr::from_ptr(path) };
    Sys::unlink(path)
        .or_else(|error| {
            // A directory is removed with rmdir. Any other failure of unlink
            // (a name that does not exist, a sticky directory of another
            // owner, a file in a directory without write permission) is the
            // answer of remove.
            let refused_directory = error.0 == errno::EPERM || error.0 == errno::EISDIR;
            let mut info = crate::header::sys_stat::stat::default();
            let is_directory = refused_directory
                && Sys::lstat(path, Out::from_mut(&mut info)).is_ok()
                && info.st_mode & crate::header::sys_stat::S_IFMT
                    == crate::header::sys_stat::S_IFDIR;
            if is_directory {
                Sys::rmdir(path)
            } else {
                Err(error)
            }
        })
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/rename.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rename(oldpath: *const c_char, newpath: *const c_char) -> c_int {
    let oldpath = unsafe { CStr::from_ptr(oldpath) };
    let newpath = unsafe { CStr::from_ptr(newpath) };
    Sys::rename(oldpath, newpath)
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/renameat.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn renameat(
    old_dir: c_int,
    old_path: *const c_char,
    new_dir: c_int,
    new_path: *const c_char,
) -> c_int {
    let old_path = unsafe { CStr::from_ptr(old_path) };
    let new_path = unsafe { CStr::from_ptr(new_path) };
    Sys::renameat(old_dir, old_path, new_dir, new_path)
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://www.man7.org/linux/man-pages/man2/rename.2.html>.
///
/// Non-POSIX. Seems to be a GNU extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn renameat2(
    old_dir: c_int,
    old_path: *const c_char,
    new_dir: c_int,
    new_path: *const c_char,
    flags: c_uint,
) -> c_int {
    let old_path = unsafe { CStr::from_ptr(old_path) };
    let new_path = unsafe { CStr::from_ptr(new_path) };
    Sys::renameat2(old_dir, old_path, new_dir, new_path, flags)
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/rewind.html>.
///
/// Rewind `stream` back to the beginning of it
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rewind(stream: *mut FILE) {
    unsafe { fseeko(stream, 0, SEEK_SET) };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/setbuf.html>.
///
/// Reset `stream` to use buffer `buf`. Buffer must be `BUFSIZ` in length
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setbuf(stream: *mut FILE, buf: *mut c_char) {
    unsafe {
        setvbuf(
            stream,
            buf,
            if buf.is_null() { _IONBF } else { _IOFBF },
            BUFSIZ as usize,
        )
    };
}

/// See <https://www.man7.org/linux/man-pages/man3/setlinebuf.3.html>.
///
/// Non-POSIX.
///
/// Set buffering of `stream` to line buffered
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setlinebuf(stream: *mut FILE) {
    unsafe { setvbuf(stream, ptr::null_mut(), _IOLBF, 0) };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/setvbuf.html>.
///
/// Reset `stream` to use buffer `buf` of size `size`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setvbuf(
    stream: *mut FILE,
    buf: *mut c_char,
    mode: c_int,
    size: size_t,
) -> c_int {
    // TODO: POSIX does not define what happen if there's pending buffer, so this function will drop it.
    let mut stream = unsafe { (*stream).lock() };
    stream.flags |= F_SVB;
    let size = if size == 0 { BUFSIZ_USIZE } else { size };

    stream.read_buf = if mode != _IONBF {
        // TODO: read_buf does not support line mode
        if buf.is_null() {
            Buffer::Owned(Some(vec![0; size]))
        } else {
            Buffer::Borrowed(unsafe { slice::from_raw_parts_mut(buf.cast::<u8>(), size) })
        }
    } else {
        Buffer::Unbuffered([0])
    };
    // What the old buffer held goes with it.
    stream.read_pos = 0;
    stream.read_size = 0;

    // SAFETY: We take out stream.writer then immediately set again
    let writer = core::mem::replace(&mut stream.writer, unsafe { core::mem::zeroed() });
    let dummy_writer = core::mem::replace(
        &mut stream.writer,
        match mode {
            _IONBF => writer.to_unbuffered(),
            _IOLBF => writer.to_line_buffered(),
            _IOFBF => writer.to_byte_buffered(),
            // TODO: Should EINVAL?
            _ => writer,
        },
    );
    // TODO: does not support borrowing buf
    stream.writer.set_capacity(size);
    // do not drop the zeroed() fake writer
    core::mem::forget(dummy_writer);

    0
}

/// See <https://pubs.opengroup.org/onlinepubs/009604599/functions/tempnam.html>.
///
/// Marked obsolescent in issue 7.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tempnam(dir: *const c_char, pfx: *const c_char) -> *mut c_char {
    unsafe fn is_appropriate(pos_dir: *const c_char) -> bool {
        !pos_dir.is_null() && unsafe { unistd::access(pos_dir, unistd::W_OK) } == 0
    }

    // directory search order is env!(TMPDIR), dir, P_tmpdir, "/tmp"
    let dirname = {
        // Null in the secure mode: the caller names no directory there.
        let tmpdir = unsafe { stdlib::secure_getenv(c"TMPDIR".as_ptr().cast()) };
        [tmpdir, dir, P_tmpdir.as_ptr().cast()]
            .iter()
            .copied()
            .find(|&d| unsafe { is_appropriate(d) })
            .unwrap_or(c"/tmp".as_ptr().cast())
    };
    let dirname_len = unsafe { string::strlen(dirname) };

    let prefix_len = unsafe { string::strnlen_s(pfx, 5) };

    // allocate enough for dirname "/" prefix "XXXXXX\0"
    let mut out_buf =
        unsafe { platform::alloc(dirname_len + 1 + prefix_len + L_tmpnam as usize + 1) }
            .cast::<c_char>();

    if !out_buf.is_null() {
        // copy the directory name and prefix into the allocated buffer
        unsafe { out_buf.copy_from_nonoverlapping(dirname, dirname_len) };
        unsafe { *out_buf.add(dirname_len) = ByteLiteral::cast_cchar(b'/') };
        unsafe {
            out_buf
                .add(dirname_len + 1)
                .copy_from_nonoverlapping(pfx, prefix_len)
        };

        // use the same mechanism as tmpnam to get the file name
        if unsafe {
            #[expect(deprecated)]
            tmpnam_inner(out_buf, dirname_len + 1 + prefix_len)
        }
        .is_null()
        {
            // failed to find a valid file name, so we need to free the buffer
            unsafe { platform::free(out_buf.cast()) };
            out_buf = ptr::null_mut();
        }
    }

    out_buf
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/tmpfile.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tmpfile() -> *mut FILE {
    let mut file_name = *b"/tmp/tmpfileXXXXXX\0";
    let file_name = file_name.as_mut_ptr().cast::<c_char>();
    let fd = unsafe { stdlib::mkstemp(file_name) };

    if fd < 0 {
        return ptr::null_mut();
    }

    let fp = unsafe { fdopen(fd, c"w+".as_ptr()) };
    {
        let file_name = unsafe { CStr::from_ptr(file_name) };
        if let Ok(()) = Sys::unlink(file_name) {}; // TODO handle error
    }

    if fp.is_null()
        && let Ok(()) = Sys::close(fd)
    {}; // TODO handle error

    fp
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/tmpnam.html>.
///
/// Marked obsolescent in issue 7.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tmpnam(s: *mut c_char) -> *mut c_char {
    let buf = if s.is_null() {
        (&raw mut TMPNAM_BUF).cast()
    } else {
        s
    };

    unsafe { *buf = ByteLiteral::cast_cchar(b'/') };
    unsafe {
        #[expect(deprecated)]
        tmpnam_inner(buf, 1)
    }
}

#[deprecated]
unsafe extern "C" fn tmpnam_inner(buf: *mut c_char, offset: usize) -> *mut c_char {
    const TEMPLATE: &[u8] = b"XXXXXX\0";

    unsafe {
        buf.add(offset)
            .copy_from_nonoverlapping(TEMPLATE.as_ptr().cast(), TEMPLATE.len())
    };

    let err = platform::ERRNO.get();
    unsafe {
        #[expect(deprecated)]
        stdlib::mktemp(buf)
    };
    if unsafe { *buf } == 0 {
        // A name that could not be made leaves the errno of the failure
        // (ENOSYS without a source of entropy), which tempnam reports.
        ptr::null_mut()
    } else {
        platform::ERRNO.set(err);
        buf
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ungetc.html>.
///
/// Push character `c` back onto `stream` so it'll be read next
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ungetc(c: c_int, stream: *mut FILE) -> c_int {
    let mut stream = unsafe { (*stream).lock() };
    if (*stream).try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    if c == EOF {
        return EOF;
    }
    stream.push_unget(c as u8);
    c_int::from(c as u8)
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfprintf(file: *mut FILE, format: *const c_char, ap: va_list) -> c_int {
    let mut file = unsafe { (*file).lock() };
    if file.try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    // stafeto: a stream with no buffer (stderr) holds the text of one call
    // in a buffer of GATHER bytes on this stack while it is formatted, and
    // writes it with as few writes as it fills, so that the line of a
    // message does not come apart among the lines of other programs.
    if matches!(file.writer, FileInnerWriter::Unbuffered(_)) && file.mem.is_none() {
        let mut gather = Gather {
            buf: [0; GATHER],
            len: 0,
        };
        file.gather = &mut gather;
        let mut n = unsafe { printf::printf(&mut *file, CStr::from_ptr(format), ap) };
        if file.flush_gather().is_err() {
            n = -1;
        }
        file.gather = ptr::null_mut();
        return n;
    }
    unsafe { printf::printf(&mut *file, CStr::from_ptr(format), ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fprintf(file: *mut FILE, format: *const c_char, __valist: ...) -> c_int {
    unsafe { vfprintf(file, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vdprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vdprintf(fd: c_int, format: *const c_char, ap: va_list) -> c_int {
    let mut f = File::new(fd);

    // We don't want to close the file on drop; we're merely
    // borrowing the file descriptor here
    f.reference = true;

    unsafe { printf::printf(f, CStr::from_ptr(format), ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/dprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dprintf(fd: c_int, format: *const c_char, __valist: ...) -> c_int {
    unsafe { vdprintf(fd, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vprintf(format: *const c_char, ap: va_list) -> c_int {
    unsafe { vfprintf(&raw mut *stdout, format, ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn printf(format: *const c_char, __valist: ...) -> c_int {
    unsafe { vfprintf(&raw mut *stdout, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vasprintf(
    strp: *mut *mut c_char,
    format: *const c_char,
    ap: va_list,
) -> c_int {
    let mut alloc_writer = CVec::new();
    let ret = unsafe { printf::printf(&mut alloc_writer, CStr::from_ptr(format), ap) };
    if ret < 0 {
        return ret;
    }
    if let Err(crate::c_vec::AllocError) = alloc_writer.push(0)
        && let Err(crate::c_vec::AllocError) = alloc_writer.shrink_to_fit()
    {
        platform::ERRNO.set(errno::ENOMEM);
        return -1;
    }
    unsafe { *strp = alloc_writer.leak().cast::<c_char>() };
    ret
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn asprintf(
    strp: *mut *mut c_char,
    format: *const c_char,
    __valist: ...
) -> c_int {
    unsafe { vasprintf(strp, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsnprintf(
    s: *mut c_char,
    n: size_t,
    format: *const c_char,
    ap: va_list,
) -> c_int {
    // An empty result still ends the buffer.
    if n > 0 {
        unsafe { *s = 0 };
    }
    unsafe {
        printf::printf(
            &mut platform::StringWriter(s, n),
            CStr::from_ptr(format),
            ap,
        )
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn snprintf(
    s: *mut c_char,
    n: size_t,
    format: *const c_char,
    __valist: ...
) -> c_int {
    // An empty result still ends the buffer.
    if n > 0 {
        unsafe { *s = 0 };
    }
    unsafe {
        printf::printf(
            &mut platform::StringWriter(s, n),
            CStr::from_ptr(format),
            __valist,
        )
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsprintf(s: *mut c_char, format: *const c_char, ap: va_list) -> c_int {
    unsafe {
        printf::printf(
            &mut platform::UnsafeStringWriter(s.cast::<u8>()),
            CStr::from_ptr(format),
            ap,
        )
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fprintf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sprintf(s: *mut c_char, format: *const c_char, __valist: ...) -> c_int {
    unsafe {
        printf::printf(
            &mut platform::UnsafeStringWriter(s.cast::<u8>()),
            CStr::from_ptr(format),
            __valist,
        )
    }
}

/// The characters of a narrow format.
fn format_chars(format: *const c_char) -> Vec<u32> {
    unsafe { CStr::from_ptr(format) }
        .to_bytes()
        .iter()
        .map(|&b| u32::from(b))
        .collect()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vfscanf(file: *mut FILE, format: *const c_char, ap: va_list) -> c_int {
    let mut file = unsafe { (*file).lock() };
    if file.try_set_byte_orientation_unlocked().is_err() {
        return -1;
    }

    let f: &mut FILE = &mut file;
    let format = format_chars(format);
    unsafe { scanf::scan(&mut scanf::ByteStream(f), &format, false, ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fscanf(file: *mut FILE, format: *const c_char, __valist: ...) -> c_int {
    unsafe { vfscanf(file, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vscanf(format: *const c_char, ap: va_list) -> c_int {
    unsafe { vfscanf(&raw mut *stdin, format, ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scanf(format: *const c_char, __valist: ...) -> c_int {
    unsafe { vfscanf(&raw mut *stdin, format, __valist) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/vfscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsscanf(s: *const c_char, format: *const c_char, ap: va_list) -> c_int {
    let input = unsafe { CStr::from_ptr(s) }.to_bytes();
    let format = format_chars(format);
    unsafe { scanf::scan(&mut scanf::Bytes::new(input), &format, false, ap) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fscanf.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sscanf(s: *const c_char, format: *const c_char, __valist: ...) -> c_int {
    unsafe { vsscanf(s, format, __valist) }
}

pub unsafe fn flush_io_streams() {
    // Exit flushes every open stream (XSH exit) and keeps each stream that
    // can hold output locked for good (as musl does), so that a thread that
    // still writes cannot tear a line while its buffer goes out and cannot
    // add to the buffer after it went out. A stream that is read only, or has
    // no buffer, is not locked: a thread that waits in a read under its lock
    // does not hold the exit. The streams that fopen and the others made put
    // their flush here when the first of them was made, so that a program
    // that opens none carries no code for them.
    flush_final(unsafe { stdout });
    flush_final(unsafe { stderr });
    let hook = FLUSH_OPEN.load(Ordering::Acquire);
    if !hook.is_null() {
        let hook: fn() = unsafe { mem::transmute(hook) };
        hook();
    }
}

/// Flushes a stream for the last time and keeps its lock.
fn flush_final(stream: *mut FILE) {
    let stream = unsafe { &mut *stream };
    // A stream for reading alone, or one with no buffer, holds nothing back.
    if stream.flags & constants::F_NOWR != 0 || matches!(stream.writer, FileInnerWriter::Unbuffered(_)) && stream.gather.is_null() {
        let _ = stream.flush();
        return;
    }
    // A stream whose buffer looks empty owes nothing, and yet a thread inside a line may just have sent
    // a full buffer out and go on to fill the next one, which nobody would send. So exit waits a while
    // for its lock. Not for ever: the holder may wait in a write with nothing buffered, or have been
    // cancelled in one. A stream for reading and writing is not waited for at all: its holder may wait
    // in a read.
    if stream.writer.pending() != 0 || !stream.gather.is_null() {
        unsafe { flockfile(stream) };
    } else if !lock_for_exit(stream, stream.flags & constants::F_NORD != 0) {
        return;
    }
    // The lock stays: nothing writes to the stream after this.
    let _ = stream.flush();
    let _ = stream.sync_memory();
}

/// The pauses of a millisecond that exit still makes for the locks of streams with nothing buffered:
/// two seconds for all of them together.
static EXIT_PAUSES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(2000);

/// Whether the lock came: at once, or with `wait` within the pauses that are left.
fn lock_for_exit(stream: *mut FILE, wait: bool) -> bool {
    loop {
        if unsafe { ftrylockfile(stream) } == 0 {
            return true;
        }
        // The holder went on with its line: what it left in the buffer is owed.
        if wait && unsafe { (*stream).writer.pending() } != 0 {
            unsafe { flockfile(stream) };
            return true;
        }
        let left = EXIT_PAUSES.load(Ordering::Relaxed);
        if !wait || left == 0 {
            return false;
        }
        EXIT_PAUSES.store(left - 1, Ordering::Relaxed);
        let pause = crate::header::bits_timespec::timespec {
            tv_sec: 0,
            tv_nsec: 1_000_000,
        };
        let _ = unsafe { Sys::nanosleep(&pause, ptr::null_mut()) };
    }
}

/// The function that flushes the streams of `OPEN_STREAMS`, set by `track`.
static FLUSH_OPEN: core::sync::atomic::AtomicPtr<()> =
    core::sync::atomic::AtomicPtr::new(ptr::null_mut());

/// Flushes the streams of the list for the last time. The list stays locked
/// (as `fflush(NULL)` takes it before a stream, `fclose` takes it after its
/// stream is let go), so that no stream is freed or added meanwhile.
fn flush_open_streams() {
    let open = OPEN_STREAMS.lock();
    for &stream in open.iter() {
        flush_final(stream as *mut FILE);
    }
    mem::forget(open);
}

/// The streams `fopen`, `fdopen`, `popen` and the memory streams made and
/// `fclose` has not closed, which exit and `fflush(NULL)` flush.
static OPEN_STREAMS: crate::sync::Mutex<Vec<usize>> = crate::sync::Mutex::new(Vec::new());

/// Enters a new stream in the list of the open ones.
pub(crate) fn track(stream: *mut FILE) -> *mut FILE {
    OPEN_STREAMS.lock().push(stream as usize);
    FLUSH_OPEN.store(flush_open_streams as fn() as *mut (), Ordering::Release);
    stream
}

/// `fork`, in the parent before the copy: the list of open streams and the
/// table of memory streams are locked (the locks of the streams are not: a
/// thread may hold one through a read with no end).
pub(crate) fn fork_prepare() {
    unsafe { OPEN_STREAMS.manual_lock() };
    memfile::fork_prepare();
}

/// `fork`, in the parent after the copy.
pub(crate) fn fork_parent() {
    memfile::fork_release();
    unsafe { OPEN_STREAMS.manual_unlock() };
}

/// `fork`, in the child: the lock of every open stream is free again (the
/// thread of the parent that held one is not in the child, and the exit of
/// the child takes the locks), then the list and the table.
pub(crate) fn fork_child() {
    // SAFETY: the list is locked by this thread (fork_prepare).
    for &stream in unsafe { &*OPEN_STREAMS.as_ptr() }.iter() {
        unsafe { (*(stream as *mut FILE)).reset_lock_after_fork() };
    }
    memfile::fork_release();
    unsafe { OPEN_STREAMS.manual_unlock() };
}

/// Takes a stream out of the list as it closes.
fn untrack(stream: *mut FILE) {
    let mut open = OPEN_STREAMS.lock();
    if let Some(at) = open.iter().position(|&s| s == stream as usize) {
        open.swap_remove(at);
    }
}

/// Non-POSIX (BSD), see <https://www.man7.org/linux/man-pages/man3/setbuffer.3.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setbuffer(stream: *mut FILE, buf: *mut c_char, size: size_t) {
    unsafe { setvbuf(stream, buf, if buf.is_null() { _IONBF } else { _IOFBF }, size) };
}
