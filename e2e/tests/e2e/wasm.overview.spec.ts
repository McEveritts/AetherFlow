import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, chooseDeviceLanguage, openSettings } from './support/settings';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { STANDARD_SERVICES, STANDARD_TOPOLOGY } from './support/overviewFixtures';

test('applies the displayed bandwidth recommendation explicitly and reports daemon failures', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const applied: unknown[] = [];
  let reject = false;
  await page.route('**/api/v1/admin/ai/bandwidth/analyze', (route) => route.fulfill({ json: {
    reasoning: 'Keep capacity for active streams.', recommended_upload_kbps: 160, recommended_download_kbps: 960,
  } }));
  await page.route('**/api/v1/admin/ai/bandwidth/apply', (route) => {
    applied.push(route.request().postDataJSON());
    return reject ? route.fulfill({
      status: 502, json: { code: 'BAD_GATEWAY', error: 'Torrent daemon rejected RPC request' },
    }) : route.fulfill({ json: { message: 'Limits applied successfully to Torrent engine via RPC' } });
  });
  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'AI / capacity predictions', exact: true, level: 3 })).toBeVisible();
  await page.getByRole('button', { name: 'Analyze bandwidth', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Bandwidth recommendation', exact: true, level: 4 })).toBeVisible();
  await expect(page.getByText('RX 960 KiB/s · TX 160 KiB/s', { exact: true })).toBeVisible();
  expect(applied).toEqual([]);
  const apply = page.getByRole('button', { name: 'Apply bandwidth limits', exact: true });
  await apply.click();
  await expect(page.getByRole('status').filter({ hasText: 'Bandwidth limits applied' })).toBeVisible();
  expect(applied).toEqual([{ upload_kbps: 160, download_kbps: 960 }]);

  reject = true;
  await apply.click();
  await expect(page.getByRole('alert').filter({ hasText: 'Torrent daemon rejected RPC request' })).toBeVisible();
  await expect(page.getByRole('status').filter({ hasText: 'Bandwidth limits applied' })).toHaveCount(0);
  await expect(apply).toBeEnabled();
  expect(applied).toHaveLength(2);
});

test('does not apply malformed recommendations or expose administrator actions to ordinary users', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let requests = 0;
  await page.route('**/api/v1/admin/ai/bandwidth/analyze', (route) => route.fulfill({ json: {
    reasoning: 'Invalid provider result', recommended_upload_kbps: -1,
  } }));
  await page.route('**/api/v1/admin/ai/bandwidth/apply', (route) => {
    requests += 1;
    return route.fulfill({ json: {} });
  });
  await page.goto('/');
  await page.getByRole('button', { name: 'Analyze bandwidth', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Apply bandwidth limits', exact: true })).toBeDisabled();
  await expect(page.getByText('Invalid bandwidth recommendation', { exact: true })).toBeVisible();
  expect(requests).toBe(0);

  await page.route('**/api/v1/auth/session', (route) => route.fulfill({ json: {
    id: 2, username: 'member', role: 'user', is_oauth: false,
  } }));
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Analyze bandwidth', exact: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Apply bandwidth limits', exact: true })).toHaveCount(0);
});

