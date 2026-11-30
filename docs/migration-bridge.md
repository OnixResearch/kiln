# Migration bridge

`kiln-microvm::bridge` is the pure admission layer for one VM-specific Cloud
Hypervisor migration bridge. It binds the exact migration operation, session,
attempt/fence, checkpoint manifest identity, source and target placement,
authenticated endpoint public keys, protected local Unix sockets, protocol
generation and bounded stream resources.

Admission requires precopy mode, one connection, nonzero bounds and exact
matching of every independently resolved fact. Zero endpoints, equal endpoints,
same-host/non-advancing placements, unsafe or non-absolute sockets, postcopy or
memfd modes, wrong peers and wrong protocol generations are refused.

## Transport: Aspen's direct-stream profile

`runtime/kiln-migration-bridge` carries one admitted plan's Cloud Hypervisor v54
precopy byte stream (one connection, no memfds, no postcopy) between a protected
source Unix socket and a protected destination Unix socket through Aspen's
admitted `molten-iroh-direct-lan-stream-v1` profile. It implements Aspen's
public `molten::fabric_transport::ProtectedSocketService`; no Iroh connection
type crosses the boundary. Aspen owns actual-peer binding, the 32-byte
operation preface, framed copying with a BLAKE3 digest and acknowledgement per
frame, one unacknowledged frame, half-close, cancellation, cleanup and canonical
`fabric-direct-stream-evidence-v1` evidence. Kiln owns the operation.

Kiln's own Iroh migration endpoint (`kiln-adapter-iroh::migration`) was removed
by the Cairn change `carry-ch-migration-over-aspen-direct` (operator decision 5,
2026-11-29). It had no callers in the workspace, runtimes, Nix checks or docs.
The bounded workflow exchange in `kiln-adapter-iroh` is unchanged.

### Selected cohort

| Component | Selection | Pinned in |
| --- | --- | --- |
| Aspen/Molten | `admit-direct-lan-streams` profile at `molten` revision `7d1cbbb9f08895742bd7b82598a4148010e99913` | the single `molten` git rev in `runtime/kiln-migration-bridge/Cargo.toml` |
| Iroh | **1.1.0** with `iroh-base` 1.1.0, `iroh-relay`/`iroh-dns` 1.1.0 and `noq`/`noq-proto`/`noq-udp` 1.2.0, the cohort Aspen `7d1cbbb9f` and `runtime/kiln-aspen-host` lock | `iroh = "=1.1.0"` and the runtime's `Cargo.lock` |
| Bridge admission | `kiln-microvm` at published revision `09326e92251c5a3dc690b5e707a586837c3e5202`, whose `bridge` module equals the workspace copy | the runtime's `Cargo.toml` |
| Cloud Hypervisor | v54.0.0 from the Kiln flake's nixpkgs (`.#lattice-worker-guest` links it) | `flake.lock` |

Iroh 1.1.0 is the qualified version (operator decision 5). A later Aspen
revision replaces the Molten rev in that one `Cargo.toml` line plus a lock
refresh that keeps this Iroh/NOQ cohort. Kiln's root workspace lock still
resolves `iroh-base`/`noq` 1.5.0 for the workflow adapter; that is not this
bridge's cohort. `runtime/kiln-aspen-host` (the CI host) stays on Molten
`22f8ded2`; its port to current Molten is tracked by
`port-aspen-host-to-current-molten`.

### Mapping and authority order

Both hosts derive the Aspen profile, protocol, bounds, peer bindings and request
from the same admitted plan and its BLAKE3 plan identity; the source derives the
expected listener binding from the plan, never from the received handoff. A
crossed plan therefore fails endpoint import or the operation preface before
any consumption.

- ALPN `kiln/ch-migration/direct/1`, service `kiln-ch-migration-precopy`,
  protocol generation = the plan's `protocol_generation`.
- The target listens (`direct::Acceptor`) on an explicit numeric unicast address;
  the source dials from an explicit address. Each host's key must be the plan's
  endpoint key for its side, or the bridge refuses before binding.
- Bounds: 1 MiB frames; `max_stream_bytes` per direction; one frame slot per byte
  plus FIN; `deadline_ms` as the total deadline (more than 300,000 ms is refused,
  not shortened); 30 s idle; 10 s cleanup; one connection and one stream.
