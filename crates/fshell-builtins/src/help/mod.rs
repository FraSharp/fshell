// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, DEFAULT_HELP_WIDTH, Example, Flag, FlagValue,
    Positional, Signature, Value, ValueKind, wrap_lines,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::io::Write;
use std::sync::Arc;

// ANSI helpers

fn cyan(s: &str, color: bool) -> String {
    if color {
        format!("\x1b[1;36m{}\x1b[0m", s)
    } else {
        s.to_string()
    }
}
fn yellow(s: &str, color: bool) -> String {
    if color {
        format!("\x1b[1;33m{}\x1b[0m", s)
    } else {
        s.to_string()
    }
}
fn green(s: &str, color: bool) -> String {
    if color {
        format!("\x1b[1;32m{}\x1b[0m", s)
    } else {
        s.to_string()
    }
}
fn dim(s: &str, color: bool) -> String {
    if color {
        format!("\x1b[2;37m{}\x1b[0m", s)
    } else {
        s.to_string()
    }
}

// Data types

mod entry;
pub mod topics;
pub mod tui;
pub use entry::{Entry, entries, find};
pub use topics::{HelpCategory, HelpTopic, TOPICS};

/// Every topic that names no command, in listing order.
pub fn help_topics() -> impl Iterator<Item = &'static HelpTopic> {
    TOPICS.iter()
}

pub fn find_topic(name: &str) -> Option<&'static HelpTopic> {
    let name_lower = name.trim().to_lowercase();
    let canonical = match name_lower.as_str() {
        "try" | "catch" => "try-catch",
        "caps" | "with" => "with-caps",
        "if" | "else" => "if",
        "break" | "continue" => "loop-control",
        other => other,
    };
    help_topics().find(|t| {
        t.name == canonical
            || canonical == t.name.replace('-', "")
            || canonical == t.name.replace('-', " ")
            || canonical == t.name.replace('-', "_")
    })
}

/// The entries of `env` grouped by category, in category order.
pub fn entries_by_category(env: &Env) -> Vec<(HelpCategory, Vec<Entry>)> {
    let mut groups: Vec<(HelpCategory, Vec<Entry>)> = Vec::new();
    for entry in entries(env) {
        match groups.iter_mut().find(|(cat, _)| *cat == entry.category()) {
            Some((_, group)) => group.push(entry),
            None => groups.push((entry.category(), vec![entry])),
        }
    }
    groups.sort_by_key(|(cat, _)| *cat);
    groups
}

/// The entries of one category.
fn entries_of(env: &Env, category: HelpCategory) -> Vec<Entry> {
    entries(env)
        .into_iter()
        .filter(|entry| entry.category() == category)
        .collect()
}

// Rendering

/// Full detail view: `help <name> -v`. A command's is its specification's.
pub fn render_full(entry: Entry, color: bool) -> String {
    render_full_at(entry, color, DEFAULT_HELP_WIDTH)
}

