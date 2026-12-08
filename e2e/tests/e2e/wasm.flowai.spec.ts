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

