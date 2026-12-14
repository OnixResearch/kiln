//! Subject parsing, body formatting, and redaction checks for swarm articles.

use alloc::string::ToString;

// r[impl kiln.implementation.swarm.claims]
/// Parse a claim subject. Unknown verbs, malformed scopes and non-ASCII fields
/// return [`super::model::ClaimArticle::Other`]; they never authorize or defer anything.
#[must_use]
pub fn parse_subject(subject: &str) -> super::model::ClaimArticle {
    if subject.len() > super::model::MAX_SUBJECT_BYTES {
        return super::model::ClaimArticle::Other;
    }
    let Some((verb, rest)) = subject.split_once(' ') else {
        return super::model::ClaimArticle::Other;
    };
    let (repository, scope) = match rest.split_once(' ') {
        Some((repository, scope)) => (repository.trim(), scope.trim()),
        None => (rest.trim(), ""),
    };
    if !admit_field(repository, super::model::MAX_REPOSITORY_BYTES)
        || !admit_field(scope, super::model::MAX_SCOPE_BYTES)
    {
        return super::model::ClaimArticle::Other;
    }
    let parsed = super::model::ClaimScope {
        repository: repository.to_string(),
        scope: scope.to_string(),
    };
    match verb {
        "CLAIM" => super::model::ClaimArticle::Claim(parsed),
        "RELEASE" => super::model::ClaimArticle::Release(parsed),
        _ => super::model::ClaimArticle::Other,
    }
}

/// Build one `CLAIM <repository> <scope>` subject.
///
/// # Errors
/// Returns a bounded diagnostic when either field is empty or invalid.
pub fn claim_subject(
    repository: &str,
    scope: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    subject("CLAIM", repository, scope)
}

/// Build one `RELEASE <repository> <scope>` subject.
///
/// # Errors
/// Returns a bounded diagnostic when either field is empty or invalid.
pub fn release_subject(
    repository: &str,
    scope: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    subject("RELEASE", repository, scope)
}

fn subject(
    verb: &str,
    repository: &str,
    scope: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    if !admit_field(repository, super::model::MAX_REPOSITORY_BYTES)
        || !admit_field(scope, super::model::MAX_SCOPE_BYTES)
    {
        return Err("swarm claim scope is invalid".to_string());
    }
    let value = alloc::format!("{verb} {repository} {scope}");
    if value.len() > super::model::MAX_SUBJECT_BYTES {
        return Err("swarm claim subject exceeds its bound".to_string());
    }
    Ok(value)
}

const SECRET_MARKERS: [&str; 6] = [
    "SECRETSPEC_",
    "/run/secrets",
    "ghp_",
    "github_pat_",
    "rad_",
    "Bearer ",
];

const CLAIM_HEADER_CONTINUATIONS: [&str; 2] = ["through the Kiln fleet.\n", "for Kiln attempt "];
const RELEASE_HEADER_CONTINUATIONS: [&str; 2] = ["through the Kiln fleet: ", "after Kiln attempt "];

/// Render a redaction-checked claim body with the required signature line.
///
/// # Errors
/// Returns a diagnostic when a fact is invalid or the rendered body would carry
/// secret-shaped material.
pub fn format_claim_body(
    facts: &super::model::ClaimBodyFacts<'_>,
) -> Result<alloc::string::String, alloc::string::String> {
    if facts.lease_minutes == 0 {
        return Err("swarm claim lease must be positive".to_string());
    }
    if !admit_field(&facts.scope.repository, super::model::MAX_REPOSITORY_BYTES)
        || !admit_field(&facts.scope.scope, super::model::MAX_SCOPE_BYTES)
    {
        return Err("swarm claim scope is invalid".to_string());
    }
    for field in [facts.work, facts.attempt, facts.base_revision, facts.host] {
        if !admit_field(field, super::model::MAX_SCOPE_BYTES) {
            return Err("swarm claim fact is invalid".to_string());
        }
    }
    let body = alloc::format!(
        "Claiming {} {} for Kiln attempt {}.\nwork: {}\nbase revision: {}\nexpected lease: {} minutes\n\n— kiln on {}, attempt {}\n",
        facts.scope.repository,
        facts.scope.scope,
        facts.attempt,
        facts.work,
        facts.base_revision,
        facts.lease_minutes,
        facts.host,
        facts.attempt,
    );
    admit_body(&body)?;
    Ok(body)
}

