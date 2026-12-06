//! Pure NASA-1975 monochrome SSR telemetry card for the Mantle Executor (`GET /api/mantle/status`).

const DIGEST_PREVIEW_CHARS: usize = 16;
const MAX_CAS_MESH_PEERS: usize = 16;

fn render_cas_mesh_strip(peers: &[crate::mantle::core::CasPeerHealth]) -> String {
    if peers.is_empty() {
        return String::new();
    }
    let mut chips = String::new();
    for peer in peers.iter().take(MAX_CAS_MESH_PEERS) {
        let is_ok = peer.reachable && peer.healthy;
        let cls = if is_ok { "pill ok" } else { "pill warn" };
        let state = if is_ok { ":7780 OK" } else { ":7780 DOWN" };
        let host = crate::cockpit::core::util::escape_html(&peer.host);
        chips.push_str(&format!("<span class=\"{cls}\">{host} {state}</span>"));
    }
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">CAS MESH (:7780)</div><div class=\"tenant-strip\">{chips}</div></div></div>"
    )
}

fn truncate_digest(raw: &str) -> String {
    let mut out = String::new();
    for (idx, ch) in raw.chars().enumerate() {
        if idx >= DIGEST_PREVIEW_CHARS {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

fn render_builders_strip(
    builders: &[kiln_ui_core::mantle_snapshot::MantleBuilderNode],
) -> String {
    if builders.is_empty() {
        return "<div class=\"muted mono\">No builder nodes configured.</div>".to_owned();
    }
    let mut pills = String::new();
    for node in builders {
        let cls = if node.online { "pill ok" } else { "pill warn" };
        let state = if node.online { "ONLINE" } else { "OFFLINE" };
        let host = crate::cockpit::core::util::escape_html(&node.host);
        let role = crate::cockpit::core::util::escape_html(&node.role);
        pills.push_str(&format!(
            "<span class=\"{cls}\">{host} ({role}) · {state}</span>"
        ));
    }
    format!("<div class=\"tenant-strip\">{pills}</div>")
}

fn render_last_build_row(
    last_build: Option<&kiln_ui_core::mantle_snapshot::MantleLastBuildSummary>,
) -> String {
    let Some(build) = last_build else {
        return "<div class=\"row\"><div class=\"muted mono\">LAST BUILD: none recorded</div></div>"
            .to_owned();
    };
    let outcome_cls = if build.outcome.eq_ignore_ascii_case("success") {
        "pill ok"
    } else if build.outcome.is_empty() {
        "pill"
    } else {
        "pill danger"
    };
    let plan = crate::cockpit::core::util::escape_html(&build.plan);
    let outcome = crate::cockpit::core::util::escape_html(&build.outcome);
    let cache = crate::cockpit::core::util::escape_html(&build.cache);
    let receipt = crate::cockpit::core::util::escape_html(&truncate_digest(&build.receipt_identity));
    let nar_sha = crate::cockpit::core::util::escape_html(&truncate_digest(&build.nar_sha256));
    let nar_size = build.nar_size;
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong class=\"mono\">LAST BUILD: {plan}</strong><span class=\"{outcome_cls}\">{outcome}</span><span class=\"pill\">{cache}</span></div><div class=\"muted mono\">RECEIPT: {receipt} · NAR: {nar_sha} ({nar_size} B)</div></div></div>"
    )
}

fn render_reproducibility_badge(
    state: kiln_ui_core::mantle_snapshot::MantleReproducibilityState,
) -> &'static str {
    match state {
        kiln_ui_core::mantle_snapshot::MantleReproducibilityState::None => {
            "<span class=\"pill\">REPRO: NONE</span>"
        }
        kiln_ui_core::mantle_snapshot::MantleReproducibilityState::SingleHost => {
            "<span class=\"pill warn\">REPRO: SINGLE-HOST</span>"
        }
        kiln_ui_core::mantle_snapshot::MantleReproducibilityState::VerifiedDualHost => {
            "<span class=\"pill ok\">REPRO: VERIFIED DUAL-HOST</span>"
        }
        kiln_ui_core::mantle_snapshot::MantleReproducibilityState::Equivocation => {
            "<span class=\"pill danger\">REPRO: EQUIVOCATION</span>"
        }
    }
}

fn render_operator_controls(
    snap: &kiln_ui_core::mantle_snapshot::MantleStatusSnapshot,
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden_modules_input: &str,
) -> String {
    if op_cap.is_none() {
        return String::new();
    }
    let action_route = crate::cockpit::core::constants::ACTION_ROUTE;
    let canary_form = format!(
        "<form class=\"inline-form\" method=\"post\" action=\"{action_route}\"><input type=\"hidden\" name=\"action\" value=\"mantle_canary\">{hidden_modules_input}<button class=\"btn btn-sm\" type=\"submit\">Run Mantle Canary</button></form>"
    );
    let project_form = if snap.enrolled_projects.is_empty() {
        "<span class=\"muted mono\">No enrolled projects for build trigger.</span>".to_owned()
    } else {
        let mut options = String::new();
        for project in &snap.enrolled_projects {
            let escaped = crate::cockpit::core::util::escape_html(project);
            options.push_str(&format!("<option value=\"{escaped}\">{escaped}</option>"));
        }
        format!(
            "<form class=\"inline-form\" method=\"post\" action=\"{action_route}\"><input type=\"hidden\" name=\"action\" value=\"mantle_build\">{hidden_modules_input}<select class=\"field\" name=\"project\" aria-label=\"Mantle project\">{options}</select><button class=\"btn btn-sm\" type=\"submit\">Build Project</button></form>"
        )
    };
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">MANTLE CONTROLS</div><div class=\"actions\">{canary_form}{project_form}</div></div></div>"
    )
}

