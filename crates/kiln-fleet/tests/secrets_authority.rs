//! End-to-end tests for the Kiln Secret Authority:
//! - HTTP `/v1/secrets/*` lifecycle (put -> fetch -> unauthorized unit denied ->
//!   machine spoof denied -> rotate -> list metadata zero-leak -> revoke machine ->
//!   denied -> restore machine -> allowed -> audit log verified)
//! - Direct-LAN Iroh ALPN `/onix/secrets/1` (Ed25519 peer authentication,
//!   anti-spoofing, least-privilege ALPN scope, unknown peer rejection, instant revocation)
//! - `kiln-fleet secrets` CLI subcommands (`put`, `rotate`, `list`, `audit`,
//!   `revoke-machine`, `restore-machine`, `fetch`) against a live HTTP server.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use iroh::SecretKey;
use kiln_fleet::api::Service;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::http::Request;
use kiln_fleet::server::{IrohFleetClient, IrohFleetServer, IrohServerConfig};
use kiln_fleet_core::iroh_peer::{IrohEndpointId, TransportPolicy};
use kiln_secrets_core::{ClusterKek, SecretId, SecretScope};

fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value
        .pointer(pointer)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn build_service_with_kek_and_iroh(
    dir: &tempfile::TempDir,
    iroh_peers: BTreeMap<String, String>,
    kek_hex: &str,
) -> Result<(Arc<Service>, std::path::PathBuf), String> {
    let enrollment_path = dir.path().join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::json!({
            "repositories": [],
            "actors": []
        })
        .to_string(),
    )
    .map_err(|err| err.to_string())?;

    let kek_path = dir.path().join("secrets.kek");
    std::fs::write(&kek_path, format!("{kek_hex}\n")).map_err(|err| err.to_string())?;

    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {
            "aspen2.tailnet": "aspen2",
            "aspen3.tailnet": "aspen3",
            "rogue.tailnet": "rogue"
        },
        "operators": ["britton-desktop"],
        "tailscale": dir.path().join("tailscale"),
        "implementer": {
            "database": dir.path().join("implementer.sqlite"),
            "enrollment": enrollment_path
        },
        "inventory": dir.path().join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "transport_policy": TransportPolicy::DualStack,
        "iroh_peers": iroh_peers,
        "secrets_kek_file": kek_path
    });
    let config = FleetConfig::from_json(&serde_json::to_vec(&doc).map_err(|err| err.to_string())?)?;
    Ok((
        Arc::new(Service::new(config)?),
        dir.path().join("secrets-catalog.json"),
    ))
}

fn post_json(path: &str, body: &serde_json::Value) -> Result<Request, String> {
    let mut req = Request::new(
        "POST".to_owned(),
        path.to_owned(),
        None,
        serde_json::to_vec(body).map_err(|err| err.to_string())?,
    );
    req.headers
        .push(("content-type".to_owned(), "application/json".to_owned()));
    Ok(req)
}

fn get_req(path: &str, query: Option<&str>) -> Request {
    Request::new(
        "GET".to_owned(),
        path.to_owned(),
        query.map(ToOwned::to_owned),
        Vec::new(),
    )
}

