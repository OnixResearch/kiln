use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use onix_fleet_wire_core::canonical_json::try_canonical_python_json_string;

use super::error::AspenBridgeError;
use super::systemd_loader::load_systemd_units_and_fstab;
use super::systemd_parse::{
    LoadedGenerationUnits, SystemdCycle, SystemdDagEdge, SystemdDagReport,
    is_early_boot_core_service, is_network_filesystem, is_udev_managed_device,
    normalize_fstab_device, normalize_mount_path, resolve_unit_alias, systemd_escape_device_path,
    systemd_escape_mount_path,
};
use super::{SYSTEMD_DAG_PROOF_DOMAIN, SYSTEMD_DAG_REPORT_SCHEMA};

#[derive(Default)]
struct OrderingGraph {
    nodes: BTreeSet<String>,
    adj: BTreeMap<String, BTreeSet<String>>,
    reasons: BTreeMap<(String, String), BTreeSet<String>>,
}

impl OrderingGraph {
    fn add_node(&mut self, node: &str) {
        if !node.is_empty() {
            let _ = self.nodes.insert(node.to_owned());
        }
    }

    fn add_edge(&mut self, from: &str, to: &str, reason: impl Into<String>) {
        if from.is_empty() || to.is_empty() {
            return;
        }
        let from_owned = from.to_owned();
        let to_owned = to.to_owned();
        let _ = self.nodes.insert(from_owned.clone());
        let _ = self.nodes.insert(to_owned.clone());
        let _ = self
            .adj
            .entry(from_owned.clone())
            .or_default()
            .insert(to_owned.clone());
        let _ = self
            .reasons
            .entry((from_owned, to_owned))
            .or_default()
            .insert(reason.into());
    }

    fn edge_count(&self) -> usize {
        self.adj.values().map(BTreeSet::len).sum()
    }

    fn primary_reason(&self, from: &str, to: &str) -> String {
        self.reasons
            .get(&(from.to_owned(), to.to_owned()))
            .and_then(|set| set.iter().next())
            .cloned()
            .unwrap_or_else(|| "ordering edge".to_owned())
    }

    /// Run Kahn's algorithm to count nodes that cannot be topologically ordered
    /// (nodes inside or downstream of a directed cycle).
    fn kahn_blocked_count(&self) -> usize {
        let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
        for node in &self.nodes {
            let _ = indegree.insert(node.as_str(), 0);
        }
        for targets in self.adj.values() {
            for to in targets {
                if let Some(deg) = indegree.get_mut(to.as_str()) {
                    *deg = deg.saturating_add(1);
                }
            }
        }
        let mut ready: BTreeSet<&str> = indegree
            .iter()
            .filter_map(|(&node, &deg)| (deg == 0).then_some(node))
            .collect();
        let mut ordered = 0usize;
        while let Some(u) = ready.pop_first() {
            ordered = ordered.saturating_add(1);
            if let Some(neighbors) = self.adj.get(u) {
                for v in neighbors {
                    if let Some(deg) = indegree.get_mut(v.as_str()) {
                        *deg = deg.saturating_sub(1);
                        if *deg == 0 {
                            let _ = ready.insert(v.as_str());
                        }
                    }
                }
            }
        }
        self.nodes.len().saturating_sub(ordered)
    }

