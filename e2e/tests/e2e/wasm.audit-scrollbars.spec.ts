import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

// D19 x D23 (B5 round 4): the Audit column rules must hold with the scrollbars real users see.
// Headless Chromium hides scrollbars by default; real Linux/Windows users get a classic scrollbar on the grid's
// inner scroller, which narrows the columns. The D19 invariants must hold there too.
test.use({ launchOptions: { ignoreDefaultArgs: ['--hide-scrollbars'] } });

test('Detail stays >= 280px, hiding follows priority, and no column truncates across the D19 widths', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  const entries = Array.from({ length: 30 }, (_, index) => ({
    id: 3000 - index,
    // The oldest row is a prior-year event (coordinator r4b): date with year, no time, never truncated.
    username: index === 1 ? 'remote-admin-ops' : index === 29 ? 'legacy-ops' : index % 2 === 0 ? 'maya' : 'system',
    action: index === 1 ? 'quota_hard_limit_reached' : 'service_restarted',
    target_type: index === 1 ? 'quota' : 'service',
    target_id: index === 1 ? 'atlas-snapshot-20261125' : `worker-${index + 1}`,
    detail: `Completed scheduled verification pass ${index + 1} across cluster workers with full parity checks.`,
    ip_address: `198.51.100.${14 + index}`,
    severity: index === 1 ? 'critical' : 'info',
    created_at: index === 29 ? '2025-12-28T22:47:00Z' : new Date(Date.UTC(2026, 11, 3, 2, 30 - index, 0)).toISOString(),
  }));
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({ json: { total: 1284, entries } }));
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])').filter({ hasText: 'remote-admin-ops' })).toBeVisible();

  const HIDE_PRIORITY = ['IP address', 'Category', 'Target', 'Detail'];
  const COLUMNS = ['Timestamp', 'Actor', 'Action', 'Category', 'Target', 'Detail', 'IP address'];
  const sweep = [
    { width: 1024, height: 768, expanded: false },
    { width: 1180, height: 800, expanded: false },
    { width: 1280, height: 800, expanded: true },
    { width: 1366, height: 800, expanded: true },
    { width: 1440, height: 900, expanded: true },
    { width: 1920, height: 1080, expanded: true },
    { width: 2560, height: 1440, expanded: true },
  ];
  for (const step of sweep) {
    const at = `${step.width}x${step.height} (real scrollbars)`;
    await page.setViewportSize({ width: step.width, height: step.height });
    const toggle = page.locator('aside.af-sidebar button.af-logo-button');
    if ((await toggle.getAttribute('aria-expanded')) !== String(step.expanded)) await toggle.click();
    await expect(toggle).toHaveAttribute('aria-expanded', String(step.expanded));
    const m = await page.evaluate((columns: string[]) => {
      const gridEl = document.querySelector('.af-audit .af-grid') as HTMLElement;
      const headers = Array.from(document.querySelectorAll('.af-audit .af-grid thead th'));
      const shown = (el: Element) => getComputedStyle(el).display !== 'none' && el.getBoundingClientRect().width > 0;
      const row = Array.from(document.querySelectorAll('.af-audit .af-grid tbody tr:not([data-grid-spacer="true"])'))
        .find(tr => (tr.textContent || '').includes('remote-admin-ops'));
      const cell = (name: string) => row?.querySelector(`td:nth-child(${columns.indexOf(name) + 1})`) as HTMLElement | null;
      const worstOverflow = (target: HTMLElement | null) => {
        if (!target) return Number.POSITIVE_INFINITY;
        return [target, ...Array.from(target.querySelectorAll<HTMLElement>('*'))]
          // WO-r6 D32: Action's faint "Target · Detail" line (`.af-grid-sub`) ellipsises by design; the label must fit.
          .filter(el => !el.closest('.sr-only') && !el.closest('.af-grid-sub') && el.clientWidth > 0)
          .reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0);
      };
      const detail = cell('Detail');
      return {
        scrollbar: gridEl.offsetWidth - gridEl.clientWidth,
        hidden: headers.filter(th => !shown(th)).map(th => (th.textContent || '').replace(/[↕↑↓▲▼]/g, '').trim()),
        scrollWidth: gridEl.scrollWidth,
        clientWidth: gridEl.clientWidth,
        detailShown: detail ? shown(detail) : false,
        detailWidth: detail?.getBoundingClientRect().width ?? -1,
        timestampOverflow: worstOverflow(cell('Timestamp')),
        actorOverflow: worstOverflow(cell('Actor')),
        actionOverflow: worstOverflow(cell('Action')),
      };
    }, COLUMNS);
    const byPriority = [...m.hidden].sort((a, b) => HIDE_PRIORITY.indexOf(a) - HIDE_PRIORITY.indexOf(b));
    expect(byPriority, `hide priority at ${at} (scrollbar ${m.scrollbar}px)`).toEqual(HIDE_PRIORITY.slice(0, m.hidden.length));
    expect(m.hidden, `all 7 columns at 1920+, IP hidden below, at ${at}`).toEqual(step.width >= 1920 ? [] : expect.arrayContaining(['IP address']));
    expect(m.scrollWidth, `no horizontal grid scroll at ${at}`).toBeLessThanOrEqual(m.clientWidth);
    if (step.width >= 1024) expect(m.detailShown, `Detail shows at ${at}`).toBe(true);
    expect(m.detailWidth, `Detail >= 280px at ${at} (scrollbar ${m.scrollbar}px)`).toBeGreaterThanOrEqual(280);
    expect(m.timestampOverflow, `Timestamp never truncates at ${at}`).toBeLessThanOrEqual(0);
    expect(m.actorOverflow, `16-char actor fits at ${at}`).toBeLessThanOrEqual(0);
    expect(m.actionOverflow, `long action fits at ${at}`).toBeLessThanOrEqual(0);

    // Prior-year row: scroll the grid to the bottom (rows are virtualised), measure, scroll back.
    const scroller = page.locator('.af-audit .af-grid').first();
    await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
    const priorRow = grid.locator('tbody tr:not([data-grid-spacer="true"])').filter({ hasText: 'legacy-ops' });
    await expect(priorRow).toBeVisible();
    const prior = await priorRow.locator('td').first().evaluate((td: HTMLElement) => {
      const boxes = [td, ...Array.from(td.querySelectorAll<HTMLElement>('*'))].filter(el => !el.closest('.sr-only') && el.clientWidth > 0);
      return {
        text: td.innerText.trim(),
        overflow: boxes.reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0),
        titles: [td, ...Array.from(td.querySelectorAll('[title]'))].map(el => el.getAttribute('title') || '').filter(Boolean),
      };
    });
    expect(prior.text, `prior-year cell shows its year at ${at}`).toContain('2025');
    expect(prior.text, `prior-year cell shows no time at ${at}`).not.toMatch(/\d{1,2}:\d{2}/);
    expect(prior.overflow, `prior-year Timestamp never truncates at ${at}`).toBeLessThanOrEqual(0);
    expect(prior.titles.some(t => t.includes('2025') && /\d{1,2}:\d{2}/.test(t)), `prior-year title keeps the full timestamp at ${at}`).toBe(true);
    await scroller.evaluate(el => { el.scrollTop = 0; });
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])').filter({ hasText: 'remote-admin-ops' })).toBeVisible();
  }
});