test('draws each returned service link and preserves an isolated service', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const ids = ['Gateway', 'Service A', 'Service B', 'Isolated'];
  const links = [{ source: 'Gateway', target: 'Service A' }, { source: 'Service A', target: 'Service B' }];
  await page.route('**/api/v1/auth/system/topology', route => route.fulfill({ json: {
    nodes: ids.map(id => ({ id, status: 'running' })), links,
  } }));
  await page.goto('/');
  const graph = page.getByRole('group', { name: 'Service topology graph' });
  await expect(graph.getByRole('button', { name: 'Isolated', exact: true })).toBeVisible({ timeout: 15_000 });

  // Verify curved cubic Bézier connectors and edge pill badges.
  await expect(graph.locator('path.af-topo-edge')).toHaveCount(2);
  await expect(graph.locator('.af-topo-edge-pill')).toHaveCount(2);
  for (const { source, target } of links) {
    const edge = graph.locator(`path[data-source="${source}"][data-target="${target}"]`);
    await expect(edge).toHaveCount(1);
    await expect(edge).toHaveAttribute('d', /^M\s+.*C\s+/);
  }

  // Verify tiered left-to-right column layout and preserved isolated service.
  const gatewayNode = graph.getByRole('button', { name: 'Gateway', exact: true });
  const serviceANode = graph.getByRole('button', { name: 'Service A', exact: true });
  const serviceBNode = graph.getByRole('button', { name: 'Service B', exact: true });
  const isolatedNode = graph.getByRole('button', { name: 'Isolated', exact: true });
  await expect(gatewayNode).toHaveAttribute('data-tier', 'gateway');
  await expect(serviceANode).toHaveAttribute('data-tier', 'service');
  await expect(isolatedNode).toHaveAttribute('data-tier', 'service');
  await expect(serviceBNode).toHaveAttribute('data-tier', 'dependency');

  const parseTranslateX = async (locator: ReturnType<typeof graph.getByRole>) => {
    const transform = (await locator.getAttribute('transform')) || '';
    const match = transform.match(/^translate\(([-\d.]+),([-\d.]+)\)$/);
    expect(match, `expected translate(x,y), got ${transform}`).not.toBeNull();
    return Number(match![1]);
  };
  const gatewayX = await parseTranslateX(gatewayNode);
  const serviceAX = await parseTranslateX(serviceANode);
  const serviceBX = await parseTranslateX(serviceBNode);
  expect(gatewayX).toBeLessThan(serviceAX);
  expect(serviceAX).toBeLessThan(serviceBX);

  // Verify legend items, inline map caption, fit-content hook, legibility-floor width var, and circled help icon button.
  await expect(graph).toHaveAttribute('data-fit-content', 'true');
  const minWidthVar = await graph.evaluate((el) =>
    getComputedStyle(el).getPropertyValue('--af-topo-min-w').trim(),
  );
  expect(parseFloat(minWidthVar)).toBeGreaterThan(200);
  const legend = page.locator('.af-topo-legend');
  for (const label of ['Active', 'Standby', 'Exceptions', 'Link', 'Two-way']) {
    await expect(legend.getByText(label, { exact: true })).toBeVisible();
  }
  await expect(legend.locator('.af-topo-caption--inline')).toHaveText('7 services · 2 links');
  const helpBtn = page.locator('.af-overview[data-ui="v2"] .af-topology-help-btn');
  await expect(helpBtn).toBeVisible();
  const helpStyle = await helpBtn.evaluate((el) => {
    const base = getComputedStyle(el);
    const before = getComputedStyle(el, '::before');
    return {
      fontSize: parseFloat(base.fontSize),
      mask: before.maskImage || before.webkitMaskImage || '',
    };
  });
  expect(helpStyle.fontSize).toBe(0);
  expect(helpStyle.mask).toContain('data:image/svg+xml');

  // Verify search filter highlights matching services and dims others (including data-dimmed edges).
  const searchInput = page.getByRole('searchbox', { name: 'Find a service', exact: true });
  await searchInput.fill('Isolated');
  await expect(isolatedNode).toHaveClass(/af-topo-node-matched/);
  await expect(gatewayNode).toHaveClass(/af-topo-node-dimmed/);
  await expect(graph.locator('.af-topo-edge[data-dimmed="true"]')).toHaveCount(2);
  await page.getByRole('button', { name: 'Clear search', exact: true }).click();
  await expect(graph.locator('.af-topo-node-dimmed')).toHaveCount(0);
  await expect(graph.locator('.af-topo-edge[data-dimmed="true"]')).toHaveCount(0);

  // Verify zoom controls update and reset the canvas transform.
  const viewportGroup = graph.locator(':scope > g[transform]').first();
  await expect(viewportGroup).toHaveAttribute('transform', /scale\(1\)/);
  await page.getByRole('button', { name: 'Zoom in', exact: true }).click();
  await expect(viewportGroup).toHaveAttribute('transform', /scale\(1\.2\)/);
  await page.getByRole('button', { name: 'Zoom out', exact: true }).click();
  await expect(viewportGroup).toHaveAttribute('transform', /scale\(1\)/);
  await page.getByRole('button', { name: 'Zoom in', exact: true }).click();
  await page.getByRole('button', { name: 'Reset view', exact: true }).click();
  await expect(viewportGroup).toHaveAttribute('transform', /^translate\(0,0\) .*scale\(1\)/);
});

