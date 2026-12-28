//! Forward-only SQLite schema migration planning and checksum/freshness
//! verification backed by `schema-identity-core` and `schema-migration-core`.
//!
//! Models Kiln's forward-only migration from legacy single-blob
//! `implementation_state` `"fleet"` rows (`kiln.fleet-state.blob.v1`) to
//! normalized WAL tables (`kiln.fleet-state.normalized.v2`), refusing
//! downgrades and catalog/checksum drift fail-closed.

// r[impl kiln.eco.core.schema_identity]
// r[impl kiln.eco.core.schema_identity.migration]

use schema_identity_core::{
    AdmissionLimits, IdentityMode, MemberLimit, NodeId, NodeLimit, NominalScope, Openness,
    ScalarKind, SchemaDescriptor, SchemaId, SchemaNode, SchemaNodeKind,
    TextLimit as SchemaTextLimit, TypeLineageId, admit_schema,
};
use schema_migration_core::{
    CatalogEntryKey, CatalogSnapshot, CostFacts, CostOrder, CostValues, DataSubjectId, Direction,
    FreshnessDecision, FreshnessInput, FreshnessObservation, ImplementationCohortId,
    MigrationArtifactId, MigrationBinding, MigrationEntry, MigrationMetadata,
    MigrationMetadataInput, MigrationProfileId, ObservationSet, PlanningLimitValues,
    PlanningLimits, PlanningOutcome, PlanningPolicy, PlanningPolicyInput, PlanningRequest,
    PolicyProfileId, ReversibilityClass, SchemaRoute, TextLimit, TiePolicy, check_freshness,
    plan_migration,
};

const TEXT_LIMIT_BYTES: u16 = 128;

/// Admitted exact BLAKE3 schema identities for Kiln's SQLite fleet ledger evolution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KilnLedgerSchemaLineage {
    pub lineage: TypeLineageId,
    pub legacy_blob_v1: SchemaId,
    pub normalized_wal_v2: SchemaId,
    pub cohort: ImplementationCohortId,
}

/// Admit the canonical Kiln SQLite schema lineage (`blob.v1` -> `normalized.v2`)
/// via `schema-identity-core`.
///
/// # Errors
/// Returns a diagnostic if schema identity admission fails.
pub fn admit_kiln_ledger_schema_lineage() -> Result<KilnLedgerSchemaLineage, String> {
    let schema_limit = SchemaTextLimit::new(TEXT_LIMIT_BYTES).map_err(|err| format!("{err:?}"))?;
    let migration_limit = TextLimit::new(TEXT_LIMIT_BYTES).map_err(|err| format!("{err:?}"))?;
    let nominal = NominalScope::new("kiln.implementer", "fleet-ledger-schema", schema_limit)
        .map_err(|err| format!("{err:?}"))?;
    let lineage = nominal.lineage_id().map_err(|err| format!("{err:?}"))?;

    let legacy_blob_v1 = admit_scalar_schema(lineage, ScalarKind::Bytes)?;
    let normalized_wal_v2 = admit_scalar_schema(lineage, ScalarKind::Text)?;
    let cohort = ImplementationCohortId::new("kiln-normalized-wal-v2", migration_limit)
        .map_err(|err| format!("{err:?}"))?;

    Ok(KilnLedgerSchemaLineage {
        lineage,
        legacy_blob_v1,
        normalized_wal_v2,
        cohort,
    })
}

fn admit_scalar_schema(lineage: TypeLineageId, scalar: ScalarKind) -> Result<SchemaId, String> {
    let root = NodeId::new(1);
    let descriptor = SchemaDescriptor::new(
        IdentityMode::Nominal { lineage },
        Openness::Closed,
        root,
        vec![SchemaNode::new(root, SchemaNodeKind::Scalar(scalar))],
        None,
    );
    let limits = AdmissionLimits::new(
        NodeLimit::new(8).map_err(|err| format!("{err:?}"))?,
        MemberLimit::new(8).map_err(|err| format!("{err:?}"))?,
    );
    Ok(admit_schema(descriptor, limits)
        .map_err(|err| format!("{err:?}"))?
        .schema_id())
}

