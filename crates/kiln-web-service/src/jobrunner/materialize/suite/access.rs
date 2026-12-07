pub(super) struct WorkspaceSetup {
    pub(super) root: tempfile::TempDir,
    pub(super) repo: git2::Repository,
    pub(super) blob_app: git2::Oid,
    pub(super) blob_shared: git2::Oid,
    pub(super) admitted: kiln_review_core::projection::AdmittedRepository,
    pub(super) rev: kiln_types::ExternalRef,
    pub(super) profile: kiln_review_core::projection::materialization::MaterializerProfile,
    pub(super) current: kiln_review_core::projection::authority::SourceCurrentness,
}

impl WorkspaceSetup {
    fn new() -> Self {
        let root = super::harness::ok(tempfile::tempdir());
        let repo = super::harness::ok(git2::Repository::init_bare(root.path().join("source.git")));
        let blob_app = super::harness::ok(repo.blob(b"pub fn app() {}\n"));
        let blob_shared = super::harness::ok(repo.blob(b"pub const V: u32 = 1;\n"));
        let admitted = super::harness::admitted_repository();
        let rev = super::harness::external("git", "commit", &"a".repeat(40));
        let profile = kiln_review_core::projection::materialization::MaterializerProfile {
            schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
            kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
            materializer: super::harness::component_version("kiln-eager-local"),
            platform: kiln_review_core::projection::TargetProfile::POSIX,
        };
        let current = kiln_review_core::projection::authority::SourceCurrentness {
            generation: kiln_adapter_basalt::test_support::GENERATION,
            revocation_generation: 0,
            snapshot: kiln_review_core::projection::authority::SnapshotObservation {
                revision: rev.clone(),
                ref_name: None,
                previous: None,
                fast_forward: false,
            },
            attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
        };
        Self {
            root,
            repo,
            blob_app,
            blob_shared,
            admitted,
            rev,
            profile,
            current,
        }
    }

    pub(super) fn prepare_workspace(
        &self,
        store: &std::path::Path,
        plan: &kiln_review_core::projection::materialization::MaterializationPlan,
        pin: &kiln_review_core::projection::materialization::WorkspacePin,
    ) {
        let grants = [(
            kiln_review_core::projection::authority::PathScope::root(),
            vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
        )];
        let in_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
            kiln_adapter_basalt::test_support::COORDINATOR_SEED,
            plan.repository(),
            None,
            &grants,
            kiln_adapter_basalt::test_support::EXPIRES_S,
        );
        let in_signer = in_fix.signer();
        let mut in_auth = in_fix.authority();
        let sign_in = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
            in_signer
                .sign(req)
                .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
                .map_err(|err| format!("{}: {}", err.code, err.message))
        };
        let mut in_ctx = crate::worker::source_auth::SourceAuthorization {
            authority: &mut in_auth,
            profile: crate::worker::source_auth::RequestProfile::Signer(&sign_in),
            current: &self.current,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        super::harness::ok(super::super::prepare_input(
            store,
            plan,
            &self.repo,
            &mut in_ctx,
        ));
        self.prepare_overlay_with_grant(store, plan, pin, &grants);
    }

    fn prepare_overlay_with_grant(
        &self,
        store: &std::path::Path,
        plan: &kiln_review_core::projection::materialization::MaterializationPlan,
        pin: &kiln_review_core::projection::materialization::WorkspacePin,
        grants: &[(
            kiln_review_core::projection::authority::PathScope,
            Vec<kiln_review_core::projection::authority::SourceViewOperation>,
        )],
    ) {
        let fence = kiln_review_core::projection::authority::AttemptFence {
            attempt: pin.attempt.clone(),
            fence: pin.fence,
        };
        let ov_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
            kiln_adapter_basalt::test_support::COORDINATOR_SEED,
            plan.repository(),
            Some(&fence),
            grants,
            kiln_adapter_basalt::test_support::EXPIRES_S,
        );
        let ov_signer = ov_fix.signer();
        let mut ov_auth = ov_fix.authority();
        let sign_ov = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
            ov_signer
                .sign(req)
                .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
                .map_err(|err| format!("{}: {}", err.code, err.message))
        };
        let mut ov_ctx = crate::worker::source_auth::SourceAuthorization {
            authority: &mut ov_auth,
            profile: crate::worker::source_auth::RequestProfile::Signer(&sign_ov),
            current: &self.current,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        super::harness::ok(super::super::prepare_overlay(store, plan, pin, &mut ov_ctx));
    }

    pub(super) fn run_with_grants(
        &self,
        store: &std::path::Path,
        plan: &kiln_review_core::projection::materialization::MaterializationPlan,
        route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
        grants: &[(
            kiln_review_core::projection::authority::PathScope,
            Vec<kiln_review_core::projection::authority::SourceViewOperation>,
        )],
    ) -> Result<std::path::PathBuf, String> {
        let fence = kiln_review_core::projection::authority::AttemptFence {
            attempt: route.pin.attempt.clone(),
            fence: route.pin.fence,
        };
        let fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
            kiln_adapter_basalt::test_support::COORDINATOR_SEED,
            plan.repository(),
            Some(&fence),
            grants,
            kiln_adapter_basalt::test_support::EXPIRES_S,
        );
        let signer = fix.signer();
        let mut auth = fix.authority();
        let sign = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
            signer
                .sign(req)
                .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
                .map_err(|err| format!("{}: {}", err.code, err.message))
        };
        let mut ctx = crate::worker::source_auth::SourceAuthorization {
            authority: &mut auth,
            profile: crate::worker::source_auth::RequestProfile::Signer(&sign),
            current: &self.current,
            now_unix_s: kiln_adapter_basalt::test_support::VERIFY_AT_S,
        };
        super::super::prepare_route(store, plan, route, &mut ctx)
    }
}

