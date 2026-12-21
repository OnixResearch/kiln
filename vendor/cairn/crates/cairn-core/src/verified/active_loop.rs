//! Pure active developer-loop projection, Lattice Nickel verification DAG
//! generation, and Kiln claim-scope synthesis.
//!
//! Zero filesystem, environment, process, clock, or network access occurs here.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use super::ambient_annotations::Freshness;
use super::evidence::blake3_hex;

pub const GIT_DIFF_IMPACT_SCHEMA_V1: &str = "cairn.git-diff-impact.v1";
pub const LATTICE_VERIFICATION_DAG_SCHEMA_V1: &str = "cairn.lattice-verification-dag.v1";
pub const KILN_CLAIM_SYNTHESIS_SCHEMA_V1: &str = "cairn.kiln-claim-synthesis.v1";

pub const MAX_CHANGED_PATHS: usize = 2_048;
pub const MAX_TRACE_LINKS: usize = 16_384;
pub const MAX_DECLARED_CHECKS: usize = 256;
pub const MAX_OPEN_ANNOTATIONS: usize = 4_096;
pub const MAX_FOOTPRINT_UNITS: usize = 512;
pub const MAX_CONCURRENT_CHANGES: usize = 512;
pub const MAX_TASKS: usize = 512;
pub const MAX_PROBES: usize = 128;
pub const MAX_RUST_CRATES: usize = 128;
pub const MAX_PATH_LEN: usize = 1_024;
pub const MAX_GIT_REF_LEN: usize = 256;

pub const GIT_DIFF_IMPACT_NON_CLAIMS: [&str; 3] = [
    "git-diff impact projection is a static marker and path intersection; it does not prove semantic equivalence or runtime safety",
    "affected checks are advisory selections and do not replace full repository release gates",
    "zero impacted requirements or zero stale annotations does not establish proof or review completeness",
];

pub const LATTICE_DAG_NON_CLAIMS: [&str; 3] = [
    "generating a Lattice verification DAG does not execute checks or satisfy lifecycle gates",
    "node success in a generated workflow records process exit status only, not formal verification",
    "generated workflow files carry no execution authority until admitted and run by Lattice",
];

pub const KILN_SYNTHESIS_NON_CLAIMS: [&str; 3] = [
    "synthesized Kiln claim scopes project declared change footprints against claim-unit patterns without acquiring locks",
    "non-overlapping footprints do not prove semantic commutativity across concurrent changes",
    "shared-append files permit concurrent registration by policy but still require clean merge integration",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveLoopError {
    pub code: String,
    pub message: String,
}

impl ActiveLoopError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ActiveLoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ActiveLoopError {}

/// Validate a git ref or diff range (e.g. `HEAD`, `HEAD~1..HEAD`, `main...feature`).
/// Rejects leading `-` (flag injection), NUL, whitespace, and control characters.
pub fn validate_git_diff_range(raw: &str) -> Result<String, ActiveLoopError> {
    if raw.is_empty() {
        return Err(ActiveLoopError::new(
            "active_loop.git_diff.empty_range",
            "git diff range must not be empty",
        ));
    }
    if raw.len() > MAX_GIT_REF_LEN {
        return Err(ActiveLoopError::new(
            "active_loop.git_diff.range_too_long",
            format!("git diff range exceeds {MAX_GIT_REF_LEN} bytes"),
        ));
    }
    if raw.starts_with('-') {
        return Err(ActiveLoopError::new(
            "active_loop.git_diff.unsafe_range",
            "git diff range must not start with `-`",
        ));
    }
    if raw
        .chars()
        .any(|c| c == '\0' || c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(ActiveLoopError::new(
            "active_loop.git_diff.unsafe_range",
            "git diff range contains forbidden whitespace, control, or escape characters",
        ));
    }
    Ok(raw.to_string())
}

/// Normalize a repository-relative path without touching the filesystem.
/// Rejects absolute paths, `..` traversal, backslashes, NUL, and control chars.
pub fn normalize_repo_path(raw: &str) -> Result<String, ActiveLoopError> {
    if raw.len() > MAX_PATH_LEN {
        return Err(ActiveLoopError::new(
            "active_loop.path.too_long",
            format!("path exceeds {MAX_PATH_LEN} bytes"),
        ));
    }
    if raw.is_empty()
        || raw.starts_with('/')
        || raw
            .chars()
            .any(|c| c == '\0' || c.is_control() || c == '\\')
    {
        return Err(ActiveLoopError::new(
            "active_loop.path.invalid",
            format!("invalid repository-relative path `{raw}`"),
        ));
    }
    let mut parts = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(ActiveLoopError::new(
                    "active_loop.path.traversal",
                    format!("path traversal `..` is forbidden in `{raw}`"),
                ));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        if raw.trim_matches('/') == "." || raw == "./" {
            return Ok(".".to_string());
        }
        return Err(ActiveLoopError::new(
            "active_loop.path.empty",
            "repository path resolved to empty",
        ));
    }
    Ok(parts.join("/"))
}

/// Validate `<owner>/<repo>` repository slug for Kiln claims.
pub fn validate_owner_repo(raw: &str) -> Result<String, ActiveLoopError> {
    let trimmed = raw.trim();
    let Some((owner, repo)) = trimmed.split_once('/') else {
        return Err(ActiveLoopError::new(
            "active_loop.kiln.invalid_repo",
            format!("expected `<owner>/<repo>`, got `{raw}`"),
        ));
    };
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return Err(ActiveLoopError::new(
            "active_loop.kiln.invalid_repo",
            format!("expected `<owner>/<repo>` with two segments, got `{raw}`"),
        ));
    }
    for segment in [owner, repo] {
        if segment.starts_with('-')
            || !segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(ActiveLoopError::new(
                "active_loop.kiln.invalid_repo",
                format!("unsafe repository identifier `{raw}`"),
            ));
        }
    }
    Ok(trimmed.to_string())
}

pub fn path_matches_unit(path: &str, unit: &str) -> bool {
    if unit == "." {
        return true;
    }
    if path == unit {
        return true;
    }
    path.strip_prefix(unit)
        .is_some_and(|rest| rest.starts_with('/'))
}

pub fn units_overlap(a: &str, b: &str) -> bool {
    if a == "." || b == "." || a == b {
        return true;
    }
    path_matches_unit(a, b) || path_matches_unit(b, a)
}

