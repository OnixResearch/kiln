## Phase 1: Implementation

- [ ] [serial] Model staged zero-downtime drain plan & state machine (Raft transfer, guest-move, Rex pour-migrate, doctor gate) respecting `kiln_disruption_budgets`. r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.core]
- [ ] [serial] Add atomic Kiln claim `holder.host` transfer command for migrating active agent sessions without releasing scope fences. r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.core]
- [ ] [serial] Expose `kiln machine drain --evacuate [--dry-run] [--json]` CLI/API surface and integrate optional `--drain` pre-step in `onix-deploy`. r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli]
- [ ] [serial] Add positive and negative state-machine tests (happy-path drain, quorum refusal, uncertain guest-move halt, hardware-pinned workload refusal, claim host transfer). r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.verification]
