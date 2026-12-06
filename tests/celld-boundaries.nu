#!/usr/bin/env nu
# Invoked only inside the writable, disposable Nix build sandbox.

const FORBIDDEN_EDGE_PATTERN = '(kiln-adapter-celld|celld|workerd|wrangler|v8|object-store|object_store)'

def check-tree [crate: string, tree_text: string] {
  let bad = ($tree_text | lines | where {|line| $line =~ $FORBIDDEN_EDGE_PATTERN })
  if ($bad | is-not-empty) {
    error make { msg: $"($crate): forbidden runtime dependency edge: ($bad | str join '\n')" }
  }
}

def main [] {
  if ($env.NIX_BUILD_TOP? | default "" | is-empty) {
    print -e "Celld boundary gate requires an isolated Nix build sandbox"
    exit 2
  }
  let tmp = (mktemp -d)
  try {
    for crate in ["onix-kiln-core" "kiln-provider-api" "kiln-standalone"] {
      let tree = (^cargo tree -p $crate --edges normal --locked --offline)
      check-tree $crate $tree
    }

    # r[verify kiln.celld.dependency_boundary.scenario.optional]
    # Actual standalone/core/provider tests run without the Celld runtime or S3
    # credentials; the three real dependency trees above exclude Worker/V8.
    ^cargo test -p onix-kiln-core -p kiln-provider-api -p kiln-standalone --lib --locked --offline

    # r[verify kiln.celld.dependency_boundary.scenario.import]
    # The negative case edits ONLY an independently copied disposable workspace.
    # It both imports a real implementation type into core and resolves that edge
    # through Cargo; the same gate must report the specific offending edge.
    let ws = ($tmp | path join "workspace")
    cp -r . $ws
    let forbidden_src = ($ws | path join "crates" "celld-forbidden-runtime" "src")
    mkdir $forbidden_src
    ([
      "[package]"
      'name = "celld-forbidden-runtime"'
      'version = "0.0.0"'
      'edition = "2024"'
      "[lib]"
      'path = "src/lib.rs"'
      ""
    ] | str join "\n") | save -f ($ws | path join "crates" "celld-forbidden-runtime" "Cargo.toml")
    "pub struct ForbiddenRuntime;\n" | save -f ($forbidden_src | path join "lib.rs")

    let core_toml_path = ($ws | path join "crates" "kiln-core" "Cargo.toml")
    let core_toml = (open --raw $core_toml_path)
    $core_toml
    | str replace "[dependencies]\n" "[dependencies]\ncelld-forbidden-runtime = { path = \"../celld-forbidden-runtime\" }\n"
    | save -f $core_toml_path

    let core_lib_path = ($ws | path join "crates" "kiln-core" "src" "lib.rs")
    let core_lib = (open --raw $core_lib_path)
    $"($core_lib)\npub use celld_forbidden_runtime::ForbiddenRuntime;\n" | save -f $core_lib_path

    let injected_tree = (do {
      cd $ws
      ^cargo check -p onix-kiln-core --lib --offline
      ^cargo tree -p onix-kiln-core --edges normal --offline
    })

    let report = try {
      check-tree "onix-kiln-core" $injected_tree
      null
    } catch {|err|
      $err.msg
    }
    if $report == null {
      error make { msg: "Celld boundary gate accepted a real forbidden core import" }
    }
    if (not ($report | str contains "onix-kiln-core: forbidden runtime dependency edge: ")) or (not ($report | str contains "celld-forbidden-runtime")) {
      error make { msg: $"Celld boundary gate did not identify the forbidden dependency edge:\n($report)" }
    }
    print $report
    rm -rf $tmp
  } catch {|err|
    rm -rf $tmp
    error make { msg: $err.msg }
  }
}
