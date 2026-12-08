# Shared Rust toolchain, vendored Cargo lock, and compiled cargoArtifacts cache.
# r[impl kiln.build.modular_flake_cache]
# r[impl kiln.toolchain.pin] r[related kiln.toolchain.pin.scenario.older]
{
  self,
  root,
  nixpkgs,
  rust-overlay,
}:
let
  workspaceBaseFor =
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

      # Single shared vendored Cargo dependency closure derived from Cargo.lock.
      cargoDeps = rustPlatform.importCargoLock {
        lockFile = root + "/Cargo.lock";
      };

      # Dependency-only manifest closure: strictly workspace manifests, Cargo.lock,
      # toolchain pin, .cargo config, crate Cargo.toml files, and vendored crates.
      # Leaf edits under crates/*/src or tests/ do NOT change this store path.
      depsManifestSrc = pkgs.lib.fileset.toSource {
        inherit root;
        fileset = pkgs.lib.fileset.unions [
          (root + "/Cargo.toml")
          (root + "/Cargo.lock")
          (root + "/rust-toolchain.toml")
          (pkgs.lib.fileset.maybeMissing (root + "/.cargo"))
          (pkgs.lib.fileset.fileFilter (file: file.name == "Cargo.toml") (root + "/crates"))
          (root + "/vendor")
        ];
      };

      # Pure Nushell generator creating minimal empty stub sources for every
      # workspace member declared in Cargo.toml and crates/*/Cargo.toml so Cargo
      # compiles third-party and vendored crates without depending on real crate code.
      mkDummySrcScript = pkgs.writeText "kiln-mk-dummy-src.nu" ''
        def write-stub [path: string, content: string] {
          let parent = ($path | path dirname)
          if ($parent | is-not-empty) {
            mkdir $parent
          }
          if not ($path | path exists) {
            $content | save --force $path
          }
        }

        def main [out_dir: string] {
          let ws = (open ($out_dir | path join "Cargo.toml"))
          let members = ($ws.workspace.members? | default [])

          for member in $members {
            let member_dir = ($out_dir | path join $member)
            let manifest_path = ($member_dir | path join "Cargo.toml")
            if not ($manifest_path | path exists) {
              continue
            }
            let doc = (open $manifest_path)

            mut bin_paths = []
            for entry in ($doc.bin? | default []) {
              let rel = ($entry.path? | default $"src/bin/($entry.name).rs")
              $bin_paths = ($bin_paths | append $rel)
              write-stub ($member_dir | path join $rel) "fn main() {}\n"
            }

            let lib_rel = ($doc.lib?.path? | default "src/lib.rs")
            if not ($lib_rel in $bin_paths) {
              write-stub ($member_dir | path join $lib_rel) "// dummy workspace stub for cargoArtifacts\n"
            }

            for entry in ($doc.example? | default []) {
              let rel = ($entry.path? | default $"examples/($entry.name).rs")
              write-stub ($member_dir | path join $rel) "fn main() {}\n"
            }

            for entry in ($doc.test? | default []) {
              let rel = ($entry.path? | default $"tests/($entry.name).rs")
              write-stub ($member_dir | path join $rel) "// dummy test stub for cargoArtifacts\n"
            }

            for entry in ($doc.bench? | default []) {
              let rel = ($entry.path? | default $"benches/($entry.name).rs")
              write-stub ($member_dir | path join $rel) "fn main() {}\n"
            }
          }

          # Vendored crates that depend directly on workspace members (e.g. cairn-core
          # imports kiln-ci-core and kiln-types) must also be stubbed in dummySrc so
          # buildDepsOnly compiles all third-party deps cleanly without real workspace code.
          for vendored_dep in ["vendor/cairn-verifier/crates/cairn-core"] {
            let vdir = ($out_dir | path join $vendored_dep)
            if ($vdir | path join "Cargo.toml" | path exists) {
              let vsrc = ($vdir | path join "src")
              if ($vsrc | path exists) {
                rm -rf $vsrc
              }
              mkdir $vsrc
              "// dummy vendored workspace-dependent stub for cargoArtifacts\n" | save --force ($vsrc | path join "lib.rs")
            }
          }
        }
      '';

      # Pure Nushell scrubber removing dummy workspace member artifacts from target/
      # while preserving all compiled third-party and vendored dependency artifacts.
      stripWorkspaceArtifactsScript = pkgs.writeText "kiln-strip-workspace-artifacts.nu" ''
        def main [workspace_dir: string, target_dir: string] {
          let ws = (open ($workspace_dir | path join "Cargo.toml"))
          let members = ($ws.workspace.members? | default [])

          mut prefixes = ["cairn-core", "cairn_core"]
          for member in $members {
            let manifest_path = ($workspace_dir | path join $member | path join "Cargo.toml")
            if not ($manifest_path | path exists) {
              continue
            }
            let doc = (open $manifest_path)
            let pkg_name = ($doc.package?.name? | default "")
            if ($pkg_name | is-not-empty) {
              let snake = ($pkg_name | str replace --all "-" "_")
              $prefixes = ($prefixes | append $pkg_name | append $snake)
            }
            for entry in ($doc.bin? | default []) {
              let bin_name = ($entry.name? | default "")
              if ($bin_name | is-not-empty) {
                let snake = ($bin_name | str replace --all "-" "_")
                $prefixes = ($prefixes | append $bin_name | append $snake)
              }
            }
          }
          let uniq_prefixes = ($prefixes | uniq)

          if not ($target_dir | path exists) {
            return
          }

          let entries = (glob $"($target_dir)/**/*" --no-dir)
          let dirs = (glob $"($target_dir)/**/.fingerprint/*")

          for d in $dirs {
            let base = ($d | path basename)
            let matches = ($uniq_prefixes | any {|p| ($base | str starts-with $"($p)-") or ($base == $p) })
            if $matches and ($d | path exists) {
              rm -rf $d
            }
          }

          for f in $entries {
            let base = ($f | path basename)
            let matches = ($uniq_prefixes | any {|p|
              ($base | str starts-with $"lib($p)-") or ($base | str starts-with $"($p)-") or ($base == $p)
            })
            if $matches and ($f | path exists) {
              rm -f $f
            }
          }
        }
      '';

      dummySrc = pkgs.runCommand "kiln-dummy-src" { nativeBuildInputs = [ pkgs.nushell ]; } ''
        cp -r ${depsManifestSrc} "$out"
        chmod -R u+w "$out"
        nu ${mkDummySrcScript} "$out"
      '';

      # Normalize vendor/ and cargoDepsCopy timestamps to epoch 1 in both the
      # cargoArtifacts producer and every consumer so Cargo's fingerprint check
      # reliably hits precompiled third-party and vendored crate artifacts.
      normalizeDependencyMtimes = ''
        cargo_deps_copy="$NIX_BUILD_TOP/$(stripHash "$cargoDeps")"
        if [ -d "$cargo_deps_copy" ]; then
          find "$cargo_deps_copy" -exec touch -h -d '@1' {} +
        fi
        if [ -d vendor ]; then
          find vendor -exec touch -h -d '@1' {} +
        fi
      '';

      baseNativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];

      baseBuildInputs = [
        pkgs.zlib
        pkgs.openssl
      ];

      # Shared precompiled third-party + vendored Rust dependency artifacts
      # (buildDepsOnly equivalent using pinned rustPlatform, no extra inputs).
      # r[impl kiln.build.modular_flake_cache]
      cargoArtifacts = rustPlatform.buildRustPackage {
        pname = "kiln-cargo-artifacts";
        version = "0.1.0";
        src = dummySrc;
        inherit cargoDeps;
        unpackPhase = ''
          runHook preUnpack
          cp -r ${dummySrc} source
          chmod -R u+w source
          sourceRoot=source
          runHook postUnpack
        '';
        nativeBuildInputs = baseNativeBuildInputs ++ [
          pkgs.nushell
          pkgs.gnutar
          pkgs.zstd
        ];
        buildInputs = baseBuildInputs;
        cargoBuildFlags = [ "--workspace" ];
        preBuild = normalizeDependencyMtimes;
        postBuild = ''
          cargo check --workspace --all-targets --offline
        '';
        doCheck = false;
        installPhase = ''
          runHook preInstall
          mkdir -p "$out"
          nu ${stripWorkspaceArtifactsScript} "$PWD" "$PWD/target"
          tar --zstd -cf "$out/target.tar.zst" target
          cat > "$out/cargo-artifacts-meta.json" <<EOF
          {"schema":"kiln.cargo-artifacts.v1","system":"${system}","rustc_target":"${pkgs.stdenv.hostPlatform.rust.rustcTarget}"}
          EOF
          runHook postInstall
        '';
        meta.description = "Shared precompiled third-party and vendored Rust cargoArtifacts for Kiln workspace packages and checks";
      };

      # Builder helper threading the shared cargoDeps + cargoArtifacts store path
      # into every workspace package and check derivation.
      # r[impl kiln.build.modular_flake_cache]
      buildWorkspacePackage =
        {
          reuseCargoArtifacts ? true,
          nativeBuildInputs ? [ ],
          buildInputs ? [ ],
          preBuild ? "",
          passthru ? { },
          ...
        }@args:
        let
          cleanArgs = builtins.removeAttrs args [
            "reuseCargoArtifacts"
            "nativeBuildInputs"
            "buildInputs"
            "preBuild"
            "passthru"
          ];
          restoreArtifacts = pkgs.lib.optionalString reuseCargoArtifacts ''
            ${normalizeDependencyMtimes}
            if [ -f "${cargoArtifacts}/target.tar.zst" ]; then
              tar --zstd -xf "${cargoArtifacts}/target.tar.zst" -C "$PWD"
            fi
          '';
        in
        rustPlatform.buildRustPackage (
          {
            version = "0.1.0";
            src = self;
            inherit cargoDeps;
          }
          // cleanArgs
          // {
            KILN_CARGO_ARTIFACTS = cargoArtifacts;
            nativeBuildInputs =
              baseNativeBuildInputs
              ++ pkgs.lib.optionals reuseCargoArtifacts [
                pkgs.gnutar
                pkgs.zstd
              ]
              ++ nativeBuildInputs;
            buildInputs = baseBuildInputs ++ buildInputs;
            preBuild = restoreArtifacts + preBuild;
            passthru = passthru // {
              inherit cargoArtifacts cargoDeps;
            };
          }
        );
    in
    {
      inherit
        pkgs
        toolchain
        rustPlatform
        cargoDeps
        depsManifestSrc
        dummySrc
        cargoArtifacts
        buildWorkspacePackage
        ;
      commonArgs = {
        version = "0.1.0";
        src = self;
        inherit cargoDeps;
        nativeBuildInputs = baseNativeBuildInputs;
        buildInputs = baseBuildInputs;
      };
    };

  # Single shared build for the packages whose binaries are exposed by
  # kiln-workspace, its wrapper packages/apps, and microVM guests, plus the
  # synthetic exploration example, so bumping Kiln compiles shared crates
  # once without compiling unused workspace adapters/harnesses. Full
  # workspace test coverage stays in `workspaceCheckFor`.
  workspaceFor =
    system:
    let
      base = workspaceBaseFor system;
    in
    base.buildWorkspacePackage {
      pname = "kiln-workspace";
      cargoBuildFlags = [
        "-p"
        "onix-kiln-cli"
        "-p"
        "kiln-web-service"
        "-p"
        "kiln-fleet"
        "-p"
        "kiln-adapter-cairn"
        "-p"
        "kiln-adapter-linear"
        "-p"
        "kiln-adapter-zulip"
        "-p"
        "kiln-microvm"
        "-p"
        "kiln-adapter-github"
        "-p"
        "kiln-adapter-lattice"
        "-p"
        "kiln-adapter-gitea"
        "-p"
        "kiln-adapter-iroh"
        "-p"
        "kiln-adapter-patchgate"
        "-p"
        "kiln-radicle-ci"
        "-p"
        "kiln-hosted"
        "-p"
        "kiln-nix-store"
        "--bins"
      ];
      doCheck = false;
      postInstall = ''
        install -Dm644 config/implementation-campaign-drive.ncl \
          "$out/share/kiln/implementation-campaign-drive.ncl"
      '';
    };

  workspaceCheckFor =
    system:
    let
      base = workspaceBaseFor system;
      inherit (base) pkgs;
    in
    base.buildWorkspacePackage {
      pname = "kiln";
      # The workspace tests include kiln-fleet's dispatch tests, which
      # create and clone fixture Git repositories.
      nativeCheckInputs = [
        pkgs.git
        pkgs.jq
        pkgs.nushell
        pkgs.openssl
        pkgs.gnutar
      ];
      cargoBuildFlags = [
        "--workspace"
        "--all-targets"
      ];
      cargoTestFlags = [ "--workspace" ];
      postInstall = ''
        install -Dm644 config/implementation-campaign-drive.ncl \
          "$out/share/kiln/implementation-campaign-drive.ncl"
      '';
    };

  # r[impl kiln.implementation_qualification.real_stages]
  implementationFixturesPackageFor =
    system:
    let
      base = workspaceBaseFor system;
      inherit (base) pkgs;
    in
    base.buildWorkspacePackage {
      pname = "kiln-implementation-fixtures";
      nativeCheckInputs = [
        pkgs.git
        pkgs.jq
        pkgs.nushell
        pkgs.openssl
      ];
      buildFeatures = [
        "kiln-adapter-github/protocol-fixtures"
        "kiln-web-service/implementation-fixtures"
      ];
      cargoBuildFlags = [
        "-p"
        "kiln-adapter-github"
        "-p"
        "kiln-adapter-lattice"
        "-p"
        "kiln-adapter-cairn"
        "-p"
        "kiln-web-service"
        "--bins"
      ];
      cargoTestFlags = [
        "-p"
        "kiln-adapter-github"
        "-p"
        "kiln-adapter-lattice"
        "-p"
        "kiln-adapter-cairn"
        "-p"
        "kiln-web-service"
      ];
      postInstall = ''
        install -Dm644 config/implementation-campaign-drive.ncl \
          "$out/share/kiln/implementation-campaign-drive.ncl"
      '';
      meta.description = "Explicit local scripted implementation fixtures; no production provider fallback";
    };
in
{
  inherit
    workspaceBaseFor
    workspaceFor
    workspaceCheckFor
    implementationFixturesPackageFor
    ;
}
