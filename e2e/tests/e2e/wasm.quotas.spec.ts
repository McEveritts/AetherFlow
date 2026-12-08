import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const PAGE_SIZE = 25;

async function openQuotaEditor(row: Locator) {
  const toggle = row.getByRole('button', { name: 'Edit limit', exact: true });
  await expect(toggle).toBeVisible();
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') {
    await toggle.click();
  }
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
}

function quotaRows(count: number, revision = 0) {
  return Array.from({ length: count }, (_, index) => ({
    user_id: index + 1,
    username: index === 0 ? 'first-draft-tenant'
      : index === 25 ? 'second-draft-tenant'
        : index === 999 ? 'last-marker-tenant'
          : `tenant-${String(index + 1).padStart(4, '0')}`,
    quota_bytes: revision ? revision * 4000 : 1000,
    used_bytes: index + 1,
    configured: true,
  }));
}

test('a thousand tenants stay reachable with bounded editors and keyed drafts through paging, search, and polling reorder', async ({ page }) => {
  test.setTimeout(120_000);
  await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
  await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let revision = 0;
  let reads = 0;
  await page.route('**/api/v1/admin/quotas', async route => {
    reads += 1;
    const quotas = quotaRows(1000, revision);
    await route.fulfill({ json: { quotas: revision ? quotas.reverse() : quotas } });
  });
  await page.goto('/?tab=quotas');
  const rows = page.locator('[data-quota-row="true"]');
  // CSS locators count hidden inputs too, so an invisible full-list DOM fails.
  const editors = rows.locator('input[type="text"]');
  const pager = page.getByRole('navigation', { name: 'Storage quotas', exact: true });
  const status = pager.getByRole('status');
  const previous = pager.getByRole('button', { name: 'Previous', exact: true });
  const next = pager.getByRole('button', { name: 'Next', exact: true });
  const search = page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true });
  const first = rows.filter({ has: page.getByRole('heading', { name: 'first-draft-tenant · #1', exact: true }) });
  const second = rows.filter({ has: page.getByRole('heading', { name: 'second-draft-tenant · #26', exact: true }) });
  const allocation = first.getByLabel('Allocated disk space', { exact: true });
  const configured = page.getByText('Configured tenants', { exact: true }).locator('..');
  const allocated = page.getByText('Allocated', { exact: true }).locator('..');
  const visitedIds = new Set<number>();
  const recordVisibleIds = async () => {
    for (const heading of await rows.locator('h3').allTextContents()) {
      const match = heading.match(/ · #(\d+)$/);
      expect(match).not.toBeNull();
      visitedIds.add(Number(match![1]));
    }
  };

  await expect(rows).toHaveCount(PAGE_SIZE, { timeout: 30_000 });
  await expect(editors).toHaveCount(0);
  await expect(status).toHaveText('Page 1 of 40 · 1,000 matching records');
  await expect(configured).toContainText('1,000');
  await expect(allocated).toContainText('976.6 KiB');
  await expect(previous).toBeDisabled();
  await expect(next).toBeEnabled();
  await openQuotaEditor(first);
  await expect(editors).toHaveCount(1);
  await expect(allocation).toHaveValue('1 kB');
  await recordVisibleIds();
  await allocation.fill('2GB');

  // The native buttons support keyboard activation, and removing the editor
  // from the DOM must not discard its keyed state.
  await next.focus();
  await page.keyboard.press('Enter');
  await expect(status).toHaveText('Page 2 of 40 · 1,000 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await expect(allocation).toHaveCount(0);
  await expect(rows.getByRole('heading', { name: 'second-draft-tenant · #26', exact: true })).toBeVisible();
  await recordVisibleIds();
  await openQuotaEditor(second);
  await second.getByLabel('Allocated disk space', { exact: true }).fill('3GB');
  await previous.click();
  await expect(allocation).toHaveValue('2GB');
  await next.click();
  await expect(second.getByLabel('Allocated disk space', { exact: true })).toHaveValue('3GB');

  // Traverse all remaining pages, including the last tenant; this is a
  // functional reachability check, not a timing assertion.
  for (let number = 3; number <= 40; number += 1) {
    await next.click();
    await expect(status).toHaveText(`Page ${number} of 40 · 1,000 matching records`);
    const firstId = (number - 1) * PAGE_SIZE + 1;
    await expect(rows.first().getByRole('heading')).toHaveText(`tenant-${String(firstId).padStart(4, '0')} · #${firstId}`);
    await expect(rows).toHaveCount(PAGE_SIZE);
    await expect(editors).toHaveCount(0);
    await recordVisibleIds();
  }
  expect([...visitedIds].sort((a, b) => a - b)).toEqual(Array.from({ length: 1000 }, (_, index) => index + 1));
  await expect(rows.getByRole('heading', { name: 'last-marker-tenant · #1000', exact: true })).toBeVisible();
  await expect(next).toBeDisabled();
  // A new query resets to page 1 even when enough results remain to keep the
  // old page valid; this distinguishes resetting from ordinary clamping.
  await search.fill('tenant-');
  await expect(status).toHaveText('Page 1 of 40 · 997 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await search.fill('last-marker');
  await expect(status).toHaveText('Page 1 of 1 · 1 matching records');
  await expect(rows).toHaveCount(1);
  await expect(configured).toContainText('1,000');
  await expect(allocated).toContainText('976.6 KiB');
  await search.fill('');
  await expect(status).toHaveText('Page 1 of 40 · 1,000 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await expect(allocation).toHaveValue('2GB');

  // Poll while the edited row stays visible and the server reverses the list.
  // Its editor identity and draft survive the reorder and refresh.
  await search.fill('first-draft');
  await expect(status).toHaveText('Page 1 of 1 · 1 matching records');
  await expect(allocation).toHaveValue('2GB');
  const originalInput = await allocation.elementHandle();
  const readsBeforePoll = reads;
  revision = 1;
  await page.clock.fastForward('00:16');
  await expect.poll(() => reads).toBeGreaterThan(readsBeforePoll);
  await expect(allocated).toContainText('3.8 MiB');
  await expect(allocation).toHaveValue('2GB');
  expect(await originalInput!.evaluate(input => input.isConnected)).toBe(true);
  await first.getByRole('button', { name: 'Discard changes', exact: true }).click();
  await expect(allocation).toHaveValue('4 kB');
  await expect(first.getByRole('button', { name: 'Apply quota', exact: true })).toBeDisabled();

  await search.fill('second-draft');
  await expect(status).toHaveText('Page 1 of 1 · 1 matching records');
  await expect(second.getByLabel('Allocated disk space', { exact: true })).toHaveValue('3GB');
  const readsBeforeRefresh = reads;
  revision = 2;
  await page.getByRole('button', { name: 'Refresh quotas', exact: true }).click();
  await expect.poll(() => reads).toBeGreaterThan(readsBeforeRefresh);
  await expect(allocated).toContainText('7.6 MiB');
  await expect(second.getByLabel('Allocated disk space', { exact: true })).toHaveValue('3GB');
  await second.getByRole('button', { name: 'Discard changes', exact: true }).click();
  await expect(second.getByLabel('Allocated disk space', { exact: true })).toHaveValue('8 kB');
  await search.fill('');
  await expect(status).toHaveText('Page 1 of 40 · 1,000 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await expect(rows.getByRole('heading', { name: 'last-marker-tenant · #1000', exact: true })).toBeVisible();
  await openQuotaEditor(rows.first());
  await expect(rows.getByLabel('Allocated disk space', { exact: true }).first()).toHaveValue('8 kB');
});

test('a quota save keeps newer edits when its row leaves the page and is filtered out before acknowledgement', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
  await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let amount = 1000;
  let release!: () => void;
  let started!: () => void;
  const saveStarted = new Promise<void>(resolve => { started = resolve; });
  const releaseSave = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: quotaRows(26).map(row => ({
    ...row,
    username: row.user_id === 1 ? 'pending-tenant' : row.user_id === 2 ? 'selected-other' : row.username,
    quota_bytes: row.user_id === 1 ? amount : 1000,
  })) } }));
  await page.route('**/api/v1/admin/quotas/1', async route => {
    expect(route.request().method()).toBe('PUT');
    expect(route.request().postDataJSON()).toEqual({ quota_bytes: 2000000000, source: 'manual' });
    started();
    await releaseSave;
    amount = 2_000_000_000;
    await route.fulfill({ json: { success: true } });
  });
  try {
    await page.goto('/?tab=quotas');
    const rows = page.locator('[data-quota-row="true"]');
    const pager = page.getByRole('navigation', { name: 'Storage quotas', exact: true });
    await expect(rows).toHaveCount(PAGE_SIZE);
    const edited = rows.filter({ has: page.getByRole('heading', { name: 'pending-tenant · #1', exact: true }) });
    await openQuotaEditor(edited);
    const allocation = edited.getByLabel('Allocated disk space', { exact: true });
    await allocation.fill('2GB');
    await edited.getByRole('button', { name: 'Apply quota', exact: true }).click();
    await saveStarted;
    await allocation.fill('3GB');
    await pager.getByRole('button', { name: 'Next', exact: true }).click();
    await expect(pager.getByRole('status')).toHaveText('Page 2 of 2 · 26 matching records');
    await expect(rows).toHaveCount(1);
    await expect(allocation).toHaveCount(0);
    await pager.getByRole('button', { name: 'Previous', exact: true }).click();
    await expect(allocation).toHaveValue('3GB');
    await expect(edited.getByRole('button', { name: 'Saving…', exact: true })).toBeDisabled();
    await pager.getByRole('button', { name: 'Next', exact: true }).click();
    const search = page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true });
    await search.fill('selected-other');
    await expect(pager.getByRole('status')).toHaveText('Page 1 of 1 · 1 matching records');
    await expect(rows.getByRole('heading', { name: 'selected-other · #2', exact: true })).toBeVisible();
    await search.fill('pending-tenant');
    await expect(allocation).toHaveValue('3GB');
    await expect(edited.getByRole('button', { name: 'Saving…', exact: true })).toBeDisabled();
    await search.fill('selected-other');
    await expect(rows.getByRole('heading', { name: 'selected-other · #2', exact: true })).toBeVisible();
    release();
    await expect(page.getByRole('status').filter({ hasText: /^Quota saved and filesystem enforcement updated$/ })).toBeVisible();
    await search.fill('');
    await expect(rows).toHaveCount(PAGE_SIZE);
    await expect(allocation).toHaveValue('3GB');
    await expect(edited.getByRole('button', { name: 'Apply quota', exact: true })).toBeEnabled();
    await edited.getByRole('button', { name: 'Discard changes', exact: true }).click();
    await expect(allocation).toHaveValue('2 GB');
  } finally {
    release();
  }
});

