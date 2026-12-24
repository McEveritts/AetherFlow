import { expect as defaultExpect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

// Every test starts the app from scratch, which takes seconds on a busy runner.
const expect = defaultExpect.configure({ timeout: 15_000 });

const alice = { id: 1, username: 'alice', role: 'admin', email: 'alice@example.com' };
const bob = { id: 2, username: 'bob', role: 'admin', email: 'bob@example.com' };

type Answer = (route: Route) => Promise<void>;
const answer = (value: unknown, status = 200): Answer => (route) => route.fulfill({ status, json: value });
const badGateway: Answer = (route) => route.fulfill({
  status: 502, contentType: 'text/html', body: '<html><h1>502 Bad Gateway</h1></html>',
});

// A proxy in front of AetherFlow refuses the request itself.
const proxyRefusal: Answer = (route) => route.fulfill({
  status: 403, contentType: 'text/html', body: '<html><h1>403 Forbidden</h1></html>',
});

const badge = (page: Page) => page.locator('.af-user-badge');
const unreachable = (page: Page) => page.getByRole('alert').filter({ hasText: "Can't reach the server" });
const unreadable = (page: Page) => page.getByRole('alert').filter({ hasText: "Can't read the server's answer" });

/** A signed-in dashboard whose session endpoint answers whatever `set` chose last. */
async function sessionServer(page: Page, first: Answer) {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let current = first;
  const checks: number[] = [];
  await page.route('**/api/v1/auth/session', (route) => {
    checks.push(Date.now());
    return current(route);
  });
  return { checks, set: (next: Answer) => { current = next; } };
}

/** Every document the page loads. An address changed in place is not one. */
function trackDocuments(page: Page) {
  const documents: string[] = [];
  page.on('request', (request) => {
    if (request.isNavigationRequest() && request.frame() === page.mainFrame()) {
      documents.push(new URL(request.url()).pathname);
    }
  });
  return documents;
}

test.describe('session check without an answer', () => {
  const maintenance: Answer = (route) => route.fulfill({ contentType: 'text/html', body: '<h1>Back soon</h1>' });
  const outages: Record<string, [Answer, typeof unreachable]> = {
    'a gateway error page': [badGateway, unreachable],
    'an API error': [answer({ code: 'SESSION_UNAVAILABLE', message: 'Unable to validate session' }, 503), unreachable],
    'no network': [(route) => route.abort('connectionrefused'), unreachable],
    'a page sent as a success': [maintenance, unreadable],
    'a success that names no account': [answer({ status: 'maintenance' }), unreadable],
  };
  for (const [name, [outage, notice]] of Object.entries(outages)) {
    test(`${name} keeps the page and retries until the server is back`, async ({ page }) => {
      const documents = trackDocuments(page);
      const server = await sessionServer(page, outage);
      await page.goto('/?tab=services');
      await expect(notice(page)).toBeVisible();
      // The first retries come about one and two seconds later.
      await expect.poll(() => server.checks.length).toBeGreaterThanOrEqual(3);
      const [first, second, third] = server.checks;
      expect(third - second).toBeGreaterThan(second - first);
      await expect(page).toHaveURL('/?tab=services');

      server.set(answer(alice));
      await expect(badge(page)).toHaveText('alice');
      await expect(notice(page)).toHaveCount(0);
      await expect(page).toHaveURL('/?tab=services');
      expect(documents).toEqual(['/']);
    });
  }

  test('Retry asks the server at once', async ({ page }) => {
    // Without long timers only the button can repeat the check.
    await page.addInitScript(() => {
      const set = window.setTimeout.bind(window);
      window.setTimeout = ((run: () => void, delay = 0) => (delay < 500 ? set(run, delay) : 0)) as typeof setTimeout;
    });
    const server = await sessionServer(page, badGateway);
    await page.goto('/');
    await expect(unreachable(page)).toBeVisible();
    expect(server.checks).toHaveLength(1);
    const retry = page.getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeEnabled();
    await retry.click();
    await expect.poll(() => server.checks.length).toBe(2);
    await expect(retry).toBeEnabled();
    server.set(answer(alice));
    await retry.click();
    await expect(badge(page)).toHaveText('alice');
  });

  for (const [name, outage] of [['a gateway error', badGateway], ['a proxy refusal', proxyRefusal]] as const) {
    test(`a refresh answered by ${name} does not end an expired session`, async ({ page }) => {
      const documents = trackDocuments(page);
      const server = await sessionServer(page, answer({ code: 'UNAUTHORIZED', message: 'Unauthorized' }, 401));
      let up = false;
      await page.route('**/api/v1/auth/refresh', (route) => {
        if (!up) return outage(route);
        server.set(answer(alice));
        return answer({ status: 'success' })(route);
      });
      await page.goto('/');
      await expect(unreachable(page)).toBeVisible();
      expect(await page.evaluate(() => localStorage.getItem('af_logout_sync'))).toBeNull();
      up = true;
      await expect(badge(page)).toHaveText('alice');
      expect(documents).toEqual(['/']);
    });
  }

  for (const next of ['another account', 'no confirmed identity'] as const) {
    test(`an outage during an account change never resumes the old account: ${next}`, async ({ page }) => {
      const server = await sessionServer(page, answer(alice));
      await page.goto('/');
      await expect(badge(page)).toHaveText('alice');

      server.set(badGateway);
      // Another tab has signed in: the shared cookie may belong to anyone now.
      // Recording starts in the same task, so the old page's requests do not count.
      await page.evaluate(() => {
        const target = window as Window & { fixtureRequests?: string[] };
        const requests: string[] = target.fixtureRequests = [];
        const send = window.fetch;
        window.fetch = (input, init) => {
          requests.push(new URL(input instanceof Request ? input.url : String(input), location.href).pathname);
          return send.call(window, input, init);
        };
        dispatchEvent(new StorageEvent('storage', { key: 'af_login_sync' }));
      });
      await expect(unreachable(page)).toBeVisible();
      await expect(page.locator('.af-shell')).toHaveCount(0);
      const outageChecks = server.checks.length;
      await expect.poll(() => server.checks.length).toBeGreaterThan(outageChecks);
      const requests = await page.evaluate(
        () => (window as Window & { fixtureRequests?: string[] }).fixtureRequests!,
      );
      expect(new Set(requests)).toEqual(new Set(['/api/v1/auth/session']));

      if (next === 'another account') {
        server.set(answer(bob));
        await expect(badge(page)).toHaveText('bob');
      } else {
        server.set(answer({}));
        await expect(page).toHaveURL(/\/login\?returnTo=/);
      }
    });
  }

  test('the consent page explains why it cannot continue', async ({ page }) => {
    const server = await sessionServer(page, badGateway);
    await page.goto('/oauth/consent?client_id=app&response_type=code&redirect_uri=https%3A%2F%2Fapp.example%2Fcb');
    await expect(unreachable(page)).toBeVisible();
    await expect(page.getByRole('button', { name: 'Deny' })).toBeDisabled();
    server.set(answer(alice));
    await expect(page.getByRole('button', { name: 'Deny' })).toBeEnabled();
  });
});

test.describe('signed-out visit', () => {
  test('opens sign-in without loading the app twice', async ({ page }) => {
    const documents = trackDocuments(page);
    let modules = 0;
    page.on('request', (request) => {
      if (/\/af-web-app_bg-[a-f0-9]+\.wasm$/.test(new URL(request.url()).pathname)) modules += 1;
    });
    await installAetherFlowMocks(page, { authenticated: false });
    await page.goto('/?tab=services');
    await expect(page.getByRole('heading', { name: 'Sign in', exact: true })).toBeVisible();
    await expect(page).toHaveURL('/login?returnTo=%2F%3Ftab%3Dservices');
    await expect(page).toHaveTitle('Sign in · AetherFlow');
    expect(documents).toEqual(['/']);
    expect(modules).toBe(1);

    await page.locator('#username').fill('admin');
    await page.locator('#password').fill('fixture-password');
    await page.locator('button[type="submit"]').click();
    await expect(badge(page)).toHaveText('admin');
    await expect(page).toHaveURL('/?tab=services');
  });

  test('a session that ends still reloads, so nothing of the account stays in memory', async ({ page }) => {
    const documents = trackDocuments(page);
    const server = await sessionServer(page, answer(alice));
    await page.goto('/');
    await expect(badge(page)).toHaveText('alice');
    server.set(answer({ code: 'UNAUTHORIZED', message: 'Unauthorized' }, 401));
    await page.evaluate(() => dispatchEvent(new StorageEvent('storage', { key: 'af_logout_sync' })));
    await expect(page.getByRole('heading', { name: 'Sign in', exact: true })).toBeVisible();
    expect(documents).toEqual(['/', '/login']);
  });
});

test.describe('loading screen', () => {
  const loading = (page: Page) => page.getByRole('status').filter({ hasText: 'Loading AetherFlow' });
  const signIn = (page: Page) => page.getByRole('heading', { name: 'Sign in', exact: true });
  const appWasm = /\/af-web-app_bg-[a-f0-9]+\.wasm$/;

  test.beforeEach(async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false });
    await page.addInitScript(() => {
      const target = window as Window & { cspViolations?: string[] };
      target.cspViolations = [];
      document.addEventListener('securitypolicyviolation', (event) => {
        target.cspViolations!.push(`${event.effectiveDirective}: ${event.blockedURI}`);
      });
    });
  });
  test.afterEach(async ({ page }) => {
    expect(await page.evaluate(() => (window as Window & { cspViolations?: string[] }).cspViolations)).toEqual([]);
  });

  for (const [saved, device, theme, canvas] of [
    [null, 'light', 'dark', 'rgb(7, 9, 14)'],
    ['light', 'dark', 'light', 'rgb(244, 246, 250)'],
    ['system', 'light', 'light', 'rgb(244, 246, 250)'],
    ['system', 'dark', 'dark', 'rgb(7, 9, 14)'],
  ] as const) {
    test(`uses the theme "${saved ?? 'unset'}" on a ${device} device until the app replaces it`, async ({ page }) => {
      await page.emulateMedia({ colorScheme: device });
      await page.addInitScript((value) => {
        if (value) localStorage.setItem('aetherflow-theme', value);
      }, saved);
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = resolve; });
      await page.route(appWasm, async (route) => { await held; await route.continue(); });
      await page.goto('/login', { waitUntil: 'commit' });
      await expect(loading(page)).toBeVisible();
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('html')).toHaveClass(theme);
      await expect(page.locator('body')).toHaveCSS('background-color', canvas);
      await expect(page.getByText('taking longer than usual')).toBeHidden();
      release();
      await expect(signIn(page)).toBeVisible();
      await expect(page.locator('#af-boot')).toHaveCount(0);
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    });
  }

  for (const motion of ['no-preference', 'reduce'] as const) {
    test(`appears after 200 ms and offers to reload after 20 s (motion: ${motion})`, async ({ page }) => {
      await page.emulateMedia({ reducedMotion: motion });
      await page.route(appWasm, () => {}); // Never answered.
      await page.goto('/login', { waitUntil: 'commit' });
      await expect(loading(page)).toBeVisible();
      const visibility = (selector: string, ms: number) => page.locator(selector).evaluate((element, time) => {
        const [reveal] = element.getAnimations();
        reveal.pause();
        reveal.currentTime = time;
        return getComputedStyle(element).visibility;
      }, ms);
      expect(await visibility('#af-boot-loading', 199)).toBe('hidden');
      expect(await visibility('#af-boot-loading', 201)).toBe('visible');
      expect(await visibility('.af-boot-slow', 19_999)).toBe('hidden');
      expect(await visibility('.af-boot-slow', 20_001)).toBe('visible');
    });
  }
});

