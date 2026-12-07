pub(crate) fn value(
    response: &kiln_web_service::engine::ApiResponse,
) -> super::env::TestResult<serde_json::Value> {
    Ok(serde_json::from_slice(&response.body)?)
}

pub(crate) fn field<'a>(
    val: &'a serde_json::Value,
    path: &str,
) -> super::env::TestResult<&'a serde_json::Value> {
    val.pointer(path)
        .ok_or_else(|| format!("missing {path}: {val}").into())
}

pub(crate) fn text(val: &serde_json::Value, path: &str) -> super::env::TestResult<String> {
    Ok(field(val, path)?.as_str().ok_or("not text")?.to_owned())
}

pub(crate) fn accepted(
    response: kiln_web_service::engine::ApiResponse,
) -> super::env::TestResult<serde_json::Value> {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    value(&response)
}

pub(crate) fn get(
    workspace: &kiln_web_service::code_review::Workspace,
    path: &str,
    actor: &str,
    ci: &[kiln_review_core::change_review::CiFact],
) -> kiln_web_service::engine::ApiResponse {
    workspace.response(
        "GET",
        path,
        &[],
        kiln_web_service::code_review::RequestContext {
            role: kiln_web_service::engine::Role::Viewer,
            principal: actor,
            now_ms: 1000,
            ci,
        },
    )
}

pub(crate) fn post(
    workspace: &kiln_web_service::code_review::Workspace,
    request: &serde_json::Value,
    actor: &str,
    ci: &[kiln_review_core::change_review::CiFact],
) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
    Ok(workspace.response(
        "POST",
        "/api/code-review/commands",
        &serde_json::to_vec(request)?,
        kiln_web_service::code_review::RequestContext {
            role: kiln_web_service::engine::Role::Viewer,
            principal: actor,
            now_ms: 1000,
            ci,
        },
    ))
}

pub(crate) fn global(request: &str, action: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "request_id": request,
        "change_id": null,
        "expected_version": null,
        "action": action
    })
}

pub(crate) fn update(
    request: &str,
    change: &serde_json::Value,
    action: serde_json::Value,
) -> super::env::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "request_id": request,
        "change_id": field(change, "/id")?,
        "expected_version": field(change, "/version")?,
        "action": action
    }))
}

pub(crate) fn create(
    workspace: &kiln_web_service::code_review::Workspace,
    fixture: &super::env::Fixture,
    request: &str,
) -> super::env::TestResult<serde_json::Value> {
    let result = accepted(post(
        workspace,
        &global(
            request,
            serde_json::json!({
                "type": "create",
                "commit": fixture.first,
                "target_ref": super::env::MAIN,
                "title": "Review this patch",
                "description": "Exact source",
                "wip": false
            }),
        ),
        super::env::ALICE,
        &[],
    )?)?;
    Ok(field(
        &detail(
            workspace,
            field(&result, "/change")?,
            super::env::ALICE,
            &[],
        )?,
        "/change",
    )?
    .clone())
}

pub(crate) fn detail(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    actor: &str,
    ci: &[kiln_review_core::change_review::CiFact],
) -> super::env::TestResult<serde_json::Value> {
    accepted(get(
        workspace,
        &format!("/api/code-review/changes/{}", text(change, "/id")?),
        actor,
        ci,
    ))
}

pub(crate) struct Step<'a> {
    pub(crate) request: &'a str,
    pub(crate) action: serde_json::Value,
    pub(crate) actor: &'a str,
    pub(crate) ci: &'a [kiln_review_core::change_review::CiFact],
}

pub(crate) fn change_after(
    workspace: &kiln_web_service::code_review::Workspace,
    change: &serde_json::Value,
    step: Step<'_>,
) -> super::env::TestResult<serde_json::Value> {
    let result = accepted(post(
        workspace,
        &update(step.request, change, step.action)?,
        step.actor,
        step.ci,
    )?)?;
    Ok(field(
        &detail(workspace, field(&result, "/change")?, step.actor, step.ci)?,
        "/change",
    )?
    .clone())
}

pub(crate) fn approved(
    workspace: &kiln_web_service::code_review::Workspace,
    fixture: &super::env::Fixture,
) -> super::env::TestResult<serde_json::Value> {
    let change = create(workspace, fixture, "create")?;
    let change = change_after(
        workspace,
        &change,
        Step {
            request: "reviewer",
            action: serde_json::json!({"type": "set_reviewer", "principal": super::env::BOB, "role": "reviewer"}),
            actor: super::env::ALICE,
            ci: &[],
        },
    )?;
    change_after(
        workspace,
        &change,
        Step {
            request: "approval",
            action: serde_json::json!({"type": "vote", "value": "approve"}),
            actor: super::env::BOB,
            ci: &[],
        },
    )
}
