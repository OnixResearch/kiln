//! ChaosControl-guided adversarial harness for standalone Rex protocol
//! parsers (`kiln-adapter-rex`: RFC 3339 timestamps, ports, process, resume).

use chaoscontrol_sdk::prelude::*;
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

pub fn run_protocol_and_rex_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();

    let mut saw_invalid_calendar_probe = false;
    let mut saw_rex_enrichment = false;

    let impossible_dates = [
        "2026-02-29T00:00:00Z",  // non-leap year Feb 29
        "2026-02-30T12:00:00Z",  // Feb 30
        "2026-02-31T23:59:59Z",  // Feb 31
        "2026-04-31T00:00:00Z",  // Apr 31
        "2026-06-31T00:00:00Z",  // Jun 31
        "2026-09-31T00:00:00Z",  // Sep 31
        "2026-11-31T00:00:00Z",  // Nov 31
        "1900-02-29T00:00:00Z",  // century non-leap year
        "2026-2-5T00:00:00Z",    // non-zero-padded date
        "+2026-01-01T00:00:00Z", // leading plus sign
    ];

    let valid_consecutive_pairs = [
        ("2024-02-28T00:00:00Z", "2024-02-29T00:00:00Z"), // leap year
        ("2024-02-29T00:00:00Z", "2024-03-01T00:00:00Z"),
        ("2026-02-28T00:00:00Z", "2026-03-01T00:00:00Z"), // non-leap year
        ("2000-02-28T00:00:00Z", "2000-02-29T00:00:00Z"), // 400-year leap
        ("2026-12-31T00:00:00Z", "2027-01-01T00:00:00Z"),
    ];

    for _step in 0..steps {
        match entropy.choose(2) {
            0 => {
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
                    let exact_day =
                        matches!((t1, t2), (Some(a), Some(b)) if b == a.saturating_add(86_400_000));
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
                    hasher.update(d1.as_bytes());
                }
            }
            _ => {
                // Adversarial Rex enrichment: ANSI escape injection, control chars,
                // out-of-range ports, and secret command/env redaction.
                saw_rex_enrichment = true;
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
        }
    }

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
        saw_rex_enrichment,
        "kiln.rex.enrichment_exercised",
        &json!({ "saw": saw_rex_enrichment })
    );
    oracle.record(
        "kiln.rex.enrichment_exercised",
        PropertyKind::Sometimes,
        saw_rex_enrichment,
    );

    (hasher.finalize().to_hex().to_string(), steps)
}
