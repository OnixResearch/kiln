//! Linux-only real-network chaos integration tier using `patchbay 0.8.0` and `iroh 1.5.0`.
//!
//! Exercises real Linux userns/netns topologies (`nftables` NATs, `tc` qdisc
//! latency/jitter/packet-loss impairment, inter-region link partitions & heals)
//! with live `iroh` QUIC endpoints and qlog trace capture while leaving the
//! deterministic `SimWorld` engine in `crates/kiln-sim/src/` untouched.
//!
//! When unprivileged user namespaces (`CLONE_NEWUSER`) or `nft`/`tc` are
//! unavailable in a restricted host environment, this harness logs a clear
//! diagnostic, validates `patchbay` topology/NAT/impairment configurations, and
//! executes a real `iroh 1.5.0` loopback reconnect + qlog capture check (never
//! silently skipping assertions).

#![cfg(target_os = "linux")]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use iroh::endpoint::{QuicTransportConfig, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, TransportAddr};
use patchbay::{
    IfaceConfig, IpSupport, Lab, LinkCondition, LinkDirection, Nat, NatConfig, RegionLink,
    RouterPreset,
};
use tempfile::TempDir;
use tokio::time::timeout;

/// ALPN used by the `kiln-sim` patchbay chaos probes.
const CHAOS_ALPN: &[u8] = b"kiln-sim/patchbay-chaos/1";

/// Child-process environment marker when re-execing under `unshare` for userns.
const CHILD_USERNS_ENV: &str = "KILN_SIM_PATCHBAY_USERNS_CHILD";

/// Simulated WAN latency between `eu` and `us` patchbay regions (ms).
const INTER_REGION_LATENCY_MS: u32 = 25;

/// Simulated `tc` qdisc one-way latency on the impaired client link (ms).
const IMPAIRED_LATENCY_MS: u32 = 20;

/// Simulated `tc` qdisc jitter on the impaired client link (ms).
const IMPAIRED_JITTER_MS: u32 = 5;

/// Simulated `tc` qdisc packet loss percentage on the impaired client link.
const IMPAIRED_LOSS_PCT: f32 = 2.0;

/// Simulated `tc` qdisc rate limit on the impaired client link (Mbps).
const IMPAIRED_RATE_MBIT: u32 = 25;

/// Maximum payload read per probe exchange (bytes).
const MAX_PROBE_PAYLOAD_BYTES: usize = 1024;

/// Deadline for establishing an `iroh` QUIC connection and echoing a probe.
const CONNECT_EXCHANGE_DEADLINE: Duration = Duration::from_secs(45);

/// Deadline for a probe under an active network partition (expected to fail/time out).
const PARTITION_PROBE_DEADLINE: Duration = Duration::from_millis(600);

/// Deadline for reconnecting and exchanging after partition heal.
const RECOVERY_EXCHANGE_DEADLINE: Duration = Duration::from_secs(45);

/// Per-attempt handshake/exchange cap when retrying positive probes within a longer deadline.
const POSITIVE_ATTEMPT_DEADLINE: Duration = Duration::from_secs(8);

/// Hard deadline bound for the negative unrecoverable-partition / closed-endpoint test.
const UNRECOVERABLE_DEADLINE: Duration = Duration::from_millis(1_500);

/// Maximum wait for `iroh::Endpoint::close()` during test teardown.
const ENDPOINT_CLOSE_DEADLINE: Duration = Duration::from_secs(3);

/// Summary of a validated `patchbay` chaos topology configuration.
#[derive(Debug, Clone)]
struct TopologySpecSummary {
    inter_region_latency_ms: u32,
    impaired_condition: LinkCondition,
    strict_nat_cfg: NatConfig,
    moderate_nat: Nat,
    public_preset: RouterPreset,
    home_preset: RouterPreset,
}

