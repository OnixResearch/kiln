fn run_streamed(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    checkout: &std::path::Path,
    directory: &std::path::Path,
    chunk_bytes: usize,
    upload: impl FnMut(&crate::jobrunner::exec::pipe::Chunk) -> Result<(), String>,
) -> super::setup::TestResult<crate::jobrunner::exec::proc::StepOutput> {
    let step = profile.steps.first().ok_or("missing first step")?;
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    let spec = crate::jobrunner::exec::proc::StepSpec {
        profile,
        step,
        environment: &step.environment,
        checkout,
        directory,
        cancellation: &cancellation,
        chunk_bytes,
    };
    Ok(crate::jobrunner::exec::proc::execute_streamed(
        &spec, upload,
    )?)
}

fn assert_overflow_chunks(
    profile: &mut crate::jobrunner::exec::cfg::WorkerProfile,
    checkout: &std::path::Path,
) -> super::setup::TestResult {
    profile.maximum_output_bytes = 4;
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "printf abcdef; printf 123456 >&2".into()];
    let mut stdout_bytes = Vec::new();
    let mut stderr_bytes = Vec::new();
    let mut stdout_truncated = 0usize;
    let mut stderr_truncated = 0usize;
    let output = run_streamed(profile, checkout, checkout, 2, |chunk| {
        assert!(chunk.bytes.len() <= 2);
        let (bytes, truncated) = match chunk.stream {
            crate::jobrunner::exec::pipe::Stream::Stdout => {
                (&mut stdout_bytes, &mut stdout_truncated)
            }
            crate::jobrunner::exec::pipe::Stream::Stderr => {
                (&mut stderr_bytes, &mut stderr_truncated)
            }
        };
        bytes.extend_from_slice(&chunk.bytes);
        *truncated += usize::from(chunk.truncated);
        Ok(())
    })?;
    assert_eq!(output.code, 125);
    assert_eq!(stdout_bytes, b"abcd");
    assert_eq!(stderr_bytes, b"1234");
    assert_eq!((stdout_truncated, stderr_truncated), (1, 1));
    Ok(())
}

fn assert_failed_ingress_and_empty_records(
    profile: &mut crate::jobrunner::exec::cfg::WorkerProfile,
    checkout: &std::path::Path,
) -> super::setup::TestResult {
    for (command, expected_code) in [("printf abcdef", 125), ("printf abcdef; exit 17", 17)] {
        profile.steps.first_mut().ok_or("missing first step")?.argv =
            vec!["-c".into(), command.into()];
        let mut attempts = 0usize;
        let output = run_streamed(profile, checkout, checkout, 2, |_| {
            attempts += 1;
            Err("rejected ingress".into())
        })?;
        assert_eq!(attempts, 1);
        assert_eq!(output.code, expected_code);
        assert_eq!(
            crate::jobrunner::finish_step(output.code, output.ingress),
            Ok(expected_code)
        );
    }
    profile.maximum_output_bytes = 4096;
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "printf accepted-process".into()];
    let output = run_streamed(profile, checkout, checkout, 2, |_| {
        Err("rejected ingress".into())
    })?;
    assert_eq!(output.code, 0);
    assert!(crate::jobrunner::finish_step(output.code, output.ingress).is_err());
    profile.steps.first_mut().ok_or("missing first step")?.argv = vec!["-c".into(), ":".into()];
    let mut stdout_empty_records = 0usize;
    let mut stderr_empty_records = 0usize;
    let output = run_streamed(profile, checkout, checkout, 2, |chunk| {
        assert!(chunk.bytes.is_empty());
        assert!(!chunk.truncated);
        let empty_records = match chunk.stream {
            crate::jobrunner::exec::pipe::Stream::Stdout => &mut stdout_empty_records,
            crate::jobrunner::exec::pipe::Stream::Stderr => &mut stderr_empty_records,
        };
        *empty_records += 1;
        Ok(())
    })?;
    assert_eq!(output.code, 0);
    assert_eq!(output.ingress, Ok(()));
    assert_eq!((stdout_empty_records, stderr_empty_records), (1, 1));
    Ok(())
}

