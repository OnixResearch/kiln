// Kiln Factory Steering Cockpit — v3
// Mobile: Executive Steering Cockpit (Now · Graph · Activity)
// Desktop: Malleable Spatial Workbench (Workstreams + Live Lattice DAG + Contextual Sheets)
// Wired strictly read-only to live kiln.blr.dev APIs.

const NICKEL_BASE = `# lattice.author-source.v1 — non-publishing draft
{
  schema = "lattice.workflow-graph.v1",
  workflow = "kiln-ui-core-delivery",
  controls = { cancel = true, pause = false, resume = false },
  nodes = {
    fetch_source    = { kind = 'build,  effect = 'Build,  adapter = "local",  depends_on = [] },
    compile_core    = { kind = 'build,  effect = 'Build,  adapter = "local",  depends_on = ["fetch_source"] },
    test_no_std     = { kind = 'test,   effect = 'Test,   adapter = "local",  depends_on = ["compile_core"] },
    agent_synth     = { kind = 'agent,  effect = 'Agent,  profile = "animus_implementation", max_rounds = 4, depends_on = ["compile_core"] },
    policy_audit    = { kind = 'custom, effect = 'HTTP,   adapter = "remote", depends_on = ["agent_synth"] },
    semantic_review = { kind = 'review, effect = 'Custom, adapter = "local",  depends_on = ["agent_synth"] },
    publish_gate    = { kind = 'test,   effect = 'Test,   adapter = "local",  depends_on = ["test_no_std", "policy_audit"] },
  },
}`;

function buildLabRuns() {
  const now = Date.now();
  return [
    {
      id: "lab-lattice-multi-01",
      project_id: "kiln-ui-core",
      title: "Helix/Emacs Factory UI Core",
      goal: "Land pure no_std + alloc state machine, 4-tier safety ladder, and WASM lens bindings",
      ordinal: 6190,
      outcome: "Running",
      phase: "active",
      source_revision: "8af75aeab999c4e0",
      canonical_tree: "b3:9c12f48a7701e56f",
      duration_ms: 18420,
      created_at_ms: now - 19000,
      fence: 1126,
      isLab: true,
      controls: { cancel: true, pause: false, resume: false },
      execution: { provider_namespace: "lattice", native_id: "b3:7f91e3a0441c8b2d9055e11c0a372f4a" },
      log_bounds: { maximum_chunk_bytes: 65536, maximum_chunks: 256 },
      narrative: [
        { tone: "ok", who: "Build", text: "Compiled pure no_std + alloc crate kiln-ui-core (0 warnings, 0 unsafe)" },
        { tone: "ok", who: "Tests", text: "8/8 positive & negative safety invariants passed" },
        { tone: "running", who: "Animus (round 2/4)", text: "Synthesizing Meteorite lens bindings · 2 direct child agents active (42k/120k tok)" },
        { tone: "danger", who: "Blocked at policy_audit", text: "Choregraph refused ambient HTTP credentials (AuthorityUnavailable)" },
      ],
      diffSummary: "+3 files · 0 unsafe · 4-tier safety ladder & Unknown rerun guard",
      diffHunks: [
        {
          file: "crates/kiln-ui-core/src/safety.rs",
          summary: "Block blind reruns on Unknown executions",
          lines: [
            { kind: "ctx", text: "pub fn check_run_verb(outcome: RunOutcome, verb: Verb) -> Result<(), MutationBlockReason> {" },
            { kind: "add", text: "+   if outcome == RunOutcome::Unknown && matches!(verb, Verb::Rerun) {" },
            { kind: "add", text: "+       return Err(MutationBlockReason::UnknownRunRequiresReconcile);" },
            { kind: "add", text: "+   }" },
            { kind: "ctx", text: "    Ok(())" },
          ],
        },
        {
          file: "crates/kiln-ui-core/src/layout.rs",
          summary: "Borrow BufferUri cleanly during BSP split",
          lines: [
            { kind: "del", text: "-   fn split_pane_inner(&mut self, target: PaneId, axis: Axis, new_id: PaneId, new_buffer: BufferUri) -> bool {" },
            { kind: "add", text: "+   fn split_pane_inner(&mut self, target: PaneId, axis: Axis, new_id: PaneId, new_buffer: &BufferUri) -> bool {" },
          ],
        },
      ],
      steerSuggestions: [
        "Grant 15m HTTP profile & resume",
        "Make policy_audit optional in draft",
        "Focus agent on WASM lens bridge",
        "Fork verification onto aspen3",
      ],
      nodes: [
        {
          id: "fetch_source", short: "fetch", kind: "build", effect: "Build", adapter: "local", state: "Completed", duration_ms: 1420, col: 0,
          authority: { status: "Granted", grants: ["source.read:onixresearch/kiln@8af75aea"], profile: "local-operator-2026-11-28", machine: "britton-desktop" },
          logs: { cursor: "0..1420", truncated: false, gap: false, text: "[00:00.12] lattice.source_context provider=git rev=8af75aeab999\n[00:01.42] verified canonical tree b3:9c12f48a7701e56f (exit 0)" },
        },
        {
          id: "compile_core", short: "compile", kind: "build", effect: "Build", adapter: "local", state: "Completed", duration_ms: 4820, col: 1,
          authority: { status: "Granted", grants: ["build.cargo:kiln-ui-core", "fs.read:/nix/store"], profile: "local-operator-2026-11-28", machine: "britton-desktop" },
          logs: { cursor: "0..4820", truncated: false, gap: false, text: "[00:01.60] cargo check --locked -p kiln-ui-core --no-default-features\n[00:06.42] Finished dev profile in 4.82s (0 warnings, exit 0)" },
        },
        {
          id: "test_no_std", short: "no_std", kind: "test", effect: "Test", adapter: "local", state: "Completed", duration_ms: 2180, col: 2,
          authority: { status: "Granted", grants: ["test.cargo:kiln-ui-core"], profile: "local-operator-2026-11-28", machine: "britton-desktop" },
          logs: { cursor: "0..2180", truncated: false, gap: false, text: "[00:06.55] running 8 tests\n[00:06.57] test result: ok. 8 passed; 0 failed (shell_success exit 0)" },
        },
        {
          id: "agent_synth", short: "agent 2/4", kind: "agent", effect: "Agent", adapter: "remote", state: "Running", duration_ms: 9980, col: 2,
          round: "2 / 4", budget: "42k / 120k tok",
          authority: { status: "Granted", grants: ["agent.animus:bound-leaf", "budget.tokens<=120000", "rounds<=4"], profile: "animus_implementation", machine: "aspen3-kiln" },
          evidence: {
            response_model: "qwen3.8-27b-instruct",
            admitted_deployment: "aspen3-local-pool-a",
            admitted_replica: "replica-02",
            incarnation: "inc-9921c4",
            coverage: "partial (1 unattributed broker retry)",
            children: [
              { id: "child-01", role: "wasm-binding-check", status: "Completed", tokens: "14.2k", fence: 1126 },
              { id: "child-02", role: "dag-layout-verifier", status: "Running", tokens: "27.8k", fence: 1126 },
            ],
          },
          logs: {
            cursor: "1204..65536", truncated: true, gap: true,
            text: "[00:09.10] animus round 2/4 started (budget 42k/120k tok)\n[00:11.40] spawned direct child dag-layout-verifier (sealed req b3:7f91e3a0)\n[00:14.92] checking lens bindings against console-port-inventory.json...\n[00:18.10] streaming live output...",
          },
        },
        {
          id: "policy_audit", short: "policy", kind: "custom", effect: "HTTP", adapter: "remote", state: "Failed", error_code: "AuthorityUnavailable", duration_ms: 410, col: 3,
          authority: { status: "AuthorityUnavailable", grants: ["MISSING http.post:https://policy.internal/v1/verify (finite-lived operator profile required)"], profile: "none-admitted", machine: "aspen3-kiln" },
          logs: { cursor: "0..410", truncated: false, gap: false, text: "[00:15.01] choregraph preflight checking effect=HTTP\n[00:15.42] ERROR: effect dispatch failed: AuthorityUnavailable\n[00:15.42] Failed closed before credential resolution or transport (exit 1)" },
        },
        {
          id: "semantic_review", short: "review", kind: "review", effect: "Custom", adapter: "local", observationOnly: true, state: "Completed", duration_ms: 3120, col: 3,
          authority: { status: "Granted (Observation-Only)", grants: ["review.observe:read-only"], profile: "local-operator-2026-11-28", machine: "britton-desktop" },
          logs: { cursor: "0..3120", truncated: false, gap: false, text: "[00:12.10] observation-only review complete: 0 clippy lints, 0 unsafe\n[00:15.22] NON-CLAIM: review node grants no merge/acceptance authority" },
        },
        {
          id: "publish_gate", short: "publish", kind: "test", effect: "Test", adapter: "local", state: "Skipped", duration_ms: 0, col: 4,
          authority: { status: "Skipped (Upstream Failed)", grants: ["test.gate:exact-revision"], profile: "local-operator-2026-11-28", machine: "britton-desktop" },
          logs: { cursor: "empty", truncated: false, gap: false, text: "Skipped dependent effect under lattice.workflow_interchange.shell_success semantics. No receipt emitted." },
        },
      ],
      edges: [
        { from: "fetch_source", to: "compile_core" },
        { from: "compile_core", to: "test_no_std" },
        { from: "compile_core", to: "agent_synth" },
        { from: "agent_synth", to: "policy_audit" },
        { from: "agent_synth", to: "semantic_review" },
        { from: "test_no_std", to: "publish_gate" },
        { from: "policy_audit", to: "publish_gate" },
      ],
    },
    {
      id: "lab-lattice-unknown-02",
      project_id: "kiln-fleet-sandbox",
      title: "Ambiguous Sandbox Dispatch",
      goal: "Reconcile disconnected transport write without blind redispatch",
      ordinal: 6189,
      outcome: "Unknown",
      phase: "ambiguous",
      source_revision: "40ce85d716530028",
      canonical_tree: "b3:8e41d09c3b12aa77",
      duration_ms: 0,
      created_at_ms: now - 145000,
      attempt_id: "bef74ee6e049",
      fence: 1,
      sealed_digest: "b3:8e41d09c3b12aa77e0490bb9e6d6de24ff651aca",
      isLab: true,
      controls: { cancel: false, pause: false, resume: false },
      execution: { provider_namespace: "lattice", native_id: "b3:pending-recovery-unknown" },
      log_bounds: { maximum_chunk_bytes: 65536, maximum_chunks: 256 },
      narrative: [
        { tone: "danger", who: "Transport Disconnected", text: "Dispatch write completed without a valid Lattice acceptance response" },
        { tone: "ok", who: "Safety Guard", text: "Blind rerun blocked; retained byte-sealed digest b3:8e41d09c… for RecoverDispatch" },
      ],
      nodes: [
        {
          id: "dispatch_write", short: "dispatch", kind: "agent", effect: "Agent", adapter: "remote", state: "Unknown", duration_ms: 0, col: 0,
          authority: { status: "Sealed Intent Retained", grants: ["recover_dispatch:b3:8e41d09c3b12aa77"], profile: "web-dispatch-recovery.ncl", machine: "aspen3-kiln" },
          logs: { cursor: "unavailable", truncated: false, gap: true, text: "Disconnected after dispatch write.\nBlind rerun is FORBIDDEN.\nInvoke RecoverDispatch with byte-sealed digest b3:8e41d09c3b12aa77e0490bb9e6d6de24ff651aca." },
        },
      ],
      edges: [],
    },
  ];
}

function buildInitialTriage() {
  return [
    {
      id: "triage-auth-01",
      kind: "authority",
      badge: "Authority Grant",
      badgeCls: "pill-warn",
      title: "Grant 15m scoped HTTP profile for policy_audit?",
      context: "kiln-ui-core passed build & 8/8 no_std tests, then stopped fail-closed at policy_audit because no ambient HTTP credential exists.",
      proofTitle: "Required Choregraph grant tuple",
      proofBody: "http.post -> https://policy.internal/v1/verify (TTL 15m, single execution b3:7f91e3a0)",
      admitLabel: "Grant 15m & Resume",
      holdLabel: "Hold",
      runId: "lab-lattice-multi-01",
      nodeId: "policy_audit",
    },
    {
      id: "triage-recover-02",
      kind: "unknown",
      badge: "Unknown · RecoverDispatch",
      badgeCls: "pill-unknown",
      title: "Reconcile disconnected dispatch on kiln-fleet-sandbox?",
      context: "Transport dropped after sending the request. Kiln blocked blind rerun — swipe right to query RecoverDispatch with the exact byte-sealed digest.",
      proofTitle: "Byte-sealed transport intent (never redispatches)",
      proofBody: "digest b3:8e41d09c3b12aa77… · attempt bef74ee6e049 · fence 1",
      admitLabel: "Run RecoverDispatch",
      holdLabel: "Keep Held",
      runId: "lab-lattice-unknown-02",
      nodeId: "dispatch_write",
    },
  ];
}

// ─── State ───
const state = {
  theme: "system",           // "system" | "light" | "dark" (matches identity.css)
  mobileTab: "now",          // "now" | "graph" | "activity"
  desktopLayout: "cockpit",  // "cockpit" | "studio" | "activity"
  slideDir: "",
  labEnabled: true,
  simulateStale: false,
  lastSyncedMs: Date.now(),
  query: "",
  searchOpen: false,

  // Live upstream data
  live: { runs: [], claims: [], attempts: [], machines: [], decisions: [], cairns: [] },

  // Launched Cairn waves (dry-run live workstreams + DAGs created in this session)
  launchedWaves: [],
  draftCairns: [],

  // Interactive cockpit state
  triageQueue: buildInitialTriage(),
  triageHistory: [],
  userSteers: new Map(),     // runId -> [{ text, at }]
  diffOpen: new Set(),       // runId
  plumbingOpen: new Set(),   // claimId
  activeRunId: "lab-lattice-multi-01",
  activeNodeId: "agent_synth",
  multiSelect: false,
  selected: new Map(),
  dockConfirm: null,

  // Cairn Wave Launcher Sheet state
  launchOpen: false,
  launchRepoFilter: "kiln",          // "all" | "kiln" | "lattice" | "animus" | ...
  launchOrder: [],                   // ordered array of selected Cairn IDs ("repo/slug")
  launchTopology: "parallel",        // "parallel" | "stacked"
  launchProfile: "omp",              // "omp" | "agy" | "animus"
  launchConcurrency: 2,              // 1 | 2 | 4
  cairnEdits: new Map(),             // id -> { proposal, design, tasks, harnessOverride, modified }
  editingCairn: null,                // { id, repo, slug, tab: "proposal"|"design"|"tasks", loading }

  // SDLC Stage 5 (Review & Land), Stage 6 (Environments & Deploy), Stage 3 (Live herdr Session)
  reviewSheet: null,                 // { runId }
  reviewTargetMoved: false,
  reviewEgglogMode: "verified",      // "verified" | "conflict" | "refactor_eq"
  reviewLanded: new Set(),           // runId
  reviewComments: new Map(),         // runId -> [{ file, text, at }]
  reviewAppliedSuggestions: new Set(),
  sessionSheet: null,                // { id, title, harness, machine, lines, interrupted }
  environments: [
    {
      id: "britton-desktop",
      label: "britton-desktop · kiln.blr.dev",
      liveRev: "40ce85d7",
      prevRev: "70011750",
      pendingRev: "8af75aea",
      smoke: "pass",
      unitsOk: "5/5 Kiln units active",
      degradedNote: "2 unrelated host units restarting (celld-site, qwen38-p150x2)",
      deploying: false,
      archivedCairns: [],
    },
    {
      id: "aspen3",
      label: "aspen3 · fleet worker",
      liveRev: "40ce85d7",
      prevRev: "70011750",
      pendingRev: null,
      smoke: "pass",
      unitsOk: "herdr online · 2 omp slots",
      degradedNote: null,
      deploying: false,
      archivedCairns: [],
    },
  ],

  // Sheets
  detailSheet: null,         // { type: "node"|"compare", runId, nodeId, subtab }
  controlsOpen: false,
  runsPickerOpen: false,
  cmdOpen: false,
  cmdQuery: "",
  tier3: null,
  nickelDraft: NICKEL_BASE,
};

const scrollMemory = new Map();
let suppressClickUntil = 0;

// ─── Utilities ───
const isPhone = () => window.matchMedia("(max-width: 860px)").matches;
const isStale = () => state.simulateStale || (Date.now() - state.lastSyncedMs) > 30_000;
function haptic(ms = 8) { try { navigator.vibrate?.(ms); } catch {} }

