//! The capability registry: strict mode holds nothing it was not granted, and
//! a denial outweighs a grant.

use fshell_capabilities::CapsRegistry;
use fshell_core::ResourceHandle;
use std::path::PathBuf;

#[test]
fn strict_mode_holds_only_what_is_granted() {
    let mut registry = CapsRegistry::new();
    registry.strict_mode = true;
    let dir = PathBuf::from("/var/log");
    let file = PathBuf::from("/etc/passwd");
    assert!(!registry.check_read_dir(&dir));
    assert!(!registry.check_write_dir(&dir));
    assert!(!registry.check_read_file(&file));
    assert!(!registry.check_write_file(&file));
    assert!(!registry.check_process_spawn("ls"));
    registry.grant(ResourceHandle::ReadDir(dir.clone()));
    registry.grant(ResourceHandle::ReadFile(file.clone()));
    assert!(registry.check_read_dir(&dir));
    assert!(registry.check_read_file(&file));
    assert!(!registry.check_write_dir(&dir));
    assert!(!registry.check_write_file(&file));
}

#[test]
fn a_denial_outweighs_a_grant() {
    let mut registry = CapsRegistry::new();
    let secrets = PathBuf::from("/home/user/.ssh");
    registry.grant(ResourceHandle::ReadDir(secrets.clone()));
    assert!(registry.check_read_dir(&secrets));
    registry.deny(ResourceHandle::ReadDir(secrets.clone()));
    assert!(!registry.check_read_dir(&secrets));
}