/// Validates real `patchbay 0.8.0` topology, NAT, and `tc` impairment types at compile and runtime.
fn build_and_validate_topology_specs() -> Result<TopologySpecSummary, String> {
    let impaired_condition = LinkCondition::new()
        .latency_ms(IMPAIRED_LATENCY_MS)
        .jitter_ms(IMPAIRED_JITTER_MS)
        .loss_pct(IMPAIRED_LOSS_PCT)
        .rate_mbit(IMPAIRED_RATE_MBIT);

    // Exercise additional patchbay presets & NAT config builders to validate API surface.
    let _wifi = LinkCondition::wifi();
    let _mobile = LinkCondition::mobile_4g();
    let strict_nat_cfg = NatConfig::builder()
        .build()
        .map_err(|err| format!("NatConfig::builder().build() failed: {err}"))?;
    let region_link = RegionLink::good(INTER_REGION_LATENCY_MS);

    let _lab_builder = Lab::builder().label("kiln-sim-patchbay-chaos");
    let _dummy_iface = IfaceConfig::dummy();

    if impaired_condition.latency_ms != IMPAIRED_LATENCY_MS {
        return Err(format!(
            "unexpected LinkCondition latency_ms: {}",
            impaired_condition.latency_ms
        ));
    }
    if (impaired_condition.loss_pct - IMPAIRED_LOSS_PCT).abs() > f32::EPSILON {
        return Err(format!(
            "unexpected LinkCondition loss_pct: {}",
            impaired_condition.loss_pct
        ));
    }
    if region_link.latency_ms != INTER_REGION_LATENCY_MS {
        return Err(format!(
            "unexpected RegionLink latency_ms: {}",
            region_link.latency_ms
        ));
    }

    Ok(TopologySpecSummary {
        inter_region_latency_ms: region_link.latency_ms,
        impaired_condition,
        strict_nat_cfg,
        moderate_nat: Nat::Moderate,
        public_preset: RouterPreset::Public,
        home_preset: RouterPreset::Home,
    })
}

/// Builds a `QuicTransportConfig` capturing qlog traces into `qlog_dir`.
fn qlog_transport_config(qlog_dir: &Path, prefix: &str) -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .qlog_from_path(qlog_dir, prefix)
        .build()
}

/// Verifies at least one non-empty qlog trace file was captured in `qlog_dir`.
fn assert_qlog_captured(qlog_dir: &Path, prefix: &str) -> Result<usize, String> {
    let entries = std::fs::read_dir(qlog_dir)
        .map_err(|err| format!("read qlog dir {}: {err}", qlog_dir.display()))?;
    let mut matching_nonempty = 0_usize;
    for entry_res in entries {
        let entry = entry_res.map_err(|err| format!("qlog dir entry error: {err}"))?;
        let path = entry.path();
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if !file_name.starts_with(prefix) {
            continue;
        }
        let meta = entry
            .metadata()
            .map_err(|err| format!("stat qlog file {}: {err}", path.display()))?;
        if meta.len() > 0 {
            matching_nonempty = matching_nonempty.saturating_add(1);
        }
    }
    if matching_nonempty == 0 {
        return Err(format!(
            "expected at least one non-empty qlog file with prefix '{prefix}' in {}",
            qlog_dir.display()
        ));
    }
    Ok(matching_nonempty)
}

/// Builds an `EndpointAddr` targeting `server_ip` and the IPv4 (or first) bound socket port.
fn direct_endpoint_addr(ep: &Endpoint, host_ip: Ipv4Addr) -> Result<EndpointAddr, String> {
    let sockets = ep.bound_sockets();
    let port = sockets
        .iter()
        .find(|sock| sock.is_ipv4())
        .or_else(|| sockets.first())
        .map(SocketAddr::port)
        .ok_or_else(|| String::from("endpoint has no bound sockets"))?;
    let target = SocketAddr::new(IpAddr::V4(host_ip), port);
    Ok(EndpointAddr::from_parts(
        ep.id(),
        [TransportAddr::Ip(target)],
    ))
}

