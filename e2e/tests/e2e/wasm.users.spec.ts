import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { routeLockedPeer } from './support/lockedPeer';

// WO-r8 B123.2: the Users intro line in every state that has no loaded directory (keys-B2 round 8 `Users.ledeNeutral`).
const USERS_NEUTRAL_LEDE = 'Accounts that can sign in to this server, with their role and two-factor status.';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

test('user role save keeps its acknowledged baseline through held and failed list reads', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.addInitScript(() => {
    const outcomes: string[] = [];
    (window as Window & { __userReads?: string[] }).__userReads = outcomes;
    const fetch = window.fetch.bind(window);
    window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(input instanceof Request ? input.url : String(input), location.href);
      const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
      if (url.pathname !== '/api/v1/admin/users' || method.toUpperCase() !== 'GET') return fetch(input, init);
      const index = outcomes.push('pending') - 1;
      const settle = (outcome: string) => { if (outcomes[index] === 'pending') outcomes[index] = outcome; };
      const signal = init?.signal;
      if (signal?.aborted) settle('aborted');
      else signal?.addEventListener('abort', () => settle('aborted'), { once: true });
      return fetch(input, init).then(response => { settle('finished'); return response; }, (error: unknown) => { settle('failed'); throw error; });
    };
  });
  const oldReadStarted = deferred();
  const releaseOldRead = deferred();
  const oldReadFinished = deferred();
  const saveStarted = deferred();
  const releaseSave = deferred();
  const newReadStarted = deferred();
  const releaseNewRead = deferred();
  const server = [
    { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin' },
    { id: 2, username: 'teammate', email: 'teammate@example.com', role: 'user' },
  ];
  const writes: { path: string; body: { role: string } }[] = [];
  let holdNextRead = false;
  let saveAcknowledged = false;
  let holdPostSaveRead = true;
  await page.route('**/api/v1/admin/users**', async route => {
    const request = route.request();
    if (request.method() === 'GET') {
      const snapshot = server.map(user => ({ ...user }));
      if (holdNextRead) {
        holdNextRead = false;
        oldReadStarted.resolve();
        await releaseOldRead.promise;
        await route.fulfill({ json: { users: snapshot } }).catch(() => {});
        oldReadFinished.resolve();
        return;
      }
      if (saveAcknowledged) {
        if (holdPostSaveRead) {
          holdPostSaveRead = false;
          newReadStarted.resolve();
          await releaseNewRead.promise;
        }
        return route.fulfill({ status: 503, json: { message: 'User list refresh failed' } }).catch(() => {});
      }
      return route.fulfill({ json: { users: snapshot } });
    }
    expect(request.method()).toBe('PUT');
    const body = request.postDataJSON() as { role: string };
    writes.push({ path: new URL(request.url()).pathname, body });
    if (writes.length === 1) {
      saveStarted.resolve();
      await releaseSave.promise;
    }
    server[1].role = body.role;
    saveAcknowledged = true;
    return route.fulfill({ json: { message: 'Role updated successfully' } });
  });
  try {
    await page.goto('/?tab=users');
    const grid = page.getByRole('grid', { name: 'User directory', exact: true });
    const teammate = grid.getByRole('row').filter({ hasText: 'teammate' });
    await expect(teammate).toBeVisible();
    holdNextRead = true;
    await page.getByRole('button', { name: 'Refresh users', exact: true }).click();
    await oldReadStarted.promise;
    const staleReadIndex = await page.evaluate(() => (window as Window & { __userReads?: string[] }).__userReads?.lastIndexOf('pending') ?? -1);
    expect(staleReadIndex).toBeGreaterThanOrEqual(0);
    await teammate.click();
    const dialog = page.getByRole('dialog', { name: 'Manage user', exact: true });
    const role = dialog.getByRole('combobox', { name: 'Role', exact: true });
    const save = dialog.getByRole('button', { name: 'Update role', exact: true });
    await expect(role).toHaveValue('user');
    // WO-r8 O6: pin the round-7 draft copy (singular), so a regression to "Unsaved changes" fails.
    await expect(dialog.getByText('Unsaved change', { exact: true })).toHaveCount(0);
    await role.selectOption('admin');
    await expect(dialog.getByText('Unsaved change', { exact: true })).toBeVisible();
    await expect(dialog.getByText('Unsaved changes', { exact: true })).toHaveCount(0);
    await save.click();
    await saveStarted.promise;
    // An explicit reversion while PUT is pending is still a newer edit.
    await role.selectOption('user');
    releaseSave.resolve();
    await expect(page.getByRole('status').filter({ hasText: /^User role updated$/ })).toBeVisible();
    await newReadStarted.promise;
    await expect.poll(() => page.evaluate(index => (window as Window & { __userReads?: string[] }).__userReads?.[index], staleReadIndex)).toBe('aborted');
    await expect(role).toHaveValue('user');
    await expect(save).toBeEnabled();
    releaseOldRead.resolve();
    await oldReadFinished.promise;
    await expect(role).toHaveValue('user');
    releaseNewRead.resolve();
    await expect(page.locator('[role="alert"]').filter({ hasText: 'User list refresh failed' })).toBeVisible();
    await expect(role).toHaveValue('user');
    await dialog.getByRole('button', { name: 'Discard changes', exact: true }).click();
    await expect(role).toHaveValue('admin');
    await expect(save).toBeDisabled();
    // Reopen the same identity after the failed read: the grid mirror must also
    // contain the acknowledged row, not the old typed-resource snapshot.
    await page.keyboard.press('Escape');
    await expect(dialog).not.toBeVisible();
    await expect(grid.getByRole('row').filter({ hasText: 'admin@example.com' })).toHaveCount(1);
    await teammate.click();
    await expect(role).toHaveValue('admin');
    await role.selectOption('user');
    await save.click();
    await expect.poll(() => writes.length).toBe(2);
    await expect(save).toBeDisabled();
    expect(writes).toEqual([
      { path: '/api/v1/admin/users/2/role', body: { role: 'admin' } },
      { path: '/api/v1/admin/users/2/role', body: { role: 'user' } },
    ]);
    expect(server[1]).toMatchObject({ id: 2, username: 'teammate', role: 'user' });
  } finally {
    releaseOldRead.resolve();
    releaseSave.resolve();
    releaseNewRead.resolve();
  }
});

