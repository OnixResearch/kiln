// Property-based browser specification for the Kiln Factory Steering Cockpit (`/cockpit`).
// Read-only exploration across compact/narrow/desktop viewports (640px, 900px, 1280px, 1440px):
// navigates `/cockpit` and `?modules=...` layouts without submitting mutating forms.

import { always, eventually } from "@antithesishq/bombadil";
import {
  actions,
  extract,
  registerCustomAction,
  weighted,
} from "@antithesishq/bombadil/browser";
export {
  noHttpErrorCodes,
  noUncaughtExceptions,
  noUnhandledPromiseRejections,
  noConsoleErrors,
} from "@antithesishq/bombadil/browser/defaults";

const VALID_ACTIONS = new Set([
  "drain",
  "pause",
  "finalizer_force_clear",
  "claim_renew",
  "claim_release",
  "dispatch_pause",
  "dispatch_resume",
  "merge_train_pause",
  "merge_train_resume",
  "merge_train_flush",
  "merge_train_dequeue",
  "merge_train_move_top",
  "cairn_sync_all",
  "slurm_launch_cairn_dag",
  "egglog_verify",
]);

const VALID_FINALIZER_KEYS = new Set([
  "worktree_pruned",
  "claim_released",
  "herdr_pane_closed",
  "guest_stopped",
  "artifact_flushed",
]);

const VALID_AGENT_KINDS = new Set(["omp", "claude", "codex", "agy"]);

const ALL_MODULES = [
  "machines",
  "slurm",
  "cairn",
  "work",
  "merge_queue",
  "finalizers",
  "claims",
  "apis",
  "egglog",
];