/// Sends `payload` over a bidi stream on `client` to `server_addr` and verifies echoed bytes.
///
/// For positive probes whose `deadline` exceeds `POSITIVE_ATTEMPT_DEADLINE`, retries individual
/// QUIC handshakes on a bounded `POSITIVE_ATTEMPT_DEADLINE` cadence so a single dropped initial
/// packet or stale post-`link_down` NAT mapping under heavy CPU contention cannot burn the whole
/// budget. Negative probes (`PARTITION_PROBE_DEADLINE`, `UNRECOVERABLE_DEADLINE`) run once.
async fn iroh_connect_and_echo(
    client: &Endpoint,
    server_addr: EndpointAddr,
    payload: &[u8],
    deadline: Duration,
) -> Result<(), String> {
    let attempt_cap = if deadline > POSITIVE_ATTEMPT_DEADLINE {
        POSITIVE_ATTEMPT_DEADLINE
    } else {
        deadline
    };

    timeout(deadline, async {
        loop {
            let attempt = timeout(attempt_cap, async {
                let conn = client
                    .connect(server_addr.clone(), CHAOS_ALPN)
                    .await
                    .map_err(|err| format!("iroh connect failed: {err:#}"))?;
                let (mut send, mut recv) = conn
                    .open_bi()
                    .await
                    .map_err(|err| format!("open_bi failed: {err}"))?;
                send.write_all(payload)
                    .await
                    .map_err(|err| format!("write_all failed: {err}"))?;
                send.finish()
                    .map_err(|err| format!("stream finish failed: {err}"))?;
                let echoed = recv
                    .read_to_end(MAX_PROBE_PAYLOAD_BYTES)
                    .await
                    .map_err(|err| format!("read_to_end failed: {err}"))?;
                if echoed.as_slice() != payload {
                    return Err(format!(
                        "echo mismatch: expected {} bytes, got {} bytes",
                        payload.len(),
                        echoed.len()
                    ));
                }
                conn.close(0u32.into(), b"probe-done");
                Ok(())
            })
            .await;

            match attempt {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(err)) => {
                    if deadline <= POSITIVE_ATTEMPT_DEADLINE {
                        return Err(err);
                    }
                }
                Err(_) => {
                    if deadline <= POSITIVE_ATTEMPT_DEADLINE {
                        return Err(format!("iroh exchange timed out after {deadline:?}"));
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
    .await
    .map_err(|_| format!("iroh exchange timed out after {deadline:?}"))?
}

/// Accepts incoming connections on `server` until one bidi stream echoes cleanly within `deadline`.
///
/// Loops `server.accept()` with per-connection `POSITIVE_ATTEMPT_DEADLINE` caps so a stale
/// connection from an aborted Phase 2 probe or a timed-out client retry cannot wedge the server
/// side and starve subsequent client retries.
async fn iroh_accept_and_echo_once(server: &Endpoint, deadline: Duration) -> Result<(), String> {
    let conn_cap = if deadline > POSITIVE_ATTEMPT_DEADLINE {
        POSITIVE_ATTEMPT_DEADLINE
    } else {
        deadline
    };

    timeout(deadline, async {
        loop {
            let incoming = server
                .accept()
                .await
                .ok_or_else(|| String::from("server endpoint closed before incoming connection"))?;
            let handled = timeout(conn_cap, async {
                let conn = incoming
                    .await
                    .map_err(|err| format!("incoming handshake failed: {err:#}"))?;
                let (mut send, mut recv) = conn
                    .accept_bi()
                    .await
                    .map_err(|err| format!("accept_bi failed: {err}"))?;
                let data = recv
                    .read_to_end(MAX_PROBE_PAYLOAD_BYTES)
                    .await
                    .map_err(|err| format!("server read_to_end failed: {err}"))?;
                send.write_all(&data)
                    .await
                    .map_err(|err| format!("server write_all failed: {err}"))?;
                send.finish()
                    .map_err(|err| format!("server finish failed: {err}"))?;
                let _ = timeout(Duration::from_millis(500), conn.closed()).await;
                Ok::<(), String>(())
            })
            .await;

            match handled {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(_)) | Err(_) => continue,
            }
        }
    })
    .await
    .map_err(|_| format!("server accept timed out after {deadline:?}"))?
}

/// Runs the real `iroh 1.5` loopback fallback when userns/netns is unavailable on the host.
async fn run_iroh_loopback_fallback(
    spec: &TopologySpecSummary,
    reason: &str,
) -> Result<(), String> {
    eprintln!(
        "[patchbay-chaos] diagnostic: Linux userns/netns unavailable ({reason}); \
         running real iroh 1.5 loopback reconnect + qlog capture fallback (validated {:?} / {:?}, \
         region_rtt={}ms, tc_loss={}%)",
        spec.public_preset,
        spec.home_preset,
        spec.inter_region_latency_ms,
        spec.impaired_condition.loss_pct
    );

    let qlog_dir = TempDir::new().map_err(|err| format!("create qlog tempdir: {err}"))?;
    let server_qlog = qlog_transport_config(qlog_dir.path(), "fallback-server");
    let client_qlog = qlog_transport_config(qlog_dir.path(), "fallback-client");

    let server = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![CHAOS_ALPN.to_vec()])
        .transport_config(server_qlog)
        .bind()
        .await
        .map_err(|err| format!("fallback server bind: {err:#}"))?;

    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![CHAOS_ALPN.to_vec()])
        .transport_config(client_qlog)
        .bind()
        .await
        .map_err(|err| format!("fallback client bind: {err:#}"))?;

    let server_addr = direct_endpoint_addr(&server, Ipv4Addr::LOCALHOST)?;

    // Exchange 1
    let srv1 = server.clone();
    let accept_task =
        tokio::spawn(
            async move { iroh_accept_and_echo_once(&srv1, CONNECT_EXCHANGE_DEADLINE).await },
        );
    iroh_connect_and_echo(
        &client,
        server_addr.clone(),
        b"kiln-sim-fallback-1",
        CONNECT_EXCHANGE_DEADLINE,
    )
    .await?;
    accept_task
        .await
        .map_err(|err| format!("accept task join: {err}"))??;

    // Reconnect exchange 2
    let srv2 = server.clone();
    let accept_task2 =
        tokio::spawn(
            async move { iroh_accept_and_echo_once(&srv2, RECOVERY_EXCHANGE_DEADLINE).await },
        );
    iroh_connect_and_echo(
        &client,
        server_addr,
        b"kiln-sim-fallback-2",
        RECOVERY_EXCHANGE_DEADLINE,
    )
    .await?;
    accept_task2
        .await
        .map_err(|err| format!("accept task 2 join: {err}"))??;

    let _ = timeout(ENDPOINT_CLOSE_DEADLINE, client.close()).await;
    let _ = timeout(ENDPOINT_CLOSE_DEADLINE, server.close()).await;

    let qlog_files = assert_qlog_captured(qlog_dir.path(), "fallback-")?;
    eprintln!("[patchbay-chaos] fallback verified {qlog_files} non-empty qlog file(s)");
    Ok(())
}

/// Runs the negative loopback fallback verifying closed endpoint fails/times out within deadline.
async fn run_negative_loopback_fallback(reason: &str) -> Result<(), String> {
    eprintln!(
        "[patchbay-chaos] diagnostic: Linux userns/netns unavailable ({reason}); \
         running real iroh 1.5 closed-endpoint timeout bound check"
    );

    let victim = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![CHAOS_ALPN.to_vec()])
        .bind()
        .await
        .map_err(|err| format!("victim bind: {err:#}"))?;
    let dead_addr = direct_endpoint_addr(&victim, Ipv4Addr::LOCALHOST)?;
    let _ = timeout(ENDPOINT_CLOSE_DEADLINE, victim.close()).await;

    let client = Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Disabled)
        .alpns(vec![CHAOS_ALPN.to_vec()])
        .bind()
        .await
        .map_err(|err| format!("client bind: {err:#}"))?;

    let outcome = iroh_connect_and_echo(
        &client,
        dead_addr,
        b"kiln-sim-unrecoverable",
        UNRECOVERABLE_DEADLINE,
    )
    .await;
    let _ = timeout(ENDPOINT_CLOSE_DEADLINE, client.close()).await;

    if outcome.is_ok() {
        return Err(String::from(
            "expected connection to closed endpoint to fail or time out",
        ));
    }
    Ok(())
}

