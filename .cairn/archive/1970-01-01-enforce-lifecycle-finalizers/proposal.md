## Why

Completed, failed, and cancelled agent attempts routinely leave behind orphaned git worktrees (we recently audited 591 secondary worktrees across 67 repos), lingering Herdr panes, stopped-but-uncollected microVM guests, and unreleased Kiln claims. Adopting Kubernetes-style lifecycle finalizers in `kiln-core` ensures no attempt or task can reach terminal `Completed`/`Deleted` state until every attached resource cleanup has been confirmed.

## What Changes

- Add a pure `FinalizerSet` and `Terminating` lifecycle phase to `kiln-core::fleet` attempts and implementation runs (`no_std + alloc`).
- Define canonical finalizer keys: `kiln.worktree/pruned`, `kiln.herdr/pane-closed`, `kiln.guest/stopped`, `kiln.claim/released`, `kiln.artifact/flushed`.
- Prevent transitions from `Terminating` to `Completed`/`Failed`/`Cancelled` while any finalizer remains unsatisfied; emit explicit `Effect::RunFinalizer { attempt, key }` shell effects with bounded retry policy.
- Integrate `onix-worktree-gc` and `kiln-fleet` claim release into the shell finalizer runner so cleanup is deterministic and auditable.

## Impact

- **Crates**: `crates/kiln-core/src/fleet/`, `crates/kiln-fleet/src/`, `crates/kiln-implementer/src/`.
- **Core/Shell boundary**: Pure core decides when an attempt enters `Terminating`, which finalizer effects to request, and when all finalizers are cleared; shells execute worktree removal, pane teardown, guest stop, and claim release.
- **Testing**: Exhaustive BFS state-machine proof verifying no terminal state is reachable with pending finalizers, idempotent duplicate finalizer removal, retry backoff on transient shell failure, and operator force-clear audit path.
