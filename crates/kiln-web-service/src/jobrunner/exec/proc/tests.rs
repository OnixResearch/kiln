type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROFILE_FIXTURE: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/web-worker/profile.json"
));

fn fixture_profile() -> TestResult<crate::jobrunner::exec::cfg::WorkerProfile> {
    let profile = serde_json::from_slice(PROFILE_FIXTURE)?;
    Ok(profile)
}

// r[verify kiln.web.developer_loop.workers]
#[test]
fn child_cpu_and_memory_are_observed_for_success_and_failure() -> TestResult {
    let root = tempfile::tempdir()?;
    let profile = fixture_profile()?;
    for expected in [0, 7] {
        let mut step = profile.steps.first().ok_or("missing fixture step")?.clone();
        step.program = "/bin/sh".into();
        step.argv = vec![
            "-c".into(),
            format!("i=0; while [ $i -lt 10000 ]; do i=$((i+1)); done; exit {expected}"),
        ];
        let output = super::execute(
            &profile,
            &step,
            root.path(),
            &std::sync::atomic::AtomicBool::new(false),
        )?;
        assert_eq!(output.code, expected);
        assert!(output.cpu_time_us.is_some_and(|cpu| cpu > 0));
        assert!(output.peak_memory_bytes.is_some_and(|bytes| bytes > 0));
    }
    Ok(())
}

// r[verify kiln.web.developer_loop.workers]
#[test]
fn explicit_unavailable_isolation_never_executes_command() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut profile = fixture_profile()?;
    profile.execution = Some(crate::execution::IsolationPolicy {
        bubblewrap: "/missing/kiln-bubblewrap".into(),
        probe_program: "/usr/bin/true".into(),
        read_only_mounts: vec!["/usr".into()],
        read_only_data_mounts: Vec::new(),
        read_only_data_mount_roots: None,
        network: crate::execution::NetworkPolicy::Deny,
        cpu_seconds: 60,
        address_space_bytes: 268_435_456,
        maximum_file_bytes: 16_777_216,
        maximum_open_files: 64,
    });
    let mut step = profile.steps.first().ok_or("missing fixture step")?.clone();
    step.program = "/bin/sh".into();
    step.argv = vec!["-c".into(), "printf executed > marker".into()];
    assert!(
        super::execute(
            &profile,
            &step,
            root.path(),
            &std::sync::atomic::AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(!root.path().join("marker").exists());
    Ok(())
}
