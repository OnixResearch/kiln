//! Architectural crate-graph conformance suite (`cargo metadata` DAG & boundary enforcement).
//!
//! Verifies:
//! - Acyclicity across workspace normal/build dependencies.
//! - Zero provider/adapter/storage dependencies reachable from pure core crates
//!   (`onix-kiln-core`, `kiln-types`, `kiln-ui-core`, and future split domain crates).
//! - Zero async runtime dependencies (`tokio`, `hyper`, `hyper-util`) reachable
//!   from synchronous core crates.
//! - Zero forbidden cross-domain edges across the planned `kiln-core` domain split.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_conformance::{
    BoundaryRules, DagViolation, default_workspace_boundary_rules,
    parse_cargo_metadata_no_deps_edges, parse_cargo_metadata_resolved_edges,
    validate_workspace_dag,
};

fn workspace_manifest_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml")
}

fn run_cargo_metadata(args: &[&str]) -> Result<String, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let manifest_path = workspace_manifest_path();
    let output = Command::new(&cargo)
        .args(args)
        .arg("--manifest-path")
        .arg(&manifest_path)
        .output()
        .map_err(|err| format!("failed to execute cargo metadata: {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "cargo metadata {:?} exited with {}: {}",
            args, output.status, stderr
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("cargo metadata output was not valid UTF-8: {err}"))
}

fn edge_map(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    let mut edges = BTreeMap::new();
    for (src, targets) in entries {
        edges.insert(
            (*src).to_string(),
            targets.iter().map(|target| (*target).to_string()).collect(),
        );
    }
    edges
}

// r[verify kiln.arch.core_split.dag]
// r[verify kiln.arch.core_split.zero_providers]
// r[verify kiln.transport.async.core_sync]
#[test]
fn live_workspace_no_deps_dag_satisfies_architecture_boundaries() -> Result<(), String> {
    let json = run_cargo_metadata(&["metadata", "--no-deps", "--format-version", "1"])?;
    let edges = parse_cargo_metadata_no_deps_edges(&json)?;

    for required in [
        "onix-kiln-core",
        "kiln-types",
        "kiln-ci-core",
        "kiln-review-core",
        "kiln-impl-core",
        "kiln-fleet-core",
        "kiln-ui-core",
    ] {
        if !edges.contains_key(required) {
            return Err(format!(
                "expected workspace crate `{required}` in cargo metadata --no-deps graph"
            ));
        }
    }

    let rules = default_workspace_boundary_rules();
    validate_workspace_dag(&edges, &rules)
        .map_err(|violations| format!("workspace --no-deps DAG violations: {violations:?}"))
}

// r[verify kiln.arch.core_split.dag]
// r[verify kiln.arch.core_split.zero_providers]
// r[verify kiln.transport.async.core_sync]
#[test]
fn live_workspace_resolved_dag_has_no_forbidden_providers_or_async_runtime() -> Result<(), String> {
    let json = run_cargo_metadata(&["metadata", "--locked", "--format-version", "1", "--offline"])?;
    let edges = parse_cargo_metadata_resolved_edges(&json)?;

    for required in [
        "onix-kiln-core",
        "kiln-types",
        "kiln-ci-core",
        "kiln-review-core",
        "kiln-impl-core",
        "kiln-fleet-core",
        "kiln-ui-core",
    ] {
        if !edges.contains_key(required) {
            return Err(format!(
                "expected workspace crate `{required}` in resolved cargo metadata graph"
            ));
        }
    }

    let rules = default_workspace_boundary_rules();
    validate_workspace_dag(&edges, &rules)
        .map_err(|violations| format!("workspace resolved DAG violations: {violations:?}"))
}

