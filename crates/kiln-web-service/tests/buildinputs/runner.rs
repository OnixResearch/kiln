/// The confirmed toolchain and the runner-owned locations.
pub(super) struct Executor {
    cargo: std::path::PathBuf,
    path: std::ffi::OsString,
    home: std::path::PathBuf,
    cargo_home: std::path::PathBuf,
    targets: std::path::PathBuf,
    logs: std::path::PathBuf,
    cargo_version: Option<String>,
    rustc_version: Option<String>,
    pub(super) observed: super::types::Observed,
}

impl Executor {
    /// Confirm the toolchain under the cleared environment the commands use.
    pub(super) fn new(
        input: super::types::ToolchainInput<'_>,
        scratch: &std::path::Path,
    ) -> super::types::Result<Self> {
        let rustc = super::fsops::on_path(input.path, "rustc").ok_or("rustc is not on PATH")?;
        let home = super::fsops::private(scratch.join("home"))?;
        let cargo_home = super::fsops::private(scratch.join("cargo-home"))?;
        let targets = super::fsops::private(scratch.join("targets"))?;
        let logs = super::fsops::private(scratch.join(super::types::LOG_DIRECTORY))?;
        let mut runner = Self {
            cargo: input.cargo.to_path_buf(),
            path: input.path.to_os_string(),
            home,
            cargo_home,
            targets,
            logs,
            cargo_version: None,
            rustc_version: None,
            observed: super::types::Observed {
                cargo: String::new(),
                rustc: String::new(),
            },
        };
        let cargo_line = runner.version(input.cargo)?;
        let rustc_line = runner.version(&rustc)?;
        runner.cargo_version = version_of(&cargo_line);
        runner.rustc_version = version_of(&rustc_line);
        runner.observed = super::types::Observed {
            cargo: cargo_line,
            rustc: rustc_line,
        };
        Ok(runner)
    }

    fn environment(
        &self,
        target: &std::path::Path,
    ) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        vec![
            (
                "CARGO_HOME".into(),
                self.cargo_home.clone().into_os_string(),
            ),
            ("CARGO_TARGET_DIR".into(), target.as_os_str().to_owned()),
            ("HOME".into(), self.home.clone().into_os_string()),
            ("PATH".into(), self.path.clone()),
        ]
    }

    /// The first line `program --version` prints, or an empty line when the
    /// query fails.
    fn version(&self, program: &std::path::Path) -> super::types::Result<String> {
        let output = bounded_exec::run(request(
            program,
            vec!["--version".into()],
            &self.home,
            self.environment(&self.targets),
            super::types::VERSION_TIMEOUT_MS,
        )?)
        .map_err(|error| format!("{error:?}"))?;
        Ok(String::from_utf8_lossy(&output.stdout.bytes)
            .lines()
            .next()
            .unwrap_or_default()
            .to_string())
    }

    /// Run one planned command at its build root in the case's overlay.
    pub(super) fn execute(
        &self,
        case: &super::types::Case,
        build_plan: &kiln_review_core::projection::build_inputs::BuildInputPlan,
        overlay: &std::path::Path,
    ) -> super::types::Result<super::types::Execution> {
        let [program, arguments @ ..] = build_plan.command() else {
            return Ok(super::types::Execution::NotRun {
                reason: "the plan has no command",
            });
        };
        if program.as_str() != "cargo" {
            return Ok(super::types::Execution::NotRun {
                reason: "only Cargo commands are qualified",
            });
        }
        let declared = Some(build_plan.toolchain().version.as_str());
        if self.cargo_version.as_deref() != declared || self.rustc_version.as_deref() != declared {
            return Ok(super::types::Execution::NotRun {
                reason: "the observed toolchain differs from the declared toolchain",
            });
        }
        if build_plan
            .environment()
            .keys()
            .any(|name| super::types::RUNNER_VARIABLES.contains(&name.as_str()))
        {
            return Ok(super::types::Execution::NotRun {
                reason: "the declared environment names a runner-owned variable",
            });
        }
        let target = super::fsops::private(self.targets.join(&case.id))?;
        let mut environment: Vec<(std::ffi::OsString, std::ffi::OsString)> = build_plan
            .environment()
            .iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        environment.extend(self.environment(&target));
        let before = super::fsops::snapshot(overlay)?;
        let output = bounded_exec::run(request(
            &self.cargo,
            arguments.iter().map(std::ffi::OsString::from).collect(),
            &overlay.join(build_plan.build_root()),
            environment,
            super::types::COMMAND_TIMEOUT_MS,
        )?)
        .map_err(|error| format!("{error:?}"))?;
        let mut log = output.stdout.bytes.clone();
        log.extend_from_slice(&output.stderr.bytes);
        std::fs::write(self.logs.join(format!("{}.log", case.id)), log)?;
        let is_sources_unchanged = super::fsops::snapshot(overlay)? == before;
        Ok(match output.disposition {
            bounded_exec::Disposition::Succeeded => super::types::Execution::Passed {
                sources_unchanged: is_sources_unchanged,
            },
            bounded_exec::Disposition::TimedOut => super::types::Execution::TimedOut,
            _ => super::types::Execution::Failed {
                exit_code: output.exit_code,
                sources_unchanged: is_sources_unchanged,
            },
        })
    }
}

fn request(
    program: &std::path::Path,
    args: Vec<std::ffi::OsString>,
    directory: &std::path::Path,
    environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    timeout_ms: u64,
) -> super::types::Result<bounded_exec::RunRequest> {
    Ok(bounded_exec::RunRequest {
        command: bounded_exec::CommandSpec {
            program: program.to_path_buf(),
            args,
            current_dir: directory.to_path_buf(),
            environment_mode: bounded_exec::EnvironmentMode::Clear,
            environment,
            input: bounded_exec::Input::Null,
        },
        limits: bounded_exec::ExecutionLimits {
            timeout_ms,
            stdin_max_bytes: 1,
            stdout_max_bytes: super::types::OUTPUT_BYTES,
            stderr_max_bytes: super::types::OUTPUT_BYTES,
            poll_interval_ms: super::types::POLL_INTERVAL_MS,
            teardown_timeout_ms: super::types::TEARDOWN_TIMEOUT_MS,
        },
        termination_scope: bounded_exec::TerminationScope::ProcessGroup,
        outcome_policy: bounded_exec::OutcomePolicy::new(vec![0], false, false)
            .map_err(|error| format!("{error:?}"))?,
    })
}

/// The version token of a `cargo 1.88.0 (...)` or `rustc 1.88.0 (...)` line.
fn version_of(line: &str) -> Option<String> {
    line.split_whitespace().nth(1).map(str::to_string)
}
