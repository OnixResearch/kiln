# Mantlepkgs producer/compatibility bridge for Kiln.
# Keeps Nix strictly as an explicit producer/compatibility boundary while
# binding Kiln's manifests, policies, and committed catalog lock to flake.lock.
{
  self,
  root,
  nixpkgs,
}:
let
  mantlepkgsManifestsFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.runCommand "kiln-mantlepkgs-manifests"
      {
        meta.description = "Kiln typed Mantlepkgs manifests, conversion policies, and verified catalog lock";
      }
      ''
        mkdir -p "$out/share/kiln/mantlepkgs/policy"
        install -Dm644 ${root + "/mantlepkgs/contracts.ncl"} \
          "$out/share/kiln/mantlepkgs/contracts.ncl"
        install -Dm644 ${root + "/mantlepkgs/kiln-core.manifest.ncl"} \
          "$out/share/kiln/mantlepkgs/kiln-core.manifest.ncl"
        install -Dm644 ${root + "/mantlepkgs/kiln-dev.manifest.ncl"} \
          "$out/share/kiln/mantlepkgs/kiln-dev.manifest.ncl"
        install -Dm644 ${root + "/mantlepkgs/kiln-catalog.lock.json"} \
          "$out/share/kiln/mantlepkgs/kiln-catalog.lock.json"
        install -Dm644 ${root + "/mantlepkgs/policy/translation.json"} \
          "$out/share/kiln/mantlepkgs/policy/translation.json"
        install -Dm644 ${root + "/mantlepkgs/policy/execution-profile.json"} \
          "$out/share/kiln/mantlepkgs/policy/execution-profile.json"
      '';

  mantlepkgsSyncPackageFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
    in
    pkgs.runCommand "kiln-mantlepkgs-sync"
      {
        nativeBuildInputs = [ pkgs.makeWrapper ];
        meta = {
          description = "Kiln Mantlepkgs manifest validation and explicit producer sync CLI";
          mainProgram = "kiln-mantlepkgs-sync";
        };
      }
      ''
        mkdir -p "$out/bin" "$out/share/kiln"
        install -Dm755 ${root + "/scripts/mantlepkgs-sync.nu"} \
          "$out/share/kiln/mantlepkgs-sync.nu"
        makeWrapper "${pkgs.nushell}/bin/nu" "$out/bin/kiln-mantlepkgs-sync" \
          --add-flags "$out/share/kiln/mantlepkgs-sync.nu" \
          --suffix PATH : ${
            pkgs.lib.makeBinPath [
              pkgs.b3sum
              pkgs.coreutils
            ]
          }
      '';

  mantlepkgsCheckFor =
    system:
    let
      pkgs = import nixpkgs { inherit system; };
      expectedRev = nixpkgs.rev;
    in
    pkgs.runCommand "kiln-mantlepkgs-check"
      {
        nativeBuildInputs = [
          pkgs.b3sum
          pkgs.jq
          pkgs.nickel
        ];
      }
      ''
        cp -r ${self} source
        chmod -R u+w source
        cd source

        nickel format --check \
          mantlepkgs/contracts.ncl \
          mantlepkgs/kiln-core.manifest.ncl \
          mantlepkgs/kiln-dev.manifest.ncl \
          config/mantlepkgs-profile-contract.ncl \
          config/mantlepkgs-profile.ncl \
          config/fixtures/mantlepkgs-positive.ncl \
          config/fixtures/negative-mantlepkgs-*.ncl

        nickel export mantlepkgs/kiln-core.manifest.ncl \
          | jq -e --arg rev '${expectedRev}' '
              .schema == "mantlepkgs-manifest-v1"
              and .source.revision == $rev
              and .conversion_policy.target_store_prefix == "/mantle/store"
            ' >/dev/null

        nickel export mantlepkgs/kiln-dev.manifest.ncl \
          | jq -e --arg rev '${expectedRev}' '
              .schema == "mantlepkgs-manifest-v1"
              and .source.revision == $rev
              and .conversion_policy.target_store_prefix == "/mantle/store"
            ' >/dev/null

        nickel export config/mantlepkgs-profile.ncl \
          | jq -e --arg rev '${expectedRev}' '
              .profile.schema == "kiln.mantlepkgs-profile.v1"
              and .profile.nixpkgs_revision == $rev
              and .profile.target_store_prefix == "/mantle/store"
            ' >/dev/null

        nickel export config/fixtures/mantlepkgs-positive.ncl >/dev/null
        for fixture in config/fixtures/negative-mantlepkgs-*.ncl; do
          if nickel export "$fixture" >/dev/null 2>&1; then
            echo "negative Mantlepkgs fixture unexpectedly passed: $fixture" >&2
            exit 1
          fi
        done

        trans_b3="$(b3sum --no-names mantlepkgs/policy/translation.json)"
        exec_b3="$(b3sum --no-names mantlepkgs/policy/execution-profile.json)"
        jq -e \
          --arg rev '${expectedRev}' \
          --arg trans "$trans_b3" \
          --arg exec "$exec_b3" '
            .schema == "kiln.mantlepkgs-catalog-lock.v1"
            and .nixpkgs_revision == $rev
            and .target_store_prefix == "/mantle/store"
            and .translation_policy_blake3 == $trans
            and .execution_profile_blake3 == $exec
          ' mantlepkgs/kiln-catalog.lock.json >/dev/null

        touch "$out"
      '';
in
{
  inherit
    mantlepkgsManifestsFor
    mantlepkgsSyncPackageFor
    mantlepkgsCheckFor
    ;
}
