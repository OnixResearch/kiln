# Kamacite Domain Types And Cockpit Dtos Specification

## Purpose

Defines the `kamacite-domain-types-and-cockpit-dtos` capability.

## Requirements

### Requirement: kiln-fleet-core consumes Kamacite vein-generated #![no_std] Rust domain types for mantle_exec and rising_tide_gate
r[kiln.kamacite.vein_generated_mantle_exec_and_rising_tide_types] `crates/kiln-fleet-core/src/mantle_exec.rs` and `crates/kiln-fleet-core/src/rising_tide_gate.rs` MUST consume Kamacite `vein`-generated `#![no_std]` Rust domain types (covering `MantleHostFacts`, `MantleRustCacheEnv`, `BlastRadiusInput`, `TestCachedPlanInput`, `FlakeReplayRecord`, `RemoteArchRoute`, `RolloutRisingTidePolicy`, `RisingTideReceiptSummary`, `RisingTideGateDecision`, `VerificationClass`, and `ReceiptVerdict`) bound to canonical Preserves (`kamacite-preserves-packed-canonical-v2`) identity. Hand-forked duplicate struct definitions MUST be removed, and `kiln-fleet-core` MUST remain strictly `#![no_std]`-compatible with deterministic canonical serialization parity across `kiln`, `aspen`, and `onix-core`.

#### Scenario: Kamacite vein-generated mantle_exec and rising_tide_gate types compile cleanly under #![no_std] and pass fleet gate suites
- GIVEN `kiln-fleet-core::mantle_exec` and `kiln-fleet-core::rising_tide_gate` consuming Kamacite `vein`-generated `#![no_std]` types
- WHEN `cargo check -p kiln-fleet-core --no-default-features`, `cargo test -p kiln-fleet-core`, and `cargo test -p kiln-fleet --lib rollout_plan` run
- THEN all checks MUST pass with zero `std` leakage and bit-identical Preserves BLAKE3 digests against Aspen and `onix-core` golden fixtures.

#### Scenario: Incompatible Kamacite schema field mutation fails compilation immediately
- GIVEN a negative schema-drift fixture removing or changing a required field on `RisingTideReceiptSummary` or `FlakeReplayRecord` in the Kamacite schema
- WHEN `kiln-fleet-core` compiles against the generated bindings
- THEN Rust compilation MUST fail closed at the affected planner/gate callsite rather than silently dropping fields during JSON deserialization.

### Requirement: Kiln exports Kamacite-generated TypeScript cockpit DTOs for kiln-cockpit-gui without JS/TS workspace bloat
r[kiln.kamacite.typescript_cockpit_gui_dto_export] Kiln MUST export deterministic Kamacite-generated TypeScript DTO definitions (`contracts/cockpit-gui-dto/`) derived from `kiln-fleet-core`'s canonical surface, `mantle_exec`, and `rising_tide_gate` schemas for consumption by sibling repository `OnixResearch/kiln-cockpit-gui`. CI MUST enforce a `--check` drift gate verifying the checked-in TypeScript DTO contract matches the pinned Kamacite schemas byte-for-byte, while keeping `OnixResearch/kiln` strictly headless with zero Node/TypeScript runtime dependencies in its build graph.

#### Scenario: TypeScript cockpit DTO export matches Kamacite schemas deterministically
- GIVEN the canonical Kamacite schemas for `kiln-fleet-core` surface frames, `mantle_exec`, and `rising_tide_gate`
- WHEN CI runs the Kamacite TypeScript DTO export `--check` gate
- THEN the generated TypeScript DTO files MUST match `contracts/cockpit-gui-dto/` byte-for-byte with a matching lowercase 64-hex BLAKE3 digest and zero Node/JS tooling added to Kiln's Rust build.

#### Scenario: Modifying a kiln-fleet-core DTO schema without regenerating cockpit TypeScript DTOs fails CI
- GIVEN a change adding a variant to `RisingTideGateDecision` or `MantleExecError` without refreshing `contracts/cockpit-gui-dto/`
- WHEN the CI DTO drift check runs
- THEN the gate MUST exit non-zero and print the exact TypeScript DTO diff before merge.
