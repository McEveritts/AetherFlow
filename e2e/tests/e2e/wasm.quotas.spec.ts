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

test('quota pages clamp after shrink and remain clamped if the dataset grows again', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
  await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let count = 80;
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: quotaRows(count) } }));
  await page.goto('/?tab=quotas');
  const rows = page.locator('[data-quota-row="true"]');
  const pager = page.getByRole('navigation', { name: 'Storage quotas', exact: true });
  const status = pager.getByRole('status');
  const next = pager.getByRole('button', { name: 'Next', exact: true });
  const previous = pager.getByRole('button', { name: 'Previous', exact: true });
  const refresh = page.getByRole('button', { name: 'Refresh quotas', exact: true });
  await expect(status).toHaveText('Page 1 of 4 · 80 matching records');
  await next.click();
  await expect(status).toHaveText('Page 2 of 4 · 80 matching records');
  await next.click();
  await expect(status).toHaveText('Page 3 of 4 · 80 matching records');
  const retained = rows.filter({ has: page.getByRole('heading', { name: 'tenant-0051 · #51', exact: true }) });
  await openQuotaEditor(retained);
  await retained.getByLabel('Allocated disk space', { exact: true }).fill('9GB');
  await next.click();
  await expect(status).toHaveText('Page 4 of 4 · 80 matching records');
  await expect(rows).toHaveCount(5);
  count = 52;
  await refresh.click();
  await expect(status).toHaveText('Page 3 of 3 · 52 matching records');
  await expect(rows).toHaveCount(2);
  await expect(retained.getByLabel('Allocated disk space', { exact: true })).toHaveValue('9GB');
  await expect(next).toBeDisabled();
  count = 80;
  await refresh.click();
  await expect(status).toHaveText('Page 3 of 4 · 80 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);
  await expect(retained.getByLabel('Allocated disk space', { exact: true })).toHaveValue('9GB');
  await expect(next).toBeEnabled();

  const search = page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true });
  count = 0;
  await refresh.click();
  // D21 / B3.5: with zero tenants and no active search, search and pager are hidden.
  await expect(rows).toHaveCount(0);
  await expect(page.getByText('No quota records found', { exact: true })).toBeVisible();
  await expect(search).toHaveCount(0);
  await expect(pager).toHaveCount(0);
  count = 26;
  await refresh.click();
  await expect(status).toHaveText('Page 1 of 2 · 26 matching records');
  await expect(rows).toHaveCount(PAGE_SIZE);

  // D21 / B3.5: with an active search matching zero tenants, the search stays visible alongside the "No matching
  // tenants" empty state. WO-r11 D54 (changed outcome; r1–r10 kept a disabled "Page 1 of 1 · 0 matching records" pager
  // here): the pager shows only when it can act, so Quotas hides it in no-match, and it comes back with the matches.
  await search.fill('zzzz-no-match');
  await expect(search).toBeVisible();
  await expect(rows).toHaveCount(0);
  await expect(page.locator('.af-quotas .af-empty')).toContainText('No matching tenants');
  await expect(pager, 'D54: no pager while the search matches nothing').toBeHidden();
  await search.fill('');
  await expect(pager).toBeVisible();
  await expect(status).toHaveText('Page 1 of 2 · 26 matching records');
  await expect(previous).toBeDisabled();
  await expect(next).toBeEnabled();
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

test('a soft-limit warning colors the meter and an equivalent quota preserves every byte', async ({ page }) => {
  await installAetherFlowMocks(page);
  const exact = 4 * 1024 ** 4 + 1;
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: [
    { user_id: 7, username: 'north', quota_bytes: exact, used_bytes: 3 * 1024 ** 4,
      soft_limit_bytes: 2 * 1024 ** 4, status: 'warning', configured: true, source: 'manual' },
  ] } }));
  let sent: unknown;
  await page.route('**/api/v1/admin/quotas/7', route => {
    sent = route.request().postDataJSON();
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=quotas');
  const row = page.locator('[data-quota-row]').filter({ hasText: 'north' });
  const bar = row.getByRole('progressbar');
  await expect(bar).toHaveAttribute('data-tone', 'warn');
  const statusChip = row.locator('.af-qt-status-chip');
  await expect(statusChip).toHaveText('Warning');
  await expect(statusChip).toHaveAttribute('data-tone', 'warn');
  const warnRuleColor = await page.evaluate(() => {
    const probe = document.createElement('span');
    probe.style.color = 'var(--af-v2-warn-rule)';
    document.body.appendChild(probe);
    const color = getComputedStyle(probe).color;
    probe.remove();
    return color;
  });
  await expect(bar.locator('.af-v2-meter-fill')).toHaveCSS('background-color', warnRuleColor);
  await openQuotaEditor(row);
  await expect(row).toContainText(`${exact.toLocaleString('en-US')} B`);
  const allocation = row.getByLabel('Allocated disk space');
  await expect(allocation).toHaveValue('4.398046511105 TB');
  await allocation.fill(`${exact} B`);
  await row.getByRole('button', { name: 'Apply quota', exact: true }).click();
  await expect.poll(() => sent).toEqual({ quota_bytes: exact, source: 'manual' });
});

