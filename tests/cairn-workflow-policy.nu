#!/usr/bin/env nu

const EXPECTED_POLICY = "kiln-default"

def assert-kiln-policy [payload: string] {
  let doc = ($payload | from json)
  let reported = ($doc | get -o policy | default "")
  if $reported != $EXPECTED_POLICY {
    let shown = if ($reported | is-empty) { "<missing>" } else { $reported }
    error make { msg: $"refusing cairn output: expected policy ($EXPECTED_POLICY), got ($shown)" }
  }
  $doc
}

def main [] {
  const script_dir = (path self | path dirname)
  let root = ($script_dir | path join ".." | path expand)
  cd $root

  ^cairn policy export --source cairn-policy/default.ncl --output cairn-policy/generated/cairn-policy.json --check

  # Plain `cairn validate --root .` (no --policy flag) must resolve to Kiln's
  # pinned policy (`kiln-default`) regardless of outer CAIRN_POLICY.
  let validate_output = (^cairn validate --root .)
  let val_doc = (assert-kiln-policy $validate_output)
  if ($val_doc.valid != true) or ($val_doc.policy != "kiln-default") {
    error make { msg: $"unexpected cairn validate result: ($validate_output)" }
  }

  let tmp = (mktemp -d)
  try {
    # Negative guard check: refuse a Cairn run whose reported policy is not Kiln's.
    let foreign_path = ($tmp | path join "foreign-policy.json")
    open --raw cairn-policy/generated/cairn-policy.json
    | from json
    | upsert name "lattice-default"
    | to json -i 2
    | save -f $foreign_path

    let foreign_output = (^cairn validate --root . --policy $foreign_path)
    let guard_err = try {
      assert-kiln-policy $foreign_output
      null
    } catch {|err|
      $err.msg
    }
    if $guard_err == null {
      error make { msg: "policy guard accepted a non-kiln-default Cairn run" }
    }
    if not ($guard_err | str contains "expected policy kiln-default, got lattice-default") {
      error make { msg: $"policy guard failed for an unexpected reason: ($guard_err)" }
    }

    # Self-contained live fixture so archiving repository changes never breaks this check.
    let fixture = ($tmp | path join "fixture")
    let change_dir = ($fixture | path join ".cairn" "changes" "policy-fixture")
    mkdir ($fixture | path join ".cairn" "specs")
    mkdir $change_dir
    {
      workflow_profile: {
        id: "spec-driven"
        source: "change_create"
        version: 1
      }
    } | to json -i 2 | save -f ($change_dir | path join "metadata.json")

    ([
      "# Verify workflow policy fixture"
      ""
      "## Why"
      ""
      "Keep workflow policy verification independent of archived repository changes so"
      "the spec-driven profile gate and negative policy checks stay reproducible."
      ""
      "## What Changes"
      ""
      "- Exercise the `spec-driven` proposal gate against a live self-contained fixture."
      ""
      "## Impact"
      ""
      "- **Files**: temporary fixture directory only."
      "- **Testing**: `tests/cairn-workflow-policy.nu`."
      "- **Out of scope**: repository source or lifecycle mutations."
      ""
    ] | str join "\n") | save -f ($change_dir | path join "proposal.md")

    let proposal_output = (^cairn gate proposal policy-fixture --root $fixture)
    let prop_doc = (assert-kiln-policy $proposal_output)
    if (
      ($prop_doc.valid != true)
      or ($prop_doc.verdict != "PASS")
      or ($prop_doc.workflow_profile != "spec-driven")
      or ($prop_doc.workflow_profile_compatibility_fallback != false)
    ) {
      error make { msg: $"unexpected cairn gate proposal output: ($proposal_output)" }
    }

    let missing_path = ($tmp | path join "missing-outcome.json")
    ^nickel export cairn-policy/fixtures/negative-missing-outcome-profile.ncl | save -f $missing_path
    let missing_res = (^cairn gate proposal policy-fixture --root $fixture --policy $missing_path | complete)
    if $missing_res.exit_code == 0 {
      error make { msg: "policy without outcome-machine passed a Cairn gate" }
    }
    if not ($missing_res.stderr | str contains "initial workflow profile is missing: outcome-machine") {
      error make { msg: $"missing outcome-machine profile failed for a different reason: ($missing_res.stderr)" }
    }

    rm -rf $tmp
    print "Cairn accepts kiln-default spec-driven policy, denies foreign policies, and denies missing outcome-machine"
  } catch {|err|
    rm -rf $tmp
    error make { msg: $err.msg }
  }
}
