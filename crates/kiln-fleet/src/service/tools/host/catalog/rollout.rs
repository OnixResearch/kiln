//! MCP `2025-06-18` tool definitions for speculative build planning and
//! canary-gated rolling fleet upgrades.

pub(super) fn entries() -> Vec<serde_json::Value> {
    let untrusted = super::super::UNTRUSTED;
    vec![
        speculative_plan_entry(),
        canary_plan_entry(untrusted),
        watchdog_probe_entry(),
        super::empty_tool(
            "kiln_watchdog_probes",
            "Inspect the latest bounded onix-watchdog health probes and gate evaluations ingested into Kiln's fleet service (GET /v1/fleet/watchdog-probes).",
        ),
        rollout_status_entry(),
    ]
}

fn speculative_plan_entry() -> serde_json::Value {
    let arch_enum = serde_json::json!(["x86_64-linux", "aarch64-linux"]);
    let affected_host_schema = super::obj_schema(
        serde_json::json!({
            "host": { "type": "string" },
            "target_arch": { "type": "string", "enum": arch_enum },
            "priority": { "type": "integer", "minimum": 0 },
            "cas_publish_target": { "type": ["string", "null"] }
        }),
        &["host", "target_arch"],
    );
    let mut commit_schema = super::obj_schema(
        serde_json::json!({
            "repo": { "type": "string" },
            "change_id": { "type": "string" },
            "commit_sha": { "type": "string" },
            "affected_hosts": { "type": "array", "items": affected_host_schema }
        }),
        &["repo", "change_id", "commit_sha"],
    );
    if let Some(obj) = commit_schema.as_object_mut() {
        obj.insert(
            "description".to_owned(),
            serde_json::json!("Observed jj commit/change and its affected fleet hosts"),
        );
    }
    let builder_schema = super::obj_schema(
        serde_json::json!({
            "machine": { "type": "string" },
            "arch": { "type": "string", "enum": arch_enum },
            "healthy": { "type": "boolean" },
            "paused": { "type": "boolean" },
            "active_slots": { "type": "integer", "minimum": 0 },
            "max_slots": { "type": "integer", "minimum": 0 },
            "iroh_endpoint_id": { "type": "string" }
        }),
        &[
            "machine",
            "arch",
            "healthy",
            "active_slots",
            "max_slots",
            "iroh_endpoint_id",
        ],
    );
    let cached_closure_schema = super::obj_schema(
        serde_json::json!({
            "commit_sha": { "type": "string" },
            "target_host": { "type": "string" }
        }),
        &["commit_sha", "target_host"],
    );
    super::tool(
        "kiln_speculative_plan",
        "Compute a deterministic multi-arch speculative fleet build plan routing affected hosts to matching x86_64-linux/aarch64-linux builders and skipping already-cached closures, with optional live Kiln fleet hydration via use_live_fleet (POST /v1/fleet/speculative-plan).",
        super::obj_schema(
            serde_json::json!({
                "commit": commit_schema,
                "use_live_fleet": {
                    "type": "boolean",
                    "description": "When true, hydrate candidate builders directly from Kiln's live fleet machine status, pauses/drains, taints, slots, Iroh endpoints, and active claim fences; `builders` may be omitted or supplied as overrides."
                },
                "builders": {
                    "type": "array",
                    "description": "Fleet builder inventory with architecture, health, pause state, slot capacity, and Iroh endpoint IDs (required unless use_live_fleet is true)",
                    "items": builder_schema
                },
                "cached_closures": {
                    "type": "array",
                    "description": "Already-built (commit_sha, target_host) closures present in CAS to deduplicate",
                    "items": cached_closure_schema
                },
                "default_cas_publish_target": {
                    "type": ["string", "null"],
                    "description": "Optional default Iroh CAS publish target overriding iroh-cas://fleet-cache"
                }
            }),
            &["commit"],
        ),
    )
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
                },
                "rising_tide_policy": {
                    "type": "object",
                    "description": "Optional fail-closed Rising-Tide pre-flight verification gate policy enforcing anti-substitution, non-empty non_claims, and fresh generation digests",
                    "properties": {
                        "required_classes": {
                            "type": "array",
                            "minItems": 1,
                            "items": {
                                "type": "string",
                                "enum": [
                                    "loopback_unit",
                                    "cassette_replay",
                                    "deterministic_chaoscontrol_vm",
                                    "fresh_physical_host",
                                    "cross_host_live"
                                ]
                            }
                        },
                        "expected_generation_blake3": { "type": "string" },
                        "allow_hardware_break_glass": { "type": "boolean" }
                    },
                    "required": ["required_classes", "expected_generation_blake3"],
                    "additionalProperties": false
                },
                "rising_tide_receipts": {
                    "type": "array",
                    "description": "Aspen-backed Rising-Tide verification receipt summaries evaluated against rising_tide_policy before rollout promotion",
                    "items": {
                        "type": "object",
                        "properties": {
                            "receipt_blake3": { "type": "string" },
                            "generation_blake3": { "type": "string" },
                            "verification_class": {
                                "type": "string",
                                "enum": [
                                    "loopback_unit",
                                    "cassette_replay",
                                    "deterministic_chaoscontrol_vm",
                                    "fresh_physical_host",
                                    "cross_host_live"
                                ]
                            },
                            "verdict": {
                                "type": "string",
                                "enum": ["pass", "fail", "not-applicable"]
                            },
                            "non_claims": {
                                "type": "array",
                                "items": { "type": "string" }
                            },
                            "host": { "type": ["string", "null"] },
                            "aspen_uri": { "type": ["string", "null"] }
                        },
                        "required": [
                            "receipt_blake3",
                            "generation_blake3",
                            "verification_class",
                            "verdict"
                        ],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["plan"],
            "additionalProperties": false
        }
    })
}

