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

  test('shows personal storage quota to ordinary users in Profile without admin tabs', async ({ page }) => {
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      userRole: 'user',
    });

    await page.route('**/api/v1/auth/user/quota', route =>
      json(route, {
        user_id: 2,
        username: 'alice',
        quota_bytes: 10 * 1024 * 1024 * 1024,
        used_bytes: 2 * 1024 * 1024 * 1024,
        available_bytes: 8 * 1024 * 1024 * 1024,
        usage_pct: 20.0,
        configured: true,
        status: 'active',
        source: 'runner',
        updated_at: '2026-11-19T05:00:00Z',
        usedGB: 2.0,
        totalGB: 10.0,
        percentage: 20.0,
      }),
    );

    await page.goto('/?tab=settings');
    await page.getByRole('tab', { name: 'Security & 2FA', exact: true }).click();
    const region = page.getByRole('region', { name: 'Account storage quota' });
    await expect(region).toBeVisible();
    await expect(region).toContainText('2.0 GiB used');
    await expect(region).toContainText('10.0 GiB');
    await expect(region.getByRole('progressbar', { name: 'Storage quota used' })).toHaveAttribute('aria-valuenow', '20');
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

  test('syncs Jellyfin summaries with a different import server selected', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const syncRequests: string[] = [];

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [
          { provider: 'jellyfin', name: 'Jellyfin', status: 'connected', serverId: 'srv-jf' },
          { provider: 'emby', name: 'Emby', status: 'connected', serverId: 'srv-emby' },
        ],
        liveSummary: { activeStreams: 0, isDemoMode: false },
        activeSessions: [],
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );
    await page.route('**/api/v1/admin/streaming/imports/status', route =>
      json(route, { maxBatchEvents: 500, checkpoints: [], capabilities: [] }),
    );
    await page.route('**/api/v1/admin/streaming/servers/*/sync', route => {
      syncRequests.push(new URL(route.request().url()).pathname);
      return json(route, { imported: 2, complete: true });
    });

    await page.goto('/?tab=streaming');
    await page.getByRole('tab', { name: 'Administration', exact: true }).click();
    await page.getByText('Jellystat / Tautulli / JSON event import', { exact: true }).click();
    const importServer = page.getByLabel('Bind to verified server');
    await importServer.selectOption('emby:srv-emby');
    await page.getByRole('button', { name: 'Sync Jellyfin item summaries & metadata' }).click();

    await expect(page.getByText(/Synchronized 2 item summaries/)).toBeVisible();
    expect(syncRequests).toEqual(['/api/v1/admin/streaming/servers/jellyfin/sync']);
    await expect(importServer).toHaveValue('emby:srv-emby');
  });

  test('renders Audit KPI counters and contextual pending_action / service log drilldowns', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/admin/audit-log?*', route =>
      json(route, {
        total: 3,
        entries: [
          {
            id: 1,
            username: 'admin',
            action: 'action_approve',
            target_type: 'pending_action',
            target_id: '77',
            detail: 'Approved action 77',
            ip_address: '127.0.0.1',
            severity: 'info',
            created_at: '2026-11-19T05:00:00Z',
          },
          {
            id: 2,
            username: 'flowai',
            action: 'ai_action_proposed',
            target_type: 'pending_action',
            target_id: '78',
            detail: 'AI proposal 78',
            ip_address: '127.0.0.1',
            severity: 'warning',
            created_at: '2026-11-19T05:01:00Z',
          },
          {
            id: 3,
            username: 'admin',
            action: 'service_restart',
            target_type: 'service',
            target_id: 'sonarr',
            detail: 'Restarted sonarr',
            ip_address: '127.0.0.1',
            severity: 'info',
            created_at: '2026-11-19T05:02:00Z',
          },
        ],
      }),
    );
    await page.route('**/api/v1/admin/actions/77', route =>
      json(route, { id: 77, action: 'restart:sonarr', risk_level: 'medium', status: 'executed' }),
    );
    await page.route('**/api/v1/admin/logs?*', route =>
      json(route, {
        logs: [{ timestamp: '2026-11-19T05:02:01Z', level: 'INFO', message: 'Sonarr started cleanly' }],
      }),
    );

    await page.goto('/?tab=audit');
    const summary = page.getByRole('region', { name: 'Audit summary' });
    await expect(summary).toContainText('Server events');
    await expect(summary).toContainText('3');
    await expect(summary).toContainText('Operator approvals');
    await expect(summary).toContainText('AI proposed');
    await expect(summary).toContainText('System & auth');

    await page.getByRole('row', { name: /Approved action 77/ }).click();
    const auditDrawer = page.getByRole('dialog', { name: 'Audit event details' });
    await expect(auditDrawer.getByText('Linked approval action')).toBeVisible();
    await expect(auditDrawer.getByText('restart:sonarr')).toBeVisible();
    await auditDrawer.getByRole('button', { name: 'Close dialog', exact: true }).click();

    await page.getByRole('row', { name: /Restarted sonarr/ }).click();
    await auditDrawer.getByRole('button', { name: 'Open service logs', exact: true }).click();
    const logsModal = page.getByRole('dialog', { name: 'Service logs' });
    await expect(logsModal).toBeVisible();
    await expect(logsModal.getByText('Sonarr started cleanly')).toBeVisible();
  });

  test('deep-links Services and Marketplace External access shortcuts to targeted Network ingress rows', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/auth/services', route =>
      json(route, {
        'aetherflow-api': {
          id: 'aetherflow-api',
          name: 'AetherFlow API',
          slug: 'aetherflow-api',
          status: 'running',
          managed_by: 'systemd',
          default_port: 8080,
          active_port: 8080,
        },
        fail2ban: {
          id: 'fail2ban',
          name: 'Fail2Ban',
          slug: 'fail2ban',
          status: 'running',
          managed_by: 'systemd',
          default_port: 0,
        },
        sonarr: {
          id: 'sonarr',
          name: 'Sonarr',
          slug: 'sonarr',
          status: 'running',
          managed_by: 'systemd',
          default_port: 8989,
          active_port: 8989,
        },
        radarr: {
          id: 'radarr',
          name: 'Radarr',
          slug: 'radarr',
          status: 'running',
          managed_by: 'systemd',
          default_port: 7878,
          active_port: 7878,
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
        {
          id: 'radarr',
          name: 'Radarr',
          desc: 'Movie automation.',
          category: 'Arr stack',
          status: 'installed',
          default_port: 7878,
          active_port: 7878,
          inventory_known: true,
          inventory_authenticated: true,
        },
      ]),
    );

    await page.route('**/api/v1/admin/network/status', route =>
      json(route, { platform: 'linux', interfaces: [], wireguard: { available: false }, tailscale: { installed: false } }),
    );
    await page.route('**/api/v1/admin/services', route =>
      json(route, { services: [{ id: 'apache2', name: 'apache2', status: 'running' }] }),
    );
    await page.route('**/api/v1/admin/ingress/configs', route =>
      json(route, {
        configs: [
          { appName: 'sonarr', listenPort: 8989, externalAccessEnabled: true, publicDomain: 'sonarr.example.com', tlsEnabled: true },
          { appName: 'radarr', listenPort: 7878, externalAccessEnabled: false, publicDomain: '', tlsEnabled: false },
        ],
      }),
    );

    await page.goto('/?tab=services');
    await expect(page.getByRole('button', { name: 'External access', exact: true, includeHidden: true })).toHaveCount(2);
    await clickAction(page.locator('article').filter({ hasText: 'Sonarr' }).getByRole('button', { name: 'External access', exact: true, includeHidden: true }));

    await expect(page.getByRole('tab', { name: 'External access', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByText('Focused application: sonarr')).toBeVisible();
    const ingressTable = page.getByRole('table', { name: 'Application external access' });
    await expect(ingressTable.getByRole('heading', { name: 'sonarr' })).toBeVisible();
    await expect(ingressTable.getByRole('heading', { name: 'radarr' })).toHaveCount(0);

    await page.getByRole('button', { name: 'Show all applications', exact: true }).click();
    await expect(ingressTable.getByRole('heading', { name: 'radarr' })).toBeVisible();

    await page.goto('/?tab=marketplace');
    await expect(page.getByRole('button', { name: 'External access', exact: true, includeHidden: true })).toHaveCount(2);
    await clickAction(page.locator('article').filter({ hasText: 'Radarr' }).getByRole('button', { name: 'External access', exact: true, includeHidden: true }));

    await expect(page.getByRole('tab', { name: 'External access', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByText('Focused application: radarr')).toBeVisible();
    await expect(ingressTable.getByRole('heading', { name: 'radarr' })).toBeVisible();
    await expect(ingressTable.getByRole('heading', { name: 'sonarr' })).toHaveCount(0);
  });

  test('renders Streaming distribution charts and updates analytics when Play method and Media type filters change', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const dashboardUrls: string[] = [];

    await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
      const url = new URL(route.request().url());
      dashboardUrls.push(url.search);
      const playMethod = url.searchParams.get('playMethod') ?? 'all';
      const mediaType = url.searchParams.get('mediaType') ?? 'all';
      const filtered = playMethod === 'Transcode' && mediaType === 'Movie';
      return json(route, {
        servers: [{ provider: 'jellyfin', name: 'Jellyfin A', status: 'connected', serverId: 'srv-1' }],
        liveSummary: {
          activeStreams: 1,
          directPlayCount: 1,
          directStreamCount: 0,
          transcodeCount: 0,
          totalBandwidthMbps: 10.0,
          isDemoMode: false,
        },
        activeSessions: [],
        analytics: filtered
          ? {
              windowDays: 30,
              totalPlays: 4,
              totalWatchTimeSecs: 7200,
              totalDataUsedBytes: 4294967296,
              uniqueUsers: 1,
              uniqueTitles: 2,
              avgCompletionPct: 88.0,
              peakBandwidthMbps: 18.4,
              streamTypes: {
                directPlayCount: 0,
                directPlayPct: 0.0,
                directStreamCount: 0,
                directStreamPct: 0.0,
                transcodeCount: 4,
                transcodePct: 100.0,
              },
              mediaTypeBreakdown: [{ label: 'Movie', count: 4, pct: 100.0, watchTimeSecs: 7200, dataUsedBytes: 4294967296 }],
              resolutionBreakdown: [{ label: '1080p', count: 4, pct: 100.0, watchTimeSecs: 7200, dataUsedBytes: 4294967296 }],
              codecBreakdown: [{ label: 'h264', count: 4, pct: 100.0, watchTimeSecs: 7200, dataUsedBytes: 4294967296 }],
              timeSeriesGranularity: 'daily',
              timeSeries: [
                { date: '2026-11-18', plays: 4, watchTimeSecs: 7200, dataUsedBytes: 4294967296, peakBandwidthMbps: 18.4, directPlayCount: 0, directStreamCount: 0, transcodeCount: 4 },
              ],
              topUsers: [
                { userId: 'u2', userName: 'bob', provider: 'jellyfin', totalPlays: 4, totalWatchSecs: 7200, totalDataBytes: 4294967296 },
              ],
              topTitles: [
                { itemId: 'm2', itemName: 'Arrival', videoResolution: '1080p', videoCodec: 'h264', totalPlays: 4, totalDataBytes: 4294967296 },
              ],
              recentHistory: [],
              historicalEstimates: [],
            }
          : {
              windowDays: 30,
              totalPlays: 12,
              totalWatchTimeSecs: 14400,
              totalDataUsedBytes: 8589934592,
              uniqueUsers: 2,
              uniqueTitles: 4,
              avgCompletionPct: 91.5,
              peakBandwidthMbps: 34.2,
              streamTypes: {
                directPlayCount: 7,
                directPlayPct: 58.3,
                directStreamCount: 2,
                directStreamPct: 16.7,
                transcodeCount: 3,
                transcodePct: 25.0,
              },
              mediaTypeBreakdown: [
                { label: 'Movie', count: 8, pct: 66.7, watchTimeSecs: 10800, dataUsedBytes: 6442450944 },
                { label: 'Episode', count: 4, pct: 33.3, watchTimeSecs: 3600, dataUsedBytes: 2147483648 },
              ],
              resolutionBreakdown: [
                { label: '2160p', count: 8, pct: 66.7, watchTimeSecs: 10800, dataUsedBytes: 6442450944 },
              ],
              codecBreakdown: [
                { label: 'hevc', count: 8, pct: 66.7, watchTimeSecs: 10800, dataUsedBytes: 6442450944 },
              ],
              timeSeriesGranularity: 'daily',
              timeSeries: [
                { date: '2026-11-17', plays: 5, watchTimeSecs: 5400, dataUsedBytes: 3221225472, peakBandwidthMbps: 22.0, directPlayCount: 3, directStreamCount: 1, transcodeCount: 1 },
                { date: '2026-11-18', plays: 7, watchTimeSecs: 9000, dataUsedBytes: 5368709120, peakBandwidthMbps: 34.2, directPlayCount: 4, directStreamCount: 1, transcodeCount: 2 },
              ],
              topUsers: [
                { userId: 'u1', userName: 'alice', provider: 'jellyfin', totalPlays: 8, totalWatchSecs: 10800, totalDataBytes: 6442450944 },
              ],
              topTitles: [
                { itemId: 'm1', itemName: 'Blade Runner 2049', videoResolution: '2160p', videoCodec: 'hevc', totalPlays: 6, totalDataBytes: 5368709120 },
              ],
              recentHistory: [],
              historicalEstimates: [],
            },
      });
    });

    await page.goto('/?tab=streaming');
    await expect(page.getByText('Distribution & trends')).toBeVisible();
    const methodRegion = page.getByRole('region', { name: 'Playback method breakdown' });
    await expect(methodRegion).toContainText(/Direct play\s+7\s*·\s*58\.3%/);
    await expect(methodRegion.getByRole('img', { name: 'Playback method breakdown' })).toBeVisible();
    const formatRegion = page.getByRole('region', { name: 'Media format distribution' });
    await expect(formatRegion).toContainText('Movie');
    await expect(formatRegion.getByRole('progressbar', { name: 'Movie' })).toHaveAttribute('value', '66.7');
    await expect(page.getByRole('region', { name: 'Resolution distribution' })).toContainText('4K UHD');
    await expect(page.getByRole('region', { name: 'Source video codec' })).toContainText('HEVC');
    await expect(page.getByRole('region', { name: 'Top watchers' })).toContainText('alice');
    await expect(page.getByRole('region', { name: 'Top titles' })).toContainText('Blade Runner 2049');

    const methodFilter = page.getByRole('combobox', { name: 'Method', exact: true });
    const mediaFilter = page.getByRole('combobox', { name: 'Media', exact: true });
    await expect(methodFilter).toHaveAccessibleDescription('Play method');
    await expect(mediaFilter).toHaveAccessibleDescription('Media type');
    await methodFilter.selectOption('Transcode');
    await mediaFilter.selectOption('Movie');

    await expect.poll(() => dashboardUrls.some(s => s.includes('playMethod=Transcode') && s.includes('mediaType=Movie'))).toBe(true);
    await expect(methodRegion).toContainText(/Transcode\s+4\s*·\s*100\.0%/);
    await expect(page.getByRole('region', { name: 'Resolution distribution' })).toContainText('1080p FHD');
    await expect(page.getByRole('region', { name: 'Source video codec' })).toContainText('H.264');
    await expect(page.getByRole('region', { name: 'Top watchers' })).toContainText('bob');
    await expect(page.getByRole('region', { name: 'Top titles' })).toContainText('Arrival');
  });

  test('renders Round 4 live transcode contracts, separator tokens, and audio-only acceleration breakdown', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [
          { provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' },
          { provider: 'plex', name: 'Atlas Plex', status: 'connected', serverId: 'px-1' },
        ],
        liveSummary: {
          activeStreams: 3,
          directPlayCount: 0,
          directStreamCount: 0,
          transcodeCount: 3,
          hwTranscodeCount: 1,
          swTranscodeCount: 1,
          totalBandwidthMbps: 34.2,
          lanStreams: 2,
          wanStreams: 1,
          isDemoMode: false,
          updatedAt: '2026-11-19T05:00:00Z',
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r4-audio',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'maya',
            clientName: 'Swiftfin',
            deviceName: 'Living Room Apple TV 4K',
            deviceId: 'dev-audio-01',
            itemName: 'Audio Only Concert',
            itemType: 'Movie',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 55,
            positionSecs: 1980,
            durationSecs: 3600,
            videoResolution: '4K UHD',
            videoCodec: 'HEVC',
            isVideoDirect: true,
            audioCodec: 'EAC3',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'audio-only',
            transcodeReasons: ['AudioCodecNotSupported'],
            bufferedSecs: 180,
            bandwidthMbps: '19.4',
            bitrateBps: '19400000',
            isLan: true,
            startedAt: '2026-11-19T04:40:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'plex',
            sessionId: 'sess-r4-plex-hw',
            serverId: 'px-1',
            serverName: 'Atlas Plex',
            userName: 'sam.operator@atlas.example.com',
            clientName: 'Plex Web',
            deviceName: 'Firefox · Workstation',
            deviceId: 'dev-plex-02',
            itemName: 'The Silent Meridian',
            itemType: 'Episode',
            seriesName: 'Orbital Drift',
            seasonNumber: '2',
            episodeNumber: '7',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 38.5,
            positionSecs: 1340,
            durationSecs: 3480,
            videoResolution: '1080p',
            videoCodec: 'HEVC',
            targetVideoCodec: 'H264',
            isVideoDirect: false,
            audioCodec: 'EAC3',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'HW',
            transcodeReasons: ['VideoCodecNotSupported'],
            transcodeSpeed: 4.2,
            transcodeThrottled: true,
            bufferedSecs: 540,
            bandwidthMbps: '14.8',
            bitrateBps: '14800000',
            isLan: true,
            startedAt: '2026-11-19T04:45:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r4-unknown',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'jordan',
            clientName: 'Jellyfin Android',
            deviceName: 'Pixel 9 Pro',
            deviceId: 'px9-jordan',
            itemName: 'Signal Lost',
            itemType: 'Episode',
            seriesName: 'Deep Relay',
            seasonNumber: '1',
            episodeNumber: '4',
            playMethod: 'Transcode',
            state: 'paused',
            progressPct: 48,
            positionSecs: 1440,
            durationSecs: 3000,
            videoResolution: '1080p',
            videoCodec: 'AV1',
            targetVideoCodec: 'H264',
            isVideoDirect: false,
            audioCodec: 'DTS',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'unknown',
            transcodeReasons: ['ContainerBitrateExceedsLimit'],
            transcodeFps: 31.4,
            bufferedSecs: 134,
            bandwidthMbps: '0.0',
            bitrateBps: '6400000',
            isLan: false,
            startedAt: '2026-11-19T04:30:00Z',
            startedAtObserved: true,
          },
        ],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: {
          windowDays: 30,
          totalPlays: 58,
          totalWatchTimeSecs: 156200,
          totalDataUsedBytes: 42949672960,
          uniqueUsers: 3,
          uniqueTitles: 12,
          avgCompletionPct: 86.0,
          peakBandwidthMbps: 42.5,
          streamTypes: {
            directPlayCount: 0,
            directPlayPct: 0.0,
            directStreamCount: 0,
            directStreamPct: 0.0,
            transcodeCount: 58,
            transcodePct: 100.0,
          },
          hwAccelBreakdown: [
            { label: 'NVENC', count: 36, pct: 62.1, watchTimeSecs: 96600, dataUsedBytes: 25769803776 },
            { label: 'Software', count: 10, pct: 17.2, watchTimeSecs: 26800, dataUsedBytes: 6442450944 },
            { label: 'audio-only', count: 6, pct: 10.3, watchTimeSecs: 16200, dataUsedBytes: 5368709120 },
            { label: 'Unknown', count: 6, pct: 10.3, watchTimeSecs: 16600, dataUsedBytes: 5368709120 },
          ],
          recentHistory: [],
          historicalEstimates: [],
        },
      }),
    );

    await page.goto('/?tab=streaming');

    // Contract 7 + Contract 12 live summary counts (audio-only excluded from HW & SW counts).
    const summary = page.getByRole('region', { name: 'Live playback summary' });
    await expect(summary.getByTestId('live-summary-active')).toHaveText('3');
    await expect(summary).toContainText('1 HW · 1 SW');
    // R5 R2.5: the KPI "·" is its own faint, aria-hidden separator span; textContent keeps the spaces.
    const engineValue = summary.locator('.af-live-summary-tile').filter({ hasText: 'Transcode engine' }).locator('.af-v2-stat-value');
    await expect(engineValue).toHaveText('1 HW · 1 SW');
    const engineSep = engineValue.locator('span.af-v2-sep.af-st-stat-sep');
    await expect(engineSep).toHaveCount(1);
    await expect(engineSep).toHaveText('·');
    await expect(engineSep).toHaveAttribute('aria-hidden', 'true');
    // FR4-N2 / NC4-6: engine sub-line reports counted audio-only and Software CPU as separate separator tokens.
    const engineTile = summary.locator('.af-live-summary-tile').filter({ hasText: 'Transcode engine' });
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 HW$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 Software CPU$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 audio-only$/ })).toHaveCount(1);
    await expect(engineTile).not.toContainText('Audio transcode');

    const cards = page.getByTestId('live-session-card');
    await expect(cards).toHaveCount(3);

    // Contract 12: audio-only transcode card renders "Audio transcode".
    const audioCard = cards.filter({ hasText: 'Audio Only Concert' });
    await expect(audioCard.getByTestId('session-user')).toHaveText('maya');
    await expect(audioCard.getByTestId('session-state')).toHaveText('Playing');
    await expect(audioCard).toContainText('Audio transcode');
    await expect(audioCard).not.toContainText('HW · AUDIO-ONLY');

    // Contract 13 + FS4/NC3-3 + FC3-N2 + FR4-N4: older-peer Plex literal "HW" renders "Hardware transcode"
    // without repeating a redundant "HW" token; speed multiplier uses "Encode 4.2×", and media context
    // uses ::before separator tokens rather than literal " · ".
    const plexCard = cards.filter({ hasText: 'The Silent Meridian' });
    await expect(plexCard.getByTestId('session-user')).toHaveText('sam.operator@atlas.example.com');
    await expect(plexCard.getByTestId('session-state')).toHaveText('Playing');
    await expect(plexCard.locator('.af-fact-token').filter({ hasText: /^Hardware transcode$/ })).toHaveCount(1);
    await expect(plexCard.locator('.af-fact-token').filter({ hasText: /^HW$/ })).toHaveCount(0);
    await expect(plexCard).not.toContainText('HW · HW');
    await expect(plexCard).not.toContainText('HWHW');
    await expect(plexCard.locator('[title="Transcode speed"]')).toHaveText('Encode 4.2×');
    await expect(plexCard).not.toContainText('Speed 4.2×');
    const plexMedia = plexCard.getByTestId('session-media-type');
    await expect(plexMedia).toContainText('Orbital Drift');
    await expect(plexMedia).toContainText('S2 E7');
    const plexMediaText = (await plexMedia.textContent()) ?? '';
    expect(plexMediaText).not.toContain(' · ');
    await expect(plexMedia).toHaveAttribute('data-media-type', /^episode$/i);
    const playingMeter = plexCard.getByRole('progressbar');
    await expect(playingMeter).toBeVisible();
    await expect(playingMeter.locator('rect.af-meter-play')).toHaveCount(1);
    await expect(playingMeter.locator('rect.af-meter-paused')).toHaveCount(0);

    // Contract 13 + OC3-F6/FN5 + FS7 + R7-1/OC7-5: literal "unknown" renders "Software" (never "HW · UNKNOWN"),
    // paused card with startedAtObserved=true shows "Started", hides encoder fps while paused, and still
    // renders its paused meter segment alongside the buffer segment and gap separator.
    const unknownCard = cards.filter({ hasText: 'Signal Lost' });
    await expect(unknownCard.getByTestId('session-state')).toHaveText('Paused');
    await expect(unknownCard).toContainText('Software');
    await expect(unknownCard).not.toContainText('HW · UNKNOWN');
    await expect(unknownCard).toContainText('Started');
    await expect(unknownCard).not.toContainText('31 fps');
    const pausedMeter = unknownCard.getByRole('progressbar');
    await expect(pausedMeter).toBeVisible();
    await expect(pausedMeter).toHaveAttribute('aria-valuemin', '0');
    await expect(pausedMeter).toHaveAttribute('aria-valuemax', '100');
    await expect(pausedMeter).toHaveAttribute('aria-valuenow', '48');
    const pausedMeterSegment = pausedMeter.locator('rect.af-meter-paused');
    await expect(pausedMeterSegment).toHaveCount(1);
    await expect(pausedMeterSegment).toBeVisible();
    await expect(pausedMeterSegment).toHaveAttribute('width', '48.00');
    await expect(pausedMeter.locator('rect.af-meter-play')).toHaveCount(0);
    await expect(pausedMeter.locator('rect.af-meter-buffer')).toHaveCount(1);
    await expect(pausedMeter.locator('line.af-meter-gap')).toHaveCount(1);

    // Contract 12: history Transcode acceleration breakdown maps "audio-only" -> "Audio only".
    const accelRegion = page.getByRole('region', { name: 'Transcode acceleration' });
    await expect(accelRegion).toContainText('NVENC');
    await expect(accelRegion).toContainText('Software');
    await expect(accelRegion).toContainText('Audio only');
    await expect(accelRegion).toContainText('Unknown');
  });

  test('keeps Playback details drawer actions sticky at 1440x1125 and marks disappeared sessions Ended', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 1125 });
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    let phase: 'playing' | 'paused' | 'ended' = 'playing';
    const buildSignalLostSession = (state: 'playing' | 'paused', positionSecs: number) => ({
      provider: 'jellyfin',
      sessionId: 'sess-drawer-1',
      serverId: 'jf-1',
      serverName: 'Atlas Jellyfin',
      userName: 'jordan',
      clientName: 'Jellyfin Android',
      deviceName: 'Pixel 9 Pro',
      deviceId: 'px9-jordan',
      appVersion: '2.6.3',
      ipAddress: '198.51.100.89',
      isLan: false,
      itemName: 'Signal Lost',
      itemType: 'Episode',
      seriesName: 'Deep Relay',
      seasonNumber: '1',
      episodeNumber: '4',
      playMethod: 'Transcode',
      state,
      progressPct: Math.round((positionSecs / 3000) * 100),
      positionSecs,
      durationSecs: 3000,
      container: 'MKV',
      targetContainer: 'TS',
      videoResolution: '1080p',
      videoCodec: 'HEVC',
      targetVideoCodec: '',
      videoRange: 'SDR',
      videoFramerate: 24.0,
      isVideoDirect: true,
      audioCodec: 'DTS',
      targetAudioCodec: 'AAC',
      audioChannels: 2,
      audioLayout: 'Stereo',
      audioLanguage: 'JPN',
      isAudioDirect: false,
      subtitleCodec: 'ASS',
      subtitleLanguage: 'ENG',
      hwAccel: 'audio-only',
      transcodeReasons: ['AudioCodecNotSupported', 'ContainerBitrateExceedsLimit'],
      transcodeProgressPct: 52.5,
      bufferedSecs: 134,
      bandwidthMbps: state === 'paused' ? '0.0' : '6.4',
      bitrateBps: '6400000',
      sessionDataBytes: 1152000000,
      startedAt: '2026-11-19T04:30:00Z',
      startedAtObserved: true,
      supportsMediaControl: true,
      canSendMessage: true,
    });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
        liveSummary: {
          activeStreams: phase === 'ended' ? 0 : 1,
          directPlayCount: 0,
          directStreamCount: 0,
          transcodeCount: phase === 'ended' ? 0 : 1,
          hwTranscodeCount: 0,
          swTranscodeCount: 0,
          totalBandwidthMbps: phase === 'playing' ? 6.4 : 0.0,
          lanStreams: 0,
          wanStreams: phase === 'ended' ? 0 : 1,
          isDemoMode: false,
          updatedAt: '2026-11-19T05:00:00Z',
        },
        activeSessions:
          phase === 'ended'
            ? []
            : [buildSignalLostSession(phase, phase === 'playing' ? 1440 : 1500)],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );

    await page.goto('/?tab=streaming');
    const card = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' }).first();
    await card.getByRole('button', { name: /Playback details/i }).click();

    const dialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(dialog).toBeVisible();

    // R5 D14 (amended): one group order for every play method, the mockup's visible order:
    // Session → Video → Audio → Transcode → Subtitles → Transfer. Groups with no facts are omitted,
    // so the rendered headings must be an in-order subsequence that starts with Session.
    const drawerGroupHeadings = dialog.locator('.af-st-drawer-groups section.af-drawer-group h4');
    await expect(drawerGroupHeadings.first()).toHaveText(/^Session$/i);
    const drawerGroupOrder = ['Session', 'Video', 'Audio', 'Transcode', 'Subtitles', 'Transfer'];
    const renderedGroups = (await drawerGroupHeadings.allTextContents()).map(text => text.trim());
    expect(renderedGroups, 'drawer groups').toContain('Transcode');
    expect(renderedGroups, 'drawer groups follow D14').toEqual(
      drawerGroupOrder.filter(group => renderedGroups.some(text => text.toLowerCase() === group.toLowerCase()))
        .map(group => renderedGroups.find(text => text.toLowerCase() === group.toLowerCase())),
    );
    // R5 D14: the compact Session group is exactly six facts, in mockup order.
    const sessionGroup = dialog.locator('.af-st-drawer-groups section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Session$/i }),
    });
    await expect(sessionGroup.locator('dl dt')).toHaveText([
      /^Viewer$/, /^Client$/, /^Device$/, /^Network$/, /^Position$/, /^Started$/,
    ]);
    await expect(sessionGroup.locator('dl dt').filter({ hasText: /^Started at$/ })).toHaveCount(0);
    // R4 B2.5 + issue #20: transcode reasons use `.af-fact-line` / `.af-fact-token` with CSS `::before` middot.
    await expect(dialog.locator('.af-st-tc-reasons .af-fact-token')).toHaveText([
      'Audio codec not supported',
      'Container bitrate exceeds limit',
    ]);
    await expect(dialog.locator('.af-st-tc-reasons')).not.toContainText('·');

    // Contract 12 drawer display & Contract 14 (r5 D14): the admin's composite Device fact carries the
    // hardware ID ("Pixel 9 Pro · px9-jordan"), visible outside the collapsed metadata. There is no
    // separate "Device ID" dt any more; the "·" between tokens is CSS-only, so match one part.
    await expect(dialog).toContainText('Audio only');
    await expect(dialog.locator('details')).not.toHaveAttribute('open', '');
    const deviceFact = dialog.locator('.af-st-drawer-groups dl > div').filter({
      has: page.locator('dt', { hasText: /^Device$/ }),
    });
    await expect(deviceFact.locator('dd')).toBeVisible();
    await expect(deviceFact.locator('dd .af-fact-token').filter({ hasText: /^px9-jordan$/ })).toBeVisible();
    await expect(dialog.locator('.af-st-drawer-groups dl dt').filter({ hasText: /^Device ID$/ })).toHaveCount(0);
    await expect(dialog.locator('.af-st-drawer-groups dl dd').filter({ hasText: 'px9-jordan' }).first()).toBeVisible();
    // The r4 header/bookkeeping values now live as facts inside the collapsed "Full playback metadata".
    await expect(dialog.locator('details dl.af-st-drawer-meta-facts')).toBeHidden();
    await expect(dialog.locator('details dl.af-st-drawer-meta-facts dt').filter({ hasText: /^Play method$/ })).toHaveCount(1);

    const pauseBtn = dialog.getByRole('button', { name: 'Pause', exact: true });
    const resumeBtn = dialog.getByRole('button', { name: 'Resume', exact: true });
    const stopBtn = dialog.getByRole('button', { name: 'Stop', exact: true });

    const expectActionRowInViewport = async () => {
      for (const btn of [pauseBtn, resumeBtn, stopBtn]) {
        await expect(btn).toBeVisible();
        const box = await btn.boundingBox();
        expect(box).not.toBeNull();
        expect(box!.y).toBeGreaterThanOrEqual(0);
        expect(box!.y + box!.height).toBeLessThanOrEqual(1125);
      }
    };

    // FS2: sticky action row visible at 1440x1125 without scrolling.
    await expectActionRowInViewport();
    await expect(pauseBtn).toBeEnabled();
    await expect(resumeBtn).toBeDisabled();
    await expect(stopBtn).toBeEnabled();
    await expect(dialog).toContainText('24:00');

    // FS2: body scrolls to the bottom while sticky footer stays visible in the viewport.
    await dialog.evaluate(dlg => {
      const scrollables = [dlg, ...dlg.querySelectorAll('*')].filter(el => {
        const style = getComputedStyle(el);
        return (
          (style.overflowY === 'auto' || style.overflowY === 'scroll')
          && el.scrollHeight > el.clientHeight + 1
        );
      });
      for (const el of scrollables) {
        el.scrollTop = el.scrollHeight;
      }
      if (scrollables.length === 0) {
        dlg.scrollTop = dlg.scrollHeight;
      }
    });
    await expect(dialog.getByText('Full playback metadata', { exact: true })).toBeVisible();
    await expectActionRowInViewport();

    const messageInput = dialog.getByLabel('Message viewer');
    // WCAG 2.5.3 (A2.1): visible text "Send" is the accessible name; full action lives in aria-describedby.
    const sendMessageBtn = dialog.getByRole('button', { name: 'Send', exact: true });
    await expect(sendMessageBtn).toHaveText('Send');
    await expect(sendMessageBtn).toHaveAccessibleDescription('Send on-screen message');
    await expect(messageInput).toBeEnabled();
    await expect(sendMessageBtn).toBeDisabled();
    await messageInput.fill('Maintenance in 5 minutes');
    await expect(sendMessageBtn).toBeEnabled();

    // Live poll updates the open drawer from playing (24:00) -> paused (25:00).
    phase = 'paused';
    await page.clock.fastForward('00:06');
    await expect(dialog).toContainText('25:00');
    await expect(pauseBtn).toBeDisabled();
    await expect(resumeBtn).toBeEnabled();

    // FC5-F6 + OC5-8: open the Stop confirmation before the session ends, then verify the
    // confirmation dialog closes automatically and focus returns to the drawer close button.
    await stopBtn.click();
    const stopConfirmDialog = page.getByRole('dialog', { name: 'Stop this playback session?' });
    await expect(stopConfirmDialog).toBeVisible();

    // NC3-5 + FR4C-N8 + OC4-10 + NC4-8: when the session disappears from activeSessions, keep the last-seen
    // live row (25:00, not the click-time 24:00 snapshot), display "Ended", and disable all controls unconditionally.
    phase = 'ended';
    await page.clock.fastForward('00:06');
    await expect(stopConfirmDialog).toBeHidden();
    await expect(dialog.getByRole('button', { name: 'Close dialog', exact: true })).toBeFocused();
    await expect(dialog).toContainText('Signal Lost');
    await expect(dialog).toContainText('25:00');
    await expect(dialog).toContainText('Ended');
    await expect(pauseBtn).toBeDisabled();
    await expect(resumeBtn).toBeDisabled();
    await expect(stopBtn).toBeDisabled();
    await expect(messageInput).toBeDisabled();
    await expect(sendMessageBtn).toBeDisabled();
  });

  test('computes live summary HW/SW/audio-only fallback when summary omits counts and renders Contract 15 music transcode and remux', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [
          { provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' },
          { provider: 'plex', name: 'Atlas Plex', status: 'connected', serverId: 'px-1' },
        ],
        liveSummary: {
          activeStreams: 5,
          directPlayCount: 0,
          directStreamCount: 1,
          transcodeCount: 4,
          // OC4-10: intentionally omit hwTranscodeCount and swTranscodeCount so the frontend
          // fallback path in compute_live_summary_stats computes HW, SW, and audio-only counts.
          totalBandwidthMbps: 44.3,
          lanStreams: 4,
          wanStreams: 1,
          isDemoMode: false,
          updatedAt: '2026-11-19T05:00:00Z',
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-nvenc',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'sam',
            clientName: 'Jellyfin Web',
            deviceName: 'Firefox',
            itemName: 'Orbital Drift',
            itemType: 'Movie',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 38.5,
            positionSecs: 1340,
            durationSecs: 3480,
            videoResolution: '1080p',
            videoCodec: 'HEVC',
            targetVideoCodec: 'H264',
            isVideoDirect: false,
            audioCodec: 'EAC3',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'NVENC',
            transcodeReasons: ['VideoCodecNotSupported'],
            transcodeSpeed: 4.2,
            bufferedSecs: 540,
            bandwidthMbps: '14.8',
            bitrateBps: '14800000',
            isLan: true,
            startedAt: '2026-11-19T04:45:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'plex',
            sessionId: 'sess-r5-plex-hw',
            serverId: 'px-1',
            serverName: 'Atlas Plex',
            userName: 'elena',
            clientName: 'Plex for Android TV',
            deviceName: 'Shield TV Pro',
            itemName: 'Cartographer Atlas',
            itemType: 'Movie',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 31,
            positionSecs: 1000,
            durationSecs: 3200,
            videoResolution: '1080p',
            videoCodec: 'HEVC',
            targetVideoCodec: 'H264',
            isVideoDirect: false,
            audioCodec: 'TRUEHD',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'HW',
            transcodeReasons: ['VideoCodecNotSupported'],
            bufferedSecs: 180,
            bandwidthMbps: '10.6',
            bitrateBps: '10600000',
            isLan: false,
            startedAt: '2026-11-19T04:40:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-sw',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'jordan',
            clientName: 'Jellyfin Android',
            deviceName: 'Pixel 9 Pro',
            itemName: 'Signal Lost',
            itemType: 'Episode',
            seriesName: 'Deep Relay',
            seasonNumber: '1',
            episodeNumber: '4',
            playMethod: 'Transcode',
            state: 'paused',
            progressPct: 48,
            positionSecs: 1440,
            durationSecs: 3000,
            videoResolution: '1080p',
            videoCodec: 'AV1',
            targetVideoCodec: 'H264',
            isVideoDirect: false,
            audioCodec: 'DTS',
            targetAudioCodec: 'AAC',
            isAudioDirect: false,
            hwAccel: 'software',
            transcodeReasons: ['SubtitleCodecNotSupported'],
            bufferedSecs: 134,
            bandwidthMbps: '0.0',
            bitrateBps: '6400000',
            isLan: true,
            startedAt: '2026-11-19T04:30:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-music',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'maya',
            clientName: 'Finamp',
            deviceName: 'iPhone 16 Pro',
            itemName: 'Midnight Nocturne (Live at Kestrel Hall)',
            itemType: 'Audio',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 42,
            positionSecs: 168,
            durationSecs: 400,
            container: 'FLAC',
            targetContainer: 'M4A',
            videoResolution: '',
            videoCodec: '',
            targetVideoCodec: '',
            isVideoDirect: true,
            audioCodec: 'FLAC',
            targetAudioCodec: 'AAC',
            audioChannels: 2,
            audioLayout: 'Stereo',
            isAudioDirect: false,
            hwAccel: 'audio-only',
            transcodeReasons: ['AudioCodecNotSupported'],
            bufferedSecs: 45,
            bandwidthMbps: '0.3',
            bitrateBps: '320000',
            isLan: true,
            startedAt: '2026-11-19T04:57:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-remux',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'alex',
            clientName: 'Jellyfin Web',
            deviceName: 'Safari',
            itemName: 'Glass Archive',
            itemType: 'Movie',
            playMethod: 'DirectStream',
            state: 'playing',
            progressPct: 64,
            positionSecs: 3840,
            durationSecs: 6000,
            container: 'MKV',
            targetContainer: 'MP4',
            videoResolution: '4K UHD',
            videoCodec: 'HEVC',
            targetVideoCodec: '',
            isVideoDirect: true,
            audioCodec: 'AAC',
            targetAudioCodec: '',
            isAudioDirect: true,
            hwAccel: '',
            transcodeReasons: ['ContainerNotSupported'],
            bufferedSecs: 110,
            bandwidthMbps: '18.6',
            bitrateBps: '18600000',
            isLan: true,
            startedAt: '2026-11-19T04:10:00Z',
            startedAtObserved: true,
          },
        ],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );

    await page.goto('/?tab=streaming');

    const summary = page.getByRole('region', { name: 'Live playback summary' });
    await expect(summary.getByTestId('live-summary-active')).toHaveText('5');
    await expect(summary).toContainText('1 Direct stream');
    await expect(summary).toContainText('4 Transcode');
    await expect(summary).toContainText('2 HW · 1 SW');

    // FR4-N2 / FR4C-N5 / NC4-6: engine sub-line folds literal "HW" into "+ 1 other HW",
    // reconciles Software CPU and counted audio-only, and never prints "NVENC, HW".
    const engineTile = summary.locator('.af-live-summary-tile').filter({ hasText: 'Transcode engine' });
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^NVENC \+ 1 other HW$/ })).toHaveCount(1);
    await expect(engineTile).not.toContainText('NVENC, HW');
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 Software CPU$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 audio-only$/ })).toHaveCount(1);
    await expect(engineTile).not.toContainText('Audio transcode');

    const cards = page.getByTestId('live-session-card');
    await expect(cards).toHaveCount(5);

    // FR4-N4: multiplier speed uses "Encode 4.2×".
    const nvencCard = cards.filter({ hasText: 'Orbital Drift' });
    await expect(nvencCard.locator('[title="Transcode speed"]')).toHaveText('Encode 4.2×');
    await expect(nvencCard).not.toContainText('Speed 4.2×');

    // Contract 15 + FR5-N1 / OC5-1 / FC5-F2 / FR6-N2 + R3 B2.4: Jellyfin music transcode renders as
    // Audio transcode, omits the Video and empty Subtitles rows completely, gives Container its own
    // label/value fact cell, and keeps only the audio codec/channel tokens in the Audio row.
    const musicCard = cards.filter({ hasText: 'Midnight Nocturne (Live at Kestrel Hall)' });
    await expect(musicCard.getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^audio$/i);
    await expect(musicCard).toContainText('Audio transcode');
    await expect(musicCard).not.toContainText('Software');
    // R5 D13: the square music poster is top-aligned with the title; the head keeps its 84px
    // min-height so chip rows still line up across a mixed row.
    const musicPoster = musicCard.locator('.af-st-sess-top > .af-st-poster.af-v2-poster--sq');
    await expect(musicPoster).toHaveCount(1);
    await expect(musicPoster).toHaveCSS('align-self', 'start');
    const musicHead = await musicCard.locator('.af-st-sess-top').evaluate(head => {
      const poster = head.querySelector(':scope > .af-st-poster');
      const style = getComputedStyle(head);
      return {
        posterOffset: poster ? poster.getBoundingClientRect().top - head.getBoundingClientRect().top - parseFloat(style.paddingTop) : null,
        minHeight: style.minHeight,
      };
    });
    expect(musicHead.posterOffset, 'music poster sits at the top of the head').not.toBeNull();
    expect(Math.abs(musicHead.posterOffset!), 'music poster sits at the top of the head').toBeLessThanOrEqual(1);
    expect(musicHead.minHeight).toBe('84px');
    await expect(musicCard.locator('.af-session-fact-video')).toHaveCount(0);
    await expect(musicCard.locator('dl dt').filter({ hasText: /^Video$/i })).toHaveCount(0);
    await expect(musicCard.locator('dl dt').filter({ hasText: /^Subtitles$/i })).toHaveCount(0);
    const musicContainerFact = musicCard.locator('.af-session-fact-container');
    await expect(musicContainerFact).toBeVisible();
    await expect(musicContainerFact.locator('dt')).toHaveText('Container');
    await expect(musicContainerFact.locator('.af-fact-token-text')).toHaveText('FLAC → M4A');
    const musicAudioFact = musicCard.locator('.af-session-fact-audio');
    await expect(musicAudioFact).toBeVisible();
    const musicAudioTokens = musicAudioFact.locator('.af-fact-token');
    await expect(musicAudioTokens).toHaveCount(2);
    await expect(musicAudioTokens.nth(0)).toHaveText('FLAC → AAC');
    await expect(musicAudioTokens.nth(0).locator('.af-fact-token-text')).toHaveText('FLAC → AAC');
    await expect(musicAudioTokens.nth(1)).toHaveText('Stereo (2ch)');

    // Contract 15: Jellyfin container remux renders as Direct stream with Conversion & buffer.
    const remuxCard = cards.filter({ hasText: 'Glass Archive' });
    await expect(remuxCard.getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^movie$/i);
    await expect(remuxCard).toContainText('Direct stream');
    await expect(remuxCard).toContainText('Conversion');
    await expect(remuxCard).toContainText('MKV → MP4');
    await expect(remuxCard).toContainText('Buffer ');
    await expect(remuxCard).not.toContainText('Audio transcode');

    // FR5-N1 / FC5-F2: music drawer omits the empty Video group and puts container pipeline under Audio.
    await musicCard.getByRole('button', { name: /Playback details/i }).click();
    const musicDialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(musicDialog).toBeVisible();
    await expect(musicDialog.locator('h4').filter({ hasText: /^Video$/i })).toHaveCount(0);
    const musicAudioGroup = musicDialog.locator('section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Audio$/i }),
    });
    await expect(musicAudioGroup).toBeVisible();
    await expect(musicAudioGroup).toContainText('FLAC → M4A');
    await expect(musicAudioGroup).toContainText('FLAC → AAC');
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

  test('keeps live session card artwork <img> DOM node intact across dashboard polls', async ({ page }) => {
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    const artworkRequests: string[] = [];
    let pollCount = 0;

    await page.route('**/api/v1/auth/streaming/artwork/**', route => {
      artworkRequests.push(route.request().url());
      return route.fulfill({
        status: 200,
        contentType: 'image/png',
        body: ONE_BY_ONE_PNG,
      });
    });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
      pollCount += 1;
      const step = pollCount - 1;
      return json(route, {
        servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
        liveSummary: {
          activeStreams: 1,
          directPlayCount: 1,
          directStreamCount: 0,
          transcodeCount: 0,
          totalBandwidthMbps: step === 0 ? 18.2 : 19.6,
          lanStreams: 1,
          wanStreams: 0,
          isDemoMode: false,
          updatedAt: step === 0 ? '2026-11-19T05:00:00Z' : '2026-11-19T05:00:05Z',
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-img-persist',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'maya',
            clientName: 'Swiftfin',
            deviceName: 'Apple TV 4K',
            itemName: 'Orbital Drift Pilot',
            itemType: 'Movie',
            hasArtwork: true,
            artworkItemId: 'art-persist-1',
            playMethod: 'DirectPlay',
            state: 'playing',
            progressPct: Math.min(99, 40 + step * 5),
            positionSecs: 1200 + step * 5,
            durationSecs: 3000,
            bandwidthMbps: step === 0 ? '18.2' : '19.6',
            isLan: true,
            startedAt: '2026-11-19T04:40:00Z',
            startedAtObserved: true,
          },
        ],
        updatedAt: step === 0 ? '2026-11-19T05:00:00Z' : '2026-11-19T05:00:05Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      });
    });

    await page.goto('/?tab=streaming');

    const card = page.getByTestId('live-session-card').filter({ hasText: 'Orbital Drift Pilot' }).first();
    const img = card.locator('img');
    await expect(img).toBeVisible();
    await expect(img).toHaveAttribute('src', /art-persist-1/);
    await expect(card).toContainText('20:00');
    await expect(card).toContainText('18.2 Mbps');

    // NC4-8: tag the exact <img> DOM node and confirm the same instance survives the next live poll.
    const identityToken = 'af-r5-artwork-node-identity';
    await img.evaluate((node, token) => {
      (node as HTMLImageElement & { __afArtworkIdentity?: string }).__afArtworkIdentity = token;
    }, identityToken);

    await page.clock.fastForward('00:06');
    await expect.poll(() => pollCount).toBeGreaterThanOrEqual(2);
    await expect(card).toContainText('20:05');
    await expect(card).toContainText('19.6 Mbps');

    const survivingToken = await card
      .locator('img')
      .evaluate(node => (node as HTMLImageElement & { __afArtworkIdentity?: string }).__afArtworkIdentity ?? null);
    expect(survivingToken).toBe(identityToken);
    expect(artworkRequests).toHaveLength(1);
  });

  test('reconciles Transcode engine tile on server under-count (NC5-4) and renders 0 HW · 0 SW for all audio-only (FR5-N4)', async ({ page }) => {
    await page.clock.install();
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    let mode: 'undercount' | 'all-audio-only' = 'undercount';

    const nvencSession = {
      provider: 'jellyfin',
      sessionId: 'sess-r6-nvenc',
      serverId: 'jf-1',
      serverName: 'Atlas Jellyfin',
      userName: 'sam',
      clientName: 'Jellyfin Web',
      deviceName: 'Firefox',
      itemName: 'Orbital Drift',
      itemType: 'Movie',
      playMethod: 'Transcode',
      state: 'playing',
      progressPct: 38.5,
      positionSecs: 1340,
      durationSecs: 3480,
      videoResolution: '1080p',
      videoCodec: 'HEVC',
      targetVideoCodec: 'H264',
      isVideoDirect: false,
      audioCodec: 'EAC3',
      targetAudioCodec: 'AAC',
      isAudioDirect: false,
      hwAccel: 'NVENC',
      transcodeReasons: ['VideoCodecNotSupported'],
      bufferedSecs: 240,
      bandwidthMbps: '14.8',
      bitrateBps: '14800000',
      isLan: true,
      startedAt: '2026-11-19T04:45:00Z',
      startedAtObserved: true,
    };

    const audioOnlySession = {
      provider: 'jellyfin',
      sessionId: 'sess-r6-audio',
      serverId: 'jf-1',
      serverName: 'Atlas Jellyfin',
      userName: 'maya',
      clientName: 'Finamp',
      deviceName: 'iPhone 16 Pro',
      itemName: 'Midnight Nocturne (Live at Kestrel Hall)',
      itemType: 'Audio',
      playMethod: 'Transcode',
      state: 'playing',
      progressPct: 42,
      positionSecs: 168,
      durationSecs: 400,
      container: 'FLAC',
      targetContainer: 'M4A',
      videoResolution: '',
      videoCodec: '',
      targetVideoCodec: '',
      isVideoDirect: true,
      audioCodec: 'FLAC',
      targetAudioCodec: 'AAC',
      audioChannels: 2,
      audioLayout: 'Stereo',
      isAudioDirect: false,
      hwAccel: 'audio-only',
      transcodeReasons: ['AudioCodecNotSupported'],
      bufferedSecs: 45,
      bandwidthMbps: '0.3',
      bitrateBps: '320000',
      isLan: true,
      startedAt: '2026-11-19T04:57:00Z',
      startedAtObserved: true,
    };

    await page.route('**/api/v1/auth/streaming/dashboard?*', route => {
      const isUndercount = mode === 'undercount';
      return json(route, {
        servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
        liveSummary: {
          activeStreams: isUndercount ? 2 : 1,
          directPlayCount: 0,
          directStreamCount: 0,
          transcodeCount: isUndercount ? 2 : 1,
          hwTranscodeCount: 0,
          swTranscodeCount: 0,
          totalBandwidthMbps: isUndercount ? 15.1 : 0.3,
          lanStreams: isUndercount ? 2 : 1,
          wanStreams: 0,
          isDemoMode: false,
          updatedAt: isUndercount ? '2026-11-19T05:00:00Z' : '2026-11-19T05:00:05Z',
        },
        activeSessions: isUndercount ? [nvencSession, audioOnlySession] : [audioOnlySession],
        updatedAt: isUndercount ? '2026-11-19T05:00:00Z' : '2026-11-19T05:00:05Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      });
    });

    await page.goto('/?tab=streaming');

    // NC5-4: server reports transcodeCount=2, hwTranscodeCount=0, swTranscodeCount=0 while
    // visible sessions have 1 NVENC + 1 audio-only -> reconcile to "1 HW · 0 SW" with "NVENC" + "1 audio-only".
    const summary = page.getByRole('region', { name: 'Live playback summary' });
    await expect(summary.getByTestId('live-summary-active')).toHaveText('2');
    const engineTile = summary.locator('.af-live-summary-tile').filter({ hasText: 'Transcode engine' });
    await expect(engineTile).toContainText('1 HW · 0 SW');
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^NVENC$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 audio-only$/ })).toHaveCount(1);

    // FR5-N4: when all active transcodes are audio-only, headline reads "0 HW · 0 SW"
    // with sub-line "1 audio-only" (never redundant "Audio only" + "1 audio-only").
    mode = 'all-audio-only';
    await page.clock.fastForward('00:06');
    await expect(summary.getByTestId('live-summary-active')).toHaveText('1');
    await expect(engineTile).toContainText('0 HW · 0 SW');
    await expect(engineTile).not.toContainText('Audio only');
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 audio-only$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^NVENC$/ })).toHaveCount(0);
  });

  test('enforces Contract 17 video-row classification for MusicVideo with video, mjpeg cover art, and sparse Movie', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
        liveSummary: {
          activeStreams: 3,
          directPlayCount: 0,
          directStreamCount: 1,
          transcodeCount: 2,
          hwTranscodeCount: 1,
          swTranscodeCount: 0,
          totalBandwidthMbps: 17.9,
          lanStreams: 3,
          wanStreams: 0,
          isDemoMode: false,
          updatedAt: '2026-11-19T05:00:00Z',
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r7-musicvideo',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'maya',
            clientName: 'Jellyfin Web',
            deviceName: 'Chrome Desktop',
            itemName: 'Solaris Overdrive (Official Music Video)',
            itemType: 'Audio',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 36,
            positionSecs: 90,
            durationSecs: 250,
            container: 'MKV',
            targetContainer: 'TS',
            videoResolution: '1080p',
            videoCodec: 'HEVC',
            targetVideoCodec: 'H264',
            videoRange: 'SDR',
            videoFramerate: 24.0,
            isVideoDirect: false,
            audioCodec: 'FLAC',
            targetAudioCodec: 'AAC',
            audioChannels: 2,
            audioLayout: 'Stereo',
            isAudioDirect: false,
            hwAccel: 'NVENC',
            transcodeReasons: ['VideoCodecNotSupported'],
            bufferedSecs: 90,
            bandwidthMbps: '9.4',
            bitrateBps: '9400000',
            isLan: true,
            startedAt: '2026-11-19T04:58:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r7-mjpeg-cover',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'sam',
            clientName: 'Finamp',
            deviceName: 'iPhone 16 Pro',
            itemName: 'Velvet Rain (Acoustic Cover)',
            itemType: 'Audio',
            playMethod: 'Transcode',
            state: 'playing',
            progressPct: 50,
            positionSecs: 150,
            durationSecs: 300,
            container: 'FLAC',
            targetContainer: 'M4A',
            videoResolution: '1080p',
            videoCodec: 'mjpeg',
            targetVideoCodec: '',
            videoRange: 'SDR',
            isVideoDirect: true,
            audioCodec: 'FLAC',
            targetAudioCodec: 'AAC',
            audioChannels: 2,
            audioLayout: 'Stereo',
            isAudioDirect: false,
            hwAccel: 'audio-only',
            transcodeReasons: ['AudioCodecNotSupported'],
            bufferedSecs: 40,
            bandwidthMbps: '0.3',
            bitrateBps: '320000',
            isLan: true,
            startedAt: '2026-11-19T04:57:00Z',
            startedAtObserved: true,
          },
          {
            provider: 'jellyfin',
            sessionId: 'sess-r7-sparse-movie',
            serverId: 'jf-1',
            serverName: 'Atlas Jellyfin',
            userName: 'alex',
            clientName: 'Jellyfin Web',
            deviceName: 'Safari',
            itemName: 'Silent Horizon (Sparse Metadata)',
            itemType: 'Movie',
            playMethod: 'DirectStream',
            state: 'playing',
            progressPct: 22,
            positionSecs: 1320,
            durationSecs: 6000,
            container: 'MKV',
            targetContainer: 'TS',
            videoResolution: '',
            videoCodec: '',
            targetVideoCodec: '',
            videoRange: '',
            isVideoDirect: true,
            audioCodec: 'AAC',
            targetAudioCodec: '',
            audioChannels: 2,
            audioLayout: 'Stereo',
            isAudioDirect: true,
            hwAccel: '',
            transcodeReasons: ['ContainerNotSupported'],
            bufferedSecs: 60,
            bandwidthMbps: '8.2',
            bitrateBps: '8200000',
            isLan: true,
            startedAt: '2026-11-19T04:38:00Z',
            startedAtObserved: true,
          },
        ],
        updatedAt: '2026-11-19T05:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );

    await page.goto('/?tab=streaming');

    const summary = page.getByRole('region', { name: 'Live playback summary' });
    await expect(summary.getByTestId('live-summary-active')).toHaveText('3');
    const engineTile = summary.locator('.af-live-summary-tile').filter({ hasText: 'Transcode engine' });
    await expect(engineTile).toContainText('1 HW · 0 SW');
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^NVENC$/ })).toHaveCount(1);
    await expect(engineTile.locator('.af-fact-token').filter({ hasText: /^1 audio-only$/ })).toHaveCount(1);

    const cards = page.getByTestId('live-session-card');
    await expect(cards).toHaveCount(3);

    // Contract 17 (OC6-1 / NC6-1): Jellyfin MusicVideo reported as itemType "Audio" with real
    // HEVC -> H.264 video at 1080p keeps its VIDEO row and drawer Video group.
    const musicVideoCard = cards.filter({ hasText: 'Solaris Overdrive (Official Music Video)' });
    await expect(musicVideoCard.getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^audio$/i);
    await expect(musicVideoCard).toContainText('NVENC');
    await expect(musicVideoCard).not.toContainText('Audio transcode');
    const musicVideoFact = musicVideoCard.locator('.af-session-fact-video');
    await expect(musicVideoFact).toBeVisible();
    await expect(musicVideoCard.locator('dl dt').filter({ hasText: /^Video$/i })).toHaveCount(1);
    await expect(musicVideoFact.locator('.af-fact-token').filter({ hasText: /^1080p FHD$/ })).toHaveCount(1);
    await expect(musicVideoFact.locator('.af-fact-token').filter({ hasText: /^HEVC → H\.264$/ })).toHaveCount(1);
    // R4 B2.3: the container token moved from the Video fact to the Transfer fact.
    await expect(musicVideoFact).not.toContainText('MKV → TS');
    await expect(
      musicVideoCard.locator('.af-session-fact-transfer .af-fact-token').filter({ hasText: /^MKV → TS$/ }),
    ).toHaveCount(1);
    const musicVideoAudioFact = musicVideoCard.locator('.af-session-fact-audio');
    await expect(musicVideoAudioFact.locator('.af-fact-token').filter({ hasText: /^FLAC → AAC$/ })).toHaveCount(1);
    await expect(musicVideoAudioFact).not.toContainText('MKV → TS');
    await expect(musicVideoAudioFact).not.toContainText('Container');

    await musicVideoCard.getByRole('button', { name: /Playback details/i }).click();
    const musicVideoDialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(musicVideoDialog).toBeVisible();
    const musicVideoGroup = musicVideoDialog.locator('section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Video$/i }),
    });
    await expect(musicVideoGroup).toBeVisible();
    await expect(musicVideoGroup).toContainText('1080p FHD');
    await expect(musicVideoGroup).toContainText('HEVC → H.264');
    await expect(musicVideoGroup).toContainText('MKV → TS');
    await musicVideoDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
    await expect(musicVideoDialog).toBeHidden();

    // Contract 17 + R3 B2.4: Audio session with only mjpeg cover art has NO Video row, NO empty
    // Subtitles row, NO drawer Video group, and puts Container in its own fact cell.
    const coverArtCard = cards.filter({ hasText: 'Velvet Rain (Acoustic Cover)' });
    await expect(coverArtCard).toContainText('Audio transcode');
    await expect(coverArtCard.locator('.af-session-fact-video')).toHaveCount(0);
    await expect(coverArtCard.locator('dl dt').filter({ hasText: /^Video$/i })).toHaveCount(0);
    await expect(coverArtCard.locator('dl dt').filter({ hasText: /^Subtitles$/i })).toHaveCount(0);
    const coverArtContainerFact = coverArtCard.locator('.af-session-fact-container');
    await expect(coverArtContainerFact).toBeVisible();
    await expect(coverArtContainerFact.locator('dt')).toHaveText('Container');
    await expect(coverArtContainerFact.locator('.af-fact-token-text')).toHaveText('FLAC → M4A');
    const coverArtAudioTokens = coverArtCard.locator('.af-session-fact-audio .af-fact-token');
    await expect(coverArtAudioTokens).toHaveCount(2);
    await expect(coverArtAudioTokens.nth(0)).toHaveText('FLAC → AAC');
    await expect(coverArtAudioTokens.nth(1)).toHaveText('Stereo (2ch)');

    await coverArtCard.getByRole('button', { name: /Playback details/i }).click();
    const coverArtDialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(coverArtDialog).toBeVisible();
    await expect(coverArtDialog.locator('h4').filter({ hasText: /^Video$/i })).toHaveCount(0);
    const coverArtAudioGroup = coverArtDialog.locator('section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Audio$/i }),
    });
    await expect(coverArtAudioGroup).toBeVisible();
    await expect(coverArtAudioGroup).toContainText('FLAC → M4A');
    await expect(coverArtAudioGroup).toContainText('FLAC → AAC');
    await coverArtDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
    await expect(coverArtDialog).toBeHidden();

    // Contract 17 (OC6-5 / NC6-5 / OC7-5): Sparse Movie with container only keeps its VIDEO row on the card
    // (the container token itself is in Transfer since R4 B2.3) AND keeps its Video group (with container)
    // in the Playback details drawer.
    const sparseMovieCard = cards.filter({ hasText: 'Silent Horizon (Sparse Metadata)' });
    await expect(sparseMovieCard.getByTestId('session-media-type')).toHaveAttribute('data-media-type', /^movie$/i);
    const sparseMovieVideoFact = sparseMovieCard.locator('.af-session-fact-video');
    await expect(sparseMovieVideoFact).toBeVisible();
    await expect(sparseMovieCard.locator('dl dt').filter({ hasText: /^Video$/i })).toHaveCount(1);
    // R4 B2.3: the Video fact stays (showing "—"); the container token sits in Transfer.
    await expect(sparseMovieVideoFact).not.toContainText('MKV → TS');
    await expect(
      sparseMovieCard.locator('.af-session-fact-transfer .af-fact-token').filter({ hasText: /^MKV → TS$/ }),
    ).toHaveCount(1);
    await expect(sparseMovieCard.locator('.af-session-fact-audio')).not.toContainText('MKV → TS');
    await expect(sparseMovieCard.locator('.af-session-fact-audio')).not.toContainText('Container');

    await sparseMovieCard.getByRole('button', { name: /Playback details/i }).click();
    const sparseMovieDialog = page.getByRole('dialog', { name: 'Playback session details' });
    await expect(sparseMovieDialog).toBeVisible();
    const sparseMovieVideoGroup = sparseMovieDialog.locator('section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Video$/i }),
    });
    await expect(sparseMovieVideoGroup).toBeVisible();
    await expect(sparseMovieVideoGroup).toContainText('MKV → TS');
    const sparseMovieAudioGroup = sparseMovieDialog.locator('section.af-drawer-group').filter({
      has: page.locator('h4', { hasText: /^Audio$/i }),
    });
    await expect(sparseMovieAudioGroup).toBeVisible();
    await expect(sparseMovieAudioGroup).toContainText('AAC');
    await expect(sparseMovieAudioGroup).not.toContainText('MKV → TS');
    await sparseMovieDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
    await expect(sparseMovieDialog).toBeHidden();
  });

  test('renders Jellyfin Media library counts and Scheduled Tasks including Trickplay on the Streaming page', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const taskCommands: Array<{ path: string; body: unknown }> = [];

    await page.route('**/api/v1/admin/streaming/tasks/*/command', async route => {
      taskCommands.push({
        path: new URL(route.request().url()).pathname,
        body: route.request().postDataJSON(),
      });
      return json(route, { ok: true, message: 'Scheduled task stop requested.' });
    });

    await page.route('**/api/v1/auth/streaming/dashboard?*', route =>
      json(route, {
        servers: [
          {
            provider: 'jellyfin',
            name: 'Jellyfin',
            status: 'connected',
            serverId: 'jf-home-1',
            version: '12.4',
            libraryCounts: {
              movies: 441,
              series: 178,
              episodes: 6506,
              audio: 0,
              collections: 58,
            },
          },
          {
            provider: 'plex',
            name: 'Plex Media Server',
            status: 'unconfigured',
            serverId: '',
            libraryCounts: {
              movies: 0,
              series: 0,
              episodes: 0,
              audio: 0,
              collections: 0,
            },
          },
        ],
        liveSummary: { activeStreams: 0, isDemoMode: false },
        activeSessions: [],
        scheduledTasks: [
          {
            id: 'task-trickplay',
            key: 'RefreshTrickplayImages',
            provider: 'jellyfin',
            serverName: 'Jellyfin',
            name: 'Generate Trickplay Images',
            category: 'Library',
            description: 'Generates trickplay preview images for videos in the library.',
            state: 'Running',
            currentProgressPct: 84,
            lastExecutionStatus: 'Completed',
            lastExecutionEnd: '2026-12-03T04:12:00Z',
          },
          {
            id: 'task-scan',
            key: 'RefreshLibrary',
            provider: 'jellyfin',
            serverName: 'Jellyfin',
            name: 'Scan Media Library',
            category: 'Library',
            description: 'Scans your media library for new files.',
            state: 'Idle',
            lastExecutionStatus: 'Completed',
            lastExecutionEnd: '2026-12-03T04:00:00Z',
          },
          {
            id: 'task-cache',
            key: 'CleanCache',
            provider: 'jellyfin',
            serverName: 'Jellyfin',
            name: 'Clean Cache Directory',
            category: 'Maintenance',
            description: 'Deletes cache files no longer needed.',
            state: 'Idle',
            lastExecutionStatus: 'Completed',
            lastExecutionEnd: '2026-12-03T03:00:00Z',
          },
        ],
        updatedAt: '2026-12-03T06:00:00Z',
        analytics: { recentHistory: [], historicalEstimates: [] },
      }),
    );

    await page.goto('/?tab=streaming');

    const librarySection = page.locator('section.af-section').filter({
      has: page.getByRole('heading', { name: 'Media library', exact: true }),
    });
    await expect(librarySection).toBeVisible();
    const grid = librarySection.getByTestId('streaming-library-grid');
    await expect(grid).toHaveAttribute('data-provider', 'jellyfin');
    await expect(grid.getByTestId('library-count-movies')).toHaveText('441');
    await expect(grid.getByTestId('library-count-series')).toHaveText('178');
    await expect(grid.getByTestId('library-count-episodes')).toHaveText('6,506');
    await expect(grid.getByTestId('library-count-collections')).toHaveText('58');
    await expect(grid.getByTestId('library-count-audio')).toHaveCount(0);

    // Scheduled tasks section renders Trickplay progress and Scan Media Library directly,
    // and keeps idle maintenance tasks inside the disclosure.
    const tasksSection = page.locator('section.af-section').filter({
      has: page.getByRole('heading', { name: 'Scheduled tasks', exact: true }),
    });
    await expect(tasksSection).toBeVisible();
    await expect(tasksSection).toContainText('Running tasks: 1');
    const trickplayRow = tasksSection.locator('[data-task-key="RefreshTrickplayImages"]');
    await expect(trickplayRow).toBeVisible();
    await expect(trickplayRow).toContainText('Generate Trickplay Images');
    await expect(trickplayRow.getByTestId('scheduled-task-progress')).toHaveText('84%');
    await expect(trickplayRow.locator('progress')).toHaveAttribute('value', '84.0');

    const scanRow = tasksSection.locator('[data-task-key="RefreshLibrary"]');
    await expect(scanRow).toBeVisible();
    await expect(scanRow).toContainText('Scan Media Library');

    // Stopping the running Trickplay task dispatches the admin task command endpoint.
    await trickplayRow.getByRole('button', { name: 'Stop', exact: true }).click();
    await expect.poll(() => taskCommands).toEqual([
      {
        path: '/api/v1/admin/streaming/tasks/task-trickplay/command',
        body: { provider: 'jellyfin', action: 'stop' },
      },
    ]);

    // R5 R3.2: no hidden task failed here, so the summary carries no failed chip.
    await expect(tasksSection.locator('summary.af-disclosure .af-st-tasks-failed')).toHaveCount(0);
    await tasksSection.locator('summary.af-disclosure', { hasText: 'More scheduled tasks (1)' }).click();
    await expect(tasksSection.locator('[data-task-key="CleanCache"]')).toBeVisible();

    // Expanding Provider connections also shows the inline library summary on the Jellyfin card.
    await page.locator('summary.af-disclosure', { hasText: 'Provider connections' }).click();
    const jellyfinCard = page.locator('details section.af-tile').filter({
      has: page.getByRole('heading', { name: 'Jellyfin', exact: true }),
    });
    await expect(jellyfinCard).toContainText('Movies: 441');
    await expect(jellyfinCard).toContainText('Series: 178');
    await expect(jellyfinCard).toContainText('Episodes: 6,506');
    await expect(jellyfinCard).toContainText('Collections: 58');
  });
});
