// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `bind`: inspect and change the line editor's key bindings.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap, Val};
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature,
    Value, ValueKind,
};
use fshell_engine::keybindings::{BindError, KeyAction, KeyChord, KeyMapMode, all_widgets};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

const CMD: &str = "bind";

const MODES: &[Choice] = &[
    Choice {
        value: "emacs",
        aliases: &["e"],
        description: "The emacs keymap",
    },
    Choice {
        value: "vi-insert",
        aliases: &["vi", "viins", "insert"],
        description: "Vi insert mode",
    },
    Choice {
        value: "vi-normal",
        aliases: &["vicmd", "normal", "cmd"],
        description: "Vi normal mode",
    },
    Choice {
        value: "vi-visual",
        aliases: &["visual"],
        description: "Vi visual mode",
    },
];

pub static BIND: CommandSpec = CommandSpec {
    name: CMD,
    aliases: &["bindkey"],
    summary: "Show or change key bindings",
    description: "With no CHORD, lists the bindings of a keymap, one record per chord; a lone \
        CHORD shows what it is bound to; CHORD and ACTION bind the chord to a widget, or with \
        `--macro` to text typed as if by hand, or with `--function` to a shell function. A \
        chord that already runs another action is refused, naming what holds it, unless \
        `--force` replaces that binding. The keymap is the active one unless `--mode` names \
        another. `--widgets` lists every widget with its bindings in the emacs and vi keymaps.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag {
                id: "mode",
                short: Some('M'),
                long: Some("mode"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "KEYMAP",
                    kind: ValueKind::Choice(MODES),
                }),
                description: "Show or change this keymap instead of the active one",
            },
            Flag::switch(
                "emacs",
                Some('e'),
                Some("emacs"),
                "Make emacs the active keymap",
            ),
            Flag::switch("vi", Some('v'), Some("vi"), "Make vi the active keymap"),
            Flag::switch(
                "macro",
                Some('s'),
                Some("macro"),
                "ACTION is text to type, not a widget",
            ),
            Flag {
                id: "function",
                short: Some('f'),
                long: Some("function"),
                aliases: &["fn"],
                value: FlagValue::Switch,
                description: "ACTION is a shell function to call, not a widget",
            },
            Flag::switch(
                "force",
                Some('F'),
                Some("force"),
                "Replace the binding the chord already has",
            ),
            Flag {
                id: "remove",
                short: Some('r'),
                long: Some("remove"),
                aliases: &["delete"],
                value: FlagValue::Switch,
                description: "Remove the bindings of the CHORDs given",
            },
            Flag {
                id: "widgets",
                short: Some('l'),
                long: Some("widgets"),
                aliases: &["list"],
                value: FlagValue::Switch,
                description: "One record per widget, with its bindings",
            },
        ],
        positionals: &[
            Positional {
                name: "CHORD",
                kind: ValueKind::Text,
                description: "A key chord such as `ctrl-x` or `alt-w`",
                required: false,
            },
            Positional {
                name: "ACTION",
                kind: ValueKind::Text,
                description: "The widget, text or function the chord runs",
                required: false,
            },
        ],
        rest: Some(Positional {
            name: "CHORD",
            kind: ValueKind::Text,
            description: "With `--remove`, further chords to unbind",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "bind alt-w backward-kill-word",
            explanation: "Alt-W now deletes the word before the cursor.",
        },
        Example {
            input: "bind --macro ctrl-g 'git status'",
            explanation: "Ctrl-G types `git status`.",
        },
        Example {
            input: "bind --widgets | filter emacs == ''",
            explanation: "The widgets with no emacs binding.",
        },
    ],
    related: &["fzf_init", "config"],
    contract: Contract {
        query: true,
        schema: Some(crate::schema::bind_schema),
        ..Contract::NONE
    },
};

