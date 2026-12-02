pub(super) const MAX_WORKERS: usize = 256;
pub(super) const MAX_RETAINED_WORKERS: usize = 4096;
pub(super) const MAX_HEARTBEAT_BYTES: usize = 8192;
const MAX_PROFILE_BYTES: usize = 1_048_576;
const MIN_TTL_MS: u64 = 300;
const MAX_TTL_MS: u64 = 120_000;
const MAX_CLOCK_SKEW_MS: u64 = 10_000;
const MAX_PRINCIPAL_LEN: usize = 256;
const MAX_COMPONENT_LEN: usize = 128;
const HEX_DIGEST_LEN: usize = 64;
const MAX_SLOTS_PER_WORKER: usize = 256;
const MAX_SEQUENCE: u64 = i64::MAX.unsigned_abs();

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerStatusProfile {
    pub schema: String,
    pub maximum_ttl_ms: u64,
    pub maximum_clock_skew_ms: u64,
    pub workers: Vec<WorkerAdmission>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerAdmission {
    pub worker_id: String,
    pub principal: String,
    pub project_id: String,
    pub target_id: String,
    pub maximum_slots: usize,
}

fn is_component_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_COMPONENT_LEN
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == HEX_DIGEST_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl WorkerStatusProfile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::worker::files::regular(path, MAX_PROFILE_BYTES, false)?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "worker status profile JSON invalid")?;
        profile.admit()?;
        Ok(profile)
    }

    pub fn admit(&self) -> Result<(), String> {
        let mut ids = std::collections::BTreeSet::new();
        if self.schema != "kiln.worker-status.v1"
            || self.maximum_ttl_ms < MIN_TTL_MS
            || self.maximum_ttl_ms > MAX_TTL_MS
            || self.maximum_clock_skew_ms > MAX_CLOCK_SKEW_MS
            || self.workers.is_empty()
            || self.workers.len() > MAX_WORKERS
            || self.workers.iter().any(|w| {
                !is_component_id(&w.worker_id)
                    || w.principal.is_empty()
                    || w.principal.len() > MAX_PRINCIPAL_LEN
                    || w.principal.bytes().any(|b| !b.is_ascii_graphic())
                    || !is_component_id(&w.project_id)
                    || !is_hex_digest(&w.target_id)
                    || w.maximum_slots == 0
                    || w.maximum_slots > MAX_SLOTS_PER_WORKER
                    || !ids.insert(&w.worker_id)
            })
        {
            return Err("worker status profile outside admitted bounds".into());
        }
        Ok(())
    }

    pub fn preflight_for(&self, service: &crate::profile::ServiceProfile) -> Result<(), String> {
        self.admit()?;
        for worker in &self.workers {
            let project = service
                .projects
                .iter()
                .find(|p| p.id == worker.project_id)
                .ok_or("worker status project not installed")?;
            let target = crate::profile::worker_target_identity(
                &project.workflow.provider_profile_id,
                &project.workflow.socket_path,
                &project.workflow.platform,
            )?;
            if target.as_str() != worker.target_id {
                return Err("worker status target differs from installed workflow".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Heartbeat {
    pub(super) schema: String,
    pub(super) worker_id: String,
    pub(super) project_id: String,
    pub(super) target_id: String,
    pub(super) session_id: String,
    pub(super) session_started_at_ms: u64,
    pub(super) sequence: u64,
    pub(super) sent_at_ms: u64,
    pub(super) ttl_ms: u64,
    pub(super) observed_slots: usize,
    pub(super) active_slots: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Retained {
    pub(super) heartbeat: Heartbeat,
    pub(super) received_at_ms: u64,
    pub(super) principal: String,
}

impl Retained {
    pub(super) fn is_online(&self, now_ms: u64) -> bool {
        now_ms >= self.received_at_ms
            && now_ms < self.received_at_ms.saturating_add(self.heartbeat.ttl_ms)
            && now_ms
                < self
                    .heartbeat
                    .sent_at_ms
                    .saturating_add(self.heartbeat.ttl_ms)
    }
}

/// Pure admission. Repeated identical observations never renew their TTL.
pub(super) fn admit_heartbeat(
    profile: &WorkerStatusProfile,
    binding: &WorkerAdmission,
    heartbeat: &Heartbeat,
    prior: Option<&Retained>,
    now_ms: u64,
) -> Result<bool, ()> {
    if heartbeat.schema != "kiln.worker-heartbeat.v1"
        || heartbeat.worker_id != binding.worker_id
        || heartbeat.project_id != binding.project_id
        || heartbeat.target_id != binding.target_id
        || !is_hex_digest(&heartbeat.session_id)
        || heartbeat.ttl_ms < MIN_TTL_MS
        || heartbeat.ttl_ms > profile.maximum_ttl_ms
        || heartbeat.observed_slots == 0
        || heartbeat.observed_slots > binding.maximum_slots
        || heartbeat.active_slots > heartbeat.observed_slots
        || heartbeat.sent_at_ms > now_ms.saturating_add(profile.maximum_clock_skew_ms)
        || now_ms >= heartbeat.sent_at_ms.saturating_add(heartbeat.ttl_ms)
        || heartbeat.session_started_at_ms > heartbeat.sent_at_ms
        || heartbeat.sequence > MAX_SEQUENCE
    {
        return Err(());
    }
    match prior {
        Some(p) if p.heartbeat.session_id == heartbeat.session_id => {
            if p.principal != binding.principal {
                return Err(());
            }
            if p.heartbeat == *heartbeat {
                return Ok(false);
            }
            if heartbeat.session_started_at_ms != p.heartbeat.session_started_at_ms
                || heartbeat.sequence <= p.heartbeat.sequence
                || heartbeat.sent_at_ms < p.heartbeat.sent_at_ms
                || now_ms < p.received_at_ms
            {
                return Err(());
            }
        }
        previous => {
            if let Some(p) = previous
                && (p.is_online(now_ms)
                    || heartbeat.session_started_at_ms <= p.heartbeat.session_started_at_ms
                    || heartbeat.session_started_at_ms <= p.heartbeat.sent_at_ms)
            {
                return Err(());
            }
        }
    }
    Ok(true)
}