test('Edit limit toggle supports multiple open rows, retains drafts when collapsed, and Escape does not discard', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        { user_id: 1, username: 'alex', quota_bytes: 4 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
        { user_id: 2, username: 'maya', quota_bytes: 2 * 1024 ** 4, used_bytes: 512 * 1024 ** 3, configured: true, status: 'active', source: 'manual' },
      ],
    },
  }));
  await page.goto('/?tab=quotas');
  const rows = page.locator('[data-quota-row="true"]');
  const alexRow = rows.filter({ has: page.getByRole('heading', { name: 'alex · #1', exact: true }) });
  const mayaRow = rows.filter({ has: page.getByRole('heading', { name: 'maya · #2', exact: true }) });

  await openQuotaEditor(alexRow);
  await openQuotaEditor(mayaRow);
  await expect(rows.locator('input[type="text"]')).toHaveCount(2);

  const alexInput = alexRow.getByLabel('Allocated disk space', { exact: true });
  await alexInput.fill('6 TiB');
  // Escape inside the input must not discard the draft.
  await alexInput.press('Escape');
  await expect(alexInput).toHaveValue('6 TiB');

  // Collapsing a dirty row keeps the draft and surfaces an "Unsaved change" indicator.
  const alexToggle = alexRow.getByRole('button', { name: 'Edit limit', exact: true });
  await alexToggle.click();
  await expect(alexToggle).toHaveAttribute('aria-expanded', 'false');
  await expect(alexRow.getByText('Unsaved change', { exact: true })).toBeVisible();
  // Maya's editor remains open independently.
  await expect(mayaRow.getByLabel('Allocated disk space', { exact: true })).toBeVisible();

  // Re-expanding restores the unsaved draft; Discard changes clears it.
  await openQuotaEditor(alexRow);
  await expect(alexInput).toHaveValue('6 TiB');
  await alexRow.getByRole('button', { name: 'Discard changes', exact: true }).click();
  await expect(alexInput).toHaveValue('4 TiB');
  await alexToggle.click();
  await expect(alexRow.getByText('Unsaved change', { exact: true })).toHaveCount(0);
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

test('More actions popover triggers Scan Disk via keyboard and restores focus on Escape', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const scans: number[] = [];
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        { user_id: 3, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
      ],
    },
  }));
  await page.route('**/api/v1/admin/quotas/3/refresh', route => {
    expect(route.request().method()).toBe('POST');
    scans.push(3);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=quotas');
  const row = page.locator('[data-quota-row="true"]').filter({
    has: page.getByRole('heading', { name: 'sam · #3', exact: true }),
  });
  const menuTrigger = row.getByRole('button', { name: 'More actions for sam', exact: true });
  await expect(menuTrigger).toHaveAttribute('aria-expanded', 'false');

  // Open via keyboard and dismiss with Escape -> focus returns to trigger.
  await menuTrigger.focus();
  await menuTrigger.press('Enter');
  await expect(menuTrigger).toHaveAttribute('aria-expanded', 'true');
  const menu = page.getByRole('menu', { name: 'More actions for sam', exact: true });
  const scanItem = menu.getByRole('menuitem', { name: 'Scan disk', exact: true });
  await expect(scanItem).toBeVisible();
  await expect(scanItem).toBeFocused();

  // B3.1 / B5.2, changed by WO-r6 D35: the popover opens below its trigger, or above it when there's no room below
  // (here the only row of a 1-row page, with the pager right under it); it never covers its trigger or the pager,
  // and it does not occlude "Edit limit".
  await expectMenuPlacement(page, menuTrigger, menu, 'only row of a 1-row page');

  const editLimit = row.getByRole('button', { name: 'Edit limit', exact: true });
  const editBox = await editLimit.boundingBox();
  expect(editBox, 'Edit limit button box').not.toBeNull();
  const hitEditLimit = await editLimit.evaluate((button, point) => {
    const hit = document.elementFromPoint(point.x, point.y);
    return hit !== null && (hit === button || button.contains(hit));
  }, { x: editBox!.x + editBox!.width / 2, y: editBox!.y + editBox!.height / 2 });
  expect(hitEditLimit, 'elementFromPoint at centre of Edit limit returns that button').toBe(true);

  await page.keyboard.press('Escape');
  await expect(menuTrigger).toHaveAttribute('aria-expanded', 'false');
  await expect(menuTrigger).toBeFocused();

  // Re-open via keyboard and activate Scan Disk with Enter.
  await menuTrigger.press('Enter');
  await expect(scanItem).toBeFocused();
  await page.keyboard.press('Enter');
  await expect.poll(() => scans).toEqual([3]);
  await expect(page.getByRole('status').filter({ hasText: /Disk usage reconciled/ })).toBeVisible();
});

