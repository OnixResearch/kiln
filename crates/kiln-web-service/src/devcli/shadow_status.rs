//! `ci shadow-status`: project the live CI matrix onto the isolated
//! `kiln/ci-shadow` GitHub commit status.
//!
//! The context is always resolved through `ShadowIsolationPolicy`
//! (`StatusContext::shadow_aggregate`), so this command can never name the
//! authoritative `kiln/ci` context. Planning is pure and fail-closed: a matrix
//! that is missing, malformed or bound to a different project, repository or
//! revision is refused. Publication happens only with `--execute`.
// r[impl kiln.ci.forge.outbox]

use std::collections::BTreeMap;

use kiln_ci_core::forge_projection::{
    AttributeSummary, CommitState, MAX_DESCRIPTION_CHARS, RepositoryKey, RevisionSha,
    StatusContext,
};
use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;
use zeroize::Zeroizing;

use super::transport::Client;

/// The only GitHub origin production publication talks to.
pub(in crate::devcli) const GITHUB_API_ORIGIN: &str = "https://api.github.com";
/// Schema identity of the command's JSON output.
pub(in crate::devcli) const OUTPUT_SCHEMA: &str = "kiln.ci-shadow-status.v1";
const MAX_TOKEN_BYTES: usize = 4_096;
const MAX_IDENTIFIER_BYTES: usize = 128;

type Options<'a> = BTreeMap<&'a str, Vec<String>>;

/// Where the live matrix comes from; production reads the profile-pinned
/// HTTPS service, tests substitute a fixture.
pub(in crate::devcli) trait MatrixSource {
    fn fetch_matrix(&self, path: &str) -> Result<serde_json::Value, String>;
}

impl MatrixSource for Client {
    fn fetch_matrix(&self, path: &str) -> Result<serde_json::Value, String> {
        self.request(reqwest::Method::GET, path, None)
    }
}

/// Admitted command inputs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::devcli) struct ShadowStatusRequest {
    pub(in crate::devcli) project: String,
    pub(in crate::devcli) repository: RepositoryKey,
    pub(in crate::devcli) owner: String,
    pub(in crate::devcli) name: String,
    pub(in crate::devcli) revision: RevisionSha,
}

/// Exact GitHub `POST /repos/{owner}/{repo}/statuses/{sha}` body.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(in crate::devcli) struct ShadowStatusPayload {
    pub(in crate::devcli) context: String,
    pub(in crate::devcli) state: CommitState,
    pub(in crate::devcli) description: String,
    pub(in crate::devcli) target_url: String,
}

/// Result of one command run.
#[derive(Debug)]
pub(in crate::devcli) struct ShadowStatusOutcome {
    pub(in crate::devcli) output: serde_json::Value,
    pub(in crate::devcli) published: bool,
}

fn identifier(value: &str, what: &str) -> Result<(), String> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
    {
        return Err(format!("shadow-status {what} invalid"));
    }
    Ok(())
}

fn single<'a>(options: &'a Options<'_>, key: &str) -> Result<&'a str, String> {
    match options.get(key).map(Vec::as_slice) {
        Some([value]) => Ok(value.as_str()),
        _ => Err(format!("shadow-status option {key} required")),
    }
}

/// Parse and admit `--project`, `--repo` and `--revision`.
pub(in crate::devcli) fn parse_request(options: &Options<'_>) -> Result<ShadowStatusRequest, String> {
    let project = single(options, "--project")?;
    identifier(project, "project")?;
    let repo = single(options, "--repo")?;
    let repository = RepositoryKey::parse(repo).map_err(|_| "shadow-status repository invalid")?;
    let (owner, name) = repo
        .split_once('/')
        .ok_or("shadow-status repository invalid")?;
    let revision =
        RevisionSha::parse(single(options, "--revision")?).map_err(|_| "shadow-status revision invalid")?;
    Ok(ShadowStatusRequest {
        project: project.to_owned(),
        repository,
        owner: owner.to_owned(),
        name: name.to_owned(),
        revision,
    })
}

fn matrix_path(request: &ShadowStatusRequest) -> String {
    format!(
        "{}?repo={}&revision={}&limit=1",
        crate::ciproj::MATRIX_ROUTE,
        request.repository.as_str(),
        request.revision.as_str(),
    )
}

