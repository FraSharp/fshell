// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Exact IR for each POSIX construct: words, assignments, redirections,
//! compound commands, functions, tests, timing, coprocesses and process
//! substitution.

use fshell_core::{ProcessSubstDirection, QuoteKind};
use fshell_ir::{
    AndOrOp, Argument, Arith, ArithBinary, ArithPlace, ArithUnary, AssignValue, AssignmentTarget,
    BinaryPredicate, CaseTerminator, Command, Condition, Descriptor, DupDirection, Expr, FileMode,
    ForIter, ParamName, ParamOp, Redir, RedirKind, SimpleCommand, Stage, Stmt, TestExpr, TildeMode,
    Timed, UnaryPredicate, Word, WordPart,
};

use super::support::{Lowered, round_trip};

fn stages(lowered: &Lowered) -> &[Stage] {
    let Stmt::Pipeline(pipeline) = lowered.statement() else {
        unreachable!(
            "the source lowers to one pipeline: {:?}",
            lowered.statement()
        );
    };
    &pipeline.stages
}

fn simple(lowered: &Lowered) -> &SimpleCommand {
    let [stage] = stages(lowered) else {
        unreachable!("the source lowers to one stage");
    };
    let Some(Command::Simple(command)) = &stage.command else {
        unreachable!("the stage lowers to a simple command: {stage:?}");
    };
    command
}

fn compound(lowered: &Lowered) -> &Stmt {
    let [stage] = stages(lowered) else {
        unreachable!("the source lowers to one stage");
    };
    let Some(Command::Compound(statement)) = &stage.command else {
        unreachable!("the stage lowers to a compound command: {stage:?}");
    };
    statement
}

fn word_span(lowered: &Lowered, text: &str) -> Word {
    lowered.word(text)
}

fn assignment_word(lowered: &Lowered, text: &str, value: &str, quote: QuoteKind) -> Word {
    let mut word = lowered.word_at(value, quote, lowered.span(text));
    word.tilde = TildeMode::AfterColon;
    word
}

#[test]
fn a_simple_command_keeps_quoting_splitting_and_globbing() {
    let lowered = Lowered::new("echo \"hi there\" *.rs");
    let command = simple(&lowered);
    let mut glob = lowered.word("*.rs");
    glob.glob = true;
    assert_eq!(
        command,
        &SimpleCommand {
            assignments: Vec::new(),
            name: Some(word_span(&lowered, "echo")),
            args: vec![
                Argument::Word(Expr::Word(lowered.word_at(
                    "hi there",
                    QuoteKind::Double,
                    lowered.span("\"hi there\""),
                ))),
                Argument::Word(Expr::Word(glob)),
            ],
            span: lowered.span("echo \"hi there\" *.rs"),
        }
    );
    round_trip(&lowered.program);
}

#[test]
fn assignments_keep_append_arrays_and_assignment_expansion_properties() {
    let lowered = Lowered::new("A=1 B=\"a b\" cmd arg");
    let command = simple(&lowered);
    let assignment = |name: &str, text: &str, value: &str, quote| fshell_ir::Assignment {
        target: AssignmentTarget::Variable(name.to_string()),
        value: AssignValue::Scalar(assignment_word(&lowered, text, value, quote)),
        append: false,
        span: lowered.span(text),
    };
    let first = assignment("A", "A=1", "1", QuoteKind::Unquoted);
    let second = assignment("B", "B=\"a b\"", "a b", QuoteKind::Double);
    assert_eq!(command.assignments, vec![first, second]);
    assert_eq!(command.name, Some(word_span(&lowered, "cmd")));
    assert_eq!(
        command.args,
        vec![Argument::Word(Expr::Word(word_span(&lowered, "arg")))]
    );

    let lowered = Lowered::new("A=(one two) D+=(z)");
    let command = simple(&lowered);
    let element = |value: &str, span: &str| fshell_ir::ArrayElement {
        key: None,
        value: assignment_word(&lowered, span, value, QuoteKind::Unquoted),
    };
    assert_eq!(
        command.assignments,
        vec![
            fshell_ir::Assignment {
                target: AssignmentTarget::Variable("A".to_string()),
                value: AssignValue::Array(vec![
                    element("one", "A=(one two)"),
                    element("two", "A=(one two)")
                ]),
                append: false,
                span: lowered.span("A=(one two)"),
            },
            fshell_ir::Assignment {
                target: AssignmentTarget::Variable("D".to_string()),
                value: AssignValue::Array(vec![element("z", "D+=(z)")]),
                append: true,
                span: lowered.span("D+=(z)"),
            },
        ]
    );
    round_trip(&lowered.program);
}

