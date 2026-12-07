import { expect, test, type Page } from '@playwright/test';
import { installAetherFlowMocks, installSettingsRichRoutes } from './support/mockAetherFlow';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

interface Rule {
  id: number;
  name: string;
  condition_type: string;
  condition_value: string;
  level: string;
  enabled: boolean;
}

async function rulesFixture(page: Page, withExisting = false) {
  await installAetherFlowMocks(page);
  const records: Rule[] = withExisting ? [{
    id: 7, name: 'Existing rule', condition_type: 'cpu_usage',
    condition_value: '60', level: 'warning', enabled: true,
  }] : [];
  const writes: { method: string; path: string }[] = [];
  const started = deferred();
  const release = deferred();
  let nextId = 42;
  await page.route('**/api/v1/admin/notifications/channels', route => route.fulfill({ json: { channels: [] } }));
  await page.route('**/api/v1/admin/notifications/rules**', async route => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    const method = request.method();
    if (method === 'GET') return route.fulfill({ json: { rules: records } });
    writes.push({ method, path });
    if (method === 'POST') {
      const sent = request.postDataJSON() as Omit<Rule, 'id'>;
      const id = nextId++;
      started.resolve();
      await release.promise;
      records.push({ ...sent, id, name: sent.name.trim(), condition_value: sent.condition_value.trim(), level: sent.level.trim() || 'warning', enabled: true });
      return route.fulfill({ status: 201, json: { message: 'Rule created', id } });
    }
    const id = Number(path.split('/').at(-1));
    const index = records.findIndex(rule => rule.id === id);
    expect(index).toBeGreaterThanOrEqual(0);
    if (method === 'PUT') {
      records[index] = { ...records[index], ...request.postDataJSON() as Partial<Rule>, id };
      return route.fulfill({ json: { message: 'Rule updated' } });
    }
    expect(method).toBe('DELETE');
    records.splice(index, 1);
    return route.fulfill({ json: { message: 'Rule deleted' } });
  });
  return { records, writes, started, release };
}

