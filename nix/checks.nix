# Flake `checks` output set combining cached workspace checks, cohort gates,
# Octet lints, Nickel contract verification, and Lattice wave workflow gates.
# r[impl kiln.build.modular_flake_cache]
{
  self,
  root,
  cairn,
  nix-eval-jobs,
  eachSystem,
  cohorts,
  rustArtifacts,
  guests,
  runtimes,
  packageDefs,
  latticeWorkflows,
  mantlepkgsBridge,
}:
let
  inherit (cohorts)
    cairnGateSource
    cairnGateRevision
    mantleBuildSource
    mantleBuildRevision
    nixEvalJobsPackageFor
    nixEvalJobsCohortManifestFor
    secretspecPackageFor
    pijulCohortSourceFor
    pijulCohortPackageFor
    bombadilPackageFor
    ;
  inherit (rustArtifacts)
    workspaceBaseFor
    workspaceCheckFor
    ;
  inherit (guests) microvmGuestSurfaceFor;
  inherit (runtimes)
    kilnAspenHostPackageFor
    kilnMigrationBridgePackageFor
    kilnRadicleNixProviderPackageFor
    ;
  inherit (packageDefs)
    packageFor
    webServicePackageFor
    onixWorktreeGcPackageFor
    onixDeployPackageFor
    ;
  inherit (latticeWorkflows) waveWorkflowsCheckFor;
  inherit (mantlepkgsBridge) mantlepkgsCheckFor;
