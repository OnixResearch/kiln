# `kiln-ui-core` Pure Control Plane UI Core Specification Delta

## Purpose

Provide a pure `#![no_std]` + `alloc` control-plane UI state machine (`crates/kiln-ui-core`) enforcing typed `kiln://` buffer URIs, selection-first safety invariants, 3-mode browser-safe keymaps, and responsive BSP layout frames across WASM (`#67`/`#68`), TUI, and desktop shells without DOM, terminal, or provider dependencies.

## ADDED Requirements

### Requirement: UI core compiles as pure no_std + alloc without shell or provider dependencies

r[kiln.ui_core.nostd_core] `crates/kiln-ui-core` MUST compile under `#![no_std]` with `extern crate alloc` and `unsafe_code = "forbid"`, with zero OS I/O, DOM, terminal, or provider imports, and MUST be included in workspace `members` and `default-members`.

### Requirement: Canonical BufferUri and Perspective enforce bounded parsing and bijective query round-trip

r[kiln.ui_core.uri] `uri.rs` MUST define typed `BufferUri`, `ObjectKind`, and `Perspective` (`Cockpit | Mosaic | Review | CiFleet`), rejecting control characters, malformed BLAKE3 digests, and oversized segments while preserving bijective `to_query_string` / `from_query_string` round-trips.

### Requirement: Safety classifier enforces freshness, Unknown rerun blocking, and non-optimistic mutations

r[kiln.ui_core.safety] `safety.rs` MUST enforce named bounds (`CONTROL_FRESHNESS_MS = 30_000`, `MAX_SELECTION_ITEMS = 64`), `FreshnessGuard`, four `SafetyTier` levels, explicit `MachineHealth` (`Unreachable | Stale | NoReport`), `PendingMutation` without optimistic auto-advance, and `BatchReceiptLedger`.

#### Scenario: Unknown run outcome blocks Rerun and requires ProbeReconcile

r[kiln.ui_core.safety.unknown_rerun]
- GIVEN a run whose `RunOutcome` is `Unknown`
- WHEN the operator invokes `Verb::Rerun`
- THEN `kiln-ui-core` refuses `Rerun` fail-closed and requires `Verb::ProbeReconcile` before re-execution

### Requirement: Multi-select enforces strict N >= 2 safety whitelist

r[kiln.ui_core.selection] `selection.rs` MUST represent selections as typed `(ObjectKind, identity, fence_or_version)` entries in `SelectionSet` and restrict `N >= 2` batch operations strictly to whitelisted verbs (`OpenSplits`, `Yank`, `PipeContext`, `RenewClaim30m` promoted to `Tier2b`, `ProbeReconcile` promoted to `Tier2b`).

#### Scenario: Disallowed multi-select destructive or broadcast verbs are rejected

r[kiln.ui_core.selection.whitelist]
- GIVEN a `SelectionSet` containing two or more selected items
- WHEN the operator attempts blind prompt broadcast, bulk cancel, bulk force-release, or bulk enqueue
- THEN `kiln-ui-core` rejects the verb without emitting destructive `UiEffect`s

### Requirement: Three-mode canonical keymap is collision-free and discoverable

r[kiln.ui_core.keymap] `keymap.rs` MUST implement `Mode` (`Normal | Input | Command`), `PendingChord`, browser-safe canonical bindings with unconditional `Esc` return to `Normal`, exact graph jumps, live `Space` `which_key_entries`, and top-3 legal `modeline_hints`.

### Requirement: Responsive BSP split tree projects mutually exclusive layers and semantic token roles

r[kiln.ui_core.layout] `layout.rs` MUST implement binary BSP `SplitTree`, three responsive `ViewportTier` breakpoints (`Phone < 1024`, `Laptop 1024..1499`, `Wide >= 1500`), mutually exclusive `Layer1Dock` and `Layer2Overlay`, semantic `TokenRole` (active focus via `FocusInkBorder`, never `BrandIdentity`), and `WorkspaceFrame`.

### Requirement: WorkspaceState::reduce executes deterministic pure state transitions

r[kiln.ui_core.reducer] `lib.rs` MUST expose `WorkspaceState::reduce(event, now_ms)` returning deterministic `Vec<UiEffect>` and updated `WorkspaceFrame`, covered by positive and negative unit tests that require no external service.
