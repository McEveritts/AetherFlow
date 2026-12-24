#!/usr/bin/env node
/**
 * AetherFlow v4.0.1 — Annotated Step-by-Step Guide Screenshot Capture Script
 *
 * Drives the real compiled Leptos/WASM UI with Playwright against deterministic
 * synthetic fixtures, injects a non-destructive HTML/SVG callout overlay
 * (dimming mask, 3px brand highlight rings, numbered circular badges, and
 * subtle connector lines), crops to the relevant UI context, and optimizes
 * every PNG below 600 KiB.
 *
 * Usage:
 *   node scripts/docs/capture_guides.mjs
 *   node scripts/docs/capture_guides.mjs --dist /path/to/web/dist
 *   node scripts/docs/capture_guides.mjs --guides quickstart,marketplace
 *   node scripts/docs/capture_guides.mjs --guides peer-pairing/02-open-window
 */

import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  REPO_ROOT,
  VIEWPORT,
  loadPlaywright,
  resolveWebDist,
  startStaticServer,
  buildFixtures,
  installMocks,
  waitForSettle,
  waitForMarkdownRendered,
  parkPointer,
  optimizePng,
  commandExists,
} from './capture_screenshots.mjs';

const __filename = fileURLToPath(import.meta.url);

// The dashboard has no cards: content sits on the page in sections, tiles and
// rows. These XPath helpers find the nearest such container around a control.
const hasClass = (name) => `contains(concat(" ",normalize-space(@class)," ")," ${name} ")`;
const SECTION_ANCESTOR = `xpath=ancestor-or-self::*[${hasClass('af-section')} or ${hasClass('af-v2-section')}][1]`;
const ROW_ANCESTOR = `xpath=ancestor::*[${hasClass('af-row')} or ${hasClass('af-v2-row')}][1]`;
const SURFACE_ANCESTOR = `xpath=ancestor::*[${hasClass('af-section')} or ${hasClass('af-v2-section')} or ${hasClass('af-tile')} or ${hasClass('af-v2-tile')} or ${hasClass('af-row')} or ${hasClass('af-v2-row')} or ${hasClass('af-v2-callout')} or ${hasClass('af-svc-card')} or ${hasClass('af-mkt-card')} or ${hasClass('af-v2-panel')}][1]`;

// Group Marketplace cards into visual grid rows so crops frame an entire row cleanly.
async function gridRowCards(page, rowIndex = 0) {
  const cards = page.locator('#main-content article.af-mkt-card');
  const count = await cards.count();
  const rows = [];
  for (let i = 0; i < count; i += 1) {
    const box = await cards.nth(i).boundingBox().catch(() => null);
    if (!box) continue;
    const rowY = Math.round(box.y / 8) * 8;
    let row = rows.find((entry) => entry.y === rowY);
    if (!row) {
      row = { y: rowY, items: [] };
      rows.push(row);
    }
    row.items.push(cards.nth(i));
  }
  rows.sort((a, b) => a.y - b.y);
  return rows[rowIndex]?.items ?? [];
}

// Rows and tiles show one action; the rest are in the "More actions" menu.
// Opens that menu so a guide step can point at an item inside it.
async function openActionMenu(container) {
  const trigger = container.locator('.af-menu-trigger').first();
  await trigger.scrollIntoViewIfNeeded();
  await trigger.click();
  const menu = container.page().locator('.af-menu:popover-open').first();
  await menu.waitFor({ state: 'visible', timeout: 5_000 });
  return menu;
}

// Click a row or tile action. When the action lives inside a "More actions"
// menu that is still closed, open the menu first.
async function clickAction(target) {
  const menuId = await target.evaluate((element) => {
    const menu = element.closest('[popover]');
    return menu && !menu.matches(':popover-open') ? menu.id : null;
  });
  if (menuId) {
    await target.page().locator(`[popovertarget="${menuId}"]`).click();
  }
  await target.click();
}

function parseArgs(argv) {
  const opts = {
    dist: process.env.AETHERFLOW_WEB_DIST || '',
    out: path.join(REPO_ROOT, 'docs', 'assets', 'guides'),
    release: 'v4.0.1',
    guides: null,
    optimize: true,
    keepTemp: false,
  };
  for (let i = 2; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--dist' && argv[i + 1]) {
      opts.dist = path.resolve(argv[++i]);
    } else if (arg === '--out' && argv[i + 1]) {
      opts.out = path.resolve(argv[++i]);
    } else if (arg === '--release' && argv[i + 1]) {
      opts.release = argv[++i];
    } else if (arg === '--guides' && argv[i + 1]) {
      opts.guides = argv[++i].split(',').map((s) => s.trim()).filter(Boolean);
    } else if (arg === '--no-optimize') {
      opts.optimize = false;
    } else if (arg === '--keep-temp') {
      opts.keepTemp = true;
    } else if (arg === '--help' || arg === '-h') {
      console.log(`Usage: node scripts/docs/capture_guides.mjs [options]

Options:
  --dist <dir>       Path to compiled web/dist directory
  --out <dir>        Output directory (default: docs/assets/guides)
  --release <tag>    GitHub release tag to download if web/dist is absent (default: v4.0.1)
  --guides <list>    Comma-separated guide slugs or guide/step IDs (default: all 33 steps)
  --no-optimize      Skip PNG optimization step
  --help             Show this message
`);
      process.exit(0);
    }
  }
  return opts;
}

function clamp(v, min, max) {
  return Math.max(min, Math.min(max, v));
}

function unionBoxes(boxes) {
  const valid = boxes.filter(Boolean);
  if (valid.length === 0) return null;
  let x1 = Infinity;
  let y1 = Infinity;
  let x2 = -Infinity;
  let y2 = -Infinity;
  for (const b of valid) {
    x1 = Math.min(x1, b.x);
    y1 = Math.min(y1, b.y);
    x2 = Math.max(x2, b.x + b.width);
    y2 = Math.max(y2, b.y + b.height);
  }
  return { x: x1, y: y1, width: x2 - x1, height: y2 - y1 };
}

async function resolveTargetBox(target) {
  if (target.box) return target.box;
  if (target.locators && target.locators.length > 0) {
    const boxes = [];
    for (const loc of target.locators) {
      await loc.waitFor({ state: 'visible', timeout: 15_000 });
      const b = await loc.boundingBox();
      if (b) boxes.push(b);
    }
    return unionBoxes(boxes);
  }
  if (target.locator) {
    await target.locator.waitFor({ state: 'visible', timeout: 15_000 });
    return target.locator.boundingBox();
  }
  return null;
}

function sameBox(a, b) {
  if (!a || !b) return a === b;
  return ['x', 'y', 'width', 'height'].every((k) => Math.abs(a[k] - b[k]) <= 0.5);
}

/**
 * Resolves every annotation box, then re-measures until two passes agree, so a late layout
 * shift (worker-rendered Markdown, an auto-scroll) cannot leave a ring framed against the
 * previous layout while the badge next to it is measured against the new one.
 */
async function resolveStableBoxes(page, annotations) {
  let previous = null;
  for (let attempt = 0; attempt < 12; attempt += 1) {
    const boxes = [];
    for (const ann of annotations) {
      boxes.push(await resolveTargetBox(ann));
    }
    if (previous && boxes.every((box, i) => sameBox(box, previous[i]))) {
      return boxes;
    }
    previous = boxes;
    await page.waitForTimeout(150);
  }
  console.warn('[guides] annotation boxes kept moving; using the last measurement');
  return previous || [];
}

function optimizeGuidePng(filePath) {
  let method = optimizePng(filePath);
  const maxBytes = 590 * 1024;
  if (fs.existsSync(filePath) && fs.statSync(filePath).size > maxBytes && commandExists('convert')) {
    const tmp = `${filePath}.tight.png`;
    const res = spawnSync('convert', [
      filePath,
      '-strip',
      '-dither', 'FloydSteinberg',
      '-colors', '160',
      '-define', 'png:compression-level=9',
      '-define', 'png:compression-filter=5',
      `PNG8:${tmp}`,
    ]);
    if (res.status === 0 && fs.existsSync(tmp) && fs.statSync(tmp).size < fs.statSync(filePath).size) {
      fs.renameSync(tmp, filePath);
      method = 'imagemagick-png8-160';
    } else {
      fs.rmSync(tmp, { force: true });
    }
  }
  return method;
}

/**
 * Injects an HTML/SVG callout overlay (dimming mask + brand highlight rings +
 * numbered circular badges + optional short connector lines), captures the
 * cropped PNG, removes the overlay, and optimizes the file below 600 KiB.
 */
