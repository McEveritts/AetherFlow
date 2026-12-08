import { expect, test, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { inflateSync } from 'node:zlib';
import { installAetherFlowMocks } from './support/mockAetherFlow';

// Round 5 (WO-r5) layout and fit for Users, Quotas and Audit: D25 (one quiet scroll region), D28 (scrollbar look is
// shared), D29 (narrow-width fit). Launched with the scrollbars real users see: headless Chromium hides them by
// default, which would hide exactly the overflow these decisions are about (D23).
test.use({ launchOptions: { ignoreDefaultArgs: ['--hide-scrollbars'] }, timezoneId: 'UTC' });

const ACTORS = ['maya', 'system', 'remote-admin-ops', 'alex', 'flowai'];

function auditEntries(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    id: 7000 - index,
    username: ACTORS[index % ACTORS.length],
    action: index % 4 === 1 ? 'quota_hard_limit_reached' : index % 4 === 2 ? 'peer_grant_updated' : 'service_restarted',
    target_type: index % 4 === 1 ? 'quota' : 'service',
    target_id: index % 4 === 1 ? 'atlas-snapshot-20261125' : `worker-${index + 1}`,
    detail: `Completed scheduled verification pass ${index + 1} across cluster workers with full parity checks.`,
    ip_address: `198.51.100.${10 + (index % 200)}`,
    severity: index % 4 === 1 ? 'critical' : index % 7 === 2 ? 'warning' : 'info',
    created_at: new Date(Date.UTC(2026, 11, 3, 22, 59 - (index % 60), 0) - Math.floor(index / 60) * 3_600_000).toISOString(),
    metadata: { checksum: 'sha256:9f4a21c8e704b3d1a55e88c9012f3a187c0a42de99f18c74b0d62a3ef5591b82', pass: index + 1 },
  }));
}

async function routeAudit(page: Page, entries: unknown[]) {
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({ json: { total: entries.length, entries } }));
}

/**
 * Mocks as the captures do (scripts/docs/capture_screenshots.mjs): an open, answering WebSocket, so the shell shows no
 * "Connection lost — reconnecting..." banner. D25's sizes are "as captured"; the banner adds ~48px above the page.
 */
async function installConnectedMocks(page: Page) {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true, enableWS: true });
  await page.route(/\/api\/v1\/auth\/ws\/ticket(?:\?.*)?$/, route => route.fulfill({ json: { ticket: 'mock-ws-ticket' } }));
  await page.routeWebSocket(/\/api\/v1\/auth\/ws/, ws => {
    ws.onMessage(message => {
      try {
        const parsed = JSON.parse(String(message));
        if (parsed?.type === 'PING' || parsed?.type === 'ping') ws.send(JSON.stringify({ type: 'PONG' }));
      } catch {
        // Ignore non-JSON heartbeat frames.
      }
    });
  });
}

async function setSidebar(page: Page, expanded: boolean) {
  const sidebar = page.locator('aside.af-sidebar');
  const toggle = sidebar.locator('button.af-logo-button');
  if ((await toggle.getAttribute('aria-expanded')) !== String(expanded)) await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', String(expanded));
  const targetWidth = expanded ? 238 : 84;
  await expect
    .poll(async () => Math.round((await sidebar.boundingBox())?.width ?? 0))
    .toBe(targetWidth);
}

/** Page scroll container (`main`) and document overflow, plus the Audit grid scroller and how the events panel fills. */
function measureAuditLayout(page: Page) {
  return page.evaluate(() => {
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const panel = grid.closest('.af-v2-panel') as HTMLElement;
    const scrolling = document.scrollingElement as HTMLElement;
    // Space under the events panel that is not padding, border or margin of its ancestors up to `main`:
    // the grid takes the remaining height, so only the row-snap remainder (< one 44px row) may be left over.
    let chrome = parseFloat(getComputedStyle(panel).marginBottom) || 0;
    for (let el = panel.parentElement; el && el !== main.parentElement; el = el.parentElement) {
      const cs = getComputedStyle(el);
      chrome += (parseFloat(cs.paddingBottom) || 0) + (parseFloat(cs.borderBottomWidth) || 0);
      if (el !== main) chrome += parseFloat(cs.marginBottom) || 0;
    }
    const viewportBottom = Math.min(main.getBoundingClientRect().bottom, window.innerHeight);
    const gridRect = grid.getBoundingClientRect();
    return {
      mainOverflow: main.scrollHeight - main.clientHeight,
      docOverflow: scrolling.scrollHeight - scrolling.clientHeight,
      gridOverflow: grid.scrollHeight - grid.clientHeight,
      gridHeight: gridRect.height,
      gridOverflowY: getComputedStyle(grid).overflowY,
      leftover: viewportBottom - panel.getBoundingClientRect().bottom - chrome,
      bodyRows: grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])').length,
      rowHeight: (grid.querySelector('tbody tr:not([data-grid-spacer="true"])') as HTMLElement | null)?.getBoundingClientRect().height ?? 44,
    };
  });
}

/** The rules between the last body row and the footer, and any gap between them. */
function measureGridFoot(page: Page) {
  return page.evaluate(() => {
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const footer = document.querySelector('.af-audit .af-v2-pager') as HTMLElement;
    const rows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[];
    const last = rows[rows.length - 1];
    const visible = (width: string, color: string) => parseFloat(width) > 0.1 && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(color);
    const rules: string[] = [];
    const bottomRule = (el: Element, name: string) => {
      const cs = getComputedStyle(el);
      if (visible(cs.borderBottomWidth, cs.borderBottomColor)) rules.push(`${name} border-bottom`);
    };
    // Bottom borders of the last row (cells), the table, the scroller and every wrapper up to the footer's parent.
    const cells = Array.from(last.querySelectorAll('td')).filter(td => getComputedStyle(td).display !== 'none');
    if (cells.some(td => { const cs = getComputedStyle(td); return visible(cs.borderBottomWidth, cs.borderBottomColor); })) rules.push('last row cells border-bottom');
    bottomRule(last, 'last row');
    for (let el: Element | null = last.parentElement; el && el !== footer.parentElement; el = el.parentElement) {
      bottomRule(el, el.tagName.toLowerCase() + (el.className ? `.${String(el.className).trim().split(/\s+/).join('.')}` : ''));
    }
    const fcs = getComputedStyle(footer);
    if (visible(fcs.borderTopWidth, fcs.borderTopColor)) rules.push('footer border-top');
    // WO-r8 B4.6: the footer may draw its top rule as a pseudo-element line (inset by the scrollbar gutter).
    for (const pseudo of ['::before', '::after']) {
      const pcs = getComputedStyle(footer, pseudo);
      if (pcs.content !== 'none' && pcs.display !== 'none' && visible(pcs.borderTopWidth, pcs.borderTopColor)) rules.push(`footer ${pseudo} rule`);
    }
    const lastRect = last.getBoundingClientRect();
    const gridRect = grid.getBoundingClientRect();
    return {
      rowCount: rows.length,
      lastRowHeight: lastRect.height,
      gridHeight: gridRect.height,
      bandUnderRows: gridRect.bottom - lastRect.bottom,
      gapToFooter: footer.getBoundingClientRect().top - gridRect.bottom,
      gridOverflow: grid.scrollHeight - grid.clientHeight,
      rules,
    };
  });
}

const DESKTOP = [
  { width: 1920, height: 1080, expanded: true },
  { width: 1440, height: 900, expanded: true },
  { width: 1366, height: 768, expanded: true },
  { width: 1280, height: 800, expanded: true },
  { width: 1024, height: 768, expanded: false },
];

test('D25: at the five desktop sizes only the Audit grid scrolls, filling the viewport (D33: no row snap); with filters open the page scrolls only at the 5-row minimum', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(120));
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.goto('/?tab=audit');
  await expect(page.getByText('Connection lost', { exact: false }), 'no reconnect banner (as captured)').toHaveCount(0);
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();

  const moreFilters = page.getByRole('button', { name: /^More filters/ });
  for (const step of DESKTOP) {
    const at = `${step.width}x${step.height}`;
    await page.setViewportSize({ width: step.width, height: step.height });
    await setSidebar(page, step.expanded);
    await expect(moreFilters).toHaveAttribute('aria-expanded', 'false');
    await expect(page.getByText('Connection lost', { exact: false }), `no reconnect banner at ${at}`).toHaveCount(0);
    await expect.poll(async () => (await measureAuditLayout(page)).mainOverflow, { message: `page settles at ${at}` }).toBeLessThanOrEqual(1);
    const m = await measureAuditLayout(page);
    expect(m.mainOverflow, `page scroll container has no vertical overflow at ${at}`).toBeLessThanOrEqual(1);
    expect(m.docOverflow, `document has no vertical overflow at ${at}`).toBeLessThanOrEqual(1);
    expect(m.gridOverflow, `the grid scrolls at ${at}`).toBeGreaterThan(0);
    expect(['auto', 'scroll'], `grid is a vertical scroller at ${at}`).toContain(m.gridOverflowY);
    expect(m.gridHeight, `grid keeps the 5-row minimum at ${at}`).toBeGreaterThanOrEqual(256 - 0.5);
    // WO-r6 D33 replaced the r5 row snap (36 + k*44). WO-r7 D36 (changed outcome): the cap only ever shrinks from the
    // measured room, by less than one row, so the scroll port ends on a clean edge. Was `leftover <= 1` (r6).
    expect(m.leftover, `D36: under the panel less than one row (${m.rowHeight}px) besides the gutter (leftover ${m.leftover}px) at ${at}`).toBeLessThan(m.rowHeight);
    expect(m.leftover, `events panel ends inside the viewport at ${at}`).toBeGreaterThanOrEqual(-1);

    // Filters open: the page may scroll only when the grid is already at its 5-row minimum.
    await moreFilters.click();
    await expect(page.locator('#af-audit-more-filters')).toBeVisible();
    const open = await measureAuditLayout(page);
    expect(open.gridHeight, `grid keeps the 5-row minimum with filters open at ${at}`).toBeGreaterThanOrEqual(256 - 0.5);
    if (open.mainOverflow <= 1) {
      expect(open.leftover, `with filters open the grid takes the remaining height, less than one row left (D36) at ${at}`).toBeLessThan(open.rowHeight);
      expect(open.leftover, `with filters open the events panel ends inside the viewport at ${at}`).toBeGreaterThanOrEqual(-1);
    }
    if (open.mainOverflow > 1) {
      expect(open.gridHeight, `page scrolls with filters open at ${at} only because the grid is at its minimum`).toBeLessThanOrEqual(256 + 0.5);
    }
    test.info().annotations.push({
      type: 'D25 measure',
      description: `${at}: closed main ${m.mainOverflow} grid ${m.gridHeight}/${m.gridOverflow} leftover ${m.leftover.toFixed(1)}; open main ${open.mainOverflow} grid ${open.gridHeight}`,
    });
    await moreFilters.click();
    await expect(page.locator('#af-audit-more-filters')).toHaveCount(0);
  }
});

test('D25: with few rows the Audit grid shrinks to its rows and the footer follows with no rule between them (WO-r11 D54), at every width', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(3));
  await page.setViewportSize({ width: 1920, height: 1080 });
  await page.goto('/?tab=audit');
  await expect(page.getByText('Connection lost', { exact: false }), 'no reconnect banner (as captured)').toHaveCount(0);
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();

  for (const step of [...DESKTOP, { width: 768, height: 1024, expanded: false }, { width: 390, height: 844, expanded: false }]) {
    const at = `${step.width}x${step.height}`;
    await page.setViewportSize({ width: step.width, height: step.height });
    if (step.width >= 1024) await setSidebar(page, step.expanded);
    await expect(grid).toBeVisible();
    const f = await measureGridFoot(page);
    expect(f.rowCount, `all 3 rows rendered at ${at}`).toBe(3);
    expect(f.gridOverflow, `no inner scroll with 3 rows at ${at}`).toBeLessThanOrEqual(1);
    expect(f.bandUnderRows, `no empty band under the last row at ${at}`).toBeLessThanOrEqual(1);
    expect(f.gapToFooter, `footer directly under the grid at ${at}`).toBeLessThanOrEqual(1);
    expect(f.gapToFooter, `footer does not overlap the grid at ${at}`).toBeGreaterThanOrEqual(-1);
    // WO-r11 D54 (changed outcome; r5–r10: exactly one rule, the footer's): rows divide only between rows, so no rule
    // sits under the last row or above the pager.
    expect(f.rules, `D54: no rule between the last row and the footer at ${at}`).toEqual([]);
    if (step.width >= 1024) {
      expect(Math.abs(f.gridHeight - (36 + 3 * 44)), `grid is exactly as tall as its rows (${f.gridHeight}px) at ${at}`).toBeLessThanOrEqual(1);
    }
  }
});

test('D25: phones have no inner Audit scroller, render every row, and the keyboard cursor scrolls the page', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
  const entries = auditEntries(40);
  await routeAudit(page, entries);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/?tab=audit');
  await expect(page.getByText('Connection lost', { exact: false }), 'no reconnect banner (as captured)').toHaveCount(0);
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();

  const m = await measureAuditLayout(page);
  expect(m.gridOverflow, 'no inner scroller on phones').toBeLessThanOrEqual(1);
  expect(m.bodyRows, 'every row is rendered when the grid is not height-capped').toBe(entries.length);
  expect(Math.max(m.mainOverflow, m.docOverflow), 'the page scrolls instead').toBeGreaterThan(0);

  await grid.focus();
  for (let i = 0; i < 25; i += 1) await page.keyboard.press('ArrowDown');
  const cursor = grid.locator('tbody tr[aria-selected="true"]');
  await expect(cursor).toHaveCount(1);
  await expect.poll(() => cursor.evaluate(row => {
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    const r = row.getBoundingClientRect();
    const b = main.getBoundingClientRect();
    return r.top >= b.top - 1 && r.bottom <= Math.min(b.bottom, window.innerHeight) + 1;
  }), { message: 'the cursor row is scrolled into the page viewport' }).toBe(true);
});

test('D25: grid scrollers and drawer bodies on Users and Audit use the quiet scrollbar per engine', async ({ page, browserName }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  const entries = auditEntries(60).map((entry, index) => index === 0
    ? { ...entry, metadata: { ...entry.metadata, notes: Array.from({ length: 80 }, (_, i) => `step ${i + 1}: verified path parity on worker ${i % 7}`) } }
    : entry);
  await routeAudit(page, entries);
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: Array.from({ length: 24 }, (_, index) => ({
        id: index + 1,
        username: index === 0 ? 'admin' : `operator-${index + 1}`,
        email: `${index === 0 ? 'admin' : `operator-${index + 1}`}@example.com`,
        role: index < 2 ? 'admin' : 'user',
        totp_enabled: index % 2 === 0,
        is_oauth: index % 3 === 0,
        created_at: '2026-11-02T10:00:00Z',
      })),
    },
  }));
  await page.setViewportSize({ width: 1440, height: 900 });

  type ScrollerStyle = { where: string; scrollbarWidth: string; scrollbarColor: string; gutter: number; overflows: boolean; thumb: string; control: string; authoredWidth: string[] };
  const readScrollers = (selector: string, where: string) => page.evaluate(({ selector: sel, where: label }) => {
    const root = document.querySelector('[data-ui="v2"]') as HTMLElement;
    const probe = document.createElement('span');
    probe.style.color = 'var(--af-v2-border-strong)';
    root.appendChild(probe);
    const thumb = getComputedStyle(probe).color;
    probe.remove();
    // Playwright's Firefox computes scrollbar-width: none for every element (an unstyled control div included), so
    // also collect the authored scrollbar-width values that apply to each scroller, in stylesheet order, honouring
    // @supports and @media conditions.
    const control = (() => {
      const div = document.createElement('div');
      document.body.appendChild(div);
      const value = getComputedStyle(div).scrollbarWidth;
      div.remove();
      return value;
    })();
    const authored = (el: Element) => {
      const values: string[] = [];
      const walk = (rules: CSSRuleList) => {
        for (const rule of Array.from(rules)) {
          if (rule instanceof CSSSupportsRule && !CSS.supports(rule.conditionText)) continue;
          if (rule instanceof CSSMediaRule && !window.matchMedia(rule.conditionText).matches) continue;
          if (rule instanceof CSSStyleRule) {
            const value = rule.style.getPropertyValue('scrollbar-width');
            let matches = false;
            try { matches = Boolean(value) && el.matches(rule.selectorText); } catch { matches = false; }
            if (matches) values.push(value);
          }
          if ('cssRules' in rule && (rule as CSSGroupingRule).cssRules) walk((rule as CSSGroupingRule).cssRules);
        }
      };
      for (const sheet of Array.from(document.styleSheets)) {
        try { walk(sheet.cssRules); } catch { /* cross-origin sheet */ }
      }
      return values;
    };
    return Array.from(document.querySelectorAll<HTMLElement>(sel))
      .filter(el => /^(auto|scroll)$/.test(getComputedStyle(el).overflowY))
      .map(el => {
        const cs = getComputedStyle(el);
        return {
          where: `${label} ${el.tagName.toLowerCase()}.${String(el.className).trim().split(/\s+/).join('.')}`,
          scrollbarWidth: cs.scrollbarWidth,
          scrollbarColor: cs.scrollbarColor,
          gutter: el.offsetWidth - el.clientWidth - (parseFloat(cs.borderLeftWidth) || 0) - (parseFloat(cs.borderRightWidth) || 0),
          overflows: el.scrollHeight > el.clientHeight + 1,
          thumb,
          control,
          authoredWidth: authored(el),
        };
      });
  }, { selector, where });

  const checkScrollers = (list: ScrollerStyle[], what: string) => {
    expect(list.length, `${what}: at least one scroller found`).toBeGreaterThan(0);
    for (const s of list) {
      if (browserName === 'chromium') {
        // Chromium honours ::-webkit-scrollbar only while both standard properties are auto.
        expect(s.scrollbarWidth, `${s.where}: scrollbar-width`).toBe('auto');
        expect(s.scrollbarColor, `${s.where}: scrollbar-color`).toBe('auto');
        if (s.overflows) expect(s.gutter, `${s.where}: 6px ::-webkit-scrollbar`).toBe(6);
      } else {
        if (s.control === 'none') {
          // Engine-forced (see above): the cascade we author must still end in thin for this scroller.
          expect(s.authoredWidth.at(-1), `${s.where}: authored scrollbar-width (${s.authoredWidth.join(' → ')})`).toBe('thin');
        } else {
          expect(s.scrollbarWidth, `${s.where}: scrollbar-width`).toBe('thin');
        }
        const [thumbColor, ...trackParts] = s.scrollbarColor.split(/\s(?=rgb|transparent)/);
        expect(thumbColor, `${s.where}: thumb is --af-v2-border-strong`).toBe(s.thumb);
        expect(trackParts.join(' '), `${s.where}: track is transparent`).toMatch(/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/);
      }
    }
  };

  await page.goto('/?tab=audit');
  const auditGrid = page.getByRole('grid').first();
  await expect(auditGrid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  const auditGrids = await readScrollers('.af-audit .af-grid', 'audit grid');
  expect(auditGrids.some(s => s.overflows), 'the audit grid overflows (so its scrollbar renders)').toBe(true);
  checkScrollers(auditGrids, 'Audit grid');
  await auditGrid.getByRole('row').filter({ hasText: 'worker-1' }).first().click();
  const auditDrawer = page.getByRole('dialog', { name: 'Audit event details' });
  await expect(auditDrawer).toBeVisible();
  checkScrollers(await readScrollers('.af-audit dialog[open], .af-audit dialog[open] *', 'audit drawer'), 'Audit drawer body');
  await page.keyboard.press('Escape');
  await expect(auditDrawer).toBeHidden();

  await page.goto('/?tab=users');
  const usersGrid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(usersGrid).toBeVisible();
  checkScrollers(await readScrollers('.af-users .af-grid', 'users grid'), 'Users grid');
  await usersGrid.getByRole('button', { name: /^Details · operator-3/ }).click();
  const usersDrawer = page.getByRole('dialog', { name: 'Manage user' });
  await expect(usersDrawer).toBeVisible();
  checkScrollers(await readScrollers('.af-users dialog[open], .af-users dialog[open] *', 'users drawer'), 'Users drawer body');
});

test('D29: the Quotas ⋯ button keeps a 12px inset inside its row from 1201 to 1500px (expanded sidebar, real scrollbars)', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  const TiB = 1024 ** 4;
  const special = [
    { username: 'sam', quota_bytes: 2 * TiB, used_bytes: Math.round(1.72 * TiB), soft_limit_bytes: Math.round(1.6 * TiB), configured: true, status: 'warning', source: 'runner', grace_status: '6d remaining' },
    { username: 'devon', quota_bytes: TiB, used_bytes: TiB, soft_limit_bytes: Math.round(0.85 * TiB), configured: true, status: 'exceeded', source: 'runner', grace_status: 'Expired' },
    { username: 'priya', quota_bytes: 0, used_bytes: 128 * 1024 ** 3, soft_limit_bytes: null, configured: false, status: 'unconfigured', source: 'runner', grace_status: null },
  ];
  const quotas = Array.from({ length: 25 }, (_, index) => Object.assign({
    user_id: index + 1,
    username: `archive-replica-tenant-${String(index + 1).padStart(2, '0')}`,
    quota_bytes: 4 * TiB,
    used_bytes: Math.round((0.3 + (index % 7) / 10) * 4 * TiB),
    soft_limit_bytes: Math.round(3.6 * TiB) as number | null,
    configured: true,
    status: 'active',
    source: index % 2 ? 'manual' : 'runner',
    grace_status: null as string | null,
    updated_at: '2026-12-03T02:34:00Z',
  }, index < special.length ? special[index] : {}));
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas } }));
  await page.setViewportSize({ width: 1500, height: 900 });
  await page.goto('/?tab=quotas');
  const rows = page.locator('[data-quota-row="true"]');
  await expect(rows.first()).toBeVisible();
  await setSidebar(page, true);
  // One editor open: the expanded row's tray is where the r4 overflow showed.
  const first = rows.first();
  await first.getByRole('button', { name: 'Edit limit', exact: true }).click();
  await expect(first.getByLabel('Allocated disk space', { exact: true })).toBeVisible();

  for (const width of [1201, 1240, 1280, 1366, 1440, 1500]) {
    await page.setViewportSize({ width, height: 900 });
    await expect(page.locator('aside.af-sidebar')).toHaveClass(/\baf-sidebar-expanded\b/);
    await expect(rows.first()).toBeVisible();
    const measured = await page.evaluate(() => {
      const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
      return {
        pageScrollbar: main.offsetWidth - main.clientWidth,
        rows: Array.from(document.querySelectorAll<HTMLElement>('[data-quota-row="true"]')).map(row => {
          const button = Array.from(row.querySelectorAll<HTMLElement>('button'))
            .find(b => /^More actions for /.test(b.getAttribute('aria-label') || '')) ?? null;
          const r = row.getBoundingClientRect();
          const b = button?.getBoundingClientRect();
          return {
            name: row.querySelector('h3')?.textContent?.trim() ?? '?',
            found: Boolean(button),
            inset: b ? r.right - b.right : Number.NaN,
            leftInside: b ? b.left >= r.left : false,
            overflow: row.scrollWidth - row.clientWidth,
          };
        }),
      };
    });
    const at = `${width}px (page scrollbar ${measured.pageScrollbar}px)`;
    expect(measured.rows.length, `rows render at ${at}`).toBeGreaterThan(0);
    for (const r of measured.rows) {
      expect(r.found, `${r.name}: ⋯ button at ${at}`).toBe(true);
      expect(Math.abs(r.inset - 12), `${r.name}: ⋯ keeps a 12px inset (${r.inset.toFixed(1)}px) at ${at}`).toBeLessThanOrEqual(0.5);
      expect(r.leftInside, `${r.name}: ⋯ inside the row at ${at}`).toBe(true);
      expect(r.overflow, `${r.name}: row has no horizontal overflow at ${at}`).toBeLessThanOrEqual(0);
    }
    const insets = measured.rows.map(r => r.inset);
    test.info().annotations.push({ type: 'D29 quotas inset', description: `${at}: min ${Math.min(...insets).toFixed(1)}px max ${Math.max(...insets).toFixed(1)}px` });
  }
});

for (const locale of ['en', 'de'] as const) {
  test(`D29: phone Audit timestamps are never cut in ${locale} at 390 and 480`, async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
    await page.addInitScript((lang) => {
      window.localStorage.setItem('aetherflow-language', lang);
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    }, locale);
    // Widest current-year short times: two-digit day and hour; September is "Sept." in German.
    const times = ['2026-09-30T22:59:00Z', '2026-11-28T12:39:00Z', '2026-12-14T12:39:00Z', '2026-12-03T10:47:00Z'];
    const entries = auditEntries(times.length).map((entry, index) => ({ ...entry, created_at: times[index], username: 'remote-admin-ops' }));
    await routeAudit(page, entries);
    for (const width of [390, 480]) {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/?tab=audit');
      const grid = page.getByRole('grid').first();
      await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(times.length);
      // D38 (r7): on phones the actor is the cell's second line (`.af-grid-sub`); the timestamp is the cell's first
      // line, so it is read and scanned without that line (the time assertions are unchanged).
      const cells = await grid.locator('tbody tr:not([data-grid-spacer="true"]) td:first-child').evaluateAll(tds => tds.map(td => {
        const time = (td.querySelector('.af-grid-value') ?? td) as HTMLElement;
        const boxes = [td as HTMLElement, ...Array.from(td.querySelectorAll<HTMLElement>('*'))]
          .filter(el => !el.closest('.sr-only') && !el.closest('.af-grid-sub') && el.clientWidth > 0);
        return {
          text: time.innerText.trim(),
          overflow: boxes.reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0),
          shown: getComputedStyle(td).display !== 'none' && td.getBoundingClientRect().width > 0,
        };
      }));
      for (const cell of cells) {
        const at = `${locale} ${width}px "${cell.text}"`;
        expect(cell.shown, `timestamp column shows at ${at}`).toBe(true);
        expect(cell.text, `full short time with its clock time at ${at}`).toMatch(/\d{1,2}:\d{2}/);
        expect(cell.text, `no ellipsis character at ${at}`).not.toContain('…');
        expect(cell.overflow, `timestamp not truncated at ${at}`).toBeLessThanOrEqual(0);
      }
      const first = cells.find(c => /12:39/.test(c.text) && /14/.test(c.text));
      expect(first?.text, `${locale} short format at ${width}px`).toMatch(locale === 'en' ? /^Dec 14, 12:39\s?PM$/ : /^14\. Dez\., 12:39$/);
    }
  });
}

test('D29: the Audit toolbar is one row from 1024 up, with the search between 200 and 320px', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(30));
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  for (const step of [
    { width: 1024, height: 768, expanded: false },
    { width: 1180, height: 800, expanded: false },
    { width: 1280, height: 800, expanded: true },
    { width: 1366, height: 768, expanded: true },
    { width: 1440, height: 900, expanded: true },
  ]) {
    const at = `${step.width}x${step.height}`;
    await page.setViewportSize({ width: step.width, height: step.height });
    await setSidebar(page, step.expanded);
    // Measure the settled layout: right after a resize / sidebar toggle the toolbar can still be mid-relayout;
    // poll until two reads 100ms apart agree.
    const measureToolbar = () => page.evaluate(() => {
      const toolbar = document.querySelector('.af-audit .af-v2-toolbar') as HTMLElement;
      const items = Array.from(toolbar.querySelectorAll<HTMLElement>('input, select, button'))
        .filter(el => !el.closest('.sr-only') && el.getBoundingClientRect().width > 0)
        .map(el => ({ name: el.getAttribute('aria-label') || el.textContent?.trim() || el.tagName, rect: el.getBoundingClientRect() }));
      const search = toolbar.querySelector('input[type="search"]') as HTMLElement;
      const searchBox = (search.closest('.af-v2-input-wrap') as HTMLElement | null) ?? search;
      return {
        names: items.map(i => i.name),
        maxTop: Math.max(...items.map(i => i.rect.top)),
        minBottom: Math.min(...items.map(i => i.rect.bottom)),
        searchWidth: searchBox.getBoundingClientRect().width,
        toolbarOverflow: toolbar.scrollWidth - toolbar.clientWidth,
      };
    });
    let t = await measureToolbar();
    await expect.poll(async () => {
      await page.waitForTimeout(100);
      const next = await measureToolbar();
      const same = JSON.stringify(next) === JSON.stringify(t);
      t = next;
      return same;
    }, { message: `the Audit toolbar settles at ${at}`, timeout: 5_000 }).toBe(true);
    expect(t.names.length, `toolbar controls at ${at}`).toBeGreaterThanOrEqual(5);
    expect(t.maxTop, `every toolbar control shares one row at ${at} (${t.names.join(', ')})`).toBeLessThan(t.minBottom);
    expect(t.searchWidth, `search >= 200px at ${at}`).toBeGreaterThanOrEqual(200 - 0.5);
    expect(t.searchWidth, `search <= 320px at ${at}`).toBeLessThanOrEqual(320 + 0.5);
    expect(t.toolbarOverflow, `toolbar has no horizontal overflow at ${at}`).toBeLessThanOrEqual(0);
  }
});

