import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { expect, test as base, type BrowserContext, type Page } from '@playwright/test';
import { trackPageHealth } from './support/mockAetherFlow';

const ADMIN_USER = process.env.E2E_ADMIN_USER || 'admin';
const ADMIN_PASS = process.env.E2E_ADMIN_PASS || 'AetherFlowE2E!2026';
const PACKAGE_COUNT = 123;
const CATALOG_PATH = '/api/v1/public/marketplace';
const LOGIN_PATH = '/api/v1/public/auth/login';
const TRAFFIC_PATH = '/api/v1/auth/system/network/apps';
const TRAFFIC_STATES = ['active', 'starting', 'disabled', 'unsupported', 'unavailable'];

interface CatalogPackage {
  id: string;
  name: string;
  desc: string;
  category: string;
  status: string;
  default_port: number;
  web_path: string;
  bind_scope: string;
  selected_channel: string;
  installed_channel?: string;
  update_channels?: Array<{ id: string; label: string }>;
  update_available: boolean;
  update_error?: string;
  inventory_mode: string;
}

interface TrafficReport {
  days: number;
  status: string;
  measured_since: string | null;
  apps: Array<{ id: string; name: string; rx_bytes: number; tx_bytes: number }>;
}

/**
 * Every test talks to the real API and WASM bundle and fails on any console error,
 * page error, CSP violation or HTTP error. Package writes take host-wide locks and
 * change the machine, so this suite must never send one; the contract suite covers them.
 */
const test = base.extend<{ health: void }>({
  health: [async ({ context, page }, use) => {
    const packageWrites: string[] = [];
    context.on('request', (request) => {
      const { pathname } = new URL(request.url());
      if (request.method() !== 'GET' && pathname.startsWith('/api/v1/admin/packages/')) {
        packageWrites.push(`${request.method()} ${pathname}`);
      }
    });
    const health = await trackPageHealth(page);
    await use();
    await health.assertClean();
    expect(packageWrites, 'package writes sent to the live API').toEqual([]);
  }, { auto: true }],
});

// The live suites share one login budget (10 per minute), so each worker signs in once.
let session: Awaited<ReturnType<BrowserContext['cookies']>> | undefined;

/**
 * Signs in on a page of its own. Leaving a dashboard that is still loading makes it start its
 * next request too late, and WebKit reports that as a page error. The checked page must
 * therefore never navigate away from a dashboard.
 */
async function signIn(context: BrowserContext): Promise<void> {
  if (session) {
    await context.addCookies(session);
    return;
  }
  const page = await context.newPage();
  const health = await trackPageHealth(page);
  await page.goto('/login');
  await page.locator('#username').fill(ADMIN_USER);
  await page.locator('#password').fill(ADMIN_PASS);
  let status = 0;
  await expect.poll(async () => {
    const response = page.waitForResponse((candidate) => new URL(candidate.url()).pathname === LOGIN_PATH);
    await page.locator('button[type="submit"]').first().click();
    status = (await response).status();
    if (status === 429) health.expectHttpError('POST', LOGIN_PATH, 429);
    return status;
  }, { message: 'the shared login budget to free up', intervals: [10_000], timeout: 75_000 }).not.toBe(429);
  expect(status, 'administrator login').toBe(200);
  await expect(page.getByRole('heading', { name: 'Overview', exact: true })).toBeVisible();

  const settings = await page.request.get('/api/v1/auth/settings');
  expect(settings.status()).toBe(200);
  if (!(await settings.json()).setupCompleted) {
    const onboarding = page.getByRole('heading', { name: 'Welcome to AetherFlow' });
    await expect(onboarding).toBeVisible();
    await page.getByRole('button', { name: /Enter dashboard/i }).click();
    await expect(onboarding).toHaveCount(0);
  }
  session = await context.cookies();
  await health.assertClean();
  await page.close();
}

