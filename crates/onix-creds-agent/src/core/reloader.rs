//! Pure rotation planner mapping incoming Kiln secret rotation events to the
//! exact deduplicated set of affected systemd units to reload/restart.
//!
//! Pure functional core: zero I/O, zero `std::os::unix`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::core::mapping::{AgentConfig, canonical_secret_id};

/// Notification emitted when a secret in Kiln's Secret Authority is rotated to a new version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotationEvent {
    pub scope: String,
    pub artifact: String,
    pub file: String,
    pub new_version: u64,
}

impl RotationEvent {
    /// Returns the canonical secret identifier (`"{scope}/{artifact}/{file}"`).
    pub fn secret_id(&self) -> String {
        canonical_secret_id(&self.scope, &self.artifact, &self.file)
    }
}

/// Deterministic reload plan produced from a batch of rotation events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadPlan {
    /// Deduplicated, sorted list of systemd unit names whose credentials changed.
    pub affected_units: Vec<String>,
    /// Deduplicated, sorted list of canonical `secret_id`s to invalidate in the offline cache.
    pub invalidated_secret_ids: Vec<String>,
    /// Count of incoming events that matched at least one declared mapping.
    pub matched_events: usize,
}

impl ReloadPlan {
    /// Returns `true` if no local units are affected by the rotation batch.
    pub fn is_empty(&self) -> bool {
        self.affected_units.is_empty()
    }
}

/// Maps a batch of rotation events to the exact deduplicated set of affected
/// systemd units declared in `config`, never touching unrelated services.
pub fn plan_reloads(config: &AgentConfig, events: &[RotationEvent]) -> ReloadPlan {
    let mut affected_units = BTreeSet::new();
    let mut invalidated_secret_ids = BTreeSet::new();
    let mut matched_events = 0usize;

    for event in events {
        let mut event_matched = false;
        for mapping in &config.mappings {
            if mapping.scope == event.scope
                && mapping.artifact == event.artifact
                && mapping.file == event.file
            {
                affected_units.insert(mapping.unit.clone());
                event_matched = true;
            }
        }
        if event_matched {
            matched_events = matched_events.saturating_add(1);
            invalidated_secret_ids.insert(event.secret_id());
        }
    }

    ReloadPlan {
        affected_units: affected_units.into_iter().collect(),
        invalidated_secret_ids: invalidated_secret_ids.into_iter().collect(),
        matched_events,
    }
}

/// Convenience helper for planning reloads from a single rotation event.
pub fn plan_reload_for_event(config: &AgentConfig, event: &RotationEvent) -> Vec<String> {
    plan_reloads(config, std::slice::from_ref(event)).affected_units
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::core::mapping::CredentialMapping;

    fn sample_config() -> AgentConfig {
        AgentConfig {
            machine_name: "britton-desktop".to_owned(),
            kiln_endpoints: vec!["http://127.0.0.1:8443".to_owned()],
            cache_path: PathBuf::from("/var/cache/onix-creds/cache.json"),
            mappings: vec![
                CredentialMapping {
                    unit: "vaultwarden.service".to_owned(),
                    credential_name: "admin_token".to_owned(),
                    scope: "shared".to_owned(),
                    artifact: "vaultwarden".to_owned(),
                    file: "admin_token".to_owned(),
                },
                CredentialMapping {
                    unit: "vaultwarden.service".to_owned(),
                    credential_name: "smtp_password".to_owned(),
                    scope: "shared".to_owned(),
                    artifact: "smtp".to_owned(),
                    file: "password".to_owned(),
                },
                CredentialMapping {
                    unit: "forgejo.service".to_owned(),
                    credential_name: "mailer_password".to_owned(),
                    scope: "shared".to_owned(),
                    artifact: "smtp".to_owned(),
                    file: "password".to_owned(),
                },
                CredentialMapping {
                    unit: "caddy.service".to_owned(),
                    credential_name: "cloudflare_api_token".to_owned(),
                    scope: "host/britton-desktop".to_owned(),
                    artifact: "caddy".to_owned(),
                    file: "cf_token".to_owned(),
                },
            ],
        }
    }

    #[test]
    fn shared_secret_rotation_affects_exact_units_deduplicated() {
        let cfg = sample_config();
        let events = vec![
            RotationEvent {
                scope: "shared".to_owned(),
                artifact: "smtp".to_owned(),
                file: "password".to_owned(),
                new_version: 2,
            },
            // Second secret on vaultwarden.service should NOT duplicate vaultwarden.service
            RotationEvent {
                scope: "shared".to_owned(),
                artifact: "vaultwarden".to_owned(),
                file: "admin_token".to_owned(),
                new_version: 5,
            },
        ];

        let plan = plan_reloads(&cfg, &events);
        assert_eq!(
            plan.affected_units,
            vec![
                "forgejo.service".to_owned(),
                "vaultwarden.service".to_owned()
            ]
        );
        assert_eq!(
            plan.invalidated_secret_ids,
            vec![
                "shared/smtp/password".to_owned(),
                "shared/vaultwarden/admin_token".to_owned()
            ]
        );
        assert_eq!(plan.matched_events, 2);
        // Unrelated service caddy.service is NOT touched
        assert!(!plan.affected_units.contains(&"caddy.service".to_owned()));
    }

    #[test]
    fn unrelated_secret_rotation_produces_empty_plan() {
        let cfg = sample_config();
        let event = RotationEvent {
            scope: "shared".to_owned(),
            artifact: "other-app".to_owned(),
            file: "api_key".to_owned(),
            new_version: 9,
        };

        let plan = plan_reloads(&cfg, &[event]);
        assert!(plan.is_empty());
        assert_eq!(plan.matched_events, 0);
        assert!(plan.invalidated_secret_ids.is_empty());
    }

    #[test]
    fn single_event_helper_targets_only_matching_service() {
        let cfg = sample_config();
        let units = plan_reload_for_event(
            &cfg,
            &RotationEvent {
                scope: "host/britton-desktop".to_owned(),
                artifact: "caddy".to_owned(),
                file: "cf_token".to_owned(),
                new_version: 4,
            },
        );
        assert_eq!(units, vec!["caddy.service".to_owned()]);
    }
}
