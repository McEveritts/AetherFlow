import type { Page } from '@playwright/test';

/** Opens Settings on one subtab. Settings itself starts on the viewer's default subtab. */
export async function openSettings(page: Page, subtab: string) {
  await page.goto('/?tab=settings');
  await selectSettingsSubtab(page, subtab);
}

export async function selectSettingsSubtab(page: Page, subtab: string) {
  await page.getByRole('tab', { name: subtab, exact: true }).click();
}

export const APPEARANCE = 'Appearance & device';

/**
 * Switches this device's language without leaving the current view, through the
 * same storage event another tab's choice arrives by. The Settings control for it
 * is covered by `wasm.settings.spec.ts`.
 */
export async function chooseDeviceLanguage(page: Page, code: string) {
  await page.evaluate(language => {
    localStorage.setItem('aetherflow-language', language);
    window.dispatchEvent(new StorageEvent('storage', { key: 'aetherflow-language' }));
  }, code);
}
