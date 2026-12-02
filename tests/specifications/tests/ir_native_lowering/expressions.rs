// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Exact IR for every native expression form.

use fshell_core::{BinOp, ProcessSubstDirection, QuoteKind, Span, Val};
use fshell_ir::{Argument, Command, Expr, SplitMode, Stmt, TildeMode, VarModifier, Word, WordPart};

use super::support::{Lowered, assert_expression, assert_let_value, assert_modifier};

#[test]
fn primitive_expressions_keep_their_value_and_location() {
    assert_expression("null", |_, span| Expr::Value(Val::Null, span.clone()));
    assert_expression("true", |_, span| Expr::Value(Val::Bool(true), span.clone()));
    assert_expression("42", |_, span| Expr::Value(Val::Int(42), span.clone()));
    assert_expression("1.5", |_, span| Expr::Value(Val::Float(1.5), span.clone()));
}

#[test]
fn words_keep_every_fragment_and_native_semantics() {
    assert_expression("\"a${x}b\"", |_, span| {
        Expr::Word(
            Word::new(
                vec![
                    WordPart::Lit {
                        text: "a".to_string(),
                        quote: QuoteKind::Double,
                    },
                    WordPart::Expr {
                        expr: Box::new(Expr::Var {
                            name: "x".to_string(),
                            span: span.clone(),
                        }),
                        quote: QuoteKind::Double,
                    },
                    WordPart::Lit {
                        text: "b".to_string(),
                        quote: QuoteKind::Double,
                    },
                ],
                span.clone(),
            )
            .expect("a non-empty word"),
        )
    });
    assert_expression("\"\"", |_, span| {
        let word = Word {
            parts: vec![WordPart::Lit {
                text: String::new(),
                quote: QuoteKind::Unquoted,
            }],
            split: SplitMode::Never,
            glob: false,
            tilde: TildeMode::None,
            span: span.clone(),
        };
        Expr::Word(word)
    });
    let lowered = Lowered::new("echo '*.rs'");
    let Stmt::Expr(Expr::Pipeline(pipeline), _) = &lowered.program.items[0] else {
        unreachable!("echo lowers to a pipeline");
    };
    let Some(Command::Simple(command)) = &pipeline.stages[0].command else {
        unreachable!("echo is a simple command");
    };
    let Some(Argument::Word(Expr::Word(word))) = command.args.first() else {
        unreachable!("the argument is a word");
    };
    assert_eq!(word.split, SplitMode::Never);
    assert!(!word.glob);
    assert_eq!(word.tilde, TildeMode::None);
    assert_eq!(
        word.parts,
        vec![WordPart::Lit {
            text: "*.rs".to_string(),
            quote: QuoteKind::Single,
        }]
    );
}

#[test]
fn native_expressions_lower_to_their_own_nodes() {
    assert_expression("$name", |_, span| Expr::Var {
        name: "name".to_string(),
        span: span.clone(),
    });
    assert_expression("[1, 2]", |lowered, span| Expr::List {
        elements: vec![
            Expr::Value(Val::Int(1), lowered.span("1")),
            Expr::Value(Val::Int(2), lowered.span("2")),
        ],
        span: span.clone(),
    });
    assert_expression("{a: 1}", |lowered, span| Expr::Map {
        entries: vec![("a".to_string(), Expr::Value(Val::Int(1), lowered.span("1")))],
        span: span.clone(),
    });
    assert_expression("!true", |_, span| {
        Expr::Not(
            Box::new(Expr::Value(Val::Bool(true), span.clone())),
            span.clone(),
        )
    });
    assert_expression("-(1)", |lowered, span| {
        Expr::Neg(
            Box::new(Expr::Value(Val::Int(1), lowered.span("1"))),
            span.clone(),
        )
    });
    assert_expression("x.y", |_, span| Expr::Member {
        expr: Box::new(Expr::Ident {
            name: "x".to_string(),
            span: span.clone(),
        }),
        member: "y".to_string(),
        span: span.clone(),
    });
}

