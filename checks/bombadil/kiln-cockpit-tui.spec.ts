// Bombadil terminal (PTY) property specification for `kiln cockpit`.
//
// Drives the native interactive Steering Cockpit TUI against a live or mock
// fleet snapshot HTTP server across terminal sizes (60x20, 80x24, 100x30,
// 140x40, 200x55), exploring all 8 tabs (1-8, Tab, BackTab), scrolling
// (j/k, Up/Down, PgUp/PgDn, Home/End, g/G, Ctrl-U/Ctrl-D), filter-hotkey
// isolation (/ + hotkeys + Ctrl-U + Backspace + Enter/Esc), help toggle (?),
// safe confirm-cancel prompts (n/Esc), error states, and clean exit (q).

import { always, eventually, next, now } from "@antithesishq/bombadil";
import { CharSet } from "@antithesishq/bombadil/actions";
import {
  actions,
  extract,
  weighted,
  type ActionTemplate,
  type State,
} from "@antithesishq/bombadil/terminal";
export { noReplacementChars } from "@antithesishq/bombadil/terminal/defaults";

const PANIC_RE =
  /panicked at|RUST_BACKTRACE|stack backtrace:|thread '[^']+' panicked|SIGSEGV|Segmentation fault|fatal runtime error/i;
const CORDON_RE = /\b(un)?cordon(ed|ing)?\b/i;
const BROKEN_ANSI_RE =
  /\x1b|\u009b|\[\d+(?:;\d+)*[mKHJ]|\]7501;|\]7577;/;
const CRASH_SIGNALS = new Set([
  "SIGSEGV",
  "SIGABRT",
  "SIGILL",
  "SIGBUS",
  "SIGFPE",
  "SIGTRAP",
]);

const collectRows = (grid: State["grid"]): string[] => {
  const rows: string[] = [];
  for (let i = 0; i < grid.size.rows; i++) {
    rows.push(grid.rowText(i));
  }
  return rows;
};

const screen = extract((state) => {
  const cols = state.grid.size.columns;
  const rows = state.grid.size.rows;
  const gridRows = collectRows(state.grid);
  const scrollbackRows = collectRows(state.scrollback);
  const gridText = gridRows.join("\n");
  const allText = [...scrollbackRows, ...gridRows].join("\n");

  const row0 = gridRows[0] ?? "";
  const row1 = gridRows[1] ?? "";

  const hasHeader =
    row0.includes("KILN") &&
    row0.includes("DISPATCH:") &&
    row0.includes("RV:");
  const hasTabs =
    row1.includes("[1]") &&
    row1.includes("[2]") &&
    row1.includes("[3]") &&
    row1.includes("[4]") &&
    row1.includes("[5]") &&
    row1.includes("[6]") &&
    row1.includes("[7]") &&
    row1.includes("[8]") &&
    row1.includes("Active:");
  const activeMatch =
    /Active:\s*(MACHINES|CLAIMS|WORK|PANES|CAIRN|SLURM|MERGE|EGGLOG)/.exec(
      row1,
    );
  const activeView = activeMatch ? activeMatch[1] : null;

  const filterRow =
    gridRows.find((r) => r.trimStart().startsWith("FILTER:")) ?? null;
  const hasFilter = filterRow !== null;
  const editingFilter =
    filterRow !== null && filterRow.trimEnd().endsWith("_");

  const inConfirm = gridRows.some((r) => r.includes("[y/n]"));
  const hasCoordinatorError = gridRows.some((r) =>
    r.includes("COORDINATOR ERROR:"),
  );
  const helpVisible = gridRows.some((r) => r.includes("KEYS:"));
  const compactFooterVisible = gridRows.some(
    (r) => !r.includes("KEYS:") && r.includes("q quit") && r.includes("? help"),
  );
  const hasFooter = helpVisible || compactFooterVisible;

  // Detect divider line wrapping or final-column erasure: a horizontal rule
  // should span the full terminal width cleanly and never spill stray dashes.
  const fullWidthDivider = "-".repeat(cols);
  const hasFullWidthDivider = gridRows.some((r) => r === fullWidthDivider);
  const hasWrappedDivider = gridRows.some((r) => {
    const trimmed = r.trim();
    return /^-{1,19}$/.test(trimmed);
  });

  let viewHeaderOk = false;
  switch (activeView) {
    case "MACHINES":
      viewHeaderOk =
        gridText.includes("HOST") &&
        gridText.includes("STATE") &&
        gridText.includes("PRESSURE");
      break;
    case "CLAIMS":
      viewHeaderOk = gridText.includes("FENCE") && gridText.includes("SCOPE");
      break;
    case "WORK":
      viewHeaderOk =
        gridText.includes("PRI") &&
        gridText.includes("STATUS") &&
        gridText.includes("REPOSITORY");
      break;
    case "PANES":
      viewHeaderOk = gridText.includes("PANE") && gridText.includes("COMMAND");
      break;
    case "CAIRN":
      viewHeaderOk =
        gridText.includes("CAIRN") &&
        (gridText.includes("PROJECT") || gridText.includes("CHANGE ID"));
      break;
    case "SLURM":
      viewHeaderOk = gridText.includes("SLURM");
      break;
    case "MERGE":
      viewHeaderOk = gridText.includes("MERGE QUEUE");
      break;
    case "EGGLOG":
      viewHeaderOk = gridText.includes("EGGLOG");
      break;
    default:
      viewHeaderOk = false;
      break;
  }

  // Last non-empty line in the grid must be the footer (no content spilled below footer).
  let lastNonEmptyRow = "";
  for (let i = gridRows.length - 1; i >= 0; i--) {
    const row = gridRows[i] ?? "";
    if (row.trim().length > 0) {
      lastNonEmptyRow = row;
      break;
    }
  }
  const footerAtBottom =
    lastNonEmptyRow.includes("q quit") || lastNonEmptyRow.includes("KEYS:");

  const ready = hasHeader && hasTabs;
  const exited = state.exitStatus !== null;

  return {
    cols,
    rows,
    ready,
    exited,
    exitStatus: state.exitStatus,
    lastAction: state.lastAction,
    hasHeader,
    hasTabs,
    activeView,
    hasFilter,
    editingFilter,
    inConfirm,
    hasCoordinatorError,
    helpVisible,
    hasFooter,
    footerAtBottom,
    hasFullWidthDivider,
    hasWrappedDivider,
    viewHeaderOk,
    hasBrokenAnsi: BROKEN_ANSI_RE.test(allText),
    hasReplacementChar: allText.includes("\uFFFD"),
    hasPanicText: PANIC_RE.test(allText),
    hasCordonVocab: CORDON_RE.test(allText),
  };
});