test('accepted user deletion refreshes the directory and reports pending storage cleanup', async ({ page }) => {
  await installAetherFlowMocks(page);
  const admin = { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin' };
  const member = { id: 2, username: 'teammate', email: 'teammate@example.com', role: 'user' };
  let removed = false;
  await page.route('**/api/v1/admin/users', route =>
    route.fulfill({ json: { users: removed ? [admin] : [admin, member] } }),
  );
  await page.route('**/api/v1/admin/users/2', route => {
    expect(route.request().method()).toBe('DELETE');
    removed = true;
    return route.fulfill({
      status: 202,
      json: {
        message: 'User deleted. Storage cleanup is pending.',
        cleanup_pending: true,
        pending_cleanup_count: 1,
      },
    });
  });

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  const row = grid.getByRole('row').filter({ hasText: 'teammate' });
  await expect(row).toBeVisible();
  await row.click();
  await page.getByRole('dialog', { name: 'Manage user' })
    .getByRole('button', { name: 'Delete user', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: 'Permanently delete this user?' });
  await expect(confirm).toContainText('teammate');
  await expect(confirm).toContainText('teammate@example.com');
  await confirm.getByRole('button', { name: 'Delete user', exact: true }).click();
  await expect(page.getByRole('alert').filter({
    hasText: /^User deleted\. Storage cleanup is pending\.$/,
  })).toBeVisible();
  await expect(row).toHaveCount(0);
});

test('user drawer highlights the selected row, returns focus on Escape, and protects the signed-in admin account', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: true },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const refresh = page.getByRole('button', { name: 'Refresh users', exact: true });
  await expect(refresh).toBeVisible();
  await expect(refresh).not.toHaveAttribute('data-variant', /.*/);

  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  const samTrigger = grid.getByRole('button', { name: 'Details · sam', exact: true });
  const samRow = grid.getByRole('row').filter({
    has: page.getByRole('button', { name: 'Details · sam', exact: true }),
  });
  await expect(samTrigger).toBeVisible();
  await expect(samTrigger).toHaveAccessibleDescription(/sam@example.com/);
  await expect(samTrigger.locator('.af-grid-sub')).toHaveText('sam@example.com');
  const samUsernameCell = samRow.getByRole('gridcell').first();
  await expect(samUsernameCell).toContainText('sam@example.com');
  await expect(samUsernameCell).toHaveAccessibleName(/sam@example.com/);
  await expect(samRow).toContainText('sam@example.com');

  await samTrigger.focus();
  await samTrigger.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Manage user', exact: true });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'Close dialog', exact: true }).locator('svg')).toHaveCount(0);
  await expect(samRow).toHaveAttribute('aria-current', 'true');
  await expect(samRow).toHaveClass(/af-v2-row-sel/);
  await expect(dialog.getByRole('combobox', { name: 'Role', exact: true })).toHaveValue('user');

  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(samTrigger).toBeFocused();
  await expect(samRow).not.toHaveAttribute('aria-current', 'true');
  await expect(samRow).not.toHaveClass(/af-v2-row-sel/);

  // Opening the signed-in admin's own row shows the self-account protection callout
  // without editable Role or Delete controls.
  const selfTrigger = grid.getByRole('button', { name: 'Details · admin', exact: true });
  await selfTrigger.click();
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText('This is your account.');
  await expect(dialog).toContainText('Your own account cannot be demoted or deleted here.');
  await expect(dialog.getByRole('button', { name: 'Update role', exact: true })).toHaveCount(0);
  await expect(dialog.getByRole('button', { name: 'Delete user', exact: true })).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  await expect(selfTrigger).toBeFocused();
});

test('Users touch mode keeps rows with email sub-lines at 44px and places email inside the detail button', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => {
    window.localStorage.setItem('aetherflow-touch-mode', 'on');
  });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'maya', email: 'maya@example.com', role: 'admin', totp_enabled: true, is_oauth: true },
        { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));

  await page.goto('/?tab=users');
  await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  const bodyRows = grid.locator('tbody tr:not([data-grid-spacer="true"])');
  await expect(bodyRows).toHaveCount(3);

  for (let i = 0; i < 3; i += 1) {
    const rowBox = await bodyRows.nth(i).boundingBox();
    expect(rowBox, `touch row ${i} box`).not.toBeNull();
    expect(Math.abs(rowBox!.height - 44), `touch row ${i} height`).toBeLessThanOrEqual(0.5);
  }

  const samTrigger = grid.getByRole('button', { name: 'Details · sam', exact: true });
  await expect(samTrigger).toBeVisible();
  await expect(samTrigger.locator('.af-grid-sub')).toHaveText('sam@example.com');
  const triggerBox = await samTrigger.boundingBox();
  expect(triggerBox).not.toBeNull();
  expect(Math.abs(triggerBox!.height - 44)).toBeLessThanOrEqual(0.5);
});