    /// Iterative Tarjan SCC algorithm returning all cyclic strongly connected components
    /// (size >= 2, or size == 1 with a self-loop), sorted deterministically.
    fn cyclic_sccs(&self) -> Vec<BTreeSet<String>> {
        let ordered_nodes: Vec<String> = self.nodes.iter().cloned().collect();
        let mut node_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
        for (idx, name) in ordered_nodes.iter().enumerate() {
            let _ = node_to_idx.insert(name.as_str(), idx);
        }

        let mut indexed_adj: Vec<Vec<usize>> = vec![Vec::new(); ordered_nodes.len()];
        for (idx, name) in ordered_nodes.iter().enumerate() {
            if let Some(neighbors) = self.adj.get(name)
                && let Some(slot) = indexed_adj.get_mut(idx)
            {
                for target in neighbors {
                    if let Some(&t_idx) = node_to_idx.get(target.as_str()) {
                        slot.push(t_idx);
                    }
                }
            }
        }

        let n = ordered_nodes.len();
        let mut disc: Vec<Option<usize>> = vec![None; n];
        let mut low: Vec<usize> = vec![0; n];
        let mut on_stack: Vec<bool> = vec![false; n];
        let mut tarjan_stack: Vec<usize> = Vec::new();
        let mut call_stack: Vec<(usize, usize)> = Vec::new();
        let mut next_index = 0usize;
        let mut sccs: Vec<BTreeSet<String>> = Vec::new();

        for start in 0..n {
            if disc.get(start).copied().flatten().is_some() {
                continue;
            }
            if let Some(d) = disc.get_mut(start) {
                *d = Some(next_index);
            }
            if let Some(l) = low.get_mut(start) {
                *l = next_index;
            }
            next_index = next_index.saturating_add(1);
            tarjan_stack.push(start);
            if let Some(flag) = on_stack.get_mut(start) {
                *flag = true;
            }
            call_stack.push((start, 0));

            while let Some((v, neighbor_pos)) = call_stack.last().copied() {
                let maybe_w = indexed_adj
                    .get(v)
                    .and_then(|neighbors| neighbors.get(neighbor_pos))
                    .copied();
                if let Some(w) = maybe_w {
                    if let Some(top) = call_stack.last_mut() {
                        top.1 = neighbor_pos.saturating_add(1);
                    }
                    if disc.get(w).copied().flatten().is_none() {
                        if let Some(d) = disc.get_mut(w) {
                            *d = Some(next_index);
                        }
                        if let Some(l) = low.get_mut(w) {
                            *l = next_index;
                        }
                        next_index = next_index.saturating_add(1);
                        tarjan_stack.push(w);
                        if let Some(flag) = on_stack.get_mut(w) {
                            *flag = true;
                        }
                        call_stack.push((w, 0));
                    } else if on_stack.get(w).copied().unwrap_or(false) {
                        let w_disc = disc.get(w).copied().flatten().unwrap_or(usize::MAX);
                        if let Some(v_low) = low.get_mut(v) {
                            *v_low = (*v_low).min(w_disc);
                        }
                    }
                } else {
                    let _ = call_stack.pop();
                    let v_low = low.get(v).copied().unwrap_or(0);
                    let v_disc = disc.get(v).copied().flatten().unwrap_or(usize::MAX);
                    if let Some(&(parent, _)) = call_stack.last()
                        && let Some(parent_low) = low.get_mut(parent)
                    {
                        *parent_low = (*parent_low).min(v_low);
                    }
                    if v_low == v_disc {
                        let mut comp_indices = Vec::new();
                        while let Some(w) = tarjan_stack.pop() {
                            if let Some(flag) = on_stack.get_mut(w) {
                                *flag = false;
                            }
                            comp_indices.push(w);
                            if w == v {
                                break;
                            }
                        }
                        let is_cyclic = if comp_indices.len() >= 2 {
                            true
                        } else if let Some(&only) = comp_indices.first() {
                            indexed_adj
                                .get(only)
                                .is_some_and(|neighbors| neighbors.contains(&only))
                        } else {
                            false
                        };
                        if is_cyclic {
                            let mut names = BTreeSet::new();
                            for c_idx in comp_indices {
                                if let Some(name) = ordered_nodes.get(c_idx) {
                                    let _ = names.insert(name.clone());
                                }
                            }
                            sccs.push(names);
                        }
                    }
                }
            }
        }

        sccs.sort();
        sccs
    }

