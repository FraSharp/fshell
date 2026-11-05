// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

/// The overlay that owns the keyboard and the popup area while it is open.
/// At most one is open; with none, keys edit the buffer and the popup area
/// belongs to completions or the help tooltip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modal {
    History,
    Agent,
    WidgetExplorer,
}
