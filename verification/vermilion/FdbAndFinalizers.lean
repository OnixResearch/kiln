/-
  Vermilion Formal Specification & Machine-Checked Proofs (Lean 4)
  Model 2: FleetDisruptionBudget Quorum Preservation & Finalizer Terminal Safety

  Rust correspondence anchors (`crates/kiln-fleet-core/src/`):
    - `MAX_FINALIZER_ATTEMPTS = 3`
    - `FinalizerKey`: `WorktreePruned`, `ClaimReleased`, `HerdrPaneClosed`, `GuestStopped`, `ArtifactFlushed`
    - `TargetOutcome`: `Succeeded`, `Failed`, `Cancelled`
    - `AttemptLifecyclePhase`: `Running`, `Terminating`, `FinalizerStuck`, `Terminal`
-/

namespace Kiln.Vermilion.FdbAndFinalizers

/-- Rust correspondence constant: `kiln_fleet_core::finalizers::MAX_FINALIZER_ATTEMPTS`. -/
def MAX_FINALIZER_ATTEMPTS : Nat := 3

/-! ## Section 1: FleetDisruptionBudget Quorum Preservation -/

/-- Mirror of `kiln_fleet_core::scheduling::FleetDisruptionBudget`. -/
structure FleetDisruptionBudget where
  name : String
  hosts : List String
  maxUnavailable : Nat
  deriving DecidableEq, Repr

/-- Count of budget hosts currently present in `unavailable` (assuming deduplicated `hosts`). -/
def unavailableCount (budget : FleetDisruptionBudget) (unavailable : List String) : Nat :=
  (budget.hosts.filter (fun h => unavailable.contains h)).length

/-- Pure admission predicate mirroring `kiln_fleet_core::scheduling::admit_disruption`. -/
def admitDisruption
    (budgets : List FleetDisruptionBudget)
    (alreadyUnavailable : List String)
    (candidateHost : String) : Bool :=
  if alreadyUnavailable.contains candidateHost then
    true
  else
    budgets.all (fun b =>
      !(b.hosts.contains candidateHost) ||
      decide (unavailableCount b alreadyUnavailable < b.maxUnavailable))

/-- Helper: adding `candidateHost` increases a filter count on a deduplicated list by at most 1. -/
theorem filter_contains_cons_le (xs : List String) (u : List String) (cand : String)
    (hNodup : xs.Nodup) :
    (xs.filter (fun h => (cand :: u).contains h)).length ≤
    (xs.filter (fun h => u.contains h)).length + 1 := by
  induction xs with
  | nil => simp
  | cons x rest ih =>
    have hNodupRest : rest.Nodup := (List.nodup_cons.mp hNodup).2
    have hNotMem : x ∉ rest := (List.nodup_cons.mp hNodup).1
    by_cases hEq : x = cand
    · subst hEq
      have hRestEq : rest.filter (fun h => (x :: u).contains h) =
          rest.filter (fun h => u.contains h) := by
        apply List.filter_congr
        intro y hy
        have hNe : y ≠ x := fun h => hNotMem (h ▸ hy)
        have hMem : (y ∈ x :: u) ↔ (y ∈ u) := by simp [hNe]
        simp [hMem]
      simp only [List.filter_cons, hRestEq]
      have hIn : (x :: u).contains x = true := by simp
      rw [hIn]
      cases u.contains x <;> simp <;> omega
    · have hSame : (cand :: u).contains x = u.contains x := by
        have hMem : (x ∈ cand :: u) ↔ (x ∈ u) := by simp [hEq]
        simp [hMem]
      simp only [List.filter_cons, hSame]
      have hRec := ih hNodupRest
      cases hU : u.contains x
      · simp only [Bool.false_eq_true, ↓reduceIte]; exact hRec
      · simp only [↓reduceIte, List.length_cons]; omega

/-- Theorem 3a: `admitDisruption` is idempotent on already-unavailable hosts. -/
theorem admit_disruption_idempotent
    (budgets : List FleetDisruptionBudget)
    (alreadyUnavailable : List String)
    (candidateHost : String)
    (hAlready : alreadyUnavailable.contains candidateHost = true) :
    admitDisruption budgets alreadyUnavailable candidateHost = true := by
  unfold admitDisruption
  rw [hAlready]
  rfl

/-- Theorem 3b: FDB Quorum Preservation — if `admitDisruption` admits disrupting
    a fresh `candidateHost`, then for every applicable budget (with unique host list),
    disrupting `candidateHost` keeps unavailable count `≤ maxUnavailable`. -/
