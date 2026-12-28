## Policy-Rebaseable Distributed World Histories

```text
(initial_vat_snapshot, policy_v1) --[effect_log_E]--> (trace_v1, final_state_hash_v1)
rebase onto policy_v2:
(initial_vat_snapshot, policy_v2) --[effect_log_E]--> (trace_v2, final_state_hash_v2, capability_diff_receipt)
```

### Architecture
1. **Immutable Effect Derivation**: Each Molten vat turn bundle (`molten test vat replay-fixture` / production Preserves envelope log) is addressed by its BLAKE3 content hash and depends explicitly on `(initial_state_hash, policy_tree_hash, handler_profile_hash)`.
2. **Policy Rebase**: Swapping `policy_v1 -> policy_v2` (a new `basalt` `contracts/policy.ncl` + UCAN capability matrix) triggers a Mantle derivation replay of the exact recorded effect stream under the new policy without ambient network or clock access.
3. **Time-Traveling Security Audit**: Any turn whose Basalt/UCAN authorization flips (`allow -> deny` or `deny -> allow`) is emitted into `aspen.policy-audit-diff.v1` with exact turn index, actor vat ID, UCAN attenuation chain, and canonical Preserves state hash divergence.
4. **Early Cutoff**: Vats whose policy-relevant capability slice did not change hit BLAKE3 early cutoff in `crunch-store`.