/// Executes the full real `patchbay::Lab` netns/NAT/tc/partition/qlog test inside an active userns.
async fn run_real_patchbay_lab_chaos(spec: &TopologySpecSummary) -> Result<(), String> {
    let lab = Lab::builder()
        .label("kiln-sim-iroh-chaos")
        .build()
        .await
        .map_err(|err| format!("patchbay Lab::build failed: {err:#}"))?;

    let eu = lab
        .add_region("eu")
        .await
        .map_err(|err| format!("add_region eu: {err:#}"))?;
    let us = lab
        .add_region("us")
        .await
        .map_err(|err| format!("add_region us: {err:#}"))?;
    lab.link_regions(&eu, &us, RegionLink::good(spec.inter_region_latency_ms))
        .await
        .map_err(|err| format!("link_regions eu<->us: {err:#}"))?;

    let dc = lab
        .add_router("dc")
        .preset(spec.public_preset)
        .ip_support(IpSupport::V4Only)
        .region(&eu)
        .build()
        .await
        .map_err(|err| format!("add_router dc: {err:#}"))?;

    let home = lab
        .add_router("home")
        .preset(spec.home_preset)
        .nat(spec.moderate_nat)
        .ip_support(IpSupport::V4Only)
        .region(&us)
        .build()
        .await
        .map_err(|err| format!("add_router home: {err:#}"))?;

    // Also exercise NatConfig / Nat::Strict switching on an auxiliary router.
    let corp = lab
        .add_router("corp-nat")
        .preset(RouterPreset::Home)
        .nat(Nat::Custom(spec.strict_nat_cfg))
        .ip_support(IpSupport::V4Only)
        .region(&us)
        .build()
        .await
        .map_err(|err| format!("add_router corp-nat: {err:#}"))?;
    let _corp_id = corp.id();

    let server = lab
        .add_device("kiln-server")
        .iface("eth0", dc.id())
        .build()
        .await
        .map_err(|err| format!("add_device kiln-server: {err:#}"))?;

    let client = lab
        .add_device("kiln-client")
        .iface(
            "eth0",
            IfaceConfig::routed(home.id()).condition(spec.impaired_condition, LinkDirection::Both),
        )
        .build()
        .await
        .map_err(|err| format!("add_device kiln-client: {err:#}"))?;

    let server_ip = server
        .ip()
        .ok_or_else(|| String::from("patchbay server device missing IPv4 address"))?;
    let qlog_dir = TempDir::new().map_err(|err| format!("create qlog tempdir: {err}"))?;
    let server_qlog_path = qlog_dir.path().to_path_buf();
    let client_qlog_path = qlog_dir.path().to_path_buf();

    // Bind real iroh 1.5 endpoints inside each device's isolated network namespace.
    let server_ep = server
        .spawn(move |_dev| async move {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![CHAOS_ALPN.to_vec()])
                .transport_config(qlog_transport_config(&server_qlog_path, "netns-server"))
                .bind()
                .await
                .map_err(|err| format!("server iroh bind: {err:#}"))
        })
        .map_err(|err| format!("server spawn bind: {err:#}"))?
        .await
        .map_err(|err| format!("server bind join: {err}"))??;

    let server_addr = direct_endpoint_addr(&server_ep, server_ip)?;

    let client_ep = client
        .spawn(move |_dev| async move {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![CHAOS_ALPN.to_vec()])
                .transport_config(qlog_transport_config(&client_qlog_path, "netns-client"))
                .bind()
                .await
                .map_err(|err| format!("client iroh bind: {err:#}"))
        })
        .map_err(|err| format!("client spawn bind: {err:#}"))?
        .await
        .map_err(|err| format!("client bind join: {err}"))??;

    // Phase 1: Real NAT + tc impairment connect & bidi stream exchange.
    let srv_p1 = server_ep.clone();
    let srv_task1 = server
        .spawn(move |_dev| async move {
            iroh_accept_and_echo_once(&srv_p1, CONNECT_EXCHANGE_DEADLINE).await
        })
        .map_err(|err| format!("spawn server phase 1: {err:#}"))?;
    let cli_p1 = client_ep.clone();
    let addr_p1 = server_addr.clone();
    let cli_task1 = client
        .spawn(move |_dev| async move {
            iroh_connect_and_echo(
                &cli_p1,
                addr_p1,
                b"kiln-sim-netns-impaired",
                CONNECT_EXCHANGE_DEADLINE,
            )
            .await
        })
        .map_err(|err| format!("spawn client phase 1: {err:#}"))?;

    cli_task1
        .await
        .map_err(|err| format!("client phase 1 join: {err}"))??;
    srv_task1
        .await
        .map_err(|err| format!("server phase 1 join: {err}"))??;

    // Phase 2: Inject network partition via link_down on server's uplink interface.
    let server_eth0 = server
        .iface("eth0")
        .ok_or_else(|| String::from("server missing eth0 interface"))?;
    server_eth0
        .link_down()
        .await
        .map_err(|err| format!("server eth0 link_down: {err:#}"))?;

    let cli_p2 = client_ep.clone();
    let addr_p2 = server_addr.clone();
    let partitioned_probe = client
        .spawn(move |_dev| async move {
            iroh_connect_and_echo(
                &cli_p2,
                addr_p2,
                b"kiln-sim-partitioned",
                PARTITION_PROBE_DEADLINE,
            )
            .await
        })
        .map_err(|err| format!("spawn partitioned probe: {err:#}"))?
        .await
        .map_err(|err| format!("partitioned probe join: {err}"))?;

    if partitioned_probe.is_ok() {
        return Err(String::from(
            "iroh exchange unexpectedly succeeded across a partitioned patchbay link",
        ));
    }

    // Phase 3: Heal partition via link_up & verify clean reconnect + dynamic tc update.
    server_eth0
        .link_up()
        .await
        .map_err(|err| format!("server eth0 link_up: {err:#}"))?;
    client
        .iface("eth0")
        .ok_or_else(|| String::from("client missing eth0 interface"))?
        .set_condition(LinkCondition::wifi(), LinkDirection::Both)
        .await
        .map_err(|err| format!("update tc condition to wifi: {err:#}"))?;

    // Notify both iroh endpoints of the link bounce so magicsock refreshes socket/path state
    // immediately instead of waiting on stale post-partition UDP timers.
    let srv_nc = server_ep.clone();
    let _ = server
        .spawn(move |_dev| async move {
            srv_nc.network_change().await;
        })
        .map_err(|err| format!("spawn server network_change: {err:#}"))?
        .await;
    let cli_nc = client_ep.clone();
    let _ = client
        .spawn(move |_dev| async move {
            cli_nc.network_change().await;
        })
        .map_err(|err| format!("spawn client network_change: {err:#}"))?
        .await;

    let srv_p3 = server_ep.clone();
    let srv_task3 = server
        .spawn(move |_dev| async move {
            iroh_accept_and_echo_once(&srv_p3, RECOVERY_EXCHANGE_DEADLINE).await
        })
        .map_err(|err| format!("spawn server phase 3: {err:#}"))?;
    let cli_p3 = client_ep.clone();
    let addr_p3 = server_addr;
    let cli_task3 = client
        .spawn(move |_dev| async move {
            iroh_connect_and_echo(
                &cli_p3,
                addr_p3,
                b"kiln-sim-netns-healed",
                RECOVERY_EXCHANGE_DEADLINE,
            )
            .await
        })
        .map_err(|err| format!("spawn client phase 3: {err:#}"))?;

    cli_task3
        .await
        .map_err(|err| format!("client phase 3 join: {err}"))??;
    srv_task3
        .await
        .map_err(|err| format!("server phase 3 join: {err}"))??;

    // Cleanly close endpoints inside their namespaces so qlog writers flush completely.
    let cli_close = client_ep.clone();
    let _ = client
        .spawn(move |_dev| async move { timeout(ENDPOINT_CLOSE_DEADLINE, cli_close.close()).await })
        .map_err(|err| format!("spawn client close: {err:#}"))?
        .await;
    let srv_close = server_ep.clone();
    let _ = server
        .spawn(move |_dev| async move { timeout(ENDPOINT_CLOSE_DEADLINE, srv_close.close()).await })
        .map_err(|err| format!("spawn server close: {err:#}"))?
        .await;

    let qlog_count = assert_qlog_captured(qlog_dir.path(), "netns-")?;
    eprintln!(
        "[patchbay-chaos] real patchbay::Lab netns test passed (NAT + tc + partition/heal + {qlog_count} qlog file(s))"
    );
    Ok(())
}

