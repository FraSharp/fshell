// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Every parameter expansion the brush parser can produce lowers to its exact
//! IR name, indirection flag and operator, with the nested words keeping their
//! own quoting and pattern semantics.

use fshell_core::QuoteKind;
use fshell_ir::{
    Arith, CaseMode, Expr, ParamExpansion, ParamName, ParamOp, ReplaceMode, Stmt, TildeMode,
    TransformOp, Word, WordPart,
};

use super::support::{Lowered, round_trip};

type OpBuilder = fn(&Lowered, &str) -> ParamOp;
type Case<'a> = (&'a str, OpBuilder);
type DefaultCase<'a> = (&'a str, bool, OpBuilder);

fn parameter(lowered: &Lowered, source: &str) -> ParamExpansion {
    let Stmt::Pipeline(pipeline) = lowered.statement() else {
        unreachable!("the source lowers to one pipeline");
    };
    let Some(fshell_ir::Command::Simple(command)) = &pipeline.stages[0].command else {
        unreachable!("a simple command");
    };
    let Some(fshell_ir::Argument::Word(Expr::Word(word))) = command.args.first() else {
        unreachable!("one expanded argument: {:?}", command.args);
    };
    let [
        WordPart::Expr {
            expr,
            quote: QuoteKind::Unquoted,
        },
    ] = word.parts.as_slice()
    else {
        unreachable!("one unquoted parameter: {:?}", word.parts);
    };
    let Expr::Param(parameter) = expr.as_ref() else {
        unreachable!("a parameter expansion");
    };
    assert_eq!(parameter.span, lowered.span(source));
    parameter.as_ref().clone()
}

fn value_word(lowered: &Lowered, text: &str, source: &str) -> Word {
    lowered.word_at(text, QuoteKind::Unquoted, lowered.span(source))
}

fn value_word_none(lowered: &Lowered, source: &str) -> Word {
    value_word(lowered, "", source)
}

fn pattern_word(lowered: &Lowered, text: &str, source: &str) -> Word {
    let mut word = lowered.word_at(text, QuoteKind::Unquoted, lowered.span(source));
    word.tilde = TildeMode::None;
    word
}

fn pattern_word_none(lowered: &Lowered, source: &str) -> Word {
    pattern_word(lowered, "", source)
}

fn expected(
    name: ParamName,
    indirect: bool,
    op: ParamOp,
    lowered: &Lowered,
    source: &str,
) -> ParamExpansion {
    ParamExpansion {
        name,
        indirect,
        op,
        span: lowered.span(source),
    }
}

#[test]
fn short_parameters_lower_exactly() {
    for (source, name) in [
        ("$x", ParamName::Variable("x".to_string())),
        ("$1", ParamName::Positional(1)),
        ("$#", ParamName::PositionalCount),
        ("$?", ParamName::Status),
        ("$-", ParamName::OptionFlags),
        ("$$", ParamName::ProcessId),
        ("$!", ParamName::LastBackground),
        ("$0", ParamName::ShellName),
        ("$@", ParamName::AllPositional { join: false }),
        ("$*", ParamName::AllPositional { join: true }),
    ] {
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, source),
            expected(name, false, ParamOp::Value, &lowered, source),
            "parameter {source}"
        );
    }
}

