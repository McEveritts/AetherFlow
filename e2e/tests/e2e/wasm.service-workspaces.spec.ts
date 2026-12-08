import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

async function phone(page: Page, options?: { userRole?: 'admin' | 'user' }) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/api/v1/**', route => route.fulfill({ json: {} }));
  await installAetherFlowMocks(page, { preserveStorage: true, userRole: options?.userRole });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
}

async function expectAboveDock(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  const dock = await page.locator('.af-mobile-dock').boundingBox();
  const item = await target.boundingBox();
  expect(item!.y).toBeGreaterThanOrEqual(0);
  expect(item!.y + item!.height).toBeLessThanOrEqual(dock!.y);
}

function catalogApp(id: string, name: string, status = 'available') {
  return {
    id, name, desc: '', category: 'Media', status, hits: 0, progress: 0,
    inventory_known: true, inventory_authenticated: true,
    installed_version: status === 'available' ? '' : '1.0', update_available: false,
  };
}

async function installLargeCatalog(page: Page) {
  const update = { update_available: true, latest_version: '2.0', update_url: 'https://example.com/releases/2' };
  const apps = [
    { ...catalogApp('sonarr', 'Sonarr', 'running'), ...update, default_port: 8989 },
    { ...catalogApp('grafana', 'Grafana', 'running'), ...update, default_port: 3000 },
    catalogApp('bazarr', 'Bazarr', 'stopped'),
    { ...catalogApp('radarr', 'Radarr', 'updating'), job_id: 'update-radarr', progress: 35 },
    catalogApp('lidarr', 'Lidarr', 'failed'),
    ...Array.from({ length: 72 }, (_, i) => catalogApp(`fixture-${i}`, `Fixture ${i}`)),
  ];
  await page.route('**/api/v1/public/marketplace', route => route.fulfill({ json: apps }));
}

test('services recover from failure and distinguish an empty inventory from empty filters', async ({ page }) => {
  await phone(page);
  let state: 'failed' | 'empty' | 'populated' = 'failed';
  await page.route('**/api/v1/auth/services', route => {
    if (state === 'failed') return route.fulfill({ status: 503, json: { message: 'Inventory unavailable' } });
    return route.fulfill({ json: state === 'empty' ? {} : { grafana: { name: 'Grafana', status: 'running' } } });
  });
  await page.goto('/?tab=services');
  const panel = page.locator('#main-content .af-page');
  const retry = panel.getByRole('button', { name: 'Retry' });
  await expect(retry).toBeVisible();
  await expect(panel.getByRole('alert')).toHaveCount(1);
  await expect(panel.locator('.af-section, .af-empty')).toHaveCount(0);
  state = 'empty';
  await retry.click();
  await expect(panel.getByRole('heading', { name: 'No services reported by this server' })).toBeVisible();
  await expect(panel.locator('.af-section, [role="alert"]')).toHaveCount(0);

  state = 'populated';
  await panel.getByRole('button', { name: 'Refresh services' }).click();
  await expect(panel.getByRole('heading', { name: 'Grafana' })).toBeVisible();
  await expect(panel.locator('.af-section')).toHaveCount(1);
  await panel.getByRole('searchbox').fill('nozzzzzz');
  await panel.getByRole('button', { name: 'Stopped', exact: true }).click();
  await expect(panel.getByRole('heading', { name: 'No matching services' })).toBeVisible();
  await expect(panel.locator('.af-section')).toHaveCount(0);
  await panel.getByRole('button', { name: 'Clear filters' }).press('Enter');
  await expect(panel.getByRole('searchbox')).toHaveValue('');
  await expect(panel.getByRole('heading', { name: 'Grafana' })).toBeVisible();
});

function streamingIssueFixture(titles: string[], empty = false) {
  return {
    servers: [
      { provider: 'jellyfin', name: 'North', status: 'connected' },
      { provider: 'plex', name: 'Archive', status: 'disconnected', errorMessage: 'Connection failed' },
      { provider: 'emby', name: 'Music', status: 'connected' },
    ],
    activeSessions: empty ? [] : titles.map((name, i) => ({ provider: 'jellyfin', sessionId: String(i), itemName: name })),
    liveSummary: {}, analytics: {},
  };
}

test('provider-issue callout hides Connection & identity for non-admin sessions', async ({ page }) => {
  await phone(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/streaming/dashboard?*', route => route.fulfill({
    json: streamingIssueFixture(['Arrival', 'Dune', 'Gravity']),
  }));
  await page.goto('/?tab=streaming');
  const tab = page.getByRole('tabpanel');
  const issueCallout = tab.locator('.af-st-issue-callout').filter({ hasText: 'Archive · Disconnected' });
  await expect(issueCallout).toHaveCount(1);
  await expect(issueCallout).toHaveAttribute('data-tone', 'bad');
  await expect(issueCallout).toContainText('Connection failed');
  await expect(issueCallout.getByRole('button', { name: 'Connection & identity' })).toHaveCount(0);
});

