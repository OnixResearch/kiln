# Migration Bridge Specification

## Purpose

Defines the `migration-bridge` capability.

## Requirements

### Requirement: Bound VM migration bridge plan

r[kiln.hosted.bridge.plan] A VM-specific migration bridge MUST bind the exact
operation, session, attempt/fence and checkpoint-manifest identity; source and
target placements; authenticated source and target endpoint public keys;
protected absolute Unix sockets; protocol generation; precopy memory mode; one
connection; and positive stream/deadline bounds. Admission MUST refuse stale or
crossed bindings, zero/equal endpoints, same-host or non-advancing placements,
unsafe sockets, postcopy or unsupported modes, multiple connections and bounds
over their named limits. Admission MUST NOT claim transfer, verification,
placement commit, resume or cleanup.

#### Scenario: Exact bridge is admitted

r[kiln.hosted.bridge.plan.scenario.admit]
- GIVEN exact operation, endpoints, sockets, checkpoint, placements and protocol generation
- WHEN bridge admission runs
- THEN one deterministic bridge identity MUST be produced

#### Scenario: Wrong peer or unsupported mode is refused

r[kiln.hosted.bridge.plan.scenario.refused]
- GIVEN a wrong endpoint/socket/protocol, a stale placement, an escaping socket or more than one connection
- WHEN bridge admission runs
- THEN it MUST fail before any transport

### Requirement: Migration bytes cross hosts only over Aspen's direct-stream profile

r[kiln.hosted.bridge.direct]
The migration bridge MUST carry one admitted plan's Cloud Hypervisor precopy byte stream between protected local Unix sockets only through Aspen's admitted direct-stream profile and its `ProtectedSocketService` port. Both hosts MUST derive the profile, protocol, bounds, peer bindings and request from the same admitted plan; nothing MAY be copied from a received handoff. Each host's key MUST be the plan's endpoint for its side, and a plan deadline beyond the profile's limit MUST be refused, not shortened. The operation MUST be consumed once, after authenticated peer binding and before the first protected-socket use; every later failure MUST be reported as requiring reconciliation and MUST NOT be replayed. Each protected socket MUST sit in a private service-owned directory, an existing socket MUST NOT be unlinked or reused, and the socket peer MUST be the admitted VMM uid and pid. A delivered receipt MUST require a clean, acknowledged, cleanly closed stream and MUST NOT commit placement, resume the destination or retire the source.

#### Scenario: Admitted plan is delivered

r[kiln.hosted.bridge.direct.scenario.delivered]
- GIVEN both hosts admit the same plan with their own endpoint keys and current authority
- WHEN the source VMM writes into the source socket and the destination VMM answers
- THEN both directions arrive byte-exact, both ends record one consumed operation and a delivered receipt with canonical evidence
- AND neither receipt commits placement

#### Scenario: Crossed or unprotected operation is refused before effects

r[kiln.hosted.bridge.direct.scenario.refused]
- GIVEN a crossed plan, a wrong host key, an oversized deadline, a shared socket directory, an existing source socket, a revoked operation or an already consumed operation
- WHEN the bridge prepares or runs
- THEN it refuses before consumption and opens no protected socket

#### Scenario: Interrupted stream is uncertain

r[kiln.hosted.bridge.direct.scenario.uncertain]
- GIVEN a consumed operation
- WHEN authority is revoked, the operation is cancelled or the socket peer is not the admitted VMM
- THEN both ends report reconciliation required, the unadmitted peer receives no bytes, and the operation cannot run again
