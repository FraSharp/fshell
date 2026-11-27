//! Completion describes a builtin and offers its options from the command's specification, never from a table of its own.

use fshell_core::{SerializationFormat, StageKeyword};
use fshell_engine::Env;
use fshell_engine::command::CommandSpec;
use fshell_repl::autocomplete::{
    Completer, CompletionCandidate, CompletionKind, FshellCompleter, get_upstream_keys,
};

fn completer() -> FshellCompleter {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    FshellCompleter { env, cancel: None }
}

fn flags_offered(candidates: Vec<CompletionCandidate>) -> Vec<(String, Option<String>)> {
    let mut flags: Vec<(String, Option<String>)> = candidates
        .into_iter()
        .filter(|candidate| candidate.kind == CompletionKind::Flag)
        .map(|candidate| (candidate.value, candidate.description))
        .collect();
    flags.sort();
    flags
}

fn spellings(spec: &CommandSpec) -> Vec<(String, Option<String>)> {
    let mut flags = Vec::new();
    for flag in spec.signature.flags {
        let shorts = flag.short.map(|short| format!("-{short}"));
        let longs = flag
            .long
            .iter()
            .chain(flag.aliases)
            .map(|long| format!("--{long}"));
        for spelling in shorts.into_iter().chain(longs) {
            flags.push((spelling, Some(flag.description.to_string())));
        }
    }
    flags.sort();
    flags
}

#[test]
fn a_builtin_is_described_by_its_specification_summary() {
    let mut completer = completer();
    let candidates = completer.complete("", 0);
    let builtins: Vec<&CompletionCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.kind == CompletionKind::Builtin)
        .collect();
    assert!(!builtins.is_empty(), "no builtin is offered");
    let registered = completer.env.get_all_builtins();
    for candidate in builtins {
        assert!(
            registered.contains(&candidate.value),
            "`{}` is offered as a builtin but is not registered",
            candidate.value
        );
        assert_eq!(
            candidate.description.as_deref(),
            completer
                .env
                .command_spec(&candidate.value)
                .map(|spec| spec.summary),
            "{}",
            candidate.value
        );
    }
}

#[test]
fn a_builtin_offers_the_spellings_of_its_specification_flags() {
    let mut completer = completer();
    let ls = completer
        .env
        .command_spec("ls")
        .expect("ls has a specification");
    let offered = flags_offered(completer.complete("ls -", 4));
    assert_eq!(offered, spellings(ls));
    assert!(offered.contains(&(
        "-a".to_string(),
        Some("Include entries whose names begin with .".to_string())
    )));
    assert!(offered.iter().any(|(spelling, _)| spelling == "--colour"));
}

#[test]
fn a_subcommand_offers_its_own_flags_under_any_of_its_names() {
    let mut completer = completer();
    let string = completer
        .env
        .command_spec("string")
        .expect("string has a specification");
    let sub = string
        .signature
        .subcommands
        .iter()
        .find(|sub| sub.name == "sub")
        .expect("string has a sub subcommand");
    assert!(sub.aliases.contains(&"substring"));
    let expected = spellings(sub);
    assert!(!expected.is_empty(), "string sub takes options");
    assert_eq!(
        flags_offered(completer.complete("string sub -", 12)),
        expected
    );
    assert_eq!(
        flags_offered(completer.complete("string substring -", 18)),
        expected
    );
    assert_eq!(
        flags_offered(completer.complete("string -", 8)),
        spellings(string)
    );
}

#[test]
fn a_pipe_offers_the_language_stages_and_formats_and_nothing_else() {
    let mut completer = completer();
    let mut offered: Vec<(String, CompletionKind, Option<String>)> = completer
        .complete("ls | ", 5)
        .into_iter()
        .map(|candidate| (candidate.value, candidate.kind, candidate.description))
        .collect();
    offered.sort();
    let mut expected: Vec<(String, CompletionKind, Option<String>)> = StageKeyword::ALL
        .iter()
        .map(|stage| (stage.name().to_string(), stage.summary()))
        .chain(
            SerializationFormat::ALL
                .iter()
                .map(|format| (format!("@{}", format.name()), format.summary())),
        )
        .map(|(word, summary)| {
            (
                format!("{word} "),
                CompletionKind::PipeOperator,
                Some(summary.to_string()),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(offered, expected);
    assert!(
        offered.iter().all(|(word, _, _)| word.trim() != "explore"),
        "`explore` is neither a command nor a stage"
    );
}

#[test]
fn only_the_stages_that_take_a_field_complete_one() {
    let mut completer = completer();
    for stage in StageKeyword::ALL {
        let line = format!("ls | {} ", stage.name());
        let candidates = completer.complete(&line, line.len());
        if stage.takes_field() {
            assert!(!candidates.is_empty(), "`{line}` offers no field");
            assert!(
                candidates
                    .iter()
                    .all(|candidate| candidate.kind == CompletionKind::Variable
                        && candidate.description.as_deref().is_some_and(
                            |text| text.starts_with(&format!("Field of {}: ", stage.name()))
                        )),
                "`{line}` offers something other than fields"
            );
        } else {
            assert_eq!(candidates, Vec::new(), "`{line}`");
        }
    }
}

/// A stage that is a command takes its own arguments once its name is
/// complete: its options come from its specification, and a word that names
/// no field is offered no field.
#[test]
fn a_command_stage_offers_only_the_options_of_its_specification() {
    let mut completer = completer();
    for line in ["ls | grep ", "ls | grep foo "] {
        assert_eq!(completer.complete(line, line.len()), Vec::new(), "`{line}`");
    }
    let grep = completer
        .env
        .command_spec("grep")
        .expect("grep has a specification");
    assert_eq!(
        flags_offered(completer.complete("ls | grep -", 11)),
        spellings(grep)
    );
}

/// A stage keyword followed by a `-flag` is a command call to the parser, so
/// completion offers that command's options and never a record field.
#[test]
fn a_stage_keyword_followed_by_a_flag_is_a_command() {
    let mut completer = completer();
    assert_eq!(
        completer.complete("ls | sort -r ", 13),
        Vec::new(),
        "`ls | sort -r `"
    );
    let sort = completer
        .env
        .command_spec("sort")
        .expect("sort has a specification");
    assert_eq!(
        flags_offered(completer.complete("ls | sort -r -", 14)),
        spellings(sort)
    );
    let fields: Vec<String> = completer
        .complete("ls | sort ", 10)
        .into_iter()
        .map(|candidate| candidate.value)
        .collect();
    let declared = get_upstream_keys("ls", &completer.env);
    assert!(!declared.is_empty(), "ls declares fields");
    assert_eq!(fields, declared, "`ls | sort `");
}

/// A stage name typed after a pipe is replaced by the candidate, not
/// appended to.
#[test]
fn a_partial_stage_name_is_replaced() {
    let mut completer = completer();
    let offered: Vec<(String, usize, usize)> = completer
        .complete("ls | fi", 7)
        .into_iter()
        .map(|candidate| (candidate.value, candidate.span.start, candidate.span.end))
        .collect();
    assert_eq!(offered, vec![("filter".to_string(), 5, 7)]);
}
