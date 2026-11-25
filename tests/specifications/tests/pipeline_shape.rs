//! A pipeline names only fields its records can carry: the producer's declared
//! fields, followed through every stage, are checked before any stage runs,
//! and a producer never emits a field it does not declare.

use fshell_core::{Expr, Parser, Pipeline, Stmt, Val};
use fshell_engine::{EngineError, Env, collect_pipeline, shape};

const LS: &[&str] = &[
    "directory",
    "inode",
    "name",
    "depth",
    "type",
    "size",
    "last_modified",
    "permissions",
    "git_status",
    "is_executable",
    "is_symlink",
];

fn environment() -> Env {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    env
}

fn pipeline(source: &str) -> Pipeline {
    let stmts = Parser::new(source)
        .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
            source,
        )))
        .parse_statements()
        .expect("valid native pipeline");
    assert_eq!(stmts.len(), 1, "{source}");
    match stmts[0].unpack() {
        Stmt::Expr(expr) => match expr.unpack() {
            Expr::Pipeline(pipeline) => pipeline.clone(),
            other => unreachable!("{source} is not a pipeline: {other:?}"),
        },
        other => unreachable!("{source} is not an expression: {other:?}"),
    }
}

fn check(source: &str, env: &Env) -> Result<(), fshell_core::diagnostic::Diagnostic> {
    shape::check(&pipeline(source), env)
}

/// The report for `field`, unknown at `offset`: it names the fields the
/// records do carry and, for a near miss, offers the replacement.
fn unknown(
    source: &str,
    field: &str,
    help: Option<&str>,
    carried: &[&str],
    offset: usize,
    suggested: Option<&str>,
) -> fshell_core::diagnostic::Diagnostic {
    let file = std::sync::Arc::new(fshell_core::span::SourceFile::eval(source));
    let range = fshell_core::span::SpanRange::new(offset, field.len());
    let listed: Vec<String> = carried.iter().map(|field| format!("`{field}`")).collect();
    let mut diagnostic = EngineError::UnknownField {
        field: field.to_string(),
        help: help.unwrap_or_default().to_string(),
        span: Some(fshell_core::span::Span::new(
            std::sync::Arc::clone(&file),
            range,
        )),
    }
    .diagnostic()
    .with_note(format!("the records carry {}", listed.join(", ")));
    if let Some(suggested) = suggested {
        diagnostic = diagnostic.with_fix(fshell_core::diagnostic::Fix::new(
            format!("did you mean `{suggested}`?"),
            fshell_core::diagnostic::Applicability::MachineApplicable,
            vec![fshell_core::diagnostic::Edit {
                source: file,
                range,
                replacement: suggested.to_string(),
            }],
        ));
    }
    diagnostic
}

#[test]
fn a_stage_naming_an_undeclared_field_is_rejected_where_it_is_named() {
    let env = environment();
    assert_eq!(
        check("ls | map name sise", &env),
        Err(unknown(
            "ls | map name sise",
            "sise",
            None,
            LS,
            14,
            Some("size")
        ))
    );
    assert_eq!(
        check("ls | sort sise desc", &env),
        Err(unknown(
            "ls | sort sise desc",
            "sise",
            None,
            LS,
            10,
            Some("size")
        ))
    );
    assert_eq!(
        check("ls | filter sise > 1KB", &env),
        Err(unknown(
            "ls | filter sise > 1KB",
            "sise",
            None,
            LS,
            12,
            Some("size")
        ))
    );
}

#[test]
fn an_unquoted_word_in_a_filter_is_a_field_that_no_record_carries() {
    let env = environment();
    assert_eq!(
        check("ls | filter type == dir", &env),
        Err(unknown(
            "ls | filter type == dir",
            "dir",
            Some("to compare with the text itself, quote it: `\"dir\"`"),
            LS,
            20,
            None
        ))
    );
    assert_eq!(check("ls | filter type == \"dir\"", &env), Ok(()));
}

#[test]
fn a_name_bound_outside_the_record_is_not_a_field() {
    let env = environment();
    env.vars
        .write()
        .insert("kind".to_string(), Val::String("dir".to_string()));
    assert_eq!(check("ls | filter type == kind", &env), Ok(()));
}

#[test]
fn the_fields_follow_each_stage() {
    let env = environment();
    assert_eq!(
        check("ls | map name | sort size", &env),
        Err(unknown(
            "ls | map name | sort size",
            "size",
            None,
            &["name"],
            21,
            None
        ))
    );
    let fields = |source: &str| shape::output_fields(&pipeline(source), &env);
    assert_eq!(
        fields("ls | map name size | sort size desc | limit 3"),
        Some(vec!["name".to_string(), "size".to_string()])
    );
    assert_eq!(fields("ls | count"), None);
    assert_eq!(fields("ls | @json"), None);
}

