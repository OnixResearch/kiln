//! Autonomous factory CDEvents lifecycle emitter with fail-closed secret
//! screening.
//!
//! Emits validated, CloudEvents-wrapped CDEvents payloads for the Wave 8
//! autonomous factory lifecycle:
//! - [`FactoryLifecycleEventKind::SpeculativePrebuild`]
//! - [`FactoryLifecycleEventKind::EquivocationCordoned`]
//! - [`FactoryLifecycleEventKind::CanaryPromoted`]
//! - [`FactoryLifecycleEventKind::CanaryRolledBack`]
//! - [`FactoryLifecycleEventKind::MergeTrainAdmitted`]
//! - [`FactoryLifecycleEventKind::MergeTrainRejected`]
//!
//! Every supplied field is screened against secret patterns before projection
//! or encoding; any match fails closed without echoing the offending value.

use kiln_ci_core::domain::Outcome;
use kiln_types::{CoreResult, Diagnostic};

use crate::{
    CdEventsProfile, CloudEventEnvelope, TaskRunKind, TaskRunProjection, encode, project_task_run,
};

/// Prefix for Wave 8 autonomous factory CDEvents task names.
pub const FACTORY_TASK_PREFIX: &str = "factory.";
pub const SPECULATIVE_PREBUILD_PREFIX: &str = "factory.speculative_prebuild";
pub const EQUIVOCATION_CORDONED_PREFIX: &str = "factory.equivocation_cordoned";
pub const CANARY_PROMOTED_PREFIX: &str = "factory.canary_promoted";
pub const CANARY_ROLLED_BACK_PREFIX: &str = "factory.canary_rolled_back";
pub const MERGE_TRAIN_ADMITTED_PREFIX: &str = "factory.merge_train_admitted";
pub const MERGE_TRAIN_REJECTED_PREFIX: &str = "factory.merge_train_rejected";

/// Lifecycle milestone emitted by the Wave 8 autonomous factory.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum FactoryLifecycleEventKind {
    SpeculativePrebuild,
    EquivocationCordoned,
    CanaryPromoted,
    CanaryRolledBack,
    MergeTrainAdmitted,
    MergeTrainRejected,
}

impl FactoryLifecycleEventKind {
    /// Canonical task-name prefix embedded in the CDEvents `taskName` field.
    #[must_use]
    pub const fn task_prefix(self) -> &'static str {
        match self {
            Self::SpeculativePrebuild => SPECULATIVE_PREBUILD_PREFIX,
            Self::EquivocationCordoned => EQUIVOCATION_CORDONED_PREFIX,
            Self::CanaryPromoted => CANARY_PROMOTED_PREFIX,
            Self::CanaryRolledBack => CANARY_ROLLED_BACK_PREFIX,
            Self::MergeTrainAdmitted => MERGE_TRAIN_ADMITTED_PREFIX,
            Self::MergeTrainRejected => MERGE_TRAIN_REJECTED_PREFIX,
        }
    }

    /// Corresponding CDEvents `TaskRunKind` and terminal Kiln [`Outcome`].
    #[must_use]
    pub const fn task_run_mapping(self) -> (TaskRunKind, Option<Outcome>) {
        match self {
            Self::SpeculativePrebuild => (TaskRunKind::Started, None),
            Self::EquivocationCordoned => (TaskRunKind::Finished, Some(Outcome::DomainFailure)),
            Self::CanaryPromoted => (TaskRunKind::Finished, Some(Outcome::Success)),
            Self::CanaryRolledBack => (TaskRunKind::Finished, Some(Outcome::DomainFailure)),
            Self::MergeTrainAdmitted => (TaskRunKind::Finished, Some(Outcome::Success)),
            Self::MergeTrainRejected => (TaskRunKind::Finished, Some(Outcome::DomainFailure)),
        }
    }
}

/// Input projection for one Wave 8 autonomous factory CDEvent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactoryLifecycleEvent<'a> {
    pub kind: FactoryLifecycleEventKind,
    pub event_id: &'a str,
    pub source: &'a str,
    pub timestamp: &'a str,
    pub attempt_id: &'a str,
    pub pipeline_run_id: &'a str,
    /// Bounded detail suffix appended to the canonical factory task name (e.g.
    /// `"x86_64+aarch64"`, `"outlier-aspen2"`, `"wave0-aspen2"`).
    pub subject_detail: &'a str,
    pub correlation_id: Option<&'a str>,
    pub causation_id: Option<&'a str>,
}

/// Emitted CDEvents projection containing both the admitted [`CloudEventEnvelope`]
/// and its bound-checked JSON bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactoryEventProjection {
    pub kind: FactoryLifecycleEventKind,
    pub envelope: CloudEventEnvelope,
    pub encoded_json: Vec<u8>,
}

