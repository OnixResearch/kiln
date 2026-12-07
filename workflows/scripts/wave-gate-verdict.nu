# Node 2 of workflows/kiln-wave-gate.ncl: Fail-closed WAVE_GATE_VERDICT parser.

def main [--dry-run] {
    let stdin_text = ($in | default "")
    let parsed_dir = (
        $stdin_text
        | lines
        | where {|l| $l | str starts-with "WAVE_RUN_DIR=" }
        | get -o 0
        | default ""
        | str substring 13..
        | str trim
    )
    let parsed_run_id = (
        $stdin_text
        | lines
        | where {|l| $l | str starts-with "WAVE_RUN_ID=" }
        | get -o 0
        | default ""
        | str substring 12..
        | str trim
    )
    let parsed_ev_sha_lines = (
        $stdin_text
        | lines
        | where {|l| $l | str starts-with "WAVE_EVIDENCE_SHA256=" }
        | each {|l| $l | str substring 21.. | str trim }
        | where {|s| not ($s | is-empty) }
    )
    if ($parsed_dir | is-empty) or ($parsed_run_id | is-empty) or (($parsed_ev_sha_lines | length) != 1) {
        print "WAVE_GATE_VERDICT=FAIL"
        print --stderr "fail-closed: missing WAVE_RUN_DIR, WAVE_RUN_ID, or unique WAVE_EVIDENCE_SHA256 on stdin pipe"
        exit 1
    }
    let parsed_ev_sha = ($parsed_ev_sha_lines | first)
    let run_dir = $parsed_dir

    let meta_path = ($run_dir | path join "run-meta.json")
    let receipt_path = ($run_dir | path join "astra-receipt.json")
    let ev_path = ($run_dir | path join "evidence.md")
    let review_path = ($run_dir | path join "astra-review.md")
    let rc_path = ($run_dir | path join "astra-rc.txt")
    let verdict_path = ($run_dir | path join "wave-gate.verdict")

    # Fail closed if any required bound artifact is missing.
    for p in [$meta_path, $receipt_path, $ev_path, $review_path, $rc_path] {
        if not ($p | path exists) {
            if not $dry_run { "WAVE_GATE_VERDICT=FAIL\n" | save -f $verdict_path }
            print "WAVE_GATE_VERDICT=FAIL"
            print --stderr $"fail-closed: missing required artifact ($p)"
            exit 1
        }
    }

    let meta = (open $meta_path)
    let receipt = (open $receipt_path)
    let ev_sha = (open --raw $ev_path | hash sha256)
    let rev_raw = (open --raw $review_path)
    let rev_sha = ($rev_raw | hash sha256)
    let rc_val = (open --raw $rc_path | str trim)

    # Independently resolve the expected trusted policy provenance (main revision or external ~/.config/kiln/wave-gate-policy.sha256).
    let main_list = (^jj file list -r main workflows/prompts/wave-gate-astra.md | complete)
    let expected_policy = if ($main_list.exit_code == 0) and (not ($main_list.stdout | str trim | is-empty)) {
        let mp = (^jj file show -r main workflows/prompts/wave-gate-astra.md | complete)
        let mr = (^jj log -r main -n 1 --no-graph -T "commit_id" | complete)
        if ($mp.exit_code == 0) and ($mr.exit_code == 0) {
            { ok: true, source: "trusted_main", rev: ($mr.stdout | str trim), sha256: ($mp.stdout | hash sha256) }
        } else {
            { ok: false, source: "", rev: "", sha256: "" }
        }
    } else if $main_list.exit_code == 0 {
        let pin_path = ($env.HOME | path join ".config" "kiln" "wave-gate-policy.sha256")
        if ($pin_path | path exists) {
            let ext_pin = (open --raw $pin_path | str trim)
            if not ($ext_pin | is-empty) {
                { ok: true, source: "external_operator_pin", rev: $ext_pin, sha256: $ext_pin }
            } else {
                { ok: false, source: "", rev: "", sha256: "" }
            }
        } else {
            { ok: false, source: "", rev: "", sha256: "" }
        }
    } else {
        { ok: false, source: "", rev: "", sha256: "" }
    }

    # Fence verdict publication to the live working-tree candidate commit AND verify cryptographic binding across Node 0 & Node 1.
    let live_res = (^jj log -r "@" -n 1 --no-graph -T "commit_id" | complete)
    let live_commit = ($live_res.stdout | str trim)
    let policy_bound = (
        $expected_policy.ok
        and (($receipt.policy_source? | default "") == $expected_policy.source)
        and (($receipt.policy_rev? | default "") == $expected_policy.rev)
        and (($receipt.policy_sha256? | default "") == $expected_policy.sha256)
    )
    let binding_ok = (
        ($live_res.exit_code == 0)
        and (not ($live_commit | is-empty))
        and ($live_commit == $meta.candidate_commit)
        and ($parsed_run_id == $meta.run_id)
        and ($rc_val == "0")
        and ($receipt.exit_code == 0)
        and ($receipt.run_id == $meta.run_id)
        and ($receipt.candidate_commit == $meta.candidate_commit)
        and ($receipt.evidence_sha256 == $meta.evidence_sha256)
        and ($ev_sha == $meta.evidence_sha256)
        and ($parsed_ev_sha == $meta.evidence_sha256)
        and ($receipt.review_sha256 == $rev_sha)
        and $policy_bound
    )
    if not $binding_ok {
        if not $dry_run { "WAVE_GATE_VERDICT=FAIL\n" | save -f $verdict_path }
        print "WAVE_GATE_VERDICT=FAIL"
        print --stderr $"fail-closed: live-candidate/evidence/policy/review binding check failed [live=($live_commit) meta=($meta.candidate_commit) policy_bound=($policy_bound)]"
        exit 1
    }

    # Enforce exact physical line 1, column 1 attribution (no leading blank lines or whitespace).
    let raw_lines = ($rev_raw | lines)
    let physical_line_1 = ($raw_lines | get -o 0 | default "" | str trim --right --char "\r")
    let has_attribution = ($physical_line_1 == "reviewed by gpt-6.2-astra")

    let non_empty = (
        $raw_lines
        | each {|l| $l | str trim }
        | where {|l| not ($l | is-empty) }
    )

    # Verify all required ordered report sections appear EXACTLY ONCE (reject duplicate headings).
    let required_headings = [
        "# Wave Gate Review Report"
        "## Verdict Summary"
        "## Completeness vs Cairn Tasks"
        "## Rising Tides & Regression Check"
        "## Lattice-First & Aspen/Molten Architecture"
        "## Zero-Python / Zero-POSIX Compliance"
        "## Blocking Findings"
        "## Non-Blocking Notes"
    ]
    let heading_counts = (
        $required_headings
        | each {|h| ($non_empty | where {|l| $l == $h } | length) }
    )
    let all_headings_unique = ($heading_counts | all {|ct| $ct == 1 })
    let heading_indices = (
        $required_headings
        | each {|h|
            $non_empty | enumerate | where {|e| $e.item == $h } | get -o 0.index | default (-1)
        }
    )
    let all_headings_present = ($all_headings_unique and ($heading_indices | all {|idx| $idx >= 0 }))
    let headings_ordered = if $all_headings_present {
        ($heading_indices | window 2 | all {|pair| ($pair | get 0) < ($pair | get 1) })
    } else {
        false
    }

    # Require non-empty assessment body under every section heading (Summary, 4 axes, Blocking Findings, Non-Blocking Notes).
    let sections_non_empty = if ($all_headings_present and $headings_ordered) {
        let total = ($non_empty | length)
        let summary_through_bf_ok = ($heading_indices | skip 1 | window 2 | all {|pair| (($pair | get 1) - ($pair | get 0)) > 1 })
        let notes_idx = ($heading_indices | get 7)
        let notes_has_body = (($total - 1) - $notes_idx) > 1
        $summary_through_bf_ok and $notes_has_body
    } else {
        false
    }

    # Verify the ENTIRE span between `## Blocking Findings` and `## Non-Blocking Notes` is strictly `None.`.
    let bf_idx = ($heading_indices | get 6)
    let notes_idx = ($heading_indices | get 7)
    let blocking_clean = if ($all_headings_present and $headings_ordered) {
        let span_len = ($notes_idx - $bf_idx - 1)
        let bf_body = ($non_empty | skip ($bf_idx + 1) | first $span_len)
        (($bf_body | length) == 1) and (($bf_body | first) == "None.")
    } else {
        false
    }

    # Reject any WAVE_GATE_VERDICT= token embedded in prose AND require exact untrimmed final non-blank physical line.
    let verdict_token_lines = (
        $raw_lines
        | where {|l| $l | str contains "WAVE_GATE_VERDICT=" }
    )
    let raw_non_blank = (
        $raw_lines
        | each {|l| $l | str trim --right --char "\r" }
        | where {|l| not ($l | str trim | is-empty) }
    )
    let raw_last_line = if ($raw_non_blank | is-empty) { "" } else { $raw_non_blank | last }
    let has_pass = (
        $has_attribution
        and $all_headings_present
        and $headings_ordered
        and $sections_non_empty
        and $blocking_clean
        and ($raw_last_line == "WAVE_GATE_VERDICT=PASS")
        and (($verdict_token_lines | length) == 1)
    )

    if $has_pass {
        if not $dry_run { "WAVE_GATE_VERDICT=PASS\n" | save -f $verdict_path }
        print "WAVE_GATE_VERDICT=PASS"
    } else {
        if not $dry_run { "WAVE_GATE_VERDICT=FAIL\n" | save -f $verdict_path }
        print "WAVE_GATE_VERDICT=FAIL"
        print --stderr $"fail-closed: attribution=($has_attribution) headings=($all_headings_present) ordered=($headings_ordered) sections_non_empty=($sections_non_empty) blocking_clean=($blocking_clean) verdict_token_lines=($verdict_token_lines | to json -r) raw_last=($raw_last_line)"
        exit 1
    }
}
