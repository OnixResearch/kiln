# Scoped API Tokens, PR Contributor Approval Gate, and Multi-Server Remote CLI Specification Delta

## Purpose

Provide least-privilege, revocable personal and automation API tokens, interactive external-contributor PR approval gates, normalized rollback-journal-compatible SQLite storage, and multi-server remote-auto-discovering CLI configuration across `kiln-core`, `kiln-implementer`, and `kiln-fleet`.

## ADDED Requirements

### Requirement: Pure core models scoped, hashed, expiring, and revocable API tokens

r[kiln.sup.auth.token_model] `crates/kiln-core/src/fleet/tokens.rs` (`#![no_std]` + `alloc`) MUST represent personal and automation tokens with a `kiln_` prefix, store only domain-tagged BLAKE3 digests (`token_hash`) at rest, enforce role-based `TokenScope` (`Admin | RepoWriter | PrAuthor | ReadOnly`) and repository scopes, and evaluate expiry and `revocation-view-core` revocation deterministically.

#### Scenario: Raw token secret is hashed with BLAKE3 and never retained in ledger state

r[kiln.sup.auth.token_model.hash_at_rest]
- GIVEN issuance of a new `kiln_...` token with `label`, `TokenScope`, and optional repository globs
- WHEN `TokenLedger` records the issued `TokenRecord`
- THEN the ledger stores only the 32-byte domain-tagged BLAKE3 `token_hash` and non-secret metadata, and never persists or serializes the raw token secret

#### Scenario: Role and repository scopes reject out-of-scope requests

r[kiln.sup.auth.token_model.scope_enforcement]
- GIVEN a token with `TokenScope::RepoWriter` scoped to `["OnixResearch/kiln"]`
- WHEN `evaluate_token_access` checks a `PeerWrite` request targeting `"OnixResearch/kiln"` versus an `OperatorWrite` request or a write targeting `"OnixResearch/other"`
- THEN `"OnixResearch/kiln"` `PeerWrite` succeeds while both `OperatorWrite` and `"OnixResearch/other"` are denied with `403`

#### Scenario: Expired or revoked tokens fail closed

r[kiln.sup.auth.token_model.expiry_and_revocation]
- GIVEN a token whose `expires_at_ms <= now_ms`, whose `revoked_ms` is populated, or whose identity is revoked or unverifiable under `revocation-view-core`
- WHEN `evaluate_token_access` evaluates the token
- THEN access is denied before any protected handler or state mutation runs

### Requirement: Interactive PR approval gate protects execution from untrusted external contributors

r[kiln.sup.auth.pr_approval] `PrApprovalLedger` in `crates/kiln-core/src/fleet/tokens.rs` MUST evaluate contributor `AuthorAssociation` against configured `trusted_associations` and gate untrusted `(repository, pr_number, head_rev)` submissions until explicitly approved.

#### Scenario: Trusted association bypasses manual approval gate

r[kiln.sup.auth.pr_approval.trusted_auto]
- GIVEN a repository policy configuring `trusted_associations = [Owner, Member, Collaborator]` and a PR submitted by a `Member`
- WHEN `PrApprovalLedger` evaluates `(repository, pr_number, head_rev)`
- THEN the gate resolves immediately as `PrApprovalStatus::Approved` without queuing a pending approval record

#### Scenario: Untrusted contributor requires approval bound to exact head revision

r[kiln.sup.auth.pr_approval.untrusted_gate]
- GIVEN a PR submitted by a `FirstTimeContributor` or `None` association at `head_rev = rev_1`
- WHEN `PrApprovalLedger` evaluates the PR, receives an operator approval for `(repository, pr_number, rev_1)`, and subsequently observes a force-push to `head_rev = rev_2`
- THEN `rev_1` transitions from `Pending` to `Approved`, and `rev_2` opens a new `Pending` gate that blocks execution until `rev_2` is explicitly approved

### Requirement: Normalized SQLite tables preserve rollback-journal compatibility

r[kiln.sup.auth.sqlite_tables] `crates/kiln-implementer/src/lib.rs` MUST define normalized indexed tables `fleet_api_tokens`, `fleet_pr_approvals`, and `nix_build_reuse` inside `SCHEMA` while preserving rollback-journal mode compatibility.

