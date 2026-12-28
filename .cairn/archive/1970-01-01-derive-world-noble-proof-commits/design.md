## Proof-Carrying Commit Chain (`noble` + `vermilion`)

```text
parent_verified_tree
  --[joint (code_recipe, vermilion_proof_tactic_recipe)]-->
      1. materialize candidate Rust + Lean twin in offline Mantle sandbox
      2. run verify-verus.sh + nanoda_bin + con-ron --verified --jobs=1 + leanchecker-paranoid --fresh
      3. ONLY on 3/3 kernel pass: emit verified_tree_id + proof_attestation_digest
  --[floating tip: noble-pack + noble-pinned-spec-manifest/v2]-->
      if BLAKE3(.text + manifest_spec) == prior_npkg_digest:
          early_cutoff -> reuse existing signed .npkg (no LMS/HSS ceremony needed)
      else:
          emit new .npkg + require explicit LMS/HSS signing boundary
```

### Honest Security & Proof Boundaries
- Untrusted proof automation (`bv_decide`, LLM tactic search, Egglog lowering) NEVER enters the TCB: the Mantle derivation succeeds if and only if the three independent Lean 4.35 kernels accept the generated `.olean`/export inside `--offline` sandboxes.
- Package hash/LMS authentication remains distinct from theorem replay (preserving Noble's Scope Card invariant): `mantle-vcs` links both digests explicitly without conflating them.
