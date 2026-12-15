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

      # Aspen's git tree commits historical build logs under `evidence/` and
      # `tests/fixtures/` containing literal `/nix/store/...` paths, which Nix
      # rejects inside fixed-output derivations. Cone-mode sparse checkout keeps
      # root manifests, `crates/`, `src/`, `vendor/`, and Rust test entrypoints
      # while excluding `evidence/` and `tests/fixtures/`.
      importCargoLock = pkgs.callPackage (nixpkgs + "/pkgs/build-support/rust/import-cargo-lock.nix") {
        cargo = toolchain;
        fetchgit =
          args:
          if args.url == "https://github.com/brittonr/aspen.git" then
            pkgs.fetchgit (
              args
              // {
                sparseCheckout = [
                  "crates"
                  "src"
                  "vendor"
                  "tests/content_replication"
                  "tests/executable_extent"
                  "tests/fabric_simulation_boundary"
                  "tests/outside_in"
                  "tests/job_dag_construction"
                ];
              }
            )
          else
            pkgs.fetchgit args;
      };

      # Single shared vendored Cargo dependency closure derived from Cargo.lock.
      # nixpkgs importCargoLock indexes git outputHashes by "${name}-${version}",
      # so two revisions of `content-identity-core-0.1.0` collide in its single
      # vendor directory. Keep the workspace pin (17a08318) in the primary vendor
      # dir and serve the legacy transitive pin (7f55597b, used by molten-core /
      # schema-*-core) from a dedicated sibling vendor source inside cargoDeps.
      legacyContentIdentityRev = "7f55597b5dc879b7601856e8d7fd0dbacaa2a498";
      legacyContentIdentityUrl = "https://seed.radicle.garden/zA14jhTdwST4PxPBdsryc4zS7Kpq.git";
      legacyContentIdentitySource = "git+${legacyContentIdentityUrl}?rev=${legacyContentIdentityRev}#${legacyContentIdentityRev}";
      legacyContentIdentityStanza = ''
        [[package]]
        name = "content-identity-core"
        version = "0.1.0"
        source = "${legacyContentIdentitySource}"
        dependencies = [
         "blake3",
         "serde",
        ]
      '';
      rawLockContents = builtins.readFile (root + "/Cargo.lock");
      primaryLockContents =
        builtins.replaceStrings [ legacyContentIdentityStanza ] [ "" ]
          rawLockContents;
      legacyContentIdentitySrc = pkgs.fetchgit {
        url = legacyContentIdentityUrl;
        rev = legacyContentIdentityRev;
        hash = "sha256-dwcdRV9LBJEczU9fLN6AYT7cpLcke3auJa7ffPHmoyc=";
      };
      baseCargoDeps =
        assert primaryLockContents != rawLockContents;
        importCargoLock {
          lockFileContents = primaryLockContents;
          outputHashes = {
            "artifact-binding-core-0.1.0" = "sha256-Xr7ocFkPN15XYb6NA4bv3I9Q42NvoSYtXWfsrj7I3WY=";
            "choregraph-history-0.1.0" = "sha256-KK5bBPW77NuLA5lIno+YN0kf3HhArkQCTZ2itcAd9cM=";
            "content-identity-core-0.1.0" = "sha256-A2oo93c3rYv/J3VXviVAR972/iAT3Pdw5ydMlxb0DB4=";
            "schema-identity-core-0.1.0" = "sha256-gRrLAZUz+NE17zrRLSkxKMlwOwltF4yvCK0W++V63u0=";
            "schema-migration-core-0.1.0" = "sha256-AnWxKYQTgvQwzLPMyiGmUroVNVuLos6ThjP0cGRiCcs=";
            "secret-screen-core-0.1.0" = "sha256-KPM+fdozg7pisOzvd6kyhvG/FS8IPY1KKvhI9KLAhp0=";
            "molten-core-0.1.0" = "sha256-w0SLVGSrdxKMEBunsZNyEHVoI5tPT0VbdGMO/+gZvdo=";
          };
        };
      cargoDeps =
        pkgs.runCommand "cargo-vendor-dir"
          {
            passthru = {
              lockFile = root + "/Cargo.lock";
            };
          }
          ''
            mkdir -p "$out/.cargo" "$out/extra-git-vendor"
            for entry in "${baseCargoDeps}"/*; do
              name="$(basename "$entry")"
              if [ "$name" = "Cargo.lock" ]; then
                continue
              fi
              ln -s "$entry" "$out/$name"
            done
            ln -s ${root + "/Cargo.lock"} "$out/Cargo.lock"

            cp -rL "${legacyContentIdentitySrc}" "$out/extra-git-vendor/content-identity-core-0.1.0"
            chmod -R u+w "$out/extra-git-vendor/content-identity-core-0.1.0"
            printf '{"files":{},"package":null}' > "$out/extra-git-vendor/content-identity-core-0.1.0/.cargo-checksum.json"

            cat "${baseCargoDeps}/.cargo/config.toml" > "$out/.cargo/config.toml"
            cat >> "$out/.cargo/config.toml" <<'EOF'

            [source."${legacyContentIdentitySource}"]
            git = "${legacyContentIdentityUrl}"
            rev = "${legacyContentIdentityRev}"
            replace-with = "vendored-sources-content-identity-7f55597b"

            [source.vendored-sources-content-identity-7f55597b]
            directory = "@vendor@/extra-git-vendor"
            EOF
          '';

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

      # Shared Nushell discovery of vendored crates that (transitively) depend on
      # workspace members. Their real sources import kiln-* code, so cargoArtifacts
      # must stub them exactly like workspace members and strip their artifacts.
      # Scans every vendor/**/Cargo.toml: adding a future vendored crate that
      # depends on any workspace member needs no Nix edit.
      vendorDiscoveryNu = ''
        def toml-opt [doc: record, key: string] {
          if $key in ($doc | columns) { $doc | get $key } else { null }
        }

        def manifest-package-name [manifest_path: string] {
          let doc = (try { open $manifest_path } catch { {} })
          let pkg = (toml-opt $doc "package")
          if $pkg == null { "" } else { $pkg.name? | default "" }
        }

        def manifest-dependency-names [doc: record] {
          mut containers = [$doc]
          let targets = (toml-opt $doc "target")
          if $targets != null {
            for t in ($targets | transpose key value) {
              $containers = ($containers | append $t.value)
            }
          }
          mut names = []
          for c in $containers {
            for tbl in ["dependencies" "dev-dependencies" "build-dependencies"] {
              let deps = (toml-opt $c $tbl)
              if $deps == null { continue }
              for e in ($deps | transpose key value) {
                $names = ($names | append $e.key)
                if ($e.value | describe | str starts-with "record") {
                  let renamed = ($e.value.package? | default "")
                  if ($renamed | is-not-empty) {
                    $names = ($names | append $renamed)
                  }
                }
              }
            }
          }
          $names | uniq
        }

        # Vendored (non-member) packages depending on a workspace member, closed
        # transitively over other vendored dependents.
        def discover-vendored-dependents [root: string] {
          let ws = (open ($root | path join "Cargo.toml"))
          let member_dirs = ($ws.workspace.members? | default [] | each {|m| $root | path join $m | path expand })
          mut known = ($member_dirs | each {|d| manifest-package-name ($d | path join "Cargo.toml") } | where {|n| $n | is-not-empty })

          let candidates = (
            glob $"($root)/vendor/**/Cargo.toml"
            | where {|p| not ($p | str contains "/target/") }
            | each {|p|
                let dir = ($p | path dirname | path expand)
                let doc = (try { open $p } catch { {} })
                let pkg = (toml-opt $doc "package")
                {
                  dir: $dir
                  name: (if $pkg == null { "" } else { $pkg.name? | default "" })
                  doc: $doc
                  deps: (manifest-dependency-names $doc)
                }
              }
            | where {|c| ($c.name | is-not-empty) and not ($c.dir in $member_dirs) }
          )

          mut found = []
          mut changed = true
          while $changed {
            $changed = false
            for c in $candidates {
              if ($c.name in $known) { continue }
              let snapshot = $known
              if ($c.deps | any {|d| $d in $snapshot }) {
                $known = ($known | append $c.name)
                $found = ($found | append $c)
                $changed = true
              }
            }
          }
          $found
        }
      '';

      # Pure Nushell generator creating minimal empty stub sources for every
      # workspace member declared in Cargo.toml and crates/*/Cargo.toml, and for
      # every vendored crate depending on a workspace member, so Cargo compiles
      # third-party and vendored crates without depending on real crate code.
      mkDummySrcScript = pkgs.writeText "kiln-mk-dummy-src.nu" ''
        ${vendorDiscoveryNu}

        def write-stub [path: string, content: string] {
          let parent = ($path | path dirname)
          if ($parent | is-not-empty) {
            mkdir $parent
          }
          if not ($path | path exists) {
            $content | save --force $path
          }
        }

        def stub-crate [crate_dir: string, doc: record] {
          mut bin_paths = []
          for entry in ($doc.bin? | default []) {
            let rel = ($entry.path? | default $"src/bin/($entry.name).rs")
            $bin_paths = ($bin_paths | append $rel)
            write-stub ($crate_dir | path join $rel) "fn main() {}\n"
          }

          let lib_rel = ($doc.lib?.path? | default "src/lib.rs")
          if not ($lib_rel in $bin_paths) {
            write-stub ($crate_dir | path join $lib_rel) "// dummy workspace stub for cargoArtifacts\n"
          }

          for entry in ($doc.example? | default []) {
            let rel = ($entry.path? | default $"examples/($entry.name).rs")
            write-stub ($crate_dir | path join $rel) "fn main() {}\n"
          }

          for entry in ($doc.test? | default []) {
            let rel = ($entry.path? | default $"tests/($entry.name).rs")
            write-stub ($crate_dir | path join $rel) "// dummy test stub for cargoArtifacts\n"
          }

          for entry in ($doc.bench? | default []) {
            let rel = ($entry.path? | default $"benches/($entry.name).rs")
            write-stub ($crate_dir | path join $rel) "fn main() {}\n"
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
            stub-crate $member_dir (open $manifest_path)
          }

          # Vendored crates that depend on workspace members (e.g. cairn-core
          # imports kiln-ci-core and kiln-types) must also be stubbed so
          # buildDepsOnly compiles all third-party deps without real workspace code.
          for vendored in (discover-vendored-dependents $out_dir) {
            print $"stubbing vendored workspace dependent: ($vendored.name) at ($vendored.dir)"
            let vsrc = ($vendored.dir | path join "src")
            if ($vsrc | path exists) {
              rm -rf $vsrc
            }
            stub-crate $vendored.dir $vendored.doc
          }
        }
      '';

      # Pure Nushell scrubber removing dummy workspace member and stubbed vendored
      # dependent artifacts from target/ while preserving all compiled third-party
      # and remaining vendored dependency artifacts.
      stripWorkspaceArtifactsScript = pkgs.writeText "kiln-strip-workspace-artifacts.nu" ''
        ${vendorDiscoveryNu}

        def crate-artifact-prefixes [doc: record] {
          mut prefixes = []
          let pkg_name = ($doc.package?.name? | default "")
          if ($pkg_name | is-not-empty) {
            $prefixes = ($prefixes | append $pkg_name | append ($pkg_name | str replace --all "-" "_"))
          }
          let lib_name = ($doc.lib?.name? | default "")
          if ($lib_name | is-not-empty) {
            $prefixes = ($prefixes | append $lib_name | append ($lib_name | str replace --all "-" "_"))
          }
          for entry in ($doc.bin? | default []) {
            let bin_name = ($entry.name? | default "")
            if ($bin_name | is-not-empty) {
              $prefixes = ($prefixes | append $bin_name | append ($bin_name | str replace --all "-" "_"))
            }
          }
          $prefixes
        }

        def main [workspace_dir: string, target_dir: string] {
          let ws = (open ($workspace_dir | path join "Cargo.toml"))
          let members = ($ws.workspace.members? | default [])

          mut prefixes = []
          for member in $members {
            let manifest_path = ($workspace_dir | path join $member | path join "Cargo.toml")
            if not ($manifest_path | path exists) {
              continue
            }
            $prefixes = ($prefixes | append (crate-artifact-prefixes (open $manifest_path)))
          }
          for vendored in (discover-vendored-dependents $workspace_dir) {
            $prefixes = ($prefixes | append (crate-artifact-prefixes $vendored.doc))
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

  # Focused single-package release build over the SAME shared cargoArtifacts as
  # `workspaceFor`, so wrapper packages compile only the crate closure they
  # expose instead of every workspace binary.
  # r[impl kiln.build.modular_flake_cache]
  workspacePackageFor =
    system:
    {
      pname,
      package,
      binFlags,
      installCampaignDrive ? false,
    }:
    let
      base = workspaceBaseFor system;
    in
    base.buildWorkspacePackage {
      inherit pname;
      cargoBuildFlags = [
        "-p"
        package
      ]
      ++ binFlags;
      doCheck = false;
      postInstall = base.pkgs.lib.optionalString installCampaignDrive ''
        install -Dm644 config/implementation-campaign-drive.ncl \
          "$out/share/kiln/implementation-campaign-drive.ncl"
      '';
    };

  # kiln-fleet binary only.
  workspaceFleetFor =
    system:
    workspacePackageFor system {
      pname = "kiln-fleet";
      package = "kiln-fleet";
      binFlags = [
        "--bin"
        "kiln-fleet"
      ];
    };

  # kiln-web-service binary only (plus the campaign drive config it ships).
  workspaceWebServiceFor =
    system:
    workspacePackageFor system {
      pname = "kiln-web-service";
      package = "kiln-web-service";
      binFlags = [ "--bins" ];
      installCampaignDrive = true;
    };

  # onix-kiln-cli binaries: kiln, onix-deploy, onix-worktree-gc, kiln-hot-ship, ...
  workspaceCliFor =
    system:
    workspacePackageFor system {
      pname = "kiln-cli";
      package = "onix-kiln-cli";
      binFlags = [ "--bins" ];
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
    workspaceFleetFor
    workspaceWebServiceFor
    workspaceCliFor
    implementationFixturesPackageFor
    ;
}
