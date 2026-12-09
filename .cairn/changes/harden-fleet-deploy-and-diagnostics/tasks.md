## Phase 1: Implementation

- [ ] [serial] Harden `onix-deploy` with detached `systemd-run` switch unit, host-side dead-man rollback timer, and pre-switch session-unit suicide lint (`--allow-session-restart`). r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.core]
- [ ] [serial] Implement `kiln doctor host <host>` single-command 5-section host forensics (`--json` and human summary). r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.cli]
- [ ] [serial] Add backwards-compatible claim holder liveness metadata, grace-window orphan detection/reaping through authority state, and `orphaned` surfacing on `GET /v1/claims` & `409 Conflict`. r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.core]
- [ ] [serial] Verify all positive and negative unit, clippy, and authority tests across `onix-kiln-cli`, `kiln-impl-core`, `kiln-fleet-core`, and `kiln-fleet`. r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.verification]
