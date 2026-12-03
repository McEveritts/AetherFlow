import { expect, test } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, openSettings } from './support/settings';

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
  await page.getByRole('button', { name: 'Analyze bandwidth', exact: true }).click();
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

  // Verify legend items.
  const legend = page.locator('.af-topo-legend');
  for (const label of ['Active', 'Standby', 'Exceptions', 'Link', 'Two-way']) {
    await expect(legend.getByText(label, { exact: true })).toBeVisible();
  }

  // Verify search filter highlights matching services and dims others.
  const searchInput = page.getByRole('searchbox', { name: 'Find a service', exact: true });
  await searchInput.fill('Isolated');
  await expect(isolatedNode).toHaveClass(/af-topo-node-matched/);
  await expect(gatewayNode).toHaveClass(/af-topo-node-dimmed/);
  await page.getByRole('button', { name: 'Clear search', exact: true }).click();
  await expect(graph.locator('.af-topo-node-dimmed')).toHaveCount(0);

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

test('wraps a 40-service topology into a legible landscape grid with status filters and hover pills', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 960 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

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

  await page.route(/\/api(\/v1)?(\/auth)?\/services$/, route => route.fulfill({ json: serviceMap }));
  await page.route('**/api/v1/auth/system/topology', route => route.fulfill({ json: { nodes, links } }));

  await page.goto('/?tab=overview');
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
  await expect(page.getByRole('heading', { name: /GPU Accelerators/i })).toHaveCount(0);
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

  await page.getByTestId('storage-partition-filter').selectOption('/mnt/media');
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
