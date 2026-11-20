// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native fsh source text for a syntax tree: the inverse of [`crate::Parser`].
//!
//! Parsing what this module writes yields the tree it was given, spans aside.
//! Every word fragment is written in the quoting it was parsed from, so text
//! that was data stays data and text that was a pattern stays a pattern.

use crate::ast::*;
use crate::parser::stmt::brace_iterable;
use crate::parser::{dedent, trim_block_tail};

const INDENT: &str = "    ";

/// A statement list as a script: one statement per line.
pub fn stmts(stmts: &[Stmt]) -> String {
    let mut writer = Writer::default();
    writer.lines(stmts);
    writer.finish()
}

/// One statement, followed by the bodies of any here-documents it opens.
pub fn stmt(stmt: &Stmt) -> String {
    let mut writer = Writer::default();
    writer.stmt(stmt, true);
    writer.finish()
}

/// One pipeline, followed by the bodies of any here-documents it opens.
pub fn pipeline(pipeline: &Pipeline) -> String {
    let mut writer = Writer::default();
    writer.pipeline(pipeline);
    writer.finish()
}

/// A function definition as a script line.
pub fn function(name: &str, params: &[Param], ret_type: Option<&str>, body: &[Stmt]) -> String {
    let mut writer = Writer::default();
    writer.function(name, params, ret_type, body);
    writer.newline();
    writer.finish()
}

/// How the parser reads an expression at the position it is written to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pos {
    /// A leading word is a command: a statement, a `let` value, a list
    /// element, a map value, a capability, the inside of `( … )`.
    Pipeline,
    /// A bare word is a name, not a command: a condition, a `filter`, an
    /// interpolation, a match arm, a `for` iterable, a here-string.
    Value,
    /// A redirection target or a `limit`, `traverse` or `source` operand,
    /// read with command-word boundaries.
    Operand,
}

#[derive(Default)]
struct Writer {
    out: String,
    indent: usize,
    /// Here-document bodies, each with its terminator line, waiting for the
    /// newline that ends the command line carrying their headers.
    heredocs: Vec<String>,
}

impl Writer {
    fn finish(mut self) -> String {
        if !self.heredocs.is_empty() {
            self.newline();
        }
        self.out
    }

    fn push(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn newline(&mut self) {
        self.out.push('\n');
        for body in std::mem::take(&mut self.heredocs) {
            self.out.push_str(&body);
        }
    }

    fn pad(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str(INDENT);
        }
    }

    /// Write with `write`, then wrap the result in parentheses when `wrap`
    /// says the text would not read back as written.
    fn guarded(&mut self, write: impl FnOnce(&mut Self), wrap: impl FnOnce(&str) -> bool) {
        let start = self.out.len();
        write(self);
        if wrap(&self.out[start..]) {
            self.out.insert(start, '(');
            self.out.push(')');
        }
    }

    /// Where the output stands, to abandon what is written after it.
    fn mark(&self) -> (usize, usize) {
        (self.out.len(), self.heredocs.len())
    }

    fn rewind(&mut self, (out, heredocs): (usize, usize)) {
        self.out.truncate(out);
        self.heredocs.truncate(heredocs);
    }

    fn parenthesized(&mut self, write: impl FnOnce(&mut Self)) {
        self.push("(");
        write(self);
        self.push(")");
    }

