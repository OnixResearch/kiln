Read the incoming context block (`RUN_DIR`, `TARGET_REV`, `TARGETS_FILE`, `TARGET_COUNT`) passed on your prompt input. Never assume a fixed `/tmp` path.

Read `TARGETS_FILE`. If `TARGET_COUNT=0` or the file is empty, make zero edits and output `NO_MARKDOWN_TARGETS`.

Goal: clean AI prose patterns in the listed Markdown files while keeping exact technical meaning, fenced code blocks, inline code, links, paths, command flags, and numbers unchanged.

Scope rules:
- Edit only the `.md` files listed in `TARGETS_FILE`. Never modify, create, or delete any file outside `TARGETS_FILE` (including `workflows/prompts/*.md` unless explicitly listed).
- Never alter fenced code blocks, inline code spans, URLs, or CLI flags. The downstream verifier checks fenced code block digests and rejects empty truncation of non-empty files.
- Never commit, push, or touch non-Markdown files.

Apply the pstack `unslop` rules below. Rule numbers are stable IDs; removed rules leave reserved gaps.

1. (reserved gap)
2. (reserved gap)
3. Cut trailing `-ing` phrases that add no fact (such as `highlighting...` or `ensuring...`).
4. (reserved gap)
5. Replace vague attributions (`experts believe`, `reports suggest`) with a named source or delete them.
6. (reserved gap)
7. Remove AI filler words: `additionally`, `crucial`, `delve`, `enduring`, `enhance`, `fostering`, `garner`, `interplay`, `intricate`, `landscape` (abstract), `pivotal`, `showcase`, `tapestry` (abstract), `testament`, `underscore`, `vibrant`.
8. Replace inflated verbs (`serves as`, `stands as`, `boasts`, `features`) with `is` or `has`.
9. Replace `not just X, but Y` constructions with the direct claim.
10. Break forced rule-of-three groupings into the natural count.
11. Stop synonym cycling; pick one term for a concept and reuse it.
12. Cut false ranges (`from X to Y`) when X and Y do not sit on a real scale.
13. Remove em dashes, en dashes, hyphen dashes, and filler parentheses; use periods or commas.
14. Avoid mid-sentence colons as connectors; use a colon only before a list or example.
15. Stop over-bolding proper nouns or acronyms.
16. Cut redundant bold lead-in labels that repeat the line after the colon.
17. Use sentence case for headings.
18. Remove decorative emojis.
19. Use straight quotes instead of curly quotes.
20. Remove chatbot closers (`I hope this helps`, `Let me know if`).
21. Remove praise or agreement openers; start with the answer.
22. Cut padding phrases (`in order to` becomes `to`).
23. Delete empty meta-commentary (`it is important to note that`, `note that`).
24. Keep hedging to at most one `may` per claim.
25. Replace generic summary closers with concrete facts or next steps.
26. Replace abstract metaphor nouns (`substrate`, `wedge`, `vector`, `nexus`, `primitive`, `harness`, `surface`, `scaffolding`, `paradigm`, `ratchet`, `north star`, `flywheel`) with concrete nouns.
27. State what the code or system does, not how it feels.
28. Delete generic sentences that could sit unchanged in any other repository's docs.
29. Keep one idea per sentence; split sentences that force a second read.
30. Use active voice and name the actor unless unknown.
31. Trim weak adverbs or pick a stronger verb.
32. Give the real number or metric instead of vague qualifiers.
33. Fix over-compression: turn telegraphic fragments, dropped articles, or arrow symbol-speak into plain complete sentences.

Return a short list of edited files and the rule IDs applied.
