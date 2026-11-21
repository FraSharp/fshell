// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::search_output::{Output, byte_value, search_error, utility_error};
use fshell_core::span::Span;
use fshell_core::{Diagnostic, ErrorCode, FxIndexMap, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_search::{
    Control, SearchError,
    content::{BinaryPolicy, CompiledMatcher, MatchOptions, ScanEvent, ScanOptions, Scanner},
    framing::LineFramer,
    traversal::{EntrySink, FileEntry, FileKind, TraversalPlan, visit_files, walk_with},
};
use std::collections::VecDeque;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use ustr::ustr;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Lines,
    Count,
    Quiet,
    FilesWithMatches,
    FilesWithoutMatches,
}
struct Config {
    patterns: Vec<String>,
    matching: MatchOptions,
    scan: ScanOptions,
    paths: Vec<PathBuf>,
    labels: Vec<PathBuf>,
    recursive: bool,
    stdin: bool,
    follow_links: bool,
    hidden: bool,
    ignore: bool,
    threads: usize,
    sorted: bool,
    mode: Mode,
    number: bool,
    filename: Option<bool>,
    structured: bool,
    text_output: bool,
}

pub fn grep_builtin(
    input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut config = config(&args, env).map_err(|e| e.maybe_with_span(span.clone()))?;
    // Only an otherwise input-less terminal invocation defaults to searching
    // cwd. A pipeline (even an empty one) or redirected stdin remains a stream.
    if config.paths.is_empty() && !config.stdin && input.is_none() && io::stdin().is_terminal() {
        config.paths.push(env.cwd());
        config.labels.push(PathBuf::from("."));
        config.recursive = true;
    }
    let matcher = CompiledMatcher::compile(&config.patterns, &config.matching)
        .map_err(|e| search_error("grep", e).maybe_with_span(span.clone()))?;
    let output = Output::new(env, tx);
    let hits = if config.paths.is_empty() {
        stream_search(input, &config, &matcher, &output)?
    } else {
        // Files explicitly supplied to grep replace stdin, just as in Unix grep.
        drop(input);
        files_search(&config, &matcher, &output)
            .map_err(|e| search_error("grep", e).maybe_with_span(span.clone()))?
    };
    if hits == 0 && !output.stopped() {
        Err(Diagnostic::condition_false())
    } else {
        Ok(())
    }
}

