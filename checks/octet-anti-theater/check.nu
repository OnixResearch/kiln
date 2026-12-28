#!/usr/bin/env nu
# Octet anti-theater static lint gate enforcing Bans 1-4 fail-closed.
#
# Rules:
#   Ban 1: octet.anti_theater.ban1_self_hash_tautology
#   Ban 2: octet.anti_theater.ban2_self_referential_pubkey
#   Ban 3: octet.anti_theater.ban3_regalloc_unwrap_or_zero
#   Ban 4: octet.anti_theater.ban4_raw_fs_or_command_arg

def strip_cfg_test_and_track_lines [source: string] {
  let raw_lines = ($source | lines)
  mut prod_lines = []
  mut in_cfg_test = false
  mut brace_depth = 0
  mut saw_open = false

  for entry in ($raw_lines | enumerate) {
    let line_no = ($entry.index + 1)
    let line = $entry.item
    let trimmed = ($line | str trim)

    if $in_cfg_test {
      let opens = ($line | split chars | where {|c| $c == "{" } | length)
      let closes = ($line | split chars | where {|c| $c == "}" } | length)
      if $opens > 0 {
        $saw_open = true
      }
      $brace_depth = ($brace_depth + $opens - $closes)
      if (not $saw_open) and ($trimmed | str ends-with ";") {
        $in_cfg_test = false
      } else if $saw_open and ($brace_depth <= 0) {
        $in_cfg_test = false
        $brace_depth = 0
        $saw_open = false
      }
      continue
    }

    if ($trimmed == "#[cfg(test)]") or ($trimmed | str starts-with "#[cfg(test)] ") or ($trimmed | str starts-with "#[cfg(all(test,") {
      let after = ($trimmed | str replace --regex '^#\[cfg\([^\]]*\)\]' '' | str trim)
      let opens = ($after | split chars | where {|c| $c == "{" } | length)
      let closes = ($after | split chars | where {|c| $c == "}" } | length)
      if ($after | str ends-with ";") and ($opens == 0) {
        continue
      }
      if ($opens > 0) and (($opens - $closes) <= 0) {
        continue
      }
      $in_cfg_test = true
      $saw_open = ($opens > 0)
      $brace_depth = ($opens - $closes)
      continue
    }

    if ($trimmed | str starts-with "//") {
      continue
    }
    $prod_lines = ($prod_lines | append { line_no: $line_no, text: $line, trimmed: $trimmed })
  }
  $prod_lines
}

def is_allowlisted [rel_path: string, allowlist: list<string>] {
  let norm = ($rel_path | str replace --all '\\' '/' | str trim --left --char '.' | str trim --left --char '/')
  $allowlist | any {|prefix| ($norm == $prefix) or ($norm | str starts-with $prefix) }
}