async function createWithRetainedEdit(page: Page, fixture: Awaited<ReturnType<typeof rulesFixture>>, padded = false) {
  await page.getByRole('button', { name: 'Add alert rule', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Configure alert rule', exact: true });
  await dialog.getByLabel('Rule name', { exact: true }).fill(padded ? '  CPU saturation  ' : 'CPU saturation');
  await dialog.getByRole('combobox', { name: 'Event trigger', exact: true }).selectOption('cpu_usage');
  const threshold = dialog.getByLabel('Service name or percentage threshold', { exact: true });
  await threshold.fill(padded ? ' 75 ' : '75');
  await dialog.getByRole('button', { name: 'Save alert rule', exact: true }).click();
  await fixture.started.promise;
  await threshold.fill('90');
  fixture.release.resolve();
  await expect(page.getByRole('status').filter({ hasText: /^Alert rule saved$/ })).toBeVisible();
  await expect(dialog).toBeVisible();
  await expect(threshold).toHaveValue('90');
  await expect(dialog.getByRole('button', { name: 'Save alert rule', exact: true })).toBeEnabled();
  return { dialog, threshold };
}

test('retained edits after alert creation update the returned ID without creating another rule', async ({ page }) => {
  const fixture = await rulesFixture(page);
  try {
    await page.goto('/?tab=notifications');
    const { dialog } = await createWithRetainedEdit(page, fixture);
    await dialog.getByRole('button', { name: 'Save alert rule', exact: true }).click();
    await expect(dialog).not.toBeVisible();
    expect(fixture.writes).toEqual([
      { method: 'POST', path: '/api/v1/admin/notifications/rules' },
      { method: 'PUT', path: '/api/v1/admin/notifications/rules/42' },
    ]);
    expect(fixture.records).toHaveLength(1);
    expect(fixture.records[0]).toMatchObject({ id: 42, condition_value: '90', enabled: true });
  } finally {
    fixture.release.resolve();
  }
});

test('discard after alert creation restores the canonical saved values and retains its identity', async ({ page }) => {
  const fixture = await rulesFixture(page);
  try {
    await page.goto('/?tab=notifications');
    const { dialog, threshold } = await createWithRetainedEdit(page, fixture, true);
    await expect(dialog.getByLabel('Rule name', { exact: true })).toHaveValue('CPU saturation');
    await expect(dialog.getByLabel('Enable alert rule', { exact: true })).toBeChecked();
    await dialog.getByRole('button', { name: 'Discard changes', exact: true }).click();
    await expect(threshold).toHaveValue('75');
    await expect(dialog.getByRole('button', { name: 'Save alert rule', exact: true })).toBeDisabled();
    await threshold.fill('90');
    await dialog.getByRole('button', { name: 'Save alert rule', exact: true }).click();
    await expect(dialog).not.toBeVisible();
    expect(fixture.writes.map(write => write.method)).toEqual(['POST', 'PUT']);
    expect(fixture.records).toHaveLength(1);
    expect(fixture.records[0]).toMatchObject({ id: 42, name: 'CPU saturation', condition_value: '90' });
  } finally {
    fixture.release.resolve();
  }
});

test('deleting a retained newly created alert uses its ID rather than an earlier selection', async ({ page }) => {
  const fixture = await rulesFixture(page, true);
  try {
    await page.goto('/?tab=notifications');
    await page.getByRole('grid', { name: 'Notification alert rules', exact: true }).getByRole('row').filter({ hasText: 'Existing rule' }).click();
    const oldDialog = page.getByRole('dialog', { name: 'Configure alert rule', exact: true });
    await expect(oldDialog).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(oldDialog).not.toBeVisible();
    const { dialog } = await createWithRetainedEdit(page, fixture);
    await dialog.getByRole('button', { name: 'Delete alert rule', exact: true }).click();
    await page.getByRole('dialog', { name: 'Delete notification configuration?', exact: true }).getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect(dialog).not.toBeVisible();
    expect(fixture.writes).toEqual([
      { method: 'POST', path: '/api/v1/admin/notifications/rules' },
      { method: 'DELETE', path: '/api/v1/admin/notifications/rules/42' },
    ]);
    expect(fixture.records.map(rule => rule.id)).toEqual([7]);
  } finally {
    fixture.release.resolve();
  }
});

test('existing alert save keeps its acknowledged baseline through held and failed list reads', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.addInitScript(() => {
    const outcomes: string[] = [];
    (window as Window & { __alertReads?: string[] }).__alertReads = outcomes;
    const fetch = window.fetch.bind(window);
    window.fetch = (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(input instanceof Request ? input.url : String(input), location.href);
      const method = init?.method ?? (input instanceof Request ? input.method : 'GET');
      if (url.pathname !== '/api/v1/admin/notifications/rules' || method.toUpperCase() !== 'GET') return fetch(input, init);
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
  let holdNextRead = false;
  let saveAcknowledged = false;
  let holdPostSaveRead = true;
  let server: Rule = { id: 7, name: 'Existing rule', condition_type: 'cpu_usage', condition_value: '60', level: 'warning', enabled: true };
  const other: Rule = { id: 8, name: 'Other rule', condition_type: 'disk_usage', condition_value: '80', level: 'critical', enabled: true };
  const writes: { path: string; body: Omit<Rule, 'id'> }[] = [];
  await page.route('**/api/v1/admin/notifications/channels', route => route.fulfill({ json: { channels: [] } }));
  await page.route('**/api/v1/admin/notifications/rules**', async route => {
    const request = route.request();
    if (request.method() === 'GET') {
      const snapshot = { ...server };
      if (holdNextRead) {
        holdNextRead = false;
        oldReadStarted.resolve();
        await releaseOldRead.promise;
        await route.fulfill({ json: { rules: [snapshot, other] } }).catch(() => {});
        oldReadFinished.resolve();
        return;
      }
      if (saveAcknowledged) {
        if (holdPostSaveRead) {
          holdPostSaveRead = false;
          newReadStarted.resolve();
          await releaseNewRead.promise;
        }
        return route.fulfill({ status: 503, json: { message: 'Alert list refresh failed' } }).catch(() => {});
      }
      return route.fulfill({ json: { rules: [snapshot, other] } });
    }
    expect(request.method()).toBe('PUT');
    const body = request.postDataJSON() as Omit<Rule, 'id'>;
    writes.push({ path: new URL(request.url()).pathname, body });
    if (writes.length === 1) {
      saveStarted.resolve();
      await releaseSave.promise;
    }
    server = { ...server, ...body };
    saveAcknowledged = true;
    return route.fulfill({ json: { message: 'Rule updated' } });
  });
  try {
    await page.goto('/?tab=notifications');
    const grid = page.getByRole('grid', { name: 'Notification alert rules', exact: true });
    await expect(grid.getByText('Existing rule', { exact: true })).toBeVisible();
    holdNextRead = true;
    await page.getByRole('button', { name: 'Refresh notifications', exact: true }).click();
    await oldReadStarted.promise;
    const staleReadIndex = await page.evaluate(() => (window as Window & { __alertReads?: string[] }).__alertReads?.lastIndexOf('pending') ?? -1);
    expect(staleReadIndex).toBeGreaterThanOrEqual(0);
    await grid.getByRole('row').filter({ hasText: 'Existing rule' }).click();
    const dialog = page.getByRole('dialog', { name: 'Configure alert rule', exact: true });
    const name = dialog.getByLabel('Rule name', { exact: true });
    const threshold = dialog.getByLabel('Service name or percentage threshold', { exact: true });
    const save = dialog.getByRole('button', { name: 'Save alert rule', exact: true });
    await name.fill('Saved rule');
    await threshold.fill('70');
    await save.click();
    await saveStarted.promise;
    await threshold.fill('90');
    releaseSave.resolve();
    await expect(page.getByRole('status').filter({ hasText: /^Alert rule saved$/ })).toBeVisible();
    await newReadStarted.promise;
    await expect.poll(() => page.evaluate(index => (window as Window & { __alertReads?: string[] }).__alertReads?.[index], staleReadIndex)).toBe('aborted');
    const cachedGrid = page.locator('[role="grid"][aria-label="Notification alert rules"]');
    await expect(cachedGrid.getByText('Saved rule', { exact: true })).toBeVisible();
    await expect(cachedGrid.getByText('Other rule', { exact: true })).toBeVisible();
    await expect(name).toHaveValue('Saved rule');
    await expect(threshold).toHaveValue('90');
    await expect(save).toBeEnabled();
    releaseOldRead.resolve();
    await oldReadFinished.promise;
    await expect(name).toHaveValue('Saved rule');
    releaseNewRead.resolve();
    await expect(page.locator('[role="alert"]').filter({ hasText: 'Alert list refresh failed' })).toBeVisible();
    await expect(name).toHaveValue('Saved rule');
    await expect(threshold).toHaveValue('90');
    await dialog.getByRole('button', { name: 'Discard changes', exact: true }).click();
    await expect(name).toHaveValue('Saved rule');
    await expect(threshold).toHaveValue('70');
    await expect(save).toBeDisabled();
    await threshold.fill('90');
    await save.click();
    await expect(dialog).not.toBeVisible();
    expect(writes).toHaveLength(2);
    expect(writes.map(write => write.path)).toEqual([
      '/api/v1/admin/notifications/rules/7',
      '/api/v1/admin/notifications/rules/7',
    ]);
    expect(writes[0].body).toMatchObject({ name: 'Saved rule', condition_value: '70' });
    expect(writes[1].body).toMatchObject({ name: 'Saved rule', condition_value: '90' });
    expect(server).toMatchObject({ id: 7, name: 'Saved rule', condition_value: '90' });
  } finally {
    releaseOldRead.resolve();
    releaseSave.resolve();
    releaseNewRead.resolve();
  }
});

async function openNotificationGrids(page: Page, options: Parameters<typeof installSettingsRichRoutes>[1] = {}) {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, options);
  await page.goto('/?tab=notifications');
}

/** One grid with the filter box and footer that belong to it. */
function gridBlock(page: Page, name: string) {
  const grid = page.getByRole('grid', { name, exact: true });
  return {
    grid,
    block: page.locator('#main-content .af-set-table-panel').filter({ has: page.getByRole('grid', { name, exact: true }) }),
    rows: grid.locator('tbody tr:not([data-grid-spacer])'),
    header: (column: string) => grid.getByRole('columnheader', { name: column, exact: true }),
  };
}

test('alert rules and recent notifications filter, sort and count their rows', async ({ page }) => {
  await openNotificationGrids(page);
  const rules = gridBlock(page, 'Notification alert rules');
  const recent = gridBlock(page, 'Recent notifications');
  await expect(rules.rows).toHaveCount(3);
  await expect(recent.rows).toHaveCount(3);
  await expect(page.getByRole('searchbox', { name: 'Filter rows', exact: true })).toHaveCount(2);
  await expect(rules.block).toContainText('3 rows · Use ↑ ↓ and Enter to navigate');
  await expect(recent.block).toContainText('3 rows · Use ↑ ↓ to navigate');

  const firstCells = (rows: typeof rules.rows) => rows.locator('td:first-child');
  await expect(firstCells(rules.rows)).toHaveText([/Core service health guard/, /High CPU alert/, /Disk headroom watch/]);
  await rules.header('Rule').getByRole('button').click();
  await expect(rules.header('Rule')).toHaveAttribute('aria-sort', 'ascending');
  await expect(firstCells(rules.rows)).toHaveText([/Core service health guard/, /Disk headroom watch/, /High CPU alert/]);
  await rules.header('Rule').getByRole('button').click();
  await expect(rules.header('Rule')).toHaveAttribute('aria-sort', 'descending');
  await expect(firstCells(rules.rows)).toHaveText([/High CPU alert/, /Disk headroom watch/, /Core service health guard/]);

  const titles = recent.rows.locator('td:nth-child(2)');
  await recent.header('Title').getByRole('button').click();
  await recent.header('Title').getByRole('button').click();
  await expect(recent.header('Title')).toHaveAttribute('aria-sort', 'descending');
  await expect(titles).toHaveText(['Transcode queue spike', 'Release available', 'Backup verified']);

  await rules.block.getByRole('searchbox', { name: 'Filter rows' }).fill('High CPU');
  await expect(rules.rows).toHaveCount(1);
  await expect(rules.rows).toContainText('High CPU alert');
  await expect(rules.block).toContainText('1 row · Use ↑ ↓ and Enter to navigate');
  // The shared grid search is fuzzy (subsequence), so the query carries a
  // letter only the matching row has.
  await recent.block.getByRole('searchbox', { name: 'Filter rows' }).fill('ready to install');
  await expect(recent.rows).toHaveCount(1);
  await expect(recent.rows).toContainText('Release available');
  await expect(recent.block).toContainText('1 row · Use ↑ ↓ to navigate');
});

test('an alert rule switch sends only enabled, once, and never opens the editor', async ({ page }) => {
  await openNotificationGrids(page);
  const writes: { method: string; path: string; body: unknown }[] = [];
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith('/api/v1/admin/notifications/rules') && request.method() !== 'GET') {
      writes.push({ method: request.method(), path, body: request.postDataJSON() });
    }
  });
  const toggle = page.getByRole('switch', { name: 'Enable alert rule High CPU alert', exact: true });
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  // Every switch is named after its own rule.
  await expect(page.getByRole('switch', { name: /^Enable alert rule / })).toHaveCount(3);

  const expected: boolean[] = [];
  for (const [action, next] of [
    [() => toggle.click(), false],
    [() => toggle.press('Space'), true],
    [() => toggle.press('Enter'), false],
  ] as const) {
    await expect(toggle).toBeEnabled();
    await action();
    expected.push(next);
    await expect(toggle).toHaveAttribute('aria-checked', String(next));
    await expect(toggle).toBeEnabled();
    expect(writes).toEqual(expected.map(enabled => (
      { method: 'PUT', path: '/api/v1/admin/notifications/rules/12', body: { enabled } }
    )));
    await expect(page.getByRole('dialog')).toHaveCount(0);
  }
});

