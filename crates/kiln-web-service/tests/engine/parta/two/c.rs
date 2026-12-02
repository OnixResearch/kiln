fn assert_empty_stderr_round_trip(
    engine: &mut kiln_web_service::engine::Engine,
    run: &serde_json::Value,
    path: &str,
) -> crate::support::TestResult {
    let missing = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stderr", 0, 4,
    )?)?;
    assert_eq!(crate::support::client::field(&missing, "retained")?, false);
    let empty = crate::support::chunks::log_upload(run, "stderr", 0, b"", false)?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            empty.clone(),
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            empty,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        200
    );
    let stderr = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stderr", 0, 4,
    )?)?;
    assert_eq!(crate::support::client::field(&stderr, "text")?, "");
    assert_eq!(crate::support::client::field(&stderr, "next_cursor")?, 0);
    assert_eq!(crate::support::client::field(&stderr, "retained")?, true);
    let appended = crate::support::chunks::log_upload(run, "stderr", 0, b"err", false)?;
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            path,
            appended,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    Ok(())
}

fn assert_stdout_utf8_reads(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
) -> crate::support::TestResult<serde_json::Value> {
    let all = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stdout", 0, 4,
    )?)?;
    assert_eq!(crate::support::client::field(&all, "text")?, "A\u{00e9}\n");
    assert_eq!(crate::support::client::field(&all, "next_cursor")?, 4);
    assert_eq!(
        crate::support::client::field(&all, "source")?,
        "worker-capture"
    );
    assert_eq!(crate::support::client::field(&all, "gap")?, false);
    assert_eq!(crate::support::client::field(&all, "truncated")?, true);
    let split = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stdout", 1, 1,
    )?)?;
    assert_eq!(crate::support::client::field(&split, "text")?, "\u{fffd}");
    assert_eq!(crate::support::client::field(&split, "cursor")?, 1);
    assert_eq!(crate::support::client::field(&split, "next_cursor")?, 2);
    assert_eq!(
        crate::support::chunks::read_capture(engine, path, "stdout", 5, 4)?.status,
        400
    );
    let done = crate::support::client::value(&crate::support::chunks::read_capture(
        engine, path, "stdout", 4, 4,
    )?)?;
    assert_eq!(crate::support::client::field(&done, "text")?, "");
    assert_eq!(crate::support::client::field(&done, "next_cursor")?, 4);
    Ok(all)
}

// r[verify kiln.web.worker.scenario.logs]
#[test]
fn captured_logs_round_trip_empty_chunks_byte_cursors_and_restart_without_native_reads()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "captured")?)?;
    let path = crate::support::chunks::log_path(&run)?;
    assert_empty_stderr_round_trip(&mut engine, &run, &path)?;
    let first = crate::support::chunks::log_upload(&run, "stdout", 0, b"A\xc3", false)?;
    let second = crate::support::chunks::log_upload(&run, "stdout", 2, b"\xa9\n", true)?;
    let response = crate::support::client::call(
        &mut engine,
        "POST",
        &path,
        first.clone(),
        kiln_web_service::engine::Role::Worker,
    )?;
    assert_eq!(response.status, 201);
    assert_eq!(
        crate::support::client::field(&crate::support::client::value(&response)?, "next_cursor")?,
        2
    );
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            second,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        201
    );
    let all = assert_stdout_utf8_reads(&mut engine, &path)?;
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    assert_eq!(
        crate::support::client::value(&crate::support::chunks::read_capture(
            &mut engine,
            &path,
            "stdout",
            0,
            4,
        )?)?,
        all
    );
    assert_eq!(backend.lock().recoveries, 0);
    assert_eq!(
        crate::support::client::call(
            &mut engine,
            "POST",
            &path,
            first,
            kiln_web_service::engine::Role::Worker,
        )?
        .status,
        200
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}
