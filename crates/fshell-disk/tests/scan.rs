// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A directory scan must report exactly what the platform reports for each
//! entry, whichever syscall interface produced it.

use fshell_disk::sys::{scan_dir, stat_at, stat_path};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, symlink};
use tempfile::TempDir;

fn fixture() -> TempDir {
    let root = TempDir::new().expect("temporary directory");
    fs::create_dir(root.path().join("directory")).expect("directory");
    fs::write(root.path().join("empty"), b"").expect("empty file");
    fs::write(root.path().join("small"), b"x".repeat(10)).expect("small file");
    fs::write(root.path().join("large"), b"x".repeat(200_000)).expect("large file");
    fs::hard_link(root.path().join("small"), root.path().join("small-link")).expect("hard link");
    symlink("small", root.path().join("dangling")).expect("symlink");
    #[cfg(target_os = "macos")]
    {
        fs::create_dir(root.path().join(".hidden")).expect("hidden directory");
        let status = std::process::Command::new("mkfifo")
            .arg(root.path().join("pipe"))
            .status()
            .expect("mkfifo runs");
        assert!(status.success(), "mkfifo creates a fifo");
    }
    root
}

#[test]
fn a_scan_reports_the_metadata_the_platform_reports() {
    let root = fixture();
    let scan = scan_dir(root.path(), false).expect("directory scan");
    assert!(scan.errors.is_empty(), "{:?}", scan.errors);
    assert_eq!(scan.vanished, 0);

    let mut names: Vec<String> = scan
        .entries
        .iter()
        .map(|entry| entry.name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut expected: Vec<String> = fs::read_dir(root.path())
        .expect("directory listing")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    expected.sort();
    assert_eq!(names, expected);

    for entry in &scan.entries {
        let path = root.path().join(&entry.name);
        let meta = fs::symlink_metadata(&path).expect("entry metadata");
        let name = entry.name.to_string_lossy();
        assert_eq!(entry.stat.size, meta.size(), "size of {name}");
        assert_eq!(entry.stat.blocks, meta.blocks() * 512, "blocks of {name}");
        assert_eq!(entry.stat.links, meta.nlink(), "links of {name}");
        assert_eq!(entry.stat.inode, meta.ino(), "inode of {name}");
        assert_eq!(entry.stat.mode, meta.mode(), "mode of {name}");
        assert_eq!(entry.stat.is_dir(), meta.is_dir(), "type of {name}");
        assert_eq!(
            entry.stat.is_symlink(),
            meta.file_type().is_symlink(),
            "symlink of {name}"
        );
    }

    let dangling = scan
        .entries
        .iter()
        .find(|entry| entry.name == "dangling")
        .expect("the symlink is reported");
    assert_eq!(
        dangling.stat.size,
        "small".len() as u64,
        "a symlink reports its own length, not its target"
    );

    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::FileTypeExt;
        let pipe = scan
            .entries
            .iter()
            .find(|entry| entry.name == "pipe")
            .expect("the fifo is reported");
        assert!(
            fs::symlink_metadata(root.path().join("pipe"))
                .expect("fifo metadata")
                .file_type()
                .is_fifo()
        );
        assert!(!pipe.stat.is_dir(), "a fifo is not a directory");
    }
}

#[test]
fn a_scan_of_a_path_that_is_not_a_directory_fails() {
    let root = fixture();
    let path = root.path().join("small");
    let error = scan_dir(&path, false)
        .err()
        .expect("a file is not a directory");
    assert!(
        matches!(
            error.kind(),
            std::io::ErrorKind::NotADirectory | std::io::ErrorKind::Other
        ),
        "{error}"
    );
}

#[test]
fn a_scan_does_not_follow_a_symlinked_directory() {
    let root = TempDir::new().expect("temporary directory");
    fs::create_dir(root.path().join("real")).expect("real");
    fs::write(root.path().join("real/inside"), b"x").expect("file");
    symlink(root.path().join("real"), root.path().join("link")).expect("link");

    let scan = scan_dir(root.path(), false).expect("directory scan");
    let link = scan
        .entries
        .iter()
        .find(|entry| entry.name == "link")
        .expect("the link is reported");
    assert!(link.stat.is_symlink(), "a link stays a link");
    assert!(!link.stat.is_dir());

    let followed = scan_dir(&root.path().join("link"), true).expect("following the link");
    assert!(followed.entries.iter().any(|entry| entry.name == "inside"));
}

#[test]
fn entries_can_be_stat_ed_through_the_directory_descriptor() {
    let root = fixture();
    let by_path = stat_path(&root.path().join("large"), false).expect("stat by path");
    let c_path = std::ffi::CString::new(root.path().as_os_str().as_bytes()).expect("path");
    // SAFETY: c_path is null-terminated; the descriptor is closed below.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    assert!(fd >= 0, "the fixture directory opens");
    let by_name = stat_at(fd, std::ffi::OsStr::new("large"), false).expect("stat by name");
    // SAFETY: the descriptor was opened above and is owned here.
    unsafe { libc::close(fd) };
    assert_eq!(by_path, by_name);
}

#[test]
fn a_names_own_bytes_are_reported_for_every_kind_of_file() {
    let root = fixture();
    let scan = scan_dir(root.path(), false).expect("directory scan");
    let by_name = |name: &str| {
        scan.entries
            .iter()
            .find(|entry| entry.name == name)
            .expect("the entry is reported")
            .stat
    };
    assert_eq!(by_name("empty").size, 0);
    assert_eq!(by_name("small").size, 10);
    assert_eq!(by_name("large").size, 200_000);
    assert_eq!(
        by_name("small").inode,
        by_name("small-link").inode,
        "a hard link shares its inode"
    );
    assert_eq!(by_name("small-link").links, 2);
}