// 40-service dense map fixture (26 linked apps + 10 standalone + 4 core), shared by the dense specs.
function buildDenseTopology() {
  const appNames = [
    'Jellyfin', 'Plex', 'Sonarr', 'Radarr', 'Lidarr', 'Bazarr', 'Prowlarr', 'Overseerr',
    'qBittorrent', 'SABnzbd', 'Nextcloud', 'Immich', 'Vaultwarden', 'Paperless', 'Grafana',
    'Prometheus', 'Authelia', 'WireGuard', 'AdGuard Home', 'Navidrome', 'Audiobookshelf',
    'Calibre-Web', 'Syncthing', 'LibreSpeed', 'Tautulli', 'Uptime Kuma',
  ];
  const standaloneNames = [
    'Recyclarr', 'Rclone VFS', 'Gluetun', 'MinIO', 'Restic', 'FileBrowser',
    'Kavita', 'Home Assistant', 'n8n', 'Outline VPN',
  ];

  const nodes: Array<Record<string, unknown>> = [
    { id: 'Apache2 Web Server', service_id: 'apache2', group: 3, status: 'running', details: 'Port 443' },
    { id: 'AetherFlow API', service_id: 'aetherflow-api', group: 1, status: 'running', details: 'Port 8080' },
    { id: 'AetherFlow Runner', service_id: 'aetherflow-runner', group: 1, status: 'running', details: 'Privileged runner socket' },
    { id: 'SQLite WAL', group: 2, status: 'running', details: 'SQLite (WAL mode)' },
  ];
  const links: Array<{ source: string; target: string }> = [
    { source: 'Apache2 Web Server', target: 'AetherFlow API' },
    { source: 'AetherFlow API', target: 'AetherFlow Runner' },
    { source: 'AetherFlow API', target: 'SQLite WAL' },
  ];
  const serviceMap: Record<string, Record<string, unknown>> = {
    'Apache2 Web Server': { service_id: 'apache2', status: 'running', details: 'Port 443' },
    'AetherFlow API': { service_id: 'aetherflow-api', status: 'running', details: 'Port 8080' },
    'AetherFlow Runner': { service_id: 'aetherflow-runner', status: 'running', details: 'Privileged runner socket' },
  };

  appNames.forEach((name, idx) => {
    const status = idx < 4 ? 'failed' : idx < 6 ? 'stopped' : 'running';
    const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, '-');
    const details = idx % 2 === 0 ? `Port ${8100 + idx} | ${slug}.example.com` : `Port ${8100 + idx}`;
    nodes.push({ id: name, service_id: slug, group: 4, status, details });
    links.push({ source: 'Apache2 Web Server', target: name });
    serviceMap[name] = { service_id: slug, status, details };
  });
  standaloneNames.forEach((name, idx) => {
    const status = idx < 2 ? 'stopped' : 'running';
    const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, '-');
    const details = `Port ${9100 + idx}`;
    nodes.push({ id: name, service_id: slug, group: 4, status, details });
    serviceMap[name] = { service_id: slug, status, details };
  });

  return { nodes, links, serviceMap };
}

test('persists dashboard density and widget visibility across a reload', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await openSettings(page, APPEARANCE);
  await page.getByLabel('Immersive dashboard layout').check();
  await page.getByLabel('Show GPU telemetry').uncheck();
  await page.getByLabel('Show transfer history').uncheck();
  await page.goto('/?tab=overview');
  await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
  await expect(page.getByRole('heading', { name: /GPU.*accelerators/i })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: /Data usage history/i })).toHaveCount(0);
  await openSettings(page, APPEARANCE);
  await expect(page.getByLabel('Immersive dashboard layout')).toBeChecked();
  await expect(page.getByLabel('Show GPU telemetry')).not.toBeChecked();
  await expect(page.getByLabel('Show transfer history')).not.toBeChecked();
});

