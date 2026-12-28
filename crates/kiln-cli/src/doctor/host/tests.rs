use super::runner::resolve_host_claims_url_with;
use super::*;

fn aborted_britton_desktop_probe() -> String {
    r#"===KILN_HOST_DIAG_V1===
---META---
hostname=britton-desktop
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:15:00Z
---CURRENT_SYSTEM---
/nix/store/aaaa1111111111111111111111111111-nixos-system-britton-desktop-26.11
---GENERATIONS---
410	2026-12-07T18:10:00-0500	/nix/store/00001111111111111111111111111111-nixos-system-britton-desktop-26.11
411	2026-12-08T10:00:00-0500	/nix/store/99991111111111111111111111111111-nixos-system-britton-desktop-26.11
412	2026-12-08T21:30:00-0500	/nix/store/aaaa1111111111111111111111111111-nixos-system-britton-desktop-26.11
413	2026-12-09T04:10:02-0500	/nix/store/bbbb2222222222222222222222222222-nixos-system-britton-desktop-26.11
---SWITCH_UNITS---
clan-switch-britton-desktop-7f8a1b2c.service	loaded	failed	failed	exit-code	101	Tue 2026-12-09 04:10:15 EST
---SWITCH_JOURNAL---
2026-12-09T04:10:15-05:00 britton-desktop systemd[1]: clan-switch-britton-desktop-7f8a1b2c.service: Failed with result 'exit-code'.
2026-12-09T04:10:15-05:00 britton-desktop systemd[1]: clan-switch-britton-desktop-7f8a1b2c.service: Main process exited, code=exited, status=101/n/a
---SWITCH_RECEIPTS---
---SYSTEM_ENABLED_INACTIVE---
kiln-web-service.service	enabled	inactive	dead	simple	success	0
rex-tailscale-serve.service	enabled	inactive	dead	simple	success	0
caddy.service	enabled	inactive	dead	notify	success	0
sshd-keygen.service	enabled	inactive	dead	oneshot	success	0
nix-gc.timer	enabled	inactive	dead	timer	success	0
---USER_ENABLED_INACTIVE---
rex.service	enabled	inactive	dead	notify	success	0
---CRASHING_SYSTEM_UNITS---
qwen38-p150x2.service	activating	auto-restart	signal	47	134
---CRASHING_USER_UNITS---
---COREDUMPS---
[{"time":1796791000000000,"pid":41001,"uid":0,"gid":0,"sig":6,"corefile":"present","exe":"/nix/store/xyz-llama-cpp/bin/llama-server","size":4831838208},{"time":1796791060000000,"pid":41220,"uid":0,"gid":0,"sig":6,"corefile":"present","exe":"/nix/store/xyz-llama-cpp/bin/llama-server","size":4831838208}]
---REX_STATUS---
service_active=inactive
service_substate=dead
socket_path=/run/user/1000/rex/server.sock
socket_present=false
rex_bin_present=true
---REX_BLOCKS---
---PROCESSES---
1	0	systemd	/sbin/init
512	0	sshd	sshd: /nix/store/sshd -D
990	0	kiln-fleet	/nix/store/kiln-fleet/bin/kiln-fleet serve
===KILN_HOST_DIAG_END===
"#
    .to_owned()
}

