## Context

`move-running-guest-workloads` provides durable pause/checkpoint/transfer/restore for Cloud Hypervisor guests, `harden-fleet-deploy-and-diagnostics` provides detached deploys + `kiln doctor host` + liveness-aware claims, and `onix-core`'s `rex-niri pour --migrate` migrates bare-metal Rex agents. Unifying all three behind `kiln_machine_drain` turns host maintenance into a single zero-downtime operator command.

## Decisions

### Decision: Ordered, journaled 4-stage evacuation with fail-closed gates
Execute stages strictly in order: (1) Raft leader transfer → (2) guest-move evacuation → (3) Rex agent pour-migrate + claim host transfer → (4) `kiln doctor host` verification. Never proceed to deploy/reboot if any stage is `Uncertain` or if draining would violate Raft quorum or disruption budgets (`kiln_disruption_budgets`).

### Decision: Explicit claim holder-host transfer
When migrating a live bare-metal agent session off a draining host, transfer its open Kiln claim `holder.host` atomically under a higher fencing token rather than releasing and re-claiming (preventing another agent from racing into the scope mid-migration).

## Risks / Trade-offs

- Hardware-pinned workloads (e.g. Tenstorrent P150x2 on `britton-desktop`, ROCm on `aspen3`) cannot move to hosts lacking matching accelerators; the drain planner reports them explicitly and respects disruption budgets or `--allow-pinned-stop`.
