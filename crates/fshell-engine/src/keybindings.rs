// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::result_large_err)]

//! Keybinding and Widget registry for fshell.
//!
//! Provides a first-class editor keymap architecture supporting:
//! - Emacs and Vi (Insert, Normal, Visual) keymaps
//! - Full string parsing for chords (`ctrl-a`, `^A`, `C-a`, `alt-b`, `M-b`, `f1`, etc.)
//! - Macro injection and user function dispatch
//! - Canonical readline/ZLE widget names

use fxhash::FxHashMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyMapMode {
    Emacs,
    ViInsert,
    ViNormal,
    ViVisual,
}

impl std::fmt::Display for KeyMapMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyMapMode::Emacs => write!(f, "emacs"),
            KeyMapMode::ViInsert => write!(f, "vi-insert"),
            KeyMapMode::ViNormal => write!(f, "vi-normal"),
            KeyMapMode::ViVisual => write!(f, "vi-visual"),
        }
    }
}

impl KeyMapMode {
    pub fn parse_mode(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "emacs" | "e" => Some(KeyMapMode::Emacs),
            "vi" | "vi-insert" | "viins" | "insert" => Some(KeyMapMode::ViInsert),
            "vicmd" | "vi-normal" | "normal" | "cmd" => Some(KeyMapMode::ViNormal),
            "visual" | "vi-visual" => Some(KeyMapMode::ViVisual),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyCodeDef {
    Char(char),
    Enter,
    Backspace,
    Tab,
    BackTab,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Delete,
    Insert,
    F(u8),
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct KeyModifiersDef {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub code: KeyCodeDef,
    pub modifiers: KeyModifiersDef,
}

impl std::fmt::Display for KeyChord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts = Vec::new();
        if self.modifiers.control {
            parts.push("ctrl");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.shift {
            parts.push("shift");
        }

        let code_str = match &self.code {
            // The separators have no literal spelling: `ctrl-+` would split
            // into a modifier and an empty key.
            KeyCodeDef::Char(' ') => "space".to_string(),
            KeyCodeDef::Char('-') => "minus".to_string(),
            KeyCodeDef::Char('+') => "plus".to_string(),
            KeyCodeDef::Char(c) => c.to_string(),
            KeyCodeDef::Enter => "enter".to_string(),
            KeyCodeDef::Backspace => "backspace".to_string(),
            KeyCodeDef::Tab => "tab".to_string(),
            KeyCodeDef::BackTab => "backtab".to_string(),
            KeyCodeDef::Esc => "esc".to_string(),
            KeyCodeDef::Up => "up".to_string(),
            KeyCodeDef::Down => "down".to_string(),
            KeyCodeDef::Left => "left".to_string(),
            KeyCodeDef::Right => "right".to_string(),
            KeyCodeDef::Home => "home".to_string(),
            KeyCodeDef::End => "end".to_string(),
            KeyCodeDef::PageUp => "pageup".to_string(),
            KeyCodeDef::PageDown => "pagedown".to_string(),
            KeyCodeDef::Delete => "delete".to_string(),
            KeyCodeDef::Insert => "insert".to_string(),
            KeyCodeDef::F(n) => format!("f{}", n),
            KeyCodeDef::Null => "null".to_string(),
        };

        if parts.is_empty() {
            write!(f, "{}", code_str)
        } else {
            write!(f, "{}-{}", parts.join("-"), code_str)
        }
    }
}

impl KeyChord {
    pub fn parse(input: &str) -> Result<Self, String> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err("empty key sequence".to_string());
        }

        // Caret notation: ^A, ^R, ^X. Whitespace has no literal spelling in a
        // chord, so only the space key can be written this way.
        if let Some(ch) = trimmed
            .strip_prefix('^')
            .and_then(|r| r.chars().next())
            .filter(|ch| !ch.is_whitespace() || *ch == ' ')
        {
            let lower = ch.to_ascii_lowercase();
            return Ok(KeyChord {
                code: KeyCodeDef::Char(lower),
                modifiers: KeyModifiersDef {
                    control: true,
                    alt: false,
                    shift: false,
                },
            });
        }

        let parts: Vec<&str> = trimmed
            .split(['-', '+'])
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();

        if parts.is_empty() {
            return Err(format!("invalid key sequence: {:?}", input));
        }

        let mut modifiers = KeyModifiersDef::default();
        let key_str = parts.last().copied().unwrap_or("");

        for mod_part in &parts[..parts.len() - 1] {
            match mod_part.to_ascii_lowercase().as_str() {
                "ctrl" | "c" | "control" => modifiers.control = true,
                "alt" | "m" | "meta" | "opt" | "option" => modifiers.alt = true,
                "shift" | "s" => modifiers.shift = true,
                other => return Err(format!("unknown modifier: {:?}", other)),
            }
        }

        let code = match key_str.to_ascii_lowercase().as_str() {
            "enter" | "return" | "ret" | "cr" => KeyCodeDef::Enter,
            "backspace" | "bs" => KeyCodeDef::Backspace,
            "tab" => {
                if modifiers.shift {
                    modifiers.shift = false;
                    KeyCodeDef::BackTab
                } else {
                    KeyCodeDef::Tab
                }
            }
            // Note: "shift-tab" is normalized earlier (shift modifier + tab) into
            // the BackTab arm above, so only literal "backtab" arrives here.
            "backtab" => KeyCodeDef::BackTab,
            "esc" | "escape" => KeyCodeDef::Esc,
            "up" => KeyCodeDef::Up,
            "down" => KeyCodeDef::Down,
            "left" => KeyCodeDef::Left,
            "right" => KeyCodeDef::Right,
            "home" => KeyCodeDef::Home,
            "end" => KeyCodeDef::End,
            "pageup" | "pgup" => KeyCodeDef::PageUp,
            "pagedown" | "pgdn" => KeyCodeDef::PageDown,
            "delete" | "del" => KeyCodeDef::Delete,
            "insert" | "ins" => KeyCodeDef::Insert,
            "space" | "spc" => KeyCodeDef::Char(' '),
            "minus" => KeyCodeDef::Char('-'),
            "plus" => KeyCodeDef::Char('+'),
            s if s.starts_with('f')
                && s.len() > 1
                && s[1..].chars().all(|c| c.is_ascii_digit()) =>
            {
                let n: u8 = s[1..]
                    .parse()
                    .map_err(|_| format!("invalid function key: {}", s))?;
                KeyCodeDef::F(n)
            }
            s if s.chars().count() == 1 => {
                let c = s.chars().next().unwrap_or(' ');
                if c.is_ascii_uppercase() && !modifiers.shift {
                    modifiers.shift = true;
                }
                KeyCodeDef::Char(c.to_ascii_lowercase())
            }
            other => return Err(format!("unknown key code: {:?}", other)),
        };

        Ok(KeyChord { code, modifiers })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyAction {
    Widget(String),
    Macro(String),
    Function(String),
}

impl KeyAction {
    /// What kind of action it is: `widget`, `macro` or `function`.
    pub fn kind(&self) -> &'static str {
        match self {
            KeyAction::Widget(_) => "widget",
            KeyAction::Macro(_) => "macro",
            KeyAction::Function(_) => "function",
        }
    }

    /// The widget's name, the macro's text or the function's name.
    pub fn target(&self) -> &str {
        match self {
            KeyAction::Widget(target) | KeyAction::Macro(target) | KeyAction::Function(target) => {
                target
            }
        }
    }
}

impl std::fmt::Display for KeyAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyAction::Widget(w) => write!(f, "{}", w),
            KeyAction::Macro(m) => write!(f, "\"{}\"", m.escape_debug()),
            KeyAction::Function(func) => write!(f, "fn:{}", func),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeybindingRegistry {
    pub active_mode: KeyMapMode,
    pub emacs_bindings: FxHashMap<KeyChord, KeyAction>,
    pub vi_insert_bindings: FxHashMap<KeyChord, KeyAction>,
    pub vi_normal_bindings: FxHashMap<KeyChord, KeyAction>,
    pub vi_visual_bindings: FxHashMap<KeyChord, KeyAction>,
}

impl Default for KeybindingRegistry {
    fn default() -> Self {
        let mut registry = Self {
            active_mode: KeyMapMode::Emacs,
            emacs_bindings: FxHashMap::default(),
            vi_insert_bindings: FxHashMap::default(),
            vi_normal_bindings: FxHashMap::default(),
            vi_visual_bindings: FxHashMap::default(),
        };
        registry
            .populate_defaults()
            .expect("the default key bindings are valid and claim no chord twice");
        registry
    }
}

impl KeybindingRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Install every binding in [`default_bindings`].
    pub fn populate_defaults(&mut self) -> Result<(), BindError> {
        for default in default_bindings() {
            self.bind(
                default.mode,
                default.chord,
                KeyAction::Widget(default.widget.to_string()),
            )?;
        }
        Ok(())
    }

