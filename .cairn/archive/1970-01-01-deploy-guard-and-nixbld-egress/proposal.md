## Why

Operational hardening in Kiln currently depends on client-side rollback inside `tools/onix-deploy` and lacks host-level network isolation for Nix fixed-output derivations (FODs) or a turnkey Clan/monitoring deployment module. If a NixOS switch breaks Tailscale or SSH connectivity, client-driven rollback cannot reach the target machine; simultaneously, unisolated `nixbld` builder UIDs/GIDs can probe loopback services, RFC1918 LAN infrastructure, or Tailscale peers during FOD builds, and operators lack a single-import Clan service with signed `harmonia` cache publishing and Prometheus alert rules.

## What Changes

- Add host-side dead-man's-switch NixOS module `nix/modules/deploy-guard.nix` providing `arm.sh`, `confirm.sh`, and `revert.sh` hooked into `system.preSwitchChecks.wait-for-confirmation`, automatically reverting to the prior system generation if confirmation expires—even when Tailscale and SSH are down—and posting `SmokePassed` or `Degraded` conditions to `POST /v1/machines/{host}/status`.
- Integrate `tools/onix-deploy` with `deploy-guard` so deployments arm the host timer prior to activation, confirm after host smoke checks succeed, and report `Degraded` on local or remote abort.
- Add builder FOD egress isolation NixOS module `nix/modules/build-egress.nix` installing an `ip46tables` `nixbld-egress` chain that blocks `gid=nixbld` traffic to loopback (`127.0.0.0/8`, `::1/128`), RFC1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), link-local (`169.254.0.0/16`, `fe80::/10`), and Tailscale (`100.64.0.0/10`, `fc00::/7`) while permitting DNS and public internet egress.
- Add turnkey Clan service `nix/clan-services/kiln/default.nix`, PromQL alerting rules `nix/monitoring/kiln-alerts.yml`, and signed `harmonia` binary cache post-build hook wiring.

## Impact

- **Files**: `nix/modules/deploy-guard.nix`, `nix/modules/build-egress.nix`, `nix/clan-services/kiln/default.nix`, `nix/monitoring/kiln-alerts.yml`, `tools/onix-deploy`, `flake.nix`.
- **Resilience**: Guarantees self-healing NixOS rollback independent of remote management plane reachability, matching Kiln's machine status model (`SmokePassed` / `Degraded`).
- **Security**: Eliminates SSRF/lateral movement from FOD builders into host loopback, LAN, or Tailscale control planes while preserving public upstream fetches.
- **Operations**: Provides a batteries-included Clan service wiring Kiln control plane, signed `harmonia` store signing/upload, and PromQL SLO alerts.
