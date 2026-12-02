import { expect, test, type Page, type Route } from '@playwright/test';
import {
  buildRunnerUnavailableNetworkStatus,
  installAetherFlowMocks,
  installOutlineMocks,
  type OutlineFixtureState,
  type OutlineMockHttpError,
  type OutlineMockRecorder,
} from './support/mockAetherFlow';
import { clickAction } from './support/menus';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((res) => {
    resolve = res;
  });
  return { promise, resolve };
}

function json(route: Route, body: unknown, status = 200) {
  return route.fulfill({
    status,
    contentType: 'application/json',
    body: JSON.stringify(body),
  });
}

function buildRichNetworkStatus(nowMs = Date.now(), overrides: {
  wgServiceState?: string;
  tsServiceState?: string;
  tsExitNode?: string;
  tsAdvertiseExit?: boolean;
  wgAvailable?: boolean;
  tsAvailable?: boolean;
} = {}) {
  const isoAgo = (ms: number) => new Date(nowMs - ms).toISOString();
  const wgServiceState = overrides.wgServiceState ?? 'active';
  const tsServiceState = overrides.tsServiceState ?? 'active';
  const tsExitNode = overrides.tsExitNode ?? '';
  const tsAdvertiseExit = overrides.tsAdvertiseExit ?? true;
  const wgAvailable = overrides.wgAvailable ?? true;
  const tsAvailable = overrides.tsAvailable ?? true;

  return {
    platform: 'linux',
    runner_available: true,
    checked_at: isoAgo(5_000),
    wireguard_available: wgAvailable,
    tailscale_available: tsAvailable,
    wireguard: {
      installed: wgAvailable,
      config_available: wgAvailable,
      interface: 'wg0',
      state: wgAvailable ? 'running' : 'not_installed',
      service_state: wgServiceState,
      listen_port: '51820',
      address: ['10.66.66.1/24', 'fd42:42:42::1/64'],
      public_key: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
      next_ip: '10.66.66.7/32',
      peers: wgAvailable
        ? [
            {
              name: '',
              public_key: 'DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD=',
              allowed_ips: '10.66.66.5/32',
              endpoint: '',
              latest_handshake: 0,
              transfer_rx: '0',
              transfer_tx: '0',
              persistent_keepalive: 25,
              persistent: true,
              active: false,
            },
            {
              name: 'studio-gateway',
              public_key: 'CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=',
              allowed_ips: '10.66.66.4/32',
              endpoint: '192.0.2.19:51820',
              latest_handshake: Math.floor((nowMs - 2 * 3600_000) / 1000),
              transfer_rx: String(214_748_364_800),
              transfer_tx: String(310_421_123_456),
              persistent_keepalive: 25,
              persistent: true,
              active: false,
            },
            {
              name: 'ephemeral-debug',
              public_key: 'EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE=',
              allowed_ips: '10.66.66.6/32',
              endpoint: '198.51.100.77:51820',
              latest_handshake: Math.floor((nowMs - 65_000) / 1000),
              transfer_rx: String(314_572_800),
              transfer_tx: String(125_829_120),
              persistent_keepalive: 25,
              persistent: false,
              active: true,
            },
            {
              name: 'alex-workstation',
              public_key: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=',
              allowed_ips: '10.66.66.2/32, fd42:42:42::2/128',
              endpoint: '198.51.100.14:53142',
              latest_handshake: Math.floor((nowMs - 14_000) / 1000),
              transfer_rx: String(48_318_382_080),
              transfer_tx: String(192_414_534_860),
              persistent_keepalive: 25,
              persistent: true,
              active: true,
            },
            {
              name: 'maya-mobile',
              public_key: 'FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF=',
              allowed_ips: '10.66.66.3/32',
              endpoint: '203.0.113.88:41904',
              latest_handshake: Math.floor((nowMs - 42_000) / 1000),
              transfer_rx: String(12_884_901_888),
              transfer_tx: String(64_424_509_440),
              persistent_keepalive: 25,
              persistent: true,
              active: true,
            },
          ]
        : [],
    },
    tailscale: {
      installed: tsAvailable,
      state: tsAvailable ? 'running' : 'not_installed',
      backend_state: tsAvailable ? 'Running' : 'Unknown',
      service_state: tsServiceState,
      tailnet_name: 'atlas-mesh.ts.net',
      magic_dns: true,
      magic_dns_suffix: 'atlas-mesh.ts.net',
      version: '1.80.2-t84c912b',
      health: ['Subnet route 198.51.100.0/24 is awaiting approval in the Tailscale admin console.'],
      accept_routes: true,
      advertise_exit_node: tsAdvertiseExit,
      exit_node: tsExitNode,
      exit_node_allow_lan_access: false,
      advertised_routes: ['10.66.66.0/24', '198.51.100.0/24'],
      approved_routes: ['10.66.66.0/24'],
      route_approval: 'managed_in_admin_console',
      self: {
        id: 'self-atlas',
        hostname: 'atlas',
        dns_name: 'atlas.atlas-mesh.ts.net',
        tailscale_ip: '100.64.0.10',
        tailscale_ips: ['100.64.0.10', 'fd7a:115c:a1e0::10'],
        os: 'linux',
        online: true,
        active: true,
        connection: 'direct',
        relay: 'fra',
        last_handshake: isoAgo(12_000),
        last_seen: '',
        key_expiry: new Date(nowMs + 10 * 86_400_000).toISOString(),
        key_expired: false,
        exit_node: false,
        exit_node_option: true,
        rx_bytes: 118_540_220_000,
        tx_bytes: 204_880_110_000,
        primary_routes: ['10.66.66.0/24'],
        tags: ['tag:server'],
      },
      peers: [
        {
          id: 'peer-alex-laptop',
          hostname: 'alex-laptop',
          dns_name: 'alex-laptop.atlas-mesh.ts.net',
          tailscale_ip: '100.64.0.44',
          tailscale_ips: ['100.64.0.44'],
          online: false,
          active: false,
          os: 'macOS',
          connection: '',
          relay: '',
          last_handshake: '',
          last_seen: isoAgo(3 * 3600_000),
          key_expiry: new Date(nowMs + 60 * 86_400_000).toISOString(),
          key_expired: false,
          exit_node: false,
          exit_node_option: false,
          rx_bytes: 2_140_880_000,
          tx_bytes: 918_420_000,
          primary_routes: [],
          tags: [],
        },
        {
          id: 'peer-vega',
          hostname: 'vega',
          dns_name: 'vega.atlas-mesh.ts.net',
          tailscale_ip: '100.64.0.22',
          tailscale_ips: ['100.64.0.22'],
          online: true,
          active: true,
          os: 'linux',
          connection: 'relay',
          relay: 'nyc',
          last_handshake: isoAgo(52_000),
          last_seen: '',
          key_expiry: new Date(nowMs + 90 * 86_400_000).toISOString(),
          key_expired: false,
          exit_node: false,
          exit_node_option: true,
          rx_bytes: 14_920_445_000,
          tx_bytes: 6_310_992_100,
          primary_routes: [],
          tags: ['tag:exit-node'],
        },
        {
          id: 'peer-nova',
          hostname: 'nova',
          dns_name: 'nova.atlas-mesh.ts.net',
          tailscale_ip: '100.64.0.21',
          tailscale_ips: ['100.64.0.21'],
          online: true,
          active: true,
          os: 'linux',
          connection: 'direct',
          relay: 'fra',
          last_handshake: isoAgo(18_000),
          last_seen: '',
          key_expiry: new Date(nowMs + 145 * 86_400_000).toISOString(),
          key_expired: false,
          exit_node: false,
          exit_node_option: true,
          rx_bytes: 28_450_120_320,
          tx_bytes: 94_120_884_112,
          primary_routes: ['10.70.0.0/24'],
          tags: ['tag:server'],
        },
        {
          id: 'peer-orion-archive',
          hostname: 'orion-archive',
          dns_name: 'orion-archive.atlas-mesh.ts.net',
          tailscale_ip: '100.64.0.55',
          tailscale_ips: ['100.64.0.55'],
          online: false,
          active: false,
          os: 'linux',
          connection: '',
          relay: '',
          last_handshake: '',
          last_seen: isoAgo(26 * 3600_000),
          key_expiry: isoAgo(4 * 86_400_000),
          key_expired: true,
          exit_node: false,
          exit_node_option: false,
          rx_bytes: 512_000_000,
          tx_bytes: 128_000_000,
          primary_routes: [],
          tags: ['tag:backup'],
        },
      ],
    },
  };
}

const RICH_INGRESS = {
  configs: [
    { appName: 'jellyfin', publicDomain: 'jellyfin.atlas.example.com', externalAccessEnabled: true, tlsEnabled: true, listenPort: 8096 },
    { appName: 'grafana', publicDomain: 'grafana.atlas.example.com', externalAccessEnabled: true, tlsEnabled: true, listenPort: 3000 },
    { appName: 'librespeed', publicDomain: 'speed.atlas.example.com', externalAccessEnabled: true, tlsEnabled: false, listenPort: 8988 },
    { appName: 'vaultwarden', publicDomain: '', externalAccessEnabled: false, tlsEnabled: false, listenPort: 8222 },
    { appName: 'sonarr', publicDomain: '', externalAccessEnabled: false, tlsEnabled: false, listenPort: 8989 },
  ],
};

