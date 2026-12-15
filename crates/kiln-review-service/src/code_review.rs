//! Authenticated, exact-revision code review with a private durable SQLite journal.
//! CI and source observations are shell facts, never accepted from request bodies.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use kiln_adapter_git::change_review::{LocalGitReviewProfile, LocalGitReviewProvider};
use kiln_provider_api::change_review::*;
use kiln_review_core::change_review as domain;
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::support::{
    ApiResponse, MAX_AGENT_TEXT_BYTES, PreviewBuildEvidence, ReviewProjectInfo, ReviewProjectView,
    ReviewServiceView, Role, absolute, json_response,
};

#[cfg(test)]
mod authorship_tests;
#[cfg(test)]
mod test_support {
    use std::path::Path;

    use serde_json::Value;

    use crate::support::ApiResponse;

    pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    pub(super) fn accepted(response: ApiResponse) -> TestResult<Value> {
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        Ok(serde_json::from_slice(&response.body)?)
    }

    pub(super) fn rejected(response: &ApiResponse, status: u16, code: &str) -> TestResult {
        let body: Value = serde_json::from_slice(&response.body)?;
        assert_eq!(
            (response.status, field(&body, "/code")?.as_str()),
            (status, Some(code)),
            "{body}"
        );
        Ok(())
    }

    pub(super) fn field<'a>(value: &'a Value, path: &str) -> TestResult<&'a Value> {
        value
            .pointer(path)
            .ok_or_else(|| format!("missing {path}: {value}").into())
    }

    pub(super) fn text(value: &Value, path: &str) -> TestResult<String> {
        Ok(field(value, path)?.as_str().ok_or("not text")?.to_owned())
    }

    pub(super) fn review_state_document(database: &Path) -> TestResult<Option<Vec<u8>>> {
        use rusqlite::OptionalExtension as _;
        let connection = rusqlite::Connection::open(database)?;
        Ok(connection
            .query_row("SELECT document FROM review_state WHERE id=1", [], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub(super) fn commit_fixture<P: AsRef<str>, B: AsRef<[u8]>>(
        repository: &git2::Repository,
        parent: Option<git2::Oid>,
        files: &[(P, B)],
    ) -> TestResult<git2::Oid> {
        let mut builder = repository.treebuilder(None)?;
        for (path, bytes) in files {
            builder.insert(path.as_ref(), repository.blob(bytes.as_ref())?, 0o100644)?;
        }
        let tree = repository.find_tree(builder.write()?)?;
        let signature = git2::Signature::new(
            "Fixture",
            "fixture@example.invalid",
            &git2::Time::new(1_700_000_000, 0),
        )?;
        let parent = parent.map(|id| repository.find_commit(id)).transpose()?;
        let parents: Vec<_> = parent.iter().collect();
        Ok(repository.commit(None, &signature, &signature, "fixture", &tree, &parents)?)
    }
}

pub(super) fn blake3_domain_digest(domain: &[u8], bytes: &[u8]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(domain);
    hasher.update(bytes);
    hasher.finalize().to_hex().to_string()
}
mod commands;
pub mod delivery;
mod hunks;
pub mod intake;
pub mod jj_intake;
#[cfg(all(test, feature = "jj-fixtures"))]
mod jj_intake_tests;
mod model;
pub mod noise;
#[cfg(test)]
mod noise_advisory_tests;
#[cfg(test)]
mod outcome_tests;
pub mod queue;
pub mod queue_wait;
mod speculation;
mod store;
mod structural;
#[cfg(test)]
mod structural_preview_route_tests;
mod suggestions;
mod untrusted;
mod views;
use model::{Action, Request};

const MAX_BODY: usize = 128 * 1024;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_CHANGES: usize = 1000;
const MAX_PROFILE_BYTES: usize = 256 * 1024;
const MAX_PRINCIPALS: usize = 128;
const MAX_IDENTITY_BYTES: usize = 256;
const MAX_SHORT_TEXT_BYTES: usize = 128;
const MAX_TITLE_BYTES: usize = 1024;
const MAX_DESCRIPTION_BYTES: usize = 32 * 1024;
const MAX_COMMENT_BYTES: usize = 16 * 1024;
const MAX_QUERY_BYTES: usize = 1024;
const MAX_QUERY_FIELDS: usize = 16;
const MAX_TARGETS: usize = 32;
const REVIEW_CAPABILITY_COUNT: usize = 10;
const MAX_REQUEST_TARGET_BYTES: usize = 8192;
const MAX_DRAFTS: usize = 128;
const MAX_SAVED_VIEWS: usize = 64;
const MAX_DEPENDENCIES: usize = 64;
const MAX_REVISIONS: usize = 128;
const MAX_OPERATIONS: usize = 4000;
const MAX_ANCHOR_SPAN: u32 = 1000;
const RESERVATION_STATE_BYTES: usize = 12 * 1024 * 1024;
const CHANGE_PAGE_SIZE: usize = 25;
const MAX_THREAD_OUTCOME_COMPARISONS: usize = 64;
const NOTIFICATION_PAGE_SIZE: usize = 200;
const OPERATION_PAGE_SIZE: usize = 100;
const CI_RUNS_PER_REVISION: usize = 25;
const MILLIS_PER_SECOND: i64 = 1000;
const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * MILLIS_PER_SECOND;
/// Longest exported review window; matches the observation profile's
/// `bounds.review.max_review_window_ms` (30 days).
const MAX_REVIEW_WINDOW_MS: i64 = 30 * MILLIS_PER_DAY;
const REVIEW_WINDOW_QUERY_KEYS: [&str; 2] = ["start_ms", "end_ms"];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: String,
    pub database: PathBuf,
    pub project: String,
    pub provider: LocalGitReviewProfile,
    pub policy: domain::Policy,
    pub read_principals: Vec<String>,
    pub write_principals: Vec<String>,
    pub signature_name: String,
    pub signature_email: String,
    #[serde(default)]
    pub intake: Option<intake::IntakeProfile>,
    #[serde(default)]
    pub delivery: Option<delivery::Profile>,
    #[serde(default)]
    pub queue: Option<queue::Profile>,
    /// Display-only preferences (noise rules); never part of authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<noise::ReviewDisplay>,
    /// Exact write principals treated as agents for vote policy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_principals: Vec<String>,
    /// Optional declared harness/model metadata for agent principals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_metadata: BTreeMap<String, domain::AgentIdentity>,
    /// Capture untrusted Git note pointers only when constructing a revision.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub session_traces: bool,
}

impl Profile {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = crate::files::regular(path, MAX_PROFILE_BYTES, false)?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "review profile malformed")?;
        profile.admit()?;
        Ok(profile)
    }

    /// Merge one trusted access agent declaration into this profile. Explicit
    /// conflicting metadata is rejected rather than silently overwritten.
    pub fn merge_agent(
        &mut self,
        principal: String,
        identity: domain::AgentIdentity,
    ) -> Result<(), String> {
        if self
            .agent_metadata
            .get(&principal)
            .is_some_and(|existing| existing != &identity)
        {
            return Err("access/review agent metadata conflict".into());
        }
        if !self.agent_principals.contains(&principal) {
            self.agent_principals.push(principal.clone());
        }
        self.agent_metadata.insert(principal, identity);
        Ok(())
    }

    pub fn admit(&self) -> Result<(), String> {
        let readers: BTreeSet<_> = self.read_principals.iter().collect();
        let writers: BTreeSet<_> = self.write_principals.iter().collect();
        let agents: BTreeSet<_> = self.agent_principals.iter().collect();
        if self.schema != "kiln.code-review-profile.v1"
            || !valid_text(&self.project, MAX_IDENTITY_BYTES)
            || !valid_text(&self.policy.id, MAX_IDENTITY_BYTES)
            || readers.is_empty()
            || readers.len() > MAX_PRINCIPALS
            || readers.len() != self.read_principals.len()
            || writers.len() > MAX_PRINCIPALS
            || writers.len() != self.write_principals.len()
            || self
                .read_principals
                .iter()
                .chain(&self.write_principals)
                .any(|p| !kiln_types::bounded_principal(p, MAX_IDENTITY_BYTES))
            || self.write_principals.iter().any(|p| !readers.contains(p))
            || agents.len() > MAX_PRINCIPALS
            || agents.len() != self.agent_principals.len()
            || self.agent_principals.iter().any(|p| !writers.contains(p))
            || self.agent_metadata.iter().any(|(principal, identity)| {
                !agents.contains(principal)
                    || !agent_text(&identity.harness, MAX_AGENT_TEXT_BYTES)
                    || identity
                        .model
                        .as_ref()
                        .is_some_and(|model| !agent_text(model, MAX_AGENT_TEXT_BYTES))
            })
            || self.policy.eligible_reviewers.len() > MAX_PRINCIPALS
            || self.policy.submitters.len() > MAX_PRINCIPALS
            || self
                .policy
                .eligible_reviewers
                .iter()
                .any(|p| !readers.contains(p) || !writers.contains(p))
            || self
                .policy
                .submitters
                .iter()
                .any(|p| !readers.contains(p) || !writers.contains(p))
            || self.policy.minimum_approvals == 0
            || self.policy.minimum_approvals > MAX_PRINCIPALS as u32
            || !valid_text(&self.signature_name, MAX_SHORT_TEXT_BYTES)
            || !valid_text(&self.signature_email, MAX_IDENTITY_BYTES)
            || !self.signature_email.contains('@')
            || self.signature_name.contains(['<', '>', '\n', '\r'])
            || self.signature_email.contains(['<', '>', '\n', '\r'])
        {
            return Err("review profile policy or principals rejected".into());
        }
        domain::validate_policy(&self.policy).map_err(|error| error.to_string())?;
        if let Some(intake) = &self.intake {
            intake.admit(&self.provider, &self.write_principals)?;
        }
        if let Some(delivery) = &self.delivery {
            delivery.admit(&self.read_principals)?;
        }
        if let Some(queue) = &self.queue {
            queue.admit(self)?;
        }
        if let Some(review) = &self.review {
            review.admit()?;
        }
        store::preflight(&self.database)?;
        if !absolute(&self.provider.repository_path)
            || self.provider.target_refs.is_empty()
            || self.provider.target_refs.len() > MAX_TARGETS
            || self.provider.target_refs.iter().any(|reference| {
                !reference.starts_with("refs/heads/") || !git2::Reference::is_valid_name(reference)
            })
            || self.provider.capabilities.len() > REVIEW_CAPABILITY_COUNT
            || !self
                .provider
                .capabilities
                .contains(&ReviewCapability::Inspect)
            || !self
                .provider
                .capabilities
                .contains(&ReviewCapability::Compare)
        {
            return Err("review provider configuration rejected".into());
        }
        crate::files::directory(&self.provider.repository_path)?;
        let canonical = self
            .provider
            .repository_path
            .canonicalize()
            .map_err(|_| "review repository unavailable")?;
        let identity = kiln_codec::identity_from_bytes(
            canonical
                .to_str()
                .ok_or("review repository path encoding")?
                .as_bytes(),
        )
        .map_err(|_| "review repository identity unavailable")?;
        if self.provider.repository_id != identity.as_str() {
            return Err("review repository identity mismatch".into());
        }
        // Adapter preflight only observes Git; it never initializes or writes refs.
        LocalGitReviewProvider::open(self.provider.clone())
            .map_err(|_| "review provider preflight rejected")?;
        Ok(())
    }

    pub fn admit_service<S: ReviewServiceView>(&self, service: &S) -> Result<(), String> {
        self.admit()?;
        let project = service
            .projects()
            .iter()
            .find(|p| p.project_id() == self.project)
            .ok_or("review CI project missing")?;
        let source = project
            .repository_path()
            .canonicalize()
            .map_err(|_| "review CI repository unavailable")?;
        let provider = self
            .provider
            .repository_path
            .canonicalize()
            .map_err(|_| "review repository unavailable")?;
        if source != provider
            || self.provider.target_refs.iter().any(|reference| {
                reference != project.reference()
                    && !project.admitted_references().contains(reference)
            })
        {
            return Err("review CI repository or target binding rejected".into());
        }
        let project_ids: BTreeSet<&str> = service
            .projects()
            .iter()
            .map(|project| project.project_id())
            .collect();
        if self.policy.ownership.rules.iter().any(|rule| {
            rule.project
                .as_ref()
                .is_some_and(|project| !project_ids.contains(project.as_str()))
                || rule
                    .required_evidence
                    .iter()
                    .any(|evidence| !project_ids.contains(evidence.project.as_str()))
        }) || self
            .policy
            .ownership
            .dependents
            .iter()
            .any(|(source, targets)| {
                !project_ids.contains(source.as_str())
                    || targets
                        .iter()
                        .any(|target| !project_ids.contains(target.as_str()))
            })
        {
            return Err("ownership interface project is not a service project".into());
        }
        Ok(())
    }

    fn binding(&self) -> Result<String, Failure> {
        hash(
            &json!({"schema":self.schema,"project":self.project,"repository":self.provider.repository_id,"targets":self.provider.target_refs,"intake":self.intake}),
        )
    }
    fn effective_policy(&self) -> Result<domain::Policy, Failure> {
        let mut policy = self.policy.clone();
        policy.id = hash(&policy)?;
        Ok(policy)
    }
}

