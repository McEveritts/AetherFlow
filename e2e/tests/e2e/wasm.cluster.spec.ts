import { expect, test, type Page } from '@playwright/test';
import { clickAction, revealAction } from './support/menus';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const peerApi = '/api/v1/admin/peers';
const wgPublicKey = Buffer.alloc(32, 7).toString('base64');
const pairingString = `afpair1:${Buffer.from(JSON.stringify({
  https_url: 'https://peer.example.test',
  endpoint: '192.0.2.21',
  wg_pubkey: wgPublicKey,
  wg_port: 51821,
  tunnel_ip: '10.231.0.21',
  code: '7'.repeat(64),
})).toString('base64url')}`;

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

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  const promise = new Promise<T>(r => {
    resolve = r;
  });
  return { promise, resolve };
}

function makePairingString(codeChar: string, endpoint = '192.0.2.21') {
  return `afpair1:${Buffer.from(JSON.stringify({
    https_url: 'https://peer.example.test',
    endpoint,
    wg_pubkey: wgPublicKey,
    wg_port: 51821,
    tunnel_ip: '10.231.0.21',
    code: codeChar.repeat(64),
  })).toString('base64url')}`;
}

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

test('pairing window keeps focus across view swaps and fences stale open/close completions', async ({ page }) => {
  test.setTimeout(60_000);
  const expiresAt = Math.floor(Date.now() / 1000) + 600;
  const activeWindows: Array<{ id: string; expires_at: number }> = [];
  let listReads = 0;

  await mountCluster(page, () => {
    listReads += 1;
    return {
      ...peerList(),
      pairing_windows: [...activeWindows],
    };
  });

  const secret0 = makePairingString('1');
  const secret1 = makePairingString('2');
  const secret2 = makePairingString('3');
  const secret3 = makePairingString('4');
  const secret4 = makePairingString('5');
  const open1Gate = deferred();
  const open2Gate = deferred();
  const open3Gate = deferred();
  const close2Gate = deferred();
  const close3Gate = deferred();
  let openCalls = 0;

  await page.route(`**${peerApi}/pairing-window`, async route => {
    expect(route.request().method()).toBe('POST');
    openCalls += 1;
    const call = openCalls;
    if (call === 2) {
      await open1Gate.promise;
    } else if (call === 3) {
      await open2Gate.promise;
    } else if (call === 4) {
      await open3Gate.promise;
    }
    const id = `win-${call - 1}`;
    const secrets = [secret0, secret1, secret2, secret3, secret4];
    activeWindows.push({ id, expires_at: expiresAt });
    await route.fulfill({
      status: 201,
      json: {
        window_id: id,
        expires_at: expiresAt,
        ttl_seconds: 600,
        pairing_string: secrets[call - 1],
        https_url: 'https://peer.example.test',
        endpoint: '192.0.2.20',
        wg_port: 51821,
        tunnel_ip: '10.231.0.21',
        wg_pubkey: wgPublicKey,
      },
    });
  });

  await page.route(`**${peerApi}/pairing-window/*`, async route => {
    expect(route.request().method()).toBe('DELETE');
    const windowId = new URL(route.request().url()).pathname.split('/').at(-1)!;
    if (windowId === 'win-2') {
      await close2Gate.promise;
    } else if (windowId === 'win-3') {
      await close3Gate.promise;
    }
    const idx = activeWindows.findIndex(w => w.id === windowId);
    if (idx >= 0) {
      activeWindows.splice(idx, 1);
    }
    await route.fulfill({ json: { closed: true, window_id: windowId } });
  });

  await page.goto('/?tab=cluster');
  await page.getByRole('button', { name: 'Allow a server to manage this one' }).click();
  const dialog = page.getByRole('dialog');
  const endpointSelect = dialog.locator('#cluster-window-endpoint');
  await expect(endpointSelect).toBeFocused();

  // Form -> generated pairing string keeps focus on the primary Copy action inside the dialog.
  await dialog.getByRole('button', { name: 'Open pairing window' }).click();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveValue(secret0);
  await expect(dialog.getByRole('button', { name: 'Copy pairing string' })).toBeFocused();
  await expect(page.getByRole('region', { name: 'Pairing window win-0', exact: true })).toBeVisible();

  // Closing the window swaps back to the form and restores focus to the endpoint picker.
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveCount(0);
  await expect(endpointSelect).toBeFocused();
  await expect(page.getByRole('region', { name: 'Pairing window win-0', exact: true })).toHaveCount(0);

  // Dismiss via Escape while POST #1 is in flight, reopen, and start POST #2.
  await dialog.getByRole('button', { name: 'Open pairing window' }).click();
  await expect(dialog.getByRole('button', { name: 'Opening pairing window…' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  await page.getByRole('button', { name: 'Allow a server to manage this one' }).click();
  await expect(dialog.getByRole('button', { name: 'Open pairing window' })).toBeEnabled();
  await dialog.getByRole('button', { name: 'Open pairing window' }).click();
  const busySubmit = dialog.getByRole('button', { name: 'Opening pairing window…' });
  await expect(busySubmit).toBeDisabled();

  // Stale POST #1 completes while POST #2 is in flight: refresh runs, but #2 stays busy and
  // #1's secret is never displayed inside the replacement dialog.
  const readsBeforeStaleOpen = listReads;
  open1Gate.resolve();
  await expect.poll(() => listReads).toBeGreaterThan(readsBeforeStaleOpen);
  await expect(busySubmit).toBeDisabled();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'Pairing window win-1', exact: true })).toBeVisible();

  // Current POST #2 completes and displays its own secret with focus on Copy.
  open2Gate.resolve();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveValue(secret2);
  await expect(dialog.getByRole('button', { name: 'Copy pairing string' })).toBeFocused();
  await expect(page.getByRole('region', { name: 'Pairing window win-2', exact: true })).toBeVisible();

  // Dismiss via X button while DELETE for win-2 is in flight, reopen, and start POST for win-3.
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Close window', exact: true })).toBeDisabled();
  await dialog.getByRole('button', { name: 'Close dialog' }).click();
  await expect(dialog).toHaveCount(0);

  await page.getByRole('button', { name: 'Allow a server to manage this one' }).click();
  await dialog.getByRole('button', { name: 'Open pairing window' }).click();
  await expect(busySubmit).toBeDisabled();

  // Stale DELETE for win-2 completes while POST for win-3 is busy: refresh removes win-2,
  // while POST for win-3 remains busy.
  const readsBeforeStaleCloseBusy = listReads;
  close2Gate.resolve();
  await expect.poll(() => listReads).toBeGreaterThan(readsBeforeStaleCloseBusy);
  await expect(busySubmit).toBeDisabled();
  await expect(page.getByRole('region', { name: 'Pairing window win-2', exact: true })).toHaveCount(0);

  open3Gate.resolve();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveValue(secret3);
  await expect(dialog.getByRole('button', { name: 'Copy pairing string' })).toBeFocused();
  await expect(page.getByRole('region', { name: 'Pairing window win-3', exact: true })).toBeVisible();

  // Stale DELETE for win-3 (dismissed via Escape) does not wipe a newly opened win-4.
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click();
  await expect(dialog.getByRole('button', { name: 'Close window', exact: true })).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  await page.getByRole('button', { name: 'Allow a server to manage this one' }).click();
  await dialog.getByRole('button', { name: 'Open pairing window' }).click();
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveValue(secret4);
  await expect(dialog.getByRole('button', { name: 'Copy pairing string' })).toBeFocused();
  await expect(page.getByRole('region', { name: 'Pairing window win-4', exact: true })).toBeVisible();

  const readsBeforeStaleCloseOpen = listReads;
  close3Gate.resolve();
  await expect.poll(() => listReads).toBeGreaterThan(readsBeforeStaleCloseOpen);
  await expect(dialog.getByRole('textbox', { name: 'Pairing string' })).toHaveValue(secret4);
  await expect(page.getByRole('region', { name: 'Pairing window win-3', exact: true })).toHaveCount(0);
  await expect(page.getByRole('region', { name: 'Pairing window win-4', exact: true })).toBeVisible();
});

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