#### Scenario: Rollback-journal open_read_only succeeds alongside new normalized tables

r[kiln.sup.auth.sqlite_tables.rollback_compat]
- GIVEN a SQLite ledger created or upgraded via `Implementer::open` with `fleet_api_tokens`, `fleet_pr_approvals`, and `nix_build_reuse` populated
- WHEN a separate diagnostic or observer process opens the database via `Implementer::open_read_only`
- THEN the database header remains in rollback-journal mode (non-WAL) and `open_read_only` succeeds without creating `-wal` or `-shm` sidecar files

### Requirement: Fleet API supports Bearer tokens alongside Tailscale identity with full registry parity

r[kiln.sup.auth.http_parity] `kiln-fleet` MUST expose `GET /v1/tokens`, `POST /v1/tokens`, `POST /v1/tokens/{id}/revoke`, `GET /v1/approvals`, and `POST /v1/approvals/{id}/approve`, authenticate `Authorization: Bearer kiln_...` tokens alongside Tailscale `PeerIdentity`, and maintain parity across `FLEET_RPC_REGISTRY`, `ENTRY_POINTS`, CLI, and MCP.

#### Scenario: Bearer token authentication coexists with Tailscale identity and fails closed on bad headers

r[kiln.sup.auth.http_parity.bearer_and_tailnet]
- GIVEN an HTTP request to `kiln-fleet` carrying an `Authorization: Bearer ...` header
- WHEN `api.rs` authenticates the request
- THEN a valid, non-expired, non-revoked token authenticates with its `TokenScope` even from a non-tailnet client, whereas a malformed, unknown, expired, or revoked Bearer token is rejected with HTTP `401` or `403` without falling back to `PeerIdentity`

#### Scenario: Token and approval endpoints match FLEET_RPC_REGISTRY and ENTRY_POINTS

r[kiln.sup.auth.http_parity.registry_sync]
- GIVEN the 5 token and approval endpoints (`GET /v1/tokens`, `POST /v1/tokens`, `POST /v1/tokens/{id}/revoke`, `GET /v1/approvals`, `POST /v1/approvals/{id}/approve`)
- WHEN conformance tests cross-check `FLEET_RPC_REGISTRY`, `authority::ENTRY_POINTS` (`FLEET_API`), `kiln-fleet/src/api.rs`, `cli.rs`, and `mcp.rs`
- THEN every route, `AccessTier` / `EntryClass`, CLI command, and MCP tool matches identically, and `GET /v1/tokens` never exposes `token_hash` or raw secrets

### Requirement: Remote-auto-discovering CLI resolves Fleet servers with deterministic precedence

r[kiln.sup.auth.remote_cli] `crates/kiln-fleet/src/client.rs` MUST support multi-server discovery via `~/.config/kiln/hosts.toml` wildcard `remotes` matching git/jj origin remotes, `git config kiln.url`, `KILN_FLEET_SERVER`, and `--server`.

#### Scenario: Server discovery obeys strict precedence order

r[kiln.sup.auth.remote_cli.precedence]
- GIVEN `--server`, `KILN_FLEET_SERVER`, `git config kiln.url`, and a matching entry in `~/.config/kiln/hosts.toml`
- WHEN `client.rs` resolves the target Fleet server
- THEN it selects `--server` over `KILN_FLEET_SERVER`, `KILN_FLEET_SERVER` over `git config kiln.url`, and `git config kiln.url` over `~/.config/kiln/hosts.toml`, failing closed with a diagnostic when no source resolves a valid server URL

#### Scenario: Wildcard hosts.toml entry matches normalized git and jj origin remotes

r[kiln.sup.auth.remote_cli.wildcard_and_auth]
- GIVEN `~/.config/kiln/hosts.toml` defining a host with `remotes = ["github.com/OnixResearch/*"]` and a credential reference, and a workspace whose `jj` or `git` origin remote is `git@github.com:OnixResearch/kiln.git` or `https://github.com/OnixResearch/kiln.git`
- WHEN `client.rs` discovers the server for the workspace
- THEN it normalizes the origin remote to `github.com/OnixResearch/kiln`, matches the wildcard host, and attaches the configured Bearer credential without leaking secrets in diagnostics
