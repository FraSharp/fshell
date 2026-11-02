// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Unix directory and stat primitives shared by every fshell filesystem walker.
//!
//! `d_name` is a length-prefixed field on the BSDs and a C string elsewhere;
//! `st_mode`, `st_nlink` and `st_dev` widen or narrow between Linux and Darwin.
//! Normalizing both here keeps the walkers free of `cfg` noise.

#![allow(clippy::unnecessary_cast)]

use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Bytes a filesystem block occupies in `st_blocks`.
const ST_BLOCK_BYTES: u64 = 512;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
))]
#[inline]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: libc exposes the calling thread's errno slot.
    unsafe { libc::__error() }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "dragonfly"
)))]
#[inline]
fn errno_location() -> *mut libc::c_int {
    // SAFETY: libc exposes the calling thread's errno slot.
    unsafe { libc::__errno_location() }
}

/// Clear errno before a libc iterator whose null return is ambiguous.
#[inline]
pub fn clear_errno() {
    // SAFETY: errno_location points to this thread's writable errno slot.
    unsafe { *errno_location() = 0 };
}

/// Return the errno value left by this thread's last libc operation.
#[inline]
pub fn current_errno() -> libc::c_int {
    // SAFETY: errno_location points to this thread's readable errno slot.
    unsafe { *errno_location() }
}

/// The name bytes of a `dirent` entry, excluding the terminator.
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
))]
pub fn get_dirent_name(entry: &libc::dirent) -> &[u8] {
    // SAFETY: entry.d_name is a valid char array and d_namlen holds its length.
    unsafe {
        std::slice::from_raw_parts(entry.d_name.as_ptr() as *const u8, entry.d_namlen as usize)
    }
}

/// The name bytes of a `dirent` entry, excluding the terminator.
#[cfg(not(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
)))]
pub fn get_dirent_name(entry: &libc::dirent) -> &[u8] {
    // SAFETY: entry.d_name is a null-terminated C string.
    unsafe { std::ffi::CStr::from_ptr(entry.d_name.as_ptr()).to_bytes() }
}

/// Normalize the device field to the width used by `MetadataExt::dev`.
pub fn stat_device(stat: &libc::stat) -> u64 {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        stat.st_dev as u64
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "openbsd",
        target_os = "dragonfly"
    )))]
    {
        stat.st_dev
    }
}

/// The fields a filesystem walk needs, normalized across platforms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    pub device: u64,
    pub inode: u64,
    pub links: u64,
    /// `st_size`: apparent size in bytes.
    pub size: u64,
    /// `st_blocks` in bytes, as the filesystem allocated them.
    pub blocks: u64,
    pub mode: u32,
}

impl Stat {
    fn from_libc(stat: &libc::stat) -> Self {
        Self {
            device: stat_device(stat),
            inode: stat.st_ino as u64,
            links: stat.st_nlink as u64,
            size: stat.st_size.max(0) as u64,
            blocks: stat.st_blocks.max(0) as u64 * ST_BLOCK_BYTES,
            mode: stat.st_mode as u32,
        }
    }

    /// A directory entry type, ignoring whether it is a symlink.
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.mode & libc::S_IFMT as u32 == libc::S_IFDIR as u32
    }

    #[inline]
    pub fn is_symlink(&self) -> bool {
        self.mode & libc::S_IFMT as u32 == libc::S_IFLNK as u32
    }

    /// The bytes that count toward disk usage: allocated blocks by default,
    /// apparent size when the caller asks for it.
    #[inline]
    pub fn usage_bytes(&self, apparent: bool) -> u64 {
        if apparent { self.size } else { self.blocks }
    }
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

#[inline]
fn errno_for(stat_result: libc::c_int) -> Option<io::Error> {
    if stat_result == 0 {
        None
    } else {
        Some(last_error())
    }
}

/// `stat`/`lstat` a path.
pub fn stat_path(path: &Path, follow_links: bool) -> io::Result<Stat> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))?;
    let mut raw = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: c_path is null-terminated and raw is a writable stat buffer.
    let result = unsafe {
        if follow_links {
            libc::stat(c_path.as_ptr(), raw.as_mut_ptr())
        } else {
            libc::lstat(c_path.as_ptr(), raw.as_mut_ptr())
        }
    };
    match errno_for(result) {
        None => {
            // SAFETY: the call succeeded, so the buffer is initialized.
            let stat = unsafe { raw.assume_init() };
            Ok(Stat::from_libc(&stat))
        }
        Some(error) => Err(error),
    }
}

