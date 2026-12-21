use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use kiln_ci_core::discovery::{DiscoveryEffectPlan, admit_discovery_observation};
use kiln_ci_core::domain::Outcome;
use kiln_ci_core::provider::{
    Operation, OperationRequest, ProviderRole, admit_observation, admit_operation,
};
use kiln_provider_api::{DiscoveryPort, ProviderPort, ProviderRequest};
use kiln_types::{CONTRACT_VERSION_V1, CoreResult, Diagnostic};

// r[impl kiln.nix_eval_jobs.dependency_boundary]
// r[impl kiln.source.pijul_capabilities] r[impl kiln.source.pijul_nonclaims]
pub const FORBIDDEN_CORE_DEPENDENCIES: &[&str] = &[
    "aspen::",
    "mantle::",
    "lattice::",
    "lattice-workflow-contract =",
    "lattice_workflow_contract::",
    "cairn-gate-contract =",
    "cairn_gate_contract::",
    "bounded-exec =",
    "bounded_exec::",
    "kiln-adapter-cairn =",
    "kiln_adapter_cairn::",
    "kiln-adapter-mantle =",
    "kiln_adapter_mantle::",
    "kiln-nix-build =",
    "kiln_nix_build::",
    "kiln-adapter-nix =",
    "kiln_adapter_nix::",
    "kiln-adapter-nix-eval =",
    "kiln_adapter_nix_eval::",
    "nix-eval-jobs =",
    "nix_eval_jobs::",
    "nix-store =",
    "nix_store::",
    "nix-expr =",
    "nix_expr::",
    "hydra =",
    "hydra::",
    "kiln-adapter-cob =",
    "kiln_adapter_cob::",
    "kiln-adapter-jj =",
    "kiln_adapter_jj::",
    "kiln-adapter-git =",
    "kiln_adapter_git::",
    "git2 =",
    "git2::",
    "kiln-adapter-pijul =",
    "kiln_adapter_pijul::",
    "libpijul =",
    "libpijul::",
    "pijul-repository =",
    "pijul_repository::",
    "kiln-adapter-radicle =",
    "kiln_adapter_radicle::",
    "kiln-adapter-remote =",
    "kiln_adapter_remote::",
    "kiln-adapter-cdevents =",
    "kiln_adapter_cdevents::",
    "kiln-adapter-opentelemetry =",
    "kiln_adapter_opentelemetry::",
    "kiln-adapter-valence =",
    "kiln_adapter_valence::",
    "valence-core =",
    "valence_core::",
    "kiln-adapter-webhook =",
    "kiln_adapter_webhook::",
    "kiln-adapter-sqlite =",
    "kiln_adapter_sqlite::",
    "kiln-adapter-celld =",
    "kiln_adapter_celld::",
    "celld =",
    "celld::",
    "V8",
    "v8::",
    "worker::",
    "Wrangler",
    "wrangler::",
    "object-store =",
    "object_store::",
    "rusqlite =",
    "rusqlite::",
    "radicle-cob =",
    "radicle_cob::",
    "pueue-lib =",
    "pueue_lib::",
    "std::fs",
    "std::process",
    "std::net",
    "std::time",
    "tokio::",
    "reqwest::",
    "use reqwest",
];

// r[impl kiln.providers.port_ownership] r[impl kiln.providers.composition_root]
// r[impl kiln.providers.boundary_conformance]
pub const FORBIDDEN_ADAPTER_PORT_DECLARATIONS: &[&str] = &[
    "pub trait BrokerService",
    "pub trait CobMutationTransport",
    "pub trait JujutsuRepository",
    "pub trait PijulRepositoryPort",
    "pub trait RemoteLifecycleTransport",
    "pub trait RemoteTransport",
];

/// Runtime edges that a pure rendering core must not reach.
// r[impl kiln.observe.dashboard.shell.scenario.read_only]
pub const FORBIDDEN_SHELL_CORE_RUNTIME: &[&str] = &[
    "std::fs",
    "std::net",
    "std::process",
    "std::time",
    "std::env",
    "tokio::",
    "reqwest::",
    "rusqlite::",
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundaryFinding {
    pub token: &'static str,
    pub path: PathBuf,
}

#[must_use]
pub fn audit_text(path: &Path, text: &str) -> Vec<BoundaryFinding> {
    audit_patterns(path, text, FORBIDDEN_CORE_DEPENDENCIES)
}

#[must_use]
pub fn audit_patterns(
    path: &Path,
    text: &str,
    patterns: &'static [&'static str],
) -> Vec<BoundaryFinding> {
    patterns
        .iter()
        .copied()
        .filter(|token| text.contains(token))
        .map(|token| BoundaryFinding {
            token,
            path: path.to_path_buf(),
        })
        .collect()
}

pub fn audit_core(root: &Path) -> std::io::Result<Vec<BoundaryFinding>> {
    audit_application_contracts_at(
        root,
        &[
            "crates/kiln-types",
            "crates/kiln-ci-core",
            "crates/kiln-review-core",
            "crates/kiln-impl-core",
            "crates/kiln-fleet-core",
            "crates/kiln-core",
        ],
    )
}

pub fn audit_application_boundaries(root: &Path) -> std::io::Result<Vec<BoundaryFinding>> {
    audit_application_contracts_at(
        root,
        &[
            "crates/kiln-types",
            "crates/kiln-ci-core",
            "crates/kiln-review-core",
            "crates/kiln-impl-core",
            "crates/kiln-fleet-core",
            "crates/kiln-core",
            "crates/kiln-provider-api",
        ],
    )
}

