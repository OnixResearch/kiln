## Why

Both `buildbot-nix` and `Mic92/nixbot` automatically protect the latest successful and failed build outputs from `nix-collect-garbage` so developers can inspect broken builds and reuse warm build closures. Kiln needs crash-safe, CAS-ordered GC-root retention per attribute without racing against concurrent garbage collection.

## What Changes

- Maintain independent `LastGreen` and `LastFailed` retention pointers per `(repository, ref_scope, attribute, system, build_profile)` in `kiln-core` ordered by admitted run generation (not finish time).
- Protect store objects during eval/build handoff, install and verify new GC roots in the owning Nix store, CAS-commit the pointer, and only then release superseded roots.
- Handle failed realizations with no output path by retaining the `.drv`, available inputs/realized siblings, and external log reference (and source + diagnostics for eval failures).
- Reconcile orphaned or half-swapped GC roots cleanly on coordinator/worker restart.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-adapter-nix`, `crates/kiln-fleet`. Adds crash-safe GC-root retention and restart reconciliation.
