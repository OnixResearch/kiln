pub(crate) const USAGE_PREFIX: &str = "usage: kiln ";
pub(crate) const EXIT_SUCCESS: i32 = 0;
pub(crate) const EXIT_FAILURE: i32 = 1;
pub(crate) const EXIT_USAGE: i32 = 2;

static TEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) struct TempDirGuard(std::path::PathBuf);

impl TempDirGuard {
    pub(crate) fn new(prefix: &str) -> Result<Self, String> {
        let seq = TEST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
        let dir = base.join(format!(
            "kiln-cli-test-{prefix}-{}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("failed to create test tempdir {}: {error}", dir.display()))?;
        Ok(Self(dir))
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("tempdir cleanup skipped for {}: {error}", self.0.display());
        }
    }
}

pub(crate) fn init_git_repo(path: &std::path::Path) -> Result<(), String> {
    let repo =
        git2::Repository::init(path).map_err(|error| format!("git2 init failed: {error}"))?;
    std::fs::write(path.join("README.md"), b"# sample\n")
        .map_err(|error| format!("write README failed: {error}"))?;
    let mut index = repo
        .index()
        .map_err(|error| format!("repo index failed: {error}"))?;
    index
        .add_path(std::path::Path::new("README.md"))
        .map_err(|error| format!("index add failed: {error}"))?;
    index
        .write()
        .map_err(|error| format!("index write failed: {error}"))?;
    let tree_id = index
        .write_tree()
        .map_err(|error| format!("write tree failed: {error}"))?;
    let tree = repo
        .find_tree(tree_id)
        .map_err(|error| format!("find tree failed: {error}"))?;
    let sig = git2::Signature::now("Kiln Test", "test@example.invalid")
        .map_err(|error| format!("signature failed: {error}"))?;
    repo.commit(Some("HEAD"), &sig, &sig, "initial commit", &tree, &[])
        .map_err(|error| format!("commit failed: {error}"))?;
    Ok(())
}

pub(crate) fn run_kiln(arguments: &[&str]) -> Result<std::process::Output, String> {
    std::process::Command::new(env!("CARGO_BIN_EXE_kiln"))
        .args(arguments)
        .output()
        .map_err(|error| format!("kiln did not start: {error}"))
}

pub(crate) fn utf8_text(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes).map_err(|error| format!("kiln wrote non-UTF-8: {error}"))
}

/// Each case must write its report to standard error only and exit with its status.
pub(crate) fn assert_refused(cases: &[(&[&str], i32, &str)]) -> Result<(), String> {
    for (arguments, status, report) in cases {
        let output = run_kiln(arguments)?;
        assert_eq!(output.status.code(), Some(*status), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        let stderr = utf8_text(&output.stderr)?;
        assert!(stderr.starts_with(report), "{arguments:?}: {stderr}");
    }
    Ok(())
}

pub(crate) fn explicit_server_options(
    access: Option<std::path::PathBuf>,
    sources: Option<std::path::PathBuf>,
) -> kiln_web_service::server::Options {
    kiln_web_service::server::Options {
        access,
        automation: None,
        cobs: None,
        sources,
        reviews: None,
        cache: None,
        workers: None,
        work: None,
        code_review: None,
        inventory: None,
        implementation_work: None,
        artifact_previews: None,
        preview_observations: None,
        campaign_controls: None,
        runbooks: None,
        runbooks_dir: None,
        lattice_authoring: None,
        lattice_drafts: None,
        cairn_authoring: None,
        dispatch_recovery: None,
        native_runtime_evidence: None,
        execution_artifacts: None,
        fleet: None,
        delivery_observations: None,
        repository_roots: Vec::new(),
    }
}
