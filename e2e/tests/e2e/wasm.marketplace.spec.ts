import { expect, test as base, type Page } from '@playwright/test';
import { clickAction } from './support/menus';
import {
  buildAppNetworkUsageReport,
  buildMarketplaceCatalog,
  installAetherFlowMocks,
  installAppNetworkUsageMock,
  installLiveConnection,
  installMarketplaceMock,
  trackPageHealth,
  type LiveConnection,
  type MarketplaceMock,
  type MockAppNetworkUsage,
  type MockAppNetworkUsageReport,
  type PageHealth,
} from './support/mockAetherFlow';

const CATALOG_PATH = '/api/v1/public/marketplace';
const PLUGINS_PATH = '/api/v1/auth/plugins';
const TRAFFIC_PATH = '/api/v1/auth/system/network/apps';
const INSTALLER_FAILED = 'The package installer failed. Rollback and data recovery are not confirmed; check application state before retrying.';
const HOMEBOX_DOWNGRADE = 'Refusing channel-switch downgrade to 0.21.0: HomeBox SQLite migrations are forward-only.';
const HOST_BUSY = {
  status: 409,
  code: 'LIFECYCLE_ADMISSION_UNAVAILABLE',
  message: 'Another host operation is in progress. Retry after it finishes.',
};

const packagePath = (id: string, action: string) => `/api/v1/admin/packages/${id}/${action}`;
const progressPath = (id: string) => `/api/v1/auth/packages/${id}/progress`;

/** Every scenario fails on an undeclared console error, page error, CSP violation or HTTP error. */
const test = base.extend<{
  health: PageHealth;
  market: MarketplaceMock;
  live: LiveConnection;
  liveMarket: MarketplaceMock;
}>({
  health: [async ({ page }, use) => {
    const health = await trackPageHealth(page);
    await use(health);
    await health.assertClean();
  }, { auto: true }],
  market: async ({ page, health: _health }, use) => {
    await installAetherFlowMocks(page, { authenticated: true });
    await use(await installMarketplaceMock(page));
  },
  live: async ({ page, health: _health }, use) => {
    await installAetherFlowMocks(page, { authenticated: true, enableWS: true });
    await use(await installLiveConnection(page));
  },
  liveMarket: async ({ page, live }, use) => {
    await use(await installMarketplaceMock(page, buildMarketplaceCatalog(), (event) => live.push(event)));
  },
});

function card(page: Page, name: string) {
  return page.getByRole('article', { name: `${name} application`, exact: true });
}

/** An action of one card, whether it is visible or in the closed "More actions" menu. */
function cardAction(page: Page, name: string, action: string) {
  return card(page, name).getByRole('button', { name: action, exact: true, includeHidden: true });
}

function toast(page: Page, message: string) {
  return page.locator('.af-toasts').getByText(message, { exact: true });
}

function errorToast(page: Page, message: string) {
  return page.locator('.af-toasts').getByRole('alert').filter({ hasText: message });
}

function connected(page: Page) {
  return page.getByText('API connected', { exact: true });
}

async function openMarketplace(page: Page): Promise<void> {
  await page.goto('/?tab=marketplace');
  await expect(page.getByRole('heading', { name: 'AetherMarketplace', exact: true })).toBeVisible();
  await expect(card(page, 'GitLab')).toBeVisible();
}

async function expectCards(page: Page, names: string[]): Promise<void> {
  await expect(page.getByRole('article').getByRole('heading', { level: 3 })).toHaveText(names);
  await expect(page.locator('.af-mkt-summary'))
    .toHaveText(`${names.length} matching · 10 applications in your catalog`);
}

