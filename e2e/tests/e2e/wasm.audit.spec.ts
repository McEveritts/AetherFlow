import { expect, test, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { inflateSync } from 'node:zlib';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { routeLockedPeer } from './support/lockedPeer';

// Round 5 (WO-r5) Audit Trail behaviour: D26 (filters never vanish under the user) and D27 (the grid survives
// empty results). Layout and fit (D25, D29) live in wasm.admin-fit.spec.ts, which launches with real scrollbars.

const ACTORS = ['maya', 'system', 'zeta-ops', 'alex', 'flowai', 'remote-admin-ops'];

function auditEntries(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    id: 5000 - index,
    username: ACTORS[index % ACTORS.length],
    action: index % 3 === 0 ? 'service_restarted' : index % 3 === 1 ? 'user_login' : 'peer_grant_updated',
    target_type: 'service',
    target_id: `worker-${index + 1}`,
    detail: `Completed scheduled verification pass ${index + 1} across cluster workers.`,
    ip_address: `198.51.100.${10 + index}`,
    severity: index % 5 === 0 ? 'warning' : 'info',
    created_at: new Date(Date.UTC(2026, 11, 3, 12, 59 - index, 0)).toISOString(),
  }));
}

type UnfilteredMode = 'ok' | 'hold-then-ok' | 'hold-then-fail';

async function installAuditRoutes(page: Page, entries: ReturnType<typeof auditEntries>) {
  const state = {
    mode: 'ok' as UnfilteredMode,
    held: 0,
    release: null as null | (() => void),
  };
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, async route => {
    const url = new URL(route.request().url());
    const serverFiltered = Boolean(url.searchParams.get('username') || url.searchParams.get('action'));
    if (serverFiltered) {
      // The server matches actor and action exactly, so a partly typed name returns nothing.
      await route.fulfill({ json: { total: 0, entries: [] } });
      return;
    }
    const mode = state.mode;
    if (mode !== 'ok') {
      state.held += 1;
      await new Promise<void>(resolve => { state.release = resolve; });
    }
    if (mode === 'hold-then-fail') {
      await route.fulfill({ status: 500, json: { error: 'Audit log unavailable' } });
      return;
    }
    await route.fulfill({ json: { total: entries.length, entries } });
  });
  return state;
}

for (const field of [
  { name: 'Actor', id: 'af-audit-actor' },
  { name: 'Action', id: 'af-audit-action' },
] as const) {
  for (const mode of ['hold-then-ok', 'hold-then-fail'] as const) {
    const outcome = mode === 'hold-then-ok' ? 'a delayed' : 'a delayed and failing';
    test(`D26: clearing a no-match ${field.name} filter keeps the same focused input and the toolbar through ${outcome} unfiltered reload`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      const entries = auditEntries(12);
      const routes = await installAuditRoutes(page, entries);

      await page.goto('/?tab=audit');
      const grid = page.getByRole('grid').first();
      await expect(grid.getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();

      await page.getByRole('button', { name: /^More filters/ }).click();
      const input = page.locator(`#${field.id}`);
      await expect(input).toBeVisible();
      await input.click();
      await input.pressSequentially('zz');
      const empty = page.locator('.af-audit .af-empty');
      await expect(empty).toContainText('No matching events');
      await expect(input).toBeFocused();

      // Watch every DOM mutation from here on: the toolbar, the filters panel and the input node must never leave,
      // focus must stay on that node, and the panel must never claim "Nothing to show yet" (events exist).
      const inputHandle = await input.elementHandle();
      await page.evaluate((el) => {
        const w = { toolbarGone: false, panelGone: false, inputGone: false, focusLost: false, noRowsShown: false, samples: 0 };
        (window as unknown as { __d26: typeof w }).__d26 = w;
        const check = () => {
          w.samples += 1;
          if (!document.querySelector('.af-audit .af-v2-toolbar')) w.toolbarGone = true;
          if (!document.querySelector('#af-audit-more-filters')) w.panelGone = true;
          if (!el!.isConnected) w.inputGone = true;
          if (document.activeElement !== el) w.focusLost = true;
          const emptyEl = document.querySelector('.af-audit .af-empty');
          if (emptyEl && (emptyEl.textContent || '').includes('Nothing to show yet')) w.noRowsShown = true;
        };
        new MutationObserver(check).observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true });
        check();
      }, inputHandle);

      routes.mode = mode;
      await page.keyboard.press('ControlOrMeta+a');
      await page.keyboard.press('Backspace');
      await expect(input).toHaveValue('');
      await expect.poll(() => routes.held, { message: 'the unfiltered request is in flight' }).toBeGreaterThan(0);
      // Let the page react to the cleared filter while the response is held.
      await page.waitForTimeout(400);
      const during = await page.evaluate(() => (window as unknown as { __d26: Record<string, unknown> }).__d26);
      expect(during, 'while the unfiltered reload is in flight').toMatchObject({
        toolbarGone: false, panelGone: false, inputGone: false, focusLost: false, noRowsShown: false,
      });
      await expect(page.locator('.af-audit .af-v2-toolbar')).toHaveCount(1);

      routes.mode = 'ok';
      routes.release?.();
      if (mode === 'hold-then-ok') {
        await expect(grid.getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();
      } else {
        await expect(page.locator('.af-audit [role="alert"]')).toBeVisible();
      }
      const after = await page.evaluate((el) => ({
        watch: (window as unknown as { __d26: Record<string, unknown> }).__d26,
        connected: el!.isConnected,
        focused: document.activeElement === el,
        toolbars: document.querySelectorAll('.af-audit .af-v2-toolbar').length,
      }), inputHandle);
      expect(after.watch, `after the unfiltered reload ${mode === 'hold-then-ok' ? 'lands' : 'fails'}`).toMatchObject({
        toolbarGone: false, panelGone: false, inputGone: false, focusLost: false, noRowsShown: false,
      });
      expect(after.connected, 'the same input node is still connected').toBe(true);
      expect(after.focused, 'the same input node still has focus').toBe(true);
      expect(after.toolbars, 'toolbar mounted').toBe(1);
      if (mode === 'hold-then-fail') {
        await expect(empty, 'a failed reload never claims there are no events').not.toContainText('Nothing to show yet');
      }

      // Typing goes to the same field, and the filtered request is sent again.
      await page.keyboard.type('q');
      await expect(input).toHaveValue('q');
    });
  }
}

