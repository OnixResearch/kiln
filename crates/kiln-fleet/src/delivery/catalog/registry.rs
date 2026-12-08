//! Thread-safe dynamic project registry backed by `projects-overlay.json`.

/// Thread-safe dynamic project registry backed by `projects-overlay.json`.
#[derive(Debug)]
pub struct ProjectRegistry {
    overlay_path: std::path::PathBuf,
    enrollment_repos: std::collections::BTreeSet<String>,
    cairn_roots: std::collections::BTreeMap<String, std::path::PathBuf>,
    state: std::sync::Mutex<RegistryState>,
}

#[derive(Debug)]
struct RegistryState {
    inventory_checkouts: std::collections::BTreeMap<String, std::path::PathBuf>,
    overlay: super::model::ProjectsOverlay,
    stage_seq: u64,
}

impl ProjectRegistry {
    /// Load the project registry from static configuration + optional on-disk
    /// `inventory.json` + optional `<db parent>/projects-overlay.json`.
    ///
    /// # Errors
    /// Returns a diagnostic if an existing `projects-overlay.json` is unreadable,
    /// a symlink, malformed, or invalid.
    pub fn load(
        config: &crate::config::FleetConfig,
        base_enrollment: &kiln_impl_core::Enrollment,
    ) -> Result<Self, String> {
        let overlay_path = super::model::overlay_path_for(&config.implementer.database);
        let overlay = super::disk::load_overlay_if_present(&overlay_path)?;
        let inventory_checkouts = super::disk::load_coordinator_inventory_checkouts(config);
        Ok(Self {
            overlay_path,
            enrollment_repos: base_enrollment.repositories.clone(),
            cairn_roots: config.cairn_roots.clone(),
            state: std::sync::Mutex::new(RegistryState {
                inventory_checkouts,
                overlay,
                stage_seq: 0,
            }),
        })
    }

    /// Update coordinator checkout paths when `HerdrClient` is attached at runtime.
    pub fn refresh_from_inventory(
        &self,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        coordinator_machine: &str,
    ) {
        let checkouts = super::disk::extract_inventory_checkouts(inventory, coordinator_machine);
        if let Ok(mut guard) = self.state.lock() {
            for (repo, path) in checkouts {
                guard.inventory_checkouts.entry(repo).or_insert(path);
            }
        }
    }

    fn baseline_for(&self, state: &RegistryState) -> super::model::StaticProjectBaseline {
        super::model::StaticProjectBaseline {
            enrollment_repos: self.enrollment_repos.clone(),
            inventory_checkouts: state.inventory_checkouts.clone(),
            cairn_roots: self.cairn_roots.clone(),
        }
    }

    /// Return all active projects sorted by canonical `repository`.
    ///
    /// # Errors
    /// Returns an internal error if the registry mutex is poisoned.
    pub fn list(&self) -> Result<Vec<super::model::ProjectRecord>, super::model::ProjectError> {
        let guard = self.state.lock().map_err(|_| {
            super::model::ProjectError::internal(
                "fleet_projects_lock",
                "project registry lock is poisoned",
            )
        })?;
        let baseline = self.baseline_for(&guard);
        Ok(super::combine::merge_projects(
            &baseline,
            &guard.overlay,
            super::combine::detect_cairn_dir,
        ))
    }

    /// Look up one active project by repository name (case-insensitive).
    ///
    /// # Errors
    /// Returns `Invalid` for a malformed repository name, or `NotFound` when absent.
    pub fn get(
        &self,
        raw_repo: &str,
    ) -> Result<super::model::ProjectRecord, super::model::ProjectError> {
        let canonical = super::model::validate_repo_name(raw_repo)
            .map_err(|msg| super::model::ProjectError::invalid("fleet_project_invalid", msg))?;
        let list = self.list()?;
        list.into_iter()
            .find(|project| project.repository == canonical)
            .ok_or_else(|| {
                super::model::ProjectError::not_found(
                    "fleet_project_unknown",
                    format!("project `{canonical}` is not enrolled"),
                )
            })
    }

    /// Build the effective `Enrollment` merging static `base` with active dynamic
    /// `Dispatchable` projects.
    #[must_use]
    pub fn effective_enrollment(
        &self,
        base: &kiln_impl_core::Enrollment,
    ) -> kiln_impl_core::Enrollment {
        let Ok(guard) = self.state.lock() else {
            return base.clone();
        };
        let baseline = self.baseline_for(&guard);
        let merged = super::combine::merge_projects(
            &baseline,
            &guard.overlay,
            super::combine::detect_cairn_dir,
        );
        super::combine::build_effective_enrollment(base, &guard.overlay, &merged)
    }

