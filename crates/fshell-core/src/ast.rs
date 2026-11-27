// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::span::Span;

/// An expression in the fshell AST.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Expr {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Vec<StringPart>), // Supports interpolation: e.g. "Hello, {name}!"
    Ident(String), // Bare identifier — resolves to variable if defined, else string (bare word as string)
    List(Vec<Expr>),
    /// An integer brace range in iteration position (`for i in {1..9}`):
    /// the numbers it stands for, produced one at a time.
    Range(crate::range::IntRange),
    Map(Vec<(String, Expr)>),
    Variable(String),
    BinaryOp {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
        /// The operation's text, from its left operand to its right, where an
        /// error in applying the operator is reported.
        #[serde(skip, default = "default_span")]
        span: Span,
    },
    /// Unary boolean negation: `!expr`
    Not(Box<Expr>),
    /// Unary arithmetic negation: `-expr`
    Neg(Box<Expr>),
    MemberAccess {
        expr: Box<Expr>,
        member: String,
    },
    Pipeline(Pipeline),
    /// A captured inline pipeline: $| cmd1 | cmd2 | — returns captured Val output.
    InlinePipeline(Pipeline),
    /// A command substitution whose body is a statement list, e.g. `$(a; b)` or
    /// `$(a && b)`. Evaluated in a captured environment; the collected output is
    /// the value. A single-pipeline body stays an [`Expr::InlinePipeline`].
    Substitution(Vec<Stmt>),
    /// Parameter expansion with modifier: ${var:t}, ${var:h}, ${var:r}, ${var:e}
    VarWithModifier {
        name: String,
        modifier: ParamModifier,
    },
    /// Process substitution: <(command) or >(command)
    ProcessSubst {
        direction: ProcessSubstDirection,
        pipeline: Pipeline,
    },
    /// $((expr)) — arithmetic expansion
    ArithmeticExpansion(Box<Expr>),
    /// ANSI-C quoted string: $'hello\nworld' — escape sequences interpreted, no interpolation.
    AnsiCQuote(String),
    /// Raw multi-line string (''' or heredoc with quoted delimiter) — no
    /// interpolation, no escaping.
    RawMultiLineString(String),
    /// Multi-line string with interpolation. Indentation was resolved while
    /// parsing; the stored parts are the final text.
    MultiLineString {
        parts: Vec<StringPart>,
    },
    If {
        condition: Box<Expr>,
        then_body: Vec<Stmt>,
        else_body: Option<Vec<Stmt>>,
    },
    Spanned {
        expr: Box<Expr>,
        #[serde(skip, default = "default_span")]
        span: Span,
    },
}

/// The body of an `on` signal handler — either an inline block or a function name.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum OnHandler {
    /// Inline block of statements.
    Block(Vec<Stmt>),
    /// Name of a registered function to call.
    FunctionName(String),
}

/// How a fragment of a word was written, which decides whether its characters
/// are literal data or pattern syntax.
///
/// This has to be tracked per fragment, not per word. `foo'*'*.rs` is one word
/// whose middle `*` is literal and whose trailing `*.rs` is a pattern, so a
/// single "the word was quoted" flag is not expressive enough to describe it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum QuoteKind {
    /// Bare text. Pattern metacharacters are active and the field is splittable.
    Unquoted,
    /// `'…'` — every character is literal, never a pattern.
    Single,
    /// `"…"` — interpolated, but every character is literal, never a pattern.
    Double,
    /// Backslash-escaped source text. Literal like quoted text, but no
    /// interpolation; the text keeps whatever backslashes the parser retained.
    Escaped,
}

impl QuoteKind {
    /// Whether characters in this fragment are literal rather than pattern
    /// syntax. Expansion must not treat them as metacharacters.
    pub fn is_literal(self) -> bool {
        !matches!(self, QuoteKind::Unquoted)
    }
}

/// A segment of an interpolated string.
///
/// Each segment records how it was written, so the distinction between data and
/// pattern syntax survives parsing all the way to expansion. Consumers that only
/// need the word's text can ignore `quote`; consumers that glob or split the
/// result cannot.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum StringPart {
    Lit { text: String, quote: QuoteKind },
    Expr { expr: Box<Expr>, quote: QuoteKind },
}

