use std::path::Path;

use kiln_ci_core::forge_adapter::RunPhase;
pub use kiln_ci_core::forge_adapter::{
    ReplayReservation as Reservation, ReplayStoreLimits as StoreLimits,
};
use kiln_forge_shell::export_store::{ExportableRun, ExportableRunRecord};
use kiln_forge_shell::replay_store::{ForgeReplayStore, ReplayRunRecord, ReplayStoreSchema};
use kiln_provider_api::PortResult;
use kiln_types::ContentId;

use crate::events::VerifiedEvent;
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::service::RunRecord;

pub(crate) const REPLAY_SCHEMA: ReplayStoreSchema = kiln_forge_shell::replay_store_schema!(
    prefix: "github",
    display_name: "GitHub",
    database_schema: "kiln.github-replay.v1",
    busy_timeout_ms: DATABASE_BUSY_TIMEOUT_MS,
);

impl ReplayRunRecord for RunRecord {
    fn run_identity(&self) -> &ContentId {
        &self.run_identity
    }

    fn immutable_identity(&self) -> &ContentId {
        &self.immutable_identity
    }

    fn profile_identity(&self) -> &ContentId {
        &self.profile_identity
    }

    fn phase(&self) -> RunPhase {
        self.phase
    }

    fn has_work(&self) -> bool {
        RunRecord::has_work(self)
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn set_version(&mut self, version: u64) {
        self.version = version;
    }

    fn restore_state(&mut self) -> PortResult<()> {
        RunRecord::restore_state(self)
    }
}

impl ExportableRunRecord for RunRecord {
    fn into_exportable(self) -> PortResult<ExportableRun> {
        let outcome = self.outcome()?;
        Ok(ExportableRun {
            run_identity: self.run_identity,
            profile_identity: self.profile_identity,
            run_id: self.run_id,
            phase: self.phase,
            outcome,
            declared_source: self.plan.source,
            ci_state: self.ci_state,
            events: self.events,
        })
    }
}

#[derive(Debug)]
pub struct SqliteStore(ForgeReplayStore<RunRecord>);

impl SqliteStore {
    // r[impl kiln.github.replay]
    // r[impl kiln.github.shell]
    pub fn open(path: &Path, profile_identity: ContentId, limits: StoreLimits) -> PortResult<Self> {
        ForgeReplayStore::open(REPLAY_SCHEMA, path, profile_identity, limits).map(Self)
    }

    // r[impl kiln.github.replay]
    pub fn reserve(&mut self, event: &VerifiedEvent, record: RunRecord) -> PortResult<Reservation> {
        self.0
            .reserve(event.delivery_id(), event.body_identity(), record)
    }

    pub fn load(&self, run: &ContentId) -> PortResult<Option<RunRecord>> {
        self.0.load(run)
    }

    pub fn next_work(&self, after: Option<&str>) -> PortResult<Option<RunRecord>> {
        self.0.next_work(after)
    }

    pub fn active_count(&self) -> PortResult<usize> {
        self.0.active_count()
    }

    pub fn save(&mut self, record: &mut RunRecord) -> PortResult<()> {
        self.0.save(record)
    }
}
