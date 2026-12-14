//! Thin imperative store-local GC root manager for terminal Nix attribute roots.
//!
//! Pure ordering, CAS transitions, and reconciliation planning live in
//! `kiln_ci_core::nix_ci::roots`; this shell owns only store symlink I/O,
//! SQLite pointer persistence, and restart reconciliation execution.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use kiln_ci_core::nix_ci::{
    KILN_ROOT_LINK_PREFIX, NIX_STORE_PREFIX, ReconcileRootEntry, ReconciliationPlan,
    RetainedArtifactSet, RetentionKey, RetentionRegistry, RetentionSlot, RootLinkEntry,
    RootSwapBeginOutcome, RootSwapCommitOutcome, RootSwapTransaction, RunGeneration,
    begin_root_swap, commit_root_swap, complete_root_release, plan_root_reconciliation,
    verify_root_swap,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const BUSY_TIMEOUT_MS: u64 = 10_000;

const RETENTION_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS nix_gc_retention_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    payload_json TEXT NOT NULL
);";

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn diagnostic(error: kiln_types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

/// Port to the owning Nix store's GC-root symlink directory.
pub trait GcRootStorePort {
    /// Install (or atomically update) a GC root symlink `link_name -> target_store_path`.
    ///
    /// # Errors
    /// Returns a diagnostic string when symlink creation fails or the link name is invalid.
    fn install_root(&mut self, link_name: &str, target_store_path: &str) -> Result<(), String>;

    /// Verify that `link_name` exists, points to `expected_target`, and that the
    /// referenced store object currently exists in the owning store.
    ///
    /// # Errors
    /// Returns a diagnostic string on I/O failure.
    fn verify_root(&self, link_name: &str, expected_target: &str) -> Result<bool, String>;

    /// Remove a superseded or orphaned GC root symlink (idempotent if already absent).
    ///
    /// # Errors
    /// Returns a diagnostic string on I/O failure.
    fn unlink_root(&mut self, link_name: &str) -> Result<(), String>;

    /// List all Kiln-managed GC roots currently present in the store together with
    /// their target store path and whether the target object still exists.
    ///
    /// # Errors
    /// Returns a diagnostic string on I/O failure.
    fn list_roots(&self) -> Result<Vec<ReconcileRootEntry>, String>;
}

/// Port for durable atomic CAS persistence of [`RetentionRegistry`].
pub trait RetentionPointerStorePort {
    /// Load the latest committed [`RetentionRegistry`].
    ///
    /// # Errors
    /// Returns a diagnostic string on storage or decoding failure.
    fn load_registry(&self) -> Result<RetentionRegistry, String>;

    /// Atomically load the latest committed registry, run pure [`commit_root_swap`],
    /// persist the updated registry on commit, and return the outcome.
    ///
    /// # Errors
    /// Returns a diagnostic string on storage failure or invalid phase transition.
    fn cas_commit(
        &mut self,
        tx: RootSwapTransaction,
    ) -> Result<
        (
            RetentionRegistry,
            RootSwapTransaction,
            RootSwapCommitOutcome,
        ),
        String,
    >;
}

/// SQLite-backed durable pointer store using immediate transactions for CAS ordering.
pub struct SqliteRetentionPointerStore {
    connection: Connection,
}

impl std::fmt::Debug for SqliteRetentionPointerStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SqliteRetentionPointerStore")
            .finish_non_exhaustive()
    }
}

impl SqliteRetentionPointerStore {
    /// Open or initialize a SQLite retention pointer ledger at `path`.
    ///
    /// # Errors
    /// Returns a diagnostic string if SQLite cannot open or initialize the schema.
    pub fn open(path: &Path) -> Result<Self, String> {
        let connection =
            crate::ledger_access::open_sqlite_with_schema(path, BUSY_TIMEOUT_MS, RETENTION_SCHEMA)?;
        Ok(Self { connection })
    }