fn field<'a>(matrix: &'a serde_json::Value, key: &str) -> Result<&'a serde_json::Value, String> {
    matrix
        .get(key)
        .ok_or_else(|| format!("shadow-status matrix field {key} missing"))
}

fn text_field<'a>(matrix: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    field(matrix, key)?
        .as_str()
        .ok_or_else(|| format!("shadow-status matrix field {key} invalid"))
}

fn flag(matrix: &serde_json::Value, key: &str) -> Result<bool, String> {
    field(matrix, key)?
        .as_bool()
        .ok_or_else(|| format!("shadow-status matrix field {key} invalid"))
}

/// Map a verified matrix response to the `kiln/ci-shadow` payload.
///
/// # Errors
/// Fails closed on an unisolated policy, a malformed matrix, or a matrix that
/// is not bound to exactly the requested project, repository and revision.
pub(in crate::devcli) fn plan_payload(
    origin: &str,
    request: &ShadowStatusRequest,
    matrix: &serde_json::Value,
    policy: &ShadowIsolationPolicy,
) -> Result<ShadowStatusPayload, String> {
    let context = StatusContext::shadow_aggregate(policy)
        .map_err(|error| format!("shadow-status isolation refused ({})", error.code()))?;
    if text_field(matrix, "schema")? != crate::ciproj::MATRIX_SCHEMA {
        return Err("shadow-status matrix schema mismatch".into());
    }
    let repository = RepositoryKey::parse(text_field(matrix, "repository")?)
        .map_err(|_| "shadow-status matrix repository invalid")?;
    if repository != request.repository {
        return Err("shadow-status matrix repository mismatch".into());
    }
    let revision = RevisionSha::parse(text_field(matrix, "revision")?)
        .map_err(|_| "shadow-status matrix revision invalid")?;
    if revision != request.revision {
        return Err("shadow-status matrix revision mismatch".into());
    }
    if text_field(matrix, "project")? != request.project {
        return Err("shadow-status matrix project mismatch".into());
    }
    let run_id = text_field(matrix, "run_id")?;
    identifier(run_id, "matrix run id")?;
    let terminal = flag(matrix, "terminal")?;
    let gate_success = flag(matrix, "gate_success")?;
    let aggregate: CommitState = serde_json::from_value(field(matrix, "aggregate")?.clone())
        .map_err(|_| "shadow-status matrix aggregate invalid")?;
    let summary: AttributeSummary = serde_json::from_value(field(matrix, "summary")?.clone())
        .map_err(|_| "shadow-status matrix summary invalid")?;
    // Success is never projected for an unfinished run or a failed gate.
    let state = match aggregate {
        CommitState::Success if !terminal => CommitState::Pending,
        CommitState::Success if !gate_success => CommitState::Failure,
        CommitState::Success | CommitState::Pending | CommitState::Failure | CommitState::Error => {
            aggregate
        }
    };
    let description = format!(
        "Kiln shadow: {} of {} succeeded, {} failed, {} pending",
        summary.succeeded,
        summary.total,
        summary.failed.saturating_add(summary.dependency_failed),
        summary.queued.saturating_add(summary.running),
    );
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err("shadow-status description exceeds bound".into());
    }
    Ok(ShadowStatusPayload {
        context: context.as_str().to_owned(),
        state,
        description,
        target_url: format!("{origin}/api/runs/{run_id}"),
    })
}

fn token_from(value: &str) -> Result<Zeroizing<String>, String> {
    let token = value.trim();
    if token.is_empty()
        || token.len() > MAX_TOKEN_BYTES
        || !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("shadow-status GitHub credential invalid".into());
    }
    Ok(Zeroizing::new(token.to_owned()))
}

fn load_token(
    options: &Options<'_>,
    env: &crate::host::ProcessEnv,
) -> Result<Zeroizing<String>, String> {
    if let Some(values) = options.get("--token-file") {
        let [path] = values.as_slice() else {
            return Err("shadow-status option --token-file invalid".into());
        };
        let path = std::path::Path::new(path);
        if !path.is_absolute() {
            return Err("shadow-status token file must be an absolute path".into());
        }
        let bytes = Zeroizing::new(crate::worker::files::regular(path, MAX_TOKEN_BYTES, true)?);
        let text = std::str::from_utf8(&bytes).map_err(|_| "shadow-status GitHub credential invalid")?;
        return token_from(text);
    }
    let value = Zeroizing::new(
        env.var("GITHUB_TOKEN")
            .ok_or("shadow-status --execute requires GITHUB_TOKEN or --token-file")?,
    );
    token_from(&value)
}

