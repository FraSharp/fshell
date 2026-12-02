// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Exact IR for every native statement, pipeline stage and redirection.

use std::sync::Arc;

use fshell_core::{
    BinOp, IntRange, Param, Parser, QuoteKind, SourceFile, TimeUnit, TypeConstraint, Val,
};
use fshell_ir::{
    Argument, Catch, Command, Condition, Descriptor, DupDirection, Expr, FileMode, ForIter,
    LiteralPattern, MatchArm, MatchField, MatchPattern, OnHandler, Pipeline, Program, Redir,
    RedirKind, SimpleCommand, Stage, StageOp, Stmt, Word, WordPart,
};

use super::support::{Lowered, assert_statement};

#[test]
fn assignments_and_declarations_lower_exactly() {
    assert_statement("local x: Int = 1", |lowered, span| Stmt::Local {
        name: "x".to_string(),
        ty: Some(fshell_core::TypeConstraint::Primitive("Int".to_string())),
        value: Some(Expr::Value(Val::Int(1), lowered.span("1"))),
        span: span.clone(),
    });
    assert_statement("let x: Int = 1", |lowered, span| Stmt::Let {
        name: "x".to_string(),
        ty: Some(fshell_core::TypeConstraint::Primitive("Int".to_string())),
        value: Expr::Value(Val::Int(1), lowered.span("1")),
        span: span.clone(),
    });
    assert_statement("x = 1", |lowered, span| Stmt::Assign {
        name: "x".to_string(),
        value: Expr::Value(Val::Int(1), lowered.span("1")),
        span: span.clone(),
    });
    assert_statement("x += 2", |lowered, span| Stmt::Assign {
        name: "x".to_string(),
        value: Expr::Binary {
            op: BinOp::Add,
            lhs: Box::new(Expr::Var {
                name: "x".to_string(),
                span: span.clone(),
            }),
            rhs: Box::new(Expr::Value(Val::Int(2), lowered.span("2"))),
            span: span.clone(),
        },
        span: span.clone(),
    });
}

#[test]
fn functions_and_match_lower_exactly() {
    let source = "fn f(a: Int) -> Int { return a }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let returned = lowered.pipeline_at("a", lowered.span_last("a"));
    assert_eq!(
        lowered.program.items[0],
        Stmt::FnDef {
            name: "f".to_string(),
            params: vec![Param {
                name: "a".to_string(),
                constraint: TypeConstraint::Primitive("Int".to_string()),
            }],
            ret_type: Some("Int".to_string()),
            body: Box::new(Stmt::Group {
                body: vec![Stmt::Return(
                    Some(Expr::Pipeline(returned)),
                    lowered.span("return a"),
                )],
                span: span.clone(),
            }),
            redirects: Vec::new(),
            span,
        }
    );

    let source = "match $x { 1 => { echo one }, _ => { echo other } }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::Match {
            subject: Expr::Var {
                name: "x".to_string(),
                span: span.clone(),
            },
            arms: vec![
                MatchArm {
                    pattern: MatchPattern::Literal {
                        literal: LiteralPattern::Int(1, span.clone()),
                        span: span.clone(),
                    },
                    body: vec![Stmt::Expr(
                        Expr::Pipeline(lowered.with_arg(
                            lowered.pipeline("echo one", "echo"),
                            "echo one",
                            "one",
                        )),
                        lowered.span("echo one"),
                    )],
                    span: span.clone(),
                },
                MatchArm {
                    pattern: MatchPattern::Wildcard(span.clone()),
                    body: vec![Stmt::Expr(
                        Expr::Pipeline(lowered.with_arg(
                            lowered.pipeline("echo other", "echo"),
                            "echo other",
                            "other",
                        )),
                        lowered.span("echo other"),
                    )],
                    span: span.clone(),
                },
            ],
            span,
        }
    );
}

