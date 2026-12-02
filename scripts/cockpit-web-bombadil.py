#!/usr/bin/env python3
"""Ephemeral local Bombadil property-based test runner for `/cockpit` in `kiln-web-service`.

Starts:
1. A local loopback mock fleet HTTP server serving rich or empty synthetic fleet JSON
   (never touches live port 8095 or any production service).
2. A real `kiln-web-service serve` instance backed by an ephemeral temp config/state dir.
3. A local loopback HTTP-to-HTTPS auth proxy so headless Chromium can load `/cockpit`
   read-only without TLS or Bearer-header friction.
4. `bombadil browser test` with `checks/bombadil/kiln-cockpit-web.spec.ts`.
"""
from __future__ import annotations

import argparse
import http.client
import http.server
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time

REPO_ROOT = Path(__file__).resolve().parents[1]
TLS_DIR = REPO_ROOT / "fixtures" / "http-observation" / "tls"
DEFAULT_SPEC = REPO_ROOT / "checks" / "bombadil" / "kiln-cockpit-web.spec.ts"
DEFAULT_TARGET_DIR = Path(os.environ.get("CARGO_TARGET_DIR") or (REPO_ROOT / "target"))
DEFAULT_WEB_BIN = DEFAULT_TARGET_DIR / "debug" / "kiln-web-service"
DYNAMIC_LOADER_OVERRIDES = frozenset({"LD_LIBRARY_PATH", "LD_PRELOAD", "LD_AUDIT"})


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def rich_fleet_fixtures() -> dict[str, object]:
    """Realistic + layout-stress synthetic fleet payloads covering all cockpit panels."""
    machines = {
        "machines": [
            {
                "machine": "britton-desktop",
                "health": "available",
                "draining": False,
                "pressure": {
                    "cpu_permille": 485,
                    "memory_permille": 712,
                    "gpu_permille": 340,
                    "overloaded": False,
                },
                "drift": {"state": "in_sync"},
                "status": {
                    "conditions": [
                        {"kind": "Ready", "status": "true"},
                        {"kind": "DiskPressure", "status": "ok"},
                        {"kind": "SmokePassed", "status": "true"},
                    ]
                },
            },
            {
                "machine": "aspen3-gpu-worker-long-hostname",
                "health": "degraded",
                "draining": True,
                "pressure": {
                    "cpu_permille": 965,
                    "memory_permille": 920,
                    "gpu_permille": 980,
                    "overloaded": True,
                },
                "pause": {
                    "Paused": {
                        "reason": "maintenance window deploy",
                        "since_ms": 1_700_000_000_000,
                        "drain_deadline_ms": 1_700_000_600_000,
                    }
                },
                "taints": [
                    {"key": "gpu", "value": "rocm", "effect": "NoSchedule"},
                    {"key": "zone", "value": "rack-a", "effect": "PreferNoSchedule"},
                ],
                "drift": {"state": "drifted"},
                "status": {
                    "conditions": [
                        {"kind": "Ready", "status": "true"},
                        {"kind": "SmokePassed", "status": "false"},
                        {"kind": "NetworkReachable", "status": "true"},
                        {"kind": "NixStoreHealthy", "status": "true"},
                        {"kind": "SlurmNodeOnline", "status": "degraded"},
                        {"kind": "ThermalNominal", "status": "warn"},
                    ]
                },
            },
            {
                "machine": "aspen1",
                "health": "available",
                "draining": False,
                "drift": {"state": "degraded"},
            },
        ]
    }
    claims = {
        "claims": [
            {
                "identity": "clm-web-cockpit-1948",
                "scope": {
                    "target": {"repository": "onixresearch/kiln"},
                    "path": {"path": "crates/kiln-web-service/src/cockpit.rs"},
                },
                "holder": {
                    "tool": "antigravity",
                    "host": "britton-desktop",
                    "session": "1f9c6db8",
                },
                "fence": 1948,
                "purpose": "Bombadil property exploration and layout hardening across viewports https://example.invalid/super-long-unbroken-identifier-0123456789abcdef0123456789abcdef0123456789abcdef",
            },
            {
                "identity": "clm-cli-cockpit-1949",
                "scope": {
                    "target": {"repository": "onixresearch/kiln"},
                    "path": {"path": "crates/kiln-cli/src/cockpit.rs"},
                },
                "holder": {
                    "tool": "antigravity",
                    "host": "britton-desktop",
                    "session": "1f9c6db8",
                },
                "fence": 1949,
                "purpose": "TUI cockpit live-data audit",
            },
            {
                "identity": "clm-aspen3-1951",
                "scope": {"target": {"machine": "aspen3"}},
                "holder": {"tool": "claude", "host": "aspen3", "session": "aspen3-verify"},
                "fence": 1951,
                "purpose": "GPU verification suite",
            },
        ]
    }
    scheduling = {
        "pauses": {
            "britton-desktop": "Active",
            "aspen3-gpu-worker-long-hostname": {
                "Paused": {
                    "reason": "maintenance window deploy",
                    "since_ms": 1_700_000_000_000,
                    "drain_deadline_ms": 1_700_000_600_000,
                }
            },
            "aspen1": "Active",
        },
        "taints": {
            "aspen3-gpu-worker-long-hostname": [
                {"key": "gpu", "value": "rocm", "effect": "NoSchedule"},
                {"key": "zone", "value": "rack-a", "effect": "PreferNoSchedule"},
            ]
        },
        "disruption_budgets": [],
    }
    drift = {
        "aspen1": {
            "drift": {"state": "degraded"},
            "status": {
                "conditions": [
                    {"kind": "HeartbeatFresh", "status": "false"},
                ]
            },
        }
    }
    finalizers = {
        "att-2026-12-01-aspen3-kiln-web-service-0042": {
            "phase": {
                "phase": "finalizer_stuck",
                "stuck_key": "worktree_pruned",
                "last_error": "worktree directory locked by lingering build process at /home/brittonr/.local/state/worktrees/onixresearch/kiln/very-long-branch-slug-name",
            },
            "pending": ["worktree_pruned", "claim_released", "herdr_pane_closed"],
        },
        "att-2026-12-01-aspen1-0099": {
            "phase": {"phase": "draining"},
            "pending": ["artifact_flushed"],
        },
    }
    tenant_names = [
        "brittonr/aspen",
        "brittonr/kiln-fleet-sandbox",
        "onixcomputer/onix-core",
        "onixcomputer/onix-modules",
        "onixresearch/bounded-exec",
        "onixresearch/cairn",
        "onixresearch/kiln",
        "onixresearch/lattice",
        "onixresearch/mantle",
        "onixresearch/mneme",
        "onixresearch/noble-lang",
        "onixresearch/valence",
    ]
    fairness = {
        "total_attempt_slots": 4,
        "active_attempts": 2,
        "total_gpu_slots": 0,
        "active_gpu_slots": 0,
        "tenants": [
            {
                "tenant": name,
                "weight": 1,
                "active_attempts": 2 if idx == 1 else 0,
                "max_active_attempts": 4,
                "active_gpu_slots": 0,
                "max_gpu_slots": 1,
                "queued_work": (idx + 1) * 9,
                "dominant_share_pct": 50 if idx == 1 else 0,
            }
            for idx, name in enumerate(tenant_names)
        ],
    }
    work = {
        "ready_unclaimed": 345,
        "total_ranked": 346,
        "total_blocked": 0,
        "ranked": [
            {
                "identity": f"wk-{i:04d}",
                "priority": 50,
                "repository": tenant_names[i % len(tenant_names)],
                "title": f"cairn:live-scale-work-item-{i:03d}-verification",
                "interactive": i % 2 == 0,
                "exhausted": False,
                "attempt_count": 0,
                "dispatch_target": "fleet",
                "deferral_reason": (
                    "work has no exact git base commit" if i % 3 != 0 else None
                ),
            }
            for i in range(346)
        ],
        "blocked": [],
        "truncated": False,
    }
    snapshot = {
        "head_rv": 4207,
        "machines": machines,
        "claims": claims,
        "drift": drift,
        "scheduling": scheduling,
        "finalizers": finalizers,
        "work": work,
    }
    dispatch = {"state": "running"}
    slurm = {
        "configured": True,
        "enabled": True,
        "cluster": "onix-fleet-cluster",
        "default_partition": "batch-compute",
        "active_jobs": 3,
        "max_in_flight": 16,
        "partitions": [
            {
                "name": "batch-compute",
                "state": "UP",
                "nodes_idle": 2,
                "nodes_allocated": 1,
                "nodes_total": 3,
                "cpus_idle": 48,
                "cpus_total": 64,
                "gpus_idle": 1,
                "gpus_total": 2,
            },
            {
                "name": "gpu-rocm-highmem-partition",
                "state": "DRAINING",
                "nodes_idle": 0,
                "nodes_allocated": 2,
                "nodes_total": 2,
                "cpus_idle": 0,
                "cpus_total": 128,
                "gpus_idle": 0,
                "gpus_total": 8,
            },
        ],
        "jobs": [
            {
                "external_ref": "420108",
                "name": "cairn-dag-onixresearch-kiln-cockpit-verification-wave-12",
                "partition": "batch-compute",
                "state": "RUNNING",
                "tenant": "brittonr",
                "elapsed_secs": 3725,
                "time_limit_minutes": 120,
            },
            {
                "external_ref": "420109",
                "name": "noble-lang-gpu-lower-stress-suite",
                "partition": "gpu-rocm-highmem-partition",
                "state": "PENDING",
                "tenant": "brittonr",
                "elapsed_secs": 0,
                "time_limit_minutes": 240,
            },
            {
                "external_ref": "420104",
                "name": "workday-rs-parity-check",
                "partition": "batch-compute",
                "state": "FAILED",
                "tenant": "brittonr",
                "elapsed_secs": 612,
                "time_limit_minutes": 60,
            },
        ],
    }
    projects = {
        "projects": [
            {
                "project": name.split("/", 1)[1],
                "repository": name,
                "mode": "dispatchable" if idx % 5 != 0 else "manual",
            }
            for idx, name in enumerate(
                tenant_names + ["onixresearch/octet", "onixresearch/onix-artifact"]
            )
        ]
    }
    cairn_changes = {
        "changes": [
            {
                "repository": tenant_names[i % len(tenant_names)],
                "change_id": f"cairn-change-wave-{i:03d}",
                "stage": "ready",
                "archived": False,
                "has_proposal": True,
                "has_design": True,
                "task_done": (i % 7),
                "task_total": 10,
                "depends_on": [f"base-dep-{i % 4}"] if i % 3 == 0 else [],
            }
            for i in range(201)
        ]
    }
    merge_train = {
        "schema_version": 1,
        "repository": "onixresearch/kiln",
        "target_branch": "dev",
        "target_base_sha": "a735b14699c0ffee1234567890abcdef",
        "paused": False,
        "active_batch": {
            "batch_id": "mtb-2026-12-01-42",
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "base_sha": "a735b14699c0",
            "is_bisect_probe": True,
            "conflict_iterations": 1,
            "entries": [
                {
                    "pr_number": 99,
                    "author": "alice-automation-bot",
                    "fifo_skips": 0,
                    "touched_paths": [
                        "crates/kiln_web_service/src/implementation_verification_graph_super_long_unbroken_module_name.rs",
                        "crates/kiln-web-service/src/cockpit.rs",
                        "crates/kiln-core/src/fleet/wire_types.rs",
                    ],
                }
            ],
        },
        "bisect": {
            "root_batch_id": "mtb-2026-12-01-41",
            "base_sha": "a735b14699c0",
            "phase": {"kind": "probing_left"},
            "deferred": [],
        },
        "queue": [
            {
                "position": 1,
                "entry": {
                    "pr_number": 101,
                    "author": "bob-engineer",
                    "fifo_skips": 0,
                    "touched_paths": [
                        "crates/kiln-adapter-github/src/protocol_fixtures.rs",
                        "crates/kiln-web-service/tests/http_contract/served_client.rs",
                        "Cargo.lock",
                    ],
                },
            },
            {
                "position": 2,
                "entry": {
                    "pr_number": 102,
                    "author": "carol-verifier",
                    "fifo_skips": 3,
                    "touched_paths": [
                        "crates/kiln-web-service/src/cockpit.rs",
                        "crates/kiln-dashboard/src/render/identity.css",
                    ],
                },
            },
        ],
        "metrics": {
            "enqueued_total": 14,
            "landed_total": 9,
            "batch_ci_runs_total": 6,
            "conflict_aware_reorders_total": 4,
            "mechanical_autofix_total": 2,
            "logic_kickback_total": 1,
            "bisect_ejected_total": 1,
            "interacting_pair_ejected_total": 1,
            "target_drift_invalidations_total": 3,
        },
        "policy": {
            "grouping_mode": "conflict_aware",
            "max_batch_size": 5,
            "max_fifo_skips": 3,
            "allowlist_rules_count": 2,
        },
        "next_batch_preview": {
            "planned_prs": [101, 103],
            "skipped_prs": [
                {
                    "pr_number": 102,
                    "overlapping_paths": [
                        "crates/kiln-web-service/src/cockpit.rs",
                        "crates/kiln-dashboard/src/render/identity.css",
                    ],
                    "overlapping_prs": [101],
                    "fifo_skips": 3,
                    "is_barrier": True,
                }
            ],
            "barrier_pr": 102,
            "wait_remaining_ms": 0,
            "flush_ready": True,
        },
        "recent_events": [
            {
                "kind": "batch_planned",
                "pr_numbers": [99, 101],
                "actor": "kiln-fleet",
                "details": "conflict-aware batch constructed",
            },
            {
                "kind": "logic_conflict_kickback",
                "pr_numbers": [101, 102],
                "actor": "kiln-fleet",
                "details": "overlapping semantic edits detected during speculative merge",
                "conflicts": [
                    {
                        "path": "crates/kiln-web-service/src/implementation_verification_graph.rs",
                        "line": 142,
                    }
                ],
            },
        ],
    }
    return {
        "/v1/snapshot": snapshot,
        "/v1/machines": machines,
        "/v1/claims": claims,
        "/v1/work": work,
        "/v1/fairness": fairness,
        "/v1/dispatch/status": dispatch,
        "/v1/slurm/status": slurm,
        "/v1/projects": projects,
        "/v1/cairn/changes": cairn_changes,
        "/v1/merge-train/status": merge_train,
    }


