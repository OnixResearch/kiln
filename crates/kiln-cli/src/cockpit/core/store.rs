//! Pure UI state and filtered view projections for the terminal interface.

pub(crate) const TAB_COUNT: usize = 8;
pub(crate) const AGENT_KINDS: [&str; 4] = ["omp", "claude", "codex", "agy"];

#[derive(Clone, Debug)]
pub(crate) struct UiState {
    pub(crate) url: String,
    pub(crate) view: super::args::Tab,
    pub(crate) filter: String,
    pub(crate) is_editing_filter: bool,
    pub(crate) selected_by_tab: [usize; TAB_COUNT],
    pub(crate) is_help_visible: bool,
    pub(crate) pending: Option<super::model::PendingConfirm>,
    pub(crate) notice: Option<String>,
    pub(crate) egglog_summary: Option<String>,
    pub(crate) pane_preview: Option<String>,
    pub(crate) pane_osc_summary: Option<String>,
    pub(crate) cairn_submode: super::model::CairnSubMode,
    pub(crate) cairn_agent_idx: usize,
    pub(crate) cairn_partition_idx: usize,
    pub(crate) snapshot: kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    pub(crate) machine_drift: std::collections::BTreeMap<String, super::model::MachineDriftSummary>,
    pub(crate) extras: super::model::TelemetryExtras,
    pub(crate) last_bookmark_rv: u64,
    pub(crate) active_alert_ids: std::collections::BTreeSet<String>,
}

impl UiState {
    #[must_use]
    pub(crate) fn new(url: String, view: super::args::Tab, filter: String) -> Self {
        Self {
            url,
            view,
            filter,
            is_editing_filter: false,
            selected_by_tab: [0; TAB_COUNT],
            is_help_visible: false,
            pending: None,
            notice: None,
            egglog_summary: None,
            pane_preview: None,
            pane_osc_summary: None,
            cairn_submode: super::model::CairnSubMode::Projects,
            cairn_agent_idx: 0,
            cairn_partition_idx: 0,
            snapshot: super::model::empty_snapshot("connecting".to_owned(), None),
            machine_drift: std::collections::BTreeMap::new(),
            extras: super::model::TelemetryExtras::empty(),
            last_bookmark_rv: 0,
            active_alert_ids: std::collections::BTreeSet::new(),
        }
    }

    #[must_use]
    pub(crate) fn selected(&self) -> usize {
        self.selected_by_tab
            .get(self.view.index())
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn set_selected(&mut self, value: usize) {
        if let Some(slot) = self.selected_by_tab.get_mut(self.view.index()) {
            *slot = value;
        }
    }

    #[must_use]
    pub(crate) fn cairn_agent_kind(&self) -> &'static str {
        let idx = self
            .cairn_agent_idx
            .checked_rem(AGENT_KINDS.len())
            .unwrap_or(0);
        AGENT_KINDS.get(idx).copied().unwrap_or("omp")
    }

    #[must_use]
    pub(crate) fn cairn_partition(&self) -> Option<String> {
        let parts = self
            .extras
            .slurm
            .as_ref()
            .map_or(&[][..], |status| status.allowed_partitions.as_slice());
        if self.cairn_partition_idx == 0 || parts.is_empty() {
            None
        } else {
            parts
                .get(self.cairn_partition_idx.saturating_sub(1))
                .cloned()
        }
    }

    #[must_use]
    pub(crate) fn filtered_machines(&self) -> Vec<&kiln_ui_core::fleet_snapshot::MachineSnapshot> {
        self.snapshot.filtered_machines(&self.filter)
    }

    #[must_use]
    pub(crate) fn filtered_claims(&self) -> Vec<&kiln_ui_core::fleet_snapshot::ClaimSnapshot> {
        self.snapshot.filtered_claims(&self.filter)
    }

    #[must_use]
    pub(crate) fn filtered_work(&self) -> Vec<&kiln_ui_core::fleet_snapshot::WorkSnapshot> {
        self.snapshot.filtered_work(&self.filter)
    }

