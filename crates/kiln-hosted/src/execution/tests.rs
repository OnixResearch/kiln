use super::*;
use crate::fleet::Executable;
use kiln_microvm::backend::{Capabilities, NetworkCapability};
use kiln_types::ContentId;
use rusqlite::params;
use serde_json::json;
use std::collections::BTreeMap;

fn blake3_id(ch: &str) -> ContentId {
    ContentId::from_blake3_hex(ch.repeat(64)).unwrap_or_else(|e| unreachable!("{e:?}"))
}
// r[verify kiln.hosted.execution.scenario.teardown]
#[test]
fn cancellation_does_not_turn_uncertain_teardown_into_safe_completion() {
    assert_eq!(
        infrastructure_failure_state(true, true),
        ("cancelled", true)
    );
    assert_eq!(infrastructure_failure_state(false, true), ("failed", false));
    assert_eq!(
        infrastructure_failure_state(true, false),
        ("unknown", false)
    );
    assert_eq!(
        infrastructure_failure_state(false, false),
        ("unknown", false)
    );
}
#[test]
fn financial_admission_rounds_up_and_enforces_operator_maximum() {
    assert_eq!(reservation_units(1000, 1000, 2), Ok(1));
    assert_eq!(reservation_units(1001, 1000, 2), Ok(2));
    assert!(reservation_units(2001, 1000, 2).is_err());
    assert!(reservation_units(1, 0, 2).is_err());
    assert_eq!(reservation_units(u64::MAX, 2, u64::MAX), Ok(1_u64 << 63));
}
// r[verify kiln.hosted.execution.scenario.teardown r[verify kiln.hosted.qualification.scenario.nonclaims]]
#[test]
fn namespaces_never_admit_hostile_jobs() {
    let e = Executable {
        path: "/missing".into(),
        blake3: blake3_id("0"),
    };
    let backend = Backend::Namespaces {
        unshare: e.clone(),
        jq: e.clone(),
        mount: e.clone(),
        shell: e,
        runtime_roots: vec!["/nix/store".into()],
        network: None,
    };
    assert!(admit_backend(&backend, "trusted").is_ok());
    assert!(
        admit_backend(&backend, "hostile")
            .err()
            .is_some_and(|error| error.contains("qualified VM"))
    );
    assert!(admit_backend(&backend, "unknown").is_err());
}
// r[verify kiln.hosted.execution.scenario.teardown]
#[test]
fn uncertain_states_retain_capacity_until_owned_reaping() {
    let db = Connection::open_in_memory()
        .unwrap_or_else(|error| unreachable!("fixture operation succeeds: {error:?}"));
    init(&db).unwrap_or_else(|error| unreachable!("fixture operation succeeds: {error:?}"));
    for (attempt, state) in [
        ("a", "unknown"),
        ("b", "running"),
        ("c", "succeeded"),
        ("d", "reaped_unknown"),
    ] {
        db.execute("INSERT INTO hosted_execution VALUES('org','project',?1,'pipeline','id','config','unit',?2,0,NULL)",params![attempt,state]).unwrap_or_else(|error| unreachable!("fixture operation succeeds: {error:?}"));
    }
    assert!(check_capacity(&db, 2).is_err());
    assert!(check_capacity(&db, 3).is_ok());
    db.execute(
        "UPDATE hosted_execution SET state='reaped_unknown' WHERE attempt='a'",
        [],
    )
    .unwrap_or_else(|error| unreachable!("fixture operation succeeds: {error:?}"));
    assert!(check_capacity(&db, 2).is_ok());
}

fn executable() -> Value {
    json!({"path": "/nix/store/missing/bin/tool", "blake3": "0".repeat(64)})
}

