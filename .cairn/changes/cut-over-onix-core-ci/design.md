## Context

Split-brain CI writers (two systems simultaneously pushing cache signatures or running NixOS deploys) cause nondeterministic races. Authority transfer must be strictly sequential.

## Decisions

- **Add-Then-Remove Branch Protection**: Require `kiln/ci` alongside legacy check for one cycle, verify green merges, then remove `buildbot/nix-build`.
- **Revoke-Before-Grant Authority**: Revoke Buildbot/nixbot cache-signing and deploy credentials before enabling Kiln's `AuthorizedEffect` targets.
- **Single-Trunk Host Deploy**: Deploy NixOS changes only via `onix-deploy <host>` from `onix-core` `main`.
