"""Unit tests for tools/onix-deploy."""

from __future__ import annotations

import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import io
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest

ONIX_DEPLOY_PATH = str(Path(__file__).resolve().parents[1] / "onix-deploy")


def load_onix_deploy():
    loader = SourceFileLoader("onix_deploy_mod", ONIX_DEPLOY_PATH)
    spec = spec_from_loader(loader.name, loader)
    assert spec is not None
    mod = module_from_spec(spec)
    sys.modules[loader.name] = mod
    loader.exec_module(mod)
    return mod


onix_deploy = load_onix_deploy()


def parse_osc7501_sequences(stream: str) -> list[dict[str, str]]:
    """Decode OSC 7501 sequences matching crates/kiln-ui-core/src/terminal_protocol.rs."""
    results: list[dict[str, str]] = []
    for match in re.finditer(r"\x1b\]7501;([^\x1b\x07]+)(?:\x1b\\|\x07)", stream):
        body = match.group(1)
        fields: dict[str, str] = {}
        for pair in body.split(":"):
            k, v = pair.split("=", 1)
            if k in ("msg", "title"):
                v = base64.b64decode(v).decode("utf-8")
            fields[k] = v
        results.append(fields)
    return results


class MockKilnState:
    def __init__(
        self,
        *,
        conflict_payload: dict | None = None,
        enable_control_plane: bool = False,
        pause_conflict_payload: dict | None = None,
        strict_fence: bool = False,
        renew_responses: list[object] | None = None,
        renew_hook: object | None = None,
        slo_status: int = 200,
        override_scope: str | None = None,
    ) -> None:
        self.conflict_payload = conflict_payload
        self.enable_control_plane = enable_control_plane
        self.pause_conflict_payload = pause_conflict_payload
        self.strict_fence = strict_fence
        self.renew_responses: list[object] = list(renew_responses) if renew_responses else []
        self.renew_hook = renew_hook
        self.slo_status = slo_status
        self.override_scope = override_scope
        self.slo_requests: list[str] = []
        self.lock = threading.Lock()
        self.renew_cond = threading.Condition(self.lock)
        self.acquire_requests: list[dict] = []
        self.renew_requests: list[tuple[str, dict]] = []
        self.successful_renewals: int = 0
        self.release_requests: list[tuple[str, dict]] = []
        self.pause_requests: list[tuple[str, dict]] = []
        self.unpause_requests: list[str] = []
        self.status_reports: list[tuple[str, dict]] = []
        self.identity = "a" * 64
        self.fence = 42
        self.expires_ms = int(time.time() * 1000) + 30 * 60 * 1000

    def wait_for_renew_attempts(self, count: int, timeout: float = 5.0) -> bool:
        with self.renew_cond:
            return self.renew_cond.wait_for(
                lambda: len(self.renew_requests) >= count, timeout=timeout
            )

    def wait_for_successful_renewals(self, count: int, timeout: float = 5.0) -> bool:
        with self.renew_cond:
            return self.renew_cond.wait_for(
                lambda: self.successful_renewals >= count, timeout=timeout
            )


class MockKilnServer:
    def __init__(self, state: MockKilnState) -> None:
        self.state = state

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_GET(self) -> None:
                if self.path == "/healthz":
                    with state.lock:
                        state.slo_requests.append(self.path)
                        code = state.slo_status
                    self._send(code, {"ok": code == 200})
                    return
                self._send(404, {"error": f"not found: {self.path}"})

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8")
                body = json.loads(raw) if raw else {}
                if self.path == "/v1/claims":
                    with state.lock:
                        state.acquire_requests.append(body)
                        conflict_payload = state.conflict_payload
                        identity = state.identity
                        fence = state.fence
                        expires_ms = state.expires_ms
                        resp_scope = (
                            state.override_scope
                            if state.override_scope is not None
                            else body["scope"]
                        )
                    if conflict_payload is not None:
                        self._send(409, conflict_payload)
                        return
                    self._send(
                        201,
                        {
                            "outcome": "granted",
                            "claim": {
                                "identity": identity,
                                "fence": fence,
                                "scope": resp_scope,
                                "expires_ms": expires_ms,
                            },
                        },
                    )
                    return

                m_renew = re.fullmatch(r"/v1/claims/([^/]+)/renew", self.path)
                if m_renew:
                    claim_id = m_renew.group(1)
                    if callable(state.renew_hook):
                        state.renew_hook(claim_id, body)
                    with state.renew_cond:
                        state.renew_requests.append((claim_id, body))
                        scripted = state.renew_responses.pop(0) if state.renew_responses else None
                        if scripted == "drop":
                            state.renew_cond.notify_all()
                            self.close_connection = True
                            return
                        if isinstance(scripted, tuple):
                            status_code, payload = scripted
                            state.renew_cond.notify_all()
                            if isinstance(payload, str):
                                self._send_raw(status_code, payload, "text/plain")
                            else:
                                self._send(status_code, payload)
                            return
                        if state.strict_fence and body.get("fence") != state.fence:
                            state.renew_cond.notify_all()
                            self._send(
                                409,
                                {
                                    "code": "fleet_claim_stale_fence",
                                    "error": f"stale fence {body.get('fence')} != {state.fence}",
                                },
                            )
                            return
                        state.fence += 1
                        lease_mins = int(body.get("lease_minutes", 30))
                        state.expires_ms = int(time.time() * 1000) + lease_mins * 60 * 1000
                        new_fence = state.fence
                        new_expires = state.expires_ms
                        state.successful_renewals += 1
                        state.renew_cond.notify_all()
                    self._send(
                        200,
                        {
                            "outcome": "renewed",
                            "claim": {
                                "identity": claim_id,
                                "fence": new_fence,
                                "expires_ms": new_expires,
                            },
                        },
                    )
                    return

                m = re.fullmatch(r"/v1/claims/([^/]+)/release", self.path)
                if m:
                    claim_id = m.group(1)
                    with state.lock:
                        state.release_requests.append((claim_id, body))
                        expected_fence = state.fence
                        strict = state.strict_fence
                    if strict and body.get("fence") != expected_fence:
                        self._send(
                            409,
                            {
                                "code": "fleet_claim_stale_fence",
                                "error": f"stale release fence {body.get('fence')} != {expected_fence}",
                            },
                        )
                        return
                    self._send(
                        200,
                        {
                            "outcome": "released",
                            "claim": {
                                "identity": claim_id,
                                "fence": body.get("fence", expected_fence),
                            },
                        },
                    )
                    return

                if state.enable_control_plane:
                    m_pause = re.fullmatch(r"/v1/machines/([^/]+)/pause", self.path)
                    if m_pause:
                        host = m_pause.group(1)
                        with state.lock:
                            state.pause_requests.append((host, body))
                            pause_conflict = state.pause_conflict_payload
                        if pause_conflict is not None:
                            self._send(409, pause_conflict)
                            return
                        self._send(200, {"machine": host, "pause": "Paused", "rv": 1})
                        return
                    m_resume = re.fullmatch(r"/v1/machines/([^/]+)/resume", self.path)
                    if m_resume:
                        host = m_resume.group(1)
                        with state.lock:
                            state.unpause_requests.append(host)
                        self._send(200, {"machine": host, "pause": "Active", "rv": 3})
                        return
                    m_status = re.fullmatch(r"/v1/machines/([^/]+)/status", self.path)
                    if m_status:
                        host = m_status.group(1)
                        with state.lock:
                            state.status_reports.append((host, body))
                        self._send(200, {"report": {"machine": host}, "rv": 2})
                        return

                self._send(404, {"error": f"not found: {self.path}"})

            def _send(self, status: int, payload: dict) -> None:
                encoded = json.dumps(payload).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(encoded)))
                self.end_headers()
                self.wfile.write(encoded)

            def _send_raw(self, status: int, body_text: str, content_type: str) -> None:
                encoded = body_text.encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", content_type)
                self.send_header("Content-Length", str(len(encoded)))
                self.end_headers()
                self.wfile.write(encoded)

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        host, port = self._server.server_address
        return f"http://{host}:{port}"

    def __enter__(self) -> MockKilnServer:
        self._thread.start()
        return self

    def __exit__(self, *args: object) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=2)


def make_temp_git_repo(tmp: str, *, branch: str = "main", dirty: bool = False) -> str:
    repo = os.path.join(tmp, "onix-core")
    os.makedirs(repo)
    subprocess.run(["git", "init", "-b", "main", repo], check=True, capture_output=True)
    subprocess.run(["git", "-C", repo, "config", "user.name", "Test"], check=True, capture_output=True)
    subprocess.run(
        ["git", "-C", repo, "config", "user.email", "test@example.com"],
        check=True,
        capture_output=True,
    )
    flake = os.path.join(repo, "flake.nix")
    with open(flake, "w", encoding="utf-8") as f:
        f.write("{ outputs = { ... }: {}; }\n")
    subprocess.run(["git", "-C", repo, "add", "flake.nix"], check=True, capture_output=True)
    subprocess.run(["git", "-C", repo, "commit", "-m", "init"], check=True, capture_output=True)
    if branch != "main":
        subprocess.run(["git", "-C", repo, "checkout", "-b", branch], check=True, capture_output=True)
    if dirty:
        with open(os.path.join(repo, "dirty.txt"), "w", encoding="utf-8") as f:
            f.write("uncommitted\n")
    return repo


