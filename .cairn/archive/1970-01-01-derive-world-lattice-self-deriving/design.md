## Closing the Final Loop: Self-Deriving Workflows, Approvals & Agent-Revision Governance

```text
Cairn DAG (.cairn/changes/derive-world-*)
  --[lattice workflow-intent compile]--> canonical Lattice DAG (plan_id, BLAKE3)
  --[Trellis Role Protocol across britton-desktop + aspen1..3 + britton-mac-pro]-->
       Typed Operations (mantle.vcs.replay, cairn.verify_recipe, egglog.saturate,
                         noble.triple_kernel_check, chaoscontrol.explore, pure-inet)
  --[Condition on review_class]-->
       verified_derived         --[skip Approval]--> Merge -> auto-land
       irreducible/FOD/signing  --[durable Approval (prohibit_self_approval)]--> Merge
```

### 1. Agent-Revision FOD Governance
- Every Kiln FOD attempt records `agent_revision_id` and `qualification_ref` from `lattice.agent-revision-lifecycle.v1`.
- Revoking a revision in Lattice emits a deterministic list of affected FOD commits across all enrolled repos in Kiln and queues `--re-infer` remediation items under DRF fairness.

### 2. Zero-Friction Conditional `Approval` Bypass
- Uses Lattice's skipped-branch `Merge(First|Last|Collect)` support (`fb2775ee`) so mechanical derivations never wake a human, while creative/FOD/signing deltas always halt at a durable Choregraph checkpoint with exact BLAKE3 artifact digests and non-self Basalt/UCAN approval.

### 3. Self-Deriving DAGs (`workflow-intent`)
- Cairn emits typed obligation graphs (`lattice.workflow-intent.v1`) consumed by `lattice workflow-intent compile` to produce `lattice.workflow-intent-plan.v1` — making hand-maintained workflow `.ncl` glue obsolete and ensuring any obligation diff triggers explicit `workflow-intent compare` owner readmission.
