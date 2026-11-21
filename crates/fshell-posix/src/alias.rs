// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX alias substitution (XCU 2.3.1).
//!
//! A shell reads one complete command at a time and substitutes aliases while
//! it reads, so a definition takes effect for the lines after it and never for
//! the command that holds it. [`Commands`] gives the evaluator that order: it
//! hands out the parsed program's commands as they are, and as soon as the
//! alias table holds an entry it re-reads the rest of the source one complete
//! command at a time, substituting at command words, before each is run. A
//! program with no source text, a child shell's, was read by its parent and
//! runs as it stands.
//!
//! The table is `Env::aliases`, which the native and POSIX `alias` builtins
//! both write; each engine substitutes a value as its own syntax.

use std::borrow::Cow;
use std::collections::VecDeque;

use brush_parser::ast::CompleteCommand;
use brush_parser::{Token, parse_tokens, uncached_tokenize_str};
use fshell_engine::{EngineError, Env};

use crate::parser::{ParsedScript, posix_parser_options};

/// The complete commands of a script, in the order they are to be run.
pub(crate) struct Commands<'a> {
    parsed: &'a ParsedScript,
    /// Commands handed out so far.
    consumed: usize,
    /// Set once the alias table is non-empty; from then on it supplies them.
    reader: Option<Reader>,
    queued: VecDeque<CompleteCommand>,
}

impl<'a> Commands<'a> {
    pub(crate) fn new(parsed: &'a ParsedScript) -> Self {
        Self {
            parsed,
            consumed: 0,
            reader: None,
            queued: VecDeque::new(),
        }
    }

    /// The next complete command, read with the aliases defined right now.
    pub(crate) fn next_command(
        &mut self,
        env: &Env,
    ) -> Result<Option<Cow<'a, CompleteCommand>>, EngineError> {
        if self.reader.is_none() && !self.parsed.source.is_empty() && !env.aliases.read().is_empty()
        {
            let mut reader = Reader::new(&self.parsed.source)?;
            for _ in 0..self.consumed {
                reader.skip(&mut self.queued)?;
            }
            self.reader = Some(reader);
        }
        let Some(reader) = self.reader.as_mut() else {
            let command = self.parsed.program.complete_commands.get(self.consumed);
            self.consumed += usize::from(command.is_some());
            return Ok(command.map(Cow::Borrowed));
        };
        loop {
            if let Some(command) = self.queued.pop_front() {
                return Ok(Some(Cow::Owned(command)));
            }
            if !reader.read(Some(env), &mut self.queued)? {
                return Ok(None);
            }
        }
    }
}

/// The source's tokens, read a line at a time into complete commands.
struct Reader {
    tokens: std::vec::IntoIter<Token>,
}

impl Reader {
    fn new(source: &str) -> Result<Self, EngineError> {
        let tokens = uncached_tokenize_str(source, &posix_parser_options().tokenizer_options())
            .map_err(|error| syntax_error(format!("syntax error: {error}")))?;
        Ok(Self {
            tokens: tokens.into_iter(),
        })
    }

    /// Read past one complete command without substituting.
    fn skip(&mut self, queued: &mut VecDeque<CompleteCommand>) -> Result<(), EngineError> {
        while queued.is_empty() {
            if !self.read(None, queued)? {
                break;
            }
        }
        queued.pop_front();
        Ok(())
    }

    /// Read lines until they parse as complete commands, queueing them.
    /// `false` once the source is exhausted.
    fn read(
        &mut self,
        env: Option<&Env>,
        queued: &mut VecDeque<CompleteCommand>,
    ) -> Result<bool, EngineError> {
        let mut scan = Scan::new(env);
        let mut buffer: Vec<Token> = Vec::new();
        let options = posix_parser_options();
        loop {
            let before = buffer.len();
            for token in self.tokens.by_ref() {
                let line_ends = matches!(&token, Token::Operator(text, _) if text == "\n");
                scan.feed(token, &mut buffer)?;
                if line_ends {
                    break;
                }
            }
            if buffer.len() == before {
                return if buffer.is_empty() {
                    Ok(false)
                } else {
                    Err(syntax_error(
                        "syntax error: unexpected end of file".to_string(),
                    ))
                };
            }
            match parse_tokens(&buffer, &options) {
                Ok(program) => {
                    queued.extend(program.complete_commands);
                    return Ok(true);
                }
                Err(brush_parser::ParseError::ParsingAtEndOfInput) => {}
                Err(_) => return Err(syntax_error("syntax error".to_string())),
            }
        }
    }
}

fn syntax_error(message: String) -> EngineError {
    EngineError::PosixSyntax {
        message,
        span: None,
    }
}

