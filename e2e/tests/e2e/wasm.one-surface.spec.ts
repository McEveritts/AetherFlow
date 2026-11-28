import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

// Runtime guard for the one-surface design (docs/design-system.md): page content
// is never boxed and never pill-shaped. The static Rust contract tests reject the
// retired class names; this checks what the browser actually paints.

const TABS = [
  'overview', 'inbox', 'services', 'marketplace', 'mcbrowser', 'fileshare', 'streaming', 'mediaflow',
  'ai', 'network', 'cluster', 'users', 'audit', 'settings', 'notifications', 'quotas',
];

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

  for (const theme of ['dark', 'light'] as const) {
    test(`every tab paints no cards, wells, or pills in ${theme} mode`, async ({ page }) => {
      test.setTimeout(90_000);
      // Anything the shared mocks do not cover fails closed instead of reaching a real API.
      await page.route('**/api/v1/**', route => route.fulfill({ status: 599, json: { error: 'Missing fixture' } }));
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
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
          const result = await page.evaluate(auditPaintedSurfaces, {
            scope: '#main-content .af-tab-content',
            allowed: ALLOWED_BOXES,
          });
          for (const [kind, list] of Object.entries(result)) {
            findings.push(...list.map(finding => ({ tab, kind, ...finding })));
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
    const response = await page.goto('/');
    expect(response?.headers()['content-security-policy'] ?? '').toContain("style-src 'self'");
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();

    for (const tab of TABS) {
      await test.step(tab, async () => {
        const nav = page.getByTestId(`nav-${tab}`);
        await nav.click();
        await expect(nav).toHaveAttribute('aria-current', 'page');
        await page.waitForLoadState('networkidle');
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