#[test]
fn default_assign_error_and_alternative_forms_lower_exactly() {
    let cases: &[DefaultCase] = &[
        ("${x:-d}", false, |lowered, source| ParamOp::Default {
            colon: true,
            value: value_word(lowered, "d", source),
        }),
        ("${x-d}", false, |lowered, source| ParamOp::Default {
            colon: false,
            value: value_word(lowered, "d", source),
        }),
        ("${x:=d}", false, |lowered, source| ParamOp::Assign {
            colon: true,
            value: value_word(lowered, "d", source),
        }),
        ("${x=d}", false, |lowered, source| ParamOp::Assign {
            colon: false,
            value: value_word(lowered, "d", source),
        }),
        ("${x:?message}", false, |lowered, source| ParamOp::Error {
            colon: true,
            message: Some(value_word(lowered, "message", source)),
        }),
        ("${x?}", false, |lowered, source| ParamOp::Error {
            colon: false,
            message: Some(value_word_none(lowered, source)),
        }),
        ("${x:+alt}", false, |lowered, source| ParamOp::Alternative {
            colon: true,
            value: value_word(lowered, "alt", source),
        }),
        ("${x+alt}", false, |lowered, source| ParamOp::Alternative {
            colon: false,
            value: value_word(lowered, "alt", source),
        }),
    ];
    for (source, indirect, build) in cases {
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, source),
            expected(
                ParamName::Variable("x".to_string()),
                *indirect,
                build(&lowered, source),
                &lowered,
                source,
            ),
            "parameter {source}"
        );
    }

    let lowered = Lowered::new("echo ${!x}");
    assert_eq!(
        parameter(&lowered, "${!x}"),
        expected(
            ParamName::Variable("x".to_string()),
            true,
            ParamOp::Value,
            &lowered,
            "${!x}",
        )
    );

    let lowered = Lowered::new("echo ${x-}");
    assert_eq!(
        parameter(&lowered, "${x-}"),
        expected(
            ParamName::Variable("x".to_string()),
            false,
            ParamOp::Default {
                colon: false,
                value: value_word_none(&lowered, "${x-}"),
            },
            &lowered,
            "${x-}",
        )
    );
}

#[test]
fn length_substring_removal_replacement_and_case_forms_lower_exactly() {
    let cases: &[Case] = &[
        ("${#x}", |_, _| ParamOp::Length),
        ("${x%p}", |lowered, source| ParamOp::RemoveSuffix {
            longest: false,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x%%p}", |lowered, source| ParamOp::RemoveSuffix {
            longest: true,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x#p}", |lowered, source| ParamOp::RemovePrefix {
            longest: false,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x##p}", |lowered, source| ParamOp::RemovePrefix {
            longest: true,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x:1:2}", |_, _| ParamOp::Substring {
            offset: Box::new(Arith::Literal(1)),
            length: Some(Box::new(Arith::Literal(2))),
        }),
        ("${x^p}", |lowered, source| ParamOp::Case {
            mode: CaseMode::Upper,
            all: false,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x^^p}", |lowered, source| ParamOp::Case {
            mode: CaseMode::Upper,
            all: true,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x,p}", |lowered, source| ParamOp::Case {
            mode: CaseMode::Lower,
            all: false,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x,,p}", |lowered, source| ParamOp::Case {
            mode: CaseMode::Lower,
            all: true,
            pattern: Some(pattern_word(lowered, "p", source)),
        }),
        ("${x/p/r}", |lowered, source| ParamOp::Replace {
            pattern: pattern_word(lowered, "p", source),
            replacement: Some(value_word(lowered, "r", source)),
            mode: ReplaceMode::First,
        }),
        ("${x//p/r}", |lowered, source| ParamOp::Replace {
            pattern: pattern_word(lowered, "p", source),
            replacement: Some(value_word(lowered, "r", source)),
            mode: ReplaceMode::All,
        }),
        ("${x/#p/r}", |lowered, source| ParamOp::Replace {
            pattern: pattern_word(lowered, "p", source),
            replacement: Some(value_word(lowered, "r", source)),
            mode: ReplaceMode::Prefix,
        }),
        ("${x/%p/r}", |lowered, source| ParamOp::Replace {
            pattern: pattern_word(lowered, "p", source),
            replacement: Some(value_word(lowered, "r", source)),
            mode: ReplaceMode::Suffix,
        }),
        ("${x/p}", |lowered, source| ParamOp::Replace {
            pattern: pattern_word(lowered, "p", source),
            replacement: None,
            mode: ReplaceMode::First,
        }),
    ];
    for (source, build) in cases {
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, source),
            expected(
                ParamName::Variable("x".to_string()),
                false,
                build(&lowered, source),
                &lowered,
                source,
            ),
            "parameter {source}"
        );
    }

    let lowered = Lowered::new("echo ${x:1:2}");
    assert_eq!(
        parameter(&lowered, "${x:1:2}"),
        expected(
            ParamName::Variable("x".to_string()),
            false,
            ParamOp::Substring {
                offset: Box::new(Arith::Literal(1)),
                length: Some(Box::new(Arith::Literal(2))),
            },
            &lowered,
            "${x:1:2}",
        )
    );

    let lowered = Lowered::new("echo ${x:$i}");
    let ParamOp::Substring { offset, .. } = parameter(&lowered, "${x:$i}").op else {
        unreachable!("a substring expansion");
    };
    assert!(matches!(*offset, Arith::Deferred(_)));

    let lowered = Lowered::new("echo ${x^^}");
    assert_eq!(
        parameter(&lowered, "${x^^}").op,
        ParamOp::Case {
            mode: CaseMode::Upper,
            all: true,
            pattern: Some(pattern_word_none(&lowered, "${x^^}")),
        }
    );
}