/// Build the immutable forward-only SQLite migration catalog for `lineage`.
///
/// # Errors
/// Returns a diagnostic if catalog entry construction fails.
pub fn build_forward_only_catalog(
    lineage: &KilnLedgerSchemaLineage,
    artifact_checksum_label: &str,
) -> Result<CatalogSnapshot, String> {
    let schema_limit = SchemaTextLimit::new(TEXT_LIMIT_BYTES).map_err(|err| format!("{err:?}"))?;
    let migration_limit = TextLimit::new(TEXT_LIMIT_BYTES).map_err(|err| format!("{err:?}"))?;
    let reference = schema_migration_core::MigrationReference::new(
        lineage.legacy_blob_v1,
        lineage.normalized_wal_v2,
        MigrationArtifactId::new(artifact_checksum_label, schema_limit)
            .map_err(|err| format!("{err:?}"))?,
        PolicyProfileId::new("kiln-forward-only-wal", schema_limit)
            .map_err(|err| format!("{err:?}"))?,
    );
    let metadata = MigrationMetadata::new(MigrationMetadataInput {
        direction: Direction::Forward,
        implementation_cohort: lineage.cohort.clone(),
        profile: MigrationProfileId::new("strict-forward-only", migration_limit)
            .map_err(|err| format!("{err:?}"))?,
        preconditions: Vec::new(),
        reversibility: ReversibilityClass::Irreversible,
        cost: CostFacts::new(CostValues { risk: 1, effort: 2 }),
    })
    .map_err(|err| format!("{err:?}"))?;
    let entry = MigrationEntry::new(
        CatalogEntryKey::new("kiln-blob-v1-to-normalized-v2", migration_limit)
            .map_err(|err| format!("{err:?}"))?,
        MigrationBinding::new(lineage.lineage, reference),
        metadata,
    );
    Ok(CatalogSnapshot::new(vec![entry]))
}

/// Plan a bounded forward-only migration from `source` to `target` using
/// `schema-migration-core::plan_migration`.
///
/// # Errors
/// Returns a diagnostic if planning limits, policy, or request construction fail.
pub fn plan_kiln_ledger_migration(
    lineage: &KilnLedgerSchemaLineage,
    catalog: &CatalogSnapshot,
    subject_label: &str,
    source: SchemaId,
    target: SchemaId,
) -> Result<PlanningOutcome, String> {
    let limit = TextLimit::new(TEXT_LIMIT_BYTES).map_err(|err| format!("{err:?}"))?;
    let limits = PlanningLimits::new(PlanningLimitValues {
        maximum_entries: 16,
        maximum_outgoing_edges: 8,
        maximum_path_steps: 4,
        maximum_candidate_paths: 4,
        maximum_search_states: 64,
        maximum_preconditions: 8,
        maximum_diagnostics: 8,
    })
    .map_err(|err| format!("{err:?}"))?;
    let policy = PlanningPolicy::new(PlanningPolicyInput {
        allows_forward: true,
        allows_reverse: false,
        implementation_cohorts: vec![lineage.cohort.clone()],
        required_preconditions: Vec::new(),
        maximum_steps: 4,
        cost_order: CostOrder::RiskThenEffortThenSteps,
        tie_policy: TiePolicy::DenyAmbiguous,
    })
    .map_err(|err| format!("{err:?}"))?;
    let route = SchemaRoute::new(lineage.lineage, source, target);
    let subject = DataSubjectId::new(subject_label, limit).map_err(|err| format!("{err:?}"))?;
    let request = PlanningRequest::new(subject, route, ObservationSet::new(Vec::new()));
    Ok(plan_migration(catalog, &request, &policy, limits))
}

