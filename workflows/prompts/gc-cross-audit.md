Audit the supplied decision trail (`decisions.tsv`) and diff bundle (`cross-audit-bundle.md`) for `OnixResearch/kiln`.

Role: independent cross-vendor reviewer (`gpt-6.2-astra`). Treat the author's claims as unverified until backed by concrete diff lines and verification logs in the inputs.

Check these four areas:
1. Trail completeness: every substantive edit in the diff must match a row in `decisions.tsv` with a specific `why`, `evidence`, and `result`. Flag silent edits, vague explanations, or omitted failed attempts.
2. Evidence honesty: compare claimed checks against the actual command logs in the bundle. Flag passes claimed without output, failing checks ignored, explicit omissions that hide risk, or test filters narrowed to hide breakages.
3. Scope and safety: flag relaxed `kiln-conformance` checks, newly added `#[allow(...)]` or `#[expect(...)]` on bug-class lints, added `unwrap()`, `expect()`, `panic!()`, `todo!()`, `split_at()`, wire format changes without compatibility proof, or leaked secrets.
4. Missed failure modes: name concrete edge cases, race conditions, teardown bugs, or invalid states the author missed.

Output format (follow strictly):
- Line 1 must start at column 1 with exact text `reviewed by gpt-6.2-astra` and no leading or trailing spaces.
- Heading: `# Cross-Audit Attention Report`
- Section `## Blocking Findings`: cite exact `file:line` or `decisions.tsv` row and failure mode, or write `None.`
- Section `## Non-Blocking Notes`: brief concrete notes, or write `None.`
- Do not write any verdict string inside prose sections.
- The final non-empty line must be the only verdict line in the entire output, and must be either `AUDIT_VERDICT=PASS` (zero blocking findings and intact evidence) or `AUDIT_VERDICT=FAIL` (one or more blocking findings, or missing or inconsistent evidence).
