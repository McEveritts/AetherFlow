import { expect, test, type Locator, type Page } from '@playwright/test';
import { aiCatalog, installAetherFlowMocks, installOutlineMocks } from './support/mockAetherFlow';

// Runtime guard for the one-surface design (docs/design-system.md): page content
// outside UI v2 subtrees (`[data-ui="v2"]`) is never boxed and never pill-shaped.
// Inside `[data-ui="v2"]` ("Softened A"), surfaces stay flat (no gradients, no
// non-overlay box-shadows, no text-shadow/drop-shadow/backdrop-filter), non-overlay
// visible borders use only `--af-v2-border-subtle`, tone rule/hairline tokens, or
// focus accent, and every painted corner radius must belong to the v2 radius scale
// {0, 4px, 6px, 8px, 12px} or 50% on near-square circles (no pills). The static Rust
// contract tests reject retired class names; this checks what the browser actually paints.

const TABS = [
  'overview', 'inbox', 'services', 'marketplace', 'mcbrowser', 'fileshare', 'streaming', 'mediaflow',
  'ai', 'network', 'cluster', 'users', 'audit', 'settings', 'quotas',
];

// Settings pages that mount only when their subtab is open (General is the default).
const SETTINGS_SUBTABS = ['Appearance & device', 'FlowAI', 'Notifications', 'Updates', 'Backups & restore', 'Single sign-on'];

// Network sub-tabs that mount lazily inside TabPanel.
const NETWORK_SUBTABS = ['WireGuard', 'Tailscale', 'Outline', 'External access', 'Diagnostics'];

// Surfaces that are allowed to keep an edge or a tint on the page itself.
const ALLOWED_BOXES = ['.af-topology-frame', '.af-code', '.af-thumb', '.af-editor', '.af-input'];

type Finding = { tag: string; cls: string; text: string; size: string; why: string };

function auditPaintedSurfaces({ scope, allowed }: { scope: string; allowed: string[] }) {
  const root = document.querySelector(scope);
  if (!root) {
    return {
      pills: [] as Finding[],
      boxes: [] as Finding[],
      radii: [] as Finding[],
      v2Radii: [] as Finding[],
      v2Shadows: [] as Finding[],
      v2Effects: [] as Finding[],
      v2Gradients: [] as Finding[],
      v2BoxLines: [] as Finding[],
    };
  }

  const parseColor = (raw: string): [number, number, number, number] | null => {
    const value = raw.trim().toLowerCase();
    if (!value || value === 'transparent') return [0, 0, 0, 0];
    const hex = value.match(/^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/);
    if (hex) {
      const d = hex[1];
      if (d.length === 3 || d.length === 4) {
        return [
          parseInt(d[0] + d[0], 16),
          parseInt(d[1] + d[1], 16),
          parseInt(d[2] + d[2], 16),
          d.length === 4 ? parseInt(d[3] + d[3], 16) / 255 : 1,
        ];
      }
      return [
        parseInt(d.slice(0, 2), 16),
        parseInt(d.slice(2, 4), 16),
        parseInt(d.slice(4, 6), 16),
        d.length === 8 ? parseInt(d.slice(6, 8), 16) / 255 : 1,
      ];
    }
    const rgb = value.match(/^rgba?\(([^)]+)\)$/);
    if (rgb) {
      const parts = rgb[1].split(/[ ,/]+/).filter(Boolean);
      if (parts.length >= 3) {
        const r = parseFloat(parts[0]);
        const g = parseFloat(parts[1]);
        const b = parseFloat(parts[2]);
        const a = parts.length >= 4
          ? (parts[3].endsWith('%') ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]))
          : 1;
        if ([r, g, b, a].every(Number.isFinite)) return [r, g, b, a];
      }
    }
    return null;
  };
  const colorsMatch = (
    a: [number, number, number, number] | null,
    b: [number, number, number, number] | null,
  ) => Boolean(
    a && b
    && Math.abs(a[0] - b[0]) <= 1
    && Math.abs(a[1] - b[1]) <= 1
    && Math.abs(a[2] - b[2]) <= 1
    && Math.abs(a[3] - b[3]) <= 0.02,
  );
  const alpha = (color: string) => {
    const parsed = parseColor(color);
    return parsed ? parsed[3] : 1;
  };
  const visible = (el: Element) => {
    if (!el.checkVisibility({ checkOpacity: true, visibilityProperty: true })) return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  };
  const sideVisible = (style: CSSStyleDeclaration, side: 'Top' | 'Right' | 'Bottom' | 'Left') => {
    const width = parseFloat(style[`border${side}Width`]);
    const kind = style[`border${side}Style`];
    return width > 0 && kind !== 'none' && kind !== 'hidden' && alpha(style[`border${side}Color`]) > 0;
  };
  const canvas = (() => {
    const body = getComputedStyle(document.body).backgroundColor;
    return alpha(body) > 0 ? body : getComputedStyle(document.documentElement).backgroundColor;
  })();
  const paintedAncestor = (el: Element) => {
    for (let parent = el.parentElement; parent; parent = parent.parentElement) {
      const background = getComputedStyle(parent).backgroundColor;
      if (alpha(background) > 0) return background;
    }
    return canvas;
  };
  const describe = (el: Element, why: string): Finding => {
    const rect = el.getBoundingClientRect();
    return {
      tag: el.tagName.toLowerCase(),
      cls: (el.getAttribute('class') || '').slice(0, 120),
      text: (el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 40),
      size: `${Math.round(rect.width)}x${Math.round(rect.height)}`,
      why,
    };
  };
  const sides = ['Top', 'Right', 'Bottom', 'Left'] as const;
  const cornerProps = [
    'borderTopLeftRadius',
    'borderTopRightRadius',
    'borderBottomRightRadius',
    'borderBottomLeftRadius',
  ] as const;
  const v2Scale = [0, 4, 6, 8, 12];
  const parseCorner = (raw: string, width: number, height: number): [number, number] => {
    const parts = raw.trim().split(/\s+/).filter(Boolean);
    const toPx = (token: string, dim: number) =>
      token.endsWith('%') ? (parseFloat(token) / 100) * dim : parseFloat(token) || 0;
    const rx = toPx(parts[0] || '0', width);
    const ry = toPx(parts[1] || parts[0] || '0', height);
    return [rx, ry];
  };
  const isAllowedV2Corner = (raw: string, width: number, height: number) => {
    const [rx, ry] = parseCorner(raw, width, height);
    const inScale = Math.abs(rx - ry) <= 0.5 && v2Scale.some((allowedPx) => Math.abs(rx - allowedPx) <= 0.5);
    const isNearSquare = Math.abs(width - height) <= 0.5;
    const isHalfPercent = isNearSquare && Math.abs(rx - width / 2) <= 0.5 && Math.abs(ry - height / 2) <= 0.5;
    return inScale || isHalfPercent;
  };
  const controlRadius = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--obs-radius-control')) * 16;

  const pills: Finding[] = [];
  const boxes: Finding[] = [];
  const radii: Finding[] = [];
  const v2Radii: Finding[] = [];
  const v2Shadows: Finding[] = [];
  const v2Effects: Finding[] = [];
  const v2Gradients: Finding[] = [];
  const v2BoxLines: Finding[] = [];
  const rootStyle = getComputedStyle(document.documentElement);
  const resolveRootColor = (token: string) => parseColor(rootStyle.getPropertyValue(token));
  const allowedV2BorderColors = [
    resolveRootColor('--af-v2-border-subtle'),
    resolveRootColor('--af-v2-warn-rule'),
    resolveRootColor('--af-v2-bad-rule'),
    resolveRootColor('--af-v2-warn-hairline'),
    resolveRootColor('--af-v2-bad-hairline'),
  ].filter((c): c is [number, number, number, number] => Boolean(c));
  // Dashboard shared addition (mirrors design_contract.rs): the Dashboard `*-rule` tone
  // tokens are legal on the inline-start (Left) side only, e.g. ok/accent notice and callout
  // rules and the focused selected-row cell of an Overview DataGrid.
  const dashboardLeftRuleColors = [
    resolveRootColor('--af-v2-ok-rule'),
    resolveRootColor('--af-v2-accent-rule'),
  ].filter((c): c is [number, number, number, number] => Boolean(c));
  const v2AccentColor = resolveRootColor('--af-v2-accent');
  const v2DotRingColor = resolveRootColor('--af-fg-muted');
  const checkV2BoxLines = (el: Element, s: CSSStyleDeclaration, isOverlay: boolean, prefix: string) => {
    if (isOverlay) return;
    // Matching the static rule in design_contract.rs: the only exempt dot outline is the
    // Live telemetry switch's off-state ring (each visible side at most 1.5px, in
    // `--af-fg-muted`). Any other dot border gets the normal box-line check.
    if (el.matches('.af-v2-dot') && sides.filter((side) => sideVisible(s, side)).every((side) =>
      parseFloat(s[`border${side}Width`]) <= 1.5
        && colorsMatch(parseColor(s[`border${side}Color`]), v2DotRingColor))) return;
    const isFocused = el.matches(':focus, :focus-visible, :focus-within');
    for (const side of sides) {
      if (!sideVisible(s, side)) continue;
      const rawColor = s[`border${side}Color`];
      const parsed = parseColor(rawColor);
      if (parsed && parsed[3] === 0) continue;
      const matchesAllowed = allowedV2BorderColors.some((allowedColor) => colorsMatch(parsed, allowedColor));
      const matchesFocusAccent = isFocused && colorsMatch(parsed, v2AccentColor);
      const matchesDashboardLeftRule = side === 'Left'
        && dashboardLeftRuleColors.some((c) => colorsMatch(parsed, c));
      if (!matchesAllowed && !matchesFocusAccent && !matchesDashboardLeftRule) {
        v2BoxLines.push(describe(
          el,
          `${prefix}non-overlay v2 border${side} color ${rawColor} is not --af-v2-border-subtle, a tone rule token, or transparent`,
        ));
        break;
      }
    }
  };
  const readBackdropFilter = (s: CSSStyleDeclaration) =>
    s.backdropFilter || (s as unknown as { webkitBackdropFilter?: string }).webkitBackdropFilter || '';
  const checkV2SurfaceStyle = (el: Element, s: CSSStyleDeclaration, isOverlay: boolean, prefix: string) => {
    if (!isOverlay && s.boxShadow && s.boxShadow !== 'none') {
      v2Shadows.push(describe(el, `${prefix}non-overlay v2 box-shadow ${s.boxShadow}`));
    }
    if (s.textShadow && s.textShadow !== 'none') {
      v2Shadows.push(describe(el, `${prefix}v2 text-shadow ${s.textShadow}`));
    }
    if (s.filter && /drop-shadow\(/i.test(s.filter)) {
      v2Effects.push(describe(el, `${prefix}v2 filter ${s.filter}`));
    }
    const backdrop = readBackdropFilter(s);
    if (backdrop && backdrop !== 'none') {
      v2Effects.push(describe(el, `${prefix}v2 backdrop-filter ${backdrop}`));
    }
    if (s.backgroundImage && /gradient\(/i.test(s.backgroundImage)) {
      v2Gradients.push(describe(el, `${prefix}v2 gradient ${s.backgroundImage}`));
    }
    checkV2BoxLines(el, s, isOverlay, prefix);
  };
  for (const el of root.querySelectorAll('*')) {
    // SVG shapes use their own geometry; native range and progress widgets draw their own tracks.
    if (el instanceof SVGElement || el.closest('svg')) continue;
    if (el.matches('progress, input[type="range"], input[type="checkbox"], input[type="radio"]')) continue;
    if (!visible(el)) continue;
    const style = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    const filled = alpha(style.backgroundColor) > 0;
    const anyBorder = sides.some((side) => sideVisible(style, side));

    // UI v2 ("Softened A") subtrees enforce the v2 radius scale {0, 4, 6, 8, 12}
    // (plus 50% on near-square boxes), overlay-only box-shadows, no text-shadow /
    // drop-shadow / backdrop-filter, and no gradients (including ::before/::after).
    if (el.closest('[data-ui="v2"]')) {
      if (filled || anyBorder) {
        for (const prop of cornerProps) {
          const raw = style[prop];
          if (!isAllowedV2Corner(raw, rect.width, rect.height)) {
            v2Radii.push(describe(
              el,
              `${prop} ${raw} is not in v2 radius scale {0, 4px, 6px, 8px, 12px, square 50%}`,
            ));
            break;
          }
        }
      }
      const isOverlay = el.matches('[popover], dialog, .af-menu, .af-modal, .af-popover, .af-v2-popover, .af-drawer, .af-v2-convos-drawer, .af-topo-help-popover, .af-chart-tooltip');
      checkV2SurfaceStyle(el, style, isOverlay, '');
      for (const pseudo of ['::before', '::after'] as const) {
        const pStyle = getComputedStyle(el, pseudo);
        if (!pStyle.content || pStyle.content === 'none' || pStyle.content === 'normal') continue;
        if (pStyle.display === 'none' || pStyle.visibility === 'hidden' || parseFloat(pStyle.opacity) === 0) continue;
        checkV2SurfaceStyle(el, pStyle, isOverlay, `${pseudo} `);
        const pFilled = alpha(pStyle.backgroundColor) > 0;
        const pAnyBorder = sides.some((side) => sideVisible(pStyle, side));
        const pWidth = parseFloat(pStyle.width);
        const pHeight = parseFloat(pStyle.height);
        if ((pFilled || pAnyBorder) && Number.isFinite(pWidth) && Number.isFinite(pHeight) && pWidth > 0 && pHeight > 0) {
          for (const prop of cornerProps) {
            const raw = pStyle[prop];
            if (!isAllowedV2Corner(raw, pWidth, pHeight)) {
              v2Radii.push(describe(
                el,
                `${pseudo} ${prop} ${raw} is not in v2 radius scale {0, 4px, 6px, 8px, 12px, square 50%}`,
              ));
              break;
            }
          }
        }
      }
      continue;
    }

    const allBorders = sides.every((side) => sideVisible(style, side));
    const corner = style.borderTopLeftRadius.split(' ')[0];
    const radius = corner.endsWith('%') ? (parseFloat(corner) / 100) * rect.height : parseFloat(corner) || 0;

    if ((filled || anyBorder) && rect.height >= 12 && radius >= rect.height / 2 - 0.5 && rect.width > rect.height + 0.5) {
      pills.push(describe(el, `radius ${corner} on a ${Math.round(rect.height)}px tall element`));
    }
    const isCircle = Math.abs(rect.width - rect.height) <= 0.5 && radius >= rect.height / 2 - 0.5;
    if ((filled || anyBorder) && radius > 0 && !isCircle && Math.abs(radius - controlRadius) > 0.5 && radius < rect.height / 2 - 0.5) {
      radii.push(describe(el, `radius ${corner} is not 0, the control radius, or a circle`));
    }
    if (el.childElementCount > 0 && rect.width >= 120 && rect.height >= 48 && !allowed.some((selector) => el.closest(selector))) {
      const tinted = filled && style.backgroundColor !== paintedAncestor(el);
      if (allBorders || tinted) boxes.push(describe(el, allBorders ? 'four-sided border' : `fill ${style.backgroundColor}`));
    }
  }
  return { pills, boxes, radii, v2Radii, v2Shadows, v2Effects, v2Gradients, v2BoxLines };
}

async function expectCleanV2Surface(page: Page, label: string) {
  const result = await page.evaluate(auditPaintedSurfaces, {
    scope: '#main-content .af-tab-content',
    allowed: ALLOWED_BOXES,
  });
  const stateFindings: Array<Finding & { state: string; kind: string }> = [];
  for (const [kind, list] of Object.entries(result)) {
    stateFindings.push(...list.map(finding => ({ state: label, kind, ...finding })));
  }
  expect(stateFindings, label).toEqual([]);
}

async function expectNoNarrowOverflow(page: Page, label: string) {
  const overflow = await page.evaluate(() => {
    const main = document.querySelector('main[data-dashboard-main]');
    return {
      docOverflow: document.documentElement.scrollWidth - window.innerWidth,
      mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
    };
  });
  expect(overflow.docOverflow, `${label} doc overflow`).toBeLessThanOrEqual(1);
  expect(overflow.mainOverflow, `${label} main overflow`).toBeLessThanOrEqual(1);
}

const V2_TOUCH_TARGET_SELECTOR = [
  '.af-v2-seg > button',
  '.af-tabs > [role="tab"]',
  '.af-segmented > button',
  '.af-actions > button',
  '.af-actions > a',
  '.af-menu-trigger',
  '.af-menu:popover-open > button',
  '.af-v2-btn',
  '.af-v2-btn-primary',
  '.af-v2-icon-btn',
  '.af-modal-head > .af-btn',
  '.af-release-link',
  '.af-svc-cred button',
].join(', ');

async function expectV2TouchTargets(
  page: Page,
  label: string,
  options: { scope?: string; minCount?: number } = {},
) {
  const scope = options.scope ?? '#main-content .af-tab-content';
  const minCount = options.minCount ?? 1;
  const audit = await page.evaluate(
    ({ rootSelector, controlSelector }) => {
      const root = document.querySelector(rootSelector);
      if (!root) {
        return { checked: 0, failures: [`Missing scope ${rootSelector}`] };
      }
      const seen = new Set<Element>();
      const failures: string[] = [];
      let checked = 0;

      for (const el of Array.from(root.querySelectorAll(controlSelector))) {
        if (seen.has(el)) continue;
        seen.add(el);
        if (!el.closest('[data-ui="v2"]')) continue;
        if (el.closest('[popover]:not(:popover-open)')) continue;
        if (el.closest('dialog:not([open])')) continue;
        const style = getComputedStyle(el);
        if (style.display === 'none' || style.visibility === 'hidden') continue;
        const rect = el.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) continue;

        checked += 1;
        if (rect.width < 43.9 || rect.height < 43.9) {
          const classes = typeof el.className === 'string'
            ? el.className.trim().split(/\s+/).filter(Boolean).slice(0, 4).join('.')
            : '';
          const name = (el.getAttribute('aria-label') || el.textContent || '').trim().replace(/\s+/g, ' ').slice(0, 40);
          failures.push(
            `${el.tagName.toLowerCase()}${classes ? `.${classes}` : ''} (${name || 'unnamed'}): ${rect.width.toFixed(1)}x${rect.height.toFixed(1)}px`,
          );
        }
      }
      return { checked, failures };
    },
    { rootSelector: scope, controlSelector: V2_TOUCH_TARGET_SELECTOR },
  );

  expect(audit.checked, `${label} touch target count`).toBeGreaterThanOrEqual(minCount);
  expect(audit.failures, `${label} touch targets >= 44x44`).toEqual([]);
}

