# AetherFlow Design System

AetherFlow's Leptos WebAssembly dashboard (`frontend-rs/`) is drawn on **one surface**. Every tab and standalone route (`/login`, `/share`, `/oauth/consent`, `/oauth/device`) puts its content straight on the page canvas. Structure comes from spacing, type, and 1px rules. There are no cards, no recessed wells, and no pill-shaped controls or badges.

All styling lives in one Tailwind v4 stylesheet ([`frontend-rs/styles/input.css`](../frontend-rs/styles/input.css)) and the shared primitives in [`frontend-rs/crates/af-web-ui/`](../frontend-rs/crates/af-web-ui/src/primitives.rs).

---

## Principles

1. **One surface.** The page, the sidebar, and the header share one background colour. Content is never wrapped in a filled or four-sided-bordered box.
2. **Rules, not boxes.** A section is a heading over a hairline. Lists are rows divided by a soft rule. Grids of tiles share single hairlines between cells.
3. **Three radii.** `0` for structure, `var(--obs-radius-control)` (4px) for controls and overlays, `50%` for dots and avatars. Nothing else.
4. **One filled button.** `.af-btn-primary` is the only filled control on a page, used for the single most important action. Everything else is a text action.
5. **One visible action per row.** A row or tile shows its main action; every other action lives in that row's **More actions** menu.
6. **Colour means something.** Green is working, amber needs a person, rose is broken, grey is a plain fact. Indigo marks selection and the primary action only.
7. **Strict CSP (`style-src 'self'`).** Theme, cadence, touch mode, and reduced motion are driven by `data-*` attributes on `<html>`. Templates never emit inline `style="..."`.
8. **WCAG 2.1 AA.** Dark and light text pairs meet 4.5:1; control borders and focus rings meet 3:1.

### Where a bounded surface is still correct

| Surface | Why it keeps an edge or fill |
| :--- | :--- |
| Overlays: `.af-modal`, `.af-drawer`, `.af-popover`, `.af-menu`, `.af-toast` | They float above the page, so they need an opaque fill, a border, and a shadow. |
| Code, logs, and payloads: `.af-code` | Monospace blocks keep a faint tint so they read as a different kind of content. |
| Media placeholders: `.af-thumb` | Posters and thumbnails are content; the placeholder holds their shape. |
| Topology diagram: `.af-topology-frame` | The live diagram is one framed object with its own canvas. |
| Inputs: `.af-input` | A field has to be findable before it is focused, so it keeps a 1px outline. |

---

## Layout vocabulary

| Class | Primitive | What it draws |
| :--- | :--- | :--- |
| `.af-canvas-section` | raw `<header>` / `<section>` | A page intro on the canvas with one hairline beneath it. |
| `.af-section` | `<Section title=…>` | A titled run of content. Transparent, no border, no radius. Its header is `.af-section-title` or `.af-section-head` (title plus actions) with a hairline underneath. |
| `.af-subsection` | raw | A nested group inside a section, marked by a left rule. |
| `.af-caps` | raw | The small uppercase label used for metric names and table headers. |
| `.af-hairline-grid` + `.af-tile` | raw | A responsive grid whose cells share single hairlines. Used for Services, Streaming, Marketplace, and metric strips. |
| `.af-row` | raw | One item in a stacked list, divided from the next by `--af-rule-soft`. |
| `.af-option` | raw | A selectable row or tile. Selection is a 2px indigo bar on the leading edge, never a fill. |
| `.af-actions` | raw | The action cluster on a row or tile: one visible action, then the menu. |
| `.af-code` | raw | Tinted monospace block for logs, payloads, and commands. |
| `.af-thumb` | raw | Tinted frame for a poster or thumbnail. |
| `.af-notice` + `-info` / `-warn` / `-danger` / `-ok` | raw | An inline message: a 2px tone-coloured rule on the left and tinted text. No box. |
| `.af-empty` | `<EmptyState>` | A left-aligned heading and one line of help. No illustration, no frame. |
| `.af-grid` | `<DataGrid>` | A frameless table: uppercase `.af-caps` headers, soft row rules, a hover tint on fine pointers. |

`.af-hairline-grid` uses `overflow: clip` and `-1px` child margins so any column count renders clean interior rules without clipping the page.

---

## Controls

