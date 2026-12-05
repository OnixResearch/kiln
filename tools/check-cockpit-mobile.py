#!/usr/bin/env python3
"""Zero-dependency Cockpit Mobile, Desktop & Fleet-Pulse truth gate verifier.

Modes:
  --self-test   Runs offline pure-logic & contract tests (no browser/network needed).
  --url <URL>   Checks HTTP 200 and drives headless Chromium at mobile (390x844)
                and desktop (1440x900) viewports via DevTools Protocol (CDP),
                asserting zero horizontal overflow, presence of
                "MANTLE EXECUTOR TELEMETRY", zero uncaught page/JS errors, and
                zero leaked "https://localhost:9443" URLs.
  --pulse-url   Optional GET /api/cockpit/pulse URL to verify live
                `kiln.fleet-pulse.v1` payload truth alongside viewport checks.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import dataclass
from typing import Any

REQUIRED_MARKER = "MANTLE EXECUTOR TELEMETRY"
FORBIDDEN_URL_LEAK = "https://localhost:9443"
FLEET_PULSE_SCHEMA = "kiln.fleet-pulse.v1"
FLEET_PULSE_LIST_FIELDS: tuple[str, ...] = (
    "active_agents",
    "hosts",
    "swarm_news",
    "deploy_receipts",
    "lattice_runs",
)
VIEWPORTS: tuple[tuple[str, int, int], ...] = (
    ("mobile", 390, 844),
    ("desktop", 1440, 900),
)
DEFAULT_TIMEOUT_SECS = 20.0
CDP_MAGIC_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


@dataclass(frozen=True)
class ViewportMetrics:
    name: str
    width: int
    height: int
    http_status: int
    scroll_width: int
    inner_width: int
    marker_present: bool
    uncaught_errors: tuple[str, ...]
    leaked_localhost_url: bool = False


@dataclass(frozen=True)
class PulseValidationResult:
    passed: bool
    failures: tuple[str, ...]
    schema: str | None = None
    host_count: int = 0
    active_agent_count: int = 0
    http_status: int | None = None
    url: str | None = None

    def to_dict(self) -> dict[str, Any]:
        return {
            "passed": self.passed,
            "schema": self.schema,
            "host_count": self.host_count,
            "active_agent_count": self.active_agent_count,
            "http_status": self.http_status,
            "url": self.url,
            "failures": list(self.failures),
        }


@dataclass(frozen=True)
class GateEvaluation:
    passed: bool
    failures: tuple[str, ...]
    viewports: tuple[ViewportMetrics, ...]
    pulse: PulseValidationResult | None = None

    def to_dict(self) -> dict[str, Any]:
        payload: dict[str, Any] = {
            "schema": "kiln.cockpit-mobile-gate.v1",
            "verdict": "PASS" if self.passed else "FAIL",
            "failures": list(self.failures),
            "viewports": [
                {
                    "name": v.name,
                    "width": v.width,
                    "height": v.height,
                    "http_status": v.http_status,
                    "scroll_width": v.scroll_width,
                    "inner_width": v.inner_width,
                    "overflow_px": max(0, v.scroll_width - v.inner_width),
                    "marker_present": v.marker_present,
                    "leaked_localhost_url": v.leaked_localhost_url,
                    "uncaught_errors": list(v.uncaught_errors),
                }
                for v in self.viewports
            ],
        }
        if self.pulse is not None:
            payload["pulse"] = self.pulse.to_dict()
        return payload


def detect_forbidden_url_leak(rendered_html_or_text: str) -> bool:
    """Pure detector for leaked https://localhost:9443 references in rendered HTML/text."""
    return FORBIDDEN_URL_LEAK in rendered_html_or_text


