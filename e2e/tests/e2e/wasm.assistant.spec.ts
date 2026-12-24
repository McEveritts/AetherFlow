import { expect, test, type Page } from '@playwright/test';
import { aiCatalog, aiProviderStatus, installAetherFlowMocks } from './support/mockAetherFlow';
import { openSettings } from './support/settings';

const alert = (page: Page, text: string) => page.getByRole('alert').filter({ hasText: text });

test('a chat reply without text is an error, and the message can be sent again', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/ai/catalog', route =>
    route.fulfill({ json: aiCatalog([{ id: 'ollama', kind: 'local', models: ['llama-test'] }]) }));
  const requests: Array<Record<string, unknown>> = [];
  const replies = [{ reply: 'Sonarr is running.' }, { text: 'A field this dashboard does not know' }];
  await page.route(/\/api\/v1\/(auth|admin)\/ai\/(chat|support)$/, route => {
    requests.push(route.request().postDataJSON());
    return route.fulfill({ json: replies[requests.length - 1] });
  });

  await page.goto('/?tab=ai');
  const message = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  const send = page.getByRole('button', { name: 'Send', exact: true });
  await message.fill('Is Sonarr up?');
  await send.click();
  await expect(page.getByText('Sonarr is running.', { exact: true })).toBeVisible();

  await message.fill('And Radarr?');
  await send.click();
  await expect(alert(page, 'missing field `reply`')).toBeVisible();
  await expect(message).toHaveValue('And Radarr?');

  expect(requests).toHaveLength(2);
  expect(requests[0]).toMatchObject({ message: 'Is Sonarr up?', history: [], provider: 'ollama', model: 'llama-test' });
  expect(requests[1].history).toEqual([
    { role: 'user', text: 'Is Sonarr up?' },
    { role: 'assistant', text: 'Sonarr is running.' },
  ]);
});

test('a channel without an on/off state is unknown, and an unreadable rule list is an error', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/admin/notifications/channels', route => route.fulfill({
    json: {
      channels: [
        { id: 1, name: 'Without state', type: 'webhook', config: {} },
        { id: 2, name: 'Switched off', type: 'discord', config: {}, enabled: false },
      ],
    },
  }));
  await page.route('**/api/v1/admin/notifications/rules', route => route.fulfill({ json: { items: [] } }));
  await page.route('**/api/v1/admin/notifications/channels/1/test', route => route.fulfill({ status: 200, contentType: 'text/html', body: '<p>Proxy page</p>' }));

  await page.goto('/?tab=notifications');
  const channels = page.locator('.af-channel-row');
  await expect(channels).toHaveCount(2);
  await expect(channels.filter({ hasText: 'Without state' })).toContainText('Unknown');
  await expect(channels.filter({ hasText: 'Switched off' })).toContainText('Disabled');
  await expect(alert(page, 'missing field `rules`')).toBeVisible();
  await expect(page.getByRole('grid', { name: 'Notification alert rules', exact: true })).toHaveCount(0);

  // The server accepted the test, but its answer does not say what happened.
  await channels.filter({ hasText: 'Without state' }).getByRole('button', { name: 'Send test notification', exact: true }).click();
  const log = page.getByRole('grid', { name: 'Notification test delivery log', exact: true });
  await expect(log).toContainText(/unknown/i);
  await expect(log).not.toContainText(/failed|delivered/i);
});

test('provider settings skip an unknown provider kind and report an unreadable status', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: { revision: 1, timezone: 'UTC', language: 'en', setupCompleted: true, aiProvider: 'claude-cli', claudeCliEnabled: true },
  }));
  const status = aiProviderStatus();
  let readable = true;
  await page.route(/\/api\/v1\/admin\/ai\/providers\/status(\?.*)?$/, route => route.fulfill({
    json: readable ? { ...status, providers: [{ id: 'next', kind: 'agent' }, ...status.providers] } : { runAs: status.runAs },
  }));

  await openSettings(page, 'FlowAI');
  const claude = page.getByTestId('provider-row-claude-cli');
  await expect(claude).toContainText('Ready');
  await expect(claude).toContainText('Installed · 2.1.332 · Signed in');
  await expect(alert(page, 'Invalid API response')).toHaveCount(0);

  readable = false;
  await openSettings(page, 'FlowAI');
  await expect(alert(page, 'missing field `providers`')).toBeVisible();
  await expect(claude).toContainText('Status unknown');
});