test('quota reconciliation includes every authoritative tenant while search shows one', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
  await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const refreshed: number[] = [];
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: quotaRows(30) } }));
  await page.route(/\/api\/v1\/admin\/quotas\/\d+\/refresh$/, async route => {
    refreshed.push(Number(new URL(route.request().url()).pathname.split('/').at(-2)));
    await route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=quotas');
  const rows = page.locator('[data-quota-row="true"]');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true }).fill('first-draft');
  await expect(rows).toHaveCount(1);
  await expect(page.getByText('Configured tenants', { exact: true }).locator('..')).toContainText('30');
  await page.getByRole('button', { name: 'Sync / reconcile quotas', exact: true }).click();
  await expect(page.getByRole('status').filter({ hasText: /^Quota reconciliation completed$/ })).toBeVisible();
  expect(refreshed).toEqual(Array.from({ length: 30 }, (_, index) => index + 1));
});

test('removed tenants and disposed quota views do not retain drafts or accept an old save', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
  await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let present = true;
  let amount = 1000;
  let release!: () => void;
  let started!: () => void;
  const saveStarted = new Promise<void>(resolve => { started = resolve; });
  const releaseSave = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: present ? [
    { user_id: 1, username: 'returning-tenant', quota_bytes: amount, configured: true },
  ] : [] } }));
  await page.route('**/api/v1/admin/quotas/1', async route => {
    started();
    await releaseSave;
    await route.fulfill({ json: { success: true } });
  });
  try {
    await page.goto('/?tab=quotas');
    const rows = page.locator('[data-quota-row="true"]');
    const allocation = rows.getByLabel('Allocated disk space', { exact: true });
    const refresh = page.getByRole('button', { name: 'Refresh quotas', exact: true });
    await openQuotaEditor(rows.first());
    await expect(allocation).toHaveValue('1 kB');
    await allocation.fill('2GB');
    await rows.getByRole('button', { name: 'Apply quota', exact: true }).click();
    await saveStarted;
    present = false;
    await refresh.click();
    await expect(rows).toHaveCount(0);
    present = true;
    amount = 4000;
    await refresh.click();
    await openQuotaEditor(rows.first());
    await expect(allocation).toHaveValue('4 kB');
    const response = page.waitForResponse(response => response.url().endsWith('/api/v1/admin/quotas/1') && response.request().method() === 'PUT');
    release();
    await response;
    await expect(allocation).toHaveValue('4 kB');
    await expect(rows.getByRole('button', { name: 'Apply quota', exact: true })).toBeDisabled();

    await allocation.fill('5GB');
    await page.getByRole('button', { name: 'Overview', exact: true }).first().click();
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Quotas', exact: true }).first().click();
    await openQuotaEditor(rows.first());
    await expect(allocation).toHaveValue('4 kB');
  } finally {
    release();
  }
});

