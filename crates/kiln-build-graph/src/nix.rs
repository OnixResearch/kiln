//! Nix flake `path` inputs.
//!
//! Every listed `flake.lock` is parsed. Its directory is a package. A node whose
//! `locked` (or else `original`) reference has `type = "path"` and a relative
//! `path` resolves against the flake that declares it: the node named by its
//! `parent` input path, or the lock's flake when `parent` is absent or empty.
//! That declaring flake depends on the resolved directory, which is a package.
//! Absolute paths and paths above the repository root cannot change in this
//! repository and are ignored, as are relative paths of non-local flakes.

use std::collections::{BTreeMap, BTreeSet};

use kiln_ci_core::discovery::{
    DiscoveryReducer, ReadyDerivation, RealizationKey, SealedDiscovery, StreamDiscoveryBounds,
    WireDiscoveryEvent,
};
use kiln_ci_core::monorepo::{GraphFacts, GraphKind};
use kiln_types::{ContentId, CoreResult};
use serde_json::{Map, Value};

use crate::{
    FLAKE_LOCK, Facts, Joined, ManifestTree, NIX_ROOTS_TOUCHING_ALL, admit_tree, bounded, dir_of,
    facts, file_name, finish_graph, join, manifest_text,
};

/// Input-path hops followed when resolving `parent` and `follows` references.
pub const MAX_INPUT_PATH_DEPTH: usize = 32;
const ROOT_PACKAGE_ID: &str = ".";

/// Derive the Nix flake path-input graph of the exact tree.
// r[impl kiln.monorepo.graph]
#[must_use]
pub fn nix_graph(tree: &ManifestTree) -> GraphFacts {
    facts(GraphKind::Nix, nix(tree))
}

fn package_id(dir: &str) -> String {
    if dir.is_empty() {
        ROOT_PACKAGE_ID.to_string()
    } else {
        dir.to_string()
    }
}

fn nix(tree: &ManifestTree) -> Facts<crate::BuildGraph> {
    admit_tree(tree)?;
    let mut packages = BTreeMap::new();
    let mut edges = BTreeSet::new();
    for path in tree
        .paths
        .iter()
        .filter(|path| file_name(path) == FLAKE_LOCK)
    {
        let lock: Value = serde_json::from_str(manifest_text(tree, path)?)
            .map_err(|error| format!("unparsable lock {path}: {}", bounded(&error.to_string())))?;
        let lock = Lock::new(path, dir_of(path), &lock)?;
        packages.insert(lock.dir.to_string(), package_id(lock.dir));
        for name in lock.nodes.keys() {
            if let Some((declaring, resolved)) = lock.path_input(name)? {
                packages.insert(declaring.clone(), package_id(&declaring));
                packages.insert(resolved.clone(), package_id(&resolved));
                if declaring != resolved {
                    edges.insert((declaring, resolved));
                }
            }
        }
    }
    finish_graph(packages, edges, &NIX_ROOTS_TOUCHING_ALL)
}

struct Lock<'a> {
    path: &'a str,
    dir: &'a str,
    nodes: &'a Map<String, Value>,
    root: &'a str,
}

