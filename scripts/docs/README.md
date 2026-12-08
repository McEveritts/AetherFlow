# Dashboard Screenshot & Annotated Guide Generation (`scripts/docs/`)

See [Testing AetherFlow](../../docs/testing.md) for the broader Rust, Python, and E2E verification suite.

Generates deterministic **1440p (`2560x1440`, `deviceScaleFactor: 1`)** screenshots of the real AetherFlow v4.0.7 Leptos/WASM dashboard on the UI v2 "Softened A" Design System in both **dark** and **light** themes (`docs/assets/screenshots/{dark,light}/*.png`), the `1280x640` social-preview crop (`docs/assets/screenshots/social-crop.png`), and **33 annotated step-by-step guide images** across 11 operator workflows (`docs/assets/guides/<guide>/<NN>-<step>.png`).

All captured data is synthetic (RFC 5737 / CGNAT / ULA IPs, `*.example.com` hostnames, fictional users, deterministic SHA-256 fake keys) served via Playwright route interception against an ephemeral local static HTTP server hosting `web/dist`. No live backend, database, or real server telemetry is touched.

## Prerequisites

- Node.js 22+ with Playwright installed (`npm ci` at repo root, or `PLAYWRIGHT_MODULE_PATH` set).
- Playwright Chromium browser installed (`npx --workspace @aetherflow/e2e playwright install chromium`).
- Either a built and staged `web/dist/` directory (`./scripts/build_wasm_frontend.sh --stage`, or pass `--dist frontend-rs/dist` directly) **or** `gh` CLI authenticated to download a prebuilt release bundle (`aetherflow-linux-amd64.tar.gz`).
- For `social-crop.png` and PNG optimization: ImageMagick (`convert`), or the `sharp` Node module (resolved from the repo, from `e2e/`, or from `SHARP_MODULE_PATH`). Optimization runs a short-circuiting chain (`oxipng` -> `pngquant` -> `convert` PNG8 -> `sharp` PNG8) unless `--no-optimize` is set; tab captures are written unoptimized only when all four tools are absent or `--no-optimize` is passed, and if both `convert` and `sharp` are absent when creating `social-crop.png`, `main().catch` logs the failure and exits `1`.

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

# Override release tag or output directory
# (Note: in v4.0.3, default --release falls back to v4.0.1 and extracts release tarballs without verifying SHA256SUMS, so prefer --dist from a local staged build)
node scripts/docs/capture_screenshots.mjs --release v4.0.7 --out docs/assets/screenshots
```

Output structure:

- `docs/assets/screenshots/dark/<view>.png` — 21 dark-theme views (`2560x1440`)
- `docs/assets/screenshots/light/<view>.png` — 21 light-theme views (`2560x1440`, driven by the real `aetherflow-theme = "light"` theme via `html[data-theme="light"]`)
- `docs/assets/screenshots/social-crop.png` — `1280x640` top crop of `dark/overview.png`

Valid `<view>` names:  
`overview`, `inbox`, `services`, `marketplace`, `mcbrowser`, `fileshare`, `streaming`, `mediaflow`, `flowai`, `network`, `cluster`, `users`, `audit`, `settings`, `notifications`, `quotas`, `security`, `login`, `command-palette`, `mcbrowser-editor`, `cluster-transcode`.

## Annotated Step-by-Step Guide Screenshots

`scripts/docs/capture_guides.mjs` drives real multi-step workflows (opening modals, pasting pairing strings, generating WireGuard keypairs, enrolling TOTP authenticators, editing TOML configs in McBrowser, switching peers), injects a non-destructive SVG/HTML callout overlay (dimming mask, 3px indigo-to-fuchsia rings, numbered badges, arrows), and crops to context.

Unless `--no-optimize` is set, the script runs the short-circuiting PNG chain (`oxipng` -> `pngquant` -> `convert` -> `sharp`) plus a single 160-color PNG8 `convert` pass when a capture exceeds 590 KiB (retaining the PNG8 output only if smaller, without guaranteeing `< 590 KiB`):

```bash
# Regenerate all 33 annotated guide images (11 guides)
node scripts/docs/capture_guides.mjs

# Or invoke through capture_screenshots.mjs --guides
# (Note: --out is supported when calling capture_guides.mjs directly, not forwarded by --guides)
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
