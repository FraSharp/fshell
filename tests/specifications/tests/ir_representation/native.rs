// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native frontend nodes: every expression, statement and pipeline stage the
//! native AST can produce is built here and survives a JSON round trip.
//!
//! Part-one nodes reused by the native mapping, and why:
//!
//! - `Null`, `Bool`, `Int` and `Float` become [`Expr::Value`]: the values are
//!   the same shell values.
//! - `String`, `MultiLineString`, `RawMultiLineString` and `AnsiCQuote` become
//!   [`Expr::Word`]. `Word::new` is the native word model, the parser has
//!   already resolved ANSI-C escapes and multi-line indentation, and every
//!   literal or interpolated fragment keeps its `QuoteKind` as a `WordPart`.
//! - `Variable` becomes [`Expr::Var`], `BinaryOp` [`Expr::Binary`], `Not`
//!   [`Expr::Not`], `MemberAccess` [`Expr::Member`], `Pipeline`
//!   [`Expr::Pipeline`], `Substitution` [`Expr::Subst`], and `ProcessSubst`
//!   [`Expr::ProcSub`] with its pipeline wrapped as a pipeline statement.
//! - `Assign { name, expr }` becomes [`Stmt::Assign`]; its value is widened
//!   from `Word` to `Expr` so native values such as lists and maps fit.
//!   `Update { name, op, expr }` desugars to that same assignment with
//!   `name = name op expr`, so it gets no node.
//! - `Let` becomes [`Stmt::Let`]; `While` uses [`Condition::Value`]; `For`
//!   uses [`ForIter::Expr`]; `Break` and `Continue` use the existing
//!   statements with `count: None`; `Return(expr)` becomes
//!   `Return(Some(expr))`; `TryCatch` becomes [`Stmt::Try`] (an absent
//!   `finally` is the empty list), and `WithCaps`, `Background`, the native
//!   `if` statement and `Case` keep their existing statements.
//! - `And` and `Or` become [`Stmt::AndOr`], widened from a pipeline list to
//!   arbitrary statements so native operands such as `local` fit while
//!   keeping the same left-to-right short-circuit list.
//! - `FnDef` becomes [`Stmt::FnDef`] with the added `ret_type`; the native
//!   brace body is a [`Stmt::Group`] and the native function has no trailing
//!   redirects.
//! - `CommandCall` becomes `Command::Simple`, with its `name` a literal word,
//!   its `args` [`Argument::Word`]s and its `env` pairs scalar
//!   [`Assignment`]s targeting their variables.
//! - `Write`, `Read`, `FdRedirect`, `Heredoc` and `HereString` become
//!   [`Redir`]/[`RedirKind`]. Native's flat stage list is grouped by its
//!   `boundaries` into IR stages; a redirect-only segment becomes a stage
//!   with no command, so pipes and redirection placement keep their meaning.
//! - `Spanned` adds no node: its span is carried by the node it wraps.
//!   `Comment` is not represented.
//!
//! Native-only shapes get their own nodes: `Ident`, `List`, `Map`, `Range`,
//! `Neg`, `InlinePipeline`, `ArithExpansion`, `If`, `VarWithModifier` with
//! `VarModifier`; `Local`, `Match` with `MatchPattern`/`MatchField`/
//! `LiteralPattern`/`MatchArm`, `Unsafe`, `Source`, `PosixBlock`, `Exit`,
//! `On` with `OnHandler`, `Every`, `ReactiveCell`, `ReactiveCellEvery`; and
//! `Command::Stage` with `StageOp` for the native stage keywords.

use fshell_core::{
    BinOp, IntRange, Param, ProcessSubstDirection, QuoteKind, SerializationFormat, TimeUnit,
    TypeConstraint, Val,
};
use fshell_ir::{
    AndOr, AndOrOp, Argument, Arith, AssignValue, Assignment, AssignmentTarget, Catch, Command,
    Condition, Descriptor, DupDirection, ElseClause, Expr, FileMode, ForIter, LiteralPattern,
    MatchArm, MatchField, MatchPattern, OnHandler, Redir, RedirKind, SimpleCommand, Stage, StageOp,
    Stmt, VarModifier, WordPart,
};

use super::support::{Located, round_trip};

fn value(number: i64, span: fshell_core::Span) -> Expr {
    Expr::Value(Val::Int(number), span.clone())
}

fn text(located: &Located, value: &str, offset: usize) -> Expr {
    Expr::Word(located.word(value, offset))
}

