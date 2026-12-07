# Node 0 of workflows/kiln-wave-gate.ncl: Automated wave verification & bounded evidence bundler.

def make_fixture_dir [dir: string, run_id: string, commit: string, review_body: string, write_rc: bool, write_receipt: bool, tamper_ev: bool, policy_sha: string] {
    mkdir $dir
    let ev_body = $"fixture evidence ($run_id)\n"
    $ev_body | save -f ($dir | path join "evidence.md")
    let ev_sha = ($ev_body | hash sha256)
    let meta_sha = if $tamper_ev { "0000000000000000000000000000000000000000000000000000000000000000" } else { $ev_sha }
    { run_id: $run_id, candidate_commit: $commit, evidence_sha256: $meta_sha } | to json | save -f ($dir | path join "run-meta.json")
    if not ($review_body | is-empty) {
        $review_body | save -f ($dir | path join "astra-review.md")
    }
    if $write_rc {
        "0" | save -f ($dir | path join "astra-rc.txt")
    }
    if $write_receipt {
        let main_list = (^jj file list -r main workflows/prompts/wave-gate-astra.md | complete)
        let pol = if ($main_list.exit_code == 0) and (not ($main_list.stdout | str trim | is-empty)) {
            let mp = (^jj file show -r main workflows/prompts/wave-gate-astra.md | complete)
            let mr = (^jj log -r main -n 1 --no-graph -T "commit_id" | complete)
            { source: "trusted_main", rev: ($mr.stdout | str trim), sha: (if ($policy_sha | is-empty) { ($mp.stdout | hash sha256) } else { $policy_sha }) }
        } else {
            let pin_path = ($env.HOME | path join ".config" "kiln" "wave-gate-policy.sha256")
            let ext_pin = if ($pin_path | path exists) { open --raw $pin_path | str trim } else { "" }
            { source: "external_operator_pin", rev: $ext_pin, sha: (if ($policy_sha | is-empty) { $ext_pin } else { $policy_sha }) }
        }
        {
            run_id: $run_id
            candidate_commit: $commit
            evidence_sha256: $ev_sha
            policy_source: $pol.source
            policy_rev: $pol.rev
            policy_sha256: $pol.sha
            review_sha256: ($review_body | hash sha256)
            model: "underclass/gpt-6.2-astra"
            exit_code: 0
        } | to json | save -f ($dir | path join "astra-receipt.json")
    }
}

def pipe_for [dir: string, run_id: string] {
    let m = (open ($dir | path join "run-meta.json"))
    $"WAVE_RUN_DIR=($dir)\nWAVE_RUN_ID=($run_id)\nWAVE_EVIDENCE_SHA256=($m.evidence_sha256)\n"
}

