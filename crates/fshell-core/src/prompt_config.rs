// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptConfig {
    #[serde(default)]
    pub left: Vec<SegmentConfig>,
    #[serde(default)]
    pub right: Vec<SegmentConfig>,
    #[serde(default)]
    pub separator_style: SeparatorStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
}

impl Default for PromptConfig {
    fn default() -> Self {
        Self {
            left: vec![
                SegmentConfig::new(
                    SegmentType::CargoRun,
                    Some(ColorSpec::Named("warning".into())),
                    true,
                ),
                SegmentConfig::new(
                    SegmentType::User,
                    Some(ColorSpec::Named("keyword".into())),
                    true,
                ),
                SegmentConfig {
                    shorten: true,
                    ..SegmentConfig::new(
                        SegmentType::Pwd,
                        Some(ColorSpec::Named("string".into())),
                        true,
                    )
                },
                SegmentConfig {
                    show_only_in_repo: true,
                    ..SegmentConfig::new(
                        SegmentType::GitBranch,
                        Some(ColorSpec::Named("ok".into())),
                        true,
                    )
                },
                SegmentConfig {
                    hide_when_clean: true,
                    ..SegmentConfig::new(
                        SegmentType::GitStatus,
                        Some(ColorSpec::Named("ok".into())),
                        false,
                    )
                },
                SegmentConfig {
                    fg: Some(ColorSpec::Conditional {
                        ok: "ok".into(),
                        err: "error".into(),
                    }),
                    ..SegmentConfig::new(SegmentType::Char, None, true)
                },
            ],
            right: vec![
                SegmentConfig {
                    hide_on_success: true,
                    ..SegmentConfig::new(
                        SegmentType::ExitCode,
                        Some(ColorSpec::Named("error".into())),
                        true,
                    )
                },
                SegmentConfig {
                    hide_under_ms: 1000,
                    ..SegmentConfig::new(
                        SegmentType::Duration,
                        Some(ColorSpec::Named("muted".into())),
                        false,
                    )
                },
                SegmentConfig::new(
                    SegmentType::Jobs,
                    Some(ColorSpec::Named("builtin".into())),
                    false,
                ),
            ],
            separator_style: SeparatorStyle::None,
            preset: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SeparatorStyle {
    Arrow,
    Chevron,
    Flame,
    Pipe,
    Slash,
    Dots,
    #[default]
    None,
    Custom(String),
}

impl SeparatorStyle {
    pub fn glyph(&self) -> &str {
        match self {
            Self::Arrow => "\u{e0b0}",
            Self::Chevron => "\u{e0b1}",
            Self::Flame => "\u{e0b2}",
            Self::Pipe => "│",
            Self::Slash => "/",
            Self::Dots => "·",
            Self::None => " ",
            Self::Custom(s) => s,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SegmentType {
    CargoRun,
    User,
    Host,
    Pwd,
    GitBranch,
    GitStatus,
    ExitCode,
    Duration,
    Jobs,
    Char,
    Time,
    Date,
    Timestamp,
    Shlvl,
    Shell,
    Line,
    Aws,
    Kube,
    Venv,
    Ssh,
    Text,
    Separator,
    Newline,
    Custom,
}

impl SegmentType {
    /// The segment type [`SegmentType::name`] gives this name, or that `crun`
    /// and `fsh_crun`, the older names of `cargo_run`, give.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = match name {
            "crun" | "fsh_crun" => "cargo_run",
            other => other,
        };
        serde_json::from_value(serde_json::Value::String(name.to_string())).ok()
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::CargoRun => "cargo_run",
            Self::User => "user",
            Self::Host => "host",
            Self::Pwd => "pwd",
            Self::GitBranch => "git_branch",
            Self::GitStatus => "git_status",
            Self::ExitCode => "exit_code",
            Self::Duration => "duration",
            Self::Jobs => "jobs",
            Self::Char => "char",
            Self::Time => "time",
            Self::Date => "date",
            Self::Timestamp => "timestamp",
            Self::Shlvl => "shlvl",
            Self::Shell => "shell",
            Self::Line => "line",
            Self::Aws => "aws",
            Self::Kube => "kube",
            Self::Venv => "venv",
            Self::Ssh => "ssh",
            Self::Text => "text",
            Self::Separator => "separator",
            Self::Newline => "newline",
            Self::Custom => "custom",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::CargoRun => "Cargo Run Badge",
            Self::User => "User",
            Self::Host => "Host",
            Self::Pwd => "Current Directory",
            Self::GitBranch => "Git Branch",
            Self::GitStatus => "Git Status",
            Self::ExitCode => "Exit Code",
            Self::Duration => "Duration",
            Self::Jobs => "Jobs",
            Self::Char => "Prompt Symbol",
            Self::Time => "Time",
            Self::Date => "Date",
            Self::Timestamp => "Timestamp",
            Self::Shlvl => "Shell Level",
            Self::Shell => "Shell Name",
            Self::Line => "Line Number",
            Self::Aws => "AWS Profile",
            Self::Kube => "Kube Context",
            Self::Venv => "Virtual Env",
            Self::Ssh => "SSH Session",
            Self::Text => "Text",
            Self::Separator => "Separator",
            Self::Newline => "Newline",
            Self::Custom => "Custom Command",
        }
    }

    pub fn fields_for_type(&self) -> &'static [&'static str] {
        macro_rules! fields {
            ($($extra:literal),* $(,)?) => {
                &[
                    "fg",
                    "bg",
                    "bold",
                    "italic",
                    "prefix",
                    "suffix",
                    "show_only_in_repo",
                    "hide_on_success",
                    "hide_when_clean",
                    "hide_under_ms",
                    "separator_style",
                    $($extra,)*
                ]
            };
        }
        match self {
            Self::Pwd => fields!["shorten"],
            Self::Text | Self::Separator => fields!["text"],
            Self::Custom => fields!["command"],
            _ => fields![],
        }
    }

    pub fn all() -> Vec<(&'static str, &'static str, &'static str)> {
        vec![
            ("user", "Current username", "ariel"),
            ("host", "Hostname", "macbook"),
            ("pwd", "Current directory", "~/src/fshell"),
            ("git_branch", "Git branch name", "main"),
            ("git_status", "Git dirty/ahead/behind", "±2 ⇡1"),
            ("exit_code", "Last exit code", "[!] 127"),
            ("duration", "Command runtime", "2.5s"),
            ("jobs", "Background job count", "3 jobs"),
            ("char", "Prompt symbol", "> or #"),
            ("time", "Current time (HH:MM:SS)", "14:32:05"),
            ("date", "Current date (YYYY-MM-DD)", "2026-06-09"),
            ("timestamp", "Short time (HH:MM)", "14:32"),
            ("shlvl", "Shell nesting level", "sh2"),
            ("shell", "Shell name", "fsh"),
            ("line", "History line number", "42"),
            ("aws", "AWS profile name", "dev"),
            ("kube", "kubectl context", "prod-cluster"),
            ("venv", "Python virtualenv", ".venv"),
            ("ssh", "SSH session indicator", "connected"),
            ("text", "Literal text", "your text"),
            ("separator", "Visual separator", "│"),
            ("newline", "Line break", ""),
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SegmentConfig {
    #[serde(rename = "type")]
    pub r#type: SegmentType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<ColorSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<ColorSpec>,
    #[serde(default)]
    pub bold: bool,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default, alias = "hide_on_zero")]
    pub hide_on_success: bool,
    #[serde(default)]
    pub hide_when_clean: bool,
    #[serde(default)]
    pub hide_under_ms: u64,
    #[serde(default)]
    pub show_only_in_repo: bool,
    #[serde(default)]
    pub shorten: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub separator_style: Option<SeparatorStyle>,
}

impl SegmentConfig {
    pub fn new(r#type: SegmentType, fg: Option<ColorSpec>, bold: bool) -> Self {
        Self {
            r#type,
            fg,
            bold,
            ..Default::default()
        }
    }
}

impl Default for SegmentConfig {
    fn default() -> Self {
        Self {
            r#type: SegmentType::Text,
            text: None,
            fg: None,
            bg: None,
            bold: false,
            italic: false,
            prefix: String::new(),
            suffix: String::new(),
            hide_on_success: false,
            hide_when_clean: false,
            hide_under_ms: 0,
            show_only_in_repo: false,
            shorten: false,
            command: None,
            separator_style: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ColorSpec {
    Named(String),
    Hex(String),
    Conditional { ok: String, err: String },
}

impl ColorSpec {
    /// Resolve this ColorSpec into RGB using the active Theme's semantic palette and dictionary.
    pub fn resolve_to_rgb(&self, exit_ok: bool, theme: &crate::theme::Theme) -> (u8, u8, u8) {
        match self {
            ColorSpec::Named(name) => theme.resolve_color(name),
            ColorSpec::Hex(hex) => theme.resolve_color(hex),
            ColorSpec::Conditional { ok, err } => {
                if exit_ok {
                    theme.resolve_color(ok)
                } else {
                    theme.resolve_color(err)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    #[test]
    fn a_segment_type_is_found_by_the_name_it_reports() {
        for (name, _, _) in SegmentType::all() {
            assert_eq!(SegmentType::from_name(name).map(|t| t.name()), Some(name));
        }
        assert_eq!(SegmentType::from_name("crun"), Some(SegmentType::CargoRun));
        assert_eq!(SegmentType::from_name("Pwd"), None);
    }

    #[test]
    fn every_segment_type_advertises_the_fields_the_renderer_applies() {
        let every_type = SegmentType::all()
            .into_iter()
            .map(|(name, _, _)| SegmentType::from_name(name).expect("all() names a segment type"))
            .chain([SegmentType::CargoRun, SegmentType::Custom]);
        for segment_type in every_type {
            let fields = segment_type.fields_for_type();
            let name = segment_type.name();
            for field in [
                "fg",
                "bg",
                "bold",
                "italic",
                "prefix",
                "suffix",
                "show_only_in_repo",
                "hide_on_success",
                "hide_when_clean",
                "hide_under_ms",
                "separator_style",
            ] {
                assert!(
                    fields.contains(&field),
                    "{name} accepts {field} but does not advertise it: {fields:?}"
                );
            }
            for (field, applies) in [
                (
                    "text",
                    matches!(segment_type, SegmentType::Text | SegmentType::Separator),
                ),
                ("command", segment_type == SegmentType::Custom),
                ("shorten", segment_type == SegmentType::Pwd),
            ] {
                assert_eq!(
                    fields.contains(&field),
                    applies,
                    "{name} advertises {field} when applies is {applies}: {fields:?}"
                );
            }
        }
    }

    #[test]
    fn a_segment_that_says_hide_on_zero_loads_as_hide_on_success() {
        let segment: SegmentConfig =
            toml_edit::de::from_str("type = \"exit_code\"\nhide_on_zero = true\n")
                .expect("a segment that still says hide_on_zero deserializes");
        assert!(segment.hide_on_success);

        let written = toml_edit::ser::to_string(&segment).expect("a segment serializes");
        assert!(
            written.contains("hide_on_success = true"),
            "the segment is written under its new name: {written}"
        );
        assert!(
            !written.contains("hide_on_zero"),
            "the segment is not written under its old name: {written}"
        );
    }

    #[test]
    fn a_prompt_that_still_says_a_retired_key_loads_the_same_segments() {
        let retired: PromptConfig = toml_edit::de::from_str(
            "left_separator = \"│\"\n\
             right_separator = \"│\"\n\
             \n\
             [[left]]\n\
             type = \"pwd\"\n\
             separator = \"│\"\n\
             refresh_ms = 5000\n\
             \n\
             [[right]]\n\
             type = \"custom\"\n\
             command = \"date\"\n\
             refresh_ms = 1000\n",
        )
        .expect("a prompt.toml that still names a retired key deserializes");
        let current: PromptConfig = toml_edit::de::from_str(
            "[[left]]\ntype = \"pwd\"\n\n[[right]]\ntype = \"custom\"\ncommand = \"date\"\n",
        )
        .expect("the segments the renderer reads deserialize");

        assert_eq!(retired.left.len(), 1, "the left segment loads");
        assert_eq!(retired.right.len(), 1, "the right segment loads");
        assert_eq!(retired.left[0].r#type, SegmentType::Pwd);
        assert_eq!(retired.right[0].r#type, SegmentType::Custom);
        assert_eq!(
            toml_edit::ser::to_string_pretty(&retired).expect("the loaded prompt serializes"),
            toml_edit::ser::to_string_pretty(&current).expect("the current prompt serializes"),
            "the retired keys leave the prompt the renderer reads unchanged"
        );
    }

    #[test]
    fn test_color_spec_resolution() {
        let theme = Theme::default_theme();
        let spec_named = ColorSpec::Named("ok".into());
        assert_eq!(
            spec_named.resolve_to_rgb(true, &theme),
            theme.status.ok.to_rgb()
        );

        let spec_hex = ColorSpec::Hex("#abcdef".into());
        assert_eq!(spec_hex.resolve_to_rgb(true, &theme), (0xab, 0xcd, 0xef));

        let spec_cond = ColorSpec::Conditional {
            ok: "ok".into(),
            err: "error".into(),
        };
        assert_eq!(
            spec_cond.resolve_to_rgb(true, &theme),
            theme.status.ok.to_rgb()
        );
        assert_eq!(
            spec_cond.resolve_to_rgb(false, &theme),
            theme.status.error.to_rgb()
        );
    }
}