async function installRichNetworkFixtures(
  page: Page,
  statusPayload: Record<string, unknown> = buildRichNetworkStatus(),
  ingressPayload: Record<string, unknown> = RICH_INGRESS,
  outlineVariant: OutlineFixtureState = 'running',
  outlineOptions: {
    statusHttpError?: OutlineMockHttpError | null;
    createWarning?: string | null;
  } = {},
): Promise<OutlineMockRecorder> {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const outlineRecorder = await installOutlineMocks(page, {
    variant: outlineVariant,
    ...outlineOptions,
  });
  await page.route('**/api/v1/auth/settings', (route) =>
    json(route, {
      revision: 1,
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
      baseDomain: 'atlas.example.com',
    }),
  );
  await page.route('**/api/v1/admin/network/status', (route) => json(route, statusPayload));
  await page.route('**/api/v1/admin/ingress/configs', (route) => json(route, ingressPayload));
  await page.route('**/api/v1/admin/services', (route) =>
    json(route, {
      services: [
        { id: 'apache2', name: 'apache2', process: 'apache2', status: 'active' },
        { id: 'af-certbot-sync', name: 'af-certbot-sync', process: 'af-certbot-sync', status: 'active' },
      ],
    }),
  );
  await page.route(/\/api\/v1\/admin\/network\/diagnostics(?:\?.*)?$/, (route) =>
    json(route, {
      checks: [
        { name: 'WireGuard kernel module', ok: true, detail: 'wg0 up · 51820/UDP bound' },
        { name: 'IP forwarding', ok: false, detail: 'net.ipv4.ip_forward=0' },
        { name: 'Subnet route approval', detail: '198.51.100.0/24 pending in admin console' },
        { name: 'Interface address', detail: 'wg0 bound on 10.66.66.1/24' },
      ],
      logs: '[atlas] wg0: listening on UDP 51820\n[atlas] tailscaled: connected via DERP(fra)',
    }),
  );
  return outlineRecorder;
}

async function mountRemotePeerBeta(page: Page, remoteOutlineRequests: string[] = []) {
  const wgKey = Buffer.alloc(32, 9).toString('base64');
  const nowIso = new Date().toISOString();
  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, (route) =>
    json(route, {
      identity: {
        wg_pubkey: wgKey,
        tunnel_ip: '10.231.0.10',
        wg_port: 51821,
        listen_port: 51821,
        created_at: nowIso,
      },
      local_protocol_version: 1,
      peer_protocol: 1,
      local_capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
      capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
      rtt_warn_ms: 120,
      peers: [
        {
          id: 'peer-beta',
          name: 'beta.example.com',
          wg_pubkey: wgKey,
          tunnel_ip: '10.231.0.21',
          endpoint: '192.0.2.21',
          wg_port: 51821,
          state: 'active',
          peer_version: '4.0.4',
          peer_protocol: 1,
          capabilities: ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'],
          compatibility: 'compatible',
          missing_capabilities: [],
          rtt_ms: 9,
          high_latency: false,
          last_ok_at: nowIso,
          last_error: null,
          consecutive_failures: 0,
          pending_attempt_id: null,
          pending_expires_at: null,
          created_at: nowIso,
          updated_at: nowIso,
          grants: {
            inbound: null,
            outbound: {
              id: 'grant-peer-beta',
              run_as_user_id: 1,
              access: {
                services: 'write',
                marketplace: 'write',
                settings: 'write',
                files: 'write',
                users: 'write',
                network: 'write',
                updates: 'write',
                transcoding: 'write',
              },
              created_by: 'admin',
              created_at: nowIso,
            },
          },
          exports: [],
          mounts: [],
          transcode_worker: null,
        },
      ],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [],
    }),
  );

  const peerPrefix = '/api/v1/peers/peer-beta';
  await page.route(`**${peerPrefix}/**`, async (route) => {
    const pathname = new URL(route.request().url()).pathname;
    if (pathname.includes('/outline')) {
      remoteOutlineRequests.push(`${route.request().method()} ${pathname}`);
      await json(route, { code: 'PEER_ROUTE_FORBIDDEN', message: 'Forbidden on peer' }, 403);
      return;
    }
    if (pathname === `${peerPrefix}/admin/network/status`) {
      await json(route, buildRichNetworkStatus());
      return;
    }
    if (pathname === `${peerPrefix}/admin/ingress/configs`) {
      await json(route, RICH_INGRESS);
      return;
    }
    if (pathname === `${peerPrefix}/admin/services`) {
      await json(route, { services: [] });
      return;
    }
    if (pathname === `${peerPrefix}/auth/settings`) {
      await json(route, { revision: 1, language: 'en', timezone: 'UTC', setupCompleted: true, baseDomain: 'beta.example.com' });
      return;
    }
    await json(route, {});
  });
}

