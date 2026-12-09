## Why

Today, draining a host before reboot or risky NixOS deploys only marks machine placement state—operators still have to manually move Raft leaders, running Cloud Hypervisor microVMs, and bare-metal Rex agent sessions, risking interrupted builds/swarms and orphaned Kiln claims.

## What Changes

- Extend `kiln_machine_drain <host>` with a staged, idempotent, fail-closed zero-downtime evacuation plan:
  1. **Control-plane leader handoff:** Transfer Raft leaders (`kiln-fleet`, `celld`) off `<host>` via preferred-leader transfer and confirm a healthy peer holds leadership.
  2. **MicroVM guest evacuation:** Enumerate running Cloud Hypervisor guests on `<host>` and invoke `move-running-guest-workloads` (`kiln_placement_guest_move_plan`/`_submit`) to pause, checkpoint, transfer, restore, and fence each guest onto compatible healthy peers.
  3. **Bare-metal interactive agent migration:** Migrate remaining live Rex agent sessions via `rex-niri pour --migrate --sync-git --close-source` and atomically transfer active Kiln claim `holder.host` ownership to the destination host.
  4. **Evacuation verification gate:** Run `kiln doctor host <host>` to verify zero active leaders, zero running guests, zero live unmigrated Rex agents, and zero host-bound active claims before marking `<host>` ready for `onix-deploy` / reboot.
- Add `kiln_machine_resume <host>` post-maintenance rebalance hook.

## Impact

- **Dependencies**: `move-running-guest-workloads`, `harden-fleet-deploy-and-diagnostics` (and `onix-core` `rex-agent-continuity-and-rio-ux` + `agent-microvm-rex-mobility`).
- **Files**: `crates/kiln-fleet-core/`, `crates/kiln-fleet/`, `crates/kiln-cli/src/ops_tools/`, `crates/kiln-web-service/`.
- **Testing**: Deterministic drain-plan state machine tests covering full evacuation, fail-closed abort on uncertain guest-move/transfer, Raft quorum preservation, and resume rebalance.
