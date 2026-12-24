import { expect, test, type Route } from '@playwright/test';
import { clickAction } from './support/menus';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(value),
  });

const VALID_RESTART_UNIT =
  'aetherflow-self-update-restart-aetherflow-api-1234567890abcdef1234567890abcdef.service';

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
        'Fail2Ban': {
          id: 'fail2ban',
          status: 'running',
          default_port: 0,
          managed_by: 'systemd',
          process: 'fail2ban',
        },
        'AetherFlow Runner': {
          id: 'aetherflow-runner',
          status: 'running',
          default_port: 0,
          managed_by: 'systemd',
          process: 'aetherflow-runner',
        },
        'ruTorrent': {
          id: 'rutorrent',
          status: 'running',
          default_port: 8087,
          active_port: 8087,
          bind_scope: 'loopback',
          external_access_enabled: false,
          managed_by: 'systemd',
          process: 'rutorrent',
        },
        'Sonarr': {
          id: 'sonarr',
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

  test('a log analysis without text is an error, and a readable one names the queued action', async ({ page }) => {
    await installAetherFlowMocks(page);
    await page.route('**/api/v1/auth/services', route =>
      json(route, { sonarr: { id: 'sonarr', name: 'Sonarr', status: 'running', managed_by: 'systemd', process: 'sonarr' } }));
    await page.route('**/api/v1/admin/logs?*', route =>
      json(route, {
        count: 1,
        logs: [{ timestamp: '2026-01-01T12:00:00Z', source: 'app', service: 'sonarr', level: 'ERROR', message: 'Database is locked' }],
      }));
    const requests: Array<Record<string, unknown>> = [];
    const replies = [
      { text: 'A field this dashboard does not know' },
      {
        reply: 'The database is locked.',
        proposed_action: { type: 'restart_service', action_id: 7, title: 'Restart Sonarr', description: 'Restart Sonarr to release the lock.' },
      },
    ];
    await page.route('**/api/v1/auth/ai/support', route => {
      requests.push(route.request().postDataJSON());
      return json(route, replies[requests.length - 1]);
    });

    await page.goto('/?tab=services');
    const service = page.locator('article').filter({ has: page.getByRole('heading', { name: 'Sonarr', exact: true }) });
    await service.getByRole('button', { name: /^Logs$/ }).click();
    const dialog = page.getByRole('dialog', { name: /Service logs/i });
    await expect(dialog.getByText('Database is locked')).toBeVisible();

    const analyze = dialog.getByRole('button', { name: 'AI auto-debug', exact: true });
    const result = dialog.getByRole('region', { name: 'FlowAI diagnostic result' });
    await analyze.click();
    await expect(page.getByRole('alert').filter({ hasText: 'missing field `reply`' })).toBeVisible();
    await expect(result).toHaveCount(0);

    await analyze.click();
    await expect(result).toContainText('The database is locked.');
    await expect(result).toContainText('Restart Sonarr to release the lock.');

    expect(requests).toHaveLength(2);
    expect(requests[0].context_mode).toBe('logs');
    expect(requests[0].message).toContain('Database is locked');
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
        'LibreSpeed': {
          id: 'librespeed',
          status: 'running',
          default_port: 8980,
          active_port: 8980,
          external_access_enabled: true,
          public_domain: 'librespeed.apps.example.com',
          tls_enabled: true,
          managed_by: 'systemd',
          process: 'librespeed',
        },
        'Netdata': {
          id: 'netdata',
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

  test('shows an error when live telemetry cannot be read and keeps the last good sessions', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    const good = {
      servers: [{ provider: 'jellyfin', name: 'Atlas Jellyfin', status: 'connected', serverId: 'jf-1' }],
      liveSummary: { activeStreams: 1, directPlayCount: 1 },
      activeSessions: [
        { provider: 'jellyfin', sessionId: 'sess-1', itemName: 'Signal Lost', playMethod: 'DirectPlay', state: 'playing' },
      ],
      updatedAt: '2026-11-19T05:00:00Z',
    };
    const unreadable = { ...good, liveSummary: { activeStreams: 'one' } };
    let answer: unknown = unreadable;
    await page.route('**/api/v1/auth/streaming/dashboard?*', route => json(route, answer));

    await page.goto('/?tab=streaming');
    const alert = page.getByRole('alert').filter({ hasText: 'Live telemetry: Invalid API response' });
    const card = page.getByTestId('live-session-card').filter({ hasText: 'Signal Lost' });
    await expect(alert).toBeVisible();

    answer = good;
    const refresh = page.getByRole('button', { name: 'Refresh live sessions', exact: true });
    await refresh.click();
    await expect(card).toBeVisible();
    await expect(alert).toHaveCount(0);

    answer = unreadable;
    await refresh.click();
    await expect(alert).toBeVisible();
    await expect(card).toBeVisible();
  });

  test('drops the transcode progress when the MediaFlow stream is lost', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.route('**/api/v1/admin/mediaflow/queue', route => json(route, []));
    // One progress event, then the connection ends without a final event.
    await page.route('**/api/v1/auth/deploy/stream?*', route =>
      route.fulfill({
        contentType: 'text/event-stream',
        body: `data: ${JSON.stringify({ status: 'running', file: '/media/Pilot.mkv', progress: 40, message: 'Transcoding (40%)' })}\n\n`,
      }),
    );

    await page.goto('/?tab=mediaflow');
    await page.getByText('Scan and live telemetry').click();
    await page.getByRole('button', { name: 'Connect Live Stream' }).click();
    await expect(page.getByText('No active deployment stream. Connect again after starting work.')).toBeVisible();
    await expect(page.getByText('/media/Pilot.mkv')).toHaveCount(0);
  });

  test('reports a MediaFlow blueprint sync the dashboard cannot read as an error, and shows a readable one', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let serviceReads = 0;
    await page.route('**/api/v1/auth/services', route => {
      serviceReads += 1;
      return json(route, { Sonarr: { id: 'sonarr', status: 'running', version: '4.0', uptime: '1h' } });
    });
    await page.route('**/api/v1/auth/blueprints', route =>
      json(route, { blueprints: [{ app_name: 'sonarr', default_port: 8989, active_port: 8989 }] }),
    );
    const readable = {
      message: 'Blueprint synchronized successfully',
      result: { app_name: 'sonarr', config_applied: true, ingress_synced: true, hosts_synced: false, network_dns_synced: false },
    };
    let answer: unknown = { ...readable, result: { ...readable.result, config_applied: 'yes' } };
    await page.route('**/api/v1/admin/blueprints/sonarr/sync', route => json(route, answer));

    await page.goto('/?tab=mediaflow');
    // A stage without problems starts closed.
    await page.locator('#mediaflow-stage-3 > summary').click();
    const app = page.getByRole('article').filter({ has: page.getByRole('heading', { name: 'Sonarr', exact: true }) });
    const sync = app.getByRole('button', { name: 'Sync zero-touch configuration', exact: true, includeHidden: true });
    const outcome = app.getByText('Configuration: ');
    await expect(app).toBeVisible();
    const readsBefore = serviceReads;

    await clickAction(sync);
    await expect(page.getByText('Invalid API response')).toBeVisible();
    await expect(page.getByText('Application configuration synchronized.')).toHaveCount(0);
    await expect(outcome).toHaveCount(0);
    // The server did make the change, so the page loads its state again.
    await expect.poll(() => serviceReads).toBeGreaterThan(readsBefore);

    answer = readable;
    await clickAction(sync);
    await expect(page.getByText('Application configuration synchronized.')).toBeVisible();
    await expect(outcome).toBeVisible();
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
        },
        activeSessions: [
          {
            provider: 'jellyfin',
            sessionId: 'sess-r5-nonadmin',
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
            bandwidthMbps: 12.4,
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
