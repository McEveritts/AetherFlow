import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) => route.fulfill({
  status, contentType: 'application/json', body: JSON.stringify(value),
});

async function historyFixture(page: Page) {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  const queries: Array<{ params: URLSearchParams; snapshot: string }> = [];
  let sequence = 0;
  await page.route('**/api/v1/auth/streaming/history?*', async route => {
    const params = new URL(route.request().url()).searchParams;
    const provider = (params.get('provider') ?? 'all').toLowerCase();
    const media = (params.get('mediaType') ?? 'all').toLowerCase();
    // Match the packaged API's filter contract instead of accepting arbitrary values.
    if (!['all', 'jellyfin', 'emby'].includes(provider)
      || !['all', 'movie', 'episode', 'audio', 'video', 'unknown'].includes(media)) {
      return json(route, { message: 'invalid_history_query' }, 400);
    }
    const number = ++sequence;
    const snapshot = `snapshot-${number}`;
    queries.push({ params, snapshot });
    await json(route, {
      scope: { snapshotToken: snapshot, asOf: '2026-11-17T00:00:00Z', expiresAt: '2026-11-18T00:00:00Z' },
      counts: { matchingRecords: 2, availableRecords: 2, confirmedPlays: 2, watchTimeSecs: 7200, undatedRecords: 0 },
      items: [{ id: number, provider: 'jellyfin', serverId: 'server-a', userId: 'user-a', userName: 'Viewer', itemId: 'item-a', itemName: `History record ${number}` }],
      nextCursor: `cursor-${number}`,
    });
  });
  await page.route(/\/api\/v1\/auth\/streaming\/(patterns|drilldown)\?.*/, route => {
    if (new URL(route.request().url()).pathname.endsWith('/patterns')) {
      return json(route, { activity: { timeseries: [] }, concurrency: { buckets: [] } });
    }
    return json(route, { cohortDistinctPlays: 2, cohortDistinctUsers: 1, cohortDistinctItems: 2 });
  });
  return { queries };
}

async function openHistory(page: Page) {
  await page.goto('/?tab=streaming');
  await page.getByRole('tab', { name: 'History', exact: true }).click();
  await expect(historyGrid(page).getByText('History record 1', { exact: true })).toBeVisible();
}

function historyGrid(page: Page) {
  return page.getByRole('grid', { name: 'Canonical playback history; worker-backed page search', exact: true });
}

function csvButton(page: Page) {
  return page.getByRole('button', { name: 'Export CSV · all matches' });
}

async function settleBrowserTasks(page: Page) {
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
}

test('does not download a held CSV blob after the session changes', async ({ page }) => {
  const fixture = await historyFixture(page);
  let identity = 1;
  let sessionReads = 0;
  await page.route('**/api/v1/auth/session', route => {
    sessionReads++;
    return json(route, { id: identity, username: identity === 1 ? 'alice' : 'bob', role: 'admin' });
  });
  await page.route('**/api/v1/auth/streaming/history/export?*', route => route.fulfill({
    status: 200, contentType: 'text/csv', body: 'title\nAlice private data\n',
  }));
  await page.addInitScript(() => {
    const target = window as Window & {
      releaseHistoryBlob?: () => void;
      historyBlobResolved?: boolean;
      historyDownloads?: number;
    };
    target.historyDownloads = 0;
    const click = HTMLElement.prototype.click;
    HTMLElement.prototype.click = function () {
      if (this instanceof HTMLAnchorElement && this.hasAttribute('download')) target.historyDownloads!++;
      click.call(this);
    };
    const blob = Response.prototype.blob;
    Response.prototype.blob = function () {
      if (!this.url.includes('/streaming/history/export?')) return blob.call(this);
      // Finish the real body read before holding delivery. The live body suite
      // covers aborting an incomplete transfer; this case keeps exercising the
      // ownership check for data already buffered before an account change.
      return blob.call(this).then(value => new Promise<Blob>(resolve => {
          target.releaseHistoryBlob = () => {
            resolve(value);
            target.historyBlobResolved = true;
          };
      }));
    };
  });
  await openHistory(page);
  await csvButton(page).click();
  await expect.poll(() => page.evaluate(() => typeof (window as Window & { releaseHistoryBlob?: () => void }).releaseHistoryBlob)).toBe('function');
  const previousReads = sessionReads;
  const previousQueries = fixture.queries.length;
  identity = 2;
  await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'af_login_sync' })));
  await expect.poll(() => sessionReads).toBeGreaterThan(previousReads);
  await page.getByRole('tab', { name: 'History', exact: true }).click();
  await expect.poll(() => fixture.queries.length).toBeGreaterThan(previousQueries);
  await expect(csvButton(page)).toBeEnabled();
  await page.evaluate(() => (window as Window & { releaseHistoryBlob?: () => void }).releaseHistoryBlob!());
  await expect.poll(() => page.evaluate(() => (window as Window & { historyBlobResolved?: boolean }).historyBlobResolved)).toBe(true);
  await settleBrowserTasks(page);
  expect(await page.evaluate(() => (window as Window & { historyDownloads?: number }).historyDownloads)).toBe(0);
  await expect(csvButton(page)).toBeEnabled();
  await expect(page.getByText('History snapshot expired or changed. Restart from page one before exporting.')).toHaveCount(0);
});
