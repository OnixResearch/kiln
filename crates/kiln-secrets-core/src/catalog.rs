//! Deterministic pure state machine for the Kiln Secret Authority catalog.
//!
//! Stores ONLY [`EnvelopeCiphertext`], ACLs, machine revocations, and a bounded
//! audit ring buffer (`MAX_AUDIT_EVENTS`). Plaintext never enters `SecretCatalog`.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::model::{
    EnvelopeCiphertext, MAX_AUDIT_EVENTS, MAX_SECRETS, MachineRevocation, RotationNotification,
    SecretAcl, SecretAuditAction, SecretAuditEvent, SecretAuditOutcome, SecretError, SecretId,
    SecretMetadata, SecretRecord, SecretScope, validate_actor, validate_reason, validate_slug,
    validate_unit_name,
};

/// Authorized secret fetch result returned by [`SecretCatalog::authorize_fetch`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorizedFetch {
    pub id: SecretId,
    pub envelope: EnvelopeCiphertext,
    pub lease_secs: u64,
    pub allow_offline_cache: bool,
}

/// Pure, Raft-replicated Secret Authority catalog state.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretCatalog {
    entries: BTreeMap<String, SecretRecord>,
    revoked_machines: BTreeMap<String, MachineRevocation>,
    audit: VecDeque<SecretAuditEvent>,
    next_audit_seq: u64,
    rv: u64,
}

