import { expect, test, type Page, type WebSocketRoute } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const sessionPath = '/api/v1/auth/session';
const connected = (page: Page) => page.getByText('API connected', { exact: true });

test.beforeEach(async ({ context, baseURL }) => {
  if (!baseURL) throw new Error('The isolated WASM server URL is required');
  const origin = new URL(baseURL);
  if (origin.protocol !== 'http:' || !['127.0.0.1', 'localhost', '[::1]'].includes(origin.hostname)) {
    throw new Error('Recovery tests require a loopback HTTP server');
  }
  await context.route(url => url.origin !== origin.origin, route => route.abort());
});

async function installConnectedMocks(page: Page, userRole: 'admin' | 'user' = 'admin') {
  // Block unmatched APIs from using the disposable server with fixture auth.
  // Specific page routes registered later take precedence.
  await page.route('**/api/**', route => route.fulfill({ status: 404, json: { message: 'Unmocked recovery API' } }));
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, enableWS: true, userRole });
  await page.route('**/api/v1/auth/ws/ticket', route => route.fulfill({ json: { ticket: 'recovery-fixture' } }));
  let live: WebSocketRoute | undefined;
  await page.routeWebSocket(/\/api\/v1\/auth\/ws(?:\?|$)/, socket => {
    live = socket;
    socket.onMessage(message => {
      if (message === '{"type":"PING"}') socket.send('{"type":"PONG"}');
    });
  });
  return { push: (event: object) => live?.send(JSON.stringify(event)) };
}

const plugin = { id: 'telemetry-inspector', name: 'Telemetry Inspector', version: '1.0.0', enabled: true, healthy: true };
const proxyPath = `/api/v1/auth/plugins/${plugin.id}/proxy/status`;
const pluginMarker = 'x-aetherflow-proxied-plugin';
const pluginError = 'Telemetry Inspector rejected the upstream request';
const pluginUiCsp = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'self'; sandbox allow-scripts";
const proxyCsp = "sandbox; default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

const pluginDocument = `<!doctype html>
<html lang="en">
<title>Telemetry Inspector bridge fixture</title>
<button id="probe" type="button" disabled>Probe status</button>
<output id="result" data-testid="bridge-result"></output>
<script>
  const pluginId = ${JSON.stringify(plugin.id)};
  const button = document.getElementById('probe');
  const result = document.getElementById('result');
  let nextRequest = 0;
  window.addEventListener('message', event => {
    const message = event.data;
    if (event.source !== window.parent || message?.pluginId !== pluginId) return;
    if (message.type === 'AF_PLUGIN_INIT') button.disabled = false;
    if (message.type === 'AF_PLUGIN_PROXY_RESPONSE') result.textContent = JSON.stringify(message);
  });
  button.addEventListener('click', () => {
    const request = {
      type: 'AF_PLUGIN_PROXY_REQUEST', pluginId, requestId: 'recovery-' + ++nextRequest,
      method: 'GET', path: 'status',
    };
    if (nextRequest === 1) {
      window.parent.postMessage({ ...request, pluginId: 'wrong-plugin', requestId: 'wrong-id' }, '*');
    }
    window.parent.postMessage(request, '*');
  });
  window.parent.postMessage({ type: 'AF_PLUGIN_READY', pluginId }, '*');
</script>
</html>`;

async function trackSessionProbes(page: Page) {
  const probes: string[] = [];
  await page.route(`**${sessionPath}`, route => {
    probes.push(route.request().method());
    return route.fulfill({ json: { id: 1, username: 'admin', role: 'admin', email: 'admin@example.com', is_oauth: false } });
  });
  return probes;
}

