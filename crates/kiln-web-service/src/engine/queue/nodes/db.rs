use rusqlite::OptionalExtension;

const BUSY_TIMEOUT_MS: u64 = 500;

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub(super) is_online: bool,
    pub(super) observed_slots: usize,
    pub(super) active_slots: usize,
    pub(super) last_seen_at_ms: Option<u64>,
}

impl super::Store {
    pub(super) fn open(
        path: &std::path::Path,
        profile: super::WorkerStatusProfile,
    ) -> Result<Self, String> {
        profile.admit()?;
        let file = crate::engine::model::store::owned_file(path)?;
        let connection =
            rusqlite::Connection::open(path).map_err(|_| "worker status store unavailable")?;
        connection
            .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(|_| "worker status store timeout unavailable")?;
        let version: i64 = connection
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|_| "worker status schema version unavailable")?;
        let tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )
            .map_err(|_| "worker status schema inventory unavailable")?;
        if (version == 0 && tables != 0) || (version != 0 && version != 1) {
            return Err("unknown worker status database cannot be adopted".into());
        }
        connection
            .pragma_update(None, "journal_mode", "DELETE")
            .map_err(|_| "worker status durability unavailable")?;
        connection
            .pragma_update(None, "synchronous", "FULL")
            .map_err(|_| "worker status durability unavailable")?;
        if version == 0 {
            connection
                .execute_batch(
                    "BEGIN IMMEDIATE; CREATE TABLE worker_status (worker_id TEXT PRIMARY KEY NOT NULL, observation BLOB NOT NULL); PRAGMA user_version=1; COMMIT;",
                )
                .map_err(|_| "worker status schema initialization unavailable")?;
        }
        let count: i64 = connection
            .query_row("SELECT COUNT(*) FROM worker_status", [], |r| r.get(0))
            .map_err(|_| "worker status retention inventory unavailable")?;
        if !matches!(usize::try_from(count), Ok(n) if n <= super::spec::MAX_RETAINED_WORKERS) {
            return Err("worker status retained worker bound exceeded".into());
        }
        drop(file);
        Ok(Self {
            profile,
            connection,
        })
    }

    pub(super) fn prior(&self, worker_id: &str) -> Result<Option<super::spec::Retained>, String> {
        let length: Option<i64> = self
            .connection
            .query_row(
                "SELECT length(observation) FROM worker_status WHERE worker_id=?1",
                [worker_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| "worker status retained bound unavailable")?;
        if length.is_some_and(
            |n| !matches!(usize::try_from(n), Ok(len) if len <= super::spec::MAX_HEARTBEAT_BYTES),
        ) {
            return Err("worker status retained bound invalid".into());
        }
        let bytes: Option<Vec<u8>> = self
            .connection
            .query_row(
                "SELECT observation FROM worker_status WHERE worker_id=?1",
                [worker_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| "worker status read unavailable")?;
        bytes
            .map(|b| {
                if b.len() > super::spec::MAX_HEARTBEAT_BYTES {
                    return Err("worker status retained bound invalid".into());
                }
                serde_json::from_slice(&b)
                    .map_err(|_| "worker status retained observation invalid".into())
            })
            .transpose()
    }

    pub(super) fn persist_retained(
        &self,
        record: &super::spec::Retained,
        is_new_worker: bool,
    ) -> Result<bool, String> {
        if is_new_worker {
            let count: i64 = self
                .connection
                .query_row("SELECT COUNT(*) FROM worker_status", [], |r| r.get(0))
                .map_err(|_| "worker status retention count unavailable")?;
            if !matches!(usize::try_from(count), Ok(n) if n < super::spec::MAX_RETAINED_WORKERS) {
                return Ok(false);
            }
        }
        let bytes = serde_json::to_vec(record).map_err(|_| "worker status encoding unavailable")?;
        self.connection
            .execute(
                "INSERT INTO worker_status(worker_id,observation) VALUES(?1,?2) ON CONFLICT(worker_id) DO UPDATE SET observation=excluded.observation",
                rusqlite::params![record.heartbeat.worker_id, bytes],
            )
            .map_err(|_| "worker status retention unavailable")?;
        Ok(true)
    }

    pub(super) fn observe_target(
        &self,
        target_id: &str,
        now_ms: u64,
    ) -> Result<Option<Observation>, String> {
        let bindings: Vec<_> = self
            .profile
            .workers
            .iter()
            .filter(|w| w.target_id == target_id)
            .collect();
        if bindings.is_empty() {
            return Ok(None);
        }
        let mut result = Observation {
            is_online: false,
            observed_slots: 0,
            active_slots: 0,
            last_seen_at_ms: None,
        };
        for binding in bindings {
            let Some(mut prior) = self.prior(&binding.worker_id)? else {
                continue;
            };
            if prior.heartbeat.project_id != binding.project_id
                || prior.heartbeat.target_id != binding.target_id
                || prior.principal != binding.principal
            {
                continue;
            }
            result.last_seen_at_ms = result.last_seen_at_ms.max(Some(prior.received_at_ms));
            prior.heartbeat.ttl_ms = prior.heartbeat.ttl_ms.min(self.profile.maximum_ttl_ms);
            if prior.is_online(now_ms) {
                result.is_online = true;
                result.observed_slots = result
                    .observed_slots
                    .saturating_add(prior.heartbeat.observed_slots.min(binding.maximum_slots));
                result.active_slots = result
                    .active_slots
                    .saturating_add(prior.heartbeat.active_slots);
            }
        }
        Ok(Some(result))
    }
}
