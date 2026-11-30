# Deploy Guard, Builder Egress Isolation & Clan Ops Specification Delta

## Purpose

Provide self-healing host-side NixOS deployment rollback (`deploy-guard`), network egress isolation for `nixbld` fixed-output derivation builders (`build-egress`), a turnkey Clan service with signed `harmonia` binary cache post-build signing, and PromQL operational alert rules.

## ADDED Requirements

### Requirement: Host-side deploy-guard executes autonomous dead-man's-switch rollback and status reporting

r[kiln.sup.ops.deploy_guard] `nix/modules/deploy-guard.nix` MUST install `arm.sh`, `confirm.sh`, and `revert.sh`, hook `system.preSwitchChecks.wait-for-confirmation`, and arm a host-local countdown timer before switching NixOS generations.

#### Scenario: Unconfirmed switch auto-reverts locally even when Tailscale and SSH fail

r[kiln.sup.ops.deploy_guard.auto_revert]
- GIVEN `arm.sh` armed `deploy-guard` with `prev_generation` and timeout `180` seconds before activating a broken network configuration that drops Tailscale and SSH
- WHEN `confirm.sh` is not invoked before the `180` second deadline expires
- THEN `revert.sh` executes locally via systemd timer, switches back to `prev_generation`, and restores host reachability

#### Scenario: Confirm and revert transitions report SmokePassed or Degraded to Kiln

r[kiln.sup.ops.deploy_guard.status_report]
- GIVEN a host configured with `kiln_status_url`
- WHEN `confirm.sh` completes after smoke checks OR `revert.sh` completes an automatic rollback
- THEN the host posts `SmokePassed` (`smoke_passed: true`) on confirm or `Degraded` (`smoke_passed: false`, `ready: false`) on revert to `POST /v1/machines/{host}/status`

#### Scenario: tools/onix-deploy coordinates with host deploy-guard

r[kiln.sup.ops.deploy_guard.onix_deploy]
- GIVEN `tools/onix-deploy` deploying a host with `deploy-guard` enabled
- WHEN `onix-deploy` performs the switch sequence
- THEN it invokes `arm.sh` before switching, runs post-switch smoke checks, and invokes `confirm.sh` only after smoke checks pass

### Requirement: nixbld-egress blocks private and tailnet destinations while preserving public FOD fetches

r[kiln.sup.ops.build_egress] `nix/modules/build-egress.nix` MUST manage an `ip46tables` `nixbld-egress` chain matching `gid=nixbld` outbound traffic on both IPv4 and IPv6 and cleanly tear down its rules on firewall stop.

#### Scenario: FOD builder cannot reach loopback, RFC1918, link-local, or Tailscale addresses

r[kiln.sup.ops.build_egress.block_private]
- GIVEN a process executing with `gid=nixbld`
- WHEN it attempts outbound connections to `127.0.0.1`, `::1`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fe80::/10`, `100.64.0.0/10`, or `fc00::/7`
- THEN `nixbld-egress` drops the packets before leaving the host

#### Scenario: FOD builder retains DNS resolution and public internet access

r[kiln.sup.ops.build_egress.allow_public]
- GIVEN a process executing with `gid=nixbld` fetching a fixed-output derivation tarball from a public HTTPS mirror
- WHEN it performs DNS resolution and connects to a public IPv4/IPv6 address
- THEN `nixbld-egress` permits the DNS and public internet packets

### Requirement: Turnkey Clan service wires Kiln, signed harmonia cache hook, and PromQL alerts

r[kiln.sup.ops.clan_service] `nix/clan-services/kiln/default.nix` MUST provide a composable Clan service enabling Kiln services, `deploy-guard`, `build-egress`, and `harmonia` cache integration.

#### Scenario: Signed harmonia post-build hook signs built store paths without secret leakage

r[kiln.sup.ops.harmonia_hook]
- GIVEN a host configured with the Kiln Clan service and a `harmonia` signing key path
- WHEN Nix completes building new derivations
- THEN the `post-build-hook` signs the realized store paths for `harmonia` serving without exposing private key contents in the Nix store

#### Scenario: PromQL alert rules validate and cover deploy-guard, egress, fleet, and cache health

r[kiln.sup.ops.alerts]
- GIVEN `nix/monitoring/kiln-alerts.yml`
- WHEN validated with Prometheus rule syntax checks
- THEN all PromQL expressions parse cleanly and define alerts for deploy-guard reverts, degraded machine statuses, fleet/claim stalls, builder egress drops, and `harmonia` signing failures
