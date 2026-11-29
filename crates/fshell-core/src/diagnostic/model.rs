// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The one user-visible diagnostic model.
//!
//! Typed errors stay internal; at every crate, stage and process boundary a
//! failure becomes a [`Diagnostic`]. It is cheap to clone and carries its own
//! source windows, so it can travel without the environment that created it.

use crate::diagnostic::index::Code;
use crate::span::{SourceFile, SpanRange};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Help,
    Note,
    Warning,
    Error,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Help => "help",
            Severity::Note => "note",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }

    pub const fn is_error(self) -> bool {
        matches!(self, Severity::Error)
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A command's exit status, valid for `0..=255`.
///
/// A [`FailureClass::Command`] always carries one, so the type system rules
/// out a command failure without a status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub struct ExitStatus(u8);

impl ExitStatus {
    /// The status of a command that failed.
    ///
    /// # Panics
    ///
    /// Panics when `value` is zero: a failed command cannot have succeeded.
    pub const fn new(value: u8) -> Self {
        assert!(value != 0, "a command failure cannot have status 0");
        Self(value)
    }

    pub const fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for ExitStatus {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value == 0 {
            Err("a command failure cannot have status 0".to_string())
        } else {
            Ok(Self(value))
        }
    }
}

impl TryFrom<i32> for ExitStatus {
    type Error = String;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        u8::try_from(value)
            .map_err(|_| format!("exit status {value} is outside 0..=255"))?
            .try_into()
    }
}

impl From<ExitStatus> for u8 {
    fn from(status: ExitStatus) -> Self {
        status.0
    }
}

impl From<ExitStatus> for i64 {
    fn from(status: ExitStatus) -> Self {
        i64::from(status.0)
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// What a failure does to shell control flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "class", rename_all = "lowercase")]
pub enum FailureClass {
    /// The engine failed: unwind to the nearest `try`, or leave the script.
    Engine,
    /// The command failed: leave its status and carry on.
    Command { status: ExitStatus },
    /// A warning or note: render it and leave the status alone.
    Advisory,
}

impl FailureClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            FailureClass::Engine => "engine",
            FailureClass::Command { .. } => "command",
            FailureClass::Advisory => "advisory",
        }
    }

    pub const fn status(self) -> Option<ExitStatus> {
        match self {
            FailureClass::Command { status } => Some(status),
            FailureClass::Engine | FailureClass::Advisory => None,
        }
    }
}

impl fmt::Display for FailureClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the configuration treats an advisory code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyLevel {
    Allow,
    Warn,
    Deny,
}

impl PolicyLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            PolicyLevel::Allow => "allow",
            PolicyLevel::Warn => "warn",
            PolicyLevel::Deny => "deny",
        }
    }
}

impl fmt::Display for PolicyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for PolicyLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "allow" => Ok(PolicyLevel::Allow),
            "warn" => Ok(PolicyLevel::Warn),
            "deny" => Ok(PolicyLevel::Deny),
            other => Err(format!("'{other}' is not a level; use allow, warn or deny")),
        }
    }
}

/// The class and severity after policy is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectiveDiagnostic {
    pub severity: Severity,
    pub default_severity: Severity,
    pub class: FailureClass,
    pub default_class: FailureClass,
    /// Set when policy allowed the diagnostic: the sink writes nothing.
    pub suppressed: bool,
}

