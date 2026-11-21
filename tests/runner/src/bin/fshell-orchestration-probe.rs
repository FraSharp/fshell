//! Deterministic Cargo/rustc stand-in for orchestration fault probes.
//! Never invokes Cargo, rustc, nextest or the shell under test.

use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("orchestration probe: {error}");
            ExitCode::from(17)
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(
        std::env::var_os("FSHELL_ORCHESTRATION_PROBE_ROOT")
            .ok_or_else(|| io::Error::other("missing probe root"))?,
    );
    let mode = fs::read_to_string(root.join("mode"))?;
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| io::Error::other("non-Unicode probe argument"))
        })
        .collect::<Result<_, _>>()?;
    // Every artifact variable the runner may hand to tests, so a probe can
    // prove both what was passed and that stale caller values were removed.
    let mut artifacts = serde_json::Map::new();
    for variable in fshell_test_runner::artifact_variables() {
        match std::env::var(variable) {
            Ok(value) => {
                artifacts.insert(variable.to_string(), Value::from(value));
            }
            Err(std::env::VarError::NotPresent) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let build_target = match std::env::var(fshell_test_runner::AMBIENT_TARGET_VARIABLE) {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => return Err(error.into()),
    };
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("calls"))?;
    serde_json::to_writer(
        &mut log,
        &json!({
            "args": args,
            "artifacts": artifacts,
            "build_target": build_target,
            "cwd": std::env::current_dir()?,
        }),
    )?;
    log.write_all(b"\n")?;
    let operation = args.iter().map(String::as_str).collect::<Vec<_>>();
    match operation.as_slice() {
        ["-vV"] => {
            if mode == "rustc-fail" {
                return Err(io::Error::other("injected compiler failure").into());
            }
            println!("release: 1.88.0\nhost: aarch64-unknown-linux-gnu");
        }
        ["nextest", "--version"] => {
            if mode == "version-fail" {
                return Err(io::Error::other("injected nextest prerequisite failure").into());
            }
            println!("cargo-nextest 0.9.114");
        }
        ["metadata", ..] => {
            if mode == "metadata-fail" {
                return Err(io::Error::other("injected metadata failure").into());
            }
            // The classification is the runner's, so the stand-in reads it
            // instead of keeping a second copy that can drift out of date.
            let mut targets: Vec<Value> = fshell_test_runner::SPECIFICATION_TARGETS
                .iter()
                .map(|(name, _)| json!({"name": name, "kind": ["test"]}))
                .collect();
            if mode == "metadata-unknown" {
                targets.push(json!({"name":"unclassified","kind":["test"]}));
            }
            if mode == "metadata-missing" {
                targets.pop();
            }
            let features = json!({"full":["sandbox"],"sandbox":["fshell-builtins/sandbox"]});
            let root = json!({"name":"fshell","targets":[],"features":features});
            let package =
                json!({"name":"fshell-specifications","targets":targets,"features":features});
            let packages = if mode == "metadata-ambiguous" {
                vec![root, package.clone(), package]
            } else {
                vec![root, package]
            };
            println!("{}", json!({"packages":packages}));
        }
        ["build", ..] => {
            if mode == "build-fail" {
                return Err(io::Error::other("injected build failure").into());
            }
            let names: Vec<&str> = if operation.contains(&"fshell-test-support") {
                fshell_test_runner::INSTRUMENTS
                    .iter()
                    .map(|(name, _)| *name)
                    .collect()
            } else {
                vec!["fsh"]
            };
            for name in names {
                let path = if mode == "artifact-missing" && name == "fsh"
                    || mode == "instrument-missing" && name != "fsh"
                {
                    root.join(format!("absent-{name}"))
                } else {
                    root.join(format!("fake-{name}"))
                };
                println!(
                    "{}",
                    json!({"reason":"compiler-artifact","target":{"name":name,"kind":["bin"]},"executable":path})
                );
            }
        }
        ["nextest", "list", ..] => {
            let mut suites = serde_json::Map::new();
            for (package, families) in fshell_test_runner::guarded_library_families() {
                let mut testcases = serde_json::Map::new();
                for (index, family) in families.iter().enumerate() {
                    if mode == "listing-gap" && *package == "fshell-posix" && index == 0 {
                        continue;
                    }
                    testcases.insert(format!("{family}probe"), json!({"ignored": false}));
                }
                suites.insert(
                    (*package).to_string(),
                    json!({"package-name": package, "testcases": testcases}),
                );
            }
            println!("{}", json!({"rust-suites": suites, "test-count": 0}));
        }
        ["nextest", "run", ..] => {
            if mode == "nextest-fail" {
                return Err(io::Error::other("injected test failure").into());
            }
        }
        _ => return Err(io::Error::other(format!("unexpected tool invocation: {args:?}")).into()),
    }
    Ok(())
}