async function mountGrantRace(page: Page, scenario: 'fetch' | 'save' | 'revoke') {
  let grantAIn: ReturnType<typeof makeGrantSummary> | null = makeGrantSummary(
    'g-a-initial',
    makeAccessMap('write'),
    'admin',
  );
  let grantBIn: ReturnType<typeof makeGrantSummary> | null = makeGrantSummary(
    'g-b-initial',
    makeAccessMap('none', { services: 'read', files: scenario === 'revoke' ? 'write' : 'none' }),
    'admin',
  );
  let listReads = 0;

  await mountCluster(page, () => {
    listReads += 1;
    return {
      ...peerList(),
      peers: [
        makePeer('peer-a', 'Media server', '192.0.2.21', {
          grants: { inbound: grantAIn, outbound: null },
        }),
        makePeer('peer-b', 'Backup server', '192.0.2.31', {
          grants: { inbound: grantBIn, outbound: null },
        }),
      ],
    };
  });

  const getA1Gate = deferred();
  const getA2ErrorGate = deferred();
  const getB1Gate = deferred();
  const putAGate = deferred();
  const putAErrorGate = deferred();
  const putBGate = deferred();
  const delAGate = deferred();
  const offerBGate = deferred();
  const offerAGate = deferred();
  let getACalls = 0;
  let getBCalls = 0;
  let putACalls = 0;

  await page.route(`**${peerApi}/peer-a/grant`, async route => {
    const method = route.request().method();
    if (method === 'GET') {
      getACalls += 1;
      if (scenario === 'fetch' && getACalls === 1) {
        await getA1Gate.promise;
        await route.fulfill({ json: { inbound: grantAIn, outbound: null } });
        return;
      }
      if (scenario === 'fetch' && getACalls === 2) {
        await getA2ErrorGate.promise;
        await route.fulfill({
          status: 502,
          json: {
            code: 'LINK_DOWN',
            server: 'Media server',
            step: 'get_peer_grant',
            message: 'Stale GET error for Media server.',
            action: 'Retry loading.',
          },
        });
        return;
      }
      await route.fulfill({ json: { inbound: grantAIn, outbound: null } });
      return;
    }
    if (method === 'PUT') {
      putACalls += 1;
      if (putACalls === 1) {
        await putAGate.promise;
        const body = route.request().postDataJSON() as { access: Record<string, 'none' | 'read' | 'write'> };
        grantAIn = makeGrantSummary('g-a-saved', body.access, 'admin');
        await route.fulfill({ json: { inbound: grantAIn, outbound: null } });
        return;
      }
      await putAErrorGate.promise;
      await route.fulfill({
        status: 502,
        json: {
          code: 'LINK_DOWN',
          server: 'Media server',
          step: 'deliver_grant_token',
          message: 'Stale PUT error for Media server.',
          action: 'Check tunnel connectivity.',
        },
      });
      return;
    }
    if (method === 'DELETE') {
      await delAGate.promise;
      grantAIn = null;
      await route.fulfill({ json: { inbound: null, outbound: null } });
      return;
    }
    throw new Error(`Unexpected method on peer-a/grant: ${method}`);
  });

  await page.route(`**${peerApi}/peer-b/grant`, async route => {
    const method = route.request().method();
    if (method === 'GET') {
      getBCalls += 1;
      if (scenario === 'fetch' && getBCalls === 1) {
        await getB1Gate.promise;
      }
      await route.fulfill({ json: { inbound: grantBIn, outbound: null } });
      return;
    }
    if (method === 'PUT') {
      await putBGate.promise;
      const body = route.request().postDataJSON() as { access: Record<string, 'none' | 'read' | 'write'> };
      grantBIn = makeGrantSummary('g-b-saved', body.access, 'admin');
      await route.fulfill({ json: { inbound: grantBIn, outbound: null } });
      return;
    }
    throw new Error(`Unexpected method on peer-b/grant: ${method}`);
  });

  await page.route(`**${peerApi}/peer-a/grant-offer`, async route => {
    expect(route.request().method()).toBe('POST');
    await offerAGate.promise;
    await route.fulfill({ json: { sent: true } });
  });

  await page.route(`**${peerApi}/peer-b/grant-offer`, async route => {
    expect(route.request().method()).toBe('POST');
    await offerBGate.promise;
    await route.fulfill({ json: { sent: true } });
  });

  await page.goto('/?tab=cluster');
  const openA = page.getByRole('button', { name: 'Manage access grants for Media server', includeHidden: true });
  const openB = page.getByRole('button', { name: 'Manage access grants for Backup server', includeHidden: true });
  const dialog = page.getByRole('dialog');

  return {
    openA, openB, dialog, listReads: () => listReads,
    getA1Gate, getA2ErrorGate, getB1Gate, putAGate, putAErrorGate, putBGate, delAGate, offerBGate, offerAGate,
  };
}