fn aborted_britton_desktop_claims_json() -> String {
    r#"{
        "claims": [
            {
                "identity": "claim-deploy-lock",
                "fence": 4689,
                "state": "open",
                "scope": {
                    "target": {"machine": "britton-desktop"},
                    "path": {"path": "system"}
                },
                "holder": {
                    "tool": "onix-deploy",
                    "host": "britton-desktop",
                    "session": "onix-deploy-2887103"
                },
                "purpose": "deploy britton-desktop",
                "expires_ms": 1796800000000
            },
            {
                "identity": "claim-agy-workday",
                "fence": 4674,
                "state": "open",
                "scope": {
                    "target": {"repository": "brittonr/workday-rs"},
                    "path": {"path": "crates/workday-cli"}
                },
                "extra_scopes": [
                    {
                        "target": {"repository": "brittonr/workday-rs"},
                        "path": {"path": "crates/workday-core"}
                    }
                ],
                "holder": {
                    "tool": "antigravity",
                    "host": "britton-desktop",
                    "session": "a5570c44"
                },
                "purpose": "workday refactor",
                "expires_ms": 1796805000000
            },
            {
                "identity": "claim-other-host",
                "fence": 4693,
                "state": "open",
                "scope": {
                    "target": {"repository": "onixresearch/kiln"},
                    "path": {"path": "crates/kiln-cli"}
                },
                "holder": {
                    "tool": "antigravity",
                    "host": "aspen3",
                    "session": "a7ad9b55"
                },
                "purpose": "host-diagnose"
            }
        ]
    }"#
    .to_owned()
}

fn healthy_aspen3_probe() -> String {
    r#"===KILN_HOST_DIAG_V1===
---META---
hostname=aspen3
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:50:00Z
---CURRENT_SYSTEM---
/nix/store/fw9qgrzdpgjn1yqif0a57v769bah6jvs-nixos-system-aspen3-26.11
---GENERATIONS---
211	2026-12-08T14:52:54-0500	/nix/store/6invf292q4lzphmy2dg3z0jbml2ll5cr-nixos-system-aspen3-26.11
212	2026-12-08T16:01:24-0500	/nix/store/x2jk7y4nw2l594b5lz6gdncjnasidmr7-nixos-system-aspen3-26.11
213	2026-12-08T19:20:41-0500	/nix/store/dd57wbxr61y4ih3vqsl41kdrq0xw26lg-nixos-system-aspen3-26.11
214	2026-12-08T21:27:19-0500	/nix/store/fw9qgrzdpgjn1yqif0a57v769bah6jvs-nixos-system-aspen3-26.11
---SWITCH_UNITS---
---SWITCH_JOURNAL---
2026-12-08T21:27:25-05:00 aspen3 systemd[1]: onix-deploy-switch-9c12ab34.service: Consumed 666ms CPU time.
2026-12-08T21:27:25-05:00 aspen3 systemd[1]: onix-deploy-switch-9c12ab34.service: Deactivated successfully.
---SWITCH_RECEIPTS---
---SYSTEM_ENABLED_INACTIVE---
sshd-keygen.service	enabled	inactive	dead	oneshot	success	0
nix-gc.timer	enabled	inactive	dead	timer	success	0
---USER_ENABLED_INACTIVE---
---CRASHING_SYSTEM_UNITS---
---CRASHING_USER_UNITS---
---COREDUMPS---
---REX_STATUS---
service_active=active
service_substate=running
socket_path=/run/user/1000/rex/server.sock
socket_present=true
rex_bin_present=true
---REX_BLOCKS---
SESSION	session:01a23dd6	work
BLOCK	session:01a23dd6	work	block:001	agy-main	com.superlogical.terminal	trusted	agy	agy
BLOCK	session:01a23dd6	work	block:002	shell	com.superlogical.terminal	none		
SESSION	session:01a25207	mneme
BLOCK	session:01a25207	mneme	block:003	omp-main	com.superlogical.terminal	trusted	omp	omp
---PROCESSES---
1	0	systemd	/sbin/init
2200	1000	rex	/nix/store/rex/bin/rex server
4100	1000	agy	/home/brittonr/.gemini/antigravity-cli/bin/agy --resume a7ad9b55
4200	1000	omp	/nix/store/omp/bin/omp --session s-123
===KILN_HOST_DIAG_END===
"#
    .to_owned()
}

