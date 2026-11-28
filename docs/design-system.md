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
7. **Strict CSP (`style-src 'self'`).** Theme, cadence, touch mode, and reduced motion are driven by `data-*` attributes on `<html>`. Templates never emit inline `style="..."`: the browser drops the attribute and the value silently does nothing in production. The rare computed value (a table column's share of the width) is set as one property on the style object, `style:width=...` or `style=("--name", ...)`, which the policy allows. A Rust contract test and a browser test hold both halves of this rule.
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
| `.af-page` | raw `<section>` | A tab's root. Its top-level blocks sit 24px apart, so nothing inside needs its own outer margin. |
| `.af-page-intro` | raw `<header>` | How every tab opens: `.af-page-title`, one `.af-page-lede` line of context, and the page's `.af-actions` at the far edge, closed by a hairline. Add `.af-page-intro-plain` when tabs follow directly, so two rules never stack. |
| `.af-canvas-section` | raw `<header>` / `<section>` | A block on the canvas with one hairline beneath it. |
| `.af-section` | `<Section title=…>` | A titled run of content. Transparent, no border, no radius. Its header is `.af-section-title` or `.af-section-head` (title plus actions) with a hairline underneath. |
| `.af-subsection` | raw | A nested group inside a section, marked by a left rule. |
| `.af-caps` | raw | The small uppercase label used for metric names and table headers. |
| `.af-hairline-grid` + `.af-tile` | raw | A responsive grid whose cells share single hairlines. Used for Services, Streaming, Marketplace, and metric strips. |
| `.af-row` | raw | One item in a stacked list, divided from the next by `--af-rule-soft`. |
| `.af-option` | raw | A selectable row or tile. Selection is a 2px indigo bar on the leading edge, never a fill. |
| `.af-actions` | raw | A run of actions: on a row or tile, one visible action and then the menu. The run pulls itself out by one button padding so the first *label* sits on the content edge, and wrapped lines stay on it. With `.af-actions-end`, or as the last child of `.af-section-head` / `.af-page-intro`, it hangs from the far edge instead and its last label ends on that edge; on a phone that run wraps under its title and is flush left again, except in a dialog, where the footer hangs from the far edge at every width. A filled button never goes inside a run that can wrap: it would start the wrapped line outside the content edge. Make it a sibling of the run. |
| `.af-flush-start` / `.af-flush-end` | raw | The same alignment for a lone text action outside a run. Use both on an action that ends a row on wide screens and wraps under it on a phone. |
| `.af-disclosure` | raw `<summary>` | A fold-out line such as "Full payload". One size (14px / 500) and one tap height everywhere; add `text-xs` only inside a tile. |
| `.af-code` | raw | Tinted monospace block for logs, payloads, and commands. |
| `.af-thumb` | raw | Tinted frame for a poster or thumbnail. |
| `.af-notice` + `-info` / `-warn` / `-danger` / `-ok` | raw | An inline message: a 2px tone-coloured rule on the left and tinted text. No box. |
| `.af-empty` | `<EmptyState>` | A left-aligned heading and one line of help. No illustration, no frame. |
| `.af-grid` | `<DataGrid>` | A frameless table: uppercase `.af-caps` headers, soft row rules, a hover tint on fine pointers. |

`.af-hairline-grid` uses `overflow: clip` and `-1px` child margins so any column count renders clean interior rules without clipping the page. A grid placed directly under a section header hangs from that header's rule, and a short last row is closed by the same hairline. Tiles never take `gap-*`; a tile's action row goes at the bottom (`flex flex-col` on the tile, `mt-auto` on the actions).

### Type

| Use | Class | Size / weight |
| :--- | :--- | :--- |
| Page title | `.af-page-title` | 24px / 600 |
| Dialog or drawer title | `.af-dialog-title` | 18px / 600 |
| Section title | `.af-section-title`, or the heading in `.af-section-head` | 15px / 600 |
| A named item in a section (tile name, row title) | `.af-item-title` | 14px / 600 |
| Small-caps label | `.af-caps` | 11px / 600 |

No `font-bold`. Monospace is for code, paths, ids, keys, hashes, addresses and versions; counts, names and measurements use the text face with `tabular-nums` where figures line up.

### Labels and values

- **Sentence case.** Buttons, headings, tabs and menu items read "Save settings". The names of the app's own areas and products (Approval Inbox, File Share, Audit Trail, FlowAI) keep their capitals. Change wording in the English catalog value, never the key.
- **Nothing raw.** Format through `af_web_core::format` (in a tab, the `crate::tabs::l10n` wrappers): `fmt_time` for every timestamp, `fmt_bytes` for sizes, `fmt_label` for backend states and event names (`PENDING_APPROVAL` becomes "Pending approval"), `fmt_or_dash` for a value that may be missing. `<Badge>` and `translate_with` apply the same rules to states and to timestamps passed as parameters.
- **No dangling labels.** A label with no value shows "—" or is left out; a list of facts is joined from its non-empty parts, so there is never a trailing separator.
- **No plural guesses.** Prefer "Mounts: 1" to "1 mounts".

### Tables

`<DataGrid>` cells show timestamps in the viewer's language and time zone, booleans as Yes/No, and "—" for an empty value; the raw value stays in the cell's `title` and is what sorting uses. Describe each column with `GridColumn::new`, `::numeric`, `::bytes` (sizes), `::duration` (seconds, shown as `1h 12m` like every other duration), or `::label` (backend states), and size it with `.narrow()` for ids, counts and short codes `.medium()` for names, hostnames, addresses and timestamps, or `.wide()` for messages, paths and keys. A table that fits its container shares the width by those weights. One that does not fit scrolls sideways, and takes its comfortable width while it does: every column gets its full design width (136px for a regular column), so sizes, addresses and dates are not cut short on a phone. The filter box and footer appear only when the table has rows.

---

## Controls

| Control | Classes / attributes | Contract |
| :--- | :--- | :--- |
| **Text action** | `.af-btn` (`<Button>`) | Transparent, no border. `data-tone="accent"` for the row's main action, `data-tone="danger"` for destructive ones. `min-height: 40px`, `44px` in Touch Mode. Padding and type size come from the class; templates add no `px-*`, `py-*`, `text-*` or `min-h-*`. |
| **Primary action** | `.af-btn-primary` (`<Button primary=true>`) | The only filled button: solid `--af-accent-bg` with white text. At most one per view. |
| **Destructive confirm** | `.af-modal .af-btn[data-tone="danger"][data-confirm="true"]` | The one place a second fill is allowed: the confirm button inside a destructive dialog. |
| **Toggle** | `.af-btn[aria-pressed]` | A pressed toggle carries the indigo underline. |
| **Switch** | `.af-btn[role="switch"]` | A text action with a small outlined track before its label. The track turns green when on. |
| **More actions menu** | `.af-menu-anchor` › `.af-menu-trigger` + `.af-menu` (`<ActionMenu label=…>`) | A native popover (`popover="auto"`), drawn in the top layer and anchored under its trigger. Closes on Escape or an outside click. Choosing an item returns focus to the trigger. |
| **Tabs** | `.af-tabs` › `.af-tab` / `.af-tab-active` (`<TabsBar>`) | Underline tabs on a hairline. The active tab has the indigo underline. |
| **Segmented filter** | `.af-segmented` › `.af-tab` | The same underline treatment for filters and view switches. |
| **Counts** | `.af-count` | A plain tabular number beside a tab or heading. |
| **Text input / select** | `.af-input` (`<SearchInput>`) | Transparent with a 1px `--af-border-control` outline and the control radius. One size everywhere; templates add width utilities only. |
| **Checkbox** | plain `<input type="checkbox">` | Flat square with an accent fill when checked. Styled globally, so no size or colour utilities. |
| **Dialog** | `<Modal>` / `<ConfirmDialog>` | The header (`.af-modal-head`) stays in view while the body scrolls. Actions sit in `.af-actions.af-actions-end` with Cancel first and the main action last, at the bottom right at every width; a draft form in a dialog passes `dialog=true` to `<DraftButtons>` to get the same order. A confirmation that permanently deletes or revokes something passes `danger=true`. Field labels are `text-xs text-slate-400` in every dialog. |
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

1. The one action people use most, as a text action with `data-tone="accent"` (or a link such as **Open app**).
2. A filled `.af-btn-primary` only when the row needs attention right now (for example **Update** when an update is available).
3. `<ActionMenu>` with everything else. Destructive items go last with `data-tone="danger"`.

Two cases deliberately keep a second visible action: approve/decline pairs (pairing requests, transcode approvals) and section-level service controls (the VPN daemon's Start, Stop, Restart). A decision should never be hidden in a menu.

Menu items are direct children of `<ActionMenu>` with class `af-btn`. Give the menu a label that names its subject, for example `More actions for {name}`.

### Touch targets

- Touch Mode (`html[data-touch-mode="true"]`) and coarse pointers raise buttons, tabs, inputs, and header controls to `min-height: 44px`.
- The mobile header (`390x844`) stays within two rows and 104px, including in Touch Mode.
- At `1024x768` all sidebar tabs plus Log out fit without scrolling.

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
- Hand-build a row of buttons with `flex gap-*`; use `.af-actions` so the labels line up with the text around them.
- Show a raw timestamp, byte count, or backend identifier.
- Combine an overlay class with `.af-section`, `.af-tile`, or `.af-row`.
- Use `backdrop-filter`, gradient rims, glow shadows, hover lift, or press-shrink transforms.
- Author `.light …` selectors; light overrides belong under `html[data-theme="light"]`.
- Emit `style="..."` (set a single property through the style object instead) or clip the root with `overflow-x: hidden`.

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