test('Quotas defers validation alert until blur, disables Apply while invalid, and exposes sr-only cell labels', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        {
          user_id: 3,
          username: 'sam',
          quota_bytes: 2 * 1024 ** 4,
          used_bytes: Math.round(1.72 * 1024 ** 4),
          soft_limit_bytes: Math.round(1.6 * 1024 ** 4),
          grace_status: '6d remaining',
          updated_at: '2026-12-03T02:34:00Z',
          configured: true,
          status: 'warning',
          source: 'runner',
        },
      ],
    },
  }));

  await page.goto('/?tab=quotas');
  await expect(page.locator('.af-v2-panel-head .af-v2-meta')).toHaveText('1 record');
  const row = page.locator('[data-quota-row="true"]').filter({
    has: page.getByRole('heading', { name: 'sam · #3', exact: true }),
  });
  await expect(row).toBeVisible();

  // B3.1: sr-only labels for Soft limit, Grace, Last scan, and Source while keeping h3 exact.
  await expect(row.locator('.af-qt-soft .sr-only')).toHaveText(/^Soft limit:\s*$/);
  await expect(row.locator('.af-qt-grace .sr-only')).toHaveText(/^Grace:\s*$/);
  await expect(row.locator('.af-qt-scan .sr-only')).toHaveText(/^Last scan:\s*$/);
  await expect(row.locator('.af-qt-who-text > .sr-only')).toHaveText('Source: Runner');

  // B3.12: aria-controls only emitted while editor strip is mounted.
  const toggle = row.getByRole('button', { name: 'Edit limit', exact: true });
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(toggle).not.toHaveAttribute('aria-controls', /.+/);

  await openQuotaEditor(row);
  await expect(toggle).toHaveAttribute('aria-controls', /.+/);

  const input = row.getByLabel('Allocated disk space', { exact: true });
  const apply = row.getByRole('button', { name: 'Apply quota', exact: true });

  // B3.2: no assertive alert or aria-invalid while typing an invalid draft.
  await input.fill('not-a-size');
  await expect(row.getByRole('alert')).toHaveCount(0);
  await expect(input).not.toHaveAttribute('aria-invalid', 'true');
  await expect(apply).toBeEnabled();

  // Blurring reveals the alert, sets aria-invalid, and disables Apply until edited.
  await input.blur();
  await expect(row.getByRole('alert')).toBeVisible();
  await expect(row.getByRole('alert')).toContainText('Enter a positive size with a unit');
  await expect(input).toHaveAttribute('aria-invalid', 'true');
  await expect(apply).toBeDisabled();

  // Editing to a valid size clears the alert and re-enables Apply.
  await input.fill('3 TiB');
  await expect(row.getByRole('alert')).toHaveCount(0);
  await expect(input).not.toHaveAttribute('aria-invalid', 'true');
  await expect(apply).toBeEnabled();
});

