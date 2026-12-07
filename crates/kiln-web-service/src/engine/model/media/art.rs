use base64::Engine as _;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    attempt_id: kiln_core::types::AttemptId,
    #[serde(deserialize_with = "crate::engine::api::deserialize_execution")]
    execution: kiln_core::types::ExternalRef,
    source_revision: String,
    node_id: String,
    name: String,
    body_base64: String,
    blake3: String,
}

fn safe_name(name: &str) -> bool {
    crate::profile::identifier(name) && name != "." && name != ".."
}

fn decode_upload(body: &[u8], max: usize) -> Result<(Upload, Vec<u8>), &'static str> {
    let upload: Upload = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return Err("artifact_invalid"),
    };
    if !safe_name(&upload.name)
        || upload.blake3.len() != 64
        || !upload
            .blake3
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("artifact_identity_invalid");
    }
    if upload.body_base64.len() > max.saturating_add(2).saturating_div(3).saturating_mul(4) {
        return Err("artifact_byte_bound");
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(&upload.body_base64) {
        Ok(value) if value.len() <= max => value,
        _ => return Err("artifact_encoding_or_bound"),
    };
    if blake3::hash(&bytes).to_hex().as_str() != upload.blake3 {
        return Err("artifact_hash_conflict");
    }
    Ok((upload, bytes))
}

fn is_active_artifact_binding(run: &crate::engine::model::RunRecord, upload: &Upload) -> bool {
    run.plan.attempt_id == upload.attempt_id
        && run.source.exact_revision.native_id.as_str() == upload.source_revision
        && run.phase == "active"
        && run.error_code.is_none()
        && run.observation.as_ref().is_some_and(|obs| {
            obs.execution == upload.execution
                && !obs.terminal
                && obs.state != kiln_core::workflow::WorkflowState::Unknown
        })
        && run
            .plan
            .nodes
            .iter()
            .any(|node| node.id.as_str() == upload.node_id)
}

impl crate::engine::Engine {
    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_upload_artifact_refresh(
        &self,
        id: &str,
        body: &[u8],
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        if !self.state.runs.contains_key(id) {
            return Ok(None);
        }
        if decode_upload(body, self.profile.bounds.max_artifact_bytes).is_err() {
            return Ok(None);
        }
        self.plan_refresh(id)
    }

    // r[impl kiln.web.artifacts]
    pub(crate) fn upload(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let max = self.profile.bounds.max_artifact_bytes;
        let (upload, bytes) = match decode_upload(body, max) {
            Ok(parsed) => parsed,
            Err(code) => return crate::engine::api::error(400, code),
        };
        self.refresh_or_commit_pre_refresh(id)?;
        let run = self.state.runs.get(id).ok_or("run missing")?;
        if !is_active_artifact_binding(run, &upload) {
            return crate::engine::api::error(409, "artifact_stale_identity");
        }
        if let Some(prior) = run
            .artifacts
            .iter()
            .find(|artifact| artifact.name == upload.name && artifact.node_id == upload.node_id)
        {
            return if prior.blake3 == upload.blake3 && prior.bytes == bytes.len() {
                crate::engine::api::json_response(200, prior)
            } else {
                crate::engine::api::error(409, "artifact_name_conflict")
            };
        }
        if !self.admits_artifact_retention(run, bytes.len())? {
            return crate::engine::api::error(409, "artifact_retention");
        }
        self.publish_artifact(id, upload, &bytes)
    }

    fn admits_artifact_retention(
        &self,
        run: &crate::engine::model::RunRecord,
        byte_len: usize,
    ) -> Result<bool, String> {
        let run_bytes = run
            .artifacts
            .iter()
            .try_fold(0usize, |sum, artifact| sum.checked_add(artifact.bytes))
            .ok_or("artifact byte counter overflow")?;
        let total_bytes = self
            .state
            .runs
            .values()
            .flat_map(|record| &record.artifacts)
            .try_fold(0usize, |sum, artifact| sum.checked_add(artifact.bytes))
            .ok_or("artifact total counter overflow")?;
        let bounds = &self.profile.bounds;
        Ok(run.artifacts.len() < bounds.max_artifacts
            && run_bytes
                .checked_add(byte_len)
                .is_some_and(|next| next <= bounds.max_run_artifact_bytes)
            && total_bytes
                .checked_add(byte_len)
                .is_some_and(|next| next <= bounds.max_total_artifact_bytes))
    }

    fn publish_artifact(
        &mut self,
        id: &str,
        upload: Upload,
        bytes: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let artifact_id = crate::engine::identity(&(
            "kiln.web-artifact.v1",
            id,
            &upload.attempt_id,
            &upload.execution,
            &upload.node_id,
            &upload.name,
            &upload.blake3,
        ))?
        .as_str()
        .to_string();
        if self.storage_failed {
            return Err("durable state is unavailable; restart requires recovery".into());
        }
        let directory = self.profile.state_directory.join("artifacts");
        if crate::engine::model::store::publish_retained(&directory, &artifact_id, bytes).is_err() {
            self.storage_failed = true;
            return crate::engine::api::error(503, "artifact_storage_unavailable");
        }
        let view = crate::engine::model::ArtifactView {
            id: artifact_id.clone(),
            name: upload.name,
            node_id: upload.node_id,
            attempt_id: upload.attempt_id,
            bytes: bytes.len(),
            blake3: upload.blake3,
            download_path: format!("/api/runs/{id}/artifacts/{artifact_id}"),
        };
        self.state.version = self
            .state
            .version
            .checked_add(1)
            .ok_or("live version exhausted")?;
        if let Err(error) = self.store.record_artifact(id, &view) {
            self.storage_failed = true;
            return Err(error);
        }
        self.state
            .runs
            .get_mut(id)
            .ok_or("run missing")?
            .artifacts
            .push(view.clone());
        crate::engine::api::json_response(201, view)
    }

    // r[impl kiln.web.artifacts]
    pub(crate) fn download(
        &self,
        id: &str,
        artifact_id: &str,
    ) -> Result<crate::engine::ApiResponse, String> {
        let Some(artifact) = self
            .state
            .runs
            .get(id)
            .ok_or("run missing")?
            .artifacts
            .iter()
            .find(|artifact| artifact.id == artifact_id)
        else {
            return crate::engine::api::error(404, "artifact_missing");
        };
        if artifact.id.len() != 64
            || !artifact.id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || artifact.bytes > self.profile.bounds.max_artifact_bytes
            || !safe_name(&artifact.name)
        {
            return crate::engine::api::error(503, "artifact_metadata_conflict");
        }
        let bytes = match crate::engine::model::store::read_retained(
            &self.profile.state_directory.join("artifacts"),
            &artifact.id,
            artifact.bytes,
            &artifact.blake3,
        ) {
            Ok(bytes) => bytes,
            Err(_) => return crate::engine::api::error(503, "artifact_content_conflict"),
        };
        Ok(crate::engine::ApiResponse {
            status: 200,
            content_type: "application/octet-stream",
            body: bytes,
            download_name: Some(artifact.name.clone()),
            headers: Vec::new(),
        })
    }
}
