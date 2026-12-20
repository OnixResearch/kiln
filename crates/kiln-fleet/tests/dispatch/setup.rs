use std::os::unix::fs::PermissionsExt as _;

pub struct Fleet {
    pub _directory: tempfile::TempDir,
    pub root: std::path::PathBuf,
    pub state: std::path::PathBuf,
    pub authority: std::path::PathBuf,
    pub document: serde_json::Value,
    pub service: std::sync::Arc<kiln_fleet::api::Service>,
    pub dispatcher: kiln_fleet::dispatch::Dispatcher,
    pub work: kiln_impl_core::ImplementationWork,
}

fn init_checkout_and_authority(
    root: &std::path::Path,
    is_real: bool,
) -> crate::fixture::TestResult<(
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
    String,
)> {
    let checkout = root.join("checkout");
    let authority = if is_real {
        root.join("authority")
    } else {
        let shared = root.join("world-writable");
        std::fs::create_dir(&shared)?;
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777))?;
        shared.join("authority")
    };
    let evidence = root.join("evidence");
    for path in [
        &root.join("herdr-home"),
        &checkout,
        &evidence,
        &root.join("profiles"),
        &root.join("worktrees"),
    ] {
        std::fs::create_dir_all(path)?;
    }
    crate::fixture::git(&checkout, &["init", "-q", "-b", "main"])?;
    std::fs::create_dir_all(checkout.join("src"))?;
    std::fs::create_dir_all(checkout.join("docs"))?;
    std::fs::write(
        checkout.join(".gitattributes"),
        "docs/ export-ignore\nversion.txt export-subst\n",
    )?;
    std::fs::write(checkout.join("docs/tracked.txt"), "kept\n")?;
    std::fs::write(checkout.join("version.txt"), "commit=$Format:%H$\n")?;
    std::fs::write(checkout.join("src/value"), "broken\n")?;
    std::fs::write(checkout.join("requirements"), "frozen\n")?;
    std::fs::write(checkout.join("check"), "#!/bin/sh\n")?;
    std::fs::set_permissions(
        checkout.join("check"),
        std::fs::Permissions::from_mode(0o755),
    )?;
    crate::fixture::git(&checkout, &["add", "."])?;
    crate::fixture::git(&checkout, &["commit", "-q", "-m", "baseline"])?;
    let base = crate::fixture::git(&checkout, &["rev-parse", "HEAD"])?;
    let clone = std::process::Command::new("git")
        .arg("clone")
        .arg("-q")
        .arg(&checkout)
        .arg(&authority)
        .status()?;
    assert!(clone.success());
    Ok((checkout, authority, evidence, base))
}

fn write_profile_and_verifier(
    root: &std::path::Path,
    authority: &std::path::Path,
    evidence: &std::path::Path,
    is_real: bool,
) -> crate::fixture::TestResult<kiln_types::ContentId> {
    let git_program = if is_real {
        std::fs::canonicalize(
            option_env!("KILN_VERIFICATION_TEST_GIT").ok_or("set KILN_VERIFICATION_TEST_GIT")?,
        )?
    } else {
        crate::fixture::program("git")?
    };
    let mut profile = kiln_implementer::verification::VerificationProfile {
        schema: "kiln.verification-profile.v1".into(),
        repository: crate::fixture::REPOSITORY.into(),
        toolchain: crate::fixture::content('b')?,
        environment_identity: crate::fixture::content('c')?,
        environment: std::collections::BTreeMap::new(),
        checks: Vec::new(),
        reproducer: None,
        protected_paths: vec!["requirements".into()],
        allow_already_satisfied: false,
        cairn: None,
        proof: None,
        vein_merge_train_gate: None,
    };
    profile.toolchain = profile.derived_toolchain_identity()?;
    profile.environment_identity = profile.derived_environment_identity()?;
    let profile_identity = profile.identity()?;
    std::fs::write(
        root.join("profiles")
            .join(format!("{}.json", profile_identity.as_str())),
        serde_json::to_vec(&profile)?,
    )?;
    let verifier = kiln_implementer::verification::VerifierAuthority {
        repository: crate::fixture::REPOSITORY.into(),
        repository_root: authority.to_path_buf(),
        scratch_root: evidence.to_path_buf(),
        git: kiln_implementer::verification::FrozenProgram {
            blake3: blake3::hash(&std::fs::read(&git_program)?)
                .to_hex()
                .to_string(),
            path: git_program,
        },
        worker_uid: u32::MAX,
    };
    std::fs::write(root.join("authority.json"), serde_json::to_vec(&verifier)?)?;
    Ok(profile_identity)
}

