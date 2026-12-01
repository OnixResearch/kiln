# Kiln Factory OS Workflow Lifecycle

Kiln's end-to-end delivery lifecycle spans six deterministic stages—from Cairn planning intake through fenced fleet claims, bounded execution on Herdr/Slurm/Lattice, exact-revision CI gating, speculative `dev`-only merge-train landing, and finalizer-drained resource reaping.

The executable reference model, deterministic chaos simulator, and all 10 global safety & liveness invariants live in [`crates/kiln-sim/src/workflow_lifecycle.rs`](../crates/kiln-sim/src/workflow_lifecycle.rs).

---

## 1. End-to-End Lifecycle State Machine

```mermaid
stateDiagram-v2
    [*] --> IntakePlanned: CreateItem (Cairn Proposal)

    state IntakePlanned {
        [*] --> Proposal
        Proposal --> Design: AdvanceCairnGate
        Design --> SpecRequirements: AdvanceCairnGate
        SpecRequirements --> Tasks: AdvanceCairnGate
        Tasks --> ImplementationReady: AdvanceCairnGate
    }

    IntakePlanned --> Admitted: AdmitAndClaim (fair admission + path claim + fence)
    Admitted --> Dispatched: DispatchAttempt (Herdr / Slurm / Lattice)
    Admitted --> IntakePlanned: LeaseExpired (claim swept)

    Dispatched --> Dispatched: RenewLease (exact fence)
    Dispatched --> IntakePlanned: LeaseExpired (cancel attempt + reclaim)
    Dispatched --> GateRunning: CompleteAttempt (fresh candidate_sha + candidate_set_id)
    Dispatched --> GateInvalidated: TargetBranchMoved (cancel on target drift)

    GateRunning --> GatePassed: CompleteGate (passed on exact candidate_sha + base_sha)
    GateRunning --> GateInvalidated: CompleteGate (failed) / TargetBranchMoved / DependencyFailed
    GatePassed --> GateInvalidated: TargetBranchMoved / DependencyFailed / FreshnessExpired (>8h)
    GatePassed --> GateRunning: PrForcePushSync (new candidate_sha)
    GateRunning --> GateRunning: PrForcePushSync (new candidate_sha)

    GatePassed --> MergeQueued: EnqueueMergeTrain (dev-only + reviewed + green <=8h)
    GatePassed --> Finalizing: EnqueueMergeTrain (forbidden main/master -> Ejected)

    MergeQueued --> BatchTesting: FormMergeBatch (conflict-aware + max_fifo_skips barrier)
    MergeQueued --> GateRunning: PrForcePushSync (new candidate_sha)
    MergeQueued --> GateInvalidated: FreshnessExpired (>8h)

    BatchTesting --> MechanicalRegen: MechanicalConflict (allowlisted lock/manifest)
    MechanicalRegen --> MergeQueued: CompleteMechanicalRegen (re-verified SHA)

    BatchTesting --> NeedsRebase: LogicConflict (non-allowlisted source conflict)
    BatchTesting --> Bisecting: BatchCiFailure / InteractingPair (batch >= 2)
    BatchTesting --> Finalizing: CasFastForwardLanded (Landed) / SingletonCiFailure (Ejected)
    BatchTesting --> MergeQueued: TargetBranchMoved (re-queue fresh members)

    Bisecting --> MergeQueued: InnocentSiblingsRequeued
    Bisecting --> Finalizing: CulpritOrInteractingPartner (Ejected)

    GateInvalidated --> GateRunning: RebaseFromKickback (new candidate_sha)
    NeedsRebase --> GateRunning: RebaseFromKickback (retries < 2)
    NeedsRebase --> Finalizing: RebaseFromKickback (retries >= 2 -> Ejected)

    IntakePlanned --> Finalizing: AbandonItem (Abandoned)
    Admitted --> Finalizing: AbandonItem (Abandoned)
    Dispatched --> Finalizing: AbandonItem (Abandoned)
    GateRunning --> Finalizing: AbandonItem (Abandoned)
    GatePassed --> Finalizing: AbandonItem (Abandoned)
    GateInvalidated --> Finalizing: AbandonItem (Abandoned)
    NeedsRebase --> Finalizing: AbandonItem (Abandoned)

    state Finalizing {
        [*] --> DrainingFinalizers
        DrainingFinalizers --> DrainingFinalizers: ClaimReleased / WorktreePruned / RuntimeStopped / ArtifactFlushed
        DrainingFinalizers --> DrainingFinalizers: FinalizerStall (retry) / OperatorForceClear
    }

    Finalizing --> Landed: AllFinalizersDrained (resources_reaped = true)
    Finalizing --> Abandoned: AllFinalizersDrained (resources_reaped = true)
    Finalizing --> Ejected: AllFinalizersDrained (resources_reaped = true)

    Landed --> [*]
    Abandoned --> [*]
    Ejected --> [*]
```

