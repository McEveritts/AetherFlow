import { expect, test, type Page } from '@playwright/test';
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
      const isOverlay = el.matches('[popover], dialog, .af-menu, .af-popover, .af-v2-popover, .af-v2-convos-drawer, .af-topo-help-popover, .af-chart-tooltip');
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
