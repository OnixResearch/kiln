//! Pure exact affected-target graph slicing.
//!
//! Given a validated [`BuildGraph`] (covering Cargo crates, Nix flakes, or
//! Nickel targets) and a bounded set of repository-relative changed paths,
//! [`compute_affected_slice`] computes the exact transitive closure of affected
//! targets, fails closed on cyclic dependencies or escaping paths, handles
//! workspace-root invalidators, and emits a deterministic BLAKE3
//! [`AffectedSlice::slice_identity`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use execution_graph_core::{
    admission::{DiagnosticCode, admit_graph},
    structure::{Edge as ExecutionEdge, Node as ExecutionNode, Topology as ExecutionTopology},
};
use kiln_ci_core::monorepo::{
    BuildGraph, MAX_CHANGED_PATH_BYTES, MAX_CHANGED_PATHS, MAX_GRAPH_EDGES, MAX_GRAPH_PACKAGES,
    blake3_framed_identity,
};
use kiln_types::ContentId;

/// Maximum number of changed paths admitted into one slice calculation.
pub const MAX_SLICE_CHANGED_PATHS: usize = MAX_CHANGED_PATHS;
/// Maximum total bytes of changed paths admitted into one slice calculation.
pub const MAX_SLICE_CHANGED_PATH_BYTES: usize = MAX_CHANGED_PATH_BYTES;
/// Domain separation tag for canonical BLAKE3 slice identities.
pub const SLICE_IDENTITY_DOMAIN: &str = "kiln.build_graph.affected_slice.v1";

/// Repository-root files whose modification invalidates every target in the
/// build graph regardless of local package boundaries.
pub const WORKSPACE_ROOT_INVALIDATORS: [&str; 6] = [
    "Cargo.lock",
    "Cargo.toml",
    "flake.lock",
    "flake.nix",
    "rust-toolchain",
    "rust-toolchain.toml",
];

/// Why a slice escalated to every target in the build graph.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum FullRebuildReason {
    /// A repository-root invalidator (e.g. `Cargo.toml`, `Cargo.lock`,
    /// `flake.nix`, `flake.lock`, or a graph-declared root file) changed.
    WorkspaceRootInvalidator { path: String },
}

impl fmt::Display for FullRebuildReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WorkspaceRootInvalidator { path } => {
                write!(formatter, "workspace-root invalidator changed: {path}")
            }
        }
    }
}

/// Specific reason a candidate changed path was rejected.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PathRejectionReason {
    /// Path is empty or normalizes to empty.
    Empty,
    /// Path begins with `/` instead of being repository-relative.
    Absolute,
    /// Path contains a `..` parent traversal segment.
    ParentEscape,
    /// Path contains a `\` separator.
    Backslash,
    /// Path contains a control character (including NUL or newline).
    ControlCharacter,
}

impl fmt::Display for PathRejectionReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Empty => "empty path",
            Self::Absolute => "absolute path",
            Self::ParentEscape => "parent directory escape (`..`)",
            Self::Backslash => "backslash separator",
            Self::ControlCharacter => "control character",
        };
        formatter.write_str(label)
    }
}

/// Typed fail-closed error returned by [`compute_affected_slice`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SliceError {
    /// The build graph contains a directed dependency cycle.
    CycleDetected { cycle_nodes: Vec<String> },
    /// A changed path failed repository-relative normalization.
    InvalidPath {
        path: String,
        reason: PathRejectionReason,
    },
    /// Changed path count exceeded [`MAX_SLICE_CHANGED_PATHS`].
    ChangedPathCountExceeded { count: usize, limit: usize },
    /// Total changed path bytes exceeded [`MAX_SLICE_CHANGED_PATH_BYTES`].
    ChangedPathBytesExceeded { bytes: usize, limit: usize },
    /// Graph package count exceeded [`MAX_GRAPH_PACKAGES`].
    GraphPackageBoundExceeded { count: usize, limit: usize },
    /// Graph edge count exceeded [`MAX_GRAPH_EDGES`].
    GraphEdgeBoundExceeded { count: usize, limit: usize },
    /// Two packages declared the same directory.
    DuplicatePackageDir { dir: String },
    /// An edge referenced a directory not present in `graph.packages`.
    UnknownEdgeEndpoint {
        dependent: String,
        dependency: String,
    },
}

