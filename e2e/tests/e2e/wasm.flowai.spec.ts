import { expect, test, type Page } from '@playwright/test';
import axe from 'axe-core';
import { aiCatalog, installAetherFlowMocks } from './support/mockAetherFlow';

function richCatalog() {
  return aiCatalog([
    { id: 'claude-cli', kind: 'cli', models: ['claude-fable-5-2', 'claude-sonnet-5-5'] },
    { id: 'gemini', kind: 'cloud', models: ['gemini-4-argon', 'gemini-3.8-flash'] },
    { id: 'openai', kind: 'cloud', models: ['gpt-6.2-sol', 'chat-latest'] },
    { id: 'ollama', kind: 'local', models: ['llama3.2:latest', 'qwen2.5-coder:7b'] },
  ], 'gemini');
}

function configuredSettings() {
  return {
    aiProvider: 'gemini',
    aiModel: 'gemini-4-argon',
    geminiApiKey: '****',
    openaiApiKey: '****',
    ollamaEndpoint: 'http://127.0.0.1:11434',
    claudeCliEnabled: true,
    configuredAiProviders: ['claude-cli', 'gemini', 'openai', 'ollama'],
    language: 'en',
    timezone: 'UTC',
    setupCompleted: true,
  };
}

function buildSeededThreads() {
  const nowDate = new Date();
  const now = nowDate.getTime();
  const todayStart = new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate(), 0, 1, 0).getTime();
  const todayMs = Math.max(todayStart, now - 15 * 60_000);
  const yesterdayNoon = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate() - 1,
    12,
    0,
    0,
  ).getTime();
  const weekAgoNoon = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate() - 4,
    12,
    0,
    0,
  ).getTime();
  const olderNoon = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate() - 21,
    12,
    0,
    0,
  ).getTime();
  return [
    {
      id: 'thread-today-proposal',
      title: 'Balance NVENC transcodes on atlas.example.com',
      createdAt: new Date(todayMs).toISOString(),
      messages: [
        {
          role: 'user',
          at: new Date(todayMs).toISOString(),
          text: 'Check NVENC saturation and transcode cache pressure on atlas.example.com.',
        },
        {
          role: 'assistant',
          at: new Date(Math.min(now, todayMs + 60_000)).toISOString(),
          model: 'gemini-4-argon',
          provider: 'gemini',
          text: [
            '## Transcode summary',
            '',
            'Stale HLS segments occupy **41.6 GiB** on `/mnt/nvme-cache`.',
            '',
            '| Node | Accelerator | Active Jobs | Utilization | Weight | Headroom | Path Parity |',
            '| --- | --- | --- | --- | --- | --- | --- |',
            '| `atlas.example.com` | RTX 4000 SFF Ada | 1 local | 42.5% GPU · 54 °C | Dispatcher | High | Verified |',
            '| `vega.example.com` | RTX 4000 Ada (NVENC) | 2 / 6 | 31.0% GPU · 49 °C | 100 | Very High | Verified |',
            '| `nova.example.com` | Intel QuickSync QSV | 1 / 4 | 28.4% GPU · 44 °C | 70 | Moderate | Verified |',
            '| `orion.example.com` | AMD Radeon Pro W6400 | 0 / 2 | 12.1% GPU · 41 °C | 40 | Standby | Verified |',
            '',
            '```toml',
            '[transcode.cache]',
            'prune_older_than_hours = 48',
            '```',
          ].join('\n'),
          payload: {
            action: 'prune_transcode_cache',
            target: 'atlas.example.com',
            risk_level: 'low',
          },
          pending_actions: [
            { id: 412, action: 'prune_transcode_cache', status: 'pending', risk_level: 'low' },
          ],
        },
      ],
    },
    {
      id: 'thread-yesterday-disk',
      title: 'Investigate ZFS scrub latency on vega.example.com',
      createdAt: new Date(yesterdayNoon).toISOString(),
      messages: [
        { role: 'user', at: new Date(yesterdayNoon).toISOString(), text: 'Why did ZFS scrub latency spike?' },
        { role: 'assistant', at: new Date(yesterdayNoon + 60_000).toISOString(), model: 'gemini-4-argon', provider: 'gemini', text: 'Scrub overlapped with nightly backup sync.' },
      ],
    },
    {
      id: 'thread-week-wireguard',
      title: 'Review WireGuard handshake renewals',
      createdAt: new Date(weekAgoNoon).toISOString(),
      messages: [
        { role: 'user', at: new Date(weekAgoNoon).toISOString(), text: 'List stale WireGuard peers.' },
        { role: 'assistant', at: new Date(weekAgoNoon + 60_000).toISOString(), model: 'gpt-6.2-sol', provider: 'openai', text: 'All configured peers completed handshakes within 3 minutes.' },
      ],
    },
    {
      id: 'thread-older-legacy',
      title: 'Legacy baseline health snapshot',
      createdAt: new Date(olderNoon).toISOString(),
      messages: [
        { role: 'user', text: 'Capture a baseline host summary.' },
        { role: 'assistant', text: 'Baseline healthy with zero degraded systemd units.' },
      ],
    },
  ];
}

function buildLongProposalThreads() {
  const nowDate = new Date();
  const now = nowDate.getTime();
  const todayStart = new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate(), 0, 1, 0).getTime();
  const todayMs = Math.max(todayStart, now - 15 * 60_000);
  return [
    {
      id: 'thread-long-proposal',
      title: 'Evening transcode offload & cache tuning',
      createdAt: new Date(todayMs).toISOString(),
      messages: [
        {
          role: 'user',
          at: new Date(todayMs).toISOString(),
          text: 'Analyze evening 4K transcode pressure across atlas, nova, and vega. Should we rebalance worker weights and prune scratch cache?',
        },
        {
          role: 'assistant',
          at: new Date(Math.min(now, todayMs + 60_000)).toISOString(),
          model: 'gemini-4-carbon',
          provider: 'gemini',
          text: [
            '### Cluster Transcode & Scratch Cache Analysis',
            '',
            'Based on live host telemetry and the 30-day capacity baseline across **atlas.example.com**, **nova.example.com**, and **vega.example.com**:',
            '',
            '| Node | Accelerator | Active Jobs | Utilization | Weight | Headroom | Path Parity |',
            '| --- | --- | --- | --- | --- | --- | --- |',
            '| `atlas.example.com` | RTX 4000 SFF Ada | 1 local | 42.5% (54\u00a0°C) | Dispatcher | High | Verified |',
            '| `vega.example.com` | RTX 4000 Ada (NVENC) | 2 / 6 | 31.0% (49\u00a0°C) | 100 | Very High | Verified |',
            '| `nova.example.com` | Intel Arc A380 | 1 / 4 | 28.4% (44\u00a0°C) | 70 | Moderate | Verified |',
            '| `orion.example.com` | AMD Radeon Pro W6400 | 0 / 2 | 12.1% (41\u00a0°C) | 40 | Standby | Verified |',
            '',
            '**Findings:**',
            '- All four nodes run aligned `jellyfin-ffmpeg8 8.1.3-1-trixie` builds with passing path-parity verification.',
            '- `/mnt/nvme-cache` is healthy at **20.6%** (412 GB / 2.0 TB), with ~68.4 GB of stale HLS segments older than 48 hours.',
            '- Routing burst HEVC→H.264 sessions preferentially to `vega.example.com` keeps local NVENC headroom free for interactive 4K streams.',
            '- Overnight ZFS scrubs on `vega.example.com` did not contend with NVENC sessions after limiting scrub I/O.',
            '',
            'Recommended dispatch policy snippet for `/etc/aetherflow/transcode.toml`:',
            '',
            '```toml',
            '[transcode.dispatch]',
            'prefer_remote_hevc = true',
            'max_local_concurrent_4k = 2',
            'prune_cache_path = "/mnt/nvme-cache/transcodes/hls-segments"',
            'prune_older_than_hours = 48',
            '```',
            '',
            'I prepared a **human-gated remediation proposal** to clean expired transcode cache segments and pin burst policy limits. Review and approve it in the **Approval Inbox** before execution.',
          ].join('\n'),
          payload: {
            action: 'prune_transcode_cache',
            target: 'atlas.example.com',
            path: '/mnt/nvme-cache/transcodes/hls-segments',
            older_than_hours: 48,
            estimated_reclaim_gb: 68.4,
            risk_level: 'low',
            dispatch_policy: {
              prefer_remote_hevc: true,
              max_local_concurrent_4k: 2,
              fallback_nodes: ['vega.example.com', 'nova.example.com', 'orion.example.com'],
            },
            affected_directories: [
              '/mnt/nvme-cache/transcodes/hls-segments/2026-12-01-session-01',
              '/mnt/nvme-cache/transcodes/hls-segments/2026-12-01-session-02',
              '/mnt/nvme-cache/transcodes/hls-segments/2026-12-01-session-03',
              '/mnt/nvme-cache/transcodes/hls-segments/2026-12-01-session-04',
            ],
          },
          pending_actions: [
            { id: 412, action: 'prune_transcode_cache', status: 'pending', risk_level: 'low' },
          ],
        },
      ],
    },
  ];
}

async function setupFlowAiMocks(
  page: Page,
  options?: { seedThreads?: boolean; customThreads?: unknown[]; preserveStorage?: boolean },
) {
  await installAetherFlowMocks(page, { preserveStorage: options?.preserveStorage });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({ json: configuredSettings() }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({ json: richCatalog() }));
  const seeded = options?.customThreads ?? (options?.seedThreads ? buildSeededThreads() : null);
  if (seeded) {
    await page.addInitScript((threads) => {
      window.sessionStorage.setItem('aetherflow-ai-sessions:1', JSON.stringify(threads));
    }, seeded);
  }
}

async function waitForMarkdownRendered(page: Page, timeout = 30_000) {
  await page.waitForFunction(() => {
    const bodies = Array.from(document.querySelectorAll('.af-v2-md-body'));
    return bodies.length > 0 && bodies.every((body) => {
      const only = body.childElementCount === 1 ? body.firstElementChild : null;
      return !(only && only.matches('pre.whitespace-pre-wrap') && only.childElementCount === 0);
    });
  }, undefined, { timeout });
  await page.evaluate(
    () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
  );
}

async function runAxeWcagAA(page: Page) {
  await page.evaluate(axe.source);
  return page.evaluate(async () => {
    const analyzer = (window as unknown as { axe: typeof axe }).axe;
    return analyzer.run(document, {
      runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
    });
  });
}

