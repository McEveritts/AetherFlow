import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { chooseDeviceLanguage } from './support/settings';

type Identity = 'alice' | 'bob';
type AuthSignal = 'storage' | 'broadcast';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>((done) => { resolve = done; });
  return { promise, resolve };
}

async function json(route: Route, value: unknown, status = 200) {
  await route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(value) });
}

async function requestCookie(page: Page, route: Route): Promise<string> {
  const header = (await route.request().allHeaders()).cookie;
  if (header !== undefined) return header;
  // WebKit's interception protocol can omit cookies. The fixture's identity
  // comes from the same context cookie jar; live cases use the real session API.
  return (await page.context().cookies(route.request().url()))
    .map(cookie => `${cookie.name}=${cookie.value}`).join('; ');
}

async function setIdentity(page: Page, origin: string, identity: Identity) {
  await page.context().addCookies([{ name: 'session', value: identity, url: origin }]);
}

async function sessionFixture(page: Page, origin: string) {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await setIdentity(page, origin, 'alice');
  const started = deferred();
  const release = deferred();
  let holdBob = false;
  await page.route('**/api/v1/auth/session', async (route) => {
    const cookie = await requestCookie(page, route);
    const identity: Identity = /(?:^|;\s*)session=bob(?:;|$)/.test(cookie) ? 'bob' : 'alice';
    if (holdBob && identity === 'bob') {
      started.resolve();
      await release.promise;
    }
    await json(route, {
      id: identity === 'alice' ? 1 : 2,
      username: identity,
      email: `${identity}@example.com`,
      role: identity === 'alice' ? 'admin' : 'user',
    }).catch(() => {}); // An auth epoch change may abort a held request.
  });
  return { started, release, holdBob: () => { holdBob = true; } };
}

async function installBrowserMocks(page: Page) {
  await page.route('**/api/v1/auth/mcbrowser/entries?*', (route) => json(route, { path: '', entries: [] }));
  await page.route('**/api/v1/auth/mcbrowser/policy', (route) => json(route, {
    scope: 'private', permissions: { read: true, create: true, modify: true }, rules: [],
  }));
  await page.route('**/api/v1/auth/mcbrowser/usage', (route) => json(route, { used_bytes: 0, quota_bytes: 0 }));
}

async function signalFromAnotherTab(page: Page, origin: string, kind: AuthSignal) {
  const sender = await page.context().newPage();
  try {
    // Use an HTML document so every engine shares the normal first-party
    // storage partition with the application page.
    await sender.goto(`${origin}/login`);
    await sender.evaluate((kind) => {
      if (kind === 'storage') {
        localStorage.setItem('af_login_sync', `${Date.now()}-${Math.random()}`);
      } else {
        const channel = new BroadcastChannel('aetherflow-auth');
        channel.postMessage({ type: 'login' });
        channel.close();
      }
    }, kind);
  } finally {
    await sender.close();
  }
}

async function browserTurns(page: Page) {
  await page.evaluate(() => new Promise<void>((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()));
  }));
}

for (const kind of ['storage', 'broadcast'] as const) {
  test(`invalidates a private draft immediately on ${kind} while the new session is held`, async ({ page, baseURL }) => {
    const origin = new URL(baseURL!).origin;
    const session = await sessionFixture(page, origin);
    await installBrowserMocks(page);
    const mutations: string[] = [];
    const pageErrors: string[] = [];
    page.on('pageerror', (error) => pageErrors.push(error.message));
    await page.route('**/api/v1/auth/mcbrowser/file', async (route) => {
      mutations.push(await requestCookie(page, route));
      await json(route, { ok: true });
    });

    await page.goto('/?tab=mcbrowser');
    await page.getByRole('button', { name: 'Toggle theme' }).click();
    await chooseDeviceLanguage(page, 'dk');
    await expect(page.locator('html')).toHaveAttribute('lang', 'da');
    const theme = await page.locator('html').getAttribute('data-theme');
    const savedTheme = await page.evaluate(() => localStorage.getItem('aetherflow-theme'));
    await page.getByRole('button', { name: 'Mappeværktøjer', exact: true }).click();
    await page.getByRole('button', { name: 'Ny tom fil' }).click();
    const dialog = page.getByRole('dialog', { name: 'Filhandling' });
    await dialog.getByLabel('Nyt filnavn').fill('alice-draft.txt');
    const oldForm = await dialog.locator('form').elementHandle();
    expect(oldForm).not.toBeNull();

    // This listener runs after the app's storage listener, in the very same
    // browser event, before Leptos can remove the old form from the DOM.
    if (kind === 'storage') {
      await oldForm!.evaluate((form) => {
        window.addEventListener('storage', (event) => {
          if (event.key === 'af_login_sync') {
            (window as Window & { __afSuspendedSynchronously?: boolean }).__afSuspendedSynchronously =
              Boolean(form.closest('dialog')?.hasAttribute('inert') && form.closest('.af-shell')?.hasAttribute('inert'));
            form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
          }
        }, { once: true });
      });
    }
    session.holdBob();
    await setIdentity(page, origin, 'bob');
    try {
      await signalFromAnotherTab(page, origin, kind);
      await session.started.promise;
      if (kind === 'storage') {
        expect(await page.evaluate(() =>
          (window as Window & { __afSuspendedSynchronously?: boolean }).__afSuspendedSynchronously,
        )).toBe(true);
      }
      await expect.poll(() => oldForm!.evaluate((form) => form.isConnected)).toBe(false);
      expect(await page.locator('input').evaluateAll((inputs) =>
        inputs.some((input) => (input as HTMLInputElement).value === 'alice-draft.txt'),
      )).toBe(false);
      await oldForm!.evaluate((form) => form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true })));
      await browserTurns(page);
      expect(mutations).toEqual([]);
    } finally {
      session.release.resolve();
    }
    await expect(page.locator('.af-user-badge')).toHaveText('bob');
    await expect(page.locator('html')).toHaveAttribute('lang', 'da');
    if (theme !== null) await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    expect(await page.evaluate(() => localStorage.getItem('aetherflow-theme'))).toBe(savedTheme);
    expect(await page.evaluate(() => localStorage.getItem('aetherflow-language'))).toBe('dk');
    await browserTurns(page);
    expect(mutations).toEqual([]);
    expect(pageErrors).toEqual([]);
  });
}

