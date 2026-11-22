// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Walk semantics: what a record counts, which records are reported, and that
//! the totals do not depend on how the walk was scheduled.

use fshell_disk::usage::{Node, NodeKind, Options, Usage, Walker};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn tree() -> TempDir {
    let root = TempDir::new().expect("temporary tree");
    fs::create_dir(root.path().join("src")).expect("src");
    fs::create_dir(root.path().join("src/nested")).expect("nested");
    fs::write(root.path().join("a.txt"), b"a".repeat(1000)).expect("a");
    fs::write(root.path().join("b.txt"), b"b".repeat(2000)).expect("b");
    fs::write(root.path().join("src/c.txt"), b"c".repeat(3000)).expect("c");
    fs::write(root.path().join("src/nested/d.txt"), b"d".repeat(4000)).expect("d");
    root
}

fn apparent() -> Options {
    Options {
        apparent: true,
        ..Options::default()
    }
}

fn relative(root: &Path, usage: &Usage) -> Vec<(String, u64, u64, NodeKind)> {
    usage
        .nodes
        .iter()
        .map(|node| {
            (
                node.path
                    .strip_prefix(root)
                    .unwrap_or(&node.path)
                    .display()
                    .to_string(),
                node.own,
                node.total,
                node.kind,
            )
        })
        .collect()
}

#[expect(
    clippy::panic,
    reason = "a missing record makes every later assertion meaningless"
)]
fn at(usage: &Usage, path: impl AsRef<Path>) -> &Node {
    let path = path.as_ref();
    usage
        .nodes
        .iter()
        .find(|node| node.path == path)
        .unwrap_or_else(|| {
            panic!(
                "missing record for {}: {:?}",
                path.display(),
                relative(path, usage)
            )
        })
}

#[test]
fn apparent_sizes_add_up_to_the_root_total() {
    let root = tree();
    let usage = Walker::new(Options {
        all: true,
        ..apparent()
    })
    .usage(root.path());
    assert!(usage.warnings.is_empty(), "{:?}", usage.warnings);
    assert_eq!(usage.files, 4);
    assert_eq!(usage.dirs, 2);

    let root_node = at(&usage, root.path());
    assert_eq!(root_node.total, usage.total);
    assert_eq!(root_node.files, 4);
    assert_eq!(root_node.dirs, 2);
    // Apparent sizes are exact for regular files, independent of block size.
    assert_eq!(at(&usage, root.path().join("a.txt")).total, 1000);
    assert_eq!(at(&usage, root.path().join("b.txt")).total, 2000);
    assert_eq!(at(&usage, root.path().join("src/c.txt")).total, 3000);
    assert_eq!(at(&usage, root.path().join("src/nested/d.txt")).total, 4000);

    // Every directory record's own bytes account for the root total exactly once.
    let directory_own: u64 = usage
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Directory)
        .map(|node| node.own)
        .sum();
    assert_eq!(root_node.total, directory_own);
    assert_eq!(
        at(&usage, root.path().join("src")).total,
        at(&usage, root.path().join("src")).own + at(&usage, root.path().join("src/nested")).total
    );
    assert!(root_node.total >= 10_000, "every file contributes its size");
}

#[test]
fn allocated_bytes_are_never_below_apparent_bytes_for_regular_files() {
    let root = tree();
    let apparent = Walker::new(apparent()).usage(root.path());
    let allocated = Walker::new(Options::default()).usage(root.path());
    assert_eq!(apparent.files, allocated.files);
    assert!(
        allocated.total >= apparent.total,
        "allocated {} < apparent {}",
        allocated.total,
        apparent.total
    );
}

