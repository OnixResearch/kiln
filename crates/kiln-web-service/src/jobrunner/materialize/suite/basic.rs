// r[verify kiln.source.projection.materialization.scenario.repeat]
#[test]
fn repeated_materialization_is_byte_and_mode_equivalent() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    let other_store = super::harness::private(fixture.root.path().join("other-store"));
    let first = super::harness::ok(super::harness::prep_input(
        &fixture.store,
        &plan,
        &fixture.repository,
    ));
    let second = super::harness::ok(super::harness::prep_input(
        &other_store,
        &plan,
        &fixture.repository,
    ));
    assert_eq!(
        super::harness::snapshot(&first),
        super::harness::snapshot(&second)
    );
    assert_eq!(
        super::harness::snapshot(&first),
        vec![
            (
                "kiln-core/Cargo.toml".to_owned(),
                super::super::fsops::SEALED_FILE,
                super::harness::CARGO.to_vec(),
            ),
            (
                "kiln-core/run.sh".to_owned(),
                super::super::fsops::SEALED_EXECUTABLE,
                super::harness::RUN.to_vec(),
            ),
            (
                "kiln-core/src/lib.rs".to_owned(),
                super::super::fsops::SEALED_FILE,
                super::harness::LIB.to_vec(),
            ),
            (
                "manifests/kiln-core.toml".to_owned(),
                super::super::fsops::SEALED_FILE,
                super::harness::CARGO.to_vec(),
            ),
        ]
    );
    assert!(first.ends_with(plan.input_identity().as_str()));
    // A reused input is verified again and returned unchanged.
    assert_eq!(
        super::harness::ok(super::harness::prep_input(
            &fixture.store,
            &plan,
            &fixture.repository,
        )),
        first
    );
    assert_eq!(
        super::harness::preparing_leftovers(&fixture.store.join(super::super::record::INPUTS)),
        0
    );
    super::harness::release(fixture);
}

fn assert_overlay_resume_and_fence(
    store: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
    attempt_a: &kiln_types::ContentId,
    overlay_a: &std::path::Path,
) {
    // The attempt resumes its own overlay, edits included; a later fence of
    // the same attempt gets a fresh overlay from the unchanged input.
    assert_eq!(
        super::harness::ok(super::harness::prep_overlay(
            store,
            plan,
            &super::harness::derive_pin(plan, attempt_a, 1),
        )),
        overlay_a
    );
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &overlay_a.join("kiln-core/src/lib.rs")
        )),
        b"pub fn edited() {}\n"
    );
    let replacement = super::harness::ok(super::harness::prep_overlay(
        store,
        plan,
        &super::harness::derive_pin(plan, attempt_a, 2),
    ));
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &replacement.join("kiln-core/src/lib.rs")
        )),
        super::harness::LIB
    );
    let mut zero = super::harness::derive_pin(plan, attempt_a, 1);
    zero.fence = 0;
    assert!(super::harness::prep_overlay(store, plan, &zero).is_err());
}

fn assert_writable_overlay_modes(overlay_a: &std::path::Path) {
    let modes: Vec<(String, u32)> = super::harness::snapshot(overlay_a)
        .into_iter()
        .map(|(name, mode, _)| (name, mode))
        .collect();
    assert_eq!(
        modes,
        vec![
            (
                "kiln-core/Cargo.toml".to_owned(),
                super::super::fsops::WRITABLE_FILE
            ),
            (
                "kiln-core/run.sh".to_owned(),
                super::super::fsops::WRITABLE_EXECUTABLE
            ),
            (
                "kiln-core/src/lib.rs".to_owned(),
                super::super::fsops::WRITABLE_FILE
            ),
            (
                "manifests/kiln-core.toml".to_owned(),
                super::super::fsops::WRITABLE_FILE
            ),
        ]
    );
}

// r[verify kiln.source.projection.materialization.scenario.isolated]
#[test]
fn attempt_overlays_share_the_input_but_not_their_writes() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    let input = super::harness::ok(super::harness::prep_input(
        &fixture.store,
        &plan,
        &fixture.repository,
    ));
    let (attempt_a, attempt_b) = (
        super::harness::content("attempt-a"),
        super::harness::content("attempt-b"),
    );
    let overlay_a = super::harness::ok(super::harness::prep_overlay(
        &fixture.store,
        &plan,
        &super::harness::derive_pin(&plan, &attempt_a, 1),
    ));
    let overlay_b = super::harness::ok(super::harness::prep_overlay(
        &fixture.store,
        &plan,
        &super::harness::derive_pin(&plan, &attempt_b, 1),
    ));
    assert_ne!(overlay_a, overlay_b);
    let before = super::harness::snapshot(&input);
    assert_writable_overlay_modes(&overlay_a);
    super::harness::ok(std::fs::write(
        overlay_a.join("kiln-core/src/lib.rs"),
        b"pub fn edited() {}\n",
    ));
    super::harness::ok(std::fs::write(
        overlay_a.join("kiln-core/src/new.rs"),
        b"// new\n",
    ));
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &overlay_b.join("kiln-core/src/lib.rs")
        )),
        super::harness::LIB
    );
    assert!(!overlay_b.join("kiln-core/src/new.rs").exists());
    assert_eq!(super::harness::snapshot(&input), before);
    assert_overlay_resume_and_fence(&fixture.store, &plan, &attempt_a, &overlay_a);
    super::harness::release(fixture);
}

#[test]
fn an_interrupted_preparation_is_never_adopted() {
    let fixture = super::harness::fixture();
    let plan = super::harness::fixture_plan(&fixture);
    let inputs = super::harness::private(fixture.store.join(super::super::record::INPUTS));
    let leftover = inputs.join(format!(
        "{}{}-1-1",
        super::super::record::PREPARING_PREFIX,
        plan.input_identity().as_str()
    ));
    super::harness::ok(std::fs::create_dir_all(leftover.join("kiln-core")));
    super::harness::ok(std::fs::write(
        leftover.join("kiln-core/Cargo.toml"),
        b"partial",
    ));
    let input = super::harness::ok(super::harness::prep_input(
        &fixture.store,
        &plan,
        &fixture.repository,
    ));
    assert_eq!(super::harness::snapshot(&input).len(), plan.entries().len());
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &input.join("kiln-core/Cargo.toml")
        )),
        super::harness::CARGO
    );
    assert_eq!(
        super::harness::ok(super::super::fsops::read_file(
            &leftover.join("kiln-core/Cargo.toml")
        )),
        b"partial"
    );
    super::harness::release(fixture);
}