def empty_fleet_fixtures() -> dict[str, object]:
    """Minimal/unconfigured synthetic fleet payloads."""
    return {
        "/v1/snapshot": {
            "head_rv": 1,
            "machines": {"machines": []},
            "claims": {"claims": []},
            "drift": {},
            "finalizers": {},
        },
        "/v1/machines": {"machines": []},
        "/v1/claims": {"claims": []},
        "/v1/work": {"ready_unclaimed": 0, "total_ranked": 0, "total_blocked": 0, "ranked": [], "blocked": []},
        "/v1/fairness": {"total_attempt_slots": 0, "active_attempts": 0, "total_gpu_slots": 0, "active_gpu_slots": 0, "tenants": []},
        "/v1/dispatch/status": {"state": "paused"},
        "/v1/slurm/status": {"configured": False, "enabled": False},
        "/v1/projects": {"projects": []},
        "/v1/cairn/changes": {"changes": []},
        "/v1/merge-train/status": {
            "repository": "onixresearch/kiln",
            "target_branch": "dev",
            "paused": True,
            "paused_by": "ops",
            "paused_reason": "maintenance",
            "queue": [],
            "metrics": {},
            "policy": {"grouping_mode": "strict_fifo", "max_batch_size": 4, "max_fifo_skips": 2},
            "recent_events": [],
        },
    }


class ThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True


def start_mock_fleet(routes: dict[str, object]) -> tuple[ThreadingHTTPServer, int]:
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            payload = routes.get(path)
            if payload is None:
                body = json.dumps({"error": "not_found", "path": path}).encode()
                self.send_response(404)
            else:
                body = json.dumps(payload).encode()
                self.send_response(200)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format: str, *args: object) -> None:
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = int(server.server_address[1])
    thread = threading.Thread(target=server.serve_forever, name="mock-fleet", daemon=True)
    thread.start()
    return server, port


def start_auth_proxy(
    web_port: int,
    token: str,
    ca_cert: Path,
) -> tuple[ThreadingHTTPServer, int]:
    ssl_ctx = ssl.create_default_context(cafile=str(ca_cert))
    ssl_ctx.verify_flags &= ~ssl.VERIFY_X509_STRICT
    ssl_ctx.check_hostname = False
    ssl_ctx.verify_mode = ssl.CERT_REQUIRED
    upstream_host = f"localhost:{web_port}"

    class ProxyHandler(http.server.BaseHTTPRequestHandler):
        def _forward(self, method: str) -> None:
            if method not in {"GET", "HEAD"}:
                msg = b"read-only bombadil proxy refuses mutating methods\n"
                self.send_response(405)
                self.send_header("Content-Type", "text/plain; charset=utf-8")
                self.send_header("Content-Length", str(len(msg)))
                self.end_headers()
                self.wfile.write(msg)
                return
            conn = http.client.HTTPSConnection(
                "127.0.0.1", web_port, timeout=10, context=ssl_ctx
            )
            try:
                headers = {
                    "Host": upstream_host,
                    "Authorization": f"Bearer {token}",
                    "Accept": self.headers.get("Accept", "*/*"),
                    "Connection": "close",
                }
                conn.request(method, self.path, headers=headers)
                resp = conn.getresponse()
                body = resp.read()
                self.send_response(resp.status)
                for key, val in resp.getheaders():
                    if key.lower() in {"transfer-encoding", "connection", "content-length"}:
                        continue
                    self.send_header(key, val)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if method != "HEAD":
                    self.wfile.write(body)
            except OSError:
                msg = b"upstream starting\n"
                self.send_response(503)
                self.send_header("Content-Type", "text/plain; charset=utf-8")
                self.send_header("Content-Length", str(len(msg)))
                self.end_headers()
                if method != "HEAD":
                    self.wfile.write(msg)
            finally:
                conn.close()

        def do_GET(self) -> None:  # noqa: N802
            self._forward("GET")

        def do_HEAD(self) -> None:  # noqa: N802
            self._forward("HEAD")

        def do_POST(self) -> None:  # noqa: N802
            self._forward("POST")

        def log_message(self, format: str, *args: object) -> None:
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), ProxyHandler)
    port = int(server.server_address[1])
    thread = threading.Thread(target=server.serve_forever, name="cockpit-proxy", daemon=True)
    thread.start()
    return server, port