#[test]
fn a_multiply_linked_inode_is_counted_once() {
    let root = tree();
    fs::hard_link(root.path().join("a.txt"), root.path().join("a-link.txt")).expect("hard link");
    let usage = Walker::new(Options {
        all: true,
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(usage.files, 5, "both directory entries are counted");
    // Which link is counted depends on readdir order; the pair counts once.
    assert_eq!(
        at(&usage, root.path().join("a.txt")).total
            + at(&usage, root.path().join("a-link.txt")).total,
        1000
    );

    let both = Walker::new(Options {
        all: true,
        dedupe_hardlinks: false,
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(
        at(&both, root.path()).total,
        at(&usage, root.path()).total + 1000,
        "without deduplication the shared inode counts twice"
    );
}

#[test]
fn the_reporting_depth_limits_records_but_never_the_total() {
    let root = tree();
    let full = Walker::new(apparent()).usage(root.path());
    let summarized = Walker::new(Options {
        max_depth: Some(0),
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(summarized.nodes.len(), 1);
    assert_eq!(summarized.total, full.total);
    assert_eq!(summarized.files, full.files);

    let shallow = Walker::new(Options {
        max_depth: Some(1),
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(
        relative(root.path(), &shallow),
        vec![
            (
                "src".to_string(),
                at(&full, root.path().join("src")).own,
                at(&full, root.path().join("src")).total,
                NodeKind::Directory
            ),
            (
                String::new(),
                at(&full, root.path()).own,
                full.total,
                NodeKind::Directory
            ),
        ]
    );
}

#[test]
fn symbolic_links_are_counted_as_links_unless_following_is_requested() {
    let root = TempDir::new().expect("temporary tree");
    fs::create_dir(root.path().join("real")).expect("real");
    fs::write(root.path().join("real/file.txt"), b"x".repeat(500)).expect("file");
    symlink(root.path().join("real"), root.path().join("link")).expect("link");

    let links = Walker::new(apparent()).usage(root.path());
    assert_eq!(links.files, 2, "the link and the file");
    assert!(links.warnings.is_empty(), "{:?}", links.warnings);
    assert!(
        links
            .nodes
            .iter()
            .all(|node| node.path != root.path().join("link/file.txt"))
    );

    let followed = Walker::new(Options {
        all: true,
        follow_links: true,
        ..apparent()
    })
    .usage(root.path());
    assert!(
        followed
            .nodes
            .iter()
            .any(|node| node.path == root.path().join("link/file.txt")),
        "following the link reaches its target"
    );
    assert_eq!(
        at(&followed, root.path().join("link")).kind,
        NodeKind::Directory,
        "a followed link is measured as the directory it points at"
    );
}

#[test]
fn a_symbolic_link_cycle_terminates_with_a_warning() {
    let root = TempDir::new().expect("temporary tree");
    fs::create_dir(root.path().join("loop")).expect("loop");
    symlink(root.path().join("loop"), root.path().join("loop/self")).expect("cycle");

    let usage = Walker::new(Options {
        follow_links: true,
        ..Options::default()
    })
    .usage(root.path());
    assert!(
        usage
            .warnings
            .iter()
            .any(|warning| warning.message == "symbolic link cycle"),
        "{:?}",
        usage.warnings
    );
}

#[test]
fn exclusion_patterns_prune_names_below_the_root() {
    let root = tree();
    fs::create_dir(root.path().join("node_modules")).expect("node_modules");
    fs::write(root.path().join("node_modules/big.js"), b"x".repeat(9000)).expect("big");
    fs::write(root.path().join("debug.log"), b"y".repeat(700)).expect("log");

    let unfiltered = Walker::new(Options {
        all: true,
        ..apparent()
    })
    .usage(root.path());
    let options = apparent()
        .exclude(["node_modules", "*.log"])
        .expect("valid patterns");
    let usage = Walker::new(options).usage(root.path());
    assert_eq!(usage.files, 4);
    assert!(
        usage
            .nodes
            .iter()
            .all(|node| !node.path.to_string_lossy().contains("node_modules")),
        "{:?}",
        relative(root.path(), &usage)
    );
    assert!(
        usage
            .nodes
            .iter()
            .all(|node| !node.path.to_string_lossy().ends_with("debug.log"))
    );
    let pruned = at(&unfiltered, root.path().join("node_modules")).total
        + at(&unfiltered, root.path().join("debug.log")).total;
    assert_eq!(
        unfiltered.total - usage.total,
        pruned,
        "excluded entries leave the total"
    );
    let filtered_own: u64 = usage.nodes.iter().map(|node| node.own).sum();
    assert_eq!(usage.total, filtered_own);
}

#[test]
fn a_missing_root_is_a_warning_not_a_failure() {
    let root = TempDir::new().expect("temporary tree");
    let missing: PathBuf = root.path().join("absent");
    let usage = Walker::new(Options::default()).usage(&missing);
    assert!(usage.nodes.is_empty());
    assert_eq!(usage.warnings.len(), 1);
    assert_eq!(usage.warnings[0].path, missing);
}

#[test]
fn serial_and_parallel_walks_report_identical_records() {
    let root = tree();
    let serial = Walker::new(Options {
        all: true,
        threads: Some(1),
        ..apparent()
    })
    .usage(root.path());
    let parallel = Walker::new(Options {
        all: true,
        threads: Some(4),
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(
        relative(root.path(), &serial),
        relative(root.path(), &parallel)
    );
    assert_eq!(serial.total, parallel.total);
}

#[test]
fn file_records_are_reported_only_when_requested() {
    let root = tree();
    let directories_only = Walker::new(apparent()).usage(root.path());
    assert!(
        directories_only
            .nodes
            .iter()
            .all(|node| node.kind == NodeKind::Directory)
    );

    let everything = Walker::new(Options {
        all: true,
        ..apparent()
    })
    .usage(root.path());
    assert_eq!(
        everything
            .nodes
            .iter()
            .filter(|node| node.kind == NodeKind::File)
            .count(),
        4
    );
}

#[test]
fn a_file_root_reports_the_file_itself() {
    let root = tree();
    let file: PathBuf = root.path().join("b.txt");
    let usage = Walker::new(apparent()).usage(&file);
    assert_eq!(usage.total, 2000);
    assert_eq!(usage.files, 1);
    assert_eq!(usage.nodes.len(), 1);
    assert_eq!(usage.nodes[0].kind, NodeKind::File);
}

#[test]
fn every_directory_is_reported_after_the_entries_below_it() {
    let root = tree();
    let usage = Walker::new(Options {
        all: true,
        threads: Some(1),
        ..apparent()
    })
    .usage(root.path());
    let order: Vec<_> = relative(root.path(), &usage)
        .into_iter()
        .map(|(path, ..)| path)
        .collect();
    let position = |name: &str| order.iter().position(|path| path == name);
    assert_eq!(order.last().map(String::as_str), Some(""));
    assert!(position("src/nested/d.txt") < position("src/nested"));
    assert!(position("src/nested") < position("src"));
    assert!(position("src/c.txt") < position("src"));
}
