import { expect, test, type Page } from '@playwright/test';
import { aiCatalog, installAetherFlowMocks, installSettingsRichRoutes, SETTINGS_PEER_ID } from './support/mockAetherFlow';
import { APPEARANCE, openSettings, selectSettingsSubtab } from './support/settings';

function deferred() {
  let resolve!: () => void;
  const promise = new Promise<void>(done => { resolve = done; });
  return { promise, resolve };
}

async function openFlowAiPicker(page: Page) {
  const popover = page.locator('#flowai-model-popover');
  if (!(await popover.isVisible())) {
    await page.locator('#flowai-model-chip').click();
    await expect(popover).toBeVisible();
  }
  const providers = popover.getByRole('radiogroup', { name: 'Provider', exact: true });
  return {
    popover,
    providers,
    radio: (id: string) => providers.locator(`button[role="radio"][data-provider="${id}"]`),
  };
}

test('Discard restores server fields while device changes apply immediately and survive reload', async ({ page }) => {
  await installAetherFlowMocks(page, { preserveStorage: true });
  const writes: unknown[] = [];
  await page.route('**/api/v1/admin/settings', route => {
    writes.push(route.request().postDataJSON());
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  const section = (name: string) =>
    page.locator('section.af-section').filter({ has: page.getByRole('heading', { name, exact: true }) });
  const server = section('Server');
  const timezone = server.getByLabel('Timezone', { exact: true });
  await expect(timezone).toHaveValue('UTC');
  await expect(server.getByRole('button', { name: 'Save settings' })).toBeDisabled();
  await timezone.fill('Europe/Berlin');
  await server.getByLabel('Default language', { exact: true }).selectOption('de');
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(server.getByRole('button', { name: 'Save settings' })).toBeEnabled();
  await server.getByRole('button', { name: 'Discard changes' }).click();
  await expect(timezone).toHaveValue('UTC');
  await expect(server.getByLabel('Default language', { exact: true })).toHaveValue('en');

  await selectSettingsSubtab(page, APPEARANCE);
  const device = section('Theme & language');
  await expect(page.getByRole('button', { name: /Save|Discard/ })).toHaveCount(0);
  await device.getByLabel('Display theme').selectOption('light');
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await page.reload();
  await expect(timezone).toHaveValue('UTC');
  await selectSettingsSubtab(page, APPEARANCE);
  await expect(device.getByLabel('Display theme')).toHaveValue('light');
  expect(writes).toEqual([]);
});

test('General rejects an unknown time zone or base domain and stores the normalized domain', async ({ page }) => {
  await installAetherFlowMocks(page);
  let server: Record<string, unknown> = { timezone: 'UTC', language: 'en', baseDomain: '', setupCompleted: true };
  const writes: Record<string, unknown>[] = [];
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: server }));
  await page.route('**/api/v1/admin/settings', route => {
    const payload = route.request().postDataJSON() as Record<string, unknown>;
    writes.push(payload);
    server = { ...server, ...payload };
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  const timezone = page.getByLabel('Timezone', { exact: true });
  // The hidden onboarding dialog has its own "Base domain" field.
  const domain = page.locator('#main-content').getByLabel('Base domain', { exact: true });
  const save = page.getByRole('button', { name: 'Save settings', exact: true });
  const discard = page.locator('#main-content').getByRole('button', { name: 'Discard changes', exact: true });
  const fieldError = (text: string) =>
    page.locator('#main-content p[role="status"].af-set-field-err').filter({ hasText: text });
  await timezone.fill('Mars/Olympus');
  await expect(fieldError('Not a recognised time zone.')).toBeVisible();
  await expect(timezone).toHaveAttribute('aria-invalid', 'true');
  await expect(timezone).toHaveAttribute('aria-describedby', 'settings-timezone-desc settings-timezone-error');
  const footState = page.locator('#main-content .af-set-foot-state');
  await expect(footState).toHaveAttribute('data-blocked', 'true');
  await expect(footState).toContainText('Enter a time zone such as Europe/Berlin');
  // An invalid field leaves nothing to press but Discard, and Save says why.
  await expect(save).toBeDisabled();
  await expect(save).toHaveAttribute('title', 'General: Enter a time zone such as Europe/Berlin');
  await expect(discard).toBeEnabled();
  // An emptied zone is just as invalid, and says so next to the field.
  await timezone.fill('');
  await expect(fieldError('Enter a time zone such as Europe/Berlin')).toBeVisible();
  await expect(timezone).toHaveAttribute('aria-invalid', 'true');
  await expect(save).toBeDisabled();
  await timezone.fill('Europe/Berlin');
  await expect(page.getByText('Not a recognised time zone.')).toHaveCount(0);
  await expect(timezone).toHaveAttribute('aria-invalid', 'false');
  await expect(timezone).toHaveAttribute('aria-describedby', 'settings-timezone-desc');
  await expect(save).toBeEnabled();
  await domain.fill('https://example.com/path');
  await expect(fieldError('Enter a base domain without a scheme, port or path')).toBeVisible();
  await expect(domain).toHaveAttribute('aria-invalid', 'true');
  await expect(domain).toHaveAttribute('aria-describedby', 'settings-base-domain-desc settings-base-domain-error');
  await expect(footState).toHaveAttribute('data-blocked', 'true');
  await expect(footState).toContainText('Enter a base domain without a scheme, port or path');
  await expect(save).toBeDisabled();
  await expect(save).toHaveAttribute('title', 'General: Enter a base domain without a scheme, port or path');
  await expect(discard).toBeEnabled();
  expect(writes).toEqual([]);
  await domain.fill(' *.Media.Example.COM ');
  await expect(fieldError('Enter a base domain')).toHaveCount(0);
  await expect(domain).toHaveAttribute('aria-describedby', 'settings-base-domain-desc');
  await expect(save).toBeEnabled();
  await expect(save).toHaveAttribute('title', '');
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0]).toMatchObject({ baseDomain: 'media.example.com', timezone: 'Europe/Berlin' });
  await expect(domain).toHaveValue('media.example.com');
  await expect(save).toBeDisabled();
});

test('one validity rule covers the shared draft on General, FlowAI and the release channel', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiProvider: 'gemini', aiModel: 'gemini-4-neon', geminiApiKey: '****', configuredAiProviders: ['gemini'],
    timezone: 'UTC', language: 'en', baseDomain: '', updateChannel: 'stable', setupCompleted: true,
  } }));
  const writes: unknown[] = [];
  await page.route('**/api/v1/admin/settings', route => {
    writes.push(route.request().postDataJSON());
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  const main = page.locator('#main-content');
  const saves = [
    ['General', main.getByRole('button', { name: 'Save settings', exact: true })],
    ['FlowAI', main.getByRole('button', { name: 'Save configuration' })],
    ['Updates', main.getByRole('button', { name: 'Save channel', exact: true })],
  ] as const;
  const expectEverySave = async (title: string) => {
    for (const [subtab, save] of saves) {
      await selectSettingsSubtab(page, subtab);
      if (title) await expect(save).toBeDisabled();
      else await expect(save).toBeEnabled();
      await expect(save).toHaveAttribute('title', title);
    }
  };

  // An invalid model on FlowAI holds back General and the release channel too.
  await selectSettingsSubtab(page, 'FlowAI');
  await page.getByLabel('Default model').selectOption('custom model');
  await page.getByLabel('Custom model ID').fill('');
  await expect(main.getByRole('status').filter({ hasText: 'Enter a model identifier' }).first()).toBeVisible();
  await expect(page.getByLabel('Custom model ID')).toHaveAttribute('aria-invalid', 'true');
  await expectEverySave('FlowAI: Enter a model identifier');

  // And the reverse: an emptied time zone on General.
  await selectSettingsSubtab(page, 'General');
  await main.getByRole('button', { name: 'Discard changes', exact: true }).click();
  await main.getByLabel('Timezone', { exact: true }).fill('');
  await expectEverySave('General: Enter a time zone such as Europe/Berlin');

  await selectSettingsSubtab(page, 'General');
  await main.getByLabel('Timezone', { exact: true }).fill('Europe/Berlin');
  await expectEverySave('');
  expect(writes).toEqual([]);
});