test.describe('Marketplace catalog contract', () => {
  test('filters by search, category and installation state', async ({ page, market }) => {
    await openMarketplace(page);
    const all = ['Bazarr', 'GitLab', 'HomeBox', 'Jellyfin', 'Netdata', 'Nextcloud', 'qBittorrent', 'Readarr', 'Sonarr', 'Tailscale'];
    await expectCards(page, all);

    await test.step('search', async () => {
      const search = page.getByRole('searchbox', { name: 'Search applications' });
      // The search is fuzzy and also reads descriptions: the best match comes first.
      await search.fill('gitlab');
      await expect(page.getByRole('article').first()).toHaveAccessibleName('GitLab application');
      await expect(card(page, 'Sonarr')).toHaveCount(0);
      await search.fill('no-such-application');
      await expect(page.getByRole('heading', { name: 'No matching applications', exact: true })).toBeVisible();
      await expect(page.getByRole('article')).toHaveCount(0);
      await page.getByRole('button', { name: 'Clear filters', exact: true }).click();
      await expect(search).toHaveValue('');
      await expectCards(page, all);
    });

    await test.step('category', async () => {
      const category = page.getByRole('combobox', { name: 'Category', exact: true });
      const groups: Array<[label: string, names: string[]]> = [
        ['Media & IPTV', ['Jellyfin']],
        ['Arr stack', ['Bazarr', 'Readarr', 'Sonarr']],
        ['Download clients', ['qBittorrent']],
        ['Cloud & storage', ['Nextcloud']],
        ['Network & VPN', ['Tailscale']],
        ['Monitoring & security', ['Netdata']],
        ['Productivity & desktop', ['GitLab', 'HomeBox']],
      ];
      expect(groups.flatMap(([, names]) => names)).toHaveLength(all.length);
      for (const [label, names] of groups) {
        await category.selectOption({ label });
        await expectCards(page, names);
      }
      await category.selectOption({ label: 'All categories' });
      await expectCards(page, all);
    });

    await test.step('installation state', async () => {
      await page.getByRole('tab', { name: 'Installed', exact: true }).click();
      await expectCards(page, ['HomeBox', 'Jellyfin', 'Netdata', 'qBittorrent', 'Sonarr']);
      await page.getByRole('tab', { name: 'Updates available', exact: true }).click();
      await expectCards(page, ['Sonarr']);
      await page.getByRole('tab', { name: 'Application catalog', exact: true }).click();
      await expectCards(page, all);
    });
    expect(market.writes, 'filtering is local').toEqual([]);
  });

  test('shows the version, channel and availability of every catalog state', async ({ page, market }) => {
    await openMarketplace(page);

    await expect(card(page, 'Bazarr').getByText('Available', { exact: true })).toBeVisible();
    await expect(cardAction(page, 'Bazarr', 'Install')).toBeEnabled();
    await expect(card(page, 'Jellyfin').getByText('Installed 10.11.4', { exact: true })).toBeVisible();
    await expect(cardAction(page, 'Jellyfin', 'Install')).toHaveCount(0);
    await expect(card(page, 'Sonarr').getByText('Installed 4.0.15', { exact: true })).toBeVisible();
    await expect(card(page, 'Sonarr').getByRole('link', { name: 'Release notes for v4.0.16' }))
      .toHaveAttribute('href', market.app('sonarr').update_url!);
    await expect(cardAction(page, 'Readarr', 'Retired upstream')).toBeDisabled();
    await expect(card(page, 'Readarr').getByText('Pinned archive required', { exact: true })).toBeVisible();

    const nightlyCapable = ['bazarr', 'homebox', 'jellyfin', 'sonarr'];
    await expect(page.getByTestId(/^channel-select-/)).toHaveCount(nightlyCapable.length);
    for (const id of nightlyCapable) {
      const select = page.getByTestId(`channel-select-${id}`);
      await expect(select).toHaveValue(market.app(id).selected_channel);
      await expect(select.locator('option')).toHaveText(market.app(id).update_channels!.map(({ label }) => label));
    }
    await expect(page.getByTestId('channel-nightly-badge')).toHaveCount(1);
    await expect(card(page, 'HomeBox').getByTestId('channel-nightly-badge')).toHaveText('Nightly');
  });

  test('checks for updates and offers what the check found', async ({ page, market }) => {
    await openMarketplace(page);
    await expect(cardAction(page, 'Netdata', 'Update Netdata')).toHaveCount(0);

    Object.assign(market.app('netdata'), { latest_version: '2.8.2', update_available: true });
    await clickAction(cardAction(page, 'Netdata', 'Check updates for Netdata'));
    await expect(toast(page, 'Update check completed for netdata')).toBeVisible();
    await expect(cardAction(page, 'Netdata', 'Update Netdata')).toBeVisible();

    await page.getByRole('button', { name: 'Check updates', exact: true }).click();
    await expect(toast(page, 'Catalog update check completed')).toBeVisible();
    expect(market.writes).toEqual([
      { method: 'POST', path: packagePath('netdata', 'check-update'), search: '', body: null },
      { method: 'POST', path: packagePath('updates', 'check'), search: '', body: null },
    ]);
  });

  test('explains an update check that failed instead of offering the last known version', async ({ page, market }) => {
    Object.assign(market.app('jellyfin'), {
      latest_version: '10.11.5', update_available: true, update_error: 'Upstream did not answer',
    });
    await openMarketplace(page);

    await expect(card(page, 'Jellyfin').getByText('Update check failed: Upstream did not answer')).toBeVisible();
    await expect(cardAction(page, 'Jellyfin', 'Update Jellyfin')).toHaveCount(0);
    await page.getByRole('tab', { name: 'Updates available', exact: true }).click();
    await expectCards(page, ['Sonarr']);
  });

  test('recovers from a catalog that could not be read', async ({ page, market, health }) => {
    health.expectHttpError('GET', CATALOG_PATH, 503);
    let available = false;
    await page.route(`**${CATALOG_PATH}`, async (route) => {
      if (available) await route.fallback();
      else await route.fulfill({ status: 503, json: { code: 'STATUS_UNAVAILABLE', message: 'Package inventory is unavailable.' } });
    });
    await page.goto('/?tab=marketplace');
    const alert = page.getByRole('alert').filter({ hasText: 'Package inventory is unavailable.' });
    await expect(alert).toBeVisible();
    await expect(page.getByRole('searchbox', { name: 'Search applications' })).toBeDisabled();

    available = true;
    await alert.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(card(page, 'GitLab')).toBeVisible();
    await expect(alert).toHaveCount(0);
    await expect(page.getByRole('searchbox', { name: 'Search applications' })).toBeEnabled();
    expect(market.writes).toEqual([]);
  });

  test('lists every other application when one catalog entry cannot be read', async ({ page, market }) => {
    await page.route(`**${CATALOG_PATH}`, (route) => route.fulfill({
      json: buildMarketplaceCatalog().map((app) => (app.id === 'netdata' ? { ...app, hits: 'many' } : app)),
    }));
    await openMarketplace(page);

    await expect(page.getByRole('article')).toHaveCount(9);
    await expect(card(page, 'Netdata')).toHaveCount(0);
    await expect(page.getByTestId('catalog-rejected')).toContainText('netdata');
    await expect(page.getByRole('searchbox', { name: 'Search applications' })).toBeEnabled();
    expect(market.writes).toEqual([]);
  });

  test('gives an account without administrator access a read-only catalog', async ({ page, health: _health }) => {
    await installAetherFlowMocks(page, { authenticated: true, userRole: 'user' });
    const market = await installMarketplaceMock(page);
    await openMarketplace(page);

    await expect(page.getByText('Application inventory is read-only unless authenticated administrator inventory is available.')).toBeVisible();
    await expect(card(page, 'Bazarr').getByText('Administrator required', { exact: true })).toBeVisible();
    await expect(page.getByTestId(/^channel-select-/)).toHaveCount(0);
    for (const action of ['Install', 'Repair', 'Remove', 'Update Sonarr', 'Check updates']) {
      await expect(page.getByRole('button', { name: action, exact: true, includeHidden: true })).toHaveCount(0);
    }
    expect(market.writes).toEqual([]);
  });
});