    /// Bind `chord` in `mode`, refusing a chord that already runs another action.
    pub fn bind(
        &mut self,
        mode: KeyMapMode,
        chord_str: &str,
        action: KeyAction,
    ) -> Result<BindOutcome, BindError> {
        let chord = KeyChord::parse(chord_str).map_err(BindError::Chord)?;
        let bindings = self.bindings_mut(mode);
        match bindings.get(&chord) {
            Some(bound) if *bound == action => Ok(BindOutcome::Bound),
            Some(bound) => Err(BindError::Conflict(Conflict {
                mode,
                chord,
                bound: bound.clone(),
                rejected: action,
            })),
            None => {
                bindings.insert(chord, action);
                Ok(BindOutcome::Bound)
            }
        }
    }

    /// Bind `chord` in `mode`, replacing what it ran.
    ///
    /// `_reason` is not stored: it makes each forced binding say, at its call
    /// site, what it deliberately displaces.
    pub fn bind_forced(
        &mut self,
        mode: KeyMapMode,
        chord_str: &str,
        action: KeyAction,
        _reason: &'static str,
    ) -> Result<BindOutcome, BindError> {
        let chord = KeyChord::parse(chord_str).map_err(BindError::Chord)?;
        Ok(match self.bindings_mut(mode).insert(chord, action) {
            Some(old) => BindOutcome::Replaced { old },
            None => BindOutcome::Bound,
        })
    }