test('grant editor fences stale saves across close and peer switch', async ({ page }) => {
  test.setTimeout(60_000);
  const { openA, openB, dialog, listReads, putAGate, putAErrorGate, putBGate } = await mountGrantRace(page, 'save');

  // Stale PUT success for Media server refreshes peer list without unlocking or clobbering Backup server's PUT.
  await clickAction(openA);
  await expect(dialog.locator('#cluster-grant-area-services')).toHaveValue('write');
  await dialog.locator('#cluster-grant-preset-ro').click();
  await dialog.locator('#cluster-grant-save').click();
  await expect(dialog.getByRole('button', { name: 'Saving…' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  await clickAction(openB);
  await dialog.locator('#cluster-grant-area-files').selectOption('write');
  await dialog.locator('#cluster-grant-save').click();
  await expect(dialog.getByRole('button', { name: 'Saving…' })).toBeDisabled();

  const readsBeforeStalePut = listReads();
  putAGate.resolve();
  await expect.poll(listReads).toBeGreaterThan(readsBeforeStalePut);
  await expect(dialog.getByRole('button', { name: 'Saving…' })).toBeDisabled();
  await expect(dialog.locator('#cluster-grant-area-files')).toHaveValue('write');
  await expect(dialog.getByText('Saved access grant for Media server on this server.')).toHaveCount(0);

  putBGate.resolve();
  await expect(dialog.getByText('Saved access grant for Backup server on this server.')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);

  // Stale PUT error for Media server dismissed via X never leaks into Backup server.
  await clickAction(openA);
  await dialog.locator('#cluster-grant-area-updates').selectOption('write');
  await dialog.locator('#cluster-grant-save').click();
  await expect(dialog.getByRole('button', { name: 'Saving…' })).toBeDisabled();
  await dialog.getByRole('button', { name: 'Close dialog' }).click();
  await expect(dialog).toHaveCount(0);

  await clickAction(openB);
  await expect(dialog.locator('#cluster-grant-area-files')).toHaveValue('write');
  const stalePutAErrResp = page.waitForResponse(
    resp => new URL(resp.url()).pathname === `${peerApi}/peer-a/grant`
      && resp.request().method() === 'PUT'
      && resp.status() === 502,
  );
  putAErrorGate.resolve();
  await stalePutAErrResp;
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve, 0))));
  await expect(dialog.getByText('Stale PUT error for Media server.')).toHaveCount(0);
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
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

async function mountStorageControls(
  page: Page,
  existing: {
    exports?: ReturnType<typeof makePeerExport>[];
    mounts?: ReturnType<typeof makePeerMount>[];
  } = {},
) {
  const activeExports = existing.exports ?? [];
  const activeMounts = existing.mounts ?? [];
  const remoteCatalog = [
    makePeerExport('rem-ro', 'peer-active', '/srv/media/movies', { writable: false }),
    makePeerExport('rem-rw', 'peer-active', '/srv/media/incoming', { writable: true }),
  ];
  const p6StoredExport = makePeerExport('p6-exp-1', 'peer-p6-stored', '/srv/legacy/shows');
  const p6StoredMount = makePeerMount(
    'p6-mnt-1',
    'peer-p6-stored',
    '/srv/remote/shows',
    '/mnt/af-peers/p6-stored/shows',
    { state: 'mounted' },
  );
  const downStoredMount = makePeerMount(
    'down-mnt-1',
    'peer-down-stored',
    '/srv/remote/archive',
    '/mnt/af-peers/offline-stored/archive',
    { state: 'stopped_link_down', last_error: 'WireGuard peer handshake expired' },
  );

  const exportPostPayloads: unknown[] = [];
  const exportDeletePayloads: unknown[] = [];
  const mountPostPayloads: unknown[] = [];
  const mountDeletePayloads: unknown[] = [];

  const peers = [
    makePeer('peer-active', 'Media server', '192.0.2.21', {
      state: 'active',
      capabilities: ['links', 'grants', 'storage'],
      compatibility: 'compatible',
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
    makePeer('peer-no-storage', 'P6 node', '192.0.2.25', {
      state: 'active',
      capabilities: ['links', 'grants'],
      compatibility: 'limited',
      missing_capabilities: ['storage'],
    }),
    makePeer('peer-p6-stored', 'P6 stored node', '192.0.2.26', {
      state: 'active',
      capabilities: ['links', 'grants'],
      compatibility: 'limited',
      missing_capabilities: ['storage'],
      exports: [p6StoredExport],
      mounts: [p6StoredMount],
    }),
    makePeer('peer-down-empty', 'Offline empty', '192.0.2.27', {
      state: 'down',
    }),
    makePeer('peer-down-stored', 'Offline stored', '192.0.2.28', {
      state: 'down',
      mounts: [downStoredMount],
    }),
  ];

  await mountCluster(page, () => ({
    ...peerList(),
    capabilities: ['links', 'grants', 'storage'],
    rtt_warn_ms: 25,
    peers: peers.map(p => (p.id === 'peer-active'
      ? { ...p, exports: [...activeExports], mounts: [...activeMounts] }
      : { ...p })),
  }));

  await page.route('**/api/v1/auth/fs?*', async route => {
    const dir = new URL(route.request().url()).searchParams.get('path') ?? '/srv';
    if (dir === '/srv') {
      await route.fulfill({ json: { current_path: '/srv', parent_path: '', directories: ['media'] } });
      return;
    }
    if (dir === '/srv/media') {
      await route.fulfill({ json: { current_path: '/srv/media', parent_path: '/srv', directories: ['movies', 'uploads'] } });
      return;
    }
    await route.fulfill({ json: { current_path: dir, parent_path: '/srv/media', directories: [] } });
  });

  await page.route(`**${peerApi}/peer-active/exports`, async route => {
    const method = route.request().method();
    if (method === 'GET') {
      await route.fulfill({ json: { exports: [...activeExports] } });
      return;
    }
    if (method === 'POST') {
      const body = route.request().postDataJSON() as { path: string; writable: boolean };
      exportPostPayloads.push(body);
      const created = makePeerExport('exp-created-1', 'peer-active', body.path, {
        writable: body.writable,
        squash_uid: body.writable ? 1000 : null,
        squash_gid: body.writable ? 1000 : null,
      });
      activeExports.push(created);
      await route.fulfill({ status: 201, json: { export: created } });
      return;
    }
    if (method === 'DELETE') {
      const body = route.request().postDataJSON() as { export_id: string };
      exportDeletePayloads.push(body);
      const idx = activeExports.findIndex(e => e.id === body.export_id);
      if (idx >= 0) activeExports.splice(idx, 1);
      await route.fulfill({ status: 204, body: '' });
      return;
    }
    throw new Error(`Unexpected method on /exports: ${method}`);
  });

  await page.route(`**${peerApi}/peer-active/mounts`, async route => {
    const method = route.request().method();
    if (method === 'GET') {
      await route.fulfill({ json: { mounts: [...activeMounts], available_exports: remoteCatalog } });
      return;
    }
    if (method === 'POST') {
      const body = route.request().postDataJSON() as { export_id: string; writable: boolean };
      mountPostPayloads.push(body);
      const chosen = remoteCatalog.find(e => e.id === body.export_id)!;
      const slug = chosen.path.split('/').at(-1) ?? 'share';
      const created = makePeerMount(
        `mnt-${chosen.id}`,
        'peer-active',
        chosen.path,
        `/mnt/af-peers/media-server/${slug}`,
        { writable: body.writable, state: 'mounted' },
      );
      activeMounts.push(created);
      await route.fulfill({ status: 201, json: { mount: created } });
      return;
    }
    if (method === 'DELETE') {
      const body = route.request().postDataJSON() as { mount_id: string };
      mountDeletePayloads.push(body);
      const idx = activeMounts.findIndex(m => m.id === body.mount_id);
      if (idx >= 0) activeMounts.splice(idx, 1);
      await route.fulfill({ status: 204, body: '' });
      return;
    }
    throw new Error(`Unexpected method on /mounts: ${method}`);
  });

  await page.route(`**${peerApi}/peer-p6-stored/exports`, route =>
    route.fulfill({ json: { exports: [p6StoredExport] } }));
  await page.route(`**${peerApi}/peer-p6-stored/mounts`, route =>
    route.fulfill({ json: { mounts: [p6StoredMount], available_exports: [] } }));

  await page.goto('/?tab=cluster');

  const storageTrigger = page.getByRole('button', { name: 'Manage media storage for Media server', includeHidden: true });
  const dialog = page.getByRole('dialog', { name: 'Media storage for Media server' });
  return { storageTrigger, dialog, exportPostPayloads, exportDeletePayloads, mountPostPayloads, mountDeletePayloads };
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

test.describe('Cluster UI v2 interactions', () => {
  function makeTranscodePayload() {
    return {
      enabled: true,
      worker_service_enabled: true,
      worker_service_active: true,
      dispatcher_active: true,
      dispatcher_socket: '/run/aetherflow/transcode.sock',
      shim_installed: true,
      shim_path: '/usr/local/lib/aetherflow/bin/af-transcode',
      jellyfin_dropin_enabled: true,
      jellyfin_reported_ffmpeg: '/usr/local/lib/aetherflow/bin/af-transcode',
      dispatch_policy: 'remote_first',
      local_max_jobs: 2,
      local: {
        server_name: 'atlas.example.com',
        ffmpeg_version: '7.1.1-7',
        package_name: 'jellyfin-ffmpeg8',
        package_version: '8.1.3-1-trixie',
        encoders: ['h264_nvenc', 'hevc_nvenc'],
        render_nodes: [{ path: '/dev/dri/renderD128', vendor_id: '0x10de', vendor: 'NVIDIA' }],
        primary_render_node: '/dev/dri/renderD128',
        transcoding_temp_path: '/mnt/nvme-cache/transcodes',
        tmp_dir: '/mnt/nvme-cache/tmp',
      },
      workers: [
        {
          link_id: 'peer-vega',
          peer_name: 'vega.example.com',
          link_state: 'active',
          compatibility: 'compatible',
          supports_transcode: true,
          has_transcode_write_grant: true,
          has_updates_write_grant: true,
          enabled: true,
          eligible: true,
          ineligible_reason: null,
          weight: 100,
          max_jobs: 6,
          active_jobs: 2,
          unhealthy_until: null,
          ffmpeg_version: '7.1.1-7',
          package_version: '8.1.3-1-trixie',
          ffmpeg_mismatch: false,
          ffmpeg_mismatch_message: null,
          align_target: null,
          encoders: ['h264_nvenc', 'hevc_nvenc'],
          render_node: '/dev/dri/renderD128',
          parity_ok: true,
          parity_error: null,
        },
      ],
      recent_jobs: [
        {
          id: 'tc-9841',
          link_id: 'peer-vega',
          peer_name: 'vega.example.com',
          started_at: '2026-12-03T10:40:00Z',
          ended_at: '2026-12-03T10:52:00Z',
          exit_code: 0,
          request_id: 'req-tc-9841',
          ran_locally: false,
        },
      ],
    };
  }

  test.describe('Cluster UI v2 layout and focus', () => {
    function mismatchedTranscodePayload() {
      const payload = makeTranscodePayload() as Record<string, unknown> & {
        local: Record<string, unknown>;
        workers: Array<Record<string, unknown>>;
      };
      payload.local.encoders = ['h264_nvenc', 'hevc_nvenc', 'av1_nvenc', 'h264_vaapi', 'hevc_vaapi'];
      const base = payload.workers[0];
      const worker = (id: string, name: string) => ({
        ...base,
        link_id: id,
        peer_name: name,
        package_version: '8.1.2-1-trixie',
        ffmpeg_version: '7.1.1-6',
        ffmpeg_mismatch: true,
        ffmpeg_mismatch_message: 'Peer is behind local jellyfin-ffmpeg.',
        align_target: 'peer',
        has_updates_write_grant: true,
        encoders: ['h264_nvenc', 'hevc_nvenc', 'av1_nvenc'],
      });
      payload.workers = [worker('peer-vega', 'vega.example.com'), worker('peer-nova', 'nova.example.com')];
      return payload;
    }

  });

});

test.describe('Cluster UI v2 dialogs', () => {
  // Let a resolved request render, including any zero-delay focus retry it schedules.
  const settle = (page: Page) => page.evaluate(
    () => new Promise<void>(resolve => requestAnimationFrame(() => setTimeout(() => resolve(), 50))),
  );

  const localeDurations = [
    { locale: 'fr', heading: 'Cluster', remaining: /4:1\d\s+restantes/ },
    { locale: 'de', heading: 'Cluster', remaining: /4:1\d\s+verbleibend/ },
    { locale: 'es', heading: 'Clúster', remaining: /4:1\d\s+restantes/ },
    { locale: 'dk', heading: 'Klynge', remaining: /4:1\d\s+tilbage/ },
    { locale: 'zh', heading: '集群', remaining: /剩余\s*4:1\d/ },
  ] as const;

});
