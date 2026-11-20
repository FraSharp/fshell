// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What the table inspector shows, kept as the pipeline stages that would
//! show it.
//!
//! Every way of narrowing or ordering the table is a stage fsh can run:
//! keeping the rows whose field contains some text or equals a value, sorting
//! by a field, and leaving fields out. The inspector applies them with the
//! engine's own comparison and matching, so the rows it shows are the rows
//! the written pipeline produces, and the text it offers back is that
//! pipeline. A step is taken only when its text reads back as the same stage:
//! a field the grammar cannot name is refused rather than written wrongly.

use fshell_core::span::Span;
use fshell_core::{BinOp, Expr, Parser, Pipeline, PipelineStage, QuoteKind, Stmt, StringPart, Val};
use ustr::ustr;

/// One change to the view.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Keep the rows whose `column` holds `text`, ignoring case.
    Contains { column: String, text: String },
    /// Keep the rows whose `column` equals `value`.
    Equals { column: String, value: Val },
    /// Order the rows by `column`. Only the last sort counts.
    Sort { column: String, descending: bool },
    /// Leave `column` out.
    Hide { column: String },
}

/// Why a step was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The field's name is not one a pipeline can write as a bare name.
    Unnameable(String),
    /// A value of this kind has no literal to compare with.
    NoLiteral(&'static str),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unnameable(column) => write!(f, "`{column}` cannot be named in a pipeline"),
            Refusal::NoLiteral(kind) => write!(f, "a {kind} cannot be written as a value"),
        }
    }
}

/// The steps taken so far, oldest first.
#[derive(Debug, Clone, Default)]
pub struct Lens {
    steps: Vec<Step>,
}

impl Lens {
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// Take `step`, provided its text reads back as the stage it stands for.
    pub fn push(&mut self, step: Step, columns: &[String]) -> Result<(), Refusal> {
        if let Step::Equals { value, .. } = &step {
            literal(value)?;
        }
        let mut next = self.clone();
        next.steps.push(step);
        let stages = next.stages(columns);
        if !reads_back(&stages) {
            let column = match next.steps.last() {
                Some(
                    Step::Contains { column, .. }
                    | Step::Equals { column, .. }
                    | Step::Sort { column, .. }
                    | Step::Hide { column },
                ) => column.clone(),
                None => String::new(),
            };
            return Err(Refusal::Unnameable(column));
        }
        *self = next;
        Ok(())
    }

    /// Sort by `column`: ascending first, then the other way on each repeat.
    pub fn sort_by(&mut self, column: &str, columns: &[String]) -> Result<(), Refusal> {
        let descending = matches!(
            self.sort(),
            Some((sorted, false)) if sorted == column
        );
        if let Some(Step::Sort { column: last, .. }) = self.steps.last()
            && last == column
        {
            self.steps.pop();
        }
        self.push(
            Step::Sort {
                column: column.to_string(),
                descending,
            },
            columns,
        )
    }