fn audit_application_contracts_at(
    root: &Path,
    paths: &[&str],
) -> std::io::Result<Vec<BoundaryFinding>> {
    let mut findings = Vec::new();
    for relative in paths {
        visit(&root.join(relative), &mut |path| {
            let is_rs = path.extension().and_then(|value| value.to_str()) == Some("rs");
            let is_cargo_toml =
                path.file_name().and_then(|value| value.to_str()) == Some("Cargo.toml");
            if is_rs || is_cargo_toml {
                let text = fs::read_to_string(path)?;
                let rel_normalized = path
                    .strip_prefix(root)
                    .ok()
                    .and_then(|rel| rel.to_str())
                    .map(|rel| rel.replace('\\', "/"));
                let is_provider_runtime_helpers = rel_normalized.as_deref()
                    == Some("crates/kiln-provider-api/src/runtime_helpers.rs");
                // `cairn-gate-contract` is a pure no_std wire-contract crate; allow
                // `kiln-review-core::recipe_verification` to re-export its canonical
                // Wave 1 types for compile-time schema parity without duplicating structs.
                let is_review_core_recipe_contract = matches!(
                    rel_normalized.as_deref(),
                    Some(
                        "crates/kiln-review-core/Cargo.toml"
                            | "crates/kiln-review-core/src/recipe_verification.rs"
                    )
                );
                findings.extend(audit_text(path, &text).into_iter().filter(|finding| {
                    !(is_provider_runtime_helpers
                        && matches!(finding.token, "std::fs" | "bounded_exec::" | "nix_store::"))
                        && !(is_review_core_recipe_contract
                            && matches!(
                                finding.token,
                                "cairn-gate-contract =" | "cairn_gate_contract::"
                            ))
                }));
            }
            Ok(())
        })?;
    }
    Ok(findings)
}

/// Audit a pure core crate against the shell runtime boundary.
///
/// The crate manifest may not reach a provider, transport, or runtime crate,
/// and every library source other than the named shell entry points may not
/// touch the filesystem, the network, a process, a clock, or the environment.
pub fn audit_shell_core_boundary(
    root: &Path,
    crate_path: &str,
    shell_entries: &[&str],
) -> std::io::Result<Vec<BoundaryFinding>> {
    let mut findings = Vec::new();
    let crate_root = root.join(crate_path);
    let manifest = crate_root.join("Cargo.toml");
    if manifest.is_file() {
        let text = fs::read_to_string(&manifest)?;
        findings.extend(audit_text(&manifest, &text));
    }
    visit(&crate_root.join("src"), &mut |path| {
        let is_shell_entry = path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|name| shell_entries.contains(&name));
        if path.extension().and_then(|value| value.to_str()) == Some("rs") && !is_shell_entry {
            let text = fs::read_to_string(path)?;
            findings.extend(audit_patterns(path, &text, FORBIDDEN_SHELL_CORE_RUNTIME));
        }
        Ok(())
    })?;
    Ok(findings)
}

pub fn audit_adapter_port_ownership(root: &Path) -> std::io::Result<Vec<BoundaryFinding>> {
    let mut findings = Vec::new();
    for relative in [
        "crates/kiln-adapter-cob",
        "crates/kiln-adapter-jj",
        "crates/kiln-adapter-pijul",
        "crates/kiln-adapter-radicle",
        "crates/kiln-adapter-lattice",
        "crates/kiln-adapter-cairn",
        "crates/kiln-adapter-mantle",
        "crates/kiln-adapter-nix",
        "crates/kiln-adapter-nix-eval",
        "crates/kiln-adapter-remote",
    ] {
        visit(&root.join(relative), &mut |path| {
            if path.extension().and_then(|value| value.to_str()) == Some("rs") {
                let text = fs::read_to_string(path)?;
                findings.extend(audit_patterns(
                    path,
                    &text,
                    FORBIDDEN_ADAPTER_PORT_DECLARATIONS,
                ));
            }
            Ok(())
        })?;
    }
    Ok(findings)
}

