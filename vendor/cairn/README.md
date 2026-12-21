# Cairn

<img width="240" height="240" alt="Cairn project logo" src="https://github.com/user-attachments/assets/5f3ecfb2-0abb-42c8-b03c-8cd35afa7b77" />

**Local change tracking and deterministic gates for repositories that humans and coding agents work on together.**

Cairn keeps a change's proposal, design, tasks, requirements, and evidence in the
repository. Its CLI checks those artifacts against policy and reports what is
ready, what is blocked, and which inputs a result applies to.

Use it when work spans multiple agent sessions, reviewers need more than a
"done" message, or CI needs a repeatable rule for accepting a change. It runs
locally without model calls. You still supply the implementation, tests, and
review judgment.

## Before and after

Before: a request in chat, a patch, and "tests passed."

With Cairn, the same work has a reviewable record:

| Question | Where the answer lives |
|---|---|
| What are we changing, and why? | `proposal.md` |
| What approach did we choose? | `design.md` |
| What remains to be done? | `tasks.md`, linked to requirements or local acceptance criteria |
| What behavior should change? | Delta specs under the active change |
| What is blocking progress? | Gate and readiness reports |
| Which inputs were checked? | Receipts with input, policy, and receipt hashes |

For example, a request to add JSON output becomes a change package. You replace
the generated draft with the intended output contract, implementation tasks,
and verification evidence. Cairn can then catch missing artifacts, broken
references, incomplete tasks, or stale required reviews before sync or archive.
The [tutorial](docs/tutorials/make-a-cairn.md) walks through this distinction.

## Install

The Nix package includes the policy and the pinned Nickel tools needed to
regenerate it:

```bash
nix profile install github:OnixResearch/cairn#cairn
cairn --version
```

These docs describe current `main`. For a tagged build, use
`github:OnixResearch/cairn/v0.2.1#cairn`; newer commands may require `main`.
The v0.2.1 package has recorded build and smoke results on
[x86_64 and aarch64 Linux](docs/aarch64-release-support.md).

The wrapper sets `CAIRN_POLICY` to the bundled default. Use `--policy PATH` to
select another checked JSON policy. Ordinary lifecycle commands read JSON;
they do not run Nickel.

## Try a change

Use a temporary directory first:

```bash
CAIRN_DEMO=$(mktemp -d)
cairn init --root "$CAIRN_DEMO"
cairn scaffold change add-json-output --root "$CAIRN_DEMO" \
  --request "Add a JSON output mode for the status command."
cairn scaffold change add-json-output --root "$CAIRN_DEMO" \
  --request "Add a JSON output mode for the status command." --execute
cairn gate proposal add-json-output --root "$CAIRN_DEMO"
cairn readiness add-json-output --root "$CAIRN_DEMO" --format summary
```

The first scaffold command previews writes; `--execute` creates the draft.
`init` creates `.cairn/specs/`, `.cairn/changes/`, and `.cairn/archive/`.
The new proposal, design, tasks, and delta specs live under
`.cairn/changes/add-json-output/`.

A generated draft can pass planning gates. That checks its structure and
references; it does not mean the requested feature exists. Edit the artifacts,
implement the work, and collect the evidence required by the selected profile.

For this draft, readiness reports:

```text
add-json-output: unavailable
  artifact: ready
  proposal: ready
  design: ready
  tasks: ready
  completion: unavailable
  sync: blocked
  archive: blocked
```

In a repository with an active change:

```bash
cairn workflow status add-json-output --root .
cairn gate tasks add-json-output --root .
cairn readiness add-json-output --root . --format summary
cairn validate --root .
```

When the change is ready, preview and execute its completion:

```bash
cairn sync add-json-output --root .
cairn sync add-json-output --root . --execute
cairn archive add-json-output --root .
CAIRN_ARCHIVE_DATE="$(date +%F)" cairn archive add-json-output --root . --execute
```

Sync applies delta requirements to accepted specs. Archive moves the completed
change out of the active set. Supply the archive date explicitly; otherwise it
defaults to `1970-01-01`. Both recheck blockers before writing. For work
that leaves accepted requirements unchanged, create a
[`no-spec-delta` change](docs/workflow-profiles.md) with local acceptance criteria
and a classification review.

## Agents and CI

Use `cairn --machine <command>` for a versioned JSON outcome, or start the local
MCP server:

```bash
cairn --machine validate --root .
cairn mcp --describe
cairn mcp
```

MCP exposes inspection and previews by default. Mutation tools require
`--allow-mutations`. Cairn also generates project-local
[agent workflows](docs/generated-agent-workflows.md) and provides
[bounded context and task selection](docs/selected-work.md).

In CI, inspect the command's verdict as well as its exit status; machine-envelope
`ok` means the command returned a result, not that the gate passed. Require the
appropriate checks in your merge or release process. Cairn controls its own
mutations, so direct file edits still need CI enforcement.

## Read next

- [Documentation index](docs/README.md) — guides by task.
- [Workflow profiles](docs/workflow-profiles.md) and [readiness](docs/change-readiness.md) — required artifacts and completion rules.
- [Lifecycle operations](docs/lifecycle.md) — requirements, task order, sync, archive, and migration.
- [MCP](docs/cairn-mcp.md), [machine outcomes](docs/cli-machine-contract.md), and [gate interchange](docs/gate-interchange.md) — integration contracts.
- [Architecture](docs/architecture.md) and [receipt compatibility](docs/receipt-compatibility.md) — policy, hashes, and stable fields.
- [Agent receipts](docs/agent-run-receipts.md), [Preserves receipts](docs/preserves-receipts.md), and [dependency updates](docs/preserves-dependency-bumps.md) — evidence handling.
- [Contributing](CONTRIBUTING.md) — source build, checks, and branch integration.

A passing receipt establishes the checks named by its schema. It does not prove
implementation correctness, review quality, or release safety.

## References and license

Related reading: [EARS requirements](https://doi.org/10.1109/RE.2009.9),
[Tiger Style](https://github.com/tigerbeetle/tigerbeetle/blob/main/docs/TIGER_STYLE.md),
and [Evermeta](https://evermeta.io/).
[Architecture references](docs/architecture.md#references) identify the sources
behind specific parts of Cairn.

`cairn-core`, gate contracts, the COB adapter, and reusable templates/examples use
`MIT OR Apache-2.0`. The CLI and repository docs use `AGPL-3.0-or-later`.
See the [license map](docs/licensing.md) for policy inputs and other components.

<!-- r[impl cairn.supersede.packaged_default_policy.docs] -->

<!-- r[impl cairn.artifact_workflow_contract.docs] -->

<!-- r[impl cairn.lifecycle_workflow_profiles.docs] -->

<!-- r[impl cairn.developer_loop_profiles.docs] -->

<!-- r[impl cairn.agent_guidance_context.docs] -->
