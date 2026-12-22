use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::PermissionsExt as _;

// Local Git fixture only: no worker, dispatch or authority is involved.
const DEFINITION: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/source-projection/definition.json"
));
pub(super) const CARGO: &[u8] = b"[package]\nname = \"kiln-core\"\n";
pub(super) const LIB: &[u8] = b"pub fn core() {}\n";
pub(super) const RUN: &[u8] = b"#!/bin/sh\nexit 0\n";

pub(super) fn ok<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| unreachable!("{error:?}"))
}

pub(in crate::jobrunner) fn content(label: &str) -> kiln_types::ContentId {
    ok(kiln_types::ContentId::from_blake3_hex(
        blake3::hash(label.as_bytes()).to_hex().to_string(),
    ))
}

pub(super) fn external(namespace: &str, kind: &str, id: &str) -> kiln_types::ExternalRef {
    ok(kiln_types::ExternalRef::new(namespace, kind, id))
}

pub(super) fn private(path: std::path::PathBuf) -> std::path::PathBuf {
    ok(std::fs::DirBuilder::new()
        .mode(super::super::record::PRIVATE_DIRECTORY)
        .create(&path));
    path
}

pub(super) struct Fixture {
    pub(super) root: tempfile::TempDir,
    pub(super) repository: git2::Repository,
    pub(super) store: std::path::PathBuf,
    pub(super) oids: [git2::Oid; 3],
}

pub(super) fn fixture() -> Fixture {
    let root = ok(tempfile::tempdir());
    let repository = ok(git2::Repository::init_bare(root.path().join("source.git")));
    let oids = [CARGO, LIB, RUN].map(|bytes| ok(repository.blob(bytes)));
    let store = private(root.path().join("store"));
    Fixture {
        root,
        repository,
        store,
        oids,
    }
}

pub(in crate::jobrunner) fn admit_test_repository(
    repository_id: &str,
    native_namespace: &str,
    native_id: &str,
    local_path: &str,
) -> kiln_review_core::projection::AdmittedRepository {
    let enrolled = [kiln_review_core::projection::RepositoryEnrollment {
        repository_id: repository_id.into(),
        binding: kiln_review_core::projection::ProviderBinding {
            source_provider: ok(kiln_types::ProviderProfileId::new("git-source-v1")),
            native_repository: external(native_namespace, "repository", native_id),
        },
        locators: vec![kiln_review_core::projection::RepositoryLocator::LocalPath {
            path: local_path.into(),
        }],
    }];
    ok(kiln_review_core::projection::admit_repositories(
        &enrolled,
        &[],
    ))
    .pop()
    .unwrap_or_else(|| unreachable!("one admitted repository"))
}

pub(in crate::jobrunner) fn basalt_currentness(
    revision: &kiln_types::ExternalRef,
) -> kiln_review_core::projection::authority::SourceCurrentness {
    kiln_review_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: revision.clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    }
}

pub(super) fn admitted_repository() -> kiln_review_core::projection::AdmittedRepository {
    admit_test_repository("kiln", "github", "OnixResearch/kiln", "/srv/cache/kiln")
}

pub(super) fn component_version(name: &str) -> kiln_review_core::projection::ComponentVersion {
    kiln_review_core::projection::ComponentVersion {
        name: name.into(),
        version: "1".into(),
    }
}

