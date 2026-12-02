pub(crate) struct CommandInput<'a> {
    pub(crate) checkout: &'a std::path::Path,
    pub(crate) directory: &'a std::path::Path,
    pub(crate) program: &'a std::path::Path,
    pub(crate) argv: &'a [String],
    pub(crate) environment: &'a std::collections::BTreeMap<String, String>,
    pub(crate) observation: super::ObservationMount<'a>,
}

impl super::IsolationPolicy {
    pub(crate) fn command(
        &self,
        input: &CommandInput<'_>,
    ) -> Result<(std::path::PathBuf, Vec<String>), String> {
        self.admit()?;
        if !self
            .read_only_mounts
            .iter()
            .any(|p| input.program.starts_with(p))
        {
            return Err("isolated executable is not in a reviewed runtime mount".into());
        }
        let checkout = std::fs::canonicalize(input.checkout)
            .map_err(|_| "isolated checkout is unavailable".to_string())?;
        let directory = std::fs::canonicalize(input.directory)
            .map_err(|_| "isolated working directory is unavailable".to_string())?;
        if !directory.starts_with(&checkout) {
            return Err("isolated working directory is outside the checkout".into());
        }
        let data_mounts = self.resolve_data_mounts(&checkout)?;
        let mut args = self.namespace_arguments();
        args.reserve(
            data_mounts.len().saturating_mul(3)
                + input.environment.len().saturating_mul(3)
                + input.observation.arguments.len()
                + input.argv.len()
                + 20,
        );
        for mount in &data_mounts {
            args.extend(["--ro-bind".into(), text(mount)?, text(mount)?]);
        }
        self.append_run_arguments(
            &mut args,
            &CommandInput {
                checkout: &checkout,
                directory: &directory,
                program: input.program,
                argv: input.argv,
                environment: input.environment,
                observation: super::ObservationMount {
                    executable: input.observation.executable,
                    arguments: input.observation.arguments,
                    directory: input.observation.directory,
                },
            },
        )?;
        Ok((self.bubblewrap.clone(), args))
    }

    fn resolve_data_mounts(
        &self,
        checkout: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        let roots = self.data_mount_roots();
        let mut data_mounts = Vec::with_capacity(self.read_only_data_mounts.len());
        for mount in &self.read_only_data_mounts {
            if !super::data_mount_allowed(mount, &roots) {
                return Err("worker data mount is outside reviewed roots".into());
            }
            let canonical = std::fs::canonicalize(mount)
                .map_err(|_| "worker data mount is unavailable".to_string())?;
            if canonical.as_path() != mount.as_path() {
                return Err("worker data mount resolves through a link".into());
            }
            if !std::fs::metadata(&canonical)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
            {
                return Err("worker data mount is not a directory".into());
            }
            if canonical.starts_with(checkout) {
                return Err("worker data mount is inside the checkout".into());
            }
            data_mounts.push(canonical);
        }
        Ok(data_mounts)
    }

    fn append_run_arguments(
        &self,
        args: &mut impl core::iter::Extend<String>,
        input: &CommandInput<'_>,
    ) -> Result<(), String> {
        args.extend([
            "--ro-bind".into(),
            text(input.observation.executable)?,
            "/run/kiln-step-observer".into(),
            "--bind".into(),
            text(input.observation.directory)?,
            "/run/kiln-metrics".into(),
        ]);
        for (name, value) in input.environment {
            args.extend(["--setenv".into(), name.clone(), value.clone()]);
        }
        args.extend([
            "--bind".into(),
            text(input.checkout)?,
            text(input.checkout)?,
            "--chdir".into(),
            text(input.directory)?,
            "--".into(),
            "/run/kiln-step-observer".into(),
        ]);
        for argument in input.observation.arguments {
            args.extend(core::iter::once(
                argument
                    .to_str()
                    .ok_or("worker observer argument encoding invalid")?
                    .to_owned(),
            ));
        }
        args.extend([
            "--measure-child".into(),
            "/run/kiln-metrics/usage".into(),
            serde_json::to_string(self).map_err(|_| "worker resource policy encoding failed")?,
            "--".into(),
            text(input.program)?,
        ]);
        args.extend(input.argv.iter().cloned());
        Ok(())
    }

    fn namespace_arguments(&self) -> Vec<String> {
        let mut args = Vec::with_capacity(self.read_only_mounts.len().saturating_mul(3) + 18);
        args.extend([
            "--die-with-parent".into(),
            "--unshare-all".into(),
            "--clearenv".into(),
            "--cap-drop".into(),
            "ALL".into(),
        ]);
        if self.network == super::NetworkPolicy::Host {
            args.push("--share-net".into());
        }
        for mount in &self.read_only_mounts {
            args.extend([
                "--ro-bind".into(),
                mount.to_string_lossy().into_owned(),
                mount.to_string_lossy().into_owned(),
            ]);
        }
        args.extend([
            "--proc".into(),
            "/proc".into(),
            "--dev".into(),
            "/dev".into(),
            "--tmpfs".into(),
            "/tmp".into(),
            "--tmpfs".into(),
            "/run".into(),
            "--tmpfs".into(),
            "/home".into(),
        ]);
        args
    }
}

fn text(path: &std::path::Path) -> Result<String, String> {
    path.to_str()
        .filter(|s| !s.contains('\0'))
        .map(str::to_owned)
        .ok_or_else(|| "isolation path encoding invalid".into())
}

/// Preflight runs only the reviewed bubblewrap backend and an explicit benign
/// probe executable, never a job. Failures are terminal without fallback.
pub fn preflight(policy: &super::IsolationPolicy) -> Result<(), String> {
    policy.admit()?;
    let program = &policy.probe_program;
    let mut args = policy.namespace_arguments();
    args.extend(["--".into(), text(program)?]);
    let result = bounded_exec::run(bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: policy.bubblewrap.clone(),
            args: args.into_iter().map(std::ffi::OsString::from).collect(),
            current_dir: std::path::PathBuf::from("/"),
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment: Vec::new(),
            input: bounded_exec::Input::Null,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms: 5_000,
            stdin_max_bytes: 1,
            stdout_max_bytes: 4096,
            stderr_max_bytes: 4096,
            poll_interval_ms: 10,
            teardown_timeout_ms: 2000,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: bounded_exec::OutcomePolicy::new(vec![0], true, true)
            .map_err(|_| "isolation preflight policy invalid")?,
    })
    .map_err(|_| "isolation backend unavailable")?;
    if result.exit_code != Some(0) || result.completion != bounded_exec::Completion::Exited {
        return Err("isolation preflight unavailable; job execution denied".into());
    }
    Ok(())
}