test('members see only their subtabs and hidden deep links fall back to Appearance', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.goto('/?tab=settings');
  const tabs = page.getByRole('tablist').getByRole('tab');
  await expect(tabs).toHaveText(['General', 'FlowAI', 'Notifications', APPEARANCE, 'Security & 2FA']);
  await expect(page.getByRole('tab', { name: APPEARANCE, exact: true })).toHaveAttribute('aria-selected', 'true');
  await selectSettingsSubtab(page, 'General');
  await expect(page.getByText('An administrator can change the server settings.')).toBeVisible();
  await expect(page.getByLabel('Timezone', { exact: true })).toBeDisabled();
  // Read-only values stay readable: nothing is faded out.
  await expect(page.getByLabel('Timezone', { exact: true })).toHaveCSS('opacity', '1');
  await expect(page.getByRole('button', { name: 'Save settings' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Open policy' })).toHaveCount(0);
  await selectSettingsSubtab(page, 'FlowAI');
  const pane = page.locator('#main-content .af-set-pane');
  await expect(pane.getByRole('heading', { name: 'Available to you', exact: true, level: 4 })).toBeVisible();
  await expect(pane.getByRole('heading', { name: 'FlowAI', exact: true, level: 4 })).toHaveCount(0);
  await selectSettingsSubtab(page, 'Notifications');
  await expect(page.getByRole('heading', { name: 'Recent notifications', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Add channel' })).toHaveCount(0);
});

test('Settings navigation uses grouped order, roving keyboard focus, pane heads and h4 section groups', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.goto('/?tab=settings');

  const nav = page.getByRole('tablist', { name: 'Settings sections', exact: true });
  const tabs = nav.getByRole('tab');
  const expectedOrder = [
    'General',
    'FlowAI',
    'Notifications',
    'Updates',
    'Backups & restore',
    'Single sign-on',
    'Metadata',
    APPEARANCE,
    'Security & 2FA',
  ];
  await expect(tabs).toHaveText(expectedOrder);

  const generalTab = nav.getByRole('tab', { name: 'General', exact: true });
  const providersTab = nav.getByRole('tab', { name: 'FlowAI', exact: true });
  const notificationsTab = nav.getByRole('tab', { name: 'Notifications', exact: true });
  const securityTab = nav.getByRole('tab', { name: 'Security & 2FA', exact: true });
  await expect(generalTab).toHaveAttribute('aria-selected', 'true');
  await expect(generalTab).toHaveAttribute('tabindex', '0');
  await expect(providersTab).toHaveAttribute('tabindex', '-1');

  await generalTab.focus();
  await generalTab.press('ArrowDown');
  await expect(providersTab).toBeFocused();
  await expect(providersTab).toHaveAttribute('aria-selected', 'true');
  await expect(providersTab).toHaveAttribute('tabindex', '0');
  await expect(generalTab).toHaveAttribute('tabindex', '-1');

  await providersTab.press('ArrowRight');
  await expect(notificationsTab).toBeFocused();
  await expect(notificationsTab).toHaveAttribute('aria-selected', 'true');

  await notificationsTab.press('ArrowLeft');
  await expect(providersTab).toBeFocused();
  await expect(providersTab).toHaveAttribute('aria-selected', 'true');

  await providersTab.press('ArrowUp');
  await expect(generalTab).toBeFocused();
  await expect(generalTab).toHaveAttribute('aria-selected', 'true');

  await generalTab.press('End');
  await expect(securityTab).toBeFocused();
  await expect(securityTab).toHaveAttribute('aria-selected', 'true');

  await securityTab.press('Home');
  await expect(generalTab).toBeFocused();
  await expect(generalTab).toHaveAttribute('aria-selected', 'true');

  for (const label of expectedOrder) {
    await selectSettingsSubtab(page, label);
    // Only the selected tab has a panel in the DOM, so only it points at one.
    const controlling = nav.locator('[role="tab"][aria-controls]');
    await expect(controlling).toHaveCount(1);
    await expect(controlling).toHaveAttribute('aria-selected', 'true');
    const panelId = await controlling.getAttribute('aria-controls');
    expect(panelId).toMatch(/^settings-tabpanel-/);
    await expect(page.locator(`#${panelId}`)).toHaveCount(1);
    const pane = page.locator('#main-content .af-set-pane');
    await expect(pane.locator('header.af-set-pane-head h3')).toHaveText(label);
    const desc = (await pane.locator('header.af-set-pane-head p.af-set-pane-desc').textContent())?.trim() ?? '';
    expect(desc.length, `${label} pane description`).toBeGreaterThan(0);
    expect(desc, `${label} pane description must not leak raw keys`).not.toMatch(/^(Settings|SettingsUi|SettingsOidc)\./);
    await expect(pane.locator('section.af-section h4.af-section-title').first()).toBeVisible();
    // Role query: closed dialogs keep their h2 titles in the DOM but are not part of the outline.
    await expect(pane.getByRole('heading', { level: 2 })).toHaveCount(0);
  }
});

test('the section tablist reports the direction it is laid out in', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/?tab=settings');
  const nav = page.getByRole('tablist', { name: 'Settings sections', exact: true });
  await expect(nav).toHaveAttribute('aria-orientation', 'vertical');
  // At 1100px and below the same tabs form one horizontal strip.
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(nav).toHaveAttribute('aria-orientation', 'horizontal');
  await page.setViewportSize({ width: 1101, height: 900 });
  await expect(nav).toHaveAttribute('aria-orientation', 'vertical');
  await page.setViewportSize({ width: 1100, height: 900 });
  await expect(nav).toHaveAttribute('aria-orientation', 'horizontal');
  await page.reload();
  await expect(nav).toHaveAttribute('aria-orientation', 'horizontal');
});

test('a linked server without a settings grant explains itself once and claims nothing is empty', async ({ page }) => {
  await installAetherFlowMocks(page);
  const { refusedPeerRequests } = await installSettingsRichRoutes(page, { remotePeer: { settingsAccess: 'none' } });
  const peerRequests: string[] = [];
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (path.startsWith(`/api/v1/peers/${SETTINGS_PEER_ID}/`)) peerRequests.push(path);
  });
  await page.goto('/?tab=settings');
  // The compact switcher is attached but not always visible at every width.
  await page.getByTestId('server-switcher').selectOption(SETTINGS_PEER_ID, { force: true });
  await expect(page.getByTestId('active-server-bar')).toBeVisible();
  const pane = page.locator('#main-content .af-set-pane');
  const text = 'No permission granted for settings on Atlas Lab.';
  const reason = pane.getByText(text, { exact: true }).filter({ visible: true });
  const falseEmpties =
    /No delivery channels configured|No recent notifications|Nothing to show yet|No backups yet|No connected apps|Not configured/;
  // The pane draws the one explanation; no subtab adds its own copy, a second
  // warning, or a group that would claim there is nothing there.
  for (const subtab of ['FlowAI', 'Notifications', 'Backups & restore', 'Single sign-on', 'Metadata']) {
    await selectSettingsSubtab(page, subtab);
    await expect(pane.getByRole('heading', { name: subtab, level: 3, exact: true })).toBeVisible();
    await expect(reason).toHaveCount(1);
    // That one callout is the polite status region.
    await expect(pane.getByRole('status').filter({ has: page.getByText(text, { exact: true }) })).toHaveCount(1);
    await expect(pane.locator('.af-v2-callout[data-tone="warn"]')).toHaveCount(0);
    await expect(pane.getByRole('heading', { level: 4 })).toHaveCount(0);
    await expect(pane.getByText(falseEmpties).filter({ visible: true })).toHaveCount(0);
    await expect(pane.getByRole('checkbox')).toHaveCount(0);
    for (const testid of ['backup-summary', 'oidc-endpoints', 'oidc-google', 'oidc-remote-readonly-note']) {
      await expect(pane.getByTestId(testid)).toHaveCount(0);
    }
  }
  // The updates grant is separate: its card stays, the stored channel does not.
  await selectSettingsSubtab(page, 'Updates');
  await expect(pane.getByRole('heading', { name: 'System updates', exact: true })).toBeVisible();
  await expect(reason).toHaveCount(1);
  await expect(pane.getByRole('heading', { name: 'Release channel', exact: true })).toHaveCount(0);
  await expect(pane.locator('.af-set-facts dt')).toHaveText(['Current version', /^Latest/, /^Last checked/]);
  await expect(pane.locator('.af-set-hero-title .af-v2-chip')).toHaveCount(0);
  await expect.poll(() => peerRequests.some(path => path.endsWith('/auth/system/update/check'))).toBe(true);
  // "You" is about this server and this device: no settings-grant callout there.
  for (const subtab of [APPEARANCE, 'Security & 2FA']) {
    await selectSettingsSubtab(page, subtab);
    await expect(pane.getByRole('heading', { name: subtab, level: 3, exact: true })).toBeVisible();
    await expect(pane.getByRole('heading', { level: 4 }).first()).toBeVisible();
    await expect(reason).toHaveCount(0);
  }
  await expect(pane.getByTestId('remote-security-local-only')).toBeVisible();
  // Nothing the missing grant covers was asked of the linked server.
  expect(refusedPeerRequests).toEqual([]);
});

test('Notifications lives in Settings and old links still open it', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.goto('/?tab=notifications');
  const subtab = page.getByRole('tab', { name: 'Notifications', exact: true });
  await expect(subtab).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByRole('button', { name: 'Add channel', exact: true })).toBeVisible();
  await expect(page.getByTestId('nav-notifications')).toHaveCount(0);
  await expect(page.getByTestId('nav-settings')).toHaveAttribute('aria-current', 'page');
  await selectSettingsSubtab(page, 'General');
  await expect(page.getByRole('tab', { name: 'General', exact: true })).toHaveAttribute('aria-selected', 'true');
});

test('the device language overrides the server default until it is cleared', async ({ page }) => {
  await installAetherFlowMocks(page, { preserveStorage: true });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: { language: 'de', setupCompleted: true } }));
  await page.goto('/login');
  await page.evaluate(() => localStorage.clear());
  await openSettings(page, 'Darstellung & Gerät');
  const html = page.locator('html');
  const language = page.locator('#settings-device-language');
  await expect(html).toHaveAttribute('lang', 'de');
  await expect(language).toHaveValue('');
  await expect(language.locator('option').first()).toHaveText('Servervorgabe (Deutsch)');
  expect(await page.evaluate(() => localStorage.getItem('aetherflow-language'))).toBeFalsy();
  await language.selectOption('fr');
  await expect(html).toHaveAttribute('lang', 'fr');
  await expect(language).toHaveValue('fr');
  expect(await page.evaluate(() => localStorage.getItem('aetherflow-language'))).toBe('fr');
  await expect(page.locator('header.af-header').getByRole('combobox')).toHaveCount(0);
  await language.selectOption('');
  await expect(html).toHaveAttribute('lang', 'de');
  await page.reload();
  await expect(html).toHaveAttribute('lang', 'de');
});

test('the sidebar pin stays in step between its Settings switch and the logo button', async ({ page }) => {
  await installAetherFlowMocks(page);
  await openSettings(page, APPEARANCE);
  const pin = page.getByRole('switch', { name: 'Pin the desktop sidebar' });
  const logo = page.getByRole('button', { name: /^AetherFlow: / });
  await expect(pin).toHaveAttribute('aria-checked', 'false');
  // The switch holds no text, so its drawn track is all there is to see.
  expect(await pin.evaluate(el => getComputedStyle(el).display)).toContain('flex');
  await pin.click();
  await expect(logo).toHaveAttribute('aria-expanded', 'true');
  await logo.click();
  await expect(pin).toHaveAttribute('aria-checked', 'false');
});

test('Updates saves the channel, rechecks and offers one install action', async ({ page }) => {
  await installAetherFlowMocks(page);
  let server: Record<string, unknown> = { updateChannel: 'stable', language: 'en', setupCompleted: true };
  let checks = 0;
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: server }));
  await page.route('**/api/v1/admin/settings', route => {
    server = { ...server, ...(route.request().postDataJSON() as Record<string, unknown>) };
    return route.fulfill({ json: { success: true } });
  });
  await page.route('**/api/v1/auth/system/update/check', route => {
    checks++;
    return route.fulfill({ json: {
      currentVersion: '4.0.3', latestVersion: '4.1.0', updateAvailable: true,
      message: 'Fixes the queue worker.', url: '',
    } });
  });
  await page.route('**/api/v1/auth/system/update/status*', route => route.fulfill({ json: { state: 'idle' } }));
  // The updater is only polled, and an install offered, once the runner answers.
  await page.route('**/api/v1/admin/network/status', route => route.fulfill({
    json: { platform: 'linux', runner_available: true },
  }));
  await openSettings(page, 'Updates');
  await expect(page.getByRole('heading', { name: 'System updates', exact: true })).toBeVisible();
  await expect(page.getByText('4.1.0', { exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Check for updates', exact: true })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Install update', exact: true })).toBeEnabled();
  // The closed confirmation dialog keeps its own primary action in the DOM.
  await expect(page.locator('#main-content .af-btn-primary').filter({ visible: true })).toHaveText(['Install update']);
  await expect(page.getByText('Fixes the queue worker.')).toBeHidden();
  await page.getByText('Release notes', { exact: true }).click();
  await expect(page.getByText('Fixes the queue worker.')).toBeVisible();
  await expect(page.getByRole('radio')).toHaveCount(2);
  await expect(page.getByRole('radio', { name: 'Stable', exact: true })).toBeChecked();
  // The native radio stays the control; the drawn glyph is its next sibling.
  await expect(page.locator('#main-content input[type="radio"].af-set-radio-input + span.af-set-radio[aria-hidden="true"]')).toHaveCount(2);
  // The chip names the channel in one neutral tone, and an idle updater has no details line.
  const channelChip = page.locator('#main-content .af-set-hero-title .af-v2-chip');
  await expect(channelChip).toHaveText('Stable');
  expect(await channelChip.getAttribute('data-tone')).toBeNull();
  await expect(page.locator('#main-content .af-set-updates-diag')).toHaveCount(0);
  const before = checks;
  await page.getByRole('radio', { name: 'Nightly', exact: true }).check();
  await expect(page.getByRole('button', { name: 'Install update', exact: true })).toBeDisabled();
  await page.getByRole('button', { name: 'Save channel', exact: true }).click();
  await expect.poll(() => server.updateChannel).toBe('nightly');
  await expect.poll(() => checks).toBeGreaterThan(before);
  await expect(page.getByRole('button', { name: 'Install update', exact: true })).toBeEnabled();
});

test('FlowAI distinguishes configured providers and opens the requested setup field', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-neon', geminiApiKey: '****', openaiApiKey: '****', anthropicApiKey: '****',
    lmStudioEndpoint: '', setupCompleted: true,
  } }));
  await page.goto('/?tab=ai');
  const picker = await openFlowAiPicker(page);
  await expect(picker.radio('gemini')).toHaveAttribute('aria-checked', 'true');
  await expect(picker.radio('lm-studio')).toHaveCount(0);
  for (const id of ['gemini-4-neon', 'gemini-4-carbon', 'gemini-4-hydrogen', 'gemini-3.8-flash', 'gemini-3.5-flash-lite']) {
    await expect(page.locator(`#flowai-models option[value="${id}"]`)).toHaveCount(1);
  }
  await expect(page.locator('#flowai-models option[value="gemini-4-argon"]')).toHaveCount(0);
  await picker.radio('anthropic').click();
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('claude-sonnet-5-5');
  for (const id of ['claude-sonnet-5-5', 'claude-opus-5-5', 'claude-fable-5-2', 'claude-haiku-5-5']) {
    await expect(page.locator(`#flowai-models option[value="${id}"]`)).toHaveCount(1);
  }
  await picker.radio('openai').click();
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('gpt-6.2-sol');
  for (const id of ['gpt-6.2-sol', 'gpt-6.2-astra', 'gpt-6.1-terra', 'gpt-6-luna', 'chat-latest']) {
    await expect(page.locator(`#flowai-models option[value="${id}"]`)).toHaveCount(1);
  }
  const setup = picker.popover.getByRole('button', { name: 'Manage providers in Settings', exact: true });
  await setup.focus();
  await page.keyboard.press('Enter');
  const selected = page.getByRole('tab', { name: 'FlowAI', exact: true });
  await expect(selected).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByLabel('OpenAI API key', { exact: true })).toBeFocused();
  await page.getByTestId('nav-ai').click();
  const reopened = await openFlowAiPicker(page);
  await reopened.popover.getByRole('button', { name: 'Manage providers in Settings', exact: true }).click();
  await expect(selected).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByLabel('Gemini API key', { exact: true })).toBeFocused();
});