    fn lines(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.pad();
            self.stmt(stmt, true);
            self.newline();
        }
    }

    fn block(&mut self, stmts: &[Stmt]) {
        if stmts.is_empty() && self.heredocs.is_empty() {
            self.push("{}");
            return;
        }
        self.push("{");
        self.indent += 1;
        self.newline();
        self.lines(stmts);
        self.indent -= 1;
        self.pad();
        self.push("}");
    }

    /// `tail` is set when the statement ends its line, which is where an
    /// inline pipeline capture may close without parentheses.
    fn stmt(&mut self, stmt: &Stmt, tail: bool) {
        match stmt.unpack() {
            Stmt::Local { name, ty, expr } => {
                self.push("local ");
                self.push(name);
                self.annotation(ty.as_ref());
                if let Some(expr) = expr {
                    self.push(" = ");
                    self.value(expr, tail);
                }
            }
            Stmt::Let { name, ty, expr } => {
                self.push("let ");
                self.push(name);
                self.annotation(ty.as_ref());
                self.push(" = ");
                self.value(expr, tail);
            }
            Stmt::Assign { name, expr } => {
                self.push(name);
                // `NAME=word` takes one shell word; `name = value` an
                // expression, where a bare word would be a command.
                if matches!(expr.unpack(), Expr::String(_)) {
                    self.push("=");
                    self.word(expr);
                } else {
                    self.push(" = ");
                    self.value(expr, tail);
                }
            }
            Stmt::Update { name, op, expr } => {
                self.push(name);
                self.push(" ");
                self.push(binop(*op));
                self.push("= ");
                self.value(expr, tail);
            }
            Stmt::FnDef {
                name,
                params,
                ret_type,
                body,
            } => self.function(name, params, ret_type.as_deref(), body),
            Stmt::Match { expr, arms } => self.match_stmt(expr, arms),
            Stmt::TryCatch {
                try_body,
                catch,
                finally_body,
            } => {
                self.push("try ");
                if catch.as_ref().is_some_and(|catch| catch.status) {
                    self.push("--status ");
                }
                self.block(try_body);
                if let Some(catch) = catch {
                    self.push(" catch ");
                    self.push(&catch.var);
                    self.push(" ");
                    self.block(&catch.body);
                }
                if let Some(finally_body) = finally_body {
                    self.push(" finally ");
                    self.block(finally_body);
                }
            }
            Stmt::WithCaps { caps, body } => {
                self.push("with caps(");
                for (index, cap) in caps.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.expr(cap, Pos::Pipeline);
                }
                self.push(") ");
                self.block(body);
            }
            Stmt::ReactiveCell { name, pipeline } => {
                self.push("$=");
                self.push(name);
                self.push(" = ");
                self.pipeline(pipeline);
            }
            Stmt::ReactiveCellEvery {
                name,
                duration,
                unit,
                body,
            } => {
                self.push("$=");
                self.push(name);
                self.push(" = ");
                self.every(*duration, *unit, body);
            }
            Stmt::Unsafe { body } => {
                self.push("unsafe ");
                self.block(body);
            }
            Stmt::Source { path, bash } => {
                self.push(if *bash { "source --bash " } else { "source " });
                self.expr(path, Pos::Operand);
            }
            Stmt::PosixBlock { body } => {
                self.push("sh {");
                self.push(body);
                self.push("}");
            }
            Stmt::While { condition, body } => {
                self.push("while ");
                self.expr(condition, Pos::Value);
                self.push(" ");
                self.block(body);
            }
            Stmt::For { var, iter, body } => {
                self.push("for ");
                self.push(var);
                self.push(" in ");
                self.iterable(iter);
                self.push(" ");
                self.block(body);
            }
            Stmt::Break => self.push("break"),
            Stmt::Continue => self.push("continue"),
            Stmt::Return(expr) => {
                self.push("return");
                if !matches!(expr.unpack(), Expr::Null) {
                    self.push(" ");
                    self.value(expr, tail);
                }
            }
            Stmt::Exit(expr) => {
                self.push("exit");
                if let Some(expr) = expr {
                    self.push(" ");
                    self.value(expr, tail);
                }
            }
            Stmt::On { signal, handler } => {
                self.push("on ");
                self.push(signal);
                self.push(" ");
                match handler {
                    OnHandler::Block(body) => self.block(body),
                    OnHandler::FunctionName(name) => self.push(name),
                }
            }
            Stmt::Background(stmt) => {
                self.stmt(stmt, false);
                self.push(" &");
            }
            Stmt::Every {
                duration,
                unit,
                body,
            } => self.every(*duration, *unit, body),
            Stmt::And(lhs, rhs) => {
                self.stmt(lhs, false);
                self.push(" && ");
                self.stmt(rhs, tail);
            }
            Stmt::Or(lhs, rhs) => {
                self.stmt(lhs, false);
                self.push(" || ");
                self.stmt(rhs, tail);
            }
            Stmt::Comment(text) => {
                self.push("#");
                self.push(text);
            }
            Stmt::Expr(expr) => self.value(expr, tail),
            Stmt::Spanned { .. } => unreachable!("unpacked above"),
        }
    }

    fn function(&mut self, name: &str, params: &[Param], ret_type: Option<&str>, body: &[Stmt]) {
        self.push("fn ");
        self.push(name);
        self.push("(");
        for (index, param) in params.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.push(&param.name);
            if param.constraint != TypeConstraint::Any {
                self.push(": ");
                self.type_constraint(&param.constraint);
            }
        }
        self.push(")");
        if let Some(ret_type) = ret_type {
            self.push(" -> ");
            self.push(ret_type);
        }
        self.push(" ");
        self.block(body);
    }

    fn every(&mut self, duration: u64, unit: TimeUnit, body: &[Stmt]) {
        self.push("every ");
        self.push(&duration.to_string());
        self.push(match unit {
            TimeUnit::Second => "s",
            TimeUnit::Minute => "m",
            TimeUnit::Hour => "h",
        });
        self.push(" ");
        self.block(body);
    }

    fn annotation(&mut self, ty: Option<&TypeConstraint>) {
        if let Some(ty) = ty {
            self.push(": ");
            self.type_constraint(ty);
        }
    }

    fn type_constraint(&mut self, constraint: &TypeConstraint) {
        match constraint {
            TypeConstraint::Any => self.push("Any"),
            TypeConstraint::Primitive(name) => self.push(name),
            TypeConstraint::Structural {
                fields,
                rest,
                alias,
            } => {
                self.push("{");
                for (index, (name, field)) in fields.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.push(name);
                    self.push(": ");
                    self.type_constraint(field);
                }
                if *rest {
                    self.push(if fields.is_empty() { ".." } else { ", .." });
                }
                self.push("}");
                if let Some(alias) = alias {
                    self.push(" as ");
                    self.push(alias);
                }
            }
        }
    }

    fn match_stmt(&mut self, subject: &Expr, arms: &[MatchArm]) {
        self.push("match ");
        self.expr(subject, Pos::Value);
        self.push(" {");
        self.indent += 1;
        self.newline();
        for arm in arms {
            self.pad();
            self.match_pattern(&arm.pattern);
            self.push(" => ");
            if !self.arm_expression(&arm.body) {
                self.block(&arm.body);
            }
            self.newline();
        }
        self.indent -= 1;
        self.pad();
        self.push("}");
    }

    /// Write an arm whose body is one value in the arm's own form,
    /// `pattern => expr,`. A command reads as one in the block form, and a
    /// value that would start with `{` reads as a block in this one.
    fn arm_expression(&mut self, body: &[Stmt]) -> bool {
        let [stmt] = body else {
            return false;
        };
        let Stmt::Expr(expr) = stmt.unpack() else {
            return false;
        };
        if matches!(expr.unpack(), Expr::Pipeline(_)) {
            return false;
        }
        let mark = self.mark();
        self.expr(expr, Pos::Value);
        if self.out[mark.0..].starts_with('{') {
            self.rewind(mark);
            return false;
        }
        self.push(",");
        true
    }

    fn match_pattern(&mut self, pattern: &MatchPattern) {
        match pattern {
            MatchPattern::Wildcard => self.push("_"),
            MatchPattern::Bind(name) => self.push(name),
            MatchPattern::Literal(literal) => match literal {
                LiteralPattern::Null => self.push("null"),
                LiteralPattern::Bool(value) => self.push(if *value { "true" } else { "false" }),
                LiteralPattern::Int(value) => self.push(&value.to_string()),
                LiteralPattern::Float(value) => self.push(&float(*value)),
                LiteralPattern::String(text) => {
                    self.push("\"");
                    self.double_text(text, false);
                    self.push("\"");
                }
            },
            MatchPattern::Map { fields, rest } => {
                self.push("{");
                for (index, (name, field)) in fields.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.push(name);
                    self.push(": ");
                    self.match_pattern(field);
                }
                if *rest {
                    self.push(if fields.is_empty() { ".." } else { ", .." });
                }
                self.push("}");
            }
        }
    }

    /// A `for` iterable. An unquoted brace word in that position becomes the
    /// list of its expansions, so a list of such words is written back as the
    /// brace word it was.
    fn iterable(&mut self, iter: &Expr) {
        if let Expr::List(items) = iter.unpack()
            && items.iter().any(|item| {
                matches!(item.unpack(), Expr::String(parts)
                    if matches!(parts.as_slice(), [StringPart::Lit { quote: QuoteKind::Unquoted, .. }]))
            })
            && let Some(brace) = brace_word(items)
        {
            self.push(&brace);
            return;
        }
        self.expr(iter, Pos::Value);
    }

    fn pipeline(&mut self, pipeline: &Pipeline) {
        for (index, stage) in pipeline.stages.iter().enumerate() {
            if index > 0 {
                self.push(if pipeline.boundaries.contains(&index) {
                    " | "
                } else {
                    " "
                });
            }
            self.stage(stage);
        }
    }

    fn stage(&mut self, stage: &PipelineStage) {
        // A stage keyword followed by `-` is the utility of that name.
        let flag_like = |text: &str| text.starts_with('-');
        match stage {
            PipelineStage::CommandCall {
                name, args, env, ..
            } => {
                for (key, value) in env {
                    self.push(key);
                    self.push("=");
                    if !matches!(value.unpack(), Expr::String(parts) if parts.is_empty()) {
                        self.word(value);
                    }
                    self.push(" ");
                }
                self.push(name);
                for arg in args {
                    self.push(" ");
                    self.word(arg);
                }
            }
            PipelineStage::Filter { condition } => {
                self.push("filter ");
                self.guarded(|w| w.expr(condition, Pos::Value), flag_like);
            }
            PipelineStage::Map { projections } => {
                self.push("map");
                for projection in projections {
                    self.push(" ");
                    self.projection(projection);
                }
            }
            PipelineStage::Sort {
                column, descending, ..
            } => {
                self.push("sort ");
                self.push(column);
                if *descending {
                    self.push(" desc");
                }
            }
            PipelineStage::Mark { pattern } => {
                self.push("mark ");
                self.guarded(|w| w.word(pattern), flag_like);
            }
            PipelineStage::Count => self.push("count"),
            PipelineStage::Limit { amount } => {
                self.push("limit ");
                self.guarded(|w| w.expr(amount, Pos::Operand), flag_like);
            }
            PipelineStage::BoundaryOperator { format } => self.push(match format {
                SerializationFormat::Json => "@json",
                SerializationFormat::Yaml => "@yaml",
                SerializationFormat::MsgPack => "@msgpack",
                SerializationFormat::Text => "@text",
                SerializationFormat::Csv => "@csv",
                SerializationFormat::Table => "@table",
                SerializationFormat::Bar => "@bar",
                SerializationFormat::Inspect => "@inspect",
            }),
            PipelineStage::Traverse { edge_label } => {
                self.push("traverse ");
                self.guarded(|w| w.expr(edge_label, Pos::Operand), flag_like);
            }
            PipelineStage::Write {
                path,
                append,
                redirect_stdout,
                redirect_stderr,
            } => {
                self.push(match (redirect_stdout, redirect_stderr) {
                    (true, true) => "&>",
                    (false, true) => "2>",
                    _ => ">",
                });
                if *append {
                    self.push(">");
                }
                self.push(" ");
                self.expr(path, Pos::Operand);
            }
            PipelineStage::Read { path } => {
                self.push("< ");
                self.expr(path, Pos::Operand);
            }
            PipelineStage::FdRedirect { src_fd, dst_fd } => {
                self.push(&src_fd.to_string());
                self.push(">&");
                if *dst_fd < 0 {
                    self.push("-");
                } else {
                    self.push(&dst_fd.to_string());
                }
            }
            PipelineStage::Heredoc {
                delimiter,
                content,
                strip_tabs,
                quoted,
            } => {
                self.push(if *strip_tabs { "<<-" } else { "<<" });
                if *quoted {
                    self.quoted_delimiter(delimiter);
                } else {
                    self.push(delimiter);
                }
                let mut body = heredoc_body(content);
                body.push_str(delimiter);
                body.push('\n');
                self.heredocs.push(body);
            }
            PipelineStage::HereString { content } => {
                self.push("<<< ");
                self.expr(content, Pos::Value);
            }
            PipelineStage::Hash { mode, per_record } => {
                self.push("hash");
                match mode {
                    HashMode::Hash256 => {}
                    HashMode::Hash512 => self.push(" -a 512"),
                    HashMode::Xof(length) => {
                        self.push(" -a xof -o ");
                        self.push(&length.to_string());
                    }
                }
                if *per_record {
                    self.push(" --per-record");
                }
            }
        }
    }

    fn quoted_delimiter(&mut self, delimiter: &str) {
        if !delimiter.contains('\'') {
            self.push("'");
            self.push(delimiter);
            self.push("'");
            return;
        }
        self.push("\"");
        for c in delimiter.chars() {
            if matches!(c, '"' | '\\' | '$' | '`') {
                self.out.push('\\');
            }
            self.out.push(c);
        }
        self.push("\"");
    }

    /// A `map` projection: a field path, an expansion, or a parenthesized
    /// value expression.
    fn projection(&mut self, projection: &Expr) {
        if is_field_path(projection) || dollar_rooted(projection) {
            self.primary(projection);
        } else {
            self.parenthesized(|w| w.expr(projection, Pos::Value));
        }
    }

    /// A statement-level value: the right-hand side of a binding, a returned
    /// value, or an expression statement.
    fn value(&mut self, expr: &Expr, tail: bool) {
        if tail && let Expr::InlinePipeline(pipeline) = expr.unpack() {
            self.inline_pipeline(pipeline);
        } else {
            self.expr(expr, Pos::Pipeline);
        }
    }

    fn expr(&mut self, expr: &Expr, pos: Pos) {
        let expr = expr.unpack();
        match expr {
            Expr::Pipeline(pipeline) if pos == Pos::Pipeline => self.pipeline(pipeline),
            Expr::BinaryOp { .. } | Expr::If { .. } if pos != Pos::Operand => {
                self.operand(expr, 0, false)
            }
            _ if pos == Pos::Operand && !operand_atom(expr) => {
                self.parenthesized(|w| w.expr(expr, Pos::Pipeline))
            }
            _ => self.primary(expr),
        }
    }

    /// Write one side of a binary operator binding at `precedence`, adding
    /// the parentheses a looser operator needs. Operators associate to the
    /// left, so a right operand at the same precedence is grouped too.
    fn operand(&mut self, expr: &Expr, precedence: u8, right: bool) {
        let expr = expr.unpack();
        match expr {
            Expr::BinaryOp { op, lhs, rhs, .. } => {
                let own = binop_precedence(*op);
                if own < precedence || (right && own == precedence) {
                    self.parenthesized(|w| w.operand(expr, 0, false));
                } else {
                    self.operand(lhs, own, false);
                    self.push(" ");
                    self.push(binop(*op));
                    self.push(" ");
                    self.operand(rhs, own, true);
                }
            }
            Expr::If {
                condition,
                then_body,
                else_body,
            } if precedence == 0 => self.if_expr(condition, then_body, else_body.as_deref()),
            _ => self.primary(expr),
        }
    }

    fn if_expr(&mut self, condition: &Expr, then_body: &[Stmt], else_body: Option<&[Stmt]>) {
        self.push("if ");
        self.expr(condition, Pos::Value);
        self.push(" ");
        self.block(then_body);
        let Some(else_body) = else_body else {
            return;
        };
        self.push(" else ");
        if let [stmt] = else_body
            && let Stmt::Expr(expr) = stmt.unpack()
            && let Expr::If {
                condition,
                then_body,
                else_body,
            } = expr.unpack()
        {
            self.if_expr(condition, then_body, else_body.as_deref());
        } else {
            self.block(else_body);
        }
    }

    /// Write an expression where the parser reads one primary: an atom and
    /// the member accesses that follow it. Anything larger is parenthesized.
    fn primary(&mut self, expr: &Expr) {
        let expr = expr.unpack();
        match expr {
            Expr::Null => self.push("null"),
            Expr::Bool(value) => self.push(if *value { "true" } else { "false" }),
            Expr::Int(value) => self.push(&value.to_string()),
            Expr::Float(value) => self.push(&float(*value)),
            Expr::String(parts) => match value_string(parts) {
                Some(text) => self.push(&text),
                None => self.word_parts(parts),
            },
            Expr::Ident(name) => self.push(name),
            Expr::List(items) => {
                let mark = self.mark();
                self.list(items, false);
                if crate::Parser::new(&self.out[mark.0..])
                    .with_source(std::sync::Arc::new(crate::span::SourceFile::internal(
                        &self.out[mark.0..],
                    )))
                    .is_bracket_command()
                {
                    self.rewind(mark);
                    self.list(items, true);
                }
            }
            Expr::Range(range) => self.push(&range.to_string()),
            Expr::Map(entries) => {
                self.push("{");
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.map_key(key);
                    self.push(": ");
                    self.expr(value, Pos::Pipeline);
                }
                self.push("}");
            }
            Expr::Variable(name) => self.push(&dollar(name, None)),
            Expr::Not(inner) => {
                self.push("!");
                self.primary(inner);
            }
            Expr::Neg(inner) => {
                self.push("-");
                self.guarded(
                    |w| w.primary(inner),
                    |text| {
                        !text
                            .chars()
                            .next()
                            .is_some_and(|c| matches!(c, '(' | '$' | '_') || c.is_alphabetic())
                    },
                );
            }
            Expr::MemberAccess { expr: base, member } => {
                if member_base(base) {
                    self.primary(base);
                } else {
                    self.parenthesized(|w| w.expr(base, Pos::Pipeline));
                }
                self.push(".");
                self.push(member);
            }
            Expr::InlinePipeline(pipeline) => {
                self.parenthesized(|w| w.inline_pipeline(pipeline));
            }
            Expr::VarWithModifier { .. }
            | Expr::Substitution(_)
            | Expr::ArithmeticExpansion(_)
            | Expr::AnsiCQuote(_)
            | Expr::ProcessSubst { .. } => self.expansion(expr, None),
            Expr::RawMultiLineString(text) => self.value_heredoc(text, true),
            Expr::MultiLineString { parts } => self.multiline(parts),
            Expr::Pipeline(_) | Expr::BinaryOp { .. } | Expr::If { .. } => {
                self.parenthesized(|w| w.expr(expr, Pos::Pipeline));
            }
            Expr::Spanned { .. } => unreachable!("unpacked above"),
        }
    }

    /// `parenthesize_first` keeps the list from reading as a `[ … ]` test.
    fn list(&mut self, items: &[Expr], parenthesize_first: bool) {
        self.push("[");
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            if index == 0 && parenthesize_first {
                self.parenthesized(|w| w.expr(item, Pos::Pipeline));
            } else {
                self.expr(item, Pos::Pipeline);
            }
        }
        self.push("]");
    }

    fn map_key(&mut self, key: &str) {
        let mut chars = key.chars();
        let bare = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_alphanumeric() || c == '_');
        if bare {
            self.push(key);
            return;
        }
        self.push("\"");
        for c in key.chars() {
            if matches!(c, '"' | '\\') {
                self.out.push('\\');
            }
            self.out.push(c);
        }
        self.push("\"");
    }

    fn inline_pipeline(&mut self, pipeline: &Pipeline) {
        self.push("$| ");
        self.pipeline(pipeline);
        self.push(" |");
    }

    /// Write a `$`-introduced expansion, or a process substitution. `next`
    /// is the character written right after it, if it is known.
    fn expansion(&mut self, expr: &Expr, next: Option<char>) {
        match expr.unpack() {
            Expr::Variable(name) => self.push(&dollar(name, next)),
            Expr::VarWithModifier { name, modifier } => self.modifier(name, modifier),
            Expr::Substitution(stmts) => {
                self.push("$(");
                self.inline_stmts(stmts);
                self.push(")");
            }
            Expr::ArithmeticExpansion(body) => {
                self.push("$((");
                match body.unpack() {
                    Expr::String(parts) => self.body_parts(parts),
                    other => self.expr(other, Pos::Value),
                }
                self.push("))");
            }
            Expr::AnsiCQuote(text) => {
                self.push("$'");
                self.push(&ansi_c(text));
                self.push("'");
            }
            Expr::ProcessSubst {
                direction,
                pipeline,
            } => {
                self.push(match direction {
                    ProcessSubstDirection::Input => "<(",
                    ProcessSubstDirection::Output => ">(",
                });
                self.pipeline(pipeline);
                self.push(")");
            }
            other => self.primary(other),
        }
    }

    /// A statement list inside `$( … )`: on one line, unless a comment would
    /// swallow the rest of it.
    fn inline_stmts(&mut self, stmts: &[Stmt]) {
        if stmts
            .iter()
            .any(|stmt| matches!(stmt.unpack(), Stmt::Comment(_)))
        {
            self.indent += 1;
            self.newline();
            self.lines(stmts);
            self.indent -= 1;
            self.pad();
            return;
        }
        for (index, stmt) in stmts.iter().enumerate() {
            if index > 0 {
                self.push("; ");
            }
            self.stmt(stmt, true);
        }
    }

    fn modifier(&mut self, name: &str, modifier: &ParamModifier) {
        if let ParamModifier::StringLength = modifier {
            self.push("${#");
            self.push(name);
            self.push("}");
            return;
        }
        self.push("${");
        self.push(name);
        let (operator, word) = match modifier {
            ParamModifier::Tail => (":t", None),
            ParamModifier::Head => (":h", None),
            ParamModifier::Root => (":r", None),
            ParamModifier::Ext => (":e", None),
            ParamModifier::Upper => (":u", None),
            ParamModifier::Lower => (":l", None),
            ParamModifier::Default(word) => (":-", Some(word)),
            ParamModifier::AssignDefault(word) => (":=", Some(word)),
            ParamModifier::ErrorIfUnset(word) => (":?", Some(word)),
            ParamModifier::Alternate(word) => (":+", Some(word)),
            ParamModifier::ShortestPrefix(word) => ("#", Some(word)),
            ParamModifier::LongestPrefix(word) => ("##", Some(word)),
            ParamModifier::ShortestSuffix(word) => ("%", Some(word)),
            ParamModifier::LongestSuffix(word) => ("%%", Some(word)),
            ParamModifier::Substring { offset, length } => {
                // `${x:-1}` is a default; a negative offset needs the space.
                self.push(if *offset < 0 { ": " } else { ":" });
                self.push(&offset.to_string());
                if let Some(length) = length {
                    self.push(":");
                    self.push(&length.to_string());
                }
                ("", None)
            }
            ParamModifier::Replace {
                pattern,
                replacement,
                global,
            } => {
                self.push(if *global { "//" } else { "/" });
                self.operator_word(pattern);
                self.push("/");
                ("", Some(replacement))
            }
            ParamModifier::StringLength => unreachable!("written above"),
        };
        self.push(operator);
        if let Some(word) = word {
            self.operator_word(word);
        }
        self.push("}");
    }

    /// A word inside `${ … }`. Each quoted or escaped fragment is a part of
    /// its own there, so fragments are never merged.
    fn operator_word(&mut self, word: &Expr) {
        let Expr::String(parts) = word.unpack() else {
            self.expansion(word, None);
            return;
        };
        let mut index = 0;
        while index < parts.len() {
            match &parts[index] {
                StringPart::Lit {
                    text,
                    quote: QuoteKind::Unquoted,
                } => self.push(text),
                StringPart::Lit {
                    text,
                    quote: QuoteKind::Single | QuoteKind::Escaped,
                } => {
                    if text == "'" {
                        self.push("\\'");
                    } else {
                        self.push("'");
                        self.push(text);
                        self.push("'");
                    }
                }
                StringPart::Lit {
                    quote: QuoteKind::Double,
                    ..
                }
                | StringPart::Expr {
                    quote: QuoteKind::Double,
                    ..
                } => {
                    index = self.double_group(parts, index);
                    continue;
                }
                StringPart::Expr { expr, .. } => {
                    let next = next_text_char(parts.get(index + 1));
                    self.expansion(expr, next);
                }
            }
            index += 1;
        }
    }

    /// Write the double-quoted fragments starting at `start` as one quoted
    /// string, returning the index after them.
    ///
    /// Inside one quoted string, a `$` that starts no expansion ends the
    /// literal fragment before it, so a fragment opening with such a `$`
    /// continues the string. Any other literal fragment after a literal
    /// fragment was a quoted string of its own.
    fn double_group(&mut self, parts: &[StringPart], start: usize) -> usize {
        self.push("\"");
        let mut index = start;
        while let Some(part) = parts.get(index) {
            if part.quote() != QuoteKind::Double {
                break;
            }
            let next = parts
                .get(index + 1)
                .filter(|next| next.quote() == QuoteKind::Double);
            match part {
                StringPart::Lit { text, .. } => {
                    let after_literal =
                        index > start && matches!(parts[index - 1], StringPart::Lit { .. });
                    if after_literal && !opens_with_literal_dollar(text, next) {
                        break;
                    }
                    self.double_text(text, after_literal);
                }
                StringPart::Expr { expr, .. } => self.interpolation(expr, next),
            }
            index += 1;
        }
        self.push("\"");
        index
    }

    /// Literal text inside `"…"`. `leading_dollar` writes an opening `$`
    /// bare, where it splits the fragment from the one before it.
    fn double_text(&mut self, text: &str, leading_dollar: bool) {
        let chars: Vec<char> = text.chars().collect();
        for (index, &c) in chars.iter().enumerate() {
            let next = chars.get(index + 1).copied();
            match c {
                '"' | '`' | '{' => {
                    self.out.push('\\');
                    self.out.push(c);
                }
                '\\' if next.is_none_or(|n| {
                    matches!(n, '\\' | '"' | '$' | '`' | '{' | '}' | '\n' | '\r')
                }) =>
                {
                    self.push("\\\\");
                }
                '$' if !(index == 0 && leading_dollar) => self.push("\\$"),
                _ => self.out.push(c),
            }
        }
    }

    fn interpolation(&mut self, expr: &Expr, next: Option<&StringPart>) {
        let expr = expr.unpack();
        match expr {
            Expr::Variable(_)
            | Expr::VarWithModifier { .. }
            | Expr::Substitution(_)
            | Expr::ArithmeticExpansion(_) => self.expansion(expr, next_text_char(next)),
            _ => {
                self.push("{");
                let start = self.out.len();
                self.expr(expr, Pos::Value);
                // `{{` is an escaped brace, so an expression opening with a
                // brace is set apart from it.
                if self.out[start..].starts_with('{') {
                    self.out.insert(start, ' ');
                }
                self.push("}");
            }
        }
    }

    /// Text that reaches its parser verbatim and is then read for `$`
    /// expansions and backslash escapes: a `"""` string, a here-document
    /// body, an arithmetic expansion.
    fn body_parts(&mut self, parts: &[StringPart]) {
        for (index, part) in parts.iter().enumerate() {
            match part {
                StringPart::Lit { text, .. } => {
                    let last = index + 1 == parts.len();
                    let chars: Vec<char> = text.chars().collect();
                    for (at, &c) in chars.iter().enumerate() {
                        let next = chars.get(at + 1).copied();
                        match c {
                            '`' => self.push("\\`"),
                            '\\' if next
                                .is_none_or(|n| matches!(n, '$' | '`' | '\\' | '\n' | '\r')) =>
                            {
                                self.push("\\\\")
                            }
                            '$' if next.map_or(!last, starts_expansion) => self.push("\\$"),
                            _ => self.out.push(c),
                        }
                    }
                }
                StringPart::Expr { expr, .. } => {
                    let next = parts.get(index + 1).and_then(|next| match next {
                        StringPart::Lit { text, .. } => text.chars().next(),
                        StringPart::Expr { .. } => None,
                    });
                    match expr.unpack() {
                        Expr::Variable(name) => self.push(&body_dollar(name, next)),
                        other => self.expansion(other, next),
                    }
                }
            }
        }
    }

    fn multiline(&mut self, parts: &[StringPart]) {
        if let [
            StringPart::Lit {
                text,
                quote: QuoteKind::Single,
            },
        ] = parts
        {
            self.triple_quoted("'''", text);
            return;
        }
        let mut body = Writer::default();
        body.body_parts(parts);
        let raw = body.out;
        // Text that ends its last line is a here-document's body; other text
        // needs a block, which dedents.
        let heredoc = raw.ends_with('\n') && !raw.contains('\r');
        if !heredoc && !raw.contains("\"\"\"") && block_reads_back(&raw) {
            self.triple_quoted("\"\"\"", &raw);
        } else {
            self.value_heredoc(&raw, false);
        }
    }

    /// A `'''` or `"""` block whose content reads back, after the block's
    /// closing-line trim and dedent, as `text`.
    fn triple_quoted(&mut self, quotes: &str, text: &str) {
        self.push(quotes);
        self.out.push('\n');
        self.push(text);
        self.out.push('\n');
        if text.ends_with('\n') {
            self.out.push('\n');
        }
        self.push(quotes);
    }

    /// A here-document in value position. Its body follows the header's line
    /// at once, so it is written in place rather than queued.
    fn value_heredoc(&mut self, body: &str, quoted: bool) {
        let mut delimiter = String::from("EOF");
        let mut suffix = 0usize;
        while body.lines().any(|line| line == delimiter) {
            suffix += 1;
            delimiter = format!("EOF{suffix}");
        }
        self.push("<<");
        if quoted {
            self.quoted_delimiter(&delimiter);
        } else {
            self.push(&delimiter);
        }
        self.out.push('\n');
        self.push(body);
        self.push(&delimiter);
        self.out.push('\n');
    }

    /// Write a command word: an argument, a prefix assignment's value, a
    /// `mark` pattern.
    fn word(&mut self, expr: &Expr) {
        let expr = expr.unpack();
        match expr {
            Expr::String(parts) => self.word_parts(parts),
            Expr::Null | Expr::Bool(_) | Expr::Int(_) => self.primary(expr),
            Expr::Float(value) => {
                let shown = value.to_string();
                if shown.contains('.') && shown.parse::<f64>().ok() == Some(*value) {
                    self.push(&shown);
                } else {
                    self.parenthesized(|w| w.push(&float(*value)));
                }
            }
            Expr::Variable(_)
            | Expr::VarWithModifier { .. }
            | Expr::Substitution(_)
            | Expr::ArithmeticExpansion(_)
            | Expr::AnsiCQuote(_)
            | Expr::ProcessSubst { .. } => self.expansion(expr, None),
            Expr::MemberAccess { .. } if dollar_rooted(expr) => self.primary(expr),
            _ => self.parenthesized(|w| w.expr(expr, Pos::Pipeline)),
        }
    }

    fn word_parts(&mut self, parts: &[StringPart]) {
        if parts.is_empty() {
            self.push("\"\"");
            return;
        }
        if let [
            StringPart::Lit {
                text,
                quote: QuoteKind::Unquoted,
            },
        ] = parts
            && reads_as_value(text)
        {
            // An empty quoted string keeps the word text without adding to it.
            self.push(text);
            self.push("''");
            return;
        }
        let mut index = 0;
        while index < parts.len() {
            match &parts[index] {
                StringPart::Lit {
                    text,
                    quote: QuoteKind::Unquoted,
                } => self.push(text),
                StringPart::Lit {
                    text,
                    quote: QuoteKind::Single,
                } => self.single(text),
                StringPart::Lit {
                    text,
                    quote: QuoteKind::Escaped,
                } => self.escaped(text),
                StringPart::Lit {
                    quote: QuoteKind::Double,
                    ..
                }
                | StringPart::Expr {
                    quote: QuoteKind::Double,
                    ..
                } => {
                    index = self.double_group(parts, index);
                    continue;
                }
                StringPart::Expr { expr, .. } => {
                    let expr = expr.unpack();
                    if is_expansion(expr) {
                        self.expansion(expr, parts.get(index + 1).map(word_lead));
                    } else {
                        self.parenthesized(|w| w.expr(expr, Pos::Pipeline));
                    }
                }
            }
            index += 1;
        }
    }

    fn single(&mut self, text: &str) {
        if !text.contains('\'') {
            self.push("'");
            self.push(text);
            self.push("'");
        } else {
            self.push("r\"");
            self.push(text);
            self.push("\"");
        }
    }

    /// Backslash-escaped word text. The parser keeps the backslash before an
    /// ordinary character and drops it before a blank or a shell operator
    /// character, so the text is a run of those two kinds of escape.
    fn escaped(&mut self, text: &str) {
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            self.out.push('\\');
            if c == '\\'
                && let Some(kept) = chars.next()
            {
                self.out.push(kept);
            } else {
                self.out.push(c);
            }
        }
    }
}