function esc(v) {
  return String(v ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function shortHex(v, n = 12) {
  if (!v) return "—";
  const s = String(v);
  return s.length > n ? `${s.slice(0, n)}…` : s;
}

function relTime(ms) {
  if (!ms) return "—";
  const diff = Math.round((ms - Date.now()) / 1000);
  const abs = Math.abs(diff);
  const t = abs < 60 ? `${abs}s` : abs < 3600 ? `${Math.round(abs / 60)}m` : `${(abs / 3600).toFixed(1)}h`;
  return diff >= 0 ? `${t} left` : `${t} ago`;
}

function toast(title, detail, kind = "ok") {
  const stack = document.getElementById("toast-stack");
  const el = document.createElement("div");
  el.className = `toast ${kind}`;
  el.innerHTML = `<div style="font-weight:680">${esc(title)}</div><div class="muted" style="font-size:11.5px;margin-top:2px">${esc(detail)}</div>`;
  stack.prepend(el);
  setTimeout(() => el.remove(), 4600);
}

// ─── Normalized Domain Accessors ───
function allRuns() {
  const liveRuns = (state.live.runs || []).map((r) => ({
    ...r,
    title: r.project_id,
    goal: `Exact-revision CI gate (${shortHex(r.source_revision, 8)})`,
    isLab: false,
    narrative: [
      { tone: r.outcome === "Success" ? "ok" : "danger", who: "Lattice Gate", text: `Outcome ${r.outcome} in ${r.duration_ms ? `${(r.duration_ms / 1000).toFixed(2)}s` : "—"}` },
    ],
    nodes: (r.nodes || []).map((n, i) => ({
      id: n.id || `node-${i}`,
      short: n.id || `n${i}`,
      kind: n.kind || "test",
      effect: n.kind === "build" ? "Build" : n.kind === "test" ? "Test" : "Custom",
      adapter: "local",
      state: n.state || r.outcome || "Completed",
      duration_ms: n.duration_ms ?? r.duration_ms ?? 0,
      col: i,
      authority: { status: "Admitted (Live Kiln Run)", grants: [`execution:lattice`, `project:${r.project_id}`], profile: "kiln-web-service", machine: "britton-desktop" },
      logs: { cursor: "0..65536", truncated: false, gap: false, text: `Live Kiln Run #${r.ordinal} (${r.project_id})\nExecution: ${r.execution?.native_id || "—"}\nRevision: ${r.source_revision || "—"}\nOutcome: ${r.outcome}` },
    })),
    edges: r.edges || [],
  }));
  const base = state.labEnabled ? [...buildLabRuns(), ...liveRuns] : liveRuns;
  return [...state.launchedWaves, ...base];
}

function computeCairnStatsFromEdit(base, edit) {
  if (!edit) return base;
  const hasP = edit.proposal.trim().length > 0;
  const hasD = edit.design.trim().length > 0;
  const hasT = edit.tasks.trim().length > 0;
  let open = 0;
  let done = 0;
  for (const line of edit.tasks.split("\n")) {
    const s = line.trim();
    if (s.startsWith("- [ ]")) open++;
    else if (s.startsWith("- [x]") || s.startsWith("- [X]")) done++;
  }
  const firstBody = edit.proposal.split("\n").map((l) => l.trim()).find((l) => l && !l.startsWith("#")) || base.summary;
  return {
    ...base,
    summary: firstBody.slice(0, 160),
    gates: { proposal: hasP, design: hasD, tasks: hasT, valid: hasP && hasD && hasT },
    open_tasks: open,
    done_tasks: done,
    total_tasks: open + done,
    harnessOverride: edit.harnessOverride || "",
    edited: Boolean(edit.modified),
  };
}

function allCairns() {
  return [...state.draftCairns, ...(state.live.cairns || [])].map((c) => {
    const id = c.id || `${c.repo || "kiln"}/${c.slug}`;
    return computeCairnStatsFromEdit({ ...c, id, repo: c.repo || "kiln" }, state.cairnEdits.get(id));
  });
}

function activeOrBlockedRuns() {
  return allRuns().filter((r) => r.phase !== "terminal" || r.outcome === "Running" || r.outcome === "Unknown");
}

function passedArchiveRuns() {
  return allRuns().filter((r) => r.phase === "terminal" && r.outcome !== "Running" && r.outcome !== "Unknown");
}

function currentRun() {
  const runs = allRuns();
  return runs.find((r) => r.id === state.activeRunId) || activeOrBlockedRuns()[0] || runs[0] || null;
}

function triageItems() {
  const liveDecisions = (state.live.decisions || []).map((d, i) => ({
    id: d.id || `live-dec-${i}`,
    kind: "decision",
    badge: "Decision",
    badgeCls: "pill-warn",
    title: d.question || d.title || "Operator Decision",
    context: d.context || "Awaiting your decision to continue.",
    proofTitle: "Live fleet decision",
    proofBody: `attempt ${d.attempt || "—"} · fence ${d.fence ?? "—"}`,
    admitLabel: d.options?.[0] || "Approve",
    holdLabel: "Hold",
  }));
  const lab = state.labEnabled ? state.triageQueue : [];
  return [...liveDecisions, ...lab];
}

function matchesFilter(text) {
  const q = state.query.trim().toLowerCase();
  if (!q) return true;
  return q.split(/\s+/).every((tok) => text.toLowerCase().includes(tok));
}

// ─── Live Sync ───
async function getJson(path) {
  try {
    const r = await fetch(path, { headers: { Accept: "application/json" } });
    return r.ok ? await r.json() : null;
  } catch {
    return null;
  }
}

async function syncLive() {
  const [runs, claims, attempts, machines, decisions, localCairns] = await Promise.all([
    getJson("/api/runs"),
    getJson("/api/fleet/claims"),
    getJson("/api/fleet/attempts"),
    getJson("/api/fleet/machines"),
    getJson("/api/fleet/decisions"),
    getJson("/api/local/cairns"),
  ]);
  state.live = {
    runs: runs?.runs || [],
    claims: claims?.claims || [],
    attempts: attempts?.attempts || [],
    machines: machines?.machines || [],
    decisions: decisions?.decisions || [],
    cairns: localCairns?.cairns || [],
  };
  // Pre-select up to 2 valid open kiln Cairns in order if user hasn't picked yet
  if (state.launchOrder.length === 0 && state.live.cairns.length) {
    const kilnOnly = state.live.cairns.filter((c) => (c.repo || "kiln") === "kiln");
    const ready = kilnOnly.filter((c) => c.gates?.valid && c.open_tasks > 0).slice(0, 2);
    const seed = ready.length ? ready : kilnOnly.filter((c) => c.gates?.valid).slice(0, 2);
    state.launchOrder = seed.map((c) => c.id || `${c.repo || "kiln"}/${c.slug}`);
  }
  state.lastSyncedMs = Date.now();
  state.simulateStale = false;
  if (!allRuns().some((r) => r.id === state.activeRunId)) {
    const first = activeOrBlockedRuns()[0] || allRuns()[0];
    if (first) { state.activeRunId = first.id; state.activeNodeId = first.nodes[0]?.id || null; }
  }
  renderAll();
}

// ─── Triage Deck Actions ───
function resolveTriage(id, action) {
  if (isStale()) {
    toast("Blocked Fail-Closed", "Snapshot is stale (>30s). Re-sync to admit or steer.", "blocked");
    return;
  }
  const idx = state.triageQueue.findIndex((t) => t.id === id);
  if (idx === -1) return;
  const [item] = state.triageQueue.splice(idx, 1);
  state.triageHistory.push({ item, action });
  haptic(action === "admit" ? 14 : 8);

  if (action === "admit") {
    if (item.runId) {
      const list = state.userSteers.get(item.runId) || [];
      list.push({ text: `${item.admitLabel} (dry-run admitted)`, at: "just now" });
      state.userSteers.set(item.runId, list);
    }
    toast(item.admitLabel, `Dry-run receipt recorded for "${item.title}".`, "ok");
  } else {
    toast("Held", `Deferred "${item.title}" — tap Undo anytime.`, "unknown");
  }
  renderAll();
}

function undoTriage() {
  const last = state.triageHistory.pop();
  if (!last) return;
  state.triageQueue.unshift(last.item);
  haptic(8);
  renderAll();
}

// ─── Selection Engine (Helix Object -> Verb) ───
function toggleSelect(item, additive = true) {
  if (!additive) {
    const sameOnly = state.selected.size === 1 && state.selected.has(item.key);
    state.selected.clear();
    if (!sameOnly) state.selected.set(item.key, item);
  } else if (state.selected.has(item.key)) {
    state.selected.delete(item.key);
  } else {
    state.selected.set(item.key, item);
  }
  state.dockConfirm = null;
  renderAll();
}

function clearSelection() {
  state.selected.clear();
  state.multiSelect = false;
  state.dockConfirm = null;
  renderAll();
}

// ─── Render: NOW (Executive Steering Cockpit) ───
function renderNowPane() {
  const queue = triageItems();
  const activeRuns = activeOrBlockedRuns().filter((r) => matchesFilter(`${r.title} ${r.project_id} ${r.goal} ${r.outcome}`));
  const claimsCount = (state.live.claims || []).length;
  const passedCount = passedArchiveRuns().length;

  const pulseSummary = queue.length
    ? `${queue.length} waiting on you · ${activeRuns.length} active flow${activeRuns.length === 1 ? "" : "s"} · ${claimsCount} agent${claimsCount === 1 ? "" : "s"} on deck`
    : `All clear · ${activeRuns.length} active flow${activeRuns.length === 1 ? "" : "s"} · ${passedCount} passed`;

  // 1-Thumb Swipeable Triage Deck
  let triageHtml = "";
  if (queue.length > 0) {
    const front = queue[0];
    triageHtml = `
      <div class="section-label">
        <span>Needs You · ${queue.length} in deck</span>
        <span class="mono">← Hold · Admit →</span>
      </div>
      <div class="triage-deck-wrap">
        ${queue.length > 1 ? `<div class="triage-back-card"></div>` : ""}
        <article class="triage-card kind-${front.kind}" id="triage-front-card" data-triage-id="${esc(front.id)}">
          <span class="swipe-stamp admit" id="stamp-admit">ADMIT</span>
          <span class="swipe-stamp hold" id="stamp-hold">HOLD</span>
          <div class="triage-top">
            <span class="pill ${front.badgeCls}">${esc(front.badge)}</span>
            <span class="muted mono" style="font-size:11.5px">1 of ${queue.length}</span>
          </div>
          <h3 class="triage-title">${esc(front.title)}</h3>
          <p class="triage-context">${esc(front.context)}</p>
          <div class="triage-proof">
            <div class="kv-item-k">${esc(front.proofTitle)}</div>
            <div class="mono" style="margin-top:3px;font-size:11.5px">${esc(front.proofBody)}</div>
          </div>
          <div class="triage-actions">
            <button class="btn-md btn-ghost" data-triage-hold="${esc(front.id)}" ${isStale() ? "disabled" : ""}>${esc(front.holdLabel)}</button>
            <button class="btn-md btn-primary" data-triage-admit="${esc(front.id)}" ${isStale() ? "disabled" : ""}>${esc(front.admitLabel)}</button>
          </div>
          ${front.runId ? `
            <div style="display:flex;gap:8px;justify-content:center">
              <button class="btn-sm btn-ghost" data-inspect-node="${esc(front.runId)}::${esc(front.nodeId)}" data-inspect-sub="authority">Inspect Cause</button>
              <button class="btn-sm btn-ghost" data-jump-graph="${esc(front.runId)}">View in Graph</button>
            </div>
          ` : ""}
        </article>
      </div>
    `;
  } else {
    triageHtml = `
      <div class="triage-all-clear">
        <div>
          <div style="font-weight:700;color:var(--ok)">All clear · 0 blockers</div>
          <div class="muted" style="font-size:12px">No decisions, authority grants, or unknown dispatches waiting.</div>
        </div>
        ${state.triageHistory.length ? `<button class="btn-sm btn-ghost" id="btn-undo-triage">Undo</button>` : ""}
      </div>
    `;
  }

  // Unified Workstream Cards (Goal + Inline Lattice Pipeline + Narrative + Semantic Diff + Quick Steer)
  const workstreamsHtml = activeRuns.map((run) => {
    const isDiffOpen = state.diffOpen.has(run.id);
    const steers = state.userSteers.get(run.id) || [];
    const pillCls = run.outcome === "Running" ? "pill-running" : run.outcome === "Unknown" ? "pill-unknown" : "pill-danger";

    const pipeHtml = run.nodes.map((n, idx) => {
      const st = n.state.toLowerCase();
      const icon = st === "completed" ? "✓" : st === "running" ? "◉" : st === "failed" ? "✕" : st === "unknown" ? "?" : "○";
      return `
        <button class="pipe-chip ${st} ${n.observationOnly ? "obs" : ""}" data-inspect-node="${esc(run.id)}::${esc(n.id)}">
          <span>${icon}</span><span>${esc(n.short || n.id)}</span>
        </button>
        ${idx < run.nodes.length - 1 ? `<span class="pipe-arrow">→</span>` : ""}
      `;
    }).join("");

    const narrativeHtml = [
      ...(run.narrative || []),
      ...steers.map((s) => ({ tone: "steer", who: `You (${s.at})`, text: s.text })),
    ].map((step) => `<li class="${step.tone}"><strong>${esc(step.who)}:</strong> ${esc(step.text)}</li>`).join("");

    const diffHtml = run.diffSummary ? `
      <div class="diff-box">
        <button class="diff-toggle" data-toggle-diff="${esc(run.id)}">
          <div>
            <div class="kv-item-k">Semantic Diff</div>
            <div class="diff-summary-text">${esc(run.diffSummary)}</div>
          </div>
          <span class="muted">${isDiffOpen ? "Hide" : "Review"}</span>
        </button>
        ${isDiffOpen ? `
          <div class="diff-hunks">
            ${(run.diffHunks || []).map((h) => `
              <div class="hunk-card">
                <div class="hunk-head">
                  <span class="mono" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(h.file)}</span>
                  <button class="btn-sm btn-ghost" data-steer-prefill="${esc(run.id)}" data-steer-text="Regarding ${esc(h.file)}: ">Steer Hunk</button>
                </div>
                <pre class="hunk-code mono">${h.lines.map((l) => `<div class="hunk-line hunk-${l.kind}">${esc(l.text)}</div>`).join("")}</pre>
              </div>
            `).join("")}
          </div>
        ` : ""}
      </div>
    ` : "";

    const steerHtml = run.outcome === "Unknown" ? `
      <div class="steer-zone">
        <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
          <span class="muted" style="font-size:12px">Blind rerun is blocked on Unknown dispatches.</span>
          <button class="btn-sm btn-primary" data-recover-run="${esc(run.id)}" ${isStale() ? "disabled" : ""}>RecoverDispatch</button>
        </div>
      </div>
    ` : `
      <div class="steer-zone">
        ${run.steerSuggestions ? `
          <div class="steer-chips">
            ${run.steerSuggestions.map((s) => `<button class="steer-chip" data-quick-steer="${esc(run.id)}" data-steer-msg="${esc(s)}" ${isStale() ? "disabled" : ""}>${esc(s)}</button>`).join("")}
          </div>
        ` : ""}
        <form class="steer-form" data-steer-form="${esc(run.id)}">
          <input class="steer-input" name="msg" type="text" placeholder="Steer ${esc(run.project_id)} directly…" ${isStale() ? "disabled" : ""}>
          <button class="btn-sm btn-primary" type="submit" ${isStale() ? "disabled" : ""}>Steer</button>
        </form>
      </div>
    `;

    return `
      <section class="ws-card">
        <div class="ws-head">
          <div style="min-width:0">
            <h3 class="ws-title">${esc(run.title)}</h3>
            <div class="ws-goal">${esc(run.goal)}</div>
          </div>
          <span class="pill ${pillCls}">${esc(state.reviewLanded.has(run.id) ? "Landed" : run.outcome)}</span>
        </div>

        <div style="display:flex;gap:6px;flex-wrap:wrap">
          <button class="btn-sm btn-primary" data-open-review="${esc(run.id)}">Review &amp; Land</button>
          <button class="btn-sm btn-ghost" data-open-session="${esc(run.id)}">Live Session</button>
          <button class="btn-sm btn-ghost" data-jump-graph="${esc(run.id)}">DAG</button>
        </div>

        <div class="ws-pipeline" aria-label="Lattice workflow stages">
          ${pipeHtml}
        </div>

        <ul class="narrative">${narrativeHtml}</ul>
        ${diffHtml}
        ${steerHtml}
      </section>
    `;
  }).join("");

  return `
    <div class="pane-scroll" data-scroll-key="now">
      <div class="content-pad">
        <div class="pulse-header">
          <div>
            <h1 class="pulse-title">Now</h1>
            <div class="pulse-sub">${esc(pulseSummary)}</div>
          </div>
          <div style="display:flex;gap:6px;flex-shrink:0">
            <button class="btn-sm btn-primary" style="white-space:nowrap" data-open-launch="1" ${isStale() ? "disabled" : ""}>+ Launch Cairns</button>
            ${passedCount ? `<button class="btn-sm btn-ghost" style="white-space:nowrap" data-go-tab="activity">${passedCount} →</button>` : ""}
          </div>
        </div>

        ${triageHtml}

        <div class="section-label">
          <span>Active Workstreams · ${activeRuns.length}</span>
          <button class="btn-sm btn-ghost" data-go-tab="graph">Open Graph</button>
        </div>
        ${workstreamsHtml || `<div class="ws-card"><div class="muted">No active or blocked workstreams right now. ${passedCount} green runs archived in Activity.</div></div>`}
      </div>
    </div>
  `;
}

// ─── Render: GRAPH (Spatial Live Lattice Flow) ───
function renderGraphPane() {
  const run = currentRun();
  if (!run) return `<div class="pane-scroll"><div class="content-pad"><div class="ws-card">No Lattice graphs observed.</div></div></div>`;

  const stages = new Map();
  run.nodes.forEach((n, idx) => {
    const c = n.col ?? idx;
    if (!stages.has(c)) stages.set(c, []);
    stages.get(c).push(n);
  });
  const stageKeys = Array.from(stages.keys()).sort((a, b) => a - b);

  // Causal cone when node(s) selected
  const selNodeIds = new Set(
    Array.from(state.selected.values())
      .filter((i) => i.kind === "node" && i.runId === run.id)
      .map((i) => i.nodeId),
  );
  const cone = new Set(selNodeIds);
  if (selNodeIds.size > 0) {
    let changed = true;
    while (changed) {
      changed = false;
      for (const e of run.edges || []) {
        if (cone.has(e.to) && !cone.has(e.from)) { cone.add(e.from); changed = true; }
        if (cone.has(e.from) && !cone.has(e.to)) { cone.add(e.to); changed = true; }
      }
    }
  }

  const stCls = run.outcome === "Success" ? "pill-ok" : run.outcome === "Running" ? "pill-running" : run.outcome === "Unknown" ? "pill-unknown" : "pill-danger";

  const stagesHtml = stageKeys.map((sk) => {
    const cards = stages.get(sk).map((n) => {
      const key = `node:${run.id}:${n.id}`;
      const isSel = state.selected.has(key);
      const dimmed = selNodeIds.size > 0 && !cone.has(n.id);
      const st = n.state.toLowerCase();
      const bCls = st === "completed" ? "pill-ok" : st === "running" ? "pill-running" : st === "failed" ? "pill-danger" : st === "unknown" ? "pill-unknown" : "";
      return `
        <div class="node-card st-${st} ${n.observationOnly ? "obs" : ""} ${isSel ? "selected" : ""} ${dimmed ? "dimmed" : ""}" data-graph-node="${esc(n.id)}" data-graph-run="${esc(run.id)}">
          <div class="node-head">
            <span class="node-name">${esc(n.id)}</span>
            <span class="pill ${bCls}">${esc(n.state)}</span>
          </div>
          <div class="node-meta">
            <span class="mono">${esc(n.kind)} · ${esc(n.effect)}</span>
            ${n.duration_ms ? `<span class="mono">· ${(n.duration_ms / 1000).toFixed(2)}s</span>` : ""}
          </div>
          ${n.round ? `<div class="node-meta"><span class="pill pill-running">round ${esc(n.round)}</span><span class="mono">${esc(n.budget)}</span></div>` : ""}
          ${n.error_code ? `<div class="node-meta"><span class="pill pill-danger">${esc(n.error_code)}</span></div>` : ""}
          ${n.observationOnly ? `<div class="node-meta"><span class="pill">observation-only</span></div>` : ""}
        </div>
      `;
    }).join("");
    return `<div class="vdag-stage">${cards}</div>`;
  }).join("");

  return `
    <div class="graph-surface">
      <div class="graph-toolbar">
        <button class="run-switch-btn" data-open-runs="1">
          <div style="min-width:0">
            <div style="font-weight:680;font-size:13.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(run.title)}</div>
            <div class="muted" style="font-size:11.5px">Lattice DAG · ${run.nodes.length} node${run.nodes.length === 1 ? "" : "s"} · tap to switch</div>
          </div>
          <div style="display:flex;align-items:center;gap:6px;flex-shrink:0">
            <span class="pill ${stCls}">${esc(run.outcome)}</span>
            <span class="dim">▾</span>
          </div>
        </button>
        <button class="btn-sm ${state.multiSelect ? "btn-primary" : "btn-ghost"}" data-toggle-multi="1">
          ${state.multiSelect ? "Done" : "Multi-Select"}
        </button>
      </div>

      <div class="pane-scroll" data-scroll-key="graph">
        <div class="vdag-wrap" data-vdag-wrap="${esc(run.id)}">
          <svg class="vdag-edges" data-vdag-edges="${esc(run.id)}"></svg>
          ${stagesHtml}
          <div class="dim" style="text-align:center;font-size:11.5px">
            Tap any node to inspect Logs, Authority &amp; Nickel · Long-press to multi-select
          </div>
        </div>
      </div>
    </div>
  `;
}

function drawGraphEdges() {
  document.querySelectorAll("[data-vdag-wrap]").forEach((wrap) => {
    const runId = wrap.dataset.vdagWrap;
    const svg = wrap.querySelector("[data-vdag-edges]");
    const run = allRuns().find((r) => r.id === runId);
    if (!svg || !run) return;

    const wr = wrap.getBoundingClientRect();
    const rects = new Map();
    wrap.querySelectorAll("[data-graph-node]").forEach((el) => {
      const r = el.getBoundingClientRect();
      rects.set(el.dataset.graphNode, {
        cx: r.left - wr.left + r.width / 2,
        top: r.top - wr.top,
        bottom: r.bottom - wr.top,
      });
    });

    const selNodeIds = new Set(
      Array.from(state.selected.values())
        .filter((i) => i.kind === "node" && i.runId === run.id)
        .map((i) => i.nodeId),
    );
    const cone = new Set(selNodeIds);
    if (selNodeIds.size > 0) {
      let changed = true;
      while (changed) {
        changed = false;
        for (const e of run.edges || []) {
          if (cone.has(e.to) && !cone.has(e.from)) { cone.add(e.from); changed = true; }
          if (cone.has(e.from) && !cone.has(e.to)) { cone.add(e.to); changed = true; }
        }
      }
    }

    const html = (run.edges || []).map((e) => {
      const a = rects.get(e.from);
      const b = rects.get(e.to);
      if (!a || !b) return "";
      const midY = a.bottom + (b.top - a.bottom) * 0.5;
      const target = run.nodes.find((n) => n.id === e.to);
      const st = (target?.state || "").toLowerCase();
      const hi = selNodeIds.size > 0 && cone.has(e.from) && cone.has(e.to);
      const dim = selNodeIds.size > 0 && !hi;
      const cls = ["vdag-edge", st === "running" ? "running" : "", st === "failed" ? "failed" : "", st === "unknown" ? "unknown" : "", hi ? "hi" : "", dim ? "dimmed" : ""].filter(Boolean).join(" ");
      const dotColor = st === "running" ? "var(--info)" : st === "failed" ? "var(--danger)" : hi ? "var(--foreground)" : "var(--border-emphasis)";
      return `
        <path class="${cls}" d="M ${a.cx.toFixed(1)} ${a.bottom.toFixed(1)} C ${a.cx.toFixed(1)} ${midY.toFixed(1)}, ${b.cx.toFixed(1)} ${midY.toFixed(1)}, ${b.cx.toFixed(1)} ${b.top.toFixed(1)}" />
        <circle cx="${b.cx.toFixed(1)}" cy="${(b.top - 1).toFixed(1)}" r="2.8" fill="${dotColor}" opacity="${dim ? "0.2" : "1"}" />
      `;
    }).join("");

    const sw = Math.max(1, Math.round(wr.width));
    const sh = Math.max(1, Math.round(wr.height));
    svg.style.width = `${sw}px`;
    svg.style.height = `${sh}px`;
    svg.setAttribute("width", String(sw));
    svg.setAttribute("height", String(sh));
    svg.setAttribute("viewBox", `0 0 ${sw} ${sh}`);
    svg.innerHTML = html;
  });
}

// ─── Render: ACTIVITY (Quiet Fleet + Collapsed Green Archive) ───
function renderActivityPane() {
  const claims = (state.live.claims || []).filter((c) => {
    const scope = c.scope?.target?.repository || c.scope?.target?.machine || "";
    return matchesFilter(`${scope} ${c.purpose} ${c.holder?.host} ${c.holder?.tool}`);
  });
  const machines = state.live.machines || [];
  const passed = passedArchiveRuns();

  const machinesHtml = machines.map((m) => {
    const ok = m.health === "available";
    const slots = m.inventory?.agents?.map((a) => `${a.slots} ${a.kind}`).join(", ") || "offline";
    const p = m.pressure;
    const pTxt = p
      ? `CPU ${Math.round(p.cpu_permille / 10)}% · RAM ${Math.round(p.memory_permille / 10)}%${p.gpu_permille != null ? ` · GPU ${Math.round(p.gpu_permille / 10)}%` : ""}`
      : "";
    const dotCls = p?.overloaded ? "dot-danger" : ok ? "dot-ok" : "dot-warn";
    return `
      <div class="machine-pill">
        <span class="dot ${dotCls}"></span>
        <strong>${esc(m.machine)}</strong>
        <span class="muted">${esc(slots)}</span>
        ${pTxt ? `<span class="pill ${p.overloaded ? "pill-danger" : ""}">${esc(pTxt)}</span>` : ""}
      </div>
    `;
  }).join("");

  const claimsHtml = claims.map((c) => {
    const scope = c.scope?.target?.repository || c.scope?.target?.machine || "workspace";
    const path = c.scope?.path === "whole" ? "" : `/${c.scope?.path?.path || ""}`;
    const total = Math.max(1, (c.expires_ms || 0) - (c.granted_ms || 0));
    const left = Math.max(0, (c.expires_ms || 0) - Date.now());
    const pct = Math.min(100, Math.max(4, Math.round((left / total) * 100)));
    const barCls = pct < 20 ? "danger" : pct < 45 ? "warn" : "";
    const tool = c.holder?.tool || "agent";
    const host = c.holder?.host || "host";
    const key = `claim:${c.identity}`;
    const isSel = state.selected.has(key);
    const open = state.plumbingOpen.has(c.identity);
    const payload = esc(JSON.stringify({ key, kind: "claim", id: c.identity, label: scope, state: c.state, fence: c.fence }));

    return `
      <div class="agent-row ${isSel ? "selected" : ""}" data-claim-card='${payload}'>
        <div class="agent-row-main" data-toggle-plumbing="${esc(c.identity)}">
          <span class="dot ${barCls ? `dot-${barCls}` : "dot-ok"}"></span>
          <div class="agent-body">
            <div class="agent-line1">
              <span class="agent-scope">${esc(scope)}<span class="muted">${esc(path)}</span></span>
              <span class="muted" style="font-size:11.5px;flex-shrink:0">${relTime(c.expires_ms)}</span>
            </div>
            <div class="agent-line2">${esc(tool)} on ${esc(host)} · ${esc(c.purpose || "active lease")}</div>
            <div class="lease-bar"><div class="lease-bar-fill ${barCls}" style="width:${pct}%"></div></div>
          </div>
        </div>
        ${open ? `
          <div class="agent-plumbing">
            <div class="kv-stack">
              <div><div class="kv-item-k">Monotonic Fence &amp; Session</div><div class="kv-item-v mono">fence ${c.fence} · ${esc(c.holder?.session || "—")}</div></div>
              <div><div class="kv-item-k">Claim Identity</div><div class="kv-item-v mono">${esc(c.identity)}</div></div>
            </div>
            <div style="display:flex;gap:6px;flex-wrap:wrap">
              <button class="btn-sm btn-ghost" data-select-claim='${payload}'>${isSel ? "Unselect" : "Select for Lease Actions"}</button>
              <button class="btn-sm btn-ghost" data-open-claim-session="${esc(c.identity)}">Live Session</button>
            </div>
          </div>
        ` : ""}
      </div>
    `;
  }).join("");

  const envsHtml = state.environments.map((env) => {
    const hasPending = Boolean(env.pendingRev && env.pendingRev !== env.liveRev);
    const smokePill = env.deploying
      ? `<span class="pill pill-running">Deploying…</span>`
      : env.smoke === "pass"
        ? `<span class="pill pill-ok">Smoke Pass</span>`
        : `<span class="pill pill-danger">Smoke Failed</span>`;
    return `
      <div class="env-card">
        <div class="env-head">
          <div>
            <strong>${esc(env.label)}</strong>
            <div class="muted" style="font-size:12px;margin-top:2px">${esc(env.unitsOk)}</div>
          </div>
          ${smokePill}
        </div>
        <div class="env-revs">
          <div>
            <div class="kv-item-k">Live Revision</div>
            <div class="mono" style="font-weight:700;margin-top:2px">${esc(env.liveRev)}</div>
          </div>
          <div>
            <div class="kv-item-k">${hasPending ? "Ready to Promote" : "Previous (Rollback)"}</div>
            <div class="mono" style="font-weight:700;margin-top:2px">${esc(hasPending ? env.pendingRev : env.prevRev)}</div>
          </div>
        </div>
        ${env.degradedNote ? `
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
            <span class="muted" style="font-size:11.5px">${esc(env.degradedNote)}</span>
            <button class="btn-sm btn-ghost" data-spawn-fix="${esc(env.id)}">Spawn Fix Cairn</button>
          </div>
        ` : ""}
        <div class="env-actions">
          ${hasPending ? `<button class="btn-sm btn-primary" data-deploy-env="${esc(env.id)}" ${isStale() || env.deploying ? "disabled" : ""}>Deploy ${esc(env.pendingRev)}</button>` : ""}
          <button class="btn-sm btn-danger" data-rollback-env="${esc(env.id)}" ${isStale() || env.deploying ? "disabled" : ""}>Rollback (${esc(env.prevRev)})</button>
          ${!hasPending && !env.archivedCairns.includes(env.liveRev) ? `<button class="btn-sm btn-ghost" data-converge-env="${esc(env.id)}">Archive Landed Cairn</button>` : ""}
        </div>
      </div>
    `;
  }).join("");

  return `
    <div class="pane-scroll" data-scroll-key="activity">
      <div class="content-pad">
        <div class="pulse-header">
          <div>
            <h1 class="pulse-title">Activity</h1>
            <div class="pulse-sub">Deployments · Quiet fleet · Archive</div>
          </div>
        </div>

        <div class="section-label">
          <span>Environments &amp; Deploy · ${state.environments.length}</span>
          <span class="mono">Promote · Smoke · Rollback</span>
        </div>
        <div class="list-group">${envsHtml}</div>

        <div class="section-label"><span>Machines · ${machines.length}</span></div>
        <div class="machine-strip">${machinesHtml || `<span class="muted">No machines reporting</span>`}</div>

        <div class="section-label">
          <span>Active Agents · ${claims.length}</span>
          <span class="dim">Long-press to multi-select</span>
        </div>
        <div class="list-group">
          ${claimsHtml || `<div class="ws-card"><div class="muted">No active claims on kiln.blr.dev right now.</div></div>`}
        </div>

        <details class="archive-disclosure">
          <summary>
            <span><span class="dot dot-ok" style="margin-right:8px"></span>${passed.length} Historical Lattice Runs</span>
            <span class="muted" style="font-size:12px">Show archive ▾</span>
          </summary>
          <div class="archive-list">
            ${passed.slice(0, 15).map((r) => `
              <div class="archive-row" data-jump-graph="${esc(r.id)}">
                <div>
                  <strong>#${r.ordinal} · ${esc(r.project_id)}</strong>
                  <div class="dim mono" style="font-size:11px">rev ${shortHex(r.source_revision, 8)} · ${r.duration_ms ? `${(r.duration_ms / 1000).toFixed(2)}s` : "—"}</div>
                </div>
                <span class="pill ${r.outcome === "Success" ? "pill-ok" : "pill-danger"}">${esc(r.outcome)}</span>
              </div>
            `).join("")}
          </div>
        </details>
      </div>
    </div>
  `;
}

// ─── Render: Contextual Detail Bottom Sheet (Replaces Inspect Tab!) ───
function renderDetailSheet() {
  const overlay = document.getElementById("detail-overlay");
  if (!state.detailSheet) { overlay.hidden = true; return; }
  overlay.hidden = false;

  const kicker = document.getElementById("detail-kicker");
  const title = document.getElementById("detail-title");
  const stepper = document.getElementById("detail-stepper");
  const subtabsEl = document.getElementById("detail-subtabs");
  const body = document.getElementById("detail-body");

  if (state.detailSheet.type === "compare") {
    const items = Array.from(state.selected.values());
    kicker.textContent = "Helix Multi-Entity Comparison";
    title.textContent = `${items.length} Selected Objects`;
    stepper.innerHTML = "";
    subtabsEl.innerHTML = "";
    body.innerHTML = items.map((it) => `
      <div class="ws-card" style="padding:12px">
        <div style="display:flex;justify-content:space-between;align-items:center;gap:8px">
          <strong>${esc(it.label)}</strong>
          <span class="pill">${esc(it.state || it.kind)}</span>
        </div>
        ${it.logSnippet ? `<pre class="log-pre mono" style="max-height:130px">${esc(it.logSnippet)}</pre>` : ""}
      </div>
    `).join("");
    return;
  }

  const run = allRuns().find((r) => r.id === state.detailSheet.runId) || currentRun();
  const nodes = run?.nodes || [];
  const idx = Math.max(0, nodes.findIndex((n) => n.id === state.detailSheet.nodeId));
  const node = nodes[idx] || nodes[0];
  if (!run || !node) { overlay.hidden = true; return; }

  const sub = state.detailSheet.subtab || "logs";
  kicker.textContent = `${run.project_id} · ${node.kind} (${idx + 1}/${nodes.length})`;
  title.textContent = node.id;

  stepper.innerHTML = nodes.length > 1 ? `
    <button class="ghost-btn" data-sheet-step="-1" aria-label="Previous node">‹</button>
    <button class="ghost-btn" data-sheet-step="1" aria-label="Next node">›</button>
  ` : "";

  const tabs = [
    { id: "logs", label: "Bounded Logs" },
    { id: "authority", label: "Authority" },
    { id: "evidence", label: "Evidence & Lineage" },
    { id: "nickel", label: "Nickel Draft" },
  ];
  subtabsEl.innerHTML = tabs.map((t) => `<button class="subtab ${t.id === sub ? "active" : ""}" data-detail-sub="${t.id}">${t.label}</button>`).join("");

  if (sub === "logs") {
    body.innerHTML = `
      <div class="kv-stack">
        <div><div class="kv-item-k">Execution &amp; Cursor</div><div class="kv-item-v mono">${shortHex(run.execution?.native_id, 22)} · ${esc(node.logs?.cursor || "0..0")}</div></div>
      </div>
      ${(node.logs?.gap || node.logs?.truncated) ? `<div class="boundary-flag">⚠ EXPLICIT BOUNDARY: ${node.logs.gap ? "GAP BEFORE CURSOR" : ""}${node.logs.gap && node.logs.truncated ? " · " : ""}${node.logs.truncated ? "TRUNCATED STREAM" : ""}</div>` : ""}
      <pre class="log-pre mono">${esc(node.logs?.text || "No log bytes admitted.")}</pre>
    `;
  } else if (sub === "authority") {
    const a = node.authority || {};
    const bad = String(a.status || "").includes("Unavailable");
    body.innerHTML = `
      <div><span class="pill ${bad ? "pill-danger" : "pill-ok"}">${esc(a.status || "Unknown")}</span></div>
      <div class="kv-stack">
        <div><div class="kv-item-k">Effect Class &amp; Adapter</div><div class="kv-item-v mono">${esc(node.effect)} · ${esc(node.adapter)}</div></div>
        <div><div class="kv-item-k">Profile &amp; Machine</div><div class="kv-item-v mono">${esc(a.profile || "none")} · ${esc(a.machine || "—")}</div></div>
      </div>
      <pre class="log-pre mono">${esc((a.grants || []).join("\n"))}</pre>
      <div class="non-claim"><strong>Non-Claim:</strong> <code>local</code>/<code>remote</code> binds capabilities, never placement. ${node.observationOnly ? "Review nodes are observation-only and grant no merge authority." : ""}</div>
    `;
  } else if (sub === "evidence") {
    const ev = node.evidence || run.nodes.find((n) => n.evidence)?.evidence;
    body.innerHTML = ev ? `
      <div class="kv-stack">
        <div><div class="kv-item-k">Response-Matched Model</div><div class="kv-item-v mono">${esc(ev.response_model)}</div></div>
        <div><div class="kv-item-k">Admitted Deployment / Replica</div><div class="kv-item-v mono">${esc(ev.admitted_deployment)} · ${esc(ev.admitted_replica)}</div></div>
        <div><div class="kv-item-k">Coverage</div><div class="kv-item-v">${esc(ev.coverage)}</div></div>
      </div>
      <div class="non-claim"><strong>Strict Separation:</strong> Model label and admitted replica are reported separately; neither proves which weights ran.</div>
      ${ev.children ? ev.children.map((c) => `
        <div class="ctrl-row" style="cursor:default">
          <div><div class="ctrl-title mono">${esc(c.id)} · ${esc(c.role)}</div><div class="ctrl-sub mono">${esc(c.tokens)} · fence ${c.fence}</div></div>
          <span class="pill ${c.status === "Completed" ? "pill-ok" : "pill-running"}">${esc(c.status)}</span>
        </div>
      `).join("") : ""}
    ` : `<div class="muted">No Animus worker runtime evidence on this node.</div>`;
  } else {
    const changed = state.nickelDraft !== NICKEL_BASE;
    const baseLines = NICKEL_BASE.split("\n");
    const curLines = state.nickelDraft.split("\n");
    const diff = [];
    for (let i = 0; i < Math.max(baseLines.length, curLines.length); i++) {
      if (baseLines[i] !== curLines[i]) {
        if (baseLines[i] !== undefined) diff.push(`<div class="hunk-line hunk-del">- ${esc(baseLines[i])}</div>`);
        if (curLines[i] !== undefined) diff.push(`<div class="hunk-line hunk-add">+ ${esc(curLines[i])}</div>`);
      }
    }
    body.innerHTML = `
      <div style="display:flex;align-items:center;justify-content:space-between">
        <span class="muted" style="font-size:12px">Non-publishing draft · <code>lattice.source-edit.v1</code></span>
        <span class="pill ${changed ? "pill-warn" : "pill-ok"}">${changed ? "Modified" : "Clean"}</span>
      </div>
      <textarea class="nickel-ta" id="nickel-ta" spellcheck="false">${esc(state.nickelDraft)}</textarea>
      <div style="display:flex;gap:8px">
        <button class="btn-sm btn-primary" id="btn-save-nickel" ${!changed || isStale() ? "disabled" : ""}>Save Draft (Dry-Run)</button>
        <button class="btn-sm btn-ghost" id="btn-reset-nickel" ${!changed ? "disabled" : ""}>Reset</button>
      </div>
      ${changed ? `<pre class="hunk-code mono" style="background:var(--bg);border:1px solid var(--border);border-radius:10px">${diff.join("")}</pre>` : ""}
    `;
    const ta = document.getElementById("nickel-ta");
    ta?.addEventListener("input", () => {
      state.nickelDraft = ta.value;
      const pos = ta.selectionStart;
      renderDetailSheet();
      const next = document.getElementById("nickel-ta");
      if (next) { next.focus(); next.setSelectionRange(pos, pos); }
    });
    document.getElementById("btn-save-nickel")?.addEventListener("click", () => toast("Draft Saved (Dry-Run)", "Non-publishing save validated against expected_head.", "ok"));
    document.getElementById("btn-reset-nickel")?.addEventListener("click", () => { state.nickelDraft = NICKEL_BASE; renderDetailSheet(); });
  }

  subtabsEl.querySelectorAll("[data-detail-sub]").forEach((b) => {
    b.addEventListener("click", () => { haptic(6); state.detailSheet.subtab = b.dataset.detailSub; renderDetailSheet(); });
  });
  stepper.querySelectorAll("[data-sheet-step]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(6);
      const next = nodes[(idx + Number(b.dataset.sheetStep) + nodes.length) % nodes.length];
      state.detailSheet.nodeId = next.id;
      state.activeNodeId = next.id;
      renderDetailSheet();
    });
  });
}

