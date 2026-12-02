//! Public retained CI run reader for exact-revision code review facts.

const MAX_PAGES: usize = 32;
const MAX_ITEMS: usize = 512;

fn parse_node_check(
    node: &serde_json::Value,
) -> crate::app::Result<kiln_core::change_review::CiCheck> {
    let outcome = match crate::state::critique::text(node, "/state")? {
        "Completed" => "pass",
        "Failed" => "fail",
        "Cancelled" => "cancelled",
        "Skipped" => "skipped",
        _ => "unknown",
    };
    Ok(kiln_core::change_review::CiCheck {
        name: crate::state::critique::text(node, "/id")?.into(),
        kind: crate::state::critique::text(node, "/kind")?.into(),
        outcome: outcome.into(),
        artifact_digest: None,
    })
}

fn parse_run_row(run: &serde_json::Value) -> crate::app::Result<kiln_core::change_review::CiFact> {
    let outcome = crate::state::critique::text(run, "/outcome")?;
    let nodes = run
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .ok_or("Run nodes absent")?;
    let checks = nodes
        .iter()
        .map(parse_node_check)
        .collect::<crate::app::Result<Vec<_>>>()?;
    Ok(kiln_core::change_review::CiFact {
        project: crate::state::critique::text(run, "/project_id")?.into(),
        repository: crate::state::critique::text(run, "/repository/native_id")?.into(),
        revision: crate::state::critique::text(run, "/source_revision")?.into(),
        run_id: crate::state::critique::text(run, "/id")?.into(),
        ordinal: run
            .get("ordinal")
            .and_then(serde_json::Value::as_u64)
            .ok_or("Run ordinal absent")?,
        success: outcome == "Success",
        full_run: run
            .get("selected_nodes")
            .and_then(serde_json::Value::as_array)
            .ok_or("Run selection absent")?
            .is_empty(),
        clean: run
            .get("dirty_snapshot")
            .is_none_or(serde_json::Value::is_null),
        scope_identity: run
            .get("scope_identity")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        terminal: matches!(outcome, "Success" | "DomainFailure" | "Cancelled"),
        untrusted: run
            .get("untrusted")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()?,
        checks,
    })
}

// Read the public, retained run projection. Never accept browser-supplied CI facts.
pub(crate) fn read(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::app::Result<Vec<kiln_core::change_review::CiFact>> {
    let mut cursor = String::new();
    let mut items = Vec::with_capacity(MAX_ITEMS);
    for _ in 0..MAX_PAGES {
        if items.len() >= MAX_ITEMS {
            break;
        }
        let path = if cursor.is_empty() {
            "/api/runs".into()
        } else {
            format!("/api/runs?cursor={cursor}")
        };
        let page = crate::app::accepted(engine.api(
            "GET",
            &path,
            &[],
            kiln_web_service::engine::Role::Operator,
        )?)?;
        let runs = page
            .get("runs")
            .ok_or("Retained run list absent")?
            .as_array()
            .ok_or("Retained run list absent")?;
        let remaining = MAX_ITEMS.saturating_sub(items.len());
        let batch = runs
            .iter()
            .take(remaining)
            .map(parse_run_row)
            .collect::<crate::app::Result<Vec<_>>>()?;
        items.extend(batch);
        if items.len() >= MAX_ITEMS {
            break;
        }
        match page
            .get("next_cursor")
            .ok_or("Run cursor field absent")?
            .as_str()
        {
            Some(next) if next != cursor => cursor = next.into(),
            Some(_) => return Err("Retained run cursor did not advance".into()),
            None => break,
        }
    }
    Ok(items)
}
