## Why

Molten (`brittonr/aspen`) is built on deterministic playback over canonical Preserves + BLAKE3 envelopes, Synit/SAM dataspaces, Spritely Goblins vats, and Basalt/UCAN + Nickel capability gates. Today, changing a Basalt/UCAN security policy or Nickel contract only applies to *future* vat turns—there is no first-class workflow for asking: *"If we rebase yesterday's recorded distributed actor effect log onto today's stricter UCAN policy, which historical turns would have been denied, attenuated, or produced a different final state hash?"*

## What Changes

- Model Molten vat/dataspace execution traces as `mantle-vcs` derivation chains: `state_{k+1} = f(state_k, policy_ref, recorded_effect_envelope)`.
- Implement **policy-rebase playback** in `aspen` + `basalt` + `kiln-adapter-aspen` + `kiln-adapter-basalt`: rebase an immutable recorded effect log onto an updated Basalt/UCAN + Nickel policy commit and replay deterministically inside a Mantle sandbox.
- Apply BLAKE3 early cutoff across independent vat partitions: vats whose capability-filtered turn transcript matches the baseline `state_hash` short-circuit immediately without replaying unaffected downstream turns.
- Emit a structured `aspen.policy-audit-diff.v1` Cairn-verifiable receipt listing every newly denied/attenuated capability invocation alongside canonical before/after Preserves state hashes.

## Impact

- **Repos**: `brittonr/aspen` (Molten vat/dataspace replay), `OnixResearch/basalt` (UCAN/Nickel contract enforcement), `OnixResearch/kiln` (`kiln-adapter-aspen`, `kiln-adapter-basalt`, `kiln-aspen-extension`).
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`, `derive-world-cairn-recipe-verify`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave2-semantics.ncl`.
