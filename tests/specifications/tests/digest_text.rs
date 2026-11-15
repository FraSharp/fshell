// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Digests and object IDs as text: written as lowercase hexadecimal, read
//! back in either case, and anything else refused rather than guessed at.

use fshell_hash::hex::{decode, encode};

#[test]
fn every_byte_is_written_as_two_lowercase_digits() {
    let bytes: Vec<u8> = (0..=255).collect();
    let text = encode(&bytes);
    let expected: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(text, expected);
    assert_eq!(decode(&text), Some(bytes));
    assert_eq!(encode(&[]), "");
}

#[test]
fn either_case_reads_back_and_malformed_text_is_refused() {
    assert_eq!(decode("00Ff7a"), Some(vec![0x00, 0xff, 0x7a]));
    assert_eq!(decode(""), Some(Vec::new()));
    assert_eq!(decode("abc"), None, "odd length");
    assert_eq!(decode("0g"), None, "not a digit");
    assert_eq!(decode("+1"), None, "a sign is not a digit");
    assert_eq!(decode("é"), None, "non-ASCII, two bytes long");
}
