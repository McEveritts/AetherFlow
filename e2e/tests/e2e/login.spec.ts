import { expect, test } from '@playwright/test';
import { installAetherFlowMocks, stabilizeVisuals } from './support/mockAetherFlow';

test('creates the first admin account from the setup login flow', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: true });
  await stabilizeVisuals(page);

  await page.goto('/login');
  await expect(page.getByRole('heading', { name: 'Create admin account' })).toBeVisible();

  await expect(page.getByLabel('Password', { exact: true })).toHaveAccessibleDescription('Password must be at least 8 characters');
  await page.getByPlaceholder('Choose a username').fill('admin');
  await page.getByLabel('Password', { exact: true }).fill('supersafepassword');
  await page.getByRole('button', { name: 'Create account & enter' }).click();

  await expect(page).toHaveURL('/');
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
});

test('logs into the dashboard with local auth', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: false });
  await stabilizeVisuals(page);

  await page.goto('/login');
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();

  await page.getByPlaceholder('Username').fill('admin');
  await page.getByPlaceholder('Password').fill('supersafepassword');
  await page.getByRole('button', { name: 'Sign in' }).click();

  await expect(page).toHaveURL('/');
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
});

for (const password of ['密码ab', 'éééé', '🔐🔐']) {
  test(`setup accepts a multibyte password with eight UTF-8 bytes: ${password}`, async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false, setupRequired: true });
    const submitted: unknown[] = [];
    await page.route('**/api/v1/public/auth/setup', async route => {
      submitted.push(route.request().postDataJSON());
      await route.fallback();
    });
    await page.goto('/login');
    await expect(page.getByRole('heading', { name: 'Create admin account' })).toBeVisible();
    await page.locator('#username').fill('admin');
    await page.locator('#password').pressSequentially(password);
    await page.getByRole('button', { name: 'Create account & enter' }).click();
    await expect.poll(() => submitted).toEqual([{ username: 'admin', password }]);
    await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
  });
}

test('setup reports a short password in the localized application alert', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: true });
  let submissions = 0;
  await page.route('**/api/v1/public/auth/setup', async route => {
    submissions++;
    await route.fallback();
  });
  await page.goto('/login');
  await expect(page.locator('#username')).toBeVisible();
  await page.locator('select.af-locale-select').selectOption('fr');
  await expect(page.locator('html')).toHaveAttribute('lang', 'fr');
  await page.locator('#username').fill('admin');
  await page.locator('#password').pressSequentially('ééé');
  await page.locator('button[type="submit"]').click();
  await expect(page.getByRole('alert')).toHaveText('Le mot de passe doit contenir au moins 8 caractères');
  await expect(page.locator('#password')).toHaveAttribute('aria-invalid', 'true');
  await expect(page.locator('#password')).toBeFocused();
  await expect(page.locator('#password')).toHaveAccessibleDescription('Le mot de passe doit contenir au moins 8 caractères');
  expect(submissions).toBe(0);
});

test('an authenticator challenge can switch to and from a recovery code', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false });
  await page.goto('/login?mfa=fixture-challenge');
  const authenticator = page.getByLabel('Authenticator code', { exact: true });
  await expect(authenticator).toHaveAttribute('inputmode', 'numeric');
  await page.getByRole('button', { name: 'Use a recovery code' }).click();
  const recovery = page.getByLabel('Recovery code', { exact: true });
  await expect(recovery).toHaveAttribute('inputmode', 'text');
  await recovery.fill('one-time-fixture');
  await page.getByRole('button', { name: 'Use authenticator code' }).click();
  await expect(authenticator).toHaveValue('');
  await expect(page.getByRole('button', { name: 'Continue with Google' })).toHaveCount(0);
});

test('proxied setup exposes localized help when the server requires its setup token', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false, setupRequired: true });
  await page.route('**/api/v1/public/auth/setup', route => route.fulfill({ status: 403, json: {
    code: 'SETUP_TOKEN_REQUIRED', message: 'Valid setup bootstrap token required for remote or proxied first-admin setup',
  } }));
  await page.goto('/login');
  await page.locator('select.af-locale-select').selectOption('fr');
  await page.locator('#username').fill('admin');
  await page.locator('#password').fill('fixture-password');
  await page.locator('button[type="submit"]').click();
  const token = page.getByLabel('Jeton de configuration', { exact: true });
  await expect(token).toHaveAccessibleDescription('Pour la configuration à distance, saisissez le jeton à usage unique généré sur le serveur.');
  await expect(token).toHaveAttribute('aria-invalid', 'true');
});
