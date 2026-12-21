//! Optional read-only Mneme claim pre-flight enrichment for `kiln_claim`.
//!
//! Strictly opt-in via `KILN_MNEME_VAULT` (and fail-open if Mneme is absent):
//! on a granted claim response, queries `mneme playbook list` and
//! `mneme lab frontier` in read-only mode, delegates matching and BLAKE3
//! digesting to [`kiln_ci_core::mneme_preflight`], and returns a structured
//! briefing payload when non-empty.

use std::process::Command;

use kiln_ci_core::mneme_preflight::{
    ClaimPreflightBrief, MnemeNoGoBlocker, MnemePlaybookHint, build_claim_preflight_brief,
};

const ENV_MNEME_VAULT: &str = "KILN_MNEME_VAULT";
const ENV_MNEME_BIN: &str = "KILN_MNEME_BIN";
const ENV_MNEME_OPS_SCOPE: &str = "KILN_MNEME_OPS_SCOPE";
const ENV_MNEME_SELF_SCOPE: &str = "KILN_MNEME_SELF_SCOPE";

const DEFAULT_MNEME_BIN: &str = "mneme";
const DEFAULT_OPS_SCOPE: &str = "project:mneme-ops";
const DEFAULT_SELF_SCOPE: &str = "project:mneme-self";

/// Extracts claimed unit/scope strings from a `kiln_claim` JSON response body.
pub(super) fn extract_claim_units(response: &serde_json::Value) -> Vec<String> {
    let mut units = Vec::new();
    let Some(claim) = response.get("claim") else {
        return units;
    };
    if let Some(scope) = claim.get("scope").and_then(serde_json::Value::as_str)
        && !scope.trim().is_empty()
    {
        units.push(scope.to_owned());
    }
    for key in ["scopes", "units", "files"] {
        if let Some(items) = claim.get(key).and_then(serde_json::Value::as_array) {
            for item in items {
                if let Some(s) = item.as_str()
                    && !s.trim().is_empty()
                {
                    units.push(s.to_owned());
                }
            }
        }
    }
    units
}

/// Parses `mneme playbook list --json` output into pure pre-flight hints.
pub(super) fn parse_playbooks_json(value: &serde_json::Value) -> Vec<MnemePlaybookHint> {
    let entries = value
        .as_array()
        .or_else(|| value.get("playbooks").and_then(serde_json::Value::as_array))
        .or_else(|| value.get("items").and_then(serde_json::Value::as_array));
    let Some(entries) = entries else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(name) = entry
            .get("name")
            .or_else(|| entry.get("id"))
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let title = entry
            .get("title")
            .or_else(|| entry.get("summary"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        let triggers = entry
            .get("triggers")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.push(MnemePlaybookHint {
            name: name.to_owned(),
            title,
            triggers,
        });
    }
    out
}

/// Parses `mneme lab frontier --json` output into pure `no_go` blockers.
pub(super) fn parse_blockers_json(value: &serde_json::Value) -> Vec<MnemeNoGoBlocker> {
    let entries = value
        .get("blockers")
        .or_else(|| value.get("no_go_blockers"))
        .or_else(|| value.get("active_blockers"))
        .and_then(serde_json::Value::as_array);
    let Some(entries) = entries else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(target) = entry
            .get("target")
            .or_else(|| entry.get("subject"))
            .or_else(|| entry.get("id"))
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let reason = entry
            .get("reason")
            .or_else(|| entry.get("summary"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("active no_go blocker")
            .to_owned();
        let head_rev = entry
            .get("head_rev")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        out.push(MnemeNoGoBlocker {
            target: target.to_owned(),
            reason,
            head_rev,
        });
    }
    out
}

fn run_mneme_json(bin: &str, args: &[&str]) -> Option<serde_json::Value> {
    let output = Command::new(bin).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

/// Builds an optional Mneme pre-flight brief for a granted claim response.
///
/// Returns `None` immediately when `KILN_MNEME_VAULT` is unset or empty, or
/// when no playbooks or active blockers match the claimed units.
pub(super) fn query_claim_preflight(response: &serde_json::Value) -> Option<ClaimPreflightBrief> {
    let vault = std::env::var(ENV_MNEME_VAULT).ok()?;
    let vault = vault.trim();
    if vault.is_empty() {
        return None;
    }
    let units = extract_claim_units(response);
    if units.is_empty() {
        return None;
    }
    let bin = std::env::var(ENV_MNEME_BIN)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MNEME_BIN.to_owned());
    let ops_scope = std::env::var(ENV_MNEME_OPS_SCOPE)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_OPS_SCOPE.to_owned());
    let self_scope = std::env::var(ENV_MNEME_SELF_SCOPE)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_SELF_SCOPE.to_owned());

    let playbooks = run_mneme_json(
        &bin,
        &[
            "playbook",
            "list",
            "--workspace",
            vault,
            "--scope",
            &ops_scope,
            "--json",
        ],
    )
    .map(|v| parse_playbooks_json(&v))
    .unwrap_or_default();

    let blockers = run_mneme_json(
        &bin,
        &[
            "lab",
            "frontier",
            "--workspace",
            vault,
            "--scope",
            &self_scope,
            "--json",
        ],
    )
    .map(|v| parse_blockers_json(&v))
    .unwrap_or_default();

    let brief = build_claim_preflight_brief(&units, &playbooks, &blockers);
    if brief.is_empty() { None } else { Some(brief) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_units_and_parses_mneme_payloads() {
        let claim_response = serde_json::json!({
            "outcome": "granted",
            "claim": {
                "identity": "clm_123",
                "scope": "OnixResearch/mneme Cargo.toml",
                "units": ["crates/mneme-cli"]
            }
        });
        let units = extract_claim_units(&claim_response);
        assert_eq!(units.len(), 2);

        let playbooks_json = serde_json::json!({
            "playbooks": [{
                "name": "pin-core",
                "title": "Use just pin-core <rev>",
                "triggers": ["file:Cargo.toml"]
            }]
        });
        let blockers_json = serde_json::json!({
            "blockers": [{
                "target": "crates/mneme-cli",
                "reason": "known timeout on rev abc",
                "head_rev": "abc123"
            }]
        });

        let playbooks = parse_playbooks_json(&playbooks_json);
        let blockers = parse_blockers_json(&blockers_json);
        let brief = build_claim_preflight_brief(&units, &playbooks, &blockers);
        assert_eq!(brief.playbooks.len(), 1);
        assert_eq!(brief.active_blockers.len(), 1);
        assert_eq!(
            brief.playbooks.first().map(|p| p.name.as_str()),
            Some("pin-core")
        );
        assert_eq!(
            brief.active_blockers.first().map(|b| b.target.as_str()),
            Some("crates/mneme-cli")
        );
    }
}
