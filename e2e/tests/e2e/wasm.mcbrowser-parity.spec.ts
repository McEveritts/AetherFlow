import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';
import { chooseDeviceLanguage } from './support/settings';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(value) });

const TINY_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
);

const FULL_PERMISSIONS = {
  read: true,
  create: true,
  modify: true,
  delete: true,
  download: true,
  share: true,
  archive: true,
  extract: true,
};

async function mountMcBrowserBaseRoutes(page: Page, entries: Array<Record<string, unknown>>) {
  await page.route(/\/api\/v1\/auth\/mcbrowser\/policy(?:\/1)?(?:\?.*)?$/, async (route) => {
    if (route.request().method() !== 'GET') {
      await route.fallback();
      return;
    }
    await json(route, {
      user_id: 1,
      scope: 'private',
      permissions: FULL_PERMISSIONS,
      rules: [],
    });
  });
  await page.route('**/api/v1/auth/mcbrowser/usage', (route) =>
    json(route, { used_bytes: 1024 * 1024, quota_bytes: 10 * 1024 * 1024, status: 'active' }),
  );
  await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
    json(route, { path: '', entries }),
  );
}

test('deep-links Settings to McBrowser policy, renders lazy grid thumbnails, and navigates inert image/EPUB/CSV previews with encoding switch', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

  const prefPuts: Array<Record<string, unknown>> = [];
  let prefs = {
    view: 'list',
    sort: 'name',
    direction: 'asc',
    show_hidden: true,
    single_click: true,
    natural_sort: false,
    redirect_after_copy_move: true,
    date_format: true,
    editor_theme: 'monokai',
    locale: 'de',
  };

  await page.route('**/api/v1/auth/mcbrowser/preferences', async (route) => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      prefPuts.push(body);
      prefs = { ...prefs, ...body };
    }
    await json(route, prefs);
  });

  await mountMcBrowserBaseRoutes(page, [
    { name: 'cover.png', path: 'cover.png', kind: 'file', size: 2048, modified: '2026-11-19T00:00:00Z' },
    { name: 'metrics.csv', path: 'metrics.csv', kind: 'file', size: 256, modified: '2026-11-19T00:00:00Z' },
    { name: 'handbook.epub', path: 'handbook.epub', kind: 'file', size: 4096, modified: '2026-11-19T00:00:00Z' },
  ]);

  await page.route(/\/api\/v1\/auth\/mcbrowser\/preview\/(thumb|big)\?/, (route) =>
    route.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/media-info\?/, (route) =>
    json(route, {
      path: 'cover.png',
      name: 'cover.png',
      kind: 'file',
      content_type: 'image/png',
      size: 2048,
      modified: '2026-11-19T00:00:00Z',
      resolution: { width: 640, height: 480 },
      subtitles: [],
    }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/csv\?/, (route) =>
    route.fulfill({
      status: 200,
      contentType: 'text/csv; charset=utf-8',
      body: Buffer.concat([
        Buffer.from('host,note\n"<img src=x onerror=window.__csvXss=1>","caf', 'ascii'),
        Buffer.from([0xe9]),
        Buffer.from(' 10', 'ascii'),
        Buffer.from([0x80]),
        Buffer.from(', ""ok"""\n', 'ascii'),
      ]),
    }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/epub\?/, (route) =>
    json(route, {
      path: 'handbook.epub',
      title: 'Operator Handbook',
      author: 'AetherFlow Team',
      language: 'en',
      description: 'Safe plain-text EPUB preview.',
      chapters: [
        {
          id: 'c1',
          title: 'Chapter 1',
          href: 'c1.xhtml',
          paragraphs: ['<script>window.__epubXss=1</script> First chapter'],
          text: '<script>window.__epubXss=1</script> First chapter',
        },
        {
          id: 'c2',
          title: 'Chapter 2',
          href: 'c2.xhtml',
          paragraphs: ['Second chapter body'],
          text: 'Second chapter body',
        },
      ],
    }),
  );

  // 1. Settings -> McBrowser policy deep-link opens the Policy admin subtab directly.
  await page.goto('/?tab=settings');
  await page.getByRole('button', { name: 'Open policy', exact: true }).click();
  await expect(page.getByRole('tab', { name: 'Storage policy', exact: true })).toHaveAttribute('aria-selected', 'true');

  // 2. Switch to Workspace, toggle Grid view -> persists preference preserving unrelated fields & renders lazy image thumbnail.
  await page.getByRole('tab', { name: 'Workspace', exact: true }).click();
  await page.getByRole('button', { name: 'Folder tools', exact: true }).click();
  await page.getByRole('button', { name: 'Grid', exact: true }).click();
  await expect.poll(() => prefPuts.length).toBeGreaterThanOrEqual(1);
  expect(prefPuts.at(-1)).toMatchObject({
    view: 'grid',
    show_hidden: true,
    single_click: true,
    natural_sort: false,
    redirect_after_copy_move: true,
    date_format: true,
    editor_theme: 'monokai',
    locale: 'de',
  });
  await expect(page.getByTestId('mcbrowser-grid-thumb')).toHaveAttribute('src', /\/preview\/thumb\?path=cover\.png/);

  // 3. Open image preview -> hover stays opaque -> zoom & metadata + Next -> inert EPUB preview -> Next -> inert CSV preview with encoding switch.
  await page.getByRole('button', { name: /cover\.png/ }).first().click();
  await expect(page.getByTestId('media-preview-metadata')).toContainText('640×480');
  const previewDialog = page.getByRole('dialog', { name: 'Media preview', exact: true });
  const readSurface = (element: Element) => {
    const computed = getComputedStyle(element);
    return {
      backgroundColor: computed.backgroundColor,
      backgroundImage: computed.backgroundImage,
      borderTopColor: computed.borderTopColor,
      boxShadow: computed.boxShadow,
      backdropFilter: computed.backdropFilter || computed.getPropertyValue('-webkit-backdrop-filter') || 'none',
      transform: computed.transform,
      afterContent: getComputedStyle(element, '::after').content,
    };
  };
  await page.mouse.move(0, 0);
  const restSurface = await previewDialog.evaluate(readSurface);
  await previewDialog.locator('img').hover();
  expect(await previewDialog.evaluate(readSurface)).toEqual({
    backgroundColor: 'rgb(12, 16, 24)',
    backgroundImage: 'none',
    borderTopColor: restSurface.borderTopColor,
    boxShadow: restSurface.boxShadow,
    backdropFilter: 'none',
    transform: 'none',
    afterContent: 'none',
  });
  await page.getByTestId('image-zoom-in').click();
  await expect(page.getByText('125%', { exact: true })).toBeVisible();

  await page.getByTestId('media-preview-next').click();
  await expect(page.getByTestId('epub-preview')).toBeVisible();
  await expect(page.getByTestId('epub-preview')).toContainText('<script>window.__epubXss=1</script> First chapter');
  await page.getByTestId('epub-chapter-select').selectOption('1');
  await expect(page.getByTestId('epub-preview')).toContainText('Second chapter body');

  await page.getByTestId('media-preview-next').click();
  await expect(page.getByTestId('csv-preview')).toBeVisible();
  await expect(page.getByTestId('csv-preview')).toContainText('<img src=x onerror=window.__csvXss=1>');
  await page.getByTestId('csv-encoding-select').selectOption('windows-1252');
  await expect(page.getByTestId('csv-preview')).toContainText('café 10€, "ok"');
  expect(
    await page.evaluate(() => {
      const globals = window as unknown as { __csvXss?: number; __epubXss?: number };
      return Boolean(globals.__csvXss || globals.__epubXss);
    }),
  ).toBe(false);
});