theorem admit_disruption_preserves_quorum
    (budgets : List FleetDisruptionBudget)
    (alreadyUnavailable : List String)
    (candidateHost : String)
    (hFresh : alreadyUnavailable.contains candidateHost = false)
    (hAdmit : admitDisruption budgets alreadyUnavailable candidateHost = true)
    (b : FleetDisruptionBudget)
    (hbMem : b ∈ budgets)
    (hbNodup : b.hosts.Nodup)
    (hbHasCand : b.hosts.contains candidateHost = true) :
    unavailableCount b (candidateHost :: alreadyUnavailable) ≤ b.maxUnavailable := by
  unfold admitDisruption at hAdmit
  rw [hFresh] at hAdmit
  simp only [Bool.false_eq_true, ↓reduceIte, List.all_eq_true] at hAdmit
  have hbCond := hAdmit b hbMem
  rw [hbHasCand] at hbCond
  simp only [Bool.not_true, Bool.false_or, decide_eq_true_eq] at hbCond
  unfold unavailableCount at hbCond ⊢
  have hStep := filter_contains_cons_le b.hosts alreadyUnavailable candidateHost hbNodup
  omega

/-! ## Section 2: Finalizer Terminal Safety -/

/-- Mirror of `kiln_fleet_core::finalizers::FinalizerKey`. -/
inductive FinalizerKey where
  | WorktreePruned
  | ClaimReleased
  | HerdrPaneClosed
  | GuestStopped
  | ArtifactFlushed
  deriving DecidableEq, Repr

/-- Mirror of `kiln_fleet_core::finalizers::TargetOutcome`. -/
inductive TargetOutcome where
  | Succeeded
  | Failed
  | Cancelled
  deriving DecidableEq, Repr

/-- Mirror of `kiln_fleet_core::finalizers::AttemptLifecyclePhase`. -/
inductive AttemptLifecyclePhase where
  | Running
  | Terminating (target : TargetOutcome) (startedMs : Nat)
  | FinalizerStuck (target : TargetOutcome) (stuckKey : FinalizerKey)
  | Terminal (outcome : TargetOutcome) (completedMs : Nat) (forceCleared : Bool)
  deriving DecidableEq, Repr

/-- Mirror of `kiln_fleet_core::finalizers::ForceClearAudit`. -/
structure ForceClearAudit where
  key : FinalizerKey
  operator : String
  reason : String
  clearedMs : Nat
  deriving DecidableEq, Repr

/-- Pure state tracked for one attempt's lifecycle finalizers. -/
structure FinalizerState where
  phase : AttemptLifecyclePhase
  pending : List FinalizerKey
  attempts : FinalizerKey → Nat
  forceClearAudit : Option ForceClearAudit

/-- Mirror of `kiln_fleet_core::finalizers::FinalizerCommand`. -/
inductive FinalizerCommand where
  | Attach (key : FinalizerKey)
  | RequestFinish (target : TargetOutcome) (nowMs : Nat)
  | Complete (key : FinalizerKey) (nowMs : Nat)
  | FailAttempt (key : FinalizerKey) (nowMs : Nat)
  | OperatorForceClear (key : FinalizerKey) (operator reason : String) (nowMs : Nat)

/-- Initial fresh attempt lifecycle in `Running`. -/
def FinalizerState.initial : FinalizerState :=
  { phase := AttemptLifecyclePhase.Running
  , pending := []
  , attempts := fun _ => 0
  , forceClearAudit := none }

/-- Terminal safety invariant:
    1. If in `Terminal` with `forceCleared = false`, `pending` MUST be empty.
    2. If in `Terminal` with `forceCleared = true`, `pending` MUST be empty AND
       a non-empty `ForceClearAudit` record MUST be present.
    3. Every finalizer key's failed attempt counter is bounded by `MAX_FINALIZER_ATTEMPTS`. -/
def FinalizerSafe (s : FinalizerState) : Prop :=
  (∀ outcome completedMs forceCleared,
    s.phase = AttemptLifecyclePhase.Terminal outcome completedMs forceCleared →
      s.pending = [] ∧ (forceCleared = true → s.forceClearAudit.isSome = true)) ∧
  (∀ k, s.attempts k ≤ MAX_FINALIZER_ATTEMPTS)

