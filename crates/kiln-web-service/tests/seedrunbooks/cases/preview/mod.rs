mod drift;
mod rbac;

pub fn run_dry_run_checks() -> super::super::TestResult {
    let reg = super::super::catalog::load_registry_or_export()?;
    let dir = tempfile::tempdir()?;
    let (profile, backend, revisions) = super::super::setup::build_service(dir.path(), &reg)?;
    let mut engine =
        super::super::setup::open_engine_with_ports(profile, std::sync::Arc::clone(&backend))?;
    let op_granted =
        super::super::principal("local:operator", kiln_web_service::engine::Role::Operator);
    for rb in &reg.runbooks {
        for target in &rb.allowed_targets {
            let enroll = super::super::post(
                &mut engine,
                "/api/projects",
                serde_json::json!({
                    "project_id": target.project_id,
                    "request_id": format!("enroll-{}", target.project_id)
                }),
                &op_granted,
            )?;
            assert_eq!(enroll.status, 200);
        }
    }
    let rb_copy = dir.path().join("runbooks");
    super::super::setup::copy_dir_all(&super::super::catalog_dir()?, &rb_copy)?;
    engine
        .configure_runbooks(reg)
        .map_err(|err| format!("configure runbooks: {err}"))?;
    engine
        .configure_runbooks_dir(&rb_copy)
        .map_err(|err| format!("configure dir: {err}"))?;

    let op_ungranted =
        super::super::principal("local:other", kiln_web_service::engine::Role::Operator);
    let viewer = super::super::principal("local:viewer", kiln_web_service::engine::Role::Viewer);
    let worker = super::super::principal("worker:w1", kiln_web_service::engine::Role::Worker);
    rbac::check_viewer_worker_and_ungranted(&mut engine, &op_ungranted, &viewer, &worker)?;
    rbac::check_granted_single(&mut engine, &op_granted, &op_ungranted)?;
    drift::check_fanout_claim_overlap(&mut engine, &revisions, &op_granted)?;
    drift::check_tamper_fails_closed(&mut engine, &backend, &rb_copy, &op_granted, &viewer)
}