fn valid_text(value: &str, max: usize) -> bool {
    kiln_types::bounded_nonblank_text(value, max)
}
fn agent_text(value: &str, max: usize) -> bool {
    valid_text(value, max) && value.trim() == value
}
fn hash(value: &impl Serialize) -> Result<String, Failure> {
    serde_json::to_vec(value)
        .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
        .map_err(|_| Failure::Unavailable)
}

/// CI state of one affected project for an exact commit and its current scope
/// identity: only a run at the current scope counts; a run for the commit at
/// another scope is reported as `stale_scope`.
fn ci_state(
    ci: &[domain::CiFact],
    project: &str,
    repository: &str,
    commit: &str,
    scope: &Option<String>,
) -> (Option<String>, &'static str) {
    let exact = || {
        ci.iter().filter(|fact| {
            fact.project == project
                && fact.repository == repository
                && fact.revision == commit
                && fact.full_run
                && fact.clean
                && !fact.run_id.is_empty()
        })
    };
    if let Some(fact) = exact()
        .filter(|fact| &fact.scope_identity == scope)
        .max_by_key(|fact| fact.ordinal)
    {
        let state = if fact.success {
            "passed"
        } else if fact.terminal {
            "failed"
        } else {
            "pending"
        };
        return (Some(fact.run_id.clone()), state);
    }
    match exact().max_by_key(|fact| fact.ordinal) {
        Some(fact) => (Some(fact.run_id.clone()), "stale_scope"),
        None => (None, "missing"),
    }
}

#[derive(Debug)]
pub struct Workspace {
    profile: Option<Profile>,
    /// Service projects on the review repository, primary project first.
    projects: Vec<ReviewProjectInfo>,
    preview_catalog: Option<std::path::PathBuf>,
    preview_observations: Option<std::path::PathBuf>,
    gate: Mutex<()>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    review: domain::ReviewState,
    versions: BTreeMap<String, u64>,
    operations: Vec<OperationView>,
    #[serde(default)]
    contributions: BTreeMap<String, intake::Contribution>,
    #[serde(default)]
    delivery: delivery::State,
    #[serde(default)]
    queue: Vec<queue::Entry>,
    /// Current speculative window per target ref; absent means the profile ceiling.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    queue_windows: BTreeMap<String, usize>,
    /// jj change-ID intake observations and stacks; absent when unused.
    #[serde(default, skip_serializing_if = "jj_intake::JjState::is_empty")]
    jj: jj_intake::JjState,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct OperationView {
    change: String,
    operation_id: String,
    kind: String,
    state: String,
    result_change: Option<String>,
    target_ref: String,
    commit: Option<String>,
    target_commit: Option<String>,
}
#[derive(Debug)]
enum Failure {
    Api(u16, String),
    Domain(domain::ReviewError),
    Unavailable,
}
impl From<String> for Failure {
    fn from(_: String) -> Self {
        Self::Unavailable
    }
}
impl From<domain::ReviewError> for Failure {
    fn from(error: domain::ReviewError) -> Self {
        // Malformed self-declared authorship is a request error, not a state conflict.
        if error.code == "invalid_authorship" {
            return Self::Api(400, "review_authorship_invalid".into());
        }
        Self::Domain(error)
    }
}
impl From<ReviewError> for Failure {
    fn from(error: ReviewError) -> Self {
        let status = match error.kind {
            ReviewErrorKind::InvalidRequest => 400,
            ReviewErrorKind::Unsupported => 403,
            ReviewErrorKind::NotFound => 404,
            ReviewErrorKind::TargetMoved | ReviewErrorKind::Conflict => 409,
            _ => 503,
        };
        Self::Api(
            status,
            format!("review_provider_{:?}", error.kind).to_lowercase(),
        )
    }
}
fn reject<T>(status: u16, code: &str) -> Result<T, Failure> {
    Err(Failure::Api(status, code.into()))
}
fn response(value: Value) -> Result<ApiResponse, Failure> {
    json_response(200, value).map_err(Failure::from)
}

/// Preview evidence projected for one change; errors stay preview-only.
struct PreviewProjection {
    artifact_previews: Vec<crate::preview::service::ReviewPreview>,
    artifact_previews_error: Option<String>,
    observations: Vec<crate::preview::observation::ProjectedObservation>,
    observations_error: Option<String>,
}

/// Compare one projected baseline with the current candidate; never substitutes subjects.
/// `structural=1` adds display-only structural evidence for the two revision commits.
// r[impl kiln.preview.comparison]
fn preview_comparison(
    provider: &impl ChangeReviewPort,
    observations: &[crate::preview::observation::ProjectedObservation],
    query: &BTreeMap<String, String>,
) -> Result<ApiResponse, Failure> {
    // r[impl kiln.preview.structural.scenario.off]
    let structural = match query.get("structural").map(String::as_str) {
        None => false,
        Some("1") => true,
        Some(_) => return reject(400, "preview_comparison_query_invalid"),
    };
    let field = |key: &str| query.get(key).map(String::as_str).unwrap_or_default();
    let (baseline, candidate) = crate::preview::observation::select_pair(
        observations,
        field("baseline"),
        field("candidate"),
    )
    .map_err(|(status, code)| Failure::Api(status, code.into()))?;
    let comparison = crate::preview::observation::compare(baseline.subject(), candidate.subject())
        .map_err(|_| Failure::Unavailable)?;
    let mut value = json!({"schema":"kiln.preview.comparison.v1","comparison":comparison,"baseline":baseline,"candidate":candidate});
    if structural {
        let evidence = structural::preview_evidence(
            provider,
            &comparison,
            &baseline.observation.binding.revision,
            &candidate.observation.binding.revision,
        )?;
        if let Some(object) = value.as_object_mut() {
            object.insert("structural".into(), evidence);
        }
    }
    response(value)
}

/// Authenticated shell observations held stable for one review request.
#[derive(Debug)]
pub struct RequestContext<'a> {
    pub role: Role,
    pub principal: &'a str,
    pub now_ms: i64,
    pub ci: &'a [domain::CiFact],
}

