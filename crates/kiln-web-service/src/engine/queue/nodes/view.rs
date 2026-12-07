#[derive(serde::Serialize)]
pub(super) struct Capacity {
    pub(super) configured_slots: usize,
    pub(super) enrolled_slots: usize,
    pub(super) active: usize,
    pub(super) free_slots: usize,
    pub(super) queued: usize,
}

impl Capacity {
    pub(super) fn zero() -> Self {
        Self {
            configured_slots: 0,
            enrolled_slots: 0,
            active: 0,
            free_slots: 0,
            queued: 0,
        }
    }
}

#[derive(serde::Serialize)]
pub(super) struct Project<'a> {
    pub(super) id: &'a str,
    pub(super) label: &'a str,
    #[serde(rename = "enrolled")]
    pub(super) is_enrolled: bool,
    pub(super) active_run_ids: Vec<&'a str>,
    pub(super) queued: usize,
}

#[derive(serde::Serialize)]
pub(super) struct LatestRun<'a> {
    pub(super) id: &'a str,
    pub(super) project_id: &'a str,
    pub(super) phase: &'a str,
    pub(super) outcome: kiln_ci_core::domain::Outcome,
    pub(super) sequence: Option<u64>,
    pub(super) error_code: Option<&'a str>,
    pub(super) created_at_ms: Option<u64>,
    pub(super) started_at_ms: Option<u64>,
    pub(super) completed_at_ms: Option<u64>,
}

#[derive(serde::Serialize)]
pub(super) struct Worker<'a> {
    pub(super) id: String,
    pub(super) provider_profile_id: &'a str,
    pub(super) platform: &'a str,
    pub(super) liveness: &'static str,
    pub(super) status: &'static str,
    pub(super) capacity: Capacity,
    pub(super) projects: Vec<Project<'a>>,
    pub(super) latest_run: Option<LatestRun<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) observed_capacity: Option<ObservedCapacity>,
}

#[derive(serde::Serialize)]
pub(super) struct ObservedCapacity {
    pub(super) observed_slots: usize,
    pub(super) active_slots: usize,
    pub(super) free_slots: usize,
    pub(super) last_seen_at_ms: Option<u64>,
}

#[derive(serde::Serialize)]
pub(super) struct Summary {
    pub(super) targets: usize,
    #[serde(flatten)]
    pub(super) capacity: Capacity,
}

#[derive(serde::Serialize)]
pub(super) struct Inventory<'a> {
    pub(super) schema: &'static str,
    pub(super) version: u64,
    #[serde(rename = "bounded")]
    pub(super) is_bounded: bool,
    #[serde(rename = "storage_failed")]
    pub(super) has_storage_failed: bool,
    pub(super) summary: Summary,
    pub(super) workers: Vec<Worker<'a>>,
}

impl crate::engine::Engine {
    pub(crate) fn workers(&self) -> Result<crate::engine::ApiResponse, String> {
        let mut inventory = super::tally::build_inventory(&self.profile, &self.state)?;
        if let Some(store) = &self.worker_status {
            let now = crate::engine::host_time_ms()?;
            for worker in &mut inventory.workers {
                let Some(observation) = store.observe_target(&worker.id, now)? else {
                    continue;
                };
                worker.liveness = if observation.is_online {
                    "online"
                } else {
                    "offline"
                };
                let free_slots = observation
                    .observed_slots
                    .saturating_sub(observation.active_slots);
                if !observation.is_online {
                    worker.status = "offline";
                } else if free_slots == 0 {
                    worker.status = "busy";
                }
                worker.observed_capacity = Some(ObservedCapacity {
                    observed_slots: observation.observed_slots,
                    active_slots: observation.active_slots,
                    free_slots,
                    last_seen_at_ms: observation.last_seen_at_ms,
                });
            }
        }
        crate::engine::api::json_response(200, inventory)
    }
}