---

## 2. Pure Core vs. Imperative Shell Architecture

Kiln enforces a strict functional-core / imperative-shell split across all six workflow stages. Pure state machines compute decisions, BLAKE3 identities, monotonic fences, and requested `WorkflowAction` effects with zero I/O; thin imperative shells execute bounded external operations and return typed observations.

```mermaid
flowchart LR
    subgraph PureCore["Pure Core (no I/O, deterministic, BLAKE3 identities)"]
        direction TB
        CairnCore["Stage 1: Cairn Gate State\n(kiln-impl-core / workflow_lifecycle)"]
        ClaimCore["Stage 2: Fair Admission & Fenced Claims\n(kiln-fleet-core::claims + scope)"]
        DispatchCore["Stage 3: Attempt & Lease Reducer\n(kiln-impl-core + kiln-fleet-core)"]
        GateCore["Stage 4: Exact-Revision Candidate Gate\n(kiln-ci-core::gating + candidate_set_id)"]
        MergeCore["Stage 5: Merge Train & Bisection Engine\n(dev-only, 8h green, max_fifo_skips, regen)"]
        FinCore["Stage 6: Finalizer Drain & Terminal Lock\n(kiln-fleet-core::finalizers)"]

        CairnCore --> ClaimCore --> DispatchCore --> GateCore --> MergeCore --> FinCore
    end

    subgraph Shells["Imperative Shells (files, SQLite, clocks, sockets, providers)"]
        direction TB
        CairnShell["kiln-adapter-cairn\n(.cairn/ validation & spec packages)"]
        FleetShell["kiln-fleet / kiln-adapter-swarm\n(SQLite journal + swarm-news mirror)"]
        ExecShell["kiln-adapter-herdr / kiln-adapter-slurm / kiln-adapter-lattice\n(bounded execution + heartbeats)"]
        CiShell["kiln-adapter-nix / kiln-adapter-mantle / kiln-adapter-patchgate\n(exact-source build, test & isolated review)"]
        ForgeShell["kiln-adapter-jj / kiln-adapter-git / kiln-adapter-github / kiln-adapter-radicle\n(speculative merge, regen, CAS push to dev)"]
        ReapShell["onix-worktree-gc / Herdr / Slurm / Audit Outbox\n(claim release, worktree prune, audit log)"]
    end

    CairnCore -- "ValidateCairnPackage" --> CairnShell
    CairnShell -- "AdvanceCairnGate" --> CairnCore

    ClaimCore -- "AcquireFleetClaim" --> FleetShell
    FleetShell -- "AdmitAndClaim / RenewLease" --> ClaimCore

    DispatchCore -- "LaunchBackendAttempt / CancelBackendAttempt" --> ExecShell
    ExecShell -- "CompleteAttempt / LeaseExpired" --> DispatchCore

    GateCore -- "StartExactRevisionGate" --> CiShell
    CiShell -- "CompleteGate / ApproveReview" --> GateCore

    MergeCore -- "RunBatchSpeculativeCi / RunMechanicalRegen / ExecuteCasFastForward" --> ForgeShell
    ForgeShell -- "TargetBranchMoved / PrForcePushSync / EvaluateBatch" --> MergeCore

    FinCore -- "DrainFinalizerKey / ReapResources / EmitAuditEvent" --> ReapShell
    ReapShell -- "StepFinalizer / OperatorForceClear" --> FinCore
```

---

## 3. Complete Lifecycle Transition Table

