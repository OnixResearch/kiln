//! Pure forensic evaluators for Rex / OSC 7577 resume coverage and orphaned Kiln claims.

use std::collections::BTreeSet;

use serde_json::Value;

use super::eval_system::{non_empty_value, parse_kv_section};
use super::types::{
    HostClaimCheck, OpenClaimRecord, OrphanedClaimsSection, Osc7577Status, ProcessEntry,
    RexBlockResume, RexResumeSection, Severity,
};

// ---------------------------------------------------------------------------
// Section 4: Rex & OSC 7577 resume coverage
// ---------------------------------------------------------------------------

pub(super) fn evaluate_rex_section(status_raw: &str, blocks_raw: &str) -> RexResumeSection {
    let kv = parse_kv_section(status_raw);
    let service_active = kv
        .get("service_active")
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "unknown".to_owned());
    let service_substate = non_empty_value(kv.get("service_substate"));
    let socket_path = kv.get("socket_path").cloned().unwrap_or_default();
    let socket_present = kv.get("socket_present").is_some_and(|v| v == "true");
    let rex_bin_present = kv.get("rex_bin_present").is_some_and(|v| v == "true");

    let mut sessions: BTreeSet<String> = BTreeSet::new();
    let mut blocks: Vec<RexBlockResume> = Vec::new();
    let mut probe_note: Option<String> = None;

    for line in blocks_raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        match cols.first().copied() {
            Some("SESSION") => {
                if let Some(sid) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    sessions.insert(sid.to_owned());
                }
            }
            Some("NOTE") => {
                if let Some(msg) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    probe_note = Some(msg.to_owned());
                }
            }
            Some("BLOCK") => {
                let Some(sid) = cols.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                    continue;
                };
                sessions.insert(sid.to_owned());
                let session_label = cols
                    .get(2)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let Some(block_id) = cols.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let block_label = cols
                    .get(4)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let creator_name = cols.get(5).map_or("unknown", |s| s.trim()).to_owned();
                let osc7577_status = match cols.get(6).map(|s| s.trim()) {
                    Some("trusted") => Osc7577Status::Trusted,
                    Some("untrusted") => Osc7577Status::Untrusted,
                    _ => Osc7577Status::None,
                };
                let program = cols
                    .get(7)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let rule_or_reason = cols
                    .get(8)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                blocks.push(RexBlockResume {
                    session_id: sid.to_owned(),
                    session_label,
                    block_id: block_id.to_owned(),
                    block_label,
                    creator_name,
                    osc7577_status,
                    program,
                    rule_or_reason,
                });
            }
            _ => {}
        }
    }

    let session_count = sessions.len();
    let block_count = blocks.len();
    let trusted_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::Trusted)
        .count();
    let untrusted_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::Untrusted)
        .count();
    let none_blocks = blocks
        .iter()
        .filter(|b| b.osc7577_status == Osc7577Status::None)
        .count();

    let (severity, summary) = if service_active != "active" || !socket_present {
        let sock_desc = if socket_present {
            "socket present"
        } else {
            "socket MISSING"
        };
        (
            Severity::Crit,
            format!("rex.service is {} and {}", service_active, sock_desc),
        )
    } else if !rex_bin_present {
        (
            Severity::Warn,
            "rex.service active & socket present, but `rex` CLI not found on target PATH"
                .to_owned(),
        )
    } else if let Some(note) = &probe_note {
        (
            Severity::Warn,
            format!("rex.service active & socket present, probe warning: {note}"),
        )
    } else if untrusted_blocks > 0 {
        (
            Severity::Warn,
            format!(
                "rex.service active; {} session(s), {} block(s) (OSC 7577: trusted={}, untrusted={}, none={})",
                session_count, block_count, trusted_blocks, untrusted_blocks, none_blocks
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "rex.service active & socket ready; {} session(s), {} block(s) (OSC 7577: trusted={}, untrusted={}, none={})",
                session_count, block_count, trusted_blocks, untrusted_blocks, none_blocks
            ),
        )
    };

    RexResumeSection {
        severity,
        summary,
        service_active,
        service_substate,
        socket_path,
        socket_present,
        rex_bin_present,
        session_count,
        block_count,
        trusted_blocks,
        untrusted_blocks,
        none_blocks,
        probe_note,
        blocks,
    }
}

