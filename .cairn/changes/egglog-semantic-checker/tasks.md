# Tasks: Egglog Semantic-Merge, Workflow Equivalence & Formal Proof Evidence

- [x] Add `ProofBackend::Egglog` in `crates/kiln-core/src/implementation/proof_evidence.rs` with positive and negative tests.
- [x] Create `crates/kiln-adapter-egglog` (`Cargo.toml`, `egraph.rs`, `ir.rs`, `merge.rs`, `equivalence.rs`, `receipt.rs`, `lib.rs`) and register in workspace `Cargo.toml`.
- [x] Add positive and negative conformance tests in `crates/kiln-adapter-egglog` covering 4-version semantic merge (`Verified`, dropped-edit `Counterexample`, conflicting-key `Counterexample`, `Exhausted(Steps/Memory)`), workflow/Nickel refactor equivalence (`Verified` vs behavioral drift `Counterexample`), and `kiln_core::semantic_merge` observation binding.
- [x] Surface Egglog Formal Proof & Equivalence Gate inside Review & Land in `tools/workbench-prototype/app.js` and visually verify in headless Chromium.
- [x] Verify `cargo test -p onix-kiln-core proof_evidence -p kiln-adapter-egglog`, `cargo clippy --no-deps -p kiln-adapter-egglog --all-targets -- -D warnings`, and `rustfmt --check`.