// ============================================================================
// Pillar 2A: Git-Diff Impact Projection
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffTraceLink {
    pub requirement_id: String,
    pub verb: String,
    pub path: String,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclaredVerificationCheck {
    pub check_id: String,
    pub command: String,
    pub requirements: Vec<String>,
    pub scope_paths: Vec<String>,
    pub mandatory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenAnnotationObservation {
    pub annotation_id: String,
    pub kind: String,
    pub subject: String,
    pub message: String,
    pub freshness: Freshness,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub needs_decision: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffImpactInput {
    pub change: Option<String>,
    pub diff_range: String,
    pub changed_paths: Vec<String>,
    pub trace_links: Vec<GitDiffTraceLink>,
    pub declared_checks: Vec<DeclaredVerificationCheck>,
    pub open_annotations: Vec<OpenAnnotationObservation>,
    pub footprint_units: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactedRequirement {
    pub requirement_id: String,
    pub matched_paths: Vec<String>,
    pub verbs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImpactedAnnotation {
    pub annotation_id: String,
    pub kind: String,
    pub subject: String,
    pub freshness: Freshness,
    pub stale_or_drifted: bool,
    pub needs_decision: bool,
    pub start_line: Option<usize>,
    pub end_line: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectedCheck {
    pub check_id: String,
    pub command: String,
    pub mandatory: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitDiffImpactReport {
    pub schema_version: String,
    pub change: Option<String>,
    pub diff_range: String,
    pub changed_paths: Vec<String>,
    pub impacted_requirements: Vec<ImpactedRequirement>,
    pub stale_or_drifted_annotations: Vec<ImpactedAnnotation>,
    pub open_annotations_on_changed_paths: Vec<ImpactedAnnotation>,
    pub affected_checks: Vec<AffectedCheck>,
    pub unlinked_changed_paths: Vec<String>,
    pub out_of_footprint_paths: Vec<String>,
    pub non_claims: Vec<String>,
}

/// Project changed repository paths against trace links, declared checks, and
/// open ambient annotations into a deterministic, bounded impact report.
pub fn project_git_diff_impact(
    input: &GitDiffImpactInput,
) -> Result<GitDiffImpactReport, ActiveLoopError> {
    check_bound(
        input.changed_paths.len(),
        MAX_CHANGED_PATHS,
        "changed_paths",
    )?;
    check_bound(input.trace_links.len(), MAX_TRACE_LINKS, "trace_links")?;
    check_bound(
        input.declared_checks.len(),
        MAX_DECLARED_CHECKS,
        "declared_checks",
    )?;
    check_bound(
        input.open_annotations.len(),
        MAX_OPEN_ANNOTATIONS,
        "open_annotations",
    )?;
    check_bound(
        input.footprint_units.len(),
        MAX_FOOTPRINT_UNITS,
        "footprint_units",
    )?;

    let diff_range = validate_git_diff_range(&input.diff_range)?;

    let mut changed_set = BTreeSet::new();
    for raw in &input.changed_paths {
        let norm = normalize_repo_path(raw)?;
        if norm != "." {
            changed_set.insert(norm);
        }
    }

    let mut footprint_set = BTreeSet::new();
    for unit in &input.footprint_units {
        footprint_set.insert(normalize_repo_path(unit)?);
    }

    // Group trace links matching changed files by requirement_id.
    let mut req_map: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    let mut linked_changed_paths = BTreeSet::new();
    for link in &input.trace_links {
        let link_path = normalize_repo_path(&link.path)?;
        if changed_set.contains(&link_path) {
            linked_changed_paths.insert(link_path.clone());
            let entry = req_map
                .entry(link.requirement_id.clone())
                .or_insert_with(|| (BTreeSet::new(), BTreeSet::new()));
            entry.0.insert(link_path);
            entry.1.insert(link.verb.clone());
        }
    }

    let impacted_requirements: Vec<ImpactedRequirement> = req_map
        .into_iter()
        .map(|(requirement_id, (paths, verbs))| ImpactedRequirement {
            requirement_id,
            matched_paths: paths.into_iter().collect(),
            verbs: verbs.into_iter().collect(),
        })
        .collect();
    let impacted_req_ids: BTreeSet<&str> = impacted_requirements
        .iter()
        .map(|r| r.requirement_id.as_str())
        .collect();

    let unlinked_changed_paths: Vec<String> = changed_set
        .iter()
        .filter(|path| !linked_changed_paths.contains(*path))
        .cloned()
        .collect();

    let out_of_footprint_paths: Vec<String> = if footprint_set.is_empty() {
        Vec::new()
    } else {
        changed_set
            .iter()
            .filter(|path| !footprint_set.iter().any(|u| path_matches_unit(path, u)))
            .cloned()
            .collect()
    };

    let (stale_or_drifted_annotations, open_annotations_on_changed_paths) =
        project_annotations(&changed_set, &input.open_annotations)?;

    let affected_checks = project_checks(&changed_set, &impacted_req_ids, &input.declared_checks)?;

    Ok(GitDiffImpactReport {
        schema_version: GIT_DIFF_IMPACT_SCHEMA_V1.to_string(),
        change: input.change.clone(),
        diff_range,
        changed_paths: changed_set.into_iter().collect(),
        impacted_requirements,
        stale_or_drifted_annotations,
        open_annotations_on_changed_paths,
        affected_checks,
        unlinked_changed_paths,
        out_of_footprint_paths,
        non_claims: GIT_DIFF_IMPACT_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    })
}

fn project_annotations(
    changed_set: &BTreeSet<String>,
    annotations: &[OpenAnnotationObservation],
) -> Result<(Vec<ImpactedAnnotation>, Vec<ImpactedAnnotation>), ActiveLoopError> {
    let mut on_changed = BTreeMap::<String, ImpactedAnnotation>::new();
    let mut drifted = BTreeMap::<String, ImpactedAnnotation>::new();

    for ann in annotations {
        let subject = normalize_repo_path(&ann.subject)?;
        if !changed_set.contains(&subject) {
            continue;
        }
        let stale_or_drifted = matches!(ann.freshness, Freshness::Drifted | Freshness::Missing);
        let projected = ImpactedAnnotation {
            annotation_id: ann.annotation_id.clone(),
            kind: ann.kind.clone(),
            subject: subject.clone(),
            freshness: ann.freshness.clone(),
            stale_or_drifted,
            needs_decision: ann.needs_decision,
            start_line: ann.start_line,
            end_line: ann.end_line,
            message: ann.message.clone(),
        };
        let key = format!("{}:{}:{}", subject, ann.annotation_id, ann.kind);
        on_changed.insert(key.clone(), projected.clone());
        if stale_or_drifted {
            drifted.insert(key, projected);
        }
    }

    Ok((
        drifted.into_values().collect(),
        on_changed.into_values().collect(),
    ))
}

fn project_checks(
    changed_set: &BTreeSet<String>,
    impacted_req_ids: &BTreeSet<&str>,
    checks: &[DeclaredVerificationCheck],
) -> Result<Vec<AffectedCheck>, ActiveLoopError> {
    let mut by_id: BTreeMap<String, AffectedCheck> = BTreeMap::new();
    for check in checks {
        let mut reasons = BTreeSet::new();
        for scope in &check.scope_paths {
            let norm_scope = normalize_repo_path(scope)?;
            if changed_set
                .iter()
                .any(|path| path_matches_unit(path, &norm_scope))
            {
                reasons.insert(format!("path_match:{norm_scope}"));
            }
        }
        for req in &check.requirements {
            if impacted_req_ids.contains(req.as_str()) {
                reasons.insert(format!("requirement:{req}"));
            }
        }
        if !changed_set.is_empty()
            && check.mandatory
            && check.scope_paths.is_empty()
            && check.requirements.is_empty()
        {
            reasons.insert("mandatory_repo_baseline".to_string());
        }
        if !reasons.is_empty() {
            let entry = by_id
                .entry(check.check_id.clone())
                .or_insert_with(|| AffectedCheck {
                    check_id: check.check_id.clone(),
                    command: check.command.clone(),
                    mandatory: check.mandatory,
                    reasons: Vec::new(),
                });
            let mut merged: BTreeSet<String> = entry.reasons.drain(..).collect();
            merged.extend(reasons);
            entry.reasons = merged.into_iter().collect();
        }
    }
    Ok(by_id.into_values().collect())
}

// ============================================================================
// Pillar 2B: Typed Lattice Verification DAG Emitter
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeTaskSpec {
    pub id: String,
    pub title: String,
    pub completed: bool,
    pub parallel: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeProbeSpec {
    pub id: String,
    pub command: Vec<String>,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeDagInput {
    pub change_id: String,
    pub tasks: Vec<LatticeTaskSpec>,
    pub probes: Vec<LatticeProbeSpec>,
    pub rust_crates: Vec<String>,
    pub include_octet: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeVerificationDag {
    pub schema_version: String,
    pub change_id: String,
    pub workflow_name: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub rust_crates: Vec<String>,
    pub probe_ids: Vec<String>,
    pub task_ids: Vec<String>,
    pub ncl_source: String,
    pub ncl_blake3: String,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone)]
struct DagPort {
    id: usize,
    label: String,
    type_tag: String,
}

#[derive(Debug, Clone)]
struct DagNode {
    id: usize,
    label: String,
    x: usize,
    y: usize,
    input_ports: Vec<DagPort>,
    output_ports: Vec<DagPort>,
    config: DagNodeConfig,
}

#[derive(Debug, Clone)]
enum DagNodeConfig {
    Shell {
        command: String,
    },
    Condition {
        branches: Vec<(String, String)>,
    },
    Merge {
        policy: String,
        required_inputs: Vec<String>,
    },
}

struct DagBuilder {
    next_node_id: usize,
    next_port_id: usize,
    nodes: Vec<DagNode>,
    edges: Vec<(usize, usize)>,
}

impl DagBuilder {
    fn new() -> Self {
        Self {
            next_node_id: 1,
            next_port_id: 100,
            nodes: Vec::new(),
            edges: Vec::new(),
        }
    }

    fn alloc_port(&mut self, label: impl Into<String>, type_tag: impl Into<String>) -> DagPort {
        let id = self.next_port_id;
        self.next_port_id += 1;
        DagPort {
            id,
            label: label.into(),
            type_tag: type_tag.into(),
        }
    }

    fn add_shell(
        &mut self,
        label: impl Into<String>,
        command: String,
        x: usize,
        y: usize,
    ) -> usize {
        let id = self.next_node_id;
        self.next_node_id += 1;
        let stdin = self.alloc_port("stdin", "string");
        let stdout = self.alloc_port("stdout", "string");
        let stderr = self.alloc_port("stderr", "string");
        let exit = self.alloc_port("exit", "exitcode");
        self.nodes.push(DagNode {
            id,
            label: label.into(),
            x,
            y,
            input_ports: vec![stdin],
            output_ports: vec![stdout, stderr, exit],
            config: DagNodeConfig::Shell { command },
        });
        id
    }

    fn add_condition(
        &mut self,
        label: impl Into<String>,
        branches: Vec<(String, String)>,
        x: usize,
        y: usize,
    ) -> usize {
        let id = self.next_node_id;
        self.next_node_id += 1;
        let input = self.alloc_port("input", "any");
        let mut output_ports = Vec::with_capacity(branches.len());
        for (branch_label, _) in &branches {
            output_ports.push(self.alloc_port(branch_label.clone(), "any"));
        }
        self.nodes.push(DagNode {
            id,
            label: label.into(),
            x,
            y,
            input_ports: vec![input],
            output_ports,
            config: DagNodeConfig::Condition { branches },
        });
        id
    }

    fn add_merge(
        &mut self,
        label: impl Into<String>,
        policy: impl Into<String>,
        required_inputs: Vec<String>,
        x: usize,
        y: usize,
    ) -> usize {
        let id = self.next_node_id;
        self.next_node_id += 1;
        let mut input_ports = Vec::with_capacity(required_inputs.len());
        for input_label in &required_inputs {
            input_ports.push(self.alloc_port(input_label.clone(), "any"));
        }
        let merged = self.alloc_port("merged", "any");
        self.nodes.push(DagNode {
            id,
            label: label.into(),
            x,
            y,
            input_ports,
            output_ports: vec![merged],
            config: DagNodeConfig::Merge {
                policy: policy.into(),
                required_inputs,
            },
        });
        id
    }

    fn output_port_id(&self, node_id: usize, label: &str) -> usize {
        self.nodes
            .iter()
            .find(|n| n.id == node_id)
            .and_then(|n| n.output_ports.iter().find(|p| p.label == label))
            .map(|p| p.id)
            .unwrap_or(0)
    }

    fn input_port_id(&self, node_id: usize, label: &str) -> usize {
        self.nodes
            .iter()
            .find(|n| n.id == node_id)
            .and_then(|n| n.input_ports.iter().find(|p| p.label == label))
            .map(|p| p.id)
            .unwrap_or(0)
    }

    fn connect(&mut self, from_node: usize, from_port: &str, to_node: usize, to_port: &str) {
        let source = self.output_port_id(from_node, from_port);
        let target = self.input_port_id(to_node, to_port);
        self.edges.push((source, target));
    }
}

/// Generate a deterministic, contract-validated Lattice Nickel verification DAG
/// calling compiled Rust/Nix CLIs directly with `Condition` and `Merge(All)` nodes.
pub fn generate_lattice_verification_dag(
    input: &LatticeDagInput,
) -> Result<LatticeVerificationDag, ActiveLoopError> {
    validate_slug(&input.change_id, "change_id")?;
    check_bound(input.tasks.len(), MAX_TASKS, "tasks")?;
    check_bound(input.probes.len(), MAX_PROBES, "probes")?;
    check_bound(input.rust_crates.len(), MAX_RUST_CRATES, "rust_crates")?;

    let mut crate_set = BTreeSet::new();
    for krate in &input.rust_crates {
        validate_slug(krate, "rust_crate")?;
        crate_set.insert(krate.clone());
    }
    let rust_crates: Vec<String> = crate_set.into_iter().collect();

    let mut probe_map = BTreeMap::new();
    for probe in &input.probes {
        validate_slug(&probe.id, "probe_id")?;
        if probe.command.is_empty() {
            return Err(ActiveLoopError::new(
                "active_loop.lattice.empty_probe_command",
                format!("probe `{}` must declare a non-empty command argv", probe.id),
            ));
        }
        let cmd = join_safe_command(&probe.command)?;
        probe_map.insert(probe.id.clone(), (cmd, probe.description.clone()));
    }
    let probe_ids: Vec<String> = probe_map.keys().cloned().collect();

    let mut task_ids = Vec::with_capacity(input.tasks.len());
    for task in &input.tasks {
        validate_slug(&task.id, "task_id")?;
        task_ids.push(task.id.clone());
    }
    task_ids.sort();
    task_ids.dedup();

    let workflow_name = format!("cairn-verify-{}", input.change_id);
    let mut dag = DagBuilder::new();
    let mut merge_branches: Vec<(String, usize, &'static str)> = Vec::new();
    let mut row = 0usize;

    // 1. cairn validate -> condition (eq:0 -> pass) -> merge_all
    let validate_node = dag.add_shell(
        "cairn_validate",
        "cairn validate --root .".to_string(),
        0,
        row * 120,
    );
    let validate_cond = dag.add_condition(
        "validate_exit_gate",
        vec![("pass".to_string(), "eq:0".to_string())],
        280,
        row * 120,
    );
    dag.connect(validate_node, "exit", validate_cond, "input");
    merge_branches.push(("validate".to_string(), validate_cond, "pass"));
    row += 1;

    // 2. cairn gate tasks <change> -> condition (eq:0 -> pass) -> merge_all
    let gate_node = dag.add_shell(
        "cairn_gate_tasks",
        format!("cairn gate tasks {} --root .", input.change_id),
        0,
        row * 120,
    );
    let gate_cond = dag.add_condition(
        "gate_tasks_exit_gate",
        vec![("pass".to_string(), "eq:0".to_string())],
        280,
        row * 120,
    );
    dag.connect(gate_node, "exit", gate_cond, "input");
    merge_branches.push(("gate_tasks".to_string(), gate_cond, "pass"));
    row += 1;

    // 3. Per-crate `cargo test -p <crate>` branches
    for krate in &rust_crates {
        let test_node = dag.add_shell(
            format!("cargo_test_{krate}"),
            format!("cargo test -p {krate}"),
            0,
            row * 120,
        );
        merge_branches.push((format!("crate_{krate}"), test_node, "exit"));
        row += 1;
    }

    // 4. Optional `cargo octet` lint branch
    if input.include_octet {
        let octet_node = dag.add_shell(
            "cargo_octet",
            "cargo octet --workspace --all-targets".to_string(),
            0,
            row * 120,
        );
        merge_branches.push(("octet".to_string(), octet_node, "exit"));
        row += 1;
    }

    // 5. Declared probes / checks
    for (probe_id, (cmd, _desc)) in &probe_map {
        let probe_node = dag.add_shell(format!("probe_{probe_id}"), cmd.clone(), 0, row * 120);
        merge_branches.push((format!("probe_{probe_id}"), probe_node, "exit"));
        row += 1;
    }

    // 6. Native Merge(All) fan-in node
    let required_inputs: Vec<String> = merge_branches
        .iter()
        .map(|(label, _, _)| label.clone())
        .collect();
    let merge_y = (row.saturating_sub(1) * 120) / 2;
    let merge_node = dag.add_merge(
        "verification_merge_all",
        "all",
        required_inputs,
        560,
        merge_y,
    );
    for (branch_label, src_node, src_port) in &merge_branches {
        dag.connect(*src_node, src_port, merge_node, branch_label);
    }

    // 7. Downstream readiness check after Merge(All)
    let readiness_node = dag.add_shell(
        "cairn_readiness",
        format!("cairn readiness {} --root . --format json", input.change_id),
        840,
        merge_y,
    );
    dag.connect(merge_node, "merged", readiness_node, "stdin");

    let ncl_source = render_lattice_ncl(
        &workflow_name,
        &input.change_id,
        &task_ids,
        &rust_crates,
        &probe_ids,
        &dag,
    );
    let ncl_blake3 = blake3_hex(ncl_source.as_bytes());

    Ok(LatticeVerificationDag {
        schema_version: LATTICE_VERIFICATION_DAG_SCHEMA_V1.to_string(),
        change_id: input.change_id.clone(),
        workflow_name,
        node_count: dag.nodes.len(),
        edge_count: dag.edges.len(),
        rust_crates,
        probe_ids,
        task_ids,
        ncl_source,
        ncl_blake3,
        non_claims: LATTICE_DAG_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    })
}

fn validate_slug(value: &str, field: &str) -> Result<(), ActiveLoopError> {
    if value.is_empty() || value.len() > 128 {
        return Err(ActiveLoopError::new(
            "active_loop.invalid_identifier",
            format!("{field} must be 1..=128 characters"),
        ));
    }
    if value.starts_with('-')
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ActiveLoopError::new(
            "active_loop.invalid_identifier",
            format!("invalid {field} `{value}`"),
        ));
    }
    Ok(())
}

fn join_safe_command(argv: &[String]) -> Result<String, ActiveLoopError> {
    let mut parts = Vec::with_capacity(argv.len());
    for arg in argv {
        if arg.is_empty() || arg.chars().any(|c| c == '\0' || c.is_control()) {
            return Err(ActiveLoopError::new(
                "active_loop.lattice.unsafe_command",
                "command argument cannot be empty or contain NUL/control chars",
            ));
        }
        if arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '='))
        {
            parts.push(arg.clone());
        } else {
            let escaped = arg.replace('\'', "'\"'\"'");
            parts.push(format!("'{escaped}'"));
        }
    }
    Ok(parts.join(" "))
}

fn nickel_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn render_lattice_ncl(
    workflow_name: &str,
    change_id: &str,
    task_ids: &[String],
    rust_crates: &[String],
    probe_ids: &[String],
    dag: &DagBuilder,
) -> String {
    let mut out = String::new();
    out.push_str(
        "# Generated by Cairn (`cairn workflow lattice-dag`) — typed Lattice Nickel DAG.\n",
    );
    out.push_str("let Port = { id | Number, label | String, type_tag | String } in\n");
    out.push_str("let Node = { id | Number, label | String, x | Number, y | Number, input_ports | Array Port, output_ports | Array Port } in\n");
    out.push_str("let Edge = { source | Number, target | Number } in\n");
    out.push_str("let EnvVar = { key | String, value | String } in\n");
    out.push_str("let SecretEnvVar = { name | String, provider | String, key | String, field | Array String, value | optional | Dyn } in\n");
    out.push_str("let ConditionBranch = { label | String, predicate | String } in\n");
    out.push_str(
        "let SubworkflowInputMapping = { parent_input | String, child_input | String } in\n",
    );
    out.push_str(
        "let SubworkflowOutputMapping = { child_output | String, parent_output | String } in\n",
    );
    out.push_str("let NodeConfig = { node_id | Number, kind | String, runtime_kind | String, runtime_key | String, effect_policy | String, cache_policy | String, retry_policy | String, artifact_policy | String, command | String, cwd | Array String, env | Array EnvVar, secret_env | Array SecretEnvVar, http_method | String, url | String, headers | Array EnvVar, body | Array String, file_operation | String, file_path | String, file_content | Array String, overwrite | Bool, allowed_roots | Array String, image_path | String, image_allowed_roots | Array String, image_max_bytes | Number, agent_target | String, agent_prompt | String, agent_prompt_file | Array String, agent_output_mode | String, agent_model_hint | Array String, agent_tool_policy | String, agent_context_refs | Array String, agent_cwd | Array String, agent_session | Array String, condition_branches | Array ConditionBranch | default = [], merge_policy | String | default = \"\", merge_required_inputs | Array String | default = [], subworkflow_name | String | default = \"\", subworkflow_input_mappings | Array SubworkflowInputMapping | default = [], subworkflow_output_mappings | Array SubworkflowOutputMapping | default = [], timeout_secs | Number, pipe_stdin | Bool } in\n");
    out.push_str("let TriggerInputBinding = { input_label | String, source_kind | String, source_name | String, type_tag | String, required | Bool } in\n");
    out.push_str("let Trigger = { id | String, workflow_name | String, enabled | Bool, kind | String, webhook_method | String, webhook_path | String, webhook_content_types | Array String, auth_kind | String, auth_provider | String, auth_key | String, auth_field | Array String, auth_header | String, schedule_interval_secs | Number, schedule_next_run_epoch_ms | Number, schedule_missed_run_policy | String, input_bindings | Array TriggerInputBinding, overlap_policy | String, idempotency_policy | String, idempotency_json_pointer | String } in\n");
    out.push_str("let Meta = { name | String, description | String, created | String, modified | String } in\n");
    out.push_str("let Workflow = { meta | Meta, nodes | Array Node, edges | Array Edge, configs | Array NodeConfig, triggers | Array Trigger } in\n");
    out.push_str("let node_defaults = {\n");
    out.push_str("  runtime_kind | default = \"local\",\n");
    out.push_str("  runtime_key | default = \"rust-cli\",\n");
    out.push_str("  effect_policy | default = \"read_only\",\n");
    out.push_str("  cache_policy | default = \"none\",\n");
    out.push_str("  retry_policy | default = \"none\",\n");
    out.push_str("  artifact_policy | default = \"none\",\n");
    out.push_str("  command | default = \"\",\n");
    out.push_str("  cwd | default = [],\n");
    out.push_str("  env | default = [],\n");
    out.push_str("  secret_env | default = [],\n");
    out.push_str("  http_method | default = \"\",\n");
    out.push_str("  url | default = \"\",\n");
    out.push_str("  headers | default = [],\n");
    out.push_str("  body | default = [],\n");
    out.push_str("  file_operation | default = \"\",\n");
    out.push_str("  file_path | default = \"\",\n");
    out.push_str("  file_content | default = [],\n");
    out.push_str("  overwrite | default = false,\n");
    out.push_str("  allowed_roots | default = [],\n");
    out.push_str("  image_path | default = \"\",\n");
    out.push_str("  image_allowed_roots | default = [],\n");
    out.push_str("  image_max_bytes | default = 0,\n");
    out.push_str("  agent_target | default = \"\",\n");
    out.push_str("  agent_prompt | default = \"\",\n");
    out.push_str("  agent_prompt_file | default = [],\n");
    out.push_str("  agent_output_mode | default = \"\",\n");
    out.push_str("  agent_model_hint | default = [],\n");
    out.push_str("  agent_tool_policy | default = \"\",\n");
    out.push_str("  agent_context_refs | default = [],\n");
    out.push_str("  agent_cwd | default = [],\n");
    out.push_str("  agent_session | default = [],\n");
    out.push_str("  condition_branches | default = [],\n");
    out.push_str("  merge_policy | default = \"\",\n");
    out.push_str("  merge_required_inputs | default = [],\n");
    out.push_str("  subworkflow_name | default = \"\",\n");
    out.push_str("  subworkflow_input_mappings | default = [],\n");
    out.push_str("  subworkflow_output_mappings | default = [],\n");
    out.push_str("  timeout_secs | default = 300,\n");
    out.push_str("  pipe_stdin | default = false,\n");
    out.push_str("} in\n");
    out.push_str("let shell_node = fun id cmd => node_defaults & { node_id = id, kind = \"shell\", command = cmd } in\n");

    let desc = format!(
        "Cairn verification DAG for `{change_id}` (tasks={}, crates={}, probes={})",
        task_ids.len(),
        rust_crates.len(),
        probe_ids.len()
    );
    out.push_str("({\n");
    out.push_str("  meta = {\n");
    out.push_str(&format!("    name = {},\n", nickel_quote(workflow_name)));
    out.push_str(&format!("    description = {},\n", nickel_quote(&desc)));
    out.push_str("    created = \"1970-01-01T00:00:00Z\",\n");
    out.push_str("    modified = \"1970-01-01T00:00:00Z\",\n");
    out.push_str("  },\n");

    out.push_str("  nodes = [\n");
    for node in &dag.nodes {
        out.push_str("    {\n");
        out.push_str(&format!("      id = {},\n", node.id));
        out.push_str(&format!("      label = {},\n", nickel_quote(&node.label)));
        out.push_str(&format!("      x = {},\n", node.x));
        out.push_str(&format!("      y = {},\n", node.y));
        out.push_str("      input_ports = [\n");
        for port in &node.input_ports {
            out.push_str(&format!(
                "        {{ id = {}, label = {}, type_tag = {} }},\n",
                port.id,
                nickel_quote(&port.label),
                nickel_quote(&port.type_tag),
            ));
        }
        out.push_str("      ],\n");
        out.push_str("      output_ports = [\n");
        for port in &node.output_ports {
            out.push_str(&format!(
                "        {{ id = {}, label = {}, type_tag = {} }},\n",
                port.id,
                nickel_quote(&port.label),
                nickel_quote(&port.type_tag),
            ));
        }
        out.push_str("      ],\n");
        out.push_str("    },\n");
    }
    out.push_str("  ],\n");

    out.push_str("  edges = [\n");
    for (src, dst) in &dag.edges {
        out.push_str(&format!("    {{ source = {src}, target = {dst} }},\n"));
    }
    out.push_str("  ],\n");

    out.push_str("  configs = [\n");
    for node in &dag.nodes {
        match &node.config {
            DagNodeConfig::Shell { command } => {
                out.push_str(&format!(
                    "    shell_node {} {},\n",
                    node.id,
                    nickel_quote(command)
                ));
            }
            DagNodeConfig::Condition { branches } => {
                out.push_str(&format!(
                    "    node_defaults & {{\n      node_id = {},\n      kind = \"condition\",\n      runtime_kind = \"builtin\",\n      runtime_key = \"condition\",\n      condition_branches = [\n",
                    node.id
                ));
                for (label, predicate) in branches {
                    out.push_str(&format!(
                        "        {{ label = {}, predicate = {} }},\n",
                        nickel_quote(label),
                        nickel_quote(predicate),
                    ));
                }
                out.push_str("      ],\n      timeout_secs = 0,\n    },\n");
            }
            DagNodeConfig::Merge {
                policy,
                required_inputs,
            } => {
                let req_list = required_inputs
                    .iter()
                    .map(|s| nickel_quote(s))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!(
                    "    node_defaults & {{\n      node_id = {},\n      kind = \"merge\",\n      runtime_kind = \"builtin\",\n      runtime_key = \"merge\",\n      merge_policy = {},\n      merge_required_inputs = [{}],\n      timeout_secs = 0,\n    }},\n",
                    node.id,
                    nickel_quote(policy),
                    req_list
                ));
            }
        }
    }
    out.push_str("  ],\n");
    out.push_str("  triggers = [],\n");
    out.push_str("}) | Workflow\n");
    out
}

// ============================================================================
// Pillar 2C: Kiln Claim-Scope Synthesizer
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimUnitsManifest {
    pub schema_version: u64,
    pub units: Vec<String>,
    pub generated: Vec<String>,
    pub shared_append: Vec<String>,
}

impl ClaimUnitsManifest {
    /// Standard fallback when `.cairn/claim-units.ncl` is absent.
    pub fn standard_crate_fallback() -> Self {
        Self {
            schema_version: 1,
            units: vec![
                "crates/*".to_string(),
                "packages/*".to_string(),
                "docs".to_string(),
                "nix".to_string(),
                "fixtures".to_string(),
                "tools".to_string(),
                ".cairn/changes/*".to_string(),
                ".cairn/specs/*".to_string(),
            ],
            generated: vec!["Cargo.lock".to_string(), "flake.lock".to_string()],
            shared_append: vec!["Cargo.toml".to_string(), "flake.nix".to_string()],
        }
    }
}

/// Pure parser for `.cairn/claim-units.ncl` schema v1 records.
pub fn parse_claim_units_ncl(source: &str) -> Result<ClaimUnitsManifest, ActiveLoopError> {
    let stripped = strip_ncl_comments(source);
    let record_body = extract_first_record_body(&stripped)?;
    let schema_version = parse_ncl_u64_field(record_body, "schema_version")?;
    if schema_version != 1 {
        return Err(ActiveLoopError::new(
            "active_loop.claim_units.unsupported_schema",
            format!("unsupported claim-units schema_version `{schema_version}` (expected 1)"),
        ));
    }
    let units = parse_ncl_string_array_field(record_body, "units")?;
    let generated = parse_ncl_string_array_field(record_body, "generated")?;
    let shared_append = parse_ncl_string_array_field(record_body, "shared_append")?;

    Ok(ClaimUnitsManifest {
        schema_version,
        units,
        generated,
        shared_append,
    })
}

fn strip_ncl_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for line in source.lines() {
        let mut in_string = false;
        let mut escaped = false;
        for ch in line.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
                continue;
            }
            if in_string {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                out.push(ch);
                continue;
            }
            if ch == '"' {
                in_string = true;
                out.push(ch);
            } else if ch == '#' {
                break;
            } else {
                out.push(ch);
            }
        }
        out.push('\n');
    }
    out
}

fn extract_first_record_body(text: &str) -> Result<&str, ActiveLoopError> {
    let mut start_idx = None;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start_idx = Some(idx + 1);
                }
                depth += 1;
            }
            '}' => {
                if depth == 0 {
                    return Err(ActiveLoopError::new(
                        "active_loop.claim_units.parse",
                        "unexpected `}` in claim-units.ncl",
                    ));
                }
                depth -= 1;
                if depth == 0 {
                    let start = start_idx.ok_or_else(|| {
                        ActiveLoopError::new(
                            "active_loop.claim_units.parse",
                            "missing `{` in claim-units.ncl",
                        )
                    })?;
                    return Ok(&text[start..idx]);
                }
            }
            _ => {}
        }
    }
    Err(ActiveLoopError::new(
        "active_loop.claim_units.parse",
        "unterminated top-level record in claim-units.ncl",
    ))
}