// ─── Render: Floating Helix Selection Dock ───
function renderDock() {
  const dock = document.getElementById("helix-dock");
  const items = Array.from(state.selected.values());
  if (!items.length) { dock.hidden = true; return; }
  dock.hidden = false;

  const stale = isStale();
  const multi = items.length >= 2;
  const hasUnknown = items.some((i) => String(i.state || "").toLowerCase() === "unknown");
  const allClaims = items.every((i) => i.kind === "claim");
  const firstNode = items.find((i) => i.kind === "node");

  document.getElementById("dock-count").textContent = `${items.length} selected · ${items[0].label}${multi ? ` +${items.length - 1}` : ""}`;

  const verbs = [];
  if (multi) verbs.push({ id: "compare", label: `Compare (${items.length})`, cls: "btn-primary", disabled: false });
  if (firstNode && !multi) {
    verbs.push({ id: "open_logs", label: "Logs", cls: "btn-primary", disabled: false });
    verbs.push({ id: "open_auth", label: "Authority", cls: "btn-ghost", disabled: false });
  }
  if (hasUnknown) {
    verbs.push({ id: "recover", label: "RecoverDispatch", cls: "btn-primary", disabled: stale });
    verbs.push({ id: "rerun_blocked", label: "Rerun (Blocked)", cls: "btn-ghost", disabled: false });
  } else if (allClaims) {
    verbs.push({ id: "renew", label: multi ? `Renew ${items.length} Leases` : "Renew Lease", cls: "btn-primary", disabled: stale });
    if (!multi) verbs.push({ id: "release", label: "Release", cls: "btn-danger", disabled: stale });
  } else if (multi) {
    verbs.push({ id: "forbid_bulk", label: "Bulk Cancel (Forbidden)", cls: "btn-ghost", disabled: false });
  }

  const actionsEl = document.getElementById("dock-actions");
  actionsEl.innerHTML = verbs.map((v) => `<button class="btn-sm ${v.cls}" data-verb="${v.id}" ${v.disabled ? "disabled" : ""}>${esc(v.label)}</button>`).join("");
  actionsEl.querySelectorAll("[data-verb]").forEach((btn) => {
    btn.addEventListener("click", () => handleDockVerb(btn.dataset.verb, items));
  });

  const confirmEl = document.getElementById("dock-confirm");
  if (state.dockConfirm) {
    confirmEl.hidden = false;
    confirmEl.innerHTML = `
      <span class="pill pill-warn">Tier 2b</span>
      <span style="flex:1">${esc(state.dockConfirm.detail)}</span>
      <button class="btn-sm btn-primary" id="btn-confirm-yes">Confirm</button>
      <button class="btn-sm btn-ghost" id="btn-confirm-no">Cancel</button>
    `;
    document.getElementById("btn-confirm-yes").addEventListener("click", () => {
      haptic(14);
      toast(`Committed (Dry-Run): ${state.dockConfirm.label}`, `Recorded per-entity receipts for ${state.dockConfirm.items.length} target(s).`, "ok");
      state.dockConfirm = null;
      renderDock();
    });
    document.getElementById("btn-confirm-no").addEventListener("click", () => { state.dockConfirm = null; renderDock(); });
  } else {
    confirmEl.hidden = true;
  }
}

