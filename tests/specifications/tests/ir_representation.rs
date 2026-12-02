// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The lowered program represents every POSIX and bash construct the reference
//! parser produces. Each node family — and-or lists, status conditions and
//! arithmetic commands, `[[ … ]]` tests, parameter expansions, process
//! substitution, every redirection form, and the loop, timing, coprocess,
//! function and assignment forms — is built here and survives a JSON round
//! trip unchanged.

use fshell_core::{BinOp, Param, ProcessSubstDirection, QuoteKind, TypeConstraint, Val};
use fshell_ir::{
    AndOr, AndOrOp, Argument, Arith, ArithBinary, ArithPlace, ArithUnary, ArrayElement,
    AssignValue, Assignment, AssignmentTarget, BinaryPredicate, CaseArm, CaseMode, CaseTerminator,
    Command, Condition, Descriptor, DupDirection, ElseClause, Expr, FileMode, ForIter, IncDecOp,
    ParamName, ParamOp, Pipeline, Redir, RedirKind, ReplaceMode, SimpleCommand, Stmt, TestExpr,
    Tilde, Timed, TransformOp, UnaryPredicate, WordPart,
};

mod native;
mod redirection;
mod support;

use support::{Located, round_trip};

/// The node families below are the version-2 payload: a reader keyed to an
/// older payload must reject one built from this tree.
#[test]
fn the_payload_version_is_two() {
    assert_eq!(fshell_ir::PAYLOAD_VERSION, 2);
}

/// A `$"…"` fragment keeps its translation marker around the double-quoted
/// fragments it translates.
#[test]
fn a_translatable_fragment_keeps_its_marker() {
    let located = Located::new();
    let inner = located.word_of(vec![located.lit("hello")], 0, 5);
    let translatable = WordPart::Translatable {
        parts: inner.parts,
        span: located.at(0, 5),
    };
    let word = located.word_of(vec![translatable, located.lit(" there")], 0, 11);
    let command = located.command("echo", vec![Argument::Word(Expr::Word(word))], 0);
    let stage = located.stage(Some(command), Vec::new(), 0, 11);

    round_trip(&located.program(vec![Stmt::Pipeline(located.pipeline(vec![stage], 0, 11))]));
}

/// And-or lists are statements: `a && b || c` keeps one operator per guarded
/// statement.
#[test]
fn an_and_or_list_keeps_every_operator() {
    let located = Located::new();
    let program = located.program(vec![Stmt::AndOr {
        first: Box::new(Stmt::Pipeline(located.call_pipeline(
            "test",
            &["-f", "a"],
            0,
        ))),
        rest: vec![
            AndOr {
                op: AndOrOp::And,
                stmt: Box::new(Stmt::Pipeline(located.call_pipeline(
                    "echo",
                    &["present"],
                    10,
                ))),
            },
            AndOr {
                op: AndOrOp::Or,
                stmt: Box::new(Stmt::Pipeline(located.call_pipeline(
                    "echo",
                    &["missing"],
                    20,
                ))),
            },
        ],
        span: located.at(0, 30),
    }]);
    round_trip(&program);
}

