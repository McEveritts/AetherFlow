import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

test('Discard restores server fields while device changes apply immediately and survive reload', async ({ page }) => {
  await installAetherFlowMocks(page, { preserveStorage: true });
  const writes: unknown[] = [];
  await page.route('**/api/v1/admin/settings', route => {
    writes.push(route.request().postDataJSON());
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  const server = page.locator('section.af-section').filter({ has: page.getByRole('heading', { name: 'Server settings', exact: true }) });
  const device = page.locator('section.af-section').filter({ has: page.getByRole('heading', { name: 'Device preferences', exact: true }) });
  const timezone = server.getByLabel('Timezone', { exact: true });
  await expect(timezone).toHaveValue('UTC');
  await expect(device.getByRole('button', { name: /Save|Discard/ })).toHaveCount(0);
  await device.getByLabel('Display theme').selectOption('light');
  await expect(server.getByRole('button', { name: 'Save settings' })).toBeDisabled();
  await timezone.fill('Europe/Berlin');
  await server.getByLabel('Default server language').selectOption('de');
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(server.getByRole('button', { name: 'Save settings' })).toBeEnabled();
  await server.getByRole('button', { name: 'Discard changes' }).click();
  await expect(timezone).toHaveValue('UTC');
  await expect(server.getByLabel('Default server language')).toHaveValue('en');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await page.reload();
  await expect(timezone).toHaveValue('UTC');
  await expect(device.getByLabel('Display theme')).toHaveValue('light');
  expect(writes).toEqual([]);
});

test('FlowAI distinguishes configured providers and opens the requested setup field', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-argon', geminiApiKey: '****', openaiApiKey: '****', anthropicApiKey: '****',
    lmStudioEndpoint: '', setupCompleted: true,
  } }));
  await page.goto('/?tab=ai');
  const provider = page.getByRole('combobox', { name: 'Provider', exact: true });
  await expect(provider).toHaveValue('gemini');
  await expect(provider.locator('option[value="lm-studio"]')).toHaveCount(0);
  await expect(page.locator('#flowai-models option[value="gemini-3.8-flash"]')).toHaveCount(1);
  await provider.selectOption('anthropic');
  await expect(page.getByLabel('Inference model ID')).toHaveValue('claude-sonnet-5-5');
  await expect(page.locator('#flowai-models option[value="claude-fable-5-2"]')).toHaveCount(1);
  await provider.selectOption('openai');
  await expect(page.getByLabel('Inference model ID')).toHaveValue('gpt-6.2-sol');
  await expect(page.locator('#flowai-models option[value="chat-latest"]')).toHaveCount(1);
  const setup = page.getByRole('button', { name: 'AI settings', exact: true });
  await setup.focus();
  await page.keyboard.press('Enter');
  const selected = page.getByRole('tab', { name: 'FlowAI providers' });
  await expect(selected).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByLabel('OpenAI API key', { exact: true })).toBeFocused();
  await page.getByTestId('nav-ai').click();
  await page.getByRole('button', { name: 'AI settings', exact: true }).click();
  await expect(selected).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByLabel('Gemini API key', { exact: true })).toBeFocused();
});

test('FlowAI shows a single setup action before the first provider is configured', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    configuredAiProviders: [], setupCompleted: true,
  } }));
  await page.goto('/?tab=ai');
  const setup = page.getByRole('button', { name: 'Configure in Settings' });
  await expect(setup).toHaveCount(1);
  await expect(page.getByLabel('Message FlowAI')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeDisabled();
  await expect(page.getByText('Diagnostic prompts', { exact: true })).toBeHidden();
  await setup.click();
  await expect(page.getByRole('tab', { name: 'FlowAI providers' })).toHaveAttribute('aria-selected', 'true');
});