test('D27: sort, keyboard cursor and scroll position survive a no-match search and come back when it is cleared', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await installAuditRoutes(page, auditEntries(40));

  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  const scroller = page.locator('.af-audit .af-grid').first();

  // Sort by Actor (ascending).
  const actorHeader = grid.locator('thead th').filter({ hasText: 'Actor' });
  await actorHeader.getByRole('button').click();
  await expect(actorHeader).toHaveAttribute('aria-sort', 'ascending');
  const actorOrder = () => grid.locator('tbody tr:not([data-grid-spacer="true"]) td:nth-child(2)').allInnerTexts();
  await expect.poll(async () => (await actorOrder())[0]).toBe('alex');

  // Keyboard cursor on the third row, then scroll the grid.
  await grid.focus();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  const cursorRow = grid.locator('tbody tr[aria-selected="true"]');
  await expect(cursorRow).toHaveCount(1);
  const cursorText = (await cursorRow.innerText()).trim();
  await scroller.evaluate(el => { el.scrollTop = 132; });
  await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
  const before = {
    order: await actorOrder(),
    scrollTop: await scroller.evaluate(el => el.scrollTop),
  };
  const gridHandle = await grid.elementHandle();

  const search = page.locator('.af-audit input[type="search"]').first();
  await search.fill('zzzz-no-match');
  await expect(page.locator('.af-audit .af-empty')).toContainText('No matching events');
  expect(await gridHandle!.evaluate(el => el.isConnected), 'the DataGrid stays mounted through the no-match state').toBe(true);
  await expect(grid, 'the grid is hidden while nothing matches').toBeHidden();

  await search.fill('');
  await expect(grid).toBeVisible();
  expect(await gridHandle!.evaluate(el => el.isConnected), 'the same DataGrid node comes back').toBe(true);
  await expect(actorHeader, 'still sorted by Actor').toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(actorOrder, { message: 'same Actor order as before the no-match search' }).toEqual(before.order);
  await expect(cursorRow).toHaveCount(1);
  expect((await cursorRow.innerText()).trim(), 'keyboard cursor on the same row').toBe(cursorText);
  const scrollTopAfter = await scroller.evaluate(el => el.scrollTop);
  expect(Math.abs(scrollTopAfter - before.scrollTop), `scroll position kept (${before.scrollTop} → ${scrollTopAfter})`).toBeLessThanOrEqual(1);
});

test('D30: Audit names the peer in its permission sentence when the peer is reachable without the read grant', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await routeLockedPeer(page);
  await installAuditRoutes(page, auditEntries(5));

  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  const switcher = page.getByTestId('server-switcher');
  await expect(switcher).toBeVisible();
  await switcher.selectOption('peer-locked');
  const callout = page.locator('.af-audit .af-v2-callout[data-tone="warn"]');
  await expect(callout).toBeVisible();
  await expect(callout).toContainText("You don't have permission to view the audit trail on locked.example.com.");
  await expect(page.locator('.af-audit .af-v2-toolbar')).toHaveCount(0);
});

// ---------------------------------------------------------------------------------------------------------------
// Round 6 (WO-r6): D31 (the Category / Severity selects always show the applied filter) and B4.6 (wording and state).
// ---------------------------------------------------------------------------------------------------------------

type AuditRow = ReturnType<typeof auditEntries>[number];

function categoryRow(id: number, category: string, minute: number, severity = 'info'): AuditRow {
  return {
    id,
    username: ACTORS[id % ACTORS.length],
    action: category === 'service' ? 'service_restarted' : category === 'quota' ? 'quota_hard_limit_reached' : 'user_login',
    target_type: category,
    target_id: `${category}-target-${id}`,
    detail: `Event ${id} about ${category}.`,
    ip_address: `198.51.100.${id % 200}`,
    severity,
    created_at: new Date(Date.UTC(2026, 11, 3, 12, minute, 0)).toISOString(),
  };
}

/** Audit routes whose unfiltered page the test swaps; Actor/Action requests match nothing (exact server match). */
async function installSwappableAudit(page: Page, initial: AuditRow[]) {
  const state = { entries: initial, total: initial.length, unfilteredReads: 0, fail: false };
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, async route => {
    const url = new URL(route.request().url());
    if (url.searchParams.get('username') || url.searchParams.get('action')) {
      await route.fulfill({ json: { total: 0, entries: [] } });
      return;
    }
    state.unfilteredReads += 1;
    if (state.fail) {
      await route.fulfill({ status: 500, json: { error: 'Audit log unavailable' } });
      return;
    }
    await route.fulfill({ json: { total: state.total, entries: state.entries } });
  });
  return state;
}

/** What the select shows (its selected option's label and value) and the option values it offers. */
function selectState(page: Page, id: string) {
  return page.locator(`#${id}`).evaluate(el => {
    const select = el as HTMLSelectElement;
    const shown = select.selectedOptions[0] ?? null;
    return {
      value: select.value,
      shownValue: shown?.value ?? null,
      shownLabel: shown?.textContent?.trim() ?? null,
      options: Array.from(select.options).map(o => o.value),
    };
  });
}

/** Target IDs of the rows the grid lists (visible grid only). */
async function listedTargets(page: Page) {
  const grid = page.getByRole('grid').first();
  if (!(await grid.isVisible())) return [] as string[];
  return grid.locator('tbody tr:not([data-grid-spacer="true"])').evaluateAll(rows => rows
    .map(row => (row.textContent || '').match(/(service|quota|auth|user)-target-\d+/)?.[0] ?? '?'));
}

async function downloadText(page: Page, name: string) {
  const downloaded = page.waitForEvent('download');
  await page.getByRole('button', { name, exact: true }).click();
  const stream = await (await downloaded).createReadStream();
  const chunks: Buffer[] = [];
  for await (const chunk of stream!) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks).toString('utf8');
}

/** Both exports carry exactly the rows of the category the select shows. */
async function expectExportsMatch(page: Page, category: string, expectedTargets: string[]) {
  const json = JSON.parse(await downloadText(page, 'Export JSON')) as Array<{ target_type: string; target_id: string }>;
  expect(json.map(r => r.target_type), `JSON export rows are all "${category}"`).toEqual(json.map(() => category));
  expect(json.map(r => r.target_id).sort(), 'JSON export holds the listed rows').toEqual([...expectedTargets].sort());
  const csv = await downloadText(page, 'Export CSV');
  const csvTargets = csv.match(/(service|quota|auth|user)-target-\d+/g) ?? [];
  expect([...new Set(csvTargets)].sort(), 'CSV export holds the listed rows only').toEqual([...expectedTargets].sort());
}