/// Emit a secret-screened, profile-validated CDEvent for a Wave 8 autonomous
/// factory lifecycle transition.
///
/// # Errors
/// Fails closed with [`Diagnostic`] if any field contains a secret pattern,
/// exceeds [`CdEventsProfile`] text/envelope bounds, or violates profile rules.
pub fn emit_factory_event(
    profile: &CdEventsProfile,
    event: &FactoryLifecycleEvent<'_>,
) -> CoreResult<FactoryEventProjection> {
    screen_field(event.event_id, "cdevents.factory.event_id")?;
    screen_field(event.source, "cdevents.factory.source")?;
    screen_field(event.timestamp, "cdevents.factory.timestamp")?;
    screen_field(event.attempt_id, "cdevents.factory.attempt_id")?;
    screen_field(event.pipeline_run_id, "cdevents.factory.pipeline_run_id")?;
    screen_field(event.subject_detail, "cdevents.factory.subject_detail")?;
    if let Some(correlation) = event.correlation_id {
        screen_field(correlation, "cdevents.factory.correlation_id")?;
    }
    if let Some(causation) = event.causation_id {
        screen_field(causation, "cdevents.factory.causation_id")?;
    }

    if event.subject_detail.is_empty()
        || event
            .subject_detail
            .bytes()
            .any(|b| b == 0 || b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(Diagnostic::new(
            "cdevents_factory_detail",
            "cdevents.factory.subject_detail",
            "Factory CDEvent subject_detail must be a non-empty token without whitespace or control chars",
        ));
    }

    let task_name = format!("{}.{}", event.kind.task_prefix(), event.subject_detail);
    let (kind, outcome) = event.kind.task_run_mapping();
    let projection = TaskRunProjection {
        kind,
        event_id: event.event_id,
        source: event.source,
        timestamp: event.timestamp,
        attempt_id: event.attempt_id,
        task_name: &task_name,
        pipeline_run_id: event.pipeline_run_id,
        outcome,
        correlation_id: event.correlation_id,
        causation_id: event.causation_id,
    };

    let envelope = project_task_run(profile, &projection)?;
    let encoded_json = encode(profile, &envelope)?;
    Ok(FactoryEventProjection {
        kind: event.kind,
        envelope,
        encoded_json,
    })
}

/// Classify a decoded CDEvents `taskName` back into its
/// [`FactoryLifecycleEventKind`], if it matches a canonical factory event prefix.
#[must_use]
pub fn classify_factory_task_name(task_name: &str) -> Option<FactoryLifecycleEventKind> {
    if task_name == SPECULATIVE_PREBUILD_PREFIX
        || task_name
            .strip_prefix(SPECULATIVE_PREBUILD_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::SpeculativePrebuild)
    } else if task_name == EQUIVOCATION_CORDONED_PREFIX
        || task_name
            .strip_prefix(EQUIVOCATION_CORDONED_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::EquivocationCordoned)
    } else if task_name == CANARY_PROMOTED_PREFIX
        || task_name
            .strip_prefix(CANARY_PROMOTED_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::CanaryPromoted)
    } else if task_name == CANARY_ROLLED_BACK_PREFIX
        || task_name
            .strip_prefix(CANARY_ROLLED_BACK_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::CanaryRolledBack)
    } else if task_name == MERGE_TRAIN_ADMITTED_PREFIX
        || task_name
            .strip_prefix(MERGE_TRAIN_ADMITTED_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::MergeTrainAdmitted)
    } else if task_name == MERGE_TRAIN_REJECTED_PREFIX
        || task_name
            .strip_prefix(MERGE_TRAIN_REJECTED_PREFIX)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        Some(FactoryLifecycleEventKind::MergeTrainRejected)
    } else {
        None
    }
}

/// Return `true` if `value` matches a disallowed secret/credential pattern.
#[must_use]
pub fn contains_secret_pattern(value: &str) -> bool {
    kiln_types::contains_secret_pattern(value)
}

