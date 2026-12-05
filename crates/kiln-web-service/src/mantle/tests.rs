use std::collections::BTreeMap;

use kiln_core::build::{
    BuildCacheKind, BuildEvaluationObservation, BuildEvaluationOutcome, BuildProductObservation,
    BuildStoreObjectObservation,
};
use kiln_core::types::{
    Alias, AttemptId, CandidateId, ContentId, EffectId, PipelineRevisionId, ProviderProfileId,
};

use super::core::{
    DEFAULT_STORE_PREFIX, DOCTOR_CACHE_TTL_MS, MANTLE_STATUS_SCHEMA, MAX_BUILDERS,
    MAX_ENROLLED_PROJECTS, MantleBuilderEntry, MantleHostFacts, MantleMetricsState, MantleStatus,
    build_status_snapshot, parse_builders_json, parse_doctor_ok, parse_projects_json,
    reconcile_builder_liveness,
};
use super::{CANARY_ROUTE, MantleService, STATUS_ROUTE, canary_response, status_response};

fn sample_content_id(seed: u8) -> ContentId {
    let hex = format!("{seed:02x}").repeat(32);
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| unreachable!())
}

fn sample_observation(
    outcome: BuildEvaluationOutcome,
    cache_kind: BuildCacheKind,
    with_store: bool,
) -> BuildEvaluationObservation {
    let store = with_store.then(|| BuildStoreObjectObservation {
        nar_sha256: "dc1e7234deadbeef".to_owned(),
        nar_size: 136,
        references: Vec::new(),
        references_complete: true,
        deriver: None,
        content_address: None,
        signatures: Vec::new(),
    });
    BuildEvaluationObservation {
        effect_id: EffectId::new("eff-canary").unwrap_or_else(|_| unreachable!()),
        attempt_id: AttemptId::new("attempt-canary").unwrap_or_else(|_| unreachable!()),
        idempotency_key: sample_content_id(0x01),
        candidate_id: CandidateId::new("cand-canary").unwrap_or_else(|_| unreachable!()),
        pipeline_revision: PipelineRevisionId::new("rev-canary").unwrap_or_else(|_| unreachable!()),
        plan_identity: sample_content_id(0x02),
        policy_identity: sample_content_id(0x03),
        provider_profile: ProviderProfileId::new("mantle-web-canary")
            .unwrap_or_else(|_| unreachable!()),
        platform: Alias::new("x86_64-linux").unwrap_or_else(|_| unreachable!()),
        outcome,
        constraints: None,
        inputs: Vec::new(),
        input_closure_identity: None,
        input_closure_complete: true,
        derivation_identity: None,
        products: vec![BuildProductObservation {
            name: Alias::new("canary").unwrap_or_else(|_| unreachable!()),
            artifact_identity: sample_content_id(0xcd),
            store_identity: sample_content_id(0xef),
            store,
        }],
        builder_identity: sample_content_id(0x04),
        worker_identity: sample_content_id(0x05),
        store_identity: sample_content_id(0x06),
        cache_kind,
        cache_source_identity: None,
        log_identities: Vec::new(),
        metrics: Vec::new(),
        receipt_identity: Some(sample_content_id(0xab)),
        rebuild: Vec::new(),
    }
}

#[test]
fn status_snapshot_matches_shared_json_contract() {
    let metrics = MantleMetricsState::default();
    let status = build_status_snapshot(
        MantleHostFacts {
            mantle_bin: Some("/run/current-system/sw/bin/mantle".to_owned()),
            bwrap_bin: Some("/run/current-system/sw/bin/bwrap".to_owned()),
            doctor_ok: true,
            store_dir: "/var/lib/kiln-mantle/store".to_owned(),
            state_dir: "/var/lib/kiln-mantle/state".to_owned(),
            rust_cache_socket: "/run/mantle-rust-cache/daemon.sock".to_owned(),
            rust_cache_online: false,
            builder_pool: vec![MantleBuilderEntry {
                host: "britton-desktop".to_owned(),
                address: "100.110.43.11".to_owned(),
                role: "coordinator+builder".to_owned(),
                online: true,
            }],
            enrolled_projects: vec![
                "kiln".to_owned(),
                "bounded-exec".to_owned(),
                "cap-root".to_owned(),
            ],
        },
        &metrics,
    );
    let value = serde_json::to_value(&status).unwrap_or_else(|_| unreachable!());
    assert_eq!(value.get("schema"), Some(&serde_json::json!(MANTLE_STATUS_SCHEMA)));
    assert_eq!(value.get("available"), Some(&serde_json::json!(true)));
    assert_eq!(value.get("doctor_ok"), Some(&serde_json::json!(true)));
    assert_eq!(
        value.get("mantle_bin"),
        Some(&serde_json::json!("/run/current-system/sw/bin/mantle"))
    );
    assert_eq!(
        value.get("bwrap_bin"),
        Some(&serde_json::json!("/run/current-system/sw/bin/bwrap"))
    );
    assert_eq!(
        value.get("store_dir"),
        Some(&serde_json::json!("/var/lib/kiln-mantle/store"))
    );
    assert_eq!(
        value.get("state_dir"),
        Some(&serde_json::json!("/var/lib/kiln-mantle/state"))
    );
    assert_eq!(
        value.get("rust_cache_socket"),
        Some(&serde_json::json!("/run/mantle-rust-cache/daemon.sock"))
    );
    assert_eq!(
        value.get("rust_cache_online"),
        Some(&serde_json::json!(false))
    );
    let first_builder = value
        .get("builder_pool")
        .and_then(|pool| pool.get(0))
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        first_builder.get("host"),
        Some(&serde_json::json!("britton-desktop"))
    );
    assert_eq!(
        first_builder.get("address"),
        Some(&serde_json::json!("100.110.43.11"))
    );
    assert_eq!(
        first_builder.get("role"),
        Some(&serde_json::json!("coordinator+builder"))
    );
    assert_eq!(first_builder.get("online"), Some(&serde_json::json!(true)));
    assert_eq!(
        value.get("enrolled_projects"),
        Some(&serde_json::json!(["kiln", "bounded-exec", "cap-root"]))
    );
    assert_eq!(value.get("cache_hits"), Some(&serde_json::json!(0)));
    assert_eq!(value.get("cache_misses"), Some(&serde_json::json!(0)));
    assert!(value.get("last_build").is_some_and(serde_json::Value::is_null));

    // Roundtrip back into MantleStatus
    let decoded: MantleStatus = serde_json::from_value(value).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, status);
}

