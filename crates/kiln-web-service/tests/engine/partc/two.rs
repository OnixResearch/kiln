use base64::Engine as _;
use std::os::unix::fs::PermissionsExt as _;

fn install(
    engine: &mut kiln_web_service::engine::Engine,
    root: &std::path::Path,
) -> crate::support::TestResult {
    let directory = root.join("shared-cache");
    std::fs::create_dir(&directory).map_err(crate::support::err)?;
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
        .map_err(crate::support::err)?;
    engine
        .install_cache(kiln_web_service::cache::CacheProfile {
            schema: "kiln.web-cache.v1".into(),
            directory,
            maximum_entry_bytes: 4096,
            maximum_total_bytes: 16384,
            maximum_entries: 8,
            maximum_age_seconds: 3600,
            maximum_files: 16,
            projects: vec![kiln_web_service::cache::CacheProject {
                project_id: "fixture".into(),
                producers: vec!["producer-v1".into()],
                toolchains: vec!["toolchain-v1".into()],
                platforms: vec!["linux-x86_64".into()],
                paths: vec!["cache-output".into()],
            }],
        })
        .map_err(crate::support::err)
}

fn cache_key() -> kiln_web_service::cache::CacheKey {
    kiln_web_service::cache::CacheKey {
        project_id: "fixture".into(),
        node_id: "job".into(),
        producer: "producer-v1".into(),
        toolchain: "toolchain-v1".into(),
        platform: "linux-x86_64".into(),
        inputs: std::collections::BTreeMap::from([(
            std::path::PathBuf::from("source.txt"),
            blake3::hash(b"source").to_hex().to_string(),
        )]),
        paths: vec!["cache-output".into()],
    }
}

fn request(run: &serde_json::Value) -> crate::support::TestResult<serde_json::Value> {
    Ok(serde_json::json!({
        "attempt_id": crate::support::client::field(run, "attempt_id")?,
        "execution": crate::support::client::field(run, "execution")?,
        "source_revision": crate::support::client::field(run, "source_revision")?,
        "node_id": "job",
        "key": cache_key(),
        "entry": null,
        "observed_success": false,
    }))
}

fn sample_entry() -> crate::support::TestResult<kiln_web_service::cache::CacheEnvelope> {
    let bytes = b"real shared cached data";
    kiln_web_service::cache::CacheEnvelope::new(kiln_web_service::cache::CacheEntry {
        key: cache_key(),
        files: vec![kiln_web_service::cache::CacheFile {
            path: "cache-output/data".into(),
            blake3: kiln_web_service::reports::Blake3Hex::of_bytes(bytes),
            body_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        }],
    })
    .map_err(crate::support::err)
}

fn assert_cold_and_warm_round_trip(
    engine: &mut kiln_web_service::engine::Engine,
    restore: &str,
    publish: &str,
    body: &serde_json::Value,
) -> crate::support::TestResult<serde_json::Value> {
    let worker = kiln_web_service::engine::Role::Worker;
    let cold = crate::support::client::call(engine, "POST", restore, body.clone(), worker)?;
    assert_eq!(cold.status, 200);
    let cold_body = crate::support::client::value(&cold)?;
    assert!(crate::support::client::field(&cold_body, "entry")?.is_null());
    assert_eq!(
        crate::support::client::field(&cold_body, "outcome")?,
        "miss"
    );
    let entry = sample_entry()?;
    let mut upload = body.clone();
    let encoded_entry = serde_json::to_value(&entry).map_err(crate::support::err)?;
    crate::support::client::set(&mut upload, "entry", encoded_entry)?;
    assert_eq!(
        crate::support::client::call(engine, "POST", publish, upload.clone(), worker)?.status,
        409
    );
    crate::support::client::set(&mut upload, "observed_success", serde_json::json!(true))?;
    assert_eq!(
        crate::support::client::call(engine, "POST", publish, upload.clone(), worker)?.status,
        201
    );
    let warm = crate::support::client::call(engine, "POST", restore, body.clone(), worker)?;
    assert_eq!(warm.status, 200);
    let warm_body = crate::support::client::value(&warm)?;
    assert_eq!(
        crate::support::client::field(
            crate::support::client::field(&warm_body, "entry")?,
            "blake3"
        )?,
        &serde_json::json!(entry.blake3)
    );
    assert_eq!(crate::support::client::field(&warm_body, "outcome")?, "hit");
    Ok(upload)
}

struct CacheContext<'a> {
    restore: &'a str,
    publish: &'a str,
    body: &'a serde_json::Value,
}

