{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.kiln.unifiedControlPlane;
  consoleFlag = lib.optionalString (
    cfg.consoleUrl != null
  ) " --console-url ${lib.escapeShellArg cfg.consoleUrl}";
  ciTriggersFile = pkgs.writeText "kiln-ci-triggers.json" (builtins.toJSON cfg.ciTriggers);
in
{
  options.services.kiln.unifiedControlPlane = {
    enable = lib.mkEnableOption ''
      unified control-plane mode: one `kiln-fleet run --unified` process hosts
      the fleet authority, the watch epoch observer (live epoch and subscriber
      count in `/v1/health`; event fanout stays in the shared `WatchHub`), CI
      trigger scheduling, and the `POST /v1/triggers/*` ingress under one
      runtime. Standalone units named in `redundantPollingUnits` (none by
      default) are disabled while it runs
    '';

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.kiln-fleet;
      defaultText = lib.literalExpression "pkgs.kiln-fleet";
      description = "Package providing bin/kiln-fleet.";
    };

    configPath = lib.mkOption {
      type = lib.types.str;
      default = "/etc/kiln/fleet.json";
      description = "Path to the kiln-fleet configuration JSON file.";
    };

    consoleUrl = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Optional Factory Control Plane base URL passed via --console-url.";
    };

    stateDirectory = lib.mkOption {
      type = lib.types.strMatching "[a-zA-Z0-9][a-zA-Z0-9_.-]*";
      default = "kiln-fleet";
      description = ''
        Directory name under /var/lib that holds the fleet database. The
        unified mode reads `ci-triggers.json` and keeps `ci-trigger-state.json`
        (poller cursors, dedup history, scheduler marks) beside that database,
        so it must match the database directory in `configPath`.
      '';
    };

    ciTriggers = lib.mkOption {
      type = lib.types.nullOr (lib.types.attrsOf lib.types.anything);
      default = null;
      example = lib.literalExpression ''
        {
          schedulers = [
            { id = "main-ci"; rule = { kind = "single_branch"; branch = "main"; }; }
          ];
          pollers = [
            {
              repository = "OnixResearch/kiln";
              remote = "https://example.invalid/kiln.git";
              ref_name = "refs/heads/main";
              interval_ms = 30000;
              schedulers = [ "main-ci" ];
            }
          ];
          # Required for periodic, nightly, force and dependent schedulers,
          # which carry no repository of their own.
          work_targets = [
            { scheduler = "nightly"; repository = "OnixResearch/kiln"; }
          ];
        }
      '';
      description = ''
        Typed scheduler definitions, change pollers and per-scheduler
        `work_targets` rendered to `ci-triggers.json` in the state directory.
        Every admitted start becomes one idempotent fleet work item in an
        implementation-enrolled repository. `null` leaves the CI trigger
        component disabled (or lets an existing file be managed out of band).
      '';
    };

    redundantPollingUnits = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "my-legacy-ci-poller" ];
      description = ''
        Explicit opt-in list of legacy standalone polling units (names without
        `.service`/`.timer`) that this host really runs and that the unified
        supervisor makes redundant. Each is force-disabled while this mode is
        enabled. The default is empty: no unit name is assumed, so verify the
        names on the host (`systemctl list-units`) before listing them.
      '';
    };

    gracefulShutdownSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 30;
      description = ''
        Time systemd waits after SIGTERM for the supervisor to drain the
        dispatcher, trigger actor and API listeners before killing it.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    systemd = {
      services = {
        # Restart resilience: ordering is soft (`wants`/`after`, never `PartOf=`
        # or `BindsTo=`), so restarting or failing a neighbouring unit (proxies,
        # network-online) cannot cascade a stop into the control plane, and a
        # control-plane restart cannot cascade into dependents. With
        # `StartLimitIntervalSec = 0` and `Restart = "always"` a single failed
        # restart can never trip the start-rate limiter and leave the unit
        # (and the proxies fronting it) permanently dead.
        kiln-fleet = {
          description = "Kiln Fleet Unified Control Plane (authority, watch observer, CI triggers)";
          after = [ "network-online.target" ];
          wants = [ "network-online.target" ];
          wantedBy = [ "multi-user.target" ];
          unitConfig = {
            StartLimitIntervalSec = 0;
          };
          serviceConfig = {
            Type = "simple";
            StateDirectory = cfg.stateDirectory;
            ExecStart = "${cfg.package}/bin/kiln-fleet run --unified --config ${lib.escapeShellArg cfg.configPath}${consoleFlag}";
            # SIGTERM/SIGINT drain every component in order. An operator
            # `systemctl stop` stays stopped, while any other exit (crash, dead
            # component after drain, failed restart) is restarted.
            KillSignal = "SIGTERM";
            TimeoutStopSec = "${toString cfg.gracefulShutdownSeconds}s";
            Restart = "always";
            RestartSec = "5s";
          };
        };
      }
      // lib.genAttrs cfg.redundantPollingUnits (_: {
        enable = lib.mkForce false;
      });

      timers = lib.genAttrs cfg.redundantPollingUnits (_: {
        enable = lib.mkForce false;
      });

      tmpfiles.rules = lib.optionals (cfg.ciTriggers != null) [
        "d /var/lib/${cfg.stateDirectory} 0700 root root -"
        "L+ /var/lib/${cfg.stateDirectory}/ci-triggers.json - - - - ${ciTriggersFile}"
      ];
    };
  };
}