    /// Enroll or update a dynamic project and atomically persist `projects-overlay.json`.
    ///
    /// # Errors
    /// Returns `Invalid` when input validation or capacity checks fail, or
    /// `Internal` if persistence fails.
    pub fn enroll(
        &self,
        raw_repo: &str,
        raw_slug: Option<&str>,
        raw_checkout: Option<&std::path::Path>,
        mode: super::model::ProjectMode,
        now_ms: u64,
    ) -> Result<super::model::ProjectRecord, super::model::ProjectError> {
        let repository = super::model::validate_repo_name(raw_repo)
            .map_err(|msg| super::model::ProjectError::invalid("fleet_project_invalid", msg))?;
        let project = super::model::validate_project_slug(raw_slug, &repository)
            .map_err(|msg| super::model::ProjectError::invalid("fleet_project_invalid", msg))?;
        let checkout = super::model::validate_checkout_path(raw_checkout)
            .map_err(|msg| super::model::ProjectError::invalid("fleet_project_invalid", msg))?;

        let mut guard = self.state.lock().map_err(|_| {
            super::model::ProjectError::internal(
                "fleet_projects_lock",
                "project registry lock is poisoned",
            )
        })?;

        let mut next_overlay = guard.overlay.clone();
        next_overlay.removed.remove(&repository);
        next_overlay.entries.insert(
            repository.clone(),
            super::model::DynamicProjectEntry {
                repository: repository.clone(),
                project,
                checkout,
                mode,
                added_at_ms: now_ms,
            },
        );

        let baseline = self.baseline_for(&guard);
        let merged = super::combine::merge_projects(
            &baseline,
            &next_overlay,
            super::combine::detect_cairn_dir,
        );
        if merged.len() > super::model::MAX_ENROLLED_PROJECTS {
            return Err(super::model::ProjectError::invalid(
                "fleet_project_limit",
                format!(
                    "enrolled projects cannot exceed {}",
                    super::model::MAX_ENROLLED_PROJECTS
                ),
            ));
        }

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::disk::persist_overlay_atomic(&self.overlay_path, &next_overlay, seq)
            .map_err(|msg| super::model::ProjectError::internal("fleet_projects_persist", msg))?;
        guard.overlay = next_overlay;

        merged
            .into_iter()
            .find(|item| item.repository == repository)
            .ok_or_else(|| {
                super::model::ProjectError::internal(
                    "fleet_projects_persist",
                    "enrolled project missing after merge",
                )
            })
    }

    /// Mark a project removed in `projects-overlay.json` and persist atomically.
    ///
    /// # Errors
    /// Returns `Invalid` for malformed repo names, `NotFound` when the project is
    /// not active, or `Internal` when persistence fails.
    pub fn remove(&self, raw_repo: &str) -> Result<String, super::model::ProjectError> {
        let repository = super::model::validate_repo_name(raw_repo)
            .map_err(|msg| super::model::ProjectError::invalid("fleet_project_invalid", msg))?;

        let mut guard = self.state.lock().map_err(|_| {
            super::model::ProjectError::internal(
                "fleet_projects_lock",
                "project registry lock is poisoned",
            )
        })?;

        let baseline = self.baseline_for(&guard);
        let current = super::combine::merge_projects(
            &baseline,
            &guard.overlay,
            super::combine::detect_cairn_dir,
        );
        if !current.iter().any(|item| item.repository == repository) {
            return Err(super::model::ProjectError::not_found(
                "fleet_project_unknown",
                format!("project `{repository}` is not active"),
            ));
        }

        let mut next_overlay = guard.overlay.clone();
        next_overlay.entries.remove(&repository);
        next_overlay.removed.insert(repository.clone());

        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::disk::persist_overlay_atomic(&self.overlay_path, &next_overlay, seq)
            .map_err(|msg| super::model::ProjectError::internal("fleet_projects_persist", msg))?;
        guard.overlay = next_overlay;

        Ok(repository)
    }

    /// Serialize the current dynamic projects overlay for Raft snapshots.
    ///
    /// # Errors
    /// Returns a diagnostic if locking or encoding fails.
    pub fn snapshot_overlay_bytes(&self) -> Result<Vec<u8>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "project registry lock is poisoned".to_owned())?;
        serde_json::to_vec(&guard.overlay)
            .map_err(|err| format!("cannot encode projects overlay snapshot: {err}"))
    }

    /// Atomically replace the dynamic projects overlay from a verified Raft snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if decoding, validation, or persistence fails.
    pub fn restore_overlay_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        let overlay: super::model::ProjectsOverlay = serde_json::from_slice(bytes)
            .map_err(|err| format!("projects overlay snapshot is malformed: {err}"))?;
        if overlay.schema != super::model::PROJECTS_OVERLAY_SCHEMA {
            return Err(format!(
                "projects overlay snapshot schema must be {}",
                super::model::PROJECTS_OVERLAY_SCHEMA
            ));
        }
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "project registry lock is poisoned".to_owned())?;
        let seq = guard.stage_seq.saturating_add(1);
        guard.stage_seq = seq;
        super::disk::persist_overlay_atomic(&self.overlay_path, &overlay, seq)?;
        guard.overlay = overlay;
        Ok(())
    }
}
