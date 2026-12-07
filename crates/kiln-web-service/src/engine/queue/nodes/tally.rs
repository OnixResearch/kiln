struct ProjectFacts<'a> {
    project: super::view::Project<'a>,
    is_ambiguous: bool,
    latest: Option<&'a crate::engine::model::RunRecord>,
}

struct TargetFacts<'a> {
    projects: Vec<super::view::Project<'a>>,
    is_ambiguous: bool,
    latest: Option<&'a crate::engine::model::RunRecord>,
}

fn latest<'a>(
    current: Option<&'a crate::engine::model::RunRecord>,
    run: &'a crate::engine::model::RunRecord,
) -> Option<&'a crate::engine::model::RunRecord> {
    Some(match current {
        Some(prior) if (prior.ordinal, &prior.id) > (run.ordinal, &run.id) => prior,
        _ => run,
    })
}

fn collect_project_facts<'a>(
    profile: &'a crate::profile::ServiceProfile,
    state: &'a crate::engine::model::DurableState,
) -> Result<std::collections::BTreeMap<&'a str, ProjectFacts<'a>>, String> {
    let mut projects: std::collections::BTreeMap<_, _> = profile
        .projects
        .iter()
        .map(|p| {
            (
                p.id.as_str(),
                ProjectFacts {
                    project: super::view::Project {
                        id: &p.id,
                        label: &p.label,
                        is_enrolled: state.enrolled.contains(&p.id),
                        active_run_ids: Vec::new(),
                        queued: 0,
                    },
                    is_ambiguous: false,
                    latest: None,
                },
            )
        })
        .collect();
    let max_runs = state.runs.len();
    for run in state.runs.values() {
        let facts = projects
            .get_mut(run.project_id.as_str())
            .ok_or("run project missing")?;
        if run.waiting() {
            facts.project.queued = facts.project.queued.saturating_add(1);
            continue;
        }
        let outcome = run.outcome();
        // A cancelled queue-only request is terminal but never executed.
        if run.observation.is_some() || run.error_code.is_some() || !outcome.is_terminal() {
            facts.latest = latest(facts.latest, run);
        }
        // Keep this predicate aligned with queue::dispatch_queued. Unknown
        // executions retain their project slot, even without an observation.
        if !outcome.is_terminal() {
            if facts.project.active_run_ids.len() < max_runs {
                facts.project.active_run_ids.push(&run.id);
            }
            facts.is_ambiguous |= run.phase == "unknown"
                || outcome == kiln_ci_core::domain::Outcome::Unknown
                || run.observation.is_none();
        }
    }
    Ok(projects)
}

