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
    for marker in [
        "SECRETSPEC_",
        "/run/secrets",
        "ghp_",
        "github_pat_",
        "rad_",
        "Bearer ",
    ] {
        if body.contains(marker) {
            return Err("swarm body contains a secret reference".to_string());
        }
    }
    for token in body.split(char::is_whitespace) {
        if token.len() >= super::model::MAX_TOKEN_RUN
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_+/=".contains(&byte))
        {
            return Err("swarm body contains a token-shaped value".to_string());
        }
    }
    Ok(())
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
    admit_fleet_facts(facts.target, facts.path, facts.purpose, &facts.signature)?;
    let body = alloc::format!(
        "Claiming {} {} through the Kiln fleet.\npurpose: {}\nholder: {} on {}\nfence: {}\nexpected lease: {} minutes\n\n{}\n",
        facts.target,
        facts.path,
        facts.purpose,
        facts.signature.tool,
        facts.signature.host,
        facts.fence,
        facts.lease_minutes,
        fleet_signature_line(&facts.signature),
    );
    admit_body(&body)?;
    Ok(body)
}

/// Render a redaction-checked fleet release body with the fleet signature line.
///
/// # Errors
/// Returns a diagnostic when a fact is invalid or the rendered body would carry
/// secret-shaped material.
pub fn format_fleet_release_body(
    facts: &super::model::FleetReleaseBodyFacts<'_>,
) -> Result<alloc::string::String, alloc::string::String> {
    admit_fleet_facts(facts.target, facts.path, facts.reason, &facts.signature)?;
    let body = alloc::format!(
        "Releasing {} {} through the Kiln fleet: {}\nholder: {} on {}\nfence: {}\n\n{}\n",
        facts.target,
        facts.path,
        facts.reason,
        facts.signature.tool,
        facts.signature.host,
        facts.fence,
        fleet_signature_line(&facts.signature),
    );
    admit_body(&body)?;
    Ok(body)
}

fn admit_fleet_facts(
    target: &str,
    path: &str,
    text: &str,
    signature: &super::model::FleetSignature<'_>,
) -> Result<(), alloc::string::String> {
    if !admit_field(target, super::model::MAX_REPOSITORY_BYTES)
        || !admit_field(path, super::model::MAX_SCOPE_BYTES)
    {
        return Err("swarm claim scope is invalid".to_string());
    }
    for field in [
        signature.coordinator,
        signature.tool,
        signature.host,
        signature.session,
    ] {
        if !admit_field(field, super::model::MAX_SCOPE_BYTES)
            || !field.bytes().all(|byte| byte.is_ascii_graphic())
        {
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

fn admit_field(value: &str, maximum: usize) -> bool {
    !value.is_empty()
        && value.len() <= maximum
        && value.trim() == value
        && value.is_ascii()
        && !value.bytes().any(|byte| byte.is_ascii_control())
}
