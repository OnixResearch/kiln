#!/usr/bin/env python3
"""Comprehensive tests for tools/onix-worktree-gc."""

from __future__ import annotations

import http.server
import importlib.machinery
import importlib.util
import json
import os
import shutil
import socketserver
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

CLI_PATH = Path(__file__).resolve().parent.parent / "onix-worktree-gc"


def _load_cli_module():
    loader = importlib.machinery.SourceFileLoader("onix_worktree_gc", str(CLI_PATH))
    spec = importlib.util.spec_from_loader("onix_worktree_gc", loader)
    assert spec is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules["onix_worktree_gc"] = module
    loader.exec_module(module)
    return module


gc = _load_cli_module()


class _ClaimsServer:
    """Disposable local HTTP server returning mock Kiln `/v1/claims` JSON."""

    def __init__(self, claims: list[dict]) -> None:
        self.claims = claims
        self._server: socketserver.TCPServer | None = None
        self._thread: threading.Thread | None = None

    def __enter__(self) -> "_ClaimsServer":
        claims_ref = self.claims

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                if self.path != "/v1/claims":
                    self.send_response(404)
                    self.end_headers()
                    return
                body = json.dumps({"claims": claims_ref}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002
                return

        self._server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()

    @property
    def url(self) -> str:
        assert self._server is not None
        host, port = self._server.server_address
        return f"http://{host}:{port}/v1/claims"


def _git(cwd: Path, *args: str) -> str:
    res = subprocess.run(
        ["git", "-C", str(cwd), *args],
        capture_output=True,
        text=True,
        check=True,
    )
    return res.stdout.strip()


def _init_bare_and_clone(
    tmp: Path,
    org: str,
    repo: str,
    *,
    remote_name: str = "origin",
    github_url_remote: str | None = None,
) -> tuple[Path, Path]:
    """Create a local bare remote and clone it to `<tmp>/roots/<repo>`."""
    bare = tmp / "remotes" / org / f"{repo}.git"
    bare.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "--bare", "--initial-branch=main", str(bare)], check=True, capture_output=True)

    seed = tmp / "seed" / repo
    seed.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "--initial-branch=main", str(seed)], check=True, capture_output=True)
    _git(seed, "config", "user.email", "test@onix.invalid")
    _git(seed, "config", "user.name", "Onix Test")
    (seed / "README.md").write_text(f"# {org}/{repo}\n", encoding="utf-8")
    _git(seed, "add", "README.md")
    _git(seed, "commit", "-m", "initial")
    _git(seed, "remote", "add", "origin", str(bare))
    _git(seed, "push", "-u", "origin", "main")

    clone_dir = tmp / "roots" / repo
    clone_dir.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "clone", str(bare), str(clone_dir)], check=True, capture_output=True)
    _git(clone_dir, "config", "user.email", "test@onix.invalid")
    _git(clone_dir, "config", "user.name", "Onix Test")

    if remote_name != "origin":
        _git(clone_dir, "remote", "rename", "origin", remote_name)
    if github_url_remote is not None:
        # Configure a github/origin URL with org/repo while keeping local bare push/fetch
        _git(clone_dir, "remote", "add", "github", github_url_remote)

    return bare, clone_dir