    pub fn unbind(&mut self, mode: KeyMapMode, chord_str: &str) -> Result<bool, String> {
        let chord = KeyChord::parse(chord_str)?;
        Ok(self.bindings_mut(mode).remove(&chord).is_some())
    }

    pub fn get_action(&self, mode: KeyMapMode, chord: &KeyChord) -> Option<&KeyAction> {
        self.bindings(mode).get(chord)
    }

    /// The chords bound in `mode` and what each runs, sorted by chord.
    pub fn list_bindings(&self, mode: KeyMapMode) -> Vec<(String, KeyAction)> {
        let mut list: Vec<(String, KeyAction)> = self
            .bindings(mode)
            .iter()
            .map(|(chord, action)| (chord.to_string(), action.clone()))
            .collect();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list
    }

    /// Find all key chords bound to a specific widget in the given keymap mode.
    pub fn find_chords_for_widget(&self, mode: KeyMapMode, widget_name: &str) -> Vec<String> {
        let mut chords = Vec::new();
        for (chord, action) in self.bindings(mode) {
            if let KeyAction::Widget(widget) = action
                && widget == widget_name
            {
                chords.push(chord.to_string());
            }
        }
        chords.sort();
        chords
    }

    fn bindings(&self, mode: KeyMapMode) -> &FxHashMap<KeyChord, KeyAction> {
        match mode {
            KeyMapMode::Emacs => &self.emacs_bindings,
            KeyMapMode::ViInsert => &self.vi_insert_bindings,
            KeyMapMode::ViNormal => &self.vi_normal_bindings,
            KeyMapMode::ViVisual => &self.vi_visual_bindings,
        }
    }

    fn bindings_mut(&mut self, mode: KeyMapMode) -> &mut FxHashMap<KeyChord, KeyAction> {
        match mode {
            KeyMapMode::Emacs => &mut self.emacs_bindings,
            KeyMapMode::ViInsert => &mut self.vi_insert_bindings,
            KeyMapMode::ViNormal => &mut self.vi_normal_bindings,
            KeyMapMode::ViVisual => &mut self.vi_visual_bindings,
        }
    }
}

/// What a registration did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindOutcome {
    /// The chord was free, or already ran this action.
    Bound,
    /// The chord ran another action, which the registration replaced.
    Replaced { old: KeyAction },
}

/// A chord that already runs another action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub mode: KeyMapMode,
    pub chord: KeyChord,
    pub bound: KeyAction,
    pub rejected: KeyAction,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} is already bound to {} in the {} keymap",
            self.chord, self.bound, self.mode
        )
    }
}

