// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, Value, ValueKind,
};
use fshell_engine::descriptors::Descriptor;
use fshell_engine::read_input::{
    DescriptorLines, LineSource, LogicalLine, assign_read_line, read_logical_line,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_terminal::input::{InputEvent, InputPoll, Key, UnixEventSource};
use std::time::Duration;

pub static READ: CommandSpec = CommandSpec {
    name: "read",
    aliases: &[],
    summary: "Read a line into variables",
    description: "Reads one logical line from the pipeline feeding it, or else from standard \
        input, and assigns it as the POSIX utility does: split into fields at `$IFS`, one \
        per NAME with the rest of the line in the last, or the whole line in `REPLY` when \
        no NAME is given. A backslash joins the next line and escapes the character after \
        it unless `-r` is given. It outputs nothing; its status is 1 at the end of input or \
        when the timeout passes.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag::switch(
                "raw",
                Some('r'),
                None,
                "A backslash is an ordinary character",
            ),
            Flag::switch(
                "silent",
                Some('s'),
                None,
                "Do not echo what is typed at a terminal",
            ),
            Flag {
                id: "prompt",
                short: Some('p'),
                long: None,
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "PROMPT",
                    kind: ValueKind::Text,
                }),
                description: "Show PROMPT on standard error first, when reading a terminal",
            },
            Flag {
                id: "timeout",
                short: Some('t'),
                long: None,
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "SECONDS",
                    kind: ValueKind::Custom {
                        expected: "a non-negative number of seconds",
                        convert: seconds,
                    },
                }),
                description: "Give up after SECONDS, which may be fractional",
            },
        ],
        rest: Some(Positional {
            name: "NAME",
            kind: ValueKind::Text,
            description: "A variable to assign a field to",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "read -r name rest < notes.txt",
            explanation: "The first word of the first line in `name`, the rest in `rest`.",
        },
        Example {
            input: "read -s -p 'token: ' token",
            explanation: "Ask for a value without echoing it.",
        },
    ],
    related: &["printf"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

fn seconds(value: &Val) -> Option<Val> {
    let seconds = match value {
        Val::Int(n) => *n as f64,
        Val::Float(f) => *f,
        other => other.to_text().parse::<f64>().ok()?,
    };
    (seconds.is_finite() && seconds >= 0.0).then_some(Val::Float(seconds))
}

pub fn read_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let raw = args.flag("raw");
    let silent = args.flag("silent");
    let prompt = args.text("prompt").map(str::to_string);
    let timeout = match args.value("timeout") {
        Some(Val::Float(seconds)) => Some(Duration::from_secs_f64(*seconds)),
        _ => None,
    };
    let names: Vec<String> = args.rest().iter().map(Val::to_text).collect();

    let env = env.clone();
    tokio::spawn(async move {
        // The stage lasts until the line is assigned: holding the (unused)
        // output sender is what keeps the statement from finishing first.
        let _stage_open = tx;
        let reading = async {
            match in_rx {
                Some(rx) => read_logical_line(&mut ChannelLines::new(rx), raw).await,
                None if silent && unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 => {
                    let deadline = timeout.map(|limit| std::time::Instant::now() + limit);
                    tokio::task::spawn_blocking(move || read_line_silent(deadline))
                        .await
                        .map_err(std::io::Error::other)?
                        .map(|text| LogicalLine {
                            text,
                            terminated: true,
                        })
                }
                None => {
                    // A line read needs the terminal's own discipline: the
                    // session holds it raw for the line editor, which is not
                    // reading while this command runs.
                    let _cooked = fshell_engine::cook_terminal_for_reading()?;
                    // A prompt is for a person at a terminal, on stderr as in
                    // other shells, so it never mixes into captured output.
                    if let Some(prompt) = &prompt
                        && unsafe { libc::isatty(libc::STDIN_FILENO) } == 1
                    {
                        eprint!("{prompt}");
                    }
                    let stdin = Descriptor::Process(libc::STDIN_FILENO);
                    read_logical_line(&mut DescriptorLines(&stdin), raw).await
                }
            }
        };
        let line = match timeout {
            Some(limit) => match tokio::time::timeout(limit, reading).await {
                Ok(line) => line,
                Err(_) => Ok(LogicalLine {
                    text: String::new(),
                    terminated: false,
                }),
            },
            None => reading.await,
        };
        match line {
            Ok(line) => {
                if assign_read_line(&env, &names, line) != 0 {
                    env.record_command_failure(Diagnostic::condition_false());
                }
            }
            Err(error) => {
                env.record_command_failure(Diagnostic::for_code(
                    ErrorCode::IoError,
                    format!("read: {error}"),
                ));
            }
        }
    });

    Ok(())
}

/// Lines assembled from a pipeline's payloads: a record is one line, bytes
/// are split at newlines.
struct ChannelLines {
    rx: PipeStream,
    pending: Vec<u8>,
    closed: bool,
}

impl ChannelLines {
    fn new(rx: PipeStream) -> Self {
        Self {
            rx,
            pending: Vec::new(),
            closed: false,
        }
    }
}

impl LineSource for ChannelLines {
    async fn next_line(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(end) = self.pending.iter().position(|&b| b == b'\n') {
                return Ok(Some(self.pending.drain(..=end).collect()));
            }
            if self.closed {
                return Ok((!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending)));
            }
            match self.rx.recv().await {
                Some(PipelinePayload::Data(value)) => {
                    self.pending.extend_from_slice(value.to_text().as_bytes());
                    self.pending.push(b'\n');
                }
                Some(PipelinePayload::Bytes(bytes)) => self.pending.extend_from_slice(&bytes),
                Some(PipelinePayload::Control(_)) => {}
                None => self.closed = true,
            }
        }
    }
}

/// Read a line from the terminal without echoing it (`read -s`), giving up
/// at `deadline`. Blocking: run it on the blocking pool.
fn read_line_silent(deadline: Option<std::time::Instant>) -> std::io::Result<String> {
    // Keys are decoded here, so the terminal must be raw whether or not a
    // session already holds it that way.
    let _raw = fshell_engine::raw_terminal_for_reading()?;
    let mut line = String::new();
    let mut input = UnixEventSource::new();
    let result = loop {
        if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
            break Ok(String::new());
        }
        let key = match input.poll(Duration::from_millis(100)) {
            Ok(InputPoll::Event(InputEvent::Key(key))) => key,
            Ok(InputPoll::Event(_) | InputPoll::Timeout) => continue,
            Ok(InputPoll::Closed) => {
                break Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
            }
            Err(error) => break Err(std::io::Error::other(error)),
        };
        match key.key {
            Key::Enter => break Ok(line),
            Key::Escape => break Ok(String::new()),
            Key::Backspace => {
                line.pop();
            }
            Key::Character(c) => line.push(c),
            _ => {}
        }
    };
    // The user's Enter was not echoed; end the line on the terminal.
    eprintln!();
    result
}
