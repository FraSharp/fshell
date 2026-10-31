// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `printf`, shared by both engines.
//!
//! The format is reused until the arguments run out. Output is bytes: `\ddd`
//! and `\xHH` write the byte they name. An argument a numeric conversion
//! cannot read is reported and formatted from the number it starts with,
//! and the command then fails, as in POSIX shells.

/// What `printf` writes, and what it reports about arguments it could not read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Printf {
    pub output: Vec<u8>,
    pub diagnostics: Vec<String>,
}

/// Format `args` with `format`.
pub fn printf(format: &str, args: &[String]) -> Printf {
    let mut state = State {
        out: Printf::default(),
        args,
        next: 0,
    };
    loop {
        let start = state.next;
        if state.pass(format) == Flow::Stop {
            break;
        }
        // Without arguments, or once they are used up, one pass is all; a
        // pass that consumes none would repeat for ever.
        if state.next >= args.len() || state.next == start {
            break;
        }
    }
    state.out
}

#[derive(PartialEq)]
enum Flow {
    Continue,
    /// `\c` in a `%b` argument ends all output.
    Stop,
}

struct State<'a> {
    out: Printf,
    args: &'a [String],
    next: usize,
}

#[derive(Default)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alternate: bool,
    zero: bool,
    width: Option<usize>,
    precision: Option<usize>,
}