test('welcome screen renders greeting, 4 suggestion cards, telemetry switch, and sends on card click', async ({ page }) => {
  await setupFlowAiMocks(page);
  const requests: Record<string, unknown>[] = [];
  await page.route('**/api/v1/auth/ai/support', async route => {
    requests.push(route.request().postDataJSON());
    await route.fulfill({ json: { reply: 'CPU load is balanced with 48% headroom.' } });
  });

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });
  await expect(page.locator('.af-v2-welcome-title')).toHaveText(/Good (morning|afternoon|evening), admin/);

  const cards = page.locator('.af-v2-sugg-card');
  await expect(cards).toHaveCount(4);

  const telemetrySwitch = page.getByRole('switch', { name: 'Attach live telemetry and service health', exact: true });
  const contextSelect = page.getByLabel('Telemetry context', { exact: true });
  await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'true');
  await expect(contextSelect).toBeEnabled();
  await telemetrySwitch.click();
  await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'false');
  await expect(contextSelect).toBeDisabled();
  await telemetrySwitch.click();
  await expect(telemetrySwitch).toHaveAttribute('aria-checked', 'true');
  await expect(contextSelect).toBeEnabled();

  await cards.first().click();
  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
  await expect(log).toContainText('CPU load is balanced with 48% headroom.');
  await expect(page.locator('.af-v2-chat')).not.toHaveAttribute('data-empty', 'true');
  await expect(cards).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: 'Message FlowAI', exact: true })).toBeFocused();
  expect(requests).toHaveLength(1);
  expect(requests[0]).toMatchObject({
    provider: 'gemini',
    model: 'gemini-4-argon',
    message: expect.stringMatching(/CPU, memory and disk/i),
  });
});

test('first Enter from welcome screen moves focus into the docked Message FlowAI textbox', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.route('**/api/v1/auth/ai/support', async route => {
    await route.fulfill({ json: { reply: 'NVMe temperatures are steady at 38 °C.' } });
  });

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });

  const textbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await textbox.click();
  await textbox.fill('Check NVMe temperatures on atlas.example.com.');
  await page.keyboard.press('Enter');

  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
  await expect(log).toContainText('NVMe temperatures are steady at 38 °C.');
  await expect(page.locator('.af-v2-chat')).not.toHaveAttribute('data-empty', 'true');
  await expect(page.getByRole('textbox', { name: 'Message FlowAI', exact: true })).toBeFocused();
});

test('model chip opens picker, arrow keys switch provider and model options, and Escape restores focus', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const chip = page.locator('#flowai-model-chip');
  const popover = page.locator('#flowai-model-popover');
  await expect(chip).toContainText(/gemini-4-argon|Gemini 4 Argon/i);
  await expect(popover).toBeHidden();

  await chip.click();
  await expect(popover).toBeVisible();
  const providers = popover.getByRole('radiogroup', { name: 'Provider', exact: true });
  const geminiRadio = providers.locator('button[role="radio"][data-provider="gemini"]');
  const openaiRadio = providers.locator('button[role="radio"][data-provider="openai"]');
  await expect(geminiRadio).toHaveAttribute('aria-checked', 'true');
  await expect(geminiRadio).toHaveAttribute('tabindex', '0');
  await expect(openaiRadio).toHaveAttribute('aria-checked', 'false');
  await expect(openaiRadio).toHaveAttribute('tabindex', '-1');
  await expect(page.locator('#flowai-models option[value="gemini-3.8-flash"]')).toHaveCount(1);

  // Arrow keys in the radiogroup move focus and immediately update aria-checked + selection.
  await geminiRadio.focus();
  await page.keyboard.press('ArrowDown');
  await expect(openaiRadio).toBeFocused();
  await expect(openaiRadio).toHaveAttribute('aria-checked', 'true');
  await expect(openaiRadio).toHaveAttribute('tabindex', '0');
  await expect(geminiRadio).toHaveAttribute('aria-checked', 'false');
  await expect(geminiRadio).toHaveAttribute('tabindex', '-1');
  await expect(chip).toContainText(/gpt-6\.2-sol|GPT-6\.2 Sol/i);
  await expect(page.locator('#flowai-models option[value="chat-latest"]')).toHaveCount(1);
  await expect(page.locator('#flowai-models option[value="gemini-3.8-flash"]')).toHaveCount(0);

  await page.keyboard.press('ArrowUp');
  await expect(geminiRadio).toBeFocused();
  await expect(geminiRadio).toHaveAttribute('aria-checked', 'true');
  await expect(openaiRadio).toHaveAttribute('aria-checked', 'false');

  await openaiRadio.click();
  await expect(openaiRadio).toHaveAttribute('aria-checked', 'true');
  await expect(chip).toContainText(/gpt-6\.2-sol|GPT-6\.2 Sol/i);

  await page.keyboard.press('Escape');
  await expect(popover).toBeHidden();
  await expect(chip).toBeFocused();
});

test('model select switches to a custom model ID and back to a listed model', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const chip = page.locator('#flowai-model-chip');
  const popover = page.locator('#flowai-model-popover');
  await chip.click();
  await expect(popover).toBeVisible();
  const select = popover.getByRole('combobox', { name: 'Inference model ID', exact: true });
  const custom = popover.getByRole('textbox', { name: 'Custom model ID', exact: true });
  await expect(select).toHaveValue('gemini-4-argon');
  await expect(select.locator('option')).toHaveText(['gemini-4-argon', 'gemini-3.8-flash', 'Custom model ID…']);
  await expect(custom).toHaveCount(0);

  // Choosing the custom entry opens a focused text field that keeps the current id.
  await select.selectOption('custom model');
  await expect(custom).toBeFocused();
  await expect(custom).toHaveValue('gemini-4-argon');
  await custom.fill('gemini-exp-preview');
  await expect(select).toHaveValue('custom model');
  await expect(chip).toContainText('gemini-exp-preview');
  await expect(popover).toBeVisible();

  // A listed model closes the custom field again.
  await select.selectOption('gemini-3.8-flash');
  await expect(custom).toHaveCount(0);
  await expect(select).toHaveValue('gemini-3.8-flash');
  await expect(chip).toContainText('gemini-3.8-flash');
});

test('model chip shows warn state and Send explains missing model when model is invalid', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      aiProvider: 'anthropic-local',
      aiModel: '',
      localProvider: 'anthropic-local',
      localModel: '',
      anthropicEndpoint: 'http://127.0.0.1:8081',
      configuredAiProviders: ['anthropic-local'],
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: aiCatalog([
      { id: 'anthropic-local', kind: 'local', models: [] },
    ], 'anthropic-local'),
  }));

  await page.goto('/?tab=ai');
  const chip = page.locator('#flowai-model-chip');
  const sendBtn = page.getByRole('button', { name: 'Send', exact: true });
  await expect(chip).toHaveAttribute('data-tone', 'warn');
  await expect(chip).toContainText('Choose a model');
  await expect(sendBtn).toBeDisabled();
  await expect(sendBtn).toHaveAttribute('title', 'Choose a model to send');

  // Entering a valid model clears the warn state; entering a forbidden alias restores it.
  await chip.click();
  const modelInput = page.getByLabel('Inference model ID', { exact: true });
  await modelInput.fill('local-claude-v1');
  await expect(chip).not.toHaveAttribute('data-tone', 'warn');
  await expect(chip).toContainText('local-claude-v1');

  await modelInput.fill('gemini');
  await expect(chip).toHaveAttribute('data-tone', 'warn');
  await expect(chip).toContainText('Choose a model');
});

test('conversation panel renders date groups, filters by search, and handles legacy threads', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const history = page.getByRole('navigation', { name: 'Conversation history', exact: true });
  await expect(history).toBeVisible();
  for (const heading of ['Today', 'Yesterday', 'Previous 7 days', 'Older']) {
    await expect(history.locator('.af-v2-convos-group-label', { hasText: heading })).toBeVisible();
  }

  const search = page.getByRole('searchbox', { name: 'Search conversations', exact: true });
  await search.fill('WireGuard');
  await expect(history.locator('.af-v2-convo-btn')).toHaveCount(1);
  await expect(history.locator('.af-v2-convo-btn').first()).toContainText('Review WireGuard handshake renewals');

  await search.fill('nonexistent-query-xyz');
  await expect(history.getByText('No conversations match', { exact: true })).toBeVisible();

  await search.fill('');
  await expect(history.locator('.af-v2-convo-btn')).toHaveCount(4);

  // Legacy thread without at/model/provider metadata opens cleanly.
  await history.getByRole('button', { name: /^Legacy baseline health snapshot/ }).click();
  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
  await expect(log).toContainText('Baseline healthy with zero degraded systemd units.');
});

test('at 1024x768 Conversations toggle opens the modal drawer and Escape closes row menu before drawer', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const toggle = page.getByRole('button', { name: 'Conversations', exact: true });
  const drawer = page.locator('#flowai-conversations-drawer');
  await expect(toggle).toBeVisible();
  await expect(drawer).toBeHidden();

  await toggle.click();
  await expect(drawer).toBeVisible();
  await expect(drawer.getByRole('navigation', { name: 'Conversation history', exact: true })).toBeVisible();
  const focusInsideDrawer = await page.evaluate(() => {
    const dialog = document.getElementById('flowai-conversations-drawer');
    return Boolean(dialog && document.activeElement && dialog.contains(document.activeElement));
  });
  expect(focusInsideDrawer).toBe(true);

  // Open a row's "More actions" menu inside the drawer via keyboard focus (no forced click);
  // Escape closes only the menu.
  const firstRowBtn = drawer.locator('.af-v2-convo-btn').first();
  const rowMenuTrigger = drawer.getByRole('button', { name: /^More actions for / }).first();
  await firstRowBtn.focus();
  await page.keyboard.press('Tab');
  await expect(rowMenuTrigger).toBeFocused();
  await expect(rowMenuTrigger).toBeVisible();
  await rowMenuTrigger.click();
  const deleteItem = drawer.getByRole('button', { name: 'Delete conversation', exact: true }).first();
  await expect(deleteItem).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(deleteItem).toBeHidden();
  await expect(drawer).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expect(toggle).toBeFocused();
});