test('queries aggregated daily transfer and 30-day capacity history endpoints and decodes both responses', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const dailyTransferDays: string[] = [];
  const capacityQueries: string[] = [];

  await page.route(/\/api\/v1\/auth\/system\/metrics\/history(?:\?.*)?$/, async (route) => {
    const url = new URL(route.request().url());
    if (url.searchParams.get('aggregate') === 'daily_transfer') {
      const days = url.searchParams.get('days') || '';
      dailyTransferDays.push(days);
      await route.fulfill({
        json: {
          days: [
            { date: '2026-11-16', downloaded_bytes: 0, uploaded_bytes: 0 },
            { date: '2026-11-18', downloaded_bytes: 2 * 1024 * 1024 * 1024, uploaded_bytes: 512 * 1024 * 1024 },
          ],
          counter_resets: 1,
          invalid_samples: 0,
          conflicting_samples: 0,
          duplicate_samples: 0,
        },
      });
      return;
    }
    await route.fulfill({ json: [] });
  });

  await page.route(/\/api\/v1\/admin\/ai\/predictions\/history(?:\?.*)?$/, async (route) => {
    const url = new URL(route.request().url());
    capacityQueries.push(`${url.searchParams.get('days')}:${url.searchParams.get('aggregate')}`);
    await route.fulfill({
      json: [
        {
          timestamp: '2026-10-21 00:00:00',
          cpu_avg: 22.0,
          mem_used_gb: 16.0,
          mem_total_gb: 64.0,
          disk_read_bps: 4 * 1024 * 1024,
          disk_write_bps: 2 * 1024 * 1024,
          net_rx_bytes: 1_000_000,
          net_tx_bytes: 500_000,
        },
        {
          timestamp: '2026-11-19 00:00:00',
          cpu_avg: 38.0,
          mem_used_gb: 24.0,
          mem_total_gb: 64.0,
          disk_read_bps: 8 * 1024 * 1024,
          disk_write_bps: 3 * 1024 * 1024,
          net_rx_bytes: 101_000_000,
          net_tx_bytes: 50_500_000,
        },
      ],
    });
  });

  await page.goto('/');
  await expect(page.getByText('Coverage: 2 of 30 days observed', { exact: false })).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText('1 counter resets detected; only post-reset values are counted.', { exact: false })).toBeVisible();
  await expect(page.getByText('2.0 GiB', {exact:true})).toBeVisible();
  await expect(page.getByText('512.0 MiB', {exact:true})).toBeVisible();
  await expect(page.getByTestId('capacity-history-plots').locator('svg')).toHaveCount(4);
  await expect(page.getByRole('heading', { name: 'AI / capacity predictions', exact: true, level: 3 })).toBeVisible();
  await expect(page.getByText('30d history · 2 samples · 2 days observed', { exact: true })).toBeVisible();
  expect(dailyTransferDays).toContain('30');
  expect(capacityQueries).toContain('30:capacity');

  await page.getByTestId('data-usage-window-7d').click();
  await expect(page.getByText('Coverage: 2 of 7 days observed', { exact: false })).toBeVisible();
  await page.getByTestId('data-usage-window-90d').click();
  await expect(page.getByText('Coverage: 2 of 90 days observed', { exact: false })).toBeVisible();
  expect(dailyTransferDays).toEqual(expect.arrayContaining(['30', '7', '90']));
});

