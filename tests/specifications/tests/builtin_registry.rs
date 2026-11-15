//! Effective builtin contracts come from the runtime registry, not keyword names.

use fshell_builtins::help::HelpCategory;
use fshell_core::ast::{Expr, PipelineStage, Stmt};
use fshell_engine::{BuiltinContract, BuiltinHandler, Env, InputPreference};
use std::sync::Arc;

fn registered_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

#[test]
fn grep_requests_bytes_and_is_a_query_while_record_queries_retain_records() {
    let env = registered_environment();
    assert!(env.get_builtin("grep").is_some());
    let grep = env.builtin_contract("grep");
    assert_eq!(grep.input, InputPreference::Bytes);
    assert!(grep.query);
    for name in ["ff", "ls", "pwd", "echo"] {
        assert!(
            env.get_builtin(name).is_some(),
            "missing registered query {name}"
        );
        let contract = env.builtin_contract(name);
        assert_eq!(contract.input, InputPreference::Records, "{name}");
        assert!(contract.query, "{name}");
    }
}

#[test]
fn handler_replacement_does_not_inherit_the_previous_input_contract() {
    let env = registered_environment();
    #[expect(
        clippy::result_large_err,
        reason = "BuiltinHandler fixes the production ShellError return type"
    )]
    let replacement: BuiltinHandler = Arc::new(|_, _, _, _, _| Ok(()));
    env.register_builtin("grep", replacement);
    assert_eq!(env.builtin_contract("grep").input, InputPreference::Records);
    assert!(!env.builtin_contract("grep").query);
}

#[test]
fn alias_function_and_disabled_builtin_each_shadow_query_metadata() {
    let env = registered_environment();
    env.register_alias("grep", "echo alias");
    assert_eq!(env.builtin_contract("grep").input, InputPreference::Records);
    assert!(!env.builtin_contract("grep").query);
    env.remove_alias("grep");
    assert!(env.builtin_contract("grep").query);
    env.fns.write().insert("grep".into(), Default::default());
    assert_eq!(env.builtin_contract("grep").input, InputPreference::Records);
    assert!(!env.builtin_contract("grep").query);
    env.fns.write().remove("grep");
    assert!(env.builtin_contract("grep").query);
    env.options.write().disabled_builtins.push("grep".into());
    assert_eq!(env.builtin_contract("grep").input, InputPreference::Records);
    assert!(!env.builtin_contract("grep").query);
}

#[test]
fn explicit_contract_registration_restores_only_the_requested_metadata() {
    let env = Env::for_command();
    #[expect(
        clippy::result_large_err,
        reason = "BuiltinHandler fixes the production ShellError return type"
    )]
    let handler: BuiltinHandler = Arc::new(|_, _, _, _, _| Ok(()));
    env.register_builtin_with_contract(
        "probe-query",
        handler,
        BuiltinContract {
            input: InputPreference::Bytes,
            query: false,
            ..Default::default()
        },
    );
    let contract = env.builtin_contract("probe-query");
    assert_eq!(contract.input, InputPreference::Bytes);
    assert!(!contract.query);
}

#[test]
fn a_record_producing_builtin_declares_the_fields_a_downstream_stage_offers() {
    let env = registered_environment();
    let word = |text: &str| fshell_core::Val::String(text.to_string());
    for (name, words, field) in [
        ("ls", vec![], "name"),
        ("ps", vec![], "cpu"),
        ("du", vec![], "size"),
        ("df", vec![], "used"),
        ("doctor", vec![], "status"),
        ("files", vec![], "path"),
        ("git", vec![word("status")], "path"),
    ] {
        let contract = env.builtin_contract(name);
        assert!(contract.query, "{name} answers with records");
        let schema = contract.schema.expect("the builtin declares its fields");
        let fields = schema(&words).expect("the words fix the fields");
        assert!(
            fields.contains(&field),
            "{name} does not offer {field}: {fields:?}"
        );
    }

    // A subcommand-specific producer resolves its fields from the words given,
    // and leaves a subcommand it does not answer to the utility.
    let git = env
        .builtin_contract("git")
        .schema
        .expect("git declares per-subcommand fields");
    let branch = git(&[word("branch")]).expect("git branch has fields");
    assert!(branch.contains(&"ahead"), "{branch:?}");
    assert!(!branch.contains(&"path"), "{branch:?}");
    assert_eq!(git(&[word("commit")]), None);

    // A command whose output is not a fixed record set declares nothing.
    assert!(env.builtin_contract("grep").schema.is_none());
}