function handleDockVerb(verb, items) {
  haptic(8);
  if (verb === "compare") {
    state.detailSheet = { type: "compare" };
    renderDetailSheet();
  } else if (verb === "open_logs" || verb === "open_auth") {
    const n = items.find((i) => i.kind === "node");
    if (n) {
      state.detailSheet = { type: "node", runId: n.runId, nodeId: n.nodeId, subtab: verb === "open_logs" ? "logs" : "authority" };
      renderDetailSheet();
    }
  } else if (verb === "rerun_blocked") {
    toast("Blocked Fail-Closed", "kiln-ui-core refuses blind reruns on Unknown dispatches. Use RecoverDispatch.", "unknown");
  } else if (verb === "forbid_bulk") {
    toast("Forbidden by Batch Whitelist", "Multi-selection (N >= 2) forbids blind prompt broadcast and heterogeneous bulk cancel.", "blocked");
  } else if (verb === "renew" && items.length === 1) {
    toast("Lease Renewed (Dry-Run)", `Claim fence ${items[0].fence} extended +60m.`, "ok");
  } else if (verb === "renew") {
    state.dockConfirm = { label: `Batch Renew ${items.length} Leases`, detail: `Renew ${items.length} leases together?`, items };
    renderDock();
  } else if (verb === "recover") {
    state.dockConfirm = { label: "RecoverDispatch", detail: "Invoke Lattice RecoverDispatch with byte-sealed digest (never redispatches)?", items };
    renderDock();
  } else if (verb === "release") {
    state.tier3 = { title: `Release ${items[0].label}`, desc: `Requires explicit reason for claim fence ${items[0].fence}.` };
    renderTier3();
  }
}

// ─── Render: Workspace & Wire All Interactions ───
function renderWorkspace() {
  const ws = document.getElementById("workspace");
  ws.querySelectorAll("[data-scroll-key]").forEach((el) => scrollMemory.set(el.dataset.scrollKey, el.scrollTop));

  const phone = isPhone();
  const slide = phone && state.slideDir ? ` ${state.slideDir}` : "";
  state.slideDir = "";

  if (phone) {
    const inner = state.mobileTab === "now" ? renderNowPane()
      : state.mobileTab === "graph" ? renderGraphPane()
      : renderActivityPane();
    ws.innerHTML = `<section class="pane${slide}">${inner}</section>`;
  } else if (state.desktopLayout === "cockpit") {
    ws.innerHTML = `<section class="pane">${renderNowPane()}</section><section class="pane">${renderGraphPane()}</section>`;
  } else if (state.desktopLayout === "studio") {
    ws.innerHTML = `<section class="pane" style="flex:1.25">${renderGraphPane()}</section><section class="pane">${renderActivityPane()}</section>`;
  } else {
    ws.innerHTML = `<section class="pane">${renderActivityPane()}</section>`;
  }

  ws.querySelectorAll("[data-scroll-key]").forEach((el) => {
    const saved = scrollMemory.get(el.dataset.scrollKey);
    if (typeof saved === "number") el.scrollTop = saved;
  });

  wireWorkspaceEvents();
  requestAnimationFrame(() => drawGraphEdges());
}

function wireWorkspaceEvents() {
  // Triage Deck buttons & physical Swipe Left/Right physics!
  document.querySelectorAll("[data-triage-admit]").forEach((b) => b.addEventListener("click", () => resolveTriage(b.dataset.triageAdmit, "admit")));
  document.querySelectorAll("[data-triage-hold]").forEach((b) => b.addEventListener("click", () => resolveTriage(b.dataset.triageHold, "hold")));
  document.getElementById("btn-undo-triage")?.addEventListener("click", () => undoTriage());

  const frontCard = document.getElementById("triage-front-card");
  if (frontCard) {
    let sx = 0; let sy = 0; let dx = 0; let active = false; let lockedHoriz = false;
    const admitStamp = document.getElementById("stamp-admit");
    const holdStamp = document.getElementById("stamp-hold");
    frontCard.addEventListener("touchstart", (e) => {
      if (e.touches.length !== 1 || e.target.closest("button")) return;
      sx = e.touches[0].clientX; sy = e.touches[0].clientY; dx = 0; active = true; lockedHoriz = false;
    }, { passive: true });
    frontCard.addEventListener("touchmove", (e) => {
      if (!active) return;
      const cx = e.touches[0].clientX - sx;
      const cy = e.touches[0].clientY - sy;
      if (!lockedHoriz && Math.abs(cy) > Math.abs(cx) && Math.abs(cy) > 10) { active = false; return; }
      if (Math.abs(cx) > 10) {
        lockedHoriz = true;
        dx = cx;
        frontCard.classList.add("dragging");
        frontCard.style.transform = `translateX(${dx}px) rotate(${(dx * 0.035).toFixed(2)}deg)`;
        const ratio = Math.min(1, Math.abs(dx) / 90);
        if (admitStamp) admitStamp.style.opacity = dx > 0 ? String(ratio) : "0";
        if (holdStamp) holdStamp.style.opacity = dx < 0 ? String(ratio) : "0";
      }
    }, { passive: true });
    frontCard.addEventListener("touchend", () => {
      if (!active) return;
      active = false;
      frontCard.classList.remove("dragging");
      if (Math.abs(dx) > 95) {
        const dir = dx > 0 ? "admit" : "hold";
        frontCard.style.transform = `translateX(${dx > 0 ? 420 : -420}px) rotate(${dx > 0 ? 14 : -14}deg)`;
        frontCard.style.opacity = "0";
        setTimeout(() => resolveTriage(frontCard.dataset.triageId, dir), 180);
      } else {
        frontCard.style.transform = "";
        if (admitStamp) admitStamp.style.opacity = "0";
        if (holdStamp) holdStamp.style.opacity = "0";
      }
    }, { passive: true });
  }

  // Workstream semantic diff toggle, steer prefill, quick steer, custom steer
  document.querySelectorAll("[data-toggle-diff]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(6);
      const id = b.dataset.toggleDiff;
      if (state.diffOpen.has(id)) state.diffOpen.delete(id);
      else state.diffOpen.add(id);
      renderWorkspace();
    });
  });

  document.querySelectorAll("[data-steer-prefill]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(6);
      const form = document.querySelector(`[data-steer-form="${b.dataset.steerPrefill}"]`);
      const inp = form?.querySelector("input");
      if (inp) { inp.value = b.dataset.steerText; inp.focus(); }
    });
  });

  document.querySelectorAll("[data-quick-steer]").forEach((b) => {
    b.addEventListener("click", () => {
      if (isStale()) return;
      haptic(10);
      const runId = b.dataset.quickSteer;
      const msg = b.dataset.steerMsg;
      const list = state.userSteers.get(runId) || [];
      list.push({ text: msg, at: "just now" });
      state.userSteers.set(runId, list);
      toast("Steering Dispatched (Dry-Run)", msg, "ok");
      renderWorkspace();
    });
  });

  document.querySelectorAll("[data-steer-form]").forEach((form) => {
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      if (isStale()) return;
      const inp = form.querySelector("input");
      const msg = inp.value.trim();
      if (!msg) return;
      haptic(12);
      const runId = form.dataset.steerForm;
      const list = state.userSteers.get(runId) || [];
      list.push({ text: msg, at: "just now" });
      state.userSteers.set(runId, list);
      inp.value = "";
      toast("Steering Sent (Dry-Run)", msg, "ok");
      renderWorkspace();
    });
  });

  document.querySelectorAll("[data-recover-run]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(12);
      toast("RecoverDispatch Queued (Dry-Run)", "Sent byte-sealed digest to Lattice without blind redispatch.", "ok");
    });
  });

  // Inline pipeline chip -> opens contextual Node Detail Sheet!
  document.querySelectorAll("[data-inspect-node]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(6);
      const [runId, nodeId] = b.dataset.inspectNode.split("::");
      state.activeRunId = runId;
      state.activeNodeId = nodeId;
      state.detailSheet = { type: "node", runId, nodeId, subtab: b.dataset.inspectSub || "logs" };
      renderDetailSheet();
    });
  });

  // Tab jumps & Cairn Wave Launcher button
  document.querySelectorAll("[data-open-launch]").forEach((b) => b.addEventListener("click", () => {
    haptic(8);
    state.launchOpen = true;
    renderLaunchSheet();
  }));
  document.querySelectorAll("[data-open-review]").forEach((b) => b.addEventListener("click", () => {
    haptic(8);
    state.reviewSheet = { runId: b.dataset.openReview };
    renderReviewSheet();
  }));
  document.querySelectorAll("[data-open-session]").forEach((b) => b.addEventListener("click", () => {
    haptic(8);
    openSessionForRun(b.dataset.openSession);
  }));
  document.querySelectorAll("[data-open-claim-session]").forEach((b) => b.addEventListener("click", (e) => {
    e.stopPropagation();
    haptic(8);
    openSessionForClaim(b.dataset.openClaimSession);
  }));
  document.querySelectorAll("[data-deploy-env]").forEach((b) => b.addEventListener("click", () => {
    deployEnvironment(b.dataset.deployEnv);
  }));
  document.querySelectorAll("[data-rollback-env]").forEach((b) => b.addEventListener("click", () => {
    const env = state.environments.find((x) => x.id === b.dataset.rollbackEnv);
    if (!env) return;
    haptic(10);
    state.tier3 = {
      title: `Rollback ${env.id} → ${env.prevRev}`,
      desc: `Reverts live service on ${env.label} from ${env.liveRev} back to ${env.prevRev} and re-runs kiln-factory-smoke.`,
      onCommit: (reason) => {
        const oldLive = env.liveRev;
        env.liveRev = env.prevRev;
        env.pendingRev = oldLive;
        env.smoke = "pass";
        toast(`Rolled Back ${env.id} (Dry-Run)`, `Active ${env.liveRev} · kiln-factory-smoke PASS · Reason: "${reason}"`, "ok");
        renderAll();
      },
    };
    renderTier3();
  }));
  document.querySelectorAll("[data-converge-env]").forEach((b) => b.addEventListener("click", () => {
    const env = state.environments.find((x) => x.id === b.dataset.convergeEnv);
    if (!env) return;
    haptic(10);
    if (!env.archivedCairns.includes(env.liveRev)) env.archivedCairns.push(env.liveRev);
    toast("Cairn Converged & Archived (Dry-Run)", `Moved landed Cairn for ${env.liveRev} into .cairn/changes/archive/.`, "ok");
    renderAll();
  }));
  document.querySelectorAll("[data-spawn-fix]").forEach((b) => b.addEventListener("click", () => {
    const env = state.environments.find((x) => x.id === b.dataset.spawnFix);
    if (!env) return;
    haptic(10);
    const slug = `fix-${env.id.replace(/[^a-z0-9]+/g, "-")}-units`;
    const id = `kiln/${slug}`;
    if (!allCairns().some((c) => c.id === id)) {
      state.draftCairns.unshift({
        id,
        repo: "kiln",
        repository: "OnixResearch/kiln",
        slug,
        workflow_profile: "spec-driven",
        summary: `Investigate & stabilize ${env.degradedNote || env.label}`,
        gates: { proposal: true, design: true, tasks: true, valid: true },
        open_tasks: 2,
        done_tasks: 0,
        total_tasks: 2,
      });
      state.cairnEdits.set(id, {
        proposal: `# Proposal: ${slug}\n\nStabilize degraded host units reported by ${env.label}: ${env.degradedNote || "service drift"}.\n`,
        design: `# Design: ${slug}\n\nInspect systemd failure journal, keep Kiln units isolated, verify kiln-factory-smoke passes.\n`,
        tasks: `# Tasks: ${slug}\n\n- [ ] Capture journalctl diagnostics from ${env.id}\n- [ ] Patch unit/config drift and verify 5/5 Kiln smoke checks\n`,
        harnessOverride: "omp",
        modified: true,
      });
    }
    state.launchRepoFilter = "kiln";
    if (!state.launchOrder.includes(id)) state.launchOrder = [id, ...state.launchOrder];
    state.launchOpen = true;
    toast("Fix Cairn Synthesized", `Drafted ${id} from ${env.id} host note and queued #01.`, "ok");
    renderAll();
  }));
  document.querySelectorAll("[data-go-tab]").forEach((b) => b.addEventListener("click", () => switchTab(b.dataset.goTab)));
  document.querySelectorAll("[data-jump-graph]").forEach((b) => {
    b.addEventListener("click", () => {
      state.activeRunId = b.dataset.jumpGraph;
      const r = currentRun();
      state.activeNodeId = r?.nodes[0]?.id || null;
      if (isPhone()) switchTab("graph");
      else renderAll();
    });
  });

  // Graph controls & nodes
  document.querySelectorAll("[data-open-runs]").forEach((b) => {
    b.addEventListener("click", () => { haptic(6); state.runsPickerOpen = true; renderRunsSheet(); });
  });
  document.querySelectorAll("[data-toggle-multi]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(8);
      state.multiSelect = !state.multiSelect;
      if (!state.multiSelect && state.selected.size <= 1) state.selected.clear();
      renderAll();
    });
  });

  document.querySelectorAll("[data-graph-node]").forEach((card) => {
    const runId = card.dataset.graphRun;
    const nodeId = card.dataset.graphNode;
    const makeItem = () => {
      const r = allRuns().find((x) => x.id === runId);
      const n = r?.nodes.find((x) => x.id === nodeId);
      return n ? { key: `node:${runId}:${nodeId}`, kind: "node", runId, nodeId, id: `${runId}/${nodeId}`, label: `${nodeId} (${n.kind})`, state: n.state, logSnippet: n.logs?.text || "" } : null;
    };

    card.addEventListener("click", (e) => {
      if (Date.now() < suppressClickUntil) return;
      haptic(6);
      state.activeRunId = runId;
      state.activeNodeId = nodeId;
      const item = makeItem();
      if (!item) return;
      if (state.multiSelect || e.shiftKey || e.metaKey || e.ctrlKey) {
        toggleSelect(item, true);
      } else {
        // 1-tap opens rich contextual Node Sheet directly!
        state.detailSheet = { type: "node", runId, nodeId, subtab: item.state === "Failed" ? "authority" : "logs" };
        renderDetailSheet();
      }
    });

    // Long-press (360ms) enters Helix Multi-Select cleanly
    let timer = null; let sx = 0; let sy = 0;
    card.addEventListener("touchstart", (e) => {
      if (e.touches.length !== 1) return;
      sx = e.touches[0].clientX; sy = e.touches[0].clientY;
      timer = setTimeout(() => {
        timer = null;
        suppressClickUntil = Date.now() + 450;
        state.multiSelect = true;
        haptic(18);
        const item = makeItem();
        if (item) toggleSelect(item, true);
        toast("Helix Multi-Select", "Tap additional nodes to compare or act together.", "ok");
      }, 360);
    }, { passive: true });
    const cancel = () => { if (timer) { clearTimeout(timer); timer = null; } };
    card.addEventListener("touchmove", (e) => { if (timer && (Math.abs(e.touches[0].clientX - sx) > 10 || Math.abs(e.touches[0].clientY - sy) > 10)) cancel(); }, { passive: true });
    card.addEventListener("touchend", cancel, { passive: true });
    card.addEventListener("touchcancel", cancel, { passive: true });
  });

  // Activity: Quiet fleet plumbing toggle + long-press select
  document.querySelectorAll("[data-toggle-plumbing]").forEach((row) => {
    row.addEventListener("click", () => {
      if (Date.now() < suppressClickUntil) return;
      haptic(5);
      const id = row.dataset.togglePlumbing;
      if (state.plumbingOpen.has(id)) state.plumbingOpen.delete(id);
      else state.plumbingOpen.add(id);
      renderWorkspace();
    });
  });

  document.querySelectorAll("[data-select-claim]").forEach((b) => {
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      haptic(8);
      toggleSelect(JSON.parse(b.dataset.selectClaim), true);
    });
  });

  document.querySelectorAll("[data-claim-card]").forEach((el) => {
    let timer = null; let sx = 0; let sy = 0;
    el.addEventListener("touchstart", (e) => {
      if (e.touches.length !== 1 || e.target.closest("button")) return;
      sx = e.touches[0].clientX; sy = e.touches[0].clientY;
      timer = setTimeout(() => {
        timer = null;
        suppressClickUntil = Date.now() + 450;
        haptic(16);
        toggleSelect(JSON.parse(el.dataset.claimCard), true);
      }, 360);
    }, { passive: true });
    const cancel = () => { if (timer) { clearTimeout(timer); timer = null; } };
    el.addEventListener("touchmove", (e) => { if (timer && (Math.abs(e.touches[0].clientX - sx) > 10 || Math.abs(e.touches[0].clientY - sy) > 10)) cancel(); }, { passive: true });
    el.addEventListener("touchend", cancel, { passive: true });
    el.addEventListener("touchcancel", cancel, { passive: true });
  });
}

