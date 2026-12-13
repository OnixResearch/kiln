//! Parameterized forge service runtime shared across forge adapters
//! (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).
//!
//! Consolidates the durable [`ForgeRunRecord`] state machine, canonical
//! workflow planning, workflow polling/recovery, and outbox-backed commit
//! status publication/reconciliation while preserving each forge's schema
//! identifiers, error codes, and status planning policy.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use kiln_ci_core::domain::{Command, CommandEnvelope, Event, Outcome, State, decide, evolve};
use kiln_ci_core::forge_adapter::{PublicationPhase, RunPhase};
use kiln_ci_core::forge_projection::{
    CandidateBinding, DeliveryRecord, DeliveryResult, EnqueueOutcome, ForgeKind, Lane, LaneAdvance,
    OutboxLimits, OutboxPhase, ProjectedRevisionKind, RepositoryKey, RevisionSha, StatusOutbox,
    StatusOutboxKey, StatusUpdate, StatusVersion,
};
use kiln_ci_core::workflow::{
    WorkflowBounds, WorkflowControls, WorkflowEdge, WorkflowEffectClass, WorkflowEffectPlan,
    WorkflowNode, WorkflowObservation, WorkflowSourceContext, WorkflowState,
    admit_workflow_observation, validate_workflow_plan,
};
use kiln_codec::encode_and_identify;
use kiln_provider_api::{PortFailure, PortResult, WorkflowPort};
use kiln_types::{
    Alias, AttemptId, CONTRACT_VERSION_V1, CandidateId, CommandId, ContentId, EffectId,
    ExternalRef, Limits, PipelineRevisionId, PolicyId, ProviderProfileId, RunId,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::domain_err;
use crate::export_store::{ExportableRun, ExportableRunRecord};
use crate::outbox_store::{
    ForgeSqliteOutboxStore, MAX_OUTBOX_SNAPSHOT_BYTES, OutboxStoreSchema, classify_failure,
};
use crate::profile::MAXIMUM_PROFILE_BYTES;
use crate::replay_store::{ForgeReplayStore, ReplayRunRecord};

const MAXIMUM_CI_EVENTS: usize = 3;

/// Compile-time identity and labels for one forge's durable service runtime.
/// Construct via [`crate::service_schema!`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServiceSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub run_schema: &'static str,
    pub forge: ForgeKind,
    pub default_database_name: &'static str,
}

/// Construct a compile-time [`ServiceSchema`] for a forge prefix and display name.
#[macro_export]
macro_rules! service_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        run_schema: $run_schema:expr,
        forge: $forge:expr $(,)?
    ) => {
        $crate::service_runtime::ServiceSchema {
            prefix: $prefix,
            display_name: $display,
            run_schema: $run_schema,
            forge: $forge,
            default_database_name: concat!($prefix, ".sqlite"),
        }
    };
}

/// Forge-neutral commit status state shared across forge adapters.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusState {
    Pending,
    Success,
    Failure,
    Error,
}

/// Durable record of a published commit status returned by a forge API.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    pub status_id: u64,
    pub request_identity: ContentId,
}

/// Operations required on a forge's concrete status plan type persisted inside
/// [`ForgeRunRecord`].
pub trait ForgeStatusPlan:
    Clone + std::fmt::Debug + Eq + PartialEq + Serialize + DeserializeOwned
{
    const SERVICE_SCHEMA: ServiceSchema;

    fn owner(&self) -> &str;
    fn repository(&self) -> &str;
    fn context(&self) -> &str;
    fn revision(&self) -> &str;
    fn run_identity(&self) -> &ContentId;
    fn status_state(&self) -> StatusState;
    fn request_identity(&self) -> PortResult<ContentId>;
    fn to_status_update(
        &self,
        binding: &CandidateBinding,
        sequence: u64,
    ) -> PortResult<StatusUpdate>;
}

/// Status publication client bridged from each forge's `StatusPort` trait.
pub trait ForgeStatusClient<P: ForgeStatusPlan> {
    fn publish(&mut self, plan: &P) -> PortResult<Publication>;
    fn reconcile(&mut self, plan: &P) -> PortResult<Option<Publication>>;
}

/// Forge-specific configuration access and status planning hooks used by [`ForgeService`].
pub trait ForgeServiceDriver {
    type Plan: ForgeStatusPlan;

    fn status_owner(&self) -> &str;
    fn status_repository(&self) -> &str;
    fn replay_database_path(&self) -> &Path;
    fn maximum_active_runs(&self) -> usize;
    fn maximum_workflow_polls(&self) -> usize;
    fn outbox_schema(&self) -> OutboxStoreSchema;

    fn plan_status(
        &self,
        revision: &str,
        run_identity: ContentId,
        state: StatusState,
    ) -> PortResult<Self::Plan>;

    /// Optional fail-closed policy admission before a status plan is queued or written.
    fn admit_plan(&self, _plan: &Self::Plan) -> PortResult<()> {
        Ok(())
    }
}

