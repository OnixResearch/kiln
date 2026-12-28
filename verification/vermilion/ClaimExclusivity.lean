/-
  Vermilion Formal Specification & Machine-Checked Proofs (Lean 4)
  Model 1: Kiln Fleet Claim Exclusivity & Monotonic Fence / Watch RV Progression

  Rust correspondence anchors (`crates/kiln-fleet-core/src/`):
    - `MAX_WATCH_RING_EVENTS = 4096`
    - `ClaimState`: `Open`, `Released`, `Expired`
-/

namespace Kiln.Vermilion.Claims

/-- Rust correspondence constant: `kiln_fleet_core::watch::MAX_WATCH_RING_EVENTS`. -/
def MAX_WATCH_RING_EVENTS : Nat := 4096

/-- Mirror of `kiln_fleet_core::claims::ClaimState`. -/
inductive ClaimState where
  | Open
  | Released
  | Expired
  deriving DecidableEq, Repr

/-- Target/path claim scope. -/
structure ClaimScope where
  target : String
  path : String
  deriving DecidableEq, Repr

/-- Pure scope overlap predicate: same target and equal or prefix/whole-repo (`.`) path. -/
def pathOverlaps (a b : String) : Bool :=
  a == b || a == "." || b == "." || a.startsWith (b ++ "/") || b.startsWith (a ++ "/")

def scopesOverlap (s1 s2 : ClaimScope) : Bool :=
  s1.target == s2.target && pathOverlaps s1.path s2.path

/-- Mirror of `kiln_fleet_core::claims::FleetClaim`. -/
structure FleetClaim where
  id : Nat
  session : String
  scope : ClaimScope
  fence : Nat
  expiresMs : Nat
  state : ClaimState
  deriving DecidableEq, Repr

/-- Safety invariant: no two `Open` claims held by distinct sessions overlap. -/
def ClaimExclusive (claims : List FleetClaim) : Prop :=
  ∀ c1 c2, c1 ∈ claims → c2 ∈ claims →
    c1.state = ClaimState.Open →
    c2.state = ClaimState.Open →
    c1.session ≠ c2.session →
    scopesOverlap c1.scope c2.scope = false

/-- Conflict check performed before admitting a new claim. -/
def hasConflict (claims : List FleetClaim) (session : String) (scope : ClaimScope) : Bool :=
  claims.any (fun c =>
    c.state == ClaimState.Open &&
    c.session != session &&
    scopesOverlap c.scope scope)

/-- Symmetry of `pathOverlaps`. -/
theorem pathOverlaps_symm (a b : String) : pathOverlaps a b = pathOverlaps b a := by
  unfold pathOverlaps
  by_cases h1 : a = b
  · subst h1; simp
  · have h1' : b ≠ a := Ne.symm h1
    by_cases h2 : a = "."
    · subst h2; simp
    · by_cases h3 : b = "."
      · subst h3; simp
      · have hEq1 : (a == b) = false := beq_false_of_ne h1
        have hEq2 : (b == a) = false := beq_false_of_ne h1'
        have hDot1 : (a == ".") = false := beq_false_of_ne h2
        have hDot2 : (b == ".") = false := beq_false_of_ne h3
        simp [hEq1, hEq2, hDot1, hDot2, Bool.or_comm]

/-- Symmetry of `scopesOverlap`. -/
theorem scopesOverlap_symm (s1 s2 : ClaimScope) :
    scopesOverlap s1 s2 = scopesOverlap s2 s1 := by
  unfold scopesOverlap
  by_cases ht : s1.target = s2.target
  · simp [ht, pathOverlaps_symm]
  · have ht' : s2.target ≠ s1.target := Ne.symm ht
    have h1 : (s1.target == s2.target) = false := beq_false_of_ne ht
    have h2 : (s2.target == s1.target) = false := beq_false_of_ne ht'
    simp [h1, h2]

