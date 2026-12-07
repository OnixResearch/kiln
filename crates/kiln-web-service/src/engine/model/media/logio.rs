use base64::Engine as _;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    attempt_id: kiln_core::types::AttemptId,
    #[serde(deserialize_with = "crate::engine::api::deserialize_execution")]
    execution: kiln_core::types::ExternalRef,
    source_revision: String,
    node_id: String,
    stream: String,
    cursor: u64,
    body_base64: String,
    blake3: String,
    truncated: bool,
}

fn is_active_binding(run: &crate::engine::model::RunRecord, upload: &Upload) -> bool {
    run.plan.attempt_id == upload.attempt_id
        && run.source.exact_revision.native_id.as_str() == upload.source_revision
        && run.phase == "active"
        && run.error_code.is_none()
        && run.observation.as_ref().is_some_and(|observation| {
            observation.execution == upload.execution
                && !observation.terminal
                && observation.state != kiln_core::workflow::WorkflowState::Unknown
        })
        && run
            .plan
            .nodes
            .iter()
            .any(|node| node.id.as_str() == upload.node_id)
}

/// Validate metadata independently of storage, both before persistence and on recovery/read.
pub(crate) fn validate(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    let bounds = &run.plan.bounds;
    if run.logs.len() > bounds.max_log_references {
        return Err("log chunk retention exceeded".into());
    }
    let mut total = 0usize;
    let mut streams = std::collections::BTreeMap::<(&str, &str), (u64, bool)>::new();
    let mut ids = std::collections::BTreeSet::new();
    for chunk in &run.logs {
        if !crate::engine::model::store::hex_identity(&chunk.id)
            || !crate::engine::model::store::hex_identity(&chunk.blake3)
            || chunk.attempt_id != run.plan.attempt_id
            || chunk.source_revision != run.source.exact_revision.native_id.as_str()
            || run
                .observation
                .as_ref()
                .is_none_or(|obs| obs.execution != chunk.execution)
            || !run
                .plan
                .nodes
                .iter()
                .any(|node| node.id.as_str() == chunk.node_id)
            || !matches!(chunk.stream.as_str(), "stdout" | "stderr")
            || chunk.bytes > bounds.max_log_read_bytes
            || chunk.identity(&run.id)?.as_str() != chunk.id
            || !ids.insert(&chunk.id)
        {
            return Err("retained log identity conflict".into());
        }
        let (end, is_empty) = streams.entry((&chunk.node_id, &chunk.stream)).or_default();
        if chunk.cursor != *end || (chunk.bytes == 0 && *is_empty) {
            return Err("retained log cursor conflict".into());
        }
        *is_empty = chunk.bytes == 0;
        let chunk_bytes_u64 = u64::try_from(chunk.bytes).map_err(|_| "log cursor overflow")?;
        *end = end
            .checked_add(chunk_bytes_u64)
            .ok_or("log cursor overflow")?;
        total = total.checked_add(chunk.bytes).ok_or("log byte overflow")?;
    }
    if total > bounds.max_total_log_bytes {
        return Err("log byte retention exceeded".into());
    }
    Ok(())
}

fn decode_log_bytes(upload: &Upload, max: usize) -> Result<Vec<u8>, &'static str> {
    if upload.body_base64.len() > max.saturating_add(2).saturating_div(3).saturating_mul(4) {
        return Err("log_byte_bound");
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(&upload.body_base64) {
        Ok(bytes) if bytes.len() <= max => bytes,
        _ => return Err("log_encoding_or_bound"),
    };
    if blake3::hash(&bytes).to_hex().as_str() != upload.blake3 {
        return Err("log_hash_conflict");
    }
    Ok(bytes)
}

fn check_cursor_and_retention(
    run: &crate::engine::model::RunRecord,
    chunk: &crate::engine::model::LogChunk,
    byte_len: usize,
) -> Result<Result<(), &'static str>, String> {
    let mut end = 0u64;
    let mut is_empty_at_end = false;
    let mut total = 0usize;
    for prior in &run.logs {
        total = total.checked_add(prior.bytes).ok_or("log byte overflow")?;
        if prior.node_id == chunk.node_id && prior.stream == chunk.stream {
            let prior_bytes = u64::try_from(prior.bytes).map_err(|_| "log cursor overflow")?;
            end = prior
                .cursor
                .checked_add(prior_bytes)
                .ok_or("log cursor overflow")?;
            is_empty_at_end = prior.bytes == 0;
        }
    }
    if chunk.cursor != end || (chunk.bytes == 0 && is_empty_at_end) {
        return Ok(Err("log_cursor_conflict"));
    }
    let bounds = &run.plan.bounds;
    if run.logs.len() >= bounds.max_log_references
        || total
            .checked_add(byte_len)
            .is_none_or(|value| value > bounds.max_total_log_bytes)
    {
        return Ok(Err("log_retention"));
    }
    Ok(Ok(()))
}