/-- Pure state transition mirroring `kiln_fleet_core::finalizers::step_finalizers`. -/
def stepFinalizers (s : FinalizerState) (cmd : FinalizerCommand) : Option FinalizerState :=
  match cmd with
  | FinalizerCommand.Attach key =>
      match s.phase with
      | AttemptLifecyclePhase.Running =>
          let nextPending := if s.pending.contains key then s.pending else key :: s.pending
          some { s with pending := nextPending }
      | _ => none
  | FinalizerCommand.RequestFinish target nowMs =>
      match s.phase with
      | AttemptLifecyclePhase.Running =>
          if s.pending.isEmpty then
            some { s with phase := AttemptLifecyclePhase.Terminal target nowMs false }
          else
            some { s with phase := AttemptLifecyclePhase.Terminating target nowMs }
      | _ => some s
  | FinalizerCommand.Complete key nowMs =>
      match s.phase with
      | AttemptLifecyclePhase.Terminating target _ =>
          if s.pending.contains key then
            let remaining := s.pending.filter (fun k => k != key)
            let nextPhase :=
              if remaining.isEmpty then
                AttemptLifecyclePhase.Terminal target nowMs s.forceClearAudit.isSome
              else
                s.phase
            some { s with phase := nextPhase, pending := remaining }
          else
            none
      | AttemptLifecyclePhase.FinalizerStuck target stuckKey =>
          if s.pending.contains key then
            let remaining := s.pending.filter (fun k => k != key)
            let nextPhase :=
              if remaining.isEmpty then
                AttemptLifecyclePhase.Terminal target nowMs s.forceClearAudit.isSome
              else if key == stuckKey then
                AttemptLifecyclePhase.Terminating target nowMs
              else
                s.phase
            some { s with phase := nextPhase, pending := remaining }
          else
            none
      | _ => none
  | FinalizerCommand.FailAttempt key _ =>
      match s.phase with
      | AttemptLifecyclePhase.Terminating target _ =>
          if s.pending.contains key then
            let nextCount := min (s.attempts key + 1) MAX_FINALIZER_ATTEMPTS
            let nextAttempts := fun k => if k == key then nextCount else s.attempts k
            let nextPhase :=
              if nextCount < MAX_FINALIZER_ATTEMPTS then
                s.phase
              else
                AttemptLifecyclePhase.FinalizerStuck target key
            some { s with phase := nextPhase, attempts := nextAttempts }
          else
            none
      | _ => none
  | FinalizerCommand.OperatorForceClear key operator reason nowMs =>
      if operator.isEmpty || reason.isEmpty then
        none
      else
        match s.phase with
        | AttemptLifecyclePhase.Terminating target _
        | AttemptLifecyclePhase.FinalizerStuck target _ =>
            if s.pending.contains key then
              let remaining := s.pending.filter (fun k => k != key)
              let audit := some { key, operator, reason, clearedMs := nowMs }
              let nextPhase :=
                if remaining.isEmpty then
                  AttemptLifecyclePhase.Terminal target nowMs true
                else
                  AttemptLifecyclePhase.Terminating target nowMs
              some { s with phase := nextPhase, pending := remaining, forceClearAudit := audit }
            else
              none
        | _ => none

/-- Initial state satisfies `FinalizerSafe`. -/
theorem initial_finalizer_safe : FinalizerSafe FinalizerState.initial := by
  refine ⟨?_, ?_⟩
  · intro _ _ _ h
    simp [FinalizerState.initial] at h
  · intro _
    simp [FinalizerState.initial, MAX_FINALIZER_ATTEMPTS]