/-- Pure claim acquisition transition. -/
def acquireClaim
    (claims : List FleetClaim)
    (id : Nat)
    (session : String)
    (scope : ClaimScope)
    (fence : Nat)
    (expiresMs : Nat) : Option (List FleetClaim) :=
  if hasConflict claims session scope then
    none
  else
    some ({ id, session, scope, fence, expiresMs, state := ClaimState.Open } :: claims)

/-- Theorem 1: `acquireClaim` preserves `ClaimExclusive` on every admitted claim. -/
theorem acquire_preserves_exclusivity
    (claims : List FleetClaim)
    (id : Nat) (session : String) (scope : ClaimScope) (fence expiresMs : Nat)
    (next : List FleetClaim)
    (hInv : ClaimExclusive claims)
    (hAcq : acquireClaim claims id session scope fence expiresMs = some next) :
    ClaimExclusive next := by
  unfold acquireClaim at hAcq
  split at hAcq
  · contradiction
  · rename_i hNoConflict
    injection hAcq with hNext
    subst hNext
    have hAllClear : ∀ c ∈ claims,
        !(c.state == ClaimState.Open && c.session != session && scopesOverlap c.scope scope) := by
      intro c hc
      have hFalse : hasConflict claims session scope = false := by
        cases h : hasConflict claims session scope
        · rfl
        · exact absurd h hNoConflict
      unfold hasConflict at hFalse
      rw [List.any_eq_false] at hFalse
      have := hFalse c hc
      simp [this]
    intro c1 c2 hc1 hc2 hs1 hs2 hDiffSess
    simp only [List.mem_cons] at hc1 hc2
    rcases hc1 with rfl | hc1'
    · rcases hc2 with rfl | hc2'
      · exact absurd rfl hDiffSess
      · have hClr := hAllClear c2 hc2'
        have hSessNe : (c2.session != session) = true := by
          simp [Ne.symm hDiffSess]
        rw [hs2] at hClr
        simp [hSessNe] at hClr
        rw [scopesOverlap_symm]
        exact hClr
    · rcases hc2 with rfl | hc2'
      · have hClr := hAllClear c1 hc1'
        have hSessNe : (c1.session != session) = true := by
          simp [hDiffSess]
        rw [hs1] at hClr
        simp [hSessNe] at hClr
        exact hClr
      · exact hInv c1 c2 hc1' hc2' hs1 hs2 hDiffSess

/-- Pure claim renewal: requires `Open` and exact matching `fence`, advancing `fence` by 1. -/
def renewClaim (c : FleetClaim) (providedFence newExpiresMs : Nat) : FleetClaim :=
  if c.state == ClaimState.Open && c.fence == providedFence then
    { c with fence := c.fence + 1, expiresMs := newExpiresMs }
  else
    c

/-- Pure claim release: requires `Open` and exact matching `fence`, advancing `fence` by 1. -/
def releaseClaim (c : FleetClaim) (providedFence : Nat) : FleetClaim :=
  if c.state == ClaimState.Open && c.fence == providedFence then
    { c with fence := c.fence + 1, state := ClaimState.Released }
  else
    c

/-- Theorem 2a: Valid claim renewal strictly increases `fence`. -/
theorem renew_strictly_increases_fence
    (c : FleetClaim) (newExpiresMs : Nat)
    (hOpen : c.state = ClaimState.Open) :
    (renewClaim c c.fence newExpiresMs).fence > c.fence := by
  unfold renewClaim
  simp [hOpen]

/-- Theorem 2b: Stale-fence renewal leaves the claim completely unchanged. -/
theorem stale_fence_renew_leaves_state_unchanged
    (c : FleetClaim) (staleFence newExpiresMs : Nat)
    (hStale : staleFence ≠ c.fence) :
    renewClaim c staleFence newExpiresMs = c := by
  unfold renewClaim
  have hNe : (c.fence == staleFence) = false := by
    simp [Ne.symm hStale]
  simp [hNe]

