import { expect, test } from '@playwright/test';
import { installAetherFlowMocks, installOutlineMocks } from './support/mockAetherFlow';

// Runtime guard for the one-surface design (docs/design-system.md): page content
// is never boxed and never pill-shaped. The static Rust contract tests reject the
// retired class names; this checks what the browser actually paints.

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
  if (!root) return { pills: [] as Finding[], boxes: [] as Finding[], radii: [] as Finding[] };

  const alpha = (color: string) => {
    if (!color || color === 'transparent') return 0;
    const match = color.match(/rgba?\(([^)]+)\)/);
    if (!match) return 1;
    const parts = match[1].split(/[ ,/]+/).filter(Boolean);
    return parts.length >= 4 ? parseFloat(parts[3]) : 1;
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
  const controlRadius = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--obs-radius-control')) * 16;

  const pills: Finding[] = [];
  const boxes: Finding[] = [];
  const radii: Finding[] = [];
  for (const el of root.querySelectorAll('*')) {
    // SVG shapes use their own geometry; native range and progress widgets draw their own tracks.
    if (el instanceof SVGElement || el.closest('svg')) continue;
    if (el.matches('progress, input[type="range"], input[type="checkbox"], input[type="radio"]')) continue;
    if (!visible(el)) continue;
    const style = getComputedStyle(el);
    const rect = el.getBoundingClientRect();
    const filled = alpha(style.backgroundColor) > 0;
    const anyBorder = sides.some((side) => sideVisible(style, side));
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
  return { pills, boxes, radii };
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
  for (const readings of [{ cpu_freq_mhz: 3400, load_average: [0.2, 0.3, 0.4] }, {}]) {
    await page.route('**/api/v1/auth/system/metrics', route => route.fulfill({ json: { cpu_usage: 25, ...readings } }));
    await page.goto('/');
    const plots = page.locator('.af-metric-grid section > .my-4');
    await expect(plots).toHaveCount(4);
    const tops = await plots.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().top));
    expect(Math.max(...tops) - Math.min(...tops)).toBeLessThanOrEqual(1);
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