// ─── Secondary Sheets (Controls, Runs Picker, Command Palette, Tier 3) ───
function renderControlsSheet() {
  document.getElementById("controls-overlay").hidden = !state.controlsOpen;
  if (!state.controlsOpen) return;
  const lv = document.getElementById("ctrl-lab-val");
  const sv = document.getElementById("ctrl-stale-val");
  const tv = document.getElementById("ctrl-theme-val");
  lv.textContent = state.labEnabled ? "ON" : "OFF";
  lv.className = `pill ${state.labEnabled ? "pill-accent" : ""}`;
  sv.textContent = state.simulateStale ? "STALE" : "OFF";
  sv.className = `pill ${state.simulateStale ? "pill-danger" : ""}`;
  tv.textContent = state.theme === "light" ? "Paper (Light)" : state.theme === "dark" ? "Ink (Dark)" : "System";
}

function renderRunsSheet() {
  const ov = document.getElementById("runs-overlay");
  ov.hidden = !state.runsPickerOpen;
  if (!state.runsPickerOpen) return;
  const list = document.getElementById("runs-list");
  list.innerHTML = allRuns().map((r) => {
    const cls = r.outcome === "Success" ? "pill-ok" : r.outcome === "Running" ? "pill-running" : r.outcome === "Unknown" ? "pill-unknown" : "pill-danger";
    const active = r.id === state.activeRunId;
    return `
      <button class="ctrl-row" data-pick-run="${esc(r.id)}" style="${active ? "border-color:var(--accent);background:var(--accent-soft)" : ""}">
        <div style="min-width:0">
          <div class="ctrl-title">#${r.ordinal} · ${esc(r.title)}</div>
          <div class="ctrl-sub mono">${r.nodes.length} node${r.nodes.length === 1 ? "" : "s"} · ${shortHex(r.execution?.native_id, 14)}</div>
        </div>
        <span class="pill ${cls}">${esc(r.outcome)}</span>
      </button>
    `;
  }).join("");
  list.querySelectorAll("[data-pick-run]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(8);
      state.activeRunId = b.dataset.pickRun;
      state.runsPickerOpen = false;
      renderAll();
    });
  });
}

const HARNESS_PROFILES = {
  omp: {
    id: "spec-driven",
    label: "OMP",
    hint: "Default herdr fleet slots · single worker attempt (no child lineage export)",
    machine: "aspen3-kiln",
  },
  agy: {
    id: "agy_implementation",
    label: "AGY",
    hint: "Antigravity CLI harness · native subagents, swarms & Kiln MCP claims",
    machine: "britton-desktop",
  },
  animus: {
    id: "animus_implementation",
    label: "Animus",
    hint: "Opt-in Rust harness · structured child lineage & strict role separation",
    machine: "aspen3-kiln",
  },
};

function orderedPickedCairns() {
  const byId = new Map(allCairns().map((c) => [c.id, c]));
  return state.launchOrder.map((id) => byId.get(id)).filter(Boolean);
}

function moveLaunchOrder(id, delta) {
  const idx = state.launchOrder.indexOf(id);
  if (idx === -1) return;
  const next = idx + delta;
  if (next < 0 || next >= state.launchOrder.length) return;
  const copy = [...state.launchOrder];
  const [item] = copy.splice(idx, 1);
  copy.splice(next, 0, item);
  state.launchOrder = copy;
  haptic(6);
  renderLaunchSheet();
}

async function openCairnEditor(id) {
  haptic(8);
  const cairn = allCairns().find((c) => c.id === id);
  const [repo, ...rest] = id.split("/");
  const slug = cairn?.slug || rest.join("/") || id;
  const repoName = cairn?.repo || repo || "kiln";
  state.editingCairn = { id, repo: repoName, slug, tab: "proposal", loading: !state.cairnEdits.has(id) };
  renderLaunchSheet();
  if (!state.cairnEdits.has(id)) {
    const doc = await getJson(`/api/local/cairns/${encodeURIComponent(repoName)}/${encodeURIComponent(slug)}`);
    state.cairnEdits.set(id, {
      proposal: doc?.proposal || `# Proposal: ${slug}\n\nDescribe the problem and goal for OnixResearch/${repoName}.\n`,
      design: doc?.design || `# Design: ${slug}\n\nPure core vs thin shell design.\n`,
      tasks: doc?.tasks || `# Tasks: ${slug}\n\n- [ ] Validate proposal, design, and task gates\n- [ ] Implement core change + positive/negative tests\n`,
      harnessOverride: "",
      modified: false,
    });
  }
  if (state.editingCairn?.id === id) {
    state.editingCairn.loading = false;
    renderLaunchSheet();
  }
}

function igniteCairnWave() {
  if (isStale()) {
    toast("Blocked Fail-Closed", "Snapshot is stale (>30s). Re-sync before launching Cairns.", "blocked");
    return;
  }
  const picked = orderedPickedCairns();
  if (!picked.length) return;
  const blocked = picked.filter((c) => !c.gates?.valid);
  if (blocked.length) {
    toast("Lifecycle Gate Failed", `Missing proposal/design/tasks on: ${blocked.map((c) => c.id).join(", ")}.`, "blocked");
    return;
  }

  const waveHarness = HARNESS_PROFILES[state.launchProfile] || HARNESS_PROFILES.omp;
  const waveNum = 6191 + state.launchedWaves.length;
  const waveId = `wave-${Date.now().toString(36)}`;
  const isParallel = state.launchTopology === "parallel";
  const reposInWave = Array.from(new Set(picked.map((c) => c.repo || "kiln")));
  const nodes = [];
  const edges = [];

  nodes.push({
    id: "wave_admit",
    short: "admit",
    kind: "build",
    effect: "Build",
    adapter: "local",
    state: "Completed",
    duration_ms: 420,
    col: 0,
    authority: { status: "Granted", grants: ["cairn.gate:proposal+design+tasks", `repos:${reposInWave.join(",")}`, `harness:${state.launchProfile}`, `concurrency<=${state.launchConcurrency}`], profile: waveHarness.id, machine: "britton-desktop" },
    logs: { cursor: "0..420", truncated: false, gap: false, text: `Validated ${picked.length} native .cairn/changes packages in order:\n${picked.map((c, i) => `  0${i + 1}. ${c.id} (${(HARNESS_PROFILES[c.harnessOverride] || waveHarness).label})`).join("\n")}\nTopology: ${state.launchTopology} (max_concurrency=${state.launchConcurrency})` },
  });

  picked.forEach((c, idx) => {
    const hKey = c.harnessOverride || state.launchProfile;
    const harness = HARNESS_PROFILES[hKey] || waveHarness;
    const nodeId = `${c.repo}_${c.slug}`.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 26);
    const col = isParallel ? 1 : idx + 1;
    const activeNow = isParallel ? idx < state.launchConcurrency : idx === 0;
    nodes.push({
      id: nodeId,
      short: `${String(idx + 1).padStart(2, "0")}:${c.slug.slice(0, 9)}`,
      kind: "agent",
      effect: "Agent",
      adapter: hKey === "agy" ? "local" : "remote",
      state: activeNow ? "Running" : "Pending",
      duration_ms: activeNow ? 1200 : 0,
      col,
      round: activeNow ? "1 / 4" : undefined,
      budget: activeNow ? `${harness.label} · 4k / 120k tok` : undefined,
      authority: {
        status: "Granted (Scoped Profile)",
        grants: [`cairn.implement:${c.id}`, `order:${idx + 1}/${picked.length}`, `harness:${hKey}`, `profile:${harness.id}`, "effect:Build,Test,Agent"],
        profile: harness.id,
        machine: harness.machine,
      },
      logs: {
        cursor: "0..1024",
        truncated: false,
        gap: false,
        text: `[00:00.10] Cairn #${idx + 1} ${c.id} admitted (${c.open_tasks || 1} open task(s)${c.edited ? ", local draft edits included" : ""})\n[00:00.42] Harness: ${harness.label} (${harness.id}) · topology=${state.launchTopology}\n[00:01.20] ${activeNow ? `Dispatched ${harness.label} worker on ${harness.machine}...` : "Queued behind concurrency/dependency slot."}`,
      },
    });
    if (isParallel) {
      edges.push({ from: "wave_admit", to: nodeId });
    } else {
      const prev = picked[idx - 1];
      const prevId = idx === 0 ? "wave_admit" : `${prev.repo}_${prev.slug}`.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 26);
      edges.push({ from: prevId, to: nodeId });
    }
  });

  const gateCol = isParallel ? 2 : picked.length + 1;
  nodes.push({
    id: "integration_gate",
    short: "gate",
    kind: "test",
    effect: "Test",
    adapter: "local",
    state: "Pending",
    duration_ms: 0,
    col: gateCol,
    authority: { status: "Queued", grants: ["test.gate:exact-revision"], profile: waveHarness.id, machine: "britton-desktop" },
    logs: { cursor: "empty", truncated: false, gap: false, text: "Awaiting completion of all upstream Cairn nodes before exact-revision integration gate." },
  });

  if (isParallel) {
    picked.forEach((c) => {
      const nodeId = `${c.repo}_${c.slug}`.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 26);
      edges.push({ from: nodeId, to: "integration_gate" });
    });
  } else {
    const last = picked[picked.length - 1];
    const lastId = `${last.repo}_${last.slug}`.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 26);
    edges.push({ from: lastId, to: "integration_gate" });
  }

  const waveRun = {
    id: waveId,
    project_id: reposInWave.length === 1 ? `OnixResearch/${reposInWave[0]}` : `OnixResearch (${reposInWave.join(", ")})`,
    title: `Cairn Wave · ${picked.length} Package${picked.length === 1 ? "" : "s"} (${waveHarness.label})`,
    goal: `${picked.map((c, i) => `${i + 1}. ${c.id}`).join(" · ")} (${state.launchTopology}, max ${state.launchConcurrency})`,
    ordinal: waveNum,
    outcome: "Running",
    phase: "active",
    source_revision: "8af75aeab999c4e0",
    canonical_tree: "b3:wave-admitted",
    duration_ms: 1200,
    created_at_ms: Date.now(),
    isLab: false,
    controls: { cancel: true, pause: false, resume: false },
    execution: { provider_namespace: "lattice", native_id: `b3:wave-${waveId}` },
    log_bounds: { maximum_chunk_bytes: 65536, maximum_chunks: 256 },
    narrative: [
      { tone: "ok", who: "Cairn Gate", text: `Validated proposal, design & tasks across ${picked.length} ordered package(s)` },
      { tone: "running", who: `${waveHarness.label} (${state.launchTopology})`, text: `Ignited ${picked.map((c) => c.id).join(" → ")} (max ${state.launchConcurrency} concurrent)` },
    ],
    steerSuggestions: [
      "Pause wave after active round",
      "Raise concurrency to 4 slots",
      "Require review before integration_gate",
    ],
    nodes,
    edges,
  };

  state.launchedWaves.unshift(waveRun);
  state.activeRunId = waveId;
  state.activeNodeId = nodes[1]?.id || nodes[0].id;
  state.launchOpen = false;
  state.editingCairn = null;
  haptic(16);
  toast(`Wave Ignited · ${picked.length} Cairn${picked.length === 1 ? "" : "s"} via ${waveHarness.label}`, `${state.launchTopology} order locked. Live DAG created in Graph.`, "ok");
  renderAll();
}