test.describe('application download', () => {
  const appWasm = /\/af-web-app_bg-[a-f0-9]+\.wasm$/;
  function trackDownloads(page: Page) {
    const downloads: string[] = [];
    page.on('request', (request) => { if (appWasm.test(request.url())) downloads.push(request.url()); });
    return downloads;
  }

  test.beforeEach(({ page }) => installAetherFlowMocks(page, { authenticated: false }));

  test('starts before the module script and is used by it', async ({ page }) => {
    const downloads = trackDownloads(page);
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    await page.route(/\/af-bootstrap-[a-f0-9]+\.js$/, async (route) => { await held; await route.continue(); });
    await page.goto('/login', { waitUntil: 'commit' });
    await expect.poll(() => downloads.length).toBe(1);
    release();
    await expect(page.getByRole('heading', { name: 'Sign in', exact: true })).toBeVisible();
    expect(downloads).toHaveLength(1);
  });

  test('falls back to the module script when the boot script is missing', async ({ page }) => {
    const downloads = trackDownloads(page);
    await page.route(/\/af-boot-[a-f0-9]+\.js$/, (route) => route.abort());
    await page.goto('/login');
    await expect(page.getByRole('heading', { name: 'Sign in', exact: true })).toBeVisible();
    expect(downloads).toHaveLength(1);
  });
});

