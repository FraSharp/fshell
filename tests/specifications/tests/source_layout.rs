// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Source-layout contract: no Rust source file outgrows its line budget, and
//! no crate below the interface layer reaches for UI code.
//!
//! A file over the limit may only stay there while it is listed with the line
//! count it had when listed. The table is a shrinking budget: ceilings move
//! only downward, an entry may not grow, and it goes once its file fits.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The directories whose Rust sources the budget covers.
const SCANNED: &[&str] = &["crates", "src", "tests", "fuzz"];

/// The limit a file may not exceed without a table entry.
const LINE_LIMIT: usize = 1000;

/// Files already over [`LINE_LIMIT`], with the line count each had when the
/// budget was introduced. A ceiling moves only downward: split the file
/// instead of raising it.
const FILE_SIZE_BUDGETS: &[(&str, usize)] = &[
    ("crates/fshell-bridge/src/lib.rs", 1872),
    ("crates/fshell-builtins/src/cmd/config.rs", 1327),
    ("crates/fshell-builtins/src/cmd/fs.rs", 3016),
    ("crates/fshell-builtins/src/cmd/misc.rs", 1676),
    ("crates/fshell-builtins/src/grep.rs", 1010),
    ("crates/fshell-builtins/src/lib.rs", 1705),
    ("crates/fshell-builtins/src/select.rs", 1135),
    ("crates/fshell-capabilities/src/lib.rs", 1221),
    ("crates/fshell-core/src/diagnostic/model.rs", 1251),
    ("crates/fshell-core/src/glob_utils.rs", 1176),
    ("crates/fshell-core/src/parser/expr.rs", 3081),
    ("crates/fshell-core/src/parser/mod.rs", 4579),
    ("crates/fshell-core/src/parser/stmt.rs", 2457),
    ("crates/fshell-core/src/source.rs", 2074),
    ("crates/fshell-core/src/theme.rs", 2331),
    ("crates/fshell-engine/src/command/tests.rs", 1028),
    ("crates/fshell-engine/src/eval.rs", 4882),
    ("crates/fshell-engine/src/lib.rs", 4519),
    ("crates/fshell-engine/src/pipeline.rs", 4422),
    ("crates/fshell-engine/src/presentation.rs", 3496),
    ("crates/fshell-engine/src/tests.rs", 2451),
    ("crates/fshell-posix/src/eval.rs", 3937),
    ("crates/fshell-posix/src/expand.rs", 1793),
    ("crates/fshell-repl/src/autocomplete/custom.rs", 1101),
    ("crates/fshell-repl/src/config_tui/app.rs", 1152),
    ("crates/fshell-repl/src/ftui/buffer.rs", 1065),
    ("crates/fshell-repl/src/ftui/completions.rs", 2494),
    ("crates/fshell-repl/src/ftui/history_explorer.rs", 1320),
    ("crates/fshell-repl/src/ftui/mod.rs", 3268),
    ("crates/fshell-repl/src/ftui/render.rs", 1045),
    ("crates/fshell-repl/src/lib.rs", 2558),
    ("crates/fshell-repl/src/picker.rs", 1037),
    ("crates/fshell-repl/src/prompt_customizer.rs", 2381),
    ("crates/fshell-repl/src/prompt.rs", 1519),
    ("crates/fshell-repl/tests/completions_tests.rs", 1512),
    ("crates/fshell-terminal/src/backend.rs", 1890),
    ("crates/fshell-tty/src/parse.rs", 1369),
    ("src/lib.rs", 1036),
    ("tests/specifications/tests/cli_execution.rs", 1457),
    ("tests/specifications/tests/interactive_session.rs", 1065),
    ("tests/specifications/tests/person_output.rs", 1130),
    ("tests/specifications/tests/pipeline_execution.rs", 1077),
];

/// Crates that must not reach UI code, with the further crates each must not
/// reach. fshell-core and fshell-capabilities also stay clear of fshell-tty;
/// the engine, bridge and renderer reach it only as terminal primitives.
const UI_FREE_CRATES: &[(&str, &[&str])] = &[
    ("fshell-bridge", &[]),
    ("fshell-capabilities", &["fshell-tty"]),
    ("fshell-core", &["fshell-tty"]),
    ("fshell-engine", &[]),
    ("fshell-posix", &[]),
    ("fshell-render", &[]),
    ("fshell-sandbox", &[]),
    ("fshell-tty", &[]),
];

/// Crates that paint or drive an interactive screen. Reaching one of these,
/// directly or through the workspace graph, makes a crate an interface crate.
/// It lists every UI crate a package could declare, not only those declared
/// today.
const UI_CRATES: &[&str] = &[
    "crossterm",
    "fshell-repl",
    "fshell-terminal",
    "ratatui",
    "ratatui-core",
    "ratatui-crossterm",
    "ratatui-termina",
    "ratatui-termwiz",
    "ratatui-widgets",
];

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn line_count(path: &Path) -> io::Result<usize> {
    Ok(std::fs::read_to_string(path)?.lines().count())
}

fn rust_files(directory: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|name| name.to_str());
            if name == Some("target") || name == Some(".claude") {
                continue;
            }
            rust_files(&path, files)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

