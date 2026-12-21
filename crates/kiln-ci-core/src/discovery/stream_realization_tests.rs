use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::types::{Alias, BLAKE3_HEX_BYTES, ContentId, ExternalRef, ProviderProfileId};

use super::realization::{
    BuildProfile, CANONICAL_NIX_STORE_DIR, CachePublishAuthority, CacheReadPolicy,
    ClosureTransferMode, LogicalStoreEndpoint, QUALIFIED_MULTIARCH_SYSTEMS, RealizationOutcome,
    RealizationProvenance, RealizedOutputFact,
};
use super::stream::{
    AttributeRowOutcome, DiscoveryGateStatus, DiscoveryReducer, RealizationKey,
    StreamDiscoveryBounds, WireAttributeRecord, WireCompletionMarker, WireDiscoveryEvent,
    WireEvalErrorRecord, WireProgressRecord, reduce_discovery_gate, reduce_sealed_gate,
};

fn source_id(byte: &str) -> ContentId {
    ContentId::from_blake3_hex(byte.repeat(BLAKE3_HEX_BYTES)).unwrap_or_else(|_| unreachable!())
}

fn drv(name: &str) -> String {
    format!("/nix/store/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-{name}.drv")
}

fn out_path(name: &str) -> String {
    format!("/nix/store/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-{name}")
}

fn attr_event(
    attr_path: &[&str],
    system: &str,
    drv_name: &str,
    out_name: &str,
    inputs: &[&str],
    required: bool,
    seq: Option<u64>,
) -> WireDiscoveryEvent {
    let mut outputs = BTreeMap::new();
    outputs.insert("out".to_string(), out_path(out_name));
    WireDiscoveryEvent::Attribute(WireAttributeRecord {
        attr_path: attr_path.iter().map(|s| (*s).to_string()).collect(),
        system: system.to_string(),
        drv_path: drv(drv_name),
        outputs,
        input_drv_paths: inputs.iter().map(|name| drv(name)).collect(),
        required,
        cache_hint: None,
        live_progress_seq: seq,
    })
}

fn deterministic_shuffle<T>(items: &mut [T], mut state: u64) {
    let len = items.len();
    for i in (1..len).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = usize::try_from(state >> 33).unwrap_or(0) % (i + 1);
        items.swap(i, j);
    }
}