class TestPureHelpers(unittest.TestCase):
    def test_parse_remote_repo_slug(self) -> None:
        self.assertEqual(
            gc.parse_remote_repo_slug("git@github.com:OnixResearch/kiln.git"),
            "onixresearch/kiln",
        )
        self.assertEqual(
            gc.parse_remote_repo_slug("https://github.com/brittonr/aspen.git"),
            "brittonr/aspen",
        )
        self.assertEqual(
            gc.parse_remote_repo_slug("ssh://git@github.com/onixcomputer/onix-core"),
            "onixcomputer/onix-core",
        )
        self.assertIsNone(gc.parse_remote_repo_slug("aspen://aspenv2/123"))
        self.assertIsNone(gc.parse_remote_repo_slug("rad://z3ogVWyrqsLrgPNCFtS9R72e98yoh"))
        self.assertIsNone(gc.parse_remote_repo_slug("/tmp/local-bare.git"))

    def test_classify_precedence(self) -> None:
        bucket, _ = gc.classify_worktree(
            is_claimed=True,
            is_prunable_or_missing=True,
            is_clean=False,
            is_pushed_to_remote=False,
        )
        self.assertEqual(bucket, gc.BUCKET_CLAIMED_SKIP)

        bucket, _ = gc.classify_worktree(
            is_claimed=False,
            is_prunable_or_missing=True,
            is_clean=None,
            is_pushed_to_remote=None,
        )
        self.assertEqual(bucket, gc.BUCKET_BROKEN_ADMIN)

        bucket, _ = gc.classify_worktree(
            is_claimed=False,
            is_prunable_or_missing=False,
            is_clean=False,
            is_pushed_to_remote=True,
        )
        self.assertEqual(bucket, gc.BUCKET_STALE_DIRTY)

        bucket, _ = gc.classify_worktree(
            is_claimed=False,
            is_prunable_or_missing=False,
            is_clean=True,
            is_pushed_to_remote=False,
        )
        self.assertEqual(bucket, gc.BUCKET_UNPUSHED)

        bucket, _ = gc.classify_worktree(
            is_claimed=False,
            is_prunable_or_missing=False,
            is_clean=True,
            is_pushed_to_remote=True,
        )
        self.assertEqual(bucket, gc.BUCKET_SAFE_PRUNE)