| Stage | Trigger (`WorkflowEvent`) | Guard | Pure Core Owner | Shell Effect (`WorkflowAction`) | Emitted Event / State Change | Failure / Rollback Path |
| --- | --- | --- | --- | --- | --- | --- |
| **1. Intake** | `CreateItem` | `item_id` unique in world | `workflow_lifecycle::handle_create_item` | `ValidateCairnPackage { Proposal }` | Item created in `IntakePlanned { Proposal }` with initial `candidate_sha` & `candidate_set_id` | Duplicate `item_id` rejected (`duplicate_item_id`) without state mutation |
| **1. Intake** | `AdvanceCairnGate` | Phase is `IntakePlanned` and stage `< ImplementationReady` | `workflow_lifecycle::handle_advance_cairn_gate` | `ValidateCairnPackage { next_stage }` | Advances `Proposal -> Design -> SpecRequirements -> Tasks -> ImplementationReady` | Non-intake phase rejected (`not_in_intake_planned`) |
| **2. Admit** | `AdmitAndClaim` | `!operator_paused`, `cairn_stage == ImplementationReady`, tenant active count `< tenant_active_cap`, path scope non-overlapping | `kiln_core::fleet::claims::decide` + `handle_admit_and_claim` | `AcquireFleetClaim { scope_path, fence }` | Grants monotonic `claim_fence` & `lease_expires_ms`; transitions to `Admitted` | Overlap (`claim_scope_conflict`), tenant cap, or pause rejects cleanly with zero partial mutation |
| **3. Dispatch** | `DispatchAttempt` | `!operator_paused`, phase `Admitted`, claim live at `now_ms` | `handle_dispatch_attempt` + `kiln_core::fleet::finalizers::step_finalizers` | `LaunchBackendAttempt { attempt_id, backend }` | Transitions to `Dispatched { backend }`, attaches required finalizers (`ClaimReleased`, `WorktreePruned`, runtime key, `ArtifactFlushed`) | Expired claim (`claim_not_live`) or pause rejects dispatch |
| **3. Dispatch** | `RenewLease` | Non-terminal item, claim open, `fence == current_claim_fence` | `kiln_core::fleet::claims::decide(Renew)` | None (journal lease extension) | Extends `lease_expires_ms`, preserves monotonic `high_water_fence` | Stale or expired fence rejected (`stale_or_expired_fence`); zero state mutation |
| **3. Dispatch** | `SweepLeasesAndFreshness` | `now_ms >= claim.expires_ms` | `kiln_core::fleet::claims::decide(Sweep)` | `CancelBackendAttempt { claim_lease_expired }` | Sweeps expired claim, clears `claim_id`/`claim_fence`, returns item to `IntakePlanned { ImplementationReady }` | Prevents ghost workers from mutating claims or landing with stale fences |
| **4. Gate** | `CompleteAttempt` | Unique `trigger_id` (not in `seen_triggers`), phase `Dispatched` | `handle_complete_attempt` | `StartExactRevisionGate { candidate_set_id, candidate_sha, target_base_sha }` | Computes new BLAKE3 `candidate_sha` & `candidate_set_id`; transitions to `GateRunning` (or `GateInvalidated` if target moved during attempt) | Duplicate `trigger_id` rejected idempotently (`replayed_trigger_ignored`); drifted target invalidates immediately |
| **4. Gate** | `CompleteGate` | Phase `GateRunning`, `target_base_sha == target_head_sha` | `handle_complete_gate` | None (admits `GateVerdict`) | Records `GateVerdict` bound to `(candidate_set_id, candidate_sha, target_base_sha, verified_at_ms)`; `passed=true` -> `GatePassed` | Failed verdict or moved target -> `GateInvalidated` forcing a fresh candidate |
| **4. Gate** | `TargetBranchMoved` / `DependencyFailed` / `PrForcePushSync` | Non-terminal item; unique `trigger_id` on force-push | `handle_target_branch_moved` / `handle_pr_force_push_sync` | `CancelBackendAttempt` or `StartExactRevisionGate` | Invalidates stale `Dispatched`/`GateRunning`/`GatePassed` to `GateInvalidated`; force-push resets review & starts fresh `GateRunning` on new SHA | Replayed trigger ignored; active batch targeting old base aborted and fresh members re-queued |
| **5. Merge** | `EnqueueMergeTrain` | `!operator_paused`, phase `GatePassed`, `target_branch == "dev"` (forbids `main`/`master`), `reviewed == true` for exact `candidate_sha`, passing CI age `<= 28_800_000 ms` | `handle_enqueue_merge_train` | `RejectAction` or `EmitAuditEvent` on policy ejection | Assigns monotonic `enqueued_seq`, resets `fifo_skips = 0`, transitions to `MergeQueued` | `main`/`master` triggers immediate ejection via `Finalizing`; unreviewed rejected (`review_required`); stale green (>8h) evicted to `GateInvalidated` |
| **5. Merge** | `FormMergeBatch` | `!operator_paused`, no active batch, non-empty fresh `merge_queue` | `handle_form_merge_batch` | `RunBatchSpeculativeCi { batch_id, expected_base_sha, member_ids }` | Conflict-aware grouping of disjoint `touched_paths`; if any item has `fifo_skips >= max_fifo_skips`, barrier locks schedule to barrier item first; transitions selected items to `BatchTesting` | Increments `fifo_skips` at most once per batch for skipped earlier items; never skips past a barrier item |
| **5. Merge** | `EvaluateBatch` (Mechanical) | Conflict on allowlisted path (`Cargo.lock`, `flake.lock`, `docs/generated-manifest.json`) | `handle_evaluate_batch` + `handle_complete_mechanical_regen` | `RunMechanicalRegen { allowlisted_path }` | Transitions conflicting item to `MechanicalRegen`, re-queues siblings; regen creates new verified SHA and returns to `MergeQueued` | Only allowlisted paths qualify; source files never auto-regenerated |
| **5. Merge** | `EvaluateBatch` (Logic Conflict) | Non-allowlisted source conflict | `handle_evaluate_batch` | `RejectAction { logic_conflict_needs_rebase }` | Kicks conflicting item to `NeedsRebase`, re-queues innocent siblings | `RebaseFromKickback` allows clean rebase onto new head; after 2 logic conflicts, ejects via `Finalizing` |
| **5. Merge** | `EvaluateBatch` (CI Fail / Pair) | Batch size `>= 2` fails speculative CI | `handle_evaluate_batch` + `handle_step_bisection` | `RejectAction { batch_ci_failed_entering_bisection }` | Enters `Bisecting`, binary-splits batch (`left_half`/`right_half`) or isolates interacting pair; innocent siblings return to `MergeQueued`, culprit enters `Finalizing { Ejected }` | Singleton batch CI failure immediately enters `Finalizing { Ejected(BatchCiFailure) }` |
| **5. Merge** | `EvaluateBatch` (CAS Land) | `expected_base_sha == target_head_sha`, all members fresh green (`<= 8h`), monotonic `landing_fence > last_landing_fence` | `handle_evaluate_batch` | `ExecuteCasFastForward { expected_base_sha, new_head_sha, landing_fence }` | Advances `target_head_sha`, appends `LandingReceipt`, moves batch members to `Finalizing { Landed }`, invalidates in-flight candidates on old base | Stale `landing_fence` rejected (`stale_landing_fence_rejected`); stale base triggers drift invalidation |
| **6. Finalize** | `StepFinalizer` | Phase `Finalizing { target }` | `kiln_core::fleet::finalizers::step_finalizers` + `handle_step_finalizer` | `DrainFinalizerKey`, `ReapResources`, `EmitAuditEvent` | Drains `ClaimReleased`, `WorktreePruned`, runtime key, `ArtifactFlushed`; once `FinalizerState` reaches `Terminal`, sets `resources_reaped = true`, enters terminal `Landed` / `Abandoned` / `Ejected`, freezes `TerminalSnapshot` | `FailAttempt` records stall & retries cleanly; `OperatorForceClear` records explicit override before reap |

