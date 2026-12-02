fn assert_binding_and_auth_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    target: &str,
    first: &serde_json::Value,
) -> crate::support::TestResult {
    for role in [
        kiln_web_service::engine::Role::Viewer,
        kiln_web_service::engine::Role::Operator,
    ] {
        assert_eq!(
            crate::support::client::call(engine, "POST", target, first.clone(), role)?.status,
            403
        );
    }
    for (pointer, replacement) in [
        ("/binding/run_id", serde_json::json!("foreign-run")),
        (
            "/binding/source_revision",
            serde_json::json!("foreign-source"),
        ),
        ("/binding/attempt_id", serde_json::json!("foreign-attempt")),
        (
            "/binding/execution/native_id",
            serde_json::json!("foreign-execution"),
        ),
        ("/binding/node_id", serde_json::json!("foreign-node")),
        ("/sequence", serde_json::json!(2)),
    ] {
        let mut invalid = first.clone();
        super::set_pointer(&mut invalid, pointer, replacement)?;
        assert_eq!(super::post_worker(engine, target, invalid)?.status, 409);
    }
    Ok(())
}

fn post_two_steps_and_check_conflicts(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    target: &str,
    first: &serde_json::Value,
) -> crate::support::TestResult {
    assert_eq!(
        super::post_worker(engine, target, first.clone())?.status,
        201
    );
    assert_eq!(
        super::post_worker(engine, target, first.clone())?.status,
        200
    );
    let mut conflicting = first.clone();
    super::set_pointer(&mut conflicting, "/step/exit_code", serde_json::json!(7))?;
    assert_eq!(super::post_worker(engine, target, conflicting)?.status, 409);
    assert_eq!(
        super::post_worker(engine, target, super::telemetry_payload(run, 2, 0)?)?.status,
        409
    );
    let mut second = super::telemetry_payload(run, 2, 1)?;
    super::set_pointer(&mut second, "/step/cpu_time_us", serde_json::Value::Null)?;
    super::set_pointer(
        &mut second,
        "/step/peak_memory_bytes",
        serde_json::Value::Null,
    )?;
    super::set_pointer(&mut second, "/step/exit_code", serde_json::json!(7))?;
    assert_eq!(super::post_worker(engine, target, second)?.status, 201);
    Ok(())
}

fn assert_retained_steps(
    engine: &mut kiln_web_service::engine::Engine,
    target: &str,
) -> crate::support::TestResult {
    let retained = crate::support::client::value(&crate::support::client::get(
        engine,
        target,
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        retained
            .pointer("/steps/0/observation/step/duration_ms")
            .ok_or_else(|| "first duration missing".to_owned())?,
        9
    );
    assert_eq!(
        retained
            .pointer("/steps/0/observation/step/cpu_time_us")
            .ok_or_else(|| "first CPU time missing".to_owned())?,
        1234
    );
    assert_eq!(
        retained
            .pointer("/steps/1/observation/step/peak_memory_bytes")
            .ok_or_else(|| "second peak memory missing".to_owned())?,
        &serde_json::Value::Null
    );
    assert_eq!(
        retained
            .pointer("/steps/1/observation/step/exit_code")
            .ok_or_else(|| "second exit code missing".to_owned())?,
        7
    );
    Ok(())
}

#[test]
fn measured_steps_survive_recovery_and_reject_stale_binding_replay_and_gaps()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "telemetry")?)?;
    let target = super::telemetry_path(&run)?;
    let first = super::telemetry_payload(&run, 1, 0)?;
    assert_binding_and_auth_rejections(&mut engine, &target, &first)?;
    post_two_steps_and_check_conflicts(&mut engine, &run, &target, &first)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    assert_retained_steps(&mut engine, &target)?;
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    crate::support::env::poll(&mut engine)?;
    assert_eq!(
        super::post_worker(&mut engine, &target, super::telemetry_payload(&run, 3, 2)?)?.status,
        409
    );
    assert_eq!(super::post_worker(&mut engine, &target, first)?.status, 200);
    Ok(())
}
