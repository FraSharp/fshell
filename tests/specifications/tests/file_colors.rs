// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The colour a file name is drawn in: a default per kind of file, under the
//! user's `LS_COLORS` as `dircolors` writes it.

use fshell_ls::colors::{Kind, Palette};

fn palette() -> Palette {
    Palette::default()
        .with(Kind::Directory, "34")
        .with(Kind::Symlink, "36")
}

#[test]
fn ls_colors_overrides_the_defaults_kind_by_kind() {
    let palette = palette().with_ls_colors("di=01;34:ex=01;32:pi=40;33");
    assert_eq!(palette.sgr(b"src", Kind::Directory), Some("01;34"));
    assert_eq!(palette.sgr(b"link", Kind::Symlink), Some("36"), "kept");
    assert_eq!(palette.sgr(b"run", Kind::Executable), Some("01;32"));
    assert_eq!(palette.sgr(b"fifo", Kind::Fifo), Some("40;33"));
    assert_eq!(palette.sgr(b"plain", Kind::File), None);
}

/// As in GNU `ls`, a suffix colours only a plain file, matches in any case,
/// and the last matching entry wins.
#[test]
fn a_suffix_colours_a_plain_file() {
    let palette = palette().with_ls_colors("ex=31:*.tar=01;31:*.TAR.gz=35:*.rs=33");
    assert_eq!(palette.sgr(b"x.RS", Kind::File), Some("33"));
    assert_eq!(palette.sgr(b"x.tar.gz", Kind::File), Some("35"));
    assert_eq!(palette.sgr(b"x.tar", Kind::File), Some("01;31"));
    assert_eq!(palette.sgr(b"build.rs", Kind::Executable), Some("31"));
    assert_eq!(palette.sgr(b"src.rs", Kind::Directory), Some("34"));
    assert_eq!(
        palette.sgr(b"rs", Kind::File),
        None,
        "shorter than the suffix"
    );
}

/// Entries `ls` does not use and malformed ones change nothing, and `0`
/// means no colour.
#[test]
fn what_the_palette_cannot_use_is_ignored() {
    let palette = palette().with_ls_colors("ln=target:rs=0:di:=31:*=32:no=bad;x:mi=05:ln=0");
    assert_eq!(palette.sgr(b"link", Kind::Symlink), None);
    assert_eq!(palette.sgr(b"dir", Kind::Directory), Some("34"));
    assert_eq!(palette.sgr(b"plain", Kind::File), None);
}

#[test]
fn painting_wraps_the_shown_name_in_its_colour() {
    let palette = palette();
    let mut out = Vec::new();
    palette
        .paint(&mut out, b"d\n", Kind::Directory, b"d\\n")
        .expect("writing to memory succeeds");
    palette
        .paint(&mut out, b"f", Kind::File, b"f")
        .expect("writing to memory succeeds");
    assert_eq!(out, b"\x1b[34md\\n\x1b[0mf");
}

#[test]
fn the_kind_comes_from_the_file_type_and_permissions() {
    assert_eq!(Kind::from_mode(0o040_755), Kind::Directory);
    assert_eq!(Kind::from_mode(0o120_777), Kind::Symlink);
    assert_eq!(Kind::from_mode(0o010_644), Kind::Fifo);
    assert_eq!(Kind::from_mode(0o140_755), Kind::Socket);
    assert_eq!(Kind::from_mode(0o100_701), Kind::Executable);
    assert_eq!(Kind::from_mode(0o100_644), Kind::File);
}