def init_ephemeral_workspace(
    workdir: Path, web_port: int, fleet_port: int, token: str
) -> tuple[Path, Path]:
    repo_dir = workdir / "repo"
    repo_dir.mkdir()
    git_env = {
        **os.environ,
        "GIT_AUTHOR_NAME": "bombadil",
        "GIT_AUTHOR_EMAIL": "bombadil@example.invalid",
        "GIT_COMMITTER_NAME": "bombadil",
        "GIT_COMMITTER_EMAIL": "bombadil@example.invalid",
    }
    subprocess.run(["git", "init", "-q", "-b", "main", str(repo_dir)], check=True, env=git_env)
    (repo_dir / "source.txt").write_text("bombadil fixture\n")
    subprocess.run(["git", "-C", str(repo_dir), "add", "source.txt"], check=True, env=git_env)
    subprocess.run(
        ["git", "-C", str(repo_dir), "commit", "-q", "-m", "fixture"], check=True, env=git_env
    )

    cert_path = workdir / "cert.pem"
    key_path = workdir / "key.pem"
    shutil.copyfile(TLS_DIR / "cert.pem", cert_path)
    shutil.copyfile(TLS_DIR / "key.pem", key_path)
    key_path.chmod(0o400)

    op_token = workdir / "operator.token"
    wk_token = workdir / "worker.token"
    op_token.write_text(token)
    wk_token.write_text("b" * 64)
    op_token.chmod(0o400)
    wk_token.chmod(0o400)

    state_dir = workdir / "state"
    state_dir.mkdir(mode=0o700)
    state_dir.chmod(0o700)

    profile = {
        "schema": "kiln.web-service.v1",
        "service_id": "cockpit-bombadil",
        "listen_address": f"127.0.0.1:{web_port}",
        "origin": f"https://localhost:{web_port}",
        "tls": {
            "certificate_path": str(cert_path),
            "private_key_path": str(key_path),
            "min_version": "TLS1.3",
        },
        "operator_token_file": str(op_token),
        "worker_token_file": str(wk_token),
        "state_directory": str(state_dir),
        "projects": [
            {
                "id": "fixture",
                "label": "Fixture",
                "repository_path": str(repo_dir),
                "reference": "refs/heads/main",
                "source_limits": {
                    "max_entries": 32,
                    "max_path_bytes": 1024,
                    "max_file_bytes": 4096,
                    "max_total_bytes": 16384,
                },
                "workflow": {
                    "socket_path": str(workdir / "lattice.sock"),
                    "allowed_user_ids": [os.geteuid()],
                    "transport_limits": {
                        "maximum_frame_bytes": 1_048_576,
                        "maximum_log_bytes": 65_536,
                        "maximum_connections": 4,
                        "read_deadline_milliseconds": 1000,
                        "write_deadline_milliseconds": 1000,
                    },
                    "adapter_limits": {
                        "maximum_request_bytes": 1_048_576,
                        "maximum_response_bytes": 1_048_576,
                    },
                    "policy_id": "reviewed-policy",
                    "provider_profile_id": "reviewed-lattice",
                    "platform": "linux-x86_64",
                    "nodes": [
                        {
                            "id": "job",
                            "kind": "test",
                            "effect_class": "test",
                            "adapter_kind": "local",
                            "operation_identity": "a" * 64,
                        }
                    ],
                    "edges": [],
                    "controls": {"cancel": True, "pause": False, "resume": False},
                    "bounds": {
                        "max_nodes": 8,
                        "max_edges": 16,
                        "max_log_references": 32,
                        "max_log_read_bytes": 4096,
                        "max_total_log_bytes": 65_536,
                    },
                },
            }
        ],
        "bounds": {
            "max_request_bytes": 16_384,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 8_192,
            "max_connections": 32,
            "timeout_seconds": 5,
            "poll_interval_ms": 50,
            "max_projects": 4,
            "max_runs": 8,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 128,
            "max_events_per_run": 8,
            "max_state_bytes": 1_048_576,
        },
    }
    fleet = {
        "schema": "kiln.web-fleet.v1",
        "address": f"127.0.0.1:{fleet_port}",
        "timeout_ms": 2000,
        "max_response_bytes": 1_048_576,
    }
    profile_path = workdir / "service.json"
    fleet_path = workdir / "fleet.json"
    profile_path.write_text(json.dumps(profile, indent=2) + "\n")
    fleet_path.write_text(json.dumps(fleet, indent=2) + "\n")
    return profile_path, fleet_path