test('D29 / D38: the phone Audit toolbar keeps one stable layout with and without the filter badge (More filters and the exports on one row), labels at least 13px', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
  await routeAudit(page, auditEntries(12));
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();

  const measureToolbar = () => page.evaluate(() => {
    const toolbar = document.querySelector('.af-audit .af-v2-toolbar') as HTMLElement;
    const cs = getComputedStyle(toolbar);
    const tr = toolbar.getBoundingClientRect();
    const contentLeft = (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.borderLeftWidth) || 0);
    const contentRight = tr.width - (parseFloat(cs.paddingRight) || 0) - (parseFloat(cs.borderRightWidth) || 0);
    const button = (pattern: RegExp) => Array.from(toolbar.querySelectorAll<HTMLElement>('button'))
      .find(b => pattern.test((b.getAttribute('aria-label') || b.textContent || '').trim()));
    // Relative to the toolbar's own box, so a page scroll between the two states doesn't count as a layout change.
    const box = (el: Element | null | undefined) => {
      const r = el?.getBoundingClientRect();
      return r ? { x: r.left - tr.left, y: r.top - tr.top, w: r.width, h: r.height } : null;
    };
    const search = toolbar.querySelector('input[type="search"]') as HTMLElement;
    const more = button(/^More filters/);
    const others = Array.from(toolbar.querySelectorAll<HTMLElement>('input, select, button'))
      .filter(el => el !== more && !el.closest('.sr-only') && el.getBoundingClientRect().width > 0);
    const moreRect = more?.getBoundingClientRect();
    const textEls = Array.from(toolbar.querySelectorAll<HTMLElement>('button, button span, label, select, input'))
      .filter(el => !el.closest('.sr-only') && !el.classList.contains('af-v2-toolbar-count') && el.getBoundingClientRect().width > 0
        && (el.tagName === 'INPUT' || el.tagName === 'SELECT' || (el.textContent || '').trim().length > 0));
    return {
      contentLeft,
      contentRight,
      boxes: {
        search: box(search.closest('.af-v2-input-wrap') ?? search),
        category: box(toolbar.querySelector('#af-audit-category')),
        severity: box(toolbar.querySelector('#af-audit-severity')),
        more: box(more),
        csv: box(button(/^Export CSV$/)),
        json: box(button(/^Export JSON$/)),
      },
      moreSharesRow: moreRect ? others.some(el => {
        const r = el.getBoundingClientRect();
        return r.top < moreRect.bottom - 1 && r.bottom > moreRect.top + 1;
      }) : true,
      smallestFont: Math.min(...textEls.map(el => parseFloat(getComputedStyle(el).fontSize))),
      badge: toolbar.querySelector('.af-v2-toolbar-count')?.textContent?.trim() ?? null,
    };
  });

  const plain = await measureToolbar();
  expect(plain.badge, 'no badge without a hidden filter').toBeNull();

  const moreFilters = page.getByRole('button', { name: /^More filters/ });
  await moreFilters.click();
  await page.locator('#af-audit-actor').fill('maya');
  await moreFilters.click();
  await expect(page.locator('#af-audit-more-filters')).toHaveCount(0);
  await expect(page.locator('.af-audit .af-v2-toolbar-count')).toHaveText('1');
  const badged = await measureToolbar();

  for (const [state, t] of [['without badge', plain], ['with badge', badged]] as const) {
    const { more, csv, json } = t.boxes;
    expect(more && csv && json, `More filters and both exports render ${state}`).toBeTruthy();
    // WO-r7 D38 (changed outcome): More filters and the two exports share ONE row (r6: More filters on its own
    // full row, the exports 50/50 on the next). The row still spans the toolbar edge to edge, in a stable layout.
    expect(t.moreSharesRow, `More filters shares its row with the exports ${state}`).toBe(true);
    expect(Math.abs(more!.y - csv!.y), `More filters and Export CSV share one row ${state}`).toBeLessThanOrEqual(0.5);
    expect(Math.abs(csv!.y - json!.y), `exports share a row ${state}`).toBeLessThanOrEqual(0.5);
    expect(Math.abs(more!.h - csv!.h), `More filters and the exports are equally tall ${state}`).toBeLessThanOrEqual(0.5);
    expect(Math.abs(more!.x - t.contentLeft), `More filters starts at the toolbar edge ${state}`).toBeLessThanOrEqual(1);
    expect(csv!.x, `Export CSV follows More filters ${state}`).toBeGreaterThanOrEqual(more!.x + more!.w - 0.5);
    expect(json!.x, `Export JSON follows Export CSV ${state}`).toBeGreaterThanOrEqual(csv!.x + csv!.w - 0.5);
    expect(Math.abs(json!.x + json!.w - t.contentRight), `Export JSON ends at the toolbar edge ${state}`).toBeLessThanOrEqual(1);
    for (const [name, box] of [['More filters', more], ['Export CSV', csv], ['Export JSON', json]] as const) {
      expect(box!.h, `${name} keeps a 44px touch target ${state}`).toBeGreaterThanOrEqual(44 - 0.5);
    }
    expect(t.smallestFont, `toolbar labels >= 13px ${state}`).toBeGreaterThanOrEqual(13);
  }
  for (const key of Object.keys(plain.boxes) as Array<keyof typeof plain.boxes>) {
    const a = plain.boxes[key];
    const b = badged.boxes[key];
    expect(a && b, `${key} renders in both states`).toBeTruthy();
    for (const dim of ['x', 'y', 'w', 'h'] as const) {
      expect(Math.abs(a![dim] - b![dim]), `${key}.${dim} is the same with and without the badge (${a![dim]} vs ${b![dim]})`).toBeLessThanOrEqual(0.5);
    }
  }
});

test('D28: one search field and one no-match block on Users, Quotas and Audit', async ({ page, browserName }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: { quotas: [{ user_id: 2, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' }] },
  }));
  await routeAudit(page, auditEntries(6));
  await page.setViewportSize({ width: 1440, height: 900 });

  const pages = [
    { tab: 'users', root: '.af-users', title: 'No matching accounts', ready: 'sam' },
    { tab: 'quotas', root: '.af-quotas', title: 'No matching tenants', ready: 'sam' },
    { tab: 'audit', root: '.af-audit', title: 'No matching events', ready: 'worker-1' },
  ];
  const signatures: Record<string, unknown> = {};
  for (const p of pages) {
    await page.goto(`/?tab=${p.tab}`);
    const root = page.locator(p.root);
    // Visible match: since WO-r6 D32, Audit rows also carry a hidden-at-desktop "Target · Detail" line with the same text.
    await expect(root.getByText(p.ready).filter({ visible: true }).first()).toBeVisible();
    const search = root.locator('input[type="search"]').first();
    await search.click();
    await expect(search).toBeFocused();

    // One 1px accent border on the field, no outline ring and no box-shadow ring (input or its wrap).
    const readFocus = () => search.evaluate((input: HTMLElement) => {
      const probe = document.createElement('span');
      probe.style.color = 'var(--af-v2-accent)';
      (input.closest('[data-ui="v2"]') as HTMLElement).appendChild(probe);
      const accent = getComputedStyle(probe).color;
      probe.remove();
      const wrap = input.closest('.af-v2-input-wrap') as HTMLElement | null;
      const parts = [input, ...(wrap ? [wrap] : [])].map(el => {
        const cs = getComputedStyle(el);
        const widths = [cs.borderTopWidth, cs.borderRightWidth, cs.borderBottomWidth, cs.borderLeftWidth];
        const colors = [cs.borderTopColor, cs.borderRightColor, cs.borderBottomColor, cs.borderLeftColor];
        return {
          // A visible ring: an outline that paints (a transparent outline draws nothing) or any box-shadow.
          ring: (cs.outlineStyle !== 'none' && parseFloat(cs.outlineWidth) > 0
            && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(cs.outlineColor)) || cs.boxShadow !== 'none',
          accentBorder: widths.every(w => w === '1px') && colors.every(c => c === accent),
          rect: el.getBoundingClientRect(),
          radius: cs.borderTopLeftRadius,
        };
      });
      const carrier = parts.find(part => part.accentBorder);
      return {
        rings: parts.filter(part => part.ring).length,
        accentBorders: parts.filter(part => part.accentBorder).length,
        height: carrier ? Math.round(carrier.rect.height) : -1,
        radius: carrier?.radius ?? '',
      };
    });
    await expect.poll(async () => (await readFocus()).accentBorders, { message: `${p.tab}: one accent focus border` }).toBe(1);
    const focus = await readFocus();
    expect(focus.rings, `${p.tab}: no outline or box-shadow ring on the focused search`).toBe(0);
    // D28 names the focus border and the clear ×; field height is recorded, not compared (Users 32px vs 34px: reported).
    signatures[p.tab] = { radius: focus.radius };
    test.info().annotations.push({ type: 'D28 search height', description: `${p.tab}: ${focus.height}px` });

    if (browserName === 'chromium') {
      await search.fill('s');
      // getComputedStyle can't read ::-webkit-search-cancel-button, so find the rules that style it for this input
      // in the CSSOM (selector minus the pseudo matches the input; not a :hover state) and read their mask/fill.
      const cancel = await search.evaluate((input: HTMLElement) => {
        const found: Array<{ mask: string; background: string }> = [];
        const walk = (rules: CSSRuleList) => {
          for (const rule of Array.from(rules)) {
            if (rule instanceof CSSStyleRule && rule.selectorText.includes('::-webkit-search-cancel-button')) {
              // Split the selector list on top-level commas only (`:is(.af-users, .af-quotas, .af-audit)` has inner ones).
              const parts: string[] = [];
              let depth = 0;
              let current = '';
              for (const ch of rule.selectorText) {
                if (ch === '(') depth += 1;
                if (ch === ')') depth -= 1;
                if (ch === ',' && depth === 0) { parts.push(current); current = ''; } else current += ch;
              }
              parts.push(current);
              const applies = parts.some(part => {
                const [base, rest] = part.split('::-webkit-search-cancel-button');
                if (rest && rest.trim()) return false;
                try { return input.matches(base.trim()); } catch { return false; }
              });
              if (applies) {
                found.push({
                  mask: rule.style.getPropertyValue('mask-image') || rule.style.getPropertyValue('-webkit-mask-image') || rule.style.getPropertyValue('mask') || rule.style.getPropertyValue('-webkit-mask'),
                  background: rule.style.getPropertyValue('background-color'),
                });
              }
            }
            if ('cssRules' in rule && (rule as CSSGroupingRule).cssRules) walk((rule as CSSGroupingRule).cssRules);
          }
        };
        for (const sheet of Array.from(document.styleSheets)) {
          try { walk(sheet.cssRules); } catch { /* cross-origin sheet */ }
        }
        const styled = found.filter(f => f.mask && f.mask !== 'none');
        return { mask: styled.length ? styled[styled.length - 1].mask : 'none', background: styled.length ? styled[styled.length - 1].background : '' };
      });
      expect(cancel.mask, `${p.tab}: styled clear × uses a mask`).toMatch(/url\(/);
      expect(cancel.background, `${p.tab}: clear × is filled with --af-v2-fg-faint`).toContain('--af-v2-fg-faint');
      (signatures[p.tab] as Record<string, unknown>).cancel = cancel;
    }

    // The no-match block: icon + title + hint, centred in the panel; no keyboard hint at 0 rows.
    await search.fill('zzzz-no-match');
    const title = root.getByText(p.title, { exact: true });
    await expect(title).toBeVisible();
    const block = root.locator('.af-empty').filter({ hasText: p.title }).filter({ visible: true });
    await expect(block.locator('svg').first(), `${p.tab}: icon`).toBeVisible();
    const centre = await block.evaluate(el => {
      const panel = (el.closest('.af-v2-panel') as HTMLElement).getBoundingClientRect();
      const r = el.getBoundingClientRect();
      const svg = (el.querySelector('svg') as SVGElement).getBoundingClientRect();
      const texts = Array.from(el.querySelectorAll<HTMLElement>('*')).filter(child => child.children.length === 0 && (child.textContent || '').trim());
      return {
        blockOffset: (r.left + r.right) / 2 - (panel.left + panel.right) / 2,
        iconOffset: (svg.left + svg.right) / 2 - (panel.left + panel.right) / 2,
        // Visual centre of each text line box (a range covers only the glyphs, not a full-width block).
        textOffsets: texts.map(t => {
          const range = document.createRange();
          range.selectNodeContents(t);
          const box = range.getBoundingClientRect();
          return Math.round(((box.left + box.right) / 2 - (panel.left + panel.right) / 2) * 10) / 10;
        }),
        texts: texts.length,
      };
    });
    expect(Math.abs(centre.blockOffset), `${p.tab}: block centred in the panel`).toBeLessThanOrEqual(2);
    expect(Math.abs(centre.iconOffset), `${p.tab}: icon centred in the panel`).toBeLessThanOrEqual(2);
    expect(centre.texts, `${p.tab}: title and hint`).toBeGreaterThanOrEqual(2);
    expect(centre.textOffsets.every(o => Math.abs(o) <= 2), `${p.tab}: title and hint centred (offsets ${centre.textOffsets.join(', ')})`).toBe(true);
    await expect(root.getByText(/Use ↑ ↓ and Enter to navigate/).filter({ visible: true }), `${p.tab}: no keyboard hint at 0 rows`).toHaveCount(0);
  }
  expect(signatures.quotas, 'Quotas search field matches Users').toEqual(signatures.users);
  expect(signatures.audit, 'Audit search field matches Users').toEqual(signatures.users);
});

// ---------------------------------------------------------------------------------------------------------------
// Round 6 (WO-r6): D32 (every Audit row says what it was about), D33 (the Audit grid uses the height it has),
// D34 (one stat-tile breakpoint).
// ---------------------------------------------------------------------------------------------------------------

/** The band under the events panel and the page's normal bottom gutter (padding/border/margin of the ancestors). */
function measureAuditBand(page: Page) {
  return page.evaluate(() => {
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const panel = grid.closest('.af-v2-panel') as HTMLElement;
    const scrolling = document.scrollingElement as HTMLElement;
    let gutter = parseFloat(getComputedStyle(panel).marginBottom) || 0;
    for (let el = panel.parentElement; el && el !== main.parentElement; el = el.parentElement) {
      const cs = getComputedStyle(el);
      gutter += (parseFloat(cs.paddingBottom) || 0) + (parseFloat(cs.borderBottomWidth) || 0);
      if (el !== main) gutter += parseFloat(cs.marginBottom) || 0;
    }
    const viewportBottom = Math.min(main.getBoundingClientRect().bottom, window.innerHeight);
    return {
      band: viewportBottom - panel.getBoundingClientRect().bottom,
      gutter,
      mainOverflow: main.scrollHeight - main.clientHeight,
      docOverflow: scrolling.scrollHeight - scrolling.clientHeight,
      gridHeight: grid.getBoundingClientRect().height,
      gridOverflow: grid.scrollHeight - grid.clientHeight,
    };
  });
}

/**
 * D36: where the Audit scroll port ends against the rows, and the horizontal rules at its bottom edge.
 * - `crossing`: the row the port's bottom edge cuts (none when the edge sits on a row boundary), how much of it is
 *   visible and where its text box ends (the bottom of its visible text line boxes), both from the row's top.
 * - `edgeRules`: every visible row rule in the port's bottom 12px, plus the footer's (or the grid's) bottom rule.
 */
function measureAuditEdge(page: Page) {
  return page.evaluate(() => {
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const footer = document.querySelector('.af-audit .af-v2-pager') as HTMLElement | null;
    const g = grid.getBoundingClientRect();
    const portBottom = g.top + grid.clientTop + grid.clientHeight;
    const headBottom = (grid.querySelector('thead') as HTMLElement | null)?.getBoundingClientRect().bottom ?? g.top;
    const rows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[];
    const textBottom = (row: HTMLElement) => {
      const top = row.getBoundingClientRect().top;
      let bottom = top;
      const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement;
        if (!parent || !(node.textContent || '').trim() || parent.closest('.sr-only')) continue;
        if (getComputedStyle(parent).visibility !== 'visible') continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const r of Array.from(range.getClientRects())) if (r.width > 0 && r.height > 0) bottom = Math.max(bottom, r.bottom);
      }
      return bottom - top;
    };
    const shown = (width: string, style: string, color: string) => parseFloat(width) > 0.1 && style !== 'none' && style !== 'hidden'
      && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(color);
    const crossingRow = rows.find(row => {
      const r = row.getBoundingClientRect();
      return r.top < portBottom - 0.5 && r.bottom > portBottom + 0.5;
    });
    const lines = new Map<string, number>();
    const windowTop = Math.max(headBottom, portBottom - 12);
    rows.forEach((row, index) => {
      for (const el of [row, ...(Array.from(row.children) as HTMLElement[])]) {
        const cs = getComputedStyle(el);
        const r = el.getBoundingClientRect();
        if (cs.display === 'none' || r.width < 1) continue;
        const top = r.top;
        const bottom = r.bottom - (parseFloat(cs.borderBottomWidth) || 0);
        if (shown(cs.borderTopWidth, cs.borderTopStyle, cs.borderTopColor) && top >= windowTop && top < portBottom - 0.01) {
          lines.set(`row ${index} top`, top);
        }
        if (shown(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor) && bottom >= windowTop && bottom < portBottom - 0.01) {
          lines.set(`row ${index} bottom`, bottom);
        }
      }
    });
    const edgeRules = Array.from(lines, ([what, y]) => `${what} @${(y - portBottom).toFixed(1)}`);
    const gcs = getComputedStyle(grid);
    if (shown(gcs.borderBottomWidth, gcs.borderBottomStyle, gcs.borderBottomColor)) edgeRules.push('grid border-bottom');
    if (footer) {
      // The footer's top rule: its border, or (WO-r8 B4.6) a pseudo-element line inset by the scrollbar gutter.
      const fcs = getComputedStyle(footer);
      let footerRules = shown(fcs.borderTopWidth, fcs.borderTopStyle, fcs.borderTopColor) ? 1 : 0;
      for (const pseudo of ['::before', '::after']) {
        const pcs = getComputedStyle(footer, pseudo);
        if (pcs.content !== 'none' && pcs.display !== 'none' && shown(pcs.borderTopWidth, pcs.borderTopStyle, pcs.borderTopColor)) footerRules += 1;
      }
      for (let i = 0; i < footerRules; i += 1) edgeRules.push('footer rule');
    }
    const cr = crossingRow?.getBoundingClientRect();
    // WO-r8 D40 / F6: every horizontal rule in the port from the header rule down (top of a border-top, top of a
    // border-bottom's pixel), so the visible row pitch can be checked: 44px from the header rule on, the first row too.
    const ruleYs = new Set<number>();
    // Row-group and row borders paint only in the collapsing border model; in the separate model only cells draw.
    const collapse = getComputedStyle(grid.querySelector('table') as HTMLElement).borderCollapse === 'collapse';
    const ruleCarriers = collapse
      ? 'thead, thead tr, thead th, tbody tr:not([data-grid-spacer="true"]), tbody tr:not([data-grid-spacer="true"]) > td'
      : 'thead th, tbody tr:not([data-grid-spacer="true"]) > td';
    for (const el of Array.from(grid.querySelectorAll(ruleCarriers)) as HTMLElement[]) {
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      if (cs.display === 'none' || r.width < 1) continue;
      if (shown(cs.borderTopWidth, cs.borderTopStyle, cs.borderTopColor)) ruleYs.add(Math.round(r.top * 2) / 2);
      if (shown(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor)) ruleYs.add(Math.round((r.bottom - (parseFloat(cs.borderBottomWidth) || 0)) * 2) / 2);
    }
    const portTop = g.top + grid.clientTop;
    // WO-r8 D40 / F6: the header rule may be a sticky pseudo-element line of the scroller (at its `top` offset).
    for (const pseudo of ['::before', '::after']) {
      const pcs = getComputedStyle(grid, pseudo);
      if (pcs.content === 'none' || pcs.display === 'none' || pcs.position !== 'sticky') continue;
      if (shown(pcs.borderTopWidth, pcs.borderTopStyle, pcs.borderTopColor)) ruleYs.add(Math.round((portTop + (parseFloat(pcs.top) || 0)) * 2) / 2);
    }
    const headRule = Math.max(...Array.from(grid.querySelectorAll('thead th')).map(th => {
      const cs = getComputedStyle(th);
      const r = th.getBoundingClientRect();
      return cs.display !== 'none' && shown(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor) ? r.bottom - (parseFloat(cs.borderBottomWidth) || 0) : -Infinity;
    }));
    const cursorRow = grid.querySelector('tbody tr[aria-selected="true"]') as HTMLElement | null;
    const cur = cursorRow?.getBoundingClientRect();
    return {
      portTop,
      portBottom,
      headBottom,
      rowArea: portBottom - headBottom,
      rowHeights: rows.map(row => row.getBoundingClientRect().height),
      rules: Array.from(ruleYs).filter(y => y >= (Number.isFinite(headRule) ? Math.min(headRule, headBottom) : headBottom) - 1.5 && y < portBottom - 0.5).sort((a, b) => a - b).map(y => y - portTop),
      // WO-r9 D44: the header's real height, and any rule above its bottom (it would sit under the opaque sticky header).
      headHeight: headBottom - portTop,
      hiddenHeadRules: Array.from(ruleYs).filter(y => y < Math.min(Number.isFinite(headRule) ? headRule : headBottom, headBottom) - 1.5 && y >= portTop).map(y => y - portTop),
      cursor: cursorRow && cur ? { top: cur.top, bottom: cur.bottom } : null,
      scrollTop: grid.scrollTop,
      maxScrollTop: grid.scrollHeight - grid.clientHeight,
      crossing: crossingRow && cr ? { visible: portBottom - cr.top, textBottom: textBottom(crossingRow), height: cr.height } : null,
      edgeRules,
      gapToFooter: footer ? footer.getBoundingClientRect().top - g.bottom : 0,
    };
  });
}

const D36_SIZES = [
  { width: 1920, height: 1080, expanded: true },
  { width: 1440, height: 900, expanded: true },
  { width: 1366, height: 768, expanded: true },
  { width: 1280, height: 800, expanded: true },
  { width: 1180, height: 820, expanded: false },
  { width: 1024, height: 768, expanded: false },
  { width: 768, height: 1024, expanded: false },
];

