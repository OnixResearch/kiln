# Design: Proof-Carrying Merge-Train Gate

1. **Fast PR Gate (<1s)**: Invoke `cargo-octet seams --diff-base origin/main --fail-on-weaker-drift` inside Kiln's merge-train pre-merge check; fail with the concrete `full_input_witness` when weaker drift is introduced.
2. **Proof Certificate Verification**: On PRs modifying Lean equivalence certs, verify `compiler-lab validate vein-equiv` and `kamacite-validate validate-vein-proof-cert --compiler-lab-audit` receipts before merge.
3. **Live Drift Burn-Down**: Triage the 23 live `kiln <-> cairn` high-confidence weaker findings using `vein --fix-all-drift --apply`, verify with `cargo test --workspace`, and land cleanly.