test('Users failed initial load shows dash tiles instead of zeros and Refresh keeps focus while loading', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let failInitial = true;
  let holdRefresh = false;
  let heldCount = 0;
  const refreshStarted = deferred();
  const releaseRefresh = deferred();

  await page.route('**/api/v1/admin/users**', async route => {
    if (failInitial) {
      return route.fulfill({ status: 503, json: { message: 'Directory service unavailable' } });
    }
    if (holdRefresh) {
      heldCount += 1;
      refreshStarted.resolve();
      await releaseRefresh.promise;
    }
    return route.fulfill({
      json: {
        users: [
          { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
          { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
        ],
      },
    });
  });

  try {
    await page.goto('/?tab=users');
    const errorCallout = page.locator('.af-v2-callout[data-tone="bad"][role="alert"]');
    await expect(errorCallout).toBeVisible();
    await expect(errorCallout).toContainText('Directory service unavailable');
    await expect(page.locator('.af-v2-lede')).not.toContainText('0 registered users');
    const emptyPanel = page.locator('.af-users .af-empty');
    await expect(emptyPanel).toBeVisible();
    await expect(emptyPanel).toContainText("Couldn't load accounts");
    await expect(emptyPanel.locator('svg')).toBeVisible();
    await expect(page.locator('.af-v2-note')).toHaveCount(0);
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
    // WO-r8 B123.2 / O6: the neutral intro line shows in the error state, without the select prompt.
    await expect(page.locator('.af-users').getByText(USERS_NEUTRAL_LEDE, { exact: true })).toBeVisible();
    await expect(page.locator('.af-users').getByText(/Select a user to change their role or remove their account/)).toHaveCount(0);
    // WO-r8 B123.3: the error tiles keep their loaded height (measured again once the retry loads).
    const tileHeights = () => statTiles.evaluateAll(tiles => tiles.map(tile => Math.round(tile.getBoundingClientRect().height * 10) / 10));
    const errorHeights = await tileHeights();

    failInitial = false;
    await errorCallout.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(page.getByRole('grid', { name: 'User directory', exact: true })).toBeVisible();
    await expect(statTiles.first().locator('.af-v2-stat-value')).not.toHaveText('—');
    const loadedHeights = await tileHeights();
    errorHeights.forEach((h, i) => expect(Math.abs(h - loadedHeights[i]), `B123.3: Users tile ${i + 1} is ${h}px in the error state and ${loadedHeights[i]}px loaded`).toBeLessThanOrEqual(0.5));

    const refresh = page.getByRole('button', { name: 'Refresh users', exact: true });
    holdRefresh = true;
    await refresh.focus();
    await refresh.press('Enter');
    await refreshStarted.promise;

    await expect(refresh).toBeEnabled();
    await expect(refresh).toHaveAttribute('aria-busy', 'true');
    await expect(refresh).toBeFocused();
    // Repeated activation while loading is ignored without losing focus.
    await refresh.press('Enter');
    await expect(refresh).toBeFocused();
    expect(heldCount).toBe(1);

    holdRefresh = false;
    releaseRefresh.resolve();
    await expect(refresh).toHaveAttribute('aria-busy', 'false');
    await expect(refresh).toBeEnabled();
    await expect(refresh).toBeFocused();
  } finally {
    releaseRefresh.resolve();
  }
});

test('Users grid keyboard cursor renders a solid outline on the active aria-selected row', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'maya', email: 'maya@example.com', role: 'admin', totp_enabled: true, is_oauth: true },
        { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid).toBeVisible();

  // Tab from the grid search input onto the table so :focus-visible matches in Chromium and Firefox.
  const search = page.locator('.af-tab-content input[type=search]').first();
  await search.focus();
  let focusedGrid = false;
  for (let i = 0; i < 12; i += 1) {
    await page.keyboard.press('Tab');
    focusedGrid = await grid.evaluate(el => document.activeElement === el && el.matches(':focus-visible'));
    if (focusedGrid) break;
  }
  expect(focusedGrid, 'grid table acquired :focus-visible via Tab').toBe(true);

  await page.keyboard.press('ArrowDown');
  const activeRow = grid.locator('tbody tr[aria-selected="true"]');
  await expect(activeRow).toHaveCount(1);
  await expect(activeRow).toContainText('maya');
  // D22: one focus ring at a time — active cursor row carries the solid ring,
  // while the outer .af-grid wrapper and [role="grid"] table suppress theirs.
  await expect(activeRow).toHaveCSS('outline-style', 'solid');
  await expect(page.locator('.af-users .af-grid').first()).toHaveCSS('outline-style', 'none');
  await expect(grid).toHaveCSS('outline-style', 'none');
});

