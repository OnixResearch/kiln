## 1. External prerequisites

- [ ] [serial] Obtain Aspen exclusive guest placement and resource fencing (`fence-guest-placement-ownership`, Aspen #15). r[kiln.sdlc.guest_move]
- [ ] [serial] Obtain Lattice epoch-scoped guest reconnect (`reconnect-restored-guest-sessions`). r[kiln.sdlc.guest_move.scenario.restored]
  - Progress (2026-12-07): both ports are defined in `crates/kiln-hosted/src/guest_move.rs` (`AspenPlacementFencePort`, `LatticeGuestReconnectPort`) and fail closed by default; an in-memory `MoltenAspenPlacementFence` (Molten Raft + coordination fencing) exercises them. The external Aspen #15 and Lattice providers are not obtained, so both stay unchecked.

## 2. Kiln

- [x] [serial] Add pure guest-move plan and step transitions, with refusals for an incompatible destination, a stale fence or placement version, and an uncertain step. r[kiln.sdlc.guest_move]
- [x] [serial] Bind the hosted retained-mobility shell to the ordered steps and Aspen placement grant; retire the source only after an observed fence. r[kiln.sdlc.guest_move.scenario.restored]
- [x] [serial] Add operator-only Fleet routes, the web bridge, authority registration and console controls showing plan, step and outcome. r[kiln.sdlc.guest_move]

## 3. Verification

- [x] [serial] Add positive and negative tests for a completed move, a lost reply at each step, a duplicate source, an incompatible destination and a failed restore. r[kiln.sdlc.guest_move.scenario.uncertain]
  - Hardening (2026-12-07): added `guest_move/hardening_tests.rs` (10 tests): reconnect accepted only at the exact target epoch (stale, equal-to-source and future epochs fail closed, also on reconcile); definitive restore/reconnect failure revokes the destination grant, returning placement to the source under a strictly higher fencing token with one owner; an unconfirmed revoke leaves the move `Uncertain` until Aspen natively reports source ownership; fencing tokens strictly advance across successive moves and stale or forged-source replays are refused; a journaled plan can no longer be re-executed over its own record (`guest_move_replay`).
- [ ] [serial] Qualify on two operator-owned compatible KVM hosts and retain the evidence. r[kiln.sdlc.guest_move.scenario.restored]
  - Open (2026-12-07): two-host qualification on operator-owned KVM hosts has not run; no hardware evidence exists.
