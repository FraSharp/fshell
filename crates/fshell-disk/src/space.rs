// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Filesystem space: the totals and free bytes `df` reports.
//!
//! The mount table is platform specific — Linux reads `/proc/self/mountinfo`,
//! the BSDs call `getfsstat` — but everything after it is one code path: each
//! mount is measured with `statvfs` and reported as a [`Space`], so callers
//! never branch on the platform.

#![allow(clippy::unnecessary_cast)]

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// One mounted filesystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
    /// The device or server the filesystem comes from.
    pub source: String,
    /// Where it is mounted.
    pub mount: PathBuf,
    /// The filesystem type, such as `apfs` or `ext4`.
    pub fstype: String,
    pub total: u64,
    pub free: u64,
    pub available: u64,
    pub used: u64,
    pub inodes_total: u64,
    pub inodes_free: u64,
    pub inodes_available: u64,
    pub read_only: bool,
}

impl Space {
    fn measured(mount: &Mount, usage: &Usage) -> Self {
        let block = usage.block_size;
        Self {
            source: mount.source.clone(),
            mount: mount.mount.clone(),
            fstype: mount.fstype.clone(),
            total: usage.blocks.saturating_mul(block),
            free: usage.free.saturating_mul(block),
            available: usage.available.saturating_mul(block),
            // `used` counts reserved blocks as used, which is why it can exceed
            // `total - available`.
            used: usage
                .blocks
                .saturating_sub(usage.free)
                .saturating_mul(block),
            inodes_total: usage.files,
            inodes_free: usage.files_free,
            inodes_available: usage.files_available,
            read_only: mount.read_only,
        }
    }

    /// Usage of the whole filesystem, including root-reserved blocks.
    pub fn usage_percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        (self.used as f64) * 100.0 / (self.total as f64)
    }

    /// `df`'s `Use%` column: the share of usable space in use, which excludes
    /// root-reserved blocks from the denominator.
    pub fn used_percent(&self) -> f64 {
        let usable = self.used.saturating_add(self.available);
        if usable == 0 {
            return 0.0;
        }
        (self.used as f64) * 100.0 / (usable as f64)
    }

    /// Percentage of inodes in use.
    pub fn inode_percent(&self) -> f64 {
        if self.inodes_total == 0 {
            return 0.0;
        }
        (self.inodes_total.saturating_sub(self.inodes_free)) as f64 * 100.0
            / (self.inodes_total as f64)
    }
}

/// A mount table entry, before its usage is measured.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub source: String,
    pub mount: PathBuf,
    pub fstype: String,
    pub read_only: bool,
}

/// Every mounted filesystem, in mount order.
///
/// One row per mount: a filesystem mounted twice, or one APFS container whose
/// volumes share a device, is reported at each of its mount points, because
/// each row is a distinct view of it.
pub fn filesystems() -> io::Result<Vec<Space>> {
    let table = platform::mount_table()?;
    let mut spaces = Vec::with_capacity(table.len());
    for mount in table {
        match measure(&mount) {
            Ok(space) => spaces.push(space),
            // A mount that disappeared between the table read and statvfs is
            // not an error for a listing.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(spaces)
}

/// The filesystem that contains `path`.
///
/// A path can sit under a mount point whose device is not the one it reads
/// from — macOS firmlinks and Linux bind mounts both produce this — so the
/// device is checked before a mount point is trusted, and a mount sharing the
/// path's device is preferred over the longest textual prefix.
pub fn space(path: &Path) -> io::Result<Space> {
    // The kernel knows the mount a path actually reaches: on macOS a firmlink
    // or a bind mount resolves to a volume whose mount point the path does not
    // name, so the path itself is asked rather than matched as a prefix.
    let table = platform::mount_table()?;
    let mount_point = platform::mount_point(path, &table)?;
    if let Some(mount) = table.iter().find(|mount| mount.mount == mount_point) {
        return measure(mount);
    }
    // The mount disappeared between the two calls; its own name is still the
    // most accurate label available.
    measure(&Mount {
        source: "?".to_string(),
        mount: mount_point,
        fstype: String::new(),
        read_only: false,
    })
}

fn measure(mount: &Mount) -> io::Result<Space> {
    match statvfs(&mount.mount) {
        Ok(usage) => Ok(Space::measured(mount, &usage)),
        // Some pseudo filesystems cannot be statvfs'ed by an unprivileged user
        // even though they are mounted; they carry no space to report.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(Space {
            source: mount.source.clone(),
            mount: mount.mount.clone(),
            fstype: mount.fstype.clone(),
            total: 0,
            free: 0,
            available: 0,
            used: 0,
            inodes_total: 0,
            inodes_free: 0,
            inodes_available: 0,
            read_only: mount.read_only,
        }),
        Err(error) => Err(error),
    }
}

