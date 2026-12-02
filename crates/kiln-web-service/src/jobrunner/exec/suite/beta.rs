// r[verify kiln.web.worker.scenario.denied]
// r[verify kiln.web.remote_workers.source.scenario.denied]
#[test]
fn wrong_source_context_and_snapshot_overflow_never_materialize() -> super::setup::TestResult {
    let (_root, mut profile, mut context) = super::setup::fixture()?;
    context.repository = "f".repeat(64);
    assert!(crate::jobrunner::exec::cfg::prepare(&profile, &context).is_err());
    assert_eq!(std::fs::read_dir(&profile.work_root)?.count(), 0);
    context.repository = profile.source_repository.clone();
    context.provider = "github".into();
    assert!(crate::jobrunner::exec::cfg::prepare(&profile, &context).is_err());
    context.provider = "git".into();
    for revision in [String::new(), "0".repeat(40), "f".repeat(40)] {
        context.revision = revision;
        assert!(crate::jobrunner::exec::cfg::prepare(&profile, &context).is_err());
        assert_eq!(std::fs::read_dir(&profile.work_root)?.count(), 0);
    }
    let (_second_root, original, original_context) = super::setup::fixture()?;
    profile = original;
    profile.snapshot_limits.max_total_bytes = 1;
    profile.snapshot_limits.max_file_bytes = 1;
    assert!(crate::jobrunner::exec::cfg::prepare(&profile, &original_context).is_err());
    assert_eq!(std::fs::read_dir(&profile.work_root)?.count(), 0);
    Ok(())
}

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn symlink_source_is_rejected_instead_of_following_outside_checkout() -> super::setup::TestResult {
    let (_root, profile, mut context) = super::setup::fixture()?;
    let repository = git2::Repository::open(&profile.repository_path)?;
    let link = repository.blob(b"/etc/passwd")?;
    let mut builder = repository.treebuilder(None)?;
    builder.insert("escape", link, 0o120000)?;
    let tree_id = builder.write()?;
    let tree = repository.find_tree(tree_id)?;
    let signature = git2::Signature::now("Fixture", "fixture@example.invalid")?;
    let revision = repository.commit(None, &signature, &signature, "symlink source", &tree, &[])?;
    context.revision = revision.to_string();
    assert!(crate::jobrunner::exec::cfg::prepare(&profile, &context).is_err());
    assert_eq!(std::fs::read_dir(&profile.work_root)?.count(), 0);
    Ok(())
}

fn run_first_step(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    checkout: &std::path::Path,
    is_cancelled: bool,
) -> super::setup::TestResult<crate::jobrunner::exec::proc::StepOutput> {
    let step = profile.steps.first().ok_or("missing first step")?;
    let output = crate::jobrunner::exec::proc::execute(
        profile,
        step,
        checkout,
        &std::sync::atomic::AtomicBool::new(is_cancelled),
    )?;
    Ok(output)
}

fn assert_output_limit_cases(
    profile: &mut crate::jobrunner::exec::cfg::WorkerProfile,
    checkout: &std::path::Path,
) -> super::setup::TestResult {
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "printf 12345; printf abcdef >&2".into()];
    profile.maximum_output_bytes = 4;
    let limited = run_first_step(profile, checkout, false)?;
    assert_eq!(limited.code, 125);
    assert_eq!(limited.stdout.bytes, b"1234");
    assert_eq!(limited.stderr.bytes, b"abcd");
    assert!(limited.stdout.truncated);
    assert!(limited.stderr.truncated);
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "printf 12345; exit 17".into()];
    let failed_limited = run_first_step(profile, checkout, false)?;
    assert_eq!(failed_limited.code, 17);
    assert_eq!(failed_limited.stdout.bytes, b"1234");
    assert!(failed_limited.stdout.truncated);
    assert!(failed_limited.stderr.bytes.is_empty());
    assert!(!failed_limited.stderr.truncated);
    Ok(())
}

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn child_environment_is_explicit_and_failure_deadline_and_cancellation_are_not_success()
-> super::setup::TestResult {
    let (_root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    let step = profile.steps.first_mut().ok_or("missing first step")?;
    step.argv = vec![
        "-c".into(),
        "test -z \"$HOME$LATTICE_SOURCE_PROVIDER$KILN_WORKER_TOKEN\" && test \"$REVIEWED\" = yes || exit 31; printf failed; printf error >&2; exit 17".into(),
    ];
    step.environment.insert("REVIEWED".into(), "yes".into());
    let failed = run_first_step(&profile, &prepared.checkout, false)?;
    assert_eq!(failed.code, 17);
    assert_eq!(failed.stdout.bytes, b"failed");
    assert_eq!(failed.stderr.bytes, b"error");
    assert_eq!(
        crate::jobrunner::finish_step(failed.code, Err("ingress rejected".into())),
        Ok(17)
    );
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "while :; do :; done".into()];
    profile.command_timeout_ms = 30;
    let timed_out = run_first_step(&profile, &prepared.checkout, false)?;
    assert_eq!(timed_out.code, 124);
    assert!(timed_out.stdout.bytes.is_empty());
    assert!(timed_out.stderr.bytes.is_empty());
    assert_eq!(
        crate::jobrunner::finish_step(timed_out.code, Err("ingress rejected".into())),
        Ok(124)
    );
    profile.command_timeout_ms = 2000;
    let cancelled = run_first_step(&profile, &prepared.checkout, true)?;
    assert_eq!(cancelled.code, 130);
    assert!(cancelled.stdout.bytes.is_empty());
    assert!(cancelled.stderr.bytes.is_empty());
    assert!(!cancelled.stdout.truncated);
    assert!(!cancelled.stderr.truncated);
    assert_eq!(
        crate::jobrunner::finish_step(cancelled.code, Err("ingress rejected".into())),
        Ok(130)
    );
    assert_output_limit_cases(&mut profile, &prepared.checkout)
}

