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

    await expect(wgPeersTile).toContainText('3 of 5 connected');
    await expect(wgPeersTile).toContainText('1 never connected');

    await expect(tsTile).toContainText('Running');
    await expect(tsTile).toContainText('atlas');
    await expect(tsTile).toContainText('100.64.0.10');

    await expect(tailnetTile).toContainText('2 of 4 online');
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
      const tabText = (await currentTab.locator('> span').first().textContent())?.trim() ?? '';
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
    const notices = page.locator('.af-network :is(.af-notice, .af-v2-callout)').filter({ visible: true });
    await expect(notices).toHaveCount(1);
    const warnNotice = notices.first();
    await expect(warnNotice).toBeVisible();
    await expect(warnNotice).toHaveAttribute('data-tone', 'warn');
    await expect(warnNotice).toContainText('Privileged VPN runner is unavailable');
    // The callout has a title row, then the error as body text.
    await expect(warnNotice.locator('.af-v2-callout-title')).toHaveText('VPN runner unavailable');
    await expect(warnNotice.locator('.af-v2-callout-body')).toContainText('Privileged VPN runner is unavailable');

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

    // D3 on WireGuard tab: head shows "Unavailable" (.af-v2-chip, never "Not installed"), facts show "—",
    // daemon buttons are disabled with explanatory title, and peer grid shows runner-down empty text.
    const wgPanel = page.getByRole('tabpanel', { name: 'WireGuard', exact: true });
    await expect(wgPanel.locator('.af-v2-section-head .af-v2-chip')).toHaveText('Unavailable');
    await expect(wgPanel).not.toContainText('Not installed');
    const wgFactValues = await wgPanel.locator('dl dd').allTextContents();
    expect(wgFactValues.length).toBeGreaterThanOrEqual(4);
    expect(wgFactValues.some((t) => t.includes('—'))).toBe(true);
    await expect(wgPanel).not.toContainText('Not configured');
    await expect(wgPanel).not.toContainText('None assigned');
    await expect(wgPanel).not.toContainText('Not generated');
    await expect(wgPanel.locator('.af-v2-section-head .af-actions')).toBeHidden();
    for (const btnName of ['Start daemon', 'Stop daemon', 'Restart daemon']) {
      await expect(wgPanel.getByRole('button', { name: btnName, exact: true })).toHaveCount(0);
    }
    await expect(wgPanel.getByText('Unavailable while the runner is down')).toBeVisible();

    // D3 on Tailscale tab: still only ONE notice on the page, head shows "Unavailable",
    // facts show "—", daemon buttons disabled, peer grid shows runner-down empty text.
    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    const tsPanel = page.getByRole('tabpanel', { name: 'Tailscale', exact: true });
    await expect(tsPanel).toBeVisible();
    await expect(page.locator('.af-network :is(.af-notice, .af-v2-callout)').filter({ visible: true })).toHaveCount(1);
    await expect(tsPanel.locator(':is(.af-section-head, .af-v2-section-head) :is(.af-tag, .af-v2-chip)')).toHaveText('Unavailable');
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
    await expect(page.locator('.af-network :is(.af-notice, .af-v2-callout)').filter({ visible: true })).toHaveCount(1);
    await expect(outlinePanel.locator(':is(.af-section-head, .af-v2-section-head) :is(.af-tag, .af-v2-chip)')).toHaveText('Unavailable');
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

    // D3 on Diagnostics tab (R3-B2-8): no inner runner-down notice duplicating the page notice.
    await page.getByRole('tab', { name: 'Diagnostics', exact: true }).click();
    await expect(page.getByRole('tabpanel', { name: 'Diagnostics', exact: true })).toBeVisible();
    await expect(page.locator('.af-network :is(.af-notice, .af-v2-callout)').filter({ visible: true })).toHaveCount(1);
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
    await expect(alexRow.locator('.af-v2-status[data-tone="ok"]')).toContainText('Connected');

    const liveOnlyRow = rows.filter({ hasText: 'ephemeral-debug' });
    await expect(liveOnlyRow).toContainText('Connected');
    await expect(liveOnlyRow).toContainText('Live only');
    await expect(liveOnlyRow.locator('.af-v2-status[data-tone="ok"]')).toContainText('Connected');

    const idleRow = rows.filter({ hasText: 'studio-gateway' });
    await expect(idleRow).toContainText('Idle');
    await expect(idleRow.locator('.af-v2-status[data-tone="ok"], .af-v2-status[data-tone="bad"]')).toHaveCount(0);

    const unnamedRow = rows.filter({ hasText: 'Unnamed peer' });
    await expect(unnamedRow).toHaveCount(1);
    await expect(unnamedRow).toContainText('Never connected');
    await expect(unnamedRow.locator('.af-v2-status[data-tone="ok"], .af-v2-status[data-tone="bad"]')).toHaveCount(0);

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

    // Edit WireGuard peer modal labels Public key in a read-only `.af-v2-keyfield` and uses footer Cancel (ghost) + Update peer.
    await alexRow.click();
    const editDialog = page.getByRole('dialog', { name: 'Edit WireGuard peer' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog.locator('.af-v2-fact-label').filter({ hasText: 'Public key' })).toBeVisible();
    const keyfield = editDialog.locator('.af-v2-keyfield');
    await expect(keyfield).toBeVisible();
    await expect(keyfield.locator('.af-v2-pubkey-code')).toContainText('BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=');
    await expect(keyfield.getByRole('button', { name: 'Copy public key', exact: true })).toBeVisible();
    await expect(editDialog.getByRole('button', { name: 'Cancel', exact: true })).toHaveAttribute('data-variant', 'ghost');
    const rightActions = editDialog.locator('.af-actions.af-actions-end');
    const rightChildren = await rightActions.locator('> *').allTextContents();
    // Clean dialog keeps the disabled primary and shows no status text.
    expect(rightChildren.map((t) => t.trim())).toEqual(['', 'Cancel', 'Update peer']);
    await expect(editDialog.getByRole('button', { name: 'Update peer', exact: true })).toBeDisabled();
    await expect(editDialog).not.toContainText('Up to date');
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
    // From a clean draft, choosing "Other…" alone changes nothing: Save/Discard remain hidden
    // beside "Up to date" (WO 3.5).
    await expect(exitSection.getByRole('button', { name: 'Discard changes', exact: true })).toHaveCount(0);
    await expect(exitSection.getByRole('button', { name: 'Save changes', exact: true })).toHaveCount(0);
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

    // Tailscale mesh peers grid (DataGrid v2 mode + .af-v2-status tones, WO 3.3).
    const grid = page.getByRole('grid', { name: 'Tailscale mesh peers', exact: true });
    await expect(grid).toBeVisible();
    const rows = grid.locator('tbody tr:not([aria-hidden="true"])');
    await expect(rows).toHaveCount(4);

    const novaRow = rows.filter({ hasText: 'nova' });
    await expect(novaRow).toContainText('Online');
    await expect(novaRow.locator('.af-v2-status[data-tone="ok"]')).toContainText('Online');
    await expect(novaRow).toContainText('Direct');
    await expect(novaRow).toContainText('Available');

    const vegaRow = rows.filter({ hasText: 'vega' });
    await expect(vegaRow).toContainText('Online');
    await expect(vegaRow.locator('.af-v2-status[data-tone="ok"]')).toContainText('Online');
    await expect(vegaRow).toContainText('Relay (nyc)');
    await expect(vegaRow).toContainText('Available');

    const offlineRow = rows.filter({ hasText: 'alex-laptop' });
    await expect(offlineRow).toContainText(/Offline · \d+h ago/);
    await expect(offlineRow.locator('.af-v2-status[data-tone="ok"], .af-v2-status[data-tone="bad"]')).toHaveCount(0);
    await expect(offlineRow.locator('.af-tag')).toHaveCount(0);
    // Offline uses muted .af-v2-status[data-tone="idle"] with a muted dot (WO 3.3).
    await expect(offlineRow.locator('.af-v2-status[data-tone="idle"]')).toContainText('Offline');
    await expect(offlineRow.locator('.af-v2-status[data-tone="idle"] .af-v2-dot[data-tone="idle"]')).toHaveCount(1);

    const expiredRow = rows.filter({ hasText: 'orion-archive' });
    await expect(expiredRow).toContainText('Key expired');
    await expect(expiredRow.locator('.af-v2-status[data-tone="bad"]')).toContainText('Key expired');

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
    // The v2 grid renders its toolbar (and filter) only when it has rows.
    await page.route('**/api/v1/auth/system/hardware', (route) =>
      json(route, {
        cpu: { model: 'AMD EPYC 7543' },
        memory: { total_gb: 64 },
        storage: [],
        network: [
          { name: 'enp5s0', mac: '02:42:ac:11:00:10', vendor: 'Mellanox Technologies', product: 'ConnectX-5 25GbE SFP28' },
        ],
      }),
    );
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Diagnostics', exact: true }).click();

    const group = page.getByRole('group', { name: 'VPN diagnostic provider', exact: true });
    const wgBtn = group.getByRole('button', { name: 'WireGuard', exact: true });
    const tsBtn = group.getByRole('button', { name: 'Tailscale', exact: true });
    await expect(wgBtn).toHaveAttribute('aria-pressed', 'true');
    await expect(tsBtn).toHaveAttribute('aria-pressed', 'false');

    await expect(page.locator('.af-net-check-row').filter({ hasText: 'WireGuard kernel module' })).toContainText('Passed');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'IP forwarding' })).toContainText('Failed');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'Subnet route approval' }).locator('.af-v2-status[data-tone="warn"]')).toContainText('Pending');
    await expect(page.locator('.af-net-check-row').filter({ hasText: 'Interface address' })).toContainText('Info');
    await expect(page.getByRole('grid', { name: 'Host network adapters', exact: true })).toBeVisible();
    await expect(page.getByRole('grid', { name: 'Host network adapters', exact: true })).toContainText('enp5s0');
    await expect(page.getByPlaceholder('Filter adapters', { exact: true })).toBeVisible();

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
    await expect(tabList.getByRole('tab').locator('> span:first-child')).toHaveText([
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
    await expect(outlineTile).toContainText('/ 30 d');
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
    await expect(outlinePanel.locator('dl dd').filter({ hasText: '50.0 GB' })).toBeVisible();
    await expect(outlinePanel.locator('dl dd').filter({ hasText: 'Jan 15, 2026' })).toBeVisible();
    await expect(outlinePanel.locator('dl dd').filter({ hasText: '2026-01-15' })).toHaveCount(0);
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

    // Data meters are accent by default and warn near the limit; never the ok tone.
    await expect(rows.filter({ hasText: 'alex-laptop' }).locator('.af-v2-meter')).toHaveAttribute('data-tone', 'warn');
    await expect(grid.locator('.af-v2-meter[data-tone="ok"]')).toHaveCount(0);

    // D1 round-trip + D7 footer order check: status -> Discard changes -> Save changes LAST, Revoke key left, no border-t.
    await rows.filter({ hasText: 'alex-laptop' }).click();
    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(editDialog).toBeVisible();
    await expect(editDialog).toContainText('Key ID 0');
    await expect(editDialog.getByLabel('Data limit (GB)', { exact: true })).toHaveValue('50');
    const rightFooter = editDialog.locator('.af-actions.af-actions-end');
    const rightFooterItems = await rightFooter.locator('> *').allTextContents();
    expect(rightFooterItems.map((t) => t.trim())).toEqual(['', 'Discard changes', 'Save changes']);
    await expect(editDialog).not.toContainText('Up to date');
    await expect(editDialog.getByRole('button', { name: 'Save changes', exact: true })).toBeDisabled();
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
    await expect(outlineTile).toContainText('/ 30 d');

    // 2. Not installed
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'not_installed');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Not installed');
    await expect(page.getByTestId('net-summary-outline').locator('.af-v2-tile-meta')).toHaveText('Available in Marketplace');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    await expect(page.getByRole('heading', { name: "Outline VPN isn't installed", exact: true })).toBeVisible();
    await expect(page.getByRole('button', { name: 'Install from Marketplace', exact: true })).toBeVisible();
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);

    // 3. Installed but inactive (D8: no capitalised state word mid-sentence)
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'inactive');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Stopped');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const inactiveWarn = page.locator('.af-network .af-v2-callout[data-tone="warn"]').first();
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
    const unconfigWarn = page.locator('.af-network .af-v2-callout[data-tone="warn"]').first();
    await expect(unconfigWarn).toBeVisible();
    await expect(unconfigWarn).toContainText('Manager configuration is missing or invalid');
    await expect(page.getByRole('button', { name: 'Open in Services', exact: true })).toBeVisible();
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);

    // 5. Status error
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'error');
    await page.goto('/?tab=network');
    await expect(page.getByTestId('net-summary-outline')).toContainText('Error');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const errorAlert = page.locator('.af-network .af-v2-callout[data-tone="bad"][role="alert"]').first();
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
    const remoteTabLabels = (
      await page.getByRole('tablist').first().getByRole('tab').locator('> span:first-child').allTextContents()
    ).map((t) => t.trim());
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

  for (const [theme, accent] of [
    ['dark', 'rgb(129, 140, 248)'],
    ['light', 'rgb(79, 70, 229)'],
  ] as const) {
    test(`uses a keyboard-only 2px inset focus ring and accent selection tint on Outline Manager config (${theme})`, async ({ page }) => {
      await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
      await page.goto('/?tab=network');
      await expect(page.getByRole('tab', { name: 'Outline', exact: true })).toBeVisible();
      if (await page.locator('html').getAttribute('data-theme') !== theme) {
        await page.locator('header button[aria-pressed]').click();
      }
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await page.getByRole('tab', { name: 'Outline', exact: true }).click();
      await page.getByRole('button', { name: 'Outline Manager access', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Outline Manager access' });
      await dialog.getByRole('button', { name: 'Show config', exact: true }).click();

      const config = page.locator('#outline-manager-config');
      await expect(config).toBeVisible();
      await expect(config).toHaveCSS('border-top-color', 'rgba(0, 0, 0, 0)');
      await expect(config).toHaveCSS('outline-style', 'none');

      // Pointer click keeps border transparent and only shows the ring if the engine marks textareas :focus-visible.
      await config.click();
      await expect(config).toBeFocused();
      await expect(config).toHaveCSS('border-top-color', 'rgba(0, 0, 0, 0)');
      const pointerFocusVisible = await config.evaluate((node) => node.matches(':focus-visible'));
      await expect(config).toHaveCSS('outline-style', pointerFocusVisible ? 'solid' : 'none');

      // Keyboard navigation from the footer toggle raises the 2px inset accent outline while border stays transparent.
      await dialog.getByRole('button', { name: 'Hide config', exact: true }).focus();
      await page.keyboard.press('Shift+Tab');
      await expect(config).toBeFocused();
      await expect(config).toHaveCSS('outline-width', '2px');
      await expect(config).toHaveCSS('outline-style', 'solid');
      await expect(config).toHaveCSS('outline-offset', '-2px');
      await expect(config).toHaveCSS('outline-color', accent);
      for (const side of ['top', 'right', 'bottom', 'left']) {
        await expect(config).toHaveCSS(`border-${side}-color`, 'rgba(0, 0, 0, 0)');
      }

      // Selection styling resolves to the accent tint rather than default browser blue.
      const selectionRule = await config.evaluate((node) => {
        const probe = document.createElement('span');
        probe.style.color = 'var(--af-v2-accent-tint)';
        node.parentElement!.appendChild(probe);
        const expectedTint = getComputedStyle(probe).color;
        probe.remove();
        let hasCssRule = false;
        for (const sheet of Array.from(document.styleSheets)) {
          try {
            for (const rule of Array.from(sheet.cssRules)) {
              const text = rule.cssText ?? '';
              if (text.includes('af-svc-outline-config') && text.includes('::selection') && text.includes('--af-v2-accent-tint')) {
                hasCssRule = true;
              }
            }
          } catch {
            // Skip cross-origin sheets if any.
          }
        }
        return { expectedTint, hasCssRule, computed: getComputedStyle(node, '::selection').backgroundColor };
      });
      expect(selectionRule.hasCssRule).toBe(true);
    });
  }

  test('keeps the Outline Manager dialog 650px wide with a full-bleed one-row footer', async ({ page }) => {
    await page.setViewportSize({ width: 1600, height: 1000 });
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    await page.getByRole('button', { name: 'Outline Manager access', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Outline Manager access' });
    await dialog.getByRole('button', { name: 'Show config', exact: true }).click();
    const config = page.locator('#outline-manager-config');
    await expect(config).toBeVisible();

    const supportsFieldSizing = await config.evaluate((node) => {
      if (CSS.supports('field-sizing', 'content')) return true;
      const cs = getComputedStyle(node);
      const rect = node.getBoundingClientRect();
      const expected = 2 * parseFloat(cs.lineHeight) + 22;
      if (Math.abs(rect.height - expected) > 2) {
        throw new Error(`Expected 2lh+22px height (~${expected}px), got ${rect.height}px`);
      }
      return false;
    });
    expect(typeof supportsFieldSizing).toBe('boolean');

    await expect.poll(() => dialog.evaluate((node) => Math.round(node.getBoundingClientRect().width))).toBe(650);
    await expect(dialog).toHaveCSS('padding-left', '24px');
    await expect(dialog).toHaveCSS('padding-right', '24px');
    const footer = dialog.locator('.af-svc-dlg-foot');
    await expect(footer).toHaveCSS('margin-left', '-24px');
    await expect(footer).toHaveCSS('margin-right', '-24px');

    const controls = footer.locator('button, a');
    await expect(controls).toHaveCount(3);
    const boxes = await controls.evaluateAll((nodes) =>
      nodes.map((node) => {
        const box = node.getBoundingClientRect();
        return { top: Math.round(box.top), height: box.height };
      }),
    );
    expect(new Set(boxes.map((box) => box.top)).size, 'the footer buttons wrapped').toBe(1);
    expect(boxes.map((box) => box.height)).toEqual([34, 34, 34]);

    // Space around the buttons, as in the page's other divided dialog footers: 14px above, 16px below.
    const space = await footer.evaluate((node) => {
      const control = node.querySelector('button')!.getBoundingClientRect();
      const frame = node.closest('dialog')!;
      return {
        above: control.top - node.getBoundingClientRect().top - parseFloat(getComputedStyle(node).borderTopWidth),
        below: frame.getBoundingClientRect().bottom - parseFloat(getComputedStyle(frame).borderBottomWidth) - control.bottom,
      };
    });
    expect(Math.round(space.above)).toBe(14);
    expect(Math.round(space.below)).toBe(16);
  });

  test('keeps the Services Outline Manager dialog footer aligned with Network (34px buttons, 16px bottom, 2lh fallback)', async ({ page }) => {
    await page.setViewportSize({ width: 1600, height: 1000 });
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/auth\/services(?:\?.*)?$/, (route) =>
      json(route, {
        outlinevpn: {
          id: 'outlinevpn',
          name: 'Outline VPN',
          slug: 'outlinevpn',
          status: 'running',
          version: '1.12.0',
          installed_version: '1.12.0',
          default_port: 28441,
          active_port: 28441,
          managed_by: 'systemd',
          process: 'outline-ss-server',
          enabled: true,
        },
      }),
    );
    await page.route(/\/api\/v1\/admin\/services\/outlinevpn\/manager-config(?:\?.*)?$/, (route) =>
      json(route, {
        manager_config: JSON.stringify({
          apiUrl: 'https://vpn.atlas.example.com:28441/ExampleSyntheticPath01',
          certSha256: '0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF',
        }),
      }),
    );
    await page.goto('/?tab=services');
    const outlineTile = page.locator('article.af-service-tile').filter({
      has: page.getByRole('heading', { name: 'Outline VPN', exact: true }),
    });
    await expect(outlineTile).toBeVisible();
    await outlineTile.locator('.af-menu-trigger').click();
    const menu = page.locator('.af-menu:popover-open').first();
    await expect(menu).toBeVisible();
    await menu.getByRole('button', { name: 'Outline Manager access', exact: true }).click();

    const dialog = page.getByRole('dialog', { name: 'Outline Manager access' });
    await expect(dialog).toBeVisible();
    await dialog.getByRole('button', { name: 'Show config', exact: true }).click();
    const config = dialog.locator('#outline-manager-config');
    await expect(config).toBeVisible();

    const fallbackHeightOk = await config.evaluate((node) => {
      if (CSS.supports('field-sizing', 'content')) return true;
      const cs = getComputedStyle(node);
      return Math.abs(node.getBoundingClientRect().height - (2 * parseFloat(cs.lineHeight) + 22)) <= 2;
    });
    expect(fallbackHeightOk).toBe(true);

    const footer = dialog.locator('.af-svc-dlg-foot.af-svc-outline-foot');
    await expect(footer).toBeVisible();
    const controls = footer.locator('button, a');
    await expect(controls).toHaveCount(3);
    const heights = await controls.evaluateAll((nodes) => nodes.map((n) => Math.round(n.getBoundingClientRect().height)));
    expect(heights).toEqual([34, 34, 34]);
    const space = await footer.evaluate((node) => {
      const control = node.querySelector('button')!.getBoundingClientRect();
      const frame = node.closest('dialog')!;
      return {
        above: control.top - node.getBoundingClientRect().top - parseFloat(getComputedStyle(node).borderTopWidth),
        below: frame.getBoundingClientRect().bottom - parseFloat(getComputedStyle(frame).borderBottomWidth) - control.bottom,
      };
    });
    expect(Math.round(space.above)).toBe(14);
    expect(Math.round(space.below)).toBe(16);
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
    await expect(dialog.locator('.af-v2-callout[data-tone="warn"]')).toContainText('Anyone with this access URL');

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
    const warnNotices = dialog.locator('.af-v2-callout[data-tone="warn"]');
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
    // Unchanged draft keeps Save disabled, with an empty status region and no "Up to date", and sends no request.
    await expect(saveBtn).toBeDisabled();
    await expect(editDialog).not.toContainText('Up to date');
    await expect(editDialog.getByTestId('outline-edit-status')).toHaveText('');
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
    await expect(editDialog.locator('.af-v2-callout[data-tone="warn"]')).toContainText(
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
    await expect(outlinePanel.locator(':is(.af-section-head, .af-v2-section-head) :is(.af-tag, .af-v2-chip)')).toHaveText('Unavailable');
    await expect(outlinePanel).toContainText(
      'Outline management is not available on this server. Update AetherFlow to manage access keys.',
    );
    await expect(outlinePanel.locator('.af-v2-callout[data-tone="bad"]')).toHaveCount(0);
    await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveCount(0);
    expect(recorder.keysGetCalls).toBe(0);

    // Advance past two 15s polling intervals; 404 must stop further Outline status polls.
    await page.clock.runFor(35_000);
    expect(recorder.statusCalls).toBe(1);
    expect(recorder.keysGetCalls).toBe(0);
  });
});

test.describe('Network UI v2 interactions', () => {
  test('summary tiles switch tabs with aria-current and named Network tablist', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');

    const tablist = page.getByRole('tablist', { name: 'Network sections', exact: true });
    await expect(tablist).toBeVisible();

    const wgTile = page.getByTestId('net-summary-wireguard');
    const wgPeersTile = page.getByTestId('net-summary-wg-peers');
    const tsTile = page.getByTestId('net-summary-tailscale');
    const tailnetTile = page.getByTestId('net-summary-tailnet');
    const outlineTile = page.getByTestId('net-summary-outline');
    const accessTile = page.getByTestId('net-summary-access');
    const allTiles = [wgTile, wgPeersTile, tsTile, tailnetTile, outlineTile, accessTile];

    const wgTab = page.getByRole('tab', { name: 'WireGuard', exact: true });
    const tsTab = page.getByRole('tab', { name: 'Tailscale', exact: true });
    const outlineTab = page.getByRole('tab', { name: 'Outline', exact: true });
    const accessTab = page.getByRole('tab', { name: 'External access', exact: true });

    const expectOnlyTileCurrent = async (activeTile: ReturnType<Page['getByTestId']>) => {
      for (const tile of allTiles) {
        await expect(tile).not.toHaveAttribute('aria-pressed');
        if (tile === activeTile) {
          await expect(tile).toHaveAttribute('aria-current', 'true');
        } else {
          await expect(tile).not.toHaveAttribute('aria-current');
        }
      }
    };

    await expect(wgTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(wgTile);

    await tsTile.click();
    await expect(tsTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(tsTile);

    await outlineTile.click();
    await expect(outlineTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(outlineTile);

    await accessTile.click();
    await expect(accessTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(accessTile);

    await tailnetTile.click();
    await expect(tsTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(tsTile);

    await wgPeersTile.click();
    await expect(wgTab).toHaveAttribute('aria-selected', 'true');
    await expectOnlyTileCurrent(wgTile);
  });

  test('WireGuard row menu revoke confirm names the selected peer', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');

    const wgGrid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(wgGrid.getByText('alex-workstation')).toBeVisible();

    const alexRow = wgGrid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    const revokeBtn = alexRow.getByRole('button', { name: /^Revoke peer$/i, includeHidden: true });
    await clickAction(revokeBtn);

    const confirmDialog = page.getByRole('dialog', { name: /Revoke WireGuard peer alex-workstation\?/i });
    await expect(confirmDialog).toBeVisible();
    await expect(confirmDialog).toContainText(
      'alex-workstation will immediately lose VPN access and its persistent configuration will be removed.',
    );

    await confirmDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(confirmDialog).toBeHidden();
  });

  test('External access hides Save/Discard when clean, reveals on dirty toggle without dropping switch focus, and saves/discards cleanly', async ({ page }) => {
    let ingressState = structuredClone(RICH_INGRESS.configs);
    const putPayloads: Array<{ app: string; body: Record<string, unknown> }> = [];
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), { configs: ingressState }, 'running');
    await page.route(/\/api\/v1\/admin\/ingress\/configs(?:\?.*)?$/, (route) =>
      json(route, { configs: ingressState }),
    );
    await page.route(/\/api\/v1\/admin\/ingress\/apps\/([^/?]+)(?:\?.*)?$/, async (route) => {
      expect(route.request().method()).toBe('PUT');
      const match = new URL(route.request().url()).pathname.match(/\/apps\/([^/]+)$/);
      const app = match ? decodeURIComponent(match[1]) : '';
      const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
      putPayloads.push({ app, body });
      ingressState = ingressState.map((cfg) =>
        cfg.appName === app
          ? {
              ...cfg,
              externalAccessEnabled: Boolean(body.externalAccessEnabled),
              tlsEnabled: Boolean(body.tlsEnabled),
              publicDomain: typeof body.publicDomain === 'string' ? body.publicDomain : cfg.publicDomain,
            }
          : cfg,
      );
      const updated = ingressState.find((cfg) => cfg.appName === app) ?? body;
      return json(route, { config: updated });
    });

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'External access', exact: true }).click();

    const table = page.getByRole('table', { name: 'Application external access', exact: true });
    await expect(table).toBeVisible();

    const jellyfinRow = table.getByRole('row').filter({ hasText: 'jellyfin' }).first();
    await expect(jellyfinRow).toBeVisible();

    // Clean state: Save/Discard are omitted from the DOM, status says "Up to date", switches carry reactive aria-checked.
    await expect(jellyfinRow.getByRole('button', { name: 'Save external access', exact: true })).toHaveCount(0);
    await expect(jellyfinRow.getByRole('button', { name: 'Discard changes', exact: true })).toHaveCount(0);
    await expect(jellyfinRow.getByRole('status')).toHaveText('Up to date');

    const tlsSwitch = jellyfinRow.getByRole('switch', { name: 'Enable automatic TLS', exact: true });
    const accessSwitch = jellyfinRow.getByRole('switch', { name: 'Enable external access', exact: true });
    await expect(accessSwitch).toHaveAttribute('aria-checked', 'true');
    await expect(tlsSwitch).toHaveAttribute('aria-checked', 'true');

    // Toggle TLS switch via keyboard/click: focus stays on switch, aria-checked flips, Save/Discard appear.
    await tlsSwitch.focus();
    await tlsSwitch.click();
    await expect(tlsSwitch).toBeFocused();
    await expect(tlsSwitch).toHaveAttribute('aria-checked', 'false');
    await expect(jellyfinRow.getByRole('status')).toHaveText('Unsaved changes');
    const saveBtn = jellyfinRow.getByRole('button', { name: 'Save external access', exact: true });
    const discardBtn = jellyfinRow.getByRole('button', { name: 'Discard changes', exact: true });
    await expect(saveBtn).toBeVisible();
    await expect(discardBtn).toBeVisible();

    // Discard via keyboard restores clean state, unmounts Save/Discard, and moves focus to Enable external access switch (3.2 / 6.1g).
    await discardBtn.focus();
    await expect(discardBtn).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(tlsSwitch).toHaveAttribute('aria-checked', 'true');
    await expect(jellyfinRow.getByRole('status')).toHaveText('Up to date');
    await expect(saveBtn).toHaveCount(0);
    await expect(discardBtn).toHaveCount(0);
    await expect(accessSwitch, '6.1g: Discard must move focus to Enable external access switch instead of <body>').toBeFocused();

    // Dirty again and Save via keyboard: sends PUT, unmounts Save/Discard, and moves focus to Enable external access switch (3.2 / 6.1g).
    await tlsSwitch.focus();
    await tlsSwitch.click();
    await expect(tlsSwitch).toBeFocused();
    await expect(saveBtn).toBeVisible();
    await saveBtn.focus();
    await expect(saveBtn).toBeFocused();
    await page.keyboard.press('Enter');
    await expect.poll(() => putPayloads.length).toBe(1);
    expect(putPayloads[0]).toMatchObject({
      app: 'jellyfin',
      body: { externalAccessEnabled: true, tlsEnabled: false },
    });
    await expect(jellyfinRow.getByRole('status')).toHaveText('Up to date');
    await expect(saveBtn).toHaveCount(0);
    await expect(discardBtn).toHaveCount(0);
    await expect(accessSwitch, '6.1g: Save must move focus to Enable external access switch instead of <body>').toBeFocused();
  });

  test('wide scrollable tables expose a single keyboard focus stop and accessible names without page overflow', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');

    const checkScrollableTables = async (tabLabel: string) => {
      const results = await page.evaluate(() => {
        const main = document.querySelector('main[data-dashboard-main]');
        const docOverflow = document.documentElement.scrollWidth - window.innerWidth;
        const mainOverflow = main ? main.scrollWidth - main.clientWidth : 0;
        const tables = Array.from(document.querySelectorAll('#main-content table')).filter((el) => {
          const rect = el.getBoundingClientRect();
          return rect.width > 0 && rect.height > 0;
        });
        const issues: string[] = [];
        for (const table of tables) {
          let scrollHost: HTMLElement | null = null;
          let cur: HTMLElement | null = table.parentElement;
          while (cur && cur !== main) {
            const overflowX = getComputedStyle(cur).overflowX;
            if ((overflowX === 'auto' || overflowX === 'scroll') && cur.scrollWidth > cur.clientWidth + 1) {
              scrollHost = cur;
              break;
            }
            cur = cur.parentElement;
          }
          const tableEl = table as HTMLElement;
          const wrapFocusable = Boolean(scrollHost && scrollHost.tabIndex >= 0);
          const tableFocusable = tableEl.tabIndex >= 0;
          if (wrapFocusable && tableFocusable) {
            issues.push(`doubled focus stop: both wrapper (${scrollHost?.className}) and <table> have tabindex>=0`);
          }
          if (tableFocusable && scrollHost && scrollHost.getAttribute('role') === 'region') {
            issues.push(`redundant role="region" on scroll wrapper around focusable <table>`);
          }
          if (!scrollHost) continue;
          const focusable = wrapFocusable
            ? scrollHost
            : scrollHost.querySelector<HTMLElement>('[role="grid"][tabindex="0"], [tabindex="0"]');
          if (!focusable) {
            issues.push(`scrollable table wrapper lacks tabindex="0": ${(scrollHost.className || scrollHost.tagName)}`);
            continue;
          }
          const hasName = Boolean(
            (focusable.getAttribute('aria-label') || '').trim()
            || (focusable.getAttribute('aria-labelledby') || '').trim()
            || (table.getAttribute('aria-label') || '').trim()
            || (table.getAttribute('aria-labelledby') || '').trim(),
          );
          if (!hasName) {
            issues.push(`scrollable table focusable container lacks accessible name: ${focusable.tagName}`);
          }
          focusable.focus();
          if (document.activeElement !== focusable) {
            issues.push(`scrollable table container could not receive keyboard focus: ${focusable.tagName}`);
          }
        }
        return { docOverflow, mainOverflow, issues };
      });

      expect(results.docOverflow, `${tabLabel} doc overflow at 390px`).toBeLessThanOrEqual(1);
      expect(results.mainOverflow, `${tabLabel} main overflow at 390px`).toBeLessThanOrEqual(1);
      expect(results.issues, `${tabLabel} scrollable table focusability`).toEqual([]);
    };

    for (const tabName of ['WireGuard', 'Tailscale', 'Outline', 'External access', 'Diagnostics']) {
      await page.getByRole('tab', { name: tabName, exact: true }).click();
      await expect(page.getByRole('tab', { name: tabName, exact: true })).toHaveAttribute('aria-selected', 'true');
      await page.waitForLoadState('networkidle');
      await checkScrollableTables(tabName);
    }
  });
});

