## Core / Shell Preservation Invariant

`crates/kiln-core/src/fleet/tokens.rs` MUST compile under `#![no_std]` + `alloc` with zero OS clocks, environment reads, filesystem access, or provider imports. Token hashing uses domain-tagged BLAKE3 over explicit byte inputs, expiry checks accept explicit `now_ms: u64`, and revocation checks delegate to `revocation-view-core` (`evaluate_operator_revocation` / `lookup_revocation`).

## 1. Scoped API Tokens & PR Approval Gate (`crates/kiln-core/src/fleet/tokens.rs`)

- **Token Representation & Hashing**:
  - Issued tokens use ASCII prefix `kiln_` followed by bounded high-entropy payload characters.
  - Only the domain-tagged BLAKE3 digest (`"kiln.fleet.api-token.v1"`) is persisted in `TokenRecord::token_hash` alongside `id: ContentId`, `label`, `prefix_hint`, `scope: TokenScope`, `repositories: Vec<String>` (empty or explicit `owner/repo` / glob patterns), `created_ms`, `expires_at_ms`, and `revoked_ms`.
  - Role-based scopes: `TokenScope::Admin` (maps to `AccessTier::OperatorWrite`), `TokenScope::RepoWriter` (maps to `AccessTier::PeerWrite` within scoped repositories), `TokenScope::PrAuthor` (limited PR/branch submission and status writes within scoped repositories), and `TokenScope::ReadOnly` (maps to `AccessTier::PublicRead`).
- **Verification & Revocation**:
  - `evaluate_token_access` hashes the presented `Bearer` token, performs constant-time digest lookup against `TokenLedger`, checks repository scope, rejects expired tokens (`now_ms >= expires_at_ms`), rejects locally revoked tokens (`revoked_ms.is_some()`), and evaluates `revocation-view-core` currentness when an authority `RevocationSnapshot` is supplied (failing closed on revoked, wrong-source, or stale/incomplete snapshots).
- **Interactive PR Contributor Approval Gate (`PrApprovalLedger`)**:
  - Tracks `(repository, pr_number, head_rev)` gates (`PrApprovalRecord`) with `author`, `author_association`, `status: PrApprovalStatus` (`Approved | Pending | Denied`), `approved_by`, and `decided_ms`.
  - Configured `trusted_associations` (e.g., `OWNER`, `MEMBER`, `COLLABORATOR`) auto-admit as `Approved` without raising a blocking gate.
  - Untrusted associations (`FIRST_TIME_CONTRIBUTOR`, `CONTRIBUTOR`, `NONE`, or unknown) transition to `Pending` until an `Admin` or scoped `RepoWriter` approves that exact `(repository, pr_number, head_rev)`. Any new `head_rev` (e.g., force-push) invalidates prior approval and creates a fresh `Pending` record.

## 2. Normalized SQLite Tables (`crates/kiln-implementer/src/lib.rs`)

- Extend `SCHEMA` in `crates/kiln-implementer/src/lib.rs` with three idempotent normalized tables:
  - `fleet_api_tokens`: `id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, label TEXT NOT NULL, scope TEXT NOT NULL, repositories_json TEXT NOT NULL, created_ms INTEGER NOT NULL, expires_at_ms INTEGER, revoked_ms INTEGER, revoked_by TEXT`.
  - `fleet_pr_approvals`: `id TEXT PRIMARY KEY, repository TEXT NOT NULL, pr_number INTEGER NOT NULL, head_rev TEXT NOT NULL, author TEXT NOT NULL, author_association TEXT NOT NULL, status TEXT NOT NULL, created_ms INTEGER NOT NULL, decided_ms INTEGER, decided_by TEXT, UNIQUE(repository, pr_number, head_rev)`.
  - `nix_build_reuse`: `drv_hash TEXT PRIMARY KEY, out_path TEXT NOT NULL, nar_hash TEXT NOT NULL, commit_rev TEXT NOT NULL, repository TEXT NOT NULL, recorded_ms INTEGER NOT NULL`.
- **Rollback-Journal Compatibility**:
  - `Implementer::open` continues to initialize `SCHEMA` without forcing `PRAGMA journal_mode = WAL`, preserving compatibility with `Implementer::open_read_only` (`sqlite_header_names_wal` safety invariant).

## 3. Fleet HTTP Auth, Endpoints & Registry Parity (`crates/kiln-fleet`)

- **Endpoints**:
  - `GET /v1/tokens` (`AccessTier::OperatorWrite` or `PublicRead` redacted summary for caller-owned scope — operator-gated per `ENTRY_POINTS` / `FLEET_RPC_REGISTRY`, returning metadata with `token_hash` and raw secret omitted).
  - `POST /v1/tokens` (`AccessTier::OperatorWrite`): mints a new token, stores only `token_hash`, returns raw `kiln_...` once in creation response.
  - `POST /v1/tokens/{id}/revoke` (`AccessTier::OperatorWrite`): marks token revoked and updates revocation state.
  - `GET /v1/approvals` (`AccessTier::PublicRead`): lists pending/decided `PrApprovalRecord` entries (optional `?status=pending&repository=...` bounded query params).
  - `POST /v1/approvals/{id}/approve` (`AccessTier::OperatorWrite` or repo-scoped `RepoWriter`): approves or denies a pending `(repository, pr_number, head_rev)` gate.
- **Bearer + Tailscale Identity**:
  - `crates/kiln-fleet/src/api.rs` and `identity.rs` inspect `Authorization: Bearer <token>` when present and verify it via `evaluate_token_access`; when absent, fall back to Tailscale/loopback `PeerIdentity`. Invalid, expired, or revoked Bearer headers fail closed with `401`/`403` without falling back to unauthenticated or peer IP trust.
- **Registry Parity**:
  - Register all 5 routes in `FLEET_RPC_REGISTRY` (`crates/kiln-core/src/fleet/rpc_registry.rs`), `ENTRY_POINTS` (`FLEET_API` in `crates/kiln-core/src/implementation/authority/entry_points.rs`), `crates/kiln-fleet/src/cli.rs`, and `crates/kiln-fleet/src/mcp.rs`.

## 4. Multi-Server Remote-Auto-Discovering CLI (`crates/kiln-fleet/src/client.rs`)

- **Configuration (`~/.config/kiln/hosts.toml`)**:
  - Declares named host blocks containing `url = "http://host:port"`, optional `token` or `token_env` (never persisted back to repo files), and `remotes = ["github.com/OnixResearch/*"]`.
- **Deterministic Resolution Precedence**:
  1. Explicit `--server <url>` CLI flag.
  2. `KILN_FLEET_SERVER` environment variable.
  3. Local repository `git config --get kiln.url` (if inside a git/jj worktree).
  4. `~/.config/kiln/hosts.toml` matching normalized origin remote (`jj git remote list` / `git remote get-url origin` normalized from `ssh://`, `git@host:org/repo.git`, or `https://host/org/repo.git` to `host/org/repo`) against `remotes` globs.
- Refuses malformed `hosts.toml`, ambiguous/invalid URLs, or unmatched repositories with clear diagnostics.