// r[verify kiln.arch.core_split.dag]
#[test]
fn valid_split_domain_dag_passes_boundary_rules() -> Result<(), String> {
    let edges = edge_map(&[
        ("kiln-types", &["serde"]),
        ("kiln-ci-core", &["kiln-types", "blake3", "serde"]),
        (
            "kiln-review-core",
            &["kiln-types", "kiln-ci-core", "blake3"],
        ),
        ("kiln-impl-core", &["kiln-types", "kiln-ci-core", "blake3"]),
        (
            "kiln-fleet-core",
            &["kiln-types", "kiln-impl-core", "blake3"],
        ),
        (
            "onix-kiln-core",
            &[
                "kiln-types",
                "kiln-ci-core",
                "kiln-review-core",
                "kiln-impl-core",
                "kiln-fleet-core",
            ],
        ),
        ("kiln-ui-core", &["kiln-types", "serde"]),
        ("kiln-adapter-github", &["onix-kiln-core", "reqwest"]),
        ("kiln-fleet", &["onix-kiln-core", "rusqlite", "tokio"]),
    ]);

    validate_workspace_dag(&edges, &default_workspace_boundary_rules())
        .map_err(|violations| format!("expected valid split DAG to pass, got {violations:?}"))
}

// r[verify kiln.arch.core_split.dag]
#[test]
fn rejects_synthetic_dependency_cycles() -> Result<(), String> {
    let rules = default_workspace_boundary_rules();

    let two_cycle = edge_map(&[("a", &["b"]), ("b", &["a"])]);
    let Err(violations) = validate_workspace_dag(&two_cycle, &rules) else {
        return Err(String::from("expected synthetic 2-node cycle to fail"));
    };
    assert!(
        violations
            .iter()
            .any(|v| matches!(v, DagViolation::Cycle { path } if path.len() == 3)),
        "expected Cycle violation, got {violations:?}"
    );

    let three_cycle = edge_map(&[("x", &["y"]), ("y", &["z"]), ("z", &["x"])]);
    let Err(violations) = validate_workspace_dag(&three_cycle, &rules) else {
        return Err(String::from("expected synthetic 3-node cycle to fail"));
    };
    assert!(
        violations
            .iter()
            .any(|v| matches!(v, DagViolation::Cycle { path } if path.len() == 4)),
        "expected 3-node Cycle violation, got {violations:?}"
    );

    let self_cycle = edge_map(&[("self-loop", &["self-loop"])]);
    let Err(violations) = validate_workspace_dag(&self_cycle, &rules) else {
        return Err(String::from("expected self-loop cycle to fail"));
    };
    assert!(
        violations
            .iter()
            .any(|v| matches!(v, DagViolation::Cycle { path } if path.len() == 2)),
        "expected self-loop Cycle violation, got {violations:?}"
    );
    Ok(())
}

// r[verify kiln.arch.core_split.zero_providers]
// r[verify kiln.arch.core_split.dag.forbidden_edge]
#[test]
fn rejects_synthetic_forbidden_provider_edges() -> Result<(), String> {
    let rules = default_workspace_boundary_rules();

    let direct = edge_map(&[
        ("onix-kiln-core", &["kiln-types", "kiln-adapter-github"]),
        ("kiln-types", &[]),
        ("kiln-adapter-github", &[]),
    ]);
    let Err(violations) = validate_workspace_dag(&direct, &rules) else {
        return Err(String::from(
            "expected onix-kiln-core -> kiln-adapter-github to be rejected",
        ));
    };
    assert!(
        violations.iter().any(|v| matches!(
            v,
            DagViolation::ForbiddenProviderEdge {
                source_crate,
                target_crate,
                ..
            } if source_crate == "onix-kiln-core" && target_crate == "kiln-adapter-github"
        )),
        "expected ForbiddenProviderEdge for onix-kiln-core -> kiln-adapter-github, got {violations:?}"
    );

    let transitive = edge_map(&[
        ("kiln-ui-core", &["ui-helper"]),
        ("ui-helper", &["rusqlite@0.40.2#1"]),
        ("kiln-types", &["git2", "reqwest", "ureq"]),
    ]);
    let Err(violations) = validate_workspace_dag(&transitive, &rules) else {
        return Err(String::from(
            "expected transitive provider/storage edges to be rejected",
        ));
    };
    assert!(violations.iter().any(|v| matches!(
        v,
        DagViolation::ForbiddenProviderEdge { source_crate, target_crate, .. }
            if source_crate == "kiln-ui-core" && target_crate == "rusqlite"
    )));
    for forbidden in ["git2", "reqwest", "ureq"] {
        assert!(
            violations.iter().any(|v| matches!(
                v,
                DagViolation::ForbiddenProviderEdge { source_crate, target_crate, .. }
                    if source_crate == "kiln-types" && target_crate == forbidden
            )),
            "expected ForbiddenProviderEdge for kiln-types -> {forbidden}, got {violations:?}"
        );
    }
    Ok(())
}

