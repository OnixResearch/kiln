pub(super) struct Fixture {
    pub(super) _root: tempfile::TempDir,
    pub(super) repository: git2::Repository,
    pub(super) base: git2::Oid,
    pub(super) facts: kiln_review_core::projection::ProjectionFacts,
    pub(super) definition: kiln_review_core::projection::AdmittedDefinition,
    pub(super) complete: kiln_review_core::projection::CompleteProjection,
    pub(super) plan: kiln_review_core::projection::materialization::MaterializationPlan,
    pub(super) store: std::path::PathBuf,
}

fn seed_base_commit(repository: &git2::Repository) -> git2::Oid {
    let mut update = git2::build::TreeUpdateBuilder::new();
    for (path, bytes) in super::harness::SOURCE {
        update.upsert(
            path,
            super::harness::ok(repository.blob(bytes)),
            git2::FileMode::Blob,
        );
    }
    update.upsert(
        super::harness::RUN.0,
        super::harness::ok(repository.blob(super::harness::RUN.1)),
        git2::FileMode::BlobExecutable,
    );
    let empty_oid = super::harness::ok(super::harness::ok(repository.treebuilder(None)).write());
    let empty = super::harness::ok(repository.find_tree(empty_oid));
    let tree_oid = super::harness::ok(update.create_updated(repository, &empty));
    let tree = super::harness::ok(repository.find_tree(tree_oid));
    let signature = super::harness::ok(git2::Signature::new(
        "Fixture",
        "fixture@example.invalid",
        &git2::Time::new(0, 0),
    ));
    super::harness::ok(repository.commit(None, &signature, &signature, "base", &tree, &[]))
}

/// One commit of the source at a fixed time and the writable alpha view of it.
pub(super) fn fixture() -> Fixture {
    let root = super::harness::ok(tempfile::tempdir());
    let repository =
        super::harness::ok(git2::Repository::init_bare(root.path().join("source.git")));
    let base = seed_base_commit(&repository);
    let facts = super::harness::facts_of(&repository, base);
    let definition = super::harness::ok(kiln_review_core::projection::admit_definition(
        &super::harness::definition(
            "alpha-write",
            kiln_review_core::projection::ProjectionProfile::Writable,
            &["projects/alpha/**", "shared/**"],
        ),
    ));
    let complete = super::harness::ok(
        super::harness::ok(kiln_review_core::projection::resolve(
            &definition,
            &super::harness::repository_identity(),
            &facts,
        ))
        .require_complete(kiln_review_core::projection::ProjectionOperation::Write),
    );
    let profile = kiln_review_core::projection::materialization::MaterializerProfile {
        schema: kiln_review_core::projection::materialization::MATERIALIZER_PROFILE_SCHEMA.into(),
        kind: kiln_review_core::projection::materialization::MaterializerKind::EagerLocalDirectory,
        materializer: kiln_review_core::projection::ComponentVersion {
            name: "kiln-eager-local".into(),
            version: "1".into(),
        },
        platform: kiln_review_core::projection::TargetProfile::POSIX,
    };
    let plan = super::harness::ok(kiln_review_core::projection::materialization::plan(
        &complete, &profile,
    ));
    let store = super::harness::private(root.path().join("store"));
    let (mut local_auth, auth_profile, current) = super::harness::local_auth_for(&plan);
    let mut auth = crate::worker::source_auth::SourceAuthorization {
        authority: &mut local_auth,
        profile: crate::worker::source_auth::RequestProfile::Static(&auth_profile),
        current: &current,
        now_unix_s: 1,
    };
    super::harness::ok(crate::worker::materialize::prepare_input(
        &store,
        &plan,
        &repository,
        &mut auth,
    ));
    Fixture {
        _root: root,
        repository,
        base,
        facts,
        definition,
        complete,
        plan,
        store,
    }
}

impl Fixture {
    pub(super) fn local_auth(
        &self,
    ) -> (
        kiln_review_core::projection::authority::LocalSourceAuthority,
        kiln_impl_core::authority::AuthorityProfile,
        kiln_review_core::projection::authority::SourceCurrentness,
    ) {
        super::harness::local_auth_for(&self.plan)
    }

