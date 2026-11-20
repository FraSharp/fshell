// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::theme_ext::ThemeColorNu;
use fshell_core::theme::Theme;
use fshell_engine::line::{CommandKind, Role, Word};
use nu_ansi_term::Style as NuStyle;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyledText {
    pub buffer: Vec<(NuStyle, String)>,
    len: usize,
}

impl StyledText {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, pair: (NuStyle, String)) {
        self.len += pair.1.len();
        self.buffer.push(pair);
    }

    pub fn raw_string(&self) -> String {
        self.buffer.iter().map(|(_, s)| s.as_str()).collect()
    }
}

/// Colours an input line.
///
/// Quotes, comments, here-documents and expansions are lexical, and the same
/// in both grammars, so this pass finds them itself. Whether a word is a
/// keyword, a stage or a command, and whether that command exists, depends on
/// the grammar: those roles come from the line's analysis, which parsed it
/// with the engine that would run it.
pub struct FshellHighlighter {
    alias_state: Option<Arc<crate::alias_expansion::AliasExpansionState>>,
    theme: Arc<Theme>,
}

impl Default for FshellHighlighter {
    fn default() -> Self {
        Self::new()
    }
}

impl FshellHighlighter {
    pub fn new() -> Self {
        Self {
            alias_state: None,
            theme: Arc::new(Theme::default_theme()),
        }
    }

    pub fn with_theme(mut self, theme: Arc<Theme>) -> Self {
        self.theme = theme;
        self
    }

    pub fn update_theme(&mut self, theme: Arc<Theme>) {
        self.theme = theme;
    }

    pub fn with_alias_state(
        mut self,
        state: Arc<crate::alias_expansion::AliasExpansionState>,
    ) -> Self {
        self.alias_state = Some(state);
        self
    }

    /// [`Self::highlight`] in ratatui styles, for the line editor.
    pub fn highlight_ratatui(
        &self,
        line: &str,
        words: &[Word],
    ) -> Vec<ratatui::text::Span<'static>> {
        self.highlight(line, words)
            .buffer
            .into_iter()
            .map(|(ns, s)| {
                let rs = crate::ftui::ansi::convert_ansi_style(ns);
                ratatui::text::Span::styled(s, rs)
            })
            .collect()
    }

    fn role_style(&self, role: Role) -> NuStyle {
        let s = &self.theme.syntax;
        match role {
            Role::Keyword => s.keyword.to_style_bold(),
            Role::Stage => s.pipe.to_style(),
            Role::Command(CommandKind::Builtin | CommandKind::Alias) => s.builtin.to_style_bold(),
            Role::Command(CommandKind::Function | CommandKind::External) => {
                s.function.to_style_bold()
            }
            Role::Command(CommandKind::Dynamic) => s.variable.to_style(),
            Role::Command(CommandKind::Missing) => s.unknown_command.to_style_bold(),
        }
    }

    fn flush_token(&self, token: &mut String, styled: &mut StyledText, words: &[Word]) {
        if token.is_empty() {
            return;
        }
        let tok = std::mem::take(token);
        let start = styled.len;
        let end = start + tok.len();
        let s = &self.theme.syntax;
        let role = words
            .iter()
            .find(|word| word.range.offset() < end && start < word.range.end())
            .map(|word| word.role);
        let style = if let Some(role) = role {
            self.role_style(role)
        } else if tok.starts_with('$') || tok.starts_with('@') {
            s.variable.to_style()
        } else if is_number(&tok) {
            s.number.to_style()
        } else if is_operator(&tok) {
            s.operator.to_style_bold()
        } else {
            s.normal_text.to_style()
        };
        styled.push((style, tok));
    }
}

fn is_number(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let mut has_dot = false;
    let mut has_digit = false;
    for (i, c) in s.chars().enumerate() {
        if c == '-' && i == 0 {
            continue;
        }
        if c == '.' && !has_dot {
            has_dot = true;
            continue;
        }
        if c.is_ascii_digit() {
            has_digit = true;
        } else {
            return false;
        }
    }
    has_digit
}

