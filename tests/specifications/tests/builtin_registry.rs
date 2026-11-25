//! Effective builtin contracts come from the runtime registry, not keyword names.

use fshell_builtins::help::HelpCategory;
use fshell_core::ast::{Expr, PipelineStage, SerializationFormat, StageKeyword, Stmt};
use fshell_engine::command::CommandSpec;
use fshell_engine::{BuiltinHandler, Env, InputPreference};
use std::sync::Arc;

fn registered_environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

#[test]
fn grep_passes_both_representations_through_while_record_queries_retain_records() {
    let env = registered_environment();
    assert!(env.get_builtin("grep").is_some());
    let grep = env
        .builtin_contract("grep")
        .expect("grep has a specification");
    assert_eq!(grep.input, InputPreference::Either);
    assert!(grep.query);
    for name in ["ff", "ls", "pwd", "echo"] {
        assert!(
            env.get_builtin(name).is_some(),
            "missing registered query {name}"
        );
        let contract = env.builtin_contract(name).expect("a specified query");
        assert_eq!(contract.input, InputPreference::Records, "{name}");
        assert!(contract.query, "{name}");
    }
}

/// A command's contract is its specification's: a handler registered
/// without one under the same name has none, and reads records.
#[test]
fn handler_replacement_does_not_inherit_the_previous_contract() {
    let env = registered_environment();
    let replacement: BuiltinHandler = Arc::new(|_, _, _, _, _| Ok(()));
    env.register_builtin("grep", replacement);
    assert!(env.builtin_contract("grep").is_none());
    assert_eq!(
        env.command_input_preference("grep"),
        InputPreference::Records
    );
}

#[test]
fn alias_function_and_disabled_builtin_each_shadow_the_contract() {
    let env = registered_environment();
    let is_query = |env: &Env| env.builtin_contract("grep").is_some_and(|c| c.query);
    env.register_alias("grep", "echo alias");
    assert!(!is_query(&env));
    assert_eq!(
        env.command_input_preference("grep"),
        InputPreference::Records
    );
    env.remove_alias("grep");
    assert!(is_query(&env));
    env.fns.write().insert("grep".into(), Default::default());
    assert!(!is_query(&env));
    env.fns.write().remove("grep");
    assert!(is_query(&env));
    env.options.write().disabled_builtins.push("grep".into());
    assert!(!is_query(&env));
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
        let contract = env.builtin_contract(name).expect("a specified producer");
        assert!(contract.query, "{name} answers with records");
        let schema = contract.schema.expect("the builtin declares its fields");
        let fields = schema(&words).expect("the words fix the fields");
        assert!(
            fields.iter().any(|declared| declared.name == field),
            "{name} does not offer {field}: {fields:?}"
        );
    }

    // A subcommand-specific producer resolves its fields from the words given,
    // and leaves a subcommand it does not answer to the utility.
    let git = env
        .builtin_contract("git")
        .and_then(|contract| contract.schema)
        .expect("git declares per-subcommand fields");
    let branch = git(&[word("branch")]).expect("git branch has fields");
    let names: Vec<&str> = branch.iter().map(|field| field.name).collect();
    assert!(names.contains(&"ahead"), "{names:?}");
    assert!(!names.contains(&"path"), "{names:?}");
    assert_eq!(git(&[word("commit")]), None);

    // A command whose output is not a fixed record set declares nothing.
    assert!(
        env.builtin_contract("grep")
            .and_then(|contract| contract.schema)
            .is_none()
    );
}

#[test]
fn the_sandbox_commands_are_registered() {
    let env = registered_environment();
    for name in ["sandbox", "unsafe"] {
        assert!(env.get_async_builtin(name).is_some(), "{name}");
    }
}

/// A topic documents what no command does: a command is documented by its
/// specification, so a topic of the same name could never be reached, and a
/// `Pipeline` topic must be a stage the parser builds.
#[test]
fn no_help_topic_shadows_a_command_and_every_pipeline_topic_is_a_stage() {
    let env = registered_environment();
    let commands: Vec<String> = env.get_all_builtins();
    for topic in fshell_builtins::help::help_topics() {
        assert!(
            !commands.iter().any(|registered| registered == topic.name),
            "help topic `{}` shares its name with a registered command",
            topic.name
        );
        if topic.category == HelpCategory::Pipeline {
            assert!(
                is_pipeline_stage(topic.name),
                "help topic `{}` is not a pipeline stage",
                topic.name
            );
        }
        for related in topic.related {
            assert!(
                fshell_builtins::help::find(&env, related).is_some(),
                "help topic `{}` points at `{related}`, which documents nothing",
                topic.name
            );
        }
    }
}

/// Programs on PATH the examples are about, rather than shell commands:
/// `ff` feeds `xargs`, and `hook` prints the `date`.
const EXTERNAL_UTILITIES: &[&str] = &["xargs", "date"];