function renderLaunchSheet() {
  const ov = document.getElementById("launch-overlay");
  ov.hidden = !state.launchOpen;
  if (!state.launchOpen) return;

  const cairns = allCairns();

  // Sub-view: Inline Cairn Package Editor (Proposal / Design / Tasks + Per-Cairn Harness)
  if (state.editingCairn) {
    const { id, repo, slug, tab, loading } = state.editingCairn;
    const cairn = cairns.find((c) => c.id === id);
    const edit = state.cairnEdits.get(id);
    const bodyEl = document.getElementById("launch-body");
    const footEl = document.getElementById("launch-footer");

    if (loading || !edit) {
      bodyEl.innerHTML = `<div class="muted" style="padding:18px 4px">Loading ${esc(repo)}/.cairn/changes/${esc(slug)}/…</div>`;
      footEl.innerHTML = `<button class="btn-sm btn-ghost" id="btn-edit-back">← Back to Wave</button>`;
      document.getElementById("btn-edit-back")?.addEventListener("click", () => { state.editingCairn = null; renderLaunchSheet(); });
      return;
    }

    const g = cairn?.gates || { proposal: false, design: false, tasks: false, valid: false };
    bodyEl.innerHTML = `
      <div class="cairn-editor-wrap">
        <div class="cairn-editor-head">
          <button class="btn-sm btn-ghost" id="btn-edit-back">← Back</button>
          <strong class="mono" style="font-size:12.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(id)}</strong>
          <span class="pill ${g.valid ? "pill-ok" : "pill-danger"}">P:${g.proposal ? "✓" : "✕"} D:${g.design ? "✓" : "✕"} T:${g.tasks ? "✓" : "✕"}</span>
        </div>

        <div>
          <div class="kv-item-k" style="margin-bottom:5px">Per-Cairn Harness Override</div>
          <div class="seg-group">
            ${[["", "Wave Default"], ["omp", "OMP"], ["agy", "AGY"], ["animus", "Animus"]].map(([val, lbl]) => `
              <button class="seg-btn ${(edit.harnessOverride || "") === val ? "active" : ""}" data-edit-harness="${val}">${lbl}</button>
            `).join("")}
          </div>
        </div>

        <div class="seg-group">
          <button class="seg-btn ${tab === "proposal" ? "active" : ""}" data-edit-tab="proposal">proposal.md</button>
          <button class="seg-btn ${tab === "design" ? "active" : ""}" data-edit-tab="design">design.md</button>
          <button class="seg-btn ${tab === "tasks" ? "active" : ""}" data-edit-tab="tasks">tasks.md (${cairn?.open_tasks ?? 0})</button>
        </div>

        <textarea class="cairn-md-ta" id="cairn-md-ta" spellcheck="false">${esc(edit[tab] || "")}</textarea>
        <div class="dim mono" style="font-size:11px">Draft edits stay local in session (read-only proxy — disk untouched) · gates validate live as you type.</div>
      </div>
    `;

    footEl.innerHTML = `
      <span class="mono" style="font-size:11.5px">${g.valid ? `GATES OK · ${cairn?.open_tasks ?? 0} OPEN` : "BLOCKED · MISSING GATE"}</span>
      <button class="btn-md btn-primary" id="btn-edit-done">Save Draft &amp; Back</button>
    `;

    document.getElementById("btn-edit-back")?.addEventListener("click", () => { haptic(6); state.editingCairn = null; renderLaunchSheet(); });
    document.getElementById("btn-edit-done")?.addEventListener("click", () => {
      haptic(10);
      edit.modified = true;
      state.editingCairn = null;
      toast("Cairn Draft Saved (Session)", `Updated ${id} (${cairn?.open_tasks ?? 0} open task(s)).`, "ok");
      renderLaunchSheet();
    });
    document.querySelectorAll("[data-edit-tab]").forEach((b) => b.addEventListener("click", () => {
      haptic(6);
      state.editingCairn.tab = b.dataset.editTab;
      renderLaunchSheet();
    }));
    document.querySelectorAll("[data-edit-harness]").forEach((b) => b.addEventListener("click", () => {
      haptic(6);
      edit.harnessOverride = b.dataset.editHarness;
      edit.modified = true;
      renderLaunchSheet();
    }));
    const ta = document.getElementById("cairn-md-ta");
    ta?.addEventListener("input", () => {
      edit[tab] = ta.value;
      edit.modified = true;
      const updated = computeCairnStatsFromEdit(cairn || { id, repo, slug, summary: "", gates: {} }, edit);
      const pill = bodyEl.querySelector(".cairn-editor-head .pill");
      if (pill) {
        pill.className = `pill ${updated.gates.valid ? "pill-ok" : "pill-danger"}`;
        pill.textContent = `P:${updated.gates.proposal ? "✓" : "✕"} D:${updated.gates.design ? "✓" : "✕"} T:${updated.gates.tasks ? "✓" : "✕"}`;
      }
      const fStat = footEl.querySelector(".mono");
      if (fStat) fStat.textContent = updated.gates.valid ? `GATES OK · ${updated.open_tasks} OPEN` : "BLOCKED · MISSING GATE";
    });
    return;
  }

  // Multi-repo counts & filter bar
  const repoCounts = new Map();
  cairns.forEach((c) => repoCounts.set(c.repo, (repoCounts.get(c.repo) || 0) + 1));
  const repos = Array.from(repoCounts.keys());
  if (state.launchRepoFilter !== "all" && !repoCounts.has(state.launchRepoFilter) && repos.length) {
    state.launchRepoFilter = repos[0];
  }
  const visibleCairns = state.launchRepoFilter === "all"
    ? cairns
    : cairns.filter((c) => c.repo === state.launchRepoFilter);

  const picked = orderedPickedCairns();
  const pickedSet = new Set(state.launchOrder);
  const pickedVisible = picked.filter((c) => state.launchRepoFilter === "all" || c.repo === state.launchRepoFilter);
  const unselectedVisible = visibleCairns.filter((c) => !pickedSet.has(c.id));
  const orderedList = [...pickedVisible, ...unselectedVisible];

  const invalidPicked = picked.filter((c) => !c.gates?.valid);
  const kilnClaimConflict = (state.live.claims || []).find((c) =>
    String(c.scope?.target?.repository || "").toLowerCase() === "onixresearch/kiln" && c.scope?.path === "whole",
  );

  const repoBarHtml = `
    <div class="repo-filter-bar" role="tablist" aria-label="Filter Cairns by repository">
      <button class="repo-chip ${state.launchRepoFilter === "all" ? "active" : ""}" data-repo-filter="all">All (${cairns.length})</button>
      ${repos.map((r) => `<button class="repo-chip ${state.launchRepoFilter === r ? "active" : ""}" data-repo-filter="${esc(r)}">${esc(r)} (${repoCounts.get(r)})</button>`).join("")}
    </div>
  `;

  const listHtml = orderedList.map((c) => {
    const rankIdx = state.launchOrder.indexOf(c.id);
    const isPicked = rankIdx !== -1;
    const gatePill = !c.gates?.valid
      ? `<span class="pill pill-danger">Needs Gate</span>`
      : c.open_tasks > 0
        ? `<span class="pill pill-ok">Gates OK · ${c.open_tasks} open</span>`
        : `<span class="pill">Gates OK · ${c.done_tasks}/${c.total_tasks} done</span>`;
    const repoPill = `<span class="pill">${esc(c.repo)}</span>`;
    const overridePill = c.harnessOverride ? `<span class="pill pill-accent">${esc(HARNESS_PROFILES[c.harnessOverride]?.label || c.harnessOverride)}</span>` : "";
    const editedPill = c.edited ? `<span class="pill pill-warn">Edited</span>` : "";

    return `
      <div class="cairn-pick-card ${isPicked ? "picked" : ""} ${!c.gates?.valid ? "gate-blocked" : ""}" ${isPicked ? `draggable="true" data-drag-id="${esc(c.id)}"` : ""}>
        <div class="cairn-card-top" data-toggle-cairn="${esc(c.id)}">
          <span class="cairn-rank">${isPicked ? String(rankIdx + 1).padStart(2, "0") : "+"}</span>
          <div style="flex:1;min-width:0">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:6px;flex-wrap:wrap">
              <strong class="mono" style="font-size:12.5px">${esc(c.slug)}</strong>
              <div style="display:flex;gap:4px;flex-wrap:wrap">${repoPill}${overridePill}${editedPill}${gatePill}</div>
            </div>
            <div class="muted" style="font-size:12px;margin-top:2px">${esc(c.summary)}</div>
            <div class="dim mono" style="font-size:10.5px;margin-top:3px">repo: ${esc(c.repository)} · P:${c.gates?.proposal ? "✓" : "✕"} D:${c.gates?.design ? "✓" : "✕"} T:${c.gates?.tasks ? "✓" : "✕"}</div>
          </div>
        </div>
        <div class="cairn-card-actions">
          ${isPicked ? `
            <div class="order-btns" aria-label="Reorder ${esc(c.slug)}">
              <button class="order-btn" data-move-id="${esc(c.id)}" data-move-delta="-1" ${rankIdx === 0 ? "disabled" : ""} title="Move up">↑</button>
              <button class="order-btn" data-move-id="${esc(c.id)}" data-move-delta="1" ${rankIdx === picked.length - 1 ? "disabled" : ""} title="Move down">↓</button>
            </div>
          ` : `<span class="dim mono" style="font-size:10.5px">Tap card to add to wave</span>`}
          <button class="btn-sm btn-ghost" data-edit-cairn="${esc(c.id)}">Edit P/D/T</button>
        </div>
      </div>
    `;
  }).join("");

  const topologyDiagram = picked.length
    ? state.launchTopology === "parallel"
      ? `admit -> [ ${picked.map((c, i) => `${i + 1}:${c.id}`).join(" | ")} ] -> integration_gate`
      : `admit -> ${picked.map((c, i) => `${i + 1}:${c.id}`).join(" -> ")} -> integration_gate`
    : "Select 1 or more Cairns above to compose a Lattice wave.";

  const targetRepo = state.launchRepoFilter === "all" ? "kiln" : state.launchRepoFilter;

  document.getElementById("launch-body").innerHTML = `
    <div style="display:flex;align-items:center;justify-content:space-between;gap:8px">
      <span class="kv-item-k">Cairns · ${picked.length} Ordered / ${cairns.length} Across ${repos.length} Repos</span>
      <div style="display:flex;gap:6px">
        <button class="btn-sm btn-ghost" id="btn-pick-ready">Select Valid</button>
        <button class="btn-sm btn-ghost" id="btn-pick-clear">Clear</button>
      </div>
    </div>

    ${repoBarHtml}

    <form class="new-cairn-form" id="new-cairn-form">
      <input name="prompt" type="text" placeholder="Prompt or slug → synthesize Cairn in ${esc(targetRepo)}…">
      <button class="btn-sm btn-primary" type="submit">+ Synthesize</button>
    </form>

    <div class="cairn-pick-list">${listHtml || `<div class="muted">No local .cairn/changes found for ${esc(state.launchRepoFilter)}.</div>`}</div>

    <div>
      <div class="kv-item-k" style="margin-bottom:5px">Wave Topology (Honors 01, 02, … Order)</div>
      <div class="seg-group">
        <button class="seg-btn ${state.launchTopology === "parallel" ? "active" : ""}" data-set-topo="parallel">Parallel Wave</button>
        <button class="seg-btn ${state.launchTopology === "stacked" ? "active" : ""}" data-set-topo="stacked">Stacked / Serial</button>
      </div>
    </div>

    <div>
      <div class="kv-item-k" style="margin-bottom:5px">Default Agent Harness</div>
      <div class="seg-group">
        <button class="seg-btn ${state.launchProfile === "omp" ? "active" : ""}" data-set-prof="omp">OMP</button>
        <button class="seg-btn ${state.launchProfile === "agy" ? "active" : ""}" data-set-prof="agy">AGY</button>
        <button class="seg-btn ${state.launchProfile === "animus" ? "active" : ""}" data-set-prof="animus">Animus</button>
      </div>
      <div class="muted" style="font-size:11.5px;margin-top:5px">${esc((HARNESS_PROFILES[state.launchProfile] || HARNESS_PROFILES.omp).hint)}</div>
    </div>

    <div>
      <div class="kv-item-k" style="margin-bottom:5px">Bounded Concurrency</div>
      <div class="seg-group">
        ${[1, 2, 4].map((n) => `<button class="seg-btn ${state.launchConcurrency === n ? "active" : ""}" data-set-conc="${n}">Max ${n} Slot${n === 1 ? "" : "s"}</button>`).join("")}
      </div>
    </div>

    <div class="preflight-box">
      <div class="kv-item-k">Fail-Closed Preflight &amp; Lattice DAG Preview</div>
      <div class="mono" style="font-size:11.5px;word-break:break-word">${esc(topologyDiagram)}</div>
      ${invalidPicked.length ? `<div class="pill pill-danger">Blocked: ${invalidPicked.map((c) => c.id).join(", ")} missing proposal/design/tasks</div>` : ""}
      ${kilnClaimConflict ? `<div class="pill pill-warn">Active whole-repo claim by ${esc(kilnClaimConflict.holder?.tool)}@${esc(kilnClaimConflict.holder?.host)} (fence ${kilnClaimConflict.fence})</div>` : `<div class="dim mono" style="font-size:11px">Claims check: 0 whole-repo overlaps · Effects: Build, Test, Agent (no ambient credentials)</div>`}
    </div>
  `;

  const activeHarness = HARNESS_PROFILES[state.launchProfile] || HARNESS_PROFILES.omp;
  const canIgnite = picked.length > 0 && invalidPicked.length === 0 && !isStale();
  document.getElementById("launch-footer").innerHTML = `
    <div style="min-width:0">
      <div class="mono" style="font-weight:700;font-size:12px">${picked.length} CAIRN${picked.length === 1 ? "" : "S"} · ${activeHarness.label.toUpperCase()} · ${state.launchTopology.toUpperCase()}</div>
      <div class="muted" style="font-size:11px">${isStale() ? "Blocked: snapshot stale" : invalidPicked.length ? "Fix missing gates first" : `Max ${state.launchConcurrency} concurrent · Dry-run`}</div>
    </div>
    <button class="btn-md btn-primary" id="btn-ignite-wave" ${canIgnite ? "" : "disabled"}>
      Ignite ${picked.length || ""} Cairn${picked.length === 1 ? "" : "s"}
    </button>
  `;

  document.querySelectorAll("[data-repo-filter]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(6);
      state.launchRepoFilter = b.dataset.repoFilter;
      renderLaunchSheet();
    });
  });

  document.querySelectorAll("[data-toggle-cairn]").forEach((el) => {
    el.addEventListener("click", () => {
      haptic(6);
      const id = el.dataset.toggleCairn;
      if (state.launchOrder.includes(id)) {
        state.launchOrder = state.launchOrder.filter((s) => s !== id);
      } else {
        state.launchOrder = [...state.launchOrder, id];
      }
      renderLaunchSheet();
    });
  });
  document.querySelectorAll("[data-move-id]").forEach((b) => {
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      moveLaunchOrder(b.dataset.moveId, Number(b.dataset.moveDelta));
    });
  });
  document.querySelectorAll("[data-edit-cairn]").forEach((b) => {
    b.addEventListener("click", (e) => {
      e.stopPropagation();
      openCairnEditor(b.dataset.editCairn);
    });
  });

  // Desktop drag-and-drop reordering across selected Cairn cards
  let dragId = null;
  document.querySelectorAll("[data-drag-id]").forEach((card) => {
    card.addEventListener("dragstart", () => { dragId = card.dataset.dragId; });
    card.addEventListener("dragover", (e) => { e.preventDefault(); card.classList.add("drag-over"); });
    card.addEventListener("dragleave", () => card.classList.remove("drag-over"));
    card.addEventListener("drop", (e) => {
      e.preventDefault();
      card.classList.remove("drag-over");
      const target = card.dataset.dragId;
      if (!dragId || dragId === target) return;
      const from = state.launchOrder.indexOf(dragId);
      const to = state.launchOrder.indexOf(target);
      if (from === -1 || to === -1) return;
      const copy = [...state.launchOrder];
      const [moved] = copy.splice(from, 1);
      copy.splice(to, 0, moved);
      state.launchOrder = copy;
      renderLaunchSheet();
    });
  });

  document.getElementById("btn-pick-ready")?.addEventListener("click", () => {
    haptic(6);
    state.launchOrder = visibleCairns.filter((c) => c.gates?.valid).map((c) => c.id);
    renderLaunchSheet();
  });
  document.getElementById("btn-pick-clear")?.addEventListener("click", () => {
    haptic(6);
    state.launchOrder = [];
    renderLaunchSheet();
  });
  document.getElementById("new-cairn-form")?.addEventListener("submit", (e) => {
    e.preventDefault();
    const inp = e.target.querySelector("input");
    const text = inp.value.trim();
    if (!text) return;
    const slug = text.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 36);
    if (!slug) return;
    const id = `${targetRepo}/${slug}`;
    haptic(8);
    if (!allCairns().some((c) => c.id === id)) {
      state.draftCairns.unshift({
        id,
        repo: targetRepo,
        repository: `OnixResearch/${targetRepo}`,
        slug,
        workflow_profile: (HARNESS_PROFILES[state.launchProfile] || HARNESS_PROFILES.omp).id,
        summary: text.includes(" ") ? text : `Synthesized Cairn package in OnixResearch/${targetRepo}`,
        gates: { proposal: true, design: true, tasks: true, valid: true },
        open_tasks: 2,
        done_tasks: 0,
        total_tasks: 2,
      });
      state.cairnEdits.set(id, {
        proposal: `# Proposal: ${slug}\n\n${text}\n`,
        design: `# Design: ${slug}\n\nPreserve pure core vs thin shell split in OnixResearch/${targetRepo}; fail closed on stale revisions.\n`,
        tasks: `# Tasks: ${slug}\n\n- [ ] Implement ${slug} core changes\n- [ ] Add positive and negative conformance tests\n`,
        harnessOverride: "",
        modified: true,
      });
    }
    if (!state.launchOrder.includes(id)) state.launchOrder = [id, ...state.launchOrder];
    inp.value = "";
    toast("Cairn Synthesized (Session)", `Created ${id} with proposal, design & tasks.`, "ok");
    renderLaunchSheet();
  });
  document.querySelectorAll("[data-set-topo]").forEach((b) => b.addEventListener("click", () => { haptic(6); state.launchTopology = b.dataset.setTopo; renderLaunchSheet(); }));
  document.querySelectorAll("[data-set-prof]").forEach((b) => b.addEventListener("click", () => { haptic(6); state.launchProfile = b.dataset.setProf; renderLaunchSheet(); }));
  document.querySelectorAll("[data-set-conc]").forEach((b) => b.addEventListener("click", () => { haptic(6); state.launchConcurrency = Number(b.dataset.setConc); renderLaunchSheet(); }));
  document.getElementById("btn-ignite-wave")?.addEventListener("click", () => igniteCairnWave());
}

// ─── Stage 6: Environment Deploy Helper ───
function deployEnvironment(envId) {
  if (isStale()) {
    toast("Blocked Fail-Closed", "Snapshot stale (>30s). Re-sync before deploying.", "blocked");
    return;
  }
  const env = state.environments.find((x) => x.id === envId);
  if (!env || !env.pendingRev || env.deploying) return;
  haptic(14);
  env.deploying = true;
  renderAll();
  toast(`Deploying ${env.pendingRev} → ${env.id}`, "Running Build → Switch → kiln-factory-smoke (dry-run)…", "ok");
  setTimeout(() => {
    env.prevRev = env.liveRev;
    env.liveRev = env.pendingRev;
    env.pendingRev = null;
    env.smoke = "pass";
    env.deploying = false;
    toast(`Deployed ${env.liveRev} on ${env.id}`, "ALL KILN FACTORY CHECKS PASSED (5/5 units).", "ok");
    renderAll();
  }, 650);
}

