{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.kiln.aspenCiHost;
  runtimePath = "/run/${cfg.runtimeDirectory}";
  statePath = "/var/lib/${cfg.stateDirectory}";
in
{
  options.services.kiln.aspenCiHost = {
    enable = lib.mkEnableOption "the Kiln Aspen CI host (kiln-aspen-host) composition shell";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.kiln-aspen-host;
      defaultText = lib.literalExpression "pkgs.kiln-aspen-host";
      description = "Package providing bin/kiln-aspen-host.";
    };

    aspenProfile = lib.mkOption {
      type = lib.types.str;
      example = "/etc/kiln-aspen/aspen-profile.json";
      description = "Absolute path to the exact Aspen runtime profile (`--aspen-profile`).";
    };

    radicleProfile = lib.mkOption {
      type = lib.types.str;
      example = "/etc/kiln-aspen/radicle-profile.json";
      description = "Absolute path to the exact Radicle profile (`--radicle-profile`).";
    };

    extension = lib.mkOption {
      type = lib.types.path;
      description = "Exact pinned `kiln-aspen-extension` executable (`--extension`).";
    };

    stateDirectory = lib.mkOption {
      type = lib.types.strMatching "[a-zA-Z0-9][a-zA-Z0-9_.-]*";
      default = "kiln-aspen";
      description = ''
        Name under /var/lib used as `--state-root`. The host also writes its
        content store beside it at `<name>-content`, so both directories are
        provisioned and owned by the service user.
      '';
    };

    runtimeDirectory = lib.mkOption {
      type = lib.types.strMatching "[a-zA-Z0-9][a-zA-Z0-9_.-]*";
      default = "kiln-aspen";
      description = ''
        Name under /run holding the 0700 socket parent directory; the socket
        is `aspen.sock` inside it.
      '';
    };

    maxRequests = lib.mkOption {
      type = lib.types.ints.positive;
      default = 64;
      description = ''
        `--max-requests`. The host is request-bounded: it serves this many
        requests and then exits with status 0. The unit therefore restarts on
        every exit, not only on failure.
      '';
    };

    timeoutMs = lib.mkOption {
      type = lib.types.ints.positive;
      default = 30000;
      description = "`--timeout-ms` per request.";
    };

    pollIntervalMs = lib.mkOption {
      type = lib.types.ints.positive;
      default = 100;
      description = "`--poll-interval-ms` for effect observation.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "kiln-aspen";
      description = "User running the host; created when left at the default.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "kiln-aspen";
      description = "Group running the host; created when left at the default.";
    };

    restartSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 1;
      description = "Delay before restarting after any exit; bounds the restart rate.";
    };

    after = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "radicle-node.service" ];
      description = ''
        Units the host depends on (for example the Radicle/Lattice workflow
        socket provider). They are both ordered before and wanted by the host.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    users.users = lib.mkIf (cfg.user == "kiln-aspen") {
      kiln-aspen = {
        isSystemUser = true;
        inherit (cfg) group;
        description = "Kiln Aspen CI host";
      };
    };
    users.groups = lib.mkIf (cfg.group == "kiln-aspen") {
      kiln-aspen = { };
    };

    systemd.services.kiln-aspen-ci-host = {
      description = "Kiln Aspen CI host";
      # Without wantedBy the unit is only ever started by hand or by a socket,
      # and shows `inactive (dead)` after every boot.
      wantedBy = [ "multi-user.target" ];
      after = [ "network.target" ] ++ cfg.after;
      wants = cfg.after;
      unitConfig = {
        # The bounded host exits cleanly after --max-requests, which counts as a
        # start for rate limiting; RestartSec bounds the rate instead.
        StartLimitIntervalSec = 0;
      };
      serviceConfig = {
        Type = "simple";
        ExecStart = lib.concatStringsSep " " [
          "${cfg.package}/bin/kiln-aspen-host"
          "--aspen-profile ${lib.escapeShellArg cfg.aspenProfile}"
          "--radicle-profile ${lib.escapeShellArg cfg.radicleProfile}"
          "--socket ${lib.escapeShellArg "${runtimePath}/aspen.sock"}"
          "--extension ${lib.escapeShellArg (toString cfg.extension)}"
          "--state-root ${lib.escapeShellArg statePath}"
          "--max-requests ${toString cfg.maxRequests}"
          "--timeout-ms ${toString cfg.timeoutMs}"
          "--poll-interval-ms ${toString cfg.pollIntervalMs}"
        ];
        # `Restart=on-failure` leaves the unit `inactive (dead)` forever after
        # the first clean exit, which is this host's normal request-bounded end.
        Restart = "always";
        RestartSec = "${toString cfg.restartSeconds}s";
        User = cfg.user;
        Group = cfg.group;
        # The host refuses to start unless the state root exists and the socket
        # parent is a non-symlink 0700 directory owned by the running user.
        StateDirectory = [
          cfg.stateDirectory
          "${cfg.stateDirectory}-content"
        ];
        StateDirectoryMode = "0700";
        RuntimeDirectory = cfg.runtimeDirectory;
        RuntimeDirectoryMode = "0700";
        RuntimeDirectoryPreserve = "restart";
        UMask = "0077";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
      };
    };
  };
}