impl fmt::Display for SliceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CycleDetected { cycle_nodes } => {
                write!(
                    formatter,
                    "cyclic dependency detected: {}",
                    cycle_nodes.join(" -> ")
                )
            }
            Self::InvalidPath { path, reason } => {
                write!(formatter, "invalid changed path {path:?}: {reason}")
            }
            Self::ChangedPathCountExceeded { count, limit } => {
                write!(
                    formatter,
                    "changed path count {count} exceeds limit {limit}"
                )
            }
            Self::ChangedPathBytesExceeded { bytes, limit } => {
                write!(
                    formatter,
                    "changed path bytes {bytes} exceeds limit {limit}"
                )
            }
            Self::GraphPackageBoundExceeded { count, limit } => {
                write!(
                    formatter,
                    "graph package count {count} exceeds limit {limit}"
                )
            }
            Self::GraphEdgeBoundExceeded { count, limit } => {
                write!(formatter, "graph edge count {count} exceeds limit {limit}")
            }
            Self::DuplicatePackageDir { dir } => {
                write!(formatter, "duplicate package directory {dir:?}")
            }
            Self::UnknownEdgeEndpoint {
                dependent,
                dependency,
            } => {
                write!(
                    formatter,
                    "edge {dependent:?} -> {dependency:?} names an unknown package directory"
                )
            }
        }
    }
}

impl std::error::Error for SliceError {}

/// Deterministic affected-target slice over a [`BuildGraph`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AffectedSlice {
    /// Canonical sorted set of affected target/package identifiers.
    pub targets: BTreeSet<String>,
    /// Present when a workspace-root invalidator forced a full rebuild.
    pub full_rebuild_reason: Option<FullRebuildReason>,
    /// Deterministic BLAKE3 identity over the canonical slice inputs and output.
    pub slice_identity: ContentId,
}

/// Compute the exact transitive closure of affected targets from a build graph
/// and a bounded set of repository-relative changed paths.
///
/// Fails closed if the graph exceeds named bounds, has unknown edge endpoints,
/// contains a dependency cycle, or if any changed path is malformed or escapes
/// the repository root.
pub fn compute_affected_slice<I, S>(
    graph: &BuildGraph,
    changed_paths: I,
) -> Result<AffectedSlice, SliceError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let index = ValidatedGraph::build(graph)?;
    let normalized_paths = normalize_changed_paths(changed_paths)?;

    let root_invalidator = normalized_paths
        .iter()
        .find(|path| is_root_invalidator(path, &index.root_invalidators))
        .cloned();

    let (targets, full_rebuild_reason) = match root_invalidator {
        Some(path) => {
            let all_targets = graph
                .packages
                .iter()
                .map(|pkg| pkg.id.clone())
                .collect::<BTreeSet<String>>();
            (
                all_targets,
                Some(FullRebuildReason::WorkspaceRootInvalidator { path }),
            )
        }
        None => {
            let affected_indices = index.transitive_dependents(&normalized_paths);
            let targets = affected_indices
                .into_iter()
                .filter_map(|idx| graph.packages.get(idx).map(|pkg| pkg.id.clone()))
                .collect::<BTreeSet<String>>();
            (targets, None)
        }
    };

    let slice_identity = compute_slice_identity(
        graph,
        &normalized_paths,
        &targets,
        full_rebuild_reason.as_ref(),
    );

    Ok(AffectedSlice {
        targets,
        full_rebuild_reason,
        slice_identity,
    })
}