pub(super) fn build_plan(
    entries: &[(&str, git2::Oid, kiln_review_core::projection::EntryKind)],
) -> kiln_review_core::projection::materialization::MaterializationPlan {
    let repository = admitted_repository();
    let facts = kiln_review_core::projection::ProjectionFacts {
        repository: repository.identity().clone(),
        exact_revision: external("git", "commit", &"a".repeat(40)),
        canonical_tree: content("tree"),
        evaluator: component_version("kiln-projection"),
        adapter: component_version("git-source"),
        source_capabilities: vec![
            kiln_review_core::projection::SourceCapability::ExactTree,
            kiln_review_core::projection::SourceCapability::ExecutableBit,
        ],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries: entries
            .iter()
            .map(
                |(path, oid, kind)| kiln_review_core::projection::SourceEntry {
                    path: (*path).into(),
                    object: external("git", "blob", &oid.to_string()),
                    kind: *kind,
                },
            )
            .collect(),
        dependencies: vec![kiln_review_core::projection::DependencyFact {
            name: "workspace-manifest".into(),
            status: kiln_review_core::projection::DependencyStatus::Present {
                identity: content("workspace-manifest"),
            },
        }],
        generated: Vec::new(),
    };
    let definition: kiln_review_core::projection::ProjectionDefinition =
        ok(serde_json::from_str(DEFINITION));
    let complete = ok(ok(kiln_review_core::projection::resolve(
        &ok(kiln_review_core::projection::admit_definition(&definition)),
        &repository,
        &facts,
    ))
    .require_complete(kiln_review_core::projection::ProjectionOperation::Build));
    let profile = kiln_review_core::projection::materialization::MaterializerProfile {
        schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
        kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
        materializer: component_version("kiln-eager-local"),
        platform: kiln_review_core::projection::TargetProfile::POSIX,
    };
    ok(kiln_review_core::projection::materialization::plan(
        &complete, &profile,
    ))
}

pub(super) fn fixture_plan(
    fixture: &Fixture,
) -> kiln_review_core::projection::materialization::MaterializationPlan {
    let [cargo, lib, run] = fixture.oids;
    build_plan(&[
        (
            "crates/kiln-core/Cargo.toml",
            cargo,
            kiln_review_core::projection::EntryKind::File,
        ),
        (
            "crates/kiln-core/src/lib.rs",
            lib,
            kiln_review_core::projection::EntryKind::File,
        ),
        (
            "crates/kiln-core/run.sh",
            run,
            kiln_review_core::projection::EntryKind::Executable,
        ),
    ])
}

/// Every file below `root` with its mode and bytes, in path order.
pub(super) fn snapshot(root: &std::path::Path) -> Vec<(String, u32, Vec<u8>)> {
    let mut names = ok(super::super::fsops::list_files(root));
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let path = root.join(&name);
            let mode = ok(std::fs::symlink_metadata(&path)).mode() & 0o7777;
            (name, mode, ok(super::super::fsops::read_file(&path)))
        })
        .collect()
}

pub(super) fn preparing_leftovers(directory: &std::path::Path) -> usize {
    std::fs::read_dir(directory).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(super::super::record::PREPARING_PREFIX)
            })
            .count()
    })
}

/// Make sealed inputs removable so the temporary directory can be dropped.
pub(super) fn release(fixture: Fixture) {
    ok(super::super::fsops::make_writable(fixture.root.path()));
}

pub(super) fn set_mode(path: &std::path::Path, mode: u32) {
    ok(std::fs::set_permissions(
        path,
        std::fs::Permissions::from_mode(mode),
    ));
}

pub(super) fn derive_pin(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    attempt: &kiln_types::ContentId,
    fence: u64,
) -> kiln_review_core::projection::materialization::WorkspacePin {
    ok(plan.pin(attempt, fence))
}

pub(super) fn writable_mount_definition(
    id: &str,
    include: &[&str],
    mounts: &[(&str, &str)],
    creation_destinations: &[&str],
) -> kiln_review_core::projection::AdmittedDefinition {
    ok(kiln_review_core::projection::admit_definition(
        &kiln_review_core::projection::ProjectionDefinition {
            schema: kiln_review_core::projection::DEFINITION_SCHEMA.into(),
            id: id.into(),
            profile: kiln_review_core::projection::ProjectionProfile::Writable,
            selection: kiln_review_core::projection::Selection {
                root: String::new(),
                include: include.iter().map(|s| (*s).into()).collect(),
                exclude: Vec::new(),
            },
            mounts: mounts
                .iter()
                .map(|&(src, dst)| kiln_review_core::projection::Mount {
                    source_prefix: src.into(),
                    destination_prefix: dst.into(),
                })
                .collect(),
            dependencies: Vec::new(),
            creation_destinations: creation_destinations.iter().map(|s| (*s).into()).collect(),
            required_capabilities: vec![kiln_review_core::projection::SourceCapability::ExactTree],
            generated_inputs: kiln_review_core::projection::GeneratedInputs::Refused,
            target: kiln_review_core::projection::TargetProfile::POSIX,
            compatibility: None,
        },
    ))
}