type Box = { x: number; y: number; width: number; height: number };
const intersects = (a: Box, b: Box) => a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5
  && a.y < b.y + b.height - 0.5 && b.y < a.y + a.height - 0.5;

/**
 * WO-r6 D35: below the trigger, or above it when there isn't room below (the pager or the viewport would be hit);
 * never covering the trigger or the pager. Returns where it opened.
 */
async function expectMenuPlacement(page: Page, trigger: Locator, menu: Locator, at: string) {
  await expect(menu).toBeVisible();
  const triggerBox = await trigger.boundingBox();
  const menuBox = await menu.boundingBox();
  expect(triggerBox, `More actions trigger box (${at})`).not.toBeNull();
  expect(menuBox, `More actions menu box (${at})`).not.toBeNull();
  const t = triggerBox!;
  const m = menuBox!;
  const below = m.y >= t.y + t.height - 0.5;
  const above = m.y + m.height <= t.y + 0.5;
  expect(below || above, `menu opens fully below or fully above its trigger (${at}): menu y ${m.y}–${m.y + m.height}, trigger y ${t.y}–${t.y + t.height}`).toBe(true);
  expect(intersects(m, t), `menu never covers its trigger (${at})`).toBe(false);
  // WO-r11 D57 (amends WO-r8 B123.4 [F2]'s 4px): a 2px gap from the trigger, below or flipped above, so B123.1's
  // ≥ 6px to neighbouring-row text holds with the 32px menu. It never overlaps the trigger (checked above).
  const gap = below ? m.y - (t.y + t.height) : t.y - (m.y + m.height);
  expect(gap, `D57: the menu sits at least 2px from its trigger (${gap.toFixed(1)}px, ${below ? 'below' : 'above'}) (${at})`).toBeGreaterThanOrEqual(2 - 0.5);
  const pager = page.getByRole('navigation', { name: 'Storage quotas', exact: true });
  const pagerBox = (await pager.count()) && (await pager.isVisible()) ? await pager.boundingBox() : null;
  if (pagerBox) expect(intersects(m, pagerBox), `menu does not cover the pager (${at})`).toBe(false);
  const viewport = page.viewportSize()!;
  expect(m.y, `menu inside the viewport top (${at})`).toBeGreaterThanOrEqual(-0.5);
  expect(m.y + m.height, `menu inside the viewport bottom (${at})`).toBeLessThanOrEqual(viewport.height + 0.5);
  if (above) {
    // It flipped: opening below would have run into the pager or past the viewport.
    const limit = Math.min(viewport.height, pagerBox ? pagerBox.y : Number.POSITIVE_INFINITY);
    expect(t.y + t.height + m.height, `menu opens above only when there's no room below (${at})`).toBeGreaterThan(limit - 16);
  }
  return above ? 'above' as const : 'below' as const;
}