// WO-r9 D44: the same D40 sweep also runs in touch mode (45px header; the default on phones).
for (const { theme, touch } of [{ theme: 'dark', touch: false }, { theme: 'light', touch: false }, { theme: 'dark', touch: true }] as const) {
  test(`D40: the Audit list ends on a row boundary with no rule at the edge (WO-r11 D54) at the seven B4.1 sizes, rows are 44px from the header rule on, the band stays under gutter + 44, and the grid re-measures for a banner and the filters panel (${theme}${touch ? ', touch mode' : ''})`, async ({ page }) => {
    test.setTimeout(touch ? 240_000 : 180_000);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    if (touch) await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
    await installConnectedMocks(page);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    await routeAudit(page, auditEntries(120));
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=audit');
    await expect(page.getByText('Connection lost', { exact: false }), 'no reconnect banner (as captured)').toHaveCount(0);
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
    const moreFilters = page.getByRole('button', { name: /^More filters/ });
    const scroller = page.locator('.af-audit .af-grid').first();
    await expect(page.locator('html'), `${theme} theme applied`).toHaveAttribute('data-theme', theme);
    if (touch) await expect(page.locator('html'), 'touch mode applied').toHaveAttribute('data-touch-mode', 'true');

    // WO-r7 D36 replaced r6 D33's "band <= gutter + 1" (a changed outcome): the cap only ever shrinks from the
    // measured room, by less than one row, so the band is the gutter plus less than one row and never below it.
    // WO-r8 D40 keeps that band and fixes the row at 44px (r7 read the first row's height, which F6 found at 45).
    const expectFilled = async (at: string) => {
      const rowHeight = 44;
      await expect.poll(async () => {
        const b = await measureAuditBand(page);
        return b.mainOverflow <= 1 && b.band - b.gutter >= -1 && b.band - b.gutter < rowHeight;
      }, { message: `band under the panel settles between the gutter and gutter + one row at ${at}` }).toBe(true);
      const b = await measureAuditBand(page);
      expect(b.band, `band under the panel (${b.band.toFixed(1)}px) >= the normal gutter (${b.gutter}px): the cap never grows past the room, at ${at}`).toBeGreaterThanOrEqual(b.gutter - 1);
      expect(b.band - b.gutter, `band under the panel (${b.band.toFixed(1)}px) < gutter (${b.gutter}px) + one row (${rowHeight}px) at ${at}`).toBeLessThan(rowHeight);
      expect(b.mainOverflow, `no page scroll at ${at}`).toBeLessThanOrEqual(1);
      expect(b.docOverflow, `no document scroll at ${at}`).toBeLessThanOrEqual(1);
      expect(b.gridOverflow, `the grid scrolls at ${at}`).toBeGreaterThan(0);
      return b;
    };

    // The clean bottom edge: the cut row is either not there (edge on a boundary) or visible past its text box, and
    // the footer rule is the only line at the edge.
    const expectCleanEdge = async (at: string) => {
      // Let scroll-driven virtual rows render before reading the edge.
      let previous = '';
      await expect.poll(async () => {
        const now = JSON.stringify(await measureAuditEdge(page));
        const settled = now === previous;
        previous = now;
        return settled;
      }, { message: `the Audit list settles at ${at}`, intervals: [100, 150, 250] }).toBe(true);
      const e = await measureAuditEdge(page);
      // WO-r8 D40 (changed outcome; r7 D36 also allowed a cut row visible past its text box): at rest the port ends
      // on a row boundary, so the last visible row's visible part is exactly 0 (no row crosses the edge).
      expect(
        e.crossing,
        `the port ends on a row boundary: no row crosses the bottom edge (${e.crossing ? `${e.crossing.visible.toFixed(1)}px of ${e.crossing.height}px visible, text box ${e.crossing.textBottom.toFixed(1)}px` : 'none'}) at ${at}`,
      ).toBeNull();
      // WO-r11 D54 (changed outcome; r7–r10: the footer rule was the only line at the edge): no line at the bottom edge
      // at all, neither a row rule nor a rule above the pager.
      expect(e.edgeRules, `D54: no line at the bottom edge (${e.edgeRules.join(', ')}) at ${at}`).toEqual([]);
      expect(e.gapToFooter, `the footer sits directly under the grid at ${at}`).toBeLessThanOrEqual(1);
      return e;
    };

    for (const step of D36_SIZES) {
      const at = `${theme}${touch ? ' touch' : ''} ${step.width}x${step.height}`;
      await page.setViewportSize({ width: step.width, height: step.height });
      if (step.width >= 1024) await setSidebar(page, step.expanded);
      await expect(moreFilters).toHaveAttribute('aria-expanded', 'false');
      await expect(page.getByText('Connection lost', { exact: false }), `no reconnect banner at ${at}`).toHaveCount(0);
      await scroller.evaluate(el => { el.scrollTop = 0; });
      const b = await expectFilled(at);
      const rest = await expectCleanEdge(`${at}, scrollTop 0`);
      expect(rest.scrollTop, `at rest the list is at its top at ${at}`).toBe(0);
      // D40 / F6: every body row is 44px, the first one included, and the visible rules (the header rule and the
      // row dividers) are 44px apart from the header rule on; the row area holds a whole number of rows.
      rest.rowHeights.forEach((h, i) => expect(Math.abs(h - 44), `body row ${i + 1} is ${h}px, not 44px, at ${at}`).toBeLessThanOrEqual(0.5));
      expect(rest.rules.length, `the header rule and row dividers are found at ${at} (${rest.rules.join(', ')})`).toBeGreaterThanOrEqual(3);
      rest.rules.slice(1).forEach((y, i) => expect(Math.abs(y - rest.rules[i] - 44), `rule ${i + 1}→${i + 2} pitch ${(y - rest.rules[i]).toFixed(1)}px (rules ${rest.rules.join(', ')}) is 44px at ${at}`).toBeLessThanOrEqual(0.5));
      expect(Math.abs(rest.rowArea / 44 - Math.round(rest.rowArea / 44)) * 44, `the row area (${rest.rowArea.toFixed(1)}px) holds a whole number of 44px rows at ${at}`).toBeLessThanOrEqual(0.5);
      // WO-r9 D44: the first rule of the pitch is the header rule, at the header's real bottom (36px pointer, 45px
      // touch), and no header rule is left hidden under the sticky header (r8 drew it at a fixed 36px).
      expect(Math.abs(rest.rules[0] - rest.headHeight), `D44: the first rule (${rest.rules[0]?.toFixed(1)}px; rules ${rest.rules.join(', ')}) is the header rule at the header's bottom (${rest.headHeight.toFixed(1)}px) at ${at}`).toBeLessThanOrEqual(1);
      expect(rest.hiddenHeadRules, `D44: no rule hidden under the ${rest.headHeight.toFixed(1)}px header at ${at}`).toEqual([]);

      // Keyboard cursor scrolls (rest): the cursor walks past the bottom edge, the list scrolls to keep it in view.
      await grid.focus();
      for (let i = 0; i < 30; i += 1) await page.keyboard.press('ArrowDown');
      await expect(grid.locator('tbody tr[aria-selected="true"]')).toHaveCount(1);
      const cursor = await expectCleanEdge(`${at}, after the keyboard cursor scrolled`);
      expect(cursor.scrollTop, `the keyboard cursor scrolled the list at ${at}`).toBeGreaterThan(0);
      // D41: moving down, the cursor row's bottom lands on the port's bottom edge.
      expect(cursor.cursor, `a cursor row at ${at}`).not.toBeNull();
      expect(Math.abs(cursor.cursor!.bottom - cursor.portBottom), `D41: the cursor row's bottom (${cursor.cursor!.bottom.toFixed(1)}) is on the port's bottom edge (${cursor.portBottom.toFixed(1)}) at ${at}`).toBeLessThanOrEqual(0.5);

      // Scrolled to the bottom (rest).
      await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
      const bottom = await expectCleanEdge(`${at}, scrolled to the bottom`);
      expect(Math.abs(bottom.scrollTop - bottom.maxScrollTop), `scrolled to the bottom at ${at}`).toBeLessThanOrEqual(1);
      await scroller.evaluate(el => { el.scrollTop = 0; });
      await page.locator('.af-audit input[type="search"]').first().focus();
      test.info().annotations.push({
        type: 'D40 edge',
        description: `${at}: band ${b.band.toFixed(1)} gutter ${b.gutter} grid ${b.gridHeight} rowArea ${rest.rowArea.toFixed(1)}; rest ${rest.crossing ? `${rest.crossing.visible.toFixed(1)}/${rest.crossing.textBottom.toFixed(1)}` : 'boundary'}; cursor ${cursor.crossing ? cursor.crossing.visible.toFixed(1) : 'boundary'}; bottom ${bottom.crossing ? bottom.crossing.visible.toFixed(1) : 'boundary'}; rules ${rest.edgeRules.join('+') || 'none'}`,
      });

      // Filters open then closed: the grid re-measures back to the full height (no page scroll with them closed).
      await moreFilters.click();
      await expect(page.locator('#af-audit-more-filters')).toBeVisible();
      const open = await measureAuditBand(page);
      if (open.mainOverflow > 1) {
        // D25's 5-row minimum is the header plus five 44px rows: 36 + 220 with a pointer, 45 + 220 in touch mode (WO-r9
        // D44: the header's real height; round 8 hard-coded the 36px header).
        const headHeight = await page.locator('.af-audit .af-grid thead').evaluate(el => el.getBoundingClientRect().height);
        expect(open.gridHeight, `with filters open at ${at} the page scrolls only at the 5-row minimum (${headHeight.toFixed(1)}px header + 5 × 44)`).toBeLessThanOrEqual(headHeight + 5 * 44 + 0.5);
      } else {
        expect(open.band - open.gutter, `filters open at ${at}: band < gutter + one row`).toBeLessThan(44);
        expect(open.band, `filters open at ${at}: band >= gutter`).toBeGreaterThanOrEqual(open.gutter - 1);
      }
      await moreFilters.click();
      await expect(page.locator('#af-audit-more-filters')).toHaveCount(0);
      await expectFilled(`${at} after closing the filters`);
      await expectCleanEdge(`${at} after closing the filters`);
    }

    // A shell banner above the page (injected into the GlobalBanners wrapper before #dashboard-content).
    for (const step of [{ width: 1920, height: 1080, expanded: true }, { width: 1440, height: 900, expanded: true }]) {
      const at = `${theme} ${step.width}x${step.height}`;
      await page.setViewportSize({ width: step.width, height: step.height });
      await setSidebar(page, step.expanded);
      const before = await expectFilled(`${at} before the banner`);
      await page.evaluate(() => {
        const host = document.querySelector('#dashboard-content')?.previousElementSibling as HTMLElement;
        const banner = document.createElement('div');
        banner.setAttribute('role', 'alert');
        banner.id = 'b5-test-banner';
        banner.className = 'af-notice af-notice-warn mx-4 my-3';
        banner.textContent = 'Maintenance window starts in 10 minutes.';
        host.appendChild(banner);
      });
      const bannerHeight = await page.locator('#b5-test-banner').evaluate(el => el.getBoundingClientRect().height);
      expect(bannerHeight, 'the injected banner takes height').toBeGreaterThan(20);
      const withBanner = await expectFilled(`${at} with a banner`);
      await expectCleanEdge(`${at} with a banner`);
      expect(withBanner.gridHeight, `the grid shrank for the banner at ${at}`).toBeLessThan(before.gridHeight);
      await page.evaluate(() => document.getElementById('b5-test-banner')?.remove());
      const after = await expectFilled(`${at} after the banner goes away`);
      expect(Math.abs(after.gridHeight - before.gridHeight), `the grid grows back after the banner at ${at}`).toBeLessThanOrEqual(1);
    }
  });
}

test('D33: with few rows the Audit grid still shrinks to its content (D25)', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(3));
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  for (const step of DESKTOP) {
    const at = `${step.width}x${step.height}`;
    await page.setViewportSize({ width: step.width, height: step.height });
    await setSidebar(page, step.expanded);
    const f = await measureGridFoot(page);
    expect(Math.abs(f.gridHeight - (36 + 3 * 44)), `3-row grid is as tall as its rows (${f.gridHeight}px) at ${at}`).toBeLessThanOrEqual(1);
    expect(f.bandUnderRows, `no empty band inside the grid at ${at}`).toBeLessThanOrEqual(1);
  }
});

for (const locale of ['en', 'de'] as const) {
  test(`D32: below 944px every Audit row shows its target/detail text and stays 44px (${locale})`, async ({ page }) => {
    await installConnectedMocks(page);
    await page.addInitScript((lang) => window.localStorage.setItem('aetherflow-language', lang), locale);
    const entries = auditEntries(12);
    await routeAudit(page, entries);
    for (const step of [
      { width: 768, height: 1024, touch: false },
      { width: 820, height: 1180, touch: false },
      { width: 390, height: 844, touch: true },
    ]) {
      const at = `${locale} ${step.width}x${step.height}`;
      await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
      await page.setViewportSize({ width: step.width, height: step.height });
      await page.goto('/?tab=audit');
      const grid = page.getByRole('grid').first();
      await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(entries.length);
      const rows = await grid.locator('tbody tr:not([data-grid-spacer="true"])').evaluateAll((trs, data) => {
        const scroller = document.querySelector('.af-audit .af-grid') as HTMLElement;
        const view = scroller.getBoundingClientRect();
        const visible = (el: Element) => {
          if (el.closest('.sr-only')) return null;
          const cs = getComputedStyle(el);
          if (cs.visibility !== 'visible' || el.getClientRects().length === 0) return null;
          const r = el.getBoundingClientRect();
          const width = Math.min(r.right, view.right) - Math.max(r.left, view.left);
          return width > 1 ? { width, top: r.top, bottom: r.bottom } : null;
        };
        return trs.map((tr, index) => {
          const entry = data[index];
          const detailHead = entry.detail.slice(0, 24);
          // Deepest elements whose text carries the detail or the target.
          // WO-r7 D37 splits the line into part spans; the line (`.af-grid-sub`) stays the carrier, as in r6.
          const carriers = (needle: string) => Array.from(tr.querySelectorAll('*'))
            .filter(el => (el.textContent || '').includes(needle)
              && !Array.from(el.children).some(child => (child.textContent || '').includes(needle)))
            .map(el => el.closest('.af-grid-sub') ?? el)
            .map(visible)
            .filter(Boolean) as Array<{ width: number; top: number; bottom: number }>;
          const r = tr.getBoundingClientRect();
          const detail = carriers(detailHead).sort((a, b) => b.width - a.width)[0] ?? null;
          const target = carriers(entry.target_id).sort((a, b) => b.width - a.width)[0] ?? null;
          return {
            text: (tr as HTMLElement).innerText.replace(/\s+/g, ' ').trim().slice(0, 80),
            height: r.height,
            detailWidth: detail?.width ?? 0,
            detailInside: detail ? detail.top >= r.top - 0.5 && detail.bottom <= r.bottom + 0.5 : false,
            targetWidth: target?.width ?? 0,
          };
        });
      }, entries.map(e => ({ detail: e.detail, target_id: e.target_id })));
      // Only rows rendered inside the virtual window count; with 12 rows all are rendered.
      for (const row of rows) {
        expect(row.height, `row is at most 44px at ${at} ("${row.text}")`).toBeLessThanOrEqual(44.5);
        expect(row.detailWidth, `row shows its detail text (>= 48px visible) at ${at} ("${row.text}")`).toBeGreaterThanOrEqual(48);
        expect(row.detailInside, `the detail text sits inside its 44px row at ${at}`).toBe(true);
      }
      const shown = rows.filter(r => r.targetWidth > 0).length;
      test.info().annotations.push({ type: 'D32 rows', description: `${at}: detail ${Math.min(...rows.map(r => r.detailWidth)).toFixed(0)}–${Math.max(...rows.map(r => r.detailWidth)).toFixed(0)}px; target shown on ${shown}/${rows.length} rows` });
    }
  });
}

test('D34: four stat tiles in one row at 1024 on Users, Quotas and Audit; 2x2 only below that', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'false'));
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false, created_at: '2026-11-01T10:00:00Z' },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: true, created_at: '2026-11-20T10:00:00Z' },
        { id: 3, username: 'maya', email: 'maya@example.com', role: 'user', totp_enabled: true, is_oauth: false, created_at: '2026-12-01T10:00:00Z' },
      ],
    },
  }));
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        { user_id: 2, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
        { user_id: 3, username: 'maya', quota_bytes: 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'exceeded', source: 'runner' },
      ],
    },
  }));
  await routeAudit(page, auditEntries(20));
  const tiles = (root: string) => page.locator(`.${root} .af-v2-stats > .af-v2-stat`).evaluateAll(els => els
    .filter(el => el.getClientRects().length > 0)
    .map(el => { const r = el.getBoundingClientRect(); return { top: Math.round(r.top), left: Math.round(r.left), width: r.width }; }));
  for (const tab of [
    { tab: 'users', root: 'af-users' },
    { tab: 'quotas', root: 'af-quotas' },
    { tab: 'audit', root: 'af-audit' },
  ]) {
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.goto(`/?tab=${tab.tab}`);
    await expect(page.locator(`.${tab.root} .af-v2-stats > .af-v2-stat`).first()).toBeVisible();
    await expect(page.locator(`.${tab.root} .af-skeleton`).filter({ visible: true })).toHaveCount(0);
    for (const width of [1024, 1100, 1200, 1280]) {
      await page.setViewportSize({ width, height: 768 });
      const t = await tiles(tab.root);
      expect(t.length, `${tab.tab}: four tiles at ${width}`).toBe(4);
      expect(new Set(t.map(x => x.top)).size, `${tab.tab}: four tiles in one row at ${width} (tops ${t.map(x => x.top).join(', ')})`).toBe(1);
    }
    for (const width of [1023, 900, 768]) {
      await page.setViewportSize({ width, height: 1024 });
      const t = await tiles(tab.root);
      expect(t.length, `${tab.tab}: four tiles at ${width}`).toBe(4);
      const tops = [...new Set(t.map(x => x.top))];
      expect(tops.length, `${tab.tab}: 2x2 below 1024 (${width}px; tops ${t.map(x => x.top).join(', ')})`).toBe(2);
      expect(t.filter(x => x.top === tops[0]).length, `${tab.tab}: two tiles per row at ${width}`).toBe(2);
    }
  }
});

// ---------------------------------------------------------------------------------------------------------------
// Round 7 (WO-r7): D37 (the D32 line repeats nothing already on screen) and D38 (phones don't truncate the event name).
// ---------------------------------------------------------------------------------------------------------------

/**
 * Per body row (DOM order): the D32 line under Action as it renders (text nodes with a box, so `display: none`
 * parts drop out; CSS ellipsis keeps the text), where it starts against the label text, and which columns show.
 */
function readAuditLines(page: Page) {
  return page.evaluate(() => {
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const heads = Array.from(grid.querySelectorAll('thead th')) as HTMLElement[];
    const column = (name: string) => heads.findIndex(th => (th.textContent || '').trim().startsWith(name));
    const columnShown = (index: number) => index >= 0 && getComputedStyle(heads[index]).display !== 'none' && heads[index].getBoundingClientRect().width > 1;
    const textBoxes = (root: Element, exclude?: Element | null) => {
      const out: Array<{ text: string; left: number; top: number; bottom: number }> = [];
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement;
        if (!parent || parent.closest('.sr-only') || !(node.textContent || '').trim() || exclude?.contains(node)) continue;
        if (getComputedStyle(parent).visibility !== 'visible') continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        const rects = Array.from(range.getClientRects()).filter(r => r.width > 0 && r.height > 0);
        if (rects.length === 0) continue;
        out.push({ text: node.textContent || '', left: Math.min(...rects.map(r => r.left)), top: rects[0].top, bottom: rects[0].bottom });
      }
      return out;
    };
    const action = column('Action');
    const rows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[];
    return {
      targetColumn: columnShown(column('Target')),
      detailColumn: columnShown(column('Detail')),
      actorColumn: columnShown(column('Actor')),
      rows: rows.map(row => {
        const cell = row.children[action] as HTMLElement;
        const sub = cell.querySelector('.af-grid-sub');
        const subBoxes = sub ? textBoxes(sub) : [];
        const subRect = sub?.getBoundingClientRect();
        const labelRoot = cell.querySelector('.af-grid-primary') ?? cell;
        const label = textBoxes(labelRoot, sub);
        return {
          line: subBoxes.map(b => b.text).join('').replace(/\s+/g, ' ').trim(),
          lineShown: Boolean(subRect && subRect.height > 0 && subBoxes.length > 0),
          lineLeft: subBoxes.length ? Math.min(...subBoxes.map(b => b.left)) : null,
          lineFontSize: sub ? parseFloat(getComputedStyle(sub).fontSize) : null,
          lineHeightPx: subRect ? Math.round(subRect.height * 10) / 10 : null,
          lineCount: (() => {
            const mids = subBoxes.map(b => (b.top + b.bottom) / 2).sort((a, b) => a - b);
            return mids.reduce((acc, m, idx) => (idx === 0 || m - mids[idx - 1] >= 3 ? acc + 1 : acc), 0);
          })(),
          labelLeft: label.length ? Math.min(...label.map(b => b.left)) : null,
          toned: Boolean(cell.querySelector('.af-v2-dot')),
          height: row.getBoundingClientRect().height,
        };
      }),
    };
  });
}

function d37Entries() {
  const entries = auditEntries(15);
  entries[12] = { ...entries[12], target_id: '', detail: 'Rotated the audit signing key for the cluster.' };
  entries[13] = { ...entries[13], detail: '' };
  entries[14] = { ...entries[14], target_id: '', detail: '' };
  return entries;
}

test('D37: the Audit line under Action shows only what is hidden: Target alone at 1024, "Target · Detail" below 784px; no dangling separator; toned rows align under the label', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  const entries = d37Entries();
  await routeAudit(page, entries);
  for (const step of [
    { width: 1024, height: 768, touch: false, expanded: false, detailHidden: false },
    { width: 768, height: 1024, touch: false, expanded: false, detailHidden: true },
    { width: 390, height: 844, touch: true, expanded: false, detailHidden: true },
  ]) {
    const at = `${step.width}x${step.height}`;
    await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
    await page.setViewportSize({ width: step.width, height: step.height });
    await page.goto('/?tab=audit');
    if (step.width >= 1024) await setSidebar(page, step.expanded);
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(entries.length);
    const read = await readAuditLines(page);
    expect(read.targetColumn, `Target column hidden at ${at} (the line carries it)`).toBe(false);
    expect(read.detailColumn, `Detail column ${step.detailHidden ? 'hidden' : 'shown'} at ${at}`).toBe(!step.detailHidden);
    read.rows.forEach((row, index) => {
      const entry = entries[index];
      const where = `${at} row ${index + 1} (target "${entry.target_id}", line "${row.line}")`;
      const parts = step.detailHidden ? [entry.target_id, entry.detail].filter(Boolean) : [entry.target_id].filter(Boolean);
      const want = parts.join(' · ');
      expect(row.line, `no dangling separator at ${where}`).not.toMatch(/^·|·$/);
      if (!want) {
        expect(row.lineShown, `nothing to say: no line at ${where}`).toBe(false);
        return;
      }
      expect(row.lineShown, `the line shows at ${where}`).toBe(true);
      expect(row.line, `the line reads "${want}" at ${where}`).toBe(want);
      expect(Math.abs((row.lineFontSize ?? 0) - 13), `Audit .af-grid-sub font-size is 13px (got ${row.lineFontSize}) at ${where}`).toBeLessThanOrEqual(0.1);
      expect(row.lineCount, `Audit .af-grid-sub stays on 1 line at ${where}`).toBe(1);
      expect(row.lineHeightPx, `Audit .af-grid-sub box height (${row.lineHeightPx}px) stays single-line at ${where}`).toBeLessThanOrEqual(19);
      if (!step.detailHidden && entry.detail) {
        expect(row.line, `the line repeats none of the Detail shown in its column at ${where}`).not.toContain(entry.detail.slice(0, 10));
      }
      if (row.toned) {
        expect(row.labelLeft, `toned row has a label at ${where}`).not.toBeNull();
        expect(Math.abs(row.lineLeft! - row.labelLeft!), `toned row: the line starts under the label text (${row.lineLeft} vs ${row.labelLeft}), not the dot, at ${where}`).toBeLessThanOrEqual(1);
      }
      expect(row.height, `rows stay 44px at ${where}`).toBeLessThanOrEqual(44.5);
    });
    test.info().annotations.push({ type: 'D37 lines', description: `${at}: ${read.rows.slice(0, 3).map(r => `"${r.line}"`).join(', ')}; toned ${read.rows.filter(r => r.toned).length}` });
  }
});

test('D38: at 390x844 the phone Audit shows full English action names, the actor under the timestamp, a full row on the first screen, and one toolbar row for More filters and the exports', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
  const entries = auditEntries(16);
  await routeAudit(page, entries);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(entries.length);
  await expect(page.locator('.af-audit .af-skeleton').filter({ visible: true })).toHaveCount(0);

  const read = await page.evaluate(() => {
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const heads = Array.from(grid.querySelectorAll('thead th')) as HTMLElement[];
    const column = (name: string) => heads.findIndex(th => (th.textContent || '').trim().startsWith(name));
    const columnShown = (index: number) => index >= 0 && getComputedStyle(heads[index]).display !== 'none' && heads[index].getBoundingClientRect().width > 1;
    const boxes = (root: Element, exclude?: Element | null) => {
      const out: Array<{ text: string; top: number; bottom: number; left: number; right: number }> = [];
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const parent = node.parentElement;
        if (!parent || parent.closest('.sr-only') || !(node.textContent || '').trim() || exclude?.contains(node)) continue;
        if (getComputedStyle(parent).visibility !== 'visible') continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        const r = range.getBoundingClientRect();
        if (r.width > 0 && r.height > 0) out.push({ text: (node.textContent || '').trim(), top: r.top, bottom: r.bottom, left: r.left, right: r.right });
      }
      return out;
    };
    const action = column('Action');
    const time = column('Timestamp');
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    const viewBottom = Math.min(main.getBoundingClientRect().bottom, window.innerHeight);
    const rows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[];
    const toolbar = document.querySelector('.af-audit .af-v2-toolbar') as HTMLElement;
    const button = (pattern: RegExp) => Array.from(toolbar.querySelectorAll<HTMLElement>('button'))
      .find(b => pattern.test((b.getAttribute('aria-label') || b.textContent || '').trim()));
    const tool = (el: HTMLElement | undefined) => {
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return { top: r.top, bottom: r.bottom, height: r.height, width: r.width, text: boxes(el).map(b => b.text).join(' ').trim() };
    };
    return {
      actorColumn: columnShown(column('Actor')),
      main: { scrollTop: main.scrollTop },
      fullRowsOnFirstScreen: rows.filter(row => {
        const r = row.getBoundingClientRect();
        return r.top >= 0 && r.bottom <= viewBottom + 0.5;
      }).length,
      rows: rows.map(row => {
        const actionCell = row.children[action] as HTMLElement;
        const sub = actionCell.querySelector('.af-grid-sub');
        const labelRoot = actionCell.querySelector('.af-grid-primary') ?? actionCell;
        const labelBoxes = [labelRoot as HTMLElement, ...Array.from(labelRoot.querySelectorAll<HTMLElement>('*'))]
          .filter(el => !el.closest('.sr-only') && !(sub && sub.contains(el)) && el.clientWidth > 0);
        const labelText = boxes(labelRoot, sub).map(b => b.text).join(' ').trim();
        const timeBoxes = boxes(row.children[time] as HTMLElement);
        const clock = timeBoxes.find(b => /\d{1,2}:\d{2}/.test(b.text)) ?? null;
        return {
          label: labelText,
          labelOverflow: labelBoxes.reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0),
          ellipsis: labelText.includes('…'),
          timeTexts: timeBoxes.map(b => b.text),
          clock,
          height: row.getBoundingClientRect().height,
          cellBottom: (row.children[time] as HTMLElement).getBoundingClientRect().bottom,
          timeBoxes,
        };
      }),
      more: tool(button(/^More filters/)),
      csv: tool(button(/^Export CSV$/)),
      json: tool(button(/^Export JSON$/)),
      toolbarOverflow: toolbar.scrollWidth - toolbar.clientWidth,
      pageOverflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    };
  });

  const names: Record<string, string> = {
    service_restarted: 'Service restarted',
    quota_hard_limit_reached: 'Quota hard limit reached',
    peer_grant_updated: 'Peer grant updated',
  };
  expect(read.actorColumn, 'the Actor column hides on phones (the actor moves under the timestamp)').toBe(false);
  read.rows.forEach((row, index) => {
    const entry = entries[index];
    const where = `row ${index + 1} ("${row.label}")`;
    expect(row.label, `full English action name at ${where}`).toBe(names[entry.action]);
    expect(row.ellipsis, `no ellipsis in the action name at ${where}`).toBe(false);
    expect(row.labelOverflow, `the action name is not truncated at ${where}`).toBeLessThanOrEqual(0);
    expect(row.clock, `the timestamp shows its clock time at ${where}`).not.toBeNull();
    const actor = row.timeBoxes.find(b => b.text === entry.username);
    expect(actor, `the actor "${entry.username}" shows in the timestamp cell at ${where} (${row.timeTexts.join(' | ')})`).toBeTruthy();
    expect(actor!.top, `the actor sits under the timestamp at ${where}`).toBeGreaterThanOrEqual(row.clock!.bottom - 1);
    expect(actor!.bottom, `the actor line stays inside its row at ${where}`).toBeLessThanOrEqual(row.cellBottom + 0.5);
    expect(Math.abs(row.height - 44), `rows stay 44px (${row.height}) at ${where}`).toBeLessThanOrEqual(0.5);
  });
  expect(read.main.scrollTop, 'first screen: the page is at its top').toBe(0);
  expect(read.fullRowsOnFirstScreen, 'at least one full event row on the first 390x844 screen').toBeGreaterThanOrEqual(1);

  const { more, csv, json } = read;
  expect(more && csv && json, 'More filters and both exports render').toBeTruthy();
  const sameRow = (a: NonNullable<typeof more>, b: NonNullable<typeof more>) => a.top < b.bottom - 1 && b.top < a.bottom - 1;
  expect(sameRow(more!, csv!) && sameRow(more!, json!) && sameRow(csv!, json!), `More filters, CSV and JSON share one toolbar row (tops ${more!.top}, ${csv!.top}, ${json!.top})`).toBe(true);
  expect(csv!.text, 'the CSV export uses its short label on phones').toBe('CSV');
  expect(json!.text, 'the JSON export uses its short label on phones').toBe('JSON');
  for (const [name, box] of [['More filters', more], ['Export CSV', csv], ['Export JSON', json]] as const) {
    expect(box!.height, `${name} keeps a 44px touch target`).toBeGreaterThanOrEqual(44 - 0.5);
    expect(box!.width, `${name} keeps a 44px touch target (width)`).toBeGreaterThanOrEqual(44 - 0.5);
  }
  expect(read.toolbarOverflow, 'the toolbar has no horizontal overflow').toBeLessThanOrEqual(0);
  expect(read.pageOverflowX, 'no page-level horizontal scroll').toBeLessThanOrEqual(0);
  test.info().annotations.push({ type: 'D38', description: `full rows on the first screen ${read.fullRowsOnFirstScreen}; toolbar ${more!.text} | ${csv!.text} | ${json!.text}` });
});

// ---------------------------------------------------------------------------------------------------------------
// Round 8 (WO-r8): D40 (the desktop Audit list ends on a row boundary, whatever the rows hold), D41 (cursor keys keep
// the cursor row fully visible both ways), D42 (no scroll anchoring runaway), D43 (the actor is announced once),
// B4.5 (the Target part under Action uses the Target column's face), B4.6 (row dividers end with the footer rule).
// ---------------------------------------------------------------------------------------------------------------

/**
 * Opus's r7 repro data: the newest three events have no Target (real backend events such as
 * `2fa_recovery_regenerate` write `target_id = ''`), so in the 784–943px tier they are one-line rows; every later
 * row has a Target and a Detail (two-line rows).
 */
function mixedAuditEntries(count: number) {
  return auditEntries(count).map((entry, index) => (index < 3 ? { ...entry, target_type: 'user', target_id: '' } : entry));
}