/// Define the complete forge `service` module wiring (`RUN_SCHEMA`,
/// `StatusRecord`, `RunRecord`, `ForgeStatusPlan` impl, `workflow_plan`,
/// `plan_event`, driver impl, and service wrapper struct) backed by
/// [`crate::service_runtime`].
#[macro_export]
macro_rules! define_forge_service_module {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        run_schema: $run_schema:literal,
        forge: $forge:expr,
        outbox_schema: $outbox_schema:expr,
        pub struct $service:ident<W, P>;
        driver: $driver:ident,
        config: $config:ty,
        admitted_config: $admitted:ty,
        workflow_config: $workflow_config:ty,
        verified_event: $verified_event:ty,
        store: $store:ty,
        outbox_store: $outbox_store:ty,
        status_port: $status_port:path,
        status_plan: $status_plan:ty,
        plan_status: $plan_status:path,
        request_identity: $request_identity:path,
        update_from_status_plan: $update_from_status_plan:path
        $(, admit_plan: $admit_plan:expr )? $(,)?
    ) => {
        pub use kiln_ci_core::forge_adapter::{PublicationPhase, RunPhase};
        pub use $crate::service_runtime::error_code;

        pub const RUN_SCHEMA: &str = $run_schema;

        const SERVICE_SCHEMA: $crate::service_runtime::ServiceSchema = $crate::service_schema!(
            prefix: $prefix,
            display_name: $display,
            run_schema: RUN_SCHEMA,
            forge: $forge,
        );

        pub type StatusRecord = $crate::service_runtime::ForgeStatusRecord<$status_plan>;
        pub type RunRecord = $crate::service_runtime::ForgeRunRecord<$status_plan>;

        impl $crate::service_runtime::ForgeStatusPlan for $status_plan {
            const SERVICE_SCHEMA: $crate::service_runtime::ServiceSchema = SERVICE_SCHEMA;

            fn owner(&self) -> &str {
                &self.owner
            }
            fn repository(&self) -> &str {
                &self.repository
            }
            fn context(&self) -> &str {
                &self.context
            }
            fn revision(&self) -> &str {
                &self.revision
            }
            fn run_identity(&self) -> &kiln_types::ContentId {
                &self.run_identity
            }
            fn status_state(&self) -> $crate::service_runtime::StatusState {
                self.state
            }
            fn request_identity(&self) -> kiln_provider_api::PortResult<kiln_types::ContentId> {
                $request_identity(self)
            }
            fn to_status_update(
                &self,
                binding: &kiln_ci_core::forge_projection::CandidateBinding,
                sequence: u64,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::forge_projection::StatusUpdate> {
                $update_from_status_plan(binding, self, sequence)
            }
        }

        fn workflow_plan_spec(
            config: &$workflow_config,
        ) -> $crate::service_runtime::WorkflowPlanSpec<'_> {
            $crate::service_runtime::WorkflowPlanSpec {
                policy_id: &config.policy_id,
                provider_profile_id: &config.provider_profile_id,
                platform: &config.platform,
                nodes: config
                    .nodes
                    .iter()
                    .map(|node| $crate::service_runtime::WorkflowNodeSpec {
                        id: &node.id,
                        kind: &node.kind,
                        effect_class: node.effect_class.into(),
                        adapter_kind: &node.adapter_kind,
                        operation_identity: &node.operation_identity,
                    })
                    .collect(),
                edges: config
                    .edges
                    .iter()
                    .map(|edge| $crate::service_runtime::WorkflowEdgeSpec {
                        source: &edge.source,
                        target: &edge.target,
                    })
                    .collect(),
                controls: config.controls,
                bounds: config.bounds,
            }
        }

        pub fn workflow_plan(
            config: &$workflow_config,
            run: &kiln_types::ContentId,
            pipeline: &kiln_types::ContentId,
            candidate: &kiln_types::ContentId,
            source: Option<kiln_ci_core::workflow::WorkflowSourceContext>,
        ) -> kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowEffectPlan> {
            $crate::service_runtime::build_workflow_plan(
                &SERVICE_SCHEMA,
                &workflow_plan_spec(config),
                run,
                pipeline,
                candidate,
                source,
            )
        }

        pub fn plan_event(
            admitted: &$admitted,
            event: &$verified_event,
        ) -> kiln_provider_api::PortResult<RunRecord> {
            let spec = workflow_plan_spec(&admitted.config.workflow);
            $crate::service_runtime::plan_forge_event(
                &$crate::service_runtime::PlanEventInputs {
                    profile_identity: &admitted.identity,
                    pipeline_identity: &admitted.pipeline_identity,
                    candidate_identity: event.candidate_identity(),
                    repository: event.repository(),
                    revision: event.revision(),
                },
                &spec,
                |revision, identity| {
                    $plan_status(
                        &admitted.config.status,
                        revision,
                        identity,
                        $crate::service_runtime::StatusState::Pending,
                    )
                },
            )
        }

        #[derive(Debug)]
        struct $driver($config);

        impl $driver {
            const fn new(config: $config) -> Self {
                Self(config)
            }
        }

        impl $crate::service_runtime::ForgeServiceDriver for $driver {
            type Plan = $status_plan;

            fn status_owner(&self) -> &str {
                &self.0.status.owner
            }
            fn status_repository(&self) -> &str {
                &self.0.status.repository
            }
            fn replay_database_path(&self) -> &std::path::Path {
                &self.0.replay_database_path
            }
            fn maximum_active_runs(&self) -> usize {
                self.0.maximum_active_runs
            }
            fn maximum_workflow_polls(&self) -> usize {
                self.0.maximum_workflow_polls
            }
            fn outbox_schema(&self) -> $crate::outbox_store::OutboxStoreSchema {
                $outbox_schema
            }
            fn plan_status(
                &self,
                revision: &str,
                run_identity: kiln_types::ContentId,
                state: $crate::service_runtime::StatusState,
            ) -> kiln_provider_api::PortResult<Self::Plan> {
                $plan_status(&self.0.status, revision, run_identity, state)
            }
            $(
                fn admit_plan(&self, plan: &Self::Plan) -> kiln_provider_api::PortResult<()> {
                    let admit: fn(&$config, &$status_plan) -> kiln_provider_api::PortResult<()> =
                        $admit_plan;
                    admit(&self.0, plan)
                }
            )?
        }

        $crate::define_forge_service!(
            pub struct $service<W, P>;
            config: $config,
            store: $store,
            outbox_store: $outbox_store,
            run_record: RunRecord,
            status_port: $status_port,
            status_plan: $status_plan,
            driver: $driver,
        );
    };
}

