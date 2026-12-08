use std::io::Read;

const PER_FILE_WIRE_OVERHEAD_BYTES: usize = 2048;

pub(super) struct RestoreMetrics {
    pub(super) transferred_bytes: u64,
    pub(super) duration_ms: u64,
}

fn wire_bound(config: &crate::cache::WorkerCacheProfile) -> usize {
    config
        .maximum_entry_bytes
        .saturating_mul(2)
        .saturating_add(
            config
                .maximum_files
                .saturating_mul(PER_FILE_WIRE_OVERHEAD_BYTES),
        )
        .saturating_add(crate::cache::MAX_POLICY_BYTES)
}

fn request(
    binding: &crate::jobrunner::rpc::http::RunBinding,
    key: &crate::cache::CacheKey,
    entry: Option<&crate::cache::CacheEnvelope>,
    is_success: bool,
) -> serde_json::Value {
    serde_json::json!({
        "attempt_id": binding.attempt_id,
        "execution": binding.execution,
        "source_revision": binding.source_revision,
        "node_id": key.node_id,
        "key": key,
        "entry": entry,
        "observed_success": is_success
    })
}

fn send(
    target: &super::TransferTarget<'_>,
    operation: &str,
    body: &serde_json::Value,
) -> Result<(serde_json::Value, u64), String> {
    let encoded = serde_json::to_vec(body).map_err(|_| "cache request encoding failed")?;
    let request_bytes = u64::try_from(encoded.len()).map_err(|_| "cache request size overflow")?;
    let bound = wire_bound(target.config);
    if encoded.len() > bound {
        return Err("cache request exceeds bound".into());
    }
    let ability = match operation {
        "restore" => crate::auth::capability::WorkerAbility::CacheRead,
        "publish" => crate::auth::capability::WorkerAbility::CacheWrite,
        _ => return Err("cache operation invalid".into()),
    };
    let authorization = target
        .service
        .authorization_for(&format!("run:{}", target.binding.id), ability)?;
    let response = target
        .service
        .client
        .post(format!(
            "{}/api/runs/{}/cache/{operation}",
            target.service.origin, target.binding.id
        ))
        .header(reqwest::header::AUTHORIZATION, authorization)
        .header(reqwest::header::ORIGIN, &target.service.origin)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(encoded)
        .send()
        .map_err(|_| "cache HTTPS request failed")?;
    if !response.status().is_success() {
        return Err("cache service rejected request".into());
    }
    let maximum = bound.min(target.service.maximum_response_bytes);
    let maximum_u64 = u64::try_from(maximum).map_err(|_| "cache response bound overflow")?;
    if response.content_length().is_some_and(|n| n > maximum_u64) {
        return Err("cache response exceeds bound".into());
    }
    let mut bytes = Vec::new();
    response
        .take(maximum_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| "cache response read failed")?;
    if bytes.len() > maximum {
        return Err("cache response exceeds bound".into());
    }
    let response_bytes = u64::try_from(bytes.len()).map_err(|_| "cache response size overflow")?;
    let transferred = request_bytes
        .checked_add(response_bytes)
        .ok_or("cache transfer byte overflow")?;
    Ok((
        serde_json::from_slice(&bytes).map_err(|_| "cache response invalid")?,
        transferred,
    ))
}

pub(super) fn restore(
    target: &super::TransferTarget<'_>,
    project_id: &str,
) -> Result<(crate::cache::CacheKey, crate::cache::CacheObservation), String> {
    let started_ms = target.service.clock.mono_ms();
    let key = super::digest::local_key(project_id, target.node_id, target.config, target.checkout)?;
    let body = request(target.binding, &key, None, false);
    let (response, transferred_bytes) = send(target, "restore", &body)?;
    let response: crate::cache::CacheRestore =
        serde_json::from_value(response).map_err(|_| "cache restore response invalid")?;
    let duration_ms = target.service.clock.mono_ms().saturating_sub(started_ms);
    let observation = admit_restore(
        response,
        target.checkout,
        &key,
        target.config,
        RestoreMetrics {
            transferred_bytes,
            duration_ms,
        },
    )?;
    Ok((key, observation))
}

pub(super) fn admit_restore(
    response: crate::cache::CacheRestore,
    checkout: &std::path::Path,
    key: &crate::cache::CacheKey,
    config: &crate::cache::WorkerCacheProfile,
    metrics: RestoreMetrics,
) -> Result<crate::cache::CacheObservation, String> {
    if (response.outcome == crate::cache::RestoreOutcome::Hit) != response.entry.is_some() {
        return Err("cache restore status/entry conflict".into());
    }
    let entry_blake3 = response.entry.as_ref().map(|entry| entry.blake3.clone());
    if let Some(envelope) = response.entry {
        if envelope.entry.key != *key {
            return Err("cache restored key conflict".into());
        }
        super::digest::restore_local(checkout, &envelope, config)?;
    }
    Ok(crate::cache::CacheObservation {
        key: key.identity()?,
        outcome: response.outcome.as_str().into(),
        transferred_bytes: metrics.transferred_bytes,
        duration_ms: metrics.duration_ms,
        entry_blake3,
        source_tier: "local".into(),
    })
}

pub(super) fn publish(
    target: &super::TransferTarget<'_>,
    key: &crate::cache::CacheKey,
    is_observed_success: bool,
) -> Result<crate::cache::CacheObservation, String> {
    let started_ms = target.service.clock.mono_ms();
    target.config.admit()?;
    if !is_observed_success || key.node_id != target.node_id {
        return Err("cache publication requires successful admitted step".into());
    }
    let envelope = super::digest::collect_local(target.checkout, key, target.config)?;
    let body = request(target.binding, key, Some(&envelope), true);
    let (response, transferred_bytes) = send(target, "publish", &body)?;
    if response
        .get("published")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
        || response.get("blake3").and_then(serde_json::Value::as_str)
            != Some(envelope.blake3.as_str())
    {
        return Err("cache publication receipt conflict".into());
    }
    let duration_ms = target.service.clock.mono_ms().saturating_sub(started_ms);
    Ok(crate::cache::CacheObservation {
        key: key.identity()?,
        outcome: "published".into(),
        transferred_bytes,
        duration_ms,
        entry_blake3: Some(envelope.blake3.clone()),
        source_tier: "local".into(),
    })
}
