import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, selectSettingsSubtab } from './support/settings';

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