#[test]
fn every_redirection_form_lowers_exactly() {
    let lowered = Lowered::new("echo hi >out 2>&1 3>&- 4>&1- >|clobber &>both &>>app");
    let note = "brush records no span for a redirection";
    let path = |text: &str, mode| RedirKind::File {
        path: Expr::Word(lowered.word_at(text, QuoteKind::Unquoted, lowered.span(text))),
        mode,
    };
    assert_eq!(
        stages(&lowered)[0].redirects,
        vec![
            Redir::without_source(None, path("out", FileMode::Write), note),
            Redir::without_source(
                Some(2),
                RedirKind::Dup {
                    direction: DupDirection::Output,
                    target: Descriptor::Fd(1),
                },
                note,
            ),
            Redir::without_source(
                Some(3),
                RedirKind::Dup {
                    direction: DupDirection::Output,
                    target: Descriptor::Close,
                },
                note,
            ),
            Redir::without_source(
                Some(4),
                RedirKind::Dup {
                    direction: DupDirection::Output,
                    target: Descriptor::Move(1),
                },
                note,
            ),
            Redir::without_source(None, path("clobber", FileMode::Clobber), note),
            Redir::without_source(
                None,
                RedirKind::Both {
                    path: Expr::Word(lowered.word_at(
                        "both",
                        QuoteKind::Unquoted,
                        lowered.span("both"),
                    )),
                    append: false,
                },
                note,
            ),
            Redir::without_source(
                None,
                RedirKind::Both {
                    path: Expr::Word(lowered.word_at(
                        "app",
                        QuoteKind::Unquoted,
                        lowered.span("app"),
                    )),
                    append: true,
                },
                note,
            ),
        ]
    );
    let lowered = Lowered::new("cat <<< hello");
    let [redirect] = stages(&lowered)[0].redirects.as_slice() else {
        unreachable!("one here-string");
    };
    assert_eq!(
        redirect.kind,
        RedirKind::HereString(Expr::Word(lowered.word_at(
            "hello",
            QuoteKind::Unquoted,
            lowered.span("hello"),
        )))
    );

    round_trip(&lowered.program);
}

#[test]
fn here_documents_keep_the_delimiter_body_and_expansion_flag() {
    let source = "cat <<EOF\nhello $name\nEOF\n";
    let lowered = Lowered::new(source);
    let [redir] = stages(&lowered)[0].redirects.as_slice() else {
        unreachable!("one here-document");
    };
    let RedirKind::Heredoc {
        delimiter,
        content,
        strip_tabs,
        quoted,
    } = &redir.kind
    else {
        unreachable!("a here-document: {:?}", redir.kind);
    };
    assert!(!strip_tabs);
    assert!(!quoted);
    assert_eq!(delimiter.parts, lowered.word("EOF").parts);
    assert_eq!(content.parts.len(), 3);
    assert_eq!(
        content.parts[1],
        WordPart::Expr {
            expr: Box::new(Expr::Param(Box::new(fshell_ir::ParamExpansion {
                name: ParamName::Variable("name".to_string()),
                indirect: false,
                op: ParamOp::Value,
                span: lowered.span("$name"),
            }))),
            quote: QuoteKind::Double,
        }
    );
    assert_eq!(content.split, fshell_ir::SplitMode::Never);
    assert!(!content.glob);
    assert_eq!(content.tilde, TildeMode::None);
    round_trip(&lowered.program);
}

