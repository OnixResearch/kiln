use crate::events::VerifiedEvent;
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::service::RunRecord;

// r[impl kiln.gitea.replay]
// r[impl kiln.gitea.shell]
kiln_forge_shell::define_forge_replay_store!(
    prefix: "gitea",
    display_name: "Gitea",
    database_schema: "kiln.gitea-replay.v1",
    busy_timeout_ms: DATABASE_BUSY_TIMEOUT_MS,
    verified_event: VerifiedEvent,
    run_record: RunRecord,
);
