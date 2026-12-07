impl crate::rollups::RollupReportRecord for crate::engine::model::ReportRecord {
    fn report_id(&self) -> &str {
        &self.id
    }

    fn report_name(&self) -> &str {
        &self.name
    }

    fn node_id(&self) -> &str {
        &self.node_id
    }

    fn kind(&self) -> crate::reports::ReportKind {
        self.kind
    }

    fn report(&self) -> Option<&crate::reports::Report> {
        self.report.as_ref()
    }

    fn unavailable(&self) -> Option<&str> {
        self.unavailable.as_deref()
    }

    fn artifact_download_path(&self) -> Option<&str> {
        self.artifact.as_ref().map(|a| a.download_path.as_str())
    }
}

impl crate::rollups::RollupRunRecord for crate::engine::model::RunRecord {
    type Report = crate::engine::model::ReportRecord;

    fn run_id(&self) -> &str {
        &self.id
    }

    fn project_id(&self) -> &str {
        &self.project_id
    }

    fn outcome(&self) -> kiln_ci_core::domain::Outcome {
        self.outcome()
    }

    fn phase(&self) -> &str {
        &self.phase
    }

    fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }

    fn source_revision(&self) -> &str {
        self.source.exact_revision.native_id.as_str()
    }

    fn canonical_tree(&self) -> &str {
        self.source.canonical_tree.as_str()
    }

    fn repository_native_id(&self) -> &str {
        self.source.repository.native_id.as_str()
    }

    fn symbolic_reference_native_id(&self) -> &str {
        self.source.symbolic_reference.native_id.as_str()
    }

    fn created_at_ms(&self) -> Option<u64> {
        self.created_at_ms
    }

    fn completed_at_ms(&self) -> Option<u64> {
        self.completed_at_ms
    }

    fn runbook_target(&self) -> Option<&str> {
        self.runbook.as_ref().map(|rb| rb.target.as_str())
    }

    fn reports(&self) -> &[Self::Report] {
        &self.reports
    }

    fn is_independent_verification(&self) -> bool {
        self.is_independent_verification()
    }

    fn verification_subject_hash(&self) -> Option<&str> {
        self.implementation_verification
            .as_ref()
            .map(|v| v.subject_hash.as_str())
    }

    fn verification_independent_receipt(&self) -> Option<&str> {
        self.implementation_verification
            .as_ref()
            .and_then(|v| v.independent_receipt.as_ref())
            .map(|id| id.as_str())
    }

    fn artifact_count(&self) -> usize {
        self.artifacts.len()
    }
}

impl crate::rollups::RollupSummaryDeliveryRecord for crate::engine::model::SummaryDeliveryRecord {
    fn delivery_id(&self) -> &str {
        &self.id
    }

    fn subject_kind(&self) -> &str {
        &self.subject_kind
    }

    fn subject_id(&self) -> &str {
        &self.subject_id
    }

    fn registration_id(&self) -> &str {
        &self.registration_id
    }

    fn status(&self) -> &str {
        &self.status
    }

    fn reserved_at_ms(&self) -> u64 {
        self.reserved_at_ms
    }

    fn completed_at_ms(&self) -> Option<u64> {
        self.completed_at_ms
    }

    fn http_status(&self) -> Option<u16> {
        self.http_status
    }

    fn error_code(&self) -> Option<&str> {
        self.error_code.as_deref()
    }
}

impl crate::rollups::RollupRunbookRegistry for crate::runbooks::RunbookRegistry {
    fn has_enabled_notification_for(&self, runbook_id: &str) -> bool {
        self.notifications
            .iter()
            .any(|n| n.enabled && n.applies_to(runbook_id))
    }
}