| Control | Classes / attributes | Contract |
| :--- | :--- | :--- |
| **Text action** | `.af-btn` (`<Button>`) | Transparent, no border. `data-tone="accent"` for the row's main action, `data-tone="danger"` for destructive ones. `min-height: 40px`, `44px` in Touch Mode. |
| **Primary action** | `.af-btn-primary` (`<Button primary=true>`) | The only filled button: solid `--af-accent-bg` with white text. At most one per view. |
| **Destructive confirm** | `.af-modal .af-btn[data-tone="danger"][data-confirm="true"]` | The one place a second fill is allowed: the confirm button inside a destructive dialog. |
| **Toggle** | `.af-btn[aria-pressed]` | A pressed toggle carries the indigo underline. |
| **Switch** | `.af-btn[role="switch"]` | A text action with a small outlined track before its label. The track turns green when on. |
| **More actions menu** | `.af-menu-anchor` › `.af-menu-trigger` + `.af-menu` (`<ActionMenu label=…>`) | A native popover (`popover="auto"`), drawn in the top layer and anchored under its trigger. Closes on Escape or an outside click. Choosing an item returns focus to the trigger. |
| **Tabs** | `.af-tabs` › `.af-tab` / `.af-tab-active` (`<TabsBar>`) | Underline tabs on a hairline. The active tab has the indigo underline. |
| **Segmented filter** | `.af-segmented` › `.af-tab` | The same underline treatment for filters and view switches. |
| **Counts** | `.af-count` | A plain tabular number beside a tab or heading. |
| **Text input / select** | `.af-input` (`<SearchInput>`) | Transparent with a 1px `--af-border-control` outline and the control radius. |
| **Checkbox** | `.obs-checkbox` | Flat square with an accent fill when checked. |
| **Meter** | `.af-meter` | A thin track with a filled portion, for usage and progress. |
| **Sidebar item** | `.af-nav-button.af-nav-active` | Active item has an indigo bar on the leading edge and brighter text. |

### Status and tags

| Class | Use |
| :--- | :--- |
| `.af-status` + `-ok` / `-warn` / `-bad` (`<Badge tone="success\|warning\|danger">`) | A coloured dot followed by coloured text. Green: working. Amber: needs a person. Rose: broken. |
| `.af-tag` (`<Badge>` with any other tone) | Grey text with no dot, for a plain fact such as "Stopped", a category, a port, or a version. Never outlined or filled. |
| `.af-tag-accent` | The same plain text in the accent colour, for "you are here" markers such as the active provider. |
| `.af-connection` | The header's API connection indicator: a status dot and a label. |

Do not use colour for anything else. In particular, indigo is never a status.

### Row and tile actions

Every row or tile follows the same order inside `.af-actions`:

1. The one action people use most, as a text action with `data-tone="accent"` (or a link such as **Open App**).
2. A filled `.af-btn-primary` only when the row needs attention right now (for example **Update** when an update is available).
3. `<ActionMenu>` with everything else. Destructive items go last with `data-tone="danger"`.