for (const timezoneId of ['UTC', 'Europe/Berlin', 'America/New_York']) {
  test.describe(`disk telemetry in ${timezoneId}`, () => {
    test.use({ timezoneId });
    test('joins SQLite UTC history to both live disk rates across a DST transition', async ({ page }) => {
      await page.clock.setFixedTime(new Date('2026-11-01T06:00:15Z'));
      await installAetherFlowMocks(page, { authenticated: true });
      await page.route('**/api/v1/auth/system/metrics/history?window=*', route => route.fulfill({
        json: [{ timestamp: '2026-11-01 05:59:45', disk_read_bps: 1024, disk_write_bps: 512 }],
      }));
      await page.route('**/api/v1/auth/system/metrics', route => route.fulfill({
        json: { disk_io: {read_bytes_sec: 0, write_bytes_sec: 8192}, cpu_usage: 10 },
      }));
      await page.goto('/?tab=overview&window=1m');
      await page.getByTestId('telemetry-series-disk').click();
      const chart = page.getByRole('img', { name: 'Historical and live system telemetry' });
      await expect(chart.locator('.af-wasm-area-curve')).toHaveAttribute('d', /L/);
      await expect(chart.locator('.af-wasm-secondary-curve')).toHaveAttribute('d', /L/);
      await expect(page.getByTestId('telemetry-coverage-summary')).toContainText('2 samples');
    });
  });
}

test('filters storage partitions with pool summary, triages service exceptions, and navigates via configure and account menu', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics$/, route => route.fulfill({
    json: {
      cpu_usage: 24.5,
      memory: { used: 16, total: 64 },
      network: { down: '4.2MB/s', up: '1.1MB/s' },
      disk_io: { read_bytes_sec: 524288, write_bytes_sec: 262144 },
      disk_partitions: [
        { mount_point: '/', device: '/dev/nvme0n1p2', fs_type: 'ext4', used_gb: 100, total_gb: 400 },
        { mount_point: '/mnt/media', device: '/dev/md0', fs_type: 'xfs', used_gb: 200, total_gb: 1000 },
        { mount_point: '/archive', device: 'archive', fs_type: 'fuse.rclone', used_bytes: 250_000_000_000_000, total_bytes: 1_000_000_000_000_000 },
      ],
    },
  }));
  await page.route(/\/api(\/v1)?(\/auth)?\/services/, route => route.fulfill({
    json: {
      'aetherflow-api': { status: 'running', version: '3.1.0', uptime: '4d', managed_by: 'pm2', process: 'aetherflow-api' },
      sonarr: { status: 'failed', version: '4.0.0', uptime: '0s', managed_by: 'systemd', process: 'sonarr' },
    },
  }));

  await page.goto('/?tab=overview');
  const pool = page.getByTestId('storage-pool-summary');
  const rows = page.getByTestId('storage-partition-row');
  await expect(pool).toContainText('250.3 TB / 1.0 PB · 751.2 TB free');
  await expect(rows).toHaveCount(3);
  await expect(rows.filter({ hasText: '/archive' })).toContainText('250.0 TB / 1.0 PB · 750.0 TB free');

  const driveFilter = page.getByRole('combobox', { name: 'Drive', exact: true });
  await expect(driveFilter).toHaveAttribute('data-testid', 'storage-partition-filter');
  await driveFilter.selectOption('/mnt/media');
  await expect(rows).toHaveCount(1);
  await expect(pool).toContainText('214.7 GB / 1.1 TB · 859.0 GB free');
  await expect(rows).toContainText('214.7 GB / 1.1 TB · 859.0 GB free');

  const banner = page.getByTestId('overview-service-exception-banner');
  await expect(banner).toBeVisible();
  await expect(banner).toContainText('1 services require attention');
  await expect(banner).toContainText('sonarr');
  await page.getByTestId('overview-triage-services-button').click();
  await expect(page.getByRole('heading', { name: 'Services', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: /Attention/i })).toHaveAttribute('aria-pressed', 'true');

  await page.goto('/?tab=overview');
  await page.getByTestId('overview-configure-button').click();
  await expect(page.getByRole('heading', { name: 'Settings', exact: true, level: 2 })).toBeVisible();
  await expect(page.getByRole('tab', { name: APPEARANCE, exact: true })).toHaveAttribute('aria-selected', 'true');

  await page.getByTestId('header-account-menu-trigger').click();
  const menu = page.getByTestId('header-account-menu');
  await expect(menu).toBeVisible();
  await page.getByTestId('header-account-profile').click();
  await expect(page.getByRole('tab', { name: 'Security & 2FA', exact: true })).toHaveAttribute('aria-selected', 'true');
});