fn healthy_aspen3_claims_json() -> String {
    r#"{
        "claims": [
            {
                "identity": "claim-kiln",
                "fence": 4693,
                "state": "open",
                "scope": {
                    "target": {"repository": "onixresearch/kiln"},
                    "path": {"path": "crates/kiln-cli"}
                },
                "holder": {
                    "tool": "antigravity",
                    "host": "aspen3",
                    "session": "a7ad9b55"
                }
            },
            {
                "identity": "claim-omp",
                "fence": 4695,
                "state": "open",
                "scope": {
                    "target": {"repository": "onixresearch/mneme"},
                    "path": {"path": "crates/mneme-desktop"}
                },
                "holder": {
                    "tool": "omp",
                    "host": "aspen3",
                    "session": "omp-mneme-99999999"
                }
            }
        ]
    }"#
    .to_owned()
}

#[test]
fn parses_valid_and_invalid_host_subcommand_args() {
    assert_eq!(
        super::super::parse_args(["host", "britton-desktop"].into_iter().map(str::to_owned)),
        Ok(super::super::Action::Host(HostArgs {
            host: "britton-desktop".to_owned(),
            is_json: false,
            claims_url: None,
            user: None,
        }))
    );
    assert_eq!(
        super::super::parse_args(
            [
                "host",
                "--json",
                "britton-desktop",
                "--claims-url",
                "http://100.110.43.11:8095",
                "--user",
                "brittonr",
            ]
            .into_iter()
            .map(str::to_owned)
        ),
        Ok(super::super::Action::Host(HostArgs {
            host: "britton-desktop".to_owned(),
            is_json: true,
            claims_url: Some("http://100.110.43.11:8095/v1/claims".to_owned()),
            user: Some("brittonr".to_owned()),
        }))
    );
    assert_eq!(
        super::super::parse_args(["host", "--help"].into_iter().map(str::to_owned)),
        Ok(super::super::Action::HostHelp)
    );

    for bad in [
        vec!["host"],
        vec!["host", "--json"],
        vec!["host", "a", "b"],
        vec!["host", "britton-desktop", "--json", "--json"],
        vec!["host", "britton-desktop", "--claims-url", "ftp://bad"],
        vec!["host", "britton-desktop", "--user", "bad;rm -rf"],
        vec!["host", "bad host;id"],
        vec!["host", "britton-desktop", "--unknown"],
    ] {
        assert!(
            matches!(
                super::super::parse_args(bad.into_iter().map(str::to_owned)),
                Err(super::super::Error::Usage(_))
            ),
            "expected usage error"
        );
    }
}

