// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Multicall utility shims.
//!
//! `fsh` also runs as a utility when `argv[0]` names one (`ls`). The shims
//! that make that work live in a directory on the user's `PATH`, so they must
//! point at an *installed* shell. A development build that happens to run must
//! never capture them: every `ls` would then spawn that build, and cleaning
//! the build would break the utility for the whole session.
//!
//! A shim answers for the utility it stands in for, so a command line the
//! in-process implementation does not take must reach the real utility rather
//! than fail: [`exec_shadowed_utility`] replaces the process with it.

use std::fs;
use std::path::{Path, PathBuf};

pub const SUPPORTED_UTILITIES: &[&str] = &["ls"];

/// Deploy (and refresh) the utility shims to the installed shell.
///
/// `shell_path` is the shell's own `PATH` (the one commands resolve against),
/// not the process environment: a login shell builds the former before the
/// first prompt, and the latter may never have seen it. Called on every
/// interactive boot, so a shim left behind in an unexpected `PATH` directory is
/// refreshed instead of shadowing the installed shell forever. Silently does
/// nothing when the running binary is not the `fsh` that `PATH` resolves.
pub fn deploy_utility_symlinks(shell_path: Option<&str>) -> Result<(), String> {
    let path = shell_path
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    let Some(installed) = installed_shell(&path) else {
        return Ok(());
    };
    let current = std::env::current_exe()
        .map_err(|e| format!("cannot resolve the running executable: {e}"))?;
    if canonical(&current) != installed {
        return Ok(());
    }

    let home = std::env::var_os("HOME").ok_or_else(|| "HOME not set".to_string())?;
    let mut failure = None;
    for dir in shim_dirs(Path::new(&home), &path) {
        if let Err(error) = deploy_to(&dir, &installed) {
            failure.get_or_insert(error);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// The `fsh` that the shell's `PATH` resolves, canonicalized.
fn installed_shell(path: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join("fsh"))
        .find(|candidate| candidate.is_file())
        .map(|candidate| canonical(&candidate))
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Every directory that should carry a shim.
///
/// Existing shims come first: a stale one earlier in `PATH` would shadow any
/// shim created somewhere else. Without an existing shim, the preferred
/// directories (and finally the first writable `PATH` directory) seed the
/// first deployment.
fn shim_dirs(home: &Path, path: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in std::env::split_paths(path) {
        if is_our_shim(&dir.join(SUPPORTED_UTILITIES[0])) {
            push_unique(&mut dirs, dir);
        }
    }
    for dir in [home.join(".fshell/bin"), home.join(".local/bin")] {
        let has_shim = is_our_shim(&dir.join(SUPPORTED_UTILITIES[0]));
        if has_shim || is_dir_on_path(&dir, path) {
            push_unique(&mut dirs, dir);
        }
    }
    if dirs.is_empty()
        && let Some(writable) = find_writable_path_dir(path)
    {
        push_unique(&mut dirs, writable);
    }
    dirs
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// Whether `link` is a shim this crate would have created: a symlink whose
/// target is named `fsh` (or the older `fshell`).
fn is_our_shim(link: &Path) -> bool {
    let Ok(target) = fs::read_link(link) else {
        return false;
    };
    matches!(
        target.file_name().and_then(|name| name.to_str()),
        Some("fsh" | "fshell")
    )
}

fn deploy_to(bin_dir: &Path, shell: &Path) -> Result<(), String> {
    fs::create_dir_all(bin_dir).map_err(|e| format!("cannot create {}: {e}", bin_dir.display()))?;
    for utility in SUPPORTED_UTILITIES {
        let link = bin_dir.join(utility);
        match fs::symlink_metadata(&link) {
            // A real utility, or a link into something else: not ours to replace.
            Ok(meta) if !meta.file_type().is_symlink() || !is_our_shim(&link) => continue,
            Ok(_) => fs::remove_file(&link)
                .map_err(|e| format!("cannot replace {}: {e}", link.display()))?,
            Err(_) => {}
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(shell, &link)
            .map_err(|e| format!("cannot link {}: {e}", link.display()))?;
        #[cfg(not(unix))]
        return Err("utility shims require a unix host".to_string());
    }
    Ok(())
}

/// The utility `name` that `path` resolves, skipping every shim of this shell
/// and the running binary itself, which would only start this shell again.
pub fn shadowed_utility(name: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let running = std::env::current_exe().ok().map(|exe| canonical(&exe));
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                && !is_our_shim(candidate)
                && running.as_ref() != Some(&canonical(candidate))
        })
}

/// Replace this process with the utility `name` from the process's `PATH`,
/// run with `args`, so its output, exit status and signals are its own.
/// `None` when no such utility exists; otherwise only returns on failure.
pub fn exec_shadowed_utility(name: &str, args: &[std::ffi::OsString]) -> Option<std::io::Error> {
    use std::os::unix::process::CommandExt;
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let program = shadowed_utility(name, &path)?;
    Some(
        std::process::Command::new(program)
            .arg0(name)
            .args(args)
            .exec(),
    )
}

fn is_dir_on_path(dir: &Path, path: &str) -> bool {
    std::env::split_paths(path).any(|entry| entry == dir)
}

fn find_writable_path_dir(path: &str) -> Option<PathBuf> {
    std::env::split_paths(path).find(|dir| dir.is_dir() && is_writable(dir))
}

fn is_writable(dir: &Path) -> bool {
    let test = dir.join(".fsh_write_test");
    let ok = fs::write(&test, "").is_ok();
    let _ = fs::remove_file(&test);
    ok
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fsh_multicall_{label}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn a_real_utility_is_never_replaced() {
        let dir = temp_dir("real");
        let link = dir.join("ls");
        fs::write(&link, "#!/bin/sh\n").expect("write utility");

        deploy_to(&dir, Path::new("/opt/fsh")).expect("deploy");

        assert!(
            !fs::symlink_metadata(&link)
                .expect("metadata")
                .file_type()
                .is_symlink(),
            "a real `ls` must be left alone"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_shim_of_another_program_is_never_replaced() {
        let dir = temp_dir("foreign");
        let link = dir.join("ls");
        std::os::unix::fs::symlink("/usr/bin/ls", &link).expect("symlink");

        deploy_to(&dir, Path::new("/opt/fsh")).expect("deploy");

        assert_eq!(
            fs::read_link(&link).expect("read link"),
            PathBuf::from("/usr/bin/ls"),
            "a symlink that is not ours must be left alone"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn our_shim_is_repointed_at_the_installed_shell() {
        let dir = temp_dir("repoint");
        let link = dir.join("ls");
        std::os::unix::fs::symlink("/build/target/debug/fsh", &link).expect("symlink");

        deploy_to(&dir, Path::new("/installed/bin/fsh")).expect("deploy");

        assert_eq!(
            fs::read_link(&link).expect("read link"),
            PathBuf::from("/installed/bin/fsh")
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_shadowed_utility_is_never_a_shim_of_this_shell() {
        use std::os::unix::fs::PermissionsExt;
        let shims = temp_dir("shims");
        let real = temp_dir("real_utility");
        std::os::unix::fs::symlink("/installed/bin/fsh", shims.join("ls")).expect("shim");
        fs::write(real.join("ls"), "#!/bin/sh\n").expect("utility");
        fs::set_permissions(real.join("ls"), fs::Permissions::from_mode(0o755)).expect("chmod");

        let path = std::env::join_paths([&shims, &real]).expect("path");
        assert_eq!(shadowed_utility("ls", &path), Some(real.join("ls")));
        assert_eq!(shadowed_utility("ls", shims.as_os_str()), None);
        fs::remove_dir_all(&shims).ok();
        fs::remove_dir_all(&real).ok();
    }

    #[test]
    fn the_running_binary_is_never_its_own_shadowed_utility() {
        let dir = temp_dir("self");
        let exe = std::env::current_exe().expect("current exe");
        std::os::unix::fs::symlink(&exe, dir.join("ls")).expect("link to self");
        assert_eq!(shadowed_utility("ls", dir.as_os_str()), None);
        fs::remove_dir_all(&dir).ok();
    }
}