fn find_field_rhs<'a>(body: &'a str, field: &str) -> Result<&'a str, ActiveLoopError> {
    let mut pos = 0usize;
    let bytes = body.as_bytes();
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b',') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let ident_start = pos;
        while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
            pos += 1;
        }
        let key = &body[ident_start..pos];
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos < bytes.len() && bytes[pos] == b'=' {
            pos += 1;
            let rhs_start = pos;
            let rhs_end = skip_value(body, pos)?;
            if key == field {
                return Ok(body[rhs_start..rhs_end].trim());
            }
            pos = rhs_end;
        } else {
            return Err(ActiveLoopError::new(
                "active_loop.claim_units.parse",
                format!("malformed field assignment near `{key}` in claim-units.ncl"),
            ));
        }
    }
    Err(ActiveLoopError::new(
        "active_loop.claim_units.missing_field",
        format!("missing required field `{field}` in claim-units.ncl"),
    ))
}

fn skip_value(body: &str, mut pos: usize) -> Result<usize, ActiveLoopError> {
    let bytes = body.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() {
        return Err(ActiveLoopError::new(
            "active_loop.claim_units.parse",
            "unexpected end of record while parsing value",
        ));
    }
    if bytes[pos] == b'[' {
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        while pos < bytes.len() {
            let b = bytes[pos];
            if escaped {
                escaped = false;
            } else if in_string {
                if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                }
            } else if b == b'"' {
                in_string = true;
            } else if b == b'[' {
                depth += 1;
            } else if b == b']' {
                depth -= 1;
                if depth == 0 {
                    return Ok(pos + 1);
                }
            }
            pos += 1;
        }
        return Err(ActiveLoopError::new(
            "active_loop.claim_units.parse",
            "unterminated array in claim-units.ncl",
        ));
    }
    while pos < bytes.len() && bytes[pos] != b',' && !bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    Ok(pos)
}

