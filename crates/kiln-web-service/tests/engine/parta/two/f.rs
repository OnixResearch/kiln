fn assert_role_and_field_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    upload: &serde_json::Value,
) -> crate::support::TestResult {
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            upload.clone(),
            kiln_web_service::engine::Role::Operator,
        )?
        .status,
        403
    );
    for suffix in ["", "?node_id=job&stream=stdout&cursor=0&max_bytes=8"] {
        assert_eq!(
            crate::support::client::get(
                engine,
                &format!("{path}{suffix}"),
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            403
        );
    }
    for (key, replacement, status) in [
        ("attempt_id", serde_json::json!("old-attempt"), 409),
        ("source_revision", serde_json::json!("b".repeat(40)), 409),
        ("node_id", serde_json::json!("other"), 409),
        ("stream", serde_json::json!("diagnostic"), 400),
        ("blake3", serde_json::json!("a".repeat(64)), 400),
        ("body_base64", serde_json::json!("not base64"), 400),
        ("undeclared", serde_json::json!(true), 400),
    ] {
        let mut changed = upload.clone();
        crate::support::client::set(&mut changed, key, replacement)?;
        assert_eq!(
            crate::support::client::call(
                engine,
                "POST",
                path,
                changed,
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            status,
            "{key}"
        );
    }
    Ok(())
}

fn assert_stale_and_missing_rejections(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
    upload: &serde_json::Value,
) -> crate::support::TestResult {
    let mut stale_execution = upload.clone();
    let mut execution = crate::support::client::field(run, "execution")?.clone();
    crate::support::client::set(
        &mut execution,
        "native_id",
        serde_json::json!("different-execution"),
    )?;
    crate::support::client::set(&mut stale_execution, "execution", execution)?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            stale_execution,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        409
    );
    let mut missing = upload.clone();
    missing
        .as_object_mut()
        .ok_or_else(|| "object missing".to_owned())?
        .remove("truncated");
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            missing,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        400
    );
    Ok(())
}

fn assert_conflict_sequence(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
    upload: serde_json::Value,
) -> crate::support::TestResult {
    for (body, expected) in [
        (
            crate::support::chunks::log_upload(run, "stdout", 1, b"out-of-order", false)?,
            409,
        ),
        (upload.clone(), 201),
        (upload, 200),
        (
            crate::support::chunks::log_upload(run, "stdout", 0, b"changed!", false)?,
            409,
        ),
        (
            crate::support::chunks::log_upload(run, "stdout", 0, b"original", true)?,
            409,
        ),
    ] {
        assert_eq!(
            crate::support::client::call(
                engine,
                "POST",
                path,
                body,
                kiln_web_service::engine::Role::Worker,
            )?
            .status,
            expected
        );
    }
    Ok(())
}

// r[verify kiln.web.worker.scenario.denied]
#[test]
fn log_ingress_rejects_private_roles_stale_identity_conflicts_and_open_json()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "ingress")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    let upload = crate::support::chunks::log_upload(&run, "stdout", 0, b"original", false)?;
    assert_role_and_field_rejections(&mut engine, &path, &upload)?;
    assert_stale_and_missing_rejections(&mut engine, &run, &path, &upload)?;
    assert_conflict_sequence(&mut engine, &run, &path, upload)?;
    let captured = crate::support::client::value(&crate::support::chunks::read_capture(
        &mut engine,
        &path,
        "stdout",
        0,
        8,
    )?)?;
    assert_eq!(
        crate::support::client::field(&captured, "text")?,
        "original"
    );
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    let late = crate::support::chunks::log_upload(&run, "stdout", 8, b"late", false)?;
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            late,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        409
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}
