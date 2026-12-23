import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

test.describe('Rust WASM appliance parity', () => {
  test('keeps fileshare keyboard navigation valid after administrator demotion', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let role = 'admin';
    await page.route('**/api/v1/auth/session', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({ id: 1, username: 'admin', email: 'admin@example.com', role, is_oauth: false }),
    }));
    await page.goto('/?tab=fileshare');
    const restrictedTab = page.getByRole('tab', { name: 'Audit log', exact: true });
    await restrictedTab.click();
    await expect(restrictedTab).toHaveAttribute('aria-selected', 'true');

    role = 'user';
    await page.evaluate(() => {
      const channel = new BroadcastChannel('aetherflow-auth');
      channel.postMessage({ type: 'role-refresh' });
      channel.close();
    });
    await expect(restrictedTab).toHaveCount(0);
    const fallbackTab = page.getByRole('tab', { name: 'Local storage', exact: true });
    await expect(fallbackTab).toHaveAttribute('aria-selected', 'true');
    await expect(fallbackTab).toHaveAttribute('tabindex', '0');
    const panel = page.getByRole('tabpanel');
    await expect(panel).toHaveAttribute('aria-labelledby', 'fileshare-tab-local');
    await expect(page.locator('[role="tab"][tabindex="0"]')).toHaveCount(1);
    await fallbackTab.focus();
    await page.keyboard.press('ArrowRight');
    await expect(page.locator('[role="tab"][aria-selected="true"]')).toBeFocused();
  });

  test('does not prompt non-admin users to complete administrator onboarding', async ({ page }) => {
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      userRole: 'user',
    });
    const adminSettingsWrites: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PUT' && new URL(request.url()).pathname === '/api/v1/admin/settings') {
        adminSettingsWrites.push(request.url());
      }
    });
    await page.route('**/api/v1/auth/settings', async (route) => {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          language: 'en',
          setupCompleted: false,
          baseDomain: '',
          defaultDashboard: 'services',
        }),
      });
    });
    await page.goto('/');

    // Applying the configured default proves the incomplete settings response
    // has reached the shell before checking that onboarding stays closed.
    await expect(page.getByRole('heading', { name: 'Services', exact: true })).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'Welcome to AetherFlow', exact: true })).not.toBeVisible();
    expect(adminSettingsWrites).toEqual([]);
  });
});
