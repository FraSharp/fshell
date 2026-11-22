// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! How file names are coloured: a default per kind of file, overridden by the
//! user's `LS_COLORS` in the format `dircolors` writes.

use std::io::{self, Write};

pub const RESET: &str = "\x1b[0m";
pub const REVERSE: &str = "\x1b[7m";
pub const BOLD: &str = "\x1b[1m";

/// The kinds of file `LS_COLORS` colours by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
    Symlink,
    Executable,
    Fifo,
    Socket,
    BlockDevice,
    CharDevice,
}

impl Kind {
    const COUNT: usize = 8;

    /// The kind a `st_mode` describes.
    #[allow(clippy::unnecessary_cast)]
    pub fn from_mode(mode: u32) -> Self {
        let kind = |bits: libc::mode_t| mode & (libc::S_IFMT as u32) == bits as u32;
        if kind(libc::S_IFDIR) {
            Self::Directory
        } else if kind(libc::S_IFLNK) {
            Self::Symlink
        } else if kind(libc::S_IFIFO) {
            Self::Fifo
        } else if kind(libc::S_IFSOCK) {
            Self::Socket
        } else if kind(libc::S_IFBLK) {
            Self::BlockDevice
        } else if kind(libc::S_IFCHR) {
            Self::CharDevice
        } else if mode & ((libc::S_IXUSR | libc::S_IXGRP | libc::S_IXOTH) as u32) != 0 {
            Self::Executable
        } else {
            Self::File
        }
    }

    fn key(key: &str) -> Option<Self> {
        Some(match key {
            "fi" => Self::File,
            "di" => Self::Directory,
            "ln" => Self::Symlink,
            "ex" => Self::Executable,
            "pi" => Self::Fifo,
            "so" => Self::Socket,
            "bd" => Self::BlockDevice,
            "cd" => Self::CharDevice,
            _ => return None,
        })
    }
}

/// The SGR parameters (`01;34`) each kind of file and each name suffix is
/// drawn with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Palette {
    kinds: [Option<String>; Kind::COUNT],
    suffixes: Vec<(String, String)>,
}

impl Palette {
    /// Draw `kind` with the SGR parameters `sgr`.
    pub fn with(mut self, kind: Kind, sgr: &str) -> Self {
        self.kinds[kind as usize] = Some(sgr.to_owned());
        self
    }

    /// Apply an `LS_COLORS` value over this palette. Entries this palette has
    /// no use for (`rs`, `mi`, `or`, `ln=target`, …) are ignored, and so are
    /// malformed ones, as `ls` ignores them.
    pub fn with_ls_colors(mut self, ls_colors: &str) -> Self {
        for entry in ls_colors.split(':') {
            let Some((key, sgr)) = entry.split_once('=') else {
                continue;
            };
            if !sgr.bytes().all(|b| b.is_ascii_digit() || b == b';') {
                continue;
            }
            if let Some(suffix) = key.strip_prefix('*') {
                if !suffix.is_empty() {
                    self.suffixes
                        .push((suffix.to_ascii_lowercase(), sgr.to_owned()));
                }
            } else if let Some(kind) = Kind::key(key) {
                self.kinds[kind as usize] = Some(sgr.to_owned());
            }
        }
        self
    }

    /// The SGR parameters for a file called `name` of `kind`, if it is drawn
    /// in colour. As in GNU `ls`, a name suffix only colours a plain file,
    /// and the last matching suffix wins.
    pub fn sgr(&self, name: &[u8], kind: Kind) -> Option<&str> {
        if kind == Kind::File
            && let Some((_, sgr)) = self.suffixes.iter().rev().find(|(suffix, _)| {
                name.len() >= suffix.len()
                    && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
            })
        {
            return Some(sgr);
        }
        self.kinds[kind as usize]
            .as_deref()
            .filter(|sgr| !sgr.is_empty() && *sgr != "0" && *sgr != "00")
    }

    /// Write `display`, the written form of `name`, in its colour.
    pub fn paint<W: Write + ?Sized>(
        &self,
        out: &mut W,
        name: &[u8],
        kind: Kind,
        display: &[u8],
    ) -> io::Result<()> {
        match self.sgr(name, kind) {
            Some(sgr) => {
                write!(out, "\x1b[{sgr}m")?;
                out.write_all(display)?;
                out.write_all(RESET.as_bytes())
            }
            None => out.write_all(display),
        }
    }
}