fn binop(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Eq => "==",
        BinOp::Neq => "!=",
        BinOp::Lt => "<",
        BinOp::Lte => "<=",
        BinOp::Gt => ">",
        BinOp::Gte => ">=",
        BinOp::ReMatch => "~",
        BinOp::And => "and",
        BinOp::Or => "or",
    }
}

fn binop_precedence(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 1,
        BinOp::And => 2,
        BinOp::Eq
        | BinOp::Neq
        | BinOp::Lt
        | BinOp::Lte
        | BinOp::Gt
        | BinOp::Gte
        | BinOp::ReMatch => 3,
        BinOp::Add | BinOp::Sub => 4,
        BinOp::Mul | BinOp::Div => 5,
    }
}

/// A float literal that reads back as the same value.
fn float(value: f64) -> String {
    format!("{value:?}")
}

fn is_expansion(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Variable(_)
            | Expr::VarWithModifier { .. }
            | Expr::Substitution(_)
            | Expr::ArithmeticExpansion(_)
            | Expr::AnsiCQuote(_)
            | Expr::ProcessSubst { .. }
    )
}

/// Whether `expr` is a `$` expansion, or member access on one.
fn dollar_rooted(expr: &Expr) -> bool {
    match expr.unpack() {
        Expr::MemberAccess { expr, .. } => dollar_rooted(expr),
        Expr::ProcessSubst { .. } => false,
        expr => is_expansion(expr),
    }
}