/-- Theorem 2c: Valid claim release strictly increases `fence` and transitions to `Released`. -/
theorem release_strictly_increases_fence
    (c : FleetClaim)
    (hOpen : c.state = ClaimState.Open) :
    (releaseClaim c c.fence).fence > c.fence ∧
    (releaseClaim c c.fence).state = ClaimState.Released := by
  unfold releaseClaim
  simp [hOpen]

/-- Theorem 2d: Stale-fence release leaves the claim completely unchanged. -/
theorem stale_fence_release_leaves_state_unchanged
    (c : FleetClaim) (staleFence : Nat)
    (hStale : staleFence ≠ c.fence) :
    releaseClaim c staleFence = c := by
  unfold releaseClaim
  have hNe : (c.fence == staleFence) = false := by
    simp [Ne.symm hStale]
  simp [hNe]

/-- Pure lease expiry preserves `ClaimExclusive` (expiring claims can only remove `Open` claims). -/
def expireClaim (nowMs : Nat) (c : FleetClaim) : FleetClaim :=
  if c.state == ClaimState.Open && c.expiresMs ≤ nowMs then
    { c with state := ClaimState.Expired }
  else
    c

def expireClaims (nowMs : Nat) (claims : List FleetClaim) : List FleetClaim :=
  claims.map (expireClaim nowMs)

theorem expire_preserves_exclusivity
    (nowMs : Nat) (claims : List FleetClaim)
    (hInv : ClaimExclusive claims) :
    ClaimExclusive (expireClaims nowMs claims) := by
  intro c1 c2 hc1 hc2 hs1 hs2 hDiff
  unfold expireClaims at hc1 hc2
  rw [List.mem_map] at hc1 hc2
  rcases hc1 with ⟨o1, ho1, rfl⟩
  rcases hc2 with ⟨o2, ho2, rfl⟩
  have hKeep : ∀ o, (expireClaim nowMs o).state = ClaimState.Open →
      o.state = ClaimState.Open ∧ (expireClaim nowMs o) = o := by
    intro o hOpen
    unfold expireClaim at hOpen ⊢
    split at hOpen
    · simp at hOpen
    · rename_i hCond
      exact ⟨hOpen, by simp [hCond]⟩
  have ⟨ho1Open, heq1⟩ := hKeep o1 hs1
  have ⟨ho2Open, heq2⟩ := hKeep o2 hs2
  rw [heq1, heq2] at hDiff ⊢
  exact hInv o1 o2 ho1 ho2 ho1Open ho2Open hDiff

/-- Bounded monotonic watch ring mirroring `kiln_fleet_core::watch::WatchRing`. -/
structure WatchRing where
  headRv : Nat
  capacity : Nat
  events : List Nat
  deriving DecidableEq, Repr

def WatchRingBounded (r : WatchRing) : Prop :=
  r.capacity ≤ MAX_WATCH_RING_EVENTS ∧ r.events.length ≤ r.capacity

def appendWatchEvent (r : WatchRing) : WatchRing :=
  let nextRv := r.headRv + 1
  let boundedCap := min r.capacity MAX_WATCH_RING_EVENTS
  let appended := r.events ++ [nextRv]
  let trimmed := if appended.length ≤ boundedCap then appended else appended.drop (appended.length - boundedCap)
  { headRv := nextRv, capacity := boundedCap, events := trimmed }

/-- Theorem 2e: Watch append strictly increases `headRv` and preserves `MAX_WATCH_RING_EVENTS` bound. -/
theorem watch_append_strictly_increases_rv_and_bounded (r : WatchRing) :
    (appendWatchEvent r).headRv > r.headRv ∧
    WatchRingBounded (appendWatchEvent r) := by
  unfold appendWatchEvent WatchRingBounded
  dsimp only
  refine ⟨by omega, ?_, ?_⟩
  · exact Nat.min_le_right r.capacity MAX_WATCH_RING_EVENTS
  · split
    · assumption
    · rw [List.length_drop]
      omega

end Kiln.Vermilion.Claims