/// Render a redaction-checked release body with the required signature line.
///
/// # Errors
/// Returns a diagnostic when a fact is invalid or the rendered body would carry
/// secret-shaped material.
pub fn format_release_body(
    scope: &super::model::ClaimScope,
    attempt: &str,
    reason: &str,
    host: &str,
) -> Result<alloc::string::String, alloc::string::String> {
    if !admit_field(&scope.repository, super::model::MAX_REPOSITORY_BYTES)
        || !admit_field(&scope.scope, super::model::MAX_SCOPE_BYTES)
    {
        return Err("swarm claim scope is invalid".to_string());
    }
    for field in [attempt, reason, host] {
        if !admit_field(field, super::model::MAX_SCOPE_BYTES) {
            return Err("swarm release fact is invalid".to_string());
        }
    }
    let body = alloc::format!(
        "Releasing {} {} after Kiln attempt {}: {}\n\n— kiln on {}, attempt {}\n",
        scope.repository,
        scope.scope,
        attempt,
        reason,
        host,
        attempt,
    );
    admit_body(&body)?;
    Ok(body)
}

/// Admit a body for publication. Rejects oversized bodies, control characters,
/// secret references and token-shaped runs.
///
/// Valid `<target> <path>` scope slots in Kiln's structured claim/release
/// lead-in line are exempted from the generic token-run check so long
/// `<owner>/<repo>` slugs and repo/machine paths are not misclassified as
/// secrets, while still enforcing overall body bounds, control-char checks,
/// secret-marker checks, and full token-run checks on all remaining text
/// (`purpose`, `reason`, signature, etc.).
///
/// # Errors
/// Returns a bounded diagnostic naming the refused class.
pub fn admit_body(body: &str) -> Result<(), alloc::string::String> {
    if body.is_empty() || body.len() > super::model::MAX_BODY_BYTES {
        return Err("swarm body exceeds its bound".to_string());
    }
    if body
        .bytes()
        .any(|byte| byte.is_ascii_control() && byte != b'\n' && byte != b'\t')
    {
        return Err("swarm body contains a control character".to_string());
    }
    if contains_secret_marker(body) {
        return Err("swarm body contains a secret reference".to_string());
    }
    let body_to_scan = strip_admitted_claim_header_scopes(body).unwrap_or(body);
    reject_token_shaped_runs(body_to_scan)
}

fn finalize_fleet_body(
    target: &str,
    path: &str,
    text: &str,
    signature: &super::model::FleetSignature<'_>,
    header_line: alloc::string::String,
    lease_line: Option<alloc::string::String>,
    fence: u64,
) -> Result<alloc::string::String, alloc::string::String> {
    admit_fleet_facts(target, path, text, signature)?;
    let lease_suffix = lease_line.unwrap_or_default();
    let body = alloc::format!(
        "{header_line}\nholder: {} on {}\nfence: {fence}\n{lease_suffix}\n{}\n",
        signature.tool,
        signature.host,
        fleet_signature_line(signature),
    );
    admit_body(&body)?;
    Ok(body)
}

/// Render a redaction-checked fleet claim body with the signature line
/// `— kiln on <coordinator> for <tool> on <host>, session <session>`.
///
/// # Errors
/// Returns a diagnostic when a fact is invalid or the rendered body would carry
/// secret-shaped material.
pub fn format_fleet_claim_body(
    facts: &super::model::FleetClaimBodyFacts<'_>,
) -> Result<alloc::string::String, alloc::string::String> {
    if facts.lease_minutes == 0 {
        return Err("swarm claim lease must be positive".to_string());
    }
    finalize_fleet_body(
        facts.target,
        facts.path,
        facts.purpose,
        &facts.signature,
        alloc::format!(
            "Claiming {} {} through the Kiln fleet.\npurpose: {}",
            facts.target,
            facts.path,
            facts.purpose,
        ),
        Some(alloc::format!(
            "expected lease: {} minutes\n",
            facts.lease_minutes
        )),
        facts.fence,
    )
}

