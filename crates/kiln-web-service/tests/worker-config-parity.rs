//! `config/web-worker.ncl` <-> Rust `WorkerProfile` parity gate.
//!
//! The reviewed worker profile is authored in Nickel, exported to JSON once and
//! pinned by the BLAKE3 of those original bytes. These tests make drift between
//! the Nickel contract and the Rust schema fail in CI instead of at 3 a.m. with
//! an opaque "worker profile JSON invalid":
//!
//! * the Nickel export of the reviewed fixture inputs must load through the
//!   production `load_profile` (every required Rust field is emitted),
//! * the exact field set Rust accepts (read from the types themselves, never
//!   from a hand-kept list) must equal the field set `config/web-worker.ncl`
//!   declares, record by record (`WorkerProfile` and `Step`), in both
//!   directions: a field present on only one side fails with the exact diff,
//! * a Rust profile missing a field must name that field in its error.
//!
//! The export tests need `nickel` on `PATH` (`nix develop` provides it) and skip
//! with a message elsewhere; the field-coverage test never needs it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Resolved from this crate's own manifest directory (test-only; never baked
/// into production binaries via a build script).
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
fn export(
    directory: &Path,
    name: &str,
    source: &str,
) -> Result<(Vec<u8>, serde_json::Value), String> {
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
fn export_with(
    directory: &Path,
    name: &str,
    extra: &str,
) -> Result<(Vec<u8>, serde_json::Value), String> {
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
        exported
            .get("source_repository")
            .and_then(serde_json::Value::as_str)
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
    assert_eq!(
        profile.base_revision.as_deref(),
        Some("0123456789abcdef0123456789abcdef01234567")
    );
    assert_eq!(profile.changed_paths, ["crates/a/src/lib.rs"]);
    assert_eq!(
        profile.fleet_origin.as_deref(),
        Some("https://fleet.example.invalid:7443")
    );
    assert_eq!(
        profile.state_dir.as_deref(),
        Some(Path::new("/srv/kiln/state"))
    );
    assert!(profile.build_graph.is_some());
    let steps: Vec<(&str, u8, &[String])> = profile
        .steps
        .iter()
        .map(|step| {
            (
                step.node_id.as_str(),
                step.retry_limit,
                step.depends_on.as_slice(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            ("build", 2, &[][..]),
            ("test", 0, &["build".to_owned()][..])
        ]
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
        (
            "short-source-repository",
            r#"source_repository | force = "abc""#,
        ),
        (
            "upper-source-repository",
            r#"source_repository | force = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA""#,
        ),
        (
            "zero-base-revision",
            r#"base_revision = "0000000000000000000000000000000000000000""#,
        ),
        ("zero-concurrency", "max_step_concurrency = 0"),
        ("excess-concurrency", "max_step_concurrency = 33"),
        ("relative-state-dir", r#"state_dir = "state""#),
        (
            "plain-http-fleet",
            r#"fleet_origin = "http://fleet.example.invalid""#,
        ),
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
    assert!(
        error.contains("unknown field `command_from_request`"),
        "{error}"
    );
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

/// Identifier characters of a Nickel field name.
fn is_identifier(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The top-level field names of the Nickel record literal whose `{` is at byte
/// `open` of `source`. Comments and string literals are skipped; nested
/// records, arrays and parentheses are not descended into, so only the
/// record's own `name | contract`, `name = value` and `name` declarations
/// count.
fn record_fields(source: &str, open: usize) -> Result<BTreeSet<String>, String> {
    let body = source.get(open..).ok_or("record start out of range")?;
    let mut fields = BTreeSet::new();
    let mut depth = 0usize;
    let mut is_expecting_field = false;
    let mut characters = body.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '#' => {
                for next in characters.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut is_escaped = false;
                for next in characters.by_ref() {
                    if is_escaped {
                        is_escaped = false;
                    } else if next == '\\' {
                        is_escaped = true;
                    } else if next == '"' {
                        break;
                    }
                }
            }
            '{' | '(' | '[' => {
                depth += 1;
                if depth == 1 {
                    is_expecting_field = true;
                }
            }
            '}' | ')' | ']' => {
                depth = depth.checked_sub(1).ok_or("unbalanced record")?;
                if depth == 0 {
                    return Ok(fields);
                }
            }
            ',' if depth == 1 => is_expecting_field = true,
            first if depth == 1 && is_expecting_field && is_identifier(first) => {
                let mut name = String::from(first);
                while let Some(next) = characters.next_if(|next| is_identifier(*next)) {
                    name.push(next);
                }
                fields.insert(name);
                is_expecting_field = false;
            }
            _ => {}
        }
    }
    Err("unterminated record".to_owned())
}

/// The byte offset of the `{` that opens the record introduced by `anchor`
/// (`let Step = {`, ...): the first `{` at or after the end of `anchor`.
fn record_after(source: &str, anchor: &str) -> Result<usize, String> {
    let start = source
        .find(anchor)
        .ok_or_else(|| format!("config/web-worker.ncl has no `{anchor}`"))?
        + anchor.len();
    source
        .get(start..)
        .and_then(|rest| rest.find('{'))
        .map(|offset| start + offset)
        .ok_or_else(|| format!("no record follows `{anchor}`"))
}

/// The `WorkerProfile` fields the Nickel contract emits: the literal record
/// the exported function returns plus every `if std.record.has_field "x"
/// settings then { x = ... }` addition. Optional fields are only ever visible
/// through those additions, so both are read.
fn emitted_profile_fields(source: &str) -> Result<BTreeSet<String>, String> {
    let schema = source
        .find("schema = \"")
        .ok_or("the exported record declares no `schema`")?;
    let open = source
        .get(..schema)
        .and_then(|head| head.rfind('{'))
        .ok_or("the exported record has no opening brace")?;
    let mut fields = record_fields(source, open)?;
    for (position, marker) in source.match_indices("has_field \"") {
        let rest = source.get(position + marker.len()..).unwrap_or_default();
        let (name, rest) = rest.split_once('"').ok_or("unterminated has_field name")?;
        let Some(rest) = rest.trim_start().strip_prefix("settings then {") else {
            continue;
        };
        if !rest.trim_start().starts_with(&format!("{name} =")) {
            return Err(format!("the `{name}` guard emits a different field"));
        }
        fields.insert(name.to_owned());
    }
    Ok(fields)
}

/// Exact differences between the Rust and Nickel field sets of `record`;
/// empty when they are identical.
fn parity_diff(record: &str, rust: &BTreeSet<String>, nickel: &BTreeSet<String>) -> String {
    let list = |difference: Vec<&String>| {
        difference
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let missing = list(rust.difference(nickel).collect());
    let extra = list(nickel.difference(rust).collect());
    let mut diff = String::new();
    if !missing.is_empty() {
        diff.push_str(&format!(
            "{record}: accepted by Rust but missing from config/web-worker.ncl: [{missing}]\n"
        ));
    }
    if !extra.is_empty() {
        diff.push_str(&format!(
            "{record}: declared by config/web-worker.ncl but not accepted by Rust: [{extra}]\n"
        ));
    }
    diff
}

fn rust_fields<T: serde::de::DeserializeOwned>() -> TestResult<BTreeSet<String>> {
    Ok(accepted_fields::<T>()?.into_iter().collect())
}

fn worker_source() -> TestResult<String> {
    Ok(std::fs::read_to_string(
        config_directory().join("web-worker.ncl"),
    )?)
}

#[test]
fn worker_profile_fields_equal_the_nickel_exported_record_in_both_directions() -> TestResult {
    let source = worker_source()?;
    let rust = rust_fields::<kiln_web_service::worker::WorkerProfile>()?;
    assert!(rust.contains("source_repository"));
    let nickel = emitted_profile_fields(&source)?;
    let diff = parity_diff("WorkerProfile", &rust, &nickel);
    assert!(diff.is_empty(), "\n{diff}");
    Ok(())
}

/// What an operator may write must be exactly what is exported, plus the
/// constant `schema` tag the contract stamps itself.
#[test]
fn worker_profile_input_contract_equals_the_exported_record_less_the_schema_tag() -> TestResult {
    let source = worker_source()?;
    let mut rust = rust_fields::<kiln_web_service::worker::WorkerProfile>()?;
    assert!(rust.remove("schema"));
    let open = record_after(&source, "let settings =")?;
    let input = record_fields(&source, open)?;
    let diff = parity_diff("WorkerProfile input contract", &rust, &input);
    assert!(diff.is_empty(), "\n{diff}");
    Ok(())
}

#[test]
fn step_fields_equal_the_nickel_step_record_in_both_directions() -> TestResult {
    let source = worker_source()?;
    let rust = rust_fields::<kiln_web_service::worker::Step>()?;
    assert!(rust.contains("node_id"));
    let nickel = record_fields(&source, record_after(&source, "let Step =")?)?;
    let diff = parity_diff("Step", &rust, &nickel);
    assert!(diff.is_empty(), "\n{diff}");
    Ok(())
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn a_field_added_or_removed_on_either_side_fails_with_the_exact_diff() -> TestResult {
    let source = "let R = { a | String, # { ignored, b | Number\n  \
                  c\n    | { nested | String, deeper = \"{x}, y\" }\n    | optional,\n  d = [1, 2], }\nin R";
    let nickel = record_fields(source, record_after(source, "let R =")?)?;
    assert_eq!(nickel, set(&["a", "c", "d"]));
    assert!(parity_diff("R", &nickel, &nickel).is_empty());
    let added_in_rust = parity_diff("R", &set(&["a", "c", "d", "e"]), &nickel);
    assert_eq!(
        added_in_rust,
        "R: accepted by Rust but missing from config/web-worker.ncl: [e]\n"
    );
    let added_in_nickel = parity_diff("R", &set(&["a", "c"]), &nickel);
    assert_eq!(
        added_in_nickel,
        "R: declared by config/web-worker.ncl but not accepted by Rust: [d]\n"
    );
    Ok(())
}
