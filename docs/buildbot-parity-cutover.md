# Phase 4 Buildbot Shadow Parity, Single-Writer Cutover, and Retirement Runbook

This runbook documents the concrete Phase 4 migration path from legacy
`buildbot-nix` (`buildbot/nix-build`) to Kiln (`kiln/ci`) across
`onixcomputer/onix-core` and representative OnixResearch repositories.

All pure-core invariants referenced by this runbook are enforced in
[`crates/kiln-ci-core/src/parity_cutover.rs`](../crates/kiln-ci-core/src/parity_cutover.rs)
and verified by the conformance suite in
[`crates/kiln-conformance/tests/buildbot_parity.rs`](../crates/kiln-conformance/tests/buildbot_parity.rs).

> **Safety Boundary**: Do **not** edit `/home/brittonr/git/onix-core`, live
> GitHub branch protection rules, live SOPS/clan-vars secrets, or running NixOS
> hosts directly from feature branches. All host configuration changes MUST be
> merged to `onix-core` `main` and applied exclusively via `onix-deploy <host>`
> (which acquires `<host> system` in Kiln, enforces smoke checks, and preserves
> automatic `$PREV_GEN` rollback).

---

## 1. Verified Legacy CI Inventory (`onix-core`, read-only inspection)

Inspected read-only from `/home/brittonr/git/onix-core` on `2026-12-03`:

### 1.1 Active Legacy Builders & Control Plane

| Component | Host | Module / Inventory Source | Role & Capacity | Nix Systems |
| --- | --- | --- | --- | --- |
| `buildbot` master | `aspen1` | `modules/buildbot/default.nix`, `inventory/services/services.ncl:1356-1383` | `buildbot-master.service` (`buildbot.blr.dev`, `evalWorkerCount = 8`, `evalMaxMemorySize = 4096` MB, `admins = ["brittonr"]`) | `x86_64-linux`, `aarch64-darwin`, `aarch64-linux` |
| `buildbot` worker | `aspen1` | `modules/buildbot/default.nix:236-268`, `inventory/services/services.ncl:1381` | `buildbot-worker.service` (`workerName = "aspen1"`, `workerCores = 16`, `workers = 16`) | `x86_64-linux`, `aarch64-darwin`, `aarch64-linux` |
| `buildbot-effects` wrapper | `aspen1` | `modules/buildbot/effects-package.nix` | `overridePythonAttrs` wrapper injecting `pkgs.bubblewrap` into `PATH` | `x86_64-linux` |
| Flake inputs | repo | `flake.nix:156-157`, `flake.nix:170-171`, `flake.nix:367` | `buildbot-nix`, `hercules-ci-effects`, `kiln-ci-legacy` | — |
| Package allowlist | OnixOS | `onixos/host/package-policy.nix:67-68` | `"buildbot"`, `"buildbot-worker"` | — |

### 1.2 Required Status Contexts, Consumers, & Notifications

- **Required legacy status context**: `buildbot/nix-build`
- **GitHub App / Discovery**: `appId = 3086395`, `oauthId = "Ov23livGR1RdLhArTbJI"`, repository discovery topic `buildbot-nix-brittonr`
- **Failure notification hook**: `ntfyUrl = "https://ntfy.sh/onix-buildbot"` (`notify-build` post-build step)
- **Primary consumers**: `onixcomputer/onix-core` (all checks composed in `flake-outputs/checks.nix`), plus pilot OnixResearch repositories carrying the `buildbot-nix-brittonr` topic (e.g., `OnixResearch/kiln`)
- **Rollback owner**: `@brittonr` (escalation & announcements in `bots.announce` on `swarm.blr.dev`)

### 1.3 Scheduled Jobs & Production Effects

| Schedule / Effect | Repository | Cadence | Implementation | Credential Scope |
| --- | --- | --- | --- | --- |
| `flake-update` | `onixcomputer/onix-core` | Mon & Thu `04:00 UTC` | `flake-outputs/effects.nix` (`herculesCI.onSchedule.flake-update.outputs.effects.update` via `hci-effects.flakeUpdate` pushing `auto/flake-update` -> PR to `main`) | `onix-effects-secrets` (`effectsSecrets."github:onixcomputer/onix-core" = true`) |

### 1.4 Legacy GC-Root Prefixes