#[test]
fn optional_sandbox_and_archive_commands_follow_the_selected_build() {
    let env = registered_environment();
    for name in ["sandbox", "unsafe"] {
        assert_eq!(
            env.get_async_builtin(name).is_some(),
            cfg!(feature = "sandbox"),
            "{name}"
        );
    }
    assert_eq!(
        env.get_builtin("extract").is_some(),
        cfg!(feature = "extract")
    );
}

/// The subject of a help topic: a registered command for a `Builtin` topic, the
/// stage the parser builds for a `Pipeline` topic, and a construct described in
/// prose otherwise. A topic that names nothing is documentation for a feature
/// the shell does not have.
#[test]
fn every_help_topic_names_a_command_keyword_or_concept() {
    let env = registered_environment();
    let commands: Vec<String> = env.get_all_builtins();
    for topic in fshell_builtins::help::help_topics() {
        match topic.category {
            HelpCategory::Builtin => {
                for command in topic.commands() {
                    assert!(
                        commands.iter().any(|registered| registered == command),
                        "help topic `{}` documents `{command}`, which this build does not register",
                        topic.name
                    );
                }
            }
            HelpCategory::Pipeline => assert!(
                is_pipeline_stage(topic.name)
                    || commands.iter().any(|registered| registered == topic.name),
                "help topic `{}` is neither a pipeline stage nor a registered command",
                topic.name
            ),
            HelpCategory::Language | HelpCategory::Security | HelpCategory::Concepts => {}
        }
    }
}

/// Whether the parser builds a stage of its own for `name`, rather than a
/// command call that happens to sit in a pipeline. Each form is tried with and
/// without an argument, because a stage such as `filter` requires one and an
/// operator such as `@json` takes none.
fn is_pipeline_stage(name: &str) -> bool {
    [format!("x | {name} f"), format!("x | {name}")]
        .iter()
        .any(|source| {
            let Ok(statements) = fshell_core::Parser::new(source).parse_statements() else {
                return false;
            };
            let [stmt] = statements.as_slice() else {
                return false;
            };
            let Stmt::Expr(expr) = stmt.unpack() else {
                return false;
            };
            let Expr::Pipeline(pipeline) = expr.unpack() else {
                return false;
            };
            pipeline
                .stages
                .get(1)
                .is_some_and(|stage| !matches!(stage, PipelineStage::CommandCall { .. }))
        })
}

/// A specification is what the shell parses with and what help renders, so a
/// mistake in one is a defect in the command.
#[test]
fn every_registered_specification_is_well_formed() {
    let env = registered_environment();
    let specs = env.command_specs();
    assert!(!specs.is_empty(), "no builtin registers a specification");
    for spec in specs {
        assert_eq!(spec.problems(), Vec::<String>::new(), "{}", spec.name);
    }
}

