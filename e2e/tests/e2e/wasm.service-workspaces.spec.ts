import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test, type Locator, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

async function phone(page: Page) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.route('**/api/v1/**', route => route.fulfill({ json: {} }));
  await installAetherFlowMocks(page, { preserveStorage: true });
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

test('service actions follow runtime state and release links have full German touch targets', async ({ page }) => {
  await phone(page);
  await page.addInitScript(() => localStorage.setItem('aetherflow-language', 'de'));
  const update = { installed_version: '1.0', latest_version: '2.0', update_url: 'https://example.com/releases/2', update_available: true };
  await page.route('**/api/v1/auth/services', route => route.fulfill({ json: {
    grafana: { ...update, name: 'Grafana', status: 'running', default_port: 3000 },
    sonarr: { ...update, update_url: '', name: 'Sonarr', status: 'stopped', default_port: 8989 },
    bazarr: { ...update, name: 'Bazarr', status: 'running', job_status: 'updating' },
    radarr: { name: 'Radarr', status: 'failed' },
  } }));
  await page.goto('/?tab=services');
  const tile = (name: string) => page.locator('article').filter({ has: page.getByRole('heading', { name, exact: true }) });
  const lead = (name: string) => tile(name).locator('.af-actions > [data-tone="accent"]');
  await expect(page.locator('html')).toHaveAttribute('lang', 'de');
  await expect(lead('Grafana')).toContainText('Grafana');
  await expect(lead('Sonarr')).toHaveText('Start');
  await expect(tile('Sonarr').getByText('Verfügbare Version v2.0', { exact: true })).toBeVisible();
  await expect(lead('Bazarr')).toHaveText('Protokolle');
  await expect(lead('Radarr')).toHaveText('Protokolle');
  await tile('Grafana').locator('.af-menu-trigger').press('Enter');
  await expect(tile('Grafana').getByRole('button', { name: 'Start', exact: true })).toBeDisabled();
  await page.keyboard.press('Escape');
  const link = tile('Grafana').getByRole('link', { name: 'Versionshinweise für v2.0' });
  await expect(link).toHaveAttribute('href', update.update_url);
  const rect = await link.boundingBox();
  expect(rect!.width).toBeGreaterThanOrEqual(44);
  expect(rect!.height).toBeGreaterThanOrEqual(44);
  const overflow = await page.locator('main[data-dashboard-main]').evaluate(el => el.scrollWidth - el.clientWidth);
  expect(overflow).toBeLessThanOrEqual(1);
});

test('live sessions and failed providers precede the historical filters on a phone', async ({ page }) => {
  await phone(page);
  const titles = ['Arrival', 'Dune', 'Gravity'];
  let empty = false;
  await page.route('**/api/v1/auth/streaming/dashboard?*', route => route.fulfill({ json: {
    servers: [
      { provider: 'jellyfin', name: 'North', status: 'connected' },
      { provider: 'plex', name: 'Archive', status: 'disconnected', errorMessage: 'Connection failed' },
      { provider: 'emby', name: 'Music', status: 'connected' },
    ],
    activeSessions: empty ? [] : titles.map((name, i) => ({ provider: 'jellyfin', sessionId: String(i), itemName: name })),
    liveSummary: {}, analytics: {},
  } }));
  await page.goto('/?tab=streaming');
  const tab = page.getByRole('tabpanel');
  const title = tab.getByRole('heading', { name: titles[0], exact: true });
  await expectAboveDock(page, title);
  await expectAboveDock(page, tab.getByText('Archive · Disconnected', { exact: true }));
  const summary = tab.getByRole('region', { name: 'Live playback summary' });
  await expect(summary).toBeVisible();
  await expect(summary.getByTestId('live-summary-active')).toHaveText('3');
  await expect(tab.getByTestId('live-session-card')).toHaveCount(3);
  const disclosure = tab.locator('summary').filter({ hasText: 'Provider connections' });
  await expect(tab.getByRole('button', { name: 'Connection & identity' })).toHaveCount(0);
  await disclosure.press('Enter');
  await expect(tab.getByRole('button', { name: 'Connection & identity' })).toHaveCount(3);
  const analytics = tab.locator('section').filter({ has: page.getByRole('heading', { name: 'Distribution & trends' }) }).first();
  await expect(analytics.getByRole('combobox', { name: 'Estimate window' })).toBeVisible();
  empty = true;
  await page.getByRole('button', { name: 'Refresh live sessions' }).click();
  await expect(tab.getByRole('heading', { name: 'No active playback sessions' })).toBeVisible();
  await expect(title).toHaveCount(0);
  await expect(tab.getByTestId('live-session-card')).toHaveCount(0);
});

