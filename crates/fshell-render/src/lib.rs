// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Rendering: diagnostics through one sink, and the formatting core every
//! value crosses on its way to a destination.
//!
//! A [`Sink`] is the only entry point for a diagnostic: it resolves the
//! configured format, colour, width and glyphs for one destination, classifies
//! the diagnostic once, and produces the text that destination writes. `Auto`
//! means `Human` on a terminal and `Compact` everywhere else, so a redirected
//! log and an interactive shell both get the right form without the caller
//! deciding.
//!
//! [`format_value`] and [`format_record`] are the other side of that: a value
//! written where no person reads it, in [`OutputMode::Data`].

mod compact;
mod context;
mod explain;
mod format;
mod human;
mod json;
mod kinds;
mod sink;

pub use context::{
    ColorChoice, Destination, RenderContext, RenderFormat, RenderSettings, color_enabled,
};
pub use format::{FormatCtx, OutputMode, format_record, format_value};
pub use kinds::{Field, Kind};
pub use sink::Sink;