const quotaRows = [
  { user_id: 3, username: 'tenant-a', quota_bytes: 100, used_bytes: 10 },
  { user_id: 5, username: 'tenant-b', quota_bytes: 100, used_bytes: 20 },
];

async function installQuotaMocks(page: Page) {
  await page.route('**/api/v1/admin/quotas', (route) => json(route, { quotas: quotaRows }));
  await page.goto('/?tab=quotas');
  await expect(page.getByText('tenant-a · #3')).toBeVisible();
}

test('quota batch stops after account change while the first refresh is held', async ({ page, baseURL }) => {
  const origin = new URL(baseURL!).origin;
  await sessionFixture(page, origin);
  const started = deferred();
  const release = deferred();
  const firstSettled = deferred();
  const refreshes: string[] = [];
  const cookies: string[] = [];
  await page.route(/\/api\/v1\/admin\/quotas\/\d+\/refresh$/, async (route) => {
    refreshes.push(new URL(route.request().url()).pathname);
    cookies.push(await requestCookie(page, route));
    if (refreshes.length === 1) {
      started.resolve();
      await release.promise;
      await json(route, { ok: true }).catch(() => {});
      firstSettled.resolve();
      return;
    }
    await json(route, { ok: true }).catch(() => {});
  });
  await installQuotaMocks(page);
  await page.getByRole('button', { name: 'Sync / reconcile quotas' }).click();
  await started.promise;
  try {
    await setIdentity(page, origin, 'bob');
    await signalFromAnotherTab(page, origin, 'storage');
    await expect(page.locator('.af-user-badge')).toHaveText('bob');
  } finally {
    release.resolve();
  }
  await firstSettled.promise;
  await browserTurns(page);
  expect(refreshes).toEqual(['/api/v1/admin/quotas/3/refresh']);
  expect(cookies[0]).toMatch(/(?:^|;\s*)session=alice(?:;|$)/);
  await expect(page.getByText('Quota reconciliation completed')).toHaveCount(0);
});

test('SESSION_CHANGED terminates the quota batch without a success notification', async ({ page, baseURL }) => {
  await sessionFixture(page, new URL(baseURL!).origin);
  const refreshes: string[] = [];
  await page.route(/\/api\/v1\/admin\/quotas\/\d+\/refresh$/, async (route) => {
    refreshes.push(new URL(route.request().url()).pathname);
    await json(route, { code: 'SESSION_CHANGED', message: 'Session changed' }, 409);
  });
  await installQuotaMocks(page);
  await page.getByRole('button', { name: 'Sync / reconcile quotas' }).click();
  await expect.poll(() => refreshes.length).toBe(1);
  await expect(page.getByRole('button', { name: 'Sync / reconcile quotas' })).toBeEnabled();
  await browserTurns(page);
  expect(refreshes).toEqual(['/api/v1/admin/quotas/3/refresh']);
  await expect(page.getByText('Quota reconciliation completed')).toHaveCount(0);
});