struct ProviderContext<'a, P: ChangeReviewPort> {
    profile: &'a Profile,
    provider: &'a P,
    binding: &'a str,
}

/// Read the current review store and canonical CI projection for a native Git effect boundary.
pub fn observe_native_git_authority_with<S: ReviewServiceView + Serialize>(
    service: &S,
    review_profile_path: &Path,
    change_id: &str,
    actor: &str,
    ci: &[domain::CiFact],
) -> Result<kiln_implementer::native_publication::NativeGitReviewAuthority, String> {
    let review = Profile::load(review_profile_path)?;
    let profile_identity = observation_identity(&(service, &review))?;
    let workspace = Workspace::for_service(Some(review), service)?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "native observation clock predates epoch")?
        .as_millis();
    let now_ms = i64::try_from(now_ms).map_err(|_| "native observation clock exceeds bound")?;
    workspace.observe_native_git_authority(change_id, actor, now_ms, ci, profile_identity)
}

fn observation_identity(value: &impl Serialize) -> Result<ContentId, String> {
    let bytes =
        serde_json::to_vec(value).map_err(|_| "native observation identity encoding failed")?;
    ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
        .map_err(|_| "native observation identity is malformed".into())
}
impl Workspace {
    pub fn deliver_notifications(&self, now_ms: i64) -> Result<(), String> {
        let Some(profile) = &self.profile else {
            return Ok(());
        };
        let Some(config) = &profile.delivery else {
            return Ok(());
        };
        // Only the serial polling executor calls this. Holding the review gate
        // spans reservation/delivery/completion, so another batch cannot classify
        // an in-flight Reserved attempt as crash uncertainty. Engine is not locked.
        let _gate = self
            .gate
            .lock()
            .map_err(|_| "review delivery lock unavailable")?;
        let binding = profile
            .binding()
            .map_err(|_| "review binding unavailable")?;
        let mut store = store::Store::open(&profile.database, &binding)?;
        let mut state: State = store.load()?;
        let work = delivery::reserve(config, &mut state.delivery, now_ms)?;
        store.commit(&binding, &state, None)?;
        for item in work {
            let completion = item.deliver()?;
            delivery::complete(&mut state.delivery, completion)?;
            store.commit(&binding, &state, None)?;
        }
        Ok(())
    }

    pub fn new(profile: Option<Profile>) -> Result<Self, String> {
        if let Some(profile) = &profile {
            profile.admit()?;
        }
        Ok(Self {
            profile,
            projects: Vec::new(),
            preview_catalog: None,
            preview_observations: None,
            gate: Mutex::new(()),
        })
    }
    /// Review bound to a service profile: every project on the review
    /// repository's canonical path takes part in the monorepo CI requirement.
    pub fn for_service<S: ReviewServiceView>(
        profile: Option<Profile>,
        service: &S,
    ) -> Result<Self, String> {
        let mut projects = Vec::new();
        if let Some(profile) = &profile {
            profile.admit_service(service)?;
            let primary = service
                .projects()
                .iter()
                .find(|p| p.project_id() == profile.project)
                .ok_or("review CI project missing")?;
            let repository = primary.repository_key();
            projects.push(ReviewProjectInfo::from_view(primary)?);
            for project in service.projects().iter().filter(|p| {
                p.project_id() != primary.project_id() && p.repository_key() == repository
            }) {
                projects.push(ReviewProjectInfo::from_view(project)?);
            }
        }
        Ok(Self {
            profile,
            projects,
            preview_catalog: None,
            preview_observations: None,
            gate: Mutex::new(()),
        })
    }

    /// Re-resolve current collaboration state from its private SQLite owner and
    /// canonical CI facts supplied by the retained Kiln engine. This path is read-only.
    pub fn observe_native_git_authority(
        &self,
        change_id: &str,
        actor: &str,
        now_ms: i64,
        ci: &[domain::CiFact],
        profile_identity: ContentId,
    ) -> Result<kiln_implementer::native_publication::NativeGitReviewAuthority, String> {
        let profile = self
            .profile
            .as_ref()
            .ok_or("native review profile is not configured")?;
        if !profile
            .read_principals
            .iter()
            .any(|principal| principal == actor)
        {
            return Err("native review actor is not an admitted reader".into());
        }
        let binding = profile
            .binding()
            .map_err(|_| "native review binding unavailable")?;
        let store = store::Store::open_read_only(&profile.database, &binding)?;
        let state: State = store.load()?;
        let change = state
            .review
            .changes
            .get(change_id)
            .ok_or("native review change is absent")?;
        let revision = change.current().map_err(|error| error.message)?;
        let candidate = change
            .candidate
            .as_ref()
            .ok_or("native review candidate is absent")?;
        let provider = LocalGitReviewProvider::open(profile.provider.clone())
            .map_err(|_| "native review source unavailable")?;
        let context = ProviderContext {
            profile,
            provider: &provider,
            binding: &binding,
        };
        let (facts, _) = self
            .facts_evaluated(
                &context,
                &state,
                change,
                now_ms,
                ci,
                "native-git-observation",
            )
            .map_err(|_| "native review/CI observation unavailable")?;
        domain::validate_candidate(
            &state.review,
            change_id,
            &revision.id,
            &candidate.id,
            actor,
            &facts,
        )
        .map_err(|error| format!("native review candidate rejected: {}", error.code))?;
        let checklist = domain::checklist(&state.review, change_id, &facts)
            .map_err(|_| "native review checklist unavailable")?;
        if !checklist.ready {
            return Err("native review checklist is not ready".into());
        }
        let source_identity =
            observation_identity(facts.source.as_ref().ok_or("source observation absent")?)?;
        let revision_id = revision.id.clone();
        let candidate_id = candidate.id.clone();
        let ci_identity = observation_identity(&(&facts.ci, &facts.ci_required))?;
        Ok(
            kiln_implementer::native_publication::NativeGitReviewAuthority {
                state: state.review,
                facts,
                profile_identity,
                source_identity,
                ci_identity,
                change_id: change_id.into(),
                revision_id,
                candidate_id,
                actor: actor.into(),
            },
        )
    }
    fn validate_optional_review_path(
        &self,
        path: Option<&std::path::Path>,
        missing_profile_err: &'static str,
        validate: fn(&std::path::Path) -> Result<PathBuf, String>,
    ) -> Result<Option<PathBuf>, String> {
        if path.is_some() && self.profile.is_none() {
            return Err(missing_profile_err.to_owned());
        }
        path.map(validate).transpose()
    }
    /// Configure only an operator-owned catalog; requests cannot select its path.
    pub fn configure_previews(&mut self, catalog: Option<&std::path::Path>) -> Result<(), String> {
        self.preview_catalog = self.validate_optional_review_path(
            catalog,
            "artifact previews require configured code review",
            crate::preview::service::validate_catalog_path,
        )?;
        Ok(())
    }
    /// Read only an operator-owned observation store; requests cannot select its path.
    pub fn configure_preview_observations(
        &mut self,
        directory: Option<&std::path::Path>,
    ) -> Result<(), String> {
        self.preview_observations = self.validate_optional_review_path(
            directory,
            "preview observations require configured code review",
            crate::preview::observation::validate_directory,
        )?;
        Ok(())
    }
    // r[impl kiln.preview.review]
    // r[impl kiln.preview.comparison]
    fn preview_projection(
        &self,
        change: &domain::Change,
        checklist: &Value,
        ci: &[domain::CiFact],
        canonical_builds: &BTreeMap<String, PreviewBuildEvidence>,
        now_ms: i64,
    ) -> Result<PreviewProjection, Failure> {
        let revision = change.current()?.commit.as_str();
        let successful_runs = crate::preview::selected_successful_ci_run(
            checklist.get("ci_run").and_then(Value::as_str),
            ci,
            &change.project,
            &change.repository,
            revision,
        )
        .map(str::to_owned)
        .into_iter()
        .collect::<Vec<_>>();
        let now = u64::try_from(now_ms)
            .ok()
            .map(|now| now / MILLIS_PER_SECOND as u64);
        let (artifact_previews, artifact_previews_error) = match (&self.preview_catalog, now) {
            (None, _) => (Vec::new(), None),
            (Some(_), None) => (Vec::new(), Some("preview_clock_invalid".to_owned())),
            (Some(catalog), Some(now)) => crate::preview::service::review_entries(
                catalog,
                &change.project,
                &change.repository,
                revision,
                &successful_runs,
                canonical_builds,
                now,
            )
            .map_or_else(|error| (Vec::new(), Some(error)), |entries| (entries, None)),
        };
        let commits: BTreeSet<&str> = change
            .revisions
            .iter()
            .map(|revision| revision.commit.as_str())
            .collect();
        let (observations, observations_error) = match (&self.preview_observations, now) {
            (None, _) => (Vec::new(), None),
            (Some(_), None) => (Vec::new(), Some("preview_clock_invalid".to_owned())),
            (Some(directory), Some(now)) => {
                crate::preview::observation::read_retained(directory, now).map_or_else(
                    |error| (Vec::new(), Some(error)),
                    |records| {
                        (
                            crate::preview::observation::project(
                                records,
                                &change.project,
                                &change.repository,
                                &commits,
                                revision,
                                &successful_runs,
                                canonical_builds,
                            ),
                            None,
                        )
                    },
                )
            }
        };
        Ok(PreviewProjection {
            artifact_previews,
            artifact_previews_error,
            observations,
            observations_error,
        })
    }