    fn read_registry(connection: &Connection) -> Result<RetentionRegistry, String> {
        let raw: Option<String> = connection
            .query_row(
                "SELECT payload_json FROM nix_gc_retention_state WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(text)?;
        match raw {
            Some(json) => serde_json::from_str(&json).map_err(text),
            None => Ok(RetentionRegistry::default()),
        }
    }
}

impl RetentionPointerStorePort for SqliteRetentionPointerStore {
    fn load_registry(&self) -> Result<RetentionRegistry, String> {
        Self::read_registry(&self.connection)
    }

    fn cas_commit(
        &mut self,
        tx: RootSwapTransaction,
    ) -> Result<
        (
            RetentionRegistry,
            RootSwapTransaction,
            RootSwapCommitOutcome,
        ),
        String,
    > {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(text)?;
        let current = Self::read_registry(&transaction)?;
        let (next, updated_tx, outcome) = commit_root_swap(&current, tx).map_err(diagnostic)?;
        if matches!(outcome, RootSwapCommitOutcome::Committed { .. }) {
            let encoded = serde_json::to_string(&next).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO nix_gc_retention_state (id, payload_json) VALUES (1, ?1)
                     ON CONFLICT(id) DO UPDATE SET payload_json = excluded.payload_json",
                    params![encoded],
                )
                .map_err(text)?;
        }
        transaction.commit().map_err(text)?;
        Ok((next, updated_tx, outcome))
    }
}

/// Deterministic in-memory pointer store for unit tests and simulations.
#[derive(Clone, Debug, Default)]
pub struct InMemoryRetentionPointerStore {
    registry: RetentionRegistry,
}

impl InMemoryRetentionPointerStore {
    /// Create a pointer store initialized from `registry`.
    #[must_use]
    pub fn from_registry(registry: RetentionRegistry) -> Self {
        Self { registry }
    }
}

impl RetentionPointerStorePort for InMemoryRetentionPointerStore {
    fn load_registry(&self) -> Result<RetentionRegistry, String> {
        Ok(self.registry.clone())
    }

    fn cas_commit(
        &mut self,
        tx: RootSwapTransaction,
    ) -> Result<
        (
            RetentionRegistry,
            RootSwapTransaction,
            RootSwapCommitOutcome,
        ),
        String,
    > {
        let (next, updated_tx, outcome) =
            commit_root_swap(&self.registry, tx).map_err(diagnostic)?;
        if matches!(outcome, RootSwapCommitOutcome::Committed { .. }) {
            self.registry = next.clone();
        }
        Ok((next, updated_tx, outcome))
    }
}

/// Filesystem-backed store-local GC root adapter operating inside `roots_dir`.
///
/// In production, `store_root_override` is `None` and store targets are checked
/// directly under `/nix/store/`. In tempdir tests, setting `store_root_override`
/// maps `/nix/store/<entry>` onto `<store_root_override>/<entry>` so real
/// symlinks and simulated garbage collection run safely without root privileges.
#[derive(Clone, Debug)]
pub struct FsGcRootStore {
    roots_dir: PathBuf,
    store_root_override: Option<PathBuf>,
}

impl FsGcRootStore {
    /// Construct a filesystem GC root store backed by `roots_dir`.
    ///
    /// # Errors
    /// Returns an error if `roots_dir` cannot be created.
    pub fn new(roots_dir: PathBuf, store_root_override: Option<PathBuf>) -> Result<Self, String> {
        std::fs::create_dir_all(&roots_dir).map_err(text)?;
        if let Some(store_root) = &store_root_override {
            std::fs::create_dir_all(store_root).map_err(text)?;
        }
        Ok(Self {
            roots_dir,
            store_root_override,
        })
    }

    fn validate_link_name(link_name: &str) -> Result<(), String> {
        if link_name.is_empty()
            || link_name.contains('/')
            || link_name.contains('\\')
            || link_name.contains("..")
            || !link_name.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(format!("invalid GC root symlink name `{link_name}`"));
        }
        Ok(())
    }

    fn resolve_target_on_disk(&self, store_path: &str) -> PathBuf {
        if let Some(override_root) = &self.store_root_override
            && let Some(entry) = store_path.strip_prefix(NIX_STORE_PREFIX)
        {
            return override_root.join(entry);
        }
        PathBuf::from(store_path)
    }

    fn logical_store_path(&self, symlink_target: &Path) -> String {
        if let Some(override_root) = &self.store_root_override
            && let Ok(rel) = symlink_target.strip_prefix(override_root)
        {
            return format!("{NIX_STORE_PREFIX}{}", rel.display());
        }
        symlink_target.to_string_lossy().into_owned()
    }
}