/** Opens the Marketplace and returns the catalog that the page itself received. */
async function openMarketplace(page: Page): Promise<CatalogPackage[]> {
  const catalog = page.waitForResponse((response) => new URL(response.url()).pathname === CATALOG_PATH);
  await page.goto('/?tab=marketplace');
  const response = await catalog;
  expect(response.status()).toBe(200);
  const packages = await response.json() as CatalogPackage[];
  await expect(page.getByRole('heading', { name: 'AetherMarketplace', exact: true })).toBeVisible();
  await expectCards(page, packages.length);
  return packages;
}

async function expectCards(page: Page, matching: number): Promise<void> {
  await expect(page.locator('.af-mkt-summary'))
    .toHaveText(`${matching} matching · ${PACKAGE_COUNT} applications in your catalog`);
  await expect(page.getByRole('article')).toHaveCount(matching);
}

function card(page: Page, name: string) {
  return page.getByRole('article', { name: `${name} application`, exact: true });
}

function packageById(packages: CatalogPackage[], id: string): CatalogPackage {
  const found = packages.find((candidate) => candidate.id === id);
  expect(found, `${id} is in the live catalog`).toBeDefined();
  return found!;
}

const offersNightly = ({ update_channels: channels }: CatalogPackage) => Boolean(channels?.some(({ id }) => id === 'nightly'));

