#[test]
fn live_log_budget_accounts_each_ingress_chunk_and_rejected_reservations_are_atomic() {
    let bounds = crate::jobrunner::rpc::LogBounds {
        maximum_chunk_bytes: 4,
        maximum_total_bytes: 8,
        maximum_chunks: 3,
    };
    let mut progress = crate::jobrunner::rpc::http::LogUploads::new();
    assert!(progress.reserve(&bounds, 5).is_err());
    assert_eq!(progress.reserve(&bounds, 4), Ok(()));
    assert_eq!(progress.reserve(&bounds, 4), Ok(()));
    assert!(progress.reserve(&bounds, 1).is_err());
    // Empty/truncated markers spend a chunk but not retained-byte budget.
    assert_eq!(progress.reserve(&bounds, 0), Ok(()));
    assert!(progress.reserve(&bounds, 0).is_err());
}

// r[verify kiln.web.artifacts.scenario.denied]
#[test]
fn real_artifacts_admit_regular_bytes_and_reject_escape_symlink_hardlink_fifo_and_bounds()
-> super::setup::TestResult {
    let (root, profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    let actual = prepared.checkout.join("actual");
    std::fs::write(&actual, b"actual product bytes")?;
    assert_eq!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("actual"), 100)?,
        b"actual product bytes"
    );
    assert!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("actual"), 2)
            .is_err()
    );
    assert!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("../outside"), 100)
            .is_err()
    );
    std::os::unix::fs::symlink(&actual, prepared.checkout.join("link"))?;
    assert!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("link"), 100)
            .is_err()
    );
    std::os::unix::fs::symlink(root.path(), prepared.checkout.join("directory-link"))?;
    assert!(
        crate::worker::files::artifact(
            &prepared.checkout,
            std::path::Path::new("directory-link/anything"),
            100,
        )
        .is_err()
    );
    std::fs::hard_link(&actual, prepared.checkout.join("hardlink"))?;
    assert!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("hardlink"), 100)
            .is_err()
    );
    nix::unistd::mkfifo(
        &prepared.checkout.join("fifo"),
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )?;
    assert!(
        crate::worker::files::artifact(&prepared.checkout, std::path::Path::new("fifo"), 100)
            .is_err()
    );
    Ok(())
}

fn assert_dag_and_peer_bindings(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_ci_core::source::SourceResolution,
    binding: &crate::jobrunner::rpc::http::RunBinding,
) -> super::setup::TestResult {
    // A full native DAG includes peers executed by separately reviewed jobs.
    // Only the nonempty intersection with this worker profile is local work.
    let mut dag = binding.clone();
    dag.nodes.push(crate::jobrunner::rpc::http::Node {
        id: "verify".into(),
    });
    assert_eq!(
        crate::jobrunner::rpc::http::admit_binding(profile, source, &dag),
        Ok(())
    );
    let mut verify_profile = profile.clone();
    verify_profile.steps.truncate(1);
    verify_profile
        .steps
        .first_mut()
        .ok_or("missing first step")?
        .node_id = "verify".into();
    assert_eq!(
        crate::jobrunner::rpc::http::admit_binding(&verify_profile, source, &dag),
        Ok(())
    );
    assert!(crate::jobrunner::rpc::http::admit_binding(&verify_profile, source, binding).is_err());
    let mut malformed_peer = dag.clone();
    malformed_peer
        .nodes
        .get_mut(1)
        .ok_or("missing peer node")?
        .id = "../verify".into();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &malformed_peer).is_err());
    let mut peer_only = binding.clone();
    peer_only.nodes.first_mut().ok_or("missing first node")?.id = "verify".into();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &peer_only).is_err());
    Ok(())
}

fn assert_stale_identity_bindings(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_ci_core::source::SourceResolution,
    binding: &crate::jobrunner::rpc::http::RunBinding,
) -> super::setup::TestResult {
    let mut stale = binding.clone();
    stale.attempt_id = "attempt-2".into();
    assert!(crate::jobrunner::rpc::http::exact_binding(binding, &stale).is_err());
    stale = binding.clone();
    *stale
        .execution
        .get_mut("native_id")
        .ok_or("missing execution native_id")? = "native-2".into();
    assert!(crate::jobrunner::rpc::http::exact_binding(binding, &stale).is_err());
    stale = binding.clone();
    stale.source_revision = "f".repeat(40);
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    *stale
        .repository
        .get_mut("native_id")
        .ok_or("missing repository native_id")? = "other-repository".into();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.nodes.clear();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.outcome = "Unknown".into();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale.outcome = "Success".into();
    assert!(crate::jobrunner::rpc::http::exact_binding(binding, &stale).is_err());
    Ok(())
}

fn assert_stale_bounds_and_node_bindings(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_ci_core::source::SourceResolution,
    binding: &crate::jobrunner::rpc::http::RunBinding,
) -> super::setup::TestResult {
    let mut stale = binding.clone();
    stale.log_bounds.maximum_chunk_bytes = 0;
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.log_bounds.maximum_total_bytes = 0;
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.log_bounds.maximum_chunks = 0;
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.log_bounds.maximum_chunk_bytes = stale.log_bounds.maximum_total_bytes + 1;
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.log_bounds.maximum_chunks += 1;
    assert!(crate::jobrunner::rpc::http::exact_binding(binding, &stale).is_err());
    stale = binding.clone();
    stale
        .nodes
        .push(crate::jobrunner::rpc::http::Node { id: "build".into() });
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    stale = binding.clone();
    stale.nodes.first_mut().ok_or("missing first node")?.id = "unreviewed".into();
    assert!(crate::jobrunner::rpc::http::admit_binding(profile, source, &stale).is_err());
    assert!(crate::jobrunner::rpc::http::exact_binding(binding, &stale).is_err());
    let mut json = serde_json::to_value(binding)?;
    json.as_object_mut()
        .ok_or("binding must serialize as object")?
        .remove("log_bounds");
    assert!(serde_json::from_value::<crate::jobrunner::rpc::http::RunBinding>(json).is_err());
    Ok(())
}

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn source_attempt_execution_and_node_bindings_are_all_required() -> super::setup::TestResult {
    let (_root, mut profile, context) = super::setup::fixture()?;
    let prepared = crate::jobrunner::exec::cfg::prepare(&profile, &context)?;
    let source = &prepared.resolution;
    let binding = super::setup::binding_fixture(&profile, source)?;
    let mut unselected = profile.steps.first().ok_or("missing first step")?.clone();
    unselected.node_id = "not-selected".into();
    profile.steps.push(unselected);
    crate::jobrunner::rpc::http::admit_binding(&profile, source, &binding)?;
    crate::jobrunner::rpc::http::exact_binding(&binding, &binding)?;
    assert_dag_and_peer_bindings(&profile, source, &binding)?;
    assert_stale_identity_bindings(&profile, source, &binding)?;
    assert_stale_bounds_and_node_bindings(&profile, source, &binding)?;
    Ok(())
}
