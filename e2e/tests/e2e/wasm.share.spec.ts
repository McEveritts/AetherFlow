import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { reads, trackReads } from './support/readProbe';

const token = 'share-directory-fixture';
const endpoint = `/api/v1/public/mcbrowser/shares/${token}`;

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

function listing(path: string, filename = 'report.txt') {
  const entries = [{ name: filename, path: path ? `${path}/${filename}` : filename, is_directory: false, size: 12 }];
  if (!path) entries.push({ name: 'docs', path: 'docs', is_directory: true, size: 0 });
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

test('entering a shared folder disables old rows until the matching listing commits', async ({ page }) => {
  const started = deferred();
  const release = deferred();
  const downloads = await installShare(page, async (route, path) => {
    if (path === 'docs') {
      started.resolve();
      await release.promise;
    }
    await route.fulfill({ json: listing(path) });
  });
  try {
    await page.goto(`/share?token=${token}`);
    await expect(report(page)).toBeEnabled();
    await report(page).click();
    await expect(page.locator('pre')).toHaveText('Contents of report.txt');
    await docs(page).click();
    await started.promise;
    await expect(page.locator('main ul')).toHaveAttribute('aria-busy', 'true');
    // A queued click on a retained old DOM row cannot reinterpret its filename.
    await report(page).evaluate(button => (button as HTMLButtonElement).click());
    await expect(download(page)).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Preview', exact: true })).toHaveCount(0);
    await expect(page.locator('pre')).toHaveCount(0);
    await expect(report(page)).toBeDisabled();
    expect(downloads).toEqual(['report.txt']);
    release.resolve();
    await expect(report(page)).toBeEnabled();
    await report(page).click();
    await expect(page.locator('pre')).toHaveText('Contents of docs/report.txt');
    await expect(download(page)).toHaveAttribute('href', `${endpoint}/download?path=docs%2Freport.txt`);
    expect(downloads).toEqual(['report.txt', 'docs/report.txt']);
  } finally {
    release.resolve();
  }
});

test('Parent navigation invalidates the selected file while the root listing is delayed', async ({ page }) => {
  const started = deferred();
  const release = deferred();
  let rootReads = 0;
  const downloads = await installShare(page, async (route, path) => {
    if (!path && ++rootReads === 2) {
      started.resolve();
      await release.promise;
    }
    await route.fulfill({ json: listing(path) });
  });
  try {
    await page.goto(`/share?token=${token}`);
    await docs(page).click();
    await expect(report(page)).toBeEnabled();
    await report(page).click();
    await expect(page.locator('pre')).toHaveText('Contents of docs/report.txt');
    await parent(page).click();
    await started.promise;
    await report(page).evaluate(button => (button as HTMLButtonElement).click());
    await expect(download(page)).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Preview', exact: true })).toHaveCount(0);
    await expect(page.locator('pre')).toHaveCount(0);
    await expect(report(page)).toBeDisabled();
    expect(downloads).toEqual(['docs/report.txt']);
    release.resolve();
    await expect(report(page)).toBeEnabled();
    await report(page).click();
    await expect(page.locator('pre')).toHaveText('Contents of report.txt');
    expect(downloads).toEqual(['docs/report.txt', 'report.txt']);
  } finally {
    release.resolve();
  }
});

test('directory shares offer no file transfer before selection and after folder changes', async ({ page }) => {
  const downloads = await installShare(page, async (route, path) => {
    await route.fulfill({ json: listing(path) });
  });
  await page.goto(`/share?token=${token}`);
  await expect(report(page)).toBeEnabled();
  const preview = page.getByRole('button', { name: 'Preview', exact: true });
  await expect(preview).toHaveCount(0);
  await expect(download(page)).toHaveCount(0);
  await report(page).click();
  await expect(page.locator('pre')).toHaveText('Contents of report.txt');
  await expect(preview).toHaveCount(0);
  await expect(report(page)).toHaveAttribute('aria-current', 'true');
  await report(page).press('Enter');
  await docs(page).click();
  await expect(preview).toHaveCount(0);
  await expect(download(page)).toHaveCount(0);
  await expect(page.locator('pre')).toHaveCount(0);
  await expect(report(page)).toBeEnabled();
  expect(downloads).toEqual(['report.txt']);
  await report(page).click();
  await expect(download(page)).toHaveAttribute('href', `${endpoint}/download?path=docs%2Freport.txt`);
});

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

for (const outcome of ['success', 'error'] as const) {
  test(`a cancelled shared-folder ${outcome} cannot replace a newer visit to the same folder`, async ({ page }) => {
    const entriesPath = `${endpoint}/entries`;
    await trackReads(page, [entriesPath]);
    const started = deferred();
    const settled = deferred();
    const release = deferred();
    let docsReads = 0;
    await installShare(page, async (route, path) => {
      if (path === 'docs' && ++docsReads === 1) {
        started.resolve();
        await release.promise;
        await route.fulfill(outcome === 'error'
          ? { status: 410, json: { error: 'Expired old request' } }
          : { json: listing(path, 'obsolete.txt') }).catch(() => {});
        settled.resolve();
        return;
      }
      await route.fulfill({ json: listing(path, path ? 'café.txt' : 'report.txt') });
    });
    try {
      await page.goto(`/share?token=${token}`);
      await docs(page).click();
      await started.promise;
      await parent(page).click();
      await expect(docs(page)).toBeEnabled();
      await docs(page).click();
      const latest = page.getByRole('button', { name: 'File café.txt', exact: true });
      await expect(latest).toBeEnabled();
      const state = await reads(page, entriesPath);
      expect(state.maximum).toBe(1);
      expect(state.attempts.filter(attempt => attempt.url.endsWith('?path=docs')).map(attempt => attempt.outcome))
        .toEqual(['aborted', 'finished']);
      release.resolve();
      await settled.promise;
      await expect(latest).toBeEnabled();
      await expect(page.getByRole('alert')).toHaveCount(0);
      await expect(page.getByRole('button', { name: /obsolete\.txt/ })).toHaveCount(0);
      await latest.click();
      await expect(page.locator('pre')).toHaveText('Contents of docs/café.txt');
      await expect(download(page)).toHaveAttribute('href', `${endpoint}/download?path=docs%2Fcaf%C3%A9.txt`);
      await expect(download(page)).toHaveAttribute('download', 'café.txt');
    } finally {
      release.resolve();
    }
  });
}

test('a failed current shared-directory listing can be retried without reviving stale rows', async ({ page }) => {
  let docsReads = 0;
  await installShare(page, async (route, path) => {
    if (path === 'docs' && ++docsReads === 1) {
      await route.fulfill({ status: 404, json: { error: 'Unavailable directory' } });
      return;
    }
    await route.fulfill({ json: listing(path) });
  });
  await page.goto(`/share?token=${token}`);
  await docs(page).click();
  await expect(page.getByRole('alert')).toHaveText('This shared link has expired or is no longer available.');
  await expect(page.locator('main ul')).toHaveAttribute('aria-busy', 'false');
  await expect(report(page)).toBeDisabled();
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(report(page)).toBeEnabled();
  await expect(page.getByRole('alert')).toHaveCount(0);
  await report(page).click();
  await expect(page.locator('pre')).toHaveText('Contents of docs/report.txt');
});

for (const pending of ['metadata', 'listing'] as const) {
  test(`same-document share token change cancels pending ${pending}`, async ({ page }) => {
    const oldPath = pending === 'metadata' ? endpoint : `${endpoint}/entries`;
    const otherToken = 'another-share-fixture';
    const otherEndpoint = `/api/v1/public/mcbrowser/shares/${otherToken}`;
    const started = deferred();
    const release = deferred();
    await trackReads(page, [oldPath]);
    await installShare(page, route => route.fulfill({ json: listing('') }));
    await page.route(`**${oldPath}${pending === 'listing' ? '?*' : ''}`, async route => {
      started.resolve();
      await release.promise;
      await route.fulfill({ json: {} }).catch(() => {});
    });
    await page.route(`**${otherEndpoint}`, route => route.fulfill({ json: { name: 'Another share' } }));
    try {
      await page.goto(`/share?token=${token}`);
      await started.promise;
      await page.evaluate(otherToken => {
        const current = location.href;
        history.replaceState(null, '', `/share?token=${otherToken}`);
        history.pushState(null, '', current);
        history.back();
      }, otherToken);
      await expect(page.getByText('Another share', { exact: true })).toBeVisible();
      await expect.poll(async () => (await reads(page, oldPath)).attempts.map(attempt => attempt.outcome))
        .toEqual(['aborted']);
      await expect(page.getByRole('alert')).toHaveCount(0);
    } finally {
      release.resolve();
    }
  });
}

test('retrying a public preview loads the selected file once and announces an empty file', async ({ page }) => {
  await installShare(page, async (route, path) => route.fulfill({ json: listing(path) }));
  let attempts = 0;
  await page.route(`**${endpoint}/download?*`, async route => {
    expect(new URL(route.request().url()).searchParams.get('path')).toBe('report.txt');
    attempts += 1;
    await route.fulfill({ status: attempts === 1 ? 503 : 200, contentType: 'text/plain', body: '' });
  });
  await page.goto(`/share?token=${token}`);
  await report(page).press('Enter');
  const retry = page.getByRole('button', { name: 'Retry preview', exact: true });
  await expect(page.getByRole('alert')).toContainText('503');
  await expect(page.getByRole('button', { name: 'Preview', exact: true })).toHaveCount(0);
  await retry.press('Enter');
  await expect(page.getByRole('status')).toHaveText('This file is empty.');
  await expect(retry).toHaveCount(0);
  await expect(download(page)).toBeVisible();
  expect(attempts).toBe(2);
});

test('a direct file share offers one preview and focuses the result', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: false });
  let reads = 0;
  await page.route(`**${endpoint}**`, async route => {
    if (new URL(route.request().url()).pathname.endsWith('/download')) {
      reads += 1;
      await route.fulfill({ contentType: 'text/plain', body: 'Public notes' });
    } else {
      await route.fulfill({ json: { name: 'notes.txt', is_directory: false, allow_download: true } });
    }
  });
  await page.goto(`/share?token=${token}`);
  const preview = page.getByRole('button', { name: 'Preview', exact: true });
  await expect(preview).toBeEnabled();
  expect(reads).toBe(0);
  await preview.press('Enter');
  const result = page.getByRole('region', { name: 'Preview', exact: true });
  await expect(result).toContainText('Public notes');
  await expect(result).toBeFocused();
  await expect(preview).toHaveCount(0);
  await expect(download(page)).toBeEnabled();
  expect(reads).toBe(1);
});

