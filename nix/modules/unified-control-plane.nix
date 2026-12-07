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
      the fleet authority, push-based watch fanout and CI trigger scheduling
      under one runtime, and replaces the standalone polling units listed in
      `redundantPollingUnits`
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
        }
      '';
      description = ''
        Typed scheduler definitions and change pollers rendered to
        `ci-triggers.json` in the state directory. `null` leaves the CI trigger
        component disabled (or lets an existing file be managed out of band).
      '';
    };

    redundantPollingUnits = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [
        "kiln-ci-trigger-poller"
        "kiln-fleet-watch-poller"
        "kiln-web-fleet-poller"
      ];
      description = ''
        Names (without `.service`/`.timer`) of standalone polling units that the
        unified supervisor makes redundant. They are force-disabled while this
        mode is enabled so nothing polls fleet state over localhost a second time.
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
        kiln-fleet = {
          description = "Kiln Fleet Unified Control Plane (authority, watch fanout, CI triggers)";
          after = [ "network-online.target" ];
          wants = [ "network-online.target" ];
          wantedBy = [ "multi-user.target" ];
          unitConfig = {
            StartLimitIntervalSec = 300;
            StartLimitBurst = 5;
          };
          serviceConfig = {
            Type = "simple";
            StateDirectory = cfg.stateDirectory;
            ExecStart = "${cfg.package}/bin/kiln-fleet run --unified --config ${lib.escapeShellArg cfg.configPath}${consoleFlag}";
            # SIGTERM/SIGINT drain every component in order and exit 0; a dead
            # component exits non-zero after the drain, so on-failure restarts it.
            KillSignal = "SIGTERM";
            TimeoutStopSec = "${toString cfg.gracefulShutdownSeconds}s";
            Restart = "on-failure";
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