#[test]
fn no_source_file_exceeds_its_size_budget() -> io::Result<()> {
    let root = repository();
    let mut files = Vec::new();
    for directory in SCANNED {
        rust_files(&root.join(directory), &mut files)?;
    }
    files.sort_unstable();

    let mut failures = Vec::new();
    let budgeted: Vec<&str> = FILE_SIZE_BUDGETS.iter().map(|(path, _)| *path).collect();
    for &(path, ceiling) in FILE_SIZE_BUDGETS {
        match line_count(&root.join(path)) {
            Ok(count) if count <= LINE_LIMIT => failures.push(format!(
                "{path} is down to {count} lines, within the {LINE_LIMIT}-line limit; remove it from the table"
            )),
            Ok(count) if count > ceiling => failures.push(format!(
                "{path} is {count} lines, above its ceiling of {ceiling}"
            )),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                failures.push(format!("{path} is in the table but does not exist; remove it"));
            }
            Err(error) => return Err(error),
        }
    }
    for file in &files {
        let relative = file
            .strip_prefix(&root)
            .expect("scanned paths are under the workspace root")
            .to_string_lossy();
        if budgeted.contains(&relative.as_ref()) {
            continue;
        }
        let count = line_count(file)?;
        if count > LINE_LIMIT {
            failures.push(format!(
                "{relative} is {count} lines, over the {LINE_LIMIT}-line limit; split it, or add it to the table with {count}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "source files outside their budget:\n{}",
        failures.join("\n")
    );
    Ok(())
}

/// The workspace dependency graph over normal and build dependencies, from
/// `cargo metadata`: each package names the packages it declares.
///
/// Dev-dependencies are left out; cargo lets them cycle, and a test-only edge
/// does not make a crate part of the interface layer.
fn dependency_graph() -> io::Result<HashMap<String, Vec<String>>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(repository())
        .output()?;
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    let mut graph = HashMap::new();
    for package in metadata["packages"]
        .as_array()
        .expect("cargo metadata lists packages")
    {
        let name = package["name"]
            .as_str()
            .expect("a package names itself")
            .to_owned();
        let mut dependencies: Vec<String> = package["dependencies"]
            .as_array()
            .expect("a package lists its dependencies")
            .iter()
            .filter(|dependency| dependency["kind"].as_str() != Some("dev"))
            .map(|dependency| {
                dependency["name"]
                    .as_str()
                    .expect("a dependency names a package")
                    .to_owned()
            })
            .collect();
        dependencies.sort_unstable();
        dependencies.dedup();
        graph.insert(name, dependencies);
    }
    Ok(graph)
}

/// The chain by which `from` reaches `to` over the graph, if it does.
fn path_to(graph: &HashMap<String, Vec<String>>, from: &str, to: &str) -> Option<Vec<String>> {
    let mut pending = vec![vec![from.to_owned()]];
    let mut seen = HashSet::new();
    while let Some(path) = pending.pop() {
        let last = path.last().expect("a path names at least its start");
        if last.as_str() == to && path.len() > 1 {
            return Some(path);
        }
        if !seen.insert(last.clone()) {
            continue;
        }
        let Some(dependencies) = graph.get(last.as_str()) else {
            continue;
        };
        for dependency in dependencies {
            let mut longer = path.clone();
            longer.push(dependency.clone());
            pending.push(longer);
        }
    }
    None
}

/// The first dependency cycle over the graph, as the chain that closes it.
fn find_cycle(graph: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    fn walk(
        graph: &HashMap<String, Vec<String>>,
        name: &str,
        path: &mut Vec<String>,
        finished: &mut HashSet<String>,
    ) -> Option<Vec<String>> {
        if let Some(start) = path.iter().position(|on_path| on_path == name) {
            let mut cycle = path[start..].to_vec();
            cycle.push(name.to_owned());
            return Some(cycle);
        }
        if finished.contains(name) {
            return None;
        }
        path.push(name.to_owned());
        for dependency in graph.get(name).into_iter().flatten() {
            if let Some(cycle) = walk(graph, dependency, path, finished) {
                return Some(cycle);
            }
        }
        path.pop();
        finished.insert(name.to_owned());
        None
    }

    let mut names: Vec<&String> = graph.keys().collect();
    names.sort_unstable();
    let mut finished = HashSet::new();
    for name in names {
        let mut path = Vec::new();
        if let Some(cycle) = walk(graph, name, &mut path, &mut finished) {
            return Some(cycle);
        }
    }
    None
}

#[test]
fn no_ui_free_crate_reaches_a_ui_crate() -> io::Result<()> {
    let graph = dependency_graph()?;
    let mut failures = Vec::new();
    for &(crate_name, further) in UI_FREE_CRATES {
        if !graph.contains_key(crate_name) {
            failures.push(format!(
                "{crate_name} is listed as UI-free but is not a workspace package; remove it"
            ));
            continue;
        }
        for &forbidden in UI_CRATES.iter().chain(further) {
            if let Some(path) = path_to(&graph, crate_name, forbidden) {
                failures.push(format!(
                    "{crate_name} must not reach {forbidden}, but does: {}",
                    path.join(" -> ")
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "crate-layer violations:\n{}",
        failures.join("\n")
    );
    Ok(())
}

#[test]
fn the_workspace_dependency_graph_has_no_cycle() -> io::Result<()> {
    let graph = dependency_graph()?;
    let cycle = find_cycle(&graph);
    assert!(
        cycle.is_none(),
        "workspace crates depend on each other in a cycle over normal and build dependencies: {}",
        cycle.map(|chain| chain.join(" -> ")).unwrap_or_default()
    );
    Ok(())
}