// r[verify kiln.transport.async.core_sync]
#[test]
fn rejects_synthetic_forbidden_async_runtime_edges() -> Result<(), String> {
    let rules = default_workspace_boundary_rules();

    let direct_tokio = edge_map(&[("onix-kiln-core", &["tokio"]), ("tokio", &[])]);
    let Err(violations) = validate_workspace_dag(&direct_tokio, &rules) else {
        return Err(String::from(
            "expected onix-kiln-core -> tokio to be rejected",
        ));
    };
    assert!(
        violations.iter().any(|v| matches!(
            v,
            DagViolation::ForbiddenAsyncRuntimeEdge {
                source_crate,
                target_crate,
                ..
            } if source_crate == "onix-kiln-core" && target_crate == "tokio"
        )),
        "expected ForbiddenAsyncRuntimeEdge for onix-kiln-core -> tokio, got {violations:?}"
    );

    let transitive_hyper = edge_map(&[
        ("onix-kiln-core", &["middle-crate"]),
        ("middle-crate", &["hyper", "hyper-util@0.1.0#3"]),
    ]);
    let Err(violations) = validate_workspace_dag(&transitive_hyper, &rules) else {
        return Err(String::from(
            "expected transitive hyper/hyper-util edges from onix-kiln-core to be rejected",
        ));
    };
    for target in ["hyper", "hyper-util"] {
        assert!(
            violations.iter().any(|v| matches!(
                v,
                DagViolation::ForbiddenAsyncRuntimeEdge { source_crate, target_crate, .. }
                    if source_crate == "onix-kiln-core" && target_crate == target
            )),
            "expected ForbiddenAsyncRuntimeEdge for onix-kiln-core -> {target}, got {violations:?}"
        );
    }
    Ok(())
}

// r[verify kiln.arch.core_split.dag.forbidden_edge]
#[test]
fn rejects_synthetic_forbidden_cross_domain_edges() -> Result<(), String> {
    let rules: BoundaryRules = default_workspace_boundary_rules();

    let edges = edge_map(&[
        ("kiln-ci-core", &["kiln-fleet-core"]),
        ("kiln-impl-core", &["kiln-fleet-core"]),
        ("kiln-types", &["onix-kiln-core"]),
    ]);
    let Err(violations) = validate_workspace_dag(&edges, &rules) else {
        return Err(String::from(
            "expected forbidden cross-domain edges to fail",
        ));
    };
    assert!(violations.iter().any(|v| matches!(
        v,
        DagViolation::ForbiddenCrossDomainEdge { source_crate, target_crate, .. }
            if source_crate == "kiln-ci-core" && target_crate == "kiln-fleet-core"
    )));
    assert!(violations.iter().any(|v| matches!(
        v,
        DagViolation::ForbiddenCrossDomainEdge { source_crate, target_crate, .. }
            if source_crate == "kiln-impl-core" && target_crate == "kiln-fleet-core"
    )));
    assert!(violations.iter().any(|v| matches!(
        v,
        DagViolation::ForbiddenCrossDomainEdge { source_crate, target_crate, .. }
            if source_crate == "kiln-types" && target_crate == "onix-kiln-core"
    )));
    Ok(())
}