def validate_fleet_pulse_payload(
    payload_bytes: bytes | bytearray | str,
) -> PulseValidationResult:
    """Pure fail-closed validator for `kiln.fleet-pulse.v1` JSON payloads."""
    if isinstance(payload_bytes, (bytes, bytearray)):
        try:
            text = bytes(payload_bytes).decode("utf-8", errors="strict")
        except UnicodeDecodeError as err:
            return PulseValidationResult(
                passed=False,
                failures=(f"fleet_pulse: payload is not valid UTF-8: {err}",),
            )
    elif isinstance(payload_bytes, str):
        text = payload_bytes
    else:
        return PulseValidationResult(
            passed=False,
            failures=(
                f"fleet_pulse: expected bytes or str payload, got {type(payload_bytes).__name__}",
            ),
        )

    try:
        parsed = json.loads(text)
    except json.JSONDecodeError as err:
        return PulseValidationResult(
            passed=False,
            failures=(f"fleet_pulse: malformed JSON: {err}",),
        )

    if not isinstance(parsed, dict):
        return PulseValidationResult(
            passed=False,
            failures=(
                f"fleet_pulse: top-level JSON must be an object, got {type(parsed).__name__}",
            ),
        )

    failures: list[str] = []
    schema_val = parsed.get("schema")
    schema_str = schema_val if isinstance(schema_val, str) else None
    if schema_val != FLEET_PULSE_SCHEMA:
        failures.append(
            f"fleet_pulse: expected schema {FLEET_PULSE_SCHEMA!r}, got {schema_val!r}"
        )

    for field in FLEET_PULSE_LIST_FIELDS:
        if field not in parsed or not isinstance(parsed[field], list):
            failures.append(f"fleet_pulse: field {field!r} must be a JSON list")

    hosts = parsed.get("hosts")
    host_count = len(hosts) if isinstance(hosts, list) else 0
    if isinstance(hosts, list) and host_count == 0:
        failures.append("fleet_pulse: field 'hosts' must be non-empty")

    active_agents = parsed.get("active_agents")
    active_agent_count = len(active_agents) if isinstance(active_agents, list) else 0

    return PulseValidationResult(
        passed=len(failures) == 0,
        failures=tuple(failures),
        schema=schema_str,
        host_count=host_count,
        active_agent_count=active_agent_count,
    )


def evaluate_pulse_probe(
    url: str,
    http_status: int,
    payload_bytes: bytes,
    transport_error: str | None = None,
) -> PulseValidationResult:
    """Pure evaluator for a live GET /api/cockpit/pulse HTTP response."""
    if transport_error is not None:
        return PulseValidationResult(
            passed=False,
            failures=(f"fleet_pulse ({url}): request failed: {transport_error}",),
            http_status=http_status,
            url=url,
        )
    if http_status != 200:
        return PulseValidationResult(
            passed=False,
            failures=(f"fleet_pulse ({url}): expected HTTP 200, got {http_status}",),
            http_status=http_status,
            url=url,
        )
    validated = validate_fleet_pulse_payload(payload_bytes)
    return PulseValidationResult(
        passed=validated.passed,
        failures=validated.failures,
        schema=validated.schema,
        host_count=validated.host_count,
        active_agent_count=validated.active_agent_count,
        http_status=http_status,
        url=url,
    )


def evaluate_viewport(metrics: ViewportMetrics) -> list[str]:
    """Pure functional evaluator for one viewport snapshot."""
    failures: list[str] = []
    if metrics.http_status != 200:
        failures.append(
            f"{metrics.name}: expected HTTP 200, got {metrics.http_status}"
        )
    if metrics.inner_width <= 0:
        failures.append(
            f"{metrics.name}: invalid innerWidth ({metrics.inner_width})"
        )
    elif metrics.scroll_width > metrics.inner_width:
        overflow = metrics.scroll_width - metrics.inner_width
        failures.append(
            f"{metrics.name} ({metrics.width}x{metrics.height}): horizontal overflow "
            f"scrollWidth={metrics.scroll_width} > innerWidth={metrics.inner_width} (+{overflow}px)"
        )
    if not metrics.marker_present:
        failures.append(
            f"{metrics.name}: missing required marker {REQUIRED_MARKER!r}"
        )
    if metrics.leaked_localhost_url:
        failures.append(
            f"{metrics.name}: rendered page leaked forbidden URL {FORBIDDEN_URL_LEAK!r}"
        )
    if metrics.uncaught_errors:
        failures.append(
            f"{metrics.name}: {len(metrics.uncaught_errors)} uncaught error(s): "
            f"{'; '.join(metrics.uncaught_errors)}"
        )
    return failures