def wait_for_cockpit(
    proxy_port: int, web_proc: subprocess.Popen, timeout: float = 15.0
) -> None:
    deadline = time.monotonic() + timeout
    last_err: str | None = None
    while time.monotonic() < deadline:
        if web_proc.poll() is not None:
            raise RuntimeError(
                f"kiln-web-service exited early with code {web_proc.returncode}"
            )
        conn = http.client.HTTPConnection("127.0.0.1", proxy_port, timeout=2)
        try:
            conn.request("GET", "/cockpit")
            resp = conn.getresponse()
            body = resp.read()
            if resp.status == 200 and b"Kiln Factory Steering Cockpit" in body:
                return
            last_err = f"HTTP {resp.status}: {body[:200]!r}"
        except OSError as exc:
            last_err = str(exc)
        finally:
            conn.close()
        time.sleep(0.15)
    raise RuntimeError(f"Timed out waiting for ephemeral /cockpit: {last_err}")


def summarize_trace(trace_path: Path) -> dict[str, object]:
    steps = 0
    violations: list[dict[str, object]] = []
    viewports: set[str] = set()
    urls: set[str] = set()
    if trace_path.exists():
        for line in trace_path.read_text(errors="replace").splitlines():
            if not line.strip():
                continue
            try:
                entry = json.loads(line)
            except json.JSONDecodeError:
                continue
            steps += 1
            if isinstance(entry, dict):
                state = entry.get("state")
                state_url = state.get("url") if isinstance(state, dict) else entry.get("url")
                if state_url:
                    urls.add(str(state_url))
                if entry.get("violations"):
                    violations.append(
                        {
                            "step": steps,
                            "url": state_url,
                            "violations": entry.get("violations"),
                        }
                    )
                for snap in entry.get("snapshots") or []:
                    val = snap.get("value") if isinstance(snap, dict) else None
                    if isinstance(val, dict) and "width" in val and "height" in val:
                        viewports.add(f"{val['width']}x{val['height']}")
    return {
        "steps": steps,
        "distinct_urls": len(urls),
        "viewports_seen": sorted(viewports),
        "violation_count": len(violations),
        "first_violation": violations[0] if violations else None,
    }


