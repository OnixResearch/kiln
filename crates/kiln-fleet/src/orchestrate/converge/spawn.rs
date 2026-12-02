//! Bounded subprocess deploy driver backed by `crate::exec::Child`.

const DEFAULT_MAX_OUTPUT_BYTES_U64: u64 = 65_536;

const _: () = {
    assert!(DEFAULT_MAX_OUTPUT_BYTES_U64 == super::port::DEFAULT_DEPLOY_MAX_OUTPUT_BYTES as u64);
};

/// Bounded subprocess [`super::port::DeployDriver`] invoking `onix-deploy` (and
/// an optional cleanup helper binary) through `bounded-exec` when explicitly
/// configured.
#[derive(Clone, Debug)]
pub struct SubprocessDeployDriver {
    deploy_binary: std::path::PathBuf,
    working_dir: std::path::PathBuf,
    cleanup_binary: Option<std::path::PathBuf>,
    timeout_ms: u64,
    max_output_bytes: u64,
    environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

impl SubprocessDeployDriver {
    /// Construct a bounded subprocess deploy driver pointing at `deploy_binary`
    /// (typically `onix-deploy`) and `working_dir`.
    #[must_use]
    pub fn new(deploy_binary: std::path::PathBuf, working_dir: std::path::PathBuf) -> Self {
        Self {
            deploy_binary,
            working_dir,
            cleanup_binary: None,
            timeout_ms: super::port::DEFAULT_DEPLOY_TIMEOUT_MS,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES_U64,
            environment: Vec::new(),
        }
    }

    /// Attach an explicit bounded helper binary for finalizer cleanup.
    #[must_use]
    pub fn with_cleanup_binary(mut self, cleanup_binary: std::path::PathBuf) -> Self {
        self.cleanup_binary = Some(cleanup_binary);
        self
    }

    /// Override the per-invocation subprocess timeout in milliseconds.
    #[must_use]
    pub const fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }

    /// Override the maximum captured stdout/stderr bytes.
    #[must_use]
    pub const fn with_max_output_bytes(mut self, max_output_bytes: u64) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    /// Append an explicit environment variable passed to the cleared child
    /// environment.
    #[must_use]
    pub fn with_env(
        mut self,
        name: impl Into<std::ffi::OsString>,
        value: impl Into<std::ffi::OsString>,
    ) -> Self {
        self.environment.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn deploy_binary(&self) -> &std::path::Path {
        &self.deploy_binary
    }

    fn max_output_limit(&self) -> Result<usize, String> {
        usize::try_from(self.max_output_bytes).map_err(|_| {
            "reconcile_driver_limit: max_output_bytes exceeds platform usize".to_owned()
        })
    }
}

impl super::port::DeployDriver for SubprocessDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        super::port::validate_driver_host(host)?;
        super::port::validate_driver_arg("target_rev", target_rev)?;
        let max_output_bytes = self.max_output_limit()?;
        let mut child = crate::exec::Child::new(
            &self.deploy_binary,
            &self.working_dir,
            self.timeout_ms,
            max_output_bytes,
        )
        .arg(host)
        .env("KILN_TARGET_REV", target_rev);
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        child.run()?.require_success().map(|_| ())
    }

    fn cleanup_finalizer(&self, key: &str, kind: &str) -> Result<(), String> {
        super::port::validate_driver_arg("key", key)?;
        super::port::validate_driver_arg("kind", kind)?;
        let Some(binary) = &self.cleanup_binary else {
            return Err(
                "reconcile_cleanup_unconfigured: no finalizer cleanup binary is configured"
                    .to_owned(),
            );
        };
        let max_output_bytes = self.max_output_limit()?;
        let mut child =
            crate::exec::Child::new(binary, &self.working_dir, self.timeout_ms, max_output_bytes)
                .arg(key)
                .arg(kind);
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        child.run()?.require_success().map(|_| ())
    }
}
