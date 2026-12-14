use kiln_review_core::projection::authority::{PathScope, SourceViewOperation};
use kiln_review_core::projection::materialization::{MaterializationPlan, ProjectedWorkspaceRoute};

struct GrantTarget<'a> {
    setup: &'a super::access::WorkspaceSetup,
    store: &'a std::path::Path,
    plan: &'a MaterializationPlan,
    route: &'a ProjectedWorkspaceRoute,
}

fn run_scoped_grants(
    target: &GrantTarget<'_>,
    scoped_ops: &[(&str, &[SourceViewOperation])],
) -> Result<std::path::PathBuf, String> {
    let mut grants = Vec::with_capacity(scoped_ops.len().saturating_add(1));
    grants.push((
        PathScope::root(),
        vec![SourceViewOperation::PrepareWorkspace],
    ));
    for (path, ops) in scoped_ops {
        let scope = super::harness::ok(PathScope::from_path(path, true).ok_or("path"));
        grants.push((scope, ops.to_vec()));
    }
    target
        .setup
        .run_with_grants(target.store, target.plan, target.route, &grants)
}

fn assert_grants_allowed(target: &GrantTarget<'_>, scoped_ops: &[(&str, &[SourceViewOperation])]) {
    super::harness::ok(run_scoped_grants(target, scoped_ops));
}

fn assert_grants_denied(target: &GrantTarget<'_>, scoped_ops: &[(&str, &[SourceViewOperation])]) {
    let outcome = run_scoped_grants(target, scoped_ops);
    assert!(
        outcome
            .as_ref()
            .is_err_and(|err| err.contains("credential-denied")),
        "{outcome:?}"
    );
}

pub(super) fn assert_direct_mount_grants(
    setup: &super::access::WorkspaceSetup,
    store: &std::path::Path,
    plan: &MaterializationPlan,
    route: &ProjectedWorkspaceRoute,
) {
    let target = GrantTarget {
        setup,
        store,
        plan,
        route,
    };
    assert_grants_allowed(
        &target,
        &[(
            "crates/app",
            &[
                SourceViewOperation::ModifySource,
                SourceViewOperation::CreateSource,
            ],
        )],
    );
    assert_grants_denied(
        &target,
        &[
            ("crates/app", &[SourceViewOperation::ModifySource]),
            ("workspace_app", &[SourceViewOperation::CreateSource]),
        ],
    );
}

pub(super) fn verify_dual_mounts(
    setup: &super::access::WorkspaceSetup,
    attempt: &kiln_types::ContentId,
) {
    let store_shadow = super::harness::private(setup.root.path().join("store-shadow"));
    let (plan_shadow, route_shadow) = build_dual_plan(setup, &store_shadow, attempt);
    setup.prepare_workspace(&store_shadow, &plan_shadow, &route_shadow.pin);
    let target = GrantTarget {
        setup,
        store: &store_shadow,
        plan: &plan_shadow,
        route: &route_shadow,
    };
    assert_grants_denied(
        &target,
        &[
            ("shared", &[SourceViewOperation::ModifySource]),
            ("vendor/shared/sub", &[SourceViewOperation::CreateSource]),
        ],
    );
    assert_grants_denied(
        &target,
        &[(
            "shared",
            &[
                SourceViewOperation::ModifySource,
                SourceViewOperation::CreateSource,
            ],
        )],
    );
    assert_grants_allowed(
        &target,
        &[
            (
                "shared",
                &[
                    SourceViewOperation::ModifySource,
                    SourceViewOperation::CreateSource,
                ],
            ),
            ("vendor", &[SourceViewOperation::CreateSource]),
        ],
    );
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
