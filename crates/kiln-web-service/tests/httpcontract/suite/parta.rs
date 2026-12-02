pub struct SchemaContext<'a> {
    pub openapi: &'a serde_json::Value,
    pub components: &'a serde_json::Value,
}

impl SchemaContext<'_> {
    pub fn check(&self, body: &serde_json::Value, schema_name: &str) -> crate::harness::TestResult {
        crate::rules::validate(
            body,
            &crate::rules::schema_for(self.openapi, schema_name),
            self.components,
        )
        .map_err(|error| format!("{schema_name} schema: {error}").into())
    }
}

pub fn check_get_schema(
    engine: &mut kiln_web_service::engine::Engine,
    ctx: &SchemaContext<'_>,
    path: &str,
    role: kiln_web_service::engine::Role,
    expected: (u16, &str),
) -> crate::harness::TestResult<serde_json::Value> {
    let (status, schema_name) = expected;
    let resp = crate::harness::get(engine, path, role)?;
    assert_eq!(resp.status, status);
    let parsed = crate::harness::value(&resp)?;
    ctx.check(&parsed, schema_name)?;
    Ok(parsed)
}

fn validate_core_and_error_endpoints(
    engine: &mut kiln_web_service::engine::Engine,
    ctx: &SchemaContext<'_>,
    run_id: &str,
) -> crate::harness::TestResult {
    let _projects = check_get_schema(
        engine,
        ctx,
        "/api/projects",
        kiln_web_service::engine::Role::Operator,
        (200, "ProjectList"),
    )?;
    let _runs = check_get_schema(
        engine,
        ctx,
        "/api/runs?limit=1",
        kiln_web_service::engine::Role::Viewer,
        (200, "RunPage"),
    )?;
    let _run = check_get_schema(
        engine,
        ctx,
        &format!("/api/runs/{run_id}"),
        kiln_web_service::engine::Role::Viewer,
        (200, "RunView"),
    )?;
    let binding_path = format!("/api/runs/{run_id}/execution-binding");
    for role in [
        kiln_web_service::engine::Role::Worker,
        kiln_web_service::engine::Role::Operator,
    ] {
        let _binding =
            check_get_schema(engine, ctx, &binding_path, role, (200, "ExecutionBinding"))?;
    }
    let _artifacts = check_get_schema(
        engine,
        ctx,
        &format!("/api/runs/{run_id}/artifacts"),
        kiln_web_service::engine::Role::Viewer,
        (200, "ArtifactList"),
    )?;
    for (path, role, status) in [
        (
            "/api/runs/no-such-run",
            kiln_web_service::engine::Role::Viewer,
            404,
        ),
        ("/api/projects", kiln_web_service::engine::Role::Worker, 403),
        (
            "/api/runs/any/execution-binding",
            kiln_web_service::engine::Role::Viewer,
            403,
        ),
        (
            "/api/runs?limit=0",
            kiln_web_service::engine::Role::Viewer,
            400,
        ),
    ] {
        let _err = check_get_schema(engine, ctx, path, role, (status, "Error"))?;
    }
    Ok(())
}

#[test]
fn http_contract_openapi_canonical() -> crate::harness::TestResult {
    let openapi = crate::rules::load_openapi()?;
    let committed = std::fs::read_to_string(crate::rules::openapi_path())?;
    let canonical = serde_json::to_string_pretty(&openapi)? + "\n";
    assert_eq!(committed, canonical);
    Ok(())
}

#[test]
fn http_contract_real_responses_validate_schema() -> crate::harness::TestResult {
    let openapi = crate::rules::load_openapi()?;
    let components = openapi
        .get("components")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let ctx = SchemaContext {
        openapi: &openapi,
        components: &components,
    };
    let (_root, profile, _rev) = crate::harness::fixture()?;
    let backend = std::sync::Arc::new(parking_lot::Mutex::new(crate::mock::Backend::new()));
    let mut engine = crate::harness::open(profile, backend)?;
    crate::harness::enroll(&mut engine)?;
    let started = crate::harness::start(&mut engine, "contract-run")?;
    let run = crate::harness::value(&started)?;
    let run_id = crate::harness::field(&run, "id")?
        .as_str()
        .ok_or("run id absent")?
        .to_owned();
    validate_core_and_error_endpoints(&mut engine, &ctx, &run_id)?;
    let fanout_id = super::partc::validate_runbook_and_fanout_endpoints(&mut engine, &ctx)?;
    super::partc::validate_fanout_controls_and_rollups(&mut engine, &ctx, &fanout_id)?;
    Ok(())
}
