import './support/live';
import { expect, test, type Route } from '@playwright/test';

const badGateway = (route: Route) => route.fulfill({ status: 502, contentType: 'text/html', body: 'Bad Gateway' });
// Firefox and WebKit then report an error that names no file.
const refused = (route: Route) => route.abort('connectionrefused');

// A live spec because CI runs those in every browser: WebKit does not ask again
// for a script that failed, so there a plain reload would not recover.
for (const [name, asset, outage] of [
  ['WASM file', /\/af-web-app_bg-[a-f0-9]+\.wasm$/, badGateway],
  ['WASM file (connection refused)', /\/af-web-app_bg-[a-f0-9]+\.wasm$/, refused],
  ['JavaScript glue', /\/af-web-app-[a-f0-9]+\.js$/, badGateway],
  ['bootstrap script', /\/af-bootstrap-[a-f0-9]+\.js$/, badGateway],
] as const) {
  test(`says so when the ${name} does not load, and Reload recovers`, async ({ page }) => {
    const failed = page.getByRole('alert').filter({ hasText: 'AetherFlow could not start' });
    await page.route(asset, outage);
    await page.goto('/login');
    await expect(failed).toBeVisible();
    await expect(page.getByText('Loading AetherFlow')).toHaveCount(0);
    await page.unroute(asset);
    await failed.getByRole('link', { name: 'Reload' }).click();
    await expect(page.locator('#username')).toBeVisible();
    await expect(failed).toHaveCount(0);
  });
}