#[test]
fn brace_groups_subshells_and_loops_lower_exactly() {
    let lowered = Lowered::new("{ echo hi; }");
    assert_eq!(
        compound(&lowered),
        &Stmt::Group {
            body: vec![Stmt::Pipeline(fshell_ir::Pipeline {
                timed: None,
                negated: false,
                stages: vec![Stage {
                    command: Some(Command::Simple(SimpleCommand {
                        assignments: Vec::new(),
                        name: Some(word_span(&lowered, "echo")),
                        args: vec![Argument::Word(Expr::Word(word_span(&lowered, "hi")))],
                        span: lowered.span("echo hi"),
                    })),
                    redirects: Vec::new(),
                    span: lowered.span("echo hi"),
                }],
                span: lowered.span("echo hi"),
            })],
            span: lowered.span("{ echo hi; }"),
        }
    );

    let lowered = Lowered::new("(echo hi)");
    let Stmt::Subshell { body, span } = compound(&lowered) else {
        unreachable!("a subshell");
    };
    assert_eq!(body.len(), 1);
    assert_eq!(*span, lowered.span("(echo hi)"));

    let lowered = Lowered::new("for i in a b; do echo $i; done");
    let Stmt::For {
        var, iter, body, ..
    } = compound(&lowered)
    else {
        unreachable!("a for loop");
    };
    assert_eq!(var, "i");
    let ForIter::Words(words) = iter else {
        unreachable!("explicit words");
    };
    assert_eq!(words, &[word_span(&lowered, "a"), word_span(&lowered, "b")]);
    assert_eq!(body.len(), 1);

    let lowered = Lowered::new("for i; do echo $i; done");
    let Stmt::For { iter, .. } = compound(&lowered) else {
        unreachable!("a for loop");
    };
    assert_eq!(iter, &ForIter::Positional);

    let lowered = Lowered::new("while true; do echo hi; done");
    let Stmt::While { cond, body, .. } = compound(&lowered) else {
        unreachable!("a while loop");
    };
    assert!(matches!(cond, Condition::Status(items) if items.len() == 1));
    assert_eq!(body.len(), 1);

    let lowered = Lowered::new("until false; do echo hi; done");
    let Stmt::Until { cond, body, .. } = compound(&lowered) else {
        unreachable!("an until loop");
    };
    assert!(matches!(cond, Condition::Status(items) if items.len() == 1));
    assert_eq!(body.len(), 1);
    round_trip(&lowered.program);
}

#[test]
fn if_else_chains_and_case_terminators_lower_exactly() {
    let lowered =
        Lowered::new("if true; then echo yes; elif false; then echo no; else echo other; fi");
    let Stmt::If {
        cond,
        then_body,
        elses,
        span,
    } = compound(&lowered)
    else {
        unreachable!("an if clause");
    };
    assert!(matches!(cond, Condition::Status(items) if items.len() == 1));
    assert_eq!(then_body.len(), 1);
    assert_eq!(elses.len(), 2);
    assert!(elses[0].cond.is_some());
    assert!(elses[1].cond.is_none());
    assert_eq!(*span, lowered.span("if"));

    let lowered = Lowered::new("case $x in a) echo one;; b) echo two;& c) echo three;;& esac");
    let Stmt::Case {
        subject,
        arms,
        span,
    } = compound(&lowered)
    else {
        unreachable!("a case clause");
    };
    let [WordPart::Expr { expr, quote }] = subject.parts.as_slice() else {
        unreachable!("a parameter subject: {:?}", subject.parts);
    };
    assert_eq!(*quote, QuoteKind::Unquoted);
    assert_eq!(
        expr.as_ref(),
        &Expr::Param(Box::new(fshell_ir::ParamExpansion {
            name: ParamName::Variable("x".to_string()),
            indirect: false,
            op: ParamOp::Value,
            span: lowered.span("$x"),
        }))
    );
    assert_eq!(subject.split, fshell_ir::SplitMode::Never);
    assert!(!subject.glob);
    assert_eq!(subject.tilde, TildeMode::Leading);
    assert_eq!(arms.len(), 3);
    assert_eq!(arms[0].terminator, CaseTerminator::Break);
    assert_eq!(arms[1].terminator, CaseTerminator::FallThrough);
    assert_eq!(arms[2].terminator, CaseTerminator::Continue);
    assert_eq!(
        *span,
        lowered.span("case $x in a) echo one;; b) echo two;& c) echo three;;& esac")
    );
    round_trip(&lowered.program);
}

