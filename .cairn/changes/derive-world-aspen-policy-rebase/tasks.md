## Phase 1: Molten Trace-as-Derivation & Basalt Policy Rebase

- [ ] [serial] Encode Molten vat/dataspace replay logs (`aspen`) as `mantle.vcs.commit-derivation.v1` derivations pinning `(initial_state_hash, policy_tree_hash, effect_log_hash)`. r[derive.aspen.trace_drv]
- [ ] [parallel] Implement policy-rebase audit replay (`basalt` + `kiln-adapter-aspen` + `kiln-adapter-basalt`) emitting `aspen.policy-audit-diff.v1` receipts. r[derive.aspen.policy_rebase]

## Phase 2: Early Cutoff & Deterministic Audit Gate

- [ ] [parallel] Enable per-vat BLAKE3 early cutoff when a policy update leaves a vat's capability surface invariant. r[derive.aspen.early_cutoff]
- [ ] [serial] Add negative ambient-authority / revoked-UCAN policy-rebase fixtures proving newly revoked turns flip deterministically from `allow` to `deny`, then pass `workflows/derive-world-wave2-semantics.ncl`. r[derive.aspen.policy_rebase] r[derive.aspen.fail_closed]