    /// Affected decision for a revision's exact base and commit; `None` when
    /// no project on the review repository is scoped (today's behaviour).
    fn review_evaluation(
        &self,
        profile: &Profile,
        revision: &domain::Revision,
    ) -> Result<Option<crate::monorepo::Evaluation>, Failure> {
        if !self.projects.iter().any(|p| p.has_scope) {
            return Ok(None);
        }
        let projects: Vec<_> = self.projects.iter().collect();
        crate::monorepo::evaluate(
            &profile.provider.repository_path,
            &projects,
            Some(&revision.base),
            &revision.commit,
        )
        .map(Some)
        .map_err(Failure::from)
    }
    pub fn response(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        context: RequestContext<'_>,
    ) -> ApiResponse {
        self.response_with_preview_builds(method, target, body, context, &BTreeMap::new())
    }
    pub fn response_with_preview_builds(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        context: RequestContext<'_>,
        canonical_builds: &BTreeMap<String, PreviewBuildEvidence>,
    ) -> ApiResponse {
        match self.respond(method, target, body, &context, canonical_builds) {
            Ok(response) if response.body.len() <= MAX_RESPONSE => response,
            Err(Failure::Api(status, code)) => {
                json_response(status, json!({"message":code.replace('_'," "),"code":code}))
                    .unwrap_or_else(|_| unavailable())
            }
            Err(Failure::Domain(error)) => {
                json_response(409, json!({"code":error.code,"message":error.message}))
                    .unwrap_or_else(|_| unavailable())
            }
            _ => unavailable(),
        }
    }
    fn respond(
        &self,
        method: &str,
        target: &str,
        body: &[u8],
        request_context: &RequestContext<'_>,
        canonical_builds: &BTreeMap<String, PreviewBuildEvidence>,
    ) -> Result<ApiResponse, Failure> {
        let RequestContext {
            role,
            principal,
            now_ms,
            ci,
        } = *request_context;
        if role == Role::Worker || !kiln_types::bounded_principal(principal, MAX_IDENTITY_BYTES) {
            return reject(403, "review_principal_denied");
        }
        if target.len() > MAX_REQUEST_TARGET_BYTES || body.len() > MAX_BODY || now_ms < 0 {
            return reject(400, "review_request_invalid");
        }
        let (path, query) = parse_target(target)?;
        let detail_route = path
            .strip_prefix("/api/code-review/changes/")
            .is_some_and(|detail| {
                let id = detail
                    .strip_suffix("/diff")
                    .or_else(|| detail.strip_suffix("/preview-comparison"))
                    .unwrap_or(detail);
                id.len() == 64
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            });
        if !matches!(
            path.as_str(),
            "/api/code-review"
                | "/api/code-review/commands"
                | "/api/code-review/targets"
                | "/api/code-review/review-window"
                | "/api/code-review/agent-thread-outcomes"
        ) && !detail_route
        {
            return reject(404, "route_missing");
        }
        let command_route = path == "/api/code-review/commands";
        if (command_route && method != "POST") || (!command_route && method != "GET") {
            return reject(405, "review_method_denied");
        }
        if !command_route && !body.is_empty() {
            return reject(400, "unexpected_body");
        }
        let Some(profile) = &self.profile else {
            return if path == "/api/code-review" {
                response(
                    json!({"schema":"kiln.code-review.v1","configured":false,"principal":principal,"can_write":false,"changes":[],"saved_views":[],"notifications":[],"capabilities":[]}),
                )
            } else {
                reject(404, "review_unconfigured")
            };
        };
        if !profile.read_principals.iter().any(|p| p == principal) {
            return reject(403, "review_read_denied");
        }
        let can_write = profile.write_principals.iter().any(|p| p == principal);
        let request: Option<Request> = if command_route {
            let parsed = serde_json::from_slice::<Request>(body);
            // r[impl kiln.review.advisory.scenario.forbidden]
            // Read principals may send only advisory actions; all else needs write.
            if !can_write && !parsed.as_ref().is_ok_and(|r| r.action.read_admitted()) {
                return reject(403, "review_write_denied");
            }
            Some(parsed.map_err(|_| Failure::Api(400, "review_command_invalid".into()))?)
        } else {
            None
        };
        let window_range = if path == "/api/code-review/review-window"
            || path == "/api/code-review/agent-thread-outcomes"
        {
            Some(review_window_range(&query)?)
        } else {
            None
        };
        let _gate = self.gate.lock().map_err(|_| Failure::Unavailable)?;
        let binding = profile.binding()?;
        let mut store = store::Store::open(&profile.database, &binding)?;
        let mut state: State = store.load()?;
        if state.review.changes.len() > MAX_CHANGES
            || state
                .review
                .changes
                .values()
                .any(|c| c.revisions.is_empty())
        {
            return Err(Failure::Unavailable);
        }
        let provider = LocalGitReviewProvider::open(profile.provider.clone())?;
        let context = ProviderContext {
            profile,
            provider: &provider,
            binding: &binding,
        };
        self.recover(&context, &mut store, &mut state)?;
        if let Some(request) = request {
            return self.command(&context, &mut store, &mut state, request, request_context);
        }
        if path == "/api/code-review/agent-thread-outcomes" {
            let (start_ms, end_ms) = window_range.ok_or(Failure::Unavailable)?;
            return response(agent_thread_outcomes(
                &provider,
                &state.review,
                profile,
                start_ms,
                end_ms,
            ));
        }
        if let Some((start_ms, end_ms)) = window_range {
            // r[impl kiln.observe.review.window]
            // Read-only export of the canonical review window document; grants no authority.
            let policy = profile.effective_policy()?;
            let window = kiln_observe_core::review_window(
                &state.review,
                Some(&policy.ownership),
                start_ms,
                end_ms,
            )
            .map_err(|_| Failure::Api(400, "review_window_range".into()))?;
            return response(serde_json::to_value(&window).map_err(|_| Failure::Unavailable)?);
        }
        let projection = domain::project(&state.review, principal);
        if path == "/api/code-review" {
            let query_filter = search_query(&query)?;
            let offset = query
                .get("offset")
                .map(|s| s.parse::<usize>())
                .transpose()
                .map_err(|_| Failure::Api(400, "review_query_invalid".into()))?
                .unwrap_or(0);
            let found = domain::search(&state.review, principal, &query_filter);
            let total = found.len();
            let changes: Vec<_> = found
                .into_iter()
                .skip(offset)
                .take(CHANGE_PAGE_SIZE)
                .map(|c| list_summary(c, &state, profile, &self.projects, ci))
                .collect();
            let next_offset = (offset.saturating_add(changes.len()) < total)
                .then_some(offset.saturating_add(changes.len()));
            let notification_offset = page_offset(&query, "notification_offset")?;
            let mut inbox: Vec<_> = projection
                .inbox
                .iter()
                .chain(delivery::inbox(&state.delivery, principal))
                .collect();
            inbox.sort_by(|a, b| {
                b.created_ms
                    .cmp(&a.created_ms)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let notifications_total = inbox.len();
            let agents: BTreeSet<&str> = profile
                .agent_principals
                .iter()
                .map(String::as_str)
                .collect();
            let notifications: Vec<Value> = inbox
                .into_iter()
                .skip(notification_offset)
                .take(NOTIFICATION_PAGE_SIZE)
                .map(|notification| {
                    let mut value =
                        serde_json::to_value(notification).map_err(|_| Failure::Unavailable)?;
                    value.as_object_mut().ok_or(Failure::Unavailable)?.insert(
                        "agent".into(),
                        json!(agents.contains(notification.actor.as_str())),
                    );
                    Ok(value)
                })
                .collect::<Result<_, Failure>>()?;
            let next_notification_offset =
                (notification_offset.saturating_add(notifications.len()) < notifications_total)
                    .then_some(notification_offset.saturating_add(notifications.len()));
            let operation_offset = page_offset(&query, "operation_offset")?;
            let pending: Vec<_> = state
                .operations
                .iter()
                .filter(|op| matches!(op.state.as_str(), "pending" | "uncertain"))
                .collect();
            let operations: Vec<_> = pending
                .iter()
                .skip(operation_offset)
                .take(OPERATION_PAGE_SIZE)
                .collect();
            let next_operation_offset = (operation_offset.saturating_add(operations.len())
                < pending.len())
            .then_some(operation_offset.saturating_add(operations.len()));
            return response(
                json!({"schema":"kiln.code-review.v1","configured":true,"principal":principal,"can_write":can_write,
                "project":profile.project,"repository":profile.provider.repository_id,"target_refs":profile.provider.target_refs,
                "capabilities":provider.info().capabilities,"policy":profile.policy,"agent_principals":profile.agent_principals,"agent_metadata":profile.agent_metadata,"changes":changes,"total":total,"next_offset":next_offset,
                "saved_views":projection.saved_queries,"notifications":notifications,"notifications_total":notifications_total,
                "next_notification_offset":next_notification_offset,"operations":operations,"operations_total":pending.len(),"next_operation_offset":next_operation_offset,
                "contribution_sources":intake::sources(profile,&state,principal)?,"intake_enabled":profile.intake.is_some(),"jj_intake":jj_intake::published(profile),
                "queue":state.queue,"queue_enabled":profile.queue.is_some(),"queue_windows":queue::window_projections(profile, &state),"noise":noise::published(profile.review.as_ref()),
                "target_write_boundary":{"scope":"configured_provider_only","targets":profile.provider.target_refs,"unmanaged_writers":"Operator must restrict repository filesystem and other push credentials; service admission does not control external writers"},
                "bounded":true,"non_claims":["External delivery reports receiver acceptance, not email receipt.","Provider-created commits use the service signature, not an attestation of the original author's identity.","Configured provider policy does not prevent unmanaged repository writers."]}),
            );
        }
        if path == "/api/code-review/targets" {
            let commit = query
                .get("commit")
                .ok_or_else(|| Failure::Api(400, "review_commit_required".into()))?;
            if !state
                .review
                .changes
                .values()
                .any(|c| c.revisions.iter().any(|r| &r.commit == commit))
            {
                return reject(404, "review_revision_missing");
            }
            let target = query
                .get("target_ref")
                .ok_or_else(|| Failure::Api(400, "review_target_required".into()))?;
            self.require_target(profile, target)?;
            let inspection = provider.inspect(commit, target)?;
            return response(
                json!({"source":source_fact(profile,&inspection,inspection.target_commit.clone())}),
            );
        }
        let Some(detail) = path.strip_prefix("/api/code-review/changes/") else {
            return reject(404, "route_missing");
        };
        let (id, diff, comparison) = if let Some(id) = detail.strip_suffix("/diff") {
            (id, true, false)
        } else if let Some(id) = detail.strip_suffix("/preview-comparison") {
            (id, false, true)
        } else {
            (detail, false, false)
        };
        let change = state
            .review
            .changes
            .get(id)
            .ok_or_else(|| Failure::Api(404, "review_change_missing".into()))?;
        if diff {
            return self.diff(&provider, change, &query, principal, &state);
        }
        let (facts, evaluation) =
            self.facts_evaluated(&context, &state, change, now_ms, ci, "observation")?;
        let mut checklist = serde_json::to_value(domain::checklist(&state.review, id, &facts)?)
            .map_err(|_| Failure::Unavailable)?;
        if let Some(evaluation) = &evaluation {
            let tested = facts
                .integration
                .as_ref()
                .map_or(change.current()?.commit.as_str(), |proof| {
                    proof.candidate_commit.as_str()
                });
            let projects = self.ci_projects(evaluation, ci, &change.repository, tested)?;
            if let Some(item) = checklist
                .get_mut("items")
                .and_then(Value::as_array_mut)
                .and_then(|items| {
                    items
                        .iter_mut()
                        .find(|item| item.get("key") == Some(&json!("ci")))
                })
                .and_then(Value::as_object_mut)
            {
                item.insert("ci_projects".into(), projects);
            }
        }
        untrusted::annotate_checklist(&mut checklist, ci, change, facts.integration.as_ref())?;
        let previews = self.preview_projection(change, &checklist, ci, canonical_builds, now_ms)?;
        if comparison {
            return preview_comparison(&provider, &previews.observations, &query);
        }
        let dependencies: Vec<_> = change
            .dependencies
            .iter()
            .filter_map(|d| state.review.changes.get(&d.change))
            .map(|c| summary(c, &state))
            .collect();
        let dependents: Vec<_> = state
            .review
            .changes
            .values()
            .filter(|c| c.dependencies.iter().any(|d| d.change == id))
            .map(|c| summary(c, &state))
            .collect();
        let drafts: Vec<_> = projection
            .drafts
            .iter()
            .filter(|d| d.change == id)
            .collect();
        let operations: Vec<_> = state
            .operations
            .iter()
            .filter(|op| op.change == id || op.result_change.as_deref() == Some(id))
            .collect();
        let commits: BTreeSet<_> = change
            .revisions
            .iter()
            .map(|revision| revision.commit.as_str())
            .collect();
        let mut matched_ci: Vec<_> = ci
            .iter()
            .filter(|fact| {
                (fact.project == change.project
                    || (evaluation.is_some() && self.projects.iter().any(|p| p.id == fact.project)))
                    && fact.repository == change.repository
                    && commits.contains(fact.revision.as_str())
            })
            .collect();
        matched_ci.sort_by_key(|fact| std::cmp::Reverse(fact.ordinal));
        let ci_runs_total = matched_ci.len();
        let mut retained: BTreeMap<&str, usize> = BTreeMap::new();
        let ci_runs: Vec<_> = matched_ci
            .into_iter()
            .filter(|fact| {
                let count = retained.entry(fact.revision.as_str()).or_default();
                *count += 1;
                *count <= CI_RUNS_PER_REVISION
            })
            .collect();
        let agents: BTreeSet<String> = profile.agent_principals.iter().cloned().collect();
        let thread_outcomes: BTreeMap<String, &'static str> = change
            .threads
            .iter()
            .filter(|thread| {
                first_thread_author(thread).is_some_and(|author| agents.contains(author))
            })
            .map(|thread| (thread.id.clone(), thread_outcome(&provider, change, thread)))
            .collect();
        let PreviewProjection {
            artifact_previews,
            artifact_previews_error,
            observations: preview_observations,
            observations_error: preview_observations_error,
        } = previews;
        response(
            json!({"change":enriched(change,&state,principal,&agents,&profile.agent_metadata,&thread_outcomes),"agent_votes":facts.policy.as_ref().map(|policy| policy.agent_votes).unwrap_or_default(),"drafts":drafts,"checklist":checklist,"source":facts.source,"stack":{"dependencies":dependencies,"dependents":dependents},"operations":operations,"ci_runs_truncated":ci_runs.len() < ci_runs_total,"ci_runs":ci_runs,"ci_runs_total":ci_runs_total,"ci_runs_bounded":true,"ci_runs_per_revision_limit":CI_RUNS_PER_REVISION,
                "subscribed":delivery::subscribed(&state.delivery,principal,id),"delivery_outcomes":delivery::outcomes(&state.delivery,principal,id),
                "queue":state.queue.iter().rev().find(|entry|entry.change==id),"queue_enabled":profile.queue.is_some(),
                "noise":noise::published(profile.review.as_ref()),
                "artifact_previews":artifact_previews,"artifact_previews_error":artifact_previews_error,
                "preview_observations":preview_observations,"preview_observations_error":preview_observations_error,
                "jj_evolog":jj_intake::evolog(&state,change),"jj_stack":jj_intake::stack_view(&state,change)}),
        )
    }

    fn require_target(&self, profile: &Profile, target: &str) -> Result<(), Failure> {
        if !profile
            .provider
            .target_refs
            .iter()
            .any(|allowed| allowed == target)
        {
            return reject(403, "review_target_denied");
        }
        Ok(())
    }
    fn facts(
        &self,
        context: &ProviderContext<'_, impl ChangeReviewPort>,
        state: &State,
        change: &domain::Change,
        now_ms: i64,
        ci: &[domain::CiFact],
        event_id: &str,
    ) -> Result<domain::Facts, Failure> {
        self.facts_evaluated(context, state, change, now_ms, ci, event_id)
            .map(|(facts, _)| facts)
    }
    fn facts_evaluated(
        &self,
        context: &ProviderContext<'_, impl ChangeReviewPort>,
        state: &State,
        change: &domain::Change,
        now_ms: i64,
        ci: &[domain::CiFact],
        event_id: &str,
    ) -> Result<(domain::Facts, Option<crate::monorepo::Evaluation>), Failure> {
        let ProviderContext {
            profile, provider, ..
        } = *context;
        let revision = change.current()?;
        let inspection = provider.inspect(&revision.commit, &change.target_ref)?;
        let mut source = source_fact(profile, &inspection, revision.base.clone());
        for dependency in &change.dependencies {
            if let Some(revision) = state
                .review
                .changes
                .get(&dependency.change)
                .and_then(|c| c.revisions.iter().find(|r| r.id == dependency.revision))
            {
                let observed = provider.inspect(&revision.commit, &change.target_ref)?;
                if observed.target_commit != inspection.target_commit {
                    return reject(409, "review_target_moved");
                }
                if observed.ancestor_of_target {
                    source.target_ancestors.insert(revision.commit.clone());
                }
            }
        }
        let integration =
            queue::integration(profile, provider, state, change, &inspection.target_commit)?;
        let tested_commit = integration
            .as_ref()
            .map_or(revision.commit.as_str(), |proof| {
                proof.candidate_commit.as_str()
            });
        let exact = |fact: &&domain::CiFact| {
            fact.repository == change.repository
                && fact.revision == tested_commit
                && fact.full_run
                && fact.clean
                && !fact.run_id.is_empty()
        };
        let evaluation = self.review_evaluation(profile, revision)?;
        let (ci, ci_required) = match &evaluation {
            None => (
                ci.iter()
                    .filter(|fact| fact.project == change.project)
                    .filter(exact)
                    .max_by_key(|fact| fact.ordinal)
                    .cloned()
                    .into_iter()
                    .collect(),
                None,
            ),
            Some(evaluation) => {
                let required = self.ci_requirements(evaluation)?;
                (
                    ci.iter()
                        .filter(|fact| required.iter().any(|r| r.project == fact.project))
                        .filter(exact)
                        .cloned()
                        .collect(),
                    Some(required),
                )
            }
        };
        let mut facts = domain::Facts {
            now_ms,
            event_id: event_id.into(),
            policy: Some(profile.effective_policy()?),
            source: Some(source),
            ci,
            anchors: Vec::new(),
            integration,
            ci_required,
            hunks: None,
            agents: profile.agent_principals.iter().cloned().collect(),
            agent_identities: profile.agent_metadata.clone(),
        };
        self.populate_changed_files(provider, revision, &mut facts)?;
        Ok((facts, evaluation))
    }
    // r[impl kiln.monorepo.gating]
    /// Every affected project of the review repository at its current scope.
    fn ci_requirements(
        &self,
        evaluation: &crate::monorepo::Evaluation,
    ) -> Result<Vec<domain::CiRequirement>, Failure> {
        let mut required = Vec::new();
        for project in &self.projects {
            if evaluation
                .set
                .decision(&project.id)
                .is_none_or(|decision| decision.is_affected())
            {
                required.push(domain::CiRequirement {
                    project: project.id.clone(),
                    scope_identity: project
                        .admitted_scope()?
                        .map(|scope| scope.identity().as_str().to_owned()),
                });
            }
        }
        Ok(required)
    }
    /// Per-project CI state for the `ci` checklist item.
    fn ci_projects(
        &self,
        evaluation: &crate::monorepo::Evaluation,
        ci: &[domain::CiFact],
        repository: &str,
        commit: &str,
    ) -> Result<Value, Failure> {
        let mut rows = Vec::new();
        for project in &self.projects {
            let scope = project
                .admitted_scope()?
                .map(|scope| scope.identity().as_str().to_owned());
            let row = match evaluation.set.decision(&project.id).map(|d| &d.outcome) {
                Some(kiln_ci_core::monorepo::Outcome::Skipped { reason }) => {
                    json!({"project_id":project.id,"label":project.label,"outcome":"skipped",
                        "reason":reason,"run_id":null,"state":null})
                }
                outcome => {
                    let reasons = match outcome {
                        Some(kiln_ci_core::monorepo::Outcome::Affected { reasons }) => {
                            json!(reasons)
                        }
                        _ => json!([]),
                    };
                    let (run_id, state) = ci_state(ci, &project.id, repository, commit, &scope);
                    json!({"project_id":project.id,"label":project.label,"outcome":"affected",
                        "reasons":reasons,"run_id":run_id,"state":state})
                }
            };
            rows.push(row);
        }
        Ok(Value::Array(rows))
    }
    fn populate_changed_files(
        &self,
        provider: &impl ChangeReviewPort,
        revision: &domain::Revision,
        facts: &mut domain::Facts,
    ) -> Result<(), Failure> {
        let comparison = provider.compare(&CompareRequest {
            old_commit: revision.base.clone(),
            new_commit: revision.commit.clone(),
            limits: DiffLimits::default(),
            whitespace: WhitespaceMode::Exact,
        })?;
        facts.hunks = Some(hunks::facts(&comparison));
        let complete = !comparison.truncated && comparison.files.iter().all(|file| !file.truncated);
        let files = comparison
            .files
            .into_iter()
            .filter_map(|file| {
                let path = file.new_path.clone().or_else(|| file.old_path.clone())?;
                Some(domain::ChangedFile {
                    path,
                    old_path: file.old_path,
                })
            })
            .collect();
        if let Some(source) = facts.source.as_mut() {
            source.changed_files = Some(domain::ChangedFiles { files, complete });
        }
        Ok(())
    }

    fn record_transition(
        &self,
        profile: &Profile,
        before: &State,
        after: &mut State,
        actor: &str,
        facts: &domain::Facts,
    ) -> Result<(), Failure> {
        delivery::after_transition(
            &before.review,
            &after.review,
            &mut after.delivery,
            profile.delivery.as_ref(),
            &profile.read_principals,
            actor,
            facts,
        )
        .map_err(Failure::from)
    }

    fn diff(
        &self,
        provider: &impl ChangeReviewPort,
        change: &domain::Change,
        query: &BTreeMap<String, String>,
        principal: &str,
        state: &State,
    ) -> Result<ApiResponse, Failure> {
        // r[impl kiln.highlight.api]
        let highlight = match query.get("highlight").map(String::as_str) {
            None => false,
            Some("1") => true,
            Some(_) => return reject(400, "review_query_invalid"),
        };
        let revision = match query.get("revision") {
            Some(id) => change
                .revisions
                .iter()
                .find(|r| &r.id == id)
                .ok_or_else(|| Failure::Api(404, "review_revision_missing".into()))?,
            None => change.current()?,
        };
        let structural = match query.get("mode").map(String::as_str) {
            None | Some("line") => false,
            Some("structural") => true,
            Some(_) => return reject(400, "review_mode_invalid"),
        };
        let views::View {
            mut diff,
            annotations,
            exact_base,
            exact_old_side,
        } = views::select(
            provider,
            change,
            revision,
            query,
            &|revision: &domain::Revision| {
                // r[impl kiln.review.interdiff.scenario.narrowed] jj intake's provider observation of the exact head commit.
                jj_intake::observation(state, &revision.id)
                    .filter(|observed| observed.commit == revision.commit)
                    .map(|observed| observed.change_id.clone())
            },
        )?;
        // r[impl kiln.review.hunks] Private progress of the requesting principal only.
        let progress = hunks::review(
            provider,
            change,
            revision,
            principal,
            exact_base.then_some(&diff),
        )?;
        if let Some(file) = query.get("file") {
            diff.files
                .retain(|f| f.new_path.as_ref() == Some(file) || f.old_path.as_ref() == Some(file));
            if diff.files.is_empty() {
                return reject(404, "review_file_missing");
            }
        }
        let mut value = serde_json::to_value(&diff).map_err(|_| Failure::Unavailable)?;
        if let Some(object) = value.as_object_mut() {
            object.extend(annotations);
            object.insert("review_hunks".into(), progress);
            object.insert("exact_old_side".into(), Value::Bool(exact_old_side));
            if structural {
                let filtered = query.get("whitespace").is_some_and(|w| w != "exact");
                let note = if !exact_old_side {
                    Some("not_exact_comparison")
                } else {
                    filtered.then_some("whitespace_filtered")
                };
                object.insert(
                    "structural".into(),
                    structural::files(provider, &diff, note)?,
                );
            }
        }
        // Display-only noise classification; never consulted for authority.
        let noise = noise::annotate(self.profile.as_ref().and_then(|p| p.review.as_ref()), &diff);
        if let (false, Some(object)) = (noise.is_null(), value.as_object_mut()) {
            object.insert("noise".into(), noise);
        }
        if !highlight {
            return response(value);
        }
        let attach = |value: &mut Value, highlighted: kiln_highlight::Highlight| {
            let encoded = serde_json::to_value(highlighted).map_err(|_| Failure::Unavailable)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("highlight".into(), encoded);
            }
            Ok::<(), Failure>(())
        };
        attach(&mut value, highlight_comparison(&diff))?;
        let answer = json_response(200, &value).map_err(Failure::from)?;
        if answer.body.len() <= MAX_RESPONSE {
            return Ok(answer);
        }
        // Highlighting never turns a bounded diff into an unavailable response.
        attach(
            &mut value,
            kiln_highlight::Highlight::skipped(None, kiln_highlight::Reason::TooLarge),
        )?;
        response(value)
    }
}

/// Highlight a comparison: `lines[i]` is the `i`-th row of every hunk of
/// every returned file, in order, with offsets relative to the row's `text`.
fn highlight_comparison(diff: &CommitComparison) -> kiln_highlight::Highlight {
    let files: Vec<kiln_highlight::DiffFile<'_>> = diff
        .files
        .iter()
        .map(|file| kiln_highlight::DiffFile {
            old_path: file.old_path.as_deref(),
            new_path: file.new_path.as_deref(),
            binary: file.binary,
            hunks: file
                .hunks
                .iter()
                .map(|hunk| {
                    hunk.lines
                        .iter()
                        .map(|line| kiln_highlight::DiffRow {
                            side: match line.kind {
                                DiffLineKind::Context => kiln_highlight::DiffSide::Both,
                                DiffLineKind::Deletion => kiln_highlight::DiffSide::Old,
                                DiffLineKind::Addition => kiln_highlight::DiffSide::New,
                                DiffLineKind::NoNewline => kiln_highlight::DiffSide::Neither,
                            },
                            text: &line.text,
                        })
                        .collect()
                })
                .collect(),
        })
        .collect();
    kiln_highlight::highlight_diff_files(&files, &kiln_highlight::Bounds::DEFAULT)
}

fn source_fact(
    profile: &Profile,
    inspection: &CommitInspection,
    base: String,
) -> domain::SourceFact {
    domain::SourceFact {
        project: profile.project.clone(),
        repository: inspection.repository_id.clone(),
        target_ref: inspection.target_ref.clone(),
        commit: inspection.commit.clone(),
        base,
        current_target: inspection.target_commit.clone(),
        immutable: true,
        target_contains_commit: inspection.ancestor_of_target,
        target_is_ancestor: inspection.target_is_ancestor,
        target_ancestors: BTreeSet::new(),
        changed_files: None,
    }
}
fn first_thread_author(thread: &domain::Thread) -> Option<&str> {
    thread
        .comments
        .first()
        .map(|comment| comment.author.as_str())
}

fn side_path(file: &DiffFile, side: domain::Side) -> Option<&str> {
    match side {
        domain::Side::Base => file.old_path.as_deref().or(file.new_path.as_deref()),
        domain::Side::Revision => file.new_path.as_deref().or(file.old_path.as_deref()),
    }
}

fn hunk_overlaps(hunk: &DiffHunk, side: domain::Side, start: u32, end: u32) -> bool {
    let (first, lines) = match side {
        domain::Side::Base => (hunk.old_start, hunk.old_lines),
        domain::Side::Revision => (hunk.new_start, hunk.new_lines),
    };
    if lines == 0 {
        return false;
    }
    let last = first.saturating_add(lines.saturating_sub(1));
    first <= end && last >= start
}

fn thread_outcome<P: ChangeReviewPort>(
    provider: &P,
    change: &domain::Change,
    thread: &domain::Thread,
) -> &'static str {
    if !thread.resolved {
        return "open";
    }
    let Some(resolved_revision) = thread.resolved_revision.as_deref() else {
        return "unknown";
    };
    let Some(anchor_index) = change
        .revisions
        .iter()
        .position(|revision| revision.id == thread.anchor.revision)
    else {
        return "unknown";
    };
    let Some(resolved_index) = change
        .revisions
        .iter()
        .position(|revision| revision.id == resolved_revision)
    else {
        return "unknown";
    };
    if resolved_index < anchor_index {
        return "unknown";
    }
    if resolved_index == anchor_index {
        return "dismissed";
    }
    let mut compared = false;
    let mut comparisons = 0usize;
    for revision in change
        .revisions
        .iter()
        .skip(anchor_index + 1)
        .take(resolved_index - anchor_index)
    {
        if revision.base != thread.anchor.base_commit {
            continue;
        }
        comparisons += 1;
        if comparisons > MAX_THREAD_OUTCOME_COMPARISONS {
            return "unknown";
        }
        let Ok(comparison) = provider.compare(&CompareRequest {
            old_commit: thread.anchor.base_commit.clone(),
            new_commit: revision.commit.clone(),
            limits: DiffLimits::default(),
            whitespace: WhitespaceMode::Exact,
        }) else {
            return "unknown";
        };
        compared = true;
        for file in &comparison.files {
            if side_path(file, thread.anchor.side) != Some(thread.anchor.file.as_str()) {
                continue;
            }
            if file.hunks.iter().any(|hunk| {
                hunk_overlaps(
                    hunk,
                    thread.anchor.side,
                    thread.anchor.start_line,
                    thread.anchor.end_line,
                )
            }) {
                return "addressed";
            }
        }
    }
    if compared { "dismissed" } else { "unknown" }
}

