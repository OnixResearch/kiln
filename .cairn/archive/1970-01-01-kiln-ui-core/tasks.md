# Tasks: `kiln-ui-core`

- [x] [serial] Create `.cairn/changes/kiln-ui-core/` lifecycle package (`proposal.md`, `design.md`, `tasks.md`). r[kiln.ui_core.nostd_core]
- [x] [serial] Add `crates/kiln-ui-core` to workspace `members` and `default-members` in `Cargo.toml`. r[kiln.ui_core.nostd_core]
- [x] [parallel] Implement `uri.rs` (typed `BufferUri`, `Perspective`, bounded parsing, URL round-trip). r[kiln.ui_core.uri]
- [x] [parallel] Implement `safety.rs` (`FreshnessGuard`, 4-level `SafetyTier`, `Unknown` rerun blocker, `PendingMutation`, `BatchReceiptLedger`). r[kiln.ui_core.safety] r[kiln.ui_core.safety.unknown_rerun]
- [x] [parallel] Implement `selection.rs` (`SelectionSet` + strict `N >= 2` whitelist). r[kiln.ui_core.selection] r[kiln.ui_core.selection.whitelist]
- [x] [parallel] Implement `keymap.rs` (3-mode `Mode`, `PendingChord`, canonical keymap, `which_key_entries`, `modeline_hints`). r[kiln.ui_core.keymap]
- [x] [parallel] Implement `layout.rs` (BSP `SplitTree`, responsive `ViewportTier`, `Layer1Dock`, `Layer2Overlay`, `TokenRole`, `WorkspaceFrame`). r[kiln.ui_core.layout]
- [x] [serial] Implement `lib.rs` (`WorkspaceState::reduce` + exhaustive positive and negative tests). r[kiln.ui_core.reducer]
- [x] [serial] Verify `cargo test --locked -p kiln-ui-core`, `cargo check -p kiln-ui-core --no-default-features`, and `cargo clippy -p kiln-ui-core --all-targets`. r[kiln.ui_core.nostd_core] r[kiln.ui_core.reducer]