test('D31: a poll or refresh that brings earlier-sorting categories keeps Category on the applied one, and both exports follow it', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.clock.install({ time: new Date('2026-12-03T13:00:00Z') });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const first = [
    categoryRow(101, 'service', 59), categoryRow(102, 'user', 58), categoryRow(103, 'service', 57, 'warning'),
    categoryRow(104, 'user', 56), categoryRow(105, 'service', 55),
  ];
  const routes = await installSwappableAudit(page, first);
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.getByRole('row').filter({ hasText: 'service-target-101' })).toBeVisible();

  await page.locator('#af-audit-category').selectOption('service');
  await expect.poll(() => listedTargets(page)).toEqual(['service-target-101', 'service-target-103', 'service-target-105']);
  const applied = await selectState(page, 'af-audit-category');
  expect(applied.value).toBe('service');
  const serviceLabel = applied.shownLabel;
  expect(serviceLabel, 'the select shows a Service label').toMatch(/service/i);

  // The 30 s poll brings "auth" and "quota", which sort before "service" in the option list.
  routes.entries = [
    categoryRow(201, 'quota', 59, 'critical'), categoryRow(202, 'auth', 58), categoryRow(101, 'service', 57),
    categoryRow(203, 'quota', 56), categoryRow(103, 'service', 55, 'warning'),
  ];
  routes.total = routes.entries.length;
  const readsBefore = routes.unfilteredReads;
  await page.clock.fastForward(31_000);
  await expect.poll(() => routes.unfilteredReads, { message: 'the poll re-read the trail' }).toBeGreaterThan(readsBefore);
  await expect.poll(async () => (await selectState(page, 'af-audit-category')).options, { message: 'new categories arrive' })
    .toEqual(expect.arrayContaining(['', 'auth', 'quota', 'service']));
  let shown = await selectState(page, 'af-audit-category');
  expect(shown.value, 'after the poll the select value is still the applied category').toBe('service');
  expect(shown.shownValue, 'after the poll the selected option is still Service').toBe('service');
  expect(shown.shownLabel, 'after the poll the visible label is still Service').toBe(serviceLabel);
  await expect.poll(() => listedTargets(page)).toEqual(['service-target-101', 'service-target-103']);
  await expectExportsMatch(page, 'service', ['service-target-101', 'service-target-103']);

  // A refresh whose page has no Service row: the applied option stays in the list and stays selected.
  routes.entries = [categoryRow(301, 'auth', 59), categoryRow(302, 'quota', 58), categoryRow(303, 'auth', 57)];
  routes.total = routes.entries.length;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await expect(page.locator('.af-audit .af-empty').filter({ visible: true })).toContainText('No matching events');
  shown = await selectState(page, 'af-audit-category');
  expect(shown.options, 'the applied option stays in the list without a matching row').toContain('service');
  expect(shown.value).toBe('service');
  expect(shown.shownLabel, 'the visible label is still Service with no Service row loaded').toBe(serviceLabel);
  await expect(page.getByRole('button', { name: 'Export CSV', exact: true }), 'nothing to export').toBeDisabled();

  // The next refresh brings Service rows again: they are listed (the filter really is Service).
  routes.entries = [categoryRow(401, 'auth', 59), categoryRow(402, 'service', 58), categoryRow(403, 'quota', 57)];
  routes.total = routes.entries.length;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await expect.poll(() => listedTargets(page)).toEqual(['service-target-402']);
  expect((await selectState(page, 'af-audit-category')).shownLabel).toBe(serviceLabel);
  await expectExportsMatch(page, 'service', ['service-target-402']);

  // Clearing the filter really clears it.
  await page.locator('#af-audit-category').selectOption('');
  await expect.poll(() => listedTargets(page)).toEqual(['auth-target-401', 'service-target-402', 'quota-target-403']);
});

test('D31: clearing a no-match Actor keeps Category and Severity on the applied filters; rows and exports agree', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const rows = [
    categoryRow(501, 'quota', 59, 'warning'), categoryRow(502, 'service', 58, 'warning'), categoryRow(503, 'service', 57, 'info'),
    categoryRow(504, 'auth', 56, 'warning'), categoryRow(505, 'service', 55, 'warning'),
  ];
  await installSwappableAudit(page, rows);
  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'service-target-502' })).toBeVisible();

  await page.locator('#af-audit-category').selectOption('service');
  await page.locator('#af-audit-severity').selectOption('warning');
  await expect.poll(() => listedTargets(page)).toEqual(['service-target-502', 'service-target-505']);
  const category = await selectState(page, 'af-audit-category');
  const severity = await selectState(page, 'af-audit-severity');

  await page.getByRole('button', { name: /^More filters/ }).click();
  const actor = page.locator('#af-audit-actor');
  await actor.fill('zz');
  await expect(page.locator('.af-audit .af-empty').filter({ visible: true })).toContainText('No matching events');
  // While the no-match response is on screen the page has no rows at all: the selects still show the filters.
  for (const [id, before] of [['af-audit-category', category], ['af-audit-severity', severity]] as const) {
    const now = await selectState(page, id);
    expect(now.value, `${id} keeps its value during the no-match Actor`).toBe(before.value);
    expect(now.shownLabel, `${id} keeps its label during the no-match Actor`).toBe(before.shownLabel);
  }

  await actor.fill('');
  await expect.poll(() => listedTargets(page)).toEqual(['service-target-502', 'service-target-505']);
  for (const [id, before] of [['af-audit-category', category], ['af-audit-severity', severity]] as const) {
    const now = await selectState(page, id);
    expect(now.value, `${id} keeps its value after clearing Actor`).toBe(before.value);
    expect(now.shownValue, `${id} keeps its selected option after clearing Actor`).toBe(before.value);
    expect(now.shownLabel, `${id} still shows "${before.shownLabel}" after clearing Actor`).toBe(before.shownLabel);
  }
  await expectExportsMatch(page, 'service', ['service-target-502', 'service-target-505']);
});