/// `a.b.c`, a field path a `map` projection names without parentheses.
fn is_field_path(expr: &Expr) -> bool {
    match expr.unpack() {
        Expr::Ident(_) => true,
        Expr::MemberAccess { expr, .. } => is_field_path(expr),
        _ => false,
    }
}

/// Whether member access can follow `expr` without parentheses: a number
/// or a bare path would read the `.member` as part of itself.
fn member_base(expr: &Expr) -> bool {
    match expr.unpack() {
        Expr::String(parts) => !matches!(
            parts.as_slice(),
            [StringPart::Lit {
                quote: QuoteKind::Unquoted,
                ..
            }] | [
                _,
                StringPart::Lit {
                    quote: QuoteKind::Unquoted,
                    ..
                }
            ]
        ),
        Expr::Null
        | Expr::Bool(_)
        | Expr::Ident(_)
        | Expr::List(_)
        | Expr::Map(_)
        | Expr::Variable(_)
        | Expr::VarWithModifier { .. }
        | Expr::Substitution(_)
        | Expr::ArithmeticExpansion(_)
        | Expr::AnsiCQuote(_)
        | Expr::MemberAccess { .. } => true,
        _ => false,
    }
}

/// Whether `expr` reads back unparenthesized where words have command-word
/// boundaries.
fn operand_atom(expr: &Expr) -> bool {
    match expr {
        Expr::String(parts) => value_string(parts).is_some(),
        Expr::MemberAccess { .. } => dollar_rooted(expr),
        Expr::Null
        | Expr::Bool(_)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Ident(_)
        | Expr::List(_)
        | Expr::Map(_)
        | Expr::Range(_)
        | Expr::Variable(_)
        | Expr::VarWithModifier { .. }
        | Expr::Substitution(_)
        | Expr::ArithmeticExpansion(_)
        | Expr::AnsiCQuote(_)
        | Expr::ProcessSubst { .. } => true,
        _ => false,
    }
}