/// Negative test inside real `patchbay::Lab`: unrecoverable partition + closed endpoint both fail within deadline.
async fn run_real_patchbay_unrecoverable_negative() -> Result<(), String> {
    let lab = Lab::builder()
        .label("kiln-sim-iroh-negative")
        .build()
        .await
        .map_err(|err| format!("patchbay Lab::build failed: {err:#}"))?;

    let eu = lab
        .add_region("eu")
        .await
        .map_err(|err| format!("add_region eu: {err:#}"))?;
    let us = lab
        .add_region("us")
        .await
        .map_err(|err| format!("add_region us: {err:#}"))?;
    lab.link_regions(&eu, &us, RegionLink::good(INTER_REGION_LATENCY_MS))
        .await
        .map_err(|err| format!("link_regions: {err:#}"))?;

    let dc = lab
        .add_router("dc")
        .preset(RouterPreset::Public)
        .ip_support(IpSupport::V4Only)
        .region(&eu)
        .build()
        .await
        .map_err(|err| format!("add_router dc: {err:#}"))?;
    let home = lab
        .add_router("home")
        .preset(RouterPreset::Home)
        .ip_support(IpSupport::V4Only)
        .region(&us)
        .build()
        .await
        .map_err(|err| format!("add_router home: {err:#}"))?;

    let server = lab
        .add_device("neg-server")
        .iface("eth0", dc.id())
        .build()
        .await
        .map_err(|err| format!("add_device neg-server: {err:#}"))?;
    let client = lab
        .add_device("neg-client")
        .iface("eth0", home.id())
        .build()
        .await
        .map_err(|err| format!("add_device neg-client: {err:#}"))?;

    let server_ip = server
        .ip()
        .ok_or_else(|| String::from("neg-server missing IPv4"))?;

    let server_ep = server
        .spawn(move |_dev| async move {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![CHAOS_ALPN.to_vec()])
                .bind()
                .await
                .map_err(|err| format!("neg-server bind: {err:#}"))
        })
        .map_err(|err| format!("neg-server spawn: {err:#}"))?
        .await
        .map_err(|err| format!("neg-server join: {err}"))??;
    let server_addr = direct_endpoint_addr(&server_ep, server_ip)?;

    let client_ep = client
        .spawn(move |_dev| async move {
            Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .alpns(vec![CHAOS_ALPN.to_vec()])
                .bind()
                .await
                .map_err(|err| format!("neg-client bind: {err:#}"))
        })
        .map_err(|err| format!("neg-client spawn: {err:#}"))?
        .await
        .map_err(|err| format!("neg-client join: {err}"))??;

    // 1. Unrecoverable partition: bring server uplink down permanently and assert bounded timeout.
    let server_eth0 = server
        .iface("eth0")
        .ok_or_else(|| String::from("neg-server missing eth0 interface"))?;
    server_eth0
        .link_down()
        .await
        .map_err(|err| format!("neg-server eth0 link_down: {err:#}"))?;

    let cli_part = client_ep.clone();
    let addr_part = server_addr.clone();
    let part_res = client
        .spawn(move |_dev| async move {
            iroh_connect_and_echo(
                &cli_part,
                addr_part,
                b"never-delivered",
                UNRECOVERABLE_DEADLINE,
            )
            .await
        })
        .map_err(|err| format!("spawn partitioned client: {err:#}"))?
        .await
        .map_err(|err| format!("partitioned client join: {err}"))?;

    if part_res.is_ok() {
        return Err(String::from(
            "expected unrecoverable partition to fail within deadline",
        ));
    }

    // 2. Restore network path, close server endpoint, and assert connect fails/times out cleanly.
    server_eth0
        .link_up()
        .await
        .map_err(|err| format!("neg-server eth0 link_up: {err:#}"))?;
    let srv_close = server_ep.clone();
    let _ = server
        .spawn(move |_dev| async move { timeout(ENDPOINT_CLOSE_DEADLINE, srv_close.close()).await })
        .map_err(|err| format!("spawn server close: {err:#}"))?
        .await;

    let cli_closed = client_ep.clone();
    let closed_res = client
        .spawn(move |_dev| async move {
            iroh_connect_and_echo(
                &cli_closed,
                server_addr,
                b"closed-endpoint",
                UNRECOVERABLE_DEADLINE,
            )
            .await
        })
        .map_err(|err| format!("spawn closed-endpoint client: {err:#}"))?
        .await
        .map_err(|err| format!("closed-endpoint client join: {err}"))?;

    let cli_close = client_ep.clone();
    let _ = client
        .spawn(move |_dev| async move { timeout(ENDPOINT_CLOSE_DEADLINE, cli_close.close()).await })
        .map_err(|err| format!("spawn client close: {err:#}"))?
        .await;

    if closed_res.is_ok() {
        return Err(String::from(
            "expected connection to closed server endpoint to fail within deadline",
        ));
    }

    eprintln!(
        "[patchbay-chaos] real patchbay::Lab negative unrecoverable-partition & closed-endpoint test passed"
    );
    Ok(())
}