test('Users Created column sorts chronologically across years, months, day digits, date-only values, and missing dates', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        // Scrambled order designed to catch alphabetical sort traps:
        // - Dec 2025 vs Aug 2026 ("Aug" < "Dec" alphabetically, but 2025 < 2026)
        // - Nov 2 vs Nov 19 ("Nov 19" < "Nov 2" alphabetically)
        // - Date-only Apr 3, 2026 ("Apr" sorts first alphabetically, but is after Dec 2025)
        // - Missing created_at (always sorted last in both directions)
        { id: 3, username: 'carol', email: 'carol@example.com', role: 'user', created_at: '2026-11-02T09:00:00Z' },
        { id: 2, username: 'bob', email: 'bob@example.com', role: 'user', created_at: '2026-08-05T10:00:00Z' },
        // No created_at at all (the API's UserRecord.created_at is a string; a missing value decodes as "Not reported").
        { id: 6, username: 'frank', email: 'frank@example.com', role: 'user' },
        { id: 4, username: 'dave', email: 'dave@example.com', role: 'user', created_at: '2026-11-19T15:30:00Z' },
        { id: 1, username: 'alice', email: 'alice@example.com', role: 'admin', created_at: '2025-12-01T10:00:00Z' },
        { id: 5, username: 'eve', email: 'eve@example.com', role: 'user', created_at: '2026-04-03' },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid).toBeVisible();
  const bodyRows = grid.locator('tbody tr:not([data-grid-spacer="true"])');
  await expect(bodyRows).toHaveCount(6);

  const createdHeader = grid.getByRole('columnheader', { name: /Created/ });
  const createdBtn = createdHeader.getByRole('button');
  const readOrder = () => bodyRows.evaluateAll(rows =>
    // Username text of the column-0 detail button, without its "›" affordance glyph.
    rows.map(row => (row.querySelector('.af-grid-value')?.textContent || '').replace(/[›»]/g, '').trim()),
  );

  // First click on Created -> chronological ascending (missing date last).
  await createdBtn.click();
  await expect(createdHeader).toHaveAttribute('aria-sort', 'ascending');
  await expect.poll(readOrder).toEqual(['alice', 'eve', 'bob', 'carol', 'dave', 'frank']);

  // Second click on Created -> chronological descending (missing date still last).
  await createdBtn.click();
  await expect(createdHeader).toHaveAttribute('aria-sort', 'descending');
  await expect.poll(readOrder).toEqual(['dave', 'carol', 'bob', 'eve', 'alice', 'frank']);
});

test('Users hides search on zero accounts and keeps search with No matching rows on empty filter (D21)', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let empty = true;
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: empty
        ? []
        : [
          { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
          { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
        ],
    },
  }));

  await page.goto('/?tab=users');
  const emptyPanel = page.locator('.af-users .af-empty');
  await expect(emptyPanel).toBeVisible();
  await expect(page.locator('.af-users input[type="search"]')).toHaveCount(0);

  // Load populated rows, then filter to zero matches -> search stays visible alongside "No matching…".
  empty = false;
  await page.getByRole('button', { name: 'Refresh users', exact: true }).click();
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid).toBeVisible();
  const search = page.locator('.af-users input[type="search"]').first();
  await expect(search).toBeVisible();
  await search.fill('zzzz-no-match');
  await expect(search).toBeVisible();
  await expect(page.locator('.af-users .af-empty')).toContainText(/No match/i);
});

test('D28: Users no-match search shows the icon block "No matching accounts" with its hint and hides the keyboard hint', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid).toBeVisible();
  const users = page.locator('.af-users');
  const keyboardHint = users.getByText(/Use ↑ ↓ and Enter to navigate/).filter({ visible: true });
  await expect(keyboardHint, 'keyboard hint shows while rows match').not.toHaveCount(0);

  const search = page.locator('.af-users input[type="search"]').first();
  await search.fill('zzzz-no-match');
  await expect(search).toBeVisible();
  await expect(search).toBeFocused();
  const title = users.getByText('No matching accounts', { exact: true });
  await expect(title).toBeVisible();
  await expect(users.getByText('No accounts match your search.', { exact: true })).toBeVisible();
  const block = users.locator('.af-empty').filter({ hasText: 'No matching accounts' }).filter({ visible: true });
  await expect(block.locator('svg').first(), 'no-match block has its icon').toBeVisible();
  await expect(users.getByText('No matching rows', { exact: true }), 'the generic grid copy is not shown').toHaveCount(0);
  await expect(keyboardHint, 'no keyboard hint at 0 matching rows').toHaveCount(0);

  await search.fill('');
  await expect(grid.getByRole('row').filter({ hasText: 'sam' }).first()).toBeVisible();
  await expect(keyboardHint, 'keyboard hint returns with rows').not.toHaveCount(0);
});

