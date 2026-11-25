// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Locale capability queries.
//!
//! The shell does not call `setlocale`; it only asks whether the environment
//! names a UTF-8 locale, which is enough to decide whether a banner or a glyph
//! will render as intended.

/// Whether the process environment names a UTF-8 locale.
///
/// POSIX precedence applies: a non-empty `LC_ALL` wins, then `LC_CTYPE`, then
/// `LANG`. An empty value is treated as unset.
pub fn is_utf8() -> bool {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_ctype = std::env::var("LC_CTYPE").ok();
    let lang = std::env::var("LANG").ok();
    is_utf8_from(lc_all.as_deref(), lc_ctype.as_deref(), lang.as_deref())
}

/// [`is_utf8`] for values supplied by the caller.
///
/// A locale names UTF-8 when its charset suffix spells `UTF-8` or `UTF8`;
/// `C`, `POSIX`, an empty value, and an unset environment do not.
pub fn is_utf8_from(lc_all: Option<&str>, lc_ctype: Option<&str>, lang: Option<&str>) -> bool {
    let value = [lc_all, lc_ctype, lang]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty());
    let Some(value) = value else {
        return false;
    };
    let value = value.to_ascii_lowercase();
    value.contains("utf-8") || value.contains("utf8")
}