// r[verify kiln.ci.discovery.canonical]
// r[verify kiln.ci.discovery.canonical.scenario]
#[test]
fn shuffled_50k_plus_fixture_produces_identical_manifest_and_deduplicated_realizations() {
    const UNIQUE_ATTRS: usize = 40_000;
    const ALIAS_ATTRS: usize = 10_000;
    const EVAL_ERRORS: usize = 2_000;
    const TOTAL_RECORDS: usize = UNIQUE_ATTRS + ALIAS_ATTRS + EVAL_ERRORS;

    let mut events = Vec::with_capacity(TOTAL_RECORDS);
    let systems = ["x86_64-linux", "aarch64-linux", "aarch64-darwin"];

    for i in 0..UNIQUE_ATTRS {
        let system = *systems.get(i % systems.len()).unwrap_or(&"x86_64-linux");
        let drv_name = format!("pkg-{i:06}");
        let out_name = format!("pkg-{i:06}-out");
        let mut outputs = BTreeMap::new();
        outputs.insert("out".to_string(), out_path(&out_name));
        let input_drv_paths = if i >= 500 && i % 20 == 0 {
            vec![drv(&format!("pkg-{:06}", i - 500))]
        } else {
            Vec::new()
        };
        events.push(WireDiscoveryEvent::Attribute(WireAttributeRecord {
            attr_path: vec![
                "packages".to_string(),
                system.to_string(),
                format!("pkg-{i:06}"),
            ],
            system: system.to_string(),
            drv_path: drv(&drv_name),
            outputs,
            input_drv_paths,
            required: true,
            cache_hint: None,
            live_progress_seq: None,
        }));
    }

    // 10,000 aliases pointing to existing (drv_path, output_name) realizations.
    for i in 0..ALIAS_ATTRS {
        let target = i * 4;
        let system = *systems
            .get(target % systems.len())
            .unwrap_or(&"x86_64-linux");
        let drv_name = format!("pkg-{target:06}");
        let out_name = format!("pkg-{target:06}-out");
        let mut outputs = BTreeMap::new();
        outputs.insert("out".to_string(), out_path(&out_name));
        let input_drv_paths = if target >= 500 && target % 20 == 0 {
            vec![drv(&format!("pkg-{:06}", target - 500))]
        } else {
            Vec::new()
        };
        events.push(WireDiscoveryEvent::Attribute(WireAttributeRecord {
            attr_path: vec![
                "aliases".to_string(),
                system.to_string(),
                format!("alias-{i:06}"),
            ],
            system: system.to_string(),
            drv_path: drv(&drv_name),
            outputs,
            input_drv_paths,
            required: false,
            cache_hint: None,
            live_progress_seq: None,
        }));
    }

    // 2,000 non-fatal optional evaluation errors.
    for i in 0..EVAL_ERRORS {
        let system = *systems.get(i % systems.len()).unwrap_or(&"x86_64-linux");
        events.push(WireDiscoveryEvent::EvalError(WireEvalErrorRecord {
            attr_path: vec![
                "broken".to_string(),
                system.to_string(),
                format!("err-{i:06}"),
            ],
            system: Some(system.to_string()),
            error: format!("evaluation failed for broken attr {i}"),
            fatal: false,
            required: false,
            live_progress_seq: None,
        }));
    }

    assert!(events.len() >= 52_000);

    let mut order_a = events.clone();
    let mut order_b = events;
    deterministic_shuffle(&mut order_a, 0xA11C_E551_0000_0001);
    deterministic_shuffle(&mut order_b, 0xB0B5_0000_DEAD_BEEF);

    let src = source_id("a");
    let mut reducer_a = DiscoveryReducer::new(src.clone(), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let mut ready_before_complete_a = 0_usize;
    for (idx, mut event) in order_a.into_iter().enumerate() {
        // Inject different live progress telemetry into order_a to prove
        // progress counters are excluded from the canonical BLAKE3 digest.
        if let WireDiscoveryEvent::Attribute(ref mut attr) = event {
            attr.live_progress_seq = Some(u64::try_from(idx).unwrap_or(0));
        }
        if idx % 2_000 == 0 {
            let _ = reducer_a
                .push_event(WireDiscoveryEvent::Progress(WireProgressRecord {
                    evaluated: u64::try_from(idx).unwrap_or(0),
                    total_hint: Some(u64::try_from(TOTAL_RECORDS).unwrap_or(0)),
                }))
                .unwrap_or_else(|_| unreachable!());
        }
        let step = reducer_a
            .push_event(event)
            .unwrap_or_else(|_| unreachable!());
        ready_before_complete_a = ready_before_complete_a.saturating_add(step.newly_ready.len());
    }
    assert!(ready_before_complete_a > 0);
    let _ = reducer_a
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(TOTAL_RECORDS),
        }))
        .unwrap_or_else(|_| unreachable!());
    let sealed_a = reducer_a.seal().unwrap_or_else(|_| unreachable!());

    let mut reducer_b = DiscoveryReducer::new(src, StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    for event in order_b {
        let _ = reducer_b
            .push_event(event)
            .unwrap_or_else(|_| unreachable!());
    }
    let _ = reducer_b
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(TOTAL_RECORDS),
        }))
        .unwrap_or_else(|_| unreachable!());
    let sealed_b = reducer_b.seal().unwrap_or_else(|_| unreachable!());

    assert_eq!(sealed_a.manifest_digest(), sealed_b.manifest_digest());
    assert_eq!(sealed_a.deduplicated_realization_count(), UNIQUE_ATTRS);
    assert_eq!(sealed_b.deduplicated_realization_count(), UNIQUE_ATTRS);
    assert_eq!(sealed_a.rows().len(), UNIQUE_ATTRS + ALIAS_ATTRS);
    assert_eq!(sealed_a.eval_errors().len(), EVAL_ERRORS);
    assert_eq!(sealed_a.rows(), sealed_b.rows());
    assert_eq!(sealed_a.eval_errors(), sealed_b.eval_errors());

    // Confirm aliases were preserved on the deduplicated realization node.
    let shared_key = RealizationKey::new(drv("pkg-000000"), "out");
    let shared_node = sealed_a
        .realizations()
        .get(&shared_key)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(shared_node.aliases.len(), 2);
}

