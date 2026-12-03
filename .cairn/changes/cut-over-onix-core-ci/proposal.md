## Why

Once shadow parity is proven, CI gating, cache publication, and trusted deploy effects must transfer from Buildbot/nixbot to Kiln repository by repository with single-writer authority and a clean rollback path.

## What Changes

- Cut over one repository at a time: establish Kiln's required aggregate context (`kiln/ci`) in branch protection before removing `buildbot/nix-build`.
- Drain legacy in-flight work and reconcile active effects; revoke the legacy cache-signing and deploy writer credentials before granting Kiln write/deploy authority (single-writer invariant).
- Apply host configuration updates strictly through `onix-deploy <host>` from `onix-core` `main`, preserving smoke checks and automatic `$PREV_GEN` rollback.
- Document and verify the single-writer rollback order (never enabling both Buildbot and Kiln effect runners simultaneously).

## Impact

Repository branch protection rules, `onix-core` NixOS modules (`modules/kiln-factory`), and single-writer cache/effect authority.