// WO-r9 D45 (changed outcome; replaces round 8's B123.1 "Sign-in peeks in", where Sign-in, Created and ID rendered
// and the table scrolled sideways): at a Users grid container of 520px or less the table never scrolls sideways.
// Sign-in, Created and ID hide (the drawer shows them); Username (with the email), Role and Two-factor fill the width,
// in all six locales at 390 and 360.
const USERS_CATALOG_DIR = resolve(__dirname, '../../../frontend-rs/crates/af-web-core/catalogs');
function usersCatalog(lang: string) {
  const catalog = JSON.parse(readFileSync(resolve(USERS_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, unknown>;
  const flat = (key: string) => {
    const [ns, name] = key.includes('.') ? key.split('.', 2) : [null, key];
    const value = ns ? (catalog[ns] as Record<string, unknown> | undefined)?.[name] : catalog[key];
    if (typeof value !== 'string') throw new Error(`${lang}: no catalog value for ${key}`);
    return value;
  };
  return { enabled: flat('Enabled'), off: flat('Off'), administrator: flat('Administrator'), user: flat('User') };
}

for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  for (const width of [390, 360] as const) {
    test(`D45 / B2.2: on phones (${lang}, ${width}) the Users table never scrolls sideways: Username (with email), Role and Two-factor fill the width at 44px rows; Sign-in, Created and ID hide`, async ({ page }) => {
      const words = usersCatalog(lang);
      await page.setViewportSize({ width, height: 844 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await page.addInitScript((value) => {
        window.localStorage.setItem('aetherflow-touch-mode', 'on');
        window.localStorage.setItem('aetherflow-language', value);
      }, lang);
      await page.route('**/api/v1/admin/users', route => route.fulfill({
        json: {
          users: [
            { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
            { id: 2, username: 'maya-backup', email: 'maya-backup@example.com', role: 'user', totp_enabled: false, is_oauth: true },
            { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: true, is_oauth: false },
            { id: 4, username: 'jordan', email: 'jordan@example.com', role: 'user', totp_enabled: true, is_oauth: false },
            { id: 5, username: 'ops-admin', email: 'ops-admin@example.com', role: 'admin', totp_enabled: false, is_oauth: false },
          ],
        },
      }));

      await page.goto('/?tab=users');
      await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
      const grid = page.locator('.af-users [role="grid"]').first();
      await expect(grid.locator('tbody tr').filter({ hasText: 'jordan' }).first()).toBeVisible();
      await expect(grid.locator('tbody tr').filter({ hasText: words.administrator }).first()).toBeVisible();
      const m = await grid.evaluate(table => {
        // The element that clips the table sideways (the grid's own scroller, or the panel).
        let clipEl: HTMLElement = table.parentElement as HTMLElement;
        while (clipEl && !/(auto|scroll|hidden|clip)/.test(getComputedStyle(clipEl).overflowX) && !clipEl.classList.contains('af-v2-panel')) clipEl = clipEl.parentElement as HTMLElement;
        const cr = clipEl.getBoundingClientRect();
        const clipLeft = cr.left + clipEl.clientLeft;
        const clipRight = clipLeft + clipEl.clientWidth;
        const shown = (el: Element | undefined) => Boolean(el) && getComputedStyle(el as Element).display !== 'none' && (el as Element).getBoundingClientRect().width > 0;
        const headers = Array.from(table.querySelectorAll('thead th')) as HTMLElement[];
        const rows = Array.from(table.querySelectorAll<HTMLElement>('tbody tr:not([data-grid-spacer="true"])'));
        const overflow = (el: HTMLElement | undefined) => (el ? [el, ...Array.from(el.querySelectorAll<HTMLElement>('*'))]
          .filter(e => !e.closest('.sr-only') && e.clientWidth > 0)
          .reduce((worst, e) => Math.max(worst, e.scrollWidth - e.clientWidth), 0) : Number.POSITIVE_INFINITY);
        const ellipsis = (el: HTMLElement | undefined) => (el ? [el, ...Array.from(el.querySelectorAll<HTMLElement>('*'))]
          .some(e => !e.closest('.sr-only') && e.clientWidth > 0 && getComputedStyle(e).textOverflow === 'ellipsis' && e.scrollWidth > e.clientWidth) : true);
        // Horizontal extent of the visible text (glyph boxes) inside an element, skipping sr-only text.
        const textExtent = (el: Element | undefined) => {
          let left = Infinity;
          let right = -Infinity;
          if (!el) return { left, right };
          const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            const parent = node.parentElement;
            if (!parent || parent.closest('.sr-only') || !(node.textContent || '').trim() || getComputedStyle(parent).visibility !== 'visible') continue;
            const range = document.createRange();
            range.selectNodeContents(node);
            for (const r of Array.from(range.getClientRects())) if (r.width > 0) { left = Math.min(left, r.left); right = Math.max(right, r.right); }
          }
          return { left, right };
        };
        // Columns by position (labels are translated): 0 Username, 1 Role, 2 Two-factor, 3 Sign-in, 4 Created, 5 ID.
        const fit = (el: HTMLElement | undefined) => {
          if (!el) return { inside: false, overflow: Infinity, ellipsis: true, text: '' };
          const b = el.getBoundingClientRect();
          const t = textExtent(el);
          return {
            inside: t.left >= b.left - 0.5 && t.right <= b.right + 0.5,
            overflow: overflow(el),
            ellipsis: ellipsis(el),
            text: (el.textContent || '').replace(/[↕↑↓▲▼]/g, '').trim(),
          };
        };
        const shownCols = headers.map((th, i) => (shown(th) ? i : -1)).filter(i => i >= 0);
        const widths = [0, 1, 2].map(i => headers[i]?.getBoundingClientRect().width ?? 0);
        return {
          clip: { scrollWidth: clipEl.scrollWidth, clientWidth: clipEl.clientWidth, cls: String(clipEl.className) },
          tableWidth: table.getBoundingClientRect().width,
          shownCols,
          headerLabels: headers.map(th => (th.textContent || '').replace(/[↕↑↓▲▼]/g, '').trim()),
          hiddenCellsShown: rows.reduce((n, row) => n + [3, 4, 5].filter(i => shown(row.querySelectorAll<HTMLElement>('td')[i])).length, 0),
          threeWidth: widths.reduce((a, b) => a + b, 0),
          pageOverflowX: document.documentElement.scrollWidth - document.documentElement.clientWidth,
          leftInset: textExtent(headers[0]).left - clipLeft,
          rightInsetHead: clipRight - textExtent(headers[2]).right,
          heads: [0, 1, 2].map(i => fit(headers[i])),
          rows: rows.map(row => {
            const cells = row.querySelectorAll<HTMLElement>('td');
            const r = row.getBoundingClientRect();
            const email = cells[0]?.querySelector<HTMLElement>('.af-grid-sub');
            const primary = cells[0]?.querySelector<HTMLElement>('.af-grid-value, .af-grid-primary');
            const target = cells[0]?.querySelector<HTMLElement>('button') ?? null;
            const cellCs = cells[0] ? getComputedStyle(cells[0]) : null;
            return {
              height: r.height,
              // The detail button fills its cell: the cell's height less its 1px row divider (43px on rows with a
              // divider, 44px on the last row; same in round 8). The tap area is the whole 44px row.
              target: target && cells[0] ? {
                height: target.getBoundingClientRect().height,
                cellInner: cells[0].getBoundingClientRect().height - (parseFloat(cellCs!.borderTopWidth) || 0) - (parseFloat(cellCs!.borderBottomWidth) || 0),
              } : null,
              username: primary ? overflow(primary) : overflow(cells[0]),
              email: (email?.textContent || '').trim(),
              emailOverflow: email ? overflow(email) : Number.POSITIVE_INFINITY,
              role: fit(cells[1]),
              twoFactor: fit(cells[2]),
              twoFactorDot: Boolean(cells[2]?.querySelector('[class*="dot"]')),
              rightInset: clipRight - textExtent(cells[2]).right,
              leftInset: textExtent(cells[0]).left - clipLeft,
            };
          }),
        };
      });
      const at = `${lang} ${width}`;
      test.info().annotations.push({ type: 'D45', description: `${at}: clip ${m.clip.scrollWidth}/${m.clip.clientWidth} (${m.clip.cls}), columns ${m.shownCols.join(',')} ${m.headerLabels.slice(0, 3).join(' | ')}, insets ${m.leftInset.toFixed(1)} / ${m.rightInsetHead.toFixed(1)}` });
      expect(m.pageOverflowX, `no page-level horizontal scroll at ${at}`).toBeLessThanOrEqual(0);
      expect(m.clip.scrollWidth, `D45: the Users table never scrolls sideways: scrollWidth equals clientWidth (${m.clip.scrollWidth} vs ${m.clip.clientWidth}) at ${at}`).toBe(m.clip.clientWidth);
      expect(m.shownCols, `D45: only Username, Role and Two-factor show at ${at} (Sign-in, Created and ID hide)`).toEqual([0, 1, 2]);
      expect(m.hiddenCellsShown, `D45: no Sign-in, Created or ID cell shows at ${at}`).toBe(0);
      expect(Math.abs(m.threeWidth - m.clip.clientWidth), `D45: Username, Role and Two-factor fill the width (${m.threeWidth.toFixed(1)} of ${m.clip.clientWidth}) at ${at}`).toBeLessThanOrEqual(1);
      // The 8px inset at both ends stays.
      expect(m.leftInset, `the left inset stays 8px at ${at}`).toBeGreaterThanOrEqual(8 - 0.5);
      expect(m.rightInsetHead, `the Two-factor header ends at least 8px before the right edge at ${at}`).toBeGreaterThanOrEqual(8 - 0.5);
      // Column headers fit (no clip, no ellipsis).
      m.heads.forEach((h, i) => {
        expect.soft(h.inside && h.overflow <= 0 && !h.ellipsis, `D45: header ${i + 1} "${h.text}" fits its column at ${at} (inside ${h.inside}, overflow ${h.overflow}, ellipsis ${h.ellipsis})`).toBe(true);
      });
      for (const [i, row] of m.rows.entries()) {
        expect.soft(Math.abs(row.height - 44), `row ${i} stays 44px (${row.height}px) at ${at}`).toBeLessThanOrEqual(0.5);
        expect.soft(row.target && Math.abs(row.target.height - row.target.cellInner) <= 0.5 && row.target.height >= 43 - 0.5, `row ${i} detail button fills its 44px row (less the 1px divider) (${JSON.stringify(row.target)}) at ${at}`).toBe(true);
        expect.soft(row.username, `row ${i} username is not truncated at ${at}`).toBeLessThanOrEqual(0);
        expect.soft(row.role.inside && row.role.overflow <= 0 && !row.role.ellipsis, `D45: row ${i} Role "${row.role.text}" is not truncated at ${at}`).toBe(true);
        expect.soft(row.twoFactor.inside && row.twoFactor.overflow <= 0 && !row.twoFactor.ellipsis, `D45: row ${i} Two-factor "${row.twoFactor.text}" is not truncated at ${at}`).toBe(true);
        expect.soft([words.enabled, words.off], `row ${i} two-factor word at ${at}`).toContain(row.twoFactor.text);
        if (row.twoFactor.text === words.enabled) expect.soft(row.twoFactorDot, `row ${i} two-factor ok dot at ${at}`).toBe(true);
        expect.soft([words.administrator, words.user], `row ${i} role word at ${at}`).toContain(row.role.text);
        expect.soft(row.rightInset, `row ${i} Two-factor value ends at least 8px before the right edge at ${at}`).toBeGreaterThanOrEqual(8 - 0.5);
        expect.soft(row.leftInset, `row ${i} keeps the 8px left inset at ${at}`).toBeGreaterThanOrEqual(8 - 0.5);
        // D45: the email may ellipsize, but shows in full at 390 en: the capture fixture's longest email
        // (jordan@example.com) and shorter, as round 8 measured; longer fixture emails may ellipsize.
        if (width === 390 && lang === 'en' && row.email.length <= 'jordan@example.com'.length) {
          expect.soft(row.emailOverflow, `D45: row ${i} email "${row.email}" is in full at 390 en`).toBeLessThanOrEqual(0);
        }
      }
    });
  }
}

test('D30: Users names the peer in its permission sentence when the peer is reachable without the read grant', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await routeLockedPeer(page);
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: { users: [{ id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false }] },
  }));

  await page.goto('/?tab=users');
  await expect(page.getByRole('grid', { name: 'User directory', exact: true })).toBeVisible();
  const switcher = page.getByTestId('server-switcher');
  await expect(switcher).toBeVisible();
  await switcher.selectOption('peer-locked');
  // The drawer (closed) carries its own copy of the callout, so take the visible one.
  const callout = page.locator('.af-users .af-v2-callout[data-tone="warn"]').filter({ visible: true }).first();
  await expect(callout).toBeVisible();
  await expect(callout).toContainText("You don't have permission to view users on locked.example.com.");
  await expect(page.getByRole('grid', { name: 'User directory', exact: true })).toHaveCount(0);
  // WO-r8 B123.2 [F4] / O6: forbidden Users keeps the neutral intro line, without the select prompt.
  await expect(page.locator('.af-users').getByText(USERS_NEUTRAL_LEDE, { exact: true })).toBeVisible();
  await expect(page.locator('.af-users').getByText(/Select a user to change their role or remove their account/)).toHaveCount(0);
});