test('FlowAI shows a single setup action before the first provider is configured', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    configuredAiProviders: [], setupCompleted: true,
  } }));
  await page.goto('/?tab=ai');
  const setupCard = page.locator('.af-v2-setup-card');
  const setup = page.getByRole('button', { name: 'Set up a provider', exact: true });
  await expect(setupCard).toBeVisible();
  await expect(setup).toHaveCount(1);
  await expect(setup).toBeVisible();
  await expect(page.getByRole('button', { name: 'Configure in Settings', exact: true })).toHaveCount(0);
  // B3-3: once the catalog has loaded with no ready provider, no welcome composer renders
  // and the setup panel sits directly under the welcome lede.
  await expect(page.locator('.af-v2-welcome-composer')).toHaveCount(0);
  await expect(page.getByLabel('Message FlowAI')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toHaveCount(0);
  await expect(page.locator('.af-v2-sugg-card')).toHaveCount(0);
  const setupDirectlyUnderLede = await page.evaluate(() => {
    const lede = document.querySelector('.af-v2-welcome-lede');
    return Boolean(lede?.nextElementSibling?.matches('.af-v2-setup-card'));
  });
  expect(setupDirectlyUnderLede, 'setup card sits directly under .af-v2-welcome-lede').toBe(true);
  await setup.click();
  await expect(page.getByRole('tab', { name: 'FlowAI', exact: true })).toHaveAttribute('aria-selected', 'true');
});

test('FlowAI settings report key state truthfully and test the values on the page', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiProvider: '', aiModel: 'gemini-4-neon', geminiApiKey: '****1234', openaiApiKey: '',
    anthropicApiKey: '****9f2a', anthropicEndpoint: '', ollamaEndpoint: 'http://10.0.0.5:11434',
    lmStudioEndpoint: '', configuredAiProviders: ['gemini', 'anthropic'], claudeCliEnabled: false, codexCliEnabled: false,
    geminiAcpEnabled: false, geminiAcpAgent: 'gemini', setupCompleted: true,
  } }));
  const tests: Record<string, unknown>[] = [];
  page.on('request', request => {
    if (new URL(request.url()).pathname === '/api/v1/admin/settings/test-ai') tests.push(request.postDataJSON());
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /FlowAI/ }).click();
  for (const group of ['Subscription CLIs', 'Cloud APIs', 'Local runtimes']) {
    await expect(page.getByRole('heading', { name: group, exact: true })).toBeVisible();
  }
  await expect(page.locator('[data-testid^="provider-row-"]')).toHaveCount(9);
  const gemini = page.getByTestId('provider-row-gemini');
  await expect(gemini.getByText('Saved (••••1234)')).toBeVisible();
  const openai = page.getByTestId('provider-row-openai');
  await expect(openai.getByText('Not configured').first()).toBeVisible();
  await expect(page.getByLabel('OpenAI API key', { exact: true })).toHaveCount(0);

  await openai.getByRole('button', { name: 'More actions for OpenAI' }).click();
  await openai.getByRole('button', { name: 'Edit settings' }).click();
  await page.getByLabel('OpenAI API key', { exact: true }).fill('sk-typed-not-saved');
  await expect(openai.getByTestId('key-status-openai')).toHaveText('New key, not saved yet');
  await openai.getByRole('button', { name: 'Test OpenAI' }).click();
  await expect(openai.getByRole('status')).toHaveText('OpenAI answered the test.');
  expect(tests.at(-1)).toMatchObject({ provider: 'openai', openai_api_key: 'sk-typed-not-saved' });
  expect(tests.at(-1)).not.toHaveProperty('gemini_api_key');

  await gemini.getByRole('button', { name: 'More actions for Google Gemini' }).click();
  await gemini.getByRole('button', { name: 'Clear saved key' }).click();
  await expect(gemini.getByText('Will be cleared on save')).toBeVisible();

  const claude = page.getByTestId('provider-row-claude-cli');
  await claude.getByRole('button', { name: 'Test Claude Code CLI' }).click();
  await expect(claude.getByRole('alert')).toContainText('AI_PROVIDER_DISABLED');
  expect(tests.at(-1)).toMatchObject({ provider: 'claude-cli', claude_cli_enabled: false });
  await claude.getByRole('button', { name: 'More actions for Claude Code CLI' }).click();
  await claude.getByRole('button', { name: 'Edit settings' }).click();
  await expect(claude.getByTestId('flowai-login-command')).toContainText('claude auth login');
  await claude.getByLabel('Use Claude Code CLI').check();
  await expect(claude.getByRole('alert')).toHaveCount(0);
  await claude.getByRole('button', { name: 'Test Claude Code CLI' }).click();
  await expect(claude.getByRole('status')).toHaveText('Claude Code CLI answered the test.');
  expect(tests.at(-1)).toMatchObject({ provider: 'claude-cli', claude_cli_enabled: true });

  // A cleared endpoint is sent as empty, so the default address is tested, not the saved one.
  const ollama = page.getByTestId('provider-row-ollama');
  await ollama.getByRole('button', { name: 'More actions for Ollama' }).click();
  await ollama.getByRole('button', { name: 'Edit settings' }).click();
  await expect(page.locator('#ollamaEndpoint')).toHaveValue('http://10.0.0.5:11434');
  await page.locator('#ollamaEndpoint').fill('');
  await ollama.getByRole('button', { name: 'Test Ollama' }).click();
  await expect.poll(() => tests.at(-1)).toMatchObject({ provider: 'ollama', endpoint: '', ollama_endpoint: '' });
});

test('FlowAI settings block a mismatched default model and a keyed endpoint move', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiProvider: 'gemini', aiModel: 'gemini-4-neon', geminiApiKey: '****', anthropicApiKey: '****',
    anthropicEndpoint: '', configuredAiProviders: ['gemini', 'anthropic'], setupCompleted: true,
  } }));
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /FlowAI/ }).click();
  const save = page.getByRole('button', { name: 'Save Configuration' });
  const model = page.getByLabel('Default model');
  await expect(model).toHaveValue('gemini-4-neon');
  for (const id of ['gemini-4-neon', 'gemini-4-carbon', 'gemini-4-hydrogen', 'gemini-3.8-flash', 'gemini-3.5-flash-lite']) {
    await expect(page.locator(`#flowai-default-model option[value="${id}"]`)).toHaveCount(1);
  }
  for (const outdated of ['gemini-4-argon', 'gemini-3.6-flash']) {
    await expect(page.locator(`#flowai-default-model option[value="${outdated}"]`)).toHaveCount(0);
  }
  await page.getByLabel('Default provider').selectOption('');
  await expect(page.locator('#flowai-default-model optgroup')).toHaveCount(3);
  for (const label of ['Google Gemini', 'OpenAI', 'Anthropic Claude']) {
    await expect(page.locator(`#flowai-default-model optgroup[label="${label}"]`)).toHaveCount(1);
  }
  for (const id of [
    'gemini-4-neon', 'gemini-4-carbon', 'gemini-4-hydrogen', 'gemini-3.8-flash', 'gemini-3.5-flash-lite',
    'gpt-6.2-sol', 'gpt-6.2-astra', 'gpt-6.1-terra', 'gpt-6-luna', 'chat-latest',
    'claude-sonnet-5-5', 'claude-opus-5-5', 'claude-fable-5-2', 'claude-haiku-5-5',
  ]) {
    await expect(page.locator(`#flowai-default-model option[value="${id}"]`)).toHaveCount(1);
  }
  await page.getByLabel('Default provider').selectOption('gemini');
  await model.selectOption('custom model');
  const custom = page.getByLabel('Custom model ID');
  await custom.fill('');
  const required = page.locator('#main-content .af-set-prov-invalid').filter({ hasText: 'Enter a model identifier' });
  await expect(required).toBeVisible();
  await expect(required).toHaveAttribute('role', 'status');
  await expect(custom).toHaveAttribute('aria-invalid', 'true');
  await expect(save).toBeDisabled();
  await custom.fill('gpt-6.2-sol');
  await expect(custom).toHaveAttribute('aria-invalid', 'true');
  await expect(model).toHaveAttribute('aria-invalid', 'true');
  await expect(save).toBeDisabled();
  await model.selectOption('gemini-3.8-flash');
  await expect(custom).toHaveCount(0);
  await expect(save).toBeEnabled();

  const row = page.getByTestId('provider-row-anthropic-local');
  await row.getByRole('button', { name: 'More actions for Anthropic-compatible' }).click();
  await row.getByRole('button', { name: 'Edit settings' }).click();
  await row.getByLabel('Anthropic-compatible endpoint').fill('http://127.0.0.1:8089');
  await expect(page.getByTestId('anthropic-endpoint-guard').first()).toBeVisible();
  await expect(save).toBeDisabled();
});

for (const [id, field] of [
  ['gemini', '#geminiApiKey'], ['openai', '#openaiApiKey'], ['anthropic', '#anthropicApiKey'],
  ['ollama', '#ollamaEndpoint'], ['lm-studio', '#lmStudioEndpoint'], ['anthropic-local', '#anthropicEndpoint'],
  ['claude-cli', '#claudeCliEnabled'], ['codex-cli', '#codexCliEnabled'], ['gemini-acp', '#geminiAcpEnabled'],
] as const) {
  test(`the ${id} setup link expands and focuses its provider row`, async ({ page }) => {
    await installAetherFlowMocks(page);
    await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
      json: aiCatalog([{ id, kind: 'cloud', models: ['fixture-model'] }]),
    }));
    await page.route('**/api/v1/auth/ai/chat', route => route.fulfill({
      status: 409, json: { code: 'AI_PROVIDER_DISABLED', message: 'The provider is disabled' },
    }));
    await page.route('**/api/v1/auth/ai/support', route => route.fulfill({
      status: 409, json: { code: 'AI_PROVIDER_DISABLED', message: 'The provider is disabled' },
    }));
    await page.goto('/?tab=ai');
    const picker = await openFlowAiPicker(page);
    await expect(picker.radio(id)).toHaveAttribute('aria-checked', 'true');
    await page.keyboard.press('Escape');
    await expect(picker.popover).toBeHidden();
    await page.getByLabel('Message FlowAI').fill('Hello');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByRole('alert')).toContainText('is turned off');
    await page.locator('.af-v2-failure').getByRole('button', { name: /^Configure / }).click();
    await expect(page.getByRole('tab', { name: /FlowAI/ })).toHaveAttribute('aria-selected', 'true');
    await expect(page.locator(field)).toBeFocused();
  });
}

test('FlowAI chat takes providers and models from the catalog', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({ json: aiCatalog([
    { id: 'claude-cli', kind: 'cli', models: ['sonnet', 'opus'] },
    { id: 'ollama', kind: 'local', models: ['qwen3-coder'] },
    { id: 'openai', kind: 'cloud', models: ['gpt-6.2-sol'], selectable: false },
  ]) }));
  const bodies: Record<string, unknown>[] = [];
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)$/, route => {
    bodies.push(route.request().postDataJSON());
    return route.fulfill({ status: 424, json: { code: 'AI_CLI_NOT_LOGGED_IN', message: 'The CLI is signed out' } });
  });
  await page.goto('/?tab=ai');
  const picker = await openFlowAiPicker(page);
  await expect(picker.radio('claude-cli')).toHaveAttribute('aria-checked', 'true');
  await expect(picker.radio('openai')).toHaveCount(0);
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('sonnet');
  await picker.radio('ollama').click();
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('qwen3-coder');
  await picker.radio('claude-cli').click();
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('sonnet');
  await page.keyboard.press('Escape');
  await expect(picker.popover).toBeHidden();
  await page.getByLabel('Message FlowAI').fill('Hello');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByRole('alert')).toContainText("isn't signed in");
  expect(bodies.at(-1)).toMatchObject({ provider: 'claude-cli', model: 'sonnet' });
  await page.getByRole('button', { name: 'Configure Claude Code CLI' }).click();
  await expect(page.locator('#claudeCliEnabled')).toBeFocused();
});