impl GcRootStorePort for FsGcRootStore {
    fn install_root(&mut self, link_name: &str, target_store_path: &str) -> Result<(), String> {
        Self::validate_link_name(link_name)?;
        let destination = self.roots_dir.join(link_name);
        let staging = self.roots_dir.join(format!(".tmp-{link_name}"));
        let target_path = self.resolve_target_on_disk(target_store_path);
        if staging.symlink_metadata().is_ok() {
            std::fs::remove_file(&staging).map_err(text)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target_path, &staging).map_err(text)?;
        #[cfg(not(unix))]
        return Err("FsGcRootStore requires unix symlink support".to_string());
        std::fs::rename(&staging, &destination).map_err(text)?;
        Ok(())
    }

    fn verify_root(&self, link_name: &str, expected_target: &str) -> Result<bool, String> {
        Self::validate_link_name(link_name)?;
        let path = self.roots_dir.join(link_name);
        let Ok(raw_target) = std::fs::read_link(&path) else {
            return Ok(false);
        };
        let logical = self.logical_store_path(&raw_target);
        if logical != expected_target {
            return Ok(false);
        }
        let disk_target = self.resolve_target_on_disk(expected_target);
        Ok(disk_target.exists())
    }

    fn unlink_root(&mut self, link_name: &str) -> Result<(), String> {
        Self::validate_link_name(link_name)?;
        let path = self.roots_dir.join(link_name);
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(text(error)),
        }
    }

    fn list_roots(&self) -> Result<Vec<ReconcileRootEntry>, String> {
        let mut entries = Vec::new();
        for dir_entry in std::fs::read_dir(&self.roots_dir).map_err(text)? {
            let dir_entry = dir_entry.map_err(text)?;
            let name = dir_entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(KILN_ROOT_LINK_PREFIX) {
                continue;
            }
            let raw_target = std::fs::read_link(dir_entry.path()).map_err(text)?;
            let logical = self.logical_store_path(&raw_target);
            let exists = self.resolve_target_on_disk(&logical).exists();
            entries.push(ReconcileRootEntry {
                link_name: name,
                target_store_path: logical,
                target_exists: exists,
            });
        }
        entries.sort_by(|left, right| left.link_name.cmp(&right.link_name));
        Ok(entries)
    }
}

/// Deterministic in-memory Nix store + GC root simulator for testing concurrent
/// `nix-collect-garbage` and crash-recovery interleavings.
#[derive(Clone, Debug, Default)]
pub struct InMemoryGcRootStore {
    store_objects: BTreeSet<String>,
    roots: BTreeMap<String, String>,
}

impl InMemoryGcRootStore {
    /// Insert a live store object into the simulated Nix store.
    pub fn seed_store_object(&mut self, store_path: impl Into<String>) {
        self.store_objects.insert(store_path.into());
    }

    /// Check whether `store_path` is currently alive in the simulated Nix store.
    #[must_use]
    pub fn has_store_object(&self, store_path: &str) -> bool {
        self.store_objects.contains(store_path)
    }

    /// Check whether a root symlink `link_name` is currently installed.
    #[must_use]
    pub fn has_root(&self, link_name: &str) -> bool {
        self.roots.contains_key(link_name)
    }

    /// Simulate `nix-collect-garbage`: delete EVERY store object that is not
    /// currently referenced by at least one installed root symlink. Returns the
    /// collected store paths.
    pub fn run_collect_garbage(&mut self) -> Vec<String> {
        let pinned: BTreeSet<&str> = self.roots.values().map(String::as_str).collect();
        let unpinned: Vec<String> = self
            .store_objects
            .iter()
            .filter(|path| !pinned.contains(path.as_str()))
            .cloned()
            .collect();
        for path in &unpinned {
            self.store_objects.remove(path);
        }
        unpinned
    }
}

