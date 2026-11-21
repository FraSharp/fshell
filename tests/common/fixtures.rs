/// Setup an isolated configuration directory with process lock and `FSH_CONFIG_DIR` set.
pub fn setup_config_test() -> (
    tempfile::TempDir,
    String,
    super::guard::ProcessLockGuard<'static>,
) {
    let guard = super::guard::ProcessLockGuard::acquire();
    let tmp = tempfile::tempdir().expect("failed to create temp dir for config test");
    let config_dir = tmp.path().join(".config/fsh");
    std::fs::create_dir_all(&config_dir).expect("failed to create .config/fsh dir");
    let orig = std::env::var("FSH_CONFIG_DIR").ok();
    fshell_core::set_var("FSH_CONFIG_DIR", &config_dir.to_string_lossy());
    (tmp, orig.unwrap_or_default(), guard)
}

/// Teardown the isolated configuration directory and restore `FSH_CONFIG_DIR`.
pub fn teardown_config_test(orig: &str) {
    if orig.is_empty() {
        fshell_core::remove_var("FSH_CONFIG_DIR");
    } else {
        fshell_core::set_var("FSH_CONFIG_DIR", orig);
    }
}
