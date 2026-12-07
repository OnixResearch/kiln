fn assert_beta_view_sees_edit(
    fixture: &super::env::Fixture,
    sealed: git2::Oid,
    edited: &[u8],
    other_overlay: &std::path::Path,
) {
    let refreshed = super::harness::facts_of(&fixture.repository, sealed);
    let beta = super::harness::ok(kiln_review_core::projection::admit_definition(
        &super::harness::definition(
            "beta-read",
            kiln_review_core::projection::ProjectionProfile::Runnable,
            &["projects/beta/**", "shared/**"],
        ),
    ));
    let beta = super::harness::ok(kiln_review_core::projection::resolve(
        &beta,
        &super::harness::repository_identity(),
        &refreshed,
    ));
    let shared = beta
        .manifest()
        .entries
        .iter()
        .find(|entry| entry.destination == "shared/proto/lib.rs")
        .map(|entry| entry.origin.clone());
    let expected_oid =
        super::harness::ok(git2::Oid::hash_object(git2::ObjectType::Blob, edited)).to_string();
    assert!(matches!(
        shared,
        Some(kiln_review_core::projection::EntryOrigin::Native { object, .. })
            if object.native_id.as_str() == expected_oid
    ));
    // ...while another attempt's pinned overlay keeps the old one.
    assert_eq!(
        super::harness::ok(std::fs::read(other_overlay.join("shared/proto/lib.rs"))),
        b"pub const VERSION: u32 = 1;\n"
    );
}

// r[verify kiln.source.projection.writeback.scenario.round_trip]
#[test]
fn a_shared_edit_round_trips_into_one_source_update() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-one");
    let (_, other) = fixture.overlay("attempt-two");
    let edited = b"pub const VERSION: u32 = 2;\n";
    for alias in ["shared/proto/lib.rs", "vendor/shared/proto/lib.rs"] {
        super::harness::ok(std::fs::write(overlay.join(alias), edited));
    }
    super::harness::ok(std::fs::write(
        overlay.join("projects/alpha/src/new.rs"),
        b"pub fn new() {}\n",
    ));
    super::harness::ok(std::fs::remove_file(
        overlay.join("projects/alpha/Cargo.toml"),
    ));
    let candidate = fixture.capture(&pin, &overlay);
    let paths: Vec<&str> = candidate
        .operations()
        .iter()
        .map(kiln_review_core::projection::writeback::SourceOperation::path)
        .collect();
    assert_eq!(
        paths,
        [
            "projects/alpha/Cargo.toml",
            "projects/alpha/src/new.rs",
            "shared/proto/lib.rs"
        ]
    );
    let sealed = super::harness::ok(fixture.seal_local(&overlay, &candidate));
    let commit = super::harness::ok(fixture.repository.find_commit(sealed));
    assert_eq!(commit.parent_ids().collect::<Vec<_>>(), [fixture.base]);
    // No reference moved.
    assert!(
        super::harness::ok(fixture.repository.references())
            .next()
            .is_none()
    );

    let before = super::harness::tree_of(&fixture.repository, fixture.base);
    let after = super::harness::tree_of(&fixture.repository, sealed);
    for (path, entry) in &before {
        if !paths.contains(&path.as_str()) {
            assert_eq!(after.get(path), Some(entry), "{path} changed");
        }
    }
    assert!(!after.contains_key("projects/alpha/Cargo.toml"));
    assert_eq!(
        after.get("shared/proto/lib.rs").map(|(oid, _)| *oid),
        Some(super::harness::ok(git2::Oid::hash_object(
            git2::ObjectType::Blob,
            edited
        )))
    );
    assert!(after.contains_key("projects/alpha/src/new.rs"));
    assert_eq!(after.len(), before.len());
    assert_beta_view_sees_edit(&fixture, sealed, edited, &other);
}

// r[verify kiln.source.projection.writeback.scenario.sealed]
#[test]
fn a_sealed_candidate_is_immutable() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-one");
    for alias in ["shared/proto/lib.rs", "vendor/shared/proto/lib.rs"] {
        super::harness::ok(std::fs::write(
            overlay.join(alias),
            b"pub const VERSION: u32 = 2;\n",
        ));
    }
    let first = fixture.capture(&pin, &overlay);
    let sealed = super::harness::ok(fixture.seal_local(&overlay, &first));
    let sealed_tree = super::harness::ok(fixture.repository.find_commit(sealed)).tree_id();

    for alias in ["shared/proto/lib.rs", "vendor/shared/proto/lib.rs"] {
        super::harness::ok(std::fs::write(
            overlay.join(alias),
            b"pub const VERSION: u32 = 3;\n",
        ));
    }
    let error = match fixture.seal_local(&overlay, &first) {
        Ok(oid) => unreachable!("unexpected seal: {oid}"),
        Err(error) => error,
    };
    assert!(error.contains("changed after capture"), "{error}");
    let second = fixture.capture(&pin, &overlay);
    assert_ne!(second.identity(), first.identity());
    assert_eq!(
        super::harness::ok(fixture.repository.find_commit(sealed)).tree_id(),
        sealed_tree
    );
}