fn is_operator(s: &str) -> bool {
    matches!(
        s,
        "==" | "!="
            | "<"
            | ">"
            | "<="
            | ">="
            | "+"
            | "-"
            | "*"
            | "/"
            | "."
            | "="
            | "=>"
            | "!"
            | "|>"
    )
}

impl FshellHighlighter {
    /// Highlight a whole buffer.
    ///
    /// The pass is pure: every call starts from the text it is given, so a
    /// here-document in one command cannot tint the next one. The concatenation
    /// of the returned spans is always exactly `input`; styling never drops or
    /// invents a character.
    pub fn highlight(&self, input: &str, words: &[Word]) -> StyledText {
        let mut styled = StyledText::new();
        let s = &self.theme.syntax;
        let comment_style = s.comment.to_style();
        let string_style = s.string.to_style();
        let var_style = s.variable.to_style();
        let escape_style = s.escape.to_style_bold();
        let pipe_style = s.pipe.to_style_bold();
        let alias_style = s.alias.to_style_italic();
        let plain_style = NuStyle::new();

        let chars: Vec<char> = input.chars().collect();
        let mut current_token = String::new();
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut triple: Option<(usize, char)> = None;
        let mut heredoc: Option<(String, bool)> = None;
        let mut arithmetic_depth = 0usize;
        let mut parameter_depth = 0usize;
        let mut i = 0usize;

        while i < chars.len() {
            let c = chars[i];

            // A here-document body is string data until the whole delimiter
            // line. Terminator matching mirrors the parser: the line, minus its
            // ending, must be exactly the delimiter; `<<-` ignores leading tabs.
            if let Some((delimiter, strip_tabs)) = heredoc.as_ref() {
                let line_start = i;
                let mut line_end = i;
                while line_end < chars.len() && chars[line_end] != '\n' {
                    line_end += 1;
                }
                let mut content: String = chars[line_start..line_end].iter().collect();
                if let Some(without_cr) = content.strip_suffix('\r') {
                    content.truncate(without_cr.len());
                }
                let check = if *strip_tabs {
                    content.trim_start_matches('\t')
                } else {
                    content.as_str()
                };
                let matched = check == delimiter;
                let mut end = line_end;
                if end < chars.len() {
                    end += 1;
                }
                let span: String = chars[line_start..end].iter().collect();
                if !span.is_empty() {
                    styled.push((string_style, span));
                }
                i = end;
                if matched {
                    heredoc = None;
                }
                continue;
            }

            // A triple-quoted body is string data across newlines.
            if let Some((start, quote)) = triple {
                if c == quote
                    && i + 2 < chars.len()
                    && chars[i + 1] == quote
                    && chars[i + 2] == quote
                {
                    i += 3;
                    styled.push((string_style, chars[start..i].iter().collect()));
                    triple = None;
                } else {
                    i += 1;
                }
                continue;
            }

            if !in_single
                && !in_double
                && (c == '"' || c == '\'')
                && i + 2 < chars.len()
                && chars[i + 1] == c
                && chars[i + 2] == c
            {
                self.flush_token(&mut current_token, &mut styled, words);
                triple = Some((i, c));
                i += 3;
                continue;
            }

            if escaped {
                current_token.push(c);
                escaped = false;
                i += 1;
                continue;
            }

            if in_single {
                current_token.push(c);
                if c == '\'' {
                    styled.push((string_style, std::mem::take(&mut current_token)));
                    in_single = false;
                }
                i += 1;
                continue;
            }

            if in_double {
                if c == '\\' {
                    if matches!(
                        chars.get(i + 1),
                        Some('n' | 't' | 'r' | '\\' | '"' | '0' | 'x' | 'u')
                    ) {
                        styled.push((string_style, std::mem::take(&mut current_token)));
                    }
                    current_token.push(c);
                    i += 1;
                    if let Some(&nc) = chars.get(i) {
                        if matches!(nc, 'n' | 't' | 'r' | '\\' | '"' | '0') {
                            current_token.push(nc);
                            i += 1;
                            styled.push((escape_style, std::mem::take(&mut current_token)));
                            continue;
                        }
                        if nc == 'x' || nc == 'u' {
                            current_token.push(nc);
                            i += 1;
                            while i < chars.len()
                                && (chars[i].is_ascii_hexdigit()
                                    || chars[i] == '{'
                                    || chars[i] == '}')
                            {
                                current_token.push(chars[i]);
                                i += 1;
                            }
                            styled.push((escape_style, std::mem::take(&mut current_token)));
                            continue;
                        }
                    }
                    continue;
                }
                current_token.push(c);
                if c == '"' {
                    styled.push((string_style, std::mem::take(&mut current_token)));
                    in_double = false;
                }
                i += 1;
                continue;
            }

            // Raw string prefix `r#"…"#`: keep the whole literal as one span.
            if c == '#' && current_token == "r" && chars.get(i + 1) == Some(&'"') {
                current_token.clear();
                let start = i - 1;
                let mut end = i + 2;
                while end + 1 < chars.len() && !(chars[end] == '"' && chars[end + 1] == '#') {
                    end += 1;
                }
                if end + 1 < chars.len() {
                    end += 2;
                } else {
                    end = chars.len();
                }
                styled.push((string_style, chars[start..end].iter().collect()));
                i = end;
                continue;
            }

            if c == '#' && current_token.is_empty() {
                self.flush_token(&mut current_token, &mut styled, words);
                let start = i;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                styled.push((comment_style, chars[start..i].iter().collect()));
                continue;
            }

            if c == '<' && chars.get(i + 1) == Some(&'<') {
                let rest: String = chars[i..].iter().collect();
                if let Some(spec) = fshell_core::scan_heredoc_delimiter(&rest) {
                    self.flush_token(&mut current_token, &mut styled, words);
                    let consumed_chars = rest[..spec.consumed].chars().count();
                    styled.push((string_style, chars[i..i + consumed_chars].iter().collect()));
                    i += consumed_chars;
                    heredoc = Some((spec.delimiter, spec.strip_tabs));
                    continue;
                }
            }

            if c == '$' && chars.get(i + 1) == Some(&'(') && chars.get(i + 2) == Some(&'(') {
                self.flush_token(&mut current_token, &mut styled, words);
                current_token.push_str("$((");
                arithmetic_depth = 2;
                i += 3;
                continue;
            }
            if arithmetic_depth > 0 {
                current_token.push(c);
                match c {
                    '(' => arithmetic_depth += 1,
                    ')' => arithmetic_depth -= 1,
                    _ => {}
                }
                i += 1;
                if arithmetic_depth == 0 {
                    styled.push((var_style, std::mem::take(&mut current_token)));
                }
                continue;
            }

            if c == '$' && chars.get(i + 1) == Some(&'{') {
                self.flush_token(&mut current_token, &mut styled, words);
                current_token.push_str("${");
                parameter_depth = 1;
                i += 2;
                continue;
            }
            if parameter_depth > 0 {
                current_token.push(c);
                match c {
                    '{' => parameter_depth += 1,
                    '}' => parameter_depth -= 1,
                    _ => {}
                }
                i += 1;
                if parameter_depth == 0 {
                    styled.push((var_style, std::mem::take(&mut current_token)));
                }
                continue;
            }

            if c == '$' {
                self.flush_token(&mut current_token, &mut styled, words);
                let mut name = String::from("$");
                i += 1;
                if i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                        name.push(chars[i]);
                        i += 1;
                    }
                } else if i < chars.len()
                    && matches!(
                        chars[i],
                        '?' | '#' | '@' | '!' | '-' | '$' | '*' | '0'..='9'
                    )
                {
                    name.push(chars[i]);
                    i += 1;
                }
                styled.push((var_style, name));
                continue;
            }