// Production backend DTO shape: no `cpu_pct`/`memory_mb`, so Port
// lands in fact cell 3 of the 3-column grid, with a 5-digit reassigned port plus the
// "def :8989" tag. That pair once spilled ~8.6px past a 340px card.
const NO_METRICS_REASSIGNED_SERVICE = {
  id: 'sonarr-uhd',
  name: 'Sonarr UHD',
  slug: 'sonarr-uhd',
  status: 'running',
  version: '4.0.12',
  installed_version: '4.0.12',
  latest_version: '4.0.14',
  uptime: '19d 07h 45m',
  default_port: 8989,
  active_port: 18989,
  managed_by: 'systemd',
  process: 'sonarr',
  enabled: true,
  // An available update puts "Release notes for v4.0.14" in the Version
  // cell of the same card as the reassigned port, so the two must never intersect.
  update_available: true,
  update_url: 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.14',
};

// Computed background once the element has no running CSS transitions/animations,
// so a hover or state-change fade cannot be sampled mid-flight.
async function settledBackground(locator: Locator): Promise<string> {
  await expect.poll(
    () => locator.evaluate(el => el.getAnimations().filter(a => a.playState === 'running').length),
    { timeout: 5_000 },
  ).toBe(0);
  return locator.evaluate(el => getComputedStyle(el).backgroundColor);
}

function rgbaAlpha(color: string): number {
  if (color === 'transparent') return 0;
  const match = color.match(/rgba?\(([^)]+)\)/i);
  if (!match) return 1;
  const parts = match[1].split(/[\s,/]+/).filter(Boolean);
  return parts.length >= 4 ? Number.parseFloat(parts[3]) : 1;
}

// Long-copy fixtures. Retirement notices are the real `config/packages.json` copy:
// a 4-line clamp cut both, so their last sentence is what the tests read.
const READARR_RETIRED_DESC = 'Retired legacy book and audiobook manager. Upstream retired Readarr on June 27, 2025 due to unusable metadata; updates are frozen at 0.4.18.2805 and upstream discovery has been sunset. Existing lifecycle and data remain available; no unofficial fork is substituted.';
const AUTOSCAN_RETIRED_DESC = 'Legacy webhook media scanner for Plex/Jellyfin/Emby. Cloudbox Autoscan is archived and feature frozen; future integration incompatibilities will not receive upstream fixes. Existing lifecycle and data remain available.';
const LONG_PLUGIN_SCOPE = { method: 'POST', route: '/api/v1/auth/plugins/media-notifier/proxy/webhook' };
const LONG_CREDENTIAL_KEY = 'af_synth_sonarr_key_9f8e7d6c5b4a3f2e1d0c';

// The docs and capture fixture: no CPU or memory, so the card has exactly three facts
// (Version, Uptime, Port), with a reassigned 5-digit port and its "def :3004" tag.
const UPTIME_KUMA_SERVICE = {
  id: 'uptimekuma',
  name: 'Uptime Kuma',
  slug: 'uptimekuma',
  status: 'running',
  version: '1.23.16',
  installed_version: '1.23.16',
  latest_version: '1.23.17',
  update_available: true,
  update_url: 'https://github.com/louislam/uptime-kuma/releases/tag/1.23.17',
  uptime: '19d 07h 45m',
  default_port: 3004,
  active_port: 13004,
  wired: true,
  auto_configured: true,
  managed_by: 'systemd',
  process: 'uptime-kuma',
  health: 'healthy',
  enabled: true,
  components: [{ unit: 'uptime-kuma.service', status: 'running', role: 'required' }],
};

// Every `.af-mkt-desc` on the page is unclamped and shows its last word inside its own box.
async function expectMarketplaceDescriptionsUnclamped(page: Page, label: string, mustShow: string[]) {
  const audit = await page.evaluate((needles) => {
    const failures: string[] = [];
    const descs = Array.from(document.querySelectorAll<HTMLElement>('[data-ui="v2"] .af-mkt-desc'))
      .filter(el => el.getClientRects().length > 0);
    for (const el of descs) {
      const card = el.closest('article');
      const name = card?.getAttribute('aria-label') ?? card?.querySelector('h3')?.textContent?.trim() ?? '?';
      const style = getComputedStyle(el);
      const clamp = style.getPropertyValue('-webkit-line-clamp') || (style as unknown as Record<string, string>).webkitLineClamp || 'none';
      if (clamp !== 'none' && clamp !== '') failures.push(`${name}: -webkit-line-clamp ${clamp}`);
      if (el.scrollHeight > el.clientHeight + 1) {
        failures.push(`${name}: description cut off (scrollHeight ${el.scrollHeight} > clientHeight ${el.clientHeight})`);
      }
      // The last glyph must paint inside the description's own box (and its clip ancestors).
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      let last: Text | null = null;
      for (let n = walker.nextNode(); n; n = walker.nextNode()) {
        if ((n.textContent ?? '').trim()) last = n as Text;
      }
      if (last) {
        const text = last.textContent ?? '';
        const end = text.trimEnd().length;
        const range = document.createRange();
        range.setStart(last, Math.max(0, end - 1));
        range.setEnd(last, end);
        const glyph = range.getBoundingClientRect();
        for (let box: HTMLElement | null = el; box && box !== card?.parentElement; box = box.parentElement) {
          const cs = getComputedStyle(box);
          if (box !== el && cs.overflowY === 'visible' && cs.overflowX === 'visible') continue;
          const r = box.getBoundingClientRect();
          if (glyph.bottom > r.bottom + 1 || glyph.right > r.right + 1) {
            failures.push(`${name}: last glyph (${glyph.right.toFixed(1)},${glyph.bottom.toFixed(1)}) outside ${box.className || box.tagName} (${r.right.toFixed(1)},${r.bottom.toFixed(1)})`);
            break;
          }
        }
      }
    }
    const shown = descs.map(el => (el.textContent ?? '').replace(/\s+/g, ' ').trim());
    const missing = needles.filter(n => !shown.some(t => t.endsWith(n)));
    return { checked: descs.length, failures, missing };
  }, mustShow);
  expect(audit.checked, `${label}: descriptions checked`).toBeGreaterThan(0);
  expect(audit.missing, `${label}: descriptions end with their last sentence`).toEqual([]);
  expect(audit.failures, `${label}: descriptions are unclamped`).toEqual([]);
}

type PeerAccess = Record<'services' | 'marketplace' | 'settings' | 'files' | 'users' | 'network' | 'updates' | 'transcoding', string>;

// A locked peer (no Marketplace or Services read) for the forbidden state.
function lockedPeerSnapshot() {
  return singlePeerSnapshot({
    id: 'peer-locked',
    name: 'Locked Edge',
    access: {
      services: 'none',
      marketplace: 'none',
      settings: 'read',
      files: 'read',
      users: 'none',
      network: 'read',
      updates: 'none',
      transcoding: 'none',
    },
  });
}

// A peer with full write access. Its id hashes to a non-amber server accent
// (`state/server.rs` `server_accent`); the banner test reads the accent from the banner.
function writablePeerSnapshot() {
  return singlePeerSnapshot({
    id: 'peer-vega',
    name: 'Vega Media',
    access: {
      services: 'write',
      marketplace: 'write',
      settings: 'write',
      files: 'write',
      users: 'read',
      network: 'write',
      updates: 'write',
      transcoding: 'write',
    },
  });
}

function singlePeerSnapshot(peer: { id: string; name: string; access: PeerAccess }) {
  const now = new Date().toISOString();
  const caps = ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'];
  const key = Buffer.alloc(32, 9).toString('base64');
  return {
    identity: { wg_pubkey: key, tunnel_ip: '10.231.0.10', wg_port: 51821, listen_port: 51821, created_at: now },
    local_protocol_version: 1,
    peer_protocol: 1,
    local_capabilities: caps,
    capabilities: caps,
    rtt_warn_ms: 120,
    peers: [{
      id: peer.id,
      name: peer.name,
      wg_pubkey: key,
      tunnel_ip: '10.231.0.21',
      endpoint: '192.0.2.21',
      wg_port: 51821,
      state: 'active',
      peer_version: '4.0.0',
      peer_protocol: 1,
      capabilities: caps,
      compatibility: 'compatible',
      missing_capabilities: [],
      rtt_ms: 9,
      high_latency: false,
      last_ok_at: now,
      last_error: null,
      consecutive_failures: 0,
      pending_attempt_id: null,
      pending_expires_at: null,
      created_at: now,
      updated_at: now,
      grants: {
        inbound: null,
        outbound: {
          id: `grant-${peer.id}`,
          run_as_user_id: 1,
          access: peer.access,
          created_by: 'admin',
          created_at: now,
        },
      },
      exports: [],
      mounts: [],
      transcode_worker: null,
    }],
    pairing_windows: [],
    pairing_attempts: [],
    detected_endpoints: [{ address: '192.0.2.20', interface: 'eth0', family: 'ipv4', recommended: true }],
  };
}

// The Marketplace toolbar stays, disabled, with its fill, and no fake count.
async function expectMarketplaceToolbarDisabled(page: Page, label: string) {
  const root = page.locator('section.af-marketplace[data-ui="v2"]');
  const search = root.getByRole('searchbox', { name: 'Search applications', exact: true });
  const category = root.getByRole('combobox', { name: 'Category', exact: true });
  await expect(search, `${label}: search is present`).toBeVisible({ timeout: 15_000 });
  await expect(category, `${label}: category is present`).toBeVisible();
  await expect(search, `${label}: search is disabled`).toBeDisabled();
  await expect(category, `${label}: category is disabled`).toBeDisabled();
  for (const [name, control] of [['search', search], ['category', category]] as const) {
    // The inline select paints its fill on its `.af-v2-select--inline` label; the search box on itself.
    const owner = control.locator('xpath=ancestor-or-self::*[contains(concat(" ", normalize-space(@class), " "), " af-v2-select--inline ")][1]');
    const painter = (await owner.count()) ? owner : control;
    const fill = await settledBackground(painter);
    expect(rgbaAlpha(fill), `${label}: disabled ${name} keeps its fill (${fill})`).toBeGreaterThan(0);
  }
  await expect(root.getByText(/\bmatching ·/), `${label}: no "{n} matching · {total}" summary`).toHaveCount(0);
}

// Rose label on a transparent row; the danger tint is for hover and
// focus-visible only. Covers enabled and disabled danger items alike.
async function expectDangerMenuItemsTransparentAtRest(page: Page, label: string) {
  const menu = page.locator('.af-menu:popover-open').first();
  await expect(menu).toBeVisible({ timeout: 10_000 });
  // Park the pointer away from the popover and drop focus so nothing is hovered or focus-visible.
  await page.mouse.move(1, 1);
  await page.evaluate(() => {
    const active = document.activeElement as HTMLElement | null;
    if (active && active.closest('.af-menu')) active.blur();
  });
  const dangerItems = menu.locator(':scope > [data-tone="danger"]');
  const count = await dangerItems.count();
  expect(count, `${label}: danger items in the open menu`).toBeGreaterThan(0);
  for (let i = 0; i < count; i += 1) {
    const item = dangerItems.nth(i);
    const name = ((await item.textContent()) ?? '').trim();
    const background = await settledBackground(item);
    expect(rgbaAlpha(background), `${label}: "${name}" background at rest (${background})`).toBe(0);
  }
  const firstEnabled = menu.locator(':scope > [data-tone="danger"]:not(:disabled):not([aria-disabled="true"])').first();
  if (await firstEnabled.count()) {
    await firstEnabled.hover();
    await expect.poll(
      async () => rgbaAlpha(await settledBackground(firstEnabled)),
      { message: `${label}: danger item gains its tint on hover` },
    ).toBeGreaterThan(0);
    await page.mouse.move(1, 1);
  }
}

