// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The interactive welcome banner.
//!
//! The art is a static rendering of `toilet -f elite fshell`, kept as rows so
//! the fallback and the tests can reason about it without a font at runtime.
//! It is written in the terminal's default foreground: no gradient, no theme
//! colours, nothing that can turn unreadable on someone else's palette.

use fshell_engine::Env;
use std::io::Write;
use std::path::Path;

/// The five-row wordmark. Each row must stay free of trailing whitespace.
pub const UNICODE_ART: [&str; 5] = [
    "·▄▄▄.▄▄ ·  ▄ .▄▄▄▄ .▄▄▌  ▄▄▌",
    "▐▄▄·▐█ ▀. ██▪▐█▀▄.▀·██•  ██•",
    "██▪ ▄▀▀▀█▄██▀▐█▐▀▀▪▄██▪  ██▪",
    "██▌.▐█▄▪▐███▌▐▀▐█▄▄▌▐█▌▐▌▐█▌▐▌",
    "▀▀▀  ▀▀▀▀ ▀▀▀ · ▀▀▀ .▀▀▀ .▀▀▀",
];

/// The fallback for a locale or terminal that cannot draw the art.
pub const ASCII_BANNER: &str = "fshell";

/// Where the source lives.
pub const SOURCE: &str = "https://github.com/FraSharp/fshell";

const ART_WIDTH: usize = 30;

/// Which wordmark the banner uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerStyle {
    Unicode,
    Ascii,
}

/// The environment a banner describes.
#[derive(Clone, Copy, Debug)]
pub struct BannerInfo<'a> {
    pub version: &'a str,
    pub target: &'a str,
    pub config_dir: &'a str,
}

/// Whether the banner belongs at the start of this session.
pub fn should_print(interactive: bool, welcome: bool) -> bool {
    interactive && welcome
}

/// Choose the wordmark. Any condition that could garble the block characters
/// selects the plain ASCII fallback.
pub fn style(ascii: bool, locale_utf8: bool, term_ui: bool) -> BannerStyle {
    if ascii || !locale_utf8 || !term_ui {
        BannerStyle::Ascii
    } else {
        BannerStyle::Unicode
    }
}

/// Render the banner: art on the left, pointers on the right, metadata below.
pub fn render(style: BannerStyle, info: &BannerInfo<'_>) -> String {
    let right = right_lines(info);
    let mut out = String::new();

    match style {
        BannerStyle::Unicode => {
            for (index, row) in UNICODE_ART.iter().enumerate() {
                out.push_str(row);
                if let Some(text) = index.checked_sub(1).and_then(|index| right.get(index)) {
                    let width = row.chars().count();
                    for _ in width..ART_WIDTH {
                        out.push(' ');
                    }
                    out.push_str("    ");
                    out.push_str(text);
                }
                out.push('\n');
            }
        }
        BannerStyle::Ascii => {
            out.push_str(ASCII_BANNER);
            out.push('\n');
            for text in &right {
                out.push_str(text);
                out.push('\n');
            }
        }
    }

    out.push('\n');
    out.push_str(&labelled(
        "version",
        &format!("{} ({})", info.version, info.target),
    ));
    out.push('\n');
    out.push_str(&labelled("source", SOURCE));
    out.push('\n');
    out.push_str(&labelled("disable", "unsetopt --save welcome"));
    out.push('\n');
    out
}

/// Print the banner when this is an interactive session and the option allows
/// it. Called once, before the first prompt.
pub fn print(env: &Env, interactive: bool) {
    let (welcome, ascii) = {
        let options = env.options.read();
        (options.welcome, options.ascii)
    };
    if !should_print(interactive, welcome) {
        return;
    }

    let chosen = style(
        ascii,
        fshell_engine::locale::is_utf8(),
        fshell_engine::term_supports_ui(),
    );
    let config_dir = fshell_engine::resolve_config_dir()
        .map(|path| display_path(&path))
        .unwrap_or_else(|| "~/.config/fsh".to_string());
    let info = BannerInfo {
        version: fshell_engine::exe::version(),
        target: fshell_engine::exe::target().unwrap_or("unknown"),
        config_dir: &config_dir,
    };
    let rendered = render(chosen, &info);

    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(rendered.as_bytes());
    let _ = stdout.flush();
}

fn right_lines(info: &BannerInfo<'_>) -> [String; 3] {
    let init = format!("{}/init.fsh", info.config_dir.trim_end_matches('/'));
    [
        labelled("help", "list commands and topics"),
        labelled("config", "set --save / forget / tui"),
        labelled("init", &init),
    ]
}

fn labelled(label: &str, text: &str) -> String {
    format!("{label:<8}{text}")
}

fn display_path(path: &Path) -> String {
    let home = std::env::var_os("FSH_HOME").or_else(|| std::env::var_os("HOME"));
    if let Some(home) = home {
        let home = Path::new(&home);
        if let Ok(rest) = path.strip_prefix(home) {
            if rest.as_os_str().is_empty() {
                return "~".to_string();
            }
            return format!("~/{}", rest.display());
        }
    }
    path.display().to_string()
}