test('a toggled alert rule switch keeps keyboard focus, also when the write fails', async ({ page }) => {
  await openNotificationGrids(page);
  const toggle = page.getByRole('switch', { name: 'Enable alert rule High CPU alert', exact: true });
  await toggle.focus();
  // The page keyboard, not the locator: only focus that stayed put can toggle again.
  for (const next of [false, true, false]) {
    await page.keyboard.press('Space');
    await expect(toggle).toHaveAttribute('aria-checked', String(next));
    await expect(toggle).toBeEnabled();
    await expect(toggle).toBeFocused();
  }
  await page.route('**/api/v1/admin/notifications/rules/12', route =>
    route.fulfill({ status: 500, json: { error: 'Rule store unavailable' } }));
  const refused = page.waitForResponse(response => response.url().endsWith('/rules/12') && response.status() === 500);
  await page.keyboard.press('Enter');
  await refused;
  await expect(toggle).toBeEnabled();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(toggle).toBeFocused();
});

test('on a phone the alert rule switch follows the name and starts on screen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openNotificationGrids(page);
  const rules = gridBlock(page, 'Notification alert rules');
  await expect(rules.grid.getByRole('columnheader')).toHaveText(
    [/^Rule/, /^Enabled/, /^Trigger/, /^Threshold \/ service/, /^Severity/]);
  const toggle = page.getByRole('switch', { name: 'Enable alert rule High CPU alert', exact: true });
  await toggle.scrollIntoViewIfNeeded();
  const box = (await toggle.boundingBox())!;
  const frame = (await rules.block.boundingBox())!;
  expect(box.x).toBeGreaterThanOrEqual(frame.x);
  expect(box.x + box.width).toBeLessThanOrEqual(Math.min(390, frame.x + frame.width));
  // On screen without the table having been scrolled sideways.
  expect(await rules.block.locator('.af-grid').evaluate(node => node.scrollLeft)).toBe(0);
});

