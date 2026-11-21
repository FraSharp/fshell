use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tempfile::TempDir;

static SUBPROCESS_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Output result from running an `fsh` subprocess with capture.
#[derive(Debug, Clone)]
pub struct FshOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl FshOutput {
    /// Assert that the command completed with exit code 0.
    #[track_caller]
    pub fn assert_success(&self) -> &Self {
        if !self.status.success() {
            panic!(
                "expected command to succeed, but exited with {:?}\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                self.status.code(),
                self.stdout,
                self.stderr
            );
        }
        self
    }

    /// Assert that the command failed with a non-zero exit code.
    #[track_caller]
    pub fn assert_failure(&self) -> &Self {
        if self.status.success() {
            panic!(
                "expected command to fail, but succeeded with 0\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                self.stdout, self.stderr
            );
        }
        self
    }

    /// Assert that stdout contains the specified substring.
    #[track_caller]
    pub fn assert_stdout_contains(&self, substr: &str) -> &Self {
        if !self.stdout.contains(substr) {
            panic!(
                "expected stdout to contain {:?}, but was:\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                substr, self.stdout, self.stderr
            );
        }
        self
    }

    /// Assert that stdout does not contain the specified substring.
    #[track_caller]
    pub fn assert_stdout_not_contains(&self, substr: &str) -> &Self {
        if self.stdout.contains(substr) {
            panic!(
                "expected stdout NOT to contain {:?}, but was:\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                substr, self.stdout, self.stderr
            );
        }
        self
    }

    /// Assert that stdout trimmed equals the expected string.
    #[track_caller]
    pub fn assert_stdout_trimmed_eq(&self, expected: &str) -> &Self {
        let trimmed = self.stdout.trim();
        if trimmed != expected {
            panic!(
                "expected trimmed stdout to be {:?}, but got {:?}\n--- FULL STDOUT ---\n{}\n--- STDERR ---\n{}",
                expected, trimmed, self.stdout, self.stderr
            );
        }
        self
    }

    /// Assert that stderr contains the specified substring.
    #[track_caller]
    pub fn assert_stderr_contains(&self, substr: &str) -> &Self {
        if !self.stderr.contains(substr) {
            panic!(
                "expected stderr to contain {:?}, but was:\n--- STDERR ---\n{}\n--- STDOUT ---\n{}",
                substr, self.stderr, self.stdout
            );
        }
        self
    }
}

/// Hermetic subprocess builder for executing the `fsh` binary.
pub struct FshCmd {
    bin_path: PathBuf,
    args: Vec<String>,
    envs: HashMap<String, String>,
    temp_dir: TempDir,
    timeout: Duration,
}

impl FshCmd {
    /// Create a new `FshCmd` builder with automated hermetic environment isolation.
    pub fn new() -> Self {
        let id = SUBPROCESS_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_dir = TempDir::new().expect("failed to create tempdir for FshCmd");
        let config_dir = temp_dir.path().join("config");
        std::fs::create_dir_all(&config_dir).expect("failed to create config dir");
        let z_db_path =
            temp_dir
                .path()
                .join(format!("fsh_z_sub_{}_{}.json", std::process::id(), id));

        let bin_path = PathBuf::from(env!("CARGO_BIN_EXE_fsh"));

        let mut envs = HashMap::new();
        envs.insert("FSH_TEST_ENV".to_string(), "1".to_string());
        envs.insert(
            "FSH_CONFIG_DIR".to_string(),
            config_dir.to_string_lossy().to_string(),
        );
        envs.insert(
            "FSH_Z_DB_PATH".to_string(),
            z_db_path.to_string_lossy().to_string(),
        );
        envs.insert("NO_COLOR".to_string(), "1".to_string());

        Self {
            bin_path,
            args: Vec::new(),
            envs,
            temp_dir,
            timeout: Duration::from_secs(15),
        }
    }

    /// Append a single argument.
    pub fn arg<S: AsRef<OsStr>>(mut self, arg: S) -> Self {
        self.args.push(arg.as_ref().to_string_lossy().to_string());
        self
    }

    /// Shorthand to run an inline command: `-c <script>`.
    pub fn cmd(self, script: &str) -> Self {
        self.arg("-c").arg(script)
    }

    /// Execute the command synchronously with timeout enforcement and collect output.
    pub fn run(self) -> std::io::Result<FshOutput> {
        let mut command = Command::new(&self.bin_path);
        command.args(&self.args);

        command.envs(&self.envs);
        command.current_dir(self.temp_dir.path());
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());

        let start = Instant::now();
        let mut child = command.spawn()?;

        // Wait with bounded polling timeout to prevent stuck child processes
        let poll_interval = Duration::from_millis(10);
        loop {
            match child.try_wait()? {
                Some(status) => {
                    let output = child.wait_with_output()?;
                    return Ok(FshOutput {
                        status,
                        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
                        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
                    });
                }
                None => {
                    if start.elapsed() > self.timeout {
                        let _ = child.kill();
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("FshCmd execution timed out after {:?}", self.timeout),
                        ));
                    }
                    std::thread::sleep(poll_interval);
                }
            }
        }
    }
}

impl Default for FshCmd {
    fn default() -> Self {
        Self::new()
    }
}
