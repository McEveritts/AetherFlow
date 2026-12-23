import { expect, test, type Page } from '@playwright/test';
import { clickAction } from './support/menus';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const peerApi = '/api/v1/admin/peers';
const wgPublicKey = Buffer.alloc(32, 7).toString('base64');

function peerList() {
  return {
    identity: null,
    peer_protocol: 1,
    capabilities: ['links'],
    rtt_warn_ms: 120,
    peers: [],
    pairing_windows: [],
    pairing_attempts: [],
    detected_endpoints: [{ address: '192.0.2.20', interface: 'eth0', family: 'ipv4', recommended: true }],
  };
}

async function mountCluster(page: Page, list: () => unknown = peerList) {
  await installAetherFlowMocks(page);
  await page.route(`**${peerApi}`, async route => {
    expect(route.request().method()).toBe('GET');
    await route.fulfill({ json: list() });
  });
}

test('updates an existing endpoint and confirms revocation before deleting its link', async ({ page }) => {
  const peer = {
    id: 'media-peer',
    name: 'Media server',
    wg_pubkey: wgPublicKey,
    tunnel_ip: '10.231.0.21',
    endpoint: '192.0.2.21',
    wg_port: 51821,
    state: 'active',
    peer_version: '4.0.0',
    peer_protocol: 1,
    capabilities: ['links'],
    compatibility: 'compatible',
    missing_capabilities: [],
    rtt_ms: 8,
    high_latency: false,
    last_ok_at: null,
    last_error: null,
    consecutive_failures: 0,
    pending_attempt_id: null,
    pending_expires_at: null,
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
    grants: { inbound: null, outbound: null },
    exports: [],
    mounts: [],
    transcode_worker: null,
  };
  let revoked = false;
  let revocations = 0;
  await mountCluster(page, () => ({ ...peerList(), peers: revoked ? [] : [peer] }));
  await page.route(`**${peerApi}/${peer.id}/endpoint`, async route => {
    expect(route.request().method()).toBe('PUT');
    expect(route.request().postDataJSON()).toMatchObject({ endpoint: '192.0.2.22' });
    peer.endpoint = '192.0.2.22';
    await route.fulfill({ json: { peer, updated: true } });
  });
  await page.route(`**${peerApi}/${peer.id}`, async route => {
    expect(route.request().method()).toBe('DELETE');
    revocations += 1;
    revoked = true;
    await route.fulfill({ json: {
      revoked: true, notice_delivered: true, link_id: peer.id, name: peer.name,
    } });
  });

  await page.goto('/?tab=cluster');
  await expect(page.getByText(peer.name, { exact: true })).toBeVisible();
  await clickAction(page.getByRole('button', { name: `Edit endpoint for ${peer.name}`, includeHidden: true }));
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('textbox', { name: 'Endpoint IP address or hostname' }).fill('192.0.2.22');
  await dialog.getByRole('button', { name: /^(save|save endpoint|update endpoint)$/i }).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  expect(peer.endpoint).toBe('192.0.2.22');

  await clickAction(page.getByRole('button', { name: `Revoke link for ${peer.name}`, includeHidden: true }));
  await expect(dialog).toBeVisible();
  expect(revocations).toBe(0);
  await dialog.getByRole('button', { name: /^(revoke|revoke link)$/i }).click();
  await expect(page.getByText(peer.name, { exact: true })).toHaveCount(0);
  expect(revocations).toBe(1);
});

function makePeer(id: string, name: string, endpoint: string, overrides: Record<string, unknown> = {}) {
  return {
    id,
    name,
    wg_pubkey: wgPublicKey,
    tunnel_ip: '10.231.0.21',
    endpoint,
    wg_port: 51821,
    state: 'active',
    peer_version: '4.0.0',
    peer_protocol: 1,
    capabilities: ['links'],
    compatibility: 'compatible',
    missing_capabilities: [] as string[],
    rtt_ms: 8 as number | null,
    high_latency: false,
    last_ok_at: null as string | null,
    last_error: null as string | null,
    consecutive_failures: 0,
    pending_attempt_id: null as string | null,
    pending_expires_at: null as number | null,
    created_at: new Date().toISOString(),
    updated_at: new Date().toISOString(),
    grants: { inbound: null, outbound: null },
    exports: [] as unknown[],
    mounts: [] as unknown[],
    transcode_worker: null as unknown,
    ...overrides,
  };
}

