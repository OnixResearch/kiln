# Nickel Configuration, Host Control, Swarm, Memory, and Patchgate Ecosystem Specification Delta

## Purpose

Adopt the OnixResearch and `brittonr` ecosystem crates (`nickel-eval`, `nickel-export`, `quantity-contracts`, `host-control`, `renews`, `herdr`, `mneme`, and `patchgate`) across Kiln's fleet, swarm, memory, and Pijul landing shells while preserving Kiln's pure `no_std + alloc` core boundary and exact-revision invariants.

## ADDED Requirements

### Requirement: Native Nickel evaluation enforces bounded diagnostics

r[kiln.eco.fleet.nickel_eval] `kiln-fleet` and workspace configuration loaders MUST evaluate `.ncl` sources natively through `nickel-eval` with explicit byte, recursion, and diagnostic limits instead of spawning unguarded external `nickel` subprocesses.

#### Scenario: Oversized or cyclic Nickel input fails within diagnostic bounds

r[kiln.eco.fleet.nickel_eval.bounded_diag]
- GIVEN a `.ncl` configuration exceeding `MAX_CONFIG_BYTES` or containing a cyclic evaluation error
- WHEN `nickel-eval` evaluates the configuration during `check-config` or service startup
- THEN evaluation terminates within the configured diagnostic budget and returns a structured Kiln diagnostic without invoking external processes

### Requirement: Deterministic Nickel export manifests prevent fixture JSON drift

r[kiln.eco.fleet.nickel_export] Exported fleet JSON artifacts (including `crates/kiln-fleet/tests/fixtures/fleet.json`) MUST carry a `nickel-export` freshness manifest recording source `.ncl` BLAKE3 digests and the exported JSON BLAKE3 digest, and verification MUST fail when an exported JSON diverges from its `.ncl` source.

#### Scenario: Stale or manually edited fleet.json triggers freshness failure

r[kiln.eco.fleet.nickel_export.stale_fixture]
- GIVEN `config/fleet.ncl` or `config/fixtures/fleet-positive.ncl` has a newer digest than recorded in the companion `nickel-export` manifest for `fleet.json`
- WHEN the configuration freshness check or `kiln-fleet` test gate runs
- THEN verification fails with a manifest drift diagnostic and refuses to accept the stale JSON fixture

### Requirement: Typed quantity contracts replace raw numeric suffixes in fleet.ncl

r[kiln.eco.fleet.quantity_contracts] All duration, byte-budget, and percentage fields in `config/fleet.ncl` and `config/fleet-inventory.ncl` (replacing raw `*_ms`, `*_bytes`, and `*_pct` numbers) MUST be validated via `quantity-contracts` physical/unit contracts with matching bounds enforced in `kiln-fleet::config`.

#### Scenario: Unit mismatch or out-of-bounds value fails contract validation

r[kiln.eco.fleet.quantity_contracts.unit_mismatch]
- GIVEN a fleet configuration specifies a negative duration, an unrecognized unit suffix, or a percentage outside `0..=100`
- WHEN `nickel-eval` and `FleetConfig::validate` evaluate the configuration
- THEN validation rejects the configuration before any service listener, timer, or fleet dispatch starts

### Requirement: Transport-independent host-control contracts replace ad-hoc SSH probes

r[kiln.eco.fleet.host_control] `kiln-fleet/src/telemetry.rs` and `onix-deploy` host-control paths MUST execute bounded host pressure probes and generation switches through transport-independent `host-control` contracts rather than inline `REMOTE_PROBE_SCRIPT` `sh -s` strings, keeping `kiln-adapter-herdr::placement` and `kiln-core::fleet` parsing pure.

#### Scenario: Untrusted host target or oversized response fails closed before execution

r[kiln.eco.fleet.host_control.bounded_reject]
- GIVEN a host-control request names a host absent from the enrolled `HerdrInventory` or yields stdout exceeding `MAX_PRESSURE_PROBE_BYTES`
- WHEN the `host-control` shell adapter admits or reads the operation
- THEN it rejects the request or truncates/fails closed with an explicit diagnostic without mutating fleet scheduling state

### Requirement: Native renews NNTP framing and herdr /v1/watch SSE push replace subprocess polling

r[kiln.eco.fleet.renews_nntp] `kiln-adapter-swarm` MUST communicate over `renews` native NNTP framing instead of spawning `iroh-news` subprocesses per operation, and `herdr` / `SwarmLink` MUST consume `GET /v1/watch` SSE push deltas instead of periodic full-window polling while preserving fail-closed `Unknown` outcome semantics.

#### Scenario: Ambiguous NNTP transport result preserves Unknown without duplicate post

r[kiln.eco.fleet.renews_nntp.unknown_outcome]
- GIVEN `SwarmLink` transmits a claim or release article over `renews` NNTP framing and the transport drops before the server acknowledgment arrives
- WHEN `kiln-adapter-swarm` classifies the post outcome
- THEN it records `PostOutcome::Unknown`, does not automatically re-post, and resolves the message ID on subsequent window reconciliation by `subject`, `From`, and `fence`

#### Scenario: herdr recovers via /v1/snapshot when /v1/watch returns 410 Gone

r[kiln.eco.fleet.herdr_watch_push]
- GIVEN `herdr` is subscribed to `GET /v1/watch?since=<rv>` and its cursor lags behind the server delta ring buffer
- WHEN `kiln-fleet` responds with HTTP `410 Gone` (`resync_required`)
- THEN `herdr` fetches one bounded `GET /v1/snapshot` to re-seed local state and resumes `/v1/watch` from the returned snapshot `rv`

### Requirement: Mneme durable memory export preserves BLAKE3 identities and redacts secrets

r[kiln.eco.fleet.mneme_memory] Kiln shells MAY export decision histories, drift/finalizer postmortems, and Cairn qualification receipts into `mneme` external memory keyed by Kiln BLAKE3 `ContentId`, MUST keep `mneme` dependencies out of `kiln-core`, and MUST redact secrets before persistence.

#### Scenario: Credential-bearing incident data is redacted before mneme persistence

r[kiln.eco.fleet.mneme_memory.secret_redaction]
- GIVEN an incident postmortem or decision record contains a bearer token, SSH key material, or configured secret environment value
- WHEN the `mneme` shell exporter prepares the payload for durable storage
- THEN the pure redaction pass replaces every secret span with a redacted marker (or rejects unredactable secret structs) before any `mneme` write occurs

### Requirement: Patchgate adapter connects to commutative Pijul delta bridge and merge train

r[kiln.eco.fleet.patchgate_train] `kiln-adapter-patchgate` MUST connect to `patchgate`'s commutative Pijul delta bridge and merge-train orchestrator behind `kiln-provider-api`, binding every review and merge-train step to one exact BLAKE3 candidate-set identity (`candidate_root`) and keeping merge authority in collaboration-provider shells.

#### Scenario: Target channel move invalidates prior merge-train approval

r[kiln.eco.fleet.patchgate_train.stale_candidate]
- GIVEN `patchgate` admitted candidate `cand_a` against target state `main_1`
- WHEN the target channel advances to `main_2` or a dependency patch changes before landing completes
- THEN `kiln-core::review` and `kiln-adapter-patchgate` mark the `cand_a` evaluation stale and require a new candidate identity and `patchgate` evaluation prior to landing
