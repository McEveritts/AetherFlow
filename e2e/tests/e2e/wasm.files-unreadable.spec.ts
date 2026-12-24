import { expect, test, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const notice = (page: Page) => page.getByTestId('unreadable-rows');

test.beforeEach(async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
});

test('McBrowser keeps the readable files of a folder and counts the others', async ({ page }) => {
  await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, route => route.fulfill({ json: {
    path: '',
    entries: [
      { name: 'notes.txt', path: 'notes.txt', kind: 'file', size: 12, modified: null },
      { name: 'no path', kind: 'file', size: 12, modified: null },
      { name: 'bad size', path: 'bad size', kind: 'file', size: 'large', modified: null },
    ],
  } }));
  await page.goto('/?tab=mcbrowser');
  await expect(notice(page)).toHaveText('2 entries could not be read and are not shown.');
  await expect(page.getByText('notes.txt', { exact: true }).first()).toBeVisible();
});

test('McBrowser reports a folder listing it cannot read instead of an empty folder', async ({ page }) => {
  await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, route => route.fulfill({
    json: { path: '', files: [] },
  }));
  await page.goto('/?tab=mcbrowser');
  await expect(page.getByText('Invalid API response: missing field `entries`').first()).toBeVisible();
  await expect(page.getByText('No matching entries', { exact: true })).toHaveCount(0);
});

test('File Share lists a file without a modification time and counts unreadable ones', async ({ page }) => {
  await page.route(/\/api\/v1\/auth\/fileshare(?:\?.*)?$/, route => route.fulfill({ json: [
    { name: 'undated.bin', size: 12, modTime: null, extension: '.bin', isDir: false },
    { size: 12, modTime: null, extension: '', isDir: false },
  ] }));
  await page.goto('/?tab=fileshare');
  await expect(page.getByRole('row').filter({ hasText: 'undated' })).toBeVisible();
  await expect(notice(page)).toHaveText('1 entry could not be read and is not shown.');
});