function makeAccessMap(level: 'none' | 'read' | 'write' = 'none', overrides: Record<string, 'none' | 'read' | 'write'> = {}) {
  return {
    services: level,
    marketplace: level,
    settings: level,
    files: level,
    users: level,
    network: level,
    updates: level,
    transcoding: level,
    ...overrides,
  };
}

function makeGrantSummary(
  id: string,
  access: Record<string, 'none' | 'read' | 'write'>,
  createdBy = 'alice',
) {
  return {
    id,
    run_as_user_id: 42,
    access,
    created_by: createdBy,
    created_at: '2026-11-23T12:00:00Z',
  };
}

test('grant editor enforces link gating, directional wording, presets, contracts, keyboard flow, and no credential inputs', async ({ page }) => {
  const outboundGrant = makeGrantSummary('grant-out-1', makeAccessMap('read'), 'remote-admin');
  let inboundGrant: ReturnType<typeof makeGrantSummary> | null = null;
  let savedPayload: unknown = null;
  let revokeCalls = 0;
  let offerCalls = 0;
  let offerBody: string | null = 'unset';
  const offlineGrant = makeGrantSummary('grant-down-in', makeAccessMap('none', { services: 'read' }));

  const peers = [
    makePeer('peer-active', 'Media server', '192.0.2.21', {
      state: 'active',
      compatibility: 'compatible',
      grants: { inbound: null, outbound: outboundGrant },
    }),
    makePeer('peer-pending', 'Pending node', '192.0.2.22', {
      state: 'pending',
      pending_attempt_id: 'att-pending',
      pending_expires_at: Math.floor(Date.now() / 1000) + 600,
    }),
    makePeer('peer-revoked', 'Revoked node', '192.0.2.23', {
      state: 'revoked',
      last_error: 'Link revoked by Revoked node',
    }),
    makePeer('peer-incompat', 'Legacy node', '192.0.2.24', {
      state: 'active',
      compatibility: 'incompatible',
    }),
    makePeer('peer-link-only', 'Link-only node', '192.0.2.27', {
      state: 'active',
      compatibility: 'limited',
      missing_capabilities: ['grants'],
    }),
    makePeer('peer-down-empty', 'Offline empty', '192.0.2.25', {
      state: 'down',
      grants: { inbound: null, outbound: null },
    }),
    makePeer('peer-down-granted', 'Offline granted', '192.0.2.26', {
      state: 'down',
      compatibility: 'limited',
      missing_capabilities: ['grants'],
      grants: { inbound: offlineGrant, outbound: null },
    }),
  ];

  await mountCluster(page, () => ({
    ...peerList(),
    peers: peers.map(p => (p.id === 'peer-active'
      ? { ...p, grants: { inbound: inboundGrant, outbound: outboundGrant } }
      : { ...p })),
  }));

  await page.route(`**${peerApi}/peer-active/grant`, async route => {
    const method = route.request().method();
    if (method === 'GET') {
      await route.fulfill({ json: { inbound: inboundGrant, outbound: outboundGrant } });
      return;
    }
    if (method === 'PUT') {
      savedPayload = route.request().postDataJSON();
      const body = savedPayload as { access: Record<string, 'none' | 'read' | 'write'> };
      inboundGrant = makeGrantSummary('grant-in-1', body.access, 'admin');
      await route.fulfill({ json: { inbound: inboundGrant, outbound: outboundGrant } });
      return;
    }
    if (method === 'DELETE') {
      revokeCalls += 1;
      inboundGrant = null;
      await route.fulfill({ json: { inbound: null, outbound: outboundGrant } });
      return;
    }
    throw new Error(`Unexpected method on /grant: ${method}`);
  });

  await page.route(`**${peerApi}/peer-down-granted/grant`, route => {
    expect(route.request().method()).toBe('GET');
    return route.fulfill({ json: { inbound: offlineGrant, outbound: null } });
  });

  await page.route(`**${peerApi}/peer-active/grant-offer`, async route => {
    expect(route.request().method()).toBe('POST');
    offerCalls += 1;
    offerBody = route.request().postData();
    await route.fulfill({ json: { sent: true } });
  });

  await page.goto('/?tab=cluster');

  // Limit controls to usable, completed links (and down links that already carry a grant).
  const grantsTrigger = page.getByRole('button', { name: 'Manage access grants for Media server', includeHidden: true });
  await expect(grantsTrigger).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Manage access grants for Offline granted', includeHidden: true })).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Manage access grants for Pending node', includeHidden: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Manage access grants for Revoked node', includeHidden: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Manage access grants for Legacy node', includeHidden: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Manage access grants for Link-only node', includeHidden: true })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Manage access grants for Offline empty', includeHidden: true })).toHaveCount(0);

  // Open via keyboard and confirm initial focus lands on the primary editor preset once loaded.
  const grantsMenu = page.getByRole('button', { name: 'More actions for Media server', exact: true });
  await grantsMenu.focus();
  await page.keyboard.press('Enter');
  await expect(grantsTrigger).toBeVisible();
  await grantsTrigger.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Access grants for Media server' });
  await expect(dialog).toBeVisible();
  const readOnlyPreset = dialog.locator('#cluster-grant-preset-ro');
  const readWritePreset = dialog.locator('#cluster-grant-preset-rw');
  await expect(readOnlyPreset).toBeFocused();

  // Absence of credential/secret inputs.
  await expect(dialog.locator('input[type="password"]')).toHaveCount(0);
  await expect(dialog.locator('input, textarea')).toHaveCount(0);
  await expect(dialog.locator('select')).toHaveCount(8);

  // Explicit directional wording for inbound (editable) vs outbound (read-only).
  await expect(dialog.getByRole('heading', { name: 'Access this server grants to Media server' })).toBeVisible();
  await expect(dialog.getByText('Editable here', { exact: true })).toBeVisible();
  await expect(dialog.getByRole('heading', { name: 'Access Media server granted to this server' })).toBeVisible();
  await expect(dialog.getByText('Read-only here', { exact: true })).toBeVisible();
  await expect(dialog.getByText(/Only an admin on Media server can create, edit, or revoke this direction/i)).toBeVisible();
  const outboundSection = dialog.locator('section[aria-labelledby="cluster-grant-outbound-heading"]');
  await expect(outboundSection.locator('select')).toHaveCount(0);
  await expect(outboundSection.getByText('Read-only (everything)')).toBeVisible();
  // Permission levels in the read-only summary are plain text, never a status or selection chip.
  await expect(outboundSection.locator('dd.af-cluster-grant-ro-value').first()).toBeVisible();
  await expect(outboundSection.locator('dd .af-v2-chip, dd [data-tone]')).toHaveCount(0);

  // The presets are one-shot actions, two secondary buttons 8px apart rather than a segmented control.
  for (const preset of [readOnlyPreset, readWritePreset]) {
    await expect(preset).toHaveClass(/(^|\s)af-v2-btn(\s|$)/);
    await expect(preset).not.toHaveAttribute('aria-pressed');
    expect(await preset.evaluate((node) => node.closest('.af-v2-seg') === null), 'preset sits in a segmented control').toBe(true);
  }
  await expect(dialog.getByRole('group', { name: 'Presets', exact: true }).getByRole('button')).toHaveCount(2);
  const roBox = (await readOnlyPreset.boundingBox())!;
  const rwBox = (await readWritePreset.boundingBox())!;
  // Same row: 8px beside each other. Wrapped: 8px under each other.
  const presetGap = Math.abs(roBox.y - rwBox.y) <= 1
    ? rwBox.x - (roBox.x + roBox.width)
    : rwBox.y - (roBox.y + roBox.height);
  expect(Math.abs(presetGap - 8), `preset buttons are ${presetGap}px apart`).toBeLessThanOrEqual(0.5);

  // Presets fill all eight fields without auto-submitting (verify keyboard Tab + Enter flow too).
  const areas = ['services', 'marketplace', 'settings', 'files', 'users', 'network', 'updates', 'transcoding'];
  await page.keyboard.press('Enter');
  await expect(readOnlyPreset).not.toHaveAttribute('aria-pressed');
  for (const area of areas) {
    await expect(dialog.locator(`#cluster-grant-area-${area}`)).toHaveValue('read');
  }
  await page.keyboard.press('Tab');
  await expect(readWritePreset).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(readWritePreset).not.toHaveAttribute('aria-pressed');
  for (const area of areas) {
    await expect(dialog.locator(`#cluster-grant-area-${area}`)).toHaveValue('write');
  }
  await page.keyboard.press('Tab');
  await expect(dialog.locator('#cluster-grant-area-services')).toBeFocused();

  // Custom area tweaks on top of a preset save via PUT /grant.
  await dialog.locator('#cluster-grant-area-services').selectOption('read');
  await dialog.locator('#cluster-grant-area-users').selectOption('none');
  await expect(readWritePreset).not.toHaveAttribute('aria-pressed');
  expect(savedPayload, 'a preset or a tweak must not submit by itself').toBeNull();
  await dialog.locator('#cluster-grant-save').click();

  await expect(dialog.getByText('Saved access grant for Media server on this server.')).toBeVisible();
  expect(savedPayload).toEqual({
    access: makeAccessMap('write', { services: 'read', users: 'none' }),
  });
  // Clean dialog: Save grant stays rendered but disabled, with no status text, and focus moves to the primary preset.
  await expect(dialog.locator('#cluster-grant-save')).toBeDisabled();
  await expect(dialog.locator('#cluster-grant-clean-status')).toHaveCount(0);
  await expect(dialog.getByText('Up to date', { exact: true })).toHaveCount(0);
  await expect(dialog.locator('#cluster-grant-discard')).toHaveCount(0);
  await expect(readOnlyPreset).toBeFocused();
  await expect(dialog.getByText(/Revoking removes Media server's access to this server\. Both servers can still check the WireGuard link/i)).toBeVisible();

  // Two-way informational offer sends POST /grant-offer with no body and states no auto-grant.
  await dialog.locator('#cluster-grant-offer').click();
  await expect(dialog.getByText(/No access was granted automatically; an admin on Media server must decide/i)).toBeVisible();
  expect(offerCalls).toBe(1);
  expect(offerBody).toBeNull();
  await expect(dialog.locator('#cluster-grant-offer')).toBeFocused();

  // Revoke confirmation keeps keyboard focus, lets admin cancel, and revokes only inbound.
  await dialog.locator('#cluster-grant-revoke-open').click();
  await expect(dialog.locator('#cluster-grant-revoke-keep')).toBeFocused();
  await dialog.locator('#cluster-grant-revoke-keep').click();
  await expect(dialog.locator('#cluster-grant-revoke-open')).toBeFocused();
  expect(revokeCalls).toBe(0);

  await dialog.locator('#cluster-grant-revoke-open').click();
  await dialog.locator('#cluster-grant-revoke-confirm').click();
  await expect(dialog.getByText("Revoked Media server's access to this server. The WireGuard link stays configured.")).toBeVisible();
  expect(revokeCalls).toBe(1);
  await expect(readOnlyPreset).toBeFocused();
  await expect(dialog.locator('#cluster-grant-revoke-open')).toHaveCount(0);
  // Outbound grant remains unchanged after inbound revocation.
  await expect(outboundSection.getByText('Read-only (everything)')).toBeVisible();
  for (const area of areas) {
    await expect(dialog.locator(`#cluster-grant-area-${area}`)).toHaveValue('none');
  }

  // Escape dismisses modal and restores keyboard focus to the peer row's menu control.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(grantsMenu).toBeFocused();

  // A link-only peer cannot accept new credentials. Its existing local grant can still be revoked.
  await clickAction(page.getByRole('button', { name: 'Manage access grants for Offline granted', includeHidden: true }));
  const offlineDialog = page.getByRole('dialog', { name: 'Access grants for Offline granted' });
  await expect(offlineDialog.getByText(/Update Offline granted to use missing capabilities/)).toBeVisible();
  await expect(offlineDialog.locator('#cluster-grant-save')).toBeDisabled();
  await expect(offlineDialog.locator('#cluster-grant-preset-ro')).toBeDisabled();
  await expect(offlineDialog.locator('#cluster-grant-offer')).toBeDisabled();
  await expect(offlineDialog.locator('#cluster-grant-revoke-open')).toBeFocused();
});