/// A string as one value-position token, when there is one: a quoted
/// string, a raw string, a bare path, or a `$VAR/path`.
fn value_string(parts: &[StringPart]) -> Option<String> {
    match parts {
        [] => Some("\"\"".to_string()),
        [
            StringPart::Lit {
                text,
                quote: QuoteKind::Unquoted,
            },
        ] => Some(text.clone()),
        [
            StringPart::Lit {
                text,
                quote: QuoteKind::Single,
            },
        ] => {
            let mut writer = Writer::default();
            writer.single(text);
            (!(text.contains('\'') && text.contains('"'))).then_some(writer.out)
        }
        [
            StringPart::Expr {
                expr,
                quote: QuoteKind::Unquoted,
            },
            StringPart::Lit {
                text,
                quote: QuoteKind::Unquoted,
            },
        ] if text.starts_with('/') => match expr.unpack() {
            Expr::Variable(name) if !is_special_parameter(name) => {
                let simple = dollar(name, Some('/'));
                (!simple.starts_with("${")).then(|| format!("{simple}{text}"))
            }
            _ => None,
        },
        _ if parts.iter().all(|part| part.quote() == QuoteKind::Double)
            && !parts
                .windows(2)
                .any(|pair| matches!(pair, [StringPart::Lit { .. }, StringPart::Lit { .. }])) =>
        {
            let mut writer = Writer::default();
            writer.double_group(parts, 0);
            Some(writer.out)
        }
        _ => None,
    }
}