test('member chat offers only permitted providers and sends chat without telemetry', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-neon', permittedAiProviders: ['ollama', 'lm-studio', 'anthropic-local'], setupCompleted: true,
  } }));
  const requests: string[] = [];
  await page.route('**/api/v1/auth/ai/*', async route => {
    if (route.request().method() === 'GET') {
      await route.fallback();
      return;
    }
    requests.push(new URL(route.request().url()).pathname);
    const body = route.request().postDataJSON();
    expect(body.provider).toBe('ollama');
    expect(body).not.toHaveProperty('metrics_snapshot');
    expect(body).not.toHaveProperty('system_logs');
    await route.fulfill({ json: { reply: 'The queue is idle.' } });
  });
  await page.goto('/?tab=ai');
  const memberHelp = page.locator('.af-v2-member-help');
  await expect(memberHelp.getByRole('heading', { name: 'Choose a provider to start', exact: true })).toBeVisible();
  await expect(memberHelp.getByText(/You can chat with local models/)).toBeVisible();
  await expect(memberHelp.getByRole('button')).toHaveCount(0);
  // B4-2 / B2-1 (r7): with selectable providers and none chosen, the member's chip stays
  // the actionable amber "Choose a provider".
  const chip = page.locator('#flowai-model-chip');
  await expect(chip).toHaveText('Choose a provider');
  await expect(chip).toHaveAttribute('data-tone', 'warn');
  await expect(chip).toBeEnabled();
  await expect(chip.locator('.af-v2-flowai-chip-caret')).toHaveCount(1);
  await expect(memberHelp.locator('.af-v2-member-help-sub')).toHaveCount(0);
  await expect(memberHelp).not.toContainText('Choose a provider to send a message.');
  await expect(memberHelp).toContainText('Use Choose a provider at the top of the chat.');
  await expect(page.getByRole('button', { name: /Configure |AI settings|Manage providers|Set up a provider/i })).toHaveCount(0);
  await expect(page.getByRole('switch', { name: 'Attach live telemetry and service health' })).toHaveCount(0);
  await expect(page.getByLabel('Attach live telemetry and service health')).toHaveCount(0);
  // B4-2 / B3-3 (r6): members see member welcome lede and status line without approval wording.
  await expect(page.locator('.af-v2-welcome-lede')).toHaveText(
    'Ask FlowAI questions on This server. An administrator manages live telemetry and service changes.',
  );
  await expect(page.locator('.af-v2-welcome-lede .af-v2-welcome-host')).toHaveText('This server');
  await expect(page.locator('.af-v2-ctxline')).toContainText('This server');
  await expect(page.locator('.af-v2-ctxline')).not.toContainText('Changes need your approval');
  await expect(page.locator('.af-v2-ctxline > span')).toHaveCount(1);
  // B3-3: before a permitted provider is chosen, no welcome composer renders and the member
  // help panel sits directly under the welcome lede.
  await expect(page.locator('.af-v2-welcome-composer')).toHaveCount(0);
  await expect(page.getByLabel('Message FlowAI')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toHaveCount(0);
  const memberHelpDirectlyUnderLede = await page.evaluate(() => {
    const lede = document.querySelector('.af-v2-welcome-lede');
    return Boolean(lede?.nextElementSibling?.matches('.af-v2-member-help'));
  });
  expect(memberHelpDirectlyUnderLede, 'member help panel sits directly under .af-v2-welcome-lede').toBe(true);
  const picker = await openFlowAiPicker(page);
  await expect(picker.popover.locator('.af-v2-picker-help')).toContainText(/You can chat with local models/);
  await expect(picker.providers).toBeVisible();
  await expect(picker.radio('gemini')).toHaveCount(0);
  await picker.radio('ollama').click();
  await expect(picker.popover.getByLabel('Inference model ID')).toHaveValue('llama3.2:latest');
  await page.keyboard.press('Escape');
  await expect(picker.popover).toBeHidden();
  const memberComposer = page.getByLabel('Message FlowAI');
  await expect(memberComposer).toHaveAttribute('placeholder', 'Ask FlowAI a question…');
  await memberComposer.fill('How is the queue?');
  const send = page.getByRole('button', { name: 'Send', exact: true });
  await expect(send).toBeEnabled();
  await send.click();
  await expect(page.getByRole('log')).toContainText('The queue is idle.');
  await expect(page.locator('.af-v2-disclaimer-full')).toHaveText('FlowAI can make mistakes.');
  await expect(page.locator('.af-v2-disclaimer-short')).toHaveText('FlowAI can make mistakes.');
  expect(requests).toEqual(['/api/v1/auth/ai/chat']);
});

for (const editWhileSaving of [false, true]) {
  test(`a successful Settings save rejects older polls${editWhileSaving ? ' and preserves newer edits' : ''}`, async ({ page }) => {
    await page.clock.install({ time: new Date('2026-11-17T11:59:00Z') });
    await page.clock.pauseAt(new Date('2026-11-17T12:00:00Z'));
    await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
    let server = { timezone: 'UTC', language: 'en', defaultDashboard: 'overview', setupCompleted: true };
    const pollStarted = deferred();
    const releasePoll = deferred();
    const pollFinished = deferred();
    const saveStarted = deferred();
    const releaseSave = deferred();
    let holdPoll = false;
    let initialReads = 0;
    await page.route('**/api/v1/auth/settings', async route => {
      const snapshot = { ...server };
      if (holdPoll) {
        holdPoll = false;
        pollStarted.resolve();
        await releasePoll.promise;
        await route.fulfill({ json: snapshot });
        pollFinished.resolve();
      } else {
        await route.fulfill({ json: snapshot });
        initialReads++;
      }
    });
    await page.route('**/api/v1/admin/settings', async route => {
      expect(route.request().method()).toBe('PUT');
      const payload = route.request().postDataJSON() as typeof server;
      expect(payload.timezone).toBe('Europe/Berlin');
      saveStarted.resolve();
      await releaseSave.promise;
      server = { ...server, ...payload };
      await route.fulfill({ json: { success: true } });
    });
    await page.goto('/?tab=settings');
    const timezone = page.getByLabel('Timezone', { exact: true });
    const save = page.getByRole('button', { name: /^Save settings$/i });
    await expect(timezone).toHaveValue('UTC');
    await expect(save).toBeDisabled();
    await expect.poll(() => initialReads).toBeGreaterThanOrEqual(2);
    await page.clock.runFor(50);
    holdPoll = true;
    await page.clock.runFor(30_001);
    await pollStarted.promise;
    await timezone.fill('Europe/Berlin');
    await save.click();
    try {
      await saveStarted.promise;
      if (editWhileSaving) await timezone.fill('America/New_York');
    } finally {
      releaseSave.resolve();
    }
    await expect(page.getByRole('status').filter({ hasText: /^Settings saved$/ })).toBeVisible();
    await expect(timezone).toHaveValue(editWhileSaving ? 'America/New_York' : 'Europe/Berlin');
    releasePoll.resolve();
    await pollFinished.promise;
    await page.clock.runFor(50);
    await expect(timezone).toHaveValue(editWhileSaving ? 'America/New_York' : 'Europe/Berlin');
    expect(server.timezone).toBe('Europe/Berlin');
    if (editWhileSaving) {
      await expect(save).toBeEnabled();
      await timezone.fill('Europe/Berlin');
    }
    await expect(save).toBeDisabled();
  });
}

test('a delayed shell Settings bootstrap cannot replace an acknowledged save', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });
  let server = { timezone: 'Etc/UTC', language: 'en', defaultDashboard: 'overview', setupCompleted: true };
  const shellStarted = deferred();
  const releaseShell = deferred();
  const shellFinished = deferred();
  const remountStarted = deferred();
  const releaseRemount = deferred();
  let firstRead = true;
  let holdRemount = false;
  await page.route('**/api/v1/auth/settings', async route => {
    const snapshot = { ...server };
    if (firstRead) {
      firstRead = false;
      shellStarted.resolve();
      await releaseShell.promise;
      await route.fulfill({ json: snapshot });
      shellFinished.resolve();
    } else if (holdRemount) {
      holdRemount = false;
      remountStarted.resolve();
      await releaseRemount.promise;
      await route.fulfill({ json: snapshot });
    } else {
      await route.fulfill({ json: snapshot });
    }
  });
  await page.route('**/api/v1/admin/settings', async route => {
    server = { ...server, ...route.request().postDataJSON() as typeof server };
    await route.fulfill({ json: { success: true } });
  });
  try {
    await page.goto('/');
    await shellStarted.promise;
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Settings', exact: true }).first().click();
    const timezone = page.getByLabel('Timezone', { exact: true });
    await expect(timezone).toHaveValue('Etc/UTC');
    await timezone.fill('Europe/Berlin');
    await page.getByRole('button', { name: /^Save settings$/i }).click();
    await expect(page.getByRole('status').filter({ hasText: /^Settings saved$/ })).toBeVisible();
    await expect(timezone).toHaveValue('Europe/Berlin');
    releaseShell.resolve();
    await shellFinished.promise;
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await page.getByRole('button', { name: 'Overview', exact: true }).first().click();
    await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();
    holdRemount = true;
    await page.getByRole('button', { name: 'Settings', exact: true }).first().click();
    await remountStarted.promise;
    // With the remount's GET still held, this is the shared accepted baseline.
    await expect(timezone).toHaveValue('Europe/Berlin');
    expect(server.timezone).toBe('Europe/Berlin');
  } finally {
    releaseShell.resolve();
    releaseRemount.resolve();
  }
});

for (const conflicts of [1, 2]) {
  test(`a save that loses a race ${conflicts === 1 ? 'is reapplied over the newer settings' : 'twice keeps the draft and says so'}`, async ({ page }) => {
    await installAetherFlowMocks(page);
    let server = { revision: 7, timezone: 'UTC', language: 'en', baseDomain: '', setupCompleted: true };
    const writes: Array<typeof server> = [];
    await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: server }));
    await page.route('**/api/v1/admin/settings', route => {
      const payload = route.request().postDataJSON() as typeof server;
      writes.push(payload);
      if (writes.length <= conflicts) {
        // Another administrator saved a different field first.
        server = { ...server, revision: server.revision + 1, baseDomain: `other-${writes.length}.example.com` };
        return route.fulfill({ status: 409, json: { code: 'SETTINGS_CHANGED', message: 'Settings changed' } });
      }
      server = { ...payload, revision: server.revision + 1 };
      return route.fulfill({ json: { message: 'Settings saved successfully', revision: server.revision } });
    });
    await page.goto('/?tab=settings');
    const timezone = page.getByLabel('Timezone', { exact: true });
    const domain = page.locator('#main-content').getByLabel('Base domain', { exact: true });
    const save = page.getByRole('button', { name: 'Save settings', exact: true });
    await expect(timezone).toHaveValue('UTC');
    await timezone.fill('Europe/Berlin');
    await save.click();

    const outcome = conflicts === 1 ? /^Settings saved$/ : /Settings changed on the server while saving/;
    await expect(page.getByText(outcome)).toBeVisible();
    expect(writes.map(write => [write.revision, write.timezone, write.baseDomain])).toEqual([
      [7, 'Europe/Berlin', ''],
      [8, 'Europe/Berlin', 'other-1.example.com'],
    ]);
    await expect(timezone).toHaveValue('Europe/Berlin');
    await expect(domain).toHaveValue(`other-${conflicts}.example.com`);
    if (conflicts === 1) await expect(save).toBeDisabled();
    else await expect(save).toBeEnabled();
  });
}

test('enrolls the authenticator through the CSRF-protected setup action', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true });
  let method = '';
  let csrf = '';
  await page.route('**/api/v1/auth/user/2fa/setup', route => {
    method = route.request().method();
    csrf = route.request().headers()['x-csrf-token'];
    return route.fulfill({ json: { secret: 'MOCK', otpauth_uri: 'otpauth://totp/Example?secret=MOCK' } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Security.*2FA/i }).click();
  await page.getByRole('button', { name: 'Enroll authenticator' }).click();
  const dialog = page.getByRole('dialog', { name: 'Enroll TOTP authenticator' });
  await expect(dialog.getByText('MOCK', {exact:true})).toBeVisible();
  // A long setup key wraps; it keeps a named group without adding an extra tab stop.
  const key = dialog.locator('code.af-set-copy-value');
  await expect(key).not.toHaveAttribute('tabindex');
  await expect(key).toHaveAttribute('role', 'group');
  await expect(key).toHaveAccessibleName('Or enter the setup key by hand:');
  expect(await key.textContent()).toBe('MOCK');
  await expect(dialog.locator('[role="img"] svg')).toBeVisible();
  expect(method).toBe('POST');
  expect(csrf).toBeTruthy();
});

