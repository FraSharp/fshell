// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Prompt surface commit and text utilities for the inline REPL.
//!
//! Extracted from the REPL loop (`ftui/mod.rs`): transcript commit, prompt
//! boundary normalization, span slicing/styling helpers and completion
//! application. The loop keeps behavior; this module owns the pieces.

use super::buffer::{self, TextBuffer};
use super::completions::CompletionsManager;
use crate::theme_ext::ThemeColorRatatui;
use fshell_core::diagnostic::{Applicability, Diagnostic, LabelStyle};
use fshell_core::theme::Theme;
use fshell_terminal::FshellBackend;
use ratatui::Terminal;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy)]
pub(crate) enum PromptBoundary {
    PreserveCursor,
    NextLine,
}

pub(crate) fn normalize_prompt_boundary(
    out: &mut impl std::io::Write,
    boundary: PromptBoundary,
) -> std::io::Result<()> {
    // Keep the cursor hidden through normalization and the next repaint. Reset
    // style and scrolling margins, restore the saved cursor, and force autowrap
    // on so the inline renderer can rely on terminal-native soft wrapping.
    // Resetting the margins homes the cursor, so it is saved and restored with
    // DECSC/DECRC: mosh ignores the SCO `CSI s`/`CSI u` pair.
    out.write_all(b"\x1b[?25l\x1b[0m\x1b7\x1b[r\x1b8\x1b[?7h")?;
    if matches!(boundary, PromptBoundary::NextLine) {
        out.write_all(b"\r\n")?;
    }
    out.flush()
}

/// Mark where a command's output starts (OSC 133;C): from here the terminal
/// no longer reports clicks to the prompt.
pub(crate) fn mark_command_output(out: &mut impl std::io::Write) -> std::io::Result<()> {
    out.write_all(fshell_terminal::ansi::COMMAND_OUTPUT_START.as_bytes())?;
    out.flush()
}

/// Mark the end of a command's output with its exit status (OSC 133;D).
pub(crate) fn mark_command_finished(
    out: &mut impl std::io::Write,
    status: i64,
) -> std::io::Result<()> {
    fshell_terminal::ansi::command_finished(out, status)?;
    out.flush()
}

pub(crate) fn command_transcript_lines(prompt: &str, command: &str) -> Vec<String> {
    if command.contains('\n') {
        std::iter::once(prompt.to_string())
            .chain(command.split('\n').map(str::to_string))
            .collect()
    } else {
        vec![format!("{prompt}{command}")]
    }
}

pub(crate) fn commit_surface_lines(
    terminal: &mut Option<Terminal<FshellBackend<std::io::Stdout>>>,
    lines: &[String],
) -> std::io::Result<()> {
    let terminal = terminal.as_mut().ok_or_else(|| {
        std::io::Error::other("cannot commit a prompt without an active inline surface")
    })?;
    // Keep Ratatui's visibility bookkeeping in sync with the backend's
    // transcript commit. Otherwise Terminal::drop shows the old cursor after
    // the backend has hidden it, briefly flashing at the previous position.
    terminal.hide_cursor()?;
    terminal.backend_mut().commit_relative_lines(lines)
}

pub(crate) fn slice_spans_by_column(
    spans: &[Span<'static>],
    start_col: usize,
    len_cols: usize,
) -> Vec<Span<'static>> {
    if len_cols == 0 {
        return Vec::new();
    }
    let mut result = Vec::new();
    let end_col = start_col + len_cols;
    let mut current_col = 0;

    for span in spans {
        let span_width = super::width::text_width(span.content.as_ref());
        let span_end_col = current_col + span_width;

        if span_end_col <= start_col || current_col >= end_col {
            current_col = span_end_col;
            continue;
        }

        let local_start = start_col.saturating_sub(current_col);
        let local_end = end_col.saturating_sub(current_col).min(span_width);

        if local_start < local_end {
            let sub = extract_columns_by_width(&span.content, local_start, local_end);
            if !sub.is_empty() {
                result.push(Span::styled(sub, span.style));
            }
        }

        current_col = span_end_col;
    }
    result
}

/// The clusters of `s` that fall in columns `start_col..end_col`. A wide
/// cluster cut by the left edge becomes a space so later columns stay in
/// place; one cut by the right edge is left out.
pub(crate) fn extract_columns_by_width(s: &str, start_col: usize, end_col: usize) -> String {
    let mut out = String::new();
    let mut col = 0;
    for grapheme in s.graphemes(true) {
        let next_col = col + super::width::grapheme_width(grapheme);
        if next_col <= start_col || next_col == col {
            col = next_col;
            continue;
        }
        if col >= end_col || next_col > end_col {
            break;
        }
        if col < start_col || grapheme == "\t" {
            out.push(' ');
        } else {
            out.push_str(grapheme);
        }
        col = next_col;
    }
    out
}