test('B3.2 / B3.3: Tab from an invalid limit lands on an aria-disabled "Apply quota", and "Edit limit" is described by its row heading', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const writes: string[] = [];
  await page.route('**/api/v1/admin/quotas**', async route => {
    if (route.request().method() !== 'GET') {
      writes.push(`${route.request().method()} ${route.request().url()}`);
      await route.fulfill({ status: 500, json: { message: 'unexpected write' } });
      return;
    }
    await route.fulfill({
      json: {
        quotas: [
          { user_id: 3, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: Math.round(1.72 * 1024 ** 4), configured: true, status: 'active', source: 'runner' },
          { user_id: 4, username: 'jordan', quota_bytes: 2 * 1024 ** 4, used_bytes: Math.round(0.88 * 1024 ** 4), configured: true, status: 'active', source: 'manual' },
        ],
      },
    });
  });

  await page.goto('/?tab=quotas');
  const row = page.locator('[data-quota-row="true"]').filter({
    has: page.getByRole('heading', { name: 'sam · #3', exact: true }),
  });
  await expect(row).toBeVisible();

  // B3.3: every row's toggle keeps the accessible name "Edit limit" and is described by its own row heading.
  const toggles = page.getByRole('button', { name: 'Edit limit', exact: true });
  await expect(toggles).toHaveCount(2);
  for (const [i, heading] of ['sam · #3', 'jordan · #4'].entries()) {
    const describedBy = await toggles.nth(i).getAttribute('aria-describedby');
    expect(describedBy, `Edit limit ${i} has aria-describedby`).toBeTruthy();
    const target = page.locator(`[id="${describedBy!.split(/\s+/)[0]}"]`);
    await expect(target, `Edit limit ${i} is described by its row heading`).toHaveCount(1);
    await expect(target).toHaveAccessibleName(heading);
    await expect(toggles.nth(i)).toHaveAccessibleDescription(new RegExp(`^${heading.split(' · ')[0]}`));
  }

  await openQuotaEditor(row);
  const input = row.getByLabel('Allocated disk space', { exact: true });
  const apply = row.getByRole('button', { name: 'Apply quota', exact: true });
  await input.fill('abc');
  await page.keyboard.press('Tab');
  await expect(row.getByRole('alert')).toBeVisible();
  await expect(apply, 'Tab from an invalid value lands on Apply quota').toBeFocused();
  await expect(apply).toHaveAttribute('aria-disabled', 'true');
  await expect(apply).toBeDisabled();
  await expect(apply, 'native disabled is kept for the in-flight save only').not.toHaveAttribute('disabled', /.*/);

  // Activating the aria-disabled button does not send a write.
  await page.keyboard.press('Enter');
  await page.keyboard.press('Space');
  await apply.click({ force: true });
  await page.waitForTimeout(300);
  expect(writes, 'no quota write for an invalid value').toEqual([]);
  await expect(row.getByRole('alert')).toBeVisible();

  // A valid value clears the error and the disabled state.
  await input.fill('3 TiB');
  await expect(row.getByRole('alert')).toHaveCount(0);
  await expect(apply).not.toHaveAttribute('aria-disabled', 'true');
  await expect(apply).toBeEnabled();
});

test('Quotas failed initial load shows dash tiles and forbidden remote peer hides tiles and list', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const wgKey = Buffer.alloc(32, 9).toString('base64');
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
          updated_at: '2026-12-03T02:00:00Z',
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
  let failQuotas = true;
  await page.route('**/api/v1/admin/quotas', route => (failQuotas
    ? route.fulfill({ status: 503, json: { message: 'Storage quota daemon did not respond' } })
    : route.fulfill({ json: { quotas: quotaRows(3) } })));

  await page.goto('/?tab=quotas');
  const errorCallout = page.locator('.af-v2-callout[data-tone="bad"][role="alert"]');
  await expect(errorCallout).toBeVisible();
  await expect(errorCallout).toContainText('Storage quota daemon did not respond');
  await expect(errorCallout.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
  const emptyPanel = page.locator('.af-quotas .af-empty');
  await expect(emptyPanel).toBeVisible();
  await expect(emptyPanel).toContainText("Couldn't load tenants");
  await expect(emptyPanel.locator('svg')).toBeVisible();
  await expect(page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true })).toHaveCount(0);
  await expect(page.getByRole('navigation', { name: 'Storage quotas', exact: true })).toHaveCount(0);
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
  // WO-r8 B123.3 [SA7][SB3]: the error tiles keep their loaded height, so nothing jumps on failure or recovery.
  const tileHeights = () => statTiles.evaluateAll(tiles => tiles.map(tile => Math.round(tile.getBoundingClientRect().height * 10) / 10));
  const errorHeights = await tileHeights();
  failQuotas = false;
  await errorCallout.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.locator('[data-quota-row="true"]')).toHaveCount(3);
  await expect(statTiles.first().locator('.af-v2-stat-value')).not.toHaveText('—');
  const loadedHeights = await tileHeights();
  errorHeights.forEach((h, i) => expect(Math.abs(h - loadedHeights[i]), `B123.3: Quotas tile ${i + 1} is ${h}px in the error state and ${loadedHeights[i]}px loaded`).toBeLessThanOrEqual(0.5));

  // Switching to a peer without Users permission hides stat tiles, search toolbar, and list,
  // and names quotas in the forbidden callout (B3.4).
  const switcher = page.getByTestId('server-switcher');
  await expect(switcher).toBeVisible();
  await switcher.selectOption('peer-locked');
  const forbiddenCallout = page.locator('.af-v2-callout[data-tone="warn"]');
  await expect(forbiddenCallout).toBeVisible();
  await expect(forbiddenCallout).toContainText("You don't have permission to manage quotas on locked.example.com.");
  await expect(page.locator('.af-v2-stats')).toHaveCount(0);
  await expect(page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true })).toHaveCount(0);
  await expect(page.locator('[data-quota-row="true"]')).toHaveCount(0);
});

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