#[test]
fn aborted_britton_desktop_switch_fixture_triggers_all_five_forensic_sections() -> Result<(), String>
{
    let probe = aborted_britton_desktop_probe();
    let claims = aborted_britton_desktop_claims_json();
    let report = evaluate_probe_output(
        "britton-desktop",
        &probe,
        "http://100.110.43.11:8095/v1/claims",
        Ok(&claims),
    )?;

    assert!(!report.is_ok);
    assert_eq!(report.overall_severity, Severity::Crit);
    assert_eq!(exit_code_for_host(&report), 1);
    assert_eq!(
        report.summary,
        SeverityCounts {
            pass: 0,
            warn: 0,
            crit: 5
        }
    );

    // 1. NixOS generations & switch
    assert_eq!(report.nixos.severity, Severity::Crit);
    assert_eq!(report.nixos.generations.len(), 3);
    assert_eq!(
        report.nixos.generations.first().map(|g| g.generation),
        Some(413)
    );
    assert_eq!(report.nixos.current_generation, Some(412));
    assert_eq!(report.nixos.current_matches_latest, Some(false));
    let sw = report
        .nixos
        .latest_switch
        .as_ref()
        .ok_or("missing latest_switch")?;
    assert_eq!(sw.unit, "clan-switch-britton-desktop-7f8a1b2c.service");
    assert_eq!(sw.exit_code, Some(101));
    assert!(!sw.succeeded);

    // 2. Enabled-but-inactive units
    assert_eq!(report.enabled_inactive.severity, Severity::Crit);
    let core_names: Vec<&str> = report
        .enabled_inactive
        .core_inactive
        .iter()
        .map(|u| u.unit.as_str())
        .collect();
    assert!(core_names.contains(&"rex.service"), "{core_names:?}");
    assert!(
        core_names.contains(&"kiln-web-service.service"),
        "{core_names:?}"
    );
    assert!(
        core_names.contains(&"rex-tailscale-serve.service"),
        "{core_names:?}"
    );
    assert_eq!(report.enabled_inactive.long_running_inactive.len(), 1);
    assert_eq!(
        report
            .enabled_inactive
            .long_running_inactive
            .first()
            .map(|u| u.unit.as_str()),
        Some("caddy.service")
    );
    assert_eq!(
        report.enabled_inactive.oneshots_and_timers_inactive.len(),
        2
    );

    // 3. Crash loops & coredump burn
    assert_eq!(report.crash_loops.severity, Severity::Crit);
    assert_eq!(report.crash_loops.crashing_units.len(), 1);
    let qwen = report
        .crash_loops
        .crashing_units
        .first()
        .ok_or("missing crashing unit")?;
    assert_eq!(qwen.unit, "qwen38-p150x2.service");
    assert_eq!(qwen.n_restarts, 47);
    assert!(qwen.is_crash_loop);
    assert_eq!(report.crash_loops.coredump_count, 2);
    assert_eq!(report.crash_loops.coredump_total_bytes, 9_663_676_416);

    // 4. Rex & OSC 7577
    assert_eq!(report.rex.severity, Severity::Crit);
    assert_eq!(report.rex.service_active, "inactive");
    assert!(!report.rex.socket_present);

    // 5. Orphaned Kiln claims
    assert_eq!(report.orphaned_claims.severity, Severity::Crit);
    assert_eq!(report.orphaned_claims.host_open_claims, 2);
    assert_eq!(report.orphaned_claims.orphaned_claims.len(), 2);
    assert!(report.orphaned_claims.active_claims.is_empty());
    assert!(
        report
            .orphaned_claims
            .orphaned_claims
            .iter()
            .any(|c| c.fence == Some(4689) && c.is_system_scope)
    );
    assert!(
        report
            .orphaned_claims
            .orphaned_claims
            .iter()
            .any(|c| c.fence == Some(4674) && !c.is_system_scope)
    );

    // Render text & JSON round-trip
    let text = render_host_report_text(&report);
    assert!(
        text.contains("[CRIT] 1. NixOS generations & switch:"),
        "{text}"
    );
    assert!(text.contains("exit_code=101"), "{text}");
    assert!(text.contains("CORE [user] rex.service"), "{text}");
    assert!(
        text.contains("CORE [system] kiln-web-service.service"),
        "{text}"
    );
    assert!(
        text.contains("LOOP [system] qwen38-p150x2.service"),
        "{text}"
    );
    assert!(text.contains("9.00 GiB"), "{text}");
    assert!(text.contains("ORPHAN [fence #4689]"), "{text}");
    assert!(
        text.contains("summary: CRIT (PASS=0 WARN=0 CRIT=5)"),
        "{text}"
    );

    let json = render_host_report_json(&report)?;
    let decoded: HostDiagnoseReport = serde_json::from_str(&json).map_err(|err| err.to_string())?;
    assert_eq!(decoded, report);
    Ok(())
}