impl State<'_> {
    fn argument(&mut self) -> &str {
        let argument = self.args.get(self.next).map_or("", String::as_str);
        self.next += 1;
        argument
    }

    fn pass(&mut self, format: &str) -> Flow {
        let mut chars = format.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => escape(&mut chars, &mut self.out.output, false),
                '%' => {
                    if chars.peek() == Some(&'%') {
                        chars.next();
                        self.out.output.push(b'%');
                        continue;
                    }
                    let spec = self.spec(&mut chars);
                    let conversion = chars.next();
                    let Some(conversion) = conversion.filter(|c| "diouxXcsbqfFeEgG".contains(*c))
                    else {
                        let spelled = conversion.map(String::from).unwrap_or_default();
                        self.out
                            .diagnostics
                            .push(format!("printf: %{spelled}: invalid conversion"));
                        return Flow::Stop;
                    };
                    if self.convert(conversion, &spec) == Flow::Stop {
                        return Flow::Stop;
                    }
                }
                c => {
                    let mut buffer = [0u8; 4];
                    self.out
                        .output
                        .extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                }
            }
        }
        Flow::Continue
    }

    fn spec(&mut self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Spec {
        let mut spec = Spec::default();
        while let Some(&c) = chars.peek() {
            match c {
                '-' => spec.left = true,
                '+' => spec.plus = true,
                ' ' => spec.space = true,
                '#' => spec.alternate = true,
                '0' => spec.zero = true,
                _ => break,
            }
            chars.next();
        }
        spec.width = self.count(chars).map(|width| {
            // A negative `*` width left-justifies.
            if width < 0 {
                spec.left = true;
            }
            width.unsigned_abs() as usize
        });
        if chars.peek() == Some(&'.') {
            chars.next();
            spec.precision = Some(
                self.count(chars)
                    .map_or(0, |precision| precision.max(0) as usize),
            );
        }
        spec
    }

    /// A width or precision: digits, or `*` taking the next argument.
    fn count(&mut self, chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<i64> {
        if chars.peek() == Some(&'*') {
            chars.next();
            let argument = self.argument().to_string();
            return Some(self.integer(&argument));
        }
        let mut digits = String::new();
        while let Some(&c) = chars.peek().filter(|c| c.is_ascii_digit()) {
            digits.push(c);
            chars.next();
        }
        (!digits.is_empty()).then(|| digits.parse().unwrap_or(i64::MAX))
    }

    fn convert(&mut self, conversion: char, spec: &Spec) -> Flow {
        match conversion {
            'd' | 'i' => {
                let argument = self.argument().to_string();
                let value = self.integer(&argument);
                let digits = value.unsigned_abs().to_string();
                let sign = if value < 0 {
                    "-"
                } else if spec.plus {
                    "+"
                } else if spec.space {
                    " "
                } else {
                    ""
                };
                self.number(spec, sign, "", &digits);
            }
            'o' | 'u' | 'x' | 'X' => {
                let argument = self.argument().to_string();
                let value = self.integer(&argument) as u64;
                let digits = match conversion {
                    'o' => format!("{value:o}"),
                    'u' => value.to_string(),
                    'x' => format!("{value:x}"),
                    _ => format!("{value:X}"),
                };
                let prefix = match conversion {
                    'o' if spec.alternate && !digits.starts_with('0') => "0",
                    'x' if spec.alternate && value != 0 => "0x",
                    'X' if spec.alternate && value != 0 => "0X",
                    _ => "",
                };
                self.number(spec, "", prefix, &digits);
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let argument = self.argument().to_string();
                let value = self.float(&argument);
                let text = format_float(value, conversion, spec);
                let (sign, body) = match text.strip_prefix('-') {
                    Some(body) => ("-", body.to_string()),
                    None if spec.plus => ("+", text),
                    None if spec.space => (" ", text),
                    None => ("", text),
                };
                self.pad(spec, sign, &body, spec.zero && value.is_finite());
            }
            'c' => {
                let argument = self.argument();
                let first = argument
                    .chars()
                    .next()
                    .map(String::from)
                    .unwrap_or_default();
                self.pad(spec, "", &first, false);
            }
            's' => {
                let argument = self.argument().to_string();
                let text = truncated(&argument, spec.precision);
                self.pad(spec, "", text, false);
            }
            'b' => {
                let argument = self.argument().to_string();
                let mut bytes = Vec::new();
                let mut chars = argument.chars().peekable();
                let mut stopped = false;
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        if chars.peek() == Some(&'c') {
                            stopped = true;
                            break;
                        }
                        escape(&mut chars, &mut bytes, true);
                    } else {
                        let mut buffer = [0u8; 4];
                        bytes.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                    }
                }
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if bytes.is_ascii() || std::str::from_utf8(&bytes).is_ok() {
                    self.pad(spec, "", truncated(&text, spec.precision), false);
                } else {
                    // Raw bytes keep their values; only their width is padded.
                    self.pad_bytes(spec, &bytes);
                }
                if stopped {
                    return Flow::Stop;
                }
            }
            _ => {
                let argument = self.argument().to_string();
                self.pad(spec, "", &shell_quote(&argument), false);
            }
        }
        Flow::Continue
    }

    /// An integer argument: decimal, `0x` hex, `0` octal, or `'c` for a
    /// character's code. Text after the number is reported.
    fn integer(&mut self, argument: &str) -> i64 {
        let text = argument.trim_start();
        if let Some(rest) = text.strip_prefix(['\'', '"']) {
            return rest.chars().next().map_or(0, |c| c as i64);
        }
        let (negative, digits) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (radix, digits) = if let Some(hex) = digits
            .strip_prefix(['0'])
            .and_then(|d| d.strip_prefix(['x', 'X']))
        {
            (16, hex)
        } else if digits.len() > 1 && digits.starts_with('0') {
            (8, &digits[1..])
        } else {
            (10, digits)
        };
        let length = digits
            .char_indices()
            .find(|(_, c)| !c.is_digit(radix))
            .map_or(digits.len(), |(index, _)| index);
        let magnitude = i128::from_str_radix(&digits[..length], radix).unwrap_or(0);
        let value = if negative { -magnitude } else { magnitude };
        if !text.is_empty() && (length == 0 || length < digits.len()) {
            self.out
                .diagnostics
                .push(format!("printf: {argument}: invalid number"));
        }
        i64::try_from(value).unwrap_or_else(|_| {
            self.out
                .diagnostics
                .push(format!("printf: {argument}: number out of range"));
            if value < 0 { i64::MIN } else { i64::MAX }
        })
    }

    fn float(&mut self, argument: &str) -> f64 {
        let text = argument.trim();
        if let Some(rest) = text.strip_prefix(['\'', '"']) {
            return rest.chars().next().map_or(0.0, |c| c as u32 as f64);
        }
        if text.is_empty() {
            return 0.0;
        }
        // The longest prefix that reads as a number.
        let mut end = text.len();
        while end > 0 {
            if let Ok(value) = text[..end].parse::<f64>() {
                if end < text.len() {
                    self.out
                        .diagnostics
                        .push(format!("printf: {argument}: invalid number"));
                }
                return value;
            }
            end = text[..end]
                .char_indices()
                .last()
                .map_or(0, |(index, _)| index);
        }
        self.out
            .diagnostics
            .push(format!("printf: {argument}: invalid number"));
        0.0
    }

    /// An integer with its sign, prefix, precision (minimum digits) and width.
    fn number(&mut self, spec: &Spec, sign: &str, prefix: &str, digits: &str) {
        let digits = match spec.precision {
            Some(0) if digits == "0" => String::new(),
            Some(precision) if digits.len() < precision => {
                format!("{}{digits}", "0".repeat(precision - digits.len()))
            }
            _ => digits.to_string(),
        };
        let body = format!("{prefix}{digits}");
        // A precision turns off `0` padding, as in C.
        self.pad(spec, sign, &body, spec.zero && spec.precision.is_none());
    }

    fn pad(&mut self, spec: &Spec, sign: &str, body: &str, zeros: bool) {
        let length = sign.len() + body.len();
        let fill = spec.width.unwrap_or(0).saturating_sub(length);
        let output = &mut self.out.output;
        if spec.left {
            output.extend_from_slice(sign.as_bytes());
            output.extend_from_slice(body.as_bytes());
            output.extend(std::iter::repeat_n(b' ', fill));
        } else if zeros {
            output.extend_from_slice(sign.as_bytes());
            output.extend(std::iter::repeat_n(b'0', fill));
            output.extend_from_slice(body.as_bytes());
        } else {
            output.extend(std::iter::repeat_n(b' ', fill));
            output.extend_from_slice(sign.as_bytes());
            output.extend_from_slice(body.as_bytes());
        }
    }

    fn pad_bytes(&mut self, spec: &Spec, bytes: &[u8]) {
        let fill = spec.width.unwrap_or(0).saturating_sub(bytes.len());
        if !spec.left {
            self.out.output.extend(std::iter::repeat_n(b' ', fill));
        }
        self.out.output.extend_from_slice(bytes);
        if spec.left {
            self.out.output.extend(std::iter::repeat_n(b' ', fill));
        }
    }
}