for (const theme of ['dark', 'light'] as const) {
  test(`D35: the Quotas row menu is an overlay and opens above the last row, below a middle row (${theme})`, async ({ page }) => {
    test.setTimeout(90_000);
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-theme', value), theme);
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
    let quotas = d35Quotas(25);
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas } }));
    const rows = page.locator('[data-quota-row="true"]');
    const openMenu = async (name: string) => {
      const row = rows.filter({ has: page.getByRole('heading', { name: new RegExp(`^${name} · #\\d+$`) }) });
      const trigger = row.getByRole('button', { name: `More actions for ${name}`, exact: true });
      await trigger.scrollIntoViewIfNeeded();
      await trigger.click();
      await expect(trigger).toHaveAttribute('aria-expanded', 'true');
      return { trigger, menu: page.getByRole('menu', { name: `More actions for ${name}`, exact: true }) };
    };
    const closeMenu = async (trigger: Locator) => {
      await page.keyboard.press('Escape');
      await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    };
    const scrollMain = (to: 'top' | 'bottom' | number) => page.evaluate((where) => {
      const main = document.querySelector('main[data-scroller="main"]') as HTMLElement;
      main.scrollTop = where === 'top' ? 0 : where === 'bottom' ? main.scrollHeight : where;
    }, to);

    for (const step of [
      { width: 1440, height: 900, touch: false },
      { width: 1024, height: 768, touch: false },
      { width: 390, height: 844, touch: true },
    ]) {
      const at = `${theme} ${step.width}x${step.height}`;
      await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), step.touch);
      await page.setViewportSize({ width: step.width, height: step.height });
      quotas = d35Quotas(25);
      await page.goto('/?tab=quotas');
      await expect(rows).toHaveCount(25);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      // Last row of a full page, scrolled to the end of the list: opens above, clear of the pager.
      await scrollMain('bottom');
      let opened = await openMenu('tenant-25');
      expect(await expectMenuPlacement(page, opened.trigger, opened.menu, `last row, ${at}`), `last row opens above (${at})`).toBe('above');
      const look = await menuLook(opened.menu, theme);
      expect(look.shadow, `menu uses --af-v2-shadow-popover (${at})`).toBe(look.wantShadow);
      expect(look.shadow, `menu has a shadow (${at})`).not.toBe('none');
      expect(look.borders, `menu has a 1px border (${at})`).toEqual(['1px', '1px', '1px', '1px']);
      expect(look.styles, `menu border is solid (${at})`).toEqual(['solid', 'solid', 'solid', 'solid']);
      expect(look.colors, `menu border is the shared overlay line --af-border-overlay (${at})`).toEqual([look.wantBorder, look.wantBorder, look.wantBorder, look.wantBorder]);
      expect(look.background, `menu surface is opaque (${at})`).not.toMatch(/^rgba\(.*, 0\)$|transparent/);
      expect(look.background, `menu uses ${theme === 'dark' ? '--af-v2-surface-3 (B123.1)' : 'the overlay surface --af-surface-overlay'} (${at})`).toBe(look.wantSurface);
      test.info().annotations.push({ type: 'D35 look', description: `${at}: bg ${look.background} shadow ${look.shadow}` });
      await closeMenu(opened.trigger);

      // A middle row with room below still opens below.
      await scrollMain('top');
      const middle = step.width >= 1024 ? 'tenant-03' : 'tenant-02';
      await rows.filter({ has: page.getByRole('heading', { name: new RegExp(`^${middle} · #`) }) }).evaluate(row => row.scrollIntoView({ block: 'center' }));
      opened = await openMenu(middle);
      expect(await expectMenuPlacement(page, opened.trigger, opened.menu, `middle row, ${at}`), `middle row opens below (${at})`).toBe('below');
      await closeMenu(opened.trigger);

      // The only row of a 1-row page: never over the pager or its trigger.
      quotas = d35Quotas(1);
      await page.getByRole('button', { name: 'Refresh quotas', exact: true }).click();
      await expect(rows).toHaveCount(1);
      await scrollMain('top');
      opened = await openMenu('tenant-01');
      await expectMenuPlacement(page, opened.trigger, opened.menu, `1-row page, ${at}`);
      await closeMenu(opened.trigger);
    }
  });
}