test.describe('Network UI v2 poll stability', () => {
  async function installChangingNetworkPollMocks(page: Page, baseTimeMs: number) {
    let statusPolls = 0;
    let outlinePolls = 0;
    let ingressPolls = 0;

    await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');

    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      statusPolls += 1;
      const poll = statusPolls;
      const nowMs = baseTimeMs + poll * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      const wgPeers = (payload.wireguard as { peers: Array<Record<string, unknown>> }).peers;
      for (const peer of wgPeers) {
        if (peer.active) {
          // Default WireGuard sort ranks by (link_state, unnamed, name, public_key), so these
          // Connected peers stay in order while their handshake ages and transfer counters mutate in place.
          const ageMs = peer.name === 'maya-mobile' && poll >= 2
            ? 2_000
            : 10_000 + poll * 17_000;
          peer.latest_handshake = Math.floor((nowMs - ageMs) / 1000);
          peer.transfer_rx = String(Number(peer.transfer_rx) + poll * 5_368_709_120);
          peer.transfer_tx = String(Number(peer.transfer_tx) + poll * 5_368_709_120);
        }
      }
      return json(route, payload);
    });

    await page.route(/\/api\/v1\/admin\/network\/outline\/status(?:\?.*)?$/, (route) => {
      outlinePolls += 1;
      return json(route, {
        installed: true,
        configured: true,
        service_state: 'active',
        key_count: 4 + outlinePolls,
        server: {
          name: 'Atlas Outline',
          server_id: 'srv-atlas-01',
          version: '1.11.0',
          hostname_for_access_keys: 'vpn.atlas.example.com',
          port_for_new_access_keys: 28442,
          metrics_enabled: true,
        },
      });
    });

    await page.route(/\/api\/v1\/admin\/ingress\/configs(?:\?.*)?$/, (route) => {
      ingressPolls += 1;
      const configs = RICH_INGRESS.configs.map((cfg) =>
        cfg.appName === 'sonarr'
          ? {
              ...cfg,
              externalAccessEnabled: ingressPolls % 2 === 0,
              publicDomain: ingressPolls % 2 === 0 ? 'sonarr.atlas.example.com' : '',
            }
          : { ...cfg },
      );
      return json(route, { configs });
    });

    return {
      get statusPolls() { return statusPolls; },
      get outlinePolls() { return outlinePolls; },
      get ingressPolls() { return ingressPolls; },
    };
  }

  test('WireGuard row menu stays open with focus on the same node across two changing polls', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });
    const counters = await installChangingNetworkPollMocks(page, baseTimeMs);

    await page.goto('/?tab=network');
    // Wait for WASM hydration and the first network status poll cleanly (cold boot under --workers=2).
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => counters.statusPolls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);
    const wgGrid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(wgGrid.getByText('alex-workstation')).toBeVisible({ timeout: 15_000 });

    const alexRow = wgGrid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    const menuTrigger = alexRow.locator('button[popovertarget], .af-menu-trigger').first();
    await expect(menuTrigger).toBeVisible();
    await menuTrigger.click();

    const openMenu = page.locator('.af-menu:popover-open').first();
    await expect(openMenu).toBeVisible();
    const firstMenuItem = openMenu.locator('button, [role="menuitem"]').first();
    await firstMenuItem.focus();
    await expect(firstMenuItem).toBeFocused();

    const captured = await page.evaluate(() => {
      const menu = document.querySelector<HTMLElement>('.af-menu:popover-open');
      const active = document.activeElement;
      const row = menu?.closest('tr') ?? null;
      (window as unknown as Record<string, unknown>).__afWgPollNodes = {
        menu,
        menuId: menu?.id ?? null,
        active,
        row,
      };
      return { hasMenu: Boolean(menu), hasActive: Boolean(active), hasRow: Boolean(row) };
    });
    expect(captured).toEqual({ hasMenu: true, hasActive: true, hasRow: true });

    const beforeStatus = counters.statusPolls;
    const rowText0 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => counters.statusPolls).toBeGreaterThanOrEqual(beforeStatus + 1);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText0);
    const rowText1 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => counters.statusPolls).toBeGreaterThanOrEqual(beforeStatus + 2);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText1);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, {
        menu: HTMLElement | null;
        menuId: string | null;
        active: Element | null;
        row: Element | null;
      }>).__afWgPollNodes;
      return {
        menuConnected: Boolean(saved.menu?.isConnected),
        menuOpen: Boolean(saved.menu?.matches(':popover-open')),
        menuIdBefore: saved.menuId,
        menuIdAfter: saved.menu?.id ?? null,
        rowConnected: Boolean(saved.row?.isConnected),
        rowStillAlex: Boolean(saved.row?.textContent?.includes('alex-workstation')),
        activeConnected: Boolean(saved.active?.isConnected),
        sameFocusNode: document.activeElement === saved.active,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });

    expect(after.rowConnected, 'WireGuard <tr> must stay mounted across changing polls').toBe(true);
    expect(after.rowStillAlex, 'Keyed WireGuard <tr> must remain bound to alex-workstation across polls').toBe(true);
    expect(after.menuConnected, 'WireGuard row menu must stay mounted across changing polls').toBe(true);
    expect(after.menuOpen, 'WireGuard row menu must stay open across changing polls').toBe(true);
    expect(after.menuIdAfter, 'WireGuard row ActionMenu must not be recreated on poll').toBe(after.menuIdBefore);
    expect(after.activeConnected, 'Focused node inside row menu must stay connected').toBe(true);
    expect(after.sameFocusNode, `Focus dropped to <${after.activeTag}> across polls`).toBe(true);
  });

  test('focused Network tab keeps focus on the same node across two changing polls', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });
    const counters = await installChangingNetworkPollMocks(page, baseTimeMs);

    await page.goto('/?tab=network');
    const outlineTab = page.getByRole('tab', { name: 'Outline', exact: true });
    await expect(outlineTab).toBeVisible();
    await expect.poll(() => counters.statusPolls).toBeGreaterThanOrEqual(1);
    await expect.poll(() => counters.outlinePolls).toBeGreaterThanOrEqual(1);
    await expect.poll(() => counters.ingressPolls).toBeGreaterThanOrEqual(1);

    await outlineTab.focus();
    await expect(outlineTab).toBeFocused();
    await page.evaluate(() => {
      (window as unknown as Record<string, unknown>).__afNetTabBefore = document.activeElement;
    });

    const outlineText0 = (await outlineTab.textContent()) ?? '';
    const statusBefore = counters.statusPolls;
    const outlineBefore = counters.outlinePolls;
    const ingressBefore = counters.ingressPolls;

    await page.clock.runFor(16_000);
    await expect.poll(() => counters.statusPolls).toBeGreaterThanOrEqual(statusBefore + 1);
    await expect.poll(() => counters.outlinePolls).toBeGreaterThanOrEqual(outlineBefore + 1);
    await expect.poll(() => counters.ingressPolls).toBeGreaterThanOrEqual(ingressBefore + 1);
    await expect.poll(async () => (await outlineTab.textContent()) ?? '').not.toBe(outlineText0);
    const outlineText1 = (await outlineTab.textContent()) ?? '';

    await page.clock.runFor(16_000);
    await expect.poll(() => counters.statusPolls).toBeGreaterThanOrEqual(statusBefore + 2);
    await expect.poll(() => counters.outlinePolls).toBeGreaterThanOrEqual(outlineBefore + 2);
    await expect.poll(() => counters.ingressPolls).toBeGreaterThanOrEqual(ingressBefore + 2);
    await expect.poll(async () => (await outlineTab.textContent()) ?? '').not.toBe(outlineText1);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, Element | null>).__afNetTabBefore;
      return {
        connected: Boolean(saved?.isConnected),
        sameFocusNode: document.activeElement === saved,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });

    expect(after.connected, 'Network tab button must stay mounted across polls').toBe(true);
    expect(after.sameFocusNode, `Focused Network tab dropped to <${after.activeTag}> across polls`).toBe(true);
  });

  async function readVisibleRowOrder(grid: ReturnType<Page['getByRole']>): Promise<string[]> {
    return grid.locator('tbody tr:not([aria-hidden="true"])').evaluateAll((rows) =>
      rows.map((tr) => (tr.textContent ?? '').replace(/\s+/g, ' ').trim()),
    );
  }

  test('6.1a: WireGuard Received sort holds row order and open menu focus across two reordering polls, then re-sorts on disengage', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    let statusPolls = 0;
    let triggerReorder = false;
    let reorderStep = 0;
    await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      statusPolls += 1;
      const nowMs = baseTimeMs + statusPolls * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      const wgPeers = (payload.wireguard as { peers: Array<Record<string, unknown>> }).peers;
      if (triggerReorder) {
        reorderStep += 1;
        for (const peer of wgPeers) {
          if (peer.name === 'maya-mobile') {
            // Overtakes alex-workstation (and studio-gateway) on Received.
            peer.transfer_rx = String(500_000_000_000 + reorderStep * 50_000_000_000);
          } else if (peer.name === 'alex-workstation') {
            peer.transfer_rx = String(48_318_382_080 + reorderStep * 2_147_483_648);
          }
        }
      }
      return json(route, payload);
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => statusPolls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    const wgGrid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(wgGrid.getByText('alex-workstation')).toBeVisible({ timeout: 15_000 });

    // Sort by Received descending so alex-workstation (48 GB) starts ahead of maya-mobile (12 GB).
    const rxHeader = wgGrid.getByRole('columnheader', { name: /Received/i });
    const rxSortBtn = rxHeader.getByRole('button');
    await rxSortBtn.click();
    await expect(rxHeader).toHaveAttribute('aria-sort', 'ascending');
    await rxSortBtn.click();
    await expect(rxHeader).toHaveAttribute('aria-sort', 'descending');

    const initialOrder = await readVisibleRowOrder(wgGrid);
    const initialAlexIdx = initialOrder.findIndex((t) => t.includes('alex-workstation'));
    const initialMayaIdx = initialOrder.findIndex((t) => t.includes('maya-mobile'));
    expect(initialAlexIdx).toBeGreaterThanOrEqual(0);
    expect(initialMayaIdx).toBeGreaterThan(initialAlexIdx);

    // Open the ⋯ menu on alex-workstation and focus its first item.
    const alexRow = wgGrid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    const menuTrigger = alexRow.locator('button[popovertarget], .af-menu-trigger').first();
    await expect(menuTrigger).toBeVisible();
    await menuTrigger.click();

    const openMenu = page.locator('.af-menu:popover-open').first();
    await expect(openMenu).toBeVisible();
    const firstMenuItem = openMenu.locator('button, [role="menuitem"]').first();
    await firstMenuItem.focus();
    await expect(firstMenuItem).toBeFocused();

    const captured = await page.evaluate(() => {
      const menu = document.querySelector<HTMLElement>('.af-menu:popover-open');
      const active = document.activeElement;
      const row = menu?.closest('tr') ?? null;
      (window as unknown as Record<string, unknown>).__afWgRxNodes = {
        menu,
        menuId: menu?.id ?? null,
        active,
        row,
      };
      return { hasMenu: Boolean(menu), hasActive: Boolean(active), hasRow: Boolean(row) };
    });
    expect(captured).toEqual({ hasMenu: true, hasActive: true, hasRow: true });

    // Enable RX reorder and advance through two 10s polls.
    triggerReorder = true;
    const beforePolls = statusPolls;
    const rowText0 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 1);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText0);
    const rowText1 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 2);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText1);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, {
        menu: HTMLElement | null;
        menuId: string | null;
        active: Element | null;
        row: Element | null;
      }>).__afWgRxNodes;
      return {
        rowConnected: Boolean(saved.row?.isConnected),
        rowStillAlex: Boolean(saved.row?.textContent?.includes('alex-workstation')),
        menuConnected: Boolean(saved.menu?.isConnected),
        menuOpen: Boolean(saved.menu?.matches(':popover-open')),
        menuIdBefore: saved.menuId,
        menuIdAfter: saved.menu?.id ?? null,
        activeConnected: Boolean(saved.active?.isConnected),
        sameFocusNode: document.activeElement === saved.active,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });

    expect(after.rowConnected, '6.1a: WireGuard <tr> must stay mounted across RX reorder polls').toBe(true);
    expect(after.rowStillAlex, '6.1a: WireGuard <tr> must stay bound to alex-workstation').toBe(true);
    expect(after.menuConnected, '6.1a: WireGuard row menu must stay mounted').toBe(true);
    expect(after.menuOpen, '6.1a: WireGuard row menu closed on RX reorder poll').toBe(true);
    expect(after.menuIdAfter, '6.1a: WireGuard ActionMenu recreated on RX reorder poll').toBe(after.menuIdBefore);
    expect(after.activeConnected, '6.1a: Focused menu item disconnected on RX reorder poll').toBe(true);
    expect(after.sameFocusNode, `6.1a: Focus dropped to <${after.activeTag}> on RX reorder poll`).toBe(true);

    // While engaged, order stays held (alex-workstation remains above maya-mobile).
    const heldOrder = await readVisibleRowOrder(wgGrid);
    expect(heldOrder.findIndex((t) => t.includes('alex-workstation'))).toBeLessThan(
      heldOrder.findIndex((t) => t.includes('maya-mobile')),
    );

    // Close the menu and move focus out of the table: live Received sort now re-applies.
    await page.keyboard.press('Escape');
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
    await page.getByRole('tab', { name: 'WireGuard', exact: true }).focus();

    await expect.poll(async () => {
      const order = await readVisibleRowOrder(wgGrid);
      const mayaIdx = order.findIndex((t) => t.includes('maya-mobile'));
      const alexIdx = order.findIndex((t) => t.includes('alex-workstation'));
      return mayaIdx >= 0 && alexIdx >= 0 && mayaIdx < alexIdx;
    }).toBe(true);
  });

  test('6.1b: WireGuard default sort holds row order and open menu focus when handshake ages past 180s, then re-sorts on disengage', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    let statusPolls = 0;
    let ageAlexPast180 = false;
    let agedStep = 0;
    await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      statusPolls += 1;
      const nowMs = baseTimeMs + statusPolls * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      const wgPeers = (payload.wireguard as { peers: Array<Record<string, unknown>> }).peers;
      if (ageAlexPast180) {
        agedStep += 1;
        for (const peer of wgPeers) {
          if (peer.name === 'alex-workstation') {
            // Crosses 180s Connected -> Idle boundary (drops from rank 0 to rank 1, behind maya-mobile).
            peer.latest_handshake = Math.floor((nowMs - (240_000 + agedStep * 10_000)) / 1000);
            peer.transfer_rx = String(48_318_382_080 + agedStep * 1_073_741_824);
          }
        }
      }
      return json(route, payload);
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => statusPolls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    const wgGrid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(wgGrid.getByText('alex-workstation')).toBeVisible({ timeout: 15_000 });

    const initialOrder = await readVisibleRowOrder(wgGrid);
    expect(initialOrder.findIndex((t) => t.includes('alex-workstation'))).toBeLessThan(
      initialOrder.findIndex((t) => t.includes('maya-mobile')),
    );

    const alexRow = wgGrid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    const menuTrigger = alexRow.locator('button[popovertarget], .af-menu-trigger').first();
    await expect(menuTrigger).toBeVisible();
    await menuTrigger.click();

    const openMenu = page.locator('.af-menu:popover-open').first();
    await expect(openMenu).toBeVisible();
    const firstMenuItem = openMenu.locator('button, [role="menuitem"]').first();
    await firstMenuItem.focus();
    await expect(firstMenuItem).toBeFocused();

    await page.evaluate(() => {
      const menu = document.querySelector<HTMLElement>('.af-menu:popover-open');
      const active = document.activeElement;
      const row = menu?.closest('tr') ?? null;
      (window as unknown as Record<string, unknown>).__afWgDefaultNodes = {
        menu,
        menuId: menu?.id ?? null,
        active,
        row,
      };
    });

    ageAlexPast180 = true;
    const beforePolls = statusPolls;
    const rowText0 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 1);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText0);
    const rowText1 = (await alexRow.textContent()) ?? '';
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 2);
    await expect.poll(async () => (await alexRow.textContent()) ?? '').not.toBe(rowText1);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, {
        menu: HTMLElement | null;
        menuId: string | null;
        active: Element | null;
        row: Element | null;
      }>).__afWgDefaultNodes;
      return {
        rowConnected: Boolean(saved.row?.isConnected),
        rowStillAlex: Boolean(saved.row?.textContent?.includes('alex-workstation')),
        menuConnected: Boolean(saved.menu?.isConnected),
        menuOpen: Boolean(saved.menu?.matches(':popover-open')),
        menuIdBefore: saved.menuId,
        menuIdAfter: saved.menu?.id ?? null,
        activeConnected: Boolean(saved.active?.isConnected),
        sameFocusNode: document.activeElement === saved.active,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });

    expect(after.rowConnected, '6.1b: WireGuard <tr> must stay mounted across 180s rank transition').toBe(true);
    expect(after.rowStillAlex, '6.1b: WireGuard <tr> must stay bound to alex-workstation').toBe(true);
    expect(after.menuConnected, '6.1b: WireGuard row menu must stay mounted').toBe(true);
    expect(after.menuOpen, '6.1b: WireGuard row menu closed when handshake aged past 180s').toBe(true);
    expect(after.menuIdAfter, '6.1b: WireGuard ActionMenu recreated on 180s rank transition').toBe(after.menuIdBefore);
    expect(after.activeConnected, '6.1b: Focused menu item disconnected on 180s rank transition').toBe(true);
    expect(after.sameFocusNode, `6.1b: Focus dropped to <${after.activeTag}> on 180s rank transition`).toBe(true);

    // Order stays held while engaged.
    const heldOrder = await readVisibleRowOrder(wgGrid);
    expect(heldOrder.findIndex((t) => t.includes('alex-workstation'))).toBeLessThan(
      heldOrder.findIndex((t) => t.includes('maya-mobile')),
    );

    // Close menu and leave table -> alex-workstation moves below maya-mobile (Idle rank).
    await page.keyboard.press('Escape');
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
    await page.getByRole('tab', { name: 'WireGuard', exact: true }).focus();

    await expect.poll(async () => {
      const order = await readVisibleRowOrder(wgGrid);
      const mayaIdx = order.findIndex((t) => t.includes('maya-mobile'));
      const alexIdx = order.findIndex((t) => t.includes('alex-workstation'));
      return mayaIdx >= 0 && alexIdx >= 0 && mayaIdx < alexIdx;
    }).toBe(true);
  });

  test('6.1c: WireGuard keyboard arrow selection opens the same peer after a reordering poll', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    let statusPolls = 0;
    let ageAlexPast180 = false;
    await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      statusPolls += 1;
      const nowMs = baseTimeMs + statusPolls * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      const wgPeers = (payload.wireguard as { peers: Array<Record<string, unknown>> }).peers;
      if (ageAlexPast180) {
        for (const peer of wgPeers) {
          if (peer.name === 'alex-workstation') {
            peer.latest_handshake = Math.floor((nowMs - 240_000) / 1000);
          }
        }
      }
      return json(route, payload);
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => statusPolls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    const wgGrid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(wgGrid.getByText('maya-mobile')).toBeVisible({ timeout: 15_000 });

    // Default order: [0] alex-workstation, [1] ephemeral-debug, [2] maya-mobile.
    // Focus grid and arrow down twice to select maya-mobile.
    await wgGrid.focus();
    await expect(wgGrid).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('ArrowDown');

    const selectedRowBefore = await wgGrid.evaluate((el) => {
      const id = el.getAttribute('aria-activedescendant');
      return id ? (document.getElementById(id)?.textContent ?? '') : '';
    });
    expect(selectedRowBefore).toContain('maya-mobile');

    // Trigger poll that drops alex-workstation from rank 0 to rank 1 (index 2 if unheld).
    ageAlexPast180 = true;
    const beforePolls = statusPolls;
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 1);
    await expect(wgGrid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first()).toContainText('Idle');

    // Pressing Enter must still open maya-mobile's Edit dialog, not alex-workstation's.
    await page.keyboard.press('Enter');
    const editDialog = page.getByRole('dialog', { name: 'Edit WireGuard peer', exact: true });
    await expect(editDialog).toBeVisible();
    await expect(
      editDialog.getByLabel('Peer name', { exact: true }),
      '6.1c: Enter after reordering poll opened the wrong WireGuard peer',
    ).toHaveValue('maya-mobile');
  });

  // 6.1d is a regression guard, not proof of a fixed defect: Leptos patches an equal-length tab list in
  // place, so no build so far has rebuilt a tab button when a count badge appears or disappears.
  test('6.1d: regression guard: focused Network tab keeps focus on the same node when Tailscale warn count appears and disappears', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    let statusPolls = 0;
    await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      statusPolls += 1;
      const nowMs = baseTimeMs + statusPolls * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      const ts = payload.tailscale as Record<string, unknown>;
      const self = ts.self as Record<string, unknown>;
      // Poll 1: 0 warnings (no count badge); Poll 2: 2 warnings (count badge appears); Poll 3: 0 warnings (count disappears).
      const showWarnings = statusPolls % 2 === 0;
      if (showWarnings) {
        ts.advertised_routes = ['10.66.66.0/24', '198.51.100.0/24'];
        ts.approved_routes = ['10.66.66.0/24'];
        ts.health = ['Subnet route 198.51.100.0/24 is awaiting approval in the Tailscale admin console.'];
        self.key_expiry = new Date(nowMs + 5 * 86_400_000).toISOString();
      } else {
        ts.advertised_routes = ['10.66.66.0/24'];
        ts.approved_routes = ['10.66.66.0/24'];
        ts.health = [];
        self.key_expiry = new Date(nowMs + 90 * 86_400_000).toISOString();
      }
      return json(route, payload);
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist')).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => statusPolls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    // Match both v2 (exact "Tailscale", count aria-hidden) and r1 ("Tailscale 2") for cross-bundle verification.
    const tsTab = page.getByRole('tab', { name: /^Tailscale(?:\s+\d+)?$/ });
    await expect(tsTab).toBeVisible({ timeout: 15_000 });
    await expect(tsTab.locator('.af-v2-tab-count')).toHaveCount(0);

    await tsTab.focus();
    await expect(tsTab).toBeFocused();
    await page.evaluate(() => {
      (window as unknown as Record<string, unknown>).__afTsTabBefore = document.activeElement;
    });

    const beforePolls = statusPolls;
    // Poll 2: warn count appears (None -> Some("2")).
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 1);
    await expect(tsTab.locator('.af-v2-tab-count')).toHaveCount(1);
    await expect(tsTab.locator('.af-v2-tab-count')).toHaveAttribute('data-tone', 'warn');

    // Poll 3: warn count disappears (Some("2") -> None).
    await page.clock.runFor(11_000);
    await expect.poll(() => statusPolls).toBeGreaterThanOrEqual(beforePolls + 2);
    await expect(tsTab.locator('.af-v2-tab-count')).toHaveCount(0);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, Element | null>).__afTsTabBefore;
      return {
        connected: Boolean(saved?.isConnected),
        sameFocusNode: document.activeElement === saved,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });

    expect(after.connected, '6.1d: Tailscale tab button must stay mounted when warn count appears/disappears').toBe(true);
    expect(after.sameFocusNode, `6.1d: Focused Tailscale tab dropped to <${after.activeTag}> when warn count toggled`).toBe(true);
  });

  test('6.1e (insert): Outline holds focused maya-phone node and Enter target when a poll inserts bob-phone above it', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    let insertBob = false;
    let outlineStatusPolls = 0;

    await page.route(/\/api\/v1\/admin\/network\/outline\/status(?:\?.*)?$/, (route) => {
      if (route.request().method() !== 'GET') return route.fallback();
      outlineStatusPolls += 1;
      if (insertBob && !recorder.keys.some((k) => k.id === '9')) {
        recorder.keys.push({
          id: '9',
          name: 'bob-phone',
          port: 28442,
          method: 'chacha20-ietf-poly1305',
          data_limit_bytes: 10_000_000_000,
          transfer_30d_bytes: 1_250_000_000,
        });
      }
      return json(route, {
        installed: true,
        service_state: 'active',
        configured: true,
        key_count: recorder.keys.length,
        transfer_30d_bytes: 57_770_000_000 + outlineStatusPolls * 1_000_000,
        server: {
          name: 'Atlas Outline',
          server_id: 'srv-atlas-01',
          version: '1.11.0',
          hostname_for_access_keys: 'vpn.atlas.example.com',
          port_for_new_access_keys: 28442,
          metrics_enabled: true,
        },
      });
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid.getByText('maya-phone')).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => recorder.keysGetCalls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    // Focus maya-phone's key button (works whether tabindex is default or -1).
    const mayaRow = grid.locator('tbody tr').filter({ hasText: 'maya-phone' }).first();
    const mayaBtn = mayaRow.locator('.af-net-key-name-btn');
    await mayaBtn.focus();
    await expect(mayaBtn).toBeFocused();
    await page.evaluate(() => {
      (window as unknown as Record<string, unknown>).__afOutlineMayaBtn = document.activeElement;
    });

    // Next 15s poll inserts bob-phone (sorts alphabetically between alex-laptop and maya-phone).
    insertBob = true;
    const keysCallsBefore = recorder.keysGetCalls;
    await page.clock.runFor(16_000);
    await expect.poll(() => recorder.keysGetCalls).toBeGreaterThan(keysCallsBefore);
    await expect(grid.getByText('bob-phone')).toBeVisible();

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, HTMLElement | null>).__afOutlineMayaBtn;
      const active = document.activeElement as HTMLElement | null;
      return {
        connected: Boolean(saved?.isConnected),
        sameFocusNode: active === saved,
        activeText: (active?.textContent ?? '').replace(/\s+/g, ' ').trim(),
        activeAria: active?.getAttribute('aria-label') ?? '',
      };
    });

    expect(after.connected, '6.1e: Focused maya-phone button must stay mounted').toBe(true);
    expect(after.sameFocusNode, '6.1e: Focus must stay on maya-phone button node').toBe(true);
    expect(after.activeText, '6.1e: Focused button was silently rewritten to another key').toContain('maya-phone');

    // Pressing Enter must open maya-phone's Edit dialog, NOT bob-phone's.
    await page.keyboard.press('Enter');
    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key', exact: true });
    await expect(editDialog).toBeVisible();
    await expect(
      editDialog.getByLabel('Key name', { exact: true }),
      '6.1e: Enter after insert poll opened the wrong Outline key dialog',
    ).toHaveValue('maya-phone');

    // Close dialog and move focus out of table -> bob-phone now sorts above maya-phone.
    await page.keyboard.press('Escape');
    await expect(editDialog).toBeHidden();
    await page.getByRole('tab', { name: 'Outline', exact: true }).focus();
    await expect.poll(async () => {
      const order = await readVisibleRowOrder(grid);
      const bobIdx = order.findIndex((t) => t.includes('bob-phone'));
      const mayaIdx = order.findIndex((t) => t.includes('maya-phone'));
      return bobIdx >= 0 && mayaIdx >= 0 && bobIdx < mayaIdx;
    }).toBe(true);
  });

  test('6.1e (Data used sort): Outline holds focused key and Enter target across usage-reordering polls', async ({ page }) => {
    const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');
    await page.clock.install({ time: baseTimeMs });

    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    let reorderUsage = false;
    let outlineStatusPolls = 0;

    await page.route(/\/api\/v1\/admin\/network\/outline\/status(?:\?.*)?$/, (route) => {
      if (route.request().method() !== 'GET') return route.fallback();
      outlineStatusPolls += 1;
      if (reorderUsage) {
        for (const key of recorder.keys) {
          if (key.name === 'studio-tablet') {
            key.transfer_30d_bytes = 95_000_000_000 + outlineStatusPolls * 1_000_000_000;
          } else if (key.name === 'alex-laptop') {
            key.transfer_30d_bytes = 46_200_000_000 + outlineStatusPolls * 100_000_000;
          }
        }
      }
      return json(route, {
        installed: true,
        service_state: 'active',
        configured: true,
        key_count: recorder.keys.length,
        transfer_30d_bytes: 57_770_000_000 + outlineStatusPolls * 2_000_000,
        server: {
          name: 'Atlas Outline',
          server_id: 'srv-atlas-01',
          version: '1.11.0',
          hostname_for_access_keys: 'vpn.atlas.example.com',
          port_for_new_access_keys: 28442,
          metrics_enabled: true,
        },
      });
    });

    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();

    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid.getByText('alex-laptop')).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => recorder.keysGetCalls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);

    // Sort by Data used (30 days) descending: alex-laptop (46.2 GB) is row 0 ahead of studio-tablet (3.15 GB).
    const usedHeader = grid.getByRole('columnheader', { name: /Data used/i });
    const usedSortBtn = usedHeader.getByRole('button');
    await usedSortBtn.click();
    await expect(usedHeader).toHaveAttribute('aria-sort', 'ascending');
    await usedSortBtn.click();
    await expect(usedHeader).toHaveAttribute('aria-sort', 'descending');

    const initialOrder = await readVisibleRowOrder(grid);
    expect(initialOrder.findIndex((t) => t.includes('alex-laptop'))).toBeLessThan(
      initialOrder.findIndex((t) => t.includes('studio-tablet')),
    );

    const alexBtn = grid.locator('tbody tr').filter({ hasText: 'alex-laptop' }).first().locator('.af-net-key-name-btn');
    await alexBtn.focus();
    await expect(alexBtn).toBeFocused();
    await page.evaluate(() => {
      (window as unknown as Record<string, unknown>).__afOutlineAlexBtn = document.activeElement;
    });

    // Poll makes studio-tablet overtake alex-laptop in 30-day data usage.
    reorderUsage = true;
    const keysCallsBefore = recorder.keysGetCalls;
    await page.clock.runFor(16_000);
    await expect.poll(() => recorder.keysGetCalls).toBeGreaterThan(keysCallsBefore);
    await expect.poll(async () => {
      const studioText = (await grid.locator('tbody tr').filter({ hasText: 'studio-tablet' }).first().textContent()) ?? '';
      return !studioText.includes('3.15') && !studioText.includes('2.93');
    }).toBe(true);

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, HTMLElement | null>).__afOutlineAlexBtn;
      const active = document.activeElement as HTMLElement | null;
      return {
        connected: Boolean(saved?.isConnected),
        sameFocusNode: active === saved,
        activeText: (active?.textContent ?? '').replace(/\s+/g, ' ').trim(),
      };
    });

    expect(after.connected, '6.1e (Data used): Focused alex-laptop button must stay mounted').toBe(true);
    expect(after.sameFocusNode, '6.1e (Data used): Focus must stay on alex-laptop button node').toBe(true);
    expect(after.activeText, '6.1e (Data used): Focused button was hijacked by studio-tablet').toContain('alex-laptop');

    // Held order keeps alex-laptop above studio-tablet while engaged.
    const heldOrder = await readVisibleRowOrder(grid);
    expect(heldOrder.findIndex((t) => t.includes('alex-laptop'))).toBeLessThan(
      heldOrder.findIndex((t) => t.includes('studio-tablet')),
    );

    // Pressing Enter opens alex-laptop, NOT studio-tablet.
    await page.keyboard.press('Enter');
    const editDialog = page.getByRole('dialog', { name: 'Edit Outline access key', exact: true });
    await expect(editDialog).toBeVisible();
    await expect(
      editDialog.getByLabel('Key name', { exact: true }),
      '6.1e (Data used): Enter opened the wrong Outline key dialog after usage reorder',
    ).toHaveValue('alex-laptop');

    // Close dialog and disengage table -> studio-tablet now overtakes alex-laptop.
    await page.keyboard.press('Escape');
    await expect(editDialog).toBeHidden();
    await page.getByRole('tab', { name: 'Outline', exact: true }).focus();
    await expect.poll(async () => {
      const order = await readVisibleRowOrder(grid);
      const studioIdx = order.findIndex((t) => t.includes('studio-tablet'));
      const alexIdx = order.findIndex((t) => t.includes('alex-laptop'));
      return studioIdx >= 0 && alexIdx >= 0 && studioIdx < alexIdx;
    }).toBe(true);
  });
});