fn agent_thread_outcomes<P: ChangeReviewPort>(
    provider: &P,
    review: &domain::ReviewState,
    profile: &Profile,
    start_ms: i64,
    end_ms: i64,
) -> Value {
    let agents: BTreeSet<&str> = profile
        .agent_principals
        .iter()
        .map(String::as_str)
        .collect();
    let mut counts: BTreeMap<&str, [u32; 4]> = BTreeMap::new();
    for change in review.changes.values() {
        for thread in &change.threads {
            let Some(agent) = first_thread_author(thread).filter(|agent| agents.contains(agent))
            else {
                continue;
            };
            let Some(first) = thread.comments.first() else {
                continue;
            };
            if first.created_ms < start_ms || first.created_ms >= end_ms {
                continue;
            }
            let slot = counts.entry(agent).or_default();
            match thread_outcome(provider, change, thread) {
                "addressed" => slot[0] = slot[0].saturating_add(1),
                "dismissed" => slot[1] = slot[1].saturating_add(1),
                "open" => slot[2] = slot[2].saturating_add(1),
                _ => slot[3] = slot[3].saturating_add(1),
            }
        }
    }
    let agents: Vec<Value> = counts
        .into_iter()
        .map(|(agent, [addressed, dismissed, open, unknown])| {
            let decided = addressed.saturating_add(dismissed);
            let addressed_rate_bps = if decided == 0 {
                0
            } else {
                u32::try_from(u64::from(addressed) * 10_000 / u64::from(decided)).unwrap_or(0)
            };
            json!({
                "agent": agent,
                "addressed": addressed,
                "dismissed": dismissed,
                "open": open,
                "unknown": unknown,
                "addressed_rate_bps": addressed_rate_bps,
            })
        })
        .collect();
    json!({
        "schema": "kiln.code-review.agent-thread-outcomes.v1",
        "start_ms": start_ms,
        "end_ms": end_ms,
        "agents": agents,
        "non_claim": "Observation only; addressed/dismissed counts grant no review, merge, gate, or release authority.",
    })
}