#[test]
fn http_secret_lifecycle_put_fetch_deny_rotate_revoke_restore_and_audit() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let kek = ClusterKek::from_bytes([0x5c; 32]);
    let (service, catalog_path) =
        build_service_with_kek_and_iroh(&dir, BTreeMap::new(), &kek.to_hex())?;

    let secret_v1 = "ULTRA_SECRET_PG_PASS_V1_998877";
    let secret_v2 = "ULTRA_SECRET_PG_PASS_V2_665544";

    let put_body = serde_json::json!({
        "id": "shared/postgres/password",
        "plaintext_b64": BASE64_STANDARD.encode(secret_v1.as_bytes()),
        "acl": {
            "allowed_machines": ["aspen2", "aspen3"],
            "allowed_units": ["postgres.service"],
            "max_lease_secs": 900,
            "allow_offline_cache": false
        }
    });

    // Non-operator machine cannot put secrets (403).
    let non_op = service.route("aspen3", &post_json("/v1/secrets/put", &put_body)?, 1_000);
    assert_eq!(
        non_op.status, 403,
        "non-operator put must be denied: {non_op:?}"
    );

    // Operator puts v1.
    let put1 = service.route(
        "britton-desktop",
        &post_json("/v1/secrets/put", &put_body)?,
        1_000,
    );
    assert_eq!(put1.status, 200, "operator put must succeed: {put1:?}");
    assert_eq!(at(&put1.body, "/version"), 1);
    assert_eq!(at(&put1.body, "/id_canonical"), "shared/postgres/password");
    assert!(
        at(&put1.body, "/ciphertext_blake3")
            .as_str()
            .is_some_and(|s| s.len() == 64)
    );

    // Disk catalog must NEVER contain plaintext.
    let disk_catalog = std::fs::read_to_string(&catalog_path).map_err(|err| err.to_string())?;
    assert!(
        !disk_catalog.contains(secret_v1),
        "plaintext leaked to disk catalog!"
    );

    // Authorized machine + unit fetches v1 cleanly.
    let fetch_ok = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_100,
    );
    assert_eq!(
        fetch_ok.status, 200,
        "authorized fetch failed: {fetch_ok:?}"
    );
    assert_eq!(at(&fetch_ok.body, "/version"), 1);
    assert_eq!(at(&fetch_ok.body, "/lease_secs"), 900);
    assert_eq!(at(&fetch_ok.body, "/allow_offline_cache"), false);
    let decoded = BASE64_STANDARD
        .decode(
            at(&fetch_ok.body, "/plaintext_b64")
                .as_str()
                .unwrap_or_default(),
        )
        .map_err(|err| err.to_string())?;
    assert_eq!(decoded, secret_v1.as_bytes());

    // Unauthorized unit denied (403).
    let bad_unit = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "nginx.service"
            }),
        )?,
        1_200,
    );
    assert_eq!(bad_unit.status, 403);
    assert_eq!(at(&bad_unit.body, "/code"), "secret_unauthorized");

    // Unauthorized machine denied (403).
    let bad_machine = service.route(
        "rogue",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_250,
    );
    assert_eq!(bad_machine.status, 403);
    assert_eq!(at(&bad_machine.body, "/code"), "secret_unauthorized");

    // Machine spoofing denied (403).
    let spoof = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service",
                "machine": "aspen2"
            }),
        )?,
        1_275,
    );
    assert_eq!(spoof.status, 403);
    assert_eq!(at(&spoof.body, "/code"), "secret_machine_spoof");

    // Rotate to v2 (preserving existing ACL when `acl` is omitted).
    let put2 = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/put",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "plaintext_b64": BASE64_STANDARD.encode(secret_v2.as_bytes())
            }),
        )?,
        1_300,
    );
    assert_eq!(put2.status, 200, "rotate must succeed: {put2:?}");
    assert_eq!(at(&put2.body, "/version"), 2);

    // List metadata returns version 2 + ACL + BLAKE3 commitment, ZERO ciphertext/plaintext.
    let listed = service.route("britton-desktop", &get_req("/v1/secrets", None), 1_350);
    assert_eq!(listed.status, 200);
    let listed_text = listed.body.to_string();
    assert!(!listed_text.contains(secret_v1));
    assert!(!listed_text.contains(secret_v2));
    assert!(!listed_text.contains("wrapped_dek"));
    assert_eq!(at(&listed.body, "/secrets/0/version"), 2);

    // Fetch after rotation returns v2 plaintext.
    let fetch_v2 = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_400,
    );
    assert_eq!(fetch_v2.status, 200);
    assert_eq!(at(&fetch_v2.body, "/version"), 2);
    let decoded_v2 = BASE64_STANDARD
        .decode(
            at(&fetch_v2.body, "/plaintext_b64")
                .as_str()
                .unwrap_or_default(),
        )
        .map_err(|err| err.to_string())?;
    assert_eq!(decoded_v2, secret_v2.as_bytes());

    // Revoke aspen3 -> instant denial!
    let revoke = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/revoke-machine",
            &serde_json::json!({
                "machine": "aspen3",
                "reason": "host_compromised"
            }),
        )?,
        1_500,
    );
    assert_eq!(revoke.status, 200);
    assert_eq!(at(&revoke.body, "/revoked"), true);

    let denied_revoked = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_600,
    );
    assert_eq!(denied_revoked.status, 403);
    assert_eq!(at(&denied_revoked.body, "/code"), "secret_machine_revoked");

    // aspen2 is unaffected and still fetches v2.
    let aspen2_ok = service.route(
        "aspen2",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_650,
    );
    assert_eq!(aspen2_ok.status, 200);

    // Restore aspen3 -> allowed again.
    let restore = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/restore-machine",
            &serde_json::json!({ "machine": "aspen3" }),
        )?,
        1_700,
    );
    assert_eq!(restore.status, 200);
    assert_eq!(at(&restore.body, "/was_revoked"), true);

    let restored_ok = service.route(
        "aspen3",
        &post_json(
            "/v1/secrets/fetch",
            &serde_json::json!({
                "id": "shared/postgres/password",
                "unit": "postgres.service"
            }),
        )?,
        1_800,
    );
    assert_eq!(restored_ok.status, 200);

    // Audit log captured every action and never leaked plaintext.
    let audit = service.route(
        "britton-desktop",
        &get_req("/v1/secrets/audit", Some("limit=50")),
        1_900,
    );
    assert_eq!(audit.status, 200);
    let audit_text = audit.body.to_string();
    assert!(!audit_text.contains(secret_v1));
    assert!(!audit_text.contains(secret_v2));
    assert!(audit_text.contains("unit_not_authorized"));
    assert!(audit_text.contains("machine_not_authorized"));
    assert!(audit_text.contains("machine_identity_mismatch"));
    assert!(audit_text.contains("machine_revoked"));
    assert!(audit_text.contains("revoke_machine"));
    assert!(audit_text.contains("restore_machine"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iroh_alpn_onix_secrets_v1_authenticates_peer_and_blocks_spoofing() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let kek = ClusterKek::from_bytes([0x3b; 32]);

    let server_key = SecretKey::from_bytes(&[0x01; 32]);
    let aspen3_key = SecretKey::from_bytes(&[0x02; 32]);
    let aspen2_key = SecretKey::from_bytes(&[0x03; 32]);
    let rogue_key = SecretKey::from_bytes(&[0x04; 32]);

    let aspen3_id = IrohEndpointId::from_bytes(*aspen3_key.public().as_bytes());
    let aspen2_id = IrohEndpointId::from_bytes(*aspen2_key.public().as_bytes());

    let mut iroh_peers = BTreeMap::new();
    iroh_peers.insert(aspen3_id.to_hex(), "aspen3".to_owned());
    iroh_peers.insert(aspen2_id.to_hex(), "aspen2".to_owned());

    let (service, _) = build_service_with_kek_and_iroh(&dir, iroh_peers, &kek.to_hex())?;

    // Seed two secrets: one shared for aspen3, one machine-scoped for aspen2.
    let shared_id =
        SecretId::new(SecretScope::Shared, "redis", "auth-token").map_err(|err| err.to_string())?;
    let aspen2_secret_id = SecretId::new(
        SecretScope::Machine("aspen2".to_owned()),
        "wireguard",
        "privkey",
    )
    .map_err(|err| err.to_string())?;

    let put_shared = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/put",
            &serde_json::json!({
                "id": shared_id,
                "plaintext_b64": BASE64_STANDARD.encode(b"redis-iroh-secret-v1"),
                "acl": {
                    "allowed_machines": ["aspen3"],
                    "allowed_units": ["redis.service"],
                    "max_lease_secs": 300,
                    "allow_offline_cache": true
                }
            }),
        )?,
        1_000,
    );
    assert_eq!(put_shared.status, 200);

    let put_aspen2 = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/put",
            &serde_json::json!({
                "id": aspen2_secret_id,
                "plaintext_b64": BASE64_STANDARD.encode(b"aspen2-wg-private-key"),
                "acl": {
                    "allowed_machines": [],
                    "allowed_units": ["wg-quick@wg0.service"],
                    "max_lease_secs": 600,
                    "allow_offline_cache": false
                }
            }),
        )?,
        1_001,
    );
    assert_eq!(put_aspen2.status, 200);

    let server = IrohFleetServer::bind(
        Arc::clone(&service),
        None,
        IrohServerConfig::local_direct(server_key),
    )
    .await?;
    let server_addr = server.endpoint_addr();

    let aspen3_client = IrohFleetClient::bind_local(aspen3_key).await?;
    let rogue_client = IrohFleetClient::bind_local(rogue_key).await?;

    // 1. Authorized peer aspen3 fetches over /onix/secrets/1 -> succeeds!
    let ok_resp = aspen3_client
        .fetch_secret(server_addr.clone(), &shared_id, "redis.service")
        .await?;
    assert_eq!(
        at(&ok_resp, "/status"),
        200,
        "iroh secrets fetch failed: {ok_resp}"
    );
    let decoded = BASE64_STANDARD
        .decode(at(&ok_resp, "/plaintext_b64").as_str().unwrap_or_default())
        .map_err(|err| err.to_string())?;
    assert_eq!(decoded, b"redis-iroh-secret-v1");
    assert_eq!(at(&ok_resp, "/allow_offline_cache"), true);

    // 2. aspen3 tries to spoof machine="aspen2" over /onix/secrets/1 -> blocked!
    let spoof_payload = serde_json::to_vec(&serde_json::json!({
        "id": aspen2_secret_id,
        "unit": "wg-quick@wg0.service",
        "machine": "aspen2"
    }))
    .map_err(|err| err.to_string())?;
    let spoof_resp = aspen3_client
        .fetch_secret_raw(server_addr.clone(), &spoof_payload)
        .await?;
    assert_eq!(at(&spoof_resp, "/status"), 403);
    assert_eq!(at(&spoof_resp, "/code"), "secret_machine_spoof");

    // 3. aspen3 tries to fetch aspen2's secret without spoofing -> unauthorized!
    let cross_resp = aspen3_client
        .fetch_secret(
            server_addr.clone(),
            &aspen2_secret_id,
            "wg-quick@wg0.service",
        )
        .await?;
    assert_eq!(at(&cross_resp, "/status"), 403);
    assert_eq!(at(&cross_resp, "/code"), "secret_unauthorized");

    // 4. Unknown Iroh peer (not in allowlist) -> denied fail-closed!
    let rogue_resp = rogue_client
        .fetch_secret(server_addr.clone(), &shared_id, "redis.service")
        .await?;
    assert_eq!(at(&rogue_resp, "/status"), 403);
    assert_eq!(at(&rogue_resp, "/code"), "secret_peer_unauthorized");

    // 5. Revoke aspen3 -> subsequent /onix/secrets/1 fetch immediately denied!
    let rev = service.route(
        "britton-desktop",
        &post_json(
            "/v1/secrets/revoke-machine",
            &serde_json::json!({
                "machine": "aspen3",
                "reason": "revoked_over_iroh_test"
            }),
        )?,
        2_000,
    );
    assert_eq!(rev.status, 200);

    let revoked_resp = aspen3_client
        .fetch_secret(server_addr, &shared_id, "redis.service")
        .await?;
    assert_eq!(at(&revoked_resp, "/status"), 403);
    assert_eq!(at(&revoked_resp, "/code"), "secret_machine_revoked");

    aspen3_client.close().await;
    rogue_client.close().await;
    server.shutdown().await;
    Ok(())
}