    #[must_use]
    pub(crate) fn filtered_panes(&self) -> Vec<&kiln_ui_core::fleet_snapshot::PaneSnapshot> {
        self.snapshot.filtered_panes(&self.filter)
    }

    #[must_use]
    pub(crate) fn filtered_cairn_projects(&self) -> Vec<&super::model::CairnProjectRow> {
        self.extras
            .cairn_projects
            .iter()
            .filter(|project| {
                super::text::contains_ci(&project.name, &self.filter)
                    || super::text::contains_ci(&project.repository, &self.filter)
                    || super::text::contains_ci(&project.mode, &self.filter)
            })
            .collect()
    }

    #[must_use]
    pub(crate) fn filtered_cairn_changes(&self) -> Vec<&super::model::CairnChangeRow> {
        self.extras
            .cairn_changes
            .iter()
            .filter(|change| {
                super::text::contains_ci(&change.repository, &self.filter)
                    || super::text::contains_ci(&change.change_id, &self.filter)
                    || super::text::contains_ci(&change.stage, &self.filter)
                    || super::text::contains_ci(&change.summary, &self.filter)
            })
            .collect()
    }

    #[must_use]
    pub(crate) fn filtered_slurm_jobs(&self) -> Vec<&super::model::SlurmJobRow> {
        self.extras
            .slurm
            .as_ref()
            .map(|status| {
                status
                    .jobs
                    .iter()
                    .filter(|job| {
                        super::text::contains_ci(&job.job_id, &self.filter)
                            || super::text::contains_ci(&job.name, &self.filter)
                            || super::text::contains_ci(&job.partition, &self.filter)
                            || super::text::contains_ci(&job.state, &self.filter)
                            || super::text::contains_ci(&job.user, &self.filter)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn filtered_merge_entries(&self) -> Vec<&super::model::MergeQueueEntryRow> {
        self.extras
            .merge_queue
            .as_ref()
            .map(|queue| {
                queue
                    .entries
                    .iter()
                    .filter(|entry| {
                        super::text::contains_ci(&entry.author, &self.filter)
                            || super::text::contains_ci(&entry.state, &self.filter)
                            || super::text::contains_ci(&entry.paths_summary, &self.filter)
                            || super::text::contains_ci(
                                &format!("#{}", entry.pr_number),
                                &self.filter,
                            )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) fn current_list_len(&self) -> usize {
        match self.view {
            super::args::Tab::Machines => self.filtered_machines().len(),
            super::args::Tab::Claims => self.filtered_claims().len(),
            super::args::Tab::Work => self.filtered_work().len(),
            super::args::Tab::Panes => self.filtered_panes().len(),
            super::args::Tab::Cairn => match self.cairn_submode {
                super::model::CairnSubMode::Projects => self.filtered_cairn_projects().len(),
                super::model::CairnSubMode::Changes => self.filtered_cairn_changes().len(),
            },
            super::args::Tab::Slurm => self.filtered_slurm_jobs().len(),
            super::args::Tab::Merge => self.filtered_merge_entries().len(),
            super::args::Tab::Egglog => 0,
        }
    }

    pub(crate) fn clamp_selection(&mut self) {
        let len = self.current_list_len();
        let cur = self.selected();
        if len == 0 {
            self.set_selected(0);
        } else if cur >= len {
            self.set_selected(len.saturating_sub(1));
        }
    }

    pub(crate) fn move_cursor(&mut self, delta: isize) {
        let len = self.current_list_len();
        if len == 0 {
            self.set_selected(0);
            return;
        }
        let next = self.selected().saturating_add_signed(delta);
        self.set_selected(next.min(len.saturating_sub(1)));
    }

    pub(crate) fn jump_top(&mut self) {
        self.set_selected(0);
    }

    pub(crate) fn jump_bottom(&mut self) {
        let len = self.current_list_len();
        self.set_selected(len.saturating_sub(1));
    }

    #[must_use]
    pub(crate) fn is_fresh(&self, now_ms: u64) -> bool {
        self.snapshot.observed_at_ms > 0
            && now_ms.saturating_sub(self.snapshot.observed_at_ms)
                <= kiln_ui_core::safety::CONTROL_FRESHNESS_MS
    }
}