def run_verdict_parser_self_test [kiln_dir: string, run_dir: string] {
    let parser = ($kiln_dir | path join "workflows" "scripts" "wave-gate-verdict.nu")
    let test_root = ($run_dir | path join "verdict-selftest")
    if ($test_root | path exists) { rm -rf $test_root }

    let full_valid = ([
        "reviewed by gpt-6.2-astra"
        "# Wave Gate Review Report"
        "## Verdict Summary"
        "All checks verified."
        "## Completeness vs Cairn Tasks"
        "Complete."
        "## Rising Tides & Regression Check"
        "Clean."
        "## Lattice-First & Aspen/Molten Architecture"
        "Verified."
        "## Zero-Python / Zero-POSIX Compliance"
        "Clean."
        "## Blocking Findings"
        "None."
        "## Non-Blocking Notes"
        "None."
        "WAVE_GATE_VERDICT=PASS"
    ] | str join "\n") + "\n"

    let live_commit = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | str trim)

    # Case 1: complete valid report bound to live_commit with matching receipt/digests (--dry-run: never writes wave-gate.verdict) -> exit 0
    let d_pass = ($test_root | path join "pass")
    make_fixture_dir $d_pass "selftest-1" $live_commit $full_valid true true false ""
    let r_pass = ((pipe_for $d_pass "selftest-1") | ^nu --stdin $parser --dry-run | complete)
    let pass_wrote_no_verdict = not (($d_pass | path join "wave-gate.verdict") | path exists)

    # Case 2: incomplete report missing the 4 review axes -> exit non-zero
    let d_incomp = ($test_root | path join "incomp")
    make_fixture_dir $d_incomp "selftest-2" $live_commit "reviewed by gpt-6.2-astra\n# Wave Gate Review Report\n## Verdict Summary\nPass.\n## Blocking Findings\nNone.\n## Non-Blocking Notes\nNone.\nWAVE_GATE_VERDICT=PASS\n" true true false ""
    let r_incomp = ((pipe_for $d_incomp "selftest-2") | ^nu --stdin $parser --dry-run | complete)

    # Case 3: missing Non-Blocking Notes section -> exit non-zero
    let d_nonotes = ($test_root | path join "nonotes")
    let missing_notes = ($full_valid | str replace "## Non-Blocking Notes\nNone.\n" "")
    make_fixture_dir $d_nonotes "selftest-3b" $live_commit $missing_notes true true false ""
    let r_nonotes = ((pipe_for $d_nonotes "selftest-3b") | ^nu --stdin $parser --dry-run | complete)

    # Case 4: PASS with non-empty blocking findings -> exit non-zero
    let d_bf = ($test_root | path join "bf")
    let pass_with_bf = ($full_valid | str replace "## Blocking Findings\nNone." "## Blocking Findings\n1. unresolved defect")
    make_fixture_dir $d_bf "selftest-3" $live_commit $pass_with_bf true true false ""
    let r_bf = ((pipe_for $d_bf "selftest-3") | ^nu --stdin $parser --dry-run | complete)

    # Case 5: missing exit-code receipt -> exit non-zero
    let d_norc = ($test_root | path join "norc")
    make_fixture_dir $d_norc "selftest-4" $live_commit $full_valid false true false ""
    let r_norc = ((pipe_for $d_norc "selftest-4") | ^nu --stdin $parser --dry-run | complete)

    # Case 6: tampered evidence digest mismatch -> exit non-zero
    let d_tamper = ($test_root | path join "tamper")
    make_fixture_dir $d_tamper "selftest-5" $live_commit $full_valid true true true ""
    let r_tamper = ((pipe_for $d_tamper "selftest-5") | ^nu --stdin $parser --dry-run | complete)

    # Case 7: contradictory double verdict -> exit non-zero
    let d_dup = ($test_root | path join "dup")
    make_fixture_dir $d_dup "selftest-6" $live_commit ($full_valid + "WAVE_GATE_VERDICT=FAIL\n") true true false ""
    let r_dup = ((pipe_for $d_dup "selftest-6") | ^nu --stdin $parser --dry-run | complete)

    # Case 8: all headings present in order, but empty review axes -> exit non-zero
    let d_empty_axes = ($test_root | path join "empty_axes")
    let empty_axes = ([
        "reviewed by gpt-6.2-astra"
        "# Wave Gate Review Report"
        "## Verdict Summary"
        "All checks verified."
        "## Completeness vs Cairn Tasks"
        "## Rising Tides & Regression Check"
        "## Lattice-First & Aspen/Molten Architecture"
        "## Zero-Python / Zero-POSIX Compliance"
        "## Blocking Findings"
        "None."
        "## Non-Blocking Notes"
        "None."
        "WAVE_GATE_VERDICT=PASS"
    ] | str join "\n") + "\n"
    make_fixture_dir $d_empty_axes "selftest-8" $live_commit $empty_axes true true false ""
    let r_empty_axes = ((pipe_for $d_empty_axes "selftest-8") | ^nu --stdin $parser --dry-run | complete)

    # Case 9: leading blank line before attribution -> exit non-zero (must be physical line 1 col 1)
    let d_lead_blank = ($test_root | path join "lead_blank")
    make_fixture_dir $d_lead_blank "selftest-9" $live_commit ("\n" + $full_valid) true true false ""
    let r_lead_blank = ((pipe_for $d_lead_blank "selftest-9") | ^nu --stdin $parser --dry-run | complete)

    # Case 10: embedded WAVE_GATE_VERDICT= token inside prose -> exit non-zero
    let d_prose_tok = ($test_root | path join "prose_tok")
    let prose_tok = ($full_valid | str replace "All checks verified." "See WAVE_GATE_VERDICT=FAIL note.")
    make_fixture_dir $d_prose_tok "selftest-10" $live_commit $prose_tok true true false ""
    let r_prose_tok = ((pipe_for $d_prose_tok "selftest-10") | ^nu --stdin $parser --dry-run | complete)

    # Case 11: duplicate Blocking Findings heading smuggling a defect -> exit non-zero
    let d_dup_bf = ($test_root | path join "dup_bf")
    let dup_bf = ($full_valid | str replace "## Non-Blocking Notes" "## Blocking Findings\n1. smuggled defect\n## Non-Blocking Notes")
    make_fixture_dir $d_dup_bf "selftest-11" $live_commit $dup_bf true true false ""
    let r_dup_bf = ((pipe_for $d_dup_bf "selftest-11") | ^nu --stdin $parser --dry-run | complete)

    # Case 12: whitespace-padded final verdict line -> exit non-zero
    let d_pad = ($test_root | path join "pad_verdict")
    let pad_verdict = ($full_valid | str replace "WAVE_GATE_VERDICT=PASS" "  WAVE_GATE_VERDICT=PASS  ")
    make_fixture_dir $d_pad "selftest-12" $live_commit $pad_verdict true true false ""
    let r_pad = ((pipe_for $d_pad "selftest-12") | ^nu --stdin $parser --dry-run | complete)

    # Case 12b: stale candidate commit rejected at verdict time even when all artifact digests mutually match -> exit non-zero
    let d_stale_verdict = ($test_root | path join "stale_verdict")
    make_fixture_dir $d_stale_verdict "selftest-12b" "0000000000000000000000000000000000000000" $full_valid true true false ""
    let r_stale_verdict = ((pipe_for $d_stale_verdict "selftest-12b") | ^nu --stdin $parser --dry-run | complete)
    let stale_verdict_rejected = ($r_stale_verdict.exit_code != 0) and ($r_stale_verdict.stderr | str contains "binding check failed")

    # Case 12c: tampered/unpinned policy_sha256 rejected at verdict time -> exit non-zero
    let d_bad_policy = ($test_root | path join "bad_policy")
    make_fixture_dir $d_bad_policy "selftest-12c" $live_commit $full_valid true true false "deadbeef00000000000000000000000000000000000000000000000000000000"
    let r_bad_policy = ((pipe_for $d_bad_policy "selftest-12c") | ^nu --stdin $parser --dry-run | complete)
    let bad_policy_rejected = ($r_bad_policy.exit_code != 0) and ($r_bad_policy.stderr | str contains "policy_bound=false")

    # Case 12d: mismatched stdin WAVE_RUN_ID vs run-meta.json rejected -> exit non-zero
    let r_wrong_run_id = ((pipe_for $d_pass "wrong-run-id") | ^nu --stdin $parser --dry-run | complete)
    let wrong_run_id_rejected = ($r_wrong_run_id.exit_code != 0) and ($r_wrong_run_id.stderr | str contains "binding check failed")

    # Case 12d2: missing or mismatched stdin WAVE_EVIDENCE_SHA256 at Node 2 rejected -> exit non-zero
    let r_miss_sha = ($"WAVE_RUN_DIR=($d_pass)\nWAVE_RUN_ID=selftest-1\n" | ^nu --stdin $parser --dry-run | complete)
    let r_bad_sha = ($"WAVE_RUN_DIR=($d_pass)\nWAVE_RUN_ID=selftest-1\nWAVE_EVIDENCE_SHA256=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n" | ^nu --stdin $parser --dry-run | complete)
    let verdict_sha_enforced = ($r_miss_sha.exit_code != 0) and ($r_bad_sha.exit_code != 0)

    # Case 12e: Node 1 handoff rejects internally consistent dir whose digest disagrees with upstream stdin WAVE_EVIDENCE_SHA256 -> exit non-zero
    let astra_script = ($kiln_dir | path join "workflows" "scripts" "wave-gate-astra.nu")
    let d_handoff_bad = ($test_root | path join "handoff_bad")
    make_fixture_dir $d_handoff_bad "selftest-12e" $live_commit $full_valid true true false ""
    let r_handoff_bad = ($"WAVE_RUN_DIR=($d_handoff_bad)\nWAVE_RUN_ID=selftest-12e\nWAVE_EVIDENCE_SHA256=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n" | ^nu --stdin $astra_script --check-handoff | complete)
    let handoff_mismatch_rejected = ($r_handoff_bad.exit_code != 0) and ($r_handoff_bad.stderr | str contains "upstream handoff mismatch")

    # Case 12f: Node 1 handoff accepts matching upstream WAVE_RUN_ID + WAVE_EVIDENCE_SHA256 -> exit 0
    let pass_meta = (open ($d_pass | path join "run-meta.json"))
    let r_handoff_ok = ($"WAVE_RUN_DIR=($d_pass)\nWAVE_RUN_ID=selftest-1\nWAVE_EVIDENCE_SHA256=($pass_meta.evidence_sha256)\n" | ^nu --stdin $astra_script --check-handoff | complete)
    let handoff_match_accepted = ($r_handoff_ok.exit_code == 0) and ($r_handoff_ok.stdout | str contains "HANDOFF_OK=true")

    # Case 13: factory-loop aspen stage rejects ONLY failed CI verdict (all other receipts valid incl. positive test counts)
    let factory_script = ($kiln_dir | path join "workflows" "scripts" "factory-loop.nu")
    let d_fl_fail = ($test_root | path join "fl_failed_ci")
    mkdir $d_fl_fail
    { run_id: "fl-test-1", candidate_commit: $live_commit, run_dir: $d_fl_fail } | to json | save -f ($d_fl_fail | path join "run-meta.json")
    { run_id: "fl-test-1", candidate_commit: $live_commit, exit_code: 0 } | to json | save -f ($d_fl_fail | path join "build-graph.json")
    { run_id: "fl-test-1", candidate_commit: $live_commit, cairn_status_rc: 0, change_graph_rc: 0, readiness_status: "not_requested", readiness_rc: 0, adapter_cairn_test_rc: 0 } | to json | save -f ($d_fl_fail | path join "cairn-readiness.json")
    { run_id: "fl-test-1", candidate_commit: $live_commit, verdict: "FAIL", arms: [] } | to json | save -f ($d_fl_fail | path join "ci-steps.json")
    { run_id: "fl-test-1", candidate_commit: $live_commit, speculative_train_rc: 0, speculative_train_passed: 3, fleet_delivery_rc: 0, fleet_delivery_passed: 39 } | to json | save -f ($d_fl_fail | path join "merge-train.json")
    let r_fl_fail = ($"FACTORY_RUN_DIR=($d_fl_fail)\n" | ^nu --stdin $factory_script aspen | complete)
    let fl_fail_isolated = ($r_fl_fail.exit_code != 0) and ($r_fl_fail.stderr | str contains "prerequisite stage receipts did not pass")

    # Case 14: factory-loop rejects stale candidate_commit mismatch with explicit candidate-mismatch diagnostic
    let d_fl_stale = ($test_root | path join "fl_stale_commit")
    mkdir $d_fl_stale
    { run_id: "fl-test-2", candidate_commit: "0000000000000000000000000000000000000000", run_dir: $d_fl_stale } | to json | save -f ($d_fl_stale | path join "run-meta.json")
    { run_id: "fl-test-2", candidate_commit: "0000000000000000000000000000000000000000", exit_code: 0 } | to json | save -f ($d_fl_stale | path join "build-graph.json")
    { run_id: "fl-test-2", candidate_commit: "0000000000000000000000000000000000000000", cairn_status_rc: 0, change_graph_rc: 0, readiness_status: "not_requested", readiness_rc: 0, adapter_cairn_test_rc: 0 } | to json | save -f ($d_fl_stale | path join "cairn-readiness.json")
    { run_id: "fl-test-2", candidate_commit: "0000000000000000000000000000000000000000", verdict: "PASS", arms: [] } | to json | save -f ($d_fl_stale | path join "ci-steps.json")
    { run_id: "fl-test-2", candidate_commit: "0000000000000000000000000000000000000000", speculative_train_rc: 0, speculative_train_passed: 3, fleet_delivery_rc: 0, fleet_delivery_passed: 39 } | to json | save -f ($d_fl_stale | path join "merge-train.json")
    let r_fl_stale = ($"FACTORY_RUN_DIR=($d_fl_stale)\n" | ^nu --stdin $factory_script aspen | complete)
    let fl_stale_isolated = ($r_fl_stale.exit_code != 0) and ($r_fl_stale.stderr | str contains "does not match bound candidate")

    # Case 15: factory-loop check-nonzero-tests rejects 0-passed Cargo filter output -> exit non-zero
    let r_zero_tests = ("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n" | ^nu --stdin $factory_script check-nonzero-tests | complete)
    # Case 16: factory-loop check-nonzero-tests accepts >0 passed output -> exit 0
    let r_pos_tests = ("test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n" | ^nu --stdin $factory_script check-nonzero-tests | complete)

    let ok = (
        ($r_pass.exit_code == 0)
        and $pass_wrote_no_verdict
        and ($r_incomp.exit_code != 0)
        and ($r_nonotes.exit_code != 0)
        and ($r_bf.exit_code != 0)
        and ($r_norc.exit_code != 0)
        and ($r_tamper.exit_code != 0)
        and ($r_dup.exit_code != 0)
        and ($r_empty_axes.exit_code != 0)
        and ($r_lead_blank.exit_code != 0)
        and ($r_prose_tok.exit_code != 0)
        and ($r_dup_bf.exit_code != 0)
        and ($r_pad.exit_code != 0)
        and $stale_verdict_rejected
        and $bad_policy_rejected
        and $wrong_run_id_rejected
        and $verdict_sha_enforced
        and $handoff_mismatch_rejected
        and $handoff_match_accepted
        and $fl_fail_isolated
        and $fl_stale_isolated
        and ($r_zero_tests.exit_code != 0)
        and ($r_pos_tests.exit_code == 0)
    )
    if ($test_root | path exists) { rm -rf $test_root }
    {
        ok: $ok
        summary: $"gate self-test [21 cases, --dry-run]: pass=($r_pass.exit_code), no_verdict_written=($pass_wrote_no_verdict), incomplete_axes=($r_incomp.exit_code), missing_notes=($r_nonotes.exit_code), empty_axes=($r_empty_axes.exit_code), lead_blank=($r_lead_blank.exit_code), prose_verdict_token=($r_prose_tok.exit_code), dup_bf_heading=($r_dup_bf.exit_code), padded_verdict=($r_pad.exit_code), stale_verdict_rejected=($stale_verdict_rejected), bad_policy_rejected=($bad_policy_rejected), wrong_run_id_rejected=($wrong_run_id_rejected), handoff_mismatch_rejected=($handoff_mismatch_rejected), handoff_match_accepted=($handoff_match_accepted), pass_with_blocking=($r_bf.exit_code), missing_rc=($r_norc.exit_code), digest_tamper=($r_tamper.exit_code), dup_verdict=($r_dup.exit_code), factory_failed_ci_isolated=($fl_fail_isolated), factory_stale_commit_isolated=($fl_stale_isolated), zero_tests_rejected=($r_zero_tests.exit_code), nonzero_tests_accepted=($r_pos_tests.exit_code), ok=($ok)"
    }
}

