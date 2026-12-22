# Flake `apps` output set.
{
  self,
  eachSystem,
  cohorts,
  packageDefs,
  latticeWorkflows,
  mantlepkgsBridge,
}:
let
  inherit (cohorts) bombadilPackageFor;
  inherit (packageDefs)
    packageFor
    webServicePackageFor
    kilnCairnIntakePackageFor
    kilnLinearIntakePackageFor
    kilnFleetPackageFor
    kilnZulipBridgePackageFor
    onixWorktreeGcPackageFor
    onixDeployPackageFor
    ;
  inherit (latticeWorkflows)
    waveGatePackageFor
    factoryLoopPackageFor
    ;
  inherit (mantlepkgsBridge)
    mantlepkgsSyncPackageFor
    ;
in
eachSystem (system: {
  kiln = {
    type = "app";
    program = "${packageFor system}/bin/kiln";
    meta.description = "Run the Kiln local operator CLI";
  };
  kiln-adapter-github = {
    type = "app";
    program = "${packageFor system}/bin/kiln-adapter-github";
    meta.description = "Run the Kiln GitHub webhook and recovery service";
  };
  kiln-implementer = {
    type = "app";
    program = "${packageFor system}/bin/kiln-implementer";
    meta.description = "Drain authenticated GitHub issues into admitted implementation work";
  };
  kiln-lattice-dispatch = {
    type = "app";
    program = "${packageFor system}/bin/kiln-lattice-dispatch";
    meta.description = "Dispatch one reserved implementation attempt to an admitted Lattice request";
  };
  kiln-cairn-intake = {
    type = "app";
    program = "${kilnCairnIntakePackageFor system}/bin/kiln-cairn-intake";
    meta.description = "Admit complete Cairn implementation-ready snapshots into the durable Kiln work ledger";
  };
  kiln-linear-intake = {
    type = "app";
    program = "${kilnLinearIntakePackageFor system}/bin/kiln-linear-intake";
    meta.description = "Admit Linear GraphQL issues and offline snapshots into the durable Kiln work ledger";
  };
  kiln-fleet = {
    type = "app";
    program = "${kilnFleetPackageFor system}/bin/kiln-fleet";
    meta.description = "Kiln fleet orchestration: claim authority and herdr dispatcher for interactive agents";
  };
  kiln-zulip-bridge = {
    type = "app";
    program = "${kilnZulipBridgePackageFor system}/bin/kiln-zulip-bridge";
    meta.description = "Kiln Zulip bridge: operator command router, intake projector, and fleet/claim mirror";
  };
  kiln-wave-gate = {
    type = "app";
    program = "${waveGatePackageFor system}/bin/kiln-wave-gate";
    meta.description = "Run or validate the Lattice 3-node kiln-wave-gate verification workflow";
  };
  kiln-factory-loop = {
    type = "app";
    program = "${factoryLoopPackageFor system}/bin/kiln-factory-loop";
    meta.description = "Run or validate the Lattice 14-node kiln-factory-loop autonomous factory workflow";
  };
  kiln-adapter-gitea = {
    type = "app";
    program = "${packageFor system}/bin/kiln-adapter-gitea";
    meta.description = "Run the Kiln Gitea/Forgejo webhook and recovery service";
  };
  kiln-adapter-iroh = {
    type = "app";
    program = "${packageFor system}/bin/kiln-adapter-iroh";
    meta.description = "Run the authenticated Iroh native workflow worker or Unix proxy";
  };
  kiln-patchgate-review = {
    type = "app";
    program = "${packageFor system}/bin/kiln-patchgate-review";
    meta.description = "Run isolated Patchgate review and retain exact non-authorizing evidence";
  };
  kiln-github-job = {
    type = "app";
    program = "${packageFor system}/bin/kiln-github-job";
    meta.description = "Run a pinned exact-source GitHub CI job";
  };
  kiln-gitea-job = {
    type = "app";
    program = "${packageFor system}/bin/kiln-gitea-job";
    meta.description = "Run a pinned exact-source Gitea/Forgejo CI job";
  };
  kiln-radicle-ci = {
    type = "app";
    program = "${packageFor system}/bin/kiln-radicle-ci";
    meta.description = "Run source-bound Radicle CI and original-operation recovery";
  };
  kiln-hosted = {
    type = "app";
    program = "${packageFor system}/bin/kiln-hosted";
    meta.description = "Run the explicitly admitted Iroh-connected hosted CI composition";
  };
  kiln-web-service = {
    type = "app";
    program = "${webServicePackageFor system}/bin/kiln-web-service";
    meta.description = "Run the authenticated source-bound single-tenant CI web service";
  };
  bombadil = {
    type = "app";
    program = "${bombadilPackageFor system}/bin/bombadil";
    meta.description = "Run the existing pinned Bombadil property-testing tool";
  };
  kiln-nix-cache = {
    type = "app";
    program = "${packageFor system}/bin/kiln-nix-cache";
    meta.description = "Render a bounded read-only Nix binary-cache projection";
  };
  onix-worktree-gc = {
    type = "app";
    program = "${onixWorktreeGcPackageFor system}/bin/onix-worktree-gc";
    meta.description = "Manage canonical OnixResearch repository and git worktree hygiene";
  };
  onix-deploy = {
    type = "app";
    program = "${onixDeployPackageFor system}/bin/onix-deploy";
    meta.description = "Deploy Onix and Kiln NixOS hosts from clean main with claim and smoke-rollback gates";
  };
  mantlepkgs-sync = {
    type = "app";
    program = "${mantlepkgsSyncPackageFor system}/bin/kiln-mantlepkgs-sync";
    meta.description = "Validate Kiln Mantlepkgs manifests, check lock alignment, or run the explicit Nix producer";
  };
  default = self.apps.${system}.kiln;
})