test('B4.6: a pending reload after a failed poll never says "Couldn\'t load events"; a failed reload never claims 0 events', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const entries = auditEntries(12);
  const state = { failFiltered: false, holdUnfiltered: false, failUnfiltered: false, held: 0, release: null as null | (() => void) };
  await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, async route => {
    const url = new URL(route.request().url());
    if (url.searchParams.get('username') || url.searchParams.get('action')) {
      if (state.failFiltered) await route.fulfill({ status: 500, json: { error: 'Audit log unavailable' } });
      else await route.fulfill({ json: { total: 0, entries: [] } });
      return;
    }
    if (state.holdUnfiltered) {
      state.held += 1;
      await new Promise<void>(resolve => { state.release = resolve; });
    }
    if (state.failUnfiltered) await route.fulfill({ status: 500, json: { error: 'Audit log unavailable' } });
    else await route.fulfill({ json: { total: entries.length, entries } });
  });
  await page.goto('/?tab=audit');
  const grid = page.getByRole('grid').first();
  await expect(grid.getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();
  const empty = page.locator('.af-audit .af-empty').filter({ visible: true });

  await page.getByRole('button', { name: /^More filters/ }).click();
  const actor = page.locator('#af-audit-actor');
  await actor.fill('zz');
  await expect(empty).toContainText('No matching events');

  // A poll (here: Refresh) of the request on screen fails; the data on screen is kept.
  state.failFiltered = true;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await page.waitForTimeout(300);

  // The admin clears Actor while the unfiltered request is still loading.
  state.holdUnfiltered = true;
  await actor.fill('');
  await expect.poll(() => state.held, { message: 'the unfiltered request is in flight' }).toBeGreaterThan(0);
  await page.waitForTimeout(400);
  await expect(page.getByText("Couldn't load events", { exact: true }), 'no error while the reload is still loading').toHaveCount(0);
  await expect(empty, 'the panel keeps the no-match state while loading').toContainText('No matching events');

  // That request fails too: now the error shows, and neither the head nor the pager claims "0 events" / "0 shown".
  state.failUnfiltered = true;
  state.holdUnfiltered = false;
  state.release?.();
  await expect(page.getByText("Couldn't load events", { exact: true })).toBeVisible();
  const counts = await page.evaluate(() => {
    const read = (sel: string) => {
      const el = document.querySelector(sel) as HTMLElement | null;
      return el && el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden' ? (el.innerText || '').trim() : '';
    };
    return { head: read('.af-audit .af-v2-panel-head .af-v2-panel-count'), pager: read('.af-audit .af-v2-pager [role="status"]') };
  });
  // WO-r10 D52: the head now reads "<count> total"; a failed reload must not claim "0 total" either (was "0 events" only).
  expect(counts.head, `head count after a failed reload ("${counts.head}")`).not.toMatch(/(^|\D)0 (events?|total)\b/);
  expect(counts.pager, `pager status after a failed reload ("${counts.pager}")`).not.toMatch(/(^|\D)0 shown\b/);
  test.info().annotations.push({ type: 'B4.6 failed reload', description: `head "${counts.head}" · pager "${counts.pager}"` });

  // Recovery: the next successful reload lists the events again.
  state.failUnfiltered = false;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await expect(grid.getByRole('row').filter({ hasText: 'worker-1' }).first()).toBeVisible();
});

test('B4.6: the no-match hint names the search only when it has text, and the next page only when one exists', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const rows = Array.from({ length: 12 }, (_, i) => categoryRow(600 + i, i % 2 ? 'service' : 'auth', 59 - i, 'info'));
  const routes = await installSwappableAudit(page, rows);
  routes.total = 1284; // a next page exists
  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'auth-target-600' })).toBeVisible();
  const empty = page.locator('.af-audit .af-empty').filter({ visible: true });
  const severity = page.locator('#af-audit-severity');
  const search = page.locator('.af-audit input[type="search"]').first();

  // Severity only (no row is Critical) with a next page: "clear the filters", not "the search"; the next page is named.
  await severity.selectOption('critical');
  await expect(empty).toContainText('No matching events');
  let hint = (await empty.innerText()).replace('No matching events', '').trim();
  expect(hint, 'a Severity-only no-match does not mention the search').not.toMatch(/search/i);
  expect(hint, 'a Severity-only no-match points at the filters').toMatch(/filter/i);
  expect(hint, 'a next page exists, so the hint may name it').toMatch(/next page/i);

  // Search text set (and Severity cleared): the hint says to clear the search.
  await severity.selectOption('');
  await search.fill('zzzz-no-match');
  await expect(empty).toContainText('No matching events');
  hint = (await empty.innerText()).replace('No matching events', '').trim();
  expect(hint, 'with search text the hint names the search').toMatch(/search/i);

  // No next page: the hint never mentions one.
  await search.fill('');
  routes.total = rows.length;
  await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
  await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'auth-target-600' })).toBeVisible();
  await expect(page.locator('.af-audit .af-v2-pager').getByRole('button', { name: 'Next', exact: true })).toBeDisabled();
  await severity.selectOption('critical');
  await expect(empty).toContainText('No matching events');
  hint = (await empty.innerText()).replace('No matching events', '').trim();
  expect(hint, 'without a next page the hint does not mention one').not.toMatch(/next page/i);
  expect(hint, 'still no mention of the search').not.toMatch(/search/i);
});

// ---------------------------------------------------------------------------------------------------------------
// Round 7 (WO-r7): D39 (a failed reload stays failed until something new is asked for) and B4.5 (an even focus ring).
// ---------------------------------------------------------------------------------------------------------------

/** What the Audit panel claims right now, as one comparable record (rows listed, counts, tiles, failure signs). */
function auditClaimsInPage() {
  const shown = (el: Element | null): el is HTMLElement => Boolean(el && el.getClientRects().length > 0 && getComputedStyle(el).visibility !== 'hidden');
  const grid = document.querySelector('.af-audit .af-grid');
  const empty = Array.from(document.querySelectorAll('.af-audit .af-empty')).find(shown) as HTMLElement | undefined;
  const head = document.querySelector('.af-audit .af-v2-panel-head .af-v2-panel-count');
  const pager = document.querySelector('.af-audit .af-v2-pager [role="status"]');
  return {
    rows: shown(grid) ? Array.from(grid.querySelectorAll('tbody tr:not([data-grid-spacer="true"])')).map(tr => (tr.textContent || '').match(/(alex|all)-target-\d+/)?.[0] ?? '?') : [],
    head: shown(head) ? head.innerText.trim() : '',
    pager: shown(pager) ? pager.innerText.trim() : '',
    tiles: Array.from(document.querySelectorAll('.af-audit .af-v2-stats .af-v2-stat-value')).map(el => (shown(el) ? el.innerText.trim() : '')),
    empty: empty ? empty.innerText.replace(/\s+/g, ' ').trim() : '',
    alert: Array.from(document.querySelectorAll('[role="alert"]')).filter(shown).map(el => (el as HTMLElement).innerText.replace(/\s+/g, ' ').trim()).join(' | '),
  };
}

