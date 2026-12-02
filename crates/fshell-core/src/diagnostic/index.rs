// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The live error code table.
//!
//! Every code, its name, category, default severity and class, aliases and
//! related codes come from one declaration. `explain`, the generated error
//! index and the JSON record all read this table, so they cannot drift.

use crate::diagnostic::{ExitStatus, FailureClass, Severity};
use std::fmt;
use std::str::FromStr;

macro_rules! code_class {
    ((engine)) => {
        FailureClass::Engine
    };
    ((advisory)) => {
        FailureClass::Advisory
    };
    ((command($status:literal))) => {
        FailureClass::Command {
            status: ExitStatus::new($status),
        }
    };
}

macro_rules! define_codes {
    ($(
        $variant:ident, $id:literal, $name:literal, $category:literal,
        $severity:ident, $class:tt, $description:literal,
        aliases: [$($alias:literal),*], related: [$($related:ident),*];
    )*) => {
        /// A live error code.
        ///
        /// The discriminant indexes [`INFO`]; retired codes are not variants
        /// here, they live in [`RETIRED`].
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
            serde::Serialize, serde::Deserialize,
        )]
        #[repr(u8)]
        pub enum Code {
            $($variant),*
        }

        /// Every live code, in table order.
        pub const ALL: &[Code] = &[$(Code::$variant),*];

        /// Metadata for every live code, indexed by its discriminant.
        pub const INFO: &[CodeInfo] = &[
            $(CodeInfo {
                code: Code::$variant,
                id: $id,
                name: $name,
                category: $category,
                default_severity: Severity::$severity,
                default_class: code_class!($class),
                description: $description,
                aliases: &[$($alias),*],
                related: &[$(Code::$related),*],
            }),*
        ];
    };
}