// 1. Zero panics, crashes, or replacement characters (U+FFFD).
export const noScrollbackReplacementChars = always(
  () => !screen.current.hasReplacementChar,
);

export const noPanicsOrCrashes = always(() => !screen.current.hasPanicText);

export const cleanExitStatus = always(() => {
  const status = screen.current.exitStatus;
  if (status === null) {
    return true;
  }
  if (status.signal !== null) {
    return !CRASH_SIGNALS.has(status.signal);
  }
  return status.code === 0;
});

// 2. Startup readiness and clean viewport bounds across all views and sizes.
export const cockpitBecomesReady = eventually(
  () => screen.current.ready || screen.current.exited,
).within(5, "seconds");

export const cleanViewportBounds = always(() => {
  const s = screen.current;
  if (!s.ready || s.exited) {
    return true;
  }
  const justResized =
    s.lastAction !== null &&
    typeof s.lastAction === "object" &&
    "Resize" in s.lastAction;
  if (justResized) {
    return !s.hasBrokenAnsi;
  }
  return (
    s.hasHeader &&
    s.hasTabs &&
    s.hasFooter &&
    s.footerAtBottom &&
    s.hasFullWidthDivider &&
    s.viewHeaderOk &&
    !s.hasBrokenAnsi &&
    !s.hasWrappedDivider
  );
});

export const noBrokenAnsiEver = always(() => !screen.current.hasBrokenAnsi);

export const resizePreservesCleanViewport = always(
  now(() => {
    const act = screen.current.lastAction;
    return (
      !screen.current.exited &&
      act !== null &&
      typeof act === "object" &&
      "Resize" in act
    );
  }).implies(
    eventually(() => {
      const s = screen.current;
      return (
        s.exited ||
        (s.ready &&
          s.hasHeader &&
          s.hasTabs &&
          s.hasFooter &&
          s.footerAtBottom &&
          s.hasFullWidthDivider &&
          s.viewHeaderOk &&
          !s.hasWrappedDivider)
      );
    }).within(2, "seconds"),
  ),
);

// 3. Zero stale cordon/uncordon vocabulary on screen.
export const noStaleCordonVocabulary = always(
  () => !screen.current.hasCordonVocab,
);

