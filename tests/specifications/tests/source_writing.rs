//! The source writer against real programs: every native script of the
//! language baseline, and every `fsh` example in the language reference,
//! reads back from its written source as the tree it was parsed into.

use fshell_core::{Parser, QuoteKind, Stmt};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A statement list as data, without the `Spanned` wrappers that record
/// where text was, which a rewrite of the same program changes.
fn tree(stmts: &[Stmt]) -> Value {
    fn unspanned(value: Value) -> Value {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(spanned)) = map.get("Spanned")
                    && map.len() == 1
                    && let Some(inner) = spanned.get("expr").or_else(|| spanned.get("stmt"))
                {
                    return unspanned(inner.clone());
                }
                Value::Object(map.into_iter().map(|(k, v)| (k, unspanned(v))).collect())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(unspanned).collect()),
            other => other,
        }
    }
    unspanned(serde_json::to_value(stmts).expect("the syntax tree serializes"))
}

/// Parse `source`, write the tree back, and parse that: the two trees agree.
fn assert_reads_back(name: &str, source: &str) {
    let original = Parser::new(source)
        .parse_statements()
        .unwrap_or_else(|error| unreachable!("{name} does not parse: {error}"));
    let written = fshell_core::source::stmts(&original);
    let reparsed = Parser::new(&written)
        .parse_statements()
        .unwrap_or_else(|error| {
            unreachable!("{name}: written source does not parse: {error}\n{written}")
        });
    assert_eq!(
        tree(&original),
        tree(&reparsed),
        "{name}: written source reads back differently\n{written}"
    );
}

/// The sources that parse as native fsh, by name.
fn native(sources: Vec<(String, String)>) -> Vec<(String, String)> {
    sources
        .into_iter()
        .filter(|(_, source)| Parser::new(source).parse_statements().is_ok())
        .collect()
}

/// The text of the one argument `source` runs its command with, and the
/// quoting it was written in (`None` for an empty word, which has no
/// fragment).
fn argument_of(name: &str, source: &str) -> (String, Option<QuoteKind>) {
    let stmts = Parser::new(source)
        .parse_statements()
        .unwrap_or_else(|error| unreachable!("{name} does not parse: {error}"));
    let [stmt] = stmts.as_slice() else {
        unreachable!("{name} is one statement")
    };
    let Stmt::Expr(expr) = stmt.unpack() else {
        unreachable!("{name} is an expression statement")
    };
    let fshell_core::Expr::Pipeline(pipeline) = expr.unpack() else {
        unreachable!("{name} is a command")
    };
    let [fshell_core::PipelineStage::CommandCall { args, .. }] = pipeline.stages.as_slice() else {
        unreachable!("{name} is one command with arguments")
    };
    let [arg] = args.as_slice() else {
        unreachable!("{name} has one word")
    };
    let fshell_core::Expr::String(parts) = arg.unpack() else {
        unreachable!("{name} has one word")
    };
    match parts.as_slice() {
        [] => (String::new(), None),
        [fshell_core::StringPart::Lit { text, quote }] => (text.clone(), Some(*quote)),
        _ => unreachable!("{name} has one literal word"),
    }
}

#[test]
fn a_written_word_reads_back_as_its_text() {
    let cases = [
        ("a bare word", "ls"),
        ("a flag", "-la"),
        ("a number", "42"),
        ("a value word", "null"),
        ("an empty word", ""),
        ("a word with a space", "two words"),
        ("a command substitution", "a$(echo sub)"),
        ("backticks", "a`echo sub`"),
        ("a glob character", "a*"),
        ("a statement separator", "a;echo b"),
        ("a quote", "\""),
        ("a backslash", "\\"),
        ("a word containing a quote", "a\"b'c"),
        ("an opening brace", "a{b"),
        ("a closing brace", "a}b"),
        ("a newline", "a\nb"),
        ("a path-like word", "a.b/c-d:e,f+g@h%i^j_k"),
    ];
    for (name, text) in cases {
        let written = fshell_core::source::word(text);
        let (read_back, quote) = argument_of(name, &format!("echo {written}"));
        assert_eq!(
            read_back, text,
            "{name}: {written} reads back as {read_back:?}"
        );
        let literal = quote.is_none_or(QuoteKind::is_literal);
        assert_eq!(
            literal,
            written != text,
            "{name}: {written} is not the literal text it was written from"
        );
    }
    // An ordinary word stays as it was written, so an expanded alias remains
    // readable.
    assert_eq!(fshell_core::source::word("ls"), "ls");
    assert_eq!(fshell_core::source::word("-la"), "-la");
}

#[test]
fn baseline_scripts_read_back_from_their_written_source() {
    let dir = repository().join("scripts/fsh-language-baseline");
    let mut scripts: Vec<(String, String)> = std::fs::read_dir(&dir)
        .expect("the baseline directory")
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "fsh"))
        .map(|path| {
            let source = std::fs::read_to_string(&path).expect("a readable script");
            (path.display().to_string(), source)
        })
        .collect();
    scripts.sort();
    let scripts = native(scripts);
    assert!(
        scripts.len() >= 20,
        "{} baseline scripts parse",
        scripts.len()
    );
    for (name, source) in scripts {
        assert_reads_back(&name, &source);
    }
}

#[test]
fn language_reference_examples_read_back_from_their_written_source() {
    let document = repository().join("docs/LANGUAGE.md");
    let text = std::fs::read_to_string(&document).expect("the language reference");
    let mut examples = Vec::new();
    let mut current: Option<(usize, String)> = None;
    for (number, line) in text.lines().enumerate() {
        match current.as_mut() {
            Some(_) if line.trim_start().starts_with("```") => {
                if let Some((start, body)) = current.take() {
                    examples.push((format!("LANGUAGE.md:{}", start + 1), body));
                }
            }
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
            None if line.trim_start() == "```fsh" => current = Some((number, String::new())),
            None => {}
        }
    }
    let examples = native(examples);
    assert!(examples.len() >= 50, "{} examples parse", examples.len());
    for (name, source) in examples {
        assert_reads_back(&name, &source);
    }
}