test('forced MFA enrollment renders the server enrollment URI after password sign-in', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: false });
  await page.route('**/api/v1/public/auth/login', route =>
    route.fulfill({ json: { requires_mfa_setup: true } }));
  await page.route('**/api/v1/auth/user/2fa/setup', route => {
    expect(route.request().method()).toBe('POST');
    expect(route.request().headers()['x-csrf-token']).toBeTruthy();
    return route.fulfill({ json: { otpauth_uri: 'otpauth://totp/Example?secret=TEST' } });
  });
  await page.goto('/login');
  await page.locator('#username').fill('fixture-user');
  await page.locator('#password').fill('fixture-password');
  await page.locator('button[type=submit]').click();
  await expect(page.locator('#mfa-code')).toBeVisible();
  await expect(page.locator('.af-qr svg')).toBeVisible();
});

test('bulk session revocation targets only explicitly non-current session families', async ({ page }) => {
  await installAetherFlowMocks(page);
  const families = [
    { jti: 'current', is_current: true }, { jti: 'legacy' },
    { jti: 'first', is_current: false }, { jti: 'second', is_current: false },
  ];
  const deleted: string[] = [];
  await page.route('**/api/v1/auth/sessions', route =>
    route.fulfill({ json: { sessions: families.filter(item => !deleted.includes(item.jti)) } }));
  await page.route('**/api/v1/auth/sessions/*', route => {
    expect(route.request().method()).toBe('DELETE');
    deleted.push(new URL(route.request().url()).pathname.split('/').pop()!);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Security.*2FA/i }).click();
  const revoke = page.getByRole('button', { name: 'Revoke all other sessions' });
  await revoke.click();
  await expect(revoke).toBeDisabled();
  await expect.poll(() => deleted).toEqual(['first', 'second']);
  await expect(page.getByText(/current.*Current session/)).toBeVisible();
});

test('the profile footer says whether the email edit is saved and only then offers the update', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await openSettings(page, 'Security & 2FA');
  const update = page.getByRole('button', { name: 'Update profile', exact: true });
  const state = page.locator('#main-content .af-set-foot').filter({ has: update }).getByRole('status');
  const email = page.getByLabel('Email address', { exact: true });
  const error = page.locator('#settings-profile-email-error');
  await expect(state).toHaveText('Up to date');
  await expect(update).toBeDisabled();
  await expect(update).not.toHaveClass(/af-btn-primary/);

  await email.fill('alex.new@example.com');
  await expect(state).toHaveText('Unsaved changes');
  await expect(update).toBeEnabled();
  await expect(update).toHaveClass(/af-btn-primary/);

  await email.fill('alex.example.com');
  await expect(update).toBeDisabled();
  await expect(update).toHaveAttribute('title', 'Enter a valid email address');
  await expect(email).toHaveAttribute('aria-invalid', 'true');
  await expect(error).toHaveText('Enter a valid email address');
  await expect(error).toHaveAttribute('role', 'status');

  await email.fill('alex@example.com');
  await expect(state).toHaveText('Up to date');
  await expect(update).toBeDisabled();
  await expect(error).toHaveCount(0);

  // On a phone the state and the button share one row.
  await page.setViewportSize({ width: 390, height: 844 });
  const stateBox = (await state.boundingBox())!;
  const buttonBox = (await update.boundingBox())!;
  expect(stateBox.y).toBeLessThan(buttonBox.y + buttonBox.height);
  expect(buttonBox.y).toBeLessThan(stateBox.y + stateBox.height);
});

test('two-factor actions that need an authenticator are disabled while it is off', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { totpEnabled: false });
  await openSettings(page, 'Security & 2FA');
  const card = page.locator('section.af-section').filter({ has: page.locator('.af-set-totp-row') });
  const title = card.getByText('Authenticator app', { exact: true });
  await expect(title).toBeVisible();
  await expect(card.locator('span.af-set-totp-chip')).toHaveText('TOTP not enabled');
  const enroll = card.getByRole('button', { name: 'Enroll authenticator', exact: true });
  await expect(enroll).toBeEnabled();
  for (const name of ['Regenerate recovery codes', 'Disable TOTP']) {
    const action = card.getByRole('button', { name, exact: true });
    await expect(action).toBeDisabled();
    await expect(action).toHaveAttribute('title', 'TOTP not enabled');
  }
  // What it is, then the inputs, then the actions that use them.
  const code = card.getByLabel('Authenticator or recovery code', { exact: true });
  const tops = await Promise.all([title, code, enroll].map(async part => (await part.boundingBox())!.y));
  expect(tops[0]).toBeLessThan(tops[1]);
  expect(tops[1]).toBeLessThan(tops[2]);
});

test('selects a metadata scan directory from server listings without starting a scan', async ({ page }) => {
  await installAetherFlowMocks(page);
  const scans: string[] = [];
  await page.route('**/api/v1/auth/fs?*', route => {
    const path = new URL(route.request().url()).searchParams.get('path');
    return route.fulfill({ json: { directories: path === '/' ? ['media'] : ['series'] } });
  });
  await page.route('**/api/v1/admin/ai/metadata/status', route => route.fulfill({ json: { scanning: false } }));
  await page.route('**/api/v1/admin/ai/metadata/scan', route => {
    scans.push(route.request().postDataJSON().path);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /metadata/i }).click();
  await page.getByRole('button', { name: 'Browse directories' }).click();
  const picker = page.getByRole('dialog', { name: 'Browse directories' });
  await picker.getByRole('button', { name: 'media', exact: true }).click();
  await picker.getByRole('button', { name: 'series', exact: true }).click();
  await picker.getByRole('button', { name: 'Use this directory' }).click();
  await expect(page.getByLabel('Media directory')).toHaveValue('/media/series');
  expect(scans).toEqual([]);
  await page.getByRole('button', { name: 'Scan metadata' }).click();
  await expect.poll(() => scans).toEqual(['/media/series']);
});

test('a saved FlowAI thread keeps its Markdown on the phone canvas in both themes', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    aiModel: 'gemini-4-neon', geminiApiKey: '****', setupCompleted: true,
  } }));
  const reply = [
    'The queue has finished.', '', '```text', 'jobs: 0', '```', '',
    '| Worker | State |', '| --- | --- |', '| North | Idle |',
  ].join('\n');
  await page.route('**/api/v1/auth/ai/support', route => route.fulfill({ json: { reply } }));
  await page.goto('/?tab=ai');
  await page.getByLabel('Message FlowAI').fill('Check the worker queue');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const log = page.getByRole('log', { name: 'FlowAI conversation' });
  await expect(log.getByRole('cell', { name: 'Idle' })).toBeVisible();
  for (const theme of ['light', 'dark'] as const) {
    await page.evaluate(value => localStorage.setItem('aetherflow-theme', value), theme);
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.getByRole('heading', { name: 'Check the worker queue', exact: true })).toBeVisible();
    await expect(log.getByText('You', { exact: true })).toBeVisible();
    await expect(log.getByText('FlowAI', { exact: true })).toBeVisible();
    await expect(log.getByText('Check the worker queue', { exact: true })).toBeVisible();
    await expect(log.getByText('The queue has finished.', { exact: true })).toBeVisible();
    await expect(log.locator('pre code')).toHaveText(/jobs: 0/);
    await expect(log.getByRole('cell', { name: 'North' })).toBeVisible();
    const surfaces = log.locator('.af-markdown-preview');
    await expect(surfaces).toHaveCount(1);
    for (const surface of await surfaces.all()) await expect(surface).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
    await expect(page.locator('#flowai-model-popover')).toBeHidden();
    await expect(page.locator('#flowai-conversations-drawer')).toBeHidden();
    await expect(page.getByRole('button', { name: 'Conversations', exact: true })).toBeVisible();
    const firstTurn = await log.locator('article').first().boundingBox();
    expect(firstTurn!.y).toBeGreaterThanOrEqual(0);
    expect(firstTurn!.y + firstTurn!.height).toBeLessThan(844);
  }
});

test('backups show retention facts, restore guidance and delete behind a confirmation', async ({ page }) => {
  await installAetherFlowMocks(page);
  const newest = {
    filename: 'aetherflow_backup_20261120_040000.sqlite', size: 2048, checksum: 'a'.repeat(64),
    timestamp: '2026-11-20T04:00:00Z', app_version: '4.0.3', kind: 'sqlite-snapshot', verified: true,
    created_at: '2026-11-20T04:00:00Z', imported_at: null,
  };
  // An upload: only the time it arrived is known.
  const oldest = { ...newest, filename: 'aetherflow_backup_20261119_040000.sqlite', checksum: 'b'.repeat(64),
    timestamp: '2026-11-19T04:00:00Z', app_version: null, created_at: null,
    imported_at: '2026-11-19T04:00:00Z' };
  let backups = [newest, oldest];
  const deletes: Array<{ name: string; checksum: string | null; csrf: string | undefined }> = [];
  await page.route('**/api/v1/admin/backup/list', route => route.fulfill({ json: backups }));
  await page.route('**/api/v1/admin/backup/overview', route => route.fulfill({ json: {
    directory: '/var/lib/aetherflow/backups',
    retention: { maxBackups: 10, maxAgeDays: 7 },
    schedule: { mode: 'manual', optimalWindow: null, nextRunAt: null, lastRunAt: null, running: false },
    totals: { count: backups.length, bytes: backups.length * 2048 },
    latest: { filename: newest.filename, timestamp: newest.timestamp, size: newest.size },
    skipped: 1,
    restore: {
      command: 'sudo af backup restore <backup-filename> --apply',
      steps: [
        { id: 'preflight', description: 'Preview the restore.', command: 'sudo af backup restore <backup-filename>' },
        { id: 'restore', description: 'Restore the database.', command: 'sudo af backup restore <backup-filename> --apply' },
      ],
    },
  } }));
  await page.route('**/api/v1/admin/backup/aetherflow_backup_*', route => {
    expect(route.request().method()).toBe('DELETE');
    const url = new URL(route.request().url());
    const name = url.pathname.split('/').pop()!;
    deletes.push({ name, checksum: url.searchParams.get('checksum'), csrf: route.request().headers()['x-csrf-token'] });
    backups = backups.filter(item => item.filename !== name);
    return route.fulfill({ json: { message: 'Backup deleted', filename: name } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Backups/ }).click();

  const summary = page.getByTestId('backup-summary');
  await expect(summary).toContainText('2 of 10');
  await expect(summary).toContainText('Failed verification: 1');
  await expect(summary).toContainText('Not scheduled');
  await expect(page.locator('.af-btn-primary:visible')).toHaveCount(1);
  await expect(page.getByRole('button', { name: 'Run backup now', exact: true })).toBeEnabled();

  const table = page.getByRole('table', { name: 'Backup list' });
  await expect(table.locator('tbody tr')).toHaveCount(2);
  await expect(table.locator('tbody tr').first()).toContainText(newest.filename);
  await expect(table.locator('tbody tr').first()).toContainText('4.0.3');
  await expect(table.locator('tbody tr').first()).toContainText('aaaaaaaaaaaa…');
  await expect(table.locator('tbody tr').first()).toContainText('Verified');
  await expect(table.locator('tbody tr').first()).not.toContainText('Imported');
  await expect(table.locator('tbody tr').nth(1)).toContainText(/Imported .*2026/);
  await expect(table.locator('tbody tr').nth(1)).toContainText('Creation date unknown');

  await expect(page.getByTestId('backup-restore-steps')).toContainText('sudo af backup restore <backup-filename> --apply');
  await expect(page.getByTestId('backup-retention')).toContainText('10 newest backups');
  await expect(page.getByTestId('backup-directory')).toContainText('/var/lib/aetherflow/backups');
  // A manual schedule that never ran has no facts: the block is left out, not left empty.
  await expect(page.getByRole('region', { name: 'Automatic backup schedule' })).toBeVisible();
  await expect(page.getByTestId('backup-window')).toHaveCount(0);

  await table.getByRole('button', { name: `More actions for ${oldest.filename}` }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: /Delete this backup/ });
  await expect(confirm).toContainText(oldest.filename);
  expect(deletes).toHaveLength(0);
  await confirm.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect.poll(() => deletes.map(item => item.name)).toEqual([oldest.filename]);
  expect(deletes[0].csrf).toBeTruthy();
  expect(deletes[0].checksum).toBe(oldest.checksum);
  await expect(table.locator('tbody tr')).toHaveCount(1);
  await expect(summary).toContainText('1 of 10');
  // The server refuses to delete the only backup, so the action is unavailable.
  await table.getByRole('button', { name: `More actions for ${newest.filename}` }).click();
  await expect(page.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled();
});

test('single sign-on says why the issuer is unavailable instead of showing addresses', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/admin/oidc/provider', route => route.fulfill({ json: {
    issuer: null, discoveryUrl: null, authorizationEndpoint: null, tokenEndpoint: null,
    userinfoEndpoint: null, jwksUri: null, revocationEndpoint: null, introspectionEndpoint: null,
    deviceAuthorizationEndpoint: null, issuerUnavailableReason: 'PEER_REQUEST_WITHOUT_PUBLIC_URL',
    scopes: ['openid'], grantTypes: ['authorization_code'], pkce: ['S256'], signingAlg: 'RS256',
    googleLogin: { configured: false, redirectUri: null },
  } }));
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Single sign-on|OIDC/ }).click();

  await expect(page.getByTestId('oidc-issuer-unavailable')).toContainText('PUBLIC_URL or OIDC_ISSUER');
  await expect(page.getByTestId('oidc-issuer')).toHaveCount(0);
  await expect(page.getByTestId('oidc-discovery-url')).toHaveCount(0);
  const endpoints = page.getByTestId('oidc-endpoints');
  await endpoints.locator('summary').click();
  await expect(endpoints).toContainText('openid');
  await expect(endpoints).not.toContainText('Token endpoint');
});