fn assert_degraded_and_saturated(
    engine: &mut kiln_web_service::engine::Engine,
    root: &std::path::Path,
    ctx: &CacheContext<'_>,
    upload: &serde_json::Value,
) -> crate::support::TestResult {
    let worker = kiln_web_service::engine::Role::Worker;
    let identity = cache_key().identity().map_err(crate::support::err)?;
    let retained = root.join("shared-cache/kiln-cache-v1").join(identity);
    std::fs::write(&retained, b"corrupt").map_err(crate::support::err)?;
    let rejected =
        crate::support::client::call(engine, "POST", ctx.restore, ctx.body.clone(), worker)?;
    assert_eq!(rejected.status, 200);
    let degraded: kiln_web_service::cache::CacheRestore =
        serde_json::from_value(crate::support::client::value(&rejected)?)
            .map_err(crate::support::err)?;
    assert_eq!(
        degraded.outcome,
        kiln_web_service::cache::RestoreOutcome::CorruptMiss
    );
    assert!(degraded.entry.is_none());
    // An explicit publish remains strict. A conforming worker does not publish
    // after the degraded restore, so it never rewrites this retained key.
    assert_eq!(
        crate::support::client::call(engine, "POST", ctx.publish, upload.clone(), worker)?.status,
        409
    );
    assert_eq!(
        std::fs::read(&retained).map_err(crate::support::err)?,
        b"corrupt"
    );
    for index in 0_u64..32 {
        std::fs::write(
            root.join("shared-cache/kiln-cache-v1")
                .join(blake3::hash(&index.to_be_bytes()).to_hex().as_str()),
            b"corrupt",
        )
        .map_err(crate::support::err)?;
    }
    let saturated =
        crate::support::client::call(engine, "POST", ctx.restore, ctx.body.clone(), worker)?;
    assert_eq!(saturated.status, 200);
    let disabled: kiln_web_service::cache::CacheRestore =
        serde_json::from_value(crate::support::client::value(&saturated)?)
            .map_err(crate::support::err)?;
    assert_eq!(
        disabled.outcome,
        kiln_web_service::cache::RestoreOutcome::DisabledInventoryBound
    );
    assert!(disabled.entry.is_none());
    Ok(())
}

fn assert_stale_scope_and_cancelled(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    ctx: &CacheContext<'_>,
    upload: serde_json::Value,
) -> crate::support::TestResult {
    let worker = kiln_web_service::engine::Role::Worker;
    let mut stale = ctx.body.clone();
    crate::support::client::set(&mut stale, "source_revision", serde_json::json!("wrong"))?;
    assert_eq!(
        crate::support::client::call(engine, "POST", ctx.restore, stale, worker)?.status,
        409
    );
    let mut wrong_scope = ctx.body.clone();
    *wrong_scope
        .pointer_mut("/key/project_id")
        .ok_or_else(|| "cache project missing".to_owned())? = serde_json::json!("another-project");
    assert_eq!(
        crate::support::client::call(engine, "POST", ctx.restore, wrong_scope, worker)?.status,
        403
    );
    backend.lock().cancelled = true;
    assert_eq!(
        crate::support::client::call(engine, "POST", ctx.publish, upload, worker)?.status,
        409
    );
    Ok(())
}

#[test]
fn authenticated_exact_worker_cache_is_cold_then_warm_and_rejects_stale_or_failed_producers()
-> crate::support::TestResult {
    let (root, mut profile, _) = crate::support::env::fixture()?;
    profile.bounds.max_request_bytes = 1_048_576;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    install(&mut engine, root.path())?;
    crate::support::client::enroll(&mut engine)?;
    let run =
        crate::support::client::value(&crate::support::client::start(&mut engine, "cache-start")?)?;
    let id = crate::support::client::str_field(&run, "id")?;
    let restore = format!("/api/runs/{id}/cache/restore");
    let publish = format!("/api/runs/{id}/cache/publish");
    let body = request(&run)?;
    for role in [
        kiln_web_service::engine::Role::Viewer,
        kiln_web_service::engine::Role::Operator,
    ] {
        assert_eq!(
            crate::support::client::call(&mut engine, "POST", &restore, body.clone(), role)?.status,
            403
        );
        assert_eq!(
            crate::support::client::call(&mut engine, "POST", &publish, body.clone(), role)?.status,
            403
        );
    }
    let ctx = CacheContext {
        restore: &restore,
        publish: &publish,
        body: &body,
    };
    let upload = assert_cold_and_warm_round_trip(&mut engine, &restore, &publish, &body)?;
    assert_degraded_and_saturated(&mut engine, root.path(), &ctx, &upload)?;
    assert_stale_scope_and_cancelled(&mut engine, &backend, &ctx, upload)?;
    Ok(())
}