/// What a shadowing builtin's signature admits, and which admitted
/// invocations still belong to its utility.
#[test]
fn shadowing_builtins_admit_what_they_implement() -> Result<(), &'static str> {
    use fshell_engine::command::{Arguments, Invocation};

    let env = registered_environment();
    let parse = |name: &str, args: Vec<fshell_core::Val>| -> Option<Arguments> {
        match env.command_spec(name)?.parse(&args) {
            Ok(Invocation::Run(arguments)) => Some(arguments),
            _ => None,
        }
    };
    let words = |words: &[&str]| -> Vec<fshell_core::Val> {
        words
            .iter()
            .map(|w| fshell_core::Val::String((*w).to_string()))
            .collect()
    };
    let shadowing = |name: &str| {
        env.command_spec(name)
            .and_then(|spec| spec.contract.shadows.as_ref())
    };
    let reads_stdin = |name: &str, args: &Arguments| {
        shadowing(name)
            .and_then(|s| s.reads_stdin)
            .is_some_and(|reads| reads(args))
    };
    let defers = |name: &str, args: &Arguments| {
        shadowing(name)
            .and_then(|s| s.defers)
            .is_some_and(|defers| defers(args))
    };

    for name in ["head", "tail"] {
        for args in [&["-n", "3"][..], &["-3"], &["--lines=3"], &["-n3"]] {
            let parsed = parse(name, words(args));
            assert_eq!(
                parsed.as_ref().and_then(|a| a.int("lines")),
                Some(3),
                "{name} {args:?}"
            );
        }
        assert!(parse(name, words(&["-c", "3"])).is_none(), "{name} -c");
        assert!(parse(name, words(&["-n", "+2"])).is_none(), "{name} -n +2");
        let stdin = parse(name, words(&["-n", "3"])).ok_or("stdin is not admitted")?;
        assert!(reads_stdin(name, &stdin), "{name} with no file");
        let file = parse(name, words(&["-n", "3", "f"])).ok_or("file is not admitted")?;
        assert!(!reads_stdin(name, &file), "{name} with a file");
    }
    let from_start = parse("tail", words(&["+2", "f"])).ok_or("from_start is not admitted")?;
    assert!(defers("tail", &from_start), "tail +2");

    assert!(parse("sort", words(&["-r", "-k", "size"])).is_some());
    assert!(parse("sort", words(&["-n"])).is_none(), "sort -n");
    assert!(parse("sort", words(&["file.txt"])).is_none(), "sort FILE");
    assert!(parse("sort", words(&["--key="])).is_none(), "sort --key=");
    let list = vec![fshell_core::Val::List(vec![fshell_core::Val::Int(2)])];
    let sorted = parse("sort", list).ok_or("sorted is not admitted")?;
    assert!(!reads_stdin("sort", &sorted), "sort LIST");

    let uniq =
        parse("uniq", words(&["-cdi", "-f", "2", "in.txt"])).ok_or("uniq is not admitted")?;
    assert!(uniq.flag("count") && uniq.flag("ignore-case"));
    assert_eq!(
        (uniq.text("filter"), uniq.int("skip-fields")),
        (Some("repeated"), Some(2))
    );
    assert!(!reads_stdin("uniq", &uniq), "uniq FILE");
    assert!(parse("uniq", words(&["-x"])).is_none(), "uniq -x");

    assert!(parse("mkdir", words(&["-p", "a/b"])).is_some());
    assert!(
        parse("mkdir", words(&["-m", "755", "a"])).is_none(),
        "mkdir -m"
    );
    assert!(
        parse("mkdir", words(&[])).is_none(),
        "mkdir with no operand"
    );

    let cat = parse("cat", words(&["a", "-"])).ok_or("cat with - is not admitted")?;
    assert!(reads_stdin("cat", &cat), "cat a -");
    let cat = parse("cat", words(&["a"])).ok_or("cat FILE is not admitted")?;
    assert!(!reads_stdin("cat", &cat), "cat FILE");
    let cat = parse("cat", words(&[])).ok_or("bare cat is not admitted")?;
    assert!(reads_stdin("cat", &cat), "bare cat");
    assert!(parse("cat", words(&["-n", "a"])).is_none(), "cat -n");

    let diff = parse("diff", words(&["a", "b"])).ok_or("diff is not admitted")?;
    assert!(!defers("diff", &diff), "diff FILE FILE");
    let diff = parse("diff", words(&["-", "b"])).ok_or("diff - is not admitted")?;
    assert!(defers("diff", &diff), "diff - FILE");
    assert!(parse("diff", words(&["a"])).is_none(), "diff FILE");
    assert!(parse("diff", words(&["-u", "a", "b"])).is_none(), "diff -u");

    assert!(parse("env", words(&[])).is_some());
    assert!(
        parse("env", words(&["FOO=1", "cmd"])).is_none(),
        "env FOO=1 cmd"
    );

    for duration in ["2", "0.5", "50ms", "1m"] {
        assert!(
            parse("sleep", words(&[duration])).is_some(),
            "sleep {duration}"
        );
    }
    assert!(parse("sleep", words(&["1", "2"])).is_none(), "sleep 1 2");
    assert!(parse("sleep", words(&["soon"])).is_none(), "sleep soon");

    assert!(parse("touch", words(&["a", "b"])).is_some());
    assert!(parse("touch", words(&[])).is_none(), "bare touch");
    assert!(
        parse("touch", words(&["-d", "now", "a"])).is_none(),
        "touch -d"
    );

    assert!(parse("which", words(&["ls"])).is_some());
    assert!(parse("which", words(&["-a", "ls"])).is_none(), "which -a");

    let ps = parse("ps", words(&["-A", "-p", "1", "-p2"])).ok_or("ps is not admitted")?;
    assert!(ps.flag("all"));
    assert_eq!(ps.values("pid").len(), 2);
    for args in [&["aux"][..], &["-ef"], &["-o", "pid"]] {
        assert!(parse("ps", words(args)).is_none(), "ps {args:?}");
    }

    let du = parse("du", words(&["-sh", "--exclude", "target", "src"])).ok_or("du")?;
    assert_eq!(du.text("units"), Some("human"));
    for args in [&["--time", "src"][..], &["-H"], &["-d", "many"]] {
        assert!(parse("du", words(args)).is_none(), "du {args:?}");
    }

    assert!(parse("df", words(&["-hiT", "/"])).is_some());
    assert!(parse("df", words(&["-B1M"])).is_none(), "df -B1M");

    let git = parse("git", words(&["log", "-n", "3"])).ok_or("git log is not admitted")?;
    assert_eq!(
        git.subcommand().and_then(|log| log.int("max-count")),
        Some(3)
    );
    for args in [&[][..], &["push", "origin", "main"], &["status", "-s"]] {
        assert!(parse("git", words(args)).is_none(), "git {args:?}");
    }
    Ok(())
}

