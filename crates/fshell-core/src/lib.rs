// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::panic))]
#![allow(
    clippy::collapsible_if,
    clippy::approx_constant,
    clippy::items_after_test_module
)]
pub mod ansi_c;
pub mod ast;
pub mod capability;
pub mod capability_tag;
pub mod completion;
pub mod diagnostic;
pub mod env_utils;
pub mod extended_glob;
pub mod glob_utils;
pub mod linter;
pub mod lock;
pub mod lock_utils;
pub mod parser;
pub mod presets;
pub mod printf;
pub mod prompt_config;
pub mod range;
pub mod sandbox;
pub mod shell_glob;
pub mod source;
pub mod span;
pub mod stack;
pub mod syntax;
pub mod theme;
pub mod val;
pub mod validator;
pub mod visit;

pub use ast::{
    BinOp, CatchClause, Expr, LITERAL_KEYWORDS, LiteralPattern, MatchArm, MatchPattern, OnHandler,
    Param, ParamModifier, Pipeline, PipelineStage, ProcessSubstDirection, QuoteKind,
    STATEMENT_KEYWORDS, SerializationFormat, StageKeyword, Stmt, StringPart, TimeUnit,
    TypeConstraint, flag_follows_stage_name,
};
pub use capability::{CapAction, ResourceHandle};
pub use completion::{
    Choices, CommandCompletion, DynamicProvider, FlagCompletion, PathKind, SubcmdCompletion,
};
pub use diagnostic::{Diagnostic, ErrorCode};
pub use env_utils::{ThreadSafeEnv, expand_tilde, expand_tilde_str, get_var, remove_var, set_var};
pub use glob_utils::{determine_base_dir, expand_braces, expand_glob, expand_glob_with_options};
pub use lock::{Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
pub use parser::{Closer, HeredocDelimiter, ParseError, Parser, scan_heredoc_delimiter};
pub use prompt_config::{ColorSpec, PromptConfig, SegmentConfig, SegmentType, SeparatorStyle};
pub use range::IntRange;
pub use span::{Position, SourceFile, SourceText, Span, SpanRange, SpanSource};
pub use val::{EdgeData, FxIndexMap, GraphStorage, NodeData, NodeId, Val};
pub use validator::{
    InputAnalysis, InputInspection, ValidationResult, analyse_input, compute_indent_depth_at,
    inspect_input, validate_input,
};

/// Initialize core module.
pub fn init() {}

/// Emit a debug log line to stderr if the `FSH_DEBUG` environment variable is set.
/// Useful for tracing initialization and command execution hangs.
#[macro_export]
macro_rules! debug_log {
    ($($arg:tt)*) => {
        if std::env::var("FSH_DEBUG").is_ok() {
            let _ = std::io::Write::write(
                &mut std::io::stderr(),
                format!("[fsh_debug] {}:{}: {}\n", file!(), line!(), format!($($arg)*)).as_bytes(),
            );
        }
    };
}