---

## 4. Global Safety & Liveness Invariant Matrix

Every transition step in `run_workflow_lifecycle_sim` invokes `check_workflow_invariants(&WorkflowSimWorld)` (plus `verify_deterministic_replay` for Invariant 10). Each invariant maps 1:1 to a dedicated checker and synthetic negative test in [`crates/kiln-sim/src/workflow_lifecycle.rs`](../crates/kiln-sim/src/workflow_lifecycle.rs):

| # | Invariant (`WorkflowInvariantKind`) | Checker Function | Safety / Liveness Property Guaranteed | Negative Test |
| --- | --- | --- | --- | --- |
| 1 | `ExactCandidateBinding` | `check_exact_candidate_binding` | Every `candidate_set_id`, `GateVerdict`, `ActiveMergeBatch`, and `LandingReceipt` matches the exact `(candidate_sha, target_base_sha)` BLAKE3 identity; no `GatePassed` survives target head drift. | `negative_invariant_exact_candidate_binding` |
| 2 | `NoOverlappingActiveClaims` | `check_no_overlapping_active_claims` | No two live claims in `FleetClaimRegistry` at `now_ms` ever overlap on repository/path scope (`kiln_core::fleet::scope::overlaps`). | `negative_invariant_no_overlapping_active_claims` |
| 3 | `MonotonicFenceAuthority` | `check_monotonic_fence_authority` | Claim fences and landing fences never regress; live item fences match registry fences; zero stale-fence mutations are ever applied. | `negative_invariant_monotonic_fence_authority` |
| 4 | `ForbiddenMainTarget` | `check_forbidden_main_target` | No item in the merge train (`MergeQueued`, `BatchTesting`, `Bisecting`, `MechanicalRegen`), `Finalizing(Landed)`, `Landed`, `merge_queue`, `active_batch`, or `landings` ever targets `main` or `master`. | `negative_invariant_forbidden_main_target` |
| 5 | `ReviewedAndFreshGreenRequired` | `check_reviewed_and_fresh_green` | No item enters the merge train or lands without `reviewed == true` for its exact `candidate_sha` and a passing CI verdict within `GREEN_FRESHNESS_WINDOW_MS` (`28_800_000 ms` / 8 hours). | `negative_invariant_reviewed_and_fresh_green_required` |
| 6 | `NoUnverifiedLanding` | `check_no_unverified_landing` | No item reaches `Finalizing(Landed)` or `Landed` without a `LandingReceipt` carrying `batch_ci_passed == true` and a recorded CAS edge `(base_sha -> new_head_sha)` in `head_history`. | `negative_invariant_no_unverified_landing` |
| 7 | `NoStarvationPastBarrier` | `check_no_starvation_past_barrier` | Under conflict-aware pre-grouping, no queued item exceeds `max_fifo_skips`, and no later PR (`enqueued_seq > q.enqueued_seq`) ever jumps ahead of a queued PR whose `fifo_skips >= max_fifo_skips`. | `negative_invariant_no_starvation_past_barrier` |
| 8 | `TerminalImmutability` | `check_terminal_immutability` | Once an item enters `Landed`, `Abandoned`, or `Ejected`, its recorded `TerminalSnapshot` (`phase`, `candidate_sha`, `candidate_set_id`, `terminal_at_ms`) never mutates or returns to an active phase. | `negative_invariant_terminal_immutability` |
| 9 | `FinalizerDrainBeforeReap` | `check_finalizer_drain_before_reap` | `resources_reaped` and terminal phases never occur while `FinalizerState.pending` is non-empty unless `AttemptLifecyclePhase::Terminal { force_cleared: true, .. }` is recorded. | `negative_invariant_finalizer_drain_before_reap` |
| 10 | `DeterministicReplay` | `verify_deterministic_replay` | Identical `(WorkflowSimConfig, WorkflowFaultConfig)` seeds produce byte-identical `WorkflowSimReport`, 64-hex BLAKE3 `world_digest_hex`, and 64-hex BLAKE3 `trace_digest_hex`. | `negative_invariant_deterministic_replay_detects_digest_divergence` |

