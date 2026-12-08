//! Compile-time split of automation policy into immutable authority and
//! mutable runtime settings.
//!
//! The retained policy identity used to be a digest of the whole
//! `AutomationProfile`, so flipping a schedule's `enabled` flag (a setting the
//! operator API also toggles at runtime) changed the identity and refused boot.
//! The identity is now the digest of [`ImmutableAutomationAuthority`], a
//! projection that has **no field** for any runtime-owned setting: a mutable
//! value cannot enter the authority fingerprint because the type cannot hold it.
//! The declared value of each runtime-owned setting is a separate
//! [`MutableScheduleSettings`] kept beside the authority digest in
//! [`RetainedIdentity`], so boot can tell "the file changed this setting" (apply
//! it, audited) from "the operator toggled it at runtime" (keep it).
//!
//! Every profile type is destructured **exhaustively** below. Adding a field to
//! `AutomationProfile`, `TriggerProfile`, `ScheduleProfile` or
//! `NotificationProfile` fails to compile here until the field is classified as
//! authority or as a mutable setting, so a new field can never silently join
//! (or escape) the fingerprint.

use std::collections::BTreeMap;

use crate::automation::{AutomationProfile, NotificationProfile, ScheduleProfile, TriggerProfile};

const IDENTITY_PREFIX: &str = "kiln.automation-authority.v2:";
const AUTHORITY_SCHEMA: &str = "kiln.automation-authority.v2";
const LEGACY_IDENTITY_HEX_BYTES: usize = 64;

#[derive(serde::Serialize)]
struct ImmutableTrigger<'a> {
    id: &'a str,
    project_id: &'a str,
    reference: &'a str,
    repository: &'a kiln_adapter_github::events::EventPolicy,
    secret_file: &'a std::path::Path,
    push: bool,
    pull_request: bool,
    pull_request_base: Option<&'a str>,
    supersede_queued: bool,
    untrusted_results_satisfy_required_ci: bool,
    filter: &'a kiln_ci_core::trigger_filter::TriggerFilter,
}

#[derive(serde::Serialize)]
struct ImmutableSchedule<'a> {
    id: &'a str,
    project_id: &'a str,
    reference: &'a str,
    /// Calendar cadence is authority; its absence selects the interval cadence.
    cron: Option<&'a crate::schedule::CronSchedule>,
    min_interval_ms: u64,
    max_interval_ms: u64,
}

#[derive(serde::Serialize)]
struct ImmutableNotification<'a> {
    id: &'a str,
    project_id: &'a str,
    on_success: bool,
    on_failure: bool,
    host: &'a str,
    port: u16,
    path: &'a str,
    addresses: &'a [std::net::IpAddr],
    bearer_secret_file: Option<&'a std::path::Path>,
    ca_certificate_file: Option<&'a std::path::Path>,
    allow_loopback: bool,
    allow_private: bool,
    timeout_ms: u64,
    max_request_bytes: usize,
    max_response_bytes: usize,
    max_resolver_candidates: usize,
}

/// Everything that confers or bounds automation authority. Changing any of it
/// requires an explicit `automation-migrate`; changing a runtime-owned setting
/// never does.
#[derive(serde::Serialize)]
pub(crate) struct ImmutableAutomationAuthority<'a> {
    authority_schema: &'static str,
    schema: &'a str,
    triggers: Vec<ImmutableTrigger<'a>>,
    schedules: Vec<ImmutableSchedule<'a>>,
    notifications: Vec<ImmutableNotification<'a>>,
    max_records: usize,
    status_limit: usize,
    max_event_bytes: usize,
    max_tick_effects: usize,
}

impl<'a> ImmutableAutomationAuthority<'a> {
    pub(crate) fn from_profile(profile: &'a AutomationProfile) -> Self {
        let AutomationProfile {
            schema,
            triggers,
            schedules,
            notifications,
            max_records,
            status_limit,
            max_event_bytes,
            max_tick_effects,
        } = profile;
        Self {
            authority_schema: AUTHORITY_SCHEMA,
            schema,
            triggers: triggers.iter().map(immutable_trigger).collect(),
            schedules: schedules.iter().map(immutable_schedule).collect(),
            notifications: notifications.iter().map(immutable_notification).collect(),
            max_records: *max_records,
            status_limit: *status_limit,
            max_event_bytes: *max_event_bytes,
            max_tick_effects: *max_tick_effects,
        }
    }

    /// Hex digest of the authority; stable across mutable-setting changes.
    pub(crate) fn identity(&self) -> Result<String, String> {
        Ok(crate::engine::identity(self)?.as_str().to_owned())
    }
}

fn immutable_trigger(trigger: &TriggerProfile) -> ImmutableTrigger<'_> {
    let TriggerProfile {
        id,
        project_id,
        reference,
        repository,
        secret_file,
        // Mutable: the operator API toggles it at runtime.
        enabled: _,
        push,
        pull_request,
        pull_request_base,
        supersede_queued,
        untrusted_results_satisfy_required_ci,
        filter,
    } = trigger;
    ImmutableTrigger {
        id,
        project_id,
        reference,
        repository,
        secret_file,
        push: *push,
        pull_request: *pull_request,
        pull_request_base: pull_request_base.as_deref(),
        supersede_queued: *supersede_queued,
        untrusted_results_satisfy_required_ci: *untrusted_results_satisfy_required_ci,
        filter,
    }
}

