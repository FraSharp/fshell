//! A program running on a pseudo-terminal, observed as a user sees it.
//!
//! The child is the session leader with the pty as its controlling terminal and
//! receives exactly the environment of the `ProcessCommand` it was built from.
//! A background thread feeds everything the child writes to a `vt100` parser and
//! answers cursor-position requests from the parsed screen, because interactive
//! programs query the terminal before they draw. Waits are condition-variable
//! waits against deadlines. Dropping a session kills the child's process group
//! and reaps the child; descendants that left that group are not tracked.

use crate::process::ProcessCommand;
use portable_pty::{CommandBuilder, ExitStatus, MasterPty, PtyPair, PtySize, native_pty_system};
use std::io::{self, Read, Write};
use std::num::NonZeroU16;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const DEFAULT_ROWS: u16 = 24;
const DEFAULT_COLUMNS: u16 = 100;
const CURSOR_POSITION_REQUEST: &[u8] = b"\x1b[6n";
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// A key whose bytes depend on no terminal mode a specification cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    CtrlC,
    CtrlD,
    Enter,
    Tab,
    Escape,
    Backspace,
    Up,
    Down,
    Left,
    Right,
}

impl Key {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Key::CtrlC => b"\x03",
            Key::CtrlD => b"\x04",
            Key::Enter => b"\r",
            Key::Tab => b"\t",
            Key::Escape => b"\x1b",
            Key::Backspace => b"\x7f",
            Key::Up => b"\x1b[A",
            Key::Down => b"\x1b[B",
            Key::Right => b"\x1b[C",
            Key::Left => b"\x1b[D",
        }
    }
}

/// A command to run on a pty. Create one with `ShellFixture::terminal`.
#[derive(Debug)]
pub struct TerminalCommand {
    command: ProcessCommand,
    rows: u16,
    columns: u16,
}

impl TerminalCommand {
    pub fn new(command: ProcessCommand) -> Self {
        Self {
            command,
            rows: DEFAULT_ROWS,
            columns: DEFAULT_COLUMNS,
        }
    }

    pub fn arg(mut self, arg: impl AsRef<std::ffi::OsStr>) -> Self {
        self.command = self.command.arg(arg);
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        self.command = self.command.args(args);
        self
    }

    pub fn env(
        mut self,
        key: impl AsRef<std::ffi::OsStr>,
        value: impl AsRef<std::ffi::OsStr>,
    ) -> Self {
        self.command = self.command.env(key, value);
        self
    }

    pub fn size(mut self, rows: u16, columns: u16) -> Self {
        self.rows = rows;
        self.columns = columns;
        self
    }

    pub fn spawn(self) -> io::Result<Terminal> {
        let (rows, columns) = dimensions(self.rows, self.columns)?;
        let PtyPair { slave, master } = native_pty_system()
            .openpty(pty_size(rows, columns))
            .map_err(io::Error::other)?;
        let mut builder = CommandBuilder::new(self.command.program());
        builder.args(self.command.arguments());
        builder.env_clear();
        for (key, value) in self.command.environment() {
            builder.env(key, value);
        }
        builder.cwd(self.command.working_directory());
        let mut child = slave.spawn_command(builder).map_err(io::Error::other)?;
        drop(slave);
        let pid = child
            .process_id()
            .ok_or_else(|| io::Error::other("the pty child has no process id"))?;
        let reader = master.try_clone_reader().map_err(io::Error::other)?;
        let writer = Arc::new(Mutex::new(master.take_writer().map_err(io::Error::other)?));
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                parser: vt100::Parser::new_with_callbacks(
                    rows,
                    columns,
                    0,
                    IndexRequests::default(),
                ),
                raw: Vec::new(),
                closed: false,
                status: None,
            }),
            changed: Condvar::new(),
        });
        let reader = {
            let shared = Arc::clone(&shared);
            let writer = Arc::clone(&writer);
            std::thread::Builder::new()
                .name("terminal-reader".into())
                .spawn(move || read_output(reader, &shared, &writer))?
        };
        let waiter = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("terminal-waiter".into())
                .spawn(move || {
                    let status = child.wait().map_err(|error| error.to_string());
                    lock(&shared.state).status = Some(status);
                    shared.changed.notify_all();
                })?
        };
        Ok(Terminal {
            shared,
            writer,
            master,
            pid,
            reader: Some(reader),
            waiter: Some(waiter),
        })
    }
}