class TestWorktreeGCIntegration(unittest.TestCase):
    def _run_cli(self, *args: str, env_extra: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = os.environ.copy()
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            [str(CLI_PATH), *args],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def test_classification_and_apply_safety(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            _, aspen_repo = _init_bare_and_clone(
                tmp,
                "brittonr",
                "aspen",
                github_url_remote="git@github.com:brittonr/aspen.git",
            )
            _, claimed_repo = _init_bare_and_clone(
                tmp,
                "OnixResearch",
                "kiln",
                github_url_remote="https://github.com/OnixResearch/kiln.git",
            )

            roots_dir = tmp / "roots"
            wt_base = tmp / "worktrees"
            wt_base.mkdir(parents=True, exist_ok=True)

            # 1. SAFE_PRUNE (stray named worktree directly under roots_dir, clean + pushed)
            wt_safe_stray = roots_dir / "aspen-w1"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_safe_stray), "origin/main")

            # 2. SAFE_PRUNE (clean branch whose HEAD is ancestor of origin/main)
            wt_safe_branch = wt_base / "aspen-clean"
            _git(aspen_repo, "worktree", "add", "-b", "feat/clean", str(wt_safe_branch), "origin/main")

            # 3. STALE_DIRTY (untracked file)
            wt_dirty_untracked = wt_base / "aspen-dirty-untracked"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_dirty_untracked), "origin/main")
            (wt_dirty_untracked / "scratch.txt").write_text("keep me\n", encoding="utf-8")

            # 4. STALE_DIRTY (staged file)
            wt_dirty_staged = wt_base / "aspen-dirty-staged"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_dirty_staged), "origin/main")
            (wt_dirty_staged / "staged.txt").write_text("staged\n", encoding="utf-8")
            _git(wt_dirty_staged, "add", "staged.txt")

            # 5. STALE_DIRTY (unstaged tracked modification)
            wt_dirty_unstaged = wt_base / "aspen-dirty-unstaged"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_dirty_unstaged), "origin/main")
            (wt_dirty_unstaged / "README.md").write_text("modified\n", encoding="utf-8")

            # 6. UNPUSHED (clean tree, local commit ahead of origin/main)
            wt_unpushed = wt_base / "aspen-unpushed"
            _git(aspen_repo, "worktree", "add", "-b", "feat/unpushed", str(wt_unpushed), "origin/main")
            _git(wt_unpushed, "config", "user.email", "test@onix.invalid")
            _git(wt_unpushed, "config", "user.name", "Onix Test")
            (wt_unpushed / "new.txt").write_text("unpushed\n", encoding="utf-8")
            _git(wt_unpushed, "add", "new.txt")
            _git(wt_unpushed, "commit", "-m", "local unpushed work")

            # 7. BROKEN_ADMIN (directory deleted on disk without git worktree remove)
            wt_broken = wt_base / "aspen-broken"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_broken), "origin/main")
            shutil.rmtree(wt_broken)

            # 8. CLAIMED_SKIP (clean + pushed AND broken admin under claimed repo)
            wt_claimed = wt_base / "kiln-claimed"
            _git(claimed_repo, "worktree", "add", "--detach", str(wt_claimed), "origin/main")
            wt_claimed_broken = wt_base / "kiln-claimed-broken"
            _git(claimed_repo, "worktree", "add", "--detach", str(wt_claimed_broken), "origin/main")
            shutil.rmtree(wt_claimed_broken)

            claims = [
                {
                    "state": "open",
                    "fence": 1255,
                    "holder": {"tool": "antigravity", "host": "britton-desktop", "session": "s1"},
                    "scope": {"path": {"path": "tools"}, "target": {"repository": "onixresearch/kiln"}},
                }
            ]

            # Also ensure discovery descends into a root even if the root itself is a git repo
            roots_dir_git = roots_dir / ".git"
            if not roots_dir_git.exists():
                subprocess.run(["git", "init", "--initial-branch=main", str(roots_dir)], check=True, capture_output=True)

            with _ClaimsServer(claims) as srv:
                # Dry-run scan (default mode without `scan` subcommand)
                dry_res = self._run_cli(
                    "--json",
                    "--roots",
                    str(roots_dir),
                    "--claims-url",
                    srv.url,
                )
                self.assertEqual(dry_res.returncode, 0, msg=dry_res.stderr)
                report = json.loads(dry_res.stdout)

                self.assertFalse(report["apply"])
                self.assertEqual(report["claims_status"], "loaded")
                self.assertEqual(report["counts"][gc.BUCKET_SAFE_PRUNE], 2)
                self.assertEqual(report["counts"][gc.BUCKET_STALE_DIRTY], 3)
                self.assertEqual(report["counts"][gc.BUCKET_UNPUSHED], 1)
                self.assertEqual(report["counts"][gc.BUCKET_BROKEN_ADMIN], 1)
                self.assertEqual(report["counts"][gc.BUCKET_CLAIMED_SKIP], 2)

                by_path = {item["worktree_path"]: item for item in report["worktrees"]}
                self.assertEqual(by_path[str(wt_safe_stray)]["bucket"], gc.BUCKET_SAFE_PRUNE)
                self.assertTrue(by_path[str(wt_safe_stray)]["stray_in_root"])
                self.assertEqual(by_path[str(wt_safe_branch)]["bucket"], gc.BUCKET_SAFE_PRUNE)
                self.assertEqual(by_path[str(wt_dirty_untracked)]["bucket"], gc.BUCKET_STALE_DIRTY)
                self.assertEqual(by_path[str(wt_dirty_staged)]["bucket"], gc.BUCKET_STALE_DIRTY)
                self.assertEqual(by_path[str(wt_dirty_unstaged)]["bucket"], gc.BUCKET_STALE_DIRTY)
                self.assertEqual(by_path[str(wt_unpushed)]["bucket"], gc.BUCKET_UNPUSHED)
                self.assertEqual(by_path[str(wt_broken)]["bucket"], gc.BUCKET_BROKEN_ADMIN)
                self.assertEqual(by_path[str(wt_claimed)]["bucket"], gc.BUCKET_CLAIMED_SKIP)
                self.assertEqual(by_path[str(wt_claimed_broken)]["bucket"], gc.BUCKET_CLAIMED_SKIP)

                # Dry-run must not delete anything
                self.assertTrue(wt_safe_stray.exists())
                self.assertTrue(wt_safe_branch.exists())

                # Apply: removes ONLY SAFE_PRUNE and prunes unclaimed BROKEN_ADMIN
                apply_res = self._run_cli(
                    "scan",
                    "--apply",
                    "--json",
                    "--roots",
                    str(roots_dir),
                    "--claims-url",
                    srv.url,
                )
                self.assertEqual(apply_res.returncode, 0, msg=apply_res.stderr)
                apply_report = json.loads(apply_res.stdout)
                self.assertTrue(apply_report["apply"])

                # Primary checkouts still exist
                self.assertTrue(aspen_repo.exists())
                self.assertTrue(claimed_repo.exists())
                # SAFE_PRUNE removed
                self.assertFalse(wt_safe_stray.exists())
                self.assertFalse(wt_safe_branch.exists())
                # STALE_DIRTY, UNPUSHED, CLAIMED_SKIP preserved
                self.assertTrue(wt_dirty_untracked.exists())
                self.assertTrue(wt_dirty_staged.exists())
                self.assertTrue(wt_dirty_unstaged.exists())
                self.assertTrue(wt_unpushed.exists())
                self.assertTrue(wt_claimed.exists())

                # Unclaimed broken admin pruned; claimed broken admin NOT pruned
                aspen_porcelain = _git(aspen_repo, "worktree", "list", "--porcelain")
                self.assertNotIn(str(wt_broken), aspen_porcelain)
                kiln_porcelain = _git(claimed_repo, "worktree", "list", "--porcelain")
                self.assertIn(str(wt_claimed_broken), kiln_porcelain)

    def test_fail_closed_when_claims_server_unreachable(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            _, aspen_repo = _init_bare_and_clone(
                tmp,
                "brittonr",
                "aspen",
                github_url_remote="git@github.com:brittonr/aspen.git",
            )
            wt_safe = tmp / "worktrees" / "aspen-safe"
            _git(aspen_repo, "worktree", "add", "--detach", str(wt_safe), "origin/main")

            dead_url = "http://127.0.0.1:1/v1/claims"

            # Dry-run succeeds with warning on stderr
            dry_res = self._run_cli(
                "scan",
                "--roots",
                str(tmp / "roots"),
                "--claims-url",
                dead_url,
            )
            self.assertEqual(dry_res.returncode, 0, msg=dry_res.stderr)
            self.assertIn("warning:", dry_res.stderr.lower())
            self.assertTrue(wt_safe.exists())

            # --apply MUST fail closed without --ignore-claims
            fail_res = self._run_cli(
                "scan",
                "--apply",
                "--roots",
                str(tmp / "roots"),
                "--claims-url",
                dead_url,
            )
            self.assertNotEqual(fail_res.returncode, 0)
            self.assertIn("--ignore-claims", fail_res.stderr)
            self.assertTrue(wt_safe.exists())

            # --apply WITH --ignore-claims succeeds
            ok_res = self._run_cli(
                "scan",
                "--apply",
                "--ignore-claims",
                "--roots",
                str(tmp / "roots"),
                "--claims-url",
                dead_url,
            )
            self.assertEqual(ok_res.returncode, 0, msg=ok_res.stderr)
            self.assertFalse(wt_safe.exists())

    def test_new_creates_ephemeral_worktree_under_custom_root(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            _, kiln_repo = _init_bare_and_clone(
                tmp,
                "OnixResearch",
                "kiln",
                github_url_remote="git@github.com:OnixResearch/kiln.git",
            )
            custom_root = tmp / "custom-wt-root"

            res = self._run_cli(
                "new",
                "OnixResearch/kiln",
                "fix-hygiene",
                "origin/main",
                "--worktree-root",
                str(custom_root),
                "--roots",
                str(tmp / "roots"),
                "--json",
            )
            self.assertEqual(res.returncode, 0, msg=res.stderr)
            payload = json.loads(res.stdout)
            expected = custom_root / "OnixResearch" / "kiln" / "fix-hygiene"
            self.assertEqual(Path(payload["worktree_path"]), expected)
            self.assertTrue(expected.exists())
            self.assertTrue((expected / ".git").is_file())
            self.assertIn(str(expected), _git(kiln_repo, "worktree", "list", "--porcelain"))

            # Env var ONIX_WORKTREE_ROOT works when --worktree-root omitted
            env_root = tmp / "env-wt-root"
            res_env = self._run_cli(
                "new",
                "OnixResearch/kiln",
                "env-slug",
                "--roots",
                str(tmp / "roots"),
                env_extra={"ONIX_WORKTREE_ROOT": str(env_root)},
            )
            self.assertEqual(res_env.returncode, 0, msg=res_env.stderr)
            expected_env = env_root / "OnixResearch" / "kiln" / "env-slug"
            self.assertTrue(expected_env.exists())

            # Reject path traversal slug
            bad_res = self._run_cli(
                "new",
                "OnixResearch/kiln",
                "../escape",
                "--worktree-root",
                str(custom_root),
                "--roots",
                str(tmp / "roots"),
            )
            self.assertNotEqual(bad_res.returncode, 0)


if __name__ == "__main__":
    unittest.main()