#[test]
fn cli_secrets_subcommands_end_to_end() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
    let kek = ClusterKek::from_bytes([0x6d; 32]);
    let (service, _) = build_service_with_kek_and_iroh(&dir, BTreeMap::new(), &kek.to_hex())?;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let addr = listener.local_addr().map_err(|err| err.to_string())?;

    let limits = kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
        max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
        max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
        max_connections: 32,
        header_read_timeout: std::time::Duration::from_secs(5),
        idle_timeout: std::time::Duration::from_secs(5),
        request_timeout: std::time::Duration::from_secs(10),
        graceful_shutdown_timeout: std::time::Duration::from_secs(2),
    };
    drop(listener);
    let handle = kiln_fleet::server::spawn_async_listeners(&[addr], Arc::clone(&service), limits)?;
    let bound = handle
        .local_addrs()
        .first()
        .copied()
        .ok_or_else(|| "missing bound address".to_owned())?;
    let live_url = format!("http://{bound}");

    let run_cli = |args: &[&str]| -> i32 {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        kiln_fleet::cli::main_with(&owned)
    };

    // put
    assert_eq!(
        run_cli(&[
            "secrets",
            "put",
            "--id",
            "shared/app/api-key",
            "--value",
            "cli-secret-v1",
            "--machine",
            "britton-desktop",
            "--unit",
            "app.service",
            "--max-lease-secs",
            "600",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );

    // list
    assert_eq!(
        run_cli(&["secrets", "list", "--server", &live_url]),
        kiln_fleet::cli::EXIT_OK
    );

    // fetch (as loopback britton-desktop)
    assert_eq!(
        run_cli(&[
            "secrets",
            "fetch",
            "--id",
            "shared/app/api-key",
            "--unit",
            "app.service",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );

    // rotate (preserving ACL)
    assert_eq!(
        run_cli(&[
            "secrets",
            "rotate",
            "--id",
            "shared/app/api-key",
            "--value",
            "cli-secret-v2",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );

    // revoke-machine -> subsequent fetch exits refused (1)
    assert_eq!(
        run_cli(&[
            "secrets",
            "revoke-machine",
            "--machine",
            "britton-desktop",
            "--reason",
            "cli-test-revocation",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );
    assert_eq!(
        run_cli(&[
            "secrets",
            "fetch",
            "--id",
            "shared/app/api-key",
            "--unit",
            "app.service",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_REFUSED
    );

    // restore-machine -> fetch succeeds again
    assert_eq!(
        run_cli(&[
            "secrets",
            "restore-machine",
            "--machine",
            "britton-desktop",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );
    assert_eq!(
        run_cli(&[
            "secrets",
            "fetch",
            "--id",
            "shared/app/api-key",
            "--unit",
            "app.service",
            "--server",
            &live_url,
        ]),
        kiln_fleet::cli::EXIT_OK
    );

    // audit
    assert_eq!(
        run_cli(&["secrets", "audit", "--limit", "20", "--server", &live_url]),
        kiln_fleet::cli::EXIT_OK
    );

    handle.shutdown()?;
    Ok(())
}
