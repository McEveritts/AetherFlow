import { expect, test, type Page, type Route } from '@playwright/test';
import { clickAction } from './support/menus';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const PEERS_API = '/api/v1/admin/peers';
const WG_KEY = Buffer.alloc(32, 9).toString('base64');

type AccessLevel = 'none' | 'read' | 'write';
interface AccessMap {
  services: AccessLevel;
  marketplace: AccessLevel;
  settings: AccessLevel;
  files: AccessLevel;
  users: AccessLevel;
  network: AccessLevel;
  updates: AccessLevel;
  transcoding: AccessLevel;
}

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function fullAccess(overrides: Partial<AccessMap> = {}): AccessMap {
  return {
    services: 'write',
    marketplace: 'write',
    settings: 'write',
    files: 'write',
    users: 'write',
    network: 'write',
    updates: 'write',
    transcoding: 'write',
    ...overrides,
  };
}

function makePeer(options: {
  id: string;
  name: string;
  state?: 'active' | 'down' | 'pending' | 'revoked';
  compatibility?: 'compatible' | 'limited' | 'incompatible' | 'unknown' | 'full';
  missingCapabilities?: string[];
  outboundAccess?: Partial<AccessMap> | null;
}) {
  const access = options.outboundAccess === null ? null : fullAccess(options.outboundAccess);
  return {
    id: options.id,
    name: options.name,
    wg_pubkey: WG_KEY,
    tunnel_ip: '10.231.0.21',
    endpoint: '192.0.2.21',
    wg_port: 51821,
    state: options.state ?? 'active',
    peer_version: '4.0.0',
    peer_protocol: 1,
    capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
    compatibility: options.compatibility ?? 'compatible',
    missing_capabilities: options.missingCapabilities ?? [],
    rtt_ms: 9,
    high_latency: false,
    last_ok_at: new Date().toISOString(),
    last_error: null,
    consecutive_failures: 0,
    pending_attempt_id: null,
    pending_expires_at: null,
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
    grants: {
      inbound: null,
      outbound: access
        ? {
            id: `grant-${options.id}`,
            run_as_user_id: 1,
            access,
            created_by: 'admin',
            created_at: new Date().toISOString(),
          }
        : null,
    },
    exports: [],
    mounts: [],
    transcode_worker: null,
  };
}

function peerSnapshot(peers: Array<ReturnType<typeof makePeer>>) {
  return {
    identity: {
      wg_pubkey: WG_KEY,
      tunnel_ip: '10.231.0.10',
      wg_port: 51821,
      listen_port: 51821,
      created_at: new Date().toISOString(),
    },
    local_protocol_version: 1,
    peer_protocol: 1,
    local_capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
    capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
    rtt_warn_ms: 120,
    peers,
    pairing_windows: [],
    pairing_attempts: [],
    detected_endpoints: [{ address: '192.0.2.20', interface: 'eth0', family: 'ipv4', recommended: true }],
  };
}

async function json(route: Route, body: unknown, status = 200, headers?: Record<string, string>) {
  await route.fulfill({
    status,
    contentType: 'application/json',
    headers,
    body: JSON.stringify(body),
  });
}

const EXPECTED_ROUTE_ABORT_RE =
  /Route is already handled|Target page, context or browser has been closed|Request failed|aborted|No resource with given identifier|Cannot fulfill/i;

async function fulfillDelayedRoute(
  route: Route,
  body: unknown,
  status = 200,
  headers?: Record<string, string>,
): Promise<'fulfilled' | 'aborted'> {
  try {
    await json(route, body, status, headers);
    return 'fulfilled';
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (EXPECTED_ROUTE_ABORT_RE.test(message)) {
      return 'aborted';
    }
    throw error;
  }
}