fn firecracker_backend(extra: Value) -> Value {
    let mut backend = json!({
        "kind": "firecracker", "firecracker": executable(), "kernel": executable(),
        "initrd": executable(), "guest_shell": "/bin/bash", "vcpus": 1, "memory_mib": 256,
        "boot_timeout_ms": 10_000, "source_image_mib": 64, "warm_pool": null,
        "qualification_identity": null, "trust_domain": "trusted",
        "host_identity": "host-trusted",
    });
    if let (Some(fields), Some(extra)) = (backend.as_object_mut(), extra.as_object()) {
        fields.extend(extra.clone());
    }
    backend
}

fn firecracker_config(backend: Value, cache_runner: Option<&str>) -> Config {
    let cache = cache_runner.map(|runner| json!({
            "directory": "/srv/kiln/cache", "maximum_entry_bytes": 1024, "maximum_total_bytes": 4096,
            "maximum_entries": 4, "maximum_age_seconds": 60, "maximum_files": 4,
            "policies": [{"organization": "acme", "project": "app", "runner": runner, "worker": {
                "producer": "hosted", "toolchain": "t", "platform": "linux", "inputs": ["Cargo.lock"],
                "paths": ["target"], "maximum_entry_bytes": 1024, "maximum_files": 4}}],
        }));
    serde_json::from_value(json!({
        "systemd_run": executable(), "systemctl": executable(),
        "manager_runtime_directory": "/run/user/1000", "env": executable(),
        "work_root": "/srv/kiln/work", "cache": cache,
        "runners": {"vm": backend},
        "maximum_concurrent": 2, "memory_bytes": 512 * 1_048_576_u64, "processes": 16,
        "cpu_percent": 100, "maximum_timeout_ms": 60_000, "maximum_output_bytes": 65_536,
    }))
    .unwrap_or_else(|error| unreachable!("fixture configuration parses: {error}"))
}

fn admit(config: &Config) -> Result<(), String> {
    let backend = config.runners.get("vm").unwrap_or_else(|| unreachable!());
    admit_firecracker(config, "vm", backend)
}

// r[verify kiln.microvm.confinement.observation]
#[test]
fn vmm_unit_sets_no_new_privileges() {
    let config = firecracker_config(firecracker_backend(json!({})), None);
    assert!(unit_properties(&config, 1_000, true).contains(&"NoNewPrivileges=yes".into()));
    assert!(!unit_properties(&config, 1_000, false).contains(&"NoNewPrivileges=yes".into()));
}

// r[verify kiln.hosted.microvm.admission]
// r[verify kiln.hosted.microvm.admission.scenario.bounds]
#[test]
fn firecracker_runner_admission_is_bounded_by_unit_limits_cache_and_pool() {
    assert_eq!(
        admit(&firecracker_config(firecracker_backend(json!({})), None)),
        Ok(())
    );
    let pooled = json!({"warm_pool": {"directory": "/srv/kiln/pool", "slots": 2}});
    assert_eq!(
        admit(&firecracker_config(firecracker_backend(pooled), None)),
        Ok(())
    );
    for rejected in [
        json!({"memory_mib": 512}),
        json!({"vcpus": 13}),
        json!({"boot_timeout_ms": 60_000}),
        json!({"warm_pool": {"directory": "/srv/kiln/pool", "slots": 3}}),
        json!({"warm_pool": {"directory": "/srv/kiln/work/pool", "slots": 1}}),
        json!({"qualification_identity": "not-a-blake3"}),
    ] {
        let config = firecracker_config(firecracker_backend(rejected.clone()), None);
        assert!(admit(&config).is_err(), "{rejected}");
    }
    let cached = firecracker_config(firecracker_backend(json!({})), Some("vm"));
    assert_eq!(admit(&cached), Ok(()));
    let unknown =
        serde_json::from_value::<Backend>(firecracker_backend(json!({"network_interfaces": []})));
    assert!(unknown.is_err(), "unknown backend fields are rejected");
}