/// Compute the deterministic dependency-first topological build order of all
/// packages in `graph` via `execution-graph-core` (`choregraph-core`).
///
/// Fails closed on cycles, self-loops, unknown endpoints, duplicate directories,
/// or exceeded graph bounds.
///
/// # Errors
/// Returns [`SliceError`] when graph validation or cycle detection fails.
// r[impl kiln.eco.core.execution_graph]
// r[impl kiln.eco.core.execution_graph.cycle]
pub fn compute_topological_build_order(graph: &BuildGraph) -> Result<Vec<String>, SliceError> {
    let _ = ValidatedGraph::build(graph)?;
    let mut id_by_dir: BTreeMap<&str, &str> = BTreeMap::new();
    let mut nodes: Vec<ExecutionNode> = Vec::with_capacity(graph.packages.len());
    for pkg in &graph.packages {
        id_by_dir.insert(pkg.dir.as_str(), pkg.id.as_str());
        nodes.push(ExecutionNode::new(pkg.id.as_str()));
    }
    let mut seen_edges: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut edges: Vec<ExecutionEdge> = Vec::with_capacity(graph.edges.len());
    for (dependent_dir, dependency_dir) in &graph.edges {
        let Some(&dependent_id) = id_by_dir.get(dependent_dir.as_str()) else {
            return Err(SliceError::UnknownEdgeEndpoint {
                dependent: dependent_dir.clone(),
                dependency: dependency_dir.clone(),
            });
        };
        let Some(&dependency_id) = id_by_dir.get(dependency_dir.as_str()) else {
            return Err(SliceError::UnknownEdgeEndpoint {
                dependent: dependent_dir.clone(),
                dependency: dependency_dir.clone(),
            });
        };
        if seen_edges.insert((dependency_id, dependent_id)) {
            edges.push(ExecutionEdge::new(dependency_id, dependent_id));
        }
    }
    let topology = ExecutionTopology::new(nodes, edges);
    let plan = admit_graph(&topology).map_err(|diags| {
        if diags.iter().any(|d| {
            matches!(
                d.code,
                DiagnosticCode::CycleDetected | DiagnosticCode::SelfLoop
            )
        }) {
            let cycle_nodes = diags
                .into_iter()
                .filter_map(|d| d.node_id)
                .collect::<Vec<_>>();
            SliceError::CycleDetected { cycle_nodes }
        } else {
            SliceError::GraphPackageBoundExceeded {
                count: graph.packages.len(),
                limit: MAX_GRAPH_PACKAGES,
            }
        }
    })?;
    Ok(plan.topological_order)
}

fn normalize_changed_paths<I, S>(changed_paths: I) -> Result<BTreeSet<String>, SliceError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut normalized = BTreeSet::new();
    let mut total_bytes = 0_usize;

    for raw in changed_paths {
        let path = normalize_repo_path(raw.as_ref())?;
        if normalized.contains(&path) {
            continue;
        }
        let next_count = normalized.len().saturating_add(1);
        if next_count > MAX_SLICE_CHANGED_PATHS {
            return Err(SliceError::ChangedPathCountExceeded {
                count: next_count,
                limit: MAX_SLICE_CHANGED_PATHS,
            });
        }
        total_bytes = total_bytes.saturating_add(path.len());
        if total_bytes > MAX_SLICE_CHANGED_PATH_BYTES {
            return Err(SliceError::ChangedPathBytesExceeded {
                bytes: total_bytes,
                limit: MAX_SLICE_CHANGED_PATH_BYTES,
            });
        }
        normalized.insert(path);
    }

    Ok(normalized)
}