test.describe('Marketplace lifecycle contract', () => {
  test('installs an application and streams its progress and log', async ({ page, market }) => {
    await openMarketplace(page);
    await cardAction(page, 'Bazarr', 'Install').click();
    await expect(toast(page, 'Installation started for bazarr')).toBeVisible();
    expect(market.writes).toEqual([
      { method: 'POST', path: packagePath('bazarr', 'install'), search: '', body: null },
    ]);

    const bazarr = card(page, 'Bazarr');
    const progress = bazarr.getByRole('progressbar', { name: 'Installation progress for bazarr' });
    await expect(bazarr.getByText('Installing', { exact: true })).toBeVisible();
    await expect(progress).toHaveAttribute('aria-valuetext', '5%');
    await expect(page.getByTestId('channel-select-bazarr')).toBeDisabled();

    await test.step('the log drawer follows the job', async () => {
      await cardAction(page, 'Bazarr', 'Deployment logs').click();
      const drawer = page.getByRole('dialog', { name: 'Deployment Status' });
      const log = drawer.getByRole('log', { name: 'Deployment logs' });
      await expect(drawer.getByRole('heading', { name: 'bazarr', exact: true })).toBeVisible();
      await expect(log).toContainText('Starting install for Bazarr...');

      await market.report('bazarr', 45, 'Downloading Bazarr 1.5.3');
      await expect(log).toContainText('Downloading Bazarr 1.5.3');
      await expect(drawer.getByText('45%', { exact: true })).toBeVisible();
      await market.report('bazarr', 80, 'Starting bazarr.service');
      await expect(log).toContainText('Starting bazarr.service');
      await expect(drawer.getByText('80%', { exact: true })).toBeVisible();
      await expect(log.locator('.af-mkt-dep-line')).toContainText([
        'Installation started successfully',
        'Starting install for Bazarr...',
        'Downloading Bazarr 1.5.3',
        'Starting bazarr.service',
      ]);

      await market.finish('bazarr');
      await expect(drawer.getByText('100%', { exact: true })).toBeVisible();
      await expect(drawer.getByText('Install · Completed', { exact: true })).toBeVisible();
      await page.keyboard.press('Escape');
      await expect(drawer).toHaveCount(0);
    });

    await expect(toast(page, 'Operation completed for bazarr')).toHaveCount(1);
    await expect(bazarr.getByText('Installed 1.5.3', { exact: true })).toBeVisible();
    await expect(progress).toHaveCount(0);
    await expect(cardAction(page, 'Bazarr', 'Install')).toHaveCount(0);
    expect(new Set(market.progressPolls), 'every poll names the accepted job')
      .toEqual(new Set([market.app('bazarr').last_job!.job_id]));
  });

  test('updates an application to the version the card offered', async ({ page, market }) => {
    await openMarketplace(page);
    await cardAction(page, 'Sonarr', 'Update Sonarr').click();
    await expect(toast(page, 'Update started for sonarr')).toBeVisible();
    expect(market.writes).toEqual([{
      method: 'POST', path: packagePath('sonarr', 'update'), search: '',
      body: { expected_target_version: '4.0.16' },
    }]);
    const sonarr = card(page, 'Sonarr');
    await expect(sonarr.getByText('Updating', { exact: true })).toBeVisible();
    await expect(cardAction(page, 'Sonarr', 'Remove')).toBeDisabled();

    await market.report('sonarr', 60, 'Replacing application files');
    await expect(sonarr.getByText('Replacing application files', { exact: true })).toBeVisible();
    await expect(sonarr.getByText('60%', { exact: true })).toBeVisible();
    await market.finish('sonarr');

    await expect(toast(page, 'Operation completed for sonarr')).toBeVisible();
    await expect(sonarr.getByText('Installed 4.0.16', { exact: true })).toBeVisible();
    await expect(cardAction(page, 'Sonarr', 'Update Sonarr')).toHaveCount(0);
    await page.getByRole('tab', { name: 'Updates available', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'No matching applications', exact: true })).toBeVisible();
  });

  test('repairs an application after confirmation and keeps its version', async ({ page, market }) => {
    await openMarketplace(page);
    await clickAction(cardAction(page, 'Jellyfin', 'Repair'));
    const dialog = page.getByRole('dialog', { name: 'Repair Jellyfin' });
    await expect(dialog).toContainText('Reapply the installer using the existing configuration and data.');
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect(market.writes, 'cancelling sends nothing').toEqual([]);

    await clickAction(cardAction(page, 'Jellyfin', 'Repair'));
    await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect(toast(page, 'Repair started for jellyfin')).toBeVisible();
    expect(market.writes).toEqual([
      { method: 'POST', path: packagePath('jellyfin', 'reinstall'), search: '', body: null },
    ]);
    await expect(card(page, 'Jellyfin').getByText('Installing', { exact: true })).toBeVisible();

    await market.finish('jellyfin');
    await expect(toast(page, 'Operation completed for jellyfin')).toBeVisible();
    await expect(card(page, 'Jellyfin').getByText('Installed 10.11.4', { exact: true })).toBeVisible();
  });

  test('removes an application but keeps its data unless purging is confirmed', async ({ page, market }) => {
    await openMarketplace(page);

    await test.step('keep data by default', async () => {
      await clickAction(cardAction(page, 'qBittorrent', 'Remove'));
      const dialog = page.getByRole('dialog', { name: 'Uninstall qBittorrent' });
      await expect(dialog).toContainText('Remove the application and keep its data, configuration, secrets, and allocated port for a later reinstall.');
      await expect(dialog.getByRole('checkbox', { name: /Permanently purge application data/ })).not.toBeChecked();
      await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
      await expect(toast(page, 'Uninstall started for qbittorrent')).toBeVisible();
      expect(market.writes.splice(0)).toEqual([
        { method: 'POST', path: packagePath('qbittorrent', 'uninstall'), search: '', body: null },
      ]);
      await expect(card(page, 'qBittorrent').getByText('Uninstalling', { exact: true })).toBeVisible();
      await market.finish('qbittorrent');
      await expect(card(page, 'qBittorrent').getByText('Available', { exact: true })).toBeVisible();
      await expect(card(page, 'qBittorrent').getByText('Retained data', { exact: true })).toBeVisible();
    });

    await test.step('purge only after typing the exact package ID', async () => {
      await clickAction(cardAction(page, 'Netdata', 'Remove'));
      const dialog = page.getByRole('dialog', { name: 'Uninstall Netdata' });
      const confirm = dialog.getByRole('button', { name: 'Confirm', exact: true });
      await dialog.getByRole('checkbox', { name: /Permanently purge application data/ }).check();
      await expect(dialog).toContainText('Remove the application and permanently delete its data, configuration, secrets, and allocated port. This cannot be undone.');
      await expect(confirm).toBeDisabled();
      const packageId = dialog.getByRole('textbox', { name: 'Package ID to confirm data purge' });
      await packageId.fill('Netdata');
      await expect(confirm).toBeDisabled();
      await packageId.fill('netdata');
      await confirm.click();
      await expect(toast(page, 'Uninstall started for netdata')).toBeVisible();
      expect(market.writes.splice(0)).toEqual([
        { method: 'POST', path: packagePath('netdata', 'uninstall'), search: '?purge=true', body: null },
      ]);
      await market.finish('netdata');
      await expect(card(page, 'Netdata').getByText('Available', { exact: true })).toBeVisible();
      await expect(card(page, 'Netdata').getByText('Retained data', { exact: true })).toHaveCount(0);
    });

    await test.step('retained data can be purged later', async () => {
      await clickAction(cardAction(page, 'qBittorrent', 'Purge retained data'));
      const dialog = page.getByRole('dialog', { name: 'Purge retained data for qBittorrent' });
      await dialog.getByRole('textbox', { name: 'Package ID to confirm data purge' }).fill('qbittorrent');
      await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
      await expect(toast(page, 'Data purge started for qbittorrent')).toBeVisible();
      expect(market.writes).toEqual([
        { method: 'POST', path: packagePath('qbittorrent', 'uninstall'), search: '?purge=true', body: null },
      ]);
      await market.finish('qbittorrent');
      await expect(card(page, 'qBittorrent').getByText('Retained data', { exact: true })).toHaveCount(0);
    });
  });

  test('explains a busy host and installs on the next attempt', async ({ page, market, health }) => {
    health.expectHttpError('POST', packagePath('nextcloud', 'install'), 409);
    await openMarketplace(page);
    const nextcloud = card(page, 'Nextcloud');
    const install = cardAction(page, 'Nextcloud', 'Install');

    market.refuseNext(HOST_BUSY);
    await install.click();
    await expect(errorToast(page, HOST_BUSY.message)).toBeVisible();
    await expect(nextcloud.getByText(HOST_BUSY.message, { exact: true })).toBeVisible();
    await expect(nextcloud.getByText('Available', { exact: true })).toBeVisible();
    await expect(nextcloud.getByRole('progressbar')).toHaveCount(0);
    expect(market.progressPolls, 'a refused job is never polled').toEqual([]);

    await install.click();
    await expect(toast(page, 'Installation started for nextcloud')).toBeVisible();
    await expect(nextcloud.getByText(HOST_BUSY.message, { exact: true })).toHaveCount(0);
    await market.finish('nextcloud');
    await expect(cardAction(page, 'Nextcloud', 'Remove')).toBeEnabled();
    await expect(nextcloud.getByText('Installed', { exact: true })).toBeVisible();
    expect(market.writes.map(({ path }) => path)).toEqual([
      packagePath('nextcloud', 'install'), packagePath('nextcloud', 'install'),
    ]);
  });

  test('keeps the card unchanged when the server refuses an update', async ({ page, market, health }) => {
    const message = 'Cannot start update: target version lacks prior confirmation provenance';
    health.expectHttpError('POST', packagePath('sonarr', 'update'), 409);
    await openMarketplace(page);

    market.refuseNext({ status: 409, code: 'CONFLICT', message });
    await cardAction(page, 'Sonarr', 'Update Sonarr').click();
    await expect(errorToast(page, message)).toBeVisible();
    const sonarr = card(page, 'Sonarr');
    await expect(sonarr.getByText(message, { exact: true })).toBeVisible();
    await expect(sonarr.getByText('Installed 4.0.15', { exact: true })).toBeVisible();
    await expect(sonarr.getByText('Failed', { exact: true })).toHaveCount(0);
    await expect(cardAction(page, 'Sonarr', 'Update Sonarr')).toBeEnabled();
  });

  test('has no cancel control while a job runs and follows the job across a reload', async ({ page, market, health }) => {
    health.expectHttpError('GET', progressPath('jellyfin'), 503);
    await openMarketplace(page);
    await clickAction(cardAction(page, 'Jellyfin', 'Repair'));
    await page.getByRole('dialog', { name: 'Repair Jellyfin' }).getByRole('button', { name: 'Confirm', exact: true }).click();
    const jellyfin = card(page, 'Jellyfin');
    await expect(jellyfin.getByText('Installing', { exact: true })).toBeVisible();
    // The API has no cancel route, so the card must not suggest one.
    await expect(jellyfin.getByRole('button', { name: /cancel|stop|abort/i, includeHidden: true })).toHaveCount(0);

    await page.reload();
    await market.report('jellyfin', 35, 'Reapplying the Jellyfin installer');
    await expect(jellyfin.getByText('Reapplying the Jellyfin installer', { exact: true })).toBeVisible();
    await expect(jellyfin.getByText('35%', { exact: true })).toBeVisible();

    market.failProgress({ status: 503, code: 'STATUS_UNAVAILABLE', message: 'Job status is unavailable.' });
    await expect(jellyfin.getByText('Progress unavailable: Job status is unavailable.. Retrying…')).toBeVisible();
    market.failProgress(null);
    await expect(jellyfin.getByText(/^Progress unavailable/)).toHaveCount(0);

    await market.finish('jellyfin');
    await expect(toast(page, 'Operation completed for jellyfin')).toBeVisible();
    await expect(jellyfin.getByText('Installed 10.11.4', { exact: true })).toBeVisible();
    expect(new Set(market.progressPolls)).toEqual(new Set([market.app('jellyfin').last_job!.job_id]));
    expect(market.writes, 'a reload never repeats the write').toHaveLength(1);
  });

  test('never reports success for a job whose outcome is unknown', async ({ page, market, health }) => {
    await openMarketplace(page);

    await test.step('the API restarted during the job', async () => {
      const message = 'The API restarted before completion was confirmed. Check application state and logs before retrying; rollback and data recovery are not confirmed.';
      await cardAction(page, 'Bazarr', 'Install').click();
      await expect(card(page, 'Bazarr').getByText('Installing', { exact: true })).toBeVisible();
      await market.finish('bazarr', { status: 'interrupted', message });
      await expect(errorToast(page, message)).toBeVisible();
      await expect(card(page, 'Bazarr').getByText(message, { exact: true })).toBeVisible();
      await expect(cardAction(page, 'Bazarr', 'Install')).toBeEnabled();
    });

    await test.step('the receipt is gone', async () => {
      health.expectHttpError('GET', progressPath('nextcloud'), 404);
      const message = 'The package operation receipt is unavailable. Check the current package state.';
      await cardAction(page, 'Nextcloud', 'Install').click();
      await expect(card(page, 'Nextcloud').getByText('Installing', { exact: true })).toBeVisible();
      await market.forget('nextcloud');
      await expect(errorToast(page, message)).toBeVisible();
      await expect(card(page, 'Nextcloud').getByText('Outcome unconfirmed', { exact: true })).toBeVisible();
    });
    await expect(page.locator('.af-toasts').getByText(/^Operation completed/)).toHaveCount(0);
  });
});