fn screen_field(value: &str, field: &'static str) -> CoreResult<()> {
    if contains_secret_pattern(value) {
        return Err(Diagnostic::new(
            "cdevents_secret_leak",
            field,
            "CDEvents factory field contains a disallowed secret pattern; refused fail-closed",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::{
        CDEVENTS_LICENSE, CDEVENTS_SOURCE_REVISION, CDEVENTS_SPEC_VERSION,
        CLOUDEVENTS_CONTEXT_VERSION, CLOUDEVENTS_SPEC_VERSION, TASK_RUN_FINISHED_TYPE,
        TASK_RUN_STARTED_TYPE, decode,
    };

    fn test_profile() -> CdEventsProfile {
        CdEventsProfile {
            cdevents_spec_version: CDEVENTS_SPEC_VERSION.to_string(),
            cdevents_source_revision: CDEVENTS_SOURCE_REVISION.to_string(),
            cloudevents_spec_version: CLOUDEVENTS_SPEC_VERSION.to_string(),
            cloudevents_context_version: CLOUDEVENTS_CONTEXT_VERSION.to_string(),
            license: CDEVENTS_LICENSE.to_string(),
            supported_event_types: BTreeSet::from([
                TASK_RUN_STARTED_TYPE.to_string(),
                TASK_RUN_FINISHED_TYPE.to_string(),
            ]),
            max_envelope_bytes: 16_384,
            max_text_bytes: 128,
            max_fields: 16,
            allow_lossy_mapping: false,
        }
    }

    #[test]
    fn emits_and_roundtrips_all_four_factory_lifecycle_events() {
        let profile = test_profile();
        let cases = [
            (
                FactoryLifecycleEventKind::SpeculativePrebuild,
                "x86_64+aarch64",
                TASK_RUN_STARTED_TYPE,
                None,
            ),
            (
                FactoryLifecycleEventKind::EquivocationCordoned,
                "builder-aspen2",
                TASK_RUN_FINISHED_TYPE,
                Some("failure"),
            ),
            (
                FactoryLifecycleEventKind::CanaryPromoted,
                "wave0-aspen2",
                TASK_RUN_FINISHED_TYPE,
                Some("success"),
            ),
            (
                FactoryLifecycleEventKind::CanaryRolledBack,
                "wave1-aspen1",
                TASK_RUN_FINISHED_TYPE,
                Some("failure"),
            ),
        ];

        for (idx, (kind, detail, expected_type, expected_outcome)) in cases.into_iter().enumerate()
        {
            let event_id = format!("factory-evt-{idx}");
            let emitted = emit_factory_event(
                &profile,
                &FactoryLifecycleEvent {
                    kind,
                    event_id: &event_id,
                    source: "/kiln/autonomous-factory",
                    timestamp: "2026-12-16T19:30:00Z",
                    attempt_id: "attempt-w8-1",
                    pipeline_run_id: "rollout-w8-1",
                    subject_detail: detail,
                    correlation_id: Some("chain-w8"),
                    causation_id: None,
                },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

            assert_eq!(emitted.kind, kind);
            assert_eq!(emitted.envelope.event_type, expected_type);
            assert_eq!(
                emitted.envelope.data.subject.content.outcome.as_deref(),
                expected_outcome
            );
            let decoded =
                decode(&profile, &emitted.encoded_json).unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(decoded, emitted.envelope);
            assert_eq!(
                classify_factory_task_name(&decoded.data.subject.content.task_name),
                Some(kind)
            );
        }
    }

    #[test]
    fn secret_pattern_in_any_factory_event_field_fails_closed_without_echoing_secret() {
        let profile = test_profile();
        let leaked_token = "ghp_secretvalue1234567890abcdef";
        let err = emit_factory_event(
            &profile,
            &FactoryLifecycleEvent {
                kind: FactoryLifecycleEventKind::CanaryRolledBack,
                event_id: "factory-evt-leak",
                source: "/kiln/autonomous-factory",
                timestamp: "2026-12-16T19:30:00Z",
                attempt_id: "attempt-w8-2",
                pipeline_run_id: "rollout-w8-2",
                subject_detail: leaked_token,
                correlation_id: None,
                causation_id: None,
            },
        )
        .err()
        .unwrap_or_else(|| unreachable!());

        assert_eq!(err.code, "cdevents_secret_leak");
        assert!(!err.message.contains("ghp_"));
        assert!(!err.message.contains("secretvalue"));
    }

    // r[verify derive.w8.multiforge_gate]
    #[test]
    fn emits_structured_multiforge_merge_train_admitted_and_rejected_cdevents() {
        let profile = test_profile();
        for (forge, kind, detail, expected_outcome) in [
            (
                "github",
                FactoryLifecycleEventKind::MergeTrainAdmitted,
                "github-pr-420-verified",
                "success",
            ),
            (
                "radicle",
                FactoryLifecycleEventKind::MergeTrainRejected,
                "radicle-cob-secret-leak",
                "failure",
            ),
            (
                "tangled",
                FactoryLifecycleEventKind::MergeTrainAdmitted,
                "tangled-knot-pr-77-verified",
                "success",
            ),
            (
                "patchgate",
                FactoryLifecycleEventKind::MergeTrainRejected,
                "patchgate-quorum-failed",
                "failure",
            ),
        ] {
            let evt_id = format!("mt-evt-{forge}");
            let emitted = emit_factory_event(
                &profile,
                &FactoryLifecycleEvent {
                    kind,
                    event_id: &evt_id,
                    source: "/kiln/merge-train-gate",
                    timestamp: "2026-12-28T15:00:00Z",
                    attempt_id: "attempt-w8-mt",
                    pipeline_run_id: "merge-train-w8",
                    subject_detail: detail,
                    correlation_id: Some("chain-w8-mt"),
                    causation_id: None,
                },
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));

            assert_eq!(emitted.envelope.event_type, TASK_RUN_FINISHED_TYPE);
            assert_eq!(
                emitted.envelope.data.subject.content.outcome.as_deref(),
                Some(expected_outcome)
            );
            let decoded =
                decode(&profile, &emitted.encoded_json).unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(
                classify_factory_task_name(&decoded.data.subject.content.task_name),
                Some(kind)
            );
        }
    }
}