            if c == '\'' {
                self.flush_token(&mut current_token, &mut styled, words);
                current_token.push('\'');
                in_single = true;
                i += 1;
                continue;
            }
            if c == '"' {
                self.flush_token(&mut current_token, &mut styled, words);
                current_token.push('"');
                in_double = true;
                i += 1;
                continue;
            }

            if c == '`' {
                self.flush_token(&mut current_token, &mut styled, words);
                let start = i;
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\\' {
                        i = (i + 2).min(chars.len());
                        continue;
                    }
                    if chars[i] == '`' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                styled.push((string_style, chars[start..i].iter().collect()));
                continue;
            }

            if c == '|' {
                self.flush_token(&mut current_token, &mut styled, words);
                styled.push((pipe_style, "|".to_string()));
                i += 1;
                continue;
            }

            if c == ';' || c == '&' {
                self.flush_token(&mut current_token, &mut styled, words);
                let mut text = String::from(c);
                i += 1;
                if c == '&' && i < chars.len() && chars[i] == '&' {
                    text.push('&');
                    i += 1;
                }
                styled.push((plain_style, text));
                continue;
            }

            if c == '\n' {
                self.flush_token(&mut current_token, &mut styled, words);
                styled.push((plain_style, "\n".to_string()));
                i += 1;
                continue;
            }

            if c.is_whitespace() {
                self.flush_token(&mut current_token, &mut styled, words);
                styled.push((plain_style, c.to_string()));
                i += 1;
                continue;
            }

            if c == '\\' {
                current_token.push(c);
                i += 1;
                if i < chars.len() {
                    current_token.push(chars[i]);
                    i += 1;
                }
                continue;
            }

            current_token.push(c);
            i += 1;
        }

        if let Some((start, _)) = triple {
            styled.push((string_style, chars[start..].iter().collect()));
        } else if in_single || in_double {
            if !current_token.is_empty() {
                styled.push((string_style, current_token));
            }
        } else {
            self.flush_token(&mut current_token, &mut styled, words);
        }

        if let Some(ref alias_state) = self.alias_state {
            let expansions = alias_state.active_expansions();
            if !expansions.is_empty() {
                let mut byte_pos = 0;
                for item in &mut styled.buffer {
                    let end = byte_pos + item.1.len();
                    for (start, e_end, _) in &expansions {
                        if byte_pos < *e_end && end > *start {
                            item.0 = alias_style;
                            break;
                        }
                    }
                    byte_pos = end;
                }
            }
        }
        styled
    }
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "a missing span is the failure these tests report"
)]
mod tests {
    use super::*;
    use fshell_core::span::SpanRange;