fn render_provenance_row(
    provenance: Option<&kiln_ui_core::mantle_snapshot::MantleProvenanceChain>,
) -> String {
    let Some(chain) = provenance else {
        return "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">PROVENANCE CHAIN</div><div class=\"muted mono\">No provenance chain recorded yet.</div></div></div>".to_owned();
    };
    let commit = if chain.commit_sha.is_empty() {
        "n/a".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&truncate_digest(&chain.commit_sha))
    };
    let aterm = if chain.aterm_hash.is_empty() {
        "n/a".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&truncate_digest(&chain.aterm_hash))
    };
    let nar = if chain.nar_sha256.is_empty() {
        "n/a".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&truncate_digest(&chain.nar_sha256))
    };
    let host = if chain.host_system_path.is_empty() {
        "n/a".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&chain.host_system_path)
    };
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">PROVENANCE CHAIN</div><div class=\"mono\">{commit} &rarr; {aterm} &rarr; {nar} &rarr; {host}</div></div></div>"
    )
}

fn render_cache_diff_row(
    diff: Option<&kiln_ui_core::mantle_snapshot::MantleCacheDiffSummary>,
) -> String {
    let Some(diff) = diff else {
        return "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">CACHE-MISS DIFF</div><div class=\"muted mono\">No cache-miss diff recorded yet.</div></div></div>".to_owned();
    };
    let summary = crate::cockpit::core::util::escape_html(&diff.summary);
    let prev = if diff.previous_receipt.is_empty() {
        "none".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&truncate_digest(&diff.previous_receipt))
    };
    let curr = if diff.current_receipt.is_empty() {
        "none".to_owned()
    } else {
        crate::cockpit::core::util::escape_html(&truncate_digest(&diff.current_receipt))
    };
    let mut reasons = String::new();
    for item in diff
        .changed_inputs
        .iter()
        .take(kiln_ui_core::mantle_snapshot::MAX_DIFF_REASONS)
    {
        let escaped = crate::cockpit::core::util::escape_html(item);
        reasons.push_str(&format!("<span class=\"pill\">{escaped}</span>"));
    }
    let reasons_html = if reasons.is_empty() {
        String::new()
    } else {
        format!("<div class=\"tenant-strip\">{reasons}</div>")
    };
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">CACHE-MISS DIFF</div><div class=\"mono\">{summary}</div><div class=\"muted mono\">RECEIPT: {prev} &rarr; {curr}</div>{reasons_html}</div></div>"
    )
}

fn render_recent_builds_table(
    builds: &[kiln_ui_core::mantle_snapshot::MantleLastBuildSummary],
) -> String {
    if builds.is_empty() {
        return String::new();
    }
    let mut rows = String::new();
    for build in builds
        .iter()
        .take(kiln_ui_core::mantle_snapshot::MAX_RECENT_BUILDS)
    {
        let outcome_cls = if build.outcome.eq_ignore_ascii_case("success") {
            "pill ok"
        } else if build.outcome.is_empty() {
            "pill"
        } else {
            "pill danger"
        };
        let plan = crate::cockpit::core::util::escape_html(&build.plan);
        let outcome = crate::cockpit::core::util::escape_html(&build.outcome);
        let cache = crate::cockpit::core::util::escape_html(&build.cache);
        let receipt =
            crate::cockpit::core::util::escape_html(&truncate_digest(&build.receipt_identity));
        let nar = crate::cockpit::core::util::escape_html(&truncate_digest(&build.nar_sha256));
        let nar_size = build.nar_size;
        rows.push_str(&format!(
            "<tr><td>{plan}</td><td class=\"col-nowrap\"><span class=\"{outcome_cls}\">{outcome}</span></td><td class=\"col-nowrap\"><span class=\"pill\">{cache}</span></td><td>{receipt}</td><td>{nar} ({nar_size} B)</td></tr>"
        ));
    }
    format!(
        "<div class=\"row\"><div class=\"row-full\"><div class=\"sub-title\">RECENT BUILDS ({})</div><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Plan</th><th>Outcome</th><th>Cache</th><th>Receipt</th><th>NAR</th></tr></thead><tbody>{rows}</tbody></table></div></div></div>",
        builds.len().min(kiln_ui_core::mantle_snapshot::MAX_RECENT_BUILDS),
    )
}

