import { expect, test, type Locator, type Page } from '@playwright/test';
import { aiCatalog, installAetherFlowMocks, installOutlineMocks, installSettingsRichRoutes } from './support/mockAetherFlow';
import { clickAction } from './support/menus';

// Runtime guard for the one-surface design (docs/design-system.md): page content
// outside UI v2 subtrees (`[data-ui="v2"]`) is never boxed and never pill-shaped.
// Inside `[data-ui="v2"]` ("Softened A" — FlowAI, Overview, Services, Marketplace,
// Streaming, Network, Cluster), surfaces stay flat (no gradients, no non-overlay box-shadows,
// no text-shadow/drop-shadow/backdrop-filter), non-overlay visible borders use only
// `--af-v2-border-subtle`, tone rule/hairline tokens, or focus accent, and every painted
// corner radius must belong to the v2 radius scale {0, 4px, 6px, 8px, 12px} or 50% on
// near-square circles (no pills). The static Rust contract tests reject retired class
// names; this checks what the browser actually paints.

const TABS = [
  'overview', 'inbox', 'services', 'marketplace', 'mcbrowser', 'fileshare', 'streaming', 'mediaflow',
  'ai', 'network', 'cluster', 'users', 'audit', 'settings', 'quotas',
];

// Settings pages that mount only when their subtab is open (General is the default).
const SETTINGS_SUBTABS = [
  'FlowAI', 'Notifications', 'Updates', 'Backups & restore', 'Single sign-on',
  'Metadata', 'Appearance & device', 'Security & 2FA',
];

// Network sub-tabs that mount lazily inside TabPanel.
const NETWORK_SUBTABS = ['WireGuard', 'Tailscale', 'Outline', 'External access', 'Diagnostics'];

// Cluster v2 sub-tabs (Peers is default; Transcoding stays mounted with `hidden` when inactive).
const CLUSTER_SUBTABS = ['Peers', 'Transcoding'];

// Surfaces that are allowed to keep an edge or a tint on the page itself.
const ALLOWED_BOXES = ['.af-topology-frame', '.af-code', '.af-thumb', '.af-editor', '.af-input'];

type Finding = { tag: string; cls: string; text: string; size: string; why: string };

// One exact [selector, CSS property, value] triple whose painted line the box-line audit accepts.
type LineExemption = readonly [selector: string, property: 'border-left' | 'border-left-color' | 'border-color', value: string];

// Network/Cluster tone lines. Mirrors `NC_TONE_LINE_EXEMPTIONS` in
// frontend-rs/crates/af-web-ui/tests/design_contract.rs entry for entry; change both together.
// Only the Network/Cluster test passes this list. No selector, property or tone wildcards.
const NC_ROOT = '[data-ui="v2"]:where(.af-network, .af-cluster)';
const NC_TONE_LINE_EXEMPTIONS: LineExemption[] = [
  [`${NC_ROOT} .af-v2-callout`, 'border-left', '2px solid var(--af-v2-callout-rule)'],
  [`${NC_ROOT} .af-v2-callout-facts > *`, 'border-left', '1px solid var(--af-v2-callout-hairline)'],
  [`${NC_ROOT} :is(.obs-checkbox, input[type="checkbox"]):not(.af-v2-switch):checked`, 'border-color', 'var(--af-v2-accent-strong)'],
  [`${NC_ROOT} .af-notice`, 'border-left', '2px solid var(--af-v2-accent)'],
  [`${NC_ROOT} .af-notice-ok`, 'border-left-color', 'var(--af-v2-ok-rule)'],
  [`${NC_ROOT} .af-notice-info`, 'border-left-color', 'var(--af-v2-accent)'],
];

function auditPaintedSurfaces(
  { scope, allowed, lineExemptions = [], allowDashboardLeftRules = true }: {
    scope: string;
    allowed: string[];
    lineExemptions?: LineExemption[];
    allowDashboardLeftRules?: boolean;
  },
) {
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
  // The allowance above matches by colour, and --af-v2-accent-rule is --af-v2-accent, so it would
  // also cover the Network/Cluster accent lines. That test turns it off and names its lines exactly.
  if (!allowDashboardLeftRules) dashboardLeftRuleColors.length = 0;
  const v2AccentColor = resolveRootColor('--af-v2-accent');
  const v2DotRingColor = resolveRootColor('--af-fg-muted');
  const isExemptLine = (el: Element, s: CSSStyleDeclaration, side: 'Top' | 'Right' | 'Bottom' | 'Left') =>
    lineExemptions.some(([selector, property, value]) => {
      if (property !== 'border-color' && side !== 'Left') return false;
      if (!el.matches(selector)) return false;
      const parts = value.match(/^(?:([\d.]+)px solid )?var\((--[a-z0-9-]+)\)$/);
      if (!parts) return false;
      const [, width, token] = parts;
      if (width && (s[`border${side}Style`] !== 'solid'
        || Math.abs(parseFloat(s[`border${side}Width`]) - Number(width)) > 0.5)) return false;
      // Callout rule and hairline tokens are set per tone, so resolve them on the element.
      return colorsMatch(parseColor(s[`border${side}Color`]), parseColor(getComputedStyle(el).getPropertyValue(token)));
    });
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
      if (!matchesAllowed && !matchesFocusAccent && !matchesDashboardLeftRule
        && !(prefix === '' && isExemptLine(el, s, side))) {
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
      const isOverlay = el.matches('[popover], dialog, .af-menu, .af-modal, .af-v2-popover, .af-v2-convos-drawer, .af-topo-help-popover, .af-chart-tooltip');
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
  '.af-inbox-inspect-btn',
  '.af-inbox-pager-actions > button',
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
    withUpdateError?: boolean;
    credentialApiKey?: string;
  },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });
  const extraServices = {
    ...(options.withNoMetricsService ? { [NO_METRICS_REASSIGNED_SERVICE.id]: NO_METRICS_REASSIGNED_SERVICE } : {}),
    ...(options.withUptimeKuma ? { [UPTIME_KUMA_SERVICE.id]: UPTIME_KUMA_SERVICE } : {}),
    ...(options.withUpdateError ? {
      emby: {
        id: 'emby',
        name: 'Emby',
        slug: 'emby',
        status: 'running',
        version: '4.8.11',
        installed_version: '4.8.11',
        update_error: 'GitHub API rate limit exceeded',
        managed_by: 'systemd',
        process: 'emby-server',
        enabled: true,
      },
    } : {}),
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
  options: {
    theme: 'dark' | 'light';
    touchMode?: boolean;
    withLongCopy?: boolean;
    withUpdateError?: boolean;
    extraApps?: Array<Record<string, unknown>>;
    pluginScopesOverride?: Array<{ method: string; route: string }>;
    member?: boolean;
    enableWS?: boolean;
  },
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
  const apps: Array<Record<string, unknown>> = [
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
  if (options.withUpdateError) {
    apps.push({
      id: 'emby',
      name: 'Emby',
      desc: 'Personal media server.',
      hits: 4200,
      category: 'Media & IPTV',
      status: 'running',
      progress: 0,
      installed_version: '4.8.11',
      update_error: 'GitHub API rate limit exceeded',
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    });
  }
  if (options.extraApps?.length) {
    apps.push(...options.extraApps);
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
          granted_scopes: options.pluginScopesOverride ?? [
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

async function setupSeededSettingsAudit(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });
  await installSettingsRichRoutes(page, {
    role: 'admin',
    updateState: 'available',
    backupState: 'populated',
    totpEnabled: true,
    oidcWithApps: true,
    notificationsPopulated: true,
    metadataPopulated: true,
  });
  await page.addInitScript(({ theme, touchMode }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
  }, { theme: options.theme, touchMode: Boolean(options.touchMode) });
}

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

// R4 A5.3: one History fixture row from the previous calendar year (relative to the browser
// clock), which makes `format_timestamp` add the year to the Started cell.
const PRIOR_YEAR_HISTORY_YEAR = new Date().getFullYear() - 1;
// The DataGrid's row-detail button is named `${tt("Details")} · ${value}` (grid.rs).
const GRID_DETAILS_LABEL: Record<'en' | 'de' | 'dk' | 'es' | 'fr' | 'zh', string> = {
  en: 'Details', de: 'Details', dk: 'Detaljer', es: 'Detalles', fr: 'Détails', zh: '详情',
};
// R8 R4.2 [FC7-2]: the History grid's Play method column header (`Streaming.playMethodColumn`).
const PLAY_METHOD_HEADER: Record<'en' | 'de' | 'dk' | 'es' | 'fr' | 'zh', string> = {
  en: 'Play method', de: 'Wiedergabeart', dk: 'Afspilning', es: 'Reproducción', fr: 'Lecture', zh: '播放方式',
};
const PRIOR_YEAR_HISTORY_STARTED_AT = `${PRIOR_YEAR_HISTORY_YEAR}-05-28T00:48:00Z`;
const PRIOR_YEAR_HISTORY_ENDED_AT = `${PRIOR_YEAR_HISTORY_YEAR}-05-28T02:32:00Z`;

async function setupSeededStreamingAudit(
  page: Page,
  options: {
    theme: 'dark' | 'light';
    touchMode?: boolean;
    locale?: 'en' | 'de' | 'dk' | 'es' | 'fr' | 'zh';
    getTaskProgress?: () => number;
    getUpdatedAt?: () => string;
  },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });

  const posterSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 180"><rect width="120" height="180" fill="#1e293b"/></svg>';
  await page.route('**/api/v1/auth/streaming/artwork/**', route =>
    route.fulfill({ status: 200, contentType: 'image/svg+xml', body: posterSvg }),
  );
  await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
    const taskProgress = options.getTaskProgress ? options.getTaskProgress() : 46;
    const updatedAt = options.getUpdatedAt ? options.getUpdatedAt() : '2026-12-03T12:10:00Z';
    return route.fulfill({
      json: {
      servers: [
        {
          provider: 'jellyfin',
          name: 'Atlas Jellyfin',
          status: 'connected',
          serverId: 'jf-atlas-01',
          version: '12.4.0',
          url: 'https://jellyfin.atlas.example.com',
          enabled: true,
          libraryCounts: { movies: 1284, series: 212, episodes: 9860, collections: 38, audio: 4512 },
        },
        {
          provider: 'plex',
          name: 'Atlas Plex',
          status: 'connected',
          serverId: 'px-atlas-01',
          version: '1.41.5',
          url: 'https://plex.atlas.example.com',
          enabled: true,
          libraryCounts: { movies: 1190, series: 198, episodes: 9402, collections: 0, audio: 3977 },
        },
        {
          provider: 'emby',
          name: 'Nova Emby',
          status: 'disconnected',
          serverId: 'em-nova-01',
          version: '4.8.11',
          url: 'https://emby.nova.example.com',
          enabled: true,
          errorMessage: 'Connection timed out',
        },
        {
          provider: 'plex',
          name: 'Archive Plex',
          status: 'disabled',
          serverId: 'px-archive-01',
          version: '1.41.5',
          url: 'https://archive.plex.example.com',
          enabled: false,
        },
      ],
      activeSessions: [
        {
          provider: 'jellyfin',
          sessionId: 'sess-direct-1',
          serverId: 'jf-atlas-01',
          serverName: 'Atlas Jellyfin',
          userId: 'u-maya',
          userName: 'maya',
          clientName: 'Swiftfin',
          deviceName: 'Apple TV 4K',
          deviceId: 'atv-maya-1',
          appVersion: '1.3.2',
          ipAddress: '192.0.2.11',
          isLan: true,
          itemName: 'Interstellar Horizon',
          itemType: 'Movie',
          productionYear: '2025',
          hasArtwork: true,
          artworkItemId: 'art-horizon',
          playMethod: 'DirectPlay',
          state: 'playing',
          progressPct: 62.0,
          positionSecs: 5240,
          durationSecs: 8400,
          container: 'MKV',
          videoResolution: '4K',
          videoCodec: 'HEVC',
          videoRange: 'HDR10',
          videoFramerate: 23.98,
          isVideoDirect: true,
          audioCodec: 'TRUEHD',
          audioChannels: '8',
          audioLayout: '7.1 Atmos',
          audioLanguage: 'ENG',
          isAudioDirect: true,
          subtitleCodec: 'SRT',
          subtitleLanguage: 'ENG',
          bandwidthMbps: '48.2',
          bitrateBps: '48200000',
          sessionDataBytes: 18_468_359_372,
          startedAt: '2026-12-03T10:43:00Z',
          startedAtObserved: true,
          supportsMediaControl: true,
          canSendMessage: true,
        },
        {
          provider: 'plex',
          sessionId: 'sess-hw-2',
          serverId: 'px-atlas-01',
          serverName: 'Atlas Plex',
          userId: 'u-sam',
          userName: 'sam',
          clientName: 'Plex Web',
          deviceName: 'Workstation',
          deviceId: 'ws-sam-2',
          appVersion: '4.142.1',
          ipAddress: '192.0.2.24',
          isLan: true,
          itemName: 'The Silent Meridian',
          itemType: 'Episode',
          seriesName: 'Orbital Drift',
          seasonNumber: '2',
          episodeNumber: '7',
          hasArtwork: true,
          artworkItemId: 'art-meridian',
          playMethod: 'Transcode',
          state: 'playing',
          progressPct: 38.0,
          positionSecs: 1340,
          durationSecs: 3480,
          container: 'MKV',
          targetContainer: 'MP4',
          videoResolution: '1080p',
          videoCodec: 'HEVC',
          targetVideoCodec: 'H264',
          videoRange: 'HDR10',
          videoFramerate: 23.98,
          isVideoDirect: false,
          audioCodec: 'EAC3',
          targetAudioCodec: 'AAC',
          audioChannels: '6',
          audioLayout: '5.1',
          audioLanguage: 'ENG',
          isAudioDirect: false,
          hwAccel: 'NVENC',
          transcodeReasons: ['VideoCodecNotSupported', 'ContainerBitrateExceedsLimit'],
          transcodeSpeed: 4.2,
          transcodeThrottled: true,
          bufferedSecs: 540,
          bandwidthMbps: '14.8',
          bitrateBps: '14800000',
          sessionDataBytes: 2_469_606_195,
          startedAt: '2026-12-03T11:48:00Z',
          startedAtObserved: true,
          supportsMediaControl: false,
          canSendMessage: false,
        },
        {
          provider: 'jellyfin',
          sessionId: 'sess-sw-3',
          serverId: 'jf-atlas-01',
          serverName: 'Atlas Jellyfin',
          userId: 'u-jordan',
          userName: 'jordan',
          clientName: 'Jellyfin Android',
          deviceName: 'Pixel 9 Pro',
          deviceId: 'px9-jordan',
          appVersion: '2.6.3',
          ipAddress: '198.51.100.89',
          isLan: false,
          itemName: 'Signal Lost',
          itemType: 'Episode',
          seriesName: 'Deep Relay',
          seasonNumber: '1',
          episodeNumber: '4',
          hasArtwork: true,
          artworkItemId: 'art-relay',
          playMethod: 'Transcode',
          state: 'paused',
          progressPct: 48.0,
          positionSecs: 1440,
          durationSecs: 3000,
          container: 'MKV',
          targetContainer: 'TS',
          videoResolution: '1080p',
          videoCodec: 'AV1',
          targetVideoCodec: 'H264',
          videoRange: 'SDR',
          videoFramerate: 24.0,
          isVideoDirect: false,
          audioCodec: 'DTS',
          targetAudioCodec: 'AAC',
          audioChannels: '2',
          audioLayout: 'Stereo',
          audioLanguage: 'JPN',
          isAudioDirect: false,
          subtitleCodec: 'ASS',
          subtitleDelivery: 'Encode',
          subtitleLanguage: 'ENG',
          hwAccel: 'Software',
          transcodeReasons: ['SubtitleCodecNotSupported'],
          transcodeSpeed: 1.1,
          bufferedSecs: 134,
          bandwidthMbps: '6.4',
          bitrateBps: '6400000',
          sessionDataBytes: 1_181_116_006,
          startedAt: '2026-12-03T11:38:00Z',
          startedAtObserved: true,
          supportsMediaControl: true,
          canSendMessage: true,
        },
      ],
      scheduledTasks: [
        {
          id: 'task-trickplay',
          key: 'RefreshTrickplayImages',
          provider: 'jellyfin',
          serverName: 'Atlas Jellyfin',
          name: 'Generate trickplay images',
          category: 'Library',
          description: 'Generates trickplay preview images.',
          state: 'Running',
          currentProgressPct: taskProgress,
          lastExecutionStatus: 'Completed',
          lastExecutionEnd: '2026-12-03T00:10:00Z',
        },
        {
          id: 'task-scan',
          key: 'RefreshLibrary',
          provider: 'jellyfin',
          serverName: 'Atlas Jellyfin',
          name: 'Scan media library',
          category: 'Library',
          description: 'Scans libraries for new files.',
          state: 'Idle',
          lastExecutionStatus: 'Completed',
          lastExecutionEnd: '2026-12-03T10:00:00Z',
        },
        {
          id: 'task-cache',
          key: 'CleanCache',
          provider: 'jellyfin',
          serverName: 'Atlas Jellyfin',
          name: 'Clean transcode directory',
          category: 'Maintenance',
          description: 'Removes expired cache segments.',
          state: 'Idle',
          lastExecutionStatus: 'Failed',
          lastExecutionEnd: '2026-12-03T06:00:00Z',
          lastErrorMessage: 'Permission denied on /cache/transcodes',
        },
      ],
      liveSummary: {
        activeStreams: 3,
        directPlayCount: 1,
        directStreamCount: 0,
        transcodeCount: 2,
        totalBandwidthMbps: 69.4,
        activeSessionBytes: 22_119_081_573,
        lanStreams: 2,
        wanStreams: 1,
        hwTranscodeCount: 1,
        swTranscodeCount: 1,
        isDemoMode: false,
        updatedAt,
      },
      updatedAt,
      analytics: {
        windowDays: 30,
        totalPlays: 418,
        totalWatchTimeSecs: 1_124_800,
        totalDataUsedBytes: 2_726_788_836_884,
        uniqueUsers: 6,
        uniqueTitles: 142,
        avgCompletionPct: 86.4,
        peakBandwidthMbps: 92.4,
        streamTypes: {
          directPlayCount: 284,
          directPlayPct: 67.9,
          directStreamCount: 76,
          directStreamPct: 18.2,
          transcodeCount: 58,
          transcodePct: 13.9,
        },
        mediaTypeBreakdown: [
          { label: 'Episode', count: 248, pct: 59.3, watchTimeSecs: 612000, dataUsedBytes: 1_231_453_023_109 },
          { label: 'Movie', count: 118, pct: 28.2, watchTimeSecs: 468000, dataUsedBytes: 1_418_370_000_000 },
        ],
        resolutionBreakdown: [
          { label: '1080p', count: 202, pct: 48.3, watchTimeSecs: 568000, dataUsedBytes: 912_000_000_000 },
          { label: '4K HDR', count: 164, pct: 39.2, watchTimeSecs: 512000, dataUsedBytes: 1_737_000_000_000 },
        ],
        codecBreakdown: [
          { label: 'HEVC', count: 228, pct: 54.5, watchTimeSecs: 642000, dataUsedBytes: 1_693_000_000_000 },
          { label: 'AV1', count: 84, pct: 20.1, watchTimeSecs: 248000, dataUsedBytes: 538_000_000_000 },
        ],
        audioCodecBreakdown: [
          { label: 'EAC3', count: 168, pct: 40.2, watchTimeSecs: 462000, dataUsedBytes: 1_011_000_000_000 },
        ],
        clientBreakdown: [
          { label: 'Swiftfin', count: 164, pct: 39.2, watchTimeSecs: 486000, dataUsedBytes: 1_297_000_000_000 },
        ],
        hwAccelBreakdown: [
          { label: 'NVENC', count: 36, pct: 62.1, watchTimeSecs: 96600, dataUsedBytes: 263_000_000_000 },
          { label: 'Unknown', count: 6, pct: 10.3, watchTimeSecs: 16600, dataUsedBytes: 44_000_000_000 },
        ],
        timeSeriesGranularity: 'day',
        timeSeries: [
          { date: '2026-11-30', plays: 18, watchTimeSecs: 54000, dataUsedBytes: 120_000_000_000, peakBandwidthMbps: 68.4, directPlayCount: 12, directStreamCount: 4, transcodeCount: 2 },
          { date: '2026-12-01', plays: 22, watchTimeSecs: 66000, dataUsedBytes: 148_000_000_000, peakBandwidthMbps: 84.1, directPlayCount: 15, directStreamCount: 4, transcodeCount: 3 },
          { date: '2026-12-02', plays: 25, watchTimeSecs: 74000, dataUsedBytes: 164_000_000_000, peakBandwidthMbps: 92.4, directPlayCount: 17, directStreamCount: 5, transcodeCount: 3 },
        ],
        topUsers: [
          { userId: 'u-maya', userName: 'maya', provider: 'jellyfin', totalPlays: 142, totalWatchSecs: 412800, totalDataBytes: 1_033_000_000_000, uniqueItems: 54, directPlayCount: 112, transcodeCount: 14, avgCompletionPct: 91.2, lastDevice: 'Apple TV 4K', lastSeenAt: '2026-12-03T12:08:00Z' },
        ],
        topTitles: [
          { itemId: 'art-horizon', itemName: 'Interstellar Horizon', itemType: 'Movie', seriesName: '', productionYear: 2025, provider: 'jellyfin', videoResolution: '4K HDR', videoCodec: 'HEVC', totalPlays: 14, uniqueViewers: 5, totalWatchSecs: 114200, totalDataBytes: 461_000_000_000, avgCompletionPct: 96.4, lastWatchedAt: '2026-12-03T12:08:00Z' },
        ],
        recentHistory: [],
        historicalEstimates: [
          {
            provenance: 'tautulli',
            records: '2031',
            undatedRecords: '18',
            reportedWatchTimeSecs: 1_944_000,
            timeSeries: [
              { date: '2026-12-01', watchTimeSecs: 64800 },
              { date: '2026-12-02', watchTimeSecs: 86400 },
            ],
          },
        ],
      },
    },
    });
  });
  await page.route('**/api/v1/auth/streaming/history?*', route => route.fulfill({
    json: {
      scope: { snapshotToken: 'snap-v2-audit', asOf: '2026-12-03T12:00:00Z', expiresAt: '2026-12-03T13:00:00Z', permissionScope: 'admin_all', dateSemantics: 'utc' },
      counts: { matchingRecords: 3, availableRecords: 3, confirmedPlays: 3, watchTimeSecs: 18120, undatedRecords: 0 },
      items: [
        { id: 101, provider: 'jellyfin', serverId: 'jf-atlas-01', userId: 'u-maya', userName: 'maya', itemId: 'art-horizon', itemName: 'Interstellar Horizon', seriesName: '', itemType: 'Movie', playMethod: 'DirectPlay', startedAt: '2026-12-03T08:00:00Z', endedAt: '2026-12-03T10:20:00Z', lastSeenAt: '2026-12-03T10:20:00Z', provenance: 'observed_session', policyStatus: 'included', watchedSecs: 8400, included: true },
        { id: 102, provider: 'plex', serverId: 'px-atlas-01', userId: 'u-sam', userName: 'sam', itemId: 'art-meridian', itemName: 'The Silent Meridian', seriesName: 'Orbital Drift', itemType: 'Episode', playMethod: 'Transcode', startedAt: '2026-12-03T05:00:00Z', endedAt: '2026-12-03T05:58:00Z', lastSeenAt: '2026-12-03T05:58:00Z', provenance: 'imported_event', policyStatus: 'included', watchedSecs: 3480, included: true },
        // R4 A5.3: a PRIOR-calendar-year row, so "Started" renders its longest, year-inclusive
        // form under the default "All time" window: en "May 28, 2025, 12:48 AM" (00:48Z in UTC; B4
        // measured it as the widest en Started value, 170px) and de "28. Mai 2025, 00:48".
        { id: 103, provider: 'emby', serverId: 'em-nova-01', userId: 'u-elena', userName: 'elena', itemId: 'art-glass', itemName: 'Glass Archive', seriesName: '', itemType: 'Movie', playMethod: 'DirectStream', startedAt: PRIOR_YEAR_HISTORY_STARTED_AT, endedAt: PRIOR_YEAR_HISTORY_ENDED_AT, lastSeenAt: PRIOR_YEAR_HISTORY_ENDED_AT, provenance: 'observed_session', policyStatus: 'included', watchedSecs: 6240, included: true },
      ],
      nextCursor: 'cursor-2',
    },
  }));
  await page.route('**/api/v1/auth/streaming/patterns?*', route => route.fulfill({
    json: {
      activity: {
        timeseries: [
          { bucketStart: '2026-12-01T00:00:00Z', playCount: 18, watchTimeSecs: 64800 },
          { bucketStart: '2026-12-02T00:00:00Z', playCount: 24, watchTimeSecs: 86400 },
        ],
      },
      concurrency: {
        buckets: [
          { bucketStart: '2026-12-01T00:00:00Z', status: 'available', peakConcurrency: 4 },
          { bucketStart: '2026-12-02T00:00:00Z', status: 'available', peakConcurrency: 6 },
        ],
      },
    },
  }));
  await page.route('**/api/v1/auth/streaming/drilldown?*', route => route.fulfill({
    json: {
      cohortDistinctPlays: 2,
      cohortDistinctUsers: 2,
      cohortDistinctItems: 2,
      users: [{ provider: 'jellyfin', serverId: 'jf-atlas-01', userId: 'u-maya', userName: 'maya', playCount: 1, watchTimeSecs: 8400 }],
      clients: [{ clientName: 'Swiftfin', deviceName: 'Apple TV 4K', playCount: 1, watchTimeSecs: 8400 }],
      items: [{ provider: 'jellyfin', serverId: 'jf-atlas-01', itemId: 'art-horizon', itemName: 'Interstellar Horizon', playCount: 1, watchTimeSecs: 8400 }],
      libraries: [{ provider: 'jellyfin', serverId: 'jf-atlas-01', libraryId: 'lib-movies', libraryName: 'Movies', playCount: 1, watchTimeSecs: 8400 }],
      genres: [{ genre: 'Science Fiction', playCount: 2, watchTimeSecs: 11880 }],
    },
  }));
  await page.route('**/api/v1/admin/streaming/imports/status', route => route.fulfill({
    json: { maxBatchEvents: 500, capabilities: [], checkpoints: [] },
  }));
  await page.route('**/api/v1/admin/streaming/policies', route => route.fulfill({
    json: { minimumWatchSecs: 120, reconnectWindowSecs: 300, excludedUsers: [], excludedLibraries: [] },
  }));
  await page.route('**/api/v1/admin/streaming/user-links', route => route.fulfill({
    json: { links: [{ afUserId: 2, afUsername: 'maya', provider: 'jellyfin', serverId: 'jf-atlas-01', providerUserId: 'jf-maya' }] },
  }));

  await page.addInitScript(({ theme, touchMode, locale }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
    if (locale) {
      window.localStorage.setItem('aetherflow-language', locale);
    }
  }, { theme: options.theme, touchMode: Boolean(options.touchMode), locale: options.locale ?? null });
}

async function setupSeededAdminAudit(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await installOutlineMocks(page, { variant: 'running' });

  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false, created_at: '2026-08-05T10:00:00Z' },
        { id: 2, username: 'maya', email: 'maya@example.com', role: 'admin', totp_enabled: true, is_oauth: true, created_at: '2026-08-27T10:00:00Z' },
        { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: true, is_oauth: false, created_at: '2026-09-20T10:00:00Z' },
        { id: 4, username: 'jordan', email: 'jordan@example.com', role: 'user', totp_enabled: false, is_oauth: true, created_at: '2026-10-12T10:00:00Z' },
        { id: 5, username: 'elena', email: 'elena@example.com', role: 'user', totp_enabled: true, is_oauth: false, created_at: '2026-11-02T10:00:00Z' },
        { id: 6, username: 'devon', email: 'devon@example.com', role: 'user', totp_enabled: false, is_oauth: false, created_at: '2026-11-19T10:00:00Z' },
      ],
    },
  }));

  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        { user_id: 1, username: 'admin', quota_bytes: 4 * 1024 ** 4, used_bytes: Math.round(1.84 * 1024 ** 4), soft_limit_bytes: Math.round(3.6 * 1024 ** 4), configured: true, status: 'active', source: 'runner', grace_status: null, updated_at: '2026-12-03T02:34:00Z' },
        { user_id: 2, username: 'maya', quota_bytes: 4 * 1024 ** 4, used_bytes: Math.round(2.42 * 1024 ** 4), soft_limit_bytes: Math.round(3.6 * 1024 ** 4), configured: true, status: 'active', source: 'runner', grace_status: null, updated_at: '2026-12-03T02:34:00Z' },
        { user_id: 3, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: Math.round(1.72 * 1024 ** 4), soft_limit_bytes: Math.round(1.6 * 1024 ** 4), configured: true, status: 'warning', source: 'runner', grace_status: '6d remaining', updated_at: '2026-12-03T02:34:00Z' },
        { user_id: 4, username: 'jordan', quota_bytes: 2 * 1024 ** 4, used_bytes: Math.round(0.88 * 1024 ** 4), soft_limit_bytes: Math.round(1.8 * 1024 ** 4), configured: true, status: 'active', source: 'manual', grace_status: null, updated_at: '2026-12-03T02:34:00Z' },
        { user_id: 6, username: 'devon', quota_bytes: 1024 ** 4, used_bytes: 1024 ** 4, soft_limit_bytes: Math.round(0.85 * 1024 ** 4), configured: true, status: 'exceeded', source: 'runner', grace_status: 'Expired', updated_at: '2026-12-03T02:34:00Z' },
        { user_id: 7, username: 'priya', quota_bytes: 0, used_bytes: 128 * 1024 ** 3, soft_limit_bytes: null, configured: false, status: 'unconfigured', source: 'runner', grace_status: null, updated_at: '2026-12-03T02:34:00Z' },
      ],
    },
  }));

  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({
    json: {
      total: 1284,
      entries: [
        { id: 1284, username: 'admin', action: 'action_approved', target_type: 'pending_action', target_id: '409', detail: 'Aligned jellyfin-ffmpeg8 on nova.example.com and verified path parity', ip_address: '198.51.100.14', severity: 'info', created_at: '2026-12-03T02:27:00Z' },
        { id: 1283, username: 'flowai', action: 'ai_action_proposed', target_type: 'storage', target_id: 'nvme-cache', detail: 'Proposed prune of expired HLS segments (>48h)', ip_address: '127.0.0.1', severity: 'info', created_at: '2026-12-03T02:21:00Z' },
        { id: 1282, username: 'admin', action: 'peer_grant_updated', target_type: 'cluster', target_id: 'peer-nova', detail: 'Updated bidirectional grant scope for nova.example.com', ip_address: '198.51.100.14', severity: 'warning', created_at: '2026-12-03T01:51:00Z' },
        { id: 1281, username: 'system', action: 'quota_hard_limit_reached', target_type: 'quota', target_id: 'user:6', detail: 'Tenant devon reached hard storage limit', ip_address: '127.0.0.1', severity: 'critical', created_at: '2026-12-03T01:10:00Z' },
        { id: 1280, username: 'admin', action: 'service_restarted', target_type: 'service', target_id: 'af-transcode-worker', detail: 'Graceful systemd reload completed with verified dispatcher socket', ip_address: '198.51.100.14', severity: 'info', created_at: '2026-12-02T22:39:00Z' },
        { id: 1278, username: 'maya', action: 'user_login', target_type: 'auth', target_id: 'user:2', detail: 'Authenticated via OIDC PKCE + TOTP', ip_address: '203.0.113.88', severity: null, created_at: '2026-12-02T15:39:00Z' },
      ],
    },
  }));

  await page.route('**/api/v1/admin/actions/409', route => route.fulfill({
    json: { action: { id: 409, action: 'align_transcode_worker', status: 'executed', risk_level: 'medium', target: 'nova.example.com' } },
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

async function setupSeededInboxV2Audit(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean },
) {
  await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });

  const actions = [
    {
      id: 41,
      action: 'restart_service:aetherflow-api:systemd',
      classification: 'critical',
      source: 'FlowAI',
      reason: 'Recycle control-plane API after socket saturation',
      status: 'pending',
      created_at: '2026-12-03T06:10:00Z',
    },
    {
      id: 42,
      action: 'Apply egress bandwidth throttle',
      classification: 'warn',
      source: 'SecurityGateway',
      reason: 'Sustained outbound spike detected',
      status: 'pending',
      created_at: '2026-12-03T06:12:00Z',
      parameters: {
        interface: 'eth0',
        rate_mbps: 250,
        targets: ['198.51.100.82', '198.51.100.99'],
      },
      execution_log: 'tc qdisc replace dev eth0 root handle 1: htb default 30',
    },
    {
      id: 43,
      action: 'start:sonarr',
      classification: 'safe',
      source: 'af-heal',
      reason: 'Routine recovery check',
      status: 'pending',
      created_at: '2026-12-03T06:14:00Z',
    },
  ];

  await page.route('**/api/v1/admin/actions/pending?*', route => {
    const url = new URL(route.request().url());
    const status = url.searchParams.get('status') ?? 'pending';
    const matching = status === 'pending' || status === 'all' ? actions : [];
    const limit = Number(url.searchParams.get('limit') ?? 50);
    return route.fulfill({
      json: {
        count: matching.length,
        total: matching.length,
        actions: matching.slice(0, limit),
      },
    });
  });

  for (const item of actions) {
    await page.route(`**/api/v1/admin/actions/${item.id}`, route =>
      route.fulfill({ json: { action: item } }),
    );
  }

  await page.addInitScript(({ theme, touchMode }) => {
    window.localStorage.clear();
    window.sessionStorage.clear();
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }
  }, { theme: options.theme, touchMode: Boolean(options.touchMode) });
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
      if (tab === 'cluster') {
        for (const subtab of CLUSTER_SUBTABS) {
          await page.setViewportSize({ width: 884, height: 842 });
          const subtabBtn = page.getByRole('tab', { name: subtab, exact: true });
          await expect(subtabBtn).toBeVisible();
          await subtabBtn.click();
          for (const width of [884, 768, 390, 320]) {
            await page.setViewportSize({ width, height: 842 });
            const overflow = await main.evaluate(el => el.scrollWidth - el.clientWidth);
            expect.soft(overflow, `${tab}: ${subtab} at ${width}px`).toBeLessThanOrEqual(1);
          }
        }
      }
    }
  });

  test('centres all standard dashboard pages on wide viewports and keeps FlowAI full-bleed', async ({ page }) => {
    await page.setViewportSize({ width: 2560, height: 1440 });
    await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await installOutlineMocks(page, { variant: 'running' });
    await page.addInitScript(() => {
      localStorage.setItem('aetherflow-sidebar-pinned', 'true');
    });
    await page.goto('/');
    await expect(page.locator('aside.af-sidebar')).toHaveClass(/\baf-sidebar-expanded\b/);

    const cases: Array<readonly [string, string, number | null]> = [
      ['overview', '.af-page.af-overview', 1680],
      ['inbox', '.af-page.af-inbox', 1680],
      ['services', '.af-page.af-services', 1680],
      ['marketplace', '.af-page.af-marketplace', 1680],
      ['mcbrowser', '.af-page.af-mcb', 1680],
      ['fileshare', '.af-page.af-fs', 1680],
      ['streaming', '.af-page.af-streaming', 1680],
      ['mediaflow', '.af-page.af-mediaflow', 1680],
      ['ai', '.af-page.af-flowai', null],
      ['network', '.af-page.af-network', 1680],
      ['cluster', '.af-page.af-cluster', 1680],
      ['users', '.af-page.af-users', 1680],
      ['audit', '.af-page.af-audit', 1680],
      ['settings', '.af-page.af-settings', 1280],
      ['quotas', '.af-page.af-quotas', 1680],
    ];

    for (const [tab, selector, expectedWidth] of cases) {
      await test.step(tab, async () => {
        const nav = page.getByTestId(`nav-${tab}`);
        await nav.click();
        await expect(nav).toHaveAttribute('aria-current', 'page');
        const root = page.locator(selector);
        await expect(root).toBeVisible();

        const metrics = await page.evaluate((targetSelector) => {
          const el = document.querySelector(targetSelector);
          const host = document.querySelector('#dashboard-content');
          if (!el || !host) {
            throw new Error(`Missing layout node for ${targetSelector}`);
          }
          const rect = el.getBoundingClientRect();
          const hostRect = host.getBoundingClientRect();
          const cs = getComputedStyle(host);
          const padLeft = parseFloat(cs.paddingLeft);
          const padRight = parseFloat(cs.paddingRight);
          return {
            width: rect.width,
            hostWidth: hostRect.width,
            slackLeft: rect.left - (hostRect.left + padLeft),
            slackRight: hostRect.right - padRight - rect.right,
          };
        }, selector);

        if (expectedWidth === null) {
          expect(Math.abs(metrics.width - metrics.hostWidth), `${tab} fills host width`).toBeLessThanOrEqual(1);
          expect(Math.abs(metrics.slackLeft), `${tab} flush left`).toBeLessThanOrEqual(1);
          expect(Math.abs(metrics.slackRight), `${tab} flush right`).toBeLessThanOrEqual(1);
        } else {
          expect(Math.abs(metrics.width - expectedWidth), `${tab} capped at ${expectedWidth}px`).toBeLessThanOrEqual(1);
          expect(metrics.slackLeft, `${tab} centred, not flush left`).toBeGreaterThan(100);
          expect(Math.abs(metrics.slackLeft - metrics.slackRight), `${tab} balanced left/right slack`).toBeLessThanOrEqual(1);
        }
      });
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
          if (tab === 'cluster') {
            for (const subtab of CLUSTER_SUBTABS) {
              const subtabBtn = page.getByRole('tab', { name: subtab, exact: true });
              await expect(subtabBtn).toBeVisible();
              await subtabBtn.click();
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

    test(`Settings v2 populated state passes flat surface audit in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededSettingsAudit(page, { theme });
      await page.goto('/?tab=settings');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 2 })).toBeVisible();
      await page.waitForLoadState('networkidle');

      const audit = async (label: string) => {
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings: Array<Finding & { state: string; kind: string }> = [];
        for (const [kind, list] of Object.entries(result)) {
          stateFindings.push(...list.map(finding => ({ state: label, kind, ...finding })));
        }
        expect(stateFindings, `${theme} Settings v2 ${label}`).toEqual([]);
      };

      await audit('General');

      // Audit General dirty + inline validation state, then discard cleanly.
      const timezone = page.getByLabel('Timezone', { exact: true });
      await timezone.fill('Mars/Olympus');
      await expect(page.getByText('Not a recognised time zone.')).toBeVisible();
      // The error border fades in; audit the settled colour, not a transition frame.
      await timezone.evaluate(el => Promise.all(el.getAnimations().map(animation => animation.finished)));
      await audit('General (dirty/invalid)');
      await page.getByRole('button', { name: 'Discard changes', exact: true }).click();

      for (const subtab of SETTINGS_SUBTABS) {
        await test.step(subtab, async () => {
          await page.getByRole('tab', { name: subtab, exact: true }).click();
          await page.waitForLoadState('networkidle');
          await audit(subtab);

          if (subtab === 'Notifications') {
            const trigger = page.locator('.af-channel-row .af-menu-trigger').first();
            await expect(trigger).toBeVisible();
            await trigger.click();
            await expect(page.getByRole('button', { name: 'Delete channel', exact: true })).toBeVisible();
            await audit('Notifications (row menu open)');
            await page.keyboard.press('Escape');
          } else if (subtab === 'Single sign-on') {
            await page.getByRole('button', { name: 'Add app', exact: true }).click();
            const dialog = page.getByRole('dialog');
            await expect(dialog).toBeVisible();
            await audit('Single sign-on (Add app dialog open)');
            await page.keyboard.press('Escape');
            await expect(dialog).toBeHidden();
          }
        });
      }
    });

    test(`Settings v2 populated state stays flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 390, height: 844 });
      await setupSeededSettingsAudit(page, { theme, touchMode: true });
      await page.goto('/?tab=settings');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 2 })).toBeVisible();
      await page.waitForLoadState('networkidle');

      const auditSubtab = async (label: string) => {
        const overflow = await page.evaluate(() => {
          const main = document.querySelector('main[data-dashboard-main]');
          return {
            docOverflow: document.documentElement.scrollWidth - window.innerWidth,
            mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
          };
        });
        expect(overflow.docOverflow, `${theme} 390px ${label} doc overflow`).toBeLessThanOrEqual(1);
        expect(overflow.mainOverflow, `${theme} 390px ${label} main overflow`).toBeLessThanOrEqual(1);

        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const findings = Object.entries(result).flatMap(([kind, list]) =>
          list.map(finding => ({ state: `${theme}-touch-${label}`, kind, ...finding })),
        );
        expect(findings, `${theme} 390px ${label}`).toEqual([]);
      };

      await auditSubtab('General');
      for (const subtab of SETTINGS_SUBTABS) {
        await test.step(subtab, async () => {
          await page.getByRole('tab', { name: subtab, exact: true }).click();
          await page.waitForLoadState('networkidle');
          await auditSubtab(subtab);

          if (subtab === 'Notifications') {
            const trigger = page.locator('.af-channel-row .af-menu-trigger').first();
            await expect(trigger).toBeVisible();
            await trigger.click();
            await expect(page.getByRole('button', { name: 'Delete channel', exact: true })).toBeVisible();
            await auditSubtab('Notifications (row menu open)');
            await page.keyboard.press('Escape');
          } else if (subtab === 'Security & 2FA') {
            await page.getByRole('button', { name: 'Enroll authenticator', exact: true }).click();
            const dialog = page.getByRole('dialog', { name: 'Enroll TOTP authenticator' });
            await expect(dialog).toBeVisible();
            await auditSubtab('Security & 2FA (TOTP dialog open)');
            await page.keyboard.press('Escape');
            await expect(dialog).toBeHidden();
          }
        });
      }
    });

    test(`Settings v2 Updates status error stays flat in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
      await installOutlineMocks(page, { variant: 'running' });
      await installSettingsRichRoutes(page, {
        role: 'admin',
        updateState: 'available',
        updatesStatusTransportError: true,
      });
      await page.addInitScript(({ theme }) => {
        window.localStorage.clear();
        window.sessionStorage.clear();
        window.localStorage.setItem('aetherflow-theme', theme);
      }, { theme });
      await page.goto('/?tab=settings');
      await page.getByRole('tab', { name: 'Updates', exact: true }).click();
      await expect(page.locator('#main-content .af-set-hero-feedback').getByRole('alert')).toBeVisible();
      const result = await page.evaluate(auditPaintedSurfaces, {
        scope: '#main-content .af-tab-content',
        allowed: ALLOWED_BOXES,
      });
      const findings = Object.entries(result).flatMap(([kind, list]) =>
        list.map(finding => ({ state: `${theme}-updates-status-error`, kind, ...finding })),
      );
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
      await expect(page.locator('#flowai-model-popover .af-v2-picker-select-wrap .af-v2-select-chev')).toHaveCount(0);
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

    test(`Network and Cluster v2 enforce Softened A rules and zero overflow at 390, 1024, and 1600px in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
      await installOutlineMocks(page, { variant: 'running' });
      await page.addInitScript((themeMode) => {
        window.localStorage.setItem('aetherflow-theme', themeMode);
      }, theme);

      const main = page.locator('main[data-dashboard-main]');
      const findings: Array<Finding & { scope: string; kind: string }> = [];

      const checkV2AndOverflow = async (label: string) => {
        for (const width of [1600, 1024, 390]) {
          await page.setViewportSize({ width, height: 900 });
          const overflow = await page.evaluate(() => {
            const mainEl = document.querySelector('main[data-dashboard-main]');
            return {
              docOverflow: document.documentElement.scrollWidth - window.innerWidth,
              mainOverflow: mainEl ? mainEl.scrollWidth - mainEl.clientWidth : 0,
            };
          });
          expect.soft(overflow.docOverflow, `${theme} ${label} doc overflow at ${width}px`).toBeLessThanOrEqual(1);
          expect.soft(overflow.mainOverflow, `${theme} ${label} main overflow at ${width}px`).toBeLessThanOrEqual(1);
        }
        await page.setViewportSize({ width: 1600, height: 900 });
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
          lineExemptions: NC_TONE_LINE_EXEMPTIONS,
          allowDashboardLeftRules: false,
        });
        for (const [kind, list] of Object.entries(result)) {
          findings.push(...list.map(finding => ({ scope: `${theme}:${label}`, kind, ...finding })));
        }
      };

      await page.goto('/?tab=network');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(main.locator('.af-network[data-ui="v2"]')).toBeVisible();
      for (const subtab of NETWORK_SUBTABS) {
        await page.getByRole('tab', { name: subtab, exact: true }).click();
        await page.waitForLoadState('networkidle');
        await checkV2AndOverflow(`network:${subtab}`);
      }

      // The sub-tabs above paint no info or ok tone line under these mocks. The Services
      // "External access" shortcut focuses one application and renders an info callout,
      // so NC_TONE_LINE_EXEMPTIONS is exercised. The shortcut needs a service with a web port.
      await page.route('**/api/v1/auth/services', route => route.fulfill({ json: {
        sonarr: {
          id: 'sonarr', name: 'Sonarr', slug: 'sonarr', status: 'running',
          managed_by: 'systemd', default_port: 8989, active_port: 8989,
        },
      } }));
      await page.goto('/?tab=services');
      await clickAction(
        page
          .locator('article')
          .filter({ hasText: /sonarr/i })
          .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
      );
      await expect(main.locator('.af-network .af-v2-callout[data-tone="info"]')).toContainText(
        'Focused application: sonarr',
      );
      await page.waitForLoadState('networkidle');
      await checkV2AndOverflow('network:External access, focused application');

      await page.goto('/?tab=cluster');
      await expect(main.locator('.af-cluster[data-ui="v2"]')).toBeVisible();
      for (const subtab of CLUSTER_SUBTABS) {
        const tabBtn = page.getByRole('tab', { name: subtab, exact: true });
        await expect(tabBtn).toBeVisible();
        await tabBtn.click();
        await page.waitForLoadState('networkidle');
        await checkV2AndOverflow(`cluster:${subtab}`);
      }

      expect(findings).toEqual([]);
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

    test(`Streaming v2 populated state passes flat surface audit in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededStreamingAudit(page, { theme });
      await page.goto('/?tab=streaming');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
      await expect(page.getByTestId('live-session-card')).toHaveCount(3);
      await expect(page.getByText('Distribution & trends')).toBeVisible();

      const audit = async (label: string) => {
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings: Array<Finding & { state: string; kind: string }> = [];
        for (const [kind, list] of Object.entries(result)) {
          stateFindings.push(...list.map(finding => ({ state: label, kind, ...finding })));
        }
        expect(stateFindings, `${theme} Streaming v2 ${label}`).toEqual([]);
      };

      // 1. Live with sessions, library counts, scheduled tasks, and distributions.
      await audit('live-populated');

      // Expand Provider connections and audit its rows as well.
      const providersSummary = page.locator('summary').filter({ hasText: 'Provider connections' }).first();
      await providersSummary.click();
      const providersDetails = providersSummary.locator('..');
      await expect(providersDetails.getByRole('button', { name: 'Connection & identity', exact: true }).first()).toBeVisible();
      await audit('live-provider-connections');

      // 2. Session details drawer open.
      const signalCard = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' }).first();
      await signalCard.getByRole('button', { name: /Playback details/i }).click();
      const drawer = page.getByRole('dialog', { name: 'Playback session details' });
      await expect(drawer).toBeVisible();
      await audit('drawer-open');
      await drawer.getByRole('button', { name: 'Close dialog' }).click();
      await expect(drawer).toBeHidden();

      // 3. History subtab with populated table, charts, and cohort drilldowns.
      await page.getByRole('tab', { name: 'History', exact: true }).click();
      await expect(page.getByRole('grid', { name: 'Canonical playback history; worker-backed page search', exact: true })).toBeVisible();
      await expect(page.getByRole('region', { name: 'Cohort drilldowns' })).toBeVisible();
      await audit('history-populated');

      // 4. Administration subtab with sections opened.
      await page.getByRole('tab', { name: 'Administration', exact: true }).click();
      await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
      await page.evaluate(() => {
        const panel = document.querySelector('#streaming-tabpanel-administration');
        if (!panel) return;
        for (const details of panel.querySelectorAll('details')) {
          details.open = true;
        }
      });
      await expect(page.getByRole('button', { name: 'Save tracking policy', exact: true })).toBeVisible();
      await audit('administration-populated');
    });

    test(`Streaming v2 populated state stays flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await setupSeededStreamingAudit(page, { theme, touchMode: true });
      await page.goto('/?tab=streaming');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
      await expect(page.getByTestId('live-session-card')).toHaveCount(3);

      const checkOverflow = async (label: string) => {
        const overflow = await page.evaluate(() => {
          const main = document.querySelector('main[data-dashboard-main]');
          return {
            docOverflow: document.documentElement.scrollWidth - window.innerWidth,
            mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
          };
        });
        expect(overflow.docOverflow, `${theme} 390px ${label} doc overflow`).toBeLessThanOrEqual(1);
        expect(overflow.mainOverflow, `${theme} 390px ${label} main overflow`).toBeLessThanOrEqual(1);
      };

      const audit = async (label: string) => {
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings = Object.entries(result).flatMap(([kind, list]) =>
          list.map(finding => ({ state: `${theme}-touch-${label}`, kind, ...finding })),
        );
        expect(stateFindings).toEqual([]);
      };

      await checkOverflow('live');
      await audit('live');

      const signalCard = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' }).first();
      await signalCard.getByRole('button', { name: /Playback details/i }).click();
      const drawer = page.getByRole('dialog', { name: 'Playback session details' });
      await expect(drawer).toBeVisible();
      await audit('drawer');
      await drawer.getByRole('button', { name: 'Close dialog' }).click();
      await expect(drawer).toBeHidden();

      await page.getByRole('tab', { name: 'History', exact: true }).click();
      await expect(page.getByRole('grid', { name: 'Canonical playback history; worker-backed page search', exact: true })).toBeVisible();
      await checkOverflow('history');
      await audit('history');

      await page.getByRole('tab', { name: 'Administration', exact: true }).click();
      await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
      await checkOverflow('administration');
      await audit('administration');
    });

    test(`Admin v2 (Users, Quotas, Audit) populated states pass flat surface audit in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededAdminAudit(page, { theme });

      const audit = async (label: string) => {
        // Audit the settled paint: let running CSS transitions (e.g. the 140ms focus border-color
        // fade on a just-filled .af-v2-input) finish so a mid-transition colour isn't reported.
        await page.evaluate(() => Promise.all(document.getAnimations()
          .filter(a => a instanceof CSSTransition)
          .map(a => a.finished.catch(() => undefined))));
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings = Object.entries(result).flatMap(([kind, list]) =>
          list.map(finding => ({ state: `${theme}-${label}`, kind, ...finding })),
        );
        expect(stateFindings, `${theme} Admin v2 ${label}`).toEqual([]);
      };

      // Users + drawer
      await page.goto('/?tab=users');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('[data-ui="v2"].af-users')).toBeVisible();
      await expect(page.getByRole('grid', { name: 'User directory', exact: true })).toBeVisible();
      await audit('users-populated');
      await page.getByRole('button', { name: 'Details · sam', exact: true }).click();
      await expect(page.getByRole('dialog', { name: 'Manage user', exact: true })).toBeVisible();
      await audit('users-drawer-open');
      await page.keyboard.press('Escape');
      await expect(page.getByRole('dialog', { name: 'Manage user', exact: true })).toBeHidden();

      // Quotas + editor + More actions menu
      await page.goto('/?tab=quotas');
      await expect(page.locator('[data-ui="v2"].af-quotas')).toBeVisible();
      const rows = page.locator('[data-quota-row="true"]');
      await expect(rows).toHaveCount(6);
      await audit('quotas-populated');
      const jordanRow = rows.filter({ has: page.getByRole('heading', { name: 'jordan · #4', exact: true }) });
      await jordanRow.getByRole('button', { name: 'Edit limit', exact: true }).click();
      await jordanRow.getByLabel('Allocated disk space', { exact: true }).fill('2.5 TiB');
      await audit('quotas-editor-open');
      const samRow = rows.filter({ has: page.getByRole('heading', { name: 'sam · #3', exact: true }) });
      await samRow.getByRole('button', { name: 'More actions for sam', exact: true }).click();
      await expect(page.getByRole('menu', { name: 'More actions for sam', exact: true })).toBeVisible();
      await audit('quotas-menu-open');
      await page.keyboard.press('Escape');

      // Audit + More filters + drawer
      await page.goto('/?tab=audit');
      await expect(page.locator('[data-ui="v2"].af-audit')).toBeVisible();
      await expect(page.getByRole('region', { name: 'Audit summary' })).toBeVisible();
      await audit('audit-populated');
      await page.getByRole('button', { name: /More filters/i }).click();
      await expect(page.locator('#af-audit-more-filters')).toBeVisible();
      await page.locator('#af-audit-actor').fill('admin');
      await audit('audit-filters-open');
      await page.getByRole('grid').first().getByRole('row').filter({ hasText: '409' }).first().click();
      await expect(page.getByRole('dialog', { name: 'Audit event details' })).toBeVisible();
      await audit('audit-drawer-open');
      await page.keyboard.press('Escape');
    });

    test(`Admin v2 (Users, Quotas, Audit) populated states stay flat and overflow-free in ${theme} narrow Touch Mode`, async ({ page }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 390, height: 844 });
      await setupSeededAdminAudit(page, { theme, touchMode: true });

      const checkNoOverflow = async (label: string) => {
        const overflow = await page.evaluate(() => {
          const main = document.querySelector('main[data-dashboard-main]');
          return {
            docOverflow: document.documentElement.scrollWidth - window.innerWidth,
            mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
          };
        });
        expect(overflow.docOverflow, `${theme} 390px ${label} doc overflow`).toBeLessThanOrEqual(1);
        expect(overflow.mainOverflow, `${theme} 390px ${label} main overflow`).toBeLessThanOrEqual(1);
      };

      const audit = async (label: string) => {
        // Audit the settled paint: let running CSS transitions (e.g. the 140ms focus border-color
        // fade on a just-filled .af-v2-input) finish so a mid-transition colour isn't reported.
        await page.evaluate(() => Promise.all(document.getAnimations()
          .filter(a => a instanceof CSSTransition)
          .map(a => a.finished.catch(() => undefined))));
        const result = await page.evaluate(auditPaintedSurfaces, {
          scope: '#main-content .af-tab-content',
          allowed: ALLOWED_BOXES,
        });
        const stateFindings = Object.entries(result).flatMap(([kind, list]) =>
          list.map(finding => ({ state: `${theme}-touch-${label}`, kind, ...finding })),
        );
        expect(stateFindings, `${theme} touch Admin v2 ${label}`).toEqual([]);
      };

      await page.goto('/?tab=users');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.locator('[data-ui="v2"].af-users')).toBeVisible();
      await checkNoOverflow('users');
      // B1.2 / B5.2: Touch Mode Users rows with email sub-lines stay 44px tall and keep email inside the detail button.
      const touchUsersGrid = page.getByRole('grid', { name: 'User directory', exact: true });
      const touchUserRows = touchUsersGrid.locator('tbody tr:not([data-grid-spacer="true"])');
      await expect(touchUserRows).toHaveCount(6);
      for (let i = 0; i < 6; i += 1) {
        const box = await touchUserRows.nth(i).boundingBox();
        expect(box, `${theme} touch users row ${i} box`).not.toBeNull();
        expect(Math.abs(box!.height - 44), `${theme} touch users row ${i} height`).toBeLessThanOrEqual(0.5);
      }
      const samTouchBtn = touchUsersGrid.getByRole('button', { name: 'Details · sam', exact: true });
      await expect(samTouchBtn.locator('.af-grid-sub')).toHaveText('sam@example.com');
      await audit('users-populated');
      await samTouchBtn.click();
      await expect(page.getByRole('dialog', { name: 'Manage user', exact: true })).toBeVisible();
      await audit('users-drawer');
      await page.keyboard.press('Escape');

      await page.goto('/?tab=quotas');
      await expect(page.locator('[data-ui="v2"].af-quotas')).toBeVisible();
      const rows = page.locator('[data-quota-row="true"]');
      await expect(rows).toHaveCount(6);
      await checkNoOverflow('quotas');
      await audit('quotas-populated');
      const jordanRow = rows.filter({ has: page.getByRole('heading', { name: 'jordan · #4', exact: true }) });
      await jordanRow.getByRole('button', { name: 'Edit limit', exact: true }).click();
      await checkNoOverflow('quotas-editor');
      await audit('quotas-editor');
      const samRow = rows.filter({ has: page.getByRole('heading', { name: 'sam · #3', exact: true }) });
      await samRow.getByRole('button', { name: 'More actions for sam', exact: true }).click();
      await expect(page.getByRole('menu', { name: 'More actions for sam', exact: true })).toBeVisible();
      await audit('quotas-menu');
      await page.keyboard.press('Escape');

      await page.goto('/?tab=audit');
      await expect(page.locator('[data-ui="v2"].af-audit')).toBeVisible();
      await checkNoOverflow('audit');
      await audit('audit-populated');
      await page.getByRole('button', { name: /More filters/i }).click();
      await expect(page.locator('#af-audit-more-filters')).toBeVisible();
      await checkNoOverflow('audit-filters');
      await audit('audit-filters');
      await page.getByRole('grid').first().getByRole('row').filter({ hasText: '409' }).first().click();
      await expect(page.getByRole('dialog', { name: 'Audit event details' })).toBeVisible();
      await audit('audit-drawer');
      await page.keyboard.press('Escape');
    });

    test(`Approval Inbox v2 populated, empty, and modal states pass flat surface audit in ${theme} mode`, async ({ page }) => {
      test.setTimeout(60_000);
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededInboxV2Audit(page, { theme });

      await page.goto('/?tab=inbox');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('[data-ui="v2"].af-inbox')).toBeVisible();
      await expect(page.getByRole('region', { name: 'Approval queue summary', exact: true })).toBeVisible();
      await expectCleanV2Surface(page, `${theme}-inbox-populated`);

      await page.locator('section.af-row', { hasText: 'Apply egress bandwidth throttle' })
        .getByRole('button', { name: 'Inspect action', exact: true })
        .click();
      const detailDialog = page.getByRole('dialog', { name: 'Action details', exact: true });
      await expect(detailDialog).toBeVisible();
      await detailDialog.locator('summary.af-disclosure').click();
      await expectCleanV2Surface(page, `${theme}-inbox-modal-parameters`);
      await detailDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
      await expect(detailDialog).toBeHidden();

      await page.locator('section.af-row', { hasText: 'Restart AetherFlow API' })
        .getByRole('button', { name: 'Inspect action', exact: true })
        .click();
      await expect(detailDialog).toBeVisible();
      await expect(detailDialog.getByRole('alert')).toContainText('Core Control-Plane Impact');
      await expectCleanV2Surface(page, `${theme}-inbox-modal-core-impact`);
      await detailDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
      await expect(detailDialog).toBeHidden();

      await page.getByRole('tab', { name: 'Approved / executed', exact: true }).click();
      await expect(page.getByRole('heading', { name: 'No actions in this view', exact: true })).toBeVisible();
      await expectCleanV2Surface(page, `${theme}-inbox-empty`);
    });

    test(`Approval Inbox v2 stays flat, overflow-free, and touch-sized in ${theme} narrow Touch Mode`, async ({ page }) => {
      test.setTimeout(60_000);
      await page.setViewportSize({ width: 390, height: 844 });
      await setupSeededInboxV2Audit(page, { theme, touchMode: true });

      await page.goto('/?tab=inbox');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      await expect(page.locator('[data-ui="v2"].af-inbox')).toBeVisible();
      await expect(page.getByRole('region', { name: 'Approval queue summary', exact: true })).toBeVisible();
      await expectNoNarrowOverflow(page, `${theme}-inbox-touch`);
      await expectV2TouchTargets(page, `${theme}-inbox-touch`, { minCount: 6 });
      await expectCleanV2Surface(page, `${theme}-inbox-touch`);

      await page.locator('section.af-row', { hasText: 'Apply egress bandwidth throttle' })
        .getByRole('button', { name: 'Inspect action', exact: true })
        .click();
      const detailDialog = page.getByRole('dialog', { name: 'Action details', exact: true });
      await expect(detailDialog).toBeVisible();
      await expectNoNarrowOverflow(page, `${theme}-inbox-touch-modal`);
      await expectV2TouchTargets(page, `${theme}-inbox-touch-modal`, {
        scope: '#main-content .af-tab-content dialog[open]',
        minCount: 3,
      });
      await expectCleanV2Surface(page, `${theme}-inbox-touch-modal`);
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
  // Every reassigned port stacks its "def" tag consistently underneath the port number
  // at every desktop width and inside every fact grid (3 or 4 columns), and any available
  // update's release link stays inside its Version cell without colliding with another cell.
  test('Services v2 stacks the reassigned port tag consistently and keeps the release link inside its Version cell', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedServicesV2Audit(page, { theme: 'dark', withNoMetricsService: true, withUptimeKuma: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=services');
    await expect(page.locator('article.af-service-tile')).toHaveCount(8, { timeout: 15_000 });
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
            const stackedUnder = t.top >= v.bottom - 1 && Math.abs(t.left - v.left) <= 1
              && t.right <= c.right + 0.5 && t.bottom <= c.bottom + 0.5;
            if (!stackedUnder) {
              failures.push(`${name}: "def" tag (${t.left.toFixed(1)},${t.top.toFixed(1)},${t.right.toFixed(1)},${t.bottom.toFixed(1)}) not stacked cleanly under port value (${v.left.toFixed(1)},${v.bottom.toFixed(1)}) inside cell (${c.left.toFixed(1)},${c.right.toFixed(1)},${c.bottom.toFixed(1)})`);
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
      expect(audit.pairs, `port pairs checked at ${width}px`).toBeGreaterThanOrEqual(3);
      expect(audit.links, `release links checked at ${width}px`).toBeGreaterThanOrEqual(3);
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

  // A member sees cards without an action. Every card keeps the footer band and divider
  // aligned across its row, showing a muted read-only "Administrator required" line instead of controls.
  test('Marketplace v2 member cards without an action render a read-only footer aligned with neighbors', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', member: true });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await expect(page.locator('article[aria-label="File Browser application"]')).toBeVisible({ timeout: 15_000 });
    const audit = await page.evaluate(() => {
      const failures: string[] = [];
      let readonlyCount = 0;
      let withActions = 0;
      const cards = Array.from(document.querySelectorAll<HTMLElement>('[data-ui="v2"] article.af-mkt-card'));
      for (const card of cards) {
        const name = card.querySelector('h3')?.textContent?.trim() ?? '?';
        const desc = card.querySelector<HTMLElement>('.af-mkt-desc');
        const state = card.querySelector<HTMLElement>('.af-mkt-state');
        if (!desc || !state) {
          failures.push(`${name}: description or state row missing`);
          continue;
        }
        const descBox = desc.getBoundingClientRect();
        const stateBox = state.getBoundingClientRect();
        if (stateBox.top - descBox.bottom > 16) {
          failures.push(`${name}: state row sits ${(stateBox.top - descBox.bottom).toFixed(1)}px below the description (pushed to the card foot)`);
        }
        const foot = card.querySelector<HTMLElement>('.af-mkt-card-foot');
        if (!foot) {
          failures.push(`${name}: missing .af-mkt-card-foot`);
          continue;
        }
        if (card.querySelector('button, a[href]')) {
          withActions += 1;
          if (foot.classList.contains('af-mkt-card-foot--readonly')) {
            failures.push(`${name}: actioned card carries --readonly footer class`);
          }
          continue;
        }
        readonlyCount += 1;
        if (!foot.classList.contains('af-mkt-card-foot--readonly')) {
          failures.push(`${name}: read-only member card lacks .af-mkt-card-foot--readonly`);
        }
        if (foot.querySelector('button, a[href]')) {
          failures.push(`${name}: read-only footer unexpectedly contains interactive button or link`);
        }
        const note = foot.querySelector<HTMLElement>('.af-mkt-foot-note');
        if (!note || note.textContent?.trim() !== 'Administrator required' || !note.querySelector('svg.af-icon')) {
          failures.push(`${name}: expected .af-mkt-foot-note with lock svg and "Administrator required" (got "${note?.textContent?.trim() ?? 'none'}")`);
        }
      }
      // Grid stretch keeps cards and their footer dividers aligned across every row.
      const rows = new Map<number, HTMLElement[]>();
      for (const card of cards) {
        const top = Math.round(card.getBoundingClientRect().top);
        rows.set(top, [...(rows.get(top) ?? []), card]);
      }
      for (const [top, row] of rows) {
        const heights = row.map(c => c.getBoundingClientRect().height);
        if (Math.max(...heights) - Math.min(...heights) > 1) {
          failures.push(`row at ${top}: card heights ${heights.map(h => h.toFixed(1)).join(', ')}`);
        }
        const footTops = row.map(c => c.querySelector('.af-mkt-card-foot')?.getBoundingClientRect().top).filter((t): t is number => t !== undefined);
        const footBottoms = row.map(c => c.querySelector('.af-mkt-card-foot')?.getBoundingClientRect().bottom).filter((b): b is number => b !== undefined);
        if (footTops.length !== row.length) {
          failures.push(`row at ${top}: only ${footTops.length}/${row.length} cards rendered a footer`);
        } else {
          if (Math.max(...footTops) - Math.min(...footTops) > 1) {
            failures.push(`row at ${top}: footer tops ${footTops.map(t => t.toFixed(1)).join(', ')}`);
          }
          if (Math.max(...footBottoms) - Math.min(...footBottoms) > 1) {
            failures.push(`row at ${top}: footer bottoms ${footBottoms.map(b => b.toFixed(1)).join(', ')}`);
          }
        }
      }
      return { readonlyCount, withActions, failures };
    });
    expect(audit.readonlyCount, 'read-only member cards without an action').toBeGreaterThan(0);
    expect(audit.failures, 'member cards footer alignment').toEqual([]);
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

  // Short scope chips wrap in a flex row with 6px gap, while long routes stay on a single line
  // with ellipsis truncation and full text preserved in `title`.
  test('Marketplace v2 wraps short plugin scopes on one row and ellipsizes long paths on a single line', async ({ page }) => {
    test.setTimeout(90_000);
    await setupPopulatedMarketplaceV2Audit(page, {
      theme: 'dark',
      pluginScopesOverride: [
        { method: 'GET', route: '/health' },
        { method: 'POST', route: '/hooks' },
        LONG_PLUGIN_SCOPE,
      ],
    });
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=marketplace');
    await page.getByRole('tab', { name: 'Installed plugins', exact: true }).click();
    const card = page.getByTestId('plugin-card-media-notifier');
    await expect(card).toBeVisible({ timeout: 15_000 });
    let ellipsizedAtNarrow = false;
    for (const width of [1920, 1280, 1024, 390]) {
      await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
      await expect.poll(() => page.evaluate(() => window.innerWidth)).toBe(width);
      const scopes = card.locator('.af-mkt-scope');
      await expect(scopes).toHaveCount(3);
      const audit = await card.evaluate((cardEl) => {
        const cardRect = cardEl.getBoundingClientRect();
        const items = Array.from(cardEl.querySelectorAll<HTMLElement>('.af-mkt-scope')).map((el) => {
          const cs = getComputedStyle(el);
          const rect = el.getBoundingClientRect();
          const painted = [el, ...Array.from(el.querySelectorAll<HTMLElement>('*'))].filter((node) => {
            const bg = getComputedStyle(node).backgroundColor;
            return bg !== 'transparent' && !/rgba\([^)]*,\s*0\)$/.test(bg);
          });
          return {
            text: (el.textContent ?? '').replace(/\s+/g, ' ').trim(),
            title: el.getAttribute('title') ?? '',
            whiteSpace: cs.whiteSpace,
            textOverflow: cs.textOverflow,
            scrollWidth: el.scrollWidth,
            clientWidth: el.clientWidth,
            top: rect.top,
            left: rect.left,
            right: rect.right,
            height: rect.height,
            paintedRects: painted.map(node => node.getClientRects().length),
          };
        });
        return {
          cardScrollWidth: cardEl.scrollWidth,
          cardClientWidth: cardEl.clientWidth,
          cardRight: cardRect.right,
          items,
        };
      });
      const label = `${width}px`;
      expect(audit.cardScrollWidth, `${label}: no card horizontal overflow`).toBeLessThanOrEqual(audit.cardClientWidth + 1);
      for (const item of audit.items) {
        expect(item.whiteSpace, `${label}: single-line nowrap`).toBe('nowrap');
        expect(item.textOverflow, `${label}: ellipsis overflow`).toBe('ellipsis');
        expect(item.height, `${label}: single line box height`).toBeLessThanOrEqual(28);
        expect(item.paintedRects, `${label}: one painted box`).toEqual([1]);
        expect(item.right, `${label}: scope stays inside card`).toBeLessThanOrEqual(audit.cardRight + 1);
        expect(item.title, `${label}: title attribute preserves full scope`).toBe(item.text);
      }
      if (width >= 1280) {
        const [first, second] = audit.items;
        expect(Math.abs(first.top - second.top), `${label}: two short scopes share one row`).toBeLessThanOrEqual(2);
        expect(second.left - first.right, `${label}: 6px row gap between short scopes`).toBeGreaterThanOrEqual(5);
      }
      const longScope = audit.items.find(i => i.text === `${LONG_PLUGIN_SCOPE.method} ${LONG_PLUGIN_SCOPE.route}`);
      expect(longScope, `${label}: long scope present`).toBeTruthy();
      if (width === 390 && longScope && longScope.scrollWidth > longScope.clientWidth) {
        ellipsizedAtNarrow = true;
      }
    }
    expect(ellipsizedAtNarrow, 'long scope route ellipsizes at 390px without overflowing the card').toBe(true);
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

  // At 1024px, Marketplace lets the search input shrink before wrapping the catalog summary.
  test('Marketplace v2 keeps the toolbar summary on one row at 1024px', async ({ page }) => {
    test.setTimeout(90_000);
    const extraApps = Array.from({ length: 73 }, (_, i) => ({
      id: `extra-app-${i + 1}`,
      name: `Sample App ${i + 1}`,
      desc: 'Synthetic catalog item.',
      hits: 100,
      category: 'Utilities',
      status: 'available',
      progress: 0,
      update_available: false,
      inventory_known: true,
      inventory_authenticated: true,
    }));
    await setupPopulatedMarketplaceV2Audit(page, { theme: 'dark', extraApps });
    await page.setViewportSize({ width: 1024, height: 900 });
    await page.goto('/?tab=marketplace');
    const summary = page.locator('section.af-marketplace[data-ui="v2"] .af-mkt-summary');
    await expect(summary).toContainText('79 matching · 79 applications in your catalog', { timeout: 15_000 });
    const metrics = await page.evaluate(() => {
      const searchWrap = document.querySelector<HTMLElement>('.af-mkt-toolbar > :has(> .obs-search-input)');
      const sum = document.querySelector<HTMLElement>('.af-mkt-toolbar .af-mkt-summary');
      const s = searchWrap?.getBoundingClientRect();
      const r = sum?.getBoundingClientRect();
      return {
        scrollWidth: document.documentElement.scrollWidth,
        innerWidth: window.innerWidth,
        searchWidth: s?.width ?? 0,
        searchCenterY: s ? s.top + s.height / 2 : 0,
        summaryCenterY: r ? r.top + r.height / 2 : 0,
      };
    });
    expect(metrics.scrollWidth, 'no horizontal overflow at 1024px').toBeLessThanOrEqual(metrics.innerWidth);
    expect(metrics.searchWidth, 'search input shrinks below 320px within 180..320px').toBeGreaterThanOrEqual(179);
    expect(metrics.searchWidth, 'search input capped at 320px').toBeLessThanOrEqual(320.5);
    expect(Math.abs(metrics.summaryCenterY - metrics.searchCenterY), 'summary stays inline on search row at 1024px').toBeLessThanOrEqual(6);
  });

  // Services' shared ConfirmDialog and Marketplace's custom confirm share identical body typography
  // and spacing above the footer divider in both dark and light themes.
  for (const theme of ['dark', 'light'] as const) {
    test(`Services and Marketplace confirm dialogs match body colour, line pitch and footer spacing in ${theme} mode`, async ({ page, context }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1280, height: 900 });
      await setupPopulatedServicesV2Audit(page, { theme });
      await page.goto('/?tab=services');
      const sonarr = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
      });
      await expect(sonarr).toBeVisible({ timeout: 20_000 });
      await sonarr.locator('.af-menu-trigger').click();
      await page.locator('.af-menu:popover-open').first().getByRole('button', { name: 'Stop', exact: true }).click();
      const svcDialog = page.getByRole('dialog', { name: 'Stop Sonarr?' });
      await expect(svcDialog).toBeVisible({ timeout: 20_000 });
      const svcMetrics = await svcDialog.evaluate((dlg) => {
        const body = dlg.querySelector<HTMLElement>(':scope > p.text-slate-300');
        const foot = dlg.querySelector<HTMLElement>(':scope > .af-actions-end');
        if (!body || !foot) return null;
        const bs = getComputedStyle(body);
        return {
          color: bs.color,
          fontSize: bs.fontSize,
          lineHeight: bs.lineHeight,
          gap: foot.getBoundingClientRect().top - body.getBoundingClientRect().bottom,
        };
      });
      expect(svcMetrics).not.toBeNull();
      await svcDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(svcDialog).toBeHidden();

      const mktPage = await context.newPage();
      try {
        await mktPage.setViewportSize({ width: 1280, height: 900 });
        await setupPopulatedMarketplaceV2Audit(mktPage, { theme });
        await mktPage.goto('/?tab=marketplace');
        const fbCard = mktPage.locator('article[aria-label="File Browser application"]');
        await expect(fbCard).toBeVisible({ timeout: 20_000 });
        await fbCard.getByRole('button', { name: 'Install', exact: true }).click();
        const mktDialog = mktPage.locator('dialog[open]').first();
        await expect(mktDialog).toBeVisible({ timeout: 20_000 });
        const mktMetrics = await mktDialog.evaluate((dlg) => {
          const body = dlg.querySelector<HTMLElement>('.af-mkt-confirm-msg');
          const foot = dlg.querySelector<HTMLElement>('.af-v2-modal-foot');
          if (!body || !foot) return null;
          const bs = getComputedStyle(body);
          return {
            color: bs.color,
            fontSize: bs.fontSize,
            lineHeight: bs.lineHeight,
            gap: foot.getBoundingClientRect().top - body.getBoundingClientRect().bottom,
          };
        });
        expect(mktMetrics).not.toBeNull();
        expect(svcMetrics!.color, `${theme}: matching body color`).toBe(mktMetrics!.color);
        expect(svcMetrics!.fontSize, `${theme}: Services body font-size`).toBe('13.5px');
        expect(mktMetrics!.fontSize, `${theme}: Marketplace body font-size`).toBe('13.5px');
        expect(
          Math.abs(Number.parseFloat(svcMetrics!.lineHeight) - Number.parseFloat(mktMetrics!.lineHeight)),
          `${theme}: matching line-height`,
        ).toBeLessThanOrEqual(0.5);
        expect(Math.abs(svcMetrics!.gap - mktMetrics!.gap), `${theme}: matching body-to-footer gap`).toBeLessThanOrEqual(1);
        expect(svcMetrics!.gap, `${theme}: ~24px clearance above divider`).toBeGreaterThanOrEqual(22.5);
        expect(svcMetrics!.gap, `${theme}: ~24px clearance above divider`).toBeLessThanOrEqual(25.5);
      } finally {
        await mktPage.close();
      }
    });
  }

  // "Update check failed" uses amber warning text under a healthy green chip, whereas a failed
  // lifecycle job stays rose.
  for (const theme of ['dark', 'light'] as const) {
    test(`Services and Marketplace use amber for update check errors and rose for failed jobs in ${theme} mode`, async ({ page, context }) => {
      test.setTimeout(90_000);
      await page.setViewportSize({ width: 1280, height: 900 });
      await setupPopulatedServicesV2Audit(page, { theme, withUpdateError: true });
      await page.goto('/?tab=services');
      const svcEmby = page.locator('article.af-service-tile').filter({
        has: page.getByRole('heading', { name: 'Emby', exact: true }),
      });
      await expect(svcEmby).toBeVisible({ timeout: 20_000 });
      const svcNote = svcEmby.locator('.af-svc-note-warn');
      await expect(svcNote).toContainText('Update check failed: GitHub API rate limit exceeded');
      await expect(svcEmby.locator('.af-svc-note-bad')).toHaveCount(0);
      const svcColors = await svcNote.evaluate((el) => {
        const probe = document.createElement('span');
        probe.style.setProperty('color', 'var(--af-v2-warn-fg)');
        el.after(probe);
        const warnFg = getComputedStyle(probe).color;
        probe.remove();
        return { actual: getComputedStyle(el).color, warnFg };
      });
      expect(svcColors.actual, `${theme} Services update error uses --af-v2-warn-fg`).toBe(svcColors.warnFg);

      const mktPage = await context.newPage();
      try {
        await mktPage.setViewportSize({ width: 1280, height: 900 });
        await setupPopulatedMarketplaceV2Audit(mktPage, { theme, withUpdateError: true });
        await mktPage.goto('/?tab=marketplace');
        const mktEmby = mktPage.locator('article[aria-label="Emby application"]');
        const mktLidarr = mktPage.locator('article[aria-label="Lidarr application"]');
        await expect(mktEmby).toBeVisible({ timeout: 20_000 });
        const embyWarn = mktEmby.locator('.af-mkt-note-warn');
        const lidarrBad = mktLidarr.locator('.af-mkt-note-bad');
        await expect(embyWarn).toContainText('Update check failed: GitHub API rate limit exceeded');
        await expect(lidarrBad).toContainText('Last install: failed');
        const mktColors = await mktPage.evaluate(() => {
          const emby = document.querySelector<HTMLElement>('article[aria-label="Emby application"] .af-mkt-note-warn')!;
          const lidarr = document.querySelector<HTMLElement>('article[aria-label="Lidarr application"] .af-mkt-note-bad')!;
          const warnProbe = document.createElement('span');
          warnProbe.style.setProperty('color', 'var(--af-v2-warn-fg)');
          emby.after(warnProbe);
          const warnFg = getComputedStyle(warnProbe).color;
          warnProbe.remove();
          const badProbe = document.createElement('span');
          badProbe.style.setProperty('color', 'var(--af-v2-bad-fg)');
          lidarr.after(badProbe);
          const badFg = getComputedStyle(badProbe).color;
          badProbe.remove();
          return {
            embyColor: getComputedStyle(emby).color,
            lidarrColor: getComputedStyle(lidarr).color,
            warnFg,
            badFg,
          };
        });
        expect(mktColors.embyColor, `${theme} Marketplace update error uses amber`).toBe(mktColors.warnFg);
        expect(mktColors.lidarrColor, `${theme} Marketplace failed job stays rose`).toBe(mktColors.badFg);
        expect(mktColors.warnFg).not.toBe(mktColors.badFg);
      } finally {
        await mktPage.close();
      }
    });
  }

  // A failed service logo stays on its fallback tile without DOM flicker while unavailable on
  // subsequent refreshes, and recovers automatically once an inventory refresh succeeds with the asset live.
  test('Services v2 retries failed logos silently off-DOM on inventory refresh without flicker', async ({ page }) => {
    test.setTimeout(90_000);
    await page.setViewportSize({ width: 1280, height: 900 });
    await setupPopulatedServicesV2Audit(page, { theme: 'dark' });
    let sonarrLogoStatus: 503 | 200 = 503;
    const png1x1 = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
      'base64',
    );
    await page.route(/\/img\/sonarr\.png(?:\?.*)?$/, route => {
      if (sonarrLogoStatus === 503) {
        return route.fulfill({ status: 503, body: 'Service Unavailable' });
      }
      return route.fulfill({ status: 200, contentType: 'image/png', body: png1x1 });
    });

    await page.goto('/?tab=services');
    const sonarrCard = page.locator('article.af-service-tile').filter({
      has: page.getByRole('heading', { name: 'Sonarr', exact: true }),
    });
    await expect(sonarrCard).toBeVisible({ timeout: 20_000 });
    await expect(sonarrCard.locator('.af-v2-logo-fallback')).toBeVisible({ timeout: 10_000 });
    await expect(sonarrCard.locator('img.af-svc-logo')).toHaveCount(0);

    await sonarrCard.evaluate((card) => {
      const w = window as unknown as { __sonarrImgAdded?: number; __sonarrObserver?: MutationObserver };
      w.__sonarrImgAdded = 0;
      const obs = new MutationObserver((records) => {
        for (const rec of records) {
          for (const node of Array.from(rec.addedNodes)) {
            if (node instanceof HTMLElement && (node.matches('img') || node.querySelector('img'))) {
              w.__sonarrImgAdded = (w.__sonarrImgAdded ?? 0) + 1;
            }
          }
        }
      });
      obs.observe(card, { childList: true, subtree: true });
      w.__sonarrObserver = obs;
    });

    const failedRefresh = page.waitForResponse(res => res.url().includes('/api/v1/auth/services') && res.status() === 200);
    await page.getByRole('button', { name: 'Refresh services', exact: true }).click();
    await failedRefresh;
    await page.waitForTimeout(300);
    const mutationsDuring503 = await page.evaluate(() => (window as unknown as { __sonarrImgAdded: number }).__sonarrImgAdded);
    expect(mutationsDuring503, 'no live <img> mounts when silent off-DOM retry hits 503').toBe(0);
    await expect(sonarrCard.locator('.af-v2-logo-fallback')).toBeVisible();

    sonarrLogoStatus = 200;
    const recoveredRefresh = page.waitForResponse(res => res.url().includes('/api/v1/auth/services') && res.status() === 200);
    await page.getByRole('button', { name: 'Refresh services', exact: true }).click();
    await recoveredRefresh;
    const recoveredImg = sonarrCard.locator('img.af-v2-logo.af-svc-logo');
    await expect(recoveredImg).toBeVisible({ timeout: 10_000 });
    await expect.poll(() => recoveredImg.evaluate(img => (img as HTMLImageElement).complete && (img as HTMLImageElement).naturalWidth > 0)).toBe(true);
    await expect(sonarrCard.locator('.af-v2-logo-fallback')).toHaveCount(0);
    await page.evaluate(() => (window as unknown as { __sonarrObserver?: MutationObserver }).__sonarrObserver?.disconnect());
  });

  // Standalone dialog hosts keep their intended token scopes when opened from Audit and Network,
  // across desktop and Touch Mode phones in dark and light themes.
  for (const theme of ['dark', 'light'] as const) {
    for (const vp of [
      { label: 'desktop', width: 1280, height: 900, touchMode: false },
      { label: 'phone-touch', width: 390, height: 844, touchMode: true },
    ] as const) {
      test(`Dialog host pages (Audit Service logs and Network Outline Manager access) pass in ${theme} ${vp.label}`, async ({ page, context }) => {
        test.setTimeout(90_000);
        await page.setViewportSize({ width: vp.width, height: vp.height });
        await setupPopulatedServicesV2Audit(page, { theme, touchMode: vp.touchMode });
        await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({
          json: {
            total: 1,
            entries: [
              {
                id: 101,
                username: 'alex',
                action: 'service_restart',
                target_type: 'service',
                target_id: 'sonarr',
                details: 'Restarted sonarr.service after update',
                ip_address: '192.0.2.10',
                created_at: '2026-12-03T11:05:00Z',
              },
            ],
          },
        }));
        await page.goto('/?tab=audit');
        await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
        await page.getByRole('grid').getByRole('row').filter({ hasText: 'sonarr' }).getByRole('button').first().click();
        await page.getByRole('button', { name: 'Open service logs', exact: true }).click();
        const logsDialog = page.getByRole('dialog', { name: 'Service logs' });
        await expect(logsDialog).toBeVisible({ timeout: 20_000 });
        await expect(logsDialog.getByText(/Database locked during RSS refresh/)).toBeVisible({ timeout: 20_000 });
        const logsHost = await logsDialog.evaluate(dlg => Boolean(dlg.closest('.af-svc-logs-host[data-ui="v2"]')) && !dlg.closest('.af-audit'));
        expect(logsHost, `${theme} ${vp.label}: Service logs renders inside standalone .af-svc-logs-host[data-ui="v2"]`).toBe(true);
        const logsOverflow = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
        expect(logsOverflow, `${theme} ${vp.label}: Audit Service logs no horizontal overflow`).toBe(true);
        const logsSurface = await page.evaluate(auditPaintedSurfaces, {
          scope: '.af-svc-logs-host',
          allowed: ALLOWED_BOXES,
        });
        expect(logsSurface.v2Radii).toEqual([]);
        expect(logsSurface.v2Shadows).toEqual([]);
        expect(logsSurface.v2Effects).toEqual([]);
        expect(logsSurface.v2Gradients).toEqual([]);
        if (vp.touchMode) {
          await expectV2TouchTargets(page, `${theme} Audit Service logs`, { scope: '.af-svc-logs-host', minCount: 2 });
        }
        await logsDialog.getByRole('button', { name: 'Close dialog', exact: true }).first().click();
        await expect(logsDialog).toBeHidden();

        const netPage = await context.newPage();
        try {
          await netPage.setViewportSize({ width: vp.width, height: vp.height });
          await installAetherFlowMocks(netPage, { authenticated: true, setupRequired: false });
          await installOutlineMocks(netPage, { variant: 'running' });
          await netPage.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, route =>
            route.fulfill({ json: { platform: 'linux', runner_available: true } }),
          );
          await netPage.addInitScript(({ t, touch }) => {
            window.localStorage.setItem('aetherflow-theme', t);
            if (touch) {
              window.localStorage.setItem('aetherflow-touch-mode', 'on');
            }
          }, { t: theme, touch: vp.touchMode });
          await netPage.goto('/?tab=network');
          await netPage.getByRole('tab', { name: 'Outline', exact: true }).click();
          await netPage.getByRole('button', { name: 'Outline Manager access', exact: true }).click();
          const outlineDialog = netPage.getByRole('dialog', { name: 'Outline Manager access' });
          await expect(outlineDialog).toBeVisible({ timeout: 20_000 });
          await outlineDialog.getByRole('button', { name: 'Show config', exact: true }).click();
          await expect(outlineDialog.locator('#outline-manager-config')).toBeVisible({ timeout: 20_000 });
          const outlineCheck = await outlineDialog.evaluate((dlg) => {
            const head = dlg.querySelector<HTMLElement>('.af-modal-head');
            return {
              insideNetwork: Boolean(dlg.closest('section.af-network[data-ui="v2"]')),
              modalPad: getComputedStyle(dlg).getPropertyValue('--af-modal-pad').trim(),
              headBorderBottom: head ? getComputedStyle(head).borderBottomWidth : '',
              noOverflow: document.documentElement.scrollWidth <= window.innerWidth,
            };
          });
          expect(outlineCheck.insideNetwork, `${theme} ${vp.label}: Outline dialog inside Network v2 root`).toBe(true);
          expect(outlineCheck.noOverflow, `${theme} ${vp.label}: Network Outline dialog no horizontal overflow`).toBe(true);
          expect(outlineCheck.modalPad, `${theme} ${vp.label}: Svc/Mkt B1 (20px) does not leak onto Network Outline dialog`).toBe(vp.width <= 640 ? '16px' : '');
          expect(outlineCheck.headBorderBottom, `${theme} ${vp.label}: Network NC-B1 header border preserved`).toBe('1px');
          const outlineSurface = await netPage.evaluate(auditPaintedSurfaces, {
            scope: 'section.af-network[data-ui="v2"] dialog.af-modal[open]',
            allowed: ALLOWED_BOXES,
            lineExemptions: NC_TONE_LINE_EXEMPTIONS,
            allowDashboardLeftRules: false,
          });
          expect(outlineSurface.v2Radii).toEqual([]);
          expect(outlineSurface.v2Shadows).toEqual([]);
          expect(outlineSurface.v2Effects).toEqual([]);
          expect(outlineSurface.v2Gradients).toEqual([]);
          expect(outlineSurface.v2BoxLines).toEqual([]);
          if (vp.touchMode) {
            await expectV2TouchTargets(netPage, `${theme} Network Outline dialog`, {
              scope: 'section.af-network[data-ui="v2"] dialog.af-modal[open]',
              minCount: 3,
            });
          }
        } finally {
          await netPage.close();
        }
      });
    }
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
      measured.approvalFacts = await approval.locator('dl.af-v2-callout-facts').evaluate((dl) => {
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
      await expect(page.locator('#flowai-model-popover .af-v2-picker-select-wrap .af-v2-select-chev')).toHaveCount(0);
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
    await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({
      json: {
        total: 1,
        entries: [
          {
            id: 1284,
            username: 'admin',
            action: 'action_approved',
            target_type: 'pending_action',
            target_id: '409',
            detail: 'Aligned jellyfin-ffmpeg8 on nova.example.com and verified path parity',
            ip_address: '198.51.100.14',
            severity: 'info',
            created_at: '2026-12-03T02:27:00Z',
          },
        ],
      },
    }));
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
        if (tab === 'cluster') {
          for (const subtab of CLUSTER_SUBTABS) {
            const subtabBtn = page.getByRole('tab', { name: subtab, exact: true });
            await expect(subtabBtn).toBeVisible();
            await subtabBtn.click();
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
    nameBottom: row.querySelector('h5')!.getBoundingClientRect().bottom,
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
  await expect(summary).toContainText('On this page');
  const approvals = summary.locator('dt').filter({ hasText: 'Operator approvals' }).locator('..').locator('dd.af-v2-stat-value');
  await expect(approvals).toHaveText('1');
  await page.getByRole('button', { name: 'Next', exact: true }).click();
  await expect(approvals).toHaveText('0');
  const exportCsv = page.getByRole('button', { name: 'Export CSV', exact: true });
  const exportJson = page.getByRole('button', { name: 'Export JSON', exact: true });
  for (const button of [exportCsv, exportJson]) {
    const describedBy = await button.getAttribute('aria-describedby');
    expect(describedBy).toBeTruthy();
    await expect(page.locator(`#${describedBy!}`)).toHaveText('Exports the current page only.');
  }
  const downloaded = page.waitForEvent('download');
  await exportJson.click();
  const stream = await (await downloaded).createReadStream();
  const chunks: Buffer[] = [];
  for await (const chunk of stream!) chunks.push(Buffer.from(chunk));
  expect(JSON.parse(Buffer.concat(chunks).toString('utf8')).map((row: { id: number }) => row.id)).toEqual([201]);
});

test('audit More filters tracks active count, exposes severity labels, and event drawer returns focus on Escape', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const queries: string[] = [];
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => {
    queries.push(new URL(route.request().url()).search);
    return route.fulfill({
      json: {
        total: 3,
        entries: [
          { id: 501, username: 'alex', action: 'service_restarted', target_type: 'service', target_id: 'jellyfin', detail: 'Reloaded jellyfin', ip_address: '198.51.100.14', severity: 'info', created_at: '2026-12-03T02:27:00Z' },
          { id: 502, username: 'maya', action: 'user_login', target_type: 'auth', target_id: 'user:2', detail: 'Signed in with OIDC', ip_address: '203.0.113.88', severity: 'warning', created_at: '2026-12-03T02:10:00Z' },
          { id: 503, username: 'system', action: 'quota_hard_limit_reached', target_type: 'quota', target_id: 'user:6', detail: 'Tenant devon reached hard limit', ip_address: '127.0.0.1', severity: 'critical', created_at: '2026-12-03T01:45:00Z' },
        ],
      },
    });
  });

  await page.goto('/?tab=audit');
  const moreBtn = page.getByRole('button', { name: /More filters/i });
  await expect(moreBtn).toHaveAttribute('aria-expanded', 'false');
  await expect(moreBtn).not.toHaveAttribute('aria-controls', /.+/);
  await expect(page.locator('#af-audit-more-filters')).toHaveCount(0);
  await expect(moreBtn.locator('.af-v2-toolbar-count')).toHaveCount(0);

  // D8 / B4.6: Warning and Critical rows expose sr-only severity text and title next to the tone dot.
  const grid = page.getByRole('grid').first();
  const warnRow = grid.getByRole('row').filter({ hasText: 'Signed in with OIDC' }).first();
  const critRow = grid.getByRole('row').filter({ hasText: 'Tenant devon reached hard limit' }).first();
  // WO-r6 D32: Action now has a sub line, so the dot, sr-only label and title sit in `.af-grid-primary` (the stacked
  // cell) instead of `.af-grid-tone`. Same text and title asserted.
  const toned = ':is(.af-grid-tone, .af-grid-primary)';
  await expect(warnRow.locator(`${toned} .sr-only`)).toHaveText(/^Warning:\s*$/);
  await expect(warnRow.locator(toned)).toHaveAttribute('title', /^Warning:/);
  await expect(critRow.locator(`${toned} .sr-only`)).toHaveText(/^Critical:\s*$/);
  await expect(critRow.locator(toned)).toHaveAttribute('title', /^Critical:/);

  await moreBtn.click();
  await expect(moreBtn).toHaveAttribute('aria-expanded', 'true');
  await expect(moreBtn).toHaveAttribute('aria-controls', 'af-audit-more-filters');
  const filtersPanel = page.locator('#af-audit-more-filters');
  await expect(filtersPanel).toBeVisible();

  await filtersPanel.getByPlaceholder('Filter by actor', { exact: true }).fill('alex');
  await expect(moreBtn.locator('.af-v2-toolbar-count')).toHaveText('1');
  await filtersPanel.getByPlaceholder('Filter by action', { exact: true }).fill('service_restarted');
  await expect(moreBtn.locator('.af-v2-toolbar-count')).toHaveText('2');
  await expect.poll(() => queries.some(q => q.includes('username=alex') && q.includes('action=service_restarted'))).toBe(true);

  // Collapsing the panel retains the active count badge on the toggle button and removes aria-controls.
  await moreBtn.click();
  await expect(moreBtn).toHaveAttribute('aria-expanded', 'false');
  await expect(moreBtn).not.toHaveAttribute('aria-controls', /.+/);
  await expect(moreBtn.locator('.af-v2-toolbar-count')).toHaveText('2');

  // Opening a row's drawer highlights the selected row via aria-current and Escape returns focus to its trigger.
  const row = grid.getByRole('row').filter({ hasText: 'Reloaded jellyfin' }).first();
  const trigger = row.getByRole('button').first();
  await trigger.focus();
  await trigger.press('Enter');
  const drawer = page.getByRole('dialog', { name: 'Audit event details' });
  await expect(drawer).toBeVisible();
  await expect(row).toHaveAttribute('aria-current', 'true');
  await expect(row).toHaveClass(/af-v2-row-sel/);
  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expect(trigger).toBeFocused();
  await expect(row).not.toHaveAttribute('aria-current', 'true');
  await expect(row).not.toHaveClass(/af-v2-row-sel/);
});

test('audit Refresh keeps focus while loading, failed initial load shows dash tiles, and forbidden remote peer hides tiles and toolbar', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const wgKey = Buffer.alloc(32, 7).toString('base64');
  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, route => route.fulfill({
    json: {
      identity: {
        wg_pubkey: wgKey,
        tunnel_ip: '10.231.0.10',
        wg_port: 51821,
        listen_port: 51821,
        created_at: '2026-12-03T00:00:00Z',
      },
      local_protocol_version: 1,
      peer_protocol: 1,
      local_capabilities: ['links', 'grants', 'proxy.http.v1'],
      capabilities: ['links', 'grants', 'proxy.http.v1'],
      rtt_warn_ms: 120,
      peers: [
        {
          id: 'peer-locked',
          name: 'locked.example.com',
          wg_pubkey: wgKey,
          tunnel_ip: '10.231.0.21',
          endpoint: '192.0.2.21',
          wg_port: 51821,
          state: 'active',
          peer_version: '4.0.1',
          peer_protocol: 1,
          capabilities: ['links', 'grants', 'proxy.http.v1'],
          compatibility: 'compatible',
          missing_capabilities: [],
          rtt_ms: 9,
          high_latency: false,
          last_ok_at: '2026-12-03T02:00:00Z',
          last_error: null,
          consecutive_failures: 0,
          pending_attempt_id: null,
          pending_expires_at: null,
          created_at: '2026-12-03T00:00:00Z',
          updated_at: '2026-12-03T00:00:00Z',
          grants: {
            inbound: null,
            outbound: {
              id: 'grant-locked',
              run_as_user_id: 1,
              access: {
                services: 'read',
                marketplace: 'none',
                settings: 'none',
                files: 'none',
                users: 'none',
                network: 'none',
                updates: 'none',
                transcoding: 'none',
              },
              created_by: 'admin',
              created_at: '2026-12-03T00:00:00Z',
            },
          },
          exports: [],
          mounts: [],
          transcode_worker: null,
        },
      ],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [],
    },
  }));

  let failInitial = true;
  let holdRefresh = false;
  let heldCount = 0;
  let resolveStarted!: () => void;
  let releaseRefresh!: () => void;
  const refreshStarted = new Promise<void>(resolve => { resolveStarted = resolve; });
  const waitRelease = new Promise<void>(resolve => { releaseRefresh = resolve; });

  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, async route => {
    if (failInitial) {
      return route.fulfill({ status: 503, json: { message: 'Audit database busy' } });
    }
    if (holdRefresh) {
      heldCount += 1;
      resolveStarted();
      await waitRelease;
    }
    return route.fulfill({
      json: {
        total: 1,
        entries: [
          { id: 901, username: 'alex', action: 'service_restarted', target_type: 'service', target_id: 'jellyfin', detail: 'Reloaded jellyfin', ip_address: '198.51.100.14', severity: 'info', created_at: '2026-12-03T02:27:00Z' },
        ],
      },
    });
  });

  try {
    await page.goto('/?tab=audit');
    const errorCallout = page.locator('.af-v2-callout[data-tone="bad"][role="alert"]');
    await expect(errorCallout).toBeVisible();
    await expect(errorCallout).toContainText('Audit database busy');
    // D27 (r5): the DataGrid stays mounted in a hidden wrapper and has its own (invisible) empty block; take the visible one.
    const emptyPanel = page.locator('.af-audit .af-empty').filter({ visible: true });
    await expect(emptyPanel).toBeVisible();
    await expect(emptyPanel).toContainText("Couldn't load events");
    await expect(emptyPanel.locator('svg')).toBeVisible();
    // D21 / B4.5: on initial load failure, hide the whole toolbar (exports included), head meta, and pager.
    await expect(page.locator('.af-audit .af-v2-toolbar')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Export CSV', exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Export JSON', exact: true })).toHaveCount(0);
    await expect(page.locator('.af-audit .af-v2-pager')).toHaveCount(0);
    await expect(page.locator('.af-audit .af-v2-panel-head .af-v2-meta')).toHaveCount(0);
    const statTiles = page.locator('.af-v2-stat');
    await expect(statTiles).toHaveCount(4);
    for (let i = 0; i < 4; i += 1) {
      await expect(statTiles.nth(i).locator('.af-v2-stat-value')).toHaveText('—');
      // WO-r11 D55 (replaces WO-r9 B123.3's "no visible sub line"): the error tile shows exactly one visible sub line,
      // "Unavailable", outside any aria-hidden subtree; it may also hold an invisible, aria-hidden copy of its loaded
      // sub line (`.af-v2-stat-reserve`) so it keeps the loaded height.
      const liveSubs = statTiles.nth(i).locator('.af-v2-stat-sub:not(.af-v2-stat-reserve)');
      await expect(liveSubs).toHaveCount(1);
      await expect(liveSubs).toHaveText('Unavailable');
      await expect(liveSubs).toBeVisible();
      expect(await liveSubs.evaluate(el => el.closest('[aria-hidden="true"]') === null), `tile ${i + 1}: the Unavailable sub line is exposed to assistive tech`).toBe(true);
      expect(await statTiles.nth(i).locator('.af-v2-stat-reserve').evaluateAll(els => els.filter(el => getComputedStyle(el).visibility !== 'hidden' || !el.closest('[aria-hidden="true"]')).length), `tile ${i + 1}: every reserve is invisible and aria-hidden`).toBe(0);
    }

    failInitial = false;
    await errorCallout.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(page.getByRole('grid').first()).toBeVisible();

    const refresh = page.getByRole('button', { name: 'Refresh log', exact: true });
    await expect(refresh).not.toHaveAttribute('data-variant', /.*/);
    holdRefresh = true;
    await refresh.focus();
    await refresh.press('Enter');
    await refreshStarted;

    await expect(refresh).toBeEnabled();
    await expect(refresh).toHaveAttribute('aria-busy', 'true');
    await expect(refresh).toBeFocused();
    await refresh.press('Enter');
    await expect(refresh).toBeFocused();
    expect(heldCount).toBe(1);

    holdRefresh = false;
    releaseRefresh();
    await expect(refresh).toHaveAttribute('aria-busy', 'false');
    await expect(refresh).toBeEnabled();
    await expect(refresh).toBeFocused();

    // Switching to a peer without Settings permission hides stat tiles, toolbar, and events panel.
    const switcher = page.getByTestId('server-switcher');
    await expect(switcher).toBeVisible();
    await switcher.selectOption('peer-locked');
    await expect(page.locator('.af-v2-callout[data-tone="warn"]')).toBeVisible();
    await expect(page.getByRole('region', { name: 'Audit summary' })).toHaveCount(0);
    await expect(page.locator('.af-v2-stats')).toHaveCount(0);
    await expect(page.locator('.af-v2-toolbar')).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Export JSON', exact: true })).toHaveCount(0);
  } finally {
    releaseRefresh();
  }
});

test('audit responsive columns, export group, D33 fill height, single footer, focus ring, drawer order, and D21 empty gating', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => {
    window.localStorage.setItem('aetherflow-sidebar-pinned', 'true');
  });

  let emptyMode = false;
  const entries = Array.from({ length: 20 }, (_, index) => ({
    id: 1284 - index,
    username: index === 0 ? 'alex' : index === 1 ? 'remote-admin-ops' : index % 2 === 0 ? 'maya' : 'system',
    action: index === 0 ? 'action_approved' : index === 1 ? 'quota_hard_limit_reached' : 'service_restarted',
    target_type: index === 0 ? 'pending_action' : index === 1 ? 'quota' : 'service',
    target_id: index === 0 ? '409' : index === 1 ? 'atlas-snapshot-20261125' : `worker-${index + 1}`,
    detail: index === 0
      ? 'Aligned jellyfin-ffmpeg8 8.1.3-1-trixie on nova.example.com and verified path parity across /mnt/media, /mnt/nvme-cache, and /mnt/backups without interrupting active NVENC transcode sessions.'
      : `Completed scheduled verification pass ${index + 1} across cluster workers with full parity checks.`,
    // The long D19 row gets the only 203.0.113.x address so a search for it has exactly one hit.
    ip_address: index === 1 ? '203.0.113.77' : `198.51.100.${14 + index}`,
    severity: index === 1 ? 'critical' : index === 2 ? 'warning' : 'info',
    created_at: new Date(Date.UTC(2026, 11, 3, 2, 30 - index, 0)).toISOString(),
    metadata: {
      action_id: index === 0 ? 409 : 1000 + index,
      checksum: 'sha256:9f4a21c8e704b3d1a55e88c9012f3a187c0a42de99f18c74b0d62a3ef5591b82',
    },
  }));

  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({
    json: emptyMode ? { total: 0, entries: [] } : { total: entries.length, entries },
  }));
  await page.route(/\/api\/v1\/admin\/actions\/409(?:\?.*)?$/, route => route.fulfill({
    json: {
      id: 409,
      action: 'align-ffmpeg-paths',
      classification: 'MEDIUM',
      source: 'flowai',
      status: 'executed',
      reason: 'Align transcode worker paths',
    },
  }));

  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid).toBeVisible();
  await expect(grid.getByRole('row').filter({ hasText: '409' }).first()).toBeVisible();
  const gridWrap = page.locator('.af-audit .af-grid').first();
  const panel = page.locator('.af-audit .af-v2-panel').first();
  await expect(panel).toBeVisible();

  const AUDIT_COLUMNS = ['Timestamp', 'Actor', 'Action', 'Category', 'Target', 'Detail', 'IP address'];
  const measureAuditGrid = () => page.evaluate((columns: string[]) => {
    const panelEl = document.querySelector('.af-audit .af-v2-panel');
    const gridEl = document.querySelector('.af-audit .af-grid');
    const headers = Array.from(document.querySelectorAll('.af-audit .af-grid thead th'));
    const shown = (el: Element) => getComputedStyle(el).display !== 'none' && el.getBoundingClientRect().width > 0;
    // Header text minus the sort glyph (↕ / ↑ / ↓).
    const label = (th: Element) => (th.textContent || '').replace(/[↕↑↓▲▼]/g, '').trim();
    const visibleHeaders = headers.filter(shown);
    const panelRect = panelEl?.getBoundingClientRect();
    const rows = Array.from(document.querySelectorAll('.af-audit .af-grid tbody tr:not([data-grid-spacer="true"])'));
    const longRow = rows.find(r => (r.textContent || '').includes('remote-admin-ops')) || rows[0];
    const cell = (name: string) => longRow?.querySelector(`td:nth-child(${columns.indexOf(name) + 1})`) as HTMLElement | null;
    const detailCell = cell('Detail');
    // D19: worst horizontal overflow over the cell and every visible descendant box, so an
    // ellipsis on an inner span (tone label, .truncate) counts, not just the td itself.
    const worstOverflow = (target: HTMLElement | null) => {
      if (!target) return Number.POSITIVE_INFINITY;
      // WO-r6 D32: below a 944px grid, Action carries a faint, ellipsised "Target · Detail" line (`.af-grid-sub`) by
      // design; the label itself (`.af-grid-primary`) must still fit.
      return [target, ...Array.from(target.querySelectorAll<HTMLElement>('*'))]
        .filter(el => !el.closest('.sr-only') && !el.closest('.af-grid-sub') && el.clientWidth > 0)
        .reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0);
    };
    const exportTops = ['Export CSV', 'Export JSON'].map(name => {
      const button = Array.from(document.querySelectorAll<HTMLElement>('.af-audit button'))
        // Accessible name first: B4 r5 (D29) shows a short visible label ("CSV") at mid widths; the name stays "Export CSV".
        .find(b => (b.getAttribute('aria-label') || b.textContent || '').trim() === name);
      return button ? button.getBoundingClientRect().top : Number.NaN;
    });
    return {
      totalHeaders: headers.length,
      hidden: headers.filter(th => !shown(th)).map(label),
      hiddenBodyCells: longRow
        ? Array.from(longRow.querySelectorAll('td')).map((td, i) => (shown(td) ? '' : columns[i])).filter(Boolean)
        : [],
      visibleHeadersInsidePanel: panelRect
        ? visibleHeaders.every(th => {
          const r = th.getBoundingClientRect();
          return r.left >= panelRect.left - 1 && r.right <= panelRect.right + 1;
        })
        : false,
      scrollWidth: gridEl?.scrollWidth ?? -1,
      clientWidth: gridEl?.clientWidth ?? -1,
      timestampOverflow: worstOverflow(cell('Timestamp')),
      actorText: (cell('Actor')?.textContent || '').trim(),
      actorOverflow: worstOverflow(cell('Actor')),
      actionText: (cell('Action')?.textContent || '').trim(),
      actionOverflow: worstOverflow(cell('Action')),
      targetText: (cell('Target')?.textContent || '').trim(),
      targetOverflow: worstOverflow(cell('Target')),
      detailShown: detailCell ? shown(detailCell) : false,
      detailWidth: detailCell?.getBoundingClientRect().width ?? -1,
      detailTextOverflow: detailCell ? getComputedStyle(detailCell).textOverflow : '',
      exportTops,
      sidebarExpanded: Boolean(document.querySelector('aside.af-sidebar.af-sidebar-expanded')),
      // Width of a classic page scrollbar (0 with overlay or hidden scrollbars).
      pageScrollbar: window.innerWidth - document.documentElement.clientWidth,
    };
  }, AUDIT_COLUMNS);

  // D19 sweep over every width WO-r4 names. Columns size to the grid container and hide by
  // priority (IP address first, then Category, then B4's further tiers). The hidden sets are B4's
  // container tiers (notes/requests-B5.md "D19 column tiers"): WO-r4 predicted 6 columns at 1280 and
  // 7 at 1440, but D19's own minimums (Actor fits a 16-char name, Action fits the longest German
  // label, Target >= 140px, Detail >= 280px) need ~1200px of grid for all 7 and ~1030px for 6.
  const HIDE_PRIORITY = ['IP address', 'Category', 'Target', 'Detail'];
  // 1024 and 1180 use the collapsed rail (as `capture_admin.mjs` does below 1200px); 1280 and wider use
  // the expanded sidebar, the narrowest grid at each of those widths.
  // 1366: the coordinator accepted 5 or 6 columns depending on the page scrollbar (B4: the grid container is 1038px
  // without one, 6 columns; a 10px classic page scrollbar makes it 1028px, 5 columns). `hiddenWithPageScrollbar` is
  // the exact set expected when the measured page scrollbar is wider than 0.
  const sweep: Array<{ width: number; height: number; hidden: string[]; hiddenWithPageScrollbar?: string[]; expandedSidebar: boolean; targetInFull?: boolean }> = [
    { width: 1024, height: 768, hidden: ['IP address', 'Category', 'Target'], expandedSidebar: false },
    { width: 1180, height: 800, hidden: ['IP address', 'Category'], expandedSidebar: false },
    { width: 1280, height: 800, hidden: ['IP address', 'Category'], expandedSidebar: true },
    { width: 1366, height: 800, hidden: ['IP address'], hiddenWithPageScrollbar: ['IP address', 'Category'], expandedSidebar: true },
    { width: 1440, height: 900, hidden: ['IP address'], expandedSidebar: true },
    { width: 1920, height: 1080, hidden: [], expandedSidebar: true, targetInFull: true },
    { width: 2560, height: 1440, hidden: [], expandedSidebar: true, targetInFull: true },
  ];
  for (const step of sweep) {
    const at = `${step.width}x${step.height}`;
    await page.setViewportSize({ width: step.width, height: step.height });
    const sidebarEl = page.locator('aside.af-sidebar');
    const sidebarToggle = sidebarEl.locator('button.af-logo-button');
    if ((await sidebarToggle.getAttribute('aria-expanded')) !== String(step.expandedSidebar)) await sidebarToggle.click();
    await expect(sidebarToggle, `sidebar ${step.expandedSidebar ? 'expanded' : 'rail'} at ${at}`).toHaveAttribute('aria-expanded', String(step.expandedSidebar));
    if (step.expandedSidebar) await expect(sidebarEl, `expanded sidebar at ${at}`).toHaveClass(/\baf-sidebar-expanded\b/);
    else await expect(sidebarEl, `rail sidebar at ${at}`).not.toHaveClass(/\baf-sidebar-expanded\b/);
    await expect(grid.locator('thead th', { hasText: 'Timestamp' })).toBeVisible();
    const byPriority = (names: string[]) => [...names].sort((a, b) => HIDE_PRIORITY.indexOf(a) - HIDE_PRIORITY.indexOf(b));
    const expectedHidden = step.hiddenWithPageScrollbar && (await measureAuditGrid()).pageScrollbar > 0
      ? step.hiddenWithPageScrollbar
      : step.hidden;
    await expect.poll(async () => byPriority((await measureAuditGrid()).hidden), { message: `hidden columns at ${at}` }).toEqual(expectedHidden);
    const m = await measureAuditGrid();
    expect(m.totalHeaders, `all 7 columns stay in the DOM at ${at}`).toBe(7);
    // Hiding follows the priority order: the hidden set is always a prefix of HIDE_PRIORITY
    // (an unknown name sorts first with index -1 and fails this check).
    expect(byPriority(m.hidden), `hide priority at ${at}`).toEqual(HIDE_PRIORITY.slice(0, m.hidden.length));
    expect(m.hiddenBodyCells, `body cells hide with their headers at ${at}`).toEqual(m.hidden);
    expect(m.visibleHeadersInsidePanel, `visible headers lie inside the panel at ${at}`).toBe(true);
    expect(m.scrollWidth, `no horizontal grid scroll at ${at}`).toBeLessThanOrEqual(m.clientWidth);
    if (m.detailShown) {
      expect(m.detailWidth, `Detail >= 280px at ${at}`).toBeGreaterThanOrEqual(280);
      expect(m.detailTextOverflow, `Detail ellipsises at ${at}`).toBe('ellipsis');
    }
    expect(m.timestampOverflow, `Timestamp never truncates at ${at}`).toBeLessThanOrEqual(0);
    expect(m.actorText).toContain('remote-admin-ops');
    expect(m.actorOverflow, `16-char actor fits at ${at}`).toBeLessThanOrEqual(0);
    expect(m.actionText).toContain('Quota hard limit reached');
    expect(m.actionOverflow, `long action fits at ${at}`).toBeLessThanOrEqual(0);
    if (step.targetInFull) {
      expect(m.targetText).toBe('atlas-snapshot-20261125');
      expect(m.targetOverflow, `typical Target ID shows in full at ${at}`).toBeLessThanOrEqual(0);
    }
    // B4.1: the Export CSV / Export JSON pair always sits on one row (WO names 1180 and 1366; checked at every width).
    expect(m.exportTops.every(Number.isFinite), `both export buttons render at ${at}`).toBe(true);
    expect(Math.abs(m.exportTops[0] - m.exportTops[1]), `Export CSV/JSON share top at ${at}`).toBeLessThanOrEqual(0.5);

    if (step.width === 1280) {
      // D19: values of hidden columns stay searchable (IP address is hidden at this width).
      const search = page.locator('.af-audit input[type="search"]').first();
      await search.fill('203.0.113.77');
      const bodyRows = grid.locator('tbody tr:not([data-grid-spacer="true"])');
      await expect(bodyRows).toHaveCount(1);
      await expect(bodyRows.first()).toContainText('remote-admin-ops');
      await search.fill('');
      await expect(grid.getByRole('row').filter({ hasText: '409' }).first()).toBeVisible();
    }
  }

  // B4.1: 1180 with the expanded sidebar too (the narrowest toolbar the WO names): the pair stays on one row.
  await page.setViewportSize({ width: 1180, height: 800 });
  const toggle1180 = page.locator('aside.af-sidebar button.af-logo-button');
  if ((await toggle1180.getAttribute('aria-expanded')) !== 'true') await toggle1180.click();
  await expect(page.locator('aside.af-sidebar')).toHaveClass(/\baf-sidebar-expanded\b/);
  const csv1180 = await page.getByRole('button', { name: 'Export CSV', exact: true }).boundingBox();
  const json1180 = await page.getByRole('button', { name: 'Export JSON', exact: true }).boundingBox();
  expect(csv1180, 'Export CSV box at 1180 expanded').not.toBeNull();
  expect(json1180, 'Export JSON box at 1180 expanded').not.toBeNull();
  expect(Math.abs(csv1180!.y - json1180!.y), 'Export CSV/JSON share top at 1180 expanded').toBeLessThanOrEqual(0.5);

  // D17 strengthened + D20 at 1920x1080.
  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect(grid.locator('thead th', { hasText: 'IP address' })).toBeVisible();
  await expect(grid.locator('thead th', { hasText: 'Category' })).toBeVisible();
  const fillGrid = page.locator('.af-audit .af-grid.af-grid-fill').first();
  await expect(fillGrid).toBeVisible();
  const fillMetrics = await fillGrid.evaluate(el => {
    const scrollerRect = el.getBoundingClientRect();
    const thead = el.querySelector('thead');
    const bodyRows = Array.from(el.querySelectorAll('tbody tr:not([data-grid-spacer="true"])'));
    const theadHeight = thead ? thead.getBoundingClientRect().height : -1;
    const firstRowHeight = bodyRows[0] ? bodyRows[0].getBoundingClientRect().height : -1;
    const visibleRows = bodyRows.filter(row => {
      const r = row.getBoundingClientRect();
      return r.top >= scrollerRect.top - 0.5 && r.bottom <= scrollerRect.top + el.clientHeight + 0.5;
    });
    const lastVisible = visibleRows[visibleRows.length - 1];
    const lastVisibleBottom = lastVisible ? lastVisible.getBoundingClientRect().bottom - scrollerRect.top : -1;
    return {
      gridHeight: Math.round(scrollerRect.height),
      clientHeight: el.clientHeight,
      theadHeight,
      firstRowHeight,
      visibleCount: visibleRows.length,
      lastVisibleBottom,
    };
  });
  expect(fillMetrics.gridHeight).toBeGreaterThan(36);
  // WO-r6 D33 replaced the r5 row snap (36 + k*44); WO-r7 D36 lets the cap shrink by less than one row for a clean
  // bottom edge (the band check below).
  expect(Math.abs(fillMetrics.theadHeight - 36), `thead height ${fillMetrics.theadHeight}px is 36px`).toBeLessThanOrEqual(0.5);
  expect(Math.abs(fillMetrics.firstRowHeight - 44), `first body row ${fillMetrics.firstRowHeight}px is 44px`).toBeLessThanOrEqual(0.5);
  expect(fillMetrics.visibleCount).toBeGreaterThan(0);
  expect(fillMetrics.lastVisibleBottom, `last fully visible row ends inside the scroller`).toBeLessThanOrEqual(fillMetrics.clientHeight + 1);
  expect(
    fillMetrics.clientHeight - fillMetrics.lastVisibleBottom,
    `under the last fully visible row (${fillMetrics.lastVisibleBottom}px of ${fillMetrics.clientHeight}px) there is less than one row`,
  ).toBeLessThan(44);
  const fillBand = await fillGrid.evaluate(el => {
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    const panel = el.closest('.af-v2-panel') as HTMLElement;
    let gutter = parseFloat(getComputedStyle(panel).marginBottom) || 0;
    for (let a = panel.parentElement; a && a !== main.parentElement; a = a.parentElement) {
      const cs = getComputedStyle(a);
      gutter += (parseFloat(cs.paddingBottom) || 0) + (parseFloat(cs.borderBottomWidth) || 0);
      if (a !== main) gutter += parseFloat(cs.marginBottom) || 0;
    }
    return {
      band: Math.min(main.getBoundingClientRect().bottom, window.innerHeight) - panel.getBoundingClientRect().bottom,
      gutter,
      overflow: main.scrollHeight - main.clientHeight,
    };
  });
  if (fillBand.overflow <= 1) {
    // WO-r7 D36 (changed outcome; was r6 D33's band <= gutter + 1): the cap only shrinks from the room, by less than
    // one row, so the band is the gutter plus less than one row, and never less than the gutter.
    expect(fillBand.band - fillBand.gutter, `D36: band under the panel (${fillBand.band}px) < the normal gutter (${fillBand.gutter}px) + one row (${fillMetrics.firstRowHeight}px)`).toBeLessThan(fillMetrics.firstRowHeight);
    expect(fillBand.band, `D36: band under the panel (${fillBand.band}px) >= the normal gutter (${fillBand.gutter}px)`).toBeGreaterThanOrEqual(fillBand.gutter - 1);
  }

  // D20: head count has no "Page" (total only), single-line footer has visible aria-hidden hint + Previous/Next,
  // and grid's own footer stays sr-only.
  const headMeta = page.locator('.af-audit .af-v2-panel-head .af-v2-meta').first();
  await expect(headMeta).toBeVisible();
  await expect(headMeta).not.toContainText(/Page/i);
  // WO-r10 D52 (changed outcome; was /^\d[\d,]* events?$/): the head count no longer repeats the heading's noun.
  await expect(headMeta).toHaveText(/^\d[\d,]* total$/);
  await expect(page.locator('.af-audit .af-grid + p')).toHaveClass(/\bsr-only\b/);
  const pager = page.locator('.af-audit .af-v2-pager').first();
  await expect(pager).toBeVisible();
  const keyboardHint = pager.getByText(/Use ↑ ↓ and Enter to navigate/);
  await expect(keyboardHint).toBeVisible();
  await expect(keyboardHint).toHaveAttribute('aria-hidden', 'true');
  await expect(keyboardHint).not.toHaveClass(/\bsr-only\b/);
  const hintBox = await keyboardHint.boundingBox();
  const prevBox = await pager.getByRole('button', { name: 'Previous', exact: true }).boundingBox();
  const nextBox = await pager.getByRole('button', { name: 'Next', exact: true }).boundingBox();
  expect(hintBox, 'keyboard hint bounding box').not.toBeNull();
  expect(prevBox, 'Previous button bounding box').not.toBeNull();
  expect(nextBox, 'Next button bounding box').not.toBeNull();
  expect(Math.abs(prevBox!.y - nextBox!.y), 'Previous and Next align on one row').toBeLessThanOrEqual(1);
  const hintCenterY = hintBox!.y + hintBox!.height / 2;
  const prevCenterY = prevBox!.y + prevBox!.height / 2;
  expect(Math.abs(hintCenterY - prevCenterY), 'keyboard hint shares single footer row with Previous/Next').toBeLessThanOrEqual(6);

  // D22: keyboard cursor on Audit grid paints a solid ring on the active row and none on the grid.
  const searchInput = page.locator('.af-audit input[type="search"]').first();
  await searchInput.focus();
  let focusedAuditGrid = false;
  for (let i = 0; i < 16; i += 1) {
    await page.keyboard.press('Tab');
    focusedAuditGrid = await grid.evaluate(el => document.activeElement === el && el.matches(':focus-visible'));
    if (focusedAuditGrid) break;
  }
  expect(focusedAuditGrid, 'Audit grid acquired :focus-visible via Tab').toBe(true);
  await page.keyboard.press('ArrowDown');
  const activeAuditRow = grid.locator('tbody tr[aria-selected="true"]');
  await expect(activeAuditRow).toHaveCount(1);
  await expect(activeAuditRow).toHaveCSS('outline-style', 'solid');
  await expect(gridWrap).toHaveCSS('outline-style', 'none');
  await expect(grid).toHaveCSS('outline-style', 'none');

  // B4.6 / B1.3 / B5.2: drawer facts come before the first <pre> and modal close button contains no svg.
  await grid.getByRole('row').filter({ hasText: '409' }).first().click();
  const drawer = page.getByRole('dialog', { name: 'Audit event details' });
  await expect(drawer).toBeVisible();
  await expect(drawer.getByRole('button', { name: 'Close dialog', exact: true }).locator('svg')).toHaveCount(0);
  await expect(drawer.locator('pre').first()).toBeVisible();
  const drawerOrder = await drawer.evaluate(el => {
    const facts = el.querySelector('dl.af-v2-facts');
    const firstPre = el.querySelector('pre');
    if (!facts || !firstPre) return { found: false, domBefore: false, visualBefore: false };
    const domBefore = Boolean(facts.compareDocumentPosition(firstPre) & Node.DOCUMENT_POSITION_FOLLOWING);
    const factsRect = facts.getBoundingClientRect();
    const preRect = firstPre.getBoundingClientRect();
    return { found: true, domBefore, visualBefore: factsRect.bottom <= preRect.top + 1 };
  });
  expect(drawerOrder).toEqual({ found: true, domBefore: true, visualBefore: true });
  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();

  // D21 / B4.5: active filter with zero matches keeps search, toolbar, and pager alongside "No matching events".
  await searchInput.fill('zzzz-no-match');
  await expect(searchInput).toBeVisible();
  await expect(pager).toBeVisible();
  await expect(page.locator('.af-audit .af-empty')).toContainText(/No match/i);
  await searchInput.fill('');
  await expect(grid.getByRole('row').filter({ hasText: '409' }).first()).toBeVisible();

  // D21 / B4.5: zero events with no active filter hides search, toolbar (exports included), and pager.
  emptyMode = true;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await expect(page.locator('.af-audit .af-empty')).toBeVisible();
  await expect(page.locator('.af-audit .af-empty svg')).toBeVisible();
  await expect(page.locator('.af-audit input[type="search"]')).toHaveCount(0);
  await expect(page.locator('.af-audit .af-v2-toolbar')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Export CSV', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Export JSON', exact: true })).toHaveCount(0);
  await expect(page.locator('.af-audit .af-v2-pager')).toHaveCount(0);
});

test('audit D19 fits 16-character actor and long German action label without truncation at 1280, 1440 and 1920', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => {
    window.localStorage.setItem('aetherflow-language', 'de');
    window.localStorage.setItem('aetherflow-sidebar-pinned', 'true');
  });

  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({
    json: {
      total: 3,
      entries: [
        {
          id: 2001,
          username: 'remote-admin-ops',
          // Catalog key translating to German "Festplattennutzung abgeglichen" (30 chars).
          action: 'Disk usage reconciled',
          target_type: 'storage',
          target_id: 'atlas-snapshot-20261125',
          detail: 'Abgleich der Festplattennutzung ueber alle Mandantenverzeichnisse auf atlas.example.com abgeschlossen.',
          ip_address: '198.51.100.14',
          severity: 'warning',
          created_at: '2026-12-03T02:27:00Z',
        },
        {
          id: 2002,
          username: 'system',
          action: 'quota_hard_limit_reached',
          target_type: 'quota',
          target_id: 'user:6',
          detail: 'Hard-Limit erreicht',
          ip_address: '127.0.0.1',
          severity: 'critical',
          created_at: '2026-12-03T01:10:00Z',
        },
        {
          // Prior-year event (coordinator r4b): the cell shows the date with its year and no time, never truncates,
          // keeps the full timestamp in its title, and still sorts on the raw value (D24).
          id: 1999,
          username: 'legacy-ops',
          action: 'service_restarted',
          target_type: 'service',
          target_id: 'af-transcode-worker',
          detail: 'Vorjahresereignis',
          ip_address: '198.51.100.99',
          severity: 'info',
          created_at: '2025-12-28T22:47:00Z',
        },
      ],
    },
  }));

  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid).toBeVisible();
  const row = grid.locator('tbody tr:not([data-grid-spacer="true"])').filter({ hasText: 'remote-admin-ops' }).first();
  await expect(row).toBeVisible();
  await expect(row).toContainText('Festplattennutzung abgeglichen');
  await expect(page.locator('aside.af-sidebar')).toHaveClass(/\baf-sidebar-expanded\b/);
  // D24: newest first on the raw created_at, so the prior-year row ("28. Dez. 2025") sorts last, not by its text.
  await expect.poll(() => grid.locator('tbody tr:not([data-grid-spacer="true"])').evaluateAll(rows =>
    rows.map(tr => ((tr.textContent || '').match(/remote-admin-ops|system|legacy-ops/) || [''])[0]))).toEqual(['remote-admin-ops', 'system', 'legacy-ops']);

  // Column indexes (German headers): 0 Timestamp, 1 Actor, 2 Action, 3 Category, 4 Target, 5 Detail, 6 IP.
  // Hidden sets follow B4's container tiers (see the English D19 sweep for why they differ from WO-r4's prediction).
  const checkGermanRow = async (label: string, expectedHidden: number[]) => {
    const metrics = await page.evaluate(() => {
      const headers = Array.from(document.querySelectorAll('.af-audit .af-grid thead th'));
      const targetRow = Array.from(document.querySelectorAll('.af-audit .af-grid tbody tr:not([data-grid-spacer="true"])'))
        .find(tr => (tr.textContent || '').includes('remote-admin-ops'));
      const timestamp = targetRow?.querySelector('td:nth-child(1)') as HTMLElement | null;
      const priorRow = Array.from(document.querySelectorAll('.af-audit .af-grid tbody tr:not([data-grid-spacer="true"])'))
        .find(tr => (tr.textContent || '').includes('legacy-ops'));
      const priorTimestamp = priorRow?.querySelector('td:nth-child(1)') as HTMLElement | null;
      const priorTitles = priorTimestamp
        ? [priorTimestamp, ...Array.from(priorTimestamp.querySelectorAll('[title]'))].map(el => el.getAttribute('title') || '').filter(Boolean)
        : [];
      const actor = targetRow?.querySelector('td:nth-child(2)') as HTMLElement | null;
      const action = targetRow?.querySelector('td:nth-child(3)') as HTMLElement | null;
      const detail = targetRow?.querySelector('td:nth-child(6)') as HTMLElement | null;
      // D19: worst horizontal overflow over the cell and every visible descendant box, so an
      // ellipsis on an inner span (tone label, .truncate) counts, not just the td itself.
      const worstOverflow = (cell: HTMLElement | null) => {
        if (!cell) return Number.POSITIVE_INFINITY;
        return [cell, ...Array.from(cell.querySelectorAll<HTMLElement>('*'))]
          .filter(el => !el.closest('.sr-only') && !el.closest('.af-grid-sub') && el.clientWidth > 0) // D32 sub line
          .reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0);
      };
      return {
        totalHeaders: headers.length,
        hiddenIndexes: headers.flatMap((th, i) => (getComputedStyle(th).display === 'none' ? [i] : [])),
        timestampOverflow: worstOverflow(timestamp),
        priorTimestampText: (priorTimestamp?.innerText || '').trim(),
        priorTimestampOverflow: worstOverflow(priorTimestamp),
        priorTitles,
        actorOverflow: worstOverflow(actor),
        actionText: (action?.textContent || '').trim(),
        actionOverflow: worstOverflow(action),
        detailWidth: detail?.getBoundingClientRect().width ?? -1,
      };
    });
    expect(metrics.totalHeaders, `${label} headers in DOM`).toBe(7);
    expect(metrics.hiddenIndexes, `${label} hidden columns`).toEqual([...expectedHidden].sort((a, b) => a - b));
    expect(metrics.detailWidth, `${label} Detail >= 280px`).toBeGreaterThanOrEqual(280);
    expect(metrics.timestampOverflow, `${label} Timestamp never truncates`).toBeLessThanOrEqual(0);
    expect(metrics.priorTimestampText, `${label} prior-year cell shows its year`).toContain('2025');
    expect(metrics.priorTimestampText, `${label} prior-year cell shows no time`).not.toMatch(/\d{1,2}:\d{2}/);
    expect(metrics.priorTimestampOverflow, `${label} prior-year Timestamp never truncates`).toBeLessThanOrEqual(0);
    expect(metrics.priorTitles.some(t => t.includes('2025') && /\d{1,2}:\d{2}/.test(t)), `${label} prior-year title keeps the full timestamp (${metrics.priorTitles.join(' | ')})`).toBe(true);
    expect(metrics.actorOverflow, `${label} 16-char actor fits`).toBeLessThanOrEqual(0);
    expect(metrics.actionText, `${label} German action label`).toContain('Festplattennutzung abgeglichen');
    expect(metrics.actionOverflow, `${label} German action fits`).toBeLessThanOrEqual(0);
  };

  await expect.poll(() => page.locator('.af-audit .af-grid thead th').evaluateAll(ths =>
    ths.flatMap((th, i) => (getComputedStyle(th).display === 'none' ? [i] : [])))).toEqual([3, 6]);
  await checkGermanRow('de 1280x800', [6, 3]);
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(page.locator('aside.af-sidebar')).toHaveClass(/\baf-sidebar-expanded\b/);
  await expect(grid.locator('thead th').nth(3)).toBeVisible();
  await checkGermanRow('de 1440x900', [6]);
  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect(grid.locator('thead th').nth(6)).toBeVisible();
  await checkGermanRow('de 1920x1080', []);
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

test('Streaming keeps "More scheduled tasks" open across poll ticks while a task is running', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.clock.install();
  let taskProgress = 46;
  let updatedAt = '2026-12-03T12:10:00Z';
  await setupSeededStreamingAudit(page, {
    theme: 'dark',
    getTaskProgress: () => taskProgress,
    getUpdatedAt: () => updatedAt,
  });

  await page.goto('/?tab=streaming');
  const tasksSection = page.locator('section.af-section').filter({
    has: page.getByRole('heading', { name: 'Scheduled tasks', exact: true }),
  });
  await expect(tasksSection).toBeVisible();

  const trickplayRow = tasksSection.locator('[data-task-key="RefreshTrickplayImages"]');
  await expect(trickplayRow.getByTestId('scheduled-task-progress')).toHaveText('46%');

  const moreSummary = tasksSection.locator('summary.af-disclosure', { hasText: /More scheduled tasks/ });
  const moreDetails = moreSummary.locator('..');
  await expect(moreDetails).toHaveJSProperty('open', false);

  // R5 R3.2: a failed task hidden inside the disclosure ("Clean cache") flags the summary with a
  // rose chip, open or closed. Exact-text matches on the summary must use its first span now.
  const failedChip = moreSummary.locator('.af-v2-chip.af-st-tasks-failed');
  await expect(failedChip).toBeVisible();
  await expect(failedChip).toHaveText('1 failed');
  await expect(failedChip).toHaveAttribute('data-tone', 'bad');
  await expect(moreSummary.locator('span').first()).toHaveText(/^More scheduled tasks \(\d+\)$/);

  // R6 R3.3 [F4]: above 640px the running row's Stop button is centred on the meter / percent line.
  const stopButton = trickplayRow.getByRole('button', { name: /Stop/ });
  await expect(stopButton).toBeVisible();
  const runningRowCentres = await trickplayRow.evaluate(row => {
    const centre = (el: Element | null) => {
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return r.top + r.height / 2;
    };
    const stop = [...row.querySelectorAll('button')].find(b => /Stop/.test(b.textContent || ''));
    return {
      stop: centre(stop ?? null),
      meter: centre(row.querySelector('progress.af-st-task-meter')),
      pct: centre(row.querySelector('.af-st-task-progress .af-st-task-pct')),
    };
  });
  expect(runningRowCentres.meter, 'running row shows the inline meter').not.toBeNull();
  expect(runningRowCentres.stop, 'running row shows Stop').not.toBeNull();
  expect(Math.abs(runningRowCentres.stop! - runningRowCentres.meter!), 'Stop centre = meter centre').toBeLessThanOrEqual(1);
  if (runningRowCentres.pct !== null) {
    expect(Math.abs(runningRowCentres.pct - runningRowCentres.meter!), 'percent centre = meter centre').toBeLessThanOrEqual(1);
  }

  // R6 D8 (owner, Dec 4): at rest the library/tasks pair stretches to equal bottoms above 1200px;
  // while "More scheduled tasks" is open it is `align-items: start` and the Media library keeps its
  // natural height (no empty fill), then stretches again once closed.
  const pairBottoms = () => page.evaluate(() => {
    const pair = document.querySelector('.af-st-live-pair');
    if (!pair) return null;
    const children = [...pair.children].filter(el => (el as HTMLElement).checkVisibility());
    return children.map(el => el.getBoundingClientRect().bottom);
  });
  const expectEqualBottoms = async (state: string) => {
    const bottoms = await pairBottoms();
    expect(bottoms, `${state}: library/tasks pair`).not.toBeNull();
    expect(bottoms!.length, `${state}: pair has two panels`).toBe(2);
    expect(Math.abs(bottoms![0] - bottoms![1]), `${state}: pair bottoms match`).toBeLessThanOrEqual(1);
  };
  const pairOpenLayout = () => page.evaluate(() => {
    const pair = document.querySelector<HTMLElement>('.af-st-live-pair');
    if (!pair) return null;
    const panels = [...pair.children].filter(el => (el as HTMLElement).checkVisibility()) as HTMLElement[];
    if (panels.length !== 2) return null;
    const [library, tasks] = panels;
    const natural = (panel: HTMLElement) => {
      const cs = getComputedStyle(panel);
      const flow = [...panel.children].filter(el => {
        const pos = getComputedStyle(el).position;
        return (el as HTMLElement).checkVisibility() && pos !== 'absolute' && pos !== 'fixed';
      });
      const lastBottom = Math.max(...flow.map(el => el.getBoundingClientRect().bottom + (parseFloat(getComputedStyle(el).marginBottom) || 0)));
      return lastBottom + parseFloat(cs.paddingBottom) + parseFloat(cs.borderBottomWidth);
    };
    const lib = library.getBoundingClientRect();
    const tsk = tasks.getBoundingClientRect();
    return {
      alignItems: getComputedStyle(pair).alignItems,
      alignSelf: panels.map(panel => getComputedStyle(panel).alignSelf),
      libraryHasTasks: !!library.querySelector('.af-st-tasks-more'),
      topGap: Math.abs(lib.top - tsk.top),
      libraryBottom: lib.bottom,
      libraryNaturalBottom: natural(library),
      tasksBottom: tsk.bottom,
      tasksNaturalBottom: natural(tasks),
    };
  });

  await expectEqualBottoms('tasks closed');

  await moreSummary.click();
  await expect(moreDetails).toHaveJSProperty('open', true);
  await expect(tasksSection.locator('[data-task-key="CleanCache"]')).toBeVisible();
  await expect(failedChip).toBeVisible();
  const open = await pairOpenLayout();
  expect(open, 'tasks open: library/tasks pair with two panels').not.toBeNull();
  {
    expect(open!.alignItems, 'tasks open: pair is top-aligned').toMatch(/^(start|flex-start)$/);
    for (const [i, alignSelf] of open!.alignSelf.entries()) {
      expect(alignSelf, `tasks open: panel ${i + 1} is not stretched`).toMatch(/^(start|flex-start)$/);
    }
    expect(open!.libraryHasTasks, 'the first panel is the Media library').toBe(false);
    expect(open!.topGap, 'tasks open: panels share a top edge').toBeLessThanOrEqual(1);
    expect(
      Math.abs(open!.libraryBottom - open!.libraryNaturalBottom),
      'tasks open: Media library keeps its natural height (no empty fill)',
    ).toBeLessThanOrEqual(1);
    // INT-r6: which panel is taller while open depends on the fixture and width (seeded at 1440 the
    // library is), so check that neither panel is stretched to the other instead of their order.
    expect(
      Math.abs(open!.tasksBottom - open!.tasksNaturalBottom),
      'tasks open: Scheduled tasks keeps its natural height (neither panel drags the other down)',
    ).toBeLessThanOrEqual(1);
  }

  // First 5s poll tick advances running progress without collapsing the disclosure.
  taskProgress = 62;
  updatedAt = '2026-12-03T12:10:05Z';
  await page.clock.fastForward('00:06');
  await expect(trickplayRow.getByTestId('scheduled-task-progress')).toHaveText('62%');
  await expect(moreDetails).toHaveJSProperty('open', true);
  await expect(tasksSection.locator('[data-task-key="CleanCache"]')).toBeVisible();

  // Second 5s poll tick confirms stability across repeated progress updates.
  taskProgress = 78;
  updatedAt = '2026-12-03T12:10:10Z';
  await page.clock.fastForward('00:06');
  await expect(trickplayRow.getByTestId('scheduled-task-progress')).toHaveText('78%');
  await expect(moreDetails).toHaveJSProperty('open', true);
  await expect(tasksSection.locator('[data-task-key="CleanCache"]')).toBeVisible();

  // R6 D8: closing the disclosure restores the equal-height pair.
  await moreSummary.click();
  await expect(moreDetails).toHaveJSProperty('open', false);
  await expectEqualBottoms('tasks closed again');
});

test('Streaming Administration sticky sub-nav stays below the app header after scrolling', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');

  await page.locator('#streaming-tab-administration').click();
  await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();

  await page.evaluate(() => {
    const panel = document.querySelector('#streaming-tabpanel-administration');
    if (!panel) return;
    for (const details of panel.querySelectorAll('details')) {
      details.open = true;
    }
  });
  await expect(page.getByRole('button', { name: 'Save tracking policy', exact: true })).toBeVisible();
  // Programmatic bulk open at scrollTop=0 keeps the topmost open section selected (r2 A4.2 / r3 B4.4).
  const activeNav = page.locator('.af-st-admin-nav-item[aria-current="location"]');
  await expect(activeNav).toHaveCount(1);
  await expect(activeNav).toHaveText('Tracking policy');

  for (const viewport of [
    { width: 1920, height: 1080 },
    { width: 1280, height: 800 },
  ]) {
    await page.setViewportSize(viewport);
    const geometry = await page.evaluate(() => {
      const nav = document.querySelector('.af-st-admin-nav');
      const header = document.querySelector('header.af-header') || document.querySelector('header');
      const scroller =
        document.querySelector('main[data-scroller="main"]')
        || document.querySelector('#main-content')
        || document.scrollingElement;
      const policySection = document.querySelector('details[data-admin-section="policy"]');
      if (!nav || !header || !scroller) {
        return { found: false as const };
      }
      const maxScroll = Math.max(0, scroller.scrollHeight - scroller.clientHeight);
      const fallbackScroll = Math.min(Math.max(500, Math.floor(maxScroll * 0.45)), maxScroll);
      let targetScroll = fallbackScroll;
      if (policySection) {
        const scrollerRect = scroller.getBoundingClientRect();
        const policyRelBottom = policySection.getBoundingClientRect().bottom - scrollerRect.top + scroller.scrollTop;
        // INT-r6: put the policy bottom 24px above the landing band (r5: band 104, offset 80). R6 R4.11
        // moved the band to 72px, so the band is read from computed style, as adminSectionSelectedByScroll does.
        const firstSection = document.querySelector('details[data-admin-section]');
        const bandOffset = Math.round(
          (parseFloat(getComputedStyle(scroller).scrollPaddingTop) || 0)
          + (firstSection ? parseFloat(getComputedStyle(firstSection).scrollMarginTop) || 0 : 0),
        );
        targetScroll = Math.min(maxScroll, Math.max(200, Math.ceil(policyRelBottom - (bandOffset - 24))));
      }
      scroller.scrollTop = targetScroll;
      const headerRect = header.getBoundingClientRect();
      const navRect = nav.getBoundingClientRect();
      const firstItem = nav.querySelector('.af-st-admin-nav-item');
      const firstRect = firstItem ? firstItem.getBoundingClientRect() : navRect;
      const hitEl = document.elementFromPoint(
        firstRect.left + firstRect.width / 2,
        firstRect.top + firstRect.height / 2,
      );
      return {
        found: true as const,
        scrollTop: scroller.scrollTop,
        headerBottom: headerRect.bottom,
        navTop: navRect.top,
        firstTop: firstRect.top,
        firstBottom: firstRect.bottom,
        viewportHeight: window.innerHeight,
        firstItemClickable: Boolean(hitEl && nav.contains(hitEl)),
        position: getComputedStyle(nav).position,
        hasPolicySectionAttr: Boolean(policySection),
        atEnd: scroller.scrollTop > 0 && scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2,
      };
    });

    expect(geometry.found, `admin nav & header found at ${viewport.width}x${viewport.height}`).toBe(true);
    if (!geometry.found) continue;
    expect(geometry.scrollTop, `scrolled at ${viewport.width}x${viewport.height}`).toBeGreaterThanOrEqual(200);
    expect(geometry.position, `nav sticky at ${viewport.width}x${viewport.height}`).toBe('sticky');
    expect(
      geometry.navTop,
      `sub-nav top (${geometry.navTop}) >= header bottom (${geometry.headerBottom}) at ${viewport.width}x${viewport.height}`,
    ).toBeGreaterThanOrEqual(geometry.headerBottom - 0.5);
    expect(
      geometry.firstTop,
      `first nav item top >= header bottom at ${viewport.width}x${viewport.height}`,
    ).toBeGreaterThanOrEqual(geometry.headerBottom - 0.5);
    expect(geometry.firstBottom).toBeLessThanOrEqual(geometry.viewportHeight);
    // R6 R4.11 [S5]: the stuck sub-nav hangs about 16px under the app bar (r5: about 48px).
    expect(
      Math.abs(geometry.navTop - geometry.headerBottom - 16),
      `stuck sub-nav sits ${geometry.navTop - geometry.headerBottom}px under the bar at ${viewport.width}x${viewport.height}`,
    ).toBeLessThanOrEqual(2);
    expect(
      geometry.firstItemClickable,
      `first nav item not occluded by header at ${viewport.width}x${viewport.height}`,
    ).toBe(true);
    if (geometry.hasPolicySectionAttr) {
      // B4.4: scrolling Tracking policy above the sticky header advances aria-current="location" to User bindings.
      // R4 FC2: unless that scroll clamped at the scroller's end, where the lowest open section in view wins.
      await expect(activeNav).toHaveCount(1);
      if (geometry.atEnd) {
        await expect(activeNav).toHaveText(await page.evaluate(adminSectionSelectedByScroll));
      } else {
        await expect(activeNav).toHaveText('User bindings');
      }
    }
  }
});

// R4 A4.1 / FC2 (B4's rule, `resolve_active_section_from_visibility`): the sub-nav section the
// scroll position selects when no click pin holds. R5 R4.1 [INT1]: the band starts where a clicked
// section really lands, i.e. the main scroller's top plus its computed `scroll-padding-top` plus the
// section's computed `scroll-margin-top` (A4.2), and runs to the scroller's bottom. Normally the
// topmost open intersecting section wins; at the scroller's end the LOWEST one does. Runs in the page.
function adminSectionSelectedByScroll(): string {
  const scroller = document.querySelector('main[data-scroller="main"]') || document.scrollingElement;
  if (!scroller) return 'no scroller';
  const sections = [...document.querySelectorAll<HTMLDetailsElement>('details[data-admin-section]')];
  const labels = [...document.querySelectorAll('.af-st-admin-nav-item')].map(el => (el.textContent || '').trim());
  const scrollerRect = scroller === document.scrollingElement
    ? { top: 0, bottom: window.innerHeight }
    : scroller.getBoundingClientRect();
  const atEnd = scroller.scrollTop > 0 && scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2;
  const paddingTop = parseFloat(getComputedStyle(scroller).scrollPaddingTop) || 0;
  // As in B4's R4.1 code: `section_landing_offset` reads the scroller's `scroll-padding-top` and the
  // FIRST section's `scroll-margin-top`, and `section_observer_root_margin` rounds the sum to whole px.
  const marginTop = sections.length ? parseFloat(getComputedStyle(sections[0]).scrollMarginTop) || 0 : 0;
  const bandTop = scrollerRect.top + Math.round(paddingTop + marginTop);
  const inBand = sections
    .map((section, index) => ({ section, label: labels[index] }))
    .filter(({ section }) => {
      if (!section.open) return false;
      const rect = section.getBoundingClientRect();
      // Half a pixel of slack: the previous section's bottom edge may round onto the landing line.
      return rect.bottom > bandTop + 0.5 && rect.top < scrollerRect.bottom;
    });
  if (!inBand.length) return 'no open section in the band';
  return (atEnd ? inBand[inBand.length - 1] : inBand[0]).label;
}

// R4 A5.2 / A4.1 [O1, N6, FC2]: a sub-nav click PINS the clicked section. The section observer must
// not hand `aria-current="location"` back to an earlier, taller section after the programmatic scroll,
// even for the last sections, which cannot scroll to the top of the band. The pin ends with the next
// user scroll; at the scroller's end the LAST open intersecting section is current.
// R6 R2.3 [S7]: under 640px every live session card stacks "Started …" on its own left-aligned line
// under the position / buffer line, instead of right on some cards and wrapped left on others.
test('Streaming phone session cards stack the Started line consistently', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  const cards = page.getByTestId('live-session-card');
  await expect(cards.first()).toBeVisible();
  const metas = await page.locator('.af-st-prog-meta').evaluateAll(list => list
    .filter(el => (el as HTMLElement).checkVisibility())
    .map(el => {
      const started = el.querySelector<HTMLElement>('.af-st-prog-started');
      const first = el.firstElementChild?.getBoundingClientRect();
      const meta = el.getBoundingClientRect();
      const cs = getComputedStyle(el);
      const s = started?.getBoundingClientRect();
      return {
        direction: cs.flexDirection,
        hasStarted: !!started,
        startedLeftGap: s ? s.left - (meta.left + parseFloat(cs.paddingLeft)) : null,
        startedBelow: s && first && started !== el.firstElementChild ? s.top >= first.bottom - 0.5 : null,
      };
    }));
  const withStarted = metas.filter(m => m.hasStarted);
  expect(withStarted.length, 'cards with a Started line').toBeGreaterThan(0);
  for (const meta of withStarted) {
    expect(meta.direction, 'the progress meta stacks').toBe('column');
    expect(Math.abs(meta.startedLeftGap!), '"Started …" starts at the left edge').toBeLessThanOrEqual(0.5);
    if (meta.startedBelow !== null) expect(meta.startedBelow, '"Started …" sits under the position line').toBe(true);
  }
});

test('Streaming Administration phone sub-nav sits in the page gutter at 390px', async ({ page }) => {
  // Issue #20: phone sub-nav scrolls horizontally on a single line inside the 16px page gutters
  // with scroll-padding-inline and no edge fade mask.
  await page.setViewportSize({ width: 390, height: 844 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-administration').click();
  const nav = page.locator('#streaming-tabpanel-administration nav.af-st-admin-nav');
  await expect(nav).toBeVisible();
  const strip = await nav.evaluate(el => {
    const r = el.getBoundingClientRect();
    const first = el.querySelector('.af-st-admin-nav-item')?.getBoundingClientRect();
    return { left: r.left, right: r.right, firstLeft: first?.left ?? null, scrolls: el.scrollWidth > el.clientWidth + 0.5, vw: document.documentElement.clientWidth };
  });
  expect(Math.abs(strip.left - 16), 'the sub-nav starts on the 16px gutter').toBeLessThanOrEqual(1);
  expect(Math.abs(strip.vw - 16 - strip.right), 'the sub-nav ends on the 16px gutter').toBeLessThanOrEqual(1);
  expect(strip.firstLeft, 'first sub-nav item').not.toBeNull();
  expect(Math.abs(strip.firstLeft! - 16), 'the first item starts on the gutter').toBeLessThanOrEqual(1);
  expect(strip.scrolls, 'the phone sub-nav scrolls horizontally on one row').toBe(true);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth), 'no page overflow').toBe(true);
});

test('Streaming Administration sub-nav click pins the clicked section, including the last one', async ({ page }) => {
  // B4's suggested spec (b) shape: all five sections open at 1920x1080.
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');

  await page.locator('#streaming-tab-administration').click();
  await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
  await page.evaluate(() => {
    const panel = document.querySelector('#streaming-tabpanel-administration');
    if (!panel) return;
    for (const details of panel.querySelectorAll('details')) {
      details.open = true;
    }
  });
  await expect(page.getByRole('button', { name: 'Save tracking policy', exact: true })).toBeVisible();

  // R4 B4.8: in the bindings table only the opaque Provider user ID is set in mono; the AF user and
  // Server ID read as 13px sans.
  const bindingFonts = await page.evaluate(() => {
    const row = [...document.querySelectorAll('[data-admin-section="bindings"] table tbody tr')]
      .find(tr => (tr.textContent || '').includes('jf-maya'));
    if (!row) return null;
    return [...row.querySelectorAll('td')].slice(0, 4).map(td => {
      const style = getComputedStyle(td);
      return { text: (td.textContent || '').trim(), mono: /mono/i.test(style.fontFamily), size: style.fontSize };
    });
  });
  expect(bindingFonts, 'User bindings row for jf-maya').not.toBeNull();
  expect(bindingFonts!.map(cell => cell.mono), 'mono only on Provider user ID').toEqual([false, false, false, true]);
  expect(bindingFonts![0].size).toBe('13px');
  expect(bindingFonts![2].size).toBe('13px');

  const nav = page.locator('nav.af-st-admin-nav');
  const activeNav = nav.locator('.af-st-admin-nav-item[aria-current="location"]');
  await expect(activeNav).toHaveText('Tracking policy');

  const scrollTop = () => page.evaluate(() => {
    const scroller = document.querySelector('main[data-scroller="main"]') || document.scrollingElement;
    return scroller ? scroller.scrollTop : 0;
  });
  const waitForScrollToSettle = async () => {
    let previous = -1;
    await expect.poll(async () => {
      const current = await scrollTop();
      const settled = current === previous;
      previous = current;
      return settled;
    }, { intervals: [250], timeout: 10_000 }).toBe(true);
  };

  // The last two sections sit near the page bottom, where the topmost visible open section used to win.
  for (const label of ['Reconciliation', 'Archive and restore', 'Import events', 'User bindings']) {
    await nav.getByRole('button', { name: label, exact: true }).click();
    await waitForScrollToSettle();
    await expect(activeNav).toHaveCount(1);
    await expect(activeNav, `${label} is current right after the click`).toHaveText(label);
    // Late observer callbacks after the smooth scroll must not override the pin.
    await page.waitForTimeout(600);
    await expect(activeNav, `${label} stays pinned after the scroll settles`).toHaveText(label);
  }

  // Pin "Reconciliation" again, then end the pin with a real user scroll to the scroller's end:
  // the last open intersecting section is current there (FC2).
  await nav.getByRole('button', { name: 'Reconciliation', exact: true }).click();
  await waitForScrollToSettle();
  await expect(activeNav).toHaveText('Reconciliation');
  const content = page.locator('#streaming-tabpanel-administration .af-st-admin-content');
  const box = await content.boundingBox();
  expect(box).not.toBeNull();
  await page.mouse.move(box!.x + box!.width / 2, 600);
  await page.mouse.wheel(0, 99999);
  await waitForScrollToSettle();
  const atEnd = await page.evaluate(() => {
    const scroller = document.querySelector('main[data-scroller="main"]') || document.scrollingElement;
    return scroller ? scroller.scrollHeight - scroller.clientHeight - scroller.scrollTop <= 1 : false;
  });
  expect(atEnd, 'the user scroll reached the end of the scroller').toBe(true);
  // At the end, the lowest open intersecting section is current: Reconciliation, the last section.
  expect(await page.evaluate(adminSectionSelectedByScroll)).toBe('Reconciliation');
  await expect(activeNav).toHaveText('Reconciliation');

  // A user scroll up releases the pin: the tracker follows the content again, i.e. the current item is
  // the topmost open section that intersects the band below the sticky header (whose top is the
  // sections' computed `scroll-margin-top`, A4.2).
  const pinnedLabel = 'Archive and restore';
  await nav.getByRole('button', { name: pinnedLabel, exact: true }).click();
  await waitForScrollToSettle();
  await expect(activeNav).toHaveText(pinnedLabel);
  await page.mouse.move(box!.x + box!.width / 2, 600);
  await page.mouse.wheel(0, -400);
  await waitForScrollToSettle();
  const expected = await page.evaluate(adminSectionSelectedByScroll);
  // Scrolling up 400px from the pinned section brings an earlier section into the band.
  expect(expected, 'the user scroll moved the band to an earlier section').not.toBe(pinnedLabel);
  expect(
    ['Tracking policy', 'User bindings', 'Import events', 'Archive and restore', 'Reconciliation'],
    'an open section is in the band after the user scroll',
  ).toContain(expected);
  await expect(activeNav, 'after a user scroll the highlight follows the content again').toHaveText(expected);

  // R5.4 [INT1] / R4.1: the pin is released by the first `scroll` event that is not the click's own
  // programmatic scroll, however it was caused. Dragging the scrollbar or clicking its track sends no
  // wheel, touch or key event, so this case scrolls the scroller from script, back to the top.
  await nav.getByRole('button', { name: pinnedLabel, exact: true }).click();
  await waitForScrollToSettle();
  // Past the settling window (`scrollend`, or the ~150ms scroll-idle fallback).
  await page.waitForTimeout(600);
  await expect(activeNav).toHaveText(pinnedLabel);
  const pinnedScrollTop = await scrollTop();
  expect(pinnedScrollTop, 'the click scrolled away from the top').toBeGreaterThan(0);
  await page.evaluate(() => {
    const scroller = document.querySelector('main[data-scroller="main"]') || document.scrollingElement;
    if (scroller) scroller.scrollTop = 0;
  });
  await waitForScrollToSettle();
  expect(await scrollTop(), 'the programmatic scroll reached the top').toBe(0);
  const releasedPick = await page.evaluate(adminSectionSelectedByScroll);
  expect(releasedPick, 'at the top the band holds the first section').toBe('Tracking policy');
  await expect(activeNav, 'a non-wheel scroll released the pin').toHaveText(releasedPick);
  await page.waitForTimeout(600);
  await expect(activeNav, 'the pin stays released after late observer callbacks').toHaveText(releasedPick);
});

for (const locale of ['en', 'de'] as const) {
  test(`Streaming comboboxes and buttons obey WCAG 2.5.3 label-in-name in ${locale}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale });
    await page.goto('/?tab=streaming');

    await expect(page.locator('#streaming-tab-administration')).toHaveText(
      locale === 'de' ? 'Verwaltung' : 'Administration',
    );
    await expect(page.getByTestId('live-session-card')).toHaveCount(3);

    const auditLabelInName = async (surface: string) => {
      const result = await page.evaluate(() => {
        const norm = (value: string) => value.replace(/\s+/g, ' ').trim().toLowerCase();
        const hasWordChar = (value: string) => /[\p{L}\p{N}]/u.test(value);
        const isVisuallyHidden = (el: Element) => {
          const style = getComputedStyle(el);
          if (style.display === 'none' || style.visibility === 'hidden' || parseFloat(style.opacity) === 0) {
            return true;
          }
          if (el.classList.contains('sr-only')) return true;
          const rect = el.getBoundingClientRect();
          if (rect.width <= 1 && rect.height <= 1 && style.overflow === 'hidden') return true;
          if (style.clipPath && /inset\(\s*50%/i.test(style.clipPath)) return true;
          return false;
        };
        const collectText = (
          node: Node,
          opts: { skipEl?: Element; includeAriaHiddenWords: boolean; includeSrOnly: boolean },
        ): string => {
          if (node.nodeType === Node.TEXT_NODE) {
            return node.textContent || '';
          }
          if (node.nodeType !== Node.ELEMENT_NODE) return '';
          const el = node as Element;
          if (opts.skipEl && (el === opts.skipEl || el.contains(opts.skipEl))) {
            if (el === opts.skipEl) return '';
          }
          if (el.tagName.toLowerCase() === 'svg') return '';
          const style = getComputedStyle(el);
          if (style.display === 'none' || style.visibility === 'hidden') return '';
          const srOnly = isVisuallyHidden(el);
          if (srOnly && !opts.includeSrOnly) return '';
          const ariaHidden = el.getAttribute('aria-hidden') === 'true';
          if (ariaHidden) {
            if (!opts.includeAriaHiddenWords) return '';
            const raw = (el.textContent || '').trim();
            if (!hasWordChar(raw)) return '';
          }
          let out = '';
          for (const child of el.childNodes) {
            out += collectText(child, opts);
          }
          return out;
        };
        const visibleElement = (el: Element) => {
          if (!el.checkVisibility({ checkOpacity: true, visibilityProperty: true })) return false;
          const rect = el.getBoundingClientRect();
          return rect.width > 0 && rect.height > 0;
        };
        const computeAccessibleName = (el: Element): string => {
          const labelledBy = el.getAttribute('aria-labelledby');
          if (labelledBy) {
            const parts = labelledBy
              .trim()
              .split(/\s+/)
              .map(id => document.getElementById(id))
              .filter((ref): ref is HTMLElement => Boolean(ref))
              .map(ref => collectText(ref, { skipEl: el, includeAriaHiddenWords: false, includeSrOnly: true }).trim())
              .filter(Boolean);
            if (parts.length > 0) return parts.join(' ');
          }
          const ariaLabel = el.getAttribute('aria-label');
          if (ariaLabel && ariaLabel.trim()) return ariaLabel.trim();
          if (el instanceof HTMLSelectElement) {
            const labels = el.labels ? Array.from(el.labels) : [];
            const enclosing = el.closest('label');
            if (enclosing && !labels.includes(enclosing)) labels.push(enclosing);
            return labels
              .map(label => collectText(label, { skipEl: el, includeAriaHiddenWords: false, includeSrOnly: true }).trim())
              .filter(Boolean)
              .join(' ');
          }
          return collectText(el, { includeAriaHiddenWords: false, includeSrOnly: true }).trim();
        };

        const roots: Element[] = [];
        const streamingRoot = document.querySelector('section.af-streaming');
        if (streamingRoot) roots.push(streamingRoot);
        for (const dialog of document.querySelectorAll('dialog[open]')) {
          if (!roots.some(root => root.contains(dialog))) roots.push(dialog);
        }

        const violations: Array<{ tag: string; cls: string; visible: string; ariaLabel: string; name: string; why: string }> = [];
        const seen = new Set<Element>();
        let checked = 0;

        for (const root of roots) {
          for (const el of root.querySelectorAll('select, [role="combobox"], button, [role="button"]')) {
            if (seen.has(el)) continue;
            seen.add(el);
            if (!visibleElement(el)) continue;
            checked += 1;

            const isCombobox = el.tagName.toLowerCase() === 'select' || el.getAttribute('role') === 'combobox';
            let visibleLabel = '';
            if (isCombobox) {
              const labels: Element[] = [];
              if (el instanceof HTMLSelectElement && el.labels) {
                labels.push(...Array.from(el.labels));
              }
              const enclosing = el.closest('label');
              if (enclosing && !labels.includes(enclosing)) labels.push(enclosing);
              visibleLabel = labels
                .map(label => collectText(label, { skipEl: el, includeAriaHiddenWords: true, includeSrOnly: false }).trim())
                .filter(Boolean)
                .join(' ');
            } else {
              visibleLabel = collectText(el, { includeAriaHiddenWords: true, includeSrOnly: false }).trim();
            }

            const normVisible = norm(visibleLabel);
            if (!normVisible || !hasWordChar(normVisible)) continue;

            const ariaLabel = (el.getAttribute('aria-label') || '').trim();
            const accessibleName = computeAccessibleName(el);
            const normAria = norm(ariaLabel);
            const normName = norm(accessibleName);

            if (isCombobox && ariaLabel && normAria !== normVisible) {
              violations.push({
                tag: el.tagName.toLowerCase(),
                cls: (el.getAttribute('class') || '').slice(0, 80),
                visible: visibleLabel,
                ariaLabel,
                name: accessibleName,
                why: 'combobox aria-label differs from visible label',
              });
              continue;
            }
            if (ariaLabel && !normAria.includes(normVisible)) {
              violations.push({
                tag: el.tagName.toLowerCase(),
                cls: (el.getAttribute('class') || '').slice(0, 80),
                visible: visibleLabel,
                ariaLabel,
                name: accessibleName,
                why: 'aria-label does not contain visible text (WCAG 2.5.3)',
              });
              continue;
            }
            if (!normName.includes(normVisible)) {
              violations.push({
                tag: el.tagName.toLowerCase(),
                cls: (el.getAttribute('class') || '').slice(0, 80),
                visible: visibleLabel,
                ariaLabel,
                name: accessibleName,
                why: 'accessible name does not contain visible text (WCAG 2.5.3)',
              });
            }
          }
        }
        return { checked, violations };
      });

      expect(result.checked, `${locale} ${surface} checked controls`).toBeGreaterThan(0);
      expect(result.violations, `${locale} ${surface} label-in-name violations`).toEqual([]);
    };

    // 1. Populated Live tab (with Provider connections and More scheduled tasks expanded).
    await page.evaluate(() => {
      const panel = document.querySelector('#streaming-tabpanel-live');
      if (!panel) return;
      for (const details of panel.querySelectorAll('details')) {
        details.open = true;
      }
    });
    await auditLabelInName('live');

    // 2. Playback session details drawer (includes Pause/Resume/Stop and Send).
    const signalCard = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' }).first();
    await signalCard.locator('button').first().click();
    const drawer = page.locator('dialog[open]').first();
    await expect(drawer).toBeVisible();
    await auditLabelInName('drawer');
    await page.keyboard.press('Escape');
    await expect(drawer).toBeHidden();

    // 3. Populated History tab (with Advanced archive filters expanded).
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
    await page.evaluate(() => {
      const panel = document.querySelector('#streaming-tabpanel-history');
      if (!panel) return;
      for (const details of panel.querySelectorAll('details')) {
        details.open = true;
      }
    });
    await auditLabelInName('history');

    // A5.4: verify browser-computed exact accessible names on implicit-label selects
    // (catches any Chromium selected-option text leak into the combobox name).
    const historyPanel = page.locator('#streaming-tabpanel-history');
    const toolbarNames = locale === 'de'
      ? ['Datumsfenster', 'Serveranbieter', 'Medientyp']
      : ['Date window', 'Server provider', 'Media type'];
    const toolbarSelects = historyPanel.locator('.af-st-history-toolbar select');
    await expect(toolbarSelects).toHaveCount(toolbarNames.length);
    for (let i = 0; i < toolbarNames.length; i += 1) {
      await expect(toolbarSelects.nth(i)).toHaveAccessibleName(toolbarNames[i]);
    }

    const advancedNames = locale === 'de'
      ? ['Wiedergabeart', 'Beweis-Provenienz', 'Datumsreihenfolge', 'Seitengröße']
      : ['Play method', 'Evidence provenance', 'Date ordering', 'Page size'];
    const advancedSelects = historyPanel.locator('.af-st-advanced-grid select');
    await expect(advancedSelects).toHaveCount(advancedNames.length);
    for (let i = 0; i < advancedNames.length; i += 1) {
      await expect(advancedSelects.nth(i)).toHaveAccessibleName(advancedNames[i]);
    }

    const rollupSelect = historyPanel.locator('.af-st-history-analytics select').first();
    await expect(rollupSelect).toBeVisible();
    await expect(rollupSelect).toHaveAccessibleName(
      locale === 'de' ? 'Gruppierung' : 'Rollup',
    );

    const estimateWindowSelect = historyPanel.locator('.af-st-imported select').first();
    await expect(estimateWindowSelect).toBeVisible();
    await expect(estimateWindowSelect).toHaveAccessibleName(
      locale === 'de' ? 'Schätzungsfenster' : 'Estimate window',
    );

    // 4. Populated Administration tab (with all 5 sections expanded).
    await page.locator('#streaming-tab-administration').click();
    await expect(page.locator('#streaming-tabpanel-administration .af-st-admin-nav')).toBeVisible();
    await page.evaluate(() => {
      const panel = document.querySelector('#streaming-tabpanel-administration');
      if (!panel) return;
      for (const details of panel.querySelectorAll('details')) {
        details.open = true;
      }
    });
    await auditLabelInName('administration');
  });
}

test('Streaming light-theme Provider connections dots render bad and muted tones instead of green', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'light' });
  await page.goto('/?tab=streaming');

  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();

  const providersSummary = page.locator('summary').filter({ hasText: 'Provider connections' }).first();
  await expect(providersSummary).toBeVisible();
  await providersSummary.click();
  const providersDetails = providersSummary.locator('..');

  const okDot = providersDetails.locator('.af-v2-dot[data-tone="ok"]').first();
  const badDot = providersDetails.locator('.af-v2-dot[data-tone="bad"]').first();
  const mutedDot = providersDetails.locator('.af-v2-dot[data-tone="muted"]').first();
  await expect(okDot).toBeVisible();
  await expect(badDot).toBeVisible();
  await expect(mutedDot).toBeVisible();

  const colors = await page.evaluate(() => {
    const root = document.querySelector('section.af-streaming[data-ui="v2"]');
    const details = Array.from(document.querySelectorAll('summary'))
      .find(el => (el.textContent || '').includes('Provider connections'))
      ?.closest('details');
    if (!root || !details) return null;

    const hexToRgb = (raw: string): string => {
      const trimmed = raw.trim();
      const m = trimmed.match(/^#([0-9a-f]{6})$/i);
      if (!m) return trimmed;
      const n = Number.parseInt(m[1], 16);
      return `rgb(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255})`;
    };
    const rootStyle = getComputedStyle(root);
    const readVar = (name: string) => hexToRgb(rootStyle.getPropertyValue(name));
    const readDot = (tone: string) => {
      const el = details.querySelector(`.af-v2-dot[data-tone="${tone}"]`);
      return el ? getComputedStyle(el).backgroundColor : '';
    };

    return {
      ok: readDot('ok'),
      bad: readDot('bad'),
      muted: readDot('muted'),
      tokens: {
        statusOk: readVar('--af-status-ok'),
        fillOk: readVar('--af-v2-fill-ok'),
        statusBad: readVar('--af-status-bad'),
        fillBad: readVar('--af-v2-fill-bad'),
        fgMuted: readVar('--af-fg-muted'),
        fillMuted: readVar('--af-v2-fill-muted'),
      },
    };
  });

  expect(colors).not.toBeNull();
  if (!colors) return;

  const okTargets = [colors.tokens.statusOk, colors.tokens.fillOk].filter(Boolean);
  const badTargets = [colors.tokens.statusBad, colors.tokens.fillBad].filter(Boolean);
  const mutedTargets = [colors.tokens.fgMuted, colors.tokens.fillMuted].filter(Boolean);

  expect(okTargets, `light ok dot (${colors.ok}) should match ok token`).toContain(colors.ok);
  expect(badTargets, `light bad dot (${colors.bad}) should match bad token, not green (${colors.ok})`).toContain(colors.bad);
  expect(mutedTargets, `light muted dot (${colors.muted}) should match muted token, not green (${colors.ok})`).toContain(colors.muted);
  expect(colors.bad).not.toBe(colors.ok);
  expect(colors.muted).not.toBe(colors.ok);
  expect(colors.muted).not.toBe(colors.bad);
});

// R6 R5.2 [P6 / R3.5]: a connected provider row keeps its green dot and shows "Connected" as faint
// text, not a second green chip; every other state keeps its tone chip, as the error callout does.
test('Streaming provider rows show a quiet Connected label and tone chips only for other states', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  const providersSummary = page.locator('summary').filter({ hasText: 'Provider connections' }).first();
  await expect(providersSummary).toBeVisible();
  await providersSummary.click();
  const rowsBox = providersSummary.locator('..').locator('.af-st-provider-rows');
  const rows = rowsBox.locator('section.af-st-provider-row');
  await expect(rows.first()).toBeVisible();
  const statuses = await rows.evaluateAll(list => list.map(row => {
    const status = row.querySelector<HTMLElement>('.af-st-provider-head .af-st-provider-status');
    return {
      name: (row.querySelector('h3')?.textContent || '').trim(),
      dot: row.querySelector('.af-v2-dot')?.getAttribute('data-tone') ?? null,
      text: (status?.textContent || '').trim(),
      quiet: status?.classList.contains('af-st-provider-status--quiet') ?? false,
      chip: status?.classList.contains('af-v2-chip') ?? false,
      tone: status?.getAttribute('data-tone') ?? null,
    };
  }));
  const connected = statuses.filter(s => s.dot === 'ok');
  const others = statuses.filter(s => s.dot !== 'ok');
  expect(connected.length, 'the fixture has a connected provider').toBeGreaterThan(0);
  expect(others.some(s => s.dot === 'bad'), 'the fixture has a failing provider').toBe(true);
  for (const s of connected) {
    expect(s, `${s.name}: quiet "Connected" text with no chip or tone`).toMatchObject({ text: 'Connected', quiet: true, chip: false, tone: null });
  }
  for (const s of others) {
    expect(s.quiet, `${s.name}: a non-OK status is not quiet`).toBe(false);
    expect(s.chip, `${s.name}: a non-OK status keeps its chip`).toBe(true);
    if (s.dot === 'bad') expect(s.tone, `${s.name}: a failing provider keeps its bad chip`).toBe('bad');
  }
  await expect(rowsBox.locator('.af-v2-chip[data-tone="ok"]'), 'no green status chip beside the green dot').toHaveCount(0);
});

// R4 A5.3 [N1, N2, FC1]: a prior-year "Started" timestamp ("May 28, 2025, 12:48 AM", the widest
// en value B4 measured) and the localized play-method chip ("Transmisión directa", "Direkter Stream") must stay inside their
// own History columns. Round 3 let the Started text paint over Media title under
// `table-layout: fixed`. UTC pins the two-digit "12:48 AM" form, the widest en time of day.
test.describe('Streaming History cells stay inside their columns', () => {
  test.use({ timezoneId: 'UTC' });

  // R5.2 [O1]: zh joins en, de and es, and the phone width 390 joins 1024 and 1440. Every visible
  // `td.truncate` (and every `.truncate` inside one) must show its whole value: the DataGrid's
  // `truncate` is a safety net, and the column widths keep it from ever cutting text. de
  // "1Std. 44Min." and zh durations in Watched were cut at every width in r4. r7 R1.1: de/dk/es/fr
  // durations put a no-break space between number and unit ("1 Std. 44 Min."), and Watched is 128px.
  // R8 R5.2 [FC7-2, R4.2]: fr and dk join at 1024 and 1440 (their phone Started width is not pinned),
  // and no visible `th` label is cut at any width: r7's correct "Play method" translations
  // (es 139px, fr 110px, dk 106px) overran the 104px header until R4.2 gave the column its own
  // short key, `Streaming.playMethodColumn` (the filter label and the Live KPI keep "Play method").
  for (const locale of ['en', 'de', 'zh', 'es', 'fr', 'dk'] as const) {
    for (const width of [390, 1024, 1440] as const) {
      if (width === 390 && (locale === 'fr' || locale === 'dk')) continue;
      test(`Started and play-method cells do not overflow or truncate in ${locale} at ${width}px`, async ({ page }) => {
        await page.setViewportSize({ width, height: 900 });
        await setupSeededStreamingAudit(page, { theme: 'dark', locale });
        await page.goto('/?tab=streaming');
        await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
        await page.locator('#streaming-tab-history').click();
        const grid = page.locator('#streaming-tabpanel-history [role="grid"]');
        await expect(grid).toBeVisible();
        const started = grid.locator('td[data-grid-col="startedAt"]');
        await expect(started).toHaveCount(3);
        // The prior-year row really renders the year-inclusive format.
        await expect(started.filter({ hasText: String(PRIOR_YEAR_HISTORY_YEAR) })).toHaveCount(1);
        await expect(grid.locator('td[data-grid-col="playMethod"] .af-grid-label')).toHaveCount(3);

        const result = await page.evaluate(() => {
          const problems: string[] = [];
          const grid = document.querySelector('#streaming-tabpanel-history [role="grid"]');
          if (!grid) return { problems: ['History grid missing'], truncated: [], checkedStarted: 0, checkedChips: 0, truncateKeys: [], startedWidth: 0 };
          const shown = (el: Element) => {
            const rect = el.getBoundingClientRect();
            return el.checkVisibility() && rect.width > 0 && rect.height > 0;
          };
          const text = (el: Element) => (el.textContent || '').replace(/\s+/g, ' ').trim();
          let checkedStarted = 0;
          let checkedChips = 0;
          const truncated: string[] = [];
          const truncateKeys = new Set<string>();
          // Media title and Series may ellipsize by design (R4.4: a long title such as "Midnight
          // Nocturne (Live at Kestrel Hall)" does at 1024); every other visible column must fit.
          const mayEllipsize = new Set(['itemName', 'seriesName']);
          let startedWidth = 0;
          for (const td of grid.querySelectorAll<HTMLElement>('td[data-grid-col]')) {
            // Collapsed tier columns keep their DOM but report a meaningless scrollWidth.
            if (!shown(td) || getComputedStyle(td).visibility === 'collapse') continue;
            const key = td.dataset.gridCol;
            const cell = td.getBoundingClientRect();
            if (key === 'startedAt') startedWidth = Math.max(startedWidth, cell.width);
            // R5.2: no visible truncating cell, or truncating element inside it, may cut its text.
            if (td.classList.contains('truncate') && !mayEllipsize.has(key || '')) {
              truncateKeys.add(key || '');
              if (td.scrollWidth > td.clientWidth) {
                truncated.push(`${key} "${text(td)}": td scrollWidth ${td.scrollWidth} > clientWidth ${td.clientWidth}`);
              }
            }
            for (const inner of td.querySelectorAll<HTMLElement>('.truncate')) {
              if (!shown(inner) || mayEllipsize.has(key || '')) continue;
              if (inner.scrollWidth > inner.clientWidth) {
                truncated.push(`${key} "${text(td)}": ${inner.tagName.toLowerCase()}.truncate scrollWidth ${inner.scrollWidth} > clientWidth ${inner.clientWidth}`);
              }
            }
            // Nothing a cell holds may paint beyond its own box into a neighbour.
            for (const child of td.querySelectorAll('*')) {
              if (child instanceof SVGElement || !shown(child)) continue;
              const rect = child.getBoundingClientRect();
              if (rect.left < cell.left - 0.5 || rect.right > cell.right + 0.5) {
                problems.push(`${key} "${text(td)}": ${child.tagName.toLowerCase()} spans ${rect.left.toFixed(1)}–${rect.right.toFixed(1)}, cell ${cell.left.toFixed(1)}–${cell.right.toFixed(1)}`);
                break;
              }
            }
            if (key === 'startedAt') {
              checkedStarted += 1;
              if (td.scrollWidth > td.clientWidth) {
                problems.push(`startedAt "${text(td)}": scrollWidth ${td.scrollWidth} > clientWidth ${td.clientWidth}`);
              }
              // The width must make truncation not happen in practice (A4.0).
              for (const span of td.querySelectorAll<HTMLElement>('.truncate')) {
                if (span.scrollWidth > span.clientWidth) {
                  problems.push(`startedAt "${text(td)}": text truncated (${span.scrollWidth} > ${span.clientWidth})`);
                }
              }
            }
            if (key === 'playMethod') {
              const chip = td.querySelector<HTMLElement>('.af-grid-label');
              if (!chip) continue;
              checkedChips += 1;
              const style = getComputedStyle(td);
              const contentRight = cell.right - parseFloat(style.paddingRight) - parseFloat(style.borderRightWidth);
              const rect = chip.getBoundingClientRect();
              if (rect.right > contentRight + 0.5) {
                problems.push(`playMethod chip "${text(chip)}" ends at ${rect.right.toFixed(1)}, past the cell content edge ${contentRight.toFixed(1)}`);
              }
              if (chip.scrollWidth > chip.clientWidth) {
                problems.push(`playMethod chip "${text(chip)}" is cut short (${chip.scrollWidth} > ${chip.clientWidth})`);
              }
            }
          }
          return { problems, truncated, checkedStarted, checkedChips, truncateKeys: [...truncateKeys].sort(), startedWidth };
        });
        // R8 R5.2 [R4.2]: every visible header label shows whole, and its sort arrow stays inside the
        // header cell. The th is `overflow: hidden; text-overflow: ellipsis` and its label is a
        // `span.truncate` inside the sort button, so either can cut it. The arrow is absolutely
        // placed at the end of the th's padding by design (`.af-grid-sort`), so it is checked
        // against the th's border box, not its content box. The phone tier (390) passes the same
        // check: its headers may wrap to two lines, but none is cut.
        {
          const headers = await page.evaluate(() => {
            const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-table-panel');
            if (!panel) return null;
            return [...panel.querySelectorAll<HTMLElement>('thead th[data-grid-col]')]
              .filter(th => th.checkVisibility({ visibilityProperty: true })
                && getComputedStyle(th).visibility !== 'collapse'
                && th.getBoundingClientRect().width > 0)
              .map(th => {
                const label = th.querySelector<HTMLElement>('button > .truncate');
                const arrow = th.querySelector<HTMLElement>('.af-grid-sort');
                const cell = th.getBoundingClientRect();
                const arrowBox = arrow?.getBoundingClientRect();
                return {
                  key: th.dataset.gridCol || '',
                  text: (label?.textContent || th.textContent || '').trim(),
                  hasLabel: !!label,
                  thCut: th.scrollWidth > th.clientWidth + 0.5,
                  labelCut: !!label && label.scrollWidth > label.clientWidth + 0.5,
                  arrowOut: !!arrowBox && (arrowBox.right > cell.right + 0.5 || arrowBox.left < cell.left - 0.5),
                  width: Math.round(cell.width * 10) / 10,
                };
              });
          });
          expect(headers, `${locale} ${width}px History headers`).not.toBeNull();
          expect(headers!.map(h => h.key), `${locale} ${width}px Play method header is visible`).toContain('playMethod');
          // The short header key is in every catalog (a missing key renders the raw key).
          expect(headers!.find(h => h.key === 'playMethod')!.text, `${locale} Play method header text`).toBe(PLAY_METHOD_HEADER[locale]);
          const cutHeaders = headers!
            .filter(h => !h.hasLabel || h.thCut || h.labelCut || h.arrowOut)
            .map(h => `${h.key} "${h.text}" (${h.width}px):${h.hasLabel ? '' : ' no label span'}${h.thCut ? ' th cut' : ''}${h.labelCut ? ' label cut' : ''}${h.arrowOut ? ' sort arrow outside the cell' : ''}`);
          expect(cutHeaders, `${locale} ${width}px History header labels cut short`).toEqual([]);
        }
        expect(result.checkedStarted, `${locale} ${width}px Started cells checked`).toBe(3);
        expect(result.checkedChips, `${locale} ${width}px play-method chips checked`).toBe(3);
        expect(result.problems, `${locale} ${width}px History cell overflow`).toEqual([]);
        expect(result.truncated, `${locale} ${width}px History cells cut short by truncate`).toEqual([]);
        // R4.0 / R4.4: Started is 196px wide. R7 R4.1: in the phone tier (panel <=640px) it is 117px
        // (de 121, zh 134): the date over the time, sized to the widest year-row date line.
        const startedTarget = width === 390 ? ({ de: 121, zh: 134 } as Record<string, number>)[locale] ?? 117 : 196;
        expect(Math.abs(result.startedWidth - startedTarget), `${locale} ${width}px Started width ${result.startedWidth}`).toBeLessThanOrEqual(1);

        // R4 B4.1 / R5 R4.0: low-priority columns drop out as the table PANEL narrows (a container
        // query, so the sidebar state does not matter). Dropped columns stay in the DOM with
        // `visibility: collapse` and zero width; Started, Media title, Viewer, Play method and
        // Watched always show. Tiers re-derived at 13px (r7 R1.1: Watched 128, Started 196, Play method 128),
        // panel content width: >=1378 all ten; <1378 no Evidence or Policy; <1102 no Series;
        // <952 no Provider; <856 no Media type. R6 R4.1: <744 no Viewer; <476 no Watched, so a
        // 390px phone (358px panel) shows Started, Media title and Play method without scrolling.
        const layout = await page.evaluate(() => {
          const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-table-panel');
          const gridEl = panel?.querySelector<HTMLElement>('.af-grid');
          if (!panel || !gridEl) return null;
          // The first text under the grid: the DataGrid's own row-count line or the table foot.
          const countLine = panel.querySelector<HTMLElement>(':scope > div > p');
          const foot = panel.querySelector<HTMLElement>(':scope > .af-st-table-foot');
          const below = [countLine, foot]
            .filter((el): el is HTMLElement => !!el && el.checkVisibility() && el.getBoundingClientRect().height > 0)
            .map(el => el.getBoundingClientRect().top + parseFloat(getComputedStyle(el).paddingTop));
          if (!below.length || !foot) return null;
          const countRect = countLine?.checkVisibility() ? countLine.getBoundingClientRect() : null;
          const footRect = foot.getBoundingClientRect();
          // "Page n" starts the foot's "Page n · As of …" meta.
          const indicator = foot.querySelector<HTMLElement>('.af-st-page-indicator') ?? foot;
          const shownKeys = [...panel.querySelectorAll<HTMLElement>('th[data-grid-col]')]
            .filter(th => th.checkVisibility({ visibilityProperty: true }) && th.getBoundingClientRect().width > 0)
            .map(th => th.dataset.gridCol || '');
          // R6 R4.1 [P4, S6]: the Started chevron leads the cell in a fixed slot, so it has one x on
          // every row, before the date.
          const chevrons = [...panel.querySelectorAll<HTMLElement>('td[data-grid-col="startedAt"] button.af-grid-detail')]
            .map(btn => {
              const chev = btn.querySelector<HTMLElement>(':scope > span[aria-hidden="true"]');
              const date = btn.querySelector<HTMLElement>(':scope > .truncate');
              return chev && date ? { chevLeft: chev.getBoundingClientRect().left, chevRight: chev.getBoundingClientRect().right, dateLeft: date.getBoundingClientRect().left } : null;
            });
          return {
            panelWidth: panel.clientWidth,
            shownKeys,
            chevrons,
            gridOverflow: gridEl.scrollWidth - gridEl.clientWidth,
            maxHeight: getComputedStyle(gridEl).maxHeight,
            footGap: Math.min(...below) - gridEl.getBoundingClientRect().bottom,
            countTop: countRect ? countRect.top : null,
            countRight: countRect ? countRect.right : null,
            footTop: footRect.top,
            // The panel grid centres the 28px count line against the 40px foot, so their box tops
            // differ by design; "one row" means the count text and "Page n · As of …" share a line.
            countMid: countLine && countRect ? (() => {
              const cs = getComputedStyle(countLine);
              const top = countRect.top + parseFloat(cs.paddingTop);
              return (top + countRect.bottom - parseFloat(cs.paddingBottom)) / 2;
            })() : null,
            // R6 R4.0: "Page n" is the anchor; the scope text after it may wrap, so compare the count
            // line with the indicator's own line, not the whole meta box.
            metaMid: (() => {
              const meta = foot.querySelector<HTMLElement>('.af-st-page-indicator')
                ?? foot.querySelector<HTMLElement>('.af-st-table-foot-meta') ?? foot;
              const r = meta.getBoundingClientRect();
              return (r.top + r.bottom) / 2;
            })(),
            indicatorLeft: indicator.getBoundingClientRect().left,
          };
        });
        expect(layout, `${locale} ${width}px History table panel`).not.toBeNull();
        const allKeys = ['startedAt', 'itemName', 'seriesName', 'userName', 'provider', 'itemType', 'playMethod', 'watchedSecs', 'provenance', 'policyStatus'];
        const dropped = new Set<string>();
        if (layout!.panelWidth < 1378) ['provenance', 'policyStatus'].forEach(key => dropped.add(key));
        if (layout!.panelWidth < 1102) dropped.add('seriesName');
        if (layout!.panelWidth < 952) dropped.add('provider');
        if (layout!.panelWidth < 856) dropped.add('itemType');
        if (layout!.panelWidth < 744) dropped.add('userName');
        if (layout!.panelWidth < 476) dropped.add('watchedSecs');
        expect(
          layout!.shownKeys,
          `${locale} ${width}px History columns for a ${layout!.panelWidth}px panel`,
        ).toEqual(allKeys.filter(key => !dropped.has(key)));
        for (const key of ['startedAt', 'itemName', 'playMethod']) {
          expect(layout!.shownKeys, `${key} always shows`).toContain(key);
        }
        // R5.2: Watched and Viewer were checked for truncation wherever they show.
        for (const key of ['watchedSecs', 'userName'].filter(key => layout!.shownKeys.includes(key))) {
          expect(result.truncateKeys, `${locale} ${width}px ${key} cells are visible td.truncate`).toContain(key);
        }
        if (layout!.panelWidth < 744) {
          expect(layout!.gridOverflow, `${locale} ${width}px a ${layout!.panelWidth}px panel does not scroll sideways`).toBeLessThanOrEqual(1);
        }
        expect(layout!.chevrons, `${locale} ${width}px every Started cell has a leading chevron`).toHaveLength(3);
        for (const chev of layout!.chevrons) {
          expect(chev, 'Started chevron and date').not.toBeNull();
          expect(Math.abs(chev!.chevLeft - layout!.chevrons[0]!.chevLeft), `${locale} ${width}px the chevron has one x on every row`).toBeLessThanOrEqual(0.5);
          expect(chev!.chevRight, `${locale} ${width}px the chevron leads the date`).toBeLessThanOrEqual(chev!.dateLeft + 0.5);
        }
        if (layout!.shownKeys.includes('itemType')) {
          expect(result.truncateKeys, `${locale} ${width}px Media type cells checked for truncation`).toContain('itemType');
        }
        // R5 D12 / R4.5: the viewport is exactly ten whole rows, and the footer text starts about
        // 12px below the grid's single bottom divider. R6 R4.7: 40 header + 10 × 44 = 480px; the
        // viewport's own 1px bottom border covers the tenth row's rule, so one line closes the table.
        expect(layout!.maxHeight).toBe('480px');
        expect(layout!.footGap, 'gap between the grid divider and the table footer').toBeGreaterThanOrEqual(-0.5);
        expect(layout!.footGap, 'gap between the grid divider and the table footer').toBeLessThanOrEqual(16);
        // R4.5: above a 640px panel the count line and "Page n · As of …" share one row (the
        // DataGrid wrapper is `display: contents`); at <=640px they stack.
        expect(layout!.countTop, `${locale} ${width}px count line shows outside touch mode`).not.toBeNull();
        if (layout!.panelWidth > 640) {
          expect(Math.abs(layout!.countMid! - layout!.metaMid), `${locale} ${width}px count line and foot share a row`).toBeLessThanOrEqual(1);
          expect(layout!.countRight!, `${locale} ${width}px count line ends before the page indicator`).toBeLessThanOrEqual(layout!.indicatorLeft + 0.5);
        } else {
          expect(layout!.footTop, `${locale} ${width}px foot stacks under the count line`).toBeGreaterThan(layout!.countTop! + 1);
        }
      });
    }
  }

  // R6 R5.2 [O1, FC1]: with a FINE pointer (no touch emulation, no touch mode) and a <=640px panel,
  // every History row is still exactly 44px, so DataGrid's fixed 44px scroll math and the 480px
  // ten-row viewport hold. r5 rows grew to ~50–53px from the wrapped Started cell's block padding.
  // R6 R4.2: touch-mode rows are 44px too (485px viewport: 45px header + 10 × 44).
  // R6 R4.1 [P1, F2, S6]: the phone tier shows Started, Media title and Play method, with no
  // sideways scroll and no cell but Media title cut.
  // R7 R4.1 [P1, S2, F2: MAJOR]: at 390 AND 360 (no slack below 390), Started has one shape on every
  // row: the DataGrid's D17 `.af-grid-stamp-date` over `.af-grid-stamp-time` (the separator is
  // hidden), neither cut, at the same offset in every row, the prior-year row included. Media title
  // is the flexible track with a two-line clamp: in en, "Interstellar Horizon" and "The Silent
  // Meridian" read in full, and at 390 it is the widest column. The header row is 40px (45 touch)
  // in every locale (zh was 57px in r6).
  for (const width of [390, 360] as const) for (const mode of ['fine', 'touch'] as const) for (const locale of ['en', 'de', 'zh'] as const) {
    test(`History rows stay 44px at ${width}px ${mode === 'fine' ? 'with a fine pointer' : 'in touch mode'} in ${locale}`, async ({ page, browser, browserName }) => {
      // R8 R4.1: the centred one-line title needs `align-content` on block containers.
      const engineFloor = ({ chromium: 123, firefox: 125 } as Record<string, number>)[browserName];
      if (engineFloor) {
        expect(parseInt(browser.version(), 10), `${browserName} ${browser.version()} supports align-content on blocks`).toBeGreaterThanOrEqual(engineFloor);
      }
      await page.setViewportSize({ width, height: 844 });
      await setupSeededStreamingAudit(page, { theme: 'dark', locale, touchMode: mode === 'touch' });
      await page.goto('/?tab=streaming');
      await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
      if (mode === 'fine') {
        await expect(page.locator('html')).not.toHaveAttribute('data-touch-mode', 'true');
      } else {
        await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      }
      await page.locator('#streaming-tab-history').click();
      const grid = page.locator('#streaming-tabpanel-history [role="grid"]');
      await expect(grid).toBeVisible();
      await expect(grid.locator('td[data-grid-col="startedAt"]')).toHaveCount(3);
      const rows = await page.evaluate(() => {
        const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-table-panel');
        const gridEl = panel?.querySelector<HTMLElement>('.af-grid');
        if (!panel || !gridEl) return null;
        return {
          coarse: matchMedia('(pointer: coarse)').matches,
          panelWidth: panel.clientWidth,
          maxHeight: getComputedStyle(gridEl).maxHeight,
          gridOverflow: gridEl.scrollWidth - gridEl.clientWidth,
          shownKeys: [...panel.querySelectorAll<HTMLElement>('th[data-grid-col]')]
            .filter(th => th.checkVisibility({ visibilityProperty: true }) && th.getBoundingClientRect().width > 0)
            .map(th => th.dataset.gridCol || ''),
          cutCells: [...gridEl.querySelectorAll<HTMLElement>('td[data-grid-col]')]
            .filter(td => td.checkVisibility() && getComputedStyle(td).visibility !== 'collapse' && td.getBoundingClientRect().width > 0)
            .filter(td => td.dataset.gridCol !== 'itemName')
            .filter(td => td.scrollWidth > td.clientWidth + 0.5
              || [...td.querySelectorAll<HTMLElement>('.truncate')].some(el => el.scrollWidth > el.clientWidth + 0.5))
            .map(td => `${td.dataset.gridCol} "${(td.textContent || '').replace(/\s+/g, ' ').trim()}"`),
          heights: [...gridEl.querySelectorAll<HTMLElement>('tbody tr:not([data-grid-spacer])')]
            .filter(tr => tr.checkVisibility())
            .map(tr => {
              const started = tr.querySelector<HTMLElement>('td[data-grid-col="startedAt"]');
              return {
                text: (started?.textContent || '').replace(/\s+/g, ' ').trim(),
                height: Math.round(tr.getBoundingClientRect().height * 10) / 10,
              };
            }),
          headerHeight: Math.round((gridEl.querySelector('thead tr')?.getBoundingClientRect().height ?? 0) * 10) / 10,
          // R7 R4.1: the Started cell's date and time lines (D17 spans).
          stamps: [...gridEl.querySelectorAll<HTMLElement>('tbody td[data-grid-col="startedAt"]')]
            .filter(td => td.checkVisibility())
            .map(td => {
              const date = td.querySelector<HTMLElement>('.af-grid-stamp-date');
              const sep = td.querySelector<HTMLElement>('.af-grid-stamp-sep');
              const time = td.querySelector<HTMLElement>('.af-grid-stamp-time');
              const cell = td.getBoundingClientRect();
              const d = date?.getBoundingClientRect();
              const t = time?.getBoundingClientRect();
              // R8 R5.2 [FC7-5]: D17's "no whitespace text nodes" guardrail, checked in the DOM.
              const detail = td.querySelector<HTMLElement>('button.af-grid-detail');
              const label = detail?.querySelector<HTMLElement>(':scope > .truncate');
              return {
                text: (td.textContent || '').replace(/\s+/g, ' ').trim(),
                truncateNodes: label ? [...label.childNodes].map(node => node.nodeType === Node.ELEMENT_NODE
                  ? `${(node as Element).tagName.toLowerCase()}.${(node as Element).className}`
                  : `#${node.nodeName.replace('#', '')} ${JSON.stringify(node.textContent)}`) : null,
                truncateText: label?.textContent ?? null,
                ariaLabel: detail?.getAttribute('aria-label') ?? null,
                hasParts: !!date && !!time,
                sepShown: !!sep && sep.checkVisibility() && sep.getBoundingClientRect().width > 0,
                dateOffset: d ? Math.round((d.top - cell.top) * 10) / 10 : null,
                lineStep: d && t ? Math.round((t.top - d.top) * 10) / 10 : null,
                sameLeft: d && t ? Math.abs(t.left - d.left) <= 0.5 : false,
                cut: [date, time].filter((el): el is HTMLElement => !!el)
                  .filter(el => el.scrollWidth > el.clientWidth + 0.5 || el.getBoundingClientRect().right > cell.right + 0.5)
                  .map(el => (el.textContent || '').trim()),
              };
            }),
          widths: Object.fromEntries(['startedAt', 'itemName', 'playMethod'].map(key => {
            const th = panel.querySelector<HTMLElement>(`th[data-grid-col="${key}"]`);
            return [key, th ? Math.round(th.getBoundingClientRect().width * 10) / 10 : 0];
          })),
          titles: [...gridEl.querySelectorAll<HTMLElement>('tbody td[data-grid-col="itemName"]')]
            .filter(td => td.checkVisibility())
            .map(td => ({
              text: (td.textContent || '').replace(/\s+/g, ' ').trim(),
              clamped: td.scrollHeight > td.clientHeight + 1,
              cut: td.scrollWidth > td.clientWidth + 1,
            })),
          // R8 R5.2 [R4.1]: every visible cell's content is centred on the row's centre line,
          // (rowHeight - 1) / 2 (the 1px is the bottom rule). Media title is measured by its text
          // lines (a Range), keeping only lines whose top is above the td's bottom - 5px, so lines
          // hidden by the two-line clamp don't count.
          centring: [...gridEl.querySelectorAll<HTMLElement>('tbody tr:not([data-grid-spacer])')]
            .filter(tr => tr.checkVisibility())
            .map(tr => {
              const row = tr.getBoundingClientRect();
              const centre = row.top + (row.height - 1) / 2;
              const boxes: Array<[string, { top: number; bottom: number } | null]> = [];
              const box = (el: Element | null | undefined) => {
                if (!el || !el.checkVisibility()) return null;
                const r = el.getBoundingClientRect();
                return r.width > 0 && r.height > 0 ? { top: r.top, bottom: r.bottom } : null;
              };
              boxes.push(['Started', box(tr.querySelector('td[data-grid-col="startedAt"] .af-grid-detail > .truncate'))]);
              boxes.push(['chevron', box(tr.querySelector('td[data-grid-col="startedAt"] .af-grid-detail > [aria-hidden="true"]'))]);
              boxes.push(['Play method', box(tr.querySelector('td[data-grid-col="playMethod"] .af-grid-label'))]);
              const title = tr.querySelector<HTMLElement>('td[data-grid-col="itemName"]');
              let titleLines = 0;
              let titleLeft: number | null = null;
              if (title && title.checkVisibility()) {
                const range = document.createRange();
                range.selectNodeContents(title);
                const tdBottom = title.getBoundingClientRect().bottom;
                const rects = [...range.getClientRects()].filter(r => r.width > 0 && r.height > 0 && r.top < tdBottom - 5);
                titleLines = new Set(rects.map(r => Math.round(r.top))).size;
                if (rects.length) {
                  titleLeft = Math.min(...rects.map(r => r.left));
                  boxes.push(['Media title', { top: Math.min(...rects.map(r => r.top)), bottom: Math.max(...rects.map(r => r.bottom)) }]);
                } else {
                  boxes.push(['Media title', null]);
                }
              }
              return {
                text: (title?.textContent || '').replace(/\s+/g, ' ').trim(),
                titleLines,
                titleLeft,
                offsets: boxes.map(([name, b]) => ({
                  name,
                  offset: b ? Math.round(((b.top + b.bottom) / 2 - centre) * 10) / 10 : null,
                })),
              };
            }),
          // R8 R5.2 [R4.1]: the Media title header label starts on its cells' text edge.
          headerLabelLeft: (() => {
            const label = panel.querySelector<HTMLElement>('th[data-grid-col="itemName"] .truncate');
            if (!label) return null;
            const range = document.createRange();
            range.selectNodeContents(label);
            const rects = [...range.getClientRects()].filter(r => r.width > 0 && r.height > 0);
            return rects.length ? Math.min(...rects.map(r => r.left)) : null;
          })(),
        };
      });
      expect(rows).not.toBeNull();
      if (mode === 'fine') expect(rows!.coarse, 'the test runs with a fine pointer').toBe(false);
      expect(rows!.panelWidth, 'a phone-width History panel').toBeLessThanOrEqual(640);
      expect(rows!.heights).toHaveLength(3);
      for (const row of rows!.heights) {
        expect(Math.abs(row.height - 44), `${locale} ${mode} row "${row.text}" is ${row.height}px`).toBeLessThanOrEqual(0.5);
      }
      expect(rows!.maxHeight, 'ten whole 44px rows plus the header').toBe(mode === 'fine' ? '480px' : '485px');
      expect(rows!.shownKeys, `${locale} ${mode} phone History columns`).toEqual(['startedAt', 'itemName', 'playMethod']);
      expect(rows!.gridOverflow, `${locale} ${mode} the phone grid does not scroll sideways`).toBeLessThanOrEqual(1);
      expect(rows!.cutCells, `${locale} ${mode} only Media title may be cut`).toEqual([]);
      expect(Math.abs(rows!.headerHeight - (mode === 'fine' ? 40 : 45)), `${locale} ${mode} ${width}px header row is ${rows!.headerHeight}px`).toBeLessThanOrEqual(0.5);

      // R7 R4.1: Started is the date over the time on every row, the prior-year row included.
      expect(rows!.stamps).toHaveLength(3);
      expect(rows!.stamps.filter(stamp => stamp.text.includes(String(PRIOR_YEAR_HISTORY_YEAR))), 'the year row is checked').toHaveLength(1);
      for (const stamp of rows!.stamps) {
        const label = `${locale} ${mode} ${width}px Started "${stamp.text}"`;
        expect(stamp.hasParts, `${label} renders date and time spans`).toBe(true);
        // R8 R5.2 [FC7-5]: the Started `.truncate` holds exactly the three D17 spans (no whitespace
        // or comment nodes), and its text equals the button's aria-label without "Details · ".
        expect(stamp.truncateNodes, `${label} .truncate child nodes`).toEqual([
          'span.af-grid-stamp-date', 'span.af-grid-stamp-sep', 'span.af-grid-stamp-time',
        ]);
        const detailsPrefix = `${GRID_DETAILS_LABEL[locale]} · `;
        expect(stamp.ariaLabel, `${label} aria-label starts with "${detailsPrefix}"`).not.toBeNull();
        expect(stamp.ariaLabel!.startsWith(detailsPrefix), `${label} aria-label "${stamp.ariaLabel}" starts with "${detailsPrefix}"`).toBe(true);
        expect(stamp.truncateText, `${label} .truncate text is the aria-label value`).toBe(stamp.ariaLabel!.slice(detailsPrefix.length));
        expect(stamp.sepShown, `${label} hides the separator`).toBe(false);
        expect(stamp.lineStep, `${label} time sits one 18px line under the date`).toBeGreaterThanOrEqual(17);
        expect(stamp.lineStep, `${label} time sits one 18px line under the date`).toBeLessThanOrEqual(19);
        expect(stamp.sameLeft, `${label} date and time share a left edge`).toBe(true);
        expect(stamp.cut, `${label} date and time are whole`).toEqual([]);
        expect(Math.abs(stamp.dateOffset! - rows!.stamps[0]!.dateOffset!), `${label} has the same shape as row 1`).toBeLessThanOrEqual(1);
      }

      // R7 R4.1: Media title is the flexible track and wraps to at most two lines.
      expect(rows!.titles).toHaveLength(3);
      if (locale === 'en') {
        for (const name of ['Interstellar Horizon', 'The Silent Meridian']) {
          const title = rows!.titles.find(t => t.text === name);
          expect(title, `${name} row`).toBeDefined();
          expect(title!.clamped, `${mode} ${width}px "${name}" is not clamped`).toBe(false);
          expect(title!.cut, `${mode} ${width}px "${name}" is not cut sideways`).toBe(false);
        }
        if (width === 390) {
          const w = rows!.widths;
          expect(w.itemName, `${mode} 390px Media title (${w.itemName}px) is wider than Started (${w.startedAt}px)`).toBeGreaterThanOrEqual(w.startedAt);
          expect(w.itemName, `${mode} 390px Media title (${w.itemName}px) is wider than Play method (${w.playMethod}px)`).toBeGreaterThanOrEqual(w.playMethod);
        }
      }

      // R8 R5.2 [R4.1, P1/S2]: every visible cell sits on the row's centre line within 1px, a
      // one-line title included (r7's `-webkit-box` clamp aligned it to the baseline, 8.5px high).
      // The fix is `align-content: center` on the clamped block, which needs Chromium 123+ or
      // Firefox 125+; older engines fall back to top alignment, so check the engine first.
      expect(rows!.centring).toHaveLength(3);
      for (const row of rows!.centring) {
        expect(row.titleLines, `${locale} ${mode} ${width}px "${row.text}" shows one or two lines`).toBeGreaterThanOrEqual(1);
        expect(row.titleLines, `${locale} ${mode} ${width}px "${row.text}" shows one or two lines`).toBeLessThanOrEqual(2);
        expect(row.offsets.map(o => o.name).sort(), `${locale} ${mode} ${width}px "${row.text}" cells measured`).toEqual(['Media title', 'Play method', 'Started', 'chevron']);
        const off = row.offsets.filter(o => o.offset === null || Math.abs(o.offset) > 1).map(o => `${o.name} ${o.offset}px`);
        expect(off, `${locale} ${mode} ${width}px row "${row.text}" (${row.titleLines}-line title) cells off the centre line`).toEqual([]);
      }
      if (locale === 'en' && width === 390) {
        const oneLine = rows!.centring.find(row => row.text === 'Glass Archive');
        expect(oneLine, 'the Glass Archive row').toBeDefined();
        expect(oneLine!.titleLines, `${mode} 390px "Glass Archive" is a one-line title`).toBe(1);
      }
      // The Media title header label starts on the title cells' text edge (r7: 146 against 140).
      expect(rows!.headerLabelLeft, `${locale} ${mode} ${width}px Media title header label`).not.toBeNull();
      for (const row of rows!.centring) {
        expect(row.titleLeft, `${locale} ${mode} ${width}px "${row.text}" text`).not.toBeNull();
        expect(Math.abs(rows!.headerLabelLeft! - row.titleLeft!), `${locale} ${mode} ${width}px header label at ${rows!.headerLabelLeft}, "${row.text}" text at ${row.titleLeft}`).toBeLessThanOrEqual(1);
      }
    });
  }

  // R6 R5.2 [INT1 / R4.0]: in every locale at 1024 and above, the History footer keeps the row
  // count and "Page n" on one centre line (r5 de/es at 1024 put the count 20px below "Seite 1" and
  // dropped the pager to a second row on the left). The pager may wrap only onto its own row
  // below, never between them, and nothing in the footer overlaps or leaves the panel.
  for (const locale of ['en', 'de', 'dk', 'es', 'fr', 'zh'] as const) {
    for (const width of [1024, 1280] as const) {
      test(`History footer holds its layout in ${locale} at ${width}px`, async ({ page }) => {
        await page.setViewportSize({ width, height: 900 });
        await setupSeededStreamingAudit(page, { theme: 'dark', locale });
        await page.goto('/?tab=streaming');
        await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
        await page.locator('#streaming-tab-history').click();
        const tablePanel = page.locator('#streaming-tabpanel-history .af-st-history-table-panel');
        await expect(tablePanel.locator('[role="grid"]')).toBeVisible();
        await expect(tablePanel.locator('.af-st-table-foot .af-st-page-indicator')).toBeVisible();
        const foot = await tablePanel.evaluate(panel => {
          const box = (el: Element | null) => {
            if (!el || !(el as HTMLElement).checkVisibility()) return null;
            const r = el.getBoundingClientRect();
            if (r.width === 0 || r.height === 0) return null;
            return { top: r.top, bottom: r.bottom, left: r.left, right: r.right, mid: (r.top + r.bottom) / 2 };
          };
          const countLine = panel.querySelector<HTMLElement>(':scope > div > p');
          let count = box(countLine);
          if (countLine && count) {
            const cs = getComputedStyle(countLine);
            const top = count.top + parseFloat(cs.paddingTop);
            const bottom = count.bottom - parseFloat(cs.paddingBottom);
            count = { ...count, top, bottom, mid: (top + bottom) / 2 };
          }
          const indicator = box(panel.querySelector('.af-st-table-foot .af-st-page-indicator'));
          const pager = box(panel.querySelector('.af-st-table-foot .af-st-pager'));
          const buttons = [...panel.querySelectorAll('.af-st-table-foot .af-st-pager button')].map(box);
          const panelBox = panel.getBoundingClientRect();
          const cs = getComputedStyle(panel);
          return {
            panelWidth: panel.clientWidth,
            contentLeft: panelBox.left + parseFloat(cs.borderLeftWidth) + parseFloat(cs.paddingLeft) - 0.5,
            contentRight: panelBox.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight) + 0.5,
            count, indicator, pager, buttons,
          };
        });
        // R6 R4.5: the footer's own row count is for touch mode only.
        await expect(tablePanel.locator('.af-st-table-foot .af-st-table-count')).toBeHidden();
        expect(foot.indicator, `${locale} ${width}px "Page n"`).not.toBeNull();
        expect(foot.pager, `${locale} ${width}px pager`).not.toBeNull();
        expect(foot.count, `${locale} ${width}px row count shows outside touch mode`).not.toBeNull();
        expect(foot.panelWidth, 'a desktop-width table panel').toBeGreaterThan(640);
        const c = foot.count!;
        const i = foot.indicator!;
        const pg = foot.pager!;
        expect(Math.abs(c.mid - i.mid), `${locale} ${width}px count and "Page n" share a centre line`).toBeLessThanOrEqual(1);
        expect(c.right, `${locale} ${width}px count ends before "Page n"`).toBeLessThanOrEqual(i.left + 0.5);
        const pagerOnRow = Math.abs(pg.mid - i.mid) <= 2;
        if (pagerOnRow) {
          expect(pg.left, `${locale} ${width}px pager follows the footer text`).toBeGreaterThanOrEqual(i.right - 0.5);
        } else {
          expect(pg.top, `${locale} ${width}px a wrapped pager sits on its own row below`).toBeGreaterThanOrEqual(Math.max(c.bottom, i.bottom) - 0.5);
        }
        for (const [name, b] of Object.entries({ count: c, indicator: i, pager: pg })) {
          expect(b.left, `${locale} ${width}px ${name} inside the panel`).toBeGreaterThanOrEqual(foot.contentLeft);
          expect(b.right, `${locale} ${width}px ${name} inside the panel`).toBeLessThanOrEqual(foot.contentRight);
        }
        for (const b of foot.buttons) {
          expect(b, 'pager buttons are visible').not.toBeNull();
          const overlaps = (o: { top: number; bottom: number; left: number; right: number }) =>
            b!.left < o.right - 0.5 && b!.right > o.left + 0.5 && b!.top < o.bottom - 0.5 && b!.bottom > o.top + 0.5;
          expect(overlaps(c) || overlaps(i), `${locale} ${width}px a pager button overlaps the footer text`).toBe(false);
        }
      });
    }
  }

  // R5.3 [FC2]: in a focused DataGrid the selected (keyboard cursor) row is accent-soft. Its
  // `tbody` selector (0,4,4) beats both the fine-pointer row hover fill (0,4,3) and the v1
  // `td:first-child` inset accent bar (0,4,3), so hovering the selected row changes nothing.
  for (const theme of ['dark', 'light'] as const) {
    test(`History selected row keeps the accent-soft fill under hover in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await setupSeededStreamingAudit(page, { theme });
      await page.goto('/?tab=streaming');
      await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
      await page.locator('#streaming-tab-history').click();
      const table = page.locator('#streaming-tabpanel-history table[role="grid"]');
      await expect(table).toBeVisible();
      await expect(table.locator('tbody tr[aria-rowindex]')).toHaveCount(3);

      // Keyboard focus: focus the grid, then move the cursor to the second row with ArrowDown,
      // which also makes the focus keyboard-modal (`:focus-visible`).
      // Firefox does not promote a script focus() to :focus-visible on a later ArrowDown (Chromium
      // does), so the grid is re-entered with Shift+Tab / Tab, which is keyboard-modal in both.
      await table.focus();
      await page.keyboard.press('Shift+Tab');
      await page.keyboard.press('Tab');
      expect(await table.evaluate(el => document.activeElement === el), 'Tab returns focus to the grid').toBe(true);
      await page.keyboard.press('ArrowDown');
      const selected = table.locator('tbody tr[aria-selected="true"]');
      await expect(selected).toHaveCount(1);
      await expect(selected).toHaveAttribute('aria-rowindex', '3');
      expect(
        await table.evaluate(el => document.activeElement === el && el.matches(':focus-visible')),
        'the grid holds :focus-visible',
      ).toBe(true);

      // Hover a middle cell of the selected row with a real pointer move (no click, so focus stays).
      const hoverCell = selected.locator('td[data-grid-col="userName"]');
      const box = await hoverCell.boundingBox();
      expect(box).not.toBeNull();
      await page.mouse.move(box!.x + box!.width / 2, box!.y + box!.height / 2);

      const paint = await page.evaluate(() => {
        const tableEl = document.querySelector<HTMLTableElement>('#streaming-tabpanel-history table[role="grid"]');
        const row = tableEl?.querySelector<HTMLTableRowElement>('tbody tr[aria-selected="true"]');
        const root = document.querySelector('section.af-streaming[data-ui="v2"]');
        if (!tableEl || !row || !root) return null;
        // Resolve the tokens to computed colours with a probe inside the v2 root.
        const resolve = (token: string) => {
          const probe = document.createElement('div');
          probe.style.backgroundColor = `var(${token})`;
          root.appendChild(probe);
          const value = getComputedStyle(probe).backgroundColor;
          probe.remove();
          return value;
        };
        const cells = [...row.querySelectorAll<HTMLElement>('td[data-grid-col]')].filter(td => {
          const rect = td.getBoundingClientRect();
          return td.checkVisibility({ visibilityProperty: true }) && rect.width > 0 && rect.height > 0;
        });
        const first = cells[0];
        return {
          rowHovered: row.matches(':hover'),
          stillFocused: document.activeElement === tableEl && tableEl.matches(':focus-visible'),
          accentSoft: resolve('--af-v2-accent-soft'),
          hoverFill: resolve('--af-v2-surface-2'),
          cells: cells.map(td => ({ key: td.dataset.gridCol || '', bg: getComputedStyle(td).backgroundColor })),
          firstKey: first ? first.dataset.gridCol || '' : '',
          firstShadow: first ? getComputedStyle(first).boxShadow : 'missing',
        };
      });
      expect(paint, 'selected History row').not.toBeNull();
      expect(paint!.rowHovered, 'the pointer is over the selected row').toBe(true);
      expect(paint!.stillFocused, 'hovering kept the grid focused').toBe(true);
      expect(paint!.accentSoft, 'accent-soft differs from the hover fill').not.toBe(paint!.hoverFill);
      expect(paint!.cells.length, 'visible cells in the selected row').toBeGreaterThanOrEqual(5);
      for (const cell of paint!.cells) {
        expect(cell.bg, `${theme}: hovered selected ${cell.key} cell keeps accent-soft`).toBe(paint!.accentSoft);
      }
      expect(paint!.firstKey).toBe('startedAt');
      expect(paint!.firstShadow, `${theme}: no v1 inset bar on the first cell`).toBe('none');
    });
  }

  // R5 R4.3 / R4.5 / R4.7 / R4.10: `.af-st-history-filters` is one wrapping flow (with
  // `::details-content` support the toolbar and the advanced `details` are `display: contents`):
  // Search, Date window, Server provider, Media type, then the "Advanced archive filters" summary,
  // with no right-push. The custom range (From/Until), the filter note and the open advanced panel
  // each take a full row below, in that order. The note is no longer in the table panel.
  const historyFilterGeometry = (page: Page) =>
    page.evaluate(() => {
      const filters = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-filters');
      if (!filters) return null;
      const box = (el: Element | null | undefined) => {
        if (!el || !(el as HTMLElement).checkVisibility()) return null;
        const r = el.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height };
      };
      const selectLabel = (name: string) =>
        [...filters.querySelectorAll('.af-st-history-toolbar label.af-st-filter-select')].find(
          label => (label.querySelector('.af-v2-select-label')?.textContent || '').trim() === name,
        );
      return {
        supported: CSS.supports('selector(::details-content)'),
        filters: box(filters),
        filtersPaddingLeft: parseFloat(getComputedStyle(filters).paddingLeft) || 0,
        search: box(filters.querySelector('.af-st-history-search')),
        window: box(selectLabel('Date window')),
        provider: box(selectLabel('Server provider')),
        media: box(selectLabel('Media type')),
        summary: box(filters.querySelector('.af-st-history-advanced > summary')),
        customRange: box(filters.querySelector('.af-st-custom-range')),
        note: box(filters.querySelector(':scope > p.af-v2-hint.af-st-history-note')),
        panel: box(filters.querySelector('.af-st-history-advanced .af-st-advanced-panel')),
      };
    });

  test('History filters flow, moved note and full column set at 1920px', async ({ page }) => {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const historyPanel = page.locator('#streaming-tabpanel-history');
    await expect(historyPanel.locator('[role="grid"]')).toBeVisible();

    const filters = historyPanel.locator('.af-st-history-filters');
    await expect(filters).toHaveCount(1);
    await expect(filters.locator(':scope > .af-st-history-toolbar')).toHaveCount(1);
    await expect(filters.locator('.af-st-history-toolbar select')).toHaveCount(3);
    const advanced = filters.locator(':scope > details.af-st-history-advanced');
    await expect(advanced).toHaveCount(1);
    await expect(advanced.locator(':scope > summary')).toContainText('Advanced archive filters');

    // R4.5: the note sits with the filters it describes. R6 R4.3 [O2]: the DOM follows the visual
    // order, toolbar → `details` (its summary is on the control row) → custom range → note.
    const note = filters.locator(':scope > p.af-v2-hint.af-st-history-note');
    await expect(note).toHaveCount(1);
    await expect(note).toContainText('Archive filters apply after leaving the field.');
    await expect(historyPanel.locator('.af-st-history-table-panel .af-st-history-note')).toHaveCount(0);
    expect(
      await filters.evaluate(el => [...el.children].map(child =>
        child.matches('.af-st-history-toolbar') ? 'toolbar'
          : child.matches('details.af-st-history-advanced') ? 'details'
            : child.matches('p.af-st-history-note') ? 'note' : child.className)),
      'filters DOM order without a custom range',
    ).toEqual(['toolbar', 'details', 'note']);
    // The footer closes the table; R6 R4.6: only the hidden-columns hint may follow it.
    expect(
      await historyPanel.locator('.af-st-history-table-panel').evaluate(el => {
        const kids = [...el.children].filter(child => !child.classList.contains('af-st-table-hint'));
        return kids[kids.length - 1]?.classList.contains('af-st-table-foot') ?? false;
      }),
      'the table panel\'s last child (other than the hint) is the footer',
    ).toBe(true);

    // R4.3: at 1920 everything is one row; the summary follows Media type with the 8px gap.
    const geometry = await historyFilterGeometry(page);
    expect(geometry).not.toBeNull();
    if (geometry!.supported) {
      const { search, window: dateWindow, provider, media, summary, note: noteBox } = geometry!;
      for (const [name, el] of Object.entries({ search, dateWindow, provider, media, summary })) {
        expect(el, `${name} is visible`).not.toBeNull();
      }
      expect(dateWindow!.left, 'Date window follows Search').toBeGreaterThan(search!.right);
      expect(provider!.left, 'Server provider follows Date window').toBeGreaterThan(dateWindow!.right);
      expect(media!.left, 'Media type follows Server provider').toBeGreaterThan(provider!.right);
      expect(Math.abs(summary!.left - (media!.right + 8)), 'summary sits 8px after Media type').toBeLessThanOrEqual(1);
      const mid = (el: { top: number; height: number }) => el.top + el.height / 2;
      for (const el of [dateWindow!, provider!, media!, summary!]) {
        expect(Math.abs(mid(el) - mid(search!)), 'one control row at 1920').toBeLessThanOrEqual(2);
      }
      expect(noteBox!.top, 'the note is a row under the controls').toBeGreaterThanOrEqual(Math.max(search!.bottom, summary!.bottom) - 0.5);
    }

    const shownKeys = await page.evaluate(() => {
      const panel = document.querySelector('#streaming-tabpanel-history .af-st-history-table-panel');
      if (!panel) return { width: 0, keys: [] as string[] };
      return {
        width: panel.clientWidth,
        keys: [...panel.querySelectorAll<HTMLElement>('th[data-grid-col]')]
          .filter(th => th.checkVisibility({ visibilityProperty: true }) && th.getBoundingClientRect().width > 0)
          .map(th => th.dataset.gridCol || ''),
      };
    });
    if (shownKeys.width >= 1378) {
      expect(shownKeys.keys).toHaveLength(10);
    } else {
      expect(shownKeys.keys, `a ${shownKeys.width}px panel drops Evidence and Policy`).not.toContain('provenance');
    }
  });

  // R4.3 at 1024: Media type is never orphaned. Assert reading order, not a fixed row for it (in
  // r5 Media type fits on row 1 and the summary wraps alone to the filters' left edge).
  test('History filters keep reading order at 1024px', async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
    const geometry = await historyFilterGeometry(page);
    expect(geometry).not.toBeNull();
    test.skip(!geometry!.supported, 'without ::details-content the parts stack in DOM order by design');
    const { search, window: dateWindow, provider, media, summary } = geometry!;
    const after = (a: { top: number; left: number }, b: { top: number; right: number; bottom: number }) =>
      a.top >= b.bottom - 0.5 || (Math.abs(a.top - b.top) <= 2 && a.left > b.right);
    expect(after(dateWindow!, search!), 'Date window after Search').toBe(true);
    expect(after(provider!, dateWindow!), 'Server provider after Date window').toBe(true);
    expect(after(media!, provider!), 'Media type after Server provider').toBe(true);
    expect(summary!.top > media!.top + 1 || summary!.left > media!.right, 'summary after Media type').toBe(true);
    // Media type never sits alone on a row: it shares its row with another control.
    const sameRow = (a: { top: number }, b: { top: number }) => Math.abs(a.top - b.top) <= 2;
    expect(
      [search!, dateWindow!, provider!, summary!].some(other => sameRow(other, media!)),
      'Media type shares its row',
    ).toBe(true);
  });

  // R4.7 at 390: the search takes a full row. R6 R4.13 [F5]: Media type and the "Advanced archive
  // filters" summary then each take a full row, and the summary label is one line, never cut.
  // R8 R4.3: Date window and Server provider are content-sized (`field-sizing: content`) and grow to
  // fill. Where the engine supports `field-sizing` they share one row at 390 en, Date window first.
  // Without it (Firefox 148) a select is as wide as its widest option, so each takes a full row: the
  // coordinator accepted that over cutting a label to keep the pair.
  test('History filters pair up on a 390px phone', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
    const geometry = await historyFilterGeometry(page);
    expect(geometry).not.toBeNull();
    test.skip(!geometry!.supported, 'without ::details-content the parts stack in DOM order by design');
    const { search, window: dateWindow, provider, media, summary } = geometry!;
    const fieldSizing = await page.evaluate(() => CSS.supports('field-sizing', 'content'));
    expect(dateWindow!.top, 'search has its own row').toBeGreaterThanOrEqual(search!.bottom - 0.5);
    const shared = Math.abs(dateWindow!.top - provider!.top) <= 1;
    if (fieldSizing) expect(shared, 'Date window | Server provider share a row').toBe(true);
    if (shared) {
      // Content-sized, so not equal halves: the pair fills the row, in order.
      expect(provider!.left, 'Server provider follows Date window').toBeGreaterThan(dateWindow!.right - 0.5);
      expect(Math.abs(dateWindow!.left - search!.left), 'Date window starts the row').toBeLessThanOrEqual(1);
      expect(Math.abs(provider!.right - search!.right), 'Server provider ends the row').toBeLessThanOrEqual(1);
    } else {
      expect(provider!.top, 'Server provider on its own row under Date window').toBeGreaterThanOrEqual(dateWindow!.bottom - 0.5);
      for (const [name, el] of Object.entries({ dateWindow, provider })) {
        expect(Math.abs(el!.left - search!.left), `${name} starts the row`).toBeLessThanOrEqual(1);
        expect(Math.abs(el!.width - search!.width), `${name} takes the full row`).toBeLessThanOrEqual(1);
      }
    }
    expect(media!.top, 'Media type row under the provider row').toBeGreaterThanOrEqual(provider!.bottom - 0.5);
    expect(summary!.top, 'Advanced has its own row under Media type').toBeGreaterThanOrEqual(media!.bottom - 0.5);
    for (const [name, el] of Object.entries({ media, summary })) {
      expect(Math.abs(el!.left - search!.left), `${name} starts the row`).toBeLessThanOrEqual(1);
      expect(Math.abs(el!.width - search!.width), `${name} takes the full row`).toBeLessThanOrEqual(1);
    }
    const label = await page.evaluate(() => {
      const span = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-advanced > summary > span');
      if (!span) return null;
      const range = document.createRange();
      range.selectNodeContents(span);
      const tops = new Set([...range.getClientRects()].filter(r => r.width > 0).map(r => Math.round(r.top)));
      return { cut: span.scrollWidth > span.clientWidth + 0.5, lines: tops.size };
    });
    expect(label, 'Advanced summary label').not.toBeNull();
    expect(label!.cut, 'Advanced summary label is never cut').toBe(false);
    expect(label!.lines, 'Advanced summary label is one line').toBe(1);
  });

  // R4.10: choosing "Custom range" shows From/Until as a full row above the note. R6 R4.3 [O2]:
  // the page draws the DOM order with no `order`, so the open advanced panel is the row right
  // under the controls, then From/Until, then the note (Tab order = visual order).
  test('History custom range sits between the open advanced panel and the note', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const historyPanel = page.locator('#streaming-tabpanel-history');
    await expect(historyPanel.locator('[role="grid"]')).toBeVisible();
    await historyPanel.locator('.af-st-history-advanced > summary').click();
    await expect(historyPanel.locator('.af-st-advanced-panel')).toBeVisible();
    await historyPanel.locator('.af-st-history-filters').getByRole('combobox', { name: 'Date window', exact: true }).selectOption('custom');
    const range = historyPanel.locator('.af-st-history-filters > .af-st-custom-range');
    await expect(range).toBeVisible();
    await expect(range.getByLabel('From (inclusive, UTC)')).toBeVisible();
    await expect(range.getByLabel('Until (exclusive, UTC)')).toBeVisible();
    // R6 R4.3 [O2]: DOM order = visual order: toolbar → details → From/Until → note.
    expect(
      await historyPanel.locator('.af-st-history-filters').evaluate(el => [...el.children].map(child =>
        child.matches('.af-st-history-toolbar') ? 'toolbar'
          : child.matches('details.af-st-history-advanced') ? 'details'
            : child.matches('.af-st-custom-range') ? 'range'
              : child.matches('p.af-st-history-note') ? 'note' : child.className)),
      'filters DOM order with a custom range',
    ).toEqual(['toolbar', 'details', 'range', 'note']);
    const geometry = await historyFilterGeometry(page);
    expect(geometry).not.toBeNull();
    const { search, summary, customRange, note, panel, filters } = geometry!;
    expect(customRange, 'custom range').not.toBeNull();
    expect(note, 'note').not.toBeNull();
    expect(panel, 'open advanced panel').not.toBeNull();
    if (geometry!.supported) {
      expect(customRange!.top, 'From/Until under the control row').toBeGreaterThanOrEqual(Math.max(search!.bottom, summary!.bottom) - 0.5);
      expect(Math.abs(customRange!.left - (filters!.left + geometry!.filtersPaddingLeft)), 'From/Until take a full row').toBeLessThanOrEqual(1);
    }
    expect(panel!.top, 'open panel under the control row').toBeGreaterThanOrEqual(Math.max(search!.bottom, summary!.bottom) - 0.5);
    expect(customRange!.top, 'From/Until under the open panel').toBeGreaterThanOrEqual(panel!.bottom - 0.5);
    expect(note!.top, 'note under From/Until').toBeGreaterThanOrEqual(customRange!.bottom - 0.5);
  });

  // R6 R5.2 [O2, FC3 / R4.3]: with Date window = Custom range, keyboard order matches what is drawn
  // (WCAG 2.4.3): Media type → "Advanced archive filters" (row 1) → From → Until (the range row).
  // r5 went Media type → From → Until → back up to the summary.
  for (const width of [1440, 1024] as const) {
    test(`History Tab order follows the visual order with Custom range at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await setupSeededStreamingAudit(page, { theme: 'dark' });
      await page.goto('/?tab=streaming');
      await page.locator('#streaming-tab-history').click();
      const historyPanel = page.locator('#streaming-tabpanel-history');
      await expect(historyPanel.locator('[role="grid"]')).toBeVisible();
      const filters = historyPanel.locator('.af-st-history-filters');
      await filters.getByRole('combobox', { name: 'Date window', exact: true }).selectOption('custom');
      const range = filters.locator('.af-st-custom-range');
      await expect(range).toBeVisible();
      const summary = filters.locator('details.af-st-history-advanced > summary');
      await expect(summary).toBeVisible();
      await expect(filters.locator('details.af-st-history-advanced')).toHaveJSProperty('open', false);

      const describeFocus = () => page.evaluate(() => {
        const el = document.activeElement as HTMLElement | null;
        if (!el) return 'none';
        if (el.matches('details.af-st-history-advanced > summary')) return 'summary';
        if (el.closest('.af-st-custom-range')) {
          const inputs = [...document.querySelectorAll('.af-st-custom-range input')];
          return `range-${inputs.indexOf(el as HTMLInputElement)}`;
        }
        const label = el.getAttribute('aria-label') || el.closest('label')?.textContent || el.tagName;
        return `other:${label.replace(/\s+/g, ' ').trim().slice(0, 40)}`;
      });
      await filters.getByRole('combobox', { name: 'Media type', exact: true }).focus();
      // Two real key presses only: date inputs keep focus across their own segments on Tab
      // (Chromium and Firefox), so From → Until is checked through the tab sequence below.
      const order: string[] = [];
      for (let step = 0; step < 2; step += 1) {
        await page.keyboard.press('Tab');
        order.push(await describeFocus());
      }
      expect(order, 'Tab after Media type, Custom range shown, Advanced closed').toEqual(['summary', 'range-0']);

      // Sequential focus order (no positive tabindex, so DOM order) of the filters' tab stops.
      const sequence = await filters.evaluate(root => {
        const stops = [...root.querySelectorAll<HTMLElement>('input, select, button, summary, textarea, a[href], [tabindex]')]
          .filter(el => el.tabIndex >= 0 && !(el as HTMLInputElement).disabled && el.checkVisibility());
        return stops.map(el => {
          if (el.matches('details.af-st-history-advanced > summary')) return 'summary';
          if (el.closest('.af-st-custom-range')) return el === root.querySelector('.af-st-custom-range input') ? 'from' : 'until';
          if (el.closest('.af-st-history-toolbar')) return 'toolbar';
          return 'other';
        });
      });
      const firstNonToolbar = sequence.findIndex(stop => stop !== 'toolbar');
      expect(sequence.slice(firstNonToolbar, firstNonToolbar + 3), 'tab stops after the toolbar').toEqual(['summary', 'from', 'until']);

      // Visual order check for the same three stops: the summary is on the control row, above From/Until.
      const geo = await page.evaluate(() => {
        const r = (sel: string) => document.querySelector(sel)?.getBoundingClientRect() ?? null;
        return {
          summary: r('#streaming-tabpanel-history details.af-st-history-advanced > summary'),
          from: r('#streaming-tabpanel-history .af-st-custom-range input'),
        };
      });
      expect(geo.summary && geo.from, 'summary and From are laid out').toBeTruthy();
      expect(geo.summary!.bottom, 'the summary is drawn above From').toBeLessThanOrEqual(geo.from!.top + 0.5);

      // Shift+Tab from From walks back to the summary.
      await page.keyboard.press('Shift+Tab');
      expect(await describeFocus(), 'Shift+Tab from From returns to the summary').toBe('summary');

      // R6 R4.3: with Advanced open too, its panel is drawn between the control row and From/Until,
      // and its controls come between the summary and From in the tab sequence.
      await summary.click();
      await expect(filters.locator('.af-st-advanced-panel')).toBeVisible();
      const open = await filters.evaluate(root => {
        const stops = [...root.querySelectorAll<HTMLElement>('input, select, button, summary, textarea, a[href], [tabindex]')]
          .filter(el => el.tabIndex >= 0 && !(el as HTMLInputElement).disabled && el.checkVisibility())
          .map(el => {
            if (el.matches('details.af-st-history-advanced > summary')) return 'summary';
            if (el.closest('.af-st-advanced-panel')) return 'panel';
            if (el.closest('.af-st-custom-range')) return el === root.querySelector('.af-st-custom-range input') ? 'from' : 'until';
            if (el.closest('.af-st-history-toolbar')) return 'toolbar';
            return 'other';
          });
        const panel = root.querySelector('.af-st-advanced-panel')?.getBoundingClientRect();
        const from = root.querySelector('.af-st-custom-range input')?.getBoundingClientRect();
        return { stops, panelBottom: panel?.bottom ?? null, fromTop: from?.top ?? null };
      });
      const firstStop = open.stops.findIndex(stop => stop !== 'toolbar');
      const tail = open.stops.slice(firstStop);
      expect(tail[0], 'the summary follows the toolbar').toBe('summary');
      const fromAt = tail.indexOf('from');
      expect(fromAt, 'From is a tab stop').toBeGreaterThan(1);
      expect(tail.slice(1, fromAt).every(stop => stop === 'panel'), `advanced controls sit between the summary and From: ${tail.join(', ')}`).toBe(true);
      expect(tail[fromAt + 1], 'Until follows From').toBe('until');
      expect(open.panelBottom !== null && open.fromTop !== null, 'open panel and From are laid out').toBe(true);
      expect(open.panelBottom!, 'the open panel is drawn above From').toBeLessThanOrEqual(open.fromTop! + 0.5);
    });
  }

  // R4.5 / D12 in touch mode: the count line (one catalog string with the "↑ ↓ and Enter" hint) is
  // hidden. R6 R4.2 / R4.7: rows are 44px in every mode, so the ten-row viewport is 485px (45px
  // header + 10 × 44; the viewport border covers the tenth row's rule). R6 R4.5 [O4, FC5]: the
  // footer's own "{n} rows" leads "Page n · As of …", whose first line sits 18px under the divider so
  // the 44px pager centres on it.
  test('History touch-mode footer and ten-row viewport', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark', touchMode: true });
    await page.goto('/?tab=streaming');
    await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
    await page.locator('#streaming-tab-history').click();
    const tablePanel = page.locator('#streaming-tabpanel-history .af-st-history-table-panel');
    await expect(tablePanel.locator('[role="grid"]')).toBeVisible();
    const footer = await tablePanel.evaluate(panel => {
      const gridEl = panel.querySelector<HTMLElement>('.af-grid');
      const countLine = panel.querySelector<HTMLElement>(':scope > div > p');
      const foot = panel.querySelector<HTMLElement>(':scope > .af-st-table-foot');
      if (!gridEl || !foot) return null;
      const mid = (el: Element | null) => {
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return { mid: (r.top + r.bottom) / 2, left: r.left, right: r.right };
      };
      return {
        maxHeight: getComputedStyle(gridEl).maxHeight,
        countDisplay: countLine ? getComputedStyle(countLine).display : 'missing',
        footGap: foot.getBoundingClientRect().top + parseFloat(getComputedStyle(foot).paddingTop) - gridEl.getBoundingClientRect().bottom,
        footText: (foot.textContent || '').replace(/\s+/g, ' ').trim(),
        touchCount: mid(foot.querySelector('.af-st-table-count')),
        indicator: mid(foot.querySelector('.af-st-page-indicator')),
        rowHeights: [...gridEl.querySelectorAll<HTMLElement>('tbody tr:not([data-grid-spacer])')]
          .filter(tr => tr.checkVisibility())
          .map(tr => Math.round(tr.getBoundingClientRect().height * 10) / 10),
      };
    });
    expect(footer).not.toBeNull();
    expect(footer!.maxHeight).toBe('485px');
    expect(footer!.rowHeights).toHaveLength(3);
    for (const height of footer!.rowHeights) {
      expect(Math.abs(height - 44), `touch row is ${height}px`).toBeLessThanOrEqual(0.5);
    }
    expect(footer!.countDisplay, 'touch mode hides the count + keyboard hint line').toBe('none');
    const touchCount = tablePanel.locator('.af-st-table-foot .af-st-table-count');
    await expect(touchCount).toBeVisible();
    await expect(touchCount).toHaveText('3 rows');
    expect(footer!.footText, 'the footer leads with the row count').toMatch(/^3 rows\s*Page 1/);
    expect(footer!.touchCount && footer!.indicator, 'count and "Page n" are laid out').toBeTruthy();
    expect(Math.abs(footer!.touchCount!.mid - footer!.indicator!.mid), 'count and "Page n" share a line').toBeLessThanOrEqual(1);
    expect(footer!.touchCount!.right, 'the count comes before "Page n"').toBeLessThanOrEqual(footer!.indicator!.left + 0.5);
    expect(footer!.footGap).toBeGreaterThanOrEqual(-0.5);
    expect(footer!.footGap).toBeLessThanOrEqual(18);
  });

  // R6 R5.2 [S1 / R4.6]: when the width tiers hide columns (a table panel under 1378px), a faint
  // localized hint under the footer says so; at full width it is hidden. It is the table panel's
  // last child, under the footer row, inside the panel.
  for (const width of [1920, 1440, 1024, 390] as const) {
    test(`History hidden-columns hint follows the column tiers at ${width}px`, async ({ page }) => {
      await page.setViewportSize({ width, height: 900 });
      await setupSeededStreamingAudit(page, { theme: 'dark' });
      await page.goto('/?tab=streaming');
      await page.locator('#streaming-tab-history').click();
      const tablePanel = page.locator('#streaming-tabpanel-history .af-st-history-table-panel');
      await expect(tablePanel.locator('[role="grid"]')).toBeVisible();
      const hint = tablePanel.locator(':scope > p.af-v2-hint.af-st-table-hint');
      await expect(hint).toHaveCount(1);
      await expect(hint).toHaveText('Some columns are hidden at this width. Open a row for every field.');
      const layout = await tablePanel.evaluate(panel => {
        const hintEl = panel.querySelector<HTMLElement>(':scope > .af-st-table-hint');
        const foot = panel.querySelector<HTMLElement>(':scope > .af-st-table-foot');
        if (!hintEl || !foot) return null;
        const shownKeys = [...panel.querySelectorAll<HTMLElement>('th[data-grid-col]')]
          .filter(th => th.checkVisibility({ visibilityProperty: true }) && th.getBoundingClientRect().width > 0);
        const box = panel.getBoundingClientRect();
        const cs = getComputedStyle(panel);
        const h = hintEl.getBoundingClientRect();
        return {
          panelWidth: panel.clientWidth,
          columns: shownKeys.length,
          last: panel.lastElementChild === hintEl,
          visible: hintEl.checkVisibility() && h.height > 0,
          hintTop: h.top,
          hintLeft: h.left,
          hintRight: h.right,
          footBottom: foot.getBoundingClientRect().bottom,
          contentLeft: box.left + parseFloat(cs.borderLeftWidth) + parseFloat(cs.paddingLeft),
          contentRight: box.right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight),
        };
      });
      expect(layout).not.toBeNull();
      expect(layout!.last, 'the hint is the table panel\'s last child').toBe(true);
      if (layout!.panelWidth >= 1378) {
        expect(layout!.columns, 'a full-width panel shows all ten columns').toBe(10);
        expect(layout!.visible, `the hint is hidden at a ${layout!.panelWidth}px panel`).toBe(false);
      } else {
        expect(layout!.columns, `a ${layout!.panelWidth}px panel hides columns`).toBeLessThan(10);
        expect(layout!.visible, `the hint shows at a ${layout!.panelWidth}px panel`).toBe(true);
        expect(layout!.hintTop, 'the hint sits under the footer').toBeGreaterThanOrEqual(layout!.footBottom - 0.5);
        expect(Math.abs(layout!.hintLeft - layout!.contentLeft), 'the hint starts at the panel content edge').toBeLessThanOrEqual(1);
        expect(layout!.hintRight, 'the hint stays inside the panel').toBeLessThanOrEqual(layout!.contentRight + 0.5);
      }
    });
  }
});

// R5 R3.3 / R3.5: the cohort overlap caveat shows ONCE, under the "Cohort drilldowns" head (no
// longer inside the Libraries and Genres panels); every enabled cohort row ends with a faint
// decorative chevron, and identity lines start with the provider's display label.
test('History cohort drilldowns show one caveat, row chevrons and display labels', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const cohorts = page.getByRole('region', { name: 'Cohort drilldowns' });
  await expect(cohorts).toBeVisible();
  const caveat = 'Library and genre labels may overlap; their play counts can exceed the cohort total.';
  await expect(page.getByText(caveat, { exact: true })).toHaveCount(1);
  const hint = cohorts.locator(':scope > p.af-v2-hint.af-st-cohorts-hint');
  await expect(hint).toBeVisible();
  await expect(hint).toHaveText(caveat);
  expect(
    await hint.evaluate(el => el.nextElementSibling?.classList.contains('af-st-cohorts-grid') ?? false),
    'caveat sits right before the cohort grid',
  ).toBe(true);
  for (const name of ['Libraries', 'Genres']) {
    await expect(cohorts.getByRole('region', { name, exact: true })).not.toContainText(caveat);
  }

  const buttons = cohorts.locator('button.af-st-cohort-btn');
  await expect(buttons.first()).toBeVisible();
  const rows = await buttons.evaluateAll(list => list.map(btn => {
    const chev = btn.querySelector(':scope > svg.af-st-cohort-chev');
    return {
      disabled: (btn as HTMLButtonElement).disabled,
      chevrons: btn.querySelectorAll('svg.af-st-cohort-chev').length,
      hidden: chev?.getAttribute('aria-hidden') ?? null,
      chevRightGap: chev ? btn.getBoundingClientRect().right - chev.getBoundingClientRect().right : null,
    };
  }));
  expect(rows.filter(row => !row.disabled).length, 'enabled cohort rows').toBeGreaterThanOrEqual(4);
  for (const row of rows) {
    expect(row.chevrons, `${row.disabled ? 'disabled' : 'enabled'} cohort row chevrons`).toBe(row.disabled ? 0 : 1);
    if (!row.disabled) {
      expect(row.hidden, 'chevron is decorative').toBe('true');
      expect(Math.abs(row.chevRightGap! - 6), 'chevron sits 6px from the row end').toBeLessThanOrEqual(1);
    }
  }
  // Accessible names are unchanged by the icon.
  await expect(cohorts.getByRole('region', { name: 'Viewers', exact: true }).getByRole('button', { name: /^maya/ })).toBeVisible();

  const identity = cohorts.getByRole('region', { name: 'Viewers', exact: true }).locator('.af-st-cohort-meta').first();
  await expect(identity).toHaveText('Jellyfin · jf-atlas-01 · u-maya');
});

// R6 R5.2 [FC6 / R2.1]: a History row (no live session) shows its Record facts (watch time,
// evidence, policy) in the drawer's first view, right after Session, and they leave the collapsed
// "Full playback metadata" facts, so each field renders once. At 1024 the grid hides the Evidence
// and Policy columns, so the drawer is the only place they show.
test('History drawer shows the Record facts without opening Full playback metadata', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const grid = page.locator('#streaming-tabpanel-history [role="grid"]');
  await expect(grid).toBeVisible();
  await expect(grid.locator('th[data-grid-col="provenance"]')).toBeHidden();
  const row = grid.locator('tbody tr').filter({ hasText: 'Interstellar Horizon' });
  await row.locator('td[data-grid-col="startedAt"] button.af-grid-detail').click();
  const drawer = page.getByRole('dialog').filter({ has: page.locator('section.af-drawer-group') });
  await expect(drawer).toBeVisible();
  const groups = drawer.locator('section.af-drawer-group');
  const titles = (await groups.locator('h4').allTextContents()).map(t => t.trim());
  expect(titles.slice(0, 2), 'Record follows Session').toEqual(['Session', 'Record']);
  const record = groups.filter({ has: page.locator('h4', { hasText: /^Record$/ }) });
  await expect(record).toBeVisible();
  // The fixture records watch time, provenance and policy, not timestamp certainty or byte accuracy.
  expect((await record.locator('dt').allTextContents()).map(t => t.trim())).toEqual(['Watch time', 'Evidence', 'Policy']);
  for (const dd of await record.locator('dd').all()) {
    await expect(dd).toBeVisible();
    await expect(dd).not.toHaveText(/^\s*$/);
  }
  const meta = drawer.locator('details.af-st-drawer-meta');
  await expect(meta).toHaveJSProperty('open', false);
  for (const label of ['Watch time', 'Evidence', 'Policy', 'Provenance', 'Policy status']) {
    await expect(
      meta.locator('dl.af-st-drawer-meta-facts dt').filter({ hasText: new RegExp(`^\\s*${label}\\s*$`) }),
      `"${label}" is not repeated under Full playback metadata`,
    ).toHaveCount(0);
  }
});

// R6 R5.2 [F6 / R3.4]: the five cohort drilldowns leave no empty cell. Above 1200px they are 3 + 2
// (the second row two equal halves); at <=1200px 2 + 2 + 1 with the last panel spanning the row.
for (const width of [1920, 1024] as const) {
  test(`History cohort drilldowns fill their grid at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const grid = page.locator('#streaming-tabpanel-history .af-st-cohorts-grid');
    await expect(grid).toBeVisible();
    const cells = await grid.evaluate(el => {
      const r = el.getBoundingClientRect();
      const gap = parseFloat(getComputedStyle(el).columnGap) || 0;
      return {
        width: r.width,
        gap,
        panels: [...el.children].filter(child => (child as HTMLElement).checkVisibility())
          .map(child => { const b = child.getBoundingClientRect(); return { top: b.top, left: b.left, width: b.width }; }),
      };
    });
    expect(cells.panels, 'five cohort panels').toHaveLength(5);
    const [a, b, c, d, e] = cells.panels;
    const near = (x: number, y: number) => Math.abs(x - y) <= 1;
    if (width > 1200) {
      expect(near(a.top, b.top) && near(b.top, c.top), 'row 1 holds three panels').toBe(true);
      expect(near(a.width, b.width) && near(b.width, c.width), 'row 1 panels are equal').toBe(true);
      expect(near(d.top, e.top), 'row 2 holds two panels').toBe(true);
      expect(d.top, 'row 2 is under row 1').toBeGreaterThan(a.top + 1);
      expect(near(d.width, e.width), 'row 2 panels are equal halves').toBe(true);
      expect(Math.abs(d.width - (cells.width - cells.gap) / 2), 'row 2 panels fill the row').toBeLessThanOrEqual(1);
    } else {
      expect(near(a.top, b.top) && near(c.top, d.top), 'two rows of two').toBe(true);
      expect(e.top, 'the fifth panel has its own row').toBeGreaterThan(c.top + 1);
      expect(Math.abs(e.width - cells.width), 'the fifth panel spans the row').toBeLessThanOrEqual(1);
    }
  });
}

// R6 R5.2 [S4, F5 / R3.2]: on a phone the History analytics KPIs are two columns like the Live KPIs:
// the first of three tiles spans the row, the other two share the next row as halves.
test('History analytics KPIs use two columns at 390px', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const kpis = page.locator('#streaming-tabpanel-history .af-st-hist-kpis');
  await expect(kpis).toBeVisible();
  const tiles = await kpis.evaluate(el => ({
    width: el.getBoundingClientRect().width,
    gap: parseFloat(getComputedStyle(el).columnGap) || 0,
    tiles: [...el.children].map(child => { const b = child.getBoundingClientRect(); return { top: b.top, width: b.width }; }),
  }));
  expect(tiles.tiles, 'three History KPI tiles').toHaveLength(3);
  const [first, second, third] = tiles.tiles;
  expect(Math.abs(first.width - tiles.width), 'the first tile spans the row').toBeLessThanOrEqual(1);
  expect(Math.abs(second.top - third.top), 'tiles 2 and 3 share a row').toBeLessThanOrEqual(1);
  expect(second.top, 'tiles 2 and 3 sit under tile 1').toBeGreaterThan(first.top + 1);
  for (const tile of [second, third]) {
    expect(Math.abs(tile.width - (tiles.width - tiles.gap) / 2), 'tiles 2 and 3 are halves').toBeLessThanOrEqual(1);
  }
});

// R6 R5.2 [S2 / R4.15]: about 24px separate the History table panel from the next section head
// ("History analytics"), like other sections; r5 had 14px.
test('History analytics sits 24px under the table panel', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const tablePanel = page.locator('#streaming-tabpanel-history .af-st-history-stack > .af-st-history-table-panel');
  await expect(tablePanel.locator('[role="grid"]')).toBeVisible();
  await expect(page.locator('#streaming-tabpanel-history .af-st-history-analytics').first()).toBeVisible();
  const gap = await tablePanel.evaluate(panel => {
    let next = panel.nextElementSibling as HTMLElement | null;
    while (next && !(next.checkVisibility() && next.getBoundingClientRect().height > 0)) next = next.nextElementSibling as HTMLElement | null;
    return next ? next.getBoundingClientRect().top - panel.getBoundingClientRect().bottom : null;
  });
  expect(gap, 'a section follows the table panel').not.toBeNull();
  expect(Math.abs(gap! - 24), `gap under the table panel is ${gap}px`).toBeLessThanOrEqual(1);
});

// R5 R3.6: on a phone, the lone last select in the Distribution & trends filters ("Media") spans
// the full row; Window and Method stay half width.
test('Streaming trends filters give the lone last select a full row at 390px', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  const filters = page.locator('.af-st-filters[role="group"]').first();
  await filters.scrollIntoViewIfNeeded();
  await expect(filters).toBeVisible();
  const widths = await filters.evaluate(el => {
    const style = getComputedStyle(el);
    const content = el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const labels = [...el.querySelectorAll<HTMLElement>(':scope > label.af-v2-select--inline')];
    return { content, labels: labels.map(label => label.getBoundingClientRect().width) };
  });
  expect(widths.labels).toHaveLength(3);
  const [windowWidth, methodWidth, mediaWidth] = widths.labels;
  expect(Math.abs(mediaWidth - widths.content), `Media spans the ${widths.content}px row`).toBeLessThanOrEqual(1);
  expect(windowWidth, 'Window is half width').toBeLessThan(widths.content * 0.6);
  expect(Math.abs(windowWidth - methodWidth), 'Window and Method are equal halves').toBeLessThanOrEqual(1);
});

// R5 R4.2 / R4.8: User bindings show the provider's display label. On desktop the table has five
// columns (AF user ID, Provider, Server ID, Provider user ID, Actions) and is unchanged.
// R7 R4.3 [P4, S4, F13]: at <=640px the Provider, Server ID and Provider user ID columns are
// hidden, and the first cell stacks the binding: "#2 (maya)", then "Jellyfin · jf-atlas-01" as
// faint meta, then a VISIBLE "Provider user ID" label and the mono id. The id is one line: a
// 12-character id is whole (beside the label in en/zh/dk, under it in de/es/fr), and a 32-character
// Jellyfin/Emby id ends in an ellipsis short of the sticky Actions cell, with its full value as
// the span's text and `title`. r6 broke ids mid-token ("7f3a91c0c2 / 1e") behind an sr-only label.
// R8 R5.2 [R4.7; S7-6, FC7-4]: on phones the id has its own line in the stacked cell, so a
// 32-character id WRAPS (`overflow-wrap: anywhere`) and shows whole, never ellipsized beside Delete;
// a 12-character id stays one line. Desktop (1440) is unchanged.
const SHORT_PROVIDER_USER_ID = '7f3a91c0c21e';
const LONG_PROVIDER_USER_ID = '4f9c2b7e81d34a6c9e05b1f7a2c8d3e6';
for (const width of [390, 360, 1440] as const) {
  test(`Streaming User bindings show the provider label and the provider user id at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    // Registered after the seeded routes, so it wins (Playwright matches the newest route first).
    await page.route('**/api/v1/admin/streaming/user-links', route => route.fulfill({
      json: {
        links: [
          { afUserId: 2, afUsername: 'maya', provider: 'jellyfin', serverId: 'jf-atlas-01', providerUserId: SHORT_PROVIDER_USER_ID },
          { afUserId: 3, afUsername: 'sam', provider: 'emby', serverId: 'em-nova-01', providerUserId: LONG_PROVIDER_USER_ID },
        ],
      },
    }));
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-administration').click();
    await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
    await page.evaluate(() => {
      const details = document.querySelector<HTMLDetailsElement>('#streaming-tabpanel-administration [data-admin-section="bindings"] details')
        ?? document.querySelector<HTMLDetailsElement>('#streaming-tabpanel-administration details[data-admin-section="bindings"]');
      if (details) details.open = true;
    });
    const section = page.locator('[data-admin-section="bindings"]');
    const row = section.locator('table tbody tr').filter({ hasText: '#2 (maya)' });
    const longRow = section.locator('table tbody tr').filter({ hasText: '#3 (sam)' });
    await expect(row).toBeVisible();
    await expect(longRow).toBeVisible();
    await expect(row.locator('td.af-st-binding-user .af-st-binding-name')).toHaveText('#2 (maya)');
    // The id span carries the full value as its text and title at every width.
    await expect(row.locator('.af-st-binding-remote-id')).toHaveAttribute('title', SHORT_PROVIDER_USER_ID);
    await expect(longRow.locator('.af-st-binding-remote-id')).toHaveAttribute('title', LONG_PROVIDER_USER_ID);
    await expect(longRow.locator('.af-st-binding-remote-id')).toHaveText(LONG_PROVIDER_USER_ID);

    // The bindings form's Provider select shows display labels over unchanged API values.
    const providerSelect = section.locator('select').filter({ has: page.locator('option[value="plex"]') }).first();
    expect(await providerSelect.locator('option').evaluateAll(options =>
      options.map(option => [(option as HTMLOptionElement).value, (option.textContent || '').trim()]))).toEqual([
      ['jellyfin', 'Jellyfin'], ['emby', 'Emby'], ['plex', 'Plex'],
    ]);

    const visibleHeads = () => section.locator('table thead th').evaluateAll(ths => ths
      .filter(th => (th as HTMLElement).checkVisibility() && th.getBoundingClientRect().width > 0)
      .map(th => (th.textContent || '').replace(/\s+/g, ' ').trim()));

    if (width === 1440) {
      expect(await visibleHeads()).toEqual(['AF user ID', 'Provider', 'Server ID', 'Provider user ID', 'Actions']);
      await expect(row.locator('td.af-st-binding-provider')).toHaveText('Jellyfin');
      await expect(row.locator('td.af-st-binding-server')).toHaveText('jf-atlas-01');
      await expect(row.locator('td.af-st-binding-remote-col')).toHaveText(SHORT_PROVIDER_USER_ID);
      await expect(longRow.locator('td.af-st-binding-remote-col')).toHaveText(LONG_PROVIDER_USER_ID);
      // The first cell's meta and id lines are desktop-hidden; it reads "#2 (maya)" only.
      await expect(row.locator('.af-st-binding-meta')).toBeHidden();
      await expect(row.locator('.af-st-binding-remote')).toBeHidden();
      expect(await row.locator('td.af-st-binding-user').evaluate(td => (td as HTMLElement).innerText.trim())).toBe('#2 (maya)');
      return;
    }

    // Phone: only the stacked binding and Actions show.
    expect(await visibleHeads()).toEqual(['AF user ID', 'Actions']);
    for (const cls of ['af-st-binding-provider', 'af-st-binding-server', 'af-st-binding-remote-col']) {
      await expect(row.locator(`td.${cls}`)).toBeHidden();
    }
    await expect(row.locator('.af-st-binding-meta')).toBeVisible();
    expect(await row.locator('.af-st-binding-meta').evaluate(el => (el.textContent || '').replace(/\s+/g, ' ').trim())).toBe('Jellyfin · jf-atlas-01');

    const measure = (tr: Element) => {
      const name = tr.querySelector<HTMLElement>('.af-st-binding-name');
      const meta = tr.querySelector<HTMLElement>('.af-st-binding-meta');
      const label = tr.querySelector<HTMLElement>('.af-st-binding-remote-label');
      const id = tr.querySelector<HTMLElement>('.af-st-binding-remote-id');
      const actions = tr.querySelector<HTMLElement>('td:last-child');
      const wrap = tr.closest<HTMLElement>('.af-st-table-wrap');
      if (!name || !meta || !label || !id || !actions || !wrap) return null;
      const style = getComputedStyle(id);
      const range = document.createRange();
      range.selectNodeContents(id);
      const rects = [...range.getClientRects()].filter(r => r.width > 0);
      const tops = new Set(rects.map(r => Math.round(r.top)));
      const l = label.getBoundingClientRect();
      const i = id.getBoundingClientRect();
      const cell = tr.querySelector<HTMLElement>('td.af-st-binding-user')?.getBoundingClientRect();
      return {
        metaTop: meta.getBoundingClientRect().top,
        nameBottom: name.getBoundingClientRect().bottom,
        metaBottom: meta.getBoundingClientRect().bottom,
        metaFaint: getComputedStyle(meta).color !== getComputedStyle(name).color,
        labelText: (label.textContent || '').trim(),
        labelShown: label.checkVisibility() && l.width > 0 && l.height > 0,
        labelTop: l.top,
        labelRight: l.right,
        idLeft: i.left,
        idHeight: i.height,
        idText: (id.textContent || '').trim(),
        idLines: tops.size,
        idClipped: id.scrollWidth > id.clientWidth + 0.5,
        idEllipsis: style.textOverflow,
        // R8 R4.7: the painted glyphs, not just the span box, end left of Actions and in the cell.
        idTextRight: rects.length ? Math.max(...rects.map(r => r.right)) : i.right,
        idTextLeft: rects.length ? Math.min(...rects.map(r => r.left)) : i.left,
        cellLeft: cell?.left ?? null,
        idWrap: style.overflowWrap,
        idRight: i.right,
        idTop: i.top,
        idFontSize: style.fontSize,
        idMono: /mono/i.test(style.fontFamily),
        actionsLeft: actions.getBoundingClientRect().left,
        actionsSticky: getComputedStyle(actions).position === 'sticky',
        wrapOverflow: wrap.scrollWidth - wrap.clientWidth,
      };
    };
    const short = await row.evaluate(measure);
    const long = await longRow.evaluate(measure);
    for (const [name, m, full] of [['12-character', short, SHORT_PROVIDER_USER_ID], ['32-character', long, LONG_PROVIDER_USER_ID]] as const) {
      const at = `${width}px ${name} id`;
      expect(m, at).not.toBeNull();
      expect(m!.metaTop, `${at}: meta line under the user`).toBeGreaterThanOrEqual(m!.nameBottom - 0.5);
      expect(m!.metaFaint, `${at}: meta is faint`).toBe(true);
      expect(m!.labelShown, `${at}: the "Provider user ID" label is visible`).toBe(true);
      expect(m!.labelText, `${at}: label text`).toBe('Provider user ID');
      expect(m!.labelTop, `${at}: label line under the meta line`).toBeGreaterThanOrEqual(m!.metaBottom - 0.5);
      expect(m!.idTop, `${at}: id is not above its label`).toBeGreaterThanOrEqual(m!.labelTop - 4);
      expect(m!.idText, `${at}: full text`).toBe(full);
      expect(m!.idFontSize).toBe('12px');
      expect(m!.idMono, `${at}: mono`).toBe(true);
      expect(m!.actionsSticky, `${at}: Actions is sticky`).toBe(true);
      expect(m!.idRight, `${at}: ends left of the sticky Actions cell`).toBeLessThanOrEqual(m!.actionsLeft + 0.5);
      expect(m!.idTextRight, `${at}: the id's glyphs end left of the sticky Actions cell`).toBeLessThanOrEqual(m!.actionsLeft + 0.5);
      expect(m!.cellLeft, `${at}: stacked cell`).not.toBeNull();
      expect(m!.idTextLeft, `${at}: the id's glyphs start inside the stacked cell`).toBeGreaterThanOrEqual(m!.cellLeft! - 0.5);
      // R8 R4.7: whole on every line, never clipped or ellipsized.
      expect(m!.idClipped, `${at}: whole, not clipped`).toBe(false);
      expect(m!.idEllipsis, `${at}: never ellipsized`).not.toBe('ellipsis');
      expect(m!.wrapOverflow, `${at}: the bindings table does not scroll sideways`).toBeLessThanOrEqual(0);
    }
    expect(short!.idLines, `${width}px the 12-character id stays one line`).toBe(1);
    expect(short!.idHeight, `${width}px the 12-character id is one line high`).toBeLessThanOrEqual(17);
    // In en at 390 the 12-character id fits beside its label, on the label's line.
    if (width === 390) {
      expect(Math.abs(short!.idTop - short!.labelTop), `${width}px the 12-character id shares the label's line`).toBeLessThanOrEqual(4);
      expect(short!.idLeft, `${width}px the 12-character id sits after its label`).toBeGreaterThanOrEqual(short!.labelRight - 0.5);
    }
    expect(long!.idWrap, `${width}px the 32-character id may break anywhere`).toBe('anywhere');
    // B4, both engines: one line of its own at 390 in en, two at 360.
    expect(long!.idLines, `${width}px the 32-character id wraps instead of an ellipsis`).toBeGreaterThanOrEqual(1);
    expect(long!.idLines, `${width}px the 32-character id wraps to two lines at most`).toBeLessThanOrEqual(2);
    if (width === 390) expect(long!.idLines, '390px the 32-character id is one line in en').toBe(1);
  });
}

// R5 R4.6: Administration form actions are right-aligned like the Save buttons, except "Export
// native JSON archive", which heads the Archive and restore form (with its hint under it).
test('Streaming Administration form actions align to the form end at 1920px', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-administration').click();
  await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
  await page.evaluate(() => {
    for (const details of document.querySelectorAll<HTMLDetailsElement>('#streaming-tabpanel-administration details')) {
      details.open = true;
    }
  });
  await expect(page.getByRole('button', { name: 'Generate server dry-run diff', exact: true })).toBeVisible();
  const rows = await page.evaluate(() => {
    const names = [
      'Validate and preview normalized batch',
      'Sync Jellyfin item summaries & metadata',
      'Preview restore diff',
      'Generate server dry-run diff',
      'Export native JSON archive',
    ];
    const buttons = [...document.querySelectorAll<HTMLButtonElement>('#streaming-tabpanel-administration button')];
    return names.map(name => {
      const button = buttons.find(btn => (btn.textContent || '').replace(/\s+/g, ' ').trim() === name);
      const actions = button?.closest<HTMLElement>('.af-st-form-actions');
      if (!button || !actions) return { name, found: false, leftGap: 0, rightGap: 0 };
      const style = getComputedStyle(actions);
      const a = actions.getBoundingClientRect();
      const b = button.getBoundingClientRect();
      return {
        name,
        found: true,
        leftGap: b.left - (a.left + parseFloat(style.paddingLeft)),
        rightGap: a.right - parseFloat(style.paddingRight) - b.right,
      };
    });
  });
  for (const row of rows) {
    expect(row.found, `${row.name} sits in .af-st-form-actions`).toBe(true);
    if (row.name === 'Export native JSON archive') {
      expect(Math.abs(row.leftGap), `${row.name} stays at the start`).toBeLessThanOrEqual(1);
    } else {
      expect(Math.abs(row.rightGap), `${row.name} ends at the form's end`).toBeLessThanOrEqual(1);
    }
  }
});

// ---------------------------------------------------------------------------------------------
// Round 7 (B5 R5.3) specs.
// ---------------------------------------------------------------------------------------------

// Measures horizontal overflow of `#main-content` the way `capture_streaming.mjs` reports
// `mainOverflow` (R5.2): main scrolls sideways, main is wider than the viewport, or a rendered
// descendant pokes past main's client box with no horizontally clipping ancestor between it and
// main. A `pre` that scrolls inside its card is clipped by itself, so only its own box counts.
function measureMainContentOverflow() {
  const main = document.querySelector<HTMLElement>('#main-content');
  if (!main) return null;
  const mr = main.getBoundingClientRect();
  const left = mr.left + main.clientLeft;
  const right = Math.min(left + main.clientWidth, window.innerWidth);
  const offenders: { el: string; pastPx: number; width: number }[] = [];
  for (const el of main.querySelectorAll<HTMLElement>('*')) {
    const cs = getComputedStyle(el);
    if (cs.display === 'none' || cs.visibility === 'hidden' || cs.position === 'fixed') continue;
    const r = el.getBoundingClientRect();
    if (r.width <= 1 || r.height <= 1) continue;
    const past = Math.max(r.right - right, left - r.left);
    if (past <= 1) continue;
    let clipped = false;
    for (let a = el.parentElement; a && a !== main; a = a.parentElement) {
      if (getComputedStyle(a).overflowX !== 'visible') { clipped = true; break; }
    }
    if (clipped) continue;
    const cls = typeof el.className === 'string' ? el.className.trim().split(/\s+/).slice(0, 3).join('.') : '';
    offenders.push({ el: `${el.tagName.toLowerCase()}${cls ? `.${cls}` : ''}`, pastPx: Math.round(past), width: Math.round(r.width) });
  }
  return {
    viewport: window.innerWidth,
    mainWidth: Math.round(mr.width * 10) / 10,
    mainWiderThanViewportPx: Math.max(0, Math.round(mr.right - window.innerWidth), Math.round(-mr.left)),
    mainScrollOverflowPx: main.scrollWidth - main.clientWidth,
    docOverflowPx: document.documentElement.scrollWidth - window.innerWidth,
    offenders: offenders.slice(0, 12),
    offenderCount: offenders.length,
  };
}

// R7 R5.3 [R4.2; S1, P2, F1]: in r6 the phone Administration "Current import capabilities and
// checkpoints" `<pre>` ran past its card to the screen edge (#main-content 393px in a 390px
// viewport) because `.af-st-sub-disclosure` had no `minmax(0, 1fr)` track. With every section
// and every nested disclosure open, nothing inside #main-content may be wider than its client
// box, and each `pre` whose JSON is wider than the card must scroll inside it.
// B4 r7: at 360 a second level overflowed too (`.af-st-form` / `.af-st-admin-body` auto tracks; de
// "Exportieren Sie das native JSON-Archiv" 12px past its card), so 360 and de/zh/fr join en at 390.
type AdminOverflowCase = { width: 390 | 360; theme: 'dark' | 'light'; mode: 'fine' | 'touch'; locale: 'en' | 'de' | 'zh' | 'fr' };
const ADMIN_OVERFLOW_CASES: AdminOverflowCase[] = [
  ...(['dark', 'light'] as const).flatMap(theme => (['fine', 'touch'] as const).map(mode => ({ width: 390 as const, theme, mode, locale: 'en' as const }))),
  { width: 390, theme: 'light', mode: 'fine', locale: 'de' },
  { width: 360, theme: 'dark', mode: 'fine', locale: 'en' },
  { width: 360, theme: 'dark', mode: 'touch', locale: 'en' },
  { width: 360, theme: 'light', mode: 'touch', locale: 'de' },
  { width: 360, theme: 'dark', mode: 'touch', locale: 'zh' },
  { width: 360, theme: 'light', mode: 'fine', locale: 'fr' },
];
for (const { width, theme, mode, locale } of ADMIN_OVERFLOW_CASES) {
  {
    test(`Streaming Administration has no overflow in #main-content at ${width}px with every section open in ${theme} ${mode} mode${locale === 'en' ? '' : ` in ${locale}`}`, async ({ page }) => {
      await page.setViewportSize({ width, height: 844 });
      await setupSeededStreamingAudit(page, { theme, touchMode: mode === 'touch', locale });
      // Real-length JSON (the seeded fixture's empty arrays cannot overflow anything): long
      // provider ids and checkpoints, as `capture_streaming.mjs` serves for mobile-administration.
      await page.route('**/api/v1/admin/streaming/imports/status', route => route.fulfill({
        json: {
          maxBatchEvents: 500,
          capabilities: [
            { provider: 'jellyfin', serverId: 'jf-atlas-01', jsonBatchImportSupported: true },
            { provider: 'emby', serverId: '4f9c2b7e81d34a6c9e05b1f7a2c8d3e6', jsonBatchImportSupported: true },
          ],
          checkpoints: [
            { provider: 'jellyfin', serverId: 'jf-atlas-01', source: 'jellystat', checkpoint: 'js-2026-11-30T00:00:00Z' },
            { provider: 'plex', serverId: 'px-atlas-01', source: 'tautulli', checkpoint: 'tt-row-18420-0b6f8e2a4c1d9f7e3a5b' },
          ],
        },
      }));
      await page.goto('/?tab=streaming');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html[data-touch-mode="true"]')).toHaveCount(mode === 'touch' ? 1 : 0);
      await page.locator('#streaming-tab-administration').click();
      await expect(page.locator('#streaming-tabpanel-administration [data-admin-section]').first()).toBeVisible();
      const openAll = () => page.evaluate(() => {
        for (const details of document.querySelectorAll<HTMLDetailsElement>('#streaming-tabpanel-administration details')) {
          details.open = true;
        }
      });
      // Repeated: nested disclosures (the sub-disclosures inside a section) mount with their
      // section. Locale-neutral: the capabilities JSON is the sub-disclosure `pre` holding the id.
      const capabilities = page.locator('#streaming-tabpanel-administration details.af-st-sub-disclosure pre')
        .filter({ hasText: '4f9c2b7e81d34a6c9e05b1f7a2c8d3e6' });
      await expect.poll(async () => {
        await openAll();
        return capabilities.count();
      }, { message: 'the nested import-capabilities disclosure mounts' }).toBeGreaterThan(0);
      await openAll();
      await expect(capabilities.first()).toBeVisible();
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

      const overflow = await page.evaluate(measureMainContentOverflow);
      expect(overflow, '#main-content exists').not.toBeNull();
      const label = `${theme} ${mode} ${locale} ${width}px Administration`;
      expect(overflow!.mainWiderThanViewportPx, `${label}: #main-content is ${overflow!.mainWidth}px in a ${width}px viewport`).toBeLessThanOrEqual(1);
      expect(overflow!.mainScrollOverflowPx, `${label}: #main-content scrolls sideways`).toBeLessThanOrEqual(1);
      expect(overflow!.docOverflowPx, `${label}: the document scrolls sideways`).toBeLessThanOrEqual(1);
      expect(overflow!.offenders, `${label}: elements wider than #main-content`).toEqual([]);

      const pres = await page.locator('#streaming-tabpanel-administration pre').evaluateAll(list => list
        .filter(pre => (pre as HTMLElement).checkVisibility())
        .map(pre => {
          const el = pre as HTMLElement;
          const card = el.closest<HTMLElement>('.af-v2-panel, details[data-admin-section], .af-st-sub-disclosure') ?? el.parentElement!;
          const r = el.getBoundingClientRect();
          const c = card.getBoundingClientRect();
          return {
            text: (el.textContent || '').trim().slice(0, 40),
            right: r.right,
            left: r.left,
            cardLeft: c.left + card.clientLeft,
            cardRight: c.left + card.clientLeft + card.clientWidth,
            wider: el.scrollWidth > el.clientWidth + 1,
            overflowX: getComputedStyle(el).overflowX,
          };
        }));
      expect(pres.length, 'Administration renders its JSON previews').toBeGreaterThan(0);
      for (const pre of pres) {
        expect(pre.right, `${label}: pre "${pre.text}" stays inside its card`).toBeLessThanOrEqual(pre.cardRight + 0.5);
        expect(pre.left, `${label}: pre "${pre.text}" stays inside its card`).toBeGreaterThanOrEqual(pre.cardLeft - 0.5);
        if (pre.wider) {
          expect(['auto', 'scroll'], `${label}: pre "${pre.text}" scrolls inside its card`).toContain(pre.overflowX);
        }
      }
    });
  }
}

// Issue #20: History grid placeholder changed to "Filter this page"; touch-mode row count hides while filled.
test('History touch-mode row count hides while Filter this page has text', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark', touchMode: true });
  await page.goto('/?tab=streaming');
  await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
  await page.locator('#streaming-tab-history').click();
  const tablePanel = page.locator('#streaming-tabpanel-history .af-st-history-table-panel');
  await expect(tablePanel.locator('[role="grid"]')).toBeVisible();
  const touchCount = tablePanel.locator('.af-st-table-foot .af-st-table-count');
  await expect(touchCount).toBeVisible();
  await expect(touchCount).toHaveText('3 rows');

  const filter = tablePanel.getByPlaceholder('Filter this page', { exact: true });
  await expect(filter).toHaveCount(1);
  await filter.fill('Interstellar');
  await expect(touchCount, 'the page row count hides while the grid filter has text').toBeHidden();
  // The rest of the footer stays: "Page n" and the pager.
  await expect(tablePanel.locator('.af-st-table-foot .af-st-page-indicator')).toBeVisible();

  await filter.fill('');
  await expect(touchCount, 'the row count returns when the filter is cleared').toBeVisible();
  await expect(touchCount).toHaveText('3 rows');
});

// R7 R5.3 [R4.8; S8, F10]: the "Review exact administrative request" modal offers a ghost Cancel
// left of the primary "Apply reviewed change", as the server settings modal does. Cancel closes it
// and sends nothing. Checked for the tracking-policy review and the binding-delete review.
test('Streaming review modal offers a ghost Cancel left of Apply reviewed change', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  const writes: string[] = [];
  page.on('request', request => {
    if (/\/api\/v1\/admin\/streaming\/(policies|user-links)/.test(request.url()) && request.method() !== 'GET') {
      writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
    }
  });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-administration').click();
  await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
  await page.evaluate(() => {
    for (const details of document.querySelectorAll<HTMLDetailsElement>('#streaming-tabpanel-administration details[data-admin-section]')) {
      details.open = true;
    }
  });

  const checkCancel = async (open: () => Promise<void>, label: string) => {
    await open();
    const dialog = page.getByRole('dialog', { name: /Review exact administrative request/ });
    await expect(dialog, `${label}: the review modal opens`).toBeVisible();
    const cancel = dialog.getByRole('button', { name: 'Cancel', exact: true });
    const apply = dialog.getByRole('button', { name: 'Apply reviewed change', exact: true });
    await expect(cancel, `${label}: the review modal has a Cancel`).toBeVisible();
    await expect(apply).toBeVisible();
    const geometry = await cancel.evaluate((btn, applyHandle) => {
      const c = btn.getBoundingClientRect();
      const a = (applyHandle as HTMLElement).getBoundingClientRect();
      return {
        sameLine: Math.abs((c.top + c.bottom) / 2 - (a.top + a.bottom) / 2),
        cancelRight: c.right,
        applyLeft: a.left,
        primary: btn.classList.contains('af-v2-btn-primary'),
        ghost: btn.getAttribute('data-variant') === 'ghost' || [...btn.classList].some(cls => /ghost/.test(cls)),
      };
    }, await apply.elementHandle());
    expect(geometry.sameLine, `${label}: Cancel shares the primary's line`).toBeLessThanOrEqual(1);
    expect(geometry.cancelRight, `${label}: Cancel sits left of Apply reviewed change`).toBeLessThanOrEqual(geometry.applyLeft);
    expect(geometry.primary, `${label}: Cancel is not a second primary`).toBe(false);
    expect(geometry.ghost, `${label}: Cancel is a ghost button`).toBe(true);
    await cancel.click();
    await expect(dialog, `${label}: Cancel closes the review modal`).toBeHidden();
  };

  await checkCancel(async () => {
    await page.getByLabel('Minimum watch (secs)').fill('60');
    await page.getByRole('button', { name: 'Save tracking policy', exact: true }).click();
  }, 'tracking policy');
  await checkCancel(async () => {
    await page.getByRole('button', { name: 'Delete binding for #2 (maya)' }).click();
  }, 'binding delete');
  expect(writes, 'Cancel sends no administrative write').toEqual([]);
});

// R7 R5.3 [R3.1; P3, S3, F7]: where the History analytics chart grid is two columns (<=1200px,
// e.g. 1024), the three trend charts laid out 2 + 1 with an empty slot about 440 x 265px. Every
// row of the grid must now be filled edge to edge, whatever the arrangement; 1440 (three columns)
// is the control. 1280 at B3's request (notes/requests-B5.md, r7).
for (const width of [1024, 1280, 1440] as const) {
  test(`History analytics chart grid leaves no orphan slot at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const grid = page.locator('#streaming-tabpanel-history .af-st-history-analytics div:has(> .af-st-chart-panel)').first();
    await grid.scrollIntoViewIfNeeded();
    await expect(grid).toBeVisible();
    const layout = await grid.evaluate(el => {
      const r = el.getBoundingClientRect();
      const s = getComputedStyle(el);
      const contentLeft = r.left + el.clientLeft + parseFloat(s.paddingLeft);
      const contentRight = r.left + el.clientLeft + el.clientWidth - parseFloat(s.paddingRight);
      return {
        contentLeft,
        contentRight,
        gap: parseFloat(s.columnGap) || 0,
        panels: [...el.children].filter(child => (child as HTMLElement).checkVisibility())
          .map(child => {
            const b = child.getBoundingClientRect();
            return { top: b.top, left: b.left, right: b.right, height: b.height, title: child.querySelector('h3')?.textContent?.trim() ?? '' };
          }),
      };
    });
    expect(layout.panels, 'three trend charts').toHaveLength(3);
    const rows: (typeof layout.panels)[] = [];
    for (const panel of [...layout.panels].sort((a, b) => a.top - b.top || a.left - b.left)) {
      const row = rows.find(list => Math.abs(list[0].top - panel.top) <= 1);
      if (row) row.push(panel); else rows.push([panel]);
    }
    if (width <= 1200) {
      expect(rows.length, 'the two-column tier wraps the charts onto more than one row').toBeGreaterThan(1);
    }
    for (const row of rows) {
      row.sort((a, b) => a.left - b.left);
      const names = row.map(p => p.title).join(' + ');
      expect(Math.abs(row[0].left - layout.contentLeft), `${width}px row [${names}] starts at the grid's start`).toBeLessThanOrEqual(1);
      expect(Math.abs(layout.contentRight - row[row.length - 1].right), `${width}px row [${names}] ends at the grid's end (no orphan slot)`).toBeLessThanOrEqual(1);
      for (let i = 1; i < row.length; i += 1) {
        expect(Math.abs(row[i].left - row[i - 1].right - layout.gap), `${width}px row [${names}] has no hole between charts`).toBeLessThanOrEqual(1);
      }
    }
  });
}

// R7 R5.3 [R3.1 audit; B3 request]: every Streaming panel grid fills each row it uses. For every
// visible `.af-st-grid-3`, `.af-st-grid-2e` and `section.af-st-kpis` on Live and History, the
// children are grouped by row, and each row's widths plus its column gaps equal the grid's content
// width (±2px), so no orphan slot remains (e.g. Live's five KPI tiles at 1280 are 3 + 2 with
// tiles 4 and 5 as equal halves). `.af-st-lib-grid` is excluded on purpose: it keeps the
// `data-cols` columns aligned across servers (`library_grid_columns`).
// R8 R3.1 [S7-3, F7; B3]: the Live KPI strip (`.af-live-summary-grid`) is excluded too: it is now
// 3 + 2 on EQUAL tracks at 901–1320px, with a short last row by design, like the target. The
// "equal tracks" spec at the end of this file checks it and the library tiles instead.
for (const width of [1024, 1280] as const) {
  test(`Streaming panel grids fill every row on Live and History at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await expect(page.getByTestId('live-session-card').first()).toBeVisible();
    const audit = (panelSelector: string) => page.evaluate(selector => {
      const panel = document.querySelector(selector);
      if (!panel) return null;
      const grids = [...panel.querySelectorAll<HTMLElement>('.af-st-grid-3, .af-st-grid-2e, section.af-st-kpis')]
        .filter(el => !el.classList.contains('af-st-lib-grid') && !el.closest('.af-st-lib-grid'))
        .filter(el => !el.classList.contains('af-live-summary-grid'))
        .filter(el => el.checkVisibility() && getComputedStyle(el).display.includes('grid'));
      return grids.map(el => {
        const r = el.getBoundingClientRect();
        const s = getComputedStyle(el);
        const contentWidth = el.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
        const gap = parseFloat(s.columnGap) || 0;
        const kids = [...el.children]
          .filter(child => (child as HTMLElement).checkVisibility() && getComputedStyle(child).position !== 'absolute')
          .map(child => { const b = child.getBoundingClientRect(); return { top: Math.round(b.top), width: b.width }; })
          .filter(kid => kid.width > 0);
        const rows: { top: number; widths: number[] }[] = [];
        for (const kid of kids) {
          const row = rows.find(rw => Math.abs(rw.top - kid.top) <= 1);
          if (row) row.widths.push(kid.width); else rows.push({ top: kid.top, widths: [kid.width] });
        }
        const cls = el.className.trim().split(/\s+/).join('.');
        const heading = el.closest('section')?.querySelector('h2, h3')?.textContent?.trim() ?? '';
        return {
          grid: `${el.tagName.toLowerCase()}.${cls}${heading ? ` [${heading}]` : ''} @${Math.round(r.top)}`,
          contentWidth,
          rows: rows.map(rw => ({
            count: rw.widths.length,
            filled: Math.round((rw.widths.reduce((a, b) => a + b, 0) + gap * (rw.widths.length - 1)) * 10) / 10,
          })),
        };
      });
    }, panelSelector);

    const check = async (tab: string) => {
      const grids = await audit(`#streaming-tabpanel-${tab}`);
      expect(grids, `${tab} tab panel exists`).not.toBeNull();
      expect(grids!.length, `${tab} has panel grids to audit`).toBeGreaterThan(0);
      const holes = grids!.flatMap(g => g.rows
        .filter(row => Math.abs(row.filled - g.contentWidth) > 2)
        .map(row => `${g.grid}: a row of ${row.count} fills ${row.filled}px of ${Math.round(g.contentWidth)}px`));
      expect(holes, `${tab} at ${width}px: panel grid rows with an empty slot`).toEqual([]);
    };

    await check('live');
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history .af-st-chart-panel').first()).toBeVisible();
    await check('history');
  });
}

// R7 R5.3 [R1.1; P5, S6, F4]: de/dk/es/fr durations put a NO-BREAK space (U+00A0) between each
// number and its unit ("2 Std. 20 Min."); r6 glued them ("2Std. 20Min."). An ordinary space still
// separates the two parts, and en and zh stay compact. Playwright's string `toHaveText` normalises
// U+00A0 to a space, so this reads the raw `textContent`. The History header's watch-time figure
// comes from a catalog key with plain spaces and is out of scope.
const HISTORY_WATCHED_RAW: Record<'en' | 'de' | 'dk' | 'es' | 'fr' | 'zh', string[]> = {
  // Fixture watchedSecs: 8400, 3480, 6240.
  en: ['2h 20m', '58m', '1h 44m'],
  zh: ['2小时 20分钟', '58分钟', '1小时 44分钟'],
  de: ['2 Std. 20 Min.', '58 Min.', '1 Std. 44 Min.'],
  dk: ['2 t. 20 min.', '58 min.', '1 t. 44 min.'],
  es: ['2 h 20 min', '58 min', '1 h 44 min'],
  fr: ['2 h 20 min', '58 min', '1 h 44 min'],
};
for (const locale of ['de', 'dk', 'es', 'fr', 'en', 'zh'] as const) {
  test(`History Watched durations keep each number with its unit in ${locale}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const cells = page.locator('#streaming-tabpanel-history [role="grid"] td[data-grid-col="watchedSecs"]');
    await expect(cells).toHaveCount(3);
    await expect(cells.first()).toBeVisible();
    const raw = await cells.evaluateAll(tds => tds.map(td => (td.textContent || '').trim()));
    expect([...raw].sort(), `${locale} raw Watched text`).toEqual([...HISTORY_WATCHED_RAW[locale]].sort());
    for (const value of raw) {
      if (locale !== 'en' && locale !== 'zh') {
        // Neither glued ("2Std.") nor a breakable ordinary space between a number and its unit.
        expect(value, `${locale} "${value}" keeps each number with its unit`).not.toMatch(/\d[ \p{L}]/u);
      }
      if (locale === 'de') {
        expect(value, `de "${value}"`).toMatch(/^\d+ (T\.|Std\.|Min\.|Sek\.)( \d+ (Std\.|Min\.|Sek\.))?$/);
      }
    }
  });
}

// R7 R5.3 [R4.4; F3, S9]: on a phone the History head's three buttons (New snapshot, Export CSV ·
// all matches, Export JSON · this page) are one row of equal thirds with their icons hidden, the
// filter note moves inside "Advanced archive filters", and the grid starts higher. B4 measured the
// grid header (thead top, page coordinates, 390×844, en) at 757 touch / 667 fine (r6 868 / 750).
// The de CSV label is shortened ("CSV exportieren · alle Treffer") so no button passes 3 lines.
// Issue #20 phone History head: scope stacks visibly as line 2 (`all matches`, `this page`) while
// `.af-st-btn-scope-sep` keeps the accessible name `"Export CSV · all matches"` / `"Export JSON · this page"`.
// Both the main filter note ("Archive filters apply after leaving the field.") and the Advanced snapshot
// note ("Pagination and analytics stay on the active snapshot until you start a new one.") stay clear.
const HISTORY_HEAD_NAMES: Record<'en' | 'de', RegExp[]> = {
  en: [/^New snapshot$/, /^Export CSV\s*·\s*all matches$/, /^Export JSON\s*·\s*this page$/],
  de: [/^Neuer Schnappschuss$/, /^CSV exportieren\s*·\s*alle Treffer$/, /^JSON exportieren\s*·\s*diese Seite$/],
};
for (const width of [390, 360] as const) for (const mode of ['fine', 'touch'] as const) for (const locale of ['en', 'de'] as const) {
  test(`History phone head stacks scope and keeps helper notes at ${width}px ${mode} in ${locale}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale, touchMode: mode === 'touch' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    const historyPanel = page.locator('#streaming-tabpanel-history');
    await expect(historyPanel.locator('[role="grid"]')).toBeVisible();
    const head = await page.evaluate(() => {
      const tools = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-stack > .af-v2-section-head > .af-v2-tools');
      const thead = document.querySelector<HTMLElement>('#streaming-tabpanel-history [role="grid"] thead');
      if (!tools || !thead) return null;
      const paintedTextLines = (btn: HTMLElement) => {
        const shown = (el: Element | null) => {
          for (let node = el; node && node !== btn.parentElement; node = node.parentElement) {
            if (!(node as HTMLElement).checkVisibility({ checkOpacity: true, visibilityProperty: true })) return false;
            const r = node.getBoundingClientRect();
            if (r.width <= 1 || r.height <= 1) return false;
            const cs = getComputedStyle(node);
            if ((cs.clip !== 'auto' && cs.clip !== '') || (cs.clipPath !== 'none' && cs.clipPath !== '')) return false;
          }
          return true;
        };
        const tops: number[] = [];
        const walker = document.createTreeWalker(btn, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          if (!(node.textContent || '').trim() || !shown(node.parentElement)) continue;
          const range = document.createRange();
          range.selectNodeContents(node);
          for (const rect of range.getClientRects()) {
            if (rect.width < 0.5) continue;
            if (!tops.some(top => Math.abs(top - rect.top) <= 3)) tops.push(rect.top);
          }
        }
        return tops.length;
      };
      const buttons = [...tools.querySelectorAll<HTMLElement>(':scope > button')].map(btn => {
        const r = btn.getBoundingClientRect();
        const icon = btn.querySelector('svg');
        const iconRect = icon?.getBoundingClientRect();
        const iconShown = !!icon && !!iconRect && iconRect.width > 0;
        return {
          text: (btn.textContent || '').replace(/\s+/g, ' ').trim(),
          top: r.top, width: r.width, height: r.height,
          lines: paintedTextLines(btn),
          iconShown,
          iconInside: !iconShown || (iconRect!.left >= r.left - 0.5 && iconRect!.right <= r.right + 0.5
            && iconRect!.top >= r.top - 0.5 && iconRect!.bottom <= r.bottom + 0.5),
          cut: btn.scrollWidth > btn.clientWidth + 0.5,
          left: r.left, right: r.right, bottom: r.bottom,
          scopeWidths: [...btn.querySelectorAll<HTMLElement>('span.af-st-btn-scope')].map(el => el.getBoundingClientRect().width),
          sepWidths: [...btn.querySelectorAll<HTMLElement>('span.af-st-btn-scope-sep')].map(el => el.getBoundingClientRect().width),
        };
      });
      const section = document.querySelector<HTMLElement>('section.af-streaming');
      const sectionTop = section ? section.getBoundingClientRect().top : 0;
      const toolsRect = tools.getBoundingClientRect();
      return { buttons, theadTop: thead.getBoundingClientRect().top - sectionTop, toolsLeft: toolsRect.left, toolsRight: toolsRect.right };
    });
    expect(head, 'History head tools and grid').not.toBeNull();
    const label = `${locale} ${mode} ${width}px`;
    expect(head!.buttons, `${label} three head buttons`).toHaveLength(3);
    const rowTops = head!.buttons.map(btn => btn.top).filter((top, i, all) => all.findIndex(t => Math.abs(t - top) <= 1) === i);
    expect(rowTops.length, `${label} buttons wrap cleanly`).toBeLessThanOrEqual(2);
    expect(head!.buttons.map(btn => btn.scopeWidths.length), `${label} scope spans`).toEqual([0, 1, 1]);
    for (const [idx, btn] of head!.buttons.entries()) {
      expect(btn.left, `${label} "${btn.text}" starts inside the tools row`).toBeGreaterThanOrEqual(head!.toolsLeft - 0.5);
      expect(btn.right, `${label} "${btn.text}" ends inside the tools row`).toBeLessThanOrEqual(head!.toolsRight + 0.5);
      for (const w of btn.scopeWidths) expect(w, `${label} "${btn.text}" scope is visible on line 2`).toBeGreaterThan(15);
      for (const w of btn.sepWidths) expect(w, `${label} "${btn.text}" separator is visually clipped`).toBeLessThanOrEqual(1);
      for (const other of head!.buttons) {
        if (other === btn) continue;
        const overlap = Math.min(btn.right, other.right) - Math.max(btn.left, other.left) > 0.5
          && Math.min(btn.bottom, other.bottom) - Math.max(btn.top, other.top) > 0.5;
        expect(overlap, `${label} "${btn.text}" and "${other.text}" do not overlap`).toBe(false);
      }
      expect(btn.iconInside, `${label} "${btn.text}" keeps any icon inside the button`).toBe(true);
      expect(btn.cut, `${label} "${btn.text}" is not cut`).toBe(false);
      expect(btn.lines, `${label} "${btn.text}" line count`).toBe(idx === 0 ? 1 : 2);
      expect(btn.height, `${label} "${btn.text}" target size`).toBeGreaterThanOrEqual(43.5);
      expect(btn.height, `${label} "${btn.text}" stays compact`).toBeLessThanOrEqual(48.5);
    }
    const headButtons = historyPanel.locator('.af-st-history-stack > .af-v2-section-head > .af-v2-tools > button');
    for (const [index, name] of HISTORY_HEAD_NAMES[locale].entries()) {
      await expect(headButtons.nth(index), `${label} button ${index + 1} accessible name`).toHaveAccessibleName(name);
    }
    if (locale === 'en' && width === 390) {
      const fieldSizing = await page.evaluate(() => CSS.supports('field-sizing', 'content'));
      const extraRow = fieldSizing ? 0 : mode === 'touch' ? 52 : 40;
      expect(head!.theadTop, `${label} grid header y`).toBeLessThanOrEqual((mode === 'touch' ? 720 : 635) + extraRow);
    }

    // Both helper notes stay visible when their container is open.
    const outerNote = historyPanel.locator('.af-st-history-filters > p.af-st-history-note');
    await expect(outerNote).toBeVisible();
    if (locale === 'en') await expect(outerNote).toContainText('Archive filters apply after leaving the field.');
    const inner = historyPanel.locator('.af-st-history-advanced .af-st-advanced-panel > p.af-v2-hint.af-st-advanced-note');
    await expect(inner).toHaveCount(1);
    await expect(inner).toBeHidden();
    await historyPanel.locator('.af-st-history-advanced > summary').click();
    await expect(inner).toBeVisible();
    if (locale === 'en') {
      await expect(inner).toContainText('Pagination and analytics stay on the active snapshot until you start a new one.');
    }
  });
}

test('History keeps split filter and snapshot notes at 1440px', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const historyPanel = page.locator('#streaming-tabpanel-history');
  await expect(historyPanel.locator('[role="grid"]')).toBeVisible();
  await historyPanel.locator('.af-st-history-advanced > summary').click();
  await expect(historyPanel.locator('.af-st-advanced-panel')).toBeVisible();
  await expect(historyPanel.locator('.af-st-advanced-note')).toBeVisible();
  await expect(historyPanel.locator('.af-st-advanced-note')).toContainText(
    'Pagination and analytics stay on the active snapshot until you start a new one.',
  );
  await expect(historyPanel.locator('.af-st-history-filters > p.af-st-history-note')).toBeVisible();
  const tools = historyPanel.locator('.af-st-history-stack > .af-v2-section-head > .af-v2-tools');
  for (const [name, scope] of [['Export CSV', '· all matches'], ['Export JSON', '· this page']] as const) {
    const button = tools.getByRole('button', { name: `${name} ${scope}` });
    await expect(button).toBeVisible();
    await expect(button.locator('span.af-st-btn-scope')).toHaveText(new RegExp(`^\\s*${scope}$`));
    expect((await button.locator('span.af-st-btn-scope').boundingBox())?.width ?? 0, `${name} scope shows at 1440px`).toBeGreaterThan(20);
    await expect(button.locator('svg').first()).toBeVisible();
  }
});

// R7 R5.3 [R4.5, R4.6, R4.7]: in German at 1024 the archive search ends in an ellipsis and reads
// the shorter "Archiv wörtlich durchsuchen"; the footer's date-semantics segment is "UTC" again
// (it read "koordinierte Weltzeit" and wrapped alone under "Seite 1"), and every space inside that
// segment is a no-break space. The "Advanced archive filters" summary leads with the page's
// disclosure chevron: right (-90deg) when closed, down when open; the SlidersHorizontal icon is gone.
test('History de search, footer segment and Advanced chevron at 1024px', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark', locale: 'de' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const historyPanel = page.locator('#streaming-tabpanel-history');
  await expect(historyPanel.locator('[role="grid"]')).toBeVisible();

  const search = historyPanel.locator('.af-st-history-search > input');
  await expect(search).toHaveAttribute('placeholder', 'Archiv wörtlich durchsuchen');
  // INT r7: Chromium and Firefox force `overflow: clip` on <input> from the UA sheet (!important), so
  // the author `overflow: hidden` computes to "clip"; the ellipsis renders either way. Any value
  // other than "visible" lets text-overflow apply.
  const searchOverflow = await search.evaluate(el => {
    const cs = getComputedStyle(el);
    return [cs.textOverflow, cs.overflowX];
  });
  expect(searchOverflow[0]).toBe('ellipsis');
  expect(['hidden', 'clip']).toContain(searchOverflow[1]);

  const scope = historyPanel.locator('.af-st-table-foot .af-st-scope-meta');
  await expect(scope).toBeVisible();
  const scopeText = await scope.evaluate(el => (el.textContent || '').trim());
  expect(scopeText, 'the date-semantics segment ends the scope line').toMatch(/·\s*UTC$/);
  expect(scopeText).not.toContain('koordinierte');

  const summary = historyPanel.locator('.af-st-history-advanced > summary');
  const chevronState = () => summary.evaluate(el => {
    const first = el.firstElementChild;
    const svgs = el.querySelectorAll('svg');
    return {
      leads: !!first && first.matches('svg.af-st-chev'),
      svgCount: svgs.length,
      leftOfLabel: !!first && !!el.querySelector('span')
        && first.getBoundingClientRect().right <= el.querySelector('span')!.getBoundingClientRect().left + 0.5,
      transform: first ? getComputedStyle(first).transform : '',
    };
  });
  const closed = await chevronState();
  expect(closed.leads, 'the chevron leads the summary').toBe(true);
  expect(closed.svgCount, 'one icon: the chevron').toBe(1);
  expect(closed.leftOfLabel, 'the chevron sits before the label').toBe(true);
  expect(closed.transform, 'closed: the chevron points right').toBe('matrix(0, -1, 1, 0, 0, 0)');
  await summary.click();
  await expect(historyPanel.locator('.af-st-advanced-panel')).toBeVisible();
  await expect.poll(async () => (await chevronState()).transform, { message: 'open: the chevron points down' }).toBe('none');
});

// R7 R5.3 [R2.1; S10]: the hardware-transcode callout keeps "Encode 4.2× · Throttled" together on
// phones: both tokens sit in one `.af-fact-group.af-st-tc-status` on one line, neither cut.
for (const width of [390, 360] as const) {
  test(`Live transcode callout keeps Encode and Throttled on one line at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
    const group = page.locator('.af-st-tc-tokens .af-st-tc-status').first();
    await expect(group).toBeAttached();
    await group.evaluate(el => {
      for (let node = el.parentElement; node; node = node.parentElement) {
        if (node instanceof HTMLDetailsElement) node.open = true;
      }
      el.scrollIntoView({ block: 'center' });
    });
    await expect(group).toBeVisible();
    const status = await group.evaluate(el => {
      const tokens = [...el.querySelectorAll<HTMLElement>('.af-fact-token')];
      return {
        text: (el.textContent || '').replace(/\s+/g, ' ').trim(),
        tops: tokens.map(t => Math.round(t.getBoundingClientRect().top)),
        heights: tokens.map(t => t.getBoundingClientRect().height),
        cut: tokens.filter(t => {
          const inner = t.querySelector<HTMLElement>('.af-fact-token-text') ?? t;
          return inner.scrollWidth > inner.clientWidth + 0.5;
        }).map(t => (t.textContent || '').trim()),
        groupRight: el.getBoundingClientRect().right,
        lineRight: (el.closest('.af-fact-line') as HTMLElement).getBoundingClientRect().right,
      };
    });
    expect(status.text, 'rate and Throttled share the group').toMatch(/Encode.*Throttled/);
    expect(status.tops.length, 'two status tokens').toBe(2);
    expect(new Set(status.tops).size, `${width}px "${status.text}" is one line`).toBe(1);
    expect(status.cut, `${width}px no status token is cut`).toEqual([]);
    expect(status.groupRight, `${width}px the group stays inside its line`).toBeLessThanOrEqual(status.lineRight + 0.5);
  });
}

// R7 R5.3 [R3.2; P6, F8]: Top watchers rows have Top titles' rhythm (`.af-st-rank-who` is as tall
// as the 36px poster), so the stretched pair ends together instead of leaving ~57px under the last
// watcher (r6 rows were ~41 against ~53px).
for (const width of [1440, 1920] as const) {
  test(`Live Top watchers and Top titles rows share one rhythm at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 1000 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
    const lists = page.locator('.af-st-grid-2e:has(> section.af-st-rank-panel) > section.af-st-rank-panel');
    await expect(lists).toHaveCount(2);
    await lists.first().scrollIntoViewIfNeeded();
    const rhythm = await lists.evaluateAll(panels => panels.map(panel => {
      const rows = [...panel.querySelectorAll<HTMLElement>('li.af-st-rank-row')];
      return {
        name: panel.getAttribute('aria-label') || '',
        heights: rows.map(r => r.getBoundingClientRect().height),
        lastBottom: rows.length ? rows[rows.length - 1]!.getBoundingClientRect().bottom : null,
        panelTop: panel.getBoundingClientRect().top,
      };
    }));
    const [watchers, titles] = rhythm;
    expect(watchers!.heights.length, 'Top watchers rows').toBeGreaterThan(0);
    expect(titles!.heights.length, 'Top titles rows').toBeGreaterThan(0);
    expect(Math.abs(watchers!.panelTop - titles!.panelTop), 'the pair shares a row').toBeLessThanOrEqual(1);
    const n = Math.min(watchers!.heights.length, titles!.heights.length);
    for (let i = 0; i < n; i += 1) {
      expect(Math.abs(watchers!.heights[i]! - titles!.heights[i]!), `${width}px rank row ${i + 1}: watcher ${watchers!.heights[i]}px vs title ${titles!.heights[i]}px`).toBeLessThanOrEqual(1);
    }
    if (watchers!.heights.length === titles!.heights.length) {
      expect(Math.abs(watchers!.lastBottom! - titles!.lastBottom!), `${width}px both lists end together`).toBeLessThanOrEqual(1);
    }
  });
}

// R7 R5.3 [R3.3; P7]: one 4px gap between a KPI number and its unit. The space before a unit lives
// in a zero-width `span.af-st-unit-gap` (textContent unchanged: "1,257.6 h", "63.0 Mbps") and the
// unit carries a 4px start margin. Checked on Live (B2's stat segments) and History analytics.
for (const tab of ['live', 'history'] as const) {
  test(`Streaming KPI values use one 4px unit gap on ${tab}`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();
    if (tab === 'history') {
      await page.locator('#streaming-tab-history').click();
      await expect(page.locator('#streaming-tabpanel-history .af-st-hist-kpis')).toBeVisible();
    } else {
      await expect(page.locator('section.af-st-kpis').first()).toBeVisible();
    }
    const gaps = await page.evaluate(() => {
      const out: { value: string; gap: number }[] = [];
      for (const gapEl of document.querySelectorAll<HTMLElement>('section.af-streaming[data-ui="v2"] .af-v2-stat-value .af-st-unit-gap')) {
        if (!gapEl.closest<HTMLElement>('.af-v2-stat-value')!.checkVisibility()) continue;
        const prev = gapEl.previousSibling;
        const unit = gapEl.nextElementSibling;
        if (!prev || !unit || !unit.classList.contains('af-v2-stat-unit')) continue;
        if (!/\d\s*$/.test(prev.textContent || '')) continue;
        const before = document.createRange();
        before.selectNodeContents(prev);
        const prevRects = [...before.getClientRects()].filter(r => r.width > 0);
        const after = document.createRange();
        after.selectNodeContents(unit);
        const unitRects = [...after.getClientRects()].filter(r => r.width > 0);
        if (!prevRects.length || !unitRects.length) continue;
        out.push({
          value: (gapEl.closest('.af-v2-stat-value')!.textContent || '').replace(/\s+/g, ' ').trim(),
          gap: Math.round((unitRects[0]!.left - prevRects[prevRects.length - 1]!.right) * 10) / 10,
        });
      }
      return out;
    });
    expect(gaps.length, `${tab}: KPI values with a unit gap`).toBeGreaterThan(0);
    for (const { value, gap } of gaps) {
      expect(Math.abs(gap - 4), `${tab} "${value}" number-to-unit gap is ${gap}px`).toBeLessThanOrEqual(0.5);
    }
  });
}

// Issue #20: equal-width 5-tile KPI strip at 1440px while Play methods legend stays <= 2 lines (<= 40px).
test('Live Play methods legend stays two lines and the KPI tiles share width and height at 1440px', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  const legend = page.locator('section.af-st-kpis .af-st-method-legend').first();
  await expect(legend).toBeVisible();
  const strip = await legend.evaluate(el => {
    const kpis = el.closest('section.af-st-kpis')!;
    return {
      legendHeight: el.getBoundingClientRect().height,
      tiles: [...kpis.querySelectorAll<HTMLElement>('.af-live-summary-tile')]
        .filter(t => t.checkVisibility())
        .map(t => ({
          top: t.getBoundingClientRect().top,
          width: t.getBoundingClientRect().width,
          height: t.getBoundingClientRect().height,
        })),
    };
  });
  expect(strip.legendHeight, `Play methods legend is ${strip.legendHeight}px`).toBeLessThanOrEqual(40);
  expect(strip.tiles.length, 'KPI tiles').toBe(5);
  for (const tile of strip.tiles) {
    expect(Math.abs(tile.height - strip.tiles[0]!.height), 'KPI tiles share a height').toBeLessThanOrEqual(0.5);
    expect(Math.abs(tile.width - strip.tiles[0]!.width), `KPI tiles share equal width (${tile.width} vs ${strip.tiles[0]!.width})`).toBeLessThanOrEqual(1);
    expect(Math.abs(tile.top - strip.tiles[0]!.top), 'all 5 tiles sit on one row').toBeLessThanOrEqual(0.5);
  }
});

// R8 R5.2 [R4.3; S7-1, F4, P7-3, INT7-obs1]: on a phone r7 cut the History "Server provider" label
// to "Server provi…" while ~28px sat unused between the value "All" and the chevron, and cut fr
// "Fournisseur de serv…" / "Tout le te…" at 360. The selects now shrink to their value (chevron
// pinned to the control's end), and Date window and Server provider are no longer fixed halves:
// each takes its content width and grows to fill, so they share a row where both fit whole and
// each takes a full row where they don't (B4: en at 360, de/es/fr; Firefox, with no
// `field-sizing`, sizes a select to its widest option, so en at 390 takes two rows there). So no
// row count or 50% width is asserted: every label and every value is whole, in en at 390, fr at
// 360 and de at 360. Controls are found by their options (locale-neutral), not by their labels.
const HISTORY_SELECT_LABELS: Record<'en' | 'fr' | 'de', { window: string; provider: string }> = {
  en: { window: 'Date window', provider: 'Server provider' },
  fr: { window: 'Fenêtre de dates', provider: 'Fournisseur de serveur' },
  de: { window: 'Datumsfenster', provider: 'Serveranbieter' },
};
for (const [width, locale] of [[390, 'en'], [360, 'fr'], [360, 'de']] as const) {
  test(`History phone Server provider label shows in full at ${width}px in ${locale}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
    for (const [field, option] of [['window', '365d'], ['provider', 'emby']] as const) {
      const control = page.locator('#streaming-tabpanel-history .af-st-history-toolbar > label.af-st-filter-select')
        .filter({ has: page.locator(`select option[value="${option}"]`) });
      await expect(control).toHaveCount(1);
      await expect(control).toBeVisible();
      const m = await control.evaluate(label => {
        const span = label.querySelector<HTMLElement>('.af-v2-select-label');
        const select = label.querySelector<HTMLSelectElement>('select');
        if (!span || !select) return null;
        const lr = label.getBoundingClientRect();
        const lcs = getComputedStyle(label);
        const sr = select.getBoundingClientRect();
        const scs = getComputedStyle(select);
        const ctx = document.createElement('canvas').getContext('2d')!;
        ctx.font = `${scs.fontStyle} ${scs.fontWeight} ${scs.fontSize} ${scs.fontFamily}`;
        const valueText = select.selectedOptions[0]?.textContent?.trim() ?? '';
        const valueWidth = ctx.measureText(valueText).width;
        const valueBox = select.clientWidth - parseFloat(scs.paddingLeft) - parseFloat(scs.paddingRight);
        return {
          labelText: (span.textContent || '').trim(),
          labelCut: span.scrollWidth > span.clientWidth + 0.5,
          valueText,
          valueWhole: valueWidth <= valueBox + 1,
          // The chevron is the select's background at `right 8px`: pinned when the select ends at
          // the control's inner edge.
          chevronGap: Math.round(((lr.right - parseFloat(lcs.borderRightWidth) - parseFloat(lcs.paddingRight)) - sr.right) * 10) / 10,
          controlLeft: lr.left,
          controlRight: lr.right,
          controlWidth: Math.round(lr.width * 10) / 10,
          vw: document.documentElement.clientWidth,
        };
      });
      const at = `${locale} ${width}px ${field === 'window' ? 'Date window' : 'Server provider'}`;
      expect(m, at).not.toBeNull();
      expect(m!.labelText, `${at} label`).toBe(HISTORY_SELECT_LABELS[locale][field]);
      expect(m!.labelCut, `${at} label "${m!.labelText}" shows in full (control ${m!.controlWidth}px)`).toBe(false);
      expect(m!.valueWhole, `${at} value "${m!.valueText}" is whole (control ${m!.controlWidth}px)`).toBe(true);
      expect(Math.abs(m!.chevronGap), `${at} chevron pinned to the control's end (${m!.chevronGap}px)`).toBeLessThanOrEqual(1);
      expect(m!.controlLeft, `${at} control starts on screen`).toBeGreaterThanOrEqual(-0.5);
      expect(m!.controlRight, `${at} control ends on screen`).toBeLessThanOrEqual(m!.vw + 0.5);
    }
    expect(await page.evaluate(() => {
      const main = document.querySelector<HTMLElement>('#main-content');
      return document.documentElement.scrollWidth <= document.documentElement.clientWidth
        && (!main || main.scrollWidth <= main.clientWidth + 0.5);
    }), `${locale} ${width}px no page or #main-content overflow`).toBe(true);
  });
}

// Issue #20 phone Administration sub-nav: single horizontally scrollable row with scroll-padding-inline peek.
for (const [width, locale] of [[390, 'en'], [360, 'en'], [360, 'de']] as const) {
  test(`Streaming Administration phone sub-nav scrolls horizontally on one row at ${width}px${locale === 'en' ? '' : ` in ${locale}`}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-administration').click();
    const nav = page.locator('#streaming-tabpanel-administration nav.af-st-admin-nav');
    await expect(nav).toBeVisible();
    await expect(nav.locator('.af-st-admin-nav-item')).toHaveCount(5);
    const strip = await nav.evaluate(el => {
      const r = el.getBoundingClientRect();
      const items = [...el.querySelectorAll<HTMLElement>('.af-st-admin-nav-item')].map(item => {
        const range = document.createRange();
        range.selectNodeContents(item);
        const rects = [...range.getClientRects()].filter(rect => rect.width > 0.5);
        const box = item.getBoundingClientRect();
        const icon = item.querySelector<SVGElement>('svg');
        return {
          text: (item.textContent || '').replace(/\s+/g, ' ').trim(),
          left: box.left, right: box.right, top: box.top, height: box.height,
          textLeft: rects.length ? Math.min(...rects.map(rect => rect.left)) : 0,
          textRight: rects.length ? Math.max(...rects.map(rect => rect.right)) : 0,
          labelCut: item.scrollWidth > item.clientWidth + 0.5,
          iconShown: !!icon && icon.getBoundingClientRect().width > 0,
        };
      });
      const cs = getComputedStyle(el);
      const pseudo = (which: '::before' | '::after') => getComputedStyle(el, which).backgroundImage;
      return {
        left: r.left, right: r.right,
        display: cs.display, flexWrap: cs.flexWrap, overflowX: cs.overflowX,
        scrollPaddingLeft: cs.scrollPaddingLeft,
        scrollWidth: el.scrollWidth, clientWidth: el.clientWidth,
        coarse: matchMedia('(pointer: coarse)').matches,
        items,
        backgrounds: [cs.backgroundImage, pseudo('::before'), pseudo('::after')],
        mask: cs.maskImage || (cs as unknown as Record<string, string>).webkitMaskImage || 'none',
      };
    });
    const at = `${locale} ${width}px sub-nav`;
    expect(strip.coarse, `${at} runs with a fine pointer`).toBe(false);
    expect(strip.backgrounds.every(bg => bg === 'none'), `${at} has no gradient (${strip.backgrounds.join(' | ')})`).toBe(true);
    expect(strip.mask, `${at} has no mask fade`).toBe('none');
    expect([strip.display, strip.flexWrap], `${at} is a non-wrapping flex row`).toEqual(['flex', 'nowrap']);
    expect(['auto', 'scroll']).toContain(strip.overflowX);
    expect(parseFloat(strip.scrollPaddingLeft), `${at} scroll-padding-inline`).toBeGreaterThanOrEqual(15);
    expect(strip.scrollWidth, `${at} scrolls horizontally (${strip.scrollWidth} > ${strip.clientWidth})`).toBeGreaterThan(strip.clientWidth);
    expect(await page.evaluate(() => {
      const main = document.querySelector<HTMLElement>('#main-content');
      return document.documentElement.scrollWidth <= document.documentElement.clientWidth
        && (!main || main.scrollWidth <= main.clientWidth + 0.5);
    }), `${at} no page or #main-content overflow`).toBe(true);
    for (const item of strip.items) {
      const name = `${at} "${item.text}"`;
      expect(item.labelCut, `${name} label is not ellipsized`).toBe(false);
      expect(item.textLeft >= item.left - 0.5 && item.textRight <= item.right + 0.5, `${name} label is whole inside its item`).toBe(true);
      expect(item.height, `${name} is a 44px target with a fine pointer`).toBeGreaterThanOrEqual(43.5);
      expect(item.iconShown, `${name} hides its icon on a phone`).toBe(false);
    }
    const rows = new Set(strip.items.map(item => Math.round(item.top))).size;
    expect(rows, `${at} stays on one single row`).toBe(1);
    const lastBtn = nav.locator('.af-st-admin-nav-item').nth(4);
    await lastBtn.evaluate(el => el.scrollIntoView({ inline: 'nearest', block: 'nearest' }));
    await lastBtn.click();
    await expect(lastBtn).toHaveAttribute('data-active', 'true');
  });
}

test('Streaming Administration desktop sub-nav keeps its vertical list with icons at 1440px', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-administration').click();
  const nav = page.locator('#streaming-tabpanel-administration nav.af-st-admin-nav');
  await expect(nav).toBeVisible();
  const items = await nav.locator('.af-st-admin-nav-item').evaluateAll(els => els.map(el => ({
    left: el.getBoundingClientRect().left,
    top: el.getBoundingClientRect().top,
    iconShown: (el.querySelector('svg')?.getBoundingClientRect().width ?? 0) > 0,
  })));
  expect(items).toHaveLength(5);
  for (const [i, item] of items.entries()) {
    expect(Math.abs(item.left - items[0]!.left), `item ${i + 1} shares the list's left edge`).toBeLessThanOrEqual(0.5);
    if (i > 0) expect(item.top, `item ${i + 1} sits below item ${i}`).toBeGreaterThan(items[i - 1]!.top + 1);
    expect(item.iconShown, `item ${i + 1} shows its icon`).toBe(true);
  }
});

// R8 R5.2 [R4.5; S7-7, P7-3]: the History counts sentence and the footer's "As of … · expires …"
// line break only BETWEEN facts. history.rs renders each " · " fact as `span.af-st-seg` (an
// inline-block), joined by plain " · " text, so textContent is unchanged; no fact is split across
// lines ("4 / undated", "expires Dec 4, / 4:25 PM" in r7).
for (const width of [390, 360] as const) for (const locale of ['en', 'de'] as const) {
  test(`History counts and footer meta break only between facts at ${width}px in ${locale}`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 });
    await setupSeededStreamingAudit(page, { theme: 'dark', locale });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-history').click();
    await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
    const lines = await page.evaluate(() => {
      const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-history');
      if (!panel) return null;
      return ['.af-st-history-counts', '.af-st-scope-meta'].map(selector => {
        const host = panel.querySelector<HTMLElement>(selector);
        if (!host) return { selector, found: false, shown: false, joined: false, segs: [] as { text: string; tops: number }[] };
        const segs = [...host.querySelectorAll<HTMLElement>(':scope > .af-st-seg')].map(seg => {
          const range = document.createRange();
          range.selectNodeContents(seg);
          const rects = [...range.getClientRects()].filter(r => r.width > 0.5 && r.height > 0.5);
          return {
            text: (seg.textContent || '').replace(/\s+/g, ' ').trim(),
            tops: new Set(rects.map(r => Math.round(r.top))).size,
          };
        });
        const raw = (host.textContent || '').replace(/\s+/g, ' ').trim();
        return {
          selector,
          found: true,
          shown: host.checkVisibility() && host.getBoundingClientRect().height > 0,
          joined: raw === segs.map(seg => seg.text).join(' · '),
          segs,
        };
      });
    });
    expect(lines, 'History panel').not.toBeNull();
    for (const host of lines!) {
      const at = `${locale} ${width}px ${host.selector}`;
      expect(host.found, `${at} exists`).toBe(true);
      expect(host.shown, `${at} is shown`).toBe(true);
      expect(host.segs.length, `${at} has its facts as segments`).toBeGreaterThanOrEqual(2);
      expect(host.joined, `${at} text is its segments joined by " · "`).toBe(true);
      const broken = host.segs.filter(seg => seg.tops !== 1).map(seg => `"${seg.text}" on ${seg.tops} lines`);
      expect(broken, `${at} facts split across lines`).toEqual([]);
    }
  });
}

// R8 R5.2 [R4.8; P7-5]: the "Review exact administrative request" modal shows the request preview
// up to `min(60vh, 560px)` (r7 capped it at 20rem, so a 492px policy request scrolled inside the
// modal at 1920). At 1920x1080 the cap is 560px and the policy request shows whole; at 390x844
// it is 60vh (506.4px) and the modal's Apply button stays on screen, uncovered.
for (const [width, height] of [[1920, 1080], [390, 844]] as const) {
  test(`Streaming review modal request preview is up to 560px tall at ${width}x${height}`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await page.locator('#streaming-tab-administration').click();
    await expect(page.getByText('Tracking policy and exclusions', { exact: true }).first()).toBeVisible();
    await page.evaluate(() => {
      for (const details of document.querySelectorAll<HTMLDetailsElement>('#streaming-tabpanel-administration details[data-admin-section]')) {
        details.open = true;
      }
    });
    await page.getByLabel('Minimum watch (secs)').fill('60');
    await page.getByRole('button', { name: 'Save tracking policy', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: /Review exact administrative request/ });
    await expect(dialog).toBeVisible();
    const preview = dialog.locator('.af-st-review-endpoint + .af-st-code-preview');
    await expect(preview).toHaveCount(1);
    await expect(preview).toBeVisible();
    const m = await preview.evaluate(pre => ({
      maxHeight: parseFloat(getComputedStyle(pre).maxHeight),
      scrollHeight: pre.scrollHeight,
      clientHeight: pre.clientHeight,
      vh: window.innerHeight,
    }));
    const cap = Math.min(0.6 * m.vh, 560);
    expect(Math.abs(m.maxHeight - cap), `${width}x${height} preview max-height ${m.maxHeight}px is min(60vh, 560px) = ${cap}px`).toBeLessThanOrEqual(0.5);
    if (width === 1920) {
      expect(m.maxHeight, '1920x1080 max-height').toBe(560);
      expect(m.scrollHeight, `1920x1080 the policy request (${m.scrollHeight}px) shows whole, with no inner scroll`).toBeLessThanOrEqual(m.clientHeight + 1);
    }
    const apply = dialog.getByRole('button', { name: 'Apply reviewed change', exact: true });
    await expect(apply).toBeVisible();
    const reach = await apply.evaluate(btn => {
      const r = btn.getBoundingClientRect();
      const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
      return { top: r.top, bottom: r.bottom, vh: window.innerHeight, uncovered: !!hit && (hit === btn || btn.contains(hit)) };
    });
    expect(reach.top, `${width}x${height} Apply starts on screen`).toBeGreaterThanOrEqual(0);
    expect(reach.bottom, `${width}x${height} Apply ends on screen`).toBeLessThanOrEqual(reach.vh);
    expect(reach.uncovered, `${width}x${height} Apply is not covered`).toBe(true);
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toBeHidden();
  });
}

// R8 R5.2 [R3.1; S7-3, F7; B3]: the Live KPI strip and the Media library tiles sit on EQUAL tracks.
// r7 used six-track grids with spans (KPIs 2/2/2 then 3/3; library tiles of mixed widths per
// server). B3 measured (Chromium and Firefox, fine and touch):
// - KPI strip at 1024 and 1280: five equal tiles, 3 + 2, the short last row on the first two
//   columns (1024: 290px; 1280: 322px). 1440 is R3.4's one-row 1.25fr strip, checked elsewhere.
// - Library at 1280 and 1440 (the side-by-side pair): every server's tiles are equal and share
//   three column edges, 5 tiles → 3 + 2, 4 tiles → 3 + 1 (1280: 171px; 1440: 200px). At 1024
//   (full-width panel) each server is one row of equal `data-cols` tiles (165px).
const LIB_FIXTURE_TILES = [5, 4];
for (const width of [1024, 1280, 1440] as const) {
  test(`Streaming Live KPI strip and library tiles sit on equal tracks at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    await setupSeededStreamingAudit(page, { theme: 'dark' });
    await page.goto('/?tab=streaming');
    await expect(page.getByTestId('live-session-card').first()).toBeVisible();
    await expect(page.locator('#streaming-tabpanel-live .af-st-lib-grid').first()).toBeVisible();
    const layout = await page.evaluate(() => {
      const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-live');
      if (!panel) return null;
      const tiles = (grid: Element) => [...grid.children]
        .filter(el => (el as HTMLElement).checkVisibility() && el.getBoundingClientRect().width > 0)
        .map(el => {
          const r = el.getBoundingClientRect();
          return { left: Math.round(r.left * 10) / 10, top: Math.round(r.top), width: Math.round(r.width * 10) / 10 };
        });
      const kpi = panel.querySelector<HTMLElement>('section.af-live-summary-grid');
      return {
        kpi: kpi && kpi.checkVisibility() ? tiles(kpi) : null,
        libs: [...panel.querySelectorAll<HTMLElement>('.af-st-lib-grid')]
          .filter(grid => grid.checkVisibility())
          .map(grid => tiles(grid)),
        overflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      };
    });
    expect(layout, 'Live panel').not.toBeNull();
    expect(layout!.overflow, `${width}px no page overflow`).toBeLessThanOrEqual(0);
    type Tile = { left: number; top: number; width: number };
    const rowsOf = (list: Tile[]) => {
      const rows: Tile[][] = [];
      for (const tile of list) {
        const row = rows.find(r => Math.abs(r[0]!.top - tile.top) <= 1);
        if (row) row.push(tile); else rows.push([tile]);
      }
      return rows.map(r => r.sort((a, b) => a.left - b.left));
    };
    const distinct = (values: number[]) => values.filter((v, i) => values.findIndex(w => Math.abs(w - v) <= 1) === i);

    const kpi = layout!.kpi;
    expect(kpi, `${width}px Live KPI strip`).not.toBeNull();
    expect(kpi!).toHaveLength(5);
    for (const tile of kpi!) {
      expect(Math.abs(tile.width - kpi![0]!.width), `${width}px KPI tiles share one track width (${kpi!.map(t => t.width).join(', ')})`).toBeLessThanOrEqual(1);
    }
    const rows = rowsOf(kpi!);
    if (width === 1440) {
      expect(rows.map(r => r.length), '1440px KPI strip is one row of 5 equal tiles').toEqual([5]);
    } else {
      expect(rows.map(r => r.length), `${width}px KPI rows`).toEqual([3, 2]);
      for (const [i, tile] of rows[1]!.entries()) {
        expect(Math.abs(tile.left - rows[0]![i]!.left), `${width}px KPI row 2 tile ${i + 1} sits on column ${i + 1}`).toBeLessThanOrEqual(1);
      }
    }

    const libs = layout!.libs;
    expect(libs.map(l => l.length), `${width}px library tiles per server`).toEqual(LIB_FIXTURE_TILES);
    const all = libs.flat();
    for (const tile of all) {
      expect(Math.abs(tile.width - all[0]!.width), `${width}px library tiles share one track width (${libs.map(l => l.map(t => t.width).join('/')).join(' | ')})`).toBeLessThanOrEqual(1);
    }
    const lefts = distinct(all.map(t => t.left));
    if (width === 1024) {
      // Full-width panel: one row of `data-cols` columns per server, aligned across servers.
      for (const [i, lib] of libs.entries()) {
        expect(rowsOf(lib).length, `1024px server ${i + 1} is one row`).toBe(1);
      }
      expect(lefts.length, '1024px servers share their column edges').toBe(Math.max(...LIB_FIXTURE_TILES));
    } else {
      for (const [i, lib] of libs.entries()) {
        expect(rowsOf(lib).map(r => r.length), `${width}px server ${i + 1} rows`).toEqual(lib.length === 5 ? [3, 2] : [3, 1]);
      }
      expect(lefts.length, `${width}px every server shares three column edges (${lefts.join(', ')})`).toBe(3);
    }
  });
}

// R8 R5.2 [R3.2; P7-4] (optional): a scheduled task's status and its time are one meta fact
// ("Completed Dec 3, 10:00 AM"), so the middots sit only between facts: category · server ·
// status-and-time. r7 also put a middot between "Completed" and its time.
test('Streaming scheduled task meta keeps the status with its time', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await expect(page.locator('.af-st-tasks-panel .af-st-task-meta').first()).toBeVisible();
  const metas = await page.locator('.af-st-tasks-panel .af-st-task-meta').evaluateAll(els => els
    .filter(el => (el as HTMLElement).checkVisibility())
    .map(el => {
      const kids = [...el.children];
      return {
        tokens: kids.filter(kid => !kid.classList.contains('af-v2-sep')).map(kid => (kid.textContent || '').trim()),
        seps: kids.filter(kid => kid.classList.contains('af-v2-sep')).length,
        alternates: kids.every((kid, i) => kid.classList.contains('af-v2-sep') === (i % 2 === 1)),
      };
    }));
  expect(metas.length, 'visible task meta lines').toBeGreaterThan(0);
  let statusTokens = 0;
  for (const meta of metas) {
    const at = `task meta [${meta.tokens.join(' | ')}]`;
    expect(meta.seps, `${at}: one middot between each pair of facts`).toBe(meta.tokens.length - 1);
    expect(meta.alternates, `${at}: facts and middots alternate`).toBe(true);
    for (const token of meta.tokens) {
      expect(token, `${at}: no fact is a bare time`).not.toMatch(/^(\d|\p{Lu}\p{Ll}{2} \d{1,2}\b)/u);
      if (/^(Last completed|Completed|Failed)\b/.test(token)) {
        statusTokens += 1;
        expect(token, `${at}: "${token}" carries its time`).toMatch(/^(Last completed|Completed|Failed) .*\d/);
      }
    }
  }
  expect(statusTokens, 'status facts checked').toBeGreaterThan(0);
});

// Issue #20 follow-up polish verifications.
test('Streaming v2 follow-up polish: localized History enums, 1024 de footer, neutral bindings Delete, session card, drawer short labels, and cohort/thumbnail layout', async ({ page }) => {
  // 1. Desktop 1440px Live + drawer + cohorts + thumbnails + bindings Delete
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  await expect(page.locator('section.af-streaming[data-ui="v2"]')).toBeVisible();

  // Provider error stack sits directly above the Now playing section (not inside it).
  const issueGeom = await page.evaluate(() => {
    const issue = document.querySelector<HTMLElement>('.af-st-issue-stack');
    const nowSection = document.querySelector<HTMLElement>('.af-st-now-section');
    if (!issue || !nowSection) return null;
    return {
      insideNow: nowSection.contains(issue),
      domBefore: Boolean(issue.compareDocumentPosition(nowSection) & Node.DOCUMENT_POSITION_FOLLOWING),
      issueBottom: issue.getBoundingClientRect().bottom,
      nowTop: nowSection.getBoundingClientRect().top,
    };
  });
  expect(issueGeom).not.toBeNull();
  expect(issueGeom!.insideNow).toBe(false);
  expect(issueGeom!.domBefore).toBe(true);
  expect(issueGeom!.issueBottom).toBeLessThanOrEqual(issueGeom!.nowTop + 0.5);

  // Session card `.af-st-sess-who` spans full width across the status badge column.
  const sessWho = await page.evaluate(() => {
    const top = document.querySelector<HTMLElement>('.af-st-sess-top');
    const who = top?.querySelector<HTMLElement>('.af-st-sess-who');
    const state = top?.querySelector<HTMLElement>('.af-st-state');
    if (!top || !who || !state) return null;
    return {
      whoRight: who.getBoundingClientRect().right,
      topRight: top.getBoundingClientRect().right,
      stateLeft: state.getBoundingClientRect().left,
    };
  });
  expect(sessWho).not.toBeNull();
  expect(Math.abs(sessWho!.whoRight - sessWho!.topRight)).toBeLessThanOrEqual(2);
  expect(sessWho!.whoRight).toBeGreaterThan(sessWho!.stateLeft + 1);

  // Top titles renders an SVG icon inside `.af-st-rank-mini` (no letter monogram).
  const miniStats = await page.locator('.af-st-rank-mini').evaluateAll(els =>
    els.map(el => ({
      svgCount: el.querySelectorAll('svg.af-st-rank-mini-icon').length,
      text: (el.textContent || '').trim(),
    })),
  );
  expect(miniStats.length).toBeGreaterThan(0);
  for (const m of miniStats) {
    expect(m.svgCount).toBe(1);
    expect(m.text).toBe('');
  }

  // Open drawer and check short <dt> labels with full aria-label.
  await page.getByTestId('live-session-card').first().getByRole('button', { name: /Playback details/i }).click();
  const drawer = page.getByRole('dialog', { name: 'Playback session details' });
  await expect(drawer).toBeVisible();
  const shortDt = await drawer.locator('.af-st-drawer-groups dt[aria-label]').evaluateAll(els =>
    els.map(el => ({ text: (el.textContent || '').trim(), aria: el.getAttribute('aria-label') || '' })),
  );
  expect(shortDt.length).toBeGreaterThan(0);
  expect(shortDt.some(d => d.text === 'Resolution' && d.aria === 'Video resolution')).toBe(true);
  await drawer.getByRole('button', { name: 'Close dialog', exact: true }).click();
  await expect(drawer).toBeHidden();

  // History cohorts >= 70px tall above 640px.
  await page.locator('#streaming-tab-history').click();
  await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
  const cohortBtns = page.locator('#streaming-tabpanel-history button.af-st-cohort-btn');
  await expect(cohortBtns.first()).toBeVisible();
  const cohortHeights = await cohortBtns.evaluateAll(els =>
    els.map(el => el.getBoundingClientRect().height),
  );
  expect(cohortHeights.length).toBeGreaterThan(0);
  for (const h of cohortHeights) expect(h).toBeGreaterThanOrEqual(69.5);

  // Bindings Delete button rests neutral (not danger tint).
  await page.locator('#streaming-tab-administration').click();
  await page.evaluate(() => {
    for (const d of document.querySelectorAll<HTMLDetailsElement>('#streaming-tabpanel-administration details[data-admin-section]')) {
      d.open = true;
    }
  });
  const delPaint = await page.locator('.af-st-binding-delete').first().evaluate(el => {
    const root = document.querySelector('section.af-streaming[data-ui="v2"]')!;
    const resolve = (tok: string) => {
      const p = document.createElement('div');
      p.style.backgroundColor = `var(${tok})`;
      root.appendChild(p);
      const v = getComputedStyle(p).backgroundColor;
      p.remove();
      return v;
    };
    return {
      bg: getComputedStyle(el).backgroundColor,
      surface2: resolve('--af-v2-surface-2'),
      badTint: resolve('--af-v2-bad-tint'),
    };
  });
  expect(delPaint.bg).toBe(delPaint.surface2);
  expect(delPaint.bg).not.toBe(delPaint.badTint);
});

test('German 1024px Streaming History localizes enums and Rollup and prevents orphan UTC footer wrap', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark', locale: 'de' });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  await expect(page.locator('#streaming-tabpanel-history [role="grid"]')).toBeVisible();
  const rollupOptions = await page.locator('#streaming-tabpanel-history .af-st-history-analytics select').evaluateAll(selects =>
    selects.flatMap(sel => [...sel.querySelectorAll('option')].map(o => (o.textContent || '').trim())),
  );
  expect(rollupOptions).toContain('Täglich');
  await expect(page.locator('#streaming-tabpanel-history .af-st-history-analytics')).toContainText('Gruppierung');
  await expect(page.locator('#streaming-tabpanel-history td[data-grid-col="itemType"]').first()).toContainText('Film');
  const firstChip = page.locator('#streaming-tabpanel-history td[data-grid-col="playMethod"] .af-grid-label').first();
  await expect(firstChip).toContainText('Direkte Wiedergabe');
  await expect(page.locator('#streaming-tabpanel-history td[data-grid-col="playMethod"][data-grid-raw="DirectPlay"]').first()).toBeVisible();

  const de1024 = await page.evaluate(() => {
    const panel = document.querySelector<HTMLElement>('#streaming-tabpanel-history .af-st-history-table-panel');
    const scope = panel?.querySelector<HTMLElement>('.af-st-scope-meta');
    if (!panel || !scope) return null;
    const segs = [...scope.children] as HTMLElement[];
    const utcEl = segs[segs.length - 1];
    const utcTop = utcEl ? Math.round(utcEl.getBoundingClientRect().top) : 0;
    const onUtcLine = segs.filter(el => Math.round(el.getBoundingClientRect().top) === utcTop).length;
    const lineCount = new Set(segs.map(el => Math.round(el.getBoundingClientRect().top))).size;
    return {
      overflowsAttr: panel.getAttribute('data-overflows'),
      onUtcLine,
      lineCount,
    };
  });
  expect(de1024).not.toBeNull();
  expect(de1024!.overflowsAttr).toBe('false');
  expect(de1024!.lineCount).toBeLessThanOrEqual(2);
  expect(de1024!.onUtcLine, '1024px de footer scope never orphans UTC alone').toBeGreaterThanOrEqual(2);
});

test('Phone 390px Streaming keeps 5th Media library tile half-width', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.goto('/?tab=streaming');
  const firstLibGrid = page.locator('#streaming-tabpanel-live .af-st-lib-grid').first();
  await expect(firstLibGrid.locator('.af-st-lib-tile').first()).toBeVisible();
  const lib5Widths = await firstLibGrid.evaluate(grid =>
    [...grid.querySelectorAll<HTMLElement>('.af-st-lib-tile')].map(el => el.getBoundingClientRect().width),
  );
  expect(lib5Widths).toHaveLength(5);
  expect(Math.abs(lib5Widths[4]! - lib5Widths[0]!), '5th library tile stays half-width on phone').toBeLessThanOrEqual(1);
});

test('History grid with exact 10 rows has zero vertical overflow', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupSeededStreamingAudit(page, { theme: 'dark' });
  await page.route('**/api/v1/auth/streaming/history?*', route => {
    const items = Array.from({ length: 10 }, (_, idx) => ({
      id: 200 + idx,
      provider: 'jellyfin',
      serverId: 'jf-atlas-01',
      userId: 'u-maya',
      userName: 'maya',
      itemId: `art-${idx}`,
      itemName: `Title ${idx + 1}`,
      seriesName: '',
      itemType: 'Movie',
      playMethod: 'DirectPlay',
      startedAt: '2026-12-03T08:00:00Z',
      endedAt: '2026-12-03T09:00:00Z',
      lastSeenAt: '2026-12-03T09:00:00Z',
      provenance: 'observed_session',
      policyStatus: 'included',
      watchedSecs: 3600,
      included: true,
    }));
    return route.fulfill({
      json: {
        scope: { snapshotToken: 'snap-10', asOf: '2026-12-03T12:00:00Z', expiresAt: '2026-12-03T13:00:00Z', permissionScope: 'admin_all', dateSemantics: 'utc' },
        counts: { matchingRecords: 10, availableRecords: 10, confirmedPlays: 10, watchTimeSecs: 36000, undatedRecords: 0 },
        items,
      },
    });
  });
  await page.goto('/?tab=streaming');
  await page.locator('#streaming-tab-history').click();
  const panel = page.locator('#streaming-tabpanel-history .af-st-history-table-panel');
  await expect(panel.locator('[role="grid"] tbody tr:not([data-grid-spacer])')).toHaveCount(10);
  const ov = await panel.evaluate(el => {
    const grid = el.querySelector<HTMLElement>('.af-grid')!;
    const pager = el.querySelector<HTMLElement>('.af-st-pager')!;
    return {
      attr: el.getAttribute('data-overflows'),
      vOverflow: grid.scrollHeight - grid.clientHeight,
      pagerTopGap: pager.getBoundingClientRect().top - grid.getBoundingClientRect().bottom,
    };
  });
  expect(ov.attr).toBe('false');
  expect(ov.vOverflow).toBeLessThanOrEqual(1);
  expect(ov.pagerTopGap, '1440px footer pager keeps 10px clearance under table').toBeGreaterThanOrEqual(9);
  expect(ov.pagerTopGap, '1440px footer pager keeps 10px clearance under table').toBeLessThanOrEqual(12);

  // At 1920px all columns fit so .af-st-table-hint is hidden and top/bottom pager clearances match.
  await page.setViewportSize({ width: 1920, height: 1080 });
  const ov1920 = await panel.evaluate(el => {
    const grid = el.querySelector<HTMLElement>('.af-grid')!;
    const pager = el.querySelector<HTMLElement>('.af-st-pager')!;
    return {
      pagerTopGap: pager.getBoundingClientRect().top - grid.getBoundingClientRect().bottom,
      pagerBottomGap: el.getBoundingClientRect().bottom - pager.getBoundingClientRect().bottom,
    };
  });
  expect(Math.abs(ov1920.pagerTopGap - ov1920.pagerBottomGap), '1920px footer pager vertically centered').toBeLessThanOrEqual(2);
});