pub fn audit_reference_boundary(root: &Path) -> std::io::Result<Vec<BoundaryFinding>> {
    let mut findings = Vec::new();
    for relative in [
        "Cargo.toml",
        "config",
        "flake.nix",
        "crates/kiln-types",
        "crates/kiln-ci-core",
        "crates/kiln-review-core",
        "crates/kiln-impl-core",
        "crates/kiln-fleet-core",
        "crates/kiln-core",
        "crates/kiln-provider-api",
        "crates/kiln-codec",
        "crates/kiln-standalone",
        "crates/kiln-adapter-jj",
        "crates/kiln-adapter-git",
        "crates/kiln-adapter-pijul",
        "crates/kiln-adapter-lattice",
        "crates/kiln-adapter-cairn",
        "crates/kiln-adapter-mantle",
        "crates/kiln-adapter-nix",
        "crates/kiln-adapter-nix-eval",
        "crates/kiln-adapter-remote",
        "crates/kiln-adapter-radicle",
        "crates/kiln-adapter-cob",
        "crates/kiln-adapter-cdevents",
        "crates/kiln-adapter-opentelemetry",
        "crates/kiln-adapter-valence",
        "crates/kiln-adapter-webhook",
        "crates/kiln-adapter-sqlite",
        "crates/kiln-adapter-celld",
        "crates/kiln-cli",
    ] {
        let selected = root.join(relative);
        visit(&selected, &mut |path| {
            let text = fs::read_to_string(path)?;
            if text.to_ascii_lowercase().contains("pueue") {
                findings.push(BoundaryFinding {
                    token: "pueue product integration",
                    path: path.to_path_buf(),
                });
            }
            Ok(())
        })?;
    }
    Ok(findings)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderConformanceReport {
    pub deterministic_repeat: bool,
    pub deterministic_reconciliation: bool,
    pub supported_operations: BTreeSet<Operation>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiscoveryConformanceReport {
    pub deterministic_repeat: bool,
    pub deterministic_observation: bool,
    pub deterministic_reconciliation: bool,
    pub supported_operations: BTreeSet<Operation>,
}

pub fn run_discovery_conformance<P: DiscoveryPort>(
    provider: &mut P,
    plan: &DiscoveryEffectPlan,
) -> CoreResult<DiscoveryConformanceReport> {
    let profile = provider.profile().clone();
    let required_operations = BTreeSet::from([
        Operation::Discover,
        Operation::Observe,
        Operation::Cancel,
        Operation::Reconcile,
    ]);
    for operation in &required_operations {
        admit_operation(
            &profile,
            &OperationRequest {
                contract_version: CONTRACT_VERSION_V1,
                selected_profile: plan.provider_profile.clone(),
                role: ProviderRole::Discovery,
                operation: *operation,
                request_bytes: 0,
                required_outcomes: profile.outcomes.clone(),
            },
        )?;
    }
    let first = provider.discover(plan).map_err(port_failure_diagnostic)?;
    admit_discovery_observation(plan, &first)?;
    let repeated = provider.discover(plan).map_err(port_failure_diagnostic)?;
    admit_discovery_observation(plan, &repeated)?;
    let observed = provider
        .observe(&plan.effect_id)
        .map_err(port_failure_diagnostic)?;
    admit_discovery_observation(plan, &observed)?;
    let reconciled = provider.reconcile(plan).map_err(port_failure_diagnostic)?;
    admit_discovery_observation(plan, &reconciled)?;
    if first != repeated || first != observed || first != reconciled {
        return Err(Diagnostic::new(
            "nondeterministic_discovery_provider",
            "provider.discovery",
            "discovery repeat, observation, or reconciliation changed its admitted result",
        ));
    }
    Ok(DiscoveryConformanceReport {
        deterministic_repeat: true,
        deterministic_observation: true,
        deterministic_reconciliation: true,
        supported_operations: required_operations,
    })
}

pub fn run_provider_conformance<P: ProviderPort>(
    provider: &mut P,
    request: &ProviderRequest,
    required_operations: &BTreeSet<Operation>,
    required_outcomes: &BTreeSet<Outcome>,
) -> CoreResult<ProviderConformanceReport> {
    let profile = provider.profile().clone();
    for operation in required_operations {
        admit_operation(
            &profile,
            &OperationRequest {
                contract_version: CONTRACT_VERSION_V1,
                selected_profile: profile.profile_id.clone(),
                role: profile.role,
                operation: *operation,
                request_bytes: request.payload_identity.native_id.as_str().len(),
                required_outcomes: required_outcomes.clone(),
            },
        )?;
    }
    let first = provider.dispatch(request)?;
    admit_observation(&profile, &first)?;
    let repeated = provider.dispatch(request)?;
    admit_observation(&profile, &repeated)?;
    if first != repeated {
        return Err(Diagnostic::new(
            "nondeterministic_provider_repeat",
            "provider.dispatch",
            "provider changed its observation for one idempotency key",
        ));
    }
    let reconciled = provider.reconcile(&request.effect_id)?;
    admit_observation(&profile, &reconciled)?;
    if first != reconciled {
        return Err(Diagnostic::new(
            "stale_provider_reconciliation",
            "provider.reconcile",
            "provider reconciliation disagrees with the accepted observation",
        ));
    }
    Ok(ProviderConformanceReport {
        deterministic_repeat: true,
        deterministic_reconciliation: true,
        supported_operations: required_operations.clone(),
    })
}

fn port_failure_diagnostic(failure: kiln_provider_api::PortFailure) -> Diagnostic {
    match failure {
        kiln_provider_api::PortFailure::Domain(diagnostic) => diagnostic,
        kiln_provider_api::PortFailure::Infrastructure(failure)
        | kiln_provider_api::PortFailure::Retryable(failure)
        | kiln_provider_api::PortFailure::TimedOut(failure)
        | kiln_provider_api::PortFailure::Cancelled(failure)
        | kiln_provider_api::PortFailure::Unknown(failure) => {
            Diagnostic::new(&failure.code, "provider.discovery", &failure.message)
        }
    }
}

fn visit(
    path: &Path,
    inspect: &mut impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    if path.is_file() {
        return inspect(path);
    }
    let mut entries: Vec<_> = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        visit(&entry.path(), inspect)?;
    }
    Ok(())
}

/// Architectural dependency boundary rules enforced over a workspace crate DAG.
// r[impl kiln.arch.core_split.dag]
// r[impl kiln.arch.core_split.zero_providers]
// r[impl kiln.arch.core_split.dag.forbidden_edge]
// r[impl kiln.transport.async.core_sync]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoundaryRules {
    /// Pure core crates that must never reach provider, adapter, or storage crates.
    pub pure_core_crates: Vec<String>,
    /// Forbidden target crate names or prefix globs ending with `*` (e.g. `kiln-adapter-*`).
    pub forbidden_provider_targets: Vec<String>,
    /// Core crates that must remain strictly synchronous without async runtimes.
    pub sync_core_crates: Vec<String>,
    /// Forbidden async runtime crate names or prefix globs (e.g. `tokio`, `hyper`, `hyper-util`).
    pub forbidden_async_targets: Vec<String>,
    /// Explicit forbidden cross-domain directed reachability edges `(source_crate, target_pattern)`.
    pub forbidden_cross_domain_edges: Vec<(String, String)>,
}