// ─── Stage 5: Review & Land Sheet (jj Stack + Independent Verifier + Exact-Revision Land) ───
function renderReviewSheet() {
  const ov = document.getElementById("review-overlay");
  ov.hidden = !state.reviewSheet;
  if (!state.reviewSheet) return;

  const run = allRuns().find((r) => r.id === state.reviewSheet.runId) || currentRun();
  if (!run) { ov.hidden = true; return; }

  const landed = state.reviewLanded.has(run.id);
  const targetMoved = state.reviewTargetMoved && !landed;
  const revShort = shortHex(run.source_revision || "8af75aea", 8).replace("…", "");
  const comments = state.reviewComments.get(run.id) || [];
  const hunks = run.diffHunks || [
    {
      file: `crates/${run.project_id}/src/lib.rs`,
      summary: "Exact-revision candidate changes",
      lines: [
        { kind: "ctx", text: "// Verified candidate bound to exact revision" },
        { kind: "add", text: "+ pub fn exact_revision_gate() -> bool { true }" },
      ],
    },
  ];
  const jjStack = [
    { change: "wluvkrsk", commit: revShort, msg: `feat(${run.project_id}): ${run.title}`, state: targetMoved ? "Stale" : landed ? "Landed" : "Verified" },
    { change: "pxuyvrvl", commit: "40ce85d7", msg: "fix(kiln-web-service): Phase 0 smoke & live deploy base", state: "Base" },
  ];

  document.getElementById("review-kicker").textContent = `Code Review · OnixResearch/kiln → github/main`;
  document.getElementById("review-title").textContent = `${run.title} (${revShort})`;

  const body = document.getElementById("review-body");
  body.innerHTML = `
    <div class="preflight-box" style="border-color:${targetMoved ? "var(--danger)" : landed ? "var(--ok)" : "var(--frame)"}">
      <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
        <span class="kv-item-k">Exact-Revision Target Binding</span>
        <span class="pill ${targetMoved ? "pill-danger" : landed ? "pill-ok" : "pill-ok"}">${targetMoved ? "STALE CANDIDATE · REBASE REQUIRED" : landed ? "LANDED ON GITHUB/MAIN" : "EXACT-REVISION BOUND"}</span>
      </div>
      <div class="mono" style="font-size:11.5px">
        candidate=${esc(revShort)} · target=github/main@${targetMoved ? "9c04bb12 (MOVED!)" : "40ce85d7"} · tree=${esc(shortHex(run.canonical_tree, 16))}
      </div>
      <div style="display:flex;gap:6px;flex-wrap:wrap">
        ${targetMoved
          ? `<button class="btn-sm btn-primary" id="btn-rev-rebase" ${isStale() ? "disabled" : ""}>Rebase Stack (jj rebase)</button>`
          : !landed ? `<button class="btn-sm btn-ghost" id="btn-rev-move-target">Simulate Target Moved</button>` : ""}
        <button class="btn-sm btn-danger" id="btn-rev-revert" ${isStale() ? "disabled" : ""}>Revert Change</button>
      </div>
    </div>

    <div>
      <div class="kv-item-k" style="margin-bottom:6px">jj Candidate Change Stack</div>
      <div class="jj-stack-list">
        ${jjStack.map((c) => `
          <div class="jj-change-row">
            <div>
              <div class="mono" style="font-weight:700;font-size:12px">${esc(c.change)} · ${esc(c.commit)}</div>
              <div class="muted" style="font-size:12px;margin-top:2px">${esc(c.msg)}</div>
            </div>
            <span class="pill ${c.state === "Stale" ? "pill-danger" : c.state === "Verified" || c.state === "Landed" ? "pill-ok" : ""}">${esc(c.state)}</span>
          </div>
        `).join("")}
      </div>
    </div>

    <div class="kv-stack">
      <div>
        <div class="kv-item-k">Implementer Claim (Animus / OMP)</div>
        <div class="kv-item-v">8/8 unit tests + <code>--no-default-features</code> reported green on ${esc(revShort)}</div>
      </div>
      <div>
        <div class="kv-item-k">Independent Verifier Verdict (Separate Identity)</div>
        <div class="kv-item-v">
          <span class="pill ${targetMoved ? "pill-danger" : "pill-ok"}">${targetMoved ? "INVALIDATED · TARGET MOVED" : "VERIFIED · 0 CLIPPY · 0 UNSAFE"}</span>
          <span class="muted" style="margin-left:6px;font-size:12px">observation-only review · merge authority stays in GitHub/Radicle shell</span>
        </div>
      </div>
    </div>

    ${(() => {
      const egConflict = state.reviewEgglogMode === "conflict" && !landed;
      const egRefactor = state.reviewEgglogMode === "refactor_eq";
      const egPillCls = targetMoved || egConflict ? "pill-danger" : "pill-ok";
      const egPillText = targetMoved
        ? "STALE · RE-SATURATE REQUIRED"
        : egConflict
          ? "COUNTEREXAMPLE · SEMANTIC CONFLICT"
          : egRefactor
            ? "VERIFIED · WORKFLOW EQUIVALENT"
            : "VERIFIED · 4-VERSION QUARTET";
      const egDetail = egConflict
        ? "counterexample=[dropped_variant_b:retry_budget] · quartet=(O, A, B, M) · rounds=3 · eclasses=41 · enodes=104"
        : egRefactor
          ? "mode=workflow_equivalence · De Morgan + depends_on set canonicalization · rounds=4 · eclasses=29 · enodes=74 · rules=19"
          : "mode=semantic_merge_quartet · quartet=(O, A, B, M) · rounds=4 · eclasses=38 · enodes=92 · rules=27 · proof=b3:e84f19c2a01b";
      return `
        <div class="preflight-box" style="border-color:${egConflict ? "var(--danger)" : "var(--frame)"}">
          <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
            <span class="kv-item-k">Egglog Formal Proof · ProofBackend::Egglog</span>
            <span class="pill ${egPillCls}">${egPillText}</span>
          </div>
          <div class="mono" style="font-size:11px;word-break:break-word">${egDetail}</div>
          <div class="dim" style="font-size:11px">kiln.egglog-proof-receipt.v1 · bounded saturation proves algebraic equivalence only; never replaces execution tests.</div>
          <div style="display:flex;gap:6px;flex-wrap:wrap">
            <button class="btn-sm ${egConflict ? "btn-primary" : "btn-ghost"}" id="btn-eg-conflict">${egConflict ? "Resolve Conflict (Re-Verify)" : "Simulate Semantic Conflict"}</button>
            <button class="btn-sm ${egRefactor ? "btn-primary" : "btn-ghost"}" id="btn-eg-refactor">Verify Nickel Equivalence</button>
          </div>
        </div>
      `;
    })()}

    <div>
      <div class="kv-item-k" style="margin-bottom:6px">Diff Hunks &amp; Line Suggestions</div>
      <div class="diff-hunks">
        ${hunks.map((h, i) => {
          const sKey = `${run.id}:${i}`;
          const applied = state.reviewAppliedSuggestions.has(sKey);
          return `
            <div class="hunk-card">
              <div class="hunk-head">
                <span class="mono" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(h.file)}</span>
                <button class="btn-sm ${applied ? "btn-primary" : "btn-ghost"}" data-apply-sugg="${esc(sKey)}" ${applied || isStale() ? "disabled" : ""}>${applied ? "Suggestion Applied ✓" : "Apply Suggestion"}</button>
              </div>
              <pre class="hunk-code mono">${h.lines.map((l) => `<div class="hunk-line hunk-${l.kind}">${esc(l.text)}</div>`).join("")}</pre>
            </div>
          `;
        }).join("")}
      </div>
    </div>

    <div>
      <div class="kv-item-k" style="margin-bottom:6px">Review Comments · ${comments.length}</div>
      ${comments.map((cm) => `
        <div class="review-comment-item">
          <div style="display:flex;justify-content:space-between;gap:8px">
            <strong class="mono" style="font-size:11.5px">${esc(cm.file)}</strong>
            <span class="dim mono" style="font-size:11px">${esc(cm.at)}</span>
          </div>
          <div style="margin-top:4px">${esc(cm.text)}</div>
        </div>
      `).join("")}
      <form class="steer-form" id="review-comment-form" style="margin-top:6px">
        <input class="steer-input" name="comment" type="text" placeholder="Add review comment or request change…" ${isStale() ? "disabled" : ""}>
        <button class="btn-sm btn-ghost" type="submit" ${isStale() ? "disabled" : ""}>Comment</button>
      </form>
    </div>
  `;

  const egBlocked = state.reviewEgglogMode === "conflict" && !landed;
  const canLand = !targetMoved && !egBlocked && !landed && !isStale();
  document.getElementById("review-footer").innerHTML = `
    <div style="min-width:0">
      <div class="mono" style="font-weight:700;font-size:12px">${landed ? `LANDED · READY ON BRITTON-DESKTOP` : targetMoved ? "BLOCKED · TARGET MOVED" : egBlocked ? "BLOCKED · EGGLOG COUNTEREXAMPLE" : `READY TO LAND · ${revShort}`}</div>
      <div class="muted" style="font-size:11px">${landed ? "Queued for smoke-verified deploy in Activity" : "Merge authority delegated to GitHub/Radicle shell"}</div>
    </div>
    ${landed
      ? `<button class="btn-md btn-primary" id="btn-rev-goto-deploy">Deploy →</button>`
      : `<button class="btn-md btn-primary" id="btn-rev-land" ${canLand ? "" : "disabled"}>Land Exact Revision</button>`}
  `;

  document.getElementById("btn-eg-conflict")?.addEventListener("click", () => {
    haptic(10);
    if (state.reviewEgglogMode === "conflict") {
      state.reviewEgglogMode = "verified";
      toast("Egglog Quartet Re-Verified", "4-version semantic merge (O, A, B, M) saturated in 4 rounds · 0 counterexamples.", "ok");
    } else {
      state.reviewEgglogMode = "conflict";
      toast("Egglog Counterexample", "Semantic conflict: dropped_variant_b:retry_budget — Land blocked fail-closed.", "blocked");
    }
    renderReviewSheet();
  });
  document.getElementById("btn-eg-refactor")?.addEventListener("click", () => {
    haptic(8);
    state.reviewEgglogMode = state.reviewEgglogMode === "refactor_eq" ? "verified" : "refactor_eq";
    toast("Egglog Workflow Equivalence", "Proved Nickel workflow refactor equivalent (De Morgan + depends_on set canonicalization).", "ok");
    renderReviewSheet();
  });

  document.getElementById("btn-rev-move-target")?.addEventListener("click", () => {
    haptic(10);
    state.reviewTargetMoved = true;
    toast("Target Branch Moved", "github/main advanced to 9c04bb12. Green gate invalidated fail-closed.", "blocked");
    renderReviewSheet();
  });
  document.getElementById("btn-rev-rebase")?.addEventListener("click", () => {
    haptic(12);
    state.reviewTargetMoved = false;
    toast("Stack Rebased & Re-Verified (Dry-Run)", `jj rebase onto 9c04bb12 · new candidate ${revShort} green.`, "ok");
    renderReviewSheet();
  });
  document.getElementById("btn-rev-revert")?.addEventListener("click", () => {
    haptic(10);
    state.tier3 = {
      title: `Revert ${revShort} (${run.project_id})`,
      desc: `Creates a clean jj backout commit on github/main for ${run.title}.`,
      onCommit: (reason) => {
        state.reviewLanded.delete(run.id);
        toast(`Reverted ${revShort} (Dry-Run)`, `Recorded backout change · Reason: "${reason}"`, "ok");
        renderAll();
      },
    };
    renderTier3();
  });
  document.querySelectorAll("[data-apply-sugg]").forEach((b) => {
    b.addEventListener("click", () => {
      haptic(8);
      state.reviewAppliedSuggestions.add(b.dataset.applySugg);
      toast("Suggestion Applied (Dry-Run)", "Updated jj working copy & scheduled exact-revision re-check.", "ok");
      renderReviewSheet();
    });
  });
  document.getElementById("review-comment-form")?.addEventListener("submit", (e) => {
    e.preventDefault();
    const inp = e.target.querySelector("input");
    const text = inp.value.trim();
    if (!text) return;
    haptic(8);
    const list = state.reviewComments.get(run.id) || [];
    list.push({ file: hunks[0]?.file || "review", text, at: "just now" });
    state.reviewComments.set(run.id, list);
    inp.value = "";
    toast("Review Comment Recorded", text, "ok");
    renderReviewSheet();
  });
  document.getElementById("btn-rev-land")?.addEventListener("click", () => {
    haptic(16);
    state.reviewLanded.add(run.id);
    const desk = state.environments.find((e) => e.id === "britton-desktop");
    if (desk) desk.pendingRev = revShort;
    toast(`Landed ${revShort} via GitHub Shell (Dry-Run)`, "Queued onto britton-desktop (kiln.blr.dev) for 1-tap Deploy.", "ok");
    renderAll();
  });
  document.getElementById("btn-rev-goto-deploy")?.addEventListener("click", () => {
    haptic(8);
    state.reviewSheet = null;
    renderReviewSheet();
    switchTab("activity");
  });
}

// ─── Stage 3: Live herdr Session Peek Sheet ───
function openSessionForRun(runId) {
  const run = allRuns().find((r) => r.id === runId) || currentRun();
  if (!run) return;
  const activeNode = run.nodes.find((n) => n.state === "Running") || run.nodes[0];
  const baseLines = (activeNode?.logs?.text || `[00:00.10] session attached to ${run.title}`).split("\n");
  state.sessionSheet = {
    id: `run:${run.id}`,
    title: `${run.project_id} · ${activeNode?.id || "worker"}`,
    harness: activeNode?.authority?.profile || "animus_implementation",
    machine: activeNode?.authority?.machine || "aspen3-kiln",
    cursor: activeNode?.logs?.cursor || "0..65536",
    gap: Boolean(activeNode?.logs?.gap),
    interrupted: false,
    lines: [
      `herdr attach --session ${run.id} --machine ${activeNode?.authority?.machine || "aspen3-kiln"}`,
      ...baseLines,
      `[live] waiting for operator steer or next tool call…`,
    ],
  };
  renderSessionSheet();
}

function openSessionForClaim(claimId) {
  const claim = (state.live.claims || []).find((c) => c.identity === claimId);
  if (!claim) return;
  const scope = claim.scope?.target?.repository || claim.scope?.target?.machine || "workspace";
  state.sessionSheet = {
    id: `claim:${claim.identity}`,
    title: `${scope} (${claim.holder?.tool || "agent"})`,
    harness: claim.holder?.tool || "omp",
    machine: claim.holder?.host || "britton-desktop",
    cursor: "1024..65536",
    gap: false,
    interrupted: false,
    lines: [
      `herdr attach --claim ${shortHex(claim.identity, 14)} --fence ${claim.fence}`,
      `[holder] ${claim.holder?.tool || "agent"} on ${claim.holder?.host || "host"} (${claim.holder?.session || "session"})`,
      `[purpose] ${claim.purpose || "active lease"}`,
      `[live] streaming stdout/stderr (bounded 64 KiB ring)…`,
    ],
  };
  renderSessionSheet();
}

function renderSessionSheet() {
  const ov = document.getElementById("session-overlay");
  ov.hidden = !state.sessionSheet;
  if (!state.sessionSheet) return;

  const s = state.sessionSheet;
  document.getElementById("session-kicker").textContent = `herdr · ${s.machine} · ${s.harness}`;
  document.getElementById("session-title").textContent = s.title;

  const body = document.getElementById("session-body");
  body.innerHTML = `
    <div style="display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap">
      <div style="display:flex;gap:6px;flex-wrap:wrap">
        <span class="pill ${s.interrupted ? "pill-warn" : "pill-running"}">${s.interrupted ? "INTERRUPTED · READY FOR STEER" : "STREAMING LIVE"}</span>
        <span class="pill">cursor ${esc(s.cursor)}</span>
      </div>
      <button class="btn-sm btn-ghost" id="btn-sess-move" ${isStale() ? "disabled" : ""}>Move → ${s.machine.includes("aspen3") ? "britton-desktop" : "aspen3-kiln"}</button>
    </div>

    ${s.gap ? `<div class="boundary-flag">⚠ EXPLICIT BOUNDARY: GAP BEFORE CURSOR · STREAM TRUNCATED AT 64 KiB</div>` : ""}

    <pre class="herdr-term mono" id="herdr-term">${esc(s.lines.join("\n"))}</pre>

    <form class="steer-form" id="session-steer-form">
      <input class="steer-input" name="msg" type="text" placeholder="Inject live steering line into session…" ${isStale() ? "disabled" : ""}>
      <button class="btn-sm btn-primary" type="submit" ${isStale() ? "disabled" : ""}>Send Steer</button>
    </form>
  `;

  document.getElementById("session-footer").innerHTML = `
    <div style="min-width:0">
      <div class="mono" style="font-weight:700;font-size:12px">${esc(s.machine.toUpperCase())} · ${esc(s.harness)}</div>
      <div class="muted" style="font-size:11px">Bounded log ring · explicit cursor · dry-run safe</div>
    </div>
    <button class="btn-md ${s.interrupted ? "btn-primary" : "btn-danger"}" id="btn-sess-interrupt" ${isStale() ? "disabled" : ""}>
      ${s.interrupted ? "Resume Session" : "Interrupt (SIGINT)"}
    </button>
  `;

  const term = document.getElementById("herdr-term");
  if (term) term.scrollTop = term.scrollHeight;

  document.getElementById("btn-sess-interrupt")?.addEventListener("click", () => {
    haptic(12);
    s.interrupted = !s.interrupted;
    s.lines.push(s.interrupted ? `[operator] SIGINT sent — worker paused at safe tool boundary.` : `[operator] resumed worker loop on ${s.machine}.`);
    toast(s.interrupted ? "Session Interrupted (Dry-Run)" : "Session Resumed (Dry-Run)", s.title, s.interrupted ? "unknown" : "ok");
    renderSessionSheet();
  });

  document.getElementById("btn-sess-move")?.addEventListener("click", () => {
    haptic(10);
    const nextHost = s.machine.includes("aspen3") ? "britton-desktop" : "aspen3-kiln";
    s.lines.push(`[fleet] migrating session lease ${s.machine} → ${nextHost} (exact revision preserved)…`);
    s.machine = nextHost;
    toast("Machine Handoff Queued (Dry-Run)", `Migrated ${s.title} to ${nextHost}.`, "ok");
    renderSessionSheet();
  });

  document.getElementById("session-steer-form")?.addEventListener("submit", (e) => {
    e.preventDefault();
    const inp = e.target.querySelector("input");
    const msg = inp.value.trim();
    if (!msg) return;
    haptic(10);
    s.lines.push(`[steer → agent] ${msg}`);
    s.lines.push(`[agent ack] received operator steer; adjusting active step.`);
    inp.value = "";
    toast("Steer Delivered to Session (Dry-Run)", msg, "ok");
    renderSessionSheet();
  });
}