/// At most `precision` bytes of `text`, never splitting a character.
fn truncated(text: &str, precision: Option<usize>) -> &str {
    let Some(mut end) = precision.filter(|precision| *precision < text.len()) else {
        return text;
    };
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Write the escape after a backslash. In the format, `\ddd` is up to three
/// octal digits; in a `%b` argument it is `\0ddd`. Both take `\xHH`.
fn escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut Vec<u8>, argument: bool) {
    let Some(c) = chars.next() else {
        out.push(b'\\');
        return;
    };
    let digits = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, radix: u32, max: usize| {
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
    };
    match c {
        'a' => out.push(0x07),
        'b' => out.push(0x08),
        'e' | 'E' => out.push(0x1b),
        'f' => out.push(0x0c),
        'n' => out.push(b'\n'),
        'r' => out.push(b'\r'),
        't' => out.push(b'\t'),
        'v' => out.push(0x0b),
        '\\' => out.push(b'\\'),
        '"' if !argument => out.push(b'"'),
        '\'' if !argument => out.push(b'\''),
        '0' if argument => {
            let (value, _) = digits(chars, 8, 3);
            out.push(value as u8);
        }
        '0'..='7' if !argument => {
            let (rest, count) = digits(chars, 8, 2);
            let value = (c as u32 - '0' as u32) * 8u32.pow(count as u32) + rest;
            out.push(value as u8);
        }
        'x' => match digits(chars, 16, 2) {
            (_, 0) => out.extend_from_slice(b"\\x"),
            (value, _) => out.push(value as u8),
        },
        other => {
            out.push(b'\\');
            let mut buffer = [0u8; 4];
            out.extend_from_slice(other.encode_utf8(&mut buffer).as_bytes());
        }
    }
}

/// `%f`, `%e` and `%g` as C formats them.
fn format_float(value: f64, conversion: char, spec: &Spec) -> String {
    let upper = conversion.is_ascii_uppercase();
    let text = if !value.is_finite() {
        if value.is_nan() {
            "nan".to_string()
        } else if value < 0.0 {
            "-inf".to_string()
        } else {
            "inf".to_string()
        }
    } else {
        let precision = spec.precision.unwrap_or(6);
        match conversion.to_ascii_lowercase() {
            'f' => format!("{value:.precision$}"),
            'e' => exponential(value, precision),
            _ => {
                let precision = precision.max(1);
                let exponent = if value == 0.0 {
                    0
                } else {
                    // The exponent `%e` would print at this precision.
                    exponential(value, precision - 1)
                        .rsplit('e')
                        .next()
                        .and_then(|e| e.parse::<i32>().ok())
                        .unwrap_or(0)
                };
                let mut text = if exponent < -4 || exponent >= precision as i32 {
                    exponential(value, precision - 1)
                } else {
                    let decimals = (precision as i32 - 1 - exponent).max(0) as usize;
                    format!("{value:.decimals$}")
                };
                if !spec.alternate {
                    text = trim_zeros(&text);
                }
                text
            }
        }
    };
    if upper { text.to_uppercase() } else { text }
}

