//! `ci shadow-status`: project the live CI matrix onto the isolated
//! `kiln/ci-shadow` GitHub commit status.
//!
//! Every status is built by `forge_projection::aggregate_update_in_mode` in
//! `AggregateMode::Shadow(policy)`, so the context is resolved through
//! `ShadowIsolationPolicy` and this command can never name the authoritative
//! `kiln/ci` context. Publication (`--execute`) goes through the adapter's own
//! `GithubOutboxSink::new_shadow` over `GithubStatusClient`: one GitHub status
//! client, one isolation proof, no second HTTP implementation here.
//!
//! Planning is pure and fail-closed: a matrix that is missing, malformed,
//! changes between pages, or is bound to a different project, repository or
//! revision is refused. Publication happens only with `--execute`.
//!
//! `GithubStatusClient` resolves `api.github.com` by re-running the current
//! executable as a DNS helper, so the `kiln-web-service` binary must call
//! `kiln_adapter_github::status::run_internal_resolver_if_requested()` first in
//! `main` for `--execute` to succeed. Without it the client refuses to build
//! (`github_status_dns_unserved`) and nothing is sent.
// r[impl kiln.ci.forge.outbox]

use std::collections::BTreeMap;

use kiln_adapter_github::outbox::{CheckRunPort, ForgeStatusSink, GithubOutboxSink};
use kiln_adapter_github::secret::ResolvedSecret;
use kiln_adapter_github::status::{
    GithubStatusClient, StatusConfig, StatusPort, StatusState, admit_status_config, plan_status,
};
use kiln_ci_core::forge_projection::{
    AggregateMode, AttributeRow, CandidateBinding, CommitState, EnqueueOutcome, ForgeKind,
    Lane, MAX_MATRIX_PAGE_SIZE, OutboxLimits, ProjectedRevisionKind, RepositoryKey, RevisionSha,
    StatusOutbox, StatusUpdate,
};
use kiln_ci_core::parity_cutover::ShadowIsolationPolicy;
use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;
use zeroize::Zeroizing;

use super::transport::Client;

/// Schema identity of the command's JSON output.
pub(in crate::devcli) const OUTPUT_SCHEMA: &str = "kiln.ci-shadow-status.v2";
const MAX_TOKEN_BYTES: usize = 4_096;
const MAX_IDENTIFIER_BYTES: usize = 128;
/// Most matrix pages read for one status (`MAX_MATRIX_PAGE_SIZE` rows each).
const MAX_MATRIX_PAGES: usize = 64;
/// Bounds of the GitHub status client built for `--execute`.
const STATUS_RESPONSE_BYTES: usize = 1_048_576;
const STATUS_PAGES: usize = 10;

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

/// The CI facts one shadow status is derived from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::devcli) struct MatrixSnapshot {
    pub(in crate::devcli) run_id: String,
    pub(in crate::devcli) terminal: bool,
    pub(in crate::devcli) gate_success: bool,
    pub(in crate::devcli) rows: Vec<AttributeRow>,
}

/// What `--dry-run` prints and `--execute` sends.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(in crate::devcli) struct ShadowStatusPayload {
    pub(in crate::devcli) context: String,
    pub(in crate::devcli) state: CommitState,
    /// Description GitHub receives (the adapter's run-bound description).
    pub(in crate::devcli) description: String,
    /// Aggregate counts from the projection.
    pub(in crate::devcli) summary: String,
    pub(in crate::devcli) external_id: String,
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

fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn matrix_path(request: &ShadowStatusRequest, after: Option<&str>) -> String {
    let mut path = format!(
        "{}?repo={}&revision={}&limit={MAX_MATRIX_PAGE_SIZE}",
        crate::ciproj::MATRIX_ROUTE,
        request.repository.as_str(),
        request.revision.as_str(),
    );
    if let Some(cursor) = after {
        path.push_str("&after=");
        path.push_str(&percent_encode(cursor));
    }
    path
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

/// Admit the identity header of one matrix page and return its facts.
fn admit_page(
    request: &ShadowStatusRequest,
    matrix: &serde_json::Value,
) -> Result<(String, bool, bool), String> {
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
    Ok((
        run_id.to_owned(),
        flag(matrix, "terminal")?,
        flag(matrix, "gate_success")?,
    ))
}

/// Read every matrix page for the request. The run, its terminal flag and its
/// gate must stay identical across pages, and the rows read must account for
/// exactly the advertised total.
///
/// # Errors
/// Fails closed on an unavailable, malformed, mismatched, inconsistent or
/// unbounded matrix.
pub(in crate::devcli) fn read_matrix(
    source: &dyn MatrixSource,
    request: &ShadowStatusRequest,
) -> Result<MatrixSnapshot, String> {
    let mut snapshot: Option<MatrixSnapshot> = None;
    let mut total: Option<usize> = None;
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_MATRIX_PAGES {
        let matrix = source
            .fetch_matrix(&matrix_path(request, cursor.as_deref()))
            .map_err(|error| format!("shadow-status CI matrix unavailable: {error}"))?;
        let (run_id, terminal, gate_success) = admit_page(request, &matrix)?;
        let page_total = field(&matrix, "total_rows")?
            .as_u64()
            .and_then(|value| usize::try_from(value).ok())
            .ok_or("shadow-status matrix field total_rows invalid")?;
        let rows: Vec<AttributeRow> = serde_json::from_value(field(&matrix, "rows")?.clone())
            .map_err(|_| "shadow-status matrix rows invalid")?;
        let next = match field(&matrix, "next_cursor")? {
            serde_json::Value::Null => None,
            serde_json::Value::String(value) => Some(value.clone()),
            _ => return Err("shadow-status matrix field next_cursor invalid".into()),
        };
        let current = snapshot.get_or_insert_with(|| MatrixSnapshot {
            run_id: run_id.clone(),
            terminal,
            gate_success,
            rows: Vec::new(),
        });
        if current.run_id != run_id
            || current.terminal != terminal
            || current.gate_success != gate_success
            || total.is_some_and(|total| total != page_total)
        {
            return Err("shadow-status matrix changed while it was being read".into());
        }
        total = Some(page_total);
        current.rows.extend(rows);
        if current.rows.len() > page_total {
            return Err("shadow-status matrix returned more rows than advertised".into());
        }
        match next {
            None => {
                if current.rows.len() != page_total {
                    return Err("shadow-status matrix rows are incomplete".into());
                }
                return Ok(snapshot.unwrap_or_else(|| unreachable!("snapshot was just filled")));
            }
            Some(next) => cursor = Some(next),
        }
    }
    Err("shadow-status matrix exceeds the page bound".into())
}

/// Build the shadow update for one matrix snapshot through the shared
/// projection (`aggregate_update_in_mode`, `AggregateMode::Shadow`).
///
/// An unfinished run is never green (`evaluation_complete` is the run's
/// terminal flag) and a terminal run that failed its canonical gate (provenance
/// or storage checks) is never green even if every row succeeded.
///
/// # Errors
/// Fails closed on an unisolated policy or an unprojectable snapshot.
pub(in crate::devcli) fn plan_update(
    request: &ShadowStatusRequest,
    snapshot: &MatrixSnapshot,
    policy: &ShadowIsolationPolicy,
) -> Result<StatusUpdate, String> {
    // One-shot operator publication has no webhook lane: the in-memory outbox
    // is single-use, so lane and generation carry no meaning beyond keying it.
    let binding = CandidateBinding {
        forge: ForgeKind::GitHub,
        repository: RepositoryKey::from_parts(&request.owner, &request.name)
            .map_err(|_| "shadow-status repository invalid")?,
        revision: request.revision.clone(),
        candidate_id: snapshot.run_id.clone(),
        kind: ProjectedRevisionKind::DefaultBranch,
        lane: Lane::DefaultBranch,
        generation: 1,
    };
    let mut update = kiln_ci_core::forge_projection::aggregate_update_in_mode(
        &binding,
        &snapshot.rows,
        snapshot.terminal,
        1,
        &external_id(request, snapshot),
        AggregateMode::Shadow(policy),
    )
    .map_err(|error| format!("shadow-status isolation refused ({})", error.code()))?;
    if snapshot.terminal && !snapshot.gate_success && update.state == CommitState::Success {
        update.state = CommitState::Failure;
    }
    Ok(update)
}

/// Deterministic run-bound idempotency key (64 lowercase hex characters, the
/// shape `GithubStatusClient` requires of a run identity).
fn external_id(request: &ShadowStatusRequest, snapshot: &MatrixSnapshot) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        "kiln.ci-shadow-status.external-id.v1",
        request.project.as_str(),
        request.repository.as_str(),
        request.revision.as_str(),
        snapshot.run_id.as_str(),
    ] {
        let length = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hasher.update(&length.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// The admitted status client configuration for one request. The policy is the
/// adapter's isolation proof: `admit_status_config` refuses the shadow context
/// without it.
fn status_config(request: &ShadowStatusRequest, policy: &ShadowIsolationPolicy, timeout_ms: u64) -> StatusConfig {
    StatusConfig {
        owner: request.owner.clone(),
        repository: request.name.clone(),
        context: kiln_ci_core::parity_cutover::DEFAULT_SHADOW_CONTEXT.to_owned(),
        shadow_isolation: Some(policy.clone()),
        maximum_response_bytes: STATUS_RESPONSE_BYTES,
        maximum_pages: STATUS_PAGES,
        timeout_ms,
    }
}

fn commit_status_state(state: CommitState) -> StatusState {
    match state {
        CommitState::Pending => StatusState::Pending,
        CommitState::Success => StatusState::Success,
        CommitState::Failure => StatusState::Failure,
        CommitState::Error => StatusState::Error,
    }
}

/// Map an admitted update to the payload that is printed and published.
fn payload_of(config: &StatusConfig, update: &StatusUpdate) -> Result<ShadowStatusPayload, String> {
    let run_identity = ContentId::from_blake3_hex(update.external_id.clone())
        .map_err(|_| "shadow-status run identity invalid")?;
    let plan = plan_status(
        config,
        update.key.revision_sha.as_str(),
        run_identity,
        commit_status_state(update.state),
    )
    .map_err(describe)?;
    Ok(ShadowStatusPayload {
        context: update.key.context.as_str().to_owned(),
        state: update.state,
        description: plan.description(),
        summary: update.description.clone(),
        external_id: update.external_id.clone(),
    })
}

fn describe(failure: PortFailure) -> String {
    let code = match &failure {
        PortFailure::Domain(diagnostic) => diagnostic.code.as_str(),
        PortFailure::Infrastructure(detail)
        | PortFailure::Retryable(detail)
        | PortFailure::TimedOut(detail)
        | PortFailure::Cancelled(detail)
        | PortFailure::Unknown(detail) => detail.code.as_str(),
    };
    format!("shadow-status GitHub publication refused ({code})")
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

/// Publish one `kiln/ci-shadow` commit status, sent once and never retried,
/// through `GithubOutboxSink::new_shadow`. The sink refuses every context other
/// than the policy's isolated shadow context and every check-run channel.
///
/// # Errors
/// Fails closed on an unisolated policy, an outbox refusal or a failed write
/// (an ambiguous write is reported as such and must not be blindly retried).
pub(in crate::devcli) fn publish_update<P: StatusPort + CheckRunPort>(
    port: P,
    request: &ShadowStatusRequest,
    policy: &ShadowIsolationPolicy,
    update: &StatusUpdate,
) -> Result<(), String> {
    let mut sink =
        GithubOutboxSink::new_shadow(port, &request.owner, &request.name, policy).map_err(describe)?;
    let mut outbox =
        StatusOutbox::new(OutboxLimits::reviewed()).map_err(|_| "shadow-status outbox unavailable")?;
    if outbox.enqueue(update.clone()) != EnqueueOutcome::Accepted {
        return Err("shadow-status outbox refused the update".into());
    }
    let due = outbox.due(0, 1);
    let [delivery] = due.as_slice() else {
        return Err("shadow-status outbox produced no delivery".into());
    };
    sink.deliver(delivery).map_err(describe)
}

/// Plan, and with `--execute` publish, one shadow status. `connect` builds the
/// GitHub port from the admitted, isolation-proven configuration and the
/// credential; production passes `GithubStatusClient::new`.
///
/// # Errors
/// See [`read_matrix`], [`plan_update`] and [`publish_update`]. `--dry-run`
/// (the default) never contacts GitHub or reads a credential; combining it with
/// `--execute` is refused.
pub(in crate::devcli) fn execute_shadow_status<P, C>(
    source: &dyn MatrixSource,
    options: &Options<'_>,
    env: &crate::host::ProcessEnv,
    policy: &ShadowIsolationPolicy,
    timeout_ms: u64,
    connect: C,
) -> Result<ShadowStatusOutcome, String>
where
    P: StatusPort + CheckRunPort,
    C: FnOnce(StatusConfig, ResolvedSecret) -> PortResult<P>,
{
    let execute = options.contains_key("--execute");
    if execute && options.contains_key("--dry-run") {
        return Err("shadow-status --dry-run and --execute are mutually exclusive".into());
    }
    let request = parse_request(options)?;
    // Isolation is checked before any network or credential access.
    let config = status_config(&request, policy, timeout_ms);
    admit_status_config(&config).map_err(describe)?;
    let snapshot = read_matrix(source, &request)?;
    let update = plan_update(&request, &snapshot, policy)?;
    let payload = payload_of(&config, &update)?;
    let published = if execute {
        let token = load_token(options, env)?;
        let secret = ResolvedSecret::from_bytes(token.as_bytes().to_vec())
            .map_err(|_| "shadow-status GitHub credential invalid")?;
        let port = connect(config, secret).map_err(describe)?;
        publish_update(port, &request, policy, &update)?;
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
        "run_id": snapshot.run_id,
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
        options,
        &client.env,
        &ShadowIsolationPolicy::reviewed_default(),
        client.profile.http_timeout_ms,
        GithubStatusClient::new,
    )?;
    super::transport::print_json(&outcome.output)?;
    Ok(0)
}
