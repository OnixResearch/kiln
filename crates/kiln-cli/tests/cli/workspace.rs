fn assert_generated_files(out: &std::path::Path) -> Result<(), String> {
    for required in [
        "kiln.json",
        "service.json",
        "access.json",
        "sources.json",
        "START_HERE.txt",
        "cert.pem",
        "key.pem",
        "operator.token",
        "worker.token",
        "state",
    ] {
        assert!(out.join(required).exists(), "missing generated {required}");
    }
    let kiln_raw = std::fs::read_to_string(out.join("kiln.json"))
        .map_err(|error| format!("failed to read kiln.json: {error}"))?;
    let kiln_json: serde_json::Value =
        serde_json::from_str(&kiln_raw).map_err(|error| format!("invalid kiln.json: {error}"))?;
    assert_eq!(
        kiln_json.get("schema").and_then(serde_json::Value::as_str),
        Some("kiln.factory-workspace.v1")
    );
    assert_eq!(
        kiln_json.get("profile").and_then(serde_json::Value::as_str),
        Some("service.json")
    );
    assert_eq!(
        kiln_json.get("access").and_then(serde_json::Value::as_str),
        Some("access.json")
    );
    assert_eq!(
        kiln_json.get("sources").and_then(serde_json::Value::as_str),
        Some("sources.json")
    );
    let start_here = std::fs::read_to_string(out.join("START_HERE.txt"))
        .map_err(|error| format!("failed to read START_HERE.txt: {error}"))?;
    for expected in [
        "kiln.json",
        "kiln doctor --config ",
        "kiln check --config ",
        "kiln serve --config ",
    ] {
        assert!(start_here.contains(expected), "{start_here}");
    }
    Ok(())
}

#[test]
fn init_generates_valid_local_layout_accepted_by_web_service_check() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("init-valid")?;
    let repo = scratch.path().join("sample-repo");
    crate::harness::init_git_repo(&repo)?;
    let out = scratch.path().join("workspace");

    let repo_arg = repo.to_string_lossy().into_owned();
    let out_arg = out.to_string_lossy().into_owned();
    let output = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &repo_arg,
        "--out",
        &out_arg,
        "--project",
        "demo-proj",
    ])?;
    let stderr = crate::harness::utf8_text(&output.stderr)?;
    assert_eq!(
        output.status.code(),
        Some(crate::harness::EXIT_SUCCESS),
        "stderr: {stderr}"
    );
    assert!(output.stderr.is_empty());
    let stdout = crate::harness::utf8_text(&output.stdout)?;
    assert!(stdout.contains("kiln doctor --config "), "{stdout}");
    assert!(stdout.contains("kiln check --config "), "{stdout}");
    assert!(stdout.contains("kiln serve --config "), "{stdout}");

    assert_generated_files(&out)?;
    let options = crate::harness::explicit_server_options(
        Some(out.join("access.json")),
        Some(out.join("sources.json")),
    );
    kiln_web_service::server::check_with_options(&out.join("service.json"), &options)
        .map_err(|error| format!("kiln-web-service check rejected generated workspace: {error}"))
}

