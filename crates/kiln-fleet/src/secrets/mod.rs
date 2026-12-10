//! Durable, thread-safe Secret Authority store backed by `kiln-secrets-core`.
//!
//! Persists ONLY [`SecretCatalog`] (envelopes, ACLs, machine revocations, and
//! bounded audit events) to `<db parent>/secrets-catalog.json` via atomic
//! temp-file + rename. Plaintext secrets and the Cluster KEK are NEVER written
//! to the catalog file, Raft logs, or snapshots.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use kiln_secrets_core::{
    AuthorizedFetch, ClusterKek, EnvelopeCiphertext, MachineRevocation, RotationNotification,
    SecretAcl, SecretAuditEvent, SecretCatalog, SecretError, SecretId, SecretMetadata,
    SecretPlaintext, open_secret, seal_secret,
};

/// Schema identifier stored in `secrets-catalog.json`.
pub const SECRETS_CATALOG_SCHEMA: &str = "kiln.fleet-secrets-catalog.v1";
/// Maximum serialized byte size of `secrets-catalog.json` / Raft secret snapshot (16 MiB).
pub const MAX_SECRETS_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const MAX_KEK_FILE_BYTES: u64 = 128;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretsCatalogFile {
    schema: String,
    catalog: SecretCatalog,
}

impl SecretsCatalogFile {
    const fn empty() -> Self {
        Self {
            schema: String::new(),
            catalog: SecretCatalog::new(),
        }
    }

    fn with_catalog(catalog: SecretCatalog) -> Self {
        Self {
            schema: SECRETS_CATALOG_SCHEMA.to_owned(),
            catalog,
        }
    }
}

#[derive(Debug)]
struct StoreState {
    catalog: SecretCatalog,
    stage_seq: u64,
}

/// Thread-safe, durable Secret Authority catalog + Cluster KEK.
#[derive(Debug)]
pub struct SecretsStore {
    file_path: PathBuf,
    kek: ClusterKek,
    state: Mutex<StoreState>,
}

impl SecretsStore {
    /// Load the cluster KEK (from `config.secrets_kek_file` if configured, or a
    /// fresh CSPRNG ephemeral key when unset) and any persisted catalog from
    /// `<db parent>/secrets-catalog.json`.
    ///
    /// # Errors
    /// Returns a diagnostic if the configured KEK file is missing/invalid/symlink,
    /// or if an existing catalog file is corrupted or fails validation.
    pub fn load(config: &crate::config::FleetConfig) -> Result<Self, String> {
        let kek = match config.secrets_kek_file.as_deref() {
            Some(path) => load_kek_file(path)?,
            None => ClusterKek::generate()
                .map_err(|err| format!("cannot generate ephemeral secrets KEK: {err}"))?,
        };
        let file_path = catalog_path_for(&config.implementer.database);
        let catalog = load_catalog_if_present(&file_path)?;
        Ok(Self {
            file_path,
            kek,
            state: Mutex::new(StoreState {
                catalog,
                stage_seq: 0,
            }),
        })
    }

    /// Replace the in-memory Cluster KEK (for deterministic integration tests).
    #[must_use]
    pub fn with_kek(mut self, kek: ClusterKek) -> Self {
        self.kek = kek;
        self
    }

    /// Borrow the active Cluster KEK.
    #[must_use]
    pub const fn kek(&self) -> &ClusterKek {
        &self.kek
    }