test('at 390x844 there is no page-level horizontal overflow, overflowing table is focusable, and axe passes', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
  await expect(log.getByRole('cell', { name: 'RTX 4000 Ada' })).toBeVisible();

  const table = log.locator('table').first();
  await expect(table).toBeVisible();
  const tableOverflows = await table.evaluate(el => el.scrollWidth > el.clientWidth);
  expect(tableOverflows).toBe(true);
  await expect(table).toHaveAttribute('tabindex', '0');
  await expect(table).toHaveAttribute('data-overflow', 'true');
  await table.focus();
  await expect(table).toBeFocused();

  const composer = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await expect(composer).toBeVisible();
  const composerBox = await composer.boundingBox();
  expect(composerBox).not.toBeNull();
  expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(844);

  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);

  const mobileScan = await runAxeWcagAA(page);
  expect(mobileScan.violations, '390px wide-table axe violations').toEqual([]);
});

test('at 390x844 welcome state shows New conversation untruncated in the header', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });

  const title = page.locator('.af-v2-flowai-title');
  await expect(title).toBeVisible();
  await expect(title).toHaveText('New conversation');
  const fit = await title.evaluate(el => ({
    scrollWidth: el.scrollWidth,
    clientWidth: el.clientWidth,
  }));
  expect(fit.scrollWidth).toBeLessThanOrEqual(fit.clientWidth);
});

test('copy button copies assistant text and announces Copied', async ({ browserName, context, page }) => {
  if (browserName === 'chromium') {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  } else {
    // Playwright Firefox rejects Chromium's clipboard-* permission names in grantPermissions;
    // install an explicit controlled stub for the success path (never swallowing real rejections).
    await page.addInitScript(() => {
      const proto = window.Clipboard?.prototype;
      if (!proto) return;
      proto.writeText = function (text: string) {
        (window as unknown as { __afCopiedText?: string }).__afCopiedText = text;
        return Promise.resolve();
      };
    });
  }
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const copyBtn = page.getByRole('button', { name: 'Copy message', exact: true }).first();
  await expect(copyBtn).toBeVisible();
  await copyBtn.click();

  await expect(page.locator('.af-v2-msg-actions').first()).toContainText('Copied');
  await expect(page.locator('.af-flowai [role="status"]').filter({ hasText: 'Copied' })).toHaveCount(1);
  const clipboardText = browserName === 'chromium'
    ? await page.evaluate(() => navigator.clipboard.readText())
    : await page.evaluate(() => (window as unknown as { __afCopiedText?: string }).__afCopiedText ?? '');
  expect(clipboardText).toContain('Transcode summary');
});

test('copy button reports Copy failed when clipboard writeText rejects', async ({ page }) => {
  await page.addInitScript(() => {
    const proto = window.Clipboard?.prototype;
    if (!proto) return;
    proto.writeText = function () {
      return Promise.reject(new DOMException('Clipboard write denied', 'NotAllowedError'));
    };
  });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const copyBtn = page.getByRole('button', { name: 'Copy message', exact: true }).first();
  await expect(copyBtn).toBeVisible();
  await copyBtn.click();

  const actions = page.locator('.af-v2-msg-actions').first();
  await expect(actions).toContainText('Copy failed');
  await expect(actions).not.toContainText('Copied');
  await expect(page.locator('.af-flowai [role="status"]').filter({ hasText: 'Copy failed' })).toHaveCount(1);
});

test('copy button reports Copy failed when navigator.clipboard is unavailable', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      get: () => undefined,
    });
  });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const copyBtn = page.getByRole('button', { name: 'Copy message', exact: true }).first();
  await expect(copyBtn).toBeVisible();
  await copyBtn.click();

  const actions = page.locator('.af-v2-msg-actions').first();
  await expect(actions).toContainText('Copy failed');
  await expect(actions).not.toContainText('Copied');
  await expect(page.locator('.af-flowai [role="status"]').filter({ hasText: 'Copy failed' })).toHaveCount(1);
});

test('approval card displays facts, expands proposal JSON, and navigates to Approval Inbox', async ({ page }) => {
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const approvalCard = page.locator('.af-v2-approval').first();
  await expect(approvalCard).toBeVisible();
  await expect(approvalCard).not.toHaveAttribute('role', 'status');
  await expect(approvalCard.getByRole('heading', { name: 'Human approval required', exact: true, level: 3 })).toBeVisible();

  const facts = approvalCard.locator('.af-v2-callout-facts');
  await expect(facts).toContainText('Prune transcode cache');
  await expect(facts).toContainText('atlas.example.com');
  await expect(facts).toContainText('Low');
  await expect(facts).toContainText('#412');

  const inspectSummary = approvalCard.locator('summary', { hasText: 'Inspect proposal' });
  await inspectSummary.click();
  await expect(approvalCard.locator('.af-v2-approval-json')).toContainText('prune_transcode_cache');

  await approvalCard.getByRole('button', { name: 'Review in Approval Inbox', exact: true }).click();
  await expect(page.getByTestId('nav-inbox')).toHaveAttribute('aria-current', 'page', { timeout: 10_000 });
});

for (const theme of ['dark', 'light'] as const) {
  test(`FlowAI welcome and conversation states pass WCAG AA axe scan in ${theme} theme`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await setupFlowAiMocks(page, { seedThreads: true, preserveStorage: true });
    await page.addInitScript((value) => {
      window.localStorage.setItem('aetherflow-theme', value);
    }, theme);

    await page.goto('/?tab=ai');
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.locator('.af-v2-approval')).toBeVisible();

    const conversationScan = await runAxeWcagAA(page);
    expect(conversationScan.violations, `${theme} conversation axe violations`).toEqual([]);

    await page.getByRole('button', { name: 'New conversation', exact: true }).click();
    await expect(page.locator('.af-v2-sugg-card')).toHaveCount(4);

    const welcomeScan = await runAxeWcagAA(page);
    expect(welcomeScan.violations, `${theme} welcome axe violations`).toEqual([]);
  });
}

// B4-1: Resting scroll after Markdown worker render on desktop viewports.
for (const viewport of [
  { width: 1920, height: 1080 },
  { width: 1280, height: 800 },
] as const) {
  test(`at ${viewport.width}x${viewport.height} long conversation rests scrolled to end with approval CTA clear of the dock`, async ({ page }) => {
    await page.setViewportSize(viewport);
    await setupFlowAiMocks(page, { customThreads: buildLongProposalThreads() });
    await page.goto('/?tab=ai');

    const reviewBtn = page.getByRole('button', { name: 'Review in Approval Inbox', exact: true });
    await expect(reviewBtn).toBeAttached();
    await waitForMarkdownRendered(page);

    const metrics = await page.evaluate(() => {
      const scroller = document.querySelector('.af-v2-chat-scroll');
      const dock = document.querySelector('.af-v2-chat-dock');
      const btn = Array.from(document.querySelectorAll('button')).find(
        el => el.textContent?.trim() === 'Review in Approval Inbox',
      );
      if (!scroller || !dock || !btn) return null;
      const sRect = scroller.getBoundingClientRect();
      const dRect = dock.getBoundingClientRect();
      const bRect = btn.getBoundingClientRect();
      return {
        scrollTop: scroller.scrollTop,
        scrollHeight: scroller.scrollHeight,
        clientHeight: scroller.clientHeight,
        gapToEnd: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
        scrollerTop: sRect.top,
        dockTop: dRect.top,
        buttonTop: bRect.top,
        buttonBottom: bRect.bottom,
      };
    });

    expect(metrics).not.toBeNull();
    expect(metrics!.scrollHeight).toBeGreaterThan(metrics!.clientHeight);
    expect(metrics!.gapToEnd, 'scroller gap to end').toBeLessThanOrEqual(2);
    expect(metrics!.buttonTop, 'Review button top inside scroller').toBeGreaterThanOrEqual(metrics!.scrollerTop);
    expect(metrics!.buttonBottom, 'Review button bottom >= 8px above dock').toBeLessThanOrEqual(metrics!.dockTop - 8);
  });
}

// B4-2: Failure callout stays fully visible above the dock with >= 16px clearance.
test('after a failed send the full failure callout is visible with >= 16px clearance above the dock', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupFlowAiMocks(page, { customThreads: buildLongProposalThreads() });
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, route => route.fulfill({
    status: 503,
    json: {
      code: 'PROVIDER_UNAVAILABLE',
      message: 'Upstream inference gateway timed out (503 Service Unavailable). Retry shortly or switch providers.',
    },
  }));

  await page.goto('/?tab=ai');
  await waitForMarkdownRendered(page);

  await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Check current worker queue backlog across atlas and vega.');
  await page.getByRole('button', { name: 'Send', exact: true }).click();

  const failure = page.locator('.af-v2-failure').first();
  await expect(failure).toBeVisible();
  await page.evaluate(
    () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
  );

  const metrics = await page.evaluate(() => {
    const scroller = document.querySelector('.af-v2-chat-scroll');
    const dock = document.querySelector('.af-v2-chat-dock');
    const callout = document.querySelector('.af-v2-failure');
    if (!scroller || !dock || !callout) return null;
    const sRect = scroller.getBoundingClientRect();
    const dRect = dock.getBoundingClientRect();
    const fRect = callout.getBoundingClientRect();
    return {
      gapToEnd: scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
      scrollerTop: sRect.top,
      dockTop: dRect.top,
      failureTop: fRect.top,
      failureBottom: fRect.bottom,
    };
  });

  expect(metrics).not.toBeNull();
  expect(metrics!.gapToEnd, 'scroller gap to end after failure').toBeLessThanOrEqual(2);
  expect(metrics!.failureTop, 'failure callout top inside scroller').toBeGreaterThanOrEqual(metrics!.scrollerTop);
  expect(metrics!.failureBottom, 'failure callout bottom >= 16px above dock').toBeLessThanOrEqual(metrics!.dockTop - 16);
});