fn group_target_facts<'a>(
    profile: &'a crate::profile::ServiceProfile,
    projects: &mut std::collections::BTreeMap<&'a str, ProjectFacts<'a>>,
) -> Result<std::collections::BTreeMap<(&'a str, &'a str, &'a str), TargetFacts<'a>>, String> {
    let mut targets: std::collections::BTreeMap<(&str, &str, &str), TargetFacts<'a>> =
        std::collections::BTreeMap::new();
    let max_projects = profile.projects.len();
    for p in &profile.projects {
        let facts = projects
            .remove(p.id.as_str())
            .ok_or("project facts missing")?;
        let target = targets
            .entry((
                p.workflow.provider_profile_id.as_str(),
                p.workflow
                    .socket_path
                    .to_str()
                    .ok_or("workflow endpoint encoding invalid")?,
                p.workflow.platform.as_str(),
            ))
            .or_insert_with(|| TargetFacts {
                projects: Vec::with_capacity(1),
                is_ambiguous: false,
                latest: None,
            });
        target.is_ambiguous |= facts.is_ambiguous;
        if let Some(run) = facts.latest {
            target.latest = latest(target.latest, run);
        }
        if target.projects.len() < max_projects {
            target.projects.push(facts.project);
        }
    }
    Ok(targets)
}

fn accumulate_capacity(
    projects: &[super::view::Project<'_>],
    summary: &mut super::view::Summary,
) -> super::view::Capacity {
    let mut capacity = super::view::Capacity::zero();
    for p in projects {
        capacity.configured_slots = capacity.configured_slots.saturating_add(1);
        capacity.enrolled_slots = capacity
            .enrolled_slots
            .saturating_add(usize::from(p.is_enrolled));
        capacity.active = capacity.active.saturating_add(p.active_run_ids.len());
        capacity.free_slots = capacity
            .free_slots
            .saturating_add(usize::from(p.is_enrolled && p.active_run_ids.is_empty()));
        capacity.queued = capacity.queued.saturating_add(p.queued);
    }
    summary.capacity.configured_slots = summary
        .capacity
        .configured_slots
        .saturating_add(capacity.configured_slots);
    summary.capacity.enrolled_slots = summary
        .capacity
        .enrolled_slots
        .saturating_add(capacity.enrolled_slots);
    summary.capacity.active = summary.capacity.active.saturating_add(capacity.active);
    summary.capacity.free_slots = summary
        .capacity
        .free_slots
        .saturating_add(capacity.free_slots);
    summary.capacity.queued = summary.capacity.queued.saturating_add(capacity.queued);
    capacity
}

fn build_worker_entry<'a>(
    key: (&'a str, &'a str, &'a str),
    mut facts: TargetFacts<'a>,
    summary: &mut super::view::Summary,
) -> Result<super::view::Worker<'a>, String> {
    let (provider_profile_id, endpoint, platform) = key;
    facts.projects.sort_unstable_by_key(|p| p.id);
    let capacity = accumulate_capacity(&facts.projects, summary);
    let status = if capacity.enrolled_slots == 0 {
        "not_enrolled"
    } else if capacity.free_slots > 0 {
        "slots_available"
    } else if facts.is_ambiguous {
        "unknown"
    } else {
        "busy"
    };
    Ok(super::view::Worker {
        id: crate::profile::worker_target_identity(
            provider_profile_id,
            std::path::Path::new(endpoint),
            platform,
        )?
        .as_str()
        .to_owned(),
        provider_profile_id,
        platform,
        liveness: "unknown",
        status,
        capacity,
        projects: facts.projects,
        latest_run: facts.latest.map(|run| super::view::LatestRun {
            id: &run.id,
            project_id: &run.project_id,
            phase: &run.phase,
            outcome: run.outcome(),
            sequence: run.observation.as_ref().map(|o| o.sequence),
            error_code: run.error_code.as_deref(),
            created_at_ms: run.created_at_ms,
            started_at_ms: run.started_at_ms,
            completed_at_ms: run.completed_at_ms,
        }),
        observed_capacity: None,
    })
}

// r[impl kiln.dashboard.workers.inventory]
// r[impl kiln.dashboard.workers.capacity]
// r[impl kiln.dashboard.workers.inventory.scenario.grouping]
// r[impl kiln.dashboard.workers.capacity.scenario.transitions]
// r[impl kiln.dashboard.workers.capacity.scenario.unknown]
// The admitted profile and durable snapshot are the only inputs. In particular,
// idle project admission slots are not provider heartbeat or placement evidence.
pub(super) fn build_inventory<'a>(
    profile: &'a crate::profile::ServiceProfile,
    state: &'a crate::engine::model::DurableState,
) -> Result<super::view::Inventory<'a>, String> {
    let mut projects = collect_project_facts(profile, state)?;
    let targets = group_target_facts(profile, &mut projects)?;
    let mut workers = Vec::with_capacity(targets.len());
    let mut summary = super::view::Summary {
        targets: targets.len(),
        capacity: super::view::Capacity::zero(),
    };
    for (key, facts) in targets {
        workers.push(build_worker_entry(key, facts, &mut summary)?);
    }
    workers.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    Ok(super::view::Inventory {
        schema: "kiln.web-workers.v1",
        version: state.version,
        is_bounded: true,
        has_storage_failed: false,
        summary,
        workers,
    })
}