pub fn bind_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let chords: Vec<String> = args.operands().iter().map(Val::to_text).collect();
    let actions = [
        args.flag("emacs"),
        args.flag("vi"),
        args.flag("widgets"),
        args.flag("remove"),
    ];
    if actions.iter().filter(|chosen| **chosen).count() > 1 {
        return fail(
            span.clone(),
            ErrorCode::InvalidArgument,
            format!(
                "{CMD}: `--emacs`, `--vi`, `--widgets` and `--remove` each choose what to do; give one"
            ),
        );
    }
    if args.flag("macro") && args.flag("function") {
        return fail(
            span.clone(),
            ErrorCode::InvalidArgument,
            format!("{CMD}: ACTION is either text (`--macro`) or a function (`--function`)"),
        );
    }
    if args.flag("emacs") || args.flag("vi") {
        env.keybindings.write().active_mode = if args.flag("emacs") {
            KeyMapMode::Emacs
        } else {
            KeyMapMode::ViInsert
        };
        return Ok(());
    }

    let emit = |record: Val| {
        tx.blocking_send(PipelinePayload::Data(Arc::new(record)))
            .is_ok()
    };

    if args.flag("widgets") {
        let rows: Vec<Val> = {
            let registry = env.keybindings.read();
            all_widgets()
                .iter()
                .map(|widget| {
                    let emacs = registry.find_chords_for_widget(KeyMapMode::Emacs, widget.name);
                    let mut vi = registry.find_chords_for_widget(KeyMapMode::ViNormal, widget.name);
                    if vi.is_empty() {
                        vi = registry.find_chords_for_widget(KeyMapMode::ViInsert, widget.name);
                    }
                    record([
                        ("widget", Val::String(widget.name.to_string())),
                        ("category", Val::String(widget.category.to_string())),
                        ("emacs", Val::String(emacs.join(", "))),
                        ("vi", Val::String(vi.join(", "))),
                        ("description", Val::String(widget.description.to_string())),
                    ])
                })
                .collect()
        };
        for row in rows {
            if !emit(row) {
                break;
            }
        }
        return Ok(());
    }

    let mut registry = env.keybindings.write();
    let mode = args
        .text("mode")
        .and_then(KeyMapMode::parse_mode)
        .unwrap_or(registry.active_mode);

    if args.flag("remove") {
        if chords.is_empty() {
            return fail(
                span.clone(),
                ErrorCode::MissingArgument,
                format!("{CMD}: `--remove` needs the CHORD to unbind"),
            );
        }
        for chord in &chords {
            match registry.unbind(mode, chord) {
                Ok(true) => {}
                Ok(false) => {
                    return fail(
                        span.clone(),
                        ErrorCode::NotFound,
                        format!("{CMD}: {chord} is not bound in the {mode} keymap"),
                    );
                }
                Err(error) => {
                    return fail(
                        span.clone(),
                        ErrorCode::InvalidArgument,
                        format!("{CMD}: {error}"),
                    );
                }
            }
        }
        return Ok(());
    }

    match chords.as_slice() {
        [] => {
            let rows = registry.list_bindings(mode);
            drop(registry);
            for (chord, action) in rows {
                if !emit(binding(&chord, &action, mode)) {
                    break;
                }
            }
            Ok(())
        }
        [chord] => {
            let parsed = KeyChord::parse(chord).or_else(|error| {
                fail(
                    span.clone(),
                    ErrorCode::InvalidArgument,
                    format!("{CMD}: {error}"),
                )
            })?;
            let Some(action) = registry.get_action(mode, &parsed).cloned() else {
                return fail(
                    span.clone(),
                    ErrorCode::NotFound,
                    format!("{CMD}: {chord} is not bound in the {mode} keymap"),
                );
            };
            drop(registry);
            emit(binding(&parsed.to_string(), &action, mode));
            Ok(())
        }
        [chord, target] => {
            let action = if args.flag("macro") {
                KeyAction::Macro(target.clone())
            } else if args.flag("function") {
                KeyAction::Function(target.clone())
            } else {
                KeyAction::Widget(target.clone())
            };
            let bound = if args.flag("force") {
                registry.bind_forced(mode, chord, action, "the user gave `--force`")
            } else {
                registry.bind(mode, chord, action)
            };
            bound.map(|_| ()).or_else(|error| {
                let hint = match error {
                    BindError::Conflict(_) => "; `--force` replaces it",
                    BindError::Chord(_) => "",
                };
                fail(
                    span.clone(),
                    ErrorCode::InvalidArgument,
                    format!("{CMD}: {error}{hint}"),
                )
            })
        }
        _ => fail(
            span.clone(),
            ErrorCode::InvalidArgument,
            format!(
                "{CMD}: binding takes one CHORD and one ACTION; only `--remove` takes several chords"
            ),
        ),
    }
}

fn fail<T>(span: Option<Span>, code: ErrorCode, message: String) -> Result<T, Diagnostic> {
    Err(Diagnostic::for_code(code, message).maybe_with_span(span))
}

fn binding(chord: &str, action: &KeyAction, mode: KeyMapMode) -> Val {
    record([
        ("chord", Val::String(chord.to_string())),
        ("kind", Val::String(action.kind().to_string())),
        ("action", Val::String(action.target().to_string())),
        ("mode", Val::String(mode.to_string())),
    ])
}

fn record<const N: usize>(fields: [(&str, Val); N]) -> Val {
    let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    for (key, value) in fields {
        map.insert(ustr(key), value);
    }
    Val::Map(map)
}