#[test]
fn try_catch_and_capability_blocks_lower_exactly() {
    let source = "try { echo hi } catch e { echo $e } finally { echo done }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let catch_variable = lowered.with_expr_arg(
        lowered.pipeline("echo $e", "echo"),
        Expr::Var {
            name: "e".to_string(),
            span: lowered.span("echo $e"),
        },
    );
    assert_eq!(
        lowered.program.items[0],
        Stmt::Try {
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            catch: Some(Catch {
                var: "e".to_string(),
                status: false,
                body: vec![Stmt::Expr(
                    Expr::Pipeline(catch_variable),
                    lowered.span("echo $e"),
                )],
                span: span.clone(),
            }),
            finally_body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo done", "echo"),
                    "echo done",
                    "done",
                )),
                lowered.span("echo done"),
            )],
            span,
        }
    );

    let source = "with caps(fs.read) { echo hi }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let capability_span = lowered.span("fs.read");
    assert_eq!(
        lowered.program.items[0],
        Stmt::WithCaps {
            caps: vec![Expr::Member {
                expr: Box::new(Expr::Ident {
                    name: "fs".to_string(),
                    span: capability_span.clone(),
                }),
                member: "read".to_string(),
                span: capability_span,
            }],
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            span,
        }
    );
}

#[test]
fn reactive_and_periodic_statements_lower_exactly() {
    let source = "$= live = ls";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let mut pipeline = lowered.pipeline("ls", "ls");
    pipeline.span = span.clone();
    assert_eq!(
        lowered.program.items[0],
        Stmt::ReactiveCell {
            name: "live".to_string(),
            pipeline,
            span,
        }
    );

    let source = "$= disk = every 10s { echo hi }";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::ReactiveCellEvery {
            name: "disk".to_string(),
            duration: 10,
            unit: TimeUnit::Second,
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            span: lowered.span(source),
        }
    );

    let source = "every 5s { echo hi }";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::Every {
            duration: 5,
            unit: TimeUnit::Second,
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            span: lowered.span(source),
        }
    );

    for (source, unit) in [
        ("every 1m { echo hi }", TimeUnit::Minute),
        ("every 1h { echo hi }", TimeUnit::Hour),
    ] {
        let lowered = Lowered::new(source);
        assert_eq!(
            lowered.program.items[0],
            Stmt::Every {
                duration: 1,
                unit,
                body: vec![Stmt::Expr(
                    Expr::Pipeline(lowered.with_arg(
                        lowered.pipeline("echo hi", "echo"),
                        "echo hi",
                        "hi",
                    )),
                    lowered.span("echo hi"),
                )],
                span: lowered.span(source),
            }
        );
    }
}

#[test]
fn source_unsafe_and_posix_blocks_lower_exactly() {
    let source = "source foo";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::Source {
            path: Expr::Ident {
                name: "foo".to_string(),
                span: span.clone(),
            },
            bash: false,
            span: span.clone(),
        }
    );

    let source = "source --bash foo";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::Source {
            path: Expr::Ident {
                name: "foo".to_string(),
                span: span.clone(),
            },
            bash: true,
            span: span.clone(),
        }
    );

    let source = "unsafe { echo hi }";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::Unsafe {
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            span: lowered.span(source),
        }
    );

    let source = "sh { echo hi }";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::PosixBlock {
            source: " echo hi ".to_string(),
            span: lowered.span(source),
        }
    );
}