impl GcRootStorePort for InMemoryGcRootStore {
    fn install_root(&mut self, link_name: &str, target_store_path: &str) -> Result<(), String> {
        self.roots
            .insert(link_name.to_string(), target_store_path.to_string());
        Ok(())
    }

    fn verify_root(&self, link_name: &str, expected_target: &str) -> Result<bool, String> {
        Ok(
            self.roots.get(link_name).map(String::as_str) == Some(expected_target)
                && self.store_objects.contains(expected_target),
        )
    }

    fn unlink_root(&mut self, link_name: &str) -> Result<(), String> {
        self.roots.remove(link_name);
        Ok(())
    }

    fn list_roots(&self) -> Result<Vec<ReconcileRootEntry>, String> {
        Ok(self
            .roots
            .iter()
            .filter(|(name, _)| name.starts_with(KILN_ROOT_LINK_PREFIX))
            .map(|(link_name, target_store_path)| ReconcileRootEntry {
                link_name: link_name.clone(),
                target_store_path: target_store_path.clone(),
                target_exists: self.store_objects.contains(target_store_path),
            })
            .collect())
    }
}

/// High-level outcome of applying one terminal attribute retention update.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RetentionApplyOutcome {
    /// Pointer CAS committed and all superseded roots were released.
    Committed {
        generation: RunGeneration,
        installed_links: Vec<RootLinkEntry>,
        released_links: Vec<String>,
    },
    /// Older or equal generation rejected before installation; temporary handoff roots cleaned up.
    IgnoredStale {
        current_generation: RunGeneration,
        attempted_generation: RunGeneration,
        cleaned_handoff_links: Vec<String>,
    },
    /// A newer generation won the CAS race while installing; losing candidate roots cleaned up.
    SupersededDuringSwap {
        winning_generation: RunGeneration,
        cleaned_candidate_links: Vec<String>,
    },
}

/// Outcome of running restart reconciliation over persisted pointers and store roots.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReconciliationOutcome {
    pub plan: ReconciliationPlan,
    pub unlinked_orphans: Vec<String>,
}

/// Imperative coordinator shell driving the pure install-verify-commit-release
/// protocol over [`GcRootStorePort`] and [`RetentionPointerStorePort`].
#[derive(Debug)]
pub struct GcRootManager<S, P> {
    store: S,
    pointers: P,
}

impl<S: GcRootStorePort, P: RetentionPointerStorePort> GcRootManager<S, P> {
    /// Construct a GC root manager over a store adapter and pointer ledger.
    #[must_use]
    pub fn new(store: S, pointers: P) -> Self {
        Self { store, pointers }
    }

    /// Borrow the underlying store adapter.
    #[must_use]
    pub fn store(&self) -> &S {
        &self.store
    }

    /// Mutably borrow the underlying store adapter (for test GC / fault injection).
    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    /// Load the current committed [`RetentionRegistry`].
    ///
    /// # Errors
    /// Returns a diagnostic string on pointer storage failure.
    pub fn registry(&self) -> Result<RetentionRegistry, String> {
        self.pointers.load_registry()
    }

    /// Step 1 & 2 (install + verify) exposed explicitly so callers and crash/GC tests
    /// can observe the intermediate verified state before pointer CAS commit.
    ///
    /// # Errors
    /// Returns a diagnostic string if installation or verification fails (cleaning up
    /// any partially installed candidate links before returning).
    pub fn prepare_and_install(
        &mut self,
        key: RetentionKey,
        slot: RetentionSlot,
        generation: RunGeneration,
        artifacts: RetainedArtifactSet,
    ) -> Result<Option<RootSwapTransaction>, String> {
        let current = self.pointers.load_registry()?;
        let begin =
            begin_root_swap(&current, key, slot, generation, artifacts).map_err(diagnostic)?;
        let tx = match begin {
            RootSwapBeginOutcome::InstallPending(tx) => *tx,
            RootSwapBeginOutcome::RejectedStaleGeneration { .. } => return Ok(None),
        };

        let mut installed: Vec<String> = Vec::with_capacity(tx.planned_links.len());
        for link in &tx.planned_links {
            if let Err(error) = self
                .store
                .install_root(&link.link_name, &link.target_store_path)
            {
                for prior in &installed {
                    let _ = self.store.unlink_root(prior);
                }
                return Err(error);
            }
            installed.push(link.link_name.clone());
        }

        let mut verified = Vec::with_capacity(tx.planned_links.len());
        for link in &tx.planned_links {
            if self
                .store
                .verify_root(&link.link_name, &link.target_store_path)?
            {
                verified.push(link.clone());
            }
        }

        match verify_root_swap(tx, &verified) {
            Ok(verified_tx) => Ok(Some(verified_tx)),
            Err(error) => {
                for name in &installed {
                    let _ = self.store.unlink_root(name);
                }
                Err(diagnostic(error))
            }
        }
    }