test.describe('Marketplace on the real API and WASM bundle', () => {
  test.beforeEach(() => {
    test.setTimeout(180_000); // Room for one exhausted login budget.
  });

  test('lists every catalog package', async ({ context, page, request }) => {
    await signIn(context);
    const source = JSON.parse(readFileSync(
      join(dirname(test.info().file), '../../../config/packages.json'), 'utf8',
    )) as Array<{ name: string }>;
    const expectedIds = source.map(({ name }) => name).sort();
    expect(expectedIds).toHaveLength(PACKAGE_COUNT);

    const packages = await openMarketplace(page);
    expect(packages.map(({ id }) => id).sort()).toEqual(expectedIds);
    expect(new Set(packages.map((app) => app.inventory_mode))).toEqual(new Set(['authenticated']));

    const cards = await page.getByRole('article').evaluateAll((articles) => articles.map((article) => ({
      label: article.getAttribute('aria-label'),
      desc: article.querySelector('.af-mkt-desc')?.textContent,
    })));
    const byLabel = (a: { label: string | null }, b: { label: string | null }) => a.label! < b.label! ? -1 : 1;
    expect(cards.sort(byLabel)).toEqual(
      packages.map(({ name, desc }) => ({ label: `${name} application`, desc })).sort(byLabel),
    );

    await test.step('a visitor gets the same packages without the inventory', async () => {
      const response = await request.get(CATALOG_PATH);
      expect(response.status()).toBe(200);
      expect(response.headers()['x-aetherflow-inventory-mode']).toBe('public_redacted');
      const visible = await response.json() as CatalogPackage[];
      expect(visible.map(({ id }) => id).sort()).toEqual(expectedIds);
      expect(new Set(visible.map(({ status }) => status))).toEqual(new Set(['not_installed']));
    });
  });

  test('searches and filters the real catalog', async ({ context, page }) => {
    await signIn(context);
    const packages = await openMarketplace(page);

    await test.step('search ranks the named application first', async () => {
      const search = page.getByRole('searchbox', { name: 'Search applications' });
      for (const id of ['gitlab', 'dispatcharr', 'jellyfin', 'silo']) {
        await search.fill(id);
        await expect(page.getByRole('article').first())
          .toHaveAccessibleName(`${packageById(packages, id).name} application`);
        await expect(page.getByRole('article')).not.toHaveCount(PACKAGE_COUNT);
      }
      await page.getByRole('button', { name: 'Clear filters', exact: true }).click();
      await expect(search).toHaveValue('');
      await expectCards(page, PACKAGE_COUNT);
    });

    await test.step('the seven categories split the catalog completely', async () => {
      const groups = new Map<string, string[]>();
      for (const { category, name } of await page.getByRole('article').evaluateAll((articles) => articles.map((article) => ({
        category: article.querySelector('.af-mkt-card-cat')!.textContent!,
        name: article.querySelector('h3')!.textContent!,
      })))) groups.set(category, [...groups.get(category) ?? [], name]);

      const select = page.getByRole('combobox', { name: 'Category', exact: true });
      const options = (await select.locator('option').allTextContents()).filter((label) => label !== 'All categories');
      expect([...groups.keys()].sort()).toEqual([...options].sort());
      expect(options).toHaveLength(7);
      for (const label of options) {
        await select.selectOption({ label });
        await expect(page.getByRole('article').getByRole('heading', { level: 3 })).toHaveText(groups.get(label)!);
        await expectCards(page, groups.get(label)!.length);
      }
      expect(groups.get('Productivity & desktop')).toContain('GitLab');
      await select.selectOption({ label: 'All categories' });
      await expectCards(page, PACKAGE_COUNT);
    });

    await test.step('installation state follows the inventory', async () => {
      const installed = packages.filter(({ status }) => !['uninstalled', 'not_installed', 'retired'].includes(status));
      const updates = installed.filter((app) => app.update_available && !app.update_error);
      for (const [tab, expected] of [['Installed', installed], ['Updates available', updates]] as const) {
        await page.getByRole('tab', { name: tab, exact: true }).click();
        await expectCards(page, expected.length);
        await expect(page.getByRole('heading', { name: 'No matching applications', exact: true }))
          .toHaveCount(expected.length === 0 ? 1 : 0);
      }
      await page.getByRole('tab', { name: 'Application catalog', exact: true }).click();
      await expectCards(page, PACKAGE_COUNT);
    });
  });

  test('offers Nightly exactly where the catalog declares it', async ({ context, page }) => {
    await signIn(context);
    const packages = await openMarketplace(page);
    const nightly = packages.filter(offersNightly);
    expect(nightly.map(({ id }) => id)).toEqual(expect.arrayContaining(['homebox', 'jellyfin', 'sonarr']));

    const selectors = page.getByTestId(/^channel-select-/);
    await expect(selectors).toHaveCount(nightly.length);
    const shown = await selectors.evaluateAll((selects) => (selects as HTMLSelectElement[]).map((select) => ({
      id: select.dataset.testid!.replace('channel-select-', ''),
      value: select.value,
      labels: Array.from(select.options, ({ label }) => label),
    })));
    const byId = (a: { id: string }, b: { id: string }) => a.id < b.id ? -1 : 1;
    expect(shown.sort(byId)).toEqual(nightly.map((app) => ({
      id: app.id, value: app.selected_channel, labels: app.update_channels!.map(({ label }) => label),
    })).sort(byId));
    await expect(page.getByTestId('channel-nightly-badge')).toHaveCount(
      nightly.filter((app) => app.installed_channel === 'nightly' && !['uninstalled', 'retired'].includes(app.status)).length,
    );

    await test.step('a switch explains itself and can be cancelled without a request', async () => {
      const jellyfin = packageById(packages, 'jellyfin');
      const target = jellyfin.selected_channel === 'nightly' ? 'stable' : 'nightly';
      const select = page.getByTestId('channel-select-jellyfin');
      await select.selectOption(target);
      const dialog = page.getByRole('dialog', { name: /^Switch Jellyfin to / });
      await expect(dialog.getByTestId('channel-switch-message')).toContainText('Jellyfin');
      await expect(dialog.getByTestId('channel-switch-confirm')).toBeEnabled();
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await expect(dialog).toHaveCount(0);
      await expect(select).toHaveValue(jellyfin.selected_channel);
    });
  });

  test('describes GitLab and serves every application icon', async ({ context, page }) => {
    await signIn(context);
    const packages = await openMarketplace(page);
    const gitlab = packageById(packages, 'gitlab');
    expect(gitlab).toMatchObject({
      name: 'GitLab', category: 'DevOps', default_port: 8470, web_path: '/', bind_scope: 'loopback', selected_channel: 'stable',
    });
    expect(offersNightly(gitlab), 'GitLab has no Nightly track').toBe(false);

    const gitlabCard = card(page, 'GitLab');
    await expect(gitlabCard.locator('.af-mkt-desc')).toContainText('Needs at least 4 GB of memory.');
    await expect(gitlabCard.locator('.af-mkt-card-cat')).toHaveText('Productivity & desktop');
    await expect(page.getByTestId('channel-control-gitlab')).toHaveCount(0);

    await test.step('icons render in the cards', async () => {
      for (const id of ['gitlab', 'dispatcharr', 'jellyfin', 'silo', 'sonarr']) {
        const { name } = packageById(packages, id);
        const icon = card(page, name).getByRole('img', { name: `${name} icon` }).locator('img');
        await icon.scrollIntoViewIfNeeded();
        await expect(icon).toHaveAttribute('src', `/img/${id}.png`);
        await expect.poll(() => icon.evaluate((image: HTMLImageElement) => image.naturalWidth), `${id} icon width`)
          .toBeGreaterThan(0);
      }
    });

    await test.step('every icon file is served', async () => {
      const broken: string[] = [];
      for (const { id } of packages) {
        const response = await page.request.get(`/img/${id}.png`);
        if (response.status() !== 200 || response.headers()['content-type'] !== 'image/png') {
          broken.push(`${id}: ${response.status()} ${response.headers()['content-type']}`);
        }
      }
      expect(broken).toEqual([]);
    });

    await test.step('job status keeps the contract that the UI polls', async () => {
      const progress = '/api/v1/auth/packages/gitlab/progress';
      const unknown = await page.request.get(`${progress}?job_id=e2e-unknown-job`);
      expect(unknown.status()).toBe(404);
      expect(await unknown.json()).toMatchObject({ code: 'PACKAGE_JOB_NOT_FOUND', message: expect.any(String) });
    });
  });

  test('reports per-app traffic on Overview', async ({ context, page, request }) => {
    await signIn(context);
    const trafficResponse = (days: number) => page.waitForResponse((response) => {
      const url = new URL(response.url());
      return url.pathname === TRAFFIC_PATH && url.searchParams.get('days') === String(days);
    });
    const widget = page.getByTestId('app-network-usage');
    const expectReport = async (days: number, open: () => Promise<unknown>) => {
      const pending = trafficResponse(days);
      await open();
      const response = await pending;
      expect(response.status()).toBe(200);
      const report = await response.json() as TrafficReport;
      expect(report.days).toBe(days);
      expect(TRAFFIC_STATES).toContain(report.status);
      // A disposable host has usually measured nothing; the widget must then say why.
      const listed = report.apps.filter((app) => app.rx_bytes + app.tx_bytes > 0);
      await expect(widget.getByRole('listitem')).toHaveCount(Math.min(listed.length, 5));
      await expect(widget.getByRole('note')).toHaveText(listed.length > 0
        ? /Includes traffic between apps on this server/
        : /No app traffic measured yet|not support per-app|turned off|unavailable right now/);
    };

    await expectReport(30, () => page.goto('/?tab=overview'));
    await expect(widget.getByRole('heading', { name: 'Top apps by traffic', exact: true })).toBeVisible();
    await expectReport(7, () => page.getByTestId('data-usage-window-7d').click());
    await expectReport(90, () => page.getByTestId('data-usage-window-90d').click());

    await test.step('the API limits the window and requires a session', async () => {
      for (const [query, days] of [['', 30], ['?days=0', 1], ['?days=500', 90]] as const) {
        const response = await page.request.get(`${TRAFFIC_PATH}${query}`);
        expect(response.status()).toBe(200);
        expect((await response.json() as TrafficReport).days).toBe(days);
      }
      expect((await request.get(TRAFFIC_PATH)).status()).toBe(401);
    });
  });
});