/// Navigation commands take a directory, or for `z` free-text keywords that
/// may start with `-`.
#[test]
fn navigation_builtins_take_directories_and_keywords() -> Result<(), &'static str> {
    use fshell_engine::command::Invocation;

    let env = registered_environment();
    let parse = |name: &str, args: &[&str]| {
        let args: Vec<fshell_core::Val> = args
            .iter()
            .map(|w| fshell_core::Val::String((*w).to_string()))
            .collect();
        env.command_spec(name).map(|spec| spec.parse(&args))
    };
    match parse("z", &["-foo", "/"]).ok_or("z has no specification")? {
        Ok(Invocation::Run(z)) => assert_eq!(z.rest().len(), 2),
        other => {
            return Err(if other.is_err() {
                "z -foo is an error"
            } else {
                "z help"
            });
        }
    }
    for args in [&["-"][..], &[], &["dir"]] {
        assert!(
            matches!(parse("cd", args), Some(Ok(Invocation::Run(_)))),
            "cd {args:?}"
        );
    }
    assert!(matches!(parse("cd", &["a", "b"]), Some(Err(_))), "cd a b");
    assert!(matches!(parse("popd", &["+1"]), Some(Err(_))), "popd +1");
    Ok(())
}

/// Options lead: after the first operand, a word starting with `-` is part of
/// a value or an alias expansion.
#[test]
fn definition_builtins_keep_dashed_words_as_values() -> Result<(), &'static str> {
    use fshell_engine::command::Invocation;

    let env = registered_environment();
    let rest = |name: &str, args: &[&str]| -> Result<usize, &'static str> {
        let args: Vec<fshell_core::Val> = args
            .iter()
            .map(|w| fshell_core::Val::String((*w).to_string()))
            .collect();
        match env
            .command_spec(name)
            .ok_or("no specification")?
            .parse(&args)
        {
            Ok(Invocation::Run(parsed)) => Ok(parsed.rest().len()),
            _ => Err("not admitted"),
        }
    };
    assert_eq!(rest("export", &["-U", "A=", "-v"])?, 2);
    assert_eq!(rest("alias", &["ll", "=", "ls", "-la"])?, 4);
    Ok(())
}