#[test]
fn functions_keep_their_body_and_redirects() {
    let lowered = Lowered::new("f() { echo hi; } >log");
    let Stmt::FnDef {
        name,
        params,
        ret_type,
        body,
        redirects,
        span,
    } = compound(&lowered)
    else {
        unreachable!("a function definition");
    };
    assert_eq!(name, "f");
    assert!(params.is_empty());
    assert!(ret_type.is_none());
    assert!(matches!(body.as_ref(), Stmt::Group { .. }));
    assert_eq!(redirects.len(), 1);
    assert_eq!(*span, lowered.span("f() { echo hi; }"));
    round_trip(&lowered.program);
}

#[test]
fn tests_arithmetic_timing_and_coprocesses_lower_exactly() {
    let lowered = Lowered::new("[[ -f file && $x == a* ]]");
    let Stmt::Test { expr, span } = compound(&lowered) else {
        unreachable!("an extended test");
    };
    let test_word = |text: &str| lowered.word(text);
    assert_eq!(
        expr,
        &TestExpr::And(
            Box::new(TestExpr::Unary {
                predicate: UnaryPredicate::FileExistsAndIsRegularFile,
                operand: test_word("file"),
            }),
            Box::new(TestExpr::Binary {
                predicate: BinaryPredicate::StringExactlyMatchesPattern,
                lhs: {
                    let mut word = lowered.word_at("$x", QuoteKind::Unquoted, lowered.span("$x"));
                    word.parts = vec![WordPart::Expr {
                        expr: Box::new(Expr::Param(Box::new(fshell_ir::ParamExpansion {
                            name: ParamName::Variable("x".to_string()),
                            indirect: false,
                            op: ParamOp::Value,
                            span: lowered.span("$x"),
                        }))),
                        quote: QuoteKind::Unquoted,
                    }];
                    word.split = fshell_ir::SplitMode::Never;
                    word.glob = false;
                    word
                },
                rhs: test_word("a*"),
            }),
        )
    );
    assert_eq!(*span, lowered.span("[[ -f file && $x == a* ]]"));

    let lowered = Lowered::new("((x = 1 + 2 * 3))");
    let Stmt::Arith { expr, .. } = compound(&lowered) else {
        unreachable!("an arithmetic command");
    };
    assert_eq!(
        expr,
        &Arith::Assign {
            target: ArithPlace::Variable("x".to_string()),
            value: Box::new(Arith::Binary {
                op: ArithBinary::Add,
                lhs: Box::new(Arith::Literal(1)),
                rhs: Box::new(Arith::Binary {
                    op: ArithBinary::Multiply,
                    lhs: Box::new(Arith::Literal(2)),
                    rhs: Box::new(Arith::Literal(3)),
                }),
            }),
        }
    );

    let lowered = Lowered::new("time -p echo hi");
    let Stmt::Pipeline(pipeline) = lowered.statement() else {
        unreachable!("a timed pipeline");
    };
    assert_eq!(pipeline.timed, Some(Timed::Posix));
    assert!(!pipeline.negated);

    let lowered = Lowered::new("time echo hi");
    let Stmt::Pipeline(pipeline) = lowered.statement() else {
        unreachable!("a timed pipeline");
    };
    assert_eq!(pipeline.timed, Some(Timed::Default));
    assert!(!pipeline.negated);

    let lowered = Lowered::new("! echo hi");
    let Stmt::Pipeline(pipeline) = lowered.statement() else {
        unreachable!("a negated pipeline");
    };
    assert_eq!(pipeline.timed, None);
    assert!(pipeline.negated);

    let lowered = Lowered::new("coproc NAME { echo hi; }");
    let Stmt::Coprocess {
        name,
        body,
        redirects,
        span,
    } = compound(&lowered)
    else {
        unreachable!("a coprocess");
    };
    assert_eq!(name, &Some(word_span(&lowered, "NAME")));
    assert!(
        matches!(body.as_ref(), Command::Compound(statement) if matches!(statement.as_ref(), Stmt::Group { .. }))
    );
    assert!(redirects.is_empty());
    assert_eq!(*span, lowered.span("coproc NAME { echo hi; }"));

    let lowered = Lowered::new("for ((i=0; i<3; i++)); do echo $i; done");
    let Stmt::ArithFor {
        init, cond, update, ..
    } = compound(&lowered)
    else {
        unreachable!("an arithmetic for");
    };
    assert!(matches!(init, Some(Arith::Assign { .. })));
    assert!(matches!(
        cond,
        Some(Arith::Binary {
            op: ArithBinary::LessThan,
            ..
        })
    ));
    assert!(matches!(update, Some(Arith::IncDec { .. })));

    let lowered = Lowered::new("echo $((1 ? 2 : 3))");
    let command = simple(&lowered);
    let Some(Argument::Word(Expr::Word(word))) = command.args.first() else {
        unreachable!("an arithmetic argument");
    };
    assert!(matches!(
        word.parts.as_slice(),
        [WordPart::Expr { expr, .. }]
            if matches!(expr.as_ref(), Expr::Arith(arithmetic, _)
                if matches!(arithmetic.as_ref(), Arith::Ternary { .. }))
    ));
    let lowered = Lowered::new("((x = $y + 1))");
    let Stmt::Arith { expr, .. } = compound(&lowered) else {
        unreachable!("a deferred arithmetic command");
    };
    assert!(matches!(expr, Arith::Deferred(_)));
    let lowered = Lowered::new("echo $((-1 + 2 ** 3))");
    let command = simple(&lowered);
    let Some(Argument::Word(Expr::Word(word))) = command.args.first() else {
        unreachable!("an arithmetic argument");
    };
    let [WordPart::Expr { expr, .. }] = word.parts.as_slice() else {
        unreachable!("one arithmetic expression: {:?}", word.parts);
    };
    assert!(matches!(
        expr.as_ref(),
        Expr::Arith(arithmetic, _)
            if matches!(arithmetic.as_ref(), Arith::Binary { op: ArithBinary::Add, lhs, .. }
                if matches!(lhs.as_ref(), Arith::Unary { op: ArithUnary::Minus, .. }))
    ));
    round_trip(&lowered.program);
}

