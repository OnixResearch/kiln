//! Compact declarative catalog of all 88 extended MCP operation schemas.
//!
//! Each line has the form `name|description|schema`, where `schema` is:
//! - `empty`: closed object with no properties
//! - `open`: open object (`additionalProperties: true`)
//! - `[open:]field;field;...`: object properties (closed unless prefixed with `open:`)
//!   with `*` marking required fields and type codes `s`, `hex`, `b`, `[s]`, `[o]`,
//!   `[i<min>]`, `i<min>`, `i<min>..<max>`, `e:<a,b,...>`, or `d:<description>`.

pub(super) const CATALOG: &str = "\
kiln_health|Health check of the Kiln Fleet coordinator (GET /v1/health).|empty
kiln_snapshot|Fetch complete Kiln Fleet state snapshot (GET /v1/snapshot).|empty
kiln_watch|Fetch monotonic Fleet watch events since a resource version (GET /v1/watch).|since:i0;wait_ms:i0;repository:s
kiln_version|Inspect coordinator version and repository metadata (GET /v1/version).|repository:s
kiln_metrics|Fetch Prometheus exposition metrics from the coordinator (GET /v1/metrics).|empty
kiln_whoami|Inspect caller identity, role, allowed repositories, and capabilities (GET /v1/whoami).|empty
kiln_repositories|List repositories known to the Fleet coordinator (GET /v1/repositories).|empty
kiln_machines|List Fleet machines with occupancy, health, and pause state (GET /v1/machines).|empty
kiln_machine_spec|Update desired NixOS revision/flake spec for a machine (POST /v1/machines/{name}/spec).|*machine:s;*target_rev:s;*target_flake_ref:s;expected_generation:i0;expected_resource_version:i0
kiln_machine_status|Report observed machine generation, revision, and conditions (POST /v1/machines/{name}/status).|*machine:s;observed_rev:s;*observed_generation:i0;system_path:s;conditions:[o]
kiln_machine_taints|Set scheduling taints on a machine (POST /v1/machines/{name}/taints).|*machine:s;*taints:[o];expected_resource_version:i0
kiln_machine_drain|Enable or disable machine draining for new dispatches (POST /v1/machines/{name}/drain).|*machine:s;*draining:b;reason:s;request_id:s
kiln_disruption_budgets_set|Replace Fleet disruption budgets (POST /v1/disruption-budgets).|*disruption_budgets:[o];expected_resource_version:i0
kiln_finalizer_confirm|Confirm completion of an attempt cleanup finalizer (POST /v1/finalizers/{id}/confirm).|*attempt_id:s;*key:s
kiln_finalizer_force_clear|Force-clear a stuck attempt cleanup finalizer (POST /v1/finalizers/{id}/force-clear).|*attempt_id:s;*key:s;*reason:s
kiln_claim_widen|Atomically widen an existing claim to a broader scope (POST /v1/claims/{id}/widen).|*claim:hex;fence:i0;*scope:d:New wider `<target> <path>` scope;lease_minutes:i1;request_id:s
kiln_claim_narrow|Atomically narrow an existing claim to a tighter scope (POST /v1/claims/{id}/narrow).|*claim:hex;fence:i0;*scope:d:New narrower `<target> <path>` scope;request_id:s
kiln_claim_units|Resolve narrow claim units, generated exclusions, and shared-append paths for a repository (GET /v1/claims/units).|repo:d:Repository `<owner>/<repo>`;repository:d:Alias for `repo`
kiln_release_session|Release all live claims belonging to one agent session (POST /v1/claims/release-session).|*session:d:Agent session identifier;tool:d:Optional tool name filter;note:d:Optional release note;request_id:s
kiln_claims_liveness|Report live PIDs and Rex block IDs on a host to mark or reap orphaned claims (POST /v1/claims/liveness).|host:d:Host name whose live processes/blocks are reported;live_pids:[i1];live_rex_blocks:[s];grace_ms:i0;now_ms:i0;request_id:s
kiln_work_admit|Admit a new work item into the Kiln Fleet queue (POST /v1/work/admit).|*repository:s;*title:s;*requested_outcome:s;priority:i1..100;permitted_paths:[s];interactive:b;budget_attempts:i1;tenant:s
kiln_work_priority|Adjust priority of a queued work item (POST /v1/work/{id}/priority).|*work:hex;*priority:i1..100;expected_rv:i0
kiln_work_reset_budget|Add attempt budget to an exhausted work item (POST /v1/work/{id}/reset-budget).|*work:hex;*add_attempts:i1
kiln_work_promote_fleet|Promote a work item to interactive Fleet dispatch (POST /v1/work/{id}/promote-fleet).|*work:hex;interactive:b;permitted_paths:[s]
kiln_work_cancel|Cancel a queued or active work item (POST /v1/work/{id}/cancel).|*work:hex;*reason:s
kiln_attempt_pane|Read sanitized terminal output from a live attempt pane (GET /v1/attempts/{id}/pane).|*attempt:hex;lines:i1..1000
kiln_attempt_prompt|Send an operator steering prompt to a live attempt (POST /v1/attempts/{id}/prompt).|*attempt:hex;*text:s;request_id:s
kiln_attempt_interrupt|Send Ctrl-C interrupt to a live attempt (POST /v1/attempts/{id}/interrupt).|*attempt:hex;reason:s;request_id:s
kiln_attempt_cancel|Cancel an active Fleet attempt (POST /v1/attempts/{id}/cancel).|*attempt:hex;*reason:s;request_id:s
kiln_decision_answer|Record an operator answer for an open Fleet decision (POST /v1/decisions/{id}/answer).|*decision:hex;*text:s;request_id:s
kiln_dispatch_status|Inspect dispatcher pause state and recent tick summary (GET /v1/dispatch/status).|empty
kiln_dispatch_pause|Pause automatic Fleet work dispatch (POST /v1/dispatch/pause).|reason:s;request_id:s
kiln_dispatch_resume|Resume automatic Fleet work dispatch (POST /v1/dispatch/resume).|reason:s;request_id:s
kiln_placement_capabilities|Inspect placement split/move/guest-move capabilities (GET /v1/placement/capabilities).|empty
kiln_placement_split_plan|Preview a workload split placement plan (POST /v1/placement/split/plan).|open
kiln_placement_split_submit|Submit a workload split placement (POST /v1/placement/split).|open
kiln_placement_split_status|Inspect status of a workload split placement (GET /v1/placement/split/{id}).|*placement:hex
kiln_placement_move_plan|Preview a queued workload move plan (POST /v1/placement/move/plan).|open
kiln_placement_move_submit|Submit a queued workload move (POST /v1/placement/move).|open
kiln_placement_move_status|Inspect status of a queued workload move (GET /v1/placement/move/{id}).|*move_id:hex
kiln_placement_guest_move_overview|Inspect Cloud Hypervisor live guest-move prerequisites and moves (GET /v1/placement/guest-move).|empty
kiln_placement_guest_move_plan|Preview a live guest-move checkpoint migration plan (POST /v1/placement/guest-move/plan).|open
kiln_placement_guest_move_submit|Submit a live guest-move checkpoint migration (POST /v1/placement/guest-move).|open
kiln_placement_guest_move_status|Inspect status of a live guest-move migration (GET /v1/placement/guest-move/{id}).|*move_id:hex
kiln_swarms|List all Kiln-governed swarm runs (GET /v1/swarms).|empty
kiln_swarm_graph|Inspect swarm mention and lineage graph (GET /v1/swarms/{id}/graph).|*swarm:hex;format:e:json,dot,mermaid
kiln_merge_train_status|Inspect Merge Train queue, conflict groups, and pause state (GET /v1/merge-train/status).|empty
kiln_merge_train_enqueue|Enqueue a PR candidate onto the Merge Train (POST /v1/merge-train/enqueue).|open:*pr_number:i1;*repository:s;target_branch:s;*head_sha:s;change_id:s;*author:s;actor:s;reviewed:b;last_green_ms:i0;touched_paths:[s];derivation:derivation
kiln_merge_train_dequeue|Remove a PR from the Merge Train (POST /v1/merge-train/dequeue).|*pr_number:i1;actor:s;reason:s
kiln_merge_train_pause|Pause Merge Train batch evaluation (POST /v1/merge-train/pause).|actor:s;reason:s
kiln_merge_train_resume|Resume Merge Train batch evaluation (POST /v1/merge-train/resume).|actor:s
kiln_merge_train_reorder|Reorder a PR to a new queue position in the Merge Train (POST /v1/merge-train/reorder).|*pr_number:i1;*new_position:i0;actor:s
kiln_merge_train_flush|Flush all queued entries from the Merge Train (POST /v1/merge-train/flush).|actor:s
kiln_merge_train_attach_derivation|Attach a deterministic transform derivation reference to a queued Merge Train PR (POST /v1/merge-train/derivation).|*pr_number:i1;actor:s;*derivation:derivation
kiln_merge_train_record_proof|Record a pairwise commutativity proof between two queued Merge Train PRs on the current base SHA (POST /v1/merge-train/proof).|actor:s;*pr_a:i1;*pr_b:i1;*base_sha:s;*base_tree_blake3:blake3;*ab_tree_blake3:blake3;*ba_tree_blake3:blake3;*proof_blake3:blake3;disjoint_paths:b
kiln_projects|List enrolled Kiln projects and Cairn detection status (GET /v1/projects).|empty
kiln_project_enroll|Enroll a repository in Kiln and auto-import its Cairns (POST /v1/projects/enroll).|*repository:s;project:s;checkout:s;mode:e:dispatchable,observe_only,paused;expected_rv:i0
kiln_project_remove|Remove a dynamically enrolled project from Kiln (POST /v1/projects/remove).|*repository:s;cancel_queued_work:b;expected_rv:i0
kiln_projects_sync_cairns|Scan and auto-import Cairn changes across enrolled projects (POST /v1/projects/sync-cairns).|repository:s;include_incomplete:b
kiln_cairn_changes|List Cairn changes across enrolled projects or one repository (GET /v1/cairn/changes).|repository:s;include_archived:b
kiln_cairn_detail|Inspect full Cairn change artifacts (proposal, design, tasks, dependencies) (GET /v1/cairn/detail).|*repository:s;*change_id:s;archived:b
kiln_cairn_create|Create a new Cairn change package in an enrolled repository (POST /v1/cairn/create).|*repository:s;*change_id:s;*request:s;domain:s
kiln_cairn_artifact|Update proposal, design, or tasks artifact of a Cairn change (POST /v1/cairn/artifact).|*repository:s;*change_id:s;*artifact:e:proposal,design,tasks;*content:s;expected_blake3:s
kiln_cairn_validate|Validate proposal, design, and task gates for a Cairn change (POST /v1/cairn/validate).|*repository:s;*change_id:s
kiln_cairn_depend|Add or remove a DAG dependency edge between Cairn changes (POST /v1/cairn/depend).|*repository:s;*change_id:s;*dependency:s;*action:e:add,remove
kiln_cairn_promote|Promote a validated Cairn change into Kiln's Fleet work queue (POST /v1/cairn/promote).|*repository:s;*change_id:s;priority:i1..100;interactive:b;permitted_paths:[s];budget_attempts:i1
kiln_cairn_archive|Archive a completed Cairn change (POST /v1/cairn/archive).|*repository:s;*change_id:s;reason:s
kiln_windows|List terminal panes across all Fleet machines (GET /v1/windows).|connection:s;fresh:b
kiln_machine_windows|List terminal panes on one Fleet machine (GET /v1/machines/{name}/windows).|*machine:s;connection:s
kiln_machine_window_capture|Capture scrollback lines from a machine pane (POST /v1/machines/{name}/windows/{pane}/capture).|*machine:s;*pane:s;lines:i1..1000;connection:s
kiln_machine_window_send|Send text input to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/send).|*machine:s;*pane:s;*text:s;connection:s
kiln_machine_window_keys|Send key sequences to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/keys).|*machine:s;*pane:s;*keys:[s];connection:s
kiln_machine_window_interrupt|Send Ctrl-C interrupt to a machine terminal pane (POST /v1/machines/{name}/windows/{pane}/interrupt).|*machine:s;*pane:s;connection:s
kiln_machine_window_control_get|Inspect interactive control lease on a terminal pane (GET /v1/machines/{name}/windows/{pane}/control).|*machine:s;*pane:s
kiln_machine_window_control_acquire|Acquire exclusive interactive control lease on a terminal pane (POST /v1/machines/{name}/windows/{pane}/control/acquire).|*machine:s;*pane:s;ttl_ms:i1000;force:b
kiln_machine_window_control_release|Release interactive control lease on a terminal pane (POST /v1/machines/{name}/windows/{pane}/control/release).|*machine:s;*pane:s;force:b
kiln_machine_window_stream|Read a bounded SSE snapshot from a live machine pane stream (GET /v1/machines/{name}/windows/{pane}/stream).|*machine:s;*pane:s;connection:s;read_timeout_ms:i100..10000
kiln_presence|List active operators and views connected to the cockpit (GET /v1/presence).|empty
kiln_presence_heartbeat|Post operator presence heartbeat (POST /v1/presence).|*view:s;machine:s;pane_id:s;repository:s;change_id:s
kiln_fairness|Inspect DRF tenant fairness and slot allocation status (GET /v1/fairness).|empty
kiln_slurm_status|Inspect live Slurm cluster partitions, node capacity, and active jobs (GET /v1/slurm/status).|empty
kiln_slurm_submit|Submit a Slurm batch job through Kiln (POST /v1/slurm/submit).|*partition:s;*cpus:i1;*memory_mb:i64;gpus:i0;*time_limit_minutes:i1;*command:[s];work_id:hex;tenant:s;job_label:s;expected_rv:i0;depends_on_job_ids:[s];working_dir:s;repository:s;change_id:s
kiln_slurm_job_get|Inspect a Slurm job and tail its stdout/stderr logs (GET /v1/slurm/jobs/{id}).|*job_id:s
kiln_slurm_job_cancel|Cancel a Slurm job submitted by Kiln (POST /v1/slurm/jobs/{id}/cancel).|*job_id:s;reason:s
kiln_slurm_cairn_dag_launch|Preview or launch coding agents across a repository's Cairn DAG via Slurm with --dependency=afterok (POST /v1/slurm/cairn-dag/launch).|*repository:s;root_change_id:s;agent_kind:e:omp,claude,codex,agy;partition:s;cpus:i1;memory_mb:i256;time_limit_minutes:i1;dry_run:b
kiln_hc_connections|List registered Herdr (hc) terminal connections (GET /v1/hc/connections).|empty
kiln_hc_connection_register|Register a per-user or shared Herdr (hc) connection profile (POST /v1/hc/connections/register).|id:s;*label:s;owner:s;machine:s;socket_path:s;herdr_machine:s;expected_rv:i0
kiln_hc_connection_remove|Remove a registered Herdr (hc) connection profile (POST /v1/hc/connections/remove).|*id:s;expected_rv:i0
";
