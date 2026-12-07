import { expect, test, type Page, type Route } from '@playwright/test';
import { installAetherFlowMocks } from './support/mockAetherFlow';

const json = (route: Route, value: unknown, status = 200) =>
  route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(value) });

const SHARE_UUID = '3f6c2a9e-8b1d-4e7a-9c25-71d0e4b8a6f3';

const FULL_PERMISSIONS = {
  read: true,
  create: true,
  rename: true,
  modify: true,
  delete: true,
  share: true,
  download: true,
  execute: true,
};

async function mountFilesV2Mocks(
  page: Page,
  options: { theme: 'dark' | 'light'; touchMode?: boolean },
) {
  await installAetherFlowMocks(page, {
    authenticated: true,
    setupRequired: false,
    preserveStorage: true,
  });

  await page.addInitScript(({ theme, touchMode }) => {
    window.localStorage.setItem('aetherflow-theme', theme);
    if (touchMode) {
      window.localStorage.setItem('aetherflow-touch-mode', 'on');
    } else {
      window.localStorage.removeItem('aetherflow-touch-mode');
    }
    (window as unknown as { __afCspViolations?: string[] }).__afCspViolations = [];
    document.addEventListener('securitypolicyviolation', (event) => {
      const list = (window as unknown as { __afCspViolations?: string[] }).__afCspViolations;
      if (list) list.push(`${event.effectiveDirective}:${event.blockedURI}`);
    });
  }, { theme: options.theme, touchMode: Boolean(options.touchMode) });

  await page.route(/\/api\/v1\/auth\/mcbrowser\/policy(?:\/\d+)?(?:\?.*)?$/, (route) =>
    json(route, {
      user_id: 1,
      scope: 'private',
      permissions: FULL_PERMISSIONS,
      rules: [
        { path: 'Backups', allow: true, regex: false },
      ],
    }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/usage(?:\?.*)?$/, (route) =>
    json(route, {
      used_bytes: Math.round(1.84 * 1024 ** 4),
      quota_bytes: 4 * 1024 ** 4,
      status: 'active',
    }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
    json(route, {
      path: '',
      entries: [
        { name: 'Configs', path: 'Configs', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
        { name: 'Backups', path: 'Backups', kind: 'directory', size: 0, modified: '2026-12-03T06:00:00Z' },
        { name: 'atlas-cluster-policy.toml', path: 'atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
        { name: 'nginx-ingress.conf', path: 'nginx-ingress.conf', kind: 'file', size: 3290, modified: '2026-12-03T06:56:00Z' },
      ],
    }),
  );

  await page.route(/\/api\/v1\/auth\/fileshare(?:\?.*)?$/, (route) =>
    json(route, {
      path: '/srv/media',
      files: [
        { name: 'Movies', size: 0, modTime: '2026-12-03T08:56:00Z', extension: '', isDir: true },
        { name: 'Series', size: 0, modTime: '2026-12-03T05:56:00Z', extension: '', isDir: true },
        { name: 'Interstellar.Horizon.2025.2160p.HEVC.mkv', size: 32_480_192_512, modTime: '2026-12-03T09:26:00Z', extension: 'mkv', isDir: false },
        { name: 'wireguard-mesh-notes.md', size: 14_320, modTime: '2026-12-01T10:56:00Z', extension: 'md', isDir: false },
      ],
    }),
  );

  await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
    json(route, {
      shares: [
        {
          // Real share IDs are 36-character UUIDs (WO-r4 B5.1d).
          id: SHARE_UUID,
          path: 'Documents/runbook-peer-failover.md',
          name: 'runbook-peer-failover.md',
          is_directory: false,
          password_required: true,
          expires_at: new Date(Date.now() + 12 * 3600_000).toISOString(),
          allow_download: true,
          created_at: '2026-12-01T10:00:00Z',
          url: '/share?token=AfRunbook74c2ExampleToken0123456789ABCDEFGH',
        },
        {
          id: 'shr-atlas-02',
          path: 'Media/Stills',
          name: 'Stills',
          is_directory: true,
          password_required: false,
          expires_at: null,
          allow_download: true,
          created_at: '2026-11-28T10:00:00Z',
          url: '/share?token=AfStills91e8ExampleToken0123456789ABCDEFGHI',
        },
      ],
    }),
  );
}

async function expectNoHorizontalOverflow(page: Page, contextLabel: string) {
  const overflow = await page.evaluate(() => {
    const main = document.querySelector('#main-content') || document.querySelector('main');
    return {
      docOverflow: document.documentElement.scrollWidth - window.innerWidth,
      mainOverflow: main ? main.scrollWidth - main.clientWidth : 0,
    };
  });
  expect(overflow.docOverflow, `${contextLabel} document overflow`).toBeLessThanOrEqual(1);
  expect(overflow.mainOverflow, `${contextLabel} #main-content overflow`).toBeLessThanOrEqual(1);
}

async function expectNoCspViolations(page: Page, contextLabel: string) {
  const violations = await page.evaluate(
    () => (window as unknown as { __afCspViolations?: string[] }).__afCspViolations ?? [],
  );
  expect(violations, `${contextLabel} CSP violations`).toEqual([]);
}

type ContrastAudit = {
  fg: [number, number, number];
  bg: [number, number, number];
  rawFg: string;
  rawBg: string;
  ratio: number;
};

async function measureEffectiveContrast(locator: ReturnType<Page['locator']>): Promise<ContrastAudit> {
  return locator.evaluate((el) => {
    const parseColor = (raw: string): [number, number, number, number] => {
      if (!raw || raw === 'transparent') return [0, 0, 0, 0];
      const match = raw.match(/rgba?\(([^)]+)\)/i);
      if (!match) return [0, 0, 0, 0];
      const parts = match[1].split(/[ ,/]+/).filter(Boolean).map(Number);
      const r = parts[0] ?? 0;
      const g = parts[1] ?? 0;
      const b = parts[2] ?? 0;
      const a = parts.length >= 4 && !Number.isNaN(parts[3]) ? parts[3] : 1;
      return [r, g, b, a];
    };

    const blendOver = (
      top: [number, number, number, number],
      bottom: [number, number, number],
    ): [number, number, number] => {
      const a = Math.max(0, Math.min(1, top[3]));
      return [
        top[0] * a + bottom[0] * (1 - a),
        top[1] * a + bottom[1] * (1 - a),
        top[2] * a + bottom[2] * (1 - a),
      ];
    };

    const layers: [number, number, number, number][] = [];
    for (let cur: Element | null = el; cur; cur = cur.parentElement) {
      const bg = parseColor(getComputedStyle(cur).backgroundColor);
      if (bg[3] > 0) layers.push(bg);
    }
    // Composite from root canvas up to the target element.
    let bgRgb: [number, number, number] = [255, 255, 255];
    for (let i = layers.length - 1; i >= 0; i -= 1) {
      bgRgb = blendOver(layers[i], bgRgb);
    }

    const rawFg = getComputedStyle(el).color;
    const rawBg = getComputedStyle(el).backgroundColor;
    const fgRgb = blendOver(parseColor(rawFg), bgRgb);

    const luminance = (rgb: [number, number, number]) => {
      const [r, g, b] = rgb.map((c) => {
        const v = c / 255;
        return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };

    const l1 = luminance(fgRgb);
    const l2 = luminance(bgRgb);
    const ratio = (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05);

    return {
      fg: [Math.round(fgRgb[0]), Math.round(fgRgb[1]), Math.round(fgRgb[2])],
      bg: [Math.round(bgRgb[0]), Math.round(bgRgb[1]), Math.round(bgRgb[2])],
      rawFg,
      rawBg,
      ratio,
    };
  });
}

/** Text a screen reader can reach: text nodes outside `aria-hidden="true"` subtrees. */
async function readAccessibleText(locator: ReturnType<Page['locator']>): Promise<string> {
  return locator.evaluate((node) => {
    const chunks: string[] = [];
    const walk = (cur: Node) => {
      if (cur.nodeType === Node.ELEMENT_NODE) {
        if ((cur as Element).getAttribute('aria-hidden') === 'true') return;
      } else if (cur.nodeType === Node.TEXT_NODE && cur.textContent) {
        chunks.push(cur.textContent);
      }
      for (const child of Array.from(cur.childNodes)) walk(child);
    };
    walk(node);
    return chunks.join(' ').replace(/\s+/g, ' ').trim();
  });
}

const alphaOf = (color: string) => {
  if (!color || color === 'transparent') return 0;
  const match = color.match(/rgba?\(([^)]+)\)/i);
  if (!match) return 1;
  const parts = match[1].split(/[ ,/]+/).filter(Boolean);
  if (parts.length < 4) return 1;
  return parts[3].endsWith('%') ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]);
};

/** A RegExp that matches `text` literally, with any run of whitespace (incl. no-break spaces) matching `\s+`. */
const textPattern = (text: string) =>
  new RegExp(text.trim().split(/\s+/).map((part) => part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')).join('\\s+'));

/** Wait two animation frames so a reactive update has rendered. */
const nextPaint = (page: Page) =>
  page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

/**
 * Distinct line boxes the element's visible text occupies. Visually hidden text (an element
 * of at most 2×2px, such as an sr-only prefix) is skipped.
 */
async function lineCount(locator: ReturnType<Page['locator']>): Promise<number> {
  return locator.evaluate((el) => {
    const hidden = (node: Node) => {
      for (let cur = node.parentElement; cur && cur !== el.parentElement; cur = cur.parentElement) {
        const box = cur.getBoundingClientRect();
        if (box.width <= 2 || box.height <= 2) return true;
      }
      return false;
    };
    const tops: number[] = [];
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!node.textContent?.trim() || hidden(node)) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const rect of Array.from(range.getClientRects())) {
        if (rect.width < 1 || rect.height < 1) continue;
        if (!tops.some((top) => Math.abs(top - rect.top) < rect.height / 2)) tops.push(rect.top);
      }
    }
    return tops.length;
  });
}

/**
 * The element's own box does not clip its text (scrollWidth ≤ clientWidth when it is not an
 * inline box), and no ancestor that clips horizontally cuts any of its text rects.
 */
async function expectTextNotClipped(locator: ReturnType<Page['locator']>, contextLabel: string) {
  await locator.scrollIntoViewIfNeeded();
  const audit = await locator.evaluate((el) => {
    const style = getComputedStyle(el);
    const inlineBox = style.display === 'inline' || style.display === 'contents';
    const range = document.createRange();
    range.selectNodeContents(el);
    const rects = Array.from(range.getClientRects()).filter((r) => r.width >= 1 && r.height >= 1);
    const cuts: string[] = [];
    for (let cur: Element | null = el; cur && cur !== document.documentElement; cur = cur.parentElement) {
      const cs = getComputedStyle(cur);
      const clips = cs.overflowX !== 'visible' || cs.clipPath !== 'none' || cs.contain.includes('paint');
      if (!clips) continue;
      const box = cur.getBoundingClientRect();
      for (const r of rects) {
        if (r.left < box.left - 1 || r.right > box.right + 1) {
          cuts.push(`${cur.tagName.toLowerCase()}.${String(cur.className).trim().replace(/\s+/g, '.')} [${Math.round(box.left)}, ${Math.round(box.right)}] cuts text [${Math.round(r.left)}, ${Math.round(r.right)}]`);
        }
      }
    }
    for (const r of rects) {
      if (r.left < -1 || r.right > window.innerWidth + 1) cuts.push(`viewport cuts text [${Math.round(r.left)}, ${Math.round(r.right)}]`);
    }
    return {
      text: (el.textContent ?? '').trim(),
      inlineBox,
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
      rectCount: rects.length,
      cuts,
    };
  });
  expect(audit.rectCount, `${contextLabel}: text is rendered`).toBeGreaterThan(0);
  if (!audit.inlineBox) {
    expect(audit.scrollWidth, `${contextLabel}: scrollWidth ≤ clientWidth`).toBeLessThanOrEqual(audit.clientWidth);
  }
  expect(audit.cuts, `${contextLabel}: no ancestor clips the text`).toEqual([]);
  return audit;
}

/** A remote peer whose outbound grant allows everything except reading Files. */
async function mountRemotePeerWithoutFiles(page: Page, peerId: string) {
  const key = Buffer.alloc(32, 9).toString('base64');
  const now = new Date().toISOString();
  const access = {
    services: 'write', marketplace: 'write', settings: 'write', files: 'none',
    users: 'write', network: 'write', updates: 'write', transcoding: 'write',
  };
  const capabilities = ['links', 'grants', 'proxy.http.v1', 'proxy.ws.logs.v1', 'proxy.ws.telemetry.v1'];
  await page.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    return json(route, {
      identity: { wg_pubkey: key, tunnel_ip: '10.231.0.10', wg_port: 51821, listen_port: 51821, created_at: now },
      local_protocol_version: 1,
      peer_protocol: 1,
      local_capabilities: capabilities,
      capabilities,
      rtt_warn_ms: 120,
      peers: [{
        id: peerId,
        name: 'Read-limited peer',
        wg_pubkey: key,
        tunnel_ip: '10.231.0.21',
        endpoint: '192.0.2.21',
        wg_port: 51821,
        state: 'active',
        peer_version: '4.0.0',
        peer_protocol: 1,
        capabilities,
        compatibility: 'compatible',
        missing_capabilities: [],
        rtt_ms: 9,
        high_latency: false,
        last_ok_at: now,
        last_error: null,
        consecutive_failures: 0,
        pending_attempt_id: null,
        pending_expires_at: null,
        created_at: now,
        updated_at: now,
        grants: {
          inbound: null,
          outbound: { id: `grant-${peerId}`, run_as_user_id: 1, access, created_by: 'admin', created_at: now },
        },
        exports: [],
        mounts: [],
        transcode_worker: null,
      }],
      pairing_windows: [],
      pairing_attempts: [],
      detected_endpoints: [{ address: '192.0.2.20', interface: 'eth0', family: 'ipv4', recommended: true }],
    });
  });
  const prefix = `/api/v1/peers/${peerId}`;
  const filesRequests: string[] = [];
  await page.route(`**${prefix}/**`, (route) => {
    const pathname = new URL(route.request().url()).pathname;
    if (pathname.startsWith(`${prefix}/auth/mcbrowser/`) || pathname.startsWith(`${prefix}/auth/fileshare`)) {
      filesRequests.push(pathname);
    }
    if (pathname === `${prefix}/auth/settings`) {
      return json(route, { language: 'en', timezone: 'UTC', defaultDashboard: 'overview', setupCompleted: true });
    }
    if (pathname === `${prefix}/auth/notifications` || pathname === `${prefix}/auth/plugins`) return json(route, []);
    if (pathname === `${prefix}/admin/actions/pending`) return json(route, { count: 0, actions: [] });
    if (route.request().method() === 'GET') return json(route, {});
    return json(route, { ok: true });
  });
  return { filesRequests };
}

// ------------------------------------------------- editor geometry helpers (rounds 5 and 6)

type EditorView = {
  scrollTop: number;
  maxScrollTop: number;
  clientHeight: number;
  lineHeight: number;
  paddingTop: number;
  caretLine: number;
  collapsed: boolean;
  lines: number;
};

/** Scroll and line geometry of the editor textarea (word wrap is off: one row per line). */
const viewOf = (textarea: ReturnType<Page['locator']>): Promise<EditorView> => textarea.evaluate((el) => {
  const ta = el as HTMLTextAreaElement;
  const cs = getComputedStyle(ta);
  const paddingTop = parseFloat(cs.paddingTop) || 0;
  const paddingBottom = parseFloat(cs.paddingBottom) || 0;
  const lines = ta.value.split('\n').length;
  const declared = parseFloat(cs.lineHeight);
  // The rendered row pitch, when the rows overflow the box. Chromium lays 22.4px rows out at
  // 22.390625px (1/64px units), which drifts ~20px from the declared value by line 2000.
  const rendered = (ta.scrollHeight - paddingTop - paddingBottom) / lines;
  const lineHeight = ta.scrollHeight > ta.clientHeight + 1 && Math.abs(rendered - declared) < 0.05 * declared
    ? rendered
    : Number.isFinite(declared) && declared > 0 ? declared : rendered;
  return {
    scrollTop: ta.scrollTop,
    maxScrollTop: ta.scrollHeight - ta.clientHeight,
    clientHeight: ta.clientHeight,
    lineHeight,
    paddingTop,
    caretLine: ta.value.slice(0, ta.selectionEnd).split('\n').length,
    collapsed: ta.selectionStart === ta.selectionEnd,
    lines,
  };
});

/** Row `line` (1-based) lies fully inside the textarea's visible box. */
const lineFullyVisible = (view: EditorView, line: number) => {
  const top = view.paddingTop + (line - 1) * view.lineHeight;
  const bottom = top + view.lineHeight;
  return top >= view.scrollTop - 1 && bottom <= view.scrollTop + view.clientHeight + 1;
};

/** Scroll position that puts row `line` in the middle of the view. */
const middleFor = (view: EditorView, line: number) =>
  Math.max(0, Math.round(view.paddingTop + (line - 0.5) * view.lineHeight - view.clientHeight / 2));

/** Give a late reveal (next frame, keyup, layout effect) the chance to run. */
const settle = async (page: Page) => {
  await nextPaint(page);
  await page.waitForTimeout(250);
  await nextPaint(page);
};

/**
 * Put a collapsed caret on `line`, column 0, with that row in the middle of the view,
 * then move it one character right with the keyboard (the user is working at the caret).
 */
async function placeCaretOnLine(page: Page, textarea: ReturnType<Page['locator']>, line: number) {
  await textarea.focus();
  const view = await viewOf(textarea);
  await textarea.evaluate((el, { line: target, scrollTop }) => {
    const ta = el as HTMLTextAreaElement;
    const offset = ta.value.split('\n').slice(0, target - 1).join('\n').length + (target > 1 ? 1 : 0);
    ta.setSelectionRange(offset, offset);
    ta.scrollTop = scrollTop;
  }, { line, scrollTop: middleFor(view, line) });
  await page.keyboard.press('ArrowRight');
  await settle(page);
  const placed = await viewOf(textarea);
  expect(placed.caretLine, `caret placed on line ${line}`).toBe(line);
  expect(lineFullyVisible(placed, line), `line ${line} is in view after placing the caret`).toBe(true);
  return placed;
}

/** The view is not parked at (or near) the end of the file. */
const expectNotAtEnd = (view: EditorView, label: string) => {
  expect(view.scrollTop, `${label}: the view did not jump to the end of the file`)
    .toBeLessThan(view.maxScrollTop - 10 * view.lineHeight);
};

// ------------------------------------------------- grid caption fit helpers (round 8, WO-r8 B5.1)

type CutCaption = { name: string; fitted: boolean; leftover: number; stemWidth: number };

/**
 * Measured inside the next animation frame: every tile whose stem is on screen (`onScreen`), and
 * for each cut stem with an extension, whether it carries its fitted inline `max-width` and the
 * gap between the "…" and the extension. The gap is round 7's caption measure: the stem box minus
 * the characters drawn before the "…" (DOM Range over every text node) and one "…" in the stem's font.
 */
const cutCaptionsOnScreen = (page: Page) => page.evaluate(() => new Promise<{ onScreen: number; cut: CutCaption[] }>((resolve) => {
  requestAnimationFrame(() => {
    let onScreen = 0;
    const cut: CutCaption[] = [];
    for (const tile of Array.from(document.querySelectorAll('.af-mcb-tile'))) {
      const stem = tile.querySelector('.af-mcb-tile-stem') as HTMLElement | null;
      if (!stem || !tile.querySelector('.af-mcb-tile-ext')) continue;
      const stemBox = stem.getBoundingClientRect();
      if (stemBox.width === 0 || stemBox.bottom <= 0 || stemBox.top >= window.innerHeight) continue;
      onScreen += 1;
      const stops: [Text, number][] = [];
      const walk = (node: Node) => {
        for (const child of Array.from(node.childNodes)) {
          if (child.nodeType === Node.TEXT_NODE) {
            let offset = 0;
            for (const ch of (child as Text).data) { offset += ch.length; stops.push([child as Text, offset]); }
          } else if (child.nodeType === Node.ELEMENT_NODE) {
            walk(child);
          }
        }
      };
      walk(stem);
      const range = document.createRange();
      const widthOf = (count: number) => {
        if (!count) return 0;
        range.setStart(stem, 0);
        range.setEnd(stops[count - 1][0], stops[count - 1][1]);
        return range.getBoundingClientRect().right - stemBox.left;
      };
      if (!stops.length || widthOf(stops.length) <= stemBox.width + 0.01) continue;
      const probe = document.createElement('span');
      probe.textContent = '…';
      stem.appendChild(probe);
      const ellipsis = probe.getBoundingClientRect().width;
      probe.remove();
      let drawn = 0;
      while (drawn < stops.length && widthOf(drawn + 1) + ellipsis <= stemBox.width + 0.001) drawn += 1;
      cut.push({
        name: (tile.querySelector('[title]') as HTMLElement | null)?.title ?? stem.textContent ?? '',
        fitted: stem.style.maxWidth !== '',
        leftover: Math.round((stemBox.width - (widthOf(drawn) + ellipsis)) * 100) / 100,
        stemWidth: Math.round(stemBox.width * 100) / 100,
      });
    }
    resolve({ onScreen, cut });
  });
}));

/**
 * One frame later, every cut caption on screen has its fitted `max-width`, and its "…" ends within
 * 0.5px of the extension (WO-r8 coordinator decision: the fitter follows the grid element).
 */
async function expectCaptionsOnScreenFitted(page: Page, label: string, minCut = 4) {
  const { onScreen, cut } = await cutCaptionsOnScreen(page);
  expect(cut.length, `${label}: precondition: at least ${minCut} cut captions on screen (${onScreen} stems on screen)`)
    .toBeGreaterThanOrEqual(minCut);
  const unfitted = cut.filter((caption) => !caption.fitted).map((caption) => `${caption.name} (leftover ${caption.leftover}px)`);
  expect(unfitted, `${label}: every cut caption on screen has its fitted max-width (${unfitted.length} of ${cut.length} unfitted)`)
    .toEqual([]);
  const loose = cut.filter((caption) => caption.leftover > 0.5).map((caption) => `${caption.name} (leftover ${caption.leftover}px)`);
  expect(loose, `${label}: the "…" ends within 0.5px of the extension on every cut caption on screen`).toEqual([]);
  return cut;
}

/** Long, numbered names that the grid cuts at desktop widths, in a root folder shown as a grid. */
const CAPTION_GRID_NAMES = (count: number) =>
  Array.from({ length: count }, (_, i) => `atlas-cluster-policy-production-overrides-${String(i).padStart(3, '0')}-manifest.toml`);

async function mountCaptionGrid(
  page: Page,
  options: { count?: number; width?: number; height?: number; failRoot?: { on: boolean } } = {},
) {
  const names = CAPTION_GRID_NAMES(options.count ?? 120);
  await page.setViewportSize({ width: options.width ?? 1440, height: options.height ?? 900 });
  await mountFilesV2Mocks(page, { theme: 'dark' });
  let rootReads = 0;
  await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) => {
    const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
    if (folder !== '') return route.fallback();
    rootReads += 1;
    if (options.failRoot?.on) {
      return json(route, { error: 'ENTRIES_UNAVAILABLE', message: 'Root listing timed out on the storage backend.' }, 503);
    }
    return json(route, {
      path: '',
      entries: names.map((name) => ({ name, path: name, kind: 'file', size: 1234, modified: '2026-12-03T23:11:00Z' })),
    });
  });
  await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
    json(route, { view: 'grid', sort: 'name', direction: 'asc', editor_theme: 'dracula', locale: 'en' }),
  );
  return { names, rootReads: () => rootReads };
}

/** Open McBrowser on the caption grid and let the first fit land. */
async function openCaptionGrid(page: Page, count: number) {
  await page.goto('/?tab=mcbrowser');
  const panel = page.getByRole('tabpanel', { name: 'Workspace' });
  await expect(panel.locator('.af-mcb-tile')).toHaveCount(count, { timeout: 60_000 });
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await settle(page);
  return panel;
}

/** Tag the grid element on screen, so a later check can tell whether it was re-created. */
const tagGrid = (page: Page) => page.evaluate(() => {
  const grid = document.querySelector('.af-mcb-grid') as (HTMLElement & { __afB5Tag?: boolean }) | null;
  if (grid) grid.__afB5Tag = true;
  return Boolean(grid);
});
const gridIsTagged = (page: Page) => page.evaluate(() =>
  (document.querySelector('.af-mcb-grid') as (HTMLElement & { __afB5Tag?: boolean }) | null)?.__afB5Tag === true);