#[test]
fn binary_operators_keep_the_operator_and_operands() {
    assert_expression("1 + 2", |_, span| Expr::Binary {
        op: BinOp::Add,
        lhs: Box::new(Expr::Value(Val::Int(1), span.clone())),
        rhs: Box::new(Expr::Value(Val::Int(2), span.clone())),
        span: span.clone(),
    });
    let lowered = Lowered::new("let m = \"hello\" ~ \"^h\"");
    assert!(matches!(
        &lowered.program.items[0],
        Stmt::Let {
            value: Expr::Binary {
                op: BinOp::ReMatch,
                ..
            },
            ..
        }
    ));
}

#[test]
fn pipelines_and_substitutions_lower_as_expression_nodes() {
    assert_expression("echo hi", |lowered, _| {
        let mut pipeline = lowered.pipeline("echo hi", "echo");
        let Some(Command::Simple(command)) = &mut pipeline.stages[0].command else {
            unreachable!("echo is a simple command");
        };
        command.args.push(Argument::Word(Expr::Word(lowered.word_at(
            "hi",
            QuoteKind::Unquoted,
            lowered.span("echo hi"),
        ))));
        Expr::Pipeline(pipeline)
    });
    assert_expression("$(echo hi)", |lowered, span| Expr::Subst {
        body: vec![Stmt::Expr(
            Expr::Pipeline({
                let mut pipeline = lowered.pipeline("echo hi", "echo");
                let Some(Command::Simple(command)) = &mut pipeline.stages[0].command else {
                    unreachable!("echo is a simple command");
                };
                command.args.push(Argument::Word(Expr::Word(lowered.word_at(
                    "hi",
                    QuoteKind::Unquoted,
                    lowered.span("echo hi"),
                ))));
                pipeline
            }),
            lowered.span("echo hi"),
        )],
        span: span.clone(),
    });
    let proc_sub = |lowered: &Lowered, span: &Span, direction| {
        let mut pipeline = lowered.with_arg(lowered.pipeline("echo hi", "echo"), "echo hi", "hi");
        pipeline.span = span.clone();
        Expr::ProcSub {
            direction,
            body: vec![Stmt::Pipeline(pipeline)],
            span: span.clone(),
        }
    };
    assert_expression("<(echo hi)", |lowered, span| {
        proc_sub(lowered, span, ProcessSubstDirection::Input)
    });
    assert_expression(">(echo hi)", |lowered, span| {
        proc_sub(lowered, span, ProcessSubstDirection::Output)
    });
}

#[test]
fn inline_pipelines_and_arithmetic_expansions_lower_exactly() {
    assert_let_value("let x = $| echo hi |", |lowered, _| {
        let mut pipeline = lowered.with_arg(lowered.pipeline("echo hi", "echo"), "echo hi", "hi");
        pipeline.span = lowered.span("$| echo hi |");
        Expr::InlinePipeline(pipeline)
    });
    assert_let_value("let x = $((1 + 2))", |lowered, _| {
        let span = lowered.span("$((1 + 2))");
        Expr::ArithExpansion(
            Box::new(Expr::Word(lowered.word_at(
                "1 + 2",
                QuoteKind::Double,
                span.clone(),
            ))),
            span,
        )
    });
}

#[test]
fn native_quote_forms_lower_to_literal_words() {
    assert_let_value("let x = $'a\\n'", |lowered, _| {
        let span = lowered.span("$'a\\n'");
        Expr::Word(lowered.word_at("a\n", QuoteKind::Single, span))
    });
}