fn stage(located: &Located, command: Command, offset: usize) -> Stage {
    located.stage(Some(command), Vec::new(), offset, 1)
}

fn redirect(located: &Located, kind: RedirKind, offset: usize) -> Redir {
    Redir::located(None, kind, located.at(offset, 1)).expect("the fixture span is attached")
}

/// Every expression form that is new for the native frontend, plus the reused
/// ones the native parser writes.
#[test]
fn native_expressions_round_trip() {
    let located = Located::new();
    let span = located.at(0, 1);
    let mut items = vec![
        Stmt::Expr(Expr::Value(Val::Null, span.clone()), span.clone()),
        Stmt::Expr(Expr::Value(Val::Bool(true), span.clone()), span.clone()),
        Stmt::Expr(Expr::Value(Val::Int(42), span.clone()), span.clone()),
        Stmt::Expr(Expr::Value(Val::Float(1.5), span.clone()), span.clone()),
        Stmt::Expr(
            Expr::Ident {
                name: "maybe_defined".to_string(),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::List {
                elements: vec![
                    value(1, span.clone()),
                    Expr::Ident {
                        name: "x".to_string(),
                        span: span.clone(),
                    },
                ],
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Map {
                entries: vec![
                    ("one".to_string(), value(1, span.clone())),
                    (
                        "negative".to_string(),
                        Expr::Neg(Box::new(value(2, span.clone())), span.clone()),
                    ),
                ],
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Range {
                range: IntRange::new(1, 9, 2).expect("a non-empty range"),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Binary {
                op: BinOp::Add,
                lhs: Box::new(value(1, span.clone())),
                rhs: Box::new(value(2, span.clone())),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Not(
                Box::new(Expr::Value(Val::Bool(false), span.clone())),
                span.clone(),
            ),
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Neg(Box::new(value(7, span.clone())), span.clone()),
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Member {
                expr: Box::new(Expr::Map {
                    entries: vec![("x".to_string(), value(3, span.clone()))],
                    span: span.clone(),
                }),
                member: "x".to_string(),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Var {
                name: "x".to_string(),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Word(located.word_of(
                vec![
                    WordPart::Lit {
                        text: "hello ".to_string(),
                        quote: QuoteKind::Double,
                    },
                    WordPart::Expr {
                        expr: Box::new(Expr::Var {
                            name: "name".to_string(),
                            span: span.clone(),
                        }),
                        quote: QuoteKind::Double,
                    },
                ],
                0,
                8,
            )),
            span.clone(),
        ),
        Stmt::Expr(
            Expr::ArithExpansion(
                Box::new(Expr::Binary {
                    op: BinOp::Mul,
                    lhs: Box::new(value(2, span.clone())),
                    rhs: Box::new(value(3, span.clone())),
                    span: span.clone(),
                }),
                span.clone(),
            ),
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Cond(
                Box::new(Expr::Value(Val::Bool(true), span.clone())),
                Box::new(value(1, span.clone())),
                Box::new(value(0, span.clone())),
                span.clone(),
            ),
            span.clone(),
        ),
        Stmt::Expr(
            Expr::If {
                condition: Box::new(Expr::Value(Val::Bool(true), span.clone())),
                then_body: vec![Stmt::Expr(value(1, span.clone()), span.clone())],
                else_body: Some(vec![Stmt::Expr(value(0, span.clone()), span.clone())]),
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::If {
                condition: Box::new(Expr::Value(Val::Bool(false), span.clone())),
                then_body: vec![Stmt::Expr(value(1, span.clone()), span.clone())],
                else_body: None,
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Subst {
                body: vec![Stmt::Pipeline(located.pipeline(
                    vec![stage(&located, located.call("date", &[], 10), 10)],
                    10,
                    4,
                ))],
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::ProcSub {
                direction: ProcessSubstDirection::Output,
                body: vec![Stmt::Pipeline(located.pipeline(
                    vec![stage(&located, located.call("cat", &[], 20), 20)],
                    20,
                    3,
                ))],
                span: span.clone(),
            },
            span.clone(),
        ),
        Stmt::Expr(
            Expr::Arith(Box::new(Arith::Literal(3)), span.clone()),
            span.clone(),
        ),
    ];

    let pipeline = located.pipeline(
        vec![stage(&located, located.call("echo", &["hi"], 30), 30)],
        30,
        7,
    );
    items.push(Stmt::Expr(Expr::Pipeline(pipeline.clone()), span.clone()));
    items.push(Stmt::Expr(Expr::InlinePipeline(pipeline), span.clone()));

    round_trip(&located.program(items));
}

/// Every native variable modifier keeps its operand and its operation.
#[test]
fn native_variable_modifiers_round_trip() {
    let located = Located::new();
    let span = located.at(0, 1);
    let operand = || Box::new(value(1, span.clone()));
    let modifiers = vec![
        VarModifier::Tail,
        VarModifier::Head,
        VarModifier::Root,
        VarModifier::Extension,
        VarModifier::Default(operand()),
        VarModifier::AssignDefault(operand()),
        VarModifier::ErrorIfUnset(operand()),
        VarModifier::Alternate(operand()),
        VarModifier::Substring {
            offset: 2,
            length: Some(3),
        },
        VarModifier::Substring {
            offset: -2,
            length: None,
        },
        VarModifier::ShortestPrefix(operand()),
        VarModifier::LongestPrefix(operand()),
        VarModifier::ShortestSuffix(operand()),
        VarModifier::LongestSuffix(operand()),
        VarModifier::Replace {
            pattern: operand(),
            replacement: operand(),
            global: true,
        },
        VarModifier::Replace {
            pattern: operand(),
            replacement: operand(),
            global: false,
        },
        VarModifier::StringLength,
        VarModifier::Upper,
        VarModifier::Lower,
    ];

    let items = modifiers
        .into_iter()
        .map(|modifier| {
            Stmt::Expr(
                Expr::VarWithModifier {
                    name: "path".to_string(),
                    modifier,
                    span: span.clone(),
                },
                span.clone(),
            )
        })
        .collect();
    round_trip(&located.program(items));
}

/// The structural match and every pattern form.
#[test]
fn native_match_patterns_round_trip() {
    let located = Located::new();
    let span = located.at(0, 1);
    let body = || vec![Stmt::Expr(value(1, span.clone()), span.clone())];
    let arm = |pattern| MatchArm {
        pattern,
        body: body(),
        span: span.clone(),
    };
    let literal = |literal| MatchPattern::Literal {
        literal,
        span: span.clone(),
    };
    let arms = vec![
        arm(MatchPattern::Wildcard(span.clone())),
        arm(MatchPattern::Bind {
            name: "value".to_string(),
            span: span.clone(),
        }),
        arm(literal(LiteralPattern::Null(span.clone()))),
        arm(literal(LiteralPattern::Bool(true, span.clone()))),
        arm(literal(LiteralPattern::Bool(false, span.clone()))),
        arm(literal(LiteralPattern::Int(7, span.clone()))),
        arm(literal(LiteralPattern::Float(2.5, span.clone()))),
        arm(literal(LiteralPattern::String(
            "ok".to_string(),
            span.clone(),
        ))),
        arm(MatchPattern::Map {
            fields: vec![
                MatchField {
                    name: "nested".to_string(),
                    span: span.clone(),
                    pattern: MatchPattern::Map {
                        fields: vec![],
                        rest: true,
                        span: span.clone(),
                    },
                },
                MatchField {
                    name: "name".to_string(),
                    span: span.clone(),
                    pattern: literal(LiteralPattern::String("x".to_string(), span.clone())),
                },
            ],
            rest: false,
            span: span.clone(),
        }),
    ];

    round_trip(&located.program(vec![Stmt::Match {
        subject: Expr::Var {
            name: "record".to_string(),
            span: span.clone(),
        },
        arms,
        span: span.clone(),
    }]));
}

/// The native-only statement forms and the reused statement forms with their
/// native fields.
#[test]
fn native_statements_round_trip() {
    let located = Located::new();
    let span = located.at(0, 1);
    let pipeline = || {
        located.pipeline(
            vec![stage(&located, located.call("echo", &["hi"], 40), 40)],
            40,
            7,
        )
    };
    let body = || vec![Stmt::Expr(value(1, span.clone()), span.clone())];

    let items = vec![
        Stmt::Local {
            name: "count".to_string(),
            ty: Some(TypeConstraint::Any),
            value: Some(value(1, span.clone())),
            span: span.clone(),
        },
        Stmt::Local {
            name: "unset".to_string(),
            ty: None,
            value: None,
            span: span.clone(),
        },
        Stmt::Assign {
            name: "items".to_string(),
            value: Expr::List {
                elements: vec![value(1, span.clone()), value(2, span.clone())],
                span: span.clone(),
            },
            span: span.clone(),
        },
        Stmt::Match {
            subject: Expr::Ident {
                name: "record".to_string(),
                span: span.clone(),
            },
            arms: vec![MatchArm {
                pattern: MatchPattern::Wildcard(span.clone()),
                body: body(),
                span: span.clone(),
            }],
            span: span.clone(),
        },
        Stmt::If {
            cond: Condition::Value(Expr::Value(Val::Bool(true), span.clone())),
            then_body: body(),
            elses: vec![ElseClause {
                cond: Some(Condition::Value(Expr::Value(
                    Val::Bool(false),
                    span.clone(),
                ))),
                body: body(),
                span: span.clone(),
            }],
            span: span.clone(),
        },
        Stmt::While {
            cond: Condition::Value(Expr::Value(Val::Bool(true), span.clone())),
            body: body(),
            span: span.clone(),
        },
        Stmt::For {
            var: "item".to_string(),
            iter: ForIter::Expr(Expr::List {
                elements: vec![value(1, span.clone())],
                span: span.clone(),
            }),
            body: body(),
            span: span.clone(),
        },
        Stmt::FnDef {
            name: "twice".to_string(),
            params: vec![Param {
                name: "n".to_string(),
                constraint: TypeConstraint::Any,
            }],
            ret_type: Some("Int".to_string()),
            body: Box::new(Stmt::Group {
                body: body(),
                span: span.clone(),
            }),
            redirects: vec![],
            span: span.clone(),
        },
        Stmt::Try {
            body: body(),
            catch: Some(Catch {
                var: "err".to_string(),
                status: true,
                body: body(),
                span: span.clone(),
            }),
            finally_body: body(),
            span: span.clone(),
        },
        Stmt::WithCaps {
            caps: vec![text(&located, "net", 50)],
            body: body(),
            span: span.clone(),
        },
        Stmt::Unsafe {
            body: body(),
            span: span.clone(),
        },
        Stmt::Source {
            path: text(&located, "./lib.fsh", 60),
            bash: false,
            span: span.clone(),
        },
        Stmt::Source {
            path: text(&located, "./legacy.sh", 70),
            bash: true,
            span: span.clone(),
        },
        Stmt::PosixBlock {
            source: "echo hi".to_string(),
            span: span.clone(),
        },
        Stmt::Exit {
            code: Some(value(1, span.clone())),
            span: span.clone(),
        },
        Stmt::Exit {
            code: None,
            span: span.clone(),
        },
        Stmt::On {
            signal: "SIGINT".to_string(),
            handler: OnHandler::Block(body()),
            span: span.clone(),
        },
        Stmt::On {
            signal: "SIGTERM".to_string(),
            handler: OnHandler::FunctionName("shutdown".to_string()),
            span: span.clone(),
        },
        Stmt::Every {
            duration: 5,
            unit: TimeUnit::Second,
            body: body(),
            span: span.clone(),
        },
        Stmt::Every {
            duration: 1,
            unit: TimeUnit::Hour,
            body: body(),
            span: span.clone(),
        },
        Stmt::ReactiveCell {
            name: "connection".to_string(),
            pipeline: pipeline(),
            span: span.clone(),
        },
        Stmt::ReactiveCellEvery {
            name: "poll".to_string(),
            duration: 2,
            unit: TimeUnit::Minute,
            body: body(),
            span: span.clone(),
        },
        Stmt::AndOr {
            first: Box::new(Stmt::Expr(value(1, span.clone()), span.clone())),
            rest: vec![AndOr {
                op: AndOrOp::And,
                stmt: Box::new(Stmt::Expr(value(2, span.clone()), span.clone())),
            }],
            span: span.clone(),
        },
        Stmt::AndOr {
            first: Box::new(Stmt::Expr(value(1, span.clone()), span.clone())),
            rest: vec![AndOr {
                op: AndOrOp::Or,
                stmt: Box::new(Stmt::Expr(value(2, span.clone()), span.clone())),
            }],
            span: span.clone(),
        },
        Stmt::Break {
            count: None,
            span: span.clone(),
        },
        Stmt::Continue {
            count: None,
            span: span.clone(),
        },
        Stmt::Return(Some(value(0, span.clone())), span.clone()),
        Stmt::Background(
            Box::new(Stmt::Expr(value(1, span.clone()), span.clone())),
            span.clone(),
        ),
        Stmt::Let {
            name: "typed".to_string(),
            ty: Some(TypeConstraint::Any),
            value: value(1, span.clone()),
            span: span.clone(),
        },
        Stmt::Expr(value(1, span.clone()), span.clone()),
    ];

    round_trip(&located.program(items));
}

/// A native command call, every stage keyword, and every redirection stage are
/// all representable in the shared pipeline shape.
#[test]
fn native_pipelines_and_stage_operators_round_trip() {
    let located = Located::new();
    let span = located.at(0, 1);
    let path = || text(&located, "out", 80);

    let command_call = Stage {
        command: Some(Command::Simple(SimpleCommand {
            assignments: vec![Assignment {
                target: AssignmentTarget::Variable("MODE".to_string()),
                value: AssignValue::Scalar(located.word("fast", 81)),
                append: false,
                span: span.clone(),
            }],
            name: Some(located.word("build", 82)),
            args: vec![Argument::Word(value(1, span.clone()))],
            span: span.clone(),
        })),
        redirects: vec![redirect(
            &located,
            RedirKind::File {
                path: path(),
                mode: FileMode::Append,
            },
            83,
        )],
        span: span.clone(),
    };

    let keyword_stages = vec![
        StageOp::Filter {
            condition: Expr::Value(Val::Bool(true), span.clone()),
        },
        StageOp::Map {
            projections: vec![Expr::Ident {
                name: "name".to_string(),
                span: span.clone(),
            }],
        },
        StageOp::Sort {
            column: "name".to_string(),
            descending: true,
            span: span.clone(),
        },
        StageOp::Sort {
            column: "name".to_string(),
            descending: false,
            span: span.clone(),
        },
        StageOp::Mark {
            pattern: text(&located, "err", 84),
        },
        StageOp::Count,
        StageOp::Limit {
            amount: value(10, span.clone()),
        },
        StageOp::Boundary {
            format: SerializationFormat::Json,
        },
        StageOp::Boundary {
            format: SerializationFormat::Yaml,
        },
        StageOp::Boundary {
            format: SerializationFormat::MsgPack,
        },
        StageOp::Boundary {
            format: SerializationFormat::Text,
        },
        StageOp::Boundary {
            format: SerializationFormat::Csv,
        },
        StageOp::Boundary {
            format: SerializationFormat::Table,
        },
        StageOp::Boundary {
            format: SerializationFormat::Bar,
        },
        StageOp::Boundary {
            format: SerializationFormat::Inspect,
        },
        StageOp::Traverse {
            edge_label: text(&located, "parent", 85),
        },
    ];

    let mut stages = vec![command_call];
    stages.extend(keyword_stages.into_iter().map(|op| Stage {
        command: Some(Command::Stage(op)),
        redirects: vec![],
        span: span.clone(),
    }));

    let heredoc = located.word("EOF", 86);
    stages.push(Stage {
        command: None,
        redirects: vec![redirect(
            &located,
            RedirKind::Heredoc {
                delimiter: heredoc,
                content: located.word_of(
                    vec![WordPart::Expr {
                        expr: Box::new(text(&located, "body", 87)),
                        quote: QuoteKind::Double,
                    }],
                    87,
                    4,
                ),
                strip_tabs: true,
                quoted: false,
            },
            88,
        )],
        span: span.clone(),
    });
    stages.push(Stage {
        command: None,
        redirects: vec![redirect(
            &located,
            RedirKind::HereString(text(&located, "value", 89)),
            90,
        )],
        span: span.clone(),
    });
    stages.push(Stage {
        command: None,
        redirects: vec![redirect(
            &located,
            RedirKind::File {
                path: text(&located, "input", 91),
                mode: FileMode::Read,
            },
            92,
        )],
        span: span.clone(),
    });
    stages.push(Stage {
        command: None,
        redirects: vec![redirect(
            &located,
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Fd(1),
            },
            93,
        )],
        span: span.clone(),
    });
    stages.push(Stage {
        command: None,
        redirects: vec![redirect(
            &located,
            RedirKind::Both {
                path: text(&located, "all", 94),
                append: true,
            },
            95,
        )],
        span: span.clone(),
    });

    let pipeline = located.pipeline(stages, 80, 10);
    round_trip(&located.program(vec![
        Stmt::Pipeline(pipeline.clone()),
        Stmt::Expr(Expr::Pipeline(pipeline.clone()), span.clone()),
        Stmt::Expr(Expr::InlinePipeline(pipeline), span.clone()),
        Stmt::ReactiveCell {
            name: "live".to_string(),
            pipeline: located.pipeline(
                vec![stage(&located, located.call("date", &[], 96), 96)],
                96,
                4,
            ),
            span: span.clone(),
        },
        Stmt::Pipeline(located.pipeline(
            vec![stage(&located, located.call("echo", &[], 97), 97)],
            97,
            4,
        )),
    ]));
}
