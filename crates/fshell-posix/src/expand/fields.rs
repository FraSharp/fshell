// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Fields under construction during word expansion.
//!
//! POSIX decides quoting per character, not per word: in `"$a"$b` only `$b`
//! is split and only its wildcards are live. Every expansion therefore
//! appends to [`Fields`] with its own quoting, and splitting and pattern
//! escaping happen as the text arrives.

/// How IFS divides the result of an unquoted expansion.
pub(super) struct Ifs {
    /// IFS whitespace: a run is one delimiter and never makes an empty field.
    space: Vec<char>,
    /// Any other IFS character: each ends a field, which may be empty.
    other: Vec<char>,
}

impl Ifs {
    pub(super) fn new(ifs: &str) -> Self {
        let (space, other) = ifs.chars().partition(|c| matches!(c, ' ' | '\t' | '\n'));
        Self { space, other }
    }

    /// `Some(true)` for IFS whitespace, `Some(false)` for another IFS
    /// character, `None` for ordinary text.
    fn delimiter(&self, c: char) -> Option<bool> {
        if self.space.contains(&c) {
            Some(true)
        } else if self.other.contains(&c) {
            Some(false)
        } else {
            None
        }
    }
}

/// One expanded field.
#[derive(Debug, Default)]
pub(super) struct Field {
    /// The field after quote removal.
    pub(super) text: String,
    /// The field as a shell pattern: quoted characters are escaped with `\`.
    pub(super) pattern: String,
    /// An unquoted wildcard makes the field a pathname pattern.
    pub(super) wildcard: bool,
}

pub(super) struct Fields {
    /// `None` where the context performs no field splitting.
    ifs: Option<Ifs>,
    done: Vec<Field>,
    current: Field,
    /// The current field exists, even while empty (`""`).
    open: bool,
    /// The last delimiter was IFS whitespace that ended a field; an adjacent
    /// non-whitespace delimiter belongs to it rather than making a new one.
    after_space: bool,
}

impl Fields {
    pub(super) fn splitting(ifs: Ifs) -> Self {
        Self::new(Some(ifs))
    }

    pub(super) fn unsplit() -> Self {
        Self::new(None)
    }

    fn new(ifs: Option<Ifs>) -> Self {
        Self {
            ifs,
            done: Vec::new(),
            current: Field::default(),
            open: false,
            after_space: false,
        }
    }

    /// Quoted or escaped text: one piece of a field, never split, never a
    /// wildcard. Even empty, it makes the field exist.
    pub(super) fn quoted(&mut self, text: &str) {
        for c in text.chars() {
            if matches!(c, '\\' | '*' | '?' | '[' | ']') {
                self.current.pattern.push('\\');
            }
            self.current.pattern.push(c);
        }
        self.current.text.push_str(text);
        self.open = true;
        self.after_space = false;
    }

    /// Unquoted text that is not split: wildcards in it stay live.
    pub(super) fn unquoted(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.current.text.push_str(text);
        self.current.pattern.push_str(text);
        self.current.wildcard |= text.contains(['*', '?', '[']);
        self.open = true;
        self.after_space = false;
    }

    /// The result of an expansion: split by IFS and live for pathname
    /// expansion unless it was quoted.
    pub(super) fn expanded(&mut self, text: &str, quoted: bool) {
        if quoted {
            return self.quoted(text);
        }
        let delimiters: Vec<(usize, char, bool)> = match &self.ifs {
            None => return self.unquoted(text),
            Some(ifs) => text
                .char_indices()
                .filter_map(|(index, c)| ifs.delimiter(c).map(|space| (index, c, space)))
                .collect(),
        };
        let mut start = 0;
        for (index, c, space) in delimiters {
            self.unquoted(&text[start..index]);
            if space {
                self.space();
            } else {
                self.delimit();
            }
            start = index + c.len_utf8();
        }
        self.unquoted(&text[start..]);
    }

    /// The boundary between two elements of `"$@"`: the next element starts
    /// a new field even when this one is empty. Unsplit, the elements join
    /// with a space.
    pub(super) fn element_break(&mut self) {
        if self.ifs.is_none() {
            self.quoted(" ");
        } else {
            self.end();
        }
    }

    /// The boundary between two elements of an unquoted `$@`: like IFS
    /// whitespace, it ends a field that exists and makes no empty one.
    pub(super) fn unquoted_element_break(&mut self) {
        if self.ifs.is_none() {
            self.quoted(" ");
        } else {
            self.space();
        }
    }

    fn space(&mut self) {
        if self.open {
            self.end();
            self.after_space = true;
        }
    }

    fn delimit(&mut self) {
        if self.open || !self.after_space {
            self.end();
        }
        self.after_space = false;
    }

    fn end(&mut self) {
        self.done.push(std::mem::take(&mut self.current));
        self.open = false;
    }

    pub(super) fn finish(mut self) -> Vec<Field> {
        if self.open {
            self.end();
        }
        self.done
    }
}

/// Split `text` as the unquoted result of an expansion.
pub fn split_ifs(text: &str, ifs: &str) -> Vec<String> {
    let mut fields = Fields::splitting(Ifs::new(ifs));
    fields.expanded(text, false);
    fields
        .finish()
        .into_iter()
        .map(|field| field.text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(parts: &[(&str, bool)], ifs: &str) -> Vec<String> {
        let mut fields = Fields::splitting(Ifs::new(ifs));
        for (text, quoted) in parts {
            fields.expanded(text, *quoted);
        }
        fields
            .finish()
            .into_iter()
            .map(|field| field.text)
            .collect()
    }

    #[test]
    fn whitespace_runs_collapse_and_trim() {
        assert_eq!(split_ifs("  a \t b\n", " \t\n"), ["a", "b"]);
        assert!(split_ifs("   ", " \t\n").is_empty());
    }

    #[test]
    fn other_delimiters_make_empty_fields_but_not_a_trailing_one() {
        assert_eq!(split_ifs("a::b:", ":"), ["a", "", "b"]);
        assert_eq!(split_ifs(":a", ":"), ["", "a"]);
    }

    #[test]
    fn whitespace_next_to_a_delimiter_belongs_to_it() {
        assert_eq!(split_ifs("a : b", " :"), ["a", "b"]);
        assert_eq!(split_ifs("a : : b", " :"), ["a", "", "b"]);
        assert_eq!(split_ifs("  :b", " :"), ["", "b"]);
    }

    #[test]
    fn quoted_text_joins_the_field_it_touches() {
        assert_eq!(split(&[("x", true), ("a b", false)], " "), ["xa", "b"]);
        assert_eq!(split(&[("a b", false), ("", true)], " "), ["a", "b"]);
        assert_eq!(split(&[("", true)], " "), [""]);
        assert!(split(&[("", false)], " ").is_empty());
    }

    #[test]
    fn quoted_wildcards_are_escaped_in_the_pattern() {
        let mut fields = Fields::unsplit();
        fields.quoted("a*");
        fields.unquoted("*");
        let field = fields.finish().pop().expect("one field");
        assert_eq!(field.text, "a**");
        assert_eq!(field.pattern, "a\\**");
        assert!(field.wildcard);
    }
}