test.describe('Marketplace live progress contract', () => {
  test('reads the catalog again only when a job starts and when it ends', async ({ page, liveMarket: market }) => {
    await openMarketplace(page);
    await expect(connected(page)).toBeVisible();
    const reads: string[] = [];
    page.on('request', (request) => {
      const { pathname } = new URL(request.url());
      if ([CATALOG_PATH, PLUGINS_PATH].includes(pathname)) reads.push(pathname);
    });

    await cardAction(page, 'Bazarr', 'Install').click();
    await expect(toast(page, 'Installation started for bazarr')).toBeVisible();
    const bazarr = card(page, 'Bazarr');
    for (let line = 1; line <= 60; line += 1) {
      await market.report('bazarr', 5 + line, `Unpacking file ${line}`);
    }
    await expect(bazarr.getByText('Unpacking file 60', { exact: true })).toBeVisible();
    await expect(bazarr.getByText('65%', { exact: true })).toBeVisible();
    expect(reads.sort()).toEqual([PLUGINS_PATH, CATALOG_PATH]);

    await market.finish('bazarr');
    await expect(toast(page, 'Operation completed for bazarr')).toHaveCount(1);
    await expect(bazarr.getByText('Installed 1.5.3', { exact: true })).toBeVisible();
    expect(reads.sort()).toEqual([PLUGINS_PATH, PLUGINS_PATH, CATALOG_PATH, CATALOG_PATH]);
    expect(market.progressPolls, 'nothing is polled while events arrive').toEqual([]);
  });

  test('shows a job that somebody else started, and why it failed', async ({ page, live, liveMarket: market }) => {
    await openMarketplace(page);
    await expect(connected(page)).toBeVisible();
    const homebox = card(page, 'HomeBox');
    const receipt = { job_id: 'job-elsewhere', action: 'update', started_at: '2026-12-01T12:00:00.000Z' };
    const event = { type: 'package:progress', package_id: 'homebox', progress: 40, line: 'Downloading', ...receipt };

    Object.assign(market.app('homebox'), { status: 'updating', job_id: receipt.job_id, started_at: receipt.started_at });
    live.push({ ...event, status: 'updating' });
    await expect(homebox.getByText('Updating', { exact: true })).toBeVisible();

    const finished_at = '2026-12-01T12:01:00.000Z';
    Object.assign(market.app('homebox'), {
      status: 'installed',
      last_job: { ...receipt, status: 'failed', finished_at, sanitized_summary: HOMEBOX_DOWNGRADE },
    });
    live.push({ ...event, status: 'failed', line: INSTALLER_FAILED, finished_at });
    await expect(errorToast(page, HOMEBOX_DOWNGRADE)).toHaveCount(1);
    await expect(homebox.getByText('Failed', { exact: true })).toBeVisible();
  });

  for (const lost of ['the connection', 'the last message']) {
    test(`notices the end of a job after losing ${lost}`, async ({ page, live, liveMarket: market }) => {
      await openMarketplace(page);
      await expect(connected(page)).toBeVisible();
      await cardAction(page, 'Bazarr', 'Install').click();
      const bazarr = card(page, 'Bazarr');
      await market.report('bazarr', 40, 'Downloading Bazarr 1.5.3');
      await expect(bazarr.getByText('Downloading Bazarr 1.5.3', { exact: true })).toBeVisible();

      if (lost === 'the connection') await live.drop();
      else live.push = () => {};
      await market.finish('bazarr');
      // A working connection is trusted for ten seconds before the page asks.
      await expect(toast(page, 'Operation completed for bazarr')).toHaveCount(1, { timeout: 15_000 });
      await expect(bazarr.getByText('Installed 1.5.3', { exact: true })).toBeVisible();
    });
  }
});

