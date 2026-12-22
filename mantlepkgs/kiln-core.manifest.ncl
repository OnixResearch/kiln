let contracts = import "contracts.ncl" in
let locked_revision = "b7c2ada94fe99c15b0dbcf4d11fd7850b957a436" in
{
  schema = "mantlepkgs-manifest-v1",
  source = {
    reference = "github:NixOS/nixpkgs/%{locked_revision}",
    revision = locked_revision,
    lock_digest_blake3 = "be0c8281f768d0f07c2670484475dd3ea2f4f2f8c69eabde386685fe6bc5f382",
  },
  systems = ["x86_64-linux"],
  selectors = [
    {
      name = "zlib",
      attribute = "zlib",
      system = "x86_64-linux",
      aliases = ["kiln-zlib"],
    },
    {
      name = "jq",
      attribute = "jq",
      system = "x86_64-linux",
      aliases = ["kiln-jq"],
    },
    {
      name = "pkg-config",
      attribute = "pkg-config",
      system = "x86_64-linux",
      aliases = ["kiln-pkg-config"],
    },
    {
      name = "openssl",
      attribute = "openssl",
      system = "x86_64-linux",
      aliases = ["kiln-openssl"],
    },
    {
      name = "coreutils",
      attribute = "coreutils",
      system = "x86_64-linux",
      aliases = ["kiln-coreutils"],
    },
  ],
  conversion_policy = {
    mode = "recompute-blake3-v1",
    target_store_prefix = "/mantle/store",
    translation_policy = {
      path = "policy/translation.json",
      digest_blake3 = "18eaa36031cfa19529089febc9439dc4c540f27f279be21b5d8f10fef618e415",
    },
    execution_profile = {
      path = "policy/execution-profile.json",
      digest_blake3 = "054ec6754f08d60088cf3388f43295ad37621e5115e979f702a2a5c5d0eefcb8",
    },
  },
  source_policy = {
    mode = "source-bundle-required-v1",
    optional_transports = ["nario-v2"],
  },
  output = {
    generation_directory = "mantlepkgs/generations/kiln-core",
  },
  limits = {
    max_selectors = 16,
    max_graph_nodes = 8192,
    max_graph_bytes = 268435456,
    max_source_requirements = 8192,
    max_artifact_bytes = 536870912,
  },
} | contracts.Manifest
