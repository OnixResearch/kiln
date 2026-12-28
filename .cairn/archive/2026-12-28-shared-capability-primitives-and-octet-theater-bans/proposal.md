## Why

Recent security hardening and merge-train waves across `OnixResearch/kiln` (`90bb2ea6`, `a4190547`, `e6e50aac`) and sibling fleet repositories (`aspen`, `mantle`, `onix-core`, `cairn`) revealed three systemic defect patterns that keep recurring whenever repositories hand-roll validation or rely on ad-hoc review:

1. **Fragmented security-boundary primitives across repos:** Path containment, symlink rejection (`O_NOFOLLOW` / `ParentDir` races), lowercase 64-hex BLAKE3 digest checks, direct-LAN Iroh URI parsing, and argv flag-injection guards are reimplemented independently across crates (`kiln-fleet-core/src/mantle_exec.rs`, `kiln-fleet-core/src/rising_tide_gate.rs`, `onix-fleet-wire-core`, `vendor/cap-root`, `aspen`, `cairn`). Every reimplementation invites subtle weaker-drift bugs (uppercase hex acceptance, Unicode whitespace bypasses, `ParentDir` before symlink-walk ordering bugs, raw `Command::arg` flag smuggling).
2. **Hand-maintained domain structs and cross-repo DTO drift:** `kiln-fleet-core`'s `mantle_exec` and `rising_tide_gate` types are hand-authored in Rust while sibling `OnixResearch/kiln-cockpit-gui` consumes TypeScript DTOs that drift unless generated from a single Kamacite schema.
3. **Security theater and silent fail-open patterns passing unit tests:** Self-referential hash checks (`verify(x, blake3::hash(x))`), self-referential signature verification (verifying against a public key deserialized from the same untrusted struct), `.unwrap_or(0)` fallbacks in compiler register/stack-offset tables, raw `std::fs` / `Command::arg` calls on untrusted external paths, and helper-only unit tests that never exercise the production security gate entrypoint can all look green in CI while providing zero real defense.

Consolidating `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, `ArgvSafe`, and `bounded-tree-cap` (`openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`) into ONE shared capability layer, adopting Kamacite `vein`-generated `#![no_std]` Rust types and TypeScript cockpit DTO exports, and enforcing five hard Octet + Kiln CI anti-theater static bans turns all three defect classes into compile-time / pre-promotion failures.

## What Changes

- **Single shared capability layer (`onix-fleet-wire-core` + `bounded-tree-cap`):**
  - Consolidate `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, and `ArgvSafe` into `#![no_std]` `crates/onix-fleet-wire-core/` (re-exported for `kiln` and sibling fleet repos) enforcing canonical lowercase 64-hex digests, strict absolute paths without `ParentDir`/NUL/Unicode-whitespace tricks, direct-LAN-only Iroh URIs, and flag-injection-safe argv values.
  - Consolidate filesystem tree containment into one audited `bounded-tree-cap` crate (unifying `vendor/cap-root`) using Linux `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)` to eliminate symlink escape, `ParentDir`, and `O_NOFOLLOW` TOCTOU races structurally.
- **Kamacite `vein`-generated `#![no_std]` Rust domain types & TypeScript cockpit DTO export:**
  - Consume Kamacite `vein`-generated `#![no_std]` Rust domain types for `crates/kiln-fleet-core/src/mantle_exec.rs` and `crates/kiln-fleet-core/src/rising_tide_gate.rs`, replacing hand-maintained shadow structs while preserving `#![no_std]` purity and canonical Preserves parity.
  - Export Kamacite-generated TypeScript DTO definitions from Kiln's canonical schemas for external sibling consumer `OnixResearch/kiln-cockpit-gui` with deterministic `--check` drift enforcement (keeping `OnixResearch/kiln` headless with zero JS/TS runtime dependencies).
- **Five mandatory Octet & Kiln CI anti-theater static bans + promotion enforcement:**
  1. Ban passing `blake3::hash(x)` as `expected_*` to a verifier operating on the same `x`.
  2. Ban verifying a signature using a public key deserialized from the same untrusted struct without a `PinnedTrustRoot` newtype.
  3. Ban `.unwrap_or(0)` in compiler register/stack-offset tables.
  4. Ban raw `std::fs` and raw `Command::arg` / `Command::args` on untrusted external paths/arguments outside audited capability crates (`bounded-tree-cap` / `onix-fleet-wire-core` adapters).
  5. Require production-entrypoint negative DENY integration tests on every security gate before `kiln-fleet` promotion (enforced in `kiln-review-core::merge_train::vein_gate`, `kiln-fleet` promotion checks, and `pre-commit-vein-gate`).

## Impact

- **Cross-Repo Dependencies & Consumers:**
  - **Upstream producers:** `OnixResearch/kamacite` (`vein`-generated `#![no_std]` Rust types and TypeScript DTO generator) and `OnixResearch/octet` (`cargo-octet` lint rules wired into `nix/checks-octet.nix` and `pre-commit-vein-gate`).
  - **Sibling consumers:** `brittonr/aspen`, `OnixResearch/mantle`, `onixcomputer/onix`, `onixcomputer/onix-core`, `OnixResearch/cairn` (consuming shared `onix-fleet-wire-core` + `bounded-tree-cap` primitives and unified Octet anti-theater rules), and `OnixResearch/kiln-cockpit-gui` (consuming Kamacite-generated TypeScript DTOs).
- **Files:**
  - `crates/onix-fleet-wire-core/` (`SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, `ArgvSafe`)
  - `crates/bounded-tree-cap/` (or consolidated `vendor/cap-root` facade enforcing `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`)
  - `crates/kiln-fleet-core/src/mantle_exec.rs`, `crates/kiln-fleet-core/src/rising_tide_gate.rs`, `crates/kiln-fleet-core/src/surface/`
  - `crates/kiln-review-core/src/merge_train/vein_gate.rs`, `crates/kiln-fleet/src/service/cmd/pre_commit_vein_gate.rs`, `crates/kiln-fleet/src/service/tools/host/verify/rollout_plan.rs`
  - `nix/checks-octet.nix`, `checks/aspen-runtime-octet/`, `checks/radicle-broker-wire-octet/`, `.cairn/quality-ratchet.json`
  - `contracts/cockpit-gui-dto/` (Kamacite-exported TypeScript DTO contract checked in CI)
- **Testing:**
  - `cargo test -p onix-fleet-wire-core` and `cargo check -p onix-fleet-wire-core --no-default-features` with positive + adversarial fixtures (symlinks, `ParentDir`, Unicode whitespace `\u{00A0}`/`\u{200B}`, leading `-` flag smuggling, uppercase hex, `b3:b3:`, relay URIs)
  - `bounded-tree-cap` Linux `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)` integration tests proving symlink escape, `..` traversal, and dangling symlink creation deny fail-closed
  - Negative Octet lint fixture suite testing all 4 static anti-theater bans + positive clean pass fixtures
  - `kiln-fleet` promotion & `pre-commit-vein-gate` integration tests proving missing production-entrypoint negative DENY tests block promotion fail-closed
  - Required Kiln gate suite: `cargo test -p kiln-fleet-core`, `cargo test -p kiln-fleet --lib rollout_plan`, `cargo test -p kiln-fleet --lib verify`, `cargo test -p kiln-fleet --lib rollout_loop`, `cargo test -p kiln-fleet --test rpcregistry`, `cargo test -p kiln-fleet --test authority_coverage`
