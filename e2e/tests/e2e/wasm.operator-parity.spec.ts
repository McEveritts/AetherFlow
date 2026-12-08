import { expect, test, type Page, type Route } from '@playwright/test';
import { clickAction } from './support/menus';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(value),
  });

const ONE_BY_ONE_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);

const VALID_RESTART_UNIT =
  'aetherflow-self-update-restart-aetherflow-api-1234567890abcdef1234567890abcdef.service';
const FAIL_RESTART_UNIT =
  'aetherflow-self-update-restart-aetherflow-api-abcdef1234567890abcdef1234567890.service';
const TIMEOUT_RESTART_UNIT =
  'aetherflow-self-update-restart-aetherflow-api-fedcba9876543210fedcba9876543210.service';

const mockOperatorServices = async (page: Page) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/auth/services', route =>
    json(route, {
      sonarr: {
        id: 'sonarr',
        name: 'Sonarr',
        slug: 'sonarr',
        status: 'running',
        installed_version: '4.0.0',
        latest_version: '4.0.2',
        update_available: true,
        update_url: 'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.2',
        default_port: 8989,
        active_port: 18989,
        managed_by: 'systemd',
        process: 'sonarr',
        components: [
          { unit: 'sonarr.service', status: 'running', role: 'required' },
          { unit: 'sonarr-worker.service', status: 'running', role: 'worker' },
        ],
      },
      bazarr: {
        id: 'bazarr',
        name: 'Bazarr',
        slug: 'bazarr',
        status: 'stopped',
        default_port: 6767,
        managed_by: 'systemd',
        process: 'bazarr',
        last_job: {
          action: 'install',
          status: 'failed',
          sanitized_summary: 'Dependency checksum mismatch',
        },
      },
    }),
  );
};

const captureServiceControls = async (page: Page) => {
  const calls: Array<{ service: string; action: string }> = [];
  await page.route('**/api/v1/admin/services/*/control', async route => {
    const url = new URL(route.request().url());
    const service = url.pathname.split('/').slice(-2)[0];
    const body = route.request().postDataJSON() as { action: string };
    calls.push({ service, action: body.action });
    await json(route, { message: 'ok' });
  });
  return calls;
};