type AuditClaims = ReturnType<typeof auditClaimsInPage>;

for (const scenario of [
  { name: 'rows on screen', actorValue: 'alex' },
  { name: 'a no-match on screen', actorValue: 'zz' },
] as const) {
  test(`D39: a retry poll of the failed request keeps the failure (${scenario.name}): no older rows, counts, tiles or announcements come back`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.clock.install({ time: new Date('2026-12-03T13:00:00Z') });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const alexRows = Array.from({ length: 3 }, (_, i) => ({ ...categoryRow(800 + i, 'service', 50 - i, 'warning'), username: 'alex', target_id: `alex-target-${800 + i}` }));
    const allRows = Array.from({ length: 8 }, (_, i) => ({ ...categoryRow(900 + i, i % 2 ? 'service' : 'auth', 59 - i), target_id: `all-target-${900 + i}` }));
    const state = { failUnfiltered: false, holdUnfiltered: false, unfilteredReads: 0, held: 0, release: null as null | (() => void) };
    await page.route(/\/api\/v1\/admin\/audit-log(?:\?.*)?$/, async route => {
      const url = new URL(route.request().url());
      if (url.searchParams.get('username') === 'alex') {
        await route.fulfill({ json: { total: 250, entries: alexRows } });
        return;
      }
      if (url.searchParams.get('username') || url.searchParams.get('action')) {
        await route.fulfill({ json: { total: 0, entries: [] } });
        return;
      }
      state.unfilteredReads += 1;
      if (state.holdUnfiltered) {
        state.held += 1;
        await new Promise<void>(resolve => { state.release = resolve; });
      }
      if (state.failUnfiltered) await route.fulfill({ status: 500, json: { error: 'Audit log unavailable' } });
      else await route.fulfill({ json: { total: allRows.length, entries: allRows } });
    });
    const claims = () => page.evaluate(auditClaimsInPage);
    // WO-r8 B123.3: tile heights (shown tiles), to check the dashed D39 tiles keep the loaded height.
    const tileHeights = () => page.locator('.af-audit .af-v2-stats .af-v2-stat').evaluateAll(tiles => tiles
      .map(tile => (tile.getClientRects().length ? Math.round(tile.getBoundingClientRect().height * 10) / 10 : null)));
    const exportCsv = page.getByRole('button', { name: 'Export CSV', exact: true });
    const exportJson = page.getByRole('button', { name: 'Export JSON', exact: true });
    const nextBtn = page.locator('.af-audit .af-v2-pager').getByRole('button', { name: 'Next', exact: true });
    await page.goto('/?tab=audit');
    await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'all-target-900' })).toBeVisible();
    const loadedTileHeights = await tileHeights();
    expect(loadedTileHeights.every(h => h !== null && h > 0), `the loaded tiles show (${loadedTileHeights.join(', ')})`).toBe(true);

    // Actor "alex" (three rows on page 1 of 250, Next enabled) or "zz" (no match) is on screen.
    await page.getByRole('button', { name: /^More filters/ }).click();
    const actor = page.locator('#af-audit-actor');
    await actor.fill(scenario.actorValue);
    if (scenario.actorValue === 'alex') {
      await expect.poll(async () => (await claims()).rows).toEqual(['alex-target-800', 'alex-target-801', 'alex-target-802']);
      // WO-r10 D52 (changed outcome; was /^3 events?$/): the head count reads "<count> total".
      expect((await claims()).head, 'the head counts alex\'s events').toMatch(/^250 total$/);
      await expect(nextBtn, 'Next is enabled before failure when alex has multiple pages').toBeEnabled();
      await expect(exportCsv).toBeEnabled();
      await expect(exportJson).toBeEnabled();
    } else {
      await expect.poll(async () => (await claims()).empty).toContain('No matching events');
    }

    // The network drops and the admin clears Actor: the unfiltered request fails.
    state.failUnfiltered = true;
    await actor.fill('');
    await expect.poll(async () => {
      const c = await claims();
      return /Couldn't load events/.test(c.empty) && /Audit log unavailable/.test(c.alert);
    }, { message: 'the failed reload is reported' }).toBe(true);
    await page.waitForTimeout(300);
    const failed = await claims();
    const expectNoOlderCounts = (c: AuditClaims, when: string) => {
      expect(c.rows, `no stale rows on screen ${when}`).toEqual([]);
      expect(c.head, `the head claims no count ${when} ("${c.head}")`).not.toMatch(/\d/);
      expect(c.pager, `the pager status claims nothing ${when} ("${c.pager}")`).not.toMatch(/\d/);
      c.tiles.forEach((tile, index) => {
        expect(tile, `stat tile ${index + 1} is hidden or dashed, not the older request's totals, ${when} ("${tile}")`).not.toMatch(/\d/);
      });
      expect(c.empty, `never "No matching events" for a request that failed ${when}`).not.toContain('No matching events');
      expect(c.empty, `empty state reports load failure ${when}`).toContain("Couldn't load events");
    };
    expectNoOlderCounts(failed, 'after the failed reload');
    await expect(exportCsv, 'Export CSV is disabled after a failed reload').toBeDisabled();
    await expect(exportJson, 'Export JSON is disabled after a failed reload').toBeDisabled();
    await expect(nextBtn, 'Next is disabled after a failed reload').toBeDisabled();
    await expect(page.locator('.af-audit .af-au-footer-hint').filter({ visible: true }), 'keyboard hint is hidden after a failed reload').toHaveCount(0);
    const failedTileHeights = await tileHeights();
    failedTileHeights.forEach((h, i) => {
      if (h !== null) expect(Math.abs(h - loadedTileHeights[i]!), `B123.3: Audit tile ${i + 1} is ${h}px dashed and ${loadedTileHeights[i]}px loaded`).toBeLessThanOrEqual(0.5);
    });

    // Record every change of what the panel claims from here on: a retry poll must not flip it back and forth.
    // A string expression runs through the debugger protocol, outside the page CSP (no eval in the page).
    await page.evaluate(`window.__d39read = ${auditClaimsInPage.toString()}`);
    await page.evaluate(() => {
      const w = window as unknown as { __d39: string[]; __d39base: string; __d39read: () => unknown };
      const read = w.__d39read;
      w.__d39 = [];
      w.__d39base = JSON.stringify(read());
      new MutationObserver(() => {
        const now = JSON.stringify(read());
        if (now !== w.__d39base && w.__d39[w.__d39.length - 1] !== now) w.__d39.push(now);
      }).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
    });

    // The 30 s retry poll of the same (failed) request is in flight: nothing changes.
    state.holdUnfiltered = true;
    const reads = state.unfilteredReads;
    await page.clock.fastForward(31_000);
    await expect.poll(() => state.held, { message: 'the retry poll is in flight' }).toBeGreaterThan(0);
    expect(state.unfilteredReads, 'the poll re-read the same unfiltered request').toBeGreaterThan(reads);
    await page.waitForTimeout(500);
    expect(await claims(), 'while the retry poll is loading the panel claims exactly what it did after the failure').toEqual(failed);

    // It fails again, and so does the next one: still the same.
    state.holdUnfiltered = false;
    state.release?.();
    await page.waitForTimeout(300);
    expect(await claims(), 'after the retry poll failed').toEqual(failed);
    const readsAgain = state.unfilteredReads;
    await page.clock.fastForward(31_000);
    await expect.poll(() => state.unfilteredReads, { message: 'a second retry poll' }).toBeGreaterThan(readsAgain);
    await page.waitForTimeout(300);
    expect(await claims(), 'after a second failed retry poll').toEqual(failed);
    const flips = await page.evaluate(() => (window as unknown as { __d39: string[] }).__d39);
    expect(flips, 'no flicker of rows, counts, tiles, empty state or alerts (no live-region churn) during the retries').toEqual([]);
    test.info().annotations.push({ type: 'D39', description: `${scenario.name}: failed state ${JSON.stringify(failed)}` });

    // The server answers again (Refresh): a successful response clears the failure.
    state.failUnfiltered = false;
    await page.getByRole('button', { name: 'Refresh log', exact: true }).click();
    await expect.poll(async () => (await claims()).rows).toEqual(allRows.map(r => r.target_id));
    const recovered = await claims();
    expect(recovered.empty, 'recovered: no empty state').toBe('');
    // WO-r10 D52 (changed outcome; was /^8 events?$/).
    expect(recovered.head, 'recovered: the head counts the unfiltered events').toMatch(/^8 total$/);
    expect(recovered.tiles[0], 'recovered: the Server events tile counts again').toMatch(/^8$/);
    await expect(exportCsv, 'Export CSV re-enables after recovery').toBeEnabled();
    await expect(exportJson, 'Export JSON re-enables after recovery').toBeEnabled();
  });
}