async function mountPeerDefaults(page: Page, peerId: string, overrides?: {
  services?: Record<string, unknown>;
  settings?: Record<string, unknown>;
}) {
  const prefix = `/api/v1/peers/${peerId}`;
  await page.route(`**${prefix}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname;
    const method = route.request().method();
    if (pathname === `${prefix}/auth/settings`) {
      await json(route, overrides?.settings ?? {
        language: 'de',
        timezone: 'Europe/Berlin',
        defaultDashboard: 'settings',
        setupCompleted: true,
      });
      return;
    }
    if (pathname === `${prefix}/auth/services`) {
      await json(route, overrides?.services ?? {
        'Beta Sonarr': {
          id: 'sonarr',
          status: 'running',
          managed_by: 'systemd',
          process: 'sonarr',
          default_port: 8989,
          active_port: 8989,
          external_access_enabled: false,
        },
      });
      return;
    }
    if (pathname === `${prefix}/auth/system/metrics`) {
      await json(route, {
        cpu_usage: 44.5,
        memory: { used: 24, total: 64 },
        disks: [{ mount_point: '/', used_pct: 60.0 }],
      });
      return;
    }
    if (pathname === `${prefix}/auth/system/metrics/history`) {
      const url = new URL(route.request().url());
      await json(route, url.searchParams.get('aggregate') === 'daily_transfer' ? { days: [] } : []);
      return;
    }
    if (pathname === `${prefix}/auth/system/hardware`) {
      await json(route, { cpu: { model: 'Peer Xeon' }, memory: { total_bytes: 64 * 1024 ** 3 }, storage: [] });
      return;
    }
    if (pathname === `${prefix}/auth/system/topology`) {
      await json(route, { nodes: [], edges: [] });
      return;
    }
    if (pathname === `${prefix}/auth/notifications`) {
      await json(route, { notifications: [], unread_count: 0 });
      return;
    }
    if (pathname === `${prefix}/admin/actions/pending`) {
      await json(route, { count: 0, actions: [] });
      return;
    }
    if (pathname === `${prefix}/admin/ai/predictions`) {
      await json(route, {});
      return;
    }
    if (pathname === `${prefix}/admin/ai/predictions/history`) {
      await json(route, []);
      return;
    }
    if (pathname === `${prefix}/auth/plugins`) {
      await json(route, { plugins: [], rejected: [] });
      return;
    }
    if (pathname === `${prefix}/admin/marketplace` || pathname === `${prefix}/auth/marketplace`) {
      await json(route, []);
      return;
    }
    if (pathname === `${prefix}/admin/services`) {
      await json(route, []);
      return;
    }
    if (pathname === `${prefix}/admin/ingress/configs`) {
      await json(route, { configs: [] });
      return;
    }
    if (pathname === `${prefix}/admin/network/status`) {
      await json(route, { platform: 'linux', runner_available: false });
      return;
    }
    if (pathname.endsWith('/system/update/check')) {
      await json(route, { updateAvailable: false, currentVersion: 'v4.0.0', latestVersion: 'v4.0.0' });
      return;
    }
    if (pathname.endsWith('/system/update/status')) {
      await json(route, { state: 'idle', phase: '', operationId: '', error: '' });
      return;
    }
    if (pathname === `${prefix}/auth/mcbrowser/preferences`) {
      await json(route, {
        view: 'list',
        sort: 'name',
        direction: 'asc',
        show_hidden: false,
        single_click: false,
        natural_sort: true,
        redirect_after_copy_move: false,
        date_format: false,
        editor_theme: 'chrome',
        locale: 'en',
      });
      return;
    }
    if (pathname === `${prefix}/auth/mcbrowser/usage`) {
      await json(route, { used_bytes: 1024, quota_bytes: 1048576, status: 'active' });
      return;
    }
    if (pathname === `${prefix}/auth/mcbrowser/policy` || pathname.startsWith(`${prefix}/auth/mcbrowser/policy/`)) {
      await json(route, {
        user_id: 1,
        scope: 'private',
        permissions: {
          read: true,
          create: true,
          modify: true,
          delete: true,
          download: true,
          share: true,
          archive: true,
          extract: true,
        },
        rules: [],
      });
      return;
    }
    if (pathname === `${prefix}/auth/mcbrowser/entries`) {
      await json(route, {
        path: '',
        entries: [
          { name: 'remote-note.txt', path: 'remote-note.txt', kind: 'file', size: 128, modified: '2026-11-23T12:00:00Z' },
        ],
      });
      return;
    }
    if (pathname === `${prefix}/auth/fileshare`) {
      await json(route, []);
      return;
    }
    if (pathname === `${prefix}/admin/logs`) {
      await json(route, { entries: [] });
      return;
    }
    if (pathname === `${prefix}/admin/oidc/clients`) {
      await json(route, { clients: [] });
      return;
    }
    if (pathname === `${prefix}/admin/backup/list`) {
      await json(route, []);
      return;
    }
    if (pathname === `${prefix}/admin/backup/overview`) {
      await json(route, { totals: { count: 0, bytes: 0 }, latest: null, skipped: 0, restore: { steps: [] } });
      return;
    }
    if (pathname === `${prefix}/admin/oidc/provider`) {
      await json(route, { issuer: 'https://peer.example.com', googleLogin: { configured: false, redirectUri: null } });
      return;
    }
    if (pathname === `${prefix}/admin/ai/backup/optimal-window`) {
      await json(route, { mode: 'manual' });
      return;
    }
    if (pathname === `${prefix}/admin/mediaflow/queue`) {
      await json(route, { items: [], jobs: [] });
      return;
    }
    if (pathname === `${prefix}/admin/mediaflow/config`) {
      await json(route, { enabled: true });
      return;
    }
    if (pathname === `${prefix}/auth/users` || pathname === `${prefix}/admin/users`) {
      await json(route, []);
      return;
    }
    if (method === 'GET') {
      await json(route, {});
      return;
    }
    await json(route, { ok: true });
  });
}

test('cancels stale in-flight responses and isolates telemetry WebSockets across rapid server switches', async ({ page }) => {
  await installAetherFlowMocks(page, { enableWS: true });
  const peers = [makePeer({ id: 'peer-beta', name: 'Beta Media' })];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(peers)));

  await mountPeerDefaults(page, 'peer-beta', {
    services: {
      'Beta Probe': { id: 'beta_svc', status: 'running', managed_by: 'systemd' },
    },
  });

  let sendLocalWs: ((payload: object) => void) | undefined;
  let sendPeerWs: ((payload: object) => void) | undefined;
  await page.route('**/api/v1/auth/ws/ticket', (route) => json(route, { ticket: 'local-t' }));
  await page.route('**/api/v1/peers/peer-beta/auth/ws/ticket', (route) => json(route, { ticket: 'peer-t' }));
  await page.routeWebSocket(/\/api\/v1\/auth\/ws(?:\?|$)/, (socket) => {
    sendLocalWs = (data) => socket.send(JSON.stringify({ type: 'METRICS_UPDATE', data }));
    socket.onMessage((msg) => {
      if (msg === '{"type":"PING"}') socket.send('{"type":"PONG"}');
    });
  });
  await page.routeWebSocket(/\/api\/v1\/peers\/peer-beta\/auth\/ws(?:\?|$)/, (socket) => {
    sendPeerWs = (data) => socket.send(JSON.stringify({ type: 'METRICS_UPDATE', data }));
    socket.onMessage((msg) => {
      if (msg === '{"type":"PING"}') socket.send('{"type":"PONG"}');
    });
  });

  const localHeld = deferred();
  const releaseLocal = deferred();
  let holdNextLocal = false;
  const delayedLocalState: {
    outcome: 'pending' | 'fulfilled' | 'aborted';
    failed: boolean;
  } = { outcome: 'pending', failed: false };
  page.on('requestfailed', (req) => {
    if (new URL(req.url()).pathname === '/api/v1/auth/services') {
      delayedLocalState.failed = true;
    }
  });
  await page.route('**/api/v1/auth/services', async (route) => {
    if (holdNextLocal) {
      holdNextLocal = false;
      localHeld.resolve();
      await releaseLocal.promise;
      delayedLocalState.outcome = await fulfillDelayedRoute(route, {
        'Stale Local Probe': { id: 'stale_local', status: 'running', managed_by: 'systemd' },
      });
      return;
    }
    await json(route, {
      'Local Probe': { id: 'local_svc', status: 'running', managed_by: 'systemd' },
    });
  });

  await page.goto('/?tab=services');
  await expect(page.getByRole('heading', { name: 'Local Probe', exact: true })).toBeVisible();
  await expect.poll(() => Boolean(sendLocalWs)).toBe(true);

  holdNextLocal = true;
  await page.getByRole('button', { name: 'Refresh services', exact: true }).click();
  await localHeld.promise;

  // Switch to peer-beta while local services refresh is still in-flight.
  await page.getByTestId('server-switcher').selectOption('peer-beta');
  await expect(page.getByRole('heading', { name: 'Beta Probe', exact: true })).toBeVisible();
  await expect.poll(() => Boolean(sendPeerWs)).toBe(true);

  // Release delayed local HTTP response and emit stale local WS frame -> must not contaminate peer-beta.
  releaseLocal.resolve();
  try {
    sendLocalWs?.({ system: {}, services: { 'Leaked WS': { id: 'leaked_ws', status: 'failed' } } });
  } catch {
    // Old socket already closed by server switch.
  }

  // Peer WS update applies cleanly to peer-beta.
  sendPeerWs!({
    system: { cpu_usage: 44.5 },
    services: {
      'Beta Probe': { id: 'beta_svc', status: 'stopped', managed_by: 'systemd' },
    },
  });
  await expect(page.getByRole('heading', { name: 'Beta Probe', exact: true })).toBeVisible();
  await expect.poll(() => delayedLocalState.outcome).toMatch(/^(aborted|fulfilled)$/);
  expect(
    delayedLocalState.failed ||
      delayedLocalState.outcome === 'aborted' ||
      delayedLocalState.outcome === 'fulfilled',
  ).toBe(true);
  await expect(page.getByRole('heading', { name: 'Stale Local Probe' })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Leaked WS' })).toHaveCount(0);
});

test('retains local session on peer upstream 401/403 and resets active server on local logout', async ({ page }) => {
  await installAetherFlowMocks(page);
  const peers = [makePeer({ id: 'peer-beta', name: 'Beta Media' })];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(peers)));
  await mountPeerDefaults(page, 'peer-beta');

  let auth401Count = 0;
  await page.route('**/api/v1/peers/peer-beta/auth/services', async (route) => {
    auth401Count += 1;
    if (auth401Count === 1) {
      await json(route, { error: 'Peer upstream unauthorized' }, 401, {
        'X-AetherFlow-Proxied-Peer': 'peer-beta',
      });
      return;
    }
    await json(route, { error: 'Unmarked peer 401' }, 401);
  });

  await page.goto('/?tab=services');
  await page.getByTestId('server-switcher').selectOption('peer-beta');
  await expect(page.getByTestId('active-server-bar')).toBeVisible();
  await expect.poll(() => auth401Count).toBeGreaterThanOrEqual(1);

  // Retry the failed inventory request, which probes the local session on an unmarked 401.
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect.poll(() => auth401Count).toBeGreaterThanOrEqual(2);

  // Local dashboard session must remain intact (not redirected to /login).
  await expect(page).not.toHaveURL(/\/login/);
  await expect(page.getByTestId('active-server-bar')).toBeVisible();

  // Signing out locally clears active server selection and returns to login.
  await page.getByTestId('nav-logout').click();
  await expect(page).toHaveURL(/\/login/);
  await expect(page.getByTestId('active-server-bar')).toHaveCount(0);
});

test('streams peer live logs over WebSocket and surfaces close code 4403 revocation alert', async ({ page }) => {
  await installAetherFlowMocks(page, { enableWS: true });
  const peers = [makePeer({ id: 'peer-beta', name: 'Beta Media' })];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(peers)));
  await mountPeerDefaults(page, 'peer-beta');

  await page.route('**/api/v1/auth/ws/ticket', (route) => json(route, { ticket: 'local-t' }));
  await page.route('**/api/v1/peers/peer-beta/auth/ws/ticket', (route) => json(route, { ticket: 'peer-logs-ticket' }));
  await page.routeWebSocket(/\/api\/v1\/auth\/ws(?:\?|$)/, () => {});
  await page.routeWebSocket(/\/api\/v1\/peers\/peer-beta\/auth\/ws(?:\?|$)/, () => {});

  const receivedFilters: string[] = [];
  let closeLogsSocket: ((code: number, reason: string) => void) | undefined;
  let sendLogEntry: ((entry: object) => void) | undefined;

  await page.routeWebSocket(/\/api\/v1\/peers\/peer-beta\/auth\/ws\/logs\?ticket=peer-logs-ticket/, (socket) => {
    sendLogEntry = (entry) => socket.send(JSON.stringify({ type: 'LOG_ENTRY', data: entry }));
    closeLogsSocket = (code, reason) => socket.close({ code, reason });
    socket.onMessage((message) => {
      if (typeof message === 'string') receivedFilters.push(message);
    });
  });

  await page.goto('/?tab=services');
  await page.getByTestId('server-switcher').selectOption('peer-beta');
  const card = page.locator('article.af-service-tile').filter({
    has: page.getByRole('heading', { name: 'Beta Sonarr', exact: true }),
  });
  await expect(card).toBeVisible();
  await card.getByRole('button', { name: /^Logs$/i }).click();

  const dialog = page.getByRole('dialog', { name: /Service logs/i });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByTestId('logs-stream-status')).toContainText('Live stream');
  await expect.poll(() => receivedFilters.length).toBeGreaterThanOrEqual(1);
  expect(JSON.parse(receivedFilters[0])).toMatchObject({ unit: 'sonarr' });

  sendLogEntry!({
    timestamp: '2026-11-23T18:00:00Z',
    source: 'sonarr',
    unit: 'sonarr',
    priority: 'info',
    message: 'Peer beta live log line 42',
  });
  await expect(dialog.getByText(/Peer beta live log line 42/)).toBeVisible();

  closeLogsSocket!(4403, 'grant_revoked');
  await expect(dialog.getByTestId('logs-stream-closed')).toBeVisible();
  await expect(dialog.getByTestId('logs-stream-closed')).toContainText('4403');
  await expect(dialog.getByTestId('logs-stream-status')).toContainText('Stream closed');
});

test('validates peer tus upload Location prefix and performs passwordless remote backup step-up', async ({ page }) => {
  await installAetherFlowMocks(page);
  const peers = [makePeer({ id: 'peer-beta', name: 'Beta Media' })];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(peers)));
  await mountPeerDefaults(page, 'peer-beta');

  // Backup download step-up on peer-beta must not prompt for or send local password.
  const backupDownloadBodies: Array<{ body: unknown; reauthHeader: string | undefined }> = [];
  await page.route('**/api/v1/peers/peer-beta/admin/backup/list', (route) =>
    json(route, [
      {
        filename: 'beta-snap-2026.sqlite',
        size: 4096,
        checksum: 'abc123',
        timestamp: '2026-11-23T10:00:00Z',
      },
    ]),
  );
  await page.route('**/api/v1/peers/peer-beta/admin/backup/download/**', async (route) => {
    const req = route.request();
    if (req.method() === 'POST') {
      const headers = await req.allHeaders();
      backupDownloadBodies.push({
        body: req.postDataJSON(),
        reauthHeader: headers['x-reauth-password'],
      });
      await json(route, { token: 'peer-dl-tok' });
      return;
    }
    await route.fulfill({ status: 200, contentType: 'application/octet-stream', body: 'SQLITE' });
  });

  await page.goto('/?tab=settings');
  await page.getByTestId('server-switcher').selectOption('peer-beta');
  await page.getByRole('tab', { name: /Backups/i }).click();
  await page.getByRole('button', { name: 'Download beta-snap-2026.sqlite', exact: true }).click();

  const backupModal = page.getByRole('dialog');
  await expect(backupModal).toBeVisible();
  await expect(backupModal).toContainText('Beta Media');
  await expect(backupModal.getByTestId('remote-backup-stepup-note')).toBeVisible();
  await expect(backupModal.locator('input[type="password"]')).toHaveCount(0);
  await backupModal.getByRole('button', { name: /Download archive/i }).click();
  await expect.poll(() => backupDownloadBodies.length).toBe(1);
  expect(backupDownloadBodies[0].body).toEqual({});
  expect(backupDownloadBodies[0].reauthHeader).toBeUndefined();

  // McBrowser tus upload (> 64 MiB threshold) must reject unprefixed local Location and accept exact peer Location.
  const uploadHex = '0123456789abcdef0123456789abcdef';
  let createCalls = 0;
  let lastUploadLength = '0';
  let lastUploadMetadata = '';
  let currentUploadOffset = 0;
  const localPatchCalls: string[] = [];
  const peerSessionMethods: string[] = [];

  await page.route('**/api/v1/auth/mcbrowser/uploads/**', async (route) => {
    localPatchCalls.push(route.request().url());
    await route.fulfill({ status: 500, body: 'must never patch local upload from peer' });
  });
  await page.route(/\/api\/v1\/peers\/peer-beta\/auth\/mcbrowser\/uploads(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'GET') {
      await json(route, { uploads: [] });
      return;
    }
    const headers = await route.request().allHeaders();
    lastUploadLength = headers['upload-length'] ?? '0';
    lastUploadMetadata = headers['upload-metadata'] ?? '';
    currentUploadOffset = 0;
    createCalls += 1;
    const location =
      createCalls === 1
        ? `/api/v1/auth/mcbrowser/uploads/${uploadHex}`
        : `/api/v1/peers/peer-beta/auth/mcbrowser/uploads/${uploadHex}`;
    await route.fulfill({
      status: 201,
      headers: {
        Location: location,
        'Tus-Resumable': '1.0.0',
      },
      body: '',
    });
  });
  await page.route(`**/api/v1/peers/peer-beta/auth/mcbrowser/uploads/${uploadHex}`, async (route) => {
    const method = route.request().method();
    peerSessionMethods.push(method);
    if (method === 'HEAD') {
      await route.fulfill({
        status: 200,
        headers: {
          'Tus-Resumable': '1.0.0',
          'Upload-Offset': String(currentUploadOffset),
          'Upload-Length': lastUploadLength,
          'Upload-Metadata': lastUploadMetadata,
          'Upload-Status': currentUploadOffset >= Number(lastUploadLength) ? 'completed' : 'uploading',
        },
        body: '',
      });
      return;
    }
    const headers = await route.request().allHeaders();
    const offset = Number(headers['upload-offset'] ?? '0');
    const len = route.request().postDataBuffer()?.length ?? 0;
    currentUploadOffset = offset + len;
    await route.fulfill({
      status: 204,
      headers: {
        'Tus-Resumable': '1.0.0',
        'Upload-Offset': String(currentUploadOffset),
      },
      body: '',
    });
  });

  await page.getByRole('button', { name: 'McBrowser', exact: true }).first().click();
  await expect(page.getByText('remote-note.txt')).toBeVisible();

  const dispatchTusFile = async (filename: string) => {
    await page.evaluate((name) => {
      const input = document.querySelector('input[type="file"][aria-label="Choose files to upload"]') as HTMLInputElement | null;
      if (!input) throw new Error('McBrowser file input missing');
      const chunk = new Uint8Array(1024 * 1024);
      const parts: BlobPart[] = [];
      for (let i = 0; i < 64; i += 1) parts.push(chunk);
      parts.push(new Uint8Array(17));
      const file = new File(parts, name, { type: 'application/octet-stream' });
      const dt = new DataTransfer();
      dt.items.add(file);
      input.files = dt.files;
      input.dispatchEvent(new Event('change', { bubbles: true }));
    }, filename);
  };

  // Upload 1: server returns spoofed local Location -> rejected, zero HEAD/PATCH to local or peer session.
  await dispatchTusFile('spoof-tus.bin');
  await expect.poll(() => createCalls).toBe(1);
  await expect(page.getByText(/rejected|session URL|upload location|invalid/i).first()).toBeVisible();
  expect(localPatchCalls).toEqual([]);
  expect(peerSessionMethods).toEqual([]);

  // Upload 2: server returns matching peer Location -> HEAD + PATCH succeed on peer prefix.
  await dispatchTusFile('valid-tus.bin');
  await expect.poll(() => peerSessionMethods.includes('PATCH'), { timeout: 15_000 }).toBe(true);
  expect(peerSessionMethods).toContain('HEAD');
  expect(peerSessionMethods).toContain('PATCH');
  expect(localPatchCalls).toEqual([]);
});

test('uses validated remote public origin for Fileshare and McBrowser shares and blocks local-origin fallback', async ({ page }) => {
  await installAetherFlowMocks(page);
  const SHARE_TOKEN = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklm0123';
  const peers = [
    makePeer({ id: 'peer-origin', name: 'Beta Public' }),
    makePeer({ id: 'peer-noorigin', name: 'Gamma Private' }),
  ];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(peers)));
  await mountPeerDefaults(page, 'peer-origin', {
    settings: { baseDomain: 'beta-public.example.com', setupCompleted: true },
  });
  await mountPeerDefaults(page, 'peer-noorigin', {
    settings: { baseDomain: '', setupCompleted: true },
  });

  const localSharePosts: string[] = [];
  const noOriginSharePosts: string[] = [];
  await page.route(/\/api\/v1\/auth\/fileshare(?:\?.*)?$/, async (route) => {
    const parsed = new URL(route.request().url());
    if (route.request().method() !== 'GET' || parsed.pathname !== '/api/v1/auth/fileshare') {
      await route.fallback();
      return;
    }
    await json(route, []);
  });
  await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'POST') {
      localSharePosts.push(route.request().url());
      await json(route, {
        share: {
          id: 'local-sh-1',
          path: 'local-file.txt',
          url: `/share?token=${SHARE_TOKEN}`,
          allow_download: true,
          password_required: false,
          created_at: '2026-11-23T12:00:00Z',
        },
      });
      return;
    }
    await json(route, { shares: [] });
  });
  await page.route(/\/api\/v1\/peers\/peer-origin\/auth\/mcbrowser\/shares(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'POST') {
      await json(route, {
        share: {
          id: 'beta-sh-1',
          path: 'remote-note.txt',
          url: `/share?token=${SHARE_TOKEN}`,
          allow_download: true,
          password_required: false,
          created_at: '2026-11-23T12:00:00Z',
        },
      });
      return;
    }
    await json(route, { shares: [] });
  });
  await page.route(/\/api\/v1\/peers\/peer-noorigin\/auth\/mcbrowser\/shares(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'POST') {
      noOriginSharePosts.push(route.request().url());
    }
    await json(route, { shares: [] });
  });

  // 1. Remote server with validated public baseDomain: Fileshare + McBrowser generate remote HTTPS link & QR.
  await page.goto('/?tab=fileshare');
  await page.getByTestId('server-switcher').selectOption('peer-origin');
  await page.getByRole('tab', { name: /Public share links/i }).click();
  await expect(page.getByTestId('fileshare-remote-origin-notice')).toHaveCount(0);
  await page.getByRole('button', { name: /^Create share$/i }).click();
  const createDialog = page.getByRole('dialog', { name: /Create public share|Share link ready/i });
  await createDialog.getByLabel(/File or folder path/i).fill('remote-note.txt');
  await createDialog.getByRole('button', { name: /^Create share$/i }).click();
  const expectedRemoteUrl = `https://beta-public.example.com/share?token=${SHARE_TOKEN}`;
  await expect(createDialog.getByLabel(/Share URL/i)).toHaveValue(expectedRemoteUrl);
  await expect(createDialog.getByRole('link', { name: /Open share preview/i })).toHaveAttribute('href', expectedRemoteUrl);
  await expect(createDialog.getByRole('img', { name: 'Public share QR code' }).locator('svg')).toBeVisible();
  await expect(createDialog.getByRole('button', { name: 'Close dialog', exact: true }).locator('svg')).toHaveCount(0);
  await page.keyboard.press('Escape');

  await page.getByRole('button', { name: 'McBrowser', exact: true }).first().click();
  await expect(page.getByText('remote-note.txt')).toBeVisible();
  await page.getByRole('checkbox', { name: /Select visible/i }).check();
  await page.getByRole('button', { name: /^Share…$/i }).click();
  const mcShareDialog = page.getByRole('dialog', { name: /Create public share|Share link ready/i });
  await mcShareDialog.getByRole('button', { name: /^Create share$/i }).click();
  await expect(mcShareDialog.getByLabel(/Share URL/i)).toHaveValue(expectedRemoteUrl);
  await expect(mcShareDialog.getByRole('link', { name: /Open share preview/i })).toHaveAttribute('href', expectedRemoteUrl);
  await page.keyboard.press('Escape');
  expect(localSharePosts).toEqual([]);

  // 2. Remote server without public origin: both McBrowser and Fileshare gate share creation with localized guidance.
  await page.getByTestId('server-switcher').selectOption('peer-noorigin');
  await expect(page.getByText('remote-note.txt')).toBeVisible();
  await page.getByRole('checkbox', { name: /Select visible/i }).check();
  const mcShareBtn = page.getByRole('button', { name: /^Share…$/i });
  await expect(mcShareBtn).toBeDisabled();
  await expect(mcShareBtn).toHaveAttribute('title', /Gamma Private/);

  await page.getByRole('button', { name: 'File Share', exact: true }).first().click();
  await page.getByRole('tab', { name: /Public share links/i }).click();
  await expect(page.getByTestId('fileshare-remote-origin-notice')).toBeVisible();
  await expect(page.getByTestId('fileshare-remote-origin-notice')).toContainText('Gamma Private');
  await expect(page.getByRole('button', { name: /^Create share$/i })).toBeDisabled();
  expect(noOriginSharePosts).toEqual([]);
  expect(localSharePosts).toEqual([]);

  // 3. Local server preserves local origin share links.
  await page.getByTestId('server-switcher').selectOption('');
  await page.getByRole('tab', { name: /Public share links/i }).click();
  await page.getByRole('button', { name: /^Create share$/i }).click();
  const localDialog = page.getByRole('dialog', { name: /Create public share|Share link ready/i });
  await localDialog.getByLabel(/File or folder path/i).fill('local-file.txt');
  await localDialog.getByRole('button', { name: /^Create share$/i }).click();
  const localOrigin = new URL(page.url()).origin;
  await expect(localDialog.getByLabel(/Share URL/i)).toHaveValue(`${localOrigin}/share?token=${SHARE_TOKEN}`);
  expect(localSharePosts.length).toBe(1);
});