function relativeLuminance(color: string): number {
  const match = color.match(/^rgb\((\d+),\s*(\d+),\s*(\d+)\)$/);
  if (!match) {
    throw new Error(`Expected opaque rgb() color, got ${color}`);
  }
  const [r, g, b] = match.slice(1).map((n) => {
    const c = Number(n) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(foreground: string, background: string): number {
  const fg = relativeLuminance(foreground);
  const bg = relativeLuminance(background);
  return (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
}

async function expectEditorSurfaceContrast(
  editorRoot: import('@playwright/test').Locator,
  expectedTone: 'dark' | 'light',
) {
  await expect(editorRoot.locator('.af-token-comment').first()).toBeVisible();
  for (const selector of [
    '.af-editor-gutter',
    '.af-token-comment',
    '> .af-fx-ed-foot',
    '.af-editor-toolbar button.af-btn:not([disabled])',
    '.af-editor-toolbar select.af-input',
  ]) {
    const target = selector.startsWith('>')
      ? editorRoot.locator(`:scope ${selector}`).first()
      : editorRoot.locator(selector).first();
    const colors = await target.evaluate((element, sel) => {
      const activeColorTransitions = (node: Element) =>
        node
          .getAnimations()
          .map((animation) => ('transitionProperty' in animation ? String(animation.transitionProperty) : ''))
          .filter((prop) => prop === 'color' || prop === 'background-color');

      const appTone: 'dark' | 'light' =
        document.documentElement.dataset.theme === 'light' ? 'light' : 'dark';
      let surface: Element | null = element;
      while (surface) {
        const background = getComputedStyle(surface).backgroundColor;
        if (background !== 'rgba(0, 0, 0, 0)' && background !== 'transparent') {
          const colorTransitions = [
            ...activeColorTransitions(element),
            ...(surface === element ? [] : activeColorTransitions(surface)),
          ];
          return {
            foreground: getComputedStyle(element).color,
            background,
            colorTransitions,
            appTone,
          };
        }
        surface = surface.parentElement;
      }
      throw new Error(`Expected an opaque background for ${sel}`);
    }, selector);
    expect(
      colors.colorTransitions,
      `${selector} must switch color/background atomically without mid-transition contrast collapse`,
    ).toEqual([]);
    expect(colors.background, `${selector} background must be opaque`).toMatch(/^rgb\(/);
    const bgLuminance = relativeLuminance(colors.background);
    const followsEditorTheme = selector === '.af-editor-gutter' || selector === '.af-token-comment';
    const expectedSurfaceTone = followsEditorTheme ? expectedTone : colors.appTone;
    if (expectedSurfaceTone === 'light') {
      expect(bgLuminance, `${selector} background must match light ${followsEditorTheme ? 'editor' : 'app'} tone`).toBeGreaterThan(0.5);
    } else {
      expect(bgLuminance, `${selector} background must match dark ${followsEditorTheme ? 'editor' : 'app'} tone`).toBeLessThan(0.2);
    }
    expect(contrastRatio(colors.foreground, colors.background), `${selector} contrast`).toBeGreaterThanOrEqual(4.5);
  }
}

test('honors persisted non-dropdown 109.1 editor themes and auto-detects filename syntax modes', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });

  const prefPuts: Array<Record<string, unknown>> = [];
  let prefs = {
    view: 'list',
    sort: 'name',
    direction: 'asc',
    show_hidden: true,
    single_click: false,
    natural_sort: true,
    redirect_after_copy_move: false,
    date_format: false,
    editor_theme: 'nord_dark',
    locale: 'de',
  };

  await page.route('**/api/v1/auth/mcbrowser/preferences', async (route) => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON() as Record<string, unknown>;
      prefPuts.push(body);
      prefs = { ...prefs, ...body };
    }
    await json(route, prefs);
  });

  await mountMcBrowserBaseRoutes(page, [
    { name: 'Dockerfile', path: 'Dockerfile', kind: 'file', size: 64, modified: '2026-11-19T00:00:00Z' },
  ]);

  await page.route(/\/api\/v1\/auth\/mcbrowser\/content\?/, async (route) => {
    await route.fulfill({
      status: 200,
      headers: { 'content-type': 'application/json', etag: 'docker-etag-1' },
      body: JSON.stringify({ path: 'Dockerfile', content: 'FROM alpine:3.20\n# build\nRUN echo ok\n', etag: 'docker-etag-1' }),
    });
  });

  await page.goto('/?tab=mcbrowser');

  // Open Dockerfile -> preserves persisted non-dropdown 109.1 theme 'nord_dark' and auto-detects 'dockerfile' mode.
  await page.getByRole('button', { name: /Dockerfile/ }).click();
  const editorDialog = page.getByRole('dialog', { name: 'Code editor' });
  const editorRoot = editorDialog.locator('.af-editor');
  await expect(editorRoot).toHaveAttribute('data-editor-theme', 'nord_dark');
  await expect(editorRoot).toHaveAttribute('data-editor-tone', 'dark');
  await expect(editorRoot).toHaveClass(/af-editor-theme-nord-dark/);
  await expect(editorRoot).toHaveAttribute('data-editor-language', 'dockerfile');
  await expect(editorDialog.getByTestId('editor-theme-select')).toBeHidden();
  await editorDialog.getByRole('button', { name: 'Editor tools', exact: true }).click();
  await expect(editorDialog.getByTestId('editor-theme-select')).toHaveValue('nord_dark');

  // Verify dark editor remains WCAG AA readable inside a light outer dashboard.
  await page.evaluate(() => {
    document.documentElement.dataset.theme = 'light';
    document.documentElement.classList.remove('dark');
    document.documentElement.classList.add('light');
  });
  await expectEditorSurfaceContrast(editorRoot, 'dark');

  // Switch to light 'chrome' editor inside a dark outer dashboard and verify WCAG AA contrast.
  await page.evaluate(() => {
    document.documentElement.dataset.theme = 'dark';
    document.documentElement.classList.remove('light');
    document.documentElement.classList.add('dark');
  });
  await editorDialog.getByTestId('editor-theme-select').selectOption('chrome');
  await expect(editorRoot).toHaveAttribute('data-editor-theme', 'chrome');
  await expect(editorRoot).toHaveAttribute('data-editor-tone', 'light');
  await expect(editorRoot).toHaveClass(/af-editor-theme-chrome/);
  await expectEditorSurfaceContrast(editorRoot, 'light');

  // Switch theme to 'dracula' -> updates class & persists via PUT /preferences preserving unrelated fields.
  await editorDialog.getByTestId('editor-theme-select').selectOption('dracula');
  await expect(editorRoot).toHaveAttribute('data-editor-theme', 'dracula');
  await expect(editorRoot).toHaveAttribute('data-editor-tone', 'dark');
  await expect(editorRoot).toHaveClass(/af-editor-theme-dracula/);
  await expectEditorSurfaceContrast(editorRoot, 'dark');
  await expect.poll(() => prefPuts.at(-1)?.editor_theme).toBe('dracula');
  expect(prefPuts.at(-1)).toMatchObject({ editor_theme: 'dracula', show_hidden: true, locale: 'de' });
  await editorDialog.getByRole('button', { name: 'Close dialog' }).click();
});

