// Copyright (C) 2025 Francesco Duca <f.duca00@gmail.com>

//! A word's text with its source quoting still attached.
//!
//! Quoting is a property of how a word was *written*, not of the value it
//! produces, so it must not live on `Val`: a value layer carrying parser
//! provenance would leak syntax into every consumer of `Val`. Expansion that
//! has to respect quoting — globbing and brace expansion here, field splitting
//! in future — runs on this intermediate form instead:
//!
//! ```text
//! StringPart[]  ->  interpolate  ->  ExpandedWord  ->  argv / Val
//! ```
//!
//! Per-fragment granularity is the point. `foo'*'*.rs` is one word whose middle
//! `*` is data and whose trailing `*.rs` is a pattern, so a per-word "was this
//! quoted" boolean cannot describe it.

use fshell_core::QuoteKind;

/// Characters that are pattern syntax in unquoted source.
fn is_glob_meta(c: char) -> bool {
    matches!(c, '*' | '?' | '[' | ']' | '{' | '}')
}

/// One contiguous run of a word written with a single quoting form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedFragment {
    pub text: String,
    pub quote: QuoteKind,
}

impl ExpandedFragment {
    pub fn new(text: impl Into<String>, quote: QuoteKind) -> Self {
        Self {
            text: text.into(),
            quote,
        }
    }

    /// Whether this fragment's characters are data rather than pattern syntax.
    pub fn is_literal(&self) -> bool {
        self.quote.is_literal()
    }

    /// Render this fragment for a glob pattern.
    ///
    /// Literal fragments are escaped so the matcher reads their characters as
    /// data. `Escaped` fragments hold escape syntax the parser already
    /// normalised (`\*` stays escaped, while a de-escaped `\[` gains one), so
    /// their existing backslashes are left in place rather than doubled.
    fn pattern(&self) -> String {
        if !self.is_literal() {
            return self.text.clone();
        }
        let mut out = String::with_capacity(self.text.len());
        let mut chars = self.text.chars().peekable();
        while let Some(c) = chars.next() {
            if self.quote == QuoteKind::Escaped && c == '\\' {
                // Already an escape: copy it and whatever it escapes verbatim.
                out.push(c);
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
                continue;
            }
            if is_glob_meta(c) || c == '\\' {
                out.push('\\');
            }
            out.push(c);
        }
        out
    }
}

/// A word after interpolation, before it becomes argv.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExpandedWord {
    pub fragments: Vec<ExpandedFragment>,
}

impl ExpandedWord {
    pub fn new(fragments: Vec<ExpandedFragment>) -> Self {
        Self { fragments }
    }

    /// A word of unquoted source text.
    pub fn push(&mut self, text: impl Into<String>, quote: QuoteKind) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        self.fragments.push(ExpandedFragment::new(text, quote));
    }

    /// The word's value: its fragments concatenated.
    ///
    /// This is what the word means as data. Quoting never changes it — only
    /// which characters are pattern syntax, which is what the other methods
    /// describe.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for f in &self.fragments {
            out.push_str(&f.text);
        }
        out
    }

    /// Whether this word must go through pattern processing.
    ///
    /// True when an unquoted fragment carries pattern syntax, or when the word
    /// holds escaped source at all — the matcher is what turns the parser's
    /// retained `\*` into a literal `*`, and a de-escaped `\[` back into data.
    /// A word that is purely quoted has neither, and must reach argv untouched:
    /// that is what makes `'*.rs'` an argument rather than a file list. Tilde
    /// expansion is only active in the leading unquoted fragment, which is
    /// where a shell looks for it.
    pub fn needs_expansion(&self) -> bool {
        for (index, f) in self.fragments.iter().enumerate() {
            match f.quote {
                QuoteKind::Unquoted => {
                    if f.text.contains(is_glob_meta) || f.text.contains("..") {
                        return true;
                    }
                    if index == 0 && f.text.starts_with('~') {
                        return true;
                    }
                }
                QuoteKind::Escaped => return true,
                QuoteKind::Single | QuoteKind::Double => {}
            }
        }
        false
    }

    /// This word as a pattern, with literal fragments escaped.
    pub fn glob_pattern(&self) -> String {
        let mut out = String::new();
        for f in &self.fragments {
            out.push_str(&f.pattern());
        }
        out
    }

    /// The words brace expansion makes of this one. Only unquoted text is
    /// brace syntax; a quoted or interpolated `{`, `,` or `..` is data.
    pub fn expand_braces(&self) -> Vec<ExpandedWord> {
        let chars: Vec<(char, QuoteKind)> = self
            .fragments
            .iter()
            .flat_map(|f| f.text.chars().map(move |c| (c, f.quote)))
            .collect();
        if !chars
            .iter()
            .any(|&(c, quote)| c == '{' && quote == QuoteKind::Unquoted)
        {
            return vec![self.clone()];
        }
        expand_brace_chars(&chars)
            .into_iter()
            .map(|chars| {
                let mut word = ExpandedWord::default();
                for (c, quote) in chars {
                    match word.fragments.last_mut() {
                        Some(last) if last.quote == quote => last.text.push(c),
                        _ => word.fragments.push(ExpandedFragment::new(c, quote)),
                    }
                }
                word
            })
            .collect()
    }

    /// Replace a leading unquoted `~` or `~/` with `home`, which is data.
    pub fn with_tilde(mut self, home: &str) -> Self {
        let Some(first) = self.fragments.first_mut() else {
            return self;
        };
        if first.quote != QuoteKind::Unquoted {
            return self;
        }
        let rest = match first.text.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => rest.to_string(),
            _ => return self,
        };
        first.text = rest;
        self.fragments
            .insert(0, ExpandedFragment::new(home, QuoteKind::Double));
        self.fragments.retain(|f| !f.text.is_empty());
        self
    }
}