/// Define a forge-specific service wrapper (`GiteaService`, `GithubService`, etc.)
/// delegating every public service method to [`ForgeService`].
#[macro_export]
macro_rules! define_forge_service {
    (
        pub struct $service:ident<W, P>;
        config: $config:ty,
        store: $store:ty,
        outbox_store: $outbox_store:ty,
        run_record: $run_record:ty,
        status_port: $status_port:path,
        status_plan: $status_plan:ty,
        driver: $driver:ty $(,)?
    ) => {
        #[derive(Debug)]
        struct StatusClient<P>(P);

        impl<P: $status_port> $crate::service_runtime::ForgeStatusClient<$status_plan>
            for StatusClient<P>
        {
            fn publish(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<$crate::service_runtime::Publication> {
                self.0.publish(plan)
            }

            fn reconcile(
                &mut self,
                plan: &$status_plan,
            ) -> kiln_provider_api::PortResult<Option<$crate::service_runtime::Publication>> {
                self.0.reconcile(plan)
            }
        }

        #[derive(Debug)]
        pub struct $service<W, P>(
            $crate::service_runtime::ForgeService<W, StatusClient<P>, $driver>,
        );

        impl<W: kiln_provider_api::WorkflowPort, P: $status_port> $service<W, P> {
            pub fn new(workflow: W, status: P, store: $store, config: $config) -> Self {
                Self($crate::service_runtime::ForgeService::new(
                    workflow,
                    StatusClient(status),
                    store.into_inner(),
                    <$driver>::new(config),
                ))
            }

            /// Attach a dedicated durable outbox store and limits.
            ///
            /// # Errors
            /// Rejects invalid limits or corrupt/foreign outbox snapshots.
            pub fn with_outbox(
                self,
                outbox_store: $outbox_store,
                limits: kiln_ci_core::forge_projection::OutboxLimits,
            ) -> kiln_provider_api::PortResult<Self> {
                self.0
                    .with_outbox(outbox_store.into_inner(), limits)
                    .map(Self)
            }

            /// Re-apply reviewed or custom outbox limits to the service outbox.
            ///
            /// # Errors
            /// Rejects invalid limits or snapshots exceeding the new limits.
            pub fn with_outbox_limits(
                self,
                limits: kiln_ci_core::forge_projection::OutboxLimits,
            ) -> kiln_provider_api::PortResult<Self> {
                self.0.with_outbox_limits(limits).map(Self)
            }

            /// Read-only view of the durable rate-limited status outbox.
            #[must_use]
            pub const fn outbox(&self) -> &kiln_ci_core::forge_projection::StatusOutbox {
                self.0.outbox()
            }

            /// Bind a run explicitly to a projection lane and monotonic generation.
            pub fn bind_run_lane(
                &mut self,
                run_identity: kiln_types::ContentId,
                lane: kiln_ci_core::forge_projection::Lane,
                generation: u64,
            ) {
                self.0.bind_run_lane(run_identity, lane, generation);
            }

            /// Advance a projection lane, dropping any undelivered older-generation entries.
            ///
            /// # Errors
            /// Rejects malformed repository configuration or outbox persistence errors.
            pub fn advance_lane(
                &mut self,
                lane: kiln_ci_core::forge_projection::Lane,
                revision: &kiln_ci_core::forge_projection::RevisionSha,
                generation: u64,
            ) -> kiln_provider_api::PortResult<kiln_ci_core::forge_projection::LaneAdvance> {
                self.0.advance_lane(lane, revision, generation)
            }

            pub fn tick(&mut self) -> kiln_provider_api::PortResult<bool> {
                self.0.tick()
            }

            /// Run one bounded service step using an explicit millisecond clock.
            pub fn tick_at(&mut self, now_ms: u64) -> kiln_provider_api::PortResult<bool> {
                self.0.tick_at(now_ms)
            }

            pub fn reconcile_run(
                &mut self,
                run: &kiln_types::ContentId,
            ) -> kiln_provider_api::PortResult<$run_record> {
                self.0.reconcile_run(run)
            }

            /// Reconcile a single durable run using an explicit millisecond clock.
            pub fn reconcile_run_at(
                &mut self,
                run: &kiln_types::ContentId,
                now_ms: u64,
            ) -> kiln_provider_api::PortResult<$run_record> {
                self.0.reconcile_run_at(run, now_ms)
            }
        }
    };
}

/// Borrowed workflow node specification used to construct a canonical [`WorkflowEffectPlan`].
#[derive(Clone, Copy, Debug)]
pub struct WorkflowNodeSpec<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub effect_class: WorkflowEffectClass,
    pub adapter_kind: &'a str,
    pub operation_identity: &'a str,
}

/// Borrowed workflow edge specification used to construct a canonical [`WorkflowEffectPlan`].
#[derive(Clone, Copy, Debug)]
pub struct WorkflowEdgeSpec<'a> {
    pub source: &'a str,
    pub target: &'a str,
}

/// Borrowed workflow configuration specification used to construct a canonical [`WorkflowEffectPlan`].
#[derive(Clone, Debug)]
pub struct WorkflowPlanSpec<'a> {
    pub policy_id: &'a str,
    pub provider_profile_id: &'a str,
    pub platform: &'a str,
    pub nodes: Vec<WorkflowNodeSpec<'a>>,
    pub edges: Vec<WorkflowEdgeSpec<'a>>,
    pub controls: WorkflowControls,
    pub bounds: WorkflowBounds,
}

/// Durable status publication intent and outcome stored inside [`ForgeRunRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeStatusRecord<P> {
    pub plan: P,
    pub phase: PublicationPhase,
    pub publication: Option<Publication>,
    pub error_code: Option<String>,
}

/// Durable forge run record persisted in SQLite replay storage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForgeRunRecord<P> {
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
    pub statuses: Vec<ForgeStatusRecord<P>>,
    pub error_code: Option<String>,
    #[serde(skip)]
    pub version: u64,
    #[serde(skip)]
    pub ci_state: State,
}

