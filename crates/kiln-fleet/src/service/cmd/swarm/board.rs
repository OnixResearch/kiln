//! Swarm message board posting and reading commands.

const MAX_SEQ_FILTERS: usize = 256;

pub(super) fn post_entry(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &["--swarm", "--sender", "--kind", "--body"],
        &["--mentions", "--reply-to", "--commit", "--server"],
    )?;
    let mentions: Vec<serde_json::Value> = parsed.get("--mentions").map_or_else(Vec::new, |raw| {
        raw.split(',')
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .map(parse_mention_arg)
            .collect()
    });
    let mut body = serde_json::json!({
        "sender": super::super::args::required(&parsed, "--sender")?,
        "kind": super::super::args::required(&parsed, "--kind")?,
        "mentions": mentions,
        "body": super::super::args::required(&parsed, "--body")?,
    });
    super::super::args::insert_number(&mut body, &parsed, "--reply-to", "in_reply_to")?;
    if let (Some(commit), Some(object)) = (parsed.get("--commit"), body.as_object_mut()) {
        object.insert("candidate_commit".into(), serde_json::json!(commit));
    }
    let path = format!(
        "/v1/swarms/{}/board",
        super::super::args::identity(&parsed, "--swarm")?
    );
    super::super::transport::call(&parsed, "POST", path, Some(body))
}

pub(super) fn read_entries(rest: &[String]) -> Result<i32, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        rest,
        &["--swarm"],
        &["--since", "--limit", "--seqs", "--member", "--server"],
    )?;
    let mut query = Vec::with_capacity(4);
    if parsed.contains_key("--since") {
        query.push(format!(
            "since={}",
            super::super::args::number(&parsed, "--since")?
        ));
    }
    if parsed.contains_key("--limit") {
        query.push(format!(
            "limit={}",
            super::super::args::number(&parsed, "--limit")?
        ));
    }
    if let Some(seqs) = parsed.get("--seqs") {
        query.push(format!("seqs={}", parse_seq_filter(seqs)?));
    }
    if let Some(member) = parsed.get("--member") {
        validate_member_filter(member)?;
        query.push(format!("member={member}"));
    }
    let base = format!(
        "/v1/swarms/{}/board",
        super::super::args::identity(&parsed, "--swarm")?
    );
    let path = if query.is_empty() {
        base
    } else {
        format!("{base}?{}", query.join("&"))
    };
    super::super::transport::call(&parsed, "GET", path, None)
}

fn parse_seq_filter(seqs: &str) -> Result<String, super::super::args::Usage> {
    let mut validated = Vec::with_capacity(seqs.split(',').count().min(MAX_SEQ_FILTERS));
    for token in seqs.split(',') {
        if validated.len() >= MAX_SEQ_FILTERS {
            return Err(super::super::args::Usage(format!(
                "--seqs must not exceed {MAX_SEQ_FILTERS} entries"
            )));
        }
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(super::super::args::Usage(
                "--seqs must be a comma-separated list of positive integers".into(),
            ));
        }
        let parsed = token.parse::<u64>().map_err(|_| {
            super::super::args::Usage(
                "--seqs must be a comma-separated list of positive integers".into(),
            )
        })?;
        validated.push(parsed.to_string());
    }
    if validated.is_empty() {
        return Err(super::super::args::Usage(
            "--seqs must be a comma-separated list of positive integers".into(),
        ));
    }
    Ok(validated.join(","))
}

fn validate_member_filter(member: &str) -> Result<(), super::super::args::Usage> {
    let mut bytes = member.bytes();
    let is_valid = !member.is_empty()
        && member.len() <= kiln_fleet_core::MAX_MEMBER_NAME_BYTES
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !is_valid {
        return Err(super::super::args::Usage(
            "--member must match [a-z0-9][a-z0-9-]* within 64 bytes".into(),
        ));
    }
    Ok(())
}

fn parse_mention_arg(token: &str) -> serde_json::Value {
    let trimmed = token.strip_prefix('@').unwrap_or(token);
    if trimmed == "all" {
        serde_json::json!({ "kind": "all" })
    } else if let Some(role) = trimmed.strip_prefix("role:") {
        serde_json::json!({ "kind": "role", "target": role })
    } else {
        serde_json::json!({ "kind": "member", "target": trimmed })
    }
}