/// How one logical line soft-wraps into rows `width` columns wide: the
/// column each row starts at. A wide cluster that would straddle the right
/// edge moves to the next row, and a line that fills its last row exactly
/// gets an empty row after it, where the terminal would put the cursor.
pub(crate) fn wrap_row_starts(text: &str, width: usize) -> Vec<usize> {
    let width = width.max(1);
    let mut starts = vec![0];
    let mut room = width;
    let mut col = 0;
    for grapheme in text.graphemes(true) {
        let grapheme_width = super::width::grapheme_width(grapheme);
        if grapheme_width > room && room < width {
            starts.push(col);
            room = width;
        }
        room = room.saturating_sub(grapheme_width);
        col += grapheme_width;
    }
    if room == 0 {
        starts.push(col);
    }
    starts
}

/// The row and screen column of line column `col` in a line wrapped at
/// `starts`.
pub(crate) fn wrapped_position(starts: &[usize], col: usize) -> (usize, usize) {
    let row = starts.iter().rposition(|&start| start <= col).unwrap_or(0);
    (row, col - starts[row])
}

/// The spans of one logical line cut into the rows `starts` describes. Text
/// past the line's own columns, such as a ghost suggestion, is clipped at the
/// last row's edge rather than adding rows.
pub(crate) fn wrap_spans(
    spans: &[Span<'static>],
    starts: &[usize],
    width: usize,
) -> Vec<Vec<Span<'static>>> {
    starts
        .iter()
        .enumerate()
        .map(|(row, &start)| {
            let end = starts.get(row + 1).copied().unwrap_or(start + width);
            slice_spans_by_column(spans, start, end - start)
        })
        .collect()
}

/// The characters to underline for a syntax error at the byte span `span`:
/// at least one, and the last one when the error is at the end of the line.
pub(crate) fn error_underline(
    text: &str,
    span: fshell_core::span::SpanRange,
) -> Option<(usize, usize)> {
    let total = text.chars().count();
    if total == 0 {
        return None;
    }
    let start = byte_offset_to_char_index(text, span.offset());
    let end = byte_offset_to_char_index(text, span.offset() + span.len());
    Some(if start >= total {
        (total - 1, total)
    } else {
        (start, end.max(start + 1).min(total))
    })
}

/// The ranges a problem marks in the line: its primary labels.
pub(crate) fn problem_ranges(problem: &Diagnostic) -> Vec<fshell_core::span::SpanRange> {
    problem
        .labels()
        .iter()
        .filter(|label| label.style == LabelStyle::Primary)
        .map(|label| label.range)
        .collect()
}

/// The problems worth showing while the cursor is at `cursor` in `text`.
///
/// Typing at the end of the line, the word being typed can still become the
/// one the problem itself suggests: `sort nam` on the way to `sort name`, or
/// `for i in 1 2; d` on its way to `do`. Those wait until the word is left.
/// A word no correction extends, such as `sort sise` or a field an upstream
/// `map` dropped, is already wrong as written and is reported at once.
pub(crate) fn shown_problems<'a>(
    problems: &'a [Diagnostic],
    text: &str,
    cursor: usize,
    syntax_error: bool,
) -> Vec<&'a Diagnostic> {
    let typing_at_end = cursor >= text.len();
    let in_a_word = typing_at_end && text.ends_with(|c: char| !c.is_whitespace());
    if !in_a_word {
        return problems.iter().collect();
    }
    // A syntax error points at the construct, not at a name it can complete:
    // `d` may be the start of `do`. Any word could still become it.
    if syntax_error {
        return Vec::new();
    }
    problems
        .iter()
        .filter(|problem| !correction_extends_the_word(problem, text))
        .collect()
}

/// Whether the correction a problem suggests begins with the word the problem
/// marks and is longer than it, so the line is on its way to being right.
fn correction_extends_the_word(problem: &Diagnostic, text: &str) -> bool {
    let word = problem
        .labels()
        .iter()
        .filter(|label| label.style == LabelStyle::Primary)
        .map(|label| label.range)
        .find(|range| range.end() == text.len())
        .and_then(|range| text.get(range.offset()..range.end()));
    let Some(word) = word else {
        return false;
    };
    let correction = problem
        .fixes()
        .iter()
        .find_map(|fix| fix.edits.first())
        .map(|edit| edit.replacement.as_str())
        .or_else(|| problem.suggestions().first().map(String::as_str))
        .map(|correction| correction.trim_matches('`'));
    correction
        .is_some_and(|correction| correction.starts_with(word) && correction.len() > word.len())
}

