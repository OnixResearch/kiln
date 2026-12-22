# Workspace binary wrapper packages and flake `packages` output set.
# r[impl kiln.build.modular_flake_cache]
{
  root,
  nixpkgs,
  eachSystem,
  cohorts,
  rustArtifacts,
  guests,
  runtimes,
  latticeWorkflows,
  mantlepkgsBridge,
}:
let
  inherit (cohorts)
    cairnPackageFor
    bombadilPackageFor
    celldCohortPackageFor
    pijulCohortPackageFor
    secretspecPackageFor
    unikernelFor
    ;
  inherit (rustArtifacts)
    workspaceBaseFor
    workspaceFor
    workspaceFleetFor
    workspaceWebServiceFor
    workspaceCliFor
    implementationFixturesPackageFor
    ;
  inherit (guests)
    microvmGuestFor
    latticeWorkerGuestFor
    microvmGuestSurfaceFor
    ;
  inherit (runtimes)
    kilnAspenHostPackageFor
    kilnMigrationBridgePackageFor
    kilnRadicleNixProviderPackageFor
    kilnBranchFsFusePackageFor
    ;
  inherit (latticeWorkflows)
    waveGatePackageFor
    factoryLoopPackageFor
    ;
  inherit (mantlepkgsBridge)
    mantlepkgsManifestsFor
    mantlepkgsSyncPackageFor
    ;

  packageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceFor system;
    in
    pkgs.runCommand "kiln-0.1.0"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Kiln provider-neutral CI control plane";
          mainProgram = "kiln";
        };
      }
      ''
        mkdir -p "$out/bin" "$out/share/kiln"
        for bin in "${workspace}/bin/"*; do
          ln -s "$bin" "$out/bin/$(basename "$bin")"
        done
        ln -s "${workspace}/share/kiln/implementation-campaign-drive.ncl" \
          "$out/share/kiln/implementation-campaign-drive.ncl"
      '';

  # r[impl kiln.web.deploy.install]
  webServicePackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceWebServiceFor system;
    in
    pkgs.runCommand "kiln-web-service"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Authenticated single-tenant Kiln web service with supervised deployment assets";
          mainProgram = "kiln-web-service";
        };
      }
      ''
        mkdir -p "$out/bin" "$out/share/kiln" "$out/lib/systemd/system"
        ln -s "${workspace}/bin/kiln-web-service" "$out/bin/kiln-web-service"
        ln -s "${workspace}/share/kiln/implementation-campaign-drive.ncl" \
          "$out/share/kiln/implementation-campaign-drive.ncl"
        install -Dm644 ${root + "/deployment/kiln-web-service.service.in"} \
          "$out/lib/systemd/system/kiln-web-service.service"
        substituteInPlace "$out/lib/systemd/system/kiln-web-service.service" \
          --replace-fail '@out@' "$out"
      '';

  # Standalone Cairn intake binary from the adapter package.
  kilnCairnIntakePackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceFor system;
    in
    pkgs.runCommand "kiln-cairn-intake"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Admit complete Cairn implementation-ready snapshots into the durable Kiln work ledger";
          mainProgram = "kiln-cairn-intake";
        };
      }
      ''
        mkdir -p "$out/bin"
        ln -s "${workspace}/bin/kiln-cairn-intake" "$out/bin/kiln-cairn-intake"
      '';

  # Standalone Linear issue intake binary from the adapter package.
  kilnLinearIntakePackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceFor system;
    in
    pkgs.runCommand "kiln-linear-intake"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Admit Linear GraphQL issues and offline snapshots into the durable Kiln work ledger";
          mainProgram = "kiln-linear-intake";
        };
      }
      ''
        mkdir -p "$out/bin"
        ln -s "${workspace}/bin/kiln-linear-intake" "$out/bin/kiln-linear-intake"
      '';

  # Fleet orchestration: claim authority, herdr dispatcher, MCP server and
  # client commands in one binary.
  # r[impl kiln.fleet.api]
  kilnFleetPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceFleetFor system;
    in
    pkgs.runCommand "kiln-fleet"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Kiln fleet orchestration: claim authority and herdr dispatcher for interactive agents";
          mainProgram = "kiln-fleet";
        };
      }
      ''
        mkdir -p "$out/bin"
        ln -s "${workspace}/bin/kiln-fleet" "$out/bin/kiln-fleet"
      '';

  kilnZulipBridgePackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceFor system;
    in
    pkgs.runCommand "kiln-zulip-bridge"
      {
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Kiln Zulip bridge: operator command router, intake projector, and fleet/claim mirror";
          mainProgram = "kiln-zulip-bridge";
        };
      }
      ''
        mkdir -p "$out/bin"
        ln -s "${workspace}/bin/kiln-zulip-bridge" "$out/bin/kiln-zulip-bridge"
      '';

  onixWorktreeGcPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceCliFor system;
    in
    pkgs.runCommand "onix-worktree-gc"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Canonical OnixResearch repository and git worktree hygiene CLI";
          mainProgram = "onix-worktree-gc";
        };
      }
      ''
        mkdir -p "$out/bin"
        # --suffix (never --prefix): host-native nix/git/ssh always win; the
        # pinned closure is only a fallback. Enforced by checks.wrapper-path-hygiene.
        makeWrapper "${workspace}/bin/onix-worktree-gc" "$out/bin/onix-worktree-gc" \
          --suffix PATH : ${
            pkgs.lib.makeBinPath [
              pkgs.git
              pkgs.coreutils
            ]
          }
      '';

  onixDeployPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      workspace = workspaceCliFor system;
    in
    pkgs.runCommand "onix-deploy"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
        passthru = {
          inherit (workspace) cargoArtifacts cargoDeps;
        };
        meta = {
          description = "Canonical NixOS host deployment CLI for Onix and Kiln hosts";
          mainProgram = "onix-deploy";
        };
      }
      ''
        mkdir -p "$out/bin"
        # --suffix (never --prefix): the host's `nix` (e.g. 2.36 with
        # builtins.wasm) must never be shadowed by the older pinned pkgs.nix.
        # Enforced by checks.wrapper-path-hygiene.
        makeWrapper "${workspace}/bin/onix-deploy" "$out/bin/onix-deploy" \
          --suffix PATH : ${
            pkgs.lib.makeBinPath [
              pkgs.git
              pkgs.openssh
              pkgs.nix
              pkgs.coreutils
            ]
          }
      '';

  kilnAlertsPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.runCommand "kiln-alerts"
      {
        meta.description = "Prometheus alerting rules for Kiln fleet, deploy-guard, build-egress, and Harmonia cache";
      }
      ''
        install -Dm644 ${root + "/nix/monitoring/kiln-alerts.yml"} "$out/share/kiln/kiln-alerts.yml"
      '';

  packages = eachSystem (
    system:
    {
      kiln = packageFor system;
      cargo-artifacts = (workspaceBaseFor system).cargoArtifacts;
      cairn = cairnPackageFor system;
      kiln-cairn-intake = kilnCairnIntakePackageFor system;
      kiln-linear-intake = kilnLinearIntakePackageFor system;
      kiln-fleet = kilnFleetPackageFor system;
      kiln-zulip-bridge = kilnZulipBridgePackageFor system;
      kiln-wave-gate = waveGatePackageFor system;
      kiln-factory-loop = factoryLoopPackageFor system;
      web-service = webServicePackageFor system;
      implementation-fixtures = implementationFixturesPackageFor system;
      bombadil = bombadilPackageFor system;
      kiln-aspen-host = kilnAspenHostPackageFor system;
      kiln-migration-bridge = kilnMigrationBridgePackageFor system;
      kiln-radicle-nix-provider = kilnRadicleNixProviderPackageFor system;
      kiln-branchfs-fuse = kilnBranchFsFusePackageFor system;
      celld-cohort = celldCohortPackageFor system;
      pijul-cohort-fixture-producer = pijulCohortPackageFor system;
      secretspec-cohort = secretspecPackageFor system;
      onix-worktree-gc = onixWorktreeGcPackageFor system;
      onix-deploy = onixDeployPackageFor system;
      kiln-alerts = kilnAlertsPackageFor system;
      mantlepkgs-manifests = mantlepkgsManifestsFor system;
      mantlepkgs-sync = mantlepkgsSyncPackageFor system;
      default = packageFor system;
    }
    # The Firecracker guest's CPU template and module set are x86_64-only.
    // nixpkgs.lib.optionalAttrs (system == "x86_64-linux") {
      microvm-guest = microvmGuestFor system "firecracker";
      lattice-worker-guest = latticeWorkerGuestFor system;
      microvm-guest-ch = microvmGuestFor system "cloud-hypervisor";
      microvm-guest-surface = microvmGuestSurfaceFor system "firecracker";
      unikernel-guest = (unikernelFor system).guest;
      unikernel-rust-image = (unikernelFor system).rustImage;
      unikernel-go-image = (unikernelFor system).goImage;
      unikernel-probe-image = (unikernelFor system).probeImage;
    }
  );
in
{
  inherit
    packageFor
    webServicePackageFor
    kilnCairnIntakePackageFor
    kilnLinearIntakePackageFor
    kilnFleetPackageFor
    kilnZulipBridgePackageFor
    onixWorktreeGcPackageFor
    onixDeployPackageFor
    kilnAlertsPackageFor
    packages
    ;
}