test.describe('Network UI v2 poll stability, part 3', () => {
  const baseTimeMs = Date.parse('2026-12-03T12:00:00Z');

  type StatusMutator = (payload: Record<string, unknown>, nowMs: number, poll: number) => void;

  async function installMutatingStatus(page: Page, mutate: StatusMutator) {
    let polls = 0;
    await page.clock.install({ time: baseTimeMs });
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/network\/status(?:\?.*)?$/, (route) => {
      polls += 1;
      const nowMs = baseTimeMs + polls * 10_000;
      const payload = buildRichNetworkStatus(nowMs);
      mutate(payload, nowMs, polls);
      return json(route, payload);
    });
    return { recorder, get polls() { return polls; } };
  }

  async function openWireGuard(page: Page, counters: { readonly polls: number }) {
    await page.goto('/?tab=network');
    await expect(page.getByRole('tablist', { name: 'Network sections', exact: true })).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => counters.polls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);
    const grid = page.getByRole('grid', { name: 'WireGuard peers', exact: true });
    await expect(grid.getByText('alex-workstation')).toBeVisible({ timeout: 15_000 });
    return grid;
  }

  async function rowOrder(grid: ReturnType<Page['getByRole']>): Promise<string[]> {
    return grid.locator('tbody tr:not([aria-hidden="true"])').evaluateAll((rows) =>
      rows.map((tr) => (tr.textContent ?? '').replace(/\s+/g, ' ').trim()),
    );
  }

  function ageAlex(payload: Record<string, unknown>, nowMs: number) {
    const peers = (payload.wireguard as { peers: Array<Record<string, unknown>> }).peers;
    for (const peer of peers) {
      if (peer.name === 'alex-workstation') {
        // Crosses the 180 s Connected -> Idle boundary.
        peer.latest_handshake = Math.floor((nowMs - 240_000) / 1000);
        peer.active = false;
      }
    }
  }

  test('6.1i: WireGuard Connected filter keeps an engaged row and its open menu when the peer stops matching, then re-filters on release', async ({ page }) => {
    let aged = false;
    const counters = await installMutatingStatus(page, (payload, nowMs) => {
      if (aged) ageAlex(payload, nowMs);
    });
    const grid = await openWireGuard(page, counters);

    const segment = page.getByRole('group', { name: 'Filter peers by status', exact: true });
    const connected = segment.getByRole('button', { name: /^Connected/ });
    await connected.click();
    await expect(connected).toHaveAttribute('aria-pressed', 'true');
    await expect(connected).toContainText('3');
    await expect(grid.getByText('studio-gateway')).toHaveCount(0);

    const alexRow = grid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    await alexRow.locator('button[popovertarget], .af-menu-trigger').first().click();
    const openMenu = page.locator('.af-menu:popover-open').first();
    await expect(openMenu).toBeVisible();
    const firstItem = openMenu.locator('button, [role="menuitem"]').first();
    await firstItem.focus();
    await expect(firstItem).toBeFocused();
    await page.evaluate(() => {
      const menu = document.querySelector<HTMLElement>('.af-menu:popover-open');
      (window as unknown as Record<string, unknown>).__afI = {
        menu,
        active: document.activeElement,
        row: menu?.closest('tr') ?? null,
      };
    });

    aged = true;
    const before = counters.polls;
    await page.clock.runFor(11_000);
    await expect.poll(() => counters.polls).toBeGreaterThanOrEqual(before + 1);
    // The segment count is computed from live data, so it proves the aged payload was applied.
    await expect(connected).toContainText('2');

    const after = await page.evaluate(() => {
      const saved = (window as unknown as Record<string, {
        menu: HTMLElement | null; active: Element | null; row: Element | null;
      }>).__afI;
      return {
        rowConnected: Boolean(saved.row?.isConnected),
        rowStillAlex: Boolean(saved.row?.textContent?.includes('alex-workstation')),
        menuOpen: Boolean(saved.menu?.isConnected && saved.menu.matches(':popover-open')),
        sameFocusNode: document.activeElement === saved.active,
        activeTag: document.activeElement?.tagName ?? null,
      };
    });
    expect(after.rowConnected, '6.1i: engaged row was removed by the live status filter').toBe(true);
    expect(after.rowStillAlex, '6.1i: engaged row must stay bound to alex-workstation').toBe(true);
    expect(after.menuOpen, '6.1i: row menu closed when the peer stopped matching the filter').toBe(true);
    expect(after.sameFocusNode, `6.1i: focus dropped to <${after.activeTag}>`).toBe(true);
    await expect(grid.getByText('alex-workstation')).toBeVisible();

    // Release: close the menu and leave the table; the filter applies again.
    await page.keyboard.press('Escape');
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
    await page.getByRole('tab', { name: 'WireGuard', exact: true }).focus();
    await expect(grid.getByText('alex-workstation')).toHaveCount(0);
    await expect(grid.getByText('maya-mobile')).toBeVisible();
  });

  // A real window blur cannot be produced in headless Chromium, so this dispatches the event a blur
  // produces: a bubbling focusout with relatedTarget null while document.activeElement stays put.
  test('6.1j: a focusout with null relatedTarget (window blur) keeps the held order and focus', async ({ page }) => {
    let aged = false;
    const counters = await installMutatingStatus(page, (payload, nowMs) => {
      if (aged) ageAlex(payload, nowMs);
    });
    const grid = await openWireGuard(page, counters);

    const alexRow = grid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first();
    const trigger = alexRow.locator('button[popovertarget], .af-menu-trigger').first();
    await trigger.focus();
    await expect(trigger).toBeFocused();
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);

    await trigger.evaluate((el) => {
      (window as unknown as Record<string, unknown>).__afJ = el;
      el.dispatchEvent(new FocusEvent('focusout', { bubbles: true, composed: true, relatedTarget: null }));
    });

    aged = true;
    const before = counters.polls;
    await page.clock.runFor(11_000);
    await expect.poll(() => counters.polls).toBeGreaterThanOrEqual(before + 1);
    await expect(grid.locator('tbody tr').filter({ hasText: 'alex-workstation' }).first()).toContainText('Idle');

    const order = await rowOrder(grid);
    const alexIdx = order.findIndex((t) => t.includes('alex-workstation'));
    const mayaIdx = order.findIndex((t) => t.includes('maya-mobile'));
    expect(alexIdx, '6.1j: held row order was released by a blur-style focusout').toBeLessThan(mayaIdx);
    const sameFocus = await page.evaluate(
      () => document.activeElement === (window as unknown as Record<string, Element>).__afJ,
    );
    expect(sameFocus, '6.1j: focus must stay on the same row menu trigger').toBe(true);
  });

  test('6.1k: External access save does not steal focus from another row after a delayed PUT returns', async ({ page }) => {
    const gate = deferred();
    let putStarted = 0;
    let ingressState = structuredClone(RICH_INGRESS.configs);
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.route(/\/api\/v1\/admin\/ingress\/configs(?:\?.*)?$/, (route) =>
      json(route, { configs: ingressState }),
    );
    await page.route(/\/api\/v1\/admin\/ingress\/apps\/jellyfin(?:\?.*)?$/, async (route) => {
      expect(route.request().method()).toBe('PUT');
      putStarted += 1;
      const body = (route.request().postDataJSON() ?? {}) as Record<string, unknown>;
      await gate.promise;
      ingressState = ingressState.map((cfg) =>
        cfg.appName === 'jellyfin' ? { ...cfg, tlsEnabled: Boolean(body.tlsEnabled) } : cfg,
      );
      return json(route, { config: ingressState.find((cfg) => cfg.appName === 'jellyfin') });
    });

    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'External access', exact: true }).click();
    const table = page.getByRole('table', { name: 'Application external access', exact: true });
    await expect(table).toBeVisible();
    const jellyfinRow = table.getByRole('row').filter({ hasText: 'jellyfin' }).first();
    const grafanaRow = table.getByRole('row').filter({ hasText: 'grafana' }).first();

    await jellyfinRow.getByRole('switch', { name: 'Enable automatic TLS', exact: true }).click();
    await jellyfinRow.getByRole('button', { name: 'Save external access', exact: true }).click();
    await expect.poll(() => putStarted).toBe(1);

    const domain = grafanaRow.getByLabel('Public domain');
    await domain.click();
    await domain.press('End');
    await page.keyboard.type('.typed');
    await expect(domain).toBeFocused();

    gate.resolve();
    await expect(page.getByText('External access saved')).toBeVisible();
    await expect(jellyfinRow.getByRole('status')).toHaveText('Up to date');
    await expect(domain, '6.1k: the finished save moved focus away from the field being typed in').toBeFocused();
    await page.keyboard.type('x');
    await expect(domain).toHaveValue('grafana.atlas.example.com.typedx');
  });

  test('6.1l: Tailnet devices keep the active row on nova by key when a poll reorders the RX sort', async ({ page }) => {
    let vegaOvertakes = false;
    const counters = await installMutatingStatus(page, (payload) => {
      const peers = (payload.tailscale as { peers: Array<Record<string, unknown>> }).peers;
      if (vegaOvertakes) {
        for (const peer of peers) {
          if (peer.hostname === 'vega') peer.rx_bytes = 90_000_000_000;
        }
      }
    });
    await page.goto('/?tab=network');
    await expect.poll(() => counters.polls, { timeout: 15_000 }).toBeGreaterThanOrEqual(1);
    await page.getByRole('tab', { name: 'Tailscale', exact: true }).click();
    const grid = page.getByRole('grid', { name: 'Tailscale mesh peers', exact: true });
    await expect(grid.getByText('100.64.0.21')).toBeVisible({ timeout: 15_000 });

    const rxHeader = grid.getByRole('columnheader', { name: /^RX/ });
    await rxHeader.getByRole('button').click();
    await expect(rxHeader).toHaveAttribute('aria-sort', 'ascending');
    await rxHeader.getByRole('button').click();
    await expect(rxHeader).toHaveAttribute('aria-sort', 'descending');

    const activeText = () => grid.evaluate((el) => {
      const id = el.getAttribute('aria-activedescendant');
      return id ? (document.getElementById(id)?.textContent ?? '') : '';
    });

    // Descending RX: nova is first. Move down and back up so the active row is set from the keyboard.
    await grid.focus();
    await expect(grid).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect.poll(activeText).toContain('vega');
    await page.keyboard.press('ArrowUp');
    await expect.poll(activeText).toContain('nova');
    await grid.evaluate((el) => {
      const id = el.getAttribute('aria-activedescendant') ?? '';
      (window as unknown as Record<string, unknown>).__afL = document.getElementById(id);
    });

    vegaOvertakes = true;
    const before = counters.polls;
    await page.clock.runFor(11_000);
    await expect.poll(() => counters.polls).toBeGreaterThanOrEqual(before + 1);
    await expect.poll(async () => {
      const order = await rowOrder(grid);
      return order.findIndex((t) => t.includes('vega')) < order.findIndex((t) => t.includes('nova'));
    }).toBe(true);

    expect(await activeText(), '6.1l: aria-activedescendant moved to another device').toContain('nova');
    const selected = grid.locator('tbody tr[aria-selected="true"]');
    await expect(selected).toHaveCount(1);
    await expect(selected, '6.1l: aria-selected moved to another device').toContainText('nova');
    const node = await page.evaluate(() => {
      const row = (window as unknown as Record<string, HTMLElement | null>).__afL;
      return { connected: Boolean(row?.isConnected), text: row?.textContent ?? '' };
    });
    expect(node.connected, '6.1l: nova row node must stay mounted').toBe(true);
    expect(node.text, "6.1l: nova's row node was patched with another device").toContain('100.64.0.21');
  });

  // Coverage of the real keyboard path (not proof of a fixed defect): no .focus() on the tabindex="-1" name button.
  test('6.1m: Outline keyboard path opens maya-phone after a poll inserts a key above it', async ({ page }) => {
    await page.clock.install({ time: baseTimeMs });
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(baseTimeMs), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    const outlineTab = page.getByRole('tab', { name: 'Outline', exact: true });
    await outlineTab.click();
    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await expect(grid.getByText('maya-phone')).toBeVisible({ timeout: 15_000 });

    await outlineTab.focus();
    for (let i = 0; i < 40; i += 1) {
      await page.keyboard.press('Tab');
      if (await grid.evaluate((el) => document.activeElement === el)) break;
    }
    await expect(grid).toBeFocused();

    const activeText = () => grid.evaluate((el) => {
      const id = el.getAttribute('aria-activedescendant');
      return id ? (document.getElementById(id)?.textContent ?? '') : '';
    });
    for (let i = 0; i < 10 && !(await activeText()).includes('maya-phone'); i += 1) {
      await page.keyboard.press('ArrowDown');
    }
    expect(await activeText()).toContain('maya-phone');

    recorder.keys.push({
      id: '9',
      name: 'bob-phone',
      port: 28442,
      method: 'chacha20-ietf-poly1305',
      data_limit_bytes: 10_000_000_000,
      transfer_30d_bytes: 1_250_000_000,
    });
    const before = recorder.keysGetCalls;
    await page.clock.runFor(16_000);
    await expect.poll(() => recorder.keysGetCalls).toBeGreaterThan(before);
    await expect(grid.getByText('bob-phone')).toBeVisible();

    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'Edit Outline access key', exact: true });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByLabel('Key name', { exact: true })).toHaveValue('maya-phone');
  });
});