def audit_spec_scenarios [spec_path: string] {
    let raw = (open --raw $spec_path)
    # Extract every declared parent requirement marker `r[kiln.<id>]` (non-.scenario).
    let parent_reqs = (
        $raw
        | parse -r 'r\[(?P<id>kiln\.[a-z0-9_.]+)\]'
        | get id
        | where {|id| not ($id | str ends-with ".scenario") }
        | uniq
    )
    let parts = ($raw | split row "#### Scenario:")
    let scenario_blocks = ($parts | skip 1)
    let results = (
        $scenario_blocks
        | each {|blk|
            let ls = ($blk | lines | each {|l| $l | str trim } | where {|l| not ($l | is-empty) })
            let title = ($ls | get -o 0 | default "(untitled)")
            let parsed_markers = ($blk | parse -r 'r\[(?P<id>kiln\.[a-z0-9_.]+)\]' | get id)
            let marker = ($parsed_markers | get -o 0 | default "")
            let has_closed_scenario_marker = (not ($marker | is-empty)) and ($marker | str ends-with ".scenario")
            let parent_id = if $has_closed_scenario_marker { ($marker | str replace -r '\.scenario$' '') } else { "" }
            let parent_declared = (not ($parent_id | is-empty)) and ($parent_reqs | any {|p| $p == $parent_id })
            let g_idx = ($ls | enumerate | where {|e| ($e.item | str starts-with "- GIVEN ") and (($e.item | str length) > 10) } | get -o 0.index | default (-1))
            let w_idx = ($ls | enumerate | where {|e| ($e.item | str starts-with "- WHEN ") and (($e.item | str length) > 9) } | get -o 0.index | default (-1))
            let t_idx = ($ls | enumerate | where {|e| ($e.item | str starts-with "- THEN ") and (($e.item | str length) > 9) } | get -o 0.index | default (-1))
            let ordered_nonempty_gwt = ($g_idx >= 0) and ($w_idx > $g_idx) and ($t_idx > $w_idx)
            let ok = $has_closed_scenario_marker and $parent_declared and $ordered_nonempty_gwt
            {
                title: $title
                marker: $"r[($marker)]"
                parent_declared: $parent_declared
                ordered_gwt: $ordered_nonempty_gwt
                ok: $ok
            }
        }
    )
    let covered_parents = ($results | where {|r| $r.ok } | each {|r| $r.marker | str replace -r '^r\[' '' | str replace -r '\.scenario\]$' '' } | uniq)
    let all_parents_covered = (not ($parent_reqs | is-empty)) and ($parent_reqs | all {|p| $covered_parents | any {|c| $c == $p } })
    let all_ok = (not ($results | is-empty)) and ($results | all {|r| $r.ok }) and $all_parents_covered
    let lines_md = (
        $results
        | each {|r| $"  - `($r.marker)` [ok=($r.ok), parent=($r.parent_declared), ordered_nonempty_GWT=($r.ordered_gwt)] — ($r.title)" }
        | str join "\n"
    )
    {
        ok: $all_ok
        count: ($results | length)
        md: $"#### ($spec_path) [parent_reqs=($parent_reqs | length), covered_parents=($covered_parents | length), scenarios=($results | length), all_parents_covered=($all_parents_covered), all_scenarios_valid=($all_ok)]\n($lines_md)"
    }
}

