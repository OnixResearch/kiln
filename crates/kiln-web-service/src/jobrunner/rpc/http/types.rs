pub(super) const MAX_CA_BYTES: usize = 1_048_576;
const MAX_TIMEOUT_MS: u64 = 86_400_000;

fn default_false() -> bool {
    false
}

fn default_none<T>() -> Option<T> {
    None
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConnection {
    pub service_origin: String,
    pub tls_ca_path: std::path::PathBuf,
    pub token_file: std::path::PathBuf,
    pub http_timeout_ms: u64,
    pub maximum_response_bytes: usize,
}

impl ServiceConnection {
    pub fn admit(&self) -> Result<(), String> {
        let url = reqwest::Url::parse(&self.service_origin).map_err(|_| "worker origin invalid")?;
        if !is_valid_origin(&url, &self.service_origin)
            || !is_safe_absolute_path(&self.tls_ca_path)
            || !is_safe_absolute_path(&self.token_file)
            || self.http_timeout_ms == 0
            || self.http_timeout_ms > MAX_TIMEOUT_MS
            || self.maximum_response_bytes == 0
            || self.maximum_response_bytes > crate::jobrunner::exec::cfg::MAX_PROFILE_BYTES
        {
            return Err("worker connection outside admitted bounds".into());
        }
        Ok(())
    }
}

fn is_valid_origin(url: &reqwest::Url, raw: &str) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && !raw.ends_with('/')
}

fn is_safe_absolute_path(path: &std::path::Path) -> bool {
    path.is_absolute()
        && !path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
}

/// Read-only projection of the persisted Web execution authority.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionBinding {
    pub plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub binding: kiln_provider_api::WorkflowDispatchBinding,
    pub execution: Option<kiln_types::ExternalRef>,
    pub phase: String,
    pub outcome: kiln_ci_core::domain::Outcome,
    /// Durable interactive cancellation intent for this exact attempt. Intent is
    /// not completed cancellation; the backend must still prove teardown.
    #[serde(default = "default_false")]
    pub cancel_requested: bool,
    pub log_bounds: LogBounds,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub runbook: Option<crate::runbooks::RunbookRunBinding>,
}

impl ExecutionBinding {
    pub(crate) fn maximum_upload_chunk_bytes(
        &self,
        maximum_request_bytes: usize,
    ) -> Result<usize, String> {
        let execution = serde_json::to_value(&self.execution)
            .map_err(|_| "worker execution encoding failed")?;
        let mut envelope = Vec::new();
        let mut maximum_envelope_bytes = 0usize;
        // Both stream names have the same wire length. Reserve the largest
        // cursor and boolean encodings; base64 itself needs no JSON escaping.
        let mut chunk = LogChunk {
            attempt_id: self.plan.attempt_id.as_str(),
            execution: &execution,
            source_revision: self.binding.source.exact_revision.native_id.as_str(),
            node_id: "",
            stream: "stdout",
            cursor: u64::MAX,
            body_base64: String::new(),
            blake3: blake3::hash(b"").to_hex().to_string(),
            is_truncated: false,
        };
        for node in &self.plan.nodes {
            envelope.clear();
            chunk.node_id = node.id.as_str();
            serde_json::to_writer(&mut envelope, &chunk)
                .map_err(|_| "worker log envelope encoding failed")?;
            maximum_envelope_bytes = maximum_envelope_bytes.max(envelope.len());
        }
        let available = maximum_request_bytes.saturating_sub(maximum_envelope_bytes);
        let decoded_budget = (available >> 2).saturating_mul(3);
        Ok(self.plan.bounds.max_log_read_bytes.min(decoded_budget))
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RunBinding {
    pub id: String,
    pub project_id: String,
    pub repository: serde_json::Value,
    pub source_revision: String,
    pub canonical_tree: String,
    pub attempt_id: String,
    pub execution: serde_json::Value,
    pub outcome: String,
    pub nodes: Vec<Node>,
    pub log_bounds: LogBounds,
    /// Scoped project root jobs start in; absent for unscoped projects.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    /// Untrusted pull-request gate projection; absent for trusted runs.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<serde_json::Value>,
    /// Reviewed runbook binding projection; absent for non-runbook runs.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub runbook: Option<crate::runbooks::RunbookRunBinding>,
}

impl RunBinding {
    // r[impl kiln.untrusted.execution]
    /// Untrusted bindings run only on declared workers and never restore or
    /// publish cache entries.
    pub fn is_untrusted(&self) -> bool {
        self.untrusted.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogBounds {
    pub maximum_chunk_bytes: usize,
    pub maximum_total_bytes: usize,
    pub maximum_chunks: usize,
}

#[derive(Default)]
pub struct LogUploads {
    pub(super) cursors: std::collections::BTreeMap<String, [Option<u64>; 2]>,
    total_bytes: usize,
    chunks: usize,
}

impl LogUploads {
    pub(crate) fn new() -> Self {
        Self {
            cursors: std::collections::BTreeMap::new(),
            total_bytes: 0,
            chunks: 0,
        }
    }

    pub(crate) fn reserve(&mut self, bounds: &LogBounds, bytes: usize) -> Result<(), String> {
        if bounds.maximum_chunk_bytes == 0 {
            return Err("worker log chunk bound invalid".into());
        }
        if bytes > bounds.maximum_chunk_bytes {
            return Err("worker log chunk exceeds bound".into());
        }
        let total_bytes = self
            .total_bytes
            .checked_add(bytes)
            .ok_or("worker log byte total overflow")?;
        let chunks = self
            .chunks
            .checked_add(1)
            .ok_or("worker log chunk total overflow")?;
        if total_bytes > bounds.maximum_total_bytes || chunks > bounds.maximum_chunks {
            return Err("worker captured logs exceed run bounds".into());
        }
        self.total_bytes = total_bytes;
        self.chunks = chunks;
        Ok(())
    }
}

#[derive(serde::Serialize)]
pub(super) struct LogChunk<'a> {
    pub(super) attempt_id: &'a str,
    pub(super) execution: &'a serde_json::Value,
    pub(super) source_revision: &'a str,
    pub(super) node_id: &'a str,
    pub(super) stream: &'a str,
    pub(super) cursor: u64,
    pub(super) body_base64: String,
    pub(super) blake3: String,
    #[serde(rename = "truncated")]
    pub(super) is_truncated: bool,
}

#[derive(serde::Deserialize)]
pub(super) struct Runs {
    pub(super) runs: Vec<serde_json::Value>,
}

pub struct ServiceClient {
    pub(crate) client: reqwest::blocking::Client,
    pub(crate) origin: String,
    pub(super) worker_authority: crate::auth::capability::WorkerCapabilityAuthority,
    pub(crate) maximum_response_bytes: usize,
    pub(crate) clock: crate::host::Clock,
    pub(super) request_timeout: std::time::Duration,
}

impl std::fmt::Debug for ServiceClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServiceClient")
            .field("origin", &self.origin)
            .field("maximum_response_bytes", &self.maximum_response_bytes)
            .finish_non_exhaustive()
    }
}
