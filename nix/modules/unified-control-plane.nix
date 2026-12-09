{
  config,
  lib,
  pkgs,
  utils,
  ...
}:

let
  cfg = config.services.kiln.unifiedControlPlane;
  cluster = cfg.cluster;

  isValidNodeId =
    id: id != "" && builtins.stringLength id <= 128 && builtins.match "[A-Za-z0-9._-]+" id != null;

  peerIds = builtins.attrNames cluster.peers;
  peerAddrs = builtins.attrValues cluster.peers;
  peerApiIds = builtins.sort builtins.lessThan (builtins.attrNames cluster.peerApiUrls);
  peerApiValues = builtins.attrValues cluster.peerApiUrls;
  voterCount = 1 + builtins.length peerIds;
  allAddrs = [ cluster.listen ] ++ peerAddrs;

  isValidPeerApiUrl =
    url:
    let
      m = builtins.match "http://([^/@?#[:space:]]+):([0-9]+)/?" url;
      portStr = if m == null then null else builtins.elemAt m 1;
      port =
        if portStr == null || builtins.stringLength portStr > 5 then
          null
        else
          lib.toIntBase10 portStr;
    in
    m != null && port != null && port >= 1 && port <= 65535;

  listenPortMatch = builtins.match ".*:([0-9]+)" cluster.listen;
  listenPortStr = if listenPortMatch == null then null else builtins.elemAt listenPortMatch 0;
  listenPort =
    if listenPortStr == null || builtins.stringLength listenPortStr > 5 then
      null
    else
      lib.toIntBase10 listenPortStr;
  validListenPort = listenPort != null && listenPort >= 1 && listenPort <= 65535;

  consoleFlag = lib.optionalString (
    cfg.consoleUrl != null
  ) " --console-url ${utils.escapeSystemdExecArg cfg.consoleUrl}";

  clusterArgs = lib.optionals cluster.enable (
    [
      "--cluster-node-id"
      (utils.escapeSystemdExecArg cluster.nodeId)
      "--cluster-listen"
      (utils.escapeSystemdExecArg cluster.listen)
    ]
    ++ lib.concatLists (
      lib.mapAttrsToList (peerId: peerAddr: [
        "--cluster-peer"
        (utils.escapeSystemdExecArg "${peerId}=${peerAddr}")
      ]) cluster.peers
    )
    ++ lib.concatLists (
      map (peerId: [
        "--cluster-peer-api"
        (utils.escapeSystemdExecArg "${peerId}=${cluster.peerApiUrls.${peerId}}")
      ]) peerApiIds
    )
    ++ [
      "--cluster-key-file"
      (utils.escapeSystemdExecArg cluster.keyFile)
    ]
    ++ lib.optionals (cluster.stateDir != null) [
      "--cluster-state-dir"
      (utils.escapeSystemdExecArg cluster.stateDir)
    ]
    ++ lib.optional cluster.bootstrap "--cluster-bootstrap"
    ++ lib.optionals (cluster.tickMs != null) [
      "--cluster-tick-ms"
      (toString cluster.tickMs)
    ]
    ++ lib.optionals (cluster.preferredLeader != null) [
      "--cluster-preferred-leader"
      (utils.escapeSystemdExecArg cluster.preferredLeader)
    ]
  );

  clusterFlags = lib.optionalString cluster.enable (" " + lib.concatStringsSep " " clusterArgs);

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

    cluster = {
      enable = lib.mkEnableOption ''
        authenticated multi-node Molten Raft cluster mode (`--cluster-node-id`,
        `--cluster-listen`, `--cluster-peer`, `--cluster-key-file`, and
        optional `--cluster-state-dir`) for the unified control plane
      '';

      nodeId = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "britton-desktop";
        description = "Local Raft voter node identifier (`--cluster-node-id`, 1-128 ASCII letters, digits, `-`, `_` or `.`).";
      };

      listen = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "100.110.43.11:9420";
        description = "Peer Raft TCP listen address in `host:port` form (`--cluster-listen`).";
      };

      peers = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
        example = {
          aspen1 = "100.100.103.95:9420";
          aspen3 = "100.108.13.4:9420";
        };
        description = ''
          Attribute set mapping each remote voter's node ID to its `host:port`
          peer address (`--cluster-peer ID=ADDR`). Total voter count
          (`1 + length (attrNames peers)`) must be 3 or 5.
        '';
      };

      peerApiUrls = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = { };
        example = {
          aspen1 = "http://100.100.103.95:8095";
          aspen3 = "http://100.108.13.4:8095";
          britton-desktop = "http://100.110.43.11:8095";
        };
        description = ''
          Attribute set mapping voter node IDs (local `nodeId` or keys in `peers`)
          to their `http://host:port` fleet API base URLs
          (`--cluster-peer-api ID=URL`, emitted sorted deterministically by key),
          enabling transparent authenticated follower-to-leader HTTP forwarding.
        '';
      };

      keyFile = lib.mkOption {
        type = lib.types.str;
        default = "";
        example = "/run/secrets/kiln-cluster-key";
        description = ''
          Absolute path to the regular, non-symlink shared secret key file
          (mode `0600`) used to derive the BLAKE3 frame MAC key
          (`--cluster-key-file`).
        '';
      };

      stateDir = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "/var/lib/kiln-fleet/raft-state";
        description = ''
          Optional absolute path for durable Raft hard state and log
          persistence (`--cluster-state-dir`). Emitted only when non-null.
        '';
      };

      openFirewall = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Open the TCP port parsed from `cluster.listen` in
          `networking.firewall.allowedTCPPorts`. Leave `false` when restricting
          Raft traffic to a specific interface (such as `tailscale0`).
        '';
      };

      bootstrap = lib.mkOption {
        type = lib.types.bool;
        default = false;
        description = ''
          Emit `--cluster-bootstrap` to authorize this voter to seed a brand-new
          Raft cluster from its local SQLite store on first start. Set `true` on
          at most one initial seed voter (already-initialized voters with durable
          `raft-state` ignore it on restart).
        '';
      };

      tickMs = lib.mkOption {
        type = lib.types.nullOr (lib.types.ints.between 10 2000);
        default = null;
        example = 150;
        description = ''
          Optional Raft logical tick interval in milliseconds
          (`--cluster-tick-ms`, 10..=2000). Emitted only when non-null; when
          null, `kiln-fleet run` uses its 150ms production default (300ms
          heartbeat, 900-1800ms election timeout).
        '';
      };

      preferredLeader = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        example = "britton-desktop";
        description = ''
          Optional preferred leader voter node ID (`--cluster-preferred-leader`).
          Non-preferred voters double their election timeout window, and a ready
          non-preferred leader automatically transfers leadership back to this
          voter once it is healthy and caught up. Must match `cluster.nodeId` or
          a key in `cluster.peers` when set.
        '';
      };
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = lib.optionals cluster.enable [
      {
        assertion = voterCount == 3 || voterCount == 5;
        message = "services.kiln.unifiedControlPlane.cluster requires 3 or 5 static voters (1 local node + peers), got ${toString voterCount}";
      }
      {
        assertion = isValidNodeId cluster.nodeId;
        message = "services.kiln.unifiedControlPlane.cluster.nodeId must be non-empty (1-128 ASCII letters, digits, '-', '_' or '.')";
      }
      {
        assertion = lib.all isValidNodeId peerIds;
        message = "services.kiln.unifiedControlPlane.cluster.peers keys must be non-empty (1-128 ASCII letters, digits, '-', '_' or '.')";
      }
      {
        assertion = !(builtins.hasAttr cluster.nodeId cluster.peers);
        message = "services.kiln.unifiedControlPlane.cluster.peers must not include local cluster.nodeId (${cluster.nodeId})";
      }
      {
        assertion = cluster.listen != "" && lib.all (addr: addr != "") peerAddrs;
        message = "services.kiln.unifiedControlPlane.cluster.listen and all peer addresses must be non-empty";
      }
      {
        assertion = builtins.length (lib.unique allAddrs) == builtins.length allAddrs;
        message = "services.kiln.unifiedControlPlane.cluster.listen and all peer addresses must be distinct";
      }
      {
        assertion = lib.hasPrefix "/" cluster.keyFile;
        message = "services.kiln.unifiedControlPlane.cluster.keyFile must be an absolute path";
      }
      {
        assertion = cluster.stateDir == null || lib.hasPrefix "/" cluster.stateDir;
        message = "services.kiln.unifiedControlPlane.cluster.stateDir must be an absolute path when set";
      }
      {
        assertion = !cluster.openFirewall || validListenPort;
        message = "services.kiln.unifiedControlPlane.cluster.openFirewall requires cluster.listen to include a valid TCP port (1..=65535)";
      }
      {
        assertion = lib.all (id: id == cluster.nodeId || builtins.hasAttr id cluster.peers) peerApiIds;
        message = "services.kiln.unifiedControlPlane.cluster.peerApiUrls keys must be configured voters (cluster.nodeId or keys in cluster.peers)";
      }
      {
        assertion = lib.all isValidPeerApiUrl peerApiValues;
        message = "services.kiln.unifiedControlPlane.cluster.peerApiUrls values must be valid http://host:port URLs";
      }
      {
        assertion =
          cluster.preferredLeader == null
          || cluster.preferredLeader == cluster.nodeId
          || builtins.hasAttr cluster.preferredLeader cluster.peers;
        message = "services.kiln.unifiedControlPlane.cluster.preferredLeader must match cluster.nodeId or a key in cluster.peers when set";
      }
    ];

    networking.firewall.allowedTCPPorts = lib.mkIf (
      cluster.enable && cluster.openFirewall && validListenPort
    ) [ listenPort ];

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
            ExecStart = "${cfg.package}/bin/kiln-fleet run --unified --config ${utils.escapeSystemdExecArg cfg.configPath}${consoleFlag}${clusterFlags}";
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