def evaluate_gate(
    viewports: tuple[ViewportMetrics, ...],
    pulse: PulseValidationResult | None = None,
) -> GateEvaluation:
    """Pure functional evaluator across all required viewports and optional pulse probe."""
    failures: list[str] = []
    seen = {v.name for v in viewports}
    for req_name, _, _ in VIEWPORTS:
        if req_name not in seen:
            failures.append(f"missing required viewport evaluation: {req_name}")
    for v in viewports:
        failures.extend(evaluate_viewport(v))
    if pulse is not None and not pulse.passed:
        failures.extend(pulse.failures)
    return GateEvaluation(
        passed=len(failures) == 0,
        failures=tuple(failures),
        viewports=viewports,
        pulse=pulse,
    )


def check_http_status(url: str, timeout_secs: float) -> int:
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout_secs) as resp:
            return int(resp.status)
    except urllib.error.HTTPError as err:
        return int(err.code)


def fetch_fleet_pulse(url: str, timeout_secs: float) -> tuple[int, bytes, str | None]:
    req = urllib.request.Request(
        url,
        method="GET",
        headers={"Accept": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout_secs) as resp:
            return int(resp.status), resp.read(), None
    except urllib.error.HTTPError as err:
        body = err.read() if err.fp is not None else b""
        return int(err.code), body, None
    except (urllib.error.URLError, OSError) as err:
        return 0, b"", str(err)


def discover_chromium(explicit_path: str | None) -> str:
    if explicit_path:
        if os.path.isfile(explicit_path) and os.access(explicit_path, os.X_OK):
            return explicit_path
        raise FileNotFoundError(f"chromium binary not executable: {explicit_path}")
    for candidate in ("chromium", "chromium-browser", "google-chrome"):
        found = shutil.which(candidate)
        if found:
            return found
    raise FileNotFoundError("no headless chromium binary found in PATH")


def pick_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


class MinimalCdpClient:
    """Tiny RFC 6455 WebSocket client over stdlib socket for Chromium CDP."""

    def __init__(self, ws_url: str, timeout_secs: float) -> None:
        if not ws_url.startswith("ws://"):
            raise ValueError(f"unsupported websocket url: {ws_url}")
        rest = ws_url[len("ws://") :]
        host_port, _, path = rest.partition("/")
        host, _, port_str = host_port.partition(":")
        port = int(port_str or "80")
        target_path = "/" + path

        self._sock = socket.create_connection((host, port), timeout=timeout_secs)
        self._sock.settimeout(timeout_secs)
        self._buf = bytearray()
        self._next_id = 1
        self.exceptions: list[str] = []

        key = base64.b64encode(os.urandom(16)).decode("ascii")
        handshake = (
            f"GET {target_path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self._sock.sendall(handshake.encode("ascii"))

        header_bytes = b""
        while b"\r\n\r\n" not in header_bytes:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise ConnectionError("CDP websocket closed during handshake")
            header_bytes += chunk
        head, _, tail = header_bytes.partition(b"\r\n\r\n")
        self._buf.extend(tail)

        expected_accept = base64.b64encode(
            hashlib.sha1((key + CDP_MAGIC_GUID).encode("ascii")).digest()
        ).decode("ascii")
        head_text = head.decode("iso-8859-1", errors="replace")
        if "101 " not in head_text or expected_accept not in head_text:
            raise ConnectionError(f"CDP websocket handshake rejected: {head_text!r}")

    def close(self) -> None:
        try:
            self._sock.close()
        except OSError:
            pass

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self._sock.recv(4096)
            if not chunk:
                raise ConnectionError("CDP websocket EOF")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _send_text(self, text: str) -> None:
        payload = text.encode("utf-8")
        mask_key = os.urandom(4)
        length = len(payload)
        header = bytearray([0x81])
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask_key)
        masked = bytes(b ^ mask_key[i % 4] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + masked)

    def _recv_frame_text(self) -> str:
        while True:
            b1, b2 = self._recv_exact(2)
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            mask = self._recv_exact(4) if masked else b""
            data = self._recv_exact(length)
            if masked:
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            if opcode == 0x01:
                return data.decode("utf-8", errors="replace")
            if opcode == 0x08:
                raise ConnectionError("CDP websocket closed by peer")
            if opcode == 0x09:
                # Ping -> respond with Pong
                pong_mask = os.urandom(4)
                pong_hdr = bytearray([0x8A, 0x80 | min(len(data), 125)])
                pong_hdr.extend(pong_mask)
                pong_body = bytes(
                    b ^ pong_mask[i % 4] for i, b in enumerate(data[:125])
                )
                self._sock.sendall(bytes(pong_hdr) + pong_body)

    def call(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        req_id = self._next_id
        self._next_id += 1
        msg = {"id": req_id, "method": method, "params": params or {}}
        self._send_text(json.dumps(msg))
        while True:
            raw = self._recv_frame_text()
            parsed = json.loads(raw)
            if parsed.get("method") == "Runtime.exceptionThrown":
                details = parsed.get("params", {}).get("exceptionDetails", {})
                text = details.get("text", "uncaught exception")
                exc_desc = details.get("exception", {}).get("description", "")
                self.exceptions.append(f"{text}: {exc_desc}".strip(": "))
                continue
            if parsed.get("id") == req_id:
                if "error" in parsed:
                    raise RuntimeError(f"CDP error for {method}: {parsed['error']}")
                return parsed.get("result", {})


def wait_for_cdp_page(port: int, timeout_secs: float) -> str:
    deadline = time.monotonic() + timeout_secs
    last_err: Exception | None = None
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/json/list", timeout=1.0
            ) as resp:
                pages = json.loads(resp.read().decode("utf-8"))
                for page in pages:
                    if page.get("type") == "page" and page.get("webSocketDebuggerUrl"):
                        return str(page["webSocketDebuggerUrl"])
        except Exception as err:  # noqa: BLE001
            last_err = err
        time.sleep(0.1)
    raise RuntimeError(f"Chromium CDP did not become ready on port {port}: {last_err}")


def probe_viewport_with_chromium(
    chromium_bin: str,
    url: str,
    http_status: int,
    name: str,
    width: int,
    height: int,
    timeout_secs: float,
) -> ViewportMetrics:
    port = pick_free_port()
    with tempfile.TemporaryDirectory(
        prefix="kiln-cockpit-gate-", ignore_cleanup_errors=True
    ) as user_dir:
        cmd = [
            chromium_bin,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            f"--user-data-dir={user_dir}",
            f"--remote-debugging-port={port}",
            f"--window-size={width},{height}",
            "about:blank",
        ]
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        client: MinimalCdpClient | None = None
        try:
            ws_url = wait_for_cdp_page(port, timeout_secs)
            client = MinimalCdpClient(ws_url, timeout_secs)
            client.call("Page.enable")
            client.call("Runtime.enable")
            client.call(
                "Emulation.setDeviceMetricsOverride",
                {
                    "width": width,
                    "height": height,
                    "deviceScaleFactor": 1,
                    "mobile": name == "mobile",
                },
            )
            client.call("Page.navigate", {"url": url})
            # Wait briefly for document readyState == complete.
            deadline = time.monotonic() + timeout_secs
            while time.monotonic() < deadline:
                res = client.call(
                    "Runtime.evaluate",
                    {"expression": "document.readyState", "returnByValue": True},
                )
                if res.get("result", {}).get("value") == "complete":
                    break
                time.sleep(0.1)
            time.sleep(0.25)

            expr = (
                "(() => {"
                "  const bodyText = (document.body && document.body.innerText) || '';"
                "  const html = (document.documentElement && document.documentElement.outerHTML) || '';"
                f"  const forbidden = {json.dumps(FORBIDDEN_URL_LEAK)};"
                "  return {"
                "    scrollWidth: document.documentElement ? document.documentElement.scrollWidth : 0,"
                "    innerWidth: window.innerWidth || 0,"
                f"    markerPresent: bodyText.includes({json.dumps(REQUIRED_MARKER)}),"
                "    leakedLocalhostUrl: html.includes(forbidden) || bodyText.includes(forbidden)"
                "  };"
                "})()"
            )
            eval_res = client.call(
                "Runtime.evaluate",
                {"expression": expr, "returnByValue": True},
            )
            val = eval_res.get("result", {}).get("value") or {}
            return ViewportMetrics(
                name=name,
                width=width,
                height=height,
                http_status=http_status,
                scroll_width=int(val.get("scrollWidth", 0)),
                inner_width=int(val.get("innerWidth", 0)),
                marker_present=bool(val.get("markerPresent", False)),
                uncaught_errors=tuple(client.exceptions),
                leaked_localhost_url=bool(val.get("leakedLocalhostUrl", False)),
            )
        finally:
            if client is not None:
                client.close()
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        pass


def run_self_test() -> GateEvaluation:
    """Offline positive & negative contract tests for the Cockpit visual & pulse truth gate."""
    # Positive: clean mobile (390x844) + desktop (1440x900) snapshots must PASS.
    good_mobile = ViewportMetrics(
        name="mobile",
        width=390,
        height=844,
        http_status=200,
        scroll_width=390,
        inner_width=390,
        marker_present=True,
        uncaught_errors=(),
        leaked_localhost_url=False,
    )
    good_desktop = ViewportMetrics(
        name="desktop",
        width=1440,
        height=900,
        http_status=200,
        scroll_width=1440,
        inner_width=1440,
        marker_present=True,
        uncaught_errors=(),
        leaked_localhost_url=False,
    )
    ok_eval = evaluate_gate((good_mobile, good_desktop))
    assert ok_eval.passed, f"expected clean viewports to pass, got {ok_eval.failures}"

    # Negative 1: horizontal overflow on mobile must FAIL.
    overflow_mobile = ViewportMetrics(
        name="mobile",
        width=390,
        height=844,
        http_status=200,
        scroll_width=438,
        inner_width=390,
        marker_present=True,
        uncaught_errors=(),
        leaked_localhost_url=False,
    )
    overflow_eval = evaluate_gate((overflow_mobile, good_desktop))
    assert not overflow_eval.passed, "expected mobile overflow to fail"
    assert any("horizontal overflow" in f for f in overflow_eval.failures)

    # Negative 2: missing MANTLE EXECUTOR TELEMETRY marker must FAIL.
    missing_marker = ViewportMetrics(
        name="desktop",
        width=1440,
        height=900,
        http_status=200,
        scroll_width=1440,
        inner_width=1440,
        marker_present=False,
        uncaught_errors=(),
        leaked_localhost_url=False,
    )
    marker_eval = evaluate_gate((good_mobile, missing_marker))
    assert not marker_eval.passed, "expected missing marker to fail"
    assert any(REQUIRED_MARKER in f for f in marker_eval.failures)

    # Negative 3: uncaught JS error must FAIL.
    js_err = ViewportMetrics(
        name="mobile",
        width=390,
        height=844,
        http_status=200,
        scroll_width=390,
        inner_width=390,
        marker_present=True,
        uncaught_errors=("ReferenceError: mantleStatus is not defined",),
        leaked_localhost_url=False,
    )
    err_eval = evaluate_gate((js_err, good_desktop))
    assert not err_eval.passed, "expected uncaught JS error to fail"

    # Negative 4: non-200 HTTP status must FAIL.
    bad_http = ViewportMetrics(
        name="mobile",
        width=390,
        height=844,
        http_status=503,
        scroll_width=390,
        inner_width=390,
        marker_present=True,
        uncaught_errors=(),
        leaked_localhost_url=False,
    )
    http_eval = evaluate_gate((bad_http, good_desktop))
    assert not http_eval.passed, "expected HTTP 503 to fail"

    # Negative 5: missing required desktop viewport must FAIL.
    partial_eval = evaluate_gate((good_mobile,))
    assert not partial_eval.passed, "expected partial viewport set to fail"

    # Positive & Negative 6: https://localhost:9443 HTML leak detector.
    clean_html = (
        "<html><body><main>MANTLE EXECUTOR TELEMETRY "
        "<a href=\"https://kiln.blr.dev\">Kiln</a></main></body></html>"
    )
    assert not detect_forbidden_url_leak(clean_html), "clean HTML must not trigger leak detector"

    leaked_html = (
        "<html><body><main>MANTLE EXECUTOR TELEMETRY "
        "<a href=\"https://localhost:9443/api/cockpit/pulse\">broken</a></main></body></html>"
    )
    assert detect_forbidden_url_leak(leaked_html), "leaked https://localhost:9443 must trigger detector"

    leaked_mobile = ViewportMetrics(
        name="mobile",
        width=390,
        height=844,
        http_status=200,
        scroll_width=390,
        inner_width=390,
        marker_present=True,
        uncaught_errors=(),
        leaked_localhost_url=True,
    )
    leak_eval = evaluate_gate((leaked_mobile, good_desktop))
    assert not leak_eval.passed, "expected leaked https://localhost:9443 viewport to fail"
    assert any(FORBIDDEN_URL_LEAK in f for f in leak_eval.failures)

    # Positive & Negative 7: validate_fleet_pulse_payload & evaluate_pulse_probe.
    valid_pulse_bytes = json.dumps(
        {
            "schema": FLEET_PULSE_SCHEMA,
            "generated_at": "2026-12-05T21:33:00Z",
            "active_agents": [
                {
                    "host": "britton-desktop",
                    "tool": "antigravity",
                    "scope": "onixresearch/kiln",
                }
            ],
            "hosts": [
                {"host": "britton-desktop", "status": "online"},
                {"host": "aspen3", "status": "online"},
            ],
            "swarm_news": [{"group": "bots.announce", "subject": "Phase 6 live"}],
            "deploy_receipts": [{"host": "britton-desktop", "smoke_ok": True}],
            "lattice_runs": [{"workflow": "kiln-test-loop", "verdict": "PASS"}],
        }
    ).encode("utf-8")
    valid_pulse = validate_fleet_pulse_payload(valid_pulse_bytes)
    assert valid_pulse.passed, f"expected valid fleet pulse to pass, got {valid_pulse.failures}"
    assert valid_pulse.schema == FLEET_PULSE_SCHEMA
    assert valid_pulse.host_count == 2
    assert valid_pulse.active_agent_count == 1

    pulse_probe_ok = evaluate_pulse_probe(
        "http://127.0.0.1:4173/api/cockpit/pulse", 200, valid_pulse_bytes
    )
    assert pulse_probe_ok.passed, f"expected HTTP 200 valid pulse probe to pass, got {pulse_probe_ok.failures}"
    combined_ok = evaluate_gate((good_mobile, good_desktop), pulse=pulse_probe_ok)
    assert combined_ok.passed, f"expected combined viewport+pulse gate to pass, got {combined_ok.failures}"

    # Negative pulse A: malformed JSON must fail closed.
    bad_json_pulse = validate_fleet_pulse_payload(b"{not-valid-json")
    assert not bad_json_pulse.passed, "expected malformed JSON pulse to fail"
    assert any("malformed JSON" in f for f in bad_json_pulse.failures)

    # Negative pulse B: invalid UTF-8 bytes must fail closed.
    bad_utf8_pulse = validate_fleet_pulse_payload(b"\xff\xfe")
    assert not bad_utf8_pulse.passed, "expected invalid UTF-8 pulse to fail"

    # Negative pulse C: non-object top-level JSON must fail closed.
    non_obj_pulse = validate_fleet_pulse_payload(b"[]")
    assert not non_obj_pulse.passed, "expected non-object JSON pulse to fail"

    # Negative pulse D: wrong schema must fail closed.
    wrong_schema_bytes = json.dumps(
        {
            "schema": "kiln.fleet-pulse.v0",
            "active_agents": [],
            "hosts": [{"host": "britton-desktop"}],
            "swarm_news": [],
            "deploy_receipts": [],
            "lattice_runs": [],
        }
    ).encode("utf-8")
    wrong_schema_pulse = validate_fleet_pulse_payload(wrong_schema_bytes)
    assert not wrong_schema_pulse.passed, "expected wrong pulse schema to fail"
    assert any("schema" in f for f in wrong_schema_pulse.failures)

    # Negative pulse E: empty hosts list must fail closed.
    empty_hosts_bytes = json.dumps(
        {
            "schema": FLEET_PULSE_SCHEMA,
            "active_agents": [],
            "hosts": [],
            "swarm_news": [],
            "deploy_receipts": [],
            "lattice_runs": [],
        }
    ).encode("utf-8")
    empty_hosts_pulse = validate_fleet_pulse_payload(empty_hosts_bytes)
    assert not empty_hosts_pulse.passed, "expected empty hosts list to fail"
    assert any("non-empty" in f for f in empty_hosts_pulse.failures)

    # Negative pulse F: missing or non-list required list fields must fail closed.
    bad_fields_bytes = json.dumps(
        {
            "schema": FLEET_PULSE_SCHEMA,
            "active_agents": {},
            "hosts": [{"host": "britton-desktop"}],
            "swarm_news": [],
            "deploy_receipts": "not-a-list",
        }
    ).encode("utf-8")
    bad_fields_pulse = validate_fleet_pulse_payload(bad_fields_bytes)
    assert not bad_fields_pulse.passed, "expected non-list/missing fields to fail"
    assert any("active_agents" in f for f in bad_fields_pulse.failures)
    assert any("deploy_receipts" in f for f in bad_fields_pulse.failures)
    assert any("lattice_runs" in f for f in bad_fields_pulse.failures)

    # Negative pulse G: non-200 HTTP or transport error in pulse probe must fail gate.
    bad_pulse_http = evaluate_pulse_probe(
        "http://127.0.0.1:4173/api/cockpit/pulse", 502, b""
    )
    assert not bad_pulse_http.passed, "expected HTTP 502 pulse probe to fail"
    bad_pulse_gate = evaluate_gate((good_mobile, good_desktop), pulse=bad_pulse_http)
    assert not bad_pulse_gate.passed, "expected gate with failed pulse probe to fail"

    bad_pulse_net = evaluate_pulse_probe(
        "http://127.0.0.1:4173/api/cockpit/pulse",
        0,
        b"",
        transport_error="connection refused",
    )
    assert not bad_pulse_net.passed, "expected transport error pulse probe to fail"

    return combined_ok


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify Kiln Cockpit mobile (390x844), desktop (1440x900), and live fleet-pulse truth invariants."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--self-test",
        action="store_true",
        help="Run offline positive/negative visual & pulse truth gate self-tests without launching Chromium.",
    )
    mode.add_argument(
        "--url",
        help="Cockpit URL to verify (e.g. http://127.0.0.1:4173/).",
    )
    parser.add_argument(
        "--pulse-url",
        default=None,
        help="Optional GET /api/cockpit/pulse URL to validate kiln.fleet-pulse.v1 payload alongside viewport checks.",
    )
    parser.add_argument(
        "--chromium",
        default=None,
        help="Optional explicit path to headless chromium executable.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT_SECS,
        help=f"Per-viewport timeout in seconds (default: {DEFAULT_TIMEOUT_SECS}).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON verdict.",
    )
    args = parser.parse_args(argv)

    if args.self_test:
        result = run_self_test()
    else:
        chromium_bin = discover_chromium(args.chromium)
        http_status = check_http_status(args.url, args.timeout)
        metrics: list[ViewportMetrics] = []
        for name, width, height in VIEWPORTS:
            metrics.append(
                probe_viewport_with_chromium(
                    chromium_bin=chromium_bin,
                    url=args.url,
                    http_status=http_status,
                    name=name,
                    width=width,
                    height=height,
                    timeout_secs=args.timeout,
                )
            )
        pulse_result: PulseValidationResult | None = None
        if args.pulse_url:
            p_status, p_body, p_err = fetch_fleet_pulse(args.pulse_url, args.timeout)
            pulse_result = evaluate_pulse_probe(args.pulse_url, p_status, p_body, p_err)
        result = evaluate_gate(tuple(metrics), pulse=pulse_result)

    if args.json:
        print(json.dumps(result.to_dict(), indent=2))
    else:
        status_label = "PASS" if result.passed else "FAIL"
        print(f"COCKPIT_MOBILE_GATE={status_label}")
        for vp in result.viewports:
            print(
                f"  {vp.name} ({vp.width}x{vp.height}): http={vp.http_status} "
                f"scrollWidth={vp.scroll_width} innerWidth={vp.inner_width} "
                f"marker={vp.marker_present} leaked_localhost={vp.leaked_localhost_url} "
                f"errors={len(vp.uncaught_errors)}"
            )
        if result.pulse is not None:
            print(
                f"  pulse ({result.pulse.url or 'offline'}): passed={result.pulse.passed} "
                f"schema={result.pulse.schema} hosts={result.pulse.host_count} "
                f"active_agents={result.pulse.active_agent_count}"
            )
        for failure in result.failures:
            print(f"  FAIL: {failure}", file=sys.stderr)

    return 0 if result.passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
