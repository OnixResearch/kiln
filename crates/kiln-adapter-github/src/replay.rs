use std::path::Path;

pub use kiln_ci_core::forge_adapter::{
    ReplayReservation as Reservation, ReplayStoreLimits as StoreLimits,
};
use kiln_forge_shell::replay_store::{ForgeReplayStore, ReplayStoreSchema};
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

#[derive(Debug)]
pub struct SqliteStore(ForgeReplayStore<RunRecord>);

impl SqliteStore {
    pub(crate) fn into_inner(self) -> ForgeReplayStore<RunRecord> {
        self.0
    }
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