impl SecretCatalog {
    /// Create an empty secret catalog.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            revoked_machines: BTreeMap::new(),
            audit: VecDeque::new(),
            next_audit_seq: 1,
            rv: 0,
        }
    }

    /// Monotonic revision counter bumped on every committed mutation.
    #[must_use]
    pub const fn rv(&self) -> u64 {
        self.rv
    }

    /// Total number of secrets currently stored.
    #[must_use]
    pub fn secret_count(&self) -> usize {
        self.entries.len()
    }

    /// Expected next monotonic version for `id` (`1` if new, `prev + 1` if rotating).
    #[must_use]
    pub fn next_version(&self, id: &SecretId) -> u64 {
        let key = id.canonical_string();
        self.entries
            .get(&key)
            .map_or(1, |record| record.envelope.version.saturating_add(1))
    }

    /// Current ACL for `id`, if present (useful for rotation preserving existing ACL).
    #[must_use]
    pub fn current_acl(&self, id: &SecretId) -> Option<&SecretAcl> {
        let key = id.canonical_string();
        self.entries.get(&key).map(|record| &record.acl)
    }

    /// True if `machine` is currently revoked.
    #[must_use]
    pub fn is_machine_revoked(&self, machine: &str) -> bool {
        self.revoked_machines.contains_key(machine)
    }

    /// List all currently revoked machines in deterministic order.
    #[must_use]
    pub fn revoked_machines(&self) -> Vec<MachineRevocation> {
        self.revoked_machines.values().cloned().collect()
    }

    /// Insert a new secret (`version == 1`) or rotate an existing secret
    /// (`version == prev + 1`).
    ///
    /// Strictly enforces monotonic versioning, envelope commitment validation,
    /// ACL validation, capacity bounds, and emits a [`RotationNotification`].
    ///
    /// # Errors
    /// Returns [`SecretError`] on invalid inputs, version rollback/skip, or capacity limit.
    pub fn put_or_rotate(
        &mut self,
        id: SecretId,
        envelope: EnvelopeCiphertext,
        acl: SecretAcl,
        actor: &str,
        now_ms: u64,
    ) -> Result<RotationNotification, SecretError> {
        id.validate()?;
        validate_actor(actor)?;
        acl.validate(&id.scope)?;
        envelope.validate(&id)?;

        let key = id.canonical_string();
        let existing = self.entries.get(&key);
        let expected_version = existing.map_or(1, |rec| rec.envelope.version.saturating_add(1));
        if envelope.version != expected_version {
            return Err(SecretError::VersionMismatch {
                expected: expected_version,
                provided: envelope.version,
            });
        }
        if existing.is_none() && self.entries.len() >= MAX_SECRETS {
            return Err(SecretError::CapacityExceeded(format!(
                "secret catalog reached maximum capacity of {MAX_SECRETS} secrets"
            )));
        }

        let created_ms = existing.map_or(now_ms, |rec| rec.created_ms);
        let action = if existing.is_some() {
            SecretAuditAction::Rotate
        } else {
            SecretAuditAction::Put
        };

        let affected_machines = affected_machines_for(&id.scope, &acl);
        let affected_units = acl.allowed_units.clone();
        let version = envelope.version;
        let ciphertext_blake3 = envelope.ciphertext_blake3.clone();

        self.entries.insert(
            key,
            SecretRecord {
                id: id.clone(),
                envelope,
                acl,
                created_ms,
                updated_by: actor.to_string(),
                updated_ms: now_ms,
            },
        );
        self.rv = self.rv.saturating_add(1);
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action,
            outcome: SecretAuditOutcome::Allowed,
            secret_id: Some(id.clone()),
            version: Some(version),
            machine: None,
            unit: None,
            actor: Some(actor.to_string()),
        });

        Ok(RotationNotification {
            id,
            version,
            ciphertext_blake3,
            affected_machines,
            affected_units,
            updated_by: actor.to_string(),
            updated_ms: now_ms,
        })
    }

    /// Fail-closed authorization check for a machine + unit requesting `id`.
    ///
    /// Always records an append-only audit event (`Allowed` or `Denied { reason }`).
    ///
    /// # Errors
    /// Returns [`SecretError::MachineRevoked`], [`SecretError::NotFound`],
    /// [`SecretError::Unauthorized`], or [`SecretError::Validation`].
    pub fn authorize_fetch(
        &mut self,
        id: &SecretId,
        machine: &str,
        unit: &str,
        now_ms: u64,
    ) -> Result<AuthorizedFetch, SecretError> {
        id.validate()?;
        validate_slug("machine", machine)?;
        validate_unit_name(unit)?;

        if self.revoked_machines.contains_key(machine) {
            self.record_fetch_denial(id, machine, unit, "machine_revoked", now_ms);
            return Err(SecretError::MachineRevoked(format!(
                "machine `{machine}` is revoked"
            )));
        }

        let key = id.canonical_string();
        let Some(record) = self.entries.get(&key).cloned() else {
            self.record_fetch_denial(id, machine, unit, "secret_not_found", now_ms);
            return Err(SecretError::NotFound(format!("secret `{key}` not found")));
        };

        let machine_allowed = match &id.scope {
            SecretScope::Machine(owner) => owner == machine,
            SecretScope::Shared => record.acl.allowed_machines.contains(machine),
        };
        if !machine_allowed {
            self.record_fetch_denial(id, machine, unit, "machine_not_authorized", now_ms);
            return Err(SecretError::Unauthorized(format!(
                "machine `{machine}` is not authorized for `{}`",
                id.canonical_string()
            )));
        }

        if !record.acl.allowed_units.contains(unit) {
            self.record_fetch_denial(id, machine, unit, "unit_not_authorized", now_ms);
            return Err(SecretError::Unauthorized(format!(
                "unit `{unit}` is not authorized for `{}`",
                id.canonical_string()
            )));
        }

        let version = record.envelope.version;
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action: SecretAuditAction::Fetch,
            outcome: SecretAuditOutcome::Allowed,
            secret_id: Some(id.clone()),
            version: Some(version),
            machine: Some(machine.to_string()),
            unit: Some(unit.to_string()),
            actor: None,
        });

        Ok(AuthorizedFetch {
            id: id.clone(),
            envelope: record.envelope,
            lease_secs: record.acl.max_lease_secs,
            allow_offline_cache: record.acl.allow_offline_cache,
        })
    }

    /// Record an external fetch denial (e.g. peer machine identity spoofing).
    pub fn record_external_fetch_denial(
        &mut self,
        id: Option<SecretId>,
        machine: &str,
        unit: Option<&str>,
        reason: &str,
        now_ms: u64,
    ) {
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action: SecretAuditAction::Fetch,
            outcome: SecretAuditOutcome::Denied {
                reason: reason.to_string(),
            },
            secret_id: id,
            version: None,
            machine: Some(machine.to_string()),
            unit: unit.map(ToString::to_string),
            actor: None,
        });
    }

    /// Instantly revoke a machine so all subsequent secret fetches from it are denied.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] on invalid inputs.
    pub fn revoke_machine(
        &mut self,
        machine: &str,
        actor: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<MachineRevocation, SecretError> {
        validate_slug("machine", machine)?;
        validate_actor(actor)?;
        validate_reason(reason)?;

        let record = MachineRevocation {
            machine: machine.to_string(),
            actor: actor.to_string(),
            reason: reason.to_string(),
            revoked_ms: now_ms,
        };
        self.revoked_machines
            .insert(machine.to_string(), record.clone());
        self.rv = self.rv.saturating_add(1);
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action: SecretAuditAction::RevokeMachine,
            outcome: SecretAuditOutcome::Allowed,
            secret_id: None,
            version: None,
            machine: Some(machine.to_string()),
            unit: None,
            actor: Some(actor.to_string()),
        });
        Ok(record)
    }

    /// Restore a previously revoked machine. Returns `true` if it was revoked.
    ///
    /// # Errors
    /// Returns [`SecretError::Validation`] on invalid inputs.
    pub fn restore_machine(
        &mut self,
        machine: &str,
        actor: &str,
        now_ms: u64,
    ) -> Result<bool, SecretError> {
        validate_slug("machine", machine)?;
        validate_actor(actor)?;

        let was_revoked = self.revoked_machines.remove(machine).is_some();
        self.rv = self.rv.saturating_add(1);
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action: SecretAuditAction::RestoreMachine,
            outcome: SecretAuditOutcome::Allowed,
            secret_id: None,
            version: None,
            machine: Some(machine.to_string()),
            unit: None,
            actor: Some(actor.to_string()),
        });
        Ok(was_revoked)
    }

    /// Return metadata + version + ACL + BLAKE3 commitments for all stored secrets.
    /// Never returns ciphertexts or plaintext.
    #[must_use]
    pub fn list_metadata(&self) -> Vec<SecretMetadata> {
        self.entries
            .values()
            .map(|record| SecretMetadata {
                id: record.id.clone(),
                version: record.envelope.version,
                algorithm: record.envelope.algorithm.clone(),
                aad_blake3: record.envelope.aad_blake3.clone(),
                ciphertext_blake3: record.envelope.ciphertext_blake3.clone(),
                acl: record.acl.clone(),
                created_ms: record.created_ms,
                updated_by: record.updated_by.clone(),
                updated_ms: record.updated_ms,
            })
            .collect()
    }

    /// Return the most recent `limit` audit events in chronological order
    /// (capped at [`MAX_AUDIT_EVENTS`]).
    #[must_use]
    pub fn audit_log(&self, limit: usize) -> Vec<SecretAuditEvent> {
        let cap = limit.min(MAX_AUDIT_EVENTS);
        if cap == 0 {
            return Vec::new();
        }
        let skip = self.audit.len().saturating_sub(cap);
        self.audit.iter().skip(skip).cloned().collect()
    }

    /// Total number of events currently retained in the bounded audit ring buffer.
    #[must_use]
    pub fn audit_len(&self) -> usize {
        self.audit.len()
    }

    /// Validate an entire deserialized catalog (e.g. loaded from disk or Raft snapshot).
    ///
    /// # Errors
    /// Returns [`SecretError`] if any record or bound is invalid.
    pub fn validate(&self) -> Result<(), SecretError> {
        if self.entries.len() > MAX_SECRETS {
            return Err(SecretError::CapacityExceeded(format!(
                "catalog exceeds {MAX_SECRETS} secrets"
            )));
        }
        if self.audit.len() > MAX_AUDIT_EVENTS {
            return Err(SecretError::Validation(format!(
                "catalog audit log exceeds {MAX_AUDIT_EVENTS} events"
            )));
        }
        for (key, record) in &self.entries {
            record.id.validate()?;
            if record.id.canonical_string() != *key {
                return Err(SecretError::validation(format!(
                    "secret catalog key `{key}` does not match canonical id `{}`",
                    record.id.canonical_string()
                )));
            }
            record.acl.validate(&record.id.scope)?;
            record.envelope.validate(&record.id)?;
            validate_actor(&record.updated_by)?;
        }
        for (machine, rev) in &self.revoked_machines {
            validate_slug("revoked_machine", machine)?;
            if rev.machine != *machine {
                return Err(SecretError::validation(
                    "revoked_machines key does not match record machine",
                ));
            }
            validate_actor(&rev.actor)?;
            validate_reason(&rev.reason)?;
        }
        Ok(())
    }

    fn record_fetch_denial(
        &mut self,
        id: &SecretId,
        machine: &str,
        unit: &str,
        reason: &str,
        now_ms: u64,
    ) {
        self.push_audit(SecretAuditEvent {
            seq: 0,
            timestamp_ms: now_ms,
            action: SecretAuditAction::Fetch,
            outcome: SecretAuditOutcome::Denied {
                reason: reason.to_string(),
            },
            secret_id: Some(id.clone()),
            version: None,
            machine: Some(machine.to_string()),
            unit: Some(unit.to_string()),
            actor: None,
        });
    }

    fn push_audit(&mut self, mut event: SecretAuditEvent) {
        if self.next_audit_seq == 0 {
            self.next_audit_seq = 1;
        }
        event.seq = self.next_audit_seq;
        self.next_audit_seq = self.next_audit_seq.saturating_add(1);
        while self.audit.len() >= MAX_AUDIT_EVENTS {
            let _evicted = self.audit.pop_front();
        }
        self.audit.push_back(event);
    }
}

fn affected_machines_for(scope: &SecretScope, acl: &SecretAcl) -> BTreeSet<String> {
    match scope {
        SecretScope::Machine(machine) => {
            let mut set = BTreeSet::new();
            set.insert(machine.clone());
            set
        }
        SecretScope::Shared => acl.allowed_machines.clone(),
    }
}
