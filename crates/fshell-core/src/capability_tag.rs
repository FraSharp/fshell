// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The written form of a capability: one grammar for `with caps(...)`,
//! `caps.yaml` profiles and the grants a script manifest lists.
//!
//! | tag | grants |
//! |---|---|
//! | `fs.read[:<path>]` | reading `<path>` and everything under it |
//! | `fs.write[:<path>]` | writing `<path>` and everything under it |
//! | `net.all`, `net.*` | connecting anywhere |
//! | `net.<host-glob>` | connecting to matching hosts |
//! | `env.read:<glob>`, `env.write:<glob>` | reading or exporting matching variables |
//! | `process.spawn[:<glob>]` | running any program, or matching ones |
//!
//! A path without one is the base directory; a relative path is resolved
//! against it and a leading `~` against the home directory.

use crate::capability::ResourceHandle;
use std::fmt;
use std::path::{Path, PathBuf};

impl ResourceHandle {
    /// The capability `tag` names, or `None` when it is not a tag.
    pub fn parse_tag(tag: &str, base_dir: &Path, home: Option<&Path>) -> Option<Self> {
        let path = |rest: &str| resolve(rest, base_dir, home);
        Some(match tag {
            "process.spawn" => ResourceHandle::ProcessSpawn,
            "net.all" | "net.*" => ResourceHandle::NetworkAll,
            "fs.read" => ResourceHandle::ReadDir(base_dir.to_path_buf()),
            "fs.write" => ResourceHandle::WriteDir(base_dir.to_path_buf()),
            _ => {
                let (kind, rest) = tag.split_once(':').unwrap_or((tag, ""));
                match kind {
                    "process.spawn" if !rest.is_empty() => {
                        ResourceHandle::ProcessSpawnPath(rest.to_string())
                    }
                    "env.read" if !rest.is_empty() => ResourceHandle::ReadEnv(rest.to_string()),
                    "env.write" if !rest.is_empty() => ResourceHandle::WriteEnv(rest.to_string()),
                    "fs.read" if !rest.is_empty() => ResourceHandle::ReadDir(path(rest)),
                    "fs.write" if !rest.is_empty() => ResourceHandle::WriteDir(path(rest)),
                    _ => {
                        let host = tag.strip_prefix("net.")?;
                        if host.is_empty() || host.contains(':') {
                            return None;
                        }
                        ResourceHandle::NetworkSocket(host.to_string())
                    }
                }
            }
        })
    }
}

fn resolve(rest: &str, base_dir: &Path, home: Option<&Path>) -> PathBuf {
    match (rest.strip_prefix('~'), home) {
        (Some(""), Some(home)) => home.to_path_buf(),
        (Some(sub), Some(home)) if sub.starts_with('/') => home.join(&sub[1..]),
        _ => base_dir.join(rest),
    }
}

/// The tag that parses back to this capability. A file and a directory read
/// the same way, so `ReadFile` and `ReadDir` share `fs.read`.
impl fmt::Display for ResourceHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResourceHandle::ReadDir(path) | ResourceHandle::ReadFile(path) => {
                write!(f, "fs.read:{}", path.display())
            }
            ResourceHandle::WriteDir(path) | ResourceHandle::WriteFile(path) => {
                write!(f, "fs.write:{}", path.display())
            }
            ResourceHandle::NetworkSocket(host) => write!(f, "net.{host}"),
            ResourceHandle::NetworkAll => f.write_str("net.all"),
            ResourceHandle::ReadEnv(glob) => write!(f, "env.read:{glob}"),
            ResourceHandle::WriteEnv(glob) => write!(f, "env.write:{glob}"),
            ResourceHandle::ProcessSpawn => f.write_str("process.spawn"),
            ResourceHandle::ProcessSpawnPath(glob) => write!(f, "process.spawn:{glob}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(tag: &str) -> Option<ResourceHandle> {
        ResourceHandle::parse_tag(tag, Path::new("/work"), Some(Path::new("/home/me")))
    }

    #[test]
    fn every_tag_names_one_capability() {
        let cases = [
            ("process.spawn", ResourceHandle::ProcessSpawn),
            (
                "process.spawn:git",
                ResourceHandle::ProcessSpawnPath("git".into()),
            ),
            ("net.all", ResourceHandle::NetworkAll),
            ("net.*", ResourceHandle::NetworkAll),
            (
                "net.api.*.com",
                ResourceHandle::NetworkSocket("api.*.com".into()),
            ),
            ("env.read:HOME", ResourceHandle::ReadEnv("HOME".into())),
            ("env.write:*", ResourceHandle::WriteEnv("*".into())),
            ("fs.read", ResourceHandle::ReadDir("/work".into())),
            ("fs.write:out", ResourceHandle::WriteDir("/work/out".into())),
            ("fs.read:/etc", ResourceHandle::ReadDir("/etc".into())),
            ("fs.read:~", ResourceHandle::ReadDir("/home/me".into())),
            (
                "fs.write:~/bin",
                ResourceHandle::WriteDir("/home/me/bin".into()),
            ),
        ];
        for (tag, handle) in cases {
            assert_eq!(parse(tag), Some(handle), "{tag}");
        }
    }

    #[test]
    fn a_word_outside_the_grammar_is_not_a_tag() {
        for tag in [
            "",
            "net.",
            "net",
            "fs.read:",
            "env.read",
            "process.spawn:",
            "files",
            "net:x",
        ] {
            assert_eq!(parse(tag), None, "{tag:?}");
        }
    }

    #[test]
    fn a_capability_is_written_as_the_tag_that_names_it() {
        for handle in [
            ResourceHandle::ProcessSpawn,
            ResourceHandle::ProcessSpawnPath("git".into()),
            ResourceHandle::NetworkAll,
            ResourceHandle::NetworkSocket("example.com".into()),
            ResourceHandle::ReadEnv("PATH".into()),
            ResourceHandle::WriteEnv("X_*".into()),
            ResourceHandle::ReadDir("/etc".into()),
            ResourceHandle::WriteDir("/tmp/out".into()),
        ] {
            assert_eq!(parse(&handle.to_string()), Some(handle.clone()), "{handle}");
        }
        assert_eq!(
            ResourceHandle::WriteFile("/tmp/a".into()).to_string(),
            "fs.write:/tmp/a"
        );
    }
}
