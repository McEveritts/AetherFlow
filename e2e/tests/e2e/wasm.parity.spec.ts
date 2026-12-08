import { expect, test, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { chooseDeviceLanguage } from './support/settings';

async function seedThemeBeforeWasm(page: Page, theme: 'light' | 'system') {
  // The shared mocks clear storage in an init script. Seed after those scripts
  // and before WASM starts, without depending on init-script execution order.
  await page.route(/\.wasm(?:\?.*)?$/, async (route) => {
    await page.evaluate((preference) => {
      window.localStorage.setItem('aetherflow-theme', preference);
    }, theme);
    await route.continue();
  }, { times: 1 });
}

async function seedLocaleBeforeWasm(page: Page, locale: 'dk' | 'fr' = 'dk') {
  await page.route(/\.wasm(?:\?.*)?$/, async (route) => {
    await page.evaluate((preference) => {
      window.localStorage.setItem('aetherflow-language', preference);
    }, locale);
    await route.continue();
  }, { times: 1 });
}

test.describe('Rust WASM appliance parity', () => {

  test('normalizes unknown SPA routes on dashboard mount and tab selection', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.goto('/unknown-spa-route');
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await expect(page).toHaveURL((url) => url.pathname === '/' && url.searchParams.get('tab') === 'overview');

    // Keep the dashboard mounted while reproducing a fallback URL from history.
    await page.evaluate(() => history.replaceState(null, '', '/unknown-spa-route'));
    await page.locator('#desktop-sidebar-navigation').getByRole('button', { name: 'Services', exact: true }).click();
    await expect(page.getByRole('heading', { name: 'Services', exact: true })).toBeVisible();
    await expect(page).toHaveURL((url) => url.pathname === '/' && url.searchParams.get('tab') === 'services');
  });

  test('keeps the keyboard selection visible and starts a fresh command search on reopen', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.goto('/');
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await page.keyboard.press('Control+k');

    const palette = page.getByRole('dialog', { name: 'Command palette', exact: true });
    await expect(palette).toBeVisible();
    const search = palette.locator('input[type="search"]');
    await expect(search).toBeFocused();
    await expect(palette.getByRole('button', { name: 'Close dialog' })).not.toBeFocused();

    const list = palette.getByRole('listbox');
    const options = list.getByRole('option');
    await expect(options.first()).toBeVisible();
    const count = await options.count();
    expect(count).toBeGreaterThan(13);
    for (let i = 1; i < count; i++) await search.press('ArrowDown');
    await expect(options.last()).toHaveAttribute('aria-selected', 'true');
    await expect(search).toHaveAttribute('aria-activedescendant', (await options.last().getAttribute('id'))!);
    const bounds = await list.boundingBox();
    const last = await options.last().boundingBox();
    expect(last!.y).toBeGreaterThanOrEqual(bounds!.y - 1);
    expect(last!.y + last!.height).toBeLessThanOrEqual(bounds!.y + bounds!.height + 1);

    await search.fill('zzzzzz');
    await expect(palette.getByRole('status')).toHaveText('No matching commands');
    await expect(search).not.toHaveAttribute('aria-activedescendant', /.+/);
    await palette.getByRole('button', { name: 'Clear search' }).click();
    await expect(search).toBeFocused();
    await expect(options.first()).toHaveAttribute('aria-selected', 'true');
    expect(await list.evaluate(el => el.scrollTop)).toBe(0);
    await search.fill('another nonexistent command');
    await search.press('Escape');
    await expect(palette).toBeHidden();
    await page.keyboard.press('Control+k');
    await expect(search).toBeFocused();
    await expect(search).toHaveValue('');
    await search.fill('Quotas');
    await expect(options.first()).toHaveText('Quotas');
    await search.press('Enter');
    await expect(page).toHaveURL(/tab=quotas/);
    const shortcut = await page.evaluate(() => /^(Mac|iPad|iPhone|iPod)/.test(navigator.platform) ? '⌘ K' : 'Ctrl+K');
    const trigger = page.getByRole('button', { name: 'Open command palette', exact: true });
    await expect(trigger.locator('kbd')).toHaveText(shortcut);
    await expect(trigger).toHaveAttribute('title', `Command palette (${shortcut})`);
  });

  test('navigates the account menu with the keyboard and returns focus on dismissal', async ({ page }) => {
    await installAetherFlowMocks(page);
    await page.goto('/');
    const trigger = page.getByTestId('header-account-menu-trigger');
    const items = page.getByTestId('header-account-menu').getByRole('menuitem');
    await trigger.press('ArrowDown');
    await expect(items.first()).toBeFocused();
    await page.keyboard.press('ArrowUp');
    await expect(items.last()).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(items.first()).toBeFocused();
    await page.keyboard.press('End');
    await expect(items.last()).toBeFocused();
    await page.keyboard.press('Home');
    await expect(items.first()).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(trigger).toBeFocused();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await trigger.press('ArrowUp');
    await expect(items.last()).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(trigger).toBeFocused();
    await trigger.press('Enter');
    await expect(items.first()).toBeFocused();
    await page.keyboard.press('Shift+Tab');
    await expect(page.locator('header').getByRole('button', { name: 'Notifications', exact: true })).toBeFocused();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  });

  test('clamps a non-admin users deep link back to Overview', async ({ page }) => {
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      userRole: 'user',
    });
    await page.goto('/?tab=users');

    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await expect(page.getByRole('heading', { name: 'Users', exact: true })).toHaveCount(0);
    await expect(page).toHaveURL((url) => url.pathname === '/' && !url.searchParams.has('tab'));
  });

  test('keeps a reopened dialog open when an earlier native close event arrives', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    await page.goto('/');
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await page.keyboard.press('Control+k');
    const dialog = page.getByRole('dialog', { name: 'Command palette', exact: true });
    await expect(dialog).toBeVisible();
    await dialog.evaluate((element) => {
      const target = window as Window & { __closeHeld?: boolean; __releaseClose?: () => void };
      let hold = true;
      element.addEventListener('close', (event) => {
        if (!hold) return;
        event.stopImmediatePropagation();
        target.__closeHeld = true;
        target.__releaseClose = () => {
          hold = false;
          element.dispatchEvent(new Event('close'));
        };
      }, { capture: true });
    });
    await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect.poll(() => page.evaluate(() => (window as Window & { __closeHeld?: boolean }).__closeHeld)).toBe(true);
    await page.keyboard.press('Control+k');
    await expect(dialog).toBeVisible();
    await page.evaluate(() => (window as Window & { __releaseClose?: () => void }).__releaseClose!());
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('input[type="search"]')).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
  });

  for (const { tab, restricted, fallback } of [
    { tab: 'fileshare', restricted: 'Audit log', fallback: 'Local storage' },
    { tab: 'streaming', restricted: 'Administration', fallback: 'Live' },
  ]) {
    test(`keeps ${tab} keyboard navigation valid after administrator demotion`, async ({ page }) => {
      await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
      let role = 'admin';
      await page.route('**/api/v1/auth/session', (route) => route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({ id: 1, username: 'admin', email: 'admin@example.com', role, is_oauth: false }),
      }));
      await page.goto(`/?tab=${tab}`);
      const restrictedTab = page.getByRole('tab', { name: restricted, exact: true });
      await restrictedTab.click();
      await expect(restrictedTab).toHaveAttribute('aria-selected', 'true');

      role = 'user';
      await page.evaluate(() => {
        const channel = new BroadcastChannel('aetherflow-auth');
        channel.postMessage({ type: 'role-refresh' });
        channel.close();
      });
      await expect(restrictedTab).toHaveCount(0);
      const fallbackTab = page.getByRole('tab', { name: fallback, exact: true });
      await expect(fallbackTab).toHaveAttribute('aria-selected', 'true');
      await expect(fallbackTab).toHaveAttribute('tabindex', '0');
      const panel = page.getByRole('tabpanel');
      await expect(panel).toHaveAttribute('aria-labelledby', `${tab}-tab-${tab === 'fileshare' ? 'local' : 'live'}`);
      await expect(page.locator('[role="tab"][tabindex="0"]')).toHaveCount(1);
      await fallbackTab.focus();
      await page.keyboard.press('ArrowRight');
      await expect(page.locator('[role="tab"][aria-selected="true"]')).toBeFocused();
    });
  }

  test.describe('delayed catalog delivery', () => {
    // Keep the delayed request visible to Playwright's route handler.
    test.use({ serviceWorkers: 'block' });

  });

  test('preserves a shared Archive filename and download attribute in French', async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false, setupRequired: false });
    await seedLocaleBeforeWasm(page, 'fr');
    await page.route('**/locales/fr.json', async (route) => {
      const response = await route.fetch();
      const catalog = await response.json();
      // Make an accidental filename lookup distinguishable from verbatim text.
      await route.fulfill({ response, json: { ...catalog, Archive: 'Archiver' } });
    });
    await page.route('**/api/v1/public/mcbrowser/shares/archive-name-fixture', (route) => route.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({ name: 'Archive', is_directory: false, allow_download: true, password_required: false }),
    }));
    await page.goto('/share?token=archive-name-fixture');
    await expect(page.locator('html')).toHaveAttribute('lang', 'fr');
    await expect(page.getByText('Archive', { exact: true })).toBeVisible();
    const download = page.getByRole('link', { name: 'Télécharger', exact: true });
    await expect(download).toHaveAttribute('download', 'Archive');
    await expect(page.getByText('Archiver', { exact: true })).toHaveCount(0);
  });

  test('does not prompt non-admin users to complete administrator onboarding', async ({ page }) => {
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      userRole: 'user',
    });
    const adminSettingsWrites: string[] = [];
    page.on('request', (request) => {
      if (request.method() === 'PUT' && new URL(request.url()).pathname === '/api/v1/admin/settings') {
        adminSettingsWrites.push(request.url());
      }
    });
    await page.route('**/api/v1/auth/settings', async (route) => {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          language: 'en',
          setupCompleted: false,
          baseDomain: '',
          defaultDashboard: 'services',
        }),
      });
    });
    await page.goto('/');

    // Applying the configured default proves the incomplete settings response
    // has reached the shell before checking that onboarding stays closed.
    await expect(page.getByRole('heading', { name: 'Services', exact: true })).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'Welcome to AetherFlow', exact: true })).not.toBeVisible();
    expect(adminSettingsWrites).toEqual([]);
  });

});
