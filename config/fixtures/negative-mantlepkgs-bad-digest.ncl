let Profile = (import "../mantlepkgs-profile-contract.ncl").Profile in
let base = import "../mantlepkgs-profile.ncl" in
{
  profile | Profile =
    base.profile
    & {
      core_catalog_identity_blake3 | force = "not-a-valid-blake3-digest",
    },
}