/// Renders a read-only NASA-1975 monochrome Mantle Executor telemetry card from
/// a [`kiln_ui_core::mantle_snapshot::MantleStatusSnapshot`].
#[cfg(test)]
#[must_use]
pub(crate) fn render_mantle_telemetry_card(
    snapshot: Option<&kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
) -> String {
    render_mantle_telemetry_card_with_controls(snapshot, None, "")
}

/// Renders the NASA-1975 monochrome Mantle Executor telemetry card with optional
/// operator `<form>` controls (canary + project build trigger), recent builds ring
/// table, cache-miss diff readout, reproducibility badge, and provenance chain.
#[cfg(test)]
#[must_use]
pub(crate) fn render_mantle_telemetry_card_with_controls(
    snapshot: Option<&kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden_modules_input: &str,
) -> String {
    render_mantle_telemetry_card_with_cas(snapshot, &[], op_cap, hidden_modules_input)
}

/// Renders the Mantle Executor telemetry card enriched with live Tailscale CAS
/// `:7780` mesh health chips (`cas_peer_health`).
#[must_use]
pub(crate) fn render_mantle_telemetry_card_with_cas(
    snapshot: Option<&kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
    cas_peer_health: &[crate::mantle::core::CasPeerHealth],
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    hidden_modules_input: &str,
) -> String {
    let Some(snap) = snapshot else {
        return "<section class=\"card\"><div class=\"card-title\">MANTLE EXECUTOR TELEMETRY</div><div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"pill warn\">MANTLE OFFLINE</span></div><div class=\"muted mono\">Telemetry unavailable from GET /api/mantle/status.</div></div></div></section>".to_owned();
    };
    let (status_cls, status_label) = if snap.is_healthy() {
        ("pill ok", "MANTLE ONLINE")
    } else if snap.available {
        ("pill warn", "MANTLE DEGRADED")
    } else {
        ("pill danger", "MANTLE OFFLINE")
    };
    let rc_cls = if snap.rust_cache_online {
        "pill ok"
    } else {
        "pill"
    };
    let rc_label = if snap.rust_cache_online {
        "RUST-CACHE: ONLINE"
    } else {
        "RUST-CACHE: STANDBY"
    };
    let repro_badge = render_reproducibility_badge(snap.reproducibility);
    let online_builders = snap.online_builder_count();
    let total_builders = snap.builder_pool.len();
    let enrolled_count = snap.enrolled_projects.len();
    let cas_total = cas_peer_health.len();
    let cas_online = cas_peer_health
        .iter()
        .filter(|peer| peer.reachable && peer.healthy)
        .count();
    let cas_pill_html = if cas_total > 0 {
        let cas_cls = if cas_online == cas_total {
            "pill ok"
        } else if cas_online > 0 {
            "pill warn"
        } else {
            "pill danger"
        };
        format!("<span class=\"{cas_cls}\">CAS MESH: {cas_online}/{cas_total} ONLINE</span>")
    } else {
        String::new()
    };
    let cache_pill_html = match snap.cache_hit_rate_pct() {
        Some(pct) => {
            let total = snap.cache_hits.saturating_add(snap.cache_misses);
            format!(
                "<span class=\"pill\">CACHE HIT: {pct}% ({}/{total})</span>",
                snap.cache_hits
            )
        }
        None if cas_total > 0 => String::new(),
        None => "<span class=\"pill\">CACHE HIT: N/A (0/0)</span>".to_owned(),
    };
    let cas_mesh_html = render_cas_mesh_strip(cas_peer_health);
    let controls_html = render_operator_controls(snap, op_cap, hidden_modules_input);
    let builders_html = render_builders_strip(&snap.builder_pool);
    let last_build_html = render_last_build_row(snap.last_build.as_ref());
    let diff_html = render_cache_diff_row(snap.last_cache_diff.as_ref());
    let provenance_html = render_provenance_row(snap.provenance.as_ref());
    let recent_html = render_recent_builds_table(&snap.recent_builds);
    let store_dir = crate::cockpit::core::util::escape_html(&snap.store_dir);
    let schema = crate::cockpit::core::util::escape_html(&snap.schema);
    format!(
        "<section class=\"card\"><div class=\"card-title\">MANTLE EXECUTOR TELEMETRY</div><div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"{status_cls}\">{status_label}</span><span class=\"{rc_cls}\">{rc_label}</span>{repro_badge}{cas_pill_html}<span class=\"pill\">BUILDERS: {online_builders}/{total_builders}</span><span class=\"pill\">PROJECTS: {enrolled_count}</span>{cache_pill_html}</div><div class=\"muted mono\">SCHEMA: {schema} · STORE: {store_dir}</div></div></div>{cas_mesh_html}{controls_html}<div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">BUILDER POOL</div>{builders_html}</div></div>{last_build_html}{diff_html}{provenance_html}{recent_html}</section>"
    )
}