test('single sign-on adds an app from a preset, shows its secret once, then edits and rotates it', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: {
    baseDomain: 'home.example.com', language: 'en', timezone: 'UTC', setupCompleted: true,
  } }));
  type Client = { id: string; name: string; redirect_uris: string[]; created_at: string; public: boolean; token_endpoint_auth_method: string };
  let clients: Client[] = [];
  const writes: Array<{ method: string; path: string; body: unknown }> = [];
  await page.route('**/api/v1/admin/oidc/clients**', route => {
    const method = route.request().method();
    const path = new URL(route.request().url()).pathname.replace('/api/v1/admin/oidc/clients', '');
    if (method === 'GET') return route.fulfill({ json: { clients } });
    const body = method === 'DELETE' || path.endsWith('/rotate-secret') ? null : route.request().postDataJSON();
    writes.push({ method, path, body });
    if (path.endsWith('/rotate-secret')) {
      return route.fulfill({ json: { client_id: 'client-1', client_secret: 'second-secret' } });
    }
    if (method === 'POST') {
      clients = [{ id: 'client-1', name: body.name, redirect_uris: body.redirect_uris,
        created_at: '2026-11-20 09:30:00', public: false, token_endpoint_auth_method: 'client_secret_basic' }];
      return route.fulfill({ status: 201, json: { client_id: 'client-1', client_secret: 'first-secret', ...body } });
    }
    if (method === 'PATCH') {
      clients = clients.map(client => ({ ...client, ...body }));
      return route.fulfill({ json: clients[0] });
    }
    clients = [];
    return route.fulfill({ json: { message: 'OIDC client removed' } });
  });
  await page.goto('/?tab=settings');
  await page.getByRole('tab', { name: /Single sign-on|OIDC/ }).click();

  await expect(page.getByTestId('oidc-issuer')).toContainText('https://aetherflow.example.com');
  // A value wraps instead of being cut, and keeps a named group without an extra tab stop.
  const issuer = page.getByTestId('oidc-issuer').locator('code.af-set-copy-value');
  await expect(issuer).not.toHaveAttribute('tabindex');
  await expect(issuer).toHaveAttribute('role', 'group');
  await expect(issuer).toHaveAccessibleName('Issuer');
  // The pane's copy rows use one icon-only button named after its field.
  await expect(page.getByTestId('oidc-issuer').getByRole('button', { name: 'Copy Issuer', exact: true }))
    .toHaveAttribute('title', 'Copy Issuer');
  await expect(page.getByTestId('oidc-discovery-url')).toContainText('/.well-known/openid-configuration');
  await expect(page.getByTestId('oidc-google')).toContainText('Not configured');
  await expect(page.getByText('No connected apps')).toBeVisible();

  await page.getByRole('button', { name: 'Add app', exact: true }).click();
  const wizard = page.getByRole('dialog');
  await wizard.locator('[data-preset="grafana"]').click();
  await expect(wizard.getByTestId('oidc-preset-hint')).toContainText('use_pkce');
  const redirects = wizard.getByLabel('Redirect URIs (one per line)');
  await expect(wizard.getByLabel('App name')).toHaveValue('Grafana');
  await expect(redirects).toHaveValue('https://grafana.home.example.com/login/generic_oauth');
  const create = wizard.getByRole('button', { name: 'Create app', exact: true });
  await redirects.fill('https://grafana.home.example.com/login/generic_oauth\nhttp://grafana.home.example.com/cb');
  await expect(wizard.getByTestId('oidc-redirect-errors')).toContainText('Line 2: Use https.');
  await expect(create).toBeDisabled();
  await redirects.fill('https://grafana.home.example.com/login/generic_oauth');
  await expect(wizard.getByTestId('oidc-redirect-errors')).toBeEmpty();
  await create.click();
  await expect(wizard.getByTestId('oidc-client-secret')).toContainText('first-secret');
  // The secret is rendered once, not also inside a dialog that is closed.
  await expect(page.getByTestId('oidc-credentials')).toHaveCount(1);
  const block = wizard.getByTestId('oidc-config-block');
  await expect(block).toContainText('OIDC_ISSUER=https://aetherflow.example.com');
  await expect(block).toContainText('OIDC_CLIENT_ID=client-1');
  await expect(block).toContainText('OIDC_SCOPES=openid profile email');
  const credentials = wizard.getByTestId('oidc-credentials');
  const foot = credentials.locator('.af-set-modal-foot');
  await expect(foot).toHaveCount(1);
  for (const name of ['Copy configuration', 'Download credentials', 'Done']) {
    await expect(foot.getByRole('button', { name, exact: true })).toBeVisible();
  }
  await expect(wizard.locator('.af-set-modal-foot').filter({ visible: true })).toHaveCount(1);
  await credentials.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(page.getByText('first-secret')).toHaveCount(0);
  expect(writes[0]).toEqual({ method: 'POST', path: '', body: {
    name: 'Grafana', redirect_uris: ['https://grafana.home.example.com/login/generic_oauth'], public: false,
  } });

  const row = page.getByTestId('oidc-client-row');
  await expect(row).toContainText('Confidential');
  await expect(row).toContainText('Redirect URIs: 1');
  const menu = row.getByRole('button', { name: 'More actions for Grafana' });
  await menu.click();
  await page.getByRole('button', { name: 'Edit', exact: true }).click();
  const editor = page.getByRole('dialog', { name: 'Edit app' });
  await expect(editor.getByRole('button', { name: 'Save changes' })).toBeDisabled();
  await editor.getByLabel('App name').fill('Grafana lab');
  await editor.getByRole('button', { name: 'Save changes' }).click();
  await expect(row).toContainText('Grafana lab');
  expect(writes[1]).toEqual({ method: 'PATCH', path: '/client-1', body: {
    name: 'Grafana lab', redirect_uris: ['https://grafana.home.example.com/login/generic_oauth'],
  } });

  await row.getByRole('button', { name: 'More actions for Grafana lab' }).click();
  await page.getByRole('button', { name: 'Rotate secret', exact: true }).click();
  const rotate = page.getByRole('dialog', { name: /Rotate this client secret/ });
  await expect(rotate).toContainText('Tokens already issued are not revoked.');
  await rotate.getByRole('button', { name: 'Rotate secret', exact: true }).click();
  const revealed = page.getByRole('dialog', { name: 'New client secret' });
  await expect(revealed.getByTestId('oidc-client-secret')).toContainText('second-secret');
  await expect(page.getByTestId('oidc-credentials')).toHaveCount(1);
  await revealed.getByRole('button', { name: 'Done', exact: true }).click();
  await expect(page.getByText('second-secret')).toHaveCount(0);

  await row.getByRole('button', { name: 'More actions for Grafana lab' }).click();
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  const remove = page.getByRole('dialog', { name: /Delete OIDC client/ });
  await expect(remove).toContainText('refresh tokens');
  await remove.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(row).toHaveCount(0);
  expect(writes.map(write => `${write.method} ${write.path}`)).toEqual([
    'POST ', 'PATCH /client-1', 'POST /client-1/rotate-secret', 'DELETE /client-1',
  ]);
});

test('Single sign-on configures, validates, updates, and clears Google sign-in', async ({ page }) => {
  await installAetherFlowMocks(page);
  let googleLogin = {
    configured: false,
    source: 'none' as 'none' | 'env' | 'database',
    redirectUri: null as string | null,
    clientId: '',
    hasClientSecret: false,
    allowedEmails: '',
    allowedDomains: '',
    envConfigured: false,
  };
  const writes: Array<{ method: string; csrf: string | undefined; body: Record<string, unknown> | null }> = [];
  await page.route('**/api/v1/admin/oidc/provider', route => route.fulfill({
    json: {
      issuer: 'https://aetherflow.example.com',
      issuerUnavailableReason: null,
      discoveryUrl: 'https://aetherflow.example.com/.well-known/openid-configuration',
      authorizationEndpoint: 'https://aetherflow.example.com/oauth/authorize',
      tokenEndpoint: 'https://aetherflow.example.com/oauth/token',
      userinfoEndpoint: 'https://aetherflow.example.com/oauth/userinfo',
      jwksUri: 'https://aetherflow.example.com/oauth/jwks',
      revocationEndpoint: 'https://aetherflow.example.com/oauth/revoke',
      introspectionEndpoint: 'https://aetherflow.example.com/oauth/introspect',
      deviceAuthorizationEndpoint: 'https://aetherflow.example.com/oauth/device/code',
      scopes: ['openid', 'profile', 'email'],
      grantTypes: ['authorization_code', 'refresh_token', 'urn:ietf:params:oauth:grant-type:device_code'],
      pkce: ['S256'],
      signingAlg: 'RS256',
      googleLogin,
    },
  }));
  await page.route('**/api/v1/admin/oidc/google', route => {
    const method = route.request().method();
    const csrf = route.request().headers()['x-csrf-token'];
    if (method === 'PUT') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      writes.push({ method, csrf, body });
      const normalize = (raw: unknown) =>
        String(raw ?? '')
          .split(/[\s,]+/)
          .map(item => item.trim().toLowerCase())
          .filter(Boolean)
          .join(', ');
      googleLogin = {
        configured: true,
        source: 'database',
        redirectUri: String(body.redirectUri ?? ''),
        clientId: String(body.clientId ?? '').trim(),
        hasClientSecret: true,
        allowedEmails: normalize(body.allowedEmails),
        allowedDomains: normalize(body.allowedDomains),
        envConfigured: false,
      };
      return route.fulfill({ json: { googleLogin } });
    }
    if (method === 'DELETE') {
      writes.push({ method, csrf, body: null });
      googleLogin = {
        configured: false,
        source: 'none',
        redirectUri: null,
        clientId: '',
        hasClientSecret: false,
        allowedEmails: '',
        allowedDomains: '',
        envConfigured: false,
      };
      return route.fulfill({ json: { googleLogin } });
    }
    return route.fallback();
  });

  await openSettings(page, 'Single sign-on');
  const google = page.getByTestId('oidc-google');
  await expect(google.getByTestId('oidc-google-status')).toContainText('Not configured');
  const save = google.getByRole('button', { name: 'Save changes', exact: true });
  const discard = google.getByRole('button', { name: 'Discard changes', exact: true });
  await expect(save).toBeDisabled();
  await expect(discard).toBeDisabled();
  await expect(google.getByRole('button', { name: 'Clear', exact: true })).toHaveCount(0);

  const clientId = google.getByLabel('Client ID', { exact: true });
  const clientSecret = google.getByLabel('Client secret', { exact: true });
  const redirectUri = google.getByLabel('Google redirect URI', { exact: true });
  const allowedEmails = google.getByLabel('Allowed emails (optional)', { exact: true });
  const allowedDomains = google.getByLabel('Allowed domains (optional)', { exact: true });

  await clientId.fill('bad client id');
  await expect(google.getByTestId('oidc-google-client-id-error')).toContainText('Client ID cannot contain spaces or control characters.');
  await redirectUri.fill('http://example.com/cb');
  await expect(google.getByTestId('oidc-google-redirect-error')).toContainText('Use https.');
  await allowedEmails.fill('not-an-email');
  await expect(google.getByTestId('oidc-google-emails-error')).toContainText('Enter valid email addresses separated by commas or spaces.');
  await allowedDomains.fill('https://example.com');
  await expect(google.getByTestId('oidc-google-domains-error')).toContainText('Enter valid domain names (for example example.com) without @, schemes, or paths.');
  await expect(save).toBeDisabled();
  await expect(discard).toBeEnabled();

  await clientId.fill('client-123.apps.googleusercontent.com');
  await expect(google.getByTestId('oidc-google-client-id-error')).toHaveCount(0);
  await expect(clientSecret).toHaveAttribute('type', 'password');
  await clientSecret.fill('gsec-initial-secret');
  const toggleSecret = google.getByRole('button', { name: 'Show entered secret', exact: true });
  await toggleSecret.click();
  await expect(clientSecret).toHaveAttribute('type', 'text');
  await expect(toggleSecret).toHaveAttribute('aria-pressed', 'true');
  await toggleSecret.click();
  await expect(clientSecret).toHaveAttribute('type', 'password');
  await expect(toggleSecret).toHaveAttribute('aria-pressed', 'false');

  const suggested = google.getByTestId('oidc-google-suggested-redirect');
  await expect(suggested).toContainText('https://aetherflow.example.com/api/v1/public/auth/google/callback');
  await suggested.getByRole('button', { name: 'Use suggested', exact: true }).click();
  await expect(redirectUri).toHaveValue('https://aetherflow.example.com/api/v1/public/auth/google/callback');
  await expect(google.getByTestId('oidc-google-redirect-error')).toHaveCount(0);

  await allowedEmails.fill('');
  await expect(google.getByTestId('oidc-google-emails-error')).toHaveCount(0);
  await allowedDomains.fill('Example.COM, Media.Example.ORG');
  await expect(google.getByTestId('oidc-google-domains-error')).toHaveCount(0);

  await expect(save).toBeEnabled();
  await save.click();
  await expect(google.getByTestId('oidc-google-status')).toContainText('Configured');
  await expect(clientSecret).toHaveValue('');
  await expect(google.getByTestId('oidc-google-secret-status')).toContainText('A client secret is saved on the server.');
  await expect(google.getByRole('button', { name: 'Clear', exact: true })).toBeVisible();
  await expect(save).toBeDisabled();
  expect(writes[0]?.method).toBe('PUT');
  expect(writes[0]?.csrf).toBeTruthy();
  expect(writes[0]?.body).toEqual({
    clientId: 'client-123.apps.googleusercontent.com',
    clientSecret: 'gsec-initial-secret',
    redirectUri: 'https://aetherflow.example.com/api/v1/public/auth/google/callback',
    allowedEmails: '',
    allowedDomains: 'Example.COM, Media.Example.ORG',
  });

  await allowedEmails.fill('Alice@Example.com');
  await expect(save).toBeEnabled();
  await save.click();
  await expect(save).toBeDisabled();
  expect(writes[1]?.method).toBe('PUT');
  expect(writes[1]?.csrf).toBeTruthy();
  expect(writes[1]?.body).toEqual({
    clientId: 'client-123.apps.googleusercontent.com',
    redirectUri: 'https://aetherflow.example.com/api/v1/public/auth/google/callback',
    allowedEmails: 'Alice@Example.com',
    allowedDomains: 'example.com, media.example.org',
  });
  expect('clientSecret' in (writes[1]?.body ?? {})).toBe(false);

  await google.getByRole('button', { name: 'Clear', exact: true }).click();
  const clearDialog = page.getByRole('dialog', { name: 'Clear saved Google sign-in settings?' });
  await expect(clearDialog).toBeVisible();
  await clearDialog.getByRole('button', { name: 'Clear settings', exact: true }).click();
  await expect(google.getByTestId('oidc-google-status')).toContainText('Not configured');
  await expect(clientId).toHaveValue('');
  await expect(redirectUri).toHaveValue('');
  await expect(google.getByRole('button', { name: 'Clear', exact: true })).toHaveCount(0);
  expect(writes[2]?.method).toBe('DELETE');
  expect(writes[2]?.csrf).toBeTruthy();
});

