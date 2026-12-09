{
  config,
  lib,
  pkgs,
  utils,
  ...
}:

let
  cfg = config.services.kiln.workerDaemon;
  shadow = cfg.shadowPublication;

  isBlake3Hex = value: builtins.match "[0-9a-f]{64}" value != null;
  isAbsolutePath = value: lib.hasPrefix "/" value;
  isOwnerRepo =
    value:
    let
      parts = lib.splitString "/" value;
      validSegment =
        seg: builtins.match "[A-Za-z0-9._-]+" seg != null && builtins.match "[.]+" seg == null;
    in
    builtins.length parts == 2
    && validSegment (builtins.elemAt parts 0)
    && validSegment (builtins.elemAt parts 1);

  args = [
    "--profile"
    (utils.escapeSystemdExecArg cfg.profilePath)
    "--identity"
    (utils.escapeSystemdExecArg cfg.identity)
    "--poll-ms"
    (toString cfg.pollMs)
  ]
  ++ lib.optionals (cfg.maxJobs != null) [
    "--max-jobs"
    (toString cfg.maxJobs)
  ]
  ++ lib.optionals shadow.enable (
    [
      "--publish-shadow-repo"
      (utils.escapeSystemdExecArg shadow.repository)
      "--developer-profile"
      (utils.escapeSystemdExecArg shadow.developerProfilePath)
      "--developer-identity"
      (utils.escapeSystemdExecArg shadow.developerIdentity)
    ]
    ++ lib.optionals shadow.shadowOnly [
      "--shadow-only"
    ]
    ++ lib.optionals (shadow.watchRef != null) [
      "--watch-ref"
      (utils.escapeSystemdExecArg shadow.watchRef)
    ]
    ++ lib.optionals (shadow.tokenFile != null) [
      "--token-file"
      "%d/github-shadow-token"
    ]
  );
