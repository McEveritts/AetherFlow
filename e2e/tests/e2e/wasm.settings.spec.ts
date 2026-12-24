import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, openSettings, selectSettingsSubtab } from './support/settings';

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

test('a save that loses a race is reapplied over the newer settings', async ({ page }) => {
  await installAetherFlowMocks(page);
  let server = { revision: 7, timezone: 'UTC', language: 'en', baseDomain: '', setupCompleted: true };
  const writes: Array<typeof server> = [];
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: server }));
  await page.route('**/api/v1/admin/settings', route => {
    const payload = route.request().postDataJSON() as typeof server;
    writes.push(payload);
    if (writes.length <= 1) {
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

  await expect(page.getByText(/^Settings saved$/)).toBeVisible();
  expect(writes.map(write => [write.revision, write.timezone, write.baseDomain])).toEqual([
    [7, 'Europe/Berlin', ''],
    [8, 'Europe/Berlin', 'other-1.example.com'],
  ]);
  await expect(timezone).toHaveValue('Europe/Berlin');
  await expect(domain).toHaveValue('other-1.example.com');
  await expect(save).toBeDisabled();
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
    if (route.request().url().endsWith('/activity')) return route.fallback();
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


test('an update whose answer cannot be read stays under way and is offered only once', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/admin/network/status', route =>
    route.fulfill({ json: { platform: 'linux', runner_available: true } }));
  await page.route('**/api/v1/auth/system/update/check', route => route.fulfill({
    json: { updateAvailable: true, currentVersion: 'v4.1.0', latestVersion: 'v4.2.0' },
  }));
  let statusReads = 0;
  await page.route(/\/api\/v1\/auth\/system\/update\/status(\?.*)?$/, route => {
    statusReads += 1;
    return route.fulfill({ json: { state: 'idle' } });
  });
  let launches = 0;
  await page.route('**/api/v1/admin/system/update/run', route => {
    launches += 1;
    return launches === 1
      ? route.fulfill({ status: 409, json: { code: 'BUSY', message: 'Another operation is running' } })
      : route.fulfill({ status: 202, contentType: 'text/html', body: '<p>Proxy page</p>' });
  });

  await openSettings(page, 'Updates');
  const install = page.getByRole('button', { name: 'Install update', exact: true });
  const confirm = page.getByRole('dialog').getByRole('button', { name: 'Confirm', exact: true });
  await install.click();
  // A refusal started nothing, so the update can be tried again.
  await confirm.click();
  await expect(page.getByText('Another operation is running')).toBeVisible();
  await expect(confirm).toBeEnabled();

  await confirm.click();
  await expect(page.getByText(/Invalid API response/).first()).toBeVisible();
  await expect(page.getByText('Installing v4.2.0…')).toBeVisible();
  // It stays that way while the server still reports no operation.
  const reads = statusReads;
  await expect.poll(() => statusReads).toBeGreaterThan(reads + 1);
  await expect(confirm).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(install).toBeDisabled();
  expect(launches).toBe(2);
});

test('account, backup and scan answers that cannot be read are errors, not blanks', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/sessions', route => route.fulfill({ json: { sessions: 'none' } }));
  await page.route('**/api/v1/auth/user/quota', route => route.fulfill({ json: { used: 5, limit: 10 } }));
  await page.route('**/api/v1/admin/backup/overview', route => route.fulfill({ json: { totals: { count: 2 } } }));
  await page.route('**/api/v1/admin/ai/metadata/status', route => route.fulfill({ json: { running: false } }));
  await page.route('**/api/v1/admin/users', route => route.fulfill({ json: { users: [] } }));
  await page.route(/\/api\/v1\/admin\/audit-log(\?.*)?$/, route => route.fulfill({ json: { entries: {} } }));
  const alert = (text: string) => page.getByRole('alert').filter({ hasText: text });

  await openSettings(page, 'Security & 2FA');
  await expect(alert('invalid type: string "none", expected a sequence')).toBeVisible();
  await expect(page.getByText('No active sessions')).toHaveCount(0);
  await expect(alert('missing field `user_id`')).toBeVisible();
  await selectSettingsSubtab(page, 'Backups & restore');
  await expect(alert('missing field `bytes`')).toBeVisible();
  await selectSettingsSubtab(page, 'Metadata');
  await expect(alert('missing field `scanning`')).toBeVisible();

  await page.goto('/?tab=users');
  await expect(alert('expected a sequence')).toBeVisible();
  await page.goto('/?tab=audit');
  await expect(alert('expected a sequence')).toBeVisible();
});