test.describe('Marketplace update channel contract', () => {
  test('switches Jellyfin to Nightly and installs the nightly build on the next update', async ({ page, market }) => {
    await openMarketplace(page);
    const jellyfin = card(page, 'Jellyfin');
    const channel = page.getByTestId('channel-select-jellyfin');
    const dialog = page.getByRole('dialog', { name: 'Switch Jellyfin to Nightly (unstable)' });

    await channel.selectOption('nightly');
    await expect(dialog.getByTestId('channel-switch-warning'))
      .toContainText('Pre-release builds can be unstable, and configuration or data changes may not be reversible.');
    await expect(dialog.getByTestId('channel-switch-message')).toContainText('Changing the channel does not install immediately.');
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect(channel).toHaveValue('stable');
    expect(market.writes, 'cancelling sends nothing').toEqual([]);

    await channel.selectOption('nightly');
    await dialog.getByTestId('channel-switch-confirm').click();
    await expect(toast(page, 'Update channel for Jellyfin set to Nightly (unstable)')).toBeVisible();
    expect(market.writes.splice(0)).toEqual([
      { method: 'PUT', path: packagePath('jellyfin', 'channel'), search: '', body: { channel: 'nightly' } },
    ]);
    await expect(channel).toHaveValue('nightly');
    await expect(jellyfin.getByTestId('channel-switch-hint')).toHaveText('Switches on next update');
    await expect(jellyfin.getByTestId('channel-nightly-badge'), 'the installed build is still stable').toHaveCount(0);

    Object.assign(market.app('jellyfin'), { latest_version: '10.12.0-unstable1', update_available: true });
    await clickAction(cardAction(page, 'Jellyfin', 'Check updates for Jellyfin'));
    await cardAction(page, 'Jellyfin', 'Update Jellyfin').click();
    await expect(jellyfin.getByText('Updating', { exact: true })).toBeVisible();
    await expect(channel).toBeDisabled();
    await market.finish('jellyfin');
    await expect(jellyfin.getByText('Installed 10.12.0-unstable1', { exact: true })).toBeVisible();
    await expect(jellyfin.getByTestId('channel-nightly-badge')).toHaveText('Nightly');
    await expect(jellyfin.getByTestId('channel-switch-hint')).toHaveCount(0);
    expect(market.writes.map(({ path, body }) => ({ path, body }))).toEqual([
      { path: packagePath('jellyfin', 'check-update'), body: null },
      { path: packagePath('jellyfin', 'update'), body: { expected_target_version: '10.12.0-unstable1' } },
    ]);
  });

  test('warns that returning to Stable is not a downgrade and explains a refused one', async ({ page, market }) => {
    await openMarketplace(page);
    const homebox = card(page, 'HomeBox');
    const channel = page.getByTestId('channel-select-homebox');

    await test.step('switch back to Stable', async () => {
      await channel.selectOption('stable');
      const dialog = page.getByRole('dialog', { name: 'Switch HomeBox to Stable' });
      await expect(dialog.getByTestId('channel-switch-warning'))
        .toContainText('AetherFlow does not automatically downgrade installed applications.');
      await expect(dialog.getByTestId('channel-switch-message'))
        .toContainText('HomeBox will stay on its current nightly build until a newer Stable release ships');
      await expect(dialog.getByTestId('channel-switch-detail'))
        .toContainText('To return to Stable immediately, uninstall and reinstall HomeBox.');
      await dialog.getByTestId('channel-switch-confirm').click();
      await expect(toast(page, 'Update channel for HomeBox set to Stable')).toBeVisible();
      expect(market.writes.splice(0)).toEqual([
        { method: 'PUT', path: packagePath('homebox', 'channel'), search: '', body: { channel: 'stable' } },
      ]);
      await expect(homebox.getByTestId('channel-nightly-badge')).toBeVisible();
      await expect(homebox.getByTestId('channel-switch-hint')).toBeVisible();
    });

    await test.step('the installer refuses an older Stable build', async () => {
      Object.assign(market.app('homebox'), { latest_version: '0.21.0', update_available: true });
      await page.getByRole('button', { name: 'Refresh catalog', exact: true }).click();
      await cardAction(page, 'HomeBox', 'Update HomeBox').click();
      await expect(homebox.getByText('Updating', { exact: true })).toBeVisible();
      await market.finish('homebox', { message: INSTALLER_FAILED, summary: HOMEBOX_DOWNGRADE });

      await expect(errorToast(page, HOMEBOX_DOWNGRADE)).toBeVisible();
      await expect(homebox.getByText(HOMEBOX_DOWNGRADE, { exact: true })).toBeVisible();
      await expect(homebox.getByText('Failed', { exact: true })).toBeVisible();
    });

    await test.step('the installed nightly build and the reason survive a reload', async () => {
      await page.reload();
      await expect(homebox.getByText(`Last update: failed — ${HOMEBOX_DOWNGRADE}`)).toBeVisible();
      await expect(homebox.getByText('Installed 0.22.0-rc.2', { exact: true })).toBeVisible();
      await expect(homebox.getByTestId('channel-nightly-badge')).toBeVisible();
      await expect(channel).toHaveValue('stable');
      await expect(channel).toBeEnabled();
      await expect(homebox.getByRole('button', { name: 'Repair', exact: true })).toBeVisible();
    });
  });

  test('shows why a job failed when only the catalog can report it', async ({ page, market, health }) => {
    health.expectHttpError('GET', progressPath('homebox'), 503);
    Object.assign(market.app('homebox'), { selected_channel: 'stable', latest_version: '0.21.0', update_available: true });
    await openMarketplace(page);
    await cardAction(page, 'HomeBox', 'Update HomeBox').click();
    const homebox = card(page, 'HomeBox');
    await expect(homebox.getByText('Updating', { exact: true })).toBeVisible();

    market.failProgress({ status: 503, code: 'STATUS_UNAVAILABLE', message: 'Job status is unavailable.' });
    await market.finish('homebox', { message: INSTALLER_FAILED, summary: HOMEBOX_DOWNGRADE });
    await expect(errorToast(page, HOMEBOX_DOWNGRADE)).toBeVisible();
    await expect(homebox.getByText(HOMEBOX_DOWNGRADE, { exact: true })).toBeVisible();
    await expect(homebox.getByText('Failed', { exact: true })).toBeVisible();
  });

  test('keeps the selected channel when the server refuses the switch', async ({ page, market, health }) => {
    const message = 'Cannot change update channel while a lifecycle job is active for this package';
    health.expectHttpError('PUT', packagePath('sonarr', 'channel'), 409);
    await openMarketplace(page);
    const channel = page.getByTestId('channel-select-sonarr');

    market.refuseNext({ status: 409, code: 'CONFLICT', message });
    await channel.selectOption('nightly');
    await page.getByTestId('channel-switch-confirm').click();
    await expect(errorToast(page, message)).toBeVisible();
    await expect(channel).toHaveValue('stable');
    await expect(channel).toBeEnabled();
    await expect(card(page, 'Sonarr').getByTestId('channel-switch-hint')).toHaveCount(0);
  });
});