#[test]
fn runbook_bindings_inject_lattice_param_and_source_env_for_matching_node()
-> super::setup::TestResult {
    let (root, mut profile, context) = super::setup::fixture()?;
    let first = profile.steps.first_mut().ok_or("missing first step")?;
    first.node_id = "build".into();
    first.program = std::path::PathBuf::from("/bin/sh");
    first.argv = vec![
        "-c".into(),
        "printf '%s|%s|%s' \"$LATTICE_SOURCE_PROVIDER\" \"$LATTICE_PARAM_MODE\" \"${LATTICE_PARAM_OTHER:-unset}\"".into(),
    ];
    let step = profile.steps.first().ok_or("missing first step")?;
    let mut env_bindings = std::collections::BTreeMap::new();
    env_bindings.insert(
        "build".into(),
        std::collections::BTreeMap::from([("LATTICE_PARAM_MODE".into(), "full".into())]),
    );
    env_bindings.insert(
        "other-node".into(),
        std::collections::BTreeMap::from([("LATTICE_PARAM_OTHER".into(), "secret".into())]),
    );
    let rb = crate::runbooks::RunbookRunBinding {
        runbook_id: "security-audit".into(),
        mode: crate::runbooks::RunbookMode::ReadOnly,
        approval_gate: crate::runbooks::ApprovalGate::None,
        target: "onixresearch/kiln@main".into(),
        lattice_bundle_id: Some("security-audit".into()),
        lattice_bundle_identity: "b".repeat(64),
        lattice_workflow_name: "security-audit".into(),
        lattice_workflow_revision: "c".repeat(64),
        params_identity: "d".repeat(64),
        params: std::collections::BTreeMap::new(),
        env_bindings,
        source_env: std::collections::BTreeMap::from([
            ("LATTICE_SOURCE_PROVIDER".into(), "git".into()),
            (
                "LATTICE_SOURCE_REPOSITORY".into(),
                profile.source_repository.clone(),
            ),
            ("LATTICE_SOURCE_REVISION".into(), context.revision.clone()),
        ]),
    };
    let runtime_env = crate::jobrunner::step_runtime_environment(step, &context, Some(&rb))?;
    let mut stdout = Vec::new();
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    let spec = crate::jobrunner::exec::proc::StepSpec {
        profile: &profile,
        step,
        environment: &runtime_env,
        checkout: root.path(),
        directory: root.path(),
        cancellation: &cancellation,
        chunk_bytes: 256,
    };
    let output = crate::jobrunner::exec::proc::execute_streamed_with_env(&spec, |chunk| {
        if matches!(chunk.stream, crate::jobrunner::exec::pipe::Stream::Stdout) {
            stdout.extend_from_slice(&chunk.bytes);
        }
        Ok(())
    })?;
    assert_eq!(output.code, 0);
    assert_eq!(String::from_utf8_lossy(&stdout), "git|full|unset");
    Ok(())
}
