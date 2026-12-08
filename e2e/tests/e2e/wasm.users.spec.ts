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