test('local storage opens folders first and restores keyboard focus after a named deletion is cancelled', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  const mutations: string[] = [];
  await page.route('**/api/v1/admin/fileshare/**', async route => {
    mutations.push(route.request().url());
    await route.fulfill({ json: {} });
  });
  await page.route(/\/api\/v1\/auth\/fileshare(?:\?|$)/, async route => {
    const path = new URL(route.request().url()).searchParams.get('path');
    await route.fulfill({ json: {
      files: path === '/' ? [{ name: 'Movies', isDir: true }] : mutations.length ? [] : [{ name: 'notes.txt', size: 24 }],
    } });
  });
  await page.goto('/?tab=fileshare');
  const folder = page.getByRole('button', { name: 'Movies', exact: true });
  await expect(folder).toBeVisible();
  const dock = await page.locator('.af-mobile-dock').boundingBox();
  const first = await folder.boundingBox();
  expect(first!.y + first!.height).toBeLessThanOrEqual(dock!.y);
  await expect(page.getByRole('button', { name: 'Upload file', exact: true })).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Browse local files', exact: true })).toHaveCount(0);
  await expect(page.getByRole('heading', { name: 'Used capacity' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Delete folder' })).toHaveCount(0);

  for (const [name, kind, path] of [['Movies', 'folder', '/Movies'], ['notes.txt', 'file', '/Movies/notes.txt']]) {
    if (kind === 'file') {
      await folder.press('Enter');
      await expect(page.getByLabel('Current directory', { exact: true })).toHaveValue('/Movies');
      await expect(page.getByRole('link', { name: 'Download notes.txt', exact: true })).toBeVisible();
    }
    const menu = page.getByRole('button', { name: `More actions for ${name}`, exact: true });
    await menu.press('Enter');
    await page.keyboard.press('Tab');
    const action = page.getByRole('button', { name: `Delete ${kind}`, exact: true });
    await expect(action).toBeFocused();
    await page.keyboard.press('Enter');
    const dialog = page.getByRole('dialog', { name: `Delete ${kind} “${name}”?`, exact: true });
    await expect(dialog).toContainText(`Permanently delete ${path} from this server?`);
    const cancel = dialog.getByRole('button', { name: 'Cancel', exact: true });
    await expect(cancel).toBeFocused();
    await page.keyboard.press('Tab');
    await expect(dialog.getByRole('button', { name: `Delete ${kind}`, exact: true })).toBeFocused();
    await page.keyboard.press('Shift+Tab');
    await page.keyboard.press('Enter');
    await expect(dialog).toHaveCount(0);
    await expect(menu).toBeFocused();
  }
  expect(mutations).toEqual([]);
  await page.getByRole('button', { name: 'More actions for notes.txt' }).click();
  await page.getByRole('button', { name: 'Delete file', exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Delete file', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'This directory is empty' })).toBeVisible();
  await expect(page.getByLabel('Current directory', { exact: true })).toBeFocused();
  expect(mutations.map(url => new URL(url).pathname)).toEqual(['/api/v1/admin/fileshare/notes.txt']);
  expect(new URL(mutations[0]).searchParams.get('path')).toBe('/Movies');
});

test('revoking a share names the path and action and returns focus to its menu on Escape', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await page.route('**/api/v1/auth/mcbrowser/shares', route => route.fulfill({ json: {
    shares: [{ id: 'shared-report', path: 'docs/report.txt', allow_download: true }],
  } }));
  await page.goto('/?tab=fileshare');
  await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
  const menu = page.getByRole('button', { name: 'More actions for docs/report.txt', exact: true });
  await menu.click();
  await page.getByRole('button', { name: 'Revoke share', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Revoke public share', exact: true });
  await expect(dialog).toContainText('docs/report.txt');
  await expect(dialog.getByRole('button', { name: 'Revoke share', exact: true })).toBeEnabled();
  await expect(dialog.getByRole('button', { name: 'Cancel', exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(menu).toBeFocused();
});