def stop_process(proc: subprocess.Popen | None) -> None:
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait(timeout=5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bombadil", default="bombadil")
    parser.add_argument("--web-bin", type=Path, default=DEFAULT_WEB_BIN)
    parser.add_argument("--browser", default=os.environ.get("CHROME", "chromium"))
    parser.add_argument("--spec", type=Path, default=DEFAULT_SPEC)
    parser.add_argument("--scenario", choices=["rich", "empty"], default="rich")
    parser.add_argument("--time-limit", type=int, default=30)
    parser.add_argument("--width", type=int, default=900)
    parser.add_argument("--height", type=int, default=800)
    parser.add_argument("--output-path", type=Path, required=True)
    parser.add_argument("--no-exit-on-violation", action="store_true")
    args = parser.parse_args()

    bombadil_bin = shutil.which(args.bombadil) or (
        args.bombadil if Path(args.bombadil).is_file() else None
    )
    if not bombadil_bin:
        print(f"bombadil binary not found: {args.bombadil}", file=sys.stderr)
        return 2
    browser_bin = shutil.which(args.browser) or (
        args.browser if Path(args.browser).is_file() else None
    )
    if not browser_bin:
        print(f"browser binary not found: {args.browser}", file=sys.stderr)
        return 2
    if not args.web_bin.is_file():
        print(f"kiln-web-service binary not found: {args.web_bin}", file=sys.stderr)
        return 2

    out = args.output_path.absolute()
    out.mkdir(parents=True, exist_ok=True)
    trace_dir = out / "trace"

    fixtures = rich_fleet_fixtures() if args.scenario == "rich" else empty_fleet_fixtures()
    fleet_server, fleet_port = start_mock_fleet(fixtures)
    web_port = free_port()
    token = "a" * 64
    workdir = Path(tempfile.mkdtemp(prefix="kiln-cockpit-bombadil-"))
    web_proc: subprocess.Popen | None = None
    proxy_server: ThreadingHTTPServer | None = None

    try:
        profile_path, fleet_path = init_ephemeral_workspace(workdir, web_port, fleet_port, token)
        web_log = (out / "kiln-web-service.log").open("wb")
        web_proc = subprocess.Popen(
            [
                str(args.web_bin),
                "serve",
                "--profile",
                str(profile_path),
                "--fleet",
                str(fleet_path),
            ],
            stdout=web_log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        proxy_server, proxy_port = start_auth_proxy(web_port, token, TLS_DIR / "ca-cert.pem")
        wait_for_cockpit(proxy_port, web_proc)

        env = {
            k: v
            for k, v in os.environ.items()
            if k.lower() not in {"http_proxy", "https_proxy", "all_proxy", "no_proxy"}
            and k not in DYNAMIC_LOADER_OVERRIDES
        }
        env["CHROME"] = browser_bin

        cmd = [
            bombadil_bin,
            "browser",
            "test",
            "--headless",
            "--width",
            str(args.width),
            "--height",
            str(args.height),
            "--time-limit",
            f"{args.time_limit}s",
            "--output-path",
            str(trace_dir),
            "--output-path-overwrite",
        ]
        if not args.no_exit_on_violation:
            cmd.append("--exit-on-violation")
        cmd.extend([f"http://127.0.0.1:{proxy_port}/cockpit", str(args.spec.absolute())])

        with (out / "bombadil.log").open("wb") as log_file:
            result = subprocess.run(
                cmd,
                stdout=log_file,
                stderr=subprocess.STDOUT,
                env=env,
                timeout=args.time_limit + 90,
            ).returncode

        summary = summarize_trace(trace_dir / "trace.jsonl")
        report = {
            "scenario": args.scenario,
            "exit_code": result,
            "outcome": "pass" if result == 0 else "violation" if result == 2 else "error",
            "time_limit_seconds": args.time_limit,
            "initial_viewport": f"{args.width}x{args.height}",
            **summary,
        }
        (out / "summary.json").write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps(report, indent=2))
        return result
    finally:
        if proxy_server is not None:
            proxy_server.shutdown()
            proxy_server.server_close()
        stop_process(web_proc)
        fleet_server.shutdown()
        fleet_server.server_close()
        shutil.rmtree(workdir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