test.describe('an error while the app downloads', () => {
  const loading = (page: Page) => page.getByRole('status').filter({ hasText: 'Loading AetherFlow' });
  const failed = (page: Page) => page.getByRole('alert').filter({ hasText: 'AetherFlow could not start' });
  const reject = (page: Page, stacks: string[]) => page.evaluate((stacks) => {
    for (const stack of stacks) {
      const reason = stack && { stack: stack.replace('{origin}', location.origin) };
      dispatchEvent(new PromiseRejectionEvent('unhandledrejection', { promise: Promise.resolve(), reason }));
    }
  }, stacks);

  test.beforeEach(async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false });
    await page.route(/\/af-web-app_bg-[a-f0-9]+\.wasm$/, () => {}); // Never answered.
    await page.goto('/login', { waitUntil: 'domcontentloaded' });
    await expect(loading(page)).toBeVisible();
  });

  test('is not reported when it belongs to a browser extension', async ({ page }) => {
    await page.route('**/injected.js', (route) => route.abort());
    await reject(page, ['f@moz-extension://fixture/content.js:1:1', '@webkit-masked-url://hidden/:1:1']);
    await page.evaluate(async () => {
      dispatchEvent(new ErrorEvent('error', { filename: 'chrome-extension://fixture/content.js' }));
      // Neither is the app's own script: one is no module, the other is blocked by the content policy.
      const injected = [['/injected.js', 'text/javascript'], ['https://extension.test/injected.js', 'module']];
      await Promise.all(injected.map(([src, type]) => new Promise((resolve) => {
        document.head.append(Object.assign(document.createElement('script'), { src, type, onerror: resolve }));
      })));
    });
    await expect(loading(page)).toBeVisible();
    await expect(failed(page)).toBeHidden();
  });

  for (const [name, stack] of [
    ['names no file', ''],
    ['passed through an extension', 'at fetch (chrome-extension://fixture/content.js:1:1)\nat {origin}/af-boot.js:1:1'],
  ]) {
    test(`is reported when it ${name}`, async ({ page }) => {
      await reject(page, [stack]);
      await expect(failed(page)).toBeVisible();
      await expect(loading(page)).toHaveCount(0);
    });
  }
});

