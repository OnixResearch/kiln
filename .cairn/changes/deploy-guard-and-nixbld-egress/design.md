## 1. Host-Side Dead-Man's-Switch (`nix/modules/deploy-guard.nix` & `tools/onix-deploy`)

- **Hook & State Layout**:
  - Hooks `system.preSwitchChecks.wait-for-confirmation` and installs `/run/deploy-guard/` state holding `prev_generation`, `target_generation`, `deadline_epoch`, `host`, and `kiln_status_url`.
  - **Bounded Constants**: `DEFAULT_DEPLOY_GUARD_TIMEOUT_SECS = 180`, `MAX_DEPLOY_GUARD_TIMEOUT_SECS = 600`.
- **Scripts**:
  - `arm.sh`: Captures the currently booted/active `/nix/var/nix/profiles/system` symlink target before switch, validates timeout bounds, writes atomic state, and schedules a transient `systemd-run --on-active=<timeout>s` unit executing `revert.sh` locally on the host.
  - `confirm.sh`: Cancels/stops the pending `revert.sh` timer unit, removes the armed marker, and posts `SmokePassed` (`smoke_passed: true`) to `POST /v1/machines/{host}/status` (non-fatal retry/log if Kiln control plane is temporarily unreachable).
  - `revert.sh`: Invoked automatically on timer expiry regardless of Tailscale/SSH state; executes `"$prev_generation/bin/switch-to-configuration" switch`, clears the armed marker, and posts `Degraded` (`smoke_passed: false`, `ready: false`) to `POST /v1/machines/{host}/status`.
- **`tools/onix-deploy` Integration**:
  - When target hosts enable `services.kilnDeployGuard.enable`, `tools/onix-deploy` invokes `arm.sh` before `switch-to-configuration`, runs host smoke checks after switching, and invokes `confirm.sh` upon pass (leaving local `revert.sh` as the fail-safe if network/SSH drops mid-switch).

## 2. Builder FOD Egress Isolation (`nix/modules/build-egress.nix`)

- **Firewall Chain (`nixbld-egress`)**:
  - Managed via `networking.firewall.extraCommands` / `extraStopCommands` (or dedicated systemd pre-network unit) for both IPv4 (`iptables`) and IPv6 (`ip6tables`) under a single `ip46tables` helper.
  - Matches `OUTPUT` packets owned by `-m owner --gid-owner nixbld` and jumps to `nixbld-egress`.
- **Rule Ordering inside `nixbld-egress`**:
  1. `RETURN` (or `ACCEPT` for DNS) on established/related flows and UDP/TCP port `53` to configured recursive resolvers *except* blocked private resolvers unless explicitly allowlisted, or permit DNS (`udp/tcp 53`) before/explicitly as configured while dropping non-DNS private destinations. Specifically: permit configured DNS egress (`--dport 53`), then `DROP`/`REJECT` destinations in:
     - IPv4 loopback `127.0.0.0/8` and IPv6 loopback `::1/128`
     - RFC1918 `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`
     - Link-local `169.254.0.0/16` and IPv6 `fe80::/10`
     - Tailscale CGNAT `100.64.0.0/10` and ULA `fc00::/7` (covering Tailscale IPv6 `fd7a:115c:a1e0::/48`)
  2. `RETURN` for remaining public internet destinations so FODs (`fetchurl`, `fetchFromGitHub`, cargo/npm vendoring) continue working.
- **Teardown Symmetry**: `extraStopCommands` flushes and deletes `nixbld-egress` cleanly without leaving dangling `OUTPUT` jumps.

## 3. Turnkey Clan Service, Signed `harmonia` Hook & PromQL Alerts

- **Clan Service (`nix/clan-services/kiln/default.nix`)**:
  - Exposes typed NixOS/Clan module options for Kiln control-plane (`kiln-fleet` / `kiln-web-service`), `deploy-guard`, `build-egress`, and `harmonia` binary cache integration (`services.harmonia.enable`, `signKeyPaths`, `settings.bind`).
  - Wires `nix.settings.post-build-hook` to a bounded signing/upload script (`nix store sign` with secret key + cache push/pin to configured `harmonia` store) avoiding unbounded store bloat or unauthenticated uploads.
- **PromQL Alert Rules (`nix/monitoring/kiln-alerts.yml`)**:
  - Valid Prometheus rule group (`groups[].rules[]`) covering:
    - `KilnDeployGuardReverted` / `KilnMachineDegraded`
    - `KilnFleetHeartbeatMissing` / `KilnClaimLeaseExpiringWithoutRenewal`
    - `KilnBuildEgressViolation` / `KilnHarmoniaCacheSignFailure`
    - `KilnReconcilerHighErrorRate`
