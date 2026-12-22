let Profile = (import "../mantlepkgs-profile-contract.ncl").Profile in
let base = import "../mantlepkgs-profile.ncl" in
{
  profile | Profile =
    base.profile
    & {
      target_store_prefix | force = "/nix/store",
    },
}