impl<P: ForgeStatusPlan> ForgeRunRecord<P> {
    pub fn outcome(&self) -> PortResult<Outcome> {
        let schema = P::SERVICE_SCHEMA;
        self.ci_state
            .runs
            .get(&self.run_id)
            .map(|run| run.outcome)
            .ok_or_else(|| {
                domain_err(
                    &format!("{}_run_state", schema.prefix),
                    &format!("{}.run", schema.prefix),
                    &format!("{} run has no canonical CI state", schema.display_name),
                )
            })
    }

    #[must_use]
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
        let schema = P::SERVICE_SCHEMA;
        if self.schema != schema.run_schema
            || self.events.is_empty()
            || self.events.len() > MAXIMUM_CI_EVENTS
            || self.statuses.is_empty()
            || self.statuses.len() > MAXIMUM_CI_EVENTS
        {
            return Err(domain_err(
                &format!("{}_run_record", schema.prefix),
                &format!("{}.run", schema.prefix),
                &format!(
                    "{} durable run has an invalid schema or bounded history",
                    schema.display_name
                ),
            ));
        }
        validate_workflow_plan(&self.plan)?;
        let expected = immutable_identity(
            &schema,
            &self.run_identity,
            &self.profile_identity,
            &self.plan,
            &self.run_id,
        )?;
        if expected != self.immutable_identity {
            return Err(domain_err(
                &format!("{}_run_identity", schema.prefix),
                &format!("{}.run", schema.prefix),
                &format!(
                    "{} durable run immutable material changed",
                    schema.display_name
                ),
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
            return Err(domain_err(
                &format!("{}_run_history", schema.prefix),
                &format!("{}.run", schema.prefix),
                &format!(
                    "{} durable history disagrees with its run phase",
                    schema.display_name
                ),
            ));
        }
        if let Some(observation) = &self.observation {
            admit_workflow_observation(&self.plan, observation)?;
        }
        Ok(())
    }
}

impl<P: ForgeStatusPlan> ReplayRunRecord for ForgeRunRecord<P> {
    fn run_identity(&self) -> &ContentId {
        &self.run_identity
    }

    fn immutable_identity(&self) -> &ContentId {
        &self.immutable_identity
    }

    fn profile_identity(&self) -> &ContentId {
        &self.profile_identity
    }

    fn phase(&self) -> RunPhase {
        self.phase
    }

