# Retain Terminal Attribute Roots Specification Delta

## Purpose

Both `buildbot-nix` and `Mic92/nixbot` automatically protect the latest successful and failed build outputs from `nix-collect-garbage` so developers can inspect broken builds and reuse warm build closures. Kiln needs crash-safe, CAS-ordered GC-root retention per attribute without racing against concurrent garbage collection.

## ADDED Requirements

### Requirement: Independent generation-ordered LastGreen and LastFailed roots

r[kiln.ci.roots.cas_order] Retention pointers MUST track `LastGreen` and `LastFailed` independently per `(repo, ref_scope, attr, system, profile)` ordered strictly by admitted run generation.

#### Scenario: Out-of-order older run cannot regress LastGreen root

r[kiln.ci.roots.cas_order.scenario]
- GIVEN generation 10 already committed as `LastGreen`
- WHEN generation 9 finishes later
- THEN generation 9 does not overwrite `LastGreen` and its temporary root is cleaned up

### Requirement: GC-safe and crash-recoverable root replacement

r[kiln.ci.roots.gc_crash_safe] New GC roots MUST be installed and verified in the owning store before pointer CAS commit and before releasing superseded roots, with failed realizations retaining `.drv`/inputs/diagnostics.

#### Scenario: GC during pointer swap and after crash preserves inspectable roots

r[kiln.ci.roots.gc_crash_safe.scenario]
- GIVEN `nix-collect-garbage` running during root replacement or after a simulated crash
- WHEN reconciliation runs
- THEN both `LastGreen` and `LastFailed` remain valid and inspectable