/** Minimal PNG reader for Playwright screenshots (8-bit RGB/RGBA, not interlaced). */
function decodePng(buffer: Buffer) {
  let pos = 8;
  let width = 0;
  let height = 0;
  let colorType = 0;
  let bitDepth = 0;
  const idat: Buffer[] = [];
  while (pos < buffer.length) {
    const length = buffer.readUInt32BE(pos);
    const type = buffer.toString('ascii', pos + 4, pos + 8);
    const data = buffer.subarray(pos + 8, pos + 8 + length);
    if (type === 'IHDR') {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      bitDepth = data[8];
      colorType = data[9];
    } else if (type === 'IDAT') idat.push(data);
    else if (type === 'IEND') break;
    pos += 12 + length;
  }
  if (bitDepth !== 8 || (colorType !== 6 && colorType !== 2)) throw new Error(`unsupported PNG: depth ${bitDepth}, colour type ${colorType}`);
  const bpp = colorType === 6 ? 4 : 3;
  const stride = width * bpp;
  const raw = inflateSync(Buffer.concat(idat));
  const out = Buffer.alloc(height * stride);
  for (let y = 0; y < height; y += 1) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x += 1) {
      const a = x >= bpp ? out[y * stride + x - bpp] : 0;
      const b = y > 0 ? out[(y - 1) * stride + x] : 0;
      const c = x >= bpp && y > 0 ? out[(y - 1) * stride + x - bpp] : 0;
      let v = line[x];
      if (filter === 1) v += a;
      else if (filter === 2) v += b;
      else if (filter === 3) v += (a + b) >> 1;
      else if (filter === 4) {
        const p = a + b - c;
        const pa = Math.abs(p - a);
        const pb = Math.abs(p - b);
        const pc = Math.abs(p - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      out[y * stride + x] = v & 0xff;
    }
  }
  return { width, height, pixel: (x: number, y: number) => [out[y * stride + x * bpp], out[y * stride + x * bpp + 1], out[y * stride + x * bpp + 2]] };
}

