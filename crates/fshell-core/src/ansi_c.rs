// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `$'…'` text: the escapes bash defines, shared by both engines.
//!
//! `\xHH` and `\nnn` name bytes, not characters, so the text is built as
//! bytes and must decode as UTF-8: `$'\xe2\x82\xac'` is `€`.

/// Up to `max` digits in `radix` from `chars`: their value and how many.
fn digits(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    radix: u32,
    max: usize,
) -> (u32, usize) {
    let mut value = 0u32;
    let mut count = 0;
    while count < max {
        match chars.peek().and_then(|c| c.to_digit(radix)) {
            Some(digit) => {
                value = value * radix + digit;
                chars.next();
                count += 1;
            }
            None => break,
        }
    }
    (value, count)
}

/// The text a `$'…'` body stands for.
pub fn unescape(body: &str) -> Result<String, String> {
    let mut out = Vec::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buffer = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
            continue;
        }
        let Some(escape) = chars.next() else {
            out.push(b'\\');
            break;
        };
        match escape {
            'a' => out.push(0x07),
            'b' => out.push(0x08),
            'e' | 'E' => out.push(0x1b),
            'f' => out.push(0x0c),
            'n' => out.push(b'\n'),
            'r' => out.push(b'\r'),
            't' => out.push(b'\t'),
            'v' => out.push(0x0b),
            '\\' | '\'' | '"' | '?' => out.push(escape as u8),
            '0'..='7' => {
                let (rest, count) = digits(&mut chars, 8, 2);
                let first = escape as u32 - '0' as u32;
                let value = first * 8u32.pow(count as u32) + rest;
                out.push((value & 0xff) as u8);
            }
            'x' => match digits(&mut chars, 16, 2) {
                (_, 0) => out.extend_from_slice(b"\\x"),
                (value, _) => out.push(value as u8),
            },
            'u' | 'U' => {
                let max = if escape == 'u' { 4 } else { 8 };
                match digits(&mut chars, 16, max) {
                    (_, 0) => {
                        out.push(b'\\');
                        out.push(escape as u8);
                    }
                    (value, _) => {
                        let c = char::from_u32(value)
                            .ok_or_else(|| format!("invalid unicode code point U+{value:04X}"))?;
                        let mut buffer = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                    }
                }
            }
            'c' => match chars.next() {
                Some(control) if control.is_ascii() => out.push(control as u8 & 0x1f),
                _ => return Err("invalid control escape: \\c needs an ASCII character".into()),
            },
            other => {
                out.push(b'\\');
                let mut buffer = [0u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    String::from_utf8(out).map_err(|error| {
        format!(
            "escapes produce bytes that are not UTF-8 text (invalid at byte {})",
            error.utf8_error().valid_up_to()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::unescape;

    #[test]
    fn byte_escapes_combine_into_utf8() {
        assert_eq!(unescape(r"\xe2\x82\xac").as_deref(), Ok("€"));
        assert_eq!(unescape(r"\342\202\254").as_deref(), Ok("€"));
        assert_eq!(unescape(r"€\U0001F600").as_deref(), Ok("€😀"));
        assert!(unescape(r"\xff").is_err());
    }

    #[test]
    fn bash_escapes() {
        assert_eq!(
            unescape(r"a\tb\n\e[0m\cA\x41\101\q").as_deref(),
            Ok("a\tb\n\u{1b}[0m\u{1}AA\\q")
        );
        assert_eq!(unescape(r"\x4g").as_deref(), Ok("\u{4}g"));
        assert_eq!(unescape(r"\xg").as_deref(), Ok("\\xg"));
    }
}
