## Phase 1: Host Deploy Guard & `onix-deploy` Integration

- [ ] [serial] Create `nix/modules/deploy-guard.nix` implementing `arm.sh`, `confirm.sh`, and `revert.sh` with `system.preSwitchChecks.wait-for-confirmation`, bounded timeout (`180s` default, `600s` max), local `systemd-run` auto-revert independent of SSH/Tailscale, and `POST /v1/machines/{host}/status` reporting (`SmokePassed`/`Degraded`). r[kiln.sup.ops.deploy_guard] r[kiln.sup.ops.deploy_guard.auto_revert] r[kiln.sup.ops.deploy_guard.status_report]
- [ ] [parallel] Integrate `deploy-guard` arm/confirm invocation into `tools/onix-deploy` while preserving `onix-deploy` fallback rollback when the module is disabled. r[kiln.sup.ops.deploy_guard.onix_deploy]

## Phase 2: Builder FOD Egress Isolation

- [ ] [parallel] Create `nix/modules/build-egress.nix` defining the `ip46tables` `nixbld-egress` chain targeting `gid=nixbld` to block loopback, RFC1918, link-local, and Tailscale (`100.64.0.0/10`, `fc00::/7`) while permitting DNS and public internet egress, with symmetric stop/flush teardown. r[kiln.sup.ops.build_egress] r[kiln.sup.ops.build_egress.block_private] r[kiln.sup.ops.build_egress.allow_public]

## Phase 3: Clan Service, `harmonia` Hook, Alerts & Verification

- [ ] [serial] Create `nix/clan-services/kiln/default.nix` composing `deploy-guard.nix`, `build-egress.nix`, Kiln services, and signed `harmonia` post-build hook wiring, and export the NixOS/Clan modules in `flake.nix`. r[kiln.sup.ops.clan_service] r[kiln.sup.ops.harmonia_hook]
- [ ] [parallel] Create `nix/monitoring/kiln-alerts.yml` with PromQL alert rules for deploy-guard reverts, degraded machines, fleet heartbeat/claim anomalies, egress blocks, and `harmonia` signing failures. r[kiln.sup.ops.alerts]
- [ ] [serial] Validate Nix modules, `ip46tables` rule syntax, `promtool check rules nix/monitoring/kiln-alerts.yml` (or schema lint), and `tools/onix-deploy` unit tests for deploy-guard arm/confirm/revert status reporting. r[kiln.sup.ops.deploy_guard.auto_revert] r[kiln.sup.ops.build_egress.block_private] r[kiln.sup.ops.alerts]