#[test]
fn loops_and_control_flow_lower_exactly() {
    let source = "while true { echo hi }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::While {
            cond: Condition::Value(Expr::Value(Val::Bool(true), span.clone())),
            body: vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )],
            span,
        }
    );

    let source = "for i in [1, 2] { echo $i }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let body_argument = lowered.with_expr_arg(
        lowered.pipeline("echo $i", "echo"),
        Expr::Var {
            name: "i".to_string(),
            span: lowered.span("echo $i"),
        },
    );
    assert_eq!(
        lowered.program.items[0],
        Stmt::For {
            var: "i".to_string(),
            iter: ForIter::Expr(Expr::List {
                elements: vec![
                    Expr::Value(Val::Int(1), lowered.span("1")),
                    Expr::Value(Val::Int(2), lowered.span("2")),
                ],
                span: span.clone(),
            }),
            body: vec![Stmt::Expr(
                Expr::Pipeline(body_argument),
                lowered.span("echo $i"),
            )],
            span,
        }
    );

    let source = "for i in {1..3} { echo $i }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let body_argument = lowered.with_expr_arg(
        lowered.pipeline("echo $i", "echo"),
        Expr::Var {
            name: "i".to_string(),
            span: lowered.span("echo $i"),
        },
    );
    assert_eq!(
        lowered.program.items[0],
        Stmt::For {
            var: "i".to_string(),
            iter: ForIter::Expr(Expr::Range {
                range: IntRange::new(1, 3, 1).expect("a valid range"),
                span: span.clone(),
            }),
            body: vec![Stmt::Expr(
                Expr::Pipeline(body_argument),
                lowered.span("echo $i"),
            )],
            span,
        }
    );

    assert_statement("break", |_, span| Stmt::Break {
        count: None,
        span: span.clone(),
    });
    assert_statement("continue", |_, span| Stmt::Continue {
        count: None,
        span: span.clone(),
    });
    assert_statement("return 1", |lowered, span| {
        Stmt::Return(
            Some(Expr::Value(Val::Int(1), lowered.span("1"))),
            span.clone(),
        )
    });
    assert_statement("exit 1", |lowered, span| Stmt::Exit {
        code: Some(Expr::Value(Val::Int(1), lowered.span("1"))),
        span: span.clone(),
    });
}

#[test]
fn background_and_status_chains_lower_exactly() {
    let source = "echo hi &";
    let lowered = Lowered::new(source);
    let span = lowered.span("echo hi");
    assert_eq!(
        lowered.program.items[0],
        Stmt::Background(
            Box::new(Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                span.clone(),
            )),
            span,
        )
    );

    let source = "echo a && echo b";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::AndOr {
            first: Box::new(Stmt::Expr(
                Expr::Pipeline(
                    lowered.with_arg(lowered.pipeline("echo a", "echo"), "echo a", "a",)
                ),
                lowered.span("echo a"),
            )),
            rest: vec![fshell_ir::AndOr {
                op: fshell_ir::AndOrOp::And,
                stmt: Box::new(Stmt::Expr(
                    Expr::Pipeline(lowered.with_arg(
                        lowered.pipeline("echo b", "echo"),
                        "echo b",
                        "b",
                    )),
                    lowered.span("echo b"),
                )),
            }],
            span: lowered.span(source),
        }
    );

    let source = "echo a || echo b";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::AndOr {
            first: Box::new(Stmt::Expr(
                Expr::Pipeline(
                    lowered.with_arg(lowered.pipeline("echo a", "echo"), "echo a", "a",)
                ),
                lowered.span("echo a"),
            )),
            rest: vec![fshell_ir::AndOr {
                op: fshell_ir::AndOrOp::Or,
                stmt: Box::new(Stmt::Expr(
                    Expr::Pipeline(lowered.with_arg(
                        lowered.pipeline("echo b", "echo"),
                        "echo b",
                        "b",
                    )),
                    lowered.span("echo b"),
                )),
            }],
            span: lowered.span(source),
        }
    );

    let lowered = Lowered::new("# a comment");
    assert!(lowered.program.items.is_empty());
}

#[test]
fn signal_handlers_lower_exactly() {
    let source = "on SIGINT { echo hi }";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::On {
            signal: "SIGINT".to_string(),
            handler: OnHandler::Block(vec![Stmt::Expr(
                Expr::Pipeline(lowered.with_arg(
                    lowered.pipeline("echo hi", "echo"),
                    "echo hi",
                    "hi",
                )),
                lowered.span("echo hi"),
            )]),
            span: lowered.span(source),
        }
    );

    let source = "on SIGINT handler";
    let lowered = Lowered::new(source);
    assert_eq!(
        lowered.program.items[0],
        Stmt::On {
            signal: "SIGINT".to_string(),
            handler: OnHandler::FunctionName("handler".to_string()),
            span: lowered.span(source),
        }
    );
}