// B4-3: No #main-content overflow or header vertical shift between idle and busy.
test('main-content stays locked with zero scroll drift and unchanged header top in idle and busy', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupFlowAiMocks(page, { customThreads: buildLongProposalThreads() });

  let releaseRequest: () => void = () => {};
  const holdPromise = new Promise<void>((resolve) => {
    releaseRequest = resolve;
  });
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, async (route) => {
    await holdPromise;
    await route.abort('aborted').catch(() => {});
  });

  try {
    await page.goto('/?tab=ai');
    await waitForMarkdownRendered(page);

    const measureShell = () => page.evaluate(() => {
      const main = document.getElementById('main-content');
      const header = document.querySelector('.af-v2-flowai-head');
      if (!main || !header) return null;
      return {
        scrollHeight: main.scrollHeight,
        clientHeight: main.clientHeight,
        scrollTop: main.scrollTop,
        headerTop: header.getBoundingClientRect().top,
      };
    });

    const idle = await measureShell();
    expect(idle).not.toBeNull();
    expect(idle!.scrollHeight, 'idle #main-content scrollHeight').toBeLessThanOrEqual(idle!.clientHeight + 1);
    expect(idle!.scrollTop, 'idle #main-content scrollTop').toBe(0);

    await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Check cache saturation again.');
    await page.getByRole('button', { name: 'Send', exact: true }).click();
    await expect(page.getByText('FlowAI is analyzing…')).toBeVisible();
    await page.evaluate(
      () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
    );

    const busy = await measureShell();
    expect(busy).not.toBeNull();
    expect(busy!.scrollHeight, 'busy #main-content scrollHeight').toBeLessThanOrEqual(busy!.clientHeight + 1);
    expect(busy!.scrollTop, 'busy #main-content scrollTop').toBe(0);
    expect(busy!.headerTop, 'header top unchanged between idle and busy').toBe(idle!.headerTop);
  } finally {
    releaseRequest();
  }
});

// B4-4 & B4-12 (r4) + B4-3 / B5-1 (r6): Code-block and table overflow cues + focusability
// at 390px and clean attribute removal at 1920px (no table hysteresis latch).
test('overflowing TOML pre, fixture table, and expanded approval JSON expose focus and overflow cue at 390px and clear at 1920px', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setupFlowAiMocks(page, { customThreads: buildLongProposalThreads() });
  await page.goto('/?tab=ai');
  await waitForMarkdownRendered(page);

  const pre = page.locator('.af-v2-md-body pre').first();
  await expect(pre).toBeVisible();
  expect(await pre.evaluate(el => el.scrollWidth > el.clientWidth), 'TOML pre overflows at 390px').toBe(true);
  await expect(pre).toHaveAttribute('data-overflow', 'true');
  await expect(pre).toHaveAttribute('tabindex', '0');

  const table = page.locator('.af-v2-md-body table').first();
  await expect(table).toBeVisible();
  expect(await table.evaluate(el => el.scrollWidth > el.clientWidth), 'fixture table overflows at 390px').toBe(true);
  await expect(table).toHaveAttribute('data-overflow', 'true');
  await expect(table).toHaveAttribute('tabindex', '0');
  const tableHint = page.locator('.af-v2-md-body .af-v2-table-scroll-hint');
  await expect(tableHint).toHaveCount(1);
  await expect(tableHint).toBeVisible();
  await expect(tableHint).toHaveText('Scroll for more →');
  await expect(tableHint).toHaveAttribute('aria-hidden', 'true');
  expect(
    await table.evaluate(el => Boolean(el.nextElementSibling?.classList.contains('af-v2-table-scroll-hint'))),
    'scroll hint immediately follows overflowing table',
  ).toBe(true);

  // B4-12: Expand proposal JSON at 390px and verify focusability + axe scrollable-region-focusable.
  const approvalCard = page.locator('.af-v2-approval').first();
  await approvalCard.locator('summary', { hasText: 'Inspect proposal' }).click();
  const approvalJson = approvalCard.locator('.af-v2-approval-json');
  await expect(approvalJson).toBeVisible();
  const jsonOverflows = await approvalJson.evaluate(
    el => el.scrollHeight > el.clientHeight || el.scrollWidth > el.clientWidth,
  );
  expect(jsonOverflows, 'expanded approval JSON overflows at 390px').toBe(true);
  await expect(approvalJson).toHaveAttribute('tabindex', '0');
  await approvalJson.focus();
  await expect(approvalJson).toBeFocused();

  await page.evaluate(axe.source);
  const focusableScan = await page.evaluate(async () => {
    const analyzer = (window as unknown as { axe: typeof axe }).axe;
    return analyzer.run(document, { runOnly: { type: 'rule', values: ['scrollable-region-focusable'] } });
  });
  expect(focusableScan.violations, 'axe scrollable-region-focusable at 390px').toEqual([]);

  // At 1920x1080 both the TOML pre and the fixture table fit without overflow and drop both attributes.
  await page.setViewportSize({ width: 1920, height: 1080 });
  await expect.poll(async () => pre.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await expect(pre).not.toHaveAttribute('data-overflow', 'true');
  await expect(pre).not.toHaveAttribute('tabindex', /.*/);

  await expect(table).not.toHaveAttribute('data-overflow', 'true');
  await expect(table).not.toHaveAttribute('tabindex', /.*/);
  await expect.poll(async () => table.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await expect(tableHint).toHaveCount(0);
});

// B4-5 (r4) & B4-3 / B2-5 (r5): Open sidebar row menu stays within the sidebar's right edge and clears the active row.
test('open sidebar row menu stays inside the sidebar right edge and clears the active row', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const sidebar = page.locator('aside.af-v2-convos');
  await expect(sidebar).toBeVisible();

  const firstRowBtn = sidebar.locator('.af-v2-convo-btn').first();
  const trigger = sidebar.getByRole('button', { name: /^More actions for / }).first();
  await firstRowBtn.focus();
  await page.keyboard.press('Tab');
  await expect(trigger).toBeFocused();
  await expect(trigger).toBeVisible();
  await trigger.click();

  const openMenu = sidebar.locator('.af-menu:popover-open').first();
  await expect(openMenu).toBeVisible();
  const bounds = await page.evaluate(() => {
    const aside = document.querySelector('aside.af-v2-convos');
    const activeRow = aside?.querySelector('.af-v2-convo-item[data-active="true"]');
    const menu = aside?.querySelector('.af-menu:popover-open');
    if (!aside || !activeRow || !menu) return null;
    const menuRect = menu.getBoundingClientRect();
    return {
      sidebarRight: aside.getBoundingClientRect().right,
      menuRight: menuRect.right,
      activeRowBottom: activeRow.getBoundingClientRect().bottom,
      menuTop: menuRect.top,
    };
  });
  expect(bounds).not.toBeNull();
  expect(bounds!.menuRight, 'open row menu right edge <= sidebar right edge').toBeLessThanOrEqual(bounds!.sidebarRight + 0.5);
  expect(bounds!.menuTop, 'open row menu top edge >= active row bottom edge').toBeGreaterThanOrEqual(bounds!.activeRowBottom);
});

// B4-6a: Focus returns to welcome composer with restored draft after a failed first send.
test('failed first send from welcome screen returns focus to the welcome composer with the draft restored', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, route => route.fulfill({
    status: 503,
    json: { code: 'PROVIDER_UNAVAILABLE', message: 'Upstream provider timed out.' },
  }));

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });

  const draft = 'Inspect NVENC pressure after failed first send.';
  const textbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await textbox.click();
  await textbox.fill(draft);
  await page.keyboard.press('Enter');

  await expect(page.locator('.af-v2-failure')).toBeVisible();
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true');
  const welcomeTextbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await expect(welcomeTextbox).toHaveValue(draft);
  await expect(welcomeTextbox).toBeFocused();
});

// B4-6b: Escape clears the drawer search before closing the drawer.
test('at 1024x768 Escape clears drawer search before closing the drawer', async ({ page }) => {
  await page.setViewportSize({ width: 1024, height: 768 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const toggle = page.getByRole('button', { name: 'Conversations', exact: true });
  const drawer = page.locator('#flowai-conversations-drawer');
  await toggle.click();
  await expect(drawer).toBeVisible();

  const search = drawer.getByRole('searchbox', { name: 'Search conversations', exact: true });
  await search.click();
  await search.fill('WireGuard');
  await expect(drawer.locator('.af-v2-convo-btn')).toHaveCount(1);

  await page.keyboard.press('Escape');
  await expect(search).toHaveValue('');
  await expect(drawer.locator('.af-v2-convo-btn')).toHaveCount(4);
  await expect(drawer).toBeVisible();

  await page.keyboard.press('Escape');
  await expect(drawer).toBeHidden();
  await expect(toggle).toBeFocused();
});

// B4-6c: Picker Home/End navigation and focusout close.
test('model picker supports Home/End radio navigation and closes on focusout', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const chip = page.locator('#flowai-model-chip');
  const popover = page.locator('#flowai-model-popover');
  await chip.click();
  await expect(popover).toBeVisible();

  const providers = popover.getByRole('radiogroup', { name: 'Provider', exact: true });
  const firstRadio = providers.locator('button[role="radio"][data-provider="claude-cli"]');
  const geminiRadio = providers.locator('button[role="radio"][data-provider="gemini"]');
  const lastRadio = providers.locator('button[role="radio"][data-provider="ollama"]');

  await geminiRadio.focus();
  await page.keyboard.press('End');
  await expect(lastRadio).toBeFocused();
  await expect(lastRadio).toHaveAttribute('aria-checked', 'true');
  await expect(lastRadio).toHaveAttribute('tabindex', '0');

  await page.keyboard.press('Home');
  await expect(firstRadio).toBeFocused();
  await expect(firstRadio).toHaveAttribute('aria-checked', 'true');
  await expect(firstRadio).toHaveAttribute('tabindex', '0');

  // Moving focus outside both the popover and chip closes the popover via focusout.
  const composer = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await composer.focus();
  await expect(popover).toBeHidden();
});

// B4-6d: Scroll position snaps on first turn and resets to top on first-turn rollback.
test('first-turn rollback resets scroll position to the top of the welcome screen', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 480 });
  await setupFlowAiMocks(page);

  let failFirstSend: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    failFirstSend = resolve;
  });
  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, async (route) => {
    await gate;
    await route.fulfill({
      status: 503,
      json: { code: 'PROVIDER_UNAVAILABLE', message: 'Upstream unavailable.' },
    });
  });

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });

  const scrolled = await page.evaluate(() => {
    const scroller = document.querySelector('.af-v2-chat-scroll');
    if (!scroller) return { overflow: false, scrollTop: 0 };
    scroller.scrollTop = scroller.scrollHeight;
    return {
      overflow: scroller.scrollHeight > scroller.clientHeight,
      scrollTop: scroller.scrollTop,
    };
  });
  expect(scrolled.overflow, 'welcome scroller overflows at 1280x480').toBe(true);
  expect(scrolled.scrollTop).toBeGreaterThan(0);

  await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Trigger first-turn rollback.');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByText('FlowAI is analyzing…')).toBeVisible();

  const busyGap = await page.evaluate(() => {
    const scroller = document.querySelector('.af-v2-chat-scroll');
    return scroller ? scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight : -1;
  });
  expect(busyGap, 'first turn snaps to bottom').toBeLessThanOrEqual(2);

  failFirstSend();
  await expect(page.locator('.af-v2-failure')).toBeVisible();
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true');

  const rolledBackScrollTop = await page.evaluate(() => {
    const scroller = document.querySelector('.af-v2-chat-scroll');
    return scroller ? scroller.scrollTop : -1;
  });
  expect(rolledBackScrollTop, 'rolled-back welcome view scrolls to top').toBe(0);
});