test.describe('GitLab contract', () => {
  test('states its memory requirement, has no Nightly channel and installs on the Stable track', async ({ page, market, baseURL }) => {
    await openMarketplace(page);
    const gitlab = card(page, 'GitLab');
    await expect(gitlab.locator('.af-mkt-desc')).toHaveText(market.app('gitlab').desc);
    await expect(gitlab.locator('.af-mkt-desc')).toContainText('Needs at least 4 GB of memory.');
    await expect(gitlab.locator('.af-mkt-card-cat')).toHaveText('Productivity & desktop');
    await expect(page.getByTestId('channel-control-gitlab')).toHaveCount(0);
    const icon = gitlab.getByRole('img', { name: 'GitLab icon' }).locator('img');
    await expect(icon).toHaveAttribute('src', '/img/gitlab.png');
    await expect.poll(() => icon.evaluate((image: HTMLImageElement) => image.naturalWidth)).toBeGreaterThan(0);

    await cardAction(page, 'GitLab', 'Install').click();
    await expect(toast(page, 'Installation started for gitlab')).toBeVisible();
    expect(market.writes).toEqual([
      { method: 'POST', path: packagePath('gitlab', 'install'), search: '', body: null },
    ]);
    await market.finish('gitlab');
    await expect(gitlab.getByText('Installed 19.7.0-ce.0', { exact: true })).toBeVisible();
    // GitLab listens on loopback, so only a browser on the server itself gets a direct link.
    await expect(gitlab.getByRole('link', { name: 'Open app', exact: true }))
      .toHaveAttribute('href', `http://${new URL(baseURL!).hostname}:8470`);
  });

  test('confirms a forward-only update before it starts', async ({ page, market }) => {
    Object.assign(market.app('gitlab'), {
      status: 'installed', installed_channel: 'stable', installed_version: '19.6.2-ce.0', update_available: true,
    });
    await openMarketplace(page);
    const update = cardAction(page, 'GitLab', 'Update GitLab');
    const dialog = page.getByRole('dialog', { name: 'Update GitLab' });

    await update.click();
    await expect(dialog).toContainText("GitLab can't go back to an older version after this update.");
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect(market.writes, 'cancelling sends nothing').toEqual([]);

    await update.click();
    await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect(toast(page, 'Update started for gitlab')).toBeVisible();
    expect(market.writes).toEqual([{
      method: 'POST', path: packagePath('gitlab', 'update'), search: '',
      body: { expected_target_version: '19.7.0-ce.0' },
    }]);
    await market.finish('gitlab');
    await expect(card(page, 'GitLab').getByText('Installed 19.7.0-ce.0', { exact: true })).toBeVisible();
  });
});