/// Why a registration failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindError {
    /// The chord text did not parse.
    Chord(String),
    /// The chord already runs another action.
    Conflict(Conflict),
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BindError::Chord(message) => f.write_str(message),
            BindError::Conflict(conflict) => conflict.fmt(f),
        }
    }
}

/// One binding the default keymaps install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultBinding {
    pub mode: KeyMapMode,
    pub chord: &'static str,
    pub widget: &'static str,
}

const fn binding(mode: KeyMapMode, chord: &'static str, widget: &'static str) -> DefaultBinding {
    DefaultBinding {
        mode,
        chord,
        widget,
    }
}

/// Every binding the default keymaps install, in registration order.
///
/// The bindings the registry holds are the only advertisement, so a chord named
/// here is bound and a chord not named here has no default.
pub fn default_bindings() -> &'static [DefaultBinding] {
    DEFAULTS
}

const DEFAULTS: &[DefaultBinding] = &[
    // Emacs.
    binding(KeyMapMode::Emacs, "ctrl-a", "beginning-of-line"),
    binding(KeyMapMode::Emacs, "home", "beginning-of-line"),
    binding(KeyMapMode::Emacs, "ctrl-e", "end-of-line"),
    binding(KeyMapMode::Emacs, "end", "end-of-line"),
    binding(KeyMapMode::Emacs, "ctrl-f", "forward-char"),
    binding(KeyMapMode::Emacs, "right", "forward-char"),
    binding(KeyMapMode::Emacs, "ctrl-b", "backward-char"),
    binding(KeyMapMode::Emacs, "left", "backward-char"),
    binding(KeyMapMode::Emacs, "alt-f", "forward-word"),
    binding(KeyMapMode::Emacs, "ctrl-right", "forward-word"),
    binding(KeyMapMode::Emacs, "alt-b", "backward-word"),
    binding(KeyMapMode::Emacs, "ctrl-left", "backward-word"),
    binding(KeyMapMode::Emacs, "ctrl-k", "kill-line"),
    binding(KeyMapMode::Emacs, "ctrl-u", "backward-kill-line"),
    binding(KeyMapMode::Emacs, "ctrl-w", "backward-kill-word"),
    binding(KeyMapMode::Emacs, "alt-d", "kill-word"),
    binding(KeyMapMode::Emacs, "ctrl-y", "yank"),
    binding(KeyMapMode::Emacs, "ctrl-z", "undo"),
    binding(KeyMapMode::Emacs, "ctrl-l", "clear-screen"),
    binding(KeyMapMode::Emacs, "ctrl-r", "interactive-history-search"),
    binding(KeyMapMode::Emacs, "alt-h", "history-explorer"),
    binding(KeyMapMode::Emacs, "alt-a", "apply-fix"),
    binding(KeyMapMode::Emacs, "alt-r", "aborted-history-search"),
    binding(KeyMapMode::Emacs, "up", "history-search-backward"),
    binding(KeyMapMode::Emacs, "down", "history-search-forward"),
    binding(KeyMapMode::Emacs, "alt-home", "beginning-of-buffer"),
    binding(KeyMapMode::Emacs, "alt-end", "end-of-buffer"),
    binding(KeyMapMode::Emacs, "backspace", "backward-delete-char"),
    binding(KeyMapMode::Emacs, "delete", "delete-char"),
    binding(KeyMapMode::Emacs, "tab", "expand-or-complete"),
    binding(KeyMapMode::Emacs, "backtab", "reverse-menu-complete"),
    binding(KeyMapMode::Emacs, "enter", "accept-line"),
    // A bare LF decodes as Ctrl+J in raw mode and the input layer
    // normalizes it to Enter, so `ctrl-j` is deliberately unbound.
    binding(KeyMapMode::Emacs, "shift-enter", "newline-and-indent"),
    binding(KeyMapMode::Emacs, "ctrl-enter", "newline-and-indent"),
    binding(KeyMapMode::Emacs, "f1", "toggle-help"),
    binding(KeyMapMode::Emacs, "alt-e", "edit-command-line"),
    // fzf keeps the chords readline gives transpose-chars and
    // capitalize-word, which stay implemented with no default chord.
    binding(KeyMapMode::Emacs, "ctrl-t", "fzf-file-widget"),
    binding(KeyMapMode::Emacs, "alt-c", "fzf-cd-widget"),
    // Vi insert.
    binding(KeyMapMode::ViInsert, "esc", "vi-normal-mode"),
    binding(KeyMapMode::ViInsert, "ctrl-a", "beginning-of-line"),
    binding(KeyMapMode::ViInsert, "ctrl-e", "end-of-line"),
    binding(KeyMapMode::ViInsert, "ctrl-w", "backward-kill-word"),
    binding(KeyMapMode::ViInsert, "ctrl-u", "backward-kill-line"),
    binding(KeyMapMode::ViInsert, "ctrl-r", "interactive-history-search"),
    binding(KeyMapMode::ViInsert, "tab", "expand-or-complete"),
    binding(KeyMapMode::ViInsert, "enter", "accept-line"),
    // Vi normal.
    binding(KeyMapMode::ViNormal, "i", "vi-insert-mode"),
    binding(KeyMapMode::ViNormal, "a", "vi-append-mode"),
    binding(KeyMapMode::ViNormal, "h", "backward-char"),
    binding(KeyMapMode::ViNormal, "l", "forward-char"),
    binding(KeyMapMode::ViNormal, "j", "history-search-forward"),
    binding(KeyMapMode::ViNormal, "k", "history-search-backward"),
    binding(KeyMapMode::ViNormal, "w", "forward-word"),
    binding(KeyMapMode::ViNormal, "b", "backward-word"),
    binding(KeyMapMode::ViNormal, "0", "beginning-of-line"),
    binding(KeyMapMode::ViNormal, "$", "end-of-line"),
    binding(KeyMapMode::ViNormal, "x", "delete-char"),
    binding(KeyMapMode::ViNormal, "u", "undo"),
    binding(KeyMapMode::ViNormal, "ctrl-r", "redo"),
    binding(KeyMapMode::ViNormal, "enter", "accept-line"),
];