    /// Step 3 (atomic pointer CAS commit) exposed explicitly for crash-recovery tests.
    ///
    /// # Errors
    /// Returns a diagnostic string on storage or protocol phase error.
    pub fn commit_verified(
        &mut self,
        verified_tx: RootSwapTransaction,
    ) -> Result<(RootSwapTransaction, RootSwapCommitOutcome), String> {
        let (_, updated_tx, outcome) = self.pointers.cas_commit(verified_tx)?;
        Ok((updated_tx, outcome))
    }

    /// Step 4 (release superseded roots after pointer CAS commit).
    ///
    /// # Errors
    /// Returns a diagnostic string if unlinking fails or phase invariants are violated.
    pub fn release_superseded(
        &mut self,
        committed_tx: RootSwapTransaction,
        superseded_links: &[String],
    ) -> Result<RootSwapTransaction, String> {
        let mut unlinked = BTreeSet::new();
        for link in superseded_links {
            self.store.unlink_root(link)?;
            unlinked.insert(link.clone());
        }
        complete_root_release(committed_tx, &unlinked).map_err(diagnostic)
    }

    /// Execute the full crash-safe install-verify-commit-release protocol for one
    /// terminal attribute outcome, cleaning up any `temporary_handoff_links` once
    /// the permanent roots are safely committed (or immediately if stale).
    ///
    /// # Errors
    /// Returns a diagnostic string if installation, store verification, CAS commit,
    /// or cleanup fails.
    pub fn retain_terminal_artifacts(
        &mut self,
        key: RetentionKey,
        slot: RetentionSlot,
        generation: RunGeneration,
        artifacts: RetainedArtifactSet,
        temporary_handoff_links: &[String],
    ) -> Result<RetentionApplyOutcome, String> {
        let current = self.pointers.load_registry()?;
        let begin = begin_root_swap(&current, key.clone(), slot, generation, artifacts.clone())
            .map_err(diagnostic)?;

        if let RootSwapBeginOutcome::RejectedStaleGeneration {
            current_generation,
            attempted_generation,
        } = begin
        {
            let mut cleaned = Vec::with_capacity(temporary_handoff_links.len());
            for link in temporary_handoff_links {
                self.store.unlink_root(link)?;
                cleaned.push(link.clone());
            }
            return Ok(RetentionApplyOutcome::IgnoredStale {
                current_generation,
                attempted_generation,
                cleaned_handoff_links: cleaned,
            });
        }

        let Some(verified_tx) = self.prepare_and_install(key, slot, generation, artifacts)? else {
            let mut cleaned = Vec::with_capacity(temporary_handoff_links.len());
            for link in temporary_handoff_links {
                self.store.unlink_root(link)?;
                cleaned.push(link.clone());
            }
            let latest = self.pointers.load_registry()?;
            let current_generation = latest
                .entries
                .values()
                .filter_map(|state| state.get(slot).map(|ptr| ptr.generation))
                .max()
                .unwrap_or(generation);
            return Ok(RetentionApplyOutcome::IgnoredStale {
                current_generation,
                attempted_generation: generation,
                cleaned_handoff_links: cleaned,
            });
        };

        let installed_links = verified_tx.planned_links.clone();
        let (committed_tx, outcome) = self.commit_verified(verified_tx)?;

        match outcome {
            RootSwapCommitOutcome::SupersededByNewer {
                winning_generation,
                cleanup_candidate_links,
            } => {
                for link in &cleanup_candidate_links {
                    self.store.unlink_root(link)?;
                }
                for link in temporary_handoff_links {
                    self.store.unlink_root(link)?;
                }
                Ok(RetentionApplyOutcome::SupersededDuringSwap {
                    winning_generation,
                    cleaned_candidate_links: cleanup_candidate_links,
                })
            }
            RootSwapCommitOutcome::Committed {
                release_superseded_links,
            } => {
                let _done = self.release_superseded(committed_tx, &release_superseded_links)?;
                for link in temporary_handoff_links {
                    self.store.unlink_root(link)?;
                }
                Ok(RetentionApplyOutcome::Committed {
                    generation,
                    installed_links,
                    released_links: release_superseded_links,
                })
            }
        }
    }

