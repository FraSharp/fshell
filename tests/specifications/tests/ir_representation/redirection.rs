// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Redirection representation: every redirection and descriptor form survives
//! a JSON round trip with its structure, including here-document delimiters.

use fshell_core::QuoteKind;
use fshell_ir::{
    Descriptor, DupDirection, Expr, FileMode, ParamExpansion, ParamName, ParamOp, Redir, RedirKind,
    Stmt, WordPart,
};

use super::support::{Located, round_trip};

/// Every redirection form has a node: both-streams writes, clobbering,
/// duplicated, moved, closed and dynamic descriptors, here-documents with
/// structured content, here-strings, and a redirection whose parser recorded
/// no location.
#[test]
fn every_redirection_form_round_trips() {
    let located = Located::new();
    let mut redirects = Vec::new();
    for (kind, fd, offset) in [
        (
            RedirKind::Both {
                path: Expr::Word(located.word("log", 0)),
                append: false,
            },
            None,
            0,
        ),
        (
            RedirKind::Both {
                path: Expr::Word(located.word("log", 2)),
                append: true,
            },
            None,
            2,
        ),
        (
            RedirKind::File {
                path: Expr::Word(located.word("out", 4)),
                mode: FileMode::Clobber,
            },
            Some(1),
            4,
        ),
        (
            RedirKind::File {
                path: Expr::Word(located.word("in", 6)),
                mode: FileMode::Read,
            },
            Some(0),
            6,
        ),
        (
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Fd(3),
            },
            Some(2),
            8,
        ),
        (
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Move(2),
            },
            Some(1),
            10,
        ),
        (
            RedirKind::Dup {
                direction: DupDirection::Output,
                target: Descriptor::Close,
            },
            Some(3),
            12,
        ),
        (
            RedirKind::Dup {
                direction: DupDirection::Input,
                target: Descriptor::Dynamic(located.word("$fd", 14)),
            },
            Some(0),
            14,
        ),
        (
            RedirKind::Heredoc {
                delimiter: located.word_of(
                    vec![WordPart::Expr {
                        expr: Box::new(Expr::Param(Box::new(ParamExpansion {
                            name: ParamName::Variable("var".to_string()),
                            indirect: false,
                            op: ParamOp::Value,
                            span: located.at(22, 1),
                        }))),
                        quote: QuoteKind::Unquoted,
                    }],
                    16,
                    4,
                ),
                content: located.word_of(
                    vec![
                        located.lit("hello "),
                        WordPart::Expr {
                            expr: Box::new(Expr::Param(Box::new(ParamExpansion {
                                name: ParamName::Variable("name".to_string()),
                                indirect: false,
                                op: ParamOp::Value,
                                span: located.at(22, 1),
                            }))),
                            quote: QuoteKind::Double,
                        },
                    ],
                    20,
                    6,
                ),
                strip_tabs: true,
                quoted: false,
            },
            None,
            16,
        ),
        (
            RedirKind::Heredoc {
                delimiter: located.word_of(
                    vec![WordPart::Lit {
                        text: "$var".to_string(),
                        quote: QuoteKind::Single,
                    }],
                    24,
                    4,
                ),
                content: located.word("literal $var", 28),
                strip_tabs: false,
                quoted: true,
            },
            None,
            24,
        ),
        (
            RedirKind::HereString(Expr::Word(located.word("hi", 18))),
            None,
            18,
        ),
    ] {
        redirects
            .push(Redir::located(fd, kind, located.at(offset, 2)).expect("a located redirection"));
    }
    redirects.push(Redir::without_source(
        None,
        RedirKind::File {
            path: Expr::Word(located.word("lost", 20)),
            mode: FileMode::Append,
        },
        "brush records no span for a redirection",
    ));
    let stage = located.stage(Some(located.call("cat", &[], 0)), redirects, 0, 22);

    round_trip(&located.program(vec![Stmt::Pipeline(located.pipeline(vec![stage], 0, 22))]));
}