function makePeerExport(
  id: string,
  linkId: string,
  path: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    id,
    link_id: linkId,
    path,
    writable: false,
    squash_uid: null as number | null,
    squash_gid: null as number | null,
    created_at: '2026-11-24T00:10:00Z',
    ...overrides,
  };
}

function makePeerMount(
  id: string,
  linkId: string,
  remotePath: string,
  mountPath: string,
  overrides: Record<string, unknown> = {},
) {
  return {
    id,
    link_id: linkId,
    remote_path: remotePath,
    mount_path: mountPath,
    unit_name: `mnt-af\\x2dpeers-${linkId}-${id}.mount`,
    writable: false,
    purpose: 'media',
    state: 'mounted',
    last_error: null as string | null,
    ...overrides,
  };
}

test('storage requests and local folder browsing stay same-origin local while managing a remote peer server', async ({ page }) => {
  const outboundGrant = makeGrantSummary('grant-out-b', makeAccessMap('write'), 'remote-admin');
  const peers = [
    makePeer('peer-a', 'Media server', '192.0.2.21', {
      state: 'active',
      capabilities: ['links', 'grants', 'storage'],
    }),
    makePeer('peer-b', 'Remote target', '192.0.2.31', {
      state: 'active',
      capabilities: ['links', 'grants', 'storage'],
      grants: { inbound: null, outbound: outboundGrant },
    }),
  ];
  const localHits: string[] = [];
  const leakedRemoteHits: string[] = [];

  await mountCluster(page, () => ({
    ...peerList(),
    capabilities: ['links', 'grants', 'storage'],
    peers: peers.map(p => ({ ...p })),
  }));

  await page.route('**/api/v1/peers/peer-b/**', async route => {
    const pathname = new URL(route.request().url()).pathname;
    if (pathname.includes('/admin/peers') || pathname.includes('/auth/fs')) {
      leakedRemoteHits.push(pathname);
    }
    await route.fulfill({ json: {} });
  });

  await page.route('**/api/v1/auth/fs?*', async route => {
    const url = new URL(route.request().url());
    localHits.push(`GET ${url.pathname}${url.search}`);
    await route.fulfill({ json: { current_path: '/srv', parent_path: '', directories: ['media'] } });
  });

  await page.route(`**${peerApi}/peer-a/exports`, async route => {
    const url = new URL(route.request().url());
    localHits.push(`${route.request().method()} ${url.pathname}`);
    if (route.request().method() === 'GET') {
      await route.fulfill({ json: { exports: [] } });
      return;
    }
    const body = route.request().postDataJSON() as { path: string; writable: boolean };
    await route.fulfill({
      status: 201,
      json: { export: makePeerExport('exp-local', 'peer-a', body.path, { writable: body.writable }) },
    });
  });

  await page.route(`**${peerApi}/peer-a/mounts`, async route => {
    const url = new URL(route.request().url());
    localHits.push(`${route.request().method()} ${url.pathname}`);
    if (route.request().method() === 'GET') {
      await route.fulfill({
        json: {
          mounts: [],
          available_exports: [makePeerExport('rem-1', 'peer-a', '/srv/media/films')],
        },
      });
      return;
    }
    await route.fulfill({
      status: 201,
      json: {
        mount: makePeerMount('mnt-local', 'peer-a', '/srv/media/films', '/mnt/af-peers/media-server/films'),
      },
    });
  });

  await page.goto('/?tab=cluster');
  await page.getByTestId('peer-manage-peer-b').click();
  await expect(page.getByTestId('cluster-local-scope-note')).toBeVisible();
  await expect(page.getByTestId('peer-manage-peer-b')).toHaveAttribute('data-active', 'true');

  await clickAction(page.getByRole('button', { name: 'Manage media storage for Media server', includeHidden: true }));
  const dialog = page.getByRole('dialog', { name: 'Media storage for Media server' });
  await expect(dialog).toBeVisible();

  await dialog.locator('#cluster-storage-browse-toggle').click();
  await expect(dialog.getByTestId('cluster-storage-folder-browser')).toContainText('/srv');
  await dialog.locator('#cluster-storage-browser-use').click();
  await dialog.locator('#cluster-storage-export-submit').click();
  await expect(dialog.getByText('Exported /srv to Media server.')).toBeVisible();

  await dialog.locator('#cluster-storage-mount-submit').click();
  await expect(dialog.getByText('Mounted /srv/media/films from Media server.')).toBeVisible();

  // Active selected remote server remained intact and zero storage/fs calls leaked onto the peer proxy.
  expect(leakedRemoteHits).toEqual([]);
  expect(localHits).toContain('GET /api/v1/auth/fs?path=%2Fsrv');
  expect(localHits).toContain('GET /api/v1/admin/peers/peer-a/exports');
  expect(localHits).toContain('POST /api/v1/admin/peers/peer-a/exports');
  expect(localHits).toContain('GET /api/v1/admin/peers/peer-a/mounts');
  expect(localHits).toContain('POST /api/v1/admin/peers/peer-a/mounts');
  await expect(page.getByTestId('cluster-local-scope-note')).toBeVisible();
  await expect(page.getByTestId('peer-manage-peer-b')).toHaveAttribute('data-active', 'true');
});