// WO-r6 D35: the row menu reads as an overlay and opens upward when there's no room below.
function d35Quotas(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    user_id: index + 1,
    username: `tenant-${String(index + 1).padStart(2, '0')}`,
    quota_bytes: 2 * 1024 ** 4,
    used_bytes: (index + 1) * 1024 ** 3,
    configured: true,
    status: 'active',
    source: 'runner',
  }));
}

/** Resolved overlay look of the open menu vs the tokens it must use. */
// WO-r11 B123.1 (changed outcome): the menu keeps the shared popover shadow, its line is the shared overlay line
// (`--af-border-overlay`, was `--af-v2-border-default`), and in dark its fill steps up to `--af-v2-surface-3` so it
// differs from the plain and the hovered row; light keeps the white overlay surface (`--af-surface-overlay`).
function menuLook(menu: Locator, theme: 'dark' | 'light') {
  return menu.evaluate((el, theme) => {
    const probe = document.createElement('div');
    el.parentElement!.appendChild(probe);
    probe.style.setProperty('box-shadow', 'var(--af-v2-shadow-popover)');
    probe.style.setProperty('border-top', '1px solid var(--af-border-overlay)');
    probe.style.setProperty('background-color', theme === 'dark' ? 'var(--af-v2-surface-3)' : 'var(--af-surface-overlay)');
    const want = getComputedStyle(probe);
    const wantShadow = want.boxShadow;
    const wantBorder = want.borderTopColor;
    const wantSurface = want.backgroundColor;
    probe.remove();
    const cs = getComputedStyle(el);
    return {
      shadow: cs.boxShadow,
      wantShadow,
      borders: [cs.borderTopWidth, cs.borderRightWidth, cs.borderBottomWidth, cs.borderLeftWidth],
      styles: [cs.borderTopStyle, cs.borderRightStyle, cs.borderBottomStyle, cs.borderLeftStyle],
      colors: [cs.borderTopColor, cs.borderRightColor, cs.borderBottomColor, cs.borderLeftColor],
      wantBorder,
      background: cs.backgroundColor,
      wantSurface,
    };
  }, theme);
}