/// The row under the input that says what is wrong, and what would fix it.
/// `apply_key` names the key that applies the fix, when it can be applied to
/// the line as typed.
pub(crate) fn problem_line(
    problem: &Diagnostic,
    apply_key: Option<&str>,
    theme: &Theme,
) -> Line<'static> {
    let mut spans = vec![
        Span::styled("✗ ", theme.status.error.to_style_bold()),
        Span::styled(problem.message().to_string(), theme.status.error.to_style()),
    ];
    if let Some(fix) = problem.fix() {
        spans.push(Span::styled(" · ", theme.status.muted.to_style()));
        spans.push(Span::styled(fix.to_string(), theme.status.muted.to_style()));
    }
    if let Some(key) = apply_key {
        spans.push(Span::styled(" · ", theme.status.muted.to_style()));
        spans.push(Span::styled(
            key.to_string(),
            theme.status.info.to_style_bold(),
        ));
        spans.push(Span::styled(" applies it", theme.status.muted.to_style()));
    }
    Line::from(spans)
}

/// The line `problem`'s fix makes of `text`, and the character the cursor
/// moves to: just after the last edit. Only a fix the shell may apply without
/// asking, whose every edit is to `text` as it stands, is taken.
pub(crate) fn fixed_text(problem: &Diagnostic, text: &str) -> Option<(String, usize)> {
    problem.fixes().iter().find_map(|fix| {
        if fix.applicability != Applicability::MachineApplicable {
            return None;
        }
        let source = &fix.edits.first()?.source;
        if source.source_text() != text {
            return None;
        }
        let fixed = fix.apply_to(source)?;
        let mut edits: Vec<_> = fix.edits.iter().collect();
        edits.sort_by_key(|edit| edit.range.offset());
        let mut shift: isize = 0;
        let mut cursor = 0;
        for edit in edits {
            let start = edit.range.offset().checked_add_signed(shift)?;
            cursor = start + edit.replacement.len();
            shift += edit.replacement.len() as isize - edit.range.len() as isize;
        }
        let cursor = fixed.get(..cursor)?.chars().count();
        Some((fixed, cursor))
    })
}

/// The note a line that overwrote files leaves: which ones, named from the
/// working directory, and that `undo` puts them back.
///
/// Only files that held something reach it: creating a file or appending to
/// one loses nothing, while `sort names.txt > names.txt` empties a file before
/// `sort` reads it, which is when knowing about `undo` matters.
pub(crate) fn overwrite_note(
    overwritten: &[std::path::PathBuf],
    cwd: &std::path::Path,
) -> Option<String> {
    if overwritten.is_empty() {
        return None;
    }
    let names: Vec<String> = overwritten
        .iter()
        .map(|path| path.strip_prefix(cwd).unwrap_or(path).display().to_string())
        .collect();
    let them = if names.len() == 1 { "it" } else { "them" };
    Some(format!(
        "↶ overwrote {} · `undo` puts {them} back",
        names.join(", ")
    ))
}

pub(crate) fn apply_style_override(
    spans: Vec<Span<'static>>,
    start_char_idx: usize,
    end_char_idx: usize,
    override_style: Style,
) -> Vec<Span<'static>> {
    let mut result = Vec::new();
    let mut current_char_idx = 0;

    for span in spans {
        let content = span.content.as_ref();
        let chars: Vec<char> = content.chars().collect();
        let span_len = chars.len();

        if current_char_idx + span_len <= start_char_idx || current_char_idx >= end_char_idx {
            // Span is entirely outside the override range
            result.push(span);
        } else {
            // Span intersects with the override range
            // 1. Before override
            let before_len = start_char_idx.saturating_sub(current_char_idx);
            if before_len > 0 {
                let part1: String = chars[0..before_len].iter().collect();
                result.push(Span::styled(part1, span.style));
            }

            // 2. Overlapping override
            let overlap_start = start_char_idx.saturating_sub(current_char_idx);
            let overlap_end = (end_char_idx.saturating_sub(current_char_idx)).min(span_len);
            if overlap_end > overlap_start {
                let part2: String = chars[overlap_start..overlap_end].iter().collect();
                let combined_style = span.style.patch(override_style);
                result.push(Span::styled(part2, combined_style));
            }

            // 3. After override
            let after_start = (end_char_idx.saturating_sub(current_char_idx)).min(span_len);
            if after_start < span_len {
                let part3: String = chars[after_start..].iter().collect();
                result.push(Span::styled(part3, span.style));
            }
        }
        current_char_idx += span_len;
    }
    result
}