for (const theme of ['dark', 'light'] as const) {
  test(`B4.5: the Audit keyboard cursor ring is 2px on all four edges, across every column (focus-audit-grid, ${theme})`, async ({ page }) => {
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await page.setViewportSize({ width: 1920, height: 1080 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
    const rows = Array.from({ length: 12 }, (_, i) => categoryRow(700 + i, ['service', 'quota', 'auth'][i % 3], 59 - i, i % 4 === 1 ? 'critical' : i % 3 === 2 ? 'warning' : 'info'));
    await installSwappableAudit(page, rows);
    await page.goto('/?tab=audit');
    const grid = page.getByRole('grid').first();
    await expect(grid.getByRole('row').filter({ hasText: 'service-target-700' })).toBeVisible();
    await expect(page.locator('html'), `${theme} theme applied`).toHaveAttribute('data-theme', theme);

    // As the capture does: Tab onto the grid, then move the cursor from row 1 to row 3.
    await page.locator('.af-audit input[type="search"]').first().focus();
    let focused = false;
    for (let i = 0; i < 16 && !focused; i += 1) {
      await page.keyboard.press('Tab');
      focused = await grid.evaluate(el => document.activeElement === el && el.matches(':focus-visible'));
    }
    expect(focused, 'the Audit grid has :focus-visible via Tab').toBe(true);
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    const cursor = grid.locator('tbody tr[aria-selected="true"]');
    await expect(cursor).toHaveCount(1);
    expect(await cursor.evaluate(row => Array.from(row.parentElement!.querySelectorAll('tr:not([data-grid-spacer="true"])')).indexOf(row)), 'cursor on row 3').toBe(2);
    await page.mouse.move(0, 0);

    // The ring's colour: the cursor row's computed outline colour (the accent token, resolved to rgb).
    const outline = await cursor.evaluate(row => {
      const cs = getComputedStyle(row);
      return { color: cs.outlineColor, style: cs.outlineStyle, width: cs.outlineWidth };
    });
    expect(outline.style, 'the cursor row draws a solid outline').toBe('solid');
    expect(outline.width, 'the outline is 2px').toBe('2px');
    const accent = (outline.color.match(/\d+(\.\d+)?/g) ?? []).slice(0, 3).map(Number);
    expect(accent, `the outline colour resolves to rgb (${outline.color})`).toHaveLength(3);

    const box = await cursor.boundingBox();
    expect(box, 'cursor row box').not.toBeNull();
    const clip = { x: Math.floor(box!.x), y: Math.floor(box!.y), width: Math.ceil(box!.x + box!.width) - Math.floor(box!.x), height: Math.ceil(box!.y + box!.height) - Math.floor(box!.y) };
    const shot = decodePng(await page.screenshot({ clip, animations: 'disabled', caret: 'hide' }));
    const isRing = (x: number, y: number) => {
      const [r, g, b] = shot.pixel(x, y);
      return Math.hypot(r - accent[0], g - accent[1], b - accent[2]) <= 48;
    };
    const band = 4;
    const thickness = {
      top: [] as number[], bottom: [] as number[], left: [] as number[], right: [] as number[],
    };
    for (let x = band; x < shot.width - band; x += 2) {
      let top = 0;
      let bottom = 0;
      for (let d = 0; d < band; d += 1) {
        if (isRing(x, d)) top += 1;
        if (isRing(x, shot.height - 1 - d)) bottom += 1;
      }
      thickness.top.push(top);
      thickness.bottom.push(bottom);
    }
    for (let y = band; y < shot.height - band; y += 2) {
      let left = 0;
      let right = 0;
      for (let d = 0; d < band; d += 1) {
        if (isRing(d, y)) left += 1;
        if (isRing(shot.width - 1 - d, y)) right += 1;
      }
      thickness.left.push(left);
      thickness.right.push(right);
    }
    for (const [edge, values] of Object.entries(thickness)) {
      const thinAt = values.findIndex(v => v < 2);
      expect(Math.min(...values), `${theme}: the ring's ${edge} edge is at least 2px everywhere (first thin sample at ${thinAt * 2 + band}px of the ${edge === 'top' || edge === 'bottom' ? 'width' : 'height'}; accent rgb(${accent.join(', ')}))`).toBeGreaterThanOrEqual(2);
      expect(Math.max(...values), `${theme}: the ring's ${edge} edge is no thicker than 2px (+1 for anti-aliasing)`).toBeLessThanOrEqual(3);
    }
    test.info().annotations.push({ type: 'B4.5 ring', description: `${theme}: row ${clip.width}x${clip.height}; ${Object.entries(thickness).map(([e, v]) => `${e} ${Math.min(...v)}–${Math.max(...v)}`).join(', ')}` });
  });
}

// WO-r10 D52 [SA7][SB9]: the Audit panel head doesn't repeat its noun. "Events · 1,284 events" becomes
// "Events · 1,284 total": the count carries no "events" word in any locale, uses the locale's digit grouping, and in
// English reads exactly "1,284 total" (sentence case). The heading itself stays.
const AUDIT_CATALOG_DIR = resolve(__dirname, '../../../frontend-rs/crates/af-web-core/catalogs');
const D52_GROUPED: Record<string, string> = { en: '1,284', zh: '1,284', de: '1.284', dk: '1.284', es: '1.284', fr: '1\u202f284' };
for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`D52: the Audit panel head reads "<heading> · <count> total" without repeating its noun (${lang})`, async ({ page }) => {
    const catalog = JSON.parse(readFileSync(resolve(AUDIT_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, Record<string, unknown>>;
    const heading = String(catalog.Audit.eventsHeading);
    // The round-9 count words (WO-r11 B4.3: `Audit.eventCount` is deleted, so its six nouns are written here, as in B4's
    // unit test); the heading covers the plural in every locale, English also has the singular.
    const R9_COUNT_NOUNS: Record<string, string> = { en: 'events', de: 'Ereignisse', fr: 'événements', es: 'eventos', dk: 'hændelser', zh: '条事件' };
    const counted = [R9_COUNT_NOUNS[lang], ...(lang === 'en' ? ['event'] : [])];
    const total = String(catalog.Audit.eventTotal ?? '');
    await page.setViewportSize({ width: 1440, height: 900 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    const rows = Array.from({ length: 12 }, (_, i) => categoryRow(600 + i, i % 2 ? 'service' : 'auth', 59 - i, 'info'));
    const routes = await installSwappableAudit(page, rows);
    routes.total = 1284;
    await page.goto('/?tab=audit');
    await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'auth-target-600' })).toBeVisible();
    const head = page.locator('.af-audit .af-v2-panel-head h3').first();
    const count = head.locator('.af-v2-panel-count');
    await expect(count).toBeVisible();
    const norm = (t: string) => t.replace(/[\u00a0\u202f]/g, ' ').replace(/\s+/g, ' ').trim();
    const countText = norm(await count.innerText());
    const headText = norm(await head.innerText());
    test.info().annotations.push({ type: 'D52', description: `${lang}: head "${headText}", count "${countText}"` });
    expect(countText, `D52: the count uses ${lang} digit grouping`).toContain(norm(D52_GROUPED[lang]));
    expect(headText.toLocaleLowerCase(lang === 'dk' ? 'da' : lang), `D52: the heading "${heading}" is shown`).toContain(heading.toLocaleLowerCase(lang === 'dk' ? 'da' : lang));
    for (const noun of [heading, ...counted]) {
      expect(countText.toLocaleLowerCase(), `D52: the count "${countText}" doesn't repeat the noun "${noun}"`).not.toContain(noun.toLocaleLowerCase());
    }
    expect(countText, `D52: the count is the catalog's Audit.eventTotal ("${total}") with the ${lang} grouping`).toBe(norm(total.replace('{count}', D52_GROUPED[lang])));
    if (lang === 'en') expect(countText, 'D52: English reads "1,284 total"').toBe('1,284 total');
  });
}

test('Audit page search updates the three page-scoped stat tiles and swaps their sub-line to "Matching on this page"', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const rows: AuditRow[] = [
    { ...categoryRow(1, 'pending_action', 59), username: 'alice', action: 'action_approved', target_id: 'approval-1', detail: 'Event 1 zebra-filter-9' },
    { ...categoryRow(2, 'pending_action', 58), username: 'bob', action: 'action_approved', target_id: 'approval-2' },
    { ...categoryRow(3, 'pending_action', 57), username: 'bob', action: 'ai_action_proposed', target_id: 'proposal-1' },
    { ...categoryRow(4, 'service', 56), username: 'alice', action: 'service_restarted', target_id: 'service-1', detail: 'Event 4 zebra-filter-9' },
    { ...categoryRow(5, 'service', 55), username: 'carol', action: 'service_restarted', target_id: 'service-2' },
    { ...categoryRow(6, 'auth', 54), username: 'dave', action: 'user_login', target_id: 'auth-1' },
  ];
  const routes = await installSwappableAudit(page, rows);
  routes.total = 250;

  await page.goto('/?tab=audit');
  await expect(page.getByRole('grid').first().getByRole('row').filter({ hasText: 'approval-1' })).toBeVisible();

  const readTiles = () => page.locator('.af-audit .af-v2-stats > .af-v2-stat').evaluateAll(tiles => tiles.map(tile => ({
    value: (tile.querySelector('.af-v2-stat-value')?.textContent || '').trim(),
    sub: (tile.querySelector('.af-v2-stat-sub:not(.af-v2-stat-reserve)')?.textContent || '').trim(),
  })));

  expect(await readTiles()).toEqual([
    { value: '250', sub: 'Across all matching pages' },
    { value: '2', sub: 'On this page' },
    { value: '1', sub: 'On this page' },
    { value: '3', sub: 'On this page' },
  ]);

  const search = page.locator('.af-audit input[type="search"]').first();
  await search.fill('zebra-filter-9');
  await expect.poll(readTiles).toEqual([
    { value: '250', sub: 'Across all matching pages' },
    { value: '1', sub: 'Matching on this page' },
    { value: '0', sub: 'Matching on this page' },
    { value: '1', sub: 'Matching on this page' },
  ]);

  await search.fill('zzzz-no-match');
  await expect(page.locator('.af-audit .af-empty').filter({ visible: true })).toContainText('No matching events');
  await expect.poll(readTiles).toEqual([
    { value: '250', sub: 'Across all matching pages' },
    { value: '0', sub: 'Matching on this page' },
    { value: '0', sub: 'Matching on this page' },
    { value: '0', sub: 'Matching on this page' },
  ]);

  await search.fill('');
  await expect.poll(readTiles).toEqual([
    { value: '250', sub: 'Across all matching pages' },
    { value: '2', sub: 'On this page' },
    { value: '1', sub: 'On this page' },
    { value: '3', sub: 'On this page' },
  ]);
});

test('Audit Category filter sorts options by displayed label per locale while keeping internal keys as option values', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const rows: AuditRow[] = [
    categoryRow(10, 'service', 59),
    categoryRow(11, 'streaming_server', 58),
    categoryRow(12, 'auth', 57),
    categoryRow(13, 'pending_action', 56),
  ];

  for (const run of [
    { lang: 'en', expectedValues: ['pending_action', 'auth', 'streaming_server', 'service'], expectedLabels: ['AI proposal', 'Auth', 'Media server', 'Service'] },
    { lang: 'de', expectedValues: ['auth', 'streaming_server', 'service', 'pending_action'], expectedLabels: ['Auth', 'Medienserver', 'Service', 'Vorschlag'] },
  ] as const) {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), run.lang);
    await installSwappableAudit(page, rows);
    await page.goto('/?tab=audit');
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(rows.length);

    const options = await page.locator('#af-audit-category option').evaluateAll(els =>
      els.slice(1).map(el => ({
        value: (el as HTMLOptionElement).value,
        label: (el.textContent || '').trim(),
      })),
    );
    expect(options.map(o => o.value), `${run.lang}: option values sorted by localized display label`).toEqual(run.expectedValues);
    expect(options.map(o => o.label), `${run.lang}: option labels in alphabetical order`).toEqual(run.expectedLabels);

    await page.locator('#af-audit-category').selectOption('streaming_server');
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(1);
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])').first()).toContainText('streaming_server-target-11');
  }
});