test.describe('WASM operator parity workflows', () => {
  test('persists core restart receipts across reload and confirms job and readiness before completion', async ({ page }) => {
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });

    const jobUnit = VALID_RESTART_UNIT;
    let statusChecks = 0;
    let readyChecks = 0;
    let jobComplete = false;
    let apiReady = false;

    await page.route('**/api/v1/auth/services', route =>
      json(route, {
        'aetherflow-api': {
          id: 'aetherflow-api',
          name: 'AetherFlow API',
          slug: 'aetherflow-api',
          status: 'running',
          managed_by: 'systemd',
          process: 'aetherflow-api',
        },
      }),
    );

    await page.route('**/api/v1/admin/services/*/control', route =>
      json(route, {
        status: 'accepted',
        service: 'aetherflow-api',
        action: 'restart',
        job_unit: jobUnit,
      }, 202),
    );

    await page.route('**/api/v1/admin/services/restart/status?*', route => {
      statusChecks += 1;
      const url = new URL(route.request().url());
      expect(url.searchParams.get('job_unit')).toBe(jobUnit);
      if (statusChecks === 1) {
        return json(route, { error: 'temporary API loss' }, 503);
      }
      if (!jobComplete) {
        return json(route, {
          job_unit: jobUnit,
          completed: false,
          success: false,
          status: 'running',
          state: 'running',
        });
      }
      return json(route, {
        job_unit: jobUnit,
        completed: true,
        success: true,
        status: 'succeeded',
        state: 'complete',
      });
    });

    await page.route('**/api/v1/auth/ready', route => {
      readyChecks += 1;
      if (!apiReady) {
        return json(route, { service: 'aetherflow-api', status: 'not_ready', database: 'unreachable' }, 503);
      }
      return json(route, { service: 'aetherflow-api', status: 'ready', database: 'ok' });
    });

    await page.goto('/?tab=services');
    await clickAction(page.getByRole('button', { name: 'Restart', exact: true, includeHidden: true }).first());

    await expect(page.getByText(new RegExp(jobUnit))).toBeVisible();
    await page.clock.fastForward('00:02');
    await expect.poll(() => statusChecks).toBeGreaterThanOrEqual(1);

    // Verify receipt was persisted to localStorage and survives reload.
    const savedReceipts = await page.evaluate(() =>
      window.localStorage.getItem('af-core-restart-receipts'),
    );
    expect(savedReceipts).toContain(jobUnit);
    await page.reload();
    await expect(page.getByText(new RegExp(jobUnit))).toBeVisible();

    jobComplete = true;
    await page.clock.fastForward('00:02');
    await expect.poll(() => readyChecks).toBeGreaterThanOrEqual(1);
    await expect(page.getByText(/API readiness confirmed/)).toHaveCount(0);

    apiReady = true;
    await page.clock.fastForward('00:02');
    await expect(page.getByText(/service activation and API readiness confirmed/).first()).toBeVisible();
  });

  test('reports core restart job failure and timeout accurately', async ({ page }) => {
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/auth/services', route =>
      json(route, {
        'aetherflow-api': {
          id: 'aetherflow-api',
          name: 'AetherFlow API',
          slug: 'aetherflow-api',
          status: 'running',
          managed_by: 'systemd',
          process: 'aetherflow-api',
        },
      }),
    );

    let nextUnit = FAIL_RESTART_UNIT;
    await page.route('**/api/v1/admin/services/*/control', route =>
      json(route, { status: 'accepted', service: 'aetherflow-api', action: 'restart', job_unit: nextUnit }, 202),
    );
    await page.route('**/api/v1/admin/services/restart/status?*', route => {
      const unit = new URL(route.request().url()).searchParams.get('job_unit');
      if (unit === FAIL_RESTART_UNIT) {
        return json(route, {
          job_unit: FAIL_RESTART_UNIT,
          completed: true,
          success: false,
          status: 'failed',
          state: 'failed',
          error: 'System update failed; inspect authenticated updater diagnostics',
        });
      }
      return json(route, { job_unit: unit, completed: false, success: false, status: 'running', state: 'running' });
    });

    await page.goto('/?tab=services');
    await clickAction(page.getByRole('button', { name: 'Restart', exact: true, includeHidden: true }).first());
    await expect(page.getByText(FAIL_RESTART_UNIT, { exact: false }).first()).toBeVisible();
    await page.clock.fastForward('00:02');
    await expect(
      page.getByRole('alert').filter({ hasText: /System update failed; inspect authenticated updater diagnostics/ }).first(),
    ).toBeVisible();

    nextUnit = TIMEOUT_RESTART_UNIT;
    await clickAction(page.getByRole('button', { name: 'Restart', exact: true, includeHidden: true }).first());
    await expect(page.getByText(TIMEOUT_RESTART_UNIT, { exact: false }).first()).toBeVisible();
    await page.clock.fastForward('03:05');
    await expect(page.getByRole('alert').filter({ hasText: /restart outcome or readiness could not be confirmed/ }).first()).toBeVisible();
  });

  test('exposes confirmed Tailscale node logout with error handling', async ({ page }) => {
    const unmocked: string[] = [];
    await page.route('**/api/**', route => {
      unmocked.push(route.request().method() + ' ' + new URL(route.request().url()).pathname);
      return json(route, { message: 'Missing Network test fixture' }, 599);
    });
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let logoutCalls = 0;
    let shouldFail = true;

    await page.route('**/api/v1/admin/network/diagnostics?*', route =>
      json(route, { checks: [], logs: '' }),
    );
    await page.route('**/api/v1/admin/ingress/configs', route => json(route, {}));
    await page.route('**/api/v1/admin/services', route => json(route, {}));
    await page.route('**/api/v1/admin/network/status', route =>
      json(route, {
        platform: 'linux',
        runner_available: true,
        checked_at: '2026-11-19T05:00:00Z',
        wireguard: { listen_port: '51820', addresses: [], public_key: 'pk', peers: [] },
        tailscale: {
          state: 'running',
          backend_state: 'Running',
          service_state: 'active',
          tailnet_name: 'example.ts.net',
          magic_dns: true,
          self: { tailscale_ip: '100.64.0.10', dns_name: 'node.example.ts.net' },
          peers: [],
        },
      }),
    );

    await page.route('**/api/v1/admin/network/tailscale/logout', route => {
      logoutCalls += 1;
      if (shouldFail) {
        shouldFail = false;
        return json(route, { message: 'Tailscale runner unavailable' }, 503);
      }
      return json(route, { message: 'Logged out from Tailscale.' });
    });

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    await expect(page.getByRole('button', { name: 'More Tailscale actions', exact: true })).toBeVisible();
    const logoutAction = page.locator('#main-content').getByRole('button', { name: 'Log out', exact: true, includeHidden: true });

    await clickAction(logoutAction);
    const dialog = page.getByRole('dialog', { name: 'Log out Tailscale node?' });
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    expect(logoutCalls).toBe(0);

    await clickAction(logoutAction);
    await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect.poll(() => logoutCalls).toBe(1);
    await expect(page.locator('#main-content').getByRole('alert').filter({ hasText: 'Tailscale runner unavailable' })).toBeVisible();
    await expect(page.locator('.af-toast').filter({ hasText: 'Tailscale runner unavailable' })).toBeVisible();

    await clickAction(logoutAction);
    await dialog.getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect.poll(() => logoutCalls).toBe(2);
    await expect(page.getByText('Logged out from Tailscale.')).toBeVisible();
    expect(unmocked).toEqual([]);
  });

  test('renders scoped streaming artwork only when unambiguous and enforces typed confirmation on demo controls', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let isDemoMode = false;
    const demoActions: string[] = [];
    const artworkRequests: string[] = [];
    const dashboardUrls: string[] = [];

    await page.route('**/api/v1/auth/streaming/artwork/**', route => {
      artworkRequests.push(route.request().url());
      return route.fulfill({
        status: 200,
        contentType: 'image/png',
        body: ONE_BY_ONE_PNG,
      });
    });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
      dashboardUrls.push(route.request().url());
      return json(route, {
        servers: [
          {
            provider: 'jellyfin',
            name: 'Jellyfin A',
            status: isDemoMode ? 'demo' : 'unconfigured',
            serverId: 'srv-1',
          },
          {
            provider: 'emby',
            name: 'Emby A',
            status: 'unconfigured',
            serverId: 'emby-1',
          },
          {
            provider: 'emby',
            name: 'Emby B',
            status: 'unconfigured',
            serverId: 'emby-2',
          },
        ],
        liveSummary: {
          activeStreams: 3,
          directPlayCount: 3,
          directStreamCount: 0,
          transcodeCount: 0,
          totalBandwidthMbps: 12.5,
          isDemoMode,
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-1',
            serverName: 'Jellyfin A',
            itemName: 'Unambiguous Film',
            itemType: 'Movie',
            userName: 'viewer',
            hasArtwork: true,
            artworkItemId: 'item-42',
            playMethod: 'DirectPlay',
            state: 'playing',
            progressPct: 40,
            positionSecs: 600,
            durationSecs: 1500,
          },
          {
            provider: 'emby',
            sessionId: 'sess-2',
            serverName: 'Emby',
            itemName: 'Ambiguous Show',
            itemType: 'Episode',
            userName: 'viewer',
            hasArtwork: true,
            artworkItemId: 'item-99',
            playMethod: 'DirectPlay',
            state: 'playing',
            progressPct: 10,
            positionSecs: 60,
            durationSecs: 600,
          },
          {
            provider: 'emby',
            sessionId: 'sess-3',
            serverId: 'emby-2',
            serverName: 'Emby B',
            itemName: 'Explicit Emby Film',
            itemType: 'Movie',
            userName: 'viewer',
            hasArtwork: true,
            artworkItemId: 'item-100',
            playMethod: 'DirectPlay',
            state: 'playing',
            progressPct: 15,
            positionSecs: 90,
            durationSecs: 600,
          },
        ],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      });
    });

    await page.route('**/api/v1/admin/streaming/demo', async route => {
      const body = route.request().postDataJSON() as { action: string };
      demoActions.push(body.action);
      isDemoMode = body.action === 'seed';
      await json(route, { demoMode: isDemoMode, message: isDemoMode ? 'Loaded' : 'Cleared' });
    });

    await page.goto('/?tab=streaming');
    await expect(page.getByRole('img', { name: 'Unambiguous Film' })).toHaveAttribute(
      'src',
      '/api/v1/auth/streaming/artwork/item-42?provider=jellyfin&serverId=srv-1',
    );
    await expect(page.getByRole('img', { name: 'Artwork unavailable for Ambiguous Show' })).toBeVisible();
    await expect(page.getByRole('img', { name: 'Explicit Emby Film' })).toHaveAttribute(
      'src',
      '/api/v1/auth/streaming/artwork/item-100?provider=emby&serverId=emby-2',
    );
    const summary = page.getByRole('region', { name: 'Live playback summary' });
    await expect(summary.getByTestId('live-summary-active')).toHaveText('3');
    const cards = page.getByTestId('live-session-card');
    await expect(cards).toHaveCount(3);
    const movieCards = cards
      .filter({ has: page.getByTestId('session-user').filter({ hasText: /^viewer$/ }) })
      .filter({ has: page.getByTestId('session-media-type').filter({ hasText: /^Movie$/ }) })
      .filter({ has: page.getByTestId('session-state').filter({ hasText: /^Playing$/ }) });
    await expect(movieCards).toHaveCount(2);
    const episodeCards = cards
      .filter({ has: page.getByTestId('session-user').filter({ hasText: /^viewer$/ }) })
      .filter({ has: page.getByTestId('session-media-type').filter({ hasText: /^Episode$/ }) })
      .filter({ has: page.getByTestId('session-state').filter({ hasText: /^Playing$/ }) });
    await expect(episodeCards).toHaveCount(1);
    // FC3-N2 / FR4C-N8 / OC4-10: unconditionally assert data-media-type alongside Contract 7 hooks.
    await expect(movieCards.first().getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^movie$/i);
    await expect(episodeCards.first().getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^episode$/i);
    const firstProgress = cards.first().getByRole('progressbar');
    await expect(firstProgress).toHaveAttribute('aria-valuemin', '0');
    await expect(firstProgress).toHaveAttribute('aria-valuemax', '100');
    await expect(firstProgress).toHaveAttribute('aria-valuenow', /^40(\.0+)?$/);
    await expect(page.getByText(/·\s*·\s*S\s*E\s*·/)).toHaveCount(0);
    await expect.poll(() => artworkRequests.some(url => url.includes('item-42?provider=jellyfin&serverId=srv-1'))).toBe(true);
    expect(artworkRequests.some(url => url.includes('item-99'))).toBe(false);

    // Filter controls update the dashboard query parameters cleanly (WCAG 2.5.3: visible short label = name, full label = description).
    const methodFilter = page.getByRole('combobox', { name: 'Method', exact: true });
    const mediaFilter = page.getByRole('combobox', { name: 'Media', exact: true });
    await expect(methodFilter).toHaveAccessibleDescription('Play method');
    await expect(mediaFilter).toHaveAccessibleDescription('Media type');
    await methodFilter.selectOption('Transcode');
    await mediaFilter.selectOption('Movie');
    await expect.poll(() => dashboardUrls.some(url => url.includes('playMethod=Transcode') && url.includes('mediaType=Movie'))).toBe(true);

    await page.getByRole('button', { name: 'Load demo telemetry', exact: true }).click();
    const seedModal = page.getByRole('dialog', { name: 'Load streaming demo telemetry?' });
    const confirmSeed = seedModal.getByRole('button', { name: 'Confirm', exact: true });
    await expect(confirmSeed).toBeDisabled();
    await seedModal.getByRole('textbox').fill('SEED');
    await expect(confirmSeed).toBeEnabled();
    await confirmSeed.click();
    await expect.poll(() => demoActions).toEqual(['seed']);

    await page.getByRole('button', { name: 'Clear demo data', exact: true }).click();
    const clearModal = page.getByRole('dialog', { name: 'Clear streaming demo telemetry?' });
    await clearModal.getByRole('textbox').fill('CLEAR');
    await clearModal.getByRole('button', { name: 'Confirm', exact: true }).click();
    await expect.poll(() => demoActions).toEqual(['seed', 'clear']);
  });

  test('blocks DemoTelemetryBanner submission when provider connects, dashboard read fails, or demo mode changes while modal is open', async ({ page }) => {
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    let mode: 'unconfigured' | 'connected_emby' | 'error' | 'demo_already_active' = 'unconfigured';
    let demoPosts = 0;

    await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
      if (mode === 'error') {
        return json(route, { message: 'Telemetry backend unavailable' }, 500);
      }
      return json(route, {
        servers: [
          { provider: 'jellyfin', name: 'Jellyfin', status: mode === 'demo_already_active' ? 'demo' : 'unconfigured', serverId: '' },
          { provider: 'emby', name: 'Emby', status: mode === 'connected_emby' ? 'connected' : 'unconfigured', serverId: 'emby-1' },
        ],
        liveSummary: {
          activeStreams: 0,
          directPlayCount: 0,
          directStreamCount: 0,
          transcodeCount: 0,
          totalBandwidthMbps: 0,
          isDemoMode: mode === 'demo_already_active',
        },
        activeSessions: [],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      });
    });

    await page.route('**/api/v1/admin/streaming/demo', route => {
      demoPosts += 1;
      return json(route, { demoMode: true });
    });

    await page.goto('/?tab=streaming');
    await page.getByRole('button', { name: 'Load demo telemetry', exact: true }).click();
    const modal = page.getByRole('dialog', { name: 'Load streaming demo telemetry?' });
    await modal.getByRole('textbox').fill('SEED');
    const confirm = modal.getByRole('button', { name: 'Confirm', exact: true });
    await expect(confirm).toBeEnabled();

    // 1) A real Emby provider connects while modal is open.
    mode = 'connected_emby';
    await page.clock.fastForward('00:06');
    await expect(modal.getByRole('alert')).toContainText(/live Jellyfin or Emby provider is connected/i);
    await expect(confirm).toBeDisabled();

    // 2) Dashboard read fails while modal is open.
    mode = 'error';
    await page.clock.fastForward('00:06');
    await expect(modal.getByRole('alert')).toContainText(/unavailable or failed to refresh/i);
    await expect(confirm).toBeDisabled();

    // 3) Demo mode flips to active while seed modal is open.
    mode = 'demo_already_active';
    await page.clock.fastForward('00:06');
    await expect(modal.getByRole('alert')).toContainText(/already active/i);
    await expect(confirm).toBeDisabled();

    expect(demoPosts).toBe(0);
  });

  test('retained Marketplace data requires the exact package ID before purge', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const app = {
      id: 'rclone', name: 'Rclone', desc: 'Cloud sync', category: 'Cloud', hits: 0, progress: 0,
      status: 'uninstalled', inventory_known: true, inventory_authenticated: true,
      retained_data_present: true,
    };
    let purgeRequests = 0;
    const jobId = 'purge-retained-fixture';
    const startedAt = '2026-01-01T12:00:00Z';
    await page.route(/\/api\/v1\/(?:public|auth)\/marketplace$/, route =>
      json(route, [purgeRequests === 0 ? app : {
        ...app,
        retained_data_present: false,
        last_job: {
          job_id: jobId, action: 'remove', status: 'completed',
          started_at: startedAt, finished_at: '2026-01-01T12:00:01Z',
        },
      }]),
    );
    await page.route(/\/api\/v1\/admin\/packages\/rclone\/uninstall(?:\?.*)?$/, route => {
      expect(route.request().method()).toBe('POST');
      expect(new URL(route.request().url()).searchParams.get('purge')).toBe('true');
      purgeRequests += 1;
      return json(route, { job_id: jobId, status: 'uninstalling', started_at: startedAt }, 202);
    });

    await page.goto('/?tab=marketplace');
    await expect(page.getByRole('button', { name: 'Install', exact: true })).toBeEnabled();
    const purge = page.getByRole('button', { name: 'Purge retained data', exact: true, includeHidden: true });
    await clickAction(purge);
    const dialog = page.getByRole('dialog', { name: 'Purge retained data for Rclone' });
    const confirm = dialog.getByRole('button', { name: 'Confirm', exact: true });
    await expect(confirm).toBeDisabled();
    const packageId = dialog.getByRole('textbox', { name: 'Package ID to confirm data purge' });
    await packageId.fill('RClone');
    await expect(confirm).toBeDisabled();
    expect(purgeRequests).toBe(0);
    await packageId.fill('rclone');
    await expect(confirm).toBeEnabled();
    await confirm.click();
    await expect.poll(() => purgeRequests).toBe(1);
    await expect(purge).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Install', exact: true })).toBeEnabled();
  });

  test('never fabricates baseDomain Open app links for headless or loopback-only services in Services and Marketplace', async ({ page, baseURL }) => {
    const localOrigin = baseURL ?? 'http://127.0.0.1:18763';
    const localHost = new URL(localOrigin).hostname;

    await page.route('https://panel.example.com/**', async route => {
      const target = new URL(route.request().url());
      if (target.pathname.startsWith('/api/')) {
        return route.fallback();
      }
      // Start a new asset request so Firefox uses the fixture server's Host header.
      const response = await page.request.get(new URL(target.pathname + target.search, localOrigin).href);
      return route.fulfill({ response });
    });

    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route(/\/api(\/v1)?(\/(auth|admin))?\/settings/, route =>
      json(route, {
        baseDomain: 'apps.example.com',
        language: 'en',
        timezone: 'UTC',
        setupCompleted: true,
      }),
    );

    await page.route('**/api/v1/auth/services', route =>
      json(route, {
        fail2ban: {
          id: 'fail2ban',
          name: 'Fail2Ban',
          slug: 'fail2ban',
          status: 'running',
          default_port: 0,
          managed_by: 'systemd',
          process: 'fail2ban',
        },
        'aetherflow-runner': {
          id: 'aetherflow-runner',
          name: 'AetherFlow Runner',
          slug: 'aetherflow-runner',
          status: 'running',
          default_port: 0,
          managed_by: 'systemd',
          process: 'aetherflow-runner',
        },
        rutorrent: {
          id: 'rutorrent',
          name: 'ruTorrent',
          slug: 'rutorrent',
          status: 'running',
          default_port: 8087,
          active_port: 8087,
          bind_scope: 'loopback',
          external_access_enabled: false,
          managed_by: 'systemd',
          process: 'rutorrent',
        },
        sonarr: {
          id: 'sonarr',
          name: 'Sonarr',
          slug: 'sonarr',
          status: 'running',
          default_port: 8989,
          active_port: 8989,
          external_access_enabled: true,
          public_domain: 'sonarr.apps.example.com',
          tls_enabled: true,
          managed_by: 'systemd',
          process: 'sonarr',
        },
      }),
    );

    await page.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace/, route =>
      json(route, [
        {
          id: 'fail2ban',
          name: 'Fail2Ban',
          desc: 'Intrusion prevention daemon.',
          category: 'Monitoring & security',
          status: 'installed',
          default_port: 0,
          inventory_known: true,
          inventory_authenticated: true,
        },
        {
          id: 'rutorrent',
          name: 'ruTorrent',
          desc: 'Loopback torrent UI.',
          category: 'Download clients',
          status: 'installed',
          default_port: 8087,
          active_port: 8087,
          bind_scope: 'loopback',
          external_access_enabled: false,
          inventory_known: true,
          inventory_authenticated: true,
        },
        {
          id: 'sonarr',
          name: 'Sonarr',
          desc: 'TV automation.',
          category: 'Arr stack',
          status: 'installed',
          default_port: 8989,
          active_port: 8989,
          external_access_enabled: true,
          public_domain: 'sonarr.apps.example.com',
          tls_enabled: true,
          inventory_known: true,
          inventory_authenticated: true,
        },
      ]),
    );

    // Local loopback origin: headless services have no Open app link, loopback-only ruTorrent opens locally, and Sonarr uses baseDomain.
    await page.goto('/?tab=services');
    await expect(page.getByRole('link', { name: 'Open app' })).toHaveCount(2);
    await expect(page.locator('article').filter({ hasText: 'Fail2Ban' }).getByRole('link', { name: 'Open app' })).toHaveCount(0);
    await expect(page.locator('article').filter({ hasText: 'AetherFlow Runner' }).getByRole('link', { name: 'Open app' })).toHaveCount(0);
    await expect(page.locator('article').filter({ hasText: 'ruTorrent' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', `http://${localHost}:8087`);
    await expect(page.locator('article').filter({ hasText: 'Sonarr' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', 'https://sonarr.apps.example.com');

    await page.goto('/?tab=marketplace');
    await expect(page.getByRole('link', { name: 'Open app' })).toHaveCount(2);
    await expect(page.locator('article').filter({ hasText: 'Fail2Ban' }).getByRole('link', { name: 'Open app' })).toHaveCount(0);
    await expect(page.locator('article').filter({ hasText: 'ruTorrent' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', `http://${localHost}:8087`);
    await expect(page.locator('article').filter({ hasText: 'Sonarr' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', 'https://sonarr.apps.example.com');

    // Remote origin: loopback-only ruTorrent must NOT open remotely or fabricate https://rutorrent.apps.example.com.
    await page.goto('https://panel.example.com/?tab=services');
    await expect(page.getByRole('heading', { name: 'Sonarr', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('link', { name: 'Open app' })).toHaveCount(1);
    await expect(page.locator('article').filter({ hasText: 'ruTorrent' }).getByRole('link', { name: 'Open app' })).toHaveCount(0);
    await expect(page.locator('article').filter({ hasText: 'Sonarr' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', 'https://sonarr.apps.example.com');

    await page.goto('https://panel.example.com/?tab=marketplace');
    await expect(page.getByRole('heading', { name: 'Sonarr', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('link', { name: 'Open app' })).toHaveCount(1);
    await expect(page.locator('article').filter({ hasText: 'ruTorrent' }).getByRole('link', { name: 'Open app' })).toHaveCount(0);
    await expect(page.locator('article').filter({ hasText: 'Sonarr' }).getByRole('link', { name: 'Open app' })).toHaveAttribute('href', 'https://sonarr.apps.example.com');
  });

  test('launches direct and ticket-protected public apps without cross-realm popup closure', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route(/\/api(\/v1)?(\/(auth|admin))?\/settings/, route =>
      json(route, {
        baseDomain: 'apps.example.com',
        language: 'en',
        timezone: 'UTC',
        setupCompleted: true,
      }),
    );

    await page.route('**/api/v1/auth/services', route =>
      json(route, {
        librespeed: {
          id: 'librespeed',
          name: 'LibreSpeed',
          slug: 'librespeed',
          status: 'running',
          default_port: 8980,
          active_port: 8980,
          external_access_enabled: true,
          public_domain: 'librespeed.apps.example.com',
          tls_enabled: true,
          managed_by: 'systemd',
          process: 'librespeed',
        },
        netdata: {
          id: 'netdata',
          name: 'Netdata',
          slug: 'netdata',
          status: 'running',
          default_port: 19999,
          active_port: 19999,
          external_access_enabled: true,
          public_domain: 'netdata.apps.example.com',
          tls_enabled: true,
          managed_by: 'systemd',
          process: 'netdata',
        },
      }),
    );

    const launchPayloads: Array<{ app?: string; destination?: string }> = [];
    await page.route('**/api/v1/admin/apps/launch', async route => {
      const payload = route.request().postDataJSON() as { app?: string; destination?: string };
      launchPayloads.push(payload);
      if (payload.app === 'netdata') {
        return json(route, { ticket: 'launch-ticket-123' });
      }
      return json(route, {});
    });

    let directReferer: string | undefined = 'unset';
    await page.context().route('https://librespeed.apps.example.com/**', async route => {
      directReferer = route.request().headers()['referer'];
      await route.fulfill({
        status: 200,
        contentType: 'text/html',
        body: '<!doctype html><html><body><h1>LibreSpeed Ready</h1></body></html>',
      });
    });

    let exchangeMethod = '';
    let exchangeBody = '';
    await page.context().route('https://netdata.apps.example.com/.well-known/aetherflow/app-launch', async route => {
      exchangeMethod = route.request().method();
      exchangeBody = route.request().postData() ?? '';
      await route.fulfill({
        status: 200,
        contentType: 'text/html',
        body: '<!doctype html><html><body><h1>Netdata Exchanged</h1></body></html>',
      });
    });

    await page.goto('/?tab=services');
    await expect(page.getByRole('heading', { name: 'LibreSpeed', exact: true })).toBeVisible({ timeout: 15_000 });

    const directPopupPromise = page.waitForEvent('popup');
    await page.locator('article').filter({ hasText: 'LibreSpeed' }).getByRole('link', { name: 'Open app' }).click();
    const directPopup = await directPopupPromise;
    await expect(directPopup.getByRole('heading', { name: 'LibreSpeed Ready' })).toBeVisible({ timeout: 10_000 });
    expect(directPopup.isClosed()).toBe(false);
    expect(directPopup.url()).toBe('https://librespeed.apps.example.com/');
    expect(directReferer).toBeUndefined();
    expect(await directPopup.evaluate(() => window.opener === null)).toBe(true);
    await directPopup.close();

    const ticketPopupPromise = page.waitForEvent('popup');
    await page.locator('article').filter({ hasText: 'Netdata' }).getByRole('link', { name: 'Open app' }).click();
    const ticketPopup = await ticketPopupPromise;
    await expect(ticketPopup.getByRole('heading', { name: 'Netdata Exchanged' })).toBeVisible({ timeout: 10_000 });
    expect(ticketPopup.isClosed()).toBe(false);
    expect(exchangeMethod).toBe('POST');
    expect(exchangeBody).toBe('ticket=launch-ticket-123');
    expect(await ticketPopup.evaluate(() => window.opener === null)).toBe(true);
    await ticketPopup.close();

    expect(launchPayloads).toEqual([
      { app: 'librespeed', destination: 'https://librespeed.apps.example.com' },
      { app: 'netdata', destination: 'https://netdata.apps.example.com' },
    ]);
    await expect(page.getByText('Unable to open application')).toHaveCount(0);
  });

  test('checks for service updates and requests the displayed target version', async ({ page }) => {
    await mockOperatorServices(page);
    const updatePayloads: unknown[] = [];

    await page.route('**/api/v1/admin/packages/updates/check', route =>
      json(route, { updates_available: 1, updates: [{ package_id: 'sonarr', update_available: true }] }),
    );
    await page.route('**/api/v1/admin/packages/sonarr/update', async route => {
      updatePayloads.push(route.request().postDataJSON());
      await json(route, { status: 'accepted', job_id: 'job-upd-1' }, 202);
    });
    await page.goto('/?tab=services');
    await expect(page.getByText('def :8989')).toBeVisible();
    await expect(page.getByRole('link', { name: 'Release notes for v4.0.2' })).toHaveAttribute(
      'href',
      'https://github.com/Sonarr/Sonarr/releases/tag/v4.0.2',
    );

    await page.getByRole('button', { name: 'Check updates', exact: true }).click();
    await expect(page.locator('.af-toast').filter({ hasText: '1 application updates available.' })).toBeVisible();

    await page.getByRole('button', { name: 'Update Sonarr', exact: true }).click();
    await expect.poll(() => updatePayloads).toEqual([{ expected_target_version: '4.0.2' }]);
  });

  test('requires confirmation before stopping a service', async ({ page }) => {
    await mockOperatorServices(page);
    const controlCalls = await captureServiceControls(page);
    await page.goto('/?tab=services');

    const sonarrStop = page.locator('article', { hasText: 'Sonarr' }).getByRole('button', { name: 'Stop', exact: true, includeHidden: true });
    await clickAction(sonarrStop);
    const stopDialog = page.getByRole('dialog', { name: 'Stop Sonarr?' });
    await expect(stopDialog).toBeVisible();
    await stopDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(page.getByRole('button', { name: 'More actions for Sonarr' })).toBeFocused();
    expect(controlCalls).toHaveLength(0);

    await clickAction(sonarrStop);
    await page.getByRole('dialog', { name: 'Stop Sonarr?' }).getByRole('button', { name: 'Stop Sonarr', exact: true }).click();
    await expect.poll(() => controlCalls).toContainEqual({ service: 'sonarr', action: 'stop' });
  });

  test('requires confirmation to start a service after a failed install', async ({ page }) => {
    await mockOperatorServices(page);
    const controlCalls = await captureServiceControls(page);
    await page.goto('/?tab=services');
    await expect(page.getByText('Dependency checksum mismatch')).toBeVisible();

    await clickAction(page.locator('article', { hasText: 'Bazarr' }).getByRole('button', { name: 'Start', exact: true, includeHidden: true }));
    const startGuard = page.getByRole('dialog', { name: 'Start Bazarr after failed install?' });
    await expect(startGuard).toBeVisible();
    await startGuard.getByRole('button', { name: 'Start Bazarr', exact: true }).click();
    await expect.poll(() => controlCalls).toContainEqual({ service: 'bazarr', action: 'start' });
  });

  test('opens component logs and reviews a FlowAI Auto-Debug proposal', async ({ page }) => {
    await mockOperatorServices(page);
    const aiSupportBodies: unknown[] = [];

    await page.route('**/api/v1/admin/logs?*', route =>
      json(route, {
        logs: [
          { timestamp: '2026-11-19T06:00:00Z', level: 'ERROR', message: 'Database locked in sonarr-worker' },
        ],
      }),
    );
    await page.route('**/api/v1/auth/ai/support', async route => {
      aiSupportBodies.push(route.request().postDataJSON());
      await json(route, {
        reply: 'SQLite WAL lock contention detected.',
        proposed_action: {
          title: 'Restart sonarr-worker.service',
          description: 'Recycle worker unit to clear lock.',
        },
      });
    });

    await page.goto('/?tab=services');
    await clickAction(page.locator('article', { hasText: 'Sonarr' }).locator('.af-menu').getByRole('button', { name: 'Logs', exact: true, includeHidden: true }));
    const logsModal = page.getByRole('dialog', { name: 'Service logs' });
    await expect(logsModal).toBeVisible();
    await logsModal.getByLabel('Journal unit').selectOption('sonarr-worker.service');
    await expect(logsModal.getByLabel('Journal unit')).toHaveValue('sonarr-worker.service');
    await logsModal.getByRole('button', { name: 'AI auto-debug', exact: true }).click();
    await expect.poll(() => aiSupportBodies.length).toBe(1);
    expect(aiSupportBodies[0]).toMatchObject({ context_mode: 'logs' });
    await expect(logsModal.getByText('SQLite WAL lock contention detected.')).toBeVisible();
    await logsModal.getByRole('button', { name: 'Review proposed remediation', exact: true }).click();
    const remediationDialog = page.getByRole('dialog', { name: 'Remediation proposed' });
    await expect(remediationDialog).toBeVisible();
    await remediationDialog.getByRole('button', { name: 'Acknowledge', exact: true }).click();
  });

  test('provides structured policy and user-link controls in Streaming History administration', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const policyUpdates: unknown[] = [];
    const linkDeletes: unknown[] = [];

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [{ provider: 'jellyfin', name: 'Jellyfin', status: 'connected', serverId: 'srv-1' }],
        liveSummary: { activeStreams: 0, isDemoMode: false },
        activeSessions: [],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );
    await page.route('**/api/v1/admin/streaming/imports/status', route =>
      json(route, { maxBatchEvents: 500, checkpoints: [], capabilities: [] }),
    );
    await page.route('**/api/v1/admin/streaming/policies', async route => {
      if (route.request().method() === 'PUT') {
        policyUpdates.push(route.request().postDataJSON());
        return json(route, { ok: true });
      }
      return json(route, {
        minimumWatchSecs: 30,
        reconnectWindowSecs: 120,
        excludedUsers: [],
        excludedLibraries: [],
      });
    });
    await page.route('**/api/v1/admin/streaming/user-links', async route => {
      if (route.request().method() === 'DELETE') {
        linkDeletes.push(route.request().postDataJSON());
        return json(route, { links: [] });
      }
      return json(route, {
        links: [
          { afUserId: 2, afUsername: 'alice', provider: 'jellyfin', serverId: 'srv-1', providerUserId: 'jf-u2' },
        ],
      });
    });

    await page.goto('/?tab=streaming');
    await page.getByRole('tab', { name: 'Administration', exact: true }).click();

    await page.getByText('Tracking policy and exclusions', { exact: true }).click();
    await page.getByLabel('Minimum watch (secs)').fill('60');
    await page.getByRole('button', { name: 'Save tracking policy', exact: true }).click();
    const policyReview = page.getByRole('dialog', { name: 'Review exact administrative request' });
    await policyReview.getByRole('button', { name: 'Apply reviewed change', exact: true }).click();
    await expect.poll(() => policyUpdates).toEqual([
      { minimumWatchSecs: 60, reconnectWindowSecs: 120, excludedUsers: [], excludedLibraries: [] },
    ]);

    await page.getByText('Explicit provider user bindings', { exact: true }).click();
    await expect(page.getByText('#2 (alice)')).toBeVisible();
    // R5 R4.8: the Provider cell shows the display label; the DELETE payload keeps the API id below.
    const aliceRow = page.getByRole('row').filter({ hasText: '#2 (alice)' });
    await expect(aliceRow.locator('td').nth(1)).toHaveText('Jellyfin');
    await page.getByRole('button', { name: 'Delete binding for #2 (alice)' }).click();
    await page.getByRole('dialog', { name: 'Review exact administrative request' })
      .getByRole('button', { name: 'Apply reviewed change', exact: true })
      .click();
    await expect.poll(() => linkDeletes).toEqual([
      { afUserId: 2, provider: 'jellyfin', serverId: 'srv-1', providerUserId: 'jf-u2' },
    ]);
  });

  test('hides Device ID and IP address in Playback details drawer for non-admins while keeping device name visible', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, userRole: 'user' });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
        liveSummary: {
          activeStreams: 1,
          directPlayCount: 1,
          directStreamCount: 0,
          transcodeCount: 0,
          totalBandwidthMbps: 12.4,
          lanStreams: 1,
          wanStreams: 0,
          isDemoMode: false,
          updatedAt: '2026-11-19T05:00:00Z',
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-nonadmin',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'viewer',
            clientName: 'Roku',
            deviceName: '100012587 (G000X)',
            deviceId: 'px9-secret-device-id',
            ipAddress: '198.51.100.89',
            isLan: true,
            itemName: 'Signal Lost',
            itemType: 'Movie',
            playMethod: 'DirectPlay',
            state: 'playing',
            progressPct: 35,
            positionSecs: 1050,
            durationSecs: 3000,
            bandwidthMbps: '12.4',
            startedAt: '2026-11-19T04:40:00Z',
            startedAtObserved: true,
            supportsMediaControl: true,
            canSendMessage: true,
          },
        ],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );

    await page.goto('/?tab=streaming');

    // Contract 14: device NAME stays visible to non-admins on the card and in the drawer,
    // while Device ID and IP address rows are admin-only in the drawer.
    const card = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' }).first();
    await expect(card).toContainText('100012587 (G000X)');
    await card.getByRole('button', { name: /Playback details/i }).click();

    const dialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(dialog).toBeVisible();
    // r5 D14: scope visible facts to the groups; an unscoped `dl dd` also matches the hidden
    // facts inside the collapsed "Full playback metadata". The device name is the Device fact.
    const nonAdminDeviceFact = dialog.locator('.af-st-drawer-groups dl > div').filter({
      has: page.locator('dt', { hasText: /^Device$/ }),
    });
    await expect(nonAdminDeviceFact.locator('dd')).toHaveText('100012587 (G000X)');
    await expect(dialog.locator('.af-st-drawer-groups dl dd').filter({ hasText: '100012587 (G000X)' }).first()).toBeVisible();
    // Count-0 checks stay unscoped on purpose: they also cover the hidden metadata facts.
    await expect(dialog.locator('dl dt').filter({ hasText: /^Device ID$/ })).toHaveCount(0);
    await expect(dialog.locator('dl dd').filter({ hasText: 'px9-secret-device-id' })).toHaveCount(0);
    await expect(dialog.locator('dl dt').filter({ hasText: /^IP address$/ })).toHaveCount(0);
    await expect(dialog.locator('dl dd').filter({ hasText: '198.51.100.89' })).toHaveCount(0);
    await expect(dialog.getByRole('button', { name: 'Pause', exact: true })).toHaveCount(0);

    // OC6-8 / NC6-7: expand "Full playback metadata" and verify the raw JSON <pre>
    // keeps non-sensitive fields while redacting ipAddress and deviceId for non-admins.
    const metadataDetails = dialog.locator('details').filter({ hasText: 'Full playback metadata' });
    await metadataDetails.locator('summary').click();
    await expect(metadataDetails).toHaveAttribute('open', '');
    const metadataPre = metadataDetails.locator('pre');
    await expect(metadataPre).toBeVisible();
    await expect(metadataPre).toContainText('100012587 (G000X)');
    await expect(metadataPre).not.toContainText('ipAddress');
    await expect(metadataPre).not.toContainText('deviceId');
    await expect(metadataPre).not.toContainText('px9-secret-device-id');
    await expect(metadataPre).not.toContainText('198.51.100.89');
  });

});