#[test]
fn process_substitution_keeps_its_direction_and_body() {
    let lowered = Lowered::new("diff <(echo a) >(cat)");
    let command = simple(&lowered);
    let [
        Argument::Word(Expr::Word(input)),
        Argument::Word(Expr::Word(output)),
    ] = command.args.as_slice()
    else {
        unreachable!("two process substitutions: {:?}", command.args);
    };
    let [
        WordPart::Expr {
            expr: input_expr, ..
        },
    ] = input.parts.as_slice()
    else {
        unreachable!("an input process substitution");
    };
    let Expr::ProcSub {
        direction,
        body,
        span,
    } = input_expr.as_ref()
    else {
        unreachable!("an input process substitution");
    };
    assert_eq!(*direction, ProcessSubstDirection::Input);
    assert_eq!(body.len(), 1);
    assert_eq!(*span, lowered.span("(echo a)"));
    let [
        WordPart::Expr {
            expr: output_expr, ..
        },
    ] = output.parts.as_slice()
    else {
        unreachable!("an output process substitution");
    };
    let Expr::ProcSub { direction, .. } = output_expr.as_ref() else {
        unreachable!("an output process substitution");
    };
    assert_eq!(*direction, ProcessSubstDirection::Output);

    let lowered = Lowered::new("cat <(echo a) >out");
    let command = simple(&lowered);
    assert!(matches!(
        command.args.as_slice(),
        [Argument::Word(Expr::Word(word))]
            if matches!(word.parts.as_slice(), [WordPart::Expr {
                expr,
                ..
            }] if matches!(expr.as_ref(), Expr::ProcSub {
                direction: ProcessSubstDirection::Input,
                ..
            }))
    ));
    let redirects = &stages(&lowered)[0].redirects;
    assert_eq!(redirects.len(), 1);
    assert!(matches!(
        &redirects[0].kind,
        RedirKind::File {
            path: Expr::Word(_),
            mode: FileMode::Write
        }
    ));

    let lowered = Lowered::new("cat > >(echo a)");
    let redirects = &stages(&lowered)[0].redirects;
    assert_eq!(redirects.len(), 1);
    assert!(matches!(
        &redirects[0].kind,
        RedirKind::File {
            path: Expr::ProcSub {
                direction: ProcessSubstDirection::Output,
                ..
            },
            mode: FileMode::Write
        }
    ));

    let lowered = Lowered::new("echo one && echo two || echo three");
    let Stmt::AndOr { first, rest, .. } = lowered.statement() else {
        unreachable!("an and-or list");
    };
    assert!(matches!(first.as_ref(), Stmt::Pipeline(_)));
    assert_eq!(rest.len(), 2);
    assert_eq!(rest[0].op, AndOrOp::And);
    assert_eq!(rest[1].op, AndOrOp::Or);

    let lowered = Lowered::new("echo hi &");
    assert!(matches!(lowered.statement(), Stmt::Background(_, _)));
    round_trip(&lowered.program);
}

