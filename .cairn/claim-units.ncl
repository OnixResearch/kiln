# Kiln narrow claim-unit manifest (schema v1).
# Declares exclusive claim units, generated files (excluded from overlap),
# and shared-append files (multi-holder permitted).
{
  schema_version = 1,
  units = [
    "crates/*",
    "checks/*",
    "runtime/*",
    "docs",
    "scripts",
    ".cairn/changes/*",
  ],
  generated = [
    "Cargo.lock",
    "flake.lock",
    "*.generated.toml",
    "*.generated.json",
  ],
  shared_append = [
    "Cargo.toml",
    "flake.nix",
    "crates/*/src/lib.rs",
  ],
} | {
  schema_version | std.contract.from_predicate (fun value => value == 1),
  units | Array String,
  generated | Array String,
  shared_append | Array String,
}
