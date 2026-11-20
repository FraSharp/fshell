//! Byte framing and scanning use the shell-independent search implementation,
//! and `grep` applies them to the bytes and records a pipeline feeds it.

use fshell_core::Val;
use fshell_engine::{Env, PipelinePayload};
use fshell_search::Control;
use fshell_search::content::{CompiledMatcher, MatchOptions, ScanEvent, ScanOptions, Scanner};
use fshell_search::framing::LineFramer;
use std::io;

#[test]
fn every_two_chunk_partition_preserves_line_bytes_and_utf8_boundaries() {
    let input = "αβ\n\nhello\n終".as_bytes();
    let expected: Vec<Vec<u8>> = ["αβ\n", "\n", "hello\n", "終"]
        .iter()
        .map(|line| line.as_bytes().to_vec())
        .collect();
    for split in 0..=input.len() {
        let mut framer = LineFramer::default();
        let mut lines = Vec::new();
        for chunk in [&input[..split], &input[split..]] {
            assert!(framer.push(chunk, |line| {
                lines.push(line.to_vec());
                true
            }));
        }
        assert!(framer.finish(|line| {
            lines.push(line.to_vec());
            true
        }));
        assert_eq!(lines, expected, "split at byte {split}");
    }
}

#[test]
fn framing_emits_the_unterminated_tail_once_and_no_phantom_empty_line() {
    let mut framer = LineFramer::default();
    let mut lines = Vec::new();
    assert!(framer.push(b"first\nlast", |line| {
        lines.push(line.to_vec());
        true
    }));
    assert!(framer.finish(|line| {
        lines.push(line.to_vec());
        true
    }));
    assert!(framer.finish(|line| {
        lines.push(line.to_vec());
        true
    }));
    assert_eq!(lines, [b"first\n".to_vec(), b"last".to_vec()]);
}

#[test]
fn scan_reports_complete_matched_lines_with_positions_and_offsets() -> io::Result<()> {
    let matcher = CompiledMatcher::compile(&["alpha".into()], &MatchOptions::default())
        .expect("valid matcher");
    let mut scanner = Scanner::new(ScanOptions::default()).expect("valid scanner");
    let mut lines = Vec::new();
    let mut breaks = 0;
    let summary = scanner.search(
        &matcher,
        &b"alpha\nother\nalpha tail"[..],
        &Control::default(),
        || false,
        |event| {
            match event {
                ScanEvent::Line {
                    bytes,
                    line,
                    offset,
                    matched,
                } => lines.push((bytes.to_vec(), line, offset, matched)),
                ScanEvent::ContextBreak => breaks += 1,
            }
            Ok(true)
        },
    )?;
    assert_eq!(summary.matches, 2);
    assert_eq!(summary.binary_offset, None);
    assert_eq!(
        lines,
        [
            (b"alpha\n".to_vec(), 1, 0, true),
            (b"alpha tail".to_vec(), 3, 12, true)
        ]
    );
    assert_eq!(breaks, 0);
    Ok(())
}

#[test]
fn cancellation_before_scan_does_not_read_or_emit() -> io::Result<()> {
    struct MustNotRead;
    impl io::Read for MustNotRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("cancelled scanner attempted input"))
        }
    }
    let matcher = CompiledMatcher::compile(&["alpha".into()], &MatchOptions::default())
        .expect("valid matcher");
    let mut scanner = Scanner::new(ScanOptions::default()).expect("valid scanner");
    let mut emitted = 0;
    let summary = scanner.search(
        &matcher,
        MustNotRead,
        &Control::default(),
        || true,
        |_| {
            emitted += 1;
            Ok(true)
        },
    )?;
    assert_eq!(summary.matches, 0);
    assert_eq!(emitted, 0);
    Ok(())
}

#[test]
fn sink_failures_propagate_instead_of_becoming_successful_early_termination() {
    let matcher = CompiledMatcher::compile(&["alpha".into()], &MatchOptions::default())
        .expect("valid matcher");
    let mut scanner = Scanner::new(ScanOptions::default()).expect("valid scanner");
    let error = scanner
        .search(
            &matcher,
            &b"alpha\n"[..],
            &Control::default(),
            || false,
            |_| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected sink rejection",
                ))
            },
        )
        .expect_err("sink failure must propagate");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