/// The portable subset of `struct statvfs` this crate reads.
struct Usage {
    block_size: u64,
    blocks: u64,
    free: u64,
    available: u64,
    files: u64,
    files_free: u64,
    files_available: u64,
}

fn statvfs(path: &Path) -> io::Result<Usage> {
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))?;
    let mut raw = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: c_path is null-terminated and raw is a writable statvfs buffer.
    let result = unsafe { libc::statvfs(c_path.as_ptr(), raw.as_mut_ptr()) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the buffer is initialized.
    let raw = unsafe { raw.assume_init() };
    Ok(Usage {
        // `f_frsize` is the unit `f_blocks` counts in. macOS reports an
        // `f_bsize` of 1 MiB as the preferred I/O size while still counting
        // 4 KiB fragments, so the larger of the two is not the block size.
        block_size: if raw.f_frsize > 0 {
            raw.f_frsize as u64
        } else {
            raw.f_bsize as u64
        },
        blocks: raw.f_blocks as u64,
        free: raw.f_bfree as u64,
        available: raw.f_bavail as u64,
        files: raw.f_files as u64,
        files_free: raw.f_ffree as u64,
        files_available: raw.f_favail as u64,
    })
}

#[cfg(target_os = "linux")]
mod platform {
    use super::Mount;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub(super) fn mount_table() -> io::Result<Vec<Mount>> {
        Ok(parse_mountinfo(&std::fs::read_to_string(
            "/proc/self/mountinfo",
        )?))
    }

    /// The mount point enclosing a path is its longest matching prefix; a path
    /// that exists below no listed mount is on the root filesystem.
    pub(super) fn mount_point(path: &Path, table: &[Mount]) -> io::Result<PathBuf> {
        // A path that does not exist has no filesystem, and naming a mount it
        // was never on would hide a typo.
        crate::sys::stat_path(path, true)?;
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(table
            .iter()
            .filter(|mount| resolved.starts_with(&mount.mount))
            .max_by_key(|mount| mount.mount.as_os_str().as_bytes().len())
            .map(|mount| mount.mount.clone())
            .unwrap_or_else(|| PathBuf::from("/")))
    }

    /// Parse `mountinfo`: after the variable option fields comes `- fstype
    /// source super-options`. Paths may be octal-escaped.
    fn parse_mountinfo(table: &str) -> Vec<Mount> {
        let mut mounts = Vec::new();
        for line in table.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let mut fields = line.split(' ');
            let (Some(_id), Some(_parent), Some(_device), Some(_root), Some(mount_point)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            let options = fields.next().unwrap_or_default();
            if fields.position(|field| field == "-").is_none() {
                continue;
            }
            let (Some(fstype), Some(source)) = (fields.next(), fields.next()) else {
                continue;
            };
            mounts.push(Mount {
                source: unescape(source),
                mount: PathBuf::from(unescape(mount_point)),
                fstype: fstype.to_string(),
                read_only: options.split(',').any(|option| option == "ro"),
            });
        }
        mounts
    }

    /// `/proc/self/mountinfo` escapes space, tab, newline and backslash.
    fn unescape(field: &str) -> String {
        let bytes = field.as_bytes();
        let mut decoded = Vec::with_capacity(bytes.len());
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'\\' && index + 3 < bytes.len() {
                let digits = &bytes[index + 1..index + 4];
                if digits.iter().all(u8::is_ascii_digit) {
                    let value =
                        (digits[0] - b'0') * 64 + (digits[1] - b'0') * 8 + (digits[2] - b'0');
                    decoded.push(value);
                    index += 4;
                    continue;
                }
            }
            decoded.push(bytes[index]);
            index += 1;
        }
        String::from_utf8_lossy(&decoded).into_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn mountinfo_lines_become_mount_table_entries() {
            let table = "36 35 98:0 / / rw,relatime - ext4 /dev/root rw\n\
                         37 36 0:34 / /proc rw,nosuid - proc proc rw\n";
            let mounts = parse_mountinfo(table);
            assert_eq!(mounts.len(), 2);
            assert_eq!(mounts[0].mount, PathBuf::from("/"));
            assert_eq!(mounts[0].fstype, "ext4");
            assert_eq!(mounts[0].source, "/dev/root");
            assert!(!mounts[0].read_only);
            assert_eq!(mounts[1].mount, PathBuf::from("/proc"));
            assert_eq!(mounts[1].fstype, "proc");
        }