test.describe('Network control plane', () => {
  test('renders Network summary strip tiles, tab switching, keyboard arrows, and single primary button rule', async ({ page }) => {
    await installRichNetworkFixtures(page);
    await page.goto('/?tab=network');

    const summary = page.getByRole('region', { name: 'Network summary', exact: true });
    await expect(summary).toBeVisible();

    const wgTile = page.getByTestId('net-summary-wireguard');
    const wgPeersTile = page.getByTestId('net-summary-wg-peers');
    const tsTile = page.getByTestId('net-summary-tailscale');
    const tailnetTile = page.getByTestId('net-summary-tailnet');
    const accessTile = page.getByTestId('net-summary-access');

    await expect(wgTile).toContainText('Running');
    await expect(wgTile).toContainText('wg0');
    await expect(wgTile).toContainText('51820/UDP');

    await expect(wgPeersTile).toContainText('3 / 5 connected');
    await expect(wgPeersTile).toContainText('1 never connected');

    await expect(tsTile).toContainText('Running');
    await expect(tsTile).toContainText('atlas');
    await expect(tsTile).toContainText('100.64.0.10');

    await expect(tailnetTile).toContainText('2 / 4 online');
    await expect(tailnetTile).toContainText('Direct routing');
    await expect(tailnetTile).toContainText('Offers exit node');

    await expect(accessTile).toContainText('3 public');
    await expect(accessTile).toContainText('2 TLS · 5 apps');

    const wgTab = page.getByRole('tab', { name: 'WireGuard', exact: true });
    const tsTab = page.getByRole('tab', { name: 'Tailscale', exact: true });
    const accessTab = page.getByRole('tab', { name: 'External access', exact: true });
    const diagTab = page.getByRole('tab', { name: 'Diagnostics', exact: true });

    await expect(wgTab).toHaveAttribute('aria-selected', 'true');
    await expect(tsTab).toBeVisible();
    // C7: only WireGuard has a visible .af-btn-primary ("Create peer"); the other 3 tabs have 0.
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveText(['Create peer']);

    // Keyboard arrow navigation across every tab in the tab strip.
    const tabList = page.getByRole('tablist').first();
    const tabButtons = tabList.getByRole('tab');
    const tabCount = await tabButtons.count();
    expect(tabCount).toBeGreaterThanOrEqual(4);

    await wgTab.focus();
    for (let i = 1; i < tabCount; i += 1) {
      await page.keyboard.press('ArrowRight');
      const currentTab = tabButtons.nth(i);
      await expect(currentTab).toBeFocused();
      await expect(currentTab).toHaveAttribute('aria-selected', 'true');
      const primaryCount = await page.locator('#main-content .af-btn-primary').filter({ visible: true }).count();
      const tabText = (await currentTab.textContent())?.trim() ?? '';
      if (tabText === 'Tailscale' || tabText === 'External access' || tabText === 'Diagnostics') {
        expect(primaryCount, `${tabText} must have 0 visible .af-btn-primary`).toBe(0);
      } else {
        expect(primaryCount, `${tabText} must have at most 1 visible .af-btn-primary`).toBeLessThanOrEqual(1);
      }
    }

    await expect(diagTab).toBeFocused();
    await expect(diagTab).toHaveAttribute('aria-selected', 'true');

    await page.keyboard.press('ArrowLeft');
    await expect(accessTab).toBeFocused();
    await expect(accessTab).toHaveAttribute('aria-selected', 'true');

    // Click back to WireGuard.
    await wgTab.click();
    await expect(wgTab).toHaveAttribute('aria-selected', 'true');
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveText(['Create peer']);
  });

  test('starts on Tailscale tab when WireGuard is unavailable and Tailscale is available', async ({ page }) => {
    await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(Date.now(), { wgAvailable: false, tsAvailable: true }),
    );
    await page.goto('/?tab=network');

    await expect(page.getByRole('tab', { name: 'Tailscale', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByRole('grid', { name: 'Tailscale mesh peers', exact: true })).toBeVisible();
  });

  test('renders runner unavailable D3 contract: single notice, dashes on VPN/Outline tiles, Unavailable tags, disabled daemon actions, and empty grid text', async ({ page }) => {
    await installRichNetworkFixtures(
      page,
      buildRunnerUnavailableNetworkStatus(Date.now()),
      RICH_INGRESS,
      'running',
      {
        statusHttpError: {
          status: 503,
          code: 'OUTLINE_UNAVAILABLE',
          message: 'Privileged runner is unavailable; check aetherflow-runner',
        },
      },
    );
    await page.goto('/?tab=network');

    // D3: exactly ONE visible runner notice above the strip; no duplicates inside tabs.
    const notices = page.locator('.af-network .af-notice').filter({ visible: true });
    await expect(notices).toHaveCount(1);
    const warnNotice = notices.first();
    await expect(warnNotice).toBeVisible();
    await expect(warnNotice).toHaveClass(/af-notice-warn/);
    await expect(warnNotice).toContainText('Privileged VPN runner is unavailable');

    // D3: all 5 VPN summary tiles (including Outline) show "—"; External access still shows ingress data.
    for (const testId of [
      'net-summary-wireguard',
      'net-summary-wg-peers',
      'net-summary-tailscale',
      'net-summary-tailnet',
      'net-summary-outline',
    ]) {
      await expect(page.getByTestId(testId)).toContainText('—');
    }
    await expect(page.getByTestId('net-summary-access')).toContainText('3 public');

    // D3 on WireGuard tab: head shows "Unavailable" (.af-tag, never "Not installed"), facts show "—",
    // daemon buttons are disabled with explanatory title, and peer grid shows runner-down empty text.
    const wgPanel = page.getByRole('tabpanel', { name: 'WireGuard', exact: true });
    await expect(wgPanel.locator('.af-section-head .af-tag')).toHaveText('Unavailable');
    await expect(wgPanel).not.toContainText('Not installed');
    const wgFactValues = await wgPanel.locator('dl dd').allTextContents();
    expect(wgFactValues.length).toBeGreaterThanOrEqual(4);
    expect(wgFactValues.some((t) => t.includes('—'))).toBe(true);
    await expect(wgPanel).not.toContainText('Not configured');
    await expect(wgPanel).not.toContainText('None assigned');
    await expect(wgPanel).not.toContainText('Not generated');
    for (const btnName of ['Start daemon', 'Stop daemon', 'Restart daemon']) {
      const btn = wgPanel.getByRole('button', { name: btnName, exact: true });
      if ((await btn.count()) > 0) {
        await expect(btn).toBeDisabled();
        await expect(btn).toHaveAttribute('title', 'Privileged VPN runner is unavailable.');
      }
    }
    await expect(wgPanel.getByText('Unavailable while the runner is down')).toBeVisible();

    // D3 on Tailscale tab: still only ONE notice on the page, head shows "Unavailable",
    // facts show "—", daemon buttons disabled, peer grid shows runner-down empty text.
    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    const tsPanel = page.getByRole('tabpanel', { name: 'Tailscale', exact: true });
    await expect(tsPanel).toBeVisible();
    await expect(page.locator('.af-network .af-notice').filter({ visible: true })).toHaveCount(1);
    await expect(tsPanel.locator('.af-section-head .af-tag')).toHaveText('Unavailable');
    await expect(tsPanel).not.toContainText('Not installed');
    const tsFactValues = await tsPanel.locator('dl dd').allTextContents();
    expect(tsFactValues.some((t) => t.includes('—'))).toBe(true);
    for (const btnName of ['Start daemon', 'Stop daemon', 'Restart daemon']) {
      const btn = tsPanel.getByRole('button', { name: btnName, exact: true });
      if ((await btn.count()) > 0) {
        await expect(btn).toBeDisabled();
        await expect(btn).toHaveAttribute('title', 'Privileged VPN runner is unavailable.');
      }
    }
    await expect(tsPanel.getByText('Unavailable while the runner is down')).toBeVisible();
    // The routing form is hidden: its saved values cannot be read while the runner is down.
    await expect(tsPanel.getByTestId('tailscale-routing')).toBeHidden();

    // D3 on Outline tab (R3-B5-3 / CO2-4): still only ONE notice (no duplicate ResourceFeedback alert),
    // head shows "Unavailable", facts show "—", Create access key disabled with D3 title, grid shows runner-down text.
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const outlinePanel = page.getByRole('tabpanel', { name: 'Outline', exact: true });
    await expect(outlinePanel).toBeVisible();
    await expect(page.locator('.af-network .af-notice').filter({ visible: true })).toHaveCount(1);
    await expect(outlinePanel.locator('.af-section-head .af-tag')).toHaveText('Unavailable');
    const outlineFactValues = await outlinePanel.locator('dl dd').allTextContents();
    expect(outlineFactValues.length).toBeGreaterThanOrEqual(4);
    expect(outlineFactValues.every((t) => t.includes('—'))).toBe(true);
    const createKeyBtn = outlinePanel.getByRole('button', { name: 'Create access key', exact: true });
    await expect(createKeyBtn).toBeDisabled();
    await expect(createKeyBtn).toHaveAttribute('title', 'Privileged VPN runner is unavailable.');
    const managerAccessBtn = outlinePanel.getByRole('button', { name: 'Outline Manager access', exact: true });
    await expect(managerAccessBtn).toBeDisabled();
    await expect(managerAccessBtn).toHaveAttribute('title', 'Privileged VPN runner is unavailable.');
    await expect(outlinePanel.getByText('Unavailable while the runner is down')).toBeVisible();

    // D3 on Diagnostics tab (R3-B2-8): no inner runner-down .af-notice-info duplicating the page notice.
    await page.getByRole('tab', { name: 'Diagnostics', exact: true }).click();
    await expect(page.getByRole('tabpanel', { name: 'Diagnostics', exact: true })).toBeVisible();
    await expect(page.locator('.af-network .af-notice').filter({ visible: true })).toHaveCount(1);
  });

  test('renders WireGuard status words, Unnamed peer, Never connected, live only, and contextual daemon actions', async ({ page }) => {
    await installRichNetworkFixtures(page);
    await page.goto('/?tab=network');

    const grid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(grid).toBeVisible();

    const rows = grid.locator('tbody tr:not([aria-hidden="true"])');
    await expect(rows).toHaveCount(5);

    const alexRow = rows.filter({ hasText: 'alex-workstation' });
    await expect(alexRow).toContainText('Connected');
    await expect(alexRow.locator('.af-status-ok')).toContainText('Connected');

    const liveOnlyRow = rows.filter({ hasText: 'ephemeral-debug' });
    await expect(liveOnlyRow).toContainText('Connected');
    await expect(liveOnlyRow).toContainText('live only');
    await expect(liveOnlyRow.locator('.af-status-ok')).toContainText('Connected');

    const idleRow = rows.filter({ hasText: 'studio-gateway' });
    await expect(idleRow).toContainText('Idle');
    await expect(idleRow.locator('.af-status-ok, .af-status-bad')).toHaveCount(0);

    const unnamedRow = rows.filter({ hasText: 'Unnamed peer' });
    await expect(unnamedRow).toHaveCount(1);
    await expect(unnamedRow).toContainText('Never connected');
    await expect(unnamedRow.locator('.af-status-ok, .af-status-bad')).toHaveCount(0);

    // Verify sort order: Connected rows first, then Idle, then Never connected.
    const rowTexts = await rows.allTextContents();
    const idleIdx = rowTexts.findIndex((t) => t.includes('studio-gateway'));
    const neverIdx = rowTexts.findIndex((t) => t.includes('Unnamed peer'));
    const connectedIdxs = rowTexts
      .map((t, i) => (t.includes('Connected') ? i : -1))
      .filter((i) => i >= 0);
    expect(connectedIdxs.length).toBe(3);
    expect(Math.max(...connectedIdxs)).toBeLessThan(idleIdx);
    expect(idleIdx).toBeLessThan(neverIdx);

    // C7 contextual daemon actions: active -> Restart daemon & Stop daemon only (no Start daemon).
    await expect(page.getByRole('button', { name: 'Restart daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Stop daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Start daemon', exact: true })).toHaveCount(0);

    // R3-B2-3 & D7: Edit WireGuard peer modal labels Public key and uses D7 footer order.
    await alexRow.click();
    const editDialog = page.getByRole('dialog', { name: 'Edit WireGuard peer' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog.locator('.af-caps').filter({ hasText: 'Public key' })).toBeVisible();
    const rightActions = editDialog.locator('.af-actions.af-actions-end');
    const rightChildren = await rightActions.locator('> *').allTextContents();
    expect(rightChildren.map((t) => t.trim())).toEqual(['Up to date', 'Cancel', 'Update peer']);
    await expect(editDialog.locator('.border-t')).toHaveCount(0);
    await editDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(editDialog).toBeHidden();
  });

  test('shows Start daemon only when daemon service_state is inactive', async ({ page }) => {
    await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(Date.now(), { wgServiceState: 'inactive', tsServiceState: 'inactive' }),
    );
    await page.goto('/?tab=network');

    await expect(page.getByRole('button', { name: 'Start daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Restart daemon', exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Stop daemon', exact: true })).toHaveCount(0);

    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    await expect(page.getByRole('button', { name: 'Start daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Restart daemon', exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Stop daemon', exact: true })).toHaveCount(0);
  });

  test('renders Tailscale Connection column, offline last-seen, route approvals, and D6 exit-node select with persistent Custom and Other… free entry', async ({ page }) => {
    await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(Date.now(), { tsExitNode: '100.64.0.99' }),
    );
    const settingsPayloads: Array<Record<string, unknown>> = [];
    await page.route('**/api/v1/admin/network/tailscale/settings', async (route) => {
      if (route.request().method() === 'POST') {
        settingsPayloads.push((route.request().postDataJSON() ?? {}) as Record<string, unknown>);
        await json(route, { message: 'Tailscale settings updated' });
        return;
      }
      await route.fallback();
    });

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();

    // Approved vs awaiting approval route tags (C8).
    await expect(page.getByText('10.66.66.0/24').first()).toBeVisible();
    await expect(page.locator('.af-status-ok').filter({ hasText: 'Approved' })).toBeVisible();
    await expect(page.getByText('198.51.100.0/24').first()).toBeVisible();
    await expect(page.locator('.af-status-warn').filter({ hasText: 'Awaiting approval in the admin console' })).toBeVisible();

    // D6 Exit node select options in order: None, exit_node_option peers, Custom from baseline, Other…
    const exitSelect = page.getByLabel('Use exit node');
    await expect(exitSelect).toBeVisible();
    await expect(exitSelect).toHaveValue('100.64.0.99');
    const optionTexts = await exitSelect.locator('option').allTextContents();
    expect(optionTexts[0]).toBe('None (direct routing)');
    const novaIdx = optionTexts.findIndex((t) => t.includes('nova') && t.includes('100.64.0.21'));
    const vegaIdx = optionTexts.findIndex((t) => t.includes('vega') && t.includes('100.64.0.22'));
    const customIdx = optionTexts.findIndex((t) => t.includes('Custom: 100.64.0.99'));
    const otherIdx = optionTexts.findIndex((t) => t.trim() === 'Other…' || t.trim() === 'Other...');
    expect(novaIdx).toBeGreaterThan(0);
    expect(vegaIdx).toBeGreaterThan(0);
    expect(customIdx).toBeGreaterThan(Math.max(novaIdx, vegaIdx));
    expect(otherIdx).toBeGreaterThan(customIdx);

    // Allow LAN access is enabled when exit node is selected, disabled with reason when None is selected.
    const lanSwitch = page.getByRole('switch', { name: 'Allow LAN access when using an exit node', exact: true });
    await expect(lanSwitch).toBeEnabled();
    await exitSelect.selectOption('');
    await expect(lanSwitch).toBeDisabled();
    await expect(lanSwitch).toHaveAttribute('title', 'Select an exit node to allow LAN access');

    // D6: picking another option keeps "Custom: 100.64.0.99" built from the saved baseline.
    await exitSelect.selectOption('100.64.0.21');
    const afterPickOptions = await exitSelect.locator('option').allTextContents();
    expect(afterPickOptions.some((t) => t.includes('Custom: 100.64.0.99'))).toBe(true);

    // R3-B3-1 (R3-B4-4): selecting "Other…" then clicking Discard resets the select back to baseline and hides the input.
    const otherLabel = optionTexts[otherIdx];
    await exitSelect.selectOption({ label: otherLabel });
    const freeEntryInput = page.getByLabel('Exit node IP', { exact: true });
    await expect(freeEntryInput).toBeVisible();
    await expect(freeEntryInput).toHaveAttribute('placeholder', '100.64.0.1');
    const exitSection = page.locator('.af-subsection').filter({ hasText: 'Exit node and route acceptance' });
    await freeEntryInput.fill('100.64.0.200');
    await exitSection.getByRole('button', { name: 'Discard changes', exact: true }).click();
    await expect(exitSelect).toHaveValue('100.64.0.99');
    await expect(freeEntryInput).toHaveCount(0);

    // R3-B3-4 (R3-B4-4): invalid exit-node IP shows a client-side error and sends NO POST.
    await exitSelect.selectOption({ label: otherLabel });
    await expect(freeEntryInput).toBeVisible();
    // From a clean draft, choosing "Other…" alone changes nothing: Discard stays disabled
    // beside "Up to date".
    await expect(exitSection.getByRole('button', { name: 'Discard changes', exact: true })).toBeDisabled();
    await expect(exitSection.locator('[role="status"]').filter({ hasText: /\S/ })).toHaveText('Up to date');
    await freeEntryInput.fill('not-a-valid-ip');
    await exitSection.getByRole('button', { name: 'Save changes', exact: true }).click();
    await expect(exitSection.getByRole('alert')).toContainText('Exit node must be a Tailscale IP address');
    expect(settingsPayloads).toHaveLength(0);

    // Valid IP clears the validation block and saves via POST.
    await freeEntryInput.fill('100.64.0.123');
    await expect(lanSwitch).toBeEnabled();
    await exitSection.getByRole('button', { name: 'Save changes', exact: true }).click();
    await expect.poll(() => settingsPayloads.length).toBe(1);
    expect(settingsPayloads[0]).toMatchObject({ exit_node: '100.64.0.123' });

    // Tailscale mesh peers grid (C9 + R3-B3-6 status tones).
    const grid = page.getByRole('grid', { name: 'Tailscale mesh peers', exact: true });
    await expect(grid).toBeVisible();
    const rows = grid.locator('tbody tr:not([aria-hidden="true"])');
    await expect(rows).toHaveCount(4);

    const novaRow = rows.filter({ hasText: 'nova' });
    await expect(novaRow).toContainText('Online');
    await expect(novaRow.locator('.af-status-ok')).toContainText('Online');
    await expect(novaRow).toContainText('Direct');
    await expect(novaRow).toContainText('Available');

    const vegaRow = rows.filter({ hasText: 'vega' });
    await expect(vegaRow).toContainText('Online');
    await expect(vegaRow.locator('.af-status-ok')).toContainText('Online');
    await expect(vegaRow).toContainText('Relay (nyc)');
    await expect(vegaRow).toContainText('Available');

    const offlineRow = rows.filter({ hasText: 'alex-laptop' });
    await expect(offlineRow).toContainText(/Offline · \d+h ago/);
    await expect(offlineRow.locator('.af-status-ok, .af-status-bad')).toHaveCount(0);
    // Offline uses the same muted tag as WireGuard's Idle / Never connected.
    await expect(offlineRow.locator('.af-tag')).toContainText('Offline');

    const expiredRow = rows.filter({ hasText: 'orion-archive' });
    await expect(expiredRow).toContainText('Key expired');
    await expect(expiredRow.locator('.af-status-bad')).toContainText('Key expired');

    // Contextual Tailscale daemon actions (active -> Restart/Stop only).
    await expect(page.getByRole('button', { name: 'Restart daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Stop daemon', exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Start daemon', exact: true })).toHaveCount(0);
  });

  test('deep-links Services External access shortcut directly to External access tab with focused app', async ({ page }) => {
    await installRichNetworkFixtures(page);
    await page.route('**/api/v1/auth/services', (route) =>
      json(route, {
        jellyfin: {
          id: 'jellyfin',
          name: 'Jellyfin',
          slug: 'jellyfin',
          status: 'running',
          managed_by: 'systemd',
          default_port: 8096,
          active_port: 8096,
        },
        grafana: {
          id: 'grafana',
          name: 'Grafana',
          slug: 'grafana',
          status: 'running',
          managed_by: 'systemd',
          default_port: 3000,
          active_port: 3000,
        },
      }),
    );

    await page.goto('/?tab=services');
    await clickAction(
      page
        .locator('article')
        .filter({ hasText: 'Jellyfin' })
        .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
    );

    await expect(page.getByRole('tab', { name: 'External access', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByText('Focused application: jellyfin')).toBeVisible();

    const table = page.getByRole('table', { name: 'Application external access', exact: true });
    await expect(table.getByRole('heading', { name: 'jellyfin', exact: true })).toBeVisible();
    await expect(table.getByRole('heading', { name: 'grafana', exact: true })).toHaveCount(0);

    await page.getByRole('button', { name: 'Show all applications', exact: true }).click();
    await expect(table.getByRole('heading', { name: 'grafana', exact: true })).toBeVisible();
    await expect(table.getByRole('heading', { name: 'vaultwarden', exact: true })).toBeVisible();

    // Verify C11 facts row (base domain + Apache2/certbot status) and per-app Public/LAN only/TLS tags.
    await expect(page.getByTestId('ingress-base-domain')).toHaveText('atlas.example.com');
    await expect(table.getByRole('row').filter({ hasText: 'jellyfin' })).toContainText('Public');
    await expect(table.getByRole('row').filter({ hasText: 'jellyfin' })).toContainText('TLS');
    await expect(table.getByRole('row').filter({ hasText: 'librespeed' })).toContainText('Public');
    await expect(table.getByRole('row').filter({ hasText: 'vaultwarden' })).toContainText('LAN only');
  });

  test('renders Diagnostics segmented provider picker, status rows, adapters grid, and Daemon log disclosure', async ({ page }) => {
    await installRichNetworkFixtures(page);
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Diagnostics', exact: true }).click();

    const group = page.getByRole('group', { name: 'VPN diagnostic provider', exact: true });
    const wgBtn = group.getByRole('button', { name: 'WireGuard', exact: true });
    const tsBtn = group.getByRole('button', { name: 'Tailscale', exact: true });
    await expect(wgBtn).toHaveAttribute('aria-pressed', 'true');
    await expect(tsBtn).toHaveAttribute('aria-pressed', 'false');

    await expect(page.locator('.af-net-check-row').filter({ hasText: 'WireGuard kernel module' })).toContainText('Passed');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'IP forwarding' })).toContainText('Failed');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'Subnet route approval' }).locator('.af-status-warn')).toContainText('Pending');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'Interface address' })).toContainText('Info');
    await expect(page.getByRole('grid', { name: 'Host network adapters', exact: true })).toBeVisible();

    await expect(page.getByText('[atlas] wg0: listening on UDP 51820')).toBeHidden();
    await page.getByText('Daemon log', { exact: true }).click();
    await expect(page.getByText('[atlas] wg0: listening on UDP 51820')).toBeVisible();

    await tsBtn.click();
    await expect(tsBtn).toHaveAttribute('aria-pressed', 'true');
    await expect(wgBtn).toHaveAttribute('aria-pressed', 'false');
  });

  test('renders an older-runner payload without C5 fields without errors', async ({ page }) => {
    const pageErrors: string[] = [];
    const consoleErrors: string[] = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));
    page.on('console', (msg) => {
      if (msg.type() === 'error') consoleErrors.push(msg.text());
    });

    await installRichNetworkFixtures(page, {
      platform: 'linux',
      runner_available: true,
      checked_at: '2026-11-19T05:00:00Z',
      wireguard: {
        installed: true,
        interface: 'wg0',
        state: 'running',
        service_state: 'active',
        listen_port: '51820',
        address: ['10.66.66.1/24'],
        public_key: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
        next_ip: '10.66.66.3/32',
        peers: [
          {
            name: 'legacy-peer',
            public_key: 'BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=',
            allowed_ips: '10.66.66.2/32',
            endpoint: '198.51.100.10:51820',
            latest_handshake: String(Math.floor(Date.now() / 1000) - 30),
            transfer_rx: '1048576',
            transfer_tx: '2097152',
            persistent_keepalive: 25,
          },
        ],
      },
      tailscale: {
        installed: true,
        state: 'running',
        backend_state: 'Running',
        service_state: 'active',
        tailnet_name: 'legacy.ts.net',
        magic_dns: true,
        health: [],
        advertised_routes: ['10.66.66.0/24'],
        accept_routes: false,
        advertise_exit_node: false,
        exit_node: '',
        exit_node_allow_lan_access: false,
        self: {
          id: 'self',
          hostname: 'legacy-host',
          dns_name: 'legacy-host.legacy.ts.net',
          tailscale_ip: '100.64.0.1',
          tailscale_ips: ['100.64.0.1'],
          os: 'linux',
          online: true,
          exit_node: false,
          exit_node_option: false,
          rx_bytes: 1024,
          tx_bytes: 2048,
          last_seen: '0001-01-01T00:00:00Z',
          tags: [],
        },
        peers: [
          {
            id: 'peer-1',
            hostname: 'peer-one',
            dns_name: 'peer-one.legacy.ts.net',
            tailscale_ip: '100.64.0.2',
            tailscale_ips: ['100.64.0.2'],
            os: 'linux',
            online: true,
            exit_node: false,
            exit_node_option: false,
            rx_bytes: 4096,
            tx_bytes: 8192,
            last_seen: '0001-01-01T00:00:00Z',
            tags: [],
          },
        ],
      },
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('grid', { name: 'WireGuard peers', exact: true })).toContainText('legacy-peer');

    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    await expect(page.getByRole('grid', { name: 'Tailscale mesh peers', exact: true })).toContainText('peer-one');
    // C5: approved_routes absent -> per-route approval tags are omitted.
    await expect(page.getByText('Awaiting approval in the admin console')).toHaveCount(0);

    await page.getByRole('tab', { name: 'External access', exact: true }).click();
    await expect(page.getByRole('table', { name: 'Application external access', exact: true })).toBeVisible();

    await page.getByRole('tab', { name: 'Diagnostics', exact: true }).click();
    await expect(page.getByRole('group', { name: 'VPN diagnostic provider', exact: true })).toBeVisible();

    expect(pageErrors).toEqual([]);
    expect(consoleErrors).toEqual([]);
  });

  test('has no horizontal page overflow at 390px across all five Network sub-tabs', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installRichNetworkFixtures(page);
    await page.goto('/?tab=network');

    const main = page.locator('main[data-dashboard-main]');
    for (const tabName of ['WireGuard', 'Tailscale', 'Outline', 'External access', 'Diagnostics']) {
      await page.getByRole('tab', { name: tabName, exact: true }).click();
      await expect(page.getByRole('tab', { name: tabName, exact: true })).toHaveAttribute('aria-selected', 'true');
      await page.waitForLoadState('networkidle');

      const docOverflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      const mainOverflow = await main.evaluate((el) => el.scrollWidth - el.clientWidth);
      expect(docOverflow, `document horizontal overflow on ${tabName} at 390px`).toBeLessThanOrEqual(1);
      expect(mainOverflow, `main horizontal overflow on ${tabName} at 390px`).toBeLessThanOrEqual(1);
    }
  });
});

