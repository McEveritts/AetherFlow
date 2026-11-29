import { expect, test } from '@playwright/test';
import { installAetherFlowMocks, stabilizeVisuals } from './support/mockAetherFlow';

test('Google sign-in starts only on a configured installation', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false });
  await page.goto('/login');
  await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeEnabled();
  const google = page.getByRole('button', { name: 'Continue with Google', exact: true });
  await expect(google).toHaveCount(0);

  await page.route('**/api/v1/public/auth/setup/check', route =>
    route.fulfill({ json: { setupRequired: false, googleLoginAvailable: true } }));
  const destination = '/?tab=services';
  const authorizationUrl = 'https://accounts.google.com/o/oauth2/v2/auth?state=fixture';
  await page.route('**/api/v1/public/auth/google/login?*', route => {
    const params = new URL(route.request().url()).searchParams;
    expect(params.get('return_to')).toBe(destination);
    expect(params.get('format')).toBe('json');
    return route.fulfill({ json: { authorizationUrl } });
  });
  await page.route(authorizationUrl, route => route.fulfill({ contentType: 'text/html', body: '<p>Google sign-in fixture</p>' }));
  await page.goto('/login?return_to=' + encodeURIComponent(destination));
  await google.click();
  await expect(page).toHaveURL(authorizationUrl);
});

test('a failed Google start stays on the password form and preserves the destination', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false });
  await page.route('**/api/v1/public/auth/setup/check', route =>
    route.fulfill({ json: { setupRequired: false, googleLoginAvailable: true } }));
  await page.route('**/api/v1/public/auth/google/login?*', route =>
    route.fulfill({ status: 503, json: { code: 'GOOGLE_UNAVAILABLE' } }));
  await page.goto('/login?return_to=%2F%3Ftab%3Dsettings');
  await page.getByLabel('Username', { exact: true }).fill('admin');
  await page.getByRole('button', { name: 'Continue with Google' }).click();
  await expect(page.getByRole('alert')).toContainText('Sign in with your password');
  await expect(page.getByLabel('Username', { exact: true })).toHaveValue('admin');
  await page.getByLabel('Password', { exact: true }).fill('fixture-password');
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(page).toHaveURL(/\/\?tab=settings$/);
});

for (const [query, error] of [
  ['', 'Missing application client ID'],
  ['?client_id=fixture&response_type=code&redirect_uri=http%3A%2F%2Fapp.example%2Fcallback', 'Invalid callback URI'],
]) {
  test('invalid consent contains only recovery actions for ' + error, async ({ page }) => {
    await installAetherFlowMocks(page, { authenticated: false });
    await page.goto('/oauth/consent' + query);
    await expect(page.getByRole('alert')).toContainText(error);
    await expect(page.getByText('Open the requesting application and start authorization again.')).toBeVisible();
    await expect(page.getByRole('heading', { name: 'Requested scopes' })).toHaveCount(0);
    await expect(page.locator('#oauth-redirect-uri')).toHaveCount(0);
    await expect(page.getByRole('button', { name: /Grant authorization|Deny access/ })).toHaveCount(0);
    await expect(page.getByRole('link', { name: 'Return to AetherFlow' })).toHaveAttribute('href', '/');
  });
}

test('OIDC consent page forwards nonce query parameter in consent JSON request', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await stabilizeVisuals(page);

  let capturedBody: Record<string, unknown> | null = null;
  await page.route('**/api/v1/auth/oidc/consent', async (route) => {
    capturedBody = route.request().postDataJSON();
    await route.fulfill({
      status: 400,
      contentType: 'application/json',
      body: JSON.stringify({ message: 'Intercepted for test' }),
    });
  });

  await page.goto(
    '/oauth/consent?client_id=test-oidc-client&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcb&response_type=code&scope=openid%20profile&state=st-1&nonce=nonce-e2e-777&code_challenge=cc-1&code_challenge_method=S256'
  );

  await expect(page.getByRole('button', { name: 'Grant authorization' })).toBeVisible();
  await page.getByRole('button', { name: 'Grant authorization' }).click();

  await expect.poll(() => capturedBody).toMatchObject({
    client_id: 'test-oidc-client',
    redirect_uri: 'https://app.example.com/cb',
    response_type: 'code',
    state: 'st-1',
    nonce: 'nonce-e2e-777',
    code_challenge: 'cc-1',
    code_challenge_method: 'S256',
    approved: true,
  });
});

for (const outcome of ['authenticated grant', 'unauthenticated grant', 'unauthenticated denial'] as const) {
  test(`OIDC waits for an unresolved session before ${outcome}`, async ({ page }) => {
    const authenticated = outcome === 'authenticated grant';
    await installAetherFlowMocks(page, { authenticated, setupRequired: false });
    await stabilizeVisuals(page);
    let releaseSession!: () => void;
    let sessionStarted!: () => void;
    const release = new Promise<void>(resolve => { releaseSession = resolve; });
    const started = new Promise<void>(resolve => { sessionStarted = resolve; });
    await page.route('**/api/v1/auth/session', async route => {
      sessionStarted();
      await release;
      await route.fulfill(authenticated ? { json: {
        id: 1, username: 'admin', role: 'admin', email: 'admin@example.com', avatar_url: '', is_oauth: false,
      } } : { status: 401, json: { error: 'Unauthorized' } });
    });
    const submitted: Record<string, unknown>[] = [];
    await page.route('**/api/v1/auth/oidc/consent', async route => {
      submitted.push(route.request().postDataJSON());
      await route.fulfill({ status: 400, json: { message: 'Consent reached the authenticated server' } });
    });
    const consentPath = '/oauth/consent?client_id=delayed-session-client&redirect_uri=https%3A%2F%2Fapp.example.com%2Fcb&response_type=code&scope=openid%20profile&state=held-session&nonce=held-nonce';
    try {
      await page.goto(consentPath);
      await started;
      const grant = page.getByRole('button', { name: 'Grant authorization', exact: true });
      const deny = page.getByRole('button', { name: 'Deny access', exact: true });
      await expect(grant).toBeVisible();
      // An early queued activation must not infer that a pending session is signed out.
      await grant.evaluate(button => {
        (button as HTMLButtonElement).click();
        button.dispatchEvent(new MouseEvent('click', { bubbles: true }));
      });
      await expect(page).toHaveURL(new URL(consentPath, page.url()).href);
      await expect(grant).toBeDisabled();
      await expect(deny).toBeDisabled();
      expect(submitted).toEqual([]);
      releaseSession();
      await expect(grant).toBeEnabled();
      await expect(deny).toBeEnabled();
      if (authenticated) {
        await grant.click();
        await expect.poll(() => submitted).toEqual([expect.objectContaining({ approved: true, state: 'held-session', nonce: 'held-nonce' })]);
        await expect(page).toHaveURL(new URL(consentPath, page.url()).href);
      } else if (outcome === 'unauthenticated grant') {
        await grant.click();
        await page.waitForURL('**/login?returnTo=*');
        expect(new URL(page.url()).searchParams.get('returnTo')).toBe(consentPath);
        expect(submitted).toEqual([]);
      } else {
        await deny.click();
        await expect(page.getByRole('link', { name: 'Sign in', exact: true })).toBeVisible();
        await expect(page).toHaveURL(new URL(consentPath, page.url()).href);
        expect(submitted).toEqual([]);
      }
    } finally {
      releaseSession();
    }
  });
}
