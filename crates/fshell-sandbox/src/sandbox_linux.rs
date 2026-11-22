// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::{ConfinementError, SandboxMode, SandboxProfile};
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};

const LANDLOCK_RULE_PATH_BENEATH: i32 = 1;
const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;

const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

const LANDLOCK_ACCESS_NET_BIND_TCP: u64 = 1 << 0;
const LANDLOCK_ACCESS_NET_CONNECT_TCP: u64 = 1 << 1;

#[repr(C)]
#[allow(non_camel_case_types)]
struct landlock_ruleset_attr {
    handled_access_fs: u64,
    handled_access_net: u64,
}

#[repr(C, packed)]
#[allow(non_camel_case_types)]
struct landlock_path_beneath_attr {
    allowed_access: u64,
    parent_fd: i32,
}

/// A Landlock ruleset built in the parent; the child only restricts itself
/// with it.
pub(crate) struct Prepared(OwnedFd);

impl Prepared {
    pub(crate) fn install(self, command: &mut std::process::Command) {
        // The closure owns the ruleset, so it stays open for as long as the
        // command can spawn and no other descriptor can take its number.
        let ruleset = self.0;
        // SAFETY: the closure runs in the forked child and only makes the
        // `prctl` and `landlock_restrict_self` system calls.
        unsafe {
            command.pre_exec(move || {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
}

pub(crate) fn prepare(profile: &SandboxProfile, cwd: &Path) -> Result<Prepared, ConfinementError> {
    // SAFETY: a version query passes no attributes.
    let abi = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<landlock_ruleset_attr>(),
            0,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if abi < 1 {
        return Err(ConfinementError::Unavailable(
            "Landlock is not supported or not enabled by this kernel".into(),
        ));
    }

    let mut handled_fs = LANDLOCK_ACCESS_FS_WRITE_FILE
        | LANDLOCK_ACCESS_FS_REMOVE_FILE
        | LANDLOCK_ACCESS_FS_REMOVE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_CHAR
        | LANDLOCK_ACCESS_FS_MAKE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_REG
        | LANDLOCK_ACCESS_FS_MAKE_SYM
        | LANDLOCK_ACCESS_FS_MAKE_FIFO
        | LANDLOCK_ACCESS_FS_MAKE_SOCK
        | LANDLOCK_ACCESS_FS_MAKE_BLOCK;
    if abi >= 2 {
        handled_fs |= LANDLOCK_ACCESS_FS_REFER;
    }
    if abi >= 3 {
        handled_fs |= LANDLOCK_ACCESS_FS_TRUNCATE;
    }
    let isolated = !profile.allow_network || profile.mode == SandboxMode::Isolated;
    if isolated && abi < 4 {
        return Err(ConfinementError::Unavailable(
            "network isolation needs Landlock ABI 4 (Linux 6.7)".into(),
        ));
    }
    let handled_net = if isolated {
        LANDLOCK_ACCESS_NET_BIND_TCP | LANDLOCK_ACCESS_NET_CONNECT_TCP
    } else {
        0
    };
    let attr = landlock_ruleset_attr {
        handled_access_fs: handled_fs,
        handled_access_net: handled_net,
    };
    // SAFETY: `attr` outlives the call. Older kernels accept the larger
    // structure because its network field is zero there.
    let ruleset = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &attr as *const landlock_ruleset_attr,
            std::mem::size_of::<landlock_ruleset_attr>(),
            0,
        )
    };
    if ruleset < 0 {
        return Err(ConfinementError::Unavailable(format!(
            "landlock_create_ruleset failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: the kernel returned a new descriptor owned here.
    let ruleset = unsafe { OwnedFd::from_raw_fd(ruleset as RawFd) };

    // A denied path removes any allowed path it contains or lies in:
    // Landlock grants by inclusion and cannot carve out a subtree.
    let is_denied = |path: &Path| {
        profile
            .deny_write_paths
            .iter()
            .any(|deny| path.starts_with(deny) || deny.starts_with(path))
    };
    let mut allowed: Vec<&Path> = vec![
        Path::new("/tmp"),
        Path::new("/var/tmp"),
        Path::new("/dev"),
        cwd,
    ];
    allowed.extend(profile.allow_write_paths.iter().map(PathBuf::as_path));
    for path in allowed.into_iter().filter(|path| !is_denied(path)) {
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            continue;
        };
        // SAFETY: `path` is a valid C string.
        let directory = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if directory < 0 {
            continue;
        }
        // SAFETY: `open` returned a new descriptor owned here.
        let directory = unsafe { OwnedFd::from_raw_fd(directory) };
        let rule = landlock_path_beneath_attr {
            allowed_access: handled_fs,
            parent_fd: directory.as_raw_fd(),
        };
        // SAFETY: both descriptors are live and `rule` outlives the call.
        let added = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                ruleset.as_raw_fd(),
                LANDLOCK_RULE_PATH_BENEATH,
                &rule as *const landlock_path_beneath_attr,
                0,
            )
        };
        if added < 0 {
            return Err(ConfinementError::Invalid(format!(
                "landlock_add_rule failed: {}",
                std::io::Error::last_os_error()
            )));
        }
    }
    Ok(Prepared(ruleset))
}