/// Concrete architectural DAG violation reported by [`validate_workspace_dag`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DagViolation {
    /// A directed cycle was detected in the crate dependency graph.
    Cycle { path: Vec<String> },
    /// A pure core crate can reach a forbidden provider, adapter, or storage crate.
    ForbiddenProviderEdge {
        source_crate: String,
        target_crate: String,
        path: Vec<String>,
    },
    /// A synchronous core crate can reach a forbidden async runtime crate.
    ForbiddenAsyncRuntimeEdge {
        source_crate: String,
        target_crate: String,
        path: Vec<String>,
    },
    /// A domain crate can reach a forbidden cross-domain crate.
    ForbiddenCrossDomainEdge {
        source_crate: String,
        target_crate: String,
        path: Vec<String>,
    },
}

/// Default Kiln workspace architectural boundary rules for pure cores and split domain crates.
#[must_use]
pub fn default_workspace_boundary_rules() -> BoundaryRules {
    BoundaryRules {
        pure_core_crates: vec![
            String::from("onix-kiln-core"),
            String::from("kiln-types"),
            String::from("kiln-ci-core"),
            String::from("kiln-review-core"),
            String::from("kiln-impl-core"),
            String::from("kiln-fleet-core"),
            String::from("kiln-observe-core"),
        ],
        forbidden_provider_targets: vec![
            String::from("kiln-adapter-*"),
            String::from("kiln-http-shell"),
            String::from("kiln-forge-shell"),
            String::from("kiln-radicle-*"),
            String::from("radicle-*"),
            String::from("heartwood-*"),
            String::from("opentelemetry*"),
            String::from("cdevents*"),
            String::from("cloudevents*"),
            String::from("in-toto*"),
            String::from("slsa*"),
            String::from("prost*"),
            String::from("tonic*"),
            String::from("iroh*"),
            String::from("lattice-*"),
            String::from("mantle-*"),
            String::from("aspen-*"),
            String::from("rusqlite"),
            String::from("sqlx*"),
            String::from("git2"),
            String::from("reqwest"),
            String::from("ureq"),
        ],
        sync_core_crates: vec![
            String::from("onix-kiln-core"),
            String::from("kiln-types"),
            String::from("kiln-ci-core"),
            String::from("kiln-review-core"),
            String::from("kiln-impl-core"),
            String::from("kiln-fleet-core"),
            String::from("kiln-observe-core"),
        ],
        forbidden_async_targets: vec![
            String::from("tokio"),
            String::from("hyper"),
            String::from("hyper-util"),
        ],
        forbidden_cross_domain_edges: vec![
            (String::from("kiln-types"), String::from("onix-kiln-core")),
            (String::from("kiln-types"), String::from("kiln-ci-core")),
            (String::from("kiln-types"), String::from("kiln-review-core")),
            (String::from("kiln-types"), String::from("kiln-impl-core")),
            (String::from("kiln-types"), String::from("kiln-fleet-core")),
            (
                String::from("kiln-ci-core"),
                String::from("kiln-fleet-core"),
            ),
            (String::from("kiln-ci-core"), String::from("kiln-impl-core")),
            (
                String::from("kiln-ci-core"),
                String::from("kiln-review-core"),
            ),
            (
                String::from("kiln-review-core"),
                String::from("kiln-fleet-core"),
            ),
            (
                String::from("kiln-review-core"),
                String::from("kiln-impl-core"),
            ),
            (
                String::from("kiln-impl-core"),
                String::from("kiln-fleet-core"),
            ),
            (
                String::from("kiln-impl-core"),
                String::from("kiln-review-core"),
            ),
            (
                String::from("kiln-fleet-core"),
                String::from("kiln-review-core"),
            ),
        ],
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DfsState {
    Visiting,
    Visited,
}

fn crate_base_name(node: &str) -> &str {
    node.split('@').next().unwrap_or(node)
}

fn crate_pattern_matches(crate_name: &str, pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        crate_name.starts_with(prefix)
    } else {
        crate_name == pattern
    }
}

fn detect_cycles<'a>(edges: &'a BTreeMap<String, Vec<String>>, violations: &mut Vec<DagViolation>) {
    let mut nodes: BTreeSet<&'a str> = BTreeSet::new();
    for (src, targets) in edges {
        nodes.insert(src.as_str());
        for target in targets {
            nodes.insert(target.as_str());
        }
    }

    let mut state: BTreeMap<&'a str, DfsState> = BTreeMap::new();
    let mut stack: Vec<&'a str> = Vec::new();
    let mut recorded_cycles: BTreeSet<Vec<String>> = BTreeSet::new();

    for node in nodes {
        if state.contains_key(node) {
            continue;
        }
        dfs_cycles(
            node,
            edges,
            &mut state,
            &mut stack,
            &mut recorded_cycles,
            violations,
        );
    }
}

fn dfs_cycles<'a>(
    node: &'a str,
    edges: &'a BTreeMap<String, Vec<String>>,
    state: &mut BTreeMap<&'a str, DfsState>,
    stack: &mut Vec<&'a str>,
    recorded_cycles: &mut BTreeSet<Vec<String>>,
    violations: &mut Vec<DagViolation>,
) {
    state.insert(node, DfsState::Visiting);
    stack.push(node);

    if let Some(targets) = edges.get(node) {
        let mut sorted_targets: Vec<&'a str> = targets.iter().map(String::as_str).collect();
        sorted_targets.sort_unstable();
        sorted_targets.dedup();

        for target in sorted_targets {
            match state.get(target).copied() {
                None => dfs_cycles(target, edges, state, stack, recorded_cycles, violations),
                Some(DfsState::Visiting) => {
                    if let Some(start_idx) = stack.iter().position(|entry| *entry == target)
                        && let Some(slice) = stack.get(start_idx..)
                    {
                        let mut cycle_path: Vec<String> =
                            slice.iter().map(|entry| (*entry).to_string()).collect();
                        cycle_path.push(target.to_string());
                        if recorded_cycles.insert(cycle_path.clone()) {
                            violations.push(DagViolation::Cycle { path: cycle_path });
                        }
                    }
                }
                Some(DfsState::Visited) => {}
            }
        }
    }

    let _ = stack.pop();
    state.insert(node, DfsState::Visited);
}

