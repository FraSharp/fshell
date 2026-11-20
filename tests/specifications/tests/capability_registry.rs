//! The capability registry: strict mode holds nothing it was not granted, a
//! denial outweighs a grant, and a file or directory opened through it can
//! do only what its handle was opened for.

use fshell_capabilities::CapsRegistry;
use fshell_core::ResourceHandle;
use std::path::{Path, PathBuf};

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

#[test]
fn a_file_opened_to_read_cannot_be_written_through() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("document.txt");
    std::fs::write(&path, "initial")?;
    let mut registry = CapsRegistry::new();
    registry.grant(ResourceHandle::ReadFile(dir.path().to_path_buf()));
    registry.grant(ResourceHandle::WriteFile(dir.path().to_path_buf()));

    let mut both = registry
        .open_file(&path, true, true, false, false, false)
        .map_err(std::io::Error::other)?;
    assert_eq!(both.read_to_string()?, "initial");
    both.write_all(b" more")?;
    assert_eq!(std::fs::read_to_string(&path)?, "initial more");

    let mut read_only = registry
        .open_file(&path, true, false, false, false, false)
        .map_err(std::io::Error::other)?;
    assert_eq!(read_only.read_to_string()?, "initial more");
    let refused = read_only.write_all(b"illegal");
    assert_eq!(
        refused.map_err(|error| error.kind()),
        Err(std::io::ErrorKind::PermissionDenied)
    );
    Ok(())
}

#[test]
fn a_directory_handle_lists_and_opens_beneath_itself() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("sub"))?;
    std::fs::write(dir.path().join("sub/config.json"), "{}")?;
    let mut registry = CapsRegistry::new();
    registry.grant(ResourceHandle::ReadDir(dir.path().to_path_buf()));
    registry.grant(ResourceHandle::ReadFile(dir.path().to_path_buf()));
    let handle = registry
        .acquire_dir(dir.path(), true, false)
        .map_err(std::io::Error::other)?;
    let names: Vec<String> = handle
        .read_dir()
        .map_err(std::io::Error::other)?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["sub".to_string()]);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    let mut file = handle
        .open_file(Path::new("sub/config.json"), &options)
        .map_err(std::io::Error::other)?;
    assert_eq!(file.read_to_string()?, "{}");
    Ok(())
}