    /// Reconcile orphaned or half-swapped GC roots on coordinator/worker restart.
    ///
    /// Keeps all intact committed `LastGreen`/`LastFailed` roots, unlinks all
    /// orphaned candidate or un-released superseded roots, and reports any broken
    /// committed roots explicitly.
    ///
    /// # Errors
    /// Returns a diagnostic string if listing or unlinking store roots fails.
    pub fn reconcile_on_restart(&mut self) -> Result<ReconciliationOutcome, String> {
        let registry = self.pointers.load_registry()?;
        let observed = self.store.list_roots()?;
        let plan = plan_root_reconciliation(&registry, &observed);
        let mut unlinked_orphans = Vec::with_capacity(plan.unlink_orphans.len());
        for orphan in &plan.unlink_orphans {
            self.store.unlink_root(orphan)?;
            unlinked_orphans.push(orphan.clone());
        }
        Ok(ReconciliationOutcome {
            plan,
            unlinked_orphans,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> RetentionKey {
        RetentionKey {
            repository: "OnixResearch/kiln".to_string(),
            ref_scope: "refs/heads/main".to_string(),
            attr_path: "checks.x86_64-linux.build".to_string(),
            system: "x86_64-linux".to_string(),
            build_profile: "default".to_string(),
        }
    }

    #[test]
    // r[verify kiln.ci.roots.cas_order] r[verify kiln.ci.roots.cas_order.scenario]
    fn out_of_order_older_generation_does_not_overwrite_and_cleans_handoff_root() {
        let mut store = InMemoryGcRootStore::default();
        let out10 = "/nix/store/10101010101010101010101010101010-gen10";
        let out9 = "/nix/store/09090909090909090909090909090909-gen9";
        store.seed_store_object(out10);
        store.seed_store_object(out9);
        assert!(store.install_root("handoff-gen9", out9).is_ok());

        let mut manager = GcRootManager::new(store, InMemoryRetentionPointerStore::default());
        let key = sample_key();

        let res10 = manager.retain_terminal_artifacts(
            key.clone(),
            RetentionSlot::LastGreen,
            RunGeneration::new(10),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![out10.to_string()],
                log_ref: None,
            },
            &[],
        );
        assert!(matches!(
            res10,
            Ok(RetentionApplyOutcome::Committed {
                generation: RunGeneration(10),
                ..
            })
        ));

        // Generation 9 finishes later: rejected as stale and its handoff root is unlinked.
        let res9 = manager.retain_terminal_artifacts(
            key.clone(),
            RetentionSlot::LastGreen,
            RunGeneration::new(9),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![out9.to_string()],
                log_ref: None,
            },
            &["handoff-gen9".to_string()],
        );
        assert_eq!(
            res9,
            Ok(RetentionApplyOutcome::IgnoredStale {
                current_generation: RunGeneration::new(10),
                attempted_generation: RunGeneration::new(9),
                cleaned_handoff_links: vec!["handoff-gen9".to_string()],
            })
        );
        assert!(!manager.store().has_root("handoff-gen9"));

        // GC collects unpinned gen9 output while preserving gen10 LastGreen.
        let collected = manager.store_mut().run_collect_garbage();
        assert_eq!(collected, vec![out9.to_string()]);
        assert!(manager.store().has_store_object(out10));
    }

    #[test]
    // r[verify kiln.ci.roots.gc_crash_safe] r[verify kiln.ci.roots.gc_crash_safe.scenario]
    fn gc_during_swap_and_post_crash_reconciliation_preserve_valid_roots() {
        let Ok(tmp) = tempfile::tempdir() else {
            unreachable!("tempdir failed");
        };
        let db_path = tmp.path().join("roots.sqlite");

        let mut store = InMemoryGcRootStore::default();
        let green1 = "/nix/store/11111111111111111111111111111111-green1";
        let green2 = "/nix/store/22222222222222222222222222222222-green2";
        let green3 = "/nix/store/33333333333333333333333333333333-green3";
        let fail_drv = "/nix/store/44444444444444444444444444444444-broken.drv";
        let fail_in = "/nix/store/55555555555555555555555555555555-src";
        let fail_sib = "/nix/store/66666666666666666666666666666666-sibling";
        for path in [green1, green2, green3, fail_drv, fail_in, fail_sib] {
            store.seed_store_object(path);
        }

        let Ok(sqlite_store) = SqliteRetentionPointerStore::open(&db_path) else {
            unreachable!("sqlite open failed");
        };
        let mut manager = GcRootManager::new(store, sqlite_store);
        let key = sample_key();

        // Commit initial LastGreen (gen 1) and LastFailed (gen 2, no output path).
        assert!(
            manager
                .retain_terminal_artifacts(
                    key.clone(),
                    RetentionSlot::LastGreen,
                    RunGeneration::new(1),
                    RetainedArtifactSet::RealizedOutputs {
                        drv_path: None,
                        output_paths: vec![green1.to_string()],
                        log_ref: None,
                    },
                    &[],
                )
                .is_ok()
        );
        assert!(
            manager
                .retain_terminal_artifacts(
                    key.clone(),
                    RetentionSlot::LastFailed,
                    RunGeneration::new(2),
                    RetainedArtifactSet::FailedRealization {
                        drv_path: fail_drv.to_string(),
                        input_paths: vec![fail_in.to_string()],
                        realized_siblings: vec![fail_sib.to_string()],
                        log_ref: Some("log://runs/2/failed".to_string()),
                    },
                    &[],
                )
                .is_ok()
        );

        // Simulate GC running MID-SWAP during gen 3 LastGreen replacement:
        // 1. Install + verify gen 3 (gen 1 is STILL pinned).
        let Ok(Some(tx3_verified)) = manager.prepare_and_install(
            key.clone(),
            RetentionSlot::LastGreen,
            RunGeneration::new(3),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![green2.to_string()],
                log_ref: None,
            },
        ) else {
            unreachable!("expected verified tx3");
        };
        // 2. Run nix-collect-garbage BEFORE CAS commit: both green1, green2, and LastFailed survive!
        let _ = manager.store_mut().run_collect_garbage();
        assert!(manager.store().has_store_object(green1));
        assert!(manager.store().has_store_object(green2));
        assert!(manager.store().has_store_object(fail_drv));
        assert!(manager.store().has_store_object(fail_in));
        assert!(manager.store().has_store_object(fail_sib));

        // 3. Commit pointer CAS, then SIMULATE CRASH before releasing superseded gen 1 link!
        let Ok((
            _tx3_committed,
            RootSwapCommitOutcome::Committed {
                release_superseded_links,
            },
        )) = manager.commit_verified(tx3_verified)
        else {
            unreachable!("expected gen 3 commit");
        };
        assert_eq!(release_superseded_links.len(), 1);

        // Also simulate a half-installed gen 4 candidate that built `green3` and crashed BEFORE CAS commit.
        manager.store_mut().seed_store_object(green3);
        let Ok(Some(tx4_orphan)) = manager.prepare_and_install(
            key.clone(),
            RetentionSlot::LastGreen,
            RunGeneration::new(4),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![green3.to_string()],
                log_ref: None,
            },
        ) else {
            unreachable!("expected tx4_orphan install");
        };
        assert_eq!(tx4_orphan.planned_links.len(), 1);
        // Drop old manager & reopen fresh SQLite handle to simulate process restart!
        let surviving_store = manager.store().clone();
        drop(manager);