fn write_inventory_and_config(
    root: &std::path::Path,
    checkout: &std::path::Path,
) -> crate::fixture::TestResult<serde_json::Value> {
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": crate::fixture::fake_herdr()?,
        "session": "kiln-test",
        "environment": { "home": root.join("herdr-home"), "path": crate::fixture::minimal_search_path()? },
        "timeout_ms": 20_000,
        "start_timeout_ms": 1_000,
        "machines": [{
            "label": crate::fixture::COORDINATOR,
            "worktree_root": root.join("worktrees"),
            "repositories": { crate::fixture::REPOSITORY: checkout },
            "agents": [{ "kind": "omp", "slots": 1 }],
        }],
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;
    let mut document = crate::fixture::config(root, std::path::Path::new("/nonexistent/tailscale"));
    let object = document
        .as_object_mut()
        .ok_or("configuration is not an object")?;
    object.insert(
        "capture".into(),
        serde_json::json!({
            "git": crate::fixture::program("git")?,
            "tar": crate::fixture::restrictive_tar()?,
            "export_root": root.join("exports"),
            "verification_profiles": root.join("profiles"),
            "repositories": { crate::fixture::REPOSITORY: { "authority": root.join("authority.json") } },
        }),
    );
    object.insert(
        "dispatch".into(),
        serde_json::json!({ "enabled": true, "kinds": ["omp"] }),
    );
    Ok(document)
}

pub fn fleet(is_real: bool) -> crate::fixture::TestResult<Fleet> {
    let directory = if is_real {
        tempfile::Builder::new().prefix("kiln-fleet-").tempdir_in(
            option_env!("KILN_VERIFICATION_TEST_ROOT").ok_or("set KILN_VERIFICATION_TEST_ROOT")?,
        )?
    } else {
        tempfile::tempdir()?
    };
    let root = std::fs::canonicalize(directory.path())?;
    crate::fixture::write_enrollment(&root)?;
    let state = root.join("herdr-home");
    let (checkout, authority, evidence, base) = init_checkout_and_authority(&root, is_real)?;
    let profile_identity = write_profile_and_verifier(&root, &authority, &evidence, is_real)?;
    let document = write_inventory_and_config(&root, &checkout)?;
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(
        kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?,
    )?);
    let work = crate::fixture::work(&base, &profile_identity, &["src"])?;
    let mut store = service.store.open_coordinator()?;
    store.admit(&work, None)?;
    let mut lattice = crate::fixture::work(&base, &profile_identity, &["docs"])?;
    lattice.title = "Lattice-only work".into();
    lattice
        .permitted_effects
        .remove(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
    for alias in &mut lattice.aliases {
        alias.native_id = "onix/kiln#8".into();
        alias.source = kiln_types::ExternalRef::new("github", "issue", "onix/kiln#8")
            .map_err(|error| error.message)?;
    }
    lattice.priority = 9;
    store.admit(&lattice, None)?;
    let mut dispatcher = kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&service))?;
    dispatcher.set_pressure_sampling_enabled(false);
    Ok(Fleet {
        _directory: directory,
        root,
        state,
        authority,
        document,
        service,
        dispatcher,
        work,
    })
}

impl Fleet {
    pub fn drive_to_handoff(&mut self) -> crate::fixture::TestResult<(String, u64, String)> {
        let (attempt_id, fence, workspace) = crate::scen::claim_and_place(self)?;
        std::fs::write(self.state.join("status"), "working\n")?;
        self.dispatcher.tick(crate::fixture::now())?;
        assert_eq!(
            self.session()?.state,
            kiln_fleet_core::SessionState::Working
        );
        let worktree = std::path::PathBuf::from(&workspace.path);
        std::fs::write(worktree.join("src/value"), "accepted\n")?;
        crate::fixture::git(&worktree, &["commit", "-q", "-am", "fix the value"])?;
        let commit = crate::fixture::git(&worktree, &["rev-parse", "HEAD"])?;
        assert_eq!(
            crate::fixture::git(&worktree, &["rev-parse", "--abbrev-ref", "HEAD"])?,
            workspace.branch
        );
        assert_eq!(
            self.handoff(crate::fixture::PEER, &attempt_id, fence, &commit),
            403
        );
        assert_eq!(
            self.handoff(crate::fixture::COORDINATOR, &attempt_id, fence + 1, &commit),
            404
        );
        assert_eq!(
            self.handoff(crate::fixture::COORDINATOR, &attempt_id, fence, &commit),
            202
        );
        assert!(matches!(
            self.session()?.state,
            kiln_fleet_core::SessionState::HandoffReceived { .. }
        ));
        Ok((attempt_id, fence, commit))
    }
}