// WO-r10 B123.3 [SA4][SB3]: at 1024 the Two-factor compound never breaks inside the word ("2 accounts without two-" /
// "factor" in round 9). Every shown occurrence on Users (tile label and sub-line, grid header and values) stays on one
// line, in all six locales, both sidebar states. Required where the locale's word has a hyphen (en "two-factor", de
// "Zwei-Faktor"; ASCII or non-breaking U+2011); a one-word compound (dk "tofaktor") and each word of a spaced one (es,
// fr) must not break inside either. zh has no hyphenated compound: its occurrences are counted, not asserted.
const B1233_USERS = [
  { id: 1, username: 'alex', email: 'alex@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
  { id: 2, username: 'maya', email: 'maya@example.com', role: 'admin', totp_enabled: true, is_oauth: true },
  { id: 3, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: true, is_oauth: false },
  { id: 4, username: 'jordan', email: 'jordan@example.com', role: 'user', totp_enabled: false, is_oauth: true },
  { id: 5, username: 'elena', email: 'elena@example.com', role: 'user', totp_enabled: true, is_oauth: false },
  { id: 6, username: 'devon', email: 'devon@example.com', role: 'user', totp_enabled: false, is_oauth: false },
  { id: 7, username: 'priya', email: 'priya@example.com', role: 'user', totp_enabled: true, is_oauth: false },
];
for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`B123.3: at 1024 the Two-factor compound never breaks inside the word (${lang}, both sidebar states)`, async ({ page }) => {
    const catalog = JSON.parse(readFileSync(resolve(USERS_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, Record<string, unknown>>;
    const word = String(catalog.Users.twoFactor);
    await page.setViewportSize({ width: 1024, height: 768 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => {
      window.localStorage.setItem('aetherflow-language', value);
      window.localStorage.setItem('aetherflow-sidebar-pinned', 'true');
    }, lang);
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: B1233_USERS } }));
    await page.goto('/?tab=users');
    const grid = page.locator('.af-users [role="grid"]').first();
    await expect(grid.locator('tbody tr').filter({ hasText: 'jordan' }).first()).toBeVisible();
    const toggle = page.locator('aside.af-sidebar button.af-logo-button');
    const summary: string[] = [];
    for (const expanded of [true, false]) {
      if ((await toggle.getAttribute('aria-expanded')) !== String(expanded)) await toggle.click();
      await page.waitForTimeout(400);
      const found = await page.evaluate((term) => {
        // The compound with any hyphen form (ASCII, U+2010, U+2011) or a space; case-insensitive.
        const units = /[-\u2010\u2011]/.test(term) || !/\s/.test(term) ? [term] : term.split(/\s+/);
        const out: Array<{ unit: string; text: string; lines: number }> = [];
        const root = document.querySelector('section.af-users') as HTMLElement;
        for (const unit of units) {
          const pattern = new RegExp(unit.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/[-\u2010\u2011]/g, '[-\\u2010\\u2011]'), 'gi');
          const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
          for (let node = walker.nextNode(); node; node = walker.nextNode()) {
            const parent = node.parentElement;
            if (!parent || parent.closest('.sr-only, [aria-hidden="true"], dialog:not([open])') || parent.getClientRects().length === 0) continue;
            if (getComputedStyle(parent).visibility !== 'visible') continue;
            const text = node.textContent || '';
            for (const m of text.matchAll(pattern)) {
              const range = document.createRange();
              range.setStart(node, m.index!);
              range.setEnd(node, m.index! + m[0].length);
              const boxes = Array.from(range.getClientRects()).filter(b => b.width > 0.5);
              if (!boxes.length) continue;
              const tops = new Set(boxes.map(b => Math.round(b.top + b.height / 2)));
              out.push({ unit, text: text.trim(), lines: tops.size });
            }
          }
        }
        return out;
      }, word);
      const at = `${lang} 1024 sidebar ${expanded ? 'expanded' : 'collapsed'}`;
      summary.push(`${at}: ${found.length} occurrences of "${word}"${found.some(f => f.lines > 1) ? ' (broken)' : ''}`);
      if (lang === 'zh') continue;
      expect(found.length, `B123.3: "${word}" is shown on Users at ${at}`).toBeGreaterThan(0);
      for (const f of found) expect.soft(f.lines, `B123.3: "${f.unit}" breaks across ${f.lines} lines in "${f.text}" at ${at}`).toBe(1);
    }
    test.info().annotations.push({ type: 'B123.3', description: summary.join(' | ') });
  });
}