in
eachSystem (
  system:
  let
    base = workspaceBaseFor system;
    inherit (base)
      pkgs
      toolchain
      rustPlatform
      buildWorkspacePackage
      ;
    # Upstream Radicle 0.25.1's isolated helper cohort: the minimal profile of
    # the same Rust 1.97.1 release that rust-toolchain.toml pins for core.
    radiclePatchToolchain = pkgs.rust-bin.stable."1.97.1".minimal;
    radiclePatchRustPlatform = pkgs.makeRustPlatform {
      cargo = radiclePatchToolchain;
      rustc = radiclePatchToolchain;
    };
    package = workspaceCheckFor system;
    hostPackage = kilnAspenHostPackageFor system;
    migrationBridgePackage = kilnMigrationBridgePackageFor system;
    radicleNixProviderPackage = kilnRadicleNixProviderPackageFor system;

    nixEvalWorkerCount = 1;
    nixEvalMemoryMebibytes = 512;
    nixEvalExpectedRecordCount = 3;
    nixEvalExpectedRootCount = 2;
    nixEvalOnixRecordCount = 1;
    pijulSupported = system == "x86_64-linux";
    copySource = ''
      cp -r ${self} source
      chmod -R u+w source
      cd source
    '';

    octetChecks = import ./checks-octet.nix {
      inherit
        self
        root
        system
        pkgs
        cohorts
        ;
    };
    nickelChecks = import ./checks-nickel.nix {
      inherit
        self
        system
        pkgs
        cohorts
        copySource
        ;
    };
  in
  {
    inherit package;
    # The checked-in inventory is x86_64 guest-cohort evidence.
  }
  // pkgs.lib.optionalAttrs (system == "x86_64-linux") {
    # r[verify kiln.hosted.microvm.guest_surface.scenario.absent] r[verify kiln.hosted.microvm.guest_surface.scenario.violation]
    microvm-guest-surface = microvmGuestSurfaceFor system "firecracker";
  }
  // octetChecks
  // nickelChecks
  // {
    tests = package;
    boundaries = package;
    runtime-independence = package;

    # Executable repository invariants and contract conformance suite.
    conformance = buildWorkspacePackage {
      pname = "kiln-conformance";
      buildPhase = ''
        runHook preBuild
        cargo test --locked -p kiln-conformance --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    # Wrapper PATH hygiene ratchet: onix-deploy and onix-worktree-gc must append
    # (--suffix) their pinned tool closures so the host's nix/git/ssh always win.
    # A `--prefix PATH` regression (pinned pkgs.nix 2.34 shadowing host nix 2.36
    # and breaking builtins.wasm) fails the build here.
    wrapper-path-hygiene =
      let
        wrappers = [
          {
            name = "onix-deploy";
            package = onixDeployPackageFor system;
            requiredFallbacks = [
              pkgs.nix
              pkgs.git
              pkgs.openssh
              pkgs.coreutils
            ];
          }
          {
            name = "onix-worktree-gc";
            package = onixWorktreeGcPackageFor system;
            requiredFallbacks = [
              pkgs.git
              pkgs.coreutils
            ];
          }
        ];
        wrapperSpecs = builtins.toJSON (
          map (w: {
            inherit (w) name;
            path = "${w.package}/bin/${w.name}";
            fallbacks = map (p: pkgs.lib.makeBinPath [ p ]) w.requiredFallbacks;
          }) wrappers
        );
        hygieneScript = pkgs.writeText "wrapper-path-hygiene.nu" ''
          def main [specs_json: string] {
            mut failures = []
            for spec in ($specs_json | from json) {
              let text = (open --raw $spec.path)
              # makeWrapper emits one `PATH=...` assignment per pinned directory
              # list: --suffix writes PATH=$PATH'<dirs>', --prefix writes
              # PATH='<dirs>'$PATH. Normalisation lines never mention a store path.
              let path_lines = (
                $text
                | lines
                | each {|l| $l | str trim }
                | where {|l| ($l | str starts-with "PATH=") and ($l | str contains "/nix/store/") }
              )
              if ($path_lines | is-empty) {
                $failures = ($failures | append $"($spec.name): wrapper does not set PATH")
              }
              for line in $path_lines {
                if not ($line | str starts-with "PATH=$PATH") {
                  $failures = ($failures | append $"($spec.name): PATH is not suffix-only \(prepends pinned tools ahead of host PATH\): ($line)")
                }
              }
              for dir in $spec.fallbacks {
                let present = ($path_lines | any {|l| $l | str contains $dir })
                if not $present {
                  $failures = ($failures | append $"($spec.name): missing pinned fallback ($dir)")
                }
              }
            }
            if ($failures | is-not-empty) {
              $failures | each {|f| print --stderr $f } | ignore
              error make { msg: "wrapper-path-hygiene failed: host PATH must precede pinned tool closures" }
            }
            print "wrapper-path-hygiene: all wrappers use suffix PATH"
          }
        '';
      in
      pkgs.runCommand "wrapper-path-hygiene" { nativeBuildInputs = [ pkgs.nushell ]; } ''
        nu ${hygieneScript} ${pkgs.lib.escapeShellArg wrapperSpecs}
        touch "$out"
      '';

    # Lattice verification wave orchestration workflows (zero Python/POSIX).
    # r[impl kiln.build.modular_flake_cache]
    lattice-wave-workflows = waveWorkflowsCheckFor system;

    # r[verify kiln.web.deploy.install.scenario.install] r[verify kiln.web.deploy.install.scenario.denied]
    # r[verify kiln.web.deploy.runtime.scenario.ready] r[verify kiln.web.deploy.runtime.scenario.denied]
    # r[impl kiln.web.deploy.evidence]
    web-service-deployment = import (root + "/checks/web-service-deployment.nix") {
      inherit pkgs;
      package = webServicePackageFor system;
    };

    format = pkgs.runCommand "kiln-format" { nativeBuildInputs = [ toolchain ]; } ''
      ${copySource}
      # Check every member and local path dependency. Pinned producer
      # trees disable formatting through their own rustfmt configuration.
      cargo fmt --all -- --check
      touch "$out"
    '';

    # Clippy from the pinned toolchain, warnings denied, over every target,
    # reusing shared cargoArtifacts.
    # r[verify kiln.toolchain.gates] r[verify kiln.toolchain.gates.scenario.lint]
    clippy = buildWorkspacePackage {
      pname = "kiln-clippy";
      nativeBuildInputs = [ toolchain ];
      buildPhase = ''
        runHook preBuild
        cargo clippy --workspace --all-targets --all-features -- -D warnings
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    # r[impl kiln.radicle.canonical.provenance] r[impl kiln.radicle.canonical.rail]
    # r[verify kiln.radicle.canonical.rail.scenario.tests]
    # r[verify kiln.radicle.canonical.provenance.scenario.refresh]
    # Vendored heartwood canonical computation: its own workspace, exact
    # upstream files plus documented shims, and its own lock file.
    heartwood-canonical = rustPlatform.buildRustPackage {
      pname = "heartwood-canonical";
      version = "0.1.0";
      src = root + "/vendor/heartwood-canonical";
      cargoLock.lockFile = root + "/vendor/heartwood-canonical/Cargo.lock";
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];
      buildInputs = [
        pkgs.zlib
        pkgs.openssl
      ];
      doCheck = true;
    };

    github-protocol-fixtures = buildWorkspacePackage {
      pname = "kiln-github-protocol-fixtures";
      nativeBuildInputs = [
        pkgs.nickel
        pkgs.git
        pkgs.b3sum
      ];
      buildPhase = ''
        runHook preBuild
        nickel export --format json fixtures/github/service-profile.ncl > github-service.json
        nickel export --format json fixtures/github/job-profile.ncl > github-job.json
        cargo test --locked -p kiln-adapter-github --features protocol-fixtures --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    gitea-protocol-fixtures = buildWorkspacePackage {
      pname = "kiln-gitea-protocol-fixtures";
      nativeBuildInputs = [
        pkgs.nickel
        pkgs.git
        pkgs.b3sum
      ];
      buildPhase = ''
        runHook preBuild
        nickel export --format json fixtures/gitea/service-profile.ncl > gitea-service.json
        nickel export --format json fixtures/gitea/job-profile.ncl > gitea-job.json
        cargo test --locked -p kiln-adapter-gitea --features protocol-fixtures --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    kiln-radicle-nix-provider-package = radicleNixProviderPackage;

    pijul-native-fixtures =
      if pijulSupported then
        buildWorkspacePackage {
          pname = "kiln-pijul-native-fixtures";
          buildPhase = ''
            runHook preBuild
            export KILN_PIJUL_EXE=${pijulCohortPackageFor system}/bin/pijul
            cargo test -p kiln-adapter-pijul --features native-fixtures --tests --offline
            runHook postBuild
          '';
          doCheck = false;
          installPhase = ''
            touch "$out"
          '';
        }
      else
        pkgs.runCommand "kiln-pijul-native-fixtures-unsupported" { } ''
          touch "$out"
        '';

    # Change-ID intake over fixture repositories built by the pinned jj.
    # r[verify kiln.review.jj_intake.read_only]
    jj-native-fixtures = buildWorkspacePackage {
      pname = "kiln-jj-native-fixtures";
      buildPhase = ''
        runHook preBuild
        export KILN_JJ_EXE=${pkgs.jujutsu}/bin/jj
        cargo test -p kiln-adapter-jj --features jj-fixtures --offline
        cargo test -p kiln-web-service --features jj-fixtures --lib jj_intake --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    # Planned build-input views built by the pinned Cargo toolchain.
    # r[verify kiln.source.projection.build_inputs.scenario.qualified]
    build-input-fixtures = buildWorkspacePackage {
      pname = "kiln-build-input-fixtures";
      buildPhase = ''
        runHook preBuild
        KILN_CARGO_EXE=$(command -v cargo)
        export KILN_CARGO_EXE
        cargo test -p kiln-web-service --features build-input-fixtures --test build_input_qualification --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    # Exact Git acquisition (SHA-1 and SHA-256) and the loopback spindle flow.
    # r[verify kiln.tangled.source]
    tangled-git-fixtures = buildWorkspacePackage {
      pname = "kiln-tangled-git-fixtures";
      buildPhase = ''
        runHook preBuild
        export KILN_GIT_EXE=${pkgs.git}/bin/git
        cargo test -p kiln-adapter-tangled --features git-fixtures --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    pijul-cohort =
      if pijulSupported then
        pkgs.runCommand "kiln-pijul-cohort"
          {
            nativeBuildInputs = [
              pkgs.b3sum
              pkgs.coreutils
              pkgs.gnutar
              pkgs.gzip
            ];
          }
          ''
            source=${pijulCohortSourceFor system}
            executable=${pijulCohortPackageFor system}/bin/pijul
            lock_context_lines=2
            test "$(sha256sum "$source" | cut -d ' ' -f 1)" = \
              '8a4fc27aa81ee061310d57fce2df9cc45f3149ddb00bdfab2b816beb0359b13d'
            test "$executable" = \
              '/nix/store/wlm2nasarbcaji3y0v4gz39ckvqdmhgn-pijul-1.0.0-beta.11/bin/pijul'
            test "$(b3sum --no-names "$executable")" = \
              '22cf118c9ccb841a758b9d04a4724cf5e277273a44d47eb7f9d47d2fd43cb182'
            test "$($executable --version)" = 'pijul 1.0.0-beta.11'
            tar -xOf "$source" pijul-1.0.0-beta.11/Cargo.lock > producer-Cargo.lock
            grep -A "$lock_context_lines" -F 'name = "libpijul"' producer-Cargo.lock | \
              grep -F 'version = "1.0.0-beta.11"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "pijul-repository"' producer-Cargo.lock | \
              grep -F 'version = "1.0.0-beta.10"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "sanakirja"' producer-Cargo.lock | \
              grep -F 'version = "2.0.0-beta"' >/dev/null
            b3sum --no-names "$executable" > "$out"
          ''
      else
        pkgs.runCommand "kiln-pijul-cohort-unsupported" { } ''
          touch "$out"
        '';

    nix-eval-fixture-process = buildWorkspacePackage {
      pname = "kiln-nix-eval-fixture-process";
      buildPhase = ''
        runHook preBuild
        cargo test -p kiln-adapter-nix-eval --features fixture-process --test fixture_process --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    nix-build-adapter-fixtures = buildWorkspacePackage {
      pname = "kiln-nix-build-adapter-fixtures";
      buildPhase = ''
        runHook preBuild
        cargo test -p kiln-nix-store --offline
        cargo test -p kiln-adapter-nix --offline
        cargo test -p kiln-nix-build --offline
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    nix-build-adapter-cohort =
      pkgs.runCommand "kiln-nix-build-adapter-cohort"
        {
          nativeBuildInputs = [
            pkgs.b3sum
            pkgs.coreutils
            pkgs.nix
          ];
        }
        ''
          test '${pkgs.nix}/bin/nix' = \
            '/nix/store/g1k5iczz0l8i8d7kk5bk8rwv139g3l02-nix-2.34.8/bin/nix'
          test '${pkgs.nix}/bin/nix-store' = \
            '/nix/store/g1k5iczz0l8i8d7kk5bk8rwv139g3l02-nix-2.34.8/bin/nix-store'
          test "$(b3sum --no-names ${pkgs.nix}/bin/nix)" = \
            '82a5990db42a7f104b2c6eb17edf840ac9a7ad04936c8ab2630cc766e929f852'
          test "$(b3sum --no-names ${pkgs.nix}/bin/nix-store)" = \
            '82a5990db42a7f104b2c6eb17edf840ac9a7ad04936c8ab2630cc766e929f852'
          test "$(${pkgs.nix}/bin/nix --version 2>/dev/null)" = 'nix (Nix) 2.34.8'
          touch "$out"
        '';

    no-std = buildWorkspacePackage {
      pname = "kiln-no-std";
      cargoBuildFlags = [
        "-p"
        "onix-kiln-core"
        "-p"
        "kiln-observe-core"
        "-p"
        "kiln-radicle-source-contract"
        "--target=wasm32-unknown-unknown"
      ];
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    kiln-aspen-host-package = hostPackage;
    kiln-migration-bridge-package = migrationBridgePackage;

    radicle-source-contract-fixtures = buildWorkspacePackage {
      pname = "kiln-radicle-source-contract-fixtures";
      nativeBuildInputs = [ pkgs.coreutils ];
      buildPhase = ''
        runHook preBuild
        cargo test -p kiln-radicle-source-contract --offline
        cargo run -q -p kiln-radicle-source-contract --example emit-fixtures --offline > generated.json
        cmp generated.json fixtures/radicle-source-contract/producer/fixtures-v1.json
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    # Property-based terminal rail for the CLI. The
    # tool is separately executed and never linked into a Kiln package.
    bombadil =
      pkgs.runCommand "kiln-bombadil" { nativeBuildInputs = [ (bombadilPackageFor system) ]; }
        ''
          ${copySource}
          export HOME="$PWD/home"
          mkdir -p "$HOME" traces
          bombadil terminal test \
            --specification checks/bombadil/kiln-cli-demo.spec.ts \
            --rows 200 --columns 160 --time-limit 60s \
            --output-path "$PWD/traces/kiln-cli-demo" --output-path-overwrite \
            -- ${packageFor system}/bin/kiln demo
          bombadil terminal test \
            --specification checks/bombadil/kiln-cli-evidence.spec.ts \
            --rows 200 --columns 160 --time-limit 60s \
            --output-path "$PWD/traces/kiln-cli-evidence" --output-path-overwrite \
            -- ${packageFor system}/bin/kiln evidence \
            checks/bombadil/evidence-input.json \
            "$PWD/kiln-cli-evidence.json"
          bombadil terminal test \
            --specification checks/bombadil/kiln-cli-evidence-rejected.spec.ts \
            --rows 200 --columns 160 --time-limit 60s \
            --output-path "$PWD/traces/kiln-cli-evidence-rejected" --output-path-overwrite \
            -- ${packageFor system}/bin/kiln evidence \
            checks/bombadil/evidence-malformed.json \
            "$PWD/kiln-cli-evidence-rejected.json"
          cp -r traces "$out"
        '';

    # The imported contract library moves with Cairn; the reviewed gate
    # executable cohort stays at 15f00875, so its wire fixtures and
    # contract must remain byte-identical in the newer import.
    cairn-gate-cohort = pkgs.runCommand "kiln-cairn-gate-cohort" { } ''
      test '${cairnGateRevision}' = 'ea31209158db4774216f438bc876a8aeefb26009'
      test '${cairn.rev}' = '${cairnGateRevision}'
      cmp ${cairnGateSource}/fixtures/cairn-gate-contract/producer/fixtures-v1.json \
        ${self}/fixtures/cairn/gate-contract/15f00875562025e7ea7e0d1f4af24d1a2e2ac06f/producer-fixtures-v1.json
      cmp ${cairnGateSource}/contracts/cairn-gate-contract.ncl \
        ${self}/fixtures/cairn/gate-contract/15f00875562025e7ea7e0d1f4af24d1a2e2ac06f/contract.ncl
      touch "$out"
    '';

    mantle-build-cohort =
      pkgs.runCommand "kiln-mantle-build-cohort"
        {
          nativeBuildInputs = [
            pkgs.b3sum
            pkgs.jq
            pkgs.nickel
          ];
        }
        ''
          test '${mantleBuildRevision}' = 'd75158b00b080535f2ffea12430665ca3d57ea82'
          nickel export ${self}/fixtures/mantle/build-contract/d75158b00b080535f2ffea12430665ca3d57ea82/source.ncl \
            | jq -e --arg revision '${mantleBuildRevision}' '.revision == $revision' >/dev/null
          nickel export ${self}/config/mantle-build-profile.ncl \
            | jq -e --arg revision '${mantleBuildRevision}' '.profile.revision == $revision' >/dev/null
          nickel export ${self}/config/stack-profiles.ncl \
            | jq -e --arg revision '${mantleBuildRevision}' \
              'any(.. | objects; (.id? == "mantle-build-v1") and (.source_revision == $revision))' >/dev/null
          cmp ${mantleBuildSource}/fixtures/mantle-build-contract/producer/fixtures-v1.json \
            ${self}/fixtures/mantle/build-contract/d75158b00b080535f2ffea12430665ca3d57ea82/producer-fixtures-v1.json
          cmp ${mantleBuildSource}/contracts/mantle-build-contract.ncl \
            ${self}/fixtures/mantle/build-contract/d75158b00b080535f2ffea12430665ca3d57ea82/contract.ncl
          test "$(b3sum --no-names ${self}/config/fixtures/mantle-build-plan.ncl)" = \
            '2a44f29408b31e620e9247134f0b7b8d55012c8ae286de29199eecef33e10473'
          test "$(b3sum --no-names ${self}/config/fixtures/mantle-build-policy.ncl)" = \
            '6a094f32254723850459379582ef03c8d2dad65c25326ca526ba3fe62aa9d726'
          test "$(b3sum --no-names ${self}/config/fixtures/mantle-build-worker.ncl)" = \
            '6f66ef1d446ead1d87f37176335a3876e6c98af108febf4ec98600b3a91a8d4e'
          test "$(b3sum --no-names ${self}/config/fixtures/mantle-store-identity.json)" = \
            '4bd89c0869c39e8d17e5a6799f977bdac78bbc72c93d7b97cb8348b5d3f69b57'
          touch "$out"
        '';

    nix-eval-jobs-cohort =
      if system == "x86_64-linux" then
        pkgs.runCommand "kiln-nix-eval-jobs-cohort"
          {
            nativeBuildInputs = [
              (nixEvalJobsPackageFor system)
              pkgs.b3sum
              pkgs.coreutils
              pkgs.gnugrep
              pkgs.nix
            ];
          }
          ''
            test '${nix-eval-jobs.rev}' = 'a0cd02231c58974a6b5aaa3712069b071047162e'
            executable=${nixEvalJobsPackageFor system}/bin/nix-eval-jobs
            manifest=${nixEvalJobsCohortManifestFor system}
            test "$executable" = \
              '/nix/store/bcv7hkwwpmfjmvxh6i106gdwr956svsp-nix-eval-jobs-2.35.0/bin/nix-eval-jobs'
            test "$manifest" = \
              '/nix/store/wasviibxqrxh6h8wckaifm2s6lancgpn-kiln-nix-eval-jobs-cohort.json'
            test "$(b3sum --no-names "$executable")" = \
              'dc42bc0e330c598ec93c2361afbb493417fa5c3364722897bd156d3f2ba9c063'
            test "$(b3sum --no-names "$manifest")" = \
              '102b4af9a753d00dfb6489e1593dd4b9ac8ffe9eed42518705329c6018e63c31'
            grep -F '"nix_version":"2.35.2"' "$manifest" >/dev/null
            grep -F '"nix_revision":"aa2613fa02ca6199fe0ebf61a0f7f6d781d32a47"' "$manifest" >/dev/null

            export HOME=$TMPDIR/home
            export NIX_STATE_DIR=$TMPDIR/nix-state
            export NIX_STORE_DIR=$TMPDIR/nix-store
            export NIX_DATA_DIR=$TMPDIR/nix-data
            export NIX_LOG_DIR=$TMPDIR/nix-log
            export NIX_CONF_DIR=$TMPDIR/nix-conf
            mkdir -p "$HOME" "$NIX_STATE_DIR" "$NIX_STORE_DIR" "$NIX_DATA_DIR" "$NIX_LOG_DIR" "$NIX_CONF_DIR" roots roots-onix
            cp -r ${self}/fixtures/nix-eval-jobs/cohort/a0cd02231c58974a6b5aaa3712069b071047162e/jobset jobset
            chmod -R u+w jobset
            cat > "$NIX_CONF_DIR/nix.conf" <<'EOF'
            experimental-features = nix-command flakes
            accept-flake-config = false
            flake-registry =
            substituters =
            sandbox = false
            EOF

            "$executable" \
              --gc-roots-dir roots \
              --workers ${toString nixEvalWorkerCount} \
              --max-memory-size ${toString nixEvalMemoryMebibytes} \
              --extra-experimental-features 'nix-command flakes' \
              --meta \
              --show-input-drvs \
              --check-cache-status \
              --flake "$PWD/jobset#jobs" \
              > producer.jsonl
            test "$(wc -l < producer.jsonl)" -eq ${toString nixEvalExpectedRecordCount}
            test "$(find roots -mindepth 1 -maxdepth 1 | wc -l)" -eq ${toString nixEvalExpectedRootCount}
            grep -F '"attr":"job-a"' producer.jsonl >/dev/null
            grep -F '"attr":"job-b"' producer.jsonl >/dev/null
            grep -F '"attr":"broken"' producer.jsonl >/dev/null
            grep -F '"cacheStatus":"notBuilt"' producer.jsonl >/dev/null
            grep -F '"inputDrvs"' producer.jsonl >/dev/null

            "$executable" \
              --gc-roots-dir roots-onix \
              --workers ${toString nixEvalWorkerCount} \
              --max-memory-size ${toString nixEvalMemoryMebibytes} \
              --extra-experimental-features 'nix-command flakes' \
              --meta \
              --show-input-drvs \
              --check-cache-status \
              --flake "$PWD/jobset#onix-only" \
              > onix.jsonl
            test "$(wc -l < onix.jsonl)" -eq ${toString nixEvalOnixRecordCount}
            grep -F '"attr":"unsupported"' onix.jsonl >/dev/null
            grep -F "attribute 'wasm' missing" onix.jsonl >/dev/null
            touch "$out"
          ''
      else
        pkgs.runCommand "kiln-nix-eval-jobs-cohort-unsupported" { } ''
          touch "$out"
        '';

    radicle-source-native-fixtures =
      if system == "x86_64-linux" then
        buildWorkspacePackage {
          pname = "kiln-radicle-source-native-fixtures";
          buildPhase = ''
            runHook preBuild
            cargo test -p kiln-adapter-radicle --features source-native-fixtures --test source_native --offline
            runHook postBuild
          '';
          doCheck = false;
          installPhase = ''
            touch "$out"
          '';
        }
      else
        pkgs.runCommand "kiln-radicle-source-native-fixtures-unsupported" { } ''
          touch "$out"
        '';

    radicle-status-native-fixtures =
      if system == "x86_64-linux" then
        buildWorkspacePackage {
          pname = "kiln-radicle-status-native-fixtures";
          buildPhase = ''
            runHook preBuild
            cargo test -p kiln-adapter-radicle --features status-native-fixtures --test status_native --offline
            runHook postBuild
          '';
          doCheck = false;
          installPhase = ''
            touch "$out"
          '';
        }
      else
        pkgs.runCommand "kiln-radicle-status-native-fixtures-unsupported" { } ''
          touch "$out"
        '';

    # r[impl kiln.web.http_contract.drift]
    http-contract-drift =
      let
        tool = rustPlatform.buildRustPackage {
          pname = "kiln-http-contract-drift";
          version = "0.1.0";
          src = root + "/tools/http-contract-drift";
          cargoLock = {
            lockFile = root + "/tools/http-contract-drift/Cargo.lock";
            allowBuiltinFetchGit = true;
          };
          doCheck = true;
        };
      in
      pkgs.runCommand "kiln-http-contract-drift-check"
        {
          nativeBuildInputs = [ tool ];
        }
        ''
          set -eu
          contract=${root + "/contracts/http-api"}
          kiln-http-contract-drift "$contract/baseline/openapi.json" "$contract/openapi.json" > baseline.out
          grep -q '^decision=pass version_changed=false$' baseline.out
          for fixture in trivial versioned-incompatible; do
            kiln-http-contract-drift "$contract/fixtures/$fixture/baseline.json" "$contract/fixtures/$fixture/current.json" > "$fixture.out"
            if test "$fixture" = trivial; then
              grep -q '^Trivial ' "$fixture.out"
              grep -q '^decision=pass version_changed=false$' "$fixture.out"
            else
              grep -q -E '^(BackwardIncompatible|ForwardIncompatible|Incompatible) ' "$fixture.out"
              grep -q '^decision=pass version_changed=true$' "$fixture.out"
            fi
          done
          for fixture in incompatible unhandled; do
            if kiln-http-contract-drift "$contract/fixtures/$fixture/baseline.json" "$contract/fixtures/$fixture/current.json" > "$fixture.out"; then
              status=0
            else
              status=$?
            fi
            test "$status" -eq 1
            grep -q '^decision=fail version_changed=false$' "$fixture.out"
            if test "$fixture" = unhandled; then
              grep -q '^Unhandled ' "$fixture.out"
            else
              grep -q -E '^(BackwardIncompatible|ForwardIncompatible|Incompatible) ' "$fixture.out"
            fi
          done
          touch "$out"
        '';

    # r[impl kiln.radicle.mutation_conformance]
    radicle-mutation-native-fixtures =
      if system == "x86_64-linux" then
        radiclePatchRustPlatform.buildRustPackage {
          pname = "kiln-radicle-mutation-native-fixtures";
          version = "0.1.0";
          src = root + "/tools/radicle-patch";
          cargoLock = {
            lockFile = root + "/tools/radicle-patch/Cargo.lock";
          };
          nativeBuildInputs = [
            pkgs.cmake
            pkgs.git
            pkgs.pkg-config
          ];
          buildInputs = [
            pkgs.openssl
            pkgs.zlib
          ];
          buildPhase = ''
            runHook preBuild
            cargo test --locked --offline
            runHook postBuild
          '';
          doCheck = false;
          installPhase = ''
            touch "$out"
          '';
        }
      else
        pkgs.runCommand "kiln-radicle-mutation-native-fixtures-unsupported" { } ''
          touch "$out"
        '';

    radicle-status-cohort =
      if system == "x86_64-linux" then
        pkgs.runCommand "kiln-radicle-status-cohort"
          {
            nativeBuildInputs = [
              (secretspecPackageFor system)
              pkgs.b3sum
              pkgs.gnugrep
            ];
          }
          ''
            executable=${secretspecPackageFor system}/bin/secretspec
            lock_context_lines=3
            test "$executable" = \
              '/nix/store/a9hlwn1m4p0pi17yif3aa3ak2d0majz5-secretspec-0.19.0/bin/secretspec'
            test "$($executable --version)" = 'secretspec 0.19.0'
            test "$(b3sum --no-names "$executable")" = \
              'c15ea6408e2ff98fd976507a2ae5bec3cb99ef5580ce7342ba92eb465d9b28a6'
            grep -A "$lock_context_lines" -F 'name = "radicle-cob"' ${self}/Cargo.lock | \
              grep -F 'version = "0.21.1"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "radicle-core"' ${self}/Cargo.lock | \
              grep -F 'version = "0.4.1"' >/dev/null
            grep -F 'radicle-core = { version = "=0.4.1", default-features = false, features = ["std", "git2", "serde"] }' ${self}/Cargo.toml >/dev/null
            grep -F '0a5924dd2092243a0fe5df94d43008f0402e46f6' ${self}/config/radicle-source-profile.ncl >/dev/null
            grep -A "$lock_context_lines" -F 'name = "radicle-crypto"' ${self}/Cargo.lock | \
              grep -F 'version = "0.19.0"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "radicle-oid"' ${self}/Cargo.lock | \
              grep -F 'version = "0.2.2"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "radicle-git-ref-format"' ${self}/Cargo.lock | \
              grep -F 'version = "0.2.0"' >/dev/null
            grep -A "$lock_context_lines" -F 'name = "git2"' ${self}/Cargo.lock | \
              grep -F 'version = "0.21.0"' >/dev/null
            if grep -F 'name = "radicle"' ${self}/Cargo.lock >/dev/null; then
              echo 'full Radicle runtime entered the status cohort' >&2
              exit 1
            fi
            touch "$out"
          ''
      else
        pkgs.runCommand "kiln-radicle-status-cohort-unsupported" { } ''
          touch "$out"
        '';

    radicle-status-boundaries = buildWorkspacePackage {
      pname = "kiln-radicle-status-boundaries";
      reuseCargoArtifacts = false;
      buildPhase = ''
        runHook preBuild
        cargo tree -p onix-kiln-core --edges normal > core-tree.txt
        cargo tree -p kiln-standalone --edges normal > standalone-tree.txt
        cargo tree -p kiln-radicle-source-contract --edges normal | tail -n +2 > source-contract-tree.txt
        if grep -E 'radicle|secretspec' core-tree.txt standalone-tree.txt >/dev/null; then
          echo 'Radicle or SecretSpec entered a runtime-independent crate' >&2
          exit 1
        fi
        if grep -E 'git2|rusqlite|bounded-exec|radicle-(cob|core|crypto|git|oid)|kiln-(core|provider-api|codec)' source-contract-tree.txt >/dev/null; then
          echo 'Provider runtime dependency entered the Radicle source contract' >&2
          exit 1
        fi
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    celld-boundaries = buildWorkspacePackage {
      pname = "kiln-celld-boundaries";
      reuseCargoArtifacts = false;
      nativeBuildInputs = [ pkgs.nushell ];
      buildPhase = ''
        runHook preBuild
        nu tests/celld-boundaries.nu
        runHook postBuild
      '';
      doCheck = false;
      installPhase = ''
        touch "$out"
      '';
    };

    release-evidence =
      pkgs.runCommand "kiln-release-evidence"
        {
          nativeBuildInputs = [
            package
            pkgs.nickel
          ];
        }
        ''
          ${copySource}
          nickel export evidence/release-input.ncl --format json > release-input.json
          kiln evidence release-input.json release-evidence.json >/dev/null
          cmp release-evidence.json evidence/release-evidence.json
          touch "$out"
        '';

    nixos-module-worker-daemon =
      let
        inherit (pkgs) lib;
        stubPkg = pkgs.emptyDirectory;
        validHex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        validDevHex = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

        baseTestConfig = {
          nixpkgs.pkgs = pkgs;
          system.stateVersion = "24.11";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/null";
            fsType = "ext4";
          };
        };

        evalWorker =
          cfg:
          import (pkgs.path + "/nixos/lib/eval-config.nix") {
            inherit system;
            modules = [
              ./modules/worker-daemon.nix
              baseTestConfig
              {
                services.kiln.workerDaemon = cfg;
              }
            ];
          };

        failedAssertions =
          evaled: map (a: a.message) (builtins.filter (a: !a.assertion) evaled.config.assertions);

        hasFailure = evaled: substr: builtins.any (msg: lib.hasInfix substr msg) (failedAssertions evaled);

        # Positive case 1: minimal defaults
        minimal = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
        };
        minSvc = minimal.config.systemd.services.kiln-worker-daemon;
        minExec = minSvc.serviceConfig.ExecStart;

        # Positive case 2: full options with shadow publication and tokenFile via LoadCredential
        full = evalWorker {
          enable = true;
          package = stubPkg;
          user = "ci-runner";
          group = "ci-runner";
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          pollMs = 5000;
          maxJobs = 10;
          stateDirectory = "kiln-worker-custom";
          extraReadWritePaths = [ "/var/cache/kiln-worker" ];
          gracefulShutdownSeconds = 90;
          shadowPublication = {
            enable = true;
            repository = "OnixResearch/kiln";
            developerProfilePath = "/etc/kiln/developer.json";
            developerIdentity = validDevHex;
            tokenFile = "/run/secrets/kiln-github-token";
          };
        };
        fullSvc = full.config.systemd.services.kiln-worker-daemon;
        fullExec = fullSvc.serviceConfig.ExecStart;

        # Positive case 3: shadow publication without tokenFile
        shadowNoToken = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          shadowPublication = {
            enable = true;
            repository = "OnixResearch/kiln";
            developerProfilePath = "/etc/kiln/developer.json";
            developerIdentity = validDevHex;
          };
        };
        shadowNoTokenSvc = shadowNoToken.config.systemd.services.kiln-worker-daemon;

        # Positive case 4: imported through nixosModules.default (and space escaping)
        viaDefault = import (pkgs.path + "/nixos/lib/eval-config.nix") {
          inherit system;
          modules = [
            self.nixosModules.default
            baseTestConfig
            {
              services.kiln.workerDaemon = {
                enable = true;
                package = stubPkg;
                profilePath = "/etc/kiln/worker %1.json";
                identity = validHex;
              };
            }
          ];
        };

        # Negative cases
        badRelProfile = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "relative/worker.json";
          identity = validHex;
        };
        badIdentityShort = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = "deadbeef";
        };
        badIdentityUpper = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = "0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef";
        };
        badEmptyUser = evalWorker {
          enable = true;
          package = stubPkg;
          user = "";
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
        };
        badPollMs = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          pollMs = 3600001;
        };
        badExtraRwPath = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          extraReadWritePaths = [ "relative/cache" ];
        };
        badShadowRepo = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          shadowPublication = {
            enable = true;
            repository = "not-owner-repo";
            developerProfilePath = "/etc/kiln/developer.json";
            developerIdentity = validDevHex;
          };
        };
        badShadowDevProfile = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          shadowPublication = {
            enable = true;
            repository = "OnixResearch/kiln";
            developerProfilePath = "developer.json";
            developerIdentity = validDevHex;
          };
        };
        badShadowDevIdentity = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          shadowPublication = {
            enable = true;
            repository = "OnixResearch/kiln";
            developerProfilePath = "/etc/kiln/developer.json";
            developerIdentity = "not-64-hex";
          };
        };
        badShadowTokenFile = evalWorker {
          enable = true;
          package = stubPkg;
          profilePath = "/etc/kiln/worker.json";
          identity = validHex;
          shadowPublication = {
            enable = true;
            repository = "OnixResearch/kiln";
            developerProfilePath = "/etc/kiln/developer.json";
            developerIdentity = validDevHex;
            tokenFile = "secrets/token";
          };
        };

        cases = [
          {
            name = "minimal-no-assertions";
            ok = failedAssertions minimal == [ ];
          }
          {
            name = "minimal-default-user-created";
            ok =
              (minimal.config.users.users ? kiln-worker)
              && minimal.config.users.users.kiln-worker.home == "/var/lib/kiln-worker"
              && (minimal.config.users.groups ? kiln-worker);
          }
          {
            name = "minimal-execstart-flags";
            ok =
              lib.hasInfix "worker-daemon" minExec
              && lib.hasInfix ''--profile "/etc/kiln/worker.json"'' minExec
              && lib.hasInfix ''--identity "${validHex}"'' minExec
              && lib.hasInfix "--poll-ms 2000" minExec
              && !(lib.hasInfix "--max-jobs" minExec)
              && !(lib.hasInfix "--publish-shadow-repo" minExec)
              && !(lib.hasInfix "--token-file" minExec);
          }
          {
            name = "minimal-systemd-hardening";
            ok =
              minSvc.unitConfig.StartLimitIntervalSec == 0
              && minSvc.serviceConfig.Restart == "always"
              && minSvc.serviceConfig.RestartSec == "5s"
              && minSvc.serviceConfig.KillSignal == "SIGTERM"
              && minSvc.serviceConfig.NoNewPrivileges == true
              && minSvc.serviceConfig.ProtectSystem == "strict"
              && minSvc.serviceConfig.ProtectKernelTunables == true
              && minSvc.serviceConfig.ProtectKernelModules == true
              && minSvc.serviceConfig.ProtectControlGroups == true
              && minSvc.serviceConfig.RestrictSUIDSGID == true
              && minSvc.serviceConfig.LockPersonality == true
              && !(minSvc.serviceConfig ? LoadCredential);
          }
          {
            name = "full-no-assertions";
            ok = failedAssertions full == [ ];
          }
          {
            name = "full-custom-user-not-creating-default";
            ok = !(full.config.users.users ? kiln-worker);
          }
          {
            name = "full-execstart-and-credential";
            ok =
              lib.hasInfix "--poll-ms 5000" fullExec
              && lib.hasInfix "--max-jobs 10" fullExec
              && lib.hasInfix ''--publish-shadow-repo "OnixResearch/kiln"'' fullExec
              && lib.hasInfix ''--developer-profile "/etc/kiln/developer.json"'' fullExec
              && lib.hasInfix ''--developer-identity "${validDevHex}"'' fullExec
              && lib.hasInfix "--token-file %d/github-shadow-token" fullExec
              &&
                fullSvc.serviceConfig.LoadCredential == [
                  "github-shadow-token:/run/secrets/kiln-github-token"
                ]
              && fullSvc.serviceConfig.TimeoutStopSec == "90s"
              && builtins.elem "-/var/cache/kiln-worker" fullSvc.serviceConfig.ReadWritePaths
              && builtins.elem "-/var/lib/kiln-worker-custom" fullSvc.serviceConfig.ReadWritePaths;
          }
          {
            name = "shadow-without-tokenfile";
            ok =
              failedAssertions shadowNoToken == [ ]
              && lib.hasInfix ''--publish-shadow-repo "OnixResearch/kiln"'' shadowNoTokenSvc.serviceConfig.ExecStart
              && !(lib.hasInfix "--token-file" shadowNoTokenSvc.serviceConfig.ExecStart)
              && !(shadowNoTokenSvc.serviceConfig ? LoadCredential);
          }
          {
            name = "exported-in-default-module-and-escapes-systemd-args";
            ok =
              failedAssertions viaDefault == [ ]
              && (viaDefault.config.systemd.services ? kiln-worker-daemon)
              && lib.hasInfix ''--profile "/etc/kiln/worker %%1.json"'' viaDefault.config.systemd.services.kiln-worker-daemon.serviceConfig.ExecStart;
          }
          {
            name = "reject-relative-profilePath";
            ok = hasFailure badRelProfile "profilePath must be an absolute path";
          }
          {
            name = "reject-short-identity";
            ok = hasFailure badIdentityShort "identity must be a 64-character lowercase hex BLAKE3 digest";
          }
          {
            name = "reject-uppercase-identity";
            ok = hasFailure badIdentityUpper "identity must be a 64-character lowercase hex BLAKE3 digest";
          }
          {
            name = "reject-empty-user";
            ok = hasFailure badEmptyUser "user must be non-empty";
          }
          {
            name = "reject-excessive-pollMs";
            ok = hasFailure badPollMs "pollMs must be <= 3600000";
          }
          {
            name = "reject-relative-extraReadWritePaths";
            ok = hasFailure badExtraRwPath "extraReadWritePaths entries must be absolute paths";
          }
          {
            name = "reject-invalid-shadow-repository";
            ok = hasFailure badShadowRepo "shadowPublication.repository must be in OWNER/REPO format";
          }
          {
            name = "reject-relative-developerProfilePath";
            ok = hasFailure badShadowDevProfile "developerProfilePath must be an absolute path";
          }
          {
            name = "reject-invalid-developerIdentity";
            ok = hasFailure badShadowDevIdentity "developerIdentity must be a 64-character lowercase hex BLAKE3 digest";
          }
          {
            name = "reject-relative-shadow-tokenFile";
            ok = hasFailure badShadowTokenFile "tokenFile must be an absolute path";
          }
        ];

        failures = map (c: c.name) (builtins.filter (c: !c.ok) cases);
        report = builtins.toJSON {
          passed = map (c: c.name) cases;
          inherit failures;
        };
      in
      assert lib.assertMsg (
        failures == [ ]
      ) "nixos-module-worker-daemon failed cases: ${lib.concatStringsSep ", " failures}";
      pkgs.writeText "kiln-nixos-module-worker-daemon-check.json" report;

    nixos-module-unified-control-plane-cluster =
      let
        inherit (pkgs) lib;
        stubPkg = pkgs.emptyDirectory;

        baseTestConfig = {
          nixpkgs.pkgs = pkgs;
          system.stateVersion = "24.11";
          boot.loader.grub.enable = false;
          fileSystems."/" = {
            device = "/dev/null";
            fsType = "ext4";
          };
        };

        evalControlPlane =
          cfg:
          import (pkgs.path + "/nixos/lib/eval-config.nix") {
            inherit system;
            modules = [
              ./modules/unified-control-plane.nix
              baseTestConfig
              {
                services.kiln.unifiedControlPlane = cfg;
              }
            ];
          };

        failedAssertions =
          evaled: map (a: a.message) (builtins.filter (a: !a.assertion) evaled.config.assertions);

        hasFailure = evaled: substr: builtins.any (msg: lib.hasInfix substr msg) (failedAssertions evaled);

        # Positive case 1: single-node mode (cluster disabled)
        singleNode = evalControlPlane {
          enable = true;
          package = stubPkg;
        };
        singleExec = singleNode.config.systemd.services.kiln-fleet.serviceConfig.ExecStart;

        # Positive case 2: 3-node cluster without stateDir, firewall closed
        cluster3 = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "britton-desktop";
            listen = "100.110.43.11:9420";
            peers = {
              aspen1 = "100.100.103.95:9420";
              aspen3 = "100.108.13.4:9420";
            };
            keyFile = "/run/secrets/kiln-cluster-key";
          };
        };
        cluster3Exec = cluster3.config.systemd.services.kiln-fleet.serviceConfig.ExecStart;

        # Positive case 3: 5-node cluster with stateDir and openFirewall
        cluster5 = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
              node-4 = "10.0.0.4:9420";
              node-5 = "10.0.0.5:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
            stateDir = "/var/lib/kiln-fleet/raft-state";
            openFirewall = true;
          };
        };
        cluster5Exec = cluster5.config.systemd.services.kiln-fleet.serviceConfig.ExecStart;

        # Positive case 4: 3-node cluster with bootstrap and peerApiUrls enabled
        cluster3Bootstrap = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "britton-desktop";
            listen = "100.110.43.11:9420";
            peers = {
              aspen1 = "100.100.103.95:9420";
              aspen3 = "100.108.13.4:9420";
            };
            peerApiUrls = {
              britton-desktop = "http://100.110.43.11:8095";
              aspen3 = "http://100.108.13.4:8095/";
              aspen1 = "http://100.100.103.95:8095";
            };
            keyFile = "/run/secrets/kiln-cluster-key";
            stateDir = "/var/lib/kiln-fleet/raft-state";
            bootstrap = true;
          };
        };
        cluster3BootstrapExec =
          cluster3Bootstrap.config.systemd.services.kiln-fleet.serviceConfig.ExecStart;

        # Negative cases
        badVoterCount2 = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badVoterCount4 = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
              node-4 = "10.0.0.4:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badEmptyNodeId = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badSelfInPeers = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-1 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badEmptyListen = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badListenCollidesPeer = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.2:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badDupPeerAddr = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.2:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badRelKeyFile = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "cluster.key";
          };
        };
        badRelStateDir = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
            stateDir = "raft-state";
          };
        };
        badFirewallListenPort = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
            openFirewall = true;
          };
        };
        badFirewallHugePort = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9999999999999999999999";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            keyFile = "/etc/kiln/cluster.key";
            openFirewall = true;
          };
        };
        badPeerApiUnknownVoter = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            peerApiUrls = {
              node-99 = "http://10.0.0.99:8095";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };
        badPeerApiUrlFormat = evalControlPlane {
          enable = true;
          package = stubPkg;
          cluster = {
            enable = true;
            nodeId = "node-1";
            listen = "10.0.0.1:9420";
            peers = {
              node-2 = "10.0.0.2:9420";
              node-3 = "10.0.0.3:9420";
            };
            peerApiUrls = {
              node-2 = "https://10.0.0.2:8095/v1";
            };
            keyFile = "/etc/kiln/cluster.key";
          };
        };

        cases = [
          {
            name = "single-node-no-cluster-flags";
            ok =
              failedAssertions singleNode == [ ]
              && lib.hasInfix ''run --unified --config "/etc/kiln/fleet.json"'' singleExec
              && !(lib.hasInfix "--cluster-" singleExec)
              && singleNode.config.networking.firewall.allowedTCPPorts == [ ];
          }
          {
            name = "cluster3-no-assertions";
            ok = failedAssertions cluster3 == [ ];
          }
          {
            name = "cluster3-execstart-flags";
            ok =
              lib.hasInfix ''--cluster-node-id "britton-desktop"'' cluster3Exec
              && lib.hasInfix ''--cluster-listen "100.110.43.11:9420"'' cluster3Exec
              && lib.hasInfix ''--cluster-peer "aspen1=100.100.103.95:9420"'' cluster3Exec
              && lib.hasInfix ''--cluster-peer "aspen3=100.108.13.4:9420"'' cluster3Exec
              && lib.hasInfix ''--cluster-key-file "/run/secrets/kiln-cluster-key"'' cluster3Exec
              && !(lib.hasInfix "--cluster-state-dir" cluster3Exec)
              && !(lib.hasInfix "--cluster-bootstrap" cluster3Exec)
              && cluster3.config.networking.firewall.allowedTCPPorts == [ ];
          }
          {
            name = "cluster3-bootstrap-and-peer-api-flags";
            ok =
              failedAssertions cluster3Bootstrap == [ ]
              && lib.hasInfix ''--cluster-state-dir "/var/lib/kiln-fleet/raft-state"'' cluster3BootstrapExec
              && lib.hasInfix "--cluster-bootstrap" cluster3BootstrapExec
              && lib.hasInfix ''--cluster-peer-api "aspen1=http://100.100.103.95:8095" --cluster-peer-api "aspen3=http://100.108.13.4:8095/" --cluster-peer-api "britton-desktop=http://100.110.43.11:8095"'' cluster3BootstrapExec;
          }
          {
            name = "cluster5-stateDir-and-firewall";
            ok =
              failedAssertions cluster5 == [ ]
              && lib.hasInfix ''--cluster-node-id "node-1"'' cluster5Exec
              && lib.hasInfix ''--cluster-peer "node-2=10.0.0.2:9420"'' cluster5Exec
              && lib.hasInfix ''--cluster-peer "node-5=10.0.0.5:9420"'' cluster5Exec
              && lib.hasInfix ''--cluster-state-dir "/var/lib/kiln-fleet/raft-state"'' cluster5Exec
              && cluster5.config.networking.firewall.allowedTCPPorts == [ 9420 ];
          }
          {
            name = "reject-voter-count-2";
            ok = hasFailure badVoterCount2 "requires 3 or 5 static voters";
          }
          {
            name = "reject-voter-count-4";
            ok = hasFailure badVoterCount4 "requires 3 or 5 static voters";
          }
          {
            name = "reject-empty-nodeId";
            ok = hasFailure badEmptyNodeId "cluster.nodeId must be non-empty";
          }
          {
            name = "reject-self-in-peers";
            ok = hasFailure badSelfInPeers "cluster.peers must not include local cluster.nodeId";
          }
          {
            name = "reject-empty-listen";
            ok = hasFailure badEmptyListen "cluster.listen and all peer addresses must be non-empty";
          }
          {
            name = "reject-listen-collides-peer";
            ok = hasFailure badListenCollidesPeer "cluster.listen and all peer addresses must be distinct";
          }
          {
            name = "reject-duplicate-peer-addr";
            ok = hasFailure badDupPeerAddr "cluster.listen and all peer addresses must be distinct";
          }
          {
            name = "reject-relative-keyFile";
            ok = hasFailure badRelKeyFile "cluster.keyFile must be an absolute path";
          }
          {
            name = "reject-relative-stateDir";
            ok = hasFailure badRelStateDir "cluster.stateDir must be an absolute path";
          }
          {
            name = "reject-openFirewall-without-port";
            ok = hasFailure badFirewallListenPort "openFirewall requires cluster.listen to include a valid TCP port";
          }
          {
            name = "reject-openFirewall-huge-port";
            ok = hasFailure badFirewallHugePort "openFirewall requires cluster.listen to include a valid TCP port";
          }
          {
            name = "reject-peerApiUrls-unknown-voter";
            ok = hasFailure badPeerApiUnknownVoter "peerApiUrls keys must be configured voters";
          }
          {
            name = "reject-peerApiUrls-bad-url";
            ok = hasFailure badPeerApiUrlFormat "peerApiUrls values must be valid http://host:port URLs";
          }
        ];

        failures = map (c: c.name) (builtins.filter (c: !c.ok) cases);
        report = builtins.toJSON {
          passed = map (c: c.name) cases;
          inherit failures;
        };
      in
      assert lib.assertMsg (
        failures == [ ]
      ) "nixos-module-unified-control-plane-cluster failed cases: ${lib.concatStringsSep ", " failures}";
      pkgs.writeText "kiln-nixos-module-unified-control-plane-cluster-check.json" report;

    mantlepkgs = mantlepkgsCheckFor system;
  }
)
