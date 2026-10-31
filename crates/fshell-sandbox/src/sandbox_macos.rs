// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::{ConfinementError, SandboxMode, SandboxProfile};
use std::ffi::CString;
use std::os::unix::process::CommandExt;
use std::path::Path;

unsafe extern "C" {
    fn sandbox_init(
        profile: *const libc::c_char,
        flags: u64,
        errorbuf: *mut *mut libc::c_char,
    ) -> libc::c_int;
    fn sandbox_free_error(errorbuf: *mut libc::c_char);
}

/// An SBPL profile compiled to the C string `sandbox_init` takes.
pub(crate) struct Prepared(CString);

pub(crate) fn prepare(profile: &SandboxProfile, cwd: &Path) -> Result<Prepared, ConfinementError> {
    CString::new(generate_sbpl_profile(profile, cwd))
        .map(Prepared)
        .map_err(|error| ConfinementError::Invalid(error.to_string()))
}

impl Prepared {
    pub(crate) fn install(&self, command: &mut std::process::Command) {
        let profile = self.0.clone();
        // SAFETY: the closure runs in the forked child and only enters the
        // sandbox with a profile built before the fork.
        unsafe {
            command.pre_exec(move || {
                let mut error: *mut libc::c_char = std::ptr::null_mut();
                if sandbox_init(profile.as_ptr(), 0, &mut error) != 0 {
                    if !error.is_null() {
                        sandbox_free_error(error);
                    }
                    return Err(std::io::Error::from_raw_os_error(libc::EPERM));
                }
                Ok(())
            });
        }
    }
}

pub fn generate_sbpl_profile(profile: &SandboxProfile, cwd: &Path) -> String {
    let home = escape_sbpl(&std::env::var("HOME").unwrap_or_else(|_| "/Users/shared".into()));
    // Writes are denied everywhere, then allowed back in the working areas;
    // the sensitive paths are denied last, and the last matching rule wins.
    let mut sbpl = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    sbpl.push_str(
        "(allow file-write*\n\
         (subpath \"/tmp\")\n\
         (subpath \"/private/tmp\")\n\
         (subpath \"/var/tmp\")\n\
         (subpath \"/private/var/tmp\")\n\
         (subpath \"/var/folders\")\n\
         (subpath \"/private/var/folders\")\n\
         (subpath \"/dev\")\n",
    );

    let emit_path = |target_sbpl: &mut String, p: &Path| {
        let p_str = p.to_string_lossy();
        if !p_str.is_empty() {
            target_sbpl.push_str(&format!("(subpath \"{}\")\n", escape_sbpl(&p_str)));
        }
        if let Ok(canon) = std::fs::canonicalize(p) {
            let canon_str = canon.to_string_lossy();
            if canon_str != p_str && !canon_str.is_empty() {
                target_sbpl.push_str(&format!("(subpath \"{}\")\n", escape_sbpl(&canon_str)));
            }
        }
    };

    emit_path(&mut sbpl, cwd);

    for allow_path in &profile.allow_write_paths {
        emit_path(&mut sbpl, allow_path);
    }
    sbpl.push_str(")\n");

    // 2. Deny writes to sensitive system directories and explicitly denied paths (overriding allows)
    sbpl.push_str(
        "(deny file-write*\n\
         (subpath \"/etc\")\n\
         (subpath \"/usr\")\n\
         (subpath \"/bin\")\n\
         (subpath \"/sbin\")\n\
         (subpath \"/System\")\n\
         (subpath \"/private/etc\")\n\
         (subpath \"/private/var/db\")\n",
    );
    sbpl.push_str(&format!("(subpath \"{home}/.ssh\")\n"));
    sbpl.push_str(&format!("(subpath \"{home}/.gnupg\")\n"));
    sbpl.push_str(&format!("(subpath \"{home}/.aws\")\n"));
    sbpl.push_str(&format!("(subpath \"{home}/.config/fsh\")\n"));

    for deny_path in &profile.deny_write_paths {
        emit_path(&mut sbpl, deny_path);
    }
    sbpl.push_str(")\n");

    // Network isolation if requested
    if !profile.allow_network || profile.mode == SandboxMode::Isolated {
        sbpl.push_str(
            "(deny network-outbound)\n\
             (deny network-inbound)\n\
             (deny network-bind)\n",
        );
    }

    sbpl
}

fn escape_sbpl(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_generate_sbpl_default() {
        let profile = SandboxProfile::new(SandboxMode::ReadOnlySystem);
        let sbpl = generate_sbpl_profile(&profile, Path::new("/Users/test/myproject"));
        assert!(sbpl.contains("(version 1)"));
        assert!(sbpl.contains("(deny file-write*"));
        assert!(sbpl.contains("/etc"));
        assert!(sbpl.contains("/System"));
        assert!(sbpl.contains("(allow file-write*"));
        assert!(sbpl.contains("/Users/test/myproject"));
        assert!(!sbpl.contains("deny network-outbound"));
    }

    #[test]
    fn test_generate_sbpl_isolated() {
        let profile = SandboxProfile::new(SandboxMode::Isolated);
        let sbpl = generate_sbpl_profile(&profile, Path::new("/tmp"));
        assert!(sbpl.contains("deny network-outbound"));
    }

    #[test]
    fn test_generate_sbpl_custom_paths() {
        let profile = SandboxProfile::new(SandboxMode::ReadOnlySystem)
            .allow_write(PathBuf::from("/custom/allowed"))
            .deny_write(PathBuf::from("/custom/blocked"));
        let sbpl = generate_sbpl_profile(&profile, Path::new("/tmp"));
        assert!(sbpl.contains("/custom/allowed"));
        assert!(sbpl.contains("/custom/blocked"));
    }
}