// r[verify kiln.hosted.microvm.debug_hold.policy]
// r[verify kiln.hosted.microvm.debug_hold.policy.scenario.bounds]
// r[verify kiln.hosted.microvm.debug_hold.policy.scenario.disabled]
#[test]
fn debug_hold_is_bounded_and_absent_keeps_the_configuration_identity() {
    let plain = firecracker_config(firecracker_backend(json!({})), None);
    let reserialized: Config = serde_json::from_value(
        serde_json::to_value(&plain).unwrap_or_else(|error| unreachable!("{error}")),
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    let identity = crate::identity(&plain).unwrap_or_default();
    assert_eq!(crate::identity(&reserialized).unwrap_or_default(), identity);
    assert!(
        !serde_json::to_string(&plain)
            .unwrap_or_default()
            .contains("debug_hold"),
        "an absent option is never serialized"
    );
    let enabled =
        json!({"debug_hold": {"enabled": true, "grace_seconds": 300, "max_concurrent": 2}});
    let held = firecracker_config(firecracker_backend(enabled), None);
    assert_eq!(admit(&held), Ok(()));
    assert_ne!(crate::identity(&held).unwrap_or_default(), identity);
    for rejected in [
        json!({"debug_hold": {"enabled": true, "grace_seconds": 0, "max_concurrent": 1}}),
        json!({"debug_hold": {"enabled": true, "grace_seconds": 901, "max_concurrent": 1}}),
        json!({"debug_hold": {"enabled": true, "grace_seconds": 60, "max_concurrent": 0}}),
        json!({"debug_hold": {"enabled": true, "grace_seconds": 60, "max_concurrent": 3}}),
        json!({"debug_hold": {"enabled": false, "grace_seconds": 901, "max_concurrent": 1}}),
    ] {
        let config = firecracker_config(firecracker_backend(rejected.clone()), None);
        assert!(admit(&config).is_err(), "{rejected}");
    }
    let override_field = serde_json::from_value::<Backend>(firecracker_backend(json!({
        "debug_hold": {"enabled": true, "grace_seconds": 60, "max_concurrent": 1, "allow_secrets": true}
    })));
    assert!(override_field.is_err(), "no override field exists");
    // Hold time is reserved only when a hold is possible at all.
    let policy = debug_hold_policy(held.runners.get("vm").unwrap_or_else(|| unreachable!()));
    let request: PipelineRequest = serde_json::from_value(json!({
        "project": "app", "pipeline_id": "p", "attempt_id": "a", "price_id": "x",
        "class": "c", "workspace": "w", "trust": "trusted",
    }))
    .unwrap_or_else(|error| unreachable!("{error}"));
    let grants = hold_grants(&held, "acme", &request, "vm");
    assert_eq!(
        kiln_microvm::debug_hold::reserve_ms(policy, grants),
        300_000
    );
    let hostile = PipelineRequest {
        trust: "hostile".into(),
        ..request
    };
    let grants = hold_grants(&held, "acme", &hostile, "vm");
    assert!(grants.untrusted);
    assert_eq!(kiln_microvm::debug_hold::reserve_ms(policy, grants), 0);
}

// r[verify kiln.hosted.qualification.scenario.nonclaims]
#[test]
fn firecracker_admits_hostile_only_with_an_operator_qualification_reference() {
    let unqualified: Backend = serde_json::from_value(firecracker_backend(json!({})))
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_backend(&unqualified, "trusted").is_ok());
    assert!(admit_backend(&unqualified, "hostile").is_err());
    let qualified: Backend = serde_json::from_value(firecracker_backend(
        json!({"qualification_identity": "a".repeat(64)}),
    ))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_backend(&qualified, "hostile").is_ok());
}

fn untrusted_request(attempt: &str) -> PipelineRequest {
    serde_json::from_value(json!({
            "project": "app", "pipeline_id": "ci", "attempt_id": attempt, "price_id": "standard",
            "class": "small", "workspace": "pr-7", "trust": "hostile",
            "untrusted": {"reason": "fork", "source_commit": "1".repeat(40), "approver_id": "local:operator"},
        }))
        .unwrap_or_else(|error| unreachable!("fixture request parses: {error}"))
}