fn files_search(
    config: &Config,
    matcher: &CompiledMatcher,
    output: &Output,
) -> Result<u64, SearchError> {
    let control = Arc::new(Control::default());
    let hits = Arc::new(AtomicU64::new(0));
    let mut roots = vec![];
    let mut labels = vec![];
    let mut directories = false;
    for (path, label) in config.paths.iter().zip(&config.labels) {
        output
            .env
            .enforce_capability("grep", fshell_engine::CapAction::ReadFile(path.clone()))
            .map_err(|e| SearchError::Denied(e.to_string()))?;
        let metadata = path.metadata().map_err(|source| SearchError::Io {
            path: path.clone(),
            source,
        })?;
        directories |= metadata.is_dir();
        if metadata.is_dir() && !config.recursive {
            return Err(SearchError::Plan(format!(
                "{} is a directory; use -r",
                path.display()
            )));
        }
        if !metadata.is_dir() && !metadata.is_file() {
            return Err(SearchError::Plan(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        output.env.track_read(path.clone());
        let root = if metadata.is_dir() && path.is_symlink() {
            path.canonicalize().map_err(|source| SearchError::Io {
                path: path.clone(),
                source,
            })?
        } else {
            path.clone()
        };
        labels.push((root.clone(), label.clone()));
        roots.push(root);
    }
    let mut plan = TraversalPlan::new(roots[0].clone());
    plan.roots = roots;
    plan.follow_links = config.follow_links;
    plan.read_contents = true;
    plan.hidden = config.hidden;
    plan.respect_ignore = config.recursive && config.ignore;
    plan.threads = config.threads;
    plan.sorted = config.sorted;
    let show_filename = config
        .filename
        .unwrap_or(config.paths.len() > 1 || config.recursive);
    let structured = config.structured
        || (!config.text_output && (!output.env.is_last_stage || output.env.is_captured));
    // Validate scanner configuration before starting workers (including encoding).
    let mut scan = config.scan.clone();
    scan.line_numbers = config.number || structured;
    let scanner = Scanner::new(scan)?;
    let make_sink = || FileSink {
        scanner: scanner.clone(),
        matcher,
        config,
        labels: &labels,
        output: output.clone(),
        show_filename,
        structured,
        control: control.clone(),
        hits: hits.clone(),
        buffer: Vec::with_capacity(64 * 1024),
    };
    if directories {
        walk_with(&plan, output.hooks("grep"), control.clone(), make_sink)?;
    } else {
        // Files named one by one are reported in the order they were named,
        // as the utility reports them; only a directory walk runs in parallel.
        visit_files(
            &plan.roots,
            output.hooks("grep"),
            control.clone(),
            1,
            make_sink,
        )?;
    }
    Ok(hits.load(Ordering::Relaxed))
}

struct FileSink<'a> {
    scanner: Scanner,
    matcher: &'a CompiledMatcher,
    config: &'a Config,
    labels: &'a [(PathBuf, PathBuf)],
    output: Output,
    show_filename: bool,
    structured: bool,
    control: Arc<Control>,
    hits: Arc<AtomicU64>,
    buffer: Vec<u8>,
}
impl EntrySink for FileSink<'_> {
    fn entry(&mut self, entry: FileEntry) -> Result<bool, SearchError> {
        let open_path = entry.path;
        if entry.kind != FileKind::File
            && (entry.kind != FileKind::Symlink
                || !self.config.paths.contains(&open_path)
                || !open_path.is_file())
        {
            return Ok(true);
        }
        let path = self
            .labels
            .iter()
            .find_map(|(root, label)| {
                open_path.strip_prefix(root).ok().map(|suffix| {
                    if suffix.as_os_str().is_empty() {
                        label.clone()
                    } else {
                        label.join(suffix)
                    }
                })
            })
            .unwrap_or_else(|| open_path.clone());
        let file = std::fs::File::open(&open_path).map_err(|source| SearchError::Io {
            path: path.clone(),
            source,
        })?;
        let output = &self.output;
        let summary = self
            .scanner
            .search(
                self.matcher,
                file,
                &self.control,
                || output.stopped(),
                |event| {
                    if self.structured {
                        if let ScanEvent::Line {
                            bytes,
                            line,
                            offset,
                            matched,
                        } = event
                        {
                            let mut map = FxIndexMap::with_capacity_and_hasher(
                                5,
                                fshell_hash::FxBuildHasher::default(),
                            );
                            map.insert(
                                ustr("file"),
                                byte_value(path.as_os_str().as_encoded_bytes()),
                            );
                            map.insert(ustr("line"), Val::Int(line as i64));
                            map.insert(ustr("offset"), Val::Int(offset as i64));
                            map.insert(ustr("text"), byte_value(without_newline(bytes)));
                            map.insert(ustr("matched"), Val::Bool(matched));
                            return Ok(output.data(Val::Map(map)));
                        }
                    } else {
                        match event {
                            ScanEvent::ContextBreak => self.buffer.extend_from_slice(b"--\n"),
                            ScanEvent::Line {
                                bytes,
                                line,
                                matched,
                                ..
                            } => {
                                let separator = if matched { b':' } else { b'-' };
                                if self.show_filename {
                                    self.buffer
                                        .extend_from_slice(path.as_os_str().as_encoded_bytes());
                                    self.buffer.push(separator);
                                }
                                if self.config.number {
                                    self.buffer.extend_from_slice(line.to_string().as_bytes());
                                    self.buffer.push(separator);
                                }
                                self.buffer.extend_from_slice(bytes);
                                if !bytes.ends_with(b"\n") {
                                    self.buffer.push(b'\n');
                                }
                            }
                        }
                        if self.buffer.len() >= 64 * 1024 {
                            return Ok(output.bytes(std::mem::replace(
                                &mut self.buffer,
                                Vec::with_capacity(64 * 1024),
                            )));
                        }
                    }
                    Ok(!output.stopped())
                },
            )
            .map_err(|source| SearchError::Io {
                path: path.clone(),
                source,
            })?;
        self.hits.fetch_add(summary.matches, Ordering::Relaxed);
        match self.config.mode {
            Mode::Count => {
                if self.structured && self.show_filename {
                    let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
                    map.insert(
                        ustr("file"),
                        byte_value(path.as_os_str().as_encoded_bytes()),
                    );
                    map.insert(ustr("count"), Val::Int(summary.matches as i64));
                    if !self.output.data(Val::Map(map)) {
                        return Ok(false);
                    }
                } else if self.structured {
                    if !self.output.data(Val::Int(summary.matches as i64)) {
                        return Ok(false);
                    }
                } else {
                    if self.show_filename {
                        self.buffer
                            .extend_from_slice(path.as_os_str().as_encoded_bytes());
                        self.buffer.push(b':');
                    }
                    self.buffer
                        .extend_from_slice(format!("{}\n", summary.matches).as_bytes());
                }
            }
            Mode::Quiet if summary.matches > 0 => {
                self.control.stop();
                return Ok(false);
            }
            Mode::FilesWithMatches | Mode::FilesWithoutMatches => {
                let selected =
                    (summary.matches > 0) == (self.config.mode == Mode::FilesWithMatches);
                if selected {
                    if self.structured {
                        if !self
                            .output
                            .data(byte_value(path.as_os_str().as_encoded_bytes()))
                        {
                            return Ok(false);
                        }
                    } else {
                        self.buffer
                            .extend_from_slice(path.as_os_str().as_encoded_bytes());
                        self.buffer.push(b'\n');
                    }
                }
            }
            _ => {}
        }
        Ok(!self.output.stopped())
    }
    fn finish(&mut self) -> Result<(), SearchError> {
        if !self.buffer.is_empty() {
            self.output.bytes(std::mem::take(&mut self.buffer));
        }
        Ok(())
    }
}

fn without_newline(bytes: &[u8]) -> &[u8] {
    bytes.strip_suffix(b"\n").unwrap_or(bytes)
}

/// Record-aware stream selection. Only byte payloads use framing; structured
/// records keep their identity. Count/quiet modes never allocate per-match Vals.
struct Stream<'a> {
    config: &'a Config,
    matcher: &'a CompiledMatcher,
    output: &'a Output,
    hits: u64,
    line: u64,
    before: VecDeque<(u64, Arc<Val>)>,
    after: usize,
    last_emitted: u64,
}
impl Stream<'_> {
    fn matching_value(&self, value: &Val) -> io::Result<bool> {
        match value {
            Val::String(s) => self.matcher.is_match(s.as_bytes()),
            Val::Blob(b) => self.matcher.is_match(b),
            Val::Map(map) => {
                for value in map.values() {
                    if self.matching_value(value)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Val::List(values) => {
                for value in values {
                    if self.matching_value(value)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            _ => Ok(false),
        }
    }
    fn bytes(&mut self, bytes: &[u8]) -> io::Result<bool> {
        let bytes = without_newline(bytes);
        let selected = self.matcher.is_match(bytes)? != self.config.scan.invert;
        if matches!(self.config.scan.binary, BinaryPolicy::Skip) && bytes.contains(&0) {
            return Ok(false);
        }
        // Count/quiet avoid even constructing values for selected lines.
        if matches!(self.config.mode, Mode::Count | Mode::Quiet) {
            self.line += 1;
            if selected {
                self.hits += 1;
            }
            return Ok(self.keep_going());
        }
        if !selected && self.config.scan.before == 0 && self.after == 0 {
            self.line += 1;
            return Ok(self.keep_going());
        }
        self.record(Arc::new(byte_value(bytes)), Some(selected))
    }
    fn record(&mut self, value: Arc<Val>, selected: Option<bool>) -> io::Result<bool> {
        self.line += 1;
        let capped = self
            .config
            .scan
            .max_matches
            .is_some_and(|max| self.hits >= max);
        let selected = !capped
            && match selected {
                Some(selected) => selected,
                None => self.matching_value(&value)? != self.config.scan.invert,
            };
        if selected {
            self.hits += 1;
            if self.config.mode == Mode::Quiet {
                return Ok(false);
            }
            if self.config.mode == Mode::Count {
                return Ok(self.keep_going());
            }
            let earliest = self.before.front().map_or(self.line, |(line, _)| *line);
            if self.last_emitted > 0
                && earliest > self.last_emitted + 1
                && (self.config.scan.before > 0 || self.config.scan.after > 0)
                && !self.output.data(Val::String("--".into()))
            {
                return Ok(false);
            }
            while let Some((line, value)) = self.before.pop_front() {
                if line > self.last_emitted && !self.emit(line, value, false) {
                    return Ok(false);
                }
            }
            if !self.emit(self.line, value, true) {
                return Ok(false);
            }
            self.after = self.config.scan.after;
        } else if self.after > 0 {
            if !self.emit(self.line, value, false) {
                return Ok(false);
            }
            self.after -= 1;
        } else if self.config.scan.before > 0
            && !matches!(self.config.mode, Mode::Count | Mode::Quiet)
        {
            self.before.push_back((self.line, value));
            if self.before.len() > self.config.scan.before {
                self.before.pop_front();
            }
        }
        Ok(self.keep_going() || self.after > 0)
    }
    fn keep_going(&self) -> bool {
        !self.output.stopped()
            && !(self.config.mode == Mode::Quiet && self.hits > 0)
            && self
                .config
                .scan
                .max_matches
                .is_none_or(|max| self.hits < max)
    }
    fn emit(&mut self, line: u64, value: Arc<Val>, matched: bool) -> bool {
        self.last_emitted = line;
        if self.config.text_output
            || (self.config.number
                && self.output.env.is_last_stage
                && !self.output.env.is_captured
                && !self.config.structured)
        {
            let mut bytes = Vec::new();
            if self.config.number {
                bytes.extend_from_slice(line.to_string().as_bytes());
                bytes.push(if matched { b':' } else { b'-' });
            }
            match &*value {
                Val::Blob(blob) => bytes.extend_from_slice(blob),
                other => bytes.extend_from_slice(other.to_text().as_bytes()),
            }
            bytes.push(b'\n');
            return self.output.bytes(bytes);
        }
        if self.config.number {
            let mut map = FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            map.insert(ustr("line"), Val::Int(line as i64));
            map.insert(ustr("text"), (*value).clone());
            self.output.data(Val::Map(map))
        } else {
            self.output.send(PipelinePayload::Data(value))
        }
    }
}

fn stream_search(
    input: Option<PipeStream>,
    config: &Config,
    matcher: &CompiledMatcher,
    output: &Output,
) -> Result<u64, Diagnostic> {
    if matches!(
        config.mode,
        Mode::FilesWithMatches | Mode::FilesWithoutMatches
    ) {
        return Err(utility_error("grep", "filename modes require files"));
    }
    if config.scan.encoding.is_some() {
        return Err(utility_error("grep", "--encoding requires file input"));
    }
    let mut stream = Stream {
        config,
        matcher,
        output,
        hits: 0,
        line: 0,
        before: VecDeque::new(),
        after: 0,
        last_emitted: 0,
    };
    if let Some(mut input) = input {
        let mut pending = None;
        let mut scanner = Scanner::new(config.scan.clone()).map_err(|e| search_error("grep", e))?;
        let control = Control::default();
        let mut framer = LineFramer::default();
        let mut error = None;
        let mut running = config.scan.max_matches != Some(0);
        while running {
            let payload = pending.take().or_else(|| output.receive(&mut input));
            let Some(payload) = payload else {
                break;
            };
            match payload {
                PipelinePayload::Bytes(bytes)
                    if matches!(config.mode, Mode::Count | Mode::Quiet) =>
                {
                    scanner.set_max_matches(
                        config
                            .scan
                            .max_matches
                            .map(|max| max.saturating_sub(stream.hits)),
                    );
                    let reader = crate::search_input::ByteSegment::new(
                        &mut input,
                        output,
                        &mut pending,
                        bytes,
                    );
                    let summary = scanner
                        .search(matcher, reader, &control, || output.stopped(), |_| Ok(true))
                        .map_err(|e| utility_error("grep", e))?;
                    stream.hits += summary.matches;
                    running = stream.keep_going() && summary.binary_offset.is_none();
                }
                PipelinePayload::Bytes(bytes) => {
                    running = framer.push(&bytes, |line| match stream.bytes(line) {
                        Ok(go) => go,
                        Err(e) => {
                            error = Some(e);
                            false
                        }
                    });
                }
                PipelinePayload::Data(value) => {
                    running = framer.finish(|line| match stream.bytes(line) {
                        Ok(go) => go,
                        Err(e) => {
                            error = Some(e);
                            false
                        }
                    });
                    if !running {
                        break;
                    }
                    if let Val::String(text) = &*value {
                        if text.contains('\n') {
                            for line in text.split_inclusive('\n') {
                                running = stream
                                    .bytes(line.as_bytes())
                                    .map_err(|e| utility_error("grep", e))?;
                                if !running {
                                    break;
                                }
                            }
                        } else {
                            running = stream
                                .record(value, None)
                                .map_err(|e| utility_error("grep", e))?;
                        }
                    } else {
                        running = stream
                            .record(value, None)
                            .map_err(|e| utility_error("grep", e))?;
                    }
                }
                PipelinePayload::Control(diag) => {
                    if !output.send(PipelinePayload::Control(diag)) {
                        break;
                    }
                }
            }
        }
        if running {
            framer.finish(|line| match stream.bytes(line) {
                Ok(go) => go,
                Err(e) => {
                    error = Some(e);
                    false
                }
            });
        }
        if let Some(e) = error {
            return Err(utility_error("grep", e));
        }
    } else {
        // Keep stdin reads cancellable even when the terminal or an upstream
        // writer has no complete line available. The scanner supplies buffering.
        let stdin = io::stdin();
        let stdin = stdin.lock();
        let reader = crate::search_input::InterruptibleReader::new(stdin.as_fd(), output);
        let mut scanner = Scanner::new(config.scan.clone()).map_err(|e| search_error("grep", e))?;
        let summary = scanner
            .search(
                matcher,
                reader,
                &Control::default(),
                || output.stopped(),
                |event| match event {
                    ScanEvent::Line {
                        bytes,
                        line,
                        matched,
                        ..
                    } => Ok(stream.emit(
                        line,
                        Arc::new(byte_value(without_newline(bytes))),
                        matched,
                    )),
                    ScanEvent::ContextBreak => Ok(output.data(Val::String("--".into()))),
                },
            )
            .map_err(|e| utility_error("grep", e))?;
        stream.hits = summary.matches;
    }
    if config.mode == Mode::Count {
        output.data(Val::Int(stream.hits as i64));
    }
    Ok(stream.hits)
}

fn config(args: &Arguments, env: &Env) -> Result<Config, Diagnostic> {
    let count = |id| args.int(id).and_then(|n| usize::try_from(n).ok());
    let context = count("context");
    let mut scan = ScanOptions {
        invert: args.flag("invert"),
        max_matches: args.int("max-count").and_then(|n| u64::try_from(n).ok()),
        before: count("before").or(context).unwrap_or_default(),
        after: count("after").or(context).unwrap_or_default(),
        encoding: args.text("encoding").map(str::to_string),
        ..ScanOptions::default()
    };
    if args.flag("text") {
        scan.binary = BinaryPolicy::Text;
    }
    let mode = match args.text("mode") {
        Some("count") => Mode::Count,
        Some("quiet") => Mode::Quiet,
        Some("matching") => Mode::FilesWithMatches,
        Some("unmatched") => Mode::FilesWithoutMatches,
        _ => Mode::Lines,
    };
    scan.quiet = matches!(mode, Mode::Quiet | Mode::FilesWithMatches);
    scan.count_only = mode != Mode::Lines;

    let mut patterns: Vec<String> = args.values("regexp").iter().map(Val::to_text).collect();
    let mut operands: Vec<String> = args.operands().iter().map(Val::to_text).collect();
    if patterns.is_empty() {
        if operands.is_empty() {
            return Err(Diagnostic::for_code(
                ErrorCode::MissingArgument,
                "grep: missing operand PATTERN",
            )
            .with_help(format!("usage: {}", GREP.synopsis())));
        }
        patterns.push(operands.remove(0));
    }
    let stdin = args.flag("stdin");
    if stdin && !operands.is_empty() {
        return Err(utility_error(
            "grep",
            "--stdin cannot be combined with file paths",
        ));
    }
    Ok(Config {
        patterns,
        matching: MatchOptions {
            fixed: args.flag("fixed"),
            ignore_case: args.flag("ignore-case"),
            word: args.flag("word"),
            whole_line: args.flag("line"),
        },
        scan,
        paths: operands.iter().map(|path| env.resolve_path(path)).collect(),
        labels: operands.iter().map(PathBuf::from).collect(),
        recursive: args.flag("recursive") || args.flag("dereference-recursive"),
        stdin,
        follow_links: args.flag("dereference-recursive"),
        hidden: args.flag("hidden"),
        ignore: !args.flag("no-ignore"),
        threads: count("threads")
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8))),
        sorted: args.flag("sort"),
        mode,
        number: args.flag("line-number"),
        filename: args.text("filename").map(|shown| shown == "with"),
        structured: args.flag("structured"),
        text_output: args.flag("text-output"),
    })
}

