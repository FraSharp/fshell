// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The committed error index is generated: it describes every live and retired
//! code once, and the generator cannot drift from the table the shell reports.

use fshell_specifications::artifact;
use std::io;
use std::process::Command;

const COMMITTED: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/ERRORS.md"));

#[test]
fn the_committed_index_is_what_the_generator_writes() -> io::Result<()> {
    let output = Command::new(artifact("FSHELL_TEST_ERROR_INDEX")?).output()?;
    assert!(
        output.status.success(),
        "error-index failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), COMMITTED);
    Ok(())
}

#[test]
fn every_section_heads_one_code_exactly_once() -> io::Result<()> {
    let mut codes = std::collections::HashSet::new();
    for line in COMMITTED.lines() {
        let Some(code) = line.strip_prefix("## ") else {
            continue;
        };
        if code == "Retired codes" {
            continue;
        }
        assert!(code.starts_with("FSH-"), "not a code heading: {line}");
        assert!(
            codes.insert(code.to_string()),
            "duplicate section for {code}"
        );
    }
    assert!(!codes.is_empty());
    Ok(())
}

#[test]
fn every_section_states_its_name_category_and_default_class() -> io::Result<()> {
    let live = COMMITTED
        .split("## Retired codes")
        .next()
        .expect("live section");
    for section in live.split("## FSH-").skip(1) {
        let heading = format!("## FSH-{}", section.lines().next().unwrap_or_default());
        for field in [
            "- name: `",
            "- category: `",
            "- default severity: `",
            "- default class: ",
        ] {
            assert!(section.contains(field), "{heading} has no {field} line");
        }
    }
    Ok(())
}
