//! Bounded prototype for the optional graph source: one graph snapshot, two
//! project layouts and one shared entity, reproduced after a restart. Every
//! fact is synthetic; no repository is converted or published.

fn id(seed: &str) -> Result<kiln_core::types::ContentId, String> {
    kiln_core::types::ContentId::from_blake3_hex(blake3::hash(seed.as_bytes()).to_hex().to_string())
        .map_err(|err| format!("{err:?}"))
}

fn mint(operation: &str) -> Result<kiln_core::source_graph::Mint, String> {
    Ok(kiln_core::source_graph::Mint {
        operation: id(operation)?,
        sequence: 0,
    })
}

fn package(
    graph: &mut kiln_core::source_graph::SourceGraph,
    operation: &str,
    name: &str,
) -> Result<kiln_core::source_graph::PackageId, String> {
    match graph.create_package(mint(operation)?, name) {
        Ok(kiln_core::source_graph::Outcome::PackageCreated { package }) => Ok(package),
        other => Err(format!("unexpected package creation outcome: {other:?}")),
    }
}

fn project(
    id: &str,
    package: &kiln_core::source_graph::PackageId,
) -> kiln_core::source_graph::GraphLayout {
    kiln_core::source_graph::GraphLayout {
        id: id.into(),
        mounts: vec![kiln_core::source_graph::LayoutMount {
            package: package.clone(),
            prefix: String::new(),
        }],
        generated: Vec::new(),
    }
}

fn exports(
    graph: &kiln_core::source_graph::SourceGraph,
    layouts: &[kiln_core::source_graph::GraphLayout],
    exporter: &kiln_core::projection::ComponentVersion,
) -> Result<Vec<kiln_core::source_graph::ExportRecord>, String> {
    layouts
        .iter()
        .map(|layout| {
            let admitted = kiln_core::source_graph::admit_layout(layout, graph)
                .map_err(|err| format!("{err:?}"))?;
            kiln_core::source_graph::export(graph, &admitted, exporter, None)
                .map_err(|err| format!("{err:?}"))
        })
        .collect()
}

// r[verify kiln.source.graph.identity]
#[test]
fn one_snapshot_two_layouts_and_one_shared_entity_reproduce_after_restart() -> Result<(), String> {
    let mut graph = kiln_core::source_graph::SourceGraph::new(id("prototype repository")?)
        .map_err(|err| format!("{err:?}"))?;
    let library = package(&mut graph, "create library package", "library")?;
    let application = package(&mut graph, "create application package", "application")?;
    let shared = match graph.create_file(
        mint("create shared entity")?,
        &library,
        "src/lib.rs",
        id("shared bytes")?,
        kiln_core::source_graph::FileMode::Regular,
    ) {
        Ok(kiln_core::source_graph::Outcome::Created { file, .. }) => file,
        other => return Err(format!("unexpected file creation outcome: {other:?}")),
    };
    graph
        .alias(&shared, &application, "vendor/library/lib.rs")
        .map_err(|err| format!("{err:?}"))?;
    graph
        .create_file(
            mint("create application entity")?,
            &application,
            "src/main.rs",
            id("application bytes")?,
            kiln_core::source_graph::FileMode::Regular,
        )
        .map_err(|err| format!("{err:?}"))?;
    let library_root = graph.root();
    graph
        .pin_dependency(&application, &library, library_root)
        .map_err(|err| format!("{err:?}"))?;

    // Two project layouts over one snapshot; the shared entity appears in both.
    let layouts = [
        project("library-project", &library),
        project("application-project", &application),
    ];
    let exporter = kiln_core::projection::ComponentVersion {
        name: "prototype-exporter".into(),
        version: "1".into(),
    };
    let before = exports(&graph, &layouts, &exporter)?;
    let shared_paths: Vec<&str> = before
        .iter()
        .flat_map(|record| record.entries.iter())
        .filter(|exported| {
            matches!(
                &exported.origin,
                kiln_core::source_graph::ExportOrigin::Member { file, .. } if *file == shared
            )
        })
        .map(|exported| exported.entry.path.as_str())
        .collect();
    assert_eq!(shared_paths, ["src/lib.rs", "vendor/library/lib.rs"]);

    // Restart: persist the snapshot, drop the graph and re-admit the stored claim.
    let stored = serde_json::to_vec(&graph.snapshot()).map_err(|err| format!("{err:?}"))?;
    let root = graph.root();
    drop(graph);
    let claim: kiln_core::source_graph::GraphSnapshot =
        serde_json::from_slice(&stored).map_err(|err| format!("{err:?}"))?;
    let restored =
        kiln_core::source_graph::verify_snapshot(&claim).map_err(|err| format!("{err:?}"))?;
    assert_eq!(restored.root(), root);
    assert_eq!(restored.memberships_of(&shared).count(), 2);
    assert_eq!(restored.dependencies().count(), 1);
    assert_eq!(
        exports(&restored, &layouts, &exporter)?,
        before,
        "the same relations reproduce the same projections"
    );
    Ok(())
}