#[test]
fn builders_and_projects_parsers_handle_v1_schema_and_reject_malformed() {
    assert_eq!(DEFAULT_STORE_PREFIX, "/mantle/store");
    let builders_json = br#"{"schema":"kiln.mantle-builders.v1","builders":[{"host":"britton-desktop","address":"100.110.43.11","role":"coordinator+builder"},{"host":"aspen3","address":"100.108.13.4","role":"builder","online":true},{"host":"aspen1","address":"100.100.103.95","role":"builder"}]}"#;
    let mut builders = parse_builders_json(builders_json).unwrap_or_else(|_| unreachable!());
    assert_eq!(builders.len(), 3);
    // Omitted `online` defaults honestly to `false` until verified against live fleet telemetry.
    assert!(builders.first().is_some_and(|entry| !entry.online));
    assert!(builders.get(1).is_some_and(|entry| entry.online));
    assert!(builders.get(2).is_some_and(|entry| !entry.online));

    let fleet_machines = serde_json::json!({
        "machines": [
            {"machine": "britton-desktop", "health": "available", "draining": false},
            {"machine": "aspen3", "health": "available", "draining": true},
            {"machine": "aspen1", "health": "degraded", "draining": false}
        ]
    });
    reconcile_builder_liveness(&mut builders, Some(&fleet_machines), true);
    assert!(builders.first().is_some_and(|entry| entry.online));
    assert!(builders.get(1).is_some_and(|entry| !entry.online));
    assert!(builders.get(2).is_some_and(|entry| !entry.online));

    let projects_json = br#"{"schema":"kiln.mantle-projects.v1","projects":[{"name":"kiln","path":"/home/brittonr/git/OnixResearch/kiln"},{"name":"bounded-exec","path":"/home/brittonr/git/OnixResearch/bounded-exec"}]}"#;
    let projects = parse_projects_json(projects_json).unwrap_or_else(|_| unreachable!());
    assert_eq!(projects, vec!["kiln".to_owned(), "bounded-exec".to_owned()]);

    // Negative cases: malformed JSON, wrong schema, empty host/name, over-bound
    assert_eq!(parse_builders_json(b"{not json"), Err("mantle_builders_malformed"));
    assert_eq!(
        parse_builders_json(br#"{"schema":"wrong.v1","builders":[]}"#),
        Err("mantle_builders_schema_mismatch")
    );
    assert_eq!(
        parse_builders_json(br#"{"builders":[{"host":"","address":"1.2.3.4","role":"builder"}]}"#),
        Err("mantle_builders_entry_invalid")
    );
    let too_many_builders: Vec<_> = (0..=MAX_BUILDERS)
        .map(|i| serde_json::json!({"host": format!("h{i}"), "address": "10.0.0.1", "role": "b"}))
        .collect();
    let too_many_bytes =
        serde_json::to_vec(&serde_json::json!({"builders": too_many_builders}))
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        parse_builders_json(&too_many_bytes),
        Err("mantle_builders_limit_exceeded")
    );

    assert_eq!(parse_projects_json(b"invalid"), Err("mantle_projects_malformed"));
    assert_eq!(
        parse_projects_json(br#"{"schema":"wrong.v1","projects":[]}"#),
        Err("mantle_projects_schema_mismatch")
    );
    assert_eq!(
        parse_projects_json(br#"{"projects":[{"name":"   "}]}"#),
        Err("mantle_projects_entry_invalid")
    );
    let too_many_projects: Vec<_> = (0..=MAX_ENROLLED_PROJECTS)
        .map(|i| format!("proj-{i}"))
        .collect();
    let too_many_proj_bytes =
        serde_json::to_vec(&too_many_projects).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        parse_projects_json(&too_many_proj_bytes),
        Err("mantle_projects_limit_exceeded")
    );
}

#[test]
fn doctor_ttl_cache_and_parser_work_deterministically() {
    assert!(parse_doctor_ok(br#"{"ok":true,"checks":[]}"#, Some(0)));
    assert!(!parse_doctor_ok(br#"{"ok":true,"checks":[]}"#, Some(1)));
    assert!(!parse_doctor_ok(br#"{"ok":false}"#, Some(0)));
    assert!(!parse_doctor_ok(b"not-json", Some(0)));

    let mut state = MantleMetricsState::default();
    assert_eq!(state.cached_doctor_ok(1_000, DOCTOR_CACHE_TTL_MS), None);
    state.update_doctor_cache(true, 1_000);
    assert_eq!(state.cached_doctor_ok(1_000, DOCTOR_CACHE_TTL_MS), Some(true));
    assert_eq!(
        state.cached_doctor_ok(30_999, DOCTOR_CACHE_TTL_MS),
        Some(true)
    );
    assert_eq!(state.cached_doctor_ok(31_000, DOCTOR_CACHE_TTL_MS), None);
}

#[test]
fn canary_observation_updates_hits_misses_and_last_build() {
    let mut state = MantleMetricsState::default();
    let miss_obs = sample_observation(BuildEvaluationOutcome::Success, BuildCacheKind::None, true);
    state.record_observation("config/mantle-canary.ncl", &miss_obs, 1_700_000_001_000);
    assert_eq!(state.cache_misses, 1);
    assert_eq!(state.cache_hits, 0);
    let last = state.last_build.as_ref().unwrap_or_else(|| unreachable!());
    assert_eq!(last.plan, "config/mantle-canary.ncl");
    assert_eq!(last.outcome, "success");
    assert_eq!(last.cache, "miss");
    assert_eq!(
        last.receipt_identity.as_deref(),
        Some(format!("b3:{}", "ab".repeat(32)).as_str())
    );
    assert_eq!(last.nar_sha256.as_deref(), Some("dc1e7234deadbeef"));
    assert_eq!(last.nar_size, Some(136));
    assert_eq!(last.observed_at_ms, 1_700_000_001_000);

    let hit_obs = sample_observation(BuildEvaluationOutcome::Success, BuildCacheKind::Local, false);
    state.record_observation("config/mantle-canary.ncl", &hit_obs, 1_700_000_002_000);
    assert_eq!(state.cache_misses, 1);
    assert_eq!(state.cache_hits, 1);
    let last2 = state.last_build.as_ref().unwrap_or_else(|| unreachable!());
    assert_eq!(last2.cache, "local_hit");
    assert_eq!(last2.nar_sha256, None);
    assert_eq!(last2.nar_size, None);
}

#[test]
fn http_handlers_enforce_role_and_method_boundaries() {
    let service = MantleService::new();
    let operator = crate::access::Principal {
        id: "local:operator".to_owned(),
        label: "Op".to_owned(),
        role: crate::engine::Role::Operator,
        agent: None,
    };
    let viewer = crate::access::Principal {
        id: "local:viewer".to_owned(),
        label: "Viewer".to_owned(),
        role: crate::engine::Role::Viewer,
        agent: None,
    };
    let worker = crate::access::Principal {
        id: "local:worker".to_owned(),
        label: "Worker".to_owned(),
        role: crate::engine::Role::Worker,
        agent: None,
    };

    let get_status = crate::server::wire::framing::Request {
        method: "GET".to_owned(),
        target: STATUS_ROUTE.to_owned(),
        headers: BTreeMap::new(),
        body: Vec::new(),
    };
    assert_eq!(status_response(&get_status, &service, None, &worker).status, 403);
    let viewer_res = status_response(&get_status, &service, None, &viewer);
    assert_eq!(viewer_res.status, 200);
    let parsed: MantleStatus =
        serde_json::from_slice(&viewer_res.body).unwrap_or_else(|_| unreachable!());
    assert_eq!(parsed.schema, MANTLE_STATUS_SCHEMA);

    let post_status = crate::server::wire::framing::Request {
        method: "POST".to_owned(),
        target: STATUS_ROUTE.to_owned(),
        headers: BTreeMap::new(),
        body: Vec::new(),
    };
    assert_eq!(
        status_response(&post_status, &service, None, &operator).status,
        405
    );

    let post_canary = crate::server::wire::framing::Request {
        method: "POST".to_owned(),
        target: CANARY_ROUTE.to_owned(),
        headers: BTreeMap::new(),
        body: Vec::new(),
    };
    assert_eq!(canary_response(&post_canary, &service, None, &viewer).status, 403);
    assert_eq!(canary_response(&post_canary, &service, None, &worker).status, 403);

    let get_canary = crate::server::wire::framing::Request {
        method: "GET".to_owned(),
        target: CANARY_ROUTE.to_owned(),
        headers: BTreeMap::new(),
        body: Vec::new(),
    };
    assert_eq!(
        canary_response(&get_canary, &service, None, &operator).status,
        405
    );
}