async function setupPopulatedServicesV2Audit(
  page: Page,
  options: {
    theme: 'dark' | 'light';
    touchMode?: boolean;
    withNoMetricsService?: boolean;
    withUptimeKuma?: boolean;
    credentialApiKey?: string;
  },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });
  const extraServices = {
    ...(options.withNoMetricsService ? { [NO_METRICS_REASSIGNED_SERVICE.id]: NO_METRICS_REASSIGNED_SERVICE } : {}),
    ...(options.withUptimeKuma ? { [UPTIME_KUMA_SERVICE.id]: UPTIME_KUMA_SERVICE } : {}),
  };
  await page.route(/\/api\/v1\/auth\/services(?:\?.*)?$/, route => route.fulfill({
    json: {
      ...extraServices,
      'aetherflow-api': {
        id: 'aetherflow-api',
        name: 'AetherFlow API',
        slug: 'aetherflow-api',
        status: 'running',
        version: '4.0.1',
        installed_version: '4.0.1',
        latest_version: '4.0.1',
        uptime: '42d 11h',
        cpu_pct: 1.2,
        memory_mb: 142.0,
        default_port: 8080,
        active_port: 8080,
        managed_by: 'systemd',
        process: 'aetherflow-api',
        enabled: true,
      },
      sonarr: {
        id: 'sonarr',
        name: 'Sonarr',
        slug: 'sonarr',
        status: 'running',
        version: '4.0.12',
        installed_version: '4.0.12',
        latest_version: '4.0.14',
        update_available: true,
        update_url: 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.14',
        uptime: '14d 2h',
        cpu_pct: 0.8,
        memory_mb: 245.5,
        default_port: 8989,
        active_port: 18989,
        managed_by: 'systemd',
        process: 'sonarr',
        has_web_ui: true,
        launch_url: 'https://sonarr.atlas.example.com',
        enabled: true,
        units: ['sonarr.service', 'sonarr-worker.service'],
        credentials: {
          username: 'sonarr-admin',
          api_key: options.credentialApiKey ?? 'af_synth_sonarr_key_9f8e7d6c',
        },
      },
      bazarr: {
        id: 'bazarr',
        name: 'Bazarr',
        slug: 'bazarr',
        status: 'install_failed',
        health: 'unhealthy',
        needs_attention: true,
        managed_by: 'systemd',
        process: 'bazarr',
        enabled: false,
        last_job: {
          action: 'install',
          status: 'failed',
          sanitized_summary: 'Dependency checksum mismatch on post-install hook.',
          service_units: ['bazarr.service'],
        },
      },
      radarr: {
        id: 'radarr',
        name: 'Radarr',
        slug: 'radarr',
        status: 'running',
        needs_attention: true,
        health: 'degraded',
        managed_by: 'systemd',
        process: 'radarr',
        has_web_ui: true,
        enabled: true,
        components: [
          { unit: 'radarr.service', status: 'running', role: 'required' },
          { unit: 'radarr-worker.service', status: 'failed', role: 'worker' },
        ],
      },
      jellyfin: {
        id: 'jellyfin',
        name: 'Jellyfin',
        slug: 'jellyfin',
        status: 'stopped',
        wired: true,
        version: '10.10.3',
        installed_version: '10.10.3',
        default_port: 8096,
        active_port: 8096,
        managed_by: 'systemd',
        process: 'jellyfin',
        has_web_ui: true,
        enabled: false,
      },
      outlinevpn: {
        id: 'outlinevpn',
        name: 'Outline VPN',
        slug: 'outlinevpn',
        status: 'running',
        version: '1.12.0',
        installed_version: '1.12.0',
        default_port: 28441,
        active_port: 28441,
        managed_by: 'systemd',
        process: 'outline-ss-server',
        enabled: true,
      },
    },
  }));
  await page.route(/\/api\/v1\/admin\/services\/restart\/status(?:\?.*)?$/, route => route.fulfill({
    json: {
      job_unit: 'aetherflow-self-update-restart-aetherflow-api-1234567890abcdef.service',
      completed: false,
      success: false,
      status: 'running',
      state: 'running',
    },
  }));
  await page.route(/\/api\/v1\/admin\/logs(?:\?.*)?$/, route => route.fulfill({
    json: {
      logs: [
        { timestamp: '2026-12-03T11:02:14Z', level: 'INFO', message: 'Starting sonarr.service on port 18989' },
        { timestamp: '2026-12-03T11:03:02Z', level: 'WARN', message: 'Indexer sync exceeded 2500ms budget' },
        { timestamp: '2026-12-03T11:04:19Z', level: 'ERROR', message: 'Database locked during RSS refresh' },
      ],
    },
  }));
  await page.route(/\/api\/v1\/auth\/ai\/support(?:\?.*)?$/, route => route.fulfill({
    json: {
      reply: 'SQLite WAL lock contention detected in sonarr-worker.',
      proposed_action: {
        title: 'Restart sonarr-worker.service',
        action: 'restart_unit',
        description: 'systemctl restart sonarr-worker.service',
      },
    },
  }));
  await page.route(/\/api\/v1\/admin\/services\/outlinevpn\/manager-config(?:\?.*)?$/, route => route.fulfill({
    json: {
      manager_config: JSON.stringify({
        apiUrl: 'https://vpn.atlas.example.com:28441/ExampleSyntheticPath01',
        certSha256: '0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF',
      }),
    },
  }));
  await page.addInitScript(({ theme, touchMode }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
    const now = Date.now();
    window.localStorage.setItem('af-core-restart-receipts', JSON.stringify({
      'aetherflow-api': {
        key: 'aetherflow-api',
        target: 'aetherflow-api',
        label: 'AetherFlow API',
        job_unit: 'aetherflow-self-update-restart-aetherflow-api-1234567890abcdef.service',
        started_at_ms: now - 10_000,
        deadline_ms: now + 170_000,
        phase: 'waiting_for_job',
      },
    }));
  }, { theme: options.theme, touchMode: Boolean(options.touchMode) });
}

async function setupPopulatedMarketplaceV2Audit(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean; withLongCopy?: boolean; member?: boolean; enableWS?: boolean },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, {
    authenticated: true,
    setupRequired: false,
    preserveStorage: true,
    ...(options.member ? { userRole: 'user' as const } : {}),
    ...(options.enableWS ? { enableWS: true } : {}),
  });
  await installOutlineMocks(page, { variant: 'running' });
  const apps = [
    {
      id: 'sonarr',
      name: 'Sonarr',
      desc: 'TV automation for media libraries.',
      hits: 12400,
      category: 'Arr Stack',
      status: 'running',
      progress: 0,
      installed_version: '4.0.12',
      latest_version: '4.0.14',
      update_available: true,
      update_url: 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.14',
      default_port: 8989,
      has_web_ui: true,
      launch_url: 'https://sonarr.atlas.example.com',
      inventory_known: true,
      inventory_authenticated: true,
    },
    {
      id: 'autobrr',
      name: 'Autobrr',
      desc: 'Modern download automation for releases.',
      hits: 8400,
      category: 'Automation',
      status: 'installing',
      job_id: 'job-autobrr-4001',
      progress: 64,
      log_line: 'Configuring systemd unit autobrr.service…',
      started_at: '2026-12-03T11:08:00Z',
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    },
    {
      id: 'lidarr',
      name: 'Lidarr',
      desc: 'Music collection manager.',
      hits: 5100,
      category: 'Arr Stack',
      status: 'failed',
      progress: 0,
      installed_version: '2.8.2',
      latest_version: '2.8.2',
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
      last_job: {
        job_id: 'job-lidarr-3992',
        action: 'install',
        status: 'failed',
        started_at: '2026-12-03T11:03:00Z',
        finished_at: '2026-12-03T11:03:40Z',
        sanitized_summary: 'Checksum verification failed for release archive.',
      },
    },
    {
      id: 'rclone',
      name: 'Rclone',
      desc: 'Cloud storage sync utility.',
      hits: 7200,
      category: 'Utilities',
      status: 'uninstalled',
      progress: 0,
      latest_version: '1.68.2',
      update_available: false,
      retained_data_present: true,
      inventory_known: true,
      inventory_authenticated: true,
    },
    {
      id: 'filebrowser',
      name: 'File Browser',
      desc: 'Web file management interface.',
      hits: 6300,
      category: 'Utilities',
      status: 'available',
      progress: 0,
      requires_confirmation: true,
      config_schema: {
        type: 'object',
        required: ['media_root', 'bind_port'],
        properties: {
          media_root: { type: 'string' },
          bind_port: { type: 'integer' },
        },
      },
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    },
    {
      id: 'readarr',
      name: 'Readarr',
      desc: 'Book collection manager (retired upstream).',
      hits: 2100,
      category: 'Arr Stack',
      status: 'retired',
      progress: 0,
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    },
  ];
  if (options.withLongCopy) {
    // The real retirement notices, plus a second retired card (Autoscan).
    const readarr = apps.find(app => app.id === 'readarr');
    if (readarr) readarr.desc = READARR_RETIRED_DESC;
    apps.push({
      id: 'autoscan',
      name: 'Autoscan',
      desc: AUTOSCAN_RETIRED_DESC,
      hits: 1800,
      category: 'Media',
      status: 'retired',
      progress: 0,
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    });
  }
  await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, route => route.fulfill({ json: apps }));
  await page.route(/\/api\/v1\/auth\/packages\/[^/]+\/progress(?:\?.*)?$/, route => route.fulfill({
    json: {
      job_id: 'job-autobrr-4001',
      action: 'install',
      status: 'installing',
      progress: 64,
      log_line: 'Configuring systemd unit autobrr.service…',
      logs: [
        '[11:08:01] Resolving package manifest for autobrr v1.58.0',
        '[11:08:09] Allocating internal port 7474',
        '[11:08:14] Configuring systemd unit autobrr.service…',
      ],
    },
  }));
  await page.route(/\/api(\/v1)?\/auth\/plugins(?:\?.*)?$/, route => route.fulfill({
    json: {
      plugins: [
        {
          id: 'telemetry-inspector',
          name: 'Telemetry Inspector',
          version: '1.4.2',
          description: 'Inspect live host metrics and WebSocket payload timings.',
          enabled: true,
          healthy: true,
          status: 'healthy',
          granted_scopes: [
            { method: 'GET', route: '/api/v1/auth/system/metrics' },
          ],
        },
        {
          id: 'media-notifier',
          name: 'Media Notifier',
          version: '0.9.4',
          description: 'Forwards completed downloads to webhook channels.',
          enabled: true,
          healthy: false,
          status: 'degraded',
          granted_scopes: [
            { method: 'GET', route: '/api/v1/auth/notifications' },
            ...(options.withLongCopy ? [LONG_PLUGIN_SCOPE] : []),
          ],
        },
        {
          id: 'backup-auditor',
          name: 'Backup Auditor',
          version: '2.1.0',
          description: 'Verifies archive checksums after nightly snapshots.',
          enabled: false,
          healthy: false,
          status: 'stopped',
          granted_scopes: [],
        },
      ],
      rejected: [
        { id: 'legacy-widget', error: 'Manifest requests undeclared privileged scope' },
      ],
    },
  }));
  await page.addInitScript(({ theme, touchMode }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
  }, { theme: options.theme, touchMode: Boolean(options.touchMode) });
}

// FlowAI computed styles as landed on nightly (measured on the nightly bundle), per
// theme, at the sites a shared skin could reach: the approval facts, its arrow icon and
// JSON, the conversation row "⋯" and its menu, the model select and the busy "New
// conversation" button.
const FLOWAI_LANDED_STYLES: Record<'dark' | 'light', Record<string, unknown>> = {
  dark: {
    approvalFacts: {
      display: 'flex',
      gridTemplateColumns: 'none',
      gap: '0px',
      marginLeft: '48px',
      marginTop: '10px',
      dt: { fontSize: '11.5px', lineHeight: '17.25px', whiteSpace: 'normal' },
      dd: { fontSize: '13px', lineHeight: '19.5px', whiteSpace: 'normal', textOverflow: 'clip' },
    },
    reviewInboxIcon: { width: '16px', height: '16px' },
    approvalJson: {
      padding: '12px 14px',
      lineHeight: '18px',
      fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace',
      backgroundColor: 'rgb(9, 12, 19)',
    },
    rowTrigger: { display: 'flex', lineHeight: '20px', borderTopStyle: 'none', whiteSpace: 'normal' },
    rowMenu: { width: 112, minWidth: '112px', maxWidth: '320px', backgroundColor: 'rgb(12, 16, 24)' },
    rowMenuDelete: {
      color: 'rgb(254, 205, 211)',
      iconColor: 'rgb(254, 205, 211)',
      minHeight: '32px',
      lineHeight: '20px',
    },
    modelSelect: {
      height: '32px',
      minHeight: '32px',
      lineHeight: '15.6px',
      backgroundImage:
        `url("data:image/svg+xml,%3csvg xmlns='http://www.w3.org/2000/svg' width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='%2378869c' stroke-width='1.75' stroke-linecap='round' stroke-linejoin='round'%3e%3cpath d='m6 9 6 6 6-6'/%3e%3c/svg%3e")`,
    },
    newConversationBusy: { opacity: '0.6', color: 'rgb(115, 132, 156)' },
  },
  light: {
    approvalFacts: {
      display: 'flex',
      gridTemplateColumns: 'none',
      gap: '0px',
      marginLeft: '48px',
      marginTop: '10px',
      dt: { fontSize: '11.5px', lineHeight: '17.25px', whiteSpace: 'normal' },
      dd: { fontSize: '13px', lineHeight: '19.5px', whiteSpace: 'normal', textOverflow: 'clip' },
    },
    reviewInboxIcon: { width: '16px', height: '16px' },
    approvalJson: {
      padding: '12px 14px',
      lineHeight: '18px',
      fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", "Courier New", monospace',
      backgroundColor: 'rgb(247, 248, 251)',
    },
    rowTrigger: { display: 'flex', lineHeight: '20px', borderTopStyle: 'none', whiteSpace: 'normal' },
    rowMenu: { width: 112, minWidth: '112px', maxWidth: '320px', backgroundColor: 'rgb(255, 255, 255)' },
    rowMenuDelete: {
      color: 'rgb(159, 18, 57)',
      iconColor: 'rgb(159, 18, 57)',
      minHeight: '32px',
      lineHeight: '20px',
    },
    modelSelect: {
      height: '32px',
      minHeight: '32px',
      lineHeight: '15.6px',
      backgroundImage:
        `url("data:image/svg+xml,%3csvg xmlns='http://www.w3.org/2000/svg' width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='%235b6b82' stroke-width='1.75' stroke-linecap='round' stroke-linejoin='round'%3e%3cpath d='m6 9 6 6 6-6'/%3e%3c/svg%3e")`,
    },
    newConversationBusy: { opacity: '0.6', color: 'rgb(82, 98, 119)' },
  },
};

function buildSeededFlowAiAuditThreads() {
  const now = Date.now();
  const created = new Date(now - 10 * 60_000).toISOString();
  const replied = new Date(now - 9 * 60_000).toISOString();
  const earlier = new Date(now - 26 * 3600_000).toISOString();
  return [
    {
      id: 'thread-v2-audit-main',
      title: 'Balance NVENC transcodes on atlas.example.com',
      createdAt: created,
      messages: [
        {
          role: 'user',
          at: created,
          text: 'Check NVENC saturation and transcode cache pressure on atlas.example.com.',
        },
        {
          role: 'assistant',
          at: replied,
          model: 'gemini-4-argon',
          provider: 'gemini',
          text: [
            '## Transcode summary',
            '',
            'Stale HLS segments occupy **41.6 GiB** on `/mnt/nvme-cache`.',
            '',
            '| Node | GPU | Active Streams | Cache Free | NVENC Queue | Headroom | Path Parity |',
            '| --- | --- | --- | --- | --- | --- | --- |',
            '| atlas.example.com | RTX 4000 Ada | 6 | 14.2 GiB | 2 | 48% | OK |',
            '| vega.example.com | RTX A2000 | 2 | 112.8 GiB | 0 | 82% | OK |',
            '',
            '```toml',
            '[transcode.cache]',
            'prune_older_than_hours = 48',
            '```',
          ].join('\n'),
          payload: {
            action: 'prune_transcode_cache',
            target: 'atlas.example.com',
            risk_level: 'low',
          },
          pending_actions: [
            { id: 412, action: 'prune_transcode_cache', status: 'pending', risk_level: 'low' },
          ],
        },
      ],
    },
    {
      id: 'thread-v2-audit-other',
      title: 'Inspect ZFS scrub latency on vega.example.com',
      createdAt: earlier,
      messages: [
        { role: 'user', at: earlier, text: 'Why did ZFS scrub latency spike?' },
        { role: 'assistant', at: earlier, model: 'gemini-4-argon', provider: 'gemini', text: 'Scrub overlapped with nightly backup sync.' },
      ],
    },
  ];
}

async function setupSeededFlowAiAudit(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      aiProvider: 'gemini',
      aiModel: 'gemini-4-argon',
      geminiApiKey: '****',
      openaiApiKey: '****',
      ollamaEndpoint: 'http://127.0.0.1:11434',
      configuredAiProviders: ['gemini', 'openai', 'ollama'],
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: aiCatalog([
      { id: 'gemini', kind: 'cloud', models: ['gemini-4-argon', 'gemini-3.8-flash'] },
      { id: 'openai', kind: 'cloud', models: ['gpt-6.2-sol', 'chat-latest'] },
      { id: 'ollama', kind: 'local', models: ['llama3.2:latest', 'qwen2.5-coder:7b'] },
    ], 'gemini'),
  }));
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, route => route.fulfill({
    status: 503,
    json: {
      code: 'PROVIDER_UNAVAILABLE',
      message: 'Upstream inference gateway timed out (503 Service Unavailable).',
    },
  }));
  const threads = buildSeededFlowAiAuditThreads();
  await page.addInitScript(({ theme, touchMode, seededThreads }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
    window.sessionStorage.setItem('aetherflow-ai-sessions:1', JSON.stringify(seededThreads));
  }, { theme: options.theme, touchMode: Boolean(options.touchMode), seededThreads: threads });
}