// WO-r10 B123.4 [SB1]: on the "Needs attention" tile each clause carries its own tone. The soft-limit clause gets an
// amber dot, the hard-limit clause a rose dot, a clause with a 0 count none; clauses wrap whole and a wrap never parts a
// dot from its clause (round 9: one rose dot, the worst tone, before "1 past the soft limit"). The dot colours are the
// design's own `.af-v2-dot` tones (warn = amber, bad = rose), read from probe dots on the page. The tile's text keeps
// both clauses, and the dots stay hidden from assistive tech.
const QUOTAS_CATALOG_DIR = resolve(__dirname, '../../../frontend-rs/crates/af-web-core/catalogs');
function attentionClauses(lang: string, soft: number, hard: number) {
  const catalog = JSON.parse(readFileSync(resolve(QUOTAS_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, Record<string, unknown>>;
  const [softClause, hardClause] = String(catalog.Quotas.attentionSub).split(/\s*·\s*/);
  return { soft: softClause.replace('{soft}', String(soft)), hard: hardClause.replace('{hard}', String(hard)) };
}
function b1234Quotas(soft: number, hard: number) {
  const rows = [{ user_id: 1, username: 'calm', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' }];
  for (let i = 0; i < soft; i += 1) rows.push({ user_id: 10 + i, username: `soft-${i + 1}`, quota_bytes: 1024 ** 4, used_bytes: 900 * 1024 ** 3, configured: true, status: 'warning', source: 'runner' });
  for (let i = 0; i < hard; i += 1) rows.push({ user_id: 100 + i, username: `hard-${i + 1}`, quota_bytes: 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' });
  return rows;
}

