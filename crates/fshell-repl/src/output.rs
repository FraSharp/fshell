// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! One blocking display consumer per pipeline, with bounded transport buffering.
//! Only a homogeneous table retains rows for aggregate formatting; values already
//! displayed are never accumulated. Raw byte chunks are not text records.

use fshell_core::{Pipeline, Val};
use fshell_engine::{Env, PipelinePayload};
use std::io::{self, BufWriter, Write};
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Default)]
pub(crate) struct OutputSummary {
    pub rows: Vec<Val>,
    pub has_errors: bool,
    pub item_count: usize,
    pub byte_count: usize,
}

pub(crate) async fn run(pipeline: &Pipeline, env: &Env) -> OutputSummary {
    let (tx, mut rx) = fshell_engine::pipe_channel(fshell_engine::pipeline_channel_size(env));
    let producer_env = env.clone();
    let display_pipeline = pipeline.clone();
    let producer_pipeline = pipeline.clone();
    let producer = tokio::spawn(async move {
        let tx_error = tx.clone();
        if let Err(error) =
            fshell_engine::execute_pipeline(&producer_pipeline, &producer_env, tx).await
        {
            let _ = fshell_engine::send_with_backpressure(
                &producer_env,
                &tx_error,
                PipelinePayload::diagnostic(error),
            )
            .await;
        }
    });

    // Commands that produce no payload need no formatter task or output buffer.
    let result = if let Some(first) = rx.recv().await {
        let worker_env = env.clone();
        tokio::task::spawn_blocking(move || {
            drain(
                rx,
                first,
                &display_pipeline,
                &worker_env,
                io::stdout(),
                io::stderr(),
            )
        })
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
    } else {
        Ok(OutputSummary::default())
    };
    let mut summary = result.unwrap_or_else(|error| {
        report_formatter_error(env, error);
        OutputSummary {
            has_errors: true,
            ..OutputSummary::default()
        }
    });
    // Even on a failed display write, command completion must not race a live
    // producer's terminal/job guards. Closing rx makes backpressured sends stop.
    if let Err(error) = producer.await {
        let diag = fshell_core::diagnostic::Diagnostic::engine(
            fshell_core::diagnostic::ErrorCode::PipelineError,
            format!("pipeline task failed: {error}"),
        );
        env.render_diagnostic(&diag);
        env.record_stage_failure(diag);
        summary.has_errors = true;
    }
    summary
}