test('Users keeps a persistent role="status" region across no-match searches and clears', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await expect(grid).toBeVisible();

  const status = page.locator('.af-users .af-v2-panel p[role="status"]');
  await expect(status).toHaveCount(1);
  await expect(status).toBeVisible();
  await expect(status).toContainText('2 rows');
  const statusHandle = await status.elementHandle();

  const search = page.locator('.af-users input[type="search"]').first();
  await search.fill('zzzz-no-match');
  await expect(page.locator('.af-users .af-empty').filter({ visible: true })).toContainText('No matching accounts');
  await expect(status).toHaveCount(1);
  await expect(status).toHaveText('0 matching records');
  await expect(status).toHaveClass(/sr-only/);
  expect(await status.evaluate((el, h) => el === h && el.isConnected, statusHandle), 'same status node stays mounted in no-match').toBe(true);

  await search.fill('');
  await expect(grid.getByRole('row').filter({ hasText: 'sam' }).first()).toBeVisible();
  await expect(status).toBeVisible();
  await expect(status).toContainText('2 rows');
  await expect(status).not.toHaveClass(/sr-only/);
  expect(await status.evaluate((el, h) => el === h && el.isConnected, statusHandle), 'same status node stays mounted when search is cleared').toBe(true);
});

test('Users empty state (0 accounts) displays the sign-in provisioning note', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: [] } }));

  await page.goto('/?tab=users');
  await expect(page.locator('.af-users .af-empty').filter({ visible: true })).toBeVisible();
  const note = page.locator('.af-users .af-v2-note');
  await expect(note).toBeVisible();
  await expect(note).toContainText('New users are provisioned through the configured sign-in provider.');
});