#[cfg(test)]
mod tests {
    use super::{render_mantle_telemetry_card, render_mantle_telemetry_card_with_controls};

    #[test]
    fn renders_offline_state_when_snapshot_is_none() {
        let html = render_mantle_telemetry_card(None);
        assert!(html.contains("MANTLE EXECUTOR TELEMETRY"));
        assert!(html.contains("MANTLE OFFLINE"));
        assert!(html.contains("GET /api/mantle/status"));
    }

    #[test]
    fn renders_online_state_with_metrics_and_escapes_html() {
        let snap = kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
            schema: "kiln.mantle-status.v1".to_owned(),
            available: true,
            doctor_ok: true,
            mantle_bin: "/run/current-system/sw/bin/mantle".to_owned(),
            bwrap_bin: "/run/current-system/sw/bin/bwrap".to_owned(),
            store_dir: "/var/lib/<script>alert(1)</script>".to_owned(),
            state_dir: "/var/lib/kiln-mantle/state".to_owned(),
            rust_cache_socket: "/run/mantle-rust-cache/daemon.sock".to_owned(),
            rust_cache_online: true,
            builder_pool: vec![
                kiln_ui_core::mantle_snapshot::MantleBuilderNode {
                    host: "britton-desktop".to_owned(),
                    address: "100.110.43.11".to_owned(),
                    role: "coordinator&builder".to_owned(),
                    online: true,
                },
                kiln_ui_core::mantle_snapshot::MantleBuilderNode {
                    host: "aspen3".to_owned(),
                    address: "100.110.43.12".to_owned(),
                    role: "builder".to_owned(),
                    online: false,
                },
            ],
            enrolled_projects: vec!["kiln".to_owned(), "bounded-exec".to_owned()],
            cache_hits: 3,
            cache_misses: 1,
            last_build: Some(kiln_ui_core::mantle_snapshot::MantleLastBuildSummary {
                plan: "config/<canary>.ncl".to_owned(),
                outcome: "success".to_owned(),
                cache: "local_hit".to_owned(),
                receipt_identity: "b3:0123456789abcdef0123456789abcdef".to_owned(),
                nar_sha256: "dc1e7234567890abcdef1234567890ab".to_owned(),
                nar_size: 136,
                observed_at_ms: 1_700_000_000_000,
            }),
            recent_builds: vec![kiln_ui_core::mantle_snapshot::MantleLastBuildSummary {
                plan: "project:kiln".to_owned(),
                outcome: "success".to_owned(),
                cache: "miss".to_owned(),
                receipt_identity: "b3:0123456789abcdef0123456789abcdef".to_owned(),
                nar_sha256: "dc1e7234567890abcdef1234567890ab".to_owned(),
                nar_size: 136,
                observed_at_ms: 1_700_000_000_000,
            }],
            last_cache_diff: Some(kiln_ui_core::mantle_snapshot::MantleCacheDiffSummary {
                previous_receipt: "b3:aaaaaaaaaaaaaaaa".to_owned(),
                current_receipt: "b3:0123456789abcdef".to_owned(),
                changed_inputs: vec!["receipt_identity changed".to_owned()],
                summary: "project:kiln (miss) — 1 change(s)".to_owned(),
            }),
            reproducibility:
                kiln_ui_core::mantle_snapshot::MantleReproducibilityState::VerifiedDualHost,
            provenance: Some(kiln_ui_core::mantle_snapshot::MantleProvenanceChain {
                commit_sha: "abcdef1234567890".to_owned(),
                aterm_hash: "b3:1122334455667788".to_owned(),
                nar_sha256: "dc1e7234567890ab".to_owned(),
                host_system_path: "x86_64-linux:b3:040404040404".to_owned(),
            }),
        };
        let op_cap = kiln_core::fleet::action_witnesses::prove_operator_capability(true, true).ok();
        let html = render_mantle_telemetry_card_with_controls(Some(&snap), op_cap.as_ref(), "");
        assert!(html.contains("MANTLE ONLINE"));
        assert!(html.contains("RUST-CACHE: ONLINE"));
        assert!(html.contains("REPRO: VERIFIED DUAL-HOST"));
        assert!(html.contains("BUILDERS: 1/2"));
        assert!(html.contains("PROJECTS: 2"));
        assert!(html.contains("CACHE HIT: 75% (3/4)"));
        assert!(html.contains("britton-desktop (coordinator&amp;builder) · ONLINE"));
        assert!(html.contains("aspen3 (builder) · OFFLINE"));
        assert!(html.contains("config/&lt;canary&gt;.ncl"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>"));
        assert!(html.contains("b3:0123456789abc..."));
        assert!(html.contains("136 B"));
        // Operator HTML5 form controls (zero inline JS)
        assert!(html.contains("value=\"mantle_canary\""));
        assert!(html.contains("Run Mantle Canary"));
        assert!(html.contains("value=\"mantle_build\""));
        assert!(html.contains("<option value=\"kiln\">kiln</option>"));
        assert!(html.contains("<option value=\"bounded-exec\">bounded-exec</option>"));
        // Recent builds table, diff readout, provenance chain
        assert!(html.contains("RECENT BUILDS (1)"));
        assert!(html.contains("CACHE-MISS DIFF"));
        assert!(html.contains("receipt_identity changed"));
        assert!(html.contains("PROVENANCE CHAIN"));
        assert!(html.contains("x86_64-linux:b3:040404040404"));
        // Read-only viewer omits mutation forms
        let viewer_html = render_mantle_telemetry_card(Some(&snap));
        assert!(!viewer_html.contains("value=\"mantle_canary\""));
        assert!(!viewer_html.contains("value=\"mantle_build\""));
    }

    #[test]
    fn renders_degraded_state_when_doctor_fails() {
        let snap = kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
            schema: "kiln.mantle-status.v1".to_owned(),
            available: true,
            doctor_ok: false,
            ..kiln_ui_core::mantle_snapshot::MantleStatusSnapshot::default()
        };
        let html = render_mantle_telemetry_card(Some(&snap));
        assert!(html.contains("MANTLE DEGRADED"));
        assert!(html.contains("RUST-CACHE: STANDBY"));
        assert!(html.contains("LAST BUILD: none recorded"));
    }

