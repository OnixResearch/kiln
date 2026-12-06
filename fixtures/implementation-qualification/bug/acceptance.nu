#!/usr/bin/env nu
# Protected frozen reproducer: run with an immutable Nushell interpreter.

use ./src/ranges.nu [clamp]

def main [] {
  let cases = [
    [5 0 10 5]
    [-1 0 10 0]
    [11 0 10 10]
    [4 4 4 4]
    [-3 -5 -1 -3]
  ]
  let results = ($cases | each {|c|
    let v = ($c | get 0)
    let lo = ($c | get 1)
    let hi = ($c | get 2)
    let exp = ($c | get 3)
    { arguments: [$v $lo $hi], actual: (clamp $v $lo $hi), expected: $exp }
  })
  let reversed_rejected = try {
    clamp 5 10 0
    false
  } catch {
    true
  }
  mkdir artifacts
  { cases: $results, reversed_rejected: $reversed_rejected }
  | to json -r
  | save -f artifacts/acceptance.json

  if not ($results | all {|row| $row.actual == $row.expected }) {
    error make { msg: $"clamp acceptance cases failed: ($results | to json -r)" }
  }
  if not $reversed_rejected {
    error make { msg: "reversed bounds accepted" }
  }
}
