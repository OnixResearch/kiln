//! Shadow isolation admission: `kiln/ci-shadow` is admitted only under a valid
//! `ShadowIsolationPolicy`, `kiln/ci` never carries one, and the Nickel profile
//! builder agrees with Rust admission.

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use kiln_ci_core::parity_cutover::{ShadowCacheAccess, ShadowEffectsPolicy, ShadowIsolationPolicy};
use kiln_types::ContentId;
use tempfile::TempDir;

use crate::events::VerifiedEvent;
use crate::profile::{AdmittedGithubConfig, GithubConfig, admit_config};
use crate::server::open_store;
use crate::service::{GithubService, PublicationPhase, RunPhase, plan_event};
use crate::status::{
    GithubStatusClient, StatusConfig, StatusPlan, StatusState, admit_plan_for_config,
    admit_status_config, plan_status,
};

const SHADOW: &str = "kiln/ci-shadow";

fn shadow_status() -> StatusConfig {
    StatusConfig {
        owner: "octocat".into(),
        repository: "hello-world".into(),
        context: SHADOW.into(),
        shadow_isolation: Some(ShadowIsolationPolicy::reviewed_default()),
        maximum_response_bytes: 65_536,
        maximum_pages: 2,
        timeout_ms: 500,
    }
}

fn production_status() -> StatusConfig {
    StatusConfig {
        context: "kiln/ci".into(),
        shadow_isolation: None,
        ..shadow_status()
    }
}

fn code(result: kiln_provider_api::PortResult<()>) -> String {
    match result {
        Err(kiln_provider_api::PortFailure::Domain(diagnostic)) => diagnostic.code,
        other => format!("unexpected: {other:?}"),
    }
}

fn mutated(change: impl FnOnce(&mut ShadowIsolationPolicy)) -> StatusConfig {
    let mut policy = ShadowIsolationPolicy::reviewed_default();
    change(&mut policy);
    StatusConfig {
        shadow_isolation: Some(policy),
        ..shadow_status()
    }
}

// r[verify kiln.github.status]
#[test]
fn shadow_context_is_admitted_only_with_a_valid_isolation_policy() {
    assert!(admit_status_config(&shadow_status()).is_ok());
    assert!(admit_status_config(&production_status()).is_ok());

    let unisolated = StatusConfig {
        shadow_isolation: None,
        ..shadow_status()
    };
    assert_eq!(
        code(admit_status_config(&unisolated)),
        "github_status_shadow_unisolated"
    );
}

#[test]
fn production_context_never_carries_a_shadow_policy() {
    let mixed = StatusConfig {
        shadow_isolation: Some(ShadowIsolationPolicy::reviewed_default()),
        ..production_status()
    };
    assert_eq!(
        code(admit_status_config(&mixed)),
        "github_status_shadow_mixed"
    );
    let other = StatusConfig {
        context: "kiln".into(),
        ..mixed
    };
    assert_eq!(
        code(admit_status_config(&other)),
        "github_status_shadow_mixed"
    );
}

#[test]
fn unisolated_policies_are_rejected_fail_closed() {
    let cases: [(&str, StatusConfig); 7] = [
        (
            "writable cache",
            mutated(|policy| policy.cache_access = ShadowCacheAccess::ReadWrite),
        ),
        (
            "production effects enabled",
            mutated(|policy| policy.production_effects = ShadowEffectsPolicy::Enabled),
        ),
        (
            "shadow context collides with production",
            mutated(|policy| policy.shadow_context = "kiln/ci".into()),
        ),
        (
            "policy names a different shadow context",
            mutated(|policy| policy.shadow_context = "kiln/ci-shadow-2".into()),
        ),
        (
            "gc root collides with production",
            mutated(|policy| {
                policy.shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln/shadow".into();
            }),
        ),
        (
            "gc root collides with legacy",
            mutated(|policy| {
                policy.shadow_gc_root_prefix = "/var/www/buildbot/nix-outputs/shadow".into();
            }),
        ),
        (
            "legacy context collides with production",
            mutated(|policy| policy.legacy_context = "kiln/ci".into()),
        ),
    ];
    for (name, config) in cases {
        assert_eq!(
            code(admit_status_config(&config)),
            "github_status_shadow_isolation",
            "{name}"
        );
    }
}