def scan_file [file_path: string, rel_path: string, allowlist: list<string>] {
  let source = (open --raw $file_path)
  let prod = (strip_cfg_test_and_track_lines $source)
  mut findings = []
  mut self_hashed_bindings = {}
  let allow_ban4 = (is_allowlisted $rel_path $allowlist)
  let path_looks_compiler = (($rel_path | str downcase) =~ '(regalloc|codegen|compiler|stack|frame|isel|emit|lowering|ir)')

  for row in $prod {
    let ln = $row.line_no
    let text = $row.text

    # Track `let expected_... = blake3::hash(&subject)` bindings for multi-line Ban 1 detection.
    let bind_m = ($text | parse --regex 'let\s+(?:mut\s+)?(?P<var>expected_[A-Za-z0-9_]*)\s*=\s*(?:blake3::hash|blake3_hash_hex|Blake3Hex64::hash_bytes)\s*\(\s*&?(?P<subj>[A-Za-z0-9_.\(\)]+)\s*\)')
    if ($bind_m | is-not-empty) {
      let b = ($bind_m | first)
      $self_hashed_bindings = ($self_hashed_bindings | upsert $b.var $b.subj)
    }

    # --- BAN 1: Passing blake3::hash(x) as expected_* to a verifier on the same x ---
    let ban1_inline = ($text | parse --regex '(?P<sym>\b(?:verify|check|validate|assert)_[A-Za-z0-9_]*)\s*\((?P<args>[^;]*)\)')
    if ($ban1_inline | is-not-empty) {
      let m = ($ban1_inline | first)
      let args = $m.args
      let hash_m = ($args | parse --regex '(?:blake3::hash|blake3_hash_hex|Blake3Hex64::hash_bytes)\s*\(\s*&?(?P<subj>[A-Za-z0-9_.]+)\s*\)')
      if ($hash_m | is-not-empty) {
        let subj = ($hash_m | first | get subj)
        let without_hash = ($args | str replace --regex '(?:blake3::hash|blake3_hash_hex|Blake3Hex64::hash_bytes)\s*\([^)]*\)' '')
        if ($without_hash | str contains $subj) {
          $findings = ($findings | append {
            rule_id: "octet.anti_theater.ban1_self_hash_tautology"
            file: $rel_path
            line: $ln
            symbol: $m.sym
            message: $"self-hash tautology: passes blake3::hash\(($subj)\) as expected digest to ($m.sym) operating on the same value `($subj)`"
            remediation: "Compare against an independently sourced out-of-band expected Blake3Hex64 digest, never blake3::hash(x) of the same subject."
          })
        }
      } else {
        for kv in ($self_hashed_bindings | transpose var subj) {
          if ($args | str contains $kv.var) and ($args | str contains $kv.subj) {
            $findings = ($findings | append {
              rule_id: "octet.anti_theater.ban1_self_hash_tautology"
              file: $rel_path
              line: $ln
              symbol: $m.sym
              message: $"self-hash tautology: binding `($kv.var)` was computed via blake3::hash\(($kv.subj)\) and passed to ($m.sym) alongside `($kv.subj)`"
              remediation: "Compare against an independently sourced out-of-band expected Blake3Hex64 digest."
            })
          }
        }
      }
    }

    # --- BAN 2: Signature verification with pubkey deserialized from the same untrusted struct without PinnedTrustRoot ---
    if not ($text | str contains "PinnedTrustRoot") {
      let ban2_fn = ($text | parse --regex '(?P<sym>\b(?:verify_sig|verify_strict|verify_signature|ed25519_verify[A-Za-z0-9_:]*))\s*\((?P<args>[^;]*)\)')
      if ($ban2_fn | is-not-empty) {
        let m = ($ban2_fn | first)
        let pk_m = ($m.args | parse --regex '&?(?P<root>[a-zA-Z_][a-zA-Z0-9_]*)\.(?P<pk>pub_?key|public_key|verifying_key|pubkey_hex|signer_pubkey)\b')
        if ($pk_m | is-not-empty) {
          let root = ($pk_m | first | get root)
          let rest = ($m.args | str replace --regex '&?[a-zA-Z_][a-zA-Z0-9_]*\.(?:pub_?key|public_key|verifying_key|pubkey_hex|signer_pubkey)\b' '')
          if ($rest | str contains $"($root).") {
            $findings = ($findings | append {
              rule_id: "octet.anti_theater.ban2_self_referential_pubkey"
              file: $rel_path
              line: $ln
              symbol: $m.sym
              message: $"self-referential pubkey verification: ($m.sym) verifies fields of `($root)` using `($root)`'s own deserialized public key without PinnedTrustRoot"
              remediation: "Pass a non-deserializable `&PinnedTrustRoot` constructed from out-of-band trusted configuration."
            })
          }
        }
      }
      let ban2_method = ($text | parse --regex '(?P<root>[a-zA-Z_][a-zA-Z0-9_]*)\.(?P<pk>pub_?key|public_key|verifying_key)\.verify(?:_strict)?\s*\((?P<args>[^;]*)\)')
      if ($ban2_method | is-not-empty) {
        let m = ($ban2_method | first)
        if ($m.args | str contains $"($m.root).") {
          $findings = ($findings | append {
            rule_id: "octet.anti_theater.ban2_self_referential_pubkey"
            file: $rel_path
            line: $ln
            symbol: $"($m.root).($m.pk).verify"
            message: $"self-referential pubkey verification: `($m.root).($m.pk).verify(...)` verifies payload from the same struct `($m.root)` without PinnedTrustRoot"
            remediation: "Pass a non-deserializable `&PinnedTrustRoot` constructed from out-of-band trusted configuration."
          })
        }
      }
    }

    # --- BAN 3: .unwrap_or(0) / .unwrap_or_default() in compiler register/stack-offset tables ---
    let has_zero_fallback = ($text =~ '\.unwrap_or\s*\(\s*0(?:_?[iu](?:8|16|32|64|size))?\s*\)') or ($text =~ '\.unwrap_or_default\s*\(\s*\)')
    if $has_zero_fallback {
      let line_looks_reg_stack = (($text | str downcase) =~ '(reg_table|slot_table|stack_offset|frame_offset|offset_table|reg_map|spill_slot|vreg|phys_reg|reg_alloc|stack_slot|local_offset)')
      if $line_looks_reg_stack or ($path_looks_compiler and ($text =~ '\.get\s*\(')) {
        $findings = ($findings | append {
          rule_id: "octet.anti_theater.ban3_regalloc_unwrap_or_zero"
          file: $rel_path
          line: $ln
          symbol: "unwrap_or(0)"
          message: "silent zero-slot/register-0 fallback in compiler register/stack-offset lookup"
          remediation: "Return a typed Result error via `.ok_or(RegAllocError::MissingSlot(...))?` instead of `.unwrap_or(0)`."
        })
      }
    }

    # --- BAN 4: raw std::fs and raw Command::arg/args outside audited capability crates ---
    if not $allow_ban4 {
      let fs_m = ($text | parse --regex '(?P<sym>\bstd::fs::[a-z_][a-z0-9_]*)\s*\(')
      if ($fs_m | is-not-empty) {
        let sym = ($fs_m | first | get sym)
        $findings = ($findings | append {
          rule_id: "octet.anti_theater.ban4_raw_fs_or_command_arg"
          file: $rel_path
          line: $ln
          symbol: $sym
          message: $"raw filesystem call `($sym)` outside audited capability crates"
          remediation: "Route file operations through `bounded_tree_cap::BoundedTreeRoot` and `onix_fleet_wire_core::SafeAbsPath`."
        })
      }
      let cmd_m = ($text | parse --regex '(?P<sym>\b(?:std::process::)?Command::new)\s*\([^)]*\)\s*\.args?\s*\(')
      if ($cmd_m | is-not-empty) {
        let sym = ($cmd_m | first | get sym)
        $findings = ($findings | append {
          rule_id: "octet.anti_theater.ban4_raw_fs_or_command_arg"
          file: $rel_path
          line: $ln
          symbol: $"($sym).arg"
          message: "raw `Command::arg` / `Command::args` invocation outside audited capability crates"
          remediation: "Validate external arguments with `onix_fleet_wire_core::ArgvSafe` and `SafeAbsPath` or use audited `bounded-exec` adapters."
        })
      }
    }
  }

  $findings
}

