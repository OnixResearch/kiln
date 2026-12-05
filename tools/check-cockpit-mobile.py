#!/usr/bin/env python3
"""Zero-dependency Cockpit Mobile & Desktop visual gate verifier.

Modes:
  --self-test   Runs offline pure-logic & contract tests (no browser/network needed).
  --url <URL>   Checks HTTP 200 and drives headless Chromium at mobile (390x844)
                and desktop (1440x900) viewports via DevTools Protocol (CDP),
                asserting zero horizontal overflow, presence of
                "MANTLE EXECUTOR TELEMETRY", and zero uncaught page/JS errors.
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


@dataclass(frozen=True)
class GateEvaluation:
    passed: bool
    failures: tuple[str, ...]
    viewports: tuple[ViewportMetrics, ...]

    def to_dict(self) -> dict[str, Any]:
        return {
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
                    "uncaught_errors": list(v.uncaught_errors),
                }
                for v in self.viewports
            ],
        }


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
    if metrics.uncaught_errors:
        failures.append(
            f"{metrics.name}: {len(metrics.uncaught_errors)} uncaught error(s): "
            f"{'; '.join(metrics.uncaught_errors)}"
        )
    return failures


def evaluate_gate(viewports: tuple[ViewportMetrics, ...]) -> GateEvaluation:
    """Pure functional evaluator across all required viewports."""
    failures: list[str] = []
    seen = {v.name for v in viewports}
    for req_name, _, _ in VIEWPORTS:
        if req_name not in seen:
            failures.append(f"missing required viewport evaluation: {req_name}")
    for v in viewports:
        failures.extend(evaluate_viewport(v))
    return GateEvaluation(
        passed=len(failures) == 0,
        failures=tuple(failures),
        viewports=viewports,
    )


def check_http_status(url: str, timeout_secs: float) -> int:
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout_secs) as resp:
            return int(resp.status)
    except urllib.error.HTTPError as err:
        return int(err.code)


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
                "  return {"
                "    scrollWidth: document.documentElement ? document.documentElement.scrollWidth : 0,"
                "    innerWidth: window.innerWidth || 0,"
                f"    markerPresent: bodyText.includes({json.dumps(REQUIRED_MARKER)})"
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
    """Offline positive & negative contract tests for the Cockpit mobile visual gate."""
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
    )
    http_eval = evaluate_gate((bad_http, good_desktop))
    assert not http_eval.passed, "expected HTTP 503 to fail"

    # Negative 5: missing required desktop viewport must FAIL.
    partial_eval = evaluate_gate((good_mobile,))
    assert not partial_eval.passed, "expected partial viewport set to fail"

    return ok_eval


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify Kiln Cockpit mobile (390x844) & desktop (1440x900) layout invariants."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--self-test",
        action="store_true",
        help="Run offline positive/negative visual gate self-tests without launching Chromium.",
    )
    mode.add_argument(
        "--url",
        help="Cockpit URL to verify (e.g. http://127.0.0.1:4173/).",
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
        result = evaluate_gate(tuple(metrics))

    if args.json:
        print(json.dumps(result.to_dict(), indent=2))
    else:
        status_label = "PASS" if result.passed else "FAIL"
        print(f"COCKPIT_MOBILE_GATE={status_label}")
        for vp in result.viewports:
            print(
                f"  {vp.name} ({vp.width}x{vp.height}): http={vp.http_status} "
                f"scrollWidth={vp.scroll_width} innerWidth={vp.inner_width} "
                f"marker={vp.marker_present} errors={len(vp.uncaught_errors)}"
            )
        for failure in result.failures:
            print(f"  FAIL: {failure}", file=sys.stderr)

    return 0 if result.passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
