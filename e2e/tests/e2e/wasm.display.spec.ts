import { expect, test, type Page } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { APPEARANCE, openSettings, selectSettingsSubtab } from './support/settings';

/**
 * The computed min-height of the shared `TabsBar` tab (`.af-tab`). Settings draws its
 * own section nav and Approval Inbox uses the UI v2 segmented tab skin (`30px` compact
 * desktop / `44px` touch mode); the view then returns to Appearance.
 */
async function sharedTabMinHeight(page: Page) {
  await page.getByTestId('nav-inbox').click();
  const tab = page.locator('#main-content .af-tab').first();
  await expect(tab).toBeVisible();
  const minHeight = await tab.evaluate(element => getComputedStyle(element).minHeight);
  await page.getByTestId('nav-settings').click();
  await selectSettingsSubtab(page, APPEARANCE);
  return minHeight;
}

test.describe('WASM Flat Display, Cadence, Touch & Surface parity', () => {
  test('wires active display and touch controls to CSP-safe root selectors and computed CSS, retires atmosphere attributes, and persists across reload', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      preserveStorage: true,
    });
    await page.goto('/login');
    await page.evaluate(() => window.localStorage.clear());

    await openSettings(page, APPEARANCE);
    const html = page.locator('html');

    // Default state uses CSP-safe root data-* selectors only (zero inline style, zero retired atmosphere attributes).
    await expect(html).toHaveAttribute('data-refresh-mode', 'auto');
    await expect(html).toHaveAttribute('data-touch-preference', 'auto');
    await expect(html).toHaveAttribute('data-density', 'compact');
    expect(await html.getAttribute('data-aurora-opacity')).toBeNull();
    expect(await html.getAttribute('data-aurora-animation')).toBeNull();
    expect(await html.getAttribute('data-grain')).toBeNull();
    expect(await html.getAttribute('data-card-lift')).toBeNull();
    expect(await html.getAttribute('style')).toBeNull();

    // Retired atmosphere & card-lift controls must not render in Settings.
    await expect(page.locator('#settings-aurora-opacity')).toHaveCount(0);
    await expect(page.locator('#settings-aurora-animation')).toHaveCount(0);
    await expect(page.locator('#settings-grain-display')).toHaveCount(0);
    await expect(page.locator('#settings-card-lift')).toHaveCount(0);
    await expect(page.getByTestId('settings-atmosphere-reset')).toHaveCount(0);

    const readComputedTokens = () =>
      page.evaluate(() => {
        const rootStyle = getComputedStyle(document.documentElement);
        const beforeStyle = getComputedStyle(document.body, '::before');
        const afterStyle = getComputedStyle(document.body, '::after');
        const tab = document.querySelector('[role="tab"]');
        const durationMs = (name: string) => {
          const css = rootStyle.getPropertyValue(name).trim();
          return Math.round(Number.parseFloat(css) * (css.endsWith('ms') ? 1 : 1000));
        };
        return {
          durationFast: durationMs('--obs-duration-fast'),
          durationCard: durationMs('--obs-duration-card'),
          bodyBeforeContent: beforeStyle.content,
          bodyAfterContent: afterStyle.content,
          tabMinHeight: tab ? getComputedStyle(tab).minHeight : null,
          tabHeight: tab ? Math.round(tab.getBoundingClientRect().height) : null,
          inlineRootStyle: document.documentElement.getAttribute('style'),
        };
      });

    expect(await readComputedTokens()).toMatchObject({
      bodyBeforeContent: 'none',
      bodyAfterContent: 'none',
      inlineRootStyle: null,
    });

    // 1. High refresh cadence: 60Hz standard vs 120Hz high refresh
    const refreshSelect = page.getByLabel('High refresh cadence');
    await refreshSelect.selectOption('standard');
    await expect(html).toHaveAttribute('data-refresh-mode', 'standard');
    await expect(html).toHaveAttribute('data-high-refresh', 'false');
    expect(await readComputedTokens()).toMatchObject({
      durationFast: 160,
      durationCard: 200,
    });

    await refreshSelect.selectOption('120hz');
    await expect(html).toHaveAttribute('data-refresh-mode', '120hz');
    await expect(html).toHaveAttribute('data-high-refresh', 'true');
    await expect(page.getByTestId('settings-display-status')).toContainText('120Hz active');
    expect(await readComputedTokens()).toMatchObject({
      durationFast: 110,
      durationCard: 150,
    });

    // 2. Touch mode: compact desktop (off -> <44px) vs >=44px touch targets (on -> >=44px)
    const touchSelect = page.getByLabel('Touch mode');
    await touchSelect.selectOption('off');
    await expect(html).toHaveAttribute('data-touch-preference', 'off');
    await expect(html).toHaveAttribute('data-touch-mode', 'false');
    const compactTokens = await readComputedTokens();
    expect(compactTokens.tabHeight).toBeGreaterThan(0);
    expect(compactTokens.tabHeight).toBeLessThan(44);
    expect(await sharedTabMinHeight(page)).toBe('30px');

    await touchSelect.selectOption('on');
    await expect(html).toHaveAttribute('data-touch-preference', 'on');
    await expect(html).toHaveAttribute('data-touch-mode', 'true');
    await expect(page.getByTestId('settings-input-status')).toContainText('≥44px');
    const touchTokens = await readComputedTokens();
    expect(touchTokens.tabMinHeight).toBe('44px');
    expect(touchTokens.tabHeight).toBeGreaterThanOrEqual(44);
    expect(await sharedTabMinHeight(page)).toBe('44px');

    // 3. Layout density & widget/haptic toggles
    const immersiveToggle = page.getByLabel('Immersive dashboard layout');
    const gpuToggle = page.getByLabel('Show GPU telemetry');
    const transferToggle = page.getByLabel('Show transfer history');
    const hapticToggle = page.getByLabel('Haptic feedback');

    await immersiveToggle.check();
    await gpuToggle.uncheck();
    await transferToggle.uncheck();
    await hapticToggle.uncheck();
    await expect(html).toHaveAttribute('data-density', 'immersive');

    const finalTokens = await readComputedTokens();
    expect(finalTokens).toMatchObject({
      durationFast: 110,
      durationCard: 150,
      bodyBeforeContent: 'none',
      bodyAfterContent: 'none',
      tabMinHeight: '44px',
      inlineRootStyle: null,
    });
    expect(finalTokens.tabHeight).toBeGreaterThanOrEqual(44);

    // Verify active flat keys and legacy envelope persist without writing retired atmosphere keys.
    const stored = await page.evaluate(() => ({
      refresh: localStorage.getItem('aetherflow-high-refresh-mode'),
      touch: localStorage.getItem('aetherflow-touch-mode'),
      immersive: localStorage.getItem('aetherflow-immersive-overview'),
      gpu: localStorage.getItem('aetherflow-show-gpu'),
      transfer: localStorage.getItem('aetherflow-show-transfer-history'),
      haptic: localStorage.getItem('aetherflow-haptic-feedback'),
      retiredOpacity: localStorage.getItem('aetherflow-aurora-opacity'),
      retiredAnim: localStorage.getItem('aetherflow-aurora-animation'),
      retiredGrain: localStorage.getItem('aetherflow-grain-display'),
      retiredLift: localStorage.getItem('aetherflow-card-lift'),
      legacy: JSON.parse(localStorage.getItem('aetherflow-system-storage') ?? '{}'),
    }));
    expect(stored).toMatchObject({
      refresh: '120hz',
      touch: 'on',
      immersive: 'true',
      gpu: 'false',
      transfer: 'false',
      haptic: 'false',
      retiredOpacity: null,
      retiredAnim: null,
      retiredGrain: null,
      retiredLift: null,
    });
    expect(stored.legacy.state).toMatchObject({
      highRefreshMode: '120hz',
      touchMode: 'enabled',
      dashboardDensity: 'immersive',
      showGpuWidget: false,
      showDataUsageWidget: false,
      hapticFeedback: false,
    });
    expect(stored.legacy.state).not.toHaveProperty('auroraOpacity');
    expect(stored.legacy.state).not.toHaveProperty('auroraAnimation');
    expect(stored.legacy.state).not.toHaveProperty('grainDisplay');
    expect(stored.legacy.state).not.toHaveProperty('cardLift');

    // Reload and confirm full state + computed CSS round-trip.
    await page.reload();
    await selectSettingsSubtab(page, APPEARANCE);
    await expect(refreshSelect).toHaveValue('120hz');
    await expect(touchSelect).toHaveValue('on');
    await expect(immersiveToggle).toBeChecked();
    await expect(gpuToggle).not.toBeChecked();
    await expect(transferToggle).not.toBeChecked();
    await expect(hapticToggle).not.toBeChecked();
    expect(await html.getAttribute('data-aurora-opacity')).toBeNull();
    expect(await html.getAttribute('data-aurora-animation')).toBeNull();
    expect(await html.getAttribute('data-grain')).toBeNull();
    expect(await html.getAttribute('data-card-lift')).toBeNull();
    expect(await readComputedTokens()).toMatchObject({
      durationFast: 110,
      durationCard: 150,
      tabMinHeight: '44px',
      inlineRootStyle: null,
    });
  });

  test('preserves reduced motion suppression across user toggle and OS prefers-reduced-motion', async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await installAetherFlowMocks(page, {
      authenticated: true,
      setupRequired: false,
      preserveStorage: true,
    });
    await page.goto('/login');
    await page.evaluate(() => window.localStorage.clear());
    await openSettings(page, APPEARANCE);

    const html = page.locator('html');
    await page.getByLabel('High refresh cadence').selectOption('120hz');
    await expect(html).toHaveAttribute('data-high-refresh', 'true');
    expect(await html.getAttribute('data-aurora-animation')).toBeNull();
    expect(await html.getAttribute('data-card-lift')).toBeNull();

    // User reduced-motion toggle suppresses 120Hz cadence and exposes the status hint.
    const reducedMotionToggle = page.getByLabel('Reduce interface motion');
    await reducedMotionToggle.check();
    await expect(html).toHaveAttribute('data-reduced-motion', 'true');
    await expect(html).toHaveAttribute('data-high-refresh', 'false');
    await expect(page.getByTestId('settings-reduced-motion-hint')).toBeVisible();

    // Unchecking restores the underlying configured preference without loss.
    await reducedMotionToggle.uncheck();
    expect(await html.getAttribute('data-reduced-motion')).toBeNull();
    await expect(html).toHaveAttribute('data-high-refresh', 'true');

    // OS prefers-reduced-motion media query also suppresses motion immediately.
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await expect(html).toHaveAttribute('data-high-refresh', 'false');
    await expect(page.getByTestId('settings-reduced-motion-hint')).toBeVisible();
  });

});