/// Metadata catalog entry describing an editor widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetInfo {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
}

/// Canonical catalog of all built-in editor widgets.
pub fn all_widgets() -> &'static [WidgetInfo] {
    &[
        // --- Navigation ---
        WidgetInfo {
            name: "beginning-of-line",
            category: "Navigation",
            description: "Move cursor to beginning of line",
        },
        WidgetInfo {
            name: "end-of-line",
            category: "Navigation",
            description: "Move cursor to end of line",
        },
        WidgetInfo {
            name: "forward-char",
            category: "Navigation",
            description: "Move cursor right one character or accept ghost hint",
        },
        WidgetInfo {
            name: "backward-char",
            category: "Navigation",
            description: "Move cursor left one character",
        },
        WidgetInfo {
            name: "forward-word",
            category: "Navigation",
            description: "Move cursor forward one word or accept next ghost word",
        },
        WidgetInfo {
            name: "backward-word",
            category: "Navigation",
            description: "Move cursor backward one word",
        },
        WidgetInfo {
            name: "beginning-of-buffer",
            category: "Navigation",
            description: "Move cursor to start of multi-line buffer",
        },
        WidgetInfo {
            name: "end-of-buffer",
            category: "Navigation",
            description: "Move cursor to end of multi-line buffer",
        },
        // --- History Recall ---
        WidgetInfo {
            name: "history-search-backward",
            category: "History Recall",
            description: "Prefix search backward in history",
        },
        WidgetInfo {
            name: "history-search-forward",
            category: "History Recall",
            description: "Prefix search forward in history",
        },
        WidgetInfo {
            name: "interactive-history-search",
            category: "History Recall",
            description: "Open interactive fuzzy history search popup",
        },
        WidgetInfo {
            name: "apply-fix",
            category: "Transformations",
            description: "Apply the fix the problem under the input offers",
        },
        WidgetInfo {
            name: "history-explorer",
            category: "History Recall",
            description: "Open the full-screen history explorer",
        },
        WidgetInfo {
            name: "aborted-history-search",
            category: "History Recall",
            description: "Open search of cancelled/aborted commands",
        },
        // --- Completions ---
        WidgetInfo {
            name: "expand-or-complete",
            category: "Completions",
            description: "Expand longest common prefix or open completion popup",
        },
        WidgetInfo {
            name: "reverse-menu-complete",
            category: "Completions",
            description: "Cycle backward through completion menu candidates",
        },
        // --- Editing & Killing ---
        WidgetInfo {
            name: "delete-char",
            category: "Editing & Killing",
            description: "Delete character under cursor",
        },
        WidgetInfo {
            name: "backward-delete-char",
            category: "Editing & Killing",
            description: "Delete character before cursor",
        },
        WidgetInfo {
            name: "delete-char-or-list",
            category: "Editing & Killing",
            description: "Delete character forward or exit if line is empty",
        },
        WidgetInfo {
            name: "kill-line",
            category: "Editing & Killing",
            description: "Kill text from cursor to end of line",
        },
        WidgetInfo {
            name: "backward-kill-line",
            category: "Editing & Killing",
            description: "Kill text from line start to cursor",
        },
        WidgetInfo {
            name: "kill-word",
            category: "Editing & Killing",
            description: "Kill word forward from cursor",
        },
        WidgetInfo {
            name: "backward-kill-word",
            category: "Editing & Killing",
            description: "Kill word backward from cursor",
        },
        WidgetInfo {
            name: "kill-buffer",
            category: "Editing & Killing",
            description: "Clear entire buffer and copy to killring",
        },
        WidgetInfo {
            name: "yank",
            category: "Editing & Killing",
            description: "Paste last killed text from killring / clipboard",
        },
        // --- Transformations ---
        WidgetInfo {
            name: "capitalize-word",
            category: "Transformations",
            description: "Capitalize next word from cursor",
        },
        WidgetInfo {
            name: "upcase-word",
            category: "Transformations",
            description: "Convert next word to UPPERCASE",
        },
        WidgetInfo {
            name: "downcase-word",
            category: "Transformations",
            description: "Convert next word to lowercase",
        },
        WidgetInfo {
            name: "transpose-chars",
            category: "Transformations",
            description: "Swap adjacent characters",
        },
        WidgetInfo {
            name: "transpose-words",
            category: "Transformations",
            description: "Swap adjacent words",
        },
        // --- History & Undo ---
        WidgetInfo {
            name: "undo",
            category: "History & Undo",
            description: "Undo last edit transaction",
        },
        WidgetInfo {
            name: "redo",
            category: "History & Undo",
            description: "Redo last undone transaction",
        },
        WidgetInfo {
            name: "clear-screen",
            category: "History & Undo",
            description: "Clear terminal screen and repaint prompt",
        },
        // --- Execution & Control ---
        WidgetInfo {
            name: "accept-line",
            category: "Execution & Control",
            description: "Validate and execute current command line",
        },
        WidgetInfo {
            name: "newline-and-indent",
            category: "Execution & Control",
            description: "Insert newline with automatic block indentation",
        },
        WidgetInfo {
            name: "edit-command-line",
            category: "Execution & Control",
            description: "Open current buffer in $VISUAL, then $EDITOR, then nano",
        },
        WidgetInfo {
            name: "toggle-help",
            category: "Execution & Control",
            description: "Open interactive Keybindings & Widget Explorer modal",
        },
        WidgetInfo {
            name: "abort",
            category: "Execution & Control",
            description: "Cancel multi-line edit or save command to aborted history",
        },
        // --- FZF Integration ---
        WidgetInfo {
            name: "fzf-file-widget",
            category: "FZF Integration",
            description: "Fuzzy select files and insert into command line",
        },
        WidgetInfo {
            name: "fzf-cd-widget",
            category: "FZF Integration",
            description: "Fuzzy select directory and change directory",
        },
        // --- Vi Mode ---
        WidgetInfo {
            name: "vi-insert-mode",
            category: "Vi Mode",
            description: "Switch to Vi Insert mode",
        },
        WidgetInfo {
            name: "vi-normal-mode",
            category: "Vi Mode",
            description: "Switch to Vi Normal (Command) mode",
        },
        WidgetInfo {
            name: "vi-append-mode",
            category: "Vi Mode",
            description: "Move cursor right and switch to Vi Insert mode",
        },
        WidgetInfo {
            name: "vi-change-to-eol",
            category: "Vi Mode",
            description: "Kill line to end and switch to Vi Insert mode",
        },
        WidgetInfo {
            name: "vi-delete-to-eol",
            category: "Vi Mode",
            description: "Kill line to end in Vi Normal mode",
        },
        WidgetInfo {
            name: "vi-yank-eol",
            category: "Vi Mode",
            description: "Yank line to end into killring",
        },
    ]
}