test('member chat offers only permitted providers and sends chat without telemetry', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-argon', permittedAiProviders: ['ollama', 'lm-studio', 'anthropic-local'], setupCompleted: true,
  } }));
  const requests: string[] = [];
  await page.route('**/api/v1/auth/ai/*', async route => {
    requests.push(new URL(route.request().url()).pathname);
    const body = route.request().postDataJSON();
    expect(body.provider).toBe('ollama');
    expect(body).not.toHaveProperty('metrics_snapshot');
    expect(body).not.toHaveProperty('system_logs');
    await route.fulfill({ json: { reply: 'The queue is idle.' } });
  });
  await page.goto('/?tab=ai');
  await expect(page.getByText(/You can chat with local models/)).toBeVisible();
  await expect(page.getByRole('button', { name: /Configure |AI settings/i })).toHaveCount(0);
  await expect(page.getByLabel('Attach live telemetry and service health')).toHaveCount(0);
  const provider = page.getByRole('combobox', { name: 'Provider', exact: true });
  await expect(provider).toBeVisible();
  await expect(provider.locator('option[value="gemini"]')).toHaveCount(0);
  await page.getByLabel('Message FlowAI').fill('How is the queue?');
  const send = page.getByRole('button', { name: 'Send', exact: true });
  await expect(send).toBeDisabled();
  await provider.selectOption('ollama');
  await expect(page.getByLabel('Inference model ID')).toHaveValue('llama3.2:latest');
  await send.click();
  await expect(page.getByRole('log')).toContainText('The queue is idle.');
  expect(requests).toEqual(['/api/v1/auth/ai/chat']);
});

for (const editWhileSaving of [false, true]) {
  test(`a successful Settings save rejects older polls${editWhileSaving ? ' and preserves newer edits' : ''}`, async ({ page }) => {
    await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
    await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let server = { timezone: 'UTC', language: 'en', defaultDashboard: 'overview', setupCompleted: true };
    const pollStarted = deferred();
    const releasePoll = deferred();
    const pollFinished = deferred();
    const saveStarted = deferred();
    const releaseSave = deferred();
    let holdPoll = false;
    let initialReads = 0;
    await page.route('**/api/v1/auth/settings', async route => {
      const snapshot = { ...server };
      if (holdPoll) {
        holdPoll = false;
        pollStarted.resolve();
        await releasePoll.promise;
        await route.fulfill({ json: snapshot });
        pollFinished.resolve();
      } else {
        await route.fulfill({ json: snapshot });
        initialReads++;
      }
    });
    await page.route('**/api/v1/admin/settings', async route => {
      expect(route.request().method()).toBe('PUT');
      const payload = route.request().postDataJSON() as typeof server;
      expect(payload.timezone).toBe('Europe/Berlin');
      saveStarted.resolve();
      await releaseSave.promise;
      server = { ...server, ...payload };
      await route.fulfill({ json: { success: true } });
    });
    await page.goto('/?tab=settings');
    const timezone = page.getByLabel('Timezone', { exact: true });
    const save = page.getByRole('button', { name: /^Save settings$/i });
    await expect(timezone).toHaveValue('UTC');
    await expect(save).toBeDisabled();
    await expect.poll(() => initialReads).toBeGreaterThanOrEqual(2);
    await page.clock.runFor(50);
    holdPoll = true;
    await page.clock.runFor(30_001);
    await pollStarted.promise;
    await timezone.fill('Europe/Berlin');
    await save.click();
    try {
      await saveStarted.promise;
      if (editWhileSaving) await timezone.fill('America/New_York');
    } finally {
      releaseSave.resolve();
    }
    await expect(page.getByRole('status').filter({ hasText: /^Settings saved$/ })).toBeVisible();
    await expect(timezone).toHaveValue(editWhileSaving ? 'America/New_York' : 'Europe/Berlin');
    releasePoll.resolve();
    await pollFinished.promise;
    await page.clock.runFor(50);
    await expect(timezone).toHaveValue(editWhileSaving ? 'America/New_York' : 'Europe/Berlin');
    expect(server.timezone).toBe('Europe/Berlin');
    if (editWhileSaving) {
      await expect(save).toBeEnabled();
      await timezone.fill('Europe/Berlin');
    }
    await expect(save).toBeDisabled();
  });
}