test('O6: Quotas pins the round-7 usage copy: "<used> used" with no limit, "Not configured" once per no-limit tenant', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        { user_id: 3, username: 'sam', quota_bytes: 2 * 1024 ** 4, used_bytes: 1024 ** 4, configured: true, status: 'active', source: 'runner' },
        { user_id: 7, username: 'nolimit', quota_bytes: 0, used_bytes: 512 * 1024 ** 3, configured: false, status: 'unconfigured', source: 'manual' },
      ],
    },
  }));
  await page.goto('/?tab=quotas');
  const rowFor = (name: string, id: number) => page.locator('[data-quota-row="true"]').filter({
    has: page.getByRole('heading', { name: `${name} · #${id}`, exact: true }),
  });
  const open = rowFor('nolimit', 7);
  await expect(open).toHaveCount(1);
  // "<used> used": the amount and the word, nothing about a limit.
  await expect(open.getByText(/^\S+ \S+ used$/)).toBeVisible();
  await expect(open.getByText(/ of /)).toHaveCount(0);
  // "Not configured" once (Status), not repeated in the usage line.
  await expect(open.getByText(/Not configured/)).toHaveCount(1);
  // A limited tenant keeps "<used> of <limit>" and no "used" suffix.
  const limited = rowFor('sam', 3);
  await expect(limited.getByText(/^\S+ \S+ of \S+ \S+$/)).toBeVisible();
  await expect(limited.getByText(/ used$/)).toHaveCount(0);
  await expect(limited.getByText(/Not configured/)).toHaveCount(0);
});

