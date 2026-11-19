// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Diagnostic rendering.
//!
//! A [`Sink`] is the only entry point: it resolves the configured format,
//! colour, width and glyphs for one destination, classifies the diagnostic
//! once, and produces the text that destination writes. `Auto` means `Human`
//! on a terminal and `Compact` everywhere else, so a redirected log and an
//! interactive shell both get the right form without the caller deciding.

mod compact;
mod context;
mod explain;
mod human;
mod json;
mod sink;

pub use context::{
    ColorChoice, Destination, RenderContext, RenderFormat, RenderSettings, color_enabled,
};
pub use sink::Sink;