pub(in crate::jobrunner) fn local_auth_with_ops(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    operator: &str,
    operations: &[kiln_review_core::projection::authority::SourceViewOperation],
) -> (
    kiln_review_core::projection::authority::LocalSourceAuthority,
    kiln_impl_core::authority::AuthorityProfile,
    kiln_review_core::projection::authority::SourceCurrentness,
) {
    let authority = ok(
        kiln_review_core::projection::authority::LocalSourceAuthority::new(
            operator,
            kiln_review_core::projection::authority::LocalSourceGrant {
                repositories: std::collections::BTreeSet::from([plan.repository().clone()]),
                operations: operations.iter().copied().collect(),
            },
        ),
    );
    let profile = kiln_impl_core::authority::AuthorityProfile::LocalOperator {
        operator: operator.into(),
    };
    let current = kiln_review_core::projection::authority::SourceCurrentness {
        generation: 0,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: plan.source().clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    };
    (authority, profile, current)
}

pub(super) fn local_prepare(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) -> (
    kiln_review_core::projection::authority::LocalSourceAuthority,
    kiln_impl_core::authority::AuthorityProfile,
    kiln_review_core::projection::authority::SourceCurrentness,
) {
    use kiln_review_core::projection::authority::SourceViewOperation as Op;
    local_auth_with_ops(
        plan,
        "materialize-test",
        &[Op::PrepareWorkspace, Op::ModifySource, Op::CreateSource],
    )
}

fn with_local_prepare<T>(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    run: impl FnOnce(&mut crate::worker::source_auth::SourceAuthorization<'_>) -> T,
) -> T {
    let (mut auth, profile, current) = local_prepare(plan);
    let mut ctx = crate::worker::source_auth::SourceAuthorization {
        authority: &mut auth,
        profile: crate::worker::source_auth::RequestProfile::Static(&profile),
        current: &current,
        now_unix_s: 1,
    };
    run(&mut ctx)
}

pub(super) fn prep_input(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    repository: &git2::Repository,
) -> Result<std::path::PathBuf, String> {
    with_local_prepare(plan, |ctx| {
        super::super::prepare_input(store, plan, repository, ctx)
    })
}

pub(super) fn prep_overlay(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    pin: &kiln_review_core::projection::materialization::WorkspacePin,
) -> Result<std::path::PathBuf, String> {
    with_local_prepare(plan, |ctx| {
        super::super::prepare_overlay(store, plan, pin, ctx)
    })
}

pub(in crate::jobrunner) fn with_signed_source_fixture<R>(
    repository: &kiln_types::ContentId,
    attempt: &kiln_review_core::projection::authority::AttemptFence,
    grants: &[(
        kiln_review_core::projection::authority::PathScope,
        Vec<kiln_review_core::projection::authority::SourceViewOperation>,
    )],
    run: impl FnOnce(
        &kiln_adapter_basalt::test_support::SourceFixture,
        &mut kiln_adapter_basalt::BasaltSourceAuthority,
        &dyn Fn(
            &kiln_review_core::projection::authority::SourceAuthorityRequest,
        ) -> Result<kiln_impl_core::authority::AuthorityProfile, String>,
    ) -> R,
) -> R {
    let source_fix = kiln_adapter_basalt::test_support::SourceFixture::direct(
        kiln_adapter_basalt::test_support::COORDINATOR_SEED,
        repository,
        Some(attempt),
        grants,
        kiln_adapter_basalt::test_support::EXPIRES_S,
    );
    let signer = source_fix.signer();
    let mut auth = source_fix.authority();
    let sign = |req: &kiln_review_core::projection::authority::SourceAuthorityRequest| {
        signer
            .sign(req)
            .map(kiln_impl_core::authority::AuthorityProfile::VerifiedUcan)
            .map_err(|err| format!("{}: {}", err.code, err.message))
    };
    run(&source_fix, &mut auth, &sign)
}