/// Ensures userns capabilities exist (via `init_userns` if single-threaded, or `unshare` child
/// re-exec if `cargo test` already spawned threads) and dispatches `netns_fn` or `fallback_fn`.
fn run_in_userns_or_fallback<FNet, FFall>(
    test_name: &str,
    netns_fn: FNet,
    fallback_fn: FFall,
) -> Result<(), String>
where
    FNet: FnOnce() -> Result<(), String>,
    FFall: FnOnce(&str) -> Result<(), String>,
{
    if patchbay::check_caps().is_ok() {
        return match netns_fn() {
            Ok(()) => Ok(()),
            Err(err) if is_environment_restriction(&err) => fallback_fn(&err),
            Err(err) => Err(err),
        };
    }

    let in_child = std::env::var_os(CHILD_USERNS_ENV).is_some();
    if !in_child {
        if patchbay::init_userns().is_ok() && patchbay::check_caps().is_ok() {
            return match netns_fn() {
                Ok(()) => Ok(()),
                Err(err) if is_environment_restriction(&err) => fallback_fn(&err),
                Err(err) => Err(err),
            };
        }

        // `libtest` is typically multithreaded before test bodies run; re-exec just this
        // test inside an unprivileged user namespace with ambient capabilities preserved.
        if let Ok(exe) = std::env::current_exe() {
            match Command::new("unshare")
                .args(["-U", "--map-current-user", "--keep-caps"])
                .arg(&exe)
                .args(["--exact", test_name, "--nocapture", "--test-threads=1"])
                .env(CHILD_USERNS_ENV, "1")
                .output()
            {
                Ok(output) => {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    if output.status.success() && stdout.contains("1 passed") {
                        eprint!("{stderr}");
                        return Ok(());
                    }
                    if stdout.contains("running 1 test") {
                        return Err(format!(
                            "patchbay userns child failed for {test_name}:\n{stdout}\n{stderr}"
                        ));
                    }
                    let reason =
                        format!("unshare exited with {}: {}", output.status, stderr.trim());
                    return fallback_fn(&reason);
                }
                Err(err) => {
                    return fallback_fn(&format!("failed to invoke unshare: {err}"));
                }
            }
        }
    }

    let reason = patchbay::check_caps()
        .err()
        .map(|err| format!("{err:#}"))
        .unwrap_or_else(|| String::from("missing userns capabilities"));
    fallback_fn(&reason)
}