test('MediaFlow puts a stalled downloader and a pending transcode on the opening phone screen', async ({ page }) => {
  await phone(page);
  await page.route('**/api/v1/auth/services', route => route.fulfill({ json: {
    ombi: { name: 'Ombi', status: 'running', wired: true },
    prowlarr: { name: 'Prowlarr', status: 'running', wired: true },
    qbittorrent: { name: 'qBittorrent', status: 'stalled', wired: true },
    sonarr: { name: 'Sonarr', status: 'running', wired: true },
    plex: { name: 'Plex', status: 'running', wired: true },
  } }));
  await page.route('**/api/v1/admin/mediaflow/queue', route => route.fulfill({ json: [
    { id: 6, status: 'COMPLETED', filePath: '/media/old-film.mkv' },
    { id: 7, status: 'PENDING_APPROVAL', filePath: '/media/Pilot.mkv' },
  ] }));
  await page.goto('/?tab=mediaflow');
  await expectAboveDock(page, page.getByRole('link', { name: 'qBittorrent · Stalled' }));
  await expectAboveDock(page, page.getByText('/media/Pilot.mkv', { exact: true }));
  await expectAboveDock(page, page.getByRole('button', { name: 'Approve transcode' }));
  const stages = page.locator('details[id^="mediaflow-stage-"]');
  await expect(stages).toHaveCount(5);
  await expect(page.locator('details[open][id^="mediaflow-stage-"]')).toHaveCount(1);
  await expect(stages.filter({ hasText: 'Downloader' })).toHaveJSProperty('open', true);
  const actions = page.getByRole('button', { name: 'More actions for /media/Pilot.mkv' });
  await actions.press('Enter');
  await expect(page.getByRole('button', { name: 'Decline', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Approve transcode' }).press('Enter');
  await expect(page.getByRole('dialog')).toContainText('/media/Pilot.mkv');
  await page.keyboard.press('Escape');
});

test('Marketplace keeps one leading action for each runtime and package state', async ({ page }) => {
  await phone(page);
  await installLargeCatalog(page);
  await page.goto('/?tab=marketplace');
  await page.getByRole('tab', { name: 'Installed', exact: true }).click();
  const cards = page.getByRole('tabpanel').getByRole('article');
  await expect(cards).toHaveCount(5);
  const card = (name: string) => cards.filter({ has: page.getByRole('heading', { name, exact: true }) });
  for (const [app, action] of [
    ['Grafana', 'Update Grafana'], ['Sonarr', 'Update Sonarr'], ['Bazarr', 'Configure in Services'],
    ['Radarr', 'Deployment logs'], ['Lidarr', 'Repair'],
  ]) {
    await expect(card(app).locator('.af-actions > [data-tone="accent"]')).toHaveText(action);
  }
  await expect(card('Sonarr').getByRole('link', { name: 'Release notes for v2.0' })).toBeVisible();
  await card('Sonarr').getByRole('button', { name: 'More actions for Sonarr' }).press('Enter');
  await expect(card('Sonarr').getByRole('link', { name: 'Open app' })).toBeVisible();
  await expect(card('Sonarr').getByRole('button', { name: 'Check updates for Sonarr' })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('tab', { name: 'Updates available' }).click();
  await expect(cards).toHaveCount(2);
});

for (const theme of ['light', 'dark']) {
  test(`Marketplace opens the bundled inspector directly in the ${theme} host`, async ({ page }) => {
    await phone(page);
    await installLargeCatalog(page);
    await page.addInitScript(theme => localStorage.setItem('aetherflow-theme', theme), theme);
    const pluginId = 'telemetry-inspector';
    await page.route('**/api/v1/auth/plugins', route => route.fulfill({ json: { plugins: [
      { id: pluginId, name: 'Telemetry Inspector', enabled: true, healthy: true, version: '1.0.0', granted_scopes: [] },
    ] } }));
    await page.route(`**/api/v1/auth/plugins/${pluginId}/ui`, route => route.fulfill({
      contentType: 'text/html',
      headers: { 'Content-Security-Policy': "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'none'; frame-ancestors 'self'; sandbox allow-scripts" },
      body: readFileSync(resolve(__dirname, '../../../plugins/telemetry-inspector/frontend/dist/index.html'), 'utf8'),
    }));
    await page.route(`**/api/v1/auth/plugins/${pluginId}/proxy/status`, route => route.fulfill({ json: { status: 'ok' } }));
    await page.goto('/?tab=marketplace');
    await expect(page.getByRole('tabpanel').getByRole('article')).toHaveCount(77);
    await expectAboveDock(page, page.getByRole('tab', { name: 'Installed plugins' }));
    await page.getByRole('searchbox').fill('nozzzzzz');
    await page.getByRole('combobox', { name: 'Category' }).selectOption('Arr Stack');
    const plugins = page.getByRole('tab', { name: 'Installed plugins' });
    await expectAboveDock(page, plugins);
    await plugins.press('Enter');
    const open = page.getByRole('button', { name: 'Open UI' });
    await expectAboveDock(page, open);
    await open.click();
    const dialog = page.getByRole('dialog', { name: /Telemetry Inspector/ });
    const frame = dialog.locator('iframe').contentFrame();
    await expect(frame.getByTestId('telemetry-inspector-bridge-output')).toContainText('"status": "ok"');
    const background = await dialog.evaluate(el => getComputedStyle(el).backgroundColor);
    await expect(frame.locator('body')).toHaveCSS('background-color', background);
    await expect(frame.locator('main')).toHaveCSS('border-top-width', '0px');
    await expect(frame.locator('.version')).toHaveCSS('border-radius', '0px');
    await expect(dialog.getByRole('button')).toHaveCount(1);
    await dialog.getByRole('button', { name: 'Close dialog' }).click();
    await expect(open).toBeFocused();
    await page.getByRole('tab', { name: 'Application catalog' }).click();
    await expect(page.getByRole('searchbox')).toHaveValue('nozzzzzz');
    await expect(page.getByRole('combobox', { name: 'Category' })).toHaveValue('Arr Stack');
    await page.getByRole('button', { name: 'Clear filters' }).click();
    await expect(page.getByRole('heading', { name: 'Sonarr' })).toBeVisible();
  });
}