fn direct_mount_definition() -> kiln_review_core::projection::AdmittedDefinition {
    super::harness::ok(kiln_review_core::projection::admit_definition(
        &kiln_review_core::projection::ProjectionDefinition {
            schema: kiln_review_core::projection::DEFINITION_SCHEMA.into(),
            id: "exact-mount".into(),
            profile: kiln_review_core::projection::ProjectionProfile::Writable,
            selection: kiln_review_core::projection::Selection {
                root: String::new(),
                include: vec!["crates/app/**".into()],
                exclude: Vec::new(),
            },
            mounts: vec![kiln_review_core::projection::Mount {
                source_prefix: "crates/app".into(),
                destination_prefix: "workspace_app".into(),
            }],
            dependencies: Vec::new(),
            creation_destinations: vec!["workspace_app".into()],
            required_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
            generated_inputs: kiln_review_core::projection::GeneratedInputs::Refused,
            target: kiln_review_core::projection::TargetProfile::POSIX,
            compatibility: None,
        },
    ))
}

fn verify_direct_mount(
    setup: &WorkspaceSetup,
    attempt: &kiln_types::ContentId,
) -> kiln_review_core::projection::materialization::ProjectedWorkspaceRoute {
    let store_exact = super::harness::private(setup.root.path().join("store-exact"));
    let facts_exact = kiln_review_core::projection::ProjectionFacts {
        repository: setup.admitted.identity().clone(),
        exact_revision: setup.rev.clone(),
        canonical_tree: super::harness::content("tree-exact"),
        evaluator: super::harness::component_version("kiln-projection"),
        adapter: super::harness::component_version("git-source"),
        source_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries: vec![kiln_review_core::projection::SourceEntry {
            path: "crates/app/src/lib.rs".into(),
            object: super::harness::external("git", "blob", &setup.blob_app.to_string()),
            kind: kiln_review_core::projection::EntryKind::File,
        }],
        dependencies: Vec::new(),
        generated: Vec::new(),
    };
    let def_exact = direct_mount_definition();
    let write_exact = super::harness::ok(
        super::harness::ok(kiln_review_core::projection::resolve(
            &def_exact,
            &setup.admitted,
            &facts_exact,
        ))
        .require_complete(kiln_review_core::projection::ProjectionOperation::Write),
    );
    let plan_exact = super::harness::ok(kiln_review_core::projection::materialization::plan(
        &write_exact,
        &setup.profile,
    ));
    let pin_exact = super::harness::ok(plan_exact.pin(attempt, 1));
    let route_exact = super::harness::ok(kiln_review_core::projection::materialization::route(
        &def_exact,
        &write_exact,
        &plan_exact,
        &pin_exact,
        kiln_review_core::projection::materialization::RouteRequest {
            store: super::harness::ok(store_exact.to_str().ok_or("utf-8")),
            writable: &["crates/app".into()],
            build_plan: None,
        },
    ));
    setup.prepare_workspace(&store_exact, &plan_exact, &pin_exact);
    super::layered::assert_direct_mount_grants(setup, &store_exact, &plan_exact, &route_exact);
    route_exact
}

#[test]
fn prepare_route_mapped_creation_probes_match_exact_prefix_empty_source_and_overlapping_mounts() {
    let setup = WorkspaceSetup::new();
    let attempt = super::harness::content("att-exact");
    let mut route_empty_src = verify_direct_mount(&setup, &attempt);
    super::layered::verify_dual_mounts(&setup, &attempt);

    // 3. Unit test on mapped_creation_probes with empty source_prefix and write == destination_prefix
    route_empty_src.definition.mounts = vec![kiln_review_core::projection::Mount {
        source_prefix: String::new(),
        destination_prefix: "workspace_app".into(),
    }];
    let probes = super::super::mount::mapped_creation_probes(&route_empty_src, "workspace_app");
    assert_eq!(probes, vec!["_route_create"]);
    assert!(
        kiln_review_core::projection::authority::PathScope::from_path("_route_create", false).is_some()
    );
    super::harness::ok(super::super::fsops::make_writable(setup.root.path()));
}