/// Where a token sits in the grammar, as far as alias substitution needs: the
/// words that are command names, which are the only ones it rewrites.
struct Scan<'e> {
    env: Option<&'e Env>,
    /// The next word begins a simple command.
    command: bool,
    /// The previous alias value ended in a blank, so the next word is checked
    /// too.
    after_blank: bool,
    /// Words still to pass over: the target of a redirection (and, for a
    /// here-document, its body and closing tag).
    skip: u8,
    /// A digits-only word just passed, and where it ended: a descriptor number
    /// when a redirection follows it directly, and then not a command word.
    descriptor: Option<(usize, bool)>,
    /// A `case` is waiting for its `in`.
    awaiting_in: bool,
    /// Reading `case` patterns, whose words and `|` are not commands.
    pattern: bool,
    /// The aliases being substituted, which are not substituted again.
    active: Vec<String>,
}

impl<'e> Scan<'e> {
    fn new(env: Option<&'e Env>) -> Self {
        Self {
            env,
            command: true,
            after_blank: false,
            skip: 0,
            descriptor: None,
            awaiting_in: false,
            pattern: false,
            active: Vec::new(),
        }
    }

    fn feed(&mut self, token: Token, out: &mut Vec<Token>) -> Result<(), EngineError> {
        match token {
            Token::Operator(ref text, ref span) => {
                if let Some((end, command)) = self.descriptor.take()
                    && text.starts_with(['<', '>'])
                    && span.start.index == end
                {
                    self.command = command;
                }
                self.operator(text);
                out.push(token);
            }
            Token::Word(ref text, ref span) => {
                if self.skip > 0 {
                    self.skip -= 1;
                    out.push(token);
                    return Ok(());
                }
                self.descriptor = None;
                let candidate = (self.command || self.after_blank) && !is_reserved(text);
                self.after_blank = false;
                if candidate
                    && !is_assignment(text)
                    && let Some(value) = self.env.and_then(|env| env.get_alias(text))
                    && !self.active.contains(text)
                {
                    return self.substitute(text.clone(), span.clone(), &value, out);
                }
                if text.chars().all(|c| c.is_ascii_digit()) {
                    self.descriptor = Some((span.end.index, self.command));
                }
                self.word(text);
                out.push(token);
            }
        }
        Ok(())
    }

    fn substitute(
        &mut self,
        name: String,
        span: brush_parser::SourceSpan,
        value: &str,
        out: &mut Vec<Token>,
    ) -> Result<(), EngineError> {
        let replacement = uncached_tokenize_str(value, &posix_parser_options().tokenizer_options())
            .map_err(|error| syntax_error(format!("alias {name}: syntax error: {error}")))?;
        let start = out.len();
        self.command = true;
        self.active.push(name);
        for token in replacement {
            self.feed(token, out)?;
        }
        self.active.pop();
        for token in &mut out[start..] {
            match token {
                Token::Operator(_, at) | Token::Word(_, at) => *at = span.clone(),
            }
        }
        self.after_blank = value.ends_with([' ', '\t']);
        Ok(())
    }

    fn operator(&mut self, text: &str) {
        self.after_blank = false;
        match text {
            // A pattern list is words separated by `|`, closed by `)`.
            "|" | "(" if self.pattern => {}
            ")" if self.pattern => {
                self.pattern = false;
                self.command = true;
            }
            ";;" | ";&" | ";;&" => {
                self.pattern = true;
                self.command = false;
            }
            "<" | ">" | ">>" | "<&" | ">&" | "<>" | ">|" => self.skip = 1,
            "<<" | "<<-" => self.skip = 3,
            _ => self.command = true,
        }
    }

    /// A word that was not substituted.
    fn word(&mut self, text: &str) {
        match text {
            "case" => {
                self.awaiting_in = true;
                self.command = false;
            }
            "in" if self.awaiting_in => {
                self.awaiting_in = false;
                self.pattern = true;
                self.command = false;
            }
            "esac" => {
                self.pattern = false;
                self.command = false;
            }
            "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "{" | "!" => {
                self.command = true;
            }
            "for" | "select" | "function" | "}" | "fi" | "done" | "[[" | "]]" => {
                self.command = false;
            }
            _ if self.command && is_assignment(text) => {}
            _ => self.command = false,
        }
    }
}

fn is_reserved(word: &str) -> bool {
    matches!(
        word,
        "!" | "{"
            | "}"
            | "case"
            | "do"
            | "done"
            | "elif"
            | "else"
            | "esac"
            | "fi"
            | "for"
            | "if"
            | "in"
            | "then"
            | "until"
            | "while"
            | "[["
            | "]]"
            | "function"
            | "select"
            | "coproc"
    )
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}
