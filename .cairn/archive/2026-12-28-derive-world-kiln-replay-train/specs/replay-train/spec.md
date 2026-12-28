# Kiln Derivation Replay Train & Recipe Distillation Specification Delta

## Purpose

Replace static diff merge trains with intent-preserving derivation replay, floating guardrail tips, and verified agent-session recipe distillation.

## ADDED Requirements

### Requirement: Merge train replays candidate derivations with early-cutoff CI reuse

r[derive.train.replay_merge] Kiln's merge train MUST replay `hermetic_recipe` commits onto the live trunk `tree_id` before landing so semantic refactors apply cleanly to concurrently merged files.

#### Scenario: Convergent replayed tree reuses verified CI attestations

r[derive.train.early_cutoff_ci]
- GIVEN a queued candidate whose replayed `tree_id` converges to an already-attested `tree_id` in `crunch-store`
- WHEN the merge train evaluates downstream CI derivations
- THEN cached attestations are reused without redundant rebuilds

### Requirement: Floating guardrail tips auto-replay over inserted ancestor changes

r[derive.train.floating_tips] Repositories declaring `.cairn/floating-tips.ncl` MUST automatically replay pinned formatter, policy-export (`basalt`), and `octet` check derivations whenever ancestor commits change, failing closed on policy breach.

### Requirement: Recipe distillation preserves exact output tree equivalence

r[derive.train.distill] The Recipe Distiller MUST partition an agent session's edits into verifiable `hermetic_recipe` derivations plus a minimal `pijul_residual` commit.

#### Scenario: Distilled chain matches raw agent output byte-for-byte

r[derive.train.distill_equiv]
- GIVEN a raw agent trajectory transforming `base_tree_id` into `final_tree_id`
- WHEN distillation produces `[R_1..R_m, P_res]`
- THEN materializing `[R_1..R_m, P_res]` from `base_tree_id` MUST yield `final_tree_id` exactly or abort distillation
