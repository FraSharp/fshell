// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The welcome banner's pure decisions: when it is shown, which wordmark it
//! uses, and what it writes to a terminal.

use fshell_engine::locale::is_utf8_from;
use fshell_repl::banner::{
    ASCII_BANNER, BannerInfo, BannerStyle, UNICODE_ART, render, should_print, style,
};

const TEST_INFO: BannerInfo<'static> = BannerInfo {
    version: "9.9.9",
    target: "aarch64-apple-darwin",
    config_dir: "~/.config/fsh",
};

fn expected_unicode() -> String {
    let right = [
        "help    list commands and topics",
        "config  set --save / forget / tui",
        "init    ~/.config/fsh/init.fsh",
    ];
    let mut out = String::new();
    for (index, row) in UNICODE_ART.iter().enumerate() {
        out.push_str(row);
        if let Some(text) = index.checked_sub(1).and_then(|index| right.get(index)) {
            for _ in row.chars().count()..30 {
                out.push(' ');
            }
            out.push_str("    ");
            out.push_str(text);
        }
        out.push('\n');
    }
    out.push_str("\nversion 9.9.9 (aarch64-apple-darwin)\n");
    out.push_str("source  https://github.com/FraSharp/fshell\n");
    out.push_str("disable unsetopt --save welcome\n");
    out
}

#[test]
fn art_is_five_rows_without_trailing_whitespace() {
    assert_eq!(UNICODE_ART.len(), 5);
    for row in UNICODE_ART {
        assert!(!row.is_empty(), "an empty art row");
        assert_eq!(row, row.trim_end(), "trailing whitespace: {row:?}");
        assert!(!row.contains('\t'), "a tab in the art: {row:?}");
        assert!(
            row.chars().count() <= 30,
            "art row wider than the block: {row:?}"
        );
    }
}

#[test]
fn ascii_fallback_is_ascii_only() {
    assert!(ASCII_BANNER.is_ascii());
    assert_eq!(ASCII_BANNER, "fshell");
}

#[test]
fn should_print_only_when_interactive_and_enabled() {
    assert!(should_print(true, true));
    assert!(!should_print(false, true));
    assert!(!should_print(true, false));
    assert!(!should_print(false, false));
}

#[test]
fn style_falls_back_for_ascii_locale_and_dumb_terminal() {
    assert_eq!(style(false, true, true), BannerStyle::Unicode);
    assert_eq!(style(true, true, true), BannerStyle::Ascii);
    assert_eq!(style(false, false, true), BannerStyle::Ascii);
    assert_eq!(style(false, true, false), BannerStyle::Ascii);
}

#[test]
fn plain_render_has_no_escape_sequences() {
    let text = render(BannerStyle::Unicode, &TEST_INFO);
    assert!(!text.contains('\x1b'), "{text:?}");
    assert_eq!(text, expected_unicode());
}

#[test]
fn ascii_render_is_plain() {
    let text = render(BannerStyle::Ascii, &TEST_INFO);
    assert!(!text.contains('\x1b'), "{text:?}");
    assert_eq!(
        text,
        "fshell\n\
         help    list commands and topics\n\
         config  set --save / forget / tui\n\
         init    ~/.config/fsh/init.fsh\n\
         \n\
         version 9.9.9 (aarch64-apple-darwin)\n\
         source  https://github.com/FraSharp/fshell\n\
         disable unsetopt --save welcome\n"
    );
}

#[test]
fn metadata_follows_the_art() {
    let text = render(BannerStyle::Unicode, &TEST_INFO);
    assert!(
        text.lines()
            .any(|line| line == "version 9.9.9 (aarch64-apple-darwin)")
    );
    assert!(
        text.lines()
            .any(|line| line == "source  https://github.com/FraSharp/fshell")
    );
    assert!(
        text.lines()
            .any(|line| line == "disable unsetopt --save welcome")
    );
    assert_eq!(text.lines().count(), 5 + 1 + 3);
}

#[test]
fn locale_precedence_and_utf8_detection() {
    assert!(is_utf8_from(Some("C.UTF-8"), Some("C"), None));
    assert!(is_utf8_from(Some("ja_JP.UTF-8"), None, None));
    assert!(is_utf8_from(None, None, Some("en_US.utf8")));
    assert!(is_utf8_from(Some(""), Some("en_US.UTF-8"), Some("C")));

    assert!(!is_utf8_from(
        Some("C"),
        Some("C.UTF-8"),
        Some("en_US.UTF-8")
    ));
    assert!(!is_utf8_from(None, Some("C"), Some("en_US.UTF-8")));
    assert!(!is_utf8_from(Some("POSIX"), None, None));
    assert!(!is_utf8_from(None, None, None));
}