pub(crate) fn get_command_for_cursor(text: &str, cursor_char_idx: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor_char_idx.min(chars.len());

    // Find the start of the current pipeline stage or statement by scanning backward
    let mut boundary = cursor;
    while boundary > 0 {
        let prev = chars[boundary - 1];
        if prev == '|' || prev == ';' || prev == '&' || prev == '(' || prev == '{' {
            break;
        }
        boundary -= 1;
    }

    // Find the first word after the boundary
    let mut pos = boundary;
    // Skip leading whitespace
    while pos < chars.len() && chars[pos].is_whitespace() {
        pos += 1;
    }

    // Read the word
    let mut word = String::new();
    while pos < chars.len() {
        let c = chars[pos];
        if c.is_whitespace()
            || c == '|'
            || c == ';'
            || c == '&'
            || c == '('
            || c == ')'
            || c == '{'
            || c == '}'
        {
            break;
        }
        word.push(c);
        pos += 1;
    }

    word
}

// Completion helpers

/// The char range a completion replaces: the candidate's byte span when it is
/// meaningful, otherwise the word that ends at the cursor.
fn completion_token(
    text_buf: &buffer::TextBuffer,
    line: &str,
    span: crate::autocomplete::TextSpan,
) -> (usize, usize) {
    if span.start < span.end && span.end <= line.len() {
        return (
            byte_offset_to_char_index(line, span.start),
            byte_offset_to_char_index(line, span.end),
        );
    }
    let cursor = text_buf.cursor();
    let start = text_buf.chars()[..cursor]
        .iter()
        .rposition(|&c| c.is_whitespace() || c == '|' || c == '>' || c == '<')
        .map(|index| index + 1)
        .unwrap_or(0);
    (start, cursor)
}

fn replace_chars(text_buf: &mut buffer::TextBuffer, (start, end): (usize, usize), value: &str) {
    text_buf.set_cursor(start);
    for _ in start..end {
        text_buf.delete_right();
    }
    text_buf.insert_str(value);
}

/// Convert a byte offset to a character index.
pub(crate) fn byte_offset_to_char_index(s: &str, byte_offset: usize) -> usize {
    s.char_indices()
        .take_while(|&(index, _)| index < byte_offset)
        .count()
}

/// Accept a completion: replace the token it was computed for with its value.
pub fn apply_completion(
    text_buf: &mut buffer::TextBuffer,
    line: &str,
    suggestion: &crate::autocomplete::CompletionCandidate,
) {
    let token = completion_token(text_buf, line, suggestion.span);
    replace_chars(text_buf, token, &suggestion.value);
    append_completion_tail(text_buf, suggestion);
}

pub(crate) fn accept_first_tab_completion(
    comp_mgr: &mut CompletionsManager,
    text_buf: &mut buffer::TextBuffer,
) {
    if comp_mgr.is_loading() || !comp_mgr.is_visible() || comp_mgr.suggestions.is_empty() {
        return;
    }

    if comp_mgr.suggestions.len() == 1 {
        if let Some(suggestion) = comp_mgr.suggestions.first() {
            let line = text_buf.text();
            apply_completion(text_buf, &line, suggestion);
        }
        comp_mgr.refresh_after_completion(&text_buf.text(), text_buf.cursor());
    } else if !comp_mgr.prefix_accepted() {
        if let (Some(prefix), Some(first)) = (
            comp_mgr.longest_common_prefix(),
            comp_mgr.suggestions.first(),
        ) {
            let line = text_buf.text();
            let token = completion_token(text_buf, &line, first.span);
            let typed: String = text_buf.chars()[token.0..token.1].iter().collect();
            // Candidates match fuzzily and case-insensitively, so the shared
            // prefix only completes the token when it extends what was typed.
            if prefix.chars().count() > typed.chars().count()
                && prefix.to_lowercase().starts_with(&typed.to_lowercase())
            {
                replace_chars(text_buf, token, &prefix);
                append_slash_if_dir(text_buf, &prefix, &comp_mgr.suggestions);
                comp_mgr.update_from_buffer(text_buf, false);
            }
        }
        comp_mgr.accept_prefix();
    } else {
        comp_mgr.select_next();
    }
}