// B4-6e: Firefox textarea rows fallback (hard newlines + B3-7 wrapped text).
test('in Firefox textarea rows fallback grows on hard newlines and caps at 8', async ({ browserName, page }) => {
  test.skip(browserName !== 'firefox', 'Firefox lacks CSS field-sizing: content and uses the rows fallback.');
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const textbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await expect(textbox).toHaveAttribute('rows', '2', { timeout: 15_000 });

  await textbox.fill('a\nb\nc');
  await expect(textbox).toHaveAttribute('rows', '3');

  await textbox.fill('1\n2\n3\n4\n5\n6\n7\n8\n9\n10');
  await expect(textbox).toHaveAttribute('rows', '8');
});

test('in Firefox textarea rows fallback grows on soft-wrapped text and caps at 8', async ({ browserName, page }) => {
  test.skip(browserName !== 'firefox', 'Firefox lacks CSS field-sizing: content and uses the B3-7 wrapped rows fallback.');
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const textbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await expect(textbox).toHaveAttribute('rows', '2', { timeout: 15_000 });

  // Single paragraph with no hard newlines that wraps past 2 visual lines.
  await textbox.fill('transcode '.repeat(50).trim());
  await expect.poll(async () => Number(await textbox.getAttribute('rows'))).toBeGreaterThan(2);
  expect(Number(await textbox.getAttribute('rows'))).toBeLessThanOrEqual(8);

  // Very long single paragraph caps at 8 rows.
  await textbox.fill('transcode '.repeat(260).trim());
  await expect(textbox).toHaveAttribute('rows', '8');
});

// B4-6f: Copy double-click race — a stale earlier success must not overwrite a later failure.
test('copy double-click race keeps Copy failed when a second click rejects before the first resolves', async ({ page }) => {
  await page.addInitScript(() => {
    const proto = window.Clipboard?.prototype;
    if (!proto) return;
    let calls = 0;
    (window as unknown as { __copyCalls?: number }).__copyCalls = 0;
    proto.writeText = function () {
      calls += 1;
      (window as unknown as { __copyCalls?: number }).__copyCalls = calls;
      if (calls === 1) {
        return new Promise<void>((resolve) => {
          (window as unknown as { __resolveFirstCopy?: () => void }).__resolveFirstCopy = resolve;
        });
      }
      return Promise.reject(new DOMException('Second copy rejected', 'NotAllowedError'));
    };
  });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');
  await waitForMarkdownRendered(page);

  const copyBtn = page.getByRole('button', { name: 'Copy message', exact: true }).first();
  await expect(copyBtn).toBeVisible();

  await copyBtn.click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __copyCalls?: number }).__copyCalls ?? 0)).toBe(1);
  await copyBtn.click();

  const actions = page.locator('.af-v2-msg-actions').first();
  await expect(actions).toContainText('Copy failed');
  await expect(actions).not.toContainText('Copied');
  await expect(page.locator('.af-flowai [role="status"]').filter({ hasText: 'Copy failed' })).toHaveCount(1);

  // Resolve the superseded first click's clipboard promise; "Copy failed" must stay intact.
  await page.evaluate(() => {
    (window as unknown as { __resolveFirstCopy?: () => void }).__resolveFirstCopy?.();
  });
  await page.waitForTimeout(150);
  await expect(actions).toContainText('Copy failed');
  await expect(actions).not.toContainText('Copied');
});

// B4-1 (r5): 60 s relative-time clock ticks update visible text without mutating live-region announcements.
test('clock ticks update visible relative times only inside aria-hidden subtrees', async ({ page }) => {
  const baseTime = new Date('2026-12-03T18:00:00Z');
  await page.clock.install({ time: baseTime });

  const baseMs = baseTime.getTime();
  const recentThreads = [
    {
      id: 'thread-clock-noise',
      title: 'Check NVENC queue health',
      createdAt: new Date(baseMs - 9 * 60_000).toISOString(),
      messages: [
        {
          role: 'user',
          at: new Date(baseMs - 9 * 60_000).toISOString(),
          text: 'Check NVENC load on atlas.example.com.',
        },
        {
          role: 'assistant',
          at: new Date(baseMs - 8 * 60_000).toISOString(),
          model: 'gemini-4-argon',
          provider: 'gemini',
          text: 'NVENC encoder load is steady at **31%** on `atlas.example.com`.',
        },
        {
          role: 'user',
          at: new Date(baseMs - 4 * 60_000).toISOString(),
          text: 'How about vega.example.com?',
        },
        {
          role: 'assistant',
          at: new Date(baseMs - 3 * 60_000).toISOString(),
          model: 'gemini-4-argon',
          provider: 'gemini',
          text: '`vega.example.com` has two active 4K transcodes with **68%** headroom.',
        },
      ],
    },
  ];

  await setupFlowAiMocks(page, { customThreads: recentThreads });
  await page.goto('/?tab=ai');
  await waitForMarkdownRendered(page);

  const metas = page.locator('.af-v2-ai-meta');
  await expect(metas).toHaveCount(2);
  await expect(metas.nth(0)).toContainText('8 min ago');
  await expect(metas.nth(1)).toContainText('3 min ago');

  await page.evaluate(() => {
    const log = document.querySelector('[role="log"]');
    if (!log) throw new Error('Missing [role="log"]');
    const records: Array<{
      type: string;
      inAriaHidden: boolean;
      targetDesc: string;
      text: string;
    }> = [];
    const observer = new MutationObserver((list) => {
      for (const record of list) {
        const targetEl = record.target.nodeType === Node.ELEMENT_NODE
          ? (record.target as Element)
          : record.target.parentElement;
        const inAriaHidden = Boolean(targetEl?.closest('[aria-hidden="true"]'));
        const targetDesc = targetEl
          ? `${targetEl.tagName.toLowerCase()}.${(targetEl.getAttribute('class') || '').trim().replace(/\s+/g, '.')}`
          : String(record.target.nodeName);
        records.push({
          type: record.type,
          inAriaHidden,
          targetDesc,
          text: (record.target.textContent || '').trim().slice(0, 80),
        });
      }
    });
    observer.observe(log, { subtree: true, childList: true, characterData: true });
    (window as unknown as {
      __flowAiClockObserver?: MutationObserver;
      __flowAiClockMutations?: typeof records;
    }).__flowAiClockObserver = observer;
    (window as unknown as { __flowAiClockMutations?: typeof records }).__flowAiClockMutations = records;
  });

  await page.clock.fastForward(65_000);
  await expect(metas.nth(0)).toContainText('9 min ago');
  await expect(metas.nth(1)).toContainText('4 min ago');
  await page.evaluate(
    () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
  );

  const mutations = await page.evaluate(() => {
    const win = window as unknown as {
      __flowAiClockObserver?: MutationObserver;
      __flowAiClockMutations?: Array<{
        type: string;
        inAriaHidden: boolean;
        targetDesc: string;
        text: string;
      }>;
    };
    win.__flowAiClockObserver?.disconnect();
    return win.__flowAiClockMutations ?? [];
  });

  expect(mutations.length, 'clock tick should mutate relative-time text').toBeGreaterThan(0);
  expect(
    mutations.filter(m => !m.inAriaHidden),
    'all live-region mutations during clock tick must stay inside [aria-hidden="true"]',
  ).toEqual([]);
});

// B4-2 (r5): Scrolled-up reader stays put when a reply arrives, and a new user send brings the new turn into view.
test('scrolled-up reader stays put on incoming reply and new send snaps user turn above dock', async ({ page }) => {
  await page.setViewportSize({ width: 1920, height: 1080 });
  await setupFlowAiMocks(page, { customThreads: buildLongProposalThreads() });

  let sendCount = 0;
  let releaseFirstReply: () => void = () => {};
  const firstGate = new Promise<void>((resolve) => {
    releaseFirstReply = resolve;
  });
  let releaseSecondReply: () => void = () => {};
  const secondGate = new Promise<void>((resolve) => {
    releaseSecondReply = resolve;
  });

  await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, async (route) => {
    sendCount += 1;
    if (sendCount === 1) {
      await firstGate;
      await route.fulfill({
        status: 200,
        json: {
          reply: [
            '### Evening NVENC Queue Breakdown',
            '',
            'Detailed per-node queue telemetry confirms steady encoder headroom:',
            '',
            '| Node | Queued | Active | Headroom |',
            '| --- | --- | --- | --- |',
            '| `atlas.example.com` | 0 | 1 | High |',
            '| `vega.example.com` | 1 | 2 | Very High |',
            '| `nova.example.com` | 0 | 1 | Moderate |',
            '',
            '- Peak burst latency remained below **420 ms** across all three workers.',
            '- Cache prune policy requires no immediate weight change.',
          ].join('\n'),
        },
      });
      return;
    }
    await secondGate;
    await route.abort('aborted').catch(() => {});
  });

  try {
    await page.goto('/?tab=ai');
    await waitForMarkdownRendered(page);

    const textbox = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
    const sendBtn = page.getByRole('button', { name: 'Send', exact: true });

    // Start first request, then scroll all the way to the top before the 200 reply lands.
    await textbox.fill('Show me a breakdown of recent NVENC queue spikes.');
    await sendBtn.click();
    await expect(page.getByText('FlowAI is analyzing…')).toBeVisible();

    const beforeScrollTop = await page.evaluate(async () => {
      const scroller = document.querySelector('.af-v2-chat-scroll');
      if (!scroller) return -1;
      scroller.scrollTop = 0;
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      return scroller.scrollTop;
    });
    expect(beforeScrollTop, 'scrolled to top before reply resolves').toBe(0);

    releaseFirstReply();
    const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
    await expect(log).toContainText('Evening NVENC Queue Breakdown');
    await waitForMarkdownRendered(page);

    const afterReplyScrollTop = await page.evaluate(() => {
      const scroller = document.querySelector('.af-v2-chat-scroll');
      return scroller ? scroller.scrollTop : -1;
    });
    expect(
      Math.abs(afterReplyScrollTop - beforeScrollTop),
      'scrollTop stays unchanged (±2px) for a scrolled-up reader after reply renders',
    ).toBeLessThanOrEqual(2);

    // Scroll up explicitly again, send a second message, and verify the new user turn is fully visible above the dock.
    await page.evaluate(async () => {
      const scroller = document.querySelector('.af-v2-chat-scroll');
      if (!scroller) return;
      scroller.scrollTop = 0;
      await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    });

    const secondPrompt = 'Now summarize disk IOPS pressure across the cluster.';
    await textbox.fill(secondPrompt);
    await sendBtn.click();
    await expect(page.getByText('FlowAI is analyzing…')).toBeVisible();
    await page.evaluate(
      () => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
    );

    const turnMetrics = await page.evaluate((promptText) => {
      const scroller = document.querySelector('.af-v2-chat-scroll');
      const dock = document.querySelector('.af-v2-chat-dock');
      const userTurns = Array.from(document.querySelectorAll('.af-v2-msg-user'));
      const latestTurn = userTurns.reverse().find(el => el.textContent?.includes(promptText));
      if (!scroller || !dock || !latestTurn) return null;
      const sRect = scroller.getBoundingClientRect();
      const dRect = dock.getBoundingClientRect();
      const uRect = latestTurn.getBoundingClientRect();
      return {
        scrollerTop: sRect.top,
        dockTop: dRect.top,
        userTop: uRect.top,
        userBottom: uRect.bottom,
      };
    }, secondPrompt);

    expect(turnMetrics).not.toBeNull();
    expect(turnMetrics!.userTop, 'new user turn top inside scroller').toBeGreaterThanOrEqual(turnMetrics!.scrollerTop);
    expect(turnMetrics!.userBottom, 'new user turn bottom above dock').toBeLessThanOrEqual(turnMetrics!.dockTop);
  } finally {
    releaseFirstReply();
    releaseSecondReply();
  }
});

