//! Pure Kiln Fleet `/v1/watch` event projection into mirrored Zulip stream messages.

/// Project one Kiln Fleet `/v1/watch` event into a mirrored [`super::ZulipOutboundMessage`].
///
/// Returns `None` for synthetic `Bookmark` keepalive events.
#[must_use]
pub fn project_watch_event(
    event: &kiln_fleet_core::watch::WatchEvent,
    config: &crate::settings::ZulipAdapterConfig,
) -> Option<super::records::ZulipOutboundMessage> {
    if event.kind == kiln_fleet_core::watch::WatchEventKind::Bookmark
        || event.resource == kiln_fleet_core::watch::WatchResourceKind::Bookmark
    {
        return None;
    }

    let payload: Option<serde_json::Value> = event
        .payload_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let verb_str = match event.kind {
        kiln_fleet_core::watch::WatchEventKind::Added => "added",
        kiln_fleet_core::watch::WatchEventKind::Modified => "modified",
        kiln_fleet_core::watch::WatchEventKind::Deleted => "deleted",
        kiln_fleet_core::watch::WatchEventKind::Bookmark => return None,
    };

    let coord = match event.resource {
        kiln_fleet_core::watch::WatchResourceKind::Claim => {
            build_claim_coordination(event, payload.as_ref())?
        }
        kiln_fleet_core::watch::WatchResourceKind::Swarm => {
            let summary = payload_str(payload.as_ref(), "summary")
                .or_else(|| payload_str(payload.as_ref(), "state"))
                .unwrap_or(verb_str);
            super::records::CoordinationEvent::Swarm {
                swarm_id: event.key.clone(),
                phase: verb_str.to_owned(),
                summary: summary.to_owned(),
                members: Vec::new(),
            }
        }
        kiln_fleet_core::watch::WatchResourceKind::Decision => {
            let attempt = payload_str(payload.as_ref(), "attempt_id").unwrap_or("unknown");
            let question = payload_str(payload.as_ref(), "question")
                .or_else(|| payload_str(payload.as_ref(), "summary"))
                .unwrap_or("operator decision requested");
            super::records::CoordinationEvent::Decision {
                decision_id: event.key.clone(),
                attempt_id: attempt.to_owned(),
                summary: format!("decision {verb_str} (rv={})", event.rv),
                question: question.to_owned(),
            }
        }
        kiln_fleet_core::watch::WatchResourceKind::Machine
        | kiln_fleet_core::watch::WatchResourceKind::MachineDrift
        | kiln_fleet_core::watch::WatchResourceKind::MachineScheduling
        | kiln_fleet_core::watch::WatchResourceKind::DisruptionBudget
        | kiln_fleet_core::watch::WatchResourceKind::Finalizer
        | kiln_fleet_core::watch::WatchResourceKind::Work
        | kiln_fleet_core::watch::WatchResourceKind::Attempt => {
            let resource_label = watch_resource_label(event.resource);
            let detail = event
                .payload_json
                .as_deref()
                .map(super::sanitize::scrub_secrets);
            super::records::CoordinationEvent::Announce {
                phase: format!("{resource_label}.{verb_str}"),
                summary: format!(
                    "{resource_label} `{}` {verb_str} (rv={})",
                    event.key, event.rv
                ),
                actor: "kiln-fleet".to_owned(),
                detail,
            }
        }
        kiln_fleet_core::watch::WatchResourceKind::Bookmark => return None,
    };

    Some(super::dispatch::route_coordination_event(&coord, config))
}

fn build_claim_coordination(
    event: &kiln_fleet_core::watch::WatchEvent,
    payload: Option<&serde_json::Value>,
) -> Option<super::records::CoordinationEvent> {
    let target = payload_str(payload, "target")
        .or_else(|| payload_str(payload, "scope"))
        .unwrap_or(&event.key);
    let path = payload_str(payload, "path").unwrap_or(".");
    let holder = payload_str(payload, "holder")
        .or_else(|| payload_str(payload, "session"))
        .unwrap_or("unknown");
    let fence = payload_u64(payload, "fence").unwrap_or(event.rv);
    match event.kind {
        kiln_fleet_core::watch::WatchEventKind::Added => {
            Some(super::records::CoordinationEvent::Claim {
                claim_id: event.key.clone(),
                fence,
                target: target.to_owned(),
                path: path.to_owned(),
                holder: holder.to_owned(),
                host: payload_str(payload, "host").map(str::to_owned),
                purpose: payload_str(payload, "purpose")
                    .unwrap_or("fleet claim")
                    .to_owned(),
                eta_rfc3339: payload_str(payload, "eta").unwrap_or("active").to_owned(),
            })
        }
        kiln_fleet_core::watch::WatchEventKind::Modified => {
            Some(super::records::CoordinationEvent::Renew {
                claim_id: event.key.clone(),
                fence,
                target: target.to_owned(),
                path: path.to_owned(),
                holder: holder.to_owned(),
                eta_rfc3339: payload_str(payload, "eta").unwrap_or("renewed").to_owned(),
            })
        }
        kiln_fleet_core::watch::WatchEventKind::Deleted => {
            Some(super::records::CoordinationEvent::Release {
                claim_id: event.key.clone(),
                fence,
                target: target.to_owned(),
                path: path.to_owned(),
                holder: holder.to_owned(),
                note: payload_str(payload, "note").map(str::to_owned),
            })
        }
        kiln_fleet_core::watch::WatchEventKind::Bookmark => None,
    }
}

const fn watch_resource_label(resource: kiln_fleet_core::watch::WatchResourceKind) -> &'static str {
    match resource {
        kiln_fleet_core::watch::WatchResourceKind::Claim => "claim",
        kiln_fleet_core::watch::WatchResourceKind::Machine => "machine",
        kiln_fleet_core::watch::WatchResourceKind::MachineDrift => "machine_drift",
        kiln_fleet_core::watch::WatchResourceKind::MachineScheduling => "machine_scheduling",
        kiln_fleet_core::watch::WatchResourceKind::DisruptionBudget => "disruption_budget",
        kiln_fleet_core::watch::WatchResourceKind::Finalizer => "finalizer",
        kiln_fleet_core::watch::WatchResourceKind::Work => "work",
        kiln_fleet_core::watch::WatchResourceKind::Attempt => "attempt",
        kiln_fleet_core::watch::WatchResourceKind::Decision => "decision",
        kiln_fleet_core::watch::WatchResourceKind::Swarm => "swarm",
        kiln_fleet_core::watch::WatchResourceKind::Bookmark => "bookmark",
    }
}

fn payload_str<'a>(payload: Option<&'a serde_json::Value>, field: &str) -> Option<&'a str> {
    payload
        .and_then(|v| v.get(field))
        .and_then(serde_json::Value::as_str)
}

fn payload_u64(payload: Option<&serde_json::Value>, field: &str) -> Option<u64> {
    payload
        .and_then(|v| v.get(field))
        .and_then(serde_json::Value::as_u64)
}