    #[test]
    fn renders_cas_mesh_chips_and_omits_na_cache_hit_when_cas_peers_present() {
        let snap = kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
            schema: "kiln.mantle-status.v1".to_owned(),
            available: true,
            doctor_ok: true,
            cache_hits: 0,
            cache_misses: 0,
            ..kiln_ui_core::mantle_snapshot::MantleStatusSnapshot::default()
        };
        let peers = vec![
            crate::mantle::core::CasPeerHealth {
                host: "britton-desktop".to_owned(),
                address: "100.110.43.11".to_owned(),
                cache_endpoint: "http://100.110.43.11:7780".to_owned(),
                reachable: true,
                healthy: true,
                status_code: Some(200),
                store_prefix: Some("/mantle/store".to_owned()),
                objects_count: Some(42),
                error: None,
            },
            crate::mantle::core::CasPeerHealth {
                host: "aspen3<bad>".to_owned(),
                address: "100.110.43.12".to_owned(),
                cache_endpoint: "http://100.110.43.12:7780".to_owned(),
                reachable: false,
                healthy: false,
                status_code: None,
                store_prefix: None,
                objects_count: None,
                error: Some("timeout".to_owned()),
            },
        ];
        let html = super::render_mantle_telemetry_card_with_cas(Some(&snap), &peers, None, "");
        assert!(html.contains("CAS MESH: 1/2 ONLINE"));
        assert!(html.contains("CAS MESH (:7780)"));
        assert!(html.contains("britton-desktop :7780 OK"));
        assert!(html.contains("aspen3&lt;bad&gt; :7780 DOWN"));
        assert!(!html.contains("CACHE HIT: N/A (0/0)"));
    }
}
