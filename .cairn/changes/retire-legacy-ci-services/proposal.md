## Why

After the post-cutover rollback window closes cleanly, leaving Buildbot master/workers, nixbot services, legacy webhooks, timers, secrets, and firewall openings running adds operational drift and attack surface. Retirement must remove legacy CI invocations while preserving history, replacement GC roots, the Nix daemon, and Kiln's Nix adapter.

## What Changes

- Verify all replacement Kiln GC roots and agreed historical build records are preserved before removing any legacy Buildbot/nixbot roots.
- Remove legacy GitHub/Gitea webhook subscriptions, systemd timers, Buildbot master/worker units, nixbot services, obsolete `nix-build` CI job wrappers, unused secrets, and firewall openings via `onix-core` `main` + `onix-deploy`.
- Explicitly retain the Nix daemon, configured remote builders, and `kiln-adapter-nix`.

## Impact

Cleans up legacy Buildbot/nixbot modules, secrets, firewall rules, and webhooks across `onix-core` and hosted repositories.
