import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) => route.fulfill({
  status, contentType: 'application/json', body: JSON.stringify(value),
});

async function settings(page: Page, tab: 'Backups & restore' | 'Security & 2FA') {
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: tab, exact: true }).click();
}

test.describe('WASM restored workflows', () => {

  test('uploads and removes a self-scoped raster avatar and refreshes the session without losing an email draft', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let avatar = '/existing-avatar.png';
    let accountId = 1;
    let sessionReads = 0;
    const writes: Array<{ method: string; avatar?: string }> = [];
    await page.route('**/api/v1/auth/session', route => {
      sessionReads++;
      return json(route, { id: accountId, username: accountId === 1 ? 'admin' : 'other-user', role: 'admin', email: 'admin@example.com', avatar_url: avatar });
    });
    await page.route('**/api/v1/auth/profile/avatar', async route => {
      if (route.request().method() === 'PUT') {
        const body = route.request().postDataJSON() as { avatar: string };
        writes.push({ method: 'PUT', avatar: body.avatar });
        avatar = body.avatar;
      } else {
        writes.push({ method: route.request().method() });
        avatar = '';
      }
      await json(route, { status: 'success', avatar_url: avatar });
    });
    await settings(page, 'Security & 2FA');
    const image = page.getByRole('img', { name: 'Profile avatar' });
    await expect(image).toHaveAttribute('src', '/existing-avatar.png');
    const email = page.getByLabel('Email address');
    await email.fill('draft@example.com');
    const input = page.getByLabel('Upload avatar');
    await input.setInputFiles({ name: 'unsafe.svg', mimeType: 'image/svg+xml', buffer: Buffer.from('<svg/>') });
    await expect(page.getByText('Choose a PNG, JPEG, WEBP, or GIF image.')).toBeVisible();
    expect(writes).toHaveLength(0);
    await input.setInputFiles({ name: 'too-large.png', mimeType: 'image/png', buffer: Buffer.alloc(2 * 1024 * 1024) });
    await expect(page.getByText('Avatar encoded size must not exceed 2 MiB.')).toBeVisible();
    expect(writes).toHaveLength(0);
    const pixel = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==', 'base64');
    const beforeUpload = sessionReads;
    await input.setInputFiles({ name: 'avatar.png', mimeType: 'image/png', buffer: pixel });
    await expect.poll(() => sessionReads).toBeGreaterThan(beforeUpload);
    await expect(image).toHaveAttribute('src', `data:image/png;base64,${pixel.toString('base64')}`);
    await expect(email).toHaveValue('draft@example.com');
    expect(writes[0]).toEqual({ method: 'PUT', avatar: `data:image/png;base64,${pixel.toString('base64')}` });
    const beforeRemoval = sessionReads;
    await page.getByRole('button', { name: 'Remove avatar' }).click();
    await expect.poll(() => sessionReads).toBeGreaterThan(beforeRemoval);
    await expect(page.getByRole('button', { name: 'Remove avatar' })).toBeDisabled();
    await expect(email).toHaveValue('draft@example.com');
    expect(writes[1]).toEqual({ method: 'DELETE' });

    // Hold the browser's file read across an account change. The completed read
    // must never become a PUT authenticated as the new account.
    await page.evaluate(() => {
      const original = Blob.prototype.arrayBuffer;
      Blob.prototype.arrayBuffer = function () {
        if (this instanceof File && this.name === 'held.png') {
          return new Promise<ArrayBuffer>((resolve, reject) => {
            (window as unknown as { releaseAvatarRead: () => void }).releaseAvatarRead = () => {
              void original.call(this).then(resolve, reject);
            };
          });
        }
        return original.call(this);
      };
    });
    await input.setInputFiles({ name: 'held.png', mimeType: 'image/png', buffer: pixel });
    await expect.poll(() => page.evaluate(() => typeof (window as unknown as { releaseAvatarRead?: () => void }).releaseAvatarRead)).toBe('function');
    accountId = 2;
    avatar = '/other-avatar.png';
    await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'af_login_sync' })));
    await expect.poll(() => sessionReads).toBeGreaterThan(beforeRemoval + 1);
    await page.evaluate(async () => {
      (window as unknown as { releaseAvatarRead: () => void }).releaseAvatarRead();
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    });
    expect(writes).toHaveLength(2);
  });
});
