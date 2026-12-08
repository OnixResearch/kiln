//! Thin imperative persistence shell for [`super::model::FleetControls`].

mod atomic;

pub use self::atomic::publish_controls_bytes;

/// Thin imperative persistence shell for [`super::model::FleetControls`].
#[derive(Debug)]
pub struct ControlStore {
    path: std::path::PathBuf,
    state: std::sync::Mutex<super::model::FleetControls>,
}

impl ControlStore {
    /// Load persisted controls from `<database>.controls.json` when present.
    ///
    /// # Errors
    /// Returns a diagnostic if an existing controls file is unreadable or
    /// malformed.
    pub fn load(database: &std::path::Path) -> Result<Self, String> {
        let path = std::path::PathBuf::from(format!("{}.controls.json", database.display()));
        let controls = if path.exists() {
            let bytes = crate::config::read_bounded(&path, super::model::MAX_CONTROLS_BYTES)?;
            let parsed: super::model::FleetControls = serde_json::from_slice(&bytes)
                .map_err(|error| format!("fleet controls file is malformed: {error}"))?;
            if parsed.schema != super::model::CONTROLS_SCHEMA {
                return Err(format!(
                    "fleet controls schema must be {}",
                    super::model::CONTROLS_SCHEMA
                ));
            }
            parsed
        } else {
            super::model::FleetControls::default()
        };
        Ok(Self {
            path,
            state: std::sync::Mutex::new(controls),
        })
    }

    /// Return a cloned snapshot of current operator controls.
    #[must_use]
    pub fn snapshot(&self) -> super::model::FleetControls {
        self.state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Atomically publish `controls` to disk via `durable-file-publication`.
    ///
    /// # Errors
    /// Returns a diagnostic if encoding fails, the encoded payload exceeds
    /// [`super::model::MAX_CONTROLS_BYTES`], or durable publication fails.
    pub fn persist(&self, controls: &super::model::FleetControls) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(controls)
            .map_err(|error| format!("cannot encode fleet controls: {error}"))?;
        publish_controls_bytes(&self.path, &encoded)
    }

    /// Apply `mutate` to a staged copy of [`super::model::FleetControls`], atomically persist
    /// it to disk, and commit in memory only after the disk write succeeds.
    ///
    /// # Errors
    /// Returns a diagnostic if the mutex is poisoned, serialization/write
    /// fails, or `mutate` returns an error.
    pub fn mutate<F, R>(&self, mutate: F) -> Result<R, String>
    where
        F: FnOnce(&mut super::model::FleetControls) -> Result<R, String>,
    {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "fleet controls state lock is poisoned".to_owned())?;
        let mut next = guard.clone();
        let result = mutate(&mut next)?;
        self.persist(&next)?;
        *guard = next;
        Ok(result)
    }

    /// Encode the current persisted controls as JSON bytes for Raft snapshots.
    ///
    /// # Errors
    /// Returns a diagnostic if locking or serialization fails.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "fleet controls state lock is poisoned".to_owned())?;
        serde_json::to_vec(&*guard)
            .map_err(|error| format!("cannot encode fleet controls snapshot: {error}"))
    }

    /// Atomically replace persisted controls from a verified Raft snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if decoding, schema validation, or persistence fails.
    pub fn restore_snapshot_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        let parsed: super::model::FleetControls = serde_json::from_slice(bytes)
            .map_err(|error| format!("fleet controls snapshot is malformed: {error}"))?;
        if parsed.schema != super::model::CONTROLS_SCHEMA {
            return Err(format!(
                "fleet controls snapshot schema must be {}",
                super::model::CONTROLS_SCHEMA
            ));
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "fleet controls state lock is poisoned".to_owned())?;
        self.persist(&parsed)?;
        *guard = parsed;
        Ok(())
    }
}