    /// Forget the last step. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        self.steps.pop().is_some()
    }

    /// The effective sort: its column, and whether it is descending.
    pub fn sort(&self) -> Option<(&str, bool)> {
        self.steps.iter().rev().find_map(|step| match step {
            Step::Sort { column, descending } => Some((column.as_str(), *descending)),
            _ => None,
        })
    }

    /// The shown columns, in the order `columns` gives them.
    pub fn columns(&self, columns: &[String]) -> Vec<String> {
        columns
            .iter()
            .filter(|column| !self.hides(column))
            .cloned()
            .collect()
    }

    fn hides(&self, column: &str) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::Hide { column: hidden } if hidden == column))
    }

    /// The indices of the shown rows of `items`, in the order shown.
    pub fn rows(&self, items: &[Val]) -> Vec<usize> {
        let mut rows: Vec<usize> = (0..items.len())
            .filter(|&index| {
                self.steps.iter().all(|step| match step {
                    Step::Contains { column, text } => {
                        fshell_engine::pattern_matches(field(&items[index], column), &pattern(text))
                            .unwrap_or(false)
                    }
                    Step::Equals { column, value } => {
                        fshell_engine::values_equal(field(&items[index], column), value)
                    }
                    Step::Sort { .. } | Step::Hide { .. } => true,
                })
            })
            .collect();
        if let Some((column, descending)) = self.sort() {
            rows.sort_by(|&a, &b| {
                let order =
                    fshell_engine::cmp_vals(field(&items[a], column), field(&items[b], column));
                if descending { order.reverse() } else { order }
            });
        }
        rows
    }

    /// The stages that produce the view from the records, given the columns
    /// the records carry: the filters in the order taken, then the sort,
    /// then the fields kept.
    pub fn stages(&self, columns: &[String]) -> Vec<PipelineStage> {
        let mut stages: Vec<PipelineStage> = self
            .steps
            .iter()
            .filter_map(|step| {
                let condition = match step {
                    Step::Contains { column, text } => comparison(
                        BinOp::ReMatch,
                        column,
                        Expr::String(vec![StringPart::Lit {
                            text: pattern(text),
                            quote: QuoteKind::Double,
                        }]),
                    ),
                    Step::Equals { column, value } => {
                        comparison(BinOp::Eq, column, literal(value).ok()?)
                    }
                    Step::Sort { .. } | Step::Hide { .. } => return None,
                };
                Some(PipelineStage::Filter { condition })
            })
            .collect();
        if let Some((column, descending)) = self.sort() {
            stages.push(PipelineStage::Sort {
                column: column.to_string(),
                descending,
                span: Span::detached(),
            });
        }
        if self
            .steps
            .iter()
            .any(|step| matches!(step, Step::Hide { .. }))
        {
            stages.push(PipelineStage::Map {
                projections: self.columns(columns).into_iter().map(Expr::Ident).collect(),
            });
        }
        stages
    }

    /// The pipeline text the view stands for, `None` before any step.
    pub fn text(&self, columns: &[String]) -> Option<String> {
        let stages = self.stages(columns);
        (!stages.is_empty()).then(|| render(&stages))
    }
}

/// The command line `stage` was written in, with the stage replaced by
/// `pipeline`: `ls | explore` becomes `ls | sort size desc`.
pub fn in_place_of(stage: &Span, pipeline: &str) -> Option<String> {
    let line = stage.source()?.source_text();
    let start = stage.offset();
    let end = start.checked_add(stage.len())?;
    Some(format!(
        "{}{pipeline}{}",
        line.get(..start)?,
        line.get(end..)?
    ))
}

/// What a step reads from an item: a record's field, null when absent, or
/// the item itself when it is not a record, as `sort` reads it.
fn field<'a>(item: &'a Val, column: &str) -> &'a Val {
    match item {
        Val::Map(map) => map.get(&ustr(column)).unwrap_or(&Val::Null),
        other => other,
    }
}

/// The regular expression that finds `text` anywhere, ignoring case.
fn pattern(text: &str) -> String {
    format!("(?i){}", regex::escape(text))
}

fn comparison(op: BinOp, column: &str, value: Expr) -> Expr {
    Expr::BinaryOp {
        op,
        lhs: Box::new(Expr::Ident(column.to_string())),
        rhs: Box::new(value),
        span: Span::detached(),
    }
}

/// The literal a value is written as.
fn literal(value: &Val) -> Result<Expr, Refusal> {
    Ok(match value {
        Val::Null => Expr::Null,
        Val::Bool(b) => Expr::Bool(*b),
        Val::Int(n) => Expr::Int(*n),
        Val::Float(f) if f.is_finite() => Expr::Float(*f),
        Val::String(text) => Expr::String(vec![StringPart::Lit {
            text: text.clone(),
            quote: QuoteKind::Double,
        }]),
        Val::Float(_) => return Err(Refusal::NoLiteral("non-finite number")),
        Val::List(_) => return Err(Refusal::NoLiteral("list")),
        Val::Map(_) => return Err(Refusal::NoLiteral("record")),
        Val::DateTime(_) => return Err(Refusal::NoLiteral("date")),
        Val::Blob(_) => return Err(Refusal::NoLiteral("blob")),
        Val::ObjectGraph { .. } => return Err(Refusal::NoLiteral("graph")),
        Val::Capability(_) => return Err(Refusal::NoLiteral("capability")),
        Val::ReactiveStream(_) => return Err(Refusal::NoLiteral("stream")),
    })
}

fn render(stages: &[PipelineStage]) -> String {
    fshell_core::source::pipeline(&Pipeline::new(stages.to_vec()))
        .trim_end()
        .to_string()
}

