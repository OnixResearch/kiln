# Kiln Wave 4B: Self-Deriving Workflows, Agent-Revision FODs & Conditional Approval Bypass Specification Delta

## Purpose

Bind FOD commits to immutable Lattice Agent Revisions with revocation cascades, replace manual mechanical review with conditional durable `Approval` bypass, enforce Trellis Role Protocols over typed Operations, and derive Lattice execution DAGs directly from Cairn specs.

## ADDED Requirements

### Requirement: Kiln FOD commits enforce Agent Revision provenance and upgrades

r[derive.w4.agent_rev_fod] Every Kiln FOD commit MUST pin its `lattice-worker-profile-revision-v2` identity and qualification reference from `lattice.agent-revision-lifecycle.v1` and support deterministic upgrades via `agent_evaluation`.

### Requirement: Revoking an Agent Revision cascades deterministic remediation across enrolled repositories

r[derive.w4.revocation_cascade] Revoking an `agent_revision_id` in Lattice MUST block new dispatch for that revision and enqueue deterministic DRF-fair `--re-infer` remediation for all affected FOD commits across enrolled Kiln repositories.

### Requirement: Conditional durable Approval bypasses mechanical derivations and hard-gates creative/FOD deltas

r[derive.w4.approval_bypass]
- GIVEN a Kiln Lattice workflow gating candidate landing via `cairn.verify_recipe`
- WHEN a candidate is classified `verified_derived` (or `.text` early-cutoff in `noble`)
- THEN `Condition` MUST skip the `Approval` node into `Merge`; otherwise `Approval` MUST durably suspend requiring a non-self Basalt/UCAN signature (`prohibit_self_approval: true`)

### Requirement: Typed operations and Trellis Role Protocols replace shell glue under self-deriving `workflow-intent` plans

r[derive.w4.typed_ops_protocol] Multi-machine Coordinator/Author/Verifier/Signer handshakes MUST project from a verified Trellis Role Protocol over typed Lattice Operation profiles (`mantle.vcs.replay`, `cairn.verify_recipe`, `egglog.saturate`, `noble.triple_kernel_check`, `chaoscontrol.explore`, `pure-inet`).

r[derive.w4.self_deriving_dag] `lattice workflow-intent compile` MUST derive canonical execution plans directly from Cairn obligation graphs and require owner readmission via `lattice workflow-intent compare` whenever obligations change.

#### Scenario: Obligation drift requires explicit owner readmission

- GIVEN a compiled Lattice workflow-intent plan bound to a Cairn obligation graph
- WHEN an obligation changes in the repository
- THEN `lattice workflow-intent compare` flags the plan drift and blocks dispatch until owner readmission