#[test]
fn native_variable_modifiers_lower_each_operation() {
    assert_modifier("let x = ${p:t}", "${p:t}", |_, _| VarModifier::Tail);
    assert_modifier("let x = ${p:h}", "${p:h}", |_, _| VarModifier::Head);
    assert_modifier("let x = ${p:r}", "${p:r}", |_, _| VarModifier::Root);
    assert_modifier("let x = ${p:e}", "${p:e}", |_, _| VarModifier::Extension);
    assert_modifier("let x = ${p:-\"d\"}", "${p:-\"d\"}", |lowered, span| {
        VarModifier::Default(Box::new(Expr::Word(lowered.word_at(
            "d",
            QuoteKind::Double,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p:=\"d\"}", "${p:=\"d\"}", |lowered, span| {
        VarModifier::AssignDefault(Box::new(Expr::Word(lowered.word_at(
            "d",
            QuoteKind::Double,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p:?\"m\"}", "${p:?\"m\"}", |lowered, span| {
        VarModifier::ErrorIfUnset(Box::new(Expr::Word(lowered.word_at(
            "m",
            QuoteKind::Double,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p:+\"a\"}", "${p:+\"a\"}", |lowered, span| {
        VarModifier::Alternate(Box::new(Expr::Word(lowered.word_at(
            "a",
            QuoteKind::Double,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p:1:2}", "${p:1:2}", |_, _| {
        VarModifier::Substring {
            offset: 1,
            length: Some(2),
        }
    });
    assert_modifier("let x = ${p#pat}", "${p#pat}", |lowered, span| {
        VarModifier::ShortestPrefix(Box::new(Expr::Word(lowered.word_at(
            "pat",
            QuoteKind::Unquoted,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p##pat}", "${p##pat}", |lowered, span| {
        VarModifier::LongestPrefix(Box::new(Expr::Word(lowered.word_at(
            "pat",
            QuoteKind::Unquoted,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p%pat}", "${p%pat}", |lowered, span| {
        VarModifier::ShortestSuffix(Box::new(Expr::Word(lowered.word_at(
            "pat",
            QuoteKind::Unquoted,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p%%pat}", "${p%%pat}", |lowered, span| {
        VarModifier::LongestSuffix(Box::new(Expr::Word(lowered.word_at(
            "pat",
            QuoteKind::Unquoted,
            span.clone(),
        ))))
    });
    assert_modifier("let x = ${p/pat/rep}", "${p/pat/rep}", |lowered, span| {
        VarModifier::Replace {
            pattern: Box::new(Expr::Word(lowered.word_at(
                "pat",
                QuoteKind::Unquoted,
                span.clone(),
            ))),
            replacement: Box::new(Expr::Word(lowered.word_at(
                "rep",
                QuoteKind::Unquoted,
                span.clone(),
            ))),
            global: false,
        }
    });
    assert_modifier("let x = ${p//pat/rep}", "${p//pat/rep}", |lowered, span| {
        VarModifier::Replace {
            pattern: Box::new(Expr::Word(lowered.word_at(
                "pat",
                QuoteKind::Unquoted,
                span.clone(),
            ))),
            replacement: Box::new(Expr::Word(lowered.word_at(
                "rep",
                QuoteKind::Unquoted,
                span.clone(),
            ))),
            global: true,
        }
    });
    assert_modifier("let x = ${#p}", "${#p}", |_, _| VarModifier::StringLength);
    assert_modifier("let x = ${p:u}", "${p:u}", |_, _| VarModifier::Upper);
    assert_modifier("let x = ${p:l}", "${p:l}", |_, _| VarModifier::Lower);
}

#[test]
fn native_if_expression_lowers_with_its_branches() {
    assert_expression("if true { 1 } else { 2 }", |lowered, span| Expr::If {
        condition: Box::new(Expr::Value(Val::Bool(true), span.clone())),
        then_body: vec![Stmt::Expr(
            Expr::Value(Val::Int(1), lowered.span("1")),
            lowered.span("1"),
        )],
        else_body: Some(vec![Stmt::Expr(
            Expr::Value(Val::Int(2), lowered.span("2")),
            lowered.span("2"),
        )]),
        span: span.clone(),
    });
}
