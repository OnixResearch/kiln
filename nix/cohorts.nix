# Pinned external tool and runtime cohorts for Kiln.
{
  root,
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
  # Keep private tool/runtime acquisition outside normal root builds. The
  # content-addressed subflake retains the canonical lock and nixpkgs follow.
  runtimeBuildCohort = builtins.getFlake (
    builtins.unsafeDiscardStringContext "path:${root + "/runtime/build-cohort"}?narHash=sha256-PcsYctZPpAGWzSNCAqmog3Dvqk7hePUu0TYwvbgpcu8="
  );
  octetInput =
    assert runtimeBuildCohort.inputs.nixpkgs.rev == nixpkgs.rev;
    runtimeBuildCohort.inputs.octet;
  # Lattice worker guest only: the exact Lattice producer package and its
  # own lock, loaded lazily from a content-addressed subflake.
  latticeWorkerCohort = builtins.getFlake (
    builtins.unsafeDiscardStringContext "path:${
      root + "/runtime/lattice-worker-cohort"
    }?narHash=sha256-L7FUng/7LiODFsWSLtQzylEI9+AS0ozOClNPJeqx+14="
  );
  kamacite-build-support = runtimeBuildCohort.inputs.kamacite-build-support;

  cairnGateSource = root + "/vendor/cairn";
  cairnGateRevision =
    (builtins.fromJSON (builtins.readFile (root + "/vendor/cairn.source.json"))).source_commit;

  cairnPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      cairnPkg = cairn.packages.${system}.cairn;
      kilnPolicy = root + "/cairn-policy/generated/cairn-policy.json";
    in
    pkgs.writeShellApplication {
      name = "cairn";
      text = ''
        # Default to Kiln's generated policy regardless of any outer
        # CAIRN_POLICY (for example lattice-default). Prefer the live
        # checkout's policy when invoked inside a Kiln working tree;
        # explicit --policy flags always override CAIRN_POLICY in cairn.
        root=""
        prev=""
        for arg in "$@"; do
          if [ "$prev" = "--root" ]; then
            root="$arg"
            break
          fi
          case "$arg" in
            --root=*)
              root="''${arg#--root=}"
              break
              ;;
          esac
          prev="$arg"
        done
        if [ -n "$root" ] && [ -f "$root/cairn-policy/generated/cairn-policy.json" ]; then
          export CAIRN_POLICY="$root/cairn-policy/generated/cairn-policy.json"
        elif [ -f "$PWD/cairn-policy/generated/cairn-policy.json" ]; then
          export CAIRN_POLICY="$PWD/cairn-policy/generated/cairn-policy.json"
        else
          export CAIRN_POLICY="${kilnPolicy}"
        fi
        exec "${cairnPkg}/bin/cairn" "$@"
      '';
    };

  mantleBuildSource = root + "/vendor/mantle";
  mantleBuildRevision =
    (builtins.fromJSON (builtins.readFile (root + "/vendor/mantle.source.json"))).source_commit;

  nixEvalJobsPackageFor = system: nix-eval-jobs.packages.${system}.nix-eval-jobs;

  unikernelFor =
    system:
    import (root + "/runtime/unikernel") {
      pkgs = import guest-nixpkgs {
        inherit system;
        overlays = [ rust-overlay.overlays.default ];
      };
      inherit unikraft app-elfloader lib-libelf;
    };

  prepareKamaciteBuildSupport = ''
    mkdir -p "$NIX_BUILD_TOP/adapters/spacewasm-mvp/generated"
    cp \
      ${kamacite-build-support}/adapters/spacewasm-mvp/generated/profile.json \
      "$NIX_BUILD_TOP/adapters/spacewasm-mvp/generated/profile.json"
  '';

  celldRelease = "v0.2.1";
  celldRevision = "ae8fac053d79f971bfcb996054bb43eb2f9b05da";
  celldSourceHash = "sha256-DkudpH4V3EASbApSUadElsOINit+UfV+RQ+oHkOiylU=";
  celldCohortPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.stdenv.mkDerivation {
      pname = "celld";
      version = celldRelease;
      src = pkgs.fetchurl {
        name = "celld-${celldRelease}.tar.gz";
        url = "https://github.com/denoland/celld/archive/refs/tags/${celldRelease}.tar.gz";
        sha256 = celldSourceHash;
      };
      phases = [
        "unpackPhase"
        "installPhase"
      ];
      installPhase = ''
        mkdir -p "$out"
        b3sum "$src" > "$out/celld-source.blake3"
        echo "${celldRevision}" > "$out/rev"
      '';
      nativeBuildInputs = [ pkgs.b3sum ];
      meta.description = "Pinned celld source cohort for the Kiln event-store adapter";
    };

  secretspecCohortVersion = "0.19.0";
  secretspecPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.rustPlatform.buildRustPackage {
      pname = "secretspec";
      version = secretspecCohortVersion;
      src = pkgs.fetchCrate {
        pname = "secretspec";
        version = secretspecCohortVersion;
        hash = "sha256-tpzmzChyyYogebNZZi3LT61MO1HKZW8ln+21CwlqW8M=";
      };
      cargoHash = "sha256-VO05AAjBqNVowY2AsyF2W1k4sXWJxOw1U0krs13JS28=";
      doCheck = false;
    };

  pijulCohortVersion = "1.0.0-beta.11";
  pijulCohortSourceFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.fetchurl {
      name = "pijul-${pijulCohortVersion}.tar.gz";
      url = "https://static.crates.io/crates/pijul/pijul-${pijulCohortVersion}.crate";
      hash = "sha256-ik/Ceqge4GExDVf84t+cxF8xSd2wC9+rK4Fr6wNZsT0=";
    };
  pijulCohortPackageFor =
    system:
    let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ (import rust-overlay) ];
      };
      toolchain = pkgs.rust-bin.fromRustupToolchainFile (root + "/rust-toolchain.toml");
      rustPlatform = pkgs.makeRustPlatform {
        cargo = toolchain;
        rustc = toolchain;
      };
    in
    rustPlatform.buildRustPackage {
      pname = "pijul";
      version = pijulCohortVersion;
      src = pijulCohortSourceFor system;
      cargoHash = "sha256-IhArTiReUdj49bA+XseQpOiszK801xX5LdLj8vXD8rs=";
      # zstd-seekable enumerates native sources in filesystem order.
      # Patch only the writable vendor copy; the registry input stays pinned.
      postPatch = ''
        patch --batch --fuzz=0 -p1 \
          -d "$cargoDepsCopy/source-registry-0/zstd-seekable-0.1.23" \
          < ${root + "/patches/zstd-seekable-sort-sources.patch"}
      '';
      buildNoDefaultFeatures = true;
      cargoBuildFlags = [
        "--bin"
        "pijul"
      ];
      nativeBuildInputs = [ pkgs.pkg-config ];
      buildInputs = [
        pkgs.dbus
        pkgs.libsodium
        pkgs.openssl
      ];
      doCheck = false;
    };

  nixEvalJobsCohortManifestFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      package = nixEvalJobsPackageFor system;
    in
    pkgs.writeText "kiln-nix-eval-jobs-cohort.json" (
      builtins.toJSON {
        schema = "kiln.nix-eval-jobs-cohort.v1";
        upstream_revision = "a0cd02231c58974a6b5aaa3712069b071047162e";
        adapter_version = "2.35.0";
        source_version = "0.1.6";
        nix_revision = "aa2613fa02ca6199fe0ebf61a0f7f6d781d32a47";
        nix_version = "2.35.2";
        nixpkgs_revision = "346dd96ad74dc4457a9db9de4f4f57dab2e5731d";
        platform = system;
        executable = "${package}/bin/nix-eval-jobs";
      }
    );

  # Property-based testing rail for terminal surfaces. The binary is a
  # separately executed tool; it never links into Kiln.
  bombadilPackageFor = system: bombadil.packages.${system}.default;
in
{
  inherit
    runtimeBuildCohort
    octetInput
    latticeWorkerCohort
    kamacite-build-support
    cairnGateSource
    cairnGateRevision
    cairnPackageFor
    mantleBuildSource
    mantleBuildRevision
    nixEvalJobsPackageFor
    unikernelFor
    prepareKamaciteBuildSupport
    celldRelease
    celldRevision
    celldSourceHash
    celldCohortPackageFor
    secretspecCohortVersion
    secretspecPackageFor
    pijulCohortVersion
    pijulCohortSourceFor
    pijulCohortPackageFor
    nixEvalJobsCohortManifestFor
    bombadilPackageFor
    ;
}
