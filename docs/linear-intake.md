# Linear Issue Intake & Live Claim Mirror

Kiln supports **Linear** as a first-class, swappable work source (`WorkSourceKind::LinearIssue`, serialized as `"linear_issue"`) alongside or instead of GitHub Issues and Cairns, plus an opt-in **Live Claim Mirror** (`linear_mirror` in `fleet.json`) while keeping Kiln's SQLite ledger as the sole atomic CAS/fencing/path-overlap/TTL claim authority.

## Architecture

- **Provider-neutral core (`crates/kiln-impl-core`, `crates/kiln-provider-api`)**: defines `WorkSourceKind::LinearIssue` (`"linear_issue"`) and the versioned `IssueTrackerPort` (`crates/kiln-provider-api/src/issue_tracker.rs`) with zero Linear/GitHub/Jira types in core crates. Unsupported capabilities fail closed before external effects.
- **Versioned adapter (`crates/kiln-adapter-linear`)**:
  - **Pure core (`policy.rs`, `intake.rs`, `mirror.rs`)**: typed `LinearIntakePolicy`, Linear `0..=4` -> Kiln `u8` priority mapping (`1=Urgent -> 100`, `2=High -> 75`, `3=Medium -> 50`, `4=Low -> 25`, `0=None -> 10`), bounded GraphQL payload validation, deterministic BLAKE3 `version` digest over canonicalized issue fields, `ExternalRef("linear", "issue", identifier)` projection, active `blockedBy` / `relations` -> Kiln `dependencies` blocking, HTTP/GraphQL error classification, and pure claim-mirror mutation planning.
  - **Thin shell (`secret.rs`, `http.rs`, `bin/linear-intake.rs`)**: redacted zeroized API key loading (`kiln-forge-shell`), bounded `ureq` GraphQL pagination client, offline snapshot admission, and CLI (`kiln-linear-intake`).

## CLI (`kiln-linear-intake`)

Exposed in `flake.nix` as `packages.<system>.kiln-linear-intake` and `apps.<system>.kiln-linear-intake`:

```console
# 1. Offline policy + enrollment preflight (zero network or SQLite access)
kiln-linear-intake policy-check \
  --enrollment /etc/kiln/enrollment.json \
  --policy /etc/kiln/linear-policy.json

# 2. Offline snapshot admission (GraphQL response or kiln.linear-snapshot.v1 JSON)
kiln-linear-intake admit \
  --database /var/lib/kiln-fleet/work.sqlite \
  --enrollment /etc/kiln/enrollment.json \
  --policy /etc/kiln/linear-policy.json \
  --snapshot /var/lib/kiln/linear-snapshot.json \
  --sequence 1

# 3. Live paginated GraphQL poll (API key read from --secret-file, never logged)
kiln-linear-intake poll \
  --database /var/lib/kiln-fleet/work.sqlite \
  --enrollment /etc/kiln/enrollment.json \
  --policy /etc/kiln/linear-policy.json \
  --secret-file /run/credentials/kiln-fleet-linear-poll.service/linear-api-key \
  --max-pages 10 \
  --timeout-ms 30000
```

## Example `linear-policy.json`

```json
{
  "repository": "onixresearch/kiln",
  "project": "kiln",
  "actor": "operator",
  "team_key": "ENG",
  "state_types": ["unstarted", "started"],
  "labels": ["kiln"],
  "exclude_labels": ["wontfix"],
  "base_branch": "main",
  "requested_outcome": "Implement the admitted Linear issue per repository checks",
  "acceptance": [
    { "id": "accepted", "statement": "Verified by canonical Kiln checks" }
  ],
  "permitted_paths": ["crates"],
  "permitted_effects": ["write_source", "interactive_agent"],
  "verification_profile": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "budget": { "attempts": 2, "minutes_per_attempt": 60 },
  "terminal_policy": "verified_pull_request",
  "priority_map": { "none": 10, "urgent": 100, "high": 75, "medium": 50, "low": 25 }
}
```

## Opt-in Live Claim Mirror (`fleet.json`)

Add `linear_mirror` to `fleet.json` (disabled by default: `enabled: false`). Kiln SQLite remains the sole atomic claim authority; mirror failures (401/429/5xx/GraphQL errors/timeouts) are logged and isolated without blocking or rolling back Kiln claims:

```json
{
  "linear_mirror": {
    "enabled": true,
    "secret_file": "/run/credentials/kiln-fleet.service/linear-api-key",
    "timeout_ms": 10000,
    "in_progress_state": "In Progress",
    "in_review_state": "In Review",
    "todo_state": "Todo",
    "claim_label_id": "00000000-0000-0000-0000-000000000000",
    "team_keys": ["ENG"]
  }
}
```

- **Grant**: transitions the linked issue (`ENG-123`) to `in_progress_state`, optionally attaches `claim_label_id`, and posts `CLAIM holder=... scope=... fence=... eta=<RFC3339>`.
- **Renew**: posts `RENEW holder=... scope=... fence=... eta=<RFC3339>` when TTL advances (suppressed on identical TTL).
- **Handoff**: transitions the issue to `in_review_state` and posts `HANDOFF holder=... scope=... fence=... attempt=... commit=...`.
- **Release / Expiry**: transitions the issue back to `todo_state` and posts `RELEASE` / `EXPIRED`.

## NixOS / Coordinator Swap-In Snippet (`onix-core`)

To swap Linear intake in place of (or alongside) `kiln-cairn-intake` / `kiln-implementer poll`:

```nix
{ pkgs, kilnFlake, ... }:
let
  kilnLinearIntake = kilnFlake.packages.${pkgs.system}.kiln-linear-intake;
in
{
  # Optional: disable GitHub poll / Cairn auto-import if swapping Linear in exclusively.
  # systemd.services.kiln-implementer-poll.enable = false;
  # (In fleet.json: set dispatch.cairn_auto_import = false)

  systemd.services.kiln-fleet-linear-poll = {
    description = "Kiln Linear issue intake poll";
    wants = [ "network-online.target" ];
    after = [ "network-online.target" ];
    serviceConfig = {
      Type = "oneshot";
      User = "kiln-fleet";
      Group = "kiln-fleet";
      LoadCredential = "linear-api-key:/run/secrets/linear-api-key";
      ExecStartPre = "${kilnLinearIntake}/bin/kiln-linear-intake policy-check --enrollment /etc/kiln-fleet/enrollment.json --policy /etc/kiln-fleet/linear-policy.json";
      ExecStart = "${kilnLinearIntake}/bin/kiln-linear-intake poll --database /var/lib/kiln-fleet/work.sqlite --enrollment /etc/kiln-fleet/enrollment.json --policy /etc/kiln-fleet/linear-policy.json --secret-file %d/linear-api-key --max-pages 10 --timeout-ms 30000";
      NoNewPrivileges = true;
      PrivateTmp = true;
      ProtectSystem = "strict";
      ReadWritePaths = [ "/var/lib/kiln-fleet" ];
    };
  };

  systemd.timers.kiln-fleet-linear-poll = {
    description = "Periodic Kiln Linear issue intake poll";
    wantedBy = [ "timers.target" ];
    timerConfig = {
      OnBootSec = "30s";
      OnUnitActiveSec = "60s";
      Unit = "kiln-fleet-linear-poll.service";
    };
  };
}
```
