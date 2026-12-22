# Flake `devShells` output set.
# r[related kiln.toolchain.pin.scenario.shell]
{
  root,
  nixpkgs,
  rust-overlay,
  eachSystem,
  cohorts,
}:
let
  inherit (cohorts) cairnPackageFor;
in
eachSystem (
  system:
  let
    pkgs = import nixpkgs {
      inherit system;
      overlays = [ (import rust-overlay) ];
    };
    # r[related kiln.toolchain.pin.scenario.shell]
    toolchain = pkgs.rust-bin.fromRustupToolchainFile (root + "/rust-toolchain.toml");
  in
  {
    default =
      let
        kilnCairn = cairnPackageFor system;
      in
      pkgs.mkShell {
        packages = [
          kilnCairn
          toolchain
          pkgs.b3sum
          pkgs.bubblewrap
          pkgs.cmake
          pkgs.jq
          pkgs.nickel
          pkgs.nixfmt
          pkgs.nushell
          pkgs.pkg-config
          pkgs.watchexec
          pkgs.zlib
          pkgs.openssl
        ];
        shellHook = ''
          export KILN_MANTLEPKGS_LOCK="$PWD/mantlepkgs/kiln-catalog.lock.json"
          export KILN_MANTLEPKGS_CORE_MANIFEST="$PWD/mantlepkgs/kiln-core.manifest.ncl"
          resolved_cairn=$(command -v cairn || true)
          if [ "$resolved_cairn" != "${kilnCairn}/bin/cairn" ]; then
            printf 'warning: cairn resolves to %s instead of Kiln pinned %s\n' \
              "$resolved_cairn" "${kilnCairn}/bin/cairn" >&2
          fi
        '';
      };
  }
)
