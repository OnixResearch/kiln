use crate::events::VerifiedEvent;
use crate::profile::DATABASE_BUSY_TIMEOUT_MS;
use crate::service::RunRecord;

// r[impl kiln.github.replay]
// r[impl kiln.github.shell]
kiln_forge_shell::define_forge_replay_store!(
    prefix: "github",
    display_name: "GitHub",
    database_schema: "kiln.github-replay.v1",
    busy_timeout_ms: DATABASE_BUSY_TIMEOUT_MS,
    verified_event: VerifiedEvent,
    run_record: RunRecord,
);