/// `d.ddde±XX`, the exponent at least two digits.
fn exponential(value: f64, precision: usize) -> String {
    let text = format!("{value:.precision$e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((&text, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.unsigned_abs())
}

/// Drop trailing zeros of the fraction, and the point if nothing follows it.
fn trim_zeros(text: &str) -> String {
    let (number, exponent) = match text.find('e') {
        Some(index) => text.split_at(index),
        None => (text, ""),
    };
    let number = if number.contains('.') {
        number.trim_end_matches('0').trim_end_matches('.')
    } else {
        number
    };
    format!("{number}{exponent}")
}

/// Quote a value so a shell reads it back as one literal word.
fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let mut quoted = String::new();
    for c in value.chars() {
        if !(c.is_ascii_alphanumeric() || "_./-:,+@%^=~".contains(c)) {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(format: &str, args: &[&str]) -> (Vec<u8>, usize) {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        let result = printf(format, &args);
        (result.output, result.diagnostics.len())
    }

    fn text(format: &str, args: &[&str]) -> String {
        String::from_utf8(run(format, args).0).expect("utf-8")
    }

    #[test]
    fn escapes_write_the_bytes_they_name() {
        assert_eq!(run("\\101\\0377\\xff", &[]).0, b"A\x1f7\xff");
        assert_eq!(run("%b", &["\\0351x\\c ignored"]).0, b"\xe9x");
        assert_eq!(text("a\\tb\\n", &[]), "a\tb\n");
    }

    #[test]
    fn integers_with_flags_widths_and_precision() {
        assert_eq!(
            text(
                "%5d|%-5d|%05d|%+d|% d|%.3d",
                &["42", "42", "-42", "1", "1", "7"]
            ),
            "   42|42   |-0042|+1| 1|007"
        );
        assert_eq!(text("%*d|%-*d|", &["5", "3", "-4", "1"]), "    3|1   |");
        assert_eq!(
            text(
                "%o %x %X %#x %#o %u",
                &["8", "255", "255", "255", "8", "-1"]
            ),
            "10 ff FF 0xff 010 18446744073709551615"
        );
        assert_eq!(text("%d %d %d", &["0x10", "010", "'A"]), "16 8 65");
    }

    #[test]
    fn invalid_numbers_are_reported_and_use_their_numeric_prefix() {
        assert_eq!(run("%d|%d", &["abc", "12x"]), (b"0|12".to_vec(), 2));
        assert_eq!(run("%d", &["99999999999999999999"]).1, 1);
        assert_eq!(run("%d", &[""]), (b"0".to_vec(), 0));
    }

    #[test]
    fn floats_as_c_prints_them() {
        assert_eq!(
            text("%f %.2f %e %.3E", &["1.5", "2.345", "1000", "0.0001234"]),
            "1.500000 2.35 1.000000e+03 1.234E-04"
        );
        assert_eq!(
            text(
                "%g %g %g %g %#g",
                &["100000", "1000000", "0.0001", "0.00001", "1"]
            ),
            "100000 1e+06 0.0001 1e-05 1.00000"
        );
        assert_eq!(
            text("%08.2f|%-8.1f|", &["-3.14159", "2"]),
            "-0003.14|2.0     |"
        );
    }

    #[test]
    fn strings_characters_and_reuse() {
        assert_eq!(text("%s,", &["a", "b", "c"]), "a,b,c,");
        assert_eq!(
            text("%.2s|%5s|%-3c|", &["hello", "x", "yz"]),
            "he|    x|y  |"
        );
        assert_eq!(text("%.3s", &["日本語"]), "日");
        assert_eq!(text("%q", &["a b'c"]), "a\\ b\\'c");
        assert_eq!(text("%s %s\\n", &["a"]), "a \n");
        assert_eq!(text("no args\\n", &["ignored"]), "no args\n");
    }
}