fn immutable_schedule(schedule: &ScheduleProfile) -> ImmutableSchedule<'_> {
    let ScheduleProfile {
        id,
        project_id,
        reference,
        // Mutable: runtime-owned and operator-toggled.
        enabled: _,
        // Mutable: the initial interval; the admitted range stays authority.
        interval_ms: _,
        cron,
        min_interval_ms,
        max_interval_ms,
        // Mutable: the next due instant is advanced by the scheduler itself.
        next_due_ms: _,
    } = schedule;
    ImmutableSchedule {
        id,
        project_id,
        reference,
        cron: cron.as_ref(),
        min_interval_ms: *min_interval_ms,
        max_interval_ms: *max_interval_ms,
    }
}

fn immutable_notification(notification: &NotificationProfile) -> ImmutableNotification<'_> {
    let NotificationProfile {
        id,
        project_id,
        // Mutable: the operator API toggles it at runtime.
        enabled: _,
        on_success,
        on_failure,
        host,
        port,
        path,
        addresses,
        bearer_secret_file,
        ca_certificate_file,
        allow_loopback,
        allow_private,
        timeout_ms,
        max_request_bytes,
        max_response_bytes,
        max_resolver_candidates,
    } = notification;
    ImmutableNotification {
        id,
        project_id,
        on_success: *on_success,
        on_failure: *on_failure,
        host,
        port: *port,
        path,
        addresses,
        bearer_secret_file: bearer_secret_file.as_deref(),
        ca_certificate_file: ca_certificate_file.as_deref(),
        allow_loopback: *allow_loopback,
        allow_private: *allow_private,
        timeout_ms: *timeout_ms,
        max_request_bytes: *max_request_bytes,
        max_response_bytes: *max_response_bytes,
        max_resolver_candidates: *max_resolver_candidates,
    }
}

/// The runtime-owned settings one registration declares in the policy file.
///
/// Triggers and notifications declare only `enabled`; schedules also declare an
/// initial interval and next due instant. Calendar schedules derive their due
/// instant from the calendar, so theirs are normalised to `None`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MutableScheduleSettings {
    pub(crate) enabled: bool,
    pub(crate) interval_ms: Option<u64>,
    pub(crate) next_due_ms: Option<u64>,
}

/// Declared mutable settings of every registration, keyed by `key(kind, id)`.
pub(crate) fn declared_settings(
    profile: &AutomationProfile,
    key: fn(&str, &str) -> String,
) -> BTreeMap<String, MutableScheduleSettings> {
    let mut declared = BTreeMap::new();
    for trigger in &profile.triggers {
        let TriggerProfile {
            id,
            enabled,
            project_id: _,
            reference: _,
            repository: _,
            secret_file: _,
            push: _,
            pull_request: _,
            pull_request_base: _,
            supersede_queued: _,
            untrusted_results_satisfy_required_ci: _,
            filter: _,
        } = trigger;
        declared.insert(
            key("trigger", id),
            MutableScheduleSettings {
                enabled: *enabled,
                interval_ms: None,
                next_due_ms: None,
            },
        );
    }
    for schedule in &profile.schedules {
        let ScheduleProfile {
            id,
            enabled,
            interval_ms,
            cron,
            next_due_ms,
            project_id: _,
            reference: _,
            min_interval_ms: _,
            max_interval_ms: _,
        } = schedule;
        let is_calendar = cron.is_some();
        declared.insert(
            key("schedule", id),
            MutableScheduleSettings {
                enabled: *enabled,
                interval_ms: if is_calendar { None } else { *interval_ms },
                next_due_ms: if is_calendar { None } else { *next_due_ms },
            },
        );
    }
    for notification in &profile.notifications {
        let NotificationProfile {
            id,
            enabled,
            project_id: _,
            on_success: _,
            on_failure: _,
            host: _,
            port: _,
            path: _,
            addresses: _,
            bearer_secret_file: _,
            ca_certificate_file: _,
            allow_loopback: _,
            allow_private: _,
            timeout_ms: _,
            max_request_bytes: _,
            max_response_bytes: _,
            max_resolver_candidates: _,
        } = notification;
        declared.insert(
            key("notification", id),
            MutableScheduleSettings {
                enabled: *enabled,
                interval_ms: None,
                next_due_ms: None,
            },
        );
    }
    declared
}

/// The authority digest of a retained identity column, for display. A legacy
/// whole-profile digest is shown as stored.
pub(crate) fn display_digest(raw: &str) -> String {
    match StoredIdentity::parse(raw) {
        Ok(StoredIdentity::Current(retained)) => retained.authority,
        Ok(StoredIdentity::Legacy(digest)) => digest,
        Err(_) => raw.to_owned(),
    }
}