test.describe('Overview UI v2 contract', () => {

  test('renders offline/missing telemetry status callout and toggles segmented controls and disclosures via keyboard', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) =>
      route.fulfill({ status: 503, json: { error: 'Metrics collector offline' } }),
    );
    await page.goto('/?tab=overview');
    const offlineCallout = page.locator('[role="status"]').filter({
      hasText: /Waiting for a measured system snapshot/i,
    }).first();
    await expect(offlineCallout).toBeVisible();
    await expect(page.locator('summary, button').filter({ hasText: /Per-core utilization/i })).toHaveCount(0);

    // Now load with healthy metrics to verify segmented aria-pressed & keyboard-operable disclosures.
    await page.unroute(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/);
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) => route.fulfill({
      json: {
        cpu_usage: 34.2,
        cpu_freq_mhz: 3185,
        load_average: [1.84, 1.62, 1.48],
        cpu_cores: [28.0, 41.5, 33.2, 19.8],
        memory: { used: 48.6, total: 128.0, available: 79.4, swap_used: 0.42, swap_total: 16.0 },
        network: {
          down: '84.6MB/s',
          up: '31.2MB/s',
          interfaces: [{ name: 'eno1', rx_bytes: 1_000_000_000, tx_bytes: 500_000_000 }],
        },
        disk_io: { read_bytes_sec: 142_800_000, write_bytes_sec: 58_400_000 },
      },
    }));
    await page.goto('/?tab=overview');

    // Segmented controls maintain aria-pressed state across window, series, and data usage groups.
    const win1h = page.getByTestId('history-window-1h');
    const win5m = page.getByTestId('history-window-5m');
    await expect(win5m).toHaveAttribute('aria-pressed', 'true');
    await win1h.click();
    await expect(win1h).toHaveAttribute('aria-pressed', 'true');
    await expect(win5m).toHaveAttribute('aria-pressed', 'false');

    const seriesMem = page.getByTestId('telemetry-series-memory');
    const seriesCpu = page.getByTestId('telemetry-series-cpu');
    await expect(seriesCpu).toHaveAttribute('aria-pressed', 'true');
    await seriesMem.click();
    await expect(seriesMem).toHaveAttribute('aria-pressed', 'true');
    await expect(seriesCpu).toHaveAttribute('aria-pressed', 'false');

    const usage7d = page.getByTestId('data-usage-window-7d');
    const usage30d = page.getByTestId('data-usage-window-30d');
    await expect(usage30d).toHaveAttribute('aria-pressed', 'true');
    await usage7d.click();
    await expect(usage7d).toHaveAttribute('aria-pressed', 'true');
    await expect(usage30d).toHaveAttribute('aria-pressed', 'false');

    const mapTab = page.locator('#topology-tab-graph').or(page.getByRole('tab', { name: 'Map', exact: true })).first();
    const listTab = page.locator('#topology-tab-list').or(page.getByRole('tab', { name: 'List', exact: true })).first();
    await expect(mapTab).toHaveAttribute('aria-selected', 'true');
    await listTab.click();
    await expect(listTab).toHaveAttribute('aria-selected', 'true');
    await expect(mapTab).toHaveAttribute('aria-selected', 'false');
    await mapTab.click();
    await expect(mapTab).toHaveAttribute('aria-selected', 'true');

    // Disclosures are keyboard-operable (Enter/Space toggles open state).
    const hwSummary = page.locator('details summary').filter({ hasText: /Hardware profile/i }).first();
    await expect(hwSummary).toBeVisible();
    await hwSummary.focus();
    await expect(hwSummary).toBeFocused();
    const hwBefore = await hwSummary.evaluate((el) => Boolean(el.closest('details')?.open));
    await page.keyboard.press('Enter');
    await expect.poll(() => hwSummary.evaluate((el) => Boolean(el.closest('details')?.open))).toBe(!hwBefore);
    await page.keyboard.press('Space');
    await expect.poll(() => hwSummary.evaluate((el) => Boolean(el.closest('details')?.open))).toBe(hwBefore);

    for (const label of [/Per-core utilization/i, /Interface breakdown/i]) {
      const trigger = page.locator('summary, button').filter({ hasText: label }).first();
      await expect(trigger).toBeVisible();
      await trigger.focus();
      await expect(trigger).toBeFocused();
      const isDetailsSummary = await trigger.evaluate((el) => el.tagName.toLowerCase() === 'summary');
      if (isDetailsSummary) {
        const before = await trigger.evaluate((el) => Boolean(el.closest('details')?.open));
        await page.keyboard.press('Enter');
        await expect.poll(() => trigger.evaluate((el) => Boolean(el.closest('details')?.open))).toBe(!before);
      } else {
        const before = await trigger.getAttribute('aria-expanded');
        await page.keyboard.press('Enter');
        await expect(trigger).toHaveAttribute('aria-expanded', before === 'true' ? 'false' : 'true');
      }
    }
  });

});

