# Octet And Ci Anti Theater Bans Specification

## Purpose

Defines the `octet-and-ci-anti-theater-bans` capability.

## Requirements

### Requirement: Octet statically bans self-hash verification tautologies and self-referential untrusted pubkey verification
r[kiln.octet.ban_self_hash_and_self_referential_pubkey] Kiln's Octet and CI static gates (`nix/checks-octet.nix`, `pre-commit-vein-gate`, `kiln-review-core::merge_train::vein_gate`) MUST enforce two hard cryptographic anti-theater bans with zero unapproved suppressions: (1) BAN passing `blake3::hash(x)` as an `expected_*` digest argument to any verifier operating on the same value `x`, and (2) BAN verifying a cryptographic signature using a public key deserialized from the same untrusted payload struct without passing a non-deserializable `PinnedTrustRoot` newtype. Both bans MUST fail CI with file, line, symbol, and remediation diagnostics.

#### Scenario: Octet rejects self-hash tautology and payload-embedded pubkey verification fixtures
- GIVEN negative Rust fixtures containing (a) `verify_digest(&payload, blake3::hash(&payload))` passed as `expected_hash` and (b) `verify_sig(&untrusted.pubkey, &untrusted.body, &untrusted.sig)` without `PinnedTrustRoot`
- WHEN the Octet anti-theater lint suite executes
- THEN both fixtures MUST fail with non-zero exit codes and distinct rule IDs naming the self-hash tautology and self-referential pubkey violations.

#### Scenario: Verifying against an out-of-band pinned digest and PinnedTrustRoot passes cleanly
- GIVEN production verifier calls comparing `blake3::hash(&payload)` against an independently pinned expected digest and verifying signatures against an out-of-band `&PinnedTrustRoot`
- WHEN the Octet anti-theater lint suite executes
- THEN both calls MUST pass with zero findings and zero lint suppressions.

### Requirement: Octet statically bans .unwrap_or(0) in compiler register/stack-offset tables and raw std::fs / Command::arg on untrusted external paths
r[kiln.octet.ban_unwrap_or_zero_and_raw_fs_command_arg] Kiln's Octet and CI static gates MUST enforce two additional fail-closed safety bans: (3) BAN `.unwrap_or(0)` (and zero-default fallback equivalents) in compiler register-allocation and stack-offset table lookups so missing entries fail closed instead of silently clobbering register 0 or stack offset 0, and (4) BAN raw `std::fs` calls and raw `std::process::Command::arg` / `Command::args` on untrusted external paths or strings outside explicitly audited capability crates (`bounded-tree-cap` and `onix-fleet-wire-core` spawn adapters). The audited allowlist MUST be bounded and ratcheted in `.cairn/quality-ratchet.json`.

#### Scenario: Octet rejects .unwrap_or(0) in register/stack tables and raw std::fs or Command::arg outside audited crates
- GIVEN negative fixtures containing (a) `reg_table.get(&vreg).copied().unwrap_or(0)` in a compiler register/stack-offset module and (b) `std::fs::read(&user_path)` or `Command::new("git").arg(&untrusted_ref)` in an unaudited service crate
- WHEN the Octet anti-theater lint suite executes
- THEN all negative fixtures MUST fail closed with diagnostics directing callers to typed `Result` lookup errors, `bounded-tree-cap`, `SafeAbsPath`, and `ArgvSafe`.

#### Scenario: Typed register-table errors and audited bounded-tree-cap / ArgvSafe callers pass Octet cleanly
- GIVEN a register/stack table returning `Result<u32, RegAllocError>` via `.ok_or(RegAllocError::MissingSlot(vreg))?` and a service crate reading via `bounded-tree-cap` and spawning via `ArgvSafe`
- WHEN the Octet anti-theater lint suite executes
- THEN the check MUST exit 0 with zero findings.

### Requirement: kiln-fleet promotion requires passing production-entrypoint negative DENY integration tests on every security gate
r[kiln.promotion.require_production_entrypoint_negative_deny_tests] `kiln-review-core::merge_train::vein_gate` and `kiln-fleet` rollout promotion checks (`crates/kiln-fleet/src/service/tools/host/verify/rollout_plan.rs`, `crates/kiln-fleet/src/service/cmd/pre_commit_vein_gate.rs`) MUST enforce Ban 5 fail-closed: every security gate introduced or modified in a candidate change MUST have at least one verified negative DENY integration test exercising the real production entrypoint (CLI command handler, HTTP/MCP endpoint, or merge-train/rollout gate entrypoint) with adversarial input and asserting a fail-closed DENY verdict before `kiln-fleet` promotion is allowed. Helper-only unit tests or positive-only test suites MUST NOT satisfy this promotion requirement.

#### Scenario: Security gate with passing production-entrypoint negative DENY integration test is eligible for kiln-fleet promotion
- GIVEN a candidate security gate change accompanied by a verified CI receipt recording a passing integration test that invokes the production HTTP/MCP/CLI entrypoint with tampered or unauthorized input and asserts DENY
- WHEN `kiln-fleet` rollout promotion and `VeinMergeTrainGate` evaluate eligibility
- THEN the anti-theater promotion check MUST pass and bind the negative-DENY test receipt digest into the promotion decision.

#### Scenario: Security gate lacking a production-entrypoint negative DENY test is blocked from kiln-fleet promotion fail-closed
- GIVEN a candidate security gate change whose test suite contains only positive happy-path tests or internal helper unit tests without exercising the production entrypoint's DENY path
- WHEN `kiln-fleet` rollout promotion evaluates eligibility
- THEN promotion MUST deny fail-closed with an explicit missing-production-entrypoint-negative-DENY diagnostic.
