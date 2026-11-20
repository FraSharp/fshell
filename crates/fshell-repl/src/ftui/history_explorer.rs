// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fullscreen interactive history explorer and execution log viewer.
//!
//! The ledger grows without bound, so the explorer reads it a page at a time:
//! the newest page answers the first keystroke, and the next one is requested
//! before the selection reaches the end of what is loaded. Queries run on
//! their own thread, because a search over a large ledger must never stall the
//! draw loop.
//!
//! Scrolling has one owner: the list widget. It derives its window from the
//! selected row and remembers its offset between frames, so the highlight, the
//! scrollbar and the rows on screen cannot disagree. Windowing the rows by hand
//! and passing the widget the *unwindowed* selection — which is what this module
//! used to do — made every scroll move twice, once here and once in the widget.

use crate::ftui::completions::truncate_by_width;
use crate::history::{HistoryCursor, HistoryEntry, HistoryQuery, ledger};
use crate::terminal_mode::FullscreenTerminalGuard;
use crate::tui::components::{KeyHint, ScrollState, SearchBarState, StatusFooter};
use crate::tui::theme;
use chrono::TimeZone;
use fshell_core::Val;
use fshell_core::theme::Theme;
use fshell_engine::results::StoredResult;
use fshell_terminal::FshellBackend;
use fshell_terminal::input::{
    InputEvent, InputPoll, Key, KeyAction, Modifiers, MouseAction, MouseButton, MouseEvent,
    UnixEventSource,
};
use ratatui::{
    Frame, Terminal,
    layout::{Constraint, Direction, Layout, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, List, ListItem, ListState, Paragraph},
};
use std::borrow::Cow;
use std::io;
use std::sync::{Arc, mpsc};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Rows per database read. Large enough that scrolling rarely waits, small
/// enough that the first page arrives immediately.
const PAGE_SIZE: usize = 200;
/// How close to the end of the loaded rows the selection may come before the
/// next page is requested.
const PAGE_LOOKAHEAD: usize = 50;
/// Rows one wheel notch moves the selection. A notch that moves a single row
/// feels stuck once a screenful is loaded.
const WHEEL_STEP: usize = 3;
/// The trailing duration column, fixed so the commands line up.
const DURATION_WIDTH: usize = 7;
/// The preview's label column. Values longer than the pane wrap under it.
const LABEL_WIDTH: usize = 13;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiResult {
    Execute(String),
    Edit(String),
    Cancel,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FocusPane {
    Search,
    List,
    Preview,
}

impl FocusPane {
    pub fn next(self) -> Self {
        match self {
            Self::Search => Self::List,
            Self::List => Self::Preview,
            Self::Preview => Self::Search,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Search => Self::Preview,
            Self::List => Self::Search,
            Self::Preview => Self::List,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Search => "Search",
            Self::List => "List",
            Self::Preview => "Preview",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum FilterMode {
    Global,
    Host,
    Cwd,
    Session,
}

impl FilterMode {
    fn next(self) -> Self {
        match self {
            Self::Global => Self::Host,
            Self::Host => Self::Cwd,
            Self::Cwd => Self::Session,
            Self::Session => Self::Global,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Global => "GLOBAL",
            Self::Host => "HOST",
            Self::Cwd => "DIRECTORY",
            Self::Session => "SESSION",
        }
    }
}

/// What the explorer asks the ledger for, apart from the cursor.
#[derive(Debug, Clone, Default)]
struct Filters {
    command: Option<String>,
    cwd: Option<String>,
    session: Option<String>,
    host: Option<String>,
}

impl Filters {
    fn query(&self) -> HistoryQuery {
        HistoryQuery {
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            session: self.session.clone(),
            host: self.host.clone(),
            exit_code: None,
            invocation: None,
            limit: None,
        }
    }
}

struct PageRequest {
    sequence: u64,
    filters: Filters,
    /// `None` asks for the first page; otherwise the page starts after it.
    after: Option<HistoryCursor>,
}

/// The answer to one [`PageRequest`], tagged so a stale one is recognisable.
struct PageAnswer {
    sequence: u64,
    result: Result<fshell_history::HistoryPage, String>,
}

impl PageRequest {
    fn run(self) -> PageAnswer {
        let result = ledger()
            .and_then(|store| store.page(&self.filters.query(), self.after, PAGE_SIZE))
            .map_err(|error| error.to_string());
        PageAnswer {
            sequence: self.sequence,
            result,
        }
    }
}

/// Reads pages off the input thread, one request at a time.
struct PageLoader {
    requests: mpsc::Sender<PageRequest>,
    answers: mpsc::Receiver<PageAnswer>,
}

impl PageLoader {
    fn start() -> io::Result<Self> {
        let (requests, incoming) = mpsc::channel::<PageRequest>();
        let (answered, answers) = mpsc::channel::<PageAnswer>();
        std::thread::Builder::new()
            .name("history-page".into())
            .spawn(move || {
                for request in incoming {
                    if answered.send(request.run()).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { requests, answers })
    }

    fn request(&self, request: PageRequest) -> Result<(), PageRequest> {
        self.requests.send(request).map_err(|error| error.0)
    }

    fn try_answer(&self) -> Result<Option<PageAnswer>, ()> {
        match self.answers.try_recv() {
            Ok(answer) => Ok(Some(answer)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(()),
        }
    }
}

/// The rows currently on screen, and where the next page starts.
struct Page {
    entries: Vec<HistoryEntry>,
    /// Cursor for the next page; `None` means the first page has not loaded.
    after: Option<HistoryCursor>,
    has_more: bool,
    /// Sequence of the request in flight, if any.
    waiting_for: Option<u64>,
}

impl Page {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            after: None,
            has_more: true,
            waiting_for: None,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }

    fn is_loading(&self) -> bool {
        self.waiting_for.is_some()
    }

    /// Accept an answer if it belongs to the request still in flight.
    /// Returns the error to show when the read failed.
    fn accept(&mut self, answer: PageAnswer) -> Option<String> {
        if self.waiting_for != Some(answer.sequence) {
            return None;
        }
        self.waiting_for = None;
        match answer.result {
            Ok(page) => {
                // Pages are read in order, so appending keeps the list sorted.
                self.after = page.entries.last().map(HistoryEntry::cursor).or(self.after);
                self.entries.extend(page.entries);
                self.has_more = page.has_more;
                None
            }
            Err(error) => {
                self.has_more = false;
                Some(error)
            }
        }
    }

    fn selected(&self, selection: &Selection) -> Option<&HistoryEntry> {
        self.entries.get(selection.index())
    }
}

/// The selected row, in the loaded rows.
///
/// The list widget derives its own scroll offset from this index, so the
/// selection is the only scrolling state kept here.
#[derive(Debug)]
struct Selection {
    state: ListState,
}

impl Selection {
    fn new() -> Self {
        let mut state = ListState::default();
        state.select(Some(0));
        Self { state }
    }

    fn index(&self) -> usize {
        self.state.selected().unwrap_or(0)
    }

    fn select(&mut self, index: usize, rows: usize) {
        self.state
            .select(Some(if rows == 0 { 0 } else { index.min(rows - 1) }));
    }

    /// Move by `delta` rows and stop at either end. Wrapping from the newest
    /// row into the oldest loaded one is indistinguishable from a jump, and in
    /// a list that keeps growing it is a jump the user never asked for.
    fn step(&mut self, delta: isize, rows: usize) {
        let index = self.index().saturating_add_signed(delta);
        self.select(index, rows);
    }

    /// Move by one screenful, keeping one row of context across the jump.
    fn page(&mut self, height: usize, forward: bool, rows: usize) {
        let delta = height.max(2).saturating_sub(1) as isize;
        self.step(if forward { delta } else { -delta }, rows);
    }

    fn newest(&mut self) {
        self.state.select(Some(0));
    }

    fn oldest(&mut self, rows: usize) {
        self.select(rows.saturating_sub(1), rows);
    }

    /// A new filter replaces every row, and the widget's remembered offset is
    /// about rows that are gone.
    fn restart(&mut self) {
        self.state = ListState::default();
        self.state.select(Some(0));
    }
}

/// The preview rows for one selected entry, rebuilt only when the selection or
/// the pane width changes: a long heredoc must not be re-wrapped every frame.
struct Preview {
    for_entry: Option<i64>,
    width: usize,
    rows: Vec<Line<'static>>,
    scroll: ScrollState,
}

impl Preview {
    fn new() -> Self {
        Self {
            for_entry: None,
            width: 0,
            rows: Vec::new(),
            scroll: ScrollState::new(),
        }
    }

    fn ensure(
        &mut self,
        entry: &HistoryEntry,
        result: Option<&StoredResult>,
        width: usize,
        theme: &Theme,
    ) {
        if self.for_entry == Some(entry.id) && self.width == width {
            return;
        }
        self.for_entry = Some(entry.id);
        self.width = width;
        self.rows = preview_rows(entry, width, theme);
        if let Some(result) = result {
            result_rows(&mut self.rows, result, width, theme);
        }
        self.scroll = ScrollState::new();
    }
}

/// One row of the list: status, command, duration.
///
/// The row is exactly `width` columns wide, so the duration always ends at the
/// pane's edge and the durations of successive rows line up.
fn row_line<'a>(entry: &'a HistoryEntry, width: usize, theme: &Theme) -> Line<'a> {
    let (glyph, glyph_style) = match entry.exit_code {
        Some(0) => ("✔", theme::status_ok_style(theme)),
        Some(_) => ("✘", theme::status_error_style(theme)),
        None => ("?", theme::status_warn_style(theme)),
    };
    let duration = duration_label(entry.duration_ms);
    let command_width = width.saturating_sub(2 + duration.width() + 1);
    let command = command_row(&entry.command, command_width);
    // The command cell is padded to its column, so the duration of a short
    // command sits in the same column as the duration of a long one.
    let padding = " ".repeat(command_width.saturating_sub(command.width()));
    Line::from(vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::raw(command),
        Span::raw(padding),
        Span::raw(" "),
        Span::styled(duration, theme::muted_style(theme)),
    ])
}

/// The duration column: a fixed width, so the commands line up.
fn duration_label(ms: Option<i64>) -> String {
    let text = match ms {
        None => "—".to_string(),
        Some(ms) if ms < 1000 => format!("{ms}ms"),
        Some(ms) => format!("{:.1}s", ms as f64 / 1000.0),
    };
    format!("{text:>DURATION_WIDTH$}")
}

/// A recorded command as one list row. A heredoc spans lines and may carry
/// tabs, neither of which a row can draw; the preview shows the command as it
/// was typed.
fn command_row(command: &str, width: usize) -> Cow<'_, str> {
    if width == 0 {
        return Cow::Borrowed("");
    }
    if command.chars().any(char::is_control) {
        let flattened = command.replace(['\n', '\r', '\t'], " ");
        return Cow::Owned(truncate_by_width(&flattened, width));
    }
    if command.width() <= width {
        Cow::Borrowed(command)
    } else {
        Cow::Owned(truncate_by_width(command, width))
    }
}

/// The preview: what the command was, how it ended, and where it ran.
fn preview_rows(entry: &HistoryEntry, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let label_style = theme::muted_style(theme);
    let value_style = Style::default();
    let (exit_label, exit_style) = match entry.exit_code {
        Some(0) => ("success".to_string(), theme::status_ok_style(theme)),
        Some(code) => (
            format!("failure ({code})"),
            theme::status_error_style(theme),
        ),
        None => ("unreported".to_string(), theme::status_warn_style(theme)),
    };
    let executed = chrono::Utc
        .timestamp_millis_opt(entry.timestamp_ms)
        .single()
        .map(|datetime| {
            datetime
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "unknown".to_string());
    let duration = match entry.duration_ms {
        Some(ms) => format!("{ms} ms"),
        None => "not reported".to_string(),
    };

    let mut rows = Vec::new();
    field_rows(
        &mut rows,
        "Command",
        &entry.command,
        value_style,
        label_style,
        width,
    );
    rows.push(Line::raw(""));
    field_rows(
        &mut rows,
        "Exit",
        &exit_label,
        exit_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Executed",
        &executed,
        value_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Directory",
        &entry.cwd,
        value_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Host",
        &format!("{} @ {}", entry.username, entry.hostname),
        value_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Session",
        &entry.session_id,
        value_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Duration",
        &duration,
        value_style,
        label_style,
        width,
    );
    field_rows(
        &mut rows,
        "Invocation",
        entry.invocation.as_str(),
        value_style,
        label_style,
        width,
    );
    rows
}

/// How many of a kept result's items the preview shows.
const RESULT_PREVIEW_ITEMS: usize = 8;

/// The result the session kept for the entry: how to reach it, its fields,
/// and its first items, one row each.
fn result_rows(rows: &mut Vec<Line<'static>>, result: &StoredResult, width: usize, theme: &Theme) {
    let label_style = theme::muted_style(theme);
    let items = match &result.value {
        Val::List(items) => items.as_slice(),
        value => std::slice::from_ref(value),
    };
    let count = match items.len() {
        1 => "1 item".to_string(),
        n => format!("{n} items"),
    };
    rows.push(Line::raw(""));
    field_rows(
        rows,
        "Result",
        &format!("out {} · {count}", result.number),
        theme::title_style(theme),
        label_style,
        width,
    );
    if let Some(Val::Map(first)) = items.first() {
        let fields: Vec<&str> = first.keys().map(|key| key.as_str()).collect();
        field_rows(
            rows,
            "Fields",
            &fields.join(", "),
            Style::default(),
            label_style,
            width,
        );
    }
    let value_width = width.saturating_sub(LABEL_WIDTH).max(8);
    let indent = " ".repeat(LABEL_WIDTH);
    for item in items.iter().take(RESULT_PREVIEW_ITEMS) {
        let text = match item {
            Val::Map(record) => record
                .iter()
                .map(|(key, value)| format!("{key}={}", value.to_text()))
                .collect::<Vec<_>>()
                .join("  "),
            value => value.to_text(),
        };
        rows.push(Line::from(vec![
            Span::raw(indent.clone()),
            Span::raw(command_row(&text, value_width).into_owned()),
        ]));
    }
    if items.len() > RESULT_PREVIEW_ITEMS {
        rows.push(Line::from(vec![
            Span::raw(indent),
            Span::styled(
                format!("… {} more", items.len() - RESULT_PREVIEW_ITEMS),
                label_style,
            ),
        ]));
    }
}

/// One labelled field, its value wrapped under the label column.
fn field_rows(
    rows: &mut Vec<Line<'static>>,
    label: &str,
    value: &str,
    value_style: Style,
    label_style: Style,
    width: usize,
) {
    let value_width = width.saturating_sub(LABEL_WIDTH).max(8);
    let label_cell = format!("{label:<LABEL_WIDTH$}");
    let indent = " ".repeat(label_cell.width());
    for (index, chunk) in wrap_to_width(value, value_width).into_iter().enumerate() {
        let prefix = if index == 0 {
            label_cell.clone()
        } else {
            indent.clone()
        };
        rows.push(Line::from(vec![
            Span::styled(prefix, label_style),
            Span::styled(chunk, value_style),
        ]));
    }
}

/// `text` split into rows of at most `width` columns, keeping the line breaks
/// it was typed with. Chunks break between characters, never inside one.
fn wrap_to_width(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let mut row = String::new();
        let mut used = 0usize;
        for character in line.chars() {
            let character_width = character.width().unwrap_or(0);
            if used + character_width > width && !row.is_empty() {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(character);
            used += character_width;
        }
        rows.push(row);
    }
    rows
}

fn inside(area: Rect, mouse: &MouseEvent) -> bool {
    mouse.column >= area.x
        && mouse.column < area.x.saturating_add(area.width)
        && mouse.row >= area.y
        && mouse.row < area.y.saturating_add(area.height)
}

/// Draws the command list and answers with the rectangle its rows occupy.
///
/// The widget is given every loaded row and the selection's index into them:
/// it then keeps its own offset, which is what makes the window follow the
/// selection. Handing it a window of rows instead leaves its offset pointing at
/// a row that is no longer there, and the list scrolls twice on every key.
fn render_list(
    frame: &mut Frame,
    area: Rect,
    page: &Page,
    selection: &mut Selection,
    scroll: &mut ScrollState,
    focused: bool,
    theme: &Theme,
) -> Rect {
    let block = Block::default()
        .borders(Borders::RIGHT)
        .border_style(if focused {
            theme::border_focused_style(theme)
        } else {
            theme::border_style(theme)
        })
        .title(format!(
            " Commands ({}{}) ",
            page.entries.len(),
            if page.has_more { "+" } else { "" }
        ))
        .title_style(if focused {
            theme::title_style(theme)
        } else {
            theme::muted_style(theme)
        });
    let rows = block.inner(area);
    frame.render_widget(block, area);

    let row_width = rows.width.saturating_sub(2) as usize;
    let items: Vec<ListItem> = page
        .entries
        .iter()
        .map(|entry| ListItem::new(row_line(entry, row_width, theme)))
        .collect();
    frame.render_stateful_widget(
        List::new(items)
            .highlight_style(theme::selected_style(theme))
            .highlight_symbol("❯ "),
        rows,
        &mut selection.state,
    );

    // The scrollbar replaces the pane's border column, so it never draws over
    // a command, and reads the same offset the widget just used.
    scroll.total = page.entries.len();
    scroll.visible = rows.height as usize;
    scroll.offset = selection.state.offset();
    scroll.render_scrollbar(area, frame.buffer_mut(), theme);
    rows
}

/// Draws the selected entry and answers with the rectangle its text occupies.
fn render_preview(
    frame: &mut Frame,
    area: Rect,
    entry: Option<&HistoryEntry>,
    results: &[Arc<StoredResult>],
    preview: &mut Preview,
    focused: bool,
    theme: &Theme,
) -> Rect {
    let block = Block::default()
        .borders(Borders::NONE)
        .title(" Execution Context ")
        .title_style(if focused {
            theme::title_style(theme)
        } else {
            theme::muted_style(theme)
        });
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(entry) = entry else {
        frame.render_widget(
            Paragraph::new("  No record selected").style(theme::muted_style(theme)),
            inner,
        );
        return inner;
    };

    // The last column carries the scrollbar.
    let text_width = inner.width.saturating_sub(1) as usize;
    let text_height = inner.height as usize;
    let result = results
        .iter()
        .find(|result| result.history_id == Some(entry.id));
    preview.ensure(entry, result.map(Arc::as_ref), text_width, theme);
    preview.scroll.update(preview.rows.len(), text_height);
    let visible: Vec<Line> = preview
        .rows
        .iter()
        .skip(preview.scroll.offset)
        .take(text_height)
        .cloned()
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);
    preview
        .scroll
        .render_scrollbar(inner, frame.buffer_mut(), theme);
    inner
}

pub fn run_history_tui(
    current_cwd: &str,
    current_host: &str,
    current_session: &str,
) -> Result<TuiResult, String> {
    run_history_tui_with_theme(
        current_cwd,
        current_host,
        current_session,
        &Theme::default_theme(),
        &[],
    )
}

/// Runs the fullscreen interactive history explorer TUI with active theme.
/// An entry whose result the session kept shows it in the preview.
pub fn run_history_tui_with_theme(
    current_cwd: &str,
    current_host: &str,
    current_session: &str,
    theme: &Theme,
    results: &[Arc<StoredResult>],
) -> Result<TuiResult, String> {
    if fshell_engine::is_test_mode() {
        return Ok(TuiResult::Cancel);
    }

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let stdin_fd = std::io::stdin().as_raw_fd();
        if unsafe { libc::isatty(stdin_fd) } == 0 {
            return Ok(TuiResult::Cancel);
        }
    }

    // Mouse capture is what turns the wheel and a click into scrolling.
    let _guard = FullscreenTerminalGuard::enter_capturing_mouse()
        .map_err(|e| format!("Failed to initialize terminal TUI: {e}"))?;
    let mut stdout = io::stdout();
    let backend = FshellBackend::new(&mut stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("Failed to create terminal: {e}"))?;
    terminal.clear().map_err(|e| e.to_string())?;

    let mut search = SearchBarState::new();
    let mut focus = FocusPane::Search;
    let mut filter_mode = FilterMode::Global;
    let mut selection = Selection::new();
    let mut preview = Preview::new();
    let mut list_scroll = ScrollState::new();
    let mut page = Page::new();
    let mut loader = PageLoader::start().ok();
    let mut sequence = 0u64;
    let mut status: Option<String> = None;
    let mut input = UnixEventSource::new();

    // Rectangles from the last draw, so the mouse knows what it is pointing at.
    let mut list_rows_rect = Rect::default();
    let mut preview_rect = Rect::default();
    let mut list_offset = 0usize;

    loop {
        // A finished read may have arrived; the draw below shows it.
        let mut worker_died = false;
        if let Some(loader) = &loader {
            match loader.try_answer() {
                Ok(Some(answer)) => match page.accept(answer) {
                    Some(error) => status = Some(format!("history unavailable: {error}")),
                    None => status = None,
                },
                Ok(None) => {}
                // The worker is gone: read on this thread from now on.
                Err(()) => worker_died = true,
            }
        }
        if worker_died {
            loader = None;
            page.waiting_for = None;
        }

        let rows = page.entries.len();
        selection.select(selection.index(), rows);

        let needed = !page.is_loading()
            && page.has_more
            && (rows == 0 || selection.index() + PAGE_LOOKAHEAD >= rows);
        if needed {
            sequence += 1;
            let request = PageRequest {
                sequence,
                filters: Filters {
                    command: Some(search.query.trim().to_string())
                        .filter(|query| !query.is_empty()),
                    cwd: (filter_mode == FilterMode::Cwd).then(|| current_cwd.to_string()),
                    session: (filter_mode == FilterMode::Session)
                        .then(|| current_session.to_string()),
                    host: (filter_mode == FilterMode::Host).then(|| current_host.to_string()),
                },
                after: page.after,
            };
            page.waiting_for = Some(sequence);
            let rejected = match &loader {
                Some(loader) => loader.request(request).err(),
                None => Some(request),
            };
            if let Some(request) = rejected {
                // No thread to answer on: read here rather than show nothing.
                if let Some(error) = page.accept(request.run()) {
                    status = Some(format!("history unavailable: {error}"));
                }
            }
        }

        terminal
            .draw(|frame| {
                let size = frame.area();
                if size.width < 10 || size.height < 6 {
                    return;
                }

                let outer_block = Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(theme::border_style(theme))
                    .title(" History Explorer ")
                    .title_style(theme::title_style(theme));
                let inner = outer_block.inner(size);
                frame.render_widget(outer_block, size);

                // Search bar, divider, panes, divider, footer.
                let sections = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(1),
                        Constraint::Length(1),
                        Constraint::Min(4),
                        Constraint::Length(1),
                        Constraint::Length(1),
                    ])
                    .split(inner);

                // Search bar, with the active filter on the right.
                let filter_label = format!("Filter: {} ", filter_mode.name());
                let filter_width = filter_label.width() as u16;
                let search_width = sections[0].width.saturating_sub(filter_width + 2);
                search.render(
                    Rect::new(sections[0].x, sections[0].y, search_width, 1),
                    frame.buffer_mut(),
                    theme,
                    "/ ",
                    "Type to search history...",
                    focus == FocusPane::Search,
                );
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled("Filter: ", theme::muted_style(theme)),
                        Span::styled(filter_mode.name(), theme::title_style(theme)),
                    ])),
                    Rect::new(
                        sections[0].x + sections[0].width.saturating_sub(filter_width),
                        sections[0].y,
                        filter_width,
                        1,
                    ),
                );

                let divider = "─".repeat(inner.width as usize);
                for index in [1, 3] {
                    frame.render_widget(
                        Paragraph::new(Span::styled(&divider, theme::border_style(theme))),
                        sections[index],
                    );
                }

                let panes = Layout::default()
                    .direction(Direction::Horizontal)
                    .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
                    .split(sections[2]);
                let list_area = panes[0];
                let preview_area = panes[1];

                list_rows_rect = render_list(
                    frame,
                    list_area,
                    &page,
                    &mut selection,
                    &mut list_scroll,
                    focus == FocusPane::List,
                    theme,
                );
                list_offset = selection.state.offset();

                preview_rect = render_preview(
                    frame,
                    preview_area,
                    page.selected(&selection),
                    results,
                    &mut preview,
                    focus == FocusPane::Preview,
                    theme,
                );

                // Hints describe the pane that has the keys, so the footer
                // never promises a keystroke the current focus swallows.
                let mut hints = vec![KeyHint::new("Enter", "Run"), KeyHint::new("e", "Edit")];
                match focus {
                    FocusPane::Search => hints.push(KeyHint::new("Tab", "List")),
                    FocusPane::List => {
                        hints.push(KeyHint::new("j/k", "Move"));
                        hints.push(KeyHint::new("g/G", "Ends"));
                    }
                    FocusPane::Preview => {
                        hints.push(KeyHint::new("j/k", "Scroll"));
                    }
                }
                hints.push(KeyHint::new("Ctrl-R", "Filter"));
                hints.push(KeyHint::new("Esc", "Quit"));
                let footer = StatusFooter::new(theme, &hints);
                let left = match &status {
                    Some(status) => Span::styled(status.clone(), theme::status_error_style(theme)),
                    None => Span::styled(
                        format!("Focus: {}", focus.name()),
                        theme::title_style(theme),
                    ),
                };
                footer
                    .with_status(left)
                    .render(sections[4], frame.buffer_mut());
            })
            .map_err(|e| format!("Failed to draw UI: {e}"))?;

        let list_height = list_rows_rect.height as usize;
        let event = match input
            .poll(std::time::Duration::from_millis(100))
            .map_err(|error| error.to_string())?
        {
            InputPoll::Event(event) => event,
            InputPoll::Timeout => continue,
            InputPoll::Closed => return Ok(TuiResult::Cancel),
        };

        match event {
            InputEvent::Mouse(mouse) => {
                // The wheel scrolls the pane it points at, whichever one has
                // the keys; a wheel that silently does nothing is what a user
                // reads as "scrolling is broken".
                let wheel = match mouse.action {
                    MouseAction::ScrollUp => Some(-(WHEEL_STEP as isize)),
                    MouseAction::ScrollDown => Some(WHEEL_STEP as isize),
                    _ => None,
                };
                if let Some(delta) = wheel {
                    if inside(preview_rect, &mouse) {
                        preview.scroll.apply(delta);
                    } else {
                        focus = FocusPane::List;
                        let rows = page.entries.len();
                        selection.step(delta, rows);
                    }
                } else if mouse.action == MouseAction::Down(MouseButton::Left)
                    && inside(list_rows_rect, &mouse)
                {
                    let row = list_offset + mouse.row.saturating_sub(list_rows_rect.y) as usize;
                    selection.select(row, page.entries.len());
                    focus = FocusPane::List;
                }
                continue;
            }
            InputEvent::Key(key) => {
                if key.action == KeyAction::Release {
                    continue;
                }

                if key.modifiers.contains(Modifiers::CONTROL)
                    && let Key::Character(character) = key.key
                {
                    match character {
                        'c' => return Ok(TuiResult::Cancel),
                        'r' => {
                            filter_mode = filter_mode.next();
                            page.reset();
                            selection.restart();
                            continue;
                        }
                        'e' => {
                            if let Some(entry) = page.selected(&selection) {
                                return Ok(TuiResult::Edit(entry.command.clone()));
                            }
                            continue;
                        }
                        _ => {}
                    }
                }

                match key.key {
                    Key::Tab => {
                        focus = if key.modifiers.contains(Modifiers::SHIFT) {
                            focus.prev()
                        } else {
                            focus.next()
                        };
                        continue;
                    }
                    Key::BackTab => {
                        focus = focus.prev();
                        continue;
                    }
                    Key::Enter => {
                        return Ok(match page.selected(&selection) {
                            Some(entry) => TuiResult::Execute(entry.command.clone()),
                            None => TuiResult::Cancel,
                        });
                    }
                    Key::Escape => return Ok(TuiResult::Cancel),
                    _ => {}
                }

                let rows = page.entries.len();

                // Inside the search bar a plain `e` is a letter, not a verb.
                if focus != FocusPane::Search && matches!(key.key, Key::Character('e' | 'E')) {
                    if let Some(entry) = page.selected(&selection) {
                        return Ok(TuiResult::Edit(entry.command.clone()));
                    }
                    continue;
                }

                match focus {
                    FocusPane::Search => match key.key {
                        Key::Down | Key::PageDown => {
                            if key.key == Key::PageDown {
                                selection.page(list_height, true, rows);
                            }
                            focus = FocusPane::List;
                        }
                        _ => {
                            if search.handle_key(&key) {
                                page.reset();
                                selection.restart();
                            }
                        }
                    },
                    FocusPane::List => match key.key {
                        Key::Character('/') => focus = FocusPane::Search,
                        Key::Up | Key::Character('k') => selection.step(-1, rows),
                        Key::Down | Key::Character('j') => selection.step(1, rows),
                        Key::PageUp => selection.page(list_height, false, rows),
                        Key::PageDown => selection.page(list_height, true, rows),
                        Key::Home | Key::Character('g') => selection.newest(),
                        Key::End | Key::Character('G') => selection.oldest(rows),
                        _ => {}
                    },
                    FocusPane::Preview => match key.key {
                        Key::Character('/') => focus = FocusPane::Search,
                        Key::Up | Key::Character('k') => preview.scroll.apply(-1),
                        Key::Down | Key::Character('j') => preview.scroll.apply(1),
                        Key::PageUp => preview.scroll.page_up(),
                        Key::PageDown => preview.scroll.page_down(),
                        Key::Home | Key::Character('g') => preview.scroll.scroll_to_top(),
                        Key::End | Key::Character('G') => preview.scroll.scroll_to_bottom(),
                        _ => {}
                    },
                }
            }
            InputEvent::Paste(_) | InputEvent::Resize { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64) -> HistoryEntry {
        HistoryEntry {
            id,
            command: format!("command {id}"),
            cwd: "/w".into(),
            timestamp_ms: id,
            duration_ms: Some(1),
            exit_code: Some(0),
            hostname: "h".into(),
            username: "u".into(),
            session_id: "s".into(),
            invocation: fshell_history::Invocation::Interactive,
        }
    }

    fn answer(sequence: u64, entries: Vec<HistoryEntry>, has_more: bool) -> PageAnswer {
        PageAnswer {
            sequence,
            result: Ok(fshell_history::HistoryPage { entries, has_more }),
        }
    }

    #[test]
    fn an_answer_to_a_superseded_request_is_ignored() {
        let mut page = Page::new();
        page.waiting_for = Some(2);

        assert!(page.accept(answer(1, vec![entry(1)], true)).is_none());

        assert!(page.entries.is_empty(), "the stale page never lands");
        assert_eq!(page.waiting_for, Some(2), "the newer request still waits");
    }

    #[test]
    fn pages_append_and_move_the_cursor() {
        let mut page = Page::new();
        page.waiting_for = Some(1);
        assert!(
            page.accept(answer(1, vec![entry(9), entry(8)], true))
                .is_none()
        );
        assert_eq!(page.entries.len(), 2);
        assert_eq!(
            page.after,
            Some(HistoryCursor {
                timestamp_ms: 8,
                id: 8
            })
        );
        assert!(page.has_more);

        page.waiting_for = Some(2);
        assert!(page.accept(answer(2, vec![entry(7)], false)).is_none());
        assert_eq!(page.entries.len(), 3, "a page adds to what is shown");
        assert!(!page.has_more);
        assert_eq!(
            page.after,
            Some(HistoryCursor {
                timestamp_ms: 7,
                id: 7
            })
        );
    }

    #[test]
    fn a_failed_read_stops_paging_and_reports_why() {
        let mut page = Page::new();
        page.waiting_for = Some(1);

        let error = page.accept(PageAnswer {
            sequence: 1,
            result: Err("database is locked".into()),
        });

        assert_eq!(error.as_deref(), Some("database is locked"));
        assert!(!page.has_more, "a failed read must not keep asking");
        assert!(!page.is_loading());
    }

    #[test]
    fn stepping_stops_at_both_ends() {
        let mut selection = Selection::new();

        selection.step(-1, 10);
        assert_eq!(selection.index(), 0, "the newest row has nothing above it");

        selection.step(3, 10);
        assert_eq!(selection.index(), 3);

        selection.step(100, 10);
        assert_eq!(
            selection.index(),
            9,
            "moving past the oldest row stays on it"
        );
    }

    #[test]
    fn a_filter_change_that_shrinks_the_rows_clamps_the_selection() {
        let mut selection = Selection::new();
        selection.step(5, 10);
        assert_eq!(selection.index(), 5);

        selection.select(selection.index(), 2);
        assert_eq!(selection.index(), 1);

        selection.select(selection.index(), 0);
        assert_eq!(
            selection.index(),
            0,
            "an empty result has no selection to keep"
        );
    }

    #[test]
    fn paging_keeps_one_row_of_context() {
        let mut selection = Selection::new();
        selection.step(4, 100);

        selection.page(10, true, 100);
        assert_eq!(selection.index(), 13, "a screenful minus the context row");
        selection.page(10, false, 100);
        assert_eq!(selection.index(), 4);
    }

    #[test]
    fn every_row_is_full_width_so_the_durations_line_up() {
        let theme = Theme::default_theme();
        for command in ["ls", "a considerably longer command line that is cut"] {
            let mut row = entry(1);
            row.command = command.to_string();
            let line = row_line(&row, 40, &theme);
            assert_eq!(line.width(), 40, "{command:?} fills the row");
        }
    }

    #[test]
    fn the_duration_column_has_a_fixed_width() {
        assert_eq!(duration_label(None).width(), DURATION_WIDTH);
        assert_eq!(duration_label(Some(7)).width(), DURATION_WIDTH);
        assert_eq!(duration_label(Some(65_000)).width(), DURATION_WIDTH);
        assert_eq!(duration_label(Some(65_000)).trim(), "65.0s");
    }

    #[test]
    fn a_multiline_command_fills_one_row() {
        let row = command_row("cat <<EOF\nhello\nEOF", 40);
        assert_eq!(row, "cat <<EOF hello EOF");
        assert!(!row.contains('\n'));
    }

    #[test]
    fn a_long_command_is_cut_to_the_row() {
        let command = "echo ".to_string() + &"x".repeat(200);
        let row = command_row(&command, 20);
        assert_eq!(row.width(), 20);
        assert!(row.ends_with('…'));
    }

    #[test]
    fn wrapping_keeps_typed_line_breaks_and_the_row_width() {
        let rows = wrap_to_width("one\ntwo three", 5);
        assert_eq!(rows, vec!["one", "two t", "hree"]);

        let wide = wrap_to_width("日本語", 4);
        assert_eq!(wide, vec!["日本", "語"], "a wide character is never split");
    }

    /// Draws the list into an off-screen terminal and answers with its rows.
    fn drawn_rows(
        entries: &[HistoryEntry],
        selection: &mut Selection,
        height: u16,
    ) -> (Vec<String>, usize) {
        let mut terminal =
            Terminal::new(ratatui::backend::TestBackend::new(40, height)).expect("a test terminal");
        let mut page = Page::new();
        page.entries = entries.to_vec();
        let mut scroll = ScrollState::new();
        let theme = Theme::default_theme();
        terminal
            .draw(|frame| {
                render_list(
                    frame,
                    frame.area(),
                    &page,
                    selection,
                    &mut scroll,
                    true,
                    &theme,
                );
            })
            .expect("the list draws");
        let buffer = terminal.backend().buffer().clone();
        let rows = (0..height)
            .map(|y| {
                (0..40)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect();
        (rows, selection.state.offset())
    }

    #[test]
    fn the_window_follows_the_selection_instead_of_dragging_it_back() {
        let entries: Vec<HistoryEntry> = (0..40).map(entry).collect();
        let mut selection = Selection::new();
        selection.step(25, entries.len());

        let (rows, offset) = drawn_rows(&entries, &mut selection, 12);
        let selected_row = rows
            .iter()
            .position(|row| row.contains("command 25"))
            .expect("the selected row is on screen");

        assert!(
            rows[selected_row].starts_with('❯'),
            "the highlight sits on the selected row:\n{}",
            rows.join("\n")
        );
        assert!(
            !rows.iter().any(|row| row.contains("command 0 ")),
            "the first row scrolled out of the window:\n{}",
            rows.join("\n")
        );
        assert_eq!(
            offset,
            25 - rows.len() + 2,
            "the rows end with the selection"
        );
    }
}
