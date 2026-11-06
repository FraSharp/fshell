//! The source writer against real programs: every native script in the
//! repository, and every `fsh` example in the language reference, reads back
//! from its written source as the tree it was parsed into.

use crate::common;
use common::*;
use std::path::{Path, PathBuf};

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn scripts_in(dir: &Path) -> Vec<(String, String)> {
    let mut scripts: Vec<(String, String)> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fsh"))
        .map(|path| {
            let source = std::fs::read_to_string(&path).expect("read script");
            (path.display().to_string(), source)
        })
        .collect();
    scripts.sort();
    scripts
}

/// The bodies of the fenced `fsh` blocks of a Markdown document.
fn fsh_examples(document: &Path) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(document).expect("read document");
    let mut examples = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for (number, line) in text.lines().enumerate() {
        match current.as_mut() {
            Some(_) if line.trim_start().starts_with("```") => {
                let (start, body) = current.take().expect("open block");
                examples.push((format!("{}:{}", document.display(), start + 1), body));
            }
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
            None if line.trim_start() == "```fsh" => current = Some((number, String::new())),
            None => {}
        }
    }
    examples
}

/// Parse `source`, write the tree back, and parse that: the two trees agree.
fn assert_reads_back(name: &str, source: &str) {
    let original = Parser::new(source)
        .parse_statements()
        .unwrap_or_else(|error| panic!("{name} does not parse: {error}"));
    let written = fshell_core::source::stmts(&original);
    let reparsed = Parser::new(&written)
        .parse_statements()
        .unwrap_or_else(|error| {
            panic!("{name}: written source does not parse: {error}\n{written}")
        });
    assert_eq!(
        statements_tree(&original),
        statements_tree(&reparsed),
        "{name}: written source reads back differently\n{written}"
    );
}

#[test]
fn repository_scripts_read_back_from_their_written_source() {
    let root = repository();
    let mut scripts = scripts_in(&root.join("tests"));
    scripts.extend(scripts_in(&root.join("tests/scripts")));
    scripts.extend(scripts_in(&root.join("scripts/fsh-language-baseline")));
    let native: Vec<_> = scripts
        .iter()
        .filter(|(_, source)| Parser::new(source).parse_statements().is_ok())
        .collect();
    assert!(
        native.len() >= 26,
        "{} of {} scripts parse",
        native.len(),
        scripts.len()
    );
    for (name, source) in native {
        assert_reads_back(name, source);
    }
}

#[test]
fn language_reference_examples_read_back_from_their_written_source() {
    let examples = fsh_examples(&repository().join("docs/LANGUAGE.md"));
    let native: Vec<_> = examples
        .iter()
        .filter(|(_, source)| Parser::new(source).parse_statements().is_ok())
        .collect();
    assert!(
        native.len() >= 50,
        "{} of {} examples parse",
        native.len(),
        examples.len()
    );
    for (name, source) in native {
        assert_reads_back(name, source);
    }
}