// r[verify kiln.untrusted.execution]
// r[verify kiln.untrusted.execution.scenario.retry]
#[test]
fn untrusted_attempts_and_retries_get_no_secrets_token_or_cache() {
    let mut config = firecracker_config(
        firecracker_backend(json!({"untrusted_capable": true})),
        Some("vm"),
    );
    config.workload = vec![WorkloadPolicy {
        organization: "acme".into(),
        project: "app".into(),
        runner: "vm".into(),
        audience: Some("https://registry.example".into()),
        fleet: Some(crate::secrets::FleetGeneration {
            instance_id: "w1".into(),
            revision: 1,
            request_id: "p1".into(),
        }),
        secrets: vec![SecretEnvironment {
            environment: "DEPLOY_TOKEN".into(),
            name: "deploy".into(),
            revision: 1,
        }],
    }];
    // Trusted jobs keep the reviewed workload grant (secrets, audience).
    let trusted = job_grants(&config, "acme", "app", "vm", false);
    assert!(
        trusted
            .workload
            .is_some_and(|p| p.audience.is_some() && !p.secrets.is_empty())
    );
    assert!(trusted.cache);
    // The approved run and its retry attempt: no workload policy means the
    // credential step resolves no secret and mints no KILN_WORKLOAD_TOKEN,
    // and no cache restore runs, so no publication receipt can exist.
    for attempt in ["approved-1", "approved-1-retry-1"] {
        let request = untrusted_request(attempt);
        assert!(untrusted_run(&request));
        let grants = job_grants(&config, "acme", "app", "vm", request.untrusted.is_some());
        assert!(grants.workload.is_none(), "{attempt}");
        assert!(!grants.cache, "{attempt}");
        let hold = hold_grants(&config, "acme", &request, "vm");
        assert!(hold.untrusted);
    }
}

// r[verify kiln.hosted.fleet.secret_generation.scenario.selection]
#[test]
fn credential_workload_requires_exact_positive_fleet_selector() {
    let mut policy = WorkloadPolicy {
        organization: "acme".into(),
        project: "app".into(),
        runner: "vm".into(),
        audience: None,
        secrets: Vec::new(),
        fleet: None,
    };
    assert!(workload_fleet_valid(&policy));
    policy.audience = Some("https://resource.example".into());
    assert!(!workload_fleet_valid(&policy));
    policy.fleet = Some(crate::secrets::FleetGeneration {
        instance_id: "worker".into(),
        revision: 1,
        request_id: "provision".into(),
    });
    assert!(workload_fleet_valid(&policy));
    if let Some(fleet) = &mut policy.fleet {
        fleet.revision = 0;
    } else {
        unreachable!("fixture has fleet")
    }
    assert!(!workload_fleet_valid(&policy));
    if let Some(fleet) = &mut policy.fleet {
        fleet.revision = 1;
        fleet.instance_id.clear();
    } else {
        unreachable!("fixture has fleet")
    }
    assert!(!workload_fleet_valid(&policy));
    if let Some(fleet) = &mut policy.fleet {
        fleet.instance_id = "worker".into();
        fleet.request_id.clear();
    } else {
        unreachable!("fixture has fleet")
    }
    assert!(!workload_fleet_valid(&policy));
    policy.fleet = None;
    policy.audience = None;
    policy.secrets.push(SecretEnvironment {
        environment: "TOKEN".into(),
        name: "token".into(),
        revision: 1,
    });
    assert!(!workload_fleet_valid(&policy));
}

