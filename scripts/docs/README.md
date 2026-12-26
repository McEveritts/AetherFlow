# Dashboard Screenshot & Annotated Guide Generation (`scripts/docs/`)

See [Testing AetherFlow](../../docs/testing.md) for the broader Rust, Python, and E2E verification suite.

Generates deterministic **1440p (`2560x1440`, `deviceScaleFactor: 1`)** screenshots of the real Leptos/WASM dashboard in both **dark** and **light** themes (`docs/assets/screenshots/{dark,light}/*.png`), the `1280x640` social-preview crop (`docs/assets/screenshots/social-crop.png`), and **33 annotated step-by-step guide images** across 11 operator workflows (`docs/assets/guides/<guide>/<NN>-<step>.png`).

All captured data is synthetic (RFC 5737 / CGNAT / ULA IPs, `*.example.com` hostnames, fictional users, deterministic SHA-256 fake keys) served via Playwright route interception. `e2e/static-server.mjs` serves the bundle with the same Content-Security-Policy as the API. No live backend, database, or real server telemetry is touched.

Every view and every guide step gets a page of its own with fresh data, and four of them run at the same time (`--jobs`). A picture that fails does not stop the others and gets a second try. If it fails again, the run ends with a list of failures and exit code `1`.

## Prerequisites

- Node.js 22+ with Playwright installed (`npm ci` at repo root, or `PLAYWRIGHT_MODULE_PATH` set).
- Playwright Chromium browser installed (`npx --workspace @aetherflow/e2e playwright install chromium`).
- Either a built and staged `web/dist/` directory (`./scripts/build_wasm_frontend.sh --fast --stage`, or pass `--dist frontend-rs/dist` directly) **or** `gh` CLI authenticated to download a prebuilt release bundle (`aetherflow-linux-amd64.tar.gz`).
- For smaller PNG files, one of `oxipng`, `pngquant`, ImageMagick (`convert`), or the `sharp` Node module (resolved from the repo, from `e2e/`, or from `SHARP_MODULE_PATH`), tried in this order. Without any of them, or with `--no-optimize`, the files stay as the browser wrote them (`opt=none` or `opt=skipped` in the output).

## Full-Tab Screenshots (Dark & Light)

`scripts/docs/capture_screenshots.mjs` captures all 16 `TabId::ALL` dashboard tabs plus the `Security & 2FA` settings subtab, unauthenticated `Login` screen, floating `Command Palette` modal, native `McBrowser Code Editor`, and `Distributed Transcoding` cluster telemetry view (21 views × 2 themes = **42 PNGs**) plus `social-crop.png`:

```bash
# Regenerate all 42 dark + light screenshots and social-crop.png
node scripts/docs/capture_screenshots.mjs

# Capture a single theme only (dark | light | both)
node scripts/docs/capture_screenshots.mjs --theme dark
node scripts/docs/capture_screenshots.mjs --theme light

# Use an already extracted web/dist bundle
node scripts/docs/capture_screenshots.mjs --dist /path/to/web/dist

# Regenerate specific views only
node scripts/docs/capture_screenshots.mjs --theme both --tabs overview,login,command-palette,mcbrowser-editor,cluster-transcode

# Without a bundle in web/dist, download the one of a release. SHA256SUMS is not verified, so prefer --dist.
node scripts/docs/capture_screenshots.mjs --release v4.1.0
```

`--help` lists every option.

Output structure:

- `docs/assets/screenshots/dark/<view>.png` — 21 dark-theme views (`2560x1440`)
- `docs/assets/screenshots/light/<view>.png` — 21 light-theme views (`2560x1440`, driven by the real `aetherflow-theme = "light"` theme via `html[data-theme="light"]`)
- `docs/assets/screenshots/social-crop.png` — the upper part of `dark/overview.png` at half size (`1280x640`)

Valid `<view>` names:  
`overview`, `inbox`, `services`, `marketplace`, `mcbrowser`, `fileshare`, `streaming`, `mediaflow`, `flowai`, `network`, `cluster`, `users`, `audit`, `settings`, `notifications`, `quotas`, `security`, `login`, `command-palette`, `mcbrowser-editor`, `cluster-transcode`. `--tabs` also takes the extra Streaming views that a wrong name prints.