#[test]
fn cargo_metadata_parsers_filter_dev_deps_and_reject_malformed_json() -> Result<(), String> {
    let no_deps_json = r#"{
        "packages": [
            {
                "name": "onix-kiln-core",
                "dependencies": [
                    { "name": "kiln-types", "kind": null },
                    { "name": "tokio", "kind": "dev" },
                    { "name": "cc", "kind": "build" }
                ]
            },
            {
                "name": "kiln-types",
                "dependencies": []
            }
        ]
    }"#;
    let parsed_no_deps = parse_cargo_metadata_no_deps_edges(no_deps_json)?;
    assert_eq!(
        parsed_no_deps.get("onix-kiln-core"),
        Some(&vec![String::from("cc"), String::from("kiln-types")])
    );

    let resolved_json = r#"{
        "packages": [
            { "id": "ws#onix-kiln-core", "name": "onix-kiln-core", "version": "0.1.0" },
            { "id": "ws#kiln-types", "name": "kiln-types", "version": "0.1.0" },
            { "id": "reg#dep@1.0.0", "name": "dep", "version": "1.0.0" },
            { "id": "reg#dep@2.0.0", "name": "dep", "version": "2.0.0" },
            { "id": "reg#tokio@1.0.0", "name": "tokio", "version": "1.0.0" }
        ],
        "workspace_members": ["ws#onix-kiln-core", "ws#kiln-types"],
        "resolve": {
            "nodes": [
                {
                    "id": "ws#onix-kiln-core",
                    "deps": [
                        { "name": "kiln_types", "pkg": "ws#kiln-types", "dep_kinds": [{"kind": null}] },
                        { "name": "tokio", "pkg": "reg#tokio@1.0.0", "dep_kinds": [{"kind": "dev"}] },
                        { "name": "dep", "pkg": "reg#dep@2.0.0", "dep_kinds": [{"kind": null}] }
                    ]
                },
                {
                    "id": "ws#kiln-types",
                    "deps": [
                        { "name": "dep", "pkg": "reg#dep@1.0.0", "dep_kinds": [{"kind": null}] }
                    ]
                },
                {
                    "id": "reg#dep@2.0.0",
                    "deps": [
                        { "name": "dep", "pkg": "reg#dep@1.0.0", "dep_kinds": [{"kind": null}] }
                    ]
                },
                { "id": "reg#dep@1.0.0", "deps": [] },
                { "id": "reg#tokio@1.0.0", "deps": [] }
            ]
        }
    }"#;
    let parsed_resolved = parse_cargo_metadata_resolved_edges(resolved_json)?;
    validate_workspace_dag(&parsed_resolved, &default_workspace_boundary_rules())
        .map_err(|violations| format!("expected resolved fixture to pass, got {violations:?}"))?;

    assert!(parse_cargo_metadata_no_deps_edges("{not-valid-json").is_err());
    assert!(parse_cargo_metadata_resolved_edges("{}").is_err());
    Ok(())
}

#[test]
fn rejects_radicle_interchange_and_observe_core_provider_edges() -> Result<(), String> {
    let rules = default_workspace_boundary_rules();

    let edges = edge_map(&[
        ("onix-kiln-core", &["radicle-cob"]),
        ("kiln-ci-core", &["opentelemetry-otlp", "prost"]),
        ("kiln-observe-core", &["kiln-adapter-http-observe", "tokio"]),
        ("kiln-fleet-core", &["iroh-blobs", "cdevents-sdk"]),
    ]);
    let Err(violations) = validate_workspace_dag(&edges, &rules) else {
        return Err(String::from(
            "expected radicle, interchange, and kiln-observe-core provider/async edges to fail",
        ));
    };

    for (src, dst) in [
        ("onix-kiln-core", "radicle-cob"),
        ("kiln-ci-core", "opentelemetry-otlp"),
        ("kiln-ci-core", "prost"),
        ("kiln-observe-core", "kiln-adapter-http-observe"),
        ("kiln-fleet-core", "iroh-blobs"),
        ("kiln-fleet-core", "cdevents-sdk"),
    ] {
        assert!(
            violations.iter().any(|v| matches!(
                v,
                DagViolation::ForbiddenProviderEdge { source_crate, target_crate, .. }
                    if source_crate == src && target_crate == dst
            )),
            "expected ForbiddenProviderEdge {src} -> {dst}, got {violations:?}"
        );
    }

    assert!(
        violations.iter().any(|v| matches!(
            v,
            DagViolation::ForbiddenAsyncRuntimeEdge { source_crate, target_crate, .. }
                if source_crate == "kiln-observe-core" && target_crate == "tokio"
        )),
        "expected ForbiddenAsyncRuntimeEdge kiln-observe-core -> tokio, got {violations:?}"
    );
    Ok(())
}
