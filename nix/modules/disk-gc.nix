{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.kiln.diskGc;

  rootArgs =
    flag: roots: lib.concatMap (root: [ flag (lib.escapeShellArg root) ]) roots;

  args =
    [
      "--apply"
      "--json"
      "--max-age-hours"
      (toString cfg.maxAgeHours)
      "--cargo-target-max-age-hours"
      (toString cfg.cargoTargetMaxAgeHours)
      "--min-free-gib"
      (toString cfg.minFreeGiB)
    ]
    ++ rootArgs "--tmp-root" cfg.tmpRoots
    ++ rootArgs "--cargo-target-root" cfg.cargoTargetRoots
    ++ lib.optional cfg.pruneDebugDeps "--prune-debug-deps"
    ++ lib.optional cfg.runWorktreeGc "--worktree-gc";
in
{
  options.services.kiln.diskGc = {
    enable = lib.mkEnableOption ''
      the Kiln disk garbage collector: a timer that runs `kiln disk-gc --apply`
      to delete stale scratch Cargo targets from allowlisted `/tmp` and
      `~/.cargo-target` patterns so a host never reaches 0B free
    '';

    package = lib.mkOption {
      type = lib.types.package;
      example = lib.literalExpression "inputs.kiln-fleet.packages.\${pkgs.system}.default";
      description = ''
        Package providing `bin/kiln` (the `disk-gc` subcommand). When
        `runWorktreeGc` is set it must also provide `bin/onix-worktree-gc`
        beside it or on the service `PATH`.
      '';
    };

    calendar = lib.mkOption {
      type = lib.types.str;
      default = "hourly";
      description = "systemd `OnCalendar` expression for the collection timer.";
    };

    maxAgeHours = lib.mkOption {
      type = lib.types.ints.positive;
      default = 24;
      description = "Minimum age in hours of `/tmp` scratch targets before deletion.";
    };

    cargoTargetMaxAgeHours = lib.mkOption {
      type = lib.types.ints.positive;
      default = 72;
      description = "Minimum age in hours of dated `~/.cargo-target` directories before deletion.";
    };

    minFreeGiB = lib.mkOption {
      type = lib.types.ints.unsigned;
      default = 20;
      description = ''
        Free-space pressure threshold in GiB. When a scanned root's filesystem
        has less free space, that root's age threshold drops to one hour (never
        lower). `0` disables pressure mode.
      '';
    };

    tmpRoots = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ "/tmp" ];
      description = "Scratch roots scanned for allowlisted stale Cargo targets.";
    };

    cargoTargetRoots = lib.mkOption {
      type = lib.types.listOf lib.types.path;
      default = [ ];
      example = [ "/home/alice/.cargo-target" ];
      description = ''
        Cargo target roots scanned for dated `parity-*`, `mc-perf-*`, and
        `sg-eval*` directories. Empty by default because the home directory is
        host specific; the service never touches the live `debug`/`release`
        directories unless `pruneDebugDeps` is set. Must be an absolute path
        because the service does not run as a login user.
      '';
    };

    pruneDebugDeps = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Also prune stale artifacts in `<root>/{debug,release}/deps` of each Cargo target root.";
    };

    runWorktreeGc = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Also run `onix-worktree-gc --apply` and record its result in the report.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "root";
      description = "User the collector runs as; it must own or be able to remove the scanned entries.";
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = lib.all (root: lib.hasPrefix "/" (toString root)) (cfg.tmpRoots ++ cfg.cargoTargetRoots);
        message = "services.kiln.diskGc roots must be absolute paths";
      }
    ];

    systemd.services.kiln-disk-gc = {
      description = "Kiln stale scratch Cargo target garbage collector";
      path = [
        cfg.package
        pkgs.git
      ];
      serviceConfig = {
        Type = "oneshot";
        ExecStart = "${cfg.package}/bin/kiln disk-gc ${lib.concatStringsSep " " args}";
        User = cfg.user;
        Nice = 19;
        IOSchedulingClass = "idle";
        CPUSchedulingPolicy = "idle";
        # The collector's job is cleaning /tmp, so it must see the host's.
        PrivateTmp = false;
        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = false;
        ReadWritePaths = map toString (cfg.tmpRoots ++ cfg.cargoTargetRoots);
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
        TimeoutStartSec = "30min";
      };
    };

    systemd.timers.kiln-disk-gc = {
      description = "Run the Kiln disk garbage collector";
      wantedBy = [ "timers.target" ];
      timerConfig = {
        OnCalendar = cfg.calendar;
        Persistent = true;
        RandomizedDelaySec = "5min";
      };
    };
  };
}
