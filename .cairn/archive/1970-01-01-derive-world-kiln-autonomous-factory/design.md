## Autonomous Speculative, BranchFS-Fenced & Canary-Rolled Factory (Wave 8)

```text
Incoming Patch / jj Commit (GitHub / Radicle / Tangled / Patchgate)
  --[secret-screen-core]--> zero secret leakage into receipts/prompts/logs
  --[O(1) kiln-workspace-branchfs FUSE + ClaimFenceBinding inside kiln-microvm guest]-->
      out-of-scope writes physically blocked (ScopeViolationRecord)
      changed bytes emitted in O(delta) via BranchDeltaManifest + blake3_tree
  --[speculative_build.rs across x86_64-linux + aarch64-linux]--> pre-warms FastCDC/Iroh CAS
  --[cargo-octet seams --fail-on-weaker-drift + compiler-lab vein-equiv + kamacite-validate]-->
  --[kiln-adapter-mantle/src/reproducibility.rs]-->
      VerifiedBitForBit    --> enter canary_rollout.rs (early-cutoff hosts pruned)
      EquivocationDetected --> auto-cordon outlier builder + repro_diff.rs + remediate-plan
  --[canary_rollout.rs: aspen2 -> 4-gate HealthGate -> aspen1 -> mac-pro]-->
      monotonic fence_epoch + rollout-status --follow --until-settled + CDEvents
      any fault -> AbortedAndRolledBack + REPRO_SEED kiln-sim regression + remediate-apply
```

### Operational Safety Laws
1. **VFS-Enforced Claim Fencing**: Agents cannot violate Kiln claims even accidentally — `kiln-workspace-branchfs` rejects writes outside `WriteScopePolicy` or past `fence.expires_ms` at the filesystem boundary.
2. **Equivocation Fail-Closed**: `SameHostRejected`, `SingleHostOnly`, `InvalidDigest`, and `EquivocationDetected` NEVER advance to `canary_rollout.rs`.
3. **Zero-Downtime Drain Continuity**: Running microVM derivation workers migrate via `kiln_placement_guest_move_*` before host drains without discarding verified intermediate CAS artifacts.
4. **Deterministic Fleet Debugging**: Every production control-plane anomaly is captured with `(REPRO_SEED, trace)` and replayed in `kiln-sim` before remediation lands.
