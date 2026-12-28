# Shared Capability Primitives Specification

## Purpose

Defines the `shared-capability-primitives` capability.

## Requirements

### Requirement: Shared capability primitives consolidate path, digest, Iroh URI, argv, and bounded-tree containment
r[kiln.cap.shared_wire_and_bounded_tree_primitives] Kiln MUST consolidate `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, and `ArgvSafe` into `#![no_std]` `crates/onix-fleet-wire-core/` and consolidate bounded filesystem containment into one audited `bounded-tree-cap` crate enforcing Linux `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`. `SafeAbsPath` MUST reject relative paths, `..` (`ParentDir`) segments, NUL bytes, control characters, and Unicode whitespace/format characters; `Blake3Hex64` MUST enforce canonical lowercase 64-hex (with strict single-prefix `b3:` wire parsing rejecting `b3:b3:` and uppercase hex); `DirectLanIrohUri` MUST allow only validated direct-LAN Iroh endpoints; `ArgvSafe` MUST reject flag smuggling (unexpected leading `-`), NUL bytes, control chars, and Unicode whitespace tricks; and `bounded-tree-cap` MUST reject symlink traversal and root escapes fail-closed.

#### Scenario: Valid capability primitives parse cleanly and bounded-tree-cap opens contained files via openat2
- GIVEN a canonical absolute path, a lowercase 64-hex BLAKE3 digest, a valid direct-LAN Iroh URI, a safe non-flag argv token, and a regular file inside a `bounded-tree-cap` root
- WHEN parsed into `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, `ArgvSafe` and opened through `bounded-tree-cap` (`openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`)
- THEN all five primitives MUST succeed deterministically and expose typed capability handles without raw `&str` or ambient CWD fallback.

#### Scenario: Adversarial symlink, ParentDir, Unicode whitespace, uppercase hex, relay URI, and flag-injection inputs deny fail-closed
- GIVEN adversarial inputs including `/etc/../etc/shadow`, paths containing `\u{00A0}` or `\u{200B}` or NUL, uppercase or `b3:b3:` digests, non-LAN/relay Iroh URIs, `--exec=evil` passed as a positional `ArgvSafe`, and a symlink pointing outside a `bounded-tree-cap` root
- WHEN evaluated by `onix-fleet-wire-core` and `bounded-tree-cap`
- THEN every adversarial input MUST fail closed with a typed validation or `ELOOP`/containment error without touching the target file or spawning a process.

### Requirement: Duplicate ad-hoc validators across kiln and fleet repos are replaced by the shared capability layer
r[kiln.cap.eliminate_duplicate_validators_across_fleet] `kiln-fleet-core` (`mantle_exec.rs`, `rising_tide_gate.rs`), `kiln-fleet`, `kiln-adapter-github`, `kiln-workspace-branchfs`, and fleet workspace crates MUST consume `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, `ArgvSafe`, and `bounded-tree-cap` directly instead of maintaining hand-rolled duplicate path, digest, URI, argv, or `O_NOFOLLOW` validators. Vein seam-drift scans (`vein_gate` / `pre-commit-vein-gate`) MUST flag any newly introduced duplicate validator with weaker semantics fail-closed.

#### Scenario: kiln-fleet-core planners accept typed capability primitives with zero weaker-drift findings
- GIVEN `kiln-fleet-core::mantle_exec` and `kiln-fleet-core::rising_tide_gate` refactored onto `onix-fleet-wire-core` capability newtypes
- WHEN `cargo test -p kiln-fleet-core` and `pre-commit-vein-gate` run
- THEN all planner and rollout-gate tests MUST pass with zero weaker-drift findings across hex, path, URI, and argv seams.

#### Scenario: Reintroducing a weaker ad-hoc hex or path validator fails the Vein seam gate
- GIVEN a regression PR adding a local `is_valid_blake3` accepting uppercase hex or a raw `PathBuf::join` skipping `ParentDir` checks
- WHEN `VeinMergeTrainGate` / `pre-commit-vein-gate` evaluates the diff
- THEN the gate MUST reject the PR with a concrete counterexample witness and direct remediation to `onix-fleet-wire-core` / `bounded-tree-cap`.