fn normalize_repo_path(raw: &str) -> Result<String, SliceError> {
    if raw.is_empty() {
        return Err(SliceError::InvalidPath {
            path: raw.to_string(),
            reason: PathRejectionReason::Empty,
        });
    }
    if raw.contains('\\') {
        return Err(SliceError::InvalidPath {
            path: raw.to_string(),
            reason: PathRejectionReason::Backslash,
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(SliceError::InvalidPath {
            path: raw.to_string(),
            reason: PathRejectionReason::ControlCharacter,
        });
    }
    if raw.starts_with('/') {
        return Err(SliceError::InvalidPath {
            path: raw.to_string(),
            reason: PathRejectionReason::Absolute,
        });
    }

    let mut segments = Vec::new();
    for segment in raw.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(SliceError::InvalidPath {
                    path: raw.to_string(),
                    reason: PathRejectionReason::ParentEscape,
                });
            }
            part => segments.push(part),
        }
    }

    if segments.is_empty() {
        return Err(SliceError::InvalidPath {
            path: raw.to_string(),
            reason: PathRejectionReason::Empty,
        });
    }

    Ok(segments.join("/"))
}

fn is_root_invalidator(path: &str, declared_roots: &BTreeSet<String>) -> bool {
    WORKSPACE_ROOT_INVALIDATORS.contains(&path) || declared_roots.contains(path)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum VisitColor {
    Unvisited,
    Visiting,
    Visited,
}

struct ValidatedGraph<'a> {
    by_dir: BTreeMap<&'a str, usize>,
    /// `dependency -> sorted list of dependents`
    reverse_adj: Vec<Vec<usize>>,
    root_invalidators: BTreeSet<String>,
}

impl<'a> ValidatedGraph<'a> {
    fn build(graph: &'a BuildGraph) -> Result<Self, SliceError> {
        if graph.packages.len() > MAX_GRAPH_PACKAGES {
            return Err(SliceError::GraphPackageBoundExceeded {
                count: graph.packages.len(),
                limit: MAX_GRAPH_PACKAGES,
            });
        }
        if graph.edges.len() > MAX_GRAPH_EDGES {
            return Err(SliceError::GraphEdgeBoundExceeded {
                count: graph.edges.len(),
                limit: MAX_GRAPH_EDGES,
            });
        }

        let mut by_dir = BTreeMap::new();
        for (idx, pkg) in graph.packages.iter().enumerate() {
            if by_dir.insert(pkg.dir.as_str(), idx).is_some() {
                return Err(SliceError::DuplicatePackageDir {
                    dir: pkg.dir.clone(),
                });
            }
        }

        let node_count = graph.packages.len();
        let mut forward_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); node_count];
        let mut reverse_sets: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); node_count];

        for (dependent, dependency) in &graph.edges {
            let (Some(&from), Some(&to)) = (
                by_dir.get(dependent.as_str()),
                by_dir.get(dependency.as_str()),
            ) else {
                return Err(SliceError::UnknownEdgeEndpoint {
                    dependent: dependent.clone(),
                    dependency: dependency.clone(),
                });
            };
            if let Some(deps) = forward_sets.get_mut(from) {
                deps.insert(to);
            }
            if let Some(dependents) = reverse_sets.get_mut(to) {
                dependents.insert(from);
            }
        }

        let forward_adj: Vec<Vec<usize>> = forward_sets
            .into_iter()
            .map(|set| set.into_iter().collect())
            .collect();
        let reverse_adj: Vec<Vec<usize>> = reverse_sets
            .into_iter()
            .map(|set| set.into_iter().collect())
            .collect();

        detect_cycle(graph, &forward_adj)?;

        let root_invalidators = graph
            .roots_touching_all
            .iter()
            .filter_map(|root| normalize_repo_path(root).ok())
            .collect();

        Ok(Self {
            by_dir,
            reverse_adj,
            root_invalidators,
        })
    }

    fn transitive_dependents(&self, changed_paths: &BTreeSet<String>) -> BTreeSet<usize> {
        let mut affected = BTreeSet::new();
        let mut queue = VecDeque::new();

        for path in changed_paths {
            if let Some(pkg_idx) = deepest_owning_package(&self.by_dir, path)
                && affected.insert(pkg_idx)
            {
                queue.push_back(pkg_idx);
            }
        }

        while let Some(current) = queue.pop_front() {
            let Some(dependents) = self.reverse_adj.get(current) else {
                continue;
            };
            for &dependent in dependents {
                if affected.insert(dependent) {
                    queue.push_back(dependent);
                }
            }
        }

        affected
    }
}

