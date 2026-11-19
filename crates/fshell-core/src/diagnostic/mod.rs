// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The one user-visible diagnostic model.
//!
//! Typed errors stay internal; at every crate, stage and process boundary a
//! failure becomes a [`Diagnostic`]. It is cheap to clone and carries its own
//! source windows, so it can travel without the environment that created it.

pub mod index;
pub mod model;
pub mod policy;
pub use index::Code as ErrorCode;
pub use index::{ALL, Code, CodeInfo, INFO, PosixPresentation, RETIRED, RetiredCode};
pub use model::{
    Applicability, CommandBuilder, Diagnostic, Edit, EffectiveDiagnostic, ExitStatus, FailureClass,
    Fix, Label, LabelStyle, PolicyLevel, SerializedDiagnostic, Severity, os_message,
};
pub use policy::{ErrorPolicy, PolicyLookup};