async function annotateAndCrop(page, outPath, spec, optimize = true) {
  const {
    annotations = [],
    contextLocator = null,
    contextLocators = [],
    smallDialog = false,
    minWidth = smallDialog ? 760 : 1280,
    minHeight = smallDialog ? 420 : 520,
    padX = 56,
    padY = 56,
    dimOpacity = 0.45,
    clipOverride = null,
    keepPointer = false,
    // Optional: the crop never starts above this element's top edge - cropTopPad
    // (keeps a partial header line from peeking into the frame).
    cropTopLocator = null,
    cropTopPad = 0,
    // Optional: the crop never extends below this element's bottom edge + cropBottomPad
    // (keeps a partial lower card row from peeking into the frame).
    cropBottomLocator = null,
    cropBottomPad = 0,
    // Optional: the page content's left edge (the sidebar's right border). A crop whose
    // left edge would fall inside the sidebar cuts its labels mid-word, so it snaps to the
    // content edge when nothing annotated lies left of it, or else takes the whole sidebar.
    contentEdgeLocator = null,
  } = spec;

  if (!keepPointer) {
    await parkPointer(page);
  }

  const vp = page.viewportSize() || VIEWPORT;
  const badgeRadius = 18; // 36px circle
  const badgeGap = 14;
  const resolved = [];
  const stableBoxes = await resolveStableBoxes(page, annotations);

  for (const [index, ann] of annotations.entries()) {
    const rawBox = stableBoxes[index];
    if (!rawBox) {
      throw new Error(`Annotation #${ann.num} could not resolve a visible bounding box for ${outPath}`);
    }
    const pad = ann.pad ?? 6;
    const padX = ann.padX ?? pad;
    const padTop = ann.padTop ?? ann.padY ?? pad;
    const padBottom = ann.padBottom ?? ann.padY ?? pad;
    const rx = clamp(rawBox.x - padX, 4, vp.width - 8);
    const ry = clamp(rawBox.y - padTop, 4, vp.height - 8);
    const rw = clamp(rawBox.width + padX * 2, 16, vp.width - rx - 4);
    const rh = clamp(rawBox.height + padTop + padBottom, 16, vp.height - ry - 4);
    const rect = { x: rx, y: ry, width: rw, height: rh };

    const placement = ann.placement || 'top-left';
    let bx;
    let by;
    let ax;
    let ay;
    switch (placement) {
      case 'top-right':
        bx = rx + rw + badgeGap;
        by = ry - badgeGap;
        ax = rx + rw - 4;
        ay = ry + 4;
        break;
      case 'bottom-left':
        bx = rx - badgeGap;
        by = ry + rh + badgeGap;
        ax = rx + 4;
        ay = ry + rh - 4;
        break;
      case 'bottom-right':
        bx = rx + rw + badgeGap;
        by = ry + rh + badgeGap;
        ax = rx + rw - 4;
        ay = ry + rh - 4;
        break;
      case 'top':
        bx = rx + rw / 2;
        by = ry - badgeRadius - badgeGap;
        ax = rx + rw / 2;
        ay = ry;
        break;
      case 'bottom':
        bx = rx + rw / 2;
        by = ry + rh + badgeRadius + badgeGap;
        ax = rx + rw / 2;
        ay = ry + rh;
        break;
      case 'left':
        bx = rx - badgeRadius - badgeGap;
        by = ry + rh / 2;
        ax = rx;
        ay = ry + rh / 2;
        break;
      case 'right':
        bx = rx + rw + badgeRadius + badgeGap;
        by = ry + rh / 2;
        ax = rx + rw;
        ay = ry + rh / 2;
        break;
      case 'top-left-inside':
        bx = rx - 6;
        by = ry - 6;
        ax = rx;
        ay = ry;
        break;
      case 'top-left':
      default:
        bx = rx - badgeGap;
        by = ry - badgeGap;
        ax = rx + 4;
        ay = ry + 4;
        break;
    }

    if (ann.dx) bx += ann.dx;
    if (ann.dy) by += ann.dy;
    // Optional connector-anchor nudge (moves the leader-line end dot, not the ring).
    if (ann.adx) ax += ann.adx;
    if (ann.ady) ay += ann.ady;

    bx = clamp(bx, badgeRadius + 8, vp.width - badgeRadius - 8);
    by = clamp(by, badgeRadius + 8, vp.height - badgeRadius - 8);

    resolved.push({
      num: String(ann.num),
      rect,
      bx,
      by,
      ax,
      ay,
      arrow: ann.arrow !== false,
    });
  }

  // Gentle collision avoidance so adjacent badges never overlap.
  for (let pass = 0; pass < 4; pass += 1) {
    for (let i = 0; i < resolved.length; i += 1) {
      for (let j = i + 1; j < resolved.length; j += 1) {
        const a = resolved[i];
        const b = resolved[j];
        const dx = b.bx - a.bx;
        const dy = b.by - a.by;
        const dist = Math.hypot(dx, dy);
        const minDist = badgeRadius * 2 + 8;
        if (dist < minDist) {
          const shift = (minDist - dist) / 2 + 2;
          if (Math.abs(dx) >= Math.abs(dy)) {
            const sign = dx >= 0 ? 1 : -1;
            a.bx = clamp(a.bx - sign * shift, badgeRadius + 8, vp.width - badgeRadius - 8);
            b.bx = clamp(b.bx + sign * shift, badgeRadius + 8, vp.width - badgeRadius - 8);
          } else {
            const sign = dy >= 0 ? 1 : -1;
            a.by = clamp(a.by - sign * shift, badgeRadius + 8, vp.height - badgeRadius - 8);
            b.by = clamp(b.by + sign * shift, badgeRadius + 8, vp.height - badgeRadius - 8);
          }
        }
      }
    }
  }

  // Compute crop region from annotations + badges + optional context containers.
  const boxesToFrame = [];
  for (const r of resolved) {
    boxesToFrame.push(r.rect);
    boxesToFrame.push({
      x: r.bx - badgeRadius - 6,
      y: r.by - badgeRadius - 6,
      width: (badgeRadius + 6) * 2,
      height: (badgeRadius + 6) * 2,
    });
  }
  const allContextLocs = [
    ...(contextLocator ? [contextLocator] : []),
    ...contextLocators,
  ];
  for (const loc of allContextLocs) {
    const b = await loc.boundingBox().catch(() => null);
    if (b) boxesToFrame.push(b);
  }

  let clip;
  if (clipOverride) {
    clip = {
      x: Math.round(clamp(clipOverride.x, 0, vp.width - 10)),
      y: Math.round(clamp(clipOverride.y, 0, vp.height - 10)),
      width: Math.round(clamp(clipOverride.width, 200, vp.width - clamp(clipOverride.x, 0, vp.width - 10))),
      height: Math.round(clamp(clipOverride.height, 200, vp.height - clamp(clipOverride.y, 0, vp.height - 10))),
    };
  } else {
    const framed = unionBoxes(boxesToFrame);
    let x1 = framed.x - padX;
    let y1 = framed.y - padY;
    let x2 = framed.x + framed.width + padX;
    let y2 = framed.y + framed.height + padY;

    if (x2 - x1 < minWidth) {
      const cx = (x1 + x2) / 2;
      x1 = cx - minWidth / 2;
      x2 = cx + minWidth / 2;
    }
    if (y2 - y1 < minHeight) {
      const cy = (y1 + y2) / 2;
      y1 = cy - minHeight / 2;
      y2 = cy + minHeight / 2;
    }

    if (x1 < 0) {
      x2 = Math.min(vp.width, x2 - x1);
      x1 = 0;
    }
    if (x2 > vp.width) {
      x1 = Math.max(0, x1 - (x2 - vp.width));
      x2 = vp.width;
    }
    if (y1 < 0) {
      y2 = Math.min(vp.height, y2 - y1);
      y1 = 0;
    }
    if (y2 > vp.height) {
      y1 = Math.max(0, y1 - (y2 - vp.height));
      y2 = vp.height;
    }

    if (cropTopLocator) {
      const topBox = await cropTopLocator.boundingBox().catch(() => null);
      if (topBox) {
        const minAnnotatedTop = Math.min(
          ...resolved.flatMap((r) => [r.rect.y, r.by - badgeRadius - 6]),
        );
        const topTarget = Math.max(0, topBox.y - cropTopPad);
        if (topTarget > y1 && (cropTopPad === 0 || topTarget <= minAnnotatedTop)) {
          y1 = Math.min(topTarget, y2 - 200);
        }
      }
    }

    if (cropBottomLocator) {
      const bottomBox = await cropBottomLocator.boundingBox().catch(() => null);
      if (bottomBox) {
        const maxAnnotatedBottom = Math.max(
          ...resolved.flatMap((r) => [r.rect.y + r.rect.height, r.by + badgeRadius + 6]),
        );
        const bottomTarget = Math.min(vp.height, bottomBox.y + bottomBox.height + cropBottomPad);
        if (bottomTarget < y2 && bottomTarget >= maxAnnotatedBottom && bottomTarget >= y1 + 200) {
          y2 = bottomTarget;
        }
      }
    }

    if (contentEdgeLocator) {
      const edgeBox = await contentEdgeLocator.boundingBox().catch(() => null);
      const edge = edgeBox ? edgeBox.x : 0;
      if (edge > 0 && x1 > 0 && x1 < edge) {
        const annotatedLeft = Math.min(
          ...resolved.flatMap((r) => [r.rect.x, r.bx - badgeRadius - 6]),
        );
        x1 = annotatedLeft >= edge ? edge : 0;
      }
    }

    clip = {
      x: Math.round(x1),
      y: Math.round(y1),
      width: Math.round(x2 - x1),
      height: Math.round(y2 - y1),
    };
  }

  // Inject the SVG + HTML annotation overlay.
  // When an app <dialog open> is in the browser top layer, render the overlay
  // inside a transparent top-layer <dialog> opened via showModal() so rings
  // and numbered badges always render crisp and bright ABOVE modal dialogs.
  await page.evaluate(({ items, vw, vh, radius, dim }) => {
    const existing = document.getElementById('af-guide-overlay');
    if (existing) {
      if (existing.open && typeof existing.close === 'function') existing.close();
      existing.remove();
    }
    const existingStyle = document.getElementById('af-guide-overlay-style');
    if (existingStyle) existingStyle.remove();

    // An open "More actions" menu is a top-layer popover. A modal overlay would
    // close it, so the overlay joins the top layer as a manual popover instead.
    const openMenu = Boolean(document.querySelector('[popover]:popover-open'));
    const useTopLayer = !openMenu && Boolean(document.querySelector('dialog[open]'));
    if (useTopLayer) {
      const style = document.createElement('style');
      style.id = 'af-guide-overlay-style';
      style.textContent = '#af-guide-overlay::backdrop { background: transparent !important; }';
      document.head.appendChild(style);
    }

    const root = document.createElement(useTopLayer ? 'dialog' : 'div');
    root.id = 'af-guide-overlay';
    root.style.cssText = [
      'position:fixed',
      'inset:0',
      'margin:0',
      'padding:0',
      'border:none',
      'outline:none',
      'background:transparent',
      'max-width:none',
      'max-height:none',
      `width:${vw}px`,
      `height:${vh}px`,
      'pointer-events:none',
      'z-index:2147483647',
      'overflow:hidden',
    ].join(';');

    const ns = 'http://www.w3.org/2000/svg';
    const svg = document.createElementNS(ns, 'svg');
    svg.setAttribute('width', String(vw));
    svg.setAttribute('height', String(vh));
    svg.setAttribute('viewBox', `0 0 ${vw} ${vh}`);
    svg.style.cssText = 'position:absolute;inset:0;width:100%;height:100%;display:block;';

    const defs = document.createElementNS(ns, 'defs');
    const grad = document.createElementNS(ns, 'linearGradient');
    grad.setAttribute('id', 'af-guide-grad');
    grad.setAttribute('x1', '0%');
    grad.setAttribute('y1', '0%');
    grad.setAttribute('x2', '100%');
    grad.setAttribute('y2', '100%');
    const s1 = document.createElementNS(ns, 'stop');
    s1.setAttribute('offset', '0%');
    s1.setAttribute('stop-color', '#818cf8');
    const s2 = document.createElementNS(ns, 'stop');
    s2.setAttribute('offset', '55%');
    s2.setAttribute('stop-color', '#a855f7');
    const s3 = document.createElementNS(ns, 'stop');
    s3.setAttribute('offset', '100%');
    s3.setAttribute('stop-color', '#e879f9');
    grad.append(s1, s2, s3);
    defs.appendChild(grad);

    const glow = document.createElementNS(ns, 'filter');
    glow.setAttribute('id', 'af-ring-glow');
    glow.setAttribute('x', '-25%');
    glow.setAttribute('y', '-25%');
    glow.setAttribute('width', '150%');
    glow.setAttribute('height', '150%');
    const drop = document.createElementNS(ns, 'feDropShadow');
    drop.setAttribute('dx', '0');
    drop.setAttribute('dy', '0');
    drop.setAttribute('stdDeviation', '5');
    drop.setAttribute('flood-color', '#818cf8');
    drop.setAttribute('flood-opacity', '0.65');
    glow.appendChild(drop);
    defs.appendChild(glow);

    const mask = document.createElementNS(ns, 'mask');
    mask.setAttribute('id', 'af-dim-mask');
    const bg = document.createElementNS(ns, 'rect');
    bg.setAttribute('x', '0');
    bg.setAttribute('y', '0');
    bg.setAttribute('width', String(vw));
    bg.setAttribute('height', String(vh));
    bg.setAttribute('fill', 'white');
    mask.appendChild(bg);
    for (const item of items) {
      const cut = document.createElementNS(ns, 'rect');
      cut.setAttribute('x', String(item.rect.x));
      cut.setAttribute('y', String(item.rect.y));
      cut.setAttribute('width', String(item.rect.width));
      cut.setAttribute('height', String(item.rect.height));
      cut.setAttribute('rx', '12');
      cut.setAttribute('ry', '12');
      cut.setAttribute('fill', 'black');
      mask.appendChild(cut);
    }
    defs.appendChild(mask);
    svg.appendChild(defs);

    // Dimming layer outside highlight rings
    if (dim > 0) {
      const dimRect = document.createElementNS(ns, 'rect');
      dimRect.setAttribute('x', '0');
      dimRect.setAttribute('y', '0');
      dimRect.setAttribute('width', String(vw));
      dimRect.setAttribute('height', String(vh));
      dimRect.setAttribute('fill', `rgba(2, 6, 23, ${dim})`);
      dimRect.setAttribute('mask', 'url(#af-dim-mask)');
      svg.appendChild(dimRect);
    }

    // Highlight rings and short connector arrows
    for (const item of items) {
      const ring = document.createElementNS(ns, 'rect');
      ring.setAttribute('x', String(item.rect.x));
      ring.setAttribute('y', String(item.rect.y));
      ring.setAttribute('width', String(item.rect.width));
      ring.setAttribute('height', String(item.rect.height));
      ring.setAttribute('rx', '12');
      ring.setAttribute('ry', '12');
      ring.setAttribute('fill', 'rgba(99, 102, 241, 0.06)');
      ring.setAttribute('stroke', 'url(#af-guide-grad)');
      ring.setAttribute('stroke-width', '3');
      ring.setAttribute('filter', 'url(#af-ring-glow)');
      svg.appendChild(ring);

      const dist = Math.hypot(item.ax - item.bx, item.ay - item.by);
      if (item.arrow && dist > radius + 6) {
        const ux = (item.ax - item.bx) / dist;
        const uy = (item.ay - item.by) / dist;
        const sx = item.bx + ux * (radius - 1);
        const sy = item.by + uy * (radius - 1);
        const line = document.createElementNS(ns, 'line');
        line.setAttribute('x1', String(sx));
        line.setAttribute('y1', String(sy));
        line.setAttribute('x2', String(item.ax));
        line.setAttribute('y2', String(item.ay));
        line.setAttribute('stroke', '#e0e7ff');
        line.setAttribute('stroke-width', '2.5');
        line.setAttribute('stroke-linecap', 'round');
        svg.appendChild(line);

        const dot = document.createElementNS(ns, 'circle');
        dot.setAttribute('cx', String(item.ax));
        dot.setAttribute('cy', String(item.ay));
        dot.setAttribute('r', '3.5');
        dot.setAttribute('fill', '#e879f9');
        dot.setAttribute('stroke', '#ffffff');
        dot.setAttribute('stroke-width', '1.2');
        svg.appendChild(dot);
      }
    }

    root.appendChild(svg);

    // Numbered circular badges
    for (const item of items) {
      const badge = document.createElement('div');
      badge.textContent = item.num;
      badge.style.cssText = [
        'position:absolute',
        `left:${item.bx - radius}px`,
        `top:${item.by - radius}px`,
        `width:${radius * 2}px`,
        `height:${radius * 2}px`,
        'border-radius:9999px',
        'background:linear-gradient(135deg,#6366f1 0%,#9333ea 55%,#d946ef 100%)',
        'border:2.5px solid rgba(255,255,255,0.94)',
        'box-shadow:0 6px 18px rgba(0,0,0,0.72),0 0 14px rgba(139,92,246,0.55)',
        'color:#ffffff',
        'font-family:Inter,system-ui,-apple-system,sans-serif',
        'font-weight:800',
        'font-size:18px',
        'line-height:1',
        'display:flex',
        'align-items:center',
        'justify-content:center',
        'letter-spacing:-0.02em',
      ].join(';');
      root.appendChild(badge);
    }

    if (openMenu) root.setAttribute('popover', 'manual');
    document.body.appendChild(root);
    if (openMenu && typeof root.showPopover === 'function') {
      root.showPopover();
    } else if (useTopLayer && typeof root.showModal === 'function') {
      root.showModal();
    }
  }, { items: resolved, vw: vp.width, vh: vp.height, radius: badgeRadius, dim: dimOpacity });

  await page.waitForTimeout(80);
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  await page.screenshot({ path: outPath, type: 'png', clip });

  await page.evaluate(() => {
    const existing = document.getElementById('af-guide-overlay');
    if (existing) {
      if (existing.open && typeof existing.close === 'function') existing.close();
      existing.remove();
    }
    const existingStyle = document.getElementById('af-guide-overlay-style');
    if (existingStyle) existingStyle.remove();
  });

  const optimizer = optimize ? optimizeGuidePng(outPath) : 'skipped';
  const bytes = fs.statSync(outPath).size;
  return { bytes, optimizer, clip };
}

