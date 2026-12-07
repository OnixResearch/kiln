use std::os::unix::fs::DirBuilderExt as _;

const PRIVATE_DIRECTORY: u32 = 0o700;
pub(super) const SOURCE: [(&str, &[u8]); 7] = [
    (
        "projects/alpha/Cargo.toml",
        b"[package]\nname = \"alpha\"\n",
    ),
    ("projects/alpha/LICENSE", b"MIT OR Apache-2.0\n"),
    (
        "projects/alpha/src/hidden.rs",
        b"// excluded from the view\n",
    ),
    ("projects/alpha/src/lib.rs", b"pub fn alpha() {}\n"),
    ("projects/beta/LICENSE", b"MIT OR Apache-2.0\n"),
    ("projects/beta/src/lib.rs", b"pub fn beta() {}\n"),
    ("shared/proto/lib.rs", b"pub const VERSION: u32 = 1;\n"),
];
pub(super) const RUN: (&str, &[u8]) = ("projects/alpha/run.sh", b"#!/bin/sh\nexit 0\n");

pub(super) fn ok<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| unreachable!("{error:?}"))
}

pub(super) fn digest(label: &str) -> kiln_types::ContentId {
    ok(kiln_types::ContentId::from_blake3_hex(
        blake3::hash(label.as_bytes()).to_hex().to_string(),
    ))
}

pub(super) fn private(path: std::path::PathBuf) -> std::path::PathBuf {
    ok(std::fs::DirBuilder::new()
        .mode(PRIVATE_DIRECTORY)
        .create(&path));
    path
}

pub(super) fn repository_identity() -> kiln_review_core::projection::AdmittedRepository {
    let enrolled = [kiln_review_core::projection::RepositoryEnrollment {
        repository_id: "fixture".into(),
        binding: kiln_review_core::projection::ProviderBinding {
            source_provider: ok(kiln_types::ProviderProfileId::new("git-source-v1")),
            native_repository: ok(kiln_types::ExternalRef::new(
                "git",
                "repository",
                "fixture",
            )),
        },
        locators: vec![kiln_review_core::projection::RepositoryLocator::LocalPath {
            path: "/srv/fixture".into(),
        }],
    }];
    ok(kiln_review_core::projection::admit_repositories(&enrolled, &[]))
        .pop()
        .unwrap_or_else(|| unreachable!("one admitted repository"))
}

/// Facts of one commit, read from its tree.
pub(super) fn facts_of(
    repository: &git2::Repository,
    commit: git2::Oid,
) -> kiln_review_core::projection::ProjectionFacts {
    let tree = ok(ok(repository.find_commit(commit)).tree());
    kiln_review_core::projection::ProjectionFacts {
        repository: repository_identity().identity().clone(),
        exact_revision: ok(kiln_types::ExternalRef::new(
            "git",
            "commit",
            &commit.to_string(),
        )),
        canonical_tree: digest(&tree.id().to_string()),
        evaluator: kiln_review_core::projection::ComponentVersion {
            name: "kiln-projection".into(),
            version: "1".into(),
        },
        adapter: kiln_review_core::projection::ComponentVersion {
            name: "git-source".into(),
            version: "1".into(),
        },
        source_capabilities: vec![
            kiln_review_core::projection::SourceCapability::ExactTree,
            kiln_review_core::projection::SourceCapability::ExecutableBit,
        ],
        coverage: kiln_review_core::projection::Coverage::Complete,
        entries: ok(super::super::support::listing(&tree)),
        dependencies: Vec::new(),
        generated: Vec::new(),
    }
}

pub(super) fn definition(
    id: &str,
    profile: kiln_review_core::projection::ProjectionProfile,
    include: &[&str],
) -> kiln_review_core::projection::ProjectionDefinition {
    kiln_review_core::projection::ProjectionDefinition {
        schema: kiln_review_core::projection::DEFINITION_SCHEMA.into(),
        id: id.into(),
        profile,
        selection: kiln_review_core::projection::Selection {
            root: String::new(),
            include: include
                .iter()
                .map(|pattern| (*pattern).to_string())
                .collect(),
            exclude: vec!["projects/alpha/src/hidden.rs".into()],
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
        creation_destinations: if profile == kiln_review_core::projection::ProjectionProfile::Writable {
            vec!["projects/alpha/src".into()]
        } else {
            Vec::new()
        },
        required_capabilities: vec![
            kiln_review_core::projection::SourceCapability::ExactTree,
            kiln_review_core::projection::SourceCapability::ExecutableBit,
        ],
        generated_inputs: kiln_review_core::projection::GeneratedInputs::Refused,
        target: kiln_review_core::projection::TargetProfile::POSIX,
        compatibility: None,
    }
}

pub(super) fn local_auth_for(
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) -> (
    kiln_review_core::projection::authority::LocalSourceAuthority,
    kiln_impl_core::authority::AuthorityProfile,
    kiln_review_core::projection::authority::SourceCurrentness,
) {
    let authority = ok(kiln_review_core::projection::authority::LocalSourceAuthority::new(
        "writeback-test",
        kiln_review_core::projection::authority::LocalSourceGrant {
            repositories: std::collections::BTreeSet::from([plan.repository().clone()]),
            operations: std::collections::BTreeSet::from([
                kiln_review_core::projection::authority::SourceViewOperation::PrepareWorkspace,
                kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
                kiln_review_core::projection::authority::SourceViewOperation::ModifySource,
                kiln_review_core::projection::authority::SourceViewOperation::CreateSource,
                kiln_review_core::projection::authority::SourceViewOperation::ReadContent,
            ]),
        },
    ));
    let profile = kiln_impl_core::authority::AuthorityProfile::LocalOperator {
        operator: "writeback-test".into(),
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

/// Path to (object, mode) of every blob in a commit's tree.
pub(super) fn tree_of(
    repository: &git2::Repository,
    commit: git2::Oid,
) -> std::collections::BTreeMap<String, (git2::Oid, i32)> {
    let tree = ok(ok(repository.find_commit(commit)).tree());
    let mut found = std::collections::BTreeMap::new();
    ok(tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() == Some(git2::ObjectType::Blob) {
            found.insert(
                format!("{root}{}", entry.name().unwrap_or("")),
                (entry.id(), entry.filemode()),
            );
        }
        git2::TreeWalkResult::Ok
    }));
    found
}

pub(super) fn basalt_currentness(
    candidate: &kiln_review_core::projection::writeback::SealedCandidate,
) -> kiln_review_core::projection::authority::SourceCurrentness {
    kiln_review_core::projection::authority::SourceCurrentness {
        generation: kiln_adapter_basalt::test_support::GENERATION,
        revocation_generation: 0,
        snapshot: kiln_review_core::projection::authority::SnapshotObservation {
            revision: candidate.base_revision().clone(),
            ref_name: None,
            previous: None,
            fast_forward: false,
        },
        attempt: kiln_impl_core::authority::AttemptCurrentness::Current,
    }
}