test.describe('Files v2 (McBrowser & File Share)', () => {
  for (const theme of ['dark', 'light'] as const) {
    test(`McBrowser v2 renders footer usage by default, folder tools strip, and non-replacing selection bar in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme });
      await page.goto('/?tab=mcbrowser');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      // Page root opts into UI v2.
      await expect(page.locator('.af-files.af-mcb[data-ui="v2"]')).toBeVisible();

      const panel = page.getByRole('tabpanel', { name: 'Workspace' });
      await expect(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true })).toBeVisible();

      // Footer usage meter is always visible in the explorer footer even while Folder tools is closed.
      await expect(panel.locator('#mcbrowser-folder-tools')).toBeHidden();
      await expect(panel.locator('.af-fx-foot')).toBeVisible();
      await expect(panel.locator('.af-fx-foot')).toContainText(/used/i);

      // Opening Folder tools reveals the grouped controls strip.
      const toolsBtn = panel.getByRole('button', { name: 'Folder tools', exact: true });
      await toolsBtn.click();
      await expect(toolsBtn).toHaveAttribute('aria-expanded', 'true');
      const toolsStrip = panel.locator('#mcbrowser-folder-tools');
      await expect(toolsStrip).toBeVisible();
      await expect(toolsStrip.getByRole('button', { name: 'New folder', exact: true })).toBeVisible();
      await expect(toolsStrip.getByRole('button', { name: 'New empty file', exact: true })).toBeVisible();
      await expect(toolsStrip.getByRole('button', { name: 'List', exact: true })).toBeVisible();
      await expect(toolsStrip.getByRole('button', { name: 'Grid', exact: true })).toBeVisible();
      await expect(toolsStrip.getByLabel('Sort')).toBeVisible();
      await expect(toolsStrip.getByLabel('Large upload conflicts')).toBeVisible();

      // Closing Folder tools hides the strip while footer usage stays visible.
      await toolsBtn.click();
      await expect(toolsStrip).toBeHidden();
      await expect(panel.locator('.af-fx-foot')).toContainText(/used/i);

      // Selection bar sits under the main bar (main bar stays usable) and supports Clear selection.
      await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
      await panel.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true }).check();
      await expect(panel.getByText('1 selected', { exact: true })).toBeVisible();
      await expect(panel.getByRole('searchbox', { name: 'Search this folder' })).toBeVisible();
      await expect(panel.getByRole('button', { name: 'Upload files', exact: true })).toBeVisible();
      await expect(panel.getByRole('button', { name: 'Rename', exact: true })).toBeEnabled();
      await expect(panel.getByRole('button', { name: 'Info', exact: true })).toBeEnabled();
      await expect(panel.getByRole('button', { name: 'Share…', exact: true })).toBeEnabled();
      await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toBeEnabled();

      await panel.getByRole('button', { name: 'Clear selection', exact: true }).click();
      await expect(panel.getByRole('button', { name: 'Delete', exact: true })).toHaveCount(0);
      await expect(panel.getByText('1 selected', { exact: true })).toHaveCount(0);

      await expectNoCspViolations(page, `mcbrowser ${theme}`);
    });

    test(`File Share v2 keeps limits disclosure closed by default and opens 4-fact strip in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme });
      await page.goto('/?tab=fileshare');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);

      // Page root opts into UI v2.
      await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
      await expect(page.getByRole('link', { name: 'Download Interstellar.Horizon.2025.2160p.HEVC.mkv', exact: true })).toBeVisible();

      // Storage and upload limits disclosure is closed by default ("Used capacity" hidden).
      await expect(page.getByRole('heading', { name: 'Used capacity' })).toHaveCount(0);
      await expect(page.getByText('Used capacity', { exact: true })).toBeHidden();

      // Opening the disclosure reveals the 4 storage & upload limit facts.
      const toggle = page.locator('summary, button').filter({ hasText: 'Storage and upload limits' }).first();
      await expect(toggle).toBeVisible();
      await toggle.click();
      await expect(page.getByText('Used capacity', { exact: true })).toBeVisible();
      await expect(page.getByText('Total capacity', { exact: true })).toBeVisible();
      await expect(page.getByText('Total files', { exact: true })).toBeVisible();
      await expect(page.getByText('Upload status', { exact: true })).toBeVisible();

      // Closing it hides the facts again.
      await toggle.click();
      await expect(page.getByText('Used capacity', { exact: true })).toBeHidden();

      // Public share links tab renders facts row + enabled Copy URL for valid tokens.
      await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
      await expect(page.getByText('Active shares', { exact: true })).toBeVisible();
      await expect(page.getByText('Password protected', { exact: true }).first()).toBeVisible();
      await expect(page.getByText('Expiring in 24 hours', { exact: true })).toBeVisible();
      await expect(page.getByRole('button', { name: 'Copy URL', exact: true }).first()).toBeEnabled();

      await expectNoCspViolations(page, `fileshare ${theme}`);
    });

    test(`McBrowser and File Share have no horizontal overflow at 390px in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await mountFilesV2Mocks(page, { theme, touchMode: true });

      // 1. McBrowser workspace + selection bar + folder tools at 390px
      await page.goto('/?tab=mcbrowser');
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
      await expect(page.locator('.af-files.af-mcb[data-ui="v2"]')).toBeVisible();
      const entry = page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true });
      await expect(entry).toBeVisible();
      await expectNoHorizontalOverflow(page, `mcbrowser 390px ${theme} default`);

      // Check 44x44 hit target left of name button & above mobile dock.
      const select = page.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true });
      const hitBox = await select.locator('..').boundingBox();
      const nameBox = await entry.boundingBox();
      const dockBox = await page.locator('.af-mobile-dock').boundingBox();
      expect(hitBox!.width).toBeGreaterThanOrEqual(44);
      expect(hitBox!.height).toBeGreaterThanOrEqual(44);
      expect(hitBox!.x + hitBox!.width).toBeLessThanOrEqual(nameBox!.x + 1);
      expect(nameBox!.y + nameBox!.height).toBeLessThanOrEqual(dockBox!.y);

      // Selection bar & Folder tools stay overflow-free at 390px.
      await select.check({ force: true });
      await expect(page.getByText('1 selected', { exact: true })).toBeVisible();
      await expectNoHorizontalOverflow(page, `mcbrowser 390px ${theme} selection`);

      await page.getByRole('button', { name: 'Folder tools', exact: true }).click();
      await expect(page.locator('#mcbrowser-folder-tools')).toBeVisible();
      await expectNoHorizontalOverflow(page, `mcbrowser 390px ${theme} folder-tools`);

      // 2. File Share local storage + public share links at 390px
      await page.goto('/?tab=fileshare');
      await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
      await expect(page.getByRole('button', { name: 'Movies', exact: true })).toBeVisible();
      await expectNoHorizontalOverflow(page, `fileshare 390px ${theme} local`);

      await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
      await expect(page.getByText('Documents/runbook-peer-failover.md')).toBeVisible();
      await expectNoHorizontalOverflow(page, `fileshare 390px ${theme} shares`);

      await expectNoCspViolations(page, `390px ${theme}`);
    });
  }

  test('File Share renders non-ASCII filenames without crashing and stays interactive', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const pageErrors: string[] = [];
    page.on('pageerror', (err) => pageErrors.push(err.message));

    await mountFilesV2Mocks(page, { theme: 'dark' });
    await page.route(/\/api\/v1\/auth\/fileshare(?:\?.*)?$/, (route) =>
      json(route, {
        path: '/srv/media',
        files: [
          { name: 'Movies', size: 0, modTime: '2026-12-03T08:56:00Z', extension: '', isDir: true },
          { name: 'über.md', size: 4_210, modTime: '2026-12-03T09:15:00Z', extension: 'md', isDir: false },
          { name: '日本語.txt', size: 1_840, modTime: '2026-12-03T09:10:00Z', extension: 'txt', isDir: false },
          { name: 'Amélie.tar.gz', size: 12_582_912, modTime: '2026-12-02T18:30:00Z', extension: 'gz', isDir: false },
        ],
      }),
    );

    await page.goto('/?tab=fileshare');
    await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
    await expect(page.getByRole('link', { name: 'Download über.md', exact: true })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Download 日本語.txt', exact: true })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Download Amélie.tar.gz', exact: true })).toBeVisible();

    // Verify the WASM runtime stays responsive after rendering non-ASCII rows.
    const toggle = page.locator('summary, button').filter({ hasText: 'Storage and upload limits' }).first();
    await toggle.click();
    await expect(page.getByText('Used capacity', { exact: true })).toBeVisible();
    await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
    await expect(page.getByText('Active shares', { exact: true })).toBeVisible();

    expect(pageErrors, 'non-ASCII filenames must not trap WASM').toEqual([]);
    await expectNoCspViolations(page, 'fileshare non-ascii');
  });

  for (const failingEndpoint of ['usage', 'policy'] as const) {
    test(`McBrowser keeps the listing visible with a non-blocking callout when /${failingEndpoint} fails`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });

      const message = failingEndpoint === 'usage'
        ? 'Usage telemetry backend timed out.'
        : 'Policy service temporarily unavailable.';
      await page.route(
        failingEndpoint === 'usage'
          ? /\/api\/v1\/auth\/mcbrowser\/usage(?:\?.*)?$/
          : /\/api\/v1\/auth\/mcbrowser\/policy(?:\/\d+)?(?:\?.*)?$/,
        (route) => json(route, { error: `${failingEndpoint.toUpperCase()}_UNAVAILABLE`, message }, 503),
      );

      await page.goto('/?tab=mcbrowser');
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });

      // Entries listing stays rendered instead of being replaced by "Couldn't load this folder".
      await expect(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true })).toBeVisible();
      await expect(panel.getByRole('button', { name: 'File nginx-ingress.conf', exact: true })).toBeVisible();
      await expect(panel.getByText(/Couldn[’']t load this folder/i)).toHaveCount(0);

      // Failure surfaces in a non-blocking rose callout.
      const callout = page.locator('.af-fx-callout[data-tone="bad"], [role="alert"]').filter({ hasText: message }).first();
      await expect(callout).toBeVisible();

      if (failingEndpoint === 'usage') {
        await expect(panel.locator('.af-fx-foot')).toContainText('Quota unavailable');
      }
      await expectNoCspViolations(page, `mcbrowser ${failingEndpoint} failure`);
    });
  }

  test('McBrowser grid view exposes a single Select visible checkbox and per-tile Download links', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    await page.goto('/?tab=mcbrowser');

    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await expect(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true })).toBeVisible();
    await expect(panel.getByRole('checkbox', { name: 'Select visible', exact: true })).toHaveCount(1);

    // Switch to Grid view.
    const toolsBtn = panel.getByRole('button', { name: 'Folder tools', exact: true });
    await toolsBtn.click();
    await panel.getByRole('button', { name: 'Grid', exact: true }).click();
    await toolsBtn.click();

    // Exactly one Select visible checkbox exists in grid view, with a 44x44 hit target.
    const selectVisible = panel.getByRole('checkbox', { name: 'Select visible', exact: true });
    await expect(selectVisible).toHaveCount(1);
    await expect(selectVisible).toBeVisible();
    const hitBox = await selectVisible.locator('..').boundingBox();
    expect(hitBox!.width).toBeGreaterThanOrEqual(44);
    expect(hitBox!.height).toBeGreaterThanOrEqual(44);

    // Each file tile exposes a Download link (and directories do not).
    const dlPolicy = panel.getByRole('link', { name: 'Download atlas-cluster-policy.toml', exact: true });
    const dlNginx = panel.getByRole('link', { name: 'Download nginx-ingress.conf', exact: true });
    await expect(dlPolicy).toHaveCount(1);
    await expect(dlNginx).toHaveCount(1);
    await expect(dlPolicy).toHaveAttribute('download', '');
    await expect(panel.getByRole('link', { name: 'Download Configs', exact: true })).toHaveCount(0);

    // Select visible works in grid view and does not put aria-selected on div tiles.
    await selectVisible.check({ force: true });
    await expect(panel.getByText('4 selected', { exact: true })).toBeVisible();
    await expect(panel.locator('[aria-selected]')).toHaveCount(0);
    await panel.getByRole('button', { name: 'Clear selection', exact: true }).click();
    await expect(panel.getByText('4 selected', { exact: true })).toHaveCount(0);

    await expectNoCspViolations(page, 'mcbrowser grid view');
  });

  test('File Share expiring-soon share row exposes a non-color text cue', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'light' });
    await page.goto('/?tab=fileshare');

    await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
    const expiringRow = page.getByRole('row').filter({ hasText: 'Documents/runbook-peer-failover.md' });
    const perpetualRow = page.getByRole('row').filter({ hasText: 'Media/Stills' });
    await expect(expiringRow).toBeVisible();
    await expect(perpetualRow).toBeVisible();

    const readAccessibleRowText = (row: ReturnType<Page['locator']>) =>
      row.evaluate((node) => {
        const chunks: string[] = [];
        const walk = (cur: Node) => {
          if (cur.nodeType === Node.ELEMENT_NODE) {
            const el = cur as Element;
            if (el.getAttribute('aria-hidden') === 'true') return;
          } else if (cur.nodeType === Node.TEXT_NODE && cur.textContent) {
            chunks.push(cur.textContent);
          }
          for (const child of Array.from(cur.childNodes)) walk(child);
        };
        walk(node);
        return chunks.join(' ').replace(/\s+/g, ' ').trim();
      });

    const expiringText = await readAccessibleRowText(expiringRow);
    const perpetualText = await readAccessibleRowText(perpetualRow);
    expect(expiringText, 'expiring-soon row must include a non-color text cue').toMatch(/expires\s*(soon|within\s*24)/i);
    expect(perpetualText).not.toMatch(/expires\s*(soon|within\s*24)/i);

    await expectNoCspViolations(page, 'fileshare expiring-soon cue');
  });

  for (const combo of [
    { appTheme: 'dark' as const, editorTheme: 'dracula' as const },
    { appTheme: 'dark' as const, editorTheme: 'chrome' as const },
    { appTheme: 'light' as const, editorTheme: 'dracula' as const },
    { appTheme: 'light' as const, editorTheme: 'chrome' as const },
  ]) {
    test(`McBrowser editor conflict title meets 4.5:1 contrast in ${combo.appTheme} app + ${combo.editorTheme} editor`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: combo.appTheme });

      await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
        json(route, {
          view: 'list',
          sort: 'name',
          direction: 'asc',
          editor_theme: combo.editorTheme,
          locale: 'en',
        }),
      );

      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => {
        if (route.request().method() === 'PUT') {
          return route.fulfill({
            status: 412,
            headers: { etag: '"sha256-v2"' },
            contentType: 'application/json',
            body: JSON.stringify({
              code: 'ETAG_MISMATCH',
              message: 'File changed on the server',
              etag: '"sha256-v2"',
            }),
          });
        }
        return route.fulfill({
          status: 200,
          headers: { etag: '"sha256-v1"' },
          contentType: 'application/json',
          body: JSON.stringify({
            content: '# Atlas cluster policy\n[cluster]\nname = "atlas.example.com"\n',
            etag: '"sha256-v1"',
          }),
        });
      });

      await page.goto('/?tab=mcbrowser');
      await expect(page.locator('html')).toHaveAttribute('data-theme', combo.appTheme);

      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.locator('dialog.af-modal[open]').first();
      await expect(dialog).toBeVisible();
      await expect(dialog.locator(`.af-editor[data-editor-theme="${combo.editorTheme}"]`)).toBeVisible();

      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await textarea.fill('# Atlas cluster policy\n[cluster]\nname = "atlas.example.com"\n# edited\n');
      await dialog.getByRole('button', { name: 'Save', exact: true }).click();

      const conflictTitle = dialog.getByText('The file changed on the server', { exact: true });
      await expect(conflictTitle).toBeVisible();

      const audit = await measureEffectiveContrast(conflictTitle);
      expect(
        audit.ratio,
        `conflict title contrast in ${combo.appTheme}+${combo.editorTheme} (fg=${audit.fg.join(',')} bg=${audit.bg.join(',')} rawFg=${audit.rawFg} rawBg=${audit.rawBg})`,
      ).toBeGreaterThanOrEqual(4.5);

      await expectNoCspViolations(page, `editor conflict ${combo.appTheme}+${combo.editorTheme}`);
    });
  }

  // ---------------------------------------------------------------- Round 3

  test('a same-path refresh keeps McBrowser rows and the focused row control mounted (S1)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });

    const firstEntries = [
      { name: 'Configs', path: 'Configs', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
      { name: 'atlas-cluster-policy.toml', path: 'atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
      { name: 'nginx-ingress.conf', path: 'nginx-ingress.conf', kind: 'file', size: 3290, modified: '2026-12-03T06:56:00Z' },
    ];
    const refreshedEntries = [
      ...firstEntries,
      { name: 'release-notes.md', path: 'release-notes.md', kind: 'file', size: 2048, modified: '2026-12-04T08:00:00Z' },
    ];
    let armed = false;
    let held = 0;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, async (route) => {
      if (!armed) return json(route, { path: '', entries: firstEntries });
      held += 1;
      await gate;
      return json(route, { path: '', entries: refreshedEntries });
    });

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    const nameBtn = panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true });
    await expect(nameBtn).toBeVisible();
    await expect(panel.getByRole('button', { name: 'File nginx-ingress.conf', exact: true })).toBeVisible();

    // Focus a row control and tag the element so a remount (a new node) is detectable.
    await nameBtn.focus();
    await expect(nameBtn).toBeFocused();
    await nameBtn.evaluate((el) => { (el as HTMLElement & { __afKeep?: string }).__afKeep = 'same-node'; });
    const focusedIsSameNode = () => page.evaluate(() =>
      (document.activeElement as (HTMLElement & { __afKeep?: string }) | null)?.__afKeep === 'same-node');

    // Same-path refetch through the toolbar Refresh button, clicked programmatically so
    // focus stays on the row control.
    armed = true;
    await panel.getByRole('button', { name: 'Refresh', exact: true }).evaluate((el) => (el as HTMLButtonElement).click());
    await expect.poll(() => held, { message: 'second /entries request is held' }).toBeGreaterThanOrEqual(1);

    // While the refetch is in flight: rows stay mounted, focus stays on the same node,
    // and the listing reports aria-busy instead of swapping in a skeleton.
    await expect(nameBtn).toBeVisible();
    await expect(panel.getByRole('button', { name: 'File nginx-ingress.conf', exact: true })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'Directory Configs', exact: true })).toBeVisible();
    expect(await focusedIsSameNode(), 'focused row control survives the refetch start').toBe(true);
    await expect(nameBtn.locator('xpath=ancestor::*[@aria-busy="true"]')).not.toHaveCount(0);

    release();
    await expect(panel.getByRole('button', { name: 'File release-notes.md', exact: true })).toBeVisible();
    await expect(nameBtn).toBeVisible();
    expect(await focusedIsSameNode(), 'focused row control survives the refetch end').toBe(true);
    await expect(nameBtn.locator('xpath=ancestor::*[@aria-busy="true"]')).toHaveCount(0);

    await expectNoCspViolations(page, 'mcbrowser same-path refresh');
  });

  test('Settings → Metadata "Browse directories" uses the v2 folder picker inside Settings\' two-column grid (S2)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const folders = ['media', 'Movies', 'Series', 'a-much-longer-folder-name-for-wrapping'];
    await page.route('**/api/v1/auth/fs?*', (route) => json(route, { directories: folders }));
    await page.route('**/api/v1/admin/ai/metadata/status', (route) => json(route, { scanning: false }));

    await page.goto('/?tab=settings');
    await page.getByRole('tab', { name: /metadata/i }).click();
    await page.getByRole('button', { name: 'Browse directories' }).click();
    const picker = page.getByRole('dialog', { name: 'Browse directories' });
    await expect(picker).toBeVisible();

    const rows = folders.map((name) => picker.getByRole('button', { name, exact: true }));
    for (const row of rows) await expect(row).toBeVisible();

    await expect(picker.locator('.af-fs-dir-btn')).toHaveCount(folders.length);
    for (const [index, row] of rows.entries()) {
      const icon = row.locator('svg');
      await expect(icon, `${folders[index]} row shows one folder icon`).toHaveCount(1);
      const iconBox = await icon.boundingBox();
      expect(iconBox?.width).toBeCloseTo(16, 1);
      expect(iconBox?.height).toBeCloseTo(16, 1);
    }

    // Settings v2 lays the list out as its own two-column grid (`.af-set-dirs-wrap`): every
    // folder row fills one column, rows share one width, at most two left edges and one
    // height (no irregular boxes).
    const geometry = await Promise.all(rows.map((row) => row.evaluate((el) => {
      const box = el.getBoundingClientRect();
      const list = el.parentElement!;
      const listBox = list.getBoundingClientRect();
      const ls = getComputedStyle(list);
      const contentWidth = listBox.width - parseFloat(ls.paddingLeft) - parseFloat(ls.paddingRight)
        - parseFloat(ls.borderLeftWidth) - parseFloat(ls.borderRightWidth);
      return { x: box.x, width: box.width, height: box.height, contentWidth, gap: parseFloat(ls.columnGap) || 0 };
    })));
    for (const [index, g] of geometry.entries()) {
      expect(g.width, `${folders[index]} row fills its column`).toBeGreaterThanOrEqual((g.contentWidth - g.gap) / 2 - 1);
    }
    const widths = geometry.map((g) => g.width);
    expect(Math.max(...widths) - Math.min(...widths), 'rows share one width').toBeLessThanOrEqual(1);
    const xs = [...new Set(geometry.map((g) => Math.round(g.x)))];
    expect(xs.length, 'rows sit in at most two columns').toBeLessThanOrEqual(2);
    const singleLine = geometry.slice(0, 3).map((g) => g.height);
    expect(Math.max(...singleLine) - Math.min(...singleLine), 'single-line rows share one height').toBeLessThanOrEqual(1);

    await expectNoCspViolations(page, 'settings metadata directory picker');
  });

  test('File Share "Browse directories" strip shows each folder with a 16px icon (S2)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const folders = ['media', 'Movies', 'Series', 'a-much-longer-folder-name-for-wrapping'];
    await page.route('**/api/v1/auth/fs?*', (route) => json(route, { directories: folders }));

    await page.goto('/?tab=fileshare');
    await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
    const toggle = page.getByRole('button', { name: 'Browse directories', exact: true });
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-expanded', 'true');
    const strip = page.locator('[aria-label="Directory picker"]');
    await expect(strip).toBeVisible();

    for (const name of folders) {
      const row = strip.getByRole('button', { name, exact: true });
      await expect(row).toBeVisible();
      const icons = await row.locator('svg').evaluateAll((list) => list.map((svg) => {
        const r = svg.getBoundingClientRect();
        return { width: r.width, height: r.height };
      }));
      expect(icons.length, `${name} row has a folder icon`).toBeGreaterThanOrEqual(1);
      for (const icon of icons) {
        expect(icon.width, `${name} icon width`).toBeCloseTo(16, 0);
        expect(icon.height, `${name} icon height`).toBeCloseTo(16, 0);
      }
    }

    await expectNoCspViolations(page, 'fileshare directory picker strip');
  });

  test('Share policy exposes each permission state as text and keeps "Unrecorded" distinct from "Denied" (S4)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'light' });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/policy(?:\/\d+)?(?:\?.*)?$/, (route) =>
      json(route, {
        user_id: 1,
        scope: 'private',
        // `delete` denied, `execute` absent (unrecorded), the rest allowed.
        permissions: { read: true, create: true, rename: true, modify: true, delete: false, share: true, download: true },
        rules: [{ path: 'Backups', allow: true, regex: false }],
      }),
    );

    await page.goto('/?tab=fileshare');
    await page.getByRole('tab', { name: 'Share policy', exact: true }).click();
    const permissions = page.locator('.af-fx-perm-list').first();
    await expect(permissions).toBeVisible();
    const item = (key: string) => permissions.locator('.af-fx-perm-item').filter({
      has: page.locator('.af-fx-cap', { hasText: new RegExp(`^\\s*${key}\\s*$`, 'i') }),
    });
    await expect(item('read')).toHaveCount(1);
    await expect(item('delete')).toHaveCount(1);
    await expect(item('execute')).toHaveCount(1);

    // The state is readable text, not only an aria-hidden icon, a class or a title.
    expect(await readAccessibleText(item('read'))).toMatch(/\bAllowed\b/);
    expect(await readAccessibleText(item('delete'))).toMatch(/\bDenied\b/);
    expect(await readAccessibleText(item('execute'))).toMatch(/\bUnrecorded\b/);
    expect(await readAccessibleText(item('execute'))).not.toMatch(/\bDenied\b/);
    // "Unrecorded" is shown, not only announced.
    await expect(item('execute').getByText('Unrecorded', { exact: true })).toBeVisible();

    // "Unrecorded" does not look like "Denied": a different icon and a different tone.
    const look = (key: string) => item(key).evaluate((el) => ({
      icon: el.querySelector('svg')?.innerHTML ?? '',
      tone: el.getAttribute('data-tone'),
    }));
    const denied = await look('delete');
    const unrecorded = await look('execute');
    expect(unrecorded.icon, 'Unrecorded uses its own icon').not.toBe(denied.icon);
    expect(unrecorded.tone, 'Unrecorded uses its own tone').not.toBe(denied.tone);

    await expectNoCspViolations(page, 'fileshare share policy states');
  });

  for (const theme of ['dark', 'light'] as const) {
    test(`McBrowser editor textarea has no outline of its own and the code well shows a focus ring in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) =>
        route.fulfill({
          status: 200,
          headers: { etag: '"sha256-v1"' },
          contentType: 'application/json',
          body: JSON.stringify({ content: '# Atlas cluster policy\n[cluster]\nname = "atlas.example.com"\n', etag: '"sha256-v1"' }),
        }),
      );

      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.locator('dialog.af-modal[open]').first();
      await expect(dialog).toBeVisible();
      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await expect(textarea).toBeVisible();
      const well = dialog.locator('.af-editor-body').filter({ has: page.getByLabel('Editor text', { exact: true }) });
      await expect(well).toHaveCount(1);
      await expect(well.locator('.af-editor-gutter')).toHaveCount(1);

      const ringOf = () => well.evaluate((el) => {
        const own = getComputedStyle(el);
        const after = getComputedStyle(el, '::after');
        const insetShadow = (value: string) => /inset/.test(value) && /\b[1-9]\d*(\.\d+)?px\b/.test(value);
        return {
          ownShadow: own.boxShadow,
          afterShadow: after.boxShadow,
          afterOutline: `${after.outlineStyle} ${after.outlineWidth}`,
          afterContent: after.content,
          outline: `${own.outlineStyle} ${own.outlineWidth}`,
          ring: insetShadow(own.boxShadow)
            || (after.content !== 'none' && insetShadow(after.boxShadow))
            || (after.content !== 'none' && after.outlineStyle !== 'none' && parseFloat(after.outlineWidth) >= 1)
            || (own.outlineStyle !== 'none' && parseFloat(own.outlineWidth) >= 1),
        };
      });
      await textarea.click();
      await textarea.press('End');
      await expect(textarea).toBeFocused();
      const outline = await textarea.evaluate((el) => {
        const s = getComputedStyle(el);
        return { style: s.outlineStyle, width: parseFloat(s.outlineWidth) };
      });
      expect(
        outline.style === 'none' || outline.width === 0,
        `focused textarea draws no outline of its own (${outline.style} ${outline.width}px)`,
      ).toBe(true);
      await expect.poll(async () => (await ringOf()).ring, { message: 'code well (gutter + code) shows a focus ring' }).toBe(true);

      // The ring follows focus: it goes away once the code well no longer holds focus.
      await textarea.evaluate((el) => (el as HTMLTextAreaElement).blur());
      await expect.poll(async () => (await ringOf()).ring, { message: 'no ring once the textarea is blurred' }).toBe(false);

      await expectNoCspViolations(page, `editor focus ring ${theme}`);
    });

    test(`McBrowser selection-bar ghost buttons are transparent at rest in ${theme} mode`, async ({ page }) => {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme });
      await page.goto('/?tab=mcbrowser');
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });
      await panel.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true }).check();
      await expect(panel.getByText('1 selected', { exact: true })).toBeVisible();
      await page.mouse.move(1, 899);

      const names = ['Rename', 'Move', 'Copy', 'Create archive', 'Extract archive', 'Checksums', 'Info', 'Share…'];
      for (const name of names) {
        const button = panel.getByRole('button', { name, exact: true });
        await expect(button, `${name} is a ghost button`).toHaveAttribute('data-variant', 'ghost');
        await expect.poll(
          async () => alphaOf(await button.evaluate((el) => getComputedStyle(el).backgroundColor)),
          { message: `${name} background is transparent at rest` },
        ).toBe(0);
      }

      // Hover still gives an enabled ghost button a fill. The v2 hover rules apply only to
      // devices that hover with a fine pointer (`(hover: hover) and (pointer: fine)`), so the
      // check runs where the browser reports one.
      const rename = panel.getByRole('button', { name: 'Rename', exact: true });
      await expect(rename).toBeEnabled();
      const finePointerHover = await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches);
      if (finePointerHover) {
        await rename.hover();
        await expect.poll(
          async () => alphaOf(await rename.evaluate((el) => getComputedStyle(el).backgroundColor)),
          { message: 'Rename gets a fill on hover' },
        ).toBeGreaterThan(0);
      }

      await expectNoCspViolations(page, `selection bar ghost ${theme}`);
    });
  }

  // ---------------------------------------------------------------- Round 4

  test('a failed folder read leaves no stale error under the parent while it reloads (S1 error case)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });

    const rootEntries = [
      { name: 'Configs', path: 'Configs', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
      { name: 'atlas-cluster-policy.toml', path: 'atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
      { name: 'nginx-ingress.conf', path: 'nginx-ingress.conf', kind: 'file', size: 3290, modified: '2026-12-03T06:56:00Z' },
    ];
    const failure = 'Configs listing timed out on the storage backend.';
    let holdRoot = false;
    let heldRoot = 0;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, async (route) => {
      const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
      if (folder === 'Configs') {
        return json(route, { error: 'ENTRIES_UNAVAILABLE', message: failure }, 503);
      }
      if (!holdRoot) return json(route, { path: '', entries: rootEntries });
      heldRoot += 1;
      await gate;
      return json(route, {
        path: '',
        entries: [
          ...rootEntries,
          { name: 'release-notes.md', path: 'release-notes.md', kind: 'file', size: 2048, modified: '2026-12-04T08:00:00Z' },
        ],
      });
    });

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await expect(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true })).toBeVisible();

    // Precondition: the Configs read fails and its error is shown under Configs.
    await panel.getByRole('button', { name: 'Directory Configs', exact: true }).click();
    const staleTitle = panel.getByText(/Couldn[’']t load this folder/i);
    await expect(staleTitle).toBeVisible();
    await expect(panel.getByText(failure)).toBeVisible();

    // Go back to the root while its /entries request is held.
    holdRoot = true;
    await panel.getByRole('button', { name: 'Up', exact: true }).click();
    await expect.poll(() => heldRoot, { message: 'root /entries request is held' }).toBeGreaterThanOrEqual(1);
    await nextPaint(page);

    // While held: no stale Configs error under the root; the skeleton or aria-busy shows instead.
    await expect(staleTitle).toHaveCount(0);
    await expect(panel.getByText(failure)).toHaveCount(0);
    await expect(panel.locator('[aria-busy="true"]')).not.toHaveCount(0);
    await nextPaint(page);
    await expect(staleTitle).toHaveCount(0);

    release();
    await expect(panel.getByRole('button', { name: 'File release-notes.md', exact: true })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true })).toBeVisible();
    await expect(staleTitle).toHaveCount(0);
    await expect(panel.locator('[aria-busy="true"]')).toHaveCount(0);

    await expectNoCspViolations(page, 'mcbrowser stale folder error');
  });

  test('desktop list rows have no description that duplicates their Size and Modified cells (O2, S3)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });

    const checkRow = async (control: ReturnType<Page['locator']>, label: string) => {
      await expect(control).toBeVisible();
      const row = control.locator('xpath=ancestor::tr[1]');
      const size = ((await row.locator('td.c-size').textContent()) ?? '').trim();
      const modified = ((await row.locator('td.c-mod').textContent()) ?? '').trim();
      expect(size, `${label} Size cell text`).not.toBe('');
      expect(modified, `${label} Modified cell text`).not.toBe('');
      await expect(row.locator('td.c-size')).toBeVisible();
      await expect(row.locator('td.c-mod')).toBeVisible();
      await expect(control, `${label} description repeats the Size cell`).not.toHaveAccessibleDescription(textPattern(size));
      await expect(control, `${label} description repeats the Modified cell`).not.toHaveAccessibleDescription(textPattern(modified));
    };

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await checkRow(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }), 'McBrowser row');

    await page.goto('/?tab=fileshare');
    await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
    await checkRow(page.getByRole('link', { name: 'Download wireguard-mesh-notes.md', exact: true }), 'File Share row');

    await expectNoCspViolations(page, 'desktop row descriptions');
  });

  test.describe('touch phones', () => {
    test.use({ hasTouch: true });

    test('phone list rows show size and date as readable text and keep their names (O2, S3)', async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await mountFilesV2Mocks(page, { theme: 'dark', touchMode: true });

      const checkRow = async (control: ReturnType<Page['locator']>, label: string) => {
        await expect(control).toBeVisible();
        const row = control.locator('xpath=ancestor::tr[1]');
        const size = ((await row.locator('td.c-size').textContent()) ?? '').trim();
        expect(size, `${label} size text`).not.toBe('');
        const nameCell = row.locator('td.c-name');
        const meta = nameCell.getByText(textPattern(size)).first();
        await expect(meta, `${label} size/date line is visible on phones`).toBeVisible();
        expect(
          await meta.evaluate((el) => el.closest('[aria-hidden="true"]') === null),
          `${label} size/date line is not aria-hidden`,
        ).toBe(true);
        expect(await readAccessibleText(nameCell), `${label} size is readable text`).toMatch(textPattern(size));
      };

      await page.goto('/?tab=mcbrowser');
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });
      // Names are unchanged ("File {name}" / "Directory {name}" / "Download {name}").
      await expect(panel.getByRole('button', { name: 'Directory Configs', exact: true })).toBeVisible();
      await checkRow(panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }), 'McBrowser phone row');

      await page.goto('/?tab=fileshare');
      await expect(page.locator('.af-files.af-fs[data-ui="v2"]')).toBeVisible();
      await expect(page.getByRole('button', { name: 'Movies', exact: true })).toBeVisible();
      await checkRow(page.getByRole('link', { name: 'Download wireguard-mesh-notes.md', exact: true }), 'File Share phone row');

      await expectNoCspViolations(page, 'phone row meta');
    });

    for (const width of [360, 375, 390]) {
      test(`phone share-link rows show the full UUID share ID on one line in a fixed four-line shape at ${width}px (O1, F3, T3, T8)`, async ({ page }) => {
        await page.setViewportSize({ width, height: 844 });
        await mountFilesV2Mocks(page, { theme: 'dark', touchMode: true });
        await page.goto('/?tab=fileshare');
        await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
        await expect(page.getByText('Documents/runbook-peer-failover.md').first()).toBeVisible();

        expect(SHARE_UUID).toHaveLength(36);
        const shareId = page.getByText(SHARE_UUID, { exact: true }).filter({ visible: true });
        await expect(shareId).toHaveCount(1);
        const audit = await expectTextNotClipped(shareId, `share ID at ${width}px`);
        expect(audit.text, 'the whole ID is rendered (no truncation in markup)').toBe(SHARE_UUID);

        // WO-r5 recipe: the ID is one line across the row, with the full ID in its title.
        expect(await lineCount(shareId), `share ID is one line at ${width}px`).toBe(1);
        const idBox = await shareId.evaluate((el) => {
          const cs = getComputedStyle(el);
          const lh = parseFloat(cs.lineHeight) || parseFloat(cs.fontSize) * 1.5;
          const r = el.getBoundingClientRect();
          return { height: r.height, lineHeight: lh, scrollWidth: el.scrollWidth, clientWidth: el.clientWidth, title: el.getAttribute('title') };
        });
        expect(idBox.height, `share ID box is one line box at ${width}px`).toBeLessThan(idBox.lineHeight * 1.5);
        expect(idBox.scrollWidth, `share ID fully visible at ${width}px`).toBeLessThanOrEqual(idBox.clientWidth);
        expect(idBox.title, 'the full ID is in title').toBe(SHARE_UUID);

        // Every row has the same four lines in order: path, ID, expiry, access.
        const rows = page.locator('tr').filter({ has: page.locator('.af-fs-share-id') }).filter({ visible: true });
        await expect(rows).toHaveCount(2);
        const shapes = await rows.evaluateAll((trs) => trs.map((tr) => {
          const pick = (sel: string) => {
            const el = tr.querySelector(sel);
            if (!el) return null;
            const r = el.getBoundingClientRect();
            if (r.width < 1 || r.height < 1) return null;
            return { top: r.top, bottom: r.bottom, text: (el.textContent ?? '').replace(/\s+/g, ' ').trim() };
          };
          const row = tr.getBoundingClientRect();
          return {
            rowHeight: row.height,
            path: pick('.af-fs-target'),
            id: pick('.af-fs-share-id'),
            expiry: pick('.af-fs-link-exp'),
            access: pick('.af-fs-link-access'),
          };
        }));
        for (const [index, shape] of shapes.entries()) {
          const label = `row ${index + 1} at ${width}px`;
          for (const key of ['path', 'id', 'expiry', 'access'] as const) {
            expect(shape[key], `${label}: ${key} line is shown`).not.toBeNull();
            expect(shape[key]!.text, `${label}: ${key} line has text`).not.toBe('');
          }
          expect(shape.path!.bottom, `${label}: path above ID`).toBeLessThanOrEqual(shape.id!.top + 1);
          expect(shape.id!.bottom, `${label}: ID above expiry`).toBeLessThanOrEqual(shape.expiry!.top + 1);
          expect(shape.expiry!.bottom, `${label}: expiry above access`).toBeLessThanOrEqual(shape.access!.top + 1);
        }
        const pathLine = page.locator('.af-fs-target', { hasText: 'Documents/runbook-peer-failover.md' }).filter({ visible: true });
        await expect(pathLine).toHaveAttribute('title', 'Documents/runbook-peer-failover.md');
        expect(await lineCount(pathLine), `path is at most two lines at ${width}px`).toBeLessThanOrEqual(2);
        const runbook = shapes.find((shape) => shape.path!.text.includes('runbook-peer-failover'));
        expect(runbook?.expiry?.text, 'the expiry line carries "Expires soon"').toMatch(/Expires soon/i);
        expect(runbook?.access?.text, 'access labels are joined by " · "').toMatch(/Password protected · \S/);
        // Same shape: the same line gaps, and the same row height apart from the path (which may take two lines).
        const gaps = shapes.map((shape) => [shape.id!.top - shape.path!.bottom, shape.expiry!.top - shape.id!.bottom, shape.access!.top - shape.expiry!.bottom]);
        for (let line = 0; line < 3; line += 1) {
          const values = gaps.map((gap) => gap[line]);
          expect(Math.max(...values) - Math.min(...values), `line gap ${line + 1} is the same in every row at ${width}px`).toBeLessThanOrEqual(1);
        }
        const heights = shapes.map((shape) => shape.rowHeight - (shape.path!.bottom - shape.path!.top));
        expect(Math.max(...heights) - Math.min(...heights), `rows share one block padding and line set at ${width}px`).toBeLessThanOrEqual(1);

        await expectNoHorizontalOverflow(page, `fileshare share links ${width}px`);
        await expectNoCspViolations(page, `fileshare share links ${width}px`);
      });
    }
  });

  test('McBrowser footer shows "—" instead of item counts without Files read access (O3)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const peerId = 'peer-nofiles';
    const { filesRequests } = await mountRemotePeerWithoutFiles(page, peerId);

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    const footer = panel.locator('.af-fx-foot');
    // Locally (read access) the footer counts the folder.
    await expect(footer).toContainText(/\b4 items\b/);

    await page.getByTestId('server-switcher').selectOption(peerId);
    await expect(page.getByTestId('active-server-bar')).toHaveAttribute('data-server-id', peerId);

    // The workspace explains the missing access and does not read the peer's files.
    await expect(panel.locator('.af-fx-callout[role="status"]').first()).toBeVisible();
    await expect(footer).toBeVisible();
    await expect(footer).toContainText('—');
    await expect(footer).not.toContainText(/\b\d+ items?\b/);
    await expect(footer).not.toContainText(/\b\d+ (folders?|files?)\b/);
    expect(filesRequests.filter((p) => p.endsWith('/auth/mcbrowser/entries')), 'no peer /entries request').toEqual([]);

    await expectNoCspViolations(page, 'mcbrowser footer without read access');
  });

  test('McBrowser grid captions are one line: stem ellipsis with the extension kept, full name in its title, size · date meta (F2, P1, T2, F4)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const longName = 'atlas-snapshot-20261125-cluster-wide-full-backup-manifest.tar.zst';
    const longNoExt = 'cluster-wide-maintenance-window-notes-for-the-atlas-rollout-README';
    const files = [
      { name: longName, size: 1_942_310_912 },
      { name: longNoExt, size: 9_420 },
      { name: 'jellyfin-transcode-trace.log', size: 18_874_368 },
      { name: 'atlas-cluster-policy.toml', size: 4820 },
      { name: 'nginx-ingress.conf', size: 3290 },
      { name: 'storage-audit-2026-11.csv', size: 148_920 },
    ];
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
      json(route, {
        path: '',
        entries: [
          { name: 'Configs', path: 'Configs', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
          ...files.map((f) => ({ name: f.name, path: f.name, kind: 'file', size: f.size, modified: '2026-12-03T23:11:00Z' })),
        ],
      }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
      json(route, { view: 'grid', sort: 'name', direction: 'asc', editor_theme: 'dracula', locale: 'en' }),
    );

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await expect(panel.locator('.af-mcb-grid')).toBeVisible();

    const captions: { name: string; nameTop: number; tileTop: number }[] = [];
    for (const file of files) {
      // The accessible name stays exactly "File {name}".
      const control = panel.getByRole('button', { name: `File ${file.name}`, exact: true });
      await expect(control).toBeVisible();
      const tile = control.locator('xpath=ancestor::*[contains(concat(" ", normalize-space(@class), " "), " af-mcb-tile ")][1]');
      await expect(tile).toHaveCount(1);

      // The full name is the tile's tooltip (on the tile or inside it).
      const titled = await tile.evaluate((el, name) =>
        el.getAttribute('title') === name
        || Array.from(el.querySelectorAll('[title]')).some((node) => node.getAttribute('title') === name), file.name);
      expect(titled, `${file.name}: full name in a title`).toBe(true);

      expect(await lineCount(control), `${file.name}: name is one line`).toBe(1);
      const meta = tile.locator('.af-mcb-tile-meta');
      await expect(meta).toBeVisible();
      expect(await lineCount(meta), `${file.name}: meta is one line`).toBe(1);
      const metaText = ((await meta.textContent()) ?? '').trim();
      expect(metaText, `${file.name}: meta has size · date`).toMatch(/·/);
      expect(metaText, `${file.name}: meta has no time`).not.toMatch(/\d{1,2}:\d{2}/);

      const box = await control.boundingBox();
      const tileBox = await tile.boundingBox();
      captions.push({ name: file.name, nameTop: box!.y, tileTop: tileBox!.y });
    }

    // The long name ends in an ellipsis inside its control.
    const longControl = panel.getByRole('button', { name: `File ${longName}`, exact: true });
    const ellipsis = await longControl.evaluate((el) => [el, ...Array.from(el.querySelectorAll('*'))].some((node) => {
      const cs = getComputedStyle(node);
      return node.scrollWidth > node.clientWidth + 1 && cs.textOverflow === 'ellipsis';
    }));
    expect(ellipsis, 'the long tile name is cut with an end ellipsis').toBe(true);

    // WO-r5 B1.5: the stem shrinks with an ellipsis and the extension stays whole
    // ("atlas-snapshot-…-manifest.tar.zst" keeps ".tar.zst", as list rows do); a name without an extension
    // gets a plain end ellipsis.
    const nameParts = (control: ReturnType<Page['locator']>) => control.evaluate((el) => {
      const box = el.getBoundingClientRect();
      const stem = el.querySelector('.af-mcb-tile-stem');
      const ext = el.querySelector('.af-mcb-tile-ext');
      const part = (node: Element | null) => {
        if (!node) return null;
        const r = node.getBoundingClientRect();
        const cs = getComputedStyle(node);
        return {
          text: node.textContent ?? '',
          left: r.left,
          right: r.right,
          width: r.width,
          overflowing: node.scrollWidth > node.clientWidth + 1,
          ellipsis: cs.textOverflow === 'ellipsis',
        };
      };
      return { controlLeft: box.left, controlRight: box.right, stem: part(stem), ext: part(ext) };
    });
    const longParts = await nameParts(longControl);
    expect(longParts.stem, 'the long name has a stem part').not.toBeNull();
    expect(longParts.ext, 'the long name has an extension part').not.toBeNull();
    expect(longParts.ext!.text, 'the extension part matches the list row extension').toBe('.tar.zst');
    expect(`${longParts.stem!.text}${longParts.ext!.text}`, 'stem + extension spell the full name').toBe(longName);
    expect(longParts.stem!.overflowing && longParts.stem!.ellipsis, 'the stem is the part cut with an ellipsis').toBe(true);
    expect(longParts.ext!.overflowing, 'the extension is not cut').toBe(false);
    expect(longParts.ext!.width, 'the extension is shown').toBeGreaterThan(4);
    expect(longParts.ext!.right, 'the extension ends inside the name control').toBeLessThanOrEqual(longParts.controlRight + 1);
    expect(longParts.ext!.left, 'the extension follows the stem').toBeGreaterThanOrEqual(longParts.stem!.right - 1);

    const noExtControl = panel.getByRole('button', { name: `File ${longNoExt}`, exact: true });
    const noExtParts = await nameParts(noExtControl);
    expect(noExtParts.ext, 'a name without an extension has no extension part').toBeNull();
    expect(noExtParts.stem?.text, 'the stem is the whole name').toBe(longNoExt);
    expect(noExtParts.stem!.overflowing && noExtParts.stem!.ellipsis, 'a long name without an extension gets an end ellipsis').toBe(true);

    // WO-r6 B1.1: the extension sits directly after the stem (no gap, justify or spreading),
    // whether the stem is cut or not. The stem fit lands a frame after layout (done-B1-r6 §4).
    await nextPaint(page);
    let truncatedWithExt = 0;
    for (const file of files) {
      const parts = await nameParts(panel.getByRole('button', { name: `File ${file.name}`, exact: true }));
      if (!parts.ext) continue;
      if (parts.stem!.overflowing) truncatedWithExt += 1;
      expect(Math.abs(parts.ext.left - parts.stem!.right), `${file.name}: the extension starts within 1px of the stem's end (stem right ${parts.stem!.right}, ext left ${parts.ext.left})`)
        .toBeLessThanOrEqual(1);
    }
    expect(truncatedWithExt, 'at least one cut name with an extension is checked').toBeGreaterThanOrEqual(1);

    // Names start on one shared line across a row of tiles.
    const rows = new Map<number, number[]>();
    for (const c of captions) {
      const key = [...rows.keys()].find((top) => Math.abs(top - c.tileTop) <= 2) ?? c.tileTop;
      rows.set(key, [...(rows.get(key) ?? []), c.nameTop]);
    }
    for (const tops of rows.values()) {
      expect(Math.max(...tops) - Math.min(...tops), 'tile names in a row share one line').toBeLessThanOrEqual(1);
    }

    await expectNoCspViolations(page, 'mcbrowser grid captions');
  });

  // ---------------------------------------------------------------- Round 5

  test.describe('editor scroll (B2.1: the view follows the caret only while the user works at it)', () => {
    const LINES = 600;
    const lineText = (n: number) => `key_${n} = "value ${n}"`;
    const longContent = Array.from({ length: LINES }, (_, i) => lineText(i + 1)).join('\n');

    /** Mount the Files v2 mocks plus a 600-line file behind "File atlas-cluster-policy.toml". */
    async function mountLongFile(page: Page, options: { conflictOnSave?: boolean } = {}) {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      const puts: string[] = [];
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => {
        if (route.request().method() === 'PUT') {
          puts.push(route.request().headers()['if-match'] ?? '');
          if (options.conflictOnSave) return json(route, { error: 'ETag mismatch' }, 412);
          return route.fulfill({
            status: 200,
            headers: { etag: '"sha256-v2"' },
            contentType: 'application/json',
            body: JSON.stringify({ success: true, etag: '"sha256-v2"', accounting_pending: false }),
          });
        }
        return route.fulfill({
          status: 200,
          headers: { etag: '"sha256-v1"' },
          contentType: 'application/json',
          body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content: longContent, etag: '"sha256-v1"' }),
        });
      });
      return { puts };
    }

    async function openLongFile(page: Page) {
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Code editor' });
      await expect(dialog).toBeVisible();
      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await expect(textarea).toHaveValue(longContent);
      // Let the open settle (first layout, highlighting) before measuring.
      await nextPaint(page);
      await page.waitForTimeout(300);
      await nextPaint(page);
      return { dialog, textarea };
    }

    test('a freshly opened 600-line file starts at line 1', async ({ page }) => {
      await mountLongFile(page);
      const { textarea } = await openLongFile(page);
      const view = await viewOf(textarea);
      expect(view.lines).toBe(LINES);
      expect(view.maxScrollTop, 'the file is taller than the view').toBeGreaterThan(20 * view.lineHeight);
      expect(view.scrollTop, 'scrollTop is 0').toBe(0);
      expect(lineFullyVisible(view, 1), 'line 1 is in view').toBe(true);
      await expectNoCspViolations(page, 'editor fresh open');
    });

    test('typing on the last line keeps the caret line fully visible', async ({ page }) => {
      await mountLongFile(page);
      const { textarea } = await openLongFile(page);
      await textarea.focus();
      await page.keyboard.press('Control+End');
      await settle(page);
      await page.keyboard.type('x');
      await page.keyboard.press('Enter');
      await page.keyboard.type('tail = 1');
      await settle(page);
      const view = await viewOf(textarea);
      expect(view.lines).toBe(LINES + 1);
      expect(view.caretLine).toBe(LINES + 1);
      expect(lineFullyVisible(view, LINES + 1), `the new last line is fully visible (scrollTop ${view.scrollTop}, max ${view.maxScrollTop})`).toBe(true);
      await expectNoCspViolations(page, 'editor typing at the end');
    });

    test('Ctrl+Z and Ctrl+Y keep line 100 in view with the caret at the edit (S1)', async ({ page }) => {
      await mountLongFile(page);
      const { textarea } = await openLongFile(page);
      await placeCaretOnLine(page, textarea, 100);

      await page.keyboard.type('Q');
      await settle(page);
      const typed = await viewOf(textarea);
      expect(typed.caretLine).toBe(100);
      expect(lineFullyVisible(typed, 100), 'line 100 in view after typing').toBe(true);
      await expect(textarea).not.toHaveValue(longContent);

      await page.keyboard.press('Control+z');
      await expect(textarea, 'Ctrl+Z undid the edit').toHaveValue(longContent);
      await settle(page);
      const undone = await viewOf(textarea);
      expect(lineFullyVisible(undone, 100), `line 100 stays in view after Ctrl+Z (scrollTop ${typed.scrollTop} → ${undone.scrollTop})`).toBe(true);
      expectNotAtEnd(undone, 'Ctrl+Z');
      expect(undone.caretLine, 'the caret is back at the edit after Ctrl+Z').toBe(100);

      await page.keyboard.press('Control+y');
      await expect(textarea, 'Ctrl+Y redid the edit').not.toHaveValue(longContent);
      await settle(page);
      const redone = await viewOf(textarea);
      expect(lineFullyVisible(redone, 100), `line 100 stays in view after Ctrl+Y (scrollTop ${undone.scrollTop} → ${redone.scrollTop})`).toBe(true);
      expectNotAtEnd(redone, 'Ctrl+Y');
      expect(redone.caretLine, 'the caret is at the edit after Ctrl+Y').toBe(100);
      expect(await textarea.evaluate((el) => (el as HTMLTextAreaElement).value.split('\n')[99]), 'line 100 has the redone character')
        .toContain('Q');

      await expectNoCspViolations(page, 'editor undo/redo');
    });

    test('Ctrl+A does not move the view (S2)', async ({ page }) => {
      await mountLongFile(page);
      const { textarea } = await openLongFile(page);
      await textarea.focus();
      await textarea.evaluate((el) => { (el as HTMLTextAreaElement).setSelectionRange(0, 0); el.scrollTop = 0; });
      await settle(page);

      await page.keyboard.press('Control+a');
      await settle(page);
      const atTop = await viewOf(textarea);
      expect(atTop.collapsed, 'Ctrl+A selected the text').toBe(false);
      expect(atTop.scrollTop, 'Ctrl+A at the top keeps scrollTop 0').toBe(0);

      // From the middle of the file, with the caret on line 1, select-all again.
      await textarea.evaluate((el) => { (el as HTMLTextAreaElement).setSelectionRange(0, 0); });
      await settle(page);
      const middle = middleFor(atTop, 300);
      await textarea.evaluate((el, top) => { el.scrollTop = top; }, middle);
      await settle(page);
      const before = await viewOf(textarea);
      expect(Math.abs(before.scrollTop - middle), 'scrolled to the middle').toBeLessThanOrEqual(1);
      await page.keyboard.press('Control+a');
      await settle(page);
      const after = await viewOf(textarea);
      expect(after.collapsed, 'Ctrl+A selected the text').toBe(false);
      expect(Math.abs(after.scrollTop - before.scrollTop), `Ctrl+A in the middle keeps the view (${before.scrollTop} → ${after.scrollTop})`).toBeLessThanOrEqual(1);

      await expectNoCspViolations(page, 'editor select all');
    });

    test('opening Find / Replace and Editor tools does not pull a scrolled reader back to the caret (S3)', async ({ page }) => {
      await mountLongFile(page);
      const { dialog, textarea } = await openLongFile(page);
      await textarea.focus();
      await textarea.evaluate((el) => { (el as HTMLTextAreaElement).setSelectionRange(0, 0); el.scrollTop = 0; });
      await settle(page);

      const scrollToMiddle = async () => {
        const view = await viewOf(textarea);
        const target = middleFor(view, 300);
        await textarea.evaluate((el, top) => { el.scrollTop = top; }, target);
        await settle(page);
        const moved = await viewOf(textarea);
        expect(Math.abs(moved.scrollTop - target), 'scrolled to the middle').toBeLessThanOrEqual(1);
        expect(lineFullyVisible(moved, 1), 'the caret row (line 1) is out of view').toBe(false);
        return moved;
      };

      const beforeFind = await scrollToMiddle();
      const findToggle = dialog.getByRole('button', { name: /^Find \/ replace$/i });
      await findToggle.click();
      await expect(dialog.getByLabel('Find', { exact: true })).toBeVisible();
      await settle(page);
      const afterFind = await viewOf(textarea);
      expect(Math.abs(afterFind.scrollTop - beforeFind.scrollTop), `Find / Replace keeps the view (${beforeFind.scrollTop} → ${afterFind.scrollTop})`).toBeLessThanOrEqual(1);
      expect(afterFind.caretLine, 'the caret did not move').toBe(1);

      const beforeTools = await scrollToMiddle();
      const toolsToggle = dialog.getByRole('button', { name: 'Editor tools', exact: true });
      await toolsToggle.click();
      await expect(toolsToggle).toHaveAttribute('aria-expanded', 'true');
      await settle(page);
      const afterTools = await viewOf(textarea);
      expect(Math.abs(afterTools.scrollTop - beforeTools.scrollTop), `Editor tools keeps the view (${beforeTools.scrollTop} → ${afterTools.scrollTop})`).toBeLessThanOrEqual(1);

      // Closing both strips is a layout change too; the reader still stays where they are.
      await toolsToggle.click();
      await expect(toolsToggle).toHaveAttribute('aria-expanded', 'false');
      await findToggle.click();
      await settle(page);
      const afterClose = await viewOf(textarea);
      expect(Math.abs(afterClose.scrollTop - afterTools.scrollTop), `closing the strips keeps the view (${afterTools.scrollTop} → ${afterClose.scrollTop})`).toBeLessThanOrEqual(1);

      await expectNoCspViolations(page, 'editor strips');
    });

    test('a conflict callout mounting keeps a visible caret row visible', async ({ page }) => {
      const { puts } = await mountLongFile(page, { conflictOnSave: true });
      const { dialog, textarea } = await openLongFile(page);
      await textarea.focus();
      const start = await viewOf(textarea);
      // Put the caret on the last fully visible row of a scrolled view, so a shorter
      // textarea would hide it unless the editor reveals it.
      const top = middleFor(start, 200);
      const lastVisible = Math.floor((top + start.clientHeight - start.paddingTop) / start.lineHeight);
      await textarea.evaluate((el, { line, scrollTop }) => {
        const ta = el as HTMLTextAreaElement;
        const offset = ta.value.split('\n').slice(0, line - 1).join('\n').length + 1;
        ta.setSelectionRange(offset, offset);
        ta.scrollTop = scrollTop;
      }, { line: lastVisible, scrollTop: top });
      await page.keyboard.press('End');
      await page.keyboard.type('!');
      await settle(page);
      const before = await viewOf(textarea);
      expect(before.caretLine).toBe(lastVisible);
      expect(lineFullyVisible(before, lastVisible), 'the caret row is visible before the conflict').toBe(true);

      await dialog.getByRole('button', { name: 'Save', exact: true }).click();
      await expect(dialog.getByRole('alert')).toContainText('Your draft is intact');
      expect(puts.length, 'the save was sent').toBeGreaterThanOrEqual(1);
      await settle(page);
      const after = await viewOf(textarea);
      expect(after.clientHeight, 'precondition: the callout takes room from the code view').toBeLessThan(before.clientHeight);
      expect(after.caretLine).toBe(lastVisible);
      expect(lineFullyVisible(after, lastVisible), `the caret row stays visible after the callout mounts (scrollTop ${before.scrollTop} → ${after.scrollTop}, height ${before.clientHeight} → ${after.clientHeight})`).toBe(true);

      await expectNoCspViolations(page, 'editor conflict callout');
    });

    // Sonnet r7 #4 (WO-r7 B2.5): with the caret at the end of the file, opening Find, closing it with
    // Escape, focusing the text and saving into a 412 cut the caret row in Chromium (r6: 12902 of 12925).
    test('typing at the end, then Find, Escape, focus and Ctrl+S with a 412 keeps the caret row fully visible (WO-r7 B2.5)', async ({ page }) => {
      const content = `${longContent}\n`;
      const lastRow = LINES + 1;
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      let puts = 0;
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => {
        if (route.request().method() === 'PUT') {
          puts += 1;
          return json(route, { error: 'ETag mismatch' }, 412);
        }
        return route.fulfill({
          status: 200,
          headers: { etag: '"sha256-v1"' },
          contentType: 'application/json',
          body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content, etag: '"sha256-v1"' }),
        });
      });
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Code editor' });
      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await expect(textarea).toHaveValue(content);
      await settle(page);

      await textarea.focus();
      await page.keyboard.press('Control+End');
      await page.keyboard.type('abc');
      await settle(page);
      const typed = await viewOf(textarea);
      expect(typed.caretLine, 'the caret is on the last row').toBe(lastRow);
      expect(lineFullyVisible(typed, lastRow), 'the caret row is visible after typing').toBe(true);

      await page.keyboard.press('Control+f');
      const find = dialog.getByLabel('Find', { exact: true });
      await expect(find, 'Ctrl+F opens Find').toBeVisible();
      await page.keyboard.press('Escape');
      await expect(find, 'Escape closes Find').toBeHidden();
      await expect(dialog, 'Escape closes Find, not the editor').toBeVisible();
      await textarea.focus();
      await settle(page);
      const before = await viewOf(textarea);
      expect(before.caretLine).toBe(lastRow);

      await page.keyboard.press('Control+s');
      await expect(dialog.getByRole('alert')).toContainText('Your draft is intact');
      expect(puts, 'the save was sent').toBe(1);
      await settle(page);
      const after = await viewOf(textarea);
      expect(after.clientHeight, 'precondition: the callout takes room from the code view').toBeLessThan(before.clientHeight);
      expect(after.caretLine).toBe(lastRow);
      expect(lineFullyVisible(after, lastRow), `the caret row is fully visible after the 412 (scrollTop ${after.scrollTop} of max ${after.maxScrollTop}, before ${before.scrollTop} of ${before.maxScrollTop})`).toBe(true);
      await expectNoCspViolations(page, 'editor Find + Escape + 412');
    });
  });

  test.describe('Audit events filter column (O8)', () => {
    const auditEvents = [
      { event_id: 'evt-9041', timestamp: '2026-12-04T09:48:00Z', user_id: 1, username: 'alex', trigger: 'file_saved', relative_path: 'Configs/cluster/atlas-cluster-policy.toml', destination_path: null, byte_delta: 412, status: 'completed', error_code: null, updated_at: '2026-12-04T09:48:00Z' },
      { event_id: 'evt-9037', timestamp: '2026-12-04T04:00:00Z', user_id: 4, username: 'sam', trigger: 'entry_deleted', relative_path: 'Secrets/cluster-ca.key', destination_path: null, byte_delta: 0, status: 'failed', error_code: 'POLICY_DENIED', updated_at: '2026-12-04T04:00:00Z' },
    ];
    const queueTasks = [
      { event_id: 'evt-9041', status: 'queued', enqueued_at: '2026-12-04T09:49:00Z', acknowledged_at: null, event: { trigger: 'file_saved', relative_path: 'Configs/cluster/atlas-cluster-policy.toml' } },
      { event_id: 'evt-9039', status: 'acknowledged', enqueued_at: '2026-12-04T08:00:00Z', acknowledged_at: '2026-12-04T08:05:00Z', event: { trigger: 'upload_completed', relative_path: 'Backups/atlas-snapshot-20261125.tar.zst' } },
    ];

    async function openAuditEvents(page: Page, tasks: unknown[]) {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/events\/settings(?:\?.*)?$/, (route) =>
        json(route, { enabled: true, queue_enabled: true }));
      await page.route(/\/api\/v1\/auth\/mcbrowser\/events\/queue(?:\?.*)?$/, (route) => json(route, { tasks }));
      await page.route(/\/api\/v1\/auth\/mcbrowser\/events(?:\?.*)?$/, (route) =>
        json(route, { events: auditEvents, truncated: false }));
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('tab', { name: 'Audit events', exact: true }).click();
      await expect(page.getByText('Secrets/cluster-ca.key').first()).toBeVisible();
      const events = page.locator('[data-ui="v2"].af-files .af-fx-events-panel').first();
      const queue = page.locator('[data-ui="v2"].af-files .af-fx-queue-panel').first();
      await expect(events).toBeVisible();
      await expect(queue).toBeVisible();
      return { events, queue };
    }

    /** Geometry of a panel, its control bar and (if any) its "Filter rows" field. */
    const barGeometry = (panel: ReturnType<Page['locator']>, barSelector: string) => panel.evaluate((el, sel) => {
      const rect = (node: Element) => {
        const r = node.getBoundingClientRect();
        return { left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width };
      };
      const bar = el.querySelector(`:scope > ${sel}`) ?? el.querySelector(sel);
      const search = el.querySelector('input[type="search"]');
      const controls = bar
        ? Array.from(bar.querySelectorAll('button, select, input, [role="switch"], label'))
          .filter((node) => node.getBoundingClientRect().width > 0)
          .map(rect)
        : [];
      const cs = getComputedStyle(el);
      return {
        panel: rect(el),
        contentRight: el.getBoundingClientRect().right - parseFloat(cs.borderRightWidth) - parseFloat(cs.paddingRight),
        bar: bar ? rect(bar) : null,
        search: search ? rect(search) : null,
        searchName: search?.getAttribute('aria-label') ?? '',
        controlsRight: controls.length ? Math.max(...controls.map((c) => c.right)) : null,
      };
    }, barSelector);

    test('with rows, "Filter rows" is at most 280px and sits at the right end of both bars', async ({ page }) => {
      const { events, queue } = await openAuditEvents(page, queueTasks);
      await expect(queue.getByText('evt-9039')).toBeVisible();

      for (const [label, panel, bar] of [
        ['Audit events', events, '.af-fx-events-filters'],
        ['Event delivery queue', queue, '.af-fx-q-head'],
      ] as const) {
        await expect(panel.getByRole('searchbox', { name: 'Filter rows' }), `${label}: one "Filter rows" field`).toHaveCount(1);
        // Stable hook set by the panel itself (O8), not the shared grid's internal DOM.
        await expect(panel, `${label}: panel marks its filter column`).toHaveAttribute('data-filter-column', 'true');
        const g = await barGeometry(panel, bar);
        expect(g.bar, `${label}: control bar present`).not.toBeNull();
        expect(g.search, `${label}: search present`).not.toBeNull();
        expect(g.search!.width, `${label}: "Filter rows" is at most 280px wide`).toBeLessThanOrEqual(280.5);
        // Same row as the bar: the field's middle lies inside the bar's vertical extent.
        const middle = (g.search!.top + g.search!.bottom) / 2;
        expect(middle, `${label}: "Filter rows" is on the bar's row`).toBeGreaterThanOrEqual(g.bar!.top - 1);
        expect(middle, `${label}: "Filter rows" is on the bar's row`).toBeLessThanOrEqual(g.bar!.bottom + 1);
        // Right end: right of every bar control and close to the panel's right edge.
        expect(g.search!.left, `${label}: "Filter rows" is right of the bar's controls`).toBeGreaterThanOrEqual((g.controlsRight ?? 0) - 1);
        expect(g.panel.right - g.search!.right, `${label}: "Filter rows" ends at the panel's right edge`).toBeLessThanOrEqual(24);
      }

      await expectNoCspViolations(page, 'audit filter column');
    });

    test('with an empty queue, the queue header reaches the panel\'s right edge', async ({ page }) => {
      const { events, queue } = await openAuditEvents(page, []);
      const emptyQueue = queue.locator('.af-fx-queue-empty');
      await expect(emptyQueue).toBeVisible();
      await expect(emptyQueue).toContainText('No events are waiting for delivery');
      await expect(emptyQueue.locator('svg')).toHaveCount(1);
      await expect(queue.locator('thead')).toHaveCount(0);
      await expect(queue.getByRole('searchbox'), 'no "Filter rows" without rows').toHaveCount(0);
      await expect(queue, 'an empty queue reserves no filter column').not.toHaveAttribute('data-filter-column', /.*/);

      const g = await barGeometry(queue, '.af-fx-q-head');
      expect(g.bar, 'queue header present').not.toBeNull();
      expect(g.bar!.right, `the header spans the panel (header right ${g.bar!.right}, panel content right ${g.contentRight})`)
        .toBeGreaterThanOrEqual(g.contentRight - 1);
      expect(g.panel.right - (g.controlsRight ?? 0), 'the switch and buttons reach the right edge').toBeLessThanOrEqual(24);

      // The audit bar keeps its filter while the queue is empty.
      await expect(events.getByRole('searchbox', { name: 'Filter rows' })).toHaveCount(1);
      const e = await barGeometry(events, '.af-fx-events-filters');
      expect(e.search!.width).toBeLessThanOrEqual(280.5);

      await expectNoCspViolations(page, 'audit empty queue');
    });
  });

  test('a same-path retry from "Couldn\'t load this folder" keeps focus on Refresh (O1)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });

    const configsEntries = [
      { name: 'cluster', path: 'Configs/cluster', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
      { name: 'wireguard-mesh.conf', path: 'Configs/wireguard-mesh.conf', kind: 'file', size: 2140, modified: '2026-12-03T10:11:00Z' },
    ];
    const failure = 'Configs listing timed out on the storage backend.';
    let configsReads = 0;
    let held = 0;
    const gate: { release: (() => void) | null } = { release: null };
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, async (route) => {
      const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
      if (folder !== 'Configs') return route.fallback();
      configsReads += 1;
      const attempt = configsReads;
      if (attempt >= 2) {
        held += 1;
        await new Promise<void>((resolve) => { gate.release = resolve; });
      }
      // 1st read and 1st retry fail; the 2nd retry succeeds.
      if (attempt <= 2) return json(route, { error: 'ENTRIES_UNAVAILABLE', message: failure }, 503);
      return json(route, { path: 'Configs', entries: configsEntries });
    });

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await panel.getByRole('button', { name: 'Directory Configs', exact: true }).click();
    const callout = panel.getByRole('alert').filter({ hasText: /Couldn[’']t load this folder/ });
    await expect(callout).toBeVisible();
    await expect(callout).toContainText(failure);
    const retry = callout.getByRole('button', { name: 'Refresh', exact: true });
    await expect(retry).toBeVisible();

    await retry.focus();
    await expect(retry).toBeFocused();
    await retry.evaluate((el) => { (el as HTMLElement & { __afKeep?: string }).__afKeep = 'retry'; });
    // While busy the button may carry another label (WO-r6 B1.3, "Retrying…"); follow the node itself.
    await retry.evaluate((el) => el.setAttribute('data-b5-retry', ''));
    const retryNode = callout.locator('[data-b5-retry]');
    const focusOnRetry = () => page.evaluate(() =>
      (document.activeElement as (HTMLElement & { __afKeep?: string }) | null)?.__afKeep === 'retry');
    const activeTag = () => page.evaluate(() => document.activeElement?.tagName.toLowerCase() ?? 'none');

    // 1st retry: held, then fails again.
    await page.keyboard.press('Enter');
    await expect.poll(() => held, { message: 'the 1st retry is held' }).toBe(1);
    for (let paint = 0; paint < 2; paint += 1) {
      await nextPaint(page);
      expect(await activeTag(), 'focus is not dropped to <body> while the retry is held').not.toBe('body');
      expect(await focusOnRetry(), 'focus stays on the same Refresh button while the retry is held').toBe(true);
      await expect(callout, 'the callout stays mounted while the retry is held').toBeVisible();
      await expect(retryNode.locator('xpath=ancestor-or-self::*[@aria-busy="true"]'), 'the callout reports aria-busy').not.toHaveCount(0);
    }
    gate.release!();
    gate.release = null;
    await expect.poll(() => configsReads).toBe(2);
    await expect(callout).toContainText(failure);
    await expect(retry.locator('xpath=ancestor-or-self::*[@aria-busy="true"]')).toHaveCount(0);
    await nextPaint(page);
    expect(await activeTag(), 'focus is not on <body> after the retry fails again').not.toBe('body');
    expect(await focusOnRetry(), 'focus is still on Refresh after the retry fails again').toBe(true);

    // 2nd retry: held, then succeeds; the rows replace the callout.
    await page.keyboard.press('Enter');
    await expect.poll(() => held, { message: 'the 2nd retry is held' }).toBe(2);
    await nextPaint(page);
    expect(await focusOnRetry(), 'focus stays on Refresh while the 2nd retry is held').toBe(true);
    gate.release!();
    await expect(panel.getByRole('button', { name: 'File wireguard-mesh.conf', exact: true })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'Directory cluster', exact: true })).toBeVisible();
    await expect(callout).toHaveCount(0);
    await nextPaint(page);
    expect(await activeTag(), 'focus is not dropped to <body> when the rows replace the callout').not.toBe('body');
    expect(
      await page.evaluate(() => Boolean(document.activeElement?.closest('[data-mcb-list-region]'))
        || document.activeElement?.hasAttribute('data-mcb-list-region') === true),
      'focus moves to the list region',
    ).toBe(true);

    await expectNoCspViolations(page, 'mcbrowser retry focus');
  });

  test('a same-path retry shows a busy, aria-disabled Refresh and announces a repeated failure again (O1, round 6)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });

    const configsEntries = [
      { name: 'cluster', path: 'Configs/cluster', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
      { name: 'wireguard-mesh.conf', path: 'Configs/wireguard-mesh.conf', kind: 'file', size: 2140, modified: '2026-12-03T10:11:00Z' },
    ];
    const failure = 'Configs listing timed out on the storage backend.';
    let configsReads = 0;
    let held = 0;
    const gate: { release: (() => void) | null } = { release: null };
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, async (route) => {
      const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
      if (folder !== 'Configs') return route.fallback();
      configsReads += 1;
      const attempt = configsReads;
      if (attempt >= 2) {
        held += 1;
        await new Promise<void>((resolve) => { gate.release = resolve; });
      }
      // 1st read and 1st retry fail with the same message; the 2nd retry succeeds.
      if (attempt <= 2) return json(route, { error: 'ENTRIES_UNAVAILABLE', message: failure }, 503);
      return json(route, { path: 'Configs', entries: configsEntries });
    });

    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await panel.getByRole('button', { name: 'Directory Configs', exact: true }).click();
    const callout = panel.getByRole('alert').filter({ hasText: /Couldn[’']t load this folder/ });
    await expect(callout).toContainText(failure);
    const retry = callout.getByRole('button', { name: 'Refresh', exact: true });
    await expect(retry).toBeVisible();
    await expect(retry, 'Refresh is not marked disabled at rest').not.toHaveAttribute('aria-disabled', 'true');
    await expect(retry, 'Refresh never uses the disabled attribute').toBeEnabled();
    await retry.focus();
    // Follow this node through its busy label ("Retrying…" is not "Refresh").
    await retry.evaluate((el) => el.setAttribute('data-b5-retry', ''));
    const node = callout.locator('[data-b5-retry]');
    const busyState = () => node.evaluate((el) => ({
      focused: document.activeElement === el,
      ariaDisabled: el.getAttribute('aria-disabled'),
      disabled: (el as HTMLButtonElement).disabled,
      text: (el.textContent ?? '').replace(/\s+/g, ' ').trim(),
      label: el.getAttribute('aria-label') ?? '',
      spinning: Array.from(el.querySelectorAll('*')).some((child) => /\bspin|\bbusy|\bretrying/i.test(child.getAttribute('class') ?? '')),
    }));
    const restText = (await busyState()).text;

    // Watch every alert and live region: a repeated failure must reach screen readers again,
    // either as a new text node in the alert or as a change in a polite live region.
    await page.evaluate((message) => {
      const w = window as unknown as { __afAnnounce: { armed: boolean; hits: string[] } };
      w.__afAnnounce = { armed: false, hits: [] };
      const live = '[role="alert"], [role="status"], [aria-live]:not([aria-live="off"])';
      const regionOf = (n: Node | null) => (n instanceof Element ? n : n?.parentElement ?? null)?.closest(live) ?? null;
      new MutationObserver((records) => {
        if (!w.__afAnnounce.armed) return;
        for (const record of records) {
          const region = regionOf(record.target);
          if (record.type === 'characterData') {
            if (region && (record.target.textContent ?? '').includes(message)) w.__afAnnounce.hits.push('text changed');
            continue;
          }
          for (const added of Array.from(record.addedNodes)) {
            if (!(added.textContent ?? '').includes(message)) continue;
            const inside = region ?? (added instanceof Element && (added.matches(live) || added.querySelector(live)) ? added : null);
            if (inside) w.__afAnnounce.hits.push(`node added (${(inside as Element).getAttribute('role') ?? (inside as Element).getAttribute('aria-live')})`);
          }
        }
      }).observe(document.body, { subtree: true, childList: true, characterData: true });
    }, failure);
    const hits = () => page.evaluate(() => (window as unknown as { __afAnnounce: { hits: string[] } }).__afAnnounce.hits);

    // 1st retry: held. Refresh keeps focus, shows its busy state and is aria-disabled.
    await page.keyboard.press('Enter');
    await expect.poll(() => held, { message: 'the 1st retry is held' }).toBe(1);
    await expect.poll(async () => (await busyState()).ariaDisabled, { message: 'Refresh is aria-disabled while the retry runs' }).toBe('true');
    for (let paint = 0; paint < 2; paint += 1) {
      await nextPaint(page);
      const state = await busyState();
      expect(state.focused, 'Refresh keeps focus while the retry runs').toBe(true);
      expect(state.ariaDisabled, 'Refresh stays aria-disabled while the retry runs').toBe('true');
      expect(state.disabled, 'Refresh is not `disabled` (that would drop focus)').toBe(false);
      expect(
        /Retrying/i.test(state.text) || /Retrying/i.test(state.label) || state.spinning,
        `Refresh shows a busy state (text "${state.text}", label "${state.label}", spinning icon ${state.spinning})`,
      ).toBe(true);
      expect(state.text === restText && !state.spinning, 'the busy Refresh differs from the resting one').toBe(false);
    }
    // B1's busy state (done-B1-r6 §4): the label and accessible name are "Retrying…", and the
    // same node carries data-busy="true".
    await expect(callout.getByRole('button', { name: 'Retrying…', exact: true }), 'the busy button is named "Retrying…"').toBeFocused();
    await expect(node).toHaveAttribute('data-busy', 'true');
    // Clicks and Enter are ignored while busy: no second request is started.
    await page.keyboard.press('Enter');
    await node.click({ force: true });
    await nextPaint(page);
    expect(configsReads, 'a busy Refresh starts no new request').toBe(2);
    expect(held).toBe(1);

    // The retry fails again with the same message: it is announced again.
    // Tag the alert's current failure text node so its replacement can be seen.
    await callout.evaluate((el, message) => {
      const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
      for (let n = walker.nextNode(); n; n = walker.nextNode()) {
        if ((n.textContent ?? '').includes(message)) { (window as unknown as { __afOldText?: Node }).__afOldText = n; break; }
      }
    }, failure);
    await page.evaluate(() => { (window as unknown as { __afAnnounce: { armed: boolean } }).__afAnnounce.armed = true; });
    gate.release!();
    gate.release = null;
    await expect(callout).toContainText(failure);
    await expect.poll(hits, { message: 'the repeated failure is announced again (alert text node replaced or live region changed)' }).not.toEqual([]);
    expect(
      await page.evaluate(() => {
        const old = (window as unknown as { __afOldText?: Node }).__afOldText;
        return Boolean(old) && !(old!.isConnected && old!.parentElement?.closest('[role="alert"]'));
      }),
      'the old failure text node left the alert (a new node carries the message)',
    ).toBe(true);
    await expect.poll(async () => (await busyState()).ariaDisabled, { message: 'Refresh is no longer aria-disabled after the failure' }).not.toBe('true');
    const rest = await busyState();
    expect(rest.focused, 'Refresh still has focus after the failure').toBe(true);
    expect(rest.text, 'Refresh shows its resting label again').toBe(restText);
    await expect(retry, 'the button is named "Refresh" again').toBeVisible();

    // A 2nd retry works again (the busy guard was released) and succeeds.
    await page.keyboard.press('Enter');
    await expect.poll(() => held, { message: 'the 2nd retry is held' }).toBe(2);
    gate.release!();
    await expect(panel.getByRole('button', { name: 'File wireguard-mesh.conf', exact: true })).toBeVisible();
    await expect(callout).toHaveCount(0);

    await expectNoCspViolations(page, 'mcbrowser retry feedback');
  });

  test('File Share disables "Copy URL" on share rows without a URL and says why (F1)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    // The share listing returns no URL; only a share created in this session has one.
    await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
      json(route, {
        shares: [
          {
            id: SHARE_UUID,
            path: 'Documents/runbook-peer-failover.md',
            name: 'runbook-peer-failover.md',
            is_directory: false,
            password_required: true,
            expires_at: new Date(Date.now() + 12 * 3600_000).toISOString(),
            allow_download: true,
            created_at: '2026-12-01T10:00:00Z',
            url: '/share?token=AfRunbook74c2ExampleToken0123456789ABCDEFGH',
          },
          {
            id: 'shr-atlas-02',
            path: 'Media/Stills',
            name: 'Stills',
            is_directory: true,
            password_required: false,
            expires_at: null,
            allow_download: true,
            created_at: '2026-11-28T10:00:00Z',
            url: null,
          },
        ],
      }),
    );
    await page.goto('/?tab=fileshare');
    await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
    const withUrl = page.locator('tr').filter({ hasText: 'Documents/runbook-peer-failover.md' }).first();
    const withoutUrl = page.locator('tr').filter({ hasText: 'Media/Stills' }).first();
    await expect(withUrl).toBeVisible();
    await expect(withoutUrl).toBeVisible();

    await expect(withUrl.getByRole('button', { name: 'Copy URL', exact: true })).toBeEnabled();
    const copy = withoutUrl.getByRole('button', { name: 'Copy URL', exact: true });
    await expect(copy).toBeDisabled();
    await expect(copy).toHaveAttribute('title', 'Share URLs are only shown when the share is created');

    await expectNoCspViolations(page, 'fileshare copy url without url');
  });

  // ---------------------------------------------------------------- Round 6

  test.describe('editor line endings and history (S1–S4: CRLF files, stored selections, Replace all)', () => {
    const lineText = (n: number) => `key_${n} = "value ${n}"`;
    /** `count` numbered lines, each ended with `eol` (so the textarea shows `count + 1` rows). */
    const numbered = (count: number, eol: '\n' | '\r\n') =>
      Array.from({ length: count }, (_, i) => lineText(i + 1)).join(eol) + eol;
    /** What a textarea reports for `text`: every CRLF (and lone CR) becomes LF. */
    const asLf = (text: string) => text.replace(/\r\n?/g, '\n');
    /** UTF-16 offset of `line` (1-based), column `column`, in LF text. */
    const offsetOf = (lfText: string, line: number, column = 0) =>
      lfText.split('\n').slice(0, line - 1).reduce((sum, row) => sum + row.length + 1, 0) + column;

    /**
     * Serve `content` byte for byte (real `\r\n` when the file has them) behind
     * "File atlas-cluster-policy.toml", and keep every PUT body. Clipboard writes and reads go to
     * `window.__afClip`, so toolbar Cut and Paste work without a permission prompt in both engines.
     * With a list, read n gets `content[n]` (the last one repeats): a server-side change for Reload.
     */
    async function mountEditorFile(page: Page, content: string | string[]) {
      const versions = Array.isArray(content) ? content : [content];
      let reads = 0;
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      await page.addInitScript(() => {
        const w = window as unknown as { __afClip: string };
        w.__afClip = '';
        if (typeof Clipboard !== 'undefined') {
          Clipboard.prototype.writeText = async function writeText(text: string) { w.__afClip = String(text); };
          Clipboard.prototype.readText = async function readText() { return w.__afClip; };
        }
      });
      const putBodies: string[] = [];
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => {
        if (route.request().method() === 'PUT') {
          const body = route.request().postDataJSON() as { content?: string };
          putBodies.push(String(body?.content ?? ''));
          return route.fulfill({
            status: 200,
            headers: { etag: '"sha256-v2"' },
            contentType: 'application/json',
            body: JSON.stringify({ success: true, etag: '"sha256-v2"', accounting_pending: false }),
          });
        }
        // JSON keeps "\r\n" as an escaped pair, so the client decodes real CR LF bytes.
        const index = Math.min(reads, versions.length - 1);
        reads += 1;
        const etag = index === 0 ? '"sha256-v1"' : `"sha256-v1-r${index}"`;
        return route.fulfill({
          status: 200,
          headers: { etag },
          contentType: 'application/json',
          body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content: versions[index], etag }),
        });
      });
      return { putBodies };
    }

    async function openEditorFile(page: Page, content: string) {
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Code editor' });
      await expect(dialog).toBeVisible();
      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await expect(textarea).toHaveValue(asLf(content));
      await nextPaint(page);
      await page.waitForTimeout(300);
      await nextPaint(page);
      // The header chip and Save show whether the draft differs from the file.
      const chip = dialog.getByRole('status').filter({ hasText: /^(Saved|Unsaved changes)$/ });
      const save = dialog.getByRole('button', { name: 'Save', exact: true });
      return { dialog, textarea, chip, save };
    }

    const selectionOf = (textarea: ReturnType<Page['locator']>) => textarea.evaluate((el) => {
      const ta = el as HTMLTextAreaElement;
      return { start: ta.selectionStart, end: ta.selectionEnd };
    });

    test('a CRLF file: Ctrl+Z and Ctrl+Y on line 100 keep line 100 in view with the caret on the edit line (S1)', async ({ page }) => {
      const content = numbered(600, '\r\n');
      const lf = asLf(content);
      await mountEditorFile(page, content);
      const { textarea } = await openEditorFile(page, content);
      await placeCaretOnLine(page, textarea, 100);
      const before = await selectionOf(textarea);
      expect(before.start, 'precondition: the caret is at column 1 of line 100').toBe(offsetOf(lf, 100, 1));

      await page.keyboard.type('Q');
      await settle(page);
      const typed = await viewOf(textarea);
      expect(typed.caretLine).toBe(100);
      expect(lineFullyVisible(typed, 100), 'line 100 in view after typing').toBe(true);

      await page.keyboard.press('Control+z');
      await expect(textarea, 'Ctrl+Z undid the edit').toHaveValue(lf);
      await settle(page);
      const undone = await viewOf(textarea);
      expect(lineFullyVisible(undone, 100), `line 100 stays in view after Ctrl+Z (scrollTop ${typed.scrollTop} → ${undone.scrollTop})`).toBe(true);
      expectNotAtEnd(undone, 'Ctrl+Z');
      expect(undone.caretLine, 'the caret is on the edit line after Ctrl+Z').toBe(100);
      expect(await selectionOf(textarea), 'Ctrl+Z restores the selection from before the edit').toEqual(before);

      await page.keyboard.press('Control+y');
      await expect(textarea, 'Ctrl+Y redid the edit').not.toHaveValue(lf);
      await settle(page);
      const redone = await viewOf(textarea);
      expect(lineFullyVisible(redone, 100), `line 100 stays in view after Ctrl+Y (scrollTop ${undone.scrollTop} → ${redone.scrollTop})`).toBe(true);
      expectNotAtEnd(redone, 'Ctrl+Y');
      expect(redone.caretLine, 'the caret is on the edit line after Ctrl+Y').toBe(100);
      expect(await selectionOf(textarea), 'Ctrl+Y restores the selection from after the edit')
        .toEqual({ start: before.start + 1, end: before.start + 1 });
      expect(await textarea.evaluate((el) => (el as HTMLTextAreaElement).value.split('\n')[99]), 'line 100 has the redone character')
        .toBe(`kQ${lineText(100).slice(1)}`);

      await expectNoCspViolations(page, 'editor CRLF undo/redo');
    });

    test('a 2000-line CRLF file: ArrowDown from line 1500 and Ctrl+End keep the caret visible (S1)', async ({ page }) => {
      const content = numbered(2000, '\r\n');
      await mountEditorFile(page, content);
      const { textarea } = await openEditorFile(page, content);
      const placed = await placeCaretOnLine(page, textarea, 1500);

      // Make line 1500 the last fully visible row, so ArrowDown needs the view to follow by one row.
      const bottomTop = Math.ceil(placed.paddingTop + 1500 * placed.lineHeight - placed.clientHeight);
      await textarea.evaluate((el, top) => { el.scrollTop = top; }, bottomTop);
      await settle(page);
      const atBottom = await viewOf(textarea);
      expect(atBottom.caretLine).toBe(1500);
      expect(lineFullyVisible(atBottom, 1500), 'precondition: line 1500 is the last visible row').toBe(true);
      expect(lineFullyVisible(atBottom, 1501), 'precondition: line 1501 is below the view').toBe(false);

      await page.keyboard.press('ArrowDown');
      await settle(page);
      const down = await viewOf(textarea);
      expect(down.caretLine, 'ArrowDown moved to line 1501').toBe(1501);
      expect(lineFullyVisible(down, 1501), `the caret row is visible after ArrowDown (scrollTop ${atBottom.scrollTop} → ${down.scrollTop})`).toBe(true);
      expect(Math.abs(down.scrollTop - atBottom.scrollTop), 'ArrowDown does not jump the view').toBeLessThan(down.clientHeight);

      await page.keyboard.press('Control+End');
      await settle(page);
      const end = await viewOf(textarea);
      expect(end.caretLine, 'Ctrl+End moved to the last row').toBe(end.lines);
      expect(end.lines).toBe(2001);
      expect(lineFullyVisible(end, end.lines), `the caret row is visible after Ctrl+End (scrollTop ${end.scrollTop}, max ${end.maxScrollTop})`).toBe(true);

      await expectNoCspViolations(page, 'editor CRLF navigation');
    });

    test('an unedited CRLF file is not dirty, the footer shows the caret line, and toolbar Cut on line 300 removes exactly the selection (S1, S4)', async ({ page }) => {
      const content = numbered(600, '\r\n');
      const lf = asLf(content);
      await mountEditorFile(page, content);
      const { dialog, textarea, chip, save } = await openEditorFile(page, content);
      await expect(chip, 'an unedited CRLF file is not dirty').toHaveText('Saved');
      await expect(save, 'Save stays disabled for an unedited CRLF file').toBeDisabled();

      const toolsToggle = dialog.getByRole('button', { name: 'Editor tools', exact: true });
      await toolsToggle.click();
      await expect(toolsToggle).toHaveAttribute('aria-expanded', 'true');

      const footer = dialog.locator('.af-fx-ed-foot');
      await placeCaretOnLine(page, textarea, 300);
      await expect(footer, 'the footer shows the caret\'s real line').toContainText(/\bLine 300, col 2\b/i);

      // Select `value 300` with the keyboard: End, past the closing quote, then 9 characters left.
      await page.keyboard.press('End');
      await page.keyboard.press('ArrowLeft');
      for (let i = 0; i < 9; i += 1) await page.keyboard.press('Shift+ArrowLeft');
      await settle(page);
      const selected = await selectionOf(textarea);
      const selectionStart = offsetOf(lf, 300, lineText(300).indexOf('value 300'));
      expect(selected, 'precondition: "value 300" on line 300 is selected').toEqual({ start: selectionStart, end: selectionStart + 9 });
      await expect(footer, 'the footer follows the selection on line 300').toContainText(/\bLine 300, col 12\b/i);
      await expect(chip, 'selecting does not make the file dirty').toHaveText('Saved');

      await dialog.getByRole('button', { name: 'Cut', exact: true }).click();
      const expected = lf.slice(0, selectionStart) + lf.slice(selectionStart + 9);
      await expect(textarea, 'Cut removed exactly "value 300" from line 300').toHaveValue(expected);
      expect(await page.evaluate(() => (window as unknown as { __afClip: string }).__afClip), 'the clipboard got the cut text').toBe('value 300');
      await expect(chip, 'the cut makes the file dirty').toHaveText('Unsaved changes');
      await settle(page);
      const after = await viewOf(textarea);
      expect(await selectionOf(textarea), 'the caret is where the cut text was').toEqual({ start: selectionStart, end: selectionStart });
      expect(lineFullyVisible(after, 300), 'line 300 stays in view after Cut').toBe(true);
      await expect(footer, 'the footer shows line 300 after Cut').toContainText(/\bLine 300, col 12\b/i);

      await expectNoCspViolations(page, 'editor CRLF cut');
    });

    for (const ending of ['CRLF', 'LF'] as const) {
      test(`saving an edited ${ending} file sends ${ending} on every line`, async ({ page }) => {
        const eol = ending === 'CRLF' ? '\r\n' : '\n';
        const content = numbered(600, eol);
        const { putBodies } = await mountEditorFile(page, content);
        const { dialog, textarea, chip, save } = await openEditorFile(page, content);
        await expect(chip).toHaveText('Saved');
        await placeCaretOnLine(page, textarea, 100);
        await page.keyboard.type('Q');
        await page.keyboard.press('Enter');
        await page.keyboard.type('added = 1');
        await expect(chip).toHaveText('Unsaved changes');
        await expect(save).toBeEnabled();
        await save.click();
        await expect.poll(() => putBodies.length, { message: 'the save was sent' }).toBe(1);
        await expect(chip, 'the file is saved').toHaveText('Saved');

        const rows = Array.from({ length: 600 }, (_, i) => lineText(i + 1));
        rows.splice(99, 1, `kQ`, `added = 1${lineText(100).slice(1)}`);
        const expected = rows.join(eol) + eol;
        const sent = putBodies[0];
        if (ending === 'CRLF') {
          expect(sent.match(/(?<!\r)\n/g)?.length ?? 0, 'no line ends in a bare LF').toBe(0);
          expect(sent.match(/\r\n/g)?.length ?? 0, 'every line, including the new one, ends in CRLF').toBe(601);
        } else {
          expect(sent.includes('\r'), 'an LF file is saved without CR').toBe(false);
        }
        expect(sent === expected, `the saved ${ending} text is the edited file (${sent.length} vs ${expected.length} UTF-16 units)`).toBe(true);
        await expect(dialog.getByLabel('Editor text', { exact: true })).toHaveValue(asLf(expected));
      });
    }

    test('repeated lines: Enter at the end of line 100, then Ctrl+Z and Ctrl+Y, keep the caret on the edit and the view still (S2)', async ({ page }) => {
      // 99 text lines, then 500 blank lines (line 100 is the first blank one), then "end".
      const content = [...Array.from({ length: 99 }, (_, i) => `a${i + 1}`), ...Array<string>(500).fill(''), 'end'].join('\n');
      await mountEditorFile(page, content);
      const { textarea } = await openEditorFile(page, content);
      await textarea.focus();
      const start = await viewOf(textarea);
      // Caret at the end of line 99 with line 100 in the middle, then ArrowDown to the end of (blank) line 100.
      await textarea.evaluate((el, { offset, scrollTop }) => {
        const ta = el as HTMLTextAreaElement;
        ta.setSelectionRange(offset, offset);
        ta.scrollTop = scrollTop;
      }, { offset: offsetOf(content, 99, 'a99'.length), scrollTop: middleFor(start, 100) });
      await page.keyboard.press('ArrowDown');
      await settle(page);
      const placed = await viewOf(textarea);
      const at = await selectionOf(textarea);
      expect(placed.caretLine, 'precondition: the caret is on line 100').toBe(100);
      expect(at, 'precondition: the caret is at the end of line 100').toEqual({ start: offsetOf(content, 100), end: offsetOf(content, 100) });
      expect(lineFullyVisible(placed, 100), 'precondition: line 100 is in view').toBe(true);

      await page.keyboard.press('Enter');
      await settle(page);
      const entered = await viewOf(textarea);
      expect(entered.caretLine).toBe(101);
      expect(entered.lines).toBe(placed.lines + 1);

      await page.keyboard.press('Control+z');
      await expect(textarea, 'Ctrl+Z undid the Enter').toHaveValue(content);
      await settle(page);
      const undone = await viewOf(textarea);
      expect(undone.caretLine, `the caret is back on line 100 after Ctrl+Z (not line ${undone.caretLine})`).toBe(100);
      expect(await selectionOf(textarea), 'Ctrl+Z restores the selection from before the Enter').toEqual(at);
      expect(Math.abs(undone.scrollTop - entered.scrollTop), `Ctrl+Z does not move the view (scrollTop ${entered.scrollTop} → ${undone.scrollTop})`).toBeLessThanOrEqual(1);

      await page.keyboard.press('Control+y');
      await expect(textarea, 'Ctrl+Y redid the Enter').not.toHaveValue(content);
      await settle(page);
      const redone = await viewOf(textarea);
      expect(redone.caretLine, `the caret is on line 101 after Ctrl+Y (not line ${redone.caretLine})`).toBe(101);
      expect(await selectionOf(textarea), 'Ctrl+Y restores the selection from after the Enter').toEqual({ start: at.start + 1, end: at.start + 1 });
      expect(Math.abs(redone.scrollTop - entered.scrollTop), `Ctrl+Y does not move the view (scrollTop ${entered.scrollTop} → ${redone.scrollTop})`).toBeLessThanOrEqual(1);

      await expectNoCspViolations(page, 'editor repeated-line undo');
    });

    test('after Replace all, typing inserts at the earlier caret position, not at the end of the file (O2)', async ({ page }) => {
      const content = numbered(600, '\n');
      await mountEditorFile(page, content);
      const { dialog, textarea } = await openEditorFile(page, content);
      await placeCaretOnLine(page, textarea, 100);
      const caret = await selectionOf(textarea);
      const before = await viewOf(textarea);

      await dialog.getByRole('button', { name: /^Find \/ replace$/i }).click();
      await dialog.getByLabel('Find', { exact: true }).fill('value');
      await dialog.getByLabel('Replace', { exact: true }).fill('VALUE');
      await dialog.getByRole('button', { name: 'Replace all', exact: true }).click();
      // Same-length replacement: the caret offset still points at column 1 of line 100.
      const replaced = content.replaceAll('value', 'VALUE');
      await expect(textarea, 'Replace all replaced every match').toHaveValue(replaced);
      await settle(page);
      const afterReplace = await viewOf(textarea);
      expect(await selectionOf(textarea), 'Replace all keeps the selection').toEqual(caret);
      expect(Math.abs(afterReplace.scrollTop - before.scrollTop), `Replace all keeps the view (${before.scrollTop} → ${afterReplace.scrollTop})`).toBeLessThanOrEqual(1);

      // Back to the text (no click, which would move the caret) and type.
      await textarea.focus();
      await page.keyboard.type('Z');
      const lines = (await textarea.inputValue()).split('\n');
      expect(lines[99], 'the typed character landed at the earlier caret on line 100').toBe(`kZ${lineText(100).replace('value', 'VALUE').slice(1)}`);
      expect(lines.slice(-2), 'nothing was typed at the end of the file').toEqual([lineText(600).replace('value', 'VALUE'), '']);
      await settle(page);
      const typed = await viewOf(textarea);
      expect(lineFullyVisible(typed, 100), 'line 100 stays in view while typing').toBe(true);

      await expectNoCspViolations(page, 'editor replace all');
    });

    // ------------------------------------------------------------------ Round 7 (WO-r7 B5.1)
    test.describe('round 7: LF paste, caret on a character boundary, fresh history after Reload, saved size', () => {
      const pasteFile = (eol: '\n' | '\r\n') => ['alpha=1', 'bravo=2', 'charlie=3', 'delta=4', ''].join(eol);
      const clipOf = (page: Page) => page.evaluate(() => (window as unknown as { __afClip: string }).__afClip);
      const setClip = (page: Page, text: string) =>
        page.evaluate((value) => { (window as unknown as { __afClip: string }).__afClip = value; }, text);
      const showText = (text: string) => JSON.stringify(text);
      /** Both halves of a surrogate pair are present, in order, everywhere in `text`. */
      const hasLoneSurrogate = (text: string) => /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/.test(text);

      async function openTools(dialog: ReturnType<Page['locator']>) {
        const toolsToggle = dialog.getByRole('button', { name: 'Editor tools', exact: true });
        await toolsToggle.click();
        await expect(toolsToggle).toHaveAttribute('aria-expanded', 'true');
      }

      /** Caret at the start of `line` (1-based), placed with the keyboard. */
      async function caretToLineStart(page: Page, textarea: ReturnType<Page['locator']>, line: number) {
        await textarea.focus();
        await page.keyboard.press('Control+Home');
        for (let i = 1; i < line; i += 1) await page.keyboard.press('ArrowDown');
        await settle(page);
      }

      // S1: toolbar Paste with a Windows clipboard. The textarea itself always reports LF, so the
      // stored text shows in the caret, the history entry, a following Cut and the saved bytes.
      for (const ending of ['CRLF', 'LF'] as const) {
        test(`toolbar Paste of a CRLF clipboard into a ${ending} file stores LF text: caret after the paste, undo/redo, then an exact Cut and Save (S1)`, async ({ page }) => {
          const eol = ending === 'CRLF' ? '\r\n' : '\n';
          const content = pasteFile(eol);
          const lf = asLf(content);
          const clipboard = 'x=1\r\ny=2\r\nz=3\r\n';
          const pastedLf = 'x=1\ny=2\nz=3\n';
          const { putBodies } = await mountEditorFile(page, content);
          const { dialog, textarea, chip, save } = await openEditorFile(page, content);
          await openTools(dialog);
          const footer = dialog.locator('.af-fx-ed-foot');

          await caretToLineStart(page, textarea, 2);
          const at = offsetOf(lf, 2);
          expect(await selectionOf(textarea), 'precondition: the caret is at the start of line 2').toEqual({ start: at, end: at });

          await setClip(page, clipboard);
          await dialog.getByRole('button', { name: 'Paste', exact: true }).click();
          const pasted = lf.slice(0, at) + pastedLf + lf.slice(at);
          await expect(textarea, 'the pasted text is in the editor as LF').toHaveValue(pasted);
          await expect(chip, 'the paste makes the file dirty').toHaveText('Unsaved changes');
          await settle(page);
          const afterPaste = at + pastedLf.length;
          // Soft, so a run against an old bundle also reports what the following Cut and Save do.
          expect.soft(await selectionOf(textarea), `the caret is right after the pasted text (offset ${afterPaste} = ${at} + ${pastedLf.length} LF characters)`)
            .toEqual({ start: afterPaste, end: afterPaste });
          await expect.soft(footer, 'the footer shows the caret at the start of line 5 ("bravo=2")').toContainText(/\bLine 5, col 1\b/i);

          // The history entry holds the LF text and the LF caret.
          await textarea.focus();
          await page.keyboard.press('Control+z');
          await expect(textarea, 'Ctrl+Z removes the paste').toHaveValue(lf);
          await settle(page);
          expect.soft(await selectionOf(textarea), 'Ctrl+Z puts the caret back at the paste point').toEqual({ start: at, end: at });
          await page.keyboard.press('Control+y');
          await expect(textarea, 'Ctrl+Y puts the LF paste back').toHaveValue(pasted);
          await settle(page);
          expect.soft(await selectionOf(textarea), 'Ctrl+Y puts the caret right after the pasted text').toEqual({ start: afterPaste, end: afterPaste });

          // Select "charlie=3" (line 6) with the keyboard and cut it with the toolbar.
          await caretToLineStart(page, textarea, 6);
          await page.keyboard.press('Shift+End');
          await settle(page);
          const cutAt = offsetOf(pasted, 6);
          expect(await selectionOf(textarea), 'precondition: "charlie=3" on line 6 is selected').toEqual({ start: cutAt, end: cutAt + 'charlie=3'.length });
          await dialog.getByRole('button', { name: 'Cut', exact: true }).click();
          const cut = pasted.slice(0, cutAt) + pasted.slice(cutAt + 'charlie=3'.length);
          await expect.poll(() => clipOf(page), { message: 'the clipboard got exactly the selected text' }).toBe('charlie=3');
          await expect(textarea, 'Cut removed exactly "charlie=3"').toHaveValue(cut);
          await settle(page);
          expect(await selectionOf(textarea), 'the caret is where the cut text was').toEqual({ start: cutAt, end: cutAt });

          await expect(save).toBeEnabled();
          await save.click();
          await expect.poll(() => putBodies.length, { message: 'the save was sent' }).toBe(1);
          const expected = cut.replace(/\n/g, eol);
          const sent = putBodies[0];
          expect(sent.includes('\r\r'), `no doubled CR in the saved ${ending} text: ${showText(sent)}`).toBe(false);
          if (ending === 'CRLF') {
            expect(sent.match(/(?<!\r)\n/g)?.length ?? 0, `no line of the CRLF file ends in a bare LF: ${showText(sent)}`).toBe(0);
          } else {
            expect(sent.includes('\r'), `the LF file is saved without CR: ${showText(sent)}`).toBe(false);
          }
          expect(sent, 'the saved text is the edited file in its own line ending').toBe(expected);
          await expect(chip, 'the file is saved').toHaveText('Saved');

          await expectNoCspViolations(page, `editor CRLF-clipboard paste (${ending} file)`);
        });
      }

      test('toolbar Paste of a lone-CR clipboard (old Mac) stores LF text with the caret after it, and Save sends pure LF (S1, S4)', async ({ page }) => {
        const content = pasteFile('\n');
        const { putBodies } = await mountEditorFile(page, content);
        const { dialog, textarea, save } = await openEditorFile(page, content);
        await openTools(dialog);
        await caretToLineStart(page, textarea, 2);
        const at = offsetOf(content, 2);
        await setClip(page, 'x=1\ry=2\r');
        await dialog.getByRole('button', { name: 'Paste', exact: true }).click();
        const pasted = content.slice(0, at) + 'x=1\ny=2\n' + content.slice(at);
        await expect(textarea, 'each lone CR became LF').toHaveValue(pasted);
        await settle(page);
        expect.soft(await selectionOf(textarea), 'the caret is right after the pasted text').toEqual({ start: at + 8, end: at + 8 });
        await save.click();
        await expect.poll(() => putBodies.length, { message: 'the save was sent' }).toBe(1);
        expect(putBodies[0], 'the LF file is saved as pure LF').toBe(pasted);
      });

      // O1: the line and column restore after Reload and Replace all snaps to a character boundary
      // (the last one at or before the column), so the next keystroke cannot split a surrogate pair.
      for (const [label, wide] of [['an emoji', '😀'], ['a CJK Extension B character', '𠀀']] as const) {
        test(`Reload: ${label} across the restored column keeps the caret before it, and typing then saving keeps it intact (O1)`, async ({ page }) => {
          const v1 = 'abcdef\nline2\n';
          const v2 = `ab${wide}cd\nline2\n`;
          const { putBodies } = await mountEditorFile(page, [v1, v2]);
          const { dialog, textarea, chip, save } = await openEditorFile(page, v1);
          // Caret after "abc" (line 1, column 3), placed with the keyboard. The file is unedited,
          // so Reload reads the server version without asking.
          await caretToLineStart(page, textarea, 1);
          for (let i = 0; i < 3; i += 1) await page.keyboard.press('ArrowRight');
          await settle(page);
          expect(await selectionOf(textarea), 'precondition: the caret is at line 1, column 3').toEqual({ start: 3, end: 3 });

          await dialog.getByRole('button', { name: 'Reload file', exact: true }).first().click();
          await expect(textarea, 'Reload shows the server version').toHaveValue(v2);
          await expect(chip).toHaveText('Saved');
          await settle(page);
          const restored = await selectionOf(textarea);

          await textarea.focus();
          await page.keyboard.type('X');
          await expect(chip).toHaveText('Unsaved changes');
          await save.click();
          await expect.poll(() => putBodies.length, { message: 'the save was sent' }).toBe(1);
          const sent = putBodies[0];
          expect(sent.includes('�'), `the saved text has no U+FFFD: ${showText(sent)}`).toBe(false);
          expect(hasLoneSurrogate(sent), `the saved text has no lone surrogate: ${showText(sent)}`).toBe(false);
          expect(sent.includes(wide), `the saved text keeps ${label} intact: ${showText(sent)}`).toBe(true);
          expect(sent, 'X was typed at the boundary before the wide character').toBe(`abX${wide}cd\nline2\n`);
          expect(restored, 'Reload put the caret on the last boundary at or before column 3 (offset 2, not inside the pair)').toEqual({ start: 2, end: 2 });
        });

        test(`Replace all: ${label} across the restored column keeps the caret before it, and typing then saving keeps it intact (O1)`, async ({ page }) => {
          const content = 'a:)b\nline2\n';
          const { putBodies } = await mountEditorFile(page, content);
          const { dialog, textarea, save } = await openEditorFile(page, content);
          await caretToLineStart(page, textarea, 1);
          for (let i = 0; i < 2; i += 1) await page.keyboard.press('ArrowRight');
          await settle(page);
          expect(await selectionOf(textarea), 'precondition: the caret is at line 1, column 2').toEqual({ start: 2, end: 2 });

          await dialog.getByRole('button', { name: /^Find \/ replace$/i }).click();
          await dialog.getByLabel('Find', { exact: true }).fill(':)');
          await dialog.getByLabel('Replace', { exact: true }).fill(wide);
          await dialog.getByRole('button', { name: 'Replace all', exact: true }).click();
          const replaced = `a${wide}b\nline2\n`;
          await expect(textarea, 'Replace all replaced the match').toHaveValue(replaced);
          await settle(page);
          const restored = await selectionOf(textarea);

          // Back to the text without a click (a click would move the caret), then type and save.
          await textarea.focus();
          await page.keyboard.type('X');
          await save.click();
          await expect.poll(() => putBodies.length, { message: 'the save was sent' }).toBe(1);
          const sent = putBodies[0];
          expect(sent.includes('�'), `the saved text has no U+FFFD: ${showText(sent)}`).toBe(false);
          expect(hasLoneSurrogate(sent), `the saved text has no lone surrogate: ${showText(sent)}`).toBe(false);
          expect(sent.includes(wide), `the saved text keeps ${label} intact: ${showText(sent)}`).toBe(true);
          expect(sent, 'X was typed at the boundary before the wide character').toBe(`aX${wide}b\nline2\n`);
          expect(restored, 'Replace all put the caret on the last boundary at or before column 2 (offset 1, not inside the pair)').toEqual({ start: 1, end: 1 });
        });
      }

      // S3: "Reload file" (new text from the server) starts a fresh history.
      test('after Reload, Ctrl+Z and Ctrl+Y do not bring back text from before the reload, and the next edit can be undone (S3)', async ({ page }) => {
        const v1 = 'alpha = 1\nbravo = 2\n';
        const v2 = 'alpha = 1\nbravo = 2\ncharlie = 3\n';
        await mountEditorFile(page, [v1, v2]);
        const { dialog, textarea, chip, save } = await openEditorFile(page, v1);

        // Two edits, one undone: the undo stack holds "Q" and the redo stack holds "W".
        await caretToLineStart(page, textarea, 1);
        await page.keyboard.type('QW');
        await expect(textarea).toHaveValue(`QW${v1}`);
        await page.keyboard.press('Control+z');
        await expect(textarea, 'precondition: Ctrl+Z undid "W"').toHaveValue(`Q${v1}`);
        await expect(chip).toHaveText('Unsaved changes');

        // The draft is dirty, so Reload asks first.
        await dialog.getByRole('button', { name: 'Reload file', exact: true }).first().click();
        const confirm = page.getByRole('dialog', { name: 'Reload server content?' });
        await expect(confirm).toBeVisible();
        await confirm.getByRole('button', { name: 'Confirm', exact: true }).click();
        await expect(textarea, 'Reload shows the server version').toHaveValue(v2);
        await expect(chip).toHaveText('Saved');
        await openTools(dialog);
        await expect(dialog.getByRole('button', { name: 'Undo', exact: true }), 'toolbar Undo is off after Reload').toBeDisabled();
        await expect(dialog.getByRole('button', { name: 'Redo', exact: true }), 'toolbar Redo is off after Reload').toBeDisabled();

        await textarea.focus();
        await page.keyboard.press('Control+z');
        await settle(page);
        await expect(textarea, 'Ctrl+Z after Reload does not bring back the pre-reload draft').toHaveValue(v2);
        await page.keyboard.press('Control+y');
        await settle(page);
        await expect(textarea, 'Ctrl+Y after Reload does not bring back the pre-reload redo step').toHaveValue(v2);
        await page.keyboard.press('Control+Shift+z');
        await settle(page);
        await expect(textarea, 'Ctrl+Shift+Z after Reload does nothing either').toHaveValue(v2);
        await expect(chip, 'the chip stays "Saved"').toHaveText('Saved');
        await expect(save, 'Save stays disabled').toBeDisabled();

        // History still works for edits made after the reload.
        await page.keyboard.type('Z');
        await expect(textarea).not.toHaveValue(v2);
        await expect(chip).toHaveText('Unsaved changes');
        await page.keyboard.press('Control+z');
        await expect(textarea, 'Ctrl+Z undoes an edit made after the reload').toHaveValue(v2);
        await expect(chip).toHaveText('Saved');
      });

      // O3: the footer size counts the bytes that will be saved.
      test('the footer shows the saved size: a 13,584-byte CRLF file is "13.3 KiB", the same text as LF shows its LF size (O3)', async ({ page }) => {
        const target = 13_584;
        const rows: string[] = [];
        let bytes = 0;
        for (let n = 1; bytes + lineText(n).length + 2 <= target - 4; n += 1) {
          rows.push(lineText(n));
          bytes += lineText(n).length + 2;
        }
        rows.push('#'.repeat(target - bytes - 2));
        const crlf = rows.join('\r\n') + '\r\n';
        expect(crlf.length, 'precondition: the ASCII CRLF file is 13,584 bytes').toBe(target);
        const lfBytes = target - rows.length;
        const lfLabel = `${(lfBytes / 1024).toFixed(1)} KiB`;
        expect(lfLabel, 'precondition: the LF byte count would show a different size').not.toBe('13.3 KiB');

        await mountEditorFile(page, [crlf, asLf(crlf)]);
        const { dialog, textarea, chip } = await openEditorFile(page, crlf);
        const meta = dialog.locator('.af-fx-ed-foot .af-fx-ed-foot-meta');
        await expect(meta, `the footer shows the CRLF file's saved size (13,584 bytes), not its LF size (${lfLabel})`).toContainText(/\b13\.3 KiB\b/);

        // The same text with LF endings (Reload to an LF server version) shows its own LF size.
        await dialog.getByRole('button', { name: 'Reload file', exact: true }).first().click();
        await expect(textarea).toHaveValue(asLf(crlf));
        await expect(chip).toHaveText('Saved');
        await expect(meta, `the LF file shows its LF size (${lfBytes} bytes)`).toContainText(new RegExp(`\\b${lfLabel.replace('.', '\\.')}\\b`));
      });

      // P2 (WO-r7 B2.8): the mono path line is always there, "/" + name for a root file.
      // P1, T5 (WO-r7 B2.7): the phone header keeps the file-type icon; a long name still truncates
      // and the close button stays in view.
      test('the editor header always shows the path line ("/" + name in the root) and the phone header keeps its file icon (P1, P2, T5)', async ({ page }) => {
        const content = 'alpha = 1\n';
        await mountEditorFile(page, content);
        const { dialog } = await openEditorFile(page, content);
        const head = dialog.locator('.af-fx-ed-head');
        const pathLine = head.locator('.af-fx-ed-path');
        await expect(pathLine, 'a root file has a path line').toBeVisible();
        await expect(pathLine, 'the root file\'s path line is "/" plus its name').toHaveText('/atlas-cluster-policy.toml');
        await expect(head.getByRole('heading', { level: 2 }), 'the title is still the file name').toHaveText('atlas-cluster-policy.toml');
      });

      test('phone (390px): the editor header shows the file-type icon, truncates a long name and keeps the close button in view (P1, T5)', async ({ page }) => {
        const longName = 'atlas-snapshot-20261125-cluster-wide-full-backup-manifest-notes.toml';
        const content = 'alpha = 1\n';
        await mountEditorFile(page, content);
        await page.setViewportSize({ width: 390, height: 844 });
        await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
          json(route, {
            path: '',
            entries: [{ name: longName, path: longName, kind: 'file', size: 10, modified: '2026-12-03T10:11:00Z' }],
          }),
        );
        await page.goto('/?tab=mcbrowser');
        await page.getByRole('button', { name: `File ${longName}`, exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Code editor' });
        await expect(dialog.getByLabel('Editor text', { exact: true })).toHaveValue(content);
        await settle(page);
        const head = dialog.locator('.af-fx-ed-head');
        const layout = await head.evaluate((el) => {
          const icon = el.querySelector(':scope > svg');
          const iconBox = icon?.getBoundingClientRect();
          const title = el.querySelector('h2') as HTMLElement;
          const titleBox = title.getBoundingClientRect();
          return {
            icon: iconBox ? { width: iconBox.width, height: iconBox.height, right: iconBox.right, display: getComputedStyle(icon!).display } : null,
            titleLeft: titleBox.left,
            // Round 9 (WO-r9 B2.1): the cut is inside the stem (h2 > .af-fx-ed-stem + .af-fx-ed-ext),
            // so the box that overflows with an ellipsis may be the stem rather than the h2.
            titleCut: [title, ...Array.from(title.querySelectorAll<HTMLElement>('*'))]
              .some((node) => node.scrollWidth > node.clientWidth + 1 && getComputedStyle(node).textOverflow === 'ellipsis'),
          };
        });
        expect(layout.icon, 'the header has a file-type icon').not.toBeNull();
        expect(layout.icon!.display, 'the icon is shown').not.toBe('none');
        expect(layout.icon!.width, 'the icon is drawn (about 16px)').toBeGreaterThanOrEqual(12);
        expect(layout.icon!.height, 'the icon is drawn (about 16px)').toBeGreaterThanOrEqual(12);
        expect(layout.icon!.right, 'the icon sits before the file name').toBeLessThanOrEqual(layout.titleLeft + 1);
        expect(layout.titleCut, 'the long name is cut with an ellipsis').toBe(true);
        await expect(head.locator('h2 .af-fx-ed-ext'), 'the name keeps its extension (WO-r9 B2.1)').toHaveText('.toml');
        await expect(head.locator('h2 .af-fx-ed-ext')).toBeVisible();
        await expect(head.locator('.af-fx-ed-path'), 'the path line is shown on the phone too').toHaveText(`/${longName}`);
        const close = head.getByRole('button', { name: 'Close dialog', exact: true });
        await expect(close).toBeVisible();
        const closeBox = await close.boundingBox();
        expect(closeBox!.x + closeBox!.width, 'the close button is inside the 390px viewport').toBeLessThanOrEqual(390);
        await expectNoHorizontalOverflow(page, 'phone editor header');
      });
    });
  });

  // ------------------------------------------------------------------ Round 7 (WO-r7 B5.1, O4)
  // The round-6 box check (extension left = stem right) also passes on r5, whose hole sat inside the
  // stem box after the glyph-level "…". This measures the hole itself, as B1's probe does: the
  // characters drawn before the "…" (DOM Range rects, so search <mark>s count in their own font)
  // plus one "…" in the stem's font must fill the stem box to within 1px.
  for (const theme of ['dark', 'light'] as const) {
    test(`grid captions: a cut stem's box ends within 1px of its drawn characters plus one "…" at 1920, 1500 and 1280 in ${theme} mode (O4)`, async ({ page }) => {
      await page.setViewportSize({ width: 1920, height: 900 });
      await mountFilesV2Mocks(page, { theme });
      const files = [
        'atlas-snapshot-20261125-cluster-wide-full-backup-manifest.tar.zst',
        'atlas-cluster-policy-production-overrides.toml',
        'runbook-peer-failover-procedure.md',
        'storage-audit-2026-11.csv',
        'nginx-ingress.conf',
        'backup-manifest.json',
        'cluster-wide-maintenance-window-notes-README',
        'x.md',
      ];
      await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
        json(route, {
          path: '',
          entries: files.map((name) => ({ name, path: name, kind: 'file', size: 1234, modified: '2026-12-03T23:11:00Z' })),
        }),
      );
      await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
        json(route, { view: 'grid', sort: 'name', direction: 'asc', editor_theme: 'dracula', locale: 'en' }),
      );
      await page.goto('/?tab=mcbrowser');
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });
      await expect(panel.locator('.af-mcb-grid')).toBeVisible();
      await expect(panel.locator('.af-mcb-tile')).toHaveCount(files.length);
      await page.evaluate(() => document.fonts.ready.then(() => undefined));

      const measure = () => page.evaluate(() => Array.from(document.querySelectorAll('.af-mcb-tile')).map((tile) => {
        const stem = tile.querySelector('.af-mcb-tile-stem') as HTMLElement;
        const ext = tile.querySelector('.af-mcb-tile-ext');
        const stemBox = stem.getBoundingClientRect();
        // Width of one "…" in the stem's own font.
        const probe = document.createElement('span');
        probe.textContent = '…';
        stem.appendChild(probe);
        const ellipsis = probe.getBoundingClientRect().width;
        probe.remove();
        // Character stops through every text node of the stem (search <mark>s included).
        const stops: [Text, number][] = [];
        const walk = (node: Node) => {
          for (const child of Array.from(node.childNodes)) {
            if (child.nodeType === Node.TEXT_NODE) {
              let offset = 0;
              for (const ch of (child as Text).data) { offset += ch.length; stops.push([child as Text, offset]); }
            } else if (child.nodeType === Node.ELEMENT_NODE) {
              walk(child);
            }
          }
        };
        walk(stem);
        const range = document.createRange();
        const widthOf = (count: number) => {
          if (!count) return 0;
          range.setStart(stem, 0);
          range.setEnd(stops[count - 1][0], stops[count - 1][1]);
          return range.getBoundingClientRect().right - stemBox.left;
        };
        const full = widthOf(stops.length);
        const truncated = full > stemBox.width + 0.01;
        let drawn = stops.length;
        let leftover = 0;
        if (truncated) {
          // The characters the browser draws before its "…": as many as fit with one "…".
          drawn = 0;
          while (drawn < stops.length && widthOf(drawn + 1) + ellipsis <= stemBox.width + 0.001) drawn += 1;
          leftover = stemBox.width - (widthOf(drawn) + ellipsis);
        }
        return {
          name: (tile.querySelector('[title]') as HTMLElement | null)?.title ?? stem.textContent ?? '',
          shown: `${(stem.textContent ?? '').slice(0, drawn)}${truncated ? '…' : ''}${ext?.textContent ?? ''}`,
          truncated,
          hasExt: Boolean(ext),
          stemWidth: Math.round(stemBox.width * 100) / 100,
          drawnWidth: Math.round((stemBox.width - leftover) * 100) / 100,
          leftover: Math.round(leftover * 100) / 100,
        };
      }));

      for (const width of [1920, 1500, 1280]) {
        await page.setViewportSize({ width, height: 900 });
        // The fit lands a frame after layout or a resize (done-B1-r6 §4).
        await settle(page);
        await nextPaint(page);
        const tiles = await measure();
        const cut = tiles.filter((tile) => tile.truncated && tile.hasExt);
        expect(cut.length, `${width}px: at least one cut name with an extension is measured`).toBeGreaterThanOrEqual(1);
        for (const tile of cut) {
          expect(tile.leftover, `${width}px ${theme}: "${tile.shown}" (${tile.name}): the stem box (${tile.stemWidth}px) ends within 1px of the drawn characters plus "…" (${tile.drawnWidth}px)`)
            .toBeLessThanOrEqual(1);
        }
      }

      await expectNoCspViolations(page, `mcbrowser grid caption gap (${theme})`);
    });
  }

  // WO-r7 B1.1 allows fitting only tiles near the viewport, if a tile that scrolls into view is
  // fitted before or in the frame it first paints. Jump to the end of a 400-file grid and measure
  // the tiles in view one frame later.
  test('grid captions: tiles that scroll into view in a 400-file grid are fitted by the next frame (O4, WO-r7 B1.1)', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const names = Array.from({ length: 400 }, (_, i) => `atlas-cluster-policy-production-overrides-${String(i).padStart(3, '0')}.toml`);
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
      json(route, {
        path: '',
        entries: names.map((name) => ({ name, path: name, kind: 'file', size: 1234, modified: '2026-12-03T23:11:00Z' })),
      }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
      json(route, { view: 'grid', sort: 'name', direction: 'asc', editor_theme: 'dracula', locale: 'en' }),
    );
    await page.goto('/?tab=mcbrowser');
    const panel = page.getByRole('tabpanel', { name: 'Workspace' });
    await expect(panel.locator('.af-mcb-tile')).toHaveCount(names.length, { timeout: 30_000 });
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
    await settle(page);

    // Scroll the last tile into view, then measure in the next animation frame.
    const tiles = await page.evaluate(() => new Promise<{ name: string; leftover: number; cut: boolean }[]>((resolve) => {
      const all = Array.from(document.querySelectorAll('.af-mcb-tile'));
      all[all.length - 1].scrollIntoView({ block: 'end' });
      requestAnimationFrame(() => {
        const inView = all.filter((tile) => {
          const box = tile.getBoundingClientRect();
          return box.top >= 0 && box.bottom <= window.innerHeight;
        });
        resolve(inView.map((tile) => {
          const stem = tile.querySelector('.af-mcb-tile-stem') as HTMLElement;
          const stemBox = stem.getBoundingClientRect();
          const probe = document.createElement('span');
          probe.textContent = '…';
          stem.appendChild(probe);
          const ellipsis = probe.getBoundingClientRect().width;
          probe.remove();
          const text = stem.firstChild as Text;
          const range = document.createRange();
          const widthOf = (count: number) => {
            if (!count) return 0;
            range.setStart(text, 0);
            range.setEnd(text, count);
            return range.getBoundingClientRect().right - stemBox.left;
          };
          const cut = widthOf(text.data.length) > stemBox.width + 0.01;
          let drawn = text.data.length;
          if (cut) {
            drawn = 0;
            while (drawn < text.data.length && widthOf(drawn + 1) + ellipsis <= stemBox.width + 0.001) drawn += 1;
          }
          return {
            name: (tile.querySelector('[title]') as HTMLElement | null)?.title ?? text.data,
            cut,
            leftover: cut ? Math.round((stemBox.width - (widthOf(drawn) + ellipsis)) * 100) / 100 : 0,
          };
        }));
      });
    }));
    const cut = tiles.filter((tile) => tile.cut);
    expect(cut.length, 'precondition: cut names are in view after the jump').toBeGreaterThanOrEqual(4);
    expect(tiles.some((tile) => tile.name === names[names.length - 1]), 'precondition: the last tile is in view').toBe(true);
    for (const tile of cut) {
      expect(tile.leftover, `${tile.name}: fitted in the first frame after scrolling into view (leftover ${tile.leftover}px)`).toBeLessThanOrEqual(1);
    }
  });

  // ------------------------------------------------------------------ Round 8 (WO-r8 B5.1, S1, S2, O1)
  // The caption fitter follows the grid element, not the data: a grid that mounts for any reason is
  // fitted in the frame it first paints, and a taller viewport refits the tiles now on screen.
  test.describe('round 8: the caption fitter follows the grid element (S1, S2, O1)', () => {
    for (const subtab of ['Audit events', 'Storage policy'] as const) {
      test(`grid view: "${subtab}" → "Workspace" re-creates the grid, and every cut caption on screen is fitted one frame later (S1)`, async ({ page }) => {
        const { names } = await mountCaptionGrid(page);
        const panel = await openCaptionGrid(page, names.length);
        await expectCaptionsOnScreenFitted(page, 'first mount');
        expect(await tagGrid(page), 'precondition: the grid is on screen').toBe(true);

        await page.getByRole('tab', { name: subtab, exact: true }).click();
        await expect(page.getByRole('tab', { name: subtab, exact: true })).toHaveAttribute('aria-selected', 'true');
        await expect(page.locator('.af-mcb-grid'), `precondition: "${subtab}" unmounts the grid`).toHaveCount(0);

        await page.getByRole('tab', { name: 'Workspace', exact: true }).click();
        await expect(panel.locator('.af-mcb-tile')).toHaveCount(names.length);
        expect(await gridIsTagged(page), 'precondition: the grid is a new element').toBe(false);
        await expectCaptionsOnScreenFitted(page, `after "${subtab}" → "Workspace"`);
        await expectNoCspViolations(page, `grid caption fit after the ${subtab} round trip`);
      });
    }

    test('grid view: a failed Refresh, then a retry that returns the same rows, fits every cut caption on screen one frame later (S1)', async ({ page }) => {
      const failRoot = { on: false };
      const { names, rootReads } = await mountCaptionGrid(page, { failRoot });
      const panel = await openCaptionGrid(page, names.length);
      await expectCaptionsOnScreenFitted(page, 'first mount');
      expect(await tagGrid(page), 'precondition: the grid is on screen').toBe(true);

      failRoot.on = true;
      const readsBefore = rootReads();
      await panel.getByRole('button', { name: 'Refresh', exact: true }).evaluate((el) => (el as HTMLButtonElement).click());
      const callout = panel.getByRole('alert').filter({ hasText: /Couldn[’']t load this folder/ });
      await expect(callout).toBeVisible();
      expect(rootReads(), 'the refresh read the folder again').toBeGreaterThan(readsBefore);
      await expect(panel.locator('.af-mcb-grid'), 'precondition: the error replaces the grid').toHaveCount(0);

      failRoot.on = false;
      await callout.getByRole('button', { name: 'Refresh', exact: true }).click();
      await expect(panel.locator('.af-mcb-tile')).toHaveCount(names.length);
      await expect(callout).toHaveCount(0);
      expect(await gridIsTagged(page), 'precondition: the grid is a new element').toBe(false);
      await expectCaptionsOnScreenFitted(page, 'after the same-rows retry');
      await expectNoCspViolations(page, 'grid caption fit after an error and a retry');
    });

    test('grid view: growing only the window height (1440×320 → 1440×1600, no scroll) fits the cut captions now on screen one frame later (S2, O1)', async ({ page }) => {
      const { names } = await mountCaptionGrid(page, { height: 320 });
      await openCaptionGrid(page, names.length);
      // At 320px high the page header and the folder tools fill most of the view: few or no tiles show.
      // The stems that are more than one short viewport below it now (outside round 7's near zone).
      const farBelow = await page.evaluate(() => Array.from(document.querySelectorAll('.af-mcb-tile-stem'))
        .filter((stem) => stem.getBoundingClientRect().top >= 2 * window.innerHeight)
        .map((stem) => (stem.closest('.af-mcb-tile')?.querySelector('[title]') as HTMLElement | null)?.title ?? ''));
      const scrollBefore = await page.evaluate(() => [window.scrollY, document.querySelector('#main-content')?.scrollTop ?? 0]);

      await page.setViewportSize({ width: 1440, height: 1600 });
      await page.waitForFunction(() => window.innerHeight === 1600);
      const cut = await expectCaptionsOnScreenFitted(page, 'after growing to 1440×1600');
      expect(cut.filter((caption) => farBelow.includes(caption.name)).length,
        'precondition: cut captions that were more than one short viewport below are now on screen').toBeGreaterThanOrEqual(4);
      expect(await page.evaluate(() => [window.scrollY, document.querySelector('#main-content')?.scrollTop ?? 0]),
        'precondition: nothing scrolled').toEqual(scrollBefore);
    });
  });

  // WO-r8 B5.2: after grid → List and a forced GC, the old grid and its tiles can be collected.
  test('grid → List releases the old grid element after a forced GC (S3, Chromium)', async ({ page, browserName }) => {
    test.skip(browserName !== 'chromium', 'Forced GC goes through the Chromium DevTools protocol.');
    const { names } = await mountCaptionGrid(page, { count: 300 });
    const panel = await openCaptionGrid(page, names.length);
    await page.evaluate(() => {
      (window as unknown as { __afOldGrid?: WeakRef<Element> }).__afOldGrid = new WeakRef(document.querySelector('.af-mcb-grid')!);
    });
    await panel.getByRole('button', { name: 'Folder tools', exact: true }).click();
    await panel.getByRole('button', { name: 'List', exact: true }).click();
    await expect(panel.locator('.af-mcb-tile')).toHaveCount(0);
    await expect(panel.getByRole('button', { name: `File ${names[0]}`, exact: true })).toBeVisible();
    await settle(page);
    const cdp = await page.context().newCDPSession(page);
    const oldGridAlive = async () => {
      for (let pass = 0; pass < 3; pass += 1) {
        await cdp.send('HeapProfiler.collectGarbage');
        await nextPaint(page);
      }
      return page.evaluate(() => {
        const grid = (window as unknown as { __afOldGrid: WeakRef<Element> }).__afOldGrid.deref();
        return grid ? { alive: true, connected: grid.isConnected, tiles: grid.querySelectorAll('.af-mcb-tile').length } : { alive: false };
      });
    };
    await expect.poll(oldGridAlive, { message: 'the detached grid (and its tiles) is collected', timeout: 15_000, intervals: [500, 1000] })
      .toEqual({ alive: false });
    await cdp.detach();
  });

  // WO-r9 B5.1 (code-opus #1, code-sonnet #1): nothing tab-lifetime holds Workspace DOM. While
  // "Audit events" or "Storage policy" is open, the hidden Workspace body, its grid and every tile
  // can be collected; back on "Workspace" the new grid's captions are fitted (round 8's check).
  for (const subtab of ['Audit events', 'Storage policy'] as const) {
    test(`grid view → "${subtab}" releases the Workspace body and the grid after a forced GC; "Workspace" comes back fitted (WO-r9, Chromium)`, async ({ page, browserName }) => {
      test.skip(browserName !== 'chromium', 'Forced GC goes through the Chromium DevTools protocol.');
      const { names } = await mountCaptionGrid(page, { count: 300 });
      const panel = await openCaptionGrid(page, names.length);
      const held = await page.evaluate(() => {
        const grid = document.querySelector('.af-mcb-grid');
        const body = document.querySelector('.af-mcb-body');
        (window as unknown as { __afHidden?: WeakRef<Element>[] }).__afHidden = [grid, body]
          .filter((node): node is Element => Boolean(node))
          .map((node) => new WeakRef(node));
        return { grid: Boolean(grid), body: Boolean(body), bodyHoldsGrid: Boolean(grid && body?.contains(grid)) };
      });
      expect(held, 'precondition: the grid is on screen inside .af-mcb-body').toEqual({ grid: true, body: true, bodyHoldsGrid: true });

      const tab = page.getByRole('tab', { name: subtab, exact: true });
      await tab.click();
      await expect(tab).toHaveAttribute('aria-selected', 'true');
      await expect(page.locator('.af-mcb-grid'), `precondition: "${subtab}" unmounts the grid`).toHaveCount(0);
      await expect(page.locator('.af-mcb-body'), `precondition: "${subtab}" unmounts the Workspace body`).toHaveCount(0);
      await settle(page);

      const cdp = await page.context().newCDPSession(page);
      const hiddenAlive = async () => {
        for (let pass = 0; pass < 3; pass += 1) {
          await cdp.send('HeapProfiler.collectGarbage');
          await nextPaint(page);
        }
        return page.evaluate(() => (window as unknown as { __afHidden: WeakRef<Element>[] }).__afHidden.map((ref) => {
          const node = ref.deref();
          return node ? { alive: true, connected: node.isConnected, tiles: node.querySelectorAll('.af-mcb-tile').length } : { alive: false };
        }));
      };
      await expect.poll(hiddenAlive, {
        message: `while "${subtab}" is open, the old grid and .af-mcb-body (and the tiles) are collected`,
        timeout: 15_000,
        intervals: [500, 1000],
      }).toEqual([{ alive: false }, { alive: false }]);
      await cdp.detach();

      await page.getByRole('tab', { name: 'Workspace', exact: true }).click();
      await expect(panel.locator('.af-mcb-tile')).toHaveCount(names.length);
      await expectCaptionsOnScreenFitted(page, `after "${subtab}" → "Workspace"`);
      await expectNoCspViolations(page, `Workspace released while ${subtab} is open`);
    });
  }

  // ------------------------------------------------------------------ Round 8 (WO-r8 B5.1, P1, F2, O3, T7)
  // One path notation in both headers: the path from the workspace root with a leading "/", for
  // every file. The media preview header has the editor header's name-and-path block.
  test.describe('round 8: header path lines (P1, F2, O3, T7)', () => {
    const TINY_PNG = Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
      'base64',
    );
    const LONG_STILL = 'atlas-cluster-wide-maintenance-window-storage-rebalance-dashboard-capture-2026-11-25-final-review-copy-for-operators.png';
    // Long enough to be cut in the 1920px editor header too.
    const LONG_TOML = 'atlas-cluster-policy-production-overrides-eu-west-2-maintenance-window-storage-rebalance-final-review-'
      + 'with-operator-sign-off-and-rollback-plan-for-the-december-change-freeze.toml';
    const folders: Record<string, { name: string; path: string; kind: string; size: number; modified: string }[]> = {
      Configs: [{ name: 'cluster', path: 'Configs/cluster', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' }],
      'Configs/cluster': [
        { name: 'atlas-cluster-policy.toml', path: 'Configs/cluster/atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
        // Round 9: a long name in a sub-folder (the editor header keeps the extension).
        { name: LONG_TOML, path: `Configs/cluster/${LONG_TOML}`, kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
      ],
      Media: [{ name: 'Stills', path: 'Media/Stills', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' }],
      'Media/Stills': [
        { name: 'still-0412.png', path: 'Media/Stills/still-0412.png', kind: 'file', size: 2048, modified: '2026-12-03T10:11:00Z' },
        { name: LONG_STILL, path: `Media/Stills/${LONG_STILL}`, kind: 'file', size: 2048, modified: '2026-12-03T10:11:00Z' },
      ],
    };

    /** The Files v2 mocks plus sub-folders, a text file in Configs/cluster and images for the media preview. */
    async function mountHeaderFiles(page: Page, width = 1440) {
      await page.setViewportSize({ width, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) => {
        const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
        if (folder === '') {
          return json(route, {
            path: '',
            entries: [
              { name: 'Configs', path: 'Configs', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
              { name: 'Media', path: 'Media', kind: 'directory', size: 0, modified: '2026-12-02T14:00:00Z' },
              { name: 'atlas-cluster-policy.toml', path: 'atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
              { name: 'cover.png', path: 'cover.png', kind: 'file', size: 2048, modified: '2026-12-03T10:11:00Z' },
            ],
          });
        }
        return json(route, { path: folder, entries: folders[folder] ?? [] });
      });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => {
        const path = new URL(route.request().url()).searchParams.get('path') ?? '';
        return route.fulfill({
          status: 200,
          headers: { etag: '"sha256-v1"' },
          contentType: 'application/json',
          body: JSON.stringify({ path, content: 'alpha = 1\n', etag: '"sha256-v1"' }),
        });
      });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/preview\/(thumb|big)\?/, (route) =>
        route.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG }));
      await page.route(/\/api\/v1\/auth\/mcbrowser\/media-info\?/, (route) => {
        const path = new URL(route.request().url()).searchParams.get('path') ?? '';
        return json(route, {
          path,
          name: path.split('/').pop(),
          kind: 'file',
          content_type: 'image/png',
          size: 2048,
          modified: '2026-12-03T10:11:00Z',
          resolution: { width: 640, height: 480 },
          subtitles: [],
        });
      });
    }

    async function openFolder(page: Page, ...names: string[]) {
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });
      for (const name of names) {
        await panel.getByRole('button', { name: `Directory ${name}`, exact: true }).click();
      }
      return panel;
    }

    /** The path line's text and the styles both headers must share. */
    const pathLineOf = (dialog: ReturnType<Page['locator']>) => dialog.locator('.af-fx-ed-head .af-fx-ed-path').evaluate((el) => {
      const cs = getComputedStyle(el);
      const title = el.closest('.af-fx-ed-head')!.querySelector('h2')!;
      return {
        text: el.textContent,
        top: el.getBoundingClientRect().top,
        titleBottom: title.getBoundingClientRect().bottom,
        style: {
          fontFamily: cs.fontFamily,
          fontSize: cs.fontSize,
          fontWeight: cs.fontWeight,
          color: cs.color,
          whiteSpace: cs.whiteSpace,
          textOverflow: cs.textOverflow,
          overflowX: cs.overflowX,
        },
      };
    });

    test('the editor header path line has a leading "/" for a sub-folder file: /Configs/cluster/atlas-cluster-policy.toml (O3, T7)', async ({ page }) => {
      await mountHeaderFiles(page);
      await page.goto('/?tab=mcbrowser');
      const panel = await openFolder(page, 'Configs', 'cluster');
      await panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Code editor' });
      await expect(dialog.getByLabel('Editor text', { exact: true })).toHaveValue('alpha = 1\n');
      const head = dialog.locator('.af-fx-ed-head');
      await expect(head.getByRole('heading', { level: 2 }), 'the title is the file name').toHaveText('atlas-cluster-policy.toml');
      await expect(head.locator('.af-fx-ed-path'), 'the path from the workspace root, with a leading "/"')
        .toHaveText('/Configs/cluster/atlas-cluster-policy.toml');
      await expectNoCspViolations(page, 'editor header sub-folder path');
    });

    test('the media preview header shows the editor header\'s path line: "/cover.png" in the root, "/Media/Stills/still-0412.png" in a sub-folder (P1, F2, O3, T7)', async ({ page }) => {
      await mountHeaderFiles(page);
      await page.goto('/?tab=mcbrowser');
      const panel = page.getByRole('tabpanel', { name: 'Workspace' });

      // The editor's path-line styles, for comparison.
      await panel.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const editor = page.getByRole('dialog', { name: 'Code editor' });
      await expect(editor.getByLabel('Editor text', { exact: true })).toHaveValue('alpha = 1\n');
      const editorLine = await pathLineOf(editor);
      expect(editorLine.text).toBe('/atlas-cluster-policy.toml');
      await editor.getByRole('button', { name: 'Close dialog', exact: true }).click();
      await expect(editor).toHaveCount(0);

      const preview = page.getByRole('dialog', { name: 'Media preview', exact: true });
      const cases: [string[], string, string][] = [
        [[], 'cover.png', '/cover.png'],
        [['Media', 'Stills'], 'still-0412.png', '/Media/Stills/still-0412.png'],
      ];
      for (const [path, name, expected] of cases) {
        await openFolder(page, ...path);
        await panel.getByRole('button', { name: `File ${name}`, exact: true }).click();
        await expect(page.getByTestId('media-preview-metadata')).toContainText('640×480');
        const head = preview.locator('.af-fx-ed-head');
        await expect(head.getByRole('heading', { level: 2 }), `${expected}: the title is the file name`).toHaveText(name);
        await expect(head.locator('.af-fx-ed-path'), `${expected}: the preview header shows the path line`).toBeVisible();
        await expect(head.locator('.af-fx-ed-path'), `${expected}: the path from the workspace root, with a leading "/"`).toHaveText(expected);
        const line = await pathLineOf(preview);
        expect(line.top, `${expected}: the path line sits under the name`).toBeGreaterThanOrEqual(line.titleBottom - 1);
        expect(line.style, `${expected}: the path line has the editor header's styles`).toEqual(editorLine.style);
        await preview.getByRole('button', { name: 'Close dialog', exact: true }).click();
        await expect(preview).toHaveCount(0);
      }
      await expectNoCspViolations(page, 'media preview header path');
    });

    for (const width of [1920, 1280, 390]) {
      test(`the media preview header truncates a long name and path and keeps the close button in view at ${width}px (P1, F2)`, async ({ page }) => {
        await mountHeaderFiles(page, width);
        await page.goto('/?tab=mcbrowser');
        const panel = await openFolder(page, 'Media', 'Stills');
        await panel.getByRole('button', { name: `File ${LONG_STILL}`, exact: true }).click();
        const preview = page.getByRole('dialog', { name: 'Media preview', exact: true });
        await expect(page.getByTestId('media-preview-metadata')).toContainText('640×480');
        await settle(page);
        const head = preview.locator('.af-fx-ed-head');
        await expect(head.locator('.af-fx-ed-path')).toHaveText(`/Media/Stills/${LONG_STILL}`);
        const layout = await head.evaluate((el) => {
          const cutWithEllipsis = (node: HTMLElement) =>
            node.scrollWidth > node.clientWidth + 1 && getComputedStyle(node).textOverflow === 'ellipsis';
          const title = el.querySelector('h2') as HTMLElement;
          const pathLine = el.querySelector('.af-fx-ed-path') as HTMLElement;
          const pathStyle = getComputedStyle(pathLine);
          const pathLh = Number.isFinite(parseFloat(pathStyle.lineHeight)) ? parseFloat(pathStyle.lineHeight) : 1.2 * parseFloat(pathStyle.fontSize);
          return {
            // Round 9 (WO-r9 B2.1): the name is cut inside its stem element, and the path wraps onto
            // at most two lines, cut (line clamp) only when two are not enough.
            titleCut: [title, ...Array.from(title.querySelectorAll<HTMLElement>('*'))].some(cutWithEllipsis),
            pathLines: Math.round(pathLine.clientHeight / pathLh),
            pathCut: pathLine.scrollHeight > pathLine.clientHeight + 1 || cutWithEllipsis(pathLine),
            titleRight: title.getBoundingClientRect().right,
            pathRight: pathLine.getBoundingClientRect().right,
            pathVisible: pathLine.getBoundingClientRect().height > 0,
          };
        });
        expect(layout.titleCut, 'the long name is cut with an ellipsis').toBe(true);
        expect(layout.pathVisible, 'the path line is shown').toBe(true);
        expect(layout.pathLines, 'the long path shows at most two lines').toBeLessThanOrEqual(2);
        if (layout.pathCut) expect(layout.pathLines, 'the long path is cut only after two lines').toBe(2);
        const close = head.getByRole('button', { name: 'Close dialog', exact: true });
        await expect(close).toBeVisible();
        const closeBox = (await close.boundingBox())!;
        expect(closeBox.x + closeBox.width, `the close button ends inside the ${width}px viewport`).toBeLessThanOrEqual(width);
        expect(layout.titleRight, 'the name ends before the close button').toBeLessThanOrEqual(closeBox.x + 1);
        expect(layout.pathRight, 'the path line ends before the close button').toBeLessThanOrEqual(closeBox.x + 1);
        await expectNoHorizontalOverflow(page, `media preview header at ${width}px`);
      });
    }

    // ---------------------------------------------------------------- Round 9 (WO-r9 B5.1, B2.1)
    // Opus #1, Sonnet #1: the file header keeps the extension, as grid captions do. The name stays
    // on one line with the cut inside the stem ("atlas-cluster-po….toml", at most 0.5px between the
    // "…" and the extension); the path line wraps (breaking anywhere) onto at most two lines and is
    // cut only when two are not enough; both tooltips are the full path with the leading "/"; the
    // close button (and the editor's Saved/Unsaved state) stay in view.
    test.describe('round 9: the file header keeps the extension (WO-r9 B2.1)', () => {
      type HeaderLayout = {
        text: string;
        ext: string;
        extLeft: number;
        extRight: number;
        extTop: number;
        firstTop: number;
        clipRight: number;
        cut: boolean;
        cutInStem: boolean;
        gap: number;
        titleHeight: number;
        titleLineHeight: number;
        titleTooltip: string | null;
        path: { text: string; lines: number; needed: number; clipped: boolean; tooltip: string | null };
      };

      /**
       * The name and path blocks of a `.af-fx-ed-head`, measured in one frame. The gap is the room
       * between the "…" and the extension: a literal "…" in the text is measured with a Range; a CSS
       * ellipsis on the stem element is round 7's caption measure (the stem box minus the
       * characters drawn before the "…" and one "…" in the stem's font).
       */
      const headerLayout = (head: ReturnType<Page['locator']>, name: string) => head.evaluate((el, fileName) =>
        new Promise<HeaderLayout>((resolve) => requestAnimationFrame(() => {
          const title = el.querySelector('h2') as HTMLElement;
          const ext = fileName.slice(fileName.lastIndexOf('.'));
          const chars: { node: Text; start: number; end: number; ch: string }[] = [];
          const walk = (node: Node) => {
            for (const child of Array.from(node.childNodes)) {
              if (child.nodeType === Node.TEXT_NODE) {
                let offset = 0;
                for (const ch of (child as Text).data) {
                  chars.push({ node: child as Text, start: offset, end: offset + ch.length, ch });
                  offset += ch.length;
                }
              } else if (child.nodeType === Node.ELEMENT_NODE) {
                walk(child);
              }
            }
          };
          walk(title);
          const text = chars.map((c) => c.ch).join('');
          const range = document.createRange();
          const rectOf = (from: number, to: number) => {
            range.setStart(chars[from].node, chars[from].start);
            range.setEnd(chars[to - 1].node, chars[to - 1].end);
            return range.getBoundingClientRect();
          };
          // The right edge of the box the name can paint into: the h2 and every clipping ancestor
          // up to the header.
          let clipRight = Infinity;
          for (let node: HTMLElement | null = title; node && node !== el; node = node.parentElement) {
            if (node === title || getComputedStyle(node).overflowX !== 'visible') {
              clipRight = Math.min(clipRight, node.getBoundingClientRect().right);
            }
          }
          const extStart = text.endsWith(ext) ? text.length - ext.length : -1;
          const extRect = extStart >= 0 ? rectOf(extStart, text.length) : null;
          let cut = false;
          let cutInStem = false;
          let gap = Infinity;
          const literal = text.lastIndexOf('…');
          if (extRect && literal >= 0 && literal < extStart) {
            cut = true;
            cutInStem = literal === extStart - 1 && fileName.startsWith(text.slice(0, literal));
            gap = extRect.left - rectOf(literal, literal + 1).right;
          } else if (extRect && extStart > 0) {
            const stem = chars[extStart - 1].node.parentElement as HTMLElement;
            const stemBox = stem.getBoundingClientRect();
            const stemChars = chars.filter((c) => stem.contains(c.node)).length;
            const first = chars.findIndex((c) => stem.contains(c.node));
            const widthOf = (count: number) => (count ? rectOf(first, first + count).right - stemBox.left : 0);
            if (!stem.contains(chars[extStart].node) && widthOf(stemChars) > stemBox.width + 0.01) {
              const probe = document.createElement('span');
              probe.textContent = '…';
              stem.appendChild(probe);
              const ellipsis = probe.getBoundingClientRect().width;
              probe.remove();
              let drawn = 0;
              while (drawn < stemChars && widthOf(drawn + 1) + ellipsis <= stemBox.width + 0.001) drawn += 1;
              cut = getComputedStyle(stem).textOverflow === 'ellipsis';
              cutInStem = cut && text.slice(first, extStart) + ext === fileName;
              gap = extRect.left - (stemBox.left + widthOf(drawn) + ellipsis);
            }
          }
          const titleStyle = getComputedStyle(title);
          const lineHeightOf = (cs: CSSStyleDeclaration) =>
            (Number.isFinite(parseFloat(cs.lineHeight)) ? parseFloat(cs.lineHeight) : 1.2 * parseFloat(cs.fontSize));
          // The path line: the lines it shows, and the lines its text needs at its width without a clamp.
          const pathLine = el.querySelector('.af-fx-ed-path') as HTMLElement;
          const pathStyle = getComputedStyle(pathLine);
          const pathLh = lineHeightOf(pathStyle);
          const free = document.createElement('div');
          free.className = pathLine.className;
          free.textContent = pathLine.textContent;
          free.style.position = 'absolute';
          free.style.visibility = 'hidden';
          free.style.display = 'block';
          free.style.setProperty('-webkit-line-clamp', 'none');
          free.style.maxHeight = 'none';
          free.style.height = 'auto';
          free.style.overflow = 'visible';
          free.style.width = `${pathLine.clientWidth}px`;
          pathLine.parentElement!.appendChild(free);
          const needed = Math.round(free.getBoundingClientRect().height / pathLh);
          free.remove();
          const tooltipOf = (node: HTMLElement) => (node.closest('[title]') as HTMLElement | null)?.title
            ?? (node.querySelector('[title]') as HTMLElement | null)?.title ?? null;
          resolve({
            text,
            ext,
            extLeft: extRect?.left ?? NaN,
            extRight: extRect?.right ?? NaN,
            extTop: extRect?.top ?? NaN,
            firstTop: chars.length ? rectOf(0, 1).top : NaN,
            clipRight,
            cut,
            cutInStem,
            gap: Math.round(gap * 100) / 100,
            titleHeight: title.getBoundingClientRect().height,
            titleLineHeight: lineHeightOf(titleStyle),
            titleTooltip: tooltipOf(title),
            path: {
              text: pathLine.textContent ?? '',
              lines: Math.round(pathLine.clientHeight / pathLh),
              needed,
              clipped: pathLine.scrollHeight > pathLine.clientHeight + 1 || pathLine.scrollWidth > pathLine.clientWidth + 1,
              tooltip: tooltipOf(pathLine),
            },
          });
        })), name);

      async function expectHeaderKeepsExtension(
        page: Page,
        dialog: ReturnType<Page['locator']>,
        name: string,
        fullPath: string,
        width: number,
        label: string,
      ) {
        await settle(page);
        const head = dialog.locator('.af-fx-ed-head');
        const layout = await headerLayout(head, name);
        expect(layout.text.endsWith(layout.ext), `${label}: the name ends in its extension "${layout.ext}" (shown: "${layout.text}")`).toBe(true);
        expect(layout.extRight, `${label}: the extension is not clipped (ends at ${layout.extRight}, box ends at ${layout.clipRight})`)
          .toBeLessThanOrEqual(layout.clipRight + 0.5);
        expect(layout.cut, `${label}: precondition: the long name is cut ("${layout.text}")`).toBe(true);
        expect(layout.cutInStem, `${label}: the cut is inside the stem and the extension follows the "…"`).toBe(true);
        expect(layout.gap, `${label}: at most 0.5px between the "…" and the extension`).toBeLessThanOrEqual(0.5);
        expect(layout.gap, `${label}: the "…" does not overlap the extension`).toBeGreaterThanOrEqual(-0.5);
        expect(Math.abs(layout.extTop - layout.firstTop), `${label}: the name is on one line`).toBeLessThanOrEqual(1);
        expect(layout.titleHeight, `${label}: the title box is one line high`).toBeLessThan(1.5 * layout.titleLineHeight);

        expect(layout.path.text, `${label}: the path line is the full path`).toBe(fullPath);
        expect(layout.path.lines, `${label}: the path line shows at most two lines`).toBeLessThanOrEqual(2);
        if (layout.path.needed <= 2) {
          expect(layout.path.clipped, `${label}: the path needs ${layout.path.needed} line(s), so it is not cut`).toBe(false);
          expect(layout.path.lines, `${label}: the path wraps onto the ${layout.path.needed} line(s) it needs`).toBe(layout.path.needed);
        } else {
          expect(layout.path.lines, `${label}: the path needs ${layout.path.needed} lines and shows two`).toBe(2);
          expect(layout.path.clipped, `${label}: the path needs ${layout.path.needed} lines, so it is cut after two`).toBe(true);
        }
        expect(layout.titleTooltip, `${label}: the name's tooltip is the full path with the leading "/"`).toBe(fullPath);
        expect(layout.path.tooltip, `${label}: the path line has the same tooltip`).toBe(fullPath);

        const close = head.getByRole('button', { name: 'Close dialog', exact: true });
        await expect(close).toBeVisible();
        const closeBox = (await close.boundingBox())!;
        expect(closeBox.x + closeBox.width, `${label}: the close button ends inside the ${width}px viewport`).toBeLessThanOrEqual(width);
        expect(layout.extRight, `${label}: the extension ends before the close button`).toBeLessThanOrEqual(closeBox.x + 1);
        await expectNoHorizontalOverflow(page, label);
        return { head, closeBox };
      }

      for (const width of [390, 1920]) {
        test(`editor header at ${width}px: a long name keeps ".toml", the sub-folder path wraps, both tooltips have the "/", close and Saved stay in view`, async ({ page }) => {
          await mountHeaderFiles(page, width);
          await page.goto('/?tab=mcbrowser');
          const panel = await openFolder(page, 'Configs', 'cluster');
          await panel.getByRole('button', { name: `File ${LONG_TOML}`, exact: true }).click();
          const dialog = page.getByRole('dialog', { name: 'Code editor' });
          await expect(dialog.getByLabel('Editor text', { exact: true })).toHaveValue('alpha = 1\n');
          const label = `editor header at ${width}px`;
          const { head, closeBox } = await expectHeaderKeepsExtension(page, dialog, LONG_TOML, `/Configs/cluster/${LONG_TOML}`, width, label);
          const chip = head.getByRole('status').filter({ hasText: /^(Saved|Unsaved changes)$/ });
          await expect(chip, `${label}: the Saved state is shown`).toHaveText('Saved');
          const chipBox = (await chip.boundingBox())!;
          expect(chipBox.x >= 0 && chipBox.x + chipBox.width <= closeBox.x + 1, `${label}: the Saved chip is in view, before the close button`).toBe(true);
          await expectNoCspViolations(page, label);
        });

        test(`media preview header at ${width}px: a long name keeps ".png", the path wraps, both tooltips have the "/", close stays in view`, async ({ page }) => {
          await mountHeaderFiles(page, width);
          await page.goto('/?tab=mcbrowser');
          const panel = await openFolder(page, 'Media', 'Stills');
          await panel.getByRole('button', { name: `File ${LONG_STILL}`, exact: true }).click();
          const preview = page.getByRole('dialog', { name: 'Media preview', exact: true });
          await expect(page.getByTestId('media-preview-metadata')).toContainText('640×480');
          const label = `media preview header at ${width}px`;
          await expectHeaderKeepsExtension(page, preview, LONG_STILL, `/Media/Stills/${LONG_STILL}`, width, label);
          await expectNoCspViolations(page, label);
        });
      }

      // ---------------------------------------------------------- Landing fix (WO-LF LF-B.1)
      // Landing review #3: the text after the last dot is kept after the "…" only when it looks
      // like an extension (no spaces, at most 10 characters) and takes at most two-thirds of the
      // title, so the stem keeps at least a third (WO-LF follow-up). Any other long name is cut at
      // its end: its start is visible, then "…", and no tail of the name is shown on its own.
      // Ordinary extensions render as on dist-land at 390 and 1920: after the "…", ≤0.5px away.
      const BUILD_NAME = 'release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed';
      // The review's name fits whole in the 1920px header; the same shape, longer, is cut there.
      const LONG_BUILD_NAME = `${BUILD_NAME}-with-sbom-provenance-attestation-and-detached-signature-bundle-for-the-december-change-freeze`;
      const MEETING_NAME = 'Meeting notes 12.3 with the whole team on the storage rebalance, the December change freeze, '
        + 'the rollback plan and the operator sign-off for every cluster in eu-west-2';
      const LONG_STEM = 'atlas-cluster-policy-production-overrides-eu-west-2-maintenance-window-storage-rebalance-final-review-'
        + 'with-operator-sign-off-and-rollback-plan-for-the-december-change-freeze';
      const TOML_NAME = `${LONG_STEM}.toml`;
      // A real extension of 10 characters.
      const PROPS_NAME = `${LONG_STEM}.properties`;
      const TARGZ_NAME = `${LONG_STEM}-2026-12-03.tar.gz`;
      const TARZST_NAME = `${LONG_STEM}-2026-12-03.tar.zst`;
      // 231 bytes: a path segment may be at most 255.
      const CJK_NAME = `${'集群维护窗口存储再平衡最终审查与运维签字及回滚计划'.repeat(3)}会议纪要.md`;
      // Ten wide capitals pass the static rule, but take more than two-thirds of a phone title.
      const WIDE_EXT_NAME = `${LONG_STEM}.MWMWMWMWMW`;
      const ORDINARY: [string, string][] = [
        [TOML_NAME, '.toml'], [TARGZ_NAME, '.tar.gz'], [TARZST_NAME, '.tar.zst'], [PROPS_NAME, '.properties'], [CJK_NAME, '.md'],
      ];
      const ODD_NAMES = [BUILD_NAME, LONG_BUILD_NAME, MEETING_NAME, ...ORDINARY.map(([name]) => name), WIDE_EXT_NAME];

      type TitleCut = {
        text: string;
        title: { left: number; right: number; width: number };
        ext: { text: string; left: number; right: number; width: number } | null;
        extShown: boolean;
        first: { left: number; right: number; visibleLeft: number; visibleRight: number };
        last: { right: number; visibleRight: number };
        clip: { textOverflow: string; left: number; right: number; whiteSpace: string } | null;
        stemMaxWidth: string;
        gap: number;
      };

      /**
       * A name title (the header `h2`, or a grid caption's label) measured in one frame: its text
       * without the screen-reader prefix, where its first and last characters are and how much of
       * each is visible through every clipping box up to `stop`, the box that clips the end of the
       * name (and whether it draws a "…"), and for a kept extension the gap after the "…".
       */
      const titleCut = (title: ReturnType<Page['locator']>, stopSelector: string) => title.evaluate((el, stop) =>
        new Promise<TitleCut>((resolve) => requestAnimationFrame(() => {
          const chars: { node: Text; start: number; end: number }[] = [];
          const walk = (node: Node) => {
            for (const child of Array.from(node.childNodes)) {
              if (child.nodeType === Node.TEXT_NODE) {
                let offset = 0;
                for (const ch of (child as Text).data) {
                  chars.push({ node: child as Text, start: offset, end: offset + ch.length });
                  offset += ch.length;
                }
              } else if (child.nodeType === Node.ELEMENT_NODE && !(child as Element).classList.contains('af-fx-sr')) {
                walk(child);
              }
            }
          };
          walk(el);
          const text = chars.map((c) => c.node.data.slice(c.start, c.end)).join('');
          const range = document.createRange();
          const rectOf = (from: number, to: number) => {
            range.setStart(chars[from].node, chars[from].start);
            range.setEnd(chars[to - 1].node, chars[to - 1].end);
            return range.getBoundingClientRect();
          };
          const boundary = el.closest(stop) ?? el;
          /** The part of the screen a character in `node` can paint into: every clipping box from its element up to `stop`. */
          const visible = (node: Node) => {
            let left = -Infinity;
            let right = Infinity;
            for (let box = node.parentElement; box; box = box.parentElement) {
              if (getComputedStyle(box).overflowX !== 'visible') {
                const r = box.getBoundingClientRect();
                left = Math.max(left, r.left);
                right = Math.min(right, r.right);
              }
              if (box === boundary) break;
            }
            return { left, right };
          };
          // The box that cuts the end of the name: the innermost clipping box around the last
          // character whose content overflows it.
          let clip: TitleCut['clip'] = null;
          const lastNode = chars[chars.length - 1].node;
          for (let box = lastNode.parentElement; box; box = box.parentElement) {
            const cs = getComputedStyle(box);
            if (cs.overflowX !== 'visible' && box.scrollWidth > box.clientWidth) {
              const r = box.getBoundingClientRect();
              clip = { textOverflow: cs.textOverflow, left: r.left, right: r.right, whiteSpace: cs.whiteSpace };
              break;
            }
            if (box === el) break;
          }
          const titleBox = el.getBoundingClientRect();
          const extEl = el.querySelector('.af-fx-ed-ext, .af-mcb-tile-ext') as HTMLElement | null;
          const stemEl = el.querySelector('.af-fx-ed-stem, .af-mcb-tile-stem') as HTMLElement | null;
          const firstRect = rectOf(0, 1);
          const lastRect = rectOf(chars.length - 1, chars.length);
          const firstVisible = visible(chars[0].node);
          const lastVisible = visible(lastNode);
          let ext: TitleCut['ext'] = null;
          let gap = NaN;
          if (extEl) {
            const r = extEl.getBoundingClientRect();
            ext = { text: extEl.textContent ?? '', left: r.left, right: r.right, width: r.width };
          }
          // A kept extension: the "…" the stem draws ends within 0.5px of it (round 7's caption measure).
          if (extEl && stemEl && getComputedStyle(stemEl).display !== 'inline') {
            const stemBox = stemEl.getBoundingClientRect();
            const first = chars.findIndex((c) => stemEl.contains(c.node));
            const count = chars.filter((c) => stemEl.contains(c.node)).length;
            const widthOf = (n: number) => (n ? rectOf(first, first + n).right - stemBox.left : 0);
            if (widthOf(count) > stemBox.width + 0.01) {
              const probe = document.createElement('span');
              probe.className = extEl.className;
              probe.textContent = '…';
              el.appendChild(probe);
              const ellipsis = probe.getBoundingClientRect().width;
              probe.remove();
              let drawn = 0;
              while (drawn < count && widthOf(drawn + 1) + ellipsis <= stemBox.width + 0.001) drawn += 1;
              gap = Math.round((ext!.left - (stemBox.left + widthOf(drawn) + ellipsis)) * 100) / 100;
            }
          }
          resolve({
            text,
            title: { left: titleBox.left, right: titleBox.right, width: titleBox.width },
            ext,
            extShown: Boolean(ext && ext.right <= visible(extEl!.firstChild ?? extEl!).right + 0.5 && ext.width > 0),
            first: { left: firstRect.left, right: firstRect.right, visibleLeft: firstVisible.left, visibleRight: firstVisible.right },
            last: { right: lastRect.right, visibleRight: lastVisible.right },
            clip,
            stemMaxWidth: stemEl?.style.maxWidth ?? '',
            gap,
          });
        })), stopSelector);

      /** The whole name is in the title, its start is visible, and it is cut at its end with a "…". */
      function expectCutAtEnd(layout: TitleCut, name: string, label: string) {
        expect(layout.text, `${label}: the title holds the whole name`).toBe(name);
        expect(layout.first.left, `${label}: the name starts at the left of the title`).toBeGreaterThanOrEqual(layout.title.left - 0.5);
        expect(layout.first.left >= layout.first.visibleLeft - 0.5 && layout.first.right <= layout.first.visibleRight + 0.5,
          `${label}: the first character is visible (at ${layout.first.left}–${layout.first.right}, visible box ${layout.first.visibleLeft}–${layout.first.visibleRight})`)
          .toBe(true);
        expect(layout.first.visibleRight, `${label}: the name's start fills the title (visible to ${layout.first.visibleRight}, title ends at ${layout.title.right})`)
          .toBeGreaterThanOrEqual(layout.title.right - 1);
        expect(layout.last.right, `${label}: precondition: the name is cut (it ends at ${layout.last.right}, past ${layout.last.visibleRight})`)
          .toBeGreaterThan(layout.last.visibleRight + 1);
        expect(layout.clip, `${label}: a box clips the end of the name`).not.toBeNull();
        expect(layout.clip!.textOverflow, `${label}: the name is cut with a "…"`).toBe('ellipsis');
        expect(layout.clip!.whiteSpace, `${label}: the name is one line`).toBe('nowrap');
        expect(layout.clip!.left <= layout.title.left + 0.5 && layout.clip!.right >= layout.title.right - 1,
          `${label}: the "…" ends the title (cut box ${layout.clip!.left}–${layout.clip!.right}, title ${layout.title.left}–${layout.title.right})`)
          .toBe(true);
        expect(layout.extShown, `${label}: no tail of the name is shown after the "…" ("${layout.ext?.text ?? ''}")`).toBe(false);
      }

      /** A cut name that keeps its extension `ext` right after the "…". */
      function expectKeepsExtension(layout: TitleCut, name: string, ext: string, label: string, checkGap = true) {
        expect(layout.text, `${label}: the title holds the whole name`).toBe(name);
        expect(layout.ext?.text, `${label}: the extension is "${ext}"`).toBe(ext);
        expect(layout.extShown, `${label}: the extension "${ext}" is shown`).toBe(true);
        expect(layout.stemMaxWidth, `${label}: precondition: the stem is cut and fitted`).not.toBe('');
        if (!checkGap) return;
        expect(layout.gap, `${label}: at most 0.5px between the "…" and "${ext}"`).toBeLessThanOrEqual(0.5);
        expect(layout.gap, `${label}: the "…" does not overlap "${ext}"`).toBeGreaterThanOrEqual(-0.5);
        expect(layout.first.right <= layout.first.visibleRight + 0.5, `${label}: the first character is visible`).toBe(true);
      }

      /** The header mocks, with the unusual names in the root folder. */
      async function mountOddNames(page: Page, width: number, view: 'list' | 'grid' = 'list') {
        await mountHeaderFiles(page, width);
        await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) => {
          const folder = new URL(route.request().url()).searchParams.get('path') ?? '';
          if (folder !== '') return route.fallback();
          return json(route, {
            path: '',
            entries: ODD_NAMES.map((name) => ({ name, path: name, kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' })),
          });
        });
        if (view === 'grid') {
          await page.route(/\/api\/v1\/auth\/mcbrowser\/preferences(?:\?.*)?$/, (route) =>
            json(route, { view: 'grid', sort: 'name', direction: 'asc', editor_theme: 'dracula', locale: 'en' }));
        }
      }

      async function openOddName(page: Page, name: string) {
        await page.getByRole('tabpanel', { name: 'Workspace' }).getByRole('button', { name: `File ${name}`, exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Code editor' });
        await expect(dialog.getByLabel('Editor text', { exact: true })).toHaveValue('alpha = 1\n');
        await settle(page);
        return dialog;
      }

      for (const width of [390, 1920]) {
        const dotted = width === 390 ? BUILD_NAME : LONG_BUILD_NAME;
        for (const [what, name] of [['a dotted build name', dotted], ['a name with a space after its last dot', MEETING_NAME]] as const) {
          test(`editor header at ${width}px: ${what} is cut at its end, its start visible (WO-LF)`, async ({ page }) => {
            await mountOddNames(page, width);
            await page.goto('/?tab=mcbrowser');
            const dialog = await openOddName(page, name);
            const label = `editor header at ${width}px, ${what}`;
            const title = dialog.locator('.af-fx-ed-head h2');
            await expect(title).toHaveAccessibleName(name);
            expectCutAtEnd(await titleCut(title, '.af-fx-ed-head'), name, label);
            await expect(dialog.locator('.af-fx-ed-head .af-fx-ed-path')).toHaveText(`/${name}`);
            await expectNoHorizontalOverflow(page, label);
            await expectNoCspViolations(page, label);
          });
        }

        if (width === 1920) {
          test('editor header at 1920px: the review\'s dotted build name fits and is shown whole (WO-LF)', async ({ page }) => {
            await mountOddNames(page, width);
            await page.goto('/?tab=mcbrowser');
            const dialog = await openOddName(page, BUILD_NAME);
            const label = 'editor header at 1920px, the review\'s build name';
            const layout = await titleCut(dialog.locator('.af-fx-ed-head h2'), '.af-fx-ed-head');
            expect(layout.text, `${label}: the title holds the whole name`).toBe(BUILD_NAME);
            expect(layout.ext, `${label}: no extension span`).toBeNull();
            expect(layout.first.left >= layout.first.visibleLeft - 0.5 && layout.last.right <= layout.last.visibleRight + 0.5,
              `${label}: every character is visible (${layout.first.left}–${layout.last.right}, visible to ${layout.last.visibleRight})`).toBe(true);
            await expectNoCspViolations(page, label);
          });
        }

        test(`editor header at ${width}px: ".toml", ".tar.gz", ".tar.zst", ".properties" and a CJK ".md" follow the "…" as before (WO-LF)`, async ({ page }) => {
          await mountOddNames(page, width);
          await page.goto('/?tab=mcbrowser');
          for (const [name, ext] of ORDINARY) {
            const dialog = await openOddName(page, name);
            const label = `editor header at ${width}px, "${ext}"`;
            expectKeepsExtension(await titleCut(dialog.locator('.af-fx-ed-head h2'), '.af-fx-ed-head'), name, ext, label);
            await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click();
            await expect(dialog).toBeHidden();
          }
          await expectNoCspViolations(page, `editor header at ${width}px, ordinary extensions`);
        });

        test(`editor header at ${width}px: an extension wider than two-thirds of the title is not kept (WO-LF)`, async ({ page }) => {
          await mountOddNames(page, width);
          await page.goto('/?tab=mcbrowser');
          const dialog = await openOddName(page, WIDE_EXT_NAME);
          const label = `editor header at ${width}px, ".MWMWMWMWMW"`;
          const layout = await titleCut(dialog.locator('.af-fx-ed-head h2'), '.af-fx-ed-head');
          const fits = layout.ext !== null && layout.ext.width * 3 <= layout.title.width * 2;
          // 390: about 140px of a 169px title, cut at the end; 1920: a small part of it, kept.
          expect(fits, `${label}: precondition: ".MWMWMWMWMW" is ${layout.ext?.width}px of a ${layout.title.width}px title`).toBe(width === 1920);
          if (fits) {
            expectKeepsExtension(layout, WIDE_EXT_NAME, '.MWMWMWMWMW', label);
          } else {
            expectCutAtEnd(layout, WIDE_EXT_NAME, label);
          }
          await expectNoCspViolations(page, label);
        });

        test(`grid captions at ${width}px: the same rule as the header (WO-LF)`, async ({ page, browserName }) => {
          await mountOddNames(page, width, 'grid');
          await page.goto('/?tab=mcbrowser');
          const panel = page.getByRole('tabpanel', { name: 'Workspace' });
          await expect(panel.locator('.af-mcb-tile')).toHaveCount(ODD_NAMES.length);
          await page.evaluate(() => document.fonts.ready.then(() => undefined));
          await settle(page);
          const ordinary = new Map(ORDINARY);
          for (const name of ODD_NAMES) {
            const caption = panel.getByRole('button', { name: `File ${name}`, exact: true }).locator('.af-fx-name-label');
            await caption.scrollIntoViewIfNeeded();
            await settle(page);
            const label = `grid caption at ${width}px, "${name.slice(0, 24)}…${name.slice(-12)}"`;
            const layout = await titleCut(caption, '.af-mcb-tile');
            const ext = ordinary.get(name);
            if (ext) {
              // S18: Chromium and Firefox both fit CJK grid captions cleanly within 0.5px.
              expectKeepsExtension(layout, name, ext, label, true);
            } else if (name === WIDE_EXT_NAME) {
              const fits = layout.ext !== null && layout.ext.width * 3 <= layout.title.width * 2;
              if (width === 390) {
                expect(fits, `${label}: precondition: the extension is ${layout.ext?.width}px of a ${layout.title.width}px caption`).toBe(false);
              }
              if (fits) {
                expectKeepsExtension(layout, name, '.MWMWMWMWMW', label);
              } else {
                expectCutAtEnd(layout, name, label);
              }
            } else {
              expect(layout.ext, `${label}: no extension span`).toBeNull();
              expectCutAtEnd(layout, name, label);
            }
          }
          await expectNoHorizontalOverflow(page, `grid captions at ${width}px`);
          await expectNoCspViolations(page, `grid captions at ${width}px`);
        });
      }
    });
  });

  // ------------------------------------------------------------------ Round 9 (WO-r9 B5.1, B2.2)
  // Opus #4, Fable #3: scrolled to the end, the last line's ink ends at least as far above the
  // status footer as the first line's ink starts below the top of the code well. Ink is measured
  // on the drawn layer (the highlight <pre>) with a Range, so both ends use the same glyph box; the
  // textarea rows and the gutter numbers must stay aligned with it (the padding is on every layer).
  test.describe('round 9: the code area has bottom room (WO-r9 B2.2)', () => {
    const ROOM_LINES = 60;
    const roomContent = [
      ...Array.from({ length: ROOM_LINES - 1 }, (_, i) => `key_${i + 1} = "value ${i + 1}"`),
      'verify_sha256 = true',
    ].join('\n');

    async function openRoomFile(page: Page) {
      await page.setViewportSize({ width: 1440, height: 900 });
      await mountFilesV2Mocks(page, { theme: 'dark' });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) => route.fulfill({
        status: 200,
        headers: { etag: '"sha256-v1"' },
        contentType: 'application/json',
        body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content: roomContent, etag: '"sha256-v1"' }),
      }));
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
      const dialog = page.getByRole('dialog', { name: 'Code editor' });
      const textarea = dialog.getByLabel('Editor text', { exact: true });
      await expect(textarea).toHaveValue(roomContent);
      await expect(dialog.locator('.af-editor-highlight'), 'the highlight layer draws the text').toContainText('verify_sha256');
      await settle(page);
      return { dialog, textarea };
    }

    type RoomMeasure = {
      wellTop: number;
      footerTop: number;
      inkTop: number;
      inkBottom: number;
      rowCenter: number;
      inkCenter: number;
      gutterCenter: number;
      scrollTop: number;
      maxScrollTop: number;
    };

    /** Ink box of `line` (0-based) on the highlight layer, the textarea row and the gutter number. */
    const measureLine = (dialog: ReturnType<Page['locator']>, line: number) => dialog.locator('.af-editor').first().evaluate((editor, index) =>
      new Promise<RoomMeasure>((resolve) => requestAnimationFrame(() => {
        const lineRect = (root: Element, wanted: number) => {
          const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
          let row = 0;
          let start: [Text, number] | null = null;
          let end: [Text, number] | null = null;
          for (let node = walker.nextNode() as Text | null; node && row <= wanted; node = walker.nextNode() as Text | null) {
            for (let i = 0; i < node.data.length && row <= wanted; i += 1) {
              if (node.data[i] === '\n') {
                row += 1;
              } else if (row === wanted) {
                start = start ?? [node, i];
                end = [node, i + 1];
              }
            }
          }
          if (!start || !end) throw new Error(`no text on line ${wanted + 1}`);
          const range = document.createRange();
          range.setStart(start[0], start[1]);
          range.setEnd(end[0], end[1]);
          return range.getBoundingClientRect();
        };
        const ta = editor.querySelector('textarea.af-editor-input') as HTMLTextAreaElement;
        const cs = getComputedStyle(ta);
        const padTop = parseFloat(cs.paddingTop) || 0;
        const padBottom = parseFloat(cs.paddingBottom) || 0;
        const lines = ta.value.split('\n').length;
        const declared = parseFloat(cs.lineHeight);
        const rendered = (ta.scrollHeight - padTop - padBottom) / lines;
        const lh = ta.scrollHeight > ta.clientHeight + 1 && Math.abs(rendered - declared) < 0.05 * declared ? rendered : declared;
        const taBox = ta.getBoundingClientRect();
        const layer = editor.querySelector('.af-editor-highlight') as HTMLElement;
        const glyphs = lineRect(layer, index);
        const gutter = lineRect(editor.querySelector('.af-editor-gutter')!, index);
        // The ink: the line's glyph box (font ascent + descent, centred on the Range box) narrowed
        // to the drawn glyphs' actual ascent and descent, measured in the layer's font.
        const font = getComputedStyle(layer);
        const context = document.createElement('canvas').getContext('2d')!;
        context.font = `${font.fontStyle} ${font.fontWeight} ${font.fontSize} ${font.fontFamily}`;
        const metrics = context.measureText(ta.value.split('\n')[index]);
        const baseline = glyphs.top + (glyphs.height + metrics.fontBoundingBoxAscent - metrics.fontBoundingBoxDescent) / 2;
        resolve({
          wellTop: editor.querySelector('.af-editor-body')!.getBoundingClientRect().top,
          footerTop: editor.querySelector('.af-fx-ed-foot')!.getBoundingClientRect().top,
          inkTop: baseline - metrics.actualBoundingBoxAscent,
          inkBottom: baseline + metrics.actualBoundingBoxDescent,
          rowCenter: taBox.top + ta.clientTop + padTop + (index + 0.5) * lh - ta.scrollTop,
          inkCenter: (glyphs.top + glyphs.bottom) / 2,
          gutterCenter: (gutter.top + gutter.bottom) / 2,
          scrollTop: ta.scrollTop,
          maxScrollTop: ta.scrollHeight - ta.clientHeight,
        });
      })), line);

    const expectRoom = (first: RoomMeasure, last: RoomMeasure, label: string) => {
      const topRoom = first.inkTop - first.wellTop;
      const bottomRoom = last.footerTop - last.inkBottom;
      expect(topRoom, `${label}: precondition: the first line's ink starts below the well top`).toBeGreaterThan(4);
      expect(bottomRoom, `${label}: the last line's ink ends ${bottomRoom.toFixed(2)}px above the status footer, `
        + `the first line's starts ${topRoom.toFixed(2)}px below the well top (scrollTop ${last.scrollTop} of ${last.maxScrollTop})`)
        .toBeGreaterThanOrEqual(topRoom - 1);
      for (const [measure, which] of [[first, 'first'], [last, 'last']] as const) {
        expect(Math.abs(measure.inkCenter - measure.rowCenter), `${label}: the ${which} line's drawn text sits on its textarea row`).toBeLessThanOrEqual(1);
        expect(Math.abs(measure.gutterCenter - measure.inkCenter), `${label}: the ${which} line's number sits on its drawn line`).toBeLessThanOrEqual(1);
      }
    };

    test('scrolled to the end, the last line ends at least as far above the status footer as the first line starts below the well top', async ({ page }) => {
      const { dialog, textarea } = await openRoomFile(page);
      const first = await measureLine(dialog, 0);
      expect(first.scrollTop, 'precondition: the file opens at the top').toBe(0);
      expect(first.maxScrollTop, 'precondition: the file is taller than the code view').toBeGreaterThan(0);
      await textarea.evaluate((el) => { el.scrollTop = el.scrollHeight; });
      await settle(page);
      const last = await measureLine(dialog, ROOM_LINES - 1);
      expect(last.scrollTop, 'precondition: scrolled to the end').toBe(last.maxScrollTop);
      expectRoom(first, last, 'scrolled to the end');
      await expectNoCspViolations(page, 'editor bottom room');
    });

    test('typing at the end of the file keeps the same room under the caret row', async ({ page }) => {
      const { dialog, textarea } = await openRoomFile(page);
      const first = await measureLine(dialog, 0);
      await textarea.focus();
      await page.keyboard.press('Control+End');
      await page.keyboard.type(' # ok');
      await settle(page);
      const view = await viewOf(textarea);
      expect(view.caretLine, 'precondition: the caret is on the last line').toBe(ROOM_LINES);
      const last = await measureLine(dialog, ROOM_LINES - 1);
      expectRoom(first, last, 'typing at the end');
      await expectNoCspViolations(page, 'editor bottom room while typing');
    });
  });

  // ------------------------------------------------------------------ Round 9 (WO-r9 B5.1, B4.1)
  // Fable #1 (Sonnet r7 T5) and the landing review #4 (WO-LF LF-B.2): in "Share link ready" (from
  // File Share and from McBrowser) and in a share row's "QR / preview", the QR code sits in the
  // 152px white tile with a quiet zone of at least 4 modules of white on every side, and is as
  // large as that allows (at least 120px).
  test.describe('round 9: the share QR code keeps a 4-module quiet zone inside its tile (WO-r9 B4.1, WO-LF)', () => {
    const CREATED = {
      id: 'shr-created-01',
      path: 'atlas-cluster-policy.toml',
      name: 'atlas-cluster-policy.toml',
      is_directory: false,
      password_required: false,
      expires_at: null,
      allow_download: true,
      created_at: '2026-12-05T10:00:00Z',
      url: '/share?token=AfCreated52d1ExampleToken0123456789ABCDEFGH',
    };

    async function mountShareCreate(page: Page, width: number) {
      await page.setViewportSize({ width, height: width < 600 ? 844 : 1080 });
      await mountFilesV2Mocks(page, { theme: 'light' });
      await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
        (route.request().method() === 'POST' ? json(route, { share: CREATED }) : route.fallback()));
    }

    /**
     * The tile, the box of the code's dark modules (every dark-filled shape in the SVG) and the
     * module size: every coordinate of a dark shape lies on the module grid, so their greatest
     * common divisor is one module in SVG units, scaled to the drawn size.
     */
    const qrLayout = (dialog: ReturnType<Page['locator']>) => dialog.locator('.af-fs-qr-tile').evaluate((tile) => {
      const tileBox = tile.getBoundingClientRect();
      const svg = tile.querySelector('svg') as SVGSVGElement;
      const svgBox = svg.getBoundingClientRect();
      const viewBox = svg.viewBox.baseVal;
      const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);
      let unit = 0;
      let left = Infinity;
      let top = Infinity;
      let right = -Infinity;
      let bottom = -Infinity;
      for (const shape of Array.from(tile.querySelectorAll('svg path, svg rect, svg polygon'))) {
        const fill = (shape.getAttribute('fill') ?? getComputedStyle(shape).fill).replace(/\s/g, '').toLowerCase();
        if (['#fff', '#ffffff', 'white', 'none', 'transparent', 'rgb(255,255,255)'].includes(fill)) continue;
        const box = shape.getBoundingClientRect();
        if (!box.width || !box.height) continue;
        left = Math.min(left, box.left);
        top = Math.min(top, box.top);
        right = Math.max(right, box.right);
        bottom = Math.max(bottom, box.bottom);
        const coords = [shape.getAttribute('d') ?? '', ...['x', 'y', 'width', 'height', 'points'].map((a) => shape.getAttribute(a) ?? '')].join(' ');
        for (const n of coords.match(/\d+(?:\.\d+)?/g) ?? []) unit = gcd(unit, Math.round(Number(n)));
      }
      const scale = Math.min(svgBox.width / viewBox.width, svgBox.height / viewBox.height);
      const round = (value: number) => Math.round(value * 100) / 100;
      const moduleSize = unit * scale;
      return {
        tile: { width: round(tileBox.width), height: round(tileBox.height), top: round(tileBox.top), background: getComputedStyle(tile).backgroundColor },
        code: { width: round(right - left), height: round(bottom - top) },
        module: round(moduleSize),
        modules: round((right - left) / moduleSize),
        inset: { left: round(left - tileBox.left), top: round(top - tileBox.top), right: round(tileBox.right - right), bottom: round(tileBox.bottom - bottom) },
      };
    });

    const expectQuietZone = async (dialog: ReturnType<Page['locator']>, urlPattern: RegExp, label: string) => {
      await expect(dialog.getByLabel('Share URL', { exact: true })).toHaveValue(urlPattern);
      await expect(dialog.getByRole('img', { name: 'Public share QR code' }).locator('svg')).toBeVisible();
      const qr = await qrLayout(dialog);
      expect(Math.abs(qr.tile.width - 152) <= 1 && Math.abs(qr.tile.height - 152) <= 1,
        `${label}: the white tile is 152px (±1), measured ${qr.tile.width}×${qr.tile.height}px`).toBe(true);
      expect(qr.tile.background, `${label}: the tile is white`).toBe('rgb(255, 255, 255)');
      // Beside the fields (the dialog is wide enough), the tile's top is the "Share URL" label's.
      const field = await dialog.locator('.af-fs-made .af-fx-field').first().evaluate((el) => {
        const r = el.getBoundingClientRect();
        return { top: Math.round(r.top * 100) / 100, right: r.right };
      });
      const tileLeft = await dialog.locator('.af-fs-qr-tile').evaluate((el) => el.getBoundingClientRect().left);
      if (tileLeft >= field.right) {
        expect(Math.abs(qr.tile.top - field.top), `${label}: the tile is top-aligned with the "Share URL" label (tile ${qr.tile.top}, label ${field.top})`).toBeLessThanOrEqual(1);
      }
      expect(Math.abs(qr.modules - Math.round(qr.modules)) < 0.05 && Math.round(qr.modules) % 4 === 1 && qr.modules >= 21,
        `${label}: the code is a whole QR (17 + 4v modules), measured ${qr.modules} modules of ${qr.module}px`).toBe(true);
      expect(qr.code.width, `${label}: the code is at least 120px wide, measured ${qr.code.width}px`).toBeGreaterThanOrEqual(120);
      expect(Math.abs(qr.code.height - qr.code.width), `${label}: the code is square, measured ${qr.code.width}×${qr.code.height}px`).toBeLessThanOrEqual(0.5);
      for (const side of ['left', 'top', 'right', 'bottom'] as const) {
        expect(qr.inset[side], `${label}: at least 4 modules (${4 * qr.module}px) of white on the ${side}, measured ${qr.inset[side]}px`)
          .toBeGreaterThanOrEqual(4 * qr.module - 0.5);
      }
    };

    for (const width of [390, 1920]) {
      test(`File Share "Create share" → "Share link ready" at ${width}px: a 4-module quiet zone in the 152px tile`, async ({ page }) => {
        await mountShareCreate(page, width);
        await page.goto('/?tab=fileshare');
        await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
        await page.getByRole('button', { name: 'Create share', exact: true }).first().click();
        const dialog = page.getByRole('dialog', { name: /Create public share|Share link ready/i });
        await dialog.getByLabel('File or folder path', { exact: true }).fill('atlas-cluster-policy.toml');
        await dialog.getByRole('button', { name: 'Create share', exact: true }).click();
        await expectQuietZone(dialog, /share\?token=AfCreated52d1/, `File Share at ${width}px`);
        await expectNoCspViolations(page, `share QR quiet zone from File Share at ${width}px`);
      });

      test(`McBrowser "Share…" → "Share link ready" at ${width}px: a 4-module quiet zone in the 152px tile`, async ({ page }) => {
        await mountShareCreate(page, width);
        await page.goto('/?tab=mcbrowser');
        await page.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true }).first().check();
        await page.getByRole('button', { name: /^Share…$/ }).first().click();
        const dialog = page.getByRole('dialog', { name: /Create public share|Share link ready/i });
        await dialog.getByRole('button', { name: 'Create share', exact: true }).click();
        await expectQuietZone(dialog, /share\?token=AfCreated52d1/, `McBrowser at ${width}px`);
        await expectNoCspViolations(page, `share QR quiet zone from McBrowser at ${width}px`);
      });

      test(`File Share row "QR / preview" at ${width}px: a 4-module quiet zone in the 152px tile`, async ({ page }) => {
        await mountShareCreate(page, width);
        await page.goto('/?tab=fileshare');
        await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
        await page.getByRole('button', { name: 'More actions for Documents/runbook-peer-failover.md', exact: true }).click();
        await page.getByRole('button', { name: 'QR / preview', exact: true }).click();
        const dialog = page.getByRole('dialog', { name: 'Share link', exact: true });
        await expectQuietZone(dialog, /share\?token=AfRunbook74c2/, `row QR / preview at ${width}px`);
        await expectNoCspViolations(page, `share QR quiet zone from a share row at ${width}px`);
      });
    }
  });
});

