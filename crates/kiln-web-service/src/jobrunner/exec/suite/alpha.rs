// r[verify kiln.web.remote_workers.source]
// r[verify kiln.web.remote_workers.source.scenario.clone]
#[test]
fn independent_clone_executes_declared_source_without_relabeling_local_acquisition()
-> super::setup::TestResult {
    let (_root, profile, context) = super::setup::independent_clone_fixture()?;
    std::fs::write(
        profile.repository_path.join("input.txt"),
        b"worker-local mutation",
    )?;
    std::fs::write(profile.repository_path.join("reviewed.sh"), b"exit 99")?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    let canonical = profile.repository_path.canonicalize()?;
    let canonical_str = canonical.to_str().ok_or("clone path not utf-8")?;
    let local_identity = kiln_codec::identity_from_bytes(canonical_str.as_bytes())?;
    assert_eq!(
        prepared.resolution.repository.native_id.as_str(),
        local_identity.as_str()
    );
    assert_ne!(local_identity.as_str(), profile.source_repository);
    assert_eq!(
        prepared.resolution.exact_revision.native_id.as_str(),
        context.revision
    );
    let binding = super::setup::binding_fixture(&profile, &prepared.resolution)?;
    assert_eq!(
        crate::jobrunner::rpc::http::admit_binding(&profile, &prepared.resolution, &binding),
        Ok(())
    );
    let mut local_callback = binding.clone();
    local_callback.repository = serde_json::to_value(&prepared.resolution.repository)?;
    assert!(
        crate::jobrunner::rpc::http::admit_binding(&profile, &prepared.resolution, &local_callback)
            .is_err()
    );
    let step = profile.steps.first().ok_or("missing first step")?;
    let output = crate::jobrunner::exec::proc::execute(
        &profile,
        step,
        &prepared.checkout,
        &std::sync::atomic::AtomicBool::new(false),
    )?;
    assert_eq!(output.code, 0);
    assert_eq!(output.stdout.bytes, b"actual stdout\n");
    assert_eq!(output.stderr.bytes, b"actual stderr\n");
    assert_eq!(
        crate::worker::files::artifact(
            &prepared.checkout,
            std::path::Path::new("product.txt"),
            8192
        )?,
        b"committed source\n"
    );
    assert!(!profile.repository_path.join("product.txt").exists());
    Ok(())
}

fn malformed_profiles(
    original: &serde_json::Value,
) -> super::setup::TestResult<Vec<serde_json::Value>> {
    let mut rejected = Vec::with_capacity(9);
    let mut old = original.clone();
    *old.get_mut("schema").ok_or("missing schema")? = "kiln.web-worker.v1".into();
    rejected.push(old);
    let mut missing = original.clone();
    missing
        .as_object_mut()
        .ok_or("profile must be an object")?
        .remove("source_repository");
    rejected.push(missing);
    for identity in [
        String::new(),
        "a".repeat(63),
        "a".repeat(65),
        "A".repeat(64),
        "g".repeat(64),
        format!("b3:{}", "a".repeat(64)),
        "/controller/repository".into(),
    ] {
        let mut malformed = original.clone();
        *malformed
            .get_mut("source_repository")
            .ok_or("missing source_repository")? = identity.into();
        rejected.push(malformed);
    }
    Ok(rejected)
}

// r[verify kiln.web.remote_workers.source]
// r[verify kiln.web.remote_workers.source.scenario.denied]
#[test]
fn old_missing_and_malformed_profiles_are_rejected_before_source_effects()
-> super::setup::TestResult {
    let (root, profile, context) = super::setup::fixture()?;
    let original = serde_json::to_value(&profile)?;
    let path = root.path().join("profile.json");
    for value in malformed_profiles(&original)? {
        let bytes = serde_json::to_vec(&value)?;
        std::fs::write(&path, &bytes)?;
        let identity = blake3::hash(&bytes).to_hex().to_string();
        assert!(crate::worker::load_profile(&path, &identity).is_err());
        if let Ok(invalid) =
            serde_json::from_value::<crate::jobrunner::exec::cfg::WorkerProfile>(value)
        {
            assert!(crate::jobrunner::exec::cfg::prepare(&invalid, &context).is_err());
        }
        assert_eq!(std::fs::read_dir(&profile.work_root)?.count(), 0);
        assert!(!profile.repository_path.join("product.txt").exists());
    }
    Ok(())
}

// r[verify kiln.web.worker.scenario.logs]
#[test]
fn exact_commit_runs_reviewed_command_and_produces_actual_artifact_not_mutable_worktree()
-> super::setup::TestResult {
    let (_root, profile, context) = super::setup::fixture()?;
    std::fs::write(
        profile.repository_path.join("input.txt"),
        b"unreviewed change",
    )?;
    std::fs::write(profile.repository_path.join("reviewed.sh"), b"exit 99")?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    assert_eq!(
        std::fs::read(prepared.checkout.join("input.txt"))?,
        b"committed source\n"
    );
    let step = profile.steps.first().ok_or("missing first step")?;
    let output = crate::jobrunner::exec::proc::execute(
        &profile,
        step,
        &prepared.checkout,
        &std::sync::atomic::AtomicBool::new(false),
    )?;
    assert_eq!(output.code, 0);
    assert_eq!(output.stdout.bytes, b"actual stdout\n");
    assert_eq!(output.stderr.bytes, b"actual stderr\n");
    assert!(!output.stdout.truncated);
    assert!(!output.stderr.truncated);
    assert_eq!(crate::jobrunner::finish_step(output.code, Ok(())), Ok(0));
    assert!(crate::jobrunner::finish_step(output.code, Err("ingress rejected".into())).is_err());
    assert_eq!(
        crate::worker::files::artifact(
            &prepared.checkout,
            std::path::Path::new("product.txt"),
            8192
        )?,
        b"committed source\n"
    );
    assert!(!profile.repository_path.join("product.txt").exists());
    Ok(())
}