    /// Extract a minimal deterministic elementary cycle from a cyclic SCC via BFS.
    fn extract_shortest_cycle_in_scc(&self, scc: &BTreeSet<String>) -> Option<SystemdCycle> {
        let start = scc.iter().next()?.clone();
        if self
            .adj
            .get(&start)
            .is_some_and(|neighbors| neighbors.contains(&start))
        {
            return Some(SystemdCycle {
                units: vec![start.clone(), start.clone()],
                edges: vec![SystemdDagEdge {
                    from: start.clone(),
                    to: start.clone(),
                    reason: self.primary_reason(&start, &start),
                }],
            });
        }

        let mut parent: BTreeMap<String, String> = BTreeMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        if let Some(first_hops) = self.adj.get(&start) {
            for hop in first_hops {
                if scc.contains(hop) {
                    let _ = parent.insert(hop.clone(), start.clone());
                    queue.push_back(hop.clone());
                }
            }
        }

        let mut found_pred_of_start: Option<String> = None;
        while let Some(curr) = queue.pop_front() {
            if let Some(neighbors) = self.adj.get(&curr) {
                for next in neighbors {
                    if !scc.contains(next) {
                        continue;
                    }
                    if next == &start {
                        found_pred_of_start = Some(curr.clone());
                        break;
                    }
                    if !parent.contains_key(next) {
                        let _ = parent.insert(next.clone(), curr.clone());
                        queue.push_back(next.clone());
                    }
                }
            }
            if found_pred_of_start.is_some() {
                break;
            }
        }

        let mut chain = vec![start.clone()];
        let mut cursor = found_pred_of_start?;
        let mut reversed_middle = Vec::new();
        let max_hops = scc.len().saturating_add(1);
        let mut steps = 0usize;
        while cursor != start && steps < max_hops {
            reversed_middle.push(cursor.clone());
            cursor = parent.get(&cursor)?.clone();
            steps = steps.saturating_add(1);
        }
        reversed_middle.reverse();
        chain.extend(reversed_middle);
        chain.push(start);

        let mut edges = Vec::with_capacity(chain.len().saturating_sub(1));
        for pair in chain.windows(2) {
            if let (Some(from), Some(to)) = (pair.first(), pair.get(1)) {
                edges.push(SystemdDagEdge {
                    from: from.clone(),
                    to: to.clone(),
                    reason: self.primary_reason(from, to),
                });
            }
        }
        Some(SystemdCycle {
            units: chain,
            edges,
        })
    }

    fn detect_cycles(&self) -> Vec<SystemdCycle> {
        let mut cycles = Vec::new();
        for scc in self.cyclic_sccs() {
            if let Some(cycle) = self.extract_shortest_cycle_in_scc(&scc) {
                cycles.push(cycle);
            }
        }
        cycles
    }
}

fn ancestor_mount_paths(path: &str) -> Vec<String> {
    let normalized = normalize_mount_path(path);
    let mut ancestors = Vec::new();
    let mut current = normalized;
    loop {
        ancestors.push(current.clone());
        if current == "/" {
            break;
        }
        match current.rfind('/') {
            Some(0) | None => current = "/".to_owned(),
            Some(idx) => current.truncate(idx),
        }
    }
    ancestors
}

