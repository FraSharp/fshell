// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

pub(crate) mod accept;
pub mod agent;
pub mod ansi;
pub mod buffer;
pub mod capability_prompt;
pub mod capture;
mod click;
pub mod clipboard;
pub mod completions;
pub mod cursor;
pub mod history;
pub mod history_explorer;
pub mod margins;
pub mod modal;
pub mod prompt;
pub mod raw;
pub mod render;
pub mod schedule;
pub mod splash;
pub mod statusbar;
pub mod widget_explorer;
pub mod widgets;
mod width;

use fshell_terminal::FshellBackend;
use fshell_terminal::input::{
    EventSource, InputError, InputEvent, InputPoll, Key, KeyAction, Modifiers, MouseAction,
    MouseButton, UnixEventSource,
};
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, BorderType, Borders, Cell, Clear, List, ListItem, Paragraph, Row, Scrollbar,
        ScrollbarOrientation, ScrollbarState, Table,
    },
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Notify;
use unicode_width::UnicodeWidthStr;

// CPU usage debug logging (FSH_DBG_CPU_USG=1)
/// Log a message to a file if FSH_DBG_CPU_USG is set.
/// File is `$TMPDIR/fsh_cpu_dbg.log` so it survives terminal closure.
pub(crate) fn cpu_dbg_log(msg: std::fmt::Arguments) {
    if std::env::var("FSH_DBG_CPU_USG").as_deref() != Ok("1") {
        return;
    }
    use std::io::Write;
    let path = format!(
        "{}/fsh_cpu_dbg.log",
        std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string())
    );
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(
            f,
            "[{}] [pid={}] {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            std::process::id(),
            msg
        );
    }
}
#[macro_export]
macro_rules! cpu_dbg {
    ($($arg:tt)*) => {
        $crate::ftui::cpu_dbg_log(format_args!($($arg)*))
    };
}

/// Keep FTUI command timing diagnostics out of the live terminal. Raw-mode
/// rendering owns stdout/stderr, so opt-in diagnostics must use a file sink.
pub(crate) fn ftui_debug_log(msg: std::fmt::Arguments) {
    if std::env::var("FSH_CNF_DEBUG").as_deref() != Ok("1") {
        return;
    }
    use std::io::Write;
    let path = format!(
        "{}/fsh_ftui_debug.log",
        std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".to_string())
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(
            file,
            "[{}] [pid={}] {}",
            chrono::Local::now().format("%H:%M:%S%.3f"),
            std::process::id(),
            msg
        );
    }
}

struct CommandRunningGuard<'a> {
    flag: &'a AtomicBool,
}

impl<'a> CommandRunningGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self { flag }
    }
}

impl Drop for CommandRunningGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

struct CaptureStateGuard<'a> {
    env: &'a mut Env,
}

impl<'a> CaptureStateGuard<'a> {
    fn new(env: &'a mut Env) -> Self {
        env.is_captured = true;
        Self { env }
    }
}

impl Drop for CaptureStateGuard<'_> {
    fn drop(&mut self) {
        self.env.is_captured = false;
    }
}

/// Log REPL loop exits with context. Silent `break 'repl_loop` on I/O errors
/// hides the next backend/PTY bug; every terminal-failure exit must leave a
/// trace in both opt-in sinks (cpu + ftui debug files, never the live terminal).
fn log_repl_exit(context: &str, error: &dyn std::fmt::Display) {
    cpu_dbg!("repl_loop exit: {context}: {error}");
    ftui_debug_log(format_args!("repl_loop exit: {context}: {error}"));
}

/// The analysis of the buffer as it stands, if the last one is still of it.
fn current_analysis(
    cached: &Option<(u64, Arc<LineAnalysis>)>,
    text_buf: &TextBuffer,
) -> Option<Arc<LineAnalysis>> {
    cached
        .as_ref()
        .filter(|(revision, _)| *revision == text_buf.revision())
        .map(|(_, analysis)| Arc::clone(analysis))
}

/// Leave the inline prompt for the full-screen history explorer and come back
/// with what was chosen in it.
///
/// The prompt's surface is cleared first, so the explorer's alternate screen
/// returns to an empty origin, and the caller draws the prompt afresh.
fn open_history_explorer(
    terminal: &mut Option<Terminal<FshellBackend<std::io::Stdout>>>,
    env: &fshell_engine::Env,
    current_dir: &str,
    hostname: &str,
    session_id: &str,
) -> history_explorer::TuiResult {
    if let Some(mut surface) = terminal.take() {
        let _ = surface.backend_mut().clear_relative_surface();
    }
    let results = env.results.lock().newest_first();
    history_explorer::run_history_tui_with_theme(
        current_dir,
        hostname,
        session_id,
        &env.active_theme(),
        &results,
    )
    .unwrap_or_else(|error| {
        log_repl_exit("history explorer", &error);
        history_explorer::TuiResult::Cancel
    })
}

/// Resizes closer together than this redraw once, at the end of the burst.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(80);

async fn poll_terminal_event(
    source: Arc<std::sync::Mutex<dyn EventSource>>,
    timeout: Duration,
) -> Result<InputPoll, InputError> {
    tokio::task::spawn_blocking(move || {
        let mut source = source
            .lock()
            .map_err(|error| InputError::Worker(format!("event source lock poisoned: {error}")))?;
        source.poll(timeout)
    })
    .await
    .map_err(|error| InputError::Worker(error.to_string()))?
}

use crate::alias_expansion::AliasExpansionState;
use crate::highlighter::FshellHighlighter;
use crate::theme_ext::ThemeColorRatatui;
use fshell_engine::Env;
use fshell_engine::frontend::InputClass;
use fshell_engine::line::LineAnalysis;

pub(crate) use self::render::append_slash_if_dir;
pub use self::render::apply_completion;
use self::render::{
    PromptBoundary, accept_first_tab_completion, apply_style_override, command_transcript_lines,
    commit_surface_lines, get_command_for_cursor, mark_command_finished, mark_command_output,
    normalize_prompt_boundary, split_spans_by_newline, try_inline_alias_expansion, wrap_row_starts,
    wrap_spans, wrapped_position,
};
use self::schedule::RenderScheduler;
use agent::{AgentModeState, AgentPhase};
use buffer::TextBuffer;
use completions::CompletionsManager;
use cursor::{Coord, CursorConfig, CursorState};
use history::{HistoryManager, HistoryView};
use modal::Modal;
use prompt::PromptManager;
use statusbar::{StatusBar, StatusBarWidget};