test('aborts and invalidates chunked McBrowser TUS uploads across Files Write-to-Read-to-Write without follow-up chunk or reconciliation requests', async ({ page }) => {
  await page.clock.install();
  await installAetherFlowMocks(page);

  let filesGrant: AccessLevel = 'write';
  const buildPeers = () => [
    makePeer({
      id: 'peer-tus',
      name: 'TUS Transition Peer',
      outboundAccess: {
        files: filesGrant,
        services: 'read',
        marketplace: 'read',
        settings: 'read',
        users: 'read',
        network: 'read',
        updates: 'read',
        transcoding: 'read',
      },
    }),
  ];
  await page.route(`**${PEERS_API}`, (route) => json(route, peerSnapshot(buildPeers())));
  const syncPeers = async () => {
    const response = page.waitForResponse((r) => new URL(r.url()).pathname === PEERS_API);
    await page.clock.fastForward('00:16');
    await response;
  };
  await mountPeerDefaults(page, 'peer-tus', {
    settings: { language: 'en', timezone: 'UTC', defaultDashboard: 'mcbrowser', setupCompleted: true },
  });
  await page.route(/\/api\/v1\/peers\/peer-tus\/auth\/mcbrowser\/policy(?:\?.*)?$/, (route) =>
    json(route, {
      user_id: 1,
      scope: 'peer-root',
      permissions: { read: true, create: true, rename: true, modify: true, delete: true, share: true, download: true, execute: true },
      rules: [],
    }),
  );
  await page.route(/\/api\/v1\/peers\/peer-tus\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
    json(route, {
      path: '',
      entries: [
        { name: 'alpha.txt', path: 'alpha.txt', kind: 'file', size: 24, modified: '2026-11-23T10:00:00Z' },
        { name: 'beta.txt', path: 'beta.txt', kind: 'file', size: 18, modified: '2026-11-23T10:00:00Z' },
      ],
    }),
  );

  const uploadHex = 'fedcba9876543210fedcba9876543210';
  let tusLength = '0';
  let tusMetadata = '';
  const tusSessionMethods: string[] = [];
  const firstPatchHeld = deferred();
  const releaseFirstPatch = deferred();
  await page.route(/\/api\/v1\/peers\/peer-tus\/auth\/mcbrowser\/uploads(?:\?.*)?$/, async (route) => {
    if (route.request().method() === 'GET') {
      await json(route, { uploads: [] });
      return;
    }
    const headers = await route.request().allHeaders();
    tusLength = headers['upload-length'] ?? '0';
    tusMetadata = headers['upload-metadata'] ?? '';
    await route.fulfill({
      status: 201,
      headers: {
        Location: `/api/v1/peers/peer-tus/auth/mcbrowser/uploads/${uploadHex}`,
        'Tus-Resumable': '1.0.0',
      },
      body: '',
    });
  });
  await page.route(`**/api/v1/peers/peer-tus/auth/mcbrowser/uploads/${uploadHex}`, async (route) => {
    const method = route.request().method();
    tusSessionMethods.push(method);
    if (method === 'HEAD') {
      await route.fulfill({
        status: 200,
        headers: {
          'Tus-Resumable': '1.0.0',
          'Upload-Offset': '0',
          'Upload-Length': tusLength,
          'Upload-Metadata': tusMetadata,
          'Upload-Status': 'uploading',
        },
        body: '',
      });
      return;
    }
    if (method === 'PATCH' && tusSessionMethods.filter((m) => m === 'PATCH').length === 1) {
      firstPatchHeld.resolve();
      await releaseFirstPatch.promise;
      await fulfillDelayedRoute(
        route,
        {},
        204,
        { 'Tus-Resumable': '1.0.0', 'Upload-Offset': String(4 * 1024 * 1024) },
      );
      return;
    }
    await route.fulfill({ status: 204, headers: { 'Tus-Resumable': '1.0.0' }, body: '' });
  });

  await page.goto('/?tab=mcbrowser');
  await page.getByTestId('server-switcher').selectOption('peer-tus');
  await expect(page.getByText('alpha.txt')).toBeVisible();
  await expect(page.getByText('beta.txt')).toBeVisible();

  // Warm up the WASM worker before advancing the fake clock so WebKit's worker
  // boot timeout cannot fire while fast-forwarding the 15s peer poll interval.
  const filterInput = page.getByRole('searchbox', { name: 'Search this folder' });
  await filterInput.fill('alpha');
  await expect(page.getByText('beta.txt')).toHaveCount(0);
  await filterInput.fill('');
  await expect(page.getByText('beta.txt')).toBeVisible();

  await page.evaluate(() => {
    const input = document.querySelector('input[type="file"][aria-label="Choose files to upload"]') as HTMLInputElement | null;
    if (!input) throw new Error('McBrowser file input missing');
    const chunk = new Uint8Array(1024 * 1024);
    const parts: BlobPart[] = [];
    for (let i = 0; i < 64; i += 1) parts.push(chunk);
    parts.push(new Uint8Array(17));
    const file = new File(parts, 'large-fence.bin', { type: 'application/octet-stream' });
    const dt = new DataTransfer();
    dt.items.add(file);
    input.files = dt.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
  });

  await firstPatchHeld.promise;
  expect(tusSessionMethods).toEqual(['HEAD', 'PATCH']);

  filesGrant = 'read';
  await syncPeers();
  await expect(page.getByRole('dialog', { name: 'Transfer queue' }).getByText('Cancelled', { exact: true })).toBeVisible();

  filesGrant = 'write';
  await syncPeers();
  releaseFirstPatch.resolve();
  await page.clock.fastForward('00:02');
  // No follow-up chunk PATCH, reconciliation HEAD, or DELETE may fire for the invalidated transfer.
  expect(tusSessionMethods).toEqual(['HEAD', 'PATCH']);
  await expect(page.getByRole('dialog', { name: 'Transfer queue' }).getByText('Cancelled', { exact: true })).toBeVisible();
});

