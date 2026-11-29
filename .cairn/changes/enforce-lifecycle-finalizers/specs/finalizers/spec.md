# Lifecycle Finalizers Specification Delta

## Purpose

Guarantee deterministic cleanup of worktrees, claims, Herdr panes, and microVM guests before attempts reach terminal completion.

## ADDED Requirements

### Requirement: Attempts with pending finalizers transition through Terminating before completion

r[kiln.fleet.finalizers.gate] Any attempt with one or more attached finalizers MUST enter `Terminating` upon work completion and MUST NOT transition to `Succeeded`, `Failed`, or `Cancelled` until every finalizer is cleared.

#### Scenario: Work completion with active worktree and claim finalizers holds in Terminating

r[kiln.fleet.finalizers.hold]
- GIVEN an active attempt carries `["kiln.claim/released", "kiln.worktree/pruned"]`
- WHEN the worker reports `Succeeded`
- THEN the attempt enters `Terminating(target=Succeeded)` and emits cleanup effects for both finalizers
- AND only after both finalizers acknowledge completion does the attempt transition to `Succeeded`

### Requirement: Finalizer retries are bounded and surface stuck cleanup explicitly

r[kiln.fleet.finalizers.retry] Transient finalizer shell failures MUST retry up to a named bound (`MAX_FINALIZER_ATTEMPTS`) and surface `FinalizerStuck` rather than looping infinitely or silently dropping the finalizer.

#### Scenario: Persistent worktree removal error surfaces FinalizerStuck

r[kiln.fleet.finalizers.stuck]
- GIVEN `kiln.worktree/pruned` fails `MAX_FINALIZER_ATTEMPTS` consecutive times
- WHEN the final failure is recorded
- THEN the attempt remains non-terminal in `FinalizerStuck` and emits an operator alert without deleting dirty files