/** Waits until two consecutive edge reads agree (virtual rows rendered, cap applied). */
async function settledEdge(page: Page, at: string) {
  let previous = '';
  await expect.poll(async () => {
    const now = JSON.stringify(await measureAuditEdge(page));
    const settled = now === previous;
    previous = now;
    return settled;
  }, { message: `the Audit list settles at ${at}`, intervals: [100, 150, 250] }).toBe(true);
  return measureAuditEdge(page);
}

for (const expanded of [false, true]) {
  test(`D40: on a mixed page (newest three rows without a Target) the Audit list ends on a row boundary at every height from 700 to 800 at 1024 wide, and a refresh that changes the rows keeps the cap (sidebar ${expanded ? 'expanded' : 'collapsed'})`, async ({ page }) => {
    test.setTimeout(300_000);
    await installConnectedMocks(page);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    let entries = mixedAuditEntries(120);
    await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({ json: { total: entries.length, entries } }));
    await page.setViewportSize({ width: 1024, height: 768 });
    await page.goto('/?tab=audit');
    await setSidebar(page, expanded);
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-5' }).first()).toBeVisible();
    const lines = await readAuditLines(page);
    // Collapsed, the grid is in the 784–943px tier (Detail column shown, the line is the Target alone): the newest
    // three rows are one-line rows and later rows two-line rows. Expanded, the grid is under 784px and the line is
    // "Target · Detail", so every row has one (the sweep still runs there, as WO-r8 B4.1 asks).
    if (lines.detailColumn) {
      expect(lines.rows.slice(0, 3).every(r => !r.lineShown), 'the newest three rows are one-line rows (no Target)').toBe(true);
    }
    expect(lines.rows.slice(3, 8).every(r => r.lineShown), 'later rows carry the Target line').toBe(true);
    test.info().annotations.push({ type: 'D40 mixed', description: `sidebar ${expanded ? 'expanded' : 'collapsed'}: Detail column ${lines.detailColumn ? 'shown (mixed one/two-line rows)' : 'hidden (every row two-line)'}` });

    const cuts: string[] = [];
    const bands: string[] = [];
    for (let h = 700; h <= 800; h += 1) {
      await page.setViewportSize({ width: 1024, height: h });
      const e = await settledEdge(page, `1024x${h}`);
      const b = await measureAuditBand(page);
      if (e.crossing) cuts.push(`${h}: ${e.crossing.visible.toFixed(1)}/${e.crossing.textBottom.toFixed(1)}`);
      if (b.mainOverflow > 1 || b.gridHeight <= 256 + 0.5) {
        // D25: the page scrolls only when the grid is at its 5-row minimum (36 + 5 × 44); never a double scroll.
        // At that floor the panel may reach into the gutter (the page then takes the overflow).
        if (b.gridHeight > 256 + 0.5) bands.push(`${h}: page scrolls ${b.mainOverflow}px with a ${b.gridHeight}px grid (above the 5-row minimum)`);
      } else if (!(b.band - b.gutter < 44 && b.band >= b.gutter - 1)) {
        bands.push(`${h}: band ${b.band.toFixed(1)} outside [gutter ${b.gutter} − 1, gutter + 44) (grid ${b.gridHeight}px, page overflow ${b.mainOverflow}px)`);
      }
    }
    expect.soft(bands, 'no page scroll above the 5-row minimum, and gutter − 1 <= band < gutter + 44, at every height').toEqual([]);
    expect(cuts, `heights where a row crosses the bottom edge (visible/text bottom)`).toEqual([]);

    // A refresh that changes which rows are rendered (now every row is two-line) must not move the cap: nothing
    // depends on the rows' content.
    await page.setViewportSize({ width: 1024, height: 797 });
    const before = await settledEdge(page, '1024x797 before the refresh');
    expect(before.crossing, 'boundary before the refresh').toBeNull();
    entries = auditEntries(120).map(entry => ({ ...entry, id: entry.id + 1000, target_id: `${entry.target_id}-b` }));
    await page.getByRole('button', { name: 'Refresh log' }).click();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1-b' }).first()).toBeVisible();
    const after = await settledEdge(page, '1024x797 after the refresh');
    expect(after.crossing, 'boundary after the refresh changed the rows').toBeNull();
    expect(Math.abs(after.rowArea - before.rowArea), `the cap did not move with the rows (${before.rowArea} → ${after.rowArea})`).toBeLessThanOrEqual(0.5);
    // And back to the mixed page, filtered by the grid search so the one-line rows lead again.
    entries = mixedAuditEntries(120);
    await page.getByRole('button', { name: 'Refresh log' }).click();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-5' }).first()).toBeVisible();
    const back = await settledEdge(page, '1024x797 back on the mixed page');
    expect(back.crossing, 'boundary back on the mixed page').toBeNull();
  });
}

/** The cursor row against the sticky header and the port's bottom edge. */
async function cursorPlacement(page: Page) {
  const e = await measureAuditEdge(page);
  return {
    scrollTop: e.scrollTop,
    top: e.cursor ? e.cursor.top - e.headBottom : NaN,
    bottom: e.cursor ? e.portBottom - e.cursor.bottom : NaN,
    crossing: e.crossing,
  };
}

// WO-r9 D44: D41's cursor row also lands right under the 45px touch-mode header.
for (const size of [{ width: 1440, height: 900, expanded: true, touch: false }, { width: 1024, height: 768, expanded: false, touch: false }, { width: 1440, height: 900, expanded: true, touch: true }]) {
  test(`D41: at ${size.width}x${size.height}${size.touch ? ' in touch mode' : ''} End then ArrowUp x30 keeps the cursor row fully visible under the header and on row boundaries, and arrows from a row button after the drawer scroll back to 0`, async ({ page }) => {
    test.setTimeout(180_000);
    await installConnectedMocks(page);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    if (size.touch) await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
    await routeAudit(page, auditEntries(60));
    await page.setViewportSize({ width: size.width, height: size.height });
    await page.goto('/?tab=audit');
    await setSidebar(page, size.expanded);
    if (size.touch) {
      await expect(page.locator('html'), 'touch mode applied').toHaveAttribute('data-touch-mode', 'true');
      const head = await page.locator('.af-audit .af-grid thead').evaluate(el => el.getBoundingClientRect().height);
      expect(head, 'the touch-mode Audit header is taller than the 36px pointer header').toBeGreaterThan(40);
    }
    const grid = page.getByRole('grid').first();
    const scroller = page.locator('.af-audit .af-grid').first();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
    await settledEdge(page, 'load');

    await grid.focus();
    await page.keyboard.press('End');
    await expect.poll(async () => (await scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)), { message: 'End scrolls to the bottom' }).toBeLessThanOrEqual(1);
    const bad: string[] = [];
    let previous = await cursorPlacement(page);
    for (let n = 1; n <= 30; n += 1) {
      await page.keyboard.press('ArrowUp');
      await settledEdge(page, `ArrowUp ${n}`);
      const p = await cursorPlacement(page);
      if (Number.isNaN(p.top)) bad.push(`#${n}: the cursor row is off screen (not rendered; scrollTop ${p.scrollTop})`);
      else if (!(p.top >= -0.5 && p.bottom >= -0.5)) bad.push(`#${n}: cursor top ${p.top.toFixed(1)} under the header / bottom ${p.bottom.toFixed(1)} past the edge (scrollTop ${p.scrollTop})`);
      // Moving up: when the list scrolls, the cursor row's top lands right under the sticky header, and the bottom
      // edge stays on a row boundary.
      if (p.scrollTop !== previous.scrollTop && Math.abs(p.top) > 0.5) bad.push(`#${n}: scrolled but the cursor top is ${p.top.toFixed(1)}px from the header`);
      if (p.scrollTop > previous.scrollTop + 0.5) bad.push(`#${n}: ArrowUp moved the list down (${previous.scrollTop} → ${p.scrollTop})`);
      if (p.crossing) bad.push(`#${n}: a row crosses the bottom edge (${p.crossing.visible.toFixed(1)}px visible)`);
      previous = p;
    }
    expect.soft(bad, 'End then ArrowUp x30: the cursor row is fully visible every time, never under the header').toEqual([]);
    await page.keyboard.press('Home');
    await expect.poll(() => scroller.evaluate(el => el.scrollTop), { message: 'Home scrolls to the top' }).toBe(0);

    // Sonnet's r7 repro: a row button keeps focus after the drawer closes; its arrows scroll natively (the grid does
    // not handle them) and Audit code must not move the list.
    const rowButton = grid.locator('tbody tr:not([data-grid-spacer="true"])').nth(3).getByRole('button').first();
    await rowButton.click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(rowButton).toBeFocused();
    const seen: number[] = [];
    const press = async (key: string, n: number) => {
      for (let i = 0; i < n; i += 1) {
        await page.keyboard.press(key);
        let last = -1;
        await expect.poll(async () => {
          const now = await scroller.evaluate(el => el.scrollTop);
          const same = now === last;
          last = now;
          return same;
        }, { intervals: [120, 120, 200] }).toBe(true);
        seen.push(last);
      }
    };
    await press('ArrowDown', 4);
    const down = seen.slice();
    expect(down[3], `ArrowDown x4 from the row button scrolls the list (${down.join(' ')})`).toBeGreaterThan(0);
    await press('ArrowUp', 6);
    const up = seen.slice(4);
    up.forEach((top, i) => expect(top, `ArrowUp ${i + 1} never moves the list down (${down.join(' ')} | ${up.join(' ')})`).toBeLessThanOrEqual(i === 0 ? down[3] : up[i - 1]));
    expect(up[up.length - 1], `ArrowDown x4 then ArrowUp x6 from the row button returns to scrollTop 0 (${down.join(' ')} | ${up.join(' ')})`).toBe(0);
  });
}

test('D42: a real mouse wheel scrolls the 200-event Audit list evenly, down and back up (no scroll-anchoring runaway)', async ({ page }) => {
  test.setTimeout(240_000);
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(200));
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  const scroller = page.locator('.af-audit .af-grid').first();
  await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  await settledEdge(page, 'load');
  const box = (await scroller.boundingBox())!;
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  const max = await scroller.evaluate(el => el.scrollHeight - el.clientHeight);
  expect(max, '200 events overflow the grid').toBeGreaterThan(2000);
  // Reads scrollTop until two reads 150ms apart agree (a wheel tick's smooth scroll has ended); a list that never
  // comes to rest within 3s is recorded as such and fails the checks below.
  const unsettled: number[] = [];
  // WO-r9 [O4]: three equal reads 150ms apart (300ms at rest), so a smooth scroll that stalls for one frame under
  // load is not taken as the end of the tick; still recorded as unsettled after 6s.
  const settle = async () => {
    let last = await scroller.evaluate(el => el.scrollTop);
    let stable = 0;
    for (let i = 0; i < 40; i += 1) {
      await page.waitForTimeout(150);
      const now = await scroller.evaluate(el => el.scrollTop);
      stable = now === last ? stable + 1 : 0;
      last = now;
      if (stable >= 2) return now;
    }
    unsettled.push(last);
    return last;
  };
  // WO-r9 [O4]: under load a tick's scroll can start after `settle()` has already read equal values, which showed as
  // "0 then 200" with no runaway. After each wheel event the test now waits (up to 5s) until scrollTop leaves the
  // value it had before the tick, then settles; a tick that never moves (away from the end) still fails as "did not
  // move", and the per-tick checks below are unchanged (backwards, or 2 × delta or more in one tick, fails).
  const quiet: number[] = [];
  const run = async (delta: number, ticks: number) => {
    const trace: number[] = [await settle()];
    for (let i = 0; i < ticks; i += 1) {
      const before = trace[trace.length - 1];
      await page.mouse.wheel(0, delta);
      const moved = await scroller.evaluate((el, from) => new Promise<boolean>(resolve => {
        const started = performance.now();
        const check = () => {
          if (el.scrollTop !== from) resolve(true);
          else if (performance.now() - started > 5000) resolve(false);
          else requestAnimationFrame(check);
        };
        check();
      }), before);
      if (!moved) quiet.push(i + 1);
      trace.push(await settle());
    }
    return trace;
  };
  const check = (trace: number[], delta: number) => {
    const issues: string[] = [];
    for (let i = 1; i < trace.length; i += 1) {
      const moved = (trace[i] - trace[i - 1]) * Math.sign(delta);
      const atEnd = delta > 0 ? trace[i - 1] >= max - 1 : trace[i - 1] <= 0;
      if (moved < 0) issues.push(`tick ${i}: moved against the wheel (${trace[i - 1]} → ${trace[i]})`);
      else if (moved === 0 && !atEnd) issues.push(`tick ${i}: did not move (${trace[i - 1]})`);
      else if (moved >= 2 * Math.abs(delta)) issues.push(`tick ${i}: one ${Math.abs(delta)}px tick moved ${moved}px (${trace[i - 1]} → ${trace[i]})`);
    }
    return issues;
  };
  const down = await run(100, 40);
  expect.soft(unsettled, `the list comes to rest after each tick (down ${down.join(' ')})`).toEqual([]);
  expect.soft(check(down, 100), `wheel down: scrollTop rises monotonically, each 100px tick moves less than 200px (${down.join(' ')})`).toEqual([]);
  unsettled.length = 0;
  const up = await run(-100, 45);
  expect.soft(unsettled, `the list comes to rest after each tick (up ${up.join(' ')})`).toEqual([]);
  expect.soft(check(up, -100), `wheel up: scrollTop falls monotonically, each 100px tick moves less than 200px (${up.join(' ')})`).toEqual([]);
  expect(up[up.length - 1], `wheeling back up returns to the top (${up.slice(-5).join(' ')})`).toBe(0);
  test.info().annotations.push({ type: 'D42 wheel', description: `down ${down.join(' ')} | up ${up.join(' ')}; ticks that did not move within 5s: ${quiet.join(' ') || 'none'}` });
});

test('D43: each Audit row announces its actor once, above 520px (the Timestamp button has no actor description) and at 390', async ({ page }) => {
  await installConnectedMocks(page);
  await routeAudit(page, auditEntries(10));
  for (const step of [{ width: 1440, height: 900, touch: false }, { width: 1024, height: 768, touch: false }, { width: 390, height: 844, touch: true }]) {
    const at = `${step.width}x${step.height}`;
    await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
    await page.setViewportSize({ width: step.width, height: step.height });
    await page.goto('/?tab=audit');
    const grid = page.getByRole('grid').first();
    // Row 3 is remote-admin-ops (a name no other cell of that row contains).
    const row = grid.locator('tbody tr:not([data-grid-spacer="true"])').nth(2);
    await expect(row).toContainText('worker-3');
    const button = row.locator('td').first().getByRole('button').first();
    if (step.width > 520) {
      await expect(button, `the Timestamp button's description carries no actor at ${at}`).not.toHaveAccessibleDescription(/remote-admin-ops/);
      await expect(button, `nor its name at ${at}`).not.toHaveAccessibleName(/remote-admin-ops/);
    }
    // What a screen reader gets for the row: exposed text (not display:none / visibility:hidden / aria-hidden; an
    // aria-label replaces its element's text) plus each aria-describedby description (accname: hidden text counts).
    const heard = await row.evaluate(rowEl => {
      const parts: string[] = [];
      const hidden = (el: Element) => {
        for (let a: Element | null = el; a && a !== rowEl.parentElement; a = a.parentElement) {
          if (a.getAttribute('aria-hidden') === 'true') return true;
          const cs = getComputedStyle(a);
          if (cs.display === 'none' || cs.visibility === 'hidden') return true;
        }
        return false;
      };
      const walk = (el: Element) => {
        if (hidden(el)) return;
        const label = el.getAttribute('aria-label');
        const ids = (el.getAttribute('aria-describedby') || '').split(/\s+/).filter(Boolean);
        for (const id of ids) parts.push(`[desc] ${document.getElementById(id)?.textContent ?? ''}`);
        if (label) { parts.push(`[label] ${label}`); return; }
        for (const child of Array.from(el.childNodes)) {
          if (child.nodeType === Node.TEXT_NODE) { if ((child.textContent || '').trim()) parts.push(child.textContent!.trim()); }
          else if (child.nodeType === Node.ELEMENT_NODE) walk(child as Element);
        }
      };
      walk(rowEl);
      return parts;
    });
    const count = heard.join(' | ').split('remote-admin-ops').length - 1;
    expect(count, `the actor is announced exactly once in the row at ${at} (${heard.join(' | ')})`).toBe(1);
  }
});

test('B4.5 / B4.6: the Target part under Action uses the Target column face at 1024, 768 and 390, and row dividers end at the scroll port\'s right edge (where the footer rule ended before WO-r11 D54 removed it)', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(60));
  for (const step of [
    { width: 1920, height: 1080, touch: false, expanded: true },
    { width: 1440, height: 900, touch: false, expanded: true },
    { width: 1024, height: 768, touch: false, expanded: false },
    { width: 768, height: 1024, touch: false, expanded: false },
    { width: 390, height: 844, touch: true, expanded: false },
  ]) {
    const at = `${step.width}x${step.height}`;
    await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
    await page.setViewportSize({ width: step.width, height: step.height });
    await page.goto('/?tab=audit');
    if (step.width >= 1024) await setSidebar(page, step.expanded);
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
    const m = await page.evaluate(() => {
      const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
      const heads = Array.from(grid.querySelectorAll('thead th')) as HTMLElement[];
      const column = (name: string) => heads.findIndex(th => (th.textContent || '').trim().startsWith(name));
      const rows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[];
      const row = rows[2];
      const actionCell = row.children[column('Action')] as HTMLElement;
      const targetCell = row.children[column('Target')] as HTMLElement;
      const part = actionCell.querySelector('[data-part="first"]') as HTMLElement | null;
      const targetText = (targetCell.querySelector('.truncate, span') as HTMLElement | null) ?? targetCell;
      const shown = (width: string, style: string, color: string) => parseFloat(width) > 0.1 && style !== 'none' && style !== 'hidden'
        && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(color);
      const dividerRights: number[] = [];
      for (const r of rows.slice(1, 6)) {
        const cells = (Array.from(r.children) as HTMLElement[]).filter(td => {
          const cs = getComputedStyle(td);
          return cs.display !== 'none' && (shown(cs.borderTopWidth, cs.borderTopStyle, cs.borderTopColor) || shown(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor));
        });
        const own = getComputedStyle(r);
        const boxes = cells.map(td => td.getBoundingClientRect());
        if (shown(own.borderTopWidth, own.borderTopStyle, own.borderTopColor)) boxes.push(r.getBoundingClientRect());
        if (boxes.length) {
          dividerRights.push(Math.max(...boxes.map(b => b.right)));
        }
      }
      const footer = document.querySelector('.af-audit .af-v2-pager') as HTMLElement;
      const fcs = getComputedStyle(footer);
      const f = footer.getBoundingClientRect();
      // The footer's rule: its top border (full border box), or a pseudo-element line (WO-r8 B4.6: absolutely
      // positioned, inset from the padding box's right edge by its `right`).
      let footerRule = shown(fcs.borderTopWidth, fcs.borderTopStyle, fcs.borderTopColor);
      let footerRuleRight = f.right;
      for (const pseudo of ['::before', '::after']) {
        const pcs = getComputedStyle(footer, pseudo);
        if (pcs.content === 'none' || pcs.display === 'none' || !shown(pcs.borderTopWidth, pcs.borderTopStyle, pcs.borderTopColor)) continue;
        footerRule = true;
        footerRuleRight = pcs.position === 'absolute' ? f.right - (parseFloat(fcs.borderRightWidth) || 0) - (parseFloat(pcs.right) || 0) : f.right;
      }
      return {
        partShown: Boolean(part && part.getBoundingClientRect().width > 0),
        partText: part?.textContent ?? '',
        partFont: part ? getComputedStyle(part).fontFamily : '',
        targetFont: getComputedStyle(targetText).fontFamily,
        dividerRights,
        footerRule,
        footerRight: footerRuleRight,
        portRight: grid.getBoundingClientRect().left + grid.clientLeft + grid.clientWidth,
        gridScrolls: grid.scrollHeight > grid.clientHeight + 1,
        gutter: grid.offsetWidth - grid.clientWidth,
        lane: grid.offsetWidth - grid.clientWidth - grid.clientLeft * 2,
        padEnd: parseFloat(getComputedStyle(grid).paddingRight) || 0,
      };
    });
    if (step.width <= 1024) {
      expect.soft(m.partShown, `the Target part shows under Action at ${at}`).toBe(true);
      expect.soft(m.partText, `the part is the target at ${at}`).toContain('worker-3');
      expect.soft(m.partFont, `B4.5: the Target part under Action uses the Target column's face at ${at}`).toBe(m.targetFont);
    }
    if (step.width >= 1024) {
      // WO-r11 D54 (changed outcome): the footer draws no rule. WO-r11 B4.8 (changed outcome): with a scrollbar lane the
      // Audit scroller keeps a 2px end padding, so rows and their dividers end exactly 2px before the lane (overlay
      // scrollbars: 0px, they end at the scroll port's right edge, as in round 10).
      expect.soft(m.footerRule, `D54: the footer draws no rule at ${at}`).toBe(false);
      expect.soft(m.dividerRights.length, `row dividers found at ${at}`).toBeGreaterThan(0);
      const inset = m.lane > 0 ? 2 : 0;
      expect.soft(m.padEnd, `B4.8: the Audit scroller's end padding is ${inset}px with a ${m.lane}px scrollbar lane at ${at}`).toBeCloseTo(inset, 1);
      m.dividerRights.forEach((right, i) => expect.soft(Math.abs(right - (m.portRight - inset)), `B4.6 / B4.8: row divider ${i + 2} ends at x ${right}, ${inset}px before the scroll port's right edge (${m.portRight}); grid scrolls ${m.gridScrolls}, lane ${m.lane}px at ${at}`).toBeLessThanOrEqual(0.5));
    }
  }
});

/** Decodes an 8-bit, non-interlaced RGB/RGBA PNG (what Playwright's screenshots are) into RGBA rows (WO-r9 D44). */
function decodePng(buffer: Buffer) {
  let offset = 8;
  let width = 0;
  let height = 0;
  let colorType = 0;
  const idat: Buffer[] = [];
  while (offset < buffer.length) {
    const length = buffer.readUInt32BE(offset);
    const type = buffer.toString('ascii', offset + 4, offset + 8);
    const data = buffer.subarray(offset + 8, offset + 8 + length);
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      if (data[8] !== 8 || data[12] !== 0) throw new Error('decodePng: only 8-bit non-interlaced PNGs');
      colorType = data[9];
    } else if (type === 'IDAT') {
      idat.push(data);
    }
    offset += 12 + length;
  }
  const channels = colorType === 6 ? 4 : colorType === 2 ? 3 : 0;
  if (!channels) throw new Error(`decodePng: colour type ${colorType}`);
  const raw = inflateSync(Buffer.concat(idat));
  const stride = width * channels;
  const out = Buffer.alloc(height * stride);
  for (let y = 0; y < height; y += 1) {
    const filter = raw[y * (stride + 1)];
    for (let x = 0; x < stride; x += 1) {
      const value = raw[y * (stride + 1) + 1 + x];
      const a = x >= channels ? out[y * stride + x - channels] : 0;
      const b = y > 0 ? out[(y - 1) * stride + x] : 0;
      const c = x >= channels && y > 0 ? out[(y - 1) * stride + x - channels] : 0;
      let predictor = 0;
      if (filter === 1) predictor = a;
      else if (filter === 2) predictor = b;
      else if (filter === 3) predictor = (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        predictor = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      out[y * stride + x] = (value + predictor) & 0xff;
    }
  }
  return {
    width,
    height,
    pixel: (x: number, y: number): [number, number, number] => {
      const i = y * stride + x * channels;
      return [out[i], out[i + 1], out[i + 2]];
    },
  };
}

/**
 * WO-r9 D44: the painted lines between the Audit header and the first row, read from the screen. Columns of pixels
 * are sampled at x positions where neither the header nor the rows under it have ink (text, icons, dots), from the
 * header's top to 8px under its bottom. A "line" is a run of pixel rows whose colour differs from both the header's
 * fill (sampled just above its bottom) and the row fill (sampled just under it).
 */
async function headerLines(page: Page, at: string) {
  await page.mouse.move(1, 1);
  const geo = await page.evaluate(() => {
    const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
    const thead = grid.querySelector('thead') as HTMLElement;
    const h = thead.getBoundingClientRect();
    const g = grid.getBoundingClientRect();
    const clipRight = g.left + grid.clientLeft + grid.clientWidth;
    const heads = (Array.from(thead.querySelectorAll('th')) as HTMLElement[]).filter(th => getComputedStyle(th).display !== 'none');
    const rows = (Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[])
      .filter(r => { const b = r.getBoundingClientRect(); return b.bottom > h.top && b.top < h.bottom + 12; });
    // Ink: every text glyph box, svg and dot inside the header and the rows near it.
    const ink: Array<[number, number]> = [];
    for (const root of [thead, ...rows]) {
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (!(node.textContent || '').trim() || node.parentElement?.closest('.sr-only')) continue;
        const range = document.createRange();
        range.selectNodeContents(node);
        for (const r of Array.from(range.getClientRects())) if (r.width > 0) ink.push([r.left, r.right]);
      }
      for (const el of Array.from(root.querySelectorAll('svg, [class*="dot"], .af-v2-chip, input')) as HTMLElement[]) {
        const r = el.getBoundingClientRect();
        if (r.width > 0) ink.push([r.left, r.right]);
      }
    }
    const xs: number[] = [];
    const gaps: Array<[number, number]> = [];
    for (const th of heads) {
      const r = th.getBoundingClientRect();
      let start = Math.max(r.left, g.left + grid.clientLeft) + 3;
      const end = Math.min(r.right, clipRight) - 3;
      const blocks = ink.filter(([l, rr]) => rr > start && l < end).sort((a, b) => a[0] - b[0]);
      for (const [l, rr] of blocks) {
        if (l - 2 > start) gaps.push([start, l - 2]);
        start = Math.max(start, rr + 2);
      }
      if (end > start) gaps.push([start, end]);
    }
    gaps.sort((a, b) => (b[1] - b[0]) - (a[1] - a[0]));
    for (const [l, r] of gaps.slice(0, 4)) if (r - l >= 2) xs.push(Math.round((l + r) / 2));
    return { top: Math.floor(h.top), bottom: h.bottom, xs, left: Math.floor(g.left), right: Math.ceil(clipRight) };
  });
  expect(geo.xs.length, `ink-free sample columns found in the Audit header at ${at}`).toBeGreaterThanOrEqual(2);
  const clipTop = Math.max(0, geo.top);
  const clipHeight = Math.ceil(geo.bottom - clipTop) + 9;
  const png = decodePng(await page.screenshot({ clip: { x: geo.left, y: clipTop, width: geo.right - geo.left, height: clipHeight } }));
  const headBottom = Math.round(geo.bottom - clipTop);
  const differs = (p: number[], q: number[]) => Math.abs(p[0] - q[0]) + Math.abs(p[1] - q[1]) + Math.abs(p[2] - q[2]) > 6;
  return geo.xs.map(x => {
    const px = x - geo.left;
    const headFill = png.pixel(px, Math.max(0, headBottom - 4));
    const rowFill = png.pixel(px, Math.min(png.height - 1, headBottom + 5));
    const runs: Array<{ y: number; height: number }> = [];
    for (let y = 2; y < png.height - 1; y += 1) {
      const p = png.pixel(px, y);
      if (differs(p, headFill) && differs(p, rowFill)) {
        const last = runs[runs.length - 1];
        if (last && last.y + last.height === y) last.height += 1;
        else runs.push({ y, height: 1 });
      }
    }
    return { x, headBottom, headFill: headFill.join(','), rowFill: rowFill.join(','), lines: runs.map(r => ({ at: r.y - headBottom, height: r.height })) };
  });
}

