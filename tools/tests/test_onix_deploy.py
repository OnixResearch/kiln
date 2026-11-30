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
        cordon_conflict_payload: dict | None = None,
    ) -> None:
        self.conflict_payload = conflict_payload
        self.enable_control_plane = enable_control_plane
        self.cordon_conflict_payload = cordon_conflict_payload
        self.acquire_requests: list[dict] = []
        self.release_requests: list[tuple[str, dict]] = []
        self.cordon_requests: list[tuple[str, dict]] = []
        self.uncordon_requests: list[str] = []
        self.status_reports: list[tuple[str, dict]] = []
        self.identity = "a" * 64
        self.fence = 42


class MockKilnServer:
    def __init__(self, state: MockKilnState) -> None:
        self.state = state

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: object) -> None:
                return

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8")
                body = json.loads(raw) if raw else {}
                if self.path == "/v1/claims":
                    state.acquire_requests.append(body)
                    if state.conflict_payload is not None:
                        self._send(409, state.conflict_payload)
                        return
                    self._send(
                        201,
                        {
                            "outcome": "granted",
                            "claim": {
                                "identity": state.identity,
                                "fence": state.fence,
                                "scope": body["scope"],
                            },
                        },
                    )
                    return

                m = re.fullmatch(r"/v1/claims/([^/]+)/release", self.path)
                if m:
                    claim_id = m.group(1)
                    state.release_requests.append((claim_id, body))
                    self._send(
                        200,
                        {
                            "outcome": "released",
                            "claim": {
                                "identity": claim_id,
                                "fence": body.get("fence", state.fence),
                            },
                        },
                    )
                    return

                if state.enable_control_plane:
                    m_cordon = re.fullmatch(r"/v1/machines/([^/]+)/cordon", self.path)
                    if m_cordon:
                        host = m_cordon.group(1)
                        state.cordon_requests.append((host, body))
                        if state.cordon_conflict_payload is not None:
                            self._send(409, state.cordon_conflict_payload)
                            return
                        self._send(200, {"machine": host, "cordon": "Cordoned", "rv": 1})
                        return
                    m_uncordon = re.fullmatch(r"/v1/machines/([^/]+)/uncordon", self.path)
                    if m_uncordon:
                        host = m_uncordon.group(1)
                        state.uncordon_requests.append(host)
                        self._send(200, {"machine": host, "cordon": "Active", "rv": 3})
                        return
                    m_status = re.fullmatch(r"/v1/machines/([^/]+)/status", self.path)
                    if m_status:
                        host = m_status.group(1)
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
        switch_rc: int = 0,
        smoke_rc: int = 0,
        rollback_rc: int = 0,
        confirm_guard_rc: int = 0,
        on_build: object | None = None,
    ) -> None:
        self.build_rc = build_rc
        self.build_stdout = build_stdout
        self.prev_gen = prev_gen
        self.switch_rc = switch_rc
        self.smoke_rc = smoke_rc
        self.rollback_rc = rollback_rc
        self.confirm_guard_rc = confirm_guard_rc
        self.on_build = on_build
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
            if "readlink -f /nix/var/nix/profiles/system" in script:
                return subprocess.CompletedProcess(cmd, 0, stdout=self.prev_gen + "\n", stderr="")
            if "PREV_GEN=" in script and "switch-to-configuration" in script:
                return subprocess.CompletedProcess(cmd, self.rollback_rc, stdout="rolled back\n", stderr="")
            if "TARGET=" in script and "switch-to-configuration" in script:
                return subprocess.CompletedProcess(cmd, self.switch_rc, stdout="switched\n", stderr="")
            if "systemctl --failed" in script:
                return subprocess.CompletedProcess(
                    cmd,
                    self.smoke_rc,
                    stdout="ALL CHECKS PASSED\n" if self.smoke_rc == 0 else "",
                    stderr="" if self.smoke_rc == 0 else "smoke failed\n",
                )
            if "GUARD_CONFIRM_BIN=" in script:
                return subprocess.CompletedProcess(
                    cmd,
                    self.confirm_guard_rc,
                    stdout="CONFIRMED kiln-deploy-guard\n" if self.confirm_guard_rc == 0 else "",
                    stderr="" if self.confirm_guard_rc == 0 else "kiln-deploy-guard-confirm failed\n",
                )
        raise AssertionError(f"unexpected command in FakeRunner: {cmd!r} input={input_text!r}")


class OnixDeployTests(unittest.TestCase):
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

    def test_cordon_status_report_and_uncordon_lifecycle(self) -> None:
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
                        "test-cordon",
                    ],
                    runner=runner,
                    stdout=out,
                    stderr=err,
                    local_hostname="britton-desktop",
                    install_signals=False,
                )
                self.assertEqual(rc, 0, err.getvalue())
                self.assertEqual(len(state.cordon_requests), 1)
                self.assertEqual(state.cordon_requests[0][0], "britton-desktop")
                self.assertEqual(len(state.status_reports), 1)
                self.assertEqual(state.status_reports[0][0], "britton-desktop")
                self.assertEqual(state.uncordon_requests, ["britton-desktop"])
                self.assertEqual(len(state.release_requests), 1)

    def test_fdb_409_cordon_conflict_aborts_before_build_and_releases_claim(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = make_temp_git_repo(tmp)
            state = MockKilnState(
                enable_control_plane=True,
                cordon_conflict_payload={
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
                self.assertIn("disruption budget / cordon conflict", err.getvalue())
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
            self.assertEqual(state.uncordon_requests, ["aspen3"])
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

            # Negative: --require-deploy-guard fails deploy if confirm script fails, skips uncordon, releases claim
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
                self.assertEqual(state_fail.uncordon_requests, [])
                self.assertEqual(len(state_fail.release_requests), 1)


if __name__ == "__main__":
    unittest.main()