impl StringPart {
    /// Literal text that fsh synthesised itself, so it has no source quoting.
    ///
    /// For parser sites use the struct literal instead: choosing a `QuoteKind`
    /// there is a real decision about how the text behaves.
    pub fn unquoted(text: impl Into<String>) -> Self {
        StringPart::Lit {
            text: text.into(),
            quote: QuoteKind::Unquoted,
        }
    }

    /// The quoting of this fragment, whichever variant it is.
    pub fn quote(&self) -> QuoteKind {
        match self {
            StringPart::Lit { quote, .. } | StringPart::Expr { quote, .. } => *quote,
        }
    }

    /// The word's text, if the whole word is literal — of any quoting form.
    ///
    /// This is the faithful translation of "this word is a plain string": before
    /// quote provenance existed, all literal text lived in a single `Lit`, so
    /// callers asked `parts.len() == 1`. A word may now be several literal
    /// fragments (`foo'bar'`), and those still mean a plain string.
    pub fn literal_text(parts: &[StringPart]) -> Option<String> {
        let mut text = String::new();
        for part in parts {
            match part {
                StringPart::Lit { text: lit, .. } => text.push_str(lit),
                StringPart::Expr { .. } => return None,
            }
        }
        Some(text)
    }
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    ReMatch,
    And,
    Or,
}

impl BinOp {
    /// How tightly the operator binds; a higher value binds tighter.
    pub fn precedence(self) -> u8 {
        match self {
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

    /// Comparisons share a precedence and do not chain: `a < b < c` is not
    /// an expression.
    pub fn is_comparison(self) -> bool {
        self.precedence() == BinOp::Eq.precedence()
    }
}

/// A pipeline of sequential steps.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Pipeline {
    /// Pipeline stages in source order.
    ///
    /// Redirections remain in this sequence so their order is available to the
    /// executor. `boundaries` identifies the positions at which a `|` was
    /// parsed; a boundary at `n` separates `stages[..n]` from
    /// `stages[n..]`. Keeping this metadata alongside the flat stage list
    /// preserves the public AST shape while retaining the distinction between
    /// `cmd > file | next` and `cmd | > file next`.
    pub stages: Vec<PipelineStage>,
    #[serde(default)]
    pub boundaries: Vec<usize>,
}

impl Pipeline {
    pub fn new(stages: Vec<PipelineStage>) -> Self {
        let mut saw_operation = stages.first().is_some_and(|stage| {
            !matches!(
                stage,
                PipelineStage::Write { .. }
                    | PipelineStage::Read { .. }
                    | PipelineStage::FdRedirect { .. }
                    | PipelineStage::Heredoc { .. }
                    | PipelineStage::HereString { .. }
            )
        });
        let mut boundaries = Vec::new();
        for (index, stage) in stages.iter().enumerate().skip(1) {
            let is_redirect = matches!(
                stage,
                PipelineStage::Write { .. }
                    | PipelineStage::Read { .. }
                    | PipelineStage::FdRedirect { .. }
                    | PipelineStage::Heredoc { .. }
                    | PipelineStage::HereString { .. }
            );
            if !is_redirect {
                if saw_operation {
                    boundaries.push(index);
                }
                saw_operation = true;
            }
        }
        Self { stages, boundaries }
    }
}

/// Individual stage inside a pipeline.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PipelineStage {
    CommandCall {
        name: String,
        args: Vec<Expr>,
        env: Vec<(String, Expr)>,
        #[serde(skip, default = "default_span")]
        span: Span,
    },
    Filter {
        condition: Expr,
    },
    Map {
        projections: Vec<Expr>,
    },
    Sort {
        column: String,
        descending: bool,
        /// Where the column was named.
        #[serde(skip, default = "default_span")]
        span: Span,
    },
    Mark {
        pattern: Expr,
    },
    Count,
    Limit {
        amount: Expr,
    },
    BoundaryOperator {
        format: SerializationFormat,
    },
    Traverse {
        edge_label: Expr,
    },
    Write {
        path: Expr,
        append: bool,
        redirect_stdout: bool,
        redirect_stderr: bool,
    },
    /// Redirect standard input from a file: `< path` or `0< path`.
    Read {
        path: Expr,
    },
    /// Redirect a file descriptor to another file descriptor: `N>&M` (e.g. `2>&1` for stderr→stdout).
    FdRedirect {
        /// Source file descriptor (1 for stdout, 2 for stderr).
        src_fd: i32,
        /// Destination file descriptor to duplicate to.
        dst_fd: i32,
    },
    /// Heredoc input: `<<DELIM` / `<<-DELIM` / `<<'DELIM'` — content is the resolved heredoc body.
    Heredoc {
        /// Delimiter word (e.g. `EOF`, `TOML`).
        delimiter: String,
        /// The evaluated body: `RawMultiLineString` if quoted, `MultiLineString` otherwise.
        content: Expr,
        /// Whether `<<-` was used (strip leading tabs from content lines).
        strip_tabs: bool,
        /// Whether the delimiter was quoted (no interpolation).
        quoted: bool,
    },
    /// Here-string input: `<<< word` — word is expanded and fed as stdin with trailing newline.
    HereString {
        content: Expr,
    },
}