fn watchdog_probe_properties() -> serde_json::Value {
    serde_json::json!({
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
    })
}

fn watchdog_probe_entry() -> serde_json::Value {
    let probe_schema = super::obj_schema(
        watchdog_probe_properties(),
        &[
            "host",
            "systemd_units_active",
            "creds_agent_healthy",
            "vault_unsealed",
            "tailscale_reachable",
            "probe_age_secs",
        ],
    );
    let policy_schema = super::obj_schema(
        serde_json::json!({
            "max_probe_age_secs": { "type": "integer", "minimum": 1 },
            "expected_generation_digest": { "type": ["string", "null"] },
            "max_degraded_retries": { "type": "integer", "minimum": 0 }
        }),
        &[],
    );
    let mut properties = watchdog_probe_properties();
    if let Some(map) = properties.as_object_mut() {
        map.insert("probe".to_owned(), probe_schema);
        map.insert("policy".to_owned(), policy_schema);
    }
    super::tool(
        "kiln_watchdog_probe",
        "Ingest and immediately evaluate a live onix-watchdog health probe via evaluate_watchdog_health_gate, storing the bounded latest probe in Kiln's service inbox for automatic drain on the next autonomous Dispatcher::tick (POST /v1/fleet/watchdog-probe). Accepts either a raw WatchdogHealthProbe object or an envelope { probe, policy }.",
        super::obj_schema(properties, &[]),
    )
}

fn rollout_status_entry() -> serde_json::Value {
    super::tool(
        "kiln_rollout_status",
        "Inspect the unified autonomous rollout and canary observability surface (live policy, rollout loop telemetry snapshot, bounded watchdog probe inbox, and fleet summary) via GET /v1/fleet/rollout/status, with an optional incremental since_seq transition cursor.",
        super::obj_schema(
            serde_json::json!({
                "since_seq": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Optional monotonic transition sequence cursor; when supplied, returns only transitions with seq > since_seq along with filtered_since_seq and cursor_gap_detected metadata."
                }
            }),
            &[],
        ),
    )
}