define_codes! {
    General, "FSH-GEN-001", "GeneralError", "general",
    Error, (command(1)), "A general or uncategorized failure occurred.",
    aliases: [], related: [];

    ParseError, "FSH-PARSE-001", "DataParseError", "syntax",
    Error, (command(1)), "Input data could not be parsed in the format it claims.",
    aliases: [], related: [SyntaxError];

    SyntaxError, "FSH-PARSE-002", "SyntaxError", "syntax",
    Error, (engine), "The input could not be parsed according to fsh grammar rules.",
    aliases: [], related: [ParseError];

    UnexpectedEof, "FSH-PARSE-003", "UnexpectedEof", "syntax",
    Error, (engine), "The command ended prematurely while parsing.",
    aliases: [], related: [];

    ExpectedChar, "FSH-PARSE-004", "ExpectedChar", "syntax",
    Error, (engine), "A required character was missing at this location.",
    aliases: [], related: [];

    ExpectedToken, "FSH-PARSE-005", "ExpectedToken", "syntax",
    Error, (engine), "A required keyword, identifier, or token was missing.",
    aliases: [], related: [];

    PosixSyntaxError, "FSH-PARSE-007", "PosixSyntaxError", "syntax",
    Error, (engine), "The POSIX input could not be parsed.",
    aliases: [], related: [SyntaxError];

    VariableNotFound, "FSH-SCOPE-001", "VariableNotFound", "scope",
    Error, (engine), "An identifier was referenced that has not been defined in the current scope.",
    aliases: [], related: [];

    FunctionNotFound, "FSH-SCOPE-002", "FunctionNotFound", "scope",
    Error, (engine), "A function was called that does not exist.",
    aliases: [], related: [];

    ImmutableVariable, "FSH-SCOPE-003", "ImmutableVariable", "scope",
    Error, (engine), "Attempted to mutate an immutable or reactive cell value.",
    aliases: [], related: [];

    ParameterExpansion, "FSH-SHELL-001", "ParameterExpansion", "shell",
    Error, (engine), "A required shell parameter was unset or empty during expansion.",
    aliases: [], related: [];

    TypeError, "FSH-TYPE-001", "TypeError", "types",
    Error, (engine), "Operands or arguments have incompatible data types.",
    aliases: [], related: [TypeConstraintError];

    TypeErrorArgCount, "FSH-TYPE-002", "ArgCountMismatch", "types",
    Error, (command(2)), "A command or function received an incorrect number of arguments.",
    aliases: [], related: [];

    TypeConstraintError, "FSH-TYPE-003", "TypeConstraintError", "types",
    Error, (engine), "A value did not satisfy the declared type constraint.",
    aliases: [], related: [TypeError];

    DivisionByZero, "FSH-MATH-001", "DivisionByZero", "arithmetic",
    Error, (engine), "Attempted to divide or modulo by zero.",
    aliases: [], related: [];

    NumericOverflow, "FSH-MATH-002", "NumericOverflow", "arithmetic",
    Error, (engine), "An arithmetic operation resulted in an integer or float overflow.",
    aliases: [], related: [DivisionByZero];

    CommandNotFound, "FSH-EXEC-001", "CommandNotFound", "execution",
    Error, (command(127)), "The specified command, builtin, or alias could not be found. The report names the nearest name in the shell when one is close enough; `--no-dym` or `unsetopt did_you_mean` turns the correction off.",
    aliases: [], related: [CommandNotExecutable];

    RuntimeError, "FSH-EXEC-002", "RuntimeError", "execution",
    Error, (command(1)), "An error occurred during evaluation or script execution.",
    aliases: [], related: [];

    CapabilityDenied, "FSH-EXEC-003", "CapabilityDenied", "security",
    Error, (engine), "An operation was denied because the required capability was not granted.",
    aliases: [], related: [SandboxError];

    CommandFailed, "FSH-EXEC-005", "CommandFailed", "execution",
    Error, (command(1)), "An external process or builtin command exited with a non-zero status.",
    aliases: ["FSH-BLT-004"], related: [];

    CommandNotExecutable, "FSH-EXEC-006", "CommandNotExecutable", "execution",
    Error, (command(126)), "The command exists but could not be started: it is not executable, or the interpreter it names is missing.",
    aliases: [], related: [CommandNotFound];

    FileNotFound, "FSH-IO-001", "FileNotFound", "io",
    Error, (command(1)), "The specified file or directory path does not exist.",
    aliases: [], related: [NotFound];

    PermissionDenied, "FSH-IO-002", "PermissionDenied", "io",
    Error, (command(1)), "Access to the requested file or system resource was denied by the OS.",
    aliases: [], related: [];

    IoError, "FSH-IO-003", "IoError", "io",
    Error, (command(1)), "An underlying I/O system call returned an error.",
    aliases: [], related: [ShellIoError];

    AlreadyExists, "FSH-IO-004", "AlreadyExists", "io",
    Error, (command(1)), "Cannot create a file or directory because it already exists.",
    aliases: ["FSH-BLT-006"], related: [];

    IsDirectory, "FSH-IO-005", "IsDirectory", "io",
    Error, (command(1)), "Expected a file, but the target is a directory.",
    aliases: [], related: [NotDirectory];

    NotDirectory, "FSH-IO-006", "NotDirectory", "io",
    Error, (command(1)), "Expected a directory, but the target is a file.",
    aliases: [], related: [IsDirectory];

    RedirectionFailed, "FSH-IO-007", "RedirectionFailed", "io",
    Error, (command(1)), "A redirection could not be performed: the input file is missing, or the destination could not be written.",
    aliases: [], related: [IoError];

    ShellIoError, "FSH-IO-008", "ShellIoError", "io",
    Error, (engine), "The shell failed to read or write its own data.",
    aliases: [], related: [IoError];

    PipelineError, "FSH-PIPE-001", "PipelineError", "pipeline",
    Error, (command(1)), "A failure occurred within an active pipeline processing stage.",
    aliases: [], related: [PipelinePlan];

    SortTooManyItems, "FSH-PIPE-002", "SortTooManyItems", "pipeline",
    Error, (command(1)), "The sort stage exceeded maximum in-memory buffering capacity.",
    aliases: [], related: [];

    UnknownField, "FSH-PIPE-004", "UnknownField", "pipeline",
    Error, (engine), "A pipeline stage names a field that the records reaching it never carry, so the pipeline is not run.",
    aliases: [], related: [];

    PipelinePlan, "FSH-PIPE-005", "PipelinePlan", "pipeline",
    Error, (engine), "The pipeline could not be planned: its structure is not executable.",
    aliases: [], related: [PipelineError];

    NotARecord, "FSH-PIPE-006", "NotARecord", "pipeline",
    Error, (command(1)), "A stage that names fields was given a value that is not a record, such as a line of text.",
    aliases: [], related: [UnknownField];

    RecordLacksField, "FSH-PIPE-007", "RecordLacksField", "pipeline",
    Error, (command(1)), "A record reaching a stage that orders records by a field does not carry that field.",
    aliases: [], related: [NotARecord, UnknownField];

    SandboxError, "FSH-SBX-002", "SandboxError", "security",
    Error, (command(1)), "The sandbox subsystem encountered an error.",
    aliases: [], related: [];

    BuiltinError, "FSH-BLT-001", "BuiltinError", "builtin",
    Error, (command(1)), "A builtin shell command failed.",
    aliases: [], related: [];

    InvalidArgument, "FSH-BLT-002", "InvalidArgument", "builtin",
    Error, (command(2)), "An argument provided to a builtin was invalid.",
    aliases: [], related: [MissingArgument];

    MissingArgument, "FSH-BLT-003", "MissingArgument", "builtin",
    Error, (command(2)), "A mandatory argument was omitted from the command.",
    aliases: [], related: [InvalidArgument];

    NotFound, "FSH-BLT-005", "NotFound", "builtin",
    Error, (command(1)), "The requested item or key could not be located.",
    aliases: [], related: [FileNotFound];

    AliasShadowed, "FSH-BLT-009", "AliasShadowed", "builtin",
    Warning, (advisory), "An alias has the name of a builtin, which takes precedence, so the alias never runs.",
    aliases: [], related: [AliasRedefined];

    AliasRedefined, "FSH-BLT-010", "AliasRedefined", "builtin",
    Note, (advisory), "An alias replaced one the same shell had already defined.",
    aliases: [], related: [];

    EngineFailure, "FSH-RT-004", "EngineFailure", "runtime",
    Error, (engine), "The engine failed while evaluating a statement.",
    aliases: [], related: [];

    Cancelled, "FSH-RT-002", "Cancelled", "runtime",
    Error, (engine), "The active operation or job was cancelled.",
    aliases: [], related: [];

    CycleDetected, "FSH-RT-003", "CycleDetected", "runtime",
    Error, (engine), "A circular dependency cycle was detected in reactive cells.",
    aliases: [], related: [];

    StrayControlFlow, "FSH-RT-005", "StrayControlFlow", "runtime",
    Error, (engine), "A `break`, `continue` or `return` reached a context with no loop or function to end.",
    aliases: [], related: [];

    NoSuchField, "FSH-RT-006", "NoSuchField", "runtime",
    Error, (engine), "A value was asked for a field or property it does not have.",
    aliases: [], related: [UnknownField];

    ConfigurationError, "FSH-CFG-001", "ConfigurationError", "configuration",
    Error, (command(2)), "A configuration value or policy is not valid.",
    aliases: [], related: [];

    LintParseError, "FSH-LNT-001", "LintParseError", "lint",
    Warning, (advisory), "Lint: the source contains a parse error.",
    aliases: [], related: [ParseError];

    LintEmptyStage, "FSH-LNT-002", "LintEmptyStage", "lint",
    Warning, (advisory), "Lint: a trailing `|` has no following command.",
    aliases: [], related: [];

    LintDuplicateKey, "FSH-LNT-004", "LintDuplicateKey", "lint",
    Warning, (advisory), "Lint: a record literal repeats a key, so the last value wins.",
    aliases: [], related: [];

    LintImplicitDeclaration, "FSH-LNT-005", "LintImplicitDeclaration", "lint",
    Note, (advisory), "Lint: a bare `name=value` assignment declared a new variable; `let` declares one explicitly.",
    aliases: [], related: [];

    InternalError, "FSH-INT-001", "InternalError", "internal",
    Error, (engine), "An internal engine invariant or assertion was violated.",
    aliases: [], related: [];
}

