# NixOS, OnixOS, Clan, monitoring, and library flake outputs.
# r[impl kiln.web.deploy.install]
{
  root,
  cohorts,
}:
let
  inherit (cohorts) unikernelFor;
in
{
  lib.unikernelImage = args: (unikernelFor "x86_64-linux").mkImage args;
  # r[impl kiln.web.deploy.install]
  onixModules.kiln-web-service = {
    file = root + "/deployment/onixos-module.ncl";
  };
  nixosModules = {
    deploy-guard = ./modules/deploy-guard.nix;
    build-egress = ./modules/build-egress.nix;
    unified-control-plane = ./modules/unified-control-plane.nix;
    aspen-ci-host = ./modules/aspen-ci-host.nix;
    disk-gc = ./modules/disk-gc.nix;
    worker-daemon = ./modules/worker-daemon.nix;
    default = {
      imports = [
        ./modules/deploy-guard.nix
        ./modules/build-egress.nix
        ./modules/unified-control-plane.nix
        ./modules/aspen-ci-host.nix
        ./modules/disk-gc.nix
        ./modules/worker-daemon.nix
      ];
    };
  };
  clan.modules = {
    kiln = ./clan-services/kiln/default.nix;
  };
  monitoringRules = {
    kiln = ./monitoring/kiln-alerts.yml;
  };
}