/// Supported boundary serialization formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SerializationFormat {
    Json,
    Yaml,
    MsgPack,
    Text,
    Csv,
    Table,
    Bar,
    Inspect,
}

impl SerializationFormat {
    /// Every format, in the order documentation and completion list them.
    pub const ALL: &'static [SerializationFormat] = &[
        SerializationFormat::Json,
        SerializationFormat::Yaml,
        SerializationFormat::MsgPack,
        SerializationFormat::Text,
        SerializationFormat::Csv,
        SerializationFormat::Table,
        SerializationFormat::Bar,
        SerializationFormat::Inspect,
    ];

    /// The word after the `@` that names the format in source.
    pub const fn name(self) -> &'static str {
        match self {
            SerializationFormat::Json => "json",
            SerializationFormat::Yaml => "yaml",
            SerializationFormat::MsgPack => "msgpack",
            SerializationFormat::Text => "text",
            SerializationFormat::Csv => "csv",
            SerializationFormat::Table => "table",
            SerializationFormat::Bar => "bar",
            SerializationFormat::Inspect => "inspect",
        }
    }

    pub fn from_name(name: &str) -> Option<SerializationFormat> {
        Self::ALL
            .iter()
            .copied()
            .find(|format| format.name() == name)
    }

    pub const fn summary(self) -> &'static str {
        match self {
            SerializationFormat::Json => "Decode JSON into values, or encode values as JSON",
            SerializationFormat::Yaml => {
                "Decode YAML documents into values, or encode values as YAML"
            }
            SerializationFormat::MsgPack => {
                "Decode MessagePack into values, or encode values as MessagePack bytes"
            }
            SerializationFormat::Text => "Read the stream as plain text, or render values as text",
            SerializationFormat::Csv => "Decode CSV into records, or encode records as CSV",
            SerializationFormat::Table => "Render records as a terminal table",
            SerializationFormat::Bar => "Render labelled numbers as a horizontal bar chart",
            SerializationFormat::Inspect => {
                "Open records in the interactive inspector at a terminal, a table elsewhere"
            }
        }
    }
}

/// The words that open a pipeline stage of the language's own, as opposed to
/// a command call. Each is a command call when a `-flag` follows it, and
/// `sort` is a stage only before a column word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageKeyword {
    Filter,
    Map,
    Sort,
    Mark,
    Count,
    Limit,
    Traverse,
}

impl StageKeyword {
    pub const ALL: &'static [StageKeyword] = &[
        StageKeyword::Filter,
        StageKeyword::Map,
        StageKeyword::Sort,
        StageKeyword::Mark,
        StageKeyword::Count,
        StageKeyword::Limit,
        StageKeyword::Traverse,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            StageKeyword::Filter => "filter",
            StageKeyword::Map => "map",
            StageKeyword::Sort => "sort",
            StageKeyword::Mark => "mark",
            StageKeyword::Count => "count",
            StageKeyword::Limit => "limit",
            StageKeyword::Traverse => "traverse",
        }
    }

    pub fn from_name(name: &str) -> Option<StageKeyword> {
        Self::ALL.iter().copied().find(|stage| stage.name() == name)
    }

    pub const fn summary(self) -> &'static str {
        match self {
            StageKeyword::Filter => "Keep the records a condition holds for",
            StageKeyword::Map => "Project each record onto named fields",
            StageKeyword::Sort => "Order records by a field",
            StageKeyword::Mark => "Annotate lines that match a pattern",
            StageKeyword::Count => "Count the items in the stream",
            StageKeyword::Limit => "Keep only the first items of the stream",
            StageKeyword::Traverse => "Follow an edge label through an object graph",
        }
    }

    /// Whether the stage's operands name fields of the records it receives.
    pub const fn takes_field(self) -> bool {
        matches!(
            self,
            StageKeyword::Filter | StageKeyword::Map | StageKeyword::Sort
        )
    }
}