/// Render a redaction-checked fleet release body with the fleet signature line.
///
/// # Errors
/// Returns a diagnostic when a fact is invalid or the rendered body would carry
/// secret-shaped material.
pub fn format_fleet_release_body(
    facts: &super::model::FleetReleaseBodyFacts<'_>,
) -> Result<alloc::string::String, alloc::string::String> {
    finalize_fleet_body(
        facts.target,
        facts.path,
        facts.reason,
        &facts.signature,
        alloc::format!(
            "Releasing {} {} through the Kiln fleet: {}",
            facts.target,
            facts.path,
            facts.reason,
        ),
        None,
        facts.fence,
    )
}

fn admit_fleet_facts(
    target: &str,
    path: &str,
    text: &str,
    signature: &super::model::FleetSignature<'_>,
) -> Result<(), alloc::string::String> {
    if contains_secret_marker(target) || contains_secret_marker(path) {
        return Err("swarm body contains a secret reference".to_string());
    }
    if !admit_scope_token(target, super::model::MAX_REPOSITORY_BYTES)
        || !admit_scope_token(path, super::model::MAX_SCOPE_BYTES)
    {
        return Err("swarm claim scope is invalid".to_string());
    }
    for field in [
        signature.coordinator,
        signature.tool,
        signature.host,
        signature.session,
    ] {
        if !admit_scope_token(field, super::model::MAX_SCOPE_BYTES) {
            return Err("swarm fleet signature fact is invalid".to_string());
        }
    }
    if text.trim().is_empty() || text.chars().any(char::is_control) {
        return Err("swarm fleet fact is empty or contains a control character".to_string());
    }
    Ok(())
}

// Deviation from the design's `session <session>`: agent session ids are often
// UUID-shaped, which `admit_body` refuses as token-shaped runs, so the
// signature names the session by its first `SIGNATURE_SESSION_CHARS`.
fn fleet_signature_line(signature: &super::model::FleetSignature<'_>) -> alloc::string::String {
    alloc::format!(
        "— kiln on {} for {} on {}, session {}",
        signature.coordinator,
        signature.tool,
        signature.host,
        signature
            .session
            .get(..super::model::SIGNATURE_SESSION_CHARS)
            .unwrap_or(signature.session),
    )
}

fn contains_secret_marker(value: &str) -> bool {
    SECRET_MARKERS.iter().any(|marker| value.contains(marker))
}

fn reject_token_shaped_runs(text: &str) -> Result<(), alloc::string::String> {
    for token in text.split(char::is_whitespace) {
        if is_token_shaped(token) {
            return Err("swarm body contains a token-shaped value".to_string());
        }
    }
    Ok(())
}

const MIN_JWT_BYTES: usize = 20;
const MIN_SECRET_KEY_BYTES: usize = 16;
const MIN_AWS_KEY_BYTES: usize = 16;
const JWT_SEGMENT_COUNT: usize = 3;

fn is_token_shaped(token: &str) -> bool {
    let trimmed = trim_token_delimiters(token);
    if is_token_shaped_candidate(trimmed) {
        return true;
    }
    if let Some((_, rhs)) = trimmed.split_once('=') {
        let rhs_trimmed = trim_token_delimiters(rhs);
        if is_token_shaped_candidate(rhs_trimmed) {
            return true;
        }
    }
    false
}

fn trim_token_delimiters(token: &str) -> &str {
    token.trim_matches(|ch: char| {
        matches!(
            ch,
            '`' | '\''
                | '"'
                | ','
                | ';'
                | ':'
                | '.'
                | ')'
                | '('
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
        )
    })
}

fn is_token_shaped_candidate(candidate: &str) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if has_structured_secret_segment(candidate) {
        return true;
    }
    if candidate.len() < super::model::MAX_TOKEN_RUN
        || !candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_+/=".contains(&byte))
    {
        return false;
    }
    let has_digit = candidate.bytes().any(|byte| byte.is_ascii_digit());
    let has_base64_symbol = candidate.contains('+') || candidate.ends_with('=');
    has_digit || has_base64_symbol
}

fn has_structured_secret_segment(value: &str) -> bool {
    is_structured_secret(value) || value.split('/').any(is_structured_secret)
}

