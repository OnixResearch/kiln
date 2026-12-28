//! Bounded subprocess deploy driver backed by `crate::exec::Child`.

const DEFAULT_MAX_OUTPUT_BYTES_U64: u64 = 65_536;
/// Safe fallback `PATH` passed to `onix-deploy` when ambient `PATH` is unset.
const DEFAULT_DEPLOY_PATH: &str = "/run/current-system/sw/bin:/usr/local/bin:/usr/bin:/bin";

const _: () = {
    assert!(DEFAULT_MAX_OUTPUT_BYTES_U64 == super::port::DEFAULT_DEPLOY_MAX_OUTPUT_BYTES as u64);
};

/// Collect the explicit safe runtime environment (`PATH`, `HOME`,
/// `SSH_AUTH_SOCK` when present) passed to `onix-deploy` under
/// `EnvironmentMode::Clear`.
#[must_use]
pub(crate) fn collect_runtime_env_from(
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env = Vec::with_capacity(3);
    let path_val = lookup("PATH")
        .filter(|val| !val.is_empty())
        .unwrap_or_else(|| std::ffi::OsString::from(DEFAULT_DEPLOY_PATH));
    env.push((std::ffi::OsString::from("PATH"), path_val));
    for key in ["HOME", "SSH_AUTH_SOCK"] {
        if let Some(val) = lookup(key).filter(|v| !v.is_empty()) {
            env.push((std::ffi::OsString::from(key), val));
        }
    }
    env
}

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
    /// (typically `onix-deploy`) and `working_dir`, seeded with safe explicit
    /// runtime environment variables (`PATH`, `HOME`, `SSH_AUTH_SOCK` when set).
    #[must_use]
    pub fn new(deploy_binary: std::path::PathBuf, working_dir: std::path::PathBuf) -> Self {
        Self {
            deploy_binary,
            working_dir,
            cleanup_binary: None,
            timeout_ms: super::port::DEFAULT_DEPLOY_TIMEOUT_MS,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES_U64,
            environment: collect_runtime_env_from(crate::runtime::env_var_os),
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

    /// Set or override an explicit environment variable passed to the cleared
    /// child environment.
    #[must_use]
    pub fn with_env(
        mut self,
        name: impl Into<std::ffi::OsString>,
        value: impl Into<std::ffi::OsString>,
    ) -> Self {
        let key = name.into();
        let val = value.into();
        self.environment.retain(|(existing, _)| existing != &key);
        self.environment.push((key, val));
        self
    }

    #[must_use]
    pub fn deploy_binary(&self) -> &std::path::Path {
        &self.deploy_binary
    }

    /// Compute the effective child environment list for one deploy invocation.
    #[must_use]
    pub(crate) fn deploy_env_entries(
        &self,
        target_rev: &str,
        claim_id: Option<&str>,
        claim_fence: Option<u64>,
    ) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        let mut entries = self.environment.clone();
        entries.retain(|(k, _)| {
            k != "KILN_TARGET_REV" && k != "KILN_DEPLOY_CLAIM_ID" && k != "KILN_DEPLOY_FENCE"
        });
        entries.push((
            std::ffi::OsString::from("KILN_TARGET_REV"),
            std::ffi::OsString::from(target_rev),
        ));
        if let Some(id) = claim_id {
            entries.push((
                std::ffi::OsString::from("KILN_DEPLOY_CLAIM_ID"),
                std::ffi::OsString::from(id),
            ));
        }
        if let Some(fence) = claim_fence {
            entries.push((
                std::ffi::OsString::from("KILN_DEPLOY_FENCE"),
                std::ffi::OsString::from(fence.to_string()),
            ));
        }
        entries
    }

    fn max_output_limit(&self) -> Result<usize, String> {
        usize::try_from(self.max_output_bytes).map_err(|_| {
            "reconcile_driver_limit: max_output_bytes exceeds platform usize".to_owned()
        })
    }

    fn resolved_working_dir(&self) -> Result<std::path::PathBuf, String> {
        if self.working_dir.as_os_str().is_empty() {
            return Err("reconcile_driver_cwd: working_dir must not be empty".to_owned());
        }
        if self.working_dir.is_absolute() {
            return Ok(self.working_dir.clone());
        }
        let resolved = std::fs::canonicalize(&self.working_dir).map_err(|err| {
            format!(
                "reconcile_driver_cwd: cannot resolve working_dir `{}`: {err}",
                self.working_dir.display()
            )
        })?;
        if !resolved.is_dir() {
            return Err(format!(
                "reconcile_driver_cwd: working_dir `{}` is not a directory",
                resolved.display()
            ));
        }
        Ok(resolved)
    }
}

impl super::port::DeployDriver for SubprocessDeployDriver {
    fn run_deploy(&self, host: &str, target_rev: &str) -> Result<(), String> {
        self.run_deploy_with_claim(host, target_rev, None, None)
    }

    fn run_deploy_with_claim(
        &self,
        host: &str,
        target_rev: &str,
        claim_id: Option<&str>,
        claim_fence: Option<u64>,
    ) -> Result<(), String> {
        super::port::validate_driver_host(host)?;
        super::port::validate_driver_arg("target_rev", target_rev)?;
        if let Some(id) = claim_id {
            super::port::validate_driver_arg("claim_id", id)?;
        }
        let max_output_bytes = self.max_output_limit()?;
        let working_dir = self.resolved_working_dir()?;
        let mut child = crate::exec::Child::new(
            &self.deploy_binary,
            &working_dir,
            self.timeout_ms,
            max_output_bytes,
        )
        .arg(host);
        for (name, value) in self.deploy_env_entries(target_rev, claim_id, claim_fence) {
            child = child.env(name, value);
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
        let working_dir = self.resolved_working_dir()?;
        let mut child =
            crate::exec::Child::new(binary, &working_dir, self.timeout_ms, max_output_bytes)
                .arg(key)
                .arg(kind);
        for (name, value) in &self.environment {
            child = child.env(name.clone(), value.clone());
        }
        child.run()?.require_success().map(|_| ())
    }
}