fn build_systemd_ordering_graph(loaded: &LoadedGenerationUnits) -> OrderingGraph {
    let mut graph = OrderingGraph::default();
    let aliases = &loaded.unit_aliases;
    let masked_units = &loaded.masked_units;

    // Standard systemd early-boot target spine.
    graph.add_edge(
        "local-fs-pre.target",
        "local-fs.target",
        "systemd core target ordering (local-fs-pre -> local-fs)",
    );
    graph.add_edge(
        "local-fs.target",
        "sysinit.target",
        "systemd core target ordering (local-fs -> sysinit)",
    );
    graph.add_edge(
        "systemd-udevd.service",
        "sysinit.target",
        "systemd core target ordering (systemd-udevd -> sysinit)",
    );
    graph.add_edge(
        "systemd-udevd.service",
        "systemd-udev-trigger.service",
        "systemd core udev ordering (udevd -> udev-trigger)",
    );
    graph.add_edge(
        "systemd-udev-trigger.service",
        "sysinit.target",
        "systemd core target ordering (udev-trigger -> sysinit)",
    );
    graph.add_edge(
        "sysinit.target",
        "basic.target",
        "systemd core target ordering (sysinit -> basic)",
    );
    graph.add_edge(
        "basic.target",
        "multi-user.target",
        "systemd core target ordering (basic -> multi-user)",
    );

    let mut mount_point_to_unit: BTreeMap<String, String> = BTreeMap::new();

    // 1. Add fstab-generated mount & device edges (`systemd-fstab-generator`).
    for mount in &loaded.fstab_mounts {
        let mount_unit = resolve_unit_alias(&mount.mount_unit, aliases);
        if masked_units.contains(&mount_unit) {
            continue;
        }
        graph.add_node(&mount_unit);
        let _ = mount_point_to_unit.insert(mount.mount_point.clone(), mount_unit.clone());

        let is_noauto = mount.options.iter().any(|opt| opt == "noauto");
        let is_nofail = mount.options.iter().any(|opt| opt == "nofail");
        let is_net = is_network_filesystem(&mount.fs_type, &mount.options);

        if mount.mount_point != "/" && is_udev_managed_device(&mount.normalized_what) {
            let dev_unit = systemd_escape_device_path(&mount.normalized_what);
            graph.add_edge(
                "systemd-udevd.service",
                &dev_unit,
                format!(
                    "udev populates '{}' for fstab mount '{}'",
                    mount.raw_what, mount.mount_point
                ),
            );
            graph.add_edge(
                &dev_unit,
                &mount_unit,
                format!(
                    "fstab mount '{}' waits for device '{}'",
                    mount.mount_point, dev_unit
                ),
            );
        }

        if mount.mount_point != "/" && !is_noauto && !is_nofail {
            if is_net {
                graph.add_edge(
                    &mount_unit,
                    "remote-fs.target",
                    format!(
                        "fstab remote mount '{}' Before=remote-fs.target",
                        mount.mount_point
                    ),
                );
            } else {
                graph.add_edge(
                    &mount_unit,
                    "local-fs.target",
                    format!(
                        "fstab local mount '{}' Before=local-fs.target",
                        mount.mount_point
                    ),
                );
            }
        }
    }

    // 2. Register explicit *.mount units' [Mount] metadata before resolving RequiresMountsFor=.
    for (raw_unit_name, parsed) in &loaded.units {
        let unit_name = resolve_unit_alias(raw_unit_name, aliases);
        if !unit_name.ends_with(".mount") || masked_units.contains(&unit_name) {
            continue;
        }
        graph.add_node(&unit_name);
        if let Some(where_path) = &parsed.mount_where {
            let _ = mount_point_to_unit.insert(where_path.clone(), unit_name.clone());
            if let Some(what_raw) = &parsed.mount_what {
                let normalized_what = normalize_fstab_device(what_raw);
                if where_path != "/" && is_udev_managed_device(&normalized_what) {
                    let dev_unit = systemd_escape_device_path(&normalized_what);
                    graph.add_edge(
                        "systemd-udevd.service",
                        &dev_unit,
                        format!("udev populates '{what_raw}' for mount unit '{unit_name}'"),
                    );
                    graph.add_edge(
                        &dev_unit,
                        &unit_name,
                        format!("mount unit '{unit_name}' waits for device '{dev_unit}'"),
                    );
                }
            }
            let fs_type = parsed.mount_type.as_deref().unwrap_or("");
            let is_net = is_network_filesystem(fs_type, &parsed.mount_options);
            if where_path != "/" && parsed.default_dependencies && !is_net {
                graph.add_edge(
                    &unit_name,
                    "local-fs.target",
                    format!("mount unit '{unit_name}' DefaultDependencies Before=local-fs.target"),
                );
            }
        }
    }

    // 3. Add explicit unit ordering edges (`Before=`, `After=`, `RequiresMountsFor=`, defaults).
    for (raw_unit_name, parsed) in &loaded.units {
        let unit_name = resolve_unit_alias(raw_unit_name, aliases);
        if masked_units.contains(&unit_name) {
            continue;
        }
        graph.add_node(&unit_name);

        for raw_target in &parsed.before {
            let target = resolve_unit_alias(raw_target, aliases);
            if !masked_units.contains(&target) {
                graph.add_edge(
                    &unit_name,
                    &target,
                    format!("{unit_name} declares Before={raw_target}"),
                );
            }
        }

        for raw_dep in &parsed.after {
            let dep = resolve_unit_alias(raw_dep, aliases);
            if !masked_units.contains(&dep) {
                graph.add_edge(
                    &dep,
                    &unit_name,
                    format!("{unit_name} declares After={raw_dep}"),
                );
            }
        }

        for req_path in &parsed.requires_mounts_for {
            let mut matched_any = false;
            for ancestor in ancestor_mount_paths(req_path) {
                if let Some(mount_unit) = mount_point_to_unit.get(&ancestor) {
                    if !masked_units.contains(mount_unit) {
                        graph.add_edge(
                            mount_unit,
                            &unit_name,
                            format!(
                                "{unit_name} declares RequiresMountsFor={req_path} -> {mount_unit}"
                            ),
                        );
                    }
                    matched_any = true;
                }
            }
            if !matched_any {
                let normalized = normalize_mount_path(req_path);
                if normalized != "/" {
                    let inferred_mount =
                        resolve_unit_alias(&systemd_escape_mount_path(&normalized), aliases);
                    if !masked_units.contains(&inferred_mount) {
                        graph.add_edge(
                            &inferred_mount,
                            &unit_name,
                            format!(
                                "{unit_name} declares RequiresMountsFor={req_path} -> {inferred_mount}"
                            ),
                        );
                    }
                }
            }
        }

        if parsed.default_dependencies {
            if unit_name.ends_with(".service") && !is_early_boot_core_service(&unit_name) {
                graph.add_edge(
                    "sysinit.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=sysinit.target"),
                );
                graph.add_edge(
                    "basic.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=basic.target"),
                );
            } else if unit_name.ends_with(".socket") {
                graph.add_edge(
                    "sysinit.target",
                    &unit_name,
                    format!("{unit_name} DefaultDependencies=yes implies After=sysinit.target"),
                );
                graph.add_edge(
                    &unit_name,
                    "sockets.target",
                    format!("{unit_name} DefaultDependencies=yes implies Before=sockets.target"),
                );
                graph.add_edge(
                    "sockets.target",
                    "basic.target",
                    "systemd core target ordering (sockets -> basic)",
                );
            }
        }
    }

    graph
}