test.describe('a page that closes before its next animation frame', () => {
  const closes: Record<string, (page: Page) => Promise<void>> = {
    'the service map': async (page) => {
      await page.goto('/');
      await expect(page.locator('.af-topology-canvas-wrap')).toBeAttached();
    },
    'the file editor': async (page) => {
      await page.route(/\/api\/v1\/auth\/mcbrowser\/policy/, answer({
        user_id: 1, scope: 'private', rules: [], permissions: { read: true, modify: true },
      }));
      await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, answer({
        path: '', entries: [{ name: 'notes.txt', path: 'notes.txt', kind: 'file', size: 5, modified: '2026-12-01T00:00:00Z' }],
      }));
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content\?/, answer({ path: 'notes.txt', content: 'hello', etag: '1' }));
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: /notes\.txt/ }).dispatchEvent('click');
      await expect(page.getByRole('dialog', { name: 'Code editor' }).getByText('notes.txt').first()).toBeAttached();
    },
  };
  for (const [name, open] of Object.entries(closes)) {
    test(`${name} does not crash`, async ({ page }) => {
      const server = await sessionServer(page, answer(alice));
      await page.addInitScript(() => {
        const target = window as Window & { heldFrames?: FrameRequestCallback[] };
        const held: FrameRequestCallback[] = target.heldFrames = [];
        window.requestAnimationFrame = (callback) => held.push(callback);
      });
      const crashes: string[] = [];
      page.on('pageerror', (error) => crashes.push(error.message));
      await open(page);
      server.set(badGateway);
      await page.evaluate(() => dispatchEvent(new StorageEvent('storage', { key: 'af_login_sync' })));
      await expect(page.locator('.af-shell')).toHaveCount(0);
      const frames = await page.evaluate(() => {
        const { heldFrames } = window as Window & { heldFrames?: FrameRequestCallback[] };
        for (const frame of heldFrames!) setTimeout(() => frame(performance.now()));
        return heldFrames!.length;
      });
      expect(frames).toBeGreaterThan(0);
      await expect(unreachable(page)).toBeVisible();
      expect(crashes).toEqual([]);
    });
  }
});