// r[verify kiln.untrusted.execution]
#[test]
fn untrusted_runs_need_a_declared_untrusted_capable_microvm_runner() {
    let request = untrusted_request("approved-1");
    let provenance = request.untrusted.as_ref();
    let declared: Backend =
        serde_json::from_value(firecracker_backend(json!({"untrusted_capable": true})))
            .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_untrusted_runner(&declared, provenance).is_ok());
    let undeclared: Backend = serde_json::from_value(firecracker_backend(json!({})))
        .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_untrusted_runner(&undeclared, provenance).is_err());
    // Trusted requests are unaffected by the declaration.
    assert!(admit_untrusted_runner(&undeclared, None).is_ok());
    let safe = kiln_microvm::host::HostFacts::observed(
        "6.18.56",
        "",
        &std::collections::BTreeMap::new(),
        false,
        false,
        Some(true),
        Some(false),
        Some(0),
        true,
    );
    assert!(admit_untrusted_host(&declared, &safe).is_ok());
    let mut unsafe_host = safe.clone();
    unsafe_host.smt_active = true;
    assert!(admit_untrusted_host(&declared, &unsafe_host).is_err());
    let overridden: Backend = serde_json::from_value(firecracker_backend(json!({
        "untrusted_capable": true,
        "host_preflight_override": "operator accepted test host"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_untrusted_host(&overridden, &unsafe_host).is_ok());
    let e = Executable {
        path: "/missing".into(),
        blake3: blake3_id("0"),
    };
    let namespaces = Backend::Namespaces {
        unshare: e.clone(),
        jq: e.clone(),
        mount: e.clone(),
        shell: e,
        runtime_roots: vec!["/nix/store".into()],
        network: None,
    };
    assert!(admit_untrusted_runner(&namespaces, provenance).is_err());
    let mut forged = untrusted_request("approved-1");
    if let Some(untrusted) = forged.untrusted.as_mut() {
        untrusted.source_commit = "HEAD".into();
    }
    assert!(admit_untrusted_runner(&declared, forged.untrusted.as_ref()).is_err());
    // The declaration is omitted from configuration bytes when absent.
    let encoded = serde_json::to_value(&undeclared).unwrap_or_default();
    assert!(encoded.get("untrusted_capable").is_none());
    let trusted: PipelineRequest = serde_json::from_value(json!({
        "project": "app", "pipeline_id": "ci", "attempt_id": "a", "price_id": "standard",
        "class": "small", "workspace": "w", "trust": "trusted",
    }))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(!untrusted_run(&trusted));
    assert_eq!(
        serde_json::to_string(&trusted).unwrap_or_default(),
        r#"{"project":"app","pipeline_id":"ci","attempt_id":"a","price_id":"standard","class":"small","workspace":"w","trust":"trusted"}"#
    );
}

fn namespace_step(name: &str, exit_code: i32, stdout: &str, stderr: &str) -> StepObservation {
    // The facts run_step derives from a finished `systemd-run` process.
    step_observation(
        ProcessFacts {
            name,
            exited: true,
            timed_out: false,
            cancelled: false,
            exit_code: Some(exit_code),
            signal: None,
            stdout: stdout.into(),
            stderr: stderr.into(),
            stdout_truncated: false,
            stderr_truncated: false,
            elapsed_ms: 41,
            cleaned: true,
        },
        true,
        None,
    )
}

fn receipt(steps: Vec<StepObservation>, state: &str, extra: Value) -> Value {
    let steps: Vec<Value> = steps.into_iter().map(|step| step.value).collect();
    json!({"attempt_id": "a", "pipeline": "p", "state": state, "elapsed_ms": 999,
            "jobs": [{"job": "build", "state": state, "steps": steps, "cache": {"outcome": "disabled_unconfigured"}, "microvm": extra},
                     {"job": "after", "state": "skipped_dependency"}]})
}

// r[verify kiln.hosted.microvm.equivalence]
#[test]
fn namespace_and_microvm_observations_share_one_canonical_outcome() {
    use kiln_microvm::protocol::StepReport;
    let namespace = receipt(
        vec![
            namespace_step(
                "read",
                0,
                "readme=hello\n",
                "Running as unit: kiln-hosted-1.service\n",
            ),
            namespace_step("fail", 3, "before-failure\n", ""),
        ],
        "failed",
        Value::Null,
    );
    let reports = [
        StepReport {
            index: 0,
            exit_code: Some(0),
            signal: None,
            timed_out: false,
            stdout: "readme=hello\n".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            elapsed_ms: 7,
        },
        StepReport {
            index: 1,
            exit_code: Some(3),
            signal: None,
            timed_out: false,
            stdout: "before-failure\n".into(),
            stderr: String::new(),
            stdout_truncated: false,
            stderr_truncated: false,
            elapsed_ms: 2,
        },
    ];
    let guest_steps: Vec<(String, kiln_microvm::protocol::GuestStep)> = ["read", "fail"]
        .iter()
        .map(|name| {
            let step = kiln_microvm::protocol::guest_step(
                "/bin/bash",
                true,
                "true",
                ".",
                &BTreeMap::new(),
                1024,
            )
            .unwrap_or_else(|error| unreachable!("{error}"));
            ((*name).to_owned(), step)
        })
        .collect();
    let microvm_steps =
        crate::microvm::observations_for_reports(&guest_steps, &reports, None, true, false);
    let microvm = receipt(
        microvm_steps,
        "failed",
        json!({"boot": "restore", "ready_ms": 56}),
    );
    let identity = canonical_outcome(&namespace).unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(canonical_outcome(&microvm), Ok(identity.clone()));

    let changed = receipt(
        vec![
            namespace_step("read", 0, "readme=other\n", ""),
            namespace_step("fail", 3, "before-failure\n", ""),
        ],
        "failed",
        Value::Null,
    );
    assert_ne!(canonical_outcome(&changed), Ok(identity.clone()));
    let exit = receipt(
        vec![
            namespace_step("read", 0, "readme=hello\n", ""),
            namespace_step("fail", 4, "before-failure\n", ""),
        ],
        "failed",
        Value::Null,
    );
    assert_ne!(canonical_outcome(&exit), Ok(identity.clone()));
    let interrupted = crate::microvm::observations_for_reports(
        &guest_steps,
        reports.get(..1).unwrap_or_default(),
        Some("guest boot deadline elapsed"),
        true,
        false,
    );
    assert_ne!(
        canonical_outcome(&receipt(interrupted, "failed", Value::Null)),
        Ok(identity)
    );
}
#[test]
fn untrusted_and_workload_runners_cannot_share_a_trust_domain() {
    let untrusted: Backend = serde_json::from_value(firecracker_backend(json!({
        "untrusted_capable": true,
        "trust_domain": "shared",
        "host_identity": "host-shared"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    let trusted: Backend = serde_json::from_value(firecracker_backend(json!({
        "trust_domain": "shared",
        "host_identity": "host-shared"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    let runners = std::collections::BTreeMap::from([
        ("untrusted".to_string(), untrusted.clone()),
        ("trusted".to_string(), trusted.clone()),
    ]);
    let workload = vec![WorkloadPolicy {
        organization: "acme".into(),
        project: "app".into(),
        runner: "trusted".into(),
        audience: None,
        secrets: Vec::new(),
        fleet: None,
    }];
    assert!(validate_trust_domains(&runners, &workload).is_err());
    let mut separated = runners.clone();
    separated.insert(
        "trusted".into(),
        serde_json::from_value(firecracker_backend(json!({
            "trust_domain": "trusted",
            "host_identity": "host-trusted"
        })))
        .unwrap_or_else(|error| unreachable!("{error}")),
    );
    assert!(validate_trust_domains(&separated, &workload).is_ok());
    let mut same_host = separated.clone();
    same_host.insert(
        "trusted".into(),
        serde_json::from_value(firecracker_backend(json!({
            "trust_domain": "trusted",
            "host_identity": "host-shared"
        })))
        .unwrap_or_else(|error| unreachable!("{error}")),
    );
    assert!(validate_trust_domains(&same_host, &workload).is_err());
    let missing: Backend = serde_json::from_value(firecracker_backend(json!({
        "untrusted_capable": true,
        "trust_domain": null,
        "host_identity": "host-u"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(
        validate_trust_domains(
            &std::collections::BTreeMap::from([("untrusted".into(), missing)]),
            &workload
        )
        .is_err()
    );
}
#[test]
fn placement_ledger_rejects_cross_attempt_trust_overlap() {
    let config = firecracker_config(firecracker_backend(json!({})), None);
    let db = rusqlite::Connection::open_in_memory().unwrap_or_else(|error| unreachable!("{error}"));
    db.execute_batch(
            "CREATE TABLE hosted_execution(org TEXT,attempt TEXT,state TEXT);             CREATE TABLE hosted_microvm_placement(org TEXT,attempt TEXT,job TEXT,host TEXT,trust_domain TEXT,class TEXT,started_ms INTEGER);",
        )
        .unwrap_or_else(|error| unreachable!("{error}"));
    db.execute(
        "INSERT INTO hosted_execution VALUES('acme','prior','running')",
        [],
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    db.execute(
            "INSERT INTO hosted_microvm_placement VALUES('acme','prior','job',?1,'trusted','workload',1)",
            params![crate::microvm::physical_host_identity()],
        )
        .unwrap_or_else(|error| unreachable!("{error}"));
    let plan = crate::pipelines::CompiledPipeline {
        schema: "kiln.pipeline.v1".into(),
        identity: "0".repeat(64),
        name: "app".into(),
        triggers: Vec::new(),
        schedules: std::collections::BTreeMap::new(),
        jobs: vec![crate::pipelines::CompiledJob {
            kind: None,
            unikernel: None,
            id: "job".into(),
            source_job: "job".into(),
            needs: Vec::new(),
            runner: "vm".into(),
            matrix: std::collections::BTreeMap::new(),
            steps: Vec::new(),
            timeout_ms: 1000,
        }],
    };
    assert!(
        reserve_placements(
            &db,
            PlacementScope {
                organization: "acme",
                attempt: "next",
                project: "app"
            },
            &plan,
            &config,
            true,
            2
        )
        .is_err()
    );
    db.execute(
        "UPDATE hosted_execution SET state='unknown' WHERE org='acme' AND attempt='prior'",
        [],
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(
        reserve_placements(
            &db,
            PlacementScope {
                organization: "other-org",
                attempt: "next",
                project: "app"
            },
            &plan,
            &config,
            true,
            3
        )
        .is_err()
    );
    db.execute(
        "UPDATE hosted_execution SET state='succeeded' WHERE org='acme' AND attempt='prior'",
        [],
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(
        reserve_placements(
            &db,
            PlacementScope {
                organization: "other-org",
                attempt: "next",
                project: "app"
            },
            &plan,
            &config,
            true,
            4
        )
        .is_ok()
    );
}
#[test]
fn cpu_affinity_is_bounded_and_duplicate_free() {
    assert!(valid_cpu_affinity("0"));
    assert!(valid_cpu_affinity("0-3,8,10-11"));
    assert!(!valid_cpu_affinity(""));
    assert!(!valid_cpu_affinity("3-1"));
    assert!(!valid_cpu_affinity("0-3,3"));
    assert!(!valid_cpu_affinity("4096"));
    assert!(!valid_cpu_affinity("a"));
    assert!(!valid_cpu_affinity("0,,1"));
}
#[test]
fn backend_capabilities_drive_admission_declarations() {
    let backend: Backend = serde_json::from_value(firecracker_backend(json!({})))
        .unwrap_or_else(|error| unreachable!("{error}"));
    let capabilities = backend_capabilities(&backend);
    assert_eq!(capabilities.network, NetworkCapability::NoDevice);
    assert!(capabilities.snapshot);
    assert!(capabilities.per_job);
    assert!(capabilities.arch.contains(&"x86_64"));
}
#[test]
fn explicit_guest_network_requests_are_refused() {
    let backend: Backend = serde_json::from_value(firecracker_backend(json!({
        "network": "tap"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(backend_declared_network(&backend), Some("tap"));
    assert!(admit_backend(&backend, "trusted").is_err());
    let backend: Backend = serde_json::from_value(firecracker_backend(json!({
        "network": "none"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    assert!(admit_backend(&backend, "trusted").is_ok());
}
#[test]
fn snapshot_capability_refuses_warm_pools() {
    let backend: Backend = serde_json::from_value(firecracker_backend(json!({})))
        .unwrap_or_else(|error| unreachable!("{error}"));
    let capabilities = backend_capabilities(&backend);
    assert!(admit_snapshot(&capabilities, true).is_ok());
    let unsupported = Capabilities {
        snapshot: false,
        ..capabilities
    };
    assert!(admit_snapshot(&unsupported, true).is_err());
    assert!(admit_snapshot(&unsupported, false).is_ok());
}
#[test]
fn cloud_hypervisor_runner_declares_phase_one_capabilities() {
    let executable = Executable {
        path: "/missing".into(),
        blake3: blake3_id("0"),
    };
    let image = Image {
        path: "/missing".into(),
        blake3: blake3_id("0"),
    };
    let backend = Backend::CloudHypervisor {
        cloud_hypervisor: executable,
        kernel: image.clone(),
        initrd: image,
        guest_shell: "/bin/bash".into(),
        vcpus: 1,
        memory_mib: 256,
        boot_timeout_ms: 10_000,
        source_image_mib: 64,
        qualification_identity: None,
        warm_pool: None,
        network: None,
        version: Some("53.0".into()),
        cpu_affinity: None,
    };
    let capabilities = backend_capabilities(&backend);
    assert_eq!(capabilities.network, NetworkCapability::NoDevice);
    assert!(capabilities.snapshot);
    assert!(capabilities.admits_arch("x86_64"));
    assert!(crate::microvm::Runner::from_cloud_hypervisor(&backend).is_some());
}
#[test]
fn untrusted_and_workload_runners_cannot_share_a_cache_partition() {
    let untrusted: Backend = serde_json::from_value(firecracker_backend(json!({
        "untrusted_capable": true,
        "trust_domain": "untrusted",
        "host_identity": "host-u",
        "cache_partition": "shared"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    let trusted: Backend = serde_json::from_value(firecracker_backend(json!({
        "trust_domain": "trusted",
        "host_identity": "host-t",
        "cache_partition": "shared"
    })))
    .unwrap_or_else(|error| unreachable!("{error}"));
    let runners = std::collections::BTreeMap::from([
        ("untrusted".to_string(), untrusted),
        ("trusted".to_string(), trusted),
    ]);
    let workload = vec![WorkloadPolicy {
        organization: "acme".into(),
        project: "app".into(),
        runner: "trusted".into(),
        audience: None,
        secrets: Vec::new(),
        fleet: None,
    }];
    assert!(validate_trust_domains(&runners, &workload).is_err());
}
#[test]
fn cache_partition_labels_require_resctrl() {
    assert!(cache_partition_admitted(None, false));
    assert!(cache_partition_admitted(Some("l3-a"), true));
    assert!(!cache_partition_admitted(Some("l3-a"), false));
}
#[test]
fn unikernel_admits_only_no_network_trusted_execution() {
    let backend = |network| Backend::Unikernel {
        firecracker: Executable {
            path: "/nix/store/example/firecracker".into(),
            blake3: blake3_id("0"),
        },
        kernel: Image {
            path: "/nix/store/example/unikraft".into(),
            blake3: blake3_id("1"),
        },
        project: "unikraft".into(),
        version: "a4c494e80141bd402961c7d96150dd218c79db37".into(),
        vcpus: 1,
        memory_mib: 128,
        network,
    };
    assert!(admit_backend(&backend(None), "trusted").is_ok());
    assert!(admit_backend(&backend(Some("none".into())), "trusted").is_ok());
    assert!(admit_backend(&backend(Some("tap".into())), "trusted").is_err());
    assert!(admit_backend(&backend(None), "hostile").is_err());
}
