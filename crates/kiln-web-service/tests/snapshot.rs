use base64::Engine as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn fixture() -> TestResult<(tempfile::TempDir, git2::Repository, String)> {
    let root = tempfile::tempdir()?;
    let repository = git2::Repository::init(root.path())?;
    std::fs::write(root.path().join("input"), b"committed\n")?;
    std::fs::write(root.path().join("remove"), b"remove me\n")?;
    std::fs::write(root.path().join(".gitignore"), b"secret\n")?;
    let mut index = repository.index()?;
    for name in ["input", "remove", ".gitignore"] {
        index.add_path(std::path::Path::new(name))?;
    }
    index.write()?;
    let tree = index.write_tree()?;
    let signature = git2::Signature::now("Fixture", "fixture@kiln.invalid")?;
    let base = repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "base",
        &repository.find_tree(tree)?,
        &[],
    )?;
    repository.set_head("refs/heads/main")?;
    Ok((root, repository, base.to_string()))
}

fn limits() -> kiln_ci_core::source::GitSnapshotLimits {
    kiln_ci_core::source::GitSnapshotLimits {
        max_entries: 100,
        max_path_bytes: 4096,
        max_file_bytes: kiln_web_service::snapshot::MAX_SNAPSHOT_BYTES,
        max_total_bytes: kiln_web_service::snapshot::MAX_SNAPSHOT_BYTES * 2,
    }
}

fn assert_synthetic_commit(
    reconstructed: &kiln_web_service::snapshot::SyntheticRepository,
    manifest: &kiln_web_service::snapshot::SnapshotManifest,
    base: &str,
) -> TestResult {
    let synthetic = git2::Repository::open(&reconstructed.repository_path)?;
    let commit = synthetic.find_commit(git2::Oid::from_str(&reconstructed.revision)?)?;
    assert_eq!(commit.parent_id(0)?.to_string(), base);
    let message = commit.message()?;
    assert!(message.contains(&manifest.identity()?));
    let tree = commit.tree()?;
    let input_blob = synthetic.find_blob(tree.get_path(std::path::Path::new("input"))?.id())?;
    assert_eq!(input_blob.content(), b"explicit modified bytes\0\xff\n");
    let new_blob = synthetic.find_blob(tree.get_path(std::path::Path::new("new"))?.id())?;
    assert_eq!(new_blob.content(), b"explicit untracked\n");
    assert!(tree.get_path(std::path::Path::new("remove")).is_err());
    assert!(tree.get_path(std::path::Path::new("secret")).is_err());
    Ok(())
}

#[test]
fn explicit_snapshot_reconstructs_identically_on_independent_backing_without_changing_user_git()
-> TestResult {
    let (root, repository, base) = fixture()?;
    let remote_root = tempfile::tempdir()?;
    let root_str = root.path().to_str().ok_or("fixture path not UTF-8")?;
    let independent = git2::Repository::clone(root_str, remote_root.path().join("backing"))?;
    let index_before = std::fs::read(repository.path().join("index"))?;
    std::fs::write(
        root.path().join("input"),
        b"explicit modified bytes\0\xff\n",
    )?;
    std::fs::write(root.path().join("new"), b"explicit untracked\n")?;
    std::fs::write(root.path().join("secret"), b"not uploaded")?;
    std::fs::remove_file(root.path().join("remove"))?;
    let manifest =
        kiln_web_service::snapshot::capture(kiln_web_service::snapshot::CaptureRequest {
            repository_path: root.path(),
            project_id: "project".into(),
            reference: "refs/heads/main".into(),
            base_revision: base.clone(),
            includes: &["new".into(), "input".into()],
            deletes: &["remove".into()],
        })?;
    let paths: Vec<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["input", "new", "remove"]);
    let a = kiln_web_service::snapshot::reconstruct(root.path(), &manifest, &limits())?;
    let workdir = independent.workdir().ok_or("worker workdir missing")?;
    let b = kiln_web_service::snapshot::reconstruct(workdir, &manifest, &limits())?;
    assert_eq!(a.revision, b.revision);
    assert_ne!(a.revision, base);
    assert!(
        repository
            .find_commit(git2::Oid::from_str(&a.revision)?)
            .is_err()
    );
    assert_synthetic_commit(&b, &manifest, &base)?;
    let head_target = repository.head()?.target().ok_or("head target missing")?;
    assert_eq!(head_target.to_string(), base);
    assert_eq!(
        std::fs::read(repository.path().join("index"))?,
        index_before
    );
    assert_eq!(
        std::fs::read(root.path().join("input"))?,
        b"explicit modified bytes\0\xff\n"
    );
    Ok(())
}

fn capture_fixture(
    root: &std::path::Path,
    base: String,
    includes: &[String],
    deletes: &[String],
) -> Result<kiln_web_service::snapshot::SnapshotManifest, String> {
    kiln_web_service::snapshot::capture(kiln_web_service::snapshot::CaptureRequest {
        repository_path: root,
        project_id: "project".into(),
        reference: "refs/heads/main".into(),
        base_revision: base,
        includes,
        deletes,
    })
}

fn assert_invalid_captures_fail(root: &std::path::Path, base: &str) {
    for path in ["secret", "link", "../input", ".git/config"] {
        assert!(capture_fixture(root, base.to_owned(), &[path.into()], &[]).is_err());
    }
    assert!(capture_fixture(root, "f".repeat(40), &["input".into()], &[]).is_err());
    assert!(
        capture_fixture(
            root,
            base.to_owned(),
            &["input".into(), "input".into()],
            &[]
        )
        .is_err()
    );
    assert!(capture_fixture(root, base.to_owned(), &[], &["remove".into()]).is_err());
}

#[test]
fn stale_link_ignored_duplicate_and_oversized_inputs_fail_closed() -> TestResult {
    let (root, _, base) = fixture()?;
    std::fs::write(root.path().join("secret"), b"private")?;
    std::os::unix::fs::symlink("input", root.path().join("link"))?;
    assert_invalid_captures_fail(root.path(), &base);
    let mut manifest = capture_fixture(root.path(), base, &["input".into()], &[])?;
    assert!(kiln_web_service::snapshot::reconstruct(root.path(), &manifest, &limits()).is_err());
    {
        let first = manifest
            .files
            .first_mut()
            .ok_or("selected fixture file missing")?;
        first.body_base64 = Some(base64::engine::general_purpose::STANDARD.encode(vec![
            0;
            kiln_web_service::snapshot::MAX_SNAPSHOT_BYTES
                + 1
        ]));
    }
    assert!(manifest.admit().is_err());
    {
        let first = manifest
            .files
            .first_mut()
            .ok_or("selected fixture file missing")?;
        *first = kiln_web_service::snapshot::SnapshotFile {
            path: "../escape".into(),
            executable: false,
            body_base64: Some(String::new()),
        };
    }
    assert!(manifest.admit().is_err());
    Ok(())
}
