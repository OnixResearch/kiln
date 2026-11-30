# ResourceVersion List-Watch and Validating Admission Specification Delta

## Purpose

Provide O(1) lossless incremental state streaming (`resourceVersion` + `Bookmark`) and one unified pure validating admission boundary for all Kiln Fleet mutations.

## ADDED Requirements

### Requirement: Fleet mutations advance a monotonic resourceVersion and serve lossless watch slices

r[kiln.fleet.watch.monotonic] Every committed fleet mutation MUST increment `head_rv` by exactly 1 and append one `WatchEvent` to the bounded watch log; `watch_since(cursor_rv)` MUST return all events strictly after `cursor_rv` without gaps, or `TooOld` when `cursor_rv` has been evicted.

#### Scenario: Reconnecting client resumes cleanly from Bookmark cursor

r[kiln.fleet.watch.resume]
- GIVEN a watch client received `Bookmark(rv = 120)` and disconnected while events `121..=123` committed
- WHEN the client reconnects with `?since=120`
- THEN it receives events `121`, `122`, `123` in strict ascending order without requiring a full snapshot reload

#### Scenario: Evicted cursor returns 410 resync_required

r[kiln.fleet.watch.too_old]
- GIVEN the watch ring retains `rv = 500..=4595`
- WHEN a client requests `?since=100`
- THEN `kiln-fleet` returns HTTP `410` (`resync_required`) with `current_head_rv = 4595`

### Requirement: All fleet mutations pass synchronous pure validating admission before side effects

r[kiln.fleet.admission.pipeline] Every mutating fleet command MUST pass `admit_mutation` before mutating state or emitting shell effects, enforcing bounds, optional `expected_resource_version` CAS, safety invariants, and policy checks.

#### Scenario: Admission failure emits zero effects and leaves head_rv unchanged

r[kiln.fleet.admission.deny]
- GIVEN fleet state is at `head_rv = 42`
- WHEN a mutation fails CAS, disruption budget, or policy admission
- THEN `admit_mutation` returns `Err(AdmissionRejection)`, `head_rv` remains `42`, and zero shell effects are emitted