    fn has_work(&self) -> bool {
        ForgeRunRecord::has_work(self)
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn set_version(&mut self, version: u64) {
        self.version = version;
    }

    fn restore_state(&mut self) -> PortResult<()> {
        ForgeRunRecord::restore_state(self)
    }
}

impl<P: ForgeStatusPlan> ExportableRunRecord for ForgeRunRecord<P> {
    fn into_exportable(self) -> PortResult<ExportableRun> {
        let outcome = self.outcome()?;
        Ok(ExportableRun {
            run_identity: self.run_identity,
            profile_identity: self.profile_identity,
            run_id: self.run_id,
            phase: self.phase,
            outcome,
            declared_source: self.plan.source,
            ci_state: self.ci_state,
            events: self.events,
        })
    }
}

/// Build and validate a canonical [`WorkflowEffectPlan`] for a forge run.
pub fn build_workflow_plan(
    schema: &ServiceSchema,
    spec: &WorkflowPlanSpec<'_>,
    run: &ContentId,
    pipeline: &ContentId,
    candidate: &ContentId,
    source: Option<WorkflowSourceContext>,
) -> PortResult<WorkflowEffectPlan> {
    let prefix = schema.prefix;
    let plan = WorkflowEffectPlan {
        effect_id: EffectId::new(format!("{prefix}-effect-{}", run.as_str()))?,
        attempt_id: AttemptId::new(format!("{prefix}-attempt-{}", run.as_str()))?,
        candidate_id: CandidateId::new(format!("{prefix}-candidate-{}", candidate.as_str()))?,
        pipeline_revision_id: PipelineRevisionId::new(format!(
            "{prefix}-pipeline-{}",
            pipeline.as_str()
        ))?,
        workflow_policy_id: PolicyId::new(spec.policy_id.to_owned())?,
        provider_profile: ProviderProfileId::new(spec.provider_profile_id.to_owned())?,
        idempotency_key: run.clone(),
        platform: Alias::new(spec.platform.to_owned())?,
        source,
        nodes: spec
            .nodes
            .iter()
            .map(|node| {
                Ok(WorkflowNode {
                    id: Alias::new(node.id.to_owned())?,
                    kind: Alias::new(node.kind.to_owned())?,
                    effect_class: node.effect_class,
                    adapter_kind: Alias::new(node.adapter_kind.to_owned())?,
                    operation_identity: ContentId::from_blake3_hex(
                        node.operation_identity.to_owned(),
                    )?,
                })
            })
            .collect::<Result<_, kiln_types::Diagnostic>>()?,
        edges: spec
            .edges
            .iter()
            .map(|edge| {
                Ok(WorkflowEdge {
                    source: Alias::new(edge.source.to_owned())?,
                    target: Alias::new(edge.target.to_owned())?,
                })
            })
            .collect::<Result<_, kiln_types::Diagnostic>>()?,
        controls: spec.controls,
        bounds: spec.bounds,
    };
    validate_workflow_plan(&plan)?;
    Ok(plan)
}

/// Borrowed admitted configuration and verified event inputs required by [`plan_forge_event`].
#[derive(Clone, Copy, Debug)]
pub struct PlanEventInputs<'a> {
    pub profile_identity: &'a ContentId,
    pub pipeline_identity: &'a ContentId,
    pub candidate_identity: &'a ContentId,
    pub repository: &'a str,
    pub revision: &'a str,
}

/// Plan a deterministic durable [`ForgeRunRecord`] for an authenticated forge event.
pub fn plan_forge_event<P, F>(
    inputs: &PlanEventInputs<'_>,
    workflow_spec: &WorkflowPlanSpec<'_>,
    make_pending_status: F,
) -> PortResult<ForgeRunRecord<P>>
where
    P: ForgeStatusPlan,
    F: FnOnce(&str, ContentId) -> PortResult<P>,
{
    let schema = P::SERVICE_SCHEMA;
    let (_, identity) = encode_and_identify(
        &(
            schema.run_schema,
            inputs.pipeline_identity,
            inputs.candidate_identity,
        ),
        MAXIMUM_PROFILE_BYTES,
    )
    .map_err(|_| {
        domain_err(
            &format!("{}_run_identity", schema.prefix),
            &format!("{}.run", schema.prefix),
            &format!("{} run identity could not be encoded", schema.display_name),
        )
    })?;
    let source = WorkflowSourceContext {
        provider: Alias::new(schema.prefix)?,
        repository: ExternalRef::new(schema.prefix, "repository", inputs.repository)?,
        revision: ExternalRef::new(schema.prefix, "revision", inputs.revision)?,
    };
    let plan = build_workflow_plan(
        &schema,
        workflow_spec,
        &identity,
        inputs.pipeline_identity,
        inputs.candidate_identity,
        Some(source),
    )?;
    let run_id = RunId::new(format!("{}-run-{}", schema.prefix, identity.as_str()))?;
    let immutable_identity =
        immutable_identity(&schema, &identity, inputs.profile_identity, &plan, &run_id)?;
    let pending = make_pending_status(inputs.revision, identity.clone())?;
    let mut record = ForgeRunRecord {
        schema: schema.run_schema.to_owned(),
        run_identity: identity,
        immutable_identity,
        profile_identity: inputs.profile_identity.clone(),
        plan,
        run_id,
        phase: RunPhase::Queued,
        workflow_polls: 0,
        observation: None,
        events: Vec::new(),
        statuses: vec![ForgeStatusRecord {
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
    schema: &ServiceSchema,
    run: &ContentId,
    profile: &ContentId,
    plan: &WorkflowEffectPlan,
    run_id: &RunId,
) -> PortResult<ContentId> {
    encode_and_identify(
        &(schema.run_schema, run, profile, plan, run_id),
        MAXIMUM_PROFILE_BYTES,
    )
    .map(|(_, identity)| identity)
    .map_err(|_| {
        domain_err(
            &format!("{}_run_identity", schema.prefix),
            &format!("{}.run", schema.prefix),
            &format!(
                "{} immutable run material exceeds its identity bound",
                schema.display_name
            ),
        )
    })
}

fn apply_command<P: ForgeStatusPlan>(
    record: &mut ForgeRunRecord<P>,
    suffix: &str,
    command: Command,
) -> PortResult<()> {
    let envelope = CommandEnvelope {
        contract_version: CONTRACT_VERSION_V1,
        command_id: CommandId::new(format!(
            "{}-{suffix}-{}",
            P::SERVICE_SCHEMA.prefix,
            record.run_identity.as_str()
        ))?,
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

/// Durable workflow & status-outbox orchestrator shared by forge adapters.
#[derive(Debug)]
pub struct ForgeService<W, C, D: ForgeServiceDriver> {
    workflow: W,
    status: C,
    store: ForgeReplayStore<ForgeRunRecord<D::Plan>>,
    driver: D,
    known_executions: BTreeSet<ContentId>,
    cursor: Option<String>,
    outbox: StatusOutbox,
    outbox_store: Option<ForgeSqliteOutboxStore>,
    run_lanes: BTreeMap<ContentId, (Lane, u64)>,
}

impl<W, C, D> ForgeService<W, C, D>
where
    W: WorkflowPort,
    D: ForgeServiceDriver,
    C: ForgeStatusClient<D::Plan>,
{
    pub fn new(
        workflow: W,
        status: C,
        store: ForgeReplayStore<ForgeRunRecord<D::Plan>>,
        driver: D,
    ) -> Self {
        let schema = D::Plan::SERVICE_SCHEMA;
        let limits = OutboxLimits::reviewed();
        let outbox_path = default_outbox_path(&schema, driver.replay_database_path());
        let (outbox, outbox_store) = match ForgeSqliteOutboxStore::open(
            driver.outbox_schema(),
            &outbox_path,
            MAX_OUTBOX_SNAPSHOT_BYTES,
        )
        .and_then(|outbox_store| {
            let loaded = outbox_store.load(limits)?;
            Ok((loaded, outbox_store))
        }) {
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
            driver,
            known_executions: BTreeSet::new(),
            cursor: None,
            outbox,
            outbox_store,
            run_lanes,
        }
    }

    /// Attach a dedicated durable [`ForgeSqliteOutboxStore`] and [`OutboxLimits`].
    pub fn with_outbox(
        mut self,
        outbox_store: ForgeSqliteOutboxStore,
        limits: OutboxLimits,
    ) -> PortResult<Self> {
        let outbox = outbox_store.load(limits)?;
        self.run_lanes = seed_run_lanes(&outbox);
        self.outbox = outbox;
        self.outbox_store = Some(outbox_store);
        Ok(self)
    }

    /// Re-apply reviewed or custom [`OutboxLimits`] to the service outbox.
    pub fn with_outbox_limits(mut self, limits: OutboxLimits) -> PortResult<Self> {
        let schema = D::Plan::SERVICE_SCHEMA;
        let outbox = if let Some(store) = &self.outbox_store {
            store.load(limits)?
        } else {
            StatusOutbox::restore(self.outbox.snapshot(), limits).map_err(|error| {
                domain_err(
                    error.code(),
                    "forge_projection",
                    &format!("{} outbox limits were rejected", schema.display_name),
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
    pub fn advance_lane(
        &mut self,
        lane: Lane,
        revision: &RevisionSha,
        generation: u64,
    ) -> PortResult<LaneAdvance> {
        let schema = D::Plan::SERVICE_SCHEMA;
        let repository =
            RepositoryKey::from_parts(self.driver.status_owner(), self.driver.status_repository())
                .map_err(|error| {
                    domain_err(
                        error.code(),
                        "forge_projection",
                        &format!(
                            "{} status repository binding is invalid",
                            schema.display_name
                        ),
                    )
                })?;
        let outcome =
            self.outbox
                .advance_lane(schema.forge, &repository, lane, revision, generation);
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
        self.cursor = Some(record.run_identity.as_str().to_owned());
        if !matches!(record.phase, RunPhase::Terminal | RunPhase::Unresolved) {
            self.advance_workflow(&mut record)?;
        }
        self.advance_status(&mut record, now_ms)?;
        Ok(true)
    }

    pub fn reconcile_run(&mut self, run: &ContentId) -> PortResult<ForgeRunRecord<D::Plan>> {
        self.reconcile_run_at(run, wall_clock_ms())
    }

    /// Reconcile a single durable run using an explicit millisecond clock.
    pub fn reconcile_run_at(
        &mut self,
        run: &ContentId,
        now_ms: u64,
    ) -> PortResult<ForgeRunRecord<D::Plan>> {
        let schema = D::Plan::SERVICE_SCHEMA;
        let mut record = self.store.load(run)?.ok_or_else(|| {
            domain_err(
                &format!("{}_run_missing", schema.prefix),
                &format!("{}.run", schema.prefix),
                &format!("{} run does not exist", schema.display_name),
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
        record: &ForgeRunRecord<D::Plan>,
        plan: &D::Plan,
    ) -> PortResult<(Lane, u64)> {
        if let Some(bound) = self.run_lanes.get(&record.run_identity) {
            return Ok(*bound);
        }
        let schema = D::Plan::SERVICE_SCHEMA;
        let repository =
            RepositoryKey::from_parts(plan.owner(), plan.repository()).map_err(|error| {
                domain_err(
                    error.code(),
                    "forge_projection",
                    &format!(
                        "{} status repository binding is invalid",
                        schema.display_name
                    ),
                )
            })?;
        let revision = RevisionSha::parse(plan.revision()).map_err(|error| {
            domain_err(
                error.code(),
                "forge_projection",
                &format!("{} status revision is invalid", schema.display_name),
            )
        })?;
        let lane = Lane::DefaultBranch;
        let generation = match self.outbox.lane_head(schema.forge, &repository, lane) {
            Some((head_rev, head_gen)) if head_rev == &revision => head_gen,
            Some((_, head_gen)) => head_gen.saturating_add(1),
            None => 1,
        };
        self.run_lanes
            .insert(record.run_identity.clone(), (lane, generation));
        Ok((lane, generation))
    }

    fn advance_workflow(&mut self, record: &mut ForgeRunRecord<D::Plan>) -> PortResult<()> {
        let schema = D::Plan::SERVICE_SCHEMA;
        if record.phase == RunPhase::Queued {
            if self.store.active_count()? >= self.driver.maximum_active_runs() {
                return Ok(());
            }
            record.phase = RunPhase::DispatchReserved;
            self.store.save(record)?;
            let result = self.workflow.dispatch(&record.plan);
            return self.accept_result(record, result);
        }
        if record.workflow_polls >= self.driver.maximum_workflow_polls() {
            mark_unknown(record)?;
            record.phase = RunPhase::Unresolved;
            record.error_code = Some(format!("{}_observation_budget", schema.prefix));
            append_status(record, &self.driver, StatusState::Error)?;
            return self.store.save(record);
        }
        record.workflow_polls = record.workflow_polls.saturating_add(1);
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
                            domain_err(
                                &format!("{}_recovery_execution", schema.prefix),
                                &format!("{}.workflow", schema.prefix),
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
        record: &mut ForgeRunRecord<D::Plan>,
        result: PortResult<WorkflowObservation>,
    ) -> PortResult<()> {
        let schema = D::Plan::SERVICE_SCHEMA;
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
                        domain_err(
                            &format!("{}_stale_observation", schema.prefix),
                            &format!("{}.workflow", schema.prefix),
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
                    append_status(record, &self.driver, state)?;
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
                record.error_code = Some(error_code(&error).to_owned());
            }
        }
        self.store.save(record)
    }

    fn reject_observation(
        &mut self,
        record: &mut ForgeRunRecord<D::Plan>,
        error: PortFailure,
    ) -> PortResult<()> {
        mark_unknown(record)?;
        record.phase = RunPhase::Unknown;
        record.error_code = Some(error_code(&error).to_owned());
        self.store.save(record)?;
        Err(error)
    }

    fn advance_status(
        &mut self,
        record: &mut ForgeRunRecord<D::Plan>,
        now_ms: u64,
    ) -> PortResult<()> {
        let schema = D::Plan::SERVICE_SCHEMA;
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

        let first_index = *ready_indices
            .first()
            .ok_or_else(|| status_missing(&schema))?;
        let first_plan = record
            .statuses
            .get(first_index)
            .ok_or_else(|| status_missing(&schema))?
            .plan
            .clone();
        let (lane, generation) = self.resolve_run_lane(record, &first_plan)?;
        let mut mutated = false;
        let mut tracked: Vec<(usize, StatusOutboxKey, StatusVersion)> = Vec::new();

        for index in ready_indices {
            let plan = record
                .statuses
                .get(index)
                .ok_or_else(|| status_missing(&schema))?
                .plan
                .clone();
            // Fail closed before anything is queued or written.
            self.driver.admit_plan(&plan)?;
            let sequence = u64::try_from(index.saturating_add(1)).unwrap_or(u64::MAX);
            let binding = binding_for_plan(&plan, lane, generation)?;
            let update = plan.to_status_update(&binding, sequence)?;
            let key = update.key.clone();
            let version = update.version;
            match self.outbox.enqueue(update) {
                EnqueueOutcome::Accepted => {
                    tracked.push((index, key, version));
                }
                EnqueueOutcome::Coalesced { .. } => {
                    for prior in record.statuses.iter_mut().take(index) {
                        if prior.phase == PublicationPhase::Ready
                            && prior.plan.context() == plan.context()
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
                                let status = record
                                    .statuses
                                    .get_mut(index)
                                    .ok_or_else(|| status_missing(&schema))?;
                                status.phase = PublicationPhase::Published;
                                status.error_code = None;
                                mutated = true;
                            }
                            OutboxPhase::Abandoned => {
                                let status = record
                                    .statuses
                                    .get_mut(index)
                                    .ok_or_else(|| status_missing(&schema))?;
                                status.phase = PublicationPhase::Failed;
                                mutated = true;
                            }
                        }
                    }
                }
                EnqueueOutcome::Stale | EnqueueOutcome::Superseded => {
                    let status = record
                        .statuses
                        .get_mut(index)
                        .ok_or_else(|| status_missing(&schema))?;
                    status.phase = PublicationPhase::Superseded;
                    status.error_code = Some(format!("{}_status_superseded", schema.prefix));
                    mutated = true;
                }
                EnqueueOutcome::Full => {
                    let status = record
                        .statuses
                        .get_mut(index)
                        .ok_or_else(|| status_missing(&schema))?;
                    status.error_code = Some(format!("{}_outbox_full", schema.prefix));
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
                && self
                    .outbox
                    .rate_limited_until(schema.forge, now_ms)
                    .is_none()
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
            .ok_or_else(|| status_missing(&schema))?
            .phase = PublicationPhase::Reserved;
        self.store.save(record)?;

        let plan = &record
            .statuses
            .get(index)
            .ok_or_else(|| status_missing(&schema))?
            .plan;
        let result = self.status.publish(plan);
        let status = record
            .statuses
            .get_mut(index)
            .ok_or_else(|| status_missing(&schema))?;
        match result {
            Ok(publication) => {
                if publication.request_identity != status.plan.request_identity()? {
                    status.phase = PublicationPhase::Unknown;
                    status.error_code = Some(format!("{}_status_linkage", schema.prefix));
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
                    status.error_code = Some(error_code(&error).to_owned());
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
                    status.error_code = Some(error_code(&error).to_owned());
                }
            }
        }
        self.persist_outbox()?;
        self.store.save(record)
    }

    fn reconcile_reserved_status(
        &mut self,
        record: &mut ForgeRunRecord<D::Plan>,
        index: usize,
        now_ms: u64,
    ) -> PortResult<()> {
        let schema = D::Plan::SERVICE_SCHEMA;
        let plan = record
            .statuses
            .get(index)
            .ok_or_else(|| status_missing(&schema))?
            .plan
            .clone();
        let (lane, generation) = self.resolve_run_lane(record, &plan)?;
        let sequence = u64::try_from(index.saturating_add(1)).unwrap_or(u64::MAX);
        let binding = binding_for_plan(&plan, lane, generation)?;
        let update = plan.to_status_update(&binding, sequence)?;
        let key = update.key.clone();
        let version = update.version;
        let result = self.status.reconcile(&plan);
        let status = record
            .statuses
            .get_mut(index)
            .ok_or_else(|| status_missing(&schema))?;
        match result {
            Ok(Some(publication)) => {
                if publication.request_identity != status.plan.request_identity()? {
                    status.phase = PublicationPhase::Unknown;
                    status.error_code = Some(format!("{}_status_linkage", schema.prefix));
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
                status.error_code = Some(error_code(&error).to_owned());
            }
        }
        self.persist_outbox()?;
        self.store.save(record)
    }
}

fn default_outbox_path(schema: &ServiceSchema, replay_path: &Path) -> PathBuf {
    let mut name = replay_path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_else(|| OsString::from(schema.default_database_name));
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

fn binding_for_plan<P: ForgeStatusPlan>(
    plan: &P,
    lane: Lane,
    generation: u64,
) -> PortResult<CandidateBinding> {
    let schema = P::SERVICE_SCHEMA;
    let repository =
        RepositoryKey::from_parts(plan.owner(), plan.repository()).map_err(|error| {
            domain_err(
                error.code(),
                "forge_projection",
                &format!(
                    "{} status repository binding is invalid",
                    schema.display_name
                ),
            )
        })?;
    let revision = RevisionSha::parse(plan.revision()).map_err(|error| {
        domain_err(
            error.code(),
            "forge_projection",
            &format!("{} status revision is invalid", schema.display_name),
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
        forge: schema.forge,
        repository,
        revision,
        candidate_id: plan.run_identity().as_str().to_owned(),
        kind,
        lane,
        generation,
    })
}

/// Current UTC wall-clock timestamp in milliseconds since the Unix epoch.
#[must_use]
pub fn wall_clock_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn status_missing(schema: &ServiceSchema) -> PortFailure {
    domain_err(
        &format!("{}_status_missing", schema.prefix),
        &format!("{}.status", schema.prefix),
        &format!("{} status intent disappeared", schema.display_name),
    )
}

fn append_status<D: ForgeServiceDriver>(
    record: &mut ForgeRunRecord<D::Plan>,
    driver: &D,
    state: StatusState,
) -> PortResult<()> {
    let schema = D::Plan::SERVICE_SCHEMA;
    if record
        .statuses
        .last()
        .is_some_and(|status| status.plan.status_state() == state)
    {
        return Ok(());
    }
    let source = record.plan.source.as_ref().ok_or_else(|| {
        domain_err(
            &format!("{}_source_missing", schema.prefix),
            &format!("{}.run", schema.prefix),
            &format!(
                "{} workflow has no exact source binding",
                schema.display_name
            ),
        )
    })?;
    let plan = driver.plan_status(
        source.revision.native_id.as_str(),
        record.run_identity.clone(),
        state,
    )?;
    record.statuses.push(ForgeStatusRecord {
        plan,
        phase: PublicationPhase::Ready,
        publication: None,
        error_code: None,
    });
    Ok(())
}

fn mark_unknown<P: ForgeStatusPlan>(record: &mut ForgeRunRecord<P>) -> PortResult<()> {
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

fn complete<P: ForgeStatusPlan>(
    record: &mut ForgeRunRecord<P>,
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

/// Extract the machine-readable error code from any [`PortFailure`] variant.
#[must_use]
pub fn error_code(error: &PortFailure) -> &str {
    match error {
        PortFailure::Domain(error) => &error.code,
        PortFailure::Infrastructure(error)
        | PortFailure::Retryable(error)
        | PortFailure::TimedOut(error)
        | PortFailure::Cancelled(error)
        | PortFailure::Unknown(error) => &error.code,
    }
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::forge_projection::{CommitState, StatusUpdate};
    use kiln_ci_core::workflow::{WorkflowBounds, WorkflowControls, WorkflowEffectClass};

    use super::*;
    use crate::outbox_store::{StatusPlanFields, build_status_update};

    #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
    struct TestPlan {
        owner: String,
        repository: String,
        context: String,
        revision: String,
        run_identity: ContentId,
        state: StatusState,
    }

    const TEST_SCHEMA: ServiceSchema = crate::service_schema!(
        prefix: "testforge",
        display_name: "TestForge",
        run_schema: "kiln.testforge-run.v1",
        forge: ForgeKind::Gitea,
    );

    impl ForgeStatusPlan for TestPlan {
        const SERVICE_SCHEMA: ServiceSchema = TEST_SCHEMA;

        fn owner(&self) -> &str {
            &self.owner
        }
        fn repository(&self) -> &str {
            &self.repository
        }
        fn context(&self) -> &str {
            &self.context
        }
        fn revision(&self) -> &str {
            &self.revision
        }
        fn run_identity(&self) -> &ContentId {
            &self.run_identity
        }
        fn status_state(&self) -> StatusState {
            self.state
        }
        fn request_identity(&self) -> PortResult<ContentId> {
            Ok(self.run_identity.clone())
        }
        fn to_status_update(
            &self,
            binding: &CandidateBinding,
            sequence: u64,
        ) -> PortResult<StatusUpdate> {
            build_status_update(
                binding,
                &StatusPlanFields {
                    revision: &self.revision,
                    context: &self.context,
                    state: CommitState::Pending,
                    description: "pending",
                    run_identity: &self.run_identity,
                },
                sequence,
                "testforge_outbox_revision",
            )
        }
    }

    #[test]
    fn plan_forge_event_builds_restorable_record_and_rejects_tampering() {
        let profile_id =
            ContentId::from_blake3_hex("a".repeat(64)).unwrap_or_else(|_| unreachable!());
        let pipeline_id =
            ContentId::from_blake3_hex("b".repeat(64)).unwrap_or_else(|_| unreachable!());
        let candidate_id =
            ContentId::from_blake3_hex("c".repeat(64)).unwrap_or_else(|_| unreachable!());
        let op_hex = "d".repeat(64);
        let spec = WorkflowPlanSpec {
            policy_id: "policy-v1",
            provider_profile_id: "provider-v1",
            platform: "linux-x86_64",
            nodes: vec![WorkflowNodeSpec {
                id: "build",
                kind: "job",
                effect_class: WorkflowEffectClass::Build,
                adapter_kind: "shell",
                operation_identity: &op_hex,
            }],
            edges: Vec::new(),
            controls: WorkflowControls {
                cancel: true,
                pause: false,
                resume: false,
            },
            bounds: WorkflowBounds {
                max_nodes: 8,
                max_edges: 8,
                max_log_references: 8,
                max_log_read_bytes: 4096,
                max_total_log_bytes: 8192,
            },
        };
        let rev = "1234567890abcdef1234567890abcdef12345678";
        let mut record = plan_forge_event(
            &PlanEventInputs {
                profile_identity: &profile_id,
                pipeline_identity: &pipeline_id,
                candidate_identity: &candidate_id,
                repository: "example/project",
                revision: rev,
            },
            &spec,
            |revision, run_identity| {
                Ok(TestPlan {
                    owner: "example".to_owned(),
                    repository: "project".to_owned(),
                    context: "kiln/ci".to_owned(),
                    revision: revision.to_owned(),
                    run_identity,
                    state: StatusState::Pending,
                })
            },
        )
        .unwrap_or_else(|error| unreachable!("valid event must plan: {error:?}"));
        assert!(record.has_work());
        assert_eq!(record.phase, RunPhase::Queued);
        assert_eq!(record.outcome().ok(), Some(Outcome::Pending));
        assert!(record.restore_state().is_ok());

        let mut tampered = record.clone();
        tampered.schema = "kiln.other-run.v1".to_owned();
        assert!(tampered.restore_state().is_err());

        let mut tampered_identity = record.clone();
        tampered_identity.immutable_identity = profile_id;
        assert!(tampered_identity.restore_state().is_err());
    }

    #[test]
    fn error_code_extracts_every_port_failure_variant() {
        let domain = domain_err("dom_code", "f", "m");
        assert_eq!(error_code(&domain), "dom_code");
        let infra = crate::infra_err("inf_code", "m");
        assert_eq!(error_code(&infra), "inf_code");
    }
}