for (const theme of ['dark', 'light'] as const) {
  test(`D44: exactly one 1px line between the Audit header and the first row, in touch mode at 1440 and 390 and in pointer mode at 1440, at rest and scrolled (${theme})`, async ({ page }) => {
    test.setTimeout(180_000);
    await installConnectedMocks(page);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    await routeAudit(page, auditEntries(60));
    for (const step of [
      { width: 1440, height: 900, touch: true },
      { width: 390, height: 844, touch: true },
      { width: 1440, height: 900, touch: false },
    ]) {
      const at = `${theme} ${step.touch ? 'touch' : 'pointer'} ${step.width}x${step.height}`;
      await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
      await page.setViewportSize({ width: step.width, height: step.height });
      await page.goto('/?tab=audit');
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', String(step.touch));
      const grid = page.getByRole('grid').first();
      await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
      if (step.width >= 1024) await settledEdge(page, at);
      const headHeight = await page.locator('.af-audit .af-grid thead').evaluate(el => el.getBoundingClientRect().height);
      if (step.touch) expect(headHeight, `the touch-mode header is taller than 36px at ${at}`).toBeGreaterThan(40);
      const states: Array<[string, () => Promise<void>]> = [['at rest', async () => {}]];
      if (step.width >= 1024) {
        // Scrolled by 2.5 rows, so a row runs under the sticky header.
        states.push(['scrolled', async () => {
          await page.locator('.af-audit .af-grid').first().evaluate(el => { el.scrollTop = 110; });
          await settledEdge(page, `${at} scrolled`);
        }]);
      } else {
        // Phones have no inner scroller: the page scrolls and the header stays at the top of the table.
        states.push(['page scrolled', async () => {
          await grid.locator('tbody tr').nth(6).scrollIntoViewIfNeeded();
          await page.waitForTimeout(300);
        }]);
      }
      for (const [label, enter] of states) {
        await enter();
        const columns = await headerLines(page, `${at} ${label}`);
        for (const c of columns) {
          expect.soft(c.lines.length, `D44: exactly one line between the ${headHeight.toFixed(0)}px header and the first row at x ${c.x}, ${at} ${label} (lines ${JSON.stringify(c.lines)} relative to the header bottom; header fill ${c.headFill}, row fill ${c.rowFill})`).toBe(1);
          if (c.lines.length === 1) {
            expect.soft(c.lines[0].height, `D44: the line is 1px at x ${c.x}, ${at} ${label}`).toBeLessThanOrEqual(1);
            expect.soft(Math.abs(c.lines[0].at + 0.5), `D44: the line sits on the header's bottom edge (at ${c.lines[0].at}) at x ${c.x}, ${at} ${label}`).toBeLessThanOrEqual(1.5);
          }
        }
        test.info().annotations.push({ type: 'D44', description: `${at} ${label}: head ${headHeight.toFixed(1)}px; ${columns.map(c => `x${c.x} ${JSON.stringify(c.lines)}`).join(' | ')}` });
      }
    }
  });
}

const D47_USERS = [
  { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false, created_at: '2026-11-02T10:00:00Z' },
  { id: 2, username: 'maya-backup', email: 'maya-backup@example.com', role: 'user', totp_enabled: false, is_oauth: true, created_at: '2026-11-12T10:00:00Z' },
  { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: true, is_oauth: false, created_at: '2026-11-20T10:00:00Z' },
];
const D47_QUOTAS = [
  { user_id: 1, username: 'admin', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
  { user_id: 2, username: 'maya-backup', quota_bytes: 1024 ** 4, used_bytes: 900 * 1024 ** 3, configured: true, status: 'warning', source: 'runner' },
  { user_id: 3, username: 'sam', quota_bytes: 0, used_bytes: 5 * 1024 ** 3, configured: false, status: 'unconfigured', source: 'manual' },
];

/** WO-r9 D47: vertical spacing of a page (computed values) and, on Audit, the full rows in the scroll port. */
function measurePageSpacing(page: Page, root: 'af-users' | 'af-quotas' | 'af-audit') {
  return page.evaluate((root) => {
    const section = document.querySelector(`section.${root}`) as HTMLElement;
    const cs = (el: Element | null) => (el ? getComputedStyle(el) : null);
    const px = (el: Element | null, prop: string) => (el ? (cs(el) as CSSStyleDeclaration).getPropertyValue(prop) : 'missing');
    const intro = section.querySelector(':scope > .af-v2-intro');
    const stats = section.querySelector('.af-v2-stats');
    const stat = section.querySelector('.af-v2-stat');
    const panel = section.querySelector(':scope > .af-v2-panel');
    const panelHead = panel?.querySelector('.af-v2-panel-head') ?? null;
    const rect = (el: Element | null) => el?.getBoundingClientRect() ?? null;
    const sectionTop = section.getBoundingClientRect().top;
    const out: Record<string, string | number> = {
      'section padding-top': px(section, 'padding-top'),
      'section row-gap': px(section, 'row-gap'),
      'intro top': Math.round(((rect(intro)?.top ?? NaN) - sectionTop) * 10) / 10,
      'stats gap': px(stats, 'row-gap'),
      'stat padding': `${px(stat, 'padding-top')} ${px(stat, 'padding-bottom')}`,
      'stat height': Math.round((rect(stat)?.height ?? NaN) * 10) / 10,
      'panel padding': `${px(panel, 'padding-top')} ${px(panel, 'padding-bottom')}`,
      'panel-head margin-bottom': px(panelHead, 'margin-bottom'),
      'panel top': Math.round(((rect(panel)?.top ?? NaN) - sectionTop) * 10) / 10,
    };
    if (root === 'af-audit') {
      const grid = section.querySelector('.af-grid') as HTMLElement;
      const g = grid.getBoundingClientRect();
      const portBottom = g.top + grid.clientTop + grid.clientHeight;
      const headBottom = (grid.querySelector('thead') as HTMLElement).getBoundingClientRect().bottom;
      out['grid-wrap margin-top'] = px(section.querySelector('.af-au-grid-wrap'), 'margin-top');
      out['footer padding-top'] = px(section.querySelector('.af-au-footer'), 'padding-top');
      out['toolbar height'] = Math.round((rect(section.querySelector('.af-au-toolbar'))?.height ?? NaN) * 10) / 10;
      out.fullRows = Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')).filter(r => {
        const b = r.getBoundingClientRect();
        return b.top >= headBottom - 0.5 && b.bottom <= portBottom + 0.5;
      }).length;
      out.tiles = section.querySelectorAll('.af-v2-stat').length;
      out.lede = (section.querySelector('.af-v2-lede')?.textContent || '').trim().length;
    }
    const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
    out.mainOverflow = main.scrollHeight - main.clientHeight;
    return out;
  }, root);
}

test('D47: at 1366x768 and 1280x800 the Audit list shows at least 7 full rows by tighter spacing on all three pages; nothing changes at 1440x900 and 1920x1080', async ({ page }) => {
  test.setTimeout(180_000);
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(120));
  await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: D47_QUOTAS } }));
  const open = async (tab: 'users' | 'quotas' | 'audit') => {
    await page.goto(`/?tab=${tab}`);
    if (tab === 'audit') {
      await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
      await settledEdge(page, tab);
    } else if (tab === 'users') {
      await expect(page.getByRole('grid', { name: 'User directory', exact: true }).locator('tbody tr').filter({ hasText: 'maya-backup' }).first()).toBeVisible();
    } else {
      await expect(page.locator('[data-quota-row="true"]')).toHaveCount(3);
    }
    await page.waitForTimeout(300);
    return measurePageSpacing(page, `af-${tab}`);
  };

  // Round-8 values at 1440x900 (pinned; D47: nothing changes at 900px and taller), measured on dist-int-r8.
  const PINNED_1440 = {
    'section padding-top': '20px',
    'section row-gap': '20px',
    'intro top': 20,
    'stats gap': '12px',
    'stat padding': '14px 15px',
    'panel padding': '16px 16px',
    'panel-head margin-bottom': '12px',
  };
  const PINNED_AUDIT_1440 = { 'grid-wrap margin-top': '12px', 'footer padding-top': '12px', 'toolbar height': 34, 'panel top': 215.5 };
  for (const size of [{ width: 1440, height: 900, rows: 9 }, { width: 1920, height: 1080, rows: 13 }]) {
    await page.setViewportSize({ width: size.width, height: size.height });
    for (const tab of ['users', 'quotas', 'audit'] as const) {
      const m = await open(tab);
      const at = `${tab} ${size.width}x${size.height}`;
      for (const [key, value] of Object.entries(PINNED_1440)) expect.soft(m[key], `D47: ${key} unchanged at ${at}`).toBe(value);
      if (tab === 'audit') {
        for (const [key, value] of Object.entries(PINNED_AUDIT_1440)) expect.soft(m[key], `D47: ${key} unchanged at ${at}`).toBe(value);
        expect.soft(m.fullRows, `D47: the Audit list still shows ${size.rows} full rows at ${at} (round 8)`).toBe(size.rows);
      }
      test.info().annotations.push({ type: 'D47', description: `${at}: ${JSON.stringify(m)}` });
    }
  }

  for (const size of [{ width: 1366, height: 768 }, { width: 1280, height: 800 }]) {
    await page.setViewportSize({ width: size.width, height: size.height });
    const per: Record<string, Record<string, string | number>> = {};
    for (const tab of ['users', 'quotas', 'audit'] as const) {
      per[tab] = await open(tab);
      test.info().annotations.push({ type: 'D47', description: `${tab} ${size.width}x${size.height}: ${JSON.stringify(per[tab])}` });
    }
    const at = `${size.width}x${size.height}`;
    const audit = per.audit;
    expect.soft(audit.fullRows, `D47: at least 7 full Audit rows at ${at} (round 8: 6)`).toBeGreaterThanOrEqual(7);
    expect.soft(audit.mainOverflow, `D47: no page scroll on Audit at ${at}`).toBeLessThanOrEqual(1);
    // Not by hiding information: the four tiles, the lede and the toolbar stay.
    expect.soft(audit.tiles, `D47: four Audit tiles at ${at}`).toBe(4);
    expect.soft(audit.lede, `D47: the Audit lede is shown at ${at}`).toBeGreaterThan(20);
    expect.soft(audit['toolbar height'], `D47: the Audit toolbar is shown at ${at}`).toBeGreaterThan(28);
    // The same tightening on all three pages.
    for (const key of ['section padding-top', 'section row-gap', 'intro top', 'stats gap', 'stat padding', 'panel padding', 'panel-head margin-bottom']) {
      expect.soft(per.users[key], `D47: Users ${key} matches Audit at ${at}`).toBe(audit[key]);
      expect.soft(per.quotas[key], `D47: Quotas ${key} matches Audit at ${at}`).toBe(audit[key]);
    }
  }
});

test('B4.3 / D54: under "No matching events" the footer keeps its pager and draws no orphan rule', async ({ page }) => {
  await installConnectedMocks(page);
  await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
  await routeAudit(page, auditEntries(120));
  for (const size of [{ width: 1440, height: 900, expanded: true }, { width: 1024, height: 768, expanded: false }]) {
    const at = `${size.width}x${size.height}`;
    await page.setViewportSize({ width: size.width, height: size.height });
    await page.goto('/?tab=audit');
    await setSidebar(page, size.expanded);
    await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
    await page.locator('.af-audit input[type="search"]').first().fill('zzzz-no-match');
    await expect(page.locator('.af-audit .af-empty').filter({ hasText: /No match/i })).toBeVisible();
    await page.waitForTimeout(300);
    const m = await page.evaluate(() => {
      const footer = document.querySelector('.af-audit .af-v2-pager') as HTMLElement;
      const f = footer.getBoundingClientRect();
      const fcs = getComputedStyle(footer);
      const shown = (width: string, style: string, color: string) => parseFloat(width) > 0.1 && style !== 'none' && style !== 'hidden'
        && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(color);
      // The footer's rule: its top border (border box), or an absolutely placed pseudo line inset by left / right.
      let rule: { left: number; right: number } | null = shown(fcs.borderTopWidth, fcs.borderTopStyle, fcs.borderTopColor) ? { left: f.left, right: f.right } : null;
      for (const pseudo of ['::before', '::after']) {
        const pcs = getComputedStyle(footer, pseudo);
        if (pcs.content === 'none' || pcs.display === 'none' || !shown(pcs.borderTopWidth, pcs.borderTopStyle, pcs.borderTopColor)) continue;
        rule = pcs.position === 'absolute'
          ? { left: f.left + (parseFloat(fcs.borderLeftWidth) || 0) + (parseFloat(pcs.left) || 0), right: f.right - (parseFloat(fcs.borderRightWidth) || 0) - (parseFloat(pcs.right) || 0) }
          : { left: f.left, right: f.right };
      }
      const buttons = (Array.from(footer.querySelectorAll('button')) as HTMLElement[]).map(b => b.getBoundingClientRect()).filter(r => r.width > 0);
      return {
        rule,
        footer: { left: f.left, right: f.right },
        pagerRight: buttons.length ? Math.max(...buttons.map(r => r.right)) : f.right,
        buttons: buttons.length,
      };
    });
    // WO-r11 D54 (changed outcome; r8–r10 B4.3 asked for a full-width rule here): the pager stays, the orphan rule goes.
    expect(m.rule, `D54: the footer draws no rule under "No matching events" at ${at}`).toBeNull();
    expect(m.buttons, `D54: the Audit pager keeps its buttons under "No matching events" at ${at}`).toBeGreaterThanOrEqual(2);
  }
});

/**
 * WO-r10 D50 (replaces D46's hand-copied list): every action the backend can record, read at test time from the same
 * source the unit test uses: `AUDIT_KNOWN_ACTIONS` in `frontend-rs/crates/af-web-app/src/tabs/audit.rs`, which
 * `known_actions_match_the_backend` re-derives from every production file in backend-rs/crates (only `#[cfg(test)]`
 * items skipped, dynamic sites expanded and pinned). It fails on a new or renamed literal action, and on a record call
 * whose action argument is neither a string literal nor a pinned dynamic site. Plus the catalog-key actions the specs
 * use (`AUDIT_SPEC_ACTIONS`, D19's "Disk usage reconciled").
 */
const AUDIT_RS = resolve(__dirname, '../../../frontend-rs/crates/af-web-app/src/tabs/audit.rs');
function rustStrArray(source: string, name: string): string[] {
  const m = source.match(new RegExp(`const ${name}: \\[&str; (\\d+)\\] = \\[([\\s\\S]*?)\\];`));
  if (!m) throw new Error(`${name} not found in ${AUDIT_RS}`);
  const values = Array.from(m[2].matchAll(/"((?:[^"\\]|\\.)*)"/g), v => v[1]);
  if (values.length !== Number(m[1])) throw new Error(`${name}: ${values.length} values for a declared length of ${m[1]}`);
  return values;
}
const AUDIT_RS_SOURCE = readFileSync(AUDIT_RS, 'utf8');
const D50_BACKEND_ACTIONS = rustStrArray(AUDIT_RS_SOURCE, 'AUDIT_KNOWN_ACTIONS');
const D46_KNOWN_ACTIONS = [...D50_BACKEND_ACTIONS, ...rustStrArray(AUDIT_RS_SOURCE, 'AUDIT_SPEC_ACTIONS')];
/**
 * WO-r10 D50 / [S1]: the six real labels round 9's narrowed Action column cut (three of them whole in round 8). Covered
 * explicitly: each must be in the source list, reached, fit, and show its tooltip as displayed.
 */
const D50_S1_ACTIONS = [
  'peer_transcode_worker_service_disabled', 'peer_transcode_worker_service_enabled', 'peer_transcode_mounts_removed',
  'peer_transcode_worker_updated', 'peer_transcode_mounts_synced', 'plex_peer_mount_safety_applied',
];
const ADMIN_CATALOG_DIR = resolve(__dirname, '../../../frontend-rs/crates/af-web-core/catalogs');
const ADMIN_CATALOGS = new Map<string, Record<string, unknown>>();
function flatCatalogValue(lang: string, key: string): string | undefined {
  if (!ADMIN_CATALOGS.has(lang)) ADMIN_CATALOGS.set(lang, JSON.parse(readFileSync(resolve(ADMIN_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, unknown>);
  const value = ADMIN_CATALOGS.get(lang)![key];
  return typeof value === 'string' ? value : undefined;
}
const D48_SHORT_LABEL_ACTION = 'account_storage_cleanup_mount_skipped';

for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`D50: every known action label (the full list from audit.rs) fits the Audit Action column at 1280, 1366, 1440 and 1920 in both sidebar states (${lang}); the six [S1] labels explicitly; at 1280 en Target shows "af-transcode-worker" in full`, async ({ page }) => {
    test.setTimeout(480_000);
    // D50: the list is the complete one (WO-r10: about 107 backend actions) and holds the six [S1] actions.
    expect(D50_BACKEND_ACTIONS.length, `D50: AUDIT_KNOWN_ACTIONS holds ${D50_BACKEND_ACTIONS.length} actions`).toBeGreaterThanOrEqual(100);
    expect(D50_S1_ACTIONS.filter(action => !D50_BACKEND_ACTIONS.includes(action)), 'D50: the six [S1] actions are known actions').toEqual([]);
    expect(new Set(D46_KNOWN_ACTIONS).size, 'D50: no duplicate known action').toBe(D46_KNOWN_ACTIONS.length);
    await installConnectedMocks(page);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    const entries = D46_KNOWN_ACTIONS.map((action, index) => ({
      id: 9000 - index,
      username: ACTORS[index % ACTORS.length],
      action,
      target_type: 'service',
      // The longest real target D46 frees width for, on the newest row.
      target_id: index === 0 ? 'af-transcode-worker' : `worker-${index + 1}`,
      detail: `Known action ${index + 1}.`,
      ip_address: `198.51.${100 + Math.floor((10 + index) / 250)}.${(10 + index) % 250}`,
      // A toned dot on every row (D46: the dot and its gap count in the width).
      severity: index % 2 ? 'warning' : 'critical',
      created_at: new Date(Date.UTC(2026, 11, 3, 22, 59 - (index % 60), 0)).toISOString(),
      metadata: {},
    }));
    await routeAudit(page, entries);
    await page.goto('/?tab=audit');
    const scroller = page.locator('.af-audit .af-grid').first();
    await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'af-transcode-worker' }).first()).toBeVisible();
    const problems: string[] = [];
    const summary: string[] = [];
    for (const size of [{ width: 1280, height: 800 }, { width: 1366, height: 768 }, { width: 1440, height: 900 }, { width: 1920, height: 1080 }]) {
      for (const expanded of [true, false]) {
        const at = `${lang} ${size.width}x${size.height} sidebar ${expanded ? 'expanded' : 'collapsed'}`;
        await page.setViewportSize(size);
        await setSidebar(page, expanded);
        await settledEdge(page, at);
        const seen = new Map<number, { label: string; fits: boolean; title: string; actionWidth: number; target?: { full: boolean; text: string } }>();
        await scroller.evaluate(el => { el.scrollTop = 0; });
        for (let pass = 0; pass < 120; pass += 1) {
          await page.waitForTimeout(120);
          const batch = await page.evaluate(() => {
            const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
            const g = grid.getBoundingClientRect();
            const head = (grid.querySelector('thead') as HTMLElement).getBoundingClientRect().bottom;
            const portBottom = g.top + grid.clientTop + grid.clientHeight;
            const actionHead = grid.querySelectorAll('thead th')[2] as HTMLElement;
            const out: Array<{ id: number; label: string; fits: boolean; title: string; actionWidth: number; target: { full: boolean; text: string } }> = [];
            for (const row of Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[]) {
              const r = row.getBoundingClientRect();
              if (r.top < head - 0.5 || r.bottom > portBottom + 0.5) continue;
              const cells = Array.from(row.children) as HTMLElement[];
              const action = cells[2];
              const target = cells[4];
              const ip = (cells[6]?.textContent || '').trim();
              const ipm = ip.match(/\.(\d+)\.(\d+)$/);
              const id = ipm ? (Number(ipm[1]) - 100) * 250 + Number(ipm[2]) - 10 : -1;
              const cs = getComputedStyle(action);
              const contentLeft = action.getBoundingClientRect().left + (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.borderLeftWidth) || 0) - 0.5;
              const contentRight = action.getBoundingClientRect().right - (parseFloat(cs.paddingRight) || 0) - (parseFloat(cs.borderRightWidth) || 0) + 0.5;
              // The label: visible text outside the sub-line parts (hidden at these tiers) and sr-only text.
              let label = '';
              let inside = true;
              const walker = document.createTreeWalker(action, NodeFilter.SHOW_TEXT);
              for (let node = walker.nextNode(); node; node = walker.nextNode()) {
                const parent = node.parentElement;
                if (!parent || parent.closest('.sr-only, [data-part]') || !(node.textContent || '').trim()) continue;
                if (getComputedStyle(parent).visibility !== 'visible' || parent.getClientRects().length === 0) continue;
                label += (node.textContent || '').trim();
                const range = document.createRange();
                range.selectNodeContents(node);
                for (const box of Array.from(range.getClientRects())) if (box.width > 0 && (box.left < contentLeft || box.right > contentRight)) inside = false;
              }
              const cut = [action, ...Array.from(action.querySelectorAll<HTMLElement>('*'))]
                .filter(el => !el.closest('.sr-only, [data-part]') && el.clientWidth > 0)
                .some(el => el.scrollWidth > el.clientWidth);
              const title = [action, ...Array.from(action.querySelectorAll('[title]'))].map(el => el.getAttribute('title') || '').join(' | ');
              const targetText = (target?.textContent || '').trim();
              const targetCut = target ? [target, ...Array.from(target.querySelectorAll<HTMLElement>('*'))].filter(el => el.clientWidth > 0).some(el => el.scrollWidth > el.clientWidth) : true;
              out.push({ id, label, fits: inside && !cut, title, actionWidth: actionHead.getBoundingClientRect().width, target: { full: getComputedStyle(target).display !== 'none' && !targetCut, text: targetText } });
            }
            return { rows: out, done: grid.scrollTop + grid.clientHeight >= grid.scrollHeight - 1 };
          });
          for (const row of batch.rows) seen.set(row.id, row);
          if (batch.done) break;
          // One row's overlap: the row area under the sticky header, less one row.
          await scroller.evaluate(el => {
            const head = (el.querySelector('thead') as HTMLElement).getBoundingClientRect().height;
            el.scrollTop += el.clientHeight - head - 44;
          });
        }
        const missing = D46_KNOWN_ACTIONS.filter((_, index) => !seen.has(index));
        if (missing.length) problems.push(`${at}: rows not reached: ${missing.join(', ')}`);
        let widest = 0;
        for (const [index, row] of seen) {
          const action = D46_KNOWN_ACTIONS[index];
          widest = Math.max(widest, row.actionWidth);
          if (action === D48_SHORT_LABEL_ACTION && (!row.label || !row.title.includes(row.label))) problems.push(`${at}: D48: the tooltip "${row.title}" doesn't show the label as displayed ("${row.label}")`);
          if (!row.fits) problems.push(`${at}: "${row.label}" (${action}) is truncated in a ${row.actionWidth.toFixed(1)}px Action column`);
          // D50: a short catalog label is what the row shows (this locale's, else English, as `translate` falls back).
          const short = flatCatalogValue(lang, action) ?? flatCatalogValue('en', action);
          if (short !== undefined && row.label !== short) problems.push(`${at}: ${action} shows "${row.label}", its catalog label is "${short}"`);
        }
        // D50 / [S1]: the six labels round 9 cut, each reached, whole, and with the label as displayed on hover.
        for (const action of D50_S1_ACTIONS) {
          const index = D46_KNOWN_ACTIONS.indexOf(action);
          const row = index < 0 ? undefined : seen.get(index);
          if (!row) { problems.push(`${at}: [S1] ${action} has no row`); continue; }
          if (!row.fits) problems.push(`${at}: [S1] "${row.label}" (${action}) is cut in a ${row.actionWidth.toFixed(1)}px Action column`);
          if (!row.label || !row.title.split(' | ').includes(row.label)) problems.push(`${at}: [S1] ${action}: the tooltip "${row.title}" doesn't show the label as displayed ("${row.label}")`);
        }
        const transcode = seen.get(0);
        if (lang === 'en' && size.width === 1280) {
          if (!transcode || transcode.target?.text !== 'af-transcode-worker' || !transcode.target.full) problems.push(`${at}: Target "af-transcode-worker" is not shown in full (${JSON.stringify(transcode?.target)})`);
        }
        summary.push(`${at}: action ${widest.toFixed(1)}px, rows ${seen.size}, target ${transcode?.target?.full ? 'full' : 'cut'}`);
      }
    }
    test.info().annotations.push({ type: 'D50', description: summary.join(' | ') });
    expect(problems, `D50 (${summary.join(' | ')})`).toEqual([]);
  });
}

// WO-r9 B123.3: error tiles keep their loaded height where the loaded sub-line wraps (1024 and phones). Error → retry
// jumps under 4px on Users, Quotas and Audit at 1024 and 390, en.
const B1233_PAGES = [
  { tab: 'users', route: '**/api/v1/admin/users', json: { users: D47_USERS } },
  { tab: 'quotas', route: '**/api/v1/admin/quotas', json: { quotas: D47_QUOTAS } },
  { tab: 'audit', route: /\/api\/v1\/admin\/audit-log(?:\?.*)?$/, json: null },
] as const;
for (const target of B1233_PAGES) {
  for (const size of [{ width: 1024, height: 768, touch: false }, { width: 390, height: 844, touch: true }]) {
    test(`B123.3: ${target.tab} error → retry keeps every stat tile's height within 4px at ${size.width} (en)`, async ({ page }) => {
      await installConnectedMocks(page);
      if (size.touch) await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
      let fail = true;
      const audit = auditEntries(60);
      await page.route(target.route, route => (fail
        ? route.fulfill({ status: 503, json: { error: 'Service unavailable (503). Retry shortly.' } })
        : route.fulfill({ json: target.json ?? { total: audit.length, entries: audit } })));
      await page.setViewportSize({ width: size.width, height: size.height });
      await page.goto(`/?tab=${target.tab}`);
      const root = page.locator(`section.af-${target.tab}`);
      const callout = root.locator('.af-v2-callout[role="alert"]').first();
      await expect(callout).toBeVisible();
      const tiles = root.locator('.af-v2-stats > .af-v2-stat');
      await expect(tiles).toHaveCount(4);
      await expect(tiles.first().locator('.af-v2-stat-value')).toHaveText('—');
      const heights = () => tiles.evaluateAll(els => els.map(el => Math.round(el.getBoundingClientRect().height * 10) / 10));
      const error = await heights();
      fail = false;
      await callout.getByRole('button', { name: 'Retry', exact: true }).click();
      await expect(tiles.first().locator('.af-v2-stat-value')).not.toHaveText('—');
      await page.waitForTimeout(300);
      const loaded = await heights();
      test.info().annotations.push({ type: 'B123.3', description: `${target.tab} ${size.width}: error ${error.join(',')} → loaded ${loaded.join(',')}` });
      error.forEach((h, i) => expect.soft(Math.abs(h - loaded[i]), `B123.3: ${target.tab} tile ${i + 1} jumps ${(loaded[i] - h).toFixed(1)}px on retry at ${size.width} (error ${h}, loaded ${loaded[i]})`).toBeLessThan(4));
    });
  }
}