impl<'a> Lock<'a> {
    fn new(path: &'a str, dir: &'a str, lock: &'a Value) -> Facts<Self> {
        let nodes = lock
            .get("nodes")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("lock {path} has no nodes object"))?;
        let root = lock
            .get("root")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("lock {path} has no root node name"))?;
        if !nodes.contains_key(root) {
            return Err(format!("lock {path} names a missing root node"));
        }
        Ok(Self {
            path,
            dir,
            nodes,
            root,
        })
    }

    fn node(&self, name: &str) -> Facts<&'a Value> {
        self.nodes
            .get(name)
            .ok_or_else(|| format!("lock {} references missing node {name:?}", self.path))
    }

    /// The relative `path` of a local path node, if it is one.
    fn relative_path(&self, name: &str) -> Facts<Option<&'a str>> {
        let node = self.node(name)?;
        for reference in ["locked", "original"] {
            let Some(reference) = node.get(reference) else {
                continue;
            };
            if reference.get("type").and_then(Value::as_str) != Some("path") {
                continue;
            }
            let path = reference
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("lock {} path node {name:?} has no path", self.path))?;
            if !path.starts_with('/') {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// The node an input path from the root names, following `follows` arrays.
    fn resolve_input_path(&self, input_path: &[Value], depth: usize) -> Facts<&'a str> {
        if depth > MAX_INPUT_PATH_DEPTH {
            return Err(format!(
                "lock {} input paths exceed the follow depth",
                self.path
            ));
        }
        let mut node = self.root;
        for input in input_path {
            let input = input
                .as_str()
                .ok_or_else(|| format!("lock {} has a non-string input path", self.path))?;
            let target = self
                .node(node)?
                .get("inputs")
                .and_then(|inputs| inputs.get(input))
                .ok_or_else(|| format!("lock {} references missing input {input:?}", self.path))?;
            node = match target {
                Value::String(name) => name.as_str(),
                Value::Array(follows) => self.resolve_input_path(follows, depth.saturating_add(1))?,
                Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
                    return Err(format!(
                        "lock {} has a malformed input {input:?}",
                        self.path
                    ));
                }
            };
        }
        Ok(node)
    }

    /// The repository directory of a node's source, when it is local.
    fn node_dir(&self, name: &str, depth: usize) -> Facts<Option<String>> {
        if name == self.root {
            return Ok(Some(self.dir.to_string()));
        }
        let Some(path) = self.relative_path(name)? else {
            return Ok(None);
        };
        let Some(base) = self.declaring_dir(name, depth)? else {
            return Ok(None);
        };
        Ok(match join(&base, path)? {
            Joined::Inside(dir) => Some(dir),
            Joined::Outside => None,
        })
    }

    /// The repository directory of the flake that declares a node.
    fn declaring_dir(&self, name: &str, depth: usize) -> Facts<Option<String>> {
        if depth > MAX_INPUT_PATH_DEPTH {
            return Err(format!(
                "lock {} parent chain exceeds the depth bound",
                self.path
            ));
        }
        let parent = match self.node(name)?.get("parent") {
            None => return Ok(Some(self.dir.to_string())),
            Some(Value::Array(parent)) if parent.is_empty() => {
                return Ok(Some(self.dir.to_string()));
            }
            Some(Value::Array(parent)) => self.resolve_input_path(parent, depth.saturating_add(1))?,
            Some(_) => {
                return Err(format!(
                    "lock {} node {name:?} has a malformed parent",
                    self.path
                ));
            }
        };
        self.node_dir(parent, depth.saturating_add(1))
    }

    /// `(declaring_dir, resolved_dir)` for a local path input inside the repository.
    fn path_input(&self, name: &str) -> Facts<Option<(String, String)>> {
        if name == self.root || self.relative_path(name)?.is_none() {
            return Ok(None);
        }
        let Some(declaring) = self.declaring_dir(name, 0)? else {
            return Ok(None);
        };
        Ok(self
            .node_dir(name, 0)?
            .map(|resolved| (declaring, resolved)))
    }
}

/// Incremental Nix derivation build graph driven by streaming discovery events.
///
/// Deduplicates realizations by `(drv_path, output_name)` while preserving all
/// attribute aliases and emits [`ReadyDerivation`] nodes as soon as their
/// admitted input edges clear—before full discovery completes.
// r[impl kiln.ci.discovery.canonical]
// r[impl kiln.ci.discovery.sealed]
#[derive(Clone, Debug)]
pub struct StreamingNixBuildGraph {
    reducer: DiscoveryReducer,
    dispatched: BTreeSet<RealizationKey>,
    realized: BTreeSet<RealizationKey>,
}

impl StreamingNixBuildGraph {
    pub fn new(source_identity: ContentId, bounds: StreamDiscoveryBounds) -> CoreResult<Self> {
        let reducer = DiscoveryReducer::new(source_identity, bounds)?;
        Ok(Self {
            reducer,
            dispatched: BTreeSet::new(),
            realized: BTreeSet::new(),
        })
    }

    /// Admit one discovery event and return any deduplicated derivations that
    /// are immediately ready to build without waiting for discovery EOF.
    pub fn push_event(&mut self, event: WireDiscoveryEvent) -> CoreResult<Vec<ReadyDerivation>> {
        let step = self.reducer.push_event(event)?;
        let mut newly_dispatched = Vec::with_capacity(step.newly_ready.len());
        for ready in step.newly_ready {
            if self.dispatched.insert(ready.key.clone()) {
                newly_dispatched.push(ready);
            }
        }
        Ok(newly_dispatched)
    }

    /// Record that one deduplicated realization completed, immediately emitting
    /// any waiting downstream derivations whose admitted input edges are clear.
    pub fn mark_realized(&mut self, key: &RealizationKey) -> CoreResult<Vec<ReadyDerivation>> {
        self.realized.insert(key.clone());
        let unblocked = self.reducer.mark_derivation_realized(&key.drv_path)?;
        let mut newly_dispatched = Vec::with_capacity(unblocked.len());
        for ready in unblocked {
            if self.dispatched.insert(ready.key.clone()) {
                newly_dispatched.push(ready);
            }
        }
        Ok(newly_dispatched)
    }

    #[must_use]
    pub fn dispatched_count(&self) -> usize {
        self.dispatched.len()
    }

    #[must_use]
    pub fn realized_count(&self) -> usize {
        self.realized.len()
    }

    #[must_use]
    pub fn deduplicated_realization_count(&self) -> usize {
        self.reducer.deduplicated_realization_count()
    }

    /// Seal the completed discovery graph into a [`SealedDiscovery`] witness.
    pub fn seal(self) -> CoreResult<SealedDiscovery> {
        self.reducer.seal()
    }
}