test('supports >256 KiB plain-text Find/Replace with word wrap and ETag CAS conflict recovery', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });

  await page.route('**/api/v1/auth/mcbrowser/preferences', async (route) => {
    await json(route, {
      view: 'list',
      sort: 'name',
      direction: 'asc',
      show_hidden: true,
      single_click: false,
      natural_sort: true,
      redirect_after_copy_move: false,
      date_format: false,
      editor_theme: 'dracula',
      locale: 'de',
    });
  });

  await mountMcBrowserBaseRoutes(page, [
    { name: 'large.log', path: 'large.log', kind: 'file', size: 300 * 1024, modified: '2026-11-19T00:00:00Z' },
  ]);

  const largePayload = `${'A'.repeat(270 * 1024)}\nFINDME one\nFINDME two\n`;
  const putHeaders: Array<string | undefined> = [];
  let currentEtag = 'etag-1';
  let forceConflictOnce = true;
  let savedLargeContent = '';

  await page.route(/\/api\/v1\/auth\/mcbrowser\/content\?/, async (route) => {
    if (route.request().method() === 'PUT') {
      const ifMatch = route.request().headers()['if-match'];
      putHeaders.push(ifMatch);
      if (forceConflictOnce) {
        forceConflictOnce = false;
        currentEtag = 'etag-2';
        await json(route, { error: 'ETag mismatch' }, 412);
        return;
      }
      const body = route.request().postDataJSON() as { content: string };
      savedLargeContent = body.content;
      currentEtag = 'etag-3';
      await route.fulfill({
        status: 200,
        headers: { 'content-type': 'application/json', etag: currentEtag },
        body: JSON.stringify({ success: true, etag: currentEtag, accounting_pending: false }),
      });
      return;
    }
    await route.fulfill({
      status: 200,
      headers: { 'content-type': 'application/json', etag: currentEtag },
      body: JSON.stringify({ path: 'large.log', content: largePayload, etag: currentEtag }),
    });
  });

  await page.goto('/?tab=mcbrowser');

  // Open >256 KiB large.log -> plain-text mode, word wrap, Find Next + Replace All, ETag 412 conflict & CAS overwrite.
  await page.getByRole('button', { name: /large\.log/ }).click();
  const editorDialog = page.getByRole('dialog', { name: 'Code editor' });
  await editorDialog.getByRole('button', { name: 'Editor tools', exact: true }).click();
  await expect(editorDialog.getByText('Plain text · >256 KiB')).toBeVisible();
  const wrapToggle = editorDialog.getByTestId('editor-word-wrap');
  await wrapToggle.click();
  await expect(wrapToggle).toHaveAttribute('aria-pressed', 'true');

  await editorDialog.getByRole('button', { name: 'Find / replace', exact: true }).click();
  await editorDialog.getByLabel('Find', { exact: true }).fill('FINDME');
  await editorDialog.getByRole('button', { name: 'Find next', exact: true }).click();
  const firstSel = await editorDialog.getByLabel('Editor text').evaluate((el: HTMLTextAreaElement) => el.selectionStart);
  await editorDialog.getByRole('button', { name: 'Find next', exact: true }).click();
  const secondSel = await editorDialog.getByLabel('Editor text').evaluate((el: HTMLTextAreaElement) => el.selectionStart);
  expect(secondSel).toBeGreaterThan(firstSel);

  await editorDialog.getByLabel('Replace', { exact: true }).fill('REPLACED');
  await editorDialog.getByRole('button', { name: 'Replace all', exact: true }).click();

  // First save hits 412 with If-Match: etag-1; draft stays intact; Overwrite re-fetches etag-2 and succeeds.
  await editorDialog.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(editorDialog.getByRole('alert')).toContainText('Your draft is intact');
  await expect(editorDialog.getByLabel('Editor text')).toHaveValue(/REPLACED two/);
  await expect(editorDialog.getByRole('button', { name: 'Reload file', exact: true })).toBeEnabled();
  await expect(editorDialog.getByRole('button', { name: 'Overwrite with my draft…', exact: true })).toBeVisible();
  await editorDialog.getByRole('button', { name: 'Overwrite with my draft…', exact: true }).click();
  await page.getByRole('dialog', { name: 'Replace server content?' }).getByRole('button', { name: 'Confirm', exact: true }).click();
  await expect.poll(() => savedLargeContent.includes('REPLACED two')).toBe(true);
  expect(putHeaders).toEqual(['etag-1', 'etag-2']);
});

