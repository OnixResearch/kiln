use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kiln_codec::encode_and_identify;
use kiln_ci_core::domain::{Command, CommandEnvelope, Event, Outcome, State, decide, evolve};
use kiln_ci_core::forge_projection::{
    CandidateBinding, DeliveryRecord, DeliveryResult, EnqueueOutcome, Lane, LaneAdvance,
    OutboxLimits, OutboxPhase, ProjectedRevisionKind, RepositoryKey, RevisionSha, StatusOutbox,
    StatusOutboxKey, StatusVersion,
};
use kiln_types::{
    Alias, AttemptId, CONTRACT_VERSION_V1, CandidateId, CommandId, ContentId, EffectId,
    ExternalRef, Limits, PipelineRevisionId, PolicyId, ProviderProfileId, RunId,
};
use kiln_ci_core::workflow::{
    WorkflowEdge, WorkflowEffectPlan, WorkflowNode, WorkflowObservation, WorkflowSourceContext,
    WorkflowState, admit_workflow_observation, validate_workflow_plan,
};
use kiln_provider_api::{PortFailure, PortResult, WorkflowPort};
use serde::{Deserialize, Serialize};

use crate::domain;
use crate::events::VerifiedEvent;
use crate::outbox::{
    FORGE, MAX_OUTBOX_SNAPSHOT_BYTES, SqliteOutboxStore, classify_failure, update_from_status_plan,
};
use crate::profile::{AdmittedGithubConfig, GithubConfig, MAXIMUM_PROFILE_BYTES, WorkflowConfig};
use crate::replay::SqliteStore;
use crate::status::{
    Publication, StatusPlan, StatusPort, StatusState, admit_plan_for_config, plan_status,
};

pub const RUN_SCHEMA: &str = "kiln.github-run.v1";
const MAXIMUM_CI_EVENTS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Queued,
    DispatchReserved,
    Active,
    Unknown,
    Unresolved,
    Terminal,
}

