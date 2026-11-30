# Kiln Core Domain Crate Split Specification Delta

## Purpose

Decompose the 105K LOC `crates/kiln-core` monolith into bounded `no_std + alloc` domain crates (`kiln-types`, `kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, `kiln-review-core`) behind a backwards-compatible `onix-kiln-core` facade with enforced acyclicity and zero provider dependencies.

## ADDED Requirements

### Requirement: Domain crates preserve pure no_std + alloc isolation

r[kiln.arch.core_split.no_std] `kiln-types`, `kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, and `kiln-review-core` MUST compile with `#![no_std]` and `extern crate alloc`, without depending on `std`, clocks, threads, filesystems, or network primitives.

### Requirement: Domain crates forbid provider and runtime dependencies

r[kiln.arch.core_split.zero_providers] None of the split domain crates or `onix-kiln-core` MAY depend directly or transitively on any `kiln-adapter-*`, `kiln-http-shell`, `kiln-forge-shell`, or storage/runtime implementation crate.

### Requirement: Domain crate dependency graph is strictly acyclic and bounded

r[kiln.arch.core_split.dag] Dependencies among the split core crates MUST form a strict acyclic DAG rooted at `kiln-types`, prohibiting reverse or peer-domain cycles (such as `kiln-ci-core -> kiln-fleet-core` or `kiln-impl-core -> kiln-fleet-core`).

#### Scenario: Forbidden cross-domain or provider edge fails architecture conformance

r[kiln.arch.core_split.dag.forbidden_edge]
- GIVEN a workspace metadata graph in which `kiln-ci-core` or `kiln-impl-core` adds a dependency on `kiln-fleet-core` or `kiln-adapter-github`
- WHEN the architecture conformance check inspects the workspace dependency graph
- THEN the check fails immediately naming the forbidden edge `(source_crate -> target_crate)`

### Requirement: onix-kiln-core remains a backwards-compatible re-export facade

r[kiln.arch.core_split.facade_compat] `crates/kiln-core` (`onix-kiln-core`, lib `kiln_core`) MUST re-export all existing top-level modules and root identifiers from the split domain crates so existing dependents compiling against `kiln_core::*` continue to build without source changes.

#### Scenario: Dependent crate compiles unchanged through the facade

r[kiln.arch.core_split.facade_compat.scenario.reexport]
- GIVEN an existing consumer crate importing `kiln_core::fleet::FleetClaimRegistry`, `kiln_core::implementation::AttemptLedger`, and `kiln_core::ContentId`
- WHEN the split domain crates replace inline modules inside `crates/kiln-core`
- THEN the consumer crate compiles and passes its tests without modifying its `use kiln_core::...` imports
