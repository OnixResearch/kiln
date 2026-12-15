# Standalone runtime binaries outside the root Cargo workspace.
{
  self,
  root,
  nixpkgs,
  rust-overlay,
  cohorts,
  rustArtifacts,
}:
let
  inherit (cohorts) prepareKamaciteBuildSupport;
  inherit (rustArtifacts) workspaceBaseFor;

  kilnAspenHostPackageFor =
    system:
    let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ (import rust-overlay) ];
      };
      toolchain = pkgs.rust-bin.fromRustupToolchainFile (
        root + "/runtime/kiln-aspen-host/rust-toolchain.toml"
      );
      rustPlatform = pkgs.makeRustPlatform {
        cargo = toolchain;
        rustc = toolchain;
      };
    in
    rustPlatform.buildRustPackage {
      pname = "kiln-aspen-host";
      version = "0.1.0";
      src = self;
      cargoRoot = "runtime/kiln-aspen-host";
      buildAndTestSubdir = "runtime/kiln-aspen-host";
      cargoLock = {
        lockFile = root + "/runtime/kiln-aspen-host/Cargo.lock";
        allowBuiltinFetchGit = true;
      };
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];
      buildInputs = [ pkgs.zlib ];
      preBuild = prepareKamaciteBuildSupport;
      cargoBuildFlags = [
        "--bin"
        "kiln-aspen-host"
      ];
      cargoTestFlags = [
        "--workspace"
        "--all-targets"
        "--all-features"
        "--"
        "--nocapture"
      ];
    };

  # Cloud Hypervisor migration bridge over Aspen's direct-stream profile.
  # Its Cargo.toml holds the bridge's only Molten pin.
  kilnMigrationBridgePackageFor =
    system:
    let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ (import rust-overlay) ];
      };
      toolchain = pkgs.rust-bin.fromRustupToolchainFile (
        root + "/runtime/kiln-migration-bridge/rust-toolchain.toml"
      );
      rustPlatform = pkgs.makeRustPlatform {
        cargo = toolchain;
        rustc = toolchain;
      };
    in
    rustPlatform.buildRustPackage {
      pname = "kiln-migration-bridge";
      version = "0.1.0";
      src = root + "/runtime/kiln-migration-bridge";
      cargoLock = {
        lockFile = root + "/runtime/kiln-migration-bridge/Cargo.lock";
        allowBuiltinFetchGit = true;
      };
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];
      buildInputs = [ pkgs.zlib ];
      preBuild = prepareKamaciteBuildSupport;
      cargoBuildFlags = [
        "--bin"
        "kiln-migration-bridge"
      ];
      cargoTestFlags = [
        "--workspace"
        "--all-targets"
        "--all-features"
        "--"
        "--nocapture"
      ];
    };

  kilnRadicleNixProviderPackageFor =
    system:
    let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ (import rust-overlay) ];
      };
      toolchain = pkgs.rust-bin.fromRustupToolchainFile (
        root + "/runtime/kiln-radicle-nix-provider/rust-toolchain.toml"
      );
      rustPlatform = pkgs.makeRustPlatform {
        cargo = toolchain;
        rustc = toolchain;
      };
    in
    rustPlatform.buildRustPackage {
      pname = "kiln-radicle-nix-provider";
      version = "0.1.0";
      src = root + "/runtime/kiln-radicle-nix-provider";
      cargoLock = {
        lockFile = root + "/runtime/kiln-radicle-nix-provider/Cargo.lock";
        allowBuiltinFetchGit = true;
      };
      cargoBuildFlags = [
        "--bin"
        "kiln-radicle-nix-provider"
      ];
      cargoTestFlags = [
        "--workspace"
        "--all-targets"
        "--all-features"
        "--"
        "--nocapture"
      ];
    };

  kilnBranchFsFusePackageFor =
    system:
    let
      base = workspaceBaseFor system;
      inherit (base) pkgs rustPlatform;
    in
    rustPlatform.buildRustPackage {
      pname = "kiln-branchfs-fuse";
      version = "0.1.0";
      src = self;
      cargoRoot = "runtime/kiln-branchfs-fuse";
      buildAndTestSubdir = "runtime/kiln-branchfs-fuse";
      cargoLock = {
        lockFile = root + "/runtime/kiln-branchfs-fuse/Cargo.lock";
        outputHashes = {
          "content-identity-core-0.1.0" = "sha256-A2oo93c3rYv/J3VXviVAR972/iAT3Pdw5ydMlxb0DB4=";
        };
      };
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];
      buildInputs = [
        pkgs.fuse3
        pkgs.zlib
        pkgs.openssl
      ];
      cargoBuildFlags = [
        "--bin"
        "kiln-branchfs-fuse"
      ];
      # Live FUSE-3 mount tests require /dev/fuse outside the pure Nix sandbox.
      doCheck = false;
      meta = {
        description = "Claim-fenced FUSE-3 BranchFS mount daemon and Pijul commutative delta CLI";
        mainProgram = "kiln-branchfs-fuse";
      };
    };
in
{
  inherit
    kilnAspenHostPackageFor
    kilnMigrationBridgePackageFor
    kilnRadicleNixProviderPackageFor
    kilnBranchFsFusePackageFor
    ;
}