/// `fstat` an open descriptor.
pub fn stat_fd(fd: RawFd) -> io::Result<Stat> {
    let mut raw = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: fd is an open descriptor and raw is a writable stat buffer.
    let result = unsafe { libc::fstat(fd, raw.as_mut_ptr()) };
    match errno_for(result) {
        None => {
            // SAFETY: the call succeeded, so the buffer is initialized.
            let stat = unsafe { raw.assume_init() };
            Ok(Stat::from_libc(&stat))
        }
        Some(error) => Err(error),
    }
}

/// One directory entry with its metadata already resolved.
#[derive(Debug, Clone)]
pub struct RawEntry {
    pub name: OsString,
    pub stat: Stat,
}

/// An entry that could not be stat'ed, reported instead of silently dropped.
#[derive(Debug)]
pub struct EntryError {
    pub name: OsString,
    pub error: io::Error,
}

/// Everything read from one directory scan.
pub struct DirectoryScan {
    pub entries: Vec<RawEntry>,
    pub errors: Vec<EntryError>,
    /// Entries skipped because they appeared while the directory was read.
    pub vanished: usize,
}

struct FdGuard(RawFd);

impl Drop for FdGuard {
    fn drop(&mut self) {
        if self.0 >= 0 {
            // SAFETY: the guard owns this descriptor.
            unsafe { libc::close(self.0) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct DirGuard(*mut libc::DIR);

#[cfg(not(target_os = "macos"))]
impl Drop for DirGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the guard owns this DIR pointer.
            unsafe { libc::closedir(self.0) };
        }
    }
}

/// Open a directory for reading its entries. `O_NOFOLLOW` keeps a path that a
/// concurrent process swapped for a symlink from redirecting the scan, unless
/// the caller asked to follow links.
fn open_dir(path: &Path, follow_links: bool) -> io::Result<RawFd> {
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))?;
    let flags = if follow_links {
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC
    } else {
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
    };
    // SAFETY: c_path is null-terminated; the returned descriptor is checked below.
    let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
    if fd < 0 {
        return Err(last_error());
    }
    Ok(fd)
}

/// Read every entry of one directory, with each entry's metadata already
/// resolved through the directory descriptor, so no path is re-resolved per
/// entry.
///
/// Entries are never followed, so a symlinked directory appears as a symlink.
pub fn scan_dir(path: &Path, follow_links: bool) -> io::Result<DirectoryScan> {
    let fd = open_dir(path, follow_links)?;
    #[cfg(target_os = "macos")]
    {
        bulk::scan(fd)
    }
    #[cfg(not(target_os = "macos"))]
    {
        dirent::scan(fd)
    }
}

/// `stat`/`lstat` one name below an open directory, without building a path.
pub fn stat_at(dir: RawFd, name: &std::ffi::OsStr, follow_links: bool) -> io::Result<Stat> {
    let name = CString::new(name.as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "name contains a null byte"))?;
    let mut raw = std::mem::MaybeUninit::<libc::stat>::uninit();
    let flags = if follow_links {
        0
    } else {
        libc::AT_SYMLINK_NOFOLLOW
    };
    // SAFETY: name is null-terminated and raw is a writable stat buffer.
    let result = unsafe { libc::fstatat(dir, name.as_ptr(), raw.as_mut_ptr(), flags) };
    match errno_for(result) {
        None => {
            // SAFETY: the call succeeded, so the buffer is initialized.
            let stat = unsafe { raw.assume_init() };
            Ok(Stat::from_libc(&stat))
        }
        Some(error) => Err(error),
    }
}

/// `readdir` plus one `fstatat` per entry.
#[cfg(not(target_os = "macos"))]
mod dirent {
    use super::*;