    /// Next monotonic version expected for `id`.
    ///
    /// # Errors
    /// Returns a diagnostic if the store lock is poisoned.
    pub fn next_version(&self, id: &SecretId) -> Result<u64, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        Ok(guard.catalog.next_version(id))
    }

    /// Current ACL for `id`, if it exists.
    ///
    /// # Errors
    /// Returns a diagnostic if the store lock is poisoned.
    pub fn current_acl(&self, id: &SecretId) -> Result<Option<SecretAcl>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        Ok(guard.catalog.current_acl(id).cloned())
    }

    /// Seal `plaintext` into an [`EnvelopeCiphertext`] bound to `(id, version)`.
    ///
    /// # Errors
    /// Returns [`SecretError`] if validation or encryption fails.
    pub fn seal_for_put(
        &self,
        id: &SecretId,
        version: u64,
        plaintext: &[u8],
        now_ms: u64,
    ) -> Result<EnvelopeCiphertext, SecretError> {
        seal_secret(&self.kek, id, version, plaintext, now_ms)
    }

    /// Commit a sealed envelope and ACL to the catalog and persist atomically.
    ///
    /// # Errors
    /// Returns [`SecretError`] on validation/version/capacity violation or persistence failure.
    pub fn put_or_rotate(
        &self,
        id: SecretId,
        envelope: EnvelopeCiphertext,
        acl: SecretAcl,
        actor: &str,
        now_ms: u64,
    ) -> Result<RotationNotification, SecretError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| SecretError::validation("secrets store lock poisoned"))?;
        let mut candidate = guard.catalog.clone();
        let notification = candidate.put_or_rotate(id, envelope, acl, actor, now_ms)?;
        let next_seq = guard.stage_seq.saturating_add(1);
        persist_catalog_atomic(&self.file_path, &candidate, next_seq)
            .map_err(SecretError::validation)?;
        guard.stage_seq = next_seq;
        guard.catalog = candidate;
        Ok(notification)
    }

    /// Authorize `(machine, unit)` for `id`, persist the audit event (whether
    /// allowed or denied), and open the envelope on success.
    ///
    /// # Errors
    /// Returns [`SecretError`] if unauthorized, revoked, missing, or decryption fails.
    pub fn authorize_and_open(
        &self,
        id: &SecretId,
        machine: &str,
        unit: &str,
        now_ms: u64,
    ) -> Result<(AuthorizedFetch, SecretPlaintext), SecretError> {
        let auth_result = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| SecretError::validation("secrets store lock poisoned"))?;
            let result = guard.catalog.authorize_fetch(id, machine, unit, now_ms);
            let next_seq = guard.stage_seq.saturating_add(1);
            if let Err(err) = persist_catalog_atomic(&self.file_path, &guard.catalog, next_seq) {
                crate::log::warn(
                    "secrets.audit_persist_failed",
                    serde_json::json!({ "error": err }),
                );
            } else {
                guard.stage_seq = next_seq;
            }
            result
        };
        let authorized = auth_result?;
        let plaintext = open_secret(&self.kek, &authorized.id, &authorized.envelope)?;
        Ok((authorized, plaintext))
    }

    /// Record an external fetch denial (such as machine spoofing) in the audit log.
    pub fn record_external_fetch_denial(
        &self,
        id: Option<SecretId>,
        machine: &str,
        unit: Option<&str>,
        reason: &str,
        now_ms: u64,
    ) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .catalog
                .record_external_fetch_denial(id, machine, unit, reason, now_ms);
            let next_seq = guard.stage_seq.saturating_add(1);
            if persist_catalog_atomic(&self.file_path, &guard.catalog, next_seq).is_ok() {
                guard.stage_seq = next_seq;
            }
        }
    }

    /// Revoke a machine immediately and persist atomically.
    ///
    /// # Errors
    /// Returns [`SecretError`] on invalid inputs or persistence failure.
    pub fn revoke_machine(
        &self,
        machine: &str,
        actor: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<MachineRevocation, SecretError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| SecretError::validation("secrets store lock poisoned"))?;
        let mut candidate = guard.catalog.clone();
        let record = candidate.revoke_machine(machine, actor, reason, now_ms)?;
        let next_seq = guard.stage_seq.saturating_add(1);
        persist_catalog_atomic(&self.file_path, &candidate, next_seq)
            .map_err(SecretError::validation)?;
        guard.stage_seq = next_seq;
        guard.catalog = candidate;
        Ok(record)
    }

    /// Restore a previously revoked machine and persist atomically.
    ///
    /// # Errors
    /// Returns [`SecretError`] on invalid inputs or persistence failure.
    pub fn restore_machine(
        &self,
        machine: &str,
        actor: &str,
        now_ms: u64,
    ) -> Result<bool, SecretError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| SecretError::validation("secrets store lock poisoned"))?;
        let mut candidate = guard.catalog.clone();
        let was_revoked = candidate.restore_machine(machine, actor, now_ms)?;
        let next_seq = guard.stage_seq.saturating_add(1);
        persist_catalog_atomic(&self.file_path, &candidate, next_seq)
            .map_err(SecretError::validation)?;
        guard.stage_seq = next_seq;
        guard.catalog = candidate;
        Ok(was_revoked)
    }

    /// List secret metadata (no ciphertexts, no plaintext), revoked machines, and catalog rv.
    ///
    /// # Errors
    /// Returns a diagnostic if the store lock is poisoned.
    pub fn list_metadata(
        &self,
    ) -> Result<(Vec<SecretMetadata>, Vec<MachineRevocation>, u64), String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        Ok((
            guard.catalog.list_metadata(),
            guard.catalog.revoked_machines(),
            guard.catalog.rv(),
        ))
    }

    /// Return the most recent `limit` audit events.
    ///
    /// # Errors
    /// Returns a diagnostic if the store lock is poisoned.
    pub fn audit_log(&self, limit: usize) -> Result<Vec<SecretAuditEvent>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        Ok(guard.catalog.audit_log(limit))
    }

    /// Serialize the current catalog (ciphertexts + metadata + ACL + revocations + audit,
    /// NEVER plaintext) for Raft snapshots.
    ///
    /// # Errors
    /// Returns a diagnostic if locking, encoding, or size bounds fail.
    pub fn snapshot_bytes(&self) -> Result<Vec<u8>, String> {
        let guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        let wrapper = SecretsCatalogFile::with_catalog(guard.catalog.clone());
        let encoded = serde_json::to_vec(&wrapper)
            .map_err(|err| format!("cannot encode secrets catalog snapshot: {err}"))?;
        if encoded.len() > MAX_SECRETS_CATALOG_BYTES {
            return Err(format!(
                "secrets catalog snapshot {} bytes exceeds {MAX_SECRETS_CATALOG_BYTES}-byte bound",
                encoded.len()
            ));
        }
        Ok(encoded)
    }

    /// Atomically replace the catalog from a verified Raft snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if decoding, validation, or disk persistence fails.
    pub fn restore_snapshot_bytes(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() > MAX_SECRETS_CATALOG_BYTES {
            return Err(format!(
                "secrets catalog snapshot {} bytes exceeds {MAX_SECRETS_CATALOG_BYTES}-byte bound",
                bytes.len()
            ));
        }
        let parsed: SecretsCatalogFile = serde_json::from_slice(bytes)
            .map_err(|err| format!("cannot decode secrets catalog snapshot: {err}"))?;
        if parsed.schema != SECRETS_CATALOG_SCHEMA {
            return Err(format!(
                "secrets catalog snapshot schema must be `{SECRETS_CATALOG_SCHEMA}`"
            ));
        }
        parsed
            .catalog
            .validate()
            .map_err(|err| format!("invalid secrets catalog snapshot: {err}"))?;
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "secrets store lock poisoned".to_owned())?;
        let next_seq = guard.stage_seq.saturating_add(1);
        persist_catalog_atomic(&self.file_path, &parsed.catalog, next_seq)?;
        guard.stage_seq = next_seq;
        guard.catalog = parsed.catalog;
        Ok(())
    }
}