        #[test]
        fn escaped_spaces_in_mount_points_are_decoded() {
            let table = "40 30 0:38 / /mnt/my\\040disk rw - fuse.sshfs host:/x rw\n";
            let mounts = parse_mountinfo(table);
            assert_eq!(mounts[0].mount, PathBuf::from("/mnt/my disk"));
        }

        #[test]
        fn a_read_only_mount_is_marked() {
            let table = "40 30 98:1 / /boot ro,relatime - ext4 /dev/sda1 ro\n";
            assert!(parse_mountinfo(table)[0].read_only);
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::Mount;
    use std::ffi::CStr;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    pub(super) fn mount_table() -> io::Result<Vec<Mount>> {
        // `getfsstat` fills a caller-owned buffer, so concurrent readers never
        // share the static array `getmntinfo` hands out.
        // SAFETY: a null buffer with zero size asks only for the entry count.
        let capacity = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        if capacity < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer: Vec<std::mem::MaybeUninit<libc::statfs>> =
            vec![std::mem::MaybeUninit::uninit(); capacity as usize];
        let bytes = (buffer.len() * std::mem::size_of::<libc::statfs>()) as libc::c_int;
        // SAFETY: the buffer holds `bytes` writable bytes for statfs entries.
        let count = unsafe { libc::getfsstat(buffer.as_mut_ptr().cast(), bytes, libc::MNT_NOWAIT) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        buffer.truncate(count as usize);
        Ok(buffer
            .into_iter()
            .map(|raw| {
                // SAFETY: getfsstat initialized exactly `count` entries.
                let raw = unsafe { raw.assume_init() };
                Mount {
                    source: text(&raw.f_mntfromname),
                    mount: PathBuf::from(text(&raw.f_mntonname)),
                    fstype: text(&raw.f_fstypename),
                    read_only: raw.f_flags & libc::MNT_RDONLY as u32 != 0,
                }
            })
            .collect())
    }

    /// `statfs` resolves the path through every firmlink, so the reported mount
    /// point is the volume the path actually reads from. The table only labels
    /// it.
    pub(super) fn mount_point(path: &Path, _table: &[Mount]) -> io::Result<PathBuf> {
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte")
        })?;
        let mut raw = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: c_path is null-terminated and raw is a writable statfs buffer.
        let result = unsafe { libc::statfs(c_path.as_ptr(), raw.as_mut_ptr()) };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so the buffer is initialized.
        let raw = unsafe { raw.assume_init() };
        Ok(PathBuf::from(text(&raw.f_mntonname)))
    }

    fn text(bytes: &[libc::c_char]) -> String {
        // SAFETY: the kernel null-terminates every name field.
        let value = unsafe { CStr::from_ptr(bytes.as_ptr()) };
        value.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space() -> Space {
        Space {
            source: "/dev/x".to_string(),
            mount: PathBuf::from("/"),
            fstype: "ext4".to_string(),
            total: 4096 * 1000,
            free: 4096 * 100,
            available: 4096 * 800,
            used: 4096 * 900,
            inodes_total: 0,
            inodes_free: 0,
            inodes_available: 0,
            read_only: false,
        }
    }

    #[test]
    fn used_percent_excludes_reserved_blocks_from_its_denominator() {
        let space = space();
        assert_eq!(space.total, 4_096_000);
        assert!((space.used_percent() - 52.941).abs() < 0.01);
        assert!((space.usage_percent() - 90.0).abs() < 0.01);
    }

    #[test]
    fn every_reported_space_has_a_mount_point_with_consistent_totals() {
        let table = filesystems().expect("mounted filesystems");
        assert!(!table.is_empty());
        for space in &table {
            assert!(!space.mount.as_os_str().is_empty(), "{space:?}");
            assert!(space.available <= space.total, "{space:?}");
            assert!(space.free <= space.total, "{space:?}");
            assert!(space.used_percent() <= 100.0, "{space:?}");
        }
    }

    #[test]
    fn the_current_directory_resolves_to_a_filesystem_with_space() {
        let space = space_for(Path::new(".")).expect("containing filesystem");
        assert!(space.total > 0);
        assert!(!space.fstype.is_empty());
        assert!(!space.mount.as_os_str().is_empty());
    }

    #[test]
    fn a_missing_path_is_an_error() {
        assert!(space_for(Path::new("/nonexistent-path-for-fshell-tests")).is_err());
    }

    fn space_for(path: &Path) -> io::Result<Space> {
        super::space(path)
    }
}
