//! `config/web-worker.ncl` <-> Rust `WorkerProfile` parity gate.
//!
//! The reviewed worker profile is authored in Nickel, exported to JSON once and
//! pinned by the BLAKE3 of those original bytes. These tests make drift between
//! the Nickel contract and the Rust schema fail in CI instead of at 3 a.m. with
//! an opaque "worker profile JSON invalid":
//!
//! * the Nickel export of the reviewed fixture inputs must load through the
//!   production `load_profile` (every required Rust field is emitted),
//! * every field name Rust accepts (read from the types themselves, never from
//!   a hand-kept list) must be declared by the Nickel contract, so a new Rust
//!   field cannot ship unreachable from Nickel,
//! * a Rust profile missing a field must name that field in its error.
//!
//! The export tests need `nickel` on `PATH` (`nix develop` provides it) and skip
//! with a message elsewhere; the field-coverage test never needs it.

use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Resolved from this crate's own manifest directory: `KILN_WORKSPACE_ROOT` is
/// baked by a build script whose cached output can name another worktree when
/// `CARGO_TARGET_DIR` is shared.
fn config_directory() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config")
}

fn nickel_available() -> bool {
    Command::new("nickel")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Export Nickel `source` and return the exact stdout bytes (the bytes an
/// operator would pin) together with their parsed JSON.
fn export(directory: &Path, name: &str, source: &str) -> Result<(Vec<u8>, serde_json::Value), String> {
    let path = directory.join(format!("{name}.ncl"));
    std::fs::write(&path, source).map_err(|error| error.to_string())?;
    let output = Command::new("nickel")
        .args(["export", "--format", "json"])
        .arg(&path)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let value = serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
    Ok((output.stdout, value))
}

/// `make (inputs & { extra })` over the reviewed fixture inputs.
fn export_with(directory: &Path, name: &str, extra: &str) -> Result<(Vec<u8>, serde_json::Value), String> {
    let config = config_directory();
    let source = format!(
        "let make = import \"{}\" in\nlet input = import \"{}\" in\nmake (input & {{ {extra} }})\n",
        config.join("web-worker.ncl").display(),
        config.join("fixtures/web-worker-inputs.ncl").display(),
    );
    export(directory, name, &source)
}

fn load(directory: &Path, bytes: &[u8]) -> Result<kiln_web_service::worker::WorkerProfile, String> {
    let path = directory.join("worker.json");
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    let identity = blake3::hash(bytes).to_hex().to_string();
    kiln_web_service::worker::load_profile(&path, &identity)
}

#[test]
fn nickel_export_of_the_reviewed_inputs_loads_through_the_production_loader() -> TestResult {
    if !nickel_available() {
        eprintln!("nickel not on PATH; skipping Nickel export parity checks");
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let (bytes, exported) = export_with(directory.path(), "positive", "")?;
    let profile = load(directory.path(), &bytes)?;
    assert_eq!(profile.schema, "kiln.web-worker.v2");
    assert_eq!(profile.project_id, "fixture");
    assert_eq!(
        Some(profile.source_repository.as_str()),
        exported.get("source_repository").and_then(serde_json::Value::as_str)
    );
    assert_eq!(profile.source_repository, "a".repeat(64));
    Ok(())
}

#[test]
fn every_optional_rust_declaration_is_expressible_in_nickel_and_round_trips() -> TestResult {
    if !nickel_available() {
        eprintln!("nickel not on PATH; skipping Nickel export parity checks");
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    let extra = r#"
      max_step_concurrency = 8,
      state_dir = "/srv/kiln/state",
      fleet_origin = "https://fleet.example.invalid:7443",
      changed_paths = ["crates/a/src/lib.rs"],
      base_revision = "0123456789abcdef0123456789abcdef01234567",
      build_graph = {
        packages = [{ id = "a", dir = "crates/a" }],
        edges = [],
        roots_touching_all = ["Cargo.lock"],
      },
      mneme_memories = [],
      steps | force = [
        {
          node_id = "build",
          program = "/usr/bin/true",
          argv = [],
          environment = {},
          artifacts = [],
          target_id = "crates/a",
          effect = "build",
          retry_limit = 2,
        },
        {
          node_id = "test",
          program = "/usr/bin/true",
          argv = [],
          environment = {},
          artifacts = [],
          depends_on = ["build"],
          effect = "test",
        },
      ],
    "#;
    let (bytes, _) = export_with(directory.path(), "full", extra)?;
    let profile = load(directory.path(), &bytes)?;
    assert_eq!(profile.max_step_concurrency, Some(8));
    assert_eq!(profile.base_revision.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
    assert_eq!(profile.changed_paths, ["crates/a/src/lib.rs"]);
    assert_eq!(profile.fleet_origin.as_deref(), Some("https://fleet.example.invalid:7443"));
    assert_eq!(profile.state_dir.as_deref(), Some(Path::new("/srv/kiln/state")));
    assert!(profile.build_graph.is_some());
    let steps: Vec<(&str, u8, &[String])> = profile
        .steps
        .iter()
        .map(|step| (step.node_id.as_str(), step.retry_limit, step.depends_on.as_slice()))
        .collect();
    assert_eq!(
        steps,
        [("build", 2, &[][..]), ("test", 0, &["build".to_owned()][..])]
    );
    Ok(())
}

#[test]
fn nickel_contracts_reject_what_rust_would_refuse() -> TestResult {
    if !nickel_available() {
        eprintln!("nickel not on PATH; skipping Nickel export parity checks");
        return Ok(());
    }
    let directory = tempfile::tempdir()?;
    for (name, extra) in [
        ("short-source-repository", r#"source_repository | force = "abc""#),
        ("upper-source-repository", r#"source_repository | force = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA""#),
        ("zero-base-revision", r#"base_revision = "0000000000000000000000000000000000000000""#),
        ("zero-concurrency", "max_step_concurrency = 0"),
        ("excess-concurrency", "max_step_concurrency = 33"),
        ("relative-state-dir", r#"state_dir = "state""#),
        ("plain-http-fleet", r#"fleet_origin = "http://fleet.example.invalid""#),
        ("unknown-field", r#"command_from_request = true"#),
    ] {
        assert!(
            export_with(directory.path(), name, extra).is_err(),
            "{name} must be rejected by the Nickel contract"
        );
    }
    Ok(())
}

#[test]
fn a_profile_missing_a_required_field_names_exactly_that_field() -> TestResult {
    let directory = tempfile::tempdir()?;
    let original: serde_json::Value = serde_json::from_slice(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/web-worker/profile.json"
    )))?;
    load(directory.path(), &serde_json::to_vec_pretty(&original)?)?;
    for field in ["source_repository", "project_id", "work_root", "steps"] {
        let mut value = original.clone();
        value
            .as_object_mut()
            .ok_or("profile must be an object")?
            .remove(field);
        let error = load(directory.path(), &serde_json::to_vec_pretty(&value)?)
            .err()
            .ok_or("a profile without a required field must be refused")?;
        assert!(
            error.contains(&format!("missing field `{field}`")),
            "{field}: {error}"
        );
    }
    let mut value = original.clone();
    value
        .as_object_mut()
        .ok_or("profile must be an object")?
        .insert("command_from_request".into(), true.into());
    let error = load(directory.path(), &serde_json::to_vec_pretty(&value)?)
        .err()
        .ok_or("an unknown field must be refused")?;
    assert!(error.contains("unknown field `command_from_request`"), "{error}");
    let mut value = original;
    *value
        .pointer_mut("/command_timeout_ms")
        .ok_or("fixture lacks command_timeout_ms")? = "slow-secret-value".into();
    let error = load(directory.path(), &serde_json::to_vec_pretty(&value)?)
        .err()
        .ok_or("a mistyped value must be refused")?;
    assert!(error.contains("expected u64"), "{error}");
    assert!(!error.contains("slow-secret-value"), "{error}");
    Ok(())
}

/// The names a `deny_unknown_fields` type accepts, read from serde's own
/// "unknown field, expected one of ..." diagnostic.
fn accepted_fields<T: serde::de::DeserializeOwned>() -> TestResult<Vec<String>> {
    let error = match serde_json::from_value::<T>(serde_json::json!({ "__probe__": 1 })) {
        Ok(_) => return Err("a probe field must be refused".into()),
        Err(error) => error.to_string(),
    };
    let listing = error
        .split_once("expected one of ")
        .ok_or("serde did not list the accepted fields")?
        .1;
    Ok(listing
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect())
}

/// Whether Nickel source declares or emits `name` (`name |`, `name =`).
fn declares(source: &str, name: &str) -> bool {
    let is_identifier = |character: char| character.is_alphanumeric() || character == '_';
    source.match_indices(name).any(|(start, _)| {
        let before = source.get(..start).and_then(|head| head.chars().next_back());
        let after = source.get(start + name.len()..).unwrap_or_default();
        let next = after.trim_start();
        before.is_none_or(|character| !is_identifier(character))
            && after.chars().next().is_none_or(|character| !is_identifier(character))
            && (next.starts_with('|') || next.starts_with('='))
    })
}

#[test]
fn every_field_rust_accepts_is_declared_by_the_nickel_contract() -> TestResult {
    let source = std::fs::read_to_string(config_directory().join("web-worker.ncl"))?;
    let profile_fields = accepted_fields::<kiln_web_service::worker::WorkerProfile>()?;
    let step_fields = accepted_fields::<kiln_web_service::worker::Step>()?;
    assert!(profile_fields.iter().any(|field| field == "source_repository"));
    assert!(step_fields.iter().any(|field| field == "node_id"));
    let missing: Vec<String> = profile_fields
        .iter()
        .map(|field| format!("WorkerProfile.{field}"))
        .zip(&profile_fields)
        .chain(
            step_fields
                .iter()
                .map(|field| format!("Step.{field}"))
                .zip(&step_fields),
        )
        .filter(|(_, field)| !declares(&source, field))
        .map(|(label, _)| label)
        .collect();
    assert!(
        missing.is_empty(),
        "config/web-worker.ncl does not declare Rust fields: {missing:?}"
    );
    Ok(())
}
