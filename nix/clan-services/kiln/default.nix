{ ... }:

{
  _class = "clan.service";

  manifest = {
    name = "kiln";
    description = "Turnkey Kiln Factory OS control plane, egress-isolated builder, deploy-guarded host, and Aspen CI host roles";
    categories = [
      "System"
      "Development"
    ];
  };

  roles = {
    controller = {
      description = "Kiln Fleet coordinator (kiln-fleet) and Factory Control Plane web service (kiln-web-service)";

      interface =
        { lib, ... }:
        {
          options = {
            fleetConfigPath = lib.mkOption {
              type = lib.types.str;
              default = "/etc/kiln/fleet.json";
              description = "Path to the kiln-fleet configuration JSON file.";
            };

            kilnConfigPath = lib.mkOption {
              type = lib.types.str;
              default = "/etc/kiln/kiln.json";
              description = "Path to the kiln-web-service configuration JSON file.";
            };

            consoleUrl = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Optional Factory Control Plane base URL passed via --console-url to kiln-fleet.";
            };

            fleetPackage = lib.mkOption {
              type = lib.types.nullOr lib.types.package;
              default = null;
              description = "Optional package providing bin/kiln-fleet (defaults to pkgs.kiln-fleet).";
            };

            webPackage = lib.mkOption {
              type = lib.types.nullOr lib.types.package;
              default = null;
              description = "Optional package providing bin/kiln-web-service (defaults to pkgs.kiln-web-service).";
            };

            enableDeployGuard = lib.mkOption {
              type = lib.types.bool;
              default = true;
              description = "Enable services.kiln.deployGuard on the controller host itself.";
            };

            fleetServerUrl = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = "http://127.0.0.1:8095";
              description = "Fleet URL used by controller deploy-guard status reporting.";
            };

            unifiedControlPlane = lib.mkOption {
              type = lib.types.bool;
              default = false;
              description = ''
                Run `kiln-fleet run --unified`: fleet authority, the watch epoch
                observer (live epoch and subscriber count in `/v1/health`), CI
                trigger scheduling and the `POST /v1/triggers/*` ingress in one
                supervised runtime with graceful shutdown and `/v1/health`
                readiness. Legacy standalone units are only disabled when named
                explicitly in `redundantPollingUnits`.
              '';
            };

            ciTriggers = lib.mkOption {
              type = lib.types.nullOr (lib.types.attrsOf lib.types.anything);
              default = null;
              description = ''
                Scheduler, poller and `work_targets` declaration rendered to
                `ci-triggers.json` in unified mode (see
                `services.kiln.unifiedControlPlane.ciTriggers`).
              '';
            };

            redundantPollingUnits = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = ''
                Explicit opt-in list of operator-verified legacy polling unit
                names (without `.service`/`.timer`) to disable in unified mode.
                Empty by default; no unit name is assumed to exist.
              '';
            };
          };
        };

      perInstance =
        { settings ? { }, ... }:
        let
          fleetConfigPath = settings.fleetConfigPath or "/etc/kiln/fleet.json";
          kilnConfigPath = settings.kilnConfigPath or "/etc/kiln/kiln.json";
          consoleUrl = settings.consoleUrl or null;
          fleetPackage = settings.fleetPackage or null;
          webPackage = settings.webPackage or null;
          enableDeployGuard = settings.enableDeployGuard or true;
          fleetServerUrl = settings.fleetServerUrl or "http://127.0.0.1:8095";
          unifiedControlPlane = settings.unifiedControlPlane or false;
          ciTriggers = settings.ciTriggers or null;
          redundantPollingUnits = settings.redundantPollingUnits or [ ];
        in
        {
          nixosModule =
            { lib, pkgs, ... }:
            let
              resolvedFleetPkg = if fleetPackage != null then fleetPackage else pkgs.kiln-fleet;
              resolvedWebPkg = if webPackage != null then webPackage else pkgs.kiln-web-service;
              consoleFlag = lib.optionalString (
                consoleUrl != null
              ) " --console-url ${lib.escapeShellArg consoleUrl}";
            in
            {
              imports = [
                ../../modules/deploy-guard.nix
                ../../modules/unified-control-plane.nix
              ];

              services.kiln.deployGuard = lib.mkIf enableDeployGuard {
                enable = lib.mkDefault true;
                fleetServerUrl = lib.mkDefault fleetServerUrl;
              };

              services.kiln.unifiedControlPlane = lib.mkIf unifiedControlPlane {
                enable = true;
                package = resolvedFleetPkg;
                configPath = fleetConfigPath;
                inherit consoleUrl ciTriggers redundantPollingUnits;
              };

              # Unified mode replaces this unit with `kiln-fleet run --unified`;
              # other legacy units are only disabled when listed explicitly.
              systemd.services.kiln-fleet = lib.mkIf (!unifiedControlPlane) {
                description = "Kiln Fleet Coordinator and Claim Authority";
                after = [ "network-online.target" ];
                wants = [ "network-online.target" ];
                wantedBy = [ "multi-user.target" ];
                serviceConfig = {
                  Type = "simple";
                  StateDirectory = "kiln-fleet";
                  ExecStart = "${resolvedFleetPkg}/bin/kiln-fleet run --config ${lib.escapeShellArg fleetConfigPath}${consoleFlag}";
                  Restart = "on-failure";
                  RestartSec = "5s";
                };
              };

              systemd.services.kiln-web-service = {
                description = "Kiln Factory Control Plane Web Service";
                after = [
                  "network-online.target"
                  "kiln-fleet.service"
                ];
                wants = [ "network-online.target" ];
                wantedBy = [ "multi-user.target" ];
                serviceConfig = {
                  Type = "simple";
                  StateDirectory = "kiln-web-service";
                  ExecStart = "${resolvedWebPkg}/bin/kiln-web-service serve --config ${lib.escapeShellArg kilnConfigPath}";
                  Restart = "on-failure";
                  RestartSec = "5s";
                };
              };
            };
        };
    };

    builder = {
      description = "Nix builder with nixbld egress firewall isolation and signed Harmonia binary cache post-build hook";

      interface =
        { lib, ... }:
        {
          options = {
            nixbldGroup = lib.mkOption {
              type = lib.types.str;
              default = "nixbld";
              description = "System group name isolated by services.kiln.buildEgress.";
            };

            allowDnsServers = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Optional DNS resolvers allowed on port 53 for FOD builds.";
            };

            extraBlockedCidrsV4 = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Additional IPv4 CIDRs rejected for nixbld egress.";
            };

            extraBlockedCidrsV6 = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Additional IPv6 CIDRs rejected for nixbld egress.";
            };

            harmoniaBind = lib.mkOption {
              type = lib.types.str;
              default = "[::]:5000";
              description = "Bind address for the Harmonia binary cache server.";
            };

            harmoniaSigningKeyPath = lib.mkOption {
              type = lib.types.str;
              default = "/var/lib/harmonia/cache-priv-key.pem";
              description = "Private signing key path for Harmonia and the post-build hook.";
            };

            postBuildCacheUrl = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Optional remote Nix binary cache URI pushed to by the signed post-build hook.";
            };
          };
        };

      perInstance =
        { settings ? { }, ... }:
        let
          nixbldGroup = settings.nixbldGroup or "nixbld";
          allowDnsServers = settings.allowDnsServers or [ ];
          extraBlockedCidrsV4 = settings.extraBlockedCidrsV4 or [ ];
          extraBlockedCidrsV6 = settings.extraBlockedCidrsV6 or [ ];
          harmoniaBind = settings.harmoniaBind or "[::]:5000";
          harmoniaSigningKeyPath = settings.harmoniaSigningKeyPath or "/var/lib/harmonia/cache-priv-key.pem";
          postBuildCacheUrl = settings.postBuildCacheUrl or null;
        in
        {
          nixosModule =
            { lib, pkgs, ... }:
            let
              uploadClause = lib.optionalString (postBuildCacheUrl != null) ''
                ${pkgs.nix}/bin/nix copy --to ${lib.escapeShellArg postBuildCacheUrl} $OUT_PATHS
              '';
              postBuildHookScript = pkgs.writeShellScript "kiln-harmonia-post-build-hook" ''
                set -eu
                set -f
                export IFS=' '
                if [ -z "''${OUT_PATHS:-}" ]; then
                  exit 0
                fi
                if [ -r ${lib.escapeShellArg harmoniaSigningKeyPath} ]; then
                  ${pkgs.nix}/bin/nix store sign \
                    --key-file ${lib.escapeShellArg harmoniaSigningKeyPath} \
                    $OUT_PATHS
                fi
                ${uploadClause}
              '';
            in
            {
              imports = [ ../../modules/build-egress.nix ];

              services.kiln.buildEgress = {
                enable = true;
                inherit
                  nixbldGroup
                  allowDnsServers
                  extraBlockedCidrsV4
                  extraBlockedCidrsV6
                  ;
              };

              services.harmonia.cache = {
                enable = true;
                signKeyPaths = [ harmoniaSigningKeyPath ];
                settings.bind = harmoniaBind;
              };

              nix.settings.post-build-hook = lib.mkDefault "${postBuildHookScript}";
            };
        };
    };

    managed-host = {
      description = "Managed NixOS host protected by kiln-deploy-guard dead-man's-switch auto-rollback";

      interface =
        { lib, ... }:
        {
          options = {
            confirmTimeoutSeconds = lib.mkOption {
              type = lib.types.ints.positive;
              default = 180;
              description = "Dead-man's-switch rollback timeout in seconds.";
            };

            fleetServerUrl = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Optional kiln-fleet HTTP URL for Ready/Degraded status reports.";
            };

            healthChecks = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ "systemd-system-running" ];
              description = "Health checks verified by kiln-deploy-guard-confirm.";
            };
          };
        };

      perInstance =
        { settings ? { }, ... }:
        let
          confirmTimeoutSeconds = settings.confirmTimeoutSeconds or 180;
          fleetServerUrl = settings.fleetServerUrl or null;
          healthChecks = settings.healthChecks or [ "systemd-system-running" ];
        in
        {
          nixosModule =
            { ... }:
            {
              imports = [ ../../modules/deploy-guard.nix ];

              services.kiln.deployGuard = {
                enable = true;
                inherit
                  confirmTimeoutSeconds
                  fleetServerUrl
                  healthChecks
                  ;
              };
            };
        };
    };

    ci-host = {
      description = "Kiln Aspen CI host (kiln-aspen-ci-host) with a restart policy that survives its request-bounded clean exits";

      interface =
        { lib, ... }:
        {
          options = {
            aspenProfile = lib.mkOption {
              type = lib.types.str;
              description = "Absolute path to the Aspen runtime profile JSON.";
            };

            radicleProfile = lib.mkOption {
              type = lib.types.str;
              description = "Absolute path to the Radicle profile JSON.";
            };

            extension = lib.mkOption {
              type = lib.types.path;
              description = "Exact pinned kiln-aspen-extension executable.";
            };

            package = lib.mkOption {
              type = lib.types.nullOr lib.types.package;
              default = null;
              description = "Optional package providing bin/kiln-aspen-host (defaults to pkgs.kiln-aspen-host).";
            };

            maxRequests = lib.mkOption {
              type = lib.types.ints.positive;
              default = 64;
              description = "Requests served per process before the host exits cleanly and is restarted.";
            };

            after = lib.mkOption {
              type = lib.types.listOf lib.types.str;
              default = [ ];
              description = "Units the host is ordered after and wants (for example the Radicle node).";
            };
          };
        };

      perInstance =
        { settings, ... }:
        {
          nixosModule =
            { pkgs, ... }:
            {
              imports = [ ../../modules/aspen-ci-host.nix ];

              services.kiln.aspenCiHost = {
                enable = true;
                package = if (settings.package or null) != null then settings.package else pkgs.kiln-aspen-host;
                inherit (settings) aspenProfile radicleProfile extension;
                maxRequests = settings.maxRequests or 64;
                after = settings.after or [ ];
              };
            };
        };
    };
  };
}