test('Single sign-on shows environment Google fallback details', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/admin/oidc/provider', route => route.fulfill({
    json: {
      issuer: 'https://env.example.com',
      issuerUnavailableReason: null,
      discoveryUrl: 'https://env.example.com/.well-known/openid-configuration',
      authorizationEndpoint: 'https://env.example.com/oauth/authorize',
      tokenEndpoint: 'https://env.example.com/oauth/token',
      userinfoEndpoint: 'https://env.example.com/oauth/userinfo',
      jwksUri: 'https://env.example.com/oauth/jwks',
      revocationEndpoint: 'https://env.example.com/oauth/revoke',
      introspectionEndpoint: 'https://env.example.com/oauth/introspect',
      deviceAuthorizationEndpoint: 'https://env.example.com/oauth/device/code',
      scopes: ['openid', 'profile', 'email'],
      grantTypes: ['authorization_code', 'refresh_token', 'urn:ietf:params:oauth:grant-type:device_code'],
      pkce: ['S256'],
      signingAlg: 'RS256',
      googleLogin: {
        configured: true,
        source: 'env',
        redirectUri: 'https://env.example.com/api/v1/public/auth/google/callback',
        clientId: '',
        hasClientSecret: false,
        allowedEmails: '',
        allowedDomains: '',
        envConfigured: true,
      },
    },
  }));
  await openSettings(page, 'Single sign-on');
  const google = page.getByTestId('oidc-google');
  await expect(google.getByTestId('oidc-google-status')).toContainText('Set via environment');
  await expect(google.getByTestId('oidc-google-env-note')).toBeVisible();
  await expect(google.getByTestId('oidc-google-env-redirect')).toContainText('https://env.example.com/api/v1/public/auth/google/callback');
  await expect(google.getByLabel('Client ID', { exact: true })).toHaveValue('');
});

test('Single sign-on disables Google sign-in controls on a remote peer', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { remotePeer: { settingsAccess: 'write' } });
  await page.goto('/?tab=settings');
  await page.getByTestId('server-switcher').selectOption(SETTINGS_PEER_ID, { force: true });
  await selectSettingsSubtab(page, 'Single sign-on');
  await expect(page.getByTestId('oidc-remote-readonly-note')).toBeVisible();
  const google = page.getByTestId('oidc-google');
  await expect(google.getByLabel('Client ID', { exact: true })).toBeDisabled();
  await expect(google.getByLabel('Client secret', { exact: true })).toBeDisabled();
  await expect(google.getByLabel('Google redirect URI', { exact: true })).toBeDisabled();
  await expect(google.getByLabel('Allowed emails (optional)', { exact: true })).toBeDisabled();
  await expect(google.getByLabel('Allowed domains (optional)', { exact: true })).toBeDisabled();
  await expect(google.getByTestId('oidc-google-suggested-redirect').getByRole('button', { name: 'Use suggested', exact: true })).toBeDisabled();
  await expect(google.getByRole('button', { name: 'Save changes', exact: true })).toBeDisabled();
});

test('a smart backup schedule lists its facts and keeps its two radios', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { backupState: 'populated' });
  await openSettings(page, 'Backups & restore');
  const schedule = page.getByRole('region', { name: 'Automatic backup schedule' });
  await expect(schedule.getByRole('radio', { name: /^Smart/ })).toHaveAttribute('aria-checked', 'true');
  await expect(schedule.getByRole('radio', { name: /^Manual/ })).toHaveAttribute('aria-checked', 'false');
  const facts = page.getByTestId('backup-window');
  // The colon sits in a screen-reader-only span, so only the text content carries it.
  await expect(facts.locator('dl')).toHaveCount(1);
  await expect(facts).toContainText(/Quietest hour:\s*\S/);
  await expect(facts).toContainText(/Last scheduled run:\s*\S/);
  await expect(facts.locator('p')).toContainText('Lowest observed CPU');
});

test('phone backup rows keep their actions on screen', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { backupState: 'populated' });
  await openSettings(page, 'Backups & restore');
  const rows = page.getByRole('table', { name: 'Backup list' }).locator('tbody tr');
  await expect(rows).toHaveCount(3);
  for (const row of await rows.all()) {
    const menu = row.getByRole('button', { name: /^More actions for / });
    await menu.scrollIntoViewIfNeeded();
    const box = (await menu.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(390);
  }
  expect(await page.getByRole('table', { name: 'Backup list' })
    .evaluate(table => table.parentElement!.scrollWidth - table.parentElement!.clientWidth)).toBeLessThanOrEqual(1);
});

test('Settings chips stay chip-sized in Touch Mode while controls grow', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await installSettingsRichRoutes(page, { totpEnabled: true });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  await page.goto('/?tab=settings');
  await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');

  const expectChipHeights = async (subtab: string) => {
    const chips = page.locator('#main-content span.af-v2-chip').filter({ visible: true });
    await expect(chips.first()).toBeVisible();
    const heights = await chips.evaluateAll(nodes => nodes.map(node => node.getBoundingClientRect().height));
    for (const height of heights) {
      expect(height, `${subtab} chip`).toBeGreaterThanOrEqual(21.5);
      expect(height, `${subtab} chip`).toBeLessThanOrEqual(24.5);
    }
  };
  const expectTouchTarget = async (locator: import('@playwright/test').Locator) => {
    await expect(locator).toBeVisible();
    expect((await locator.boundingBox())!.height).toBeGreaterThanOrEqual(43.5);
  };

  await selectSettingsSubtab(page, 'Notifications');
  await expect(page.getByRole('switch', { name: 'Enable alert rule High CPU alert' })).toBeVisible();
  await expectChipHeights('Notifications');
  await expectTouchTarget(page.getByRole('switch', { name: 'Enable alert rule High CPU alert' }));
  await expectTouchTarget(page.locator('#main-content .af-channel-row .af-menu-trigger').first());

  await selectSettingsSubtab(page, 'Security & 2FA');
  await expect(page.locator('#main-content span.af-v2-chip').filter({ hasText: 'TOTP enabled' })).toBeVisible();
  await expectChipHeights('Security & 2FA');

  await selectSettingsSubtab(page, 'FlowAI');
  await expect(page.getByTestId('provider-row-anthropic')).toBeVisible();
  await expectChipHeights('FlowAI');
  await expectTouchTarget(page.getByRole('button', { name: 'More actions for Anthropic Claude' }));
});

test('a failed update check says what failed and keeps the rollback note with the update card', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { updateState: 'check-failed' });
  await openSettings(page, 'Updates');
  const card = page.locator('section.af-section').filter({
    has: page.getByRole('heading', { name: 'System updates', exact: true }),
  });
  await expect(card.locator('.af-set-hero-title')).toContainText("Couldn't check for updates");
  await expect(card.locator('.af-set-hero .af-set-hero-callout').filter({
    hasText: 'GitHub rate limit reached while looking up releases.',
  })).toBeVisible();
  await expect(card).toContainText('Rollback is managed by the host updater');
  await expect(card.getByText('Release notes', { exact: true })).toHaveCount(0);
});

test('an install in progress is named in the hero and reports no empty details', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { updateState: 'in-progress' });
  // A running job that has not reported a phase or a receipt yet.
  await page.route('**/api/v1/auth/system/update/status*', route =>
    route.fulfill({ json: { state: 'running', phase: '', operationId: '', error: '' } }));
  await openSettings(page, 'Updates');
  const hero = page.locator('#main-content .af-set-hero');
  await expect(hero.locator('.af-set-hero-title')).toContainText('Installing v4.1.0…');
  await expect(hero.locator('.af-set-hero-callout').filter({
    hasText: 'Update in progress. Reconnecting automatically',
  })).toBeVisible();
  const details = page.locator('#main-content .af-set-updates-diag');
  await expect(details).toContainText('State:');
  await expect(details).not.toContainText('Phase:');
  await expect(details).not.toContainText('Receipt:');
});

test('a failed metadata scan shows a chip and the whole message under the head', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { metadataError: true });
  await openSettings(page, 'Metadata');
  const pane = page.locator('#main-content .af-set-pane');
  await expect(pane.locator('span.af-v2-chip[role="status"]')).toHaveText('Failed');
  await expect(pane.getByRole('alert')).toContainText('permission denied while reading');
  await expect(page.locator('#settings-metadata-path')).toBeVisible();
  await expect(page.getByLabel('Media directory')).toHaveAttribute('id', 'settings-metadata-path');
});

test('an update check that cannot be reached reports it inside the update card head', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { updatesTransportError: true });
  await openSettings(page, 'Updates');
  const feedback = page.locator('#main-content .af-set-hero .af-set-hero-feedback');
  await expect(feedback.getByRole('alert')).toBeVisible();
  await expect(feedback.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
});