// WO-r10 B123.5 [F2]: no rule under the last Quotas row. The list ends directly above the pager with no painted line
// between the last row's content and the pager's content (in round 9 the pager's 1px top border drew one, #161d2b in
// dark), as on the target and on Users. Read from the screen: columns of pixels at ink-free x positions, from 6px above
// the last row's bottom to 6px under the pager's top; a line is a pixel run that differs from both the row fill above and
// the pager fill below. Both themes, at 1920, 1280, 1024 and on phones (390, touch).
const B1235_QUOTAS = [
  ...D47_QUOTAS,
  { user_id: 4, username: 'devon', quota_bytes: 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
];
for (const theme of ['dark', 'light'] as const) {
  test(`B123.5: no rule under the last Quotas row, directly above the pager, at 1920, 1280, 1024 and 390 (${theme})`, async ({ page }) => {
    test.setTimeout(120_000);
    await installConnectedMocks(page);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
    const summary: string[] = [];
    for (const size of [{ width: 1920, height: 1080, touch: false }, { width: 1280, height: 800, touch: false }, { width: 1024, height: 768, touch: false }, { width: 390, height: 844, touch: true }]) {
      const at = `${theme} ${size.width}x${size.height}${size.touch ? ' touch' : ''}`;
      await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
      await page.setViewportSize({ width: size.width, height: size.height });
      await page.goto('/?tab=quotas');
      await expect(page.locator('[data-quota-row="true"]')).toHaveCount(B1235_QUOTAS.length);
      await page.mouse.move(1, 1);
      // Bring the end of the list into view (phones scroll the page), then let layout settle.
      await page.locator('.af-quotas .af-v2-pager').first().scrollIntoViewIfNeeded();
      await page.waitForTimeout(400);
      const geo = await page.evaluate(() => {
        const rows = Array.from(document.querySelectorAll('[data-quota-row="true"]')) as HTMLElement[];
        const last = rows[rows.length - 1];
        // The row box that draws the dividers (the item around the row's heading), or the row itself.
        let item: HTMLElement = last;
        const list = last.closest('.af-qt-list') as HTMLElement | null;
        if (list) while (item.parentElement && item.parentElement !== list) item = item.parentElement;
        const pager = document.querySelector('.af-quotas .af-v2-pager') as HTMLElement;
        const r = item.getBoundingClientRect();
        const p = pager.getBoundingClientRect();
        const top = Math.floor(Math.min(r.bottom, p.top) - 6);
        const bottom = Math.ceil(Math.max(r.bottom, p.top) + 6);
        // Ink in the band: glyphs, icons, dots, buttons, inputs.
        const ink: Array<[number, number]> = [];
        for (const root of [item, pager]) {
          const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            if (!(node.textContent || '').trim() || node.parentElement?.closest('.sr-only')) continue;
            const range = document.createRange();
            range.selectNodeContents(node);
            for (const b of Array.from(range.getClientRects())) if (b.width > 0 && b.bottom > top && b.top < bottom) ink.push([b.left, b.right]);
          }
          for (const el of Array.from(root.querySelectorAll('svg, [class*="dot"], [class*="meter"], button, input, select, .af-v2-chip')) as HTMLElement[]) {
            const b = el.getBoundingClientRect();
            if (b.width > 0 && b.bottom > top && b.top < bottom) ink.push([b.left - 2, b.right + 2]);
          }
        }
        const left = Math.max(r.left, p.left) + 4;
        const right = Math.min(r.right, p.right) - 4;
        const xs: number[] = [];
        for (let i = 1; i <= 12; i += 1) {
          const x = Math.round(left + ((right - left) * i) / 13);
          if (!ink.some(([l, rr]) => x >= l && x <= rr)) xs.push(x);
        }
        return { top, bottom, xs, rowBottom: r.bottom, pagerTop: p.top, viewport: window.innerHeight };
      });
      expect(geo.xs.length, `ink-free sample columns between the last Quotas row and the pager at ${at}`).toBeGreaterThanOrEqual(3);
      expect(geo.bottom, `the band under the last row is on screen at ${at}`).toBeLessThanOrEqual(geo.viewport);
      const x0 = Math.min(...geo.xs);
      const png = decodePng(await page.screenshot({ clip: { x: x0, y: geo.top, width: Math.max(...geo.xs) - x0 + 1, height: geo.bottom - geo.top } }));
      const differs = (a: number[], b: number[]) => Math.abs(a[0] - b[0]) + Math.abs(a[1] - b[1]) + Math.abs(a[2] - b[2]) > 6;
      const lines: string[] = [];
      for (const x of geo.xs) {
        const px = x - x0;
        const above = png.pixel(px, 0);
        const below = png.pixel(px, png.height - 1);
        const runs: number[] = [];
        for (let y = 1; y < png.height - 1; y += 1) {
          const c = png.pixel(px, y);
          if (differs(c, above) && differs(c, below)) runs.push(y + geo.top);
        }
        if (runs.length) lines.push(`x ${x}: y ${runs.join(',')} (fill above ${above.join(',')}, below ${below.join(',')}, line ${png.pixel(px, runs[0] - geo.top).join(',')})`);
      }
      summary.push(`${at}: row bottom ${geo.rowBottom.toFixed(1)}, pager top ${geo.pagerTop.toFixed(1)}, ${lines.length}/${geo.xs.length} columns with a line`);
      expect.soft(lines, `B123.5: a rule is painted under the last Quotas row at ${at} (row bottom ${geo.rowBottom.toFixed(1)}, pager top ${geo.pagerTop.toFixed(1)})`).toEqual([]);
    }
    test.info().annotations.push({ type: 'B123.5', description: summary.join(' | ') });
  });
}

// WO-r10 B4.4 / B123.6 [SA3]: in touch mode the search field is 44px tall, like the controls beside it (round 9: the
// Audit and Quotas search boxes were 46px, a 44px input inside a wrap with a 1px border). The field is the box that
// paints it: the `.af-v2-input-wrap` around the search input, else the input itself. Audit at 1440 (audit-1440-touch)
// and 390, Users at 1440 and 390, Quotas on phones (390).
for (const target of [
  { tab: 'audit', widths: [1440, 390] },
  { tab: 'users', widths: [1440, 390] },
  { tab: 'quotas', widths: [390] },
] as const) {
  test(`B4.4 / B123.6: the ${target.tab} search field is 44px in touch mode, like the controls beside it (${target.widths.join(', ')})`, async ({ page }) => {
    await installConnectedMocks(page);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
    await routeAudit(page, auditEntries(30));
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
    const summary: string[] = [];
    for (const width of target.widths) {
      const at = `${target.tab} ${width} touch`;
      await page.setViewportSize({ width, height: width < 600 ? 844 : 900 });
      await page.goto(`/?tab=${target.tab}`);
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      const search = page.locator(`section.af-${target.tab} input[type="search"]`).first();
      await expect(search).toBeVisible();
      await page.waitForTimeout(300);
      const m = await search.evaluate(input => {
        const field = (input.closest('.af-v2-input-wrap') as HTMLElement | null) ?? (input as HTMLElement);
        const f = field.getBoundingClientRect();
        // Controls beside it: buttons in the same row (vertical centres within 4px) in the same toolbar / header.
        const scope = (field.closest('.af-v2-toolbar, .af-v2-panel-head, .af-v2-panel, section') as HTMLElement) ?? document.body;
        const beside = (Array.from(scope.querySelectorAll('button')) as HTMLElement[])
          .filter(b => !field.contains(b) && b.getClientRects().length > 0 && getComputedStyle(b).visibility === 'visible')
          .map(b => b.getBoundingClientRect())
          .filter(b => b.width > 0 && Math.abs((b.top + b.bottom) / 2 - (f.top + f.bottom) / 2) < 4)
          .map(b => Math.round(b.height * 10) / 10);
        return { field: Math.round(f.height * 10) / 10, cls: field.className, beside };
      });
      summary.push(`${at}: field ${m.field}px (${m.cls}), beside ${m.beside.join('/') || 'none'}`);
      expect.soft(Math.abs(m.field - 44), `the ${at} search field is ${m.field}px (${m.cls})`).toBeLessThanOrEqual(0.5);
      for (const h of m.beside) expect.soft(Math.abs(m.field - h), `the ${at} search field (${m.field}px) matches the ${h}px control beside it`).toBeLessThanOrEqual(0.5);
    }
    test.info().annotations.push({ type: 'B4.4 / B123.6', description: summary.join(' | ') });
  });
}

// ===================================================================================================================
// WO-r11 (round 11, polish). D54 (one footer pattern), D55 (error tiles say "Unavailable"), D56 (short labels, via the
// catalogs; D50 above reads the list), B4.6 (empty-state measure), B4.7 (drawer head), B4.8 (focus ring gap), B4.9
// (Category fits), B4.10 (More filters open state), B123.1 (Quotas row menu), B123.4 (avatar initial centred).
// ===================================================================================================================

/** Colour of a CSS colour value, composited over white or black is not needed: callers pass opaque fills. */
function parseRgb(value: string): [number, number, number, number] {
  const m = value.match(/rgba?\(([^)]+)\)/);
  if (!m) return [0, 0, 0, 0];
  const parts = m[1].split(/[ ,/]+/).filter(Boolean).map(Number);
  return [parts[0], parts[1], parts[2], parts.length > 3 ? parts[3] : 1];
}
function relativeLuminance([r, g, b]: number[]) {
  const lin = (c: number) => { const s = c / 255; return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
function contrastRatio(a: number[], b: number[]) {
  const [l1, l2] = [relativeLuminance(a), relativeLuminance(b)].sort((x, y) => y - x);
  return (l1 + 0.05) / (l2 + 0.05);
}
const colourDistance = (a: number[], b: number[]) => Math.abs(a[0] - b[0]) + Math.abs(a[1] - b[1]) + Math.abs(a[2] - b[2]);

/**
 * Painted horizontal lines in a band, read from the screen (B123.5's method): at each ink-free x, a line is a run of
 * pixel rows whose colour differs from both the fill at the band's top and the fill at its bottom.
 */
async function paintedLinesInBand(page: Page, band: { top: number; bottom: number; xs: number[] }) {
  if (band.xs.length === 0 || band.bottom - band.top < 3) return [] as string[];
  const x0 = Math.min(...band.xs);
  const png = decodePng(await page.screenshot({ clip: { x: x0, y: band.top, width: Math.max(...band.xs) - x0 + 1, height: band.bottom - band.top } }));
  const scale = png.height / (band.bottom - band.top);
  const differs = (a: number[], b: number[]) => colourDistance(a, b) > 6;
  const lines: string[] = [];
  for (const x of band.xs) {
    const px = Math.round((x - x0) * scale);
    const above = png.pixel(px, 0);
    const below = png.pixel(px, png.height - 1);
    const runs: number[] = [];
    for (let y = 1; y < png.height - 1; y += 1) {
      const c = png.pixel(px, y);
      if (differs(c, above) && differs(c, below)) runs.push(Math.round((y / scale + band.top) * 10) / 10);
    }
    if (runs.length) lines.push(`x ${x}: y ${runs.join(',')} (above ${above.join(',')}, below ${below.join(',')}, line ${png.pixel(px, Math.round((runs[0] - band.top) * scale)).join(',')})`);
  }
  return lines;
}

/**
 * WO-r11 D54: the end of a list panel. `above` is the last thing the list shows (the last row; on a scrolling Audit list
 * the port's bottom edge; in no-match the empty-state block), `pager` the visible footer (null when there is none). Rules
 * found in computed styles: the last row's (and its cells') bottom border, bottom borders of its wrappers up to the
 * panel, the pager's top border and pseudo-element lines, the empty block's bottom border. Plus the band to scan for
 * painted lines (ink-free x positions) and the footer's padding.
 */
function measurePanelEnd(page: Page, tab: 'users' | 'quotas' | 'audit') {
  return page.evaluate((tab) => {
    const root = document.querySelector(`section.af-${tab}`) as HTMLElement;
    const shown = (el: Element) => el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible' && !el.closest('.sr-only');
    const visibleLine = (width: string, style: string, color: string) => parseFloat(width) > 0.1 && style !== 'none' && style !== 'hidden'
      && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(color);
    const empty = (Array.from(root.querySelectorAll('.af-empty')) as HTMLElement[]).find(shown) ?? null;
    // The footer: the pager (Quotas, Audit) or the DataGrid's keyboard-hint footer (Users: `.af-grid + p`).
    const pager = (Array.from(root.querySelectorAll('.af-v2-pager, .af-v2-panel-foot, .af-grid + p')) as HTMLElement[]).find(shown) ?? null;
    const rules: string[] = [];
    let above: HTMLElement | null = null;
    let aboveBottom = 0;
    let right = Infinity;
    if (empty) {
      above = empty;
      aboveBottom = empty.getBoundingClientRect().bottom;
      const cs = getComputedStyle(empty);
      if (visibleLine(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor)) rules.push('empty block border-bottom');
    } else if (tab === 'quotas') {
      const rows = (Array.from(root.querySelectorAll('[data-quota-row="true"]')) as HTMLElement[]).filter(shown);
      const last = rows[rows.length - 1];
      let item: HTMLElement = last;
      const list = last.closest('.af-qt-list') as HTMLElement | null;
      if (list) while (item.parentElement && item.parentElement !== list) item = item.parentElement;
      above = item;
      aboveBottom = item.getBoundingClientRect().bottom;
    } else {
      const grid = root.querySelector('.af-grid') as HTMLElement;
      const rows = (Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[]).filter(shown);
      const last = rows[rows.length - 1];
      const g = grid.getBoundingClientRect();
      const portBottom = g.top + grid.clientTop + grid.clientHeight;
      right = g.left + grid.clientLeft + grid.clientWidth;
      above = last;
      aboveBottom = Math.min(last.getBoundingClientRect().bottom, portBottom);
      // Only the true last row's own rules count; at rest on a scrolling list the edge is between two rows (D40).
      if (last.getBoundingClientRect().bottom <= portBottom + 0.5) {
        const cells = (Array.from(last.children) as HTMLElement[]).filter(td => getComputedStyle(td).display !== 'none');
        if (cells.some(td => { const cs = getComputedStyle(td); return visibleLine(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor); })) rules.push('last row cells border-bottom');
        const rcs = getComputedStyle(last);
        if (visibleLine(rcs.borderBottomWidth, rcs.borderBottomStyle, rcs.borderBottomColor)) rules.push('last row border-bottom');
      }
    }
    const panel = (above?.closest('.af-v2-panel') ?? root) as HTMLElement;
    for (let el = above?.parentElement ?? null; el && el !== panel && el !== root; el = el.parentElement) {
      if (pager && el.contains(pager)) break;
      const cs = getComputedStyle(el);
      if (visibleLine(cs.borderBottomWidth, cs.borderBottomStyle, cs.borderBottomColor)) rules.push(`${el.tagName.toLowerCase()}.${String(el.className).trim().split(/\s+/).join('.')} border-bottom`);
    }
    let padding: string | null = null;
    if (pager) {
      const fcs = getComputedStyle(pager);
      if (visibleLine(fcs.borderTopWidth, fcs.borderTopStyle, fcs.borderTopColor)) rules.push('pager border-top');
      for (const pseudo of ['::before', '::after']) {
        const pcs = getComputedStyle(pager, pseudo);
        if (pcs.content === 'none' || pcs.display === 'none') continue;
        if (visibleLine(pcs.borderTopWidth, pcs.borderTopStyle, pcs.borderTopColor) || visibleLine(pcs.borderBottomWidth, pcs.borderBottomStyle, pcs.borderBottomColor)
          || (parseFloat(pcs.height) <= 2 && !/^(transparent|rgba\(\d+, \d+, \d+, 0\))$/.test(pcs.backgroundColor))) rules.push(`pager ${pseudo} line`);
      }
      padding = [fcs.paddingTop, fcs.paddingRight, fcs.paddingBottom, fcs.paddingLeft].join(' ');
    }
    const p = panel.getBoundingClientRect();
    const pcs = getComputedStyle(panel);
    const panelInnerBottom = p.bottom - (parseFloat(pcs.borderBottomWidth) || 0);
    // From 2px above the last row's bottom edge (its own bottom border sits in its last px) down to 6px into the
    // footer's top padding. Phone rows set their meta line within 4px of the row's bottom, so a deeper band read row text.
    const top = Math.floor(aboveBottom - 2);
    const bottom = pager ? Math.ceil(pager.getBoundingClientRect().top + 6) : Math.floor(panelInnerBottom - 1);
    const ink: Array<[number, number]> = [];
    const inkSrc: string[] = [];
    // Ink is where a box is actually painted: a box inside a scrolling list is clipped to that list's port (at rest on
    // a scrolling list the half-shown row's text runs on below the port's bottom, where nothing is painted).
    const paintedSpan = (el: Element | null, b: DOMRect): [number, number, number, number] => {
      let t = b.top;
      let btm = b.bottom;
      let l = b.left;
      let rr = b.right;
      for (let n = el; n && n !== panel; n = n.parentElement) {
        const cs = getComputedStyle(n);
        const r = n.getBoundingClientRect();
        if (/(auto|scroll|hidden|clip)/.test(cs.overflowY)) {
          t = Math.max(t, r.top + n.clientTop);
          btm = Math.min(btm, r.top + n.clientTop + n.clientHeight);
        }
        if (/(auto|scroll|hidden|clip)/.test(cs.overflowX)) {
          l = Math.max(l, r.left + n.clientLeft);
          rr = Math.min(rr, r.left + n.clientLeft + n.clientWidth);
        }
      }
      return [t, btm, l, rr];
    };
    const walker = document.createTreeWalker(panel, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!(node.textContent || '').trim() || node.parentElement?.closest('.sr-only')) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const b of Array.from(range.getClientRects())) {
        const [t, btm, l, rr] = paintedSpan(node.parentElement, b);
        if (rr > l && btm > t && btm > top && t < bottom) { ink.push([l - 1, rr + 1]); inkSrc.push(`"${(node.textContent || '').trim().slice(0, 16)}" ${Math.round(l)}–${Math.round(rr)} y ${Math.round(t)}–${Math.round(btm)}`); }
      }
    }
    for (const el of Array.from(panel.querySelectorAll('svg, [class*="dot"], [class*="meter"], button, input, select, .af-v2-chip, .af-v2-avatar')) as HTMLElement[]) {
      const b = el.getBoundingClientRect();
      const [t, btm, l, rr] = paintedSpan(el.parentElement, b);
      if (rr > l && btm > t && btm > top && t < bottom) { ink.push([l - 2, rr + 2]); inkSrc.push(`${el.tagName.toLowerCase()}.${String(el.getAttribute('class') || '').split(/\s+/)[0]} ${Math.round(l)}–${Math.round(rr)} y ${Math.round(t)}–${Math.round(btm)}`); }
    }
    const left = p.left + (parseFloat(pcs.borderLeftWidth) || 0) + 4;
    const rightEdge = Math.min(right, p.right - (parseFloat(pcs.borderRightWidth) || 0)) - 4;
    const xs: number[] = [];
    for (let i = 1; i <= 40; i += 1) {
      const x = Math.round(left + ((rightEdge - left) * i) / 41);
      if (!ink.some(([l, r]) => x >= l && x <= r)) xs.push(x);
    }
    return {
      rules,
      pager: pager ? { top: pager.getBoundingClientRect().top, status: (pager.querySelector('[role="status"]')?.textContent || '').trim() } : null,
      emptyShown: !!empty,
      padding,
      band: { top, bottom, xs },
      inkSrc,
      aboveBottom,
      viewport: window.innerHeight,
    };
  }, tab);
}

async function d54Load(page: Page, tab: 'users' | 'quotas' | 'audit') {
  await page.goto(`/?tab=${tab}`);
  if (tab === 'users') await expect(page.getByRole('grid', { name: 'User directory', exact: true }).getByText('sam', { exact: true }).first()).toBeVisible();
  if (tab === 'quotas') await expect(page.locator('[data-quota-row="true"]').first()).toBeVisible();
  if (tab === 'audit') await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  await page.mouse.move(1, 1);
}

async function d54NoMatch(page: Page, tab: 'users' | 'quotas' | 'audit') {
  const search = page.locator(`section.af-${tab} input[type="search"]`).first();
  await search.fill('zzzz-no-match');
  await expect(page.locator(`section.af-${tab} .af-empty`).filter({ visible: true }).first()).toBeVisible();
  await search.blur();
  await page.mouse.move(1, 1);
}

const D54_SIZES = [
  { width: 1920, height: 1080, touch: false },
  { width: 1280, height: 800, touch: false },
  { width: 390, height: 844, touch: true },
];

for (const theme of ['dark', 'light'] as const) {
  for (const tab of ['users', 'quotas', 'audit'] as const) {
    test(`D54: ${tab} draws no rule under its last row or above its pager, loaded and in no-match; ${tab === 'audit' ? 'no-match keeps the pager' : tab === 'quotas' ? 'no-match hides the pager' : 'no footer in no-match'} (${theme})`, async ({ page }) => {
      test.setTimeout(180_000);
      await installConnectedMocks(page);
      await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
      await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
      await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
      await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
      let audit = auditEntries(3);
      await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({ json: { total: audit.length, entries: audit } }));
      const summary: string[] = [];
      const check = async (at: string, state: string, expectPager: boolean | null) => {
        await page.waitForTimeout(300);
        const m = await measurePanelEnd(page, tab);
        const lines = m.band.bottom <= m.viewport ? await paintedLinesInBand(page, m.band) : ['band off screen'];
        summary.push(`${at} ${state}: rules [${m.rules.join(', ')}] lines ${lines.length}/${m.band.xs.length} pager ${m.pager ? `"${m.pager.status}"` : 'none'} padding ${m.padding ?? '-'}`);
        expect.soft(m.rules, `D54: no rule under the last row or above the pager on ${tab}, ${state} at ${at}`).toEqual([]);
        expect.soft(m.band.xs.length, `ink-free sample columns at the end of the ${tab} list, ${state} at ${at} (band y ${m.band.top}–${m.band.bottom}; ink ${m.inkSrc.slice(0, 12).join('; ')})`).toBeGreaterThanOrEqual(3);
        expect.soft(lines, `D54: a rule is painted at the end of the ${tab} list, ${state} at ${at}`).toEqual([]);
        if (expectPager !== null) expect.soft(!!m.pager, `D54: ${tab} ${state} ${expectPager ? 'shows' : 'has no'} pager at ${at}`).toBe(expectPager);
        return m;
      };
      const paddings: Record<string, string | null> = {};
      for (const size of D54_SIZES) {
        const at = `${theme} ${size.width}x${size.height}${size.touch ? ' touch' : ''}`;
        await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
        await page.setViewportSize({ width: size.width, height: size.height });
        audit = auditEntries(3);
        await d54Load(page, tab);
        // Phones scroll the page: bring the end of the list into view.
        await page.locator(`section.af-${tab} .af-v2-panel`).last().evaluate(el => el.scrollIntoView({ block: 'end' }));
        const loaded = await check(at, 'loaded', tab === 'users' ? null : true);
        paddings[at] = loaded.padding;
        if (tab === 'audit') {
          // A scrolling list: at rest and scrolled to the end (the list's real last row).
          audit = auditEntries(60);
          await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
          await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
          await page.locator('section.af-audit .af-v2-panel').last().evaluate(el => el.scrollIntoView({ block: 'end' }));
          await check(at, 'loaded 60 rows, at rest', true);
          await page.locator('.af-audit .af-grid').first().evaluate(el => { el.scrollTop = el.scrollHeight; });
          if (size.width < 600) await page.evaluate(() => { const main = document.querySelector('main[data-scroller="main"]') as HTMLElement; main.scrollTop = main.scrollHeight; });
          await check(at, 'loaded 60 rows, scrolled to the end', true);
        }
        await d54NoMatch(page, tab);
        await page.locator(`section.af-${tab} .af-empty`).filter({ visible: true }).first().evaluate(el => el.scrollIntoView({ block: 'center' }));
        const noMatch = await check(at, 'no-match', tab === 'audit');
        if (tab === 'users') {
          const footers = await page.locator('section.af-users').evaluate(root => (Array.from(root.querySelectorAll('.af-v2-pager, .af-v2-panel-foot, [id$="-footer"], .af-grid + p')) as HTMLElement[])
            .filter(el => el.getClientRects().length > 0 && !el.closest('.sr-only') && !el.classList.contains('sr-only')).length);
          expect.soft(footers, `D54: Users shows no footer in no-match at ${at}`).toBe(0);
        }
        if (tab === 'quotas') {
          await expect.soft(page.getByRole('navigation', { name: 'Storage quotas', exact: true }), `D54: Quotas hides its pager when the search matches nothing at ${at}`).toBeHidden();
        }
        if (tab === 'audit') {
          expect.soft(noMatch.pager?.status ?? '', `D54: Audit keeps its pager status in no-match at ${at}`).toMatch(/\S/);
          await expect.soft(page.getByRole('button', { name: 'Next', exact: true }).filter({ visible: true }), `D54: Audit keeps Next in no-match at ${at}`).toHaveCount(1);
        }
      }
      test.info().annotations.push({ type: `D54 ${tab}`, description: summary.join(' | ') });
      test.info().annotations.push({ type: `D54 ${tab} footer padding`, description: JSON.stringify(paddings) });
    });
  }
}

// D54: footer padding is the same on all three pages (Users' footer is its DataGrid keyboard hint, Quotas' and Audit's the
// pager), loaded.
test('D54: the Users, Quotas and Audit footers have the same padding, at 1920, 1280 and 390', async ({ page }) => {
  test.setTimeout(120_000);
  await installConnectedMocks(page);
  await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
  await routeAudit(page, auditEntries(3));
  const summary: string[] = [];
  for (const size of D54_SIZES) {
    const at = `${size.width}x${size.height}${size.touch ? ' touch' : ''}`;
    await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
    await page.setViewportSize({ width: size.width, height: size.height });
    const pads: Record<string, string | null> = {};
    for (const tab of ['users', 'quotas', 'audit'] as const) {
      await d54Load(page, tab);
      pads[tab] = (await measurePanelEnd(page, tab)).padding;
    }
    summary.push(`${at}: ${JSON.stringify(pads)}`);
    expect.soft(pads.quotas, `the Quotas pager exists at ${at}`).not.toBeNull();
    expect.soft(pads.audit, `the Audit pager exists at ${at}`).not.toBeNull();
    expect.soft(pads.quotas, `D54: the Quotas pager padding (${pads.quotas}) equals the Audit pager padding (${pads.audit}) at ${at}`).toBe(pads.audit);
    if (pads.users !== null) expect.soft(pads.users, `D54: the Users footer padding (${pads.users}) equals the Audit pager padding (${pads.audit}) at ${at}`).toBe(pads.audit);
  }
  test.info().annotations.push({ type: 'D54 padding', description: summary.join(' | ') });
});