/// Whether the text after a stage name, `rest`, opens a `-flag`: the word is
/// then a command call, not the stage.
pub fn flag_follows_stage_name(rest: impl IntoIterator<Item = char>) -> bool {
    rest.into_iter().find(|c| !matches!(c, ' ' | '\t')) == Some('-')
}

/// The words the native grammar reserves in statement position. `unsafe`,
/// `sh`, `posix` and `bash` open a block only before `{`, and are commands
/// otherwise.
pub const STATEMENT_KEYWORDS: &[&str] = &[
    "let", "local", "fn", "match", "try", "catch", "finally", "with", "caps", "unsafe", "break",
    "continue", "return", "for", "in", "while", "if", "else", "exit", "on", "source", "sh",
    "posix", "bash", "every",
];

/// The words that are values: `true`, `false` and `null`.
pub const LITERAL_KEYWORDS: &[&str] = &["true", "false", "null"];

/// The `catch` half of a `try`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CatchClause {
    /// The name the diagnostic record is bound to inside the body.
    pub var: String,
    /// `try --status`: catch command failures as well as engine failures.
    #[serde(default)]
    pub status: bool,
    pub body: Vec<Stmt>,
}

/// A statement in the fshell AST.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Stmt {
    Local {
        name: String,
        /// Optional declared type; the bound value is checked against it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ty: Option<TypeConstraint>,
        expr: Option<Expr>,
    },
    Let {
        name: String,
        /// Optional declared type; the bound value is checked against it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ty: Option<TypeConstraint>,
        expr: Expr,
    },
    Assign {
        name: String,
        expr: Expr,
    },
    Update {
        name: String,
        op: BinOp,
        expr: Expr,
    },
    FnDef {
        name: String,
        params: Vec<Param>,
        ret_type: Option<String>,
        body: Vec<Stmt>,
    },
    Match {
        expr: Expr,
        arms: Vec<MatchArm>,
    },
    TryCatch {
        try_body: Vec<Stmt>,
        catch: Option<CatchClause>,
        finally_body: Option<Vec<Stmt>>,
    },
    WithCaps {
        caps: Vec<Expr>,
        body: Vec<Stmt>,
    },
    ReactiveCell {
        name: String,
        pipeline: Pipeline,
    },
    ReactiveCellEvery {
        name: String,
        duration: u64,
        unit: TimeUnit,
        body: Vec<Stmt>,
    },
    Unsafe {
        body: Vec<Stmt>,
    },
    Source {
        path: Expr,
        bash: bool,
    },
    /// Inline POSIX shell block — `sh { ... }`
    /// The body is raw POSIX source executed via the fshell-posix engine against the same Env.
    PosixBlock {
        body: String,
    },
    While {
        condition: Expr,
        body: Vec<Stmt>,
    },
    /// `for <var> in <expr> { ... }`
    For {
        var: String,
        iter: Expr,
        body: Vec<Stmt>,
    },
    /// `break` — exits the nearest enclosing while/for loop.
    Break,
    /// `continue` — skips to the next iteration of the nearest enclosing loop.
    Continue,
    /// `return <expr>` — returns a value from a function body.
    Return(Expr),
    /// Exit the shell or script with an optional exit code.
    Exit(Option<Expr>),
    /// Register a signal/event handler (e.g., on exit { cleanup }, on sigint { ... }).
    On {
        signal: String,
        handler: OnHandler,
    },
    /// Run a statement in the background (async, non-blocking).
    Background(Box<Stmt>),
    Every {
        duration: u64,
        unit: TimeUnit,
        body: Vec<Stmt>,
    },
    And(Box<Stmt>, Box<Stmt>),
    Or(Box<Stmt>, Box<Stmt>),
    Comment(String),
    Expr(Expr),
    Spanned {
        stmt: Box<Stmt>,
        #[serde(skip, default = "default_span")]
        span: Span,
    },
}