test('empty Settings groups sit one heading level below their group', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { backupState: 'empty', oidcWithApps: false, metadataPopulated: false });
  await openSettings(page, 'Backups & restore');
  const pane = page.locator('#main-content .af-set-pane');
  for (const [subtab, empty] of [
    ['Backups & restore', 'No backups yet'],
    ['Single sign-on', 'No connected apps'],
    ['Metadata', 'Nothing to show yet'],
  ]) {
    await selectSettingsSubtab(page, subtab);
    await expect(pane.getByRole('heading', { name: empty, level: 5, exact: true })).toBeVisible();
    // The pane title is the only level-three heading.
    await expect(pane.getByRole('heading', { level: 3 })).toHaveText([subtab]);
  }
});

/** The pieces of a wrapped value that reach outside its field, or split a flag or placeholder. */
async function wrappedValueFaults(value: import('@playwright/test').Locator) {
  return value.evaluate(field => {
    const frame = field.getBoundingClientRect();
    const faults = Array.from(field.querySelectorAll('.af-set-seg'))
      .filter(piece => Array.from(piece.getClientRects())
        .some(box => box.left < frame.left - 1 || box.right > frame.right + 1)
        || (piece.classList.contains('af-set-seg--keep') && piece.getClientRects().length !== 1))
      .map(piece => piece.textContent ?? '');
    if (field.scrollWidth > field.clientWidth) faults.push(`scrolls ${field.scrollWidth - field.clientWidth}px`);
    return faults;
  });
}

test('on a phone the restore commands and the download filename are shown whole', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { preserveStorage: true });
  await installSettingsRichRoutes(page, { backupState: 'populated' });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  await openSettings(page, 'Backups & restore');
  const commands = page.getByTestId('backup-restore-steps').locator('code.af-set-copy-value');
  await expect(commands).toHaveCount(2);
  expect(await commands.allTextContents()).toEqual([
    'sudo af backup restore <backup-filename>',
    'sudo af backup restore <backup-filename> --apply',
  ]);
  for (const command of await commands.all()) {
    expect(await wrappedValueFaults(command)).toEqual([]);
    expect((await command.boundingBox())!.height).toBeGreaterThanOrEqual(43.5);
  }
  await expect(commands.nth(1).locator('.af-set-seg--keep', { hasText: '--apply' })).toBeVisible();
  const restoreSteps = page.getByTestId('backup-restore-steps');
  await expect(restoreSteps.getByText('Dry run', { exact: true })).toBeVisible();
  await expect(restoreSteps.getByText('Applies changes', { exact: true })).toBeVisible();
  const restoreCopyButtons = await restoreSteps.getByRole('button', { name: /^Copy / }).all();
  expect(restoreCopyButtons).toHaveLength(2);
  for (const copy of restoreCopyButtons) {
    expect((await copy.boundingBox())!.height).toBeGreaterThanOrEqual(43.5);
  }

  const filename = 'aetherflow_backup_20261203_030000.sqlite';
  await page.getByRole('button', { name: `Download ${filename}`, exact: true }).click();
  const field = page.getByRole('dialog', { name: 'Download verified backup' })
    .getByTestId('backup-download-file').locator('code.af-set-copy-value');
  await expect(field).toHaveAccessibleName('File');
  expect(await field.textContent()).toBe(filename);
  expect(await wrappedValueFaults(field)).toEqual([]);
});

test('on a phone single sign-on addresses are shown whole', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await openSettings(page, 'Single sign-on');
  await page.getByTestId('oidc-endpoints').locator('summary').click();
  const values = page.locator('#main-content code.af-set-copy-value').filter({ visible: true });
  await expect(values.filter({ hasText: '/oauth/device/code' })).toHaveCount(1);
  for (const value of await values.all()) {
    expect(await wrappedValueFaults(value), (await value.textContent()) ?? '').toEqual([]);
  }
  // Pieces of one word stay joined: a flex wrapper would space them apart ("https:// atlas.").
  const suggestText = page.getByTestId('oidc-google-suggested-redirect').locator('.af-set-google-suggest-text');
  await expect(suggestText).toContainText('https://atlas.example.com/api/v1/public/auth/google/callback');
  expect(await wrappedValueFaults(suggestText)).toEqual([]);
  const spaced = await suggestText.evaluate(line =>
    Array.from(line.querySelectorAll('.af-set-seg')).filter(piece => {
      const next = piece.nextSibling;
      if (!(next instanceof Element)) return false;
      const a = piece.getBoundingClientRect();
      const b = next.getBoundingClientRect();
      return Math.abs(a.top - b.top) < 2 && b.left - a.right > 1;
    }).map(piece => piece.textContent));
  expect(spaced).toEqual([]);
  const googleOverflow = await page.getByTestId('oidc-google').evaluate(box => box.scrollWidth - box.clientWidth);
  expect(googleOverflow).toBeLessThanOrEqual(1);
});

test('on a phone the metadata results stack instead of being cut off', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await openSettings(page, 'Metadata');
  const grid = page.locator('#main-content .af-set-pane .af-grid');
  await expect(grid).toHaveCount(1);
  await expect(grid).toHaveClass(/af-grid-stacked/);
  await expect(grid.getByRole('gridcell', { name: /Harbor Lights/ }).first()).toBeVisible();
  const cut = await grid.evaluate(frame => {
    const bounds = frame.getBoundingClientRect();
    return Array.from(frame.querySelectorAll('thead th, tbody tr:not([data-grid-spacer]) > td'))
      .filter(cell => {
        const box = cell.getBoundingClientRect();
        return box.width > 0 && (box.left < bounds.left - 1 || box.right > bounds.right + 1);
      })
      .map(cell => cell.textContent ?? '');
  });
  expect(cut).toEqual([]);
  expect(await grid.evaluate(frame => frame.scrollWidth - frame.clientWidth)).toBeLessThanOrEqual(0);
});

test('General explains unedited invalid stored values without blocking unrelated edits', async ({ page }) => {
  await installAetherFlowMocks(page);
  const writes: Record<string, unknown>[] = [];
  await page.route('**/api/v1/auth/settings', route =>
    route.fulfill({
      json: {
        timezone: 'UTC',
        language: 'en',
        baseDomain: 'https://stale.example.com/bad',
        setupCompleted: true,
      },
    }));
  await page.route('**/api/v1/admin/settings', route => {
    const payload = route.request().postDataJSON() as Record<string, unknown>;
    writes.push(payload);
    return route.fulfill({ json: { success: true } });
  });
  await page.goto('/?tab=settings');
  const domainError = page.locator('#settings-base-domain-error');
  await expect(domainError).toContainText('Enter a base domain without a scheme, port or path');
  await expect(domainError).toContainText(
    'Unedited stored values are left unchanged when saving other settings.',
  );
  await page.getByLabel('Timezone', { exact: true }).fill('Europe/Berlin');
  const save = page.getByRole('button', { name: 'Save settings', exact: true });
  await expect(save).toBeEnabled();
  await save.click();
  await expect.poll(() => writes.length).toBe(1);
  expect(writes[0]).toMatchObject({
    timezone: 'Europe/Berlin',
    baseDomain: 'https://stale.example.com/bad',
  });
});

test('Security enforces empty-form guards, profile Discard, and session load errors', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await page.route(/\/api\/v1\/auth\/sessions(?:\?.*)?$/, route =>
    route.fulfill({ status: 500, json: { error: 'Sessions store unavailable' } }));
  await page.route('**/api/v1/auth/user/2fa/setup', route =>
    route.fulfill({ json: { secret: 'MOCK', otpauth_uri: 'otpauth://totp/Example?secret=MOCK' } }));
  await openSettings(page, 'Security & 2FA');

  const main = page.locator('#main-content');
  const email = main.getByLabel('Email address', { exact: true });
  await expect(email).toHaveValue('alex@example.com');
  const profileSection = main.locator('section.af-section').filter({
    has: page.getByRole('heading', { name: 'Profile & security', exact: true }),
  });
  await expect(profileSection.getByRole('button', { name: 'Discard changes', exact: true })).toHaveCount(0);
  await email.fill('edited@aetherflow.local');
  const discard = profileSection.getByRole('button', { name: 'Discard changes', exact: true });
  await expect(discard).toBeVisible();
  await discard.click();
  await expect(email).toHaveValue('alex@example.com');
  await expect(profileSection.getByRole('button', { name: 'Discard changes', exact: true })).toHaveCount(0);

  const updatePassword = main.getByRole('button', { name: 'Update password', exact: true });
  await expect(updatePassword).toBeDisabled();
  await main.getByLabel('Current password', { exact: true }).fill('current-pass');
  await main.getByLabel('New password', { exact: true }).fill('next-pass-123');
  await expect(updatePassword).toBeDisabled();
  await main.getByLabel('Confirm new password', { exact: true }).fill('next-pass-123');
  await expect(updatePassword).toBeEnabled();

  await main.getByRole('button', { name: 'Enroll authenticator', exact: true }).click();
  const totpDialog = page.getByRole('dialog', { name: 'Enroll TOTP authenticator' });
  const verify = totpDialog.getByRole('button', { name: 'Verify and enable 2FA', exact: true });
  await expect(verify).toBeDisabled();
  await expect(verify).not.toHaveClass(/af-btn-primary/);
  await totpDialog.getByLabel('Six-digit verification code', { exact: true }).fill('123456');
  await expect(verify).toBeEnabled();
  await expect(verify).toHaveClass(/af-btn-primary/);
  await page.keyboard.press('Escape');

  const sessionsSection = main.locator('section.af-section').filter({
    has: page.getByRole('heading', { name: 'Active session families', exact: true }),
  });
  await expect(sessionsSection.getByRole('alert')).toBeVisible();
  await expect(sessionsSection.getByText('No active sessions', { exact: true })).toHaveCount(0);
});

test('Updates hides stale status details on transport error', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { updatesStatusTransportError: true });
  await openSettings(page, 'Updates');
  const hero = page.locator('#main-content .af-set-hero');
  await expect(hero.locator('.af-set-hero-feedback').getByRole('alert')).toContainText(
    'The updater status service did not answer.',
  );
  await expect(page.locator('#main-content .af-set-updates-diag')).toHaveCount(0);
});

test('Updates stops polling cleanly once a launch becomes unverified', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-12-03T11:00:00Z') });
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page, { updateState: 'available' });
  let statusCalls = 0;
  await page.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/status(?:\?.*)?$/, route => {
    statusCalls++;
    return route.fulfill({
      json: { state: 'idle', status: 'idle', phase: '', operationId: '', error: '' },
    });
  });
  await page.route('**/api/v1/admin/system/update/run', route =>
    route.fulfill({ status: 502, json: { code: 'BAD_GATEWAY', message: 'Upstream timeout' } }));
  await openSettings(page, 'Updates');

  await page.getByRole('button', { name: 'Install update', exact: true }).click();
  const confirm = page.getByRole('dialog', { name: 'Apply system update?' });
  await confirm.getByRole('button', { name: 'Confirm', exact: true }).click();
  await expect(page.locator('#main-content .af-set-hero-callout').filter({
    hasText: 'Update in progress. Reconnecting automatically',
  })).toBeVisible();

  await page.clock.fastForward(185_000);
  await page.clock.runFor(2_100);
  await expect(page.locator('#main-content .af-set-hero-callout').filter({
    hasText: 'The launch outcome remains unverified.',
  })).toBeVisible();
  await expect(page.locator('#main-content .af-set-hero-callout').filter({
    hasText: 'Update in progress. Reconnecting automatically',
  })).toHaveCount(0);

  const settledCalls = statusCalls;
  await page.clock.runFor(6_500);
  expect(statusCalls).toBe(settledCalls);
});

test('Metadata renders structured scan progress quietly with an accessible transition announcement', async ({ page }) => {
  await installAetherFlowMocks(page);
  await installSettingsRichRoutes(page);
  await page.route('**/api/v1/admin/ai/metadata/status*', route =>
    route.fulfill({ json: { scanning: true, done: 4, total: 10, progress: 40 } }));
  await openSettings(page, 'Metadata');
  const chip = page.locator('#main-content span.af-v2-chip[role="status"]');
  await expect(chip).toHaveText('Scanning · 4 / 10 (40%)');
  await expect(chip).toHaveAttribute('aria-live', 'off');
  await expect(page.locator('#main-content .sr-only[role="status"]')).toHaveText('Metadata scan running');
});