| Host | Prefix | Owner Service | Action at Retirement |
| --- | --- | --- | --- |
| `aspen1` | `/var/www/buildbot/nix-outputs/` | `buildbot-master` (`outputsPath`, tmpfiles `0755 buildbot buildbot`) | Unlink **only** after `RetirementVerifier` confirms replacement Kiln roots resolve in store |
| `aspen1` | `/nix/var/nix/gcroots/per-user/buildbot` | `buildbot-worker` | Unlink **only** after `RetirementVerifier` confirms replacement Kiln roots resolve in store |

### 1.5 Binary Cache Writers, Signing Keys, & Credentials

| Credential / Writer | Host / Scope | Store / Generator | Cutover & Retirement Disposition |
| --- | --- | --- | --- |
| `buildbot-github` | `aspen1` | `vars/per-machine/aspen1/buildbot-github/` (`app-secret-key`, `oauth-secret`, `webhook-secret`) | Revoke GitHub App installation / webhooks at cutover; **retire** after rollback window |
| `buildbot-worker` | `aspen1` | `vars/per-machine/aspen1/buildbot-worker/` (`password`, `workers`) | Quiesce at cutover; **retire** after rollback window |
| `onix-effects-secrets` | `aspen1` | `vars/per-machine/aspen1/onix-effects-secrets/` (`secrets-json`, GitHub PAT `contents:write`, `pull_requests:write`) | **MUST drain & revoke BEFORE granting Kiln effect authority**; retire after rollback window |
| `harmonia` (`aspen1:5000`) | `aspen1` (`100.100.103.95:5000`) | `modules/harmonia/default.nix`, `vars/per-machine/aspen1/nix-signing-key/` | **PRESERVE** binary cache & signing key (`nix-signing.nix`); enforce single-writer CI publication |
| `niks3` (`aspen1:39400`) | `aspen1` server + `aspen1`/`aspen2`/`aspen3`/`britton-desktop` uploaders | `modules/niks3/default.nix`, `vars/shared/niks3-nix-cache-{api,storage,metadata-backup}` | **PRESERVE** cache service; shadow Kiln uses read-only cache access only |

### 1.6 Firewall & Ingress Openings (Legacy Buildbot Only)

- `modules/buildbot/default.nix:231`: `networking.firewall.allowedTCPPorts = [ 80 ];` on `aspen1` (verify whether other `aspen1` services such as `matrix.onix.computer` or `onix.computer` still require port `80` before closing host firewall port `80`).
- `inventory/services/services.ncl:639`: Cloudflare tunnel `aspen1-services` ingress `"buildbot.blr.dev" = "http://localhost:80"` — remove at retirement.

### 1.7 Infrastructure That MUST Remain Preserved Across Retirement

- **`nix-daemon`** and `store-maintenance` (`modules/nix-gc/default.nix`, `fast-nix-gc`, `retentionDays = 14`, daily schedule) on all NixOS hosts.
- **`nix-build-farm`** (`inventory/services/services.ncl:512-533`: `aspen1` scheduler/balancer on `aspen1.local:50051`, `aspen1` & `aspen2` worker nodes, clients `bonsai`, `aspen3`, `britton-desktop`, CA `vars/shared/nix-build-farm-ca`).
- **SSH remote builders**: `vars/per-machine/{aspen1,aspen3}/nix-builder-ssh/`, `onixos/secrets/machines/aspen2/nix-builder-ssh/`, and `inventory/tags/builder-targets.ncl` (`britton-air` `aarch64-darwin`).
- **Per-machine Nix signing keys & cross-trust**: `inventory/tags/common/nix-signing.nix` and `vars/per-machine/*/nix-signing-key/`.
- **Kiln control plane & adapters**: `modules/kiln-factory/default.nix` (`britton-desktop`, `kiln.blr.dev`), `modules/kiln-aspen-radicle-ci` (`aspen1`), and `kiln-adapter-nix` / `nix-eval-jobs` wasm overlay (`inventory/tags/common/shared-nix.nix:75`).

---

## 2. Stage 1 — Isolated Shadow Parity (`r[kiln.ci.shadow.parity]`)

Goal: Prove semantic parity between live Buildbot and shadow Kiln on identical
immutable revisions with **zero** production effects and **zero** shared cache
writes.

### 2.1 Strict Shadow Isolation Contract