#[test]
fn ready_derivations_emit_incrementally_and_deduplicate_aliases() {
    let mut reducer = DiscoveryReducer::new(source_id("1"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());

    // Dependent arrives BEFORE its input dependency: must NOT be emitted yet.
    let step_dep = reducer
        .push_event(attr_event(
            &["packages", "x86_64-linux", "app"],
            "x86_64-linux",
            "app",
            "app-out",
            &["lib"],
            true,
            Some(1),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert!(step_dep.newly_ready.is_empty());

    // Leaf arrives: emitted IMMEDIATELY while discovery is still in flight.
    let step_leaf = reducer
        .push_event(attr_event(
            &["packages", "x86_64-linux", "lib"],
            "x86_64-linux",
            "lib",
            "lib-out",
            &[],
            true,
            Some(2),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(step_leaf.newly_ready.len(), 1);
    assert_eq!(
        step_leaf
            .newly_ready
            .first()
            .map(|r| r.key.drv_path.as_str()),
        Some(drv("lib").as_str())
    );

    // Alias of leaf arrives: must NOT re-emit ready derivation (deduplicated!).
    let step_alias = reducer
        .push_event(attr_event(
            &["packages", "x86_64-linux", "default"],
            "x86_64-linux",
            "lib",
            "lib-out",
            &[],
            true,
            Some(3),
        ))
        .unwrap_or_else(|_| unreachable!());
    assert!(step_alias.newly_ready.is_empty());
    assert_eq!(reducer.deduplicated_realization_count(), 2);

    // Realizing `lib` unblocks `app` IMMEDIATELY before discovery completes!
    let unblocked = reducer
        .mark_derivation_realized(&drv("lib"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(unblocked.len(), 1);
    assert_eq!(
        unblocked.first().map(|r| r.key.drv_path.as_str()),
        Some(drv("app").as_str())
    );
    assert!(!reducer.is_completed());

    let _ = reducer
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(3),
        }))
        .unwrap_or_else(|_| unreachable!());
    let sealed = reducer.seal().unwrap_or_else(|_| unreachable!());
    assert_eq!(sealed.deduplicated_realization_count(), 2);
}

// r[verify kiln.ci.discovery.sealed]
// r[verify kiln.ci.discovery.sealed.scenario]
#[test]
fn truncated_sigkill_stream_fails_closed_and_never_turns_gate_green() {
    let mut reducer = DiscoveryReducer::new(source_id("2"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let _ = reducer
        .push_event(attr_event(
            &["packages", "x86_64-linux", "app"],
            "x86_64-linux",
            "app",
            "app-out",
            &[],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());

    // Stream dies on SIGKILL before completion marker.
    let err = reducer.seal().err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "discovery_truncated_stream");

    let mut evidence = BTreeMap::new();
    evidence.insert(
        RealizationKey::new(drv("app"), "out"),
        AttributeRowOutcome::Realized {
            provenance: RealizationProvenance::BuiltLocal {
                store_uri: "daemon".to_string(),
            },
            nar_sha256: "a".repeat(64),
            nar_size: 4096,
        },
    );
    let gate = reduce_discovery_gate(None, &evidence);
    assert!(!gate.is_green());
    assert!(matches!(gate, DiscoveryGateStatus::Incomplete { .. }));
}

#[test]
fn rejects_conflicting_duplicates_missing_deps_cycles_and_oversized_records() {
    // 1. Conflicting duplicate attribute record poisons reducer.
    let mut conflict = DiscoveryReducer::new(source_id("3"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let _ = conflict
        .push_event(attr_event(
            &["packages", "x86_64-linux", "foo"],
            "x86_64-linux",
            "foo-v1",
            "foo-v1-out",
            &[],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());
    let err = conflict
        .push_event(attr_event(
            &["packages", "x86_64-linux", "foo"],
            "x86_64-linux",
            "foo-v2",
            "foo-v2-out",
            &[],
            true,
            None,
        ))
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "discovery_conflicting_record");
    assert!(conflict.is_poisoned());
    assert!(conflict.seal().is_err());

    // 2. Missing dependency edge prevents sealing.
    let mut missing_dep = DiscoveryReducer::new(source_id("4"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let _ = missing_dep
        .push_event(attr_event(
            &["packages", "x86_64-linux", "app"],
            "x86_64-linux",
            "app",
            "app-out",
            &["never-admitted"],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());
    let _ = missing_dep
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(1),
        }))
        .unwrap_or_else(|_| unreachable!());
    let err = missing_dep.seal().err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "discovery_unresolved_dependency");

    // 3. Dependency cycle prevents sealing.
    let mut cyclic = DiscoveryReducer::new(source_id("5"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let _ = cyclic
        .push_event(attr_event(
            &["packages", "x86_64-linux", "a"],
            "x86_64-linux",
            "a",
            "a-out",
            &["b"],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());
    let _ = cyclic
        .push_event(attr_event(
            &["packages", "x86_64-linux", "b"],
            "x86_64-linux",
            "b",
            "b-out",
            &["a"],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());
    let _ = cyclic
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(2),
        }))
        .unwrap_or_else(|_| unreachable!());
    let err = cyclic.seal().err().unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "discovery_dependency_cycle");

    // 4. Oversized error record fails closed and poisons reducer.
    let mut small_bounds = StreamDiscoveryBounds::DEFAULT;
    small_bounds.max_error_bytes = 32;
    let mut oversized =
        DiscoveryReducer::new(source_id("6"), small_bounds).unwrap_or_else(|_| unreachable!());
    let err = oversized
        .push_event(WireDiscoveryEvent::EvalError(WireEvalErrorRecord {
            attr_path: vec!["packages".to_string(), "bad".to_string()],
            system: Some("x86_64-linux".to_string()),
            error: "x".repeat(64),
            fatal: true,
            required: true,
            live_progress_seq: None,
        }))
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "discovery_record_oversized");
    assert!(oversized.seal().is_err());
}

// r[verify kiln.ci.realize.store_boundary]
// r[verify kiln.ci.realize.store_boundary.scenario]
// r[verify kiln.ci.realize.multiarch]
// r[verify kiln.ci.realize.multiarch.scenario]
#[test]
fn build_profile_separates_cache_trust_and_fails_closed_on_missing_arch_capacity() {
    let profile = BuildProfile {
        profile_id: ProviderProfileId::new("nix-daemon-ro").unwrap_or_else(|_| unreachable!()),
        logical_store: LogicalStoreEndpoint {
            store_uri: "daemon".to_string(),
            store_dir: CANONICAL_NIX_STORE_DIR.to_string(),
            transfer_mode: ClosureTransferMode::DaemonClosureTransfer,
        },
        cache_read: CacheReadPolicy {
            trusted_substituters: vec!["https://cache.nixos.org".to_string()],
            trusted_public_keys: vec![
                "cache.nixos.org-1:6NCHdD59X431o0gWypbMrAURkbJ16ZPMQFGspcDShjY=".to_string(),
            ],
            require_signatures: true,
        },
        cache_publish: CachePublishAuthority::ReadOnly,
        supported_systems: QUALIFIED_MULTIARCH_SYSTEMS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        delegate_remote_builders_to_daemon: true,
    };
    assert_eq!(profile.validate(), Ok(()));

    // Read-only profile MUST reject publication before any upload.
    let err = profile
        .authorize_cache_publication("x86_64-linux")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "cache_publish_denied_read_only");

    // Shared writable filesystem endpoints MUST be rejected.
    let mut nfs_profile = profile.clone();
    nfs_profile.logical_store.store_uri = "nfs://shared-store/nix".to_string();
    let err = nfs_profile
        .validate()
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "realize_shared_fs_forbidden");

    // Cache read signature verification rejects untrusted signatures.
    assert!(
        profile
            .cache_read
            .verify_signatures(&["untrusted-1:AAAA".to_string()])
            .is_err()
    );
    assert_eq!(
        profile
            .cache_read
            .verify_signatures(&["cache.nixos.org-1:AAAA".to_string()])
            .map(|sigs| sigs.len()),
        Ok(1)
    );

    // Unavailable aarch64-linux capacity fails closed and prevents green gate.
    let available = BTreeSet::from(["x86_64-linux".to_string()]);
    let arm_key = RealizationKey::new(drv("arm-app"), "out");
    let unavailable = *profile
        .check_system_capacity(&arm_key, "aarch64-linux", &available)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        unavailable,
        RealizationOutcome::CapacityUnavailable {
            ref required_system,
            ..
        } if required_system == "aarch64-linux"
    ));

    let mut reducer = DiscoveryReducer::new(source_id("7"), StreamDiscoveryBounds::DEFAULT)
        .unwrap_or_else(|_| unreachable!());
    let _ = reducer
        .push_event(attr_event(
            &["packages", "aarch64-linux", "arm-app"],
            "aarch64-linux",
            "arm-app",
            "arm-app-out",
            &[],
            true,
            None,
        ))
        .unwrap_or_else(|_| unreachable!());
    let _ = reducer
        .push_event(WireDiscoveryEvent::Complete(WireCompletionMarker {
            exit_status: 0,
            evaluator_eof_clean: true,
            expected_record_count: Some(1),
        }))
        .unwrap_or_else(|_| unreachable!());
    let sealed = reducer.seal().unwrap_or_else(|_| unreachable!());

    let mut evidence = BTreeMap::new();
    evidence.insert(arm_key.clone(), unavailable.to_attribute_row_outcome());
    let gate = reduce_sealed_gate(&sealed, &evidence);
    assert!(!gate.is_green());
    assert!(matches!(gate, DiscoveryGateStatus::Failed { .. }));

    // Authorized publisher grants upload witness only for allowed systems.
    let mut writable = profile;
    writable.cache_publish = CachePublishAuthority::AuthorizedPublisher {
        cache_uri: "https://cache.onix.internal".to_string(),
        signing_key_ref: ExternalRef::new("kiln-vault", "signing-key", "onix-cache-1")
            .unwrap_or_else(|_| unreachable!()),
        allowed_systems: BTreeSet::from(["x86_64-linux".to_string(), "aarch64-linux".to_string()]),
    };
    let auth = writable
        .authorize_cache_publication("aarch64-linux")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(auth.cache_uri(), "https://cache.onix.internal");
    assert_eq!(auth.system(), "aarch64-linux");
    assert!(
        writable
            .authorize_cache_publication("aarch64-darwin")
            .is_err()
    );

    // Valid RealizedOutputFact passes validation.
    let fact = RealizedOutputFact {
        output_name: Alias::new("out").unwrap_or_else(|_| unreachable!()),
        store_path: out_path("arm-app-out"),
        nar_sha256: "f".repeat(64),
        nar_size: 1_024,
        references: Vec::new(),
        signatures: vec!["cache.nixos.org-1:AAAA".to_string()],
    };
    assert_eq!(fact.validate(CANONICAL_NIX_STORE_DIR), Ok(()));
}