test('Audit search matches localized Action and Category labels and omits synthetic search fields from exports', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const rows: AuditRow[] = [
    { ...categoryRow(21, 'streaming_server', 59), action: 'account_storage_cleanup_mount_skipped', target_id: 'media-target-21' },
    { ...categoryRow(22, 'service', 58), action: 'service_restarted', target_id: 'svc-target-22' },
  ];

  for (const run of [
    { lang: 'en', queries: ['Media server', 'Cleanup skipped a mount'] },
    { lang: 'de', queries: ['Medienserver', 'Mount übersprungen'] },
  ] as const) {
    const catalog = JSON.parse(readFileSync(resolve(AUDIT_CATALOG_DIR, `${run.lang}.json`), 'utf8')) as Record<string, unknown>;
    const exportJsonName = String(catalog['Export JSON']);
    const exportCsvName = String(catalog['Export CSV']);
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), run.lang);
    await installSwappableAudit(page, rows);
    await page.goto('/?tab=audit');
    const grid = page.getByRole('grid').first();
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(2);

    const search = page.locator('.af-audit input[type="search"]').first();
    for (const q of run.queries) {
      await search.fill(q);
      await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])'), `${run.lang} search "${q}"`).toHaveCount(1);
      await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])').first()).toContainText('media-target-21');
    }

    const exported = JSON.parse(await downloadText(page, exportJsonName)) as Array<Record<string, unknown>>;
    expect(exported).toHaveLength(1);
    expect(exported[0]).not.toHaveProperty('action_search_label');
    expect(exported[0]).not.toHaveProperty('target_type_search_label');

    const csv = await downloadText(page, exportCsvName);
    expect(csv).not.toContain('action_search_label');
    expect(csv).not.toContain('target_type_search_label');

    await search.fill('');
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])')).toHaveCount(2);
  }
});
