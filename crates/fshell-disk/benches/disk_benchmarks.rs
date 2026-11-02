// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use fshell_disk::usage::{Options, Walker};
use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::time::Duration;
use tempfile::TempDir;

const FANOUT: usize = 8;
const DEPTH: usize = 3;
const FILES_PER_DIRECTORY: usize = 8;

fn build_tree(root: &Path) -> (u64, u64) {
    let mut directories = 0;
    let mut files = 0;
    let mut level: Vec<std::path::PathBuf> = vec![root.to_path_buf()];
    for _ in 0..DEPTH {
        let mut next = Vec::new();
        for parent in &level {
            for index in 0..FILES_PER_DIRECTORY {
                let path = parent.join(format!("file-{index}.dat"));
                fs::write(&path, b"x".repeat(512)).expect("write a fixture file");
                files += 1;
            }
            for index in 0..FANOUT {
                let path = parent.join(format!("dir-{index}"));
                fs::create_dir(&path).expect("create a fixture directory");
                directories += 1;
                next.push(path);
            }
        }
        level = next;
    }
    (directories, files)
}

fn walker_benchmarks(criterion: &mut Criterion) {
    let fixture = TempDir::new().expect("temporary tree");
    let (directories, files) = build_tree(fixture.path());
    let mut group = criterion.benchmark_group("disk_usage_walk");
    group.throughput(Throughput::Elements(files));
    group.sample_size(50);
    group.warm_up_time(Duration::from_millis(500));

    for (label, options) in [
        ("default", Options::default()),
        (
            "summarize",
            Options {
                max_depth: Some(0),
                ..Options::default()
            },
        ),
        (
            "all_records",
            Options {
                all: true,
                ..Options::default()
            },
        ),
        (
            "serial",
            Options {
                threads: Some(1),
                ..Options::default()
            },
        ),
    ] {
        group.bench_with_input(
            BenchmarkId::new(label, directories),
            &options,
            |bencher, options| {
                let walker = Walker::new(options.clone());
                bencher.iter(|| {
                    let usage = walker.usage(black_box(fixture.path()));
                    assert_eq!(usage.files, files);
                });
            },
        );
    }
    group.finish();
}

fn space_benchmarks(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("filesystem_space");
    group.sample_size(50);
    group.bench_function("mounted_filesystems", |bencher| {
        bencher.iter(|| black_box(fshell_disk::filesystems().expect("mounted filesystems")));
    });
    group.bench_function("containing_filesystem", |bencher| {
        bencher.iter(|| black_box(fshell_disk::space(Path::new(".")).expect("space")));
    });
    group.finish();
}

criterion_group!(benches, walker_benchmarks, space_benchmarks);
criterion_main!(benches);