/// `vt100` ignores IND (`ESC D`), which every real terminal obeys by moving the
/// cursor down a row, scrolling at the bottom margin. It reports the sequence as
/// unhandled, and the session performs it as the line feed the parser already
/// implements, which also moves down without touching the column.
#[derive(Default)]
struct IndexRequests(bool);

impl vt100::Callbacks for IndexRequests {
    fn unhandled_escape(
        &mut self,
        _: &mut vt100::Screen,
        intermediate: Option<u8>,
        _: Option<u8>,
        byte: u8,
    ) {
        self.0 |= intermediate.is_none() && byte == b'D';
    }
}

struct State {
    parser: vt100::Parser<IndexRequests>,
    raw: Vec<u8>,
    closed: bool,
    status: Option<Result<ExitStatus, String>>,
}

impl State {
    fn feed(&mut self, bytes: &[u8]) {
        self.raw.extend_from_slice(bytes);
        for byte in bytes {
            self.parser.process(std::slice::from_ref(byte));
            if std::mem::take(&mut self.parser.callbacks_mut().0) {
                self.parser.process(b"\n");
            }
        }
    }

    fn screen_text(&self) -> String {
        visible_text(self.parser.screen())
    }
}

/// The rows of `screen` as the user sees them: trailing spaces trimmed on each
/// row and blank rows after the last drawn one dropped, joined by `\n`.
pub fn visible_text(screen: &vt100::Screen) -> String {
    let (_, columns) = screen.size();
    let mut rows: Vec<String> = screen
        .rows(0, columns.get())
        .map(|row| row.trim_end().to_owned())
        .collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows.join("\n")
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// A running program and the screen it has drawn so far.
pub struct Terminal {
    shared: Arc<Shared>,
    writer: SharedWriter,
    master: Box<dyn MasterPty + Send>,
    pid: u32,
    reader: Option<JoinHandle<()>>,
    waiter: Option<JoinHandle<()>>,
}

impl Terminal {
    pub fn process_id(&self) -> u32 {
        self.pid
    }

    pub fn send_bytes(&self, bytes: &[u8]) -> io::Result<()> {
        let mut writer = lock(&self.writer);
        writer.write_all(bytes)?;
        writer.flush()
    }

    pub fn send_text(&self, text: &str) -> io::Result<()> {
        self.send_bytes(text.as_bytes())
    }

    /// Type `text` and press Enter.
    pub fn send_line(&self, text: &str) -> io::Result<()> {
        self.send_text(text)?;
        self.press(Key::Enter)
    }

    pub fn press(&self, key: Key) -> io::Result<()> {
        self.send_bytes(key.bytes())
    }

    /// The screen as `visible_text` renders it.
    pub fn screen_text(&self) -> String {
        lock(&self.shared.state).screen_text()
    }

    /// Every byte the child has written, escape sequences included.
    pub fn raw_output(&self) -> Vec<u8> {
        lock(&self.shared.state).raw.clone()
    }

    /// Block until `condition` holds for the screen. The error carries the
    /// screen contents, whether the deadline passed or the child closed the
    /// terminal first.
    pub fn wait_for(
        &self,
        mut condition: impl FnMut(&vt100::Screen) -> bool,
        timeout: Duration,
    ) -> io::Result<()> {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.shared.state);
        loop {
            if condition(state.parser.screen()) {
                return Ok(());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if state.closed {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "the terminal closed before the screen condition held; screen:\n{}",
                        state.screen_text()
                    ),
                ));
            }
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the screen condition did not hold within {timeout:?}; screen:\n{}",
                        state.screen_text()
                    ),
                ));
            }
            state = wait(&self.shared.changed, state, remaining);
        }
    }

    /// Block until some visible row contains `needle`.
    pub fn wait_for_text(&self, needle: &str, timeout: Duration) -> io::Result<()> {
        self.wait_for(|screen| screen.contents().contains(needle), timeout)
            .map_err(|error| {
                io::Error::new(error.kind(), format!("waiting for {needle:?}: {error}"))
            })
    }

    /// Block until the child exits, then give its remaining output a bounded
    /// moment to reach the screen.
    pub fn wait_for_exit(&self, timeout: Duration) -> io::Result<ExitStatus> {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.shared.state);
        let status = loop {
            if let Some(status) = &state.status {
                break status.clone().map_err(io::Error::other)?;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "the child did not exit within {timeout:?}; screen:\n{}",
                        state.screen_text()
                    ),
                ));
            }
            state = wait(&self.shared.changed, state, remaining);
        };
        let drained = Instant::now() + DRAIN_GRACE;
        while !state.closed {
            let remaining = drained.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            state = wait(&self.shared.changed, state, remaining);
        }
        Ok(status)
    }

    /// Change the terminal size; the child receives SIGWINCH.
    pub fn resize(&self, rows: u16, columns: u16) -> io::Result<()> {
        let (rows, columns) = dimensions(rows, columns)?;
        self.master
            .resize(pty_size(rows, columns))
            .map_err(io::Error::other)?;
        lock(&self.shared.state).parser.set_size(rows, columns);
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if lock(&self.shared.state).status.is_none() {
            // SAFETY: the child leads its own session and group, so the negated
            // pid never names the caller's group. The child is unreaped until
            // the waiter thread finishes, so the pid cannot have been reused.
            // Failures mean the target already exited.
            unsafe {
                libc::kill(-(self.pid as libc::pid_t), libc::SIGKILL);
                libc::kill(self.pid as libc::pid_t, libc::SIGKILL);
            }
        }
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
        let mut state = lock(&self.shared.state);
        let deadline = Instant::now() + DRAIN_GRACE;
        while !state.closed {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            state = wait(&self.shared.changed, state, remaining);
        }
        let closed = state.closed;
        drop(state);
        if closed && let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn read_output(mut reader: Box<dyn Read + Send>, shared: &Shared, writer: &SharedWriter) {
    let mut buffer = [0u8; 4096];
    let mut matched = 0;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut replies = Vec::new();
        {
            let mut state = lock(&shared.state);
            let mut start = 0;
            for (index, &byte) in buffer[..count].iter().enumerate() {
                matched = advance(matched, byte);
                if matched == CURSOR_POSITION_REQUEST.len() {
                    matched = 0;
                    state.feed(&buffer[start..=index]);
                    start = index + 1;
                    let (row, column) = state.parser.screen().cursor_position();
                    replies
                        .extend_from_slice(format!("\x1b[{};{}R", row + 1, column + 1).as_bytes());
                }
            }
            state.feed(&buffer[start..count]);
        }
        shared.changed.notify_all();
        if !replies.is_empty() {
            let mut writer = lock(writer);
            let _ = writer.write_all(&replies).and_then(|()| writer.flush());
        }
    }
    lock(&shared.state).closed = true;
    shared.changed.notify_all();
}

/// Advance the match of `CURSOR_POSITION_REQUEST`, which has no proper prefix
/// that is also a suffix, so a mismatch only ever restarts at the escape byte.
fn advance(matched: usize, byte: u8) -> usize {
    if byte == CURSOR_POSITION_REQUEST[matched] {
        matched + 1
    } else if byte == CURSOR_POSITION_REQUEST[0] {
        1
    } else {
        0
    }
}

fn dimensions(rows: u16, columns: u16) -> io::Result<(NonZeroU16, NonZeroU16)> {
    match (NonZeroU16::new(rows), NonZeroU16::new(columns)) {
        (Some(rows), Some(columns)) => Ok((rows, columns)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a terminal needs at least one row and one column",
        )),
    }
}

fn pty_size(rows: NonZeroU16, columns: NonZeroU16) -> PtySize {
    PtySize {
        rows: rows.get(),
        cols: columns.get(),
        pixel_width: 0,
        pixel_height: 0,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn wait<'a>(
    changed: &Condvar,
    state: MutexGuard<'a, State>,
    timeout: Duration,
) -> MutexGuard<'a, State> {
    changed
        .wait_timeout(state, timeout)
        .unwrap_or_else(PoisonError::into_inner)
        .0
}