#[test]
fn native_pipeline_stage_keywords_lower_exactly() {
    let source =
        "ls | filter x > 1 | map x | sort x desc | mark y | count | limit 2 | @json | traverse e";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let filter_span = lowered.span("x > 1");
    let condition = Expr::Binary {
        op: BinOp::Gt,
        lhs: Box::new(Expr::Ident {
            name: "x".to_string(),
            span: lowered.span("x"),
        }),
        rhs: Box::new(Expr::Value(Val::Int(1), filter_span.clone())),
        span: filter_span.clone(),
    };
    let map_span = lowered.span_after("map ", "x");
    let sort_span = lowered.span_last("x");
    let stages = vec![
        lowered.pipeline("ls", "ls").stages.remove(0),
        lowered.stage(StageOp::Filter { condition }, filter_span),
        lowered.stage(
            StageOp::Map {
                projections: vec![Expr::Ident {
                    name: "x".to_string(),
                    span: map_span.clone(),
                }],
            },
            map_span,
        ),
        lowered.stage(
            StageOp::Sort {
                column: "x".to_string(),
                descending: true,
                span: sort_span.clone(),
            },
            sort_span,
        ),
        lowered.stage(
            StageOp::Mark {
                pattern: Expr::Word(lowered.word_at("y", QuoteKind::Unquoted, span.clone())),
            },
            span.clone(),
        ),
        lowered.stage(StageOp::Count, span.clone()),
        lowered.stage(
            StageOp::Limit {
                amount: Expr::Value(Val::Int(2), span.clone()),
            },
            span.clone(),
        ),
        lowered.stage(
            StageOp::Boundary {
                format: fshell_core::SerializationFormat::Json,
            },
            span.clone(),
        ),
        lowered.stage(
            StageOp::Traverse {
                edge_label: Expr::Ident {
                    name: "e".to_string(),
                    span: span.clone(),
                },
            },
            span.clone(),
        ),
    ];
    assert_eq!(
        lowered.program.items[0],
        Stmt::Expr(
            Expr::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages,
                span,
            }),
            lowered.span(source),
        )
    );
}

#[test]
fn native_redirections_lower_exactly() {
    let source = "echo hi > out 2>> err < in 2>&1 2>&- <<< text &> all";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let command_span = lowered.span("echo hi");
    let path = |name: &str, mode| RedirKind::File {
        path: Expr::Ident {
            name: name.to_string(),
            span: span.clone(),
        },
        mode,
    };
    let redirects = vec![
        Redir::without_source(
            None,
            path("out", FileMode::Write),
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            Some(2),
            path("err", FileMode::Append),
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            None,
            path("in", FileMode::Read),
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            Some(2),
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Fd(1),
            },
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            Some(2),
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Close,
            },
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            None,
            RedirKind::HereString(Expr::Ident {
                name: "text".to_string(),
                span: span.clone(),
            }),
            "the native parser records no span for a redirection",
        ),
        Redir::without_source(
            None,
            RedirKind::Both {
                path: Expr::Ident {
                    name: "all".to_string(),
                    span: span.clone(),
                },
                append: false,
            },
            "the native parser records no span for a redirection",
        ),
    ];
    let command = SimpleCommand {
        assignments: Vec::new(),
        name: Some(lowered.word_at("echo", QuoteKind::Unquoted, command_span.clone())),
        args: vec![Argument::Word(Expr::Word(lowered.word_at(
            "hi",
            QuoteKind::Unquoted,
            command_span.clone(),
        )))],
        span: command_span.clone(),
    };
    assert_eq!(
        lowered.program.items[0],
        Stmt::Expr(
            Expr::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages: vec![Stage {
                    command: Some(Command::Simple(command)),
                    redirects,
                    span: command_span,
                }],
                span: span.clone(),
            }),
            span,
        )
    );
}