#[test]
fn unusual_posix_forms_lower_without_losing_structure() {
    let lowered = Lowered::new("echo é héllo");
    let command = simple(&lowered);
    assert_eq!(
        command.name.as_ref().map(|word| &word.span),
        Some(&lowered.span("echo"))
    );
    let [_, Argument::Word(Expr::Word(argument))] = command.args.as_slice() else {
        unreachable!("two arguments: {:?}", command.args);
    };
    assert_eq!(argument.span, lowered.span("héllo"));

    for source in [
        "function f { echo hi; }",
        "f() ( echo hi )",
        "case 'x' in (a|b) echo one;; esac",
        "cat <in 2>>err <>rw 2<&1",
        "printf %s $'a\\nb'",
        "echo $\"hi\"",
        "echo ~+1 ~-2",
        "echo ${x:=$y} ${x:+$y} ${x//\\*/r}",
        "echo $((0x10 + 010 + 2#101))",
        "cat <<-'EOF'\n\t$x\n\tEOF\n",
        "declare -A a=([key]=value [other]=second)",
        "cat > >(tee log)",
        "echo $(echo $(echo hi))",
        "echo `echo hi`",
        "v=$'a b'; echo \"$v\"",
        "echo ${a[$i]} ${!a[@]} ${!pre*}",
    ] {
        let lowered = Lowered::new(source);
        round_trip(&lowered.program);
    }
}

#[test]
fn input_read_append_read_write_and_wide_descriptor_redirections_lower_exactly() {
    let lowered = Lowered::new("cat <in >>err <>rw 2<&0 999>out");
    let note = "brush records no span for a redirection";
    let path = |text: &str, mode| RedirKind::File {
        path: Expr::Word(lowered.word_at(text, QuoteKind::Unquoted, lowered.span(text))),
        mode,
    };
    assert_eq!(
        stages(&lowered)[0].redirects,
        vec![
            Redir::without_source(None, path("in", FileMode::Read), note),
            Redir::without_source(None, path("err", FileMode::Append), note),
            Redir::without_source(None, path("rw", FileMode::ReadWrite), note),
            Redir::without_source(
                Some(2),
                RedirKind::Dup {
                    direction: DupDirection::Input,
                    target: Descriptor::Fd(0),
                },
                note,
            ),
            Redir::without_source(Some(999), path("out", FileMode::Write), note),
        ]
    );
    round_trip(&lowered.program);
}

#[test]
fn associative_array_keys_lower_exactly() {
    let lowered = Lowered::new("a=([key]=value [other]=second)");
    let command = simple(&lowered);
    let span = lowered.span("a=([key]=value [other]=second)");
    let key = |text: &str| {
        let mut word = lowered.word_at(text, QuoteKind::Unquoted, span.clone());
        word.tilde = TildeMode::None;
        word
    };
    let value = |text: &str| {
        let mut word = lowered.word_at(text, QuoteKind::Unquoted, span.clone());
        word.tilde = TildeMode::AfterColon;
        word
    };
    assert_eq!(
        command.assignments,
        vec![fshell_ir::Assignment {
            target: AssignmentTarget::Variable("a".to_string()),
            value: AssignValue::Array(vec![
                fshell_ir::ArrayElement {
                    key: Some(key("key")),
                    value: value("value"),
                },
                fshell_ir::ArrayElement {
                    key: Some(key("other")),
                    value: value("second"),
                },
            ]),
            append: false,
            span,
        }]
    );
    round_trip(&lowered.program);
}

#[test]
fn invalid_arithmetic_bodies_defer_without_panicking() {
    for source in ["(( 08 ))", "(( x = \"hi\" ))", "(( (x+1)=2 ))"] {
        let lowered = Lowered::new(source);
        let Stmt::Arith { expr, .. } = compound(&lowered) else {
            unreachable!("an arithmetic command");
        };
        assert!(
            matches!(expr, Arith::Deferred(_)),
            "{source} does not defer: {expr:?}"
        );
        round_trip(&lowered.program);
    }
}
