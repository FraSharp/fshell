use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use tempfile::TempDir;

static PROCESS_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();

fn get_process_mutex() -> &'static Mutex<()> {
    PROCESS_MUTEX.get_or_init(|| Mutex::new(()))
}

/// Global lock guard to serialize tests that mutate process-wide global state
/// (such as `std::env::set_current_dir` or `std::env::set_var`).
pub struct ProcessLockGuard<'a> {
    _guard: MutexGuard<'a, ()>,
}

impl<'a> ProcessLockGuard<'a> {
    pub fn acquire() -> ProcessLockGuard<'static> {
        let guard = get_process_mutex()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ProcessLockGuard { _guard: guard }
    }
}

/// RAII Guard that captures the current working directory, switches to a new one,
/// and guarantees the original directory is restored when dropped.
pub struct CwdGuard {
    _lock: ProcessLockGuard<'static>,
    original_cwd: PathBuf,
    current_cwd: PathBuf,
    _temp_dir: Option<TempDir>,
}

impl CwdGuard {
    /// Create a new temporary directory and switch the current working directory to it.
    pub fn new_temp() -> Self {
        let lock = ProcessLockGuard::acquire();
        let original_cwd = std::env::current_dir()
            .and_then(|p| p.canonicalize())
            .unwrap_or_else(|_| PathBuf::from("/"));
        let temp = TempDir::new().expect("failed to create temporary directory for test");
        let current_cwd = temp
            .path()
            .canonicalize()
            .unwrap_or_else(|_| temp.path().to_path_buf());
        std::env::set_current_dir(&current_cwd).expect("failed to set current dir to tempdir");

        Self {
            _lock: lock,
            original_cwd,
            current_cwd,
            _temp_dir: Some(temp),
        }
    }

    /// The active directory path under this guard.
    pub fn path(&self) -> &Path {
        &self.current_cwd
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.original_cwd);
    }
}

/// RAII Guard that manages changes to environment variables, restoring them on drop.
pub struct EnvVarGuard {
    _lock: ProcessLockGuard<'static>,
    original_vars: HashMap<String, Option<String>>,
}

impl EnvVarGuard {
    pub fn new() -> Self {
        let lock = ProcessLockGuard::acquire();
        Self {
            _lock: lock,
            original_vars: HashMap::new(),
        }
    }

    /// Set an environment variable, recording its previous state.
    pub fn set(&mut self, key: &str, value: &str) {
        if !self.original_vars.contains_key(key) {
            let original = std::env::var(key).ok();
            self.original_vars.insert(key.to_string(), original);
        }
        fshell_core::set_var(key, value);
    }
}

impl Default for EnvVarGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        for (key, original_val) in &self.original_vars {
            match original_val {
                Some(val) => fshell_core::set_var(key, val),
                None => fshell_core::remove_var(key),
            }
        }
    }
}
