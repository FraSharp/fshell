// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Extension traits for converting `ThemeColor` to UI-specific color types.
//!
//! The `nu_ansi_term` half paints the text the engine renders, so it lives in
//! fshell-engine's presentation module. The `ratatui` half stays in fshell-repl
//! because the terminal UI is the REPL's. fshell-core's `ThemeColor` stays pure
//! data.

pub use fshell_engine::presentation::ThemeColorNu;

use fshell_core::theme::ThemeColor;
use ratatui::style::{Color as RatatuiColor, Modifier, Style as RatatuiStyle};

/// Extension trait for ThemeColor → ratatui conversions.
pub trait ThemeColorRatatui {
    fn to_ratatui_color(&self) -> RatatuiColor;
    fn to_style(&self) -> RatatuiStyle;
    fn to_style_bold(&self) -> RatatuiStyle;
    fn to_style_dim(&self) -> RatatuiStyle;
}

impl ThemeColorRatatui for ThemeColor {
    fn to_ratatui_color(&self) -> RatatuiColor {
        let (r, g, b) = self.to_rgb();
        RatatuiColor::Rgb(r, g, b)
    }

    fn to_style(&self) -> RatatuiStyle {
        RatatuiStyle::default().fg(self.to_ratatui_color())
    }

    fn to_style_bold(&self) -> RatatuiStyle {
        RatatuiStyle::default()
            .fg(self.to_ratatui_color())
            .add_modifier(Modifier::BOLD)
    }

    fn to_style_dim(&self) -> RatatuiStyle {
        RatatuiStyle::default()
            .fg(self.to_ratatui_color())
            .add_modifier(Modifier::DIM)
    }
}