// r[impl kiln.review.authorship]
fn enriched(
    change: &domain::Change,
    state: &State,
    principal: &str,
    agents: &BTreeSet<String>,
    agent_metadata: &BTreeMap<String, domain::AgentIdentity>,
    thread_outcomes: &BTreeMap<String, &'static str>,
) -> Value {
    let reviewed: Vec<_> = domain::reviewed(change, principal).collect();
    let reviewed_hunks: Vec<_> = domain::reviewed_hunks(change, principal).collect();
    let agent_reviewers: Vec<&String> = change
        .reviewers
        .keys()
        .filter(|principal| agents.contains(*principal))
        .collect();
    let agent_reviewer_metadata: Vec<Value> = change
        .reviewers
        .keys()
        .filter(|principal| agents.contains(*principal))
        .map(|principal| {
            let identity = agent_metadata.get(principal);
            json!({
                "principal": principal,
                "harness": identity.map(|identity| identity.harness.as_str()),
                "model": identity.and_then(|identity| identity.model.as_deref()),
            })
        })
        .collect();
    let threads: Vec<Value> = change
        .threads
        .iter()
        .map(|thread| {
            let mut value = serde_json::to_value(thread).unwrap_or(Value::Null);
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "agent".into(),
                    Value::Bool(
                        first_thread_author(thread).is_some_and(|agent| agents.contains(agent)),
                    ),
                );
                object.insert(
                    "outcome".into(),
                    Value::String(
                        thread_outcomes
                            .get(&thread.id)
                            .copied()
                            .unwrap_or("unknown")
                            .into(),
                    ),
                );
            }
            value
        })
        .collect();
    let votes: Vec<Value> = change
        .votes
        .iter()
        .map(|vote| {
            json!({"actor":vote.actor,"revision":vote.revision,"value":vote.value,"created_ms":vote.created_ms,"agent":agents.contains(&vote.actor)})
        })
        .collect();
    json!({"id":change.id,"version":state.versions.get(&change.id).copied().unwrap_or(0),
        "project":change.project,"repository":change.repository,"target_ref":change.target_ref,
        "owner":change.owner,"title":change.title,"description":change.description,"state":change.state,
        "wip":change.wip,"authorship":domain::authorship_class(change),"revisions":change.revisions,"reviewers":change.reviewers,"agent_reviewers":agent_reviewers,"agent_reviewer_metadata":agent_reviewer_metadata,"votes":votes,
        "threads":threads,"reviewed":reviewed,"reviewed_hunks":reviewed_hunks,
        "last_viewed":change.last_viewed.get(principal),"attention":change.attention,
        "dependencies":change.dependencies,"candidate":change.candidate,"submission":change.submission,
        "maintenance":change.maintenance,
        // r[impl kiln.review.advisory.view] Non-binding; separate from votes.
        "advisory":change.advisory,"advisory_current":domain::current_advisory(change).count()})
}
fn summary(change: &domain::Change, state: &State) -> Value {
    let revision = change.revisions.last().map(|revision|json!({"id":revision.id,"number":revision.number,"commit":revision.commit,"base":revision.base,"author":revision.author,"created_ms":revision.created_ms,"submitted_by":revision.submitted_by}));
    json!({"id":change.id,"version":state.versions.get(&change.id).copied().unwrap_or(0),"project":change.project,"repository":change.repository,"target_ref":change.target_ref,"owner":change.owner,"title":change.title,"state":change.state,"wip":change.wip,"authorship":domain::authorship_class(change),"revisions":revision.into_iter().collect::<Vec<_>>(),"reviewers":change.reviewers,"attention":change.attention,"unresolved":change.threads.iter().filter(|t| !t.resolved).count(),"advisory_current":domain::current_advisory(change).count()})
}