// B4-3 / B2-1 (r5): Natural message counts ("2 messages") and zero-message draft omission.
test('sidebar rows and header subtitle show natural message counts and omit zero-message counts', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const activeRowMeta = page.locator('aside.af-v2-convos .af-v2-convo-item[data-active="true"] .af-v2-convo-meta');
  const headerSub = page.locator('.af-v2-flowai-sub');

  await expect(activeRowMeta).toContainText('2 messages');
  await expect(activeRowMeta).not.toContainText('Messages:');
  await expect(headerSub).toContainText('2 messages');
  await expect(headerSub).not.toContainText('Messages:');

  // A brand-new zero-message conversation row omits the count completely.
  await page.getByRole('button', { name: 'New conversation', exact: true }).click();
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true');
  const draftRowMeta = page.locator('aside.af-v2-convos .af-v2-convo-item[data-active="true"] .af-v2-convo-meta');
  await expect(draftRowMeta).toBeVisible();
  await expect(draftRowMeta).not.toHaveText(/\b\d+\s+messages?\b|Messages:/i);
});

// B4-3 / B2-2 (r5): At 390x844 in coarse/touch mode, the model chip never truncates "Gemini 4 Carbon".
test('at 390x844 in touch mode the model chip fits Gemini 4 Carbon without truncation', async ({ browser, browserName }) => {
  const contextOptions = browserName === 'chromium'
    ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }
    : { viewport: { width: 390, height: 844 } };
  const context = await browser.newContext(contextOptions);
  const page = await context.newPage();

  try {
    await installAetherFlowMocks(page, { preserveStorage: true });
    await page.route('**/api/v1/auth/settings', route => route.fulfill({
      json: {
        ...configuredSettings(),
        aiProvider: 'gemini',
        aiModel: 'gemini-4-carbon',
      },
    }));
    await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
      json: {
        defaultProvider: 'gemini',
        defaultModel: 'gemini-4-carbon',
        providers: [
          {
            id: 'gemini',
            kind: 'cloud',
            configured: true,
            source: 'key',
            enabled: true,
            selectable: true,
            models: [
              { id: 'gemini-4-carbon', label: 'Gemini 4 Carbon', default: true, legacy: false, discovered: false },
              { id: 'gemini-4-argon', label: 'Gemini 4 Argon', default: false, legacy: false, discovered: false },
            ],
          },
        ],
      },
    }));
    const threads = buildLongProposalThreads();
    await page.addInitScript(({ seededThreads, forceTouchAttr }) => {
      window.localStorage.clear();
      window.sessionStorage.clear();
      if (forceTouchAttr) {
        window.localStorage.setItem('aetherflow-touch-mode', 'on');
      }
      window.sessionStorage.setItem('aetherflow-ai-sessions:1', JSON.stringify(seededThreads));
    }, { seededThreads: threads, forceTouchAttr: browserName !== 'chromium' });

    await page.goto('/?tab=ai');
    const chip = page.locator('#flowai-model-chip');
    const chipLabel = chip.locator('.af-v2-flowai-chip-label');
    await expect(chipLabel).toHaveText('Gemini 4 Carbon', { timeout: 15_000 });

    const assertChipUntruncated = async (stateLabel: string) => {
      const fit = await page.evaluate(() => {
        const btn = document.getElementById('flowai-model-chip');
        const label = btn?.querySelector('.af-v2-flowai-chip-label');
        if (!btn || !label) return null;
        return {
          chipScrollWidth: btn.scrollWidth,
          chipClientWidth: btn.clientWidth,
          labelScrollWidth: label.scrollWidth,
          labelClientWidth: label.clientWidth,
          docOverflow: document.documentElement.scrollWidth - window.innerWidth,
        };
      });
      expect(fit, `${stateLabel} chip measurements`).not.toBeNull();
      expect(fit!.chipScrollWidth, `${stateLabel} chip scrollWidth <= clientWidth`).toBeLessThanOrEqual(fit!.chipClientWidth);
      expect(fit!.labelScrollWidth, `${stateLabel} chip label scrollWidth <= clientWidth`).toBeLessThanOrEqual(fit!.labelClientWidth);
      expect(fit!.docOverflow, `${stateLabel} zero horizontal page overflow`).toBeLessThanOrEqual(0);
    };

    await assertChipUntruncated('populated');

    // Also verify the empty welcome conversation header at 390x844 touch.
    await page.getByRole('button', { name: 'New conversation', exact: true }).click();
    await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true');
    await assertChipUntruncated('welcome');
  } finally {
    await context.close();
  }
});

// B4-2 / B3-2 & B3-3 (r6): Member with no configured providers sees cause + next step panel
// (no composer, no button) and role-accurate welcome lede and status line.
test('member with no providers sees no-provider panel and member wording without composer or button', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
      aiModel: '',
      localProvider: '',
      localModel: '',
      permittedAiProviders: [],
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: { defaultProvider: '', defaultModel: '', providers: [] },
  }));

  await page.goto('/?tab=ai');
  const memberPanel = page.locator('.af-v2-member-help');
  await expect(memberPanel).toBeVisible({ timeout: 15_000 });
  // B4-2 / B3-6 (r7): the panel is guidance, not a status message.
  await expect(memberPanel).not.toHaveAttribute('role', 'status');
  await expect(memberPanel.getByRole('heading', { name: 'No AI provider is ready', exact: true })).toBeVisible();
  await expect(
    memberPanel.getByText(
      'Ask an administrator to connect one in Settings. You can chat here once it is set up.',
      { exact: true },
    ),
  ).toBeVisible();
  await expect(memberPanel.getByRole('button')).toHaveCount(0);
  await expect(page.locator('.af-v2-setup-card')).toHaveCount(0);
  await expect(page.locator('.af-v2-welcome-composer')).toHaveCount(0);
  await expect(page.getByLabel('Message FlowAI')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toHaveCount(0);
  await expect(page.locator('.af-v2-sugg-card')).toHaveCount(0);
  await expect(page.getByRole('button', { name: /Configure |Manage providers|Set up a provider/i })).toHaveCount(0);

  await expect(page.locator('.af-v2-welcome-lede')).toHaveText(
    'Ask FlowAI questions on This server. An administrator manages live telemetry and service changes.',
  );
  await expect(page.locator('.af-v2-welcome-lede .af-v2-welcome-host')).toHaveText('This server');

  const ctxLine = page.locator('.af-v2-ctxline');
  await expect(ctxLine).toContainText('This server');
  await expect(ctxLine).not.toContainText('Changes need your approval');
  await expect(ctxLine.locator('> span')).toHaveCount(1);
});

// B4-2 / B3-3 (r6): Member welcome and conversation use member lede, status line, and disclaimer.
test('member conversation shows member wording, status line without approval item, and member disclaimer', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
      aiModel: 'llama3.2:latest',
      localProvider: 'ollama',
      localModel: 'llama3.2:latest',
      permittedAiProviders: ['ollama'],
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: aiCatalog([{ id: 'ollama', kind: 'local', models: ['llama3.2:latest'] }], 'ollama'),
  }));
  await page.route('**/api/v1/auth/ai/chat', route => route.fulfill({
    json: { reply: 'The evening media queue is idle.' },
  }));

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });
  await expect(page.locator('.af-v2-welcome-lede')).toHaveText(
    'Ask FlowAI questions on This server. An administrator manages live telemetry and service changes.',
  );
  await expect(page.locator('.af-v2-welcome-lede .af-v2-welcome-host')).toHaveText('This server');
  const ctxLine = page.locator('.af-v2-ctxline');
  await expect(ctxLine).toContainText('This server');
  await expect(ctxLine).not.toContainText('Changes need your approval');
  await expect(ctxLine.locator('> span')).toHaveCount(1);

  const composer = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
  await expect(composer).toHaveAttribute('placeholder', 'Ask FlowAI a question…');
  await composer.fill('How busy is the queue?');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByRole('log', { name: 'FlowAI conversation', exact: true })).toContainText(
    'The evening media queue is idle.',
  );
  await expect(page.locator('.af-v2-disclaimer-full')).toHaveText('FlowAI can make mistakes.');
  await expect(page.locator('.af-v2-disclaimer-short')).toHaveText('FlowAI can make mistakes.');
});