// 4. Responsive filter (/ + typing + Esc) and help toggle (?).
export const filterOpensOnSlash = always(
  now(
    () =>
      screen.current.ready &&
      !screen.current.exited &&
      !screen.current.editingFilter &&
      !screen.current.inConfirm,
  ).implies(
    next(() => {
      const act = screen.current.lastAction;
      if (
        !act ||
        typeof act !== "object" ||
        !("TypeText" in act) ||
        act.TypeText !== "/"
      ) {
        return true;
      }
      return eventually(
        () => screen.current.exited || screen.current.editingFilter,
      ).within(2, "seconds");
    }),
  ),
);

export const filterClearsOnEsc = always(
  now(
    () =>
      screen.current.ready &&
      !screen.current.exited &&
      (screen.current.editingFilter || screen.current.hasFilter) &&
      !screen.current.inConfirm,
  ).implies(
    next(() => {
      const act = screen.current.lastAction;
      if (
        !act ||
        typeof act !== "object" ||
        !("TypeText" in act) ||
        act.TypeText !== "\x1b"
      ) {
        return true;
      }
      return eventually(
        () =>
          screen.current.exited ||
          (!screen.current.editingFilter && !screen.current.hasFilter),
      ).within(2, "seconds");
    }),
  ),
);

export const helpTogglesOnQuestion = always(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) {
    return true;
  }
  const wasHelp = s.helpVisible;
  return next(() => {
    const act = screen.current.lastAction;
    if (
      !act ||
      typeof act !== "object" ||
      !("TypeText" in act) ||
      act.TypeText !== "?"
    ) {
      return true;
    }
    return eventually(
      () => screen.current.exited || screen.current.helpVisible !== wasHelp,
    ).within(2, "seconds");
  });
});

// 4b. Error states keep viewport chrome, footer, and dividers intact.
export const errorStateRendersCleanly = always(() => {
  const s = screen.current;
  if (!s.ready || s.exited || !s.hasCoordinatorError) {
    return true;
  }
  const justResized =
    s.lastAction !== null &&
    typeof s.lastAction === "object" &&
    "Resize" in s.lastAction;
  if (justResized) {
    return !s.hasBrokenAnsi;
  }
  return (
    s.hasHeader &&
    s.hasTabs &&
    s.hasFooter &&
    s.footerAtBottom &&
    s.hasFullWidthDivider &&
    !s.hasBrokenAnsi &&
    !s.hasWrappedDivider
  );
});

// 4c. Typing any hotkey inside filter mode never quits, switches tabs,
// opens a confirmation prompt, or toggles help.
const FILTER_ISOLATED_HOTKEYS = new Set([
  "q",
  "p",
  "P",
  "d",
  "r",
  "L",
  "S",
  "D",
  "R",
  "x",
  "m",
  "F",
  "?",
  "1",
  "2",
  "3",
  "4",
  "5",
  "6",
  "7",
  "8",
  "\x15",
]);

export const filterIsolatesHotkeys = always(() => {
  const s = screen.current;
  const prevAct = s.lastAction;
  const exitingFilter =
    prevAct !== null &&
    typeof prevAct === "object" &&
    "TypeText" in prevAct &&
    (prevAct.TypeText === "\r" || prevAct.TypeText === "\x1b");
  if (!s.ready || s.exited || !s.editingFilter || s.inConfirm || exitingFilter) {
    return true;
  }
  const prevView = s.activeView;
  const prevHelp = s.helpVisible;
  return next(() => {
    const act = screen.current.lastAction;
    if (
      !act ||
      typeof act !== "object" ||
      !("TypeText" in act) ||
      typeof act.TypeText !== "string" ||
      !FILTER_ISOLATED_HOTKEYS.has(act.TypeText)
    ) {
      return true;
    }
    const cur = screen.current;
    return (
      !cur.exited &&
      cur.editingFilter &&
      !cur.inConfirm &&
      cur.activeView === prevView &&
      cur.helpVisible === prevHelp
    );
  });
});

// 4d. Cancelling a confirmation prompt with n or Esc clears [y/n].
export const confirmCancelsCleanly = always(
  now(
    () =>
      screen.current.ready &&
      !screen.current.exited &&
      screen.current.inConfirm,
  ).implies(
    next(() => {
      const act = screen.current.lastAction;
      if (
        !act ||
        typeof act !== "object" ||
        !("TypeText" in act) ||
        (act.TypeText !== "n" && act.TypeText !== "\x1b")
      ) {
        return true;
      }
      return eventually(
        () => screen.current.exited || !screen.current.inConfirm,
      ).within(2, "seconds");
    }),
  ),
);