/// Iterative 3-color DFS cycle detection over `forward_adj`.
fn detect_cycle(graph: &BuildGraph, forward_adj: &[Vec<usize>]) -> Result<(), SliceError> {
    let mut color = vec![VisitColor::Unvisited; forward_adj.len()];
    let mut path_stack: Vec<usize> = Vec::new();
    let mut work_stack: Vec<(usize, usize)> = Vec::new();

    for start in 0..forward_adj.len() {
        if color.get(start).copied() != Some(VisitColor::Unvisited) {
            continue;
        }
        if let Some(slot) = color.get_mut(start) {
            *slot = VisitColor::Visiting;
        }
        path_stack.push(start);
        work_stack.push((start, 0));

        while let Some((node, next_edge_idx)) = work_stack.pop() {
            let next_neighbor = forward_adj
                .get(node)
                .and_then(|neighbors| neighbors.get(next_edge_idx))
                .copied();

            match next_neighbor {
                Some(neighbor) => {
                    work_stack.push((node, next_edge_idx.saturating_add(1)));
                    match color.get(neighbor).copied() {
                        Some(VisitColor::Visiting) => {
                            let mut cycle_nodes = Vec::new();
                            if let Some(pos) = path_stack.iter().position(|&n| n == neighbor) {
                                for &cycle_idx in path_stack.iter().skip(pos) {
                                    if let Some(pkg) = graph.packages.get(cycle_idx) {
                                        cycle_nodes.push(pkg.id.clone());
                                    }
                                }
                            }
                            if let Some(pkg) = graph.packages.get(neighbor) {
                                cycle_nodes.push(pkg.id.clone());
                            }
                            return Err(SliceError::CycleDetected { cycle_nodes });
                        }
                        Some(VisitColor::Unvisited) => {
                            if let Some(slot) = color.get_mut(neighbor) {
                                *slot = VisitColor::Visiting;
                            }
                            path_stack.push(neighbor);
                            work_stack.push((neighbor, 0));
                        }
                        Some(VisitColor::Visited) | None => {}
                    }
                }
                None => {
                    if let Some(slot) = color.get_mut(node) {
                        *slot = VisitColor::Visited;
                    }
                    path_stack.pop();
                }
            }
        }
    }

    Ok(())
}

/// Find the deepest package directory that owns `path`.
fn deepest_owning_package(by_dir: &BTreeMap<&str, usize>, path: &str) -> Option<usize> {
    if let Some(&idx) = by_dir.get(path) {
        return Some(idx);
    }
    let mut prefix = path;
    while let Some((parent, _)) = prefix.rsplit_once('/') {
        if let Some(&idx) = by_dir.get(parent) {
            return Some(idx);
        }
        prefix = parent;
    }
    by_dir.get("").copied()
}

