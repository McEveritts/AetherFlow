import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const token = 'share-directory-fixture';
const endpoint = `/api/v1/public/mcbrowser/shares/${token}`;

function listing(path: string, filename = 'report.txt') {
  const entries = [{ name: filename, path: path ? `${path}/${filename}` : filename, kind: 'file', size: 12 }];
  if (!path) entries.push({ name: 'docs', path: 'docs', kind: 'directory', size: 0 });
  return { path, entries };
}

async function installShare(page: Page, entries: (route: Route, path: string) => Promise<void>, allowDownload = true) {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: false });
  const downloads: string[] = [];
  await page.route(`**${endpoint}**`, async route => {
    const url = new URL(route.request().url());
    const path = url.searchParams.get('path') ?? '';
    if (url.pathname.endsWith('/entries')) {
      await entries(route, path);
    } else if (url.pathname.endsWith('/download')) {
      downloads.push(path);
      await route.fulfill({ contentType: 'text/plain', body: `Contents of ${path}` });
    } else {
      await route.fulfill({ json: {
        name: 'Shared documents', is_directory: true, allow_download: allowDownload, password_required: false,
      } });
    }
  });
  return downloads;
}

const report = (page: Page) => page.getByRole('button', { name: 'File report.txt', exact: true });
const docs = (page: Page) => page.getByRole('button', { name: 'Directory docs', exact: true });
const parent = (page: Page) => page.getByRole('button', { name: '↑ Parent', exact: true });
const download = (page: Page) => page.getByRole('link', { name: 'Download', exact: true });

test('browsing-only directory shares retain folder browsing without download or preview requests', async ({ page }) => {
  const downloads = await installShare(page, async (route, path) => {
    await route.fulfill({ json: listing(path) });
  }, false);
  await page.goto(`/share?token=${token}`);
  await expect(report(page)).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Preview', exact: true })).toHaveCount(0);
  await expect(download(page)).toHaveCount(0);
  await docs(page).click();
  await expect(parent(page)).toBeEnabled();
  await expect(report(page)).toBeDisabled();
  // Programmatic activation of a disabled file row must remain inert too.
  await report(page).evaluate(button => (button as HTMLButtonElement).click());
  await parent(page).click();
  await expect(docs(page)).toBeEnabled();
  expect(downloads).toEqual([]);
});


test('a shared folder keeps its readable entries and counts the ones it cannot show', async ({ page }) => {
  await installShare(page, async (route, path) => {
    const { entries } = listing(path);
    await route.fulfill({ json: { path, entries: [{ name: 'no path' }, ...entries] } });
  });
  await page.goto(`/share?token=${token}`);
  await expect(page.getByText('1 entry could not be read and is not shown.', { exact: true })).toBeVisible();
  await expect(report(page)).toBeEnabled();
  await expect(docs(page)).toBeEnabled();
});