test.describe('one-surface layout', () => {
  test.skip(({ browserName }) => browserName !== 'chromium', 'The computed-style audit runs once, in Chromium.');

  test('keeps all fifteen dashboard pages inside the main pane across foldable widths', async ({ page }) => {
    await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
    await installAetherFlowMocks(page, { preserveStorage: true });
    await installOutlineMocks(page, { variant: 'running' });
    await page.addInitScript(() => {
      localStorage.setItem('aetherflow-sidebar-pinned', 'true');
      localStorage.setItem('aetherflow-touch-mode', 'on');
    });
    await page.goto('/');
    const main = page.locator('main[data-dashboard-main]');
    for (const tab of TABS) {
      await page.setViewportSize({ width: 884, height: 842 });
      await page.getByTestId(`nav-${tab}`).click();
      await expect(page.getByTestId(`nav-${tab}`)).toHaveAttribute('aria-current', 'page');
      for (const width of [884, 768, 390, 320]) {
        await page.setViewportSize({ width, height: 842 });
        const overflow = await main.evaluate(el => el.scrollWidth - el.clientWidth);
        expect.soft(overflow, `${tab} at ${width}px`).toBeLessThanOrEqual(1);
      }
      if (tab === 'network') {
        for (const subtab of NETWORK_SUBTABS) {
          await page.setViewportSize({ width: 884, height: 842 });
          await page.getByRole('tab', { name: subtab, exact: true }).click();
          for (const width of [884, 768, 390, 320]) {
            await page.setViewportSize({ width, height: 842 });
            const overflow = await main.evaluate(el => el.scrollWidth - el.clientWidth);
            expect.soft(overflow, `${tab}: ${subtab} at ${width}px`).toBeLessThanOrEqual(1);
          }
        }
      }
    }
  });

  for (const theme of ['dark', 'light'] as const) {
    test(`every tab paints no cards, wells, or pills in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      // Anything the shared mocks do not cover fails closed instead of reaching a real API.
      await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await installOutlineMocks(page, { variant: 'running' });
      await page.goto('/');
      await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
      if (await page.locator('html').getAttribute('data-theme') !== theme) {
        await page.locator('header button[aria-pressed]').click();
      }
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      const findings: Array<Finding & { tab: string; kind: string }> = [];
      for (const tab of TABS) {
        await test.step(tab, async () => {
          const nav = page.getByTestId(`nav-${tab}`);
          await nav.click();
          await expect(nav).toHaveAttribute('aria-current', 'page');
          await page.waitForLoadState('networkidle');
          const audit = async (name: string) => {
            const result = await page.evaluate(auditPaintedSurfaces, {
              scope: '#main-content .af-tab-content',
              allowed: ALLOWED_BOXES,
            });
            for (const [kind, list] of Object.entries(result)) {
              findings.push(...list.map(finding => ({ tab: name, kind, ...finding })));
            }
          };
          await audit(tab);
          if (tab === 'network') {
            for (const subtab of NETWORK_SUBTABS) {
              await page.getByRole('tab', { name: subtab, exact: true }).click();
              await page.waitForLoadState('networkidle');
              await audit(`${tab}: ${subtab}`);
            }
            return;
          }
          if (tab !== 'settings') return;
          for (const subtab of SETTINGS_SUBTABS) {
            await page.getByRole('tab', { name: subtab, exact: true }).click();
            await page.waitForLoadState('networkidle');
            await audit(`${tab}: ${subtab}`);
          }
        });
      }
      expect(findings).toEqual([]);
    });

    test(`FlowAI v2 populated state passes flat surface audit in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededFlowAiAudit(page, { theme });
      await page.goto('/?tab=ai');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
      await expect(log.locator('table').first()).toBeVisible();
      await expect(log.locator('pre').first()).toBeVisible();
      await expect(page.locator('.af-v2-approval').first()).toBeVisible();
      await expect(page.locator('.af-v2-convo-item[data-active="true"]').first()).toBeVisible();

      // Trigger a send failure so the rose left-rule failure notice is audited alongside
      // the populated transcript, table, code block, approval callout, and active row.
      await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Verify node backlog.');
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect(page.locator('.af-v2-failure').first()).toBeVisible();
      await page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        return Promise.all(
          document.getAnimations()
            .filter(anim => anim instanceof CSSTransition)
            .map(anim => anim.finished.catch(() => {})),
        );
      });

      const audit = async (label: string) => {
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings: Array<Finding & { state: string; kind: string }> = [];
        for (const [kind, list] of Object.entries(result)) {
          stateFindings.push(...list.map(finding => ({ state: label, kind, ...finding })));
        }
        expect(stateFindings, `${theme} FlowAI v2 ${label}`).toEqual([]);
      };

      await audit('populated-with-failure');

      // B4-6: Toggle Live telemetry off so `.af-v2-dot` renders its hollow `--af-fg-muted` ring
      // and exercises the narrow off-state-ring exemption in `checkV2BoxLines`.
      const settleComposerTransitions = () => page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        return Promise.all(
          document.getAnimations()
            .filter(anim => anim instanceof CSSTransition)
            .map(anim => anim.finished.catch(() => {})),
        );
      });
      const telemetrySwitch = page.getByRole('switch', {
        name: 'Attach live telemetry and service health',
        exact: true,
      });
      await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'true');
      await telemetrySwitch.click();
      await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'false');
      await settleComposerTransitions();
      await audit('populated-telemetry-off');
      await telemetrySwitch.click();
      await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'true');
      await settleComposerTransitions();

      // Also audit the open model picker popover overlay.
      await page.locator('#flowai-model-chip').click();
      await expect(page.locator('#flowai-model-popover')).toBeVisible();
      await audit('model-picker-open');
      await page.keyboard.press('Escape');
      await expect(page.locator('#flowai-model-popover')).toBeHidden();

      // Also audit the configured welcome state with suggestion cards. On a fine pointer the
      // welcome composer takes focus on entry, so let its border finish the focus transition
      // first: the settled accent border is exempt while focused, a mid-transition blend is not.
      await page.getByRole('button', { name: 'New conversation', exact: true }).click();
      await expect(page.locator('.af-v2-sugg-card')).toHaveCount(4);
      await expect(page.getByRole('textbox', { name: 'Message FlowAI', exact: true })).toBeFocused();
      await page.evaluate(() => Promise.all(
        document.getAnimations()
          .filter(anim => anim instanceof CSSTransition)
          .map(anim => anim.finished.catch(() => {})),
      ));
      await audit('welcome-configured');
    });

    test(`FlowAI v2 populated state stays flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await setupSeededFlowAiAudit(page, { theme, touchMode: true });
      await page.goto('/?tab=ai');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');

      const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
      await expect(log.locator('table').first()).toBeVisible();
      await expect(log.locator('pre').first()).toBeVisible();
      await expect(page.locator('.af-v2-approval').first()).toBeVisible();

      await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Verify mobile failure state.');
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect(page.locator('.af-v2-failure').first()).toBeVisible();
      await page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
        return Promise.all(
          document.getAnimations()
            .filter(anim => anim instanceof CSSTransition)
            .map(anim => anim.finished.catch(() => {})),
        );
      });

      const overflow = await page.evaluate(() => {
        const main = document.querySelector('main[data-dashboard-main]');
        return {
          docOverflow: document.documentElement.scrollWidth - window.innerWidth,
          mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
        };
      });
      expect(overflow.docOverflow, `${theme} 390px doc overflow`).toBeLessThanOrEqual(1);
      expect(overflow.mainOverflow, `${theme} 390px main overflow`).toBeLessThanOrEqual(1);

      const populatedResult = await page.evaluate(auditPaintedSurfaces, {
        scope: '#main-content .af-tab-content',
        allowed: ALLOWED_BOXES,
      });
      const populatedFindings = Object.entries(populatedResult).flatMap(([kind, list]) =>
        list.map(finding => ({ state: `${theme}-touch-populated`, kind, ...finding })),
      );
      expect(populatedFindings).toEqual([]);

      // Open the modal conversations drawer so the active row & drawer overlay are audited too.
      await page.getByRole('button', { name: 'Conversations', exact: true }).click();
      const drawer = page.locator('#flowai-conversations-drawer');
      await expect(drawer).toBeVisible();
      await expect(drawer.locator('.af-v2-convo-item[data-active="true"]').first()).toBeVisible();

      const drawerResult = await page.evaluate(auditPaintedSurfaces, {
        scope: '#main-content .af-tab-content',
        allowed: ALLOWED_BOXES,
      });
      const drawerFindings = Object.entries(drawerResult).flatMap(([kind, list]) =>
        list.map(finding => ({ state: `${theme}-touch-drawer`, kind, ...finding })),
      );
      expect(drawerFindings).toEqual([]);
    });

    test(`Services v2 populated state passes flat surface audit in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupPopulatedServicesV2Audit(page, { theme });
      await page.goto('/?tab=services');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('section.af-services[data-ui="v2"]')).toBeVisible();
      await expect(page.locator('article.af-service-tile')).toHaveCount(6);
      await expect(page.getByText(/aetherflow-self-update-restart-aetherflow-api/)).toBeVisible();

      await expectCleanV2Surface(page, `${theme} Services v2 populated`);

      const sonarr = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      });
      await sonarr.locator('.af-menu-trigger').click();
      const menu = page.locator('.af-menu:popover-open').first();
      await expect(menu).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Services v2 action menu`);

      await menu.getByRole('button', { name: 'Service credentials', exact: true }).click();
      const credsDialog = page.getByRole('dialog', { name: 'Credentials for Sonarr' });
      await expect(credsDialog).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Services v2 credentials modal`);
      await page.keyboard.press('Escape');
      await expect(credsDialog).toBeHidden();

      await sonarr.locator('.af-menu-trigger').click();
      await expect(menu).toBeVisible();
      await menu.getByRole('button', { name: 'Logs', exact: true }).click();
      const logsDialog = page.getByRole('dialog', { name: 'Service logs' });
      await expect(logsDialog).toBeVisible();
      await expect(logsDialog.getByText(/Database locked during RSS refresh/)).toBeVisible();
      await logsDialog.getByRole('button', { name: 'AI auto-debug', exact: true }).click();
      await expect(logsDialog.getByText(/SQLite WAL lock contention detected/)).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Services v2 logs modal with AI`);
      await page.keyboard.press('Escape');
      await expect(logsDialog).toBeHidden();

      await sonarr.locator('.af-menu-trigger').click();
      await expect(menu).toBeVisible();
      await menu.getByRole('button', { name: 'Stop', exact: true }).click();
      const stopDialog = page.getByRole('dialog', { name: 'Stop Sonarr?' });
      await expect(stopDialog).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Services v2 stop confirm modal`);
      await page.keyboard.press('Escape');
      await expect(stopDialog).toBeHidden();

      const outline = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Outline VPN', exact: true }),
      });
      await outline.locator('.af-menu-trigger').click();
      await expect(menu).toBeVisible();
      await menu.getByRole('button', { name: 'Outline Manager access', exact: true }).click();
      const outlineDialog = page.getByRole('dialog', { name: 'Outline Manager access' });
      await expect(outlineDialog).toBeVisible();
      await outlineDialog.getByRole('button', { name: 'Show config', exact: true }).click();
      await expect(outlineDialog.locator('#outline-manager-config')).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Services v2 outline modal`);
      await page.keyboard.press('Escape');
      await expect(outlineDialog).toBeHidden();
    });

    test(`Services v2 populated state stays flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await setupPopulatedServicesV2Audit(page, { theme, touchMode: true });
      await page.goto('/?tab=services');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.locator('article.af-service-tile')).toHaveCount(6);

      await expectNoNarrowOverflow(page, `${theme} Services v2 390px`);
      await expectCleanV2Surface(page, `${theme} Services v2 390px touch`);
      await expectV2TouchTargets(page, `${theme} Services v2 390px touch`, { minCount: 10 });

      const sonarr = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      });
      await sonarr.locator('.af-menu-trigger').click();
      const menu = page.locator('.af-menu:popover-open').first();
      await expect(menu).toBeVisible();
      await menu.getByRole('button', { name: 'Service credentials', exact: true }).click();
      const credsDialog = page.getByRole('dialog', { name: 'Credentials for Sonarr' });
      await expect(credsDialog).toBeVisible();
      await expect(credsDialog.locator('.af-svc-cred button')).toHaveCount(2);
      await expectNoNarrowOverflow(page, `${theme} Services v2 credentials modal 390px`);
      await expectCleanV2Surface(page, `${theme} Services v2 credentials modal 390px touch`);
      await expectV2TouchTargets(page, `${theme} Services v2 credentials modal 390px touch`, {
        scope: 'dialog.af-modal[open]',
        minCount: 3,
      });
      await page.keyboard.press('Escape');
      await expect(credsDialog).toBeHidden();

      await sonarr.locator('.af-menu-trigger').click();
      await expect(menu).toBeVisible();
      await menu.getByRole('button', { name: 'Logs', exact: true }).click();
      const logsDialog = page.getByRole('dialog', { name: 'Service logs' });
      await expect(logsDialog).toBeVisible();
      await expectNoNarrowOverflow(page, `${theme} Services v2 logs modal 390px`);
      await expectCleanV2Surface(page, `${theme} Services v2 logs modal 390px touch`);
      await expectV2TouchTargets(page, `${theme} Services v2 logs modal 390px touch`, {
        scope: 'dialog.af-modal[open]',
        minCount: 5,
      });
      await page.keyboard.press('Escape');
    });

    test(`Marketplace v2 populated state passes flat surface audit in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupPopulatedMarketplaceV2Audit(page, { theme });
      await page.goto('/?tab=marketplace');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('section.af-marketplace[data-ui="v2"]')).toBeVisible();
      await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible();

      await expectCleanV2Surface(page, `${theme} Marketplace v2 catalog`);

      await page.getByRole('tab', { name: 'Installed', exact: true }).click();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 installed`);

      await page.getByRole('tab', { name: 'Updates available', exact: true }).click();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 updates`);

      await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
      await expect(page.getByTestId('plugin-card-telemetry-inspector')).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 plugins`);

      await page.getByRole('tab', { name: 'Application catalog', exact: true }).click();
      const rclone = page.locator('article[aria-label="Rclone application"]');
      await expect(rclone).toBeVisible();
      await rclone.locator('.af-menu-trigger').click();
      const menu = page.locator('.af-menu:popover-open').first();
      await expect(menu).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 action menu`);

      await menu.getByRole('button', { name: 'Purge retained data', exact: true }).click();
      const purgeDialog = page.getByRole('dialog', { name: /Purge retained data for Rclone/ });
      await expect(purgeDialog).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 purge confirm`);
      await page.keyboard.press('Escape');
      await expect(purgeDialog).toBeHidden();

      const filebrowser = page.locator('article[aria-label="File Browser application"]');
      await filebrowser.getByRole('button', { name: 'Install', exact: true }).click();
      const installDialog = page.getByRole('dialog', { name: 'Install File Browser' });
      await expect(installDialog).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 install confirm`);
      await page.keyboard.press('Escape');
      await expect(installDialog).toBeHidden();

      const autobrr = page.locator('article[aria-label="Autobrr application"]');
      await autobrr.getByRole('button', { name: 'Deployment logs', exact: true }).click();
      const drawer = page.getByTestId('deployment-status-card');
      await expect(drawer).toBeVisible();
      await expectCleanV2Surface(page, `${theme} Marketplace v2 deployment drawer`);
      await page.keyboard.press('Escape');
    });

    test(`Marketplace v2 populated state stays flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await setupPopulatedMarketplaceV2Audit(page, { theme, touchMode: true });
      await page.goto('/?tab=marketplace');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible();

      await expectNoNarrowOverflow(page, `${theme} Marketplace v2 catalog 390px`);
      await expectCleanV2Surface(page, `${theme} Marketplace v2 catalog 390px touch`);
      await expectV2TouchTargets(page, `${theme} Marketplace v2 catalog 390px touch`, { minCount: 10 });

      await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
      await expect(page.getByTestId('plugin-card-telemetry-inspector')).toBeVisible();
      await expectNoNarrowOverflow(page, `${theme} Marketplace v2 plugins 390px`);
      await expectCleanV2Surface(page, `${theme} Marketplace v2 plugins 390px touch`);
      await expectV2TouchTargets(page, `${theme} Marketplace v2 plugins 390px touch`, { minCount: 6 });

      await page.getByRole('tab', { name: 'Application catalog', exact: true }).click();
      const autobrr = page.locator('article[aria-label="Autobrr application"]');
      await autobrr.getByRole('button', { name: 'Deployment logs', exact: true }).click();
      await expect(page.getByTestId('deployment-status-card')).toBeVisible();
      await expectNoNarrowOverflow(page, `${theme} Marketplace v2 drawer 390px`);
      await expectCleanV2Surface(page, `${theme} Marketplace v2 drawer 390px touch`);
      await expectV2TouchTargets(page, `${theme} Marketplace v2 drawer 390px touch`, {
        scope: 'dialog.af-modal[open]',
        minCount: 1,
      });
      await page.keyboard.press('Escape');
    });

    // Danger rows in the "⋯" menu are transparent at rest,
    // and a disabled ghost keeps the enabled ghost's fill instead of dropping to transparent.
    test(`Services v2 keeps danger menu rows transparent and disabled ghosts filled in ${theme} mode`, async ({ page }) => {
      test.setTimeout(60_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupPopulatedServicesV2Audit(page, { theme });
      let releaseInventory: () => void = () => {};
      const inventoryGate = new Promise<void>(resolve => { releaseInventory = resolve; });
      await page.route(/\/api\/v1\/auth\/services(?:\?.*)?$/, async route => {
        await inventoryGate;
        await route.fallback();
      });
      await page.goto('/?tab=services');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await page.mouse.move(1, 1);

      const refresh = page.locator('section.af-services[data-ui="v2"]').getByRole('button', { name: 'Refresh services', exact: true });
      await expect(refresh).toBeVisible({ timeout: 15_000 });
      await expect(refresh).toHaveAttribute('data-variant', 'ghost');
      await expect(refresh).toBeDisabled();
      const disabledFill = await settledBackground(refresh);
      expect(rgbaAlpha(disabledFill), `${theme} Services disabled ghost fill (${disabledFill})`).toBeGreaterThan(0);

      releaseInventory();
      await expect(page.locator('article.af-service-tile')).toHaveCount(6, { timeout: 15_000 });
      await expect(refresh).toBeEnabled({ timeout: 15_000 });
      await page.mouse.move(1, 1);
      await expect.poll(
        () => settledBackground(refresh),
        { message: `${theme} Services enabled ghost fill equals the disabled ghost fill` },
      ).toBe(disabledFill);

      const sonarr = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      });
      await sonarr.locator('.af-menu-trigger').click();
      const menu = page.locator('.af-menu:popover-open').first();
      await expect(menu.getByRole('button', { name: 'Stop', exact: true })).toBeVisible();
      await expect(menu.getByRole('button', { name: 'Stop', exact: true })).toHaveAttribute('data-tone', 'danger');
      await expectDangerMenuItemsTransparentAtRest(page, `${theme} Services Sonarr menu`);
      await page.keyboard.press('Escape');
    });

    test(`Marketplace v2 keeps danger menu rows transparent and disabled ghosts filled in ${theme} mode`, async ({ page }) => {
      test.setTimeout(60_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupPopulatedMarketplaceV2Audit(page, { theme });
      let releaseCatalog: () => void = () => {};
      const catalogGate = new Promise<void>(resolve => { releaseCatalog = resolve; });
      await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, async route => {
        await catalogGate;
        await route.fallback();
      });
      await page.goto('/?tab=marketplace');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await page.mouse.move(1, 1);

      const refresh = page.locator('section.af-marketplace[data-ui="v2"]').getByRole('button', { name: 'Refresh catalog', exact: true });
      await expect(refresh).toBeVisible({ timeout: 15_000 });
      await expect(refresh).toHaveAttribute('data-variant', 'ghost');
      await expect(refresh).toBeDisabled();
      const disabledFill = await settledBackground(refresh);
      expect(rgbaAlpha(disabledFill), `${theme} Marketplace disabled ghost fill (${disabledFill})`).toBeGreaterThan(0);

      releaseCatalog();
      await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible({ timeout: 15_000 });
      await expect(refresh).toBeEnabled({ timeout: 15_000 });
      await page.mouse.move(1, 1);
      await expect.poll(
        () => settledBackground(refresh),
        { message: `${theme} Marketplace enabled ghost fill equals the disabled ghost fill` },
      ).toBe(disabledFill);

      for (const app of ['Sonarr', 'Rclone']) {
        const card = page.locator(`article[aria-label="${app} application"]`);
        await card.locator('.af-menu-trigger').click();
        await expectDangerMenuItemsTransparentAtRest(page, `${theme} Marketplace ${app} menu`);
        await page.keyboard.press('Escape');
        await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
      }
    });
  }

  // The production DTO sends no CPU or memory, so Port is fact cell 3.
  // A reassigned 5-digit port plus its "def :8989" tag must stay inside its fact cell and
  // inside the card (it once spilled ~8.6px past a 340px card).
  test('Services v2 keeps reassigned port tags inside their fact cell without metrics', async ({ page }) => {
    test.setTimeout(60_000);
    await setupPopulatedServicesV2Audit(page, { theme: 'dark', withNoMetricsService: true });
    await page.setViewportSize({ width: 1280, height: 900 });
    await page.goto('/?tab=services');
    await expect(page.locator('article.af-service-tile')).toHaveCount(7);
    const uhd = page.locator('article.af-service-tile').filter({
      has: page.getByRole('heading', { name: 'Sonarr UHD', exact: true }),
    });
    await expect(uhd.locator('.af-svc-def-port')).toHaveText('def :8989');
    // No metrics: the card shows Version, Uptime and Port only, so Port is fact cell 3.
    await expect(uhd.locator('.af-svc-facts > div')).toHaveCount(3);
    await expect(uhd.locator('.af-svc-facts > div').nth(2).locator('.af-svc-port-dd')).toHaveCount(1);

    for (const width of [1280, 1024]) {
      await page.setViewportSize({ width, height: 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      await uhd.scrollIntoViewIfNeeded();
      const audit = await page.evaluate(() => {
        const failures: string[] = [];
        let checked = 0;
        for (const tag of Array.from(document.querySelectorAll('article.af-service-tile .af-svc-def-port'))) {
          const card = tag.closest('article.af-service-tile') as HTMLElement;
          const cell = tag.closest('.af-svc-facts > div') as HTMLElement | null;
          const dd = tag.closest('.af-svc-port-dd') as HTMLElement | null;
          const name = card.querySelector('h3, h2, [role="heading"]')?.textContent?.trim() ?? card.getAttribute('aria-label') ?? '?';
          if (!cell || !dd) {
            failures.push(`${name}: port tag outside a .af-svc-facts cell / .af-svc-port-dd`);
            continue;
          }
          checked += 1;
          const tagBox = tag.getBoundingClientRect();
          const cellBox = cell.getBoundingClientRect();
          const cardBox = card.getBoundingClientRect();
          const valueBox = dd.firstElementChild?.getBoundingClientRect();
          if (tagBox.right > cellBox.right + 0.5) {
            failures.push(`${name}: tag right ${tagBox.right.toFixed(1)} > cell right ${cellBox.right.toFixed(1)}`);
          }
          if (tagBox.left < cellBox.left - 0.5) {
            failures.push(`${name}: tag left ${tagBox.left.toFixed(1)} < cell left ${cellBox.left.toFixed(1)}`);
          }
          if (tagBox.right > cardBox.right + 0.5) {
            failures.push(`${name}: tag right ${tagBox.right.toFixed(1)} > card right ${cardBox.right.toFixed(1)}`);
          }
          if (valueBox && valueBox.right > cellBox.right + 0.5) {
            failures.push(`${name}: port value right ${valueBox.right.toFixed(1)} > cell right ${cellBox.right.toFixed(1)}`);
          }
          if (dd.scrollWidth > dd.clientWidth + 1) {
            failures.push(`${name}: port dd scrollWidth ${dd.scrollWidth} > clientWidth ${dd.clientWidth}`);
          }
        }
        return { checked, failures };
      });
      expect(audit.checked, `reassigned port tags checked at ${width}px`).toBeGreaterThanOrEqual(2);
      expect(audit.failures, `reassigned port tags stay inside their cell at ${width}px`).toEqual([]);
    }
  });

  // A reassigned Port and its "def :8989" tag stay on one line wherever Port spans two
  // columns. With no metrics, Port is a single cell in column 3 so the three facts share a
  // row; a cell narrower than the pair (about 116px) stacks the tag directly under the
  // value, left-aligned and inside the cell. The release link stays inside its Version
  // cell, and the two never intersect.
  test('Services v2 keeps the port pair on one line and the release link inside its Version cell', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedServicesV2Audit(page, { theme: 'dark', withNoMetricsService: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=services');
    await expect(page.locator('article.af-service-tile')).toHaveCount(7, { timeout: 15_000 });
    const uhd = page.locator('article.af-service-tile').filter({
      has: page.getByRole('heading', { name: 'Sonarr UHD', exact: true }),
    });
    await expect(uhd.locator('.af-svc-def-port')).toHaveText('def :8989');
    await expect(uhd.getByRole('link', { name: 'Release notes for v4.0.14', exact: true })).toBeVisible();

    for (const width of [1920, 1280, 1024]) {
      await page.setViewportSize({ width, height: 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      await uhd.scrollIntoViewIfNeeded();
      const audit = await page.evaluate(() => {
        const failures: string[] = [];
        let pairs = 0;
        let links = 0;
        const nameOf = (card: Element) => card.querySelector('h3')?.textContent?.trim() ?? '?';
        const intersects = (a: DOMRect, b: DOMRect) =>
          a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
        for (const card of Array.from(document.querySelectorAll('article.af-service-tile'))) {
          const name = nameOf(card);
          const tag = card.querySelector('.af-svc-def-port');
          const value = tag?.closest('.af-svc-port-dd')?.querySelector('.af-svc-fact-value') ?? null;
          if (tag && value) {
            pairs += 1;
            const t = tag.getBoundingClientRect();
            const v = value.getBoundingClientRect();
            const portCell = tag.closest('.af-svc-facts > div') as HTMLElement;
            const c = portCell.getBoundingClientRect();
            const grid = portCell.parentElement as HTMLElement;
            const columnGap = Number.parseFloat(getComputedStyle(grid).columnGap) || 0;
            const tracks = getComputedStyle(grid).gridTemplateColumns.split(' ').filter(Boolean).map(Number.parseFloat);
            const singleColumn = c.width < (tracks[0] ?? 0) * 2 + columnGap - 1;
            const sameLine = Math.abs((t.top + t.bottom) / 2 - (v.top + v.bottom) / 2) <= 4 && t.left >= v.right - 0.5;
            const stackedUnder = t.top >= v.bottom - 1 && Math.abs(t.left - v.left) <= 0.5
              && t.right <= c.right + 0.5 && t.bottom <= c.bottom + 0.5;
            if (!sameLine && !(singleColumn && stackedUnder)) {
              failures.push(`${name}: "def" tag (${t.left.toFixed(1)},${t.top.toFixed(1)}) neither on the port value's line (right ${v.right.toFixed(1)}, top ${v.top.toFixed(1)}) nor, in a one-column cell (${c.width.toFixed(1)}px), stacked under it`);
            }
          }
          const link = card.querySelector('.af-svc-version-dd .af-release-link');
          if (link) {
            links += 1;
            const cell = link.closest('.af-svc-facts > div') as HTMLElement;
            const l = link.getBoundingClientRect();
            const c = cell.getBoundingClientRect();
            if (l.right > c.right + 0.5) {
              failures.push(`${name}: release link right ${l.right.toFixed(1)} > Version cell right ${c.right.toFixed(1)}`);
            }
            if (l.left < c.left - 0.5) {
              failures.push(`${name}: release link left ${l.left.toFixed(1)} < Version cell left ${c.left.toFixed(1)}`);
            }
            for (const other of Array.from(card.querySelectorAll('.af-svc-facts > div'))) {
              if (other === cell) continue;
              for (const piece of Array.from(other.querySelectorAll('dt, dd, dd > *'))) {
                if (intersects(l, piece.getBoundingClientRect())) {
                  failures.push(`${name}: release link intersects "${(piece.textContent ?? '').trim()}" in another fact cell`);
                }
              }
            }
            if (tag && intersects(l, tag.getBoundingClientRect())) {
              failures.push(`${name}: release link intersects the "def" tag`);
            }
          }
        }
        return { pairs, links, failures };
      });
      expect(audit.pairs, `port pairs checked at ${width}px`).toBeGreaterThanOrEqual(2);
      expect(audit.links, `release links checked at ${width}px`).toBeGreaterThanOrEqual(2);
      expect(audit.failures, `port pair and release link at ${width}px`).toEqual([]);
    }
  });

  // While its menu is open, the "⋯" trigger keeps a fill on both pages.
  for (const theme of ['dark', 'light'] as const) {
    test(`v2 "⋯" trigger shows an open state in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupPopulatedServicesV2Audit(page, { theme });
      await page.goto('/?tab=services');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('article.af-service-tile')).toHaveCount(6, { timeout: 15_000 });
      const checkOpenTrigger = async (card: Locator, label: string) => {
        const trigger = card.locator('.af-menu-trigger').first();
        await page.mouse.move(1, 1);
        const restFill = await settledBackground(trigger);
        await trigger.click();
        await expect(page.locator('.af-menu:popover-open').first()).toBeVisible();
        await page.mouse.move(1, 1);
        const openFill = await settledBackground(trigger);
        expect(rgbaAlpha(openFill), `${label}: open trigger fill (${openFill}; at rest ${restFill})`).toBeGreaterThan(0);
        expect(openFill, `${label}: open trigger differs from its rest state`).not.toBe(restFill);
        await page.keyboard.press('Escape');
        await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
      };
      await checkOpenTrigger(page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      }), `${theme} Services Sonarr`);

      await page.unrouteAll({ behavior: 'ignoreErrors' });
      await setupPopulatedMarketplaceV2Audit(page, { theme });
      await page.goto('/?tab=marketplace');
      await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible({ timeout: 15_000 });
      await checkOpenTrigger(page.locator('article[aria-label="Sonarr application"]'), `${theme} Marketplace Sonarr`);
    });
  }

  // Marketplace descriptions are never clamped.
  test('Marketplace v2 shows every description in full, including retirement notices', async ({ page }) => {
    test.setTimeout(120_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', withLongCopy: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await expect(page.locator('article[aria-label="Readarr application"]')).toBeVisible({ timeout: 15_000 });
    const lastSentences = ['no unofficial fork is substituted.', 'Existing lifecycle and data remain available.'];
    for (const width of [1920, 1280, 1024, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      await expectMarketplaceDescriptionsUnclamped(page, `catalog ${width}px`, lastSentences);
    }
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
    await expect(page.getByTestId('plugin-card-media-notifier')).toBeVisible();
    await expectMarketplaceDescriptionsUnclamped(page, 'plugins 1920px', ['Forwards completed downloads to webhook channels.']);
  });

  // A wrapped plugin scope paints as one box, not one box per line.
  test('Marketplace v2 paints each plugin scope as a single box', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', withLongCopy: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
    await expect(page.getByTestId('plugin-card-media-notifier')).toBeVisible({ timeout: 15_000 });
    for (const width of [1920, 1280, 1024, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      const audit = await page.evaluate(() => {
        const failures: string[] = [];
        const scopes = Array.from(document.querySelectorAll<HTMLElement>('[data-ui="v2"] .af-mkt-scope'));
        for (const scope of scopes) {
          const text = (scope.textContent ?? '').replace(/\s+/g, ' ').trim();
          const painted = [scope, ...Array.from(scope.querySelectorAll<HTMLElement>('*'))].filter(el => {
            const bg = getComputedStyle(el).backgroundColor;
            return bg !== 'transparent' && !/rgba\([^)]*,\s*0\)$/.test(bg);
          });
          if (painted.length !== 1) failures.push(`"${text}": ${painted.length} filled elements (want 1)`);
          for (const el of painted) {
            const rects = el.getClientRects().length;
            if (rects !== 1) failures.push(`"${text}": fill box ${el.className} has ${rects} client rects`);
          }
          const box = scope.getBoundingClientRect();
          const card = scope.closest('article')?.getBoundingClientRect();
          if (card && box.right > card.right + 0.5) failures.push(`"${text}": right ${box.right.toFixed(1)} > card ${card.right.toFixed(1)}`);
        }
        return { checked: scopes.length, failures };
      });
      expect(audit.checked, `scopes checked at ${width}px`).toBeGreaterThanOrEqual(3);
      expect(audit.failures, `one box per scope at ${width}px`).toEqual([]);
    }
  });

  // Marketplace keeps its toolbar, disabled, in loading,
  // error and forbidden. Services keeps its own behaviour, so it is not checked here.
  test('Marketplace v2 keeps a disabled toolbar while loading, on error and when forbidden', async ({ page }) => {
    test.setTimeout(120_000);
    await page.setViewportSize({ width: 1440, height: 900 });

    // Loading: the catalog request is held.
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark' });
    let releaseCatalog: () => void = () => {};
    const catalogGate = new Promise<void>(resolve => { releaseCatalog = resolve; });
    await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, async route => {
      await catalogGate;
      await route.fallback();
    });
    await page.goto('/?tab=marketplace');
    await expect(page.getByText('Loading application catalog…')).toBeVisible({ timeout: 15_000 });
    await expectMarketplaceToolbarDisabled(page, 'loading');
    releaseCatalog();

    // Error: the catalog answers 503.
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark' });
    await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, route => route.fulfill({
      status: 503,
      json: { message: 'Package catalog index is temporarily unavailable.' },
    }));
    await page.goto('/?tab=marketplace');
    await expect(page.locator('section.af-marketplace[data-ui="v2"]').getByRole('button', { name: 'Retry', exact: true })).toBeVisible({ timeout: 15_000 });
    await expectMarketplaceToolbarDisabled(page, 'error');

    // Forbidden: a peer whose grant has no Marketplace read.
    await page.unrouteAll({ behavior: 'ignoreErrors' });
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark' });
    await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, route => route.fulfill({ json: lockedPeerSnapshot() }));
    await page.route(/\/api\/v1\/peers\/peer-locked\/.*/, route => route.fulfill({ status: 403, json: { error: 'Forbidden' } }));
    await page.goto('/?tab=marketplace');
    await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible({ timeout: 15_000 });
    await page.getByTestId('server-switcher').selectOption('peer-locked');
    await expect(page.locator('section.af-marketplace[data-ui="v2"] [role="status"]').first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('article[aria-label="Sonarr application"]')).toHaveCount(0);
    await expectMarketplaceToolbarDisabled(page, 'forbidden');
  });

  // A revealed credential is shown in full, on desktop and on a phone.
  test('Services v2 shows a revealed credential in full', async ({ page }) => {
    test.setTimeout(90_000);
    for (const viewport of [{ width: 1440, height: 900, touch: false }, { width: 390, height: 844, touch: true }]) {
      await page.unrouteAll({ behavior: 'ignoreErrors' });
      await page.setViewportSize({ width: viewport.width, height: viewport.height });
      await setupPopulatedServicesV2Audit(page, { theme: 'dark', touchMode: viewport.touch, credentialApiKey: LONG_CREDENTIAL_KEY });
      await page.goto('/?tab=services');
      await expect(page.locator('article.af-service-tile')).toHaveCount(6, { timeout: 15_000 });
      const sonarr = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      });
      await sonarr.locator('.af-menu-trigger').click();
      await page.locator('.af-menu:popover-open').first().getByRole('button', { name: 'Service credentials', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Credentials for Sonarr' });
      await expect(dialog).toBeVisible();
      await dialog.getByRole('button', { name: 'Reveal credentials', exact: true }).click();
      await expect(dialog.getByText(LONG_CREDENTIAL_KEY, { exact: true })).toBeVisible();
      const audit = await dialog.evaluate((el) => Array.from(el.querySelectorAll<HTMLElement>('.af-svc-cred-val')).map(val => {
        const dialogBox = el.getBoundingClientRect();
        const box = val.getBoundingClientRect();
        return {
          text: (val.textContent ?? '').trim(),
          scrollWidth: val.scrollWidth,
          clientWidth: val.clientWidth,
          textOverflow: getComputedStyle(val).textOverflow,
          insideDialog: box.right <= dialogBox.right + 0.5 && box.left >= dialogBox.left - 0.5,
        };
      }));
      const label = `${viewport.width}px`;
      expect(audit.map(v => v.text), `${label}: revealed values`).toContain(LONG_CREDENTIAL_KEY);
      for (const value of audit) {
        expect(value.scrollWidth, `${label}: "${value.text}" is not truncated (scrollWidth ${value.scrollWidth} vs clientWidth ${value.clientWidth}, text-overflow ${value.textOverflow})`).toBeLessThanOrEqual(value.clientWidth + 1);
        expect(value.insideDialog, `${label}: "${value.text}" stays inside the dialog`).toBe(true);
      }
      await page.keyboard.press('Escape');
      await expect(dialog).toBeHidden();
    }
  });

  // The logs dialog footer divider runs the dialog's full inner width, like the
  // confirm, credentials and Outline dialogs (it was inset 20px on each side).
  test('Services v2 logs dialog footer divider runs full width', async ({ page }) => {
    test.setTimeout(60_000);
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupPopulatedServicesV2Audit(page, { theme: 'dark' });
    await page.goto('/?tab=services');
    await expect(page.locator('article.af-service-tile')).toHaveCount(6, { timeout: 15_000 });
    const sonarr = page.locator('article.af-service-tile').filter({
      has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
    });
    await sonarr.locator('.af-menu-trigger').click();
    await page.locator('.af-menu:popover-open').first().getByRole('button', { name: 'Logs', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Service logs' });
    await expect(dialog).toBeVisible();
    const foot = dialog.locator('.af-svc-logs > .af-svc-dlg-foot');
    await expect(foot).toHaveCount(1);
    const geometry = await dialog.evaluate((el) => {
      const footEl = el.querySelector('.af-svc-logs > .af-svc-dlg-foot') as HTMLElement;
      const d = el.getBoundingClientRect();
      const f = footEl.getBoundingClientRect();
      const innerLeft = d.left + el.clientLeft;
      return {
        borderTop: getComputedStyle(footEl).borderTopWidth,
        leftGap: f.left - innerLeft,
        rightGap: innerLeft + el.clientWidth - f.right,
      };
    });
    expect(geometry.borderTop, 'logs footer keeps its divider').toBe('1px');
    expect(Math.abs(geometry.leftGap), `logs footer divider starts at the dialog edge (gap ${geometry.leftGap.toFixed(1)}px)`).toBeLessThanOrEqual(1);
    expect(Math.abs(geometry.rightGap), `logs footer divider ends at the dialog edge (gap ${geometry.rightGap.toFixed(1)}px)`).toBeLessThanOrEqual(1);
    await page.keyboard.press('Escape');
  });

  // With no CPU or memory a card has three facts. They fill one row of the 3-column grid:
  // Port starts on Version's line, right after Uptime, with no empty track before it.
  test('Services v2 packs three facts into one row without metrics', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedServicesV2Audit(page, { theme: 'dark', withNoMetricsService: true, withUptimeKuma: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=services');
    await expect(page.locator('article.af-service-tile')).toHaveCount(8, { timeout: 15_000 });
    for (const width of [1920, 1280, 1024]) {
      await page.setViewportSize({ width, height: 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      for (const name of ['Uptime Kuma', 'Sonarr UHD']) {
        const card = page.locator('article.af-service-tile').filter({
          has: page.getByRole('heading', { name, exact: true }),
        });
        await card.scrollIntoViewIfNeeded();
        await expect(card.locator('.af-svc-facts > div'), `${name}: three facts`).toHaveCount(3);
        const layout = await card.locator('.af-svc-facts').evaluate((dl) => {
          const cs = getComputedStyle(dl);
          const cells = Array.from(dl.children).map((cell) => {
            const r = cell.getBoundingClientRect();
            return { label: cell.querySelector('dt')?.textContent?.trim() ?? '?', top: r.top, left: r.left, right: r.right };
          });
          return {
            columns: cs.gridTemplateColumns.split(' ').filter(Boolean).length,
            columnGap: Number.parseFloat(cs.columnGap) || 0,
            cells,
          };
        });
        const label = `${name} at ${width}px`;
        expect(layout.columns, `${label}: grid columns`).toBe(3);
        expect(layout.cells.map(c => c.label), `${label}: fact order`).toEqual(['Version', 'Uptime', 'Port']);
        const [version, uptime, port] = layout.cells;
        expect(Math.abs(port.top - version.top), `${label}: Port top ${port.top.toFixed(1)} vs Version top ${version.top.toFixed(1)}`).toBeLessThanOrEqual(1);
        expect(Math.abs(uptime.top - version.top), `${label}: Uptime on Version's row`).toBeLessThanOrEqual(1);
        // No empty track: each cell starts one column gap after the previous one ends.
        for (const [prev, next] of [[version, uptime], [uptime, port]] as const) {
          const gap = next.left - prev.right;
          expect(Math.abs(gap - layout.columnGap), `${label}: ${prev.label} → ${next.label} gap ${gap.toFixed(1)} (column gap ${layout.columnGap})`).toBeLessThanOrEqual(1);
        }
      }
    }
  });

  // A member sees cards without an action. Such a card renders no footer and no divider,
  // and its state stays in the body under the description, as in the admin catalog.
  test('Marketplace v2 member cards without an action have no footer', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', member: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await expect(page.locator('article[aria-label="File Browser application"]')).toBeVisible({ timeout: 15_000 });
    const audit = await page.evaluate(() => {
      const failures: string[] = [];
      let bare = 0;
      let withFooter = 0;
      const cards = Array.from(document.querySelectorAll<HTMLElement>('[data-ui="v2"] article.af-mkt-card'));
      for (const card of cards) {
        const name = card.querySelector('h3')?.textContent?.trim() ?? '?';
        if (card.querySelector('button, a[href]')) {
          withFooter += 1;
          continue;
        }
        bare += 1;
        if (card.querySelector('.af-actions, .af-mkt-card-foot')) failures.push(`${name}: renders a footer element`);
        const desc = card.querySelector<HTMLElement>('.af-mkt-desc');
        const state = card.querySelector<HTMLElement>('.af-mkt-state');
        if (!desc || !state) {
          failures.push(`${name}: description or state row missing`);
          continue;
        }
        for (const el of Array.from(card.querySelectorAll<HTMLElement>('*'))) {
          const cs = getComputedStyle(el);
          if (Number.parseFloat(cs.borderTopWidth) > 0 && cs.borderTopStyle !== 'none') {
            failures.push(`${name}: ${el.className || el.tagName} draws a top divider (${cs.borderTopWidth} ${cs.borderTopColor})`);
          }
        }
        const descBox = desc.getBoundingClientRect();
        const stateBox = state.getBoundingClientRect();
        if (stateBox.top - descBox.bottom > 16) {
          failures.push(`${name}: state row sits ${(stateBox.top - descBox.bottom).toFixed(1)}px below the description (pushed to the card foot)`);
        }
      }
      // Grid stretch keeps cards in a row equal height, and the actioned cards' footers align.
      const rows = new Map<number, HTMLElement[]>();
      for (const card of cards) {
        const top = Math.round(card.getBoundingClientRect().top);
        rows.set(top, [...(rows.get(top) ?? []), card]);
      }
      for (const [top, row] of rows) {
        const heights = row.map(c => c.getBoundingClientRect().height);
        if (Math.max(...heights) - Math.min(...heights) > 1) failures.push(`row at ${top}: card heights ${heights.map(h => h.toFixed(1)).join(', ')}`);
        const feet = row.map(c => c.querySelector('.af-mkt-card-foot')?.getBoundingClientRect().bottom).filter((b): b is number => b !== undefined);
        if (feet.length > 1 && Math.max(...feet) - Math.min(...feet) > 1) failures.push(`row at ${top}: footer bottoms ${feet.map(b => b.toFixed(1)).join(', ')}`);
      }
      return { bare, withFooter, failures };
    });
    expect(audit.bare, 'member cards without an action').toBeGreaterThan(0);
    expect(audit.failures, 'bare member cards').toEqual([]);
  });

  // The no-match panel's "Clear filters" survives a catalog refetch: placement depends
  // only on whether the filtered list is empty, not on the refetch's loading flag.
  test('Marketplace v2 keeps focus on "Clear filters" across a catalog refetch', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', enableWS: true });
    await page.route('**/api/v1/auth/ws/ticket', route => route.fulfill({ json: { ticket: 'marketplace-refetch-fixture' } }));
    let socket: import('@playwright/test').WebSocketRoute | null = null;
    await page.routeWebSocket(/\/api\/v1\/auth\/ws(?:\?|$)/, ws => {
      socket = ws;
      ws.onMessage(message => {
        if (message === '{"type":"PING"}') ws.send('{"type":"PONG"}');
      });
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/?tab=marketplace');
    const root = page.locator('section.af-marketplace[data-ui="v2"]');
    await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => socket !== null, { message: 'the dashboard socket connects', timeout: 15_000 }).toBe(true);

    await root.getByRole('searchbox', { name: 'Search applications', exact: true }).fill('zzzz-no-such-app');
    const clear = root.getByRole('button', { name: 'Clear filters', exact: true });
    await expect(root.locator('.af-mkt-empty-panel')).toBeVisible({ timeout: 15_000 });
    await expect(clear).toHaveCount(1);
    await clear.focus();
    await clear.evaluate((el) => { (el as HTMLElement & { __afProbe?: boolean }).__afProbe = true; });

    // Hold the refetch so the catalog stays loading while rows are already present.
    let releaseCatalog: () => void = () => {};
    const gate = new Promise<void>(resolve => { releaseCatalog = resolve; });
    let refetches = 0;
    await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, async route => {
      refetches += 1;
      await gate;
      await route.fallback();
    });
    const focusedProbe = () => page.evaluate(() => {
      const active = document.activeElement as (HTMLElement & { __afProbe?: boolean }) | null;
      return {
        same: Boolean(active?.__afProbe),
        inPanel: Boolean(active?.closest('.af-mkt-empty-panel')),
        text: active?.textContent?.trim() ?? active?.tagName ?? null,
      };
    });
    (socket as unknown as import('@playwright/test').WebSocketRoute).send(JSON.stringify({ type: 'MARKETPLACE_UPDATE', data: {} }));
    await expect.poll(() => refetches, { message: 'MARKETPLACE_UPDATE refetches the catalog', timeout: 15_000 }).toBeGreaterThan(0);
    await page.waitForTimeout(300);
    expect(await focusedProbe(), 'focus while the refetch is in flight').toEqual({ same: true, inPanel: true, text: 'Clear filters' });
    await expect(clear).toHaveCount(1);
    releaseCatalog();
    await page.waitForLoadState('networkidle').catch(() => {});
    await page.waitForTimeout(300);
    expect(await focusedProbe(), 'focus after the refetch settles').toEqual({ same: true, inPanel: true, text: 'Clear filters' });
  });

  // "{id} · {version}" on a plugin card wraps instead of ending in an ellipsis.
  test('Marketplace v2 shows the plugin id and version line in full', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark' });
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.goto('/?tab=marketplace');
    await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
    const card = page.getByTestId('plugin-card-telemetry-inspector');
    await expect(card).toBeVisible({ timeout: 15_000 });
    for (const width of [1024, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 768 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      const meta = card.locator('.af-mkt-plugin-meta');
      await expect(meta).toBeVisible();
      const probe = await meta.evaluate((el) => ({
        text: (el.textContent ?? '').replace(/\s+/g, ' ').trim(),
        scrollWidth: el.scrollWidth,
        clientWidth: el.clientWidth,
        textOverflow: getComputedStyle(el).textOverflow,
        whiteSpace: getComputedStyle(el).whiteSpace,
      }));
      expect(probe.text, `${width}px: meta text`).toBe('telemetry-inspector · 1.4.2');
      expect(probe.scrollWidth, `${width}px: meta not truncated (scrollWidth ${probe.scrollWidth} vs clientWidth ${probe.clientWidth}, ${probe.whiteSpace}, text-overflow ${probe.textOverflow})`).toBeLessThanOrEqual(probe.clientWidth);
    }
  });

  // A long scope path wraps only after a "/" (or at the space after the method), keeps its
  // text, and stays one box.
  test('Marketplace v2 breaks long scope paths only between segments', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', withLongCopy: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
    const card = page.getByTestId('plugin-card-media-notifier');
    await expect(card).toBeVisible({ timeout: 15_000 });
    let wrapped = 0;
    for (const width of [1920, 1280, 1024, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      const scope = card.locator('.af-mkt-scope').filter({ hasText: LONG_PLUGIN_SCOPE.route });
      await expect(scope).toHaveCount(1);
      const probe = await scope.evaluate((el) => {
        const chars: Array<{ ch: string; top: number }> = [];
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        for (let n = walker.nextNode(); n; n = walker.nextNode()) {
          const text = n.textContent ?? '';
          for (let i = 0; i < text.length; i += 1) {
            if (!text[i].trim()) {
              chars.push({ ch: ' ', top: Number.NaN });
              continue;
            }
            const range = document.createRange();
            range.setStart(n, i);
            range.setEnd(n, i + 1);
            const rects = range.getClientRects();
            chars.push({ ch: text[i], top: rects.length ? rects[0].top : Number.NaN });
          }
        }
        const badBreaks: string[] = [];
        let lineBreaks = 0;
        let prev: { ch: string; top: number } | null = null;
        let sawSpace = false;
        chars.forEach((c, index) => {
          if (Number.isNaN(c.top)) {
            sawSpace = true;
            return;
          }
          if (prev && c.top > prev.top + 2) {
            lineBreaks += 1;
            if (prev.ch !== '/' && !sawSpace) {
              const text = chars.map(x => x.ch).join('');
              badBreaks.push(`"${text.slice(Math.max(0, index - 12), index)}|${text.slice(index, index + 12)}"`);
            }
          }
          prev = c;
          sawSpace = false;
        });
        const painted = [el, ...Array.from(el.querySelectorAll<HTMLElement>('*'))].filter((node) => {
          const bg = getComputedStyle(node).backgroundColor;
          return bg !== 'transparent' && !/rgba\([^)]*,\s*0\)$/.test(bg);
        });
        return {
          text: (el.textContent ?? '').replace(/\s+/g, ' ').trim(),
          lines: lineBreaks + 1,
          badBreaks,
          paintedRects: painted.map(node => node.getClientRects().length),
        };
      });
      const label = `${width}px`;
      expect(probe.text, `${label}: scope text`).toBe(`${LONG_PLUGIN_SCOPE.method} ${LONG_PLUGIN_SCOPE.route}`);
      expect(probe.badBreaks, `${label}: line breaks inside a path segment`).toEqual([]);
      expect(probe.paintedRects, `${label}: one painted box with one client rect`).toEqual([1]);
      if (probe.lines > 1) wrapped += 1;
    }
    expect(wrapped, 'the long scope wraps at some width, so the break rule is exercised').toBeGreaterThan(0);
  });

  // The toolbar is a disabled-able fieldset, so it needs a name of its own (as Services'
  // "Service status filters" group has).
  test('Marketplace v2 names its toolbar group', async ({ page }) => {
    test.setTimeout(60_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark' });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/?tab=marketplace');
    await expect(page.locator('article[aria-label="Sonarr application"]')).toBeVisible({ timeout: 15_000 });
    const fieldset = page.locator('section.af-marketplace[data-ui="v2"] fieldset.af-mkt-toolbar');
    await expect(fieldset).toHaveCount(1);
    await expect(fieldset).toHaveAccessibleName('Catalog filters');
    await expect(page.getByRole('group', { name: 'Catalog filters', exact: true })).toHaveCount(1);
  });

  // On a server with an accent, the destructive confirm's banner keeps that
  // accent (rule, text and glyph). Amber is only the no-accent fallback.
  for (const theme of ['dark', 'light'] as const) {
    test(`confirm target-server banner keeps the server accent in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1920, height: 1080 });
      await setupPopulatedServicesV2Audit(page, { theme });
      await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, route => route.fulfill({ json: writablePeerSnapshot() }));
      await page.route(/\/api\/v1\/peers\/peer-vega\/.*/, route => {
        const pathname = new URL(route.request().url()).pathname;
        if (pathname.endsWith('/auth/services')) {
          return route.fulfill({
            json: {
              sonarr: {
                id: 'sonarr',
                name: 'Vega Sonarr',
                slug: 'sonarr',
                status: 'running',
                version: '4.0.12',
                installed_version: '4.0.12',
                latest_version: '4.0.12',
                uptime: '12d 04h 11m',
                cpu_pct: 1.1,
                memory_mb: 312.4,
                default_port: 8989,
                active_port: 8989,
                managed_by: 'systemd',
                process: 'sonarr',
                health: 'healthy',
                enabled: true,
                has_web_ui: true,
              },
            },
          });
        }
        if (pathname.endsWith('/auth/settings')) return route.fulfill({ json: { language: 'en', timezone: 'UTC', setupCompleted: true } });
        if (pathname.endsWith('/auth/notifications')) return route.fulfill({ json: [] });
        if (pathname.endsWith('/admin/actions/pending')) return route.fulfill({ json: { total: 0, count: 0, actions: [] } });
        if (pathname.endsWith('/auth/ready')) return route.fulfill({ json: { service: 'aetherflow-api', status: 'ready', database: 'ok' } });
        return route.fulfill({ json: {} });
      });
      await page.goto('/?tab=services');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('article.af-service-tile')).toHaveCount(6, { timeout: 15_000 });
      await page.getByTestId('server-switcher').selectOption('peer-vega');
      const card = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Vega Sonarr', exact: true }),
      });
      await expect(card).toBeVisible({ timeout: 20_000 });
      await card.locator('.af-menu-trigger').click();
      await page.locator('.af-menu:popover-open').first().getByRole('button', { name: 'Stop', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: /Stop Vega Sonarr\?/ });
      await expect(dialog).toBeVisible({ timeout: 20_000 });
      const banner = dialog.getByTestId('confirm-target-server');
      await expect(banner).toContainText('Vega Media');
      // The server's accent, from the accent classes ConfirmDialog puts on the banner.
      const accent = ((await banner.getAttribute('class')) ?? '').match(/\bborder-(cyan|emerald|amber|indigo|sky|rose)-400\b/)?.[1];
      expect(accent, 'the banner carries a server accent class').toBeTruthy();
      expect(accent, 'the fixture peer has a non-amber accent').not.toBe('amber');
      await expect(banner).toHaveClass(new RegExp(`\\btext-${accent}-200\\b`));
      const paint = await banner.evaluate((el) => {
        // Tailwind v4 accents compute as oklch(); compare everything as sRGB.
        const canvas = document.createElement('canvas');
        canvas.width = 1;
        canvas.height = 1;
        const ctx = canvas.getContext('2d', { willReadFrequently: true }) as CanvasRenderingContext2D;
        const srgb = (color: string) => {
          ctx.clearRect(0, 0, 1, 1);
          ctx.fillStyle = '#000';
          ctx.fillStyle = color;
          ctx.fillRect(0, 0, 1, 1);
          const [r, g, b] = ctx.getImageData(0, 0, 1, 1).data;
          return `rgb(${r}, ${g}, ${b})`;
        };
        const glyph = el.querySelector<HTMLElement>(':scope > span[aria-hidden]');
        const cs = getComputedStyle(el);
        // The warn tone this page would use without an accent.
        const warn = document.createElement('span');
        warn.style.setProperty('color', 'var(--af-v2-warn-fg)');
        warn.style.setProperty('border-left', '2px solid var(--af-v2-warn-rule)');
        el.closest('dialog')?.appendChild(warn);
        const ws = getComputedStyle(warn);
        const warnTone = { text: srgb(ws.color), rule: srgb(ws.borderLeftColor) };
        warn.remove();
        const surface = document.createElement('span');
        surface.style.setProperty('background-color', 'var(--af-v2-surface-2)');
        el.closest('dialog')?.appendChild(surface);
        const surface2 = getComputedStyle(surface).backgroundColor;
        surface.remove();
        return {
          fill: cs.backgroundColor,
          surface2,
          text: srgb(cs.color),
          rule: srgb(cs.borderLeftColor),
          ruleWidth: cs.borderLeftWidth,
          glyph: glyph ? srgb(getComputedStyle(glyph).backgroundColor) : null,
          warnTone,
        };
      });
      // The sRGB hue of each Tailwind accent (its 200, 400 and 500 shades alike), within ±25°.
      const ACCENT_HUE: Record<string, number> = { cyan: 188, emerald: 158, indigo: 236, sky: 200, rose: 350 };
      const hueOf = (color: string | null) => {
        const [r, g, b] = (color?.match(/[\d.]+/g) ?? []).slice(0, 3).map(n => Number(n) / 255);
        const max = Math.max(r, g, b);
        const min = Math.min(r, g, b);
        if (max === min) return Number.NaN;
        const d = max - min;
        const h = max === r ? ((g - b) / d) % 6 : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
        return (h * 60 + 360) % 360;
      };
      const nearAccent = (color: string | null) => {
        const diff = Math.abs(hueOf(color) - ACCENT_HUE[accent as string]);
        return Math.min(diff, 360 - diff) <= 25;
      };
      const label = `${theme} Vega Media banner (${accent})`;
      expect(paint.ruleWidth, `${label}: 2px left rule`).toBe('2px');
      expect(paint.fill, `${label}: neutral --af-v2-surface-2 fill`).toBe(paint.surface2);
      expect(paint.text, `${label}: text is not the warn tone`).not.toBe(paint.warnTone.text);
      expect(paint.rule, `${label}: rule is not the warn tone`).not.toBe(paint.warnTone.rule);
      expect(nearAccent(paint.text), `${label}: text colour ${paint.text} has the accent's hue`).toBe(true);
      expect(nearAccent(paint.rule), `${label}: rule colour ${paint.rule} has the accent's hue`).toBe(true);
      expect(nearAccent(paint.glyph), `${label}: glyph colour ${paint.glyph} has the accent's hue`).toBe(true);
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(dialog).toBeHidden();
    });
  }

  // Marketplace's remote install, uninstall and purge confirm names its target server
  // with its own warn callout, not the shared ConfirmDialog banner: it must compute
  // exactly like any other warn callout, while the Services banner keeps its neutral fill.
  for (const theme of ['dark', 'light'] as const) {
    test(`Marketplace remote confirm notice is a plain warn callout in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1920, height: 1080 });
      await setupPopulatedMarketplaceV2Audit(page, { theme });
      await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, route => route.fulfill({ json: writablePeerSnapshot() }));
      await page.route(/\/api\/v1\/peers\/peer-vega\/.*/, route => {
        const pathname = new URL(route.request().url()).pathname;
        if (/\/(public|auth)\/marketplace$/.test(pathname)) {
          return route.fulfill({
            json: [
              {
                id: 'rclone',
                name: 'Rclone',
                desc: 'Cloud storage sync utility.',
                hits: 7200,
                category: 'Utilities',
                status: 'uninstalled',
                progress: 0,
                latest_version: '1.68.2',
                update_available: false,
                retained_data_present: true,
                inventory_known: true,
                inventory_authenticated: true,
              },
            ],
          });
        }
        if (pathname.endsWith('/auth/plugins')) return route.fulfill({ json: [] });
        if (pathname.endsWith('/auth/services')) return route.fulfill({ json: {} });
        if (pathname.endsWith('/auth/settings')) return route.fulfill({ json: { language: 'en', timezone: 'UTC', setupCompleted: true } });
        if (pathname.endsWith('/auth/notifications')) return route.fulfill({ json: [] });
        if (pathname.endsWith('/admin/actions/pending')) return route.fulfill({ json: { total: 0, count: 0, actions: [] } });
        if (pathname.endsWith('/auth/ready')) return route.fulfill({ json: { service: 'aetherflow-api', status: 'ready', database: 'ok' } });
        return route.fulfill({ json: {} });
      });
      await page.goto('/?tab=marketplace');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('section.af-marketplace[data-ui="v2"]')).toBeVisible();
      await page.getByTestId('server-switcher').selectOption('peer-vega');
      const rclone = page.locator('article[aria-label="Rclone application"]');
      await expect(rclone).toBeVisible({ timeout: 20_000 });
      await rclone.locator('.af-menu-trigger').click();
      await page.locator('.af-menu:popover-open').first().getByRole('button', { name: 'Purge retained data', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: /Purge retained data for Rclone/ });
      await expect(dialog).toBeVisible({ timeout: 20_000 });
      const notice = dialog.getByTestId('confirm-target-server');
      await expect(notice).toContainText('Vega Media');
      await expect(notice).toHaveClass(/\baf-v2-callout\b/);
      await expect(notice).toHaveAttribute('data-tone', 'warn');
      const styles = await notice.evaluate((el) => {
        const PROPS = [
          'background-color', 'border-left-color', 'border-left-width', 'border-left-style', 'color',
          'padding-top', 'padding-right', 'padding-bottom', 'padding-left',
          'border-top-left-radius', 'border-top-right-radius', 'border-bottom-right-radius', 'border-bottom-left-radius',
        ];
        const pick = (node: Element) => {
          const cs = getComputedStyle(node);
          return Object.fromEntries(PROPS.map(p => [p, cs.getPropertyValue(p)]));
        };
        // A plain warn callout with the same head, next to the notice.
        const plain = document.createElement('div');
        plain.className = 'af-v2-callout';
        plain.dataset.tone = 'warn';
        plain.innerHTML = '<div class="af-v2-callout-title"><span>Plain warn callout</span></div>';
        el.after(plain);
        const tokens = document.createElement('span');
        tokens.style.setProperty('background-color', 'var(--af-v2-warn-soft)');
        el.after(tokens);
        const result = {
          notice: pick(el),
          plain: pick(plain),
          warnSoft: getComputedStyle(tokens).backgroundColor,
        };
        plain.remove();
        tokens.remove();
        return result;
      });
      const label = `${theme} Marketplace remote purge confirm notice`;
      expect(styles.notice, `${label}: computes like a plain warn callout`).toEqual(styles.plain);
      expect(styles.notice['background-color'], `${label}: --af-v2-warn-soft fill`).toBe(styles.warnSoft);
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(dialog).toBeHidden();
    });
  }

  // FlowAI is a signed-off page: none of the Services and Marketplace shared skins may
  // reach it. Each value below was measured on FlowAI as landed on nightly at 1920×1080.
  for (const theme of ['dark', 'light'] as const) {
    test(`FlowAI v2 keeps its own styles where shared skins could reach it in ${theme} mode`, async ({ page }) => {
      test.setTimeout(120_000);
      await page.setViewportSize({ width: 1920, height: 1080 });
      await setupSeededFlowAiAudit(page, { theme });
      await page.goto('/?tab=ai');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      const approval = page.locator('.af-v2-approval').first();
      await expect(approval).toBeVisible({ timeout: 15_000 });
      await page.mouse.move(1, 1);

      const measured: Record<string, unknown> = {};
      measured.approvalFacts = await approval.locator('dl.af-v2-facts').evaluate((dl) => {
        const cs = getComputedStyle(dl);
        const dt = getComputedStyle(dl.querySelector('dt') as Element);
        const dd = getComputedStyle(dl.querySelector('dd') as Element);
        return {
          display: cs.display,
          gridTemplateColumns: cs.gridTemplateColumns,
          gap: cs.gap,
          marginLeft: cs.marginLeft,
          marginTop: cs.marginTop,
          dt: { fontSize: dt.fontSize, lineHeight: dt.lineHeight, whiteSpace: dt.whiteSpace },
          dd: { fontSize: dd.fontSize, lineHeight: dd.lineHeight, whiteSpace: dd.whiteSpace, textOverflow: dd.textOverflow },
        };
      });
      measured.reviewInboxIcon = await approval.getByRole('button', { name: /Review in Approval Inbox/ }).locator('svg').first().evaluate((svg) => {
        const cs = getComputedStyle(svg);
        return { width: cs.width, height: cs.height };
      });
      // Expand "Inspect proposal" so the approval JSON is laid out.
      const details = approval.locator('details').first();
      if (await details.count()) {
        await details.locator('summary').click();
        measured.approvalJson = await approval.locator('pre.af-v2-approval-json').first().evaluate((pre) => {
          const cs = getComputedStyle(pre);
          return { padding: cs.padding, lineHeight: cs.lineHeight, fontFamily: cs.fontFamily, backgroundColor: cs.backgroundColor };
        });
        await details.locator('summary').click();
      }

      const nav = page.getByRole('navigation', { name: 'Conversation history', exact: true });
      const trigger = nav.getByRole('button', { name: /^More actions for / }).first();
      measured.rowTrigger = await trigger.evaluate((el) => {
        const cs = getComputedStyle(el);
        return { display: cs.display, lineHeight: cs.lineHeight, borderTopStyle: cs.borderTopStyle, whiteSpace: cs.whiteSpace };
      });
      await trigger.locator('..').hover();
      await trigger.click({ force: true });
      const menu = page.locator('.af-menu:popover-open').first();
      await expect(menu).toBeVisible();
      await page.mouse.move(1, 1);
      const del = menu.getByRole('button', { name: 'Delete conversation', exact: true });
      await expect(del).toBeVisible();
      measured.rowMenu = await menu.evaluate((el) => {
        const cs = getComputedStyle(el);
        return {
          width: Math.round(el.getBoundingClientRect().width),
          minWidth: cs.minWidth,
          maxWidth: cs.maxWidth,
          backgroundColor: cs.backgroundColor,
        };
      });
      measured.rowMenuDelete = await del.evaluate((el) => {
        const cs = getComputedStyle(el);
        const icon = el.querySelector('svg');
        return {
          color: cs.color,
          iconColor: icon ? getComputedStyle(icon).color : null,
          minHeight: cs.minHeight,
          lineHeight: cs.lineHeight,
        };
      });
      await page.keyboard.press('Escape');
      await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);

      await page.locator('#flowai-model-chip').click();
      await expect(page.locator('#flowai-model-popover')).toBeVisible();
      measured.modelSelect = await page.locator('#flowai-model-popover select.af-v2-picker-select').first().evaluate((el) => {
        const cs = getComputedStyle(el);
        return {
          height: cs.height,
          minHeight: cs.minHeight,
          lineHeight: cs.lineHeight,
          backgroundImage: cs.backgroundImage,
        };
      });
      await page.keyboard.press('Escape');
      await expect(page.locator('#flowai-model-popover')).toBeHidden();

      // Busy: hold the chat request, so "New conversation" is disabled while FlowAI answers.
      let releaseChat: () => void = () => {};
      const gate = new Promise<void>(resolve => { releaseChat = resolve; });
      await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, async route => {
        await gate;
        await route.abort('aborted').catch(() => {});
      });
      await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Which node has the most transcode headroom?');
      await page.getByRole('button', { name: 'Send', exact: true }).click();
      await expect(page.getByText('FlowAI is analyzing…').first()).toBeVisible({ timeout: 15_000 });
      const newConversation = page.getByRole('button', { name: 'New conversation', exact: true }).first();
      await expect(newConversation).toBeDisabled();
      await expect.poll(
        () => newConversation.evaluate(el => el.getAnimations().filter(a => a.playState === 'running').length),
        { timeout: 5_000 },
      ).toBe(0);
      measured.newConversationBusy = await newConversation.evaluate((el) => {
        const cs = getComputedStyle(el);
        return { opacity: cs.opacity, color: cs.color };
      });
      releaseChat();

      expect(measured).toEqual(FLOWAI_LANDED_STYLES[theme]);
    });
  }

  // docs/design-system.md rule 7: the dashboard is served with `style-src 'self'`,
  // so the browser drops a `style="..."` attribute. A computed value that was set
  // that way silently does nothing in production, which is how weighted table
  // columns once shipped as equal-width columns.
  test('every tab stays inside the style policy and table columns keep their weights', async ({ page }) => {
    test.setTimeout(90_000);
    await page.addInitScript(() => {
      const seen: string[] = [];
      (window as unknown as { __afStyleViolations: string[] }).__afStyleViolations = seen;
      document.addEventListener('securitypolicyviolation', event => {
        if (event.effectiveDirective.startsWith('style-src')) {
          seen.push(`${event.effectiveDirective} at ${event.sourceFile || 'inline'}:${event.lineNumber}`);
        }
      });
    });
    await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await installOutlineMocks(page, { variant: 'running' });
    const response = await page.goto('/');
    expect(response?.headers()['content-security-policy'] ?? '').toContain("style-src 'self'");
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();

    for (const tab of TABS) {
      await test.step(tab, async () => {
        const nav = page.getByTestId(`nav-${tab}`);
        await nav.click();
        await expect(nav).toHaveAttribute('aria-current', 'page');
        await page.waitForLoadState('networkidle');
        if (tab === 'network') {
          for (const subtab of NETWORK_SUBTABS) {
            await page.getByRole('tab', { name: subtab, exact: true }).click();
            await page.waitForLoadState('networkidle');
          }
          return;
        }
        if (tab !== 'audit') return;
        // Timestamp, actor, action, target type, target, detail, IP address: the
        // detail column is the widest and the plain columns are the narrowest.
        const widths = await page.locator('.af-grid table').first().locator('thead th')
          .evaluateAll(cells => cells.map(cell => cell.getBoundingClientRect().width));
        expect(widths).toHaveLength(7);
        expect(widths[5]).toBeGreaterThan(widths[0]);
        expect(widths[0]).toBeGreaterThan(widths[6] * 1.2);
      });
    }
    const violations = await page.evaluate(
      () => (window as unknown as { __afStyleViolations: string[] }).__afStyleViolations,
    );
    expect(violations).toEqual([]);
  });
});

for (const [locale, month] of [['en', 'Aug'], ['fr', 'août']] as const) {
  test(`filters Users by the displayed ${locale} month or the stored timestamp`, async ({ page }) => {
    await installAetherFlowMocks(page, { preserveStorage: true });
    await page.addInitScript(locale => localStorage.setItem('aetherflow-language', locale), locale);
    const timestamp = '2026-08-23T12:00:00Z';
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: [
      { id: 12, username: 'marin', role: 'user', created_at: timestamp },
      { id: 15, username: 'drew', role: 'user', created_at: '2026-11-21T09:00:00Z' },
    ] }));
    await page.goto('/?tab=users');
    const grid = page.getByRole('grid');
    const search = page.locator('.af-tab-content input[type=search]').first();
    await expect(grid.getByRole('row').filter({ hasText: 'marin' })).toContainText(month);
    for (const term of [month, timestamp]) {
      await search.fill(term);
      await expect(grid.getByRole('row').filter({ hasText: 'marin' })).toBeVisible();
      await expect(grid.getByText('drew', { exact: true })).toHaveCount(0);
    }
    await grid.focus();
    await page.keyboard.press('Enter');
    const detail = page.getByRole('dialog');
    await expect(detail).toContainText('marin');
    await page.keyboard.press('Escape');
    await grid.getByRole('row').filter({ hasText: 'marin' }).getByRole('button').click();
    await expect(detail).toBeVisible();
  });
}

test('skip link reaches the dashboard controls and browser titles follow navigation', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.goto('/?tab=overview');
  await expect(page).toHaveTitle('Overview · AetherFlow');
  await expect(page.getByTestId('overview-configure-button')).toBeVisible();
  await page.keyboard.press('Tab');
  await expect(page.locator('.af-skip-link')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.locator('#dashboard-content')).toBeFocused();
  await page.keyboard.press('Tab');
  expect(await page.locator('#dashboard-content').evaluate(el => el.contains(document.activeElement))).toBe(true);
  await page.getByTestId('nav-services').click();
  await expect(page).toHaveTitle('Services · AetherFlow');
  await page.goto('/share');
  await expect(page).toHaveTitle('Shared resource · AetherFlow');
});

test('phone notification text opens in full and channel actions align below each name', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  const message = 'Media library verification completed. '.repeat(9).trim();
  await page.route('**/api/v1/auth/notifications?*', route => route.fulfill({ json: [
    { id: 5, title: 'Verification', message, read: false, level: 'info' },
  ] }));
  await page.route('**/api/v1/admin/notifications/channels', route => route.fulfill({ json: {
    channels: ['Ops Discord (#atlas-alerts)', 'On-Call Telegram Bot', 'Gotify Homelab Push'].map((name, index) =>
      ({ name, id: index + 1, type: ['discord', 'telegram', 'gotify'][index], enabled: true })),
  } }));
  await page.goto('/?tab=notifications');
  const messageButton = page.getByRole('button', { name: message, exact: true });
  await messageButton.click();
  await expect(page.getByRole('dialog').locator('p')).toHaveText(message);
  await page.keyboard.press('Escape');
  await messageButton.focus();
  await page.keyboard.press('Enter');
  await expect(page.getByRole('dialog')).toBeVisible();
  await page.keyboard.press('Escape');
  const channels = page.locator('.af-channel-row');
  await expect(channels).toHaveCount(3);
  const bounds = await channels.evaluateAll(rows => rows.map(row => ({
    nameBottom: row.querySelector('h3')!.getBoundingClientRect().bottom,
    actionsTop: row.querySelector('.af-actions')!.getBoundingClientRect().top,
    menuRight: row.querySelector('.af-menu-trigger')!.getBoundingClientRect().right,
  })));
  for (const row of bounds) {
    expect(row.actionsTop).toBeGreaterThanOrEqual(row.nameBottom);
    expect(row.menuRight).toBeCloseTo(bounds[0].menuRight, 0);
  }
});

test('audit attributes approvals, filters and exports to the correct page', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page);
  const event = (id: number, action: string) => ({ id, action, username: 'operator', target_type: 'job', created_at: '2026-08-23T12:00:00Z' });
  await page.route('**/api/v1/admin/audit-log?*', route => {
    const pageTwo = new URL(route.request().url()).searchParams.get('offset') === '200';
    return route.fulfill({ json: { total: 201, entries: pageTwo ? [event(201, 'action_reject')] : [event(1, 'action_approve'), event(2, 'action_approve_failed')] } });
  });
  await page.goto('/?tab=audit');
  const summary = page.getByRole('region', { name: 'Audit summary' });
  await expect(summary).toContainText('201');
  const disclosure = summary.locator('summary');
  await expect(disclosure).toHaveText('On this page');
  await expect(summary.locator('dl')).toBeHidden();
  await disclosure.click();
  const approvals = summary.locator('dt').filter({ hasText: 'Operator approvals' }).locator('..').locator('dd');
  await expect(approvals).toHaveText('1');
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(approvals).toHaveText('0');
  const downloaded = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Export current page as JSON' }).click();
  const stream = await (await downloaded).createReadStream();
  const chunks: Buffer[] = [];
  for await (const chunk of stream!) chunks.push(Buffer.from(chunk));
  expect(JSON.parse(Buffer.concat(chunks).toString('utf8')).map((row: { id: number }) => row.id)).toEqual([201]);
});

test('aligns the four Overview plots with and without optional readings', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  const runs: Array<Array<{
    cardTop: number;
    cardBottom: number;
    sparkTop: number;
    sparkBottom: number;
    footTop: number;
    footBottom: number;
  }>> = [];

  for (const readings of [{ cpu_freq_mhz: 3400, load_average: [0.2, 0.3, 0.4] }, {}]) {
    await page.route('**/api/v1/auth/system/metrics', route => route.fulfill({ json: { cpu_usage: 25, ...readings } }));
    await page.goto('/');
    const root = page.locator('.af-overview[data-ui="v2"]');
    await expect(root).toBeVisible();
    const cards = root.locator('.af-ov-kpis > article.af-ov-kpi');
    await expect(cards).toHaveCount(4);
    await expect(cards.locator('.af-ov-spark')).toHaveCount(4);
    await expect(cards.locator('.af-ov-kpi-foot')).toHaveCount(4);

    const metrics = await cards.evaluateAll(nodes => nodes.map(node => {
      const card = node.getBoundingClientRect();
      const spark = node.querySelector('.af-ov-spark')!.getBoundingClientRect();
      const foot = node.querySelector('.af-ov-kpi-foot')!.getBoundingClientRect();
      return {
        cardTop: card.top,
        cardBottom: card.bottom,
        sparkTop: spark.top,
        sparkBottom: spark.bottom,
        footTop: foot.top,
        footBottom: foot.bottom,
      };
    }));
    runs.push(metrics);

    // All four KPI cards share one horizontal row and anchor their footers to the card baseline.
    expect(Math.max(...metrics.map(m => m.cardTop)) - Math.min(...metrics.map(m => m.cardTop))).toBeLessThanOrEqual(1);
    expect(Math.max(...metrics.map(m => m.cardBottom)) - Math.min(...metrics.map(m => m.cardBottom))).toBeLessThanOrEqual(1);
    expect(Math.max(...metrics.map(m => m.footBottom)) - Math.min(...metrics.map(m => m.footBottom))).toBeLessThanOrEqual(1);
    // INT-r4 (OpusXH-code #4): every card in the visual row shares one footer divider y.
    expect(Math.max(...metrics.map(m => m.footTop)) - Math.min(...metrics.map(m => m.footTop))).toBeLessThanOrEqual(1);
    for (const m of metrics) {
      expect(m.cardBottom - m.footBottom).toBeLessThanOrEqual(20);
      expect(m.sparkBottom).toBeLessThanOrEqual(m.footTop + 1);
    }
  }

  // Omitting optional CPU readings (frequency / load average) must not shift any card's sparkline or footer.
  const [withReadings, withoutReadings] = runs;
  for (let i = 0; i < 4; i += 1) {
    expect(Math.abs(withReadings[i].sparkTop - withoutReadings[i].sparkTop)).toBeLessThanOrEqual(1);
    expect(Math.abs(withReadings[i].footTop - withoutReadings[i].footTop)).toBeLessThanOrEqual(1);
    expect(Math.abs(withReadings[i].footBottom - withoutReadings[i].footBottom)).toBeLessThanOrEqual(1);
  }
});

test('keeps one KPI footer divider per visual row at 1024 when the Network footer wraps', async ({ page }) => {
  // INT-r4 (OpusXH-code #4): 2x2 KPI layout at 1024 with since-boot counters in German, so the
  // Network footer (since-boot totals + "Aufschlüsselung nach Schnittstelle") needs two lines.
  await installAetherFlowMocks(page, { preserveStorage: true });
  await page.addInitScript(() => localStorage.setItem('aetherflow-language', 'de'));
  await page.setViewportSize({ width: 1024, height: 900 });
  await page.route('**/api/v1/auth/system/metrics', route => route.fulfill({ json: {
    cpu_usage: 34.2,
    memory: { used: 48.6, total: 128.0 },
    network: { down: '84.6MB/s', up: '31.2MB/s' },
    disk_io: { read_bytes_sec: 142_800_000, write_bytes_sec: 58_400_000 },
    net_rx_bytes: 14.8 * 1024 ** 4,
    net_tx_bytes: 9.2 * 1024 ** 4,
  } }));
  await page.goto('/?tab=overview');
  const cards = page.locator('.af-overview[data-ui="v2"] .af-ov-kpis > article.af-ov-kpi');
  await expect(cards).toHaveCount(4);
  await expect(cards.nth(2).locator('.af-ov-kpi-foot')).toContainText(/RX/);
  await expect(cards.nth(2).locator('.af-ov-kpi-foot button')).toContainText('Aufschlüsselung');
  const measure = () => cards.evaluateAll(nodes => nodes.map(node => {
    const card = node.getBoundingClientRect();
    const foot = node.querySelector('.af-ov-kpi-foot')!.getBoundingClientRect();
    return { cardTop: card.top, footTop: foot.top, footHeight: foot.height };
  }));
  await expect.poll(async () => {
    const m = await measure();
    return m[2].footHeight > Math.min(m[0].footHeight, m[1].footHeight) + 8;
  }, { message: 'the Network footer wraps at 1024' }).toBe(true);
  const metrics = await measure();
  const rows: Array<typeof metrics> = [];
  for (const m of metrics) {
    const row = rows.find(r => Math.abs(r[0].cardTop - m.cardTop) <= 1);
    if (row) row.push(m);
    else rows.push([m]);
  }
  expect(rows.length).toBe(2);
  for (const row of rows) {
    expect(row.length).toBe(2);
    expect(Math.max(...row.map(m => m.footTop)) - Math.min(...row.map(m => m.footTop))).toBeLessThanOrEqual(1);
  }
});

test('Touch Mode keeps short time filters reachable and a locked checkmark readable', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await page.addInitScript(() => {
    localStorage.setItem('aetherflow-touch-mode', 'on');
    localStorage.setItem('aetherflow-theme', 'light');
  });
  await page.route('**/api/v1/admin/notifications/rules', route => route.fulfill({ json: { rules: [
    { id: 1, name: 'CPU watch', condition_type: 'cpu_usage', condition_value: '70', level: 'warning', enabled: true },
  ] } }));
  await page.goto('/?tab=overview');
  const range = page.getByTestId('history-window-1h');
  await expect(range).toBeVisible();
  const hit = await range.boundingBox();
  expect(Math.min(hit!.width, hit!.height)).toBeGreaterThanOrEqual(44);
  await page.goto('/?tab=notifications');
  const checked = page.getByRole('checkbox', { name: 'CPU threshold' });
  await expect(checked).toBeDisabled();
  await expect(checked).toBeChecked();
  await expect(checked).toHaveCSS('background-color', 'rgb(71, 85, 105)');
  await expect(checked).toHaveCSS('background-image', /stroke.*white/i);
  await expect(page.getByRole('checkbox', { name: 'Disk threshold' })).not.toBeChecked();
});