/// Metadata for one live code.
#[derive(Debug)]
pub struct CodeInfo {
    pub code: Code,
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub default_severity: Severity,
    pub default_class: FailureClass,
    pub description: &'static str,
    pub aliases: &'static [&'static str],
    pub related: &'static [Code],
}

/// A code that is no longer live but remains explainable.
#[derive(Debug)]
pub struct RetiredCode {
    pub id: &'static str,
    pub name: &'static str,
    pub reason: &'static str,
    pub replacement: Option<Code>,
}

/// Codes removed from the live table. They keep their identity so an old
/// script or note can still be explained, and so no id is ever reused.
pub const RETIRED: &[RetiredCode] = &[
    RetiredCode {
        id: "FSH-NET-001",
        name: "NetworkError",
        reason: "the shell no longer performs network operations",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-NET-002",
        name: "Timeout",
        reason: "the shell no longer performs network operations",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-NET-003",
        name: "ConnectionRefused",
        reason: "the shell no longer performs network operations",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-PARSE-006",
        name: "UnclosedQuote",
        reason: "an unterminated quote is an incomplete input the editor continues, and is reported as FSH-PARSE-003",
        replacement: Some(Code::UnexpectedEof),
    },
    RetiredCode {
        id: "FSH-MATH-003",
        name: "InvalidNumber",
        reason: "a value that is not a number is a type error at the operation that needs one",
        replacement: Some(Code::TypeError),
    },
    RetiredCode {
        id: "FSH-EXEC-004",
        name: "ConditionFalse",
        reason: "a false condition is flow, not a diagnostic: it leaves status 1 with no report",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-SBX-001",
        name: "SandboxDenied",
        reason: "a kernel sandbox denies an operation inside the child process, where the shell cannot report it",
        replacement: Some(Code::SandboxError),
    },
    RetiredCode {
        id: "FSH-PIPE-003",
        name: "BrokenPipe",
        reason: "a closed downstream stage ends the pipeline instead of failing it",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-RT-001",
        name: "LockPoisoned",
        reason: "the shell uses locks that cannot be poisoned",
        replacement: Some(Code::InternalError),
    },
    RetiredCode {
        id: "FSH-INT-002",
        name: "Unimplemented",
        reason: "an unimplemented path is an internal error, not a user-facing one",
        replacement: Some(Code::InternalError),
    },
    RetiredCode {
        id: "FSH-LNT-003",
        name: "LintEmptyPipeline",
        reason: "the parser never produces a pipeline with no stages",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-BLT-007",
        name: "Timeout",
        reason: "the shell no longer performs network operations",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-BLT-008",
        name: "Unsupported",
        reason: "an operation the shell does not support is an invalid argument",
        replacement: Some(Code::InvalidArgument),
    },
    RetiredCode {
        id: "FSH-ARC-001",
        name: "ArchiveUnsafe",
        reason: "the shell no longer extracts archives",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-ARC-002",
        name: "ArchiveLimit",
        reason: "the shell no longer extracts archives",
        replacement: None,
    },
    RetiredCode {
        id: "FSH-ARC-003",
        name: "ArchiveConflict",
        reason: "the shell no longer extracts archives",
        replacement: None,
    },
];