/// Brace-expand a word given as characters tagged with their quoting.
fn expand_brace_chars(chars: &[(char, QuoteKind)]) -> Vec<Vec<(char, QuoteKind)>> {
    let syntax = |index: usize, c: char| chars[index] == (c, QuoteKind::Unquoted);
    let mut index = 0;
    while index < chars.len() {
        if !syntax(index, '{') {
            index += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut end = None;
        for position in index..chars.len() {
            if syntax(position, '{') {
                depth += 1;
            } else if syntax(position, '}') {
                depth -= 1;
                if depth == 0 {
                    end = Some(position);
                    break;
                }
            }
        }
        let Some(end) = end else {
            break;
        };
        let content = &chars[index + 1..end];
        let mut alternatives: Vec<Vec<(char, QuoteKind)>> = Vec::new();
        let mut depth = 0i32;
        let mut start = 0;
        for (position, &(c, quote)) in content.iter().enumerate() {
            if quote != QuoteKind::Unquoted {
                continue;
            }
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    alternatives.push(content[start..position].to_vec());
                    start = position + 1;
                }
                _ => {}
            }
        }
        if alternatives.is_empty() {
            if content
                .iter()
                .all(|&(_, quote)| quote == QuoteKind::Unquoted)
            {
                let text: String = content.iter().map(|&(c, _)| c).collect();
                alternatives = fshell_core::glob_utils::brace_range(&text)
                    .into_iter()
                    .map(|word| word.chars().map(|c| (c, QuoteKind::Unquoted)).collect())
                    .collect();
            }
        } else {
            alternatives.push(content[start..].to_vec());
        }
        if alternatives.is_empty() {
            // `{word}` with no comma or range stays as written.
            index = end + 1;
            continue;
        }
        let (prefix, suffix) = (&chars[..index], &chars[end + 1..]);
        return alternatives
            .into_iter()
            .flat_map(|alternative| {
                expand_brace_chars(&[prefix, alternative.as_slice(), suffix].concat())
            })
            .collect();
    }
    vec![chars.to_vec()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::QuoteKind::{Double, Escaped, Single, Unquoted};

    fn word(fragments: &[(&str, QuoteKind)]) -> ExpandedWord {
        ExpandedWord::new(
            fragments
                .iter()
                .map(|(t, q)| ExpandedFragment::new(*t, *q))
                .collect(),
        )
    }

    fn texts(words: Vec<ExpandedWord>) -> Vec<String> {
        words.iter().map(ExpandedWord::text).collect()
    }

    #[test]
    fn braces_expand_only_unquoted_syntax() {
        let w = word(&[("{a,b}", Unquoted), ("*", Single)]);
        assert_eq!(texts(w.expand_braces()), ["a*", "b*"]);
        assert_eq!(texts(w.expand_braces())[0], "a*");
        assert_eq!(w.expand_braces()[0].glob_pattern(), "a\\*");
        let quoted = word(&[("{a,b}", Double)]);
        assert_eq!(texts(quoted.expand_braces()), ["{a,b}"]);
        let mixed = word(&[("{x,", Unquoted), ("y,z", Single), ("}", Unquoted)]);
        assert_eq!(texts(mixed.expand_braces()), ["x", "y,z"]);
        let range = word(&[("{1..7..3}", Unquoted), ("$v", Double)]);
        assert_eq!(texts(range.expand_braces()), ["1$v", "4$v", "7$v"]);
        assert_eq!(
            texts(word(&[("{word}", Unquoted)]).expand_braces()),
            ["{word}"]
        );
    }

    #[test]
    fn a_leading_unquoted_tilde_becomes_the_home_directory() {
        let home = "/home/me";
        assert_eq!(
            word(&[("~/x*", Unquoted)]).with_tilde(home).glob_pattern(),
            "/home/me/x*"
        );
        assert_eq!(word(&[("~", Unquoted)]).with_tilde(home).text(), "/home/me");
        assert_eq!(
            word(&[("~user", Unquoted)]).with_tilde(home).text(),
            "~user"
        );
        assert_eq!(word(&[("~/x", Single)]).with_tilde(home).text(), "~/x");
    }

    #[test]
    fn text_concatenates_regardless_of_quoting() {
        let w = word(&[("foo", Unquoted), ("*", Single), ("*.rs", Unquoted)]);
        assert_eq!(w.text(), "foo**.rs");
    }

    #[test]
    fn fully_quoted_word_has_no_active_expansion() {
        assert!(!word(&[("*", Single), (".rs", Unquoted)]).needs_expansion());
        assert!(!word(&[("*.rs", Double)]).needs_expansion());
        assert!(!word(&[("a;b|c>d", Single)]).needs_expansion());
        assert!(!word(&[("[a,b]", Single)]).needs_expansion());
    }

    #[test]
    fn escaped_words_still_need_the_matcher() {
        // The parser keeps the backslash; the matcher is what resolves it.
        assert!(word(&[("\\*", Escaped), (".rs", Unquoted)]).needs_expansion());
        assert!(word(&[("a", Unquoted), (" ", Escaped), ("b", Unquoted)]).needs_expansion());
    }

    #[test]
    fn unquoted_metacharacters_are_active() {
        assert!(word(&[("*.rs", Unquoted)]).needs_expansion());
        assert!(word(&[("foo", Unquoted), ("*", Single), ("*.rs", Unquoted)]).needs_expansion());
        assert!(word(&[("{a,b}", Unquoted)]).needs_expansion());
        assert!(word(&[("~", Unquoted), ("/src", Unquoted)]).needs_expansion());
    }

    #[test]
    fn quoted_tilde_does_not_expand_but_unquoted_does() {
        assert!(!word(&[("~", Single), ("/src", Unquoted)]).needs_expansion());
        assert!(word(&[("~/src", Unquoted)]).needs_expansion());
    }

    #[test]
    fn a_tilde_that_is_not_leading_is_not_expansion() {
        assert!(!word(&[("a~b", Unquoted)]).needs_expansion());
    }

    #[test]
    fn pattern_escapes_literal_fragments_only() {
        let w = word(&[("foo", Unquoted), ("*", Single), ("*.rs", Unquoted)]);
        assert_eq!(w.glob_pattern(), "foo\\**.rs");
    }

    #[test]
    fn pattern_keeps_escaped_fragments_as_written() {
        // The parser retained the backslash: the matcher must see one escape.
        assert_eq!(
            word(&[("\\*", Escaped), (".rs", Unquoted)]).glob_pattern(),
            "\\*.rs"
        );
        // A de-escaped metacharacter needs one added, or it would open a class.
        assert_eq!(
            word(&[("[", Escaped), ("a", Unquoted)]).glob_pattern(),
            "\\[a"
        );
    }

    #[test]
    fn pattern_escapes_backslashes_inside_quoted_text() {
        assert_eq!(
            word(&[("a\\b", Single), ("*.rs", Unquoted)]).glob_pattern(),
            "a\\\\b*.rs"
        );
    }
}