/// Every example in help is a command line the native parser accepts, and
/// every command it calls exists: a registered command, a function or variable
/// the topic's examples bind, or one of the utilities the examples are about.
/// A bare word never opens a list or record literal, which only a
/// parenthesised expression carries.
#[test]
fn every_help_example_parses_and_calls_a_command_that_exists() {
    use fshell_core::ast::{QuoteKind, StringPart};
    use fshell_core::visit::{self, Visit};

    #[derive(Default)]
    struct Calls {
        called: Vec<String>,
        bound: Vec<String>,
        open_literals: Vec<String>,
    }
    impl Visit for Calls {
        fn visit_stmt(&mut self, stmt: &Stmt) {
            if let Stmt::FnDef { name, .. } | Stmt::Let { name, .. } = stmt {
                self.bound.push(name.clone());
            }
            visit::walk_stmt(self, stmt);
        }

        fn visit_stage(&mut self, stage: &PipelineStage) {
            if let PipelineStage::CommandCall { name, args, .. } = stage {
                self.called.push(name.clone());
                for arg in args {
                    if let Expr::String(parts) = arg.unpack()
                        && let [
                            StringPart::Lit {
                                text,
                                quote: QuoteKind::Unquoted,
                            },
                        ] = parts.as_slice()
                        && ((text.starts_with('[') && !text.contains(']'))
                            || (text.starts_with('{') && !text.contains('}')))
                    {
                        self.open_literals.push(text.clone());
                    }
                }
            }
            visit::walk_stage(self, stage);
        }
    }

    fn collect(spec: &'static CommandSpec, into: &mut Vec<(String, &'static str)>) {
        for example in spec.examples {
            into.push((spec.name.to_string(), example.input));
        }
        for sub in spec.signature.subcommands {
            collect(sub, into);
        }
    }

    let env = registered_environment();
    let mut examples: Vec<(String, &'static str)> = Vec::new();
    for spec in env.command_specs() {
        collect(spec, &mut examples);
    }
    for topic in fshell_builtins::help::help_topics() {
        for example in topic.examples {
            examples.push((topic.name.to_string(), example.input));
        }
    }
    assert!(!examples.is_empty());
    examples.sort();
    examples.dedup();

    let mut problems = Vec::new();
    let mut parsed: Vec<(String, &str, Calls)> = Vec::new();
    for (owner, input) in examples {
        match fshell_core::Parser::new(input).parse_statements() {
            Ok(statements) => {
                let mut calls = Calls::default();
                visit::walk_stmts(&mut calls, &statements);
                parsed.push((owner, input, calls));
            }
            Err(error) => problems.push(format!("{owner}: `{input}` does not parse: {error:?}")),
        }
    }
    for (owner, input, calls) in &parsed {
        let bound_by_owner: Vec<&String> = parsed
            .iter()
            .filter(|(other, _, _)| other == owner)
            .flat_map(|(_, _, other)| &other.bound)
            .collect();
        for name in &calls.called {
            let known = env.command_spec(name).is_some()
                || env.get_builtin(name).is_some()
                || env.get_async_builtin(name).is_some()
                || bound_by_owner.contains(&name)
                || EXTERNAL_UTILITIES.contains(&name.as_str());
            if !known {
                problems.push(format!(
                    "{owner}: `{input}` calls `{name}`, which is not a command"
                ));
            }
        }
        for word in &calls.open_literals {
            problems.push(format!(
                "{owner}: `{input}` opens a literal with the bare word `{word}`; write it in parentheses"
            ));
        }
    }
    problems.sort();
    problems.dedup();
    assert_eq!(problems, Vec::<String>::new());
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

#[test]
fn every_stage_keyword_and_format_parses_to_a_stage_of_its_own() {
    for stage in StageKeyword::ALL {
        assert!(
            is_pipeline_stage(stage.name()),
            "`{}` is not a pipeline stage",
            stage.name()
        );
        assert_eq!(StageKeyword::from_name(stage.name()), Some(*stage));
    }
    for format in SerializationFormat::ALL {
        assert!(
            is_pipeline_stage(&format!("@{}", format.name())),
            "`@{}` is not a pipeline stage",
            format.name()
        );
        assert_eq!(SerializationFormat::from_name(format.name()), Some(*format));
    }
    assert_eq!(StageKeyword::from_name("grep"), None);
    assert_eq!(SerializationFormat::from_name("xml"), None);
}

/// The language reference lists the reserved words the parser and the editor
/// share, so a word added to one without the other is a defect.
#[test]
fn the_language_reference_lists_the_reserved_words_of_the_language() {
    let document = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/LANGUAGE.md"),
    )
    .expect("the language reference");
    let listed = |heading: &str| -> Vec<String> {
        let mut lines = document.lines().skip_while(|line| *line != heading);
        lines.next().expect("the heading is in the reference");
        lines
            .skip_while(|line| !line.starts_with("```"))
            .skip(1)
            .take_while(|line| !line.starts_with("```"))
            .flat_map(str::split_whitespace)
            .map(str::to_string)
            .collect()
    };
    assert_eq!(
        listed("reserved statement keywords:"),
        fshell_core::STATEMENT_KEYWORDS
    );
    assert_eq!(
        listed("reserved pipeline keywords:"),
        StageKeyword::ALL
            .iter()
            .map(|stage| stage.name())
            .collect::<Vec<_>>()
    );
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
