//! ChaosControl-guided adversarial harness for open terminal protocols
//! (`kiln-ui-core`: OSC 7501, OSC 7577, OSC 7) and standalone Rex protocol
//! parsers (`kiln-adapter-rex`: RFC 3339 timestamps, ports, process, resume).

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

pub fn run_protocol_and_rex_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    let mut resume_store = kiln_ui_core::terminal_protocol::ProgramResumeStore::default();
    let mut model_resumes: BTreeMap<u32, u64> = BTreeMap::new();
    let mut status_store = kiln_ui_core::terminal_protocol::ProgramStatusStore::default();
    let token = "chaos-osc7577-secret-token";

    let mut saw_out_of_order_resume = false;
    let mut saw_invalid_calendar_probe = false;
    let mut saw_hierarchical_clear = false;

    let impossible_dates = [
        "2026-02-29T00:00:00Z", // non-leap year Feb 29
        "2026-02-30T12:00:00Z", // Feb 30
        "2026-02-31T23:59:59Z", // Feb 31
        "2026-04-31T00:00:00Z", // Apr 31
        "2026-06-31T00:00:00Z", // Jun 31
        "2026-09-31T00:00:00Z", // Sep 31
        "2026-11-31T00:00:00Z", // Nov 31
        "1900-02-29T00:00:00Z", // century non-leap year
        "2026-2-5T00:00:00Z",   // non-zero-padded date
        "+2026-01-01T00:00:00Z", // leading plus sign
    ];

    let valid_consecutive_pairs = [
        ("2024-02-28T00:00:00Z", "2024-02-29T00:00:00Z"), // leap year
        ("2024-02-29T00:00:00Z", "2024-03-01T00:00:00Z"),
        ("2026-02-28T00:00:00Z", "2026-03-01T00:00:00Z"), // non-leap year
        ("2000-02-28T00:00:00Z", "2000-02-29T00:00:00Z"), // 400-year leap
        ("2026-12-31T00:00:00Z", "2027-01-01T00:00:00Z"),
    ];

    for step in 0..steps {
        match entropy.choose(5) {
            0 => {
                // Stateful OSC 7577 ProgramResumeStore with out-of-order timestamps & replays.
                let pid = u32::try_from(100 + entropy.choose(8)).unwrap_or(100);
                let is_clear = entropy.choose(4) == 0;
                let ts = 1_733_000_000_u64.saturating_add(u64::try_from(entropy.choose(20)).unwrap_or(0));

                if let Some(&existing_max) = model_resumes.values().max()
                    && ts < existing_max
                {
                    saw_out_of_order_resume = true;
                }

                let action = if is_clear {
                    kiln_ui_core::terminal_protocol::ProgramResumeAction::Clear
                } else {
                    kiln_ui_core::terminal_protocol::ProgramResumeAction::Resume {
                        argv: vec![
                            "/nix/store/xyz-claude/bin/claude".to_owned(),
                            format!("--secret=top-secret-{step}"),
                        ],
                        cwd: Some("/home/brittonr/git/kiln".to_owned()),
                    }
                };
                let report = kiln_ui_core::terminal_protocol::ProgramResumeReport {
                    pid,
                    time: ts,
                    action,
                };
                if let Ok(seq) = report.encode(token) {
                    let parsed_list =
                        kiln_ui_core::terminal_protocol::extract_osc7577_sequences(&seq);
                    if let Some(parsed) = parsed_list.first() {
                        // Also probe forged MAC rejection before valid application.
                        let forged_rejected = !resume_store.apply_verified(parsed, "forged-token");
                        cc_assert_always!(
                            forged_rejected,
                            "kiln.osc7577.forged_mac_rejected",
                            &json!({ "pid": pid, "step": step })
                        );
                        oracle.record(
                            "kiln.osc7577.forged_mac_rejected",
                            PropertyKind::Always,
                            forged_rejected,
                        );

                        let accepted = resume_store.apply_verified(parsed, token);
                        if accepted {
                            if is_clear {
                                model_resumes.remove(&pid);
                            } else {
                                let prev = model_resumes.get(&pid).copied().unwrap_or(0);
                                if ts >= prev {
                                    model_resumes.insert(pid, ts);
                                }
                            }
                        }

                        // Invariant: chosen() must always hold the maximum timestamp among all
                        // active records (never regressing to an older/stale timestamp!).
                        let expected_max = model_resumes.values().copied().max();
                        let actual_chosen_time = resume_store.chosen().map(|r| r.time);
                        let chosen_is_newest = actual_chosen_time == expected_max;
                        cc_assert_always!(
                            chosen_is_newest,
                            "kiln.osc7577.chosen_is_always_max_timestamp_record",
                            &json!({
                                "step": step,
                                "pid": pid,
                                "incoming_ts": ts,
                                "is_clear": is_clear,
                                "expected_max_ts": expected_max,
                                "actual_chosen_ts": actual_chosen_time,
                            })
                        );
                        oracle.record(
                            "kiln.osc7577.chosen_is_always_max_timestamp_record",
                            PropertyKind::Always,
                            chosen_is_newest,
                        );
                        hasher.update(&ts.to_le_bytes());
                    }
                }
            }
            1 => {
                // Adversarial RFC 3339 calendar & formatting validation in kiln-adapter-rex.
                saw_invalid_calendar_probe = true;
                let bad_idx = entropy.choose(impossible_dates.len());
                let bad_date = impossible_dates
                    .get(bad_idx)
                    .copied()
                    .unwrap_or("2026-02-31T00:00:00Z");
                let rejected = kiln_adapter_rex::parse_rfc3339_to_epoch_ms(bad_date).is_none();
                cc_assert_always!(
                    rejected,
                    "kiln.rex.rfc3339_rejects_impossible_calendar_dates",
                    &json!({ "date": bad_date, "parsed": kiln_adapter_rex::parse_rfc3339_to_epoch_ms(bad_date) })
                );
                oracle.record(
                    "kiln.rex.rfc3339_rejects_impossible_calendar_dates",
                    PropertyKind::Always,
                    rejected,
                );

                let pair_idx = entropy.choose(valid_consecutive_pairs.len());
                if let Some(&(d1, d2)) = valid_consecutive_pairs.get(pair_idx) {
                    let t1 = kiln_adapter_rex::parse_rfc3339_to_epoch_ms(d1);
                    let t2 = kiln_adapter_rex::parse_rfc3339_to_epoch_ms(d2);
                    let exact_day = matches!((t1, t2), (Some(a), Some(b)) if b == a.saturating_add(86_400_000));
                    cc_assert_always!(
                        exact_day,
                        "kiln.rex.rfc3339_strict_monotonic_across_valid_days",
                        &json!({ "d1": d1, "d2": d2, "t1": t1, "t2": t2 })
                    );
                    oracle.record(
                        "kiln.rex.rfc3339_strict_monotonic_across_valid_days",
                        PropertyKind::Always,
                        exact_day,
                    );
                }
            }
            2 => {
                // OSC 7501 hierarchical clear: clearing "a" must remove "a" and "a/b"
                // while NEVER colliding with sibling "ab".
                saw_hierarchical_clear = true;
                status_store.apply(kiln_ui_core::terminal_protocol::ProgramStatusReport {
                    state: kiln_ui_core::terminal_protocol::ProgramState::Working,
                    id: Some("a".to_owned()),
                    kind: None,
                    progress: Some(10),
                    app: Some("omp".to_owned()),
                    title: None,
                    msg: None,
                });
                status_store.apply(kiln_ui_core::terminal_protocol::ProgramStatusReport {
                    state: kiln_ui_core::terminal_protocol::ProgramState::Blocked,
                    id: Some("a/b".to_owned()),
                    kind: Some(kiln_ui_core::terminal_protocol::BlockedKind::Permission),
                    progress: None,
                    app: None,
                    title: None,
                    msg: Some("child".to_owned()),
                });
                status_store.apply(kiln_ui_core::terminal_protocol::ProgramStatusReport {
                    state: kiln_ui_core::terminal_protocol::ProgramState::Done,
                    id: Some("ab".to_owned()),
                    kind: None,
                    progress: None,
                    app: Some("claude".to_owned()),
                    title: None,
                    msg: Some("sibling".to_owned()),
                });
                let inherited_ok = status_store.effective_app(Some("a/b")) == Some("omp");
                status_store.apply(kiln_ui_core::terminal_protocol::ProgramStatusReport::clear(
                    Some("a"),
                ));
                let active = status_store.active_records();
                let no_collateral = inherited_ok
                    && active.iter().all(|r| r.id.as_deref() != Some("a") && r.id.as_deref() != Some("a/b"))
                    && active.iter().any(|r| r.id.as_deref() == Some("ab"));
                cc_assert_always!(
                    no_collateral,
                    "kiln.osc7501.hierarchical_clear_no_sibling_collateral",
                    &json!({ "inherited_ok": inherited_ok, "remaining": active.len() })
                );
                oracle.record(
                    "kiln.osc7501.hierarchical_clear_no_sibling_collateral",
                    PropertyKind::Always,
                    no_collateral,
                );
            }
            3 => {
                // Adversarial Rex enrichment: ANSI escape injection, control chars,
                // out-of-range ports, and secret command/env redaction.
                let mut pane = kiln_adapter_rex::protocol::base_pane_from_block(
                    &kiln_adapter_rex::RexSessionItem {
                        session_id: "s1".to_owned(),
                        label: "\x1b[31mkiln\x07\x1b]0;evil\x07".to_owned(),
                    },
                    &kiln_adapter_rex::RexBlockItem {
                        block_id: Some("block:01234567-89ab-cdef-0123-456789abcde1".to_owned()),
                        label: "agent\x1b[2J\r\n".to_owned(),
                        creator_name: Some(kiln_adapter_rex::REX_TERMINAL_CREATOR.to_owned()),
                        flavor: Some("terminal".to_owned()),
                        placement: String::new(),
                        window_id: Some("w1".to_owned()),
                        owner: None,
                    },
                );
                let ports_payload = json!({
                    "ports": [
                        { "port": 0, "protocol": "tcp" },
                        { "port": 8095, "protocol": "TCP" },
                        { "port": 3000, "protocol": "tcp" },
                        { "port": 8095, "protocol": "tcp" },
                        { "port": 53, "protocol": "udp" },
                    ]
                });
                let ports_bytes = serde_json::to_vec(&ports_payload).unwrap_or_default();
                kiln_adapter_rex::protocol::enrich_from_ports(&mut pane, &ports_bytes);

                let resume_payload = json!({
                    "records": [{
                        "chosen": true,
                        "program": "/nix/store/abc/bin/\x1b[31mclaude\x1b[0m",
                        "command": ["claude", "--token", "SECRET_REX_TOKEN_123"],
                        "env": { "OPENAI_API_KEY": "sk-secret-xyz" },
                        "trusted": true
                    }]
                });
                let resume_bytes = serde_json::to_vec(&resume_payload).unwrap_or_default();
                kiln_adapter_rex::protocol::enrich_from_resume_records(&mut pane, &resume_bytes);

                let ports_ok = pane.listening_ports == vec![3000, 8095];
                let serialized = serde_json::to_string(&pane).unwrap_or_default();
                let clean_and_redacted = ports_ok
                    && pane.resume_program.as_deref() == Some("claude")
                    && !serialized.contains('\x1b')
                    && !serialized.contains("SECRET_REX_TOKEN_123")
                    && !serialized.contains("sk-secret-xyz");
                cc_assert_always!(
                    clean_and_redacted,
                    "kiln.rex.enrichment_sanitized_and_redacted",
                    &json!({
                        "ports": pane.listening_ports,
                        "resume_program": pane.resume_program,
                    })
                );
                oracle.record(
                    "kiln.rex.enrichment_sanitized_and_redacted",
                    PropertyKind::Always,
                    clean_and_redacted,
                );
                hasher.update(serialized.as_bytes());
            }
            _ => {
                // Adversarial OSC 7 PWD parsing.
                let samples = [
                    ("file://host/home/brittonr/my%20repo", true),
                    ("file://host/tmp/%00evil", false),
                    ("file://host/tmp/%ZZbad", false),
                    ("file://host/tmp/%2", false),
                    ("relative/path", false),
                    ("file://host/tmp/a\x7fb", false),
                    ("/home/brittonr/git/kiln", true),
                ];
                let idx = entropy.choose(samples.len());
                if let Some(&(raw, expect_some)) = samples.get(idx) {
                    let parsed = kiln_ui_core::terminal_protocol::parse_osc7_pwd(raw);
                    let valid_shape = match &parsed {
                        Some(p) => expect_some && p.starts_with('/') && !p.chars().any(char::is_control),
                        None => !expect_some,
                    };
                    cc_assert_always!(
                        valid_shape,
                        "kiln.osc7.pwd_strict_decode",
                        &json!({ "raw": raw, "parsed": parsed, "expect_some": expect_some })
                    );
                    oracle.record("kiln.osc7.pwd_strict_decode", PropertyKind::Always, valid_shape);
                }
            }
        }
    }

    cc_assert_sometimes!(
        saw_out_of_order_resume,
        "kiln.osc7577.out_of_order_exercised",
        &json!({ "saw": saw_out_of_order_resume })
    );
    oracle.record(
        "kiln.osc7577.out_of_order_exercised",
        PropertyKind::Sometimes,
        saw_out_of_order_resume,
    );

    cc_assert_sometimes!(
        saw_invalid_calendar_probe,
        "kiln.rex.invalid_calendar_probed",
        &json!({ "saw": saw_invalid_calendar_probe })
    );
    oracle.record(
        "kiln.rex.invalid_calendar_probed",
        PropertyKind::Sometimes,
        saw_invalid_calendar_probe,
    );

    cc_assert_sometimes!(
        saw_hierarchical_clear,
        "kiln.osc7501.hierarchical_clear_exercised",
        &json!({ "saw": saw_hierarchical_clear })
    );
    oracle.record(
        "kiln.osc7501.hierarchical_clear_exercised",
        PropertyKind::Sometimes,
        saw_hierarchical_clear,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
