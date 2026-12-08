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

});

