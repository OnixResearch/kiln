//! Pure NASA-1975 monochrome SSR telemetry card for the Mantle Executor (`GET /api/mantle/status`).

const DIGEST_PREVIEW_CHARS: usize = 16;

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

/// Renders a read-only NASA-1975 monochrome Mantle Executor telemetry card from
/// a [`kiln_ui_core::mantle_snapshot::MantleStatusSnapshot`].
#[must_use]
pub(crate) fn render_mantle_telemetry_card(
    snapshot: Option<&kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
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
    let online_builders = snap.online_builder_count();
    let total_builders = snap.builder_pool.len();
    let enrolled_count = snap.enrolled_projects.len();
    let cache_summary = match snap.cache_hit_rate_pct() {
        Some(pct) => {
            let total = snap.cache_hits.saturating_add(snap.cache_misses);
            format!("{pct}% ({}/{total})", snap.cache_hits)
        }
        None => "N/A (0/0)".to_owned(),
    };
    let builders_html = render_builders_strip(&snap.builder_pool);
    let last_build_html = render_last_build_row(snap.last_build.as_ref());
    let store_dir = crate::cockpit::core::util::escape_html(&snap.store_dir);
    let schema = crate::cockpit::core::util::escape_html(&snap.schema);
    format!(
        "<section class=\"card\"><div class=\"card-title\">MANTLE EXECUTOR TELEMETRY</div><div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><span class=\"{status_cls}\">{status_label}</span><span class=\"{rc_cls}\">{rc_label}</span><span class=\"pill\">BUILDERS: {online_builders}/{total_builders}</span><span class=\"pill\">PROJECTS: {enrolled_count}</span><span class=\"pill\">CACHE HIT: {cache_summary}</span></div><div class=\"muted mono\">SCHEMA: {schema} · STORE: {store_dir}</div></div></div><div class=\"row\"><div class=\"row-main\"><div class=\"sub-title\">BUILDER POOL</div>{builders_html}</div></div>{last_build_html}</section>"
    )
}

#[cfg(test)]
mod tests {
    use super::render_mantle_telemetry_card;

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
        };
        let html = render_mantle_telemetry_card(Some(&snap));
        assert!(html.contains("MANTLE ONLINE"));
        assert!(html.contains("RUST-CACHE: ONLINE"));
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
}
