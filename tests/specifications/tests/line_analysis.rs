//! Before a line runs, the shell can say what it would do: the role of each
//! word as the engine that would run it parsed it, what each command name
//! resolves to, which engine takes the line, and every problem that would
//! stop it before any of it ran.

use fshell_core::diagnostic::{ErrorCode, LabelStyle};
use fshell_core::span::{SourceFile, SpanRange};
use fshell_engine::Env;
use fshell_engine::frontend::{InputClass, InterpMode};
use fshell_engine::line::{CommandKind, Engine, LineAnalysis, Role, Word, analyse_line};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// An environment whose `PATH` holds exactly the named executables.
fn environment(path: &tempfile::TempDir, executables: &[&str]) -> io::Result<Env> {
    for name in executables {
        let file = path.path().join(name);
        std::fs::write(&file, "#!/bin/sh\n")?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    let env = Env::for_command();
    fshell_builtins::init(&env);
    fshell_posix::install_engine_hooks();
    env.vars.write().insert(
        "PATH".to_string(),
        fshell_core::Val::String(path.path().display().to_string()),
    );
    Ok(env)
}

fn analyse(line: &str, env: &Env) -> LineAnalysis {
    analyse_line(Arc::new(SourceFile::new("<input>", line)), env)
}

/// The word `text`, found at its `nth` occurrence in `line`, with `role`.
fn word(line: &str, text: &str, nth: usize, role: Role) -> Word {
    let offset = line
        .match_indices(text)
        .nth(nth)
        .map(|(offset, _)| offset)
        .expect("the word is in the line");
    Word {
        range: SpanRange::new(offset, text.len()),
        role,
    }
}

fn primary_ranges(analysis: &LineAnalysis) -> Vec<(ErrorCode, SpanRange)> {
    analysis
        .problems
        .iter()
        .flat_map(|problem| {
            problem
                .labels()
                .iter()
                .filter(|label| label.style == LabelStyle::Primary)
                .map(|label| (problem.code(), label.range))
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn native_words_take_the_roles_the_parser_gave_them() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "let n = 1; ls | filter size > n | sort -n";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.class, InputClass::Complete);
    assert_eq!(analysis.engine, Some(Engine::Native));
    assert_eq!(
        analysis.words,
        vec![
            word(line, "let", 0, Role::Keyword),
            word(line, "ls", 0, Role::Command(CommandKind::Builtin)),
            word(line, "filter", 0, Role::Stage),
            word(line, "sort", 0, Role::Command(CommandKind::Builtin)),
        ]
    );
    assert!(analysis.problems.is_empty(), "{:?}", analysis.problems);
    Ok(())
}

#[test]
fn a_record_sort_is_a_stage_and_a_flagged_sort_is_a_command() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "ls | sort size; sort -n";
    let analysis = analyse(line, &env);
    assert_eq!(
        analysis.words,
        vec![
            word(line, "ls", 0, Role::Command(CommandKind::Builtin)),
            word(line, "sort", 0, Role::Stage),
            word(line, "sort", 1, Role::Command(CommandKind::Builtin)),
        ]
    );
    Ok(())
}

#[test]
fn a_command_named_by_a_variable_is_known_only_when_it_runs() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "$tool --version";
    let analysis = analyse(line, &env);
    assert_eq!(
        analysis.words,
        vec![word(line, "$tool", 0, Role::Command(CommandKind::Dynamic))]
    );
    Ok(())
}

#[test]
fn command_names_resolve_in_dispatch_order() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &["tool"])?;
    env.register_alias("ll", "ls -l");
    let definition = fshell_core::Parser::new("fn greet { echo hi }")
        .parse_statements()
        .expect("a function definition");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for stmt in &definition {
        runtime
            .block_on(fshell_engine::eval_stmt(stmt, &env, false))
            .expect("the function is defined");
    }
    let line = "greet; ll; tool; zzz-missing";
    let analysis = analyse(line, &env);
    assert_eq!(
        analysis.words,
        vec![
            word(line, "greet", 0, Role::Command(CommandKind::Function)),
            word(line, "ll", 0, Role::Command(CommandKind::Alias)),
            word(line, "tool", 0, Role::Command(CommandKind::External)),
            word(line, "zzz-missing", 0, Role::Command(CommandKind::Missing)),
        ]
    );
    Ok(())
}

#[test]
fn a_path_names_an_executable_file_or_nothing() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &["tool"])?;
    let tool = path.path().join("tool").display().to_string();
    let line = format!("{tool}; {tool}-absent");
    let analysis = analyse(&line, &env);
    assert_eq!(
        analysis.words,
        vec![
            Word {
                range: SpanRange::new(0, tool.len()),
                role: Role::Command(CommandKind::External),
            },
            Word {
                range: SpanRange::new(tool.len() + 2, tool.len() + "-absent".len()),
                role: Role::Command(CommandKind::Missing),
            },
        ]
    );
    Ok(())
}

#[test]
fn a_posix_line_is_analysed_by_the_posix_parser() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "for i in 1 2; do echo $i; done";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.class, InputClass::Complete);
    assert_eq!(analysis.engine, Some(Engine::Posix));
    assert_eq!(
        analysis.words,
        vec![
            word(line, "for", 0, Role::Keyword),
            word(line, "in", 0, Role::Keyword),
            word(line, "do", 0, Role::Keyword),
            word(line, "echo", 0, Role::Command(CommandKind::Builtin)),
            word(line, "done", 0, Role::Keyword),
        ]
    );
    assert!(analysis.problems.is_empty(), "{:?}", analysis.problems);
    Ok(())
}