in
{
  options.services.kiln.workerDaemon = {
    enable = lib.mkEnableOption ''
      the Kiln continuous CI worker daemon (`kiln-web-service worker-daemon`):
      discovers active project runs, executes each with the reviewed worker
      profile, and optionally publishes isolated `kiln/ci-shadow` commit
      statuses once canonical CI facts are terminal
    '';

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgs.kiln-web-service;
      defaultText = lib.literalExpression "pkgs.kiln-web-service";
      description = "Package providing `bin/kiln-web-service`.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "kiln-worker";
      description = "User running the worker daemon; created as a system user when left at the default.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "kiln-worker";
      description = "Group running the worker daemon; created when left at the default.";
    };

    profilePath = lib.mkOption {
      type = lib.types.str;
      example = "/etc/kiln/worker-profile.json";
      description = "Absolute path to the reviewed worker profile JSON (`--profile`).";
    };

    identity = lib.mkOption {
      type = lib.types.str;
      example = "0000000000000000000000000000000000000000000000000000000000000000";
      description = "64-character lowercase hex BLAKE3 digest of the worker profile (`--identity`).";
    };

    pollMs = lib.mkOption {
      type = lib.types.ints.positive;
      default = 2000;
      description = "Polling interval in milliseconds between run discovery attempts (`--poll-ms`, 1..=3600000).";
    };

    maxJobs = lib.mkOption {
      type = lib.types.nullOr lib.types.ints.positive;
      default = null;
      description = "Optional maximum number of completed runs before exiting cleanly (`--max-jobs`).";
    };

    shadowPublication = {
      enable = lib.mkEnableOption ''
        isolated `kiln/ci-shadow` GitHub commit status publication for terminal
        runs (`--publish-shadow-repo`, `--developer-profile`, `--developer-identity`)
      '';

      repository = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "OnixResearch/kiln";
        description = "Target GitHub repository in `OWNER/REPO` format (`--publish-shadow-repo`).";
      };

      developerProfilePath = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "/etc/kiln/developer-profile.json";
        description = "Absolute path to the developer profile JSON used to read the CI matrix (`--developer-profile`).";
      };

      developerIdentity = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "0000000000000000000000000000000000000000000000000000000000000000";
        description = "64-character lowercase hex BLAKE3 digest of the developer profile (`--developer-identity`).";
      };

      shadowOnly = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Run in shadow-only mode (`--shadow-only`): poll terminal runs via the
          developer credential and publish `kiln/ci-shadow` commit statuses
          without executing worker jobs. Requires `shadowPublication.enable`.
        '';
      };

      watchRef = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "refs/heads/main";
        description = ''
          Optional git ref (`--watch-ref`) in the worker profile's repository
          to monitor for new commits and automatically submit idempotent CI
          runs. Requires `shadowPublication.shadowOnly`.
        '';
      };

      tokenFile = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "/run/secrets/kiln-github-shadow-token";
        description = ''
          Optional absolute path to the GitHub token file used for shadow status
          publication. Loaded safely via systemd `LoadCredential=` and passed as
          `--token-file %d/github-shadow-token`.
        '';
      };
    };

    extraReadWritePaths = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      example = [ "/var/cache/kiln-worker" ];
      description = ''
        Additional absolute paths made writable to the unit under
        `ProtectSystem = "strict"` (prefixed with `-` so absent optional paths
        do not fail service start).
      '';
    };

    stateDirectory = lib.mkOption {
      type = lib.types.strMatching "[a-zA-Z0-9][a-zA-Z0-9_.-]*";
      default = "kiln-worker";
      description = "Directory name under `/var/lib` provisioned for the worker daemon.";
    };

    gracefulShutdownSeconds = lib.mkOption {
      type = lib.types.ints.positive;
      default = 60;
      description = ''
        Time systemd waits after SIGTERM for the worker daemon to finish or
        interrupt its active job and drain pending shadow status publications
        before killing it.
      '';
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.user != "";
        message = "services.kiln.workerDaemon.user must be non-empty";
      }
      {
        assertion = cfg.group != "";
        message = "services.kiln.workerDaemon.group must be non-empty";
      }
      {
        assertion = isAbsolutePath cfg.profilePath;
        message = "services.kiln.workerDaemon.profilePath must be an absolute path";
      }
      {
        assertion = isBlake3Hex cfg.identity;
        message = "services.kiln.workerDaemon.identity must be a 64-character lowercase hex BLAKE3 digest";
      }
      {
        assertion = cfg.pollMs <= 3600000;
        message = "services.kiln.workerDaemon.pollMs must be <= 3600000";
      }
      {
        assertion = lib.all isAbsolutePath cfg.extraReadWritePaths;
        message = "services.kiln.workerDaemon.extraReadWritePaths entries must be absolute paths";
      }
      {
        assertion = !shadow.enable || isOwnerRepo shadow.repository;
        message = "services.kiln.workerDaemon.shadowPublication.repository must be in OWNER/REPO format";
      }
      {
        assertion = !shadow.enable || isAbsolutePath shadow.developerProfilePath;
        message = "services.kiln.workerDaemon.shadowPublication.developerProfilePath must be an absolute path";
      }
      {
        assertion = !shadow.enable || isBlake3Hex shadow.developerIdentity;
        message = "services.kiln.workerDaemon.shadowPublication.developerIdentity must be a 64-character lowercase hex BLAKE3 digest";
      }
      {
        assertion = !shadow.shadowOnly || shadow.enable;
        message = "services.kiln.workerDaemon.shadowPublication.shadowOnly requires services.kiln.workerDaemon.shadowPublication.enable";
      }
      {
        assertion = shadow.watchRef == null || (shadow.shadowOnly && lib.hasPrefix "refs/" shadow.watchRef);
        message = "services.kiln.workerDaemon.shadowPublication.watchRef requires shadowOnly and must start with refs/";
      }
      {
        assertion = !shadow.enable || shadow.tokenFile == null || isAbsolutePath shadow.tokenFile;
        message = "services.kiln.workerDaemon.shadowPublication.tokenFile must be an absolute path when set";
      }
    ];

    users.users = lib.mkIf (cfg.user == "kiln-worker") {
      kiln-worker = {
        isSystemUser = true;
        inherit (cfg) group;
        home = "/var/lib/${cfg.stateDirectory}";
        description = "Kiln continuous CI worker daemon";
      };
    };

    users.groups = lib.mkIf (cfg.group == "kiln-worker") {
      kiln-worker = { };
    };

    systemd.services.kiln-worker-daemon = {
      description = "Kiln continuous CI worker daemon";
      after = [ "network-online.target" ];
      wants = [ "network-online.target" ];
      wantedBy = [ "multi-user.target" ];
      unitConfig = {
        StartLimitIntervalSec = 0;
      };
      serviceConfig = {
        Type = "simple";
        User = cfg.user;
        Group = cfg.group;
        StateDirectory = cfg.stateDirectory;
        StateDirectoryMode = "0700";
        WorkingDirectory = "/var/lib/${cfg.stateDirectory}";
        ExecStart = "${cfg.package}/bin/kiln-web-service worker-daemon ${lib.concatStringsSep " " args}";
        KillSignal = "SIGTERM";
        TimeoutStopSec = "${toString cfg.gracefulShutdownSeconds}s";
        Restart = "always";
        RestartSec = "5s";
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        ProtectHome = false;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        ReadWritePaths = [ "-/var/lib/${cfg.stateDirectory}" ] ++ map (p: "-${p}") cfg.extraReadWritePaths;
      }
      // lib.optionalAttrs (shadow.enable && shadow.tokenFile != null) {
        LoadCredential = [ "github-shadow-token:${shadow.tokenFile}" ];
      };
    };
  };
}