class FakeRunner:
    """Pass real git commands through; intercept nix and ssh commands."""

    def __init__(
        self,
        *,
        build_rc: int = 0,
        build_stdout: str = "/nix/store/new-gen-nixos-system-britton-desktop\n",
        prev_gen: str = "/nix/store/prev-gen-nixos-system-britton-desktop",
        pre_failed: tuple[str, ...] = (),
        post_gen: str | None = None,
        post_failed: tuple[str, ...] = (),
        post_status_rc: int = 0,
        switch_rc: int = 0,
        smoke_rc: int = 0,
        rollback_rc: int = 0,
        confirm_guard_rc: int = 0,
        on_build: object | None = None,
        slo_rc: int = 0,
        microvm_gate_rc: int = 0,
        smoke_rc_by_dest: dict[str, int] | None = None,
    ) -> None:
        self.build_rc = build_rc
        self.build_stdout = build_stdout
        self.prev_gen = prev_gen
        self.pre_failed = pre_failed
        self.post_gen = post_gen
        self.post_failed = post_failed
        self.post_status_rc = post_status_rc
        self.switch_rc = switch_rc
        self.smoke_rc = smoke_rc
        self.rollback_rc = rollback_rc
        self.confirm_guard_rc = confirm_guard_rc
        self.on_build = on_build
        self.slo_rc = slo_rc
        self.microvm_gate_rc = microvm_gate_rc
        self.smoke_rc_by_dest = dict(smoke_rc_by_dest) if smoke_rc_by_dest else {}
        self.calls: list[tuple[list[str], str | None]] = []

    def __call__(
        self,
        cmd: list[str],
        *,
        input_text: str | None = None,
        capture_output: bool = True,
    ) -> subprocess.CompletedProcess[str]:
        self.calls.append((list(cmd), input_text))
        if cmd[0] == "git":
            return subprocess.run(
                cmd,
                input=input_text,
                text=True,
                capture_output=capture_output,
                check=False,
            )
        if cmd[:2] == ["nix", "build"]:
            if callable(self.on_build):
                self.on_build()
            return subprocess.CompletedProcess(
                cmd,
                self.build_rc,
                stdout=self.build_stdout,
                stderr="" if self.build_rc == 0 else "nix build error\n",
            )
        if cmd[:2] == ["nix", "copy"]:
            return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")
        if len(cmd) >= 3 and os.path.basename(cmd[0]) == "clan" and cmd[1:3] == ["machines", "update"]:
            if callable(self.on_build):
                self.on_build()
            return subprocess.CompletedProcess(
                cmd,
                self.switch_rc,
                stdout="clan updated\n" if self.switch_rc == 0 else "",
                stderr="" if self.switch_rc == 0 else "clan update failed\n",
            )
        if cmd[0] == "ssh":
            script = input_text or ""
            if "readlink -f /nix/var/nix/profiles/system" in script and "POST_FAILED:" in script:
                if self.post_status_rc != 0:
                    return subprocess.CompletedProcess(
                        cmd, self.post_status_rc, stdout="", stderr="post status check failed\n"
                    )
                active_gen = (
                    self.post_gen
                    if self.post_gen is not None
                    else self.build_stdout.strip().splitlines()[-1]
                )
                lines = [active_gen] + [f"POST_FAILED:{u}" for u in self.post_failed]
                return subprocess.CompletedProcess(cmd, 0, stdout="\n".join(lines) + "\n", stderr="")
            if "readlink -f /nix/var/nix/profiles/system" in script:
                lines = [self.prev_gen] + [f"PRE_FAILED:{u}" for u in self.pre_failed]
                return subprocess.CompletedProcess(cmd, 0, stdout="\n".join(lines) + "\n", stderr="")
            if "PREV_GEN=" in script and "switch-to-configuration" in script:
                return subprocess.CompletedProcess(cmd, self.rollback_rc, stdout="rolled back\n", stderr="")
            if "TARGET=" in script and "switch-to-configuration" in script:
                return subprocess.CompletedProcess(cmd, self.switch_rc, stdout="switched\n", stderr="")
            if "EOF_SLO" in script:
                return subprocess.CompletedProcess(
                    cmd,
                    self.slo_rc,
                    stdout="OK   canary SLO zero new failed/auto-restart units\n"
                    if self.slo_rc == 0
                    else "",
                    stderr=""
                    if self.slo_rc == 0
                    else "ERROR: canary SLO check failed (failed/auto-restart units):\nmantle-rust-cache.service auto-restart\n",
                )
            if "systemctl --failed" in script:
                dest = cmd[3] if len(cmd) > 3 else ""
                eff_smoke_rc = self.smoke_rc_by_dest.get(dest, self.smoke_rc)
                return subprocess.CompletedProcess(
                    cmd,
                    eff_smoke_rc,
                    stdout="ALL CHECKS PASSED\n" if eff_smoke_rc == 0 else "",
                    stderr="" if eff_smoke_rc == 0 else "smoke failed\n",
                )
            if "GUARD_CONFIRM_BIN=" in script:
                return subprocess.CompletedProcess(
                    cmd,
                    self.confirm_guard_rc,
                    stdout="CONFIRMED kiln-deploy-guard\n" if self.confirm_guard_rc == 0 else "",
                    stderr="" if self.confirm_guard_rc == 0 else "kiln-deploy-guard-confirm failed\n",
                )
        if cmd[0] in {"kiln-microvm-gate", "/usr/bin/kiln-microvm-gate"} or (
            len(cmd) >= 2 and os.path.basename(cmd[0]) == "kiln" and cmd[1] == "microvm-gate"
        ):
            return subprocess.CompletedProcess(
                cmd,
                self.microvm_gate_rc,
                stdout='{"verdict":"pass"}\n' if self.microvm_gate_rc == 0 else "",
                stderr="" if self.microvm_gate_rc == 0 else "FAIL: auto-restart unit\n",
            )
        raise AssertionError(f"unexpected command in FakeRunner: {cmd!r} input={input_text!r}")