/// Whether the stages, written out after a producer, parse back as
/// themselves.
fn reads_back(stages: &[PipelineStage]) -> bool {
    if stages.is_empty() {
        return true;
    }
    let text = format!("records | {}", render(stages));
    let Ok(statements) = Parser::new(&text).parse_statements() else {
        return false;
    };
    let [statement] = statements.as_slice() else {
        return false;
    };
    let Stmt::Expr(expr) = statement.unpack() else {
        return false;
    };
    let Expr::Pipeline(pipeline) = expr.unpack() else {
        return false;
    };
    pipeline
        .stages
        .get(1..)
        .is_some_and(|parsed| same_stages(parsed, stages))
}

/// Stage equality with every span ignored, as the parse that read them back
/// located them and the built ones are detached.
fn same_stages(parsed: &[PipelineStage], built: &[PipelineStage]) -> bool {
    parsed.len() == built.len()
        && parsed.iter().zip(built).all(|(a, b)| match (a, b) {
            (PipelineStage::Filter { condition: a }, PipelineStage::Filter { condition: b }) => {
                same_expr(a, b)
            }
            (
                PipelineStage::Sort {
                    column: a,
                    descending: x,
                    ..
                },
                PipelineStage::Sort {
                    column: b,
                    descending: y,
                    ..
                },
            ) => a == b && x == y,
            (PipelineStage::Map { projections: a }, PipelineStage::Map { projections: b }) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_expr(a, b))
            }
            _ => false,
        })
}

fn same_expr(a: &Expr, b: &Expr) -> bool {
    match (a.unpack(), b.unpack()) {
        (
            Expr::BinaryOp {
                op: x,
                lhs: a_lhs,
                rhs: a_rhs,
                ..
            },
            Expr::BinaryOp {
                op: y,
                lhs: b_lhs,
                rhs: b_rhs,
                ..
            },
        ) => x == y && same_expr(a_lhs, b_lhs) && same_expr(a_rhs, b_rhs),
        (a, b) => a == b,
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "a failed parse or pipeline is the failure these tests report"
)]
mod tests {
    use super::*;
    use fshell_core::FxIndexMap;

    fn record(fields: &[(&str, Val)]) -> Val {
        let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        for (key, value) in fields {
            map.insert(ustr(key), value.clone());
        }
        Val::Map(map)
    }

    fn items() -> Vec<Val> {
        vec![
            record(&[
                ("name", Val::String("Alpha.x".into())),
                ("size", Val::Int(30)),
                ("kind", Val::String("dir".into())),
            ]),
            record(&[
                ("name", Val::String("beta".into())),
                ("size", Val::Float(10.5)),
                ("kind", Val::String("file".into())),
            ]),
            record(&[
                ("name", Val::String("say \"hi\" $HOME {x}".into())),
                ("size", Val::Int(20)),
                ("kind", Val::String("file".into())),
            ]),
            record(&[("name", Val::String("ALPHAx".into())), ("size", Val::Null)]),
        ]
    }

    fn columns() -> Vec<String> {
        ["name", "size", "kind"].map(String::from).to_vec()
    }

    /// What the engine produces from the records for the lens's pipeline.
    fn engine_output(lens: &Lens, items: &[Val]) -> Vec<Val> {
        let env = fshell_engine::Env::for_command();
        env.vars
            .write()
            .insert("records".to_string(), Val::List(items.to_vec()));
        let source = format!("$records | {}", lens.text(&columns()).unwrap());
        let statements = Parser::new(&source).parse_statements().unwrap();
        let Some(Stmt::Expr(expr)) = statements.first().map(Stmt::unpack) else {
            unreachable!("{source} is not an expression");
        };
        let Expr::Pipeline(pipeline) = expr.unpack() else {
            unreachable!("{source} is not a pipeline");
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fshell_engine::collect_pipeline(pipeline, &env))
            .unwrap()
    }