fn drain<W: Write, E: Write>(
    mut rx: mpsc::Receiver<PipelinePayload>,
    first: PipelinePayload,
    pipeline: &Pipeline,
    env: &Env,
    output: W,
    mut errors: E,
) -> io::Result<OutputSummary> {
    let theme = env.active_theme();
    let settings = env.render_settings();
    let person = fshell_engine::presentation::to_person(env);
    let mut output = BufWriter::with_capacity(64 * 1024, output);
    let mut summary = OutputSummary::default();
    let mut table_only = true;
    let mut last_stdout_byte = None;
    let mut next = Some(first);
    while let Some(payload) = next {
        match payload {
            PipelinePayload::Data(value) => {
                summary.item_count = summary.item_count.saturating_add(1);
                if matches!(&*value, Val::Map(_)) {
                    summary.rows.push(Arc::unwrap_or_clone(value));
                } else {
                    table_only = false;
                    flush_rows(&mut output, pipeline, &mut summary.rows, env, person)?;
                    if person {
                        if matches!(&*value, Val::List(_)) {
                            // Lists may open the fullscreen pager. Flush
                            // buffered records before it takes terminal
                            // ownership.
                            output.flush()?;
                            crate::format::print_value_beautifully(&value, None, &theme, &settings);
                            fshell_tty::mark_cursor_state_unknown();
                        } else {
                            fshell_engine::presentation::write_value(&mut output, &value, env)?;
                        }
                    } else {
                        write_faithful(&mut output, &value)?;
                    }
                    last_stdout_byte = match &*value {
                        Val::Blob(bytes) => bytes.last().copied().or(last_stdout_byte),
                        _ => Some(b'\n'),
                    };
                }
            }
            PipelinePayload::Bytes(bytes) => {
                summary.byte_count = summary.byte_count.saturating_add(bytes.len());
                table_only = false;
                flush_rows(&mut output, pipeline, &mut summary.rows, env, person)?;
                output.write_all(&bytes)?;
                last_stdout_byte = bytes.last().copied().or(last_stdout_byte);
            }
            PipelinePayload::Control(control) => {
                // A report must not interleave with a table: the buffered
                // records go out first.
                flush_rows(&mut output, pipeline, &mut summary.rows, env, person)?;
                output.flush()?;
                match control {
                    fshell_engine::ControlPayload::Stderr(fshell_engine::StderrPayload::Bytes(
                        bytes,
                    )) => {
                        fshell_tty::mark_cursor_state_unknown_for_stderr_output(&bytes);
                        errors.write_all(&bytes)?;
                    }
                    fshell_engine::ControlPayload::Stderr(fshell_engine::StderrPayload::Text(
                        text,
                    )) => {
                        write_stderr_record(&mut errors, &text)?;
                    }
                    fshell_engine::ControlPayload::Diagnostic(diag) => {
                        let effective = env.classify(&diag);
                        if !effective.suppressed && !fshell_engine::is_condition_false_diag(&diag) {
                            summary.has_errors |= effective.severity.is_error();
                            env.record_diagnostic(&diag);
                            let sink = fshell_render::Sink::new(
                                fshell_render::Destination::Stderr,
                                env.render_settings(),
                            );
                            if let Some(rendered) = sink.render(&diag, env) {
                                writeln!(errors, "{rendered}")?;
                            }
                        }
                    }
                }
                errors.flush()?;
            }
        }
        next = match rx.try_recv() {
            Ok(payload) => Some(payload),
            Err(mpsc::error::TryRecvError::Empty) => {
                // Show partial/progress output before waiting for another item;
                // a quiet producer must never leave bytes stranded in a buffer.
                output.flush()?;
                rx.blocking_recv()
            }
            Err(mpsc::error::TryRecvError::Disconnected) => None,
        };
    }
    // A pipeline that wrote nothing but records leaves them to the caller: it
    // shows them with the pipeline's own aggregate formatting and remembers
    // them as the last result.
    if !table_only {
        flush_rows(&mut output, pipeline, &mut summary.rows, env, person)?;
    }
    output.flush()?;
    if let Some(byte) = last_stdout_byte {
        fshell_tty::mark_cursor_state_unknown_for_stdout_output(&[byte]);
    }
    Ok(summary)
}

/// Write a run of records the display buffered: one table for a person, the
/// values themselves otherwise.
fn flush_rows<W: Write>(
    output: &mut W,
    pipeline: &Pipeline,
    rows: &mut Vec<Val>,
    env: &Env,
    person: bool,
) -> io::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    if person {
        fshell_engine::presentation::write_records(output, pipeline, rows, env)?;
    } else {
        for row in rows.iter() {
            write_faithful(output, row)?;
        }
    }
    rows.clear();
    Ok(())
}

/// A value as the bytes the engine writes when no person is reading: a blob as
/// its bytes, everything else as its external text and a newline.
fn write_faithful(writer: &mut impl Write, value: &Val) -> io::Result<()> {
    match value {
        Val::Blob(bytes) => writer.write_all(bytes),
        other => {
            writer.write_all(fshell_engine::external_text(other).as_bytes())?;
            writer.write_all(b"\n")
        }
    }
}

fn write_stderr_record(writer: &mut impl Write, text: &str) -> io::Result<()> {
    writer.write_all(text.as_bytes())?;
    if !text.ends_with('\n') {
        writer.write_all(b"\n")?;
    }
    Ok(())
}