    pub(super) fn scan(raw_fd: RawFd) -> io::Result<DirectoryScan> {
        // SAFETY: fdopendir takes ownership of the descriptor on success only.
        let dir = unsafe { libc::fdopendir(raw_fd) };
        if dir.is_null() {
            let error = last_error();
            // SAFETY: the descriptor is still owned here because fdopendir failed.
            unsafe { libc::close(raw_fd) };
            return Err(error);
        }
        let guard = DirGuard(dir);
        // SAFETY: dir is a live DIR for this guard.
        let fd = unsafe { libc::dirfd(dir) };
        if fd < 0 {
            return Err(last_error());
        }

        let mut entries = Vec::new();
        let mut errors = Vec::new();
        let mut vanished = 0usize;
        loop {
            clear_errno();
            // SAFETY: dir is a live DIR; the entry is valid until the next call.
            let dirent = unsafe { libc::readdir(dir) };
            if dirent.is_null() {
                let errno = current_errno();
                if errno != 0 {
                    return Err(io::Error::from_raw_os_error(errno));
                }
                break;
            }
            // SAFETY: dirent is a live entry returned by readdir.
            let dirent = unsafe { &*dirent };
            let name = get_dirent_name(dirent);
            if name == b"." || name == b".." {
                continue;
            }
            let name_os = OsStr::from_bytes(name);
            match stat_at(fd, name_os, false) {
                Ok(stat) => entries.push(RawEntry {
                    name: name_os.to_os_string(),
                    stat,
                }),
                Err(error) if error.kind() == io::ErrorKind::NotFound => vanished += 1,
                Err(error) => errors.push(EntryError {
                    name: name_os.to_os_string(),
                    error,
                }),
            }
        }
        drop(guard);
        Ok(DirectoryScan {
            entries,
            errors,
            vanished,
        })
    }
}

/// One `getattrlistbulk` call per buffer of entries instead of one `readdir`
/// and one `fstatat` per entry: the kernel returns the names and the
/// attributes this walk needs together.
#[cfg(target_os = "macos")]
mod bulk {
    use super::*;
    use std::cell::RefCell;

    const BUFFER_BYTES: usize = 128 * 1024;

    /// Attributes requested for every entry. The parser reads them in
    /// ascending bit order within each group, which is how the kernel packs
    /// them: name, device, type, mode, file id, then the file group.
    const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
        | libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_DEVID
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_ACCESSMASK
        | libc::ATTR_CMN_FILEID;
    const FILE: u32 =
        libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_TOTALSIZE | libc::ATTR_FILE_ALLOCSIZE;

    thread_local! {
        /// Reused across directories so a walk allocates one buffer per thread.
        static BUFFER: RefCell<Vec<u8>> = RefCell::new(vec![0; BUFFER_BYTES]);
    }

    pub(super) fn scan(raw_fd: RawFd) -> io::Result<DirectoryScan> {
        let guard = FdGuard(raw_fd);
        let mut list: libc::attrlist = unsafe { std::mem::zeroed() };
        list.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        list.commonattr = COMMON;
        list.fileattr = FILE;

        let mut entries = Vec::new();
        let mut errors = Vec::new();

        BUFFER.with(|buffer| -> io::Result<()> {
            let mut buffer = buffer.borrow_mut();
            loop {
                // SAFETY: the buffer is `buffer.len()` writable bytes, the list
                // is initialized, and the descriptor is live for this guard.
                let count = unsafe {
                    libc::getattrlistbulk(
                        guard.0,
                        &mut list as *mut libc::attrlist as *mut std::ffi::c_void,
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        0,
                    )
                };
                if count < 0 {
                    return Err(last_error());
                }
                if count == 0 {
                    return Ok(());
                }
                let mut offset = 0usize;
                for _ in 0..count {
                    let Some(length) = read_u32(&buffer, offset) else {
                        return Err(malformed());
                    };
                    let length = length as usize;
                    let Some(raw) = buffer.get(offset..offset + length) else {
                        return Err(malformed());
                    };
                    offset += length;
                    let Some(parsed) = parse_entry(raw) else {
                        return Err(malformed());
                    };
                    if parsed.name == b"." || parsed.name == b".." {
                        continue;
                    }
                    let name = OsStr::from_bytes(parsed.name);
                    // The file group is absent for directories and symbolic
                    // links, whose own size still counts toward the total.
                    let stat = if parsed.has_file_attributes {
                        parsed.stat
                    } else {
                        match stat_at(guard.0, name, false) {
                            Ok(stat) => stat,
                            Err(error) => {
                                errors.push(EntryError {
                                    name: name.to_os_string(),
                                    error,
                                });
                                continue;
                            }
                        }
                    };
                    entries.push(RawEntry {
                        name: name.to_os_string(),
                        stat,
                    });
                }
            }
        })?;

        Ok(DirectoryScan {
            entries,
            errors,
            vanished: 0,
        })
    }