/// An `if`, `while` or `until` condition is a statement list tested by exit
/// status, or the native value expression; `(( … ))` is a statement, and a
/// compound command is a pipeline stage.
#[test]
fn status_conditions_and_arithmetic_commands_round_trip() {
    let located = Located::new();
    let arithmetic = Stmt::Arith {
        expr: Arith::Binary {
            op: ArithBinary::Add,
            lhs: Box::new(Arith::Literal(1)),
            rhs: Box::new(Arith::Literal(2)),
        },
        span: located.at(4, 9),
    };
    let status = Condition::Status(vec![Stmt::Pipeline(located.call_pipeline(
        "test",
        &["-d", "dir"],
        0,
    ))]);
    let value = Condition::Value(Expr::Binary {
        op: BinOp::Gt,
        lhs: Box::new(Expr::Var {
            name: "n".to_string(),
            span: located.at(8, 1),
        }),
        rhs: Box::new(Expr::Value(Val::Int(1), located.at(12, 1))),
        span: located.at(8, 5),
    });
    let group = Stmt::Group {
        body: vec![arithmetic.clone()],
        span: located.at(20, 10),
    };
    let group_stage = located.stage(Some(Command::Compound(Box::new(group))), Vec::new(), 20, 10);
    let cat = located.stage(Some(located.call("cat", &[], 32)), Vec::new(), 32, 3);

    let mut items = vec![
        Stmt::If {
            cond: status.clone(),
            then_body: vec![arithmetic.clone()],
            elses: vec![
                ElseClause {
                    cond: Some(value),
                    body: vec![arithmetic.clone()],
                    span: located.at(8, 9),
                },
                ElseClause {
                    cond: None,
                    body: vec![Stmt::Pipeline(located.call_pipeline("true", &[], 40))],
                    span: located.at(40, 4),
                },
            ],
            span: located.at(0, 44),
        },
        Stmt::While {
            cond: status.clone(),
            body: vec![arithmetic.clone()],
            span: located.at(50, 9),
        },
        Stmt::Until {
            cond: status,
            body: vec![arithmetic.clone()],
            span: located.at(60, 9),
        },
        Stmt::Pipeline(located.pipeline(vec![group_stage, cat], 20, 16)),
    ];

    for op in [
        ArithBinary::Power,
        ArithBinary::Multiply,
        ArithBinary::Divide,
        ArithBinary::Remainder,
        ArithBinary::Comma,
        ArithBinary::Add,
        ArithBinary::Subtract,
        ArithBinary::ShiftLeft,
        ArithBinary::ShiftRight,
        ArithBinary::LessThan,
        ArithBinary::LessThanOrEqual,
        ArithBinary::GreaterThan,
        ArithBinary::GreaterThanOrEqual,
        ArithBinary::Equal,
        ArithBinary::NotEqual,
        ArithBinary::BitAnd,
        ArithBinary::BitXor,
        ArithBinary::BitOr,
        ArithBinary::LogicalAnd,
        ArithBinary::LogicalOr,
    ] {
        items.push(Stmt::Arith {
            expr: Arith::Binary {
                op,
                lhs: Box::new(Arith::Literal(1)),
                rhs: Box::new(Arith::Literal(2)),
            },
            span: located.at(70, 5),
        });
    }
    for op in [
        ArithUnary::Plus,
        ArithUnary::Minus,
        ArithUnary::BitNot,
        ArithUnary::LogicalNot,
    ] {
        items.push(Stmt::Arith {
            expr: Arith::Unary {
                op,
                operand: Box::new(Arith::Literal(1)),
            },
            span: located.at(76, 2),
        });
    }

    round_trip(&located.program(items));
}