#[test]
fn init_refuses_existing_output_and_invalid_repo_paths() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("init-refused-paths")?;
    let repo = scratch.path().join("repo");
    crate::harness::init_git_repo(&repo)?;
    let repo_arg = repo.to_string_lossy().into_owned();

    let existing_out = scratch.path().join("existing-out");
    std::fs::create_dir_all(&existing_out).map_err(|error| format!("mkdir failed: {error}"))?;
    let sentinel = existing_out.join("keep.txt");
    std::fs::write(&sentinel, b"preserve-me")
        .map_err(|error| format!("write sentinel failed: {error}"))?;
    let existing_arg = existing_out.to_string_lossy().into_owned();
    let out_exists =
        crate::harness::run_kiln(&["init", "--repo", &repo_arg, "--out", &existing_arg])?;
    assert_eq!(out_exists.status.code(), Some(crate::harness::EXIT_FAILURE));
    assert!(out_exists.stdout.is_empty());
    let out_stderr = crate::harness::utf8_text(&out_exists.stderr)?;
    assert!(out_stderr.contains("already exists"), "{out_stderr}");
    let kept = std::fs::read(&sentinel).map_err(|error| format!("sentinel lost: {error}"))?;
    assert_eq!(kept, b"preserve-me");
    assert!(!existing_out.join("service.json").exists());

    let missing_repo = scratch.path().join("does-not-exist");
    let missing_out = scratch.path().join("out-missing-repo");
    let missing_res = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &missing_repo.to_string_lossy(),
        "--out",
        &missing_out.to_string_lossy(),
    ])?;
    assert_eq!(
        missing_res.status.code(),
        Some(crate::harness::EXIT_FAILURE)
    );
    assert!(missing_res.stdout.is_empty());
    assert!(!missing_out.exists());

    let file_repo = scratch.path().join("not-a-dir");
    std::fs::write(&file_repo, b"file").map_err(|error| format!("write file failed: {error}"))?;
    let file_out = scratch.path().join("out-file-repo");
    let file_res = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &file_repo.to_string_lossy(),
        "--out",
        &file_out.to_string_lossy(),
    ])?;
    assert_eq!(file_res.status.code(), Some(crate::harness::EXIT_FAILURE));
    assert!(!file_out.exists());

    let plain_dir = scratch.path().join("plain-dir");
    std::fs::create_dir_all(&plain_dir).map_err(|error| format!("mkdir failed: {error}"))?;
    let plain_out = scratch.path().join("out-plain-dir");
    let plain_res = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &plain_dir.to_string_lossy(),
        "--out",
        &plain_out.to_string_lossy(),
    ])?;
    assert_eq!(plain_res.status.code(), Some(crate::harness::EXIT_FAILURE));
    assert!(!plain_out.exists());
    Ok(())
}

#[test]
fn init_refuses_bad_project_control_chars_missing_flags_and_prints_help() -> Result<(), String> {
    let scratch = crate::harness::TempDirGuard::new("init-refused-flags")?;
    let repo = scratch.path().join("repo");
    crate::harness::init_git_repo(&repo)?;
    let repo_arg = repo.to_string_lossy().into_owned();

    let bad_proj_out = scratch.path().join("out-bad-project");
    let bad_proj = crate::harness::run_kiln(&[
        "init",
        "--repo",
        &repo_arg,
        "--out",
        &bad_proj_out.to_string_lossy(),
        "--project",
        "bad/name",
    ])?;
    assert_eq!(bad_proj.status.code(), Some(crate::harness::EXIT_FAILURE));
    assert!(!bad_proj_out.exists());

    let ctrl_out = scratch.path().join("out-ctrl");
    let ctrl_res = crate::harness::run_kiln(&[
        "init",
        "--repo",
        "/tmp/bad\nrepo",
        "--out",
        &ctrl_out.to_string_lossy(),
    ])?;
    assert_eq!(ctrl_res.status.code(), Some(crate::harness::EXIT_FAILURE));
    assert!(!ctrl_out.exists());

    let missing_flag = crate::harness::run_kiln(&["init", "--repo", &repo_arg])?;
    assert_eq!(missing_flag.status.code(), Some(crate::harness::EXIT_USAGE));
    assert!(missing_flag.stdout.is_empty());
    assert!(crate::harness::utf8_text(&missing_flag.stderr)?.starts_with("usage: kiln init "));

    let init_help = crate::harness::run_kiln(&["init", "--help"])?;
    assert_eq!(init_help.status.code(), Some(crate::harness::EXIT_SUCCESS));
    assert!(crate::harness::utf8_text(&init_help.stdout)?.starts_with("usage: kiln init "));
    assert!(init_help.stderr.is_empty());
    Ok(())
}
