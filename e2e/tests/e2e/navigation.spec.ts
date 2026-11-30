import { expect, test } from '@playwright/test';
import { installAetherFlowMocks, stabilizeVisuals } from './support/mockAetherFlow';

test('navigates between overview, services, marketplace, and settings', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  await stabilizeVisuals(page);

  await page.goto('/');
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();

  const sidebar = page.locator('#desktop-sidebar-navigation');
  await sidebar.hover();
  const expandLogo = sidebar.getByRole('button', { name: 'Expand sidebar' });
  await expect(expandLogo).toHaveAttribute('aria-expanded', 'false');

  await page.getByRole('button', { name: 'Services' }).click();
  await expect(page.getByRole('heading', { name: 'Services' })).toBeVisible();
  await expect(page.getByText('Core platform')).toBeVisible();
  await expect(expandLogo).toHaveAttribute('aria-expanded', 'false');

  await expandLogo.click();
  const collapseLogo = sidebar.getByRole('button', { name: 'Collapse sidebar' });
  await expect(collapseLogo).toHaveAttribute('aria-expanded', 'true');

  await page.getByRole('button', { name: 'Marketplace' }).click();
  await expect(page.getByText('AetherMarketplace')).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Sonarr', exact: true })).toBeVisible();

  await collapseLogo.click();
  await expect(expandLogo).toHaveAttribute('aria-expanded', 'false');

  await page.getByRole('button', { name: 'Settings' }).click();
  await page.getByRole('tab', { name: 'Updates', exact: true }).click();
  await expect(page.getByText('System updates')).toBeVisible();
});
