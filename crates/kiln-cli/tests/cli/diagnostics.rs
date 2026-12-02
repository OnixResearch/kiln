#[test]
fn doctor_validates_init_workspace_in_text_and_json() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("doctor-valid")?;
    let repo = scratch.path().join("sample-repo");
    crate::harness::init_git_repo(&repo)?;
    let out = scratch.path().join("workspace");

    let init_out = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &repo.to_string_lossy(),
        "--out",
        &out.to_string_lossy(),
        "--project",
        "doctor-proj",
    ])?;
    assert_eq!(init_out.status.code(), Some(crate::harness::EXIT_SUCCESS));

    let kiln_config = out.join("kiln.json");
    let kiln_config_arg = kiln_config.to_string_lossy().into_owned();

    let text_out = crate::harness::run_kiln(&["doctor", "--config", &kiln_config_arg])?;
    let text_stdout = crate::harness::utf8_text(&text_out.stdout)?;
    let text_stderr = crate::harness::utf8_text(&text_out.stderr)?;
    assert_eq!(
        text_out.status.code(),
        Some(crate::harness::EXIT_SUCCESS),
        "stdout: {text_stdout}\nstderr: {text_stderr}"
    );
    assert!(text_out.stderr.is_empty());
    assert!(text_stdout.contains("[ok] config.schema:"), "{text_stdout}");
    assert!(
        text_stdout.contains("[ok] config.path.profile:"),
        "{text_stdout}"
    );
    assert!(
        text_stdout.contains("[ok] config.profile.load:"),
        "{text_stdout}"
    );
    assert!(text_stdout.contains("status: ok"), "{text_stdout}");

    let json_out = crate::harness::run_kiln(&["doctor", "--config", &kiln_config_arg, "--json"])?;
    assert_eq!(json_out.status.code(), Some(crate::harness::EXIT_SUCCESS));
    assert!(json_out.stderr.is_empty());
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout)
        .map_err(|error| format!("doctor --json invalid JSON: {error}"))?;
    assert_eq!(
        parsed.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.doctor-report.v1")
    );
    assert_eq!(
        parsed.get("ok").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    let host_only = crate::harness::run_kiln(&["doctor", "--json"])?;
    assert_eq!(host_only.status.code(), Some(crate::harness::EXIT_SUCCESS));
    let host_parsed: serde_json::Value = serde_json::from_slice(&host_only.stdout)
        .map_err(|error| format!("doctor --json invalid JSON: {error}"))?;
    assert_eq!(
        host_parsed.get("ok").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    Ok(())
}

#[test]
fn doctor_fails_cleanly_on_missing_config_broken_schema_and_bad_flags() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("doctor-invalid")?;

    let missing = scratch.path().join("missing-kiln.json");
    let missing_out =
        crate::harness::run_kiln(&["doctor", "--config", &missing.to_string_lossy(), "--json"])?;
    assert_eq!(
        missing_out.status.code(),
        Some(crate::harness::EXIT_FAILURE)
    );
    let missing_json: serde_json::Value = serde_json::from_slice(&missing_out.stdout)
        .map_err(|error| format!("doctor --json invalid JSON: {error}"))?;
    assert_eq!(
        missing_json.get("ok").and_then(serde_json::Value::as_bool),
        Some(false)
    );

    let bad_schema = scratch.path().join("bad-schema.json");
    std::fs::write(
        &bad_schema,
        br#"{"schema":"kiln.wrong.v0","profile":"service.json"}"#,
    )
    .map_err(|error| format!("write bad-schema.json failed: {error}"))?;
    let bad_schema_out =
        crate::harness::run_kiln(&["doctor", "--config", &bad_schema.to_string_lossy()])?;
    assert_eq!(
        bad_schema_out.status.code(),
        Some(crate::harness::EXIT_FAILURE)
    );
    let bad_stdout = crate::harness::utf8_text(&bad_schema_out.stdout)?;
    assert!(
        bad_stdout.contains("[error] config.schema:"),
        "{bad_stdout}"
    );

    let missing_profile = scratch.path().join("missing-profile.json");
    std::fs::write(
        &missing_profile,
        br#"{"schema":"kiln.factory-workspace.v1","profile":"does-not-exist.json"}"#,
    )
    .map_err(|error| format!("write missing-profile.json failed: {error}"))?;
    let missing_prof_out = crate::harness::run_kiln(&[
        "doctor",
        "--config",
        &missing_profile.to_string_lossy(),
        "--json",
    ])?;
    assert_eq!(
        missing_prof_out.status.code(),
        Some(crate::harness::EXIT_FAILURE)
    );
    let missing_prof_json: serde_json::Value = serde_json::from_slice(&missing_prof_out.stdout)
        .map_err(|error| format!("doctor --json invalid JSON: {error}"))?;
    assert_eq!(
        missing_prof_json
            .get("ok")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );

    let bad_flag = crate::harness::run_kiln(&["doctor", "--unknown"])?;
    assert_eq!(bad_flag.status.code(), Some(crate::harness::EXIT_USAGE));
    assert!(bad_flag.stdout.is_empty());
    assert!(crate::harness::utf8_text(&bad_flag.stderr)?.starts_with("usage: kiln doctor "));

    let help = crate::harness::run_kiln(&["doctor", "--help"])?;
    assert_eq!(help.status.code(), Some(crate::harness::EXIT_SUCCESS));
    assert!(crate::harness::utf8_text(&help.stdout)?.starts_with("usage: kiln doctor "));
    assert!(help.stderr.is_empty());
    Ok(())
}

#[test]
fn init_doctor_and_in_process_check_round_trip_with_single_kiln_json() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("init-check-e2e")?;
    let repo = scratch.path().join("sample-repo");
    crate::harness::init_git_repo(&repo)?;
    let out = scratch.path().join("workspace");

    let init_out = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &repo.to_string_lossy(),
        "--out",
        &out.to_string_lossy(),
        "--project",
        "e2e-proj",
    ])?;
    assert_eq!(init_out.status.code(), Some(crate::harness::EXIT_SUCCESS));

    let kiln_config = out.join("kiln.json");
    let kiln_config_arg = kiln_config.to_string_lossy().into_owned();

    let check_out = crate::harness::run_kiln(&["check", "--config", &kiln_config_arg])?;
    let check_stdout = crate::harness::utf8_text(&check_out.stdout)?;
    let check_stderr = crate::harness::utf8_text(&check_out.stderr)?;
    assert_eq!(
        check_out.status.code(),
        Some(crate::harness::EXIT_SUCCESS),
        "stdout: {check_stdout}\nstderr: {check_stderr}"
    );

    let missing = scratch.path().join("nope.json");
    let missing_check =
        crate::harness::run_kiln(&["check", "--config", &missing.to_string_lossy()])?;
    assert_eq!(
        missing_check.status.code(),
        Some(crate::harness::EXIT_FAILURE)
    );
    assert!(
        !missing_check.stderr.is_empty(),
        "expected error diagnostic for missing --config"
    );

    let bad_flag = crate::harness::run_kiln(&["check", "--definitely-not-a-flag"])?;
    assert_eq!(bad_flag.status.code(), Some(crate::harness::EXIT_USAGE));
    Ok(())
}