/// Whether a bare word with this text is read as a value rather than text:
/// `true`, `false`, `null`, or a number in its canonical spelling.
fn reads_as_value(text: &str) -> bool {
    matches!(text, "true" | "false" | "null")
        || text
            .parse::<i64>()
            .is_ok_and(|number| number.to_string() == text)
        || (text.contains('.')
            && text
                .parse::<f64>()
                .is_ok_and(|number| number.is_finite() && number.to_string() == text))
}

/// Whether a literal fragment begins with a `$` that starts no expansion,
/// given the double-quoted part written after it.
fn opens_with_literal_dollar(text: &str, next: Option<&StringPart>) -> bool {
    let mut chars = text.chars();
    if chars.next() != Some('$') {
        return false;
    }
    match chars.next() {
        Some(c) => !starts_expansion(c),
        None => !matches!(next, Some(StringPart::Expr { .. })),
    }
}

/// The first character a word fragment is written with.
fn word_lead(part: &StringPart) -> char {
    match part {
        StringPart::Lit {
            text,
            quote: QuoteKind::Unquoted,
        } => text.chars().next().unwrap_or(' '),
        StringPart::Lit {
            text,
            quote: QuoteKind::Single,
        } => {
            if text.contains('\'') {
                'r'
            } else {
                '\''
            }
        }
        StringPart::Lit {
            quote: QuoteKind::Escaped,
            ..
        } => '\\',
        StringPart::Lit {
            quote: QuoteKind::Double,
            ..
        }
        | StringPart::Expr {
            quote: QuoteKind::Double,
            ..
        } => '"',
        StringPart::Expr { .. } => '$',
    }
}

/// The first character a part is written with, when it is literal text.
fn next_text_char(part: Option<&StringPart>) -> Option<char> {
    match part {
        Some(StringPart::Lit { text, .. }) => text.chars().next(),
        Some(StringPart::Expr { .. }) | None => None,
    }
}

fn is_special_parameter(name: &str) -> bool {
    matches!(name, "?" | "#" | "@" | "*" | "$" | "!")
}

/// Whether `$` followed by `c` begins an expansion in a word or a string.
fn starts_expansion(c: char) -> bool {
    matches!(c, '{' | '(' | '?' | '#' | '@' | '*' | '$' | '!' | '_') || c.is_alphanumeric()
}

/// `$name`, or `${name}` when the name or the text after it needs braces.
fn dollar(name: &str, next: Option<char>) -> String {
    if is_special_parameter(name) {
        return format!("${name}");
    }
    let mut chars = name.chars();
    let plain = match chars.next() {
        Some(c) if c.is_ascii_digit() => name.len() == 1,
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {
            chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        _ => false,
    };
    if plain && !next.is_some_and(|c| c.is_alphanumeric() || c == '_') {
        format!("${name}")
    } else {
        format!("${{{name}}}")
    }
}

/// `$name` inside an expansion body, where a name runs over every ASCII
/// letter, digit and underscore.
fn body_dollar(name: &str, next: Option<char>) -> String {
    if is_special_parameter(name) {
        return format!("${name}");
    }
    let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain && !next.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
        format!("${name}")
    } else {
        format!("${{{name}}}")
    }
}

/// The body of an `$'…'` string standing for `text`.
fn ansi_c(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_ascii_control() => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The body text of a here-document stage, exactly as it is read.
fn heredoc_body(content: &Expr) -> String {
    match content.unpack() {
        Expr::RawMultiLineString(text) => text.clone(),
        Expr::MultiLineString { parts } => {
            let mut writer = Writer::default();
            writer.body_parts(parts);
            writer.out
        }
        other => {
            let mut writer = Writer::default();
            writer.expr(other, Pos::Value);
            writer.out
        }
    }
}

/// Whether a `"""` block holding `raw` reads back as `raw`: the block drops
/// its closing line and dedents, so indented text needs a here-document.
fn block_reads_back(raw: &str) -> bool {
    let mut content = format!("{raw}\n");
    if raw.ends_with('\n') {
        content.push('\n');
    }
    trim_block_tail(&mut content);
    dedent(&content) == raw
}

/// The brace word a `for` iterable list was expanded from, when one reads
/// back as exactly that list.
fn brace_word(items: &[Expr]) -> Option<String> {
    let mut words = Vec::with_capacity(items.len());
    for item in items {
        let word = match item.unpack() {
            Expr::Int(value) => value.to_string(),
            Expr::String(parts) => StringPart::literal_text(parts)?,
            _ => return None,
        };
        let path_char = |c: char| {
            c.is_alphanumeric()
                || matches!(
                    c,
                    '_' | '-'
                        | '/'
                        | '.'
                        | '~'
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '!'
                        | ':'
                        | '%'
                        | '+'
                        | '@'
                )
        };
        if word.is_empty() || !word.chars().all(path_char) {
            return None;
        }
        words.push(word);
    }
    let brace = format!("{{{}}}", words.join(","));
    let expanded = brace_iterable(Expr::String(vec![StringPart::unquoted(brace.clone())]));
    let expected = Expr::List(items.iter().map(|item| item.unpack().clone()).collect());
    (expanded == expected).then_some(brace)
}

#[cfg(test)]
#[expect(
    clippy::panic,
    reason = "A failed round trip reports the source and the written text"
)]
mod tests {
    use super::*;
    use crate::Parser;
    use serde_json::Value;

    /// The tree as data, with `Spanned` wrappers removed: spans record where
    /// text was, which a rewrite is free to change.
    fn unspanned(value: Value) -> Value {
        match value {
            Value::Object(map) => {
                if let Some(Value::Object(spanned)) = map.get("Spanned")
                    && map.len() == 1
                    && let Some(inner) = spanned.get("expr").or_else(|| spanned.get("stmt"))
                {
                    return unspanned(inner.clone());
                }
                Value::Object(map.into_iter().map(|(k, v)| (k, unspanned(v))).collect())
            }
            Value::Array(items) => Value::Array(items.into_iter().map(unspanned).collect()),
            other => other,
        }
    }

    fn tree(stmts: &[Stmt]) -> Value {
        unspanned(serde_json::to_value(stmts).expect("the AST serializes"))
    }

