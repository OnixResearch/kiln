//! Tests for `.cairn/claim-units.ncl` parsing and claim-unit fallback resolution.

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SAMPLE_NICKEL_MANIFEST: &str = r#"
# Kiln narrow claim-unit manifest (schema v1).
{
  schema_version = 1,
  units = [
    "crates/*",
    "checks/*",
    "runtime/*",
    "docs",
    "scripts",
    ".cairn/changes/*",
  ],
  generated = [
    "Cargo.lock",
    "flake.lock",
    "*.generated.toml",
    "*.generated.json",
  ],
  shared_append = [
    "Cargo.toml",
    "flake.nix",
    "crates/*/src/lib.rs",
  ],
} | {
  schema_version | std.contract.from_predicate (fun value => value == 1),
  units | Array String,
  generated | Array String,
  shared_append | Array String,
}
"#;

#[test]
fn parses_nickel_manifest_with_comments_and_contracts() {
    let manifest = super::super::super::guard::units::parse_nickel_manifest(SAMPLE_NICKEL_MANIFEST);
    assert_eq!(
        manifest.units,
        vec![
            "crates/*",
            "checks/*",
            "runtime/*",
            "docs",
            "scripts",
            ".cairn/changes/*",
        ]
    );
    assert_eq!(
        manifest.generated,
        vec![
            "Cargo.lock",
            "flake.lock",
            "*.generated.toml",
            "*.generated.json",
        ]
    );
    assert_eq!(
        manifest.shared_append,
        vec!["Cargo.toml", "flake.nix", "crates/*/src/lib.rs"]
    );
}

#[test]
fn resolves_exempt_generated_shared_append_and_declared_scopes() {
    let manifest = super::super::super::guard::units::parse_nickel_manifest(SAMPLE_NICKEL_MANIFEST);
    let resolve =
        |path: &str| super::super::super::guard::units::resolve_from_manifest(&manifest, path);

    assert_eq!(
        resolve("Cargo.lock"),
        Some(super::super::super::guard::units::UnitResolution::ExemptGenerated)
    );
    assert_eq!(
        resolve("crates/kiln-fleet/api.generated.toml"),
        Some(super::super::super::guard::units::UnitResolution::ExemptGenerated)
    );
    assert_eq!(
        resolve("Cargo.toml"),
        Some(super::super::super::guard::units::UnitResolution::ExemptSharedAppend)
    );
    assert_eq!(
        resolve("crates/kiln-fleet/src/lib.rs"),
        Some(super::super::super::guard::units::UnitResolution::ExemptSharedAppend)
    );
    assert_eq!(
        resolve("crates/kiln-fleet/src/service/cmd/mod.rs"),
        Some(super::super::super::guard::units::UnitResolution::Unit(
            "crates/kiln-fleet".to_owned()
        ))
    );
    assert_eq!(
        resolve(".cairn/changes/narrow-claims/tasks.md"),
        Some(super::super::super::guard::units::UnitResolution::Unit(
            ".cairn/changes/narrow-claims".to_owned()
        ))
    );
    assert_eq!(
        resolve("docs/architecture/claims.md"),
        Some(super::super::super::guard::units::UnitResolution::Unit(
            "docs".to_owned()
        ))
    );
    assert_eq!(resolve("unmatched/nested/file.txt"), None);
}

#[test]
fn resolves_unit_fallback_to_ancestor_markers_and_top_level_dir() -> TestResult {
    let dir = tempfile::tempdir()?;
    let rust_pkg = dir.path().join("services/worker/src");
    std::fs::create_dir_all(&rust_pkg)?;
    std::fs::write(dir.path().join("services/worker/Cargo.toml"), "[package]\n")?;

    let nix_pkg = dir.path().join("modules/swarm/sub");
    std::fs::create_dir_all(&nix_pkg)?;
    std::fs::write(dir.path().join("modules/swarm/default.nix"), "{}\n")?;

    let plain_dir = dir.path().join("misc/deep/nested");
    std::fs::create_dir_all(&plain_dir)?;

    assert_eq!(
        super::super::super::guard::units::resolve_unit(dir.path(), "services/worker/src/main.rs"),
        super::super::super::guard::units::UnitResolution::Unit("services/worker".to_owned())
    );
    assert_eq!(
        super::super::super::guard::units::resolve_unit(dir.path(), "modules/swarm/sub/hook.sh"),
        super::super::super::guard::units::UnitResolution::Unit("modules/swarm".to_owned())
    );
    assert_eq!(
        super::super::super::guard::units::resolve_unit(dir.path(), "misc/deep/nested/file.txt"),
        super::super::super::guard::units::UnitResolution::Unit("misc".to_owned())
    );
    assert_eq!(
        super::super::super::guard::units::resolve_unit(dir.path(), "README.md"),
        super::super::super::guard::units::UnitResolution::Unit("README.md".to_owned())
    );
    Ok(())
}