    fn malformed() -> io::Error {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the kernel returned a malformed attribute buffer",
        )
    }

    fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }

    fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    }

    fn read_i64(bytes: &[u8], at: usize) -> Option<i64> {
        Some(i64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
    }

    /// One entry of a bulk response.
    struct Parsed<'a> {
        name: &'a [u8],
        stat: Stat,
        has_file_attributes: bool,
    }

    /// `fsobj_type_t` values, which are not `st_mode` bits.
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VBLK: u32 = 3;
    const VCHR: u32 = 4;
    const VLNK: u32 = 5;
    const VSOCK: u32 = 6;
    const VFIFO: u32 = 7;

    fn object_mode(object_type: u32) -> u32 {
        match object_type {
            VREG => libc::S_IFREG as u32,
            VDIR => libc::S_IFDIR as u32,
            VBLK => libc::S_IFBLK as u32,
            VCHR => libc::S_IFCHR as u32,
            VLNK => libc::S_IFLNK as u32,
            VSOCK => libc::S_IFSOCK as u32,
            VFIFO => libc::S_IFIFO as u32,
            _ => 0,
        }
    }

    /// Parse one entry: `[length][attribute_set_t][attributes in bit order]`.
    fn parse_entry(entry: &[u8]) -> Option<Parsed<'_>> {
        let length = read_u32(entry, 0)? as usize;
        if length != entry.len() {
            return None;
        }
        let common = read_u32(entry, 4)?;
        let file = read_u32(entry, 16)?;
        let mut at = 24usize;

        let mut name: &[u8] = &[];
        if common & libc::ATTR_CMN_NAME != 0 {
            // The offset is relative to the attribute reference itself.
            let offset = i32::from_ne_bytes(entry.get(at..at + 4)?.try_into().ok()?);
            let length = read_u32(entry, at + 4)? as usize;
            let start = usize::try_from(at as i64 + i64::from(offset)).ok()?;
            let raw = entry.get(start..start + length)?;
            name = raw.strip_suffix(&[0]).unwrap_or(raw);
            at += 8;
        }
        let mut device = 0u64;
        if common & libc::ATTR_CMN_DEVID != 0 {
            device = u64::from(read_u32(entry, at)?);
            at += 4;
        }
        let mut mode = 0u32;
        if common & libc::ATTR_CMN_OBJTYPE != 0 {
            mode = object_mode(read_u32(entry, at)?);
            at += 4;
        }
        if common & libc::ATTR_CMN_ACCESSMASK != 0 {
            // The access mask already carries the file type bits.
            mode = read_u32(entry, at)?;
            at += 4;
        }
        let mut inode = 0u64;
        if common & libc::ATTR_CMN_FILEID != 0 {
            inode = read_u64(entry, at)?;
            at += 8;
        }
        let mut links = 0u64;
        if file & libc::ATTR_FILE_LINKCOUNT != 0 {
            links = u64::from(read_u32(entry, at)?);
            at += 4;
        }
        let mut size = 0u64;
        if file & libc::ATTR_FILE_TOTALSIZE != 0 {
            size = read_i64(entry, at)?.max(0) as u64;
            at += 8;
        }
        let mut blocks = 0u64;
        if file & libc::ATTR_FILE_ALLOCSIZE != 0 {
            blocks = read_i64(entry, at)?.max(0) as u64;
        }
        Some(Parsed {
            name,
            stat: Stat {
                device,
                inode,
                links,
                size,
                blocks,
                mode,
            },
            has_file_attributes: file != 0,
        })
    }
}