#[test]
fn overflow_preserves_prefix_cursors_and_failed_ingress_never_retries_or_masks_exit()
-> super::setup::TestResult {
    let (_root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    assert_overflow_chunks(&mut profile, &prepared.checkout)?;
    assert_failed_ingress_and_empty_records(&mut profile, &prepared.checkout)
}

fn is_descendant_terminated(status: Result<String, std::io::Error>) -> bool {
    match status {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(')')
            .is_some_and(|(_, tail)| tail.trim_start().starts_with('Z')),
    }
}

#[test]
fn streaming_cancellation_and_deadline_terminate_owned_descendants() -> super::setup::TestResult {
    for is_cancelled in [false, true] {
        let (_root, mut profile, context) = super::setup::fixture()?;
        let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
        profile.command_timeout_ms = if is_cancelled { 2000 } else { 300 };
        profile.steps.first_mut().ok_or("missing first step")?.argv = vec![
            "-c".into(),
            "/bin/sh -c 'while :; do :; done' & printf '%s' \"$!\" > descendant.pid; printf ready; while :; do :; done".into(),
        ];
        let cancellation = std::sync::atomic::AtomicBool::new(false);
        let step = profile.steps.first().ok_or("missing first step")?;
        let spec = crate::jobrunner::exec::proc::StepSpec {
            profile: &profile,
            step,
            environment: &step.environment,
            checkout: &prepared.checkout,
            directory: &prepared.checkout,
            cancellation: &cancellation,
            chunk_bytes: 64,
        };
        let output = crate::jobrunner::exec::proc::execute_streamed(&spec, |chunk| {
            if is_cancelled && chunk.bytes == b"ready" {
                cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(())
        })?;
        assert_eq!(output.code, if is_cancelled { 130 } else { 124 });
        assert_eq!(output.stdout.bytes, b"ready");
        let pid = std::fs::read_to_string(prepared.checkout.join("descendant.pid"))?;
        let status = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        assert!(
            is_descendant_terminated(status),
            "owned descendant remains alive"
        );
    }
    Ok(())
}

fn assert_rejected_roots(
    root: &std::path::Path,
    checkout: &std::path::Path,
) -> super::setup::TestResult {
    for (root_path, diagnostic) in [
        (
            "crates/missing",
            crate::jobrunner::exec::cfg::PROJECT_ROOT_MISSING,
        ),
        (
            "source.txt",
            crate::jobrunner::exec::cfg::PROJECT_ROOT_MISSING,
        ),
        (
            "crates/../..",
            crate::jobrunner::exec::cfg::PROJECT_ROOT_ESCAPES_CHECKOUT,
        ),
        (
            "/etc",
            crate::jobrunner::exec::cfg::PROJECT_ROOT_ESCAPES_CHECKOUT,
        ),
        (
            "outside",
            crate::jobrunner::exec::cfg::PROJECT_ROOT_ESCAPES_CHECKOUT,
        ),
    ] {
        if root_path == "outside" {
            std::os::unix::fs::symlink(root, checkout.join("outside"))?;
        }
        if root_path == "source.txt" {
            std::fs::write(checkout.join("source.txt"), b"file, not a directory")?;
        }
        assert_eq!(
            crate::jobrunner::exec::cfg::project_directory(checkout, Some(root_path)),
            Err(diagnostic.to_owned()),
            "{root_path}"
        );
    }
    Ok(())
}

// r[verify kiln.monorepo.dispatch]
#[test]
fn scoped_jobs_start_in_the_project_root_and_reject_missing_or_escaping_roots()
-> super::setup::TestResult {
    let (root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    let checkout = &prepared.checkout;
    std::fs::create_dir_all(checkout.join("crates/api"))?;
    let canonical = checkout.canonicalize()?;
    // Unscoped and repository-root scopes run at the checkout itself.
    assert_eq!(
        crate::jobrunner::exec::cfg::project_directory(checkout, None),
        Ok(checkout.clone())
    );
    assert_eq!(
        crate::jobrunner::exec::cfg::project_directory(checkout, Some("")),
        Ok(checkout.clone())
    );
    let directory = crate::jobrunner::exec::cfg::project_directory(checkout, Some("crates/api"))?;
    assert_eq!(directory, canonical.join("crates/api"));
    assert_rejected_roots(root.path(), checkout)?;
    profile.steps.first_mut().ok_or("missing first step")?.argv =
        vec!["-c".into(), "pwd -P".into()];
    let mut stdout = Vec::new();
    let output = run_streamed(&profile, checkout, &directory, 64, |chunk| {
        if matches!(chunk.stream, crate::jobrunner::exec::pipe::Stream::Stdout) {
            stdout.extend_from_slice(&chunk.bytes);
        }
        Ok(())
    })?;
    assert_eq!(output.code, 0);
    assert_eq!(
        String::from_utf8_lossy(&stdout).trim_end(),
        canonical.join("crates/api").to_string_lossy()
    );
    Ok(())
}