fn compute_slice_identity(
    graph: &BuildGraph,
    normalized_paths: &BTreeSet<String>,
    targets: &BTreeSet<String>,
    full_rebuild_reason: Option<&FullRebuildReason>,
) -> ContentId {
    let mut canonical_packages: Vec<(&str, &str)> = graph
        .packages
        .iter()
        .map(|pkg| (pkg.dir.as_str(), pkg.id.as_str()))
        .collect();
    canonical_packages.sort_unstable();

    let mut canonical_edges: Vec<(&str, &str)> = graph
        .edges
        .iter()
        .map(|(dep, to)| (dep.as_str(), to.as_str()))
        .collect();
    canonical_edges.sort_unstable();

    let mut fields: Vec<(&str, &[u8])> = Vec::new();
    for (dir, id) in &canonical_packages {
        fields.push(("pkg_dir", dir.as_bytes()));
        fields.push(("pkg_id", id.as_bytes()));
    }
    for (from, to) in &canonical_edges {
        fields.push(("edge_from", from.as_bytes()));
        fields.push(("edge_to", to.as_bytes()));
    }
    for path in normalized_paths {
        fields.push(("changed", path.as_bytes()));
    }
    for target in targets {
        fields.push(("target", target.as_bytes()));
    }
    match full_rebuild_reason {
        Some(FullRebuildReason::WorkspaceRootInvalidator { path }) => {
            fields.push(("full_rebuild", b"workspace_root_invalidator"));
            fields.push(("invalidator_path", path.as_bytes()));
        }
        None => {
            fields.push(("full_rebuild", b"none"));
        }
    }

    blake3_framed_identity(SLICE_IDENTITY_DOMAIN, &fields)
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::monorepo::{BuildGraph, Package};

    use super::*;

    fn sample_graph() -> BuildGraph {
        BuildGraph {
            packages: vec![
                Package {
                    id: "kiln-types".to_string(),
                    dir: "crates/kiln-types".to_string(),
                },
                Package {
                    id: "kiln-ci-core".to_string(),
                    dir: "crates/kiln-ci-core".to_string(),
                },
                Package {
                    id: "kiln-cli".to_string(),
                    dir: "crates/kiln-cli".to_string(),
                },
                Package {
                    id: "kiln-docs-nix".to_string(),
                    dir: "nix/docs".to_string(),
                },
                Package {
                    id: "kiln-workflows-ncl".to_string(),
                    dir: "workflows".to_string(),
                },
            ],
            edges: vec![
                (
                    "crates/kiln-ci-core".to_string(),
                    "crates/kiln-types".to_string(),
                ),
                (
                    "crates/kiln-cli".to_string(),
                    "crates/kiln-ci-core".to_string(),
                ),
                ("workflows".to_string(), "crates/kiln-cli".to_string()),
            ],
            roots_touching_all: vec!["Cargo.toml".to_string(), "Cargo.lock".to_string()],
        }
    }

    #[test]
    fn leaf_crate_change_returns_minimal_transitive_dependents() -> Result<(), SliceError> {
        let graph = sample_graph();

        let cli_slice = compute_affected_slice(&graph, ["crates/kiln-cli/src/main.rs"])?;
        assert_eq!(cli_slice.full_rebuild_reason, None);
        assert_eq!(
            cli_slice.targets,
            BTreeSet::from(["kiln-cli".to_string(), "kiln-workflows-ncl".to_string(),])
        );

        let types_slice = compute_affected_slice(&graph, ["crates/kiln-types/src/lib.rs"])?;
        assert_eq!(types_slice.full_rebuild_reason, None);
        assert_eq!(
            types_slice.targets,
            BTreeSet::from([
                "kiln-types".to_string(),
                "kiln-ci-core".to_string(),
                "kiln-cli".to_string(),
                "kiln-workflows-ncl".to_string(),
            ])
        );
        assert!(!types_slice.targets.contains("kiln-docs-nix"));

        let docs_slice = compute_affected_slice(&graph, ["nix/docs/default.nix"])?;
        assert_eq!(
            docs_slice.targets,
            BTreeSet::from(["kiln-docs-nix".to_string()])
        );
        Ok(())
    }

    #[test]
    fn root_lockfile_triggers_full_rebuild() -> Result<(), SliceError> {
        let graph = sample_graph();
        for root in ["Cargo.toml", "Cargo.lock", "flake.nix", "flake.lock"] {
            let slice = compute_affected_slice(&graph, [root])?;
            assert_eq!(
                slice.full_rebuild_reason,
                Some(FullRebuildReason::WorkspaceRootInvalidator {
                    path: root.to_string(),
                })
            );
            assert_eq!(slice.targets.len(), graph.packages.len());
            assert!(slice.targets.contains("kiln-docs-nix"));
            assert!(slice.targets.contains("kiln-types"));
        }
        Ok(())
    }

    #[test]
    fn cycle_detection_fails_closed() {
        let cyclic = BuildGraph {
            packages: vec![
                Package {
                    id: "a".to_string(),
                    dir: "crates/a".to_string(),
                },
                Package {
                    id: "b".to_string(),
                    dir: "crates/b".to_string(),
                },
                Package {
                    id: "c".to_string(),
                    dir: "crates/c".to_string(),
                },
            ],
            edges: vec![
                ("crates/a".to_string(), "crates/b".to_string()),
                ("crates/b".to_string(), "crates/c".to_string()),
                ("crates/c".to_string(), "crates/a".to_string()),
            ],
            roots_touching_all: Vec::new(),
        };

        let result = compute_affected_slice(&cyclic, ["crates/a/src/lib.rs"]);
        assert!(matches!(
            result,
            Err(SliceError::CycleDetected { ref cycle_nodes }) if cycle_nodes.len() >= 2
        ));
    }

    #[test]
    fn invalid_paths_are_rejected_and_dots_normalized() -> Result<(), SliceError> {
        let graph = sample_graph();

        let normalized = compute_affected_slice(&graph, ["./nix/docs//default.nix"])?;
        let canonical = compute_affected_slice(&graph, ["nix/docs/default.nix"])?;
        assert_eq!(normalized, canonical);

        for (bad, expected) in [
            ("", PathRejectionReason::Empty),
            ("./", PathRejectionReason::Empty),
            ("/etc/passwd", PathRejectionReason::Absolute),
            ("../outside/lib.rs", PathRejectionReason::ParentEscape),
            (
                "crates/kiln-cli/../secret",
                PathRejectionReason::ParentEscape,
            ),
            ("crates\\kiln-cli\\lib.rs", PathRejectionReason::Backslash),
            ("crates/a\0b.rs", PathRejectionReason::ControlCharacter),
        ] {
            let err = compute_affected_slice(&graph, [bad]);
            assert_eq!(
                err,
                Err(SliceError::InvalidPath {
                    path: bad.to_string(),
                    reason: expected,
                }),
                "path {bad:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn slice_identity_is_deterministic_across_input_permutations() -> Result<(), SliceError> {
        let graph = sample_graph();
        let forward = compute_affected_slice(
            &graph,
            [
                "crates/kiln-cli/src/main.rs",
                "nix/docs/default.nix",
                "crates/kiln-cli/src/main.rs",
            ],
        )?;
        let reversed = compute_affected_slice(
            &graph,
            ["./nix/docs/default.nix", "crates/kiln-cli/src/main.rs"],
        )?;
        assert_eq!(forward.targets, reversed.targets);
        assert_eq!(forward.slice_identity, reversed.slice_identity);
        assert_eq!(forward.slice_identity.as_str().len(), 64);

        let different = compute_affected_slice(&graph, ["crates/kiln-cli/src/main.rs"])?;
        assert_ne!(forward.slice_identity, different.slice_identity);
        Ok(())
    }

    #[test]
    fn unrelated_file_affects_no_targets() -> Result<(), SliceError> {
        let graph = sample_graph();
        let slice = compute_affected_slice(&graph, ["README.md"])?;
        assert!(slice.targets.is_empty());
        assert_eq!(slice.full_rebuild_reason, None);
        Ok(())
    }

    // r[verify kiln.eco.core.execution_graph]
    // r[verify kiln.eco.core.execution_graph.cycle]
    #[test]
    fn topological_build_order_uses_execution_graph_core_and_rejects_cycles()
    -> Result<(), SliceError> {
        let graph = sample_graph();
        let order = compute_topological_build_order(&graph)?;
        assert_eq!(order.len(), graph.packages.len());
        let pos = |id: &str| order.iter().position(|item| item == id);
        assert!(pos("kiln-types") < pos("kiln-ci-core"));
        assert!(pos("kiln-ci-core") < pos("kiln-cli"));

        let mut cyclic = sample_graph();
        cyclic.edges.push((
            "crates/kiln-types".to_string(),
            "crates/kiln-cli".to_string(),
        ));
        assert!(matches!(
            compute_topological_build_order(&cyclic),
            Err(SliceError::CycleDetected { .. })
        ));
        Ok(())
    }
}
