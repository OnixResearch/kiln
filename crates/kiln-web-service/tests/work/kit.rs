pub struct Board {
    pub alpha: serde_json::Value,
    pub review: serde_json::Value,
    pub request: serde_json::Value,
    pub view: serde_json::Value,
    pub private: serde_json::Value,
}

pub fn board(
    workspace: &kiln_web_service::work::Workspace,
    query: &str,
    actor: &str,
) -> kiln_web_service::engine::ApiResponse {
    let target = if query.is_empty() {
        "/api/work/board".to_owned()
    } else {
        format!("/api/work/board?{query}")
    };
    workspace.response(
        "GET",
        &target,
        &[],
        kiln_web_service::engine::Role::Viewer,
        actor,
        999,
    )
}

pub fn board_with_ci(
    workspace: &kiln_web_service::work::Workspace,
    query: &str,
    actor: &str,
    ci: &kiln_web_service::work::ci::CiFacts,
) -> kiln_web_service::engine::ApiResponse {
    let target = if query.is_empty() {
        "/api/work/board".to_owned()
    } else {
        format!("/api/work/board?{query}")
    };
    workspace.response_with_ci(
        "GET",
        &target,
        &[],
        kiln_web_service::engine::Role::Viewer,
        actor,
        999,
        ci,
    )
}

pub fn column_statuses(projection: &serde_json::Value) -> super::helpers::TestResult<Vec<String>> {
    let columns = super::helpers::field(projection, "/columns")?
        .as_array()
        .ok_or("columns missing")?;
    let mut statuses = Vec::with_capacity(columns.len());
    for lane in columns {
        let status = super::helpers::field(lane, "/status")?
            .as_str()
            .unwrap_or("")
            .to_owned();
        statuses.push(status);
    }
    Ok(statuses)
}

pub fn lane<'a>(
    projection: &'a serde_json::Value,
    status: &str,
) -> super::helpers::TestResult<&'a serde_json::Value> {
    let columns = super::helpers::field(projection, "/columns")?
        .as_array()
        .ok_or("columns missing")?;
    for col in columns {
        if super::helpers::field(col, "/status")? == status {
            return Ok(col);
        }
    }
    Err(format!("column {status} missing").into())
}

pub fn card_ids(lane_val: &serde_json::Value) -> super::helpers::TestResult<Vec<String>> {
    let Some(cards) = super::helpers::field(lane_val, "/cards")?.as_array() else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::with_capacity(cards.len());
    for card in cards {
        let id = super::helpers::field(card, "/id")?
            .as_str()
            .unwrap_or("")
            .to_owned();
        ids.push(id);
    }
    Ok(ids)
}

fn create_teams_and_issues(
    workspace: &kiln_web_service::work::Workspace,
) -> super::helpers::TestResult<(serde_json::Value, serde_json::Value)> {
    let alice = super::helpers::ALICE;
    let alpha = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "team-alpha",
            "team",
            serde_json::json!({"title": "Alpha", "workflow": ["review"]}),
        ),
        alice,
        100,
    )?)?;
    let beta = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "team-beta",
            "team",
            serde_json::json!({"title": "Beta", "workflow": ["deploying"]}),
        ),
        alice,
        101,
    )?)?;
    let alpha_id = super::helpers::text(&alpha, "/id")?;
    super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "issue-backlog",
            "issue",
            serde_json::json!({"title": "Fix login", "team": alpha_id, "labels": ["bug"]}),
        ),
        alice,
        102,
    )?)?;
    let review = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "issue-review",
            "issue",
            serde_json::json!({"title": "Review docs", "team": alpha_id, "status": "review"}),
        ),
        alice,
        103,
    )?)?;
    super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "issue-deploying",
            "issue",
            serde_json::json!({
                "title": "Deploy",
                "team": super::helpers::text(&beta, "/id")?,
                "status": "deploying"
            }),
        ),
        alice,
        104,
    )?)?;
    Ok((alpha, review))
}

/// Two teams with their own statuses, three issues, a request and two views:
/// a shared team-scoped board with configured columns and Alice's private list view.
pub fn board_fixture(
    workspace: &kiln_web_service::work::Workspace,
) -> super::helpers::TestResult<Board> {
    let alice = super::helpers::ALICE;
    let (alpha, review) = create_teams_and_issues(workspace)?;
    let alpha_id = super::helpers::text(&alpha, "/id")?;
    let request = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "request-one",
            "request",
            serde_json::json!({"title": "Customer ask", "status": "triage", "customer": "Acme"}),
        ),
        alice,
        105,
    )?)?;
    let view = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "view-board",
            "view",
            serde_json::json!({
                "title": "Alpha board",
                "view": {
                    "filters": {"team": alpha_id},
                    "sort": "title",
                    "group_by": "none",
                    "layout": "board",
                    "shared": true,
                    "board": {"columns": ["triage", "backlog", "review", "completed"]}
                }
            }),
        ),
        alice,
        106,
    )?)?;
    let private = super::helpers::accepted(super::helpers::post(
        workspace,
        &super::helpers::create(
            "view-private",
            "view",
            serde_json::json!({
                "title": "Mine",
                "view": {
                    "filters": {},
                    "sort": "updated",
                    "group_by": "status",
                    "layout": "list",
                    "shared": false
                }
            }),
        ),
        alice,
        107,
    )?)?;
    Ok(Board {
        alpha,
        review,
        request,
        view,
        private,
    })
}
