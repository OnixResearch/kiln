# Node 1 of workflows/kiln-wave-gate.ncl: Astra 6.2 Gatekeeper via OMP (underclass/gpt-6.2-astra).

def main [--check-handoff] {
    let stdin_text = ($in | default "")
    let kiln_dir = ($env.KILN_REPO_ROOT? | default (pwd) | str trim)
    $env.PATH = (
        $env.PATH
        | prepend ($env.HOME | path join ".nix-profile" "bin")
        | prepend ($env.HOME | path join ".local" "bin")
    )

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
    let parsed_ev_sha = (
        $stdin_text
        | lines
        | where {|l| $l | str starts-with "WAVE_EVIDENCE_SHA256=" }
        | get -o 0
        | default ""
        | str substring 21..
        | str trim
    )
    if ($parsed_dir | is-empty) or ($parsed_run_id | is-empty) or ($parsed_ev_sha | is-empty) {
        error make { msg: "fail-closed: WAVE_RUN_DIR, WAVE_RUN_ID, and WAVE_EVIDENCE_SHA256 are all required from Node 0 stdin pipe" }
    }
    let run_dir = $parsed_dir

    let meta_path = ($run_dir | path join "run-meta.json")
    let ev_path = ($run_dir | path join "evidence.md")
    if not ($meta_path | path exists) or not ($ev_path | path exists) {
        error make { msg: $"fail-closed: missing run-meta.json or evidence.md in ($run_dir)" }
    }

    let meta = (open $meta_path)
    let actual_digest = (open --raw $ev_path | hash sha256)
    if ($meta.run_id != $parsed_run_id) or ($meta.evidence_sha256 != $parsed_ev_sha) or ($actual_digest != $parsed_ev_sha) {
        error make { msg: $"fail-closed: upstream handoff mismatch [pipe_run=($parsed_run_id) meta_run=($meta.run_id) pipe_sha=($parsed_ev_sha) meta_sha=($meta.evidence_sha256) disk_sha=($actual_digest)]" }
    }
    if $check_handoff {
        print "HANDOFF_OK=true"
        return
    }

    # Load gate policy from trusted `main` revision (fail-closed on jj error); if `main` does not yet list the file,
    # require an externally anchored operator pin at ~/.config/kiln/wave-gate-policy.sha256 (outside the candidate repo).
    let main_list = (^jj file list -r main workflows/prompts/wave-gate-astra.md | complete)
    if $main_list.exit_code != 0 {
        error make { msg: $"fail-closed: jj file list -r main failed [rc=($main_list.exit_code)]" }
    }
    let main_has_prompt = not ($main_list.stdout | str trim | is-empty)
    let policy_info = if $main_has_prompt {
        let main_prompt = (^jj file show -r main workflows/prompts/wave-gate-astra.md | complete)
        let main_rev = (^jj log -r main -n 1 --no-graph -T "commit_id" | complete)
        if ($main_prompt.exit_code != 0) or ($main_rev.exit_code != 0) {
            error make { msg: "fail-closed: unable to read trusted gate policy from main" }
        }
        { source: "trusted_main", rev: ($main_rev.stdout | str trim), text: $main_prompt.stdout }
    } else {
        let pin_path = ($env.HOME | path join ".config" "kiln" "wave-gate-policy.sha256")
        if not ($pin_path | path exists) {
            error make { msg: $"fail-closed: policy absent on main and external operator pin ($pin_path) missing" }
        }
        let external_pin = (open --raw $pin_path | str trim)
        let wt_text = (open --raw ($kiln_dir | path join "workflows" "prompts" "wave-gate-astra.md"))
        let wt_sha = ($wt_text | hash sha256)
        if ($external_pin | is-empty) or ($wt_sha != $external_pin) {
            error make { msg: $"fail-closed: bootstrap prompt sha256 ($wt_sha) != external operator pin ($external_pin)" }
        }
        { source: "external_operator_pin", rev: $external_pin, text: $wt_text }
    }
    let prompt_doc = $policy_info.text
    let policy_sha256 = ($prompt_doc | hash sha256)
    let evidence = (open --raw $ev_path)
    let full_prompt = $"($prompt_doc)\n\n---\n\n($evidence)"
    let prompt_file = ($run_dir | path join "astra-prompt.md")
    $full_prompt | save -f $prompt_file

    # Fail closed if the assembled prompt exceeds the bounded review budget (delivered over stdin to avoid Linux MAX_ARG_STRLEN).
    let max_prompt_chars = 650000
    let prompt_len = ($full_prompt | str length)
    if $prompt_len > $max_prompt_chars {
        error make { msg: $"fail-closed: astra prompt length ($prompt_len) exceeds max ($max_prompt_chars) chars; split wave before invoking --no-tools OMP" }
    }

    let res = ($full_prompt | ^omp --model underclass/gpt-6.2-astra --no-session --no-tools --no-lsp --thinking medium -p | complete)
    let combined = $"($res.stdout)($res.stderr)"
    $combined | save -f ($run_dir | path join "astra-review.log")
    $res.stdout | save -f ($run_dir | path join "astra-review.md")
    $"($res.exit_code)" | save -f ($run_dir | path join "astra-rc.txt")

    let review_sha256 = ($res.stdout | hash sha256)
    {
        run_id: $meta.run_id
        candidate_commit: $meta.candidate_commit
        evidence_sha256: $actual_digest
        policy_source: $policy_info.source
        policy_rev: $policy_info.rev
        policy_sha256: $policy_sha256
        review_sha256: $review_sha256
        model: "underclass/gpt-6.2-astra"
        exit_code: $res.exit_code
    } | to json | save -f ($run_dir | path join "astra-receipt.json")

    print $"WAVE_RUN_DIR=($run_dir)"
    print $"WAVE_RUN_ID=($meta.run_id)"
    print $"WAVE_EVIDENCE_SHA256=($actual_digest)"
    print $res.stdout

    if $res.exit_code != 0 {
        print --stderr $res.stderr
        exit $res.exit_code
    }
}