// ------------------------------------------------------------------ Landing fixes (WO-LF LF-A)
// Files' own ActionMenu skin: a disabled item (neutral or danger) takes the muted foreground and the
// opacity of Files' disabled ghost buttons and reacts to no hover; rose is for enabled danger items
// only; the "⋯" trigger keeps its hover fill while its menu is open.
test.describe('landing: Files menus show disabled and open states', () => {
  type Theme = 'dark' | 'light';
  // The rose a danger item had on the landed bundle, whether enabled or not (review finding 1).
  const ROSE: Record<Theme, string> = { dark: 'rgb(251, 113, 133)', light: 'rgb(159, 18, 57)' };
  const TRANSPARENT = 'rgba(0, 0, 0, 0)';

  async function mountMenus(page: Page, theme: Theme, role: 'admin' | 'user' = 'admin') {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme });
    if (role === 'user') {
      await page.route(/\/api(\/v1)?(\/auth)?\/session/, (route) =>
        json(route, { id: 2, username: 'member', email: 'member@example.com', avatar_url: '', role: 'user', is_oauth: false }));
    }
  }

  type Looks = {
    disabledColor: string;
    disabledOpacity: string;
    danger: string;
    fgPrimary: string;
    fgMuted: string;
    surface2: string;
    surface3: string;
  };

  /** Files' own looks, read inside the page root: a disabled ghost button (`.af-v2-btn[data-variant="ghost"]:disabled`,
   *  as the toolbars render it) and the token colours, resolved by the browser in the current theme. */
  const filesLooks = (page: Page, theme: Theme): Promise<Looks> =>
    page.locator('[data-ui="v2"].af-files').first().evaluate((root, theme) => {
      const ghost = document.createElement('button');
      ghost.type = 'button';
      ghost.className = 'af-v2-btn';
      ghost.dataset.variant = 'ghost';
      ghost.disabled = true;
      ghost.textContent = 'probe';
      const swatch = document.createElement('span');
      root.append(ghost, swatch);
      const read = (prop: 'color' | 'backgroundColor', value: string) => {
        swatch.style[prop] = value;
        const resolved = getComputedStyle(swatch)[prop];
        swatch.style[prop] = '';
        return resolved;
      };
      const looks = {
        disabledColor: getComputedStyle(ghost).color,
        disabledOpacity: getComputedStyle(ghost).opacity,
        danger: read('color', theme === 'dark' ? 'var(--af-v2-bad-rule)' : 'var(--af-v2-bad-fg)'),
        fgPrimary: read('color', 'var(--af-fg-primary)'),
        fgMuted: read('color', 'var(--af-fg-muted)'),
        surface2: read('backgroundColor', 'var(--af-v2-surface-2)'),
        surface3: read('backgroundColor', 'var(--af-v2-surface-3)'),
      };
      ghost.remove();
      swatch.remove();
      return looks;
    }, theme);

  type Look = { color: string; opacity: string; background: string };
  const settled = async (locator: ReturnType<Page['locator']>) => {
    await locator.evaluate((el) => Promise.all(el.getAnimations().map((animation) => animation.finished)).then(() => undefined));
  };
  const lookOf = async (locator: ReturnType<Page['locator']>): Promise<Look> => {
    await settled(locator);
    return locator.evaluate((el) => {
      const style = getComputedStyle(el);
      return { color: style.color, opacity: style.opacity, background: style.backgroundColor };
    });
  };

  const openMenu = async (page: Page, label: string) => {
    const trigger = page.getByRole('button', { name: `More actions for ${label}`, exact: true });
    await trigger.click();
    const menu = trigger.locator('xpath=following-sibling::*[1]');
    await expect(menu, `the menu for ${label} is open`).toBeVisible();
    return { trigger, menu };
  };

  const expectDisabledLook = async (
    page: Page,
    item: ReturnType<Page['locator']>,
    looks: Looks,
    theme: Theme,
    label: string,
  ) => {
    await expect(item, `${label}: precondition, the item is disabled`).toBeDisabled();
    const rest = await lookOf(item);
    expect(rest.color, `${label}: the disabled foreground of Files' disabled ghost buttons`).toBe(looks.disabledColor);
    expect(rest.opacity, `${label}: the opacity of Files' disabled ghost buttons`).toBe(looks.disabledOpacity);
    expect(rest.color, `${label}: not rose`).not.toBe(ROSE[theme]);
    expect(rest.color, `${label}: not rose`).not.toBe(looks.danger);
    expect(rest.background, `${label}: no fill at rest`).toBe(TRANSPARENT);
    await item.hover({ force: true });
    await page.waitForTimeout(250);
    const hovered = await lookOf(item);
    expect(hovered, `${label}: hovering a disabled item changes nothing`).toEqual(rest);
    await page.mouse.down();
    const pressed = await lookOf(item);
    await page.mouse.up();
    expect(pressed, `${label}: pressing a disabled item changes nothing`).toEqual(rest);
  };

  const expectTriggerOpenThenRest = async (
    page: Page,
    trigger: ReturnType<Page['locator']>,
    menu: ReturnType<Page['locator']>,
    looks: Looks,
    theme: Theme,
    label: string,
  ) => {
    await page.mouse.move(2, 2);
    await page.waitForTimeout(250);
    await expect(menu, `${label}: precondition, the menu stays open with the pointer away`).toBeVisible();
    const open = await lookOf(trigger);
    const expectedOpenBg = theme === 'dark' ? looks.surface3 : looks.surface2;
    expect(open.background, `${label}: the open trigger takes the expected tonal fill`).toBe(expectedOpenBg);
    if (theme === 'dark') {
      expect(open.background, `${label}: dark open trigger steps above a hovered dark row (surface-2)`).not.toBe(looks.surface2);
    }
    expect(open.color, `${label}: the open trigger keeps the bright foreground`).toBe(looks.fgPrimary);
    await page.keyboard.press('Escape');
    await expect(menu, `${label}: Escape closes the menu`).toBeHidden();
    await page.waitForTimeout(250);
    const rest = await lookOf(trigger);
    expect(rest.background, `${label}: after closing, the trigger is back at rest`).toBe(TRANSPARENT);
    expect(rest.color, `${label}: after closing, the trigger has its resting foreground`).toBe(looks.fgMuted);
  };

  for (const theme of ['dark', 'light'] as const) {
    test(`File Share, member: the disabled "Delete folder" row-menu item is muted like a disabled ghost button, not rose, and hover changes nothing (${theme})`, async ({ page }) => {
      await mountMenus(page, theme, 'user');
      await page.goto('/?tab=fileshare');
      const looks = await filesLooks(page, theme);
      const { menu } = await openMenu(page, 'Movies');
      const item = menu.getByRole('button', { name: 'Delete folder', exact: true });
      await expect(item, 'precondition: a member cannot delete').toHaveAttribute('title', 'Admin role required for host writes');
      await expectDisabledLook(page, item, looks, theme, `member "Delete folder" (${theme})`);
      await expectNoCspViolations(page, `disabled menu item (${theme})`);
    });

    test(`File Share, admin: the enabled "Delete folder" is still rose, and the row "⋯" keeps the hover fill while its menu is open, then rests after closing (${theme})`, async ({ page }) => {
      await mountMenus(page, theme);
      await page.goto('/?tab=fileshare');
      const looks = await filesLooks(page, theme);
      const { trigger, menu } = await openMenu(page, 'Movies');
      const item = menu.getByRole('button', { name: 'Delete folder', exact: true });
      await expect(item).toBeEnabled();
      const rest = await lookOf(item);
      expect(rest.color, `admin "Delete folder" (${theme}): rose`).toBe(looks.danger);
      expect(rest.color, `admin "Delete folder" (${theme}): the reviewed rose`).toBe(ROSE[theme]);
      expect(rest.opacity, `admin "Delete folder" (${theme}): full opacity`).toBe('1');
      await expectTriggerOpenThenRest(page, trigger, menu, looks, theme, `File Share "Movies" (${theme})`);
    });

    test(`File Share "Public share links": "QR / preview" on a share without a URL is muted, and enabled on one with a URL (${theme})`, async ({ page }) => {
      await mountMenus(page, theme);
      await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
        json(route, {
          shares: [
            {
              id: SHARE_UUID,
              path: 'Documents/runbook-peer-failover.md',
              name: 'runbook-peer-failover.md',
              is_directory: false,
              password_required: false,
              expires_at: null,
              allow_download: true,
              created_at: '2026-12-01T10:00:00Z',
            },
            {
              id: 'shr-atlas-02',
              path: 'Media/Stills',
              name: 'Stills',
              is_directory: true,
              password_required: false,
              expires_at: null,
              allow_download: true,
              created_at: '2026-11-28T10:00:00Z',
              url: '/share?token=AfStills91e8ExampleToken0123456789ABCDEFGHI',
            },
          ],
        }));
      await page.goto('/?tab=fileshare');
      await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
      const looks = await filesLooks(page, theme);

      const withUrl = await openMenu(page, 'Media/Stills');
      const enabled = withUrl.menu.getByRole('button', { name: 'QR / preview', exact: true });
      await expect(enabled).toBeEnabled();
      const enabledLook = await lookOf(enabled);
      expect(enabledLook.color, `enabled "QR / preview" (${theme})`).toBe(looks.fgPrimary);
      expect(enabledLook.opacity, `enabled "QR / preview" (${theme})`).toBe('1');
      await page.keyboard.press('Escape');
      await expect(withUrl.menu).toBeHidden();

      const withoutUrl = await openMenu(page, 'Documents/runbook-peer-failover.md');
      const item = withoutUrl.menu.getByRole('button', { name: 'QR / preview', exact: true });
      await expectDisabledLook(page, item, looks, theme, `"QR / preview" without a URL (${theme})`);
      expect((await lookOf(item)).color, 'the disabled item does not look like the enabled one').not.toBe(enabledLook.color);
      // The enabled danger item in the same menu stays rose.
      const revoke = withoutUrl.menu.getByRole('button', { name: 'Revoke share', exact: true });
      await expect(revoke).toBeEnabled();
      expect((await lookOf(revoke)).color, `"Revoke share" (${theme}): rose`).toBe(looks.danger);
    });

    test(`File Share "Public share links" row menu: the "⋯" trigger keeps the hover fill while its menu is open, and rests after closing (${theme})`, async ({ page }) => {
      await mountMenus(page, theme);
      await page.goto('/?tab=fileshare');
      await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
      const looks = await filesLooks(page, theme);
      const { trigger, menu } = await openMenu(page, 'Media/Stills');
      await expectTriggerOpenThenRest(page, trigger, menu, looks, theme, `share "Media/Stills" (${theme})`);
    });

    test(`McBrowser "Storage policy" rule menu: "Move up"/"Move down" are muted when disabled, "Remove" is rose, and the trigger shows the open state (${theme})`, async ({ page }) => {
      await mountMenus(page, theme);
      await page.goto('/?tab=mcbrowser');
      await page.getByRole('tab', { name: 'Storage policy', exact: true }).click();
      const looks = await filesLooks(page, theme);
      const { trigger, menu } = await openMenu(page, 'Rule 1');
      for (const name of ['Move up', 'Move down']) {
        const item = menu.getByRole('button', { name, exact: true });
        await expectDisabledLook(page, item, looks, theme, `McBrowser "${name}" on the only rule (${theme})`);
      }
      const remove = menu.getByRole('button', { name: 'Remove', exact: true });
      await expect(remove).toBeEnabled();
      expect((await lookOf(remove)).color, `McBrowser "Remove" (${theme}): rose`).toBe(looks.danger);
      await expectTriggerOpenThenRest(page, trigger, menu, looks, theme, `McBrowser "Rule 1" (${theme})`);
    });
  }
});

