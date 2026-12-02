//! Exhaustive dependency graph cycle and gate invariant tests.

#[test]
fn invariant_dependency_graph_rejects_all_cycles_and_unknown_targets() {
    verify_all_three_node_graphs_against_oracle();
    verify_gate_cycle_and_target_diagnostics();
}

fn verify_all_three_node_graphs_against_oracle() {
    let nodes = ["a", "b", "c"];
    for mask in 0_u16..512 {
        let (adj, graph) = build_three_node_graph(&nodes, mask);
        let reach = compute_transitive_closure(adj);
        for (start_idx, start_name) in nodes.iter().enumerate() {
            let has_oracle_cycle = (0..3).any(|vertex| {
                let is_reachable = vertex == start_idx
                    || reach
                        .get(start_idx)
                        .and_then(|row| row.get(vertex))
                        .copied()
                        .unwrap_or(false);
                let is_in_cycle = reach
                    .get(vertex)
                    .and_then(|row| row.get(vertex))
                    .copied()
                    .unwrap_or(false);
                is_reachable && is_in_cycle
            });
            assert_eq!(
                super::super::has_dependency_cycle(&graph, start_name),
                has_oracle_cycle,
                "cycle oracle mismatch for mask={mask:#05x} start={start_name} graph={graph:?}"
            );
        }
    }
}

fn build_three_node_graph(
    nodes: &[&str; 3],
    mask: u16,
) -> (
    [[bool; 3]; 3],
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let mut adj = [[false; 3]; 3];
    for u_idx in 0..3 {
        for v_idx in 0..3 {
            let bit = u_idx * 3 + v_idx;
            if (mask & (1_u16 << bit)) != 0
                && let Some(row) = adj.get_mut(u_idx)
                && let Some(cell) = row.get_mut(v_idx)
            {
                *cell = true;
            }
        }
    }
    let graph: std::collections::BTreeMap<String, Vec<String>> = nodes
        .iter()
        .enumerate()
        .map(|(u_idx, u_name)| {
            let edges: Vec<String> = nodes
                .iter()
                .enumerate()
                .filter(|&(v_idx, _)| {
                    adj.get(u_idx)
                        .and_then(|row| row.get(v_idx))
                        .copied()
                        .unwrap_or(false)
                })
                .map(|(_, v_name)| (*v_name).to_owned())
                .collect();
            ((*u_name).to_owned(), edges)
        })
        .collect();
    (adj, graph)
}

fn compute_transitive_closure(mut reach: [[bool; 3]; 3]) -> [[bool; 3]; 3] {
    for mid in 0..3 {
        for src in 0..3 {
            for dst in 0..3 {
                let has_ik = reach
                    .get(src)
                    .and_then(|row| row.get(mid))
                    .copied()
                    .unwrap_or(false);
                let has_kj = reach
                    .get(mid)
                    .and_then(|row| row.get(dst))
                    .copied()
                    .unwrap_or(false);
                if has_ik
                    && has_kj
                    && let Some(row) = reach.get_mut(src)
                    && let Some(cell) = row.get_mut(dst)
                {
                    *cell = true;
                }
            }
        }
    }
    reach
}

fn verify_gate_cycle_and_target_diagnostics() {
    let archived = std::collections::BTreeSet::from(["archived-base".to_owned()]);

    let self_graph = std::collections::BTreeMap::from([("a".to_owned(), vec!["a".to_owned()])]);
    let (errs, _) = super::super::validate_change_gates(
        &super::detail_with_deps("a", vec!["a".to_owned()]),
        &self_graph,
        &archived,
    );
    assert!(errs.iter().any(|msg| msg.contains("self-dependency")));
    assert!(errs.iter().any(|msg| msg.contains("cycle")));

    let two_cycle = std::collections::BTreeMap::from([
        ("a".to_owned(), vec!["b".to_owned()]),
        ("b".to_owned(), vec!["a".to_owned()]),
    ]);
    let (errs, _) = super::super::validate_change_gates(
        &super::detail_with_deps("a", vec!["b".to_owned()]),
        &two_cycle,
        &archived,
    );
    assert!(errs.iter().any(|msg| msg.contains("cycle")));

    let three_cycle = std::collections::BTreeMap::from([
        ("a".to_owned(), vec!["b".to_owned()]),
        ("b".to_owned(), vec!["c".to_owned()]),
        ("c".to_owned(), vec!["a".to_owned()]),
    ]);
    let (errs, _) = super::super::validate_change_gates(
        &super::detail_with_deps("a", vec!["b".to_owned()]),
        &three_cycle,
        &archived,
    );
    assert!(errs.iter().any(|msg| msg.contains("cycle")));

    let unknown_graph =
        std::collections::BTreeMap::from([("a".to_owned(), vec!["ghost-change".to_owned()])]);
    let (errs, _) = super::super::validate_change_gates(
        &super::detail_with_deps("a", vec!["ghost-change".to_owned()]),
        &unknown_graph,
        &archived,
    );
    assert!(errs.iter().any(|msg| msg.contains("does not exist")));

    let diamond_graph = std::collections::BTreeMap::from([
        (
            "a".to_owned(),
            vec!["b".to_owned(), "c".to_owned(), "archived-base".to_owned()],
        ),
        ("b".to_owned(), vec!["d".to_owned()]),
        ("c".to_owned(), vec!["d".to_owned()]),
        ("d".to_owned(), Vec::new()),
    ]);
    let (errs, warnings) = super::super::validate_change_gates(
        &super::detail_with_deps(
            "a",
            vec!["b".to_owned(), "c".to_owned(), "archived-base".to_owned()],
        ),
        &diamond_graph,
        &archived,
    );
    assert!(errs.is_empty(), "expected clean DAG pass, got {errs:?}");
    assert!(warnings.is_empty());
}