    fn word(offset: usize, len: usize, role: Role) -> Word {
        Word {
            range: SpanRange::new(offset, len),
            role,
        }
    }

    fn style_of<'a>(text: &'a StyledText, piece: &str) -> &'a NuStyle {
        &text.buffer.iter().find(|(_, s)| s == piece).unwrap().0
    }

    #[test]
    fn every_role_has_its_theme_style() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let input = "if a b c d e f g";
        let roles = [
            ("if", Role::Keyword, s.keyword.to_style_bold()),
            ("a", Role::Stage, s.pipe.to_style()),
            (
                "b",
                Role::Command(CommandKind::Builtin),
                s.builtin.to_style_bold(),
            ),
            (
                "c",
                Role::Command(CommandKind::Alias),
                s.builtin.to_style_bold(),
            ),
            (
                "d",
                Role::Command(CommandKind::Function),
                s.function.to_style_bold(),
            ),
            (
                "e",
                Role::Command(CommandKind::External),
                s.function.to_style_bold(),
            ),
            (
                "f",
                Role::Command(CommandKind::Dynamic),
                s.variable.to_style(),
            ),
            (
                "g",
                Role::Command(CommandKind::Missing),
                s.unknown_command.to_style_bold(),
            ),
        ];
        let words: Vec<Word> = roles
            .iter()
            .map(|(piece, role, _)| {
                let offset = input.find(&format!(" {piece}")).map_or(0, |at| at + 1);
                word(offset, piece.len(), *role)
            })
            .collect();
        let result = hl.highlight(input, &words);
        assert_eq!(result.raw_string(), input);
        for (piece, _, style) in roles {
            assert_eq!(style_of(&result, piece), &style, "style of {piece:?}");
        }
    }

    #[test]
    fn a_word_without_a_role_is_never_a_command_or_keyword() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let result = hl.highlight("if sort zzz", &[]);
        for piece in ["if", "sort", "zzz"] {
            assert_eq!(
                style_of(&result, piece),
                &s.normal_text.to_style(),
                "{piece:?} has no role"
            );
        }
    }

    #[test]
    fn roles_follow_byte_offsets_past_multibyte_text() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let input = "echo \"è\" | grep x";
        let grep = input.find("grep").unwrap();
        let result = hl.highlight(
            input,
            &[word(grep, 4, Role::Command(CommandKind::External))],
        );
        assert_eq!(style_of(&result, "grep"), &s.function.to_style_bold());
        assert_eq!(style_of(&result, "echo"), &s.normal_text.to_style());
    }

    #[test]
    fn lexical_classes_are_found_without_an_analysis() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let result = hl.highlight("echo $HOME 42 == 'q' # note", &[]);
        assert_eq!(style_of(&result, "$HOME"), &s.variable.to_style());
        assert_eq!(style_of(&result, "42"), &s.number.to_style());
        assert_eq!(style_of(&result, "=="), &s.operator.to_style_bold());
        assert_eq!(style_of(&result, "'q'"), &s.string.to_style());
        assert_eq!(style_of(&result, "# note"), &s.comment.to_style());
    }

    #[test]
    fn escapes_in_double_quotes_are_their_own_span() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let result = hl.highlight(r#""hello\nworld""#, &[]);
        assert_eq!(style_of(&result, r"\n"), &s.escape.to_style_bold());
    }

    #[test]
    fn highlighting_is_lossless() {
        let hl = FshellHighlighter::new();
        for input in [
            "cat <<EOF\n    indented\n      more\nEOF\n",
            "cat <<-'EOF'\n\tvalue\n\tEOF\n",
            "cat <<'EOF'\n$HOME stays literal\nEOF\n",
            "cat <<EOF\nbody with } and \"quotes\"\nEOF\n",
            "let q = \"\"\"\n  multi\n  line\n\"\"\"\necho q\n",
            "let q = '''\nraw\n'''\n",
            "echo \"a\nb\" 'c\nd'\n",
            "echo $(date) ${HOME:-/tmp} $((1 << 2))\n",
            "# comment\nls\n",
            "awk '{print $1}' file\n",
            "let x = r#\"a \"b\" c\"#\n",
            "cat <<EOF\r\nbody\r\nEOF\r\n",
            "echo `date\n +%s`\n",
            "let x = \"\u{1f680}\"",
            "è",
        ] {
            assert_eq!(
                hl.highlight(input, &[]).raw_string(),
                input,
                "highlighting lost characters for {input:?}"
            );
        }
    }

    #[test]
    fn a_heredoc_does_not_tint_the_next_buffer() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        hl.highlight("cat <<EOF\nbody\nEOF\n", &[]);
        let next = hl.highlight("ls\n", &[]);
        assert_eq!(style_of(&next, "ls"), &s.normal_text.to_style());
    }

    #[test]
    fn only_an_exact_delimiter_line_ends_a_heredoc() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let input = "cat <<EOF\nEOF   \nEOF\nls\n";
        let result = hl.highlight(input, &[]);
        assert_eq!(result.raw_string(), input);
        assert_eq!(style_of(&result, "EOF   \n"), &s.string.to_style());
        assert_eq!(style_of(&result, "ls"), &s.normal_text.to_style());
    }

    #[test]
    fn a_triple_quoted_body_is_one_string_span() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let input = "let q = \"\"\"\n  multi\n  line\n\"\"\"\necho q\n";
        let result = hl.highlight(input, &[]);
        assert_eq!(
            style_of(&result, "\"\"\"\n  multi\n  line\n\"\"\""),
            &s.string.to_style()
        );
    }

    #[test]
    fn a_comment_stops_at_the_newline() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let result = hl.highlight("# comment\necho hi\n", &[]);
        assert_eq!(style_of(&result, "# comment"), &s.comment.to_style());
        assert_eq!(style_of(&result, "echo"), &s.normal_text.to_style());
    }

    #[test]
    fn a_raw_string_is_one_span() {
        let hl = FshellHighlighter::new();
        let s = Theme::default_theme().syntax;
        let result = hl.highlight(r##"let x = r#"hello"#"##, &[]);
        assert_eq!(style_of(&result, r##"r#"hello"#"##), &s.string.to_style());
    }

    #[test]
    fn ratatui_spans_keep_unicode_text() {
        let hl = FshellHighlighter::new();
        let spans = hl.highlight_ratatui("è", &[]);
        assert_eq!(spans[0].content, "è");
    }
}