const cockpit = extract((state) => {
  const document = state.document;
  const window = state.window;
  const url = new URL(window.location.href);
  const width = window.innerWidth;
  const height = window.innerHeight;
  const scrollWidth = document.documentElement.scrollWidth;
  const ready =
    document.readyState === "complete" &&
    document.querySelector("main.shell") !== null &&
    document.querySelector("header.bar") !== null &&
    document.querySelector("nav.modbar") !== null;

  const isVisible = (el: Element): boolean => {
    const closedDetails = el.closest("details:not([open])");
    if (closedDetails && !el.closest("summary")) {
      return false;
    }
    const style = window.getComputedStyle(el);
    if (
      style.display === "none" ||
      style.visibility === "hidden" ||
      Number.parseFloat(style.opacity) === 0
    ) {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && el.getClientRects().length > 0;
  };

  const describe = (el: Element): string => {
    const tag = el.tagName.toLowerCase();
    const cls =
      typeof (el as HTMLElement).className === "string" &&
      (el as HTMLElement).className.trim()
        ? `.${(el as HTMLElement).className.trim().split(/\s+/).join(".")}`
        : "";
    const text = (el.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 48);
    return text ? `${tag}${cls}("${text}")` : `${tag}${cls}`;
  };

  // 1. Horizontal overflow diagnostics (viewport + cards/tables without scroll wrapper).
  const overflowingElements: string[] = [];
  for (const el of Array.from(
    document.querySelectorAll<HTMLElement>(".card, table.tbl, .bar, .modbar"),
  )) {
    if (!isVisible(el)) continue;
    const rect = el.getBoundingClientRect();
    const parent = el.parentElement;
    const parentOverflowX = parent
      ? window.getComputedStyle(parent).overflowX
      : "visible";
    const insideScrollContainer =
      parentOverflowX === "auto" || parentOverflowX === "scroll";
    if (!insideScrollContainer && rect.right > width + 1) {
      overflowingElements.push(
        `${describe(el)} right=${Math.round(rect.right)} > vw=${width}`,
      );
    }
    const ownOverflowX = window.getComputedStyle(el).overflowX;
    if (
      ownOverflowX !== "auto" &&
      ownOverflowX !== "scroll" &&
      el.scrollWidth > el.clientWidth + 2
    ) {
      overflowingElements.push(
        `${describe(el)} scrollW=${el.scrollWidth} > clientW=${el.clientWidth}`,
      );
    }
  }

  // 2. Vertical 1-char text squish: no visible pill/badge/button/label with width < 28 && height > 55.
  const squishedElements: string[] = [];
  for (const el of Array.from(
    document.querySelectorAll<HTMLElement>(
      ".pill, .btn, button, a, label, th, [class*='badge'], span, strong",
    ),
  )) {
    if (!isVisible(el)) continue;
    const rect = el.getBoundingClientRect();
    if (rect.width < 28 && rect.height > 55) {
      squishedElements.push(
        `${describe(el)} ${Math.round(rect.width)}x${Math.round(rect.height)}`,
      );
    }
  }

  // 3. Clipped or overlapping interactive controls/buttons.
  const controls = Array.from(
    document.querySelectorAll<HTMLElement>(
      'a, button, input:not([type="hidden"]), select, textarea',
    ),
  ).filter(isVisible);

  const clippedControls: string[] = [];
  for (const el of controls) {
    const rect = el.getBoundingClientRect();
    if (rect.left < -1 || rect.right > width + 1) {
      clippedControls.push(
        `${describe(el)} viewport-clip left=${Math.round(rect.left)} right=${Math.round(rect.right)} vw=${width}`,
      );
    }
    const tag = el.tagName.toLowerCase();
    if (
      (tag === "button" || tag === "a") &&
      el.scrollWidth > el.clientWidth + 2
    ) {
      clippedControls.push(
        `${describe(el)} text-clip scrollW=${el.scrollWidth} clientW=${el.clientWidth}`,
      );
    }
    let ancestor = el.parentElement;
    while (ancestor && ancestor !== document.body) {
      const style = window.getComputedStyle(ancestor);
      if (
        style.overflowX === "hidden" ||
        style.overflowX === "clip" ||
        style.overflowY === "hidden" ||
        style.overflowY === "clip"
      ) {
        const aRect = ancestor.getBoundingClientRect();
        if (
          rect.left < aRect.left - 1 ||
          rect.right > aRect.right + 1 ||
          rect.top < aRect.top - 1 ||
          rect.bottom > aRect.bottom + 1
        ) {
          clippedControls.push(
            `${describe(el)} clipped-by ${describe(ancestor)}`,
          );
          break;
        }
      }
      ancestor = ancestor.parentElement;
    }
  }

  const overlappingControls: string[] = [];
  const controlRects = controls.map((el) => ({
    el,
    rect: el.getBoundingClientRect(),
  }));
  for (let i = 0; i < controlRects.length; i++) {
    for (let j = i + 1; j < controlRects.length; j++) {
      const a = controlRects[i];
      const b = controlRects[j];
      if (a.el.contains(b.el) || b.el.contains(a.el)) continue;
      const overlapW =
        Math.min(a.rect.right, b.rect.right) -
        Math.max(a.rect.left, b.rect.left);
      const overlapH =
        Math.min(a.rect.bottom, b.rect.bottom) -
        Math.max(a.rect.top, b.rect.top);
      if (overlapW > 1 && overlapH > 1) {
        overlappingControls.push(
          `${describe(a.el)} overlaps ${describe(b.el)} by ${Math.round(overlapW)}x${Math.round(overlapH)}`,
        );
      }
    }
  }

  // 4. Stale `cordon` / `uncordon` vocabulary or broken duplicate verbs in rendered DOM.
  const staleVocabulary: string[] = [];
  const bodyText = document.body?.innerText ?? "";
  const docHtml = document.documentElement?.outerHTML ?? "";
  const cordonRegex = /(?:un)?cordon[a-z]*/gi;
  for (const match of bodyText.matchAll(cordonRegex)) {
    staleVocabulary.push(`text:${match[0]}`);
  }
  for (const match of docHtml.matchAll(cordonRegex)) {
    staleVocabulary.push(`html:${match[0]}`);
  }
  if (/pause\/drain\/pause/i.test(bodyText)) {
    staleVocabulary.push("text:pause/drain/pause");
  }
  if (/launch slurm dag \(omp\)/i.test(bodyText)) {
    staleVocabulary.push("text:misleading-launch-slurm-dag-(omp)");
  }

  // 4b. Verify strict-CSP styling actually applied (catches `style-src 'self'` blocking inline CSS).
  const styleFailures: string[] = [];
  const shell = document.querySelector<HTMLElement>("main.shell");
  const bar = document.querySelector<HTMLElement>("header.bar");
  const modbar = document.querySelector<HTMLElement>("nav.modbar");
  if (shell && window.getComputedStyle(shell).display !== "flex") {
    styleFailures.push(
      `main.shell display=${window.getComputedStyle(shell).display} (expected flex; CSP may have blocked CSS)`,
    );
  }
  if (bar && window.getComputedStyle(bar).display !== "flex") {
    styleFailures.push(
      `header.bar display=${window.getComputedStyle(bar).display} (expected flex)`,
    );
  }
  if (modbar && window.getComputedStyle(modbar).display !== "flex") {
    styleFailures.push(
      `nav.modbar display=${window.getComputedStyle(modbar).display} (expected flex)`,
    );
  }
  const firstPill = document.querySelector<HTMLElement>(".pill");
  if (firstPill && isVisible(firstPill)) {
    const borderTop = window.getComputedStyle(firstPill).borderTopStyle;
    if (borderTop === "none") {
      styleFailures.push(".pill borderTopStyle=none (cockpit CSS not applied)");
    }
  }
  const inlineStyleTags = document.querySelectorAll("style").length;
  if (inlineStyleTags > 0) {
    styleFailures.push(`inline <style> tags=${inlineStyleTags} (blocked by style-src 'self')`);
  }
  const inlineStyleAttrs = document.querySelectorAll("[style]").length;
  if (inlineStyleAttrs > 0) {
    styleFailures.push(`inline style="..." attrs=${inlineStyleAttrs} (blocked by style-src 'self')`);
  }
  const hasFaviconLink =
    document.querySelector('link[rel="icon"][href="/favicon.svg"]') !== null;
  const hasColorSchemeMeta =
    document.querySelector('meta[name="color-scheme"][content*="dark"]') !==
    null;
  const rootColorScheme = window.getComputedStyle(
    document.documentElement,
  ).colorScheme;
  if (
    !rootColorScheme.includes("light") ||
    !rootColorScheme.includes("dark")
  ) {
    styleFailures.push(
      `:root colorScheme="${rootColorScheme}" (expected light dark for dark-mode support)`,
    );
  }
  const emptyCards: string[] = [];
  for (const card of Array.from(document.querySelectorAll<HTMLElement>(".card"))) {
    if (!isVisible(card)) continue;
    const bodyChildren = Array.from(card.children).filter(
      (child) => !child.classList.contains("card-title"),
    );
    if (bodyChildren.length === 0) {
      emptyCards.push(describe(card));
    }
  }

  // 5. Every form renders valid action fields matching `cockpit::parse_action`.
  const invalidForms: string[] = [];
  const forms = Array.from(document.querySelectorAll<HTMLFormElement>("form"));
  for (const [idx, form] of forms.entries()) {
    const method = (form.getAttribute("method") ?? "").toLowerCase();
    const actionAttr = form.getAttribute("action") ?? "";
    const resolvedAction = (() => {
      try {
        return new URL(actionAttr, window.location.href).pathname;
      } catch {
        return "";
      }
    })();
    if (method !== "post") {
      invalidForms.push(`form[${idx}] invalid method="${method}"`);
    }
    if (resolvedAction !== "/cockpit/action") {
      invalidForms.push(`form[${idx}] invalid action="${actionAttr}"`);
    }
    const fieldVal = (name: string): string | null => {
      const node = form.querySelector<
        HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement
      >(`[name="${name}"]`);
      return node ? node.value : null;
    };
    const actionField = form.querySelector<HTMLInputElement>(
      'input[type="hidden"][name="action"]',
    );
    const actionName = actionField?.value ?? "";
    if (!VALID_ACTIONS.has(actionName)) {
      invalidForms.push(`form[${idx}] invalid action field="${actionName}"`);
      continue;
    }
    const submitBtn = form.querySelector<HTMLElement>(
      'button[type="submit"], input[type="submit"]',
    );
    if (!submitBtn || !(submitBtn.textContent ?? "").trim()) {
      invalidForms.push(`form[${idx}](${actionName}) missing submit button`);
    }
    if (actionName === "drain") {
      const machine = fieldVal("machine") ?? "";
      const draining = fieldVal("draining") ?? "";
      if (!machine || !["true", "false"].includes(draining)) {
        invalidForms.push(
          `form[${idx}](drain) bad machine="${machine}" draining="${draining}"`,
        );
      }
    } else if (actionName === "pause") {
      const machine = fieldVal("machine") ?? "";
      const pause = fieldVal("pause") ?? "";
      if (!machine || !["true", "false"].includes(pause)) {
        invalidForms.push(
          `form[${idx}](pause) bad machine="${machine}" pause="${pause}"`,
        );
      }
    } else if (actionName === "finalizer_force_clear") {
      const attempt = fieldVal("attempt") ?? "";
      const key = fieldVal("key") ?? "";
      const reasonInput = form.querySelector('[name="reason"]');
      if (!attempt || !VALID_FINALIZER_KEYS.has(key) || !reasonInput) {
        invalidForms.push(
          `form[${idx}](finalizer_force_clear) bad attempt="${attempt}" key="${key}"`,
        );
      }
    } else if (
      actionName === "merge_train_dequeue" ||
      actionName === "merge_train_move_top"
    ) {
      const pr = fieldVal("pr_number") ?? "";
      if (!/^[1-9]\d*$/.test(pr)) {
        invalidForms.push(`form[${idx}](${actionName}) bad pr_number="${pr}"`);
      }
    } else if (actionName === "slurm_launch_cairn_dag") {
      const repo = fieldVal("repository") ?? "";
      const agentSelect = form.querySelector<HTMLSelectElement>(
        'select[name="agent_kind"]',
      );
      const options = agentSelect
        ? Array.from(agentSelect.options).map((o) => o.value)
        : [];
      if (
        !repo.includes("/") ||
        !agentSelect ||
        options.length === 0 ||
        !options.every((opt) => VALID_AGENT_KINDS.has(opt))
      ) {
        invalidForms.push(
          `form[${idx}](slurm_launch_cairn_dag) bad repo="${repo}" options=${options.join(",")}`,
        );
      }
    } else if (actionName === "claim_renew" || actionName === "claim_release") {
      const identity = fieldVal("identity") ?? "";
      const fence = fieldVal("fence") ?? "";
      if (!identity || !/^[1-9]\d*$/.test(fence)) {
        invalidForms.push(
          `form[${idx}](${actionName}) bad identity="${identity}" fence="${fence}"`,
        );
      }
    } else if (actionName === "egglog_verify") {
      const payload = (fieldVal("payload") ?? "").trim();
      if (!payload) {
        invalidForms.push(`form[${idx}](egglog_verify) empty payload`);
      }
    }
  }

  // 6. Strict CSP / zero inline JS guarantee.
  const inlineScripts = document.querySelectorAll("script").length;
  const inlineHandlers = Array.from(document.querySelectorAll("*")).filter(
    (el) =>
      Array.from(el.attributes).some((attr) =>
        attr.name.toLowerCase().startsWith("on"),
      ),
  ).length;

  // Safe module toggle links strictly staying on `/cockpit`.
  const modbarLinks = Array.from(
    document.querySelectorAll<HTMLAnchorElement>("nav.modbar a[href]"),
  )
    .map((a) => a.href)
    .filter((href) => {
      try {
        const parsed = new URL(href);
        return parsed.origin === url.origin && parsed.pathname === "/cockpit";
      } catch {
        return false;
      }
    });

  const safeHistory = (entries: { url: string }[]) =>
    entries.length > 0 &&
    entries.every((entry) => {
      try {
        const target = new URL(entry.url);
        return target.origin === url.origin && target.pathname === "/cockpit";
      } catch {
        return false;
      }
    });

  return {
    href: url.href,
    origin: url.origin,
    path: url.pathname,
    query: url.search,
    ready,
    hasTitle: document.title.includes("Kiln Factory Steering Cockpit"),
    width,
    height,
    scrollWidth,
    overflowingElements,
    squishedElements,
    clippedControls,
    overlappingControls,
    staleVocabulary: [...new Set(staleVocabulary)],
    styleFailures,
    hasFaviconLink,
    hasColorSchemeMeta,
    emptyCards,
    formCount: forms.length,
    invalidForms,
    inlineScripts,
    inlineHandlers,
    modbarLinks,
    back: safeHistory(state.navigationHistory.back),
    forward: safeHistory(state.navigationHistory.forward),
    scrollY: window.scrollY,
    scrollHeight: document.documentElement.scrollHeight,
  };
});

export const becomesReady = always(
  eventually(() => cockpit.current.ready).within(15, "seconds"),
);

export const staysOnCockpit = always(
  () =>
    !cockpit.current.ready ||
    (cockpit.current.path === "/cockpit" && cockpit.current.hasTitle),
);

export const noHorizontalOverflow = always(
  () =>
    !cockpit.current.ready ||
    (cockpit.current.scrollWidth <= cockpit.current.width + 1 &&
      cockpit.current.overflowingElements.length === 0),
);

export const noVerticalTextSquish = always(
  () => !cockpit.current.ready || cockpit.current.squishedElements.length === 0,
);

export const noClippedOrOverlappingControls = always(
  () =>
    !cockpit.current.ready ||
    (cockpit.current.clippedControls.length === 0 &&
      cockpit.current.overlappingControls.length === 0),
);

export const noStaleCordonVocabulary = always(
  () => !cockpit.current.ready || cockpit.current.staleVocabulary.length === 0,
);

export const allFormsRenderValidActionFields = always(
  () => !cockpit.current.ready || cockpit.current.invalidForms.length === 0,
);

export const zeroInlineJavaScript = always(
  () =>
    !cockpit.current.ready ||
    (cockpit.current.inlineScripts === 0 &&
      cockpit.current.inlineHandlers === 0),
);

export const cockpitStylesApplyUnderStrictCsp = always(
  () => !cockpit.current.ready || cockpit.current.styleFailures.length === 0,
);

export const cockpitDeclaresFavicon = always(
  () => !cockpit.current.ready || cockpit.current.hasFaviconLink,
);

export const cockpitSupportsDarkModeAndNonEmptyCards = always(
  () =>
    !cockpit.current.ready ||
    (cockpit.current.hasColorSchemeMeta &&
      cockpit.current.emptyCards.length === 0),
);

// Custom strictly read-only actions: navigate `/cockpit` routes, resize viewports,
// and scroll. Never submit any `<form>` or navigate away from `/cockpit`.
const navigateCockpit = registerCustomAction(
  "navigate-cockpit",
  async (_document, window, href: string) => {
    const target = new URL(href, window.location.href);
    if (
      target.origin !== window.location.origin ||
      target.pathname !== "/cockpit"
    ) {
      throw new Error(`Refusing non-cockpit route: ${target.href}`);
    }
    window.location.assign(target.href);
  },
);

const scrollPage = registerCustomAction(
  "scroll-cockpit",
  async (_document, window, fraction: number) => {
    const maxScroll = Math.max(
      0,
      window.document.documentElement.scrollHeight - window.innerHeight,
    );
    window.scrollTo(0, Math.round(maxScroll * fraction));
  },
);

const modbarToggles = actions(() =>
  cockpit.current.modbarLinks.map((href) => navigateCockpit(href)),
);

const presetLayouts = actions(() => {
  const origin = cockpit.current.origin;
  if (!origin) return [];
  const targets = [
    `${origin}/cockpit`,
    `${origin}/cockpit?modules=${ALL_MODULES.join(",")}`,
    ...ALL_MODULES.map((m) => `${origin}/cockpit?modules=${m}`),
    `${origin}/cockpit?modules=machines,merge_queue`,
    `${origin}/cockpit?modules=slurm,cairn`,
    `${origin}/cockpit?modules=finalizers,claims,egglog`,
    `${origin}/cockpit?modules=invalid,unknown`,
  ];
  return targets.map((href) => navigateCockpit(href));
});

const viewports = actions(() => [
  { SetViewport: { width: 640, height: 900 } },
  { SetViewport: { width: 900, height: 800 } },
  { SetViewport: { width: 1280, height: 900 } },
  { SetViewport: { width: 1440, height: 1000 } },
]);

const scrolling = actions(() => [
  scrollPage(0),
  scrollPage(0.5),
  scrollPage(1),
]);

const history = actions(() => [
  "Reload" as const,
  ...(cockpit.current.back ? ["Back" as const] : []),
  ...(cockpit.current.forward ? ["Forward" as const] : []),
]);

const toggleCairnDetails = registerCustomAction(
  "toggle-cairn-details",
  async (document, _window, index: number) => {
    const details = document.querySelectorAll<HTMLDetailsElement>("details.cairn-details");
    const target = details[index];
    if (target) {
      target.open = !target.open;
    }
  },
);

const detailsToggles = actions(() => {
  if (!cockpit.current.ready) return [];
  return [toggleCairnDetails(0), toggleCairnDetails(1)];
});

const exploreReady = weighted([
  [5, modbarToggles],
  [5, presetLayouts],
  [4, viewports],
  [3, detailsToggles],
  [2, scrolling],
  [1, history],
]);

export const explore = actions(() =>
  cockpit.current.ready ? exploreReady.generate() : ["Wait"],
);