/// The order assertion catches an entry inserted without moving its enum
/// variant, which a length check alone would miss.
const _: () = {
    let mut index = 0;
    while index < INFO.len() {
        assert!(INFO[index].code as usize == index);
        index += 1;
    }
    assert!(INFO.len() == Code::InternalError as usize + 1);
};

impl Code {
    pub const fn info(self) -> &'static CodeInfo {
        &INFO[self as usize]
    }

    pub const fn code_str(self) -> &'static str {
        self.info().id
    }

    pub const fn name(self) -> &'static str {
        self.info().name
    }

    pub const fn category(self) -> &'static str {
        self.info().category
    }

    pub const fn default_description(self) -> &'static str {
        self.info().description
    }

    /// Whether policy may govern this code: only an advisory diagnostic can be
    /// allowed or denied by a setting.
    pub const fn is_advisory(self) -> bool {
        matches!(self.info().default_class, FailureClass::Advisory)
    }

    /// Where the generated index describes this code.
    ///
    /// The index is generated from this table and its sections are anchored by
    /// code, so every code has a destination. A release with a documentation
    /// site sets `FSHELL_DOCS_BASE` to its base and the code anchors the page.
    pub fn docs_url(self) -> String {
        let base = option_env!("FSHELL_DOCS_BASE").unwrap_or(concat!(
            env!("CARGO_PKG_REPOSITORY"),
            "/blob/HEAD/docs/ERRORS.md"
        ));
        format!(
            "{}#{}",
            base.trim_end_matches('#').trim_end_matches('/'),
            self.code_str().to_ascii_lowercase()
        )
    }

    pub fn live_related(self) -> impl Iterator<Item = Code> {
        self.info().related.iter().copied()
    }

    /// How a POSIX shell presents this code.
    ///
    /// Exhaustive on purpose: adding a code is a compile error until its POSIX
    /// presentation is decided. The POSIX engine writes its own reports
    /// directly, so this governs a diagnostic that crosses into a POSIX run.
    pub const fn posix_presentation(self) -> PosixPresentation {
        use PosixPresentation::{Exact, Located, Native, Plain};
        match self {
            // A syntax error is where the script went wrong: a POSIX shell
            // names the file and line before the message.
            Code::PosixSyntaxError => Located,
            // Arithmetic fails at a line of the script, as in any shell.
            Code::DivisionByZero | Code::NumericOverflow => Located,
            // The POSIX layer's own wording; the compatibility corpus pins
            // these bytes.
            Code::ParameterExpansion
            | Code::CommandNotFound
            | Code::CommandNotExecutable
            | Code::RedirectionFailed
            | Code::Cancelled => Exact,
            // A failure a POSIX shell can state in one line: written after
            // the shell's name, without a code or a frame.
            Code::ParseError
            | Code::EngineFailure
            | Code::General
            | Code::TypeErrorArgCount
            | Code::RuntimeError
            | Code::CommandFailed
            | Code::FunctionNotFound
            | Code::FileNotFound
            | Code::PermissionDenied
            | Code::IoError
            | Code::AlreadyExists
            | Code::IsDirectory
            | Code::NotDirectory
            | Code::PipelineError
            | Code::SortTooManyItems
            | Code::NotARecord
            | Code::RecordLacksField
            | Code::SandboxError
            | Code::BuiltinError
            | Code::InvalidArgument
            | Code::MissingArgument
            | Code::NotFound
            | Code::AliasShadowed
            | Code::AliasRedefined
            | Code::ConfigurationError => Plain,
            // No POSIX shell has this notion, and the rich report is the only
            // form that keeps the label and help.
            Code::SyntaxError
            | Code::UnexpectedEof
            | Code::ExpectedChar
            | Code::ExpectedToken
            | Code::VariableNotFound
            | Code::ImmutableVariable
            | Code::TypeError
            | Code::TypeConstraintError
            | Code::CapabilityDenied
            | Code::ShellIoError
            | Code::UnknownField
            | Code::PipelinePlan
            | Code::CycleDetected
            | Code::StrayControlFlow
            | Code::NoSuchField
            | Code::LintParseError
            | Code::LintEmptyStage
            | Code::LintDuplicateKey
            | Code::LintImplicitDeclaration
            | Code::InternalError => Native,
        }
    }
}