#[test]
fn status_planning_and_the_client_refuse_unisolated_shadow_configs() {
    let run = ContentId::from_blake3_hex("b".repeat(64)).unwrap_or_else(|_| unreachable!());
    let revision = "a".repeat(40);
    let plan = plan_status(
        &shadow_status(),
        &revision,
        run.clone(),
        StatusState::Pending,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(plan.context, SHADOW);
    assert!(admit_plan_for_config(&shadow_status(), &plan).is_ok());

    let unisolated = StatusConfig {
        shadow_isolation: None,
        ..shadow_status()
    };
    assert!(plan_status(&unisolated, &revision, run.clone(), StatusState::Pending).is_err());
    assert!(admit_plan_for_config(&unisolated, &plan).is_err());
    // A shadow plan never rides a production configuration, and vice versa.
    assert!(admit_plan_for_config(&production_status(), &plan).is_err());
    let production_plan = StatusPlan {
        context: "kiln/ci".into(),
        ..plan
    };
    assert!(admit_plan_for_config(&shadow_status(), &production_plan).is_err());

    let token = crate::secret::ResolvedSecret::from_bytes(b"fixture-token".to_vec())
        .unwrap_or_else(|_| unreachable!());
    let rejected = GithubStatusClient::new_fixture(unisolated, token, "http://127.0.0.1:9");
    assert_eq!(
        code(rejected.map(|_| ())),
        "github_status_shadow_unisolated"
    );
}

fn shadow_config(root: &TempDir) -> GithubConfig {
    let mut config = super::config(root);
    config.status.context = SHADOW.into();
    config.status.shadow_isolation = Some(ShadowIsolationPolicy::reviewed_default());
    config
}

#[test]
fn profile_admission_enforces_isolation_for_the_shadow_context() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    assert!(admit_config(shadow_config(&root)).is_ok());

    let mut unisolated = shadow_config(&root);
    unisolated.status.shadow_isolation = None;
    assert!(admit_config(unisolated).is_err());

    let mut writable = shadow_config(&root);
    if let Some(policy) = writable.status.shadow_isolation.as_mut() {
        policy.cache_access = ShadowCacheAccess::ReadWrite;
    }
    assert!(admit_config(writable).is_err());

    let mut mixed = super::config(&root);
    mixed.status.shadow_isolation = Some(ShadowIsolationPolicy::reviewed_default());
    assert!(admit_config(mixed).is_err());
}

fn reserve(admitted: &AdmittedGithubConfig) -> (VerifiedEvent, ContentId) {
    let event = super::event(admitted, 'a', 1);
    let record = plan_event(admitted, &event).unwrap_or_else(|_| unreachable!());
    let run = record.run_identity.clone();
    open_store(admitted)
        .unwrap_or_else(|_| unreachable!())
        .reserve(&event, record)
        .unwrap_or_else(|_| unreachable!());
    (event, run)
}

#[test]
fn shadow_service_publishes_only_the_isolated_shadow_context() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let admitted = admit_config(shadow_config(&root)).unwrap_or_else(|_| unreachable!());
    let (_event, run) = reserve(&admitted);
    let remote = Arc::new(Mutex::new(super::Remote::default()));
    let mut service = super::service(&admitted, remote, false, false, false);
    service.tick().unwrap_or_else(|_| unreachable!());
    let record = open_store(&admitted)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert!(!record.statuses.is_empty());
    for status in &record.statuses {
        assert_eq!(status.plan.context, SHADOW);
    }
    assert!(
        record
            .statuses
            .iter()
            .any(|status| status.phase == PublicationPhase::Published)
    );
}

#[test]
fn service_refuses_to_publish_a_shadow_plan_without_an_isolated_configuration() {
    let root = TempDir::new().unwrap_or_else(|_| unreachable!());
    let shadow = admit_config(shadow_config(&root)).unwrap_or_else(|_| unreachable!());
    let (_event, run) = reserve(&shadow);
    // Same replay store, but the service config is production `kiln/ci`.
    let production = admit_config(super::config(&root)).unwrap_or_else(|_| unreachable!());
    let workflow = super::Workflow {
        profile: shadow.lattice.provider.clone(),
        remote: Arc::new(Mutex::new(super::Remote::default())),
        ambiguous: false,
        stale: false,
        unavailable: false,
    };
    let mut service = GithubService::new(
        workflow,
        super::Publisher::default(),
        open_store(&shadow).unwrap_or_else(|_| unreachable!()),
        production.config().clone(),
    );
    assert!(service.tick().is_err());
    let record = open_store(&shadow)
        .unwrap_or_else(|_| unreachable!())
        .load(&run)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    assert_ne!(record.phase, RunPhase::Terminal);
    assert!(
        record
            .statuses
            .iter()
            .all(|status| status.phase != PublicationPhase::Published)
    );
}

// ---------------------------------------------------------------------------
// Nickel profile builder: positive and negative export checks.
// ---------------------------------------------------------------------------