// 5. Clean exit on q (exitCode === 0) when not editing filter or confirming.
export const quitKeyExitsCleanly = always(
  now(
    () =>
      screen.current.ready &&
      !screen.current.exited &&
      !screen.current.editingFilter &&
      !screen.current.inConfirm,
  ).implies(
    next(() => {
      const act = screen.current.lastAction;
      if (
        !act ||
        typeof act !== "object" ||
        !("TypeText" in act) ||
        act.TypeText !== "q"
      ) {
        return true;
      }
      return eventually(
        () =>
          screen.current.exitStatus !== null &&
          screen.current.exitStatus.signal === null &&
          screen.current.exitStatus.code === 0,
      ).within(3, "seconds");
    }),
  ),
);

// Action generators: navigate all 8 views, move selection, toggle help,
// exercise filter-hotkey isolation (/ + hotkeys + Ctrl-U + Backspace + Enter/Esc),
// safe confirm-cancel prompts (never sending 'y'/'Y'), refresh, resize across
// 60x20, 80x24, 100x30, 140x40, and 200x55, and occasionally quit cleanly with q.
const literalKey = (...keys: string[]): ActionTemplate => ({
  TypeText: { CharSet: CharSet.fromLiterals(...keys) },
});

const resizeTargets: ActionTemplate[] = [
  { Resize: { columns: [60, 60], rows: [20, 20] } },
  { Resize: { columns: [80, 80], rows: [24, 24] } },
  { Resize: { columns: [100, 100], rows: [30, 30] } },
  { Resize: { columns: [140, 140], rows: [40, 40] } },
  { Resize: { columns: [200, 200], rows: [55, 55] } },
];

const viewSwitch = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) return [];
  return [literalKey("1", "2", "3", "4", "5", "6", "7", "8", "\t", "\x1b[Z")];
});

const listNavigation = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) return [];
  return [
    literalKey(
      "j",
      "k",
      "g",
      "G",
      "\x1b[A",
      "\x1b[B",
      "\x1b[5~",
      "\x1b[6~",
      "\x1b[H",
      "\x1b[F",
      "\x04",
      "\x15",
    ),
  ];
});

const helpAndRefresh = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) return [];
  return [literalKey("?", "r")];
});

const viewSpecificAction = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) return [];
  if (s.activeView === "MACHINES") return [literalKey("P", "d")];
  if (s.activeView === "CLAIMS") return [literalKey("R", "x")];
  if (s.activeView === "CAIRN") return [literalKey("v", "a", "t", "D", "L", "S")];
  if (s.activeView === "MERGE") return [literalKey("m", "F")];
  if (s.activeView === "EGGLOG") return [literalKey("e")];
  if (s.activeView === "PANES") return [literalKey("\r", "\x1b")];
  return [];
});

const filterControls = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.inConfirm) return [];
  if (s.editingFilter) {
    // Deliberately excludes 'y'/'Y' so no live mutation can ever be confirmed.
    return [
      literalKey(
        "a",
        "s",
        "e",
        "n",
        "k",
        "i",
        "q",
        "p",
        "P",
        "d",
        "r",
        "L",
        "S",
        "D",
        "R",
        "x",
        "m",
        "F",
        "?",
        "1",
        "5",
        "8",
        "\x15",
        "\x7f",
      ),
      literalKey("\r", "\x1b"),
    ];
  }
  return s.hasFilter ? [literalKey("/", "\x1b")] : [literalKey("/")];
});

const confirmCancel = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || !s.inConfirm) return [];
  return [literalKey("n", "\x1b")];
});

const terminalResize = actions(() => {
  const s = screen.current;
  if (s.exited) return [];
  if (!s.ready) {
    return [{ Resize: { columns: [s.cols, s.cols], rows: [s.rows, s.rows] } }];
  }
  return resizeTargets;
});

const cleanQuit = actions(() => {
  const s = screen.current;
  if (!s.ready || s.exited || s.editingFilter || s.inConfirm) return [];
  return [literalKey("q")];
});

export const exploreCockpit = weighted([
  [24, viewSwitch],
  [20, listNavigation],
  [12, helpAndRefresh],
  [6, viewSpecificAction],
  [16, filterControls],
  [10, confirmCancel],
  [12, terminalResize],
  [1, cleanQuit],
]);
