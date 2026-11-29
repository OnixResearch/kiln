#!/usr/bin/env python3
"""
Kiln Factory Workbench Prototype Server (read-only proxy to kiln.blr.dev).

Serves the abstract Helix x Emacs x Lattice graphical workbench prototype
and proxies read-only GET /api/* requests to an upstream Kiln instance
(default: https://kiln.blr.dev) so the browser runs against real live data
without CORS issues or risking accidental production mutations.
"""

from __future__ import annotations

import argparse
import http.server
import json
import os
import socketserver
import ssl
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO_ROOT = ROOT.parent.parent
ALLOWED_STATIC = {
    "/": (ROOT / "index.html", "text/html; charset=utf-8"),
    "/index.html": (ROOT / "index.html", "text/html; charset=utf-8"),
    "/app.css": (ROOT / "app.css", "text/css; charset=utf-8"),
    "/app.js": (ROOT / "app.js", "application/javascript; charset=utf-8"),
    "/manifest.webmanifest": (ROOT / "manifest.webmanifest", "application/manifest+json; charset=utf-8"),
    "/identity.css": (REPO_ROOT / "crates/kiln-dashboard/src/render/identity.css", "text/css; charset=utf-8"),
    "/favicon.svg": (REPO_ROOT / "crates/kiln-web-service/src/favicon.svg", "image/svg+xml"),
}


class ThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


CANONICAL_REPOS = ("kiln", "lattice", "animus", "aspen", "cairn", "campaign", "choregraph")
ORG_ROOT = REPO_ROOT.parent


def scan_repo_cairns(repo_name: str, limit: int = 12) -> list[dict]:
    """Read-only scan of native .cairn/changes/* lifecycle packages in one repo."""
    changes_dir = ORG_ROOT / repo_name / ".cairn" / "changes"
    if not changes_dir.is_dir():
        return []
    result = []
    entries = sorted(
        (e for e in changes_dir.iterdir() if e.is_dir() and not e.name.startswith(".")),
        key=lambda e: e.stat().st_mtime,
        reverse=True,
    )
    for entry in entries[:limit]:
        proposal_path = entry / "proposal.md"
        design_path = entry / "design.md"
        tasks_path = entry / "tasks.md"
        meta_path = entry / "metadata.json"

        has_proposal = proposal_path.is_file()
        has_design = design_path.is_file()
        has_tasks = tasks_path.is_file()

        profile = "spec-driven"
        if meta_path.is_file():
            try:
                meta = json.loads(meta_path.read_text(encoding="utf-8"))
                profile = meta.get("workflow_profile", {}).get("id") or profile
            except Exception:
                pass

        summary = ""
        if has_proposal:
            for line in proposal_path.read_text(encoding="utf-8", errors="replace").splitlines():
                stripped = line.strip()
                if stripped and not stripped.startswith("#"):
                    summary = stripped[:150]
                    break

        open_tasks = 0
        done_tasks = 0
        if has_tasks:
            for line in tasks_path.read_text(encoding="utf-8", errors="replace").splitlines():
                s = line.strip()
                if s.startswith("- [ ]"):
                    open_tasks += 1
                elif s.startswith("- [x]") or s.startswith("- [X]"):
                    done_tasks += 1

        gates_ok = has_proposal and has_design and has_tasks
        result.append({
            "id": f"{repo_name}/{entry.name}",
            "repo": repo_name,
            "repository": f"OnixResearch/{repo_name}",
            "slug": entry.name,
            "workflow_profile": profile,
            "summary": summary or f"Native Cairn package OnixResearch/{repo_name}/.cairn/changes/{entry.name}",
            "gates": {
                "proposal": has_proposal,
                "design": has_design,
                "tasks": has_tasks,
                "valid": gates_ok,
            },
            "open_tasks": open_tasks,
            "done_tasks": done_tasks,
            "total_tasks": open_tasks + done_tasks,
        })
    return result


def scan_local_cairns() -> list[dict]:
    """Read-only multi-repo scan across canonical OnixResearch repositories."""
    items = []
    for repo_name in CANONICAL_REPOS:
        items.extend(scan_repo_cairns(repo_name, limit=8 if repo_name != "kiln" else 12))
    return items