    fn parse(source: &str) -> Vec<Stmt> {
        Parser::new(source)
            .parse_statements()
            .unwrap_or_else(|error| panic!("{source:?} does not parse: {error}"))
    }

    fn assert_round_trip(source: &str) -> String {
        let original = parse(source);
        let written = stmts(&original);
        let reparsed = Parser::new(&written)
            .parse_statements()
            .unwrap_or_else(|error| {
                panic!("source {source:?}\nwritten {written:?}\ndoes not parse: {error}")
            });
        assert_eq!(
            tree(&original),
            tree(&reparsed),
            "source {source:?}\nwritten {written:?}"
        );
        written
    }

    const CORPUS: &[&str] = &[
        "let a = null",
        "let a = true; let b = false",
        "let a = 42; let b = -7; let c = 9223372036854775807; let d = -9223372036854775808",
        "let a = 1.5; let b = -0.25; let c = 1e300; let d = 1.5e-7; let e = 0.1",
        "let a = 1_000",
        "let a = 5s; let b = 10ms",
        "let a = 4KiB",
        "let a = \"plain\"",
        "let a = 'single'",
        "let a = r\"raw \\d+ 'q'\"",
        "let a = \"\"",
        "let a = [1, \"two\", [3], {k: 4}]",
        "let a = []",
        "let a = {}",
        "let a = {name: \"x\", \"odd key\": 1, \"q\\\"k\": 2, n: [1, 2]}",
        "let a = $b",
        "let a = $b.c.d",
        "let a = $?; let b = $#; let c = $@; let d = $*; let e = $$; let f = $!; let g = $1",
        "let a = ${10}",
        "let a = $HOME/bin",
        "let a = /usr/local/bin",
        "let a = ./rel",
        "let a = ~/x",
        "let a = $'tab\\there\\nnew \\'q\\' \\\\ \\x01'",
        "let a = $((1 + $x * (2 - 3)))",
        "let a = $(ls | count)",
        "let a = $(a; b && c)",
        "let a = `ls -l`",
        "let a = $| ls | count |",
        "let a = <(ls)",
        "echo >(cat > out.txt)",
        "let a = 1 + 2 * 3",
        "let a = (1 + 2) * 3",
        "let a = 1 - (2 - 3)",
        "let a = (1 - 2) - 3",
        "let a = 8 / (4 / 2)",
        "let a = $x == 1 and $y != 2 or $z < 3",
        "let a = $x and ($y or $z)",
        "let a = $x && $y || $z",
        "let a = $x <= 1 or $x >= 2 or $x > 3",
        "let a = !$x",
        "let a = !($x == 1)",
        "let a = -$x",
        "let a = -(1 + 2)",
        "let a = $s ~ \"^a.*$\"",
        "let a = a + 1",
        "let a = cpu.load * 2",
        "if $x { echo a }",
        "if $x { echo a } else { echo b }",
        "if $x { echo a } else if $y { echo b } else { echo c }",
        "let v = if $x { 1 } else { 2 }",
        "if $x == 1 {\n    echo one\n} else {\n    if $y { echo two }\n}",
        "while $i < 3 { i += 1 }",
        "for x in [1, 2, 3] { echo $x }",
        "for x in {1..5} { echo $x }",
        "for x in {10..1..3} { echo $x }",
        "for x in {a,b,c} { echo $x }",
        "for x in {01..03} { echo $x }",
        "for x in $(ls) { echo $x; break; continue }",
        "fn f() { return }",
        "fn f() { return 1 + 2 }",
        "fn add(a, b: Int) -> Int { return $a + $b }",
        "fn check(node: {ip: String, status: String, ..rest} as alias) { ping }",
        "fn rest(x: {..}) { echo }",
        "fn e() {}",
        "match $x { 1 => \"one\", -2 => \"neg\", 1.5 => \"f\", \"s\" => \"str\", null => 0, true => 1, _ => 2 }",
        "match $x { {name: n, age: 3, ..} => { echo $n }, {..} => { echo any }, v => v }",
        "match $x { _ => { ls; echo done } }",
        "match $x { _ => {a: 1} }",
        "try { risky } catch e { echo $e }",
        "try { risky } catch |err| { echo $err }",
        "with caps(net.all, process.spawn) { curl x }",
        "unsafe { rm -rf x }",
        "local a",
        "local a = 1",
        "local a: Int = 1",
        "let a: {port: Int, ..} = $cfg",
        "a = 1",
        "a = $b + 1",
        "A=1",
        "A=foo",
        "A='x y'",
        "A=\"x {y}\"",
        "A=$HOME/bin",
        "A=",
        "a += 1; a -= 2; a *= 3; a /= 4",
        "exit",
        "exit 3",
        "on SIGINT { echo bye }",
        "on EXIT cleanup",
        "every 10s { echo tick }",
        "every 2m { echo }",
        "every 1h { echo }",
        "$=c = ls | count",
        "$=c = every 5s { date }",
        "source config.fsh",
        "source --bash ~/.bashrc",
        "source \"$HOME/x.fsh\"",
        "sh { echo $1 | tr a b; if true; then :; fi }",
        "sh {\n  cat <<EOF\n  }\nEOF\n}",
        "sleep 1 &",
        "a && b || c",
        "a & \nb",
        "x = 1 && y",
        "# a comment\necho hi # trailing",
        "#!/usr/bin/env fsh\necho shebang",
        "echo a b c",
        "echo \"double $x {y} ${z:-d}\" 'single' bare",
        "echo foo'*'*.rs",
        "echo \"a\"\"b\"",
        "echo a\\ b \\; \\| x\\y \\\\",
        "echo \\$HOME",
        "echo ${x}y $x/y",
        "echo $x.y",
        "echo pre$(date)post",
        "echo $((1+2))x",
        "echo {a,b}{c,d}",
        "echo {}",
        "echo *.txt **/*.rs file?.md [ab]c",
        "echo -n -5 --long=x +x",
        "echo true false null 3 1.5 1e5 007 +2",
        "echo (1 + 2) ({a: 1}) ([1, 2])",
        "echo {a: 1}",
        "echo \"\"",
        "echo ''",
        "echo $'esc\\n'",
        "echo \"\"\"tri\nple\"\"\"",
        "echo '''raw\nblock'''",
        "echo r\"raw\\d\"",
        "echo \"{$x}\" \"{1 + 2}\" \"{ {a: 1}}\" \"\\{lit}\" \"{{also}\"",
        "echo \"a\\\"b\\\\c\\$d\\`e\"",
        "echo \"trailing $\" \"$ \" \"cost $5\"",
        "echo \"\\d+\\.rs$\"",
        "echo user@host:path @scope/pkg",
        "echo a=b =c",
        "echo :x ,y %z",
        "/bin/ls -la",
        "./run.sh",
        "~/bin/tool x",
        "../up",
        "clang++ -O2 x.cpp",
        "[ -f x ]",
        "[ $a = b ]",
        "FOO=1 BAR=x cmd arg",
        "FOO= cmd",
        "ls | FOO=1 env",
        "find . -name '*.rs' -exec rm {} \\;",
        "ff . size >= 5MB name = x",
        "export A=1",
        "ls | filter size > 100 | sort size desc | limit 5",
        "ls | filter name ~ \"^a\" and size > 1",
        "ls | filter (-size) > 0",
        "ls | map name size",
        "ls | map name, (size / 1024), $x, info.owner",
        "ls | sort name",
        "ls | sort -n",
        "ls | mark foo",
        "ls | count",
        "ls | limit $n",
        "ls | @json | @yaml | @msgpack | @text | @csv | @table | @bar | @inspect",
        "graph | traverse friends",
        "cat x | hash | hash -a 512 | hash -a xof -o 64 --per-record",
        "hash file.txt",
        "ls > out.txt",
        "ls >> out.txt",
        "ls 2> err.txt",
        "ls 2>> err.txt",
        "ls &> all.txt",
        "ls &>> all.txt",
        "ls 1> out.txt",
        "ls > $HOME/out.txt",
        "ls > \"spaced name.txt\"",
        "cat < in.txt",
        "< in.txt cat",
        "cat 0< in.txt",
        "ls 2>&1 | grep x",
        "ls > f 2>&1",
        "ls 2>&1 > f",
        "ls >&2",
        "ls 2>&-",
        "a > f | b",
        "a | > f b",
        "cat <<< \"here string\"",
        "cat <<< $x",
        "cat <<EOF\nline $x\n  indented ${y}\nlit \\$z\nEOF",
        "cat <<'EOF'\nraw $x {y}\nEOF",
        "cat <<-EOF\n\tstripped\nEOF",
        "cat <<\"EOF\"\nquoted\nEOF",
        "cat <<A; cat <<B\na\nA\nb\nB",
        "cat <<A && cat <<B\na\nA\nb\nB",
        "if true {\n    cat <<EOF\n    body\nEOF\n}",
        "let x = $(cat <<EOF\nin sub\nEOF\n)",
        "let x = <<EOF\nvalue $y\nEOF",
        "let x = <<'EOF'\nraw\nEOF",
        "let x = \"\"\"\n    a\n      b\n    \"\"\"",
        "let x = '''\n    a\n    b\n'''",
        "let x = \"\"\"\nends with newline\n\n\"\"\"",
        "let x = \"\"\"one line\"\"\"",
        "diff <(ls a) <(ls b)",
        "ls | tee >(gzip > out.gz) | count",
        "echo ${x:t} ${x:h} ${x:r} ${x:e} ${x:u} ${x:l}",
        "echo ${x:-default} ${x:=assign} ${x:?msg} ${x:+alt}",
        "echo ${x:-} ${x:-$y} ${x:-\"q $z\"} ${x:-'s'} ${x:-a\\}b}",
        "echo ${x:2} ${x:2:3} ${x: -2} ${x: -2:1}",
        "echo ${x#pre} ${x##*/} ${x%.rs} ${x%%.*}",
        "echo ${x/a/b} ${x//a/b} ${x/a} ${x//\\//_}",
        "echo ${#x}",
        "echo \"${x:-d} ${#y}\"",
        "echo \"a\"'b'c",
        "echo 'it'\\''s'",
        "echo $x$y $1$2 a$ \"$\" \"a$\" \"$$\"",
        "echo ${x:-$(cmd)} ${x:-a b} ${x:-\"nested $y\"} \"${x:-\"in quotes\"}\"",
        "let x = $(echo \"a b\")",
        "echo \"$(echo \"$(date)\")\" \"a $(b; c) d\"",
        "echo $(( ${x:-1} + $(echo 2) )) \"$((1+2))\" $(( -1 )) $(( 2 ** 3 )) $(( x << 2 ))",
        "echo \"`date`\" `date`",
        "while $(true) {}",
        "let x = [$a, \"b\", c.d]",
        "let m = {a: {b: [1, {c: 2}]}}",
        "let s = \"{m.a.b} {$m.a} {\"inner\"} { x } a{if $c {1} else {2}}b\"",
        "ls | map (a.b + 1) ((1))",
        "ls | filter !$x",
        "ls | filter -$x > 0",
        "echo -$x",
        "x = -1",
        "fn f a b { echo }",
        "fn f -> Int { return 1 }",
        "on EXIT {}",
        "let x = $(# c\nls\n)",
        "echo a#b a #b",
        "ls|wc",
        "ls && echo ok || echo fail &",
        "$x | @json",
        "echo $x | count",
        "echo \"héllo\" é ünï",
        "echo \"tab\there\" 'tab\there'",
        "echo \"line1\\nline2\"",
        "echo \"real\nnewline\"",
        "let a = \"x\" ~ \"y\"",
        "let a = 1 == 1 == true",
        "let a = !!$x",
        "let a = -(-$x)",
        "let a = $x.y.z * -$w",
        "return $| ls |",
        "diff <(cat <<A) b\na\nA",
        "sort size",
        "filter x > 1",
        "count",
        "limit 5",
        "map a b",
        "echo \"#x\" \\#x a\\\\ \"\\\\\" 'a\\'",
        "X=\"$(cmd)\" cmd2 \"x y\"",
        "A=\"x y\" cmd",
        "let p = \"$HOME/x\"",
        "echo ~ ~/x ~user",
        "cd -",
        "cmd - <<EOF\nx\nEOF",
        "python3 - <<'PY'\nprint(1)\nPY",
        "echo $#x \"${x}${y}\" \"$x$y\" \"${x}_suffix\" \"$x-y\" \"$x.y\" \"{x}y\"",
        "let a = $| ls | filter size > 1 |",
        "ls | filter (size > 1 and name ~ \"x\") or $all",
        "for x in [{a: 1}] { }",
        "for x in $list {}",
        "let a = [(-x)]",
        "let x = 1; let y = 2",
        "let big = 1.7976931348623157e308",
        "let tiny = 5e-324",
        "let neg = -0.0",
        "echo 1.5 -2.5 0.1",
        "echo (1e300) (-0.0)",
        "let a = (1.5).x",
        "let a = (5).x",
        "let a = true.x",
        "let a = $(ls).x",
        "let a = ${x:-1}.y",
        "let a = (a.txt).b",
        "echo $(ls).x",
        "ls | tee <(cat) > /dev/null",
        "echo <(ls)x",
        "echo \"{[1, 2]}\" \"{(ls)}\"",
        "let a = $'\\e[31m' + $'\\u00e9'",
        "let a = if $x { 1 } else if $y { 2 }",
        "let a = (if $x { 1 } else { 2 }) + 1",
        "let a = $x ~ ($y + \"z\")",
        "if !$x { exit 1 }",
        "if $x and !($y or $z) { echo }",
        "let a = {\"a,b\": 1}",
        "let a = {\"x:y\": 1, b2_c: 2}",
        "let a = {\"\": 1}",
        "ls | sort desc",
        "ls | sort desc desc",
        "ls | sort size asc",
        "echo --per-record -a",
        "echo a, b",
        "echo {1..3} {true,null} {1.5,x}",
    ];