    /// The rows the lens shows, as the records the pipeline would emit.
    fn shown(lens: &Lens, items: &[Val]) -> Vec<Val> {
        let kept = lens.columns(&columns());
        let hides = lens
            .steps()
            .iter()
            .any(|step| matches!(step, Step::Hide { .. }));
        lens.rows(items)
            .into_iter()
            .map(|index| match (&items[index], hides) {
                (Val::Map(map), true) => record(
                    &kept
                        .iter()
                        .map(|column| {
                            let value = map.get(&ustr(column)).cloned().unwrap_or(Val::Null);
                            (column.as_str(), value)
                        })
                        .collect::<Vec<_>>(),
                ),
                (item, _) => item.clone(),
            })
            .collect()
    }

    fn lens(steps: Vec<Step>) -> Lens {
        let mut lens = Lens::default();
        for step in steps {
            lens.push(step, &columns()).unwrap();
        }
        lens
    }

    #[test]
    fn every_step_shows_what_its_pipeline_produces() {
        let items = items();
        for steps in [
            vec![Step::Contains {
                column: "name".into(),
                text: "alpha.".into(),
            }],
            vec![Step::Contains {
                column: "name".into(),
                text: "\"hi\" $home {".into(),
            }],
            vec![Step::Equals {
                column: "kind".into(),
                value: Val::String("file".into()),
            }],
            vec![Step::Equals {
                column: "size".into(),
                value: Val::Float(10.5),
            }],
            vec![Step::Equals {
                column: "name".into(),
                value: Val::String("say \"hi\" $HOME {x}".into()),
            }],
            vec![Step::Sort {
                column: "size".into(),
                descending: true,
            }],
            vec![
                Step::Contains {
                    column: "name".into(),
                    text: "a".into(),
                },
                Step::Sort {
                    column: "name".into(),
                    descending: false,
                },
                Step::Hide {
                    column: "kind".into(),
                },
            ],
        ] {
            let lens = lens(steps);
            assert_eq!(
                shown(&lens, &items),
                engine_output(&lens, &items),
                "{:?}",
                lens.text(&columns())
            );
        }
    }

    #[test]
    fn the_pipeline_lists_filters_then_the_sort_then_the_kept_fields() {
        let lens = lens(vec![
            Step::Hide {
                column: "kind".into(),
            },
            Step::Sort {
                column: "size".into(),
                descending: false,
            },
            Step::Equals {
                column: "size".into(),
                value: Val::Int(20),
            },
            Step::Sort {
                column: "name".into(),
                descending: true,
            },
        ]);
        assert_eq!(
            lens.text(&columns()).as_deref(),
            Some("filter size == 20 | sort name desc | map name size")
        );
    }

    #[test]
    fn sorting_a_column_again_reverses_it_in_place() {
        let mut lens = Lens::default();
        lens.sort_by("size", &columns()).unwrap();
        assert_eq!(lens.sort(), Some(("size", false)));
        lens.sort_by("size", &columns()).unwrap();
        assert_eq!(lens.sort(), Some(("size", true)));
        assert_eq!(lens.steps().len(), 1);
        lens.sort_by("name", &columns()).unwrap();
        assert_eq!(lens.sort(), Some(("name", false)));
        assert!(lens.undo());
        assert_eq!(lens.sort(), Some(("size", true)));
    }

    #[test]
    fn the_pipeline_takes_the_place_of_the_stage_that_opened_the_inspector() {
        let line = "ls | explore | count";
        let source = std::sync::Arc::new(fshell_core::SourceFile::new("<repl:1>", line));
        let stage = Span::new(source, fshell_core::SpanRange::new(5, 7));
        assert_eq!(
            in_place_of(&stage, "sort size desc").as_deref(),
            Some("ls | sort size desc | count")
        );
        assert_eq!(in_place_of(&Span::detached(), "sort size"), None);
    }

    #[test]
    fn a_step_the_grammar_cannot_write_is_refused() {
        let mut lens = Lens::default();
        let columns = vec!["last modified".to_string()];
        assert_eq!(
            lens.push(
                Step::Contains {
                    column: "last modified".into(),
                    text: "x".into(),
                },
                &columns,
            ),
            Err(Refusal::Unnameable("last modified".into()))
        );
        assert_eq!(
            lens.push(
                Step::Equals {
                    column: "name".into(),
                    value: Val::List(Vec::new()),
                },
                &columns,
            ),
            Err(Refusal::NoLiteral("list"))
        );
        assert!(lens.steps().is_empty());
        assert_eq!(lens.text(&columns), None);
    }
}