    pub(super) fn observe_request(
        &self,
        pin: &kiln_review_core::projection::materialization::WorkspacePin,
    ) -> kiln_review_core::projection::authority::SourceAuthorityRequest {
        kiln_review_core::projection::authority::SourceAuthorityRequest {
            operation: kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
            repository: pin.repository.clone(),
            snapshot: kiln_review_core::projection::authority::SnapshotRule::Exact {
                revision: pin.source.clone(),
            },
            view_binding: pin.manifest.clone(),
            scope: kiln_review_core::projection::authority::OriginScope::Components {
                path: kiln_review_core::projection::authority::PathScope::root(),
            },
            request_digest: *blake3::hash(pin.overlay.as_str().as_bytes()).as_bytes(),
            attempt: Some(kiln_review_core::projection::authority::AttemptFence {
                attempt: pin.attempt.clone(),
                fence: pin.fence,
            }),
        }
    }

    /// A pinned overlay for one attempt at fence 1.
    pub(super) fn overlay(
        &self,
        attempt: &str,
    ) -> (
        kiln_review_core::projection::materialization::WorkspacePin,
        std::path::PathBuf,
    ) {
        let pin = super::harness::ok(self.plan.pin(&super::harness::digest(attempt), 1));
        let (mut local, profile, current) = self.local_auth();
        let mut auth = crate::worker::source_auth::SourceAuthorization {
            authority: &mut local,
            profile: crate::worker::source_auth::RequestProfile::Static(&profile),
            current: &current,
            now_unix_s: 1,
        };
        let overlay = super::harness::ok(crate::worker::materialize::prepare_overlay(
            &self.store,
            &self.plan,
            &pin,
            &mut auth,
        ));
        (pin, overlay)
    }

    pub(super) fn capture(
        &self,
        pin: &kiln_review_core::projection::materialization::WorkspacePin,
        overlay: &std::path::Path,
    ) -> kiln_review_core::projection::writeback::SealedCandidate {
        self.declared(pin, overlay, &[])
    }

    pub(super) fn declared(
        &self,
        pin: &kiln_review_core::projection::materialization::WorkspacePin,
        overlay: &std::path::Path,
        declared: &[kiln_review_core::projection::writeback::Declaration],
    ) -> kiln_review_core::projection::writeback::SealedCandidate {
        let (mut local, profile, current) = self.local_auth();
        let mut auth = crate::worker::source_auth::SourceAuthorization {
            authority: &mut local,
            profile: crate::worker::source_auth::RequestProfile::Static(&profile),
            current: &current,
            now_unix_s: 1,
        };
        let obs_req = self.observe_request(pin);
        let observed = super::harness::ok(super::super::observe(overlay, &obs_req, &mut auth));
        match super::harness::ok(kiln_review_core::projection::writeback::capture(
            &self.definition,
            &self.complete,
            pin,
            &observed,
            declared,
            kiln_review_core::projection::writeback::CurrentAttempt {
                source: &self.facts,
                fence: 1,
            },
        )) {
            kiln_review_core::projection::writeback::Captured::Sealed(candidate) => candidate,
            kiln_review_core::projection::writeback::Captured::Conflict(conflict) => {
                unreachable!("unexpected conflict {conflict:?}")
            }
        }
    }

    pub(super) fn seal_local(
        &self,
        overlay: &std::path::Path,
        candidate: &kiln_review_core::projection::writeback::SealedCandidate,
    ) -> Result<git2::Oid, String> {
        let (mut local, profile, current) = self.local_auth();
        let mut auth = crate::worker::source_auth::SourceAuthorization {
            authority: &mut local,
            profile: crate::worker::source_auth::RequestProfile::Static(&profile),
            current: &current,
            now_unix_s: 1,
        };
        super::super::seal(&self.repository, overlay, &self.facts, candidate, &mut auth)
    }
}