#[test]
fn reserved_words_in_argument_position_are_plain_words() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "if true; then echo if then fi; fi";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.engine, Some(Engine::Posix));
    assert_eq!(
        analysis.words,
        vec![
            word(line, "if", 0, Role::Keyword),
            word(line, "true", 0, Role::Command(CommandKind::Builtin)),
            word(line, "then", 0, Role::Keyword),
            word(line, "echo", 0, Role::Command(CommandKind::Builtin)),
            word(line, "fi", 1, Role::Keyword),
        ]
    );
    Ok(())
}

#[test]
fn a_line_needing_posix_semantics_is_analysed_as_posix() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "printf '%s\\n' \"$@\"";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.engine, Some(Engine::Posix));
    assert_eq!(
        analysis.words,
        vec![word(line, "printf", 0, Role::Command(CommandKind::Builtin))]
    );
    Ok(())
}

#[test]
fn the_posix_mode_never_reads_a_line_as_native() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    env.options.write().interp_mode = InterpMode::Posix;
    let line = "let x = 1";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.engine, Some(Engine::Posix));
    assert_eq!(
        analysis.words,
        vec![word(line, "let", 0, Role::Command(CommandKind::Builtin))]
    );
    Ok(())
}

#[test]
fn a_field_no_record_carries_is_a_problem_with_its_fix() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "ls | sort nmae";
    let source = Arc::new(SourceFile::new("<input>", line));
    let analysis = analyse_line(Arc::clone(&source), &env);
    assert_eq!(analysis.class, InputClass::Complete);
    assert_eq!(
        primary_ranges(&analysis),
        vec![(ErrorCode::UnknownField, SpanRange::new(10, 4))]
    );
    let fix = &analysis.problems[0].fixes()[0];
    assert_eq!(fix.description, "did you mean `name`?");
    assert_eq!(fix.apply_to(&source).as_deref(), Some("ls | sort name"));
    Ok(())
}

#[test]
fn a_name_the_line_binds_is_not_a_missing_field() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    for line in [
        "let floor = 1; ls | filter size > floor",
        "for floor in [1, 2] { ls | filter size > floor }",
        "fn big(floor) { ls | filter size > floor }",
        "match 1 { floor => { ls | filter size > floor } }",
    ] {
        let analysis = analyse(line, &env);
        assert!(
            analysis.problems.is_empty(),
            "{line}: {:?}",
            analysis.problems
        );
    }
    Ok(())
}

#[test]
fn pipelines_inside_blocks_are_checked_too() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "if true { ls | map nmae }";
    let analysis = analyse(line, &env);
    assert_eq!(
        primary_ranges(&analysis),
        vec![(ErrorCode::UnknownField, SpanRange::new(19, 4))]
    );
    Ok(())
}

#[test]
fn a_native_syntax_error_is_a_problem_at_its_place() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "let x = 1 }";
    let analysis = analyse(line, &env);
    assert!(
        matches!(analysis.class, InputClass::Invalid { .. }),
        "{:?}",
        analysis.class
    );
    assert_eq!(analysis.engine, None);
    assert_eq!(analysis.words, vec![word(line, "let", 0, Role::Keyword)]);
    assert_eq!(analysis.problems.len(), 1, "{:?}", analysis.problems);
    let ranges: Vec<SpanRange> = primary_ranges(&analysis)
        .into_iter()
        .map(|(_, range)| range)
        .collect();
    assert_eq!(ranges, vec![SpanRange::new(10, 1)]);
    Ok(())
}

#[test]
fn an_unfinished_line_waits_without_a_problem() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let line = "if true {";
    let analysis = analyse(line, &env);
    assert_eq!(analysis.class, InputClass::Incomplete { hint: "brace" });
    assert_eq!(analysis.engine, None);
    assert_eq!(
        analysis.words,
        vec![
            word(line, "if", 0, Role::Keyword),
            word(line, "true", 0, Role::Keyword),
        ]
    );
    assert!(analysis.problems.is_empty(), "{:?}", analysis.problems);
    Ok(())
}

#[test]
fn an_abandoned_parse_leaves_no_roles_behind() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    // `true` is first read as the literal of an expression; the `|` after it
    // makes the parser read the whole value again as a pipeline, where
    // `true` names a command.
    let line = "let x = true | count";
    let analysis = analyse(line, &env);
    assert_eq!(
        analysis.words,
        vec![
            word(line, "let", 0, Role::Keyword),
            word(line, "true", 0, Role::Command(CommandKind::Builtin)),
            word(line, "count", 0, Role::Stage),
        ]
    );
    Ok(())
}

#[test]
fn a_blank_line_has_nothing_to_say() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    let analysis = analyse("   ", &env);
    assert_eq!(analysis.class, InputClass::Complete);
    assert_eq!(analysis.engine, None);
    assert!(analysis.words.is_empty());
    assert!(analysis.problems.is_empty());
    Ok(())
}

/// The editor keeps prompting only for input that opens a POSIX construct
/// and leaves it open; a native head or a stray closer is an error at once.
#[test]
fn only_an_open_posix_construct_keeps_the_line_going() -> io::Result<()> {
    let path = tempfile::tempdir()?;
    let env = environment(&path, &[])?;
    assert_eq!(
        analyse("for i in 1 2; do", &env).class,
        InputClass::Incomplete { hint: "posix" }
    );
    assert_eq!(
        analyse("for i in 1 2; do echo $i; done", &env).class,
        InputClass::Complete
    );
    for line in ["}", "let x = |", "# setup\nlet x = 1\nfor i in 1 2; do"] {
        assert!(
            matches!(analyse(line, &env).class, InputClass::Invalid { .. }),
            "{line:?}"
        );
    }
    Ok(())
}