#[test]
fn a_producer_whose_shape_is_open_is_not_checked() {
    let env = environment();
    // The utility, not the builtin, answers a subcommand the builtin does not.
    assert_eq!(check("git commit | map anything", &env), Ok(()));
    // A word that only running something could produce leaves the shape open.
    assert_eq!(check("git $(echo status) | map anything", &env), Ok(()));
    // A function shadowing a builtin emits whatever it emits.
    env.fns.write().insert("ls".into(), Default::default());
    assert_eq!(check("ls | map anything", &env), Ok(()));
}

#[test]
fn a_bound_variable_chooses_the_producer_s_shape() {
    let env = environment();
    env.vars
        .write()
        .insert("sub".to_string(), Val::String("branch".to_string()));
    assert_eq!(check("git $sub | map name ahead", &env), Ok(()));
    assert!(matches!(
        check("git $sub | map path", &env),
        Err(error)
            if error.code() == fshell_core::diagnostic::ErrorCode::UnknownField
                && error.message().contains("`path`")
    ));
}

#[tokio::test]
async fn a_rejected_pipeline_runs_no_stage() {
    let env = environment();
    let error = collect_pipeline(&pipeline("ls | map name sise"), &env)
        .await
        .expect_err("the pipeline is rejected");
    assert_eq!(
        error.code(),
        fshell_core::diagnostic::ErrorCode::UnknownField,
        "{error:?}"
    );
    assert!(error.message().contains("`sise`"), "{error:?}");
}

/// Every record a producer emits holds only fields its schema declares, so
/// the check never rejects a field a record really carries.
#[tokio::test]
async fn every_producer_emits_only_the_fields_it_declares() {
    let env = environment();
    for source in [
        "ls -a",
        "ls -l",
        "ps",
        "du -d 1",
        "df",
        "doctor",
        "files",
        "git status",
        "git branch",
        "git head",
        "git log 3",
    ] {
        let pipeline = pipeline(source);
        let declared = shape::output_fields(&pipeline, &env)
            .unwrap_or_else(|| unreachable!("{source} declares its fields"));
        let records = collect_pipeline(&pipeline, &env)
            .await
            .unwrap_or_else(|error| unreachable!("{source} failed: {error:?}"));
        for record in records {
            let Val::Map(map) = &record else {
                unreachable!("{source} emitted a non-record: {record:?}");
            };
            for key in map.keys() {
                assert!(
                    declared.iter().any(|field| field == key.as_str()),
                    "{source} emitted `{key}`, which it does not declare: {declared:?}"
                );
            }
        }
    }
}

/// A display writes each field of the records a pipeline emits the way the
/// producer's declared kind says, so the fields and their kinds come from the
/// same declaration the shape check reads.
#[test]
fn a_producer_hands_a_display_the_kinds_of_its_fields() {
    let env = environment();
    let kinds = |source: &str| -> Option<Vec<(&'static str, fshell_engine::Kind)>> {
        shape::producer_fields(&pipeline(source), &env).map(|fields| {
            fields
                .iter()
                .map(|field| (field.name, field.kind))
                .collect()
        })
    };

    let ls = kinds("ls -a").expect("ls declares its fields");
    assert!(ls.contains(&("size", fshell_engine::Kind::Bytes)), "{ls:?}");
    assert!(
        ls.contains(&("last_modified", fshell_engine::Kind::DateTime)),
        "{ls:?}"
    );
    assert!(
        ls.contains(&("is_symlink", fshell_engine::Kind::Bool)),
        "{ls:?}"
    );

    let ps = kinds("ps | sort cpu desc | limit 5").expect("ps declares its fields");
    assert!(
        ps.contains(&("rss", fshell_engine::Kind::Kibibytes)),
        "{ps:?}"
    );
    assert!(
        ps.contains(&("cpu", fshell_engine::Kind::Percent)),
        "{ps:?}"
    );
    assert!(ps.contains(&("pid", fshell_engine::Kind::Count)), "{ps:?}");

    let df = kinds("df").expect("df declares its fields");
    assert!(
        df.contains(&("use_percent", fshell_engine::Kind::CapacityPercent)),
        "{df:?}"
    );
    assert!(
        df.contains(&("inode_percent", fshell_engine::Kind::CapacityPercent)),
        "{df:?}"
    );

    // The words choose the subcommand, and with it the fields.
    let status = kinds("git status").expect("git status declares its fields");
    assert!(
        status.contains(&("path", fshell_engine::Kind::Path)),
        "{status:?}"
    );
    let log = kinds("git log 3").expect("git log declares its fields");
    assert!(
        log.contains(&("time", fshell_engine::Kind::DateTime)),
        "{log:?}"
    );

    // Nothing declares the fields of a reader, a utility that answers, or a
    // word only running something could produce.
    assert_eq!(kinds("cat | map anything"), None);
    assert_eq!(kinds("git commit"), None);
    assert_eq!(kinds("git $(echo status)"), None);
    let shadowed = environment();
    shadowed.fns.write().insert("ls".into(), Default::default());
    assert_eq!(
        shape::producer_fields(&pipeline("ls"), &shadowed).map(<[fshell_engine::Field]>::len),
        None
    );
}
