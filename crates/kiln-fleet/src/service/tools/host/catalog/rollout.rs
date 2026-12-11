//! MCP `2025-06-18` tool definitions for speculative build planning and
//! canary-gated rolling fleet upgrades.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let untrusted = super::super::UNTRUSTED;
    vec![
        speculative_plan_entry(untrusted),
        canary_plan_entry(untrusted),
    ]
}

fn speculative_plan_entry(untrusted: &str) -> serde_json::Value {
    let arch_enum = serde_json::json!(["x86_64-linux", "aarch64-linux"]);
    serde_json::json!({
        "name": "kiln_speculative_plan",
        "description": format!(
            "Compute a deterministic multi-arch speculative fleet build plan routing affected hosts to matching x86_64-linux/aarch64-linux builders and skipping already-cached closures (POST /v1/fleet/speculative-plan). {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "commit": {
                    "type": "object",
                    "description": "Observed jj commit/change and its affected fleet hosts",
                    "properties": {
                        "repo": { "type": "string" },
                        "change_id": { "type": "string" },
                        "commit_sha": { "type": "string" },
                        "affected_hosts": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "host": { "type": "string" },
                                    "target_arch": { "type": "string", "enum": arch_enum },
                                    "priority": { "type": "integer", "minimum": 0 },
                                    "cas_publish_target": { "type": ["string", "null"] }
                                },
                                "required": ["host", "target_arch"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["repo", "change_id", "commit_sha"],
                    "additionalProperties": false
                },
                "builders": {
                    "type": "array",
                    "description": "Live fleet builder inventory with architecture, health, pause state, slot capacity, and Iroh endpoint IDs",
                    "items": {
                        "type": "object",
                        "properties": {
                            "machine": { "type": "string" },
                            "arch": { "type": "string", "enum": arch_enum },
                            "healthy": { "type": "boolean" },
                            "paused": { "type": "boolean" },
                            "active_slots": { "type": "integer", "minimum": 0 },
                            "max_slots": { "type": "integer", "minimum": 0 },
                            "iroh_endpoint_id": { "type": "string" }
                        },
                        "required": [
                            "machine",
                            "arch",
                            "healthy",
                            "active_slots",
                            "max_slots",
                            "iroh_endpoint_id"
                        ],
                        "additionalProperties": false
                    }
                },
                "cached_closures": {
                    "type": "array",
                    "description": "Already-built (commit_sha, target_host) closures present in CAS to deduplicate",
                    "items": {
                        "type": "object",
                        "properties": {
                            "commit_sha": { "type": "string" },
                            "target_host": { "type": "string" }
                        },
                        "required": ["commit_sha", "target_host"],
                        "additionalProperties": false
                    }
                },
                "default_cas_publish_target": {
                    "type": ["string", "null"],
                    "description": "Optional default Iroh CAS publish target overriding iroh-cas://fleet-cache"
                }
            },
            "required": ["commit", "builders"],
            "additionalProperties": false
        }
    })
}

fn canary_plan_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_canary_plan",
        "description": format!(
            "Evaluate a deterministic canary-gated rolling fleet upgrade plan and event sequence, enforcing monotonic fence_epoch checks, health-gate proofs, and automatic rollback/halt of subsequent waves on failure (POST /v1/fleet/canary-plan). {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "plan": {
                    "type": "object",
                    "description": "Ordered wave rollout plan with per-host previous_generation rollback targets, health gates, watchdog timeout, and fence_epoch",
                    "properties": {
                        "rollout_id": { "type": "string" },
                        "commit_sha": { "type": "string" },
                        "fence_epoch": { "type": "integer", "minimum": 1 },
                        "waves": {
                            "type": "array",
                            "minItems": 1,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string" },
                                    "hosts": {
                                        "type": "array",
                                        "minItems": 1,
                                        "items": {
                                            "type": "object",
                                            "properties": {
                                                "host": { "type": "string" },
                                                "previous_generation": { "type": "string" }
                                            },
                                            "required": ["host", "previous_generation"],
                                            "additionalProperties": false
                                        }
                                    },
                                    "required_health_gates": {
                                        "type": "array",
                                        "minItems": 1,
                                        "items": {
                                            "oneOf": [
                                                {
                                                    "type": "string",
                                                    "enum": [
                                                        "tailscale",
                                                        "onix_creds_agent",
                                                        "aspen_vault",
                                                        "onix_watchdog"
                                                    ]
                                                },
                                                {
                                                    "type": "object",
                                                    "properties": {
                                                        "custom": {
                                                            "type": "object",
                                                            "properties": {
                                                                "name": { "type": "string" }
                                                            },
                                                            "required": ["name"],
                                                            "additionalProperties": false
                                                        }
                                                    },
                                                    "required": ["custom"],
                                                    "additionalProperties": false
                                                }
                                            ]
                                        }
                                    },
                                    "watchdog_timeout_ms": { "type": "integer", "minimum": 1 }
                                },
                                "required": [
                                    "name",
                                    "hosts",
                                    "required_health_gates",
                                    "watchdog_timeout_ms"
                                ],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["rollout_id", "commit_sha", "fence_epoch", "waves"],
                    "additionalProperties": false
                },
                "events": {
                    "type": "array",
                    "description": "Optional ordered RolloutEvent sequence to step through CanaryRolloutMachine",
                    "items": { "type": "object" }
                }
            },
            "required": ["plan"],
            "additionalProperties": false
        }
    })
}