test('Users drawer displays "Role" visually once while keeping the select accessible name', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/admin/users', route => route.fulfill({
    json: {
      users: [
        { id: 1, username: 'admin', email: 'admin@example.com', role: 'admin', totp_enabled: true, is_oauth: false },
        { id: 2, username: 'sam', email: 'sam@example.com', role: 'user', totp_enabled: false, is_oauth: false },
      ],
    },
  }));

  await page.goto('/?tab=users');
  const grid = page.getByRole('grid', { name: 'User directory', exact: true });
  await grid.getByRole('button', { name: 'Details · sam', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Manage user', exact: true });
  await expect(dialog).toBeVisible();

  const roleSelect = dialog.getByRole('combobox', { name: 'Role', exact: true });
  await expect(roleSelect).toBeVisible();
  const roleLabelSpan = roleSelect.locator('xpath=preceding-sibling::span[1]');
  await expect(roleLabelSpan).toHaveClass(/sr-only/);

  const visibleRoleTexts = await dialog.evaluate(el => {
    const out: string[] = [];
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const parent = node.parentElement;
      if (!parent || parent.closest('.sr-only, [aria-hidden="true"]') || getComputedStyle(parent).visibility !== 'visible') continue;
      if ((node.textContent || '').trim() === 'Role') out.push(parent.tagName.toLowerCase());
    }
    return out;
  });
  expect(visibleRoleTexts, 'Role appears visually only once as the section heading').toEqual(['h4']);
});

for (const lang of ['en', 'de', 'fr', 'es', 'dk', 'zh'] as const) {
  test(`Users Sign-in tile sub-line stays on 1 line with no ellipsis at 1280x800 in ${lang} (both sidebar states)`, async ({ page }) => {
    const catalog = JSON.parse(readFileSync(resolve(USERS_CATALOG_DIR, `${lang}.json`), 'utf8')) as Record<string, Record<string, unknown>>;
    const signInLabel = String(catalog.Users.signIn);
    const signInSub = String(catalog.Users.signInSub);
    await page.setViewportSize({ width: 1280, height: 800 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => {
      window.localStorage.setItem('aetherflow-language', value);
      window.localStorage.setItem('aetherflow-sidebar-pinned', 'true');
    }, lang);
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: B1233_USERS } }));

    await page.goto('/?tab=users');
    await expect(page.locator('.af-users [role="grid"] tbody tr:not([data-grid-spacer="true"])').first()).toBeVisible();
    const toggle = page.locator('aside.af-sidebar button.af-logo-button');

    for (const expanded of [true, false]) {
      if ((await toggle.getAttribute('aria-expanded')) !== String(expanded)) await toggle.click();
      await page.waitForTimeout(350);
      const signInTile = page.locator('.af-users .af-v2-stats > .af-v2-stat').filter({
        has: page.locator('.af-v2-stat-label', { hasText: signInLabel }),
      });
      await expect(signInTile).toHaveCount(1);
      const sub = signInTile.locator('.af-v2-stat-sub:not(.af-v2-stat-reserve)');
      await expect(sub).toHaveText(signInSub);
      const metrics = await sub.evaluate(el => {
        const range = document.createRange();
        range.selectNodeContents(el);
        const rects = Array.from(range.getClientRects()).filter(r => r.width > 0.5 && r.height > 0.5);
        const lines = new Set(rects.map(r => Math.round(r.top + r.height / 2))).size;
        return {
          lines,
          scrollWidth: el.scrollWidth,
          clientWidth: el.clientWidth,
        };
      });
      const at = `${lang} sidebar ${expanded ? 'expanded' : 'collapsed'}`;
      expect(metrics.lines, `Sign-in sub "${signInSub}" stays on 1 line at ${at}`).toBe(1);
      expect(metrics.scrollWidth, `Sign-in sub has no overflow/ellipsis at ${at}`).toBeLessThanOrEqual(metrics.clientWidth + 1);
    }
  });
}

for (const lang of ['de', 'fr'] as const) {
  test(`Users ID column header renders as "ID" without truncation in ${lang} at 1024px`, async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 768 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.addInitScript((value) => window.localStorage.setItem('aetherflow-language', value), lang);
    await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: B1233_USERS } }));

    await page.goto('/?tab=users');
    const grid = page.locator('.af-users [role="grid"]').first();
    await expect(grid.locator('tbody tr:not([data-grid-spacer="true"])').first()).toBeVisible();
    const lastHeader = grid.locator('thead th').last();
    const text = (await lastHeader.innerText()).replace(/[↕↑↓▲▼\s]+/g, ' ').trim();
    expect(text, `${lang} ID column header`).toBe('ID');
    const overflow = await lastHeader.evaluate(th => {
      const els = [th, ...Array.from(th.querySelectorAll<HTMLElement>('*'))].filter(el => !el.closest('.sr-only') && el.clientWidth > 0);
      return els.reduce((worst, el) => Math.max(worst, el.scrollWidth - el.clientWidth), 0);
    });
    expect(overflow, `${lang} ID column header does not overflow`).toBeLessThanOrEqual(0);
  });
}
