import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, chooseDeviceLanguage, openSettings } from './support/settings';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { STANDARD_SERVICES, STANDARD_TOPOLOGY, capacityHistory30d } from './support/overviewFixtures';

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

for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test(`keeps quantitative SVG chart labels readable at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.goto('/');
    const labels = page.locator('.af-chart svg text');
    await expect(labels.first()).toBeVisible();
    const readSizes = () => labels.evaluateAll((elements) => elements.filter(element => {
      const box = element.getBoundingClientRect();
      return box.width > 0 && box.height > 0;
    }).map((element) => {
      const transform = (element as SVGTextElement).getScreenCTM();
      const scale = transform ? Math.hypot(transform.a, transform.b) : 0;
      return { text: element.textContent, cssPixels: parseFloat(getComputedStyle(element).fontSize) * scale };
    }));
    await expect.poll(async () => {
      const sizes = await readSizes();
      return sizes.length > 0 && sizes.every(size => Number.isFinite(size.cssPixels) && size.cssPixels >= 11.99);
    }).toBe(true);
    const sizes = await readSizes();
    expect(sizes.length).toBeGreaterThan(0);
    for (const size of sizes) expect(size.cssPixels, size.text || 'chart label').toBeGreaterThanOrEqual(11.99);
  });
}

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

test('wraps a 40-service topology into a legible landscape grid with status filters and hover pills', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 960 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

  const { nodes, links, serviceMap } = buildDenseTopology();

  await page.route(/\/api(\/v1)?(\/auth)?\/services$/, route => route.fulfill({ json: serviceMap }));
  await page.route('**/api/v1/auth/system/topology', route => route.fulfill({ json: { nodes, links } }));

  await page.goto('/?tab=overview');
  // B3-r4: a map that cannot fit its canvas at the 12px legibility floor opens in List by
  // default; Map stays one click away.
  const listTab = page.locator('#topology-tab-list');
  const mapTab = page.locator('#topology-tab-graph');
  await expect(page.locator('.af-overview .af-topo-list-row')).toHaveCount(40, { timeout: 15_000 });
  await expect(listTab).toHaveAttribute('aria-selected', 'true');
  await mapTab.click();
  await expect(mapTab).toHaveAttribute('aria-selected', 'true');
  const graph = page.getByRole('group', { name: 'Service topology graph' });
  await expect(graph.locator('.af-topo-node')).toHaveCount(40, { timeout: 15_000 });
  await expect(graph).toHaveClass(/af-topology-map-dense/);

  // ViewBox must be comfortably landscape, not a skinny vertical column.
  const viewBox = (await graph.getAttribute('viewBox')) || '';
  const [, , vbW, vbH] = viewBox.split(/\s+/).map(Number);
  expect(vbW / vbH).toBeGreaterThan(1.8);
  expect(vbW / vbH).toBeLessThan(3.1);

  // Rendered service cards must stay legible on screen (not shrunk to 26x8px specks).
  const jellyfinCard = graph.getByRole('button', { name: 'Jellyfin', exact: true });
  const cardBox = await jellyfinCard.boundingBox();
  expect(cardBox).not.toBeNull();
  expect(cardBox!.width).toBeGreaterThan(120);
  expect(cardBox!.height).toBeGreaterThan(36);

  // Only unobstructed Dependency links show static pills at rest (no 26-pill pile-up).
  await expect(graph.locator('.af-topo-edge-pill')).toHaveCount(2);

  // Hovering a bus-routed card reveals its edge pill cleanly on demand.
  await jellyfinCard.hover();
  await expect(graph.locator('.af-topo-edge-pill')).toHaveCount(3);

  // Dense toolbar status quick-filters highlight only matching cards.
  const filterGroup = page.getByRole('group', { name: 'Filter services' });
  await filterGroup.getByRole('button', { name: /Exceptions/i }).click();
  await expect(graph.locator('.af-topo-node-matched')).toHaveCount(4);
  await expect(graph.locator('.af-topo-node-dimmed')).toHaveCount(36);
  await page.getByRole('button', { name: 'Show all', exact: true }).click();
  await expect(graph.locator('.af-topo-node-dimmed')).toHaveCount(0);
});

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
  for (const theme of ['dark', 'light'] as const) {
    test(`keeps Overview v2 flat with valid radii, no shadows/gradients/backdrop, and zero 390px overflow in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
      await page.addInitScript((mode) => {
        window.localStorage.setItem('aetherflow-theme', mode);
      }, theme);
      await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({
        json: {
          'aetherflow-api': { status: 'running', version: '4.0.1', uptime: '4d', managed_by: 'systemd', process: 'aetherflow-api' },
          sonarr: { status: 'failed', version: '4.0.12', uptime: '0s', managed_by: 'systemd', process: 'sonarr' },
          prowlarr: { status: 'failed', version: '1.31.2', uptime: '0s', managed_by: 'systemd', process: 'prowlarr' },
        },
      }));

      await page.goto('/?tab=overview');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      const v2Root = page.locator('.af-overview[data-ui="v2"]');
      await expect(v2Root).toBeVisible();
      await expect(page.locator('.af-chart svg').first()).toBeVisible();

      // Exception callout must render with role="alert" and a visible left accent rule (no right/top/bottom box frame).
      const exceptionBanner = page.getByTestId('overview-service-exception-banner');
      await expect(exceptionBanner).toBeVisible();
      await expect(exceptionBanner).toHaveAttribute('role', 'alert');
      const calloutBorder = await exceptionBanner.evaluate((el) => {
        const s = getComputedStyle(el);
        return {
          leftWidth: parseFloat(s.borderLeftWidth),
          leftStyle: s.borderLeftStyle,
          topWidth: parseFloat(s.borderTopWidth),
          rightWidth: parseFloat(s.borderRightWidth),
          bottomWidth: parseFloat(s.borderBottomWidth),
        };
      });
      expect(calloutBorder.leftWidth).toBeGreaterThanOrEqual(2);
      expect(calloutBorder.leftStyle).not.toBe('none');
      expect(calloutBorder.topWidth).toBe(0);
      expect(calloutBorder.rightWidth).toBe(0);
      expect(calloutBorder.bottomWidth).toBe(0);

      // Audit every visible element inside [data-ui="v2"] for Softened A flatness & radius scale.
      const surfaceAudit = await page.evaluate(() => {
        const root = document.querySelector('.af-overview[data-ui="v2"]');
        if (!root) return { missingRoot: true, violations: [] as string[] };
        const alpha = (color: string) => {
          if (!color || color === 'transparent') return 0;
          const m = color.match(/rgba?\(([^)]+)\)/);
          if (!m) return 1;
          const parts = m[1].split(/[ ,/]+/).filter(Boolean);
          return parts.length >= 4 ? parseFloat(parts[3]) : 1;
        };
        const sides = ['Top', 'Right', 'Bottom', 'Left'] as const;
        const corners = ['borderTopLeftRadius', 'borderTopRightRadius', 'borderBottomRightRadius', 'borderBottomLeftRadius'] as const;
        const scale = [0, 4, 6, 8, 12];
        const violations: string[] = [];

        for (const el of root.querySelectorAll('*')) {
          if (el instanceof SVGElement || el.closest('svg')) continue;
          if (el.matches('progress, input[type="range"], input[type="checkbox"], input[type="radio"]')) continue;
          if (!el.checkVisibility({ checkOpacity: true, visibilityProperty: true })) continue;
          const rect = el.getBoundingClientRect();
          if (rect.width <= 0 || rect.height <= 0) continue;

          const s = getComputedStyle(el);
          const isOverlay = el.matches('[popover], dialog, .af-menu, .af-popover, .af-v2-popover, .af-topo-help-popover, .af-chart-tooltip');
          const id = `${el.tagName.toLowerCase()}.${(el.getAttribute('class') || '').trim().slice(0, 60)}`;

          if (!isOverlay && s.boxShadow && s.boxShadow !== 'none') {
            violations.push(`box-shadow on ${id}: ${s.boxShadow}`);
          }
          if (s.textShadow && s.textShadow !== 'none') {
            violations.push(`text-shadow on ${id}: ${s.textShadow}`);
          }
          if (s.filter && /drop-shadow\(/i.test(s.filter)) {
            violations.push(`drop-shadow on ${id}: ${s.filter}`);
          }
          const backdrop = s.backdropFilter || (s as unknown as { webkitBackdropFilter?: string }).webkitBackdropFilter || '';
          if (backdrop && backdrop !== 'none') {
            violations.push(`backdrop-filter on ${id}: ${backdrop}`);
          }
          if (s.backgroundImage && /gradient\(/i.test(s.backgroundImage)) {
            violations.push(`gradient on ${id}: ${s.backgroundImage}`);
          }

          const filled = alpha(s.backgroundColor) > 0;
          const bordered = sides.some((side) => {
            const w = parseFloat(s[`border${side}Width`]);
            return w > 0 && s[`border${side}Style`] !== 'none' && alpha(s[`border${side}Color`]) > 0;
          });
          if (filled || bordered) {
            for (const prop of corners) {
              const parts = s[prop].trim().split(/\s+/).filter(Boolean);
              const toPx = (tok: string, dim: number) =>
                tok.endsWith('%') ? (parseFloat(tok) / 100) * dim : parseFloat(tok) || 0;
              const rx = toPx(parts[0] || '0', rect.width);
              const ry = toPx(parts[1] || parts[0] || '0', rect.height);
              const inScale = Math.abs(rx - ry) <= 0.5 && scale.some((px) => Math.abs(rx - px) <= 0.5);
              const isCircle = Math.abs(rect.width - rect.height) <= 0.5
                && Math.abs(rx - rect.width / 2) <= 0.5
                && Math.abs(ry - rect.height / 2) <= 0.5;
              if (!inScale && !isCircle) {
                violations.push(`radius ${prop}=${s[prop]} on ${id} (${Math.round(rect.width)}x${Math.round(rect.height)})`);
                break;
              }
            }
          }
        }
        return { missingRoot: false, violations };
      });
      expect(surfaceAudit.missingRoot).toBe(false);
      expect(surfaceAudit.violations, `${theme} Overview v2 flat/radius audit`).toEqual([]);

      // Verify zero horizontal overflow at 390px phone viewport in Touch Mode.
      await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(() => {
        window.localStorage.setItem('aetherflow-touch-mode', 'on');
        document.documentElement.setAttribute('data-touch-mode', 'true');
      });
      const overflow = await page.evaluate(() => {
        const main = document.querySelector('main[data-dashboard-main]');
        return {
          doc: document.documentElement.scrollWidth - window.innerWidth,
          main: main ? main.scrollWidth - main.clientWidth : 0,
        };
      });
      expect(overflow.doc, `${theme} 390px doc overflow`).toBeLessThanOrEqual(1);
      expect(overflow.main, `${theme} 390px main overflow`).toBeLessThanOrEqual(1);
    });
  }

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

  test('renders Service health List mode in reading-order columns at 1440px', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const nodes = [
      { id: 'Apache2 Web Server', service_id: 'apache2', group: 3, status: 'running', details: 'Port 443' },
      { id: 'AetherFlow API', service_id: 'aetherflow-api', group: 1, status: 'running', details: 'Port 8080' },
      { id: 'AetherFlow Runner', service_id: 'aetherflow-runner', group: 1, status: 'running', details: 'Privileged runner socket' },
      { id: 'Sonarr', service_id: 'sonarr', group: 4, status: 'running', details: 'Port 8989' },
      { id: 'Radarr', service_id: 'radarr', group: 4, status: 'running', details: 'Port 7878' },
      { id: 'Prowlarr', service_id: 'prowlarr', group: 4, status: 'stopped', details: 'Port 9696' },
    ];
    const serviceMap = Object.fromEntries(
      nodes.map((n) => [n.id, { service_id: n.service_id, status: n.status, details: n.details }]),
    );
    await page.route(/\/api(\/v1)?(\/auth)?\/services$/, (route) => route.fulfill({ json: serviceMap }));
    // INT-r4 (OpusXH-code #3): a 30-day capacity history so the trend endpoints always render.
    await page.route(/\/api\/v1\/admin\/ai\/predictions\/history(?:\?.*)?$/, (route) => route.fulfill({
      json: capacityHistory30d(),
    }));
    await page.route('**/api/v1/auth/system/topology', (route) => route.fulfill({
      json: {
        nodes,
        links: [
          { source: 'Apache2 Web Server', target: 'AetherFlow API' },
          { source: 'Apache2 Web Server', target: 'Sonarr' },
          { source: 'Apache2 Web Server', target: 'Radarr' },
          { source: 'Apache2 Web Server', target: 'Prowlarr' },
          { source: 'AetherFlow API', target: 'AetherFlow Runner' },
        ],
      },
    }));

    await page.goto('/?tab=overview');
    await expect(page.locator('.af-overview[data-ui="v2"]')).toBeVisible();
    // Verify r3 DOM/class contracts: Memory meter inside .af-ov-kpi-top, Core left bar hidden in v2 Map mode,
    // and trend endpoint dates using .af-chart-endpoints in AF Inter.
    await expect(page.locator('.af-overview[data-ui="v2"] .af-ov-kpi-top .af-ov-kpi-meter')).toHaveCount(1);
    const coreBars = page.locator('.af-overview[data-ui="v2"] .af-topo-core-bar');
    // INT-r4 (OpusXH-code #3): the 6-service map opens in Map at 1440, so Core bars must exist
    // before their hidden display is checked.
    await expect.poll(() => coreBars.count(), { timeout: 15_000 }).toBeGreaterThan(0);
    const barDisplays = await coreBars.evaluateAll((els) => els.map((el) => getComputedStyle(el).display));
    expect(barDisplays.every((d) => d === 'none')).toBe(true);
    const endpoints = page.locator('.af-overview[data-ui="v2"] .af-ov-trend-spark .af-chart-endpoints');
    await expect(endpoints).toHaveCount(4, { timeout: 15_000 });
    await expect(endpoints.first()).toBeVisible();
    const epStyle = await endpoints.first().evaluate((el) => {
      const s = getComputedStyle(el);
      return { fontFamily: s.fontFamily, fontSize: parseFloat(s.fontSize) };
    });
    expect(epStyle.fontFamily).toContain('AF Inter');
    expect(epStyle.fontSize).toBeCloseTo(11, 0);
    // B4-r4: the capacity trend endpoints use short month names in English ("Nov 5 … Dec 4").
    const endpointTexts = await endpoints.first().locator('span').allTextContents();
    expect(endpointTexts).toHaveLength(2);
    for (const text of endpointTexts) expect(text.trim()).toMatch(/^[A-Z][a-z]{2} \d{1,2}$/);

    const listTab = page.locator('#topology-tab-list').or(page.getByRole('tab', { name: 'List', exact: true })).first();
    await expect(listTab).toBeVisible();
    await listTab.click();
    await expect(listTab).toHaveAttribute('aria-selected', 'true');

    const rows = page.locator('.af-overview[data-ui="v2"] .af-topo-list-row');
    await expect(rows).toHaveCount(6);
    await expect(page.locator('.af-overview[data-ui="v2"] .af-topo-list-tier')).toHaveCount(0);

    // B3-3 r5: at wide containers each tier group lays its rows out in columns (minmax 340px),
    // still in reading order: each row sits right of the previous on the same line, or starts a
    // new line below it at the group's first column.
    const rects = await rows.evaluateAll((elements) => {
      const grids = Array.from(document.querySelectorAll('.af-overview[data-ui="v2"] .af-topo-list-grid'));
      return elements.map((el) => {
        const r = el.getBoundingClientRect();
        return { grid: grids.indexOf(el.closest('.af-topo-list-grid') as Element), left: r.left, top: r.top, width: r.width };
      });
    });
    expect(rects.length).toBe(6);
    const firstLeft = Math.min(...rects.map((r) => r.left));
    for (const r of rects) expect(r.width).toBeGreaterThanOrEqual(339);
    for (let i = 1; i < rects.length; i += 1) {
      const [prev, cur] = [rects[i - 1], rects[i]];
      if (cur.grid === prev.grid && Math.abs(cur.top - prev.top) <= 1) {
        expect(cur.left).toBeGreaterThan(prev.left + prev.width);
      } else {
        expect(cur.top).toBeGreaterThan(prev.top);
        expect(Math.abs(cur.left - firstLeft)).toBeLessThanOrEqual(1);
      }
    }
    const serviceLefts = new Set(rects.filter((r) => r.grid === 1).map((r) => Math.round(r.left)));
    expect(serviceLefts.size).toBeGreaterThan(1);
    expect(serviceLefts.size).toBeLessThanOrEqual(3);

    // List view hides duplicate icon-corner status dots in v2 and marks de-duplicated Core rows.
    const statusDots = page.locator('.af-overview[data-ui="v2"] .af-topo-list-status-dot');
    await expect(statusDots).toHaveCount(6);
    const dotDisplays = await statusDots.evaluateAll((els) => els.map((el) => getComputedStyle(el).display));
    expect(dotDisplays.every((d) => d === 'none')).toBe(true);
    const coreRows = page.locator('.af-overview[data-ui="v2"] .af-topo-list-row--core');
    await expect(coreRows).toHaveCount(3);
    const coreNames = await coreRows.evaluateAll((els) =>
      els.map((el) => (el.querySelector('p')?.textContent || '').trim()).sort(),
    );
    expect(coreNames).toEqual([
      'AetherFlow API',
      'AetherFlow Runner',
      'Apache2 Web Server',
    ]);
    const nonCoreNames = await page
      .locator('.af-overview[data-ui="v2"] .af-topo-list-row:not(.af-topo-list-row--core)')
      .evaluateAll((els) => els.map((el) => (el.querySelector('p')?.textContent || '').trim()).sort());
    expect(nonCoreNames).toEqual(['Prowlarr', 'Radarr', 'Sonarr']);
  });

  test('verifies history-error callout, Top processes density, and phone capacity actions', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics\/history(?:\?.*)?$/, (route) => {
      const url = new URL(route.request().url());
      if (url.searchParams.get('aggregate') === 'daily_transfer') {
        return route.fulfill({ json: { days: [] } });
      }
      return route.fulfill({ status: 503, json: { error: 'History unavailable' } });
    });
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) => route.fulfill({
      json: {
        cpu_usage: 34.2,
        memory: { used: 48.6, total: 128.0 },
        network: { down: '84.6MB/s', up: '31.2MB/s' },
        disk_io: { read_bytes_sec: 142_800_000, write_bytes_sec: 58_400_000 },
        processes: Array.from({ length: 8 }, (_, idx) => ({
          pid: 10420 + idx * 137,
          name: `worker-service-node-${idx + 1}`,
          cpu: Number((18.4 - idx * 1.5).toFixed(1)),
          mem: Number((6.2 - idx * 0.4).toFixed(1)),
        })),
      },
    }));

    await page.goto('/?tab=overview');
    const historyCallout = page.locator('.af-overview[data-ui="v2"] .af-ov-chart-callout[role="status"][data-tone="warn"]');
    await expect(historyCallout).toBeVisible();
    await expect(historyCallout).toContainText('History unavailable. Showing measured live telemetry.');
    await expect(historyCallout.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    const historyBorder = await historyCallout.evaluate((el) => {
      const s = getComputedStyle(el);
      return {
        leftWidth: parseFloat(s.borderLeftWidth),
        topWidth: parseFloat(s.borderTopWidth),
        rightWidth: parseFloat(s.borderRightWidth),
        bottomWidth: parseFloat(s.borderBottomWidth),
      };
    });
    expect(historyBorder.leftWidth).toBeGreaterThanOrEqual(2);
    expect(historyBorder.topWidth).toBe(0);
    expect(historyBorder.rightWidth).toBe(0);
    expect(historyBorder.bottomWidth).toBe(0);

    // Desktop Top processes: compact ~35px rows and non-truncating numeric headers.
    const processGrid = page.locator('.af-overview[data-ui="v2"] .af-ov-processes .af-grid');
    const processRows = processGrid.locator('tbody tr:not([aria-hidden="true"])');
    await expect(processRows).toHaveCount(8);
    const desktopMetrics = await processGrid.evaluate((grid) => {
      const headers = Array.from(grid.querySelectorAll('thead th')).map((th) => {
        const label = th.querySelector('button > span:first-child') || th;
        return {
          text: (th.textContent || '').trim(),
          scrollW: label.scrollWidth,
          clientW: label.clientWidth,
        };
      });
      const rows = Array.from(grid.querySelectorAll('tbody tr:not([aria-hidden="true"])')).map((tr) =>
        tr.getBoundingClientRect().height,
      );
      return { headers, rows };
    });
    expect(desktopMetrics.rows.every((h) => h <= 40)).toBe(true);
    for (const idx of [0, 2, 3]) {
      expect(desktopMetrics.headers[idx].scrollW, desktopMetrics.headers[idx].text).toBeLessThanOrEqual(
        desktopMetrics.headers[idx].clientW + 1,
      );
    }

    // Phone (390px, Touch Mode): all 8 rows visible with no nested scroller, >= 44px touch rows,
    // and Capacity action buttons side by side on a single row.
    await page.setViewportSize({ width: 390, height: 844 });
    await page.evaluate(() => {
      document.documentElement.setAttribute('data-touch-mode', 'true');
    });
    const readPhoneGrid = () => processGrid.evaluate((grid) => {
      const s = getComputedStyle(grid);
      const rows = Array.from(grid.querySelectorAll('tbody tr:not([aria-hidden="true"])')).map((tr) =>
        tr.getBoundingClientRect().height,
      );
      return { maxHeight: s.maxHeight, rows };
    });
    // INT-r4 (OpusXH-code #6): poll, so the read never lands before the touch-mode reflow (Firefox flake).
    await expect.poll(async () => {
      const grid = await readPhoneGrid();
      return grid.maxHeight === 'none' && grid.rows.length === 8 && grid.rows.every((h) => h >= 44);
    }, { timeout: 10_000 }).toBe(true);
    const phoneGrid = await readPhoneGrid();
    expect(phoneGrid.maxHeight).toBe('none');
    expect(phoneGrid.rows).toHaveLength(8);
    expect(phoneGrid.rows.every((h) => h >= 44)).toBe(true);

    const capBtn = page.getByRole('button', { name: 'Analyze capacity', exact: true });
    const bwBtn = page.getByRole('button', { name: 'Analyze bandwidth', exact: true });
    await expect(capBtn).toBeVisible();
    await expect(bwBtn).toBeVisible();
    const [capBox, bwBox] = await Promise.all([capBtn.boundingBox(), bwBtn.boundingBox()]);
    expect(capBox).not.toBeNull();
    expect(bwBox).not.toBeNull();
    expect(Math.abs(capBox!.y - bwBox!.y)).toBeLessThanOrEqual(2);
  });

  // INT r5: B4's spec-868.diff (B4-1 r5) plus the r5 "CPU %" header pins. Covers the WO-r5 INT item
  // "390 processes scrollWidth <= clientWidth in six locales".
  test('fits all four Top processes columns on phones in every locale (B4-1 r5)', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) => route.fulfill({
      json: {
        cpu_usage: 34.2,
        memory: { used: 48.6, total: 128.0 },
        network: { down: '84.6MB/s', up: '31.2MB/s' },
        disk_io: { read_bytes_sec: 142_800_000, write_bytes_sec: 58_400_000 },
        processes: Array.from({ length: 8 }, (_, idx) => ({
          pid: 10420 + idx * 137,
          name: `aetherflow-transcode-worker-service-node-${idx + 1}`,
          cpu: Number((18.4 - idx * 1.5).toFixed(1)),
          mem: Number((6.2 - idx * 0.4).toFixed(1)),
        })),
      },
    }));

    await page.goto('/?tab=overview');
    const processGrid = page.locator('.af-overview[data-ui="v2"] .af-ov-processes .af-grid');
    await expect(processGrid.locator('tbody tr:not([aria-hidden="true"])')).toHaveCount(8);

    const measure = () => processGrid.evaluate((grid) => {
      const ths = Array.from(grid.querySelectorAll('thead th'));
      const headers = ths.map((th) => {
        const label = th.querySelector('button > span:first-child') || th;
        const thRect = th.getBoundingClientRect();
        const labelRect = label.getBoundingClientRect();
        const cs = getComputedStyle(label);
        const fontSize = parseFloat(cs.fontSize) || 12;
        const rawLh = parseFloat(cs.lineHeight);
        const lineHeight = Number.isFinite(rawLh) && rawLh > 0 ? rawLh : fontSize * 1.25;
        return {
          text: (label.textContent || '').trim(),
          thWidth: thRect.width,
          scrollW: label.scrollWidth,
          clientW: label.clientWidth,
          lines: labelRect.height / lineHeight,
          bottomGap: thRect.bottom - labelRect.bottom,
          labelBottom: labelRect.bottom,
        };
      });
      const main = document.querySelector('main[data-dashboard-main]') || document.querySelector('main');
      const pageOverflow = Math.max(
        0,
        document.documentElement.scrollWidth - window.innerWidth,
        main ? main.scrollWidth - main.clientWidth : 0,
      );
      return {
        gridClientW: grid.clientWidth,
        gridScrollW: grid.scrollWidth,
        pageOverflow,
        headers,
      };
    });

    for (const [locale, processHeader, cpuHeader] of [
      ['en', 'Process', 'CPU %'],
      ['dk', 'Proces', 'CPU %'],
      ['de', 'Prozess', 'CPU %'],
      ['es', 'Proceso', 'CPU %'],
      ['fr', 'Processus', 'CPU %'],
      ['zh', '进程', 'CPU %'],
    ] as const) {
      await page.setViewportSize({ width: 390, height: 844 });
      // Reload between locales so the previous locale's sort (aria-sort) never carries over.
      await page.reload();
      await expect(processGrid.locator('tbody tr:not([aria-hidden="true"])')).toHaveCount(8);
      await chooseDeviceLanguage(page, locale);
      // Exact header (plus the sort glyph), so the English "Process" can never satisfy "Proces".
      await expect(processGrid.locator('thead th').nth(1)).toHaveText(new RegExp(`^${processHeader}[^\\p{L}]*$`, 'u'));
      // Catalog pin: "CPU %" across all non-English locales including dk (#17 N1).
      const cpuPattern = cpuHeader.replace(/[()]/g, (c) => `\\${c}`);
      await expect(processGrid.locator('thead th').nth(2)).toHaveText(new RegExp(`^${cpuPattern}[^\\p{L}%]*$`, 'u'));
      await expect(processGrid.locator('thead th[aria-sort="ascending"], thead th[aria-sort="descending"]')).toHaveCount(0);

      for (const sorted of [false, true]) {
        if (sorted) {
          await processGrid.locator('thead th').nth(3).locator('button').click();
        }
        const m = await measure();
        expect(m.headers).toHaveLength(4);
        expect(m.headers[1].thWidth, `${locale} sorted=${sorted} Process width`).toBeGreaterThanOrEqual(locale === 'en' ? 140 : 96);
        for (const h of m.headers) {
          expect(h.scrollW, `${locale} sorted=${sorted} header ${h.text}`).toBeLessThanOrEqual(h.clientW + 1);
          expect(h.lines, `${locale} sorted=${sorted} header lines ${h.text}`).toBeLessThanOrEqual(2.2);
          expect(h.bottomGap, `${locale} sorted=${sorted} bottom gap ${h.text}`).toBeGreaterThanOrEqual(6);
        }
        const bottoms = m.headers.map((h) => h.labelBottom);
        expect(Math.max(...bottoms) - Math.min(...bottoms), `${locale} sorted=${sorted} header baseline spread`).toBeLessThanOrEqual(1.5);
        expect(m.gridScrollW, `${locale} sorted=${sorted} all four columns visible`).toBeLessThanOrEqual(m.gridClientW);
        expect(m.pageOverflow, `${locale} sorted=${sorted} page overflow`).toBeLessThanOrEqual(1);
      }
    }

    // 320px narrow phone in Danish: still four columns, Process keeps about 80px.
    await page.setViewportSize({ width: 320, height: 700 });
    await chooseDeviceLanguage(page, 'dk');
    await expect(processGrid.locator('thead th').nth(1)).toHaveText(/^Proces[^\p{L}]*$/u);
    const narrow = await measure();
    expect(narrow.headers[1].thWidth).toBeGreaterThanOrEqual(80);
    expect(narrow.gridScrollW).toBeLessThanOrEqual(narrow.gridClientW);
    expect(narrow.pageOverflow).toBeLessThanOrEqual(1);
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

  test('opens the standard map in List at 1024 and in Map at 1280, 1440 and 1920; 1280 fits whole', async ({ page }) => {
    await openStandardMap(page, { width: 1024, height: 768 });
    await expectDefaultMode(page, 'list');
    await expect(page.locator('.af-overview .af-topo-list-row')).toHaveCount(16);
    // B3-2 r5 / #17 N9: every row's meta track renders only one child (.af-topo-list-status), never a trailing link count.
    const metaCheck = await page.locator('.af-overview .af-topo-list-row .af-topo-list-meta').evaluateAll((metas) =>
      metas.map((meta) => ({
        isStatusOnly: meta.children.length === 1 && meta.children[0].classList.contains('af-topo-list-status'),
        text: (meta.textContent || '').trim(),
      })),
    );
    expect(metaCheck).toHaveLength(16);
    for (const item of metaCheck) {
      expect(item.isStatusOnly, `meta child check: ${item.text}`).toBe(true);
      expect(item.text).not.toMatch(/\blinks?\b|\d/i);
    }

    for (const width of [1280, 1440, 1920]) {
      await page.setViewportSize({ width, height: 900 });
      await page.reload();
      await expectDefaultMode(page, 'graph');
      const m = await measureMap(page);
      expectLegible(m, `${width}`);
      expect(m.scrollW, `${width} map fits with no sideways scroll`).toBeLessThanOrEqual(m.clientW + 1);
      await expect(page.locator('.af-overview .af-topo-scroll-cue')).toHaveCount(0);
    }
  });

  test('Map at 1024 scrolls sideways with a cue, wheel-scrolls without zooming, and keeps help in view', async ({ page }) => {
    await openStandardMap(page, { width: 1024, height: 768 });
    await expectDefaultMode(page, 'list');
    await showMap(page);
    const wrap = page.locator('.af-overview .af-topology-canvas-wrap');
    await wrap.scrollIntoViewIfNeeded();
    const m0 = await measureMap(page);
    expectLegible(m0, '1024 Map');
    expect(m0.scrollW, '1024 Map overflows its wrap').toBeGreaterThan(m0.clientW);
    const cue = page.locator('.af-overview .af-topo-scroll-cue');
    await expect(cue).toBeVisible();
    await expect(cue).toContainText('Scroll for more');

    // A horizontal wheel/trackpad swipe scrolls the wrap natively and never zooms.
    const box = await wrap.boundingBox();
    expect(box).not.toBeNull();
    await page.mouse.move(box!.x + box!.width / 2, box!.y + Math.min(box!.height / 2, 200));
    for (let i = 0; i < 3; i += 1) await page.mouse.wheel(120, 0);
    await expect.poll(async () => (await measureMap(page)).scrollLeft).toBeGreaterThan(0);
    const m1 = await measureMap(page);
    expect(m1.transform, 'horizontal wheel does not zoom').toBe(m0.transform);

    // The help popover stays in the viewport after scrolling.
    await page.locator('.af-overview .af-topology-help-btn').click();
    const popover = page.locator('.af-overview .af-topo-help-popover');
    await expect(popover).toBeVisible();
    // B3-6 r5: under fit_content the help describes the real gestures (mouse, touch, zoom buttons);
    // the v1 "Scroll to zoom, drag the canvas…" line is not shown.
    const helpItems = popover.locator('li');
    await expect(helpItems).toHaveCount(5);
    await expect(helpItems.nth(1)).toHaveText('Mouse: the wheel zooms; scroll sideways or hold Shift to move along the map; drag to pan.');
    await expect(helpItems.nth(2)).toHaveText('Touch: swipe to scroll the map; after zooming in, drag to pan.');
    await expect(helpItems.nth(3)).toHaveText('Use the zoom buttons to zoom out or in, and Reset view to fit the map again.');
    await expect(popover).not.toContainText('Scroll to zoom, drag the canvas to pan');
    const pop = await popover.boundingBox();
    const vp = page.viewportSize()!;
    expect(pop).not.toBeNull();
    expect(pop!.x).toBeGreaterThanOrEqual(0);
    expect(pop!.x + pop!.width).toBeLessThanOrEqual(vp.width);
    await page.locator('.af-overview .af-topology-help-btn').click();
    await expect(popover).toHaveCount(0);

    // The cue hides once the end of the map is in view.
    await wrap.evaluate((el) => { el.scrollLeft = el.scrollWidth; });
    await expect(cue).toHaveCount(0);
    expect((await measureMap(page)).pageOverflow).toBeLessThanOrEqual(1);
  });

  test('dense 40-service map at 1440 opens in List, and Map keeps the legibility floor with a sideways scroll', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const { nodes, links, serviceMap } = buildDenseTopology();
    await page.route(/\/api(\/v1)?(\/auth)?\/services$/, (route) => route.fulfill({ json: serviceMap }));
    await page.route('**/api/v1/auth/system/topology', (route) => route.fulfill({ json: { nodes, links } }));
    await page.goto('/?tab=overview');
    await expectDefaultMode(page, 'list');
    await expect(page.locator('.af-overview .af-topo-list-row')).toHaveCount(40);
    await showMap(page);
    await expect(page.locator('.af-overview .af-topology-map-dense .af-topo-node')).toHaveCount(40);
    const m = await measureMap(page);
    expectLegible(m, 'dense 1440 Map');
    expect(m.scrollW, 'dense Map overflows its wrap').toBeGreaterThan(m.clientW);
    await expect(page.locator('.af-overview .af-topo-scroll-cue')).toBeVisible();
  });

  test.describe('phone 390 Map gestures', () => {
    test.use({ hasTouch: true });

    test('the fit map lets touch pan the wrap sideways and the page vertically', async ({ page, browserName, context }) => {
      await page.addInitScript(() => {
        localStorage.setItem('aetherflow-touch-mode', 'on');
      });
      await openStandardMap(page, { width: 390, height: 844 }, true);
      await expectDefaultMode(page, 'list');
      await showMap(page);
      const svg = page.locator('.af-overview .af-topology-map');
      // B3-r4: under fit_content the SVG drops `touch-none` and allows native panning.
      await expect(svg).not.toHaveClass(/(^|\s)touch-none(\s|$)/);
      expect(await svg.evaluate((el) => getComputedStyle(el).touchAction)).toBe('pan-x pan-y');
      const m0 = await measureMap(page);
      expectLegible(m0, '390 Map');
      expect(m0.scrollW).toBeGreaterThan(m0.clientW);

      // Native touch swipes are dispatched through CDP, which only Chromium offers; Firefox stops after
      // the static touch-action checks above.
      if (browserName !== 'chromium') return;
      await svg.evaluate((el) => el.scrollIntoView({ block: 'center' }));
      const pageScroll = () => page.evaluate(() => [
        document.scrollingElement,
        document.querySelector('main[data-dashboard-main]'),
        document.querySelector('main'),
      ].filter(Boolean).reduce((sum, el) => sum + Math.round((el as Element).scrollTop), 0));
      const box = (await page.locator('.af-overview .af-topology-canvas-wrap').boundingBox())!;
      const cx = Math.round(Math.min(box.x + box.width, 390) / 2 + 20);
      const cy = Math.round(Math.max(box.y, 0) + Math.min(box.height, 300) / 2);
      const cdp = await context.newCDPSession(page);
      const swipe = async (x: number, y: number, dx: number, dy: number) => {
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
        for (let i = 1; i <= 12; i += 1) {
          await cdp.send('Input.dispatchTouchEvent', {
            type: 'touchMove',
            touchPoints: [{ x: x + (dx * i) / 12, y: y + (dy * i) / 12 }],
          });
        }
        await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
      };
      const top0 = await pageScroll();
      await swipe(cx + 80, cy, -200, 0);
      await expect.poll(async () => (await measureMap(page)).scrollLeft, { message: 'horizontal swipe scrolls the wrap' }).toBeGreaterThan(0);
      const top1 = await pageScroll();
      expect(Math.abs(top1 - top0), 'horizontal swipe leaves the page still').toBeLessThanOrEqual(2);
      await swipe(cx, cy, 0, -250);
      await expect.poll(pageScroll, { message: 'vertical swipe over the map scrolls the page' }).toBeGreaterThan(top1 + 40);
      expect((await measureMap(page)).transform, 'touch never zooms the map').toBe(m0.transform);
    });
  });

  test('sizes Top processes to its content when Data usage is hidden, and keeps the two-panel bottoms equal', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
    await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) => route.fulfill({
      json: {
        cpu_usage: 34.2,
        memory: { used: 48.6, total: 128.0 },
        network: { down: '84.6MB/s', up: '31.2MB/s' },
        processes: Array.from({ length: 8 }, (_, idx) => ({
          pid: 10420 + idx * 137,
          name: `worker-service-node-${idx + 1}`,
          cpu: Number((18.4 - idx * 1.5).toFixed(1)),
          mem: Number((6.2 - idx * 0.4).toFixed(1)),
        })),
      },
    }));
    const measureRow = () => page.locator('.af-overview[data-ui="v2"] .af-ov-processes').evaluate((panel) => {
      const row = panel.parentElement!.getBoundingClientRect();
      const box = panel.getBoundingClientRect();
      const usage = panel.parentElement!.querySelector('.af-ov-usage');
      const grid = panel.querySelector('.af-grid');
      return {
        single: panel.parentElement!.classList.contains('af-ov-row--single'),
        rowLeft: row.left,
        panelLeft: box.left,
        panelWidth: box.width,
        gridWidth: grid ? grid.getBoundingClientRect().width : 0,
        bottomDiff: usage ? Math.abs(usage.getBoundingClientRect().bottom - box.bottom) : null,
      };
    });

    for (const width of [1920, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await page.goto('/?tab=overview');
      await expect(page.locator('.af-overview .af-ov-usage')).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('.af-overview .af-ov-processes tbody tr:not([aria-hidden="true"])')).toHaveCount(8);
      const two = await measureRow();
      expect(two.single).toBe(false);
      expect(two.bottomDiff, `${width} two-panel bottoms`).not.toBeNull();
      expect(two.bottomDiff!, `${width} two-panel bottoms`).toBeLessThanOrEqual(0.5);
    }

    await page.evaluate(() => window.localStorage.setItem('aetherflow-show-transfer-history', 'false'));
    for (const width of [1920, 1440]) {
      await page.setViewportSize({ width, height: 1000 });
      await page.goto('/?tab=overview');
      await expect(page.locator('.af-overview .af-ov-processes tbody tr:not([aria-hidden="true"])')).toHaveCount(8, { timeout: 15_000 });
      await expect(page.locator('.af-overview .af-ov-usage')).toHaveCount(0);
      const single = await measureRow();
      expect(single.single).toBe(true);
      expect(Math.abs(single.panelWidth - 738), `${width} processes panel width`).toBeLessThanOrEqual(1);
      expect(Math.abs(single.panelLeft - single.rowLeft), `${width} processes left edge`).toBeLessThanOrEqual(0.5);
      expect(Math.abs(single.gridWidth - 700), `${width} grid width`).toBeLessThanOrEqual(1);
    }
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

    test('the review captures and these specs share one standard fixture (OpusXH-code #7)', async () => {
      // capture_overview.mjs builds its fixtures with capture_screenshots.mjs buildFixtures(); pin that the
      // spec copy is identical, so width-based assertions here measure the map the reviewers see.
      const url = pathToFileURL(resolve(__dirname, '../../../scripts/docs/capture_screenshots.mjs')).href;
      const captures = await import(url);
      const fx = captures.buildFixtures({ streamingVariant: 'default', nowMs: captures.CAPTURE_NOW_MS });
      expect(Object.keys(fx.servicesMap).sort()).toEqual(Object.keys(STANDARD_SERVICES).sort());
      expect(Object.keys(STANDARD_SERVICES)).toHaveLength(16);
      expect(fx.topology.nodes.map((n: { id: string }) => n.id)).toEqual(STANDARD_TOPOLOGY.nodes.map((n) => n.id));
      expect(fx.topology.links).toEqual(STANDARD_TOPOLOGY.links);
      expect(fx.topology.links).toHaveLength(11);
      expect(fx.servicesMap).toEqual(STANDARD_SERVICES);
      expect(fx.topology).toEqual(STANDARD_TOPOLOGY);
    });

    test('uses roomy spacing at 1440 and 1920 and compact spacing at 1280; compact natural width is 1010', async ({ page }) => {
      for (const [width, tier] of [[1920, 'roomy'], [1440, 'roomy'], [1280, 'compact']] as const) {
        if (width === 1920) await openPinnedStandardMap(page, { width, height: 900 });
        else {
          await page.setViewportSize({ width, height: 900 });
          await page.reload();
        }
        await expectDefaultMode(page, 'graph');
        const s = await measureSpacing(page);
        expect(s.services, `${width} service cards`).toBeGreaterThan(0);
        expect(s.dependencies, `${width} dependency cards`).toBeGreaterThan(0);
        // Floors: roomy 1172 x 0.924 = 1083.0, compact 1010 x 0.924 = 933.3 (B3-1 r5).
        await expect.poll(async () => (await measureSpacing(page)).minW, { message: `${width} ${tier} floor` })
          .toBeCloseTo(tier === 'roomy' ? 1083 : 933.3, 1);
        if (tier === 'roomy') expect(s.gutter, `${width} Services -> Dependencies gutter`).toBeGreaterThanOrEqual(110);
        // B3-10 r5: no crispEdges on rounded bus routes.
        expect(s.busShapes.length, `${width} bus edges`).toBeGreaterThan(0);
        for (const shape of s.busShapes) expect(shape.toLowerCase()).not.toBe('crispedges');
        expectLegible(await measureMap(page), `${width}`);
      }
    });

    test('1280 with classic 10px scrollbars opens in Map and fits whole', async ({ browserName, playwright, baseURL }) => {
      test.skip(browserName !== 'chromium', 'Only Chromium has a --hide-scrollbars switch to drop for classic scrollbars.');
      // A second Chromium launched without --hide-scrollbars, so main has a classic 10px scrollbar.
      const visible = await playwright.chromium.launch({ ignoreDefaultArgs: ['--hide-scrollbars'] });
      try {
        const ctx = await visible.newContext({ baseURL, viewport: { width: 1280, height: 800 }, serviceWorkers: 'block' });
        const page = await ctx.newPage();
        await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
        await pinSidebar(page);
        await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_SERVICES }));
        await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_TOPOLOGY }));
        await page.goto('/?tab=overview');
        await expect(page.locator('.af-overview[data-ui="v2"] .af-topology-root')).toBeVisible({ timeout: 15_000 });
        await expectDefaultMode(page, 'graph');
        const scrollbar = await page.evaluate(() => {
          const main = (document.querySelector('main[data-dashboard-main]') || document.querySelector('main')) as HTMLElement;
          const root = document.querySelector('.af-overview .af-topology-root') as HTMLElement;
          return { main: main.offsetWidth - main.clientWidth, canvas: root.getBoundingClientRect().width };
        });
        expect(scrollbar.main, 'main shows a classic scrollbar').toBeGreaterThanOrEqual(8);
        expect(scrollbar.canvas, 'canvas narrower than the hidden-scrollbar 951.9').toBeLessThan(951);
        const m = await measureMap(page);
        expectLegible(m, '1280 classic scrollbars');
        expect(m.scrollW, '1280 classic scrollbars: no sideways scroll').toBeLessThanOrEqual(m.clientW + 1);
        await expect(page.locator('.af-overview .af-topo-scroll-cue')).toHaveCount(0);
        // Issue #17 M2: widening to 1440 with classic 10px scrollbars must leave the hysteresis band and restore roomy gutters.
        await page.setViewportSize({ width: 1440, height: 800 });
        await expect.poll(async () => page.evaluate(() => {
          const svg = document.querySelector('.af-overview .af-topology-map');
          return svg ? parseFloat(getComputedStyle(svg).getPropertyValue('--af-topo-min-w')) : 0;
        }), { message: '1440 classic scrollbars leaves compact hysteresis' }).toBeCloseTo(1083, 1);
        const wideGutter = await page.evaluate(() => {
          const svg = document.querySelector('.af-overview .af-topology-map');
          if (!svg) return 0;
          const rects = (tier: string) => Array.from(svg.querySelectorAll(`.af-topo-node[data-tier="${tier}"] .af-topo-card-rect`))
            .map((r) => r.getBoundingClientRect());
          const svc = rects('service');
          const dep = rects('dependency');
          return Math.min(...dep.map((r) => r.left)) - Math.max(...svc.map((r) => r.right));
        });
        expect(wideGutter, '1440 classic scrollbars restores roomy Services -> Dependencies gutter').toBeGreaterThanOrEqual(110);
        await ctx.close();
      } finally {
        await visible.close();
      }
    });

    test('a Map pick made before the topology loads survives the automatic List default at 1024', async ({ page }) => {
      await page.setViewportSize({ width: 1024, height: 768 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({ json: STANDARD_SERVICES }));
      await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology(?:\?.*)?$/, async (route) => {
        await new Promise((r) => setTimeout(r, 4000));
        await route.fulfill({ json: STANDARD_TOPOLOGY });
      });
      await page.goto('/?tab=overview');
      const mapTab = page.locator('#topology-tab-graph');
      await expect(mapTab).toBeVisible({ timeout: 15_000 });
      await expect(page.locator('.af-overview .af-topo-node')).toHaveCount(0);
      // B3-7 r5: a click on the already-selected tab still records the pick.
      await mapTab.click();
      await expect(page.locator('.af-overview .af-topology-map .af-topo-node').first()).toBeVisible({ timeout: 20_000 });
      await page.waitForTimeout(1000);
      await expect(mapTab).toHaveAttribute('aria-selected', 'true');
      await expect(page.locator('#topology-tab-list')).toHaveAttribute('aria-selected', 'false');
    });

    test('the dense List uses columns at 1440 and 1920 with aligned statuses and no trailing count', async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      const { nodes, links, serviceMap } = buildDenseTopology();
      await page.route(/\/api(\/v1)?(\/auth)?\/services$/, (route) => route.fulfill({ json: serviceMap }));
      await page.route('**/api/v1/auth/system/topology', (route) => route.fulfill({ json: { nodes, links } }));
      await page.goto('/?tab=overview');
      for (const width of [1440, 1920]) {
        if (width !== 1440) {
          await page.setViewportSize({ width, height: 900 });
          await page.reload();
        }
        await expectDefaultMode(page, 'list');
        await expect(page.locator('.af-overview .af-topo-list-row')).toHaveCount(40);
        const l = await measureList(page);
        expect(l.columns, `dense ${width} List columns`).toBeGreaterThan(1);
        expect(l.trailingCounts, `dense ${width} trailing counts`).toBe(0);
        for (const spread of l.statusSpread) expect(spread, `dense ${width} status track x spread`).toBeLessThanOrEqual(0.5);
      }
      // The standard List at 1024 stays one column, statuses aligned too.
      await page.unrouteAll({ behavior: 'ignoreErrors' });
      await openPinnedStandardMap(page, { width: 1024, height: 768 });
      await expectDefaultMode(page, 'list');
      const std = await measureList(page);
      expect(std.rows).toBe(16);
      expect(std.trailingCounts).toBe(0);
      for (const spread of std.statusSpread) expect(spread, '1024 status track x spread').toBeLessThanOrEqual(0.5);
    });

    test.describe('phone 390 touch zoom', () => {
      test.use({ hasTouch: true });

      test('zooming in switches the map to drag-pan; Reset view restores native scrolling', async ({ page, browserName, context }) => {
        await page.addInitScript(() => {
          localStorage.setItem('aetherflow-touch-mode', 'on');
        });
        await openStandardMap(page, { width: 390, height: 844 }, true);
        await expectDefaultMode(page, 'list');
        await showMap(page);
        const svg = page.locator('.af-overview .af-topology-map');
        await expect(svg).not.toHaveAttribute('data-zoomed', /.*/);
        expect(await svg.evaluate((el) => getComputedStyle(el).touchAction)).toBe('pan-x pan-y');

        const zoomIn = page.getByRole('button', { name: 'Zoom in', exact: true });
        await zoomIn.tap();
        await zoomIn.tap();
        await expect(svg).toHaveAttribute('data-zoomed', 'true');
        expect(await svg.evaluate((el) => getComputedStyle(el).touchAction)).toBe('none');

        if (browserName === 'chromium') {
          await svg.evaluate((el) => el.scrollIntoView({ block: 'center' }));
          await page.locator('.af-overview .af-topology-canvas-wrap').evaluate((el) => { el.scrollLeft = 0; });
          const before = (await measureMap(page)).transform;
          const box = (await svg.boundingBox())!;
          const x = Math.round(Math.min(box.x + box.width, 390) / 2 + 80);
          const y = Math.round(Math.max(box.y, 0) + Math.min(box.height, 300) / 2 + 20);
          const cdp = await context.newCDPSession(page);
          await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [{ x, y }] });
          for (let i = 1; i <= 12; i += 1) {
            await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [{ x: x - (150 * i) / 12, y: y - (60 * i) / 12 }] });
          }
          await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
          await expect.poll(async () => (await measureMap(page)).transform, { message: 'zoomed drag pans the map' }).not.toBe(before);
          await page.waitForTimeout(300);
        }

        await page.getByRole('button', { name: 'Reset view', exact: true }).tap();
        await expect(svg).not.toHaveAttribute('data-zoomed', /.*/);
        expect((await measureMap(page)).transform, 'Reset view restores scale 1').toContain('scale(1)');
        expect(await svg.evaluate((el) => getComputedStyle(el).touchAction)).toBe('pan-x pan-y');
      });
    });

    test('empty panels share the title inset, empty rows align their bottoms, and RX/TX pairs never split', async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      await page.route(/\/api(\/v1)?(\/auth)?\/system\/metrics(?:\?.*)?$/, (route) => route.fulfill({
        json: { cpu_usage: 18.2, memory: { used: 12, total: 64 } },
      }));
      await page.goto('/?tab=overview');
      for (const sel of ['.af-ov-storage', '.af-ov-gpu', '.af-ov-processes']) {
        await expect(page.locator(`.af-overview ${sel} .af-empty h3`)).toBeVisible({ timeout: 15_000 });
      }
      // B4-3 r5: Top processes uses the heading-plus-description empty state, without a grid.
      await expect(page.locator('.af-overview .af-ov-processes .af-empty h3')).toHaveText('No process telemetry');
      await expect(page.locator('.af-overview .af-ov-processes .af-empty p')).toHaveText('Running processes appear when reported by the host.');
      await expect(page.locator('.af-overview .af-ov-processes .af-grid')).toHaveCount(0);

      for (const width of [1440, 1024]) {
        await page.setViewportSize({ width, height: 900 });
        const m = await page.evaluate(() => {
          const textLeft = (el: Element | null) => {
            if (!el) return null;
            const range = document.createRange();
            range.selectNodeContents(el);
            const rects = Array.from(range.getClientRects()).filter((r) => r.width > 0);
            return rects.length ? Math.min(...rects.map((r) => r.left)) : null;
          };
          const panels = ['.af-ov-storage', '.af-ov-gpu', '.af-ov-processes'].map((sel) => {
            const p = document.querySelector(`.af-overview ${sel}`)!;
            return {
              sel,
              title: textLeft(p.querySelector('.af-v2-panel-head h3')),
              heading: textLeft(p.querySelector('.af-empty h3')),
              desc: textLeft(p.querySelector('.af-empty p')),
              bottom: p.getBoundingClientRect().bottom,
              top: p.getBoundingClientRect().top,
            };
          });
          // Network footer words by line: RX/TX must share a line with the value after them.
          const foot = document.querySelectorAll('.af-ov-kpis > article.af-ov-kpi')[2]?.querySelector('.af-ov-kpi-foot-num');
          const words: { w: string; top: number }[] = [];
          if (foot) {
            const walker = document.createTreeWalker(foot, NodeFilter.SHOW_TEXT);
            let node: Node | null;
            while ((node = walker.nextNode())) {
              const re = /\S+/g;
              let match: RegExpExecArray | null;
              while ((match = re.exec((node as Text).data))) {
                const range = document.createRange();
                range.setStart(node, match.index);
                range.setEnd(node, match.index + match[0].length);
                const r = range.getClientRects()[0];
                words.push({ w: match[0], top: r ? Math.round(r.top) : -1 });
              }
            }
          }
          const split = words.filter((w, i) => /^(RX|TX)$/.test(w.w) && words[i + 1] && words[i + 1].top !== w.top).map((w) => w.w);
          const lineMap = new Map<number, string[]>();
          for (const w of words) lineMap.set(w.top, [...(lineMap.get(w.top) || []), w.w]);
          const danglingSlash = Array.from(lineMap.values()).map((ws) => ws.join(' ')).filter((line) => /\/\s*$/.test(line));
          const usage = document.querySelector('.af-overview .af-ov-usage');
          const procs = document.querySelector('.af-overview .af-ov-processes');
          const usageRect = usage ? usage.getBoundingClientRect() : null;
          const procRect = procs ? procs.getBoundingClientRect() : null;
          return {
            panels,
            split,
            danglingSlash,
            pairs: foot ? foot.querySelectorAll('.af-ov-kpi-foot-pair').length : 0,
            words: words.length,
            usageTop: usageRect ? usageRect.top : null,
            procTop: procRect ? procRect.top : null,
            usageHeight: usageRect ? usageRect.height : null,
            procHeight: procRect ? procRect.height : null,
          };
        });
        for (const p of m.panels) {
          expect(p.title, `${width} ${p.sel} title`).not.toBeNull();
          expect(Math.abs(p.heading! - p.title!), `${width} ${p.sel} empty heading x vs title x`).toBeLessThanOrEqual(0.5);
          expect(Math.abs(p.desc! - p.title!), `${width} ${p.sel} empty description x vs title x`).toBeLessThanOrEqual(0.5);
        }
        const [storage, gpu] = m.panels;
        if (Math.abs(storage.top - gpu.top) < 1) {
          expect(Math.abs(storage.bottom - gpu.bottom), `${width} empty Storage/GPU bottoms`).toBeLessThanOrEqual(0.5);
        } else {
          expect(width, 'Storage and GPU share a row at 1440').toBe(1024);
        }
        expect(m.words, `${width} Network footer words`).toBeGreaterThan(0);
        expect(m.pairs, `${width} Network footer pair spans`).toBe(2);
        expect(m.split, `${width} RX/TX split from its value`).toEqual([]);
        expect(m.danglingSlash, `${width} dangling trailing slash in Network footer`).toEqual([]);
        if (width === 1440 && m.usageTop !== null && m.procTop !== null && Math.abs(m.usageTop - m.procTop) < 1) {
          expect(m.procHeight!, '1440 empty Top processes shrinks to content instead of stretching').toBeLessThan(m.usageHeight! - 10);
        }
      }
    });

    test('centres the Overview column at 2560 and keeps it in place at 1920 (sidebar pinned)', async ({ page }) => {
      await page.setViewportSize({ width: 2560, height: 1440 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      await page.goto('/?tab=overview');
      await expect(page.locator('section.af-overview[data-ui="v2"]')).toBeVisible({ timeout: 15_000 });
      const measureColumn = () => page.evaluate(() => {
        const ov = document.querySelector('section.af-overview')!.getBoundingClientRect();
        const host = document.querySelector('#dashboard-content')!;
        const hr = host.getBoundingClientRect();
        const cs = getComputedStyle(host);
        return {
          width: ov.width,
          slackLeft: ov.left - (hr.left + parseFloat(cs.paddingLeft)),
          slackRight: hr.right - parseFloat(cs.paddingRight) - ov.right,
        };
      });
      const wide = await measureColumn();
      expect(Math.abs(wide.width - 1680), '2560 column capped at 1680').toBeLessThanOrEqual(1);
      expect(wide.slackLeft, '2560 column is centred, not left-anchored').toBeGreaterThan(100);
      expect(Math.abs(wide.slackLeft - wide.slackRight), '2560 equal slack each side').toBeLessThanOrEqual(1);
      // B1-3 r5: nothing moves at 1920 with the sidebar pinned (the column is under its 1680 cap there).
      await page.setViewportSize({ width: 1920, height: 1080 });
      await expect.poll(async () => Math.abs((await measureColumn()).slackLeft), { message: '1920 column starts at the content edge' }).toBeLessThanOrEqual(1);
      expect(Math.abs((await measureColumn()).slackRight), '1920 column ends at the content edge').toBeLessThanOrEqual(1);
    });

    test('1280 compact map chips avoid cards, track curves, collapse converging sockets, and keep outer inset (#17)', async ({ page }) => {
      await openPinnedStandardMap(page, { width: 1280, height: 900 });
      await expectDefaultMode(page, 'graph');

      const insetDiff = await page.evaluate(() => {
        const search = document.querySelector('.af-overview .af-topology-search') as HTMLElement;
        const cardLefts = Array.from(document.querySelectorAll('.af-overview .af-topo-card-rect'))
          .map((r) => r.getBoundingClientRect().left);
        return Math.abs(Math.min(...cardLefts) - search.getBoundingClientRect().left);
      });
      expect(insetDiff, '1280 leftmost compact card aligns with toolbar search inset').toBeLessThanOrEqual(3);

      const measureCompactChips = () => page.evaluate(() => {
        const svg = document.querySelector('.af-overview .af-topology-map')!;
        const cards = Array.from(svg.querySelectorAll('.af-topo-card-rect')).map((el) => {
          const r = el.getBoundingClientRect();
          return { left: r.left, right: r.right, top: r.top, bottom: r.bottom };
        });
        const curvePaths = Array.from(svg.querySelectorAll('path.af-topo-edge'))
          .filter((p) => !(p.getAttribute('d') || '').includes(' L '))
          .map((p) => p as SVGPathElement);

        const curveYAtX = (path: SVGPathElement, x: number): number | null => {
          const total = path.getTotalLength();
          if (total <= 0) return null;
          const p0 = path.getPointAtLength(0);
          const p1 = path.getPointAtLength(total);
          const minX = Math.min(p0.x, p1.x);
          const maxX = Math.max(p0.x, p1.x);
          if (x < minX - 1 || x > maxX + 1) return null;
          let lo = 0;
          let hi = total;
          const increasing = p1.x >= p0.x;
          for (let i = 0; i < 24; i += 1) {
            const mid = (lo + hi) / 2;
            const pt = path.getPointAtLength(mid);
            if ((pt.x < x) === increasing) lo = mid;
            else hi = mid;
          }
          return path.getPointAtLength((lo + hi) / 2).y;
        };

        const pills = Array.from(svg.querySelectorAll('g.af-topo-edge-pill')).map((g) => {
          const rect = g.querySelector('.af-topo-edge-pill-rect')?.getBoundingClientRect() || g.getBoundingClientRect();
          const tr = (g.getAttribute('transform') || '').match(/translate\(([-\d.]+),([-\d.]+)\)/);
          const px = tr ? Number(tr[1]) : 0;
          const py = tr ? Number(tr[2]) : 0;
          let minCurveDy = Number.POSITIVE_INFINITY;
          for (const p of curvePaths) {
            const cy = curveYAtX(p, px);
            if (cy !== null) minCurveDy = Math.min(minCurveDy, Math.abs(py - cy));
          }
          const overlaps = cards.filter((c) => rect.left < c.right && rect.right > c.left && rect.top < c.bottom && rect.bottom > c.top).length;
          return {
            text: (g.textContent || '').trim(),
            overlaps,
            minCurveDy,
          };
        });
        return { pills };
      });

      for (const locale of ['en', 'de', 'es'] as const) {
        await chooseDeviceLanguage(page, locale);
        if (locale === 'de') {
          await expect(page.locator('.af-overview .af-topo-legend')).toContainText('Aktiv');
        } else if (locale === 'es') {
          await expect(page.locator('.af-overview .af-topo-legend')).toContainText('Activo');
        }
        const m = await measureCompactChips();
        for (const pill of m.pills) {
          expect(pill.overlaps, `${locale} compact pill "${pill.text}" overlaps a card`).toBe(0);
        }
        if (locale === 'en') {
          expect(m.pills, '1280 en renders 3 static pills (collapsed converging Socket bundle)').toHaveLength(3);
        }
        if (locale === 'es') {
          const enlaces = m.pills.filter((p) => p.text === 'Enlace');
          expect(enlaces.length).toBeGreaterThan(0);
          for (const e of enlaces) {
            expect(e.minCurveDy, 'es Enlace pill sits on its SVG curve').toBeLessThanOrEqual(2);
          }
        }
        if (locale === 'de') {
          const before = m.pills.length;
          const graph = page.locator('.af-overview .af-topology-map');
          await graph.getByRole('button', { name: 'Plex', exact: true }).hover();
          await expect.poll(async () => (await measureCompactChips()).pills.length, { message: 'de hovering Plex reveals deferred Verknüpfung chip' })
            .toBeGreaterThan(before);
          const after = await measureCompactChips();
          expect(after.pills.some((p) => p.text === 'Verknüpfung')).toBe(true);
        }
      }
    });

    test('List shows status beside Core badge, humanizes transitional states, and keeps phone List aligned (#17)', async ({ page }) => {
      const customServices = {
        ...STANDARD_SERVICES,
        'aetherflow-api': { ...STANDARD_SERVICES['aetherflow-api'], status: 'stopped', health: 'unknown' },
        jellyfin: { ...STANDARD_SERVICES.jellyfin, status: 'starting', health: 'unknown' },
      };
      const customTopology = {
        ...STANDARD_TOPOLOGY,
        nodes: STANDARD_TOPOLOGY.nodes.map((n) => {
          if (n.id === 'aetherflow-api') return { ...n, status: 'stopped' };
          if (n.id === 'jellyfin') return { ...n, status: 'starting' };
          return n;
        }),
      };

      await page.setViewportSize({ width: 1440, height: 900 });
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      await pinSidebar(page);
      await page.route(/\/api(\/v1)?(\/auth)?\/services(?:\?.*)?$/, (route) => route.fulfill({ json: customServices }));
      await page.route(/\/api(\/v1)?(\/auth)?\/system\/topology(?:\?.*)?$/, (route) => route.fulfill({ json: customTopology }));
      await page.goto('/?tab=overview');
      await expect(page.locator('.af-overview[data-ui="v2"] .af-topology-root')).toBeVisible({ timeout: 15_000 });
      await page.locator('#topology-tab-list').click();
      await expect(page.locator('.af-overview .af-topo-list-row')).toHaveCount(16);

      const coreRow = page.locator('.af-overview .af-topo-list-row--core').filter({ hasText: 'AetherFlow API' });
      await expect(coreRow.locator('.af-topo-list-title-row')).toContainText('Core platform');
      await expect(coreRow.locator('.af-topo-list-meta .af-topo-list-status')).toHaveText('Stopped');

      const jellyfinRow = page.locator('.af-overview .af-topo-list-row').filter({ hasText: 'Jellyfin' });
      await expect(jellyfinRow.locator('.af-topo-list-meta .af-topo-list-status')).toHaveText('Starting');
      await expect(jellyfinRow.locator('.af-topo-list-meta .af-topo-list-status')).not.toHaveText('Other services');

      for (const [locale, expectedStopped] of [['fr', 'Arrêté'], ['es', 'Detenido']] as const) {
        await chooseDeviceLanguage(page, locale);
        await expect(coreRow.locator('.af-topo-list-meta .af-topo-list-status')).toHaveText(expectedStopped);
        await expect.poll(async () => {
          const spreads = (await measureList(page)).statusSpread;
          return Math.max(...spreads);
        }, { message: `${locale} desktop List status columns stay aligned` }).toBeLessThanOrEqual(1);
      }

      await page.setViewportSize({ width: 390, height: 844 });
      await chooseDeviceLanguage(page, 'de');
      await expect(page.locator('.af-overview .af-topo-list-tier-title').first()).toHaveText('Eingang');
      const phoneDe = await page.evaluate(() => {
        const titles = Array.from(document.querySelectorAll('.af-overview .af-topo-list-tier-title')).map((el) => (el.textContent || '').trim());
        const apiRow = Array.from(document.querySelectorAll('.af-overview .af-topo-list-row')).find((r) => r.textContent?.includes('AetherFlow API'));
        const subtitle = apiRow?.querySelector('.af-topo-list-subtitle') as HTMLElement | null;
        const statuses = Array.from(document.querySelectorAll('.af-overview .af-topo-list-row .af-topo-list-meta .af-topo-list-status'))
          .map((s) => s.getBoundingClientRect().left);
        return {
          titles,
          subtitleScrollW: subtitle ? subtitle.scrollWidth : 0,
          subtitleClientW: subtitle ? subtitle.clientWidth : 0,
          statusSpread: statuses.length ? Math.max(...statuses) - Math.min(...statuses) : 0,
        };
      });
      expect(phoneDe.titles).toEqual(['Eingang', 'Dienste', 'Abhängigkeiten']);
      expect(phoneDe.subtitleScrollW, 'de 390 AetherFlow API subtitle wraps cleanly without truncation').toBeLessThanOrEqual(phoneDe.subtitleClientW + 1);
      expect(phoneDe.statusSpread, 'de 390 phone List status tracks align').toBeLessThanOrEqual(1);
    });
  });
});