        let Ok(reopened_sqlite) = SqliteRetentionPointerStore::open(&db_path) else {
            unreachable!("sqlite reopen failed");
        };
        let mut recovered = GcRootManager::new(surviving_store, reopened_sqlite);

        // Run GC right after crash before reconciliation: committed roots remain valid.
        let _ = recovered.store_mut().run_collect_garbage();
        let Ok(reconciled) = recovered.reconcile_on_restart() else {
            unreachable!("reconcile_on_restart failed");
        };
        assert!(reconciled.plan.broken_committed_links.is_empty());
        // Both the un-released gen 1 superseded root and the uncommitted gen 4 orphan are unlinked.
        assert_eq!(reconciled.unlinked_orphans.len(), 2);
        // Committed gen 3 LastGreen (1 link) + gen 2 LastFailed (3 links) are kept intact.
        assert_eq!(reconciled.plan.keep_links.len(), 4);

        // Subsequent GC collects old green1 and orphan green3, keeping LastGreen (green2) and LastFailed artifacts.
        let _ = recovered.store_mut().run_collect_garbage();
        assert!(!recovered.store().has_store_object(green1));
        assert!(!recovered.store().has_store_object(green3));
        assert!(recovered.store().has_store_object(green2));
        assert!(recovered.store().has_store_object(fail_drv));
        assert!(recovered.store().has_store_object(fail_in));
        assert!(recovered.store().has_store_object(fail_sib));
    }

    #[test]
    fn fs_gc_root_store_installs_verifies_reconciles_real_symlinks_in_tempdir() {
        let Ok(tmp) = tempfile::tempdir() else {
            unreachable!("tempdir failed");
        };
        let roots_dir = tmp.path().join("gcroots");
        let fake_store = tmp.path().join("nix-store");
        let db_path = tmp.path().join("pointers.sqlite");

        let Ok(fs_store) = FsGcRootStore::new(roots_dir.clone(), Some(fake_store.clone())) else {
            unreachable!("FsGcRootStore::new failed");
        };
        let Ok(sqlite) = SqliteRetentionPointerStore::open(&db_path) else {
            unreachable!("sqlite open failed");
        };

        // Create fake store object on disk.
        let out_entry = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-demo";
        assert!(std::fs::write(fake_store.join(out_entry), b"artifact").is_ok());

        let mut manager = GcRootManager::new(fs_store, sqlite);
        let key = sample_key();
        let res = manager.retain_terminal_artifacts(
            key,
            RetentionSlot::LastGreen,
            RunGeneration::new(1),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![format!("{NIX_STORE_PREFIX}{out_entry}")],
                log_ref: None,
            },
            &[],
        );
        assert!(matches!(
            res,
            Ok(RetentionApplyOutcome::Committed {
                generation: RunGeneration(1),
                ..
            })
        ));

        // Verify reconciliation reports 1 kept real symlink, 0 orphans, 0 broken.
        let Ok(reconciled) = manager.reconcile_on_restart() else {
            unreachable!("reconcile failed");
        };
        assert_eq!(reconciled.plan.keep_links.len(), 1);
        assert!(reconciled.unlinked_orphans.is_empty());
        assert!(reconciled.plan.broken_committed_links.is_empty());

        // Missing store object fails closed during verify_root_swap (leaves zero dangling roots).
        let missing_res = manager.retain_terminal_artifacts(
            sample_key(),
            RetentionSlot::LastGreen,
            RunGeneration::new(2),
            RetainedArtifactSet::RealizedOutputs {
                drv_path: None,
                output_paths: vec![
                    "/nix/store/ffffffffffffffffffffffffffffffff-missing".to_string(),
                ],
                log_ref: None,
            },
            &[],
        );
        assert!(missing_res.is_err());
        let Ok(after_failed_swap) = manager.reconcile_on_restart() else {
            unreachable!("reconcile after failed swap failed");
        };
        assert_eq!(after_failed_swap.plan.keep_links.len(), 1);
        assert!(after_failed_swap.unlinked_orphans.is_empty());
        assert!(after_failed_swap.plan.broken_committed_links.is_empty());
    }
}