Configure `ShadowIsolationPolicy` with:
1. `shadow_context = "kiln/ci-shadow"` (distinct from `buildbot/nix-build` and `kiln/ci`).
2. `shadow_gc_root_prefix = "/nix/var/nix/gcroots/kiln-shadow"` (disjoint from `/var/www/buildbot/nix-outputs`, `/nix/var/nix/gcroots/per-user/buildbot`, and `/nix/var/nix/gcroots/kiln`).
3. `cache_access = ShadowCacheAccess::ReadOnly` (read-only substitution from `harmonia` / `niks3`; zero uploads or narinfo writes).
4. `production_effects = ShadowEffectsPolicy::Disabled` (no `flake-update` pushes, PRs, or deployments).

Any side-effect attempt emitted in shadow mode fails closed immediately via
`ShadowIsolationPolicy::deny_side_effect`.

### 2.2 Required Qualification Matrix & Drills

Execute `ShadowParityComparator::qualify_batch` over identical immutable
revisions covering all 6 required `RunCategory` cohorts:
- `PullRequest`
- `DefaultBranch` (`main`)
- `Nightly`
- `Failed` (including eval errors and `DependencyFailed` cascades)
- `Cancelled` (superseded push / operator cancel)
- `MultiArch` (`x86_64-linux`, `aarch64-linux`, `aarch64-darwin`)

Parity compares selected `(attr_path, system)` sets, `AttrOutcomeKind`,
dependency outcome maps, retained store objects, and `AggregateGateDecision`
while explicitly ignoring `finish_sequence` and `raw_log_excerpt`.

Run and archive BLAKE3 receipts for all 4 operational resilience drills:
1. `CoordinatorRestart` — restart Kiln coordinator mid-evaluation/build; verify resume/reconciliation converges without duplicate side effects.
2. `GcDuringSwap` — run `fast-nix-gc` during shadow GC-root atomic swap; verify zero dangling roots or big-GC-lock deadlocks.
3. `ForgeRateLimit` — inject GitHub API `403`/`429` rate-limit responses; verify status outbox backoff and eventual convergence.
4. `RollbackDrill` — rehearse the single-writer rollback state transitions end-to-end before touching production branch protection.

**Gate**: `ShadowParityComparator::qualify_batch` MUST mint a sealed
`ShadowParityQualification` with `unexplained_count == 0` across all 6 cohorts
and all 4 drills (any intentional legacy-bug fix requires an explicit
`ExplainedDivergence` rationale). Archive the signed `batch_receipt_blake3`.

---

## 3. Stage 2 — Single-Writer Cutover & Rollback (`r[kiln.ci.cutover.single_writer]`)

Cut over one repository at a time (pilot OnixResearch repo first, then
`onixcomputer/onix-core`), governed by `SingleWriterCutoverMachine::start`
(which statically requires `&ShadowParityQualification`).

### 3.1 Forward Cutover Sequence (Strict Single-Writer Order)

1. **Add-Then-Remove Branch Protection (`AddKilnRequiredCheck`)**:
   - Add `kiln/ci` as a required status check alongside `buildbot/nix-build`.
   - Writer authority remains `ActiveWriterAuthority::LegacyOnly`.
2. **Verify Live Green Cycle (`RecordKilnGreenCycle`)**:
   - Confirm at least one live PR and Merge Train merge succeeds under `kiln/ci` alongside `buildbot/nix-build`.
3. **Drain Legacy In-Flight Work (`DrainLegacyInFlight`)**:
   - Pause new Buildbot build/effect triggers for the repository.
   - Wait until `active_legacy_builds == 0` and `active_legacy_effects == 0`.
4. **Revoke Legacy Writer Credentials (`RevokeLegacyCredentials`)**:
   - Revoke `onix-effects-secrets` GitHub PAT and disable Buildbot's cache-publishing hooks for the repository; record `revocation_receipt_blake3`.
   - State machine enters `CutoverPhase::AuthorityQuiesced` with `ActiveWriterAuthority::NoneDrainingOrRevoked` (zero active writers).
5. **Grant Exclusive Kiln Authority via Single-Trunk Deploy (`GrantKilnWriteAuthority`)**:
   - Merge host module updates (`modules/kiln-factory`, Kiln CI automation config) to `onix-core` `main`.
   - Deploy hosts strictly via `onix-deploy <host>` from `onix-core` `main` (verifying smoke checks pass and `$PREV_GEN` rollback remains armed).
   - State machine enters `CutoverPhase::KilnAuthoritative` with `ActiveWriterAuthority::KilnOnly`.