function renderCmdSheet() {
  const ov = document.getElementById("cmd-overlay");
  ov.hidden = !state.cmdOpen;
  if (!state.cmdOpen) return;
  const cmds = [
    { t: "Kick Off a Set of Cairns (Multi-Repo Wave Launcher)", s: "Select .cairn/changes across kiln, animus, aspen… & ignite", run: () => { state.launchOpen = true; renderLaunchSheet(); } },
    { t: "Review & Land Active jj Stack", s: "Independent verifier, target-moved fail-closed check & exact-revision merge", run: () => { state.reviewSheet = { runId: currentRun()?.id || "lab-lattice-multi-01" }; renderReviewSheet(); } },
    { t: "Peek Live herdr Agent Session", s: "Live #050505 terminal stream, SIGINT interrupt, steer & machine handoff", run: () => openSessionForRun(currentRun()?.id || "lab-lattice-multi-01") },
    { t: "Go to Now (Triage & Workstreams)", s: "Decisions, active Lattice flows & quick steer", run: () => switchTab("now") },
    { t: "Go to Graph (Spatial Lattice DAG)", s: "Interactive cubic-bezier execution graph", run: () => switchTab("graph") },
    { t: "Go to Activity (Environments, Deploy & Fleet)", s: "Promote revisions, smoke checks, rollback & active claims", run: () => switchTab("activity") },
    { t: "Inspect policy_audit Choregraph Authority", s: "See exact AuthorityUnavailable grant tuple", run: () => { state.detailSheet = { type: "node", runId: "lab-lattice-multi-01", nodeId: "policy_audit", subtab: "authority" }; renderDetailSheet(); } },
    { t: "Edit Non-Publishing Nickel Workflow Draft", s: "lattice.source-edit.v1 live diff", run: () => { state.detailSheet = { type: "node", runId: "lab-lattice-multi-01", nodeId: "agent_synth", subtab: "nickel" }; renderDetailSheet(); } },
    { t: "Select All Live Claims (Batch Renew Demo)", s: "Triggers Tier-2b promotion in Helix dock", run: () => {
      state.selected.clear();
      (state.live.claims || []).forEach((c) => {
        const sc = c.scope?.target?.repository || c.scope?.target?.machine || "claim";
        state.selected.set(`claim:${c.identity}`, { key: `claim:${c.identity}`, kind: "claim", id: c.identity, label: sc, state: c.state, fence: c.fence });
      });
      renderAll();
    }},
    { t: "Toggle Stale (>30s) Fail-Closed Guard", s: "Locks steering and mutations immediately", run: () => { state.simulateStale = !state.simulateStale; renderAll(); } },
    { t: "Switch Theme (Dark Atelier / Warm Paper)", s: "Updates status bar theme-color too", run: () => toggleTheme() },
  ];
  const q = state.cmdQuery.trim().toLowerCase();
  const filtered = cmds.filter((c) => !q || `${c.t} ${c.s}`.toLowerCase().includes(q));
  const list = document.getElementById("cmd-list");
  list.innerHTML = filtered.map((c, i) => `
    <button class="ctrl-row" data-run-cmd="${i}">
      <div><div class="ctrl-title">${esc(c.t)}</div><div class="ctrl-sub">${esc(c.s)}</div></div>
      <span class="pill">Run</span>
    </button>
  `).join("") || `<div class="muted" style="padding:12px">No matching commands</div>`;
  list.querySelectorAll("[data-run-cmd]").forEach((b) => {
    b.addEventListener("click", () => {
      const cmd = filtered[Number(b.dataset.runCmd)];
      state.cmdOpen = false;
      renderCmdSheet();
      cmd?.run();
    });
  });
}

function renderTier3() {
  const ov = document.getElementById("tier3-overlay");
  ov.hidden = !state.tier3;
  if (!state.tier3) return;
  document.getElementById("tier3-title").textContent = state.tier3.title;
  document.getElementById("tier3-desc").textContent = state.tier3.desc;
  const inp = document.getElementById("tier3-reason");
  inp.value = "";
  document.getElementById("tier3-commit").disabled = true;
  inp.focus();
}

// ─── Chrome State & Navigation ───
const TAB_ORDER = ["now", "graph", "activity"];

function switchTab(tab) {
  if (!isPhone()) {
    state.desktopLayout = tab === "activity" ? "activity" : tab === "graph" ? "studio" : "cockpit";
    document.querySelectorAll("[data-layout]").forEach((b) => b.classList.toggle("active", b.dataset.layout === state.desktopLayout));
    renderAll();
    return;
  }
  if (tab === state.mobileTab) return;
  const oldI = TAB_ORDER.indexOf(state.mobileTab);
  const newI = TAB_ORDER.indexOf(tab);
  state.slideDir = newI > oldI ? "slide-left" : "slide-right";
  state.mobileTab = tab;
  haptic(6);
  renderAll();
}

function applyTheme(next) {
  state.theme = next;
  if (next === "system") {
    document.documentElement.removeAttribute("data-theme");
  } else {
    document.documentElement.dataset.theme = next;
  }
  const isDark = next === "dark" || (next === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.getElementById("meta-theme-color")?.setAttribute("content", isDark ? "#0a0a0a" : "#ececec");
  renderControlsSheet();
}

function toggleTheme() {
  const order = ["light", "dark", "system"];
  const next = order[(order.indexOf(state.theme) + 1) % order.length];
  applyTheme(next);
}

function renderChrome() {
  const running = allRuns().some((r) => r.outcome === "Running" || r.phase === "active");
  document.documentElement.toggleAttribute("data-firing", running);

  const age = Math.max(0, Math.round((Date.now() - state.lastSyncedMs) / 1000));
  const stale = isStale();
  const fp = document.getElementById("fresh-pill");
  const fd = document.getElementById("fresh-dot");
  const ft = document.getElementById("fresh-text");
  fp.classList.toggle("stale", stale);
  fd.className = `dot ${stale ? "dot-danger" : "dot-ok"}`;
  ft.textContent = stale ? "Stale" : age >= 15 ? `Live · ${age}s` : "Live";
  document.getElementById("stale-strip").hidden = !stale;

  document.getElementById("query-wrap").classList.toggle("open", state.searchOpen);

  // Bottom 3-tab badges
  const nowCount = triageItems().length;
  const actCount = (state.live.claims || []).length;
  const bn = document.getElementById("badge-now");
  const ba = document.getElementById("badge-activity");
  bn.hidden = nowCount === 0; bn.textContent = String(nowCount);
  ba.hidden = actCount === 0; ba.textContent = String(actCount);
  document.querySelectorAll("[data-tab]").forEach((b) => b.classList.toggle("active", b.dataset.tab === state.mobileTab));
}

function renderAll() {
  renderChrome();
  renderWorkspace();
  renderDock();
  renderDetailSheet();
  renderLaunchSheet();
  renderReviewSheet();
  renderSessionSheet();
  renderControlsSheet();
  renderRunsSheet();
  renderCmdSheet();
}

// ─── Native Swipe-Down-to-Dismiss on ALL Sheets ───
function wireSheetDismiss(sheetId, onClose) {
  const el = document.getElementById(sheetId);
  if (!el) return;
  let sy = 0; let dy = 0; let active = false;
  el.addEventListener("touchstart", (e) => {
    if (e.touches.length !== 1) return;
    const sc = e.target.closest(".sheet-scroll");
    if (sc && sc.scrollTop > 0) return;
    sy = e.touches[0].clientY; dy = 0; active = true;
    el.style.transition = "none";
  }, { passive: true });
  el.addEventListener("touchmove", (e) => {
    if (!active) return;
    const d = e.touches[0].clientY - sy;
    if (d > 0) { dy = d; el.style.transform = `translateY(${d}px)`; }
  }, { passive: true });
  el.addEventListener("touchend", () => {
    if (!active) return;
    active = false; el.style.transition = ""; el.style.transform = "";
    if (dy > 72) { haptic(8); onClose(); }
  }, { passive: true });
}

wireSheetDismiss("review-sheet", () => { state.reviewSheet = null; renderReviewSheet(); });
wireSheetDismiss("session-sheet", () => { state.sessionSheet = null; renderSessionSheet(); });
wireSheetDismiss("launch-sheet", () => { state.launchOpen = false; renderLaunchSheet(); });
wireSheetDismiss("detail-sheet", () => { state.detailSheet = null; renderDetailSheet(); });
wireSheetDismiss("controls-sheet", () => { state.controlsOpen = false; renderControlsSheet(); });
wireSheetDismiss("runs-sheet", () => { state.runsPickerOpen = false; renderRunsSheet(); });
wireSheetDismiss("cmd-sheet", () => { state.cmdOpen = false; renderCmdSheet(); });
wireSheetDismiss("tier3-sheet", () => { state.tier3 = null; renderTier3(); });

// ─── Pull-to-Refresh + Horizontal Tab Swipe on Workspace ───
(() => {
  const ws = document.getElementById("workspace");
  const ptr = document.getElementById("ptr-bar");
  const arrow = document.getElementById("ptr-arrow");
  const lbl = document.getElementById("ptr-label");
  let sx = 0; let sy = 0; let pull = 0; let canPull = false; let canSwipeTab = false;

  ws.addEventListener("touchstart", (e) => {
    if (!isPhone() || e.touches.length !== 1) return;
    if (e.target.closest("#triage-front-card, input, textarea, pre, .ws-pipeline, .steer-chips, .machine-strip")) return;
    sx = e.touches[0].clientX; sy = e.touches[0].clientY; pull = 0;
    const sc = e.target.closest(".pane-scroll");
    canPull = !sc || sc.scrollTop <= 0;
    canSwipeTab = true;
  }, { passive: true });

  ws.addEventListener("touchmove", (e) => {
    if (!isPhone() || e.touches.length !== 1) return;
    const dx = e.touches[0].clientX - sx;
    const dy = e.touches[0].clientY - sy;
    if (Math.abs(dx) > Math.abs(dy)) { canPull = false; return; }
    if (Math.abs(dy) > 12) canSwipeTab = false;
    if (canPull && dy > 10) {
      pull = Math.min(68, Math.round(dy * 0.45));
      ptr.classList.add("pulling");
      ptr.style.height = `${pull}px`;
      const ready = pull >= 44;
      ptr.classList.toggle("ready", ready);
      lbl.textContent = ready ? "Release to sync kiln.blr.dev" : "Pull to sync kiln.blr.dev";
    }
  }, { passive: true });

  ws.addEventListener("touchend", async (e) => {
    if (!isPhone()) return;
    if (canPull && pull > 0) {
      ptr.classList.remove("pulling");
      if (pull >= 44) {
        haptic(14);
        ptr.style.height = "38px";
        ptr.classList.remove("ready");
        arrow.textContent = "↻";
        arrow.classList.add("spin");
        lbl.textContent = "Syncing live kiln.blr.dev…";
        await syncLive();
        setTimeout(() => { ptr.style.height = "0px"; arrow.classList.remove("spin"); arrow.textContent = "↓"; }, 260);
      } else {
        ptr.style.height = "0px";
        ptr.classList.remove("ready");
      }
      canPull = false; pull = 0; return;
    }
    if (canSwipeTab && e.changedTouches.length === 1) {
      const dx = e.changedTouches[0].clientX - sx;
      const dy = Math.abs(e.changedTouches[0].clientY - sy);
      if (Math.abs(dx) > 72 && dy < 44) {
        const i = TAB_ORDER.indexOf(state.mobileTab);
        if (dx < 0 && i < TAB_ORDER.length - 1) switchTab(TAB_ORDER[i + 1]);
        else if (dx > 0 && i > 0) switchTab(TAB_ORDER[i - 1]);
      }
    }
    canSwipeTab = false;
  }, { passive: true });
})();

// ─── Static Event Wiring ───
document.getElementById("bottom-nav").addEventListener("click", (e) => {
  const b = e.target.closest("[data-tab]");
  if (b) switchTab(b.dataset.tab);
});

document.getElementById("desk-persp").addEventListener("click", (e) => {
  const b = e.target.closest("[data-layout]");
  if (!b) return;
  state.desktopLayout = b.dataset.layout;
  document.querySelectorAll("[data-layout]").forEach((x) => x.classList.toggle("active", x === b));
  renderAll();
});

document.getElementById("query-input").addEventListener("input", (e) => { state.query = e.target.value; renderWorkspace(); });
document.getElementById("btn-search-toggle").addEventListener("click", () => {
  haptic(6);
  state.searchOpen = !state.searchOpen;
  renderChrome();
  if (state.searchOpen) document.getElementById("query-input").focus();
});
document.getElementById("fresh-pill").addEventListener("click", () => { haptic(8); state.simulateStale = !state.simulateStale; renderAll(); });
document.getElementById("btn-resync").addEventListener("click", () => { haptic(10); syncLive(); });
document.getElementById("dock-clear").addEventListener("click", () => clearSelection());

document.getElementById("btn-controls").addEventListener("click", () => { haptic(8); state.controlsOpen = true; renderControlsSheet(); });
document.getElementById("controls-close").addEventListener("click", () => { state.controlsOpen = false; renderControlsSheet(); });
document.getElementById("controls-overlay").addEventListener("click", (e) => { if (e.target.id === "controls-overlay") { state.controlsOpen = false; renderControlsSheet(); } });
document.getElementById("ctrl-lab").addEventListener("click", () => { haptic(8); state.labEnabled = !state.labEnabled; renderAll(); });
document.getElementById("ctrl-stale").addEventListener("click", () => { haptic(8); state.simulateStale = !state.simulateStale; renderAll(); });
document.getElementById("ctrl-theme").addEventListener("click", () => { haptic(8); toggleTheme(); });
document.getElementById("ctrl-sync").addEventListener("click", () => { haptic(10); state.controlsOpen = false; syncLive(); });

document.getElementById("review-close").addEventListener("click", () => { state.reviewSheet = null; renderReviewSheet(); });
document.getElementById("review-overlay").addEventListener("click", (e) => { if (e.target.id === "review-overlay") { state.reviewSheet = null; renderReviewSheet(); } });

document.getElementById("session-close").addEventListener("click", () => { state.sessionSheet = null; renderSessionSheet(); });
document.getElementById("session-overlay").addEventListener("click", (e) => { if (e.target.id === "session-overlay") { state.sessionSheet = null; renderSessionSheet(); } });

document.getElementById("launch-close").addEventListener("click", () => { state.launchOpen = false; renderLaunchSheet(); });
document.getElementById("launch-overlay").addEventListener("click", (e) => { if (e.target.id === "launch-overlay") { state.launchOpen = false; renderLaunchSheet(); } });

document.getElementById("detail-close").addEventListener("click", () => { state.detailSheet = null; renderDetailSheet(); });
document.getElementById("detail-overlay").addEventListener("click", (e) => { if (e.target.id === "detail-overlay") { state.detailSheet = null; renderDetailSheet(); } });

document.getElementById("runs-close").addEventListener("click", () => { state.runsPickerOpen = false; renderRunsSheet(); });
document.getElementById("runs-overlay").addEventListener("click", (e) => { if (e.target.id === "runs-overlay") { state.runsPickerOpen = false; renderRunsSheet(); } });

document.getElementById("btn-cmd").addEventListener("click", () => {
  haptic(8); state.cmdOpen = true; state.cmdQuery = ""; renderCmdSheet();
  const inp = document.getElementById("cmd-input"); inp.value = ""; inp.focus();
});
document.getElementById("cmd-overlay").addEventListener("click", (e) => { if (e.target.id === "cmd-overlay") { state.cmdOpen = false; renderCmdSheet(); } });
document.getElementById("cmd-input").addEventListener("input", (e) => { state.cmdQuery = e.target.value; renderCmdSheet(); });

document.getElementById("tier3-close").addEventListener("click", () => { state.tier3 = null; renderTier3(); });
document.getElementById("tier3-cancel").addEventListener("click", () => { state.tier3 = null; renderTier3(); });
document.getElementById("tier3-reason").addEventListener("input", (e) => { document.getElementById("tier3-commit").disabled = !e.target.value.trim(); });
document.getElementById("tier3-commit").addEventListener("click", () => {
  const r = document.getElementById("tier3-reason").value.trim();
  if (!r || !state.tier3) return;
  haptic(14);
  const act = state.tier3;
  state.tier3 = null;
  renderTier3();
  if (typeof act.onCommit === "function") {
    act.onCommit(r);
  } else {
    toast(`Tier 3 Dry-Run: ${act.title}`, `Reason: "${r}"`, "ok");
  }
});

// Keyboard shortcuts (desktop power users)
window.addEventListener("keydown", (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
    e.preventDefault();
    state.cmdOpen = !state.cmdOpen; state.cmdQuery = ""; renderCmdSheet();
    if (state.cmdOpen) document.getElementById("cmd-input").focus();
  } else if (e.key === "Escape") {
    if (state.cmdOpen) { state.cmdOpen = false; renderCmdSheet(); }
    else if (state.tier3) { state.tier3 = null; renderTier3(); }
    else if (state.reviewSheet) { state.reviewSheet = null; renderReviewSheet(); }
    else if (state.sessionSheet) { state.sessionSheet = null; renderSessionSheet(); }
    else if (state.launchOpen) { state.launchOpen = false; renderLaunchSheet(); }
    else if (state.detailSheet) { state.detailSheet = null; renderDetailSheet(); }
    else if (state.controlsOpen) { state.controlsOpen = false; renderControlsSheet(); }
    else if (state.runsPickerOpen) { state.runsPickerOpen = false; renderRunsSheet(); }
    else if (state.selected.size) clearSelection();
  }
});

let lastPhone = isPhone();
window.addEventListener("resize", () => {
  const nowP = isPhone();
  if (nowP !== lastPhone) { lastPhone = nowP; renderAll(); }
  else requestAnimationFrame(() => drawGraphEdges());
});

// Boot (honor ?tab=now|graph|activity, ?theme=light|dark, ?launch=1, ?review=1, ?session=1)
const bootParams = new URLSearchParams(window.location.search);
const initTab = bootParams.get("tab");
if (initTab && TAB_ORDER.includes(initTab)) state.mobileTab = initTab;
const initTheme = bootParams.get("theme");
if (initTheme && ["light", "dark", "system"].includes(initTheme)) applyTheme(initTheme);
if (bootParams.get("launch") === "1") state.launchOpen = true;
if (bootParams.get("review") === "1") state.reviewSheet = { runId: "lab-lattice-multi-01" };
if (bootParams.get("session") === "1") openSessionForRun("lab-lattice-multi-01");
setInterval(() => renderChrome(), 5000);
syncLive();
