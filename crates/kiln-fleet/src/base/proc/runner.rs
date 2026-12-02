//! Bounded child processes for git, tar, tailscale and the configured
//! verification and publication commands.
//!
//! Every child runs through `bounded-exec` with a cleared environment plus an
//! explicit list, exact argv, a deadline and output bounds. Only an exited
//! child is a result; a deadline, cancellation or overflow is an error.

pub const POLL_INTERVAL_MS: u64 = 20;
pub const TEARDOWN_TIMEOUT_MS: u64 = 2_000;
/// No stdin is sent, but `bounded-exec` requires a nonzero bound.
pub const STDIN_MAX_BYTES: usize = 1;
/// Bytes of stderr kept in a diagnostic.
pub const MAX_DETAIL_BYTES: usize = 240;

/// One child invocation.
#[derive(Clone, Debug)]
pub struct Child {
    pub program: std::path::PathBuf,
    pub args: Vec<std::ffi::OsString>,
    pub current_dir: std::path::PathBuf,
    pub environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    pub timeout_ms: u64,
    pub max_output_bytes: Option<u64>,
    /// Bytes written to stdin; `None` sends nothing.
    pub input: Option<Vec<u8>>,
}

impl Child {
    #[must_use]
    pub fn new(
        program: &std::path::Path,
        current_dir: &std::path::Path,
        timeout_ms: u64,
        max_output_bytes: impl core::convert::TryInto<u64>,
    ) -> Self {
        Self {
            program: program.to_path_buf(),
            args: Vec::new(),
            current_dir: current_dir.to_path_buf(),
            environment: Vec::new(),
            timeout_ms,
            max_output_bytes: max_output_bytes.try_into().ok(),
            input: None,
        }
    }

    #[must_use]
    pub fn input(mut self, bytes: Vec<u8>) -> Self {
        self.input = Some(bytes);
        self
    }

    #[must_use]
    pub fn arg(mut self, value: impl Into<std::ffi::OsString>) -> Self {
        self.args.push(value.into());
        self
    }

    #[must_use]
    pub fn args<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<std::ffi::OsString>,
    {
        self.args.extend(values.into_iter().map(Into::into));
        self
    }

    #[must_use]
    pub fn env(
        mut self,
        name: impl Into<std::ffi::OsString>,
        value: impl Into<std::ffi::OsString>,
    ) -> Self {
        self.environment.push((name.into(), value.into()));
        self
    }

    /// Run to completion.
    ///
    /// # Errors
    /// Returns a bounded diagnostic when the child cannot start, times out,
    /// is cancelled or overflows its output bound.
    pub fn run(self) -> Result<Finished, String> {
        let name = self.program.file_name().map_or_else(
            || "child".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let max_output_bytes = self
            .max_output_bytes
            .and_then(|limit| usize::try_from(limit).ok())
            .ok_or_else(|| format!("{name}: output bound exceeds host address space"))?;
        let policy = bounded_exec::OutcomePolicy::new(vec![0], true, true)
            .map_err(|_| format!("{name}: execution policy is invalid"))?;
        let stdin_max_bytes = self
            .input
            .as_ref()
            .map_or(STDIN_MAX_BYTES, |bytes| bytes.len().saturating_add(1));
        let input = self
            .input
            .map_or(bounded_exec::Input::Null, bounded_exec::Input::Bytes);
        let request = bounded_exec::RunRequest {
            command: bounded_exec::CommandSpec {
                program: self.program,
                args: self.args,
                current_dir: self.current_dir,
                environment_mode: bounded_exec::EnvironmentMode::Clear,
                environment: self.environment,
                input,
            },
            limits: bounded_exec::ExecutionLimits {
                timeout_ms: self.timeout_ms,
                stdin_max_bytes,
                stdout_max_bytes: max_output_bytes,
                stderr_max_bytes: max_output_bytes,
                poll_interval_ms: POLL_INTERVAL_MS,
                teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
            },
            termination_scope: bounded_exec::TerminationScope::ProcessGroup,
            outcome_policy: policy,
        };
        let output =
            bounded_exec::run(request).map_err(|error| format!("{name} could not run: {error}"))?;
        match (output.completion, output.disposition) {
            (bounded_exec::Completion::TimedOut, _) | (_, bounded_exec::Disposition::TimedOut) => {
                Err(format!("{name} timed out"))
            }
            (bounded_exec::Completion::Cancelled, _)
            | (_, bounded_exec::Disposition::Cancelled) => Err(format!("{name} was cancelled")),
            (_, bounded_exec::Disposition::OutputLimitExceeded(_)) => {
                Err(format!("{name} output exceeds its bound"))
            }
            (
                bounded_exec::Completion::Exited,
                bounded_exec::Disposition::Succeeded | bounded_exec::Disposition::ExitFailed,
            ) => Ok(Finished {
                program: name,
                exit_code: output.exit_code,
                stdout: output.stdout.bytes,
                stderr: output.stderr.bytes,
            }),
        }
    }
}

/// An exited child.
#[derive(Clone, Debug)]
pub struct Finished {
    pub program: String,
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Finished {
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }

    /// Require exit 0.
    ///
    /// # Errors
    /// Returns the exit status and the first bounded stderr line.
    pub fn require_success(self) -> Result<Self, String> {
        if self.succeeded() {
            Ok(self)
        } else {
            Err(format!(
                "{} exited with {}: {}",
                self.program,
                self.exit_code
                    .map_or_else(|| "a signal".to_owned(), |code| code.to_string()),
                detail(&self.stderr)
            ))
        }
    }

    /// Stdout as trimmed UTF-8.
    ///
    /// # Errors
    /// Returns a diagnostic for non-UTF-8 output.
    pub fn stdout_text(&self) -> Result<String, String> {
        std::str::from_utf8(&self.stdout)
            .map(|text| text.trim().to_owned())
            .map_err(|_| format!("{} output is not UTF-8", self.program))
    }
}

/// First line of `bytes`, control characters replaced, bounded.
#[must_use]
pub fn detail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    line.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .take(MAX_DETAIL_BYTES)
        .collect::<String>()
        .trim()
        .to_owned()
}