fn parse_ncl_u64_field(body: &str, field: &str) -> Result<u64, ActiveLoopError> {
    let rhs = find_field_rhs(body, field)?;
    rhs.parse::<u64>().map_err(|_| {
        ActiveLoopError::new(
            "active_loop.claim_units.parse",
            format!("field `{field}` must be an integer, got `{rhs}`"),
        )
    })
}

fn parse_ncl_string_array_field(body: &str, field: &str) -> Result<Vec<String>, ActiveLoopError> {
    let rhs = find_field_rhs(body, field)?;
    if !rhs.starts_with('[') || !rhs.ends_with(']') {
        return Err(ActiveLoopError::new(
            "active_loop.claim_units.parse",
            format!("field `{field}` must be an array of strings"),
        ));
    }
    let inner = &rhs[1..rhs.len() - 1];
    let mut items = Vec::new();
    let mut chars = inner.char_indices().peekable();
    while let Some(&(_, ch)) = chars.peek() {
        if ch.is_ascii_whitespace() || ch == ',' {
            chars.next();
            continue;
        }
        if ch != '"' {
            return Err(ActiveLoopError::new(
                "active_loop.claim_units.parse",
                format!("expected string literal in `{field}`"),
            ));
        }
        chars.next();
        let mut s = String::new();
        let mut escaped = false;
        let mut closed = false;
        for (_, c) in chars.by_ref() {
            if escaped {
                match c {
                    'n' => s.push('\n'),
                    'r' => s.push('\r'),
                    't' => s.push('\t'),
                    '\\' => s.push('\\'),
                    '"' => s.push('"'),
                    other => s.push(other),
                }
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                closed = true;
                break;
            } else {
                s.push(c);
            }
        }
        if !closed {
            return Err(ActiveLoopError::new(
                "active_loop.claim_units.parse",
                format!("unterminated string literal in `{field}`"),
            ));
        }
        items.push(s);
    }
    Ok(items)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConcurrentChangeFootprint {
    pub change_id: String,
    pub footprint_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeDependencyLink {
    pub dependent: String,
    pub dependency: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KilnClaimSynthesisInput {
    pub repo: String,
    pub target_change: String,
    pub target_footprint: Vec<String>,
    pub manifest: ClaimUnitsManifest,
    pub other_changes: Vec<ConcurrentChangeFootprint>,
    pub dependency_edges: Vec<ChangeDependencyLink>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KilnOverlapConflict {
    pub other_change: String,
    pub target_unit: String,
    pub other_unit: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KilnClaimSynthesisReport {
    pub schema_version: String,
    pub repo: String,
    pub target_change: String,
    pub exclusive_units: Vec<String>,
    pub kiln_scopes: Vec<String>,
    pub kiln_fleet_claim_args: Vec<String>,
    pub shared_append_paths: Vec<String>,
    pub excluded_generated_paths: Vec<String>,
    pub unmapped_paths: Vec<String>,
    pub conflicts: Vec<KilnOverlapConflict>,
    pub has_conflicts: bool,
    pub non_claims: Vec<String>,
}

/// Map declared change footprints using `.cairn/claim-units.ncl` patterns into
/// narrow `<owner>/<repo> <unit>` Kiln claim scopes and detect pre-dispatch
/// conflicts against concurrent open changes (respecting `depends_on` edges).
pub fn synthesize_kiln_claim_scopes(
    input: &KilnClaimSynthesisInput,
) -> Result<KilnClaimSynthesisReport, ActiveLoopError> {
    let repo = validate_owner_repo(&input.repo)?;
    validate_slug(&input.target_change, "target_change")?;
    check_bound(
        input.target_footprint.len(),
        MAX_FOOTPRINT_UNITS,
        "target_footprint",
    )?;
    check_bound(
        input.other_changes.len(),
        MAX_CONCURRENT_CHANGES,
        "other_changes",
    )?;

    let target_classified = classify_footprint(&input.target_footprint, &input.manifest)?;

    // Build transitive dependency reachability graph.
    let mut adj: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for edge in &input.dependency_edges {
        adj.entry(edge.dependent.as_str())
            .or_default()
            .insert(edge.dependency.as_str());
    }

    let mut conflicts = Vec::new();
    for other in &input.other_changes {
        if other.change_id == input.target_change {
            continue;
        }
        if has_dep_path(&adj, &input.target_change, &other.change_id)
            || has_dep_path(&adj, &other.change_id, &input.target_change)
        {
            continue;
        }
        check_bound(
            other.footprint_paths.len(),
            MAX_FOOTPRINT_UNITS,
            "other_change.footprint_paths",
        )?;
        let other_classified = classify_footprint(&other.footprint_paths, &input.manifest)?;
        let mut seen_pairs = BTreeSet::new();
        for target_unit in &target_classified.exclusive_units {
            for other_unit in &other_classified.exclusive_units {
                if units_overlap(target_unit, other_unit)
                    && seen_pairs.insert((target_unit.clone(), other_unit.clone()))
                {
                    let scope_unit = if target_unit == "." || other_unit == "." {
                        ".".to_string()
                    } else if path_matches_unit(target_unit, other_unit) {
                        other_unit.clone()
                    } else {
                        target_unit.clone()
                    };
                    conflicts.push(KilnOverlapConflict {
                        other_change: other.change_id.clone(),
                        target_unit: target_unit.clone(),
                        other_unit: other_unit.clone(),
                        scope: format!("{repo} {scope_unit}"),
                    });
                }
            }
        }
    }
    conflicts.sort_by(|a, b| {
        (&a.other_change, &a.target_unit, &a.other_unit).cmp(&(
            &b.other_change,
            &b.target_unit,
            &b.other_unit,
        ))
    });

    let kiln_scopes: Vec<String> = target_classified
        .exclusive_units
        .iter()
        .map(|unit| format!("{repo} {unit}"))
        .collect();

    let mut kiln_fleet_claim_args = Vec::new();
    if !kiln_scopes.is_empty() {
        kiln_fleet_claim_args.push("claim".to_string());
        for scope in &kiln_scopes {
            kiln_fleet_claim_args.push("--scope".to_string());
            kiln_fleet_claim_args.push(scope.clone());
        }
    }

    let has_conflicts = !conflicts.is_empty();
    Ok(KilnClaimSynthesisReport {
        schema_version: KILN_CLAIM_SYNTHESIS_SCHEMA_V1.to_string(),
        repo,
        target_change: input.target_change.clone(),
        exclusive_units: target_classified.exclusive_units,
        kiln_scopes,
        kiln_fleet_claim_args,
        shared_append_paths: target_classified.shared_append_paths,
        excluded_generated_paths: target_classified.excluded_generated_paths,
        unmapped_paths: target_classified.unmapped_paths,
        conflicts,
        has_conflicts,
        non_claims: KILN_SYNTHESIS_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    })
}

struct ClassifiedFootprint {
    exclusive_units: Vec<String>,
    shared_append_paths: Vec<String>,
    excluded_generated_paths: Vec<String>,
    unmapped_paths: Vec<String>,
}

fn classify_footprint(
    raw_paths: &[String],
    manifest: &ClaimUnitsManifest,
) -> Result<ClassifiedFootprint, ActiveLoopError> {
    let mut exclusive = BTreeSet::new();
    let mut shared_append = BTreeSet::new();
    let mut generated = BTreeSet::new();
    let mut unmapped = BTreeSet::new();

    for raw in raw_paths {
        let norm = normalize_repo_path(raw)?;
        if manifest
            .generated
            .iter()
            .any(|pat| match_glob_or_prefix(&norm, pat))
        {
            generated.insert(norm);
            continue;
        }
        if manifest
            .shared_append
            .iter()
            .any(|pat| match_glob_or_prefix(&norm, pat))
        {
            shared_append.insert(norm);
            continue;
        }
        if let Some(unit) = resolve_claim_unit(&norm, &manifest.units) {
            exclusive.insert(unit);
        } else {
            let fallback = fallback_two_segment_unit(&norm);
            exclusive.insert(fallback.clone());
            unmapped.insert(norm);
        }
    }

    Ok(ClassifiedFootprint {
        exclusive_units: exclusive.into_iter().collect(),
        shared_append_paths: shared_append.into_iter().collect(),
        excluded_generated_paths: generated.into_iter().collect(),
        unmapped_paths: unmapped.into_iter().collect(),
    })
}

fn match_glob_or_prefix(path: &str, pattern: &str) -> bool {
    if pattern == path {
        return true;
    }
    if let Some((prefix, suffix)) = pattern.split_once('*') {
        if suffix.is_empty() {
            return path.starts_with(prefix);
        }
        if let Some(rest) = path.strip_prefix(prefix) {
            return rest.ends_with(suffix) && !rest[..rest.len() - suffix.len()].contains('/');
        }
        return false;
    }
    path_matches_unit(path, pattern)
}

fn resolve_claim_unit(path: &str, units: &[String]) -> Option<String> {
    if path == "." {
        return Some(".".to_string());
    }
    let mut matches: Vec<String> = Vec::new();
    for unit_pat in units {
        if let Some(prefix) = unit_pat.strip_suffix("/*") {
            if let Some(rest) = path.strip_prefix(&format!("{prefix}/")) {
                if let Some(seg) = rest.split('/').next().filter(|s| !s.is_empty()) {
                    matches.push(format!("{prefix}/{seg}"));
                }
            }
        } else if path_matches_unit(path, unit_pat) {
            matches.push(unit_pat.clone());
        }
    }
    matches.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    matches.into_iter().next()
}

fn fallback_two_segment_unit(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').collect();
    match segments.as_slice() {
        [] => ".".to_string(),
        [only] => (*only).to_string(),
        [first, second, ..] if *first == "crates" || *first == "packages" || *first == "apps" => {
            format!("{first}/{second}")
        }
        [first, ..] => (*first).to_string(),
    }
}

fn has_dep_path(adj: &BTreeMap<&str, BTreeSet<&str>>, start: &str, target: &str) -> bool {
    let mut visited = BTreeSet::new();
    let mut stack = vec![start];
    while let Some(node) = stack.pop() {
        if let Some(neighbors) = adj.get(node) {
            for &next in neighbors {
                if next == target {
                    return true;
                }
                if visited.insert(next) {
                    stack.push(next);
                }
            }
        }
    }
    false
}

fn check_bound(len: usize, max: usize, label: &str) -> Result<(), ActiveLoopError> {
    if len > max {
        return Err(ActiveLoopError::new(
            "active_loop.bounds_exceeded",
            format!("{label} count {len} exceeds maximum bound {max}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_git_diff_range_and_rejects_flag_injection() {
        assert_eq!(validate_git_diff_range("HEAD").unwrap(), "HEAD");
        assert_eq!(
            validate_git_diff_range("HEAD~1..HEAD").unwrap(),
            "HEAD~1..HEAD"
        );
        assert_eq!(
            validate_git_diff_range("main...feature/foo").unwrap(),
            "main...feature/foo"
        );

        for bad in [
            "",
            "-p",
            "--output=/tmp/x",
            "--exec=sh",
            "HEAD --stat",
            "HEAD\0",
            "HEAD\nfoo",
            "foo\\bar",
        ] {
            assert!(
                validate_git_diff_range(bad).is_err(),
                "expected rejection for `{bad}`"
            );
        }
    }

    #[test]
    fn projects_git_diff_impact_deterministically() {
        let input = GitDiffImpactInput {
            change: Some("demo".to_string()),
            diff_range: "HEAD~1..HEAD".to_string(),
            changed_paths: vec![
                "./crates/cairn-core/src/lib.rs".to_string(),
                "crates/cairn-cli/src/main.rs".to_string(),
                "docs/unlinked.md".to_string(),
            ],
            trace_links: vec![
                GitDiffTraceLink {
                    requirement_id: "cairn.core.purity".to_string(),
                    verb: "impl".to_string(),
                    path: "crates/cairn-core/src/lib.rs".to_string(),
                    line: 10,
                },
                GitDiffTraceLink {
                    requirement_id: "cairn.unrelated".to_string(),
                    verb: "verify".to_string(),
                    path: "crates/cairn-core/src/other.rs".to_string(),
                    line: 20,
                },
            ],
            declared_checks: vec![
                DeclaredVerificationCheck {
                    check_id: "core-tests".to_string(),
                    command: "cargo test -p cairn-core".to_string(),
                    requirements: vec!["cairn.core.purity".to_string()],
                    scope_paths: vec!["crates/cairn-core".to_string()],
                    mandatory: true,
                },
                DeclaredVerificationCheck {
                    check_id: "docs-only".to_string(),
                    command: "cairn validate".to_string(),
                    requirements: vec![],
                    scope_paths: vec!["fixtures".to_string()],
                    mandatory: false,
                },
            ],
            open_annotations: vec![
                OpenAnnotationObservation {
                    annotation_id: "ann-1".to_string(),
                    kind: "blocker".to_string(),
                    subject: "crates/cairn-core/src/lib.rs".to_string(),
                    message: "span changed".to_string(),
                    freshness: Freshness::Drifted,
                    start_line: Some(1),
                    end_line: Some(5),
                    needs_decision: false,
                },
                OpenAnnotationObservation {
                    annotation_id: "ann-2".to_string(),
                    kind: "note".to_string(),
                    subject: "crates/cairn-core/src/other.rs".to_string(),
                    message: "untouched file".to_string(),
                    freshness: Freshness::Drifted,
                    start_line: Some(1),
                    end_line: Some(2),
                    needs_decision: false,
                },
            ],
            footprint_units: vec!["crates/cairn-core".to_string()],
        };

        let report = project_git_diff_impact(&input).expect("impact report");
        assert_eq!(report.schema_version, GIT_DIFF_IMPACT_SCHEMA_V1);
        assert_eq!(report.impacted_requirements.len(), 1);
        assert_eq!(
            report.impacted_requirements[0].requirement_id,
            "cairn.core.purity"
        );
        assert_eq!(report.stale_or_drifted_annotations.len(), 1);
        assert_eq!(
            report.stale_or_drifted_annotations[0].annotation_id,
            "ann-1"
        );
        assert_eq!(report.affected_checks.len(), 1);
        assert_eq!(report.affected_checks[0].check_id, "core-tests");
        assert_eq!(
            report.unlinked_changed_paths,
            vec![
                "crates/cairn-cli/src/main.rs".to_string(),
                "docs/unlinked.md".to_string(),
            ]
        );
        assert_eq!(
            report.out_of_footprint_paths,
            vec![
                "crates/cairn-cli/src/main.rs".to_string(),
                "docs/unlinked.md".to_string(),
            ]
        );
        assert!(!report.non_claims.is_empty());
    }

    #[test]
    fn generates_deterministic_lattice_verification_dag() {
        let input = LatticeDagInput {
            change_id: "active-loop".to_string(),
            tasks: vec![LatticeTaskSpec {
                id: "core".to_string(),
                title: "Build active loop".to_string(),
                completed: false,
                parallel: true,
            }],
            probes: vec![LatticeProbeSpec {
                id: "smoke".to_string(),
                command: vec![
                    "cairn".to_string(),
                    "probe".to_string(),
                    "run".to_string(),
                    "--root".to_string(),
                    ".".to_string(),
                ],
                description: "Run smoke probe".to_string(),
            }],
            rust_crates: vec!["cairn-core".to_string(), "cairn-cli".to_string()],
            include_octet: true,
        };

        let dag1 = generate_lattice_verification_dag(&input).expect("dag 1");
        let dag2 = generate_lattice_verification_dag(&input).expect("dag 2");
        assert_eq!(dag1.ncl_blake3, dag2.ncl_blake3);
        assert_eq!(dag1.ncl_source, dag2.ncl_source);
        assert!(dag1.ncl_source.contains("merge_policy = \"all\""));
        assert!(dag1.ncl_source.contains("kind = \"condition\""));
        assert!(dag1.ncl_source.contains("cairn validate --root ."));
        assert!(dag1
            .ncl_source
            .contains("cairn gate tasks active-loop --root ."));
        assert!(dag1.ncl_source.contains("cargo test -p cairn-core"));
        assert!(dag1.ncl_source.contains("cargo test -p cairn-cli"));
        assert!(dag1
            .ncl_source
            .contains("cargo octet --workspace --all-targets"));
        assert!(dag1.ncl_source.contains("cairn probe run --root ."));
        assert!(!dag1.ncl_source.contains("python"));
        assert!(!dag1.ncl_source.contains("bash"));
    }

    #[test]
    fn parses_claim_units_ncl_and_synthesizes_kiln_scopes_with_dep_respect() {
        let ncl = r#"
# comment
{
  schema_version = 1,
  units = [
    "crates/*",
    "cairn-policy",
    "docs",
    ".cairn/changes/*",
  ],
  generated = [
    "Cargo.lock",
    "cairn-policy/generated/*.json",
  ],
  shared_append = [
    "Cargo.toml",
    "crates/cairn-core/src/verified/mod.rs",
    "crates/cairn-cli/src/main.rs",
  ],
} | {
  schema_version | std.contract.from_predicate (fun value => value == 1),
  units | Array String,
  generated | Array String,
  shared_append | Array String,
}
"#;
        let manifest = parse_claim_units_ncl(ncl).expect("parse claim units");
        assert_eq!(manifest.schema_version, 1);
        assert_eq!(manifest.units.len(), 4);
        assert_eq!(manifest.generated.len(), 2);
        assert_eq!(manifest.shared_append.len(), 3);

        let report = synthesize_kiln_claim_scopes(&KilnClaimSynthesisInput {
            repo: "onixresearch/cairn".to_string(),
            target_change: "alpha".to_string(),
            target_footprint: vec![
                "crates/cairn-core/src/verified/active_loop.rs".to_string(),
                "crates/cairn-core/src/verified/mod.rs".to_string(),
                "Cargo.lock".to_string(),
            ],
            manifest: manifest.clone(),
            other_changes: vec![
                ConcurrentChangeFootprint {
                    change_id: "beta".to_string(),
                    footprint_paths: vec!["crates/cairn-core/src/lib.rs".to_string()],
                },
                ConcurrentChangeFootprint {
                    change_id: "gamma".to_string(),
                    footprint_paths: vec![
                        "crates/cairn-core/src/other.rs".to_string(),
                        "crates/cairn-cli/src/main.rs".to_string(),
                    ],
                },
            ],
            dependency_edges: vec![ChangeDependencyLink {
                dependent: "alpha".to_string(),
                dependency: "gamma".to_string(),
            }],
        })
        .expect("synthesize");

        assert_eq!(report.exclusive_units, vec!["crates/cairn-core"]);
        assert_eq!(
            report.kiln_scopes,
            vec!["onixresearch/cairn crates/cairn-core"]
        );
        assert_eq!(
            report.kiln_fleet_claim_args,
            vec!["claim", "--scope", "onixresearch/cairn crates/cairn-core"]
        );
        assert_eq!(
            report.shared_append_paths,
            vec!["crates/cairn-core/src/verified/mod.rs"]
        );
        assert_eq!(report.excluded_generated_paths, vec!["Cargo.lock"]);
        // beta conflicts; gamma does not because alpha depends on gamma
        assert!(report.has_conflicts);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].other_change, "beta");
    }

    #[test]
    fn rejects_path_traversal_invalid_repos_and_bounds() {
        assert!(normalize_repo_path("../escape").is_err());
        assert!(normalize_repo_path("/abs/path").is_err());
        assert!(normalize_repo_path("a\\b").is_err());
        assert!(normalize_repo_path("").is_err());
        assert_eq!(
            normalize_repo_path("./crates/cairn-core/").unwrap(),
            "crates/cairn-core"
        );

        assert!(validate_owner_repo("onixresearch/cairn").is_ok());
        assert!(validate_owner_repo("bad").is_err());
        assert!(validate_owner_repo("a/b/c").is_err());
        assert!(validate_owner_repo("-owner/repo").is_err());

        let too_many_paths: Vec<String> = (0..=MAX_CHANGED_PATHS)
            .map(|i| format!("src/f_{i}.rs"))
            .collect();
        let err = project_git_diff_impact(&GitDiffImpactInput {
            change: None,
            diff_range: "HEAD".to_string(),
            changed_paths: too_many_paths,
            trace_links: vec![],
            declared_checks: vec![],
            open_annotations: vec![],
            footprint_units: vec![],
        })
        .expect_err("must enforce changed_paths bound");
        assert_eq!(err.code, "active_loop.bounds_exceeded");
    }

    #[test]
    fn lattice_dag_rejects_unsafe_identifiers_and_empty_probe_commands() {
        let bad_crate = generate_lattice_verification_dag(&LatticeDagInput {
            change_id: "demo".to_string(),
            tasks: vec![],
            probes: vec![],
            rust_crates: vec!["bad;rm -rf /".to_string()],
            include_octet: false,
        });
        assert!(bad_crate.is_err());

        let empty_probe = generate_lattice_verification_dag(&LatticeDagInput {
            change_id: "demo".to_string(),
            tasks: vec![],
            probes: vec![LatticeProbeSpec {
                id: "empty".to_string(),
                command: vec![],
                description: String::new(),
            }],
            rust_crates: vec![],
            include_octet: false,
        });
        assert!(empty_probe.is_err());
    }

    #[test]
    fn kiln_claim_synthesis_handles_shared_append_and_fallback_units() {
        let fallback = ClaimUnitsManifest::standard_crate_fallback();
        let report = synthesize_kiln_claim_scopes(&KilnClaimSynthesisInput {
            repo: "onixresearch/cairn".to_string(),
            target_change: "alpha".to_string(),
            target_footprint: vec![
                "crates/cairn-cli/src/active_loop.rs".to_string(),
                "Cargo.toml".to_string(),
                "Cargo.lock".to_string(),
            ],
            manifest: fallback,
            other_changes: vec![ConcurrentChangeFootprint {
                change_id: "beta".to_string(),
                footprint_paths: vec![
                    "crates/cairn-core/src/lib.rs".to_string(),
                    "Cargo.toml".to_string(),
                    "Cargo.lock".to_string(),
                ],
            }],
            dependency_edges: vec![],
        })
        .expect("fallback synthesis");
        assert!(!report.has_conflicts);
        assert_eq!(report.exclusive_units, vec!["crates/cairn-cli"]);
        assert_eq!(report.shared_append_paths, vec!["Cargo.toml"]);
        assert_eq!(report.excluded_generated_paths, vec!["Cargo.lock"]);
    }
}