// WO-r11 D55 [F5][SA3]: in the error state every stat tile keeps its "—" and shows a muted, real-text sub-line
// ("Unavailable", the shared key `Common.statUnavailable`) in place of the invisible reserve copy; tile heights stay
// as pinned below (measured across desktop and phone widths in English, error state).
const D55_KEY = 'Common.statUnavailable';
function nestedCatalogValue(lang: string, dotted: string): string | undefined {
  flatCatalogValue(lang, '__load__');
  let node: unknown = ADMIN_CATALOGS.get(lang);
  for (const part of dotted.split('.')) node = node && typeof node === 'object' ? (node as Record<string, unknown>)[part] : undefined;
  return typeof node === 'string' ? node : undefined;
}
const D55_SIZES = [
  { width: 1920, height: 1080, touch: false },
  { width: 1280, height: 800, touch: false },
  { width: 1024, height: 768, touch: false },
  { width: 390, height: 844, touch: true },
];
/** Pinned error-state tile heights per page and width, en (verified in Chromium and Firefox). */
const D55_PINNED_HEIGHTS: Record<string, Record<number, number[]>> = {
  users: { 1920: [117.7, 117.7, 117.7, 117.7], 1280: [109.7, 109.7, 109.7, 109.7], 1024: [126.6, 126.6, 126.6, 126.6], 390: [86.1, 86.1, 115, 115] },
  quotas: { 1920: [117.7, 117.7, 117.7, 117.7], 1280: [109.7, 109.7, 109.7, 109.7], 1024: [112.6, 112.6, 112.6, 112.6], 390: [98.1, 98.1, 103, 103] },
  audit: { 1920: [103.7, 103.7, 103.7, 103.7], 1280: [95.7, 95.7, 95.7, 95.7], 1024: [95.7, 95.7, 95.7, 95.7], 390: [103, 103, 86.1, 86.1] },
};
for (const target of B1233_PAGES) {
  test(`D55: ${target.tab} error tiles keep "—" and add a muted, readable "Unavailable" sub-line; tile heights unchanged (en at 1920 / 1280 / 1024 / 390; five more locales at 1024)`, async ({ page }) => {
    test.setTimeout(150_000);
    await installConnectedMocks(page);
    await page.route(target.route, route => route.fulfill({ status: 503, json: { error: 'Service unavailable (503). Retry shortly.' } }));
    const summary: string[] = [];
    const runs = [
      ...D55_SIZES.map(size => ({ lang: 'en', size })),
      ...(['de', 'fr', 'es', 'dk', 'zh'] as const).map(lang => ({ lang, size: D55_SIZES[2] })),
    ];
    for (const { lang, size } of runs) {
      const at = `${target.tab} ${lang} ${size.width}x${size.height}${size.touch ? ' touch' : ''}`;
      const expected = nestedCatalogValue(lang, D55_KEY) ?? (lang === 'en' ? 'Unavailable' : `<${D55_KEY} missing in ${lang}>`);
      await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
      await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
      await page.setViewportSize({ width: size.width, height: size.height });
      await page.goto(`/?tab=${target.tab}`);
      const root = page.locator(`section.af-${target.tab}`);
      await expect(root.locator('.af-v2-callout[role="alert"]').first()).toBeVisible();
      const tiles = root.locator('.af-v2-stats > .af-v2-stat');
      await expect(tiles).toHaveCount(4);
      await page.waitForTimeout(300);
      const m = await tiles.evaluateAll((els, want) => {
        const parse = (v: string) => { const p = (v.match(/rgba?\(([^)]+)\)/)?.[1] ?? '0,0,0,0').split(/[ ,/]+/).filter(Boolean).map(Number); return [p[0], p[1], p[2], p.length > 3 ? p[3] : 1]; };
        const fillBehind = (el: Element) => {
          for (let n: Element | null = el; n; n = n.parentElement) { const c = parse(getComputedStyle(n).backgroundColor); if (c[3] > 0.99) return c; }
          return [255, 255, 255, 1];
        };
        return els.map(tile => {
          const value = tile.querySelector('.af-v2-stat-value') as HTMLElement | null;
          const subs = (Array.from(tile.querySelectorAll('.af-v2-stat-sub')) as HTMLElement[]);
          const sub = subs.find(s => (s.textContent || '').trim() === want) ?? null;
          let hidden = false;
          for (let n: Element | null = sub; n && n !== tile.parentElement; n = n.parentElement) if (n.getAttribute('aria-hidden') === 'true') hidden = true;
          const cs = sub ? getComputedStyle(sub) : null;
          // Lines = the text's line boxes (tops within 3px are one line; the element's own box is not a line).
          const tops = sub ? Array.from(sub.childNodes).flatMap(c => { const r = document.createRange(); r.selectNodeContents(c); return Array.from(r.getClientRects()); }).filter(r => r.width > 0).map(r => r.top).sort((a, b) => a - b) : [];
          const lines = tops.reduce((acc, t, i) => (i === 0 || t - tops[i - 1] >= 3 ? acc + 1 : acc), 0);
          const reserve = tile.querySelector('.af-v2-stat-reserve') as HTMLElement | null;
          const probe = document.createElement('span');
          probe.style.color = 'var(--af-fg-primary)';
          tile.appendChild(probe);
          const primary = getComputedStyle(probe).color;
          probe.remove();
          return {
            height: Math.round(tile.getBoundingClientRect().height * 10) / 10,
            value: (value?.textContent || '').trim(),
            subs: subs.map(s => (s.textContent || '').trim()),
            found: !!sub,
            painted: !!sub && sub.getClientRects().length > 0 && cs!.visibility === 'visible' && parseFloat(cs!.opacity) >= 0.99 && !sub.closest('.sr-only'),
            ariaHidden: hidden,
            color: cs?.color ?? '',
            valueColor: value ? getComputedStyle(value).color : '',
            reserveColor: reserve ? getComputedStyle(reserve).color : '',
            primary,
            fill: sub ? fillBehind(sub) : [0, 0, 0, 1],
            lines,
          };
        });
      }, expected);
      const heights = m.map(t => t.height);
      summary.push(`${at}: heights ${heights.join(',')} subs ${JSON.stringify(m.map(t => t.subs))}`);
      m.forEach((t, i) => {
        const tile = `${at} tile ${i + 1}`;
        expect.soft(t.value, `D55: ${tile} keeps its "—"`).toBe('—');
        expect.soft(t.found, `D55: ${tile} shows the sub-line "${expected}" (subs: ${JSON.stringify(t.subs)})`).toBe(true);
        if (!t.found) return;
        expect.soft(t.painted, `D55: ${tile} sub-line is painted (not invisible reserve copy)`).toBe(true);
        expect.soft(t.ariaHidden, `D55: ${tile} sub-line is real text, not aria-hidden`).toBe(false);
        expect.soft(t.lines, `D55: ${tile} sub-line "${expected}" is one line`).toBe(1);
        const sub = parseRgb(t.color);
        const val = parseRgb(t.valueColor);
        const fill = t.fill as number[];
        const cr = contrastRatio(sub, fill);
        expect.soft(cr, `D55: ${tile} sub-line contrast ${cr.toFixed(2)}:1 (${t.color} on rgb(${fill.slice(0, 3).join(',')})) meets AA`).toBeGreaterThanOrEqual(4.5);
        // Muted: the error dash is itself muted, so compare with the primary text colour; and the four tiles' sub-lines
        // share one colour (a loaded sub-line may carry a tone, e.g. Two-factor's warning, so it is no reference).
        expect.soft(colourDistance(sub, parseRgb(t.primary)), `D55: ${tile} sub-line is muted (${t.color}), not the primary text colour (${t.primary}); dash ${t.valueColor}`).toBeGreaterThan(6);
        expect.soft(t.color, `D55: ${tile} sub-line has the same colour as tile 1's (loaded sub-line here: ${t.reserveColor})`).toBe(m[0].color);
        void val;
      });
      if (lang === 'en') {
        const pinned = D55_PINNED_HEIGHTS[target.tab]?.[size.width];
        if (pinned) heights.forEach((h, i) => expect.soft(Math.abs(h - pinned[i]), `D55: ${at} tile ${i + 1} height ${h}px stays ${pinned[i]}px`).toBeLessThanOrEqual(0.5));
        else test.info().annotations.push({ type: 'D55 unpinned', description: at });
      }
    }
    test.info().annotations.push({ type: `D55 ${target.tab}`, description: summary.join(' | ') });
  });
}

// WO-r11 D56: the D50 spec above reads the label list; here the wording the coordinator fixed. The worker-service labels
// keep their object ("Transcode worker enabled" / "disabled", not "Transcode service …", which reads like the different
// "Peer transcode enabled" event), and Danish uses one compound for "transcode" across all its short labels.
const AUDIT_SHORT_LABEL_KEYS = (() => {
  const m = AUDIT_RS_SOURCE.match(/const AUDIT_SHORT_ACTION_LABELS: \[\(&str, &str, u32\); (\d+)\] = \[([\s\S]*?)\];/);
  if (!m) throw new Error('AUDIT_SHORT_ACTION_LABELS not found in audit.rs');
  const keys = Array.from(m[2].matchAll(/\(\s*"([a-z_]+)",\s*"((?:[^"\\]|\\.)*)",\s*\d+,?\s*\)/g), v => v[1]);
  if (keys.length !== Number(m[1])) throw new Error(`AUDIT_SHORT_ACTION_LABELS: ${keys.length} entries for a declared length of ${m[1]}`);
  return keys;
})();
test('D56: the worker-service short labels keep "worker" (en exact), every short label exists in all six locales, and Danish uses one "transcode" compound', () => {
  for (const key of ['peer_transcode_worker_service_enabled', 'peer_transcode_worker_service_disabled']) {
    expect(AUDIT_SHORT_LABEL_KEYS, `D56: ${key} is a short label`).toContain(key);
  }
  expect(flatCatalogValue('en', 'peer_transcode_worker_service_enabled'), 'D56: en enabled label').toBe('Transcode worker enabled');
  expect(flatCatalogValue('en', 'peer_transcode_worker_service_disabled'), 'D56: en disabled label').toBe('Transcode worker disabled');
  const missing: string[] = [];
  for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh']) for (const key of AUDIT_SHORT_LABEL_KEYS) if (!flatCatalogValue(lang, key)) missing.push(`${lang}:${key}`);
  expect(missing, 'D56: every short label has a catalog value in every locale').toEqual([]);
  for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh']) {
    const on = flatCatalogValue(lang, 'peer_transcode_worker_service_enabled');
    const off = flatCatalogValue(lang, 'peer_transcode_worker_service_disabled');
    expect(on, `D56: ${lang} enabled and disabled read differently`).not.toBe(off);
  }
  const forms = new Map<string, string[]>();
  for (const key of AUDIT_SHORT_LABEL_KEYS) {
    const label = flatCatalogValue('dk', key) ?? '';
    for (const word of label.match(/transkod\p{L}*/giu) ?? []) {
      const form = (word.match(/^transkod(?:nings?|er|e)?/i)?.[0] ?? word).toLowerCase();
      forms.set(form, [...(forms.get(form) ?? []), `${key}: "${label}"`]);
    }
  }
  expect(forms.size, `D56: Danish uses one compound for "transcode" across its short labels (${JSON.stringify(Object.fromEntries(forms))})`).toBeLessThanOrEqual(1);
});

// WO-r11 B4.6 [SA1]: the empty-state sub-copy reads as one line, or two lines with no lone word (round 10: "Try" hung at
// the end of the first line of Audit's no-match copy). Audit no-match and empty, plus Users and Quotas no-match, desktop
// widths, six locales (zh: line count only; it has no spaces).
function readEmptyCopy(page: Page, tab: string) {
  return page.evaluate((tab) => {
    const root = document.querySelector(`section.af-${tab}`) as HTMLElement;
    // The visible empty block (D27: the DataGrid keeps its own empty block mounted in a hidden wrapper).
    const empty = (Array.from(root.querySelectorAll('.af-empty')) as HTMLElement[]).find(el => el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible' && el.checkVisibility());
    if (!empty) return null;
    // The sub-copy: the last visible block of text in the empty state that is not its title.
    // A paragraph-level block (p / div) when there is one; a span only when the copy has no p / div (B4.6 r11: Audit's
    // hint is a `p` holding one `span.af-au-sentence` per sentence, and the copy is the whole `p`).
    const shown = (el: HTMLElement) => el.getClientRects().length > 0 && getComputedStyle(el).visibility === 'visible' && !!(el.textContent || '').trim() && !/^h\d$/i.test(el.tagName) && !el.closest('h1,h2,h3,h4,h5,h6,button');
    const paragraphs = (Array.from(empty.querySelectorAll('p, div')) as HTMLElement[]).filter(el => shown(el) && !el.querySelector('p, div'));
    const blocks = paragraphs.length ? paragraphs : (Array.from(empty.querySelectorAll('span')) as HTMLElement[]).filter(el => shown(el) && !el.querySelector('span'));
    const copy = blocks[blocks.length - 1];
    if (!copy) return null;
    const words: Array<{ text: string; top: number }> = [];
    const walker = document.createTreeWalker(copy, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const text = node.textContent || '';
      const re = /\S+/g;
      for (let m = re.exec(text); m; m = re.exec(text)) {
        const range = document.createRange();
        range.setStart(node, m.index);
        range.setEnd(node, m.index + m[0].length);
        const rects = Array.from(range.getClientRects()).filter(r => r.width > 0);
        if (rects.length) words.push({ text: m[0], top: Math.round(rects[0].top) });
      }
    }
    const tops = Array.from(new Set(words.map(w => w.top))).sort((a, b) => a - b);
    const lines = tops.map(t => words.filter(w => Math.abs(w.top - t) < 3).map(w => w.text).join(' '));
    // Merge tops within 3px (sub-pixel baselines).
    const merged: string[] = [];
    let lastTop = -100;
    tops.forEach((t, i) => { if (t - lastTop >= 3) merged.push(lines[i]); lastTop = t; });
    const range = document.createRange();
    range.selectNodeContents(copy);
    const glyphLines = new Set(Array.from(range.getClientRects()).filter(r => r.width > 0).map(r => Math.round(r.top / 3))).size;
    // Each word's line index, for the lone-word check (a sentence that spans lines must not leave one word alone).
    const lineOf = (top: number) => { let idx = -1; let prev = -100; for (const t of tops) { if (t - prev >= 3) idx += 1; prev = t; if (t === top) return idx; } return idx; };
    return { text: (copy.textContent || '').trim(), lines: merged, words: words.map(w => ({ text: w.text, line: lineOf(w.top) })), glyphLines, width: copy.getBoundingClientRect().width };
  }, tab);
}
for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`B4.6: the empty-state sub-copy is one line or two lines with no lone word, on Audit no-match and empty and on Users / Quotas no-match, at 1920, 1440, 1280 and 1024 (${lang})`, async ({ page }) => {
    test.setTimeout(150_000);
    await installConnectedMocks(page);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
    let audit = auditEntries(6);
    // A server total past this page (as captured: 1,284 events), so the no-match hint is the one that names the next page
    // ("No events on this page match. Try the next page or clear the search.", where round 10 left "Try" hanging).
    await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, route => route.fulfill({ json: { total: audit.length ? 1284 : 0, entries: audit } }));
    const summary: string[] = [];
    for (const size of [{ width: 1920, height: 1080 }, { width: 1440, height: 900 }, { width: 1280, height: 800 }, { width: 1024, height: 768 }]) {
      await page.setViewportSize(size);
      for (const state of ['audit no-match', 'audit empty', 'users no-match', 'quotas no-match'] as const) {
        const tab = state.split(' ')[0] as 'users' | 'quotas' | 'audit';
        const at = `${lang} ${size.width} ${state}`;
        audit = state === 'audit empty' ? [] : auditEntries(6);
        await page.goto(`/?tab=${tab}`);
        if (state === 'audit empty') await expect(page.locator('section.af-audit .af-empty').filter({ visible: true }).first()).toBeVisible();
        else {
          await expect(page.locator(`section.af-${tab} input[type="search"]`).first()).toBeVisible();
          if (tab === 'audit' || tab === 'users') await expect(page.getByRole('grid').first().locator('tbody tr:not([data-grid-spacer="true"])').first()).toBeVisible();
          if (tab === 'quotas') await expect(page.locator('[data-quota-row="true"]').first()).toBeVisible();
          await d54NoMatch(page, tab);
        }
        await page.waitForTimeout(200);
        const c = await readEmptyCopy(page, tab);
        expect.soft(c, `an empty-state sub-copy at ${at}`).not.toBeNull();
        if (!c) continue;
        summary.push(`${at}: ${c.lines.length} line(s) ${JSON.stringify(c.lines)} width ${c.width.toFixed(0)}`);
        if (state === 'audit no-match') {
          const hint = nestedCatalogValue(lang, 'Audit.emptyPageFilterHint');
          expect.soft(c.text, `the ${at} copy is the next-page search hint`).toBe(hint);
        }
        if (lang === 'zh') {
          expect.soft(c.glyphLines, `B4.6: the ${at} sub-copy is at most two lines ("${c.text}")`).toBeLessThanOrEqual(2);
          continue;
        }
        expect.soft(c.lines.length, `B4.6: the ${at} sub-copy is at most two lines (${JSON.stringify(c.lines)})`).toBeLessThanOrEqual(2);
        // A lone word: a line holding one word only, or a sentence split across lines with one word on a line (round
        // 10: "No events on this page match. Try" / "the next page or clear the search." left "Try" hanging).
        let sentence = 0;
        const perSentence = new Map<number, Map<number, string[]>>();
        for (const w of c.words) {
          const lines = perSentence.get(sentence) ?? new Map<number, string[]>();
          lines.set(w.line, [...(lines.get(w.line) ?? []), w.text]);
          perSentence.set(sentence, lines);
          if (/[.!?…]["»”)]*$/.test(w.text)) sentence += 1;
        }
        const lone: string[] = [];
        c.lines.forEach((line, i) => { if (c.lines.length > 1 && line.split(' ').length < 2) lone.push(`line ${i + 1} "${line}"`); });
        for (const [, lines] of perSentence) {
          if (lines.size < 2) continue;
          for (const [line, ws] of lines) if (ws.length < 2) lone.push(`"${ws[0]}" alone on line ${line + 1}`);
        }
        expect.soft(lone, `B4.6: no lone word in the ${at} sub-copy (${JSON.stringify(c.lines)})`).toEqual([]);
      }
    }
    test.info().annotations.push({ type: 'B4.6', description: summary.join(' | ') });
  });
}

// WO-r11 B4.7 [F3]: the drawer's sticky head doesn't move when the body scrolls (round 10: up 1px). Every sticky element
// in the drawer and the head's title, at rest, scrolled 240px and scrolled to the end; 1920 and 390 (touch).
function drawerHeadRects(page: Page) {
  return page.evaluate(() => {
    const dialog = Array.from(document.querySelectorAll('dialog[open]')).find(d => d.getClientRects().length > 0) as HTMLElement;
    const all = [dialog, ...(Array.from(dialog.querySelectorAll('*')) as HTMLElement[])];
    const scroller = all.find(el => /^(auto|scroll)$/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 4) ?? null;
    const sticky = all.filter(el => getComputedStyle(el).position === 'sticky' && el.getClientRects().length > 0);
    // The head: every sticky element and its boxed children (the sheet head's title, sub-line and chips where it is
    // sticky), plus the dialog head when it sits outside the scrolling body. A head that scrolls with the body by design
    // (phones: the sheet head is not sticky there) is not a sticky head.
    const marks = sticky.map((el, i) => ({ name: `sticky ${i} ${el.tagName.toLowerCase()}.${String(el.className).trim().split(/\s+/).join('.')}`, el }));
    sticky.forEach((el, i) => (Array.from(el.children) as HTMLElement[]).forEach((child, j) => { if (child.getClientRects().length) marks.push({ name: `sticky ${i} child ${j}`, el: child }); }));
    for (const sel of ['.af-modal-head', '.af-dialog-title']) {
      const el = dialog.querySelector(sel) as HTMLElement | null;
      if (el && el.getClientRects().length && (!scroller || !scroller.contains(el) || sticky.some(s => s.contains(el)))) marks.push({ name: sel, el });
    }
    return {
      scroller: scroller ? { scrollTop: scroller.scrollTop, max: scroller.scrollHeight - scroller.clientHeight } : null,
      sticky: sticky.length,
      rects: Object.fromEntries(marks.map(({ name, el }) => { const r = el.getBoundingClientRect(); return [name, [Math.round(r.top * 100) / 100, Math.round(r.bottom * 100) / 100]]; })),
    };
  });
}
async function scrollDrawer(page: Page, to: number | 'end') {
  await page.evaluate((to) => {
    const dialog = Array.from(document.querySelectorAll('dialog[open]')).find(d => d.getClientRects().length > 0) as HTMLElement;
    const all = [dialog, ...(Array.from(dialog.querySelectorAll('*')) as HTMLElement[])];
    const scroller = all.find(el => /^(auto|scroll)$/.test(getComputedStyle(el).overflowY) && el.scrollHeight > el.clientHeight + 4);
    if (scroller) scroller.scrollTop = to === 'end' ? scroller.scrollHeight : to;
  }, to);
  await page.waitForTimeout(250);
}
function longPayloadEntries() {
  const entries = auditEntries(12);
  entries[0] = {
    ...entries[0],
    action: 'action_approved',
    target_type: 'pending_action',
    target_id: '409',
    detail: 'Aligned jellyfin-ffmpeg8 8.1.3-1-trixie on nova.example.com and verified path parity across /mnt/media, /mnt/nvme-cache, and /mnt/backups. '.repeat(3),
    metadata: Object.fromEntries(Array.from({ length: 40 }, (_, i) => [`field_${i}`, `sha256:9f4a21c8e704b3d1a55e88c9012f3a187c0a42de99f18c74b0d62a3ef5591b82-${i}`])) as never,
  };
  return entries;
}
for (const size of [{ width: 1920, height: 1080, touch: false }, { width: 390, height: 844, touch: true }]) {
  test(`B4.7: the Audit drawer's sticky head stays put while the drawer body scrolls (${size.width}x${size.height}${size.touch ? ' touch' : ''})`, async ({ page }) => {
    await installConnectedMocks(page);
    if (size.touch) await page.addInitScript(() => window.localStorage.setItem('aetherflow-touch-mode', 'on'));
    await routeAudit(page, longPayloadEntries());
    await page.setViewportSize({ width: size.width, height: size.height });
    await page.goto('/?tab=audit');
    const row = page.getByRole('grid').first().getByRole('row').filter({ hasText: '409' }).first();
    await expect(row).toBeVisible();
    await row.getByRole('button').first().click();
    await expect(page.getByRole('dialog', { name: 'Audit event details' })).toBeVisible();
    await page.waitForTimeout(400);
    const rest = await drawerHeadRects(page);
    expect(rest.scroller, 'the drawer body scrolls').not.toBeNull();
    expect(rest.scroller!.max, 'the drawer body has more than 240px to scroll').toBeGreaterThan(240);
    expect(Object.keys(rest.rects).length, 'head marks found').toBeGreaterThanOrEqual(2);
    const summary = [`rest ${JSON.stringify(rest.rects)}`];
    for (const to of [240, 'end'] as const) {
      await scrollDrawer(page, to);
      const now = await drawerHeadRects(page);
      expect(now.scroller!.scrollTop, `the drawer body scrolled (${to})`).toBeGreaterThan(0);
      summary.push(`${to}: ${JSON.stringify(now.rects)}`);
      for (const [name, [top, bottom]] of Object.entries(rest.rects)) {
        const moved = now.rects[name];
        expect.soft(moved, `${name} still shown after scrolling ${to}`).toBeTruthy();
        if (!moved) continue;
        expect.soft(Math.abs(moved[0] - top), `B4.7: ${name} top moves ${(moved[0] - top).toFixed(2)}px when the body scrolls ${to}`).toBeLessThanOrEqual(0.25);
        expect.soft(Math.abs(moved[1] - bottom), `B4.7: ${name} bottom moves ${(moved[1] - bottom).toFixed(2)}px when the body scrolls ${to}`).toBeLessThanOrEqual(0.25);
      }
    }
    test.info().annotations.push({ type: 'B4.7', description: summary.join(' | ') });
  });
}

test('B4.7 / #23: the Users drawer\'s sticky head stays put while the drawer body scrolls (1280x500)', async ({ page }) => {
  await installConnectedMocks(page);
  await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: D47_USERS } }));
  await page.setViewportSize({ width: 1280, height: 500 });
  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid.getByRole('button', { name: 'Details · sam', exact: true })).toBeVisible();
  await grid.getByRole('button', { name: 'Details · sam', exact: true }).click();
  await expect(page.getByRole('dialog', { name: 'Manage user', exact: true })).toBeVisible();
  await page.waitForTimeout(400);
  const rest = await drawerHeadRects(page);
  expect(rest.scroller, 'the Users drawer body scrolls').not.toBeNull();
  expect(rest.scroller!.max, 'the Users drawer body has scrollable room').toBeGreaterThan(40);
  expect(rest.sticky, 'Users drawer keeps its sticky sheet head on desktop').toBeGreaterThan(0);
  const summary = [`rest ${JSON.stringify(rest.rects)}`];
  for (const to of [Math.min(240, Math.floor(rest.scroller!.max / 2)), 'end'] as const) {
    await scrollDrawer(page, to);
    const now = await drawerHeadRects(page);
    expect(now.scroller!.scrollTop, `the Users drawer body scrolled (${to})`).toBeGreaterThan(0);
    summary.push(`${to}: ${JSON.stringify(now.rects)}`);
    for (const [name, [top, bottom]] of Object.entries(rest.rects)) {
      const moved = now.rects[name];
      expect.soft(moved, `Users ${name} still shown after scrolling ${to}`).toBeTruthy();
      if (!moved) continue;
      expect.soft(Math.abs(moved[0] - top), `Users B4.7: ${name} top moves ${(moved[0] - top).toFixed(2)}px when the body scrolls ${to}`).toBeLessThanOrEqual(0.25);
      expect.soft(Math.abs(moved[1] - bottom), `Users B4.7: ${name} bottom moves ${(moved[1] - bottom).toFixed(2)}px when the body scrolls ${to}`).toBeLessThanOrEqual(0.25);
    }
  }
  test.info().annotations.push({ type: 'B4.7 Users', description: summary.join(' | ') });
});

// WO-r11 B4.8 [F4]: the focused Audit row's 2px ring keeps a 2px gap from the in-panel scrollbar (round 10: it ended at
// x 1864 and the thumb began at 1865). The gap is measured to the scroll port's right edge (where the scrollbar gutter
// starts), from the computed outline and from the screen (the rightmost accent pixel on the row).
for (const theme of ['dark', 'light'] as const) {
  test(`B4.8: the focused Audit row's ring keeps a 2px gap from the in-panel scrollbar at 1920, 1440 and 1280 (${theme})`, async ({ page }) => {
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await installConnectedMocks(page);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    await routeAudit(page, auditEntries(60));
    const summary: string[] = [];
    for (const size of [{ width: 1920, height: 1080 }, { width: 1440, height: 900 }, { width: 1280, height: 800 }]) {
      const at = `${theme} ${size.width}x${size.height}`;
      await page.setViewportSize(size);
      await page.goto('/?tab=audit');
      const grid = page.getByRole('grid').first();
      await expect(grid.locator('tbody tr').filter({ hasText: 'worker-1' }).first()).toBeVisible();
      await page.mouse.move(1, 1);
      await grid.focus();
      for (let i = 0; i < 3; i += 1) await page.keyboard.press('ArrowDown');
      await expect(grid.locator('tbody tr[aria-selected="true"]')).toHaveCount(1);
      await page.waitForTimeout(300);
      const m = await page.evaluate(() => {
        const g = document.querySelector('.af-audit .af-grid') as HTMLElement;
        const r = g.getBoundingClientRect();
        const portRight = r.left + g.clientLeft + g.clientWidth;
        const row = g.querySelector('tbody tr[aria-selected="true"]') as HTMLElement;
        const rr = row.getBoundingClientRect();
        let ringRight = -Infinity;
        for (const el of [row, ...(Array.from(row.children) as HTMLElement[])]) {
          const cs = getComputedStyle(el);
          if (cs.outlineStyle === 'none' || parseFloat(cs.outlineWidth) <= 0 || cs.display === 'none') continue;
          ringRight = Math.max(ringRight, el.getBoundingClientRect().right + (parseFloat(cs.outlineOffset) || 0) + parseFloat(cs.outlineWidth));
        }
        const probe = document.createElement('span');
        probe.style.color = 'var(--af-v2-accent)';
        (g.closest('[data-ui="v2"]') as HTMLElement).appendChild(probe);
        const accent = getComputedStyle(probe).color;
        probe.remove();
        return { portRight, scrollbar: g.offsetWidth - g.clientWidth - g.clientLeft * 2, ringRight, row: { top: rr.top, bottom: rr.bottom }, accent, scrolls: g.scrollHeight > g.clientHeight + 1 };
      });
      expect(m.scrolls, `the Audit list scrolls at ${at}`).toBe(true);
      const accent = parseRgb(m.accent);
      const x0 = Math.floor(m.portRight - 16);
      const y0 = Math.ceil(m.row.top + 4);
      const png = decodePng(await page.screenshot({ clip: { x: x0, y: y0, width: 16, height: Math.max(4, Math.floor(m.row.bottom - 4) - y0) } }));
      let inkRight = -1;
      for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) if (colourDistance(png.pixel(x, y), accent) < 60) inkRight = Math.max(inkRight, x0 + x + 1);
      const pixelGap = inkRight < 0 ? NaN : m.portRight - inkRight;
      const computedGap = Number.isFinite(m.ringRight) ? m.portRight - m.ringRight : NaN;
      summary.push(`${at}: port right ${m.portRight.toFixed(1)} (scrollbar ${m.scrollbar}px), ring right computed ${m.ringRight.toFixed(1)} / painted ${inkRight}, gap ${computedGap.toFixed(1)} / ${pixelGap.toFixed(1)}`);
      expect.soft(inkRight, `the focused row's accent ring is painted near the scrollbar at ${at}`).toBeGreaterThan(0);
      // With a scrollbar lane (classic scrollbars: Chromium here) the ring ends >= 2px before it. With overlay scrollbars
      // (no lane: Playwright's headless Firefox) there is no lane to keep clear of; the ring must still be painted whole
      // inside the scroll port (not clipped at its edge).
      const minGap = m.scrollbar > 0 ? 2 - 0.5 : 0;
      expect.soft(pixelGap, `B4.8: painted ring ends ${pixelGap.toFixed(1)}px from the scrollbar (lane ${m.scrollbar}px) at ${at}`).toBeGreaterThanOrEqual(minGap);
      if (Number.isFinite(computedGap)) expect.soft(computedGap, `B4.8: the ring's outline ends ${computedGap.toFixed(1)}px from the scrollbar (lane ${m.scrollbar}px) at ${at}`).toBeGreaterThanOrEqual(minGap);
    }
    test.info().annotations.push({ type: 'B4.8', description: summary.join(' | ') });
  });
}