/// A `[[ … ]]` expression keeps its predicates and its structure: and, or,
/// not, grouping, one unary predicate per operand and one binary predicate
/// between two.
#[test]
fn extended_tests_keep_every_predicate() {
    let located = Located::new();
    let structured = TestExpr::And(
        Box::new(TestExpr::Unary {
            predicate: UnaryPredicate::FileExistsAndIsDir,
            operand: located.word("dir", 0),
        }),
        Box::new(TestExpr::Not(Box::new(TestExpr::Parenthesized(Box::new(
            TestExpr::Or(
                Box::new(TestExpr::Binary {
                    predicate: BinaryPredicate::StringExactlyMatchesPattern,
                    lhs: located.word("name", 4),
                    rhs: located.word("*.rs", 9),
                }),
                Box::new(TestExpr::Binary {
                    predicate: BinaryPredicate::StringMatchesRegex,
                    lhs: located.word("name", 14),
                    rhs: located.word("[a-z]+", 19),
                }),
            ),
        ))))),
    );
    let mut items = vec![Stmt::Test {
        expr: structured,
        span: located.at(0, 24),
    }];

    for predicate in [
        UnaryPredicate::FileExists,
        UnaryPredicate::FileExistsAndIsBlockSpecialFile,
        UnaryPredicate::FileExistsAndIsCharSpecialFile,
        UnaryPredicate::FileExistsAndIsDir,
        UnaryPredicate::FileExistsAndIsRegularFile,
        UnaryPredicate::FileExistsAndIsSetgid,
        UnaryPredicate::FileExistsAndIsSymlink,
        UnaryPredicate::FileExistsAndHasStickyBit,
        UnaryPredicate::FileExistsAndIsFifo,
        UnaryPredicate::FileExistsAndIsReadable,
        UnaryPredicate::FileExistsAndIsNotZeroLength,
        UnaryPredicate::FdIsOpenTerminal,
        UnaryPredicate::FileExistsAndIsSetuid,
        UnaryPredicate::FileExistsAndIsWritable,
        UnaryPredicate::FileExistsAndIsExecutable,
        UnaryPredicate::FileExistsAndOwnedByEffectiveGroupId,
        UnaryPredicate::FileExistsAndModifiedSinceLastRead,
        UnaryPredicate::FileExistsAndOwnedByEffectiveUserId,
        UnaryPredicate::FileExistsAndIsSocket,
        UnaryPredicate::ShellOptionEnabled,
        UnaryPredicate::ShellVariableIsSetAndAssigned,
        UnaryPredicate::ShellVariableIsSetAndNameRef,
        UnaryPredicate::StringHasZeroLength,
        UnaryPredicate::StringHasNonZeroLength,
    ] {
        items.push(Stmt::Test {
            expr: TestExpr::Unary {
                predicate,
                operand: located.word("operand", 26),
            },
            span: located.at(26, 7),
        });
    }
    for predicate in [
        BinaryPredicate::FilesReferToSameDeviceAndInodeNumbers,
        BinaryPredicate::LeftFileIsNewerOrExistsWhenRightDoesNot,
        BinaryPredicate::LeftFileIsOlderOrDoesNotExistWhenRightDoes,
        BinaryPredicate::StringExactlyMatchesPattern,
        BinaryPredicate::StringDoesNotExactlyMatchPattern,
        BinaryPredicate::StringMatchesRegex,
        BinaryPredicate::StringExactlyMatchesString,
        BinaryPredicate::StringDoesNotExactlyMatchString,
        BinaryPredicate::StringContainsSubstring,
        BinaryPredicate::LeftSortsBeforeRight,
        BinaryPredicate::LeftSortsAfterRight,
        BinaryPredicate::ArithmeticEqualTo,
        BinaryPredicate::ArithmeticNotEqualTo,
        BinaryPredicate::ArithmeticLessThan,
        BinaryPredicate::ArithmeticLessThanOrEqualTo,
        BinaryPredicate::ArithmeticGreaterThan,
        BinaryPredicate::ArithmeticGreaterThanOrEqualTo,
    ] {
        items.push(Stmt::Test {
            expr: TestExpr::Binary {
                predicate,
                lhs: located.word("left", 34),
                rhs: located.word("right", 39),
            },
            span: located.at(34, 5),
        });
    }

    round_trip(&located.program(items));
}