#[test]
fn at_transforms_and_variable_name_forms_lower_exactly() {
    let transforms = [
        ("u", TransformOp::CapitalizeInitial),
        ("U", TransformOp::ToUpperCase),
        ("L", TransformOp::ToLowerCase),
        ("E", TransformOp::ExpandEscapeSequences),
        ("P", TransformOp::PromptExpand),
        ("Q", TransformOp::Quoted),
        ("A", TransformOp::ToAssignmentLogic),
        ("a", TransformOp::ToAttributeFlags),
        (
            "K",
            TransformOp::QuoteWithArraysExpanded {
                separate_words: false,
            },
        ),
        (
            "k",
            TransformOp::QuoteWithArraysExpanded {
                separate_words: true,
            },
        ),
    ];
    for (letter, transform) in transforms {
        let source = format!("${{x@{letter}}}");
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, &source),
            expected(
                ParamName::Variable("x".to_string()),
                false,
                ParamOp::Transform(transform),
                &lowered,
                &source,
            ),
            "parameter {source}"
        );
    }

    let lowered = Lowered::new("echo ${!pre*}");
    assert_eq!(
        parameter(&lowered, "${!pre*}"),
        expected(
            ParamName::NamesWithPrefix {
                prefix: "pre".to_string(),
                join: true,
            },
            false,
            ParamOp::Value,
            &lowered,
            "${!pre*}",
        )
    );
    let lowered = Lowered::new("echo ${!pre@}");
    assert_eq!(
        parameter(&lowered, "${!pre@}"),
        expected(
            ParamName::NamesWithPrefix {
                prefix: "pre".to_string(),
                join: false,
            },
            false,
            ParamOp::Value,
            &lowered,
            "${!pre@}",
        )
    );
}

#[test]
fn arrays_elements_and_member_keys_lower_exactly() {
    let lowered = Lowered::new("echo ${a[1]}");
    let expansion = parameter(&lowered, "${a[1]}");
    assert_eq!(
        expansion.name,
        ParamName::Element {
            name: "a".to_string(),
            index: pattern_word(&lowered, "1", "${a[1]}"),
        }
    );
    assert_eq!(expansion.op, ParamOp::Value);

    for (source, join) in [("${a[@]}", false), ("${a[*]}", true)] {
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, source),
            expected(
                ParamName::Elements {
                    name: "a".to_string(),
                    join,
                },
                false,
                ParamOp::Value,
                &lowered,
                source,
            )
        );
    }

    for (source, join) in [("${!a[@]}", false), ("${!a[*]}", true)] {
        let lowered = Lowered::new(&format!("echo {source}"));
        assert_eq!(
            parameter(&lowered, source),
            expected(
                ParamName::Keys {
                    name: "a".to_string(),
                    join,
                },
                false,
                ParamOp::Value,
                &lowered,
                source,
            )
        );
    }
    round_trip(&lowered.program);
}
