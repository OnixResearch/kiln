#!/usr/bin/env nu
# iMessage receiver contract (#71): the positive profile exports, and each
# negative profile is refused by the field it violates. The receiver itself is
# a documented no-go; only its contract is kept.
# r[verify kiln.imessage.receiver] r[verify kiln.imessage.receiver.contract]

def check-refused [slug: string, field: string] {
  let fixture = $"config/fixtures/negative-imessage-receiver-($slug).ncl"
  let res = (^nickel export $fixture | complete)
  if $res.exit_code == 0 {
    error make { msg: $"negative iMessage receiver profile exported: ($fixture)" }
  }
  let combined = $"($res.stdout)\n($res.stderr)"
  let needle = $"contract broken by the value of `($field)`"
  if not ($combined | str contains $needle) {
    error make { msg: $"($fixture) was refused without naming ($field):\n($combined)" }
  }
}

def main [] {
  const script_dir = (path self | path dirname)
  cd ($script_dir | path join ".." | path expand)

  let pos = (^nickel export config/fixtures/imessage-receiver-positive.ncl | complete)
  if $pos.exit_code != 0 {
    error make { msg: $"positive iMessage receiver profile failed:\n($pos.stderr)" }
  }

  check-refused "dynamic-destination" "dynamic_destination"
  check-refused "inline-secret" "inline_secret"
  check-refused "message-field" "message_fields"
  check-refused "over-message-bytes" "max_message_bytes"
  check-refused "zero-message-bytes" "max_message_bytes"
  check-refused "over-run-url-bytes" "max_run_url_bytes"
  check-refused "zero-run-url-bytes" "max_run_url_bytes"
  check-refused "payload-schema" "payload_schema"
  check-refused "recipient-handle" "recipient_handles"
  check-refused "run-url-base" "run_url_base"

  print "iMessage receiver profiles: positive exports, negatives refused by their fields"
}