// Signal handling for job control (Bug 5.2)
//
// SIGTSTP (Ctrl+Z) is a challenge in TUI apps because:
//   1. The default handler suspends the process immediately
//   2. Signal handlers CANNOT safely call most functions (tcsetattr, malloc, etc.)
//   3. Raw mode is left enabled, corrupting the terminal
//
// Our approach:
//   - Only use async-signal-safe write() in the actual signal handler
//   - Set a flag for the event loop to handle the heavy lifting
//   - The event loop checks flags and restores terminal state properly
//
// We use a static volatile flag (AtomicBool is fine for x86/x64).
// sigprocmask blocks SIGTSTP/SIGCONT during the critical section.
#[allow(clippy::collapsible_if)]
pub async fn run_ftui_repl(
    mut env: Env,
    session_id: String,
    init_done: Arc<Notify>,
    clear_screen: bool,
    mut first_prompt_span: Option<fshell_engine::trace::TraceSpan>,
) {
    // These guards own process-global state for exactly the lifetime of the
    // interactive session. Their Drop implementations restore the previous
    // signal/panic configuration even when the REPL returns early.
    let _panic_hook = raw::PanicHookGuard::install();
    let _signal_guard = match raw::SignalGuard::install() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!(
                "\r\n\x1b[1;31merror:\x1b[0m cannot install terminal signal handlers: {error}"
            );
            return;
        }
    };
    let mut _raw_session = match raw::enter_session() {
        Ok(session) => Some(Box::new(session)),
        Err(error) => {
            eprintln!("\r\n\x1b[1;31merror:\x1b[0m FTUI requires a raw terminal session: {error}");
            return;
        }
    };
    let (source, input_waker) = match UnixEventSource::with_waker() {
        Ok(source) => source,
        Err(error) => {
            log_repl_exit("create input wakeup", &error);
            return;
        }
    };
    let event_source: Arc<std::sync::Mutex<dyn EventSource>> =
        Arc::new(std::sync::Mutex::new(source));

    // Wait for deferred initialization (login shell env, PATH cache warmup) to finish
    init_done.notified().await;
    drop(init_done);

    if clear_screen {
        print!("\x1B[2J\x1B[1;1H");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }
    let mut stdout = std::io::stdout();
    let initial_boundary = if clear_screen {
        PromptBoundary::PreserveCursor
    } else {
        PromptBoundary::NextLine
    };
    if normalize_prompt_boundary(&mut stdout, initial_boundary).is_err() {
        return;
    }
    // Both startup policies above leave the cursor at column zero: either
    // `NextLine` emitted CRLF or the clear-screen path homed it first.
    let mut origin_column = Some(0_u16);

    // Set up TUI state managers
    let alias_state = Arc::new(AliasExpansionState::new());
    let initial_aliases: std::collections::HashMap<String, String> =
        env.get_all_aliases().into_iter().collect();
    alias_state.update_registered(initial_aliases);

    let mut highlighter = FshellHighlighter::new().with_alias_state(alias_state.clone());

    let mut prompt_mgr = PromptManager::new(env.clone());
    let mut text_buf = TextBuffer::new();
    let mut cursor_state = CursorState::new();
    let mut comp_mgr = CompletionsManager::new_async_with_waker(env.clone(), input_waker);
    let mut history_mgr = HistoryManager::new();
    let mut agent_state = AgentModeState::new();

    // Initialize FshellHinter for lightweight history and path hints
    let mut hinter = crate::hinter::FshellHinter::default().with_env(env.clone());
    let mut current_hint = String::new();

    let mut current_dir;

    let hostname = crate::history::hostname();
    let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    let mut status_bar = StatusBar::new(hostname.clone(), username).with_env(&env);

    let mut exit_repl = false;
    let mut in_continuation = false;
    let mut continuation_hint: Option<&'static str> = None;
    // Repaints happen for cursor blink and resize as well as edits; parsing the
    // buffer on each one is wasted work. The revision changes on every edit.
    let mut cached_analysis: Option<(u64, Arc<LineAnalysis>)> = None;

    let mut temp_input = String::new();
    let mut history_index: Option<usize> = None;
    let mut filtered_history: Vec<String> = Vec::new();
    let mut help_visible = false;
    let mut modal: Option<Modal> = None;
    let mut widget_explorer = widget_explorer::WidgetExplorerManager::new();
    let mut output_lines: Vec<String> = Vec::new();
    // Bound retained output in anchored mode independently from the current
    // compact inline viewport; the visible pane is sized during layout.
    const ANCHORED_OUTPUT_SAFETY_CAP: usize = 2000;
    let anchor_output = std::env::var("FSH_REPL_ANCHOR_OUTPUT").as_deref() == Ok("1");
    let capability_prompt = capability_prompt::CapabilityPromptTask::spawn(&env);
    'repl_loop: loop {
        status_bar.visible = StatusBar::is_enabled(&env);

        // Session-wide raw healing: a child (e.g. `cargo run` launching a
        // nested `fsh` with `FSH_RAW_SESSION=1`) shares the same PTY and may
        // have called `disable_raw_mode` on exit via `Session::drop`/`process::exit`.
        // The parent still thinks it is raw, so the next iteration would render
        // while the kernel is actually cooked → `\n` without `\r` smear seen
        // after `exit` (reported). Re-assert raw at the top of every iteration
        // when a session is active — idempotent.
        if let Some(s) = _raw_session.as_deref() {
            s.reenter();
        }

        // Check if we resumed from SIGTSTP. The signal handler wrote minimal
        // reset sequences before suspending; the main loop re-enters raw and
        // auxiliary modes. With a session-wide raw session the per-command
        // re-enable below is skipped (raw never left).
        #[cfg(unix)]
        if raw::SignalGuard::suspended() {
            if let Some(s) = _raw_session.as_deref() {
                s.reenter();
            } else {
                let mut stdout = std::io::stdout();
                let _ = fshell_terminal::ansi::show_cursor(&mut stdout);
                let _ = fshell_terminal::ansi::print(&mut stdout, "\r\n");
                let _ = std::io::Write::flush(&mut stdout);
            }
        }

        // 1. Prepare terminal for this interactive step. Raw mode is owned by
        // the session for its entire lifetime; command execution may only
        // borrow a scoped suspend guard for a real interactive child.
        current_dir = env.cwd().to_string_lossy().to_string();
        prompt_mgr.sync_env(&env);
        // OSC7 is a cwd side-channel: emit once per directory change, never
        // per refresh, and outside frame draws.
        prompt_mgr.maybe_emit_osc7(&current_dir);
        if prompt_mgr.cached_snapshot.pwd != current_dir {
            prompt_mgr.refresh_snapshot(&current_dir);
        }

        let theme = env.active_theme();
        highlighter.update_theme(theme.clone());
        comp_mgr.update_theme(theme.clone());
        let mut terminal: Option<Terminal<FshellBackend<std::io::Stdout>>> = None;
        // What the last frame drew where, for the clicks the terminal reports.
        let mut click_targets = click::ClickTargets::default();
        let mut current_viewport_height = 0u16;
        let mut current_viewport_width = 0u16;
        let mut resized = false;
        let mut last_resize = std::time::Instant::now();
        // A resize that arrived within the debounce window of the last one
        // applied; it is applied when the window closes.
        let mut resize_pending = false;

        let mut redraw = true;
        let mut command_to_execute = None;
        // A command chosen in the history explorer is accepted once the
        // prompt showing it has been drawn: its transcript needs the surface.
        let mut accept_after_redraw = false;
        let mut aborted_command = None;
        let mut input_iter: u64 = 0;
        // Render wakeup policy (poll deadlines, clock dirtiness) lives in the
        // scheduler module; the loop only aggregates input state for it.
        let mut render_scheduler = RenderScheduler::new();

        // ignoreeof handling: first Ctrl-D with empty buffer warns, second exits
        let mut eof_pending = false;

        cpu_dbg!("--- entering input_loop ---");
        let mut pending_completion_tab: Option<u64> = None;
        // Aliases, PATH and the theme change only by running a command, so
        // the alias names and the highlighted line hold for this whole prompt.
        {
            let current_aliases = env.get_all_aliases();
            if alias_state.aliases_changed(&current_aliases) {
                alias_state.update_registered(current_aliases.into_iter().collect());
            }
        }
        let mut highlighted: Option<(String, Vec<Span<'static>>)> = None;
        'input_loop: loop {
            input_iter += 1;

            // TTY health / signal checks
            #[cfg(unix)]
            if raw::SignalGuard::hup_received() {
                cpu_dbg!("GOT_SIGHUP — breaking repl_loop");
                break 'repl_loop;
            }

            // Check the engine's cancellation flag (set by tokio signal
            // handler for SIGHUP/SIGTERM/SIGQUIT when the runtime does get
            // a chance to poll).
            if env.job_control.cancellation.load(Ordering::Relaxed) {
                cpu_dbg!("cancellation flag set — breaking repl_loop");
                break 'repl_loop;
            }
            // Poll for background AI agent results owned by this session.
            if agent_state.poll() {
                if let AgentPhase::Ready(cmd) = agent_state.phase() {
                    text_buf.clear();
                    text_buf.insert_str(cmd);
                }
                redraw = true;
            }

            if comp_mgr.apply_pending_results() {
                if pending_completion_tab == Some(comp_mgr.generation()) && !comp_mgr.is_loading() {
                    pending_completion_tab = None;
                    accept_first_tab_completion(&mut comp_mgr, &mut text_buf);
                }
                redraw = true;
            }
            if pending_completion_tab.is_some_and(|generation| generation != comp_mgr.generation())
            {
                pending_completion_tab = None;
            }

            // Update prompt timers / background widgets (diffed; silent when idle).
            if prompt_mgr.update() {
                redraw = true;
            }
            // Status-bar clock dirtiness is owned by the render scheduler:
            // exactly one redraw per second boundary when visible, zero
            // otherwise. This is opt-in per-second output.
            if render_scheduler.check_clock(status_bar.visible) {
                redraw = true;
            }

            // A selection change starts reading its footer detail before the
            // frame that shows it; the read reports back through the waker.
            if comp_mgr.track_path_detail() {
                redraw = true;
            }
            if redraw {
                let frame_span = env.trace.span(
                    env.trace_context,
                    "repl.frame",
                    env.trace_mode,
                    serde_json::Map::new(),
                );
                let display_text = text_buf.text();
                let revision = text_buf.revision();

                let analysis = match cached_analysis.as_ref() {
                    Some((cached_revision, analysis)) if *cached_revision == revision => {
                        Arc::clone(analysis)
                    }
                    _ => {
                        let source = Arc::new(fshell_core::SourceFile::new(
                            "<input>",
                            display_text.as_str(),
                        ));
                        let analysis = Arc::new(fshell_engine::line::analyse_line(source, &env));
                        cached_analysis = Some((revision, Arc::clone(&analysis)));
                        highlighted = None;
                        analysis
                    }
                };
                // What the shell is still waiting for, shown in the footer. The
                // analysis is authoritative while it has something to say; the
                // stored hint covers a line split inside a multi-line buffer.
                let active_hint = match &analysis.class {
                    InputClass::Complete => {
                        continuation_hint = None;
                        None
                    }
                    InputClass::Incomplete { hint } => Some(*hint),
                    InputClass::Invalid { .. } => continuation_hint,
                };
                let cursor_byte_offset = display_text
                    .char_indices()
                    .nth(text_buf.cursor())
                    .map_or(display_text.len(), |(offset, _)| offset);
                let shown_problems = render::shown_problems(
                    &analysis.problems,
                    &display_text,
                    cursor_byte_offset,
                    matches!(analysis.class, InputClass::Invalid { .. }),
                );
                let problem_line = shown_problems.first().map(|problem| {
                    let apply_key = render::fixed_text(problem, &display_text).and_then(|_| {
                        let keys = env.keybindings.read();
                        keys.find_chords_for_widget(keys.active_mode, "apply-fix")
                            .into_iter()
                            .next()
                    });
                    render::problem_line(problem, apply_key.as_deref(), &theme)
                });

                // B2: dynamic viewport height — only uses the space actually needed
                let multi_line_count = display_text.split('\n').count().max(1) as u16;
                let (term_w, term_h) = fshell_terminal::size().unwrap_or((80, 24));
                let term_w = term_w.max(1);
                let term_h = term_h.max(1);
                let rendered_right_prompt = prompt_mgr.render_prompt_right();
                let right_prompt = if rendered_right_prompt.width() > 0
                    && rendered_right_prompt.width() <= usize::from(term_w)
                {
                    Some(rendered_right_prompt)
                } else {
                    None
                };
                let right_prompt_height = u16::from(right_prompt.is_some());
                let prompt_left = prompt_mgr.render_prompt_left();
                // Long input soft-wraps onto further rows. A single line's first
                // row starts after the prompt; code lines wrap inside the gutter.
                let gutter_num_width = multi_line_count.to_string().len().max(2);
                let gutter_prefix_width = gutter_num_width + 4; // "▶ " or "  " (2) + num + "│ " (2)
                let left_spans: Vec<Span<'static>> = if multi_line_count > 1 {
                    Vec::new()
                } else if in_continuation {
                    vec![Span::styled("> ", theme.status.muted.to_style())]
                } else {
                    prompt_left.spans.clone()
                };
                let left_text: String = left_spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect();
                let left_width = width::text_width(&left_text);
                let wrap_width = if multi_line_count > 1 {
                    usize::from(term_w)
                        .saturating_sub(gutter_prefix_width)
                        .max(3)
                } else {
                    usize::from(term_w)
                };
                let row_starts: Vec<Vec<usize>> = if multi_line_count > 1 {
                    display_text
                        .split('\n')
                        .map(|line| wrap_row_starts(line, wrap_width))
                        .collect()
                } else {
                    vec![wrap_row_starts(
                        &format!("{left_text}{display_text}"),
                        wrap_width,
                    )]
                };
                let input_rows = u16::try_from(row_starts.iter().map(Vec::len).sum::<usize>())
                    .unwrap_or(u16::MAX);
                let prompt_rows = if multi_line_count > 1 {
                    input_rows
                        .saturating_add(2) // 1 header + code rows + 1 footer
                        .saturating_add(right_prompt_height)
                } else {
                    input_rows.saturating_add(right_prompt_height)
                };
                // Only an origin reclaimed from a direct-TTY command needs
                // capacity for a first-row soft wrap. Fshell-owned boundaries
                // retain their known column and can use the bottom row.
                let wrap_guard = u16::from(origin_column != Some(0));
                let stream_height_cap = term_h.saturating_sub(wrap_guard).max(1);
                let status_height = if status_bar.visible && stream_height_cap > 2 {
                    2
                } else {
                    0
                };
                let content_cap = stream_height_cap.saturating_sub(status_height).max(1);
                let prompt_h = prompt_rows.min(content_cap);
                let popup_needed_lines: u16 = if modal.is_some() {
                    10.min(content_cap.saturating_sub(prompt_h))
                } else if comp_mgr.is_visible() {
                    let needed_rows = comp_mgr
                        .session
                        .as_ref()
                        .map(|s| s.display_rows.len())
                        .unwrap_or(comp_mgr.suggestions.len());
                    let chrome_lines = 4u16;
                    let needed_h = (needed_rows as u16).saturating_add(chrome_lines);
                    let max_cap = content_cap.saturating_sub(prompt_h);
                    needed_h.clamp(4, 18).min(max_cap)
                } else if help_visible {
                    6.min(content_cap.saturating_sub(prompt_h))
                } else if problem_line.is_some() {
                    1.min(content_cap.saturating_sub(prompt_h))
                } else {
                    0
                };

                let prompt_and_popup_h = (prompt_h + popup_needed_lines).max(1).min(content_cap);
                let content_height = if output_lines.is_empty() {
                    prompt_and_popup_h
                } else if popup_needed_lines > 0 {
                    let min_for_content = prompt_and_popup_h;
                    let max_for_output = content_cap.saturating_sub(min_for_content);
                    let shown_output = (output_lines.len() as u16).min(max_for_output.max(1));
                    (shown_output + min_for_content).min(content_cap)
                } else {
                    let reserved = prompt_h.max(1).min(content_cap);
                    let max_output_h = content_cap.saturating_sub(reserved).max(1);
                    let shown_output = (output_lines.len() as u16).min(max_output_h);
                    (shown_output + reserved).min(content_cap)
                };
                let needed_height = (content_height + status_height)
                    .max(1)
                    .min(stream_height_cap);

                if terminal.is_none()
                    || current_viewport_height != needed_height
                    || current_viewport_width != term_w
                    || resized
                {
                    resized = false;
                    let viewport = Rect::new(0, 0, term_w.max(1), needed_height);
                    if let Some(previous) = terminal.as_mut() {
                        // Keep the same backend and queue reanchoring with the
                        // next frame. Flushing the clear before recreating the
                        // terminal exposed a blank PS1 on every popup resize.
                        if previous.hide_cursor().is_err()
                            || previous
                                .backend_mut()
                                .queue_reanchor_relative_surface(term_w, needed_height)
                                .is_err()
                            || previous.resize(viewport).is_err()
                        {
                            log_repl_exit("reanchor_relative_surface", &"reanchor failed");
                            break 'repl_loop;
                        }
                    } else {
                        let mut backend = FshellBackend::new_cursor_relative_with_origin_column(
                            std::io::stdout(),
                            origin_column,
                        );
                        // The mark precedes the origin: a terminal may start a
                        // fresh line for it, and the origin must follow.
                        if std::io::Write::write_all(
                            &mut backend,
                            fshell_terminal::ansi::PROMPT_START.as_bytes(),
                        )
                        .is_err()
                            || backend
                                .queue_establish_relative_surface(term_w, needed_height)
                                .is_err()
                        {
                            log_repl_exit("establish_relative_surface", &"establish failed");
                            break 'repl_loop;
                        }
                        let Ok(created) = Terminal::with_options(
                            backend,
                            TerminalOptions {
                                viewport: Viewport::Fixed(viewport),
                            },
                        ) else {
                            log_repl_exit("Terminal::with_options", &"viewport creation failed");
                            break 'repl_loop;
                        };
                        terminal = Some(created);
                    }
                    current_viewport_height = needed_height;
                    current_viewport_width = term_w;
                }

                if let Some(term) = terminal.as_mut() {
                    let cursor_config = CursorConfig {
                        effect: cursor::CursorEffect::None,
                        ..CursorConfig::default()
                    };

                    // Highlight natively in ratatui style — avoids the double
                    // conversion that used to happen here (highlight → nu_ansi_term
                    // → convert_ansi_style → ratatui) on every frame (A3). The
                    // conversion now lives in `ftui::ansi` via `highlight_ratatui`.
                    let mut text_line_spans = match &highlighted {
                        Some((text, spans)) if *text == display_text => spans.clone(),
                        _ => {
                            let spans =
                                highlighter.highlight_ratatui(&display_text, &analysis.words);
                            highlighted = Some((display_text.clone(), spans.clone()));
                            spans
                        }
                    };

                    // Underline what would stop the line before it ran.
                    for problem in &shown_problems {
                        for range in render::problem_ranges(problem) {
                            if let Some((start, end)) =
                                render::error_underline(&display_text, range)
                            {
                                let error_style = theme
                                    .status
                                    .error
                                    .to_style()
                                    .add_modifier(Modifier::UNDERLINED);
                                text_line_spans =
                                    apply_style_override(text_line_spans, start, end, error_style);
                            }
                        }
                    }

                    // Derived ghost text: when completion popup is visible and cursor is at end of line,
                    // project the suffix of the currently selected candidate directly after the cursor.
                    // The TextBuffer is never mutated until acceptance.
                    if comp_mgr.is_visible() {
                        current_hint.clear();
                        if !in_continuation
                            && text_buf.cursor() == text_buf.len()
                            && !text_buf.is_empty()
                            && let Some(sel) = comp_mgr.get_selected_suggestion()
                        {
                            // Ghost text continues exactly what was typed; a
                            // candidate that differs in case shows in the menu.
                            let query = comp_mgr.filter_query();
                            if !query.is_empty()
                                && let Some(suffix) = sel.value.strip_prefix(query)
                                && !suffix.is_empty()
                            {
                                text_line_spans.push(Span::styled(
                                    suffix.to_string(),
                                    theme.status.muted.to_style_dim(),
                                ));
                            }
                        }
                    } else if !in_continuation
                        && text_buf.cursor() == text_buf.len()
                        && !text_buf.is_empty()
                    {
                        let current_text = text_buf.text();
                        let hint = hinter.handle(&current_text, current_text.len(), false);
                        if !hint.is_empty() {
                            current_hint = hint.clone();
                            text_line_spans.push(Span::styled(hint, theme.status.muted.to_style()));
                        } else {
                            current_hint.clear();
                        }
                    } else {
                        current_hint.clear();
                    }

                    // Apply visual selection highlighting
                    if let Some((sel_lo, sel_hi)) = text_buf.selection_range() {
                        if sel_lo < sel_hi {
                            let sel_style = Style::default()
                                .bg(theme.prompt.selection_bg.to_ratatui_color())
                                .fg(theme.prompt.selection_fg.to_ratatui_color());
                            text_line_spans =
                                apply_style_override(text_line_spans, sel_lo, sel_hi, sel_style);
                        }
                    }

                    let size = term
                        .size()
                        .unwrap_or_else(|_| ratatui::layout::Size::new(80, 24));

                    let cursor_byte = display_text
                        .char_indices()
                        .nth(text_buf.cursor())
                        .map(|(i, _)| i)
                        .unwrap_or(display_text.len());
                    let cursor_visual_line = display_text[..cursor_byte].matches('\n').count();
                    let line_start_byte = display_text[..cursor_byte]
                        .rfind('\n')
                        .map(|pos| pos + 1)
                        .unwrap_or(0);
                    let line_start_char = display_text[..line_start_byte].chars().count();
                    let cursor_col = text_buf
                        .char_index_to_column_cached(text_buf.cursor(), Some(line_start_char));

                    let (cursor_row_in_line, cursor_x) =
                        wrapped_position(&row_starts[cursor_visual_line], left_width + cursor_col);
                    let header_rows = if multi_line_count > 1 {
                        1 + usize::from(right_prompt_height)
                    } else {
                        0
                    };
                    let cursor_row = header_rows
                        + row_starts[..cursor_visual_line]
                            .iter()
                            .map(Vec::len)
                            .sum::<usize>()
                        + cursor_row_in_line;
                    // Input taller than the surface scrolls to keep the cursor row shown.
                    let input_scroll =
                        cursor_row.saturating_sub(usize::from(prompt_h).saturating_sub(1));
                    let render_x = if multi_line_count > 1 {
                        gutter_prefix_width + cursor_x
                    } else {
                        cursor_x
                    } as u16;
                    let target_y = (cursor_row - input_scroll) as u16;

                    // Map buffer cursor position to visual column
                    cursor_state.update_logical_pos(Coord::new(render_x, target_y), &cursor_config);
                    let animated_cursor = cursor_state.get_render_pos(&cursor_config);

                    if term
                        .draw(|f| {
                            let content_height = f.area().height.saturating_sub(status_height);
                            let (mut constraints, prompt_area_idx, popup_area_idx) =
                                if !output_lines.is_empty() {
                                    let output_h = output_lines
                                        .len()
                                        .min(content_height.saturating_sub(prompt_h) as usize);
                                    (
                                        vec![
                                            Constraint::Length(output_h as u16),
                                            Constraint::Length(prompt_h),
                                            Constraint::Min(0),
                                        ],
                                        1usize,
                                        2usize,
                                    )
                                } else {
                                    (
                                        vec![Constraint::Length(prompt_h), Constraint::Min(0)],
                                        0usize,
                                        1usize,
                                    )
                                };
                            let status_area_idx = if status_height > 0 {
                                constraints.push(Constraint::Length(status_height));
                                Some(constraints.len() - 1)
                            } else {
                                None
                            };

                            let chunks = Layout::default()
                                .direction(Direction::Vertical)
                                .constraints(constraints)
                                .split(f.area());

                            let prompt_line = chunks[prompt_area_idx];
                            let popup_area = chunks[popup_area_idx];
                            let multi_line = multi_line_count > 1;
                            click_targets = click::ClickTargets {
                                input: Some(click::InputLayout {
                                    area: prompt_line,
                                    scroll: input_scroll,
                                    header_rows,
                                    gutter: if multi_line { gutter_prefix_width } else { 0 },
                                    prompt_width: if multi_line { 0 } else { left_width },
                                    row_starts: row_starts.clone(),
                                }),
                                ..click::ClickTargets::default()
                            };

                            // Render captured output above the prompt
                            if !output_lines.is_empty() {
                                let output_h = output_lines
                                    .len()
                                    .min(content_height.saturating_sub(prompt_h) as usize);
                                let output_area = chunks[0]; // Output area at top
                                let output_height = output_area.height.min(output_h as u16);
                                let skip =
                                    output_lines.len().saturating_sub(output_height as usize);
                                let display_lines: Vec<String> =
                                    output_lines.iter().skip(skip).cloned().collect();
                                let output_text = display_lines.join("\n");
                                f.render_widget(
                                    Paragraph::new(output_text)
                                        .style(theme.widgets.foreground.to_style()),
                                    Rect::new(
                                        output_area.x,
                                        output_area.y,
                                        output_area.width,
                                        output_height,
                                    ),
                                );
                            }

                            // Render Prompt and Text Line(s)
                            if multi_line_count > 1 {
                                let per_line_spans = split_spans_by_newline(&text_line_spans);
                                let mut text_lines: Vec<Line> =
                                    Vec::with_capacity(prompt_rows as usize);
                                let left_spans = prompt_left.spans.clone();

                                // Row 0 begins at an unknown terminal column,
                                // so the right prompt gets its own row, which
                                // starts at column zero after this row break.
                                text_lines.push(Line::from(left_spans));
                                if let Some(right_prompt) = &right_prompt {
                                    let right_width = right_prompt.width();
                                    let pad = usize::from(size.width).saturating_sub(right_width);
                                    let mut right_spans = Vec::with_capacity(
                                        right_prompt.spans.len() + usize::from(pad > 0),
                                    );
                                    if pad > 0 {
                                        right_spans.push(Span::styled(
                                            " ".repeat(pad),
                                            theme.status.muted.to_style_dim(),
                                        ));
                                    }
                                    right_spans.extend(right_prompt.spans.clone());
                                    text_lines.push(Line::from(right_spans));
                                }

                                // Code rows follow the header and optional right-prompt row.
                                for (line_idx, line_spans) in per_line_spans.iter().enumerate() {
                                    let is_cl = line_idx == cursor_visual_line;
                                    let indicator = if is_cl {
                                        Span::styled("▶ ", theme.widgets.title.to_style_bold())
                                    } else {
                                        Span::raw("  ")
                                    };
                                    let num_str = format!(
                                        "{:>width$}",
                                        line_idx + 1,
                                        width = gutter_num_width
                                    );
                                    let num_span = if is_cl {
                                        Span::styled(num_str, theme.widgets.title.to_style_bold())
                                    } else {
                                        Span::styled(num_str, theme.status.muted.to_style())
                                    };
                                    let sep_span =
                                        Span::styled("│ ", theme.syntax.separator.to_style());

                                    let rows =
                                        wrap_spans(line_spans, &row_starts[line_idx], wrap_width);
                                    for (row_idx, row) in rows.into_iter().enumerate() {
                                        let mut spans: Vec<Span> = if row_idx == 0 {
                                            vec![
                                                indicator.clone(),
                                                num_span.clone(),
                                                sep_span.clone(),
                                            ]
                                        } else {
                                            vec![
                                                Span::raw(" ".repeat(gutter_num_width + 2)),
                                                sep_span.clone(),
                                            ]
                                        };
                                        spans.extend(row);
                                        text_lines.push(Line::from(spans));
                                    }
                                }

                                // Row multi_line_count + 1: Minimalist Transient Footer
                                let branch_pad = " ".repeat(gutter_num_width + 2);
                                let footer_branch = Span::styled(
                                    format!("{}└── ", branch_pad),
                                    theme.status.muted.to_style(),
                                );
                                let coord_span = Span::styled(
                                    format!(
                                        "[Ln {}, Col {}]",
                                        cursor_visual_line + 1,
                                        cursor_col + 1
                                    ),
                                    theme.status.info.to_style(),
                                );
                                let dot_span = Span::styled(" • ", theme.status.muted.to_style());
                                let hint_newline =
                                    Span::styled("⌥⏎ newline", theme.status.muted.to_style());
                                let hint_submit =
                                    Span::styled("⏎ submit", theme.status.muted.to_style());
                                let mut footer_spans =
                                    vec![footer_branch, coord_span, dot_span.clone()];
                                if let Some(hint) = active_hint {
                                    footer_spans.push(Span::styled(
                                        accept::continuation_label(hint),
                                        theme.status.info.to_style_bold(),
                                    ));
                                    footer_spans.push(dot_span.clone());
                                }
                                footer_spans.push(hint_newline);
                                footer_spans.push(dot_span);
                                footer_spans.push(hint_submit);
                                text_lines.push(Line::from(footer_spans));

                                f.render_widget(
                                    Paragraph::new(Text::from(text_lines))
                                        .scroll((input_scroll as u16, 0)),
                                    prompt_line,
                                );
                                // Cursor positioned on the visual line
                                let render_x = animated_cursor.x.min(size.width.saturating_sub(1));
                                let cursor_y = prompt_line.y + target_y;
                                if let Some(cursor_style) =
                                    cursor_state.get_style(true, &cursor_config, &theme)
                                {
                                    let cursor_area = Rect::new(render_x, cursor_y, 1, 1);
                                    f.render_widget(
                                        Block::default().style(cursor_style),
                                        cursor_area,
                                    );
                                }
                                f.set_cursor_position(ratatui::layout::Position::new(
                                    render_x, cursor_y,
                                ));
                            } else {
                                let mut line_spans = left_spans.clone();
                                line_spans.extend(text_line_spans.iter().cloned());
                                let mut text_lines: Vec<Line> =
                                    wrap_spans(&line_spans, &row_starts[0], wrap_width)
                                        .into_iter()
                                        .map(Line::from)
                                        .collect();
                                if let Some(right_prompt) = &right_prompt {
                                    let right_width = right_prompt.width();
                                    let pad = usize::from(size.width).saturating_sub(right_width);
                                    let mut right_spans = Vec::with_capacity(
                                        right_prompt.spans.len() + usize::from(pad > 0),
                                    );
                                    if pad > 0 {
                                        right_spans.push(Span::styled(
                                            " ".repeat(pad),
                                            theme.status.muted.to_style_dim(),
                                        ));
                                    }
                                    right_spans.extend(right_prompt.spans.clone());
                                    text_lines.push(Line::from(right_spans));
                                }
                                f.render_widget(
                                    Paragraph::new(Text::from(text_lines))
                                        .scroll((input_scroll as u16, 0)),
                                    prompt_line,
                                );

                                // Render visual animated cursor overlay
                                let render_x = animated_cursor.x.min(size.width.saturating_sub(1));
                                let cursor_y = prompt_line.y + target_y;
                                if let Some(cursor_style) =
                                    cursor_state.get_style(true, &cursor_config, &theme)
                                {
                                    let cursor_area = Rect::new(render_x, cursor_y, 1, 1);
                                    f.render_widget(
                                        Block::default().style(cursor_style),
                                        cursor_area,
                                    );
                                }
                                // Move the system cursor to match
                                f.set_cursor_position(ratatui::layout::Position::new(
                                    render_x, cursor_y,
                                ));
                            }

                            // Render overlays / popups above the prompt line
                            if modal == Some(Modal::History) {
                                let hist_area = popup_area;
                                let hist_block = Block::default()
                                    .borders(Borders::ALL)
                                    .border_type(BorderType::Rounded)
                                    .title(Span::styled(
                                        format!(
                                            " Fuzzy History: {} ({}) ",
                                            history_mgr.query,
                                            history_mgr.filter_mode.name()
                                        ),
                                        theme.status.info.to_style_bold(),
                                    ));

                                let hist_scroll_offset = history_mgr.scroll_offset; // B8: pre-computed
                                click_targets.history = Some((hist_area, hist_scroll_offset));
                                let hist_selected_idx = history_mgr.selected_idx;
                                let max_h = hist_area.height.saturating_sub(2) as usize;
                                let items: Vec<ListItem> = if history_mgr.view()
                                    == HistoryView::Aborted
                                {
                                    let reversed_cmds: Vec<&String> =
                                        history_mgr.aborted_commands.iter().rev().collect();

                                    reversed_cmds
                                        .iter()
                                        .skip(hist_scroll_offset)
                                        .take(max_h)
                                        .enumerate()
                                        .map(|(i, &cmd)| {
                                            let idx = hist_scroll_offset + i;
                                            let style = if idx == hist_selected_idx {
                                                Style::default()
                                                    .fg(theme
                                                        .widgets
                                                        .item_selected_fg
                                                        .to_ratatui_color())
                                                    .bg(theme
                                                        .widgets
                                                        .item_selected_bg
                                                        .to_ratatui_color())
                                                    .add_modifier(Modifier::BOLD)
                                            } else {
                                                theme.widgets.foreground.to_style()
                                            };
                                            ListItem::new(Line::from(vec![
                                                Span::styled(
                                                    " ~> ",
                                                    theme.syntax.variable.to_style(),
                                                ),
                                                Span::styled(cmd.clone(), style),
                                            ]))
                                        })
                                        .collect()
                                } else {
                                    history_mgr
                                        .results
                                        .iter()
                                        .skip(hist_scroll_offset)
                                        .take(max_h)
                                        .enumerate()
                                        .map(|(i, entry)| {
                                            let idx = hist_scroll_offset + i;
                                            let status_icon = if entry.exit_code == Some(0) {
                                                Span::styled(" [ok] ", theme.status.ok.to_style())
                                            } else {
                                                Span::styled(" [!] ", theme.status.error.to_style())
                                            };
                                            let style = if idx == hist_selected_idx {
                                                Style::default()
                                                    .fg(theme
                                                        .widgets
                                                        .item_selected_fg
                                                        .to_ratatui_color())
                                                    .bg(theme
                                                        .widgets
                                                        .item_selected_bg
                                                        .to_ratatui_color())
                                                    .add_modifier(Modifier::BOLD)
                                            } else {
                                                theme.widgets.foreground.to_style()
                                            };
                                            ListItem::new(Line::from(vec![
                                                status_icon,
                                                Span::styled(entry.command.clone(), style),
                                                Span::styled(
                                                    format!(" ({})", entry.cwd),
                                                    theme.status.muted.to_style(),
                                                ),
                                            ]))
                                        })
                                        .collect()
                                };

                                let items = if items.is_empty() {
                                    let msg = if history_mgr.query.is_empty() {
                                        "  No history entries yet".to_string()
                                    } else {
                                        format!("  No commands matching \"{}\"", history_mgr.query)
                                    };
                                    vec![ListItem::new(Line::from(Span::styled(
                                        msg,
                                        theme.status.muted.to_style(),
                                    )))]
                                } else {
                                    items
                                };

                                let list_widget = List::new(items).block(hist_block);
                                f.render_widget(list_widget, hist_area);
                            } else if modal == Some(Modal::Agent) {
                                let agent_area = popup_area;
                                let agent_block = Block::default()
                                    .borders(Borders::ALL)
                                    .border_type(BorderType::Rounded)
                                    .title(Span::styled(
                                        " fsh-ai Agent Mode ",
                                        theme.syntax.keyword.to_style_bold(),
                                    ));

                                let content = match agent_state.phase() {
                                    AgentPhase::Loading(_) => vec![
                                        Line::from("  Translating request into fsh command..."),
                                        Line::from("  Please wait while the AI provider responds."),
                                    ],
                                    AgentPhase::Failed(err) => vec![
                                        Line::from(vec![
                                            Span::styled(
                                                "  Error: ",
                                                theme.status.error.to_style(),
                                            ),
                                            Span::raw(err),
                                        ]),
                                        Line::from(
                                            "  Press Esc to return, Alt+Enter to try again.",
                                        ),
                                    ],
                                    AgentPhase::Ready(cmd) => vec![
                                        Line::from(format!("  Query: {}", agent_state.prompt)),
                                        Line::from(vec![
                                            Span::styled(
                                                "  Generated: ",
                                                theme.status.ok.to_style(),
                                            ),
                                            Span::styled(
                                                cmd.as_str(),
                                                theme.widgets.title.to_style_bold(),
                                            ),
                                        ]),
                                        Line::from("  Press Enter to edit/run, Esc to exit."),
                                    ],
                                    AgentPhase::Idle => {
                                        vec![Line::from(format!("  Query: {}", agent_state.prompt))]
                                    }
                                };

                                f.render_widget(
                                    Paragraph::new(content).block(agent_block),
                                    agent_area,
                                );
                            } else if modal.is_none() && comp_mgr.is_visible() {
                                let total_items = comp_mgr.suggestions.len();
                                let max_w = size.width.saturating_sub(2);

                                let is_grid = matches!(
                                    comp_mgr.session.as_ref().map(|s| s.layout),
                                    Some(crate::ftui::completions::CompletionLayout::Grid { .. })
                                );

                                let popup_w = if is_grid {
                                    if size.width >= 120 {
                                        ((size.width as f64 * 0.90) as u16)
                                            .clamp(70, 140)
                                            .min(max_w)
                                    } else if size.width >= 70 {
                                        ((size.width as f64 * 0.92) as u16)
                                            .clamp(50, 100)
                                            .min(max_w)
                                    } else {
                                        max_w
                                    }
                                } else if size.width >= 100 {
                                    ((size.width as f64 * 0.65) as u16).clamp(55, 80).min(max_w)
                                } else if size.width >= 60 {
                                    ((size.width as f64 * 0.75) as u16).clamp(45, 65).min(max_w)
                                } else {
                                    max_w
                                };

                                let popup_x = (prompt_line.x + render_x)
                                    .clamp(f.area().x, f.area().right().saturating_sub(popup_w));

                                let needed_rows = comp_mgr
                                    .session
                                    .as_ref()
                                    .map(|s| s.display_rows.len())
                                    .unwrap_or(comp_mgr.suggestions.len());
                                let chrome_lines = 4u16; // 2 for borders, 2 for footer divider + content
                                let needed_h = (needed_rows as u16).saturating_add(chrome_lines);

                                let comp_h = needed_h.min(popup_area.height);
                                let popup_y = popup_area.y;

                                let comp_area = Rect::new(popup_x, popup_y, popup_w, comp_h)
                                    .intersection(f.area());

                                if comp_area.height >= 3 && comp_area.width >= 10 {
                                    f.render_widget(Clear, comp_area);

                                    let has_footer = comp_area.height >= 6;
                                    let visible_rows = if has_footer {
                                        comp_area.height.saturating_sub(4)
                                    } else {
                                        comp_area.height.saturating_sub(2)
                                    }
                                    .max(1)
                                        as usize;

                                    let selected_row = comp_mgr
                                        .session
                                        .as_ref()
                                        .map(|s| s.selected_row_index())
                                        .unwrap_or(comp_mgr.selected_idx);
                                    if selected_row >= comp_mgr.scroll_offset + visible_rows {
                                        comp_mgr.scroll_offset = selected_row
                                            .saturating_sub(visible_rows)
                                            .saturating_add(1);
                                    } else if selected_row < comp_mgr.scroll_offset {
                                        comp_mgr.scroll_offset = selected_row;
                                    }
                                    click_targets.completions =
                                        Some((comp_area, comp_mgr.scroll_offset));

                                    // Stale-while-revalidate: while a context change
                                    // recomputes in the background, keep showing
                                    // cached suggestions with a loading title.
                                    // Only show the placeholder when there is
                                    // nothing cached to display.
                                    let (list_items, total_display) = if comp_mgr.is_loading()
                                        && comp_mgr.suggestions.is_empty()
                                    {
                                        (
                                            vec![ListItem::new(Line::from(Span::styled(
                                                "Loading completions…",
                                                theme.status.muted.to_style_dim(),
                                            )))],
                                            1,
                                        )
                                    } else {
                                        comp_mgr.render_popup(popup_w, visible_rows)
                                    };

                                    let is_files = comp_mgr.is_all_files_or_dirs();
                                    let header_label =
                                        if is_files { "Files" } else { "Completions" };
                                    let title_text = if comp_mgr.is_loading() {
                                        " Loading completions… ".to_string()
                                    } else {
                                        format!(
                                            " {} ({}/{}) ",
                                            header_label,
                                            comp_mgr.selected_idx + 1,
                                            total_items,
                                        )
                                    };

                                    let mut comp_block = Block::default()
                                        .borders(Borders::ALL)
                                        .border_type(BorderType::Rounded)
                                        .border_style(theme.status.muted.to_style_dim())
                                        .title(Span::styled(
                                            title_text,
                                            theme.status.muted.to_style_bold(),
                                        ))
                                        .title_alignment(ratatui::layout::Alignment::Left);

                                    if !has_footer {
                                        let hints = if is_grid {
                                            " ↑↓←→ Tab ↵ "
                                        } else {
                                            " ↑↓ Tab ↵ "
                                        };
                                        comp_block = comp_block.title_bottom(Span::styled(
                                            hints,
                                            theme.status.muted.to_style_dim(),
                                        ));
                                    }

                                    f.render_widget(comp_block, comp_area);

                                    let items_area = Rect::new(
                                        comp_area.x + 1,
                                        comp_area.y + 1,
                                        comp_area.width.saturating_sub(2),
                                        visible_rows as u16,
                                    );

                                    if total_display > visible_rows {
                                        let inner_list_area = Rect::new(
                                            items_area.x,
                                            items_area.y,
                                            items_area.width.saturating_sub(1),
                                            items_area.height,
                                        );
                                        let scroll_area = Rect::new(
                                            items_area.x + items_area.width.saturating_sub(1),
                                            items_area.y,
                                            1,
                                            items_area.height,
                                        );
                                        let mut scrollbar_state =
                                            ScrollbarState::new(total_display)
                                                .position(selected_row);
                                        f.render_widget(List::new(list_items), inner_list_area);
                                        f.render_stateful_widget(
                                            Scrollbar::default()
                                                .orientation(ScrollbarOrientation::VerticalRight)
                                                .begin_symbol(None)
                                                .end_symbol(None)
                                                .track_symbol(Some("│"))
                                                .thumb_symbol("┃")
                                                .style(theme.status.muted.to_style_dim())
                                                .thumb_style(
                                                    theme.widgets.foreground.to_style_bold(),
                                                ),
                                            scroll_area,
                                            &mut scrollbar_state,
                                        );
                                    } else {
                                        f.render_widget(List::new(list_items), items_area);
                                    }

                                    if has_footer {
                                        let divider_y = comp_area.y + 1 + visible_rows as u16;
                                        let footer_y = divider_y + 1;

                                        let divider_w = comp_area.width.saturating_sub(2) as usize;
                                        let divider_str = format!("├{}┤", "─".repeat(divider_w));
                                        let divider_rect =
                                            Rect::new(comp_area.x, divider_y, comp_area.width, 1);
                                        f.render_widget(
                                            Paragraph::new(divider_str)
                                                .style(theme.status.muted.to_style_dim()),
                                            divider_rect,
                                        );

                                        let mut footer_left = String::new();
                                        if let Some(s) = comp_mgr.get_selected_suggestion() {
                                            let category = crate::ftui::completions::categorize(s);
                                            if matches!(
                                            category,
                                            crate::ftui::completions::CompletionCategory::Directory
                                                | crate::ftui::completions::CompletionCategory::File
                                        ) {
                                                footer_left = comp_mgr
                                                    .selected_path_detail()
                                                    .unwrap_or(&s.value)
                                                    .to_string();
                                            } else if let Some(topic) =
                                                fshell_builtins::help::find_topic(&s.value)
                                            {
                                                if !topic.syntax.is_empty() {
                                                    footer_left = topic.syntax.to_string();
                                                } else {
                                                    footer_left = topic.summary.to_string();
                                                }
                                            } else if let Some(desc) = &s.description {
                                                if !desc.is_empty()
                                                    && desc != "Directory"
                                                    && desc != "File"
                                                {
                                                    footer_left = format!("{} — {}", s.value, desc);
                                                } else {
                                                    footer_left = s.value.clone();
                                                }
                                            } else {
                                                footer_left = s.value.clone();
                                            }
                                        }

                                        let key_hints = if is_grid {
                                            if popup_w >= 65 {
                                                "↑↓←→ select  Tab next  ↵ use"
                                            } else if popup_w >= 45 {
                                                "↑↓←→ Tab ↵"
                                            } else {
                                                ""
                                            }
                                        } else if popup_w >= 65 {
                                            "↑↓ select  Tab next  ↵ use"
                                        } else if popup_w >= 45 {
                                            "↑↓ Tab ↵"
                                        } else {
                                            ""
                                        };

                                        let inner_w = comp_area.width.saturating_sub(2) as usize;
                                        let hints_w = UnicodeWidthStr::width(key_hints);
                                        let max_left_w = inner_w.saturating_sub(hints_w + 3);
                                        let display_left =
                                            if UnicodeWidthStr::width(footer_left.as_str())
                                                > max_left_w
                                            {
                                                crate::ftui::completions::truncate_by_width(
                                                    &footer_left,
                                                    max_left_w,
                                                )
                                            } else {
                                                footer_left
                                            };
                                        let pad_needed = inner_w.saturating_sub(
                                            UnicodeWidthStr::width(display_left.as_str()) + hints_w,
                                        );

                                        let mut footer_spans = vec![Span::styled(
                                            display_left,
                                            theme.widgets.foreground.to_style(),
                                        )];
                                        if pad_needed > 0 {
                                            footer_spans.push(Span::raw(" ".repeat(pad_needed)));
                                        }
                                        if !key_hints.is_empty() {
                                            footer_spans.push(Span::styled(
                                                key_hints,
                                                theme.status.muted.to_style_dim(),
                                            ));
                                        }

                                        let footer_rect = Rect::new(
                                            comp_area.x + 1,
                                            footer_y,
                                            comp_area.width.saturating_sub(2),
                                            1,
                                        );
                                        f.render_widget(
                                            Paragraph::new(Line::from(footer_spans)),
                                            footer_rect,
                                        );
                                    }
                                }
                            } else if comp_mgr.is_visible() {
                                let empty_msg = Span::styled(
                                    "  No completions match",
                                    theme.status.muted.to_style(),
                                );
                                let empty_block = Block::default()
                                    .borders(Borders::ALL)
                                    .border_type(BorderType::Rounded)
                                    .border_style(theme.status.muted.to_style());
                                f.render_widget(
                                    Paragraph::new(Line::from(empty_msg)).block(empty_block),
                                    popup_area,
                                );
                            } else if modal == Some(Modal::WidgetExplorer) {
                                let exp_area = popup_area;
                                let title_str = if widget_explorer.query.is_empty() {
                                    " [Keybindings & Widget Palette] ".to_string()
                                } else {
                                    format!(
                                        " [Keybindings & Widget Palette: {}] ",
                                        widget_explorer.query
                                    )
                                };
                                let exp_block = Block::default()
                                    .borders(Borders::ALL)
                                    .border_type(BorderType::Rounded)
                                    .border_style(theme.status.info.to_style())
                                    .title(Span::styled(
                                        title_str,
                                        theme.status.info.to_style_bold(),
                                    ));

                                let max_h = exp_area.height.saturating_sub(3) as usize;
                                let header = Row::new(vec![
                                    Cell::from("Category")
                                        .style(theme.widgets.title.to_style_bold()),
                                    Cell::from("Widget Name")
                                        .style(theme.widgets.title.to_style_bold()),
                                    Cell::from("Bound Key")
                                        .style(theme.widgets.title.to_style_bold()),
                                    Cell::from("Description")
                                        .style(theme.widgets.title.to_style_bold()),
                                ]);

                                let scroll_offset = widget_explorer.scroll_offset;
                                let selected_idx = widget_explorer.selected_idx;

                                let rows: Vec<Row> = widget_explorer
                                    .items
                                    .iter()
                                    .skip(scroll_offset)
                                    .take(max_h)
                                    .enumerate()
                                    .map(|(i, item)| {
                                        let idx = scroll_offset + i;
                                        let style = if idx == selected_idx {
                                            Style::default()
                                                .fg(theme
                                                    .widgets
                                                    .item_selected_fg
                                                    .to_ratatui_color())
                                                .bg(theme
                                                    .widgets
                                                    .item_selected_bg
                                                    .to_ratatui_color())
                                                .add_modifier(Modifier::BOLD)
                                        } else {
                                            theme.widgets.foreground.to_style()
                                        };

                                        Row::new(vec![
                                            Cell::from(format!("[{}]", item.category))
                                                .style(theme.status.muted.to_style()),
                                            Cell::from(item.name)
                                                .style(theme.status.info.to_style()),
                                            Cell::from(item.bound_chord.clone())
                                                .style(theme.status.ok.to_style()),
                                            Cell::from(item.description)
                                                .style(theme.widgets.foreground.to_style()),
                                        ])
                                        .style(style)
                                    })
                                    .collect();

                                let table = Table::new(
                                    rows,
                                    [
                                        Constraint::Length(18),
                                        Constraint::Length(28),
                                        Constraint::Length(22),
                                        Constraint::Percentage(40),
                                    ],
                                )
                                .header(header)
                                .block(exp_block);

                                f.render_widget(table, exp_area);
                            } else if help_visible {
                                // Render F1 Help Tooltip
                                let cmd_name =
                                    get_command_for_cursor(&display_text, text_buf.cursor());
                                if let Some(topic) = fshell_builtins::help::find_topic(&cmd_name) {
                                    let help_area = popup_area;
                                    let help_block = Block::default()
                                        .borders(Borders::ALL)
                                        .border_type(BorderType::Rounded)
                                        .border_style(theme.status.ok.to_style())
                                        .title(Span::styled(
                                            format!(" Help: {} ", topic.name),
                                            theme.status.ok.to_style_bold(),
                                        ));

                                    let mut lines = Vec::new();
                                    // Line 1: Summary
                                    lines.push(Line::from(vec![
                                        Span::styled(topic.name, theme.status.info.to_style_bold()),
                                        Span::raw(" - "),
                                        Span::styled(
                                            topic.summary,
                                            theme.widgets.foreground.to_style(),
                                        ),
                                    ]));
                                    // Line 2: Syntax
                                    lines.push(Line::from(vec![
                                        Span::styled("Syntax: ", theme.widgets.title.to_style()),
                                        Span::styled(
                                            topic.syntax,
                                            theme.widgets.foreground.to_style(),
                                        ),
                                    ]));
                                    // Line 3: Examples/Flags
                                    if let Some(ex) = topic.examples.first() {
                                        lines.push(Line::from(vec![
                                            Span::styled(
                                                "Example: ",
                                                theme.widgets.title.to_style(),
                                            ),
                                            Span::styled(ex.input, theme.status.info.to_style()),
                                            Span::raw(" ("),
                                            Span::styled(
                                                ex.explanation,
                                                theme.status.muted.to_style(),
                                            ),
                                            Span::raw(")"),
                                        ]));
                                    } else if let Some(flag) = topic.flags.first() {
                                        lines.push(Line::from(vec![
                                            Span::styled("Flag: ", theme.widgets.title.to_style()),
                                            Span::styled(flag.flag, theme.status.info.to_style()),
                                            Span::raw(" - "),
                                            Span::styled(
                                                flag.desc,
                                                theme.widgets.foreground.to_style(),
                                            ),
                                        ]));
                                    } else {
                                        lines.push(Line::from(vec![Span::styled(
                                            topic.description,
                                            theme.status.muted.to_style(),
                                        )]));
                                    }

                                    let list = List::new(
                                        lines.into_iter().map(ListItem::new).collect::<Vec<_>>(),
                                    )
                                    .block(help_block);
                                    f.render_widget(list, help_area);
                                } else {
                                    // Render a fallback box
                                    let help_area = popup_area;
                                    let help_block = Block::default()
                                        .borders(Borders::ALL)
                                        .border_type(BorderType::Rounded)
                                        .border_style(theme.status.muted.to_style())
                                        .title(Span::styled(
                                            " Help Tooltip ",
                                            theme.status.muted.to_style(),
                                        ));
                                    let fallback_text = if cmd_name.is_empty() {
                                        "No command under cursor".to_string()
                                    } else {
                                        format!("No help topic found for command: '{}'", cmd_name)
                                    };
                                    let paragraph = Paragraph::new(fallback_text)
                                        .style(theme.status.muted.to_style())
                                        .block(help_block);
                                    f.render_widget(paragraph, help_area);
                                }
                            } else {
                                // Clear the reserved popup area so stale content from
                                // dismissed completions/help doesn't linger on screen.
                                // The inline backend owns and repaints complete rows.
                                f.render_widget(Clear, popup_area);
                                if let Some(line) = &problem_line {
                                    f.render_widget(Paragraph::new(line.clone()), popup_area);
                                }
                            }

                            if let Some(status_area_idx) = status_area_idx
                                && let Some(status_area) = chunks.get(status_area_idx)
                            {
                                f.render_widget(
                                    StatusBarWidget {
                                        status_bar: &status_bar,
                                        theme: &theme,
                                    },
                                    *status_area,
                                );
                            }
                        })
                        .is_err()
                    {
                        log_repl_exit("Terminal::draw", &"backend draw failed");
                        break 'repl_loop;
                    }
                    if let Some(span) = first_prompt_span.take() {
                        span.finish(fshell_engine::trace::SpanOutcome::Ok);
                    }
                }

                if let Some(span) = frame_span {
                    span.finish(fshell_engine::trace::SpanOutcome::Ok);
                }
                redraw = false;
            }

            if accept_after_redraw && terminal.is_some() {
                accept_after_redraw = false;
                match accept::accept_line(&mut text_buf, &mut in_continuation) {
                    accept::AcceptOutcome::Execute(command) => {
                        continuation_hint = None;
                        command_to_execute = Some(command);
                        break 'input_loop;
                    }
                    accept::AcceptOutcome::Continue { hint } => continuation_hint = Some(hint),
                    accept::AcceptOutcome::ClearContinuation
                    | accept::AcceptOutcome::EmptySubmit => {}
                }
                redraw = true;
                continue;
            }

            // Deadline-based scheduling lives in the render scheduler: wake
            // exactly when the next dynamic source needs it (spinner 80ms,
            // busy widgets 50ms, clock on second boundary), otherwise slow
            // idle poll. `update()` diffing above keeps idle wakeups silent
            // (zero bytes).
            let external_busy = agent_state.is_loading()
                || history_mgr.is_searching()
                || comp_mgr.is_loading()
                || (comp_mgr.is_visible()
                    && comp_mgr
                        .suggestions
                        .iter()
                        .any(|s| s.description.as_ref().is_some_and(|d| d.contains('\t'))));
            let mut poll_timeout =
                render_scheduler.poll_timeout(&prompt_mgr, status_bar.visible, external_busy);
            if resize_pending {
                poll_timeout = poll_timeout.min(
                    (last_resize + RESIZE_DEBOUNCE)
                        .saturating_duration_since(std::time::Instant::now()),
                );
            }

            // Also try idle-based auto-commit for undo granularity (Bug 6.2)
            text_buf.try_idle_commit();

            if input_iter <= 5 || input_iter.is_multiple_of(200) {
                cpu_dbg!(
                    "poll: external_busy={} timeout={:?} iter={}",
                    external_busy,
                    poll_timeout,
                    input_iter
                );
            }

            // Poll only while the REPL is waiting for input. Keeping a
            // background reader alive during command handoff and cursor-position
            // queries can steal terminal bytes from those exclusive readers.
            let polled = match poll_terminal_event(event_source.clone(), poll_timeout).await {
                Ok(InputPoll::Event(event)) => Some(event),
                Ok(InputPoll::Timeout) => None,
                Ok(InputPoll::Closed) => {
                    cpu_dbg!("terminal input closed — breaking repl_loop");
                    break 'repl_loop;
                }
                Err(error) => {
                    cpu_dbg!("terminal input returned error: {:?}", error);
                    break 'repl_loop;
                }
            };

            if history_mgr.receive_results() {
                redraw = true;
            }

            if resize_pending && last_resize.elapsed() >= RESIZE_DEBOUNCE {
                resize_pending = false;
                last_resize = std::time::Instant::now();
                redraw = true;
                resized = true;
            }

            if polled.is_none() {
                #[cfg(unix)]
                if raw::SignalGuard::hup_received() {
                    cpu_dbg!("GOT_SIGHUP (in !polled path) — breaking repl_loop");
                    break 'repl_loop;
                }
            }

            if let Some(event) = polled {
                #[cfg(unix)]
                if raw::SignalGuard::hup_received() {
                    cpu_dbg!("GOT_SIGHUP before event::read — breaking repl_loop");
                    break 'repl_loop;
                }

                if env.job_control.cancellation.load(Ordering::Relaxed) {
                    cpu_dbg!("cancellation flag set before event::read — breaking repl_loop");
                    break 'repl_loop;
                }

                // A burst of resizes redraws at its first and its last: the
                // stream-relative surface must be reanchored at the final width.
                if let InputEvent::Resize { .. } = event {
                    if last_resize.elapsed() > RESIZE_DEBOUNCE {
                        redraw = true;
                        resized = true;
                        last_resize = std::time::Instant::now();
                        resize_pending = false;
                    } else {
                        resize_pending = true;
                    }
                    continue;
                }

                // Mouse reporting stays off: these are the clicks a terminal
                // reports on the marked prompt (`ansi::PROMPT_START`).
                if let InputEvent::Mouse(mouse) = event {
                    if mouse.action != MouseAction::Down(MouseButton::Left) {
                        continue;
                    }
                    let Some(cell) = terminal.as_mut().and_then(|surface| {
                        surface
                            .backend_mut()
                            .relative_cell_at(mouse.column, mouse.row)
                            .ok()
                            .flatten()
                    }) else {
                        continue;
                    };
                    match click_targets.hit(cell) {
                        Some(click::Click::Input { line, column }) if modal.is_none() => {
                            text_buf.clear_selection();
                            text_buf.set_cursor(text_buf.char_index_at_line_column(line, column));
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        Some(click::Click::Completion { area, scroll, at }) => {
                            if !comp_mgr.is_loading()
                                && let Some(index) =
                                    comp_mgr.suggestion_index_at(area, scroll, at.x, at.y)
                                && let Some(suggestion) = comp_mgr.suggestions.get(index).cloned()
                            {
                                let line = text_buf.text().clone();
                                apply_completion(&mut text_buf, &line, &suggestion);
                                comp_mgr
                                    .refresh_after_completion(&text_buf.text(), text_buf.cursor());
                                redraw = true;
                            }
                        }
                        Some(click::Click::History(index)) => {
                            history_mgr.selected_idx = index;
                            if let Some(command) = history_mgr.get_selected() {
                                text_buf.replace_content(&command);
                                history_mgr.reset();
                                modal = None;
                                redraw = true;
                            }
                        }
                        Some(click::Click::Input { .. }) | None => {}
                    }
                    continue;
                }

                if let InputEvent::Paste(pasted_text) = event {
                    history_index = None;
                    // Bug 8.1: Delete active selection before inserting paste
                    if text_buf.has_selection() {
                        text_buf.delete_selection();
                    }
                    text_buf.insert_str(&pasted_text);
                    comp_mgr.update_from_buffer(&text_buf, false);
                    redraw = true;
                    continue;
                }

                if let InputEvent::Key(key) = event {
                    if key.action == KeyAction::Release {
                        continue;
                    }
                    if modal == Some(Modal::History) {
                        let close = match key.key {
                            Key::Escape => true,
                            // Bug 1.2: Ctrl+C in history overlays = exit
                            Key::Character('c') if key.modifiers.contains(Modifiers::CONTROL) => {
                                true
                            }
                            Key::Function(1) => {
                                help_visible = !help_visible;
                                true
                            }
                            Key::Enter => {
                                if let Some(cmd) = history_mgr.get_selected() {
                                    text_buf.replace_content(&cmd);
                                }
                                true
                            }
                            _ => false,
                        };
                        if close {
                            history_mgr.reset();
                            modal = None;
                            redraw = true;
                            continue;
                        }
                        match key.key {
                            Key::Up => {
                                history_mgr.select_prev();
                                let max_h = current_viewport_height.saturating_sub(3) as usize;
                                history_mgr.adjust_scroll(max_h);
                                redraw = true;
                            }
                            Key::Down => {
                                history_mgr.select_next();
                                let max_h = current_viewport_height.saturating_sub(3) as usize;
                                history_mgr.adjust_scroll(max_h);
                                redraw = true;
                            }
                            Key::PageUp => {
                                let max_h = current_viewport_height.saturating_sub(3) as usize;
                                for _ in 0..max_h {
                                    history_mgr.select_prev();
                                }
                                history_mgr.adjust_scroll(max_h);
                                redraw = true;
                            }
                            Key::PageDown => {
                                let max_h = current_viewport_height.saturating_sub(3) as usize;
                                for _ in 0..max_h {
                                    history_mgr.select_next();
                                }
                                history_mgr.adjust_scroll(max_h);
                                redraw = true;
                            }
                            Key::Character('r') if key.modifiers.contains(Modifiers::CONTROL) => {
                                // Bug 1.5: Ctrl+R cycles to next result (pressing same key that
                                // opened the overlay should navigate, not change filter scope).
                                history_mgr.select_next();
                                let max_h = current_viewport_height.saturating_sub(3) as usize;
                                history_mgr.adjust_scroll(max_h);
                                redraw = true;
                            }
                            Key::Function(2) => {
                                // F2 toggles filter mode (was Ctrl+R, Bug 1.5)
                                history_mgr.filter_mode = history_mgr.filter_mode.next();
                                history_mgr.update_results(&current_dir, &hostname, &session_id);
                                redraw = true;
                            }
                            Key::Backspace => {
                                history_mgr.query.pop();
                                history_mgr.selected_idx = 0;
                                history_mgr.update_results(&current_dir, &hostname, &session_id);
                                redraw = true;
                            }
                            Key::Character('d') if key.modifiers.contains(Modifiers::CONTROL) => {
                                history_mgr.delete_selected();
                                history_mgr.update_results(&current_dir, &hostname, &session_id);
                                redraw = true;
                            }
                            Key::Character(c) => {
                                history_mgr.query.push(c);
                                history_mgr.selected_idx = 0;
                                history_mgr.update_results(&current_dir, &hostname, &session_id);
                                redraw = true;
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if modal == Some(Modal::Agent) {
                        match key.key {
                            Key::Escape => {
                                agent_state.reset();
                                modal = None;
                                redraw = true;
                            }
                            Key::Character('c') if key.modifiers.contains(Modifiers::CONTROL) => {
                                // Bug 1.2: Ctrl+C in agent overlay = exit
                                agent_state.reset();
                                modal = None;
                                redraw = true;
                            }
                            Key::Enter => {
                                match agent_state.phase() {
                                    AgentPhase::Loading(_) => {}
                                    AgentPhase::Ready(_) => modal = None,
                                    AgentPhase::Idle | AgentPhase::Failed(_) => {
                                        let prompt_str = agent_state.prompt.clone();
                                        agent_state.trigger_query(&prompt_str, &env);
                                    }
                                }
                                redraw = true;
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if modal == Some(Modal::WidgetExplorer) {
                        match key.key {
                            Key::Escape | Key::Function(1) => {
                                widget_explorer.close();
                                modal = None;
                                redraw = true;
                            }
                            Key::Character('c') if key.modifiers.contains(Modifiers::CONTROL) => {
                                widget_explorer.close();
                                modal = None;
                                redraw = true;
                            }
                            Key::Up => {
                                widget_explorer.select_prev();
                                if widget_explorer.selected_idx < widget_explorer.scroll_offset {
                                    widget_explorer.scroll_offset = widget_explorer.selected_idx;
                                }
                                redraw = true;
                            }
                            Key::Down => {
                                widget_explorer.select_next();
                                let max_h =
                                    current_viewport_height.saturating_sub(5).max(1) as usize;
                                if widget_explorer.selected_idx
                                    >= widget_explorer.scroll_offset + max_h
                                {
                                    widget_explorer.scroll_offset =
                                        widget_explorer.selected_idx + 1 - max_h;
                                }
                                redraw = true;
                            }
                            Key::PageUp => {
                                let page_size =
                                    current_viewport_height.saturating_sub(5).max(1) as usize;
                                widget_explorer.page_up(page_size);
                                widget_explorer.scroll_offset =
                                    widget_explorer.scroll_offset.saturating_sub(page_size);
                                redraw = true;
                            }
                            Key::PageDown => {
                                let page_size =
                                    current_viewport_height.saturating_sub(5).max(1) as usize;
                                widget_explorer.page_down(page_size);
                                if widget_explorer.selected_idx
                                    >= widget_explorer.scroll_offset + page_size
                                {
                                    widget_explorer.scroll_offset =
                                        widget_explorer.selected_idx + 1 - page_size;
                                }
                                redraw = true;
                            }
                            Key::Enter => {
                                if let Some(target_widget) = widget_explorer.get_selected_widget() {
                                    let target = target_widget.to_string();
                                    widget_explorer.close();
                                    modal = None;
                                    let mut mode = env.keybindings.read().active_mode;
                                    let mut last_kill = None;
                                    let analysis = current_analysis(&cached_analysis, &text_buf);
                                    let mut ctx = widgets::WidgetContext {
                                        text_buf: &mut text_buf,
                                        env: &env,
                                        keymap_mode: &mut mode,
                                        history_mgr: &mut history_mgr,
                                        comp_mgr: &mut comp_mgr,
                                        widget_explorer: &mut widget_explorer,
                                        current_dir: &current_dir,
                                        hostname: &hostname,
                                        session_id: &session_id,
                                        help_visible: &mut help_visible,
                                        modal: &mut modal,
                                        last_kill: &mut last_kill,
                                        current_hint: &current_hint,
                                        history_index: &mut history_index,
                                        filtered_history: &mut filtered_history,
                                        temp_input: &mut temp_input,
                                        analysis: analysis.as_deref(),
                                    };
                                    match widgets::execute_widget(&target, &mut ctx) {
                                        widgets::WidgetAction::AcceptLine => {
                                            text_buf.commit_transaction();
                                            let command_line = text_buf.text();
                                            let trimmed = command_line.trim().to_string();
                                            if !trimmed.is_empty() {
                                                command_to_execute = Some(trimmed);
                                                break 'input_loop;
                                            }
                                        }
                                        widgets::WidgetAction::OpenHistoryExplorer => {
                                            match open_history_explorer(
                                                &mut terminal,
                                                &env,
                                                &current_dir,
                                                &hostname,
                                                &session_id,
                                            ) {
                                                history_explorer::TuiResult::Execute(command) => {
                                                    text_buf.replace_content(&command);
                                                    accept_after_redraw = true;
                                                }
                                                history_explorer::TuiResult::Edit(command) => {
                                                    text_buf.replace_content(&command);
                                                }
                                                history_explorer::TuiResult::Cancel => {}
                                            }
                                        }
                                        _ => {}
                                    }
                                } else {
                                    widget_explorer.close();
                                    modal = None;
                                }
                                redraw = true;
                            }
                            Key::Backspace => {
                                widget_explorer.query.pop();
                                widget_explorer.update_filter(&env);
                                redraw = true;
                            }
                            Key::Character(c)
                                if !key.modifiers.contains(Modifiers::CONTROL)
                                    && !key.modifiers.contains(Modifiers::ALT) =>
                            {
                                widget_explorer.query.push(c);
                                widget_explorer.update_filter(&env);
                                redraw = true;
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if comp_mgr.is_visible() {
                        let is_grid = matches!(
                            comp_mgr.session.as_ref().map(|s| s.layout),
                            Some(crate::ftui::completions::CompletionLayout::Grid { .. })
                        );

                        match key.key {
                            Key::Escape => {
                                comp_mgr.clear();
                                help_visible = false;
                                history_index = None;
                                redraw = true;
                                continue;
                            }
                            Key::Function(1) => {
                                comp_mgr.clear();
                                help_visible = !help_visible;
                                redraw = true;
                                continue;
                            }
                            Key::Tab => {
                                if !comp_mgr.is_loading() {
                                    comp_mgr.select_next();
                                    comp_mgr.refresh_files_if_stale(&text_buf);
                                }
                                redraw = true;
                                continue;
                            }
                            Key::BackTab => {
                                comp_mgr.select_prev();
                                redraw = true;
                                continue;
                            }
                            Key::Down => {
                                if is_grid {
                                    comp_mgr.select_down();
                                } else {
                                    comp_mgr.select_next();
                                }
                                redraw = true;
                                continue;
                            }
                            Key::Up => {
                                if is_grid {
                                    comp_mgr.select_up();
                                } else {
                                    comp_mgr.select_prev();
                                }
                                redraw = true;
                                continue;
                            }
                            Key::PageDown => {
                                let page_size =
                                    (current_viewport_height.saturating_sub(4)).max(1) as usize;
                                comp_mgr.page_down(page_size);
                                redraw = true;
                                continue;
                            }
                            Key::PageUp => {
                                let page_size =
                                    (current_viewport_height.saturating_sub(4)).max(1) as usize;
                                comp_mgr.page_up(page_size);
                                redraw = true;
                                continue;
                            }
                            Key::Right => {
                                if is_grid {
                                    comp_mgr.select_right();
                                    redraw = true;
                                    continue;
                                } else if text_buf.cursor() == text_buf.len() {
                                    if let Some(s) = comp_mgr.get_selected_suggestion().cloned() {
                                        let line = text_buf.text().clone();
                                        apply_completion(&mut text_buf, &line, &s);
                                    }
                                    comp_mgr.refresh_after_completion(
                                        &text_buf.text(),
                                        text_buf.cursor(),
                                    );
                                } else {
                                    text_buf.move_right();
                                    comp_mgr.update_from_buffer(&text_buf, false);
                                }
                                redraw = true;
                                continue;
                            }
                            Key::Left => {
                                if is_grid {
                                    comp_mgr.select_left();
                                } else {
                                    text_buf.move_left();
                                    comp_mgr.update_from_buffer(&text_buf, false);
                                }
                                redraw = true;
                                continue;
                            }
                            Key::Enter => {
                                if comp_mgr.is_loading() {
                                    continue;
                                }
                                if let Some(s) = comp_mgr.get_selected_suggestion().cloned() {
                                    let line = text_buf.text().clone();
                                    apply_completion(&mut text_buf, &line, &s);
                                }
                                comp_mgr
                                    .refresh_after_completion(&text_buf.text(), text_buf.cursor());
                                redraw = true;
                                continue;
                            }
                            _ => {}
                        }
                    }

                    // Inline alias expansion: a plain backspace right after an
                    // expansion collapses it back to the alias name. This runs
                    // before the keybinding dispatch, because `backspace` is
                    // otherwise handled by the `backward-delete-char` widget.
                    if key.key == Key::Backspace
                        && key.modifiers.is_empty()
                        && !text_buf.has_selection()
                        && let Some(collapse) =
                            alias_state.try_collapse(text_buf.chars(), text_buf.cursor())
                    {
                        text_buf.set_selection(collapse.start, collapse.end);
                        text_buf.delete_selection();
                        text_buf.insert_str(&collapse.replacement);
                        alias_state.clear_expansion();
                        comp_mgr.clear();
                        redraw = true;
                        continue;
                    }

                    // --- First-Class Keybinding & Widget Architecture Dispatch ---
                    let chord = widgets::input_key_to_chord(&key);
                    let bound_action = {
                        let reg = env.keybindings.read();
                        reg.get_action(reg.active_mode, &chord).cloned()
                    };

                    if let Some(action) = bound_action {
                        match action {
                            fshell_engine::keybindings::KeyAction::Widget(ref widget_name) => {
                                let mut mode = env.keybindings.read().active_mode;
                                let mut last_kill = None;
                                let analysis = current_analysis(&cached_analysis, &text_buf);
                                let mut ctx = widgets::WidgetContext {
                                    text_buf: &mut text_buf,
                                    env: &env,
                                    keymap_mode: &mut mode,
                                    history_mgr: &mut history_mgr,
                                    comp_mgr: &mut comp_mgr,
                                    widget_explorer: &mut widget_explorer,
                                    current_dir: &current_dir,
                                    hostname: &hostname,
                                    session_id: &session_id,
                                    help_visible: &mut help_visible,
                                    modal: &mut modal,
                                    last_kill: &mut last_kill,
                                    current_hint: &current_hint,
                                    history_index: &mut history_index,
                                    filtered_history: &mut filtered_history,
                                    temp_input: &mut temp_input,
                                    analysis: analysis.as_deref(),
                                };
                                let prev_text = ctx.text_buf.text();
                                let prev_cursor = ctx.text_buf.cursor();
                                match widgets::execute_widget(widget_name, &mut ctx) {
                                    widgets::WidgetAction::AcceptLine => {
                                        help_visible = false;
                                        match accept::accept_line(
                                            &mut text_buf,
                                            &mut in_continuation,
                                        ) {
                                            accept::AcceptOutcome::Execute(command) => {
                                                continuation_hint = None;
                                                command_to_execute = Some(command);
                                                break 'input_loop;
                                            }
                                            accept::AcceptOutcome::Continue { hint } => {
                                                history_index = None;
                                                continuation_hint = Some(hint);
                                                redraw = true;
                                                continue;
                                            }
                                            accept::AcceptOutcome::ClearContinuation => {
                                                history_index = None;
                                                continuation_hint = None;
                                                redraw = true;
                                                continue;
                                            }
                                            accept::AcceptOutcome::EmptySubmit => {
                                                continuation_hint = None;
                                                prompt_mgr.refresh_snapshot(&current_dir);
                                                let final_ansi =
                                                    prompt_mgr.render_prompt_final_ansi();
                                                if commit_surface_lines(
                                                    &mut terminal,
                                                    &[final_ansi],
                                                )
                                                .is_err()
                                                {
                                                    break 'repl_loop;
                                                }
                                                // This fshell-owned commit ends in CRLF,
                                                // so the next inline surface starts at
                                                // the known zero column.
                                                origin_column = Some(0);
                                                break 'input_loop;
                                            }
                                        }
                                    }
                                    widgets::WidgetAction::SoftNewline => {
                                        history_index = None;
                                        in_continuation = true;
                                        continuation_hint = Some("line");
                                        redraw = true;
                                        continue;
                                    }
                                    widgets::WidgetAction::EditInExternalEditor => {
                                        let editor = std::env::var("EDITOR")
                                            .unwrap_or_else(|_| "nano".to_string());
                                        let temp_path = std::env::temp_dir()
                                            .join(format!("fsh_edit_{}.fsh", std::process::id()));
                                        let _ = std::fs::write(&temp_path, text_buf.text());
                                        let _ = std::process::Command::new(editor)
                                            .arg(&temp_path)
                                            .status();
                                        if let Ok(new_content) = std::fs::read_to_string(&temp_path)
                                        {
                                            text_buf.replace_content(&new_content);
                                        }
                                        let _ = std::fs::remove_file(&temp_path);
                                        terminal = None;
                                        redraw = true;
                                        continue;
                                    }
                                    widgets::WidgetAction::Redraw => {
                                        if comp_mgr.is_open()
                                            && (text_buf.text() != prev_text
                                                || text_buf.cursor() != prev_cursor)
                                        {
                                            comp_mgr.update_from_buffer(&text_buf, false);
                                        }
                                        redraw = true;
                                        continue;
                                    }
                                    widgets::WidgetAction::Abort => {
                                        history_index = None;
                                        if in_continuation {
                                            in_continuation = false;
                                            continuation_hint = None;
                                            text_buf.clear();
                                            redraw = true;
                                            continue;
                                        }
                                        let cmd = text_buf.text();
                                        history_mgr.add_aborted(&cmd);
                                        aborted_command = Some(cmd);
                                        break 'input_loop;
                                    }
                                    widgets::WidgetAction::Exit => {
                                        exit_repl = true;
                                        break 'input_loop;
                                    }
                                    widgets::WidgetAction::OpenHistoryExplorer => {
                                        match open_history_explorer(
                                            &mut terminal,
                                            &env,
                                            &current_dir,
                                            &hostname,
                                            &session_id,
                                        ) {
                                            history_explorer::TuiResult::Execute(command) => {
                                                text_buf.replace_content(&command);
                                                accept_after_redraw = true;
                                            }
                                            history_explorer::TuiResult::Edit(command) => {
                                                text_buf.replace_content(&command);
                                            }
                                            history_explorer::TuiResult::Cancel => {}
                                        }
                                        redraw = true;
                                        continue;
                                    }
                                    widgets::WidgetAction::InsertMacro(m) => {
                                        if m.ends_with('\n') {
                                            let text = m.trim_end_matches('\n');
                                            text_buf.insert_str(text);
                                            text_buf.commit_transaction();
                                            let command_line = text_buf.text();
                                            let trimmed = command_line.trim().to_string();
                                            if !trimmed.is_empty() {
                                                in_continuation = false;
                                                continuation_hint = None;
                                                command_to_execute = Some(trimmed);
                                                break 'input_loop;
                                            }
                                        } else {
                                            text_buf.insert_str(&m);
                                            if comp_mgr.is_open() {
                                                comp_mgr.update_from_buffer(&text_buf, false);
                                            }
                                            redraw = true;
                                            continue;
                                        }
                                    }
                                    widgets::WidgetAction::Continue => {}
                                }
                            }
                            fshell_engine::keybindings::KeyAction::Macro(m) => {
                                if m.ends_with('\n') {
                                    let text = m.trim_end_matches('\n');
                                    text_buf.insert_str(text);
                                    text_buf.commit_transaction();
                                    let command_line = text_buf.text();
                                    let trimmed = command_line.trim().to_string();
                                    if !trimmed.is_empty() {
                                        in_continuation = false;
                                        continuation_hint = None;
                                        command_to_execute = Some(trimmed);
                                        break 'input_loop;
                                    }
                                } else {
                                    text_buf.insert_str(&m);
                                    redraw = true;
                                    continue;
                                }
                            }
                            fshell_engine::keybindings::KeyAction::Function(_fn_name) => {
                                redraw = true;
                                continue;
                            }
                        }
                    }

                    // ignoreeof: any non-EOF key clears the pending flag
                    {
                        let is_eof_key = key.key == Key::Character('d')
                            && key.modifiers.contains(Modifiers::CONTROL)
                            && text_buf.is_empty()
                            && !in_continuation;
                        if !is_eof_key {
                            eof_pending = false;
                        }
                    }
                    match key.key {
                        Key::Left => {
                            history_index = None;
                            if key.modifiers.contains(Modifiers::CONTROL)
                                || key.modifiers.contains(Modifiers::ALT)
                            {
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_word_left();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_word_left();
                                }
                            } else if key.modifiers.contains(Modifiers::SHIFT) {
                                if !text_buf.has_selection() {
                                    text_buf.start_selection();
                                }
                                text_buf.move_left();
                                text_buf.extend_selection();
                            } else {
                                text_buf.clear_selection();
                                text_buf.move_left();
                            }
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Right => {
                            history_index = None;
                            if key.modifiers.contains(Modifiers::CONTROL)
                                || key.modifiers.contains(Modifiers::ALT)
                            {
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_word_right();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_word_right();
                                }
                            } else if text_buf.cursor() == text_buf.len()
                                && !current_hint.is_empty()
                            {
                                // Accept full hint at end of line (fish/VS Code behavior)
                                text_buf.clear_selection();
                                text_buf.insert_str(&current_hint);
                            } else if key.modifiers.contains(Modifiers::SHIFT) {
                                if !text_buf.has_selection() {
                                    text_buf.start_selection();
                                }
                                text_buf.move_right();
                                text_buf.extend_selection();
                            } else {
                                text_buf.clear_selection();
                                text_buf.move_right();
                            }
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Up => {
                            text_buf.clear_selection();
                            if text_buf.move_up() {
                                redraw = true;
                                continue;
                            }
                            // In a multi-line buffer without active history search, stay on top line unless empty
                            if text_buf.text().contains('\n')
                                && history_index.is_none()
                                && !text_buf.is_empty()
                            {
                                redraw = true;
                                continue;
                            }
                            // The first Up press fixes the typed prefix; later
                            // presses walk its matches.
                            if history_index.is_none() {
                                // Bug 8.8: Only commit if there are pending edits
                                if !text_buf.is_empty() {
                                    text_buf.commit_transaction();
                                }
                                temp_input = text_buf.text();
                                let prefix = temp_input.clone();
                                if prefix.is_empty() {
                                    filtered_history =
                                        crate::history::query_history_prefix("", 100);
                                } else {
                                    // Prefix search: bounded window. Cap how many
                                    // distinct matches we materialize so Up-recall
                                    // stays fast on large histories (users never
                                    // scroll past a few hundred commands).
                                    // With no match the typed line stays as it is.
                                    filtered_history =
                                        crate::history::query_history_prefix(&prefix, 256);
                                }
                            }
                            if !filtered_history.is_empty() {
                                let next_idx = match history_index {
                                    None => Some(0),
                                    Some(idx) => {
                                        if idx + 1 < filtered_history.len() {
                                            Some(idx + 1)
                                        } else {
                                            Some(idx)
                                        }
                                    }
                                };
                                if let Some(idx) = next_idx {
                                    history_index = Some(idx);
                                    text_buf.recall_older(&filtered_history[idx]);
                                    redraw = true;
                                }
                            }
                        }
                        Key::Down => {
                            text_buf.clear_selection();
                            if text_buf.move_down() {
                                redraw = true;
                                continue;
                            }
                            if text_buf.text().contains('\n') && history_index.is_none() {
                                redraw = true;
                                continue;
                            }
                            if !filtered_history.is_empty()
                                && let Some(idx) = history_index
                            {
                                if idx > 0 {
                                    history_index = Some(idx - 1);
                                    text_buf.replace_content(&filtered_history[idx - 1]);
                                } else {
                                    // Back to original input; reset prefix search
                                    history_index = None;
                                    text_buf.replace_content(&temp_input);
                                }
                                redraw = true;
                            }
                        }
                        Key::Home => {
                            history_index = None;
                            if key.modifiers.contains(Modifiers::ALT) {
                                // Alt+Home = absolute buffer start (Bug 1.6)
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_to_start();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_to_start();
                                }
                            } else {
                                // Home = current line start (Bug 1.6 fix)
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_to_line_start();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_to_line_start();
                                }
                            }
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::End => {
                            history_index = None;
                            if key.modifiers.contains(Modifiers::ALT) {
                                // Alt+End = absolute buffer end (Bug 1.6)
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_to_end();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_to_end();
                                }
                            } else {
                                // End = current line end (Bug 1.6 fix)
                                if key.modifiers.contains(Modifiers::SHIFT) {
                                    if !text_buf.has_selection() {
                                        text_buf.start_selection();
                                    }
                                    text_buf.move_to_line_end();
                                    text_buf.extend_selection();
                                } else {
                                    text_buf.clear_selection();
                                    text_buf.move_to_line_end();
                                }
                            }
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Backspace => {
                            history_index = None;
                            if key.modifiers.contains(Modifiers::CONTROL)
                                || key.modifiers.contains(Modifiers::ALT)
                            {
                                text_buf.delete_word_left();
                            } else {
                                let chars = text_buf.chars();
                                let cur = text_buf.cursor();
                                let line_start = chars[..cur]
                                    .iter()
                                    .rposition(|&c| c == '\n')
                                    .map(|p| p + 1)
                                    .unwrap_or(0);
                                let leading = &chars[line_start..cur];
                                if !leading.is_empty()
                                    && leading.iter().all(|&c| c == ' ')
                                    && leading.len() >= 2
                                {
                                    let dedent = if leading.len().is_multiple_of(2) {
                                        2
                                    } else {
                                        1
                                    };
                                    for _ in 0..dedent {
                                        text_buf.delete_left();
                                    }
                                } else {
                                    text_buf.delete_left();
                                }
                            }
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        Key::Delete => {
                            history_index = None;
                            text_buf.delete_right();
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        Key::Escape => {
                            history_index = None;
                            comp_mgr.clear();
                            help_visible = false;
                            redraw = true;
                        }
                        Key::Function(1) => {
                            help_visible = !help_visible;
                            redraw = true;
                        }
                        Key::BackTab => {
                            // Bug 1.8: Shift+Tab outside of completion popup — add indentation or
                            // trigger reverse completion. For now: do nothing (explicit no-op).
                            // This prevents silent fallthrough to the wildcard arm.
                            redraw = true;
                        }
                        Key::Character('z') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            text_buf.undo();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('y') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            text_buf.redo();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('a') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            text_buf.move_to_line_start();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('e') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            text_buf.move_to_line_end();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('l') if key.modifiers.contains(Modifiers::CONTROL) => {
                            // Bug 1.4: Ctrl+L clear screen
                            history_index = None;
                            let mut stdout = std::io::stdout();
                            let _ = fshell_terminal::ansi::clear_all(&mut stdout);
                            let _ = fshell_terminal::ansi::move_to(&mut stdout, 0, 0);
                            let _ = std::io::Write::flush(&mut stdout);
                            // Drop the ratatui terminal so it is recreated on the next
                            // redraw.  After ClearType::All the physical screen is blank,
                            // but ratatui's internal "previous frame" buffer still describes
                            // the old content.  Without a drop, the next draw() diffs against
                            // that stale buffer and skips emitting cells that look unchanged —
                            // leaving a blank screen instead of repainting the prompt.
                            terminal = None;
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('w') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            text_buf.delete_word_left();
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        Key::Character('c') if key.modifiers.contains(Modifiers::ALT) => {
                            if text_buf.has_selection() {
                                let sel = text_buf.selected_text();
                                clipboard::copy_to_clipboard(&sel);
                            }
                            redraw = true;
                        }
                        Key::Character('x') if key.modifiers.contains(Modifiers::ALT) => {
                            if text_buf.has_selection() {
                                let sel = text_buf.selected_text();
                                clipboard::copy_to_clipboard(&sel);
                                text_buf.delete_selection();
                            }
                            redraw = true;
                        }
                        Key::Character('v') if key.modifiers.contains(Modifiers::ALT) => {
                            if let Some(text) = clipboard::paste_from_clipboard() {
                                text_buf.insert_str(&text);
                            }
                            redraw = true;
                        }
                        Key::Character('b') if key.modifiers.contains(Modifiers::ALT) => {
                            history_index = None;
                            text_buf.clear_selection();
                            text_buf.move_word_left();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('f') if key.modifiers.contains(Modifiers::ALT) => {
                            history_index = None;
                            text_buf.clear_selection();
                            text_buf.move_word_right();
                            comp_mgr.clear();
                            redraw = true;
                        }
                        Key::Character('r') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            history_mgr.open(
                                HistoryView::Search,
                                &current_dir,
                                &hostname,
                                &session_id,
                            );
                            modal = Some(Modal::History);
                            redraw = true;
                        }

                        Key::Character('r') if key.modifiers.contains(Modifiers::ALT) => {
                            history_index = None;
                            history_mgr.open(
                                HistoryView::Aborted,
                                &current_dir,
                                &hostname,
                                &session_id,
                            );
                            modal = Some(Modal::History);
                            redraw = true;
                        }
                        Key::Character('a') if key.modifiers.contains(Modifiers::ALT) => {
                            history_index = None;
                            let prompt = text_buf.text();
                            agent_state.trigger_query(&prompt, &env);
                            modal = Some(Modal::Agent);
                            redraw = true;
                        }
                        Key::Enter
                            if key.modifiers.contains(Modifiers::ALT)
                                || key.modifiers.contains(Modifiers::SHIFT)
                                || key.modifiers.contains(Modifiers::CONTROL) =>
                        {
                            // Soft newline. Shift/Ctrl+Enter are normally bound
                            // to the widget; these modifiers also cover terminals
                            // that report a plain Enter with a modifier.
                            history_index = None;
                            accept::insert_newline_and_indent(&mut text_buf);
                            comp_mgr.clear();
                            in_continuation = true;
                            continuation_hint = Some("line");
                            redraw = true;
                        }
                        Key::Enter => {
                            help_visible = false;
                            match accept::accept_line(&mut text_buf, &mut in_continuation) {
                                accept::AcceptOutcome::Execute(command) => {
                                    continuation_hint = None;
                                    command_to_execute = Some(command);
                                    break 'input_loop;
                                }
                                accept::AcceptOutcome::Continue { hint } => {
                                    history_index = None;
                                    continuation_hint = Some(hint);
                                    redraw = true;
                                    continue;
                                }
                                accept::AcceptOutcome::ClearContinuation => {
                                    history_index = None;
                                    continuation_hint = None;
                                    redraw = true;
                                    continue;
                                }
                                accept::AcceptOutcome::EmptySubmit => {
                                    continuation_hint = None;
                                    // Commit the visible prompt, then anchor the
                                    // next editor at the live cursor without
                                    // querying its absolute position.
                                    prompt_mgr.refresh_snapshot(&current_dir);
                                    let final_ansi = prompt_mgr.render_prompt_final_ansi();
                                    if commit_surface_lines(&mut terminal, &[final_ansi]).is_err() {
                                        break 'repl_loop;
                                    }
                                    // The fshell-owned commit always ends in CRLF.
                                    origin_column = Some(0);
                                    break 'input_loop;
                                }
                            }
                        }
                        Key::Character('d')
                            if key.modifiers.contains(Modifiers::CONTROL)
                                && text_buf.is_empty() =>
                        {
                            if !in_continuation {
                                if env.options.read().ignoreeof {
                                    if eof_pending {
                                        exit_repl = true;
                                        break 'input_loop;
                                    } else {
                                        eof_pending = true;
                                        let mut stderr = std::io::stderr();
                                        let _ = fshell_terminal::ansi::print(
                                            &mut stderr,
                                            "\r\nUse 'exit' to leave shell (press Ctrl-D again)\r\n",
                                        );
                                        let _ = std::io::Write::flush(&mut stderr);
                                        redraw = true;
                                        continue;
                                    }
                                } else {
                                    exit_repl = true;
                                    break 'input_loop;
                                }
                            } else {
                                // Empty line in continuation: cancel
                                in_continuation = false;
                                continuation_hint = None;
                                text_buf.clear();
                                redraw = true;
                                continue;
                            }
                        }
                        Key::Character('d')
                            if key.modifiers.contains(Modifiers::CONTROL)
                                && !text_buf.is_empty() =>
                        {
                            // Bug 1.3: Ctrl+D on non-empty buffer = delete_right (forward delete)
                            history_index = None;
                            text_buf.delete_right();
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        Key::Character('c') if key.modifiers.contains(Modifiers::CONTROL) => {
                            history_index = None;
                            if in_continuation {
                                // Cancel multi-line input on Ctrl+C
                                in_continuation = false;
                                continuation_hint = None;
                                text_buf.clear();
                                redraw = true;
                                continue;
                            }
                            let cmd = text_buf.text();
                            history_mgr.add_aborted(&cmd);
                            aborted_command = Some(cmd);
                            break 'input_loop;
                        }
                        Key::Tab => {
                            history_index = None;
                            if !comp_mgr.is_visible() {
                                comp_mgr.update_from_buffer(&text_buf, true);
                                if comp_mgr.is_loading() {
                                    pending_completion_tab = Some(comp_mgr.generation());
                                } else {
                                    accept_first_tab_completion(&mut comp_mgr, &mut text_buf);
                                }
                            } else if !comp_mgr.is_loading() {
                                // Cycle the current menu, then refresh an expired
                                // filesystem source without accepting stale values.
                                comp_mgr.select_next();
                                comp_mgr.refresh_files_if_stale(&text_buf);
                            }
                            redraw = true;
                            continue;
                        }
                        Key::Character(c)
                            if key.modifiers.is_empty() || key.modifiers == Modifiers::SHIFT =>
                        {
                            history_index = None;
                            fshell_core::debug_log!("prefix_search cleared on char input");
                            // A command-position alias expands when its word
                            // terminator is typed, before the terminator lands.
                            if crate::alias_expansion::is_word_terminator(c) {
                                try_inline_alias_expansion(&mut text_buf, &env, &alias_state);
                            }
                            text_buf.insert_char(c);
                            comp_mgr.update_from_buffer(&text_buf, false);
                            redraw = true;
                        }
                        _ => {}
                    }
                }
            } else {
                // Event poll timed out (no user input). No forced redraw here:
                // the next iteration's `update()` diff (snapshot/widgets/
                // animation frames) plus second-boundary clock check decide.
                // Forcing redraw while busy-but-unchanged would emit bytes and
                // clear selection.
            }
        }

        comp_mgr.clear();
        help_visible = false;
        modal = None;
        history_mgr.reset();
        agent_state.reset();

        if exit_repl {
            // Clear only the prompt-owned region before restoring the session.
            // With `FSH_RAW_SESSION=1` raw was session-wide, so we must
            // explicitly drop `Session` before breaking — otherwise the
            // parent shell (cmux/zsh) inherits raw (no echo, no ONLCR →
            // smear on next `ls`). With legacy per-command raw the guard
            // was already dropped above, so this is idempotent. Do NOT
            // break straight to `std::process::exit` elsewhere.
            if let Some(mut t) = terminal.take() {
                let _ = t.backend_mut().clear_relative_surface();
                drop(t);
            }
            drop(_raw_session);
            break 'repl_loop;
        }

        if let Some(cmd) = aborted_command {
            let left_ansi = prompt_mgr.render_prompt_left_ansi();
            let safe_cmd = cmd.replace('\n', "\r\n");
            let aborted_line = format!("{left_ansi}{safe_cmd}\x1b[31m ^C\x1b[0m");
            if commit_surface_lines(&mut terminal, &[aborted_line]).is_err() {
                log_repl_exit("commit aborted transcript", &"commit failed");
                break 'repl_loop;
            }
            // The abort transcript is an fshell-owned CRLF transition.
            origin_column = Some(0);
            if let Some(t) = terminal.take() {
                drop(t);
            }
            status_bar.end_command_timer();
            status_bar.set_exit_code(130);
            let snap = crate::refresh_prompt_snapshot(&env, &current_dir);
            status_bar.set_job_count(snap.job_count);
            if let Some(ref gs) = snap.git_status {
                status_bar.update_git(Some(gs.branch.clone()), !gs.clean, gs.ahead, gs.behind);
            }
            text_buf.clear();
            text_buf.clear_history();
            comp_mgr.clear();
            history_mgr.reset();
            history_index = None;
        } else if let Some(trimmed) = command_to_execute {
            let submit_span = env.trace.span(
                env.trace_context,
                "repl.submit",
                env.trace_mode,
                serde_json::Map::new(),
            );
            let ftui_start = std::time::Instant::now();
            prompt_mgr.refresh_snapshot(&current_dir);
            let t_refresh = ftui_start.elapsed();
            let final_ansi = prompt_mgr.render_prompt_final_ansi();
            if anchor_output {
                if let Some(mut t) = terminal.take() {
                    if t.hide_cursor().is_err() {
                        log_repl_exit("anchored hide_cursor", &"hide_cursor failed");
                        break 'repl_loop;
                    }
                    if t.backend_mut().clear_relative_surface().is_err() {
                        log_repl_exit("anchored clear_relative_surface", &"clear failed");
                        break 'repl_loop;
                    }
                    drop(t);
                }
            } else {
                let transcript = command_transcript_lines(&final_ansi, &trimmed);
                if commit_surface_lines(&mut terminal, &transcript).is_err() {
                    log_repl_exit("commit command transcript", &"commit failed");
                    break 'repl_loop;
                }
                // The echoed command is committed by fshell at column zero;
                // the command may invalidate this once it takes the TTY.
                origin_column = Some(0);
                if let Some(t) = terminal.take() {
                    drop(t);
                }
            }
            let t_prompt = ftui_start.elapsed();

            if anchor_output {
                let anchor_debug_on = std::env::var("FSH_REPL_ANCHOR_DEBUG").as_deref() == Ok("1");
                if anchor_debug_on
                    && let Ok(mut tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty")
                {
                    use std::io::Write;
                    let _ = writeln!(tty, "[anchor] executing anchored: {}", trimmed);
                }
                // Marked before the capture starts, or the mark is captured.
                if mark_command_output(&mut std::io::stdout()).is_err() {
                    log_repl_exit("mark command output", &"write failed");
                    break 'repl_loop;
                }
                let capture_state = CaptureStateGuard::new(&mut env);
                let mut guard = capture::CaptureGuard::new();
                let capture_ok = guard.ok();
                let capture_err = guard.error().map(|s| s.to_string());
                status_bar.start_command_timer();
                let command_running =
                    CommandRunningGuard::new(&capture_state.env.is_command_running);
                let cursor_generation = fshell_tty::cursor_state_generation();
                let handle_result = crate::handle_line_generic(
                    &*capture_state.env,
                    &trimmed,
                    &current_dir,
                    &session_id,
                )
                .await;
                drop(command_running);
                if fshell_tty::cursor_state_generation() != cursor_generation {
                    origin_column = None;
                }
                // Flush stdout so any buffered output reaches the pipe before we close it
                use std::io::Write;
                let _ = std::io::stdout().flush();
                let mut captured = guard.finish();
                drop(capture_state);
                if !capture_ok {
                    let msg = capture_err.unwrap_or_else(|| "capture failed".to_string());
                    // Surface capture failure through the anchored renderer;
                    // direct stderr would corrupt the raw FTUI viewport.
                    captured.push(format!("[capture failed: {msg}]"));
                }
                // Split multiline commands into separate lines so viewport height accounting is correct (ghost fix).
                let cmd_lines: Vec<String> = trimmed.lines().map(|s| s.to_string()).collect();
                // Insert in order at front
                for line in cmd_lines.into_iter().rev() {
                    captured.insert(0, line);
                }
                // Retain a bounded tail; the renderer chooses how many lines
                // fit alongside the prompt, popups, and flowing status panel.
                let term_cap = {
                    let (_, h) = fshell_terminal::size().unwrap_or((80, 24));
                    if status_bar.visible {
                        h.saturating_sub(2)
                    } else {
                        h
                    }
                };
                let keep = (term_cap as usize).clamp(20, ANCHORED_OUTPUT_SAFETY_CAP);
                if captured.len() > keep {
                    captured.drain(0..captured.len() - keep);
                }
                output_lines = captured;
                if handle_result.is_err() {
                    // `exit` / `ExitSignal`: out of session-wide raw *before*
                    // breaking, or the parent shell inherits raw (smear of
                    // next `ls` as in the reported trace).
                    if _raw_session.is_some() {
                        drop(_raw_session.take());
                    }
                    break 'repl_loop;
                }
                comp_mgr.clear();
                status_bar.end_command_timer();
                let snap = crate::refresh_prompt_snapshot(&env, &current_dir);
                if mark_command_finished(&mut std::io::stdout(), snap.exit_code).is_err() {
                    log_repl_exit("mark command finished", &"write failed");
                    break 'repl_loop;
                }
                status_bar.set_exit_code(snap.exit_code);
                status_bar.set_job_count(snap.job_count);
                if let Some(ref gs) = snap.git_status {
                    status_bar.update_git(Some(gs.branch.clone()), !gs.clean, gs.ahead, gs.behind);
                }
            } else {
                let ftui_debug = std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1");
                // Fullscreen apps (vim, less, …) receive a cooked terminal
                // through this scoped guard. A failed transition is a session
                // failure: continuing would expose the child to a partially
                // configured terminal and make restoration nondeterministic.
                let _suspend = match _raw_session.as_deref() {
                    Some(session) => match session.suspend() {
                        Ok(guard) => guard,
                        Err(error) => {
                            eprintln!(
                                "\r\n\x1b[1;31merror:\x1b[0m cannot suspend the terminal for command execution: {error}"
                            );
                            log_repl_exit("command suspend", &error);
                            break 'repl_loop;
                        }
                    },
                    None => {
                        log_repl_exit("command suspend", &"no raw session for fullscreen child");
                        break 'repl_loop;
                    }
                };
                let t_disable = ftui_start.elapsed();
                if mark_command_output(&mut std::io::stdout()).is_err() {
                    log_repl_exit("mark command output", &"write failed");
                    break 'repl_loop;
                }

                status_bar.start_command_timer();

                let command_running = CommandRunningGuard::new(&env.is_command_running);
                let cursor_generation = fshell_tty::cursor_state_generation();
                let handle_result =
                    crate::handle_line_generic(&env, &trimmed, &current_dir, &session_id).await;
                drop(command_running);
                let t_exec = ftui_start.elapsed();
                let is_exit = handle_result.is_err();
                drop(_suspend);
                // Preserve the known column when fshell-owned output ends at
                // column zero. Direct-TTY children and unterminated byte output
                // invalidate that knowledge through fshell-tty's generation.
                origin_column = if fshell_tty::cursor_state_generation() == cursor_generation {
                    Some(0)
                } else {
                    None
                };
                let t_reraw = ftui_start.elapsed();

                if is_exit {
                    // Exit hooks can write without a trailing newline. Leave
                    // the host shell at a clean prompt boundary as well.
                    let mut stdout = std::io::stdout();
                    let _ = normalize_prompt_boundary(&mut stdout, PromptBoundary::NextLine);
                    if _raw_session.is_some() {
                        drop(_raw_session.take());
                    }
                    break 'repl_loop;
                }
                status_bar.end_command_timer();
                current_dir = env.cwd().to_string_lossy().to_string();
                prompt_mgr.refresh_snapshot(&current_dir);
                let snap = &prompt_mgr.cached_snapshot;
                if mark_command_finished(&mut std::io::stdout(), snap.exit_code).is_err() {
                    log_repl_exit("mark command finished", &"write failed");
                    break 'repl_loop;
                }
                status_bar.set_exit_code(snap.exit_code);
                status_bar.set_job_count(snap.job_count);
                if let Some(ref gs) = snap.git_status {
                    status_bar.update_git(Some(gs.branch.clone()), !gs.clean, gs.ahead, gs.behind);
                }
                if ftui_debug {
                    ftui_debug_log(format_args!(
                        "[cnf_debug] {}:{}: FTUI exec: disable={:?} refresh={:?} prompt={:?} exec={:?} reraw={:?}",
                        file!(),
                        line!(),
                        t_disable,
                        t_refresh,
                        t_prompt,
                        t_exec,
                        t_reraw
                    ));
                }
            }

            // The child ran on the real cooked TTY. Reset terminal modes that
            // can affect relative cursor movement without adding another line
            // feed after output that already ended its own line.
            if !anchor_output {
                let mut stdout = std::io::stdout();
                if normalize_prompt_boundary(&mut stdout, PromptBoundary::PreserveCursor).is_err() {
                    log_repl_exit("normalize_prompt_boundary", &"boundary failed");
                    break 'repl_loop;
                }
            }

            // Check for DYM deferred 'e' edit suggestion (FTUI path with line_editor=None)
            if let Some(suggestion) = env.prompt.edit_suggestion.write().take() {
                text_buf.replace_content(&suggestion);
                text_buf.move_to_end();
            } else {
                text_buf.clear();
            }
            text_buf.clear_history();
            comp_mgr.clear();
            history_mgr.reset();
            history_index = None;
            if let Some(span) = submit_span {
                span.finish(fshell_engine::trace::SpanOutcome::Ok);
            }
        } else if !exit_repl {
            history_mgr.reset();
            history_index = None;
        }
    }
    capability_prompt.shutdown().await;
}