/// What the durable `policy_identity` column holds.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainedIdentity {
    /// Digest of [`ImmutableAutomationAuthority`].
    pub(crate) authority: String,
    /// Settings the policy file declared when it was last applied.
    pub(crate) declared: BTreeMap<String, MutableScheduleSettings>,
}

/// A retained identity as read back from storage.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum StoredIdentity {
    /// Digest of the entire profile, written before the authority split.
    Legacy(String),
    Current(RetainedIdentity),
}

impl RetainedIdentity {
    pub(crate) fn encode(&self) -> Result<String, String> {
        let body = serde_json::to_string(self)
            .map_err(|_| "retained automation identity encoding failed")?;
        Ok(format!("{IDENTITY_PREFIX}{body}"))
    }
}

impl StoredIdentity {
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        if let Some(body) = raw.strip_prefix(IDENTITY_PREFIX) {
            return serde_json::from_str(body)
                .map(Self::Current)
                .map_err(|_| "retained automation identity invalid".to_owned());
        }
        if raw.len() == LEGACY_IDENTITY_HEX_BYTES && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(Self::Legacy(raw.to_owned()));
        }
        Err("retained automation identity invalid".into())
    }
}

/// Registration keys whose declared settings differ from the retained
/// declaration. A key missing from the retained map counts as changed.
pub(crate) fn changed_declarations<'a>(
    retained: &BTreeMap<String, MutableScheduleSettings>,
    declared: &'a BTreeMap<String, MutableScheduleSettings>,
) -> Vec<&'a str> {
    declared
        .iter()
        .filter(|(key, value)| retained.get(*key) != Some(*value))
        .map(|(key, _)| key.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &str, id: &str) -> String {
        format!("{kind}:{id}")
    }

    fn profile(is_enabled: bool, next_due_ms: Option<u64>, max_records: usize) -> AutomationProfile {
        let value = serde_json::json!({
            "schema": "kiln.web-automation.v1",
            "max_records": max_records,
            "status_limit": 10,
            "max_event_bytes": 65536,
            "max_tick_effects": 2,
            "triggers": [],
            "schedules": [{
                "id": "periodic",
                "project_id": "fixture",
                "reference": "refs/heads/main",
                "enabled": is_enabled,
                "interval_ms": 60000,
                "min_interval_ms": 1000,
                "max_interval_ms": 3_600_000,
                "next_due_ms": next_due_ms
            }],
            "notifications": []
        });
        serde_json::from_value(value).unwrap_or_else(|error| unreachable!("{error}"))
    }

    fn authority_of(profile: &AutomationProfile) -> String {
        ImmutableAutomationAuthority::from_profile(profile)
            .identity()
            .unwrap_or_else(|error| unreachable!("{error}"))
    }

    #[test]
    fn mutable_settings_never_change_the_authority_identity() {
        let base = authority_of(&profile(false, None, 100));
        assert_eq!(base, authority_of(&profile(true, Some(1_700_000_000_000), 100)));
        assert_eq!(base, authority_of(&profile(true, None, 100)));
    }

    #[test]
    fn immutable_fields_change_the_authority_identity() {
        let base = authority_of(&profile(false, None, 100));
        assert_ne!(base, authority_of(&profile(false, None, 101)));
        let mut retargeted = profile(false, None, 100);
        if let Some(schedule) = retargeted.schedules.first_mut() {
            schedule.reference = "refs/heads/release".into();
        }
        assert_ne!(base, authority_of(&retargeted));
        let mut widened = profile(false, None, 100);
        if let Some(schedule) = widened.schedules.first_mut() {
            schedule.max_interval_ms = 7_200_000;
        }
        assert_ne!(base, authority_of(&widened));
    }

    #[test]
    fn declared_settings_track_exactly_the_mutable_fields() {
        let before = declared_settings(&profile(false, None, 100), key);
        let after = declared_settings(&profile(true, Some(5), 100), key);
        assert_eq!(changed_declarations(&before, &before), Vec::<&str>::new());
        assert_eq!(changed_declarations(&before, &after), vec!["schedule:periodic"]);
        assert_eq!(
            changed_declarations(&BTreeMap::new(), &after),
            vec!["schedule:periodic"]
        );
    }

    #[test]
    fn stored_identity_round_trips_and_recognises_legacy_digests() {
        let declared = declared_settings(&profile(true, Some(5), 100), key);
        let retained = RetainedIdentity {
            authority: "a".repeat(64),
            declared,
        };
        let encoded = retained.encode().unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(StoredIdentity::parse(&encoded), Ok(StoredIdentity::Current(retained)));
        let legacy = "b".repeat(64);
        assert_eq!(
            StoredIdentity::parse(&legacy),
            Ok(StoredIdentity::Legacy(legacy))
        );
        assert!(StoredIdentity::parse("not-an-identity").is_err());
        assert!(StoredIdentity::parse(&format!("{IDENTITY_PREFIX}{{}}")).is_err());
    }
}