// WO-r11 B4.9 [INT]: every Category label fits wherever the Category column shows (round 10: Chromium cut "Peer
// transcode" at 1920 in every locale). The list of known categories is read from audit.rs (`AUDIT_KNOWN_CATEGORIES`) when
// B4's list exists; until then the backend's literal `target_type` values (and the fixtures'). Six locales, both sidebars,
// widths from 1440 to 2560: checked at every width where the column shows.
const B49_FALLBACK_CATEGORIES = [
  'account_storage', 'action_gate', 'backup', 'blueprint', 'engine', 'network', 'oidc_client', 'outline_key', 'package',
  'peer_export', 'peer_grant', 'peer_link', 'peer_listener', 'peer_mount', 'peer_pairing', 'peer_pairing_attempt',
  'peer_pairing_window', 'peer_transcode', 'pending_action', 'plugin', 'service', 'streaming_demo', 'streaming_history_audit',
  'streaming_import_checkpoints', 'streaming_scheduled_task', 'streaming_server', 'streaming_session',
  'streaming_tracking_policies', 'streaming_user_links', 'user', 'quota', 'storage', 'cluster', 'auth',
];
// B4's list when it exists, joined with the backend literals found here (so a category missing from B4's list is still
// measured).
const B49_CATEGORIES = (() => {
  let known: string[] = [];
  try { known = rustStrArray(AUDIT_RS_SOURCE, 'AUDIT_KNOWN_CATEGORIES'); } catch { known = []; }
  return Array.from(new Set([...known, ...B49_FALLBACK_CATEGORIES]));
})();
for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`B4.9: every known Category label fits the Category column wherever it shows, both sidebars, 1440 to 2560 (${lang})`, async ({ page }) => {
    test.setTimeout(240_000);
    expect(B49_CATEGORIES, 'B4.9: the known categories include "peer_transcode"').toContain('peer_transcode');
    await installConnectedMocks(page);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    await page.addInitScript(() => window.localStorage.setItem('aetherflow-sidebar-pinned', 'true'));
    const entries = B49_CATEGORIES.map((category, index) => ({
      ...auditEntries(1)[0],
      id: 8000 - index,
      action: 'service_restarted',
      target_type: category,
      target_id: `target-${index + 1}`,
      ip_address: `198.51.100.${10 + index}`,
      created_at: new Date(Date.UTC(2026, 11, 3, 22, 59 - index, 0)).toISOString(),
    }));
    await routeAudit(page, entries);
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=audit');
    const scroller = page.locator('.af-audit .af-grid').first();
    await expect(page.getByRole('grid').first().locator('tbody tr').filter({ hasText: 'target-1' }).first()).toBeVisible();
    const problems: string[] = [];
    const summary: string[] = [];
    let shownAt1920 = false;
    for (const size of [{ width: 2560, height: 1440 }, { width: 1920, height: 1080 }, { width: 1680, height: 1050 }, { width: 1600, height: 900 }, { width: 1536, height: 864 }, { width: 1440, height: 900 }]) {
      for (const expanded of [true, false]) {
        const at = `${lang} ${size.width}x${size.height} sidebar ${expanded ? 'expanded' : 'collapsed'}`;
        await page.setViewportSize(size);
        await setSidebar(page, expanded);
        await page.waitForTimeout(300);
        const col = await page.evaluate(() => {
          const ths = Array.from(document.querySelectorAll('.af-audit .af-grid thead th')) as HTMLElement[];
          // Column 4 of audit_columns(): Timestamp, Actor, Action, Category, Target, Detail, IP address.
          const th = ths[3];
          const i = th && getComputedStyle(th).display !== 'none' && th.getClientRects().length > 0 ? 3 : -1;
          return { index: i, width: i >= 0 ? th.getBoundingClientRect().width : 0, heads: ths.length };
        });
        if (col.index < 0) { summary.push(`${at}: hidden`); continue; }
        if (size.width === 1920) shownAt1920 = true;
        const seen = new Map<string, { text: string; fits: boolean; detail: string }>();
        await scroller.evaluate(el => { el.scrollTop = 0; });
        for (let pass = 0; pass < 20; pass += 1) {
          await page.waitForTimeout(120);
          const batch = await page.evaluate((index) => {
            const grid = document.querySelector('.af-audit .af-grid') as HTMLElement;
            const g = grid.getBoundingClientRect();
            const head = (grid.querySelector('thead') as HTMLElement).getBoundingClientRect().bottom;
            const portBottom = g.top + grid.clientTop + grid.clientHeight;
            const out: Array<{ target: string; text: string; fits: boolean; detail: string }> = [];
            for (const row of Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')) as HTMLElement[]) {
              const r = row.getBoundingClientRect();
              if (r.top < head - 0.5 || r.bottom > portBottom + 0.5) continue;
              const cells = Array.from(row.children) as HTMLElement[];
              const cell = cells[index];
              const target = (cells[index + 1]?.textContent || '').trim();
              const cs = getComputedStyle(cell);
              const cr = cell.getBoundingClientRect();
              const left = cr.left + (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.borderLeftWidth) || 0) - 0.5;
              const right = cr.right - (parseFloat(cs.paddingRight) || 0) - (parseFloat(cs.borderRightWidth) || 0) + 0.5;
              let inside = true;
              let text = '';
              const walker = document.createTreeWalker(cell, NodeFilter.SHOW_TEXT);
              for (let node = walker.nextNode(); node; node = walker.nextNode()) {
                if (!(node.textContent || '').trim() || node.parentElement?.closest('.sr-only')) continue;
                text += (node.textContent || '').trim();
                const range = document.createRange();
                range.selectNodeContents(node);
                for (const b of Array.from(range.getClientRects())) if (b.width > 0 && (b.left < left || b.right > right)) inside = false;
              }
              // Ellipsis or clipping: any element inside the cell whose content overflows its box.
              const clipped = (Array.from(cell.querySelectorAll('*')) as HTMLElement[]).concat(cell)
                .filter(el => el.scrollWidth > el.clientWidth + 0.5 && el.clientWidth > 0 && getComputedStyle(el).overflowX !== 'visible')
                .map(el => `${el.tagName.toLowerCase()} ${el.scrollWidth}>${el.clientWidth}`);
              out.push({ target, text, fits: inside && clipped.length === 0, detail: `content ${left.toFixed(1)}–${right.toFixed(1)} ${clipped.join(' ')}` });
            }
            return out;
          }, col.index);
          for (const b of batch) seen.set(b.target, b);
          const done = await scroller.evaluate(el => { const before = el.scrollTop; el.scrollTop += Math.max(44, el.clientHeight - 88); return el.scrollTop === before; });
          if (done) break;
        }
        expect.soft(seen.size, `every category row reached at ${at}`).toBe(B49_CATEGORIES.length);
        const cut = Array.from(seen.values()).filter(v => !v.fits);
        summary.push(`${at}: Category ${col.width.toFixed(0)}px, ${seen.size} rows, ${cut.length} cut`);
        for (const c of cut) problems.push(`${at}: "${c.text}" (${c.detail})`);
      }
    }
    expect(shownAt1920, 'the Category column shows at 1920').toBe(true);
    test.info().annotations.push({ type: 'B4.9', description: summary.join(' | ') });
    expect(problems, `B4.9: Category labels cut (${lang})`).toEqual([]);
  });
}

// WO-r11 B4.10 [SA6]: an open "More filters" (aria-expanded="true") takes the same fill as the Quotas expanded-row
// triggers ("Edit limit" open), and differs from its closed fill. Both themes, pointer away.
for (const theme of ['dark', 'light'] as const) {
  test(`B4.10: the open "More filters" button has the Quotas expanded-trigger fill (${theme})`, async ({ page }) => {
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await installConnectedMocks(page);
    await routeAudit(page, auditEntries(12));
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
    await page.setViewportSize({ width: 1920, height: 1080 });
    await page.goto('/?tab=quotas');
    const editLimit = page.locator('[data-quota-row="true"]').first().getByRole('button', { name: 'Edit limit', exact: true });
    await editLimit.click();
    await expect(editLimit).toHaveAttribute('aria-expanded', 'true');
    await page.mouse.move(1, 1);
    await editLimit.blur();
    await page.waitForTimeout(250);
    const quotasOpen = await editLimit.evaluate(el => getComputedStyle(el).backgroundColor);
    await page.goto('/?tab=audit');
    const more = page.getByRole('button', { name: /^More filters/ });
    await expect(more).toHaveAttribute('aria-expanded', 'false');
    await page.mouse.move(1, 1);
    await page.waitForTimeout(250);
    const closed = await more.evaluate(el => getComputedStyle(el).backgroundColor);
    await more.click();
    await expect(more).toHaveAttribute('aria-expanded', 'true');
    await page.mouse.move(1, 1);
    await page.waitForTimeout(250);
    const open = await more.evaluate(el => getComputedStyle(el).backgroundColor);
    test.info().annotations.push({ type: 'B4.10', description: `${theme}: closed ${closed}, open ${open}, Quotas Edit limit open ${quotasOpen}` });
    expect.soft(open, `B4.10: the open More filters fill equals the Quotas expanded-trigger fill (${theme})`).toBe(quotasOpen);
    expect.soft(open, `B4.10: the open More filters fill differs from its closed fill (${theme})`).not.toBe(closed);
  });
}

// WO-r11 B123.1 [F1][SB5]: the Quotas "More actions" menu reads as a layer. Right-aligned to its trigger with a
// min-width (so "Scan disk" no longer lines up with the rows' "Edit limit" labels), at least 6px from any neighbouring
// row's text or icons, opening down (a middle row) or up (the last row); in dark its fill differs measurably from both the
// plain and the hovered row fill (read from the screen: the dominant colour of each box).
function d123Quotas(count: number) {
  return Array.from({ length: count }, (_, i) => ({
    user_id: 10 + i,
    username: `tenant-${String(i + 1).padStart(2, '0')}`,
    quota_bytes: 2 * 1024 ** 4,
    used_bytes: (i % 5 + 1) * 200 * 1024 ** 3,
    configured: true,
    status: 'active',
    source: 'runner',
  }));
}
async function dominantColour(page: Page, box: { x: number; y: number; width: number; height: number }) {
  const clip = { x: Math.ceil(box.x + 2), y: Math.ceil(box.y + 2), width: Math.max(2, Math.floor(box.width - 4)), height: Math.max(2, Math.floor(box.height - 4)) };
  const png = decodePng(await page.screenshot({ clip }));
  const counts = new Map<string, number>();
  for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) {
    const key = png.pixel(x, y).join(',');
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const [best] = Array.from(counts).sort((a, b) => b[1] - a[1])[0];
  return best.split(',').map(Number);
}
for (const theme of ['dark', 'light'] as const) {
  test(`B123.1: the Quotas row menu is right-aligned to its trigger with a min-width, 6px clear of neighbouring rows, and (dark) a fill unlike the plain and hovered rows (${theme})`, async ({ page }) => {
    test.setTimeout(150_000);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await installConnectedMocks(page);
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: d123Quotas(25) } }));
    const rows = page.locator('[data-quota-row="true"]');
    const summary: string[] = [];
    for (const size of [{ width: 1920, height: 1080 }, { width: 1440, height: 900 }, { width: 1280, height: 800 }]) {
      await page.setViewportSize(size);
      await page.goto('/?tab=quotas');
      await expect(rows).toHaveCount(25);
      for (const which of ['middle', 'last'] as const) {
        const name = which === 'middle' ? 'tenant-03' : 'tenant-25';
        const at = `${theme} ${size.width}x${size.height} ${which} row`;
        const row = rows.filter({ has: page.getByRole('heading', { name: new RegExp(`^${name} · #\\d+$`) }) });
        await page.evaluate((where) => {
          const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
          main.scrollTop = where === 'last' ? main.scrollHeight : 0;
        }, which);
        const trigger = row.getByRole('button', { name: `More actions for ${name}`, exact: true });
        await trigger.scrollIntoViewIfNeeded();
        await trigger.click();
        await expect(trigger).toHaveAttribute('aria-expanded', 'true');
        const menu = page.getByRole('menu', { name: `More actions for ${name}`, exact: true });
        await expect(menu).toBeVisible();
        await page.mouse.move(1, 1);
        await page.waitForTimeout(250);
        const m = await page.evaluate((name) => {
          const menuEl = Array.from(document.querySelectorAll('[role="menu"]')).find(el => el.getClientRects().length > 0) as HTMLElement;
          const mr = menuEl.getBoundingClientRect();
          const rowsEl = (Array.from(document.querySelectorAll('[data-quota-row="true"]')) as HTMLElement[]);
          const own = rowsEl.find(r => (r.querySelector('h3')?.textContent || '').includes(name))!;
          const trig = Array.from(own.querySelectorAll('button')).find(b => b.getAttribute('aria-label') === `More actions for ${name}`)!.getBoundingClientRect();
          const textLeft = (root: Element, match: RegExp) => {
            const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
            for (let node = walker.nextNode(); node; node = walker.nextNode()) {
              if (!match.test((node.textContent || '').trim())) continue;
              const range = document.createRange();
              range.selectNodeContents(node);
              const r = Array.from(range.getClientRects()).find(b => b.width > 0);
              if (r) return r.left;
            }
            return null;
          };
          const scanLeft = textLeft(menuEl, /^Scan disk$/);
          const editLefts = rowsEl.map(r => textLeft(r, /^Edit limit$/)).filter((x): x is number => x !== null);
          // Ink of neighbouring rows (every row but the trigger's): text boxes and icons that share x with the menu.
          let nearest = Infinity;
          let overlap = '';
          const cands: Array<{ x: number; y: number; width: number; height: number; below: boolean; kind: 'text' | 'icon' }> = [];
          for (const r of rowsEl) {
            if (r === own) continue;
            const boxes: Array<DOMRect & { kind?: 'text' | 'icon' }> = [];
            const walker = document.createTreeWalker(r, NodeFilter.SHOW_TEXT);
            for (let node = walker.nextNode(); node; node = walker.nextNode()) {
              if (!(node.textContent || '').trim() || node.parentElement?.closest('.sr-only')) continue;
              const range = document.createRange();
              range.selectNodeContents(node);
              boxes.push(...Array.from(range.getClientRects()).filter(b => b.width > 0).map(b => Object.assign(b, { kind: 'text' as const })));
            }
            for (const svg of Array.from(r.querySelectorAll('svg'))) boxes.push(Object.assign(svg.getBoundingClientRect(), { kind: 'icon' as const }));
            for (const b of boxes) {
              if (b.right <= mr.left || b.left >= mr.right || b.height === 0) continue;
              const gap = b.top >= mr.bottom ? b.top - mr.bottom : b.bottom <= mr.top ? mr.top - b.bottom : -1;
              if (gap < nearest) { nearest = gap; overlap = `${b.left.toFixed(1)},${b.top.toFixed(1)}–${b.right.toFixed(1)},${b.bottom.toFixed(1)}`; }
              // Boxes near the menu: their glyph ink is measured from the screen with the menu closed.
              if (gap >= 0 && gap < 16) {
                const left = Math.max(b.left, mr.left);
                const right = Math.min(b.right, mr.right);
                if (right - left >= 1) cands.push({ x: left, y: b.top, width: right - left, height: b.height, below: b.top >= mr.bottom, kind: b.kind ?? 'text' });
              }
            }
          }
          const plainRow = rowsEl.find(r => r !== own && (() => { const b = r.getBoundingClientRect(); return b.top > 0 && b.bottom < window.innerHeight && (b.bottom < mr.top - 8 || b.top > mr.bottom + 8); })());
          const pb = plainRow?.getBoundingClientRect();
          return {
            menu: { left: mr.left, right: mr.right, top: mr.top, bottom: mr.bottom, width: mr.width, minWidth: getComputedStyle(menuEl).minWidth },
            trigger: { left: trig.left, right: trig.right, top: trig.top, bottom: trig.bottom },
            scanLeft, editLefts, nearest, overlap, cands,
            plainRow: pb ? { x: pb.left, y: pb.top, width: pb.width, height: pb.height, name: plainRow!.querySelector('h3')?.textContent || '' } : null,
          };
        }, name);
        const opens = m.menu.top >= m.trigger.bottom - 0.5 ? 'below' : 'above';
        summary.push(`${at}: opens ${opens}, menu ${m.menu.left.toFixed(1)}–${m.menu.right.toFixed(1)} (w ${m.menu.width.toFixed(1)}, min ${m.menu.minWidth}), trigger right ${m.trigger.right.toFixed(1)}, Scan disk x ${m.scanLeft?.toFixed(1)}, Edit limit x ${Array.from(new Set(m.editLefts.map(x => x.toFixed(1)))).join('/')}, nearest neighbour ink ${m.nearest.toFixed(1)}px`);
        expect.soft(opens, `the ${at} menu opens ${which === 'last' ? 'above' : 'below'}`).toBe(which === 'last' ? 'above' : 'below');
        expect.soft(Math.abs(m.menu.right - m.trigger.right), `B123.1: the menu's right edge (${m.menu.right.toFixed(1)}) is aligned to its trigger's (${m.trigger.right.toFixed(1)}) at ${at}`).toBeLessThanOrEqual(0.5);
        expect.soft(parseFloat(m.menu.minWidth) || 0, `B123.1: the menu has a min-width (${m.menu.minWidth}) at ${at}`).toBeGreaterThan(0);
        expect.soft(m.scanLeft, `"Scan disk" found at ${at}`).not.toBeNull();
        // Round 10 (F1): 3px apart (x 1762 / 1765) read as one column; "no longer lines up" = at least 8px apart.
        const aligned = m.editLefts.filter(x => m.scanLeft !== null && Math.abs(x - m.scanLeft) < 8);
        expect.soft(aligned, `B123.1: "Scan disk" (x ${m.scanLeft?.toFixed(1)}) does not line up with an "Edit limit" label at ${at}`).toEqual([]);
        // Text and icon boxes never overlap the menu; the 6px is measured to their glyph ink (as the reviewers measured:
        // round 10 "the next label starts y 643" under a menu ending at 640), read with the menu closed.
        expect.soft(m.nearest, `B123.1: the menu covers no neighbouring row's text or icon box (${m.nearest.toFixed(1)}px, ${m.overlap}) at ${at}`).toBeGreaterThanOrEqual(0);
        const menuGeo = (await menu.boundingBox())!;
        if (theme === 'dark' && m.plainRow) {
          const menuBox = await menu.boundingBox();
          const menuFill = await dominantColour(page, menuBox!);
          const plainFill = await dominantColour(page, m.plainRow);
          await page.mouse.move(m.plainRow.x + m.plainRow.width / 2, m.plainRow.y + m.plainRow.height / 2);
          await page.waitForTimeout(250);
          const hoverFill = await dominantColour(page, m.plainRow);
          await page.mouse.move(1, 1);
          const menuVsPlain = colourDistance(menuFill, plainFill);
          const menuVsHover = colourDistance(menuFill, hoverFill);
          summary.push(`${at} fills: menu rgb(${menuFill}) plain rgb(${plainFill}) hover rgb(${hoverFill}); Δ ${menuVsPlain} / ${menuVsHover}; contrast ${contrastRatio(menuFill, plainFill).toFixed(3)} / ${contrastRatio(menuFill, hoverFill).toFixed(3)}`);
          expect.soft(menuVsPlain, `B123.1: the dark menu fill rgb(${menuFill}) differs from the plain row fill rgb(${plainFill}) at ${at}`).toBeGreaterThanOrEqual(6);
          expect.soft(menuVsHover, `B123.1: the dark menu fill rgb(${menuFill}) differs from the hovered row fill rgb(${hoverFill}) at ${at}`).toBeGreaterThanOrEqual(6);
        }
        await page.keyboard.press('Escape');
        await expect(trigger).toHaveAttribute('aria-expanded', 'false');
        await page.mouse.move(1, 1);
        await page.waitForTimeout(200);
        let inkGap = Infinity;
        let iconGap = Infinity;
        for (const c of m.cands) {
          const clip = { x: Math.floor(c.x), y: Math.floor(c.y), width: Math.max(1, Math.ceil(c.x + c.width) - Math.floor(c.x)), height: Math.max(1, Math.ceil(c.y + c.height) - Math.floor(c.y)) };
          const png = decodePng(await page.screenshot({ clip }));
          const k = png.height / clip.height;
          const counts = new Map<string, number>();
          for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) { const key = png.pixel(x, y).join(','); counts.set(key, (counts.get(key) ?? 0) + 1); }
          const bg = Array.from(counts).sort((a, b) => b[1] - a[1])[0][0].split(',').map(Number);
          const inked: number[] = [];
          for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) if (colourDistance(png.pixel(x, y), bg) > 60) { inked.push(y); break; }
          if (!inked.length) continue;
          const inkTop = clip.y + Math.min(...inked) / k;
          const inkBottom = clip.y + (Math.max(...inked) + 1) / k;
          const g = c.below ? inkTop - (menuGeo.y + menuGeo.height) : menuGeo.y - inkBottom;
          if (c.kind === 'text') inkGap = Math.min(inkGap, g); else iconGap = Math.min(iconGap, g);
        }
        summary.push(`${at}: text ink gap ${inkGap.toFixed(1)}px, icon ink gap ${iconGap.toFixed(1)}px (${m.cands.length} boxes within 16px)`);
        // WO-r11 B123.1: "at least 6px between the menu and any neighbouring row's text" (icons: reported, and never covered).
        expect.soft(inkGap, `B123.1: the menu sits at least 6px from neighbouring rows' text ink (${inkGap.toFixed(1)}px) at ${at}`).toBeGreaterThanOrEqual(6 - 0.5);
      }
    }
    test.info().annotations.push({ type: 'B123.1', description: summary.join(' | ') });
  });
}

// WO-r11 B123.4 [SB1]: the Quotas avatar initial is optically centred in its circle (round 10: about 2px high at 24px,
// 1px on phones). Read from the screen at 4x: the ink box of the glyph (pixels at least half as far from the circle's
// fill as the strongest glyph pixel) is centred on the circle within 0.5px, both axes; desktop (24px) and 390 touch.
test.describe('B123.4 avatar centring (4x screenshots)', () => {
  test.use({ deviceScaleFactor: 4 });
  for (const theme of ['dark', 'light'] as const) {
    test(`B123.4: the Quotas avatar initial is centred within 0.5px at 1920 and 390 (${theme})`, async ({ page }) => {
      await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
      await installConnectedMocks(page);
      await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: B1235_QUOTAS } }));
      const summary: string[] = [];
      for (const size of [{ width: 1920, height: 1080, touch: false }, { width: 390, height: 844, touch: true }]) {
        await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
        await page.setViewportSize({ width: size.width, height: size.height });
        await page.goto('/?tab=quotas');
        await expect(page.locator('[data-quota-row="true"]')).toHaveCount(B1235_QUOTAS.length);
        await page.mouse.move(1, 1);
        await page.waitForTimeout(300);
        const avatars = page.locator('[data-quota-row="true"] .af-v2-avatar').filter({ visible: true });
        const n = await avatars.count();
        expect(n, `avatars shown at ${size.width}`).toBeGreaterThanOrEqual(3);
        for (let i = 0; i < Math.min(n, 4); i += 1) {
          const avatar = avatars.nth(i);
          await avatar.scrollIntoViewIfNeeded();
          const box = (await avatar.boundingBox())!;
          const letter = ((await avatar.textContent()) || '').trim();
          // A clip 3px larger than the box: the circle is found from its own pixels (not assumed to be the box).
          const clip = { x: box.x - 3, y: box.y - 3, width: box.width + 6, height: box.height + 6 };
          const shot = await page.screenshot({ clip });
          if (process.env.B5_DEBUG_DIR) (await import('node:fs')).writeFileSync(`${process.env.B5_DEBUG_DIR}/avatar-${test.info().project.name}-${theme}-${size.width}-${i}.png`, shot);
          const png = decodePng(shot);
          const s = png.width / clip.width;
          const out = png.pixel(0, 0);
          const fill = png.pixel(Math.round(png.width / 2), Math.round((3 + 2.5) * s));
          const full = colourDistance(fill, out) || 1;
          // Circle: rows / columns whose coverage (distance from the outside colour, relative to the fill's) passes 50%.
          let [c0x, c0y, c1x, c1y] = [Infinity, Infinity, -Infinity, -Infinity];
          for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) {
            if (colourDistance(png.pixel(x, y), out) / full < 0.5) continue;
            c0x = Math.min(c0x, x); c0y = Math.min(c0y, y); c1x = Math.max(c1x, x + 1); c1y = Math.max(c1y, y + 1);
          }
          const cx = (c0x + c1x) / 2;
          const cy = (c0y + c1y) / 2;
          const radius = Math.min(c1x - c0x, c1y - c0y) / 2;
          let max = 0;
          for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) {
            if (Math.hypot(x + 0.5 - cx, y + 0.5 - cy) > radius - 1.5 * s) continue;
            max = Math.max(max, colourDistance(png.pixel(x, y), fill));
          }
          // Glyph ink: pixels inside the circle at least half as far from the fill as the strongest glyph pixel.
          let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
          for (let y = 0; y < png.height; y += 1) for (let x = 0; x < png.width; x += 1) {
            if (Math.hypot(x + 0.5 - cx, y + 0.5 - cy) > radius - 1.5 * s) continue;
            if (colourDistance(png.pixel(x, y), fill) < max / 2) continue;
            x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x + 1); y1 = Math.max(y1, y + 1);
          }
          const dx = ((x0 + x1) / 2 - cx) / s;
          const dy = ((y0 + y1) / 2 - cy) / s;
          const at = `${theme} ${size.width} avatar ${i + 1} "${letter}" (${box.width.toFixed(1)}px)`;
          summary.push(`${at}: circle ${(c0y / s - 3).toFixed(2)}–${(c1y / s - 3).toFixed(2)}, glyph ${(x0 / s - 3).toFixed(2)}–${(x1 / s - 3).toFixed(2)} × ${(y0 / s - 3).toFixed(2)}–${(y1 / s - 3).toFixed(2)}, off-centre dx ${dx.toFixed(2)} dy ${dy.toFixed(2)}`);
          expect.soft(max, `a glyph is painted in ${at}`).toBeGreaterThan(60);
          expect.soft(Math.abs(dy), `B123.4: the initial in ${at} is ${dy.toFixed(2)}px off the circle's vertical centre`).toBeLessThanOrEqual(0.5);
          expect.soft(Math.abs(dx), `B123.4: the initial in ${at} is ${dx.toFixed(2)}px off the circle's horizontal centre`).toBeLessThanOrEqual(0.5);
        }
      }
      test.info().annotations.push({ type: 'B123.4', description: summary.join(' | ') });
    });
  }
});