impl RunPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::DispatchReserved => "dispatch_reserved",
            Self::Active => "active",
            Self::Unknown => "unknown",
            Self::Unresolved => "unresolved",
            Self::Terminal => "terminal",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationPhase {
    Ready,
    Reserved,
    Published,
    Failed,
    Unknown,
    Superseded,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusRecord {
    pub plan: StatusPlan,
    pub phase: PublicationPhase,
    pub publication: Option<Publication>,
    pub error_code: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRecord {
    pub schema: String,
    pub run_identity: ContentId,
    pub immutable_identity: ContentId,
    pub profile_identity: ContentId,
    pub plan: WorkflowEffectPlan,
    pub run_id: RunId,
    pub phase: RunPhase,
    pub workflow_polls: usize,
    pub observation: Option<WorkflowObservation>,
    pub events: Vec<Event>,
    pub statuses: Vec<StatusRecord>,
    pub error_code: Option<String>,
    #[serde(skip)]
    pub version: u64,
    #[serde(skip)]
    pub ci_state: State,
}

impl RunRecord {
    pub fn outcome(&self) -> PortResult<Outcome> {
        self.ci_state
            .runs
            .get(&self.run_id)
            .map(|run| run.outcome)
            .ok_or_else(|| {
                domain(
                    "github_run_state",
                    "github.run",
                    "GitHub run has no canonical CI state",
                )
            })
    }

    pub fn has_work(&self) -> bool {
        !matches!(self.phase, RunPhase::Terminal | RunPhase::Unresolved)
            || self.statuses.iter().any(|status| {
                matches!(
                    status.phase,
                    PublicationPhase::Ready | PublicationPhase::Reserved
                )
            })
    }

    pub fn restore_state(&mut self) -> PortResult<()> {
        if self.schema != RUN_SCHEMA
            || self.events.is_empty()
            || self.events.len() > MAXIMUM_CI_EVENTS
            || self.statuses.is_empty()
            || self.statuses.len() > MAXIMUM_CI_EVENTS
        {
            return Err(domain(
                "github_run_record",
                "github.run",
                "GitHub durable run has an invalid schema or bounded history",
            ));
        }
        validate_workflow_plan(&self.plan)?;
        let expected = immutable_identity(
            &self.run_identity,
            &self.profile_identity,
            &self.plan,
            &self.run_id,
        )?;
        if expected != self.immutable_identity {
            return Err(domain(
                "github_run_identity",
                "github.run",
                "GitHub durable run immutable material changed",
            ));
        }
        let mut state = State::default();
        for event in &self.events {
            state = evolve(&state, event)?;
        }
        self.ci_state = state;
        let outcome = self.outcome()?;
        if self.ci_state.runs.len() != 1
            || self.ci_state.attempts.len() != 1
            || !self.ci_state.attempts.contains_key(&self.plan.attempt_id)
            || (self.phase == RunPhase::Terminal) != outcome.is_terminal()
        {
            return Err(domain(
                "github_run_history",
                "github.run",
                "GitHub durable history disagrees with its run phase",
            ));
        }
        if let Some(observation) = &self.observation {
            admit_workflow_observation(&self.plan, observation)?;
        }
        Ok(())
    }
}

pub fn workflow_plan(
    config: &WorkflowConfig,
    run: &ContentId,
    pipeline: &ContentId,
    candidate: &ContentId,
    source: Option<WorkflowSourceContext>,
) -> PortResult<WorkflowEffectPlan> {
    let plan = WorkflowEffectPlan {
        effect_id: EffectId::new(format!("github-effect-{}", run.as_str()))?,
        attempt_id: AttemptId::new(format!("github-attempt-{}", run.as_str()))?,
        candidate_id: CandidateId::new(format!("github-candidate-{}", candidate.as_str()))?,
        pipeline_revision_id: PipelineRevisionId::new(format!(
            "github-pipeline-{}",
            pipeline.as_str()
        ))?,
        workflow_policy_id: PolicyId::new(config.policy_id.clone())?,
        provider_profile: ProviderProfileId::new(config.provider_profile_id.clone())?,
        idempotency_key: run.clone(),
        platform: Alias::new(config.platform.clone())?,
        source,
        nodes: config
            .nodes
            .iter()
            .map(|node| {
                Ok(WorkflowNode {
                    id: Alias::new(node.id.clone())?,
                    kind: Alias::new(node.kind.clone())?,
                    effect_class: node.effect_class.into(),
                    adapter_kind: Alias::new(node.adapter_kind.clone())?,
                    operation_identity: ContentId::from_blake3_hex(
                        node.operation_identity.clone(),
                    )?,
                })
            })
            .collect::<Result<_, kiln_types::Diagnostic>>()?,
        edges: config
            .edges
            .iter()
            .map(|edge| {
                Ok(WorkflowEdge {
                    source: Alias::new(edge.source.clone())?,
                    target: Alias::new(edge.target.clone())?,
                })
            })
            .collect::<Result<_, kiln_types::Diagnostic>>()?,
        controls: config.controls,
        bounds: config.bounds,
    };
    validate_workflow_plan(&plan)?;
    Ok(plan)
}

// r[impl kiln.github.workflow]
// r[impl kiln.github.replay]
pub fn plan_event(admitted: &AdmittedGithubConfig, event: &VerifiedEvent) -> PortResult<RunRecord> {
    let (_, identity) = encode_and_identify(
        &(
            RUN_SCHEMA,
            &admitted.pipeline_identity,
            event.candidate_identity(),
        ),
        MAXIMUM_PROFILE_BYTES,
    )
    .map_err(|_| {
        domain(
            "github_run_identity",
            "github.run",
            "GitHub run identity could not be encoded",
        )
    })?;
    let source = WorkflowSourceContext {
        provider: Alias::new("github")?,
        repository: ExternalRef::new("github", "repository", event.repository())?,
        revision: ExternalRef::new("github", "revision", event.revision())?,
    };
    let plan = workflow_plan(
        &admitted.config.workflow,
        &identity,
        &admitted.pipeline_identity,
        event.candidate_identity(),
        Some(source),
    )?;
    let run_id = RunId::new(format!("github-run-{}", identity.as_str()))?;
    let immutable_identity = immutable_identity(&identity, &admitted.identity, &plan, &run_id)?;
    let pending = plan_status(
        &admitted.config.status,
        event.revision(),
        identity.clone(),
        StatusState::Pending,
    )?;
    let mut record = RunRecord {
        schema: RUN_SCHEMA.to_string(),
        run_identity: identity,
        immutable_identity,
        profile_identity: admitted.identity.clone(),
        plan,
        run_id,
        phase: RunPhase::Queued,
        workflow_polls: 0,
        observation: None,
        events: Vec::new(),
        statuses: vec![StatusRecord {
            plan: pending,
            phase: PublicationPhase::Ready,
            publication: None,
            error_code: None,
        }],
        error_code: None,
        version: 0,
        ci_state: State::default(),
    };
    let start = Command::StartRun {
        run_id: record.run_id.clone(),
        attempt_id: record.plan.attempt_id.clone(),
        provider_profile: record.plan.provider_profile.clone(),
        effect_id: record.plan.effect_id.clone(),
    };
    apply_command(&mut record, "start", start)?;
    Ok(record)
}

fn immutable_identity(
    run: &ContentId,
    profile: &ContentId,
    plan: &WorkflowEffectPlan,
    run_id: &RunId,
) -> PortResult<ContentId> {
    encode_and_identify(
        &(RUN_SCHEMA, run, profile, plan, run_id),
        MAXIMUM_PROFILE_BYTES,
    )
    .map(|(_, identity)| identity)
    .map_err(|_| {
        domain(
            "github_run_identity",
            "github.run",
            "GitHub immutable run material exceeds its identity bound",
        )
    })
}

fn apply_command(record: &mut RunRecord, suffix: &str, command: Command) -> PortResult<()> {
    let envelope = CommandEnvelope {
        contract_version: CONTRACT_VERSION_V1,
        command_id: CommandId::new(format!("github-{suffix}-{}", record.run_identity.as_str()))?,
        expected_revision: record.ci_state.revision,
        command,
    };
    let decision = decide(&record.ci_state, &envelope, Limits::default())?;
    for event in decision.events {
        record.ci_state = evolve(&record.ci_state, &event)?;
        record.events.push(event);
    }
    Ok(())
}

#[derive(Debug)]
pub struct GithubService<W, P> {
    workflow: W,
    status: P,
    store: SqliteStore,
    config: GithubConfig,
    known_executions: BTreeSet<ContentId>,
    cursor: Option<String>,
    outbox: StatusOutbox,
    outbox_store: Option<SqliteOutboxStore>,
    run_lanes: BTreeMap<ContentId, (Lane, u64)>,
}

impl<W: WorkflowPort, P: StatusPort> GithubService<W, P> {
    pub fn new(workflow: W, status: P, store: SqliteStore, config: GithubConfig) -> Self {
        let limits = OutboxLimits::reviewed();
        let outbox_path = default_outbox_path(&config.replay_database_path);
        let (outbox, outbox_store) =
            match SqliteOutboxStore::open(&outbox_path, MAX_OUTBOX_SNAPSHOT_BYTES).and_then(
                |outbox_store| {
                    let loaded = outbox_store.load(limits)?;
                    Ok((loaded, outbox_store))
                },
            ) {
                Ok((loaded, outbox_store)) => (loaded, Some(outbox_store)),
                Err(_) => (
                    StatusOutbox::new(limits).unwrap_or_else(|_| unreachable!()),
                    None,
                ),
            };
        let run_lanes = seed_run_lanes(&outbox);
        Self {
            workflow,
            status,
            store,
            config,
            known_executions: BTreeSet::new(),
            cursor: None,
            outbox,
            outbox_store,
            run_lanes,
        }
    }

    /// Attach a dedicated durable [`SqliteOutboxStore`] and [`OutboxLimits`].
    ///
    /// # Errors
    /// Rejects invalid limits or corrupt/foreign outbox snapshots.
    pub fn with_outbox(
        mut self,
        outbox_store: SqliteOutboxStore,
        limits: OutboxLimits,
    ) -> PortResult<Self> {
        let outbox = outbox_store.load(limits)?;
        self.run_lanes = seed_run_lanes(&outbox);
        self.outbox = outbox;
        self.outbox_store = Some(outbox_store);
        Ok(self)
    }

    /// Re-apply reviewed or custom [`OutboxLimits`] to the service outbox.
    ///
    /// # Errors
    /// Rejects invalid limits or snapshots exceeding the new limits.
    pub fn with_outbox_limits(mut self, limits: OutboxLimits) -> PortResult<Self> {
        let outbox = if let Some(store) = &self.outbox_store {
            store.load(limits)?
        } else {
            StatusOutbox::restore(self.outbox.snapshot(), limits).map_err(|error| {
                domain(
                    error.code(),
                    "forge_projection",
                    "GitHub outbox limits were rejected",
                )
            })?
        };
        self.run_lanes = seed_run_lanes(&outbox);
        self.outbox = outbox;
        Ok(self)
    }

    /// Read-only view of the durable rate-limited status outbox.
    #[must_use]
    pub const fn outbox(&self) -> &StatusOutbox {
        &self.outbox
    }

    /// Bind a run explicitly to a projection lane and monotonic generation.
    pub fn bind_run_lane(&mut self, run_identity: ContentId, lane: Lane, generation: u64) {
        self.run_lanes.insert(run_identity, (lane, generation));
    }

    /// Advance a projection lane (for example on a force-pushed head), dropping
    /// any undelivered older-generation entries in that lane.
    ///
    /// # Errors
    /// Rejects malformed repository configuration or outbox persistence errors.
    pub fn advance_lane(
        &mut self,
        lane: Lane,
        revision: &RevisionSha,
        generation: u64,
    ) -> PortResult<LaneAdvance> {
        let repository =
            RepositoryKey::from_parts(&self.config.status.owner, &self.config.status.repository)
                .map_err(|error| {
                    domain(
                        error.code(),
                        "forge_projection",
                        "GitHub status repository binding is invalid",
                    )
                })?;
        let outcome = self
            .outbox
            .advance_lane(FORGE, &repository, lane, revision, generation);
        self.persist_outbox()?;
        Ok(outcome)
    }

    pub fn tick(&mut self) -> PortResult<bool> {
        self.tick_at(wall_clock_ms())
    }

    /// Run one bounded service step using an explicit millisecond clock.
    pub fn tick_at(&mut self, now_ms: u64) -> PortResult<bool> {
        let Some(mut record) = self.store.next_work(self.cursor.as_deref())? else {
            return Ok(false);
        };
        self.cursor = Some(record.run_identity.as_str().to_string());
        if !matches!(record.phase, RunPhase::Terminal | RunPhase::Unresolved) {
            self.advance_workflow(&mut record)?;
        }
        self.advance_status(&mut record, now_ms)?;
        Ok(true)
    }

    pub fn reconcile_run(&mut self, run: &ContentId) -> PortResult<RunRecord> {
        self.reconcile_run_at(run, wall_clock_ms())
    }

    /// Reconcile a single durable run using an explicit millisecond clock.
    pub fn reconcile_run_at(&mut self, run: &ContentId, now_ms: u64) -> PortResult<RunRecord> {
        let mut record = self.store.load(run)?.ok_or_else(|| {
            domain(
                "github_run_missing",
                "github.run",
                "GitHub run does not exist",
            )
        })?;
        if record.phase == RunPhase::Unresolved {
            record.phase = RunPhase::Unknown;
            record.workflow_polls = 0;
            self.store.save(&mut record)?;
        }
        if !matches!(record.phase, RunPhase::Queued | RunPhase::Terminal) {
            self.advance_workflow(&mut record)?;
        }
        self.advance_status(&mut record, now_ms)?;
        Ok(record)
    }

    fn persist_outbox(&mut self) -> PortResult<()> {
        if let Some(store) = self.outbox_store.as_mut() {
            store.save(&self.outbox)?;
        }
        Ok(())
    }

    fn resolve_run_lane(
        &mut self,
        record: &RunRecord,
        plan: &StatusPlan,
    ) -> PortResult<(Lane, u64)> {
        if let Some(bound) = self.run_lanes.get(&record.run_identity) {
            return Ok(*bound);
        }
        let repository =
            RepositoryKey::from_parts(&plan.owner, &plan.repository).map_err(|error| {
                domain(
                    error.code(),
                    "forge_projection",
                    "GitHub status repository binding is invalid",
                )
            })?;
        let revision = RevisionSha::parse(&plan.revision).map_err(|error| {
            domain(
                error.code(),
                "forge_projection",
                "GitHub status revision is invalid",
            )
        })?;
        let lane = Lane::DefaultBranch;
        let generation = match self.outbox.lane_head(FORGE, &repository, lane) {
            Some((head_rev, head_gen)) if head_rev == &revision => head_gen,
            Some((_, head_gen)) => head_gen.saturating_add(1),
            None => 1,
        };
        self.run_lanes
            .insert(record.run_identity.clone(), (lane, generation));
        Ok((lane, generation))
    }

    // r[impl kiln.github.workflow]
    fn advance_workflow(&mut self, record: &mut RunRecord) -> PortResult<()> {
        if record.phase == RunPhase::Queued {
            if self.store.active_count()? >= self.config.maximum_active_runs {
                return Ok(());
            }
            record.phase = RunPhase::DispatchReserved;
            self.store.save(record)?;
            let result = self.workflow.dispatch(&record.plan);
            return self.accept_result(record, result);
        }
        if record.workflow_polls >= self.config.maximum_workflow_polls {
            mark_unknown(record)?;
            record.phase = RunPhase::Unresolved;
            record.error_code = Some("github_observation_budget".to_string());
            append_status(record, &self.config, StatusState::Error)?;
            return self.store.save(record);
        }
        record.workflow_polls += 1;
        let result = if !self.known_executions.contains(&record.run_identity) {
            match self.workflow.recover_dispatch(&record.plan) {
                Ok(recovered) => {
                    if let Err(error) = admit_workflow_observation(&record.plan, &recovered) {
                        return self.reject_observation(record, error.into());
                    }
                    if record
                        .observation
                        .as_ref()
                        .is_some_and(|previous| previous.execution != recovered.execution)
                    {
                        return self.reject_observation(
                            record,
                            domain(
                                "github_recovery_execution",
                                "github.workflow",
                                "Recovered execution differs from the durable execution",
                            ),
                        );
                    }
                    self.known_executions.insert(record.run_identity.clone());
                    // Recovery reconstructs acceptance; it is not a newer lifecycle observation.
                    self.workflow.observe(&record.plan.effect_id)
                }
                Err(error) => Err(error),
            }
        } else if record.phase == RunPhase::Unknown {
            self.workflow.reconcile(&record.plan.effect_id)
        } else {
            self.workflow.observe(&record.plan.effect_id)
        };
        self.accept_result(record, result)
    }

    fn accept_result(
        &mut self,
        record: &mut RunRecord,
        result: PortResult<WorkflowObservation>,
    ) -> PortResult<()> {
        match result {
            Ok(observation) => {
                let outcome = match admit_workflow_observation(&record.plan, &observation) {
                    Ok(outcome) => outcome,
                    Err(error) => return self.reject_observation(record, error.into()),
                };
                if record.observation.as_ref().is_some_and(|previous| {
                    previous.execution != observation.execution
                        || observation.sequence < previous.sequence
                        || (observation.sequence == previous.sequence && previous != &observation)
                }) {
                    return self.reject_observation(
                        record,
                        domain(
                            "github_stale_observation",
                            "github.workflow",
                            "Workflow observation is stale or conflicts with durable evidence",
                        ),
                    );
                }
                self.known_executions.insert(record.run_identity.clone());
                if observation.state.is_terminal() {
                    complete(record, outcome, Some(observation.execution.clone()))?;
                    record.phase = RunPhase::Terminal;
                    let state = if outcome == Outcome::Success {
                        StatusState::Success
                    } else if outcome == Outcome::DomainFailure {
                        StatusState::Failure
                    } else {
                        StatusState::Error
                    };
                    append_status(record, &self.config, state)?;
                } else if observation.state == WorkflowState::Unknown {
                    mark_unknown(record)?;
                    record.phase = RunPhase::Unknown;
                } else {
                    record.phase = RunPhase::Active;
                }
                record.observation = Some(observation);
                record.error_code = None;
            }
            Err(error) => {
                // Dispatch may include recovery internally; no PortFailure proves non-acceptance.
                mark_unknown(record)?;
                record.phase = RunPhase::Unknown;
                record.error_code = Some(error_code(&error).to_string());
            }
        }
        self.store.save(record)
    }

    fn reject_observation(&mut self, record: &mut RunRecord, error: PortFailure) -> PortResult<()> {
        mark_unknown(record)?;
        record.phase = RunPhase::Unknown;
        record.error_code = Some(error_code(&error).to_string());
        self.store.save(record)?;
        Err(error)
    }

    // r[impl kiln.github.status]
    // r[impl kiln.ci.forge.outbox]
    fn advance_status(&mut self, record: &mut RunRecord, now_ms: u64) -> PortResult<()> {
        // An ambiguous prior POST stays Reserved until read-only reconciliation
        // resolves it; never hide or re-POST an unresolved write.
        if let Some(index) = record
            .statuses
            .iter()
            .position(|status| status.phase == PublicationPhase::Reserved)
        {
            return self.reconcile_reserved_status(record, index, now_ms);
        }

        let ready_indices: Vec<usize> = record
            .statuses
            .iter()
            .enumerate()
            .filter_map(|(index, status)| {
                (status.phase == PublicationPhase::Ready).then_some(index)
            })
            .collect();
        if ready_indices.is_empty() {
            return Ok(());
        }

        let first_index = *ready_indices.first().ok_or_else(status_missing)?;
        let first_plan = record
            .statuses
            .get(first_index)
            .ok_or_else(status_missing)?
            .plan
            .clone();
        let (lane, generation) = self.resolve_run_lane(record, &first_plan)?;
        let mut mutated = false;
        let mut tracked: Vec<(usize, StatusOutboxKey, StatusVersion)> = Vec::new();

        for index in ready_indices {
            let plan = record
                .statuses
                .get(index)
                .ok_or_else(status_missing)?
                .plan
                .clone();
            // Fail closed before anything is queued or written: the shadow
            // context is published only under an admitted isolation policy.
            admit_plan_for_config(&self.config.status, &plan)?;
            let sequence = u64::try_from(index.saturating_add(1)).unwrap_or(u64::MAX);
            let binding = binding_for_plan(&plan, lane, generation)?;
            let update = update_from_status_plan(&binding, &plan, sequence)?;
            let key = update.key.clone();
            let version = update.version;
            match self.outbox.enqueue(update) {
                EnqueueOutcome::Accepted => {
                    tracked.push((index, key, version));
                }
                EnqueueOutcome::Coalesced { .. } => {
                    for prior in record.statuses.iter_mut().take(index) {
                        if prior.phase == PublicationPhase::Ready
                            && prior.plan.context == plan.context
                        {
                            prior.phase = PublicationPhase::Superseded;
                            prior.error_code = None;
                            mutated = true;
                        }
                    }
                    tracked.push((index, key, version));
                }
                EnqueueOutcome::Duplicate => {
                    if let Some(entry) = self.outbox.entry(&key) {
                        match entry.phase {
                            OutboxPhase::Ready => tracked.push((index, key, version)),
                            OutboxPhase::Delivered => {
                                let status =
                                    record.statuses.get_mut(index).ok_or_else(status_missing)?;
                                status.phase = PublicationPhase::Published;
                                status.error_code = None;
                                mutated = true;
                            }
                            OutboxPhase::Abandoned => {
                                let status =
                                    record.statuses.get_mut(index).ok_or_else(status_missing)?;
                                status.phase = PublicationPhase::Failed;
                                mutated = true;
                            }
                        }
                    }
                }
                EnqueueOutcome::Stale | EnqueueOutcome::Superseded => {
                    let status = record.statuses.get_mut(index).ok_or_else(status_missing)?;
                    status.phase = PublicationPhase::Superseded;
                    status.error_code = Some("github_status_superseded".to_string());
                    mutated = true;
                }
                EnqueueOutcome::Full => {
                    let status = record.statuses.get_mut(index).ok_or_else(status_missing)?;
                    status.error_code = Some("github_outbox_full".to_string());
                    mutated = true;
                }
            }
        }
        self.persist_outbox()?;

        let next_due = tracked.into_iter().find(|(index, key, version)| {
            record
                .statuses
                .get(*index)
                .is_some_and(|status| status.phase == PublicationPhase::Ready)
                && self.outbox.rate_limited_until(FORGE, now_ms).is_none()
                && self.outbox.entry(key).is_some_and(|entry| {
                    entry.phase == OutboxPhase::Ready
                        && entry.update.version == *version
                        && entry.next_attempt_at_ms <= now_ms
                })
        });

        let Some((index, key, version)) = next_due else {
            if mutated {
                self.store.save(record)?;
            }
            return Ok(());
        };

        record
            .statuses
            .get_mut(index)
            .ok_or_else(status_missing)?
            .phase = PublicationPhase::Reserved;
        self.store.save(record)?;

        let plan = &record.statuses.get(index).ok_or_else(status_missing)?.plan;
        let result = self.status.publish(plan);
        let status = record.statuses.get_mut(index).ok_or_else(status_missing)?;
        match result {
            Ok(publication) => {
                if publication.request_identity != crate::status::request_identity(&status.plan)? {
                    status.phase = PublicationPhase::Unknown;
                    status.error_code = Some("github_status_linkage".to_string());
                    let _record =
                        self.outbox
                            .record_delivery(&key, version, DeliveryResult::Refused, now_ms);
                } else {
                    status.phase = PublicationPhase::Published;
                    status.publication = Some(publication);
                    status.error_code = None;
                    let _record = self.outbox.record_delivery(
                        &key,
                        version,
                        DeliveryResult::Delivered,
                        now_ms,
                    );
                }
            }
            Err(error) => {
                if matches!(error, PortFailure::Unknown(_)) {
                    status.phase = PublicationPhase::Reserved;
                    status.error_code = Some(error_code(&error).to_string());
                } else {
                    let classified = classify_failure(&error);
                    let recorded = self
                        .outbox
                        .record_delivery(&key, version, classified, now_ms);
                    status.phase = match recorded {
                        DeliveryRecord::Retrying { .. } => PublicationPhase::Ready,
                        DeliveryRecord::Abandoned => PublicationPhase::Failed,
                        DeliveryRecord::Superseded | DeliveryRecord::Unknown => {
                            PublicationPhase::Superseded
                        }
                        DeliveryRecord::Delivered => PublicationPhase::Published,
                    };
                    status.error_code = Some(error_code(&error).to_string());
                }
            }
        }
        self.persist_outbox()?;
        self.store.save(record)
    }

    fn reconcile_reserved_status(
        &mut self,
        record: &mut RunRecord,
        index: usize,
        now_ms: u64,
    ) -> PortResult<()> {
        let plan = record
            .statuses
            .get(index)
            .ok_or_else(status_missing)?
            .plan
            .clone();
        let (lane, generation) = self.resolve_run_lane(record, &plan)?;
        let sequence = u64::try_from(index.saturating_add(1)).unwrap_or(u64::MAX);
        let binding = binding_for_plan(&plan, lane, generation)?;
        let update = update_from_status_plan(&binding, &plan, sequence)?;
        let key = update.key.clone();
        let version = update.version;
        let result = self.status.reconcile(&plan);
        let status = record.statuses.get_mut(index).ok_or_else(status_missing)?;
        match result {
            Ok(Some(publication)) => {
                if publication.request_identity != crate::status::request_identity(&status.plan)? {
                    status.phase = PublicationPhase::Unknown;
                    status.error_code = Some("github_status_linkage".to_string());
                } else {
                    status.phase = PublicationPhase::Published;
                    status.publication = Some(publication);
                    status.error_code = None;
                    let _record = self.outbox.record_delivery(
                        &key,
                        version,
                        DeliveryResult::Delivered,
                        now_ms,
                    );
                }
            }
            Ok(None) => {
                status.phase = PublicationPhase::Unknown;
            }
            Err(error) => {
                status.phase = PublicationPhase::Unknown;
                status.error_code = Some(error_code(&error).to_string());
            }
        }
        self.persist_outbox()?;
        self.store.save(record)
    }
}

fn default_outbox_path(replay_path: &Path) -> PathBuf {
    let mut name = replay_path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_else(|| OsString::from("github.sqlite"));
    name.push(".outbox");
    replay_path.with_file_name(name)
}

fn seed_run_lanes(outbox: &StatusOutbox) -> BTreeMap<ContentId, (Lane, u64)> {
    let mut lanes = BTreeMap::new();
    for entry in outbox.entries() {
        if let Ok(run_id) = ContentId::from_blake3_hex(entry.update.external_id.clone()) {
            lanes.insert(run_id, (entry.update.lane, entry.update.version.generation));
        }
    }
    lanes
}

fn binding_for_plan(
    plan: &StatusPlan,
    lane: Lane,
    generation: u64,
) -> PortResult<CandidateBinding> {
    let repository = RepositoryKey::from_parts(&plan.owner, &plan.repository).map_err(|error| {
        domain(
            error.code(),
            "forge_projection",
            "GitHub status repository binding is invalid",
        )
    })?;
    let revision = RevisionSha::parse(&plan.revision).map_err(|error| {
        domain(
            error.code(),
            "forge_projection",
            "GitHub status revision is invalid",
        )
    })?;
    let kind = match lane {
        Lane::PullRequest(number) => ProjectedRevisionKind::PullRequestHead { number },
        Lane::MergeTrain => ProjectedRevisionKind::MergeTrainSynthesized {
            train_generation: generation,
        },
        Lane::DefaultBranch => ProjectedRevisionKind::DefaultBranch,
    };
    Ok(CandidateBinding {
        forge: FORGE,
        repository,
        revision,
        candidate_id: plan.run_identity.as_str().to_owned(),
        kind,
        lane,
        generation,
    })
}

fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn status_missing() -> PortFailure {
    domain(
        "github_status_missing",
        "github.status",
        "GitHub status intent disappeared",
    )
}

fn append_status(
    record: &mut RunRecord,
    config: &GithubConfig,
    state: StatusState,
) -> PortResult<()> {
    if record
        .statuses
        .last()
        .is_some_and(|status| status.plan.state == state)
    {
        return Ok(());
    }
    let source = record.plan.source.as_ref().ok_or_else(|| {
        domain(
            "github_source_missing",
            "github.run",
            "GitHub workflow has no exact source binding",
        )
    })?;
    let plan = plan_status(
        &config.status,
        source.revision.native_id.as_str(),
        record.run_identity.clone(),
        state,
    )?;
    record.statuses.push(StatusRecord {
        plan,
        phase: PublicationPhase::Ready,
        publication: None,
        error_code: None,
    });
    Ok(())
}

fn mark_unknown(record: &mut RunRecord) -> PortResult<()> {
    if record.outcome()? != Outcome::Unknown {
        let command = Command::RecordUnknown {
            attempt_id: record.plan.attempt_id.clone(),
            external_reference: record
                .observation
                .as_ref()
                .map(|observation| observation.execution.clone()),
        };
        apply_command(record, "unknown", command)?;
    }
    Ok(())
}

fn complete(
    record: &mut RunRecord,
    outcome: Outcome,
    reference: Option<ExternalRef>,
) -> PortResult<()> {
    let command = if record.outcome()? == Outcome::Unknown {
        Command::ReconcileAttempt {
            attempt_id: record.plan.attempt_id.clone(),
            outcome,
            external_reference: reference,
        }
    } else {
        Command::CompleteAttempt {
            attempt_id: record.plan.attempt_id.clone(),
            outcome,
            external_reference: reference,
            products: Vec::new(),
            metrics: Vec::new(),
        }
    };
    apply_command(record, "complete", command)
}

pub(crate) fn error_code(error: &PortFailure) -> &str {
    match error {
        PortFailure::Domain(error) => &error.code,
        PortFailure::Infrastructure(error)
        | PortFailure::Retryable(error)
        | PortFailure::TimedOut(error)
        | PortFailure::Cancelled(error)
        | PortFailure::Unknown(error) => &error.code,
    }
}