pub(super) fn domain_blake3_canonical_json(
    domain: &str,
    value: &serde_json::Value,
) -> Result<String, AspenBridgeError> {
    let canonical = try_canonical_python_json_string(value).map_err(|err| {
        AspenBridgeError::CanonicalJsonFailed {
            detail: err.to_string(),
        }
    })?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain.as_bytes());
    hasher.update(b"\0");
    hasher.update(canonical.as_bytes());
    Ok(hasher.finalize().to_hex().to_string())
}

fn compute_dag_proof_digest(report: &SystemdDagReport) -> String {
    let payload = serde_json::json!({
        "schema": report.schema,
        "passed": report.passed,
        "units_parsed": report.units_parsed,
        "fstab_mounts_parsed": report.fstab_mounts_parsed,
        "node_count": report.node_count,
        "edge_count": report.edge_count,
        "masked_units": report.masked_units,
        "cycles": report.cycles,
        "errors": report.errors,
    });
    domain_blake3_canonical_json(SYSTEMD_DAG_PROOF_DOMAIN, &payload).unwrap_or_else(|_| {
        let mut hasher = blake3::Hasher::new();
        hasher.update(SYSTEMD_DAG_PROOF_DOMAIN.as_bytes());
        hasher.update(b"\0fallback");
        hasher.finalize().to_hex().to_string()
    })
}

pub(super) fn finalize_dag_report(loaded: &LoadedGenerationUnits) -> SystemdDagReport {
    let graph = build_systemd_ordering_graph(loaded);
    let cycles = graph.detect_cycles();
    let kahn_blocked = graph.kahn_blocked_count();
    let mut errors = loaded.errors.clone();
    if kahn_blocked > 0 && cycles.is_empty() {
        errors.push(format!(
            "Kahn topological sort detected {kahn_blocked} cyclic/blocked node(s) without SCC witness"
        ));
    }

    let masked_units: Vec<String> = loaded.masked_units.iter().cloned().collect();
    let total_units = loaded
        .units
        .len()
        .saturating_add(loaded.template_sources.len());
    let units_parsed = u64::try_from(total_units).unwrap_or(u64::MAX);
    let fstab_mounts_parsed = u64::try_from(loaded.fstab_mounts.len()).unwrap_or(u64::MAX);
    let node_count = u64::try_from(graph.nodes.len()).unwrap_or(u64::MAX);
    let edge_count = u64::try_from(graph.edge_count()).unwrap_or(u64::MAX);
    let passed = cycles.is_empty() && errors.is_empty();
    let mut report = SystemdDagReport {
        schema: SYSTEMD_DAG_REPORT_SCHEMA.to_owned(),
        passed,
        units_parsed,
        fstab_mounts_parsed,
        node_count,
        edge_count,
        masked_units,
        cycles,
        errors,
        proof_digest_blake3: String::new(),
    };
    report.proof_digest_blake3 = compute_dag_proof_digest(&report);
    report
}

/// Statically parse systemd units, drop-ins, aliases, templates, and `/etc/fstab` in
/// `generation_dir` and run iterative Tarjan SCC + Kahn cycle detection to prove the
/// boot ordering DAG is acyclic.
#[must_use]
pub fn verify_systemd_unit_dag(generation_dir: &Path) -> SystemdDagReport {
    let loaded = load_systemd_units_and_fstab(generation_dir);
    finalize_dag_report(&loaded)
}
