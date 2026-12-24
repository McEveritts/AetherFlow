import { expect, test, type Page } from '@playwright/test';
import { installAetherFlowMocks, installMarketplaceMock } from './support/mockAetherFlow';

/** Playwright keeps every page visible, so the page is told that its tab was changed. */
async function setHidden(page: Page, hidden: boolean): Promise<void> {
  await page.evaluate((value) => {
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
    Object.defineProperty(document, 'visibilityState', {
      configurable: true,
      get: () => (value ? 'hidden' : 'visible'),
    });
    document.dispatchEvent(new Event('visibilitychange'));
  }, hidden);
}

test('a background tab asks for nothing and catches up as soon as it is shown', async ({ page }) => {
  const polled = [
    // The status line, polled every 5 s because the mocked page has no live connection.
    '/api/v1/auth/system/metrics',
    '/api/v1/auth/services',
    // The badges and the Inbox itself.
    '/api/v1/auth/notifications',
    '/api/v1/admin/actions/pending',
  ];
  let requests = new Set<string>();
  page.on('request', (request) => {
    const { pathname } = new URL(request.url());
    if (pathname.startsWith('/api/')) requests.add(pathname);
  });
  await page.clock.install();
  await installAetherFlowMocks(page, { authenticated: true });
  await page.goto('/?tab=inbox');
  await expect(page.getByRole('heading', { name: 'Approval Inbox', exact: true })).toBeVisible();

  const expectPolled = () => expect.poll(() => polled.filter((path) => !requests.has(path))).toEqual([]);
  await expectPolled();
  requests = new Set();
  await page.clock.runFor(60_000);
  await expectPolled();

  await setHidden(page, true);
  await page.waitForTimeout(250);
  requests = new Set();
  await page.clock.runFor(5 * 60_000);
  await page.waitForTimeout(250);
  expect([...requests]).toEqual([]);

  // The next regular round is at least 10 s away, so only the return can cause these.
  await setHidden(page, false);
  await expectPolled();
});

test('a background tab follows a running job to its end', async ({ page }) => {
  await page.clock.install();
  await installAetherFlowMocks(page, { authenticated: true });
  const market = await installMarketplaceMock(page);
  await page.goto('/?tab=marketplace');
  await page.getByRole('article', { name: 'Bazarr application', exact: true })
    .getByRole('button', { name: 'Install', exact: true }).click();
  const toasts = page.locator('.af-toasts');
  await expect(toasts.getByText('Installation started for bazarr', { exact: true })).toBeVisible();

  await setHidden(page, true);
  const before = market.progressPolls.length;
  await expect.poll(async () => {
    await page.clock.runFor(2_000);
    return market.progressPolls.length;
  }).toBeGreaterThan(before + 2);
  await market.finish('bazarr');
  await page.clock.runFor(2_000);
  await expect(toasts.getByText('Operation completed for bazarr', { exact: true })).toBeVisible();
});