test('serializes and coalesces McBrowser preference PUTs and retries failed saves without marking them persisted', async ({ page }) => {
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false });

  let prefs = {
    view: 'list',
    sort: 'name',
    direction: 'asc',
    show_hidden: true,
    single_click: false,
    natural_sort: true,
    redirect_after_copy_move: false,
    date_format: true,
    editor_theme: 'monokai',
    locale: 'fr',
  };
  const receivedPuts: Array<Record<string, unknown>> = [];
  let inFlight = 0;
  let maxInFlight = 0;
  let releaseFirstPut: () => void = () => {};
  let failSecondPutOnce = true;

  await page.route('**/api/v1/auth/mcbrowser/preferences', async (route) => {
    if (route.request().method() === 'GET') {
      await json(route, prefs);
      return;
    }
    inFlight += 1;
    maxInFlight = Math.max(maxInFlight, inFlight);
    const body = route.request().postDataJSON() as Record<string, unknown>;
    receivedPuts.push(body);
    if (receivedPuts.length === 1) {
      await new Promise<void>((resolve) => {
        releaseFirstPut = resolve;
      });
    }
    inFlight -= 1;
    if (receivedPuts.length === 2 && failSecondPutOnce) {
      failSecondPutOnce = false;
      await json(route, { error: 'Temporary preference write failure' }, 503);
      return;
    }
    prefs = { ...prefs, ...body };
    await json(route, prefs);
  });

  await mountMcBrowserBaseRoutes(page, []);

  await page.goto('/?tab=mcbrowser');
  await page.getByRole('button', { name: 'Folder tools', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Grid', exact: true })).toBeVisible();

  // Trigger PUT #1 (held open) then rapidly change sort and direction while PUT #1 is in flight.
  await page.getByRole('button', { name: 'Grid', exact: true }).click();
  await expect.poll(() => receivedPuts.length).toBe(1);
  await page.getByLabel('Sort').selectOption('size');
  await page.getByLabel('Sort').selectOption('modified');
  await page.getByRole('button', { name: 'Ascending', exact: true }).click();
  expect(receivedPuts).toHaveLength(1);

  // Release PUT #1 -> coalesced PUT #2 fires and fails -> Retry banner appears and succeeds on retry.
  releaseFirstPut();
  await expect(page.getByTestId('mcbrowser-prefs-error')).toBeVisible();
  expect(maxInFlight).toBe(1);
  expect(receivedPuts).toHaveLength(2);
  expect(receivedPuts[1]).toMatchObject({
    view: 'grid',
    sort: 'modified',
    direction: 'desc',
    show_hidden: true,
    date_format: true,
    editor_theme: 'monokai',
    locale: 'fr',
  });

  await page.getByTestId('mcbrowser-prefs-retry').click();
  await expect(page.getByTestId('mcbrowser-prefs-error')).toHaveCount(0);
  await expect.poll(() => receivedPuts.length).toBe(3);
  expect(maxInFlight).toBe(1);
  expect(prefs).toMatchObject({
    view: 'grid',
    sort: 'modified',
    direction: 'desc',
    editor_theme: 'monokai',
    locale: 'fr',
  });
});