test('B123.4: the Used tile\'s "% of allocated" counts only tenants with a limit (a no-limit tenant\'s usage would read past 100%)', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({
    json: {
      quotas: [
        // 0.5 GiB of a 1 GiB limit: 50% of allocated.
        { user_id: 3, username: 'sam', quota_bytes: 1024 ** 3, used_bytes: 512 * 1024 ** 2, configured: true, status: 'active', source: 'runner' },
        // No limit: 10 GiB used counts in neither the usage nor the allocation (round 8 read 1050%).
        { user_id: 7, username: 'nolimit', quota_bytes: 0, used_bytes: 10 * 1024 ** 3, configured: false, status: 'unconfigured', source: 'manual' },
      ],
    },
  }));
  await page.goto('/?tab=quotas');
  await expect(page.locator('[data-quota-row="true"]')).toHaveCount(2);
  const used = page.locator('.af-quotas .af-v2-stat').filter({ has: page.locator('.af-v2-stat-label', { hasText: /^Used$/ }) });
  await expect(used).toHaveCount(1);
  await expect(used.locator('.af-v2-stat-sub')).toHaveText('50% of allocated');
  const fill = await used.locator('.af-v2-meter-fill, [class*="meter"] [style]').first().evaluate(el => {
    const meter = (el.closest('.af-v2-meter') as HTMLElement | null) ?? (el.parentElement as HTMLElement);
    return el.getBoundingClientRect().width / meter.getBoundingClientRect().width;
  });
  expect(Math.abs(fill - 0.5), `the Used meter is half full (${(fill * 100).toFixed(1)}%)`).toBeLessThanOrEqual(0.02);
});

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
for (const lang of ['en', 'de'] as const) {
  test(`B123.4: each "Needs attention" clause carries its own dot and tone, none for a 0 count, and a wrap keeps a dot with its clause (${lang})`, async ({ page }) => {
    test.setTimeout(120_000);
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    let fixture = b1234Quotas(1, 1);
    await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: fixture } }));
    const summary: string[] = [];
    let wrapped = 0;
    for (const counts of [{ soft: 1, hard: 1 }, { soft: 2, hard: 0 }, { soft: 0, hard: 1 }, { soft: 0, hard: 0 }, { soft: 12, hard: 3 }]) {
      fixture = b1234Quotas(counts.soft, counts.hard);
      const clauses = attentionClauses(lang, counts.soft, counts.hard);
      for (const size of [{ width: 1440, height: 900, touch: false }, { width: 1024, height: 768, touch: false }, { width: 390, height: 844, touch: true }]) {
        const at = `${lang} soft ${counts.soft} hard ${counts.hard} at ${size.width}`;
        await page.addInitScript((touch) => window.localStorage.setItem('aetherflow-touch-mode', touch ? 'on' : 'off'), size.touch);
        await page.setViewportSize({ width: size.width, height: size.height });
        await page.goto('/?tab=quotas');
        await expect(page.locator('[data-quota-row="true"]')).toHaveCount(fixture.length);
        const sub = page.locator('.af-quotas .af-v2-stat .af-v2-stat-sub:not(.af-v2-stat-reserve)').filter({ hasText: clauses.hard });
        await expect(sub).toHaveCount(1);
        await page.waitForTimeout(200);
        const m = await sub.evaluate((el, { clauses }) => {
          const nodes: Array<{ node: Text; start: number }> = [];
          let text = '';
          const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
            nodes.push({ node, start: text.length });
            text += node.textContent || '';
          }
          const locate = (clause: string) => {
            const index = text.indexOf(clause);
            if (index < 0) return null;
            // A start resolves to the node the offset begins; an end to the node it closes (an end at a node
            // boundary must not reach into the next node, which would take in the next clause's dot).
            const at = (offset: number, end: boolean) => {
              const hit = nodes.filter(n => (end ? n.start < offset : n.start <= offset)).pop()!;
              return [hit.node, offset - hit.start] as const;
            };
            const range = document.createRange();
            range.setStart(...at(index, false));
            range.setEnd(...at(index + clause.length, true));
            const boxes = Array.from(range.getClientRects()).filter(b => b.width > 0.5);
            return { first: boxes[0], lines: new Set(boxes.map(b => Math.round(b.top + b.height / 2))).size };
          };
          const probe = (tone: string) => {
            const dot = document.createElement('span');
            dot.className = 'af-v2-dot';
            dot.setAttribute('data-tone', tone);
            el.appendChild(dot);
            const color = getComputedStyle(dot).backgroundColor;
            dot.remove();
            return color;
          };
          const tones = { warn: probe('warn'), bad: probe('bad') };
          const dots = (Array.from(el.querySelectorAll('.af-v2-dot')) as HTMLElement[])
            .filter(d => d.getClientRects().length > 0 && getComputedStyle(d).visibility === 'visible')
            .map(d => {
              const b = d.getBoundingClientRect();
              return { left: b.left, right: b.right, mid: (b.top + b.bottom) / 2, color: getComputedStyle(d).backgroundColor, hidden: Boolean(d.closest('[aria-hidden="true"]')) };
            });
          // A clause can only stay on one line when it (with a dot and its gap) fits the sub-line's content width.
          const cs = getComputedStyle(el);
          const room = el.clientWidth - (parseFloat(cs.paddingLeft) || 0) - (parseFloat(cs.paddingRight) || 0);
          const natural = (clause: string) => {
            const span = document.createElement('span');
            span.style.whiteSpace = 'nowrap';
            span.style.position = 'absolute';
            span.textContent = clause;
            el.appendChild(span);
            const w = span.getBoundingClientRect().width;
            span.remove();
            return w;
          };
          const place = (clause: string) => {
            const c = locate(clause);
            if (!c || !c.first) return null;
            return { left: c.first.left, top: c.first.top, bottom: c.first.bottom, lines: c.lines, fitsLine: natural(clause) + 16 <= room };
          };
          return { text: text.replace(/\s+/g, ' ').trim(), soft: place(clauses.soft), hard: place(clauses.hard), dots, tones };
        }, { clauses });
        expect(m.soft, `the soft-limit clause "${clauses.soft}" is shown at ${at} (text "${m.text}")`).not.toBeNull();
        expect(m.hard, `the hard-limit clause "${clauses.hard}" is shown at ${at} (text "${m.text}")`).not.toBeNull();
        expect(m.tones.warn, 'the amber and rose dot tones differ').not.toBe(m.tones.bad);
        const dotFor = (clause: { left: number; top: number; bottom: number }) => m.dots.filter(d => d.right <= clause.left + 0.5 && clause.left - d.right <= 12 && d.mid >= clause.top && d.mid <= clause.bottom);
        const expected: Array<{ name: string; count: number; at: { left: number; top: number; bottom: number; lines: number; fitsLine: boolean }; tone: string }> = [
          { name: 'soft-limit', count: counts.soft, at: m.soft!, tone: m.tones.warn },
          { name: 'hard-limit', count: counts.hard, at: m.hard!, tone: m.tones.bad },
        ];
        for (const clause of expected) {
          const own = dotFor(clause.at);
          if (clause.count > 0) {
            expect.soft(own.length, `B123.4: the ${clause.name} clause has its own dot right before it, on its line, at ${at}`).toBe(1);
            if (own.length === 1) expect.soft(own[0].color, `B123.4: the ${clause.name} clause's dot has its tone at ${at}`).toBe(clause.tone);
          } else {
            expect.soft(own.length, `B123.4: the ${clause.name} clause has a 0 count and no dot at ${at}`).toBe(0);
          }
          if (clause.at.fitsLine) expect.soft(clause.at.lines, `B123.4: the ${clause.name} clause wraps as one unit at ${at}`).toBe(1);
          else summary.push(`${at}: the ${clause.name} clause is wider than the sub-line`);
        }
        expect.soft(m.dots.length, `B123.4: one dot per non-zero clause at ${at}`).toBe((counts.soft > 0 ? 1 : 0) + (counts.hard > 0 ? 1 : 0));
        expect.soft(m.dots.every(d => d.hidden), `B123.4: the dots are hidden from assistive tech at ${at}`).toBe(true);
        const twoLines = Math.abs(m.soft!.top - m.hard!.top) > 4;
        if (twoLines) wrapped += 1;
        summary.push(`${at}: ${m.dots.length} dot(s), ${twoLines ? 'wrapped' : 'one line'}`);
      }
    }
    test.info().annotations.push({ type: 'B123.4', description: `${summary.join(' | ')} | wrapped cases ${wrapped}` });
  });
}

