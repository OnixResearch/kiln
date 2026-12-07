fn assert_missing_and_corrupt_refused(fixture: &super::harness::Fixture) {
    let inputs = fixture.store.join(super::super::record::INPUTS);
    // A missing object publishes nothing and leaves no preparing directory.
    let [cargo, _, _] = fixture.oids;
    let absent = super::harness::ok(git2::Oid::from_str(
        "0123456789abcdef0123456789abcdef01234567",
    ));
    let missing = super::harness::build_plan(&[
        (
            "crates/kiln-core/Cargo.toml",
            cargo,
            kiln_review_core::projection::EntryKind::File,
        ),
        (
            "crates/kiln-core/src/lib.rs",
            absent,
            kiln_review_core::projection::EntryKind::File,
        ),
    ]);
    assert!(super::harness::prep_input(&fixture.store, &missing, &fixture.repository).is_err());
    assert!(!inputs.join(missing.input_identity().as_str()).exists());
    assert!(
        !inputs
            .join(format!("{}.json", missing.input_identity().as_str()))
            .exists()
    );
    assert_eq!(super::harness::preparing_leftovers(&inputs), 0);

    // A corrupt loose object is refused.
    let damaged = super::harness::ok(fixture.repository.blob(b"bytes that will be damaged\n"));
    let hex = damaged.to_string();
    let (fanout, rest) = hex.split_at_checked(2).unwrap_or_else(|| unreachable!());
    let object = fixture
        .root
        .path()
        .join("source.git/objects")
        .join(fanout)
        .join(rest);
    super::harness::set_mode(&object, 0o644);
    super::harness::ok(std::fs::write(&object, b"not a zlib object"));
    let reopened = super::harness::ok(git2::Repository::open_bare(
        fixture.root.path().join("source.git"),
    ));
    let corrupt = super::harness::build_plan(&[
        (
            "crates/kiln-core/Cargo.toml",
            cargo,
            kiln_review_core::projection::EntryKind::File,
        ),
        (
            "crates/kiln-core/src/lib.rs",
            damaged,
            kiln_review_core::projection::EntryKind::File,
        ),
    ]);
    assert!(super::harness::prep_input(&fixture.store, &corrupt, &reopened).is_err());
    assert!(!inputs.join(corrupt.input_identity().as_str()).exists());
}

fn assert_damaged_and_truncated_refused(
    fixture: &super::harness::Fixture,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) {
    // A published input damaged afterwards is not reused.
    let input = super::harness::ok(super::harness::prep_input(
        &fixture.store,
        plan,
        &fixture.repository,
    ));
    let file = input.join("kiln-core/src/lib.rs");
    super::harness::set_mode(&file, 0o644);
    super::harness::ok(std::fs::write(&file, b"pub fn tampered() {}\n"));
    super::harness::set_mode(&file, super::super::fsops::SEALED_FILE);
    assert!(super::harness::prep_input(&fixture.store, plan, &fixture.repository).is_err());

    // A truncated file is refused the same way.
    let other_store = super::harness::private(fixture.root.path().join("truncated-store"));
    let truncated = super::harness::ok(super::harness::prep_input(
        &other_store,
        plan,
        &fixture.repository,
    ));
    let file = truncated.join("kiln-core/Cargo.toml");
    super::harness::set_mode(&file, 0o644);
    let (head, _) = super::harness::CARGO
        .split_at_checked(4)
        .unwrap_or_else(|| unreachable!());
    super::harness::ok(std::fs::write(&file, head));
    super::harness::set_mode(&file, super::super::fsops::SEALED_FILE);
    assert!(super::harness::prep_input(&other_store, plan, &fixture.repository).is_err());
}

