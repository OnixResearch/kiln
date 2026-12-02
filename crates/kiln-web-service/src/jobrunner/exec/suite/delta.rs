use std::os::unix::fs::PermissionsExt;

#[test]
fn profile_denies_secret_environment_and_untrusted_artifact_declarations()
-> super::setup::TestResult {
    let (_root, mut profile, _) = super::setup::fixture()?;
    profile.admit()?;
    profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .environment
        .insert("WORKER_TOKEN".into(), "never-forward".into());
    assert!(profile.admit().is_err());
    profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .environment
        .clear();
    profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .artifacts = vec!["../../worker.token".into()];
    assert!(profile.admit().is_err());
    profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .artifacts = vec!["a/product.txt".into(), "b/product.txt".into()];
    assert!(profile.admit().is_err());
    profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .artifacts
        .clear();
    profile.service_origin = "http://localhost:9443".into();
    assert!(profile.admit().is_err());
    Ok(())
}

#[test]
fn credential_reads_owned_private_regular_file_only() -> super::setup::TestResult {
    let (root, profile, _) = super::setup::fixture()?;
    let token = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    std::fs::write(&profile.token_file, token)?;
    for mode in [0o400, 0o600] {
        std::fs::set_permissions(&profile.token_file, std::fs::Permissions::from_mode(mode))?;
        assert_eq!(
            crate::worker::files::regular(&profile.token_file, 64, true)?,
            token
        );
    }
    // Sticky exercises special-bit rejection without requiring sandbox-forbidden set-ID chmod.
    for mode in [0o644, 0o640, 0o500, 0o700, 0o1600] {
        std::fs::set_permissions(&profile.token_file, std::fs::Permissions::from_mode(mode))?;
        assert!(crate::worker::files::regular(&profile.token_file, 64, true).is_err());
    }
    std::fs::set_permissions(&profile.token_file, std::fs::Permissions::from_mode(0o600))?;
    let alias = root.path().join("token-link");
    std::os::unix::fs::symlink(&profile.token_file, &alias)?;
    assert!(crate::worker::files::regular(&alias, 64, true).is_err());
    std::fs::write(&profile.token_file, [b'x'; 65])?;
    assert!(crate::worker::files::regular(&profile.token_file, 64, true).is_err());
    Ok(())
}

// r[verify kiln.web.deploy.cancellation.scenario.cancel] r[verify kiln.web.worker.scenario.denied]
#[test]
fn in_flight_cancellation_stops_owned_command_and_preserves_cancelled_exit()
-> super::setup::TestResult {
    let (_root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    profile.steps.first_mut().ok_or("missing first step")?.argv = vec![
        "-c".into(),
        "printf 'before cancel'; : > cancellation-ready; while :; do :; done".into(),
    ];
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| -> super::setup::TestResult {
        let watcher = scope.spawn(|| {
            for _ in 0..1000 {
                if prepared.checkout.join("cancellation-ready").exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            cancellation.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let step = profile.steps.first().ok_or("missing first step")?;
        let output = crate::jobrunner::exec::proc::execute(
            &profile,
            step,
            &prepared.checkout,
            &cancellation,
        )?;
        watcher.join().map_err(|_| "watcher thread failed")?;
        assert_eq!(output.code, 130);
        assert_eq!(output.stdout.bytes, b"before cancel");
        assert!(output.stderr.bytes.is_empty());
        assert!(!output.stdout.truncated);
        assert!(!output.stderr.truncated);
        Ok(())
    })
}

// r[verify kiln.web.worker.scenario.logs]
#[test]
fn output_is_ingressed_before_exit_and_each_retained_byte_is_uploaded_once()
-> super::setup::TestResult {
    let (_root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    profile.steps.first_mut().ok_or("missing first step")?.argv = vec![
        "-c".into(),
        "printf early-out; printf early-err >&2; while test ! -f release; do :; done; printf late-out; printf late-err >&2; : > completed".into(),
    ];
    let mut uploaded_stdout = Vec::new();
    let mut uploaded_stderr = Vec::new();
    let step = profile.steps.first().ok_or("missing first step")?;
    let cancellation = std::sync::atomic::AtomicBool::new(false);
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
        let uploaded = match chunk.stream {
            crate::jobrunner::exec::pipe::Stream::Stdout => &mut uploaded_stdout,
            crate::jobrunner::exec::pipe::Stream::Stderr => &mut uploaded_stderr,
        };
        uploaded.extend_from_slice(&chunk.bytes);
        if uploaded_stdout == b"early-out" && uploaded_stderr == b"early-err" {
            assert!(!prepared.checkout.join("completed").exists());
            std::fs::write(prepared.checkout.join("release"), b"go")
                .map_err(|_| "release marker write failed".to_owned())?;
        }
        Ok(())
    })?;
    assert_eq!(output.code, 0);
    assert_eq!(output.ingress, Ok(()));
    assert_eq!(uploaded_stdout, b"early-outlate-out");
    assert_eq!(uploaded_stderr, b"early-errlate-err");
    assert_eq!(uploaded_stdout, output.stdout.bytes);
    assert_eq!(uploaded_stderr, output.stderr.bytes);
    assert!(prepared.checkout.join("completed").exists());
    Ok(())
}