/// How a POSIX shell presents a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosixPresentation {
    /// The message is the POSIX layer's own wording and is written verbatim:
    /// the compatibility corpus pins these bytes. A suggestion "did you mean"
    /// made follows it on a line of its own.
    Exact,
    /// A diagnostic from another layer: its message is written without a code
    /// or frame, after the shell's name.
    Plain,
    /// The message after the file and line of its primary label,
    /// `NAME: line N: message`, as a POSIX shell reports a syntax error.
    Located,
    /// The code describes something POSIX has no notion of, so the rich
    /// renderer is the only form that keeps its labels and help.
    Native,
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code_str())
    }
}

impl FromStr for Code {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        for info in INFO {
            if info.id == value || info.aliases.contains(&value) {
                return Ok(info.code);
            }
        }
        Err(format!("Unknown error code: {value}"))
    }
}

impl RetiredCode {
    pub fn find(value: &str) -> Option<&'static RetiredCode> {
        RETIRED.iter().find(|retired| retired.id == value.trim())
    }
}

/// Generate `docs/ERRORS.md` from the live and retired tables.
///
/// One section per code, headed by its id, so a diagnostic's `docs_url` can
/// anchor it.
pub fn markdown() -> String {
    let mut out = String::new();
    out.push_str("# Error codes\n\n");
    out.push_str("<!-- Generated by fshell-core::diagnostic::index::markdown(); do not edit by hand. -->\n\n");
    out.push_str("Every code the shell can report, one section each.\n\n");
    for info in INFO {
        out.push_str(&format!("## {}\n\n", info.id));
        out.push_str(&format!("- name: `{}`\n", info.name));
        out.push_str(&format!("- category: `{}`\n", info.category));
        out.push_str(&format!(
            "- default severity: `{}`\n",
            info.default_severity.as_str()
        ));
        out.push_str(&format!(
            "- default class: {}",
            class_text(info.default_class)
        ));
        out.push_str(&format!(
            "\n- aliases: {}\n",
            listed(info.aliases.iter().copied())
        ));
        out.push_str(&format!(
            "- related: {}\n\n",
            listed(info.related.iter().map(|code| code.code_str()))
        ));
        out.push_str(info.description);
        out.push_str("\n\n");
    }
    out.push_str("## Retired codes\n\n");
    out.push_str(
        "Codes the shell no longer reports, kept so an old note can still be explained.\n\n",
    );
    for retired in RETIRED {
        out.push_str(&format!("### {}\n\n", retired.id));
        out.push_str(&format!("- name: `{}`\n", retired.name));
        out.push_str(&format!("- reason: {}\n", retired.reason));
        let replacement = retired
            .replacement
            .map(|code| format!("`{}`", code.code_str()))
            .unwrap_or_else(|| "none".to_string());
        out.push_str(&format!("- replacement: {replacement}\n\n"));
    }
    out
}

