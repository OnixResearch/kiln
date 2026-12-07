pub(super) fn assert_direct_mount_grants(
    setup: &super::access::WorkspaceSetup,
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
) {
    let crates_app = super::harness::ok(
        kiln_review_core::projection::authority::PathScope::from_path("crates/app", true).ok_or("path"),
    );
    super::harness::ok(setup.run_with_grants(
        store,
        plan,
        route,
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
            ),
            (
                crates_app.clone(),
                vec![
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                ],
            ),
        ],
    ));
    let dest_only = setup.run_with_grants(
        store,
        plan,
        route,
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
            ),
            (
                crates_app,
                vec![kiln_review_core::projection::authority::SourceViewOperation::ModifySource],
            ),
            (
                super::harness::ok(
                    kiln_review_core::projection::authority::PathScope::from_path("workspace_app", true)
                        .ok_or("path"),
                ),
                vec![kiln_review_core::projection::authority::SourceViewOperation::CreateSource],
            ),
        ],
    );
    assert!(
        dest_only
            .as_ref()
            .is_err_and(|err| err.contains("credential-denied")),
        "{dest_only:?}"
    );
}

pub(super) fn verify_dual_mounts(
    setup: &super::access::WorkspaceSetup,
    attempt: &kiln_types::ContentId,
) {
    let store_shadow = super::harness::private(setup.root.path().join("store-shadow"));
    let (plan_shadow, route_shadow) = build_dual_plan(setup, &store_shadow, attempt);
    setup.prepare_workspace(&store_shadow, &plan_shadow, &route_shadow.pin);
    assert_dual_mount_denials(setup, &store_shadow, &plan_shadow, &route_shadow);
    assert_dual_mount_allowed(setup, &store_shadow, &plan_shadow, &route_shadow);
}

fn dual_mount_definition() -> kiln_review_core::projection::AdmittedDefinition {
    super::harness::ok(kiln_review_core::projection::admit_definition(
        &kiln_review_core::projection::ProjectionDefinition {
            schema: kiln_review_core::projection::DEFINITION_SCHEMA.into(),
            id: "shadow-mount".into(),
            profile: kiln_review_core::projection::ProjectionProfile::Writable,
            selection: kiln_review_core::projection::Selection {
                root: String::new(),
                include: vec!["shared/**".into()],
                exclude: Vec::new(),
            },
            mounts: vec![
                kiln_review_core::projection::Mount {
                    source_prefix: String::new(),
                    destination_prefix: String::new(),
                },
                kiln_review_core::projection::Mount {
                    source_prefix: "shared".into(),
                    destination_prefix: "vendor/shared".into(),
                },
            ],
            dependencies: Vec::new(),
            creation_destinations: vec!["vendor/shared/sub".into()],
            required_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
            generated_inputs: kiln_review_core::projection::GeneratedInputs::Refused,
            target: kiln_review_core::projection::TargetProfile::POSIX,
            compatibility: None,
        },
    ))
}

fn build_dual_plan(
    setup: &super::access::WorkspaceSetup,
    store_shadow: &std::path::Path,
    attempt: &kiln_types::ContentId,
) -> (
    kiln_review_core::projection::materialization::MaterializationPlan,
    kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
) {
    let facts_shadow = kiln_review_core::projection::ProjectionFacts {
        repository: setup.admitted.identity().clone(),
        exact_revision: setup.rev.clone(),
        canonical_tree: super::harness::content("tree-shadow"),
        evaluator: super::harness::component_version("kiln-projection"),
        adapter: super::harness::component_version("git-source"),
        source_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries: vec![kiln_review_core::projection::SourceEntry {
            path: "shared/proto/lib.rs".into(),
            object: super::harness::external("git", "blob", &setup.blob_shared.to_string()),
            kind: kiln_review_core::projection::EntryKind::File,
        }],
        dependencies: Vec::new(),
        generated: Vec::new(),
    };
    let def_shadow = dual_mount_definition();
    let write_shadow = super::harness::ok(
        super::harness::ok(kiln_review_core::projection::resolve(
            &def_shadow,
            &setup.admitted,
            &facts_shadow,
        ))
        .require_complete(kiln_review_core::projection::ProjectionOperation::Write),
    );
    let plan_shadow = super::harness::ok(kiln_review_core::projection::materialization::plan(
        &write_shadow,
        &setup.profile,
    ));
    let pin_shadow = super::harness::ok(plan_shadow.pin(attempt, 2));
    let route_shadow = super::harness::ok(kiln_review_core::projection::materialization::route(
        &def_shadow,
        &write_shadow,
        &plan_shadow,
        &pin_shadow,
        kiln_review_core::projection::materialization::RouteRequest {
            store: super::harness::ok(store_shadow.to_str().ok_or("utf-8")),
            writable: &["shared".into(), "vendor".into()],
            build_plan: None,
        },
    ));
    (plan_shadow, route_shadow)
}

fn assert_dual_mount_denials(
    setup: &super::access::WorkspaceSetup,
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
) {
    let shared_scope = super::harness::ok(
        kiln_review_core::projection::authority::PathScope::from_path("shared", true).ok_or("path"),
    );
    let vendor_sub = super::harness::ok(
        kiln_review_core::projection::authority::PathScope::from_path("vendor/shared/sub", true)
            .ok_or("path"),
    );
    let vendor_only = setup.run_with_grants(
        store,
        plan,
        route,
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
            ),
            (
                shared_scope.clone(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::ModifySource],
            ),
            (
                vendor_sub,
                vec![kiln_review_core::projection::authority::SourceViewOperation::CreateSource],
            ),
        ],
    );
    assert!(
        vendor_only
            .as_ref()
            .is_err_and(|err| err.contains("credential-denied")),
        "{vendor_only:?}"
    );
    let shared_only = setup.run_with_grants(
        store,
        plan,
        route,
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
            ),
            (
                shared_scope,
                vec![
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                ],
            ),
        ],
    );
    assert!(
        shared_only
            .as_ref()
            .is_err_and(|err| err.contains("credential-denied")),
        "{shared_only:?}"
    );
}

fn assert_dual_mount_allowed(
    setup: &super::access::WorkspaceSetup,
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    route: &kiln_review_core::projection::materialization::ProjectedWorkspaceRoute,
) {
    let shared_scope = super::harness::ok(
        kiln_review_core::projection::authority::PathScope::from_path("shared", true).ok_or("path"),
    );
    let vendor_scope = super::harness::ok(
        kiln_review_core::projection::authority::PathScope::from_path("vendor", true).ok_or("path"),
    );
    super::harness::ok(setup.run_with_grants(
        store,
        plan,
        route,
        &[
            (
                kiln_review_core::projection::authority::PathScope::root(),
                vec![kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace],
            ),
            (
                shared_scope,
                vec![
                    kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                    kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                ],
            ),
            (
                vendor_scope,
                vec![kiln_review_core::projection::authority::SourceViewOperation::CreateSource],
            ),
        ],
    ));
}