// B4-2 / B3-3 (r6): Admin welcome lede, status line, and disclaimer remain unchanged.
test('admin welcome and conversation keep telemetry and approval copy', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.route('**/api/v1/auth/ai/support', route => route.fulfill({
    json: { reply: 'All services are nominal.' },
  }));

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });
  await expect(page.locator('.af-v2-welcome-lede')).toHaveText(
    'Ask about health, capacity or incidents on This server. FlowAI reads live telemetry and proposes changes — you approve them.',
  );
  await expect(page.locator('.af-v2-welcome-lede .af-v2-welcome-host')).toHaveText('This server');

  const ctxLine = page.locator('.af-v2-ctxline');
  await expect(ctxLine).toContainText('This server');
  await expect(ctxLine).toContainText('Changes need your approval');
  await expect(ctxLine.locator('> span')).toHaveCount(2);

  await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Check service health.');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByRole('log', { name: 'FlowAI conversation', exact: true })).toContainText(
    'All services are nominal.',
  );
  await expect(page.locator('.af-v2-disclaimer-full')).toHaveText(
    'FlowAI can make mistakes. Service changes always wait for your approval in Approval Inbox.',
  );
  await expect(page.locator('.af-v2-disclaimer-short')).toHaveText(
    'FlowAI can make mistakes. Changes need your approval.',
  );
});

// B4-2 / B2-1 (r7): a member on a server with no selectable provider has nothing to act on,
// so the header chip is a neutral, disabled "No provider" that opens nothing.
test('member with no provider gets a neutral disabled No provider chip that opens nothing', async ({ page }) => {
  await installAetherFlowMocks(page, { userRole: 'user' });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
      aiModel: '',
      localProvider: '',
      localModel: '',
      permittedAiProviders: [],
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: { defaultProvider: '', defaultModel: '', providers: [] },
  }));

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-member-help')).toBeVisible({ timeout: 15_000 });

  const chip = page.locator('#flowai-model-chip');
  await expect(chip).toHaveText('No provider');
  await expect(chip).toBeDisabled();
  await expect(chip).not.toHaveAttribute('data-tone', 'warn');
  await expect(chip.locator('.af-v2-flowai-chip-caret')).toHaveCount(0);
  await expect(chip).toHaveAccessibleName(/No provider/);

  await chip.click({ force: true });
  await expect(page.locator('#flowai-model-popover')).toBeHidden();
});

// B4-2 / B2-1 (r7): administrators can fix a missing provider, so their chip stays amber.
test('admin with no provider keeps the amber Choose a provider chip', async ({ page }) => {
  await installAetherFlowMocks(page);
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: {
      language: 'en',
      timezone: 'UTC',
      setupCompleted: true,
      aiProvider: '',
      aiModel: '',
      configuredAiProviders: [],
    },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: { defaultProvider: '', defaultModel: '', providers: [] },
  }));

  await page.goto('/?tab=ai');
  await expect(page.locator('.af-v2-setup-card')).toBeVisible({ timeout: 15_000 });

  const chip = page.locator('#flowai-model-chip');
  await expect(chip).toHaveText('Choose a provider');
  await expect(chip).toHaveAttribute('data-tone', 'warn');
  await expect(chip).toBeEnabled();
  await expect(chip.locator('.af-v2-flowai-chip-caret')).toHaveCount(1);
  await chip.click();
  await expect(page.locator('#flowai-model-popover')).toBeVisible();
});

// B4-2 / B2-5 (r7): the model chip says what it controls and that it opens a dialog.
test('model chip is named Provider and model and announces its dialog popup', async ({ page }) => {
  await setupFlowAiMocks(page);
  await page.goto('/?tab=ai');

  const chip = page.locator('#flowai-model-chip');
  const label = chip.locator('.af-v2-flowai-chip-label');
  await expect(label).toHaveText(/^(gemini-4-argon|Gemini 4 Argon)$/i, { timeout: 15_000 });
  await expect(chip).toHaveAccessibleName(/Provider and model.*(gemini-4-argon|Gemini 4 Argon)/i);
  await expect(chip).toHaveAttribute('aria-haspopup', 'dialog');

  await chip.click();
  const popover = page.locator('#flowai-model-popover');
  await expect(popover).toHaveAttribute('role', 'dialog');
  await popover.getByRole('radiogroup', { name: 'Provider', exact: true })
    .locator('button[role="radio"][data-provider="openai"]')
    .click();
  await expect(label).toHaveText(/^(gpt-6\.2-sol|GPT-6\.2 Sol)$/i);
  await expect(chip).toHaveAccessibleName(/Provider and model.*(gpt-6\.2-sol|GPT-6\.2 Sol)/i);
});

async function focusRing(page: Page) {
  return page.evaluate(() => {
    const el = document.activeElement as HTMLElement;
    const style = getComputedStyle(el);
    // CSSOM writes are allowed under `style-src 'self'`; this only resolves the token.
    const probe = document.createElement('span');
    probe.style.color = 'var(--af-v2-accent)';
    (el.closest('[data-ui="v2"]') ?? document.body).appendChild(probe);
    const accent = getComputedStyle(probe).color;
    probe.remove();
    return {
      focusVisible: el.matches(':focus-visible'),
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineOffset: parseFloat(style.outlineOffset),
      outlineColor: style.outlineColor,
      accent,
      height: el.getBoundingClientRect().height,
    };
  });
}

function buildPopulatedAndEmptyThreads() {
  const [populated, other] = buildSeededThreads();
  return [
    populated,
    other,
    {
      id: 'thread-empty-draft',
      title: 'Empty draft thread',
      createdAt: populated.createdAt,
      messages: [],
    },
  ];
}

// B4-2 / B3-5 (r7): opening a populated thread from the keyboard leaves a visible ring on the log.
test('keyboard selection of a populated thread leaves an inset focus ring on the log', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { seedThreads: true });
  await page.goto('/?tab=ai');

  const history = page.getByRole('navigation', { name: 'Conversation history', exact: true });
  const row = history.getByRole('button', { name: /^Investigate ZFS scrub latency/ });
  await row.focus();
  await page.keyboard.press('Enter');

  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
  await expect(log).toContainText('Scrub overlapped with nightly backup sync.');
  await expect(log).toBeFocused();
  const ring = await focusRing(page);
  expect(ring.focusVisible, 'log matches :focus-visible').toBe(true);
  expect(ring.height).toBeGreaterThan(0);
  expect(ring.outlineStyle).toBe('solid');
  expect(ring.outlineWidth).toBe('2px');
  expect(ring.outlineOffset, 'ring is inset so the scroller cannot clip it').toBeLessThan(0);
  expect(ring.outlineColor).toBe(ring.accent);
});

// B4-2 / B3-5 (r7): an empty thread sends keyboard focus to the welcome composer, including
// when that thread is already open, and never to the collapsed log.
test('keyboard selection of an empty thread focuses the welcome composer, never the collapsed log', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { customThreads: buildPopulatedAndEmptyThreads() });
  await page.goto('/?tab=ai');

  const history = page.getByRole('navigation', { name: 'Conversation history', exact: true });
  const row = history.getByRole('button', { name: /^Empty draft thread/ });
  const composer = page.locator('.af-v2-welcome-composer textarea');
  const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });

  for (const attempt of ['switching to the empty thread', 're-selecting the open empty thread']) {
    await row.focus();
    await expect(row, attempt).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.locator('.af-v2-chat'), attempt).toHaveAttribute('data-empty', 'true');
    await expect(composer, attempt).toBeFocused();
    await expect(log, attempt).not.toBeFocused();
    expect((await focusRing(page)).height, `${attempt}: focused element has height`).toBeGreaterThan(0);
  }
});

// B4-2 / B3-5 (r7): with no welcome composer (nothing configured), focus goes to the title.
test('keyboard selection of an empty thread without a composer focuses the welcome title', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setupFlowAiMocks(page, { customThreads: buildPopulatedAndEmptyThreads() });
  await page.route('**/api/v1/auth/settings', route => route.fulfill({
    json: { language: 'en', timezone: 'UTC', setupCompleted: true, aiProvider: '', aiModel: '', configuredAiProviders: [] },
  }));
  await page.route('**/api/v1/auth/ai/catalog', route => route.fulfill({
    json: { defaultProvider: '', defaultModel: '', providers: [] },
  }));
  await page.goto('/?tab=ai');
  await expect(page.locator('#flowai-model-chip')).toHaveAttribute('data-tone', 'warn', { timeout: 15_000 });

  const history = page.getByRole('navigation', { name: 'Conversation history', exact: true });
  await history.getByRole('button', { name: /^Empty draft thread/ }).focus();
  await page.keyboard.press('Enter');

  await expect(page.locator('.af-v2-setup-card')).toBeVisible();
  await expect(page.locator('.af-v2-welcome-composer')).toHaveCount(0);
  const title = page.locator('.af-v2-welcome-title');
  await expect(title).toBeFocused();
  await expect(title).toHaveAttribute('tabindex', '-1');
});

// B4-2 / B5-3 (r7): the failure callout is a titled alert, announced once with its message.
for (const surface of ['populated conversation', 'welcome screen'] as const) {
  test(`failure callout on the ${surface} titles the error inside one alert`, async ({ page }) => {
    await setupFlowAiMocks(page, { seedThreads: surface === 'populated conversation' });
    const message = 'The inference gateway timed out. Retry shortly.';
    await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, route => route.fulfill({
      status: 503,
      json: { code: 'PROVIDER_UNAVAILABLE', message },
    }));
    await page.goto('/?tab=ai');
    if (surface === 'welcome screen') {
      await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });
    } else {
      await waitForMarkdownRendered(page);
    }

    await page.getByRole('textbox', { name: 'Message FlowAI', exact: true }).fill('Check the worker queue.');
    await page.getByRole('button', { name: 'Send', exact: true }).click();

    const failure = page.locator('.af-v2-failure');
    await expect(failure).toHaveCount(1);
    await expect(failure).toContainText(message);
    await expect(failure.getByText("FlowAI couldn't reply", { exact: true })).toBeVisible();
    const alert = page.getByRole('alert');
    await expect(alert).toHaveCount(1);
    await expect(alert).toContainText(/FlowAI couldn't reply\s*The inference gateway timed out\. Retry shortly\./);
  });
}