def read_local_cairn_files(repo_name: str, slug: str) -> dict | None:
    """Strictly bounded read-only fetch of proposal.md, design.md, and tasks.md."""
    if repo_name not in CANONICAL_REPOS:
        return None
    if not slug or "/" in slug or "\\" in slug or slug.startswith(".") or ".." in slug:
        return None
    changes_root = (ORG_ROOT / repo_name / ".cairn" / "changes").resolve()
    base = (changes_root / slug).resolve()
    if changes_root not in base.parents or not base.is_dir():
        return None
    out = {"repo": repo_name, "slug": slug, "proposal": "", "design": "", "tasks": ""}
    for key, fname in (("proposal", "proposal.md"), ("design", "design.md"), ("tasks", "tasks.md")):
        fp = base / fname
        if fp.is_file():
            out[key] = fp.read_text(encoding="utf-8", errors="replace")[:32768]
    return out


def make_handler(upstream: str):
    upstream = upstream.rstrip("/")

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, fmt: str, *args) -> None:
            return  # keep background daemon quiet

        def _send_bytes(self, status: int, content_type: str, body: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            path_only = self.path.split("?", 1)[0]

            if path_only == "/healthz":
                payload = json.dumps({"ok": True, "upstream": upstream}).encode("utf-8")
                self._send_bytes(200, "application/json; charset=utf-8", payload)
                return

            if path_only == "/api/local/cairns":
                payload = json.dumps({"cairns": scan_local_cairns()}).encode("utf-8")
                self._send_bytes(200, "application/json; charset=utf-8", payload)
                return

            if path_only.startswith("/api/local/cairns/"):
                rest = path_only[len("/api/local/cairns/"):]
                parts = rest.split("/")
                if len(parts) == 1:
                    repo_name, slug = "kiln", parts[0]
                elif len(parts) == 2:
                    repo_name, slug = parts[0], parts[1]
                else:
                    self._send_bytes(404, "application/json; charset=utf-8", b'{"error":"cairn_not_found"}')
                    return
                doc = read_local_cairn_files(repo_name, slug)
                if doc is None:
                    self._send_bytes(404, "application/json; charset=utf-8", b'{"error":"cairn_not_found"}')
                else:
                    self._send_bytes(200, "application/json; charset=utf-8", json.dumps(doc).encode("utf-8"))
                return

            if path_only in ALLOWED_STATIC:
                filepath, ctype = ALLOWED_STATIC[path_only]
                data = filepath.read_bytes()
                self._send_bytes(200, ctype, data)
                return

            if path_only.startswith("/api/"):
                self._proxy_get(self.path)
                return

            self._send_bytes(404, "application/json; charset=utf-8", b'{"error":"not_found"}')

        def do_POST(self) -> None:
            # Strictly read-only proxy: mutations stay dry-run in the prototype UI.
            payload = json.dumps({
                "dry_run": True,
                "message": "Workbench prototype proxy is strictly read-only; no live mutation was dispatched.",
            }).encode("utf-8")
            self._send_bytes(405, "application/json; charset=utf-8", payload)

        def _proxy_get(self, target_path: str) -> None:
            url = f"{upstream}{target_path}"
            req = urllib.request.Request(
                url,
                method="GET",
                headers={
                    "Accept": "application/json",
                    "User-Agent": "kiln-workbench-prototype/0.1",
                },
            )
            ctx = ssl.create_default_context()
            try:
                with urllib.request.urlopen(req, timeout=8, context=ctx) as resp:
                    body = resp.read()
                    ctype = resp.headers.get("Content-Type", "application/json; charset=utf-8")
                    self._send_bytes(resp.status, ctype, body)
            except urllib.error.HTTPError as err:
                body = err.read() or json.dumps({"error": str(err)}).encode("utf-8")
                ctype = err.headers.get("Content-Type", "application/json; charset=utf-8")
                self._send_bytes(err.code, ctype, body)
            except Exception as exc:
                payload = json.dumps({
                    "error": "upstream_unreachable",
                    "detail": str(exc),
                    "upstream": upstream,
                }).encode("utf-8")
                self._send_bytes(502, "application/json; charset=utf-8", payload)

    return Handler


def main() -> None:
    parser = argparse.ArgumentParser(description="Kiln Factory Workbench Prototype Server")
    parser.add_argument("--host", default=os.environ.get("WORKBENCH_HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("WORKBENCH_PORT", "9448")))
    parser.add_argument("--upstream", default=os.environ.get("KILN_UPSTREAM", "https://kiln.blr.dev"))
    args = parser.parse_args()

    server = ThreadingHTTPServer((args.host, args.port), make_handler(args.upstream))
    print(f"Kiln Workbench Prototype listening on http://{args.host}:{args.port} -> {args.upstream}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