## Checking a UI Change

Use the same tool to look at a change, instead of a new script. Give `--out`, so that the committed pictures stay as they are:

```bash
# Phone and laptop size, dark and light: /tmp/shots/dark/settings-390x844.png and so on
node scripts/docs/capture_screenshots.mjs --out /tmp/shots --no-optimize --tabs settings,users --size 390x844,1440x900

# The same views in Firefox
node scripts/docs/capture_screenshots.mjs --out /tmp/shots-firefox --no-optimize --tabs settings,users --browser firefox

# Before and after: the same views from two bundles
node scripts/docs/capture_screenshots.mjs --out /tmp/before --no-optimize --dist /path/to/old/dist
node scripts/docs/capture_screenshots.mjs --out /tmp/after --no-optimize --dist /path/to/new/dist
```

To click, hover, measure, or change an API answer, write a small module and pass it with `--probe`. It runs on every selected view after the view is ready. Its result is printed as one line of JSON, and no other picture is taken:

```js
// probe.mjs
// Optional: runs before the page loads. Change the data, or add page.route() answers.
export async function setup({ page, fixtures }) {
  fixtures.serviceInventory = {}; // no services at all
}

// Optional: replaces the view's own check, which waits for content that setup() may have removed.
export async function ready(page) {
  await page.getByText('No services reported').waitFor();
}

export default async function ({ page, view, theme, size, picture }) {
  await page.getByRole('button', { name: 'Refresh services' }).hover();
  await picture('hover'); // <out>/<theme>/<view>-hover.png; picture('header', page.locator('header')) takes one element
  return page.evaluate(() => ({ overflows: document.documentElement.scrollWidth > innerWidth }));
}
```

```bash
node scripts/docs/capture_screenshots.mjs --probe probe.mjs --out /tmp/probe --tabs services --size 390x844
```

## Annotated Step-by-Step Guide Screenshots

`scripts/docs/capture_guides.mjs` drives real multi-step workflows (opening modals, pasting pairing strings, generating WireGuard keypairs, enrolling TOTP authenticators, editing TOML configs in McBrowser, switching peers), injects a non-destructive SVG/HTML callout overlay (dimming mask, 3px indigo-to-fuchsia rings, numbered badges, arrows), and crops to context.

It shrinks the PNG files in the same way. A picture above 590 KiB is reduced to 160 colors when ImageMagick is installed:

```bash
# Regenerate all 33 annotated guide images (11 guides)
node scripts/docs/capture_guides.mjs

# Or invoke through capture_screenshots.mjs --guides
node scripts/docs/capture_screenshots.mjs --guides

# Use an already extracted web/dist bundle
node scripts/docs/capture_guides.mjs --dist /path/to/web/dist

# Regenerate specific guides or individual steps
node scripts/docs/capture_guides.mjs --guides quickstart,marketplace
node scripts/docs/capture_guides.mjs --guides peer-pairing/02-open-window,network/02-wireguard-qr
```

Included guides (33 steps total):

1. `quickstart` (`01-sign-in`, `02-overview-tour`, `03-marketplace-install`)
2. `marketplace` (`01-find-app`, `02-install`, `03-progress`, `04-update`, `05-external-access`)
3. `peer-pairing` (`01-allow-server`, `02-open-window`, `03-pair-with-server`, `04-verify-codes`, `05-linked`)
4. `peer-grants` (`01-grants-editor`, `02-manage-server`, `03-identity-bar`)
5. `peer-storage` (`01-share-folder`, `02-transcode`)
6. `self-update` (`01-system-updates`, `02-progress`)
7. `flowai` (`01-providers`, `02-ask`, `03-proposal`, `04-approve`)
8. `mcbrowser` (`01-upload`, `02-share`, `03-edit`)
9. `network` (`01-wireguard-add-peer`, `02-wireguard-qr`, `03-tailscale`)
10. `security` (`01-enable-2fa`, `02-sessions`)
11. `backups` (`01-backups`)

## Notes

- `scripts/docs/` is intentionally outside Playwright's CI `testDir` (`e2e/tests/e2e`) so documentation capture scripts never run during CI test suites.
- Every run closes Chromium, shuts down its ephemeral loopback HTTP server, and removes any temporary release extraction directory automatically.