#[test]
fn healthy_aspen3_fixture_passes_all_five_sections() -> Result<(), String> {
    let probe = healthy_aspen3_probe();
    let claims = healthy_aspen3_claims_json();
    let report = evaluate_probe_output(
        "aspen3",
        &probe,
        "http://100.110.43.11:8095/v1/claims",
        Ok(&claims),
    )?;

    assert!(report.is_ok);
    assert_eq!(report.overall_severity, Severity::Pass);
    assert_eq!(exit_code_for_host(&report), 0);
    assert_eq!(
        report.summary,
        SeverityCounts {
            pass: 5,
            warn: 0,
            crit: 0
        }
    );

    assert_eq!(report.nixos.current_generation, Some(214));
    assert_eq!(report.nixos.current_matches_latest, Some(true));
    let sw = report
        .nixos
        .latest_switch
        .as_ref()
        .ok_or("missing latest switch")?;
    assert_eq!(sw.unit, "onix-deploy-switch-9c12ab34.service");
    assert_eq!(sw.source, "journal");
    assert!(sw.succeeded);
    assert_eq!(sw.exit_code, Some(0));

    assert!(report.enabled_inactive.core_inactive.is_empty());
    assert!(report.enabled_inactive.long_running_inactive.is_empty());
    assert_eq!(
        report.enabled_inactive.oneshots_and_timers_inactive.len(),
        2
    );

    assert!(report.crash_loops.crashing_units.is_empty());
    assert_eq!(report.crash_loops.coredump_count, 0);

    assert_eq!(report.rex.service_active, "active");
    assert!(report.rex.socket_present);
    assert_eq!(report.rex.session_count, 2);
    assert_eq!(report.rex.block_count, 3);
    assert_eq!(report.rex.trusted_blocks, 2);
    assert_eq!(report.rex.untrusted_blocks, 0);
    assert_eq!(report.rex.none_blocks, 1);

    assert_eq!(report.orphaned_claims.host_open_claims, 2);
    assert!(report.orphaned_claims.orphaned_claims.is_empty());
    assert_eq!(report.orphaned_claims.active_claims.len(), 2);

    let text = render_host_report_text(&report);
    assert!(
        text.contains("summary: PASS (PASS=5 WARN=0 CRIT=0)"),
        "{text}"
    );
    let json = render_host_report_json(&report)?;
    let decoded: HostDiagnoseReport = serde_json::from_str(&json).map_err(|err| err.to_string())?;
    assert_eq!(decoded, report);
    Ok(())
}

#[test]
fn handles_untrusted_osc7577_text_coredumps_receipt_and_claims_error() -> Result<(), String> {
    let probe = r#"===KILN_HOST_DIAG_V1===
---META---
hostname=worker1
target_user=brittonr
target_uid=1000
timestamp=2026-12-09T04:55:00Z
---CURRENT_SYSTEM---
/nix/store/1111-nixos-system-worker1
---GENERATIONS---
12	2026-12-09T04:00:00-0500	/nix/store/1111-nixos-system-worker1
---SWITCH_UNITS---
---SWITCH_JOURNAL---
---SWITCH_RECEIPTS---
abc999.rc	2026-12-09T04:05:00-0500	101
---SYSTEM_ENABLED_INACTIVE---
---USER_ENABLED_INACTIVE---
---CRASHING_SYSTEM_UNITS---
---CRASHING_USER_UNITS---
---COREDUMPS---
Tue 2026-12-08 23:39:19 EST 3717169 1555 998 SIGABRT present /nix/store/bin/lean 640.2K
Tue 2026-12-08 23:39:47 EST 3720833 1555 998 SIGXFSZ present /nix/store/bin/lean 5.1M
---REX_STATUS---
service_active=active
service_substate=running
socket_path=/run/user/1000/rex/server.sock
socket_present=true
rex_bin_present=true
---REX_BLOCKS---
SESSION	session:1	main
BLOCK	session:1	main	block:1	omp	com.superlogical.terminal	untrusted	omp	no_rule
---PROCESSES---
1	0	systemd	/sbin/init
===KILN_HOST_DIAG_END===
"#;

    let report = evaluate_probe_output(
        "worker1",
        probe,
        "http://127.0.0.1:8095/v1/claims",
        Err("connection refused"),
    )?;

    assert_eq!(report.nixos.severity, Severity::Crit);
    let sw = report
        .nixos
        .latest_switch
        .as_ref()
        .ok_or("missing receipt")?;
    assert_eq!(sw.source, "receipt");
    assert_eq!(sw.exit_code, Some(101));
    assert!(!sw.succeeded);

    assert_eq!(report.crash_loops.severity, Severity::Warn);
    assert_eq!(report.crash_loops.coredump_count, 2);
    assert!(report.crash_loops.coredump_total_bytes > 5 * 1024 * 1024);

    assert_eq!(report.rex.severity, Severity::Warn);
    assert_eq!(report.rex.untrusted_blocks, 1);

    assert_eq!(report.orphaned_claims.severity, Severity::Warn);
    assert_eq!(
        report.orphaned_claims.fetch_error.as_deref(),
        Some("connection refused")
    );
    Ok(())
}

