import { expect, test, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(value),
  });

test.describe('WASM OIDC Device Flow & Approval Inbox structured parity', () => {
  test('protects /oauth/device across login, preserves CSRF, ignores spoofed query params, and completes Allow consent', async ({ page }) => {
    await installAetherFlowMocks(page, {
      authenticated: false,
      setupRequired: false,
      userRole: 'user',
      preserveStorage: true,
    });

    const verifyRequests: Array<{ csrf: string | null; body: unknown }> = [];
    const consentRequests: Array<{ csrf: string | null; body: unknown }> = [];

    await page.route('**/api/v1/auth/oidc/device/verify', async route => {
      verifyRequests.push({
        csrf: route.request().headers()['x-csrf-token'] ?? null,
        body: route.request().postDataJSON(),
      });
      await json(route, {
        status: 'pending',
        user_code: 'BCDF-2345',
        client_id: 'tv-jellyfin-01',
        client_name: 'Living Room Jellyfin TV',
        scope: 'openid profile email',
        expires_at: '2026-11-19T08:30:00Z',
      });
    });

    await page.route('**/api/v1/auth/oidc/device/consent', async route => {
      consentRequests.push({
        csrf: route.request().headers()['x-csrf-token'] ?? null,
        body: route.request().postDataJSON(),
      });
      await json(route, {
        status: 'approved',
        client_id: 'tv-jellyfin-01',
        client_name: 'Living Room Jellyfin TV',
        scope: 'openid profile email',
      });
    });

    // Attempt entry while unauthenticated with lowercase unhyphenated user_code and spoofed client query params.
    await page.goto('/oauth/device?user_code=bcdf2345&client_name=SpoofedPhishingClient&scope=admin');
    await expect(page).toHaveURL(/\/login\?returnTo=/);
    expect(verifyRequests).toHaveLength(0);

    await page.getByLabel('Username').fill('alice');
    await page.getByLabel('Password').fill('correct-horse-battery');
    await page.getByRole('button', { name: 'Sign in', exact: true }).click();

    await expect(page).toHaveURL(/\/oauth\/device\?user_code=BCDF-2345/);
    await expect.poll(() => verifyRequests.length).toBe(1);
    expect(verifyRequests[0]).toEqual({
      csrf: 'mock-csrf-token',
      body: { user_code: 'BCDF-2345' },
    });

    // Only server-confirmed client identity and scopes appear on the consent screen.
    await expect(page.getByRole('heading', { name: 'Authorize device', exact: true })).toBeVisible();
    await expect(page.getByText('Living Room Jellyfin TV', { exact: true })).toBeVisible();
    await expect(page.getByText('tv-jellyfin-01', { exact: true })).toBeVisible();
    await expect(page.getByText('SpoofedPhishingClient')).toHaveCount(0);
    await expect(page.getByText('openid', { exact: true })).toBeVisible();
    await expect(page.getByText('profile', { exact: true })).toBeVisible();
    await expect(page.getByText('email', { exact: true })).toBeVisible();
    expect(consentRequests).toHaveLength(0);

    await page.getByRole('button', { name: 'Allow access', exact: true }).click();
    await expect.poll(() => consentRequests.length).toBe(1);
    expect(consentRequests[0]).toEqual({
      csrf: 'mock-csrf-token',
      body: {
        user_code: 'BCDF-2345',
        client_id: 'tv-jellyfin-01',
        scope: 'openid profile email',
        approved: true,
      },
    });
    await expect(page.getByRole('status')).toContainText('Device authorized');
    await expect(page.getByRole('status')).toContainText('Living Room Jellyfin TV has been granted access.');
    await expect(page).toHaveURL(/\/oauth\/device$/);
  });

});
