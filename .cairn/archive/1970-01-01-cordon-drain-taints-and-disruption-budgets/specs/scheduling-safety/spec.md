# Cordon, Drain, Taints, and Fleet Disruption Budgets Specification Delta

## Purpose

Prevent deployment disruptions and specialized-hardware contention by adding pure cordon/drain, taint/toleration scheduling, and Fleet Disruption Budgets to `kiln-core::fleet`.

## ADDED Requirements

### Requirement: Cordoned machines refuse new work dispatch while draining active attempts

r[kiln.fleet.cordon.no_schedule] A cordoned machine MUST NOT be selected by the pure fleet dispatcher for new work attempts, while preserving existing active attempts until they complete or reach `drain_deadline_ms`.

#### Scenario: Dispatcher skips cordoned machine even with idle slots

r[kiln.fleet.cordon.skip]
- GIVEN `aspen3` has 2 free slots and is marked `Cordoned`
- WHEN the pure fleet dispatcher selects placement for a queued work item
- THEN `aspen3` is excluded with reason `machine_cordoned`

### Requirement: Taints restrict placement to matching tolerations

r[kiln.fleet.taints.match] A machine carrying a `NoSchedule` taint MUST reject work items lacking a matching toleration (`Equal` or `Exists`), and a `NoExecute` taint MUST emit eviction effects for running non-tolerating attempts.

#### Scenario: Untolerated hardware taint blocks generic work

r[kiln.fleet.taints.reject]
- GIVEN `britton-desktop` carries `hardware=tenstorrent:NoSchedule`
- WHEN a generic work item without a `hardware=tenstorrent` toleration is scheduled
- THEN placement on `britton-desktop` is rejected

### Requirement: Fleet Disruption Budgets block concurrent quorum-breaking disruptions

r[kiln.fleet.fdb.admit] Whole-machine claims and cordon requests MUST pass all applicable Fleet Disruption Budgets before mutating state, rejecting any request that would push unavailable hosts above `max_unavailable`.

#### Scenario: Second concurrent disruption in a max_unavailable=1 group is rejected

r[kiln.fleet.fdb.reject]
- GIVEN budget `aspen-agents` covers `["aspen1", "aspen3"]` with `max_unavailable = 1` and `aspen3` is already cordoned
- WHEN a caller requests a whole-machine claim or cordon on `aspen1`
- THEN Kiln rejects the request with `fleet_disruption_budget_exceeded` (HTTP `409`)