- `authorize` checks the authenticated peer against the plan, rechecks current
  authority and then consumes the operation exactly once. `check_current` runs
  before opening and on every frame. Every failure after consumption requires
  reconciliation and is never replayed.
- The source binds a fresh listener (mode 0600) before the operation and accepts
  the source VMM only in `open`; the target connects to the destination VMM's
  `receive-migration` socket only in `open`. Socket directories must be
  canonical, owned by the bridge user and mode 0700; the target socket must have
  no group/other bits. An existing socket is never unlinked or reused. The Unix
  peer must be the admitted VMM uid and pid.
- `Delivered` needs Aspen `clean`/`delivered`, observed transport cleanup and,
  on the target, observed listener closure. `Refused` means not consumed.
  Anything else is `ReconcileRequired`. No receipt commits placement, resumes
  the destination or retires the source.

### Qualification ledger and CLI

The CLI uses `qualification::OperatorReservation`, an explicit, experimental
ledger: an operator-supplied expectation file, a create-only fsynced
`consumed-<side>-<plan>` marker and `outcome-<side>-<plan>.json` in a private
state directory, a `revoked` file for revocation, and a check that the VMM pid
still runs the admitted executable. It is not placement or resource authority.

```console
kiln-migration-bridge public-key KEY
kiln-migration-bridge <source|target> --plan FILE --expectation FILE --key FILE \
  --bind IP:PORT --handoff FILE --state DIR --evidence DIR --vmm-pid PID --vmm-binary PATH
```

The target writes the canonical handoff (create-only) and prints
`READY handoff=…`; the source reads it. Each side writes
`<side>-evidence.preserves` and `<side>-outcome.json` into a create-only
evidence directory. Before any effect the CLI requires `/dev/kvm`, a
`/nix/store` VMM binary reporting `cloud-hypervisor v54.0.0`, and a VMM pid
running that binary. Missing prerequisites print `SKIP:` and exit 77;
`KILN_MICROVM_REQUIRED=1` makes them exit 1. Exit codes: 0 delivered, 1 refused
before any effect, 2 refused before consumption, 3 consumed and uncertain.
SIGINT/SIGTERM cancel the operation while it runs to bounded terminal evidence.

## Coordinated checks

```console
cargo test --locked -p kiln-adapter-iroh
cargo test --locked -p kiln-microvm
cargo test --locked -p kiln-hosted --lib microvm
(cd runtime/kiln-migration-bridge && cargo test --locked --all-targets --all-features)
(cd runtime/kiln-migration-bridge && cargo clippy --locked --all-targets --all-features -- -D warnings)
nix build path:$PWD#checks.x86_64-linux.kiln-migration-bridge-package --no-link -L
nix build path:$PWD#checks.x86_64-linux.kiln-migration-bridge-octet-deny-all --no-link -L
```

The runtime tests use real Aspen endpoints on explicit loopback and real Unix
sockets, with the test process as both VMM peers: delivery of multi-frame
request/response rounds with half-close, a crossed plan, a wrong host key, an
oversized deadline, a shared socket directory, an existing source socket,
revocation, replay, cancellation and a wrong VMM peer. None is two-host or CH
qualification.

## Two-host Cloud Hypervisor v54 precopy runbook

Source aspen1 (192.168.1.239, ssh `aspen1.local`), target aspen3 (192.168.1.132,
ssh alias `aspen3-1`), UDP `PORT=47923`: onix-core declares that port on both
hosts for Aspen's direct streams, accepting each from the other's address. The
operator holds both machine claims. The source is paused before
`send-migration`, so CH v54 sends `CompletePaused` and the destination stays
paused; **never resume the destination**. Both hosts are Ryzen AI MAX+ 395 with
microcode `0xb700037`, but their kernels differ (7.3.0 and 6.18.60), so the run
qualifies the byte stream; the destination's restore outcome is recorded, not
claimed. This pair replaces decision 5's britton-desktop → aspen3, which is not
run.

### 0. Build and stage (britton-desktop)