#[test]
fn ssh_probe_script_is_safe_non_autostarting_and_redacts_resume_secrets() {
    let script = build_ssh_probe_script(Some("brittonr"));
    assert!(script.contains("REQ_USER='brittonr'"));
    assert!(script.contains("--autostart=false"));
    assert!(script.contains(r#"coredumpctl list --since "1 hour ago""#));
    assert!(script.contains("com.superlogical.terminal.program_resume_records"));
    assert!(!script.contains("$c.command"));
    assert!(!script.contains("$c.env"));
    assert!(!script.contains("$c.reported_command"));
}

#[test]
fn claims_url_normalization_and_human_size_parsing() {
    assert_eq!(
        normalize_claims_url("http://100.110.43.11:8095/"),
        "http://100.110.43.11:8095/v1/claims"
    );
    assert_eq!(
        normalize_claims_url("http://100.110.43.11:8095/v1/claims"),
        "http://100.110.43.11:8095/v1/claims"
    );
    assert_eq!(
        resolve_claims_url(None, None, Some("http://100.110.43.11:8095"), None),
        "http://100.110.43.11:8095/v1/claims"
    );
    assert_eq!(parse_human_size("4.5G"), Some(4_831_838_208));
    assert_eq!(parse_human_size("512K"), Some(524_288));
    assert_eq!(parse_human_size("-"), Some(0));
    assert_eq!(parse_human_size("-5G"), None);
    assert_eq!(parse_human_size("NaN"), None);
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(1536), "1.5 KiB");
    assert_eq!(format_bytes(5 * 1024 * 1024), "5.00 MiB");
    assert_eq!(format_bytes(4_831_838_208), "4.50 GiB");
}

#[test]
fn empty_kiln_claims_url_does_not_shadow_kiln_url_or_hosts_toml() {
    let env_with_kiln_url = std::collections::BTreeMap::from([
        ("KILN_CLAIMS_URL", "   ".to_owned()),
        ("KILN_URL", "http://100.110.43.11:8095".to_owned()),
    ]);
    assert_eq!(
        resolve_host_claims_url_with(None, |k| env_with_kiln_url.get(k).cloned(), |_| None),
        "http://100.110.43.11:8095/v1/claims"
    );

    let env_empty_only = std::collections::BTreeMap::from([
        ("KILN_CLAIMS_URL", String::new()),
        ("KILN_URL", "  ".to_owned()),
        ("HOME", "/home/brittonr".to_owned()),
    ]);
    let hosts_toml =
        "default_host = \"aspen\"\n[hosts.aspen]\nurl = \"http://100.110.43.11:8095\"\n";
    assert_eq!(
        resolve_host_claims_url_with(
            None,
            |k| env_empty_only.get(k).cloned(),
            |path| {
                if path == std::path::Path::new("/home/brittonr/.config/kiln/hosts.toml") {
                    Some(hosts_toml.to_owned())
                } else {
                    None
                }
            },
        ),
        "http://100.110.43.11:8095/v1/claims"
    );
}