test('a delayed shell Settings bootstrap cannot replace an acknowledged save', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let server = { timezone: 'Etc/UTC', language: 'en', defaultDashboard: 'overview', setupCompleted: true };
  const shellStarted = deferred();
  const releaseShell = deferred();
  const shellFinished = deferred();
  const remountStarted = deferred();
  const releaseRemount = deferred();
  let firstRead = true;
  let holdRemount = false;
  await page.route('**/api/v1/auth/settings', async route => {
    const snapshot = { ...server };
    if (firstRead) {
      firstRead = false;
      shellStarted.resolve();
      await releaseShell.promise;
      await route.fulfill({ json: snapshot });
      shellFinished.resolve();
    } else if (holdRemount) {
      holdRemount = false;
      remountStarted.resolve();
      await releaseRemount.promise;
      await route.fulfill({ json: snapshot });
    } else {
      await route.fulfill({ json: snapshot });
    }
  });
  await page.route('**/api/v1/admin/settings', async route => {
    server = { ...server, ...route.request().postDataJSON() as typeof server };
    await route.fulfill({ json: { success: true } });
  });
  try {
    await page.goto('/');
    await shellStarted.promise;
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Settings', exact: true }).first().click();
    const timezone = page.getByLabel('Timezone', { exact: true });
    await expect(timezone).toHaveValue('Etc/UTC');
    await timezone.fill('Europe/Berlin');
    await page.getByRole('button', { name: /^Save settings$/i }).click();
    await expect(page.getByRole('status').filter({ hasText: /^Settings saved$/ })).toBeVisible();
    await expect(timezone).toHaveValue('Europe/Berlin');
    releaseShell.resolve();
    await shellFinished.promise;
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await page.getByRole('button', { name: 'Overview', exact: true }).first().click();
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    holdRemount = true;
    await page.getByRole('button', { name: 'Settings', exact: true }).first().click();
    await remountStarted.promise;
    // With the remount's GET still held, this is the shared accepted baseline.
    await expect(timezone).toHaveValue('Europe/Berlin');
    expect(server.timezone).toBe('Europe/Berlin');
  } finally {
    releaseShell.resolve();
    releaseRemount.resolve();
  }
});

test('enrolls the authenticator through the CSRF-protected setup action', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true });
  let method = '';
  let csrf = '';
  await page.route('**/api/v1/auth/user/2fa/setup', route => {
    method = route.request().method();
    csrf = route.request().headers()['x-csrf-token'];
    return route.fulfill({ json: { secret: 'MOCK', otpauth_uri: 'otpauth://totp/Example?secret=MOCK' } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Security.*2FA/i }).click();
  await page.getByRole('button', { name: 'Enroll authenticator' }).click();
  const dialog = page.getByRole('dialog', { name: 'Enroll TOTP authenticator' });
  await expect(dialog.getByText('MOCK', {exact:true})).toBeVisible();
  await expect(dialog.locator('[role="img"] svg')).toBeVisible();
  expect(method).toBe('POST');
  expect(csrf).toBeTruthy();
});

test('forced MFA enrollment renders the server enrollment URI after password sign-in', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false });
  await page.route('**/api/v1/public/auth/login', route =>
    route.fulfill({ json: { requires_mfa_setup: true } }));
  await page.route('**/api/v1/auth/user/2fa/setup', route => {
    expect(route.request().method()).toBe('POST');
    expect(route.request().headers()['x-csrf-token']).toBeTruthy();
    return route.fulfill({ json: { otpauth_uri: 'otpauth://totp/Example?secret=TEST' } });
  });
  await page.goto('/login');
  await page.locator('#username').fill('fixture-user');
  await page.locator('#password').fill('fixture-password');
  await page.locator('button[type=submit]').click();
  await expect(page.locator('#mfa-code')).toBeVisible();
  await expect(page.locator('.af-qr svg')).toBeVisible();
});

test('bulk session revocation targets only explicitly non-current session families', async ({ page }) => {
  await installAetherFlowMocks(page);
  const families = [
    { jti: 'current', is_current: true }, { jti: 'legacy' },
    { jti: 'first', is_current: false }, { jti: 'second', is_current: false },
  ];
  const deleted: string[] = [];
  await page.route('**/api/v1/auth/sessions', route =>
    route.fulfill({ json: { sessions: families.filter(item => !deleted.includes(item.jti)) } }));
  await page.route('**/api/v1/auth/sessions/*', route => {
    expect(route.request().method()).toBe('DELETE');
    deleted.push(new URL(route.request().url()).pathname.split('/').pop()!);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Security.*2FA/i }).click();
  const revoke = page.getByRole('button', { name: 'Revoke all other sessions' });
  await revoke.click();
  await expect(revoke).toBeDisabled();
  await expect.poll(() => deleted).toEqual(['first', 'second']);
  await expect(page.getByText(/current.*Current session/)).toBeVisible();
});

