#!/usr/bin/env nu
# Protected feature acceptance: command and bytes are frozen before dispatch.

use ./src/labels.nu [normalize-label]

def main [] {
  let cases = [
    ["  Hello   WORLD  " "hello-world"]
    ["\tA\nB\t" "a-b"]
    ["" ""]
    ["  " ""]
    ["Already-good_2!" "already-good_2!"]
    ["ÉLAN\u{2003}VITAL" "élan-vital"]
  ]
  let results = ($cases | each {|c|
    let val = ($c | get 0)
    let exp = ($c | get 1)
    { input: $val, actual: (normalize-label $val), expected: $exp }
  })
  let non_string_rejected = try {
    normalize-label 42
    false
  } catch {
    true
  }
  mkdir artifacts
  { cases: $results, non_string_rejected: $non_string_rejected }
  | to json -r
  | save -f artifacts/acceptance.json

  if not ($results | all {|row| $row.actual == $row.expected }) {
    error make { msg: $"normalize-label acceptance cases failed: ($results | to json -r)" }
  }
  if not $non_string_rejected {
    error make { msg: "non-string input accepted" }
  }
}