fn is_structured_secret(candidate: &str) -> bool {
    is_jwt_like(candidate) || is_prefixed_api_key(candidate) || is_aws_access_key(candidate)
}

fn is_jwt_like(candidate: &str) -> bool {
    if candidate.len() < MIN_JWT_BYTES || !candidate.starts_with("eyJ") {
        return false;
    }
    let mut segment_count: usize = 0;
    for segment in candidate.split('.') {
        segment_count = segment_count.saturating_add(1);
        if segment_count > JWT_SEGMENT_COUNT
            || segment.is_empty()
            || !segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return false;
        }
    }
    segment_count == JWT_SEGMENT_COUNT
}

fn is_prefixed_api_key(candidate: &str) -> bool {
    if candidate.len() < MIN_SECRET_KEY_BYTES
        || !candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return false;
    }
    if candidate.starts_with("sk_live_") || candidate.starts_with("sk_test_") {
        return true;
    }
    if let Some(rest) = candidate.strip_prefix("sk-") {
        let has_digit_or_upper = rest
            .bytes()
            .any(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase());
        let is_long_opaque_run = rest.len() >= super::model::MAX_TOKEN_RUN && !rest.contains('-');
        return has_digit_or_upper || is_long_opaque_run;
    }
    false
}

fn is_aws_access_key(candidate: &str) -> bool {
    if candidate.len() < MIN_AWS_KEY_BYTES
        || !candidate
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return false;
    }
    if candidate.starts_with("AKIA") {
        return true;
    }
    candidate.starts_with("ASIA") && candidate.bytes().any(|byte| byte.is_ascii_digit())
}

fn strip_admitted_claim_header_scopes(body: &str) -> Option<&str> {
    let (rest, continuations): (&str, &[&str]) = if let Some(rest) = body.strip_prefix("Claiming ")
    {
        (rest, &CLAIM_HEADER_CONTINUATIONS)
    } else {
        let rest = body.strip_prefix("Releasing ")?;
        (rest, &RELEASE_HEADER_CONTINUATIONS)
    };
    let (target, after_target) = rest.split_once(' ')?;
    let (path, after_path) = after_target.split_once(' ')?;
    let tail = continuations
        .iter()
        .find_map(|prefix| after_path.strip_prefix(prefix))?;
    if is_admitted_header_target(target) && is_admitted_header_path(path) {
        Some(tail)
    } else {
        None
    }
}

fn is_admitted_header_target(target: &str) -> bool {
    if !admit_scope_token(target, super::model::MAX_REPOSITORY_BYTES)
        || has_structured_secret_segment(target)
    {
        return false;
    }
    if let Some((owner, repo)) = target.split_once('/') {
        return !repo.contains('/') && is_repository_part(owner) && is_repository_part(repo);
    }
    let mut bytes = target.bytes();
    let is_machine = bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !is_machine {
        return false;
    }
    !is_token_shaped(target) || (target.contains('-') && !is_uuid_like(target))
}

use crate::is_repository_part;

fn is_admitted_header_path(path: &str) -> bool {
    if !admit_scope_token(path, super::model::MAX_SCOPE_BYTES)
        || path.contains('\\')
        || has_structured_secret_segment(path)
    {
        return false;
    }
    if path == "." {
        return true;
    }
    let normalized = path.strip_prefix('/').unwrap_or(path);
    let segments_valid = !normalized.is_empty()
        && normalized
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."));
    if !segments_valid {
        return false;
    }
    if !is_token_shaped(path) {
        return true;
    }
    if path.contains('/') {
        return !path.bytes().any(|byte| matches!(byte, b'+' | b'='));
    }
    !path.bytes().any(|byte| matches!(byte, b'+' | b'='))
        && path.contains('-')
        && !is_uuid_like(path)
        && path
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn is_uuid_like(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.get(8) == Some(&b'-')
        && bytes.get(13) == Some(&b'-')
        && bytes.get(18) == Some(&b'-')
        && bytes.get(23) == Some(&b'-')
        && bytes
            .iter()
            .enumerate()
            .all(|(idx, byte)| matches!(idx, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

fn admit_scope_token(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn admit_field(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.trim() == value
        && value.is_ascii()
        && !value.bytes().any(|byte| byte.is_ascii_control())
}
