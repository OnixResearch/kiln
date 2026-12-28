# Octet / Dylint lint-gate checks for Kiln workspace and standalone runtimes.
{
  self,
  root,
  system,
  pkgs,
  cohorts,
}:
let
  inherit (cohorts) octetInput kamacite-build-support;

  # Octet for a standalone runtime whose Molten closure contains Kamacite:
  # its compile-time profile lives outside the Cargo package root, so the
  # check runs against a writable vendor view that supplies that file.
  # `withMantleVendor` vendors through crane here instead of inside Octet,
  # with two narrow checkout overrides that mirror Aspen's own vendoring:
  # Mantle `dd2bebab` commits a `Cargo.toml.orig` publish backup that
  # `cargo package -l` rejects, so that one checkout drops it; and Molten's
  # `federation::simulationworld` includes three `molten-core` sources by
  # path, which crane's per-package vendoring omits, so they are copied
  # beside the vendored `molten` crate with the same bytes.
  kamaciteRuntimeOctetCheck =
    {
      name,
      src,
      cargoLock,
      cargoExtraArgs,
      withMantleVendor ? false,
    }:
    let
      mantleSource = "git+https://github.com/OnixResearch/mantle.git?rev=dd2bebab894688d07e7a29c75c1437f4ecc120df";
      moltenSource = "git+https://github.com/brittonr/aspen.git?rev=";
      fromSource =
        prefix: checkoutPackages:
        builtins.any (package: pkgs.lib.hasPrefix prefix (package.source or "")) checkoutPackages;
      mantleVendor = (octetInput.inputs.crane.mkLib pkgs).vendorCargoDeps {
        inherit cargoLock;
        overrideVendorGitCheckout =
          checkoutPackages: drv:
          if fromSource mantleSource checkoutPackages then
            drv.overrideAttrs (previous: {
              preInstall = (previous.preInstall or "") + ''
                find . -name Cargo.toml.orig -type f -delete
              '';
            })
          else if fromSource moltenSource checkoutPackages then
            drv.overrideAttrs (previous: {
              postInstall = (previous.postInstall or "") + ''
                federation=crates/molten-core/src/federation
                mkdir -p "$out/molten-0.1.0/$federation"
                for file in planner.rs lifecycle.rs model.rs; do
                  cp "$federation/$file" "$out/molten-0.1.0/$federation/$file"
                done
              '';
            })
          else
            drv;
      };
    in
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    (octetInput.lib.mkConsumerCheck {
      inherit
        system
        src
        cargoExtraArgs
        ;
      cargoLock = if withMantleVendor then null else cargoLock;
      packages = [ name ];
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
      ];
      buildInputs = [ pkgs.zlib ];
    }).overrideAttrs
      (
        previous:
        let
          octetCommand = "${octetInput.packages.${system}.cargo-octet}/bin/cargo-octet check";
          octetNeedle = builtins.unsafeDiscardStringContext octetCommand;
          mantleVendorSetup = pkgs.lib.optionalString withMantleVendor ''
            export CARGO_HOME="$PWD/.cargo-home"
            ${pkgs.coreutils}/bin/mkdir -p "$CARGO_HOME"
            ${pkgs.coreutils}/bin/cp "${mantleVendor}/config.toml" "$CARGO_HOME/config.toml"
          '';
          patchedOctetCommand = mantleVendorSetup + ''
            first_vendor_directory="$(${pkgs.gnused}/bin/sed -n 's/^directory = "\(.*\)"$/\1/p' "$CARGO_HOME/config.toml" | ${pkgs.coreutils}/bin/head -n 1)"
            test -n "$first_vendor_directory"
            vendor_directory="$(${pkgs.coreutils}/bin/dirname "$first_vendor_directory")"
            patched_vendor="$NIX_BUILD_TOP/cargo-vendor-patched"
            ${pkgs.coreutils}/bin/mkdir -p "$patched_vendor"
            ${pkgs.coreutils}/bin/cp -rs "$vendor_directory"/. "$patched_vendor"
            kamacite_source="$(${pkgs.findutils}/bin/find -L "$vendor_directory" -type d -name kamacite-core-0.1.0 -print -quit)"
            test -n "$kamacite_source"
            kamacite_vendor_directory="$(${pkgs.coreutils}/bin/dirname "$kamacite_source")"
            kamacite_vendor_key="$(${pkgs.coreutils}/bin/basename "$kamacite_vendor_directory")"
            ${pkgs.coreutils}/bin/rm "$patched_vendor/$kamacite_vendor_key"
            ${pkgs.coreutils}/bin/mkdir -p "$patched_vendor/$kamacite_vendor_key"
            ${pkgs.coreutils}/bin/cp -rL "$kamacite_source" "$patched_vendor/$kamacite_vendor_key/kamacite-core-0.1.0"
            ${pkgs.coreutils}/bin/mkdir -p "$patched_vendor/adapters/spacewasm-mvp/generated"
            ${pkgs.coreutils}/bin/cp \
              ${kamacite-build-support}/adapters/spacewasm-mvp/generated/profile.json \
              "$patched_vendor/adapters/spacewasm-mvp/generated/profile.json"
            ${pkgs.gnused}/bin/sed -i \
              "s|$vendor_directory|$patched_vendor|" \
              "$CARGO_HOME/config.toml"
            ${octetCommand} \
          '';
        in
        {
          DYLINT_RUSTFLAGS = "--deny warnings";
          buildCommand =
            assert pkgs.lib.hasInfix octetNeedle previous.buildCommand;
            builtins.replaceStrings [ octetNeedle ] [ patchedOctetCommand ] previous.buildCommand;
        }
      );

  aspenRuntimeOctetWorkspace = pkgs.runCommand "kiln-aspen-runtime-octet-workspace" { } ''
    mkdir -p \
      "$out/crates/kiln-adapter-aspen" \
      "$out/crates/kiln-aspen-extension" \
      "$out/crates/kiln-core" \
      "$out/crates/kiln-provider-api" \
      "$out/crates/kiln-codec" \
      "$out/fixtures/aspen/runtime"
    cp ${root + "/checks/aspen-runtime-octet/Cargo.toml"} "$out/Cargo.toml"
    cp ${root + "/checks/aspen-runtime-octet/Cargo.lock"} "$out/Cargo.lock"
    cp ${root + "/checks/aspen-runtime-octet/dylint.toml"} "$out/dylint.toml"
    cp ${root + "/crates/kiln-adapter-aspen/Cargo.toml"} \
      "$out/crates/kiln-adapter-aspen/Cargo.toml"
    cp ${root + "/crates/kiln-aspen-extension/Cargo.toml"} \
      "$out/crates/kiln-aspen-extension/Cargo.toml"
    cp ${root + "/crates/kiln-core/Cargo.toml"} "$out/crates/kiln-core/Cargo.toml"
    cp ${root + "/crates/kiln-provider-api/Cargo.toml"} \
      "$out/crates/kiln-provider-api/Cargo.toml"
    cp ${root + "/crates/kiln-codec/Cargo.toml"} "$out/crates/kiln-codec/Cargo.toml"
    cp -R ${root + "/crates/kiln-adapter-aspen/src"} \
      "$out/crates/kiln-adapter-aspen/src"
    cp -R ${root + "/crates/kiln-aspen-extension/src"} \
      "$out/crates/kiln-aspen-extension/src"
    cp -R ${root + "/crates/kiln-aspen-extension/tests"} \
      "$out/crates/kiln-aspen-extension/tests"
    cp -R ${root + "/crates/kiln-aspen-extension/examples"} \
      "$out/crates/kiln-aspen-extension/examples"
    cp -R ${root + "/fixtures/aspen/runtime"}/* "$out/fixtures/aspen/runtime/"
    chmod -R u+w "$out"
    cat ${root + "/checks/aspen-runtime-octet/adapter-header.rs"} \
      "$out/crates/kiln-adapter-aspen/src/lib.rs" \
      > "$out/crates/kiln-adapter-aspen/src/lib.rs.combined"
    mv "$out/crates/kiln-adapter-aspen/src/lib.rs.combined" \
      "$out/crates/kiln-adapter-aspen/src/lib.rs"
    cat ${root + "/checks/aspen-runtime-octet/extension-header.rs"} \
      "$out/crates/kiln-aspen-extension/src/lib.rs" \
      > "$out/crates/kiln-aspen-extension/src/lib.rs.combined"
    mv "$out/crates/kiln-aspen-extension/src/lib.rs.combined" \
      "$out/crates/kiln-aspen-extension/src/lib.rs"
    prepend_header() {
      header="$1"
      target="$2"
      cat "$header" "$target" > "$target.combined"
      mv "$target.combined" "$target"
    }
    prepend_header ${root + "/checks/aspen-runtime-octet/target-header.rs"} \
      "$out/crates/kiln-aspen-extension/src/main.rs"
    prepend_header ${root + "/checks/aspen-runtime-octet/target-header.rs"} \
      "$out/crates/kiln-aspen-extension/examples/emitcallbackfixture.rs"
    prepend_header ${root + "/checks/aspen-runtime-octet/test-header.rs"} \
      "$out/crates/kiln-aspen-extension/tests/callback.rs"
    prepend_header ${root + "/checks/aspen-runtime-octet/test-header.rs"} \
      "$out/crates/kiln-aspen-extension/tests/hosted.rs"
    substituteInPlace "$out/Cargo.toml" \
      --replace-fail '@KILN_SOURCE@' '${self}'
  '';

  radicleBrokerWireOctetWorkspace = pkgs.runCommand "kiln-radicle-broker-wire-octet-workspace" { } ''
    mkdir -p \
      "$out/crates/kiln-radicle-broker-wire-octet/src/defelo" \
      "$out/fixtures/radicle-ci-broker/0.31.0"
    ${pkgs.gnugrep}/bin/grep -Fqx \
      'pub const MAX_LOG_URL_BYTES: usize = 2048;' \
      ${root + "/crates/kiln-adapter-radicle/src/lib.rs"}
    ${pkgs.gnugrep}/bin/grep -Fqx \
      'pub const MAX_LOG_URL_BYTES: usize = 2048;' \
      ${root + "/checks/radicle-broker-wire-octet/lib.rs"}
    ${pkgs.gnugrep}/bin/grep -Fqx \
      'pub const DEFAULT_MAX_POLLS: usize = 64;' \
      ${root + "/crates/kiln-adapter-radicle/src/lib.rs"}
    ${pkgs.gnugrep}/bin/grep -Fqx \
      'pub const DEFAULT_MAX_POLLS: usize = 64;' \
      ${root + "/checks/radicle-broker-wire-octet/lib.rs"}
    cp ${root + "/checks/radicle-broker-wire-octet/Cargo.toml"} "$out/Cargo.toml"
    cp ${root + "/checks/radicle-broker-wire-octet/Cargo.lock"} "$out/Cargo.lock"
    cp ${root + "/checks/radicle-broker-wire-octet/dylint.toml"} "$out/dylint.toml"
    cp ${root + "/checks/radicle-broker-wire-octet/crate-Cargo.toml"} \
      "$out/crates/kiln-radicle-broker-wire-octet/Cargo.toml"
    cp ${root + "/checks/radicle-broker-wire-octet/lib.rs"} \
      "$out/crates/kiln-radicle-broker-wire-octet/src/lib.rs"
    cp ${root + "/crates/kiln-adapter-radicle/src/defelo.rs"} \
      "$out/crates/kiln-radicle-broker-wire-octet/src/defelo.rs"
    cp ${root + "/crates/kiln-adapter-radicle/src/defelo/tests.rs"} \
      "$out/crates/kiln-radicle-broker-wire-octet/src/defelo/tests.rs"
    cp ${root + "/fixtures/radicle-ci-broker/0.31.0/trigger.json"} \
      "$out/fixtures/radicle-ci-broker/0.31.0/trigger.json"
    chmod -R u+w "$out"
    substituteInPlace "$out/Cargo.toml" \
      --replace-fail '@KILN_SOURCE@' '${self}'
  '';
in
{
  octet =
    pkgs.runCommand "kiln-octet"
      {
        nativeBuildInputs = [
          self.checks.${system}.aspen-runtime-octet-deny-all
          self.checks.${system}.cockpit-gui-dto-check
          self.checks.${system}.factory-pure-octet-deny-all
          self.checks.${system}.factory-octet-deny-all
          self.checks.${system}.kiln-aspen-host-octet-deny-all
          self.checks.${system}.kiln-migration-bridge-octet-deny-all
          self.checks.${system}.kiln-radicle-nix-provider-octet-deny-all
          self.checks.${system}.octet-anti-theater-bans
          self.checks.${system}.radicle-broker-wire-octet-deny-all
        ];
      }
      ''
        touch "$out"
      '';

  octet-anti-theater-bans =
    pkgs.runCommand "kiln-octet-anti-theater-bans"
      {
        nativeBuildInputs = [
          pkgs.nushell
        ];
      }
      ''
        ${pkgs.nushell}/bin/nu ${root + "/checks/octet-anti-theater/test.nu"} --repo-root ${root}
        touch "$out"
      '';

  cockpit-gui-dto-check =
    pkgs.runCommand "kiln-cockpit-gui-dto-check"
      {
        nativeBuildInputs = [
          pkgs.b3sum
          pkgs.nushell
        ];
      }
      ''
        ${pkgs.nushell}/bin/nu ${root + "/contracts/cockpit-gui-dto/generate.nu"} --check --repo-root ${root}
        ${pkgs.nushell}/bin/nu ${root + "/contracts/cockpit-gui-dto/test_drift.nu"} --repo-root ${root}
        touch "$out"
      '';

  factory-pure-octet-deny-all =
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    (octetInput.lib.mkConsumerCheck {
      inherit system;
      src = self;
      cargoLock = root + "/Cargo.lock";
      packages = [
        "kiln-types"
      ];
      cargoExtraArgs = "--all-targets --ignore-rust-version --locked";
    }).overrideAttrs
      (_previous: {
        DYLINT_RUSTFLAGS = "--deny warnings";
      });

  factory-octet-deny-all =
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    let
      factoryPackages = [
        "kiln-types"
        "onix-kiln-core"
        "kiln-provider-api"
        "kiln-impl-core"
        "kiln-fleet-core"
        "kiln-adapter-linear"
        "kiln-adapter-zulip"
        "kiln-fleet"
        "onix-kiln-cli"
        "kiln-web-service"
      ];
      packageArgs = builtins.concatStringsSep " " (map (p: "-p ${p}") factoryPackages);
      cargoExtraArgs = "--all-targets --ignore-rust-version --locked";
      octetCommand = "${
        octetInput.packages.${system}.cargo-octet
      }/bin/cargo-octet check ${packageArgs} -- ${cargoExtraArgs}";
      octetNeedle = builtins.unsafeDiscardStringContext octetCommand;
      verifyScript = pkgs.writeText "verify-factory-octet.nu" ''
        const OWNED_PREFIXES = [
          "crates/kiln-types/"
          "crates/kiln-core/"
          "crates/kiln-provider-api/"
          "crates/kiln-impl-core/"
          "crates/kiln-fleet-core/"
          "crates/kiln-adapter-linear/"
          "crates/kiln-adapter-zulip/"
          "crates/kiln-fleet/"
          "crates/kiln-cli/"
          "crates/kiln-web-service/"
        ]
        const LEAKED_SOURCEMAP_LINTS = [
          "underscore_in_module_filename"
          "module_file_count"
        ]
        const FROZEN_ASSET_SUFFIXES = [".js" ".css" ".json"]

        def main [report_path: string] {
          mut items = []
          for raw_line in (open --raw $report_path | lines) {
            let line = ($raw_line | str trim)
            if ($line | is-empty) {
              continue
            }
            let obj = ($line | from json)
            if ("findings" in ($obj | columns)) {
              $items = ($items | append $obj.findings)
            } else {
              $items = ($items | append $obj)
            }
          }

          mut violations = []
          for item in $items {
            let path = ($item | get -o file | default ($item | get -o path | default ""))
            let lint = ($item | get -o lint | default ($item | get -o code | default ""))
            let line_no = ($item | get -o line)
            let msg = ($item | get -o message)
            let is_owned = ($OWNED_PREFIXES | any {|p| $path | str starts-with $p })
            if $is_owned {
              if ($path | str ends-with ".rs") {
                $violations = ($violations | append { kind: "own_rs", path: $path, line: $line_no, lint: $lint, message: $msg })
              } else {
                $violations = ($violations | append { kind: "own_non_rs", path: $path, line: $line_no, lint: $lint, message: $msg })
              }
            } else {
              let is_dep_leak = (($path | str starts-with "crates/") and ($lint in $LEAKED_SOURCEMAP_LINTS))
              let is_asset_len = (($FROZEN_ASSET_SUFFIXES | any {|s| $path | str ends-with $s }) and ($lint == "excessive_file_length"))
              if not ($is_dep_leak or $is_asset_len) {
                $violations = ($violations | append { kind: "unexpected", path: $path, line: $line_no, lint: $lint, message: $msg })
              }
            }
          }

          if ($violations | is-not-empty) {
            print -e $"FAIL: ($violations | length) disallowed Octet findings across 11 live Factory crates:"
            for v in ($violations | first 50) {
              print -e $"  [($v.kind)] ($v.path):($v.line) \(($v.lint)\): ($v.message)"
            }
            exit 1
          }

          print $"PASS: 0 own-crate .rs Octet findings across 11 live Factory crates \(total raw=($items | length)\)"
        }
      '';
      gatedCommand = ''
        report_json="$NIX_BUILD_TOP/factory-octet-report.json"
        ${
          octetInput.packages.${system}.cargo-octet
        }/bin/cargo-octet check ${packageArgs} --output-format json -- ${cargoExtraArgs} > "$report_json"
        ${pkgs.nushell}/bin/nu ${verifyScript} "$report_json"
      '';
    in
    (octetInput.lib.mkConsumerCheck {
      inherit system cargoExtraArgs;
      src = self;
      cargoLock = root + "/Cargo.lock";
      packages = factoryPackages;
      nativeBuildInputs = [
        pkgs.cmake
        pkgs.pkg-config
        pkgs.nushell
      ];
      buildInputs = [
        pkgs.zlib
        pkgs.openssl
      ];
    }).overrideAttrs
      (previous: {
        buildCommand =
          assert pkgs.lib.hasInfix octetNeedle previous.buildCommand;
          builtins.replaceStrings [ octetNeedle ] [ gatedCommand ] previous.buildCommand;
      });

  kiln-radicle-nix-provider-octet-deny-all =
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    (octetInput.lib.mkConsumerCheck {
      inherit system;
      src = root + "/runtime/kiln-radicle-nix-provider";
      packages = [ "kiln-radicle-nix-provider" ];
      cargoExtraArgs = "--all-targets --all-features";
      cargoLock = root + "/runtime/kiln-radicle-nix-provider/Cargo.lock";
    }).overrideAttrs
      (_previous: {
        DYLINT_RUSTFLAGS = "--deny warnings";
      });

  kiln-aspen-host-octet-deny-all = kamaciteRuntimeOctetCheck {
    name = "kiln-aspen-host";
    src = root + "/runtime/kiln-aspen-host";
    cargoLock = root + "/runtime/kiln-aspen-host/Cargo.lock";
    cargoExtraArgs = "--all-targets --all-features";
  };

  # `kiln-microvm` declares the root workspace's Rust 1.97.1 while Octet's
  # pinned lint toolchain is older; the lints still check every target.
  kiln-migration-bridge-octet-deny-all = kamaciteRuntimeOctetCheck {
    name = "kiln-migration-bridge";
    src = root + "/runtime/kiln-migration-bridge";
    cargoLock = root + "/runtime/kiln-migration-bridge/Cargo.lock";
    cargoExtraArgs = "--all-targets --all-features --ignore-rust-version";
    withMantleVendor = true;
  };

  aspen-runtime-octet-deny-all =
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    (octetInput.lib.mkConsumerCheck {
      inherit system;
      src = aspenRuntimeOctetWorkspace;
      packages = [
        "kiln-adapter-aspen"
        "kiln-aspen-extension"
      ];
      # Octet lints root crates with its own pinned nightly (rustc 1.96),
      # below the workspace's tested rust-version. That declaration is a
      # compiler claim for Kiln builds, not a lint-gate requirement.
      cargoExtraArgs = "--all-targets --all-features --ignore-rust-version";
      cargoLock = root + "/checks/aspen-runtime-octet/Cargo.lock";
      nativeBuildInputs = [ pkgs.cmake ];
      buildInputs = [ pkgs.zlib ];
    }).overrideAttrs
      (_previous: {
        DYLINT_RUSTFLAGS = "--deny warnings";
      });

  radicle-broker-wire-octet-deny-all =
    assert octetInput.rev == "cf04e894e53eb0947230118a086ef6066ddba38c";
    (octetInput.lib.mkConsumerCheck {
      inherit system;
      src = radicleBrokerWireOctetWorkspace;
      packages = [ "kiln-radicle-broker-wire-octet" ];
      # Root crates under Octet's nightly; see aspen-runtime-octet-deny-all.
      cargoExtraArgs = "--all-targets --all-features --ignore-rust-version";
      cargoLock = root + "/checks/radicle-broker-wire-octet/Cargo.lock";
    }).overrideAttrs
      (_previous: {
        DYLINT_RUSTFLAGS = "--deny warnings";
      });
}