async function openFileDraft(page: Page) {
  await installConnectedMocks(page);
  const probes = await trackSessionProbes(page);
  await page.route('**/api/v1/auth/mcbrowser/entries?*', route => route.fulfill({ json: { path: '', entries: [] } }));
  await page.route('**/api/v1/auth/mcbrowser/policy', route => route.fulfill({
    json: { scope: 'private', permissions: { read: true, create: true, modify: true }, rules: [] },
  }));
  await page.route('**/api/v1/auth/mcbrowser/usage', route => route.fulfill({ json: { used_bytes: 0, quota_bytes: 0 } }));
  await page.goto('/?tab=mcbrowser');
  await expect(connected(page)).toBeVisible();
  await page.getByRole('button', { name: 'Folder tools', exact: true }).click();
  await page.getByRole('button', { name: 'New empty file', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'File operation', exact: true });
  const input = dialog.getByLabel('New file name', { exact: true });
  const value = 'unsaved-mcbrowser-draft.txt';
  await input.fill(value);
  await expect(input).toHaveValue(value);
  return { dialog, input, value, probes };
}

for (const marked of [true, false]) {
  test(marked ? 'a marked upstream 401 stays scoped to the plugin bridge'
    : 'an unmarked host 401 on the same bridge refreshes once and expires', async ({ page, context }) => {
    const trace: string[] = [];
    let reject = false;
    await installConnectedMocks(page);
    const probes = await trackSessionProbes(page);
    await page.route('**/api/v1/auth/plugins', route => route.fulfill({ json: { plugins: [plugin] } }));
    await page.route(`**/api/v1/auth/plugins/${plugin.id}/ui`, route => route.fulfill({
      contentType: 'text/html; charset=utf-8',
      headers: { 'content-security-policy': pluginUiCsp, 'x-frame-options': 'SAMEORIGIN' },
      body: pluginDocument,
    }));
    await page.route('**/api/v1/auth/refresh', route => {
      trace.push(`${route.request().method()} refresh`);
      return route.fulfill({ json: { message: 'Fixture refresh accepted' } });
    });
    await page.route(`**${proxyPath}`, async route => {
      trace.push(`${route.request().method()} proxy`);
      const proxyHeaders = { [pluginMarker]: plugin.id, 'content-security-policy': proxyCsp };
      if (!reject) return route.fulfill({ headers: proxyHeaders, json: { status: 'ok' } });
      if (marked) return route.fulfill({ status: 401, headers: proxyHeaders, json: { message: pluginError } });

      // Unmarked host 401 (no X-AetherFlow-Plugin-Proxy header), matching Rust auth middleware.
      return route.fulfill({
        status: 401,
        json: { code: 'UNAUTHORIZED', message: 'Unauthorized' },
      });
    });
    await page.addInitScript(() => {
      const realDateNow = Date.now.bind(Date);
      let clockOffsetMs = 0;
      Date.now = () => realDateNow() + clockOffsetMs;
      (window as Window & { __afAdvanceClock?: (ms: number) => void }).__afAdvanceClock = (ms: number) => {
        clockOffsetMs += ms;
      };
      window.addEventListener('af:session-expired', () => {
        document.documentElement.dataset.recoveryExpiry = 'seen';
      });
    });

    const draftPage = await context.newPage();
    try {
      // A Marketplace modal and a McBrowser dialog belong to different tabs of
      // the app. Keep the real editor alive in a same-context browser tab.
      const draft = await openFileDraft(draftPage);
      await page.bringToFront();
      await page.goto('/?tab=marketplace');
      await expect(page.locator('.af-user-badge')).toHaveText('admin');
      await expect(connected(page)).toBeVisible();
      await page.getByRole('tab', { name: 'Installed plugins' }).click();
      await page.getByTestId(`open-plugin-ui-${plugin.id}`).click();
      const iframe = page.getByTestId('plugin-sandbox-iframe');
      await expect(iframe).toHaveAttribute('sandbox', 'allow-scripts');
      const frame = iframe.contentFrame();
      const probe = frame.getByRole('button', { name: 'Probe status', exact: true });
      const output = frame.getByTestId('bridge-result');
      await expect(probe).toBeEnabled(); // The actual host accepted AF_PLUGIN_READY.
      expect(await probe.evaluate(() => window.origin)).toBe('null');
      await probe.click();
      await expect(output).toContainText('"requestId":"recovery-1"');
      expect(JSON.parse(await output.innerText())).toEqual({
        ok: true, payload: { status: 'ok' }, pluginId: plugin.id,
        requestId: 'recovery-1', status: 200, type: 'AF_PLUGIN_PROXY_RESPONSE',
      });
      expect(trace).toEqual(['GET proxy']);
      expect(probes).toEqual(['GET']);
      expect(draft.probes).toEqual(['GET']);

      // Advance Date.now() past the 10-second session grace interval without
      // wall-clock sleeping or conflicting with WebKit's sandboxed iframe clock.
      const acceptedBy = await page.evaluate(() => Date.now());
      await page.evaluate(() => {
        (window as Window & { __afAdvanceClock?: (ms: number) => void }).__afAdvanceClock?.(11_000);
      });
      expect(await page.evaluate(() => Date.now()) - acceptedBy).toBeGreaterThan(10_000);
      await expect(connected(page)).toBeVisible();
      await expect(draft.input).toHaveValue(draft.value);
      expect(probes).toEqual(['GET']);
      trace.length = 0;
      reject = true;
      await probe.click();

      const expired = page.waitForURL(url => url.pathname === '/login', { waitUntil: 'commit', timeout: 10_000 });
      if (!marked) {
        await expired;
        expect(trace).toEqual(['GET proxy', 'POST refresh', 'GET proxy']);
        expect(probes).toEqual(['GET']);
        await expect(draft.dialog).toBeHidden(); // Real cross-tab logout invalidation.
        await expect(draftPage.locator('.af-user-badge')).toHaveText('admin');
        expect(draft.probes).toEqual(['GET', 'GET']);
        return;
      }

      // The old transport tears down the iframe. Race that real redirect
      // against the scoped error so old21 reports the refresh/retry sequence.
      const scoped = expect(output).toContainText('"requestId":"recovery-2"', { timeout: 10_000 });
      const outcome = await Promise.race([
        scoped.then(() => 'plugin error'),
        expired.then(() => 'host expiry'),
      ]);
      expect.soft(trace).toEqual(['GET proxy']);
      if (outcome === 'host expiry') await expect(draft.dialog).toBeHidden();
      expect(outcome).toBe('plugin error');
      expect(JSON.parse(await output.innerText())).toEqual({
        error: pluginError, ok: false, pluginId: plugin.id,
        requestId: 'recovery-2', status: 401, type: 'AF_PLUGIN_PROXY_RESPONSE',
      });
      expect(probes).toEqual(['GET']);
      expect(draft.probes).toEqual(['GET']);
      await expect(page.locator('html')).not.toHaveAttribute('data-recovery-expiry', 'seen');
      await expect(page.getByText(pluginError, { exact: true })).toHaveCount(0);
      expect(await page.evaluate(() => localStorage.getItem('af_logout_sync'))).toBeNull();
      await page.getByRole('dialog', { name: /Plugin sandbox/i }).getByRole('button', { name: 'Close dialog' }).click();
      await expect(iframe).toHaveCount(0);
      await expect(page.locator('.af-user-badge')).toHaveText('admin');
      await expect(connected(page)).toBeVisible();
      await expect(draft.input).toHaveValue(draft.value);
    } finally {
      await draftPage.close();
    }
  });
}

test('a pushed notification shows up without waiting for the next refresh', async ({ page }) => {
  const live = await installConnectedMocks(page);
  const pushed = { id: 7, title: 'Backup finished', message: 'Nightly backup', level: 'info', read: false, created_at: '2026-12-24T03:00:00Z' };
  let stored: object[] = [];
  await page.route('**/api/v1/auth/notifications', route =>
    route.fulfill({ json: { notifications: stored, unread_count: stored.length } }));
  await page.goto('/');
  await expect(connected(page)).toBeVisible();
  await expect(page.getByRole('button', { name: 'Notifications', exact: true })).toBeVisible();

  stored = [pushed];
  live.push({ type: 'NOTIFICATION', data: pushed });
  // The regular refresh runs every 30 seconds, so a short wait proves the push did it.
  const bell = page.getByRole('button', { name: 'Notifications (1 unread)', exact: true });
  await expect(bell).toBeVisible({ timeout: 5_000 });
  await bell.click();
  await expect(page.getByRole('dialog', { name: 'Notifications' }).getByText('Backup finished', { exact: true })).toBeVisible();
});