const fn value(name: &'static str, kind: ValueKind) -> FlagValue {
    FlagValue::Required(Value { name, kind })
}

const fn option(
    id: &'static str,
    short: Option<char>,
    long: &'static str,
    value: FlagValue,
    description: &'static str,
) -> Flag {
    Flag {
        id,
        short,
        long: Some(long),
        aliases: &[],
        value,
        description,
    }
}

fn positive(value: &Val) -> Option<Val> {
    match ValueKind::Count.convert(value)? {
        Val::Int(0) => None,
        count => Some(count),
    }
}

pub static GREP: CommandSpec = CommandSpec {
    name: "grep",
    aliases: &[],
    summary: "Search text for patterns",
    description: "Searches each FILE, every file under a directory with `-r`, or the \
        input: the records or bytes piped in, or else standard input. Run alone at \
        a terminal with no FILE, it searches the current directory recursively. A \
        PATTERN is a regular expression unless `-F` makes it literal; `-e` gives \
        patterns instead of the first operand. Recursive searches skip hidden \
        files and what `.gitignore` excludes unless asked not to. Feeding a \
        pipeline, a file search emits a record per line with its `file`, `line`, \
        `offset`, `text`, and whether it `matched` or is context. The exit status is 1 when nothing matched. Options it \
        does not implement belong to the `grep` on PATH.",
    signature: Signature {
        flags: &[
            option(
                "regexp",
                Some('e'),
                "regexp",
                value("PATTERN", ValueKind::Text),
                "Search for PATTERN; may be repeated",
            ),
            option(
                "extended",
                Some('E'),
                "extended-regexp",
                FlagValue::Switch,
                "Patterns are extended regular expressions, as they are anyway",
            ),
            option(
                "fixed",
                Some('F'),
                "fixed-strings",
                FlagValue::Switch,
                "Patterns are literal text",
            ),
            option(
                "ignore-case",
                Some('i'),
                "ignore-case",
                FlagValue::Switch,
                "Ignore case",
            ),
            option(
                "word",
                Some('w'),
                "word-regexp",
                FlagValue::Switch,
                "Match whole words only",
            ),
            option(
                "line",
                Some('x'),
                "line-regexp",
                FlagValue::Switch,
                "Match whole lines only",
            ),
            option(
                "invert",
                Some('v'),
                "invert-match",
                FlagValue::Switch,
                "Select lines that do not match",
            ),
            option(
                "line-number",
                Some('n'),
                "line-number",
                FlagValue::Switch,
                "Prefix each line with its number",
            ),
            option(
                "filename",
                Some('H'),
                "with-filename",
                FlagValue::Set("with"),
                "Prefix each line with its file",
            ),
            option(
                "filename",
                Some('h'),
                "no-filename",
                FlagValue::Set("without"),
                "Never prefix lines with their file",
            ),
            option(
                "mode",
                Some('c'),
                "count",
                FlagValue::Set("count"),
                "Print only the number of matching lines",
            ),
            option(
                "mode",
                Some('q'),
                "quiet",
                FlagValue::Set("quiet"),
                "Print nothing; only the exit status tells",
            ),
            option(
                "mode",
                Some('l'),
                "files-with-matches",
                FlagValue::Set("matching"),
                "Print only the names of files that match",
            ),
            option(
                "mode",
                Some('L'),
                "files-without-match",
                FlagValue::Set("unmatched"),
                "Print only the names of files that do not match",
            ),
            option(
                "max-count",
                Some('m'),
                "max-count",
                value("N", ValueKind::Count),
                "Stop after N matching lines",
            ),
            option(
                "after",
                Some('A'),
                "after-context",
                value("N", ValueKind::Count),
                "Print N lines after each match",
            ),
            option(
                "before",
                Some('B'),
                "before-context",
                value("N", ValueKind::Count),
                "Print N lines before each match",
            ),
            option(
                "context",
                Some('C'),
                "context",
                value("N", ValueKind::Count),
                "Print N lines around each match",
            ),
            option(
                "recursive",
                Some('r'),
                "recursive",
                FlagValue::Switch,
                "Search directories",
            ),
            option(
                "dereference-recursive",
                Some('R'),
                "dereference-recursive",
                FlagValue::Switch,
                "Search directories, following symbolic links",
            ),
            option(
                "text",
                Some('a'),
                "text",
                FlagValue::Switch,
                "Search binary files as text",
            ),
            option(
                "hidden",
                None,
                "hidden",
                FlagValue::Switch,
                "Search hidden files too",
            ),
            option(
                "no-ignore",
                None,
                "no-ignore",
                FlagValue::Switch,
                "Search what .gitignore excludes too",
            ),
            option(
                "sort",
                None,
                "sort",
                FlagValue::Switch,
                "Report a recursive search's files in path order",
            ),
            option(
                "threads",
                Some('j'),
                "threads",
                value(
                    "N",
                    ValueKind::Custom {
                        expected: "a positive integer",
                        convert: positive,
                    },
                ),
                "Search with N workers",
            ),
            option(
                "encoding",
                None,
                "encoding",
                value("NAME", ValueKind::Text),
                "Decode files from this encoding",
            ),
            option(
                "stdin",
                None,
                "stdin",
                FlagValue::Switch,
                "Search standard input even at a terminal",
            ),
            option(
                "structured",
                None,
                "structured",
                FlagValue::Switch,
                "Emit records even as the last stage",
            ),
            option(
                "text-output",
                None,
                "text-output",
                FlagValue::Switch,
                "Emit text even into a pipeline",
            ),
        ],
        positionals: &[Positional {
            name: "PATTERN",
            kind: ValueKind::Text,
            description: "What to search for, when -e does not give it",
            required: false,
        }],
        rest: Some(Positional {
            name: "FILE",
            kind: ValueKind::Text,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "grep -rn TODO src",
            explanation: "Every TODO under src, with its line number.",
        },
        Example {
            input: "ps | grep -i fsh",
            explanation: "Search records as they arrive.",
        },
    ],
    related: &["ff", "files"],
    contract: Contract {
        input: fshell_engine::InputPreference::Bytes,
        query: true,
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        ..Contract::NONE
    },
};