async function openFreshContext(browser, fixtures, unmockedLog, consoleErrors, customSetup = null) {
  const context = await browser.newContext({
    viewport: VIEWPORT,
    deviceScaleFactor: 1,
    colorScheme: 'dark',
    reducedMotion: 'no-preference',
    serviceWorkers: 'block',
  });
  const page = await context.newPage();
  page.on('console', (msg) => {
    if (msg.type() === 'error') consoleErrors.push(msg.text());
  });
  page.on('pageerror', (err) => {
    consoleErrors.push(`PAGEERROR: ${err.message}`);
  });
  await installMocks(page, fixtures, unmockedLog, { theme: 'dark' });
  if (customSetup) {
    await customSetup(page, fixtures);
  }
  return { context, page };
}

function fakePubKey(seed) {
  return crypto.createHash('sha256').update(`aetherflow-guide-wg-${seed}`).digest('base64');
}

const GUIDE_STEPS = [
  // =========================================================================
  // 1. quickstart
  // =========================================================================
  {
    guide: 'quickstart',
    step: '01-sign-in',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          // Override session to 401 so /login renders the sign-in form cleanly.
          await p.route(/\/api(\/v1)?(\/auth)?\/session(?:\?.*)?$/, (route) =>
            route.fulfill({ status: 401, contentType: 'application/json', body: JSON.stringify({ error: 'unauthorized' }) }),
          );
          await p.route(/\/api(\/v1)?(\/public)?\/auth\/oidc\/providers(?:\?.*)?$/, (route) =>
            route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ providers: [] }) }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/login`, { waitUntil: 'domcontentloaded' });
        await page.locator('html[data-theme="dark"]').waitFor({ timeout: 15_000 });
        const userInput = page.locator('input[autocomplete="username"], input[name="username"], input[type="text"]').first();
        const passInput = page.locator('input[type="password"]').first();
        const signInBtn = page.locator('button[type="submit"]').first();
        await userInput.waitFor({ state: 'visible', timeout: 15_000 });
        await userInput.fill('alex');
        await passInput.fill('••••••••••••••••');
        await waitForSettle(page);
        const card = page.locator('form').first().locator('..');
        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: userInput, placement: 'left' },
            { num: 2, locator: passInput, placement: 'left' },
            { num: 3, locator: signInBtn, placement: 'right' },
          ],
          contextLocator: card,
          smallDialog: true,
          minWidth: 1080,
          minHeight: 680,
          padX: 80,
          padY: 70,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'quickstart',
    step: '02-overview-tour',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=overview`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('heading', { name: 'Overview', exact: true }).waitFor({ timeout: 20_000 });
        await page.locator('.af-chart svg').first().waitFor({ timeout: 15_000 });
        await waitForSettle(page);

        const sidebarNav = page.locator('aside nav').first();
        const switcher = page.locator('select[data-testid="server-switcher"]');
        const apiPill = page.getByText('API connected').locator('..');
        const searchBtn = page.locator('header button', { hasText: /Search/i }).first();
        const themeBtn = page.locator('header button[aria-label*="theme" i], header button[title*="theme" i], header button[aria-label*="mode" i]').first();

        // Highlight top half of sidebar nav cleanly so it fits inside a wide top-half overview crop.
        const navBox = await sidebarNav.boundingBox();
        const navSlice = { x: navBox.x + 4, y: navBox.y + 4, width: navBox.width - 8, height: Math.min(navBox.height, 740) };

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, box: navSlice, placement: 'right' },
            { num: 2, locator: switcher, placement: 'bottom' },
            { num: 3, locator: apiPill, placement: 'right', dx: 8, padX: 5, padTop: 0, padBottom: 2, adx: 5 },
            { num: 4, locator: searchBtn, placement: 'bottom' },
            { num: 5, locator: themeBtn, placement: 'bottom' },
          ],
          clipOverride: { x: 0, y: 0, width: 2560, height: 920 },
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'quickstart',
    step: '03-marketplace-install',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('heading', { name: 'Audiobookshelf', exact: true }).waitFor({ timeout: 20_000 });
        await waitForSettle(page);

        const searchInput = page.locator('#main-content input[type="search"], #main-content input[placeholder*="Search" i]').first();
        const category = page.getByRole('combobox', { name: 'Category' });
        const categoryWrap = page.locator('#main-content label.af-v2-select--inline').filter({ has: category }).first();
        const autobrrCard = page.locator('#main-content article', { hasText: 'Autobrr' }).first();
        const installBtn = autobrrCard.getByRole('button', { name: 'Install', exact: true });
        const row1 = await gridRowCards(page, 0);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: searchInput, placement: 'top-left' },
            { num: 2, locator: categoryWrap, placement: 'right' },
            { num: 3, locator: installBtn, placement: 'right' },
          ],
          // The header actions and the "{n} matching · {total}" summary end at the content's
          // right edge, so framing them keeps "Refresh" and the whole summary in the shot.
          contextLocators: [
            searchInput,
            categoryWrap,
            ...(row1.length > 0 ? row1 : [autobrrCard, page.locator('#main-content article', { hasText: 'AdGuard Home' }).first()]),
            page.locator('#main-content .af-mkt-intro-actions').first(),
            page.locator('#main-content .af-mkt-summary').first(),
          ],
          contentEdgeLocator: page.locator('#main-content'),
          cropBottomLocator: row1[0] || autobrrCard,
          cropBottomPad: 10,
          minWidth: 1860,
          padX: 60,
          padY: 70,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 2. marketplace
  // =========================================================================
  {
    guide: 'marketplace',
    step: '01-find-app',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('heading', { name: 'Audiobookshelf', exact: true }).waitFor({ timeout: 20_000 });
        const category = page.getByRole('combobox', { name: 'Category' });
        await category.selectOption('Media & IPTV');
        await waitForSettle(page);

        const searchInput = page.locator('#main-content input[type="search"], #main-content input[placeholder*="Search" i]').first();
        const categoryWrap = page.locator('#main-content label.af-v2-select--inline').filter({ has: category }).first();
        const firstCard = page.locator('#main-content article').first();
        const row1 = await gridRowCards(page, 0);
        const row2 = await gridRowCards(page, 1);
        const bottomRow = row2.length > 0 ? row2 : row1;

        // Badge 2 sits in the free space right of the sub-tab strip, level with it, so it
        // never covers a tab label; its connector runs down to the Category control.
        const tabsBox = await page.locator('#main-content [role="tablist"]').first().boundingBox();
        const categoryBox = await categoryWrap.boundingBox();
        let badge2 = { dx: 18, dy: -6 };
        if (tabsBox && categoryBox) {
          const ringRight = categoryBox.x + categoryBox.width + 6;
          const ringTop = categoryBox.y - 6;
          badge2 = {
            dx: Math.max(18, tabsBox.x + tabsBox.width + 18 + 12 - (ringRight + 14)),
            dy: tabsBox.y + tabsBox.height / 2 - (ringTop - 14),
          };
        }

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: searchInput, placement: 'top-left' },
            { num: 2, locator: categoryWrap, placement: 'top-right', ...badge2 },
          ],
          contextLocators: [
            searchInput,
            categoryWrap,
            ...(row1.length > 0 ? [...row1, ...row2] : [firstCard]),
            page.locator('#main-content .af-mkt-intro-actions').first(),
            page.locator('#main-content .af-mkt-summary').first(),
          ],
          contentEdgeLocator: page.locator('#main-content'),
          cropBottomLocator: bottomRow[0] || firstCard,
          cropBottomPad: 10,
          minWidth: 1860,
          minHeight: 740,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'marketplace',
    step: '02-install',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        const autobrrCard = page.locator('#main-content article', { hasText: 'Autobrr' }).first();
        await autobrrCard.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        const installBtn = autobrrCard.getByRole('button', { name: 'Install', exact: true });
        const row1 = await gridRowCards(page, 0);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: installBtn, placement: 'right' },
          ],
          contextLocators: row1.length > 0 ? row1 : [autobrrCard],
          contentEdgeLocator: page.locator('#main-content'),
          cropTopLocator: row1[0] || autobrrCard,
          cropTopPad: 20,
          cropBottomLocator: row1[0] || autobrrCard,
          cropBottomPad: 10,
          minWidth: 1600,
          minHeight: 320,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'marketplace',
    step: '03-progress',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          const modded = fx.marketplaceApps.map((app) =>
            app.id === 'autobrr'
              ? {
                  ...app,
                  status: 'installing',
                  job_id: 'job-autobrr-4001',
                  started_at: fx.isoAgo(18_000),
                  progress: 64,
                  log_line: 'Configuring systemd unit autobrr.service and verifying checksum…',
                }
              : app,
          );
          await p.route(/\/api(\/v1)?(\/(public|auth|admin))?\/marketplace(?:\?.*)?$/, (route) =>
            route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(modded) }),
          );
          await p.route(/\/api\/v1\/auth\/packages\/autobrr\/progress(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                job_id: 'job-autobrr-4001',
                status: 'installing',
                progress: 64,
                log_line: 'Configuring systemd unit autobrr.service and verifying checksum…',
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        const autobrrCard = page.locator('#main-content article', { hasText: 'Autobrr' }).first();
        const prog = autobrrCard.locator('progress');
        await prog.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        // Highlight the whole busy block (step text + percentage + bar), not just the
        // <progress> element. Fail loudly if the block is missing instead of silently
        // falling back to a ring that cuts through the step text.
        const busyBlock = autobrrCard.locator('.af-mkt-busy').first();
        await busyBlock.waitFor({ state: 'visible', timeout: 10_000 });
        const progressTarget = busyBlock;
        const logBtn = autobrrCard.getByRole('button', { name: 'Deployment logs' });
        const row1 = await gridRowCards(page, 0);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [progressTarget, logBtn], placement: 'top-right' },
          ],
          contextLocators: row1.length > 0 ? row1 : [autobrrCard],
          contentEdgeLocator: page.locator('#main-content'),
          cropTopLocator: row1[0] || autobrrCard,
          cropTopPad: 20,
          cropBottomLocator: row1[0] || autobrrCard,
          cropBottomPad: 10,
          minWidth: 1600,
          minHeight: 320,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'marketplace',
    step: '04-update',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        const absCard = page.locator('#main-content article', { hasText: 'Audiobookshelf' }).first();
        await absCard.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        const releaseNotes = absCard.getByRole('link', { name: 'Release notes for v2.20.0' });
        const updateBtn = absCard.getByRole('button', { name: 'Update Audiobookshelf', exact: true });
        const row1 = await gridRowCards(page, 0);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: releaseNotes, placement: 'right' },
            { num: 2, locator: updateBtn, placement: 'right', dx: 48 },
          ],
          contextLocators: row1.length > 0 ? row1 : [absCard],
          contentEdgeLocator: page.locator('#main-content'),
          cropTopLocator: row1[0] || absCard,
          cropTopPad: 20,
          cropBottomLocator: row1[0] || absCard,
          cropBottomPad: 10,
          minWidth: 1600,
          minHeight: 320,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'marketplace',
    step: '05-external-access',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=marketplace`, { waitUntil: 'domcontentloaded' });
        const adguardCard = page.locator('#main-content article', { hasText: 'AdGuard Home' }).first();
        await adguardCard.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        const extMenu = await openActionMenu(adguardCard);
        const extBtn = extMenu.getByRole('button', { name: 'External access', exact: true });
        const row1 = await gridRowCards(page, 0);
        const row2 = await gridRowCards(page, 1);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: extBtn, placement: 'right' },
          ],
          contextLocators: [...row1, ...row2, extMenu],
          contentEdgeLocator: page.locator('#main-content'),
          cropTopLocator: row1[0] || adguardCard,
          cropTopPad: 20,
          cropBottomLocator: row2[0] || row1[0] || adguardCard,
          cropBottomPad: 10,
          minWidth: 1600,
          minHeight: 540,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 3. peer-pairing
  // =========================================================================
  {
    guide: 'peer-pairing',
    step: '01-allow-server',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const allowBtn = page.getByRole('button', { name: /Allow a server to manage this one/i });
        await allowBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        const headerCard = allowBtn.locator('xpath=ancestor::header[1] | ancestor::*[contains(@class,"af-section") or contains(@class,"af-canvas-section")][1]').first();
        const novaCard = page.locator('#main-content .af-tab-content').getByText('nova.example.com').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: allowBtn, placement: 'bottom' },
          ],
          contextLocators: [headerCard, novaCard],
          minWidth: 1680,
          minHeight: 540,
          padX: 60,
          padY: 60,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-pairing',
    step: '02-open-window',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          const nowSec = Math.floor(Date.now() / 1000);
          let openedWindow = null;
          const pairingPayload = {
            window_id: 'pw-9182',
            expires_at: nowSec + 585,
            ttl_seconds: 600,
            pairing_string: 'afpair1:eyJ2IjoxLCJ1cmwiOiJodHRwczovL2F0bGFzLmV4YW1wbGUuY29tOjg0NDMiLCJlcCI6IjE5OC41MS4xMDAuMTA6NTE4MjEiLCJwdWJrZXkiOiJrZXlfZXhhbXBsZV8xMjM0NTY3ODkwIiwidG9rZW4iOiJ0b2tlbl9zeW50aGV0aWNfMDAxIn0',
            https_url: 'https://atlas.example.com:8443',
            endpoint: '198.51.100.10',
            wg_port: 51821,
            tunnel_ip: '10.231.0.1',
            wg_pubkey: fx.peersSnapshot.identity.wg_pubkey,
          };
          await p.route(/\/api\/v1\/admin\/peers\/pairing-window(?:\?.*)?$/, (route) => {
            openedWindow = { id: 'pw-9182', expires_at: nowSec + 585 };
            return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(pairingPayload) });
          });
          await p.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                ...fx.peersSnapshot,
                pairing_windows: openedWindow ? [openedWindow] : [],
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('button', { name: /Allow a server to manage this one/i }).click();
        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        await dialog.getByRole('button', { name: /Open pairing window/i }).click();
        const copyBtn = dialog.getByRole('button', { name: /Copy pairing string/i });
        await copyBtn.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const stringBox = dialog.locator('textarea, input[readonly], pre, code').first();
        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: stringBox, placement: 'top-left' },
            { num: 2, locator: copyBtn, placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-pairing',
    step: '03-pair-with-server',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('button', { name: /Pair with a server/i }).click();
        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });

        const strInput = dialog.locator('textarea, input').first();
        await strInput.fill('afpair1:eyJ2IjoxLCJ1cmwiOiJodHRwczovL2x5cmEuZXhhbXBsZS5jb206ODQ0MyIsImVwIjoiMjAzLjAuMTEzLjc3OjUxODIxIiwicHVia2V5Ijoia2V5X2V4YW1wbGVfbHlyYSIsInRva2VuIjoidG9rZW5fc3ludGhldGljXzAwMiJ9');
        const nameInput = dialog.locator('input[type="text"]').first();
        if (await nameInput.isVisible().catch(() => false)) {
          await nameInput.fill('lyra.example.com');
        }
        await waitForSettle(page);

        const endpointSelect = dialog.locator('select').first();
        const submitBtn = dialog.locator('button[type="submit"]').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: strInput, placement: 'top-left' },
            { num: 2, locator: endpointSelect, placement: 'left' },
            { num: 3, locator: submitBtn, placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-pairing',
    step: '04-verify-codes',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          const nowSec = Math.floor(Date.now() / 1000);
          await p.route(/\/api\/v1\/admin\/peers(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                ...fx.peersSnapshot,
                pairing_attempts: [
                  {
                    id: 'att-482917',
                    window_id: 'pw-9182',
                    remote_name: 'lyra.example.com',
                    remote_pubkey: fakePubKey(44),
                    remote_tunnel_ip: '10.231.0.44',
                    remote_endpoint: '203.0.113.77',
                    source_ip: '203.0.113.77',
                    status: 'pending',
                    comparison_code: '482917',
                    expires_at: nowSec + 420,
                    created_at: fx.isoAgo(30_000),
                  },
                ],
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const approveBtn = page.locator('#main-content button', { hasText: /Approve/i }).first();
        await approveBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForSettle(page);

        const codeEl = page.locator('#main-content').getByText(/482\s*[-–]?\s*917/).first();
        const attemptCard = approveBtn.locator(SURFACE_ANCESTOR).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: codeEl, placement: 'left' },
            { num: 2, locator: approveBtn, placement: 'right' },
          ],
          contextLocator: attemptCard,
          minWidth: 1480,
          minHeight: 560,
          padX: 72,
          padY: 72,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-pairing',
    step: '05-linked',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const main = page.locator('#main-content .af-tab-content');
        await main.getByText('nova.example.com').first().waitFor({ timeout: 20_000 });
        await waitForSettle(page);

        const novaCard = main.locator('[role="listitem"]').filter({ hasText: 'nova.example.com' }).first();
        const statusBadge = novaCard.getByText('Linked, healthy').first();
        await novaCard
          .getByRole('button', { name: 'Access and peer details', exact: true })
          .or(novaCard.locator('summary').filter({ hasText: 'Access and peer details' }))
          .first()
          .click();
        const versionEl = novaCard.getByText(/4\.0\.\d+.*protocol v1/i).first();
        const rttEl = novaCard.getByText('4.2 ms').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: statusBadge, placement: 'top' },
            { num: 2, locator: versionEl, placement: 'bottom' },
            { num: 3, locator: rttEl, placement: 'bottom-left' },
          ],
          contextLocator: novaCard,
          minWidth: 1620,
          minHeight: 540,
          padX: 60,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 4. peer-grants
  // =========================================================================
  {
    guide: 'peer-grants',
    step: '01-grants-editor',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          const nova = fx.peersSnapshot.peers.find((peer) => peer.id === 'peer-nova');
          await p.route(/\/api\/v1\/admin\/peers\/peer-nova\/grant(?:\?.*)?$/, (route) =>
            route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(nova.grants) }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const main = page.locator('#main-content .af-tab-content');
        await main.getByText('nova.example.com').first().waitFor({ timeout: 20_000 });
        await clickAction(main.locator('button', { hasText: /^Grants$/ }).first());

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        await dialog.locator('#cluster-grant-area-services').waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const firstSelect = dialog.locator('#cluster-grant-area-services');
        const lastSelect = dialog.locator('#cluster-grant-area-transcoding');
        const saveBtn = dialog.getByRole('button', { name: /Save grant/i }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [firstSelect, lastSelect], placement: 'left' },
            { num: 2, locator: saveBtn, placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-grants',
    step: '02-manage-server',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const main = page.locator('#main-content .af-tab-content');
        await main.getByText('nova.example.com').first().waitFor({ timeout: 20_000 });
        await waitForSettle(page);

        const switcher = page.locator('select[data-testid="server-switcher"]');
        const manageBtn = main.locator('button', { hasText: /^Manage server$/ }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: switcher, placement: 'left' },
            { num: 2, locator: manageBtn, placement: 'bottom' },
          ],
          clipOverride: { x: 240, y: 0, width: 2320, height: 760 },
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-grants',
    step: '03-identity-bar',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          // Keep remote peer WebSocket open so the header shows emerald "API connected" cleanly.
          await p.routeWebSocket(/\/api\/v1\/peers\/peer-nova\/.*ws/, (ws) => {
            ws.onMessage((message) => {
              try {
                const parsed = JSON.parse(String(message));
                if (parsed?.type === 'PING' || parsed?.type === 'ping') {
                  ws.send(JSON.stringify({ type: 'PONG' }));
                }
              } catch {
                // ignore
              }
            });
          });
          // Proxy all /api/v1/peers/peer-nova/* requests cleanly with nova.example.com identity.
          await p.route(/\/api\/v1\/peers\/peer-nova\/(.*)$/, (route) => {
            const sub = new URL(route.request().url()).pathname.replace('/api/v1/peers/peer-nova', '');
            const json = (payload) => route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(payload) });
            if (sub.includes('/ws/ticket')) return json({ ticket: 'mock-ws-ticket-nova' });
            if (sub.includes('/system/metrics/history')) {
              const u = new URL(route.request().url());
              if (u.searchParams.get('aggregate') === 'daily_transfer') {
                return json(fx.makeDailyTransfer(u.searchParams.get('days')));
              }
              return json(fx.makeTelemetryHistory(u.searchParams.get('window') || '5m'));
            }
            if (sub.includes('/system/metrics')) return json({ ...fx.metrics, cpu_usage: 28.4, uptime: '19d 04h 22m' });
            if (sub.includes('/system/hardware')) return json({ ...fx.hardware, hostname: 'nova.example.com' });
            if (sub.includes('/system/topology')) return json(fx.topology);
            if (sub.includes('/services')) return json(fx.serviceInventory);
            if (sub.includes('/settings')) return json({ ...fx.settings, baseDomain: 'nova.example.com' });
            if (sub.includes('/notifications')) return json(fx.notifications);
            if (sub.includes('/actions/pending')) return json({ total: 1, count: 1, actions: [fx.pendingActions[2]] });
            if (sub.includes('/ready')) return json({ service: 'aetherflow-api', status: 'ready', database: 'ok' });
            return json({});
          });
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const main = page.locator('#main-content .af-tab-content');
        await main.getByText('nova.example.com').first().waitFor({ timeout: 20_000 });
        await main.locator('button', { hasText: /^Manage server$/ }).first().click();

        const exitBtn = page.getByRole('button', { name: /Exit to This server|Return to This server/i }).first();
        await exitBtn.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const banner = page.locator('[data-testid="active-server-bar"], [data-testid="remote-server-banner"], [role="status"]').filter({ hasText: 'nova.example.com' }).first();
        const bannerTarget = (await banner.isVisible().catch(() => false)) ? banner : exitBtn.locator('..');

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: bannerTarget, placement: 'bottom-left' },
            { num: 2, locator: exitBtn, placement: 'bottom-right' },
          ],
          clipOverride: { x: 0, y: 0, width: 2560, height: 640 },
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 5. peer-storage
  // =========================================================================
  {
    guide: 'peer-storage',
    step: '01-share-folder',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p, fx) => {
          const nova = fx.peersSnapshot.peers.find((peer) => peer.id === 'peer-nova');
          await p.route(/\/api\/v1\/admin\/peers\/peer-nova\/exports(?:\?.*)?$/, (route) =>
            route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ exports: nova.exports }) }),
          );
          await p.route(/\/api\/v1\/admin\/peers\/peer-nova\/mounts(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                mounts: nova.mounts,
                available_exports: [
                  { id: 'rem-exp-archive', link_id: 'peer-nova', path: '/srv/media/archive', writable: false, created_at: fx.isoAgo(20 * 86_400_000) },
                  { id: 'rem-exp-4k', link_id: 'peer-nova', path: '/srv/media/4k-remux', writable: true, created_at: fx.isoAgo(5 * 86_400_000) },
                ],
                exports_error: null,
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        const main = page.locator('#main-content .af-tab-content');
        await main.getByText('nova.example.com').first().waitFor({ timeout: 20_000 });
        await clickAction(main.locator('button', { hasText: /^Storage$/ }).first());

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        await dialog.locator('select option[value="rem-exp-4k"]').waitFor({ state: 'attached', timeout: 15_000 });
        await waitForSettle(page);

        const pathInput = dialog.locator('input[type="text"], input:not([type])').first();
        await pathInput.fill('/mnt/media/4k');
        const shareBtn = dialog.getByRole('button', { name: /Share folder|Export folder/i }).first();
        const remoteSelect = dialog.locator('select').last();
        const mountBtn = dialog.getByRole('button', { name: 'Mount folder', exact: true }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [pathInput, shareBtn], placement: 'left' },
            { num: 2, locators: [remoteSelect, mountBtn], placement: 'left' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 1020,
          padX: 72,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'peer-storage',
    step: '02-transcode',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=cluster`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('button', { name: 'Pair with a server', exact: true }).waitFor({ state: 'visible', timeout: 20_000 });
        const tcTab = page.getByRole('tab', { name: /^Transcoding(?:\s+\d+)?$/ }).first();
        if (await tcTab.isVisible().catch(() => false)) {
          await tcTab.click();
        }
        const section = page.locator('[data-testid="cluster-transcode-section"]').first();
        await section.waitFor({ state: 'visible', timeout: 20_000 });
        await section.scrollIntoViewIfNeeded();
        await waitForSettle(page);

        const card = section.locator(SECTION_ANCESTOR).first();
        const globalToggle = section.getByText(/Use paired servers for Jellyfin transcoding/i).first().locator(ROW_ANCESTOR).first();
        const alignmentTable = section.locator('table').first().locator('..');

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: globalToggle, placement: 'left' },
            { num: 2, locator: alignmentTable, placement: 'left' },
          ],
          contextLocators: [globalToggle, alignmentTable, section.getByText('Peer transcode workers').first()],
          minWidth: 1680,
          minHeight: 740,
          padX: 60,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 6. self-update
  // =========================================================================
  {
    guide: 'self-update',
    step: '01-system-updates',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/check(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                updateAvailable: true,
                currentVersion: 'v4.0.0',
                latestVersion: 'v4.0.1',
                currentCommit: 'a4f92c1',
                message: 'AetherFlow v4.0.1 is available (Sigstore provenance verified).',
                url: 'https://github.com/McEveritts/AetherFlow/releases/tag/v4.0.1',
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: 'Updates', exact: true }).click();
        const checkBtn = page.getByRole('button', { name: 'Check for updates', exact: true });
        await checkBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await checkBtn.scrollIntoViewIfNeeded();
        await waitForSettle(page);

        const channelChoice = page.locator('fieldset').filter({
          has: page.getByRole('radio', { name: 'Stable', exact: true }),
        });
        const applyBtn = page.getByRole('button', { name: 'Install update', exact: true });

        return await annotateAndCrop(page, outPath, {
          annotations: [
            // In the gutter beside the choices, clear of the group's title and description.
            { num: 1, locator: channelChoice, placement: 'left' },
            { num: 2, locator: checkBtn, placement: 'bottom-left' },
            { num: 3, locator: applyBtn, placement: 'bottom-right' },
          ],
          // The content column only: the Settings sections and the open pane.
          contextLocators: [
            page.getByRole('heading', { name: 'Settings', exact: true, level: 2 }),
            page.getByRole('tablist', { name: 'Settings sections', exact: true }),
            page.locator('#main-content .af-set-pane'),
          ],
          cropTopLocator: page.locator('#main-content'),
          minWidth: 1180,
          minHeight: 520,
          padX: 32,
          padY: 32,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'self-update',
    step: '02-progress',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/check(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                updateAvailable: true,
                currentVersion: 'v4.0.0',
                latestVersion: 'v4.0.1',
                currentCommit: 'a4f92c1',
                message: 'AetherFlow v4.0.1 verified — deploying signed release.',
                url: 'https://github.com/McEveritts/AetherFlow/releases/tag/v4.0.1',
              }),
            }),
          );
          await p.route(/\/api(\/v1)?(\/(auth|admin))?\/system\/update\/status(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                state: 'running',
                status: 'running',
                phase: 'deploying',
                operationId: 'aetherflow-self-update-20261125-001',
                error: '',
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: 'Updates', exact: true }).click();
        const receiptLine = page.getByText(/aetherflow-self-update-20261125-001/i).first();
        await receiptLine.waitFor({ state: 'visible', timeout: 20_000 });
        await receiptLine.scrollIntoViewIfNeeded();
        await waitForSettle(page);

        const card = receiptLine.locator(SECTION_ANCESTOR).first();
        // The progress notice sits in the hero and the receipt at the foot of the
        // card, so one box around both would cover the card: mark the status line
        // that carries the receipt.
        const statusLine = receiptLine.locator('xpath=ancestor-or-self::p[1]');
        await card.getByText(/Update in progress/i).first().waitFor({ state: 'visible' });

        return await annotateAndCrop(page, outPath, {
          annotations: [
            // In the gutter beside the card, so the badge covers no text.
            { num: 1, locator: statusLine, placement: 'left' },
          ],
          // Framed like step 01: the whole content column, so no heading is cut.
          contextLocators: [
            page.getByRole('heading', { name: 'Settings', exact: true, level: 2 }),
            page.getByRole('tablist', { name: 'Settings sections', exact: true }),
            page.locator('#main-content .af-set-pane'),
          ],
          cropTopLocator: page.locator('#main-content'),
          minWidth: 1180,
          minHeight: 520,
          padX: 32,
          padY: 32,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 7. flowai
  // =========================================================================
  {
    guide: 'flowai',
    step: '01-providers',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        const stepViewport = { width: 1440, height: VIEWPORT.height };
        await page.setViewportSize(stepViewport);
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: 'FlowAI', exact: true }).click();
        const modelInput = page.locator('#flowai-default-model').first();
        await modelInput.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const card = modelInput.locator(SECTION_ANCESTOR).first();
        const providerSelect = card.locator('select').first();
        // Both fields are settings rows: title and hint beside a `label[for]` control.
        const SETTING_ROW = 'xpath=ancestor::div[contains(concat(" ",normalize-space(@class)," ")," af-set-row ")][1]';
        const providerField = providerSelect.locator(SETTING_ROW);
        const modelField = modelInput.locator(SETTING_ROW);
        const geminiRow = page.getByTestId('provider-row-gemini');
        await geminiRow.waitFor({ state: 'visible', timeout: 15_000 });

        const mainBox = await page.locator('#main-content').boundingBox();
        const cardBox = await card.boundingBox();
        const geminiBox = await geminiRow.boundingBox();
        const tablistBox = await page.locator('#main-content [role="tablist"]').first().boundingBox().catch(() => null);
        const contentUnion = unionBoxes([cardBox, geminiBox, tablistBox]);
        const clipX = mainBox ? Math.round(mainBox.x) : 0;
        const clipY = contentUnion ? Math.max(0, Math.round(contentUnion.y - 24)) : 0;
        const clipBottom = contentUnion
          ? Math.min(stepViewport.height, Math.round(contentUnion.y + contentUnion.height + 72))
          : 900;

        return await annotateAndCrop(page, outPath, {
          annotations: [
            // Adjacent rows: badges sit to the side so neither covers the other box.
            { num: 1, locator: providerField, placement: 'right', pad: 1 },
            { num: 2, locator: modelField, placement: 'right', pad: 1 },
            { num: 3, locator: geminiRow, placement: 'top', pad: 5 },
          ],
          contextLocators: [card, geminiRow],
          clipOverride: {
            x: clipX,
            y: clipY,
            width: stepViewport.width - clipX,
            height: Math.max(740, clipBottom - clipY),
          },
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'flowai',
    step: '02-ask',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=ai`, { waitUntil: 'domcontentloaded' });
        const newConvoBtn = page.getByRole('button', { name: 'New conversation', exact: true }).first();
        await newConvoBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await newConvoBtn.click();
        const quickBar = page.locator('.af-v2-sugg').first();
        await quickBar.waitFor({ state: 'visible', timeout: 20_000 });
        const promptInput = page.getByRole('textbox', { name: 'Message FlowAI', exact: true });
        await promptInput.fill('Should we prune stale HLS transcode segments older than 48h on /mnt/nvme-cache?');
        await waitForSettle(page);

        const composerBox = page.locator('.af-v2-composer').first();
        const sendBtn = page.getByRole('button', { name: 'Send', exact: true });

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [composerBox, sendBtn], placement: 'left', dx: -12, pad: 2 },
            { num: 2, locator: quickBar, placement: 'left', dx: -12, pad: 2 },
          ],
          contextLocators: [quickBar, composerBox, sendBtn],
          minWidth: 1760,
          minHeight: 720,
          padX: 64,
          padY: 64,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'flowai',
    step: '03-proposal',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=ai`, { waitUntil: 'domcontentloaded' });
        const reviewBtn = page.getByRole('button', { name: /Review in Approval Inbox/i }).first();
        await reviewBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await waitForMarkdownRendered(page);
        await waitForSettle(page);
        // The step re-frames the transcript by hand below, which would hide a resting-scroll
        // regression in the image, so first require that the app left it at its end.
        const restingGap = await page.evaluate(() => {
          const scroller = document.querySelector('.af-v2-chat-scroll');
          return scroller ? scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight : null;
        });
        if (restingGap === null || restingGap > 2) {
          throw new Error(
            'FlowAI guide 03-proposal: the transcript is not at rest at its end '
              + `(scrollHeight - scrollTop - clientHeight = ${restingGap}, expected <= 2). `
              + 'Fix the resting scroll before re-capturing this step.',
          );
        }
        await reviewBtn.scrollIntoViewIfNeeded();
        await waitForSettle(page);
        // Start the frame on the answer itself: put the assistant article 16px below the
        // scroller's top so no sliver of the previous bubble shows, as long as the review
        // button stays clear of the composer.
        await page.evaluate(() => {
          const scroller = document.querySelector('.af-v2-chat-scroll');
          const composer = document.querySelector('.af-v2-composer');
          const btn = Array.from(document.querySelectorAll('button'))
            .find((b) => /Review in Approval Inbox/i.test(b.textContent || ''));
          const article = btn && btn.closest('article');
          if (!scroller || !article) return;
          const before = scroller.scrollTop;
          scroller.scrollTop += article.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 16;
          const limit = composer ? composer.getBoundingClientRect().top - 12 : scroller.getBoundingClientRect().bottom;
          if (btn.getBoundingClientRect().bottom > limit) scroller.scrollTop = before;
        });
        await waitForSettle(page);

        const proposalCard = reviewBtn.locator(`xpath=ancestor::*[${hasClass('af-v2-approval')}][1]`).first();
        const assistantCard = proposalCard.locator('xpath=ancestor::article[1]').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: proposalCard, placement: 'left' },
            { num: 2, locator: reviewBtn, placement: 'left' },
          ],
          contextLocator: assistantCard,
          // Keep the whole composer in frame rather than slicing it at the crop edge.
          contextLocators: [page.locator('.af-v2-composer').first()],
          // The scroller, not the log inside it: the log's own box starts above the fold once scrolled.
          cropTopLocator: page.locator('.af-v2-chat-scroll').first(),
          minWidth: 1620,
          minHeight: 620,
          padX: 64,
          padY: 60,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'flowai',
    step: '04-approve',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=inbox`, { waitUntil: 'domcontentloaded' });
        const pruneCard = page.locator('#main-content .af-tab-content').getByRole('heading', { name: 'Prune transcode cache', exact: true }).locator(ROW_ANCESTOR);
        await pruneCard.waitFor({ state: 'visible', timeout: 20_000 });
        await pruneCard.getByRole('button', { name: 'Inspect action', exact: true }).click();

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        const approveBtn = dialog.getByRole('button', { name: /Approve & execute/i }).first();
        const rejectBtn = dialog.getByRole('button', { name: 'Reject', exact: true }).first();
        await approveBtn.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const breakdownCard = dialog.locator('dl').first().locator('..');

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: breakdownCard, placement: 'left' },
            { num: 2, locators: [approveBtn, rejectBtn], placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 1020,
          padX: 72,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 8. mcbrowser
  // =========================================================================
  {
    guide: 'mcbrowser',
    step: '01-upload',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=mcbrowser`, { waitUntil: 'domcontentloaded' });
        await page.getByText('atlas-cluster-policy.toml').first().waitFor({ timeout: 20_000 });
        await waitForSettle(page);

        const uploadBtn = page.getByRole('button', { name: 'Upload files', exact: true }).first();
        const explorerPanel = page.locator('#main-content .af-fx-panel, #main-content [role="tabpanel"]').first();
        const crumbs = page.locator('#main-content nav[aria-label="File breadcrumbs"]').first();
        const footer = page.locator('#main-content .af-fx-foot').first();
        const dropZone = page.locator('#main-content .af-mcb-body').first();
        const dragTarget = (await dropZone.isVisible().catch(() => false))
          ? dropZone
          : page.getByText('atlas-cluster-policy.toml').first();
        await dragTarget.dispatchEvent('dragenter');
        await dragTarget.dispatchEvent('dragover');
        const dropText = page.getByText(/Drop files here to upload/i).first();
        await dropText.waitFor({ state: 'visible', timeout: 10_000 });
        await waitForSettle(page);

        // Crop from ~12px above the page title (.af-page-title) and from the content column's left edge
        // (no sidebar sliver), down to the explorer footer.
        const mainBox = await page.locator('#main-content').first().boundingBox();
        const h1Box = await page.locator('#main-content .af-page.af-files .af-page-title').first().boundingBox();
        const footerBox = await footer.boundingBox().catch(() => null);
        const panelBox = await explorerPanel.boundingBox().catch(() => null);
        if (!mainBox || !h1Box) {
          throw new Error(`mcbrowser/01-upload: could not measure #main-content or its page title for ${outPath}`);
        }
        const bottomBox = footerBox || panelBox;
        const top = Math.max(0, h1Box.y - 12);
        const bottom = bottomBox ? bottomBox.y + bottomBox.height + 24 : top + 640;
        const clipOverride = {
          x: mainBox.x,
          y: top,
          width: mainBox.width,
          height: Math.max(640, bottom - top),
        };

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: uploadBtn, placement: 'top' },
            { num: 2, locator: dropText, placement: 'right' },
          ],
          contextLocator: explorerPanel,
          contextLocators: [crumbs, uploadBtn, dropText, footer],
          clipOverride,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'mcbrowser',
    step: '02-share',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=mcbrowser`, { waitUntil: 'domcontentloaded' });
        await page.getByText('atlas-cluster-policy.toml').first().waitFor({ timeout: 20_000 });

        await page.getByRole('checkbox', { name: 'Select atlas-cluster-policy.toml', exact: true }).check();
        await page.locator('#main-content button', { hasText: /^Share/ }).first().click();

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const passInput = dialog.locator('input[type="password"]').first();
        const expiryInput = dialog.locator('input[type="number"], select').first();
        const createBtn = dialog.locator('button[type="submit"], button.af-btn-primary').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [passInput, expiryInput], placement: 'left' },
            { num: 2, locator: createBtn, placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 60,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'mcbrowser',
    step: '03-edit',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const sampleToml = [
        '# AetherFlow Peer Cluster Policy — atlas.example.com',
        '[cluster]',
        'name = "atlas.example.com"',
        'tunnel_cidr = "10.231.0.0/16"',
        'wg_port = 51821',
        'rtt_warn_ms = 120',
        '',
        '[transcode]',
        'enabled = true',
        'package = "jellyfin-ffmpeg8"',
        'version = "8.1.3-1-trixie"',
        'preferred_workers = ["vega.example.com", "nova.example.com"]',
        '',
        '[backup]',
        'schedule = "smart"',
        'window_utc = "03:00"',
        'retention_days = 30',
      ].join('\n');

      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api\/v1\/auth\/mcbrowser\/content(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              headers: { etag: '"sha256-atlas-policy-v4"' },
              contentType: 'application/json',
              body: JSON.stringify({ content: sampleToml, etag: '"sha256-atlas-policy-v4"' }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=mcbrowser`, { waitUntil: 'domcontentloaded' });
        const fileItem = page.getByRole('button', { name: 'File atlas-cluster-policy.toml', exact: true });
        await fileItem.waitFor({ state: 'visible', timeout: 20_000 });
        await fileItem.click();

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        const editorArea = dialog.locator('.af-editor, textarea, [contenteditable="true"]').first();
        await editorArea.waitFor({ state: 'visible', timeout: 15_000 });
        const textarea = dialog.getByLabel('Editor text', { exact: true }).first();
        if (await textarea.isVisible().catch(() => false)) {
          const current = await textarea.inputValue();
          await textarea.fill(current.replace('rtt_warn_ms = 120', 'rtt_warn_ms = 90'));
          await textarea.blur();
        }
        await page.evaluate(() => window.getSelection()?.removeAllRanges());
        await waitForSettle(page);

        const saveBtn = dialog.getByRole('button', { name: 'Save', exact: true }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: editorArea, placement: 'left' },
            { num: 2, locator: saveBtn, placement: 'top' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 1120,
          padX: 72,
          padY: 60,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 9. network
  // =========================================================================
  {
    guide: 'network',
    step: '01-wireguard-add-peer',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api\/v1\/admin\/network\/wireguard\/keygen(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                public_key: fakePubKey(201),
                private_key: fakePubKey(202),
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=network`, { waitUntil: 'domcontentloaded' });
        const createPeerBtn = page.getByRole('button', { name: 'Create peer', exact: true });
        await createPeerBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await createPeerBtn.click();

        const dialog = page.getByRole('dialog').filter({ hasText: 'Create WireGuard peer' }).first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        const nameInput = dialog.locator('input').nth(0);
        const keyInput = dialog.locator('input').nth(1);
        const endpointInput = dialog.locator('input').nth(5);
        await nameInput.fill('travel-laptop');
        await endpointInput.fill('vpn.atlas.example.com:51820');
        await dialog.getByRole('button', { name: /Generate client keypair/i }).first().click();
        await page.waitForFunction(
          () => {
            const dlg = document.querySelector('dialog[open]');
            const inputs = dlg ? dlg.querySelectorAll('input') : [];
            return inputs[1] && inputs[1].value.length > 20;
          },
          { timeout: 10_000 },
        );
        await waitForSettle(page);

        const submitBtn = dialog.getByRole('button', { name: /Enroll peer/i }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [nameInput, keyInput], placement: 'left' },
            { num: 2, locator: submitBtn, placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 60,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'network',
    step: '02-wireguard-qr',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api\/v1\/admin\/network\/wireguard\/keygen(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                public_key: fakePubKey(201),
                private_key: fakePubKey(202),
              }),
            }),
          );
          await p.route(/\/api\/v1\/admin\/network\/wireguard\/peers(?:\?.*)?$/, async (route) => {
            if (route.request().method() === 'POST') {
              const body = route.request().postDataJSON();
              return route.fulfill({
                status: 200,
                contentType: 'application/json',
                body: JSON.stringify({
                  message: 'WireGuard peer enrolled',
                  peer: {
                    name: body.name || 'travel-laptop',
                    public_key: body.public_key,
                    allowed_ips: body.allowed_ips || '10.66.66.6/32',
                    endpoint: body.endpoint || '',
                    persistent_keepalive: body.persistent_keepalive || 25,
                  },
                }),
              });
            }
            return route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({}) });
          });
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=network`, { waitUntil: 'domcontentloaded' });
        const createPeerBtn = page.getByRole('button', { name: 'Create peer', exact: true });
        await createPeerBtn.waitFor({ state: 'visible', timeout: 20_000 });
        await createPeerBtn.click();

        const createDialog = page.getByRole('dialog').filter({ hasText: 'Create WireGuard peer' }).first();
        await createDialog.waitFor({ state: 'visible', timeout: 15_000 });
        await createDialog.locator('input').nth(0).fill('travel-laptop');
        await createDialog.locator('input').nth(5).fill('vpn.atlas.example.com:51820');
        await createDialog.getByRole('button', { name: /Generate client keypair/i }).first().click();
        await page.waitForFunction(
          () => {
            const dlg = document.querySelector('dialog[open]');
            const inputs = dlg ? dlg.querySelectorAll('input') : [];
            return inputs[1] && inputs[1].value.length > 20;
          },
          { timeout: 10_000 },
        );
        await createDialog.getByRole('button', { name: /Enroll peer/i }).first().click();

        const exportDialog = page.getByRole('dialog').filter({ hasText: /One-time WireGuard client configuration/i }).first();
        const dlBtn = exportDialog.getByRole('button', { name: /Download \.conf/i }).first();
        await dlBtn.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const qrBox = exportDialog.locator('.af-net-qr-tile:has(svg), .bg-white:has(svg)').first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: qrBox, placement: 'right', pad: 2 },
            { num: 2, locator: dlBtn, placement: 'right' },
          ],
          contextLocator: exportDialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'network',
    step: '03-tailscale',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=network`, { waitUntil: 'domcontentloaded' });
        const tsTab = page.getByRole('tab', { name: 'Tailscale', exact: true });
        await tsTab.waitFor({ state: 'visible', timeout: 20_000 });
        await tsTab.click();
        const tsPanel = page.getByRole('tabpanel', { name: 'Tailscale', exact: true });
        await tsPanel.waitFor({ state: 'visible', timeout: 15_000 });
        const routesInput = tsPanel.locator('input[type="text"], input:not([type="checkbox"])').first();
        await routesInput.waitFor({ state: 'visible', timeout: 15_000 });
        await tsPanel.getByRole('grid', { name: 'Tailscale mesh peers', exact: true }).getByText('nova', { exact: true }).first().waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const acceptBox = tsPanel.locator('.af-setting-row').filter({ hasText: /Accept routes from other nodes/i }).first();
        const exitBox = tsPanel.locator('.af-setting-row').filter({ hasText: /Advertise this host as an exit node/i }).first();
        const mainBox = await page.locator('#main-content').boundingBox();
        const panelBox = await tsPanel.boundingBox();
        const clipX = mainBox ? Math.max(0, Math.ceil(mainBox.x)) : (panelBox ? Math.max(0, Math.floor(panelBox.x)) : 0);
        const clipY = panelBox ? Math.max(0, Math.floor(panelBox.y - 8)) : 0;

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: routesInput, placement: 'right', pad: 3 },
            { num: 2, locators: [acceptBox, exitBox], placement: 'right', pad: 6 },
          ],
          contextLocator: tsPanel,
          clipOverride: {
            x: clipX,
            y: clipY,
            width: VIEWPORT.width - clipX,
            height: VIEWPORT.height - clipY,
          },
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 10. security
  // =========================================================================
  {
    guide: 'security',
    step: '01-enable-2fa',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(
        browser,
        fixtures,
        unmockedLog,
        consoleErrors,
        async (p) => {
          await p.route(/\/api\/v1\/auth\/user\/2fa\/setup(?:\?.*)?$/, (route) =>
            route.fulfill({
              status: 200,
              contentType: 'application/json',
              body: JSON.stringify({
                otpauth_uri: 'otpauth://totp/AetherFlow:alex%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=AetherFlow',
                secret: 'JBSWY3DPEHPK3PXP',
              }),
            }),
          );
        },
      );
      try {
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: /Security/i }).click();
        await page.getByRole('button', { name: 'Enroll authenticator', exact: true }).click();

        const dialog = page.getByRole('dialog').first();
        await dialog.waitFor({ state: 'visible', timeout: 15_000 });
        const qrSvg = dialog.locator('svg[aria-label*="QR" i], svg[role="img"], svg').first();
        await qrSvg.waitFor({ state: 'visible', timeout: 15_000 });
        const codeInput = dialog.locator('input').first();
        await codeInput.fill('482917');
        await waitForSettle(page);

        const verifyBtn = dialog.getByRole('button', { name: /Verify and enable 2FA/i }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: qrSvg, placement: 'left' },
            { num: 2, locators: [codeInput, verifyBtn], placement: 'right' },
          ],
          contextLocator: dialog,
          smallDialog: true,
          minWidth: 960,
          padX: 72,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
  {
    guide: 'security',
    step: '02-sessions',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: /Security/i }).click();
        const heading = page.getByText('Active session families', { exact: true }).first();
        await heading.waitFor({ state: 'visible', timeout: 15_000 });
        await page.evaluate(() => {
          const main = document.querySelector('#main-content');
          if (main) main.scrollTop = main.scrollHeight;
        });
        await waitForSettle(page);

        const card = heading.locator(SECTION_ANCESTOR).first();
        const firstSession = card.getByText(/sess-fam-9a41f0c2/).first().locator(ROW_ANCESTOR);
        const lastSession = card.getByText(/sess-fam-3d92a7e5/).first().locator(ROW_ANCESTOR);
        const revokeAllBtn = card.getByRole('button', { name: 'Revoke all other sessions', exact: true }).first();

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locators: [firstSession, lastSession], placement: 'left' },
            { num: 2, locator: revokeAllBtn, placement: 'right' },
          ],
          contextLocator: card,
          minWidth: 1680,
          minHeight: 540,
          padX: 64,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },

  // =========================================================================
  // 11. backups
  // =========================================================================
  {
    guide: 'backups',
    step: '01-backups',
    run: async ({ browser, baseUrl, fixtures, unmockedLog, consoleErrors, outPath, optimize }) => {
      const { context, page } = await openFreshContext(browser, fixtures, unmockedLog, consoleErrors);
      try {
        await page.goto(`${baseUrl}/?tab=settings`, { waitUntil: 'domcontentloaded' });
        await page.getByRole('tab', { name: /Backups & restore/i }).click();
        const snapBtn = page.getByRole('button', { name: 'Run backup now', exact: true });
        await snapBtn.waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        const card = snapBtn.locator(SECTION_ANCESTOR).first();
        const manifestTable = card.locator('[role="grid"], table').first();
        await page.getByText(/aetherflow-db-20261125-0300\.sqlite\.zst/).first().waitFor({ state: 'visible', timeout: 15_000 });
        await waitForSettle(page);

        return await annotateAndCrop(page, outPath, {
          annotations: [
            { num: 1, locator: snapBtn, placement: 'top-left' },
            { num: 2, locator: manifestTable, placement: 'left' },
          ],
          contextLocator: card,
          minWidth: 1680,
          minHeight: 680,
          padX: 64,
          padY: 56,
        }, optimize);
      } finally {
        await context.close();
      }
    },
  },
];

async function main() {
  const opts = parseArgs(process.argv);
  const { chromium } = loadPlaywright();
  fs.mkdirSync(opts.out, { recursive: true });

  const selected = opts.guides
    ? GUIDE_STEPS.filter((s) =>
        opts.guides.includes(s.guide) || opts.guides.includes(`${s.guide}/${s.step}`),
      )
    : GUIDE_STEPS;

  if (selected.length === 0) {
    const valid = [...new Set(GUIDE_STEPS.map((s) => s.guide))].join(', ');
    throw new Error(`No matching guide steps for --guides. Valid guides: ${valid}`);
  }

  const { distDir, tempDir } = resolveWebDist(opts);
  const { server, baseUrl } = await startStaticServer(distDir);
  const fixtures = buildFixtures();

  let browser;
  const unmockedLog = [];
  const consoleErrors = [];
  const results = [];

  try {
    browser = await chromium.launch({ headless: true });

    for (const item of selected) {
      const outPath = path.join(opts.out, item.guide, `${item.step}.png`);
      const { bytes, optimizer, clip } = await item.run({
        browser,
        baseUrl,
        fixtures,
        unmockedLog,
        consoleErrors,
        outPath,
        optimize: opts.optimize,
      });
      results.push({
        id: `${item.guide}/${item.step}.png`,
        path: outPath,
        bytes,
        optimizer,
        dims: `${clip.width}x${clip.height}`,
      });
      console.log(`Captured ${item.guide}/${item.step}.png (${clip.width}x${clip.height}, ${(bytes / 1024).toFixed(1)} KiB, opt=${optimizer})`);
    }
  } finally {
    if (browser) await browser.close();
    await new Promise((resolve) => server.close(resolve));
    if (tempDir && !opts.keepTemp) {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  }

  console.log('\n--- Guide Capture Summary ---');
  for (const r of results) {
    console.log(`  ${r.id.padEnd(36)} ${r.dims.padStart(10)}  ${(r.bytes / 1024).toFixed(1).padStart(7)} KiB`);
  }
  if (unmockedLog.length > 0) {
    console.warn('\nUnmocked API requests encountered:');
    for (const entry of [...new Set(unmockedLog)]) {
      console.warn(`  - ${entry}`);
    }
  }
  if (consoleErrors.length > 0) {
    console.warn('\nBrowser console errors:');
    for (const err of [...new Set(consoleErrors)]) {
      console.warn(`  - ${err}`);
    }
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
