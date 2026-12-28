# Design: Wave 13 Kiln Orchestration — Epistemic Memory, Compositor & Op-Braked Agents

## Wave 13 Lattice Workflow (9 Nodes, 4 Parallel Arms)

`workflows/derive-world-wave13-epistemic-agents.ncl` executes 4 arms in parallel:
1. **Arm 1 — Mneme-Core Standing Datalog Views & Molten Extension**: `mneme-datalog`, `mneme-retention`, `mneme-recall`, `mneme-api` (head-rev pinned projections, physical purge, UCAN/SAM dataspace).
2. **Arm 2 — Animus Op-Brakes & Skill-Cache Probation Gate**: `animus-core`, `animus-runtime`, `animus-std-agent-guardrail` — emits `OP_BRAKE_GUARD=ENFORCED|BYPASSED`, routed through native Lattice `Condition`.
3. **Arm 3 — Mneme Epistemic Diffs & Vein Platonic Sparks**: `mneme-cli` (counterfactual blast-radius, `why-not`, epistemic timelapse, Platonic sparks).
4. **Arm 4 — Tile Deterministic Workspace Replay**: `tile-sim`, `tile-hermit`, `tile-preserves` (deterministic resize, DEC 2026 framing, canonical lowercase BLAKE3 digests).

All 4 arms converge into `Merge(collect)` -> `Seal WAVE13_VERDICT` -> `S.make_verdict_condition`.