---

## 5. Ready-to-Import Lattice Workflow Template (`kiln-cockpit-gui` Visual Editor)

Paste or import the JSON below directly into `kiln-cockpit-gui`'s **Visual Editor** (`Lattice Workflow` mode -> **Import JSON**). It conforms to `schema_version: "lattice.workflow.v1"` (`GraphEditorState::import_lattice_json` in `kiln-cockpit-gui/src/graph_editor.rs`), uses only valid `LatticeNodeKind` values (`trigger`, `gate`, `build`, `test`, `artifact`, `deploy`, `hook`) and typed port wires (`event`, `artifact`, `gate`, `dep`), and passes Sugiyama auto-layout and topology validation with zero errors or warnings.

```json
{
  "schema_version": "lattice.workflow.v1",
  "workflow_id": "kiln-factory-workflow-lifecycle",
  "steps": [
    {
      "id": "intake-trigger",
      "kind": "trigger",
      "label": "Stage 1 · Cairn Intake",
      "command": "event: cairn_implementation_ready | target: dev",
      "profile": "event-source",
      "timeout_ms": 60000,
      "depends_on": [],
      "position": [32, 160]
    },
    {
      "id": "cairn-admit-gate",
      "kind": "gate",
      "label": "Stage 2 · Admit & Claim",
      "command": "cairn validate --strict --require-tasks && kiln-fleet claim --scope OnixResearch/kiln",
      "profile": "cairn-policy",
      "timeout_ms": 120000,
      "depends_on": ["intake-trigger"],
      "position": [336, 48]
    },
    {
      "id": "dispatch-build",
      "kind": "build",
      "label": "Stage 3 · Bounded Build",
      "command": "nix build path:. --no-link --option builders ''",
      "profile": "nix-local",
      "timeout_ms": 600000,
      "depends_on": ["intake-trigger", "cairn-admit-gate"],
      "position": [640, 160]
    },
    {
      "id": "exact-rev-ci-test",
      "kind": "test",
      "label": "Stage 4 · Exact-Rev Gate",
      "command": "cargo test --offline -p kiln-sim && cargo clippy --offline -p kiln-sim --all-targets -- -D warnings",
      "profile": "ci-strict",
      "timeout_ms": 300000,
      "depends_on": ["dispatch-build"],
      "position": [944, 64]
    },
    {
      "id": "candidate-evidence",
      "kind": "artifact",
      "label": "Stage 4 · Candidate Bundle",
      "command": "export: candidate_set_id.blake3 + gate-verdict.json",
      "profile": "nix-store",
      "timeout_ms": 120000,
      "depends_on": ["dispatch-build"],
      "position": [944, 256]
    },
    {
      "id": "merge-train-gate",
      "kind": "gate",
      "label": "Stage 5 · Merge Train Gate",
      "command": "kiln merge-train verify --target dev --require-review --max-green-age-ms 28800000 --max-fifo-skips 2",
      "profile": "cairn-policy",
      "timeout_ms": 300000,
      "depends_on": ["exact-rev-ci-test", "candidate-evidence"],
      "position": [1248, 160]
    },
    {
      "id": "cas-land-dev",
      "kind": "deploy",
      "label": "Stage 5 · CAS Land dev",
      "command": "kiln merge-train land --target dev --cas-expected-head --monotonic-fence",
      "profile": "onix-deploy",
      "timeout_ms": 180000,
      "depends_on": ["merge-train-gate", "candidate-evidence"],
      "position": [1552, 160]
    },
    {
      "id": "finalizer-drain-hook",
      "kind": "hook",
      "label": "Stage 6 · Finalizer Drain",
      "command": "kiln-fleet finalizer drain --release-claim --prune-worktree --emit-audit",
      "profile": "swarm-notify",
      "timeout_ms": 60000,
      "depends_on": ["cas-land-dev", "merge-train-gate"],
      "position": [1856, 160]
    }
  ],
  "wires": [
    {
      "from_step": "intake-trigger",
      "from_port": "dep",
      "to_step": "cairn-admit-gate",
      "to_port": "dep"
    },
    {
      "from_step": "intake-trigger",
      "from_port": "fire",
      "to_step": "dispatch-build",
      "to_port": "trigger"
    },
    {
      "from_step": "cairn-admit-gate",
      "from_port": "dep",
      "to_step": "dispatch-build",
      "to_port": "dep"
    },
    {
      "from_step": "dispatch-build",
      "from_port": "artifact",
      "to_step": "exact-rev-ci-test",
      "to_port": "artifact"
    },
    {
      "from_step": "dispatch-build",
      "from_port": "artifact",
      "to_step": "candidate-evidence",
      "to_port": "artifact"
    },
    {
      "from_step": "exact-rev-ci-test",
      "from_port": "verdict",
      "to_step": "merge-train-gate",
      "to_port": "verdict"
    },
    {
      "from_step": "candidate-evidence",
      "from_port": "bundle",
      "to_step": "merge-train-gate",
      "to_port": "artifact"
    },
    {
      "from_step": "merge-train-gate",
      "from_port": "approved",
      "to_step": "cas-land-dev",
      "to_port": "approved"
    },
    {
      "from_step": "candidate-evidence",
      "from_port": "bundle",
      "to_step": "cas-land-dev",
      "to_port": "artifact"
    },
    {
      "from_step": "cas-land-dev",
      "from_port": "deployed",
      "to_step": "finalizer-drain-hook",
      "to_port": "on_event"
    },
    {
      "from_step": "merge-train-gate",
      "from_port": "approved",
      "to_step": "finalizer-drain-hook",
      "to_port": "approved"
    }
  ]
}
```

---

## 6. Running the Executable Model & Verification Suite

Run the deterministic workflow lifecycle simulation, invariant checks, clippy lints, and formatting checks inside the Nix dev shell with an isolated target directory:

```bash
nix develop --command bash -c '
set -euo pipefail
export CARGO_TARGET_DIR=$(mktemp -d /tmp/kiln-wf-model-XXXXXX)
trap '\''rm -rf "$CARGO_TARGET_DIR"'\'' EXIT
cargo test --offline -p kiln-sim
cargo clippy --offline -p kiln-sim --all-targets -- -D warnings
rustfmt --edition 2024 --check crates/kiln-sim/src/workflow_lifecycle.rs crates/kiln-sim/src/lib.rs
'
```
