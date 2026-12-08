import { expect, test, type Page } from '@playwright/test';
import { aiCatalog, installAetherFlowMocks, installSettingsRichRoutes, SETTINGS_PEER_ID } from './support/mockAetherFlow';
import { APPEARANCE, openSettings, selectSettingsSubtab } from './support/settings';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

async function openFlowAiPicker(page: Page) {
  const popover = page.locator('#flowai-model-popover');
  if (!(await popover.isVisible())) {
    await page.locator('#flowai-model-chip').click();
    await expect(popover).toBeVisible();
  }
  const providers = popover.getByRole('radiogroup', { name: 'Provider', exact: true });
  return {
    popover,
    providers,
    radio: (id: string) => providers.locator(`button[role="radio"][data-provider="${id}"]`),
  };
}

test('members see only their subtabs and hidden deep links fall back to Appearance', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.goto('/?tab=settings');
  const tabs = page.getByRole('tablist').getByRole('tab');
  await expect(tabs).toHaveText(['General', 'FlowAI', 'Notifications', APPEARANCE, 'Security & 2FA']);
  await expect(page.getByRole('tab', { name: APPEARANCE, exact: true })).toHaveAttribute('aria-selected', 'true');
  await selectSettingsSubtab(page, 'General');
  await expect(page.getByText('An administrator can change the server settings.')).toBeVisible();
  await expect(page.getByLabel('Timezone', { exact: true })).toBeDisabled();
  // Read-only values stay readable: nothing is faded out.
  await expect(page.getByLabel('Timezone', { exact: true })).toHaveCSS('opacity', '1');
  await expect(page.getByRole('button', { name: 'Save settings' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Open policy' })).toHaveCount(0);
  await selectSettingsSubtab(page, 'FlowAI');
  const pane = page.locator('#main-content .af-set-pane');
  await expect(pane.getByRole('heading', { name: 'Available to you', exact: true, level: 4 })).toBeVisible();
  await expect(pane.getByRole('heading', { name: 'FlowAI', exact: true, level: 4 })).toHaveCount(0);
  await selectSettingsSubtab(page, 'Notifications');
  await expect(page.getByRole('heading', { name: 'Recent notifications', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Add channel' })).toHaveCount(0);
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

for (const conflicts of [1, 2]) {
  test(`a save that loses a race ${conflicts === 1 ? 'is reapplied over the newer settings' : 'twice keeps the draft and says so'}`, async ({ page }) => {
    await installAetherFlowMocks(page);
    let server = { revision: 7, timezone: 'UTC', language: 'en', baseDomain: '', setupCompleted: true };
    const writes: Array<typeof server> = [];
    await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: server }));
    await page.route('**/api/v1/admin/settings', route => {
      const payload = route.request().postDataJSON() as typeof server;
      writes.push(payload);
      if (writes.length <= conflicts) {
        // Another administrator saved a different field first.
        server = { ...server, revision: server.revision + 1, baseDomain: `other-${writes.length}.example.com` };
        return route.fulfill({ status: 409, json: { code: 'SETTINGS_CHANGED', message: 'Settings changed' } });
      }
      server = { ...payload, revision: server.revision + 1 };
      return route.fulfill({ json: { message: 'Settings saved successfully', revision: server.revision } });
    });
    await page.goto('/?tab=settings');
    const timezone = page.getByLabel('Timezone', { exact: true });
    const domain = page.locator('#main-content').getByLabel('Base domain', { exact: true });
    const save = page.getByRole('button', { name: 'Save settings', exact: true });
    await expect(timezone).toHaveValue('UTC');
    await timezone.fill('Europe/Berlin');
    await save.click();

    const outcome = conflicts === 1 ? /^Settings saved$/ : /Settings changed on the server while saving/;
    await expect(page.getByText(outcome)).toBeVisible();
    expect(writes.map(write => [write.revision, write.timezone, write.baseDomain])).toEqual([
      [7, 'Europe/Berlin', ''],
      [8, 'Europe/Berlin', 'other-1.example.com'],
    ]);
    await expect(timezone).toHaveValue('Europe/Berlin');
    await expect(domain).toHaveValue(`other-${conflicts}.example.com`);
    if (conflicts === 1) await expect(save).toBeDisabled();
    else await expect(save).toBeEnabled();
  });
}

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
  // A value wraps instead of being cut, and keeps a named group without an extra tab stop.
  const issuer = page.getByTestId('oidc-issuer').locator('code.af-set-copy-value');
  await expect(issuer).not.toHaveAttribute('tabindex');
  await expect(issuer).toHaveAttribute('role', 'group');
  await expect(issuer).toHaveAccessibleName('Issuer');
  // The pane's copy rows use one icon-only button named after its field.
  await expect(page.getByTestId('oidc-issuer').getByRole('button', { name: 'Copy Issuer', exact: true }))
    .toHaveAttribute('title', 'Copy Issuer');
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
  const credentials = wizard.getByTestId('oidc-credentials');
  const foot = credentials.locator('.af-set-modal-foot');
  await expect(foot).toHaveCount(1);
  for (const name of ['Copy configuration', 'Download credentials', 'Done']) {
    await expect(foot.getByRole('button', { name, exact: true })).toBeVisible();
  }
  await expect(wizard.locator('.af-set-modal-foot').filter({ visible: true })).toHaveCount(1);
  await credentials.getByRole('button', { name: 'Done', exact: true }).click();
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

/** The pieces of a wrapped value that reach outside its field, or split a flag or placeholder. */
async function wrappedValueFaults(value: import('@playwright/test').Locator) {
  return value.evaluate(field => {
    const frame = field.getBoundingClientRect();
    const faults = Array.from(field.querySelectorAll('.af-set-seg'))
      .filter(piece => Array.from(piece.getClientRects())
        .some(box => box.left < frame.left - 1 || box.right > frame.right + 1)
        || (piece.classList.contains('af-set-seg--keep') && piece.getClientRects().length !== 1))
      .map(piece => piece.textContent ?? '');
    if (field.scrollWidth > field.clientWidth) faults.push(`scrolls ${field.scrollWidth - field.clientWidth}px`);
    return faults;
  });
}

