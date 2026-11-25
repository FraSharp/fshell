// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The interactive welcome banner.

use crate::theme_ext::ThemeColorNu;
use fshell_core::theme::Theme;
use fshell_engine::Env;
use nu_ansi_term::Style;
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

pub const SOURCE: &str = "https://github.com/FraSharp/fshell";

const ART_WIDTH: usize = 30;
const LABEL_WIDTH: usize = 10;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Label,
    Command,
    Flag,
    Value,
    Number,
    Plain,
}

struct Segment {
    text: String,
    role: Role,
}

impl Segment {
    fn new(text: impl Into<String>, role: Role) -> Self {
        Self {
            text: text.into(),
            role,
        }
    }

    fn plain(text: impl Into<String>) -> Self {
        Self::new(text, Role::Plain)
    }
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
pub fn render(style: BannerStyle, info: &BannerInfo<'_>, color: bool, theme: &Theme) -> String {
    let right = right_lines(info);
    let mut out = String::new();

    match style {
        BannerStyle::Unicode => {
            for (index, row) in UNICODE_ART.iter().enumerate() {
                out.push_str(row);
                let width = row.chars().count();
                for _ in width..ART_WIDTH {
                    out.push(' ');
                }
                out.push_str("    ");
                out.push_str(&paint_line(&right[index], color, theme));
                out.push('\n');
            }
        }
        BannerStyle::Ascii => {
            out.push_str(ASCII_BANNER);
            out.push('\n');
            for line in &right {
                out.push_str(&paint_line(line, color, theme));
                out.push('\n');
            }
        }
    }

    out.push('\n');
    for line in metadata_lines(info) {
        out.push_str(&paint_line(&line, color, theme));
        out.push('\n');
    }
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
    let color = fshell_render::color_enabled(
        env.render_settings().color,
        fshell_engine::is_stdout_a_tty(),
    );
    let theme = env.active_theme();
    let rendered = render(chosen, &info, color, theme.as_ref());

    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(rendered.as_bytes());
    let _ = stdout.flush();
}

fn right_lines(info: &BannerInfo<'_>) -> [Vec<Segment>; 5] {
    let init = format!("{}/init.fsh", info.config_dir.trim_end_matches('/'));
    let mut help = label_line("help", "<topic/command>", Role::Value);
    help.push(Segment::plain("  read one topic or command"));

    let config = vec![
        Segment::new("config", Role::Label),
        Segment::plain(" ".repeat(LABEL_WIDTH - "config".len())),
        Segment::new("tui", Role::Command),
        Segment::plain(" -> edit settings; "),
        Segment::new("set", Role::Command),
        Segment::plain(" -> set an option"),
    ];

    let save = vec![
        Segment::plain(" ".repeat(LABEL_WIDTH)),
        Segment::new("set", Role::Command),
        Segment::plain(" "),
        Segment::new("--save", Role::Flag),
        Segment::plain(" -> set it and keep it for later shells"),
    ];

    let forget = vec![
        Segment::plain(" ".repeat(LABEL_WIDTH)),
        Segment::new("forget", Role::Command),
        Segment::plain(" -> remove saved entry; session unchanged"),
    ];

    [
        help,
        config,
        save,
        forget,
        label_line("init", init, Role::Value),
    ]
}

fn metadata_lines(info: &BannerInfo<'_>) -> [Vec<Segment>; 3] {
    let mut version = label_line("version", info.version.to_string(), Role::Number);
    version.push(Segment::plain(" ("));
    version.push(Segment::new(info.target.to_string(), Role::Value));
    version.push(Segment::plain(")"));

    let source = label_line("source", SOURCE.to_string(), Role::Value);

    let mut disable = label_line("disable", "config", Role::Command);
    disable.push(Segment::plain(" "));
    disable.push(Segment::new("set", Role::Command));
    disable.push(Segment::plain(" "));
    disable.push(Segment::new("--save", Role::Flag));
    disable.push(Segment::plain(" welcome false"));

    [version, source, disable]
}

fn label_line(label: &str, text: impl Into<String>, role: Role) -> Vec<Segment> {
    let padding = LABEL_WIDTH.saturating_sub(label.chars().count());
    vec![
        Segment::new(label, Role::Label),
        Segment::plain(" ".repeat(padding)),
        Segment::new(text, role),
    ]
}

fn paint_line(line: &[Segment], color: bool, theme: &Theme) -> String {
    let mut out = String::new();
    for segment in line {
        match (color, role_style(segment.role, theme)) {
            (true, Some(style)) => {
                out.push_str(&style.paint(segment.text.as_str()).to_string());
            }
            _ => out.push_str(&segment.text),
        }
    }
    out
}

fn role_style(role: Role, theme: &Theme) -> Option<Style> {
    match role {
        Role::Label => Some(theme.syntax.keyword.to_style_bold()),
        Role::Command => Some(theme.syntax.builtin.to_style_bold()),
        Role::Flag => Some(theme.syntax.variable.to_style_bold()),
        Role::Value => Some(theme.syntax.string.to_style()),
        Role::Number => Some(theme.syntax.number.to_style()),
        Role::Plain => None,
    }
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
