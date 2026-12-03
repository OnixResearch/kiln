## Implementation Tasks

- [ ] [serial] Verify replacement Kiln GC roots and historical build record archive across all cut-over repos before removing legacy roots. r[kiln.ci.retire.clean]
- [ ] [serial] Remove legacy Buildbot/nixbot systemd services, timers, webhook subscriptions, secrets, firewall rules, and obsolete `nix-build` wrappers from `onix-core` and deploy via `onix-deploy`. r[kiln.ci.retire.clean]
- [ ] [serial] Run post-retirement end-to-end smoke check verifying `nix-daemon`, remote builders, `kiln-adapter-nix`, and `kiln/ci` gating with zero legacy CI units remaining. r[kiln.ci.retire.clean]