#[test]
fn command_environment_assignments_lower_exactly() {
    let source = "FOO=bar echo hi";
    let lowered = Lowered::new(source);
    let command_span = lowered.span("echo hi");
    let command = SimpleCommand {
        assignments: vec![fshell_ir::Assignment {
            target: fshell_ir::AssignmentTarget::Variable("FOO".to_string()),
            append: false,
            value: fshell_ir::AssignValue::Scalar(lowered.word_at(
                "bar",
                QuoteKind::Unquoted,
                command_span.clone(),
            )),
            span: command_span.clone(),
        }],
        name: Some(lowered.word_at("echo", QuoteKind::Unquoted, command_span.clone())),
        args: vec![Argument::Word(Expr::Word(lowered.word_at(
            "hi",
            QuoteKind::Unquoted,
            command_span.clone(),
        )))],
        span: command_span.clone(),
    };
    assert_eq!(
        lowered.program.items[0],
        Stmt::Expr(
            Expr::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages: vec![Stage {
                    command: Some(Command::Simple(command)),
                    redirects: Vec::new(),
                    span: command_span,
                }],
                span: lowered.span(source),
            }),
            lowered.span(source),
        )
    );
}

#[test]
fn native_match_patterns_lower_exactly() {
    let source = "match $item { {type: \"file\", name: n, ..} => 1 }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let [Stmt::Match { arms, .. }] = lowered.program.items.as_slice() else {
        unreachable!("the source lowers to a match");
    };
    assert_eq!(
        arms[0].pattern,
        MatchPattern::Map {
            fields: vec![
                MatchField {
                    name: "type".to_string(),
                    span: span.clone(),
                    pattern: MatchPattern::Literal {
                        literal: LiteralPattern::String("file".to_string(), span.clone()),
                        span: span.clone(),
                    },
                },
                MatchField {
                    name: "name".to_string(),
                    span: span.clone(),
                    pattern: MatchPattern::Bind {
                        name: "n".to_string(),
                        span: span.clone(),
                    },
                },
            ],
            rest: true,
            span: span.clone(),
        }
    );

    let source = "match $x { null => 0, true => 1, 1.5 => 2, \"s\" => 3, _ => 4 }";
    let lowered = Lowered::new(source);
    let span = lowered.span(source);
    let [Stmt::Match { arms, .. }] = lowered.program.items.as_slice() else {
        unreachable!("the source lowers to a match");
    };
    let literals: Vec<&MatchPattern> = arms.iter().map(|arm| &arm.pattern).take(4).collect();
    assert_eq!(
        literals,
        vec![
            &MatchPattern::Literal {
                literal: LiteralPattern::Null(span.clone()),
                span: span.clone(),
            },
            &MatchPattern::Literal {
                literal: LiteralPattern::Bool(true, span.clone()),
                span: span.clone(),
            },
            &MatchPattern::Literal {
                literal: LiteralPattern::Float(1.5, span.clone()),
                span: span.clone(),
            },
            &MatchPattern::Literal {
                literal: LiteralPattern::String("s".to_string(), span.clone()),
                span: span.clone(),
            },
        ]
    );
    assert_eq!(arms[4].pattern, MatchPattern::Wildcard(span));
}

#[test]
fn mixed_status_chains_flatten_left_to_right() {
    let source = "echo a && echo b || echo c";
    let lowered = Lowered::new(source);
    let Stmt::AndOr { first, rest, span } = &lowered.program.items[0] else {
        unreachable!("the source lowers to an and-or chain");
    };
    assert_eq!(*span, lowered.span(source));
    assert!(matches!(
        first.as_ref(),
        Stmt::Expr(
            Expr::Pipeline(Pipeline { stages, .. }),
            _
        ) if stages[0].span == lowered.span("echo a")
    ));
    assert_eq!(rest.len(), 2);
    assert_eq!(rest[0].op, fshell_ir::AndOrOp::And);
    assert_eq!(rest[1].op, fshell_ir::AndOrOp::Or);
    assert!(matches!(
        rest[0].stmt.as_ref(),
        Stmt::Expr(Expr::Pipeline(Pipeline { stages, .. }), _)
            if stages[0].span == lowered.span("echo b")
    ));
    assert!(matches!(
        rest[1].stmt.as_ref(),
        Stmt::Expr(Expr::Pipeline(Pipeline { stages, .. }), _)
            if stages[0].span == lowered.span("echo c")
    ));
}