fn assert_unbound_directories_refused(
    fixture: &super::harness::Fixture,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) {
    // A directory without its binding is neither reused nor overwritten.
    let unbound_store = super::harness::private(fixture.root.path().join("unbound-store"));
    let unbound = unbound_store
        .join(super::super::record::INPUTS)
        .join(plan.input_identity().as_str());
    super::harness::ok(std::fs::create_dir_all(&unbound));
    super::harness::set_mode(
        &unbound_store.join(super::super::record::INPUTS),
        super::super::record::PRIVATE_DIRECTORY,
    );
    super::harness::ok(std::fs::write(unbound.join("operator-note"), b"keep"));
    assert!(super::harness::prep_input(&unbound_store, plan, &fixture.repository).is_err());
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &unbound.join("operator-note")
        )),
        b"keep"
    );
    let attempt = super::harness::content("attempt");
    assert!(
        super::harness::prep_overlay(
            &unbound_store,
            plan,
            &super::harness::derive_pin(plan, &attempt, 1),
        )
        .is_err()
    );

    // An overlay directory without its binding is refused and kept.
    let identity = super::harness::ok(plan.overlay_identity(&attempt, 3));
    let overlays = super::harness::private(fixture.store.join(super::super::record::OVERLAYS));
    let stray = overlays.join(identity.as_str());
    super::harness::ok(std::fs::create_dir(&stray));
    assert!(
        super::harness::prep_overlay(
            &fixture.store,
            plan,
            &super::harness::derive_pin(plan, &attempt, 3),
        )
        .is_err()
    );
    assert!(stray.exists());
}

// r[verify kiln.source.projection.materialization.scenario.refused]
#[test]
fn missing_corrupt_damaged_and_unbound_state_is_never_admitted() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    assert_missing_and_corrupt_refused(&fixture);
    assert_damaged_and_truncated_refused(&fixture, &plan);
    assert_unbound_directories_refused(&fixture, &plan);
    super::harness::release(fixture);
}

// r[verify kiln.source.projection.materialization.scenario.pinned]
#[test]
fn an_overlay_is_prepared_and_resumed_only_for_its_exact_pin() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    super::harness::ok(super::harness::prep_input(
        &fixture.store,
        &plan,
        &fixture.repository,
    ));
    let attempt = super::harness::content("attempt");
    let exact = super::harness::derive_pin(&plan, &attempt, 1);
    let overlay = super::harness::ok(super::harness::prep_overlay(&fixture.store, &plan, &exact));
    let binding_path = fixture
        .store
        .join(super::super::record::OVERLAYS)
        .join(format!("{}.json", exact.overlay.as_str()));
    let binding = super::harness::ok(super::super::record::read_binding(&binding_path))
        .unwrap_or_else(|| unreachable!());
    assert_eq!(binding.overlay.as_ref(), Some(&exact));

    // A pin naming another source, definition, manifest or profile than the
    // plan is refused, even though its overlay generation is consistent.
    type Mutation = fn(&mut kiln_review_core::projection::materialization::WorkspacePin);
    let changes: [Mutation; 4] = [
        |pin| pin.source = super::harness::external("git", "commit", &"c".repeat(40)),
        |pin| pin.definition = super::harness::content("other-definition"),
        |pin| pin.manifest = super::harness::content("other-manifest"),
        |pin| pin.profile = super::harness::content("other-profile"),
    ];
    for change in changes {
        let mut forged = exact.clone();
        change(&mut forged);
        assert_eq!(forged.validate(), Ok(()));
        assert!(super::harness::prep_overlay(&fixture.store, &plan, &forged).is_err());
    }

    // A retained overlay whose binding records another pin, or a version 1
    // binding without one, is neither resumed nor overwritten.
    let mut recorded = binding;
    if let Some(retained) = recorded.overlay.as_mut() {
        retained.definition = super::harness::content("other-definition");
    }
    let v1 = serde_json::json!({
        "schema": "kiln.materialization.binding.v1",
        "manifest": plan.manifest(),
        "input": plan.input_identity(),
        "overlay": {"identity": exact.overlay, "attempt": attempt, "fence": 1}
    });
    for retained in [
        super::harness::ok(serde_json::to_vec(&recorded)),
        v1.to_string().into_bytes(),
    ] {
        super::harness::ok(std::fs::remove_file(&binding_path));
        super::harness::ok(std::fs::write(&binding_path, retained));
        assert!(super::harness::prep_overlay(&fixture.store, &plan, &exact).is_err());
        assert!(overlay.join("kiln-core/Cargo.toml").exists());
    }
    super::harness::release(fixture);
}