```sh
set -euo pipefail
export KILN_MICROVM_REQUIRED=1
KILN_REV=<pushed Kiln commit>          # exact revision under test
PORT=47923
nix build "git+https://github.com/OnixResearch/kiln?rev=$KILN_REV#kiln-migration-bridge" --out-link /tmp/kbq-bridge
nix build "git+https://github.com/OnixResearch/kiln?rev=$KILN_REV#lattice-worker-guest" --out-link /tmp/kbq-guest
BRIDGE=$(readlink -f /tmp/kbq-bridge)/bin/kiln-migration-bridge
GUEST=$(readlink -f /tmp/kbq-guest)
CH=$(readlink -f "$GUEST/cloud-hypervisor"); CHR=$(dirname "$CH")/ch-remote
for h in aspen1.local aspen3-1; do
  nix copy --to "ssh-ng://$h" "$(readlink -f /tmp/kbq-bridge)" "$GUEST"
  # aspen3 GCs at min-free; root the closures on each host before use
  ssh "$h" sh -c "'nix-store --add-root /tmp/kbq-root-bridge -r $(readlink -f /tmp/kbq-bridge) && nix-store --add-root /tmp/kbq-root-guest -r $GUEST'"
done
"$CH" --version                         # must print: cloud-hypervisor v54.0.0
```

### 1. Per-run directories, keys and plan (repeat per case with a fresh RUN)

Run on **both** hosts, with the same `RUN`, `BRIDGE`, `GUEST`, `CH`, `CHR`:

```sh
umask 077
RUN=<UTC timestamp>-<case>   # chosen once and set identically on both hosts
Q=/tmp/kbq-$RUN; export RUN Q
install -d -m 0700 "$Q" "$Q/sock" "$Q/state" "$Q/keys"
head -c 32 /dev/urandom > "$Q/keys/host.key"; chmod 0600 "$Q/keys/host.key"
"$BRIDGE" public-key "$Q/keys/host.key" > "$Q/keys/host.pub.json"
```

Copy each host's `host.pub.json` to the other as `source.pub.json` /
`target.pub.json`, then on both hosts write the same plan and, separately, the
operator's expectation (both from the same run facts):

```sh
nix shell nixpkgs#jq nixpkgs#b3sum -c sh -c '
id() { printf "%s/%s" "$RUN" "$1" | b3sum --no-names; }
for file in plan expectation; do jq -n \
  --arg op "$(id operation)" --arg session "$(id session)" --arg exec "$(id execution)" \
  --arg vm "$(id vm)" --arg attempt "$(id attempt)" --arg checkpoint "$(id checkpoint)" \
  --argjson src "$(jq .id "$Q/keys/source.pub.json")" --argjson dst "$(jq .id "$Q/keys/target.pub.json")" \
  --arg ssock "$Q/sock/source.sock" --arg tsock "$Q/sock/target.sock" \
  "{schema:\"kiln.migration-bridge.v2\", operation:\$op, session:\$session, execution:\$exec, vm:\$vm,
    attempt:\$attempt, fence:1, checkpoint:\$checkpoint,
    source:{host:\"aspen1\",generation:1}, target:{host:\"aspen3\",generation:2},
    source_endpoint:{id:\$src}, target_endpoint:{id:\$dst},
    source_socket:\$ssock, target_socket:\$tsock, protocol_generation:1, memory_mode:\"precopy\",
    max_connections:1, max_stream_bytes:2147483648, deadline_ms:300000}" > "$Q/$file.json"; done'
```

On the source host the key file stays `host.key` and its public half is
`source.pub.json`; on the target, `target.pub.json`.

### 2. Destination VMM and target bridge (aspen3)

```sh
"$CH" --api-socket path="$Q/api.sock" > "$Q/vmm.log" 2>&1 &  DEST_VMM=$!
"$CHR" --api-socket "$Q/api.sock" receive-migration receiver_url="unix:$Q/sock/target.sock" > "$Q/receive.log" 2>&1 &
while [ ! -S "$Q/sock/target.sock" ]; do sleep 0.1; done
"$BRIDGE" target --plan "$Q/plan.json" --expectation "$Q/expectation.json" --key "$Q/keys/host.key" \
  --bind 192.168.1.132:$PORT --handoff "$Q/handoff.preserves" --state "$Q/state" \
  --evidence "$Q/evidence" --vmm-pid $DEST_VMM --vmm-binary "$CH" > "$Q/bridge.log" 2>&1 &
TARGET_BRIDGE=$!
until grep -q '^READY' "$Q/bridge.log"; do sleep 0.1; done
```