// r[verify kiln.source.projection.writeback.structural]
#[test]
fn declared_renames_and_forks_seal_exactly_their_paths() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-one");
    let lib = overlay.join("projects/alpha/src/lib.rs");
    let bytes = super::harness::ok(std::fs::read(&lib));
    super::harness::ok(std::fs::copy(
        &lib,
        overlay.join("projects/alpha/src/copy.rs"),
    ));
    super::harness::ok(std::fs::rename(
        overlay.join("projects/alpha/LICENSE"),
        overlay.join("projects/alpha/src/LICENSE"),
    ));
    let candidate = fixture.declared(
        &pin,
        &overlay,
        &[
            kiln_review_core::projection::writeback::Declaration::Fork {
                from: "projects/alpha/src/lib.rs".into(),
                to: "projects/alpha/src/copy.rs".into(),
            },
            kiln_review_core::projection::writeback::Declaration::Rename {
                from: "projects/alpha/LICENSE".into(),
                to: "projects/alpha/src/LICENSE".into(),
            },
        ],
    );
    let labels: Vec<&str> = candidate
        .operations()
        .iter()
        .map(|operation| match operation {
            kiln_review_core::projection::writeback::SourceOperation::Rename { .. } => "rename",
            kiln_review_core::projection::writeback::SourceOperation::Fork { .. } => "fork",
            _ => "other",
        })
        .collect();
    assert_eq!(labels, ["rename", "fork"]);
    let sealed = super::harness::ok(fixture.seal_local(&overlay, &candidate));
    let before = super::harness::tree_of(&fixture.repository, fixture.base);
    let after = super::harness::tree_of(&fixture.repository, sealed);
    assert!(!after.contains_key("projects/alpha/LICENSE"));
    assert_eq!(
        after.get("projects/alpha/src/LICENSE"),
        before.get("projects/alpha/LICENSE")
    );
    assert_eq!(
        after.get("projects/alpha/src/copy.rs").map(|(oid, _)| *oid),
        Some(super::harness::ok(git2::Oid::hash_object(
            git2::ObjectType::Blob,
            &bytes
        )))
    );
    assert_eq!(after.len(), before.len() + 1);
    // Changed bytes after capture are refused, as for edits.
    super::harness::ok(std::fs::write(
        overlay.join("projects/alpha/src/copy.rs"),
        b"changed\n",
    ));
    assert!(fixture.seal_local(&overlay, &candidate).is_err());
}

#[test]
fn observation_reports_kinds_and_links_for_capture_to_refuse() {
    let fixture = super::env::fixture();
    let (pin, overlay) = fixture.overlay("attempt-one");
    let (mut local, profile, current) = fixture.local_auth();
    let mut auth = crate::worker::source_auth::SourceAuthorization {
        authority: &mut local,
        profile: crate::worker::source_auth::RequestProfile::Static(&profile),
        current: &current,
        now_unix_s: 1,
    };
    let obs_req = fixture.observe_request(&pin);
    let observed = super::harness::ok(super::super::observe(&overlay, &obs_req, &mut auth));
    let run = observed
        .iter()
        .find(|file| file.destination == super::harness::RUN.0)
        .map(|file| file.kind);
    assert_eq!(run, Some(kiln_review_core::projection::EntryKind::Executable));
    super::harness::ok(std::os::unix::fs::symlink(
        "lib.rs",
        overlay.join("projects/alpha/src/link.rs"),
    ));
    let observed_with_link =
        super::harness::ok(super::super::observe(&overlay, &obs_req, &mut auth));
    let refused = kiln_review_core::projection::writeback::capture(
        &fixture.definition,
        &fixture.complete,
        &pin,
        &observed_with_link,
        &[],
        kiln_review_core::projection::writeback::CurrentAttempt {
            source: &fixture.facts,
            fence: 1,
        },
    );
    let diagnostics = match refused {
        Ok(captured) => unreachable!("expected refusal, got {captured:?}"),
        Err(diagnostics) => diagnostics,
    };
    let codes: Vec<String> = diagnostics
        .into_iter()
        .map(|diagnostic| diagnostic.code)
        .collect();
    assert_eq!(codes, ["unsupported_entry"]);
}