test('selects a metadata scan directory from server listings without starting a scan', async ({ page }) => {
  await installAetherFlowMocks(page);
  const scans: string[] = [];
  await page.route('**/api/v1/auth/fs?*', route => {
    const path = new URL(route.request().url()).searchParams.get('path');
    return route.fulfill({ json: { directories: path === '/' ? ['media'] : ['series'] } });
  });
  await page.route('**/api/v1/admin/ai/metadata/status', route => route.fulfill({ json: { scanning: false } }));
  await page.route('**/api/v1/admin/ai/metadata/scan', route => {
    scans.push(route.request().postDataJSON().path);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /metadata/i }).click();
  await page.getByRole('button', { name: 'Browse directories' }).click();
  const picker = page.getByRole('dialog', { name: 'Browse directories' });
  await picker.getByRole('button', { name: 'media', exact: true }).click();
  await picker.getByRole('button', { name: 'series', exact: true }).click();
  await picker.getByRole('button', { name: 'Use this directory' }).click();
  await expect(page.getByLabel('Media directory')).toHaveValue('/media/series');
  expect(scans).toEqual([]);
  await page.getByRole('button', { name: 'Scan metadata' }).click();
  await expect.poll(() => scans).toEqual(['/media/series']);
});

test('a saved FlowAI thread keeps its Markdown on the phone canvas in both themes', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-argon', geminiApiKey: '****', setupCompleted: true,
  } }));
  const reply = [
    'The queue has finished.', '', '```text', 'jobs: 0', '```', '',
    '| Worker | State |', '| --- | --- |', '| North | Idle |',
  ].join('\n');
  await page.route('**/api/v1/auth/ai/support', route => route.fulfill({ json: { reply } }));
  await page.goto('/?tab=ai');
  await page.getByLabel('Message FlowAI').fill('Check the worker queue');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const log = page.getByRole('log', { name: 'FlowAI conversation' });
  await expect(log.getByRole('cell', { name: 'Idle' })).toBeVisible();
  for (const theme of ['light', 'dark'] as const) {
    await page.evaluate(value => localStorage.setItem('aetherflow-theme', value), theme);
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.getByRole('heading', { name: 'Check the worker queue', exact: true })).toBeVisible();
    await expect(log.getByText('You', { exact: true })).toBeVisible();
    await expect(log.getByText('FlowAI', { exact: true })).toBeVisible();
    await expect(log.getByText('The queue has finished.', { exact: true })).toBeVisible();
    await expect(log.locator('pre code')).toHaveText(/jobs: 0/);
    await expect(log.getByRole('cell', { name: 'North' })).toBeVisible();
    const surfaces = log.locator('.af-markdown-preview');
    await expect(surfaces).toHaveCount(2);
    for (const surface of await surfaces.all()) await expect(surface).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
    for (const label of ['Provider and model', 'Conversation history', 'Diagnostic prompts']) {
      const detail = page.locator('details').filter({ has: page.locator('summary').filter({ hasText: label }) });
      await expect(detail).toHaveJSProperty('open', false);
    }
    const firstTurn = await log.locator('article').first().boundingBox();
    expect(firstTurn!.y).toBeGreaterThanOrEqual(0);
    expect(firstTurn!.y + firstTurn!.height).toBeLessThan(844);
  }
});