def main [
  ...targets: string # Rust source files or directories to scan
  --allowlist: string = "checks/octet-anti-theater/allowlist-ratchet.json" # Audited Ban 4 allowlist ratchet
  --json # Emit structured JSON report
] {
  if ($targets | is-empty) {
    print -e "usage: nu checks/octet-anti-theater/check.nu [--allowlist PATH] [--json] <FILE_OR_DIR>..."
    exit 2
  }
  let ratchet = (open $allowlist)
  let allowed = $ratchet.audited_capability_allowlist
  if ($allowed | length) > $ratchet.max_allowlist_entries {
    print -e $"FAIL: audited_capability_allowlist length \(($allowed | length)\) exceeds ratchet ceiling \(($ratchet.max_allowlist_entries)\)"
    exit 1
  }

  mut rs_files = []
  for target in $targets {
    if ($target | path type) == "dir" {
      let found = (glob $"($target)/**/*.rs")
      $rs_files = ($rs_files | append $found)
    } else if ($target | path exists) {
      $rs_files = ($rs_files | append $target)
    } else {
      print -e $"FAIL: target does not exist: ($target)"
      exit 2
    }
  }

  mut all_findings = []
  for f in $rs_files {
    let file_findings = (scan_file $f $f $allowed)
    $all_findings = ($all_findings | append $file_findings)
  }

  if $json {
    let report = {
      schema: "onix.octet-anti-theater-report.v1"
      scanned_files: ($rs_files | length)
      violation_count: ($all_findings | length)
      passed: ($all_findings | is-empty)
      findings: $all_findings
    }
    print ($report | to json --indent 2)
  } else if ($all_findings | is-not-empty) {
    print -e $"FAIL: ($all_findings | length) Octet anti-theater violation\(s\) found:"
    for v in $all_findings {
      print -e $"  [($v.rule_id)] ($v.file):($v.line) \(($v.symbol)\): ($v.message)"
      print -e $"    remediation: ($v.remediation)"
    }
  } else {
    print $"PASS: 0 Octet anti-theater violations across ($rs_files | length) file\(s\)"
  }

  if ($all_findings | is-not-empty) {
    exit 1
  }
}