// ---------------------------------------------------------------------------
// Section 5: Orphaned Kiln claims
// ---------------------------------------------------------------------------

pub(super) fn parse_processes(raw: &str) -> Vec<ProcessEntry> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let Some(pid) = cols.first().and_then(|s| s.trim().parse::<u32>().ok()) else {
            continue;
        };
        let uid = cols.get(1).and_then(|s| s.trim().parse::<u32>().ok());
        let comm = cols.get(2).map_or("", |s| s.trim()).to_owned();
        let args = cols.get(3).map_or("", |s| s.trim()).to_owned();
        if comm.is_empty() && args.is_empty() {
            continue;
        }
        out.push(ProcessEntry {
            pid,
            uid,
            comm,
            args,
        });
    }
    out
}

pub(super) fn evaluate_orphaned_claims_section(
    host: &str,
    resolved_hostname: Option<&str>,
    claims_url: &str,
    claims_response: Result<&str, &str>,
    processes: &[ProcessEntry],
    rex_blocks: &[RexBlockResume],
) -> OrphanedClaimsSection {
    let raw_json = match claims_response {
        Ok(body) => body,
        Err(err) => {
            return OrphanedClaimsSection {
                severity: Severity::Warn,
                summary: format!("could not fetch claims from {claims_url}: {err}"),
                claims_url: claims_url.to_owned(),
                fetch_error: Some(err.to_owned()),
                host_open_claims: 0,
                active_claims: Vec::new(),
                orphaned_claims: Vec::new(),
            };
        }
    };

    let all_claims = match parse_open_claims_json(raw_json) {
        Ok(claims) => claims,
        Err(err) => {
            return OrphanedClaimsSection {
                severity: Severity::Warn,
                summary: format!("malformed claims JSON from {claims_url}: {err}"),
                claims_url: claims_url.to_owned(),
                fetch_error: Some(err),
                host_open_claims: 0,
                active_claims: Vec::new(),
                orphaned_claims: Vec::new(),
            };
        }
    };

    let host_claims: Vec<OpenClaimRecord> = all_claims
        .into_iter()
        .filter(|claim| claim_matches_host(&claim.holder_host, host, resolved_hostname))
        .collect();

    let host_open_claims = host_claims.len();
    let mut active_claims = Vec::new();
    let mut orphaned_claims = Vec::new();

    for claim in host_claims {
        let checked = cross_reference_claim(claim, processes, rex_blocks);
        if checked.likely_orphaned {
            orphaned_claims.push(checked);
        } else {
            active_claims.push(checked);
        }
    }

    let has_orphaned_system_claim = orphaned_claims.iter().any(|c| c.is_system_scope);

    let (severity, summary) = if has_orphaned_system_claim {
        (
            Severity::Crit,
            format!(
                "{} likely orphaned claim(s) on host (including a system deploy lock!) out of {} open host claim(s)",
                orphaned_claims.len(),
                host_open_claims
            ),
        )
    } else if !orphaned_claims.is_empty() {
        (
            Severity::Warn,
            format!(
                "{} likely orphaned claim(s) out of {} open host claim(s)",
                orphaned_claims.len(),
                host_open_claims
            ),
        )
    } else {
        (
            Severity::Pass,
            format!(
                "0 orphaned claims ({} active open claim(s) verified on host)",
                active_claims.len()
            ),
        )
    };

    OrphanedClaimsSection {
        severity,
        summary,
        claims_url: claims_url.to_owned(),
        fetch_error: None,
        host_open_claims,
        active_claims,
        orphaned_claims,
    }
}