impl EffectiveDiagnostic {
    pub const fn status(self) -> Option<ExitStatus> {
        self.class.status()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelStyle {
    Primary,
    Secondary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub source: Arc<SourceFile>,
    pub range: SpanRange,
    pub style: LabelStyle,
    pub text: Option<String>,
}

impl Label {
    /// A primary label whose range is clamped to the source and snapped to
    /// character boundaries, so no renderer can see a range it cannot slice.
    pub fn new(source: Arc<SourceFile>, range: SpanRange) -> Self {
        let clamped = source.clamp_range(range);
        debug_assert_eq!(
            clamped,
            range,
            "label range {}..{} is outside `{}`",
            range.offset(),
            range.end(),
            source.name()
        );
        Self {
            source,
            range: clamped,
            style: LabelStyle::Primary,
            text: None,
        }
    }

    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Context for the primary label rather than the failure itself.
    pub fn secondary(mut self) -> Self {
        self.style = LabelStyle::Secondary;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Applicability {
    MachineApplicable,
    MaybeIncorrect,
}

impl Applicability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Applicability::MachineApplicable => "machine-applicable",
            Applicability::MaybeIncorrect => "maybe-incorrect",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub source: Arc<SourceFile>,
    pub range: SpanRange,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fix {
    pub description: String,
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
}

impl Fix {
    pub fn new(
        description: impl Into<String>,
        applicability: Applicability,
        edits: Vec<Edit>,
    ) -> Self {
        Self {
            description: description.into(),
            applicability,
            edits,
        }
    }

    /// Apply this fix to one source, when it is wholly inside it.
    ///
    /// Every edit must target `source`, its range must exist in the text, and
    /// no two edits may overlap. Edits apply back to front, so an earlier edit
    /// never shifts a later one's offsets. `None` means the fix cannot be
    /// applied without guessing, and a caller must not try.
    pub fn apply_to(&self, source: &crate::span::SourceFile) -> Option<String> {
        if self.edits.is_empty() || self.edits.iter().any(|edit| edit.source.as_ref() != source) {
            return None;
        }
        let first = source.text().first_offset();
        let mut ordered: Vec<(usize, usize, &str)> = Vec::with_capacity(self.edits.len());
        for edit in &self.edits {
            source.slice(edit.range)?;
            ordered.push((
                edit.range.offset() - first,
                edit.range.end() - first,
                edit.replacement.as_str(),
            ));
        }
        // Overlaps and two insertions at one offset have no defined order.
        ordered.sort_by_key(|(start, end, _)| (*start, *end));
        let mut previous: Option<(usize, usize)> = None;
        for (start, end, _) in &ordered {
            if let Some((previous_start, previous_end)) = previous {
                if *start < previous_end {
                    return None;
                }
                if *start == previous_start && start == end {
                    return None;
                }
            }
            previous = Some((*start, *end));
        }
        let mut text = source.source_text().to_string();
        for (start, end, replacement) in ordered.iter().rev() {
            text.replace_range(*start..*end, replacement);
        }
        Some(text)
    }
}

/// What a diagnostic says about control flow.
///
/// A condition that evaluated to false is an outcome, not a failure to report:
/// it travels on the same channel so a builtin can return it, but it renders
/// nothing, records no `$last_error`, and leaves status 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiagnosticKind {
    Failure,
    SilentFalse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosticInner {
    kind: DiagnosticKind,
    /// Whether the POSIX layer produced this failure. Its wording is that
    /// layer's own and a POSIX run writes it as POSIX text, so the mark keeps
    /// the presentation when the failure leaves the POSIX engine for a driver
    /// that writes in the shell's format. An explicit `--error-format` still
    /// wins over it.
    posix: bool,
    code: Code,
    severity: Severity,
    class: FailureClass,
    message: String,
    labels: Vec<Label>,
    notes: Vec<String>,
    help: Option<String>,
    suggestions: Vec<String>,
    fixes: Vec<Fix>,
    related: Vec<Diagnostic>,
    cause: Option<Diagnostic>,
    trailing_line: Option<String>,
}

/// The only failure type that crosses a crate, stage or process boundary.
#[derive(Debug, Clone)]
pub struct Diagnostic(Arc<DiagnosticInner>);

/// The system's description of an I/O error, without Rust's "(os error N)".
pub fn os_message(error: &std::io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(index) => text[..index].to_string(),
        None => text,
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl PartialEq for Diagnostic {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl Eq for Diagnostic {}

impl Diagnostic {
    fn from_inner(inner: DiagnosticInner) -> Self {
        Self(Arc::new(inner))
    }

    fn base(code: Code, severity: Severity, class: FailureClass, message: String) -> Self {
        Self::from_inner(DiagnosticInner {
            kind: DiagnosticKind::Failure,
            posix: false,
            code,
            severity,
            class,
            message,
            labels: Vec::new(),
            notes: Vec::new(),
            help: None,
            suggestions: Vec::new(),
            fixes: Vec::new(),
            related: Vec::new(),
            cause: None,
            trailing_line: None,
        })
    }

    /// The shell failed: this aborts the statement.
    pub fn engine(code: Code, message: impl Into<String>) -> Self {
        Self::base(
            code,
            code.info().default_severity,
            FailureClass::Engine,
            message.into(),
        )
    }

    /// A command failed: this leaves its status and the statement carries on.
    pub fn command(code: Code, message: impl Into<String>) -> CommandBuilder {
        CommandBuilder {
            code,
            severity: code.info().default_severity,
            message: message.into(),
        }
    }

    pub fn warning(code: Code, message: impl Into<String>) -> Self {
        Self::base(
            code,
            Severity::Warning,
            FailureClass::Advisory,
            message.into(),
        )
    }

    /// Construct with the code's own default severity and class.
    pub fn for_code(code: Code, message: impl Into<String>) -> Self {
        Self::base(
            code,
            code.info().default_severity,
            code.info().default_class,
            message.into(),
        )
    }

    pub fn code(&self) -> Code {
        self.0.code
    }

    pub fn severity(&self) -> Severity {
        self.0.severity
    }

    pub fn class(&self) -> FailureClass {
        self.0.class
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn labels(&self) -> &[Label] {
        &self.0.labels
    }

    pub fn notes(&self) -> &[String] {
        &self.0.notes
    }

    pub fn help(&self) -> Option<&str> {
        self.0.help.as_deref()
    }

    pub fn suggestions(&self) -> &[String] {
        &self.0.suggestions
    }

    pub fn fixes(&self) -> &[Fix] {
        &self.0.fixes
    }

    pub fn related(&self) -> &[Diagnostic] {
        &self.0.related
    }

    pub fn cause(&self) -> Option<&Diagnostic> {
        self.0.cause.as_ref()
    }

    /// The shell's own line after the report: not part of the diagnosis, but
    /// part of what the report says (the edit a correction offers).
    pub fn trailing_line(&self) -> Option<&str> {
        self.0.trailing_line.as_deref()
    }

    /// The human-readable action: the first machine-applicable fix, else the
    /// first fix, else nothing.
    pub fn fix(&self) -> Option<&str> {
        self.0
            .fixes
            .iter()
            .find(|fix| fix.applicability == Applicability::MachineApplicable)
            .or_else(|| self.0.fixes.first())
            .map(|fix| fix.description.as_str())
    }

    pub fn is_error(&self) -> bool {
        self.0.severity.is_error()
    }

    pub fn with_severity(mut self, severity: Severity) -> Self {
        Arc::make_mut(&mut self.0).severity = severity;
        self
    }

    /// Name the context a lower-level failure happened in, keeping its code,
    /// class, labels and help.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.0).message = message.into();
        self
    }

    pub fn with_label(mut self, label: Label) -> Self {
        Arc::make_mut(&mut self.0).labels.push(label);
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.0).notes.push(note.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.0).help = Some(help.into());
        self
    }

    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.0)
            .suggestions
            .push(suggestion.into());
        self
    }

    pub fn with_fix(mut self, fix: Fix) -> Self {
        Arc::make_mut(&mut self.0).fixes.push(fix);
        self
    }

    /// A textual action with no concrete edit: shown as `fix: ...`, never
    /// applied automatically.
    pub fn with_fix_text(self, description: impl Into<String>) -> Self {
        self.with_fix(Fix::new(
            description,
            Applicability::MaybeIncorrect,
            Vec::new(),
        ))
    }

    pub fn with_suggestions(mut self, suggestions: Vec<String>) -> Self {
        Arc::make_mut(&mut self.0).suggestions = suggestions;
        self
    }

    /// Say what the shell offers after the report, on its own line beneath it.
    pub fn with_trailing_line(mut self, line: impl Into<String>) -> Self {
        Arc::make_mut(&mut self.0).trailing_line = Some(line.into());
        self
    }

    /// Label a sourced span; a detached span locates nothing and adds no label.
    pub fn maybe_with_span(self, span: Option<crate::span::Span>) -> Self {
        let Some(span) = span else {
            return self;
        };
        let Some(source) = span.source() else {
            return self;
        };
        self.with_label(Label::new(
            Arc::clone(source),
            SpanRange::new(span.offset(), span.len()),
        ))
    }

    /// A logical `false`: silent, status 1, never rendered.
    pub fn condition_false() -> Self {
        let mut diagnostic = Self::base(
            Code::General,
            Severity::Error,
            FailureClass::Command {
                status: ExitStatus::new(1),
            },
            "false".to_string(),
        );
        Arc::make_mut(&mut diagnostic.0).kind = DiagnosticKind::SilentFalse;
        diagnostic
    }

    /// Whether this is the silent `false` outcome rather than a failure.
    pub fn is_condition_false(&self) -> bool {
        self.0.kind == DiagnosticKind::SilentFalse
    }

    /// Write this failure the way the POSIX layer writes its own: a driver
    /// that would write it in the shell's format writes POSIX text instead,
    /// unless the user chose a format explicitly.
    pub fn posix(mut self) -> Self {
        Arc::make_mut(&mut self.0).posix = true;
        self
    }

    /// Whether this failure is written as the POSIX layer writes it.
    pub fn is_posix(&self) -> bool {
        self.0.posix
    }

    pub fn function_not_found(name: &str, span: Option<crate::span::Span>) -> Self {
        Self::for_code(
            Code::FunctionNotFound,
            format!("Function '{name}' is not defined."),
        )
        .with_help(format!(
            "Define with `fn {name}(...) {{ ... }}` or check the spelling."
        ))
        .maybe_with_span(span)
    }

    pub fn io_error(message: impl Into<String>, span: Option<crate::span::Span>) -> Self {
        Self::for_code(Code::IoError, message)
            .with_help("Check that the file path exists and is accessible.")
            .maybe_with_span(span)
    }

    /// A failed operation on `subject`, coded by what the OS reported:
    /// `subject: error`, e.g. `notes.txt: No such file or directory`.
    pub fn from_io(subject: impl fmt::Display, error: &std::io::Error) -> Self {
        let code = match error.kind() {
            std::io::ErrorKind::NotFound => Code::FileNotFound,
            std::io::ErrorKind::PermissionDenied => Code::PermissionDenied,
            std::io::ErrorKind::AlreadyExists => Code::AlreadyExists,
            std::io::ErrorKind::IsADirectory => Code::IsDirectory,
            std::io::ErrorKind::NotADirectory => Code::NotDirectory,
            _ => Code::IoError,
        };
        Self::for_code(code, format!("{subject}: {}", os_message(error)))
    }

    /// A command that names nothing runnable, worded as a POSIX shell words
    /// it: a name that is not on `PATH`, or a path that does not exist.
    pub fn command_not_found(cmd: &str, span: Option<crate::span::Span>) -> Self {
        let message = if cmd.contains('/') {
            format!("{cmd}: No such file or directory")
        } else {
            format!("{cmd}: command not found")
        };
        Self::for_code(Code::CommandNotFound, message).maybe_with_span(span)
    }

    pub fn invalid_argument(cmd: &str, arg: &str, span: Option<crate::span::Span>) -> Self {
        Self::for_code(
            Code::InvalidArgument,
            format!("{cmd}: invalid argument '{arg}'"),
        )
        .with_help(format!("Use `help {cmd}` for syntax and allowed options."))
        .maybe_with_span(span)
    }

    pub fn missing_argument(cmd: &str, description: &str, span: Option<crate::span::Span>) -> Self {
        Self::for_code(
            Code::MissingArgument,
            format!("{cmd}: missing argument: {description}"),
        )
        .with_help(format!("Provide the required argument. See `help {cmd}`."))
        .maybe_with_span(span)
    }

    pub fn with_related(mut self, related: Diagnostic) -> Self {
        Arc::make_mut(&mut self.0).related.push(related);
        self
    }

    pub fn with_cause(mut self, cause: Diagnostic) -> Self {
        Arc::make_mut(&mut self.0).cause = Some(cause);
        self
    }

    /// Apply a configuration level to this diagnostic.
    ///
    /// Only advisory codes are configurable; a validated configuration never
    /// passes a level for another class.
    pub fn classify(&self, policy: &dyn super::policy::PolicyLookup) -> EffectiveDiagnostic {
        let level = policy.level(self.0.code);
        let info = self.0.code.info();
        let default_severity = info.default_severity;
        let default_class = info.default_class;
        let mut severity = self.0.severity;
        let mut class = self.0.class;
        let mut suppressed = false;
        if matches!(default_class, FailureClass::Advisory) {
            match level {
                Some(PolicyLevel::Allow) => {
                    suppressed = true;
                    severity = default_severity;
                    class = default_class;
                }
                Some(PolicyLevel::Warn) => {
                    severity = Severity::Warning;
                    class = default_class;
                }
                Some(PolicyLevel::Deny) => {
                    severity = Severity::Error;
                    class = FailureClass::Command {
                        status: ExitStatus::new(1),
                    };
                }
                None => {}
            }
        }
        EffectiveDiagnostic {
            severity,
            default_severity,
            class,
            default_class,
            suppressed,
        }
    }

    /// The record shape shared by `$last_error`, `catch` and the JSON stream.
    ///
    /// Every key is present; absent values are null or empty. Positions are
    /// 1-based, byte offsets are the source of truth, and `column_utf16` is
    /// there for language servers that count UTF-16 units.
    pub fn record_json(&self, policy: &dyn super::policy::PolicyLookup) -> serde_json::Value {
        let effective = self.classify(policy);
        let labels: Vec<serde_json::Value> = self
            .0
            .labels
            .iter()
            .map(|label| {
                let position = label.source.position(label.range.offset());
                serde_json::json!({
                    "source": label.source.name(),
                    "line": position.line,
                    "column": position.column,
                    "column_utf16": position.column_utf16,
                    "offset": label.range.offset(),
                    "length": label.range.len(),
                    "style": match label.style {
                        LabelStyle::Primary => "primary",
                        LabelStyle::Secondary => "secondary",
                    },
                    "text": label.text,
                })
            })
            .collect();
        let fixes: Vec<serde_json::Value> = self
            .0
            .fixes
            .iter()
            .map(|fix| {
                let edits: Vec<serde_json::Value> = fix
                    .edits
                    .iter()
                    .map(|edit| {
                        serde_json::json!({
                            "source": edit.source.name(),
                            "offset": edit.range.offset(),
                            "length": edit.range.len(),
                            "replacement": edit.replacement,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "description": fix.description,
                    "applicability": fix.applicability.as_str(),
                    "edits": edits,
                })
            })
            .collect();
        serde_json::json!({
            "schema_version": 1,
            "code": self.0.code.code_str(),
            "name": self.0.code.name(),
            "category": self.0.code.category(),
            "severity": effective.severity.as_str(),
            "default_severity": effective.default_severity.as_str(),
            "class": effective.class.as_str(),
            "default_class": effective.default_class.as_str(),
            "status": effective.status().map(|status| status.get()),
            "message": self.0.message,
            "labels": labels,
            "notes": self.0.notes,
            "help": self.0.help,
            "suggestions": self.0.suggestions,
            "fixes": fixes,
            "fix": self.fix(),
            "related": self
                .0
                .related
                .iter()
                .map(|related| related.record_json(policy))
                .collect::<Vec<_>>(),
            "cause": self
                .0
                .cause
                .as_ref()
                .map(|cause| cause.record_json(policy)),
            "docs_url": self.0.code.docs_url(),
        })
    }

    /// Convert to the transport form: labels and edits carry snippet windows
    /// instead of whole files.
    pub fn serialized(&self) -> SerializedDiagnostic {
        SerializedDiagnostic {
            code: self.0.code,
            severity: self.0.severity,
            class: self.0.class,
            message: self.0.message.clone(),
            labels: self.0.labels.iter().map(serialize_label).collect(),
            notes: self.0.notes.clone(),
            help: self.0.help.clone(),
            suggestions: self.0.suggestions.clone(),
            fixes: self
                .0
                .fixes
                .iter()
                .map(|fix| Fix {
                    description: fix.description.clone(),
                    applicability: fix.applicability,
                    edits: fix
                        .edits
                        .iter()
                        .map(|edit| Edit {
                            source: Arc::new(edit.source.snippet(edit.range)),
                            range: edit.range,
                            replacement: edit.replacement.clone(),
                        })
                        .collect(),
                })
                .collect(),
            related: self.0.related.iter().map(Diagnostic::serialized).collect(),
            cause: self
                .0
                .cause
                .as_ref()
                .map(|cause| Box::new(cause.serialized())),
            trailing_line: self.0.trailing_line.clone(),
        }
    }
}

fn serialize_label(label: &Label) -> Label {
    Label {
        source: Arc::new(label.source.snippet(label.range)),
        range: label.range,
        style: label.style,
        text: label.text.clone(),
    }
}

/// A diagnostic with every source reduced to the text needed to render it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SerializedDiagnostic {
    pub code: Code,
    pub severity: Severity,
    pub class: FailureClass,
    pub message: String,
    pub labels: Vec<Label>,
    pub notes: Vec<String>,
    pub help: Option<String>,
    pub suggestions: Vec<String>,
    pub fixes: Vec<Fix>,
    pub related: Vec<SerializedDiagnostic>,
    pub cause: Option<Box<SerializedDiagnostic>>,
    #[serde(default)]
    pub trailing_line: Option<String>,
}

impl From<SerializedDiagnostic> for Diagnostic {
    fn from(serialized: SerializedDiagnostic) -> Self {
        Diagnostic::from_inner(DiagnosticInner {
            kind: DiagnosticKind::Failure,
            posix: false,
            code: serialized.code,
            severity: serialized.severity,
            class: serialized.class,
            message: serialized.message,
            labels: serialized.labels,
            notes: serialized.notes,
            help: serialized.help,
            suggestions: serialized.suggestions,
            fixes: serialized.fixes,
            related: serialized
                .related
                .into_iter()
                .map(Diagnostic::from)
                .collect(),
            cause: serialized.cause.map(|cause| Diagnostic::from(*cause)),
            trailing_line: serialized.trailing_line,
        })
    }
}

impl From<String> for Diagnostic {
    fn from(message: String) -> Self {
        Diagnostic::for_code(Code::General, message)
    }
}

impl From<&str> for Diagnostic {
    fn from(message: &str) -> Self {
        Diagnostic::for_code(Code::General, message.to_string())
    }
}

impl From<&Diagnostic> for SerializedDiagnostic {
    fn from(diagnostic: &Diagnostic) -> Self {
        diagnostic.serialized()
    }
}

/// Finishes a command diagnostic: the status is the one thing a command
/// failure cannot do without, so only this builder can supply it.
pub struct CommandBuilder {
    code: Code,
    severity: Severity,
    message: String,
}

impl CommandBuilder {
    pub fn with_status(self, status: ExitStatus) -> Diagnostic {
        Diagnostic::base(
            self.code,
            self.severity,
            FailureClass::Command { status },
            self.message,
        )
    }

    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::index::Code;
    use crate::span::{SourceFile, SpanRange};
    use std::sync::Arc;

    #[test]
    fn an_io_failure_is_coded_by_its_kind_without_the_os_number() {
        let missing = Diagnostic::from_io("notes.txt", &std::io::Error::from_raw_os_error(2));
        assert_eq!(missing.code(), Code::FileNotFound);
        assert_eq!(missing.message(), "notes.txt: No such file or directory");
        for (kind, code) in [
            (std::io::ErrorKind::PermissionDenied, Code::PermissionDenied),
            (std::io::ErrorKind::IsADirectory, Code::IsDirectory),
            (std::io::ErrorKind::Other, Code::IoError),
        ] {
            assert_eq!(Diagnostic::from_io("x", &kind.into()).code(), code);
        }
    }

    fn source() -> Arc<SourceFile> {
        Arc::new(SourceFile::new("build.fsh", "let x = 1\nprint x\n"))
    }

    #[test]
    fn a_command_failure_cannot_exist_without_a_status() {
        let diagnostic =
            Diagnostic::command(Code::CommandNotFound, "nope").with_status(ExitStatus::new(127));
        assert_eq!(
            diagnostic.class(),
            FailureClass::Command {
                status: ExitStatus::new(127)
            }
        );
        assert!(ExitStatus::try_from(0).is_err());
        assert!(ExitStatus::try_from(256).is_err());
    }

    struct Level(Option<PolicyLevel>);

    impl super::super::policy::PolicyLookup for Level {
        fn level(&self, _code: Code) -> Option<PolicyLevel> {
            self.0
        }
    }

    #[test]
    fn a_denied_advisory_becomes_a_command_failure() {
        let warning = Diagnostic::warning(Code::LintEmptyStage, "trailing pipe");
        let denied = warning.classify(&Level(Some(PolicyLevel::Deny)));
        assert_eq!(denied.severity, Severity::Error);
        assert_eq!(
            denied.class,
            FailureClass::Command {
                status: ExitStatus::new(1)
            }
        );
        assert_eq!(denied.default_class, FailureClass::Advisory);
        assert!(!denied.suppressed);
    }

    #[test]
    fn an_allowed_advisory_is_suppressed_without_changing_class() {
        let warning = Diagnostic::warning(Code::LintEmptyStage, "trailing pipe");
        let allowed = warning.classify(&Level(Some(PolicyLevel::Allow)));
        assert!(allowed.suppressed);
        assert_eq!(allowed.class, FailureClass::Advisory);
        assert_eq!(allowed.severity, Severity::Warning);
    }

    #[test]
    fn labels_compare_their_sources_not_only_their_ranges() {
        let first = Label::new(
            Arc::new(SourceFile::new("first.fsh", "echo hi")),
            SpanRange::new(0, 4),
        );
        let second = Label::new(
            Arc::new(SourceFile::new("second.fsh", "echo hi")),
            SpanRange::new(0, 4),
        );
        assert_ne!(first, second);
        assert_eq!(first.range, second.range);
        assert_eq!(
            first,
            Label::new(
                Arc::new(SourceFile::new("first.fsh", "echo hi")),
                SpanRange::new(0, 4)
            )
        );
    }

    #[test]
    fn a_label_keeps_a_valid_range() {
        let source = Arc::new(SourceFile::new("utf8", "aé b"));
        let label = Label::new(source, SpanRange::new(1, 2));
        assert_eq!(label.range, SpanRange::new(1, 2));
    }

    #[test]
    fn the_record_has_every_key_and_a_byte_position() {
        let diagnostic = Diagnostic::for_code(Code::TypeConstraintError, "wrong type")
            .with_label(Label::new(source(), SpanRange::new(8, 1)).with_text("this value"));
        let record = diagnostic.record_json(&());
        for key in [
            "code",
            "name",
            "category",
            "severity",
            "default_severity",
            "class",
            "default_class",
            "status",
            "message",
            "labels",
            "notes",
            "help",
            "suggestions",
            "fixes",
            "fix",
            "related",
            "cause",
            "docs_url",
        ] {
            assert!(record.get(key).is_some(), "missing key {key}");
        }
        assert_eq!(record["labels"][0]["line"], 1);
        assert_eq!(record["labels"][0]["column"], 9);
        assert_eq!(record["labels"][0]["offset"], 8);
        assert_eq!(record["labels"][0]["length"], 1);
    }

    #[test]
    fn serialization_keeps_only_the_label_window() {
        let diagnostic = Diagnostic::engine(Code::TypeError, "mismatch").with_label(Label::new(
            Arc::new(SourceFile::new("long.fsh", "one\ntwo\nthree\nfour\nfive\n")),
            SpanRange::new(9, 3),
        ));
        let serialized = diagnostic.serialized();
        let restored = Diagnostic::from(serialized.clone());
        assert_eq!(restored.record_json(&()), diagnostic.record_json(&()));
        assert_eq!(
            restored.labels()[0].source.source_text(),
            "two\nthree\nfour\n"
        );
        assert_eq!(restored.labels()[0].range, SpanRange::new(9, 3));
        assert_eq!(restored.serialized(), serialized);
    }

    #[test]
    fn a_trailing_line_survives_the_transport_form() {
        let diagnostic = Diagnostic::engine(Code::General, "missing")
            .with_trailing_line("press `e` to edit `ll one`");
        let restored = Diagnostic::from(diagnostic.serialized());
        assert_eq!(restored.trailing_line(), Some("press `e` to edit `ll one`"));
    }

    /// A payload written before the field existed still restores: an absent
    /// trailing line is no line, not a failure.
    #[test]
    fn a_payload_without_the_trailing_line_restores_without_one() {
        let diagnostic = Diagnostic::engine(Code::General, "missing")
            .with_trailing_line("press `e` to edit `ll one`");
        let mut payload =
            serde_json::to_value(diagnostic.serialized()).expect("the transport form serializes");
        let object = payload
            .as_object_mut()
            .expect("a transport payload is an object");
        assert!(object.remove("trailing_line").is_some(), "{object:?}");
        let restored = Diagnostic::from(
            serde_json::from_value::<SerializedDiagnostic>(payload)
                .expect("a payload without the line deserializes"),
        );
        assert!(restored.trailing_line().is_none());
        assert_eq!(
            restored.record_json(&()),
            Diagnostic::engine(Code::General, "missing").record_json(&())
        );
    }

    #[test]
    fn the_fix_record_prefers_a_machine_applicable_edit() {
        let source = source();
        let fix = Fix::new(
            "replace the name",
            Applicability::MachineApplicable,
            vec![Edit {
                source,
                range: SpanRange::new(4, 1),
                replacement: "y".to_string(),
            }],
        );
        let diagnostic = Diagnostic::engine(Code::VariableNotFound, "missing").with_fix(fix);
        assert_eq!(diagnostic.fix(), Some("replace the name"));
        assert_eq!(diagnostic.record_json(&())["fix"], "replace the name");
    }

    #[test]
    fn a_fix_applies_back_to_front_to_one_source() {
        let source = Arc::new(SourceFile::new("line", "sort sise"));
        let fix = Fix::new(
            "two edits",
            Applicability::MachineApplicable,
            vec![
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(5, 4),
                    replacement: "size".to_string(),
                },
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(0, 4),
                    replacement: "order".to_string(),
                },
            ],
        );
        assert_eq!(fix.apply_to(&source).as_deref(), Some("order size"));
    }

    #[test]
    fn a_fix_that_is_not_wholly_inside_its_source_is_not_applied() {
        let source = Arc::new(SourceFile::new("line", "sort sise"));
        let overlapping = Fix::new(
            "overlap",
            Applicability::MachineApplicable,
            vec![
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(0, 6),
                    replacement: "a".to_string(),
                },
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(5, 4),
                    replacement: "b".to_string(),
                },
            ],
        );
        assert_eq!(overlapping.apply_to(&source), None);
        let elsewhere = Fix::new(
            "another file",
            Applicability::MachineApplicable,
            vec![Edit {
                source: Arc::new(SourceFile::new("other", "sort sise")),
                range: SpanRange::new(0, 4),
                replacement: "x".to_string(),
            }],
        );
        assert_eq!(elsewhere.apply_to(&source), None);
        let out_of_range = Fix::new(
            "past the end",
            Applicability::MachineApplicable,
            vec![Edit {
                source: Arc::clone(&source),
                range: SpanRange::new(8, 20),
                replacement: "x".to_string(),
            }],
        );
        assert_eq!(out_of_range.apply_to(&source), None);
    }

    #[test]
    fn two_insertions_at_one_offset_have_no_order() {
        let source = Arc::new(SourceFile::new("line", "echo"));
        let fix = Fix::new(
            "insert twice",
            Applicability::MachineApplicable,
            vec![
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(4, 0),
                    replacement: " a".to_string(),
                },
                Edit {
                    source: Arc::clone(&source),
                    range: SpanRange::new(4, 0),
                    replacement: " b".to_string(),
                },
            ],
        );
        assert_eq!(fix.apply_to(&source), None);
    }

    #[test]
    fn record_related_and_cause_nest() {
        let cause = Diagnostic::engine(Code::DivisionByZero, "division by zero");
        let related = Diagnostic::engine(Code::TypeError, "related");
        let diagnostic = Diagnostic::engine(Code::InternalError, "outer")
            .with_cause(cause)
            .with_related(related);
        let record = diagnostic.record_json(&());
        assert_eq!(record["cause"]["code"], "FSH-MATH-001");
        assert_eq!(record["related"][0]["code"], "FSH-TYPE-001");
    }
}