test.describe('crash page', () => {
  const crashed = (page: Page) => page.getByRole('heading', { name: 'Something went wrong' });

  /** Make the renderer's next `createElement` fail, which it unwraps. */
  async function breakRenderer(page: Page, failures: number) {
    await page.evaluate((failures) => {
      const create = Document.prototype.createElement;
      let left = failures;
      Document.prototype.createElement = function (this: Document, ...args: [string]) {
        if (left > 0) {
          left -= 1;
          throw new Error('fixture: element refused');
        }
        return create.apply(this, args);
      } as typeof create;
    }, failures);
  }

  function trackPanics(page: Page) {
    const panics: string[] = [];
    page.on('console', (message) => {
      if (message.type() === 'error' && message.text().includes('panicked at')) panics.push(message.text());
    });
    return panics;
  }

  test('a panic is logged and replaced by a page that can reload', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true });
    const panics = trackPanics(page);
    await page.goto('/');
    await expect(badge(page)).toHaveText('admin');
    await breakRenderer(page, 1);
    await page.keyboard.press('Control+k');
    await expect(crashed(page)).toBeVisible();
    await expect(page.locator('body > *')).toHaveCount(1);
    expect(panics[0]).toContain('fixture: element refused');
    const reload = page.getByRole('button', { name: 'Reload' });
    await expect(reload).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(badge(page)).toHaveText('admin');
    await expect(crashed(page)).toHaveCount(0);
  });

  test('the hook survives a document it cannot draw on', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true });
    const panics = trackPanics(page);
    await page.goto('/');
    await expect(badge(page)).toHaveText('admin');
    await breakRenderer(page, Number.POSITIVE_INFINITY);
    await page.keyboard.press('Control+k');
    await expect.poll(() => panics.length).toBeGreaterThan(0);
    // A panic inside the hook would be reported in these words instead.
    expect(panics.join('\n')).not.toContain('while processing panic');
    await expect(badge(page)).toHaveText('admin');
  });

  test('a panic in the background worker is logged and reported to the page', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false });
    const panics = trackPanics(page);
    await page.goto('/login');
    await expect(page.getByRole('heading', { name: 'Sign in', exact: true })).toBeVisible();
    const created = page.waitForEvent('worker');
    await page.evaluate(() => new Promise<void>((resolve) => {
      const url = document.querySelector<HTMLMetaElement>('meta[name="af-worker-url"]')!.content;
      const worker = new Worker(url, { type: 'module' });
      (window as Window & { fixtureWorker?: Worker }).fixtureWorker = worker;
      worker.addEventListener('message', () => resolve(), { once: true }); // "af-worker-ready"
    }));
    // The hashing code asserts that a slice has the length it asked for. Only
    // the job's own eight bytes are cut short; the bindings slice WASM memory.
    await (await created).evaluate(() => {
      const slice = Uint8Array.prototype.subarray;
      Uint8Array.prototype.subarray = function (this: Uint8Array, begin?: number, end?: number) {
        return this.buffer.byteLength === 8 ? new Uint8Array(0) : slice.call(this, begin, end);
      } as typeof slice;
    });
    const reported = await page.evaluate(() => new Promise<string>((resolve) => {
      const worker = (window as Window & { fixtureWorker?: Worker }).fixtureWorker!;
      worker.onerror = (event) => { event.preventDefault(); resolve(event.message); };
      const buffer = new Uint8Array(8).buffer;
      worker.postMessage({ id: 1, type: 'Sha256ChunkTransfer', buffer }, [buffer]);
    }));
    expect(reported).toMatch(/unreachable/i);
    await expect.poll(() => panics.length).toBe(1);
    expect(panics[0]).toContain('assertion `left == right` failed');
    await expect(page.getByRole('heading', { name: 'Something went wrong' })).toHaveCount(0);
  });
});
