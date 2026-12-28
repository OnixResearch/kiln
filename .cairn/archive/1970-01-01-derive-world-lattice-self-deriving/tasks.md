## Phase 1: Agent-Revision FOD Governance & Conditional Approval Bypass

- [x] [serial] Bind `lattice.agent-revision-lifecycle.v1` identities into Kiln FOD commits and wire `--upgrade-agent-revision` (via `agent_evaluation`) plus revocation-cascade remediation queueing in `kiln-fleet`. r[derive.w4.agent_rev_fod] r[derive.w4.revocation_cascade]
- [x] [parallel] Wire Lattice durable `Approval` nodes (`prohibit_self_approval: true`, Basalt/UCAN) with `Condition -> skip -> Merge` bypass for `verified_derived` and `.text` early-cutoff commits. r[derive.w4.approval_bypass]

## Phase 2: Typed Operations, Role Protocols & Self-Deriving `workflow-intent` DAGs

- [x] [parallel] Migrate `derive-world-*.ncl` shell stages to first-class typed Operation profiles (`mantle.vcs.replay`, `cairn.verify_recipe`, `egglog.saturate`, `noble.triple_kernel_check`, `chaoscontrol.explore`, `pure-inet`) governed by a compiled Trellis Role Protocol. r[derive.w4.typed_ops_protocol]
- [x] [serial] Wire `cairn` typed obligation export into `lattice workflow-intent compile` / `compare` so Derive-the-World execution DAGs are derived directly from Cairn specs, then pass `workflows/derive-world-wave4-lattice-fabric.ncl` and `workflows/derive-world-master.ncl`. r[derive.w4.self_deriving_dag] (Verified: `compile_cairn_obligations_to_workflow_intent`, `derive_workflow_intent_dag_plan`, `compare_workflow_intents`, `compare_derived_workflow_plans` + permutation-invariance, cycle/duplicate/unknown-prereq/drift fail-closed tests in `crates/kiln-adapter-lattice/src/wave4_fabric.rs`, `nickel typecheck` PASS on `workflows/derive-world-wave4-lattice-fabric.ncl` & `workflows/derive-world-master.ncl`.)
