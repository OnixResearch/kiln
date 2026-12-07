#!/usr/bin/env nu

const SHIMS = [
  "onix-deploy"
  "onix-worktree-gc"
  "kiln-hot-ship"
  "kiln-wf"
  "kiln-gc-score"
  "kiln-decision-log"
  "kiln-underclass-review"
]

def write-fake-bin [path: string, tag: string, code: int] {
  let body = (
    "#!/usr/bin/env nu\ndef --wrapped main [...args: string] {\n  print (\""
    + $tag
    + ":\" + ($args | str join \" \"))\n  exit "
    + ($code | into string)
    + "\n}\n"
  )
  $body | save -f $path
  ^chmod +x $path
}

def assert-eq [actual: any, expected: any, context: string] {
  if $actual != $expected {
    error make { msg: $"($context): expected ($expected), got ($actual)" }
  }
}

def main [] {
  const script_dir = (path self | path dirname)
  let repo_root = ($script_dir | path join ".." | path expand)
  let nu_bin = (which nu | first | get path | path expand)
  let env_bin = (which env | first | get path | path expand)
  let timeout_bin = (which timeout | first | get path)

  let tmp = (mktemp -d)
  let base_bin = ($tmp | path join "base-bin")
  mkdir $base_bin
  ^ln -s $nu_bin ($base_bin | path join "nu")
  ^ln -s $env_bin ($base_bin | path join "env")
  let base_path = [$base_bin]
  try {
    for bin_name in $SHIMS {
      let src_shim = ($repo_root | path join "tools" $bin_name)
      if not ($src_shim | path exists) {
        error make { msg: $"missing shim ($src_shim)" }
      }

      # 1. Symlinked shim resolves target/release/<bin> via real repo root, not symlink dir.
      let case1 = ($tmp | path join $"case1-($bin_name)")
      let fake_repo = ($case1 | path join "repo")
      let fake_tools = ($fake_repo | path join "tools")
      let fake_release = ($fake_repo | path join "target" "release")
      let link_dir = ($case1 | path join "local-bin")
      mkdir $fake_tools $fake_release $link_dir

      cp $src_shim ($fake_tools | path join $bin_name)
      ^chmod +x ($fake_tools | path join $bin_name)
      ^ln -s ($fake_tools | path join $bin_name) ($link_dir | path join $bin_name)
      write-fake-bin ($fake_release | path join $bin_name) $"release-($bin_name)" 0

      let r1 = (
        with-env {
          PATH: ([$link_dir] | append $base_path)
          KILN_REPO_ROOT: ""
          KILN_TOOL_SHIM_SEEN: ""
        } {
          ^$timeout_bin 5 ($link_dir | path join $bin_name) --help probe | complete
        }
      )
      assert-eq $r1.exit_code 0 $"case1 ($bin_name) exit code [stderr: ($r1.stderr)]"
      assert-eq ($r1.stdout | str trim) $"release-($bin_name):--help probe" $"case1 ($bin_name) stdout"

      # 2. Symlinked shim skips itself on PATH and dispatches to the next real binary.
      let case2 = ($tmp | path join $"case2-($bin_name)")
      let empty_repo = ($case2 | path join "repo")
      let empty_tools = ($empty_repo | path join "tools")
      let link2 = ($case2 | path join "local-bin")
      let sys2 = ($case2 | path join "sys-bin")
      mkdir $empty_tools $link2 $sys2

      cp $src_shim ($empty_tools | path join $bin_name)
      ^chmod +x ($empty_tools | path join $bin_name)
      ^ln -s ($empty_tools | path join $bin_name) ($link2 | path join $bin_name)
      write-fake-bin ($sys2 | path join $bin_name) $"sys-($bin_name)" 42

      let r2 = (
        with-env {
          PATH: ([$link2 $sys2] | append $base_path)
          KILN_REPO_ROOT: ""
          KILN_TOOL_SHIM_SEEN: ""
        } {
          ^$timeout_bin 5 ($link2 | path join $bin_name) --flag val | complete
        }
      )
      assert-eq $r2.exit_code 42 $"case2 ($bin_name) exit code [stderr: ($r2.stderr)]"
      assert-eq ($r2.stdout | str trim) $"sys-($bin_name):--flag val" $"case2 ($bin_name) stdout"

      # 3. Symlinked shim with NO target binary anywhere fails closed with 127 (zero recursion).
      let r3 = (
        with-env {
          PATH: ([$link2] | append $base_path)
          KILN_REPO_ROOT: ""
          KILN_TOOL_SHIM_SEEN: ""
        } {
          ^$timeout_bin 5 ($link2 | path join $bin_name) --help | complete
        }
      )
      assert-eq $r3.exit_code 127 $"case3 ($bin_name) fail-closed exit code [stderr: ($r3.stderr)]"
      if not ($r3.stderr | str contains "binary not found") {
        error make { msg: $"case3 ($bin_name) expected 'binary not found' in stderr, got: ($r3.stderr)" }
      }

      # 4. Pre-seeded recursion guard fails closed immediately with 127.
      let expanded_shim = (($empty_tools | path join $bin_name) | path expand)
      let r4 = (
        with-env {
          PATH: ([$link2 $sys2] | append $base_path)
          KILN_REPO_ROOT: ""
          KILN_TOOL_SHIM_SEEN: $expanded_shim
        } {
          ^$timeout_bin 5 ($link2 | path join $bin_name) --help | complete
        }
      )
      assert-eq $r4.exit_code 127 $"case4 ($bin_name) guard exit code [stderr: ($r4.stderr)]"
      if not ($r4.stderr | str contains "refusing recursive shim dispatch") {
        error make { msg: $"case4 ($bin_name) expected recursion refusal in stderr, got: ($r4.stderr)" }
      }
    }

    rm -rf $tmp
  } catch {|err|
    rm -rf $tmp
    error make $err
  }

  print $"PASS: all ($SHIMS | length) kiln tool shims verified across symlink, PATH-fallback, fail-closed, and recursion-guard cases"
}