/// Project a [`SealedDiscovery`] witness into a canonical [`GraphFacts`]
/// dependency graph over deduplicated derivations.
// r[impl kiln.ci.discovery.canonical]
#[must_use]
pub fn sealed_discovery_to_build_graph(sealed: &SealedDiscovery) -> GraphFacts {
    let mut packages = BTreeMap::new();
    let mut edges = BTreeSet::new();
    for (key, node) in sealed.realizations() {
        packages.insert(key.drv_path.clone(), key.drv_path.clone());
        for input in &node.input_drv_paths {
            packages.insert(input.clone(), input.clone());
            if key.drv_path != *input {
                edges.insert((key.drv_path.clone(), input.clone()));
            }
        }
    }
    facts(
        GraphKind::Nix,
        finish_graph(packages, edges, &NIX_ROOTS_TOUCHING_ALL),
    )
}

#[cfg(test)]
mod streaming_tests {
    use std::collections::BTreeMap;

    use kiln_ci_core::discovery::{
        RealizationKey, StreamDiscoveryBounds, WireAttributeRecord, WireCompletionMarker,
        WireDiscoveryEvent,
    };
    use kiln_ci_core::monorepo::GraphResult;
    use kiln_types::{BLAKE3_HEX_BYTES, ContentId};

    use super::{StreamingNixBuildGraph, sealed_discovery_to_build_graph};

    fn source_id() -> ContentId {
        ContentId::from_blake3_hex("7".repeat(BLAKE3_HEX_BYTES))
            .unwrap_or_else(|_| unreachable!())
    }

    fn attr(
        path: &[&str],
        drv: &str,
        out: &str,
        deps: &[&str],
    ) -> WireDiscoveryEvent {
        let mut outputs = BTreeMap::new();
        outputs.insert("out".to_string(), out.to_string());
        WireDiscoveryEvent::Attribute(WireAttributeRecord {
            attr_path: path.iter().map(|s| (*s).to_string()).collect(),
            system: "x86_64-linux".to_string(),
            drv_path: drv.to_string(),
            outputs,
            input_drv_paths: deps.iter().map(|d| (*d).to_string()).collect(),
            required: true,
            cache_hint: None,
            live_progress_seq: None,
        })
    }

    // r[verify kiln.ci.discovery.canonical]
    // r[verify kiln.ci.discovery.sealed]
    #[test]
    fn incremental_ready_dispatch_deduplicates_aliases_and_projects_sealed_graph() {
        let lib_drv = "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv";
        let lib_out = "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-lib";
        let app_drv = "/nix/store/cccccccccccccccccccccccccccccccc-app.drv";
        let app_out = "/nix/store/dddddddddddddddddddddddddddddddd-app";

        let mut graph = StreamingNixBuildGraph::new(source_id(), StreamDiscoveryBounds::DEFAULT)
            .unwrap_or_else(|_| unreachable!());

        // App arrives first with unresolved dep -> 0 ready.
        let r1 = graph
            .push_event(attr(&["packages", "app"], app_drv, app_out, &[lib_drv]))
            .unwrap_or_else(|_| unreachable!());
        assert!(r1.is_empty());

        // Lib arrives -> ready IMMEDIATELY before discovery completes.
        let r2 = graph
            .push_event(attr(&["packages", "lib"], lib_drv, lib_out, &[]))
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(r2.len(), 1);
        assert_eq!(graph.dispatched_count(), 1);

        // Alias for lib arrives -> deduplicated, NOT dispatched a second time.
        let r3 = graph
            .push_event(attr(&["aliases", "lib-default"], lib_drv, lib_out, &[]))
            .unwrap_or_else(|_| unreachable!());
        assert!(r3.is_empty());
        assert_eq!(graph.dispatched_count(), 1);
        assert_eq!(graph.deduplicated_realization_count(), 2);

        // Realizing lib unblocks app immediately while stream is still open!
        let unblocked = graph
            .mark_realized(&RealizationKey::new(lib_drv, "out"))
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(unblocked.len(), 1);
        assert_eq!(graph.dispatched_count(), 2);
        assert_eq!(graph.realized_count(), 1);

        // Complete & seal.
        let _ = graph
            .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
                exit_status: 0,
                evaluator_eof_clean: true,
                expected_record_count: Some(3),
            }))
            .unwrap_or_else(|_| unreachable!());
        let sealed = graph.seal().unwrap_or_else(|_| unreachable!());
        let projected = sealed_discovery_to_build_graph(&sealed);
        match projected.result {
            GraphResult::Available(build_graph) => {
                assert_eq!(build_graph.packages.len(), 2);
                assert_eq!(
                    build_graph.edges,
                    vec![(app_drv.to_string(), lib_drv.to_string())]
                );
            }
            GraphResult::Unavailable(reason) => unreachable!("unexpected unavailable: {reason}"),
        }
    }

    #[test]
    fn truncated_graph_refuses_to_seal() {
        let mut graph = StreamingNixBuildGraph::new(source_id(), StreamDiscoveryBounds::DEFAULT)
            .unwrap_or_else(|_| unreachable!());
        let _ = graph
            .push_event(attr(
                &["packages", "lib"],
                "/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-lib.drv",
                "/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-lib",
                &[],
            ))
            .unwrap_or_else(|_| unreachable!());
        assert!(graph.seal().is_err());
    }
}
