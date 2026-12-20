pub(super) struct Fixture {
    pub(super) _dir: tempfile::TempDir,
    pub(super) authority_repo: std::path::PathBuf,
    pub(super) agent_repo: std::path::PathBuf,
    pub(super) agent_commit: String,
    pub(super) base_commit: String,
    pub(super) work: kiln_impl_core::ImplementationWork,
    pub(super) attempt: kiln_impl_core::ImplementationAttempt,
    pub(super) plan: kiln_impl_core::ImplementationDispatchPlan,
    pub(super) capture_config: crate::config::CaptureConfig,
}

pub(super) fn git_bin() -> Result<std::path::PathBuf, String> {
    for candidate in ["/run/current-system/sw/bin/git", "/usr/bin/git", "/bin/git"] {
        let path = std::path::PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    let output = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .map_err(|error| error.to_string())?;
    Ok(std::path::PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

pub(super) fn git(dir: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new(git_bin()?)
        .arg("-C")
        .arg(dir)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@kiln.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@kiln.invalid")
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub(super) fn content(ch: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .map_err(|error| format!("{error:?}"))
}

pub(super) fn build_fixture(
    should_preserve_notes: bool,
    note_content: Option<&str>,
) -> Result<Fixture, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let root = dir.path();
    let authority_repo = root.join("authority.git");
    let agent_repo = root.join("agent");
    let scratch_root = root.join("scratch");
    let export_root = root.join("exports");
    let profiles_dir = root.join("profiles");
    for path in [
        &authority_repo,
        &agent_repo,
        &scratch_root,
        &export_root,
        &profiles_dir,
    ] {
        std::fs::create_dir_all(path).map_err(|error| error.to_string())?;
    }
    let (base_commit, agent_commit) = init_repos(root, &authority_repo, &agent_repo, note_content)?;
    let authority_path = write_authority(root, &authority_repo, scratch_root)?;
    let profile_id = write_profile(&profiles_dir)?;
    let (work, attempt, plan) = build_ledger_state(root, &base_commit, profile_id)?;
    let capture_config = crate::config::CaptureConfig {
        git: git_bin()?,
        tar: std::path::PathBuf::from("/bin/tar"),
        export_root,
        verification_profiles: profiles_dir,
        repositories: std::collections::BTreeMap::from([(
            "onix/kiln".to_owned(),
            crate::config::CaptureRepository {
                authority: authority_path,
                verification_profile: None,
            },
        )]),
        verify_argv: None,
        publish_argv: None,
        preserve_git_ai_notes: should_preserve_notes,
    };
    Ok(Fixture {
        _dir: dir,
        authority_repo,
        agent_repo,
        agent_commit,
        base_commit,
        work,
        attempt,
        plan,
        capture_config,
    })
}

fn init_repos(
    root: &std::path::Path,
    authority_repo: &std::path::Path,
    agent_repo: &std::path::Path,
    note_content: Option<&str>,
) -> Result<(String, String), String> {
    let _ = git(authority_repo, &["init", "--bare", "-b", "main"])?;
    let _ = git(agent_repo, &["init", "-b", "main"])?;
    std::fs::create_dir_all(agent_repo.join("src")).map_err(|error| error.to_string())?;
    std::fs::write(agent_repo.join("src/value.txt"), "before\n")
        .map_err(|error| error.to_string())?;
    let _ = git(agent_repo, &["add", "."])?;
    let _ = git(agent_repo, &["commit", "-m", "base"])?;
    let base_commit = git(agent_repo, &["rev-parse", "HEAD"])?;
    let _ = git(
        agent_repo,
        &["push", authority_repo.to_str().unwrap_or_default(), "main"],
    )?;
    let _ = git(agent_repo, &["checkout", "-b", "kiln/attempt"])?;
    std::fs::write(agent_repo.join("src/value.txt"), "after\n")
        .map_err(|error| error.to_string())?;
    let _ = git(agent_repo, &["add", "."])?;
    let _ = git(agent_repo, &["commit", "-m", "agent change"])?;
    let agent_commit = git(agent_repo, &["rev-parse", "HEAD"])?;
    if let Some(note) = note_content {
        let rendered = note.replace("{COMMIT}", &agent_commit);
        let note_file = root.join("note.txt");
        std::fs::write(&note_file, rendered).map_err(|error| error.to_string())?;
        let _ = git(
            agent_repo,
            &[
                "notes",
                "--ref",
                kiln_fleet_core::GIT_AI_NOTES_REF,
                "add",
                "-f",
                "-F",
                note_file.to_str().unwrap_or_default(),
                &agent_commit,
            ],
        )?;
    }
    Ok((base_commit, agent_commit))
}

fn write_authority(
    root: &std::path::Path,
    authority_repo: &std::path::Path,
    scratch_root: std::path::PathBuf,
) -> Result<std::path::PathBuf, String> {
    let git_path = git_bin()?;
    let git_bytes = std::fs::read(&git_path).map_err(|error| error.to_string())?;
    let authority = kiln_implementer::verification::VerifierAuthority {
        repository: "onix/kiln".to_owned(),
        repository_root: authority_repo.to_path_buf(),
        scratch_root,
        git: kiln_implementer::verification::FrozenProgram {
            blake3: blake3::hash(&git_bytes).to_hex().to_string(),
            path: git_path,
        },
        worker_uid: u32::MAX,
    };
    let authority_path = root.join("authority.json");
    let encoded = serde_json::to_vec(&authority).map_err(|error| error.to_string())?;
    std::fs::write(&authority_path, encoded).map_err(|error| error.to_string())?;
    Ok(authority_path)
}

fn write_profile(profiles_dir: &std::path::Path) -> Result<kiln_types::ContentId, String> {
    let mut profile = kiln_implementer::verification::VerificationProfile {
        schema: "kiln.verification-profile.v1".to_owned(),
        repository: "onix/kiln".to_owned(),
        toolchain: content('a')?,
        environment_identity: content('b')?,
        environment: std::collections::BTreeMap::new(),
        checks: Vec::new(),
        reproducer: None,
        protected_paths: Vec::new(),
        allow_already_satisfied: false,
        cairn: None,
        proof: None,
        vein_merge_train_gate: None,
    };
    profile.toolchain = profile.derived_toolchain_identity()?;
    profile.environment_identity = profile.derived_environment_identity()?;
    let profile_id = profile.identity()?;
    let encoded = serde_json::to_vec(&profile).map_err(|error| error.to_string())?;
    std::fs::write(
        profiles_dir.join(format!("{}.json", profile_id.as_str())),
        encoded,
    )
    .map_err(|error| error.to_string())?;
    Ok(profile_id)
}

fn build_ledger_state(
    root: &std::path::Path,
    base_commit: &str,
    profile_id: kiln_types::ContentId,
) -> Result<
    (
        kiln_impl_core::ImplementationWork,
        kiln_impl_core::ImplementationAttempt,
        kiln_impl_core::ImplementationDispatchPlan,
    ),
    String,
> {
    let work = super::builders::build_work(base_commit, profile_id)?;
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let mut store = kiln_implementer::Implementer::open_with_local_operator(
        &root.join("impl.db"),
        enrollment,
        "op",
    )?;
    let _admitted = store.admit(&work, None)?;
    let attempt = store
        .claim_next(100, 60_000)?
        .ok_or_else(|| "expected claimed attempt".to_owned())?;
    let plan = super::builders::build_plan(&work, &attempt)?;
    let _reserved =
        store.reserve_dispatch_plan(&work, &attempt.identity, attempt.fence, 100, &plan)?;
    let attempt = store
        .attempt(&attempt.identity)?
        .ok_or_else(|| "expected stored attempt".to_owned())?;
    Ok((work, attempt, plan))
}