test('an alert rule row opens its editor from its button, its cells and the keyboard', async ({ page }) => {
  await openNotificationGrids(page);
  const rules = gridBlock(page, 'Notification alert rules');
  const dialog = page.getByRole('dialog', { name: 'Configure alert rule', exact: true });
  const name = dialog.getByLabel('Rule name', { exact: true });
  const closeDialog = async () => {
    await page.keyboard.press('Escape');
    await expect(dialog).not.toBeVisible();
  };

  await rules.grid.getByRole('button', { name: 'Details · High CPU alert', exact: true }).click();
  await expect(name).toHaveValue('High CPU alert');
  // Dialog actions share one footer, with Discard drawn as the quiet one.
  await expect(dialog.locator('.af-set-modal-foot').getByRole('button', { name: 'Discard changes', exact: true }))
    .toHaveAttribute('data-variant', 'ghost');
  await closeDialog();

  await rules.rows.filter({ hasText: 'Disk headroom watch' }).getByRole('gridcell', { name: '90%', exact: true }).click();
  await expect(name).toHaveValue('Disk headroom watch');
  await closeDialog();

  await rules.grid.focus();
  await page.keyboard.press('Home');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(name).toHaveValue('High CPU alert');
  await closeDialog();
});

test('recent notifications open the full message and mark only unread items', async ({ page }) => {
  await openNotificationGrids(page);
  const recent = gridBlock(page, 'Recent notifications');
  const message = 'AetherFlow v4.1.0 is ready to install on the stable release channel.';
  await recent.grid.getByRole('button', { name: message, exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Message', exact: true });
  await expect(dialog).toContainText(message);
  await page.keyboard.press('Escape');
  await expect(dialog).not.toBeVisible();

  const read = recent.rows.filter({ hasText: 'Backup verified' }).locator('span.af-v2-chip', { hasText: /^Read$/ });
  await expect(read).toBeVisible();
  expect(await read.getAttribute('data-tone')).toBeNull();
  await expect(recent.rows.filter({ hasText: 'Release available' }).locator('span.af-v2-chip', { hasText: /^Unread$/ }))
    .toHaveAttribute('data-tone', 'accent');
});

test('notification channels and empty grids sit one heading level below their group', async ({ page }) => {
  await openNotificationGrids(page);
  const channels = page.locator('#main-content .af-channel-row');
  await expect(channels).toHaveCount(4);
  await expect(channels.getByRole('heading', { level: 5 })).toHaveCount(4);
  await expect(page.locator('#main-content').getByRole('heading', { name: 'Notification channels', level: 4 })).toBeVisible();
  // The API masks every secret, so only Telegram's chat id can name a target.
  await expect(channels.filter({ hasText: 'On-Call Telegram Bot' })).toContainText('-100…821');
  await expect(page.locator('#main-content')).not.toContainText('••••••••');
});

test('empty notification groups use level five headings', async ({ page }) => {
  await openNotificationGrids(page, { notificationsPopulated: false });
  const pane = page.locator('#main-content .af-set-pane');
  await expect(pane.getByRole('heading', { name: 'No delivery channels configured', level: 5 })).toBeVisible();
  await expect(pane.getByRole('heading', { name: 'No recent notifications', level: 5 })).toBeVisible();
  // The alert rules grid and the delivery test log.
  await expect(pane.getByRole('heading', { name: 'Nothing to show yet', level: 5 })).toHaveCount(2);
  await expect(pane.getByRole('heading', { level: 3 })).toHaveCount(1);
  await expect(page.getByRole('searchbox', { name: 'Filter rows' })).toHaveCount(0);
});

/**
 * Whether a grid shows everything it holds at this width: no sideways scroll, and
 * every header and body cell inside its frame.
 */
async function gridFit(grid: import('@playwright/test').Locator) {
  return grid.evaluate(table => {
    const frame = table.closest('.af-grid')!;
    const bounds = frame.getBoundingClientRect();
    const outside = Array.from(
      table.querySelectorAll('thead th, tbody tr:not([data-grid-spacer]) > td'),
    ).filter(cell => {
      const box = cell.getBoundingClientRect();
      return box.width > 0 && (box.left < bounds.left - 1 || box.right > bounds.right + 1);
    });
    return {
      overflow: frame.scrollWidth - frame.clientWidth,
      outside: outside.map(cell => cell.textContent?.trim() ?? ''),
      stacked: frame.classList.contains('af-grid-stacked'),
    };
  });
}

const NOTIFICATION_GRIDS = ['Notification alert rules', 'Notification test delivery log', 'Recent notifications'];

for (const populated of [true, false]) {
  test(`on a phone no ${populated ? 'filled' : 'empty'} notification grid is cut off`, async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openNotificationGrids(page, { notificationsPopulated: populated });
    if (populated) {
      await expect(gridBlock(page, 'Notification alert rules').rows).toHaveCount(3);
      await expect(gridBlock(page, 'Recent notifications').rows).toHaveCount(3);
    }
    for (const name of NOTIFICATION_GRIDS) {
      // With nothing received, the Recent group shows its empty state instead of a grid.
      if (!populated && name === 'Recent notifications') continue;
      const grid = page.getByRole('grid', { name, exact: true });
      await expect(grid).toBeAttached();
      await expect.poll(async () => (await gridFit(grid)).overflow, { message: `${name} overflow` })
        .toBeLessThanOrEqual(0);
      const fit = await gridFit(grid);
      expect(fit.outside, `${name} clipped cells`).toEqual([]);
      expect(fit.stacked, `${name} stacks on a phone`).toBe(true);
    }
  });
}

test('failed notification channel load does not show a false empty state', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await page.route('**/api/v1/admin/notifications/channels*', route =>
    route.fulfill({ status: 500, json: { error: 'Notification store offline' } }));
  await page.goto('/?tab=notifications', { waitUntil: 'networkidle' });
  const pane = page.locator('#main-content .af-set-pane');
  await expect(pane.getByRole('alert').first()).toBeVisible();
  await expect(pane.getByRole('heading', { name: 'No delivery channels configured' })).toHaveCount(0);
});