/// What `grep` emits for these payloads fed to it as a pipeline stage.
async fn grep(payloads: Vec<PipelinePayload>, args: &[&str]) -> Vec<Val> {
    let env = Env::for_command();
    fshell_builtins::init(&env);
    let grep = env.get_builtin("grep").expect("grep is registered");
    let (input_tx, input_rx) = tokio::sync::mpsc::channel(2);
    let (output_tx, mut output_rx) = tokio::sync::mpsc::channel(2);
    let arguments: Vec<Val> = args.iter().map(|s| Val::String((*s).into())).collect();
    let producer = tokio::spawn(async move {
        for payload in payloads {
            if input_tx.send(payload).await.is_err() {
                break;
            }
        }
    });
    let search = tokio::task::spawn_blocking(move || {
        grep(Some(input_rx), arguments, &env, output_tx.into(), None).map_err(Box::new)
    });
    let mut output = vec![];
    while let Some(payload) = output_rx.recv().await {
        match payload {
            PipelinePayload::Data(value) => output.push((*value).clone()),
            other => output.push(Val::String(format!("unexpected payload {other:?}"))),
        }
    }
    let result = search.await.expect("grep ran to completion");
    assert!(
        result
            .as_ref()
            .map_or_else(|e| e.is_condition_false(), |()| true,),
        "{result:?}"
    );
    producer.await.expect("the producer finished");
    output
}

fn record(field: &str, value: &str) -> Val {
    Val::Map(
        [(field.into(), Val::String(value.into()))]
            .into_iter()
            .collect(),
    )
}

#[tokio::test]
async fn grep_preserves_utf8_at_every_chunk_boundary() {
    let bytes = "before\nαβ\nafter\n終".as_bytes();
    for size in 1..=bytes.len() {
        let payloads = bytes
            .chunks(size)
            .map(|b| PipelinePayload::Bytes(b.to_vec().into()))
            .collect();
        assert_eq!(
            grep(payloads, &["αβ|終"]).await,
            [Val::String("αβ".into()), Val::String("終".into())],
            "chunks of {size} bytes"
        );
    }
}

#[tokio::test]
async fn grep_keeps_the_bytes_of_a_line_that_is_not_utf8() {
    let payloads = vec![PipelinePayload::Bytes(b"prefix\xff\n".to_vec().into())];
    assert_eq!(
        grep(payloads, &["-F", "prefix"]).await,
        [Val::Blob(b"prefix\xff".to_vec())]
    );
}

#[tokio::test]
async fn grep_matches_a_record_by_its_values_and_passes_it_whole() {
    let value = record("needle", "haystack");
    let payloads = || vec![PipelinePayload::Data(std::sync::Arc::new(value.clone()))];
    assert!(grep(payloads(), &["needle"]).await.is_empty());
    assert_eq!(grep(payloads(), &["^haystack$"]).await, [value]);
}

#[tokio::test]
async fn grep_counts_lines_and_records_together() {
    let payloads = || {
        vec![
            PipelinePayload::Bytes(b"hit\n".to_vec().into()),
            PipelinePayload::Data(std::sync::Arc::new(record("value", "hit"))),
            PipelinePayload::Bytes(b"miss\nhit\n".to_vec().into()),
        ]
    };
    assert_eq!(grep(payloads(), &["-c", "hit"]).await, [Val::Int(3)]);
    assert_eq!(grep(payloads(), &["-cm2", "hit"]).await, [Val::Int(2)]);
}

#[tokio::test]
async fn grep_quiet_emits_nothing_and_count_only_the_total() {
    let payloads = || vec![PipelinePayload::Bytes(b"hit\nhit\nmiss\n".to_vec().into())];
    assert!(grep(payloads(), &["-q", "hit"]).await.is_empty());
    assert_eq!(grep(payloads(), &["-c", "hit"]).await, [Val::Int(2)]);
}
