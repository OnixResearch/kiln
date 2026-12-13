//! MCP `2025-06-18` tool definitions for speculative build planning and
//! canary-gated rolling fleet upgrades.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let untrusted = super::super::UNTRUSTED;
    vec![
        speculative_plan_entry(untrusted),
        canary_plan_entry(untrusted),
        watchdog_probe_entry(untrusted),
        watchdog_probes_entry(untrusted),
        rollout_status_entry(untrusted),
    ]
}

fn speculative_plan_entry(untrusted: &str) -> serde_json::Value {
    let arch_enum = serde_json::json!(["x86_64-linux", "aarch64-linux"]);
    serde_json::json!({
        "name": "kiln_speculative_plan",
        "description": format!(
            "Compute a deterministic multi-arch speculative fleet build plan routing affected hosts to matching x86_64-linux/aarch64-linux builders and skipping already-cached closures, with optional live Kiln fleet hydration via use_live_fleet (POST /v1/fleet/speculative-plan). {untrusted}"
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
                "use_live_fleet": {
                    "type": "boolean",
                    "description": "When true, hydrate candidate builders directly from Kiln's live fleet machine status, pauses/drains, taints, slots, Iroh endpoints, and active claim fences; `builders` may be omitted or supplied as overrides."
                },
                "builders": {
                    "type": "array",
                    "description": "Fleet builder inventory with architecture, health, pause state, slot capacity, and Iroh endpoint IDs (required unless use_live_fleet is true)",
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
            "required": ["commit"],
            "additionalProperties": false
        }
    })
}

fn canary_plan_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_canary_plan",
        "description": format!(
            "Evaluate a deterministic canary-gated rolling fleet upgrade plan and event sequence, enforcing monotonic fence_epoch checks, onix-watchdog health-gate probes, optional live Kiln fleet host gating via use_live_fleet, and automatic rollback/halt of subsequent waves on failure (POST /v1/fleet/canary-plan). {untrusted}"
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
                },
                "watchdog_probes": {
                    "type": "array",
                    "description": "Optional structured onix-watchdog host probes evaluated fail-closed via evaluate_watchdog_health_gate",
                    "items": {
                        "type": "object",
                        "properties": {
                            "host": { "type": "string" },
                            "systemd_units_active": { "type": "boolean" },
                            "failed_units": {
                                "type": "array",
                                "items": { "type": "string" }
                            },
                            "creds_agent_healthy": { "type": "boolean" },
                            "vault_unsealed": { "type": "boolean" },
                            "tailscale_reachable": { "type": "boolean" },
                            "generation_digest": { "type": ["string", "null"] },
                            "expected_generation_digest": { "type": ["string", "null"] },
                            "probe_age_secs": { "type": "integer", "minimum": 0 },
                            "max_probe_age_secs": { "type": ["integer", "null"], "minimum": 1 },
                            "retry_attempt": { "type": "integer", "minimum": 0 }
                        },
                        "required": [
                            "host",
                            "systemd_units_active",
                            "creds_agent_healthy",
                            "vault_unsealed",
                            "tailscale_reachable",
                            "probe_age_secs"
                        ],
                        "additionalProperties": false
                    }
                },
                "watchdog_policy": {
                    "type": "object",
                    "description": "Optional fail-closed policy bounds for watchdog_probes evaluation",
                    "properties": {
                        "max_probe_age_secs": { "type": "integer", "minimum": 1 },
                        "expected_generation_digest": { "type": ["string", "null"] },
                        "max_degraded_retries": { "type": "integer", "minimum": 0 }
                    },
                    "additionalProperties": false
                },
                "use_live_fleet": {
                    "type": "boolean",
                    "description": "When true, hydrate host online/paused/draining/fenced status from live Kiln state and fail-closed before promoting waves onto blocked hosts"
                }
            },
            "required": ["plan"],
            "additionalProperties": false
        }
    })
}

fn watchdog_probe_object_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "host": { "type": "string" },
            "systemd_units_active": { "type": "boolean" },
            "failed_units": {
                "type": "array",
                "items": { "type": "string" }
            },
            "creds_agent_healthy": { "type": "boolean" },
            "vault_unsealed": { "type": "boolean" },
            "tailscale_reachable": { "type": "boolean" },
            "generation_digest": { "type": ["string", "null"] },
            "expected_generation_digest": { "type": ["string", "null"] },
            "probe_age_secs": { "type": "integer", "minimum": 0 },
            "max_probe_age_secs": { "type": ["integer", "null"], "minimum": 1 },
            "retry_attempt": { "type": "integer", "minimum": 0 }
        },
        "required": [
            "host",
            "systemd_units_active",
            "creds_agent_healthy",
            "vault_unsealed",
            "tailscale_reachable",
            "probe_age_secs"
        ],
        "additionalProperties": false
    })
}

fn watchdog_policy_object_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "max_probe_age_secs": { "type": "integer", "minimum": 1 },
            "expected_generation_digest": { "type": ["string", "null"] },
            "max_degraded_retries": { "type": "integer", "minimum": 0 }
        },
        "additionalProperties": false
    })
}

fn watchdog_probe_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_watchdog_probe",
        "description": format!(
            "Ingest and immediately evaluate a live onix-watchdog health probe via evaluate_watchdog_health_gate, storing the bounded latest probe in Kiln's service inbox for automatic drain on the next autonomous Dispatcher::tick (POST /v1/fleet/watchdog-probe). Accepts either a raw WatchdogHealthProbe object or an envelope {{ probe, policy }}. {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "probe": watchdog_probe_object_schema(),
                "policy": watchdog_policy_object_schema(),
                "host": { "type": "string" },
                "systemd_units_active": { "type": "boolean" },
                "failed_units": {
                    "type": "array",
                    "items": { "type": "string" }
                },
                "creds_agent_healthy": { "type": "boolean" },
                "vault_unsealed": { "type": "boolean" },
                "tailscale_reachable": { "type": "boolean" },
                "generation_digest": { "type": ["string", "null"] },
                "expected_generation_digest": { "type": ["string", "null"] },
                "probe_age_secs": { "type": "integer", "minimum": 0 },
                "max_probe_age_secs": { "type": ["integer", "null"], "minimum": 1 },
                "retry_attempt": { "type": "integer", "minimum": 0 }
            },
            "additionalProperties": false
        }
    })
}

fn watchdog_probes_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_watchdog_probes",
        "description": format!(
            "Inspect the latest bounded onix-watchdog health probes and gate evaluations ingested into Kiln's fleet service (GET /v1/fleet/watchdog-probes). {untrusted}"
        ),
        "inputSchema": super::empty_schema()
    })
}

fn rollout_status_entry(untrusted: &str) -> serde_json::Value {
    serde_json::json!({
        "name": "kiln_rollout_status",
        "description": format!(
            "Inspect the unified autonomous rollout and canary observability surface (live policy, rollout loop telemetry snapshot, bounded watchdog probe inbox, and fleet summary) via GET /v1/fleet/rollout/status, with an optional incremental since_seq transition cursor. {untrusted}"
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "since_seq": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Optional monotonic transition sequence cursor; when supplied, returns only transitions with seq > since_seq along with filtered_since_seq and cursor_gap_detected metadata."
                }
            },
            "additionalProperties": false
        }
    })
}