// ------------------------------------------------------------------ Issue #24 follow-ups
// Covers Code C2/C4, Screen S2–S17 / S19, and N1 preview & error states.
test.describe('issue #24 follow-ups: C2, C4, S2–S19, and N1 previews/states', () => {
  const TINY_PNG = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
    'base64',
  );
  const TINY_WEBM = Buffer.from(
    'GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYECGFOAZwEAAAAAAAK7EU2bdLpNu4tTq4QVSalmU6yBoU27i1OrhBZUrmtTrIHWTbuMU6uEElTDZ1OsggEkTbuMU6uEHFO7a1OsggKl7AEAAAAAAABZAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAVSalmsCrXsYMPQkBNgIxMYXZmNjEuNy4xMDNXQYxMYXZmNjEuNy4xMDNEiYhAeQAAAAAAABZUrmvJrgEAAAAAAABA14EBc8WI4WLyfwihkQScgQAitZyDdW5kiIEAhoVWX1ZQOIOBASPjg4QF9eEA4JGwggFAuoG0moECVbCEVbmBARJUw2f7c3OfY8CAZ8iZRaOHRU5DT0RFUkSHjExhdmY2MS43LjEwM3Nz1mPAi2PFiOFi8n8IoZEEZ8ihRaOHRU5DT0RFUkSHlExhdmM2MS4xOS4xMDEgbGlidnB4Z8ihRaOIRFVSQVRJT05Eh5MwMDowMDowMC40MDAwMDAwMDAAH0O2dUD754EAo0CYgQAAgFAPAJ0BKkABtAAARwiFhYiFhIgCAgJ1qgIGZmT3BoFkn2vbmyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eyc4eycuAP7++Y1/3BmfV2OHzfY9mOCjnYEAZACxAgABEBAAGAAYWC/0AAiABDNfrXJPlYAAo52BAMgAsQIAARAQABgAGFgv9AAIgAQzX61yT5WAAKOdgQEsALECAAEQEAAYABhYL/QACIAEM1+tck+VgAAcU7trkbuPs4EAt4r3gQHxggGk8IED',
    'base64',
  );
  const tinyWav = () => {
    const samples = 800;
    const wav = Buffer.alloc(44 + samples * 2);
    wav.write('RIFF', 0);
    wav.writeUInt32LE(wav.length - 8, 4);
    wav.write('WAVEfmt ', 8);
    wav.writeUInt32LE(16, 16);
    wav.writeUInt16LE(1, 20);
    wav.writeUInt16LE(1, 22);
    wav.writeUInt32LE(8000, 24);
    wav.writeUInt32LE(16000, 28);
    wav.writeUInt16LE(2, 32);
    wav.writeUInt16LE(16, 34);
    wav.write('data', 36);
    wav.writeUInt32LE(samples * 2, 40);
    return wav;
  };
  const TINY_PDF = Buffer.from(
    '%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Count 1/Kids[3 0 R]>>endobj\n3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]>>endobj\nxref\n0 4\n0000000000 65535 f \n0000000009 00000 n \n0000000054 00000 n \n0000000105 00000 n \ntrailer<</Size 4/Root 1 0 R>>\nstartxref\n173\n%%EOF\n',
    'utf-8',
  );

  async function openTextEditor(page: Page, content: string) {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) =>
      route.fulfill({
        status: 200,
        headers: { etag: '"sha256-v1"' },
        contentType: 'application/json',
        body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content, etag: '"sha256-v1"' }),
      }),
    );
    await page.goto('/?tab=mcbrowser');
    await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Code editor' });
    await expect(dialog).toBeVisible();
    const textarea = dialog.getByLabel('Editor text', { exact: true });
    await expect(textarea).toHaveValue(content);
    return {
      dialog,
      textarea,
      status: dialog.locator('.af-fx-ed-foot-msg'),
      chip: dialog.getByRole('status').filter({ hasText: /^(Saved|Unsaved changes)$/ }),
      undo: dialog.locator('button[aria-label="Undo"]'),
    };
  }

  test('C2: Replace all reports "No matches" and "No changes" cleanly and shares the 10 MiB limit on small and large files', async ({ page }) => {
    test.setTimeout(90_000);
    // Worker path (<= 256 KiB)
    {
      const small = 'alpha\nbravo\n';
      const { dialog, textarea, status, chip, undo } = await openTextEditor(page, small);
      await dialog.getByRole('button', { name: /^Find \/ replace$/i }).click();
      const findInput = dialog.getByLabel('Find', { exact: true });
      const replaceInput = dialog.getByLabel('Replace', { exact: true });
      const replaceAll = dialog.getByRole('button', { name: 'Replace all', exact: true });

      await findInput.fill('missing-token');
      await replaceInput.fill('replacement');
      await replaceAll.click();
      await expect(status).toHaveText('No matches');
      await expect(chip).toHaveText('Saved');
      await expect(undo).toBeDisabled();

      await findInput.fill('alpha');
      await replaceInput.fill('alpha');
      await replaceAll.click();
      await expect(status).toHaveText('No changes');
      await expect(chip).toHaveText('Saved');
      await expect(undo).toBeDisabled();
      await expect(textarea).toHaveValue(small);
      await dialog.getByRole('button', { name: 'Editor tools', exact: true }).click();
      await expect(dialog.getByRole('button', { name: 'Undo', exact: true })).toBeDisabled();
    }

    // Worker growth past 256 KiB succeeds; growth past 10 MiB shows "Editor limit is 10 MiB".
    {
      const code200k = 'a'.repeat(200 * 1024);
      const { dialog, textarea, status } = await openTextEditor(page, code200k);
      await dialog.getByRole('button', { name: /^Find \/ replace$/i }).click();
      const findInput = dialog.getByLabel('Find', { exact: true });
      const replaceInput = dialog.getByLabel('Replace', { exact: true });
      const replaceAll = dialog.getByRole('button', { name: 'Replace all', exact: true });

      await findInput.fill('a');
      await replaceInput.fill('ab');
      await replaceAll.click();
      await expect(status).toHaveText(`Replaced ${(200 * 1024).toString()} matches`);
      expect((await textarea.inputValue()).length).toBe(400 * 1024);

      // In-place path (> 256 KiB now): "No matches", "No changes", and 10 MiB guard.
      await findInput.fill('zzz');
      await replaceAll.click();
      await expect(status).toHaveText('No matches');

      await findInput.fill('ab');
      await replaceInput.fill('ab');
      await replaceAll.click();
      await expect(status).toHaveText('No changes');

      await replaceInput.fill('x'.repeat(64));
      await replaceAll.click();
      await expect(status).toHaveText('Editor limit is 10 MiB');
      expect((await textarea.inputValue()).length).toBe(400 * 1024);
    }
  });

  test('C4 & S11: list rows avoid false extension dimming / uppercase fake types and root mount shows "Mounted at /"', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const proseName = 'Meeting notes 12.3 with the whole team';
    const buildName = 'release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed';
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) =>
      json(route, {
        path: '',
        entries: [
          { name: 'atlas-cluster-policy.toml', path: 'atlas-cluster-policy.toml', kind: 'file', size: 4820, modified: '2026-12-03T10:11:00Z' },
          { name: proseName, path: proseName, kind: 'file', size: 1200, modified: '2026-12-03T10:11:00Z' },
          { name: buildName, path: buildName, kind: 'file', size: 2400, modified: '2026-12-03T10:11:00Z' },
        ],
      }),
    );
    await page.route(/\/api\/v1\/auth\/system\/metrics$/, (route) =>
      json(route, {
        cpu_usage: 18.2,
        memory: { used: 12, total: 64 },
        network: { down: '12.3MB/s', up: '1.4MB/s' },
        disk_io: { read_bytes_sec: 1048576, write_bytes_sec: 524288 },
        disks: [{ mount_point: '/', total_gb: 4000, used_gb: 1500, used_pct: 37.5 }],
      }),
    );
    await page.route(/\/api\/v1\/auth\/fileshare(?:\?.*)?$/, (route) =>
      json(route, {
        path: '/srv/media',
        files: [
          { name: 'atlas-cluster-policy.toml', size: 4820, modTime: '2026-12-03T10:11:00Z', extension: 'toml', isDir: false },
          { name: proseName, size: 1200, modTime: '2026-12-03T10:11:00Z', extension: '3 with the whole team', isDir: false },
          { name: buildName, size: 2400, modTime: '2026-12-03T10:11:00Z', extension: '', isDir: false },
        ],
      }),
    );

    await page.goto('/?tab=mcbrowser');
    for (const [name, extCount] of [[proseName, 0], [buildName, 0], ['atlas-cluster-policy.toml', 1]] as const) {
      const btn = page.getByRole('button', { name: `File ${name}`, exact: true });
      await expect(btn).toBeVisible();
      await expect(btn.locator('.af-fx-ext')).toHaveCount(extCount);
    }

    await page.goto('/?tab=fileshare');
    for (const [name, extCount, typeCell] of [
      [proseName, 0, 'File'],
      [buildName, 0, 'File'],
      ['atlas-cluster-policy.toml', 1, 'TOML'],
    ] as const) {
      const link = page.getByRole('link', { name: `Download ${name}`, exact: true });
      await expect(link).toBeVisible();
      await expect(link.locator('.af-fx-ext')).toHaveCount(extCount);
      await expect(link.locator('xpath=ancestor::tr[1]').locator('.c-type')).toHaveText(typeCell);
    }

    await page.getByRole('button', { name: 'Storage and upload limits', exact: true }).click();
    const mountMeta = page.locator('.af-fs-limits .af-fs-limit-meta', { hasText: 'Mounted at /' });
    await expect(mountMeta).toBeVisible();
    await expect(mountMeta).not.toHaveClass(/\baf-fx-mono\b/);
    await expect(page.locator('.af-fs-limits .af-fs-limit-meta').filter({ hasText: /^\/$/ })).toHaveCount(0);
    await expectNoCspViolations(page, 'C4 & S11 list rows and root mount');
  });

  test('S2–S5, S10, S14, S19#3/#8: dialogs, neutral tools, audit alignment/selects, editor room, error callout title, policy tone', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/usage(?:\?.*)?$/, (route) =>
      route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ error: 'USAGE_DOWN', message: 'Usage backend offline' }) }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/policy(?:\/\d+)?(?:\?.*)?$/, (route) =>
      json(route, {
        user_id: 1,
        scope: 'private',
        permissions: { ...FULL_PERMISSIONS, delete: false },
        rules: [{ path: 'Backups', allow: true, regex: false }],
      }),
    );

    // S19#3: usage-failure callout title + S4 neutral expanded buttons.
    await page.goto('/?tab=mcbrowser');
    const usageErr = page.getByTestId('mcbrowser-meta-error');
    await expect(usageErr.locator('.af-fx-callout-title')).toHaveText("Couldn't load storage usage");

    const neutral = await page.locator('[data-ui="v2"].af-files').evaluate((root) => {
      const s = document.createElement('span');
      root.append(s);
      s.style.backgroundColor = 'var(--af-v2-surface-3)';
      const s3 = getComputedStyle(s).backgroundColor;
      s.style.backgroundColor = 'var(--af-v2-accent-soft)';
      const acc = getComputedStyle(s).backgroundColor;
      s.remove();
      return { s3, acc };
    });
    for (const name of ['Recursive search', 'Folder tools']) {
      const btn = page.getByRole('button', { name, exact: true });
      await btn.click();
      await settle(page);
      const bg = await btn.evaluate((el) => getComputedStyle(el).backgroundColor);
      expect(bg, `${name} expanded background is neutral`).toBe(neutral.s3);
      expect(bg, `${name} expanded background is not accent-soft`).not.toBe(neutral.acc);
    }

    // S2 & S3: Rename dialog closed disclosure & header alignment vs Create public share / Share link ready.
    await page.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true }).check({ force: true });
    await page.getByRole('button', { name: 'Rename', exact: true }).click();
    const renameDialog = page.getByRole('dialog', { name: 'File operation', exact: true });
    await expect(renameDialog).toBeVisible();
    const disc = renameDialog.locator('details.af-fx-disc-sm');
    await expect(disc).toBeVisible();
    await expect(disc).not.toHaveAttribute('open', '');
    await disc.locator('summary').click();
    await expect(disc).toContainText('No results yet');
    const renameHead = await renameDialog.evaluate((d) => {
      const t = d.querySelector('.af-mcb-op-kind')!.getBoundingClientRect();
      const x = d.querySelector('.af-mcb-op-head > button')!.getBoundingClientRect();
      const db = d.getBoundingClientRect();
      return { titleY: t.top + t.height / 2 - db.top, closeY: x.top + x.height / 2 - db.top, closeRight: db.right - x.right };
    });
    expect(Math.abs(renameHead.titleY - renameHead.closeY)).toBeLessThanOrEqual(1.5);
    await renameDialog.getByRole('button', { name: 'Close dialog', exact: true }).click();

    await page.getByRole('tab', { name: 'Audit events', exact: true }).click();
    await page.waitForSelector('.af-fx-queue-empty');
    // S14: Status "All" hugs its label + S5 panel alignment
    const auditGeom = await page.evaluate(() => {
      const statusLbl = document.querySelector('.af-fx-events-filters .af-fx-filter-select')!;
      const eventsPanel = document.querySelector('.af-fx-events-panel')!;
      const queuePanel = document.querySelector('.af-fx-queue-panel')!;
      const trunc = document.querySelector('.af-fx-events-panel .af-fx-head');
      const filters = document.querySelector('.af-fx-events-filters');
      const qHead = document.querySelector('.af-fx-q-head');
      return {
        statusW: statusLbl.getBoundingClientRect().width,
        eventsRight: eventsPanel.getBoundingClientRect().right,
        queueRight: queuePanel.getBoundingClientRect().right,
        headRight: trunc?.getBoundingClientRect().right ?? 0,
        filtersRight: filters?.getBoundingClientRect().right ?? 0,
        qHeadRight: qHead?.getBoundingClientRect().right ?? 0,
      };
    });
    expect(auditGeom.statusW, 'Audit Status "All" control hugs label (< 125px)').toBeLessThan(125);
    expect(Math.abs(auditGeom.eventsRight - auditGeom.queueRight)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(auditGeom.headRight - auditGeom.qHeadRight)).toBeLessThanOrEqual(1.5);

    // S3 Share headers, S19#7 empty cell faint tone & S19#8 Denied amber dot
    await page.route(/\/api\/v1\/auth\/mcbrowser\/audit-events(?:\?.*)?$/, (route) =>
      json(route, {
        events: [
          {
            event_id: 'evt-share-empty',
            timestamp: '2026-12-03T10:00:00Z',
            user_id: 2,
            username: '',
            trigger: 'public_share_create',
            relative_path: '',
            status: 'pending',
          },
        ],
        total: 1,
        truncated: false,
      }),
    );
    await page.goto('/?tab=fileshare');
    await page.getByRole('tab', { name: 'Share policy', exact: true }).click();
    await expect(page.locator('.af-fx-perm-item.af-fx-perm-no[data-tone="warn"]').first()).toBeVisible();
    await expect(page.locator('.af-fx-perm-item[data-tone="bad"]')).toHaveCount(0);
    await page.getByRole('tab', { name: 'Audit log', exact: true }).click();
    await expect(page.locator('.af-fx-audit-panel tbody tr').first().locator('td.af-fx-faint')).toHaveCount(2);

    await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
      route.request().method() === 'POST'
        ? json(route, {
            share: {
              id: 'shr-created-s3',
              path: 'Movies/clip.mp4',
              name: 'clip.mp4',
              is_directory: false,
              password_required: false,
              expires_at: null,
              allow_download: true,
              created_at: '2026-12-05T10:00:00Z',
              url: '/share?token=AfCreated52d1ExampleToken0123456789ABCDEFGH',
            },
          })
        : route.fallback(),
    );
    await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
    await page.getByRole('button', { name: 'Create share', exact: true }).first().click();
    const shareDlg = page.getByRole('dialog', { name: 'Create public share', exact: true });
    await expect(shareDlg).toBeVisible();
    const shareHead = await shareDlg.evaluate((d) => {
      const t = d.querySelector('.af-dialog-title')!.getBoundingClientRect();
      const x = d.querySelector('.af-modal-head > button')!.getBoundingClientRect();
      const db = d.getBoundingClientRect();
      return { titleY: t.top + t.height / 2 - db.top, closeY: x.top + x.height / 2 - db.top, closeRight: db.right - x.right };
    });
    expect(Math.abs(shareHead.titleY - renameHead.titleY)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(shareHead.closeY - renameHead.closeY)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(shareHead.closeRight - renameHead.closeRight)).toBeLessThanOrEqual(1.5);
    await shareDlg.getByLabel('File or folder path', { exact: true }).fill('Movies/clip.mp4');
    await shareDlg.getByRole('button', { name: 'Create share', exact: true }).click();
    const readyDlg = page.getByRole('dialog', { name: 'Share link ready', exact: true });
    await expect(readyDlg).toBeVisible();
    const readyHead = await readyDlg.evaluate((d) => {
      const t = d.querySelector('.af-dialog-title')!.getBoundingClientRect();
      const x = d.querySelector('.af-modal-head > button')!.getBoundingClientRect();
      const db = d.getBoundingClientRect();
      return { titleY: t.top + t.height / 2 - db.top, closeY: x.top + x.height / 2 - db.top, closeRight: db.right - x.right };
    });
    expect(Math.abs(readyHead.titleY - renameHead.titleY)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(readyHead.closeY - renameHead.closeY)).toBeLessThanOrEqual(1.5);
    expect(Math.abs(readyHead.closeRight - renameHead.closeRight)).toBeLessThanOrEqual(1.5);

    // S10: Short file in editor has bottom room >= 12px above footer at scroll-top
    await page.setViewportSize({ width: 1920, height: 1080 });
    const shortContent = Array.from({ length: 27 }, (_, i) => `key_${i + 1} = ${i + 1}`).join('\n');
    const { dialog: edDlg } = await openTextEditor(page, shortContent);
    const room = await edDlg.evaluate((d) => {
      const pre = d.querySelector('.af-editor-highlight')!;
      const foot = d.querySelector('.af-fx-ed-foot')!;
      const r = document.createRange();
      r.selectNodeContents(pre);
      const textBottom = r.getBoundingClientRect().bottom;
      return { gap: foot.getBoundingClientRect().top - textBottom };
    });
    expect(room.gap).toBeGreaterThanOrEqual(12);
    await expectNoCspViolations(page, 'S2-S5 S10 S14 S19 desktop checks');
  });

  test('S1, S7, S9, S13, S17: 390px phone editor, row actions, search placeholder, and storage policy tap targets', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) =>
      route.fulfill({
        status: 200,
        headers: { etag: '"sha256-v1"' },
        contentType: 'application/json',
        body: JSON.stringify({ path: 'atlas-cluster-policy.toml', content: 'alpha = 1\nbravo = 2\n', etag: '"sha256-v1"' }),
      }),
    );

    // S17 phone search input fits placeholder without clipping
    await page.goto('/?tab=mcbrowser');
    const searchFit = await page.locator('.af-mcb-search').evaluate((el) => {
      const inp = el as HTMLInputElement;
      return { client: inp.clientWidth, scroll: inp.scrollWidth, placeholder: inp.placeholder };
    });
    expect(searchFit.client).toBeGreaterThan(220);

    // S13 storage policy phone tap targets >= 44px
    await page.getByRole('tab', { name: 'Storage policy', exact: true }).click();
    for (const label of ['Allow', 'Regular expression']) {
      const box = await page.locator('.af-fx-rule-ck', { hasText: label }).first().boundingBox();
      expect(box?.height, `${label} checkbox row height >= 44`).toBeGreaterThanOrEqual(44);
    }
    const permBox = await page.locator('.af-fx-perm-ck').first().boundingBox();
    expect(permBox?.height, 'permission checkbox height >= 44').toBeGreaterThanOrEqual(44);

    // S1 & S7 phone editor shows ETag guarded and narrow gutter
    await page.getByRole('tab', { name: 'Workspace', exact: true }).click();
    await page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Code editor' });
    await expect(dialog.locator('.af-fx-ed-meta')).toBeVisible();
    await expect(dialog.locator('.af-fx-ed-meta')).toContainText('ETag guarded');
    const gutterBox = await dialog.locator('.af-editor-gutter').boundingBox();
    expect(gutterBox?.width, 'phone gutter width narrowed').toBeLessThanOrEqual(36);
    await dialog.getByRole('button', { name: 'Close dialog', exact: true }).click();

    // S9 File Share phone row actions >= 44px apart centre-to-centre
    await page.goto('/?tab=fileshare');
    const row = page.locator('.af-fs-table tbody tr:not(.af-fx-dir)').first();
    const dlBox = await row.locator('.af-fs-dl-slot').boundingBox();
    const menuBox = await row.locator('.af-menu-trigger').first().boundingBox();
    expect(dlBox, 'phone file row download slot present').not.toBeNull();
    expect(menuBox, 'phone file row menu trigger present').not.toBeNull();
    if (dlBox && menuBox) {
      const dist = Math.hypot((menuBox.x + menuBox.width / 2) - (dlBox.x + dlBox.width / 2), (menuBox.y + menuBox.height / 2) - (dlBox.y + dlBox.height / 2));
      expect(dist, 'row action buttons >= 44px apart').toBeGreaterThanOrEqual(43.5);
    }
    await expectNoHorizontalOverflow(page, 'phone S1/S7/S9/S13/S17');
    await expectNoCspViolations(page, 'phone S1/S7/S9/S13/S17');
  });

  test('N1: CSV, EPUB, PDF, audio, video previews, expired share row, quota meters, search error, and phone grid/preview', async ({ page }) => {
    test.setTimeout(90_000);
    await page.setViewportSize({ width: 1440, height: 900 });
    await mountFilesV2Mocks(page, { theme: 'dark' });
    const entries = [
      { name: 'telemetry.csv', path: 'telemetry.csv', kind: 'file', size: 256, modified: '2026-12-03T10:11:00Z' },
      { name: 'handbook.epub', path: 'handbook.epub', kind: 'file', size: 4096, modified: '2026-12-03T10:11:00Z' },
      { name: 'manual.pdf', path: 'manual.pdf', kind: 'file', size: 8192, modified: '2026-12-03T10:11:00Z' },
      { name: 'chime.wav', path: 'chime.wav', kind: 'file', size: tinyWav().length, modified: '2026-12-03T10:11:00Z' },
      { name: 'clip.webm', path: 'clip.webm', kind: 'file', size: TINY_WEBM.length, modified: '2026-12-03T10:11:00Z' },
      { name: 'diagram.png', path: 'diagram.png', kind: 'file', size: 2048, modified: '2026-12-03T10:11:00Z' },
    ];
    await page.route(/\/api\/v1\/auth\/mcbrowser\/entries(?:\?.*)?$/, (route) => json(route, { path: '', entries }));
    await page.route(/\/api\/v1\/auth\/mcbrowser\/csv\?/, (route) =>
      route.fulfill({ status: 200, contentType: 'text/csv; charset=utf-8', body: 'host,status\nnode-1,healthy\nnode-2,degraded\n' }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/epub\?/, (route) =>
      json(route, { path: 'handbook.epub', title: 'Operator Handbook', author: 'AetherFlow', language: 'en', description: 'Guide', chapters: [{ title: 'Ch 1', paragraphs: ['Hello handbook.'], text: 'Hello handbook.' }] }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/(?:media|preview\/big|preview\/thumb)\?/, (route) => {
      const p = new URL(route.request().url()).searchParams.get('path') || '';
      if (p.endsWith('.wav')) return route.fulfill({ status: 200, contentType: 'audio/wav', body: tinyWav() });
      if (p.endsWith('.webm')) return route.fulfill({ status: 200, contentType: 'video/webm', body: TINY_WEBM });
      if (p.endsWith('.pdf')) return route.fulfill({ status: 200, contentType: 'application/pdf', body: TINY_PDF });
      return route.fulfill({ status: 200, contentType: 'image/png', body: TINY_PNG });
    });
    await page.route(/\/api\/v1\/auth\/mcbrowser\/media-info\?/, (route) =>
      json(route, { path: 'diagram.png', content_type: 'image/png', size: 2048, resolution: { width: 640, height: 480 }, subtitles: [] }),
    );

    // Warning quota (92.5%) & recursive search error
    await page.route(/\/api\/v1\/auth\/mcbrowser\/usage(?:\?.*)?$/, (route) =>
      json(route, { used_bytes: Math.round(3.7 * 1024 ** 4), quota_bytes: 4 * 1024 ** 4, status: 'active' }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/search(?:\?.*)?$/, (route) =>
      route.fulfill({ status: 503, contentType: 'application/json', body: JSON.stringify({ message: 'Recursive search index offline.' }) }),
    );
    await page.route(/\/api\/v1\/auth\/mcbrowser\/shares(?:\?.*)?$/, (route) =>
      json(route, {
        shares: [{
          id: SHARE_UUID,
          path: 'Documents/expired.md',
          name: 'expired.md',
          is_directory: false,
          password_required: false,
          expires_at: '2020-01-01T00:00:00Z',
          allow_download: true,
          created_at: '2019-12-01T00:00:00Z',
        }],
      }),
    );

    await page.goto('/?tab=mcbrowser');
    await expect(page.locator('.af-fx-meter[data-tone="warn"]')).toBeVisible();

    await page.getByRole('button', { name: 'Recursive search', exact: true }).click();
    await page.locator('#mcbrowser-recursive-search input[type="search"]').fill('logs');
    await page.getByRole('button', { name: 'Search recursively', exact: true }).click();
    await expect(page.locator('#mcbrowser-recursive-search .af-fx-callout[data-tone="bad"]')).toContainText('Recursive search index offline.');

    // Preview CSV, EPUB, PDF, audio, video
    for (const [name, sel] of [
      ['telemetry.csv', '.af-fx-mp-csv'],
      ['handbook.epub', '.af-fx-mp-epub-book'],
      ['manual.pdf', '.af-fx-mp-doc'],
      ['chime.wav', 'audio.af-fx-mp-audio'],
      ['clip.webm', 'video.af-fx-mp-video'],
    ] as const) {
      await page.getByRole('button', { name: `File ${name}`, exact: true }).click();
      const dlg = page.getByRole('dialog', { name: 'Media preview', exact: true });
      await expect(dlg.locator(sel)).toBeVisible();
      await dlg.getByRole('button', { name: 'Close dialog', exact: true }).click();
    }

    // Exceeded quota meter (>= 100%)
    await page.route(/\/api\/v1\/auth\/mcbrowser\/usage(?:\?.*)?$/, (route) =>
      json(route, { used_bytes: Math.round(4.2 * 1024 ** 4), quota_bytes: 4 * 1024 ** 4, status: 'exceeded' }),
    );
    await page.goto('/?tab=mcbrowser');
    await expect(page.locator('.af-fx-meter[data-tone="bad"]')).toBeVisible();

    // Phone grid + phone media preview
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByRole('button', { name: 'Folder tools', exact: true }).click();
    await page.getByRole('button', { name: 'Grid', exact: true }).click();
    await expect(page.locator('.af-mcb-tile').first()).toBeVisible();
    await expectNoHorizontalOverflow(page, 'N1 phone grid');
    await page.getByRole('button', { name: 'File diagram.png', exact: true }).click();
    await expect(page.getByRole('dialog', { name: 'Media preview', exact: true }).locator('img')).toBeVisible();
    await expectNoHorizontalOverflow(page, 'N1 phone preview');

    // Expired share row
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/?tab=fileshare');
    await page.getByRole('tab', { name: 'Public share links', exact: true }).click();
    await expect(page.locator('.af-fs-links-tbl .af-fs-exp-cell .af-v2-chip', { hasText: 'Expired' }).first()).toBeVisible();
    await expectNoCspViolations(page, 'N1 previews and states');
  });
});