test('backups show retention facts, restore guidance and delete behind a confirmation', async ({ page }) => {
  await installAetherFlowMocks(page);
  const newest = {
    filename: 'aetherflow_backup_20261120_040000.sqlite', size: 2048, checksum: 'a'.repeat(64),
    timestamp: '2026-11-20T04:00:00Z', app_version: '4.0.3', kind: 'sqlite-snapshot', verified: true,
  };
  const oldest = { ...newest, filename: 'aetherflow_backup_20261119_040000.sqlite', checksum: 'b'.repeat(64),
    timestamp: '2026-11-19T04:00:00Z', app_version: null };
  let backups = [newest, oldest];
  const deletes: Array<{ name: string; csrf: string | undefined }> = [];
  await page.route('**/api/v1/admin/backup/list', route => route.fulfill({ json: backups }));
  await page.route('**/api/v1/admin/backup/overview', route => route.fulfill({ json: {
    directory: '/var/lib/aetherflow/backups',
    retention: { maxBackups: 10, maxAgeDays: 7 },
    schedule: { mode: 'manual', optimalWindow: null, nextRunAt: null, lastRunAt: null, running: false },
    totals: { count: backups.length, bytes: backups.length * 2048 },
    latest: { filename: newest.filename, timestamp: newest.timestamp, size: newest.size },
    skipped: 1,
    restore: {
      command: 'sudo af backup restore <backup-filename> --apply',
      steps: [
        { id: 'preflight', description: 'Preview the restore.', command: 'sudo af backup restore <backup-filename>' },
        { id: 'restore', description: 'Restore the database.', command: 'sudo af backup restore <backup-filename> --apply' },
      ],
    },
  } }));
  await page.route('**/api/v1/admin/backup/aetherflow_backup_*', route => {
    expect(route.request().method()).toBe('DELETE');
    const name = new URL(route.request().url()).pathname.split('/').pop()!;
    deletes.push({ name, csrf: route.request().headers()['x-csrf-token'] });
    backups = backups.filter(item => item.filename !== name);
    return route.fulfill({ json: { message: 'Backup deleted', filename: name } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Backups/ }).click();

  const summary = page.getByTestId('backup-summary');
  await expect(summary).toContainText('2 of 10');
  await expect(summary).toContainText('Failed verification: 1');
  await expect(summary).toContainText('Not scheduled');
  await expect(page.locator('.af-btn-primary:visible')).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Run backup now', exact: true })).toBeEnabled();

  const table = page.getByRole('table', { name: 'Backup list' });
  await expect(table.locator('tbody tr')).toHaveCount(2);
  await expect(table.locator('tbody tr').first()).toContainText(newest.filename);
  await expect(table.locator('tbody tr').first()).toContainText('4.0.3');
  await expect(table.locator('tbody tr').first()).toContainText('aaaaaaaaaaaa…');
  await expect(table.locator('tbody tr').first()).toContainText('Verified');

  await expect(page.getByTestId('backup-restore-steps')).toContainText('sudo af backup restore <backup-filename> --apply');
  await expect(page.getByTestId('backup-retention')).toContainText('10 newest backups');
  await expect(page.getByTestId('backup-directory')).toContainText('/var/lib/aetherflow/backups');

  await table.getByRole('button', { name: `More actions for ${oldest.filename}` }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: /Delete this backup/ });
  await expect(confirm).toContainText(oldest.filename);
  expect(deletes).toHaveLength(0);
  await confirm.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect.poll(() => deletes.map(item => item.name)).toEqual([oldest.filename]);
  expect(deletes[0].csrf).toBeTruthy();
  await expect(table.locator('tbody tr')).toHaveCount(1);
  await expect(summary).toContainText('1 of 10');
  // The server refuses to delete the only backup, so the action is unavailable.
  await table.getByRole('button', { name: `More actions for ${newest.filename}` }).click();
  await expect(page.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled();
});

test('single sign-on adds an app from a preset, shows its secret once, then edits and rotates it', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    baseDomain: 'home.example.com', language: 'en', timezone: 'UTC', setupCompleted: true,
  } }));
  type Client = { id: string; name: string; redirect_uris: string[]; created_at: string; public: boolean; token_endpoint_auth_method: string };
  let clients: Client[] = [];
  const writes: Array<{ method: string; path: string; body: unknown }> = [];
  await page.route('**/api/v1/admin/oidc/clients**', route => {
    const method = route.request().method();
    const path = new URL(route.request().url()).pathname.replace('/api/v1/admin/oidc/clients', '');
    if (method === 'GET') return route.fulfill({ json: { clients } });
    const body = method === 'DELETE' || path.endsWith('/rotate-secret') ? null : route.request().postDataJSON();
    writes.push({ method, path, body });
    if (path.endsWith('/rotate-secret')) {
      return route.fulfill({ json: { client_id: 'client-1', client_secret: 'second-secret' } });
    }
    if (method === 'POST') {
      clients = [{ id: 'client-1', name: body.name, redirect_uris: body.redirect_uris,
        created_at: '2026-11-20 09:30:00', public: false, token_endpoint_auth_method: 'client_secret_basic' }];
      return route.fulfill({ status: 201, json: { client_id: 'client-1', client_secret: 'first-secret', ...body } });
    }
    if (method === 'PATCH') {
      clients = clients.map(client => ({ ...client, ...body }));
      return route.fulfill({ json: clients[0] });
    }
    clients = [];
    return route.fulfill({ json: { message: 'OIDC client removed' } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Single sign-on|OIDC/ }).click();

  await expect(page.getByTestId('oidc-issuer')).toContainText('https://aetherflow.example.com');
  await expect(page.getByTestId('oidc-discovery-url')).toContainText('/.well-known/openid-configuration');
  await expect(page.getByTestId('oidc-google')).toContainText('Not configured');
  await expect(page.getByText('No connected apps')).toBeVisible();

  await page.getByRole('button', { name: 'Add app', exact: true }).click();
  const wizard = page.getByRole('dialog');
  await wizard.locator('[data-preset="grafana"]').click();
  await expect(wizard.getByTestId('oidc-preset-hint')).toContainText('use_pkce');
  const redirects = wizard.getByLabel('Redirect URIs (one per line)');
  await expect(wizard.getByLabel('App name')).toHaveValue('Grafana');
  await expect(redirects).toHaveValue('https://grafana.home.example.com/login/generic_oauth');
  const create = wizard.getByRole('button', { name: 'Create app', exact: true });
  await redirects.fill('https://grafana.home.example.com/login/generic_oauth\nhttp://grafana.home.example.com/cb');
  await expect(wizard.getByTestId('oidc-redirect-errors')).toContainText('Line 2: Use https.');
  await expect(create).toBeDisabled();
  await redirects.fill('https://grafana.home.example.com/login/generic_oauth');
  await expect(wizard.getByTestId('oidc-redirect-errors')).toBeEmpty();
  await create.click();
  await expect(wizard.getByTestId('oidc-client-secret')).toContainText('first-secret');
  // The secret is rendered once, not also inside a dialog that is closed.
  await expect(page.getByTestId('oidc-credentials')).toHaveCount(1);
  const block = wizard.getByTestId('oidc-config-block');
  await expect(block).toContainText('OIDC_ISSUER=https://aetherflow.example.com');
  await expect(block).toContainText('OIDC_CLIENT_ID=client-1');
  await expect(block).toContainText('OIDC_SCOPES=openid profile email');
  await wizard.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(page.getByText('first-secret')).toHaveCount(0);
  expect(writes[0]).toEqual({ method: 'POST', path: '', body: {
    name: 'Grafana', redirect_uris: ['https://grafana.home.example.com/login/generic_oauth'], public: false,
  } });

  const row = page.getByTestId('oidc-client-row');
  await expect(row).toContainText('Confidential');
  await expect(row).toContainText('Redirect URIs: 1');
  const menu = row.getByRole('button', { name: 'More actions for Grafana' });
  await menu.click();
  await page.getByRole('button', { name: 'Edit', exact: true }).click();
  const editor = page.getByRole('dialog', { name: 'Edit app' });
  await expect(editor.getByRole('button', { name: 'Save changes' })).toBeDisabled();
  await editor.getByLabel('App name').fill('Grafana lab');
  await editor.getByRole('button', { name: 'Save changes' }).click();
  await expect(row).toContainText('Grafana lab');
  expect(writes[1]).toEqual({ method: 'PATCH', path: '/client-1', body: {
    name: 'Grafana lab', redirect_uris: ['https://grafana.home.example.com/login/generic_oauth'],
  } });

  await row.getByRole('button', { name: 'More actions for Grafana lab' }).click();
  await page.getByRole('button', { name: 'Rotate secret', exact: true }).click();
  const rotate = page.getByRole('dialog', { name: /Rotate this client secret/ });
  await expect(rotate).toContainText('Tokens already issued are not revoked.');
  await rotate.getByRole('button', { name: 'Rotate secret', exact: true }).click();
  const revealed = page.getByRole('dialog', { name: 'New client secret' });
  await expect(revealed.getByTestId('oidc-client-secret')).toContainText('second-secret');
  await expect(page.getByTestId('oidc-credentials')).toHaveCount(1);
  await revealed.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(page.getByText('second-secret')).toHaveCount(0);

  await row.getByRole('button', { name: 'More actions for Grafana lab' }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  const remove = page.getByRole('dialog', { name: /Delete OIDC client/ });
  await expect(remove).toContainText('refresh tokens');
  await remove.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(row).toHaveCount(0);
  expect(writes.map(write => `${write.method} ${write.path}`)).toEqual([
    'POST ', 'PATCH /client-1', 'POST /client-1/rotate-secret', 'DELETE /client-1',
  ]);
});