test('Quotas keeps a persistent role="status" live region across no-match searches and clears', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: quotaRows(3) } }));

  await page.goto('/?tab=quotas');
  await expect(page.locator('[data-quota-row="true"]')).toHaveCount(3);
  const pagerNav = page.getByRole('navigation', { name: 'Storage quotas', exact: true });
  await expect(pagerNav).toHaveCount(1);

  const status = page.locator('.af-quotas .af-v2-pager-status[role="status"]');
  await expect(status).toHaveCount(1);
  await expect(status).toBeVisible();
  await expect(status).toHaveText('Page 1 of 1 · 3 matching records');
  const statusHandle = await status.elementHandle();

  const search = page.getByPlaceholder('Search tenants, IDs or quota status', { exact: true });
  await search.fill('zzzz-no-match');
  await expect(page.locator('.af-quotas .af-empty').filter({ visible: true })).toBeVisible();
  await expect(pagerNav, 'navigation landmark is removed while hidden in no-match').toHaveCount(0);
  await expect(status).toHaveCount(1);
  await expect(status).toHaveText('0 matching records');
  await expect(status.locator('xpath=ancestor::*[contains(@class, "sr-only")]')).toHaveCount(1);
  expect(await status.evaluate((el, h) => el === h && el.isConnected, statusHandle), 'same status node stays mounted in no-match').toBe(true);

  await search.fill('');
  await expect(page.locator('[data-quota-row="true"]')).toHaveCount(3);
  await expect(pagerNav).toHaveCount(1);
  await expect(status).toBeVisible();
  await expect(status).toHaveText('Page 1 of 1 · 3 matching records');
  expect(await status.evaluate((el, h) => el === h && el.isConnected, statusHandle), 'same status node stays mounted on clear').toBe(true);
});

test('Quotas hides the generic units hint while an invalid limit error is shown', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/quotas', route => route.fulfill({ json: { quotas: quotaRows(2) } }));

  await page.goto('/?tab=quotas');
  const first = page.locator('[data-quota-row="true"]').first();
  await openQuotaEditor(first);

  const hint = first.locator('.af-qt-draft-state');
  const error = first.locator('.af-qt-field-error[role="alert"]');
  const input = first.getByLabel('Allocated disk space', { exact: true });
  await expect(hint).toBeVisible();
  await expect(error).toHaveCount(0);

  await input.fill('500 bananas');
  await input.blur();
  await expect(error).toBeVisible();
  await expect(hint, 'generic units hint hides when the validation error is shown').toHaveCount(0);

  await input.fill('2 TiB');
  await expect(error).toHaveCount(0);
  await expect(hint, 'hint returns once the value is edited cleanly').toBeVisible();
});