6. **Remove Legacy Required Check (`RemoveLegacyRequiredCheck`)**:
   - Remove `buildbot/nix-build` from branch protection, leaving `kiln/ci` as the sole required aggregate check (`CutoverPhase::CutoverComplete`).

### 3.2 Single-Writer Rollback Sequence (Never Dual-Writer)

If any regression occurs during the rollback window, **never** re-enable
Buildbot effect/cache writers while Kiln still holds write authority:

1. `RollbackRestoreLegacyCheck`: Re-add `buildbot/nix-build` alongside `kiln/ci`.
2. `RollbackDrainAndRevokeKiln`: Pause Kiln triggers, drain `active_kiln_builds == 0 && active_kiln_effects == 0`, and revoke Kiln writer/effect scopes -> `ActiveWriterAuthority::NoneDrainingOrRevoked`.
3. `RollbackRestoreLegacyAuthority`: Restore legacy credentials and re-activate host config via `onix-deploy <host>` from `onix-core` `main` (or `$PREV_GEN` rollback) with passing smoke checks -> `ActiveWriterAuthority::LegacyOnly`.
4. `RollbackRemoveKilnRequiredCheck`: Remove `kiln/ci` from branch protection once `buildbot/nix-build` is gating cleanly.

---

## 4. Stage 3 — Legacy CI Retirement (`r[kiln.ci.retire.clean]`)

Execute only after the post-cutover rollback window elapses with zero
regressions (`rollback_window_elapsed == true`, `regressions_during_window == 0`).

### 4.1 Verify-Before-Delete Preconditions (`RetirementVerifier::verify_plan`)

1. Verify every cut-over repository has latest-green Kiln GC roots under
   `/nix/var/nix/gcroots/kiln/...` whose targets resolve in `/nix/store/` on the
   owning host (`resolved_in_store == true`).
2. Verify archived historical Buildbot build records for every cut-over
   repository carry a valid, verified BLAKE3 archive receipt.
3. Confirm `PreservedInfrastructureStatus` is all-true:
   - `nix_daemon_active = true`
   - `remote_builders_configured = true`
   - `kiln_adapter_nix_operational = true`
   - `kiln_ci_gating_active = true`
4. Authorize the exact action list via `RetirementVerifier::verify_plan` (fails
   closed if any action attempts to unlink a Kiln root, disable `nix-daemon` /
   `nix-build-farm*` / `kiln-*`, remove `nix-signing-key` / `nix-builder-ssh`,
   or remove `kiln-adapter-nix`).

### 4.2 Decommissioning via `onix-core` `main` + `onix-deploy`

1. Unlink legacy GC roots under `/var/www/buildbot/nix-outputs/` and
   `/nix/var/nix/gcroots/per-user/buildbot` after `RetirementAuthorization` is
   minted.
2. Remove the `buildbot` service instance from `inventory/services/services.ncl`,
   the `"buildbot.blr.dev"` ingress from `cloudflare-brittonr`, `modules/buildbot/`,
   the `"buildbot"` entry in `modules/default.nix`, `flake-outputs/effects.nix`
   legacy `herculesCI` wiring (once replaced by Kiln declarative effects),
   `buildbot-nix` / `hercules-ci-effects` flake inputs, and `onixos/host/package-policy.nix`
   Buildbot entries.
3. Remove legacy GitHub webhooks, GitHub App (`appId = 3086395`) installation,
   and `vars/per-machine/aspen1/{buildbot-github,buildbot-worker,onix-effects-secrets}/`.
4. Deploy `aspen1` via `onix-deploy aspen1` from `onix-core` `main`.

### 4.3 Post-Retirement End-to-End Smoke Verification

Run `RetirementVerifier::verify_post_retirement_smoke` confirming:
- `nix-daemon.service`, `nix-build-farm`, SSH remote builders, and `kiln-adapter-nix` are healthy;
- a fresh PR run and a nightly run complete end-to-end through Kiln (`kiln/ci`), realizing via `nix-daemon`, retaining roots under `/nix/var/nix/gcroots/kiln`, and publishing forge status;
- `systemctl list-units '*buildbot*' '*nixbot*'` and process checks return **zero** legacy units or processes.

---

## 5. Automated Verification Commands

```bash
cargo check --locked -p kiln-ci-core --no-default-features
cargo test --locked -p kiln-ci-core -p onix-kiln-core -p kiln-conformance --test buildbot_parity
cargo clippy --locked -p kiln-ci-core -p kiln-conformance --all-targets -- -D warnings
```