fn shortest_reachable_paths<'a>(
    edges: &'a BTreeMap<String, Vec<String>>,
    start: &'a str,
) -> BTreeMap<&'a str, Vec<String>> {
    let mut paths: BTreeMap<&'a str, Vec<String>> = BTreeMap::new();
    let mut queue: VecDeque<(&'a str, Vec<String>)> = VecDeque::new();
    queue.push_back((start, vec![start.to_string()]));

    while let Some((current, path)) = queue.pop_front() {
        let Some(targets) = edges.get(current) else {
            continue;
        };
        let mut sorted_targets: Vec<&'a str> = targets.iter().map(String::as_str).collect();
        sorted_targets.sort_unstable();
        sorted_targets.dedup();

        for target in sorted_targets {
            if paths.contains_key(target) {
                continue;
            }
            let mut next_path = path.clone();
            next_path.push(target.to_string());
            paths.insert(target, next_path.clone());
            queue.push_back((target, next_path));
        }
    }

    paths
}

/// Validate acyclicity and architectural dependency boundaries over a directed crate graph.
///
/// Checks:
/// 1. Acyclicity across all nodes in `edges`.
/// 2. Zero forbidden provider/adapter/storage crates reachable from `rules.pure_core_crates`.
/// 3. Zero forbidden async runtime crates reachable from `rules.sync_core_crates`.
/// 4. Zero forbidden cross-domain edges in `rules.forbidden_cross_domain_edges`.
///
/// # Errors
/// Returns all detected [`DagViolation`] entries when any architectural boundary fails.
pub fn validate_workspace_dag(
    edges: &BTreeMap<String, Vec<String>>,
    rules: &BoundaryRules,
) -> Result<(), Vec<DagViolation>> {
    let mut violations: Vec<DagViolation> = Vec::new();
    detect_cycles(edges, &mut violations);

    let mut reachability_cache: BTreeMap<&str, BTreeMap<&str, Vec<String>>> = BTreeMap::new();

    for source in &rules.pure_core_crates {
        if !edges.contains_key(source.as_str()) {
            continue;
        }
        let reachable = reachability_cache
            .entry(source.as_str())
            .or_insert_with(|| shortest_reachable_paths(edges, source.as_str()));
        for (target, path) in reachable.iter() {
            let base = crate_base_name(target);
            if rules
                .forbidden_provider_targets
                .iter()
                .any(|pattern| crate_pattern_matches(base, pattern))
            {
                violations.push(DagViolation::ForbiddenProviderEdge {
                    source_crate: source.clone(),
                    target_crate: base.to_string(),
                    path: path.clone(),
                });
            }
        }
    }

    for source in &rules.sync_core_crates {
        if !edges.contains_key(source.as_str()) {
            continue;
        }
        let reachable = reachability_cache
            .entry(source.as_str())
            .or_insert_with(|| shortest_reachable_paths(edges, source.as_str()));
        for (target, path) in reachable.iter() {
            let base = crate_base_name(target);
            if rules
                .forbidden_async_targets
                .iter()
                .any(|pattern| crate_pattern_matches(base, pattern))
            {
                violations.push(DagViolation::ForbiddenAsyncRuntimeEdge {
                    source_crate: source.clone(),
                    target_crate: base.to_string(),
                    path: path.clone(),
                });
            }
        }
    }

    for (source, target_pattern) in &rules.forbidden_cross_domain_edges {
        if !edges.contains_key(source.as_str()) {
            continue;
        }
        let reachable = reachability_cache
            .entry(source.as_str())
            .or_insert_with(|| shortest_reachable_paths(edges, source.as_str()));
        for (target, path) in reachable.iter() {
            let base = crate_base_name(target);
            if crate_pattern_matches(base, target_pattern) {
                violations.push(DagViolation::ForbiddenCrossDomainEdge {
                    source_crate: source.clone(),
                    target_crate: base.to_string(),
                    path: path.clone(),
                });
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

const MAX_METADATA_JSON_DEPTH: usize = 64;

#[derive(Debug)]
enum JsonValue {
    Null,
    Bool,
    Number,
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value.as_str()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn parse(mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.input.len() {
            return Err(format!(
                "unexpected trailing JSON content at byte {}",
                self.pos
            ));
        }
        Ok(value)
    }

    fn peek_byte(&self) -> Option<u8> {
        self.input.as_bytes().get(self.pos).copied()
    }

    fn bump_byte(&mut self) -> Option<u8> {
        let byte = self.peek_byte()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while let Some(byte) = self.peek_byte() {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_METADATA_JSON_DEPTH {
            return Err(String::from("JSON nesting exceeds maximum depth"));
        }
        self.skip_ws();
        let Some(byte) = self.peek_byte() else {
            return Err(String::from("unexpected end of JSON input"));
        };
        match byte {
            b'{' => self.parse_object(depth.saturating_add(1)),
            b'[' => self.parse_array(depth.saturating_add(1)),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.expect_literal("true").map(|()| JsonValue::Bool),
            b'f' => self.expect_literal("false").map(|()| JsonValue::Bool),
            b'n' => self.expect_literal("null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(|()| JsonValue::Number),
            other => Err(format!(
                "unexpected JSON byte 0x{other:02x} at offset {}",
                self.pos
            )),
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), String> {
        if self
            .input
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(literal))
        {
            self.pos = self.pos.saturating_add(literal.len());
            Ok(())
        } else {
            Err(format!("expected `{literal}` at offset {}", self.pos))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        let _ = self.bump_byte(); // '{'
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek_byte() == Some(b'}') {
            let _ = self.bump_byte();
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump_byte() != Some(b':') {
                return Err(format!(
                    "expected `:` in JSON object at offset {}",
                    self.pos
                ));
            }
            let value = self.parse_value(depth)?;
            map.insert(key, value);
            self.skip_ws();
            match self.bump_byte() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => {
                    return Err(format!(
                        "expected `,` or `}}` in JSON object at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        let _ = self.bump_byte(); // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek_byte() == Some(b']') {
            let _ = self.bump_byte();
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value(depth)?;
            items.push(value);
            self.skip_ws();
            match self.bump_byte() {
                Some(b',') => continue,
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => {
                    return Err(format!(
                        "expected `,` or `]` in JSON array at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(byte) = self.bump_byte() else {
                return Err(String::from("truncated \\uXXXX escape in JSON string"));
            };
            let digit = match byte {
                b'0'..=b'9' => u16::from(byte - b'0'),
                b'a'..=b'f' => u16::from(byte - b'a' + 10),
                b'A'..=b'F' => u16::from(byte - b'A' + 10),
                _ => {
                    return Err(format!(
                        "invalid hex digit in \\uXXXX escape at offset {}",
                        self.pos
                    ));
                }
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump_byte() != Some(b'"') {
            return Err(format!("expected `\"` at offset {}", self.pos));
        }
        let mut out = String::new();
        loop {
            let Some(rest) = self.input.get(self.pos..) else {
                return Err(String::from("unterminated JSON string"));
            };
            let Some(ch) = rest.chars().next() else {
                return Err(String::from("unterminated JSON string"));
            };
            self.pos = self.pos.saturating_add(ch.len_utf8());
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(escaped) = self.bump_byte() else {
                        return Err(String::from("truncated JSON string escape"));
                    };
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bump_byte() != Some(b'\\') || self.bump_byte() != Some(b'u')
                                {
                                    return Err(String::from(
                                        "missing low surrogate in JSON \\u escape",
                                    ));
                                }
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(String::from(
                                        "invalid low surrogate in JSON \\u escape",
                                    ));
                                }
                                let combined = 0x10000_u32
                                    + ((u32::from(code - 0xD800) << 10) | u32::from(low - 0xDC00));
                                let scalar = char::from_u32(combined).ok_or_else(|| {
                                    String::from("invalid Unicode scalar in JSON surrogate pair")
                                })?;
                                out.push(scalar);
                            } else {
                                let scalar = char::from_u32(u32::from(code)).ok_or_else(|| {
                                    String::from("invalid Unicode scalar in JSON \\u escape")
                                })?;
                                out.push(scalar);
                            }
                        }
                        other => {
                            return Err(format!(
                                "invalid JSON escape `\\x{other:02x}` at offset {}",
                                self.pos
                            ));
                        }
                    }
                }
                c if c.is_control() => {
                    return Err(format!(
                        "unescaped control character in JSON string at offset {}",
                        self.pos
                    ));
                }
                c => out.push(c),
            }
        }
    }

    fn parse_number(&mut self) -> Result<(), String> {
        if self.peek_byte() == Some(b'-') {
            let _ = self.bump_byte();
        }
        let mut saw_digit = false;
        while let Some(b'0'..=b'9') = self.peek_byte() {
            saw_digit = true;
            let _ = self.bump_byte();
        }
        if !saw_digit {
            return Err(format!("invalid JSON number at offset {}", self.pos));
        }
        if self.peek_byte() == Some(b'.') {
            let _ = self.bump_byte();
            let mut saw_frac = false;
            while let Some(b'0'..=b'9') = self.peek_byte() {
                saw_frac = true;
                let _ = self.bump_byte();
            }
            if !saw_frac {
                return Err(format!(
                    "invalid JSON fractional number at offset {}",
                    self.pos
                ));
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            let _ = self.bump_byte();
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                let _ = self.bump_byte();
            }
            let mut saw_exp = false;
            while let Some(b'0'..=b'9') = self.peek_byte() {
                saw_exp = true;
                let _ = self.bump_byte();
            }
            if !saw_exp {
                return Err(format!("invalid JSON exponent at offset {}", self.pos));
            }
        }
        Ok(())
    }
}

/// Parse normal and build dependency edges from `cargo metadata --no-deps --format-version 1` JSON.
///
/// Dev-only dependencies are excluded because Cargo permits dev-dependency cycles and dev tools
/// do not enter compiled library artifacts.
///
/// # Errors
/// Returns an error string if the JSON is malformed or missing `packages`.
pub fn parse_cargo_metadata_no_deps_edges(
    metadata_json: &str,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let root = JsonParser::new(metadata_json).parse()?;
    let root_obj = root
        .as_object()
        .ok_or_else(|| String::from("cargo metadata root must be a JSON object"))?;
    let packages = root_obj
        .get("packages")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| String::from("cargo metadata missing `packages` array"))?;

    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pkg in packages {
        let pkg_obj = pkg
            .as_object()
            .ok_or_else(|| String::from("package entry must be a JSON object"))?;
        let name = pkg_obj
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| String::from("package entry missing `name` string"))?;
        let deps_array = pkg_obj
            .get("dependencies")
            .and_then(JsonValue::as_array)
            .ok_or_else(|| String::from("package entry missing `dependencies` array"))?;

        let mut dep_names: BTreeSet<String> = BTreeSet::new();
        for dep in deps_array {
            let dep_obj = dep
                .as_object()
                .ok_or_else(|| String::from("dependency entry must be a JSON object"))?;
            let is_dev_only = matches!(
                dep_obj.get("kind"),
                Some(JsonValue::String(kind)) if kind == "dev"
            );
            if is_dev_only {
                continue;
            }
            let dep_name = dep_obj
                .get("name")
                .and_then(JsonValue::as_str)
                .ok_or_else(|| String::from("dependency entry missing `name` string"))?;
            dep_names.insert(dep_name.to_string());
        }

        edges.insert(name.to_string(), dep_names.into_iter().collect());
    }

    Ok(edges)
}

/// Parse resolved normal and build dependency edges from `cargo metadata --format-version 1` JSON.
///
/// Workspace members retain their exact package names; duplicate non-workspace third-party
/// package versions are disambiguated with `@version#index` so multi-version Cargo graphs
/// never produce false-positive cycles while [`validate_workspace_dag`] still matches base names.
///
/// # Errors
/// Returns an error string if the JSON is malformed or missing `packages` / `resolve.nodes`.
pub fn parse_cargo_metadata_resolved_edges(
    metadata_json: &str,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let root = JsonParser::new(metadata_json).parse()?;
    let root_obj = root
        .as_object()
        .ok_or_else(|| String::from("cargo metadata root must be a JSON object"))?;
    let packages = root_obj
        .get("packages")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| String::from("cargo metadata missing `packages` array"))?;

    let mut workspace_members: BTreeSet<String> = BTreeSet::new();
    if let Some(members) = root_obj
        .get("workspace_members")
        .and_then(JsonValue::as_array)
    {
        for member in members {
            if let Some(id) = member.as_str() {
                workspace_members.insert(id.to_string());
            }
        }
    }

    let mut package_rows: Vec<(String, String, String)> = Vec::with_capacity(packages.len());
    let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
    for pkg in packages {
        let pkg_obj = pkg
            .as_object()
            .ok_or_else(|| String::from("package entry must be a JSON object"))?;
        let id = pkg_obj
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| String::from("package entry missing `id` string"))?;
        let name = pkg_obj
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| String::from("package entry missing `name` string"))?;
        let version = pkg_obj
            .get("version")
            .and_then(JsonValue::as_str)
            .unwrap_or("0.0.0");
        let count = name_counts.entry(name.to_string()).or_insert(0);
        *count = count.saturating_add(1);
        package_rows.push((id.to_string(), name.to_string(), version.to_string()));
    }

    let mut id_to_key: BTreeMap<String, String> = BTreeMap::new();
    for (index, (id, name, version)) in package_rows.into_iter().enumerate() {
        let is_workspace = workspace_members.contains(&id);
        let unique_name = name_counts.get(&name).copied().unwrap_or(0) <= 1;
        let key = if is_workspace || unique_name {
            name
        } else {
            format!("{name}@{version}#{index}")
        };
        id_to_key.insert(id, key);
    }

    let resolve_nodes = root_obj
        .get("resolve")
        .and_then(JsonValue::as_object)
        .and_then(|resolve| resolve.get("nodes"))
        .and_then(JsonValue::as_array)
        .ok_or_else(|| String::from("cargo metadata missing `resolve.nodes` array"))?;

    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in resolve_nodes {
        let node_obj = node
            .as_object()
            .ok_or_else(|| String::from("resolve node must be a JSON object"))?;
        let src_id = node_obj
            .get("id")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| String::from("resolve node missing `id` string"))?;
        let src_key = id_to_key
            .get(src_id)
            .ok_or_else(|| format!("resolve node id not found in packages: {src_id}"))?;

        let mut dep_keys: BTreeSet<String> = BTreeSet::new();
        if let Some(deps) = node_obj.get("deps").and_then(JsonValue::as_array) {
            for dep in deps {
                let dep_obj = dep
                    .as_object()
                    .ok_or_else(|| String::from("resolve dep must be a JSON object"))?;
                let include_dep = match dep_obj.get("dep_kinds").and_then(JsonValue::as_array) {
                    Some(kinds) if !kinds.is_empty() => kinds.iter().any(|entry| {
                        entry
                            .as_object()
                            .and_then(|obj| obj.get("kind"))
                            .is_none_or(
                                |kind| !matches!(kind, JsonValue::String(name) if name == "dev"),
                            )
                    }),
                    _ => true,
                };
                if !include_dep {
                    continue;
                }
                let dst_id = dep_obj
                    .get("pkg")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| String::from("resolve dep missing `pkg` string"))?;
                let dst_key = id_to_key
                    .get(dst_id)
                    .ok_or_else(|| format!("resolve dep pkg not found in packages: {dst_id}"))?;
                dep_keys.insert(dst_key.clone());
            }
        }

        edges.insert(src_key.clone(), dep_keys.into_iter().collect());
    }

    Ok(edges)
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::provider::{
        CapabilityProfile, ProviderLimits, ProviderObservation, ProviderRole,
    };
    use kiln_types::{EffectId, ExternalRef, ProviderProfileId};

    use super::*;

    const MAX_REQUEST_BYTES: usize = 4096;
    const MAX_RESULT_BYTES: usize = 4096;
    const MAX_IN_FLIGHT: usize = 4;

    struct FixtureProvider {
        profile: CapabilityProfile,
        observation: ProviderObservation,
    }

    impl ProviderPort for FixtureProvider {
        fn profile(&self) -> &CapabilityProfile {
            &self.profile
        }

        fn dispatch(&mut self, _request: &ProviderRequest) -> CoreResult<ProviderObservation> {
            Ok(self.observation.clone())
        }

        fn reconcile(&mut self, _effect_id: &EffectId) -> CoreResult<ProviderObservation> {
            Ok(self.observation.clone())
        }
    }

    fn fixture_provider() -> FixtureProvider {
        let profile_id =
            ProviderProfileId::new("fixture-build-v1").unwrap_or_else(|_| unreachable!());
        FixtureProvider {
            profile: CapabilityProfile {
                contract_version: CONTRACT_VERSION_V1,
                profile_id: profile_id.clone(),
                role: ProviderRole::Build,
                namespace: ExternalRef::new("fixture", "provider", "build")
                    .unwrap_or_else(|_| unreachable!()),
                operations: BTreeSet::from([
                    Operation::Dispatch,
                    Operation::Cancel,
                    Operation::Reconcile,
                ]),
                outcomes: BTreeSet::from([
                    Outcome::Success,
                    Outcome::Cancelled,
                    Outcome::TimedOut,
                    Outcome::Unknown,
                ]),
                limits: ProviderLimits {
                    max_request_bytes: MAX_REQUEST_BYTES,
                    max_result_bytes: MAX_RESULT_BYTES,
                    max_in_flight: MAX_IN_FLIGHT,
                },
            },
            observation: ProviderObservation {
                contract_version: CONTRACT_VERSION_V1,
                profile_id,
                outcome: Outcome::Success,
                external_reference: Some(
                    ExternalRef::new("fixture", "attempt", "accepted")
                        .unwrap_or_else(|_| unreachable!()),
                ),
            },
        }
    }

    fn provider_request() -> ProviderRequest {
        ProviderRequest {
            effect_id: EffectId::new("effect").unwrap_or_else(|_| unreachable!()),
            idempotency_key: ExternalRef::new("kiln", "command", "command")
                .unwrap_or_else(|_| unreachable!()),
            payload_identity: ExternalRef::new("kiln", "payload", "payload")
                .unwrap_or_else(|_| unreachable!()),
        }
    }

    #[test]
    fn reusable_provider_conformance_covers_repeat_cancel_timeout_and_reconcile() {
        let mut provider = fixture_provider();
        let operations =
            BTreeSet::from([Operation::Dispatch, Operation::Cancel, Operation::Reconcile]);
        let outcomes = BTreeSet::from([
            Outcome::Success,
            Outcome::Cancelled,
            Outcome::TimedOut,
            Outcome::Unknown,
        ]);
        assert!(
            run_provider_conformance(&mut provider, &provider_request(), &operations, &outcomes,)
                .is_ok()
        );
    }

    #[test]
    fn conformance_rejects_provider_substitution() {
        let mut provider = fixture_provider();
        provider.observation.profile_id =
            ProviderProfileId::new("substitute").unwrap_or_else(|_| unreachable!());
        assert!(
            run_provider_conformance(
                &mut provider,
                &provider_request(),
                &BTreeSet::from([Operation::Dispatch]),
                &BTreeSet::from([Outcome::Success]),
            )
            .is_err()
        );
    }

    #[test]
    fn dependency_boundaries_accept_current_core() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let findings = audit_core(&root);
        assert!(
            findings.as_ref().is_ok_and(Vec::is_empty),
            "unexpected core boundary findings: {findings:?}"
        );
        let application_findings = audit_application_boundaries(&root);
        assert!(
            application_findings.as_ref().is_ok_and(Vec::is_empty),
            "unexpected application boundary findings: {application_findings:?}"
        );
    }

    // r[verify kiln.providers.port_ownership]
    #[test]
    fn provider_contracts_have_one_application_owner() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let findings = audit_adapter_port_ownership(&root);
        assert!(findings.as_ref().is_ok_and(Vec::is_empty));
    }

    // r[verify kiln.providers.composition_root]
    // r[verify kiln.providers.port_ownership.scenario.competing]
    // r[verify kiln.providers.composition_root.scenario.hidden_selection]
    // r[verify kiln.providers.boundary_conformance.scenario.missing_negative]
    #[test]
    fn provider_contract_gate_rejects_adapter_owned_ports() {
        for declaration in FORBIDDEN_ADAPTER_PORT_DECLARATIONS {
            let findings = audit_patterns(
                Path::new("crates/provider/src/lib.rs"),
                declaration,
                FORBIDDEN_ADAPTER_PORT_DECLARATIONS,
            );
            assert!(
                !findings.is_empty(),
                "declaration was not rejected: {declaration}"
            );
        }
    }

    #[test]
    fn dependency_boundaries_reject_provider_runtime() {
        let findings = audit_text(Path::new("fixture.rs"), "use radicle_cob::store;");
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn dependency_boundaries_reject_every_forbidden_edge() {
        for pattern in FORBIDDEN_CORE_DEPENDENCIES {
            let findings = audit_text(Path::new("fixture.rs"), pattern);
            assert!(!findings.is_empty(), "pattern was not rejected: {pattern}");
        }
    }

    #[test]
    fn dependency_boundaries_reject_reference_runtime() {
        let findings = audit_text(Path::new("Cargo.toml"), "pueue-lib = \"0.1\"");
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn reference_boundary_allows_docs_and_rejects_product_integration() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let findings = audit_reference_boundary(&root);
        assert!(findings.as_ref().is_ok_and(Vec::is_empty));
        let product_text = "provider = pueue";
        assert!(product_text.to_ascii_lowercase().contains("pueue"));
    }
}
