let Profile = (import "../mantlepkgs-profile-contract.ncl").Profile in
let base = import "../mantlepkgs-profile.ncl" in
{
  profile | Profile =
    base.profile
    & {
      nixpkgs_revision | force = "nixos-unstable",
    },
}
