## Context

Kiln already houses `crates/onix-fleet-wire-core/` (pure `#![no_std]` fleet wire validators including `store_path.rs`, `canonical_json.rs`, `fleet_manifest.rs`, `disk_headroom.rs`), `vendor/cap-root` (bounded directory-FD traversal), `crates/kiln-fleet-core/src/{mantle_exec,rising_tide_gate}.rs`, and the fail-closed `VeinMergeTrainGate` + `pre-commit-vein-gate` pipeline (`crates/kiln-review-core/src/merge_train/vein_gate.rs`, `crates/kiln-fleet/src/service/cmd/pre_commit_vein_gate.rs`).

Despite those foundations, four architectural gaps remain:
1. Security-critical validators (`SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, `ArgvSafe`) are scattered as raw `&str` helper functions (`is_canonical_blake3_hex`, `parse_direct_lan_iroh_uri`, ad-hoc `PathBuf` checks) rather than parse-don't-validate newtypes in ONE shared capability layer, and filesystem containment (`openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`) is not uniformly enforced across Kiln and fleet repos via a single audited `bounded-tree-cap` boundary.
2. `kiln-fleet-core::mantle_exec` and `kiln-fleet-core::rising_tide_gate` still hand-maintain Rust domain structs instead of consuming Kamacite `vein`-generated `#![no_std]` types, and external sibling `OnixResearch/kiln-cockpit-gui` lacks a CI-verified Kamacite TypeScript DTO export generated from Kiln's canonical surface schemas.
3. Octet and Kiln CI do not yet enforce all five anti-theater invariants (self-hash tautology ban, self-referential untrusted-payload pubkey verification ban, compiler register/stack-offset `.unwrap_or(0)` ban, raw `std::fs` / `Command::arg` ban on untrusted paths outside audited capability crates, and mandatory production-entrypoint negative DENY tests before `kiln-fleet` promotion).

## Decisions

### Decision: Consolidate value-level capability newtypes in `#![no_std]` `onix-fleet-wire-core` and OS-level tree containment in `bounded-tree-cap`

**Choice:** Implement `SafeAbsPath`, `Blake3Hex64`, `DirectLanIrohUri`, and `ArgvSafe` as parse-don't-validate `#![no_std]` newtypes inside `crates/onix-fleet-wire-core/` with private inner fields so unvalidated strings can never cross into executors, planners, or command builders. Pair them with a single audited OS-capability crate `bounded-tree-cap` (consolidating `vendor/cap-root`) that opens all relative paths beneath an anchored root FD using Linux `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)` and refuses any symlink traversal, `ParentDir` escape, or ambient CWD lookup.

**Rationale:** Keeping pure validation types in `#![no_std]` `onix-fleet-wire-core` allows every core crate across `kiln`, `aspen`, `mantle`, `onix`, and `cairn` to share one exact validator without pulling in `std::os::unix`, while isolating `openat2` inside `bounded-tree-cap` ensures one audited syscall boundary replaces dozens of fragile `O_NOFOLLOW` / `canonicalize` / `ParentDir` checks.

### Decision: Adopt Kamacite `vein`-generated `#![no_std]` Rust types for `mantle_exec` & `rising_tide_gate` and export TypeScript DTOs for `kiln-cockpit-gui`

**Choice:** Replace hand-maintained DTO structs in `crates/kiln-fleet-core/src/mantle_exec.rs` and `crates/kiln-fleet-core/src/rising_tide_gate.rs` with Kamacite `vein`-generated `#![no_std]` Rust domain types (retaining pure planner/evaluator functions in `kiln-fleet-core`), and generate a locked Kamacite TypeScript DTO artifact under `contracts/cockpit-gui-dto/` verified by CI (`--check`) for external sibling repo `OnixResearch/kiln-cockpit-gui`.

**Rationale:** Single-source Kamacite schemas eliminate Rust <-> Nickel <-> TypeScript drift without reintroducing Node/WASM/GUI build dependencies into `OnixResearch/kiln`'s headless Rust workspace.

### Decision: Enforce all five anti-theater bans as fail-closed Octet lints and Kiln promotion gates

**Choice:** Encode Bans 1-4 as deterministic Octet static analysis rules enforced via `nix/checks-octet.nix`, `cargo-octet`, and `pre-commit-vein-gate`:
1. **Self-hash tautology ban:** Flag any call where `expected_*` receives a `blake3::hash(...)` expression computed over the same binding/expression passed as the subject being verified.
2. **Self-referential pubkey verification ban:** Flag any signature verifier call where the public key originates from a field on the same deserialized untrusted struct instead of a non-deserializable `PinnedTrustRoot` newtype.
3. **Compiler register/stack-offset `.unwrap_or(0)` ban:** Flag `.unwrap_or(0)` (and equivalent `.unwrap_or_default()` returning `0`) on register-allocation, stack-slot, or offset-table lookups so missing entries must return a typed error instead of silently aliasing register/slot 0.
4. **Raw `std::fs` and raw `Command::arg` ban on untrusted external paths:** Flag direct `std::fs::*` calls and raw `Command::arg` / `Command::args` taking unvalidated external paths or strings outside explicitly audited capability crates (`bounded-tree-cap`, `onix-fleet-wire-core` spawn adapters), requiring `SafeAbsPath`, `ArgvSafe`, or `bounded-tree-cap` handles.

Encode Ban 5 directly in `kiln-review-core::merge_train::vein_gate` and `kiln-fleet` rollout promotion policy:
5. **Production-entrypoint negative DENY test gate:** Every security gate change MUST include and pass a negative DENY integration test exercising the real production entrypoint (CLI command handler, HTTP/MCP router, or merge-train/rollout evaluator) with adversarial inputs; promotion fails closed if the gate receipt lacks verified negative-DENY entrypoint coverage.

**Rationale:** Static bans prevent entire classes of verification theater at commit/PR time before review, while requiring production-entrypoint negative DENY integration tests ensures security gates cannot be bypassed by wiring errors between shell entrypoints and pure core evaluators.

## Risks / Trade-offs

- **False positives in Octet raw `std::fs` / `Command::arg` rules on test harnesses or audited bootstrap code:** Mitigation: scope the audited capability allowlist strictly to `bounded-tree-cap`, `onix-fleet-wire-core` adapters, and explicit `#[cfg(test)]` fixture setup helpers (never production runtime/CLI/service paths), tracked under `.cairn/quality-ratchet.json` with a monotonic zero-new-suppression ceiling.
- **Portability of `openat2(RESOLVE_IN_ROOT | RESOLVE_NO_SYMLINKS)`:** `openat2` is Linux-specific (kernel >= 5.6), while `kiln` developers also run on macOS (`onix-darwin`). Mitigation: isolate Linux `openat2` behind `bounded-tree-cap`'s OS backend module (keeping `#![no_std]` core crates 100% free of `std::os::unix`) and provide a strict `O_NOFOLLOW` component-wise directory-FD walk backend on Darwin with identical behavioral conformance tests.
- **Migration effort across downstream fleet repos:** Replacing raw `&str` paths/digests/URIs with `SafeAbsPath`/`Blake3Hex64`/`DirectLanIrohUri`/`ArgvSafe` touches multiple call sites. Mitigation: land the shared primitives and Octet rules in `kiln` first with zero-regression ratchets, then migrate sibling repos (`aspen`, `mantle`, `onix`, `cairn`) incrementally via Vein seam-convergence checks.