Two cases deliberately keep a second visible action: approve/decline pairs (pairing requests, transcode approvals) and section-level service controls (the VPN daemon's Start, Stop, Restart). A decision should never be hidden in a menu.

Menu items are direct children of `<ActionMenu>` with class `af-btn`. Give the menu a label that names its subject, for example `More actions for {name}`.

### Touch targets

- Touch Mode (`html[data-touch-mode="true"]`) and coarse pointers raise buttons, tabs, inputs, and header controls to `min-height: 44px`.
- The mobile header (`390x844`) stays within two rows and 104px, including in Touch Mode.
- At `1024x768` all sidebar tabs plus Log Out fit without scrolling.

---

## Tokens

All `--af-*` tokens are declared in `:root` (dark) and mirrored one-for-one in `html[data-theme="light"]`.

### Surface and structure

| Token | Dark | Light | Role |
| :--- | :--- | :--- | :--- |
| `--af-bg-canvas` | `#07090e` | `#f4f6fa` | The one page surface. |
| `--af-bg-chrome` | `#07090e` | `#f4f6fa` | Sidebar, header, and mobile dock. Equal to the canvas; a hairline separates them. |
| `--af-surface-overlay` | `#111624` | `#ffffff` | Opaque fill for modals, drawers, popovers, menus, toasts. |
| `--af-code-bg` | `#0c111b` | `#e9eef5` | Tint for `.af-code` and `.af-thumb`. |
| `--af-border-hairline` | `#232d42` | `#cbd5e1` | Section rules, grid dividers, chrome edges. |
| `--af-rule-soft` | `#161d2b` | `#e2e8f0` | Row dividers inside a list. |
| `--af-row-hover` | `#0e131d` | `#e9eef5` | Hover tint for rows and options (fine pointers only). |
| `--af-border-overlay` | `#33415c` | `#cbd5e1` | Overlay border. |
| `--af-border-control` | `#5f7191` | `#64748b` | Input outline and switch track. |
| `--af-shadow-overlay` | `0 18px 48px rgba(0,0,0,.55)` | `0 14px 36px rgba(15,23,42,.14)` | Overlay elevation only. |

### Text, selection, and status

| Token | Dark | Light | Role |
| :--- | :--- | :--- | :--- |
| `--af-fg-primary` | `#f1f5f9` | `#0f172a` | Primary text. |
| `--af-fg-secondary` | `#cbd5e1` | `#334155` | Secondary text and resting actions. |
| `--af-fg-muted` | `#94a3b8` | `#475569` | Metadata and plain-fact status. |
| `--af-accent-fg` | `#a5b4fc` | `#4338ca` | Accent text actions and links. |
| `--af-selection` | `#818cf8` | `#4f46e5` | Selection bar and active-tab underline. |
| `--af-accent-bg` / `-hover` | `#4f46e5` / `#4338ca` | `#4338ca` / `#3730a3` | Primary button fill. |
| `--af-status-ok` | `#34d399` | `#047857` | Working. |
| `--af-status-warn` | `#fbbf24` | `#92400e` | Needs a person. |
| `--af-status-bad` | `#fb7185` | `#be123c` | Broken. |
| `--af-danger-bg` / `-border` / `-fg` | `#3b121c` / `#e11d48` / `#fecdd3` | `#fff1f2` / `#be123c` / `#9f1239` | Destructive confirm button. |
| `--af-control-disabled-fg` | `#73849c` | `#526277` | Disabled label. Disabled controls keep `cursor: not-allowed` and never set `pointer-events: none`, so the tooltip explaining why stays reachable. |
| `--af-focus-ring` | `#818cf8` | `#4338ca` | 2px `:focus-visible` outline. |

Chart (`--af-chart-*`) and topology (`--af-topo-*`) tokens are unchanged. Some older surface tokens (`--af-surface-card`, `--af-surface-inset`, `--af-border-card`) remain defined for the code editor and topology diagram; do not use them for page content.

---

## Do not

- Wrap page content in a filled box, a four-sided border, or a rounded container.
- Use a radius other than `0`, `var(--obs-radius-control)`, or `50%`. In templates that means no `rounded`, `rounded-md` … `rounded-4xl`, or `rounded-[…]`; `rounded-full` is allowed only on an element with equal width and height (a dot or avatar).
- Reintroduce the retired classes: `.af-card`, `.af-card-interactive`, `.af-surface-inset`, `.af-tab-pill`, `.af-tab-pill-active`, `.af-badge`, `.af-status-pill`, `.af-warning-banner`, `.af-danger-banner`, `.obs-touch-pills`.
- Put more than one filled button in a view, or show a second action beside a row's main one outside the two exceptions above.
- Combine an overlay class with `.af-section`, `.af-tile`, or `.af-row`.
- Use `backdrop-filter`, gradient rims, glow shadows, hover lift, or press-shrink transforms.
- Author `.light …` selectors; light overrides belong under `html[data-theme="light"]`.
- Emit `style="..."` or clip the root with `overflow-x: hidden`.

---

## Enforcement

1. **Rust contract tests** (`frontend-rs/crates/af-web-ui/tests/design_contract.rs`, run by `cargo test --workspace`):
   - `css_has_no_cards_wells_or_pills_and_only_three_radii` rejects retired selectors and any radius outside the three allowed values.
   - `rust_templates_have_no_cards_wells_or_pills` scans every template for retired classes and disallowed `rounded*` utilities.
   - `overlays_never_combine_with_page_surface_classes` keeps overlays and page surfaces apart.
   - `semantic_tokens_have_complete_dark_light_parity` requires every `--af-*` token in both themes.
   - `css_forbids_glass_and_legacy_atmosphere_rules`, `rust_templates_forbid_blur_and_dead_classes`, and `rust_templates_forbid_legacy_glass_classes` keep the earlier glass styling out.
2. **Playwright suites** (`e2e/tests/e2e/`): `wasm.one-surface.spec.ts` opens every tab in both themes and fails if the browser paints a box, a pill, or an off-scale radius in page content (the bounded surfaces listed above are the only allowance); `wasm.display.spec.ts` checks computed tokens, touch targets, and the mobile header budget; `wasm.parity.spec.ts` and `wasm.mcbrowser-parity.spec.ts` check overlays, sidebar fit, and editor contrast; `wasm.a11y.spec.ts` runs axe WCAG AA scans in both themes. Specs reach actions inside a menu through `support/menus.ts` (`clickAction`, `revealAction`), which opens the owning menu first.
3. **Python contract suite** (`python3 -m tests.e2e.runner --mode contract`): F13–F18 feature contracts and B13–B18 boundaries, including the boxless section, tile, and row rules.