### 3. Source VMM, pause and send (aspen1)

```sh
scp aspen3-1:"$Q/handoff.preserves" "$Q/handoff.preserves"
"$CH" --api-socket path="$Q/api.sock" --kernel "$GUEST/vmlinux" --initramfs "$GUEST/initrd" \
  --cmdline "console=ttyS0 reboot=k panic=-1 quiet rdinit=/init i8042.nokbd i8042.noaux 8250.nr_uarts=1 tsc=reliable" \
  --cpus boot=1 --memory size=768M --vsock cid=3,socket="$Q/vsock.sock" \
  --serial file="$Q/serial.log" --console off --seccomp true > "$Q/vmm.log" 2>&1 &
SRC_VMM=$!
sleep 10; "$CHR" --api-socket "$Q/api.sock" info > "$Q/info-before.json"   # state Running
"$CHR" --api-socket "$Q/api.sock" pause
"$CHR" --api-socket "$Q/api.sock" info > "$Q/info-paused.json"           # state Paused
"$BRIDGE" source --plan "$Q/plan.json" --expectation "$Q/expectation.json" --key "$Q/keys/host.key" \
  --bind 192.168.1.239:0 --handoff "$Q/handoff.preserves" --state "$Q/state" \
  --evidence "$Q/evidence" --vmm-pid $SRC_VMM --vmm-binary "$CH" > "$Q/bridge.log" 2>&1 &
SOURCE_BRIDGE=$!
while [ ! -S "$Q/sock/source.sock" ]; do sleep 0.1; done   # send within the 30 s idle bound
"$CHR" --api-socket "$Q/api.sock" send-migration destination_url="unix:$Q/sock/source.sock",memory_mode=precopy \
  > "$Q/send.log" 2>&1; echo "send-migration exit=$?" >> "$Q/send.log"
wait $SOURCE_BRIDGE; echo "bridge exit=$?" >> "$Q/bridge.log"
```

### 4. Observe without resuming, then tear down

```sh
# aspen3
wait $TARGET_BRIDGE; echo "bridge exit=$?" >> "$Q/bridge.log"
"$CHR" --api-socket "$Q/api.sock" info > "$Q/info-after.json"   # expected state Paused; DO NOT resume
"$CHR" --api-socket "$Q/api.sock" shutdown-vmm
# aspen1: on success the source VMM has exited (CH v54); otherwise record and shut it down
kill -0 $SRC_VMM 2>/dev/null && { "$CHR" --api-socket "$Q/api.sock" info > "$Q/info-after.json"; "$CHR" --api-socket "$Q/api.sock" shutdown-vmm; }
# both hosts: run manifest
{ echo "run=$RUN kiln=$KILN_REV"; hostname; uname -a; grep -m1 'model name' /proc/cpuinfo;
  grep -m1 microcode /proc/cpuinfo; nix shell nixpkgs#cpuid -c cpuid -1 -r | b3sum; ip -br addr;
  nix path-info -r "$BRIDGE" | sort | b3sum; b3sum "$CH" "$GUEST/vmlinux" "$(readlink -f "$GUEST/initrd")"; date -u; } > "$Q/manifest.txt"
```

Retain both hosts' `$Q` directories (minus `keys/host.key`) under
`evidence/two-host-<date>/` in the Cairn change that requests the run.

### Positive acceptance

Both bridges exit 0 with `verdict=delivered`; both `*-outcome.json` show
`terminal: clean`, `delivery: delivered`, `path: direct-ip`,
`automatic_retry_count: 0`, `cleanup_observed: true` and
`placement_committed: false`; the source's `sent_bytes` equals the target's
`received_bytes` and vice versa; `send-migration` succeeds; the destination
`info-after.json` reports `Paused` and was never resumed. Each
`*-evidence.preserves` hashes (canonical BLAKE3) to its `evidence_ref`, with
distinct actual peers on the two hosts.

### Fault cases (each a fresh `RUN` and plan)