test('non-admin notification view shows only the administrator settings callout', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { role: 'user' });
  await page.goto('/?tab=notifications', { waitUntil: 'networkidle' });
  const callout = page.locator('#main-content .af-v2-callout[data-tone="accent"]');
  await expect(callout).toHaveCount(1);
  await expect(callout).toContainText('An administrator can change the server settings.');
});

test('on a phone stacked alert rules carry a Sort by label and aligned touch switches', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await installSettingsRichRoutes(page);
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  await page.goto('/?tab=notifications', { waitUntil: 'networkidle' });

  const rules = gridBlock(page, 'Notification alert rules');
  await expect(rules.block.locator('.af-grid')).toHaveClass(/af-grid-stacked/);
  await expect(rules.grid.locator('thead tr')).toHaveAttribute('data-sort-label', 'Sort by');
  const toggle = rules.grid.getByRole('switch', { name: 'Enable alert rule High CPU alert', exact: true });
  const toggleBox = (await toggle.boundingBox())!;
  const panelBox = (await rules.block.boundingBox())!;
  expect(toggleBox.height).toBeGreaterThanOrEqual(43.5);
  expect(toggleBox.x).toBeGreaterThanOrEqual(panelBox.x);
  expect(toggleBox.x + toggleBox.width).toBeLessThanOrEqual(panelBox.x + panelBox.width);
});