fn parse_open_claims_json(raw: &str) -> Result<Vec<OpenClaimRecord>, String> {
    let payload: Value = serde_json::from_str(raw).map_err(|err| format!("invalid JSON: {err}"))?;
    let rows = match &payload {
        Value::Object(map) => match map.get("claims") {
            Some(Value::Array(arr)) => arr.as_slice(),
            None => &[],
            Some(_) => return Err("'claims' field must be an array".to_owned()),
        },
        Value::Array(arr) => arr.as_slice(),
        _ => return Err("claims payload must be a JSON object or array".to_owned()),
    };

    let mut out = Vec::new();
    for entry in rows {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let state = obj.get("state").and_then(Value::as_str).unwrap_or("open");
        if !state.eq_ignore_ascii_case("open") {
            continue;
        }
        let holder = obj.get("holder").and_then(Value::as_object);
        let holder_host = holder
            .and_then(|h| h.get("host"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        if holder_host.is_empty() {
            continue;
        }
        let holder_tool = holder
            .and_then(|h| h.get("tool"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("unknown")
            .to_owned();
        let holder_session = holder
            .and_then(|h| h.get("session"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let (scope, is_system_scope) = format_claim_scope(obj);
        out.push(OpenClaimRecord {
            identity: obj
                .get("identity")
                .and_then(Value::as_str)
                .map(str::to_owned),
            fence: obj.get("fence").and_then(Value::as_i64),
            scope,
            is_system_scope,
            holder_tool,
            holder_host,
            holder_session,
            purpose: obj
                .get("purpose")
                .and_then(Value::as_str)
                .map(str::to_owned),
            expires_ms: obj.get("expires_ms").and_then(Value::as_u64),
        });
    }
    Ok(out)
}

fn format_claim_scope(obj: &serde_json::Map<String, Value>) -> (String, bool) {
    let mut parts = Vec::new();
    let mut is_system = false;
    if let Some(scope) = obj.get("scope").and_then(Value::as_object)
        && let Some((formatted, sys)) = format_single_scope(scope)
    {
        is_system |= sys;
        parts.push(formatted);
    }
    if let Some(extras) = obj.get("extra_scopes").and_then(Value::as_array) {
        let mut extra_count = 0_usize;
        for extra in extras {
            if let Some(extra_obj) = extra.as_object()
                && let Some((_, sys)) = format_single_scope(extra_obj)
            {
                is_system |= sys;
                extra_count = extra_count.saturating_add(1);
            }
        }
        if extra_count > 0 {
            parts.push(format!("(+{extra_count} more)"));
        }
    }
    if parts.is_empty() {
        ("unknown".to_owned(), false)
    } else {
        (parts.join(" "), is_system)
    }
}

fn format_single_scope(scope: &serde_json::Map<String, Value>) -> Option<(String, bool)> {
    let target = scope.get("target").and_then(Value::as_object)?;
    let target_name = target
        .get("repository")
        .or_else(|| target.get("machine"))
        .or_else(|| target.get("host"))
        .and_then(Value::as_str)?;
    let path = match scope.get("path") {
        Some(Value::Object(pmap)) => pmap.get("path").and_then(Value::as_str).unwrap_or("."),
        Some(Value::String(s)) => s.as_str(),
        _ => ".",
    };
    let is_system =
        (target.get("machine").is_some() || target.get("host").is_some()) && path == "system";
    Some((format!("{target_name} {path}"), is_system))
}

fn claim_matches_host(
    claim_host: &str,
    requested_host: &str,
    resolved_hostname: Option<&str>,
) -> bool {
    let norm_claim = short_hostname(claim_host);
    let target_from_cli = requested_host
        .rsplit_once('@')
        .map_or(requested_host, |(_, h)| h);
    if norm_claim.eq_ignore_ascii_case(short_hostname(target_from_cli)) {
        return true;
    }
    if let Some(resolved) = resolved_hostname
        && norm_claim.eq_ignore_ascii_case(short_hostname(resolved))
    {
        return true;
    }
    false
}

pub(super) fn short_hostname(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.split('.').next().unwrap_or(trimmed)
}

fn cross_reference_claim(
    claim: OpenClaimRecord,
    processes: &[ProcessEntry],
    rex_blocks: &[RexBlockResume],
) -> HostClaimCheck {
    // 1. Check for PID-encoded sessions such as `onix-deploy-2887103` or `pid=1234`.
    if let Some(expected_pid) = extract_session_pid(&claim.holder_tool, &claim.holder_session) {
        if let Some(proc_entry) = processes.iter().find(|p| p.pid == expected_pid) {
            return make_claim_check(
                claim,
                false,
                format!("live pid {} ({})", proc_entry.pid, proc_entry.comm),
            );
        }
        return make_claim_check(
            claim,
            true,
            format!("session pid {expected_pid} not running on host"),
        );
    }

    // 2. Check for direct session ID appearance in live process command lines.
    if let Some(token) = extract_session_search_token(&claim.holder_session)
        && let Some(proc_entry) = processes
            .iter()
            .find(|p| p.args.contains(token) || p.comm.contains(token))
    {
        let reason = format!(
            "matched session token `{token}` in pid {} ({})",
            proc_entry.pid, proc_entry.comm
        );
        return make_claim_check(claim, false, reason);
    }

    // 3. Check for any live process or live Rex block running the holder's tool.
    let tool_patterns = tool_process_patterns(&claim.holder_tool);
    if let Some(proc_entry) = processes
        .iter()
        .find(|p| process_matches_patterns(p, &tool_patterns))
    {
        let reason = format!(
            "matching `{}` process running: {} (pid {})",
            claim.holder_tool, proc_entry.comm, proc_entry.pid
        );
        return make_claim_check(claim, false, reason);
    }
    if let Some(block) = rex_blocks.iter().find(|b| {
        b.program.as_deref().is_some_and(|prog| {
            let lower = prog.to_ascii_lowercase();
            tool_patterns.iter().any(|pat| lower.contains(pat))
        })
    }) {
        let reason = format!(
            "matching Rex block {} running `{}`",
            block.block_id,
            block.program.as_deref().unwrap_or(&claim.holder_tool)
        );
        return make_claim_check(claim, false, reason);
    }

    make_claim_check(
        claim,
        true,
        "no live matching process or Rex block found on host".to_owned(),
    )
}

fn make_claim_check(
    claim: OpenClaimRecord,
    likely_orphaned: bool,
    reason: String,
) -> HostClaimCheck {
    HostClaimCheck {
        identity: claim.identity,
        fence: claim.fence,
        scope: claim.scope,
        is_system_scope: claim.is_system_scope,
        holder_tool: claim.holder_tool,
        holder_host: claim.holder_host,
        holder_session: claim.holder_session,
        purpose: claim.purpose,
        expires_ms: claim.expires_ms,
        likely_orphaned,
        reason,
    }
}

fn extract_session_pid(tool: &str, session: &str) -> Option<u32> {
    let trimmed = session.trim();
    if let Some(idx) = trimmed.find("pid=")
        && let Some(rest) = trimmed.get(idx + 4..)
    {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(pid) = digits.parse::<u32>()
            && pid > 0
        {
            return Some(pid);
        }
    }
    // `onix-deploy-<pid>` or `<tool>-<digits>` where all trailing chars are decimal digits
    // and length is 2..=7 (distinguishes Linux PIDs from 8-char hex UUID prefixes).
    if let Some((prefix, suffix)) = trimmed.rsplit_once('-')
        && !suffix.is_empty()
        && suffix.len() <= 7
        && suffix.bytes().all(|b| b.is_ascii_digit())
        && (prefix.eq_ignore_ascii_case(tool) || prefix.eq_ignore_ascii_case("onix-deploy"))
        && let Ok(pid) = suffix.parse::<u32>()
        && pid > 0
    {
        return Some(pid);
    }
    None
}

fn extract_session_search_token(session: &str) -> Option<&str> {
    let trimmed = session.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = trimmed.rsplit_once('-').map_or(trimmed, |(_, tail)| tail);
    if candidate.len() >= 6 {
        Some(candidate)
    } else if trimmed.len() >= 6 {
        Some(trimmed)
    } else {
        None
    }
}

fn tool_process_patterns(tool: &str) -> Vec<String> {
    let lower = tool.trim().to_ascii_lowercase();
    match lower.as_str() {
        "antigravity" | "agy" => vec!["antigravity".to_owned(), "agy".to_owned()],
        "claude" | "claude-code" => vec!["claude".to_owned()],
        "codex" => vec!["codex".to_owned()],
        "omp" => vec!["omp".to_owned()],
        "onix-deploy" => vec!["onix-deploy".to_owned()],
        other if !other.is_empty() => vec![other.to_owned()],
        _ => Vec::new(),
    }
}

fn process_matches_patterns(proc_entry: &ProcessEntry, patterns: &[String]) -> bool {
    let comm_lower = proc_entry.comm.to_ascii_lowercase();
    let args_lower = proc_entry.args.to_ascii_lowercase();
    patterns.iter().any(|pat| {
        if comm_lower == *pat || comm_lower.contains(pat.as_str()) {
            return true;
        }
        args_lower.split_whitespace().any(|tok| {
            let base = tok.rsplit('/').next().unwrap_or(tok);
            base == pat.as_str() || base.starts_with(&format!("{pat}-"))
        })
    })
}