def main [] {
    let stdin_ctx = ($in | default "" | str trim)
    let kiln_dir = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    cd $kiln_dir
    $env.CARGO_TARGET_DIR = ($kiln_dir | path join "target")
    $env.CARGO_INCREMENTAL = "0"
    $env.PATH = (
        $env.PATH
        | prepend ($env.HOME | path join ".cargo" "bin")
        | prepend ($env.HOME | path join ".local" "bin")
        | prepend ($env.HOME | path join ".nix-profile" "bin")
    )

    let run_id = $"run-(date now | format date '%Y%m%dT%H%M%S%f')-($nu.pid)"
    let env_dir = ($env.WAVE_RUN_DIR? | default "" | str trim)
    let run_dir = if not ($env_dir | is-empty) {
        let d = ($env_dir | path join $run_id)
        mkdir $d
        $d
    } else {
        let d = ($kiln_dir | path join "target" "wave-gate" $run_id)
        mkdir $d
        $d
    }

    # Bind diff, Lattice imports, Cairn checks, and Cargo tests to the exact same working tree (@).
    let rev = ($env.WAVE_REV? | default "@" | str trim)
    if $rev != "@" {
        error make { msg: $"fail-closed: WAVE_REV must be '@' so diff, Lattice imports, and Cargo tests verify one exact candidate [got ($rev)]" }
    }
    let commit_res = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
    let candidate_commit = ($commit_res.stdout | str trim)
    if ($commit_res.exit_code != 0) or ($candidate_commit | is-empty) {
        error make { msg: "fail-closed: unable to resolve exact jj commit_id for @" }
    }

    let jj_st = (^jj status | complete)
    let jj_log = (^jj log -r "@" -n 1 --no-graph | complete)
    let jj_stat = (^jj diff -r "@" --stat | complete)
    let jj_names = (^jj diff -r "@" --name-only | complete)
    if ($jj_st.exit_code != 0) or ($jj_log.exit_code != 0) or ($jj_stat.exit_code != 0) or ($jj_names.exit_code != 0) {
        error make { msg: $"fail-closed: jj discovery command failed [st=($jj_st.exit_code) log=($jj_log.exit_code) stat=($jj_stat.exit_code) names=($jj_names.exit_code)]" }
    }
    let changed_files = (
        $jj_names.stdout
        | lines
        | each {|l| $l | str trim }
        | where {|l| not ($l | is-empty) }
    )

    # Prioritize executable code & workflow diffs (excluding removed/vendored third-party trees under vendor/,
    # which remain visible in `jj diff --stat`) ahead of .cairn/ prose.
    let code_files = ($changed_files | where {|p| (not ($p | str starts-with ".cairn/")) and (not ($p | str starts-with "vendor/")) })
    let code_diff_txt = if ($code_files | is-empty) {
        "(no non-.cairn/non-vendor files changed)"
    } else {
        let raw = (^jj diff -r "@" --git ...$code_files | complete)
        if $raw.exit_code != 0 {
            error make { msg: $"fail-closed: jj diff --git failed [rc=($raw.exit_code)]" }
        }
        let lines_all = ($raw.stdout | lines)
        let max_lines = 15000
        if ($lines_all | length) > $max_lines {
            # For extra-large multi-crate implementation waves, emit a bounded excerpt plus full per-file diff stat
            # so the review stays under the stdin prompt budget while preserving full file/symbol visibility.
            let stat_code = (^jj diff -r "@" --stat ...$code_files | complete)
            let head_part = ($lines_all | first 6000 | str join "\n")
            let tail_part = ($lines_all | last 2000 | str join "\n")
            $"# Code Diff Stat [($lines_all | length) total lines across ($code_files | length) files]\n($stat_code.stdout | str trim)\n\n# First 6000 Diff Lines\n($head_part)\n\n# ...[($lines_all | length) total lines; omitted middle; see full stat & test logs]...\n\n# Last 2000 Diff Lines\n($tail_part)"
        } else {
            $lines_all | str join "\n"
        }
    }

    # Validate every changed Lattice workflow (.ncl) natively using upstream `lattice import --check`
    # (lock-free stateless validation added upstream in OnixResearch/lattice 23d72908 per Rising-Tides Mandate).
    let changed_ncl = ($changed_files | where {|p| ($p | str starts-with "workflows/") and ($p | str ends-with ".ncl") and ($p | path exists) })
    let lattice_checks = (
        $changed_ncl
        | each {|wf|
            let chk = (^lattice import --check --output json $wf | complete)
            let name = ($wf | path parse | get stem)
            let out_str = ($"($chk.stdout)($chk.stderr)" | str trim)
            { file: $wf, name: $name, import_rc: $chk.exit_code, import_out: $out_str, auth_rc: $chk.exit_code, auth_out: $out_str }
        }
    )
    let lattice_ok = ($lattice_checks | all {|c| ($c.import_rc == 0) })
    let lattice_report = if ($lattice_checks | is-empty) {
        "(no workflows/*.ncl modified in this wave)"
    } else {
        $lattice_checks
        | each {|c| $"- `($c.file)` -> `lattice import --check` rc=($c.import_rc) [`($c.import_out)`]" }
        | str join "\n"
    }

    let changed_nu = ($changed_files | where {|p| ($p | str ends-with ".nu") and ($p | path exists) })
    let nu_checks = (
        $changed_nu
        | each {|f|
            let chk = (^nu --ide-check 20 $f | complete)
            let diags = ($chk.stdout | lines | where {|l| $l | str contains '"type":"diagnostic"' } | length)
            { file: $f, rc: $chk.exit_code, diagnostics: $diags }
        }
    )
    let nu_ok = ($nu_checks | all {|c| ($c.rc == 0) and ($c.diagnostics == 0) })
    let nu_report = if ($nu_checks | is-empty) {
        "(no *.nu files modified in this wave)"
    } else {
        $nu_checks
        | each {|c| $"- `($c.file)` -> nu --ide-check rc=($c.rc), diagnostics=($c.diagnostics)" }
        | str join "\n"
    }

    let parser_test = (run_verdict_parser_self_test $kiln_dir $run_dir)
    let inv_ratchet = (^cargo test --locked -p kiln-conformance --test repo_invariants zero_python_and_zero_posix_ratchet | complete)
    # rg exit codes: 0 = matches found (forbidden!), 1 = zero matches (clean), >=2 = scan error (fail-closed!).
    let forbidden_scan = (^rg --files -g "*.py" -g "*.pyc" -g "*.sh" -g "!target/**" -g "!.jj/**" -g "!.git/**" -g "!vendor/**" -g "!vendor-cargo-deps/**" | complete)
    let forbidden_files = ($forbidden_scan.stdout | str trim)
    let forbidden_scan_clean = ($forbidden_scan.exit_code == 1) and ($forbidden_files | is-empty)
    let zero_inv_ok = ($inv_ratchet.exit_code == 0) and $forbidden_scan_clean

    let cairn_st = (^cairn status --root . | complete)
    let cairn_specs = (^cairn spec list --root . | complete)

    # Union caller-specified changes with auto-discovered changes (caller can only add, never narrow coverage).
    let explicit_changes = (
        $env.WAVE_CAIRN_CHANGES?
        | default ""
        | str trim
        | split row ","
        | each {|s| $s | str trim }
        | where {|s| not ($s | is-empty) }
    )
    let auto_changes = (
        $changed_files
        | where {|p| $p | str starts-with ".cairn/changes/" }
        | each {|p| $p | split row "/" | get -o 2 | default "" }
        | where {|n| not ($n | is-empty) }
        | uniq
    )
    let wave_changes = ($auto_changes | append $explicit_changes | uniq)

    # Verify EVERY changed Cairn package and EVERY individual scenario block fail-closed.
    let change_records = (
        $wave_changes
        | each {|chg|
            let show_res = (^cairn change show $chg --root . | complete)
            let comp_res = (^cairn review completeness --root . --change $chg | complete)
            let tasks_p = $".cairn/changes/($chg)/tasks.md"
            let tasks_txt = if ($tasks_p | path exists) {
                open --raw $tasks_p | str trim
            } else {
                "missing tasks.md"
            }
            let spec_files = (glob $".cairn/changes/($chg)/specs/*/spec.md")
            let spec_audits = ($spec_files | each {|sf| audit_spec_scenarios $sf })
            let specs_ok = (not ($spec_audits | is-empty)) and ($spec_audits | all {|a| $a.ok })
            let spec_md = if ($spec_audits | is-empty) {
                "missing delta spec.md"
            } else {
                $spec_audits | each {|a| $a.md } | str join "\n"
            }
            {
                ok: (($show_res.exit_code == 0) and ($comp_res.exit_code == 0) and $specs_ok)
                md: $"### Change: ($chg)\n- cairn change show rc=($show_res.exit_code), cairn review completeness rc=($comp_res.exit_code), specs_ok=($specs_ok)\n#### tasks.md\n```markdown\n($tasks_txt)\n```\n#### per-scenario delta spec validation\n($spec_md)"
            }
        }
    )
    let all_cairns_ok = ($change_records | all {|r| $r.ok })
    let change_reports = ($change_records | each {|r| $r.md } | str join "\n\n")

    # Union caller-specified packages with auto-discovered changed crates (never narrow mandatory coverage).
    let explicit_pkgs = (
        $env.WAVE_TEST_PACKAGES?
        | default ""
        | str trim
        | split row ","
        | each {|s| $s | str trim }
        | where {|s| not ($s | is-empty) }
    )
    let changed_crate_dirs = (
        $changed_files
        | where {|p| $p | str starts-with "crates/" }
        | each {|p| $p | split row "/" | get -o 1 | default "" }
        | where {|d| not ($d | is-empty) }
        | uniq
    )
    let auto_pkgs = (
        $changed_crate_dirs
        | each {|d|
            let toml_p = $"crates/($d)/Cargo.toml"
            if ($toml_p | path exists) {
                open $toml_p | get -o package.name | default ""
            } else {
                ""
            }
        }
        | where {|n| not ($n | is-empty) }
        | uniq
    )
    let base_pkgs = if ($auto_pkgs | is-empty) { ["kiln-conformance", "kiln-adapter-aspen"] } else { $auto_pkgs }
    let target_pkgs = ($base_pkgs | append $explicit_pkgs | uniq)
    let pkg_args = ($target_pkgs | each {|p| ["-p", $p] } | flatten)
    let targeted_res = (^cargo test --locked ...$pkg_args | complete)
    let conf_res = (^cargo test --locked -p kiln-conformance --test repo_invariants --test cairn_policy_drift | complete)

    let targeted_stdout_lines = (
        $targeted_res.stdout
        | lines
        | where {|l| ($l | str starts-with "running ") or ($l | str starts-with "test ") or ($l | str contains "FAILED") or ($l | str contains "failures:") }
    )
    let targeted_summary_lines = ($targeted_stdout_lines | where {|l| ($l | str starts-with "running ") or ($l | str starts-with "test result:") or ($l | str contains "FAILED") })
    let targeted_named_lines = (
        if ($targeted_stdout_lines | length) <= 1600 {
            $targeted_stdout_lines
        } else {
            $targeted_stdout_lines | first 1200 | append ["...(truncated middle test lines; all test result summaries preserved above)..."] | append ($targeted_stdout_lines | last 400)
        }
    )
    let targeted_stderr_tail = ($targeted_res.stderr | lines | where {|l| ($l | str contains "Running ") or ($l | str contains "error") or ($l | str contains "Doc-tests") } | last 80)
    let targeted_tail = ([
        "### Test Suite Summaries (all binaries)"
        ($targeted_summary_lines | str join "\n")
        ""
        "### Cargo Test Binaries (stderr)"
        ($targeted_stderr_tail | str join "\n")
        ""
        "### Named Test Results (stdout)"
        ($targeted_named_lines | str join "\n")
    ] | str join "\n")
    let conf_tail = ($"($conf_res.stdout)\n($conf_res.stderr)" | lines | where {|l| not ($l | str trim | is-empty) } | last 80 | str join "\n")
    let inv_tail = ($"($inv_ratchet.stdout)\n($inv_ratchet.stderr)" | lines | where {|l| not ($l | str trim | is-empty) } | last 40 | str join "\n")

    # Re-read jj commit_id AFTER all checks to prove the working tree never drifted during verification.
    let commit_after_res = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
    let candidate_commit_after = ($commit_after_res.stdout | str trim)
    let tree_immutable_during_run = ($commit_after_res.exit_code == 0) and ($candidate_commit_after == $candidate_commit)
    if not $tree_immutable_during_run {
        error make { msg: $"fail-closed: working tree drifted during verification [before=($candidate_commit), after=($candidate_commit_after)]" }
    }

    # Extract exact workflow_revision of workflows/kiln-factory-loop.ncl from the candidate's authority inspect output.
    let factory_auth = ($lattice_checks | where {|c| $c.name == "kiln-factory-loop" } | get -o 0)
    let expected_factory_wf_rev = if $factory_auth != null {
        let parsed = ($factory_auth.auth_out | parse -r '"workflow_revision"\s*:\s*"(?P<id>blake3:[0-9a-f]+)"')
        if ($parsed | is-empty) { "" } else { $parsed | first | get id }
    } else {
        ""
    }
    let factory_changed = ($changed_files | any {|p| ($p == "workflows/kiln-factory-loop.ncl") or ($p == "workflows/scripts/factory-loop.nu") })
    let factory_dirs = (glob ($kiln_dir | path join "target" "factory-loop" "factory-*") | sort | reverse)
    let matching_factory = (
        $factory_dirs
        | each {|fd|
            let mp = ($fd | path join "run-meta.json")
            let vp = ($fd | path join "FACTORY_VERDICT.txt")
            let mtp = ($fd | path join "merge-train.json")
            let lrp = ($fd | path join "lattice-run-record.txt")
            let lrjp = ($fd | path join "lattice-run-record.json")
            let wfsp = ($fd | path join "lattice-workflow-show.txt")
            if ($mp | path exists) and ($vp | path exists) and ($mtp | path exists) and ($lrp | path exists) and ($lrjp | path exists) and ($wfsp | path exists) {
                let m = (open $mp)
                let mt = (open $mtp)
                let lrj = (open $lrjp)
                let v_txt = (open --raw $vp | str trim)
                let lr_txt = (open --raw $lrp | str trim)
                let wfs_txt = (open --raw $wfsp | str trim)
                let wf_rev_matches = (not ($expected_factory_wf_rev | is-empty)) and ($wfs_txt | str contains $"workflow_revision: ($expected_factory_wf_rev)")
                let m_ms = ($m.started_epoch_ms? | default 0)
                let l_start = ($lrj.lifecycle?.started_epoch_ms? | default 0)
                let l_end = ($lrj.lifecycle?.finished_epoch_ms? | default 0)
                let ts_in_window = ($m_ms >= $l_start) and ($m_ms <= $l_end) and ($l_end > $l_start)
                let agreed = (
                    ($m.candidate_commit == $candidate_commit)
                    and ($mt.candidate_commit == $candidate_commit)
                    and ($mt.run_id == $m.run_id)
                    and ($mt.speculative_train_rc == 0)
                    and (($mt.speculative_train_passed? | default 0) > 0)
                    and ($mt.fleet_delivery_rc == 0)
                    and (($mt.fleet_delivery_passed? | default 0) > 0)
                    and ($v_txt | str contains "FACTORY_VERDICT=PASS")
                    and ($v_txt | str contains $"run_id=($m.run_id)")
                    and $wf_rev_matches
                    and $ts_in_window
                    and ($lrj.valid == true)
                    and ($lrj.lifecycle.failures == 0)
                    and ($lrj.lifecycle.node_count == 14)
                    and ($lr_txt | str contains "node 10 status=skipped")
                    and ($lr_txt | str contains "node 13 status=completed")
                )
                if $agreed {
                    { dir: $fd, run_id: $m.run_id, verdict: $v_txt, merge_train: (open --raw $mtp | str trim), lattice_record: $lr_txt, wf_rev: $expected_factory_wf_rev }
                } else { null }
            } else { null }
        }
        | where {|x| $x != null }
        | get -o 0
    )
    let factory_receipt_ok = (not $factory_changed) or ($matching_factory != null)
    let factory_receipt_md = if $matching_factory != null {
        $"Candidate-bound `kiln-factory-loop` Lattice run receipt [verified=true, run_id=($matching_factory.run_id), commit=($candidate_commit)]:\n```\n($matching_factory.verdict)\n```\nMerge-train counts receipt:\n```json\n($matching_factory.merge_train)\n```\nLattice runtime execution record:\n```\n($matching_factory.lattice_record)\n```"
    } else {
        $"[no verified candidate-bound kiln-factory-loop receipt for commit ($candidate_commit); required=($factory_changed)]"
    }

    let ev_body = ([
        "# Kiln Wave Gate Evidence Bundle"
        $"WAVE_RUN_ID=($run_id)"
        $"WAVE_CANDIDATE_COMMIT=($candidate_commit)"
        $"WAVE_CANDIDATE_COMMIT_PRE_POST_EQUAL=($tree_immutable_during_run)"
        $"WAVE_RUN_DIR=($run_dir)"
        $"WAVE_REV=($rev)"
        $"Caller context: ($stdin_ctx)"
        ""
        "## JJ Status & Diff Stat"
        "```"
        ($jj_log.stdout | str trim)
        ($jj_st.stdout | str trim)
        ($jj_stat.stdout | str trim)
        "```"
        ""
        "## Lattice Workflow, Nushell & Verdict Parser Self-Test"
        $lattice_report
        $nu_report
        $"- ($parser_test.summary)"
        ""
        "## Candidate-Bound Factory Loop Execution Receipt"
        $factory_receipt_md
        ""
        "## Executable Code & Workflow Diff (Non-.cairn Hunks)"
        "```diff"
        $code_diff_txt
        "```"
        ""
        "## Zero-Python / Zero-POSIX Invariant"
        $"- repo_invariants ratchet rc=($inv_ratchet.exit_code)"
        $"- forbidden file scan [*.py/*.pyc/*.sh outside vendor/]: [($forbidden_files)]"
        "```"
        $inv_tail
        "```"
        ""
        "## Cairn Status & Wave Changes (Complete Tasks + Per-Scenario Validation)"
        $"- cairn status rc=($cairn_st.exit_code)"
        $"- cairn spec list rc=($cairn_specs.exit_code)"
        $"- all_cairns_ok=($all_cairns_ok)"
        $"- wave changes: ($wave_changes | to json -r)"
        $change_reports
        ""
        "## Targeted Cargo Tests (--locked)"
        $"- packages: ($target_pkgs | to json -r)"
        $"- exit_code: ($targeted_res.exit_code)"
        "```"
        $targeted_tail
        "```"
        ""
        "## Kiln Conformance Suite (--locked -p kiln-conformance)"
        $"- exit_code: ($conf_res.exit_code)"
        "```"
        $conf_tail
        "```"
    ] | str join "\n")

    let ev_path = ($run_dir | path join "evidence.md")
    $ev_body | save -f $ev_path
    let ev_sha = ($ev_body | hash sha256)
    {
        run_id: $run_id
        candidate_commit: $candidate_commit
        evidence_sha256: $ev_sha
        run_dir: $run_dir
    } | to json | save -f ($run_dir | path join "run-meta.json")
    $run_dir | save -f ($kiln_dir | path join "target" "wave-gate" "last-run-dir.txt")

    print $"WAVE_RUN_DIR=($run_dir)"
    print $"WAVE_RUN_ID=($run_id)"
    print $"WAVE_CANDIDATE_COMMIT=($candidate_commit)"
    print $"WAVE_EVIDENCE_SHA256=($ev_sha)"
    print $"ZERO_INVARIANT_OK=($zero_inv_ok)"
    print $"LATTICE_OK=($lattice_ok)"
    print $"NU_OK=($nu_ok)"
    print $"PARSER_SELFTEST_OK=($parser_test.ok)"
    print $"ALL_CAIRNS_OK=($all_cairns_ok)"
    print $"FACTORY_RECEIPT_OK=($factory_receipt_ok)"
    print $"CAIRN_STATUS_RC=($cairn_st.exit_code)"
    print $"TARGETED_TESTS_RC=($targeted_res.exit_code)"
    print $"CONFORMANCE_TESTS_RC=($conf_res.exit_code)"

    if (not $zero_inv_ok) or (not $lattice_ok) or (not $nu_ok) or (not $parser_test.ok) or (not $all_cairns_ok) or (not $factory_receipt_ok) or ($cairn_st.exit_code != 0) or ($cairn_specs.exit_code != 0) or ($targeted_res.exit_code != 0) or ($conf_res.exit_code != 0) {
        print --stderr "Node 0 automated verification failed; inspect evidence.md"
        exit 1
    }
}
