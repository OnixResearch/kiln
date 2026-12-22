# Modular Kiln flake entrypoint delegating to focused modules under `nix/`.
# Acts as the explicit Nix producer and compatibility layer alongside Kiln's
# Mantlepkgs catalogs (`mantlepkgs/`), keeping Nix out of catalog consumption.
# r[impl kiln.build.modular_flake_cache]
{
  description = "Kiln provider-neutral CI control plane";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # Guest-only cohort: do not move the separately qualified build producers.
    guest-nixpkgs.url = "github:NixOS/nixpkgs/1d060086d60cb76a40cf37109f979d88a5bd6396";
    unikraft = {
      url = "github:unikraft/unikraft/a4c494e80141bd402961c7d96150dd218c79db37";
      flake = false;
    };
    app-elfloader = {
      url = "github:unikraft/app-elfloader/0cd7a2b2c4d5ece85647c0c9903b50426e849420";
      flake = false;
    };
    lib-libelf = {
      url = "github:unikraft/lib-libelf/c03d4ceb22a2b9e9799238f9c277a14284d313ad";
      flake = false;
    };
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nix-eval-jobs.url = "github:NixOS/nix-eval-jobs/a0cd02231c58974a6b5aaa3712069b071047162e";
    cairn = {
      url = "github:OnixResearch/cairn/ea31209158db4774216f438bc876a8aeefb26009";
    };
    bombadil = {
      url = "github:antithesishq/bombadil/832faf4d953e2c56d1d901aca1bb2c3c3170221d";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      guest-nixpkgs,
      unikraft,
      app-elfloader,
      lib-libelf,
      rust-overlay,
      nix-eval-jobs,
      cairn,
      bombadil,
    }:
    let
      root = ./.;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      eachSystem = function: nixpkgs.lib.genAttrs systems (system: function system);

      cohorts = import ./nix/cohorts.nix {
        inherit
          root
          nixpkgs
          guest-nixpkgs
          unikraft
          app-elfloader
          lib-libelf
          rust-overlay
          nix-eval-jobs
          cairn
          bombadil
          ;
      };

      # Shared Rust toolchain, vendored lockfile, and precompiled cargoArtifacts.
      # r[impl kiln.build.modular_flake_cache]
      # r[impl kiln.toolchain.pin] r[related kiln.toolchain.pin.scenario.older]
      # r[impl kiln.implementation_qualification.real_stages]
      rustArtifacts = import ./nix/rust-artifacts.nix {
        inherit
          self
          root
          nixpkgs
          rust-overlay
          ;
      };

      # Hosted microVM and Lattice worker guest images and kernel surfaces.
      # r[impl kiln.hosted.guest.kernel.fixed]
      # r[impl kiln.hosted.microvm.protocol]
      # r[impl kiln.hosted.microvm.escape]
      # r[impl kiln.hosted.microvm.escape.scenario.suite]
      # r[impl kiln.lattice.worker.guest] r[impl kiln.lattice.worker.guest.scenario.identity]
      # r[impl kiln.hosted.microvm.guest_surface]
      guests = import ./nix/guests.nix {
        inherit
          root
          guest-nixpkgs
          cohorts
          rustArtifacts
          ;
      };

      runtimes = import ./nix/runtimes.nix {
        inherit
          self
          root
          nixpkgs
          rust-overlay
          cohorts
          rustArtifacts
          ;
      };

      # Lattice wave-gate and factory-loop workflow checks & runners.
      # r[impl kiln.build.modular_flake_cache]
      latticeWorkflows = import ./nix/lattice-workflows.nix {
        inherit root nixpkgs;
      };

      # Mantlepkgs manifest bundle, producer sync runner, and lock verification gate.
      mantlepkgsBridge = import ./nix/mantlepkgs.nix {
        inherit self root nixpkgs;
      };

      # NixOS, OnixOS, Clan, monitoring, and library outputs.
      # r[impl kiln.web.deploy.install]
      modules = import ./nix/modules.nix {
        inherit root cohorts;
      };

      # Workspace wrapper packages and flake `packages` output set.
      # r[impl kiln.web.deploy.install]
      # r[impl kiln.fleet.api]
      packageDefs = import ./nix/packages.nix {
        inherit
          root
          nixpkgs
          eachSystem
          cohorts
          rustArtifacts
          guests
          runtimes
          latticeWorkflows
          mantlepkgsBridge
          ;
      };

      apps = import ./nix/apps.nix {
        inherit
          self
          eachSystem
          cohorts
          packageDefs
          latticeWorkflows
          mantlepkgsBridge
          ;
      };

      # Verification gates sharing cargoArtifacts + cohort, Octet, Nickel, and Lattice checks.
      # r[verify kiln.hosted.microvm.guest_surface.scenario.absent] r[verify kiln.hosted.microvm.guest_surface.scenario.violation]
      # r[verify kiln.web.deploy.install.scenario.install] r[verify kiln.web.deploy.install.scenario.denied]
      # r[verify kiln.web.deploy.runtime.scenario.ready] r[verify kiln.web.deploy.runtime.scenario.denied]
      # r[impl kiln.web.deploy.evidence]
      # r[verify kiln.toolchain.gates] r[verify kiln.toolchain.gates.scenario.lint]
      # r[impl kiln.radicle.canonical.provenance] r[impl kiln.radicle.canonical.rail]
      # r[verify kiln.radicle.canonical.rail.scenario.tests]
      # r[verify kiln.radicle.canonical.provenance.scenario.refresh]
      # r[verify kiln.review.jj_intake.read_only]
      # r[verify kiln.source.projection.build_inputs.scenario.qualified]
      # r[verify kiln.tangled.source]
      # r[impl kiln.implementation.nickel_config] r[verify kiln.implementation.nickel_config.scenario.export] r[verify kiln.implementation.nickel_config.scenario.reject]
      # r[impl kiln.implementation.lattice_cli.scenario.config] r[verify kiln.implementation.lattice_cli.scenario.config]
      # r[verify kiln.radicle.canonical_source.evidence.scenario.links]
      # r[impl kiln.web.http_contract.drift]
      # r[impl kiln.radicle.mutation_conformance]
      checks = import ./nix/checks.nix {
        inherit
          self
          root
          cairn
          nix-eval-jobs
          eachSystem
          cohorts
          rustArtifacts
          guests
          runtimes
          packageDefs
          latticeWorkflows
          mantlepkgsBridge
          ;
      };

      # r[related kiln.toolchain.pin.scenario.shell]
      devShells = import ./nix/devshells.nix {
        inherit
          root
          nixpkgs
          rust-overlay
          eachSystem
          cohorts
          ;
      };
    in
    modules
    // {
      inherit
        apps
        checks
        devShells
        ;
      packages = packageDefs.packages;
    };
}
