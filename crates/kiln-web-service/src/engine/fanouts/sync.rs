impl crate::engine::Engine {
    pub(in crate::engine) fn sync_fanouts(&mut self) -> Result<(), String> {
        if self.state.fanouts.is_empty() {
            return Ok(());
        }
        let now_ms = crate::engine::host_time_ms()?;
        let mut is_changed = false;
        let runs = &self.state.runs;
        for fanout in self.state.fanouts.values_mut() {
            if refresh_single_run(fanout, runs, now_ms)? {
                is_changed = true;
            }
        }
        if is_changed {
            self.persist()?;
        }
        Ok(())
    }
}

fn refresh_single_run(
    fanout: &mut kiln_core::implementation::FanOutRun,
    runs: &std::collections::BTreeMap<String, crate::engine::model::RunRecord>,
    now_ms: u64,
) -> Result<bool, String> {
    let mut is_changed = false;
    for idx in 0..fanout.children.len() {
        let Some(run_id) = fanout
            .children
            .get(idx)
            .and_then(|child| child.run_id.as_ref())
            .cloned()
        else {
            continue;
        };
        let Some(run) = runs.get(&run_id) else {
            continue;
        };
        let (status, detail, reason) = map_run_outcome(run);
        if fanout
            .record_child_outcome(idx, status, detail, reason, now_ms)
            .map_err(|diag| format!("fanout sync invalid: {}", diag.code))?
        {
            is_changed = true;
        }
    }
    Ok(is_changed)
}

fn map_run_outcome(
    run: &crate::engine::model::RunRecord,
) -> (
    kiln_core::implementation::FanoutChildStatus,
    Option<String>,
    Option<String>,
) {
    match run.outcome() {
        kiln_core::domain::Outcome::Pending => (
            kiln_core::implementation::FanoutChildStatus::Active,
            None,
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::Success => (
            kiln_core::implementation::FanoutChildStatus::Success,
            Some("success".to_owned()),
            None,
        ),
        kiln_core::domain::Outcome::DomainFailure => (
            kiln_core::implementation::FanoutChildStatus::Failure,
            Some("domain_failure".to_owned()),
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::Denied => (
            kiln_core::implementation::FanoutChildStatus::Failure,
            Some("denied".to_owned()),
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::Cancelled => (
            kiln_core::implementation::FanoutChildStatus::Failure,
            Some("cancelled".to_owned()),
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::TimedOut => (
            kiln_core::implementation::FanoutChildStatus::Failure,
            Some("timed_out".to_owned()),
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::ProviderError => (
            kiln_core::implementation::FanoutChildStatus::Failure,
            Some("provider_error".to_owned()),
            run.error_code.clone(),
        ),
        kiln_core::domain::Outcome::Unknown => (
            kiln_core::implementation::FanoutChildStatus::Unknown,
            Some("unknown".to_owned()),
            run.error_code.clone(),
        ),
    }
}