impl crate::engine::Engine {
    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_upload_log_refresh(
        &self,
        id: &str,
        body: &[u8],
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        let Ok(upload) = serde_json::from_slice::<Upload>(body) else {
            return Ok(None);
        };
        if !matches!(upload.stream.as_str(), "stdout" | "stderr")
            || !crate::engine::model::store::hex_identity(&upload.blake3)
        {
            return Ok(None);
        }
        let Some(run) = self.state.runs.get(id) else {
            return Ok(None);
        };
        if !is_active_binding(run, &upload) {
            return Ok(None);
        }
        self.plan_refresh(id)
    }

    // r[impl kiln.web.worker]
    // r[impl kiln.storage.web_batched_log_ingest]
    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn upload_log(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let upload: Upload = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return crate::engine::api::error(400, "log_invalid"),
        };
        if !matches!(upload.stream.as_str(), "stdout" | "stderr")
            || !crate::engine::model::store::hex_identity(&upload.blake3)
        {
            return crate::engine::api::error(400, "log_identity_invalid");
        }
        // Reject stale callers before decoding bytes or contacting the provider.
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if !is_active_binding(run, &upload) {
            return crate::engine::api::error(409, "log_stale_identity");
        }
        self.refresh_or_commit_pre_refresh(id)?;
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if !is_active_binding(run, &upload) {
            return crate::engine::api::error(409, "log_stale_identity");
        }
        let bytes = match decode_log_bytes(&upload, run.plan.bounds.max_log_read_bytes) {
            Ok(bytes) => bytes,
            Err(code) => return crate::engine::api::error(400, code),
        };
        self.admit_log_chunk(id, upload, bytes)
    }

    fn admit_log_chunk(
        &mut self,
        id: &str,
        upload: Upload,
        bytes: Vec<u8>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let mut chunk = crate::engine::model::LogChunk {
            id: String::new(),
            attempt_id: upload.attempt_id,
            execution: upload.execution,
            source_revision: upload.source_revision,
            node_id: upload.node_id,
            stream: upload.stream,
            cursor: upload.cursor,
            bytes: bytes.len(),
            blake3: upload.blake3,
            truncated: upload.truncated,
        };
        chunk.id = chunk.identity(id)?.as_str().to_owned();
        let chunk_bytes_u64 = u64::try_from(chunk.bytes).map_err(|_| "log cursor overflow")?;
        let Some(next) = chunk.cursor.checked_add(chunk_bytes_u64) else {
            return crate::engine::api::error(409, "log_cursor_conflict");
        };
        let directory = self.profile.state_directory.join("logs");
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if let Some(prior) = run.logs.iter().find(|prior| prior.id == chunk.id) {
            if crate::engine::model::store::read_retained(
                &directory,
                &prior.id,
                prior.bytes,
                &prior.blake3,
            )
            .is_err()
            {
                return crate::engine::api::error(503, "log_content_conflict");
            }
            return crate::engine::api::json_response(
                200,
                serde_json::json!({"next_cursor": next}),
            );
        }
        if let Err(code) = check_cursor_and_retention(run, &chunk, bytes.len())? {
            return crate::engine::api::error(409, code);
        }
        if self.storage_failed {
            return Err("durable state is unavailable; restart requires recovery".into());
        }
        if crate::engine::model::store::publish_retained(&directory, &chunk.id, &bytes).is_err() {
            self.storage_failed = true;
            return crate::engine::api::error(503, "log_storage_unavailable");
        }
        self.state.version = self
            .state
            .version
            .checked_add(1)
            .ok_or("live version exhausted")?;
        if let Err(error) = self.store.append_log_chunk(id, &chunk) {
            self.storage_failed = true;
            return Err(error);
        }
        self.state
            .runs
            .get_mut(id)
            .ok_or("run missing")?
            .logs
            .push(chunk);
        crate::engine::api::json_response(201, serde_json::json!({"next_cursor": next}))
    }
}