/// [`render_full`] wrapped at `width` columns.
pub fn render_full_at(entry: Entry, color: bool, width: usize) -> String {
    let topic = match entry {
        Entry::Command(spec) => return spec.help_text_at(width),
        Entry::Topic(topic) => topic,
    };
    let mut buf = String::new();

    // Title bar
    let rule = "─".repeat(width);
    buf.push_str(&green(&rule, color));
    buf.push('\n');
    for line in wrap_lines(
        "  ",
        &format!("{} — {}", topic.name, topic.summary),
        2,
        width,
    ) {
        buf.push_str(&cyan(&line, color));
        buf.push('\n');
    }
    buf.push_str(&green(&rule, color));
    buf.push('\n');

    // Category tag
    for line in wrap_lines("  ", topic.category.label(), 2, width) {
        buf.push_str(&dim(&line, color));
        buf.push('\n');
    }
    buf.push('\n');

    // Syntax
    if !topic.syntax.is_empty() {
        buf.push_str(&yellow("SYNTAX", color));
        buf.push('\n');
        for line in wrap_lines("  ", topic.syntax, 2, width) {
            buf.push_str(&line);
            buf.push('\n');
        }
        buf.push('\n');
    }

    // Description
    buf.push_str(&yellow("DESCRIPTION", color));
    buf.push('\n');
    if !topic.description.is_empty() {
        for line in wrap_lines("  ", topic.description.trim_end(), 2, width) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    buf.push('\n');

    // Examples
    if !topic.examples.is_empty() {
        buf.push_str(&yellow("EXAMPLES", color));
        buf.push('\n');
        for ex in topic.examples {
            for line in wrap_lines("  ", ex.input, 4, width) {
                buf.push_str(&cyan(&line, color));
                buf.push('\n');
            }
            for line in wrap_lines("    ", ex.explanation, 4, width) {
                buf.push_str(&dim(&line, color));
                buf.push('\n');
            }
        }
        buf.push('\n');
    }

    // Related
    if !topic.related.is_empty() {
        buf.push_str(&yellow("RELATED", color));
        buf.push('\n');
        for line in wrap_lines("  ", &topic.related.join(", "), 2, width) {
            buf.push_str(&cyan(&line, color));
            buf.push('\n');
        }
        buf.push('\n');
    }

    buf
}

/// Compact name + summary listing: `help --quick` (or `-q`)
pub fn render_quick_list(env: &Env, color: bool) -> String {
    let mut buf = String::new();
    for entry in entries(env) {
        buf.push_str(&format!(
            "  {:<20} {}\n",
            cyan(entry.name(), color),
            dim(entry.summary(), color)
        ));
    }
    buf
}

/// Names-only listing: `help --topics` (or `-t`)
pub fn render_names_only(env: &Env) -> String {
    entries(env)
        .into_iter()
        .map(|entry| format!("{}\n", entry.name()))
        .collect()
}

/// All entries in full: `help --all`
pub fn render_all(env: &Env, color: bool) -> String {
    render_all_at(env, color, DEFAULT_HELP_WIDTH)
}

/// [`render_all`] wrapped at `width` columns.
pub fn render_all_at(env: &Env, color: bool, width: usize) -> String {
    let mut buf = String::new();
    for entry in entries(env) {
        buf.push_str(&render_full_at(entry, color, width));
        if matches!(entry, Entry::Command(_)) {
            buf.push('\n');
        }
    }
    buf
}

/// Examples-only for an entry: `help <name> --examples`
pub fn render_examples(entry: Entry, color: bool) -> String {
    render_examples_at(entry, color, DEFAULT_HELP_WIDTH)
}

/// [`render_examples`] wrapped at `width` columns.
pub fn render_examples_at(entry: Entry, color: bool, width: usize) -> String {
    let mut buf = String::new();
    buf.push_str(&cyan(
        &format!("{} — {}", entry.name(), entry.summary()),
        color,
    ));
    buf.push('\n');
    for ex in entry.examples() {
        for line in wrap_lines("  ", ex.input, 4, width) {
            buf.push_str(&cyan(&line, color));
            buf.push('\n');
        }
        for line in wrap_lines("    ", ex.explanation, 4, width) {
            buf.push_str(&dim(&line, color));
            buf.push('\n');
        }
    }
    buf
}

/// Category index: `help` with no arguments
pub fn render_category_index(env: &Env, color: bool) -> String {
    let mut buf = String::new();

    for (cat, entries) in &entries_by_category(env) {
        buf.push_str(&format!(
            "  {:<15} {}",
            cyan(&format!("{} ({})", cat.header(), entries.len()), color),
            cat.description(),
        ));
        buf.push('\n');
    }

    buf.push('\n');
    buf.push_str(&dim(
        "  help <category> for topics · help <topic> for details · -v for full",
        color,
    ));
    buf.push('\n');
    buf
}

/// Filtered topic listing by category: `help --category builtin`
pub fn render_category_filtered(env: &Env, category: HelpCategory, color: bool) -> String {
    let mut buf = String::new();
    buf.push_str(&yellow(category.header(), color));
    buf.push('\n');

    for entry in entries_of(env, category) {
        buf.push_str(&format!(
            "  {:<12} {}\n",
            cyan(entry.name(), color),
            entry.summary()
        ));
    }
    buf.push('\n');
    buf.push_str(&dim("  help <topic> for details (-v for full)", color));
    buf.push('\n');
    buf
}

/// Compact topic listing for a single category: `help <category>`
pub fn render_category_topics(env: &Env, category: HelpCategory, color: bool) -> String {
    let mut buf = String::new();
    buf.push_str(&yellow(category.header(), color));
    buf.push('\n');

    let entries = entries_of(env, category);
    if !entries.is_empty() {
        for entry in &entries {
            buf.push_str(&format!(
                "  {:<12} {}\n",
                cyan(entry.name(), color),
                entry.summary()
            ));
        }
        buf.push('\n');
        buf.push_str(&dim(
            &format!(
                "help <topic> for details (-v for full) · {} total",
                entries.len()
            ),
            color,
        ));
        buf.push('\n');
    }

    buf
}

pub fn category_from_str(s: &str) -> Option<HelpCategory> {
    match s.to_lowercase().as_str() {
        "builtins" | "builtin" => Some(HelpCategory::Builtin),
        "pipeline" | "pipelines" => Some(HelpCategory::Pipeline),
        "language" | "language-constructs" => Some(HelpCategory::Language),
        "security" => Some(HelpCategory::Security),
        "concepts" | "shell-concepts" => Some(HelpCategory::Concepts),
        _ => None,
    }
}

/// Compact card view: `help <name>` (without -v). A command's is its
/// specification's.
pub fn render_compact(entry: Entry, color: bool) -> String {
    render_compact_at(entry, color, DEFAULT_HELP_WIDTH)
}

/// [`render_compact`] with a command's help wrapped at `width` columns.
pub fn render_compact_at(entry: Entry, color: bool, width: usize) -> String {
    let topic = match entry {
        Entry::Command(spec) => return spec.help_text_at(width),
        Entry::Topic(topic) => topic,
    };
    let mut buf = String::new();

    // Title line
    buf.push_str(&format!(
        "{} — {}\n",
        cyan(topic.name, color),
        topic.summary
    ));

    // Category tag
    buf.push_str(&format!("  {}\n\n", dim(topic.category.label(), color)));

    // Syntax
    if !topic.syntax.is_empty() {
        buf.push_str(&format!("  {}: {}\n", yellow("Usage", color), topic.syntax));
        buf.push('\n');
    }

    // Short description (first 3 lines max)
    for line in topic.description.lines().take(3) {
        buf.push_str(&format!("  {}\n", line));
    }
    buf.push('\n');

    // Examples (at most 2)
    for ex in topic.examples.iter().take(2) {
        buf.push_str(&format!("  {}\n", cyan(ex.input, color)));
        buf.push_str(&format!("    {}\n", dim(ex.explanation, color)));
    }
    buf.push('\n');

    // Pointer to full detail
    buf.push_str(&dim(
        &format!(
            "help {} -v for full detail · help {} --examples for more",
            topic.name, topic.name,
        ),
        color,
    ));
    buf.push('\n');
    buf
}

/// Whether `entry` mentions `text` (any case), and where first.
fn match_in(entry: Entry, text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    if entry.name().to_lowercase().contains(&text) {
        Some("name")
    } else if entry.summary().to_lowercase().contains(&text) {
        Some("summary")
    } else if entry.description().to_lowercase().contains(&text) {
        Some("description")
    } else {
        None
    }
}

/// Search across all entries: `help --search <text>`
/// Returns (formatted_text, found_any)
pub fn render_search_results(env: &Env, text: &str, color: bool) -> (String, bool) {
    let results: Vec<(Entry, &str)> = entries(env)
        .into_iter()
        .filter_map(|entry| match_in(entry, text).map(|place| (entry, place)))
        .collect();

    if results.is_empty() {
        return (
            format!(
                "No results for '{}'. Try 'help -t' to browse all topics.\n",
                text
            ),
            false,
        );
    }

    let mut buf = format!("Results for \"{}\":\n", text);
    for (entry, place) in &results {
        let tag = match *place {
            "name" => cyan("(exact)", color),
            "summary" => dim("(summary)", color),
            _ => dim("(description)", color),
        };
        buf.push_str(&format!(
            "  {:<12} {}  {}\n",
            cyan(entry.name(), color),
            entry.summary(),
            tag,
        ));
    }
    buf.push('\n');
    buf.push_str(&dim("help <topic> for details", color));
    buf.push('\n');
    (buf, true)
}

// Terminal detection & pager

/// The columns and rows help is laid out for: the terminal it is printed to,
/// or a plain document's when it is not a terminal.
fn help_frame() -> (usize, usize) {
    if fshell_engine::is_stdout_a_tty() {
        fshell_engine::presentation::stdout_size()
    } else {
        (DEFAULT_HELP_WIDTH, 24)
    }
}

fn needs_pager(text: &str, in_rx: &Option<PipeStream>, env: &Env, height: usize) -> bool {
    if !fshell_engine::is_interactive_terminal()
        || !fshell_engine::term_supports_ui()
        || !fshell_engine::is_stdout_a_tty()
        || in_rx.is_some()
        || env.is_captured
        || !env.is_last_stage
    {
        return false;
    }
    let line_count = text.lines().count() + 1;
    line_count > height.saturating_sub(3)
}

fn pipe_to_pager(env: &Env, text: &str) {
    let pager = std::env::var("PAGER").unwrap_or_else(|_| "less".to_string());
    let args: &[&str] = if pager == "less" { &["-R"] } else { &[] };

    if let Ok(_terminal) = fshell_engine::lend_terminal_to_child(env)
        && let Ok(mut child) = std::process::Command::new(&pager)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
            drop(stdin);
        }
        let _ = child.wait();
    } else {
        // fallback: just print
        println!("{}", text);
    }
}

