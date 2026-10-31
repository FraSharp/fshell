// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use criterion::{Criterion, criterion_group, criterion_main};
use fshell_sandbox::{Confinement, SandboxMode, SandboxProfile};
use std::path::Path;
use std::process::Command;

fn true_command() -> &'static str {
    if Path::new("/bin/true").exists() {
        "/bin/true"
    } else {
        "/usr/bin/true"
    }
}

fn spawn(mode: SandboxMode, c: &mut Criterion, name: &str) {
    let cwd = std::env::temp_dir();
    let profile = SandboxProfile::new(mode);
    c.bench_function(name, |b| {
        b.iter(|| {
            let mut command = Command::new(true_command());
            let confinement =
                Confinement::prepare(&profile, &cwd).expect("benchmark sandbox must prepare");
            if let Some(confinement) = &confinement {
                confinement.install(&mut command);
            }
            let status = command.status().expect("benchmark child must run");
            assert!(status.success());
        });
    });
}

fn sandbox_spawn(c: &mut Criterion) {
    spawn(SandboxMode::Off, c, "sandbox/spawn_off");
    spawn(
        SandboxMode::ReadOnlySystem,
        c,
        "sandbox/spawn_read_only_system",
    );
}

criterion_group!(benches, sandbox_spawn);
criterion_main!(benches);
