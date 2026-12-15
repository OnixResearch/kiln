## Derivation Replay Train & Floating Guardrail Tips

### 1. Replay Train Mechanics
When candidate `C` (a chain of `mantle-vcs` derivations) enters Kiln's merge train ahead of trunk `M_t`:
1. Rebase `C` onto `M_t` by replaying `hermetic_recipe` nodes in Mantle sandboxes and applying `pijul_residual` patches via `kiln-adapter-pijul`.
2. Re-evaluate floating tip derivations declared in `.cairn/floating-tips.ncl` (e.g., `nix fmt`, `basalt` Nickel-to-JSON policy export, `cargo octet check`).
3. If an intermediate replayed `tree_id` equals the candidate's pre-verified `tree_id`, **early cutoff** reuses downstream CI build/test attestations from `crunch-store` without re-running unaffected test suites.
4. Any semantic conflict (failed recipe exit, failing `octet`/`cairn` floating tip, or unresolvable Pijul residual) fails closed and dequeues `C` with an exact `drv_id` diagnostic.

### 2. Post-Session Recipe Distillation
- Input: raw agent session log + base `tree_id` + final working-copy `tree_id`.
- Output: minimal ordered chain `[R_1 (hermetic_recipe), ..., R_m (hermetic_recipe), P_res (pijul_residual)]` whose materialization equals `final_tree_id` byte-for-byte.
- Verification invariant: `materialize(base_tree_id, distilled_chain) == final_tree_id` MUST hold before the distilled chain replaces the raw workspace snapshot.