// Structured flag parser for long-term maintainability

struct HelpFlags {
    all: bool,
    quick: bool,
    topics: bool,
    verbose: bool,
    examples: bool,
    tui: bool,
    search: Option<String>,
    structured: bool,
    category: Option<HelpCategory>,
    topic: Option<String>,
}

const CATEGORIES: &[Choice] = &[
    Choice {
        value: "builtins",
        aliases: &["builtin"],
        description: "Commands built into the shell",
    },
    Choice {
        value: "pipeline",
        aliases: &["pipelines"],
        description: "Pipeline stages",
    },
    Choice {
        value: "language",
        aliases: &["language-constructs"],
        description: "The language's constructs",
    },
    Choice {
        value: "security",
        aliases: &[],
        description: "Capabilities and sandboxing",
    },
    Choice {
        value: "concepts",
        aliases: &["shell-concepts"],
        description: "How the shell works",
    },
];

pub static HELP: CommandSpec = CommandSpec {
    name: "help",
    aliases: &[],
    summary: "Read the documentation",
    description: "Shows TOPIC: a command, a pipeline stage, a language construct or a \
        concept, or the topics of a category. A name that is not a topic is searched for. \
        Without arguments at a terminal it opens the help browser; otherwise it lists the \
        categories. Piped or captured, it emits the topics as records.",
    notes: include_str!("../notes/help.md"),
    signature: Signature {
        flags: &[
            Flag::switch("all", Some('a'), Some("all"), "Every topic in full"),
            Flag::switch(
                "quick",
                Some('q'),
                Some("quick"),
                "Each topic's name and summary",
            ),
            Flag::switch("topics", Some('t'), Some("topics"), "Only the topic names"),
            Flag::switch("verbose", Some('v'), Some("verbose"), "TOPIC in full"),
            Flag::switch(
                "examples",
                Some('e'),
                Some("examples"),
                "Only TOPIC's examples",
            ),
            Flag::switch("tui", Some('i'), Some("tui"), "Open the help browser"),
            Flag {
                id: "structured",
                short: None,
                long: Some("structured"),
                aliases: &["json"],
                value: FlagValue::Switch,
                description: "Emit the topics as records even at a terminal",
            },
            Flag {
                id: "search",
                short: Some('s'),
                long: Some("search"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "TEXT",
                    kind: ValueKind::Text,
                }),
                description: "The topics whose name, summary or description contains TEXT",
            },
            Flag {
                id: "category",
                short: Some('c'),
                long: Some("category"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "CATEGORY",
                    kind: ValueKind::Choice(CATEGORIES),
                }),
                description: "Only the topics of CATEGORY",
            },
        ],
        positionals: &[Positional {
            name: "TOPIC",
            kind: ValueKind::Text,
            description: "A command, stage, construct or category",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "help filter",
            explanation: "The `filter` stage.",
        },
        Example {
            input: "help -c security -q",
            explanation: "The security topics, one line each.",
        },
        Example {
            input: "help --search glob",
            explanation: "Every topic that mentions globs.",
        },
    ],
    related: &["explain", "type"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

fn help_flags(args: &Arguments) -> HelpFlags {
    HelpFlags {
        all: args.flag("all"),
        quick: args.flag("quick"),
        topics: args.flag("topics"),
        verbose: args.flag("verbose"),
        examples: args.flag("examples"),
        tui: args.flag("tui"),
        search: args.text("search").map(str::to_string),
        structured: args.flag("structured"),
        category: args.text("category").and_then(category_from_str),
        topic: args.operand("TOPIC").map(Val::to_text),
    }
}

/// The entries of a category that mention `search_text`.
fn filter_entries_by(
    env: &Env,
    category: Option<HelpCategory>,
    search_text: Option<&str>,
) -> Vec<Entry> {
    entries(env)
        .into_iter()
        .filter(|entry| {
            category.is_none_or(|c| entry.category() == c)
                && search_text.is_none_or(|q| match_in(*entry, q).is_some())
        })
        .collect()
}

fn records(entries: Vec<Entry>) -> Val {
    Val::List(entries.into_iter().map(Entry::to_val).collect())
}

// Help builtin handler

pub fn help_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let color = fshell_render::color_enabled(
        env.options.read().error_color,
        std::io::IsTerminal::is_terminal(&std::io::stdout()),
    );

    let flags = help_flags(&args);

    let is_structured = flags.structured || env.is_captured || !env.is_last_stage;

    let run_tui_mode = fshell_engine::term_supports_ui()
        && (flags.tui
            || (flags.topic.is_none()
                && flags.search.is_none()
                && !flags.all
                && !flags.quick
                && !flags.topics
                && flags.category.is_none()
                && fshell_engine::is_stdout_a_tty()
                && _in_rx.is_none()
                && !is_structured));

    if run_tui_mode {
        return tui::run_tui(env);
    }

    if is_structured {
        let val = if let Some(ref text) = flags.search {
            records(filter_entries_by(env, flags.category, Some(text)))
        } else if let Some(ref name) = flags.topic {
            if let Some(entry) = find(env, name) {
                entry.to_val()
            } else if let Some(category) = category_from_str(name) {
                records(entries_of(env, category))
            } else {
                records(filter_entries_by(env, flags.category, Some(name)))
            }
        } else {
            records(filter_entries_by(env, flags.category, None))
        };

        tokio::spawn(async move {
            let _ = tx.send(PipelinePayload::Data(Arc::new(val))).await;
        });
        return Ok(());
    }

    // A topic that names nothing is a failed lookup: it reports on standard
    // error and fails the command, like every other "not found".
    let unknown = |name: &str| {
        Diagnostic::for_code(ErrorCode::NotFound, format!("help: no entry for '{name}'"))
            .with_help("run `help` for the available topics")
    };
    let (width, height) = help_frame();
    let help_text = if flags.all {
        render_all_at(env, color, width)
    } else if flags.topics {
        match flags.category {
            Some(category) => entries_of(env, category)
                .into_iter()
                .map(|entry| format!("{}\n", entry.name()))
                .collect(),
            None => render_names_only(env),
        }
    } else if flags.quick {
        match flags.category {
            Some(category) => entries_of(env, category)
                .into_iter()
                .map(|entry| {
                    format!(
                        "  {:<20} {}\n",
                        cyan(entry.name(), color),
                        dim(entry.summary(), color)
                    )
                })
                .collect(),
            None => render_quick_list(env, color),
        }
    } else if let Some(ref search_text) = flags.search {
        render_search_results(env, search_text, color).0
    } else if let Some(ref name) = flags.topic {
        if flags.examples {
            match find(env, name) {
                Some(entry) => render_examples_at(entry, color, width),
                None => return Err(unknown(name)),
            }
        } else if flags.verbose {
            match find(env, name) {
                Some(entry) => render_full_at(entry, color, width),
                None => return Err(unknown(name)),
            }
        } else {
            match find(env, name) {
                Some(entry) => render_compact_at(entry, color, width),
                None => match category_from_str(name) {
                    Some(category) => render_category_topics(env, category, color),
                    None => {
                        let (result, found) = render_search_results(env, name, color);
                        if found {
                            format!("No topic named '{}'.\n{}\n", name, result)
                        } else {
                            return Err(unknown(name));
                        }
                    }
                },
            }
        }
    } else if let Some(category) = flags.category {
        render_category_filtered(env, category, color)
    } else {
        render_category_index(env, color)
    };

    // Decide on pager vs direct output, from the text and width that are printed.
    if needs_pager(&help_text, &_in_rx, env, height) {
        pipe_to_pager(env, &help_text);
        drop(tx);
    } else {
        // The text is one value; whoever prints it ends it with a newline.
        let text = help_text
            .strip_suffix('\n')
            .map(str::to_string)
            .unwrap_or(help_text);
        tokio::spawn(async move {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(text))))
                .await;
        });
    }

    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;

    fn registered() -> Env {
        let env = Env::for_command();
        crate::init(&env);
        env
    }

    #[test]
    fn test_help_rendering_no_color() {
        let rendered = render_compact(Entry::Topic(&TOPICS[0]), false);
        assert!(
            !rendered.contains("\x1b["),
            "Rendered compact output should not contain ANSI escape codes: {:?}",
            rendered
        );
    }

    #[test]
    fn test_tui_fuzzy_matching() {
        let env = registered();
        let matches = tui::get_matching_entries(&env, "filt");
        let names: Vec<&str> = matches.iter().map(|entry| entry.name()).collect();
        assert!(names.contains(&"filter"), "Should contain 'filter'");
        assert_eq!(names[0], "filter");
    }

    #[test]
    fn a_topic_is_wrapped_to_the_width_it_is_given() {
        let env = registered();
        let entry = find(&env, "filter").unwrap();
        for width in [40, 80] {
            let rendered = render_full_at(entry, false, width);
            assert!(!rendered.contains('\x1b'), "{rendered}");
            for line in rendered.lines() {
                assert!(line.chars().count() <= width, "{line:?} in:\n{rendered}");
            }
        }
    }

    #[test]
    fn test_render_names_only() {
        let rendered = render_names_only(&registered());
        assert!(rendered.contains("ls\n"));
        assert!(rendered.contains("filter\n"));
        assert!(!rendered.contains(" — "));
    }

    #[test]
    fn a_command_is_rendered_from_its_specification() {
        let env = registered();
        let ls = find(&env, "ls").unwrap();
        let spec = env.command_spec("ls").unwrap();
        for rendered in [render_compact(ls, false), render_full(ls, false)] {
            assert_eq!(rendered, spec.help_text());
        }
        assert!(
            render_examples(ls, false).starts_with(&format!("ls — {}\n", spec.summary)),
            "{}",
            render_examples(ls, false)
        );
    }

    #[test]
    fn test_render_category_filtered() {
        let rendered = render_category_filtered(&registered(), HelpCategory::Pipeline, false);
        assert!(rendered.contains("filter"));
        assert!(rendered.contains("map"));
        assert!(!rendered.contains("BUILTINS"));
    }

    #[test]
    fn test_filter_entries_by() {
        let results = filter_entries_by(&registered(), Some(HelpCategory::Security), None);
        assert!(!results.is_empty());
        assert!(
            results
                .iter()
                .all(|entry| entry.category() == HelpCategory::Security)
        );
    }

    #[test]
    fn every_command_is_listed_once_and_before_the_topics() {
        let env = registered();
        let listed = entries(&env);
        let names: Vec<&str> = listed.iter().map(|entry| entry.name()).collect();
        for spec in env.command_specs() {
            assert_eq!(
                names.iter().filter(|name| **name == spec.name).count(),
                1,
                "{}",
                spec.name
            );
        }
        let first_topic = listed
            .iter()
            .position(|entry| matches!(entry, Entry::Topic(_)))
            .unwrap();
        assert!(
            listed[..first_topic]
                .iter()
                .all(|entry| matches!(entry, Entry::Command(_)))
        );
        assert!(names[..first_topic].is_sorted());
    }

    #[test]
    fn test_needs_pager_in_test_mode() {
        let env = Env::new();
        let long_text = "line\n".repeat(100);
        assert!(!needs_pager(&long_text, &None, &env, 24));
    }
}