test.describe('Overview Top apps by traffic contract', () => {
  const GIB = 1024 ** 3;
  const usage = (id: string, name: string, down: number, up: number): MockAppNetworkUsage => ({
    id, name, rx_bytes: down * GIB, tx_bytes: up * GIB, rx_bytes_sec: 1024, tx_bytes_sec: 2048,
  });
  const APPS = [
    usage('sonarr', 'Sonarr', 2, 1),
    usage('qbittorrent', 'qBittorrent', 600, 200),
    usage('gitlab', 'GitLab', 12, 4),
    usage('jellyfin', 'Jellyfin', 20, 380),
    usage('netdata', 'Netdata', 0, 0),
    usage('nextcloud', 'Nextcloud', 30, 10),
    usage('bazarr', 'Bazarr', 1, 0.5),
  ];

  const widget = (page: Page) => page.getByTestId('app-network-usage');

  async function openOverview(page: Page): Promise<void> {
    await page.goto('/?tab=overview');
    await expect(widget(page).getByRole('heading', { name: 'Top apps by traffic', exact: true })).toBeVisible();
  }

  test('ranks applications by total traffic and follows the selected window', async ({ page, health: _health }) => {
    await installAetherFlowMocks(page, { authenticated: true });
    const traffic = await installAppNetworkUsageMock(page, (days) => buildAppNetworkUsageReport(days, {
      status: 'active', measured_since: '2026-11-20T12:00:00Z', apps: days === 7 ? [APPS[0]] : APPS,
    }));
    await openOverview(page);

    const names = widget(page).locator('.af-ov-app-name');
    await expect(names).toHaveText(['qBittorrent', 'Jellyfin', 'Nextcloud', 'GitLab', 'Sonarr']);
    await expect(widget(page).getByText(/^Measured since .*\b20\b/)).toBeVisible();
    const busiest = widget(page).getByRole('listitem').first();
    await expect(busiest.locator('.af-ov-app-value')).toHaveText([/Downloaded.*600/, /Uploaded.*200/]);
    await expect(busiest.locator('.af-v2-meter-fill').first()).toHaveAttribute('style', /width:\s*75(?:\.00)?%/);

    await widget(page).getByRole('button', { name: 'Show all 6 apps', exact: true }).click();
    await expect(names).toHaveText(['qBittorrent', 'Jellyfin', 'Nextcloud', 'GitLab', 'Sonarr', 'Bazarr']);
    await widget(page).getByRole('button', { name: 'Show fewer apps', exact: true }).click();
    await expect(names).toHaveCount(5);

    await page.getByTestId('data-usage-window-7d').click();
    await expect(names).toHaveText(['Sonarr']);
    await page.getByTestId('data-usage-window-90d').click();
    await expect(names).toHaveCount(5);
    expect(new Set(traffic.requestedDays)).toEqual(new Set([30, 7, 90]));
  });

  const emptyStates: Array<[MockAppNetworkUsageReport['status'], string]> = [
    ['starting', 'No app traffic measured yet. The first results appear within a few minutes.'],
    ['disabled', 'Per-app traffic measurement is turned off on this server.'],
    ['unsupported', 'This host does not support per-app traffic measurement.'],
    ['unavailable', 'Per-app traffic is unavailable right now.'],
  ];
  for (const [status, message] of emptyStates) {
    test(`explains an empty list while measurement is ${status}`, async ({ page, health: _health }) => {
      await installAetherFlowMocks(page, { authenticated: true });
      await installAppNetworkUsageMock(page, (days) => buildAppNetworkUsageReport(days, { status }));
      await openOverview(page);
      await expect(widget(page).getByRole('note')).toHaveText(message);
      await expect(widget(page).getByRole('listitem')).toHaveCount(0);
    });
  }

  test('says when stored totals no longer grow, and when the report cannot be read', async ({ page, health }) => {
    health.expectHttpError('GET', TRAFFIC_PATH, 503);
    await installAetherFlowMocks(page, { authenticated: true });
    await installAppNetworkUsageMock(page, (days) => days === 7
      ? { status: 503, code: 'APP_NETWORK_USAGE_UNAVAILABLE', message: 'Per-app network usage is unavailable' }
      : buildAppNetworkUsageReport(days, { status: 'disabled', apps: APPS }));
    await openOverview(page);
    await expect(widget(page).getByRole('listitem')).toHaveCount(5);
    await expect(widget(page).getByRole('note')).toContainText('Per-app traffic measurement is turned off on this server.');

    await page.getByTestId('data-usage-window-7d').click();
    await expect(widget(page).getByRole('note')).toHaveText('Per-app traffic is unavailable right now.');
    await expect(widget(page).getByRole('listitem')).toHaveCount(0);
  });
});
