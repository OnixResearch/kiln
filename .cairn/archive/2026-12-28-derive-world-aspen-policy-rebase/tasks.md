## Phase 1: Molten Trace-as-Derivation & Basalt Policy Rebase

- [x] [serial] Encode Molten vat/dataspace replay logs (`aspen`) as `mantle.vcs.commit-derivation.v1` derivations pinning `(initial_state_hash, policy_tree_hash, effect_log_hash)`. r[derive.aspen.trace_drv]
- [x] [parallel] Implement policy-rebase audit replay (`basalt` + `kiln-adapter-aspen` + `kiln-adapter-basalt`) emitting `aspen.policy-audit-diff.v1` receipts. r[derive.aspen.policy_rebase]

## Phase 2: Early Cutoff & Deterministic Audit Gate

- [x] [parallel] Enable per-vat BLAKE3 early cutoff when a policy update leaves a vat's capability surface invariant. r[derive.aspen.early_cutoff]
- [x] [serial] Add negative ambient-authority / revoked-UCAN policy-rebase fixtures proving newly revoked turns flip deterministically from `allow` to `deny`, then pass `workflows/derive-world-wave2-semantics.ncl` (added `crates/kiln-adapter-basalt/tests/policy_rebase_negative_fixtures.rs` [3/3 passed], `kiln-adapter-basalt` 27/27, `kiln-adapter-aspen` 54/54, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave2-semantics-receipt.json`). r[derive.aspen.policy_rebase] r[derive.aspen.fail_closed]