/** A signed-in page whose session is valid (200), ended (401) or cut off by an outage (502). */
async function agingSession(page: Page) {
  await page.clock.install();
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const server = { session: 200, checks: 0, refreshes: 0, uses: 0 };
  await page.route('**/api/v1/auth/session', async (route) => {
    server.checks += 1;
    await json(route, { id: 1, username: 'alice', role: 'admin' }, server.session);
  });
  await page.route('**/api/v1/auth/refresh', async (route) => {
    server.refreshes += 1;
    await json(route, { status: 'success' }, server.session);
  });
  await page.route('**/api/v1/auth/sessions/activity', async (route) => {
    server.uses += 1;
    // In an outage the access token has run out too, so a report needs the refresh.
    await route.fulfill({ status: server.session === 200 ? 204 : 401 });
  });
  return server;
}

const unreachable = (page: Page) => page.getByRole('alert').filter({ hasText: "Can't reach the server" });

test('an open tab refreshes its session but only a person counts as use', async ({ page }) => {
  const server = await agingSession(page);
  await page.goto('/');
  await expect.poll(() => server.uses).toBe(1); // Opening the page.

  await page.clock.fastForward('10:01');
  await expect.poll(() => server.refreshes).toBeGreaterThan(0);
  expect(server.uses).toBe(1);

  await page.keyboard.press('Shift');
  await expect.poll(() => server.uses).toBe(2);
  await page.keyboard.press('Shift');
  await browserTurns(page);
  expect(server.uses).toBe(2);

  // Without an answer a report is repeated after 15 seconds and signs nobody out.
  server.session = 502;
  await page.clock.fastForward('05:01');
  await page.keyboard.press('Shift');
  await expect.poll(() => server.uses).toBe(3);
  await page.clock.fastForward('00:05');
  await page.keyboard.press('Shift');
  await browserTurns(page);
  expect(server.uses).toBe(3);
  await page.clock.fastForward('00:15');
  await expect.poll(async () => {
    await page.keyboard.press('Shift');
    return server.uses;
  }).toBe(4);
  await expect(page.locator('.af-user-badge')).toHaveText('alice');

  // A page that waited out a long outage was not used in the meantime.
  await page.goto('/');
  await expect(unreachable(page)).toBeVisible();
  await page.clock.fastForward('05:01');
  server.session = 200;
  await page.clock.fastForward('01:00');
  await expect(page.locator('.af-user-badge')).toHaveText('alice');
  await browserTurns(page);
  expect(server.uses).toBe(4);
});

test('an ended session opens the sign-in page, also when it ends during an outage', async ({ page }) => {
  const server = await agingSession(page);
  const signIn = page.getByRole('heading', { name: 'Sign in', exact: true });
  await page.goto('/');
  await expect.poll(() => server.uses).toBe(1);
  server.session = 401;
  await page.clock.fastForward('10:01'); // Nobody touches the tab.
  await expect(signIn).toBeVisible();

  // It ends seconds after the page opened, so a request is refused at once.
  server.session = 200;
  await page.goto('/');
  await expect(page.locator('.af-user-badge')).toHaveText('alice');
  await expect.poll(() => server.uses).toBe(2);
  server.session = 401;
  server.checks = 0;
  await page.evaluate(() => dispatchEvent(new CustomEvent('af:session-expired')));
  await expect(signIn).toBeVisible();
  expect(server.checks).toBe(1);

  server.session = 200;
  await page.goto('/');
  await expect.poll(() => server.uses).toBe(3);
  server.session = 502;
  await page.evaluate(() => dispatchEvent(new StorageEvent('storage', { key: 'af_login_sync' })));
  await expect(unreachable(page)).toBeVisible();
  // The tab still holds the account, but may not speak for it until it is confirmed.
  await page.clock.fastForward('05:01');
  await page.keyboard.press('Shift');
  await browserTurns(page);
  expect(server.uses).toBe(3);
  await expect(unreachable(page)).toBeVisible();

  server.session = 401;
  await page.clock.fastForward('01:00');
  await expect(signIn).toBeVisible();
  await expect(page).toHaveURL(/\/login\?returnTo=/);
  await expect(unreachable(page)).toHaveCount(0);
});

test('signed-out tabs do not keep telling each other', async ({ context, baseURL }) => {
  let checks = 0;
  const tabs = [await context.newPage(), await context.newPage()];
  for (const tab of tabs) {
    await installAetherFlowMocks(tab, { authenticated: false, setupRequired: false });
    await tab.route('**/api/v1/auth/refresh', (route) => json(route, { code: 'UNAUTHORIZED' }, 401));
    await tab.route('**/api/v1/auth/session', async (route) => {
      checks += 1;
      await json(route, { code: 'UNAUTHORIZED' }, 401);
    });
    await tab.goto('/login');
    await tab.locator('input[type="password"]').waitFor();
  }
  checks = 0;
  await signalFromAnotherTab(tabs[0], new URL(baseURL!).origin, 'storage');
  await expect.poll(() => checks).toBeGreaterThanOrEqual(tabs.length);
  await tabs[0].waitForTimeout(1_000);
  expect(checks).toBe(tabs.length);
});
