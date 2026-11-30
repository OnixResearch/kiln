{ config, lib, pkgs, ... }:

let
  cfg = config.services.kiln.deployGuard;
  checksCsv = lib.concatStringsSep "," cfg.healthChecks;
  fleetUrlDefault = if cfg.fleetServerUrl == null then "" else cfg.fleetServerUrl;

  deployGuardRevert = pkgs.writeShellApplication {
    name = "kiln-deploy-guard-revert";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.curl
      pkgs.jq
      pkgs.nix
      pkgs.systemd
    ];
    text = ''
      # KILN_CONFIG_DEFAULTS_BEGIN
      : "''${KILN_DEPLOY_GUARD_STATE_DIR:=/run/kiln-deploy-guard}"
      : "''${KILN_SYSTEM_PROFILE:=/nix/var/nix/profiles/system}"
      : "''${KILN_CURRENT_SYSTEM:=/run/current-system}"
      : "''${KILN_DEPLOY_GUARD_FLEET_URL:=${fleetUrlDefault}}"
      : "''${KILN_DEPLOY_GUARD_HOST:=${cfg.hostName}}"
      # KILN_CONFIG_DEFAULTS_END
      # === BEGIN SCRIPT: kiln-deploy-guard-revert ===
      set -euo pipefail

      STATE_DIR="''${KILN_DEPLOY_GUARD_STATE_DIR:-/run/kiln-deploy-guard}"
      STATE_FILE="$STATE_DIR/state.json"
      REVERTED_FILE="$STATE_DIR/last-reverted.json"
      SYSTEM_PROFILE="''${KILN_SYSTEM_PROFILE:-/nix/var/nix/profiles/system}"
      CURRENT_SYSTEM_LINK="''${KILN_CURRENT_SYSTEM:-/run/current-system}"

      PREV_GEN="''${KILN_DEPLOY_GUARD_PREV_GEN:-}"
      HOST_NAME="''${KILN_DEPLOY_GUARD_HOST:-$(hostname)}"
      FLEET_URL="''${KILN_DEPLOY_GUARD_FLEET_URL:-}"
      REASON="deploy-guard auto-reverted to previous generation"

      while [ "$#" -gt 0 ]; do
        case "$1" in
          --prev-gen)
            if [ "$#" -lt 2 ]; then
              echo "ERROR: --prev-gen requires a path argument" >&2
              exit 2
            fi
            PREV_GEN="$2"
            shift 2
            ;;
          --reason)
            if [ "$#" -lt 2 ]; then
              echo "ERROR: --reason requires a value" >&2
              exit 2
            fi
            REASON="$2"
            shift 2
            ;;
          *)
            echo "ERROR: unknown argument: $1" >&2
            exit 2
            ;;
        esac
      done

      if [ -f "$STATE_FILE" ]; then
        if [ -z "$PREV_GEN" ]; then
          PREV_GEN="$(jq -r '.prev_gen // empty' "$STATE_FILE")"
        fi
        state_host="$(jq -r '.host_name // empty' "$STATE_FILE")"
        if [ -n "$state_host" ]; then
          HOST_NAME="$state_host"
        fi
        state_fleet="$(jq -r '.fleet_server_url // empty' "$STATE_FILE")"
        if [ -n "$state_fleet" ] && [ -z "$FLEET_URL" ]; then
          FLEET_URL="$state_fleet"
        fi
      fi

      systemctl stop kiln-deploy-guard-revert.timer >/dev/null 2>&1 || true

      if [ -z "$PREV_GEN" ] || [ ! -x "$PREV_GEN/bin/switch-to-configuration" ]; then
        echo "ERROR: cannot revert: valid prev_gen missing (got: '$PREV_GEN')" >&2
        exit 1
      fi

      export KILN_DEPLOY_GUARD_REVERTING=1

      current_resolved="$(readlink -f "$CURRENT_SYSTEM_LINK" 2>/dev/null || true)"
      if [ "$current_resolved" != "$PREV_GEN" ]; then
        nix-env -p "$SYSTEM_PROFILE" --set "$PREV_GEN"
        "$PREV_GEN/bin/switch-to-configuration" switch
      else
        nix-env -p "$SYSTEM_PROFILE" --set "$PREV_GEN"
      fi

      mkdir -p "$STATE_DIR"
      reverted_epoch="$(date +%s)"
      tmp_reverted="$REVERTED_FILE.tmp.$$"
      jq -n \
        --arg status "reverted" \
        --arg prev_gen "$PREV_GEN" \
        --arg host_name "$HOST_NAME" \
        --arg reason "$REASON" \
        --argjson reverted_at_epoch "$reverted_epoch" \
        '{
          status: $status,
          prev_gen: $prev_gen,
          host_name: $host_name,
          reason: $reason,
          reverted_at_epoch: $reverted_at_epoch
        }' > "$tmp_reverted"
      mv -f "$tmp_reverted" "$REVERTED_FILE"
      rm -f "$STATE_FILE"

      if [ -n "$FLEET_URL" ]; then
        now_ms=$((reverted_epoch * 1000))
        payload="$(
          jq -n \
            --arg system_path "$PREV_GEN" \
            --arg reason "$REASON" \
            --argjson now_ms "$now_ms" \
            '{
              observed_rev: null,
              observed_generation: 0,
              system_path: $system_path,
              conditions: [
                {
                  kind: "ready",
                  status: "false",
                  observed_generation: 0,
                  reason: $reason,
                  updated_ms: $now_ms
                },
                {
                  kind: "smoke_passed",
                  status: "false",
                  observed_generation: 0,
                  reason: $reason,
                  updated_ms: $now_ms
                },
                {
                  kind: "degraded",
                  status: "true",
                  observed_generation: 0,
                  reason: $reason,
                  updated_ms: $now_ms
                }
              ]
            }'
        )"
        if ! curl -fsS -m 10 -X POST \
          -H "Content-Type: application/json" \
          -d "$payload" \
          "''${FLEET_URL%/}/v1/machines/$HOST_NAME/status" >/dev/null; then
          echo "WARN: failed to report Degraded status to ''${FLEET_URL%/}/v1/machines/$HOST_NAME/status" >&2
        fi
      fi

      echo "REVERTED kiln-deploy-guard host=$HOST_NAME prev_gen=$PREV_GEN"
      # === END SCRIPT: kiln-deploy-guard-revert ===
    '';
  };

  deployGuardArm = pkgs.writeShellApplication {
    name = "kiln-deploy-guard-arm";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.gawk
      pkgs.jq
      pkgs.systemd
      deployGuardRevert
    ];
    text = ''
      # KILN_CONFIG_DEFAULTS_BEGIN
      : "''${KILN_DEPLOY_GUARD_STATE_DIR:=/run/kiln-deploy-guard}"
      : "''${KILN_SYSTEM_PROFILE:=/nix/var/nix/profiles/system}"
      : "''${KILN_CURRENT_SYSTEM:=/run/current-system}"
      : "''${KILN_DEPLOY_GUARD_TIMEOUT:=${toString cfg.confirmTimeoutSeconds}}"
      : "''${KILN_DEPLOY_GUARD_FLEET_URL:=${fleetUrlDefault}}"
      : "''${KILN_DEPLOY_GUARD_HOST:=${cfg.hostName}}"
      : "''${KILN_DEPLOY_GUARD_CHECKS:=${checksCsv}}"
      : "''${KILN_DEPLOY_GUARD_REVERT_BIN:=${deployGuardRevert}/bin/kiln-deploy-guard-revert}"
      # KILN_CONFIG_DEFAULTS_END
      # === BEGIN SCRIPT: kiln-deploy-guard-arm ===
      set -euo pipefail

      if [ "''${KILN_DEPLOY_GUARD_REVERTING:-0}" = "1" ]; then
        exit 0
      fi

      SYSTEMD_MARKER_DIR="''${KILN_SYSTEMD_RUN_MARKER_DIR:-/run/systemd/system}"
      if [ ! -d "$SYSTEMD_MARKER_DIR" ]; then
        echo "SKIP kiln-deploy-guard-arm: systemd is not active ($SYSTEMD_MARKER_DIR missing)"
        exit 0
      fi

      STATE_DIR="''${KILN_DEPLOY_GUARD_STATE_DIR:-/run/kiln-deploy-guard}"
      STATE_FILE="$STATE_DIR/state.json"
      SYSTEM_PROFILE="''${KILN_SYSTEM_PROFILE:-/nix/var/nix/profiles/system}"
      CURRENT_SYSTEM_LINK="''${KILN_CURRENT_SYSTEM:-/run/current-system}"
      TIMEOUT_SECONDS="''${KILN_DEPLOY_GUARD_TIMEOUT:-180}"
      HOST_NAME="''${KILN_DEPLOY_GUARD_HOST:-$(hostname)}"
      FLEET_URL="''${KILN_DEPLOY_GUARD_FLEET_URL:-}"
      CHECKS_RAW="''${KILN_DEPLOY_GUARD_CHECKS:-systemd-system-running}"
      REVERT_BIN="''${KILN_DEPLOY_GUARD_REVERT_BIN:-kiln-deploy-guard-revert}"
      TARGET_GEN="''${1:-}"

      case "$TIMEOUT_SECONDS" in
        ""|*[!0-9]*)
          echo "ERROR: invalid confirmTimeoutSeconds: '$TIMEOUT_SECONDS'" >&2
          exit 2
          ;;
      esac
      if [ "$TIMEOUT_SECONDS" -le 0 ]; then
        echo "ERROR: confirmTimeoutSeconds must be positive (got: $TIMEOUT_SECONDS)" >&2
        exit 2
      fi

      PREV_GEN="$(readlink -f "$CURRENT_SYSTEM_LINK" 2>/dev/null || true)"
      if [ -z "$PREV_GEN" ] || [ ! -e "$PREV_GEN" ]; then
        PREV_GEN="$(readlink -f "$SYSTEM_PROFILE" 2>/dev/null || true)"
      fi
      if [ -z "$PREV_GEN" ] || [ ! -e "$PREV_GEN" ]; then
        echo "ERROR: unable to resolve current/previous system generation from $CURRENT_SYSTEM_LINK or $SYSTEM_PROFILE" >&2
        exit 1
      fi

      baseline_running="$(systemctl is-system-running 2>/dev/null || true)"
      baseline_failed_lines="$(systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print $1}' | sort -u || true)"
      armed_at_epoch="$(date +%s)"

      checks_json="$(printf '%s\n' "$CHECKS_RAW" | tr ',' '\n' | awk 'NF {print $1}' | jq -R . | jq -s .)"
      if [ -n "$baseline_failed_lines" ]; then
        baseline_failed_json="$(printf '%s\n' "$baseline_failed_lines" | jq -R . | jq -s .)"
      else
        baseline_failed_json="[]"
      fi

      mkdir -p "$STATE_DIR"
      tmp_state="$STATE_FILE.tmp.$$"
      jq -n \
        --arg status "armed" \
        --arg prev_gen "$PREV_GEN" \
        --arg target_gen "$TARGET_GEN" \
        --arg host_name "$HOST_NAME" \
        --arg fleet_server_url "$FLEET_URL" \
        --arg baseline_system_running "$baseline_running" \
        --argjson timeout_seconds "$TIMEOUT_SECONDS" \
        --argjson armed_at_epoch "$armed_at_epoch" \
        --argjson health_checks "$checks_json" \
        --argjson baseline_failed_units "$baseline_failed_json" \
        '{
          status: $status,
          prev_gen: $prev_gen,
          target_gen: $target_gen,
          host_name: $host_name,
          fleet_server_url: $fleet_server_url,
          timeout_seconds: $timeout_seconds,
          armed_at_epoch: $armed_at_epoch,
          health_checks: $health_checks,
          baseline_system_running: $baseline_system_running,
          baseline_failed_units: $baseline_failed_units
        }' > "$tmp_state"
      mv -f "$tmp_state" "$STATE_FILE"

      systemctl stop kiln-deploy-guard-revert.timer kiln-deploy-guard-revert.service >/dev/null 2>&1 || true
      systemctl reset-failed kiln-deploy-guard-revert.timer kiln-deploy-guard-revert.service >/dev/null 2>&1 || true

      systemd-run \
        --quiet \
        --on-active="''${TIMEOUT_SECONDS}s" \
        --unit=kiln-deploy-guard-revert.timer \
        --description="Kiln deploy-guard auto-revert dead-man's-switch" \
        "$REVERT_BIN"

      echo "ARMED kiln-deploy-guard host=$HOST_NAME prev_gen=$PREV_GEN timeout=''${TIMEOUT_SECONDS}s"
      # === END SCRIPT: kiln-deploy-guard-arm ===
    '';
  };

  deployGuardConfirm = pkgs.writeShellApplication {
    name = "kiln-deploy-guard-confirm";
    runtimeInputs = [
      pkgs.coreutils
      pkgs.curl
      pkgs.gawk
      pkgs.jq
      pkgs.systemd
    ];
    text = ''
      # KILN_CONFIG_DEFAULTS_BEGIN
      : "''${KILN_DEPLOY_GUARD_STATE_DIR:=/run/kiln-deploy-guard}"
      : "''${KILN_CURRENT_SYSTEM:=/run/current-system}"
      : "''${KILN_DEPLOY_GUARD_FLEET_URL:=${fleetUrlDefault}}"
      : "''${KILN_DEPLOY_GUARD_HOST:=${cfg.hostName}}"
      : "''${KILN_DEPLOY_GUARD_CHECKS:=${checksCsv}}"
      # KILN_CONFIG_DEFAULTS_END
      # === BEGIN SCRIPT: kiln-deploy-guard-confirm ===
      set -euo pipefail

      STATE_DIR="''${KILN_DEPLOY_GUARD_STATE_DIR:-/run/kiln-deploy-guard}"
      STATE_FILE="$STATE_DIR/state.json"
      CURRENT_SYSTEM_LINK="''${KILN_CURRENT_SYSTEM:-/run/current-system}"
      HOST_NAME="''${KILN_DEPLOY_GUARD_HOST:-$(hostname)}"
      FLEET_URL="''${KILN_DEPLOY_GUARD_FLEET_URL:-}"
      CHECKS_RAW="''${KILN_DEPLOY_GUARD_CHECKS:-systemd-system-running}"
      WAIT_RETRIES="''${KILN_DEPLOY_GUARD_WAIT_RETRIES:-5}"
      BASELINE_FAILED=""

      if [ -f "$STATE_FILE" ]; then
        state_host="$(jq -r '.host_name // empty' "$STATE_FILE")"
        if [ -n "$state_host" ]; then
          HOST_NAME="$state_host"
        fi
        state_fleet="$(jq -r '.fleet_server_url // empty' "$STATE_FILE")"
        if [ -n "$state_fleet" ] && [ -z "$FLEET_URL" ]; then
          FLEET_URL="$state_fleet"
        fi
        state_checks="$(jq -r '(.health_checks // []) | join(",")' "$STATE_FILE")"
        if [ -n "$state_checks" ]; then
          CHECKS_RAW="$state_checks"
        fi
        BASELINE_FAILED="$(jq -r '(.baseline_failed_units // []) | .[]' "$STATE_FILE")"
      fi

      is_baseline_failed() {
        unit="$1"
        if [ -z "$BASELINE_FAILED" ]; then
          return 1
        fi
        while IFS= read -r base_unit; do
          [ -n "$base_unit" ] || continue
          if [ "$base_unit" = "$unit" ]; then
            return 0
          fi
        done <<EOF_BASE
      $BASELINE_FAILED
      EOF_BASE
        return 1
      }

      check_no_new_failed_units() {
        current_failed="$(systemctl --failed --no-legend --plain 2>/dev/null | awk 'NF {print $1}' || true)"
        if [ -z "$current_failed" ]; then
          return 0
        fi
        new_failed=""
        while IFS= read -r unit; do
          [ -n "$unit" ] || continue
          if ! is_baseline_failed "$unit"; then
            new_failed="$new_failed $unit"
          fi
        done <<EOF_FAILED
      $current_failed
      EOF_FAILED
        if [ -n "$new_failed" ]; then
          echo "ERROR: new failed systemd units detected:$new_failed" >&2
          return 1
        fi
        return 0
      }

      run_health_check() {
        check="$1"
        case "$check" in
          systemd-system-running)
            attempt=0
            while true; do
              sys_state="$(systemctl is-system-running 2>/dev/null || true)"
              case "$sys_state" in
                running)
                  return 0
                  ;;
                degraded)
                  if [ -n "$BASELINE_FAILED" ] && check_no_new_failed_units; then
                    return 0
                  fi
                  echo "ERROR: systemd is-system-running reported 'degraded'" >&2
                  return 1
                  ;;
                initializing|starting)
                  if [ "$attempt" -ge "$WAIT_RETRIES" ]; then
                    echo "ERROR: systemd remained in '$sys_state' after $WAIT_RETRIES retries" >&2
                    return 1
                  fi
                  attempt=$((attempt + 1))
                  sleep 1
                  ;;
                *)
                  echo "ERROR: systemd is-system-running reported '$sys_state'" >&2
                  return 1
                  ;;
              esac
            done
            ;;
          no-failed-units)
            check_no_new_failed_units
            ;;
          /*)
            if [ ! -x "$check" ]; then
              echo "ERROR: health check script is not executable: $check" >&2
              return 1
            fi
            "$check"
            ;;
          *)
            unit_state="$(systemctl is-active "$check" 2>/dev/null || true)"
            if [ "$unit_state" != "active" ]; then
              echo "ERROR: systemd unit '$check' is '$unit_state' (expected active)" >&2
              return 1
            fi
            ;;
        esac
      }

      checks_list="$(printf '%s\n' "$CHECKS_RAW" | tr ',' '\n' | awk 'NF {print $1}')"
      while IFS= read -r check_name; do
        [ -n "$check_name" ] || continue
        run_health_check "$check_name"
      done <<EOF_CHECKS
      $checks_list
      EOF_CHECKS

      systemctl stop kiln-deploy-guard-revert.timer >/dev/null 2>&1 || true
      systemctl reset-failed kiln-deploy-guard-revert.timer kiln-deploy-guard-revert.service >/dev/null 2>&1 || true

      rm -f "$STATE_FILE"

      if [ -n "$FLEET_URL" ]; then
        confirmed_epoch="$(date +%s)"
        now_ms=$((confirmed_epoch * 1000))
        current_path="$(readlink -f "$CURRENT_SYSTEM_LINK" 2>/dev/null || true)"
        if [ -n "$current_path" ]; then
          system_path_json="$(jq -Rn --arg p "$current_path" '$p')"
        else
          system_path_json="null"
        fi
        payload="$(
          jq -n \
            --argjson system_path "$system_path_json" \
            --argjson now_ms "$now_ms" \
            '{
              observed_rev: null,
              observed_generation: 0,
              system_path: $system_path,
              conditions: [
                {
                  kind: "ready",
                  status: "true",
                  observed_generation: 0,
                  reason: "deploy-guard confirmed",
                  updated_ms: $now_ms
                },
                {
                  kind: "smoke_passed",
                  status: "true",
                  observed_generation: 0,
                  reason: "deploy-guard health checks passed",
                  updated_ms: $now_ms
                },
                {
                  kind: "degraded",
                  status: "false",
                  observed_generation: 0,
                  reason: "healthy",
                  updated_ms: $now_ms
                }
              ]
            }'
        )"
        if ! curl -fsS -m 10 -X POST \
          -H "Content-Type: application/json" \
          -d "$payload" \
          "''${FLEET_URL%/}/v1/machines/$HOST_NAME/status" >/dev/null; then
          echo "WARN: failed to report SmokePassed status to ''${FLEET_URL%/}/v1/machines/$HOST_NAME/status" >&2
        fi
      fi

      echo "CONFIRMED kiln-deploy-guard host=$HOST_NAME"
      # === END SCRIPT: kiln-deploy-guard-confirm ===
    '';
  };
in
{
  options.services.kiln.deployGuard = {
    enable = lib.mkEnableOption "Kiln host-side dead-man's-switch deploy guard";

    confirmTimeoutSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 180;
      description = ''
        Seconds before the armed transient systemd rollback timer auto-reverts
        to the prior generation unless kiln-deploy-guard-confirm runs.
      '';
    };

    fleetServerUrl = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = ''
        Optional kiln-fleet HTTP base URL for posting Ready/SmokePassed/Degraded
        machine conditions to POST /v1/machines/<host>/status.
      '';
    };

    hostName = lib.mkOption {
      type = lib.types.str;
      default = config.networking.hostName;
      description = "Host identity used when reporting deploy-guard status to kiln-fleet.";
    };

    healthChecks = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ "systemd-system-running" ];
      description = ''
        Health checks verified by kiln-deploy-guard-confirm before disarming
        the rollback timer. Supports "systemd-system-running", "no-failed-units",
        systemd unit names, or absolute executable script paths.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      deployGuardArm
      deployGuardConfirm
      deployGuardRevert
    ];

    system.preSwitchChecks.kiln-deploy-guard = ''
      if [ "''${KILN_DEPLOY_GUARD_REVERTING:-0}" = "1" ]; then
        exit 0
      fi
      case "''${2:-switch}" in
        switch|test)
          "${deployGuardArm}/bin/kiln-deploy-guard-arm" "''${1:-}"
          ;;
        *)
          exit 0
          ;;
      esac
    '';
  };
}