// #16 / #12: Touch-mode / coarse-pointer keyboard selection of an empty conversation
// focuses .af-v2-welcome-title instead of popping the virtual keyboard via the composer.
test('touch mode keyboard selection of an empty thread focuses welcome title, not textarea', async ({ browser, browserName }) => {
  const contextOptions = browserName === 'chromium'
    ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }
    : { viewport: { width: 390, height: 844 } };
  const context = await browser.newContext(contextOptions);
  const page = await context.newPage();

  try {
    await setupFlowAiMocks(page, { customThreads: buildPopulatedAndEmptyThreads() });
    await page.addInitScript(() => {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    });
    await page.goto('/?tab=ai');

    const toggle = page.getByRole('button', { name: 'Conversations', exact: true });
    const drawer = page.locator('#flowai-conversations-drawer');
    await toggle.click();
    await expect(drawer).toBeVisible();

    const row = drawer.getByRole('button', { name: /^Empty draft thread/ });
    const composer = page.locator('.af-v2-welcome-composer textarea');
    const title = page.locator('.af-v2-welcome-title');

    await row.focus();
    await expect(row).toBeFocused();
    await page.keyboard.press('Enter');

    await expect(drawer).toBeHidden();
    await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true');
    await expect(composer).toBeVisible();
    await expect(composer).not.toBeFocused();
    await expect(title).toBeFocused();
    await expect(title).toHaveAttribute('tabindex', '-1');
  } finally {
    await context.close();
  }
});

// #16 / #2: Tapping a welcome suggestion card in touch/coarse mode sends the prompt
// without focusing the docked textarea (which would raise the virtual keyboard).
test('touch mode suggestion tap sends without focusing the docked composer', async ({ browser, browserName }) => {
  const contextOptions = browserName === 'chromium'
    ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }
    : { viewport: { width: 390, height: 844 } };
  const context = await browser.newContext(contextOptions);
  const page = await context.newPage();

  try {
    await setupFlowAiMocks(page);
    await page.addInitScript(() => {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    });
    await page.route(/\/api\/v1\/auth\/ai\/(chat|support)(?:\?.*)?$/, route => route.fulfill({
      json: { reply: 'Cluster headroom is healthy across all active transcode nodes.' },
    }));
    await page.goto('/?tab=ai');
    await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });

    const cards = page.locator('.af-v2-sugg-card');
    await expect(cards).toHaveCount(4);
    await cards.first().click();

    const log = page.getByRole('log', { name: 'FlowAI conversation', exact: true });
    await expect(log).toContainText('Cluster headroom is healthy across all active transcode nodes.');
    await expect(page.locator('.af-v2-chat')).not.toHaveAttribute('data-empty', 'true');
    const dockedTextbox = page.locator('.af-v2-chat-dock textarea');
    await expect(dockedTextbox).toBeVisible();
    await expect(dockedTextbox).not.toBeFocused();
  } finally {
    await context.close();
  }
});

// #16 / #6, #19, #20, #21, #22, #23: Mobile welcome density, touch drawer padding,
// header title budget, approval callout left alignment, and resting bottom gap.
for (const touchMode of [false, true] as const) {
  test(`mobile 390x844 layout polish holds in ${touchMode ? 'touch' : 'normal'} mode`, async ({ browser, browserName }) => {
    const contextOptions = touchMode && browserName === 'chromium'
      ? { viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true }
      : { viewport: { width: 390, height: 844 } };
    const context = await browser.newContext(contextOptions);
    const page = await context.newPage();

    try {
      await setupFlowAiMocks(page);
      if (touchMode) {
        await page.addInitScript(() => {
          window.localStorage.setItem('aetherflow-touch-mode', 'on');
        });
      }
      await page.goto('/?tab=ai');
      await expect(page.locator('.af-v2-chat')).toHaveAttribute('data-empty', 'true', { timeout: 15_000 });
      await expect(page.locator('.af-v2-sugg-card')).toHaveCount(4, { timeout: 15_000 });

      // Welcome cards render as title-only rows and fit above the mobile bottom nav without clipping.
      const welcomeMetrics = await page.evaluate(() => {
        const welcome = document.querySelector('.af-v2-welcome') as HTMLElement | null;
        const scroller = document.querySelector('.af-v2-chat-scroll') as HTMLElement | null;
        const cards = Array.from(document.querySelectorAll('.af-v2-sugg-card')) as HTMLElement[];
        const descs = Array.from(document.querySelectorAll('.af-v2-sugg-desc')) as HTMLElement[];
        const ctx = document.querySelector('.af-v2-ctxline') as HTMLElement | null;
        if (!welcome || !scroller || cards.length !== 4 || !ctx) return null;
        const sRect = scroller.getBoundingClientRect();
        return {
          paddingTop: parseFloat(getComputedStyle(welcome).paddingTop),
          hiddenDescs: descs.every(el => getComputedStyle(el).display === 'none'),
          lastCardBottom: cards[cards.length - 1].getBoundingClientRect().bottom,
          ctxBottom: ctx.getBoundingClientRect().bottom,
          scrollerBottom: sRect.bottom,
        };
      });
      expect(welcomeMetrics).not.toBeNull();
      expect(welcomeMetrics!.paddingTop, 'mobile welcome top padding >= 24px').toBeGreaterThanOrEqual(24);
      expect(welcomeMetrics!.hiddenDescs, 'suggestion descriptions hidden on mobile').toBe(true);
      expect(welcomeMetrics!.lastCardBottom, 'all 4 cards fit inside visible welcome pane').toBeLessThanOrEqual(welcomeMetrics!.scrollerBottom + 1);
      expect(welcomeMetrics!.ctxBottom, 'ctxline fits above mobile bottom nav').toBeLessThanOrEqual(welcomeMetrics!.scrollerBottom + 1);

      if (touchMode) {
        await page.getByRole('button', { name: 'Conversations', exact: true }).click();
        const drawer = page.locator('#flowai-conversations-drawer');
        await expect(drawer).toBeVisible();
        const drawerPadding = await page.evaluate(() => {
          const dlg = document.getElementById('flowai-conversations-drawer');
          const newBtn = dlg?.querySelector('.af-v2-convos-new');
          const search = dlg?.querySelector('.af-v2-convos-search');
          if (!dlg || !newBtn || !search) return null;
          const dRect = dlg.getBoundingClientRect();
          const bRect = newBtn.getBoundingClientRect();
          const sRect = search.getBoundingClientRect();
          // Compare inside the 1px right border (clientWidth) so inset matches left padding.
          return {
            btnLeft: bRect.left - dRect.left,
            btnRight: dlg.clientWidth - (bRect.right - dRect.left),
            searchLeft: sRect.left - dRect.left,
            searchRight: dlg.clientWidth - (sRect.right - dRect.left),
          };
        });
        expect(drawerPadding).not.toBeNull();
        expect(Math.abs(drawerPadding!.btnLeft - 14)).toBeLessThanOrEqual(1.5);
        expect(Math.abs(drawerPadding!.btnRight - 14)).toBeLessThanOrEqual(1.5);
        expect(Math.abs(drawerPadding!.searchLeft - 14)).toBeLessThanOrEqual(1.5);
        expect(Math.abs(drawerPadding!.searchRight - 14)).toBeLessThanOrEqual(1.5);
        await page.keyboard.press('Escape');
        await expect(drawer).toBeHidden();
      }
    } finally {
      await context.close();
    }

    // Populated conversation checks on 390x844: header title budget, approval left alignment, and resting bottom gap.
    const convContext = await browser.newContext(contextOptions);
    const convPage = await convContext.newPage();
    try {
      await setupFlowAiMocks(convPage, { customThreads: buildLongProposalThreads() });
      if (touchMode) {
        await convPage.addInitScript(() => {
          window.localStorage.setItem('aetherflow-touch-mode', 'on');
        });
      }
      await convPage.goto('/?tab=ai');
      await waitForMarkdownRendered(convPage);

      const convMetrics = await convPage.evaluate(async () => {
        const title = document.querySelector('.af-v2-flowai-title') as HTMLElement | null;
        const chipLabel = document.querySelector('#flowai-model-chip .af-v2-flowai-chip-label') as HTMLElement | null;
        const approvalIco = document.querySelector('.af-v2-approval-ico') as HTMLElement | null;
        const approvalCopyP = document.querySelector('.af-v2-approval-copy p') as HTMLElement | null;
        const facts = document.querySelector('.af-v2-approval .af-v2-callout-facts') as HTMLElement | null;
        const actions = document.querySelector('.af-v2-approval-actions') as HTMLElement | null;
        const scroller = document.querySelector('.af-v2-chat-scroll') as HTMLElement | null;
        const dock = document.querySelector('.af-v2-chat-dock') as HTMLElement | null;
        const msgActions = Array.from(document.querySelectorAll('.af-v2-msg-actions'));
        const lastMsgActions = msgActions[msgActions.length - 1] as HTMLElement | undefined;
        if (!title || !chipLabel || !approvalIco || !approvalCopyP || !facts || !actions || !scroller || !dock || !lastMsgActions) {
          return null;
        }
        scroller.scrollTop = scroller.scrollHeight;
        await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
        return {
          titleWidth: title.getBoundingClientRect().width,
          chipScrollWidth: chipLabel.scrollWidth,
          chipClientWidth: chipLabel.clientWidth,
          icoLeft: approvalIco.getBoundingClientRect().left,
          copyPLeft: approvalCopyP.getBoundingClientRect().left,
          factsLeft: facts.getBoundingClientRect().left,
          actionsLeft: actions.getBoundingClientRect().left,
          bottomGap: dock.getBoundingClientRect().top - lastMsgActions.getBoundingClientRect().bottom,
        };
      });
      expect(convMetrics).not.toBeNull();
      expect(convMetrics!.titleWidth, 'mobile chat header title width >= 140px').toBeGreaterThanOrEqual(140);
      expect(convMetrics!.chipScrollWidth, 'Gemini 4 Carbon chip fits untruncated').toBeLessThanOrEqual(convMetrics!.chipClientWidth);
      expect(Math.abs(convMetrics!.copyPLeft - convMetrics!.icoLeft), 'approval body aligns with icon').toBeLessThanOrEqual(1.5);
      expect(Math.abs(convMetrics!.factsLeft - convMetrics!.icoLeft), 'approval facts align with icon').toBeLessThanOrEqual(1.5);
      expect(Math.abs(convMetrics!.actionsLeft - convMetrics!.icoLeft), 'approval actions align with icon').toBeLessThanOrEqual(1.5);
      expect(convMetrics!.bottomGap, 'real-browser gap above docked composer <= 48px').toBeLessThanOrEqual(48);
    } finally {
      await convContext.close();
    }
  });
}
