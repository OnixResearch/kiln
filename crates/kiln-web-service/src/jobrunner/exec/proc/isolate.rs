fn check_sensitive_paths(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    policy: &crate::execution::IsolationPolicy,
    source: &std::path::Path,
) -> Result<(), String> {
    for sensitive in [&profile.token_file, &profile.repository_path] {
        let sensitive =
            std::fs::canonicalize(sensitive).map_err(|_| "isolation sensitive path unavailable")?;
        if sensitive.starts_with(source)
            || policy
                .read_only_mounts
                .iter()
                .any(|mount| sensitive.starts_with(mount))
        {
            return Err("isolation mount overlaps a sensitive host path".into());
        }
    }
    Ok(())
}

/// Admission occurs before stream helpers or job processes are started.
pub(crate) fn command(
    spec: &super::SandboxSpec<'_>,
) -> Result<(std::path::PathBuf, Vec<String>), String> {
    let Some(policy) = &spec.profile.execution else {
        return Ok((spec.step.program.clone(), spec.step.argv.clone()));
    };
    crate::execution::preflight(policy)?;
    // Resolve the private checkout once; do not mount a symlink chosen by
    // source content or expose a parent directory containing credentials.
    let source =
        std::fs::canonicalize(spec.checkout).map_err(|_| "isolation checkout unavailable")?;
    let root = std::fs::canonicalize(&spec.profile.work_root)
        .map_err(|_| "isolation work root unavailable")?;
    if !source.starts_with(&root) || source == root {
        return Err("isolation checkout is not a private work-root child".into());
    }
    let working = std::fs::canonicalize(spec.directory)
        .map_err(|_| crate::jobrunner::exec::cfg::PROJECT_ROOT_MISSING)?;
    if !working.starts_with(&source) {
        return Err(crate::jobrunner::exec::cfg::PROJECT_ROOT_ESCAPES_CHECKOUT.into());
    }
    check_sensitive_paths(spec.profile, policy, &source)?;
    let (observer, arguments) = crate::jobrunner::exec::pipe::entry_command()?;
    let metrics = spec.usage.parent().ok_or("worker metrics parent missing")?;
    policy.command(&crate::execution::runner::CommandInput {
        checkout: &source,
        directory: &working,
        program: &spec.step.program,
        argv: &spec.step.argv,
        environment: spec.environment,
        observation: crate::execution::ObservationMount {
            executable: &observer,
            arguments: &arguments,
            directory: metrics,
        },
    })
}