/-- Theorem 4: Finalizer Terminal Safety & Attempt Bound Preservation across all commands. -/
theorem step_finalizers_preserves_safety
    (s next : FinalizerState) (cmd : FinalizerCommand)
    (hSafe : FinalizerSafe s)
    (hStep : stepFinalizers s cmd = some next) :
    FinalizerSafe next := by
  rcases hSafe with ⟨hTerm, hBound⟩
  cases cmd with
  | Attach key =>
    unfold stepFinalizers at hStep
    cases hp : s.phase with
    | Running =>
      rw [hp] at hStep
      injection hStep with hNext
      subst hNext
      refine ⟨?_, hBound⟩
      intro _ _ _ hEq
      simp at hEq
    | Terminating _ _ | FinalizerStuck _ _ | Terminal _ _ _ =>
      rw [hp] at hStep; contradiction
  | RequestFinish target nowMs =>
    unfold stepFinalizers at hStep
    cases hp : s.phase with
    | Running =>
      rw [hp] at hStep
      by_cases hEmpty : s.pending.isEmpty = true
      · simp only [hEmpty, ↓reduceIte] at hStep
        injection hStep with hNext
        subst hNext
        refine ⟨?_, hBound⟩
        intro o cm fc hEq
        injection hEq with _ _ hFc
        have hNil : s.pending = [] := List.isEmpty_iff.mp hEmpty
        exact ⟨hNil, fun hT => by rw [← hFc] at hT; contradiction⟩
      · simp only [hEmpty] at hStep
        injection hStep with hNext
        subst hNext
        refine ⟨?_, hBound⟩
        intro _ _ _ hEq; contradiction
    | Terminating _ _ | FinalizerStuck _ _ | Terminal _ _ _ =>
      rw [hp] at hStep
      injection hStep with hNext
      subst hNext
      exact ⟨hTerm, hBound⟩
  | Complete key nowMs =>
    unfold stepFinalizers at hStep
    cases hp : s.phase with
    | Running | Terminal _ _ _ =>
      rw [hp] at hStep; contradiction
    | Terminating target startedMs =>
      rw [hp] at hStep
      by_cases hIn : s.pending.contains key = true
      · simp only [hIn, ↓reduceIte] at hStep
        injection hStep with hNext
        subst hNext
        refine ⟨?_, hBound⟩
        intro o cm fc hEq
        dsimp only at hEq
        split at hEq
        · rename_i hRemEmpty
          injection hEq with _ _ hFc
          refine ⟨List.isEmpty_iff.mp hRemEmpty, ?_⟩
          intro hT
          rw [← hFc] at hT
          exact hT
        · contradiction
      · simp only [hIn] at hStep; contradiction
    | FinalizerStuck target stuckKey =>
      rw [hp] at hStep
      by_cases hIn : s.pending.contains key = true
      · simp only [hIn, ↓reduceIte] at hStep
        injection hStep with hNext
        subst hNext
        refine ⟨?_, hBound⟩
        intro o cm fc hEq
        dsimp only at hEq
        split at hEq
        · rename_i hRemEmpty
          injection hEq with _ _ hFc
          refine ⟨List.isEmpty_iff.mp hRemEmpty, ?_⟩
          intro hT
          rw [← hFc] at hT
          exact hT
        · split at hEq
          · contradiction
          · contradiction
      · simp only [hIn] at hStep; contradiction
  | FailAttempt key nowMs =>
    unfold stepFinalizers at hStep
    cases hp : s.phase with
    | Running | FinalizerStuck _ _ | Terminal _ _ _ =>
      rw [hp] at hStep; contradiction
    | Terminating target startedMs =>
      rw [hp] at hStep
      by_cases hIn : s.pending.contains key = true
      · simp only [hIn, ↓reduceIte] at hStep
        injection hStep with hNext
        subst hNext
        refine ⟨?_, ?_⟩
        · intro _ _ _ hEq
          dsimp only at hEq
          split at hEq
          · contradiction
          · contradiction
        · intro k
          dsimp only
          by_cases hk : (k == key) = true
          · simp [hk, Nat.min_le_right]
          · simp [hk, hBound k]
      · simp only [hIn] at hStep; contradiction
  | OperatorForceClear key operator reason nowMs =>
    unfold stepFinalizers at hStep
    by_cases hBad : (operator.isEmpty || reason.isEmpty) = true
    · simp only [hBad, ↓reduceIte] at hStep; contradiction
    · simp only [hBad] at hStep
      cases hp : s.phase with
      | Running | Terminal _ _ _ =>
        rw [hp] at hStep; contradiction
      | Terminating target _ =>
        rw [hp] at hStep
        by_cases hIn : s.pending.contains key = true
        · simp only [hIn, ↓reduceIte] at hStep
          injection hStep with hNext
          subst hNext
          refine ⟨?_, hBound⟩
          intro o cm fc hEq
          dsimp only at hEq
          split at hEq
          · rename_i hRemEmpty
            exact ⟨List.isEmpty_iff.mp hRemEmpty, fun _ => rfl⟩
          · contradiction
        · simp only [hIn] at hStep; contradiction
      | FinalizerStuck target _ =>
        rw [hp] at hStep
        by_cases hIn : s.pending.contains key = true
        · simp only [hIn, ↓reduceIte] at hStep
          injection hStep with hNext
          subst hNext
          refine ⟨?_, hBound⟩
          intro o cm fc hEq
          dsimp only at hEq
          split at hEq
          · rename_i hRemEmpty
            exact ⟨List.isEmpty_iff.mp hRemEmpty, fun _ => rfl⟩
          · contradiction
        · simp only [hIn] at hStep; contradiction

end Kiln.Vermilion.FdbAndFinalizers