/// After a shared prefix is inserted, continue into the directory it names
/// when one of the candidates is exactly that directory.
pub(crate) fn append_slash_if_dir(
    text_buf: &mut buffer::TextBuffer,
    prefix: &str,
    suggestions: &[crate::autocomplete::CompletionCandidate],
) {
    let names_directory = suggestions.iter().any(|candidate| {
        candidate.kind == crate::autocomplete::CompletionKind::Directory
            && candidate.value.strip_suffix('/') == Some(prefix)
    });
    if text_buf.cursor() == text_buf.len() && names_directory {
        text_buf.insert_char('/');
    }
}

/// Complete the accepted suggestion at the cursor: a directory continues with
/// its trailing '/', and command/flag completions that request it get a
/// trailing space, so `git<Tab>` leaves `git ` and the user can keep typing.
pub(crate) fn append_completion_tail(
    text_buf: &mut buffer::TextBuffer,
    suggestion: &crate::autocomplete::CompletionCandidate,
) {
    if text_buf.cursor() != text_buf.len() {
        return;
    }
    let value = &suggestion.value;
    if suggestion.kind == crate::autocomplete::CompletionKind::Directory {
        if !value.ends_with('/') {
            text_buf.insert_char('/');
        }
    } else if suggestion.kind.append_whitespace() && !value.ends_with(' ') {
        text_buf.insert_char(' ');
    }
}

/// Expand a command-position alias in the buffer when its word terminator is
/// typed. Returns true when the buffer changed. See [`crate::alias_expansion`].
pub(crate) fn try_inline_alias_expansion(
    text_buf: &mut TextBuffer,
    env: &fshell_engine::Env,
    alias_state: &crate::alias_expansion::AliasExpansionState,
) -> bool {
    use crate::alias_expansion::{is_in_command_position, should_expand, word_range_before};

    if !env.options.read().expand_aliases {
        return false;
    }
    let chars = text_buf.chars().to_vec();
    let cursor = text_buf.cursor();
    if cursor > chars.len() {
        return false;
    }
    let line: String = chars.iter().collect();
    let cursor_byte = chars[..cursor].iter().map(|c| c.len_utf8()).sum();
    let Some((word_start, word_end)) = word_range_before(&line, cursor_byte) else {
        return false;
    };
    if !is_in_command_position(&line, word_start) {
        return false;
    }
    let word = &line[word_start..word_end];
    let Some(expansion) = should_expand(word, env) else {
        return false;
    };

    let char_start = line[..word_start].chars().count();
    let char_end = char_start + word.chars().count();
    let expansion_chars = expansion.chars().count();

    // Replace the word with the expansion through the buffer's edit path so the
    // change lands in its undo history.
    text_buf.set_selection(char_start, char_end);
    text_buf.delete_selection();
    text_buf.insert_str(&expansion);
    text_buf.set_cursor(char_start + expansion_chars);

    alias_state.record_expansion(
        word,
        &expansion,
        char_start,
        char_start + expansion_chars,
        word_start,
        word_start + expansion.len(),
    );
    true
}

// Feature 8: multi-line gutter helpers

