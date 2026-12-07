use super::*;

use rusqlite::{Connection, params};

pub(super) fn reservation_units(
    maximum_ms: u64,
    unit_ms: u64,
    maximum_units: u64,
) -> Result<u64, String> {
    if unit_ms == 0 {
        return Err("zero price duration".into());
    }
    let units = (maximum_ms / unit_ms)
        .checked_add(u64::from(!maximum_ms.is_multiple_of(unit_ms)))
        .ok_or("duration rounding overflow")?;
    if units == 0 || units > maximum_units {
        Err("bounded execution exceeds operator or exact price maximum units".into())
    } else {
        Ok(units)
    }
}
pub(super) fn debug_hold_policy(
    backend: &Backend,
) -> Option<&kiln_microvm::debug_hold::DebugHoldPolicy> {
    match backend {
        Backend::Firecracker { debug_hold, .. } => debug_hold.as_ref(),
        _ => None,
    }
}
/// Hostile trust and approved untrusted pull-request runs are untrusted runs.
pub(super) fn untrusted_run(request: &PipelineRequest) -> bool {
    request.trust != "trusted" || request.untrusted.is_some()
}
// r[impl kiln.untrusted.execution]
/// Untrusted runs dispatch only to declared untrusted-capable microVM runners,
/// checked for every job before any reservation or effect.
pub(super) fn admit_untrusted_runner(
    backend: &Backend,
    untrusted: Option<&kiln_ci_core::untrusted::UntrustedProvenance>,
) -> Result<(), String> {
    let Some(provenance) = untrusted else {
        return Ok(());
    };
    if !provenance.admit() {
        return Err("untrusted run provenance invalid".into());
    }
    match backend {
        Backend::Firecracker {
            untrusted_capable: true,
            ..
        } => Ok(()),
        _ => Err("untrusted run requires an untrusted-capable microVM runner".into()),
    }
}
pub(super) fn admit_untrusted_host(
    backend: &Backend,
    host: &kiln_microvm::host::HostFacts,
) -> Result<(), String> {
    let Backend::Firecracker {
        host_preflight_override,
        ..
    } = backend
    else {
        return Ok(());
    };
    host.admit_untrusted(host_preflight_override.as_deref())
        .map_err(|reason| format!("untrusted host preflight refused: {reason}"))
}

/// Credentials and cache one job may receive.
pub(super) struct JobGrants<'a> {
    /// Workload policy delivering secrets and `KILN_WORKLOAD_TOKEN`.
    pub(super) workload: Option<&'a WorkloadPolicy>,
    /// Cache restore and publication.
    pub(super) cache: bool,
}
// r[impl kiln.untrusted.execution]
/// Untrusted runs, and every retry attempt of one, get no workload policy (so
/// no secret environment and no workload token) and no cache; there is no
/// per-run override. Trusted jobs keep the reviewed workload lookup.
pub(super) fn job_grants<'a>(
    config: &'a Config,
    organization: &str,
    project: &str,
    runner: &str,
    untrusted: bool,
) -> JobGrants<'a> {
    let grants = kiln_ci_core::untrusted::execution_grants(untrusted);
    let policy = config
        .workload
        .iter()
        .find(|p| p.organization == organization && p.project == project && p.runner == runner);
    JobGrants {
        workload: policy.filter(|_| grants.secrets && grants.workload_token),
        cache: grants.cache_restore && grants.cache_publish,
    }
}
// r[impl kiln.hosted.microvm.debug_hold.lifecycle]
/// Credential and trust facts that rule out a debug hold for one job; the
/// same workload policy lookup that later delivers its credentials.
pub(super) fn hold_grants(
    config: &Config,
    organization: &str,
    request: &PipelineRequest,
    runner: &str,
) -> kiln_microvm::debug_hold::Grants {
    let policy = config.workload.iter().find(|p| {
        p.organization == organization && p.project == request.project && p.runner == runner
    });
    kiln_microvm::debug_hold::Grants {
        secrets: policy.is_some_and(|p| !p.secrets.is_empty()),
        workload_token: policy.is_some_and(|p| p.audience.is_some()),
        untrusted: untrusted_run(request),
    }
}
/// Static host and trust facts one job contributes to the placement ledger.
pub(super) fn placement_facts(
    config: &Config,
    organization: &str,
    project: &str,
    job: &crate::pipelines::CompiledJob,
    untrusted: bool,
) -> (String, String, &'static str) {
    // All backends in this executor launch locally. Reviewed pool/host labels
    // cannot turn two local processes into physically separate machines.
    let host = crate::microvm::physical_host_identity();
    let domain = config
        .runners
        .get(&job.runner)
        .and_then(|backend| match backend {
            Backend::Firecracker { trust_domain, .. } => trust_domain.clone(),
            _ => None,
        })
        .unwrap_or_else(|| job.runner.clone());
    let class = if untrusted {
        "untrusted"
    } else if config.workload.iter().any(|policy| {
        policy.organization == organization
            && policy.project == project
            && policy.runner == job.runner
    }) {
        "workload"
    } else {
        "trusted"
    };
    (host, domain, class)
}

pub(super) struct PlacementScope<'a> {
    pub(super) organization: &'a str,
    pub(super) attempt: &'a str,
    pub(super) project: &'a str,
}

/// Reserve this attempt's declared host placements before any financial or
/// process effect. A stale row is ignored unless its attempt is active.
pub(super) fn reserve_placements(
    db: &Connection,
    scope: PlacementScope<'_>,
    plan: &crate::pipelines::CompiledPipeline,
    config: &Config,
    untrusted: bool,
    now_ms: u64,
) -> Result<(), String> {
    let PlacementScope {
        organization,
        attempt,
        project,
    } = scope;
    db.execute(
        "DELETE FROM hosted_microvm_placement WHERE NOT EXISTS(SELECT 1 FROM hosted_execution e WHERE e.org=hosted_microvm_placement.org AND e.attempt=hosted_microvm_placement.attempt AND e.state IN ('reserved','running','unknown'))",
        [],
    )
    .map_err(|e| e.to_string())?;
    for job in &plan.jobs {
        let (host, _, class) = placement_facts(config, organization, project, job, untrusted);
        let opposite = if class == "untrusted" {
            "workload"
        } else if class == "workload" {
            "untrusted"
        } else {
            ""
        };
        if !opposite.is_empty() {
            let conflict: i64 = db
                .query_row(
                    "SELECT count(*) FROM hosted_microvm_placement WHERE host=?1 AND class=?2",
                    params![host, opposite],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if conflict > 0 {
                return Err(
                    "host placement conflict: untrusted and workload-bearing jobs overlap".into(),
                );
            }
        }
    }
    for job in &plan.jobs {
        let (host, domain, class) = placement_facts(config, organization, project, job, untrusted);
        db.execute(
            "INSERT INTO hosted_microvm_placement VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                organization,
                attempt,
                job.id,
                host,
                domain,
                class,
                crate::sqlite_integer(now_ms)?
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn check_capacity(db: &Connection, maximum: u32) -> Result<(), String> {
    let occupied: u32 = db
        .query_row(
            "SELECT count(*) FROM hosted_execution WHERE state IN ('reserved','running','unknown')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    if occupied >= maximum {
        Err("execution capacity exhausted; unknown effects retain slots".into())
    } else {
        Ok(())
    }
}
pub(super) fn environment_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || i > 0 && b.is_ascii_digit())
}