/// Load a 32-byte raw or 64-char lowercase hex Cluster KEK from disk (refusing symlinks).
///
/// # Errors
/// Returns a diagnostic if the path is missing, a symlink, oversized, or invalid.
pub fn load_kek_file(path: &Path) -> Result<ClusterKek, String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| format!("cannot inspect secrets KEK file {}: {err}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!(
            "secrets KEK file {} must not be a symlink",
            path.display()
        ));
    }
    let raw = crate::config::read_bounded(path, MAX_KEK_FILE_BYTES)
        .map_err(|err| format!("cannot read secrets KEK file {}: {err}", path.display()))?;
    ClusterKek::from_raw_or_hex(&raw)
        .map_err(|err| format!("invalid secrets KEK file {}: {err}", path.display()))
}

fn catalog_path_for(database: &Path) -> PathBuf {
    match database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("secrets-catalog.json"),
        _ => PathBuf::from("secrets-catalog.json"),
    }
}

fn load_catalog_if_present(path: &Path) -> Result<SecretCatalog, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "secrets catalog path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let empty = SecretsCatalogFile::empty();
            return Ok(empty.catalog);
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect secrets catalog {}: {err}",
                path.display()
            ));
        }
    }
    let max_bytes = u64::try_from(MAX_SECRETS_CATALOG_BYTES).unwrap_or(u64::MAX);
    let bytes = crate::config::read_bounded(path, max_bytes)?;
    let parsed: SecretsCatalogFile = serde_json::from_slice(&bytes)
        .map_err(|err| format!("secrets catalog {} is malformed: {err}", path.display()))?;
    if parsed.schema != SECRETS_CATALOG_SCHEMA {
        return Err(format!(
            "secrets catalog {} schema must be `{SECRETS_CATALOG_SCHEMA}`",
            path.display()
        ));
    }
    parsed.catalog.validate().map_err(|err| {
        format!(
            "secrets catalog {} failed validation: {err}",
            path.display()
        )
    })?;
    Ok(parsed.catalog)
}

fn persist_catalog_atomic(path: &Path, catalog: &SecretCatalog, seq: u64) -> Result<(), String> {
    let wrapper = SecretsCatalogFile::with_catalog(catalog.clone());
    let encoded = serde_json::to_vec(&wrapper)
        .map_err(|err| format!("failed to serialize secrets catalog: {err}"))?;
    if encoded.len() > MAX_SECRETS_CATALOG_BYTES {
        return Err(format!(
            "secrets catalog exceeds {MAX_SECRETS_CATALOG_BYTES}-byte bound"
        ));
    }
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|err| {
        format!(
            "cannot create secrets catalog parent {}: {err}",
            parent.display()
        )
    })?;
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "secrets catalog path {} has invalid file name",
                path.display()
            )
        })?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            format!(
                "cannot create staged secrets catalog {}: {err}",
                temp_path.display()
            )
        })?;
    if let Err(err) = file.write_all(&encoded).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "cannot write staged secrets catalog {}: {err}",
            temp_path.display()
        ));
    }
    drop(file);
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "cannot publish secrets catalog {}: {err}",
            path.display()
        ));
    }
    Ok(())
}