/// Pure CI readiness summary for a single change on the list projection.
///
/// Evaluates the latest full, clean CI fact for the change's current revision
/// (or its active speculative/serial queue candidate commit) without invoking
/// provider diffs or N+1 detail queries.
fn ci_summary_for_change(
    change: &domain::Change,
    state: &State,
    profile: &Profile,
    projects: &[ReviewProjectInfo],
    ci: &[domain::CiFact],
) -> &'static str {
    let Some(current_rev) = change.revisions.last() else {
        return "none";
    };
    let tested_commit = state
        .queue
        .iter()
        .rev()
        .find(|entry| {
            entry.change == change.id
                && entry.revision == current_rev.id
                && entry.candidate_commit.is_some()
                && matches!(
                    entry.status.as_str(),
                    "waiting_ci" | "submitting" | "uncertain"
                )
        })
        .and_then(|entry| entry.candidate_commit.as_deref())
        .unwrap_or(current_rev.commit.as_str());
    let expected_scope = projects
        .iter()
        .find(|project| project.id == change.project)
        .and_then(|project| project.admitted_scope().ok().flatten())
        .map(|scope| scope.identity().as_str().to_owned());
    let exact = |fact: &&domain::CiFact| {
        fact.repository == change.repository
            && fact.revision == tested_commit
            && fact.full_run
            && fact.clean
            && !fact.run_id.is_empty()
    };
    let primary_all: Vec<&domain::CiFact> = ci
        .iter()
        .filter(|fact| fact.project == change.project)
        .filter(exact)
        .collect();
    let latest = if let Some(scope) = expected_scope.as_ref() {
        let scoped = primary_all
            .iter()
            .copied()
            .filter(|fact| fact.scope_identity.as_ref() == Some(scope))
            .max_by_key(|fact| fact.ordinal);
        match scoped {
            Some(fact) => Some(fact),
            None if !primary_all.is_empty() => return "unknown",
            None => None,
        }
    } else {
        primary_all.into_iter().max_by_key(|fact| fact.ordinal)
    }
    .or_else(|| {
        if projects.len() > 1 {
            ci.iter()
                .filter(|fact| projects.iter().any(|project| project.id == fact.project))
                .filter(exact)
                .max_by_key(|fact| fact.ordinal)
        } else {
            None
        }
    });
    let Some(fact) = latest else {
        return "none";
    };
    if fact
        .untrusted
        .as_ref()
        .is_some_and(|gate| gate.state == kiln_ci_core::untrusted::UntrustedState::AwaitingApproval)
    {
        return "awaiting_approval";
    }
    if !fact.terminal {
        return "unknown";
    }
    if !fact.success {
        return "fail";
    }
    if !fact.satisfies_required() {
        return "unknown";
    }
    if profile.policy.required_checks.is_empty() {
        return "pass";
    }
    let mut all_pass = true;
    for requirement in &profile.policy.required_checks {
        let matched = fact.checks.iter().find(|check| {
            check.kind == requirement.kind
                && requirement
                    .name
                    .as_deref()
                    .is_none_or(|name| check.name == name)
        });
        match matched.map(|check| check.outcome.as_str()) {
            Some("pass") => {}
            Some("fail" | "cancelled") => return "fail",
            _ => all_pass = false,
        }
    }
    if all_pass { "pass" } else { "unknown" }
}