/// Publish one `kiln/ci-shadow` commit status. Sent once; never retried.
///
/// # Errors
/// Refuses any payload whose context is not the isolated shadow context before
/// a connection is made. The token never appears in an error.
pub(in crate::devcli) fn publish_status(
    base: &str,
    token: &str,
    request: &ShadowStatusRequest,
    payload: &ShadowStatusPayload,
    timeout_ms: u64,
) -> Result<(), String> {
    let shadow = StatusContext::parse(&payload.context)
        .map_err(|_| "shadow-status publish context invalid")?;
    if !shadow.is_shadow() {
        return Err("shadow-status publish refused: only kiln/ci-shadow may be written".into());
    }
    let mut authorization = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "shadow-status GitHub credential invalid")?;
    authorization.set_sensitive(true);
    let http = reqwest::blocking::Client::builder()
        .https_only(base == GITHUB_API_ORIGIN)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_millis(timeout_ms))
        .build()
        .map_err(|_| "shadow-status HTTP client unavailable")?;
    let url = format!(
        "{base}/repos/{}/{}/statuses/{}",
        request.owner,
        request.name,
        request.revision.as_str()
    );
    let response = http
        .post(url)
        .header(reqwest::header::AUTHORIZATION, authorization)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header(reqwest::header::USER_AGENT, "kiln-web-service-shadow-status")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .json(payload)
        .send()
        .map_err(|_| "shadow-status GitHub request failed; outcome unknown; do not blindly retry")?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "shadow-status GitHub rejected the status (HTTP {})",
            status.as_u16()
        ));
    }
    Ok(())
}

/// Plan, and with `--execute` publish, one shadow status.
///
/// # Errors
/// See [`plan_payload`] and [`publish_status`]. `--dry-run` (the default)
/// never contacts GitHub; combining it with `--execute` is refused.
pub(in crate::devcli) fn execute_shadow_status(
    source: &dyn MatrixSource,
    origin: &str,
    options: &Options<'_>,
    env: &crate::host::ProcessEnv,
    policy: &ShadowIsolationPolicy,
    github_base: &str,
    timeout_ms: u64,
) -> Result<ShadowStatusOutcome, String> {
    let execute = options.contains_key("--execute");
    if execute && options.contains_key("--dry-run") {
        return Err("shadow-status --dry-run and --execute are mutually exclusive".into());
    }
    let request = parse_request(options)?;
    // Isolation is checked before any network or credential access.
    StatusContext::shadow_aggregate(policy)
        .map_err(|error| format!("shadow-status isolation refused ({})", error.code()))?;
    let matrix = source
        .fetch_matrix(&matrix_path(&request))
        .map_err(|error| format!("shadow-status CI matrix unavailable: {error}"))?;
    let payload = plan_payload(origin, &request, &matrix, policy)?;
    let published = if execute {
        let token = load_token(options, env)?;
        publish_status(github_base, &token, &request, &payload, timeout_ms)?;
        true
    } else {
        false
    };
    let output = serde_json::json!({
        "schema": OUTPUT_SCHEMA,
        "mode": if execute { "execute" } else { "dry-run" },
        "published": published,
        "repository": request.repository.as_str(),
        "revision": request.revision.as_str(),
        "project": request.project,
        "payload": payload,
    });
    Ok(ShadowStatusOutcome { output, published })
}

pub(in crate::devcli) fn run_shadow_status(
    client: &Client,
    options: &Options<'_>,
) -> Result<i32, String> {
    let outcome = execute_shadow_status(
        client,
        &client.profile.service_origin,
        options,
        &client.env,
        &ShadowIsolationPolicy::reviewed_default(),
        GITHUB_API_ORIGIN,
        client.profile.http_timeout_ms,
    )?;
    super::transport::print_json(&outcome.output)?;
    Ok(0)
}