/// Split highlighted spans into per-line Vec<Vec<Span>> at '\n' boundaries.
/// Each Span's content may contain embedded '\n' characters. Correctly
/// handles leading and consecutive newlines (R3).
pub(crate) fn split_spans_by_newline(spans: &[Span<'static>]) -> Vec<Vec<Span<'static>>> {
    // Flatten all span contents into a single char stream with per-char style,
    // then split at '\n'. This avoids the multi-span byte_offset bug where
    // consecutive spans each starting with '\n' were miscounted.
    let mut styled_chars: Vec<(char, Style)> = Vec::new();
    for span in spans {
        for ch in span.content.chars() {
            styled_chars.push((ch, span.style));
        }
    }
    if styled_chars.is_empty() {
        return vec![Vec::new()];
    }
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_style: Option<Style> = None;
    let flush =
        |cur_text: &mut String, cur_style: &mut Option<Style>, current: &mut Vec<Span<'static>>| {
            if !cur_text.is_empty()
                && let Some(st) = cur_style.take()
            {
                current.push(Span::styled(std::mem::take(cur_text), st));
            }
        };
    for (ch, style) in styled_chars {
        if ch == '\n' {
            flush(&mut cur_text, &mut cur_style, &mut current);
            lines.push(std::mem::take(&mut current));
        } else {
            if cur_style != Some(style) {
                flush(&mut cur_text, &mut cur_style, &mut current);
                cur_style = Some(style);
            }
            cur_text.push(ch);
        }
    }
    flush(&mut cur_text, &mut cur_style, &mut current);
    lines.push(current);
    lines
}
#[cfg(test)]
mod tests {
    use super::*;

    fn problem_at(text: &str, offset: usize, len: usize) -> Diagnostic {
        let source = std::sync::Arc::new(fshell_core::SourceFile::new("<input>", text));
        Diagnostic::engine(fshell_core::ErrorCode::UnknownField, "no field").maybe_with_span(Some(
            fshell_core::Span::new(source, fshell_core::SpanRange::new(offset, len)),
        ))
    }

    #[test]
    fn a_word_on_its_way_to_the_suggestion_waits_until_it_is_left() {
        let text = "ls | sort nam";
        let problems = [problem_at(text, 10, 3).with_suggestion("`name`")];
        assert!(shown_problems(&problems, text, text.len(), false).is_empty());
        assert_eq!(shown_problems(&problems, text, 3, false).len(), 1);
        let left = "ls | sort nam ";
        let problems = [problem_at(left, 10, 3).with_suggestion("`name`")];
        assert_eq!(shown_problems(&problems, left, left.len(), false).len(), 1);
    }

    #[test]
    fn a_word_a_fix_extends_waits_until_it_is_left() {
        let text = "ls | sort nam";
        let problems = [fixable(text, 10, 3, "name")];
        assert!(shown_problems(&problems, text, text.len(), false).is_empty());
    }

    #[test]
    fn a_finished_word_that_no_correction_extends_is_shown_at_once() {
        let text = "ls | map name | sort size";
        let problems = [problem_at(text, 21, 4)];
        assert_eq!(shown_problems(&problems, text, text.len(), false).len(), 1);
        // A mistyped word is not on its way to the correction it suggests.
        let text = "ls | sort nmae";
        let problems = [problem_at(text, 10, 4).with_suggestion("`name`")];
        assert_eq!(shown_problems(&problems, text, text.len(), false).len(), 1);
    }

    #[test]
    fn a_problem_before_the_cursor_is_shown_at_once() {
        let text = "ls | sort nam | count";
        let problems = [problem_at(text, 10, 3)];
        assert_eq!(shown_problems(&problems, text, text.len(), false).len(), 1);
    }

    #[test]
    fn a_syntax_error_waits_while_a_word_is_typed_at_the_end() {
        let text = "for i in 1 2; d";
        let problems = [problem_at(text, 11, 1)];
        assert!(shown_problems(&problems, text, text.len(), true).is_empty());
        assert_eq!(shown_problems(&problems, text, 3, true).len(), 1);
        let spaced = "for i in 1 2; d ";
        let problems = [problem_at(spaced, 11, 1)];
        assert_eq!(
            shown_problems(&problems, spaced, spaced.len(), true).len(),
            1
        );
    }

    fn fixable(text: &str, offset: usize, len: usize, replacement: &str) -> Diagnostic {
        let source = std::sync::Arc::new(fshell_core::SourceFile::new("<input>", text));
        problem_at(text, offset, len).with_fix(fshell_core::diagnostic::Fix::new(
            "did you mean it?",
            Applicability::MachineApplicable,
            vec![fshell_core::diagnostic::Edit {
                source,
                range: fshell_core::SpanRange::new(offset, len),
                replacement: replacement.to_string(),
            }],
        ))
    }

    #[test]
    fn a_fix_rewrites_the_line_and_leaves_the_cursor_after_its_edit() {
        let text = "ls | sort nmae | count";
        let problem = fixable(text, 10, 4, "name");
        assert_eq!(
            fixed_text(&problem, text),
            Some(("ls | sort name | count".to_string(), 14))
        );
        let multibyte = "é | sort nmae";
        let problem = fixable(multibyte, 10, 4, "name");
        assert_eq!(
            fixed_text(&problem, multibyte),
            Some(("é | sort name".to_string(), 13))
        );
    }

    #[test]
    fn a_fix_for_other_text_or_one_to_confirm_is_not_applied() {
        let problem = fixable("ls | sort nmae", 10, 4, "name");
        assert_eq!(fixed_text(&problem, "ls | sort nmae "), None);
        let source = std::sync::Arc::new(fshell_core::SourceFile::new("<input>", "ls | sort nmae"));
        let unsure =
            problem_at("ls | sort nmae", 10, 4).with_fix(fshell_core::diagnostic::Fix::new(
                "maybe",
                Applicability::MaybeIncorrect,
                vec![fshell_core::diagnostic::Edit {
                    source,
                    range: fshell_core::SpanRange::new(10, 4),
                    replacement: "name".to_string(),
                }],
            ));
        assert_eq!(fixed_text(&unsure, "ls | sort nmae"), None);
    }

    #[test]
    fn an_overwrite_note_names_the_files_from_the_working_directory() {
        let cwd = std::path::Path::new("/work");
        assert_eq!(overwrite_note(&[], cwd), None);
        assert_eq!(
            overwrite_note(&["/work/names.txt".into()], cwd).as_deref(),
            Some("↶ overwrote names.txt · `undo` puts it back")
        );
        assert_eq!(
            overwrite_note(&["/work/a.txt".into(), "/elsewhere/b.txt".into()], cwd).as_deref(),
            Some("↶ overwrote a.txt, /elsewhere/b.txt · `undo` puts them back")
        );
    }

    #[test]
    fn a_problem_marks_its_primary_label() {
        let problem = problem_at("ls | sort nam", 10, 3);
        assert_eq!(
            problem_ranges(&problem),
            vec![fshell_core::SpanRange::new(10, 3)]
        );
    }

    #[test]
    fn the_prompt_boundary_restores_the_cursor_the_margin_reset_homes() {
        let mut out = Vec::new();
        normalize_prompt_boundary(&mut out, PromptBoundary::PreserveCursor)
            .expect("writing to a vector succeeds");
        assert_eq!(out, b"\x1b[?25l\x1b[0m\x1b7\x1b[r\x1b8\x1b[?7h");

        let mut out = Vec::new();
        normalize_prompt_boundary(&mut out, PromptBoundary::NextLine)
            .expect("writing to a vector succeeds");
        assert_eq!(out, b"\x1b[?25l\x1b[0m\x1b7\x1b[r\x1b8\x1b[?7h\r\n");
    }

    fn tab_with(line: &str, values: &[&str]) -> String {
        use crate::autocomplete::{CompletionCandidate, CompletionKind, TextSpan};
        let start = line.rfind(' ').map_or(0, |index| index + 1);
        let mut manager = CompletionsManager::new(fshell_engine::Env::new());
        manager.suggestions = values
            .iter()
            .map(|value| {
                CompletionCandidate::new(
                    *value,
                    CompletionKind::File,
                    TextSpan::new(start, line.len()),
                )
            })
            .collect();
        manager.open();
        let mut text_buf = buffer::TextBuffer::new();
        text_buf.insert_str(line);
        accept_first_tab_completion(&mut manager, &mut text_buf);
        text_buf.text()
    }

    #[test]
    fn column_slices_keep_clusters_whole_and_draw_a_tab_as_a_space() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = format!("a\t{family}b");
        assert_eq!(
            extract_columns_by_width(&text, 0, 10),
            format!("a {family}b")
        );
        // Starting inside the wide cluster keeps the columns after it in place.
        assert_eq!(extract_columns_by_width(&text, 3, 10), " b");
        assert_eq!(extract_columns_by_width("e\u{301}x", 0, 1), "e\u{301}");
    }

    #[test]
    fn a_syntax_error_underlines_characters_not_bytes() {
        let text = "echo \"日本語\" )";
        let paren = text.find(')').expect("paren");
        assert_eq!(
            error_underline(text, fshell_core::span::SpanRange::new(paren, 1)),
            Some((11, 12))
        );
        assert_eq!(
            error_underline(text, fshell_core::span::SpanRange::new(text.len(), 0)),
            Some((11, 12))
        );
        assert_eq!(
            error_underline("", fshell_core::span::SpanRange::new(0, 0)),
            None
        );
    }

    #[test]
    fn tab_extends_a_case_insensitive_match_with_the_candidates_spelling() {
        assert_eq!(tab_with("cat rea", &["README.md", "READ.txt"]), "cat READ");
    }

    #[test]
    fn tab_keeps_the_token_when_the_shared_prefix_does_not_extend_it() {
        assert_eq!(tab_with("cat a", &["äb1", "äb2"]), "cat a");
        assert_eq!(tab_with("cat sr", &["users", "usr"]), "cat sr");
    }

    #[test]
    fn tab_extends_a_non_ascii_token_by_whole_characters() {
        assert_eq!(tab_with("cat ä", &["äöb1", "äöb2"]), "cat äöb");
    }

    #[test]
    fn test_split_spans_by_newline_basic() {
        let spans = vec![Span::raw("fn foo() {\n    echo 1\n}")];
        let lines = split_spans_by_newline(&spans);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "fn foo() {"
        );
        assert_eq!(
            lines[1]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "    echo 1"
        );
        assert_eq!(
            lines[2]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "}"
        );
    }

    fn row_texts(rows: &[Vec<Span<'static>>]) -> Vec<String> {
        rows.iter()
            .map(|row| row.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn a_long_line_wraps_after_the_prompt_instead_of_scrolling() {
        let line = "$ > echo abcdefghij";
        let starts = wrap_row_starts(line, 8);
        assert_eq!(starts, vec![0, 8, 16]);
        let spans = vec![Span::raw("$ > "), Span::raw("echo abcdefghij")];
        assert_eq!(
            row_texts(&wrap_spans(&spans, &starts, 8)),
            ["$ > echo", " abcdefg", "hij"]
        );
        assert_eq!(wrapped_position(&starts, 4), (0, 4));
        assert_eq!(wrapped_position(&starts, 9), (1, 1));
        assert_eq!(wrapped_position(&starts, 19), (2, 3));
    }

    #[test]
    fn a_prompt_wider_than_the_terminal_wraps_with_the_input() {
        let starts = wrap_row_starts("0123456789> ab", 6);
        assert_eq!(starts, vec![0, 6, 12]);
        assert_eq!(wrapped_position(&starts, 12), (2, 0));
    }

    #[test]
    fn a_line_that_fills_its_last_row_puts_the_cursor_on_a_new_row() {
        let starts = wrap_row_starts("> abcd", 6);
        assert_eq!(starts, vec![0, 6]);
        assert_eq!(wrapped_position(&starts, 6), (1, 0));
        assert_eq!(wrap_row_starts("", 8), vec![0]);
    }

    #[test]
    fn a_wide_cluster_never_straddles_the_right_edge() {
        let line = "ab日本";
        let starts = wrap_row_starts(line, 5);
        assert_eq!(starts, vec![0, 4]);
        let spans = vec![Span::raw(line)];
        assert_eq!(row_texts(&wrap_spans(&spans, &starts, 5)), ["ab日", "本"]);
        assert_eq!(wrapped_position(&starts, 4), (1, 0));
    }

    #[test]
    fn a_ghost_suggestion_is_clipped_at_the_last_row() {
        let starts = wrap_row_starts("> ab", 6);
        let spans = vec![Span::raw("> ab"), Span::raw("cdefgh")];
        assert_eq!(row_texts(&wrap_spans(&spans, &starts, 6)), ["> abcd"]);
    }

    #[test]
    fn test_split_spans_by_newline_consecutive_and_trailing_newlines() {
        let spans = vec![Span::raw("a\n\nb\n")];
        let lines = split_spans_by_newline(&spans);
        assert_eq!(lines.len(), 4);
        assert_eq!(
            lines[0]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "a"
        );
        assert_eq!(
            lines[1]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            ""
        );
        assert_eq!(
            lines[2]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            "b"
        );
        assert_eq!(
            lines[3]
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>(),
            ""
        );
    }

    #[test]
    fn inline_alias_expansion_edits_and_collapses() {
        let env = fshell_engine::Env::new();
        env.register_alias("gco", "git checkout");
        let state = crate::alias_expansion::AliasExpansionState::new();

        let mut buf = TextBuffer::new();
        buf.insert_str("gco");

        // Typing the word terminator expands the word before it lands.
        assert!(try_inline_alias_expansion(&mut buf, &env, &state));
        assert_eq!(buf.text(), "git checkout");
        assert_eq!(buf.cursor(), "git checkout".chars().count());

        // The terminator the user typed still gets inserted.
        buf.insert_char(' ');
        assert_eq!(buf.text(), "git checkout ");

        // One backspace collapses back to the alias name, keeping the space.
        let collapse = state
            .try_collapse(buf.chars(), buf.cursor())
            .expect("collapse");
        buf.set_selection(collapse.start, collapse.end);
        buf.delete_selection();
        buf.insert_str(&collapse.replacement);
        assert_eq!(buf.text(), "gco ");
    }

    #[test]
    fn inline_alias_expansion_respects_disabled_option() {
        let env = fshell_engine::Env::new();
        env.register_alias("gco", "git checkout");
        env.options.write().expand_aliases = false;
        let state = crate::alias_expansion::AliasExpansionState::new();

        let mut buf = TextBuffer::new();
        buf.insert_str("gco");
        assert!(!try_inline_alias_expansion(&mut buf, &env, &state));
        assert_eq!(buf.text(), "gco");
    }

    #[test]
    fn inline_alias_expansion_skips_argument_position() {
        let env = fshell_engine::Env::new();
        env.register_alias("gco", "git checkout");
        let state = crate::alias_expansion::AliasExpansionState::new();

        let mut buf = TextBuffer::new();
        buf.insert_str("echo gco");
        assert!(!try_inline_alias_expansion(&mut buf, &env, &state));
        assert_eq!(buf.text(), "echo gco");
    }
}