class OnixDeployTests(unittest.TestCase):
    def setUp(self) -> None:
        self._receipt_tmp = tempfile.TemporaryDirectory()
        self._prev_receipt_env = os.environ.get("KILN_DEPLOY_RECEIPT_DIR")
        os.environ["KILN_DEPLOY_RECEIPT_DIR"] = self._receipt_tmp.name

    def tearDown(self) -> None:
        if self._prev_receipt_env is None:
            os.environ.pop("KILN_DEPLOY_RECEIPT_DIR", None)
        else:
            os.environ["KILN_DEPLOY_RECEIPT_DIR"] = self._prev_receipt_env
        self._receipt_tmp.cleanup()
    def test_dirty_tree_rejected_and_allowed_with_flag(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp, dirty=True)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--dry-run"],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("dirty working tree", err.getvalue())

            out2, err2 = io.StringIO(), io.StringIO()
            rc2 = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--allow-dirty", "--dry-run"],
                runner=runner,
                stdout=out2,
                stderr=err2,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc2, 0)
            self.assertIn("DRY-RUN DEPLOY PLAN", out2.getvalue())

    def test_non_main_branch_rejected_and_allowed_with_flag(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp, branch="feature/deploy")
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--dry-run"],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("feature/deploy", err.getvalue())

            out2, err2 = io.StringIO(), io.StringIO()
            rc2 = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--allow-branch", "--dry-run"],
                runner=runner,
                stdout=out2,
                stderr=err2,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc2, 0)
            self.assertIn("branch=feature/deploy", out2.getvalue())

    def test_lease_bounds_enforced(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            for bad_lease in ("31", "0", "-5"):
                out, err = io.StringIO(), io.StringIO()
                rc = onix_deploy.main(
                    ["britton-desktop", "--repo", repo, "--lease-minutes", bad_lease, "--dry-run"],
                    runner=runner,
                    stdout=out,
                    stderr=err,
                    local_hostname="britton-desktop",
                    install_signals=False,
                )
                self.assertNotEqual(rc, 0)
                self.assertIn("1..=30", err.getvalue())

    def test_409_conflict_aborts_before_build_or_switch(self) -> None:
        conflict = {
            "outcome": "conflict",
            "code": "fleet_claim_conflict",
            "error": "the scope overlaps an existing claim",
            "conflict": {
                "claim": {
                    "identity": "b" * 64,
                    "holder": "omp on britton-desktop, session 01a216a9",
                    "fence": 1237,
                    "scope": "britton-desktop system",
                }
            },
        }
        state = MockKilnState(conflict_payload=conflict)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertEqual(len(state.acquire_requests), 1)
            self.assertEqual(len(state.release_requests), 0)
            # Ensure nix build and ssh never ran.
            non_git = [c for c, _ in runner.calls if c[0] != "git"]
            self.assertEqual(non_git, [])
            self.assertIn("omp on britton-desktop", err.getvalue())
            self.assertIn("1237", err.getvalue())
            osc = parse_osc7501_sequences(err.getvalue())
            self.assertEqual([o["state"] for o in osc], ["working", "error"])

    def test_happy_path_local_claim_build_switch_smoke_release_osc7501(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                    "--session",
                    "test-sess-1",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertEqual(len(state.acquire_requests), 1)
            acq = state.acquire_requests[0]
            self.assertEqual(acq["scope"], "britton-desktop system")
            self.assertEqual(acq["tool"], "onix-deploy")
            self.assertEqual(acq["session"], "test-sess-1")
            self.assertEqual(acq["lease_minutes"], 30)
            self.assertRegex(acq["purpose"], r"eta: \d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z")

            # Verify nix build includes --option builders ''
            nix_builds = [c for c, _ in runner.calls if c[:2] == ["nix", "build"]]
            self.assertEqual(len(nix_builds), 1)
            self.assertEqual(
                nix_builds[0],
                [
                    "nix",
                    "build",
                    "--no-link",
                    "--print-out-paths",
                    "--option",
                    "builders",
                    "",
                    f"{repo}#nixosConfigurations.britton-desktop.config.system.build.toplevel",
                ],
            )

            # Verify ssh uses root@localhost + sh -s and captures PREV_GEN, switches, and runs smoke
            ssh_calls = [(c, inp) for c, inp in runner.calls if c[0] == "ssh"]
            self.assertEqual(len(ssh_calls), 3)
            for cmd, _ in ssh_calls:
                self.assertEqual(cmd, ["ssh", "-o", "BatchMode=yes", "root@localhost", "sh", "-s"])
            self.assertIn("readlink -f /nix/var/nix/profiles/system", ssh_calls[0][1] or "")
            self.assertIn(
                'nix-env -p /nix/var/nix/profiles/system --set "$TARGET"',
                ssh_calls[1][1] or "",
            )
            self.assertIn("kiln-factory-smoke", ssh_calls[2][1] or "")
            self.assertIn("systemctl --failed --no-legend", ssh_calls[2][1] or "")

            # Verify release
            self.assertEqual(len(state.release_requests), 1)
            rel_id, rel_body = state.release_requests[0]
            self.assertEqual(rel_id, state.identity)
            self.assertEqual(rel_body["fence"], state.fence)

            # Verify OSC 7501 working -> done
            osc = parse_osc7501_sequences(err.getvalue())
            self.assertEqual([o["state"] for o in osc], ["working", "done"])
            self.assertEqual(osc[0]["app"], "onix-deploy")

    def test_smoke_failure_triggers_auto_rollback_and_releases_claim(self) -> None:
        state = MockKilnState()
        prev_gen = "/nix/store/prev-gen-123-nixos-system-aspen3"
        new_gen = "/nix/store/new-gen-456-nixos-system-aspen3\n"
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(build_stdout=new_gen, prev_gen=prev_gen, smoke_rc=1)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            # Remote host uses nix copy + ssh root@aspen3 sh -s
            copy_calls = [c for c, _ in runner.calls if c[:2] == ["nix", "copy"]]
            self.assertEqual(len(copy_calls), 1)
            self.assertEqual(copy_calls[0][2:4], ["--to", "ssh://root@aspen3"])

            ssh_calls = [(c, inp) for c, inp in runner.calls if c[0] == "ssh"]
            # 1: PREV_GEN, 2: switch, 3: smoke (fails), 4: rollback to PREV_GEN
            self.assertEqual(len(ssh_calls), 4)
            for cmd, _ in ssh_calls:
                self.assertEqual(cmd, ["ssh", "-o", "BatchMode=yes", "root@aspen3", "sh", "-s"])
            self.assertIn("herdr-kiln.service", ssh_calls[2][1] or "")
            rollback_script = ssh_calls[3][1] or ""
            self.assertIn(f"PREV_GEN={prev_gen}", rollback_script)
            self.assertIn('nix-env -p /nix/var/nix/profiles/system --set "$PREV_GEN"', rollback_script)
            self.assertIn('"$PREV_GEN/bin/switch-to-configuration" switch', rollback_script)

            # Claim released despite smoke failure
            self.assertEqual(len(state.release_requests), 1)
            osc = parse_osc7501_sequences(err.getvalue())
            self.assertEqual([o["state"] for o in osc], ["working", "error"])

    def test_remote_builders_omits_empty_builders_option(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--remote-builders",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0)
            nix_builds = [c for c, _ in runner.calls if c[:2] == ["nix", "build"]]
            self.assertEqual(len(nix_builds), 1)
            self.assertNotIn("--option", nix_builds[0])
            self.assertNotIn("builders", nix_builds[0])

    def test_build_failure_still_releases_claim(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(build_rc=2)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 2)
            self.assertEqual(len(state.acquire_requests), 1)
            self.assertEqual(len(state.release_requests), 1)
            self.assertIn("nix build failed", state.release_requests[0][1]["note"])
            ssh_calls = [c for c, _ in runner.calls if c[0] == "ssh"]
            self.assertEqual(ssh_calls, [])
            osc = parse_osc7501_sequences(err.getvalue())
            self.assertEqual([o["state"] for o in osc], ["working", "error"])

    def test_signal_abort_releases_claim(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def raise_sigterm() -> None:
                os.kill(os.getpid(), signal.SIGTERM)

            runner = FakeRunner(on_build=raise_sigterm)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=True,
            )
            self.assertEqual(rc, 128 + signal.SIGTERM)
            self.assertEqual(len(state.acquire_requests), 1)
            self.assertEqual(len(state.release_requests), 1)
            self.assertIn("signal", state.release_requests[0][1]["note"])
            osc = parse_osc7501_sequences(err.getvalue())
            self.assertEqual([o["state"] for o in osc], ["working", "error"])

    def test_check_and_smoke_only_modes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--check"],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0)
            self.assertEqual([c[0][0] for c in runner.calls if c[0][0] != "git"], ["nix"])

            runner2 = FakeRunner()
            out2, err2 = io.StringIO(), io.StringIO()
            rc2 = onix_deploy.main(
                ["britton-desktop", "--smoke-only"],
                runner=runner2,
                stdout=out2,
                stderr=err2,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc2, 0)
            self.assertEqual(len(runner2.calls), 1)
            self.assertEqual(runner2.calls[0][0], ["ssh", "-o", "BatchMode=yes", "root@localhost", "sh", "-s"])

    def test_ssh_target_override_valid_and_invalid(self) -> None:
        runner = FakeRunner()
        out, err = io.StringIO(), io.StringIO()
        rc = onix_deploy.main(
            ["aspen3", "--smoke-only", "--ssh-target", "root@100.108.13.4"],
            runner=runner,
            stdout=out,
            stderr=err,
            local_hostname="britton-desktop",
            install_signals=False,
        )
        self.assertEqual(rc, 0)
        self.assertEqual(
            runner.calls[0][0],
            ["ssh", "-o", "BatchMode=yes", "root@100.108.13.4", "sh", "-s"],
        )

        out_bad, err_bad = io.StringIO(), io.StringIO()
        rc_bad = onix_deploy.main(
            ["aspen3", "--smoke-only", "--ssh-target", "root@100.108.13.4 bad"],
            runner=FakeRunner(),
            stdout=out_bad,
            stderr=err_bad,
            local_hostname="britton-desktop",
            install_signals=False,
        )
        self.assertEqual(rc_bad, 2)
        self.assertIn("invalid --ssh-target", err_bad.getvalue())

    def test_clan_backend_happy_path_and_inventory_target_host(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as server:
            repo = make_temp_git_repo(tmp)
            inv_dir = os.path.join(repo, "inventory", "core")
            os.makedirs(inv_dir, exist_ok=True)
            with open(os.path.join(inv_dir, "machines.ncl"), "w", encoding="utf-8") as f:
                f.write(
                    '{\n  machines = {\n    aspen3 = {\n      name = "aspen3",\n'
                    '      deploy.targetHost = "root@100.108.13.4",\n    },\n  },\n}\n'
                )
            subprocess.run(["git", "-C", repo, "add", "inventory/core/machines.ncl"], check=True, capture_output=True)
            subprocess.run(["git", "-C", repo, "commit", "-m", "add inventory"], check=True, capture_output=True)

            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["aspen3", "--repo", repo, "--claims-url", server.url, "--osc7501"],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/nix/store/fake/bin/clan" if name == "clan" else None,
            )
            self.assertEqual(rc, 0, err.getvalue())
            self.assertEqual(len(state.acquire_requests), 1)
            self.assertEqual(len(state.release_requests), 1)
            non_git = [c[0] for c in runner.calls if c[0][0] != "git"]
            # 1. PREV_GEN via inventory targetHost, 2. clan machines update, 3. smoke via inventory targetHost
            self.assertEqual(non_git[0], ["ssh", "-o", "BatchMode=yes", "root@100.108.13.4", "sh", "-s"])
            self.assertEqual(
                non_git[1],
                [
                    "/nix/store/fake/bin/clan",
                    "machines",
                    "update",
                    "aspen3",
                    "--flake",
                    repo,
                    "--host-key-check",
                    "accept-new",
                    "--option",
                    "builders",
                    "",
                ],
            )
            self.assertEqual(non_git[2], ["ssh", "-o", "BatchMode=yes", "root@100.108.13.4", "sh", "-s"])

    def test_clan_backend_smoke_failure_auto_rollbacks(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as server:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(smoke_rc=1)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--claims-url", server.url, "--backend", "clan"],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/usr/bin/clan" if name == "clan" else None,
            )
            self.assertEqual(rc, 1)
            self.assertEqual(len(state.acquire_requests), 1)
            self.assertEqual(len(state.release_requests), 1)
            # Verify rollback SSH call ran with PREV_GEN
            ssh_scripts = [c[1] or "" for c in runner.calls if c[0][0] == "ssh"]
            self.assertTrue(any("PREV_GEN=" in s and "switch-to-configuration" in s for s in ssh_scripts))

    def test_clan_backend_missing_binary_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--backend", "clan"],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda _name: None,
            )
            self.assertEqual(rc, 2)
            self.assertIn("was not found on PATH", err.getvalue())

    def test_pause_status_report_and_resume_lifecycle(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            state = MockKilnState(enable_control_plane=True)
            with MockKilnServer(state) as srv:
                runner = FakeRunner()
                out, err = io.StringIO(), io.StringIO()
                rc = onix_deploy.main(
                    [
                        "britton-desktop",
                        "--repo",
                        repo,
                        "--backend",
                        "raw",
                        "--claims-url",
                        srv.url,
                        "--session",
                        "test-pause",
                    ],
                    runner=runner,
                    stdout=out,
                    stderr=err,
                    local_hostname="britton-desktop",
                    install_signals=False,
                )
                self.assertEqual(rc, 0, err.getvalue())
                self.assertEqual(len(state.pause_requests), 1)
                self.assertEqual(state.pause_requests[0][0], "britton-desktop")
                self.assertEqual(len(state.status_reports), 1)
                self.assertEqual(state.status_reports[0][0], "britton-desktop")
                self.assertEqual(state.unpause_requests, ["britton-desktop"])
                self.assertEqual(len(state.release_requests), 1)

    def test_fdb_409_pause_conflict_aborts_before_build_and_releases_claim(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            state = MockKilnState(
                enable_control_plane=True,
                pause_conflict_payload={
                    "code": "fleet_disruption_budget_exceeded",
                    "error": "budget aspen-pool max_unavailable=1 exceeded",
                },
            )
            with MockKilnServer(state) as srv:
                runner = FakeRunner()
                out, err = io.StringIO(), io.StringIO()
                rc = onix_deploy.main(
                    [
                        "aspen3",
                        "--repo",
                        repo,
                        "--backend",
                        "raw",
                        "--claims-url",
                        srv.url,
                        "--session",
                        "test-fdb",
                    ],
                    runner=runner,
                    stdout=out,
                    stderr=err,
                    local_hostname="britton-desktop",
                    install_signals=False,
                )
                self.assertEqual(rc, 1)
                self.assertIn("disruption budget / pause conflict", err.getvalue())
                # Must not have run nix build or switch, and MUST still release claim!
                self.assertFalse(any(cmd[0] == "nix" for cmd, _ in runner.calls))
                self.assertEqual(len(state.release_requests), 1)

    def test_build_deploy_guard_confirm_script_optional_vs_required(self) -> None:
        opt_script = onix_deploy.build_deploy_guard_confirm_script(require_guard=False)
        req_script = onix_deploy.build_deploy_guard_confirm_script(require_guard=True)
        self.assertIn("/run/current-system/sw/bin/kiln-deploy-guard-confirm", opt_script)
        self.assertIn("SKIP kiln-deploy-guard-confirm not installed on host", opt_script)
        self.assertIn("ERROR: kiln-deploy-guard-confirm not found", req_script)

        # Execute generated scripts directly with an isolated PATH containing no kiln-deploy-guard-confirm
        # (unless /run/current-system/sw/bin already has it on this host).
        if not os.path.exists("/run/current-system/sw/bin/kiln-deploy-guard-confirm"):
            with tempfile.TemporaryDirectory() as empty_bin:
                env_empty = {"PATH": f"{empty_bin}:/run/current-system/sw/bin:/usr/bin:/bin"}
                res_opt = subprocess.run(
                    ["sh", "-s"], input=opt_script, text=True, capture_output=True, env=env_empty, check=False
                )
                self.assertEqual(res_opt.returncode, 0, res_opt.stderr)
                self.assertIn("SKIP kiln-deploy-guard-confirm", res_opt.stdout)

                res_req = subprocess.run(
                    ["sh", "-s"], input=req_script, text=True, capture_output=True, env=env_empty, check=False
                )
                self.assertEqual(res_req.returncode, 1)
                self.assertIn("not found", res_req.stderr)

        # Positive execution when kiln-deploy-guard-confirm exists on PATH
        with tempfile.TemporaryDirectory() as fake_bin:
            marker = os.path.join(fake_bin, "confirmed.marker")
            confirm_bin = os.path.join(fake_bin, "kiln-deploy-guard-confirm")
            with open(confirm_bin, "w", encoding="utf-8") as handle:
                handle.write(f"#!/bin/sh\nset -eu\n: > {marker!r}\necho CONFIRMED_OK\n")
            os.chmod(confirm_bin, 0o755)
            env_with_bin = {"PATH": f"{fake_bin}:/run/current-system/sw/bin:/usr/bin:/bin"}
            res_ok = subprocess.run(
                ["sh", "-s"], input=req_script, text=True, capture_output=True, env=env_with_bin, check=False
            )
            self.assertEqual(res_ok.returncode, 0, res_ok.stderr)
            self.assertIn("CONFIRMED_OK", res_ok.stdout)
            self.assertTrue(os.path.exists(marker))

    def test_deploy_guard_auto_confirm_in_smoke_vs_read_only_smoke_only(self) -> None:
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--backend", "raw", "--claims-url", srv.url],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, err.getvalue())
            ssh_scripts = [inp or "" for cmd, inp in runner.calls if cmd[0] == "ssh"]
            self.assertEqual(len(ssh_scripts), 3)
            self.assertIn("kiln-deploy-guard-confirm", ssh_scripts[2])

        # --smoke-only must stay read-only and NOT run kiln-deploy-guard-confirm
        runner2 = FakeRunner()
        out2, err2 = io.StringIO(), io.StringIO()
        rc2 = onix_deploy.main(
            ["britton-desktop", "--smoke-only"],
            runner=runner2,
            stdout=out2,
            stderr=err2,
            local_hostname="britton-desktop",
            install_signals=False,
        )
        self.assertEqual(rc2, 0)
        self.assertNotIn("kiln-deploy-guard-confirm", runner2.calls[0][1] or "")

    def test_confirm_guard_flag_explicit_step_and_require_failure_releases_claim(self) -> None:
        state = MockKilnState(enable_control_plane=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            # Positive: --confirm-guard invokes dedicated confirm script after smoke
            runner_ok = FakeRunner(confirm_guard_rc=0)
            out_ok, err_ok = io.StringIO(), io.StringIO()
            rc_ok = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--confirm-guard",
                ],
                runner=runner_ok,
                stdout=out_ok,
                stderr=err_ok,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc_ok, 0, err_ok.getvalue())
            ssh_scripts_ok = [inp or "" for cmd, inp in runner_ok.calls if cmd[0] == "ssh"]
            # 1: PREV_GEN, 2: switch, 3: smoke (without inline confirm), 4: explicit confirm-guard
            self.assertEqual(len(ssh_scripts_ok), 4)
            self.assertNotIn("GUARD_CONFIRM_BIN=", ssh_scripts_ok[2])
            self.assertIn("GUARD_CONFIRM_BIN=", ssh_scripts_ok[3])
            self.assertEqual(state.unpause_requests, ["aspen3"])
            self.assertEqual(len(state.release_requests), 1)

            # Dry-run includes confirm deploy-guard step
            out_dry, err_dry = io.StringIO(), io.StringIO()
            rc_dry = onix_deploy.main(
                ["aspen3", "--repo", repo, "--backend", "raw", "--dry-run", "--require-deploy-guard"],
                runner=FakeRunner(),
                stdout=out_dry,
                stderr=err_dry,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc_dry, 0)
            self.assertIn("confirm deploy-guard", out_dry.getvalue())

            # Negative: --require-deploy-guard fails deploy if confirm script fails, skips resume, releases claim
            state_fail = MockKilnState(enable_control_plane=True)
            with MockKilnServer(state_fail) as srv_fail:
                runner_fail = FakeRunner(confirm_guard_rc=1)
                out_fail, err_fail = io.StringIO(), io.StringIO()
                rc_fail = onix_deploy.main(
                    [
                        "aspen3",
                        "--repo",
                        repo,
                        "--backend",
                        "raw",
                        "--claims-url",
                        srv_fail.url,
                        "--require-deploy-guard",
                    ],
                    runner=runner_fail,
                    stdout=out_fail,
                    stderr=err_fail,
                    local_hostname="britton-desktop",
                    install_signals=False,
                )
                self.assertEqual(rc_fail, 1)
                self.assertIn("deploy-guard confirmation failed", err_fail.getvalue())
                self.assertEqual(state_fail.unpause_requests, [])
                self.assertEqual(len(state_fail.release_requests), 1)

    def test_compute_renew_interval_is_at_most_one_third_lease(self) -> None:
        self.assertEqual(onix_deploy.compute_renew_interval_seconds(30), 600.0)
        for lease_minutes in range(onix_deploy.MIN_LEASE_MINUTES, onix_deploy.MAX_LEASE_MINUTES + 1):
            interval = onix_deploy.compute_renew_interval_seconds(lease_minutes)
            self.assertGreaterEqual(interval, 1.0)
            self.assertLessEqual(interval, (lease_minutes * 60.0) / 3.0)

        client = onix_deploy.ClaimsClient("http://127.0.0.1:9")
        handle = onix_deploy.ClaimHandle(identity="a" * 64, fence=1)
        renewer = onix_deploy.ClaimRenewer(
            client,
            host="britton-desktop",
            handle=handle,
            lease_minutes=30,
            out=io.StringIO(),
            err=io.StringIO(),
        )
        self.assertEqual(renewer.renew_interval_seconds, 600.0)
        self.assertEqual(renewer.current_handle(), handle)

        with self.assertRaises(ValueError):
            onix_deploy.ClaimRenewer(
                client,
                host="britton-desktop",
                handle=handle,
                lease_minutes=30,
                out=io.StringIO(),
                err=io.StringIO(),
                renew_interval_seconds=0.0,
            )
        with self.assertRaises(ValueError):
            onix_deploy.ClaimRenewer(
                client,
                host="britton-desktop",
                handle=handle,
                lease_minutes=30,
                out=io.StringIO(),
                err=io.StringIO(),
                retry_delay_seconds=-1.0,
            )

    def test_claims_client_renew_positive_and_negative(self) -> None:
        state = MockKilnState(
            strict_fence=True,
            renew_responses=[
                # 1st call: scripted 503 JSON
                (503, {"error": "coordinator restarting"}),
                # 2nd call: scripted 502 plain text
                (502, "Bad Gateway"),
                # 3rd call: scripted 409 stale fence
                (409, {"code": "fleet_claim_stale_fence", "error": "stale fence"}),
                # 4th call: scripted 404 unknown claim
                (404, {"code": "fleet_claim_unknown", "error": "no such fleet claim"}),
                # 5th call: scripted malformed 200 (missing fence)
                (200, {"outcome": "renewed", "claim": {"identity": "a" * 64}}),
            ],
        )
        with MockKilnServer(state) as srv:
            client = onix_deploy.ClaimsClient(srv.url, timeout=2.0)
            handle = onix_deploy.ClaimHandle(identity=state.identity, fence=42, expires_ms=1000)

            with self.assertRaises(onix_deploy.ClaimTransientError):
                client.renew(handle, 30)
            with self.assertRaises(onix_deploy.ClaimTransientError):
                client.renew(handle, 30)
            with self.assertRaises(onix_deploy.ClaimConflictError) as ctx_409:
                client.renew(handle, 30)
            self.assertNotIsInstance(ctx_409.exception, onix_deploy.ClaimTransientError)
            with self.assertRaises(onix_deploy.DeployError) as ctx_404:
                client.renew(handle, 30)
            self.assertNotIsInstance(ctx_404.exception, onix_deploy.ClaimConflictError)
            self.assertNotIsInstance(ctx_404.exception, onix_deploy.ClaimTransientError)
            with self.assertRaises(onix_deploy.DeployError):
                client.renew(handle, 30)

            # 6th call: default happy path bumps fence 42 -> 43 and returns refreshed expires_ms
            updated = client.renew(handle, 30)
            self.assertEqual(updated.identity, state.identity)
            self.assertEqual(updated.fence, 43)
            self.assertIsNotNone(updated.expires_ms)
            self.assertEqual(state.renew_requests[-1], (state.identity, {"fence": 42, "lease_minutes": 30}))

        # Unreachable endpoint raises ClaimTransientError
        dead_client = onix_deploy.ClaimsClient("http://127.0.0.1:1", timeout=0.5)
        with self.assertRaises(onix_deploy.ClaimTransientError):
            dead_client.renew(onix_deploy.ClaimHandle(identity="a" * 64, fence=1), 30)

    def test_background_renewal_bumps_fence_multiple_times_and_releases_latest_fence(self) -> None:
        state = MockKilnState(strict_fence=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def wait_for_three_renewals() -> None:
                self.assertTrue(
                    state.wait_for_successful_renewals(3, timeout=5.0),
                    "expected at least 3 background claim renewals during build",
                )

            runner = FakeRunner(on_build=wait_for_three_renewals)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--lease-minutes",
                    "30",
                    "--session",
                    "test-renew-multi",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                renew_interval_seconds=0.02,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertGreaterEqual(len(state.renew_requests), 3)
            # Each renewal sent the monotonically bumped fence
            expected_fence = 42
            for req_id, req_body in state.renew_requests:
                self.assertEqual(req_id, state.identity)
                self.assertEqual(req_body["fence"], expected_fence)
                self.assertEqual(req_body["lease_minutes"], 30)
                expected_fence += 1

            # Final release MUST pass the latest bumped fence (and strict_fence server accepted it)
            self.assertEqual(len(state.release_requests), 1)
            rel_id, rel_body = state.release_requests[0]
            self.assertEqual(rel_id, state.identity)
            self.assertEqual(rel_body["fence"], state.fence)
            self.assertGreaterEqual(rel_body["fence"], 45)

            stdout_text = out.getvalue()
            self.assertIn(f"CLAIMED britton-desktop system (identity={state.identity}, fence=42)", stdout_text)
            self.assertIn(
                f"RENEWED britton-desktop system (identity={state.identity}, fence=43, lease_minutes=30)",
                stdout_text,
            )
            self.assertIn(
                f"RENEWED britton-desktop system (identity={state.identity}, fence=45, lease_minutes=30)",
                stdout_text,
            )
            self.assertIn(
                f"RELEASED britton-desktop system (identity={state.identity}, fence={state.fence})",
                stdout_text,
            )

    def test_background_renewal_transient_5xx_and_transport_error_retries_then_succeeds(self) -> None:
        state = MockKilnState(
            strict_fence=True,
            renew_responses=[
                (503, {"error": "temporary overload"}),
                "drop",
            ],
        )
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def wait_for_recovery() -> None:
                self.assertTrue(
                    state.wait_for_successful_renewals(1, timeout=5.0),
                    "expected renewer to retry transient 503 + transport drop and succeed",
                )

            runner = FakeRunner(on_build=wait_for_recovery)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                renew_interval_seconds=0.04,
                renew_retry_seconds=0.015,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            # At least 2 failed attempts + 1 successful renewal
            self.assertGreaterEqual(len(state.renew_requests), 3)
            self.assertEqual(len(state.release_requests), 1)
            self.assertEqual(state.release_requests[0][1]["fence"], state.fence)
            self.assertGreaterEqual(state.fence, 43)
            self.assertIn("WARNING: transient claim renewal failure", err.getvalue())
            self.assertIn(
                f"RENEWED britton-desktop system (identity={state.identity}, fence=43, lease_minutes=30)",
                out.getvalue(),
            )

    def test_background_renewal_transient_retries_stop_when_lease_expires(self) -> None:
        state = MockKilnState(
            renew_responses=[
                (503, {"error": "down 1"}),
                (503, {"error": "down 2"}),
                (503, {"error": "down 3"}),
            ]
        )

        class StepClock:
            def __init__(self) -> None:
                self._times = iter([100.0, 105.0, 110.0, 115.0, 131.0, 131.0])
                self._last = 131.0

            def __call__(self) -> float:
                try:
                    self._last = next(self._times)
                except StopIteration:
                    pass
                return self._last

        with MockKilnServer(state) as srv:
            client = onix_deploy.ClaimsClient(srv.url, timeout=2.0)
            out, err = io.StringIO(), io.StringIO()
            renewer = onix_deploy.ClaimRenewer(
                client,
                host="britton-desktop",
                handle=onix_deploy.ClaimHandle(identity=state.identity, fence=42),
                lease_minutes=1,
                out=out,
                err=err,
                renew_interval_seconds=0.01,
                retry_delay_seconds=0.01,
                lease_duration_seconds=30.0,
                clock=StepClock(),
            )
            renewer.start()
            deadline = time.monotonic() + 5.0
            while renewer.is_alive and time.monotonic() < deadline:
                time.sleep(0.01)
            renewer.stop()
            self.assertFalse(renewer.is_alive)
            self.assertEqual(renewer.stopped_reason, "expired")
            self.assertEqual(len(state.renew_requests), 2)
            self.assertIn("lease expired while Kiln unreachable", err.getvalue())

    def test_background_renewal_fatal_409_stops_cleanly_without_crashing(self) -> None:
        state = MockKilnState(
            renew_responses=[
                (409, {"code": "fleet_claim_stale_fence", "error": "claim expired or fence stale"}),
            ]
        )
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def wait_after_conflict() -> None:
                self.assertTrue(state.wait_for_renew_attempts(1, timeout=5.0))
                # Wait several renew intervals to prove the renewer stopped and does not loop
                time.sleep(0.08)

            runner = FakeRunner(on_build=wait_after_conflict)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                renew_interval_seconds=0.015,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertEqual(len(state.renew_requests), 1)
            self.assertIn("WARNING: claim renewal conflict", err.getvalue())
            self.assertIn("stopping renewer", err.getvalue())
            # Release still attempted cleanly in finally with original fence
            self.assertEqual(len(state.release_requests), 1)
            self.assertEqual(state.release_requests[0][1]["fence"], 42)

        # Direct ClaimRenewer check for stopped_reason == "conflict"
        state2 = MockKilnState(
            renew_responses=[(409, {"code": "fleet_claim_expired", "error": "claim expired"})]
        )
        with MockKilnServer(state2) as srv2:
            out2, err2 = io.StringIO(), io.StringIO()
            renewer = onix_deploy.ClaimRenewer(
                onix_deploy.ClaimsClient(srv2.url, timeout=2.0),
                host="britton-desktop",
                handle=onix_deploy.ClaimHandle(identity=state2.identity, fence=42),
                lease_minutes=30,
                out=out2,
                err=err2,
                renew_interval_seconds=0.01,
            )
            renewer.start()
            self.assertTrue(state2.wait_for_renew_attempts(1, timeout=5.0))
            deadline = time.monotonic() + 5.0
            while renewer.is_alive and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertFalse(renewer.is_alive)
            self.assertEqual(renewer.stopped_reason, "conflict")
            renewer.stop()

    def test_signal_abort_stops_renewer_and_releases_latest_bumped_fence(self) -> None:
        state = MockKilnState(strict_fence=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def renew_then_sigterm() -> None:
                self.assertTrue(
                    state.wait_for_successful_renewals(2, timeout=5.0),
                    "expected 2 renewals before SIGTERM",
                )
                os.kill(os.getpid(), signal.SIGTERM)

            runner = FakeRunner(on_build=renew_then_sigterm)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--osc7501",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=True,
                renew_interval_seconds=0.02,
            )
            self.assertEqual(rc, 128 + signal.SIGTERM)
            self.assertEqual(len(state.release_requests), 1)
            self.assertEqual(state.release_requests[0][1]["fence"], state.fence)
            self.assertGreaterEqual(state.fence, 44)
            renew_count_after_exit = len(state.renew_requests)
            # Confirm no lingering renewer thread fires after main() returns
            time.sleep(0.06)
            self.assertEqual(len(state.renew_requests), renew_count_after_exit)

    def test_deploy_failure_after_renewal_releases_latest_bumped_fence(self) -> None:
        state = MockKilnState(strict_fence=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)

            def wait_for_two_renewals() -> None:
                self.assertTrue(state.wait_for_successful_renewals(2, timeout=5.0))

            runner = FakeRunner(build_rc=2, on_build=wait_for_two_renewals)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                renew_interval_seconds=0.02,
            )
            self.assertEqual(rc, 2)
            self.assertEqual(len(state.release_requests), 1)
            self.assertEqual(state.release_requests[0][1]["fence"], state.fence)
            self.assertGreaterEqual(state.fence, 44)

    def test_renewer_stop_terminates_immediately_and_has_zero_race_with_inflight_renew(self) -> None:
        # 1. Idle stop on a long (600s) interval must terminate immediately.
        state_idle = MockKilnState()
        with MockKilnServer(state_idle) as srv_idle:
            renewer_idle = onix_deploy.ClaimRenewer(
                onix_deploy.ClaimsClient(srv_idle.url, timeout=2.0),
                host="britton-desktop",
                handle=onix_deploy.ClaimHandle(identity=state_idle.identity, fence=42),
                lease_minutes=30,
                out=io.StringIO(),
                err=io.StringIO(),
                renew_interval_seconds=600.0,
            )
            renewer_idle.start()
            t0 = time.monotonic()
            renewer_idle.stop()
            elapsed = time.monotonic() - t0
            self.assertLess(elapsed, 0.5)
            self.assertFalse(renewer_idle.is_alive)
            self.assertEqual(renewer_idle.stopped_reason, "stopped")
            self.assertEqual(len(state_idle.renew_requests), 0)

        # 2. In-flight renew race test: stop() must wait for the in-flight renew to update
        # current_handle() BEFORE returning so release() always observes the bumped fence.
        in_flight = threading.Event()
        allow_finish = threading.Event()

        def hook(_claim_id: str, _body: dict) -> None:
            in_flight.set()
            allow_finish.wait(timeout=5.0)

        state_race = MockKilnState(strict_fence=True, renew_hook=hook)
        with MockKilnServer(state_race) as srv_race:
            client = onix_deploy.ClaimsClient(srv_race.url, timeout=5.0)
            renewer = onix_deploy.ClaimRenewer(
                client,
                host="britton-desktop",
                handle=onix_deploy.ClaimHandle(identity=state_race.identity, fence=42),
                lease_minutes=30,
                out=io.StringIO(),
                err=io.StringIO(),
                renew_interval_seconds=0.01,
            )
            renewer.start()
            self.assertTrue(in_flight.wait(timeout=5.0), "renew request did not enter server")

            def release_server_soon() -> None:
                time.sleep(0.05)
                allow_finish.set()

            releaser = threading.Thread(target=release_server_soon, daemon=True)
            releaser.start()
            renewer.stop()
            releaser.join(timeout=2.0)

            self.assertFalse(renewer.is_alive)
            latest = renewer.current_handle()
            self.assertEqual(latest.fence, 43)
            # Releasing with latest handle succeeds under strict_fence=True
            client.release(latest, "zero-race release")
            self.assertEqual(len(state_race.release_requests), 1)
            self.assertEqual(state_race.release_requests[0][1]["fence"], 43)

    def test_evaluate_switch_exit_4_pure_positive_and_negative(self) -> None:
        target = "/nix/store/new-gen-nixos-system-britton-desktop"
        prev = "/nix/store/prev-gen-nixos-system-britton-desktop"

        # Positive: unchanged pre-existing failed units, generation switched
        res_ok = onix_deploy.evaluate_switch_exit_4(
            expected_target=target,
            active_gen=target,
            pre_failed=("old-backup.service", "stale-timer.service"),
            post_failed=("old-backup.service",),
        )
        self.assertTrue(res_ok.ok)
        self.assertEqual(res_ok.new_failed, ())
        self.assertEqual(res_ok.kiln_failed, ())
        self.assertEqual(res_ok.unchanged_pre_failed, ("old-backup.service",))
        self.assertTrue(res_ok.generation_switched)

        # Negative: new failed unit appeared
        res_new = onix_deploy.evaluate_switch_exit_4(
            expected_target=target,
            active_gen=target,
            pre_failed=("old-backup.service",),
            post_failed=("old-backup.service", "new-broken.service"),
        )
        self.assertFalse(res_new.ok)
        self.assertEqual(res_new.new_failed, ("new-broken.service",))

        # Negative: kiln-* unit failed even if it was already in PRE_FAILED
        res_kiln = onix_deploy.evaluate_switch_exit_4(
            expected_target=target,
            active_gen=target,
            pre_failed=("kiln-fleet.service",),
            post_failed=("kiln-fleet.service",),
        )
        self.assertFalse(res_kiln.ok)
        self.assertEqual(res_kiln.kiln_failed, ("kiln-fleet.service",))

        # Negative: generation did not switch
        res_gen = onix_deploy.evaluate_switch_exit_4(
            expected_target=target,
            active_gen=prev,
            pre_failed=("old-backup.service",),
            post_failed=("old-backup.service",),
        )
        self.assertFalse(res_gen.ok)
        self.assertFalse(res_gen.generation_switched)

    def test_switch_exit_4_with_unchanged_pre_failed_continues_smoke_and_resumes(self) -> None:
        state = MockKilnState(enable_control_plane=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(
                switch_rc=4,
                pre_failed=("legacy-backup.service", "old-sync.service"),
                post_failed=("legacy-backup.service", "old-sync.service"),
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--session",
                    "test-exit4-ok",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertIn("WARNING: switch-to-configuration exited 4", err.getvalue())
            self.assertIn("legacy-backup.service, old-sync.service", err.getvalue())
            # Must NOT have rolled back
            ssh_scripts = [inp or "" for cmd, inp in runner.calls if cmd[0] == "ssh"]
            self.assertFalse(any("PREV_GEN=" in s for s in ssh_scripts))
            # Must have continued to smoke, reported ready, auto-resumed, and released claim
            self.assertTrue(any("kiln-factory-smoke" in s for s in ssh_scripts))
            self.assertEqual(state.unpause_requests, ["britton-desktop"])
            self.assertEqual(len(state.release_requests), 1)

    def test_switch_exit_4_with_new_failed_unit_rolls_back_and_does_not_resume(self) -> None:
        state = MockKilnState(enable_control_plane=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(
                switch_rc=4,
                pre_failed=("legacy-backup.service",),
                post_failed=("legacy-backup.service", "freshly-broken.service"),
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 4)
            self.assertIn("freshly-broken.service", err.getvalue())
            ssh_scripts = [inp or "" for cmd, inp in runner.calls if cmd[0] == "ssh"]
            self.assertTrue(any("PREV_GEN=" in s and "switch-to-configuration" in s for s in ssh_scripts))
            self.assertEqual(state.unpause_requests, [])
            self.assertEqual(len(state.release_requests), 1)

    def test_switch_exit_4_with_kiln_unit_failed_rolls_back(self) -> None:
        state = MockKilnState(enable_control_plane=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(
                switch_rc=4,
                pre_failed=("kiln-web-service.service",),
                post_failed=("kiln-web-service.service",),
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 4)
            self.assertIn("kiln-web-service.service", err.getvalue())
            ssh_scripts = [inp or "" for cmd, inp in runner.calls if cmd[0] == "ssh"]
            self.assertTrue(any("PREV_GEN=" in s and "switch-to-configuration" in s for s in ssh_scripts))
            self.assertEqual(state.unpause_requests, [])
            self.assertEqual(len(state.release_requests), 1)

    def test_switch_exit_4_without_generation_switch_and_non_4_exit_both_roll_back(self) -> None:
        state = MockKilnState(enable_control_plane=True)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            # Case A: exit 4 but active generation did NOT switch
            runner_no_switch = FakeRunner(
                switch_rc=4,
                pre_failed=("legacy-backup.service",),
                post_failed=("legacy-backup.service",),
                post_gen="/nix/store/prev-gen-nixos-system-britton-desktop",
            )
            out1, err1 = io.StringIO(), io.StringIO()
            rc1 = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--backend", "raw", "--claims-url", srv.url],
                runner=runner_no_switch,
                stdout=out1,
                stderr=err1,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc1, 4)
            self.assertIn("did not switch", err1.getvalue())
            self.assertTrue(
                any("PREV_GEN=" in (inp or "") for cmd, inp in runner_no_switch.calls if cmd[0] == "ssh")
            )
            self.assertEqual(state.unpause_requests, [])

            # Case B: exit 1 (not 0/4) fails and rolls back
            runner_rc1 = FakeRunner(switch_rc=1)
            out2, err2 = io.StringIO(), io.StringIO()
            rc2 = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--backend", "raw", "--claims-url", srv.url],
                runner=runner_rc1,
                stdout=out2,
                stderr=err2,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc2, 1)
            self.assertTrue(
                any("PREV_GEN=" in (inp or "") for cmd, inp in runner_rc1.calls if cmd[0] == "ssh")
            )
            self.assertEqual(state.unpause_requests, [])

    def test_switch_warning_and_auto_restart_catch_mantle_crash_loop(self) -> None:
        self.assertIn("auto-restart", onix_deploy.build_prev_gen_script())
        self.assertIn("auto-restart", onix_deploy.build_post_switch_status_script())
        parsed = onix_deploy.parse_switch_warning_failed_units(
            "starting units...\nwarning: the following units failed: celld.service, mantle-rust-cache.service\n"
        )
        self.assertEqual(parsed, ("celld.service", "mantle-rust-cache.service"))

        # Even if pre-existing, a mantle-* critical unit failure must fail and roll back.
        ev_mantle = onix_deploy.evaluate_switch_exit_4(
            expected_target="/nix/store/new-gen",
            active_gen="/nix/store/new-gen",
            pre_failed=("celld.service", "mantle-rust-cache.service"),
            post_failed=("celld.service", "mantle-rust-cache.service"),
        )
        self.assertFalse(ev_mantle.ok)
        self.assertEqual(ev_mantle.kiln_failed, ("mantle-rust-cache.service",))

        # A brand-new crash-looping unit surfaced via switch-to-configuration warning must fail.
        ev_new = onix_deploy.evaluate_switch_exit_4(
            expected_target="/nix/store/new-gen",
            active_gen="/nix/store/new-gen",
            pre_failed=("celld.service",),
            post_failed=("celld.service", "new-broken.service"),
        )
        self.assertFalse(ev_new.ok)
        self.assertEqual(ev_new.new_failed, ("new-broken.service",))

    def test_require_fence_positive_and_negative_cases(self) -> None:
        # 1. --require-fence with --no-claim rejected (exit 2)
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                ["britton-desktop", "--repo", repo, "--require-fence", "--no-claim"],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 2)
            self.assertIn("--require-fence", err.getvalue())

        # 2. Positive fence + matching scope succeeds
        state_ok = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_ok) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--require-fence",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertEqual(len(state_ok.release_requests), 1)

        # 3. Zero/negative fence rejected before touching live host
        state_zero = MockKilnState()
        state_zero.fence = 0
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_zero) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--require-fence",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("positive fence", err.getvalue())
            self.assertEqual([c for c, _ in runner.calls if c[0] == "ssh"], [])
            self.assertEqual(len(state_zero.release_requests), 1)

        # 4. Scope mismatch rejected before touching live host
        state_mismatch = MockKilnState(override_scope="aspen3 system")
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_mismatch) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--require-fence",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("does not match expected", err.getvalue())
            self.assertEqual([c for c, _ in runner.calls if c[0] == "ssh"], [])

    def test_microvm_gate_cmd_runs_after_build_and_blocks_live_switch_on_failure(self) -> None:
        # Happy path: microvm gate runs after nix build and before nix copy / ssh switch
        state_ok = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_ok) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(
                build_stdout="/nix/store/closure-abc-nixos-system-aspen3\n",
                microvm_gate_rc=0,
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--microvm-gate-cmd",
                    "kiln-microvm-gate --host {host} --closure {closure}",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            non_git = [c for c, _ in runner.calls if c[0] != "git"]
            self.assertEqual(non_git[0][:2], ["nix", "build"])
            self.assertEqual(
                non_git[1],
                [
                    "kiln-microvm-gate",
                    "--host",
                    "aspen3",
                    "--closure",
                    "/nix/store/closure-abc-nixos-system-aspen3",
                ],
            )
            self.assertEqual(non_git[2][:2], ["nix", "copy"])
            self.assertIn("MICROVM_GATE_PASSED aspen3", out.getvalue())

        # Failure path: microvm gate fails -> no nix copy, no ssh switch, claim released
        state_fail = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_fail) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(microvm_gate_rc=3)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--microvm-gate-cmd",
                    "kiln-microvm-gate",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 3)
            self.assertIn("microvm gate failed", err.getvalue())
            self.assertEqual([c for c, _ in runner.calls if c[:2] == ["nix", "copy"]], [])
            self.assertEqual([c for c, _ in runner.calls if c[0] == "ssh"], [])
            self.assertEqual(len(state_fail.release_requests), 1)

    def test_fleet_canary_happy_path_rolls_out_primary_then_secondary_in_lockstep(self) -> None:
        state = MockKilnState(slo_status=200)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--fleet-canary",
                    "--slo-url",
                    f"{srv.url}/healthz",
                    "--require-fence",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            # Primary britton-desktop claimed first, then secondary aspen3
            self.assertEqual(
                [req["scope"] for req in state.acquire_requests],
                ["britton-desktop system", "aspen3 system"],
            )
            self.assertEqual(len(state.release_requests), 2)
            self.assertEqual(state.slo_requests, ["/healthz"])
            self.assertIn("SLO_PASSED britton-desktop", out.getvalue())
            self.assertIn(
                "FLEET_CANARY_COMPLETE primary=britton-desktop secondaries=aspen3",
                out.getvalue(),
            )

    def test_fleet_canary_slo_url_failure_rolls_back_primary_and_stops_fanout(self) -> None:
        state = MockKilnState(slo_status=503)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--fleet-canary",
                    "--slo-url",
                    f"{srv.url}/healthz",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("HTTP 503", err.getvalue())
            # Secondary host aspen3 must NEVER be claimed or touched
            self.assertEqual(
                [req["scope"] for req in state.acquire_requests],
                ["britton-desktop system"],
            )
            self.assertEqual(len(state.release_requests), 1)
            # Primary was rolled back
            self.assertTrue(
                any("PREV_GEN=" in (inp or "") for cmd, inp in runner.calls if cmd[0] == "ssh")
            )
            self.assertFalse(
                any("aspen3" in " ".join(cmd) for cmd, _ in runner.calls)
            )

    def test_fleet_canary_auto_restart_slo_failure_rolls_back_and_stops_fanout(self) -> None:
        state = MockKilnState(slo_status=200)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(slo_rc=1)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--fleet-canary",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("canary SLO check failed", err.getvalue())
            self.assertEqual(
                [req["scope"] for req in state.acquire_requests],
                ["britton-desktop system"],
            )
            self.assertTrue(
                any("PREV_GEN=" in (inp or "") for cmd, inp in runner.calls if cmd[0] == "ssh")
            )

    def test_fleet_canary_secondary_failure_stops_remaining_fanout(self) -> None:
        state = MockKilnState(slo_status=200)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner(smoke_rc_by_dest={"root@aspen3": 1})
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--fleet-canary",
                    "--fleet-hosts",
                    "aspen3,aspen2",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("halted on secondary host aspen3", err.getvalue())
            # britton-desktop and aspen3 were attempted; aspen2 was never touched
            self.assertEqual(
                [req["scope"] for req in state.acquire_requests],
                ["britton-desktop system", "aspen3 system"],
            )

    def test_dry_run_displays_canary_fence_slo_and_microvm_gate(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--dry-run",
                    "--require-fence",
                    "--microvm-gate-cmd",
                    "kiln-microvm-gate",
                    "--fleet-canary",
                    "--slo-url",
                    "http://127.0.0.1:8095/healthz",
                ],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            plan = out.getvalue()
            self.assertIn("require-fence:", plan)
            self.assertIn("microvm-gate: kiln-microvm-gate <TARGET>", plan)
            self.assertIn("canary SLO gate:", plan)
            self.assertIn("http://127.0.0.1:8095/healthz", plan)
            self.assertIn("fleet-canary lockstep rollout (only if primary green): aspen3", plan)

    def test_canary_slo_script_ignores_preexisting_noncritical_auto_restart_but_blocks_critical_and_new(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            fake_systemctl = fake_bin / "systemctl"
            fake_systemctl.write_text(
                "#!/bin/sh\n"
                'printf "%s\\n" "$FAKE_UNITS"\n',
                encoding="utf-8",
            )
            fake_systemctl.chmod(0o755)
            env = {**os.environ, "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}"}

            # Positive: pre-existing non-critical auto-restart units are tolerated
            script_ok = onix_deploy.build_canary_slo_script(
                ignore_failed=("celld.service", "qwen38-p150x2.service")
            )
            res_ok = subprocess.run(
                ["sh", "-c", script_ok],
                env={
                    **env,
                    "FAKE_UNITS": (
                        "celld.service loaded activating auto-restart celld\n"
                        "qwen38-p150x2.service loaded activating auto-restart qwen"
                    ),
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_ok.returncode, 0, msg=res_ok.stderr)

            # Negative 1: new auto-restart unit fails SLO gate
            res_new = subprocess.run(
                ["sh", "-c", script_ok],
                env={
                    **env,
                    "FAKE_UNITS": (
                        "celld.service loaded activating auto-restart celld\n"
                        "freshly-broken.service loaded activating auto-restart broken"
                    ),
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(res_new.returncode, 0)
            self.assertIn("freshly-broken.service", res_new.stderr)

            # Negative 2: critical kiln-/mantle- units are NEVER ignored even if in ignore_failed
            script_crit = onix_deploy.build_canary_slo_script(
                ignore_failed=("mantle-rust-cache.service", "celld.service")
            )
            res_crit = subprocess.run(
                ["sh", "-c", script_crit],
                env={
                    **env,
                    "FAKE_UNITS": "mantle-rust-cache.service loaded activating auto-restart cache",
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(res_crit.returncode, 0)
            self.assertIn("mantle-rust-cache.service", res_crit.stderr)

    def test_microvm_gate_flag_resolves_kiln_and_runs_preflight_gate(self) -> None:
        # Happy path: --microvm-gate resolves kiln on PATH and invokes
        # `<kiln> microvm-gate <TARGET> --host <host> --json` before nix copy / switch.
        state = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            receipt_dir = os.path.join(tmp, "receipts")
            runner = FakeRunner(
                build_stdout="/nix/store/closure-xyz-nixos-system-aspen3\n",
                microvm_gate_rc=0,
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--microvm-gate",
                    "--receipt-dir",
                    receipt_dir,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/usr/local/bin/kiln" if name == "kiln" else None,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            non_git = [c for c, _ in runner.calls if c[0] != "git"]
            self.assertEqual(non_git[0][:2], ["nix", "build"])
            self.assertEqual(
                non_git[1],
                [
                    "/usr/local/bin/kiln",
                    "microvm-gate",
                    "/nix/store/closure-xyz-nixos-system-aspen3",
                    "--host",
                    "aspen3",
                    "--json",
                ],
            )
            self.assertEqual(non_git[2][:2], ["nix", "copy"])
            self.assertIn("MICROVM_GATE_PASSED aspen3", out.getvalue())

        # Dry-run shows resolved command without duplicating <TARGET>.
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--dry-run",
                    "--microvm-gate",
                ],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/usr/local/bin/kiln" if name == "kiln" else None,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertIn(
                "microvm-gate: /usr/local/bin/kiln microvm-gate '<TARGET>' --host aspen3 --json",
                out.getvalue(),
            )
            self.assertEqual(out.getvalue().count("<TARGET>"), 2)  # microvm-gate + nix copy

    def test_microvm_gate_flag_fails_closed_when_kiln_missing_or_conflicting_or_failing(self) -> None:
        # Negative 1: kiln missing on PATH -> exit 2 before claim or build.
        state_missing = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_missing) as srv:
            repo = make_temp_git_repo(tmp)
            runner = FakeRunner()
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--microvm-gate",
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda _name: None,
            )
            self.assertEqual(rc, 2)
            self.assertIn("not found on PATH", err.getvalue())
            self.assertEqual(state_missing.acquire_requests, [])
            self.assertEqual([c for c, _ in runner.calls if c[0] != "git"], [])

        # Negative 2: --microvm-gate combined with --microvm-gate-cmd -> exit 2.
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--dry-run",
                    "--microvm-gate",
                    "--microvm-gate-cmd",
                    "kiln-microvm-gate",
                ],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/usr/local/bin/kiln" if name == "kiln" else None,
            )
            self.assertEqual(rc, 2)
            self.assertIn("cannot be combined", err.getvalue())

        # Negative 3: kiln microvm-gate returns non-zero -> blocks copy/switch, releases claim, no receipt.
        state_fail = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_fail) as srv:
            repo = make_temp_git_repo(tmp)
            receipt_dir = os.path.join(tmp, "receipts")
            runner = FakeRunner(microvm_gate_rc=1)
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "aspen3",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--microvm-gate",
                    "--receipt-dir",
                    receipt_dir,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
                which_fn=lambda name: "/usr/local/bin/kiln" if name == "kiln" else None,
            )
            self.assertEqual(rc, 1)
            self.assertIn("microvm gate failed", err.getvalue())
            self.assertEqual([c for c, _ in runner.calls if c[:2] == ["nix", "copy"]], [])
            self.assertEqual([c for c, _ in runner.calls if c[0] == "ssh"], [])
            self.assertEqual(len(state_fail.release_requests), 1)
            self.assertFalse(os.path.exists(receipt_dir))

    def test_deploy_provenance_receipt_emitted_deterministically_and_skipped_on_dry_run_or_failure(
        self,
    ) -> None:
        # Pure determinism check
        fixed_now = onix_deploy.datetime(2026, 12, 5, 18, 48, 35, tzinfo=onix_deploy.timezone.utc)
        r1 = onix_deploy.build_deploy_receipt(
            host="britton-desktop",
            git_commit="abc123def456",
            prev_gen="/nix/store/prev-gen",
            target_gen="/nix/store/new-gen",
            claim_identity="a" * 64,
            fence=42,
            smoke_passed=True,
            slo_url="http://127.0.0.1:8095/healthz",
            now_utc=fixed_now,
        )
        r2 = onix_deploy.build_deploy_receipt(
            host="britton-desktop",
            git_commit="abc123def456",
            prev_gen="/nix/store/prev-gen",
            target_gen="/nix/store/new-gen",
            claim_identity="a" * 64,
            fence=42,
            smoke_passed=True,
            slo_url="http://127.0.0.1:8095/healthz",
            now_utc=fixed_now,
        )
        self.assertEqual(r1, r2)
        self.assertEqual(r1["schema"], "kiln.deploy-receipt.v1")
        self.assertEqual(r1["timestamp_utc"], "2026-12-05T18:48:35Z")
        self.assertEqual(len(str(r1["receipt_sha256"])), 64)
        self.assertEqual(onix_deploy.receipt_filename(r1), onix_deploy.receipt_filename(r2))

        # Happy path deploy writes receipt and prints RECEIPT <path>
        state = MockKilnState(slo_status=200)
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state) as srv:
            repo = make_temp_git_repo(tmp)
            receipt_dir = os.path.join(tmp, "custom-receipts")
            head_sha = subprocess.run(
                ["git", "-C", repo, "rev-parse", "HEAD"],
                check=True,
                capture_output=True,
                text=True,
            ).stdout.strip()
            runner = FakeRunner(
                prev_gen="/nix/store/prev-gen-nixos-system-britton-desktop",
                build_stdout="/nix/store/target-gen-nixos-system-britton-desktop\n",
            )
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--slo-url",
                    f"{srv.url}/healthz",
                    "--receipt-dir",
                    receipt_dir,
                ],
                runner=runner,
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            receipt_lines = [
                ln for ln in out.getvalue().splitlines() if ln.startswith("RECEIPT ")
            ]
            self.assertEqual(len(receipt_lines), 1, msg=out.getvalue())
            receipt_path = receipt_lines[0][len("RECEIPT ") :].strip()
            self.assertTrue(receipt_path.startswith(receipt_dir))
            self.assertTrue(os.path.isfile(receipt_path))
            with open(receipt_path, "r", encoding="utf-8") as handle:
                doc = json.load(handle)
            self.assertEqual(doc["schema"], "kiln.deploy-receipt.v1")
            self.assertEqual(doc["host"], "britton-desktop")
            self.assertEqual(doc["git_commit"], head_sha)
            self.assertEqual(doc["prev_gen"], "/nix/store/prev-gen-nixos-system-britton-desktop")
            self.assertEqual(doc["target_gen"], "/nix/store/target-gen-nixos-system-britton-desktop")
            self.assertEqual(doc["claim_identity"], state.identity)
            self.assertEqual(doc["fence"], state.fence)
            self.assertTrue(doc["smoke_passed"])
            self.assertEqual(doc["slo_url"], f"{srv.url}/healthz")
            self.assertTrue(doc["timestamp_utc"].endswith("Z"))

        # Dry-run skips receipt emission cleanly
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            dry_receipt_dir = os.path.join(tmp, "dry-receipts")
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--dry-run",
                    "--receipt-dir",
                    dry_receipt_dir,
                ],
                runner=FakeRunner(),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 0, msg=err.getvalue())
            self.assertNotIn("RECEIPT ", out.getvalue())
            self.assertFalse(os.path.exists(dry_receipt_dir))

        # Smoke failure + rollback emits NO receipt
        state_rb = MockKilnState()
        with tempfile.TemporaryDirectory() as tmp, MockKilnServer(state_rb) as srv:
            repo = make_temp_git_repo(tmp)
            rb_receipt_dir = os.path.join(tmp, "rb-receipts")
            out, err = io.StringIO(), io.StringIO()
            rc = onix_deploy.main(
                [
                    "britton-desktop",
                    "--repo",
                    repo,
                    "--backend",
                    "raw",
                    "--claims-url",
                    srv.url,
                    "--receipt-dir",
                    rb_receipt_dir,
                ],
                runner=FakeRunner(smoke_rc=1),
                stdout=out,
                stderr=err,
                local_hostname="britton-desktop",
                install_signals=False,
            )
            self.assertEqual(rc, 1)
            self.assertNotIn("RECEIPT ", out.getvalue())
            self.assertFalse(os.path.exists(rb_receipt_dir))

    def test_prev_gen_script_captures_crashlooping_activating_service_in_pre_failed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            fake_readlink = fake_bin / "readlink"
            fake_readlink.write_text(
                "#!/bin/sh\n"
                'printf "/nix/store/prev-gen-nixos-system-britton-desktop\\n"\n',
                encoding="utf-8",
            )
            fake_readlink.chmod(0o755)

            fake_systemctl = fake_bin / "systemctl"
            fake_systemctl.write_text(
                "#!/bin/sh\n"
                'case "$1" in\n'
                "  --failed)\n"
                '    printf "old-failed.service loaded failed failed old\\n"\n'
                "    ;;\n"
                "  list-units)\n"
                '    printf "%s\\n" \\\n'
                '      "celld.service loaded activating auto-restart celld" \\\n'
                '      "qwen38-p150x2.service loaded activating start start Qwen3.8" \\\n'
                '      "restarting-pre.service loaded activating start-pre pre" \\\n'
                '      "exitcode-post.service loaded activating start-post post" \\\n'
                '      "healthy-first-start.service loaded activating start healthy"\n'
                "    ;;\n"
                "  show)\n"
                '    unit=""\n'
                '    for arg in "$@"; do unit="$arg"; done\n'
                '    case "$unit" in\n'
                "      qwen38-p150x2.service)\n"
                '        printf "exit-code\\n3\\n"\n'
                "        ;;\n"
                "      restarting-pre.service)\n"
                '        printf "success\\n2\\n"\n'
                "        ;;\n"
                "      exitcode-post.service)\n"
                '        printf "exit-code\\n0\\n"\n'
                "        ;;\n"
                "      healthy-first-start.service)\n"
                '        printf "success\\n0\\n"\n'
                "        ;;\n"
                "      *)\n"
                "        exit 1\n"
                "        ;;\n"
                "    esac\n"
                "    ;;\n"
                "  *)\n"
                "    exit 1\n"
                "    ;;\n"
                "esac\n",
                encoding="utf-8",
            )
            fake_systemctl.chmod(0o755)
            env = {**os.environ, "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}"}

            script = onix_deploy.build_prev_gen_script()
            res = subprocess.run(
                ["sh", "-s"],
                input=script,
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, msg=res.stderr)
            gen, pre_failed = onix_deploy.parse_gen_and_failed_units(res.stdout, "PRE_FAILED:")
            self.assertEqual(gen, "/nix/store/prev-gen-nixos-system-britton-desktop")
            self.assertEqual(
                pre_failed,
                (
                    "celld.service",
                    "exitcode-post.service",
                    "old-failed.service",
                    "qwen38-p150x2.service",
                    "restarting-pre.service",
                ),
            )
            self.assertNotIn("healthy-first-start.service", pre_failed)

    def test_prev_gen_script_excludes_healthy_first_start_and_preserves_critical_unit_safety(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            fake_readlink = fake_bin / "readlink"
            fake_readlink.write_text(
                "#!/bin/sh\n"
                'printf "/nix/store/prev-gen-nixos-system-britton-desktop\\n"\n',
                encoding="utf-8",
            )
            fake_readlink.chmod(0o755)

            fake_systemctl = fake_bin / "systemctl"
            fake_systemctl.write_text(
                "#!/bin/sh\n"
                'case "$1" in\n'
                "  --failed)\n"
                "    exit 0\n"
                "    ;;\n"
                "  list-units)\n"
                '    printf "%s\\n" "$FAKE_LIST_UNITS"\n'
                "    ;;\n"
                "  show)\n"
                '    printf "%s\\n" "$FAKE_SHOW_OUT"\n'
                "    ;;\n"
                "  *)\n"
                "    exit 1\n"
                "    ;;\n"
                "esac\n",
                encoding="utf-8",
            )
            fake_systemctl.chmod(0o755)
            base_env = {**os.environ, "PATH": f"{fake_bin}:{os.environ.get('PATH', '')}"}
            script = onix_deploy.build_prev_gen_script()

            # Negative: genuinely healthy first-start activating (start) service with
            # NRestarts=0 and Result=success is NOT added to PRE_FAILED (in either property order).
            for show_out in ("success\n0", "0\nsuccess"):
                res = subprocess.run(
                    ["sh", "-s"],
                    input=script,
                    env={
                        **base_env,
                        "FAKE_LIST_UNITS": "fresh-boot.service loaded activating start starting",
                        "FAKE_SHOW_OUT": show_out,
                    },
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertEqual(res.returncode, 0, msg=res.stderr)
                gen, pre_failed = onix_deploy.parse_gen_and_failed_units(
                    res.stdout, "PRE_FAILED:"
                )
                self.assertEqual(gen, "/nix/store/prev-gen-nixos-system-britton-desktop")
                self.assertEqual(pre_failed, ())

            # Safety invariant: even if a critical kiln-*/mantle-* unit is crash-looping
            # in activating (start) and captured in PRE_FAILED, evaluate_switch_exit_4 and
            # build_canary_slo_script STILL never ignore it.
            res_crit = subprocess.run(
                ["sh", "-s"],
                input=script,
                env={
                    **base_env,
                    "FAKE_LIST_UNITS": "kiln-web.service loaded activating start kiln web",
                    "FAKE_SHOW_OUT": "exit-code\n4",
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res_crit.returncode, 0, msg=res_crit.stderr)
            _, crit_pre_failed = onix_deploy.parse_gen_and_failed_units(
                res_crit.stdout, "PRE_FAILED:"
            )
            self.assertEqual(crit_pre_failed, ("kiln-web.service",))
            ev = onix_deploy.evaluate_switch_exit_4(
                expected_target="/nix/store/new-gen",
                active_gen="/nix/store/new-gen",
                pre_failed=crit_pre_failed,
                post_failed=("kiln-web.service",),
            )
            self.assertFalse(ev.ok)
            self.assertEqual(ev.kiln_failed, ("kiln-web.service",))
            slo_script = onix_deploy.build_canary_slo_script(ignore_failed=crit_pre_failed)
            self.assertNotIn("kiln-web.service", slo_script)


if __name__ == "__main__":
    unittest.main()