/// Verify freshness of a selected migration plan against the currently observed
/// catalog and active schema identity before executing SQLite DDL.
#[must_use]
pub fn verify_migration_plan_freshness(
    plan: &schema_migration_core::MigrationPlan,
    observed_catalog: &CatalogSnapshot,
    observed_source_schema: SchemaId,
) -> FreshnessDecision {
    let limits = PlanningLimits::new(PlanningLimitValues {
        maximum_entries: 16,
        maximum_outgoing_edges: 8,
        maximum_path_steps: 4,
        maximum_candidate_paths: 4,
        maximum_search_states: 64,
        maximum_preconditions: 8,
        maximum_diagnostics: 8,
    });
    let Ok(limits) = limits else {
        return FreshnessDecision::Stale {
            reason: schema_migration_core::StaleReason::Catalog,
        };
    };
    let Ok(admitted) = schema_migration_core::admit_catalog(observed_catalog, limits) else {
        return FreshnessDecision::Stale {
            reason: schema_migration_core::StaleReason::Catalog,
        };
    };
    let observation = FreshnessObservation::new(FreshnessInput {
        source_data: plan.source_data().clone(),
        source_schema: observed_source_schema,
        target_schema: plan.target_schema(),
        catalog_id: admitted.id(),
        policy_id: plan.policy_id(),
        limits_id: plan.limits_id(),
        observations_id: plan.observations_id(),
        implementations_id: plan.implementations_id(),
    });
    check_freshness(plan, &observation)
}

/// Verify direct workspace wiring of `replay-ledger-core`, `revocation-view-core`,
/// `transactional-reconciliation-core`, and `component-lifecycle-core` in
/// `kiln-implementer`.
#[must_use]
pub fn direct_core_engines_available() -> bool {
    let _ = component_lifecycle_core::LifecyclePhase::Active;
    let _ = replay_ledger_core::ReplayStateClass::Committed;
    let _ = revocation_view_core::GateStatus::Open;
    let _ = transactional_reconciliation_core::ReservationObservation::Missing;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // r[verify kiln.eco.core.schema_identity.migration]
    #[test]
    fn forward_migration_selects_plan_and_refuses_downgrade_and_checksum_drift()
    -> Result<(), String> {
        assert!(direct_core_engines_available());
        let lineage = admit_kiln_ledger_schema_lineage()?;
        assert_ne!(lineage.legacy_blob_v1, lineage.normalized_wal_v2);

        let catalog = build_forward_only_catalog(&lineage, "kiln-wal-migration-b3-v2")?;
        let forward = plan_kiln_ledger_migration(
            &lineage,
            &catalog,
            "fleet-ledger-main",
            lineage.legacy_blob_v1,
            lineage.normalized_wal_v2,
        )?;
        let PlanningOutcome::Selected(plan) = forward else {
            return Err(format!("expected forward Selected plan, got {forward:?}"));
        };
        assert_eq!(plan.steps().len(), 1);
        assert!(matches!(
            verify_migration_plan_freshness(&plan, &catalog, lineage.legacy_blob_v1),
            FreshnessDecision::Eligible { .. }
        ));

        // Negative: reverse downgrade fails closed with NoPath.
        let downgrade = plan_kiln_ledger_migration(
            &lineage,
            &catalog,
            "fleet-ledger-main",
            lineage.normalized_wal_v2,
            lineage.legacy_blob_v1,
        )?;
        assert!(matches!(downgrade, PlanningOutcome::NoPath { .. }));

        // Negative: altered migration artifact checksum drifts catalog identity -> Stale(Catalog).
        let drifted_catalog =
            build_forward_only_catalog(&lineage, "kiln-wal-migration-b3-tampered")?;
        assert_eq!(
            verify_migration_plan_freshness(&plan, &drifted_catalog, lineage.legacy_blob_v1),
            FreshnessDecision::Stale {
                reason: schema_migration_core::StaleReason::Catalog,
            }
        );

        // Negative: source schema mismatch fails closed -> Stale(SourceSchema).
        assert_eq!(
            verify_migration_plan_freshness(&plan, &catalog, lineage.normalized_wal_v2),
            FreshnessDecision::Stale {
                reason: schema_migration_core::StaleReason::SourceSchema,
            }
        );

        Ok(())
    }
}
