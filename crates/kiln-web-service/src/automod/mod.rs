pub use kiln_review_service::webhook::{HttpsRuntime, NotificationProfile};

pub(crate) mod filters;
mod records;

pub use self::records::{AutomationState, DeliveryRecord, RegistrationState, SourceRecord};

pub(crate) fn admit_notifications(notifications: &[NotificationProfile]) -> Result<(), String> {
    kiln_review_service::webhook::admit_notifications(notifications)
}

pub(crate) fn external(kind: &str, id: &str) -> Result<kiln_types::ExternalRef, String> {
    kiln_review_service::webhook::external(kind, id)
}

pub(crate) fn secret(path: &std::path::Path) -> Result<Vec<u8>, String> {
    kiln_review_service::webhook::secret(path)
}

pub const AUTOMATION_SCHEMA: &str = "kiln.web-automation.v1";
const MAX_POLICY_BYTES: usize = 1_048_576;

const fn default_false() -> bool {
    false
}

fn default_none<T>() -> Option<T> {
    None
}

fn default_trigger_filter() -> kiln_ci_core::trigger_filter::TriggerFilter {
    kiln_ci_core::trigger_filter::TriggerFilter {
        branches: Vec::new(),
        tags: Vec::new(),
        types: Vec::new(),
        paths: Vec::new(),
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationProfile {
    pub schema: String,
    pub triggers: Vec<TriggerProfile>,
    pub schedules: Vec<ScheduleProfile>,
    pub notifications: Vec<NotificationProfile>,
    pub max_records: usize,
    pub status_limit: usize,
    pub max_event_bytes: usize,
    pub max_tick_effects: usize,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerProfile {
    pub id: String,
    pub project_id: String,
    pub reference: String,
    pub repository: kiln_adapter_github::events::EventPolicy,
    pub secret_file: std::path::PathBuf,
    pub enabled: bool,
    pub push: bool,
    pub pull_request: bool,
    pub pull_request_base: Option<String>,
    // r[impl kiln.web.supersede.policy]
    /// Cancel older queued runs for the same project/reference on a new trigger.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub supersede_queued: bool,
    /// Reviewed policy: may an approved untrusted run's result satisfy required
    /// CI (exact commit only). Valid only with `untrusted_pull_requests = approve`.
    #[serde(default = "default_false", skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_results_satisfy_required_ci: bool,
    /// Optional bounded filters (`branches`, `types`, `paths`); empty is
    /// omitted, so unfiltered profiles keep their fingerprint.
    #[serde(
        default = "default_trigger_filter",
        skip_serializing_if = "kiln_ci_core::trigger_filter::TriggerFilter::is_empty"
    )]
    pub filter: kiln_ci_core::trigger_filter::TriggerFilter,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleProfile {
    pub id: String,
    pub project_id: String,
    pub reference: String,
    pub enabled: bool,
    /// Interval schedules; exactly one of `interval_ms` and `cron` is set.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    /// Calendar schedule in an IANA time zone with `H` spreading.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub cron: Option<crate::schedule::CronSchedule>,
    pub min_interval_ms: u64,
    pub max_interval_ms: u64,
    pub next_due_ms: Option<u64>,
}

impl AutomationProfile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        use std::io::Read as _;
        let file = std::fs::File::open(path).map_err(|_| "automation policy cannot be opened")?;
        let mut bytes = Vec::new();
        file.take((MAX_POLICY_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "automation policy cannot be read")?;
        if bytes.len() > MAX_POLICY_BYTES {
            return Err("automation policy exceeds byte bound".into());
        }
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "invalid automation policy")?;
        profile.admit()?;
        Ok(profile)
    }

    /// Admit against the injected host clock: cron minimum intervals are checked over
    /// a bounded horizon starting now.
    pub fn admit(&self) -> Result<(), String> {
        self.admit_at(crate::host::wall_ms())
    }

    /// Pure admission with an explicit cron check start.
    pub fn admit_at(&self, now_ms: u64) -> Result<(), String> {
        if self.schema != AUTOMATION_SCHEMA
            || self.max_records == 0
            || self.max_records > 100_000
            || self.status_limit == 0
            || self.status_limit > 100
            || self.max_event_bytes == 0
            || self.max_event_bytes > MAX_POLICY_BYTES
            || self.max_tick_effects == 0
            || self.max_tick_effects > 16
            || self.triggers.len() + self.schedules.len() + self.notifications.len() > 128
        {
            return Err("automation policy bounds invalid".into());
        }
        self.admit_registration_identities()?;
        self.admit_triggers()?;
        self.admit_schedules(now_ms)?;
        admit_notifications(&self.notifications)?;
        Ok(())
    }

    fn admit_registration_identities(&self) -> Result<(), String> {
        let mut ids = std::collections::BTreeSet::new();
        for (kind, id, project, reference) in self
            .triggers
            .iter()
            .map(|p| ("trigger", &p.id, &p.project_id, Some(&p.reference)))
            .chain(
                self.schedules
                    .iter()
                    .map(|p| ("schedule", &p.id, &p.project_id, Some(&p.reference))),
            )
            .chain(
                self.notifications
                    .iter()
                    .map(|p| ("notification", &p.id, &p.project_id, None)),
            )
        {
            if !crate::profile::identifier(id)
                || !crate::profile::identifier(project)
                || !ids.insert((kind, id))
                || reference.is_some_and(|v| !valid_reference(v))
            {
                return Err("automation registration identity invalid".into());
            }
        }
        Ok(())
    }

    fn admit_triggers(&self) -> Result<(), String> {
        for p in &self.triggers {
            kiln_adapter_github::events::admit_event_policy(&p.repository)
                .map_err(|_| "automation repository invalid")?;
            // r[impl kiln.untrusted.policy]
            if p.repository.allow_fork_pull_requests
                || (p.untrusted_results_satisfy_required_ci
                    && p.repository.untrusted_pull_requests.is_deny())
                || !crate::cfgmodel::absolute(&p.secret_file)
                || (p.pull_request
                    && p.pull_request_base
                        .as_ref()
                        .map_or(p.filter.branches.is_empty(), |v| {
                            !valid_reference(&format!("refs/heads/{v}"))
                        }))
            {
                return Err("automation trigger authority invalid".into());
            }
            filters::admit_trigger(p)?;
        }
        Ok(())
    }

    fn admit_schedules(&self, now_ms: u64) -> Result<(), String> {
        for p in &self.schedules {
            if !p.reference.starts_with("refs/heads/")
                || p.min_interval_ms < 1000
                || p.max_interval_ms > 31_536_000_000
                || p.min_interval_ms > p.max_interval_ms
                || p.next_due_ms.is_some_and(|due| due > 9_007_199_254_740_991)
            {
                return Err("automation schedule bounds invalid".into());
            }
            match (&p.interval_ms, &p.cron) {
                (Some(interval), None) => {
                    if !(p.min_interval_ms..=p.max_interval_ms).contains(interval)
                        || (p.enabled && p.next_due_ms.is_none())
                    {
                        return Err("automation schedule bounds invalid".into());
                    }
                }
                (None, Some(_)) => filters::admit_cron(p, now_ms)?,
                _ => {
                    return Err(
                        "automation schedule needs exactly one of interval_ms and cron".into(),
                    );
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn valid_reference(value: &str) -> bool {
    (value.starts_with("refs/heads/") || value.starts_with("refs/tags/"))
        && value.len() <= 512
        && !value.ends_with('/')
        && !value.contains("..")
        && !value.contains("@{")
        && !value.contains("//")
        && !value
            .bytes()
            .any(|v| v.is_ascii_control() || v.is_ascii_whitespace() || b"~^:?*[\\".contains(&v))
}