/// A class as the index states it, including a command's status.
fn class_text(class: FailureClass) -> String {
    match class {
        FailureClass::Engine => "`engine`".to_string(),
        FailureClass::Command { status } => format!("`command`, exit status {status}"),
        FailureClass::Advisory => "`advisory`".to_string(),
    }
}

/// Zero or more values as inline code, or `none`.
fn listed<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let values: Vec<String> = values.map(|value| format!("`{value}`")).collect();
    if values.is_empty() {
        "none".to_string()
    } else {
        values.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_matches_its_variant() {
        for (index, info) in INFO.iter().enumerate() {
            assert_eq!(info.code as usize, index);
        }
        assert_eq!(INFO.len(), ALL.len());
    }

    #[test]
    fn the_live_code_set_is_frozen() {
        // A removed or added code must be a deliberate edit to this list: the
        // id is a user-facing contract and is never reused.
        const SNAPSHOT: &[&str] = &[
            "FSH-GEN-001",
            "FSH-PARSE-001",
            "FSH-PARSE-002",
            "FSH-PARSE-003",
            "FSH-PARSE-004",
            "FSH-PARSE-005",
            "FSH-PARSE-007",
            "FSH-SCOPE-001",
            "FSH-SCOPE-002",
            "FSH-SCOPE-003",
            "FSH-SHELL-001",
            "FSH-TYPE-001",
            "FSH-TYPE-002",
            "FSH-TYPE-003",
            "FSH-MATH-001",
            "FSH-MATH-002",
            "FSH-EXEC-001",
            "FSH-EXEC-002",
            "FSH-EXEC-003",
            "FSH-EXEC-005",
            "FSH-EXEC-006",
            "FSH-IO-001",
            "FSH-IO-002",
            "FSH-IO-003",
            "FSH-IO-004",
            "FSH-IO-005",
            "FSH-IO-006",
            "FSH-IO-007",
            "FSH-IO-008",
            "FSH-PIPE-001",
            "FSH-PIPE-002",
            "FSH-PIPE-004",
            "FSH-PIPE-005",
            "FSH-PIPE-006",
            "FSH-PIPE-007",
            "FSH-SBX-002",
            "FSH-BLT-001",
            "FSH-BLT-002",
            "FSH-BLT-003",
            "FSH-BLT-005",
            "FSH-RT-004",
            "FSH-RT-002",
            "FSH-RT-003",
            "FSH-RT-005",
            "FSH-RT-006",
            "FSH-CFG-001",
            "FSH-LNT-001",
            "FSH-LNT-002",
            "FSH-LNT-004",
            "FSH-LNT-005",
            "FSH-INT-001",
        ];
        let live: Vec<&str> = INFO.iter().map(|info| info.id).collect();
        assert_eq!(live, SNAPSHOT);
    }

    #[test]
    fn code_strings_are_unique_and_live_codes_are_disjoint_from_retired_ones() {
        let mut ids = std::collections::HashSet::new();
        for info in INFO {
            assert!(ids.insert(info.id), "duplicate code {}", info.id);
            assert_eq!(info.code.code_str(), info.id);
            assert!(
                RetiredCode::find(info.id).is_none(),
                "{} is both live and retired",
                info.id
            );
        }
        for retired in RETIRED {
            assert!(!retired.id.is_empty());
        }
    }

    #[test]
    fn command_codes_carry_a_nonzero_status() {
        for info in INFO {
            if let FailureClass::Command { status } = info.default_class {
                assert_ne!(status.get(), 0);
            }
        }
    }

    #[test]
    fn parsing_accepts_ids_aliases_and_rejects_unknown_codes() {
        assert_eq!(Code::from_str("FSH-TYPE-001"), Ok(Code::TypeError));
        assert_eq!(Code::from_str("FSH-BLT-004"), Ok(Code::CommandFailed));
        assert_eq!(Code::from_str("FSH-BLT-006"), Ok(Code::AlreadyExists));
        assert!(Code::from_str("FSH-NET-001").is_err());
        assert!(Code::from_str("not a code").is_err());
    }

    #[test]
    fn retired_codes_name_their_replacement() {
        let retired = RetiredCode::find("FSH-RT-001").expect("retired code");
        assert_eq!(retired.replacement, Some(Code::InternalError));
        assert!(RetiredCode::find("FSH-TYPE-001").is_none());
    }

    #[test]
    fn the_index_lists_every_live_and_retired_code_once() {
        let markdown = markdown();
        for info in INFO {
            let heading = format!("## {}\n", info.id);
            assert_eq!(markdown.matches(&heading).count(), 1, "{}", info.id);
        }
        for retired in RETIRED {
            let heading = format!("### {}\n", retired.id);
            assert_eq!(markdown.matches(&heading).count(), 1, "{}", retired.id);
        }
    }

    #[test]
    fn every_code_links_to_its_own_section() {
        for info in INFO {
            let url = info.code.docs_url();
            assert!(
                url.ends_with(&format!("#{}", info.id.to_ascii_lowercase())),
                "{url}"
            );
        }
    }
}