const BASE_INPUT: &str = r#"
let Secret = {
  program_path = "/fixture/secretspec",
  program_blake3 = "1111111111111111111111111111111111111111111111111111111111111111",
  project_root = "/fixture/secrets",
  profile = "fixture",
  provider = null,
  secret_key = "WEBHOOK_SECRET",
} in
let base = {
  owner = "example",
  repository = "project",
  repository_id = 42,
  replay_database_path = "/fixture/github.sqlite",
  webhook_secret = Secret,
  status_secret = Secret & { secret_key | force = "STATUS_TOKEN" },
  workflow = {
    socket_path = "/fixture/lattice.sock",
    allowed_user_ids = [1000],
    transport_limits = {
      maximum_frame_bytes = 33554432,
      maximum_log_bytes = 16777216,
      maximum_connections = 16,
      read_deadline_milliseconds = 30000,
      write_deadline_milliseconds = 30000,
    },
    adapter_limits = { maximum_request_bytes = 1048576, maximum_response_bytes = 16777216 },
    policy_id = "github-ci-fixture",
    provider_profile_id = "lattice-v1",
    platform = "linux-x86_64",
    nodes = [{
      id = "test",
      kind = "test",
      effect_class = "test",
      adapter_kind = "local",
      operation_identity = "1111111111111111111111111111111111111111111111111111111111111111",
    }],
    edges = [],
    controls = { cancel = true, pause = false, resume = false },
    bounds = {
      max_nodes = 256,
      max_edges = 1024,
      max_log_references = 256,
      max_log_read_bytes = 1048576,
      max_total_log_bytes = 16777216,
    },
  },
} in
let policy = {
  shadow_context = "kiln/ci-shadow",
  legacy_context = "buildbot/nix-build",
  production_context = "kiln/ci",
  shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln-shadow",
  legacy_gc_root_prefixes = [
    "/var/www/buildbot/nix-outputs",
    "/nix/var/nix/gcroots/per-user/buildbot",
  ],
  production_gc_root_prefix = "/nix/var/nix/gcroots/kiln",
  cache_access = "read_only",
  production_effects = "disabled",
} in
"#;

fn nickel_available() -> bool {
    Command::new("nickel")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Export `make (base & { extra })`; `Err` carries the Nickel diagnostic.
fn export(directory: &Path, name: &str, extra: &str) -> Result<serde_json::Value, String> {
    let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/github-ci.ncl");
    let source = format!(
        "let make = import \"{}\" in\n{BASE_INPUT}\nmake (base & {{ {extra} }})\n",
        config.display()
    );
    let path = directory.join(format!("{name}.ncl"));
    std::fs::write(&path, source).unwrap_or_else(|_| unreachable!());
    let output = Command::new("nickel")
        .args(["export", "--format", "json"])
        .arg(&path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())
}

#[test]
fn nickel_profile_exports_the_isolated_shadow_profile_and_rust_admits_it() {
    if !nickel_available() {
        eprintln!("nickel not on PATH; skipping Nickel export checks");
        return;
    }
    let directory = TempDir::new().unwrap_or_else(|_| unreachable!());
    let shadow = export(
        directory.path(),
        "shadow",
        "status_context = \"kiln/ci-shadow\", shadow_isolation = policy",
    )
    .unwrap_or_else(|error| unreachable!("{error}"));
    let config: GithubConfig =
        serde_json::from_value(shadow).unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(config.status.context, SHADOW);
    assert_eq!(
        config.status.shadow_isolation,
        Some(ShadowIsolationPolicy::reviewed_default())
    );
    assert!(admit_status_config(&config.status).is_ok());

    let production =
        export(directory.path(), "production", "").unwrap_or_else(|error| unreachable!("{error}"));
    let config: GithubConfig =
        serde_json::from_value(production).unwrap_or_else(|error| unreachable!("{error}"));
    assert_eq!(config.status.context, "kiln/ci");
    assert_eq!(config.status.shadow_isolation, None);
    assert!(admit_status_config(&config.status).is_ok());
}

#[test]
fn nickel_profile_rejects_unisolated_shadow_profiles() {
    if !nickel_available() {
        eprintln!("nickel not on PATH; skipping Nickel export checks");
        return;
    }
    let directory = TempDir::new().unwrap_or_else(|_| unreachable!());
    let shadow = "status_context = \"kiln/ci-shadow\"";
    let isolated = |change: &str| format!("{shadow}, shadow_isolation = policy & {{ {change} }}");
    let cases: [(&str, String); 9] = [
        ("shadow context without isolation", shadow.to_owned()),
        (
            "production context with isolation",
            "shadow_isolation = policy".to_owned(),
        ),
        (
            "writable cache",
            isolated("cache_access | force = \"read_write\""),
        ),
        (
            "production effects enabled",
            isolated("production_effects | force = \"enabled\""),
        ),
        (
            "shadow context collides with production",
            isolated("shadow_context | force = \"kiln/ci\""),
        ),
        (
            "gc root inside production prefix",
            isolated("shadow_gc_root_prefix | force = \"/nix/var/nix/gcroots/kiln/shadow\""),
        ),
        (
            "gc root inside legacy prefix",
            isolated("shadow_gc_root_prefix | force = \"/var/www/buildbot/nix-outputs/shadow\""),
        ),
        (
            "legacy context collides with production",
            isolated("legacy_context | force = \"kiln/ci\""),
        ),
        (
            "attribute context",
            "status_context = \"kiln/ci/checks.test\"".to_owned(),
        ),
    ];
    for (index, (name, extra)) in cases.iter().enumerate() {
        let error = export(directory.path(), &format!("case{index}"), extra)
            .err()
            .unwrap_or_else(|| unreachable!("{name} must be rejected by the Nickel contract"));
        assert!(
            error.contains("contract broken"),
            "{name} must fail a contract, not a syntax error: {error}"
        );
    }
}
