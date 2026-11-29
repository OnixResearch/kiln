## Pure Finalizer State Machine (`kiln-core::fleet`)

- Every attempt carries `finalizers: BTreeSet<FinalizerKey>` populated deterministically when resources are allocated (e.g., acquiring a claim adds `kiln.claim/released`; creating a worktree adds `kiln.worktree/pruned`).
- When an attempt finishes work (success, error, cancellation, or timeout), it enters `AttemptPhase::Terminating { target_outcome, started_ms, attempts_by_key }` instead of transitioning directly to a terminal phase whenever `!finalizers.is_empty()`.
- Pure reducer `complete_finalizer(attempt, key, outcome, now_ms)`:
  - On `Ok`: removes `key` from `finalizers` (idempotent if already removed). When `finalizers.is_empty()`, atomically transitions to `target_outcome`.
  - On `Err(retryable)`: increments per-key attempt count and schedules bounded exponential retry up to `MAX_FINALIZER_ATTEMPTS`.
  - On exhausted retries: marks `FinalizerStuck { key, last_error }` (visible in Cockpit alerts and operator overrideable with explicit audit reason) without silently leaking the resource.

## Invariants

- **F1 (No Silent Leak)**: No attempt may enter a terminal phase (`Succeeded | Failed | Cancelled`) while `finalizers` is non-empty unless an explicit `OperatorForceClear` audit event was recorded.
- **F2 (Idempotency)**: Replaying `CompleteFinalizer(key)` or `AttachFinalizer(key)` produces identical state and zero duplicate side effects.