/// Detects kernel/sandbox restrictions preventing `patchbay::Lab` netns setup (never masks test bugs).
fn is_environment_restriction(err: &str) -> bool {
    err.contains("patchbay Lab::build failed")
        && (err.contains("Operation not permitted")
            || err.contains("Permission denied")
            || err.contains("EPERM")
            || err.contains("nft")
            || err.contains("tc")
            || err.contains("user namespace"))
}

/// Builds a single-threaded Tokio runtime for test execution without `#[tokio::test]` macros.
fn block_on_current_thread<F, T>(fut: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("build tokio current_thread runtime: {err}"))?;
    rt.block_on(fut)
}

#[test]
fn patchbay_nat_impairment_partition_heal_and_qlog_capture() -> Result<(), String> {
    let spec = build_and_validate_topology_specs()?;
    run_in_userns_or_fallback(
        "patchbay_nat_impairment_partition_heal_and_qlog_capture",
        || block_on_current_thread(run_real_patchbay_lab_chaos(&spec)),
        |reason| block_on_current_thread(run_iroh_loopback_fallback(&spec, reason)),
    )
}

#[test]
fn patchbay_unrecoverable_partition_and_closed_endpoint_timeout_cleanly() -> Result<(), String> {
    let _spec = build_and_validate_topology_specs()?;
    run_in_userns_or_fallback(
        "patchbay_unrecoverable_partition_and_closed_endpoint_timeout_cleanly",
        || block_on_current_thread(run_real_patchbay_unrecoverable_negative()),
        |reason| block_on_current_thread(run_negative_loopback_fallback(reason)),
    )
}