/// The value display failed to write: the shell's own I/O, not the command's.
pub(crate) fn report_formatter_error(env: &Env, error: impl std::fmt::Display) {
    let diag = fshell_core::diagnostic::Diagnostic::engine(
        fshell_core::diagnostic::ErrorCode::ShellIoError,
        format!("output formatter error: {error}"),
    );
    env.render_diagnostic(&diag);
    env.record_stage_failure(diag);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The display with a captured environment, so the faithful path is what
    /// the test observes whatever terminal runs it.
    fn collect(payloads: Vec<PipelinePayload>) -> (OutputSummary, Vec<u8>, Vec<u8>) {
        let (tx, mut rx) = mpsc::channel(payloads.len().max(1));
        for payload in payloads {
            tx.try_send(payload).unwrap();
        }
        drop(tx);
        let mut env = Env::new();
        env.is_captured = true;
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let summary = match rx.blocking_recv() {
            Some(first) => drain(
                rx,
                first,
                &Pipeline::new(Vec::new()),
                &env,
                &mut output,
                &mut errors,
            )
            .unwrap(),
            None => OutputSummary::default(),
        };
        (summary, output, errors)
    }

    #[test]
    fn bytes_preserve_chunk_boundaries_utf8_and_missing_final_newline() {
        let (summary, output, _) = collect(vec![
            PipelinePayload::Bytes(vec![0xc3].into()),
            PipelinePayload::Bytes(vec![0xa9, 0, 0xff].into()),
            PipelinePayload::Bytes(b"tail".as_slice().into()),
        ]);
        assert_eq!(output, b"\xc3\xa9\0\xfftail");
        assert_eq!(summary.byte_count, 8);
        assert!(summary.rows.is_empty());
    }

    #[test]
    fn displayed_records_are_not_retained() {
        let (summary, output, _) = collect(
            (0..1000)
                .map(|_| PipelinePayload::Data(Arc::new(Val::String("line".into()))))
                .collect(),
        );
        assert_eq!(summary.item_count, 1000);
        assert!(summary.rows.is_empty());
        assert_eq!(output, b"line\n".repeat(1000));
    }

    #[test]
    fn quiet_producer_flushes_before_the_consumer_waits() {
        struct NotifyWriter {
            bytes: Vec<u8>,
            written: std::sync::mpsc::Sender<()>,
        }
        impl Write for NotifyWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.bytes.extend_from_slice(bytes);
                let _ = self.written.send(());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (written, waiting) = std::sync::mpsc::channel();
        let (tx, rx) = mpsc::channel(1);
        let producer = std::thread::spawn(move || {
            waiting
                .recv_timeout(std::time::Duration::from_secs(2))
                .expect("early output was buffered while waiting");
            tx.blocking_send(PipelinePayload::Bytes(b"late".as_slice().into()))
                .unwrap();
        });
        let mut output = NotifyWriter {
            bytes: Vec::new(),
            written,
        };
        let mut env = Env::new();
        env.is_captured = true;
        drain(
            rx,
            PipelinePayload::Bytes(b"early".as_slice().into()),
            &Pipeline::new(Vec::new()),
            &env,
            &mut output,
            Vec::new(),
        )
        .unwrap();
        producer.join().unwrap();
        assert_eq!(output.bytes, b"earlylate");
    }

    #[test]
    fn stderr_is_output_not_an_execution_error() {
        let (summary, _, errors) =
            collect(vec![PipelinePayload::stderr_bytes(b"progress\r".to_vec())]);
        assert!(!summary.has_errors);
        assert_eq!(errors, b"progress\r");
    }

    #[test]
    fn subprocess_stderr_preserves_bytes_without_record_conversion() {
        let (summary, _, errors) = collect(vec![PipelinePayload::stderr_bytes(
            b"\0\xffprogress\r".to_vec(),
        )]);
        assert!(!summary.has_errors);
        assert_eq!(errors, b"\0\xffprogress\r");
    }

    #[test]
    fn homogeneous_tables_remain_available_for_aggregate_formatting() {
        let (summary, output, _) = collect(vec![PipelinePayload::Data(Arc::new(Val::Map(
            Default::default(),
        )))]);
        assert_eq!(summary.rows.len(), 1);
        assert!(output.is_empty());
        let (summary, output, _) = collect(vec![
            PipelinePayload::Data(Arc::new(Val::Map(Default::default()))),
            PipelinePayload::Data(Arc::new(Val::String("tail".into()))),
        ]);
        assert!(summary.rows.is_empty());
        assert_eq!(output, b"{}\ntail\n");
    }
}