test.describe('Network UI v2 dialogs', () => {
  test('a clean Edit Outline access key dialog has a disabled Save changes and no "Up to date"', async ({ page }) => {
    const recorder = await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    const grid = page.getByRole('grid', { name: 'Outline access keys', exact: true });
    await grid.locator('tbody tr:not([aria-hidden="true"])').filter({ hasText: 'alex-laptop' }).click();

    const dialog = page.getByRole('dialog', { name: 'Edit Outline access key' });
    await expect(dialog).toBeVisible();
    const name = dialog.getByLabel('Key name', { exact: true });
    const save = dialog.getByRole('button', { name: 'Save changes', exact: true });
    const status = dialog.getByTestId('outline-edit-status');
    await expect(name).toHaveValue('alex-laptop');

    await expect(save).toBeDisabled();
    await expect(
      dialog.getByText('Up to date', { exact: true }),
      'a clean dialog form must not say "Up to date"',
    ).toHaveCount(0);
    // The live region stays mounted, empty and off-screen, so the first edit is announced.
    await expect(status).toHaveAttribute('role', 'status');
    await expect(status).toHaveText('');
    await expect(status).toHaveClass(/(^|\s)sr-only(\s|$)/);
    const liveRegion = await status.elementHandle();

    await name.pressSequentially('-2');
    await expect(status).toHaveText('Unsaved changes');
    await expect(status).not.toHaveClass(/(^|\s)sr-only(\s|$)/);
    await expect(save).toBeEnabled();
    expect(await liveRegion!.evaluate((node) => node.isConnected), 'the live region was remounted').toBe(true);

    await name.fill('alex-laptop');
    await expect(status).toHaveText('');
    await expect(status).toHaveClass(/(^|\s)sr-only(\s|$)/);
    await expect(save).toBeDisabled();
    expect(recorder.updatedRequests).toHaveLength(0);
  });

  test('keeps the Network action menu trigger filled with surface-2 while its menu is open', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    const alexRow = page.getByRole('grid', { name: 'WireGuard peers', exact: true })
      .locator('tbody tr')
      .filter({ hasText: 'alex-workstation' })
      .first();
    const trigger = alexRow.locator('.af-menu-trigger').first();
    await expect(trigger).toBeVisible();
    await page.mouse.move(0, 0);
    await expect(trigger).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');

    await trigger.click();
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(1);
    await page.mouse.move(0, 0);
    const surface2 = await trigger.evaluate((node) => {
      const probe = document.createElement('span');
      probe.style.backgroundColor = 'var(--af-v2-surface-2)';
      node.parentElement!.appendChild(probe);
      const val = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return val;
    });
    expect(surface2).not.toBe('rgba(0, 0, 0, 0)');
    await expect(trigger).toHaveCSS('background-color', surface2);

    await page.keyboard.press('Escape');
    await expect(page.locator('.af-menu:popover-open')).toHaveCount(0);
    await expect(trigger).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  });

  test('wraps Network sub-tabs at 390px without clipping Diagnostics or causing overflow', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    const tablist = page.getByRole('tablist', { name: 'Network sections', exact: true });
    await expect(tablist).toBeVisible();

    const layout = await tablist.evaluate((node) => {
      const tabs = Array.from(node.querySelectorAll<HTMLElement>('[role="tab"]'));
      const rects = tabs.map((t) => {
        const r = t.getBoundingClientRect();
        return { label: t.textContent?.trim() ?? '', left: r.left, right: r.right, top: r.top };
      });
      return {
        rects,
        rowCount: new Set(rects.map((r) => Math.round(r.top))).size,
        docOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        tabOverflow: node.scrollWidth - node.clientWidth,
      };
    });
    expect(layout.rowCount).toBeGreaterThanOrEqual(2);
    expect(layout.docOverflow).toBeLessThanOrEqual(1);
    expect(layout.tabOverflow).toBeLessThanOrEqual(1);
    for (const tab of layout.rects) {
      expect(tab.left, `${tab.label} starts off-screen`).toBeGreaterThanOrEqual(0);
      expect(tab.right, `${tab.label} clipped past 390px`).toBeLessThanOrEqual(390);
    }

    const diagnosticsTab = tablist.getByRole('tab', { name: 'Diagnostics', exact: true });
    await diagnosticsTab.click();
    await expect(page.getByRole('tabpanel', { name: 'Diagnostics', exact: true })).toBeVisible();
  });

  test('renders Create Outline "Key name (optional)" with a 12px muted label and ghost Cancel button', async ({ page }) => {
    await installRichNetworkFixtures(page, buildRichNetworkStatus(), RICH_INGRESS, 'running');
    await page.goto('/?tab=network');
    await page.getByRole('tab', { name: 'Outline', exact: true }).click();
    await page.getByRole('button', { name: 'Create access key', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Create Outline access key' });
    await expect(dialog).toBeVisible();

    const label = dialog.locator('label', { hasText: 'Key name (optional)' });
    await expect(label).toBeVisible();
    await expect(label).toHaveCSS('font-size', '12px');
    const colors = await label.evaluate((node) => {
      const probe = document.createElement('span');
      probe.style.color = 'var(--af-fg-muted)';
      node.parentElement!.appendChild(probe);
      const muted = getComputedStyle(probe).color;
      probe.remove();
      return { actual: getComputedStyle(node).color, muted };
    });
    expect(colors.actual).toBe(colors.muted);
    await expect(dialog.getByRole('button', { name: 'Cancel', exact: true })).toHaveAttribute('data-variant', 'ghost');
  });
});