test('phone workspace shows a real file above the dock and keeps selection separate from opening it', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  await mountMcBrowserBaseRoutes(page, [
    { name: 'Applications', path: 'Applications', kind: 'directory' },
    { name: 'Photos', path: 'Photos', kind: 'directory' },
    { name: 'report.txt', path: 'report.txt', kind: 'file', size: 24 },
  ]);
  await page.route(/\/api\/v1\/auth\/mcbrowser\/search\?/, route => json(route, {
    entries: [{ name: 'nested.txt', path: 'Photos/nested.txt', kind: 'file', size: 10 }],
  }));
  await page.goto('/?tab=mcbrowser');
  const panel = page.getByRole('tabpanel', { name: 'Workspace' });
  const entry = panel.getByRole('button', { name: 'File report.txt', exact: true });
  await expect(page.locator('html')).toHaveAttribute('data-touch-mode', 'true');
  await expect(entry).toBeVisible();
  await expect(panel.getByRole('searchbox')).toHaveCount(1);
  await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
  await expect(panel.getByLabel('Large upload conflicts')).toBeHidden();
  const rowRect = await entry.boundingBox();
  const dockRect = await page.locator('.af-mobile-dock').boundingBox();
  expect(rowRect!.y + rowRect!.height).toBeLessThanOrEqual(dockRect!.y);
  const select = panel.getByRole('checkbox', { name: 'Select report.txt', exact: true });
  const label = select.locator('..');
  const hit = await label.boundingBox();
  expect(hit!.width).toBeGreaterThanOrEqual(44);
  expect(hit!.height).toBeGreaterThanOrEqual(44);
  expect(hit!.x + hit!.width).toBeLessThanOrEqual(rowRect!.x);
  await label.click({ position: { x: 2, y: 2 } });
  await expect(select).toBeChecked();
  await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toBeEnabled();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await select.press('Space');
  await expect(select).not.toBeChecked();
  await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);

  const tools = panel.getByRole('button', { name: 'Folder tools', exact: true });
  await tools.press('Enter');
  await expect(panel.getByRole('button', { name: 'New empty file' })).toBeEnabled();
  await expect(panel.getByRole('button', { name: 'New folder' })).toBeEnabled();
  await panel.getByLabel('Large upload conflicts').selectOption('skip');
  await tools.press('Enter');
  const recursive = panel.getByRole('button', { name: 'Recursive search', exact: true });
  await recursive.press('Enter');
  await panel.getByPlaceholder('FlowAI: find PDFs modified this week…').fill('nested');
  await panel.getByRole('button', { name: 'Search recursively', exact: true }).click();
  await expect(panel.getByRole('button', { name: 'File nested.txt', exact: true })).toBeVisible();
  await recursive.press('Enter');
  await expect(entry).toBeVisible();
  await expect(panel.getByRole('searchbox', { name: 'Search this folder' })).toBeVisible();

  await chooseDeviceLanguage(page, 'de');
  const german = page.getByRole('button', { name: 'Datei report.txt', exact: true });
  await expect(german).toBeVisible();
  const main = page.locator('#main-content');
  await expect.poll(() => main.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
  const germanCheck = page.locator('.af-fx-hit').filter({ has: page.locator('input[aria-label*="report.txt"]') });
  const translatedTarget = await germanCheck.boundingBox();
  expect(translatedTarget!.width).toBeGreaterThanOrEqual(44);
  expect(translatedTarget!.height).toBeGreaterThanOrEqual(44);
});