async function domContainsSecret(page: Page, needle: string): Promise<boolean> {
  return page.evaluate((target) => {
    if (document.body.innerHTML.includes(target)) return true;
    for (const el of document.querySelectorAll('input, textarea')) {
      if ((el as HTMLInputElement | HTMLTextAreaElement).value.includes(target)) return true;
    }
    return false;
  }, needle);
}

test.describe('Outline VPN key management', () => {
  test('renders Outline tab in C18 order, summary tile, single primary button, and decimal GB units everywhere', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');

    const tabList = page.getByRole('tablist').first();
    await expect(tabList.getByRole('tab')).toHaveText([
      'WireGuard',
      'Tailscale',
      'Outline',
      'External access',
      'Diagnostics',
    ]);

    const outlineTile = page.getByTestId('net-summary-outline');
    await expect(outlineTile).toBeVisible();
    await expect(outlineTile).toContainText('Running');
    await expect(outlineTile).toContainText('4 access keys');
    await expect(outlineTile).toContainText('in 30 days');
    await expect(outlineTile).toContainText('GB');
    await expect(outlineTile).not.toContainText('GiB');
    await expect(outlineTile).not.toContainText('57770000000');

    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    await expect(page.getByRole('tab', { name: 'Outline', exact: true })).toHaveAttribute('aria-selected', 'true');

    // C17: exactly one .af-btn-primary in the Outline panel when running.
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveText([
      'Create access key',
    ]);

    // Facts <dl> — D1 decimal units (50,000,000,000 bytes -> 50.0 GB, never GiB) and R3-B5-9 localized date.
    const outlinePanel = page.getByRole('tabpanel', { name: 'Outline', exact: true });
    await expect(outlinePanel.getByText('Atlas Outline')).toBeVisible();
    await expect(outlinePanel.getByText('1.12.3')).toBeVisible();
    await expect(outlinePanel.getByText('vpn.atlas.example.com:28442')).toBeVisible();
    await expect(outlinePanel.locator('dl')).toContainText('50.0 GB');
    await expect(outlinePanel.locator('dl')).toContainText('Jan 15, 2026');
    await expect(outlinePanel.locator('dl')).not.toContainText('2026-01-15');
    await expect(outlinePanel).not.toContainText('GiB');

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid).toBeVisible();
    const rows = grid.locator('tbody tr:not([aria-hidden="true"])');
    await expect(rows).toHaveCount(4);

    // Sorted alphabetically by name, unnamed keys last ("Key 3").
    const rowTexts = await rows.allTextContents();
    expect(rowTexts[0]).toContain('alex-laptop');
    expect(rowTexts[0]).toContain('50.0 GB');
    expect(rowTexts[0]).toContain('46.2 GB');
    expect(rowTexts[1]).toContain('maya-phone');
    expect(rowTexts[1]).toContain('25.0 GB');
    expect(rowTexts[2]).toContain('studio-tablet');
    expect(rowTexts[3]).toContain('Key 3');

    // Human-readable decimal sizes (no raw byte counts or binary GiB) and "No limit" for unlimited keys.
    const gridText = (await grid.textContent()) ?? '';
    expect(gridText).toContain('50.0 GB');
    expect(gridText).not.toContain('GiB');
    expect(gridText).toContain('No limit');
    for (const rawBytes of ['46200000000', '50000000000', '25000000000', '8420000000', '3150000000']) {
      expect(gridText).not.toContain(rawBytes);
    }

    // D1 round-trip + D7 footer order check: status -> Discard changes -> Save changes LAST, Revoke key left, no border-t.
    await rows.filter({ hasText: 'alex-laptop' }).click();
    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog).toContainText('Key ID 0');
    await expect(editDialog.getByLabel('Data limit (GB)', { exact: true })).toHaveValue('50');
    const rightFooter = editDialog.locator('.af-actions.af-actions-end');
    const rightFooterItems = await rightFooter.locator('> *').allTextContents();
    expect(rightFooterItems.map((t) => t.trim())).toEqual(['Up to date', 'Discard changes', 'Save changes']);
    await expect(editDialog.locator('.border-t')).toHaveCount(0);
  });

  test('renders singular "1 access key", not installed, inactive, unconfigured, and error Outline states', async ({ page }) => {
    // 1. Singular "1 access key"
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'single_key');
    await page.goto('/?tab=network');
    const outlineTile = page.getByTestId('net-summary-outline');
    await expect(outlineTile).toContainText('Running');
    await expect(outlineTile).toContainText('1 access key');
    await expect(outlineTile).not.toContainText('1 access keys');
    await expect(outlineTile).toContainText('in 30 days');

    // 2. Not installed
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'not_installed');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Not installed');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    await expect(page.getByRole('heading', { name: "Outline VPN isn't installed", exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Install from Marketplace', exact: true })).toBeVisible();
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);

    // 3. Installed but inactive (D8: no capitalised state word mid-sentence)
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'inactive');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Stopped');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const inactiveWarn = page.locator('.af-network .af-notice.af-notice-warn').first();
    await expect(inactiveWarn).toBeVisible();
    await expect(inactiveWarn).toContainText(
      'The Outline VPN service is stopped. Start it in Services to manage access keys.',
    );
    await expect(inactiveWarn).not.toContainText('currently Inactive');
    await expect(page.getByRole('button', { name: 'Open in Services', exact: true })).toBeVisible();
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);

    // 4. Installed but unconfigured
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'unconfigured');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Not configured');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const unconfigWarn = page.locator('.af-network .af-notice.af-notice-warn').first();
    await expect(unconfigWarn).toBeVisible();
    await expect(unconfigWarn).toContainText('Manager configuration is missing or invalid');
    await expect(page.getByRole('button', { name: 'Open in Services', exact: true })).toBeVisible();
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);

    // 5. Status error
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'error');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Error');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const errorAlert = page.locator('.af-network .af-notice.af-notice-danger[role="alert"]').first();
    await expect(errorAlert).toBeVisible();
    await expect(errorAlert).toContainText('Outline management API is unreachable');
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);
  });

  test('omits Outline tab and net-summary-outline tile on a remote peer and never fetches remote Outline routes', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    const remoteOutlineRequests: string[] = [];
    await mountRemotePeerBeta(page, remoteOutlineRequests);

    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toBeVisible();
    const outlineTab = page.getByRole('tab', { name: 'Outline', exact: true });
    await expect(outlineTab).toBeVisible();
    await outlineTab.click();
    await expect(outlineTab).toHaveAttribute('aria-selected', 'true');

    // Switch to remote peer: Outline tab and tile vanish, active tab clamps away from outline.
    const switcher = page.getByTestId('server-switcher');
    await expect(switcher).toBeVisible();
    await switcher.selectOption('peer-beta');

    await expect(page.getByTestId('net-summary-outline')).toHaveCount(0);
    await expect(page.getByRole('tab', { name: 'Outline', exact: true })).toHaveCount(0);
    const remoteTabLabels = (await page.getByRole('tablist').first().getByRole('tab').allTextContents()).map((t) => t.trim());
    expect(remoteTabLabels).toEqual(['WireGuard', 'Tailscale', 'External access', 'Diagnostics']);
    await expect(page.getByRole('tab', { name: 'WireGuard', exact: true })).toHaveAttribute('aria-selected', 'true');
    expect(remoteOutlineRequests).toEqual([]);

    // Switch back to local: Outline tab and summary tile return.
    await switcher.selectOption('');
    await expect(page.getByTestId('net-summary-outline')).toBeVisible();
    await expect(page.getByRole('tab', { name: 'Outline', exact: true })).toBeVisible();
  });

  test('D2: deep-linking an app whose id is "outline" focuses its External access row instead of opening the Outline VPN tab', async ({ page }) => {
    const ingressWithOutlineApp = {
      configs: [
        ...RICH_INGRESS.configs,
        {
          appName: 'outline',
          publicDomain: 'outline-wiki.atlas.example.com',
          externalAccessEnabled: true,
          tlsEnabled: true,
          listenPort: 3001,
        },
      ],
    };
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), ingressWithOutlineApp, 'running');
    await page.route('**/api/v1/auth/services', (route) =>
      json(route, {
        outline: {
          id: 'outline',
          name: 'Outline Wiki',
          slug: 'outline',
          status: 'running',
          managed_by: 'systemd',
          default_port: 3001,
          active_port: 3001,
        },
      }),
    );

    await page.goto('/?tab=services');
    await clickAction(
      page
        .locator('article')
        .filter({ hasText: 'Outline Wiki' })
        .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
    );

    await expect(page.getByRole('tab', { name: 'External access', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByText('Focused application: outline')).toBeVisible();
    const table = page.getByRole('table', { name: 'Application external access', exact: true });
    await expect(table.getByRole('heading', { name: 'outline', exact: true })).toBeVisible();
    await expect(table.getByRole('heading', { name: 'jellyfin', exact: true })).toHaveCount(0);
  });

  test('unmounts Outline Manager access modal on close and refetches with a new POST on reopen', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const managerBtn = page.getByRole('button', { name: 'Outline Manager access', exact: true });
    await expect(managerBtn).toBeVisible();
    await managerBtn.click();

    const managerDialog = page.getByRole('dialog', { name: 'Outline Manager access' });
    await expect(managerDialog).toBeVisible();
    await expect(page.locator('#outline-manager-config')).toHaveCount(0);

    await managerDialog.getByRole('button', { name: 'Show config', exact: true }).click();
    await expect.poll(() => recorder.managerConfigCalls).toBe(1);
    const configTextarea = page.locator('#outline-manager-config');
    await expect(configTextarea).toBeVisible();
    const secretMarker = 'ExampleSyntheticPath01';
    await expect(configTextarea).toHaveValue(new RegExp(secretMarker));

    // Close modal: #outline-manager-config and its secret must be completely unmounted from the DOM.
    await page.keyboard.press('Escape');
    await expect(managerDialog).toHaveCount(0);
    await expect(page.locator('#outline-manager-config')).toHaveCount(0);
    expect(await domContainsSecret(page, secretMarker)).toBe(false);

    // Reopen modal: config is hidden again, and clicking Show config triggers a NEW audited POST.
    await managerBtn.click();
    const reopenedDialog = page.getByRole('dialog', { name: 'Outline Manager access' });
    await expect(reopenedDialog).toBeVisible();
    await expect(page.locator('#outline-manager-config')).toHaveCount(0);
    await reopenedDialog.getByRole('button', { name: 'Show config', exact: true }).click();
    await expect.poll(() => recorder.managerConfigCalls).toBe(2);
    await expect(page.locator('#outline-manager-config')).toBeVisible();
  });

  test('creates an Outline access key, shows one-time URL and QR, and wipes URL from DOM on close', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    await page.getByRole('button', { name: 'Create access key', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Create Outline access key' });
    await expect(dialog).toBeVisible();

    await dialog.getByLabel('Key name (optional)').fill('Travel laptop');
    await dialog.getByRole('button', { name: 'Create access key', exact: true }).click();

    await expect.poll(() => recorder.createdRequests.length).toBe(1);
    expect(recorder.createdRequests[0]).toEqual({ name: 'Travel laptop' });

    const urlInput = dialog.locator('#outline-created-access-url');
    await expect(urlInput).toBeVisible();
    const accessUrl = await urlInput.inputValue();
    expect(accessUrl).toMatch(/^ss:\/\/.+@vpn\.atlas\.example\.com:28442\/\?outline=1/);

    const qr = dialog.getByRole('img', { name: 'Outline access key QR code', exact: true });
    await expect(qr).toBeVisible();
    await expect(qr.locator('svg')).toBeVisible();
    await expect(dialog.locator('.af-notice.af-notice-warn')).toContainText('Anyone with this access URL');

    await dialog.getByRole('button', { name: 'Done', exact: true }).click();
    await expect(dialog).toBeHidden();

    // Verify the one-time access URL is completely removed from the DOM (text, markup, and inputs).
    expect(await domContainsSecret(page, accessUrl)).toBe(false);
  });

  test('shows created URL plus a warning notice when create returns OUTLINE_RENAME_FAILED', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(),
      RICH_INGRESS,
      'running',
      { createWarning: 'OUTLINE_RENAME_FAILED' },
    );
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    await page.getByRole('button', { name: 'Create access key', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Create Outline access key' });
    await expect(dialog).toBeVisible();

    await dialog.getByLabel('Key name (optional)').fill('Branch office');
    await dialog.getByRole('button', { name: 'Create access key', exact: true }).click();

    await expect.poll(() => recorder.createdRequests.length).toBe(1);
    const urlInput = dialog.locator('#outline-created-access-url');
    await expect(urlInput).toBeVisible();
    expect(await urlInput.inputValue()).toMatch(/^ss:\/\/.+@vpn\.atlas\.example\.com:28442\/\?outline=1/);

    // Expect a warning notice about the rename failure alongside the one-time URL notice.
    const warnNotices = dialog.locator('.af-notice.af-notice-warn');
    await expect(warnNotices.filter({ hasText: /name|rename/i })).toBeVisible();
  });

  test('validates edit inputs client-side, sends diff-only PUT bodies, reveals URL once, and revokes via ConfirmDialog', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid).toBeVisible();
    await grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-laptop' }).click();

    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog).toContainText('Key ID 0');

    const nameInput = editDialog.getByLabel('Key name', { exact: true });
    const limitInput = editDialog.getByLabel('Data limit (GB)', { exact: true });
    const saveBtn = editDialog.getByRole('button', { name: 'Save changes', exact: true });

    await expect(nameInput).toHaveValue('alex-laptop');
    await expect(limitInput).toHaveValue('50');
    // Unchanged draft keeps Save disabled ("Up to date") and sends no request.
    await expect(saveBtn).toBeDisabled();
    await expect(editDialog).toContainText('Up to date');
    expect(recorder.updatedRequests).toHaveLength(0);

    // Invalid negative limit -> client-side error toast, no PUT request.
    const limitErrorToasts = page.locator('.af-toast-error').filter({ hasText: 'non-negative number' });
    await limitInput.fill('-5');
    await saveBtn.click();
    await expect(limitErrorToasts).toHaveCount(1);
    expect(recorder.updatedRequests).toHaveLength(0);

    // Invalid non-numeric limit -> a second client-side error toast, no PUT request.
    await limitInput.fill('not-a-number');
    await saveBtn.click();
    await expect(limitErrorToasts).toHaveCount(2);
    expect(recorder.updatedRequests).toHaveLength(0);

    // Invalid overlong name (>100 chars) -> client-side error toast, no PUT request.
    await limitInput.fill('50');
    await nameInput.fill('a'.repeat(101));
    await saveBtn.click();
    await expect(page.locator('.af-toast-error').filter({ hasText: 'at most 100 characters' }).first()).toBeVisible();
    expect(recorder.updatedRequests).toHaveLength(0);

    // Rename-only -> PUT sends { name } ONLY (no data_limit_bytes).
    await nameInput.fill('alex-workstation');
    await saveBtn.click();
    await expect.poll(() => recorder.updatedRequests.length).toBe(1);
    expect(recorder.updatedRequests[0]).toEqual({
      id: '0',
      body: { name: 'alex-workstation' },
    });
    await expect(saveBtn).toBeDisabled();

    // Limit-only -> PUT sends { data_limit_bytes } ONLY (no name; 12.5 GB = 12_500_000_000 bytes).
    await limitInput.fill('12.5');
    await saveBtn.click();
    await expect.poll(() => recorder.updatedRequests.length).toBe(2);
    expect(recorder.updatedRequests[1]).toEqual({
      id: '0',
      body: { data_limit_bytes: 12_500_000_000 },
    });
    await expect(saveBtn).toBeDisabled();

    // Clear data limit -> PUT sends { data_limit_bytes: null } ONLY (no name).
    await limitInput.fill('');
    await saveBtn.click();
    await expect.poll(() => recorder.updatedRequests.length).toBe(3);
    expect(recorder.updatedRequests[2]).toEqual({
      id: '0',
      body: { data_limit_bytes: null },
    });
    await expect(saveBtn).toBeDisabled();

    // Audited reveal -> POST /keys/0/access-url, shows URL + QR once, hides on click.
    await editDialog.getByRole('button', { name: 'Show access URL', exact: true }).click();
    await expect.poll(() => recorder.revealedIds.length).toBe(1);
    expect(recorder.revealedIds[0]).toBe('0');

    const revealedInput = editDialog.locator('#outline-revealed-access-url');
    await expect(revealedInput).toBeVisible();
    const revealedUrl = await revealedInput.inputValue();
    expect(revealedUrl).toMatch(/^ss:\/\/.+@vpn\.atlas\.example\.com:28442\/\?outline=1/);
    await expect(editDialog.getByRole('img', { name: 'Outline access key QR code', exact: true })).toBeVisible();

    await editDialog.getByRole('button', { name: 'Hide access URL', exact: true }).click();
    await expect(revealedInput).toHaveCount(0);

    // Revoke -> ConfirmDialog "Revoke this Outline access key?" -> Cancel sends nothing, "Revoke key" sends DELETE.
    await editDialog.getByRole('button', { name: 'Revoke key', exact: true }).click();
    const confirmDialog = page.getByRole('dialog', { name: 'Revoke this Outline access key?' });
    await expect(confirmDialog).toBeVisible();
    await confirmDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(confirmDialog).toBeHidden();
    expect(recorder.deletedIds).toEqual([]);

    await editDialog.getByRole('button', { name: 'Revoke key', exact: true }).click();
    await expect(confirmDialog).toBeVisible();
    await confirmDialog.getByRole('button', { name: 'Revoke key', exact: true }).click();
    await expect.poll(() => recorder.deletedIds.length).toBe(1);
    expect(recorder.deletedIds).toEqual(['0']);
    await expect(confirmDialog).toBeHidden();
    await expect(editDialog).toBeHidden();
    await expect(grid.locator('tbody tr:not([aria-hidden="true"])')).toHaveCount(3);
  });

  test('never leaks stale in-flight reveal or create access URLs after closing and reopening modals', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    const revealGate = deferred();
    const createGate = deferred();
    recorder.setRevealGate(() => revealGate.promise);
    recorder.setCreateGate(() => createGate.promise);

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    // 1. In-flight reveal race: start reveal, close Edit modal, reopen Edit modal, then resolve response.
    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid).toBeVisible();
    const alexRow = grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-laptop' });
    await alexRow.click();

    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog).toContainText('Key ID 0');
    await editDialog.getByRole('button', { name: 'Show access URL', exact: true }).click();
    await expect.poll(() => recorder.revealedIds.length).toBe(1);

    await page.keyboard.press('Escape');
    await expect(editDialog).toBeHidden();
    await alexRow.click();
    await expect(editDialog).toBeVisible();

    revealGate.resolve();
    await page.waitForLoadState('networkidle');
    await expect(editDialog.locator('#outline-revealed-access-url')).toHaveCount(0);
    expect(await domContainsSecret(page, 'ss://')).toBe(false);

    await page.keyboard.press('Escape');
    await expect(editDialog).toBeHidden();

    // 2. In-flight create race: start create, close Create modal, reopen Create modal, then resolve response.
    const createBtn = page.getByRole('button', { name: 'Create access key', exact: true });
    await createBtn.click();
    const createDialog = page.getByRole('dialog', { name: 'Create Outline access key' });
    await expect(createDialog).toBeVisible();
    await createDialog.getByLabel('Key name (optional)').fill('Race test key');
    await createDialog.getByRole('button', { name: 'Create access key', exact: true }).click();
    await expect.poll(() => recorder.createdRequests.length).toBe(1);

    await page.keyboard.press('Escape');
    await expect(createDialog).toBeHidden();
    await createBtn.click();
    await expect(createDialog).toBeVisible();

    createGate.resolve();
    await page.waitForLoadState('networkidle');
    await expect(createDialog.locator('#outline-created-access-url')).toHaveCount(0);
    expect(await domContainsSecret(page, 'ss://')).toBe(false);
  });

  test('transitions Outline tile to Error on post-load 503 and stops polling after a 404', async ({ page }) => {
    // Part A: Post-load 503 overrides stale "Running" data and turns the tile into "Error".
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    const outlineTile = page.getByTestId('net-summary-outline');
    await expect(outlineTile).toContainText('Running');

    recorder.setStatusHttpError({
      status: 503,
      code: 'OUTLINE_UNAVAILABLE',
      message: 'Privileged runner is unavailable; check aetherflow-runner',
    });
    await page.getByRole('button', { name: 'Refresh network', exact: true }).click();
    await expect(outlineTile).toContainText('Error');
    await expect(outlineTile).not.toContainText('Running');

    // Part B: 404 shows "Unavailable" and stops the 15s Outline status poll.
    await page.clock.install({ time: new Date('2026-12-02T12:00:00Z') });
    const recorder404 = await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(),
      RICH_INGRESS,
      'running',
      {
        statusHttpError: {
          status: 404,
          code: 'NOT_FOUND',
          message: 'Not found',
        },
      },
    );
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Unavailable');
    await expect.poll(() => recorder404.statusCalls).toBe(1);

    // Advance past two 15s polling intervals; 404 must have stopped further polling.
    await page.clock.runFor(35_000);
    expect(recorder404.statusCalls).toBe(1);
  });

  test('closes Edit modal and wipes revealed Outline access URL from DOM on peer-switch epoch reset', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await mountRemotePeerBeta(page);

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid).toBeVisible();
    await grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-laptop' }).click();

    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog).toContainText('Key ID 0');
    await editDialog.getByRole('button', { name: 'Show access URL', exact: true }).click();
    await expect.poll(() => recorder.revealedIds.length).toBe(1);

    const revealedInput = editDialog.locator('#outline-revealed-access-url');
    await expect(revealedInput).toBeVisible();
    const revealedUrl = await revealedInput.inputValue();
    expect(revealedUrl).toMatch(/^ss:\/\/.+@vpn\.atlas\.example\.com:28442\/\?outline=1/);

    // Switch peer via server-switcher (triggers epoch reset while modal is open).
    // Note: <dialog open> is top-layer, so select via DOM/evaluate or switcher.
    await page.getByTestId('server-switcher').selectOption('peer-beta', { force: true });

    await expect(editDialog).toHaveCount(0);
    await expect(page.locator('#outline-revealed-access-url')).toHaveCount(0);
    expect(await domContainsSecret(page, revealedUrl)).toBe(false);
  });

  test('R3-B2-1: unknown tab:foo lands on C1 default tab without focusing an app, and TAB:Outline opens Outline locally', async ({ page }) => {
    const deepLinkServices = {
      'tab:foo': {
        id: 'tab:foo',
        name: 'Unknown Tab Target',
        slug: 'tab:foo',
        status: 'running',
        managed_by: 'systemd',
        default_port: 8100,
        active_port: 8100,
      },
      'TAB:Outline': {
        id: 'TAB:Outline',
        name: 'Upper Outline Target',
        slug: 'TAB:Outline',
        status: 'running',
        managed_by: 'systemd',
        default_port: 8101,
        active_port: 8101,
      },
    };
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.route('**/api/v1/auth/services', (route) => json(route, deepLinkServices));

    // Unknown tab:foo -> lands on default WireGuard tab and never focuses an app called "tab:foo".
    await page.goto('/?tab=services');
    await clickAction(
      page
        .locator('article')
        .filter({ hasText: 'Unknown Tab Target' })
        .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
    );
    await expect(page.getByRole('tab', { name: 'WireGuard', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByRole('tab', { name: 'External access', exact: true })).toHaveAttribute('aria-selected', 'false');
    await expect(page.getByText('Focused application: tab:foo')).toHaveCount(0);

    // Case-insensitive TAB:Outline -> opens Outline tab locally.
    await page.goto('/?tab=services');
    await clickAction(
      page
        .locator('article')
        .filter({ hasText: 'Upper Outline Target' })
        .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
    );
    await expect(page.getByRole('tab', { name: 'Outline', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByRole('grid', { name: 'Outline access keys', exact: true })).toBeVisible();

    // Unknown tab:foo when WireGuard is unavailable and Tailscale is available -> lands on Tailscale (C1 default).
    await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(Date.now(), { wgAvailable: false, tsAvailable: true }),
      RICH_INGRESS,
      'running',
    );
    await page.route('**/api/v1/auth/services', (route) => json(route, deepLinkServices));
    await page.goto('/?tab=services');
    await clickAction(
      page
        .locator('article')
        .filter({ hasText: 'Unknown Tab Target' })
        .getByRole('button', { name: 'External access', exact: true, includeHidden: true }),
    );
    await expect(page.getByRole('tab', { name: 'Tailscale', exact: true })).toHaveAttribute('aria-selected', 'true');
    await expect(page.getByText('Focused application: tab:foo')).toHaveCount(0);
  });

  test('D9: delayed create completing after modal close refreshes the key list, shows a toast, and writes no URL into the DOM', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    const createGate = deferred();
    recorder.setCreateGate(() => createGate.promise);

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid.locator('tbody tr:not([aria-hidden="true"])')).toHaveCount(4);

    await page.getByRole('button', { name: 'Create access key', exact: true }).click();
    const createDialog = page.getByRole('dialog', { name: 'Create Outline access key' });
    await expect(createDialog).toBeVisible();
    await createDialog.getByLabel('Key name (optional)').fill('Delayed key');
    await createDialog.getByRole('button', { name: 'Create access key', exact: true }).click();
    await expect.poll(() => recorder.createdRequests.length).toBe(1);

    // Close modal while POST /keys is still in flight.
    await page.keyboard.press('Escape');
    await expect(createDialog).toBeHidden();

    // Release delayed create response: D9 requires refresh + toast, and NO URL in DOM.
    createGate.resolve();
    await expect(grid.locator('tbody tr:not([aria-hidden="true"])')).toHaveCount(5);
    await expect(grid).toContainText('Delayed key');
    await expect(page.getByTestId('net-summary-outline')).toContainText('5 access keys');

    const toast = page.locator('.af-toast:not(.af-toast-error)').first();
    await expect(toast).toBeVisible();
    await expect(toast).toContainText(
      'Outline access key created. Open Edit from the access keys list to show its access URL.',
    );

    await expect(page.locator('#outline-created-access-url')).toHaveCount(0);
    expect(await domContainsSecret(page, 'ss://')).toBe(false);
  });

  test('R3-B5-6: merges partial OUTLINE_READBACK_FAILED update without clobbering unchanged fields and refreshes the key list', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid).toBeVisible();
    const keysGetBefore = recorder.keysGetCalls;

    // Return a partial OUTLINE_READBACK_FAILED payload containing only id + changed name (no data_limit_bytes).
    const refreshGate = deferred();
    let gateInstalled = false;
    recorder.setUpdateResponseOverride((id, body) => {
      if (!gateInstalled) {
        gateInstalled = true;
        recorder.setKeysGetGate(() => refreshGate.promise);
      }
      return {
        status: 200,
        payload: {
          key: { id, name: body.name },
          partial: true,
          warning: 'OUTLINE_READBACK_FAILED',
        },
      };
    });

    await grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-laptop' }).click();
    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog.getByLabel('Data limit (GB)', { exact: true })).toHaveValue('50');

    await editDialog.getByLabel('Key name', { exact: true }).fill('alex-renamed');
    await editDialog.getByRole('button', { name: 'Save changes', exact: true }).click();

    // Even before the follow-up GET /keys resolves, the partial response merges name while preserving 50 GB limit.
    await expect.poll(() => recorder.updatedRequests.length).toBe(1);
    await expect(editDialog.getByLabel('Key name', { exact: true })).toHaveValue('alex-renamed');
    await expect(editDialog.getByLabel('Data limit (GB)', { exact: true })).toHaveValue('50');
    await expect(editDialog.locator('.af-notice.af-notice-warn')).toContainText(
      'Outline access key updated, but refreshing its details failed.',
    );

    // Follow-up list refresh was triggered.
    await expect.poll(() => recorder.keysGetCalls).toBeGreaterThan(keysGetBefore);
    refreshGate.resolve();
    recorder.setKeysGetGate(null);

    await page.keyboard.press('Escape');
    await expect(editDialog).toBeHidden();
    const renamedRow = grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-renamed' });
    await expect(renamedRow).toContainText('50.0 GB');
    await expect(renamedRow).toContainText('28442');
  });

  test('R3-B5-10: shows not-available state and stops polling on OUTLINE_NOT_SUPPORTED (404)', async ({ page }) => {
    await page.clock.install({ time: new Date('2026-12-02T12:00:00Z') });
    const recorder = await installRichNetworkFixtures(
      page,
      buildRichNetworkStatus(),
      RICH_INGRESS,
      'running',
      {
        statusHttpError: {
          status: 404,
          code: 'OUTLINE_NOT_SUPPORTED',
          message: 'Outline management is not available on this server. Update AetherFlow to manage access keys.',
        },
      },
    );

    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Unavailable');
    await expect.poll(() => recorder.statusCalls).toBe(1);

    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const outlinePanel = page.getByRole('tabpanel', { name: 'Outline', exact: true });
    await expect(outlinePanel).toBeVisible();
    await expect(outlinePanel.locator('.af-section-head .af-tag')).toHaveText('Unavailable');
    await expect(outlinePanel).toContainText(
      'Outline management is not available on this server. Update AetherFlow to manage access keys.',
    );
    await expect(outlinePanel.locator('.af-notice-danger')).toHaveCount(0);
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);
    expect(recorder.keysGetCalls).toBe(0);

    // Advance past two 15s polling intervals; 404 must stop further Outline status polls.
    await page.clock.runFor(35_000);
    expect(recorder.statusCalls).toBe(1);
    expect(recorder.keysGetCalls).toBe(0);
  });
});