/// Every parameter expansion operator has a node: the four default forms with
/// and without their colon, length, prefix and suffix removal, substring,
/// replace in all four modes, case changes, every `@` transform, indirect
/// expansion, name prefixes, arrays, and the `$@`/`$*` split.
#[test]
fn every_parameter_expansion_operator_round_trips() {
    let located = Located::new();
    let variable = || ParamName::Variable("x".to_string());
    let w = |text: &str| located.word(text, 0);
    let a = |n: i64| Box::new(Arith::Literal(n));
    let operations = [
        (
            ParamOp::Default {
                colon: true,
                value: w("fallback"),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Default {
                colon: false,
                value: w("fallback"),
            },
            QuoteKind::Unquoted,
        ),
        (
            ParamOp::Assign {
                colon: true,
                value: w("set"),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Assign {
                colon: false,
                value: w("set"),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Error {
                colon: true,
                message: Some(w("missing")),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Error {
                colon: false,
                message: None,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Alternative {
                colon: true,
                value: w("alt"),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Alternative {
                colon: false,
                value: w("alt"),
            },
            QuoteKind::Unquoted,
        ),
        (ParamOp::Length, QuoteKind::Double),
        (
            ParamOp::RemovePrefix {
                longest: false,
                pattern: Some(w("p")),
            },
            QuoteKind::Unquoted,
        ),
        (
            ParamOp::RemovePrefix {
                longest: true,
                pattern: Some(w("p")),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::RemoveSuffix {
                longest: false,
                pattern: Some(w("p")),
            },
            QuoteKind::Unquoted,
        ),
        (
            ParamOp::RemoveSuffix {
                longest: true,
                pattern: None,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Substring {
                offset: a(1),
                length: Some(a(2)),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Substring {
                offset: Box::new(Arith::Deferred(located.word("$i", 0))),
                length: None,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Replace {
                pattern: w("p"),
                replacement: Some(w("r")),
                mode: ReplaceMode::First,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Replace {
                pattern: w("p"),
                replacement: Some(w("r")),
                mode: ReplaceMode::All,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Replace {
                pattern: w("p"),
                replacement: None,
                mode: ReplaceMode::Prefix,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Replace {
                pattern: w("p"),
                replacement: Some(w("r")),
                mode: ReplaceMode::Suffix,
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Case {
                mode: CaseMode::Upper,
                all: false,
                pattern: Some(w("[a-z]")),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Case {
                mode: CaseMode::Upper,
                all: true,
                pattern: Some(w("[a-z]")),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Case {
                mode: CaseMode::Lower,
                all: false,
                pattern: Some(w("[a-z]")),
            },
            QuoteKind::Double,
        ),
        (
            ParamOp::Case {
                mode: CaseMode::Lower,
                all: true,
                pattern: Some(w("[a-z]")),
            },
            QuoteKind::Double,
        ),
    ];
    let mut items: Vec<Stmt> = operations
        .into_iter()
        .map(|(op, quote)| located.expansion(variable(), false, op, quote, 0))
        .collect();
    items.push(located.expansion(variable(), true, ParamOp::Value, QuoteKind::Double, 0));

    let names = [
        (
            ParamName::NamesWithPrefix {
                prefix: "FSH".to_string(),
                join: false,
            },
            QuoteKind::Double,
        ),
        (
            ParamName::NamesWithPrefix {
                prefix: "FSH".to_string(),
                join: true,
            },
            QuoteKind::Unquoted,
        ),
        (
            ParamName::Element {
                name: "a".to_string(),
                index: w("1"),
            },
            QuoteKind::Double,
        ),
        (
            ParamName::Element {
                name: "a".to_string(),
                index: located.word_of(
                    vec![WordPart::Lit {
                        text: "foo bar".to_string(),
                        quote: QuoteKind::Double,
                    }],
                    0,
                    9,
                ),
            },
            QuoteKind::Double,
        ),
        (
            ParamName::Elements {
                name: "a".to_string(),
                join: false,
            },
            QuoteKind::Double,
        ),
        (
            ParamName::Elements {
                name: "a".to_string(),
                join: true,
            },
            QuoteKind::Double,
        ),
        (
            ParamName::Keys {
                name: "a".to_string(),
                join: false,
            },
            QuoteKind::Double,
        ),
        (
            ParamName::Keys {
                name: "a".to_string(),
                join: true,
            },
            QuoteKind::Double,
        ),
        (ParamName::AllPositional { join: false }, QuoteKind::Double),
        (
            ParamName::AllPositional { join: false },
            QuoteKind::Unquoted,
        ),
        (ParamName::AllPositional { join: true }, QuoteKind::Double),
        (ParamName::AllPositional { join: true }, QuoteKind::Unquoted),
        (ParamName::Positional(1), QuoteKind::Unquoted),
        (ParamName::PositionalCount, QuoteKind::Double),
        (ParamName::Status, QuoteKind::Double),
        (ParamName::OptionFlags, QuoteKind::Unquoted),
        (ParamName::ProcessId, QuoteKind::Double),
        (ParamName::LastBackground, QuoteKind::Unquoted),
        (ParamName::ShellName, QuoteKind::Unquoted),
    ];
    items.extend(
        names
            .into_iter()
            .map(|(name, quote)| located.expansion(name, false, ParamOp::Value, quote, 0)),
    );

    for transform in [
        TransformOp::CapitalizeInitial,
        TransformOp::ExpandEscapeSequences,
        TransformOp::QuoteWithArraysExpanded {
            separate_words: false,
        },
        TransformOp::QuoteWithArraysExpanded {
            separate_words: true,
        },
        TransformOp::PromptExpand,
        TransformOp::Quoted,
        TransformOp::ToAssignmentLogic,
        TransformOp::ToAttributeFlags,
        TransformOp::ToLowerCase,
        TransformOp::ToUpperCase,
    ] {
        items.push(located.expansion(
            variable(),
            false,
            ParamOp::Transform(transform),
            QuoteKind::Double,
            0,
        ));
    }

    round_trip(&located.program(items));
}

/// Process substitution is a word expansion, so it is an argument and a
/// redirection's path alike.
#[test]
fn process_substitution_is_an_argument_and_a_redirection_target() {
    let located = Located::new();
    let listing = Expr::ProcSub {
        direction: ProcessSubstDirection::Input,
        body: vec![Stmt::Pipeline(located.call_pipeline("ls", &[], 0))],
        span: located.at(0, 5),
    };
    let sink = Expr::ProcSub {
        direction: ProcessSubstDirection::Output,
        body: vec![Stmt::Pipeline(located.call_pipeline("cat", &[], 6))],
        span: located.at(6, 5),
    };
    let argument = located.word_of(
        vec![WordPart::Expr {
            expr: Box::new(listing),
            quote: QuoteKind::Unquoted,
        }],
        0,
        5,
    );
    let diff = Stmt::Pipeline(located.pipeline(
        vec![located.stage(
            Some(located.command("diff", vec![Argument::Word(Expr::Word(argument))], 0)),
            Vec::new(),
            0,
            5,
        )],
        0,
        5,
    ));
    let redirect = Redir::located(
        None,
        RedirKind::File {
            path: sink,
            mode: FileMode::Write,
        },
        located.at(6, 5),
    )
    .expect("a located redirection");
    let tee = Stmt::Pipeline(located.pipeline(
        vec![located.stage(Some(located.call("tee", &[], 6)), vec![redirect], 6, 5)],
        6,
        5,
    ));

    round_trip(&located.program(vec![diff, tee]));
}

/// The remaining bash constructs have nodes too: `for` over positionals,
/// words and arithmetic, every case terminator, `time` and `time -p`, `!`,
/// `coproc`, function-body redirections, break and continue counts, array
/// and appending assignments, and every tilde payload.
#[test]
fn loops_timing_coproc_and_assignment_forms_round_trip() {
    let located = Located::new();
    let body = vec![Stmt::Pipeline(located.call_pipeline("echo", &["x"], 0))];
    let mut items = vec![
        Stmt::For {
            var: "x".to_string(),
            iter: ForIter::Positional,
            body: body.clone(),
            span: located.at(0, 4),
        },
        Stmt::For {
            var: "x".to_string(),
            iter: ForIter::Words(vec![located.word("a", 5), located.word("b", 7)]),
            body: body.clone(),
            span: located.at(5, 5),
        },
        Stmt::ArithFor {
            init: Some(Arith::Assign {
                target: ArithPlace::Variable("i".to_string()),
                value: Box::new(Arith::Literal(0)),
            }),
            cond: Some(Arith::Binary {
                op: ArithBinary::LessThan,
                lhs: Box::new(Arith::Place(ArithPlace::Variable("i".to_string()))),
                rhs: Box::new(Arith::Literal(10)),
            }),
            update: Some(Arith::IncDec {
                op: IncDecOp::Increment,
                target: ArithPlace::Variable("i".to_string()),
                prefix: false,
            }),
            body: body.clone(),
            span: located.at(10, 12),
        },
        Stmt::Arith {
            expr: Arith::OpAssign {
                op: ArithBinary::Multiply,
                target: ArithPlace::Element {
                    name: "a".to_string(),
                    index: Box::new(Arith::Literal(1)),
                },
                value: Box::new(Arith::Literal(2)),
            },
            span: located.at(22, 8),
        },
        Stmt::Arith {
            expr: Arith::Ternary {
                cond: Box::new(Arith::Place(ArithPlace::Variable("n".to_string()))),
                then: Box::new(Arith::Literal(1)),
                other: Box::new(Arith::Literal(0)),
            },
            span: located.at(30, 8),
        },
        Stmt::Arith {
            expr: Arith::IncDec {
                op: IncDecOp::Decrement,
                target: ArithPlace::Variable("i".to_string()),
                prefix: true,
            },
            span: located.at(32, 4),
        },
        Stmt::Arith {
            expr: Arith::Assign {
                target: ArithPlace::Element {
                    name: "a".to_string(),
                    index: Box::new(Arith::Literal(2)),
                },
                value: Box::new(Arith::Literal(3)),
            },
            span: located.at(34, 6),
        },
        Stmt::Arith {
            expr: Arith::OpAssign {
                op: ArithBinary::Add,
                target: ArithPlace::Variable("x".to_string()),
                value: Box::new(Arith::Literal(1)),
            },
            span: located.at(36, 4),
        },
        Stmt::Case {
            subject: located.word("$1", 38),
            arms: vec![
                CaseArm {
                    patterns: vec![located.word("a", 40)],
                    body: body.clone(),
                    terminator: CaseTerminator::Break,
                    span: located.at(40, 3),
                },
                CaseArm {
                    patterns: vec![located.word("b", 44), located.word("c", 46)],
                    body: Vec::new(),
                    terminator: CaseTerminator::FallThrough,
                    span: located.at(44, 3),
                },
                CaseArm {
                    patterns: vec![located.word("*", 48)],
                    body: body.clone(),
                    terminator: CaseTerminator::Continue,
                    span: located.at(48, 3),
                },
            ],
            span: located.at(38, 12),
        },
        Stmt::Pipeline(Pipeline {
            timed: Some(Timed::Default),
            negated: true,
            stages: vec![located.stage(Some(located.call("make", &[], 50)), Vec::new(), 50, 4)],
            span: located.at(50, 4),
        }),
        Stmt::Pipeline(Pipeline {
            timed: Some(Timed::Posix),
            negated: false,
            stages: vec![
                located.stage(Some(located.call("make", &[], 54)), Vec::new(), 54, 4),
                located.stage(Some(located.call("cat", &[], 59)), Vec::new(), 59, 3),
            ],
            span: located.at(54, 8),
        }),
        Stmt::Coprocess {
            name: Some(located.word("WORKER", 62)),
            body: Box::new(located.call("cat", &[], 69)),
            redirects: vec![
                Redir::located(
                    Some(2),
                    RedirKind::Dup {
                        direction: DupDirection::Output,
                        target: Descriptor::Fd(1),
                    },
                    located.at(72, 4),
                )
                .expect("a located redirection"),
            ],
            span: located.at(62, 14),
        },
        Stmt::FnDef {
            name: "greet".to_string(),
            params: vec![Param {
                name: "who".to_string(),
                constraint: TypeConstraint::Any,
            }],
            ret_type: None,
            body: Box::new(Stmt::Group {
                body: body.clone(),
                span: located.at(76, 4),
            }),
            redirects: vec![
                Redir::located(
                    Some(1),
                    RedirKind::File {
                        path: Expr::Word(located.word("log", 81)),
                        mode: FileMode::Append,
                    },
                    located.at(80, 5),
                )
                .expect("a located redirection"),
            ],
            span: located.at(76, 12),
        },
        Stmt::Break {
            count: Some(Arith::Literal(2)),
            span: located.at(90, 5),
        },
        Stmt::Continue {
            count: None,
            span: located.at(95, 8),
        },
        Stmt::Background(
            Box::new(Stmt::Pipeline(located.call_pipeline("sleep", &["1"], 100))),
            located.at(100, 7),
        ),
    ];

    let array = Assignment {
        target: AssignmentTarget::Variable("a".to_string()),
        value: AssignValue::Array(vec![
            ArrayElement {
                key: Some(located.word("0", 108)),
                value: located.word("zero", 110),
            },
            ArrayElement {
                key: Some(located.word_of(
                    vec![WordPart::Lit {
                        text: "foo bar".to_string(),
                        quote: QuoteKind::Double,
                    }],
                    115,
                    9,
                )),
                value: located.word("two", 125),
            },
            ArrayElement {
                key: None,
                value: located.word("one", 130),
            },
        ]),
        append: false,
        span: located.at(108, 10),
    };
    items.push(Stmt::Pipeline(located.pipeline(
        vec![located.stage(
            Some(Command::Simple(SimpleCommand {
                assignments: vec![array],
                name: None,
                args: Vec::new(),
                span: located.at(108, 10),
            })),
            Vec::new(),
            108,
            10,
        )],
        108,
        10,
    )));

    let element = Assignment {
        target: AssignmentTarget::Element {
            name: "a".to_string(),
            index: located.word("$i", 118),
        },
        value: AssignValue::Scalar(located.word("v", 120)),
        append: true,
        span: located.at(118, 5),
    };
    let associative = Assignment {
        target: AssignmentTarget::Element {
            name: "a".to_string(),
            index: located.word_of(
                vec![WordPart::Lit {
                    text: "foo bar".to_string(),
                    quote: QuoteKind::Double,
                }],
                122,
                9,
            ),
        },
        value: AssignValue::Scalar(located.word("w", 132)),
        append: false,
        span: located.at(122, 9),
    };
    let declaration = Argument::Assignment(Assignment {
        target: AssignmentTarget::Variable("x".to_string()),
        value: AssignValue::Scalar(located.word("1", 125)),
        append: false,
        span: located.at(123, 3),
    });
    items.push(Stmt::Pipeline(located.pipeline(
        vec![located.stage(
            Some(Command::Simple(SimpleCommand {
                assignments: vec![element, associative],
                name: Some(located.word("local", 118)),
                args: vec![declaration],
                span: located.at(118, 8),
            })),
            Vec::new(),
            118,
            8,
        )],
        118,
        8,
    )));

    let tildes = [
        Tilde::Home,
        Tilde::User("root".to_string()),
        Tilde::WorkingDir,
        Tilde::OldWorkingDir,
        Tilde::FromTop {
            n: 1,
            explicit_plus: true,
        },
        Tilde::FromTop {
            n: 2,
            explicit_plus: false,
        },
        Tilde::FromBottom { n: 0 },
    ];
    let arguments = tildes
        .into_iter()
        .map(|tilde| {
            let word = located.word_of(vec![WordPart::Tilde(tilde), located.lit("/x")], 130, 4);
            Argument::Word(Expr::Word(word))
        })
        .collect();
    items.push(Stmt::Pipeline(located.pipeline(
        vec![located.stage(
            Some(located.command("echo", arguments, 130)),
            Vec::new(),
            130,
            4,
        )],
        130,
        4,
    )));

    round_trip(&located.program(items));
}