#[test]
fn corpus_parses_and_round_trips() {
    assert!(
        super::corpus::CORPUS.len() >= 50,
        "the representative corpus is large enough"
    );
    for (index, script) in super::corpus::CORPUS.iter().enumerate() {
        let source = Arc::new(SourceFile::eval(*script));
        let statements = Parser::new(script)
            .with_source(source.clone())
            .parse_statements()
            .unwrap_or_else(|error| unreachable!("corpus[{index}] parses: {error}: {script:?}"));
        let program = fshell_ir::lower::program(&statements);
        assert_eq!(program.source.source_text(), *script, "corpus[{index}]");
        let encoded = serde_json::to_string(&program).expect("the lowered program serializes");
        let decoded: Program =
            serde_json::from_str(&encoded).expect("the lowered program deserializes");
        assert_eq!(decoded, program, "corpus[{index}]");
    }
}

#[test]
fn heredocs_lower_both_quoted_and_expanding_bodies() {
    let source = "cat <<'EOF'\nhi\nEOF";
    let lowered = Lowered::new(source);
    let header = lowered.span("cat <<'EOF'");
    let delimiter = lowered.word_at("EOF", QuoteKind::Single, header.clone());
    let content = lowered.word_at("hi\n", QuoteKind::Single, header.clone());
    let command_span = lowered.span("cat");
    assert_eq!(
        lowered.program.items[0],
        Stmt::Expr(
            Expr::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages: vec![Stage {
                    command: Some(Command::Simple(SimpleCommand {
                        assignments: Vec::new(),
                        name: Some(lowered.word_at(
                            "cat",
                            QuoteKind::Unquoted,
                            command_span.clone()
                        )),
                        args: Vec::new(),
                        span: command_span.clone(),
                    })),
                    redirects: vec![Redir::without_source(
                        None,
                        RedirKind::Heredoc {
                            delimiter,
                            content,
                            strip_tabs: false,
                            quoted: true,
                        },
                        "the native parser records no span for a redirection",
                    )],
                    span: command_span,
                }],
                span: header.clone(),
            }),
            header,
        )
    );

    let source = "cat <<EOF\nhi $x\nEOF";
    let lowered = Lowered::new(source);
    let header = lowered.span("cat <<EOF");
    let content = Word::new(
        vec![
            WordPart::Lit {
                text: "hi ".to_string(),
                quote: QuoteKind::Double,
            },
            WordPart::Expr {
                expr: Box::new(Expr::Var {
                    name: "x".to_string(),
                    span: header.clone(),
                }),
                quote: QuoteKind::Double,
            },
            WordPart::Lit {
                text: "\n".to_string(),
                quote: QuoteKind::Double,
            },
        ],
        header.clone(),
    )
    .expect("a non-empty heredoc word");
    let command_span = lowered.span("cat");
    assert_eq!(
        lowered.program.items[0],
        Stmt::Expr(
            Expr::Pipeline(Pipeline {
                timed: None,
                negated: false,
                stages: vec![Stage {
                    command: Some(Command::Simple(SimpleCommand {
                        assignments: Vec::new(),
                        name: Some(lowered.word_at(
                            "cat",
                            QuoteKind::Unquoted,
                            command_span.clone()
                        )),
                        args: Vec::new(),
                        span: command_span.clone(),
                    })),
                    redirects: vec![Redir::without_source(
                        None,
                        RedirKind::Heredoc {
                            delimiter: lowered.word_at("EOF", QuoteKind::Unquoted, header.clone(),),
                            content,
                            strip_tabs: false,
                            quoted: false,
                        },
                        "the native parser records no span for a redirection",
                    )],
                    span: command_span,
                }],
                span: header.clone(),
            }),
            header,
        )
    );
}