test('editor fits the visible keyboard area and preserves the draft through landscape and Find', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installAetherFlowMocks(page, { authenticated: true, setupRequired: false, preserveStorage: true });
  await page.addInitScript(() => localStorage.setItem('aetherflow-touch-mode', 'on'));
  await mountMcBrowserBaseRoutes(page, [{ name: 'draft.txt', path: 'draft.txt', kind: 'file', size: 9 }]);
  await page.route(/\/api\/v1\/auth\/mcbrowser\/content\?/, route => json(route, {
    path: 'draft.txt', content: 'some text', etag: '"first"',
  }));
  await page.goto('/?tab=mcbrowser');
  await page.getByRole('button', { name: 'File draft.txt', exact: true }).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Code editor', exact: true });
  const editor = dialog.getByLabel('Editor text');
  const save = dialog.getByRole('button', { name: 'Save', exact: true });
  const find = dialog.getByRole('button', { name: 'Find / replace', exact: true });
  await expect(editor).toHaveValue('some text');
  await expect(dialog.getByText('draft.txt', { exact: true }).first()).toBeVisible();
  await expect(dialog.getByTestId('editor-theme-select')).toBeHidden();
  await expect(save).toBeDisabled();
  await editor.fill('unsaved text');
  await expect(dialog.getByText('Unsaved changes', { exact: true })).toBeVisible();
  const highlightSize = await dialog.locator('.af-editor-highlight').evaluate(el => getComputedStyle(el).fontSize);
  await expect(editor).toHaveCSS('font-size', highlightSize);

  // Model keyboard resize and pan separately from a layout viewport resize.
  await page.evaluate(() => {
    const viewport = window.visualViewport!;
    Object.defineProperties(viewport, {
      height: { configurable: true, value: 400 },
      width: { configurable: true, value: 350 },
      offsetTop: { configurable: true, value: 50 },
      offsetLeft: { configurable: true, value: 5 },
    });
    viewport.dispatchEvent(new Event('resize'));
  });
  await expect.poll(() => dialog.evaluate(el => el.getBoundingClientRect().bottom)).toBeLessThanOrEqual(450);
  expect((await dialog.boundingBox())!.y).toBeGreaterThanOrEqual(50);
  for (const control of [save, find, editor]) {
    const bounds = await control.boundingBox();
    expect(bounds!.y).toBeGreaterThanOrEqual(50);
    expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(450);
    expect(bounds!.x).toBeGreaterThanOrEqual(5);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(355);
  }
  await expect(save).toBeEnabled();
  await editor.press('Control+f');
  await expect(dialog.getByLabel('Find', { exact: true })).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(find).toBeFocused();
  await expect(editor).toHaveValue('unsaved text');

  await page.evaluate(() => {
    for (const property of ['height', 'width', 'offsetTop', 'offsetLeft']) {
      Reflect.deleteProperty(window.visualViewport!, property);
    }
    window.visualViewport!.dispatchEvent(new Event('resize'));
  });
  await page.setViewportSize({ width: 700, height: 320 });
  await expect.poll(() => dialog.evaluate(el => el.getBoundingClientRect().bottom)).toBeLessThanOrEqual(320);
  const landscape = await editor.boundingBox();
  expect(landscape!.height).toBeGreaterThanOrEqual(44);
  expect(landscape!.y + landscape!.height).toBeLessThanOrEqual(320);
  await expect(editor).toHaveValue('unsaved text');
});