/// Function parameter with optional structural type constraints.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Param {
    pub name: String,
    pub constraint: TypeConstraint,
}

/// Types of structural and gradual typing constraints.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum TypeConstraint {
    Any,
    Primitive(String),
    Structural {
        fields: Vec<(String, TypeConstraint)>,
        rest: bool,
        alias: Option<String>,
    },
}

/// Pattern in structural pattern matching.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum MatchPattern {
    Wildcard,
    /// A bare identifier binds the matched value to a name (irrefutable).
    Bind(String),
    Literal(LiteralPattern),
    Map {
        fields: Vec<(String, MatchPattern)>,
        rest: bool,
    },
}

/// Basic pattern matching literal types.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum LiteralPattern {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

/// A single arm in a match expression.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MatchArm {
    pub pattern: MatchPattern,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TimeUnit {
    Second,
    Minute,
    Hour,
}

/// Parameter expansion modifiers for ${var:...} and ${var#...} etc.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ParamModifier {
    // Legacy path modifiers
    /// :t — tail (basename)
    Tail,
    /// :h — head (dirname)
    Head,
    /// :r — root (remove extension)
    Root,
    /// :e — extension
    Ext,

    // Colon-prefixed operators
    /// :- — default if unset/empty
    Default(Box<Expr>),
    /// := — assign default if unset/empty
    AssignDefault(Box<Expr>),
    /// :? — error if unset/empty
    ErrorIfUnset(Box<Expr>),
    /// :+ — alternate if set and non-empty
    Alternate(Box<Expr>),
    /// :N or :N:M — substring (char-based)
    Substring { offset: i64, length: Option<u64> },

    // Direct suffix operators (no colon)
    /// # — shortest prefix match
    ShortestPrefix(Box<Expr>),
    /// ## — longest prefix match
    LongestPrefix(Box<Expr>),
    /// % — shortest suffix match
    ShortestSuffix(Box<Expr>),
    /// %% — longest suffix match
    LongestSuffix(Box<Expr>),

    // Replace operators
    /// /pat/repl — replace first occurrence
    /// //pat/repl — replace all occurrences
    Replace {
        pattern: Box<Expr>,
        replacement: Box<Expr>,
        global: bool,
    },

    // Length operator
    /// ${#var} — string length
    StringLength,
    /// :u — uppercase transformation
    Upper,
    /// :l — lowercase transformation
    Lower,
}

impl ParamModifier {
    /// Whether the modifier exists to handle an unset name — `${x:-d}`,
    /// `${x:=d}`, `${x:?msg}`, `${x:+alt}` — so naming an undefined variable
    /// with it is not an error.
    pub fn tolerates_unset(&self) -> bool {
        matches!(
            self,
            ParamModifier::Default(_)
                | ParamModifier::AssignDefault(_)
                | ParamModifier::ErrorIfUnset(_)
                | ParamModifier::Alternate(_)
        )
    }
}

/// Direction for process substitution: <(cmd) reads from cmd, >(cmd) writes to cmd.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ProcessSubstDirection {
    Input,
    Output,
}

fn default_span() -> Span {
    Span::detached()
}

impl Expr {
    pub fn unpack(&self) -> &Self {
        let mut current = self;
        while let Expr::Spanned { expr: inner, .. } = current {
            current = inner;
        }
        current
    }

    pub fn into_unpack(self) -> Self {
        match self {
            Expr::Spanned { expr: inner, .. } => inner.into_unpack(),
            other => other,
        }
    }
}

impl Stmt {
    /// Where the statement was written, when it was parsed from source.
    pub fn span(&self) -> Option<&crate::span::Span> {
        match self {
            Stmt::Spanned { span, .. } => Some(span),
            _ => None,
        }
    }

    pub fn unpack(&self) -> &Self {
        let mut current = self;
        while let Stmt::Spanned { stmt: inner, .. } = current {
            current = inner;
        }
        current
    }

    pub fn into_unpack(self) -> Self {
        match self {
            Stmt::Spanned { stmt: inner, .. } => inner.into_unpack(),
            other => other,
        }
    }
}