// INT-r4 regression specs (Opus-code #3, B3-r4 and B4-r4 suggestions). Every test runs in both
// Chromium and Firefox; only the CDP touch swipe is Chromium-only.
test.describe('Overview r4 service map fit and layout', () => {
  type Page = import('@playwright/test').Page;

  const openStandardMap = async (page: Page, viewport: { width: number; height: number }, preserveStorage = false) => {
    await page.setViewportSize(viewport);
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage });
    await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_SERVICES }));
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_TOPOLOGY }));
    await page.goto('/?tab=overview');
    await expect(page.locator('.af-overview[data-ui="v2"] .af-topology-root')).toBeVisible({ timeout: 15_000 });
  };

  // Default view is read once, after the topology data arrives.
  const expectDefaultMode = async (page: Page, mode: 'list' | 'graph') => {
    const other = mode === 'list' ? '#topology-tab-graph' : '#topology-tab-list';
    if (mode === 'list') {
      await expect(page.locator('.af-overview .af-topo-list-row').first()).toBeVisible({ timeout: 15_000 });
    } else {
      await expect(page.locator('.af-overview .af-topology-map .af-topo-node').first()).toBeVisible({ timeout: 15_000 });
    }
    await expect(page.locator(`#topology-tab-${mode}`)).toHaveAttribute('aria-selected', 'true');
    await expect(page.locator(other)).toHaveAttribute('aria-selected', 'false');
  };

  const showMap = async (page: Page) => {
    const mapTab = page.locator('#topology-tab-graph');
    await mapTab.click();
    await expect(mapTab).toHaveAttribute('aria-selected', 'true');
    await expect(page.locator('.af-overview .af-topology-map .af-topo-node').first()).toBeVisible({ timeout: 15_000 });
  };

  // Rendered font sizes via getScreenCTM (as in the SVG chart-label test above), wrap overflow, page overflow.
  const measureMap = (page: Page) => page.evaluate(() => {
    const wrap = document.querySelector('.af-overview .af-topology-canvas-wrap') as HTMLElement;
    const svg = document.querySelector('.af-overview .af-topology-map') as SVGSVGElement;
    const sizes = (selector: string) => Array.from(svg.querySelectorAll(selector))
      .filter((el) => el.getBoundingClientRect().width > 0)
      .map((el) => {
        const ctm = (el as SVGGraphicsElement).getScreenCTM();
        return parseFloat(getComputedStyle(el).fontSize) * (ctm ? Math.hypot(ctm.a, ctm.b) : 0);
      });
    const titles = sizes('.af-topo-node-title');
    const subtitles = sizes('.af-topo-node-subtitle');
    const main = document.querySelector('main[data-dashboard-main]') || document.querySelector('main');
    return {
      titleCount: titles.length,
      subtitleCount: subtitles.length,
      titleMin: Math.min(...titles),
      subtitleMin: Math.min(...subtitles),
      scrollW: wrap.scrollWidth,
      clientW: wrap.clientWidth,
      scrollLeft: wrap.scrollLeft,
      pageOverflow: Math.max(
        0,
        document.documentElement.scrollWidth - window.innerWidth,
        main ? main.scrollWidth - main.clientWidth : 0,
      ),
      transform: svg.querySelector(':scope > g[transform]')?.getAttribute('transform') || '',
    };
  });

  const expectLegible = (m: Awaited<ReturnType<typeof measureMap>>, label: string) => {
    expect(m.titleCount, `${label} titles`).toBeGreaterThan(0);
    expect(m.subtitleCount, `${label} subtitles`).toBeGreaterThan(0);
    expect(m.titleMin, `${label} title px`).toBeGreaterThanOrEqual(11.99);
    expect(m.subtitleMin, `${label} subtitle px`).toBeGreaterThanOrEqual(10.99);
    expect(m.pageOverflow, `${label} page overflow`).toBeLessThanOrEqual(1);
  };

  test.describe('phone 390 Map gestures', () => {
    test.use({ hasTouch: true });

  });

  // INT r5 regression specs (WO-r5 "INT r5", plus the B1/B3/B4 r5 suggestions). Every test runs in
  // Chromium and Firefox except the classic-scrollbar launch and the CDP touch drag (Chromium only).
  test.describe('r5 map spacing, List, gestures and empty states', () => {
    // Services -> Dependencies gutter from card rects, the floor in use (--af-topo-min-w is the
    // current spacing tier's floor: roomy 1083.0, compact 933.3 = 1010 x 0.924) and bus rendering.
    const measureSpacing = (page: Page) => page.evaluate(() => {
      const svg = document.querySelector('.af-overview .af-topology-map') as SVGSVGElement;
      const rects = (tier: string) => Array.from(svg.querySelectorAll(`.af-topo-node[data-tier="${tier}"] .af-topo-card-rect`))
        .map((r) => r.getBoundingClientRect());
      const svc = rects('service');
      const dep = rects('dependency');
      return {
        services: svc.length,
        dependencies: dep.length,
        gutter: Math.min(...dep.map((r) => r.left)) - Math.max(...svc.map((r) => r.right)),
        minW: parseFloat(getComputedStyle(svg).getPropertyValue('--af-topo-min-w')),
        busShapes: Array.from(svg.querySelectorAll('.af-topo-edge-bus')).map((p) => getComputedStyle(p).shapeRendering),
      };
    });

    // The review captures pin the sidebar (capture_screenshots.mjs installMocks sidebarPinned), which sets
    // the canvas widths the tiers are chosen from: 1580 / 1103.9 / 951.9 at 1920 / 1440 / 1280.
    const pinSidebar = (page: Page) => page.addInitScript(() => {
      localStorage.setItem('aetherflow-sidebar-pinned', 'true');
    });
    const openPinnedStandardMap = async (page: Page, viewport: { width: number; height: number }) => {
      await page.setViewportSize(viewport);
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_SERVICES }));
      await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_TOPOLOGY }));
      await page.goto('/?tab=overview');
      await expect(page.locator('.af-overview[data-ui="v2"] .af-topology-root')).toBeVisible({ timeout: 15_000 });
    };

    // Per List column (row left x): rows, and the spread of the status track's x.
    const measureList = (page: Page) => page.evaluate(() => {
      const rows = Array.from(document.querySelectorAll('.af-overview .af-topo-list-row'));
      const byCol = new Map<number, number[]>();
      for (const row of rows) {
        const col = Math.round(row.getBoundingClientRect().left);
        const status = row.querySelector('.af-topo-list-meta > *');
        if (!status) continue;
        byCol.set(col, [...(byCol.get(col) || []), status.getBoundingClientRect().left]);
      }
      return {
        rows: rows.length,
        columns: new Set(rows.map((r) => Math.round(r.getBoundingClientRect().left))).size,
        statusSpread: Array.from(byCol.values()).map((xs) => Math.max(...xs) - Math.min(...xs)),
        trailingCounts: Array.from(document.querySelectorAll('.af-overview .af-topo-list-row .af-topo-list-meta'))
          .filter((meta) => meta.children.length !== 1 || !meta.children[0].classList.contains('af-topo-list-status') || /\d/.test(meta.textContent || ''))
          .length,
      };
    });

    test.describe('phone 390 touch zoom', () => {
      test.use({ hasTouch: true });

    });

  });
});