    #[test]
    fn every_corpus_snippet_reads_back_as_the_same_tree() {
        for source in CORPUS {
            assert_round_trip(source);
        }
    }

    #[test]
    fn writing_is_stable() {
        for source in CORPUS {
            let once = stmts(&parse(source));
            assert_eq!(once, stmts(&parse(&once)), "source {source:?}");
        }
    }

    #[test]
    fn literal_text_keeps_its_quoting() {
        let cases = [
            ("echo \"say \\\"hi\\\"\"", "echo \"say \\\"hi\\\"\"\n"),
            (
                "echo \"\\{not interpolated}\"",
                "echo \"\\{not interpolated}\"\n",
            ),
            ("echo \"back\\\\slash\"", "echo \"back\\slash\"\n"),
            ("echo \"\\$HOME\"", "echo \"\\$HOME\"\n"),
            ("echo \"two words\"", "echo \"two words\"\n"),
            ("echo *.rs", "echo *.rs\n"),
            ("echo '*.rs'", "echo '*.rs'\n"),
            ("echo a\\ b", "echo a\\ b\n"),
            ("echo \"{$x} {y}\"", "echo \"$x {y}\"\n"),
        ];
        for (source, expected) in cases {
            assert_eq!(assert_round_trip(source), expected, "source {source:?}");
        }
    }

    #[test]
    fn literal_strings_are_escaped_where_their_characters_are_syntax() {
        let text = "a \"q\" {b} \\ $c $ `d`";
        let stmt = Stmt::Expr(Expr::Pipeline(Pipeline::new(vec![
            PipelineStage::CommandCall {
                name: "echo".into(),
                args: vec![Expr::String(vec![StringPart::Lit {
                    text: text.into(),
                    quote: QuoteKind::Double,
                }])],
                env: Vec::new(),
                span: crate::span::Span::detached(),
            },
        ])));
        let written = stmts(std::slice::from_ref(&stmt));
        assert_eq!(tree(&parse(&written)), tree(&[stmt]), "written {written:?}");
    }

    #[test]
    fn binary_operators_keep_their_grouping() {
        assert_eq!(
            assert_round_trip("let a = (b + c) * d"),
            "let a = (b + c) * d\n"
        );
    }
}