| Case | Injection | Expected |
| --- | --- | --- |
| Replay | After a delivered case, rerun steps 2–3 with its plan, expectation, keys and `state/`, a fresh `--handoff` and `--evidence` path, and its stale `sock/source.sock` and `sock/target.sock` removed (reusing `$Q/evidence` only tests the create-only evidence guard) | Both exit 2 `refused` on the consumed marker; no new ledger marker; no bytes reach either VMM |
| Wrong peer | Target plan/expectation names a third key as the source endpoint | Source exit 2 (endpoint import refused); target refuses or is stopped with `kill -TERM` before consumption, exit 2; no consumed markers |
| Cancellation | `kill -TERM $SOURCE_BRIDGE` 2 s after `send-migration` starts | Both exit 3, source terminal `cancelled`; `send-migration` fails; record source and destination VMM state |
| Reset | `kill -KILL $TARGET_BRIDGE` 2 s after `send-migration` starts | Source exit 3 (disconnected/reset); target leaves only its consumed marker (reconcile); destination receive fails |
| Revocation | `touch $Q/state/revoked` on aspen3 2 s after `send-migration` starts | Both exit 3; no later frames |
| Backpressure | `kill -STOP $DEST_VMM` for 10 s during transfer, then `kill -CONT $DEST_VMM`. **Deviation:** only for this case, start the destination VMM with `--seccomp log`, because CH v54 under `--seccomp true` dies with SIGSYS on `restart_syscall` after SIGCONT | Both exit 0; `duration_ms` ≥ 10,000; bytes equal; destination `Paused`; record the kernel's seccomp log lines |
| Idle bound | `kill -STOP $DEST_VMM` for 40 s | Both exit 3 (timeout); `kill -CONT` then record |
| Wrong VMM | Start the target bridge with `--vmm-pid` of `sleep 600 &` | Exit 1 with `KILN_MICROVM_REQUIRED=1: VMM process … runs …`; no socket, network or ledger effect |
| Clean EOF | The positive run | Both half-closes acknowledged; `clean` |

A lost final CH acknowledgement (CH #9208) is not injectable at this boundary
and is not claimed. Record every non-positive outcome verbatim, including VMM
states after failure.

**Runbook caveat:** `ch-remote send-migration` returns 0 as soon as CH accepts
the request. A failed send appears only in the source `vmm.log` (`Migration
failed …`), and the source VMM is left `Paused`.

### Recorded run (aspen1 → aspen3, 2026-11-29)

Evidence and `run-manifest.json` are in
`.cairn/archive/2026-11-30-carry-ch-migration-over-aspen-direct/evidence/two-host-20261129/`.

- **Positive:** met every criterion. 805,347,678 bytes went source to target
  and 256 back, `clean`/`delivered`, and the destination stayed `Paused`.
- **Matched the table:** cancellation, reset, revocation, idle bound, wrong
  peer and wrong VMM.
- **Replay** (rerun with the procedure above): both sides exited 2 `refused`
  with terminal `denied`, no new ledger marker and no bytes. The first attempt
  reused `$Q/evidence`, so it tested the evidence-directory guard, not replay;
  it is kept on record under that label.
- **Backpressure with `--seccomp true`** is kept as a Cloud Hypervisor v54
  finding. Both bridges held through the 10 s stop. On `kill -CONT`, CH's
  seccomp filter killed the destination with SIGSYS (syscall 219,
  `restart_syscall`, thread `migrate-receive`), so both bridges exited 3
  `disconnected`. The idle-bound case shows the same death after its timeout.
  A stopped seccomp-on CH VMM cannot resume.
- **Backpressure with `--seccomp log`** on the destination only: both bridges
  exited 0 `delivered`. `duration_ms` was 24,493 at the source and 35,491 at
  the target. 805,347,720 bytes went across, and the destination stayed
  `Paused`. The kernel logged one seccomp line: `type=1326 …
  comm="migrate-receive" … syscall=219 … code=0x7ffc0000`.

## Non-claims

The runtime tests and any single run prove only the bounded byte stream between
protected local sockets for the recorded cohort. No placement authority,
resource or volume fencing, destination resume, source retirement, guest
Ethernet/TCP continuity, downtime, live-migration, relay/WAN/NAT or
homogeneous-CPU restore qualification is claimed. Aspen's NOQ endpoint-wide
unauthenticated handshake bounds are not configurable, so no pre-TLS DoS claim
is made. Maintenance owner is Kiln's migration bridge runtime; Aspen owns the
direct-stream mechanism and onix-core owns deployment.