/// Pure approval progress summary for a change's current revision.
fn approval_summary_for_change(change: &domain::Change, profile: &Profile) -> Value {
    let Some(revision) = change.revisions.last() else {
        return json!({
            "approvals": 0,
            "required": profile.policy.minimum_approvals,
            "vetoed": false,
        });
    };
    let agent_votes_bind = profile.policy.agent_votes == domain::AgentVotes::Binding;
    let agents: BTreeSet<&str> = profile
        .agent_principals
        .iter()
        .map(String::as_str)
        .collect();
    let eligible = |vote: &&domain::Vote| {
        vote.revision == revision.id
            && vote.actor != change.owner
            && vote.actor != revision.author
            && change.reviewers.get(&vote.actor) == Some(&domain::ReviewerRole::Reviewer)
            && profile.policy.eligible_reviewers.contains(&vote.actor)
            && (agent_votes_bind || !agents.contains(vote.actor.as_str()))
    };
    let approvals = change
        .votes
        .iter()
        .filter(eligible)
        .filter(|vote| vote.value == domain::VoteValue::Approve)
        .count();
    let vetoed = change.votes.iter().filter(eligible).any(|vote| {
        matches!(
            vote.value,
            domain::VoteValue::Veto | domain::VoteValue::NeedsRevision
        )
    });
    json!({
        "approvals": approvals,
        "required": profile.policy.minimum_approvals,
        "vetoed": vetoed,
    })
}

/// 1-based active queue position and status for `change` on its `target_ref`.
fn queue_position_for_change<'a>(
    change: &domain::Change,
    state: &'a State,
) -> (Option<usize>, Option<&'a str>) {
    state
        .queue
        .iter()
        .filter(|entry| {
            entry.target_ref == change.target_ref
                && matches!(
                    entry.status.as_str(),
                    "queued" | "preparing" | "waiting_ci" | "submitting" | "uncertain"
                )
        })
        .enumerate()
        .find(|(_, entry)| entry.change == change.id)
        .map_or((None, None), |(index, entry)| {
            (Some(index + 1), Some(entry.status.as_str()))
        })
}

// r[impl kiln.review.workbench_three_pane]
fn list_summary(
    change: &domain::Change,
    state: &State,
    profile: &Profile,
    projects: &[ReviewProjectInfo],
    ci: &[domain::CiFact],
) -> Value {
    let mut value = summary(change, state);
    if let Some(object) = value.as_object_mut() {
        let (queue_position, queue_status) = queue_position_for_change(change, state);
        object.insert(
            "ci_summary".into(),
            Value::String(ci_summary_for_change(change, state, profile, projects, ci).into()),
        );
        object.insert(
            "approval_summary".into(),
            approval_summary_for_change(change, profile),
        );
        object.insert("queue_position".into(), json!(queue_position));
        object.insert("queue_status".into(), json!(queue_status));
        object.insert("jj_stack".into(), jj_intake::stack_view(state, change));
    }
    value
}
fn search_query(query: &BTreeMap<String, String>) -> Result<domain::SearchQuery, Failure> {
    let kind = match query.get("view").map_or("all", String::as_str) {
        "all" => domain::SearchKind::All,
        "awaiting_review" => domain::SearchKind::AwaitingReview,
        "owned_needs_revision" => domain::SearchKind::OwnedNeedsRevision,
        "unresolved" => domain::SearchKind::Unresolved,
        _ => return reject(400, "review_query_invalid"),
    };
    let status = match query.get("status").map(String::as_str) {
        None | Some("") => None,
        Some("open") => Some(domain::ChangeStatus::Open),
        Some("abandoned") => Some(domain::ChangeStatus::Abandoned),
        Some("submitted") => Some(domain::ChangeStatus::Submitted),
        _ => return reject(400, "review_query_invalid"),
    };
    let advisory = match query.get("advisory").map(String::as_str) {
        None | Some("") => None,
        Some("with") => Some(true),
        Some("without") => Some(false),
        _ => return reject(400, "review_query_invalid"),
    };
    let agent_harness = optional_agent_text(query, "agent_harness")?;
    let agent_model = optional_agent_text(query, "agent_model")?;
    let agent = match query.get("agent").map(String::as_str) {
        None | Some("") => None,
        Some("with") => Some(true),
        Some("without") => Some(false),
        _ => return reject(400, "review_query_invalid"),
    };
    Ok(domain::SearchQuery {
        kind,
        text: query.get("q").cloned().unwrap_or_default(),
        status,
        advisory,
        agent,
        agent_harness,
        agent_model,
    })
}
fn optional_agent_text(
    query: &BTreeMap<String, String>,
    key: &str,
) -> Result<Option<String>, Failure> {
    match query.get(key).map(String::as_str) {
        None | Some("") => Ok(None),
        Some(value)
            if value.len() <= MAX_AGENT_TEXT_BYTES
                && value.trim() == value
                && !value.chars().any(char::is_control) =>
        {
            Ok(Some(value.to_string()))
        }
        Some(_) => reject(400, "review_query_invalid"),
    }
}
fn parse_target(target: &str) -> Result<(String, BTreeMap<String, String>), Failure> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut result = BTreeMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = decode(key)?;
        let value = decode(value)?;
        if result.insert(key, value).is_some() || result.len() > MAX_QUERY_FIELDS {
            return reject(400, "review_query_invalid");
        }
    }
    Ok((path.into(), result))
}
fn decode(value: &str) -> Result<String, Failure> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut source = value.bytes();
    while let Some(byte) = source.next() {
        match byte {
            b'%' => {
                let high = source
                    .next()
                    .and_then(|b| char::from(b).to_digit(16))
                    .ok_or_else(|| Failure::Api(400, "review_query_invalid".into()))?;
                let low = source
                    .next()
                    .and_then(|b| char::from(b).to_digit(16))
                    .ok_or_else(|| Failure::Api(400, "review_query_invalid".into()))?;
                bytes.push((high * 16 + low) as u8);
            }
            b'+' => bytes.push(b' '),
            byte => bytes.push(byte),
        }
    }
    String::from_utf8(bytes).map_err(|_| Failure::Api(400, "review_query_invalid".into()))
}
fn unavailable() -> ApiResponse {
    ApiResponse {status:503,content_type:"application/json",body:br#"{"code":"review_store_unavailable","message":"Review storage is unavailable, busy, unsafe or exceeded its admitted bounds"}"#.to_vec(),download_name:None,headers:Vec::new()}
}
fn page_offset(query: &BTreeMap<String, String>, key: &str) -> Result<usize, Failure> {
    query
        .get(key)
        .map(|s| s.parse::<usize>())
        .transpose()
        .map_err(|_| Failure::Api(400, "review_query_invalid".into()))
        .map(|value| value.unwrap_or(0))
}
/// Admit `start_ms`/`end_ms` for the review-window export: only those two keys,
/// both required, a non-empty half-open range and a span within the named bound.
// r[impl kiln.observe.review.window.scenario.violation]
fn review_window_range(query: &BTreeMap<String, String>) -> Result<(i64, i64), Failure> {
    if query
        .keys()
        .any(|key| !REVIEW_WINDOW_QUERY_KEYS.contains(&key.as_str()))
    {
        return reject(400, "review_query_invalid");
    }
    let bound = |key: &str| {
        query
            .get(key)
            .ok_or_else(|| Failure::Api(400, "review_window_required".into()))?
            .parse::<i64>()
            .map_err(|_| Failure::Api(400, "review_query_invalid".into()))
    };
    let (start_ms, end_ms) = (bound("start_ms")?, bound("end_ms")?);
    if start_ms >= end_ms {
        return reject(400, "review_window_range");
    }
    if i128::from(end_ms) - i128::from(start_ms) > i128::from(MAX_REVIEW_WINDOW_MS) {
        return reject(400, "review_window_span");
    }
    Ok((start_ms, end_ms))
}
