//! The user's editor, as a command a builtin or a widget can spawn.

use std::path::Path;
use std::process::Command;

/// The editor `env`'s children see: `$VISUAL`, then `$EDITOR`, then `nano`.
/// The value is split on whitespace into a program and its arguments, and an
/// empty value counts as unset. `file` is the last argument.
pub fn command(env: &crate::Env, file: &Path) -> Command {
    command_from(
        |name| env.exported_value(name).map(|value| value.to_text()),
        file,
    )
}

fn command_from(lookup: impl Fn(&str) -> Option<String>, file: &Path) -> Command {
    let configured = ["VISUAL", "EDITOR"]
        .into_iter()
        .find_map(|name| lookup(name).filter(|value| !value.trim().is_empty()))
        .unwrap_or_else(|| "nano".to_string());
    let mut words = configured.split_whitespace();
    // A value that is only whitespace was rejected above, so there is a word.
    let mut command = Command::new(words.next().unwrap_or("nano"));
    command.args(words).arg(file);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> (String, Vec<String>) {
        let lookup = |name: &str| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_string())
        };
        let command = command_from(lookup, Path::new("buffer.fsh"));
        (
            command.get_program().to_string_lossy().into_owned(),
            command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect(),
        )
    }

    #[test]
    fn visual_wins_over_editor() {
        assert_eq!(
            resolve(&[("VISUAL", "vi"), ("EDITOR", "ed")]),
            ("vi".to_string(), vec!["buffer.fsh".to_string()])
        );
    }

    #[test]
    fn editor_follows_visual() {
        assert_eq!(
            resolve(&[("EDITOR", "ed")]),
            ("ed".to_string(), vec!["buffer.fsh".to_string()])
        );
    }

    #[test]
    fn nano_is_the_fallback() {
        assert_eq!(
            resolve(&[]),
            ("nano".to_string(), vec!["buffer.fsh".to_string()])
        );
    }

    #[test]
    fn an_empty_value_counts_as_unset() {
        assert_eq!(resolve(&[("VISUAL", ""), ("EDITOR", "ed")]).0, "ed");
        assert_eq!(resolve(&[("VISUAL", "  "), ("EDITOR", "")]).0, "nano");
    }

    #[test]
    fn the_value_splits_into_a_program_and_arguments() {
        assert_eq!(
            resolve(&[("VISUAL", "code --wait")]),
            (
                "code".to_string(),
                vec!["--wait".to_string(), "buffer.fsh".to_string()]
            )
        );
    }
}
