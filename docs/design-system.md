# AetherFlow Design System

AetherFlow's Leptos WebAssembly dashboard (`frontend-rs/`) is drawn on **one surface**. Every tab and standalone route (`/login`, `/share`, `/oauth/consent`, `/oauth/device`) puts its content straight on the page canvas. Structure comes from spacing, type, and 1px rules. There are no cards, no recessed wells, and no pill-shaped controls or badges.

All styling lives in one Tailwind v4 stylesheet ([`frontend-rs/styles/input.css`](../frontend-rs/styles/input.css)) and the shared primitives in [`frontend-rs/crates/af-web-ui/`](../frontend-rs/crates/af-web-ui/src/primitives.rs). See [WASM Frontend Workspace](../frontend-rs/README.md) and [System Architecture](./architecture.md) for build and serving architecture.

---

## Principles

1. **One surface.** The page, the sidebar, and the header share one background color. Content is never wrapped in a filled or four-sided-bordered box.
2. **Rules, not boxes.** A section is a heading over a hairline. Lists are rows divided by a soft rule. Grids of tiles share single hairlines between cells.
3. **Three radii.** `0` for structure, `var(--obs-radius-control)` (4px) for controls and overlays, `50%` for dots and avatars. Nothing else.
4. **One filled button.** `.af-btn-primary` is the only filled control allowed in a view at once, reserved for the single most important screen CTA (or a highlighted Update CTA); everything else uses text actions (including `data-tone="accent"` inside multi-row lists).
5. **One visible action per row.** A row or tile shows its main action; every other action lives in that row's **More actions** menu.
6. **Color means something.** Green is working, amber needs a person, rose is broken, grey is a plain fact. Indigo marks selection and the primary action only.
7. **Strict CSP (`style-src 'self'`).** Theme (`data-theme`), density (`data-density`), refresh/high-refresh, touch, and reduced-motion modes are controlled via `data-*` attributes on `<html>`, never inline `style="..."` (which the browser drops under strict CSP). A rare computed value (like a table column width) uses a single style-object property (`style:width=...` or `style=("--name", ...)`), verified by both a Rust contract test and a browser spec.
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
| `.af-hairline-grid` + `.af-tile` | raw | A responsive grid whose cells share single hairlines. Used for Services, Marketplace, and metric strips. |
| `.af-row` | raw | One item in a stacked list, divided from the next by `--af-rule-soft`. |
| `.af-option` | raw | A selectable row or tile. Selection is a 2px indigo bar on the leading edge, never a fill. |
| `.af-actions` | raw | A run of actions (one visible action plus menu on rows/tiles).<br>• Pulls left by one button padding so the first *label* aligns on the content edge; with `.af-actions-end` (or last child of `.af-section-head`/`.af-page-intro`), hangs flush right and wraps flush left under its title on phones (dialog footers stay right-aligned).<br>• Never put a filled button inside a wrapping run; render it as a sibling instead. |
| `.af-flush-start` / `.af-flush-end` | raw | The same alignment for a lone text action outside a run. Use both on an action that ends a row on wide screens and wraps under it on a phone. |
| `.af-disclosure` | raw `<summary>` | A fold-out line such as "Full payload". One size (14px / 500) and one tap height everywhere; add `text-xs` only inside a tile. |
| `.af-code` | raw | Tinted monospace block for logs, payloads, and commands. |
| `.af-thumb` | raw | Tinted frame for a poster or thumbnail. |
| `.af-notice` + `-info` / `-warn` / `-danger` / `-ok` | raw | An inline message: a 2px tone-colored rule on the left and tinted text. No box. |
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

No `font-bold`. Monospace is for code, paths, IDs, keys, hashes, addresses and versions; counts, names and measurements use the text face with `tabular-nums` where figures line up.

### Labels and values

- **Sentence case.** Buttons, headings, tabs and menu items read "Save settings". The names of the app's own areas and products (Approval Inbox, File Share, Audit Trail, FlowAI) keep their capitals. Change wording in the English catalog value ([`frontend-rs/crates/af-web-core/catalogs/en.json`](../frontend-rs/crates/af-web-core/catalogs/en.json)), never the key.
- **Nothing raw.** Format through `af_web_core::format` (in a tab, the `crate::tabs::l10n` wrappers): `fmt_time` for every timestamp, `fmt_bytes` for sizes, `fmt_label` for backend states and event names (`PENDING_APPROVAL` becomes "Pending approval"), `fmt_or_dash` for a value that may be missing. `<Badge>` (the Rust component name rendering `.af-status`/`.af-tag`, not a pill) and `translate_with` apply the same formatting rules to states and timestamp parameters.
- **No dangling labels.** A label with no value shows "—" or is left out; a list of facts is joined from its non-empty parts, so there is never a trailing separator.
- **No plural guesses.** Prefer "Mounts: 1" to "1 mounts".

### Tables

`<DataGrid>` cells show timestamps in the viewer's language and time zone, booleans as Yes/No, and "—" for an empty value; the raw value stays in the cell's `title` and is what sorting uses.

Describe each column with `GridColumn::new`, `::numeric`, `::bytes` (sizes), `::duration` (seconds formatted as `1h 12m`), or `::label` (backend states), and size it with `.narrow()` for IDs, counts, and short codes, `.medium()` for names, hostnames, addresses, and timestamps, or `.wide()` for messages, paths, and keys.

Tables share column widths when fitting their container, and scroll sideways at full column width (`136px` base width) when narrower (such as on phones) so dates and sizes stay untruncated; the filter box and footer render only when rows exist.

---

## Controls

| Control | Classes / attributes | Contract |
| :--- | :--- | :--- |
| **Text action** | `.af-btn` (`<Button>`) | Transparent, no border. `<Button>` supports `primary=true`, `tone="danger"`, and `tone="success"`; `data-tone="accent"` (for row primary actions) is applied on raw `<button class="af-btn" data-tone="accent">` / `<a class="af-btn" data-tone="accent">`, and `data-tone="danger"` marks destructive actions. `min-height: 40px`, `44px` in Touch Mode. Padding and type size come from the class; templates add no `px-*`, `py-*`, `text-*` or `min-h-*`. |
| **Primary action** | `.af-btn-primary` (`<Button primary=true>`) | The only filled button: solid `--af-accent-bg` with white text. At most one filled `.af-btn-primary` per active view (use text `data-tone="accent"` inside multi-row lists). |
| **Destructive confirm** | `.af-modal .af-btn[data-tone="danger"][data-confirm="true"]` | The one place a second fill is allowed: the confirm button inside a destructive dialog. |
| **Toggle** | `.af-btn[aria-pressed]` | A pressed toggle carries the indigo underline. |
| **Switch** | `.af-btn[role="switch"]` | A text action with a small outlined track before its label. The track turns green when on. |
| **More actions menu** | `.af-menu-anchor` › `.af-menu-trigger` + `.af-menu` (`<ActionMenu label=…>`) | A native popover (`popover="auto"`), drawn in the top layer and anchored under its trigger. Closes on Escape or an outside click. Choosing an item returns focus to the trigger. |
| **Tabs** | `.af-tabs` › `.af-tab` / `.af-tab-active` (`<TabsBar>`) | Underline tabs on a hairline. The active tab has the indigo underline. |
| **Segmented filter** | `.af-segmented` › `.af-tab` | The same underline treatment for filters and view switches. |
| **Counts** | `.af-count` | A plain tabular number beside a tab or heading. |
| **Text input / select** | `.af-input` (`<SearchInput>`, `<input>`, `<select>`) | Transparent text input, `<select>`, or search field with a 1px `--af-border-control` outline and control radius. One size everywhere; templates add width utilities only. |
| **Checkbox** | plain `<input type="checkbox">` | Flat square with an accent fill when checked. Styled globally, so no size or color utilities. |
| **Dialog** | `<Modal>` / `<ConfirmDialog>` | Header (`.af-modal-head`) stays pinned while the body scrolls; footer `.af-actions.af-actions-end` puts Cancel first and confirm last on the bottom right (`<DraftButtons dialog=true>` in `tabs/settings/forms.rs` renders the dirty-status indicator plus **Discard changes**/**Save changes**).<br>• Destructive confirmations pass `danger=true` (`Services` Stop uses standard primary confirm; plugin toggles apply immediately); field labels use `text-xs text-slate-400`. |
| **Meter** | `.af-meter` | A thin track with a filled portion, for usage and progress. |
| **Sidebar item** | `.af-nav-button.af-nav-active` | Active item has an indigo bar on the leading edge and brighter text. |

### Status and tags

| Class | Use |
| :--- | :--- |
| `.af-status` + `-ok` / `-warn` / `-bad` (`<Badge tone="success\|warning\|danger">`) | Colored dot + colored text (`<Badge>` is the Leptos component rendering `.af-status`/`.af-tag`, not a pill): green working, amber needs attention, rose broken. |
| `.af-tag` (`<Badge>` with any other tone) | Plain grey text without a dot for statuses like "Stopped", categories, ports, or versions (never outlined or filled). |
| `.af-tag-accent` | The same plain text in the accent color, for "you are here" markers such as the active provider. |
| `.af-connection` | The header's API connection indicator: a status dot and a label. |

Do not use color for anything else. In particular, indigo is never a status.

### Row and tile actions

Every row or tile follows the same order inside `.af-actions`:

1. The one action people use most, as a text action on `<button class="af-btn" data-tone="accent">` / `<a class="af-btn" data-tone="accent">` (such as **Open app**).
2. A filled `.af-btn-primary` only for the single screen-level emphasized attention action (such as one **Update** action when the view has no other `.af-btn-primary`; use `data-tone="accent"` inside multi-row lists/grids so two filled buttons never appear in one view).
3. `<ActionMenu>` with everything else. Destructive items go last with `data-tone="danger"`.

Two exceptions keep both visible decision buttons side by side: approve/reject pairs (pairing requests and Approval Inbox `Inspect action`) and section-level service controls (VPN daemon Start, Stop, Restart). In `v4.0.3`, MediaFlow keeps **Approve transcode** inline and moves **Decline** into `<ActionMenu>`; keep high-impact approval buttons visible side by side across new decision views.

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
| `--af-accent-bg` / `--af-accent-bg-hover` | `#4f46e5` / `#4338ca` | `#4338ca` / `#3730a3` | Primary button fill (`--af-accent-border` styles accent borders). |
| `--af-status-ok` | `#34d399` | `#047857` | Working. |
| `--af-status-warn` | `#fbbf24` | `#92400e` | Needs a person. |
| `--af-status-bad` | `#fb7185` | `#be123c` | Broken. |
| `--af-danger-bg` / `-border` / `-fg` | `#3b121c` / `#e11d48` / `#fecdd3` | `#fff1f2` / `#be123c` / `#9f1239` | Destructive confirm button. |
| `--af-control-disabled-fg` | `#73849c` | `#526277` | Disabled label. Disabled controls keep `cursor: not-allowed` and never set `pointer-events: none`, so the tooltip explaining why stays reachable. |
| `--af-focus-ring` | `#818cf8` | `#4338ca` | 2px `:focus-visible` outline. |

Chart (`--af-chart-*`) and topology (`--af-topo-*`) use separate token sets. Legacy tokens (`--af-surface-card`, `--af-surface-inset`, `--af-border-card`) remain declared for CSS/test contract compatibility (and `--af-surface-inset` for `.af-markdown-preview th` / light-theme utility overrides), not for page content; the code editor uses `--af-code-bg` / `--af-ed-*` and the topology diagram uses `--af-topo-*`. `--obs-radius-control` (`4px`) remains the shared control/overlay border-radius token.

---

## Do not

- Wrap page content in a filled box, a four-sided border, or a rounded container.
- Use a radius other than `0`, `var(--obs-radius-control)`, or `50%`. In templates that means no `rounded`, `rounded-xs`, `rounded-md` … `rounded-4xl`, or `rounded-[…]`; `rounded-full` is allowed only on an element with equal width and height (a dot or avatar).
- Reintroduce the retired classes: `.af-card`, `.af-card-interactive`, `.af-surface-inset`, `.af-tab-pill`, `.af-tab-pill-active`, `.af-badge`, `.af-status-pill`, `.af-warning-banner`, `.af-danger-banner`, `.obs-touch-pills`.
- Put more than one filled button in a view, or show a second action beside a row's main one outside the two exceptions above.
- Hand-build a row of buttons with `flex gap-*`; use `.af-actions` so the labels line up with the text around them.
- Show a raw timestamp, byte count, or backend identifier.
- Combine an overlay class with `.af-section`, `.af-tile`, or `.af-row`.
- Use `backdrop-filter`, gradient rims, glow shadows, hover lift, or press-shrink transforms.
- Author `.light …` selectors; light overrides belong under `html[data-theme="light"]`.
- Emit `style="..."` (set a single property through the style object instead) or clip the root with `overflow-x: hidden`.

---

## UI v2 (Softened A: FlowAI, Overview, Services, Marketplace, Streaming, Network, Cluster)

UI v2 is still flat: a cleanup, not decoration. Boxes are defined by soft fills, not outlines. Piloted on **FlowAI** (`/?tab=ai`) and expanded in Phase 2 to the Dashboard (**Overview**), **Services**, **Marketplace**, **Streaming**, **Network** and **Cluster**, UI v2 introduces fill-first surfaces, a restrained three-step radius scale (`6px` / `8px` / `12px`), tonal controls, stroke icons, and a self-hosted geometric sans face—strictly confined to subtrees that opt in via `data-ui="v2"`. Every other tab and standalone route keeps the one-surface rules unchanged. See [UI v2 Foundation](./designs/ui-v2-foundation.md) for the rationale and page-by-page migration plan.

### Design rules

1. **Fill-first, faint lines.** A container that must read as a box gets a faint fill (`--af-v2-surface-1`, or `--af-v2-surface-2` on `surface-1`) and at most a 1px `--af-v2-border-subtle` line—never default or strong borders around page boxes. Controls (chips, secondary and ghost buttons, search and popover inputs, keyboard hints, inline code) are filled (`surface-2`, `surface-1` on dark canvas for search, or tone-soft for toned chips) with no border. Floating overlays (`.af-v2-popover`, `.af-menu`) keep a 1px `--af-v2-border-default` outline. Structural dividers (conversations column right edge, chat header bottom edge, table row lines, popover separators) use `--af-v2-border-subtle`.
2. **Three-step radius scale.** Inside `[data-ui="v2"]`, only `0`, `4px`, `50%` (dots and truly round elements), and `--af-radius-sm` (`6px`) / `--af-radius-md` (`8px`) / `--af-radius-lg` (`12px`) are allowed.
3. **No gradients anywhere in v2.** No decorative gradients, no dock fades, and a solid accent bar for active conversation rows.
4. **No shadows on page content.** Only floating overlays (`.af-v2-popover`, `.af-menu`, and the narrow conversations drawer `<dialog>`) use `var(--af-v2-shadow-popover)`. No `text-shadow`, `filter: drop-shadow(...)`, or `backdrop-filter`.
5. **Focus without halos.** Never draw `box-shadow` focus rings. A focus ring is a 2px `var(--af-v2-accent)` outline with a 2px outset (`outline: 2px solid var(--af-v2-accent); outline-offset: 2px`) on `:focus-visible` for buttons, chips, rows, and tiles. Use an inset ring (`outline-offset: -2px`) only where a scroll container would otherwise clip the outset ring. Text fields and the composer switch `border-color` to `var(--af-v2-accent)` on `:focus`/`:focus-within` (borderless fields hold a 1px transparent border at rest so focus never shifts layout). Focus color meets >= 3:1 contrast in both themes.
6. **Callouts use a left rule.** Approval (amber) and failure (rose) callouts have radius `0`, a tone-soft fill, no outer border except a 2px left rule using `--af-v2-warn-rule` / `--af-v2-bad-rule` (>= 3:1 against the callout fill), an untiled icon, faint tone hairlines (16–18% alpha) between facts, and tonal action buttons (14–16% alpha tone tint fill, tone text, no border, radius `sm`, weight `500`).
7. **One filled solid button per view.** In chat view it is the enabled Send button. On the admin no-provider welcome—once the provider catalog has loaded with no ready provider and Settings is writable—the welcome view omits its composer so "Set up a provider" (`.af-v2-btn-primary`) is the view's only solid button. On a read-only peer where Settings is not writable, the welcome view keeps its composer with a disabled Send button (and shows neither the setup card nor the member help panel). Everything else is a soft fill or ghost.
8. **Color semantics are unchanged.** Green means working, amber means needs a person, rose means broken, and indigo means selection or primary.
9. **The FlowAI mark is the only icon tile.** `.af-v2-mark` uses `--af-v2-accent-soft` with an accent icon (`--af-v2-accent`). Suggestion icons are neutral (`--af-fg-muted`) with no tile.

### Scope rule & how a page opts in

1. Set `data-ui="v2"` on the tab's root container (for example, `<section class="af-page af-flowai" data-ui="v2">`).
2. Compose screens from the `.af-v2-*` primitives and `<Icon name=IconName::… />` (`af_web_ui::icons`).
3. Prefix every v2 stylesheet rule with `[data-ui="v2"]` (or `html[data-theme="light"] [data-ui="v2"]` / `html[data-touch-mode="true"] [data-ui="v2"]` / `html[data-reduced-motion="true"] [data-ui="v2"]`). Unscoped `.af-v2-*` selectors fail CI.
   - **Frame hook exception:** A full-height v2 workspace may use ancestor shell selectors gated on `:has(...)` containing `[data-ui="v2"]` (for example, `[data-dashboard-main="true"]:has(> #dashboard-content > .af-flowai[data-ui="v2"])` and `#dashboard-content:has(> .af-flowai[data-ui="v2"])`) solely to lock outer layout/scroll while that v2 tab is mounted without leaking to one-surface tabs. Frame hooks never style `.af-v2-*` primitives, do not unlock the v2 radius scale on shell elements, and are treated as v2 by the gradient, shadow, and box-line contract guards (`rule_touches_v2`).
4. Keep strict CSP (`style-src 'self'` — no `style="..."` attributes), keep Tailwind `rounded-*` utilities out of Rust templates (radii belong in v2 CSS classes), and keep at most one filled solid primary CTA per active view.

### Font

UI v2 loads the self-hosted **Inter** variable font (`frontend-rs/public/fonts/Inter-latin.woff2` and `Inter-latin-ext.woff2`, licensed under SIL OFL 1.1 in `frontend-rs/public/fonts/LICENSE-Inter.txt`) under the isolated family name **`"AF Inter"`** (`font-weight: 100 900`, `font-display: swap`). The UI v2 icon shapes (`frontend-rs/crates/af-web-ui/src/icons.rs`) follow Lucide; their ISC text, with the MIT notice for the Feather-derived icons, ships in `frontend-rs/public/LICENSE-Lucide.txt`.

- `--af-font-ui: "AF Inter", ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif`
- `[data-ui="v2"]` activates `font-family: var(--af-font-ui); font-feature-settings: "cv11", "ss01";`.
- Naming the face `"AF Inter"` (not `"Inter"`) guarantees the legacy app-wide `--obs-font-sans` stack on one-surface pages is never altered.
- **Mobile code size:** on phones (viewports ≤760px; the rule is the `@container dashboard (max-width: 46rem)` block), Markdown `<pre>` code in FlowAI is `11.5px`. That keeps a common 46–47 character config line inside the 358px block; longer lines scroll behind the dropped-right-border cue.

### Radius scale

Inside `[data-ui="v2"]` (and `html[data-theme="light"] [data-ui="v2"]`) rules, `border-radius` may use only `0`, `4px` (`var(--obs-radius-control)`), `50%`, and the three v2 tokens below.

| Token | Value | Use |
| :--- | :--- | :--- |
| `--af-radius-sm` | `6px` | Controls: buttons, chips, inputs, conversation & picker rows, send button, provider icon tiles, scrollbar thumb. |
| `--af-radius-md` | `8px` | Popovers, `.af-menu`, Markdown table frames, 28px FlowAI mark, code blocks. |
| `--af-radius-lg` | `12px` | Composer, user bubble, suggestion tiles, 44px welcome mark, setup card, panels. |

### UI v2 tokens

Every `--af-v2-*` and `--af-radius-*` token is declared in `:root` (dark) and mirrored one-for-one in `html[data-theme="light"]`. Shared tokens (`--af-bg-canvas`, `--af-fg-primary`, `--af-fg-secondary`, `--af-fg-muted`, `--af-status-ok/warn/bad`) are reused directly where they match.

| Token | Dark | Light | Role |
| :--- | :--- | :--- | :--- |
| `--af-v2-surface-1` | `#0c1018` | `#ffffff` | Primary box fill (composer, suggestion tiles, popovers, panels, dark search input). |
| `--af-v2-surface-2` | `#121826` | `#eef1f6` | Secondary fill (chips, secondary buttons, hover/active rows, user bubble, light/popover inputs, keycaps, inline code). |
| `--af-v2-surface-3` | `#182032` | `#e5e9f1` | Hover/expanded fill for chips & secondary buttons, disabled Send/primary fill, provider icon tiles. |
| `--af-v2-surface-sunken` | `#090c13` | `#f7f8fb` | Recessed monospace blocks (fenced code, proposal JSON). |
| `--af-v2-border-subtle` | `#161d2b` | `#e6eaf1` | Faint dividers and the maximum border allowed on page boxes (composer, table frames, panels). |
| `--af-v2-border-default` | `#1f2839` | `#dbe1ea` | Floating overlay border (`.af-v2-popover`, `.af-menu`, narrow drawer). |
| `--af-v2-border-strong` | `#2c3850` | `#c3ccd9` | Scrollbar thumb fill only; forbidden on page-box borders in v2. |
| `--af-v2-fg-body` / `--af-v2-fg-faint` | `#d5dbe5` / `#78869c` | `#1e293b` / `#5b6b82` | Long-form prose body and quiet metadata (tuned to >= 4.5:1 WCAG AA on canvas, surface-1, and surface-2). |
| `--af-v2-accent` / `-strong` / `-strong-hover` / `-fg` | `#818cf8` / `#5856eb` / `#4f46e5` / `#c7d2fe` | `#4f46e5` / `#4f46e5` / `#4338ca` / `#3730a3` | Focus outline/border (>= 6:1), active bar, FlowAI mark icon, solid primary CTA (>= 5.3:1 with white text). |
| `--af-v2-accent-soft` / `-tint` / `-tint-hover` / `-hairline` | `rgba(99,102,241,.14)` / `.20` / `.28` / `rgba(129,140,248,.22)` | `rgba(79,70,229,.09)` / `.14` / `.22` / `.18` | FlowAI mark tile fill, accent chips, info callouts, fact hairlines, and tonal accent actions. The `-tint-hover` value here (`.28` dark, `.22` light) applies on Network & Cluster only, re-declared on `[data-ui="v2"]:where(.af-network, .af-cluster)`; the root value is `.22` dark, `.16` light. |
| `--af-v2-ok-soft` / `-tint` / `-tint-hover` / `-hairline` / `-rule` / `-fg` | `rgba(52,211,153,.10)` / `.16` / `.24` / `.18` / `#34d399` / `#a7f3d0` | `rgba(5,150,105,.08)` / `.14` / `.22` / `.18` / `#047857` / `#065f46` | Healthy/live status chips, switches, ok callouts/rules, and meters (rest & hover fills). The `-rule` value here (`#34d399` dark, `#047857` light) applies on Network & Cluster only, re-declared on `[data-ui="v2"]:where(.af-network, .af-cluster)`; the root value is `#34d399` dark, `#059669` light. |
| `--af-v2-warn-soft` / `-tint` / `-tint-hover` / `-hairline` / `-rule` / `-fg` | `rgba(251,191,36,.07)` / `.14` / `.22` / `.16` / `#fbbf24` / `#fde68a` | `rgba(245,158,11,.08)` / `.16` / `.24` / `rgba(217,119,6,.18)` / `#b45309` / `#92400e` | Warning chips, approval callouts, fact hairlines, 2px approval left rule (>= 3:1 vs fill), and tonal amber buttons. |
| `--af-v2-bad-soft` / `-tint` / `-tint-hover` / `-hairline` / `-rule` / `-fg` | `rgba(251,113,133,.10)` / `.15` / `.23` / `.18` / `#fb7185` / `#fecdd3` | `rgba(225,29,72,.08)` / `.14` / `.22` / `rgba(190,18,60,.16)` / `#be123c` / `#9f1239` | Failure callouts, fact hairlines, 2px failure left rule (>= 3:1 vs fill), and tonal rose buttons. |
| `--af-v2-accent-tint-hover` / `--af-v2-accent-rule` / `--af-v2-ok-rule` | `rgba(99,102,241,.22)` / `var(--af-v2-accent)` (`#818cf8`) / `#34d399` | `rgba(79,70,229,.16)` / `var(--af-v2-accent)` (`#4f46e5`) / `#059669` | Hover fill for tonal accent buttons and 2px left rules for `accent`/`info` and `ok` callouts/notices and the focused selected grid row (Dashboard shared additions; the two `*-rule` tokens are legal only on left-rule declarations). |
| `--af-v2-series-2` / `--af-v2-area-1` / `--af-v2-area-2` | `#38bdf8` / `rgba(129,140,248,.10)` / `rgba(56,189,248,.08)` | `#0284c7` / `rgba(79,70,229,.08)` / `rgba(2,132,199,.07)` | Secondary chart series stroke (sky) and flat translucent area fills for series 1 (indigo) and series 2 (sky); zero SVG gradients. |
| `--af-v2-chart-grid` / `--af-v2-track` / `--af-v2-map-canvas` | `var(--af-v2-border-subtle)` / `#182032` / `#090c13` | `var(--af-v2-border-subtle)` / `#e5e9f1` / `var(--af-v2-surface-sunken)` | Chart gridlines, 4px meter/progress tracks, and recessed topology map canvas fill. |
| `--af-v2-switch-track` | `#2c3850` | `#c3ccd9` | Off-state switch track fill (`>= 1.5:1` against both `surface-1` and `surface-sunken` panels while staying quiet). |
| `--af-v2-scroll-thumb` | `#56657f` | `#8291a6` | Thin scrollbar thumb fill for `.af-v2-modal-body` (`>= 3:1` against `surface-1` and `surface-sunken` in both themes). |
| `--af-v2-warn-surface` | `#181611` | `#fef7ec` | Opaque amber callout background so warn callouts on the canvas match dialog callouts in light theme. |
| `--af-v2-shadow-popover` | `0 24px 60px -20px rgba(0,0,0,.9)` | `0 16px 40px -20px rgba(15,23,42,.18)` | Overlay shadow ONLY (`.af-v2-popover`, `.af-menu`, narrow drawer `<dialog>`). |

#### Streaming-scoped fill aliases (`[data-ui="v2"]:where(.af-streaming)`)

The `--af-v2-fill-*` custom properties are declared on `[data-ui="v2"]:where(.af-streaming)` and `html[data-theme="light"] [data-ui="v2"]:where(.af-streaming)` in Streaming's shared-additions block, so they exist only on the Streaming page. They live there rather than on `:root`, so the global `:root` parity guard does not track them. They keep Streaming's data-viz stack bars (`.af-v2-stack-seg[data-tone]`) and light-theme status dots (`.af-v2-dot[data-tone]`) matched on vibrant mid-tone solid fills in light mode while aliasing the foundation tokens in dark mode. The light-theme dot fills are **Streaming-scoped**: they are written `[data-ui="v2"]:where(.af-streaming):where(html[data-theme="light"] *) .af-v2-dot[data-tone="…"]` (the untoned arm uses `.af-v2-dot:not([data-tone])`), so other v2 pages such as FlowAI keep the foundation's light dot colours. Every arm is (0,3,0): it ties the foundation's tone rules and wins by source order, and any later page rule of (0,3,0) or more still wins, so Streaming can restyle its own dots.

| Alias | Dark (`[data-ui="v2"]:where(.af-streaming)`) | Light (`html[data-theme="light"] [data-ui="v2"]:where(.af-streaming)`) | Role |
| :--- | :--- | :--- | :--- |
| `--af-v2-fill-ok` | `var(--af-status-ok)` (`#34d399`) | `#059669` | Direct play / healthy solid segment and light-theme ok dot. |
| `--af-v2-fill-accent` | `var(--af-v2-accent)` (`#818cf8`) | `var(--af-v2-accent)` (`#4f46e5`) | Direct stream / accent solid segment and light-theme accent dot. |
| `--af-v2-fill-warn` | `var(--af-v2-warn-rule)` (`#fbbf24`) | `#d97706` | Transcode / warning solid segment and light-theme warn dot. |
| `--af-v2-fill-bad` | `var(--af-v2-bad-rule)` (`#fb7185`) | `var(--af-v2-bad-rule)` (`#be123c`) | Error / disconnected solid segment and light-theme bad dot. |
| `--af-v2-fill-muted` | `var(--af-v2-fg-faint)` (`#78869c`) | `var(--af-v2-fg-faint)` (`#5b6b82`) | Unknown / inactive solid segment and light-theme muted dot. |

### UI v2 primitives

Every primitive is defined inside `@layer components` under `[data-ui="v2"]`, uses crisp `:focus-visible` outlines or accent input borders without halos (`>= 3:1`), expands interactive hit targets to `>= 44px` in Touch Mode and on coarse pointers, and suppresses all transitions/animations under reduced motion.

Page-scoped shared additions: the Dashboard's `.af-v2-facts` rules apply only on the Overview (`[data-ui="v2"]:where(.af-overview)`), and Streaming's whole `UI v2 shared additions (Streaming B1)` block applies only on Streaming (`[data-ui="v2"]:where(.af-streaming)`); both keep their specificity. Where a row below says "On Streaming", that refinement comes from Streaming's scoped block.

Streaming exclusion: Streaming was approved with only the v1 stylesheet, the foundation and its own sections, so every selector in the Dashboard's and Services and Marketplace's `UI v2 shared additions (…)` blocks, and every other page-section selector that names no class of its own page, carries `[data-ui="v2"]:where(:not(.af-streaming))` (no added specificity). A block scoped to its own page, like Settings', needs no exclusion.

Settings brings its own rules for `.af-v2-section-head`, `--pad`, `.af-v2-field`, `.af-v2-callout`, `.af-v2-meter`, `.af-v2-facts`, `.af-v2-rows`, `.af-v2-disclosure`, `.af-v2-table`, `.af-v2-code`, `.af-v2-toolbar`, `.af-v2-avatar`, `.af-v2-select`, and the switch and menu skins. They are scoped to `[data-ui="v2"]:where(.af-settings)` or `.af-settings`: they apply on the Settings page only. Where a row below says "On Settings", that refinement comes from those scoped rules.

Settings exclusion: Settings was approved with the v1 stylesheet, the foundation, FlowAI's sections and its own, so every Dashboard and Services/Marketplace shared rule, and every rule of their page sections that names no page of its own, excludes Settings at zero specificity (`[data-ui="v2"]:where(:not(.af-settings))`, or `.af-settings *` in the subject's `:where(:not(…))` list), beside the Streaming exclusion.

| Class | Modifiers | Role |
| :--- | :--- | :--- |
| `.af-v2-panel` | `--pad` | Flat container (`surface-1`, optional 1px `border-subtle`, `radius-lg`, no shadow); `--pad` adds `16px 18px 18px` (`14px` on phones). On Streaming: `--pad` adds `16px`. On Settings, `--pad` is `16px` and the panel head uses `.af-v2-panel-head`. |
| `.af-v2-panel-head` / `.af-v2-section-head` | `.af-v2-meta`, `.af-v2-tools`, `.af-v2-panel-lede` | Flex header row (`14px`/`15px` `600` title, `12.5px` faint meta, right-aligned wrapping tools; full-width tools on phones). On Streaming: `.af-v2-panel-head` is `min-height: 20px` / `line-height: 20px` with a `13.5px/600` title and a `12px` bottom margin, and on phones (`<= 640px`) a meta that does not fit drops under the title and wraps at spaces; `.af-v2-section-head` is `15px/600` with right-aligned tools that wrap on phones. |
| `.af-v2-tile` | — | Inner fill container (`surface-2` dark / `surface-sunken` light, `radius-md`, `10px 14px` padding) for nested summaries, totals, and trend cards. |
| `.af-v2-stats` / `.af-v2-stat` | `.af-v2-stat-label`, `.af-v2-stat-value`, `.af-v2-stat-unit`, `.af-v2-stat-sub` | Responsive KPI stat grid and tiles (`surface-1`, `radius-lg`, tabular `24px`/`600` value, `14px` muted unit, faint sub-copy). On Streaming: `repeat(auto-fit, minmax(200px, 1fr))`, 2-column compact on phones, `20px` values on phones, optional icons. |
| `.af-v2-meter` / `progress` | `.af-v2-meter-fill`, `.af-v2-meter-buffer`, `data-tone="ok\|warn\|bad\|muted\|two\|series-2"` | Flat 4px utilization bar (`--af-v2-track` background, `4px` radius, semantic fill tones) and matching native `<progress>` styling. On Streaming: `surface-3` track with accent or semantic tone fill. On Settings: `--lg` is `6px` and the track is `surface-3`. |
| `.af-v2-stack` / `.af-v2-stack-seg` | `--thin` (4px), `--lg` (8px), `data-tone="accent\|two\|ok\|warn\|bad\|muted"` | Segmented share bar (6px default, 2px segment gaps, `4px` outer radius). On Streaming: semantic tones use the `--af-v2-fill-*` aliases above. |
| `.af-v2-legend` / `.af-v2-swatch` | `--two`, `data-tone="ok\|warn\|bad\|muted\|series-2"` | Inline series or status legend with 8px circular color swatches and tabular counts. On Streaming: the row pairs `.af-v2-dot[data-tone]` status dots, labels and tabular counts, and wraps. |
| `.af-v2-facts` | `--wide`, `--inline` | Definition list (`dl`): 2-column grid (1-column on phones) with faint `dt` labels and readable `dd` values, or `--inline` flex row. Scoped to the Overview (`[data-ui="v2"]:where(.af-overview)`, same specificity) because FlowAI's approval-callout fact row also uses `.af-v2-facts`. On Streaming: `.af-v2-facts--wide`, `12px` faint `dt` and `13px` secondary `dd`, 1 column under `640px`. Settings has its own `<dl>` grid (`.af-v2-facts--wide`, `12px` faint `dt`, `13px` secondary `dd`). |
| `.af-v2-rows` / `.af-v2-row` | — | Stacked list rows with `12px` vertical padding and `1px solid var(--af-v2-border-subtle)` dividers between rows only. On Streaming: `10px` vertical padding. On Settings, rows are padded `10px 0`. |
| `.af-v2-callout` | `data-tone="warn\|bad\|accent\|ok"`, `.af-v2-callout-main`, `.af-v2-callout-title`, `.af-v2-callout-body` (`--mono`) | Radius `0`, 2px left tone rule, tone-soft fill, `12px 16px` padding, untiled icon, and optional right-aligned tonal action button. On Streaming: `2px` left rule for `warn`/`bad` attention states and a `2px` transparent left border for `accent`/`ok`, to keep text aligned. On Settings the callout is a grid whose icon sits on the first line, and it replaces `.af-notice-*`. |
| `.af-v2-seg` | `role="group"`, buttons with `aria-pressed` / `aria-selected` | Borderless filled segmented control (`surface-2` track, `3px` padding, `radius-md`, horizontal scroll without scrollbar; `26px` buttons, `surface-3` active in dark / `surface-1` in light). |
| `.af-v2-disclosure` | `details > summary`, `.af-v2-disclosure-chev` | Markerless `<details>` disclosure with a chevron `<Icon>` rotating `-90deg` to `0deg` when open and a 2px accent focus ring on `<summary>`. On Streaming: the `<summary>` is a focusable panel header. On Settings the summary has a `radius-sm` focus outline. |
| `.af-v2-table` | `.af-v2-table-num` | Flat table (`13px` body, `12px` faint headers, subtle row dividers, `surface-2` row hover; opt-in `.af-v2-table-num` right-aligns tabular numeric cells). Also skins `<DataGrid>` inside `[data-ui="v2"]` (numeric column right-alignment is applied per-view, e.g. Overview Top processes, rather than globally on `<DataGrid>`). On Streaming: `.af-v2-table-wrap` and right-aligned tabular numbers. On Settings it is panel-native (`10px 12px` cells, `16px` outer padding) and also skins `.af-grid`. |
| `.af-v2-toolbar` | — | Wrapping filter/action toolbar (`8px` gap; `280px` `.af-v2-input-wrap` on desktop, full width on phones). On Streaming: the `280px` search wrap goes full width on phones. |
| `.af-v2-select` / `select.af-v2-input` | `.af-v2-select--inline` | Borderless filled `32px` select with inline SVG chevron (`--inline` groups a visible faint `<label>` and `<select>` in one filled control). On Streaming: `.af-v2-select-label` is the faint visible label inside `--inline`, alongside a real `<label>` / accessible name. |
| `.af-v2-field` / `.af-v2-code` | `.af-v2-hint` | Stacked form field (`label` + control + faint hint) and recessed borderless monospace block (`surface-sunken` dark / `surface-2` light, `radius-md`). On Streaming: the field grid has a `6px` gap, a `12.5px/500` label and a `12px` faint hint; `.af-v2-code` is `12px`. On Settings, `.af-v2-hint[data-tone="bad"]` is the inline rose validation message. |
| `.af-v2-chip` | `--sm`, `data-tone="ok\|warn\|accent\|bad"` | Borderless filled chip (`radius-sm`, `surface-2` neutral or `*-soft` toned, `32px` / `30px` tall, `white-space: nowrap`). On Streaming: toned chips may use `*-tint`, and a static `<span>` chip is `24px` tall. |
| `.af-v2-sep` | `aria-hidden="true"` | Streaming only: inline metadata separator (`"·"` or `"/"`) with `margin-inline: 0.35em` so template whitespace never collapses. |
| `.af-v2-check` / `.af-v2-switch` | `:checked`, `[aria-checked="true"]` | Streaming only: `16px` accent checkbox and `34×20` (`radius-lg`) accent toggle switch with `50%` thumb. On Settings, `.af-v2-switch` is the skin of `[data-ui="v2"] .af-btn[role="switch"]`: 34×20 track (`radius-sm`) + 14×14 knob (`4px` radius), `inline-flex`, no gradient; `44×44` hit target in touch mode. |
| `.af-v2-poster` | `--sq`, `--sm` | Streaming only: media artwork frame (`56×84`, square `56×56`, compact `48×72`, `radius-sm`) with `surface-2` fallback. |
| `.af-v2-avatar` | `--md` (24px), `--lg` (56px, Settings) | Streaming only: neutral `20px` (`24px` `--md`) circular (`50%`) initial badge (`surface-3` fill). On Settings: round (`50%`) initial or `object-fit: cover` photo avatar (`surface-3` neutral for 20/24px; `accent-strong` for 56px profile). |
| `.af-v2-icon-btn` | `--sm`, `--round` | Square (`32px` / `30px`, `radius-sm`) or round (`50%`) borderless icon-only button (`surface-2` hover). |
| `.af-v2-btn` | `--sm`, `--lg`, `data-variant="ghost"`, `data-tone="accent\|warn\|danger"` | Borderless button (`radius-sm`, `36px` default): `surface-2` secondary, soft-filled ghost (`surface-2` rest, `--af-fg-secondary`, `surface-3` hover), or tonal accent/amber/rose (`*-soft`/`*-tint`, weight `500`; the accent tone is a Dashboard shared addition). |
| `.af-v2-btn-primary` | `--sm`, `--lg` | View's single filled solid accent CTA (`--af-v2-accent-strong`, white text, `radius-sm`, no shadow). On Settings it renders soft-filled when disabled. |
| `.af-v2-kbd` | — | Borderless keyboard hint (`4px` radius, `surface-2` fill). |
| `.af-v2-input` | `--mono`, `.af-v2-input-wrap` | Filled 34px input (`radius-sm`, 1px transparent resting border; `surface-1` dark / `surface-2` light & inside popovers; `border-color: var(--af-v2-accent)` on focus). On Streaming: `surface-2` inside panels, modals and popovers too, and `textarea.af-v2-input` is an auto-height mono textarea. On Settings, `select.af-v2-input`, `textarea.af-v2-input` and `.af-v2-select` are filled the same way (rose border on `aria-invalid="true"`). |
| `.af-v2-card` | — | Borderless interactive tile (`surface-1` fill, `surface-2` hover, `radius-lg`, no shadow). |
| `.af-v2-mark` | `--sm` (24px / `sm`), default (28px / `md`), `--lg` (44px / `lg`) | Soft accent FlowAI tile (`--af-v2-accent-soft` fill, `--af-v2-accent` icon, no gradient or shadow). |
| `.af-v2-popover` | `.af-v2-popover-anchor`, `data-align="start"` | Native `popover="auto"` floating overlay (`surface-1`, `1px solid var(--af-v2-border-default)`, `radius-md`, `--af-v2-shadow-popover`, `position-area` anchoring). |
| `.af-menu` (Settings skin) | `[data-ui="v2"].af-settings .af-menu` | Floating action menu (`surface-2` dark / `surface-1` light, `1px border-default`, `radius-md`, `--af-v2-shadow-popover`, `32px` items) opening right-aligned under its trigger; toned items are tone text on a neutral hover fill. |
| `.af-v2-scroll` | — | Subtle 6px / thin themed scrollbar (`radius-sm` thumb). |
| `.af-v2-divider` | — | 1px subtle horizontal separator (`--af-v2-border-subtle`). |
| `.af-v2-dot` | `data-tone="ok\|warn\|bad\|idle\|accent\|muted"` | 7×7 circular (`50%`) status dot (defaults to `--af-status-ok`; `idle` uses `--af-v2-fg-faint`). |

### Data-page patterns (Network & Cluster)

Network and Cluster opt in via `data-ui="v2"` on their root `<section>` and compose screens from the primitives below (declared under `/* === UI v2 data primitives (NC-B1) === */`), while shared v1 components (`Button`, `ActionMenu`, `Modal`, `Drawer`, `ConfirmDialog`, `TabsBar`, `SearchInput`, `DataGrid`, `EmptyState`, `.af-notice`, `.af-caps`, `.af-disclosure`, `.af-code`, `.af-setting-row`) automatically adopt the Softened A skin inside those roots (`/* === UI v2 skin for shared primitives (NC-B1) === */`).

Both sections share class names with the foundation and FlowAI, so every rule in them is scoped to `[data-ui="v2"]:where(.af-network, .af-cluster)`. `:where` adds no specificity, so page rules override them as before. A new data page joins by being added to that list; it does not inherit these rules from `data-ui="v2"` alone. `.af-v2-switch` and `.af-v2-sep` here are Network & Cluster's own skins; the "Streaming only" rows above describe Streaming's.

| Class | Modifiers / Children | Role |
| :--- | :--- | :--- |
| `.af-v2-page-head` | `.af-v2-page-title` (`h2`), `.af-v2-lede` + `.af-v2-sep` / `.af-v2-inline-list`, `.af-v2-page-actions` | Top page header (`22px / 650` title, `flex: 1 1 0` title block, inline `·`-separated metadata lede with wrapped-line separator clipping via `.af-v2-inline-list`, right-aligned actions; stacks below `48rem`). |
| `.af-v2-strip` + `.af-v2-tile` | `[data-cols="5"]`, `[aria-current="true"]`, `.af-v2-tile-label` / `-value` / `-unit` / `-meta` / `-note[data-tone]` | Interactive summary tile grid (`6` cols `>= 78rem`, `3` cols `>= 45rem`, `2` cols below; borderless `surface-1` tiles, `radius-lg`, `surface-2` hover/current). |
| `.af-v2-tabs` + `.af-v2-tab` | `af_web_ui::TabsBar` (`v2=true`, `tab_counts`, `aria_label`), `[aria-selected="true"]`, `.af-v2-tab-count[data-tone="warn"\|"bad"]` | Horizontally scrollable filled borderless sub-tabs (`32px`, `radius-sm`, inset focus ring) over a faint `--af-v2-border-subtle` baseline; keyed by tab id so count updates never unmount tabs. |
| `.af-v2-section` | `.af-v2-section-head`, `.af-v2-section-desc`, `.af-v2-section-actions` | Section cadence (`28px` gap) with `15px / 600` heading, compact `24px` status chips (`span.af-v2-chip`), and right-aligned actions. |
| `.af-v2-facts` + `.af-v2-fact` | `[data-cols="2"\|"3"\|"4"]`, `.af-v2-fact--wide`, `.af-v2-fact-label` / `-value`, `.af-v2-mono` | Key/value grid inside `.af-v2-panel` divided by `1px` `--af-v2-border-subtle` left/top lines (no `box-shadow`); stacks to 2 cols below `48rem` with wrapping on non-wide values. |
| `.af-v2-status` | `[data-tone="ok"\|"warn"\|"bad"\|"idle"\|"accent"]`, `.af-v2-status-meta` | Inline `7px` `.af-v2-dot` + sentence-case status text (`12.5px / 400`) with optional muted secondary metadata. |
| `.af-v2-callout` | `[data-tone="warn"\|"bad"\|"info"\|"ok"]`, `-title` / `-body` / `-facts` / `-actions` | Left-rule (`2px`) callout (`--af-v2-warn-surface` opaque amber fill, radius `0`, tone title + neutral body, disc bullet lists, `28px` tonal actions, `44px` in touch mode; actions wrap under body below `48rem`). |
| `.af-v2-toolbar` + `.af-v2-seg` | `.af-v2-search`, `.af-v2-toolbar-count` (hidden `< 48rem`), `<button aria-pressed="true">` | Table toolbar inside `.af-v2-panel` with `280px` filter input (16px icon 12px inside, 36px left padding), segmented filter (`surface-2` track, `surface-3` dark / `surface-1` light active), and right count. |
| `.af-v2-table-wrap` + `.af-v2-table` + `.af-v2-grid-host` | `af_web_ui::DataGrid` (`v2=true`, `count_label`, `show_kbd_footer`, `GridColumn::{status_tone,primary,icon_from,with_class}`), `.af-v2-num`, `.af-v2-name`, `.af-v2-table-foot` | Unified Softened A table & `DataGrid` v2 mode inside `.af-v2-panel` (`12px/500` `th`, `11px 16px` `td`, `44px` `DataGrid` rows, `--af-v2-border-subtle` row dividers, `surface-2` hover, `.af-v2-kbd` footer, single keyboard focus stop; the first and last columns stay `16px` from the panel edges (a row-actions column keeps its own inset), stacked rows carry that inset themselves and share a `44px` touch height, and numeric headers end where their values end; without a `count_label` the toolbar reads `1 row` / `{count} rows`). |
| `.af-v2-modal-body` | `dialog.af-modal[open]:has(> .af-v2-modal-body)`, optional `.af-modal-footer` | Opt-in flex-column modal scroll body with non-scrolling header/footer, `scrollbar-gutter: stable`, `20px` bottom padding, and a `>= 3:1` `--af-v2-scroll-thumb` with no stepper arrows (no gradient fades). Dialog textareas have no resize grabber, and a footer's ghost dismiss reads like a filled secondary. |
| `.af-v2-rows` + `.af-v2-row` | `.af-v2-row-title` / `-desc` / `-control` | Stacked settings rows (`1fr auto`, `16px 18px`, subtle top separators; stacks below `48rem`). |
| `.af-v2-switch` | `<input type="checkbox" role="switch">` or `<button role="switch">` | `34×20` pill track (`--af-v2-switch-track` off, `accent-strong` on) + `14px` circular knob; expands to `44×44` hit target in touch mode without stretching the track. |
| `.af-v2-disclosure` | `<details class="af-v2-disclosure">` + `IconName::ChevronRight` (`.af-v2-disclosure-chevron`) | Custom disclosure hiding native `<summary>` triangles; `14px` chevron rotates `90deg` when `[open]` (zero transition under reduced motion; `44px` hit target in touch mode). |
| `.af-v2-field`, `.af-v2-select`, `.af-v2-meter`, `.af-v2-empty` | `.af-v2-meter[data-tone="ok"\|"warn"\|"bad"]` | Vertical labeled field, borderless filled `<select>` with SVG chevron (no gradient), `4px` progress bar (`4px` radius), and centered panel empty state. |

- **Two count props on `TabsBar`**: these pages pass `tab_counts` (`.af-v2-tab-count`, on buttons keyed by tab id that stay mounted across updates); `counts` (`.af-v2-count` chips, used by Marketplace) selects the other render path and wins if both are passed.
- **Records that refresh**: give a v2 `DataGrid` over polled data a `row_key` naming a stable row field. Rows are then keyed by it, so the active row, `aria-activedescendant`, `aria-selected` and a text selection stay with the record when a poll reorders it.
- **Keyboard hints**: translate a template with `{arrows}` and `{enter}` tokens and pass it to `af_web_ui::render_kbd_hint`; don't build keycaps from words in the translation.
- **Secondary and ghost buttons**: both rest on the soft `surface-2` fill in both themes, on the page and in panels. Don't give a light secondary an outline or a white fill, and don't make a ghost transparent.
- **Controls in dialogs**: inputs and selects are borderless fills in both themes, including inside a sunken `.af-v2-panel`. Don't give them a resting `border-color` in page CSS: it out-ranks the shared focus rules and hides keyboard focus.

Shared v1 components (`AreaChart`, `TimeSparkline`, `Section`, `DataGrid`, `SearchInput`, `EmptyState`, `SkeletonBox`, `.af-btn`, `.af-input`, `.af-notice*`, `.af-segmented`/`.af-tab`, `.af-disclosure`, `.af-tag`, and `dialog.af-modal`) are also skinned automatically via `[data-ui="v2"]`-scoped CSS rules without altering their Rust templates on unmigrated tabs.

On Streaming, its scoped block also skins the shared v1 components (`TabsBar`, `Section`, `Badge`, `EmptyState`, `SkeletonBox`, `Modal`, `Drawer`, `TelemetryChart`, `DataGrid`, `.af-btn`, `.af-input`, `.af-notice`, `.af-disclosure`, `.af-option`, `.af-code`) under `[data-ui="v2"]:where(.af-streaming)`, so non-v2 tabs and the other v2 pages are unchanged. In the v2 skin, `.af-btn[data-variant="ghost"]` maps to the same soft-filled ghost as `.af-v2-btn` (D11). `DataGrid` body cells are 13px / 18px line height, as in the `.af-v2-table` contract; headers stay 12px / 500 in the faint tone. The size sits on the `td`, because the table's Tailwind `text-sm` utility outranks any components-layer rule on the table. The modal close button is a 32×32 box (44×44 in Touch Mode), centred on the title row, with a 16px masked ×. A drawer that becomes a full-width sheet (`<= 640px`) drops its left border.

---

## Enforcement

1. **Rust contract tests** (`frontend-rs/crates/af-web-ui/tests/design_contract.rs`, run by `cargo test --workspace`):
   - `css_has_no_cards_wells_or_pills_and_only_three_radii` rejects retired selectors and enforces selector-aware radii: non-v2 CSS allows only `0`, `var(--obs-radius-control)`, and `50%`; `[data-ui="v2"]` (and `html[data-theme="light"] [data-ui="v2"]`) rules allow `0`, `4px`, `50%`, `var(--obs-radius-control)`, and `var(--af-radius-sm|md|lg)`.
   - `v2_primitives_are_scoped_to_data_ui_v2` and `v2_data_primitives_are_declared_and_scoped` ensure every `.af-v2-*` selector is prefixed with `[data-ui="v2"]` and all required foundation and data primitives are declared inside `@layer components`.
   - `v2_skin_for_shared_primitives_is_strictly_scoped` and `v2_nc_page_sections_are_strictly_v2_scoped` verify every shared v1 primitive skin rule and every Network/Cluster page section rule (`NC-B1`…`NC-B5`) lives exclusively inside `[data-ui="v2"]` so unmigrated one-surface tabs never change.
   - `v2_nc_shared_sections_are_scoped_to_the_network_and_cluster_roots` keeps the two shared Network & Cluster sections off other v2 pages; `v2_nc_sections_never_make_a_ghost_button_transparent`, `light_theme_buttons_are_soft_filled_and_menu_items_stay_transparent_at_rest` and `nc_tone_line_exemptions_all_match_a_declaration` hold the button fills and keep the box-line exemption list free of stale entries.
   - `streaming_v2_css_is_scoped_to_streaming` checks both directions. Every selector in the `UI v2 shared additions (Streaming B1)` block carries `[data-ui="v2"]:where(.af-streaming)` on each `[data-ui="v2"]` compound (never the exclusion, never in an `:is()`/`:where()` list that also admits another page), and every selector in the four Streaming page sections names `.af-streaming` or an `.af-st-*` / `.af-streaming-*` class on its subject or an ancestor compound (not inside `:not()`, and inside `:is()`/`:where()` only in every arm). After the UI v2 foundation, every selector outside Streaming's sections, including rules after its last section, carries `[data-ui="v2"]:where(:not(.af-streaming))`; it may instead require a class that Streaming's sources (app shell, tab frame, `tabs/streaming`, and the `af-web-ui` components it mounts) never emit, which is how another page's positively scoped block (Settings') passes. `OTHER_PAGE_STREAMING_EXCEPTIONS` lists FlowAI's three `:has(> .af-flowai…)` frame hooks. `@keyframes` steps and nested rules are skipped, and each violation names the selector's own line.
   - `v2_forbids_uppercase_text_transform` and `v2_overrides_every_v1_uppercase_selector` enforce sentence-case typography inside `[data-ui="v2"]` (excluding `.af-v2-kbd`, FlowAI's `.af-v2-convos-group-label` and Streaming's `.af-v2-poster` initials) and ensure every v1 `text-transform: uppercase` rule has a matching `[data-ui="v2"] … { text-transform: none; }` reset.
   - `v2_tables_and_tiles_use_only_subtle_or_no_borders` ensures v2 tables and summary tiles never draw borders heavier than `var(--af-v2-border-subtle)`. The shared `--af-v2-ok-rule` / `--af-v2-accent-rule` are also legal as whole tokens on left-rule declarations (the selected-row and tone rules), except for Network & Cluster rules: those inside their page sections, and any rule whose selector list names `.af-network` or `.af-cluster` outside `:not(…)`, wherever it is written (`v2_table_tile_border_rule_allows_only_shared_left_rules`).
   - `sunken_dialog_control_rules_never_hide_the_focus_border` and `v2_grid_columns_share_their_edges_with_headers_and_toolbar` keep dialog controls borderless with a visible focus border, and hold the numeric-header and first-column alignment of v2 tables.
   - `v2_radius_scale_tokens_are_exact` locks `--af-radius-sm` (`6px`), `--af-radius-md` (`8px`), and `--af-radius-lg` (`12px`) in both `:root` and `html[data-theme="light"]` and rejects any extra `--af-radius-*` tokens.
   - `css_gradients_are_strictly_bounded` forbids all gradients inside `[data-ui="v2"]` rules and `:has(... [data-ui="v2"])` frame hooks while preserving existing v1 structural switch/grid/topology/edge-fade uses.
   - `v2_shadows_are_overlay_only` ensures v2 `box-shadow` (including `:has(... [data-ui="v2"])` frame hooks) is only `none` or `var(--af-v2-shadow-popover)` on overlay selectors (popovers, `.af-menu`, `dialog`/drawers), and forbids `text-shadow`, `drop-shadow()`, and `backdrop-filter` in v2.
   - `v2_boxes_use_subtle_lines` enforces an allowlist (plus the exact Network & Cluster callout, notice and checkbox declarations listed in `NC_TONE_LINE_EXEMPTIONS`) on border declarations in non-overlay v2 rules and `:has(... [data-ui="v2"])` frame hooks: visible border colors may only be `var(--af-v2-border-subtle)`, the v2 tone rule/hairline tokens (`--af-v2-warn-rule`, `--af-v2-bad-rule`, `--af-v2-warn-hairline`, `--af-v2-bad-hairline`, plus the Dashboard shared additions `--af-v2-ok-rule` and `--af-v2-accent-rule`, legal only on left-rule declarations — `border-left`, `border-left-color`, `border-inline-start*` — to upstream to FlowAI at merge), `transparent`/`0`/`none`, or `var(--af-v2-accent)` where the styled element itself holds focus (overlays — popovers, `.af-menu`, `dialog`/drawers — remain exempt, and `.af-v2-dot` status glyphs are exempt only for the `<= 1.5px` `var(--af-fg-muted)` off-state ring). Focus counts only when `:focus`/`:focus-visible`/`:focus-within` sits on the subject compound, or inside a `:has(...)` on it; inside `:is()`/`:where()` every alternative must be one of those three, and focus on an ancestor or sibling compound or inside `:not(...)` does not count.
   - The radius, gradient, shadow, and box-line guards also read `@keyframes` steps: steps of an `af-v2-*` animation follow the v2 rules, all others the one-surface rules.
   - `rust_templates_have_no_cards_wells_or_pills` scans every template for retired classes and disallowed `rounded*` utilities (`af-v2-*` classes are allowed; Tailwind `rounded-*` utilities remain forbidden; only Rust doc-comment lines `///` and `//!` are skipped so prose mentioning "rounded" does not false-positive).
   - `v2_templates_forbid_tailwind_radius_and_shadow_utilities` enforces that UI v2 templates (Settings, Notifications, and any `data-ui="v2"` template) never use Tailwind `rounded-*`, `shadow-*`, `bg-gradient-*`, `backdrop-*`, or `ring-*` utilities, nor Tailwind colour utilities (`text-rose-300`, `bg-white`, `text-[var(--…)]`). The one exemption is the block between the `// v1-default-classes: begin` and `// v1-default-classes: end` markers in `tabs/settings/forms.rs`, which holds the classes the shared form widgets still emit on v1 pages.
   - `settings_v2_css_is_scoped_and_other_pages_exclude_it` requires a positive `.af-settings` scope on every Settings selector and the Settings exclusion on every Dashboard and Services/Marketplace selector that could reach the page, including rules appended after the Settings sections. Because Settings has its own skins, the menu-danger, disabled-button and callout-button cascade checks judge only selectors outside `.af-settings`.
   - `overlays_never_combine_with_page_surface_classes` keeps overlays and page surfaces apart.
   - `semantic_tokens_have_complete_dark_light_parity` requires every `--af-*` token (including all `--af-v2-*` and `--af-radius-*` tokens) in both themes.
   - `css_forbids_glass_and_legacy_atmosphere_rules`, `rust_templates_forbid_blur_and_dead_classes`, and `rust_templates_forbid_legacy_glass_classes` keep `backdrop-filter` and earlier glass styling out everywhere.
   - `rust_templates_never_emit_a_style_attribute` rejects inline HTML `style="..."` attributes in Rust UI templates under strict `style-src 'self'` CSP.
2. **Playwright suites** (`e2e/tests/e2e/`): `wasm.one-surface.spec.ts` opens every tab in both themes and fails if the browser paints a box, a pill, or an off-scale radius in one-surface content, while verifying that `[data-ui="v2"]` subtrees stick strictly to the `{0, 4px, 6px, 8px, 12px, 50%}` radius set, have no page shadows or gradients, and pass the runtime subtle box-line audit (`checkV2BoxLines`: non-overlay v2 borders only paint `--af-v2-border-subtle`, v2 tone rule/hairline tokens, `transparent`, or `--af-v2-accent` when focused; the only `.af-v2-dot` exemption is the off-state ring, with every visible side at most 1.5px in `--af-fg-muted`); `wasm.display.spec.ts` checks computed tokens, touch targets, and the mobile header budget; `wasm.parity.spec.ts` and `wasm.mcbrowser-parity.spec.ts` check overlays, sidebar fit, and editor contrast; `wasm.a11y.spec.ts` runs axe WCAG AA scans in both themes. Specs reach actions inside a menu through `support/menus.ts` (`clickAction`, `revealAction`), which opens the owning menu first.
3. **Python contract suite** (`python3 -m tests.e2e.runner --mode contract`; see [Testing AetherFlow](./testing.md)): F13–F18 feature contracts and B13–B18 boundaries, including the boxless section, tile, and row rules.

---

## UI v2 shared additions (Services & Marketplace)

Added in `frontend-rs/styles/input.css` under `/* === UI v2 shared additions (Svc/Mkt B1) === */` and `/* === Svc/Mkt v2 tokens (B1) === */` (scoped strictly under `[data-ui="v2"]` and `html[data-theme="light"] [data-ui="v2"]`, with Touch Mode `>= 44px` hit targets, reduced-motion suppression, and `2px solid var(--af-v2-accent)` focus outlines with `2px` offset). Children of horizontally scrolling strips (`.af-v2-seg`, `.af-tabs`, `.af-segmented`) use an inset ring (`outline-offset: -2px`) instead, so the strip's `overflow-x: auto` cannot clip it.

The shared section sits after FlowAI's page CSS in `input.css`. Keep that order: FlowAI's page CSS also styles `.af-v2-facts` at the same specificity, so the Services fact grid depends on coming later.

### The FlowAI guard

FlowAI, the Dashboard (Overview), Network, Cluster and Settings are signed-off v2 pages, and their markup uses several of the generic classes these skins target (`.af-v2-facts`, `.af-v2-btn--sm`, `.af-menu`, `.af-menu-trigger`, `.af-btn`, `select.af-v2-input`, `.af-code`, `.af-v2-meter`). So every rule in the shared section carries a zero-specificity guard that excludes those pages on its subject compound, before any pseudo-element:

```css
[data-ui="v2"] .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *)) { … }
[data-ui="v2"] .af-menu > .af-btn:where(:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *))::before { … }
```

- **Zero specificity (`:where`).** The guard changes no cascade outcome between the shared section and the page sections, which often override a shared skin at equal specificity by source order.
- **On the subject, as `:not(.af-flowai *, .af-overview *, .af-network *, .af-cluster *, .af-settings *)`.** The guard holds wherever the `[data-ui="v2"]` ancestor sits. The older `[data-ui="v2"]:not(.af-flowai) X` form does not: the descendant combinator lets any other v2 ancestor match, so the `.af-empty` rules use the subject form too.
- **Tokens and `:root` blocks need no guard.**
- **Other v2 pages still inherit the skins.** Later pages get them unchanged; this guard excludes only `.af-flowai`, `.af-overview`, `.af-network`, `.af-cluster` and `.af-settings`. Streaming is excluded separately, by `[data-ui="v2"]:where(:not(.af-streaming))` on every selector in this section.
- **The Dashboard's shared section.** Its selectors that would reach Services or Marketplace carry the same kind of exclusion, and it also lists `.af-network *` and `.af-cluster *`. `v2_other_pages_shared_skin_exclusions_cover_network_and_cluster` checks both sections: every Dashboard selector with a page exclusion, and every selector of this shared section, excludes both Network and Cluster, and no other rule in either takes a page root as its subject (apart from the Dashboard's chart-token rule). It also pins the Dashboard section's selectors by identity, with and without an exclusion, so adding, dropping or moving one fails until the lists in `design_contract.rs` are updated. It does not say that the Dashboard section cannot reach Network or Cluster: its unexcluded selectors can.
- **Use this pattern for every new generic skin in the shared section.** The contract tests below reject an unguarded or misplaced guard.

The other direction is still open: FlowAI's unscoped `[data-ui="v2"] .af-v2-facts` rule and its narrow-viewport fact rules apply to the Services facts for the properties the shared section does not set. Today that is pixel-neutral. FlowAI should scope that rule to `.af-flowai`.

### Additional tokens

| Token | Dark | Light | Role |
| :--- | :--- | :--- | :--- |
| `--af-v2-accent-soft-hover` | `rgba(99, 102, 241, 0.22)` | `rgba(79, 70, 229, 0.15)` | Fine-pointer hover fill for tonal accent buttons (`.af-v2-btn[data-tone="accent"]`, `.af-btn[data-tone="accent"]`). |
| `--af-v2-surface-console` | `#05070b` | `#f7f8fb` | Recessed background for `.af-v2-console` log streams (darker than canvas in dark mode; sunken light gray in light mode). |
| `--af-v2-callout-ghost` | `rgba(241, 245, 249, 0.10)` | `rgba(15, 23, 42, 0.07)` | Fill of a neutral button inside a callout. |
| `--af-v2-callout-ghost-hover` | `rgba(241, 245, 249, 0.16)` | `rgba(15, 23, 42, 0.11)` | Fine-pointer hover of that button. |

These four tokens sit in `/* === Svc/Mkt v2 tokens (B1) === */`. The callout left rules (the default and `accent` `.af-v2-callout` / `.af-notice`, and the `ok` callout) use the Dashboard's `--af-v2-accent-rule` and `--af-v2-ok-rule` from the UI v2 tokens table above.

### Additional shared primitives

| Class | Modifiers / children | Role |
| :--- | :--- | :--- |
| `.af-v2-panel` | `.af-v2-panel--pad` | `surface-1` fill + 1px `--af-v2-border-subtle` outline, `radius-lg` container (`--pad` applies `16px` padding). |
| `.af-v2-btn` | `data-tone="accent"` | Tonal indigo action button (`--af-v2-accent-soft` fill, `--af-v2-accent-fg` text). |
| `.af-v2-section-head` | `h2`/`h3`, `.af-v2-meta`, `.af-v2-tools` | Baseline section header (`15px/600` heading, `12.5px` faint tabular meta, right-aligned wrapping tools). |
| `.af-v2-toolbar` | `.af-v2-toolbar-end` | Wrapping filter bar (`10px` gap); search wrappers size to `320px` (`100%` on phones) and `.af-v2-toolbar-end` right-aligns faint summary text. A `<fieldset>` toolbar carries an accessible name (Marketplace: "Catalog filters"), as Services' "Service status filters" group does. |
| `.af-v2-seg` | `button` (`[aria-pressed="true"]` / `[aria-selected="true"]`) | Filled segmented control (`surface-1` dark / `surface-2` light track, `surface-3` dark / `surface-1` light active button; horizontal scroll without scrollbar on phones). |
| `.af-v2-count` | `data-tone="warn\|bad\|accent"` | `18px` min-square `4px`-radius `11px/500` tabular count chip; must carry `aria-hidden="true"` inside labelled controls. |
| `.af-v2-facts` | `--3`, `.af-v2-facts-wide` | 2-column (`--3`: 3-column, 2 under `640px`) `<dl>` fact grid (`12px` faint `dt`, `13px` primary tabular `dd` with single-line ellipsis; `.af-v2-facts-wide` on a fact or its `dd` spans 2 columns and wraps). |
| `.af-v2-rows` | `.af-v2-row` | Stacked flex rows with `1px solid var(--af-v2-border-subtle)` interior dividers only. |
| `.af-v2-callout` | `data-tone="accent\|warn\|bad\|ok"`, `.af-v2-callout-title` | Radius `0`, `2px` tone left rule, tone-soft fill, `10px 14px` padding, `overflow-wrap: anywhere`. The body text is primary; only the title, icon and rule take the tone. |
| `.af-v2-field` | `label` / `.af-v2-field-label`, `.af-v2-hint` | Stacked form field (`6px` gap, `12.5px/500` secondary label, `12px` faint hint, styled inline `<code>`). |
| `.af-v2-select` / `select.af-v2-input` | `.af-v2-select--inline`, `.af-v2-select-label` | Filled `32px` borderless `<select>` with SVG data-URI chevron (no gradient); `--inline` embeds a faint label inside the control. |
| `.af-v2-check` | `<input type="checkbox">` | `13px` primary label paired with a `16px` `4px`-radius borderless checkbox (`accent-strong` when checked). |
| `.af-v2-meter` / `progress` | `.af-v2-meter-fill`, `data-tone="ok\|warn\|bad\|muted"` | `4px` progress track (`--af-v2-surface-3`, `4px` radius clamped to `2px`) with accent or semantic tone fill, mirrored onto native `<progress>`. |
| `.af-v2-console` | `.af-v2-console-line`, `.af-v2-console-ts`, `.af-v2-console-level[data-level="error\|warn\|info"]` | Monospace `12px/1.7` log stream container (`--af-v2-surface-console`, `radius-md`) with responsive 3-column line grid. |
| `.af-v2-empty` | `.af-v2-empty-icon`, `h3`, `p` | Centred empty state (`48px` vertical padding, `40px` `surface-2` icon tile, `14.5px/600` heading, `13px` muted description). |
| `.af-v2-logo` / `.af-v2-logo-fallback` | `--lg` / `.af-v2-logo-fallback--lg` | `32px` (`--lg`: `40px`) `object-fit: contain` logo image, rounded to `radius-md` so opaque square logos lose their hard corners, or a matching `surface-2` `radius-md` fallback tile for an icon or initials. |
| `.af-v2-code` | `.af-v2-code--inline` | Borderless `12px` monospace block (`surface-sunken` dark / `surface-2` light, `radius-md`; inline variant uses `4px` radius `surface-2`). |
| `.af-v2-modal-foot` | `.af-v2-modal-foot-start` | Full-bleed subtle-bordered modal footer row with optional start-aligned actions. |

### Shared-component skins & `TabsBar` counts

Inside `[data-ui="v2"]`, shared v1 components (`.af-tabs`/`.af-segmented`/`.af-tab`, `.af-page-intro`/`.af-page-eyebrow`/`.af-page-title`/`.af-page-lede`, `.af-section`/`.af-section-title`, `.af-actions`, `.af-btn`/`.af-btn-primary`, `.af-menu-trigger`/`.af-menu`, `.af-input`/`.obs-search-input`, `.af-notice*`, `.af-status*`/`.af-tag*`, `dialog.af-modal`/`.af-drawer dialog.af-modal`/`.af-modal-head`, `.af-empty`, `.af-code`, `.af-skeleton`, `.af-release-link`/`.af-release-text`) are skinned to match Softened A without changing their behavior on one-surface tabs. `af_web_ui::TabsBar` accepts an optional `counts: Option<Signal<Vec<TabCountEntry>>>` prop (`pub type TabCountEntry = (String, String, Option<&'static str>)`) that renders `<span class="af-v2-count" aria-hidden="true">` badges when provided and leaves DOM output unchanged when omitted.

Inside v2, ghost buttons (`.af-v2-btn[data-variant="ghost"]` and `.af-btn[data-variant="ghost"]`) are filled: `surface-2` at rest, `surface-3` on hover. A disabled ghost keeps the same `surface-2` fill with a faint label, matching a disabled secondary button, so buttons never jump between filled and transparent as their state changes. Danger items in an `.af-menu` show a rose label and icon on a transparent row. The danger tint appears only on hover and `:focus-visible`, and a disabled danger item looks like any other disabled menu item.

More skin details:
- **Open "⋯" trigger.** While its menu is open, the trigger keeps its hover fill (`surface-2`) and a brighter glyph, on both pages. The hook is `[data-ui="v2"] .af-menu-trigger:is([aria-expanded="true"], :has(+ .af-menu:popover-open))`, because `ActionMenu` emits no `aria-expanded` and the popover is the trigger's next sibling.
- **Neutral buttons inside a callout** get a translucent neutral lift over the tone-soft fill: `fg-primary` at 10% in dark and 7% in light, or 16% and 11% on hover (`--af-v2-callout-ghost`, `--af-v2-callout-ghost-hover`). It takes on the callout's hue and steps off it without reading as a tonal button. It applies to `.af-v2-btn` and `.af-btn` without `data-tone` (not primary, not the menu trigger) inside `.af-v2-callout` or `.af-notice`, in any tone. A disabled one keeps the same fill with a faint label. Retry on the rose error callout is the common case.
- **`ConfirmDialog` Cancel** carries `data-variant="ghost"`, so the one `.af-btn[data-variant="ghost"]` skin serves it. No v1 rule reads `data-variant`, so v1 confirms look the same.
- **A disabled destructive Confirm keeps its danger tone.** The tonal-danger Confirm keeps the danger-soft fill at about half opacity while it is disabled (for example, until the package ID is typed), so it never looks like Cancel.
- **Dialog body text** uses `text-wrap: pretty`, so a sentence does not end on a one-word line.
- **The confirm target-server banner** keeps the v2 callout shape (2px left rule, no radius, 13px text, a masked server glyph) on a neutral `surface-2` fill. Its rule, text and glyph take the selected server's own accent, through `ConfirmDialog`'s accent classes. In the light theme the glyph takes the banner's text colour, which is darkened for contrast, so it stays at least 3:1 on the fill. Amber is only the fallback for a server with no accent, on the same neutral fill.
- **`.af-count`** has no v2 skin. Nothing inside `[data-ui="v2"]` renders it.

### Services and Marketplace design decisions

- **Descriptions are never clamped.** This replaces the earlier 4-line clamp. A Marketplace card shows its whole description, as the old page did. Retirement notices such as Readarr's and Autoscan's end with the sentence that says the data stays available, and a clamp cut exactly that sentence. Cards in a row still match heights, and their footers still align at the bottom.
- **The toolbar stays in loading, error and forbidden.** Search and Category render disabled and keep their fill, like every disabled ghost control. The "{matching} matching · {total} applications in your catalog" summary shows only when the count is real. Services keeps its old behaviour, because its old page had no toolbar in those states.
- **Busy chips.** A unit that is starting or stopping shows a "Starting…" or "Stopping…" chip, as a restarting one shows "Restarting…".
- **"Installed {version}" is always the filled neutral chip,** whether it stands alone or next to a status chip.
- **The confirm banner keeps the server's accent.** On a destructive confirm, the target-server banner's rule, text and glyph take the selected server's accent colour, as the old page coloured the banner. This ties the confirm to its server. Amber is only the fallback for a server with no accent. The Marketplace install and purge notice is a separate element and stays amber.
- **Callouts come before the toolbar.** Every blocked or notice state (Marketplace error, forbidden and member) puts its callout above the toolbar, because the callout explains why the toolbar is disabled. The loading panel stays below the toolbar.

Layout details these decisions rely on:
- **Facts.** A Services card with no CPU or memory reading has three facts (Version, Uptime, Port), and they fill one row of the 3-column grid. A reassigned port's `def :N` tag stays on the value's line.
- **Card subtitles wrap.** Only a card's name is a single line with an ellipsis. The Services subtitle (slug or "managed_by · process") and the plugin "{id} · {version}" line wrap in full, so they need no hover `title`.
- **Member cards.** A Marketplace card with no permitted action renders no footer and no divider. Its state stays in the body, under the description, as in the admin catalog.
- **Plugin scopes** break only between path segments: the route carries a `<wbr>` after each "/", which adds no characters to the text or the accessible name. Each scope stays one box, one per line.

### Upstream items for FlowAI

Two contract changes in `design_contract.rs` belong in FlowAI's foundation copy. Keep one copy of each at merge:
- The Dashboard v2 left-rule allow-list (`DASHBOARD_V2_LEFT_RULE_BORDER_COLORS` and `is_v2_left_rule_border_property`). It lets callout left rules use the `--af-v2-{accent,ok,warn,bad}-rule` tokens. It is ported verbatim from the Dashboard v2 branch. The runtime `v2BoxLines` audit in `wasm.one-surface.spec.ts` accepts the same two left-rule tokens, on the left edge only.
- The Outline footer divider exception (`SVCMKT_V2_OUTLINE_DIVIDER_COLOR`, `is_svcmkt_v2_outline_divider`). It allows `border-top-color: var(--af-svc-outline-divider)` only when every selector's subject is `.af-svc-outline-foot`, so the Outline dialog footer may name its own divider token. That token is `border-subtle` inside a v2 dialog and in the light theme, which covers both current hosts (Services and Network); its heavier `border-default` default is only for a dark host outside a v2 dialog.

Twelve contract tests in `design_contract.rs` enforce these additions:
- `v2_shared_additions_define_required_primitives_and_skins` verifies that every shared primitive class and v2 skin exists under `[data-ui="v2"]` inside `@layer components`.
- `v2_count_badges_in_templates_are_aria_hidden` verifies that every `.af-v2-count` badge rendered in Rust templates carries `aria-hidden="true"`.
- `svcmkt_v2_selectors_and_sections_are_scoped_to_data_ui_v2` verifies that every Services and Marketplace selector and CSS section is scoped to `[data-ui="v2"]`.
- `svcmkt_v2_scoping_guard_rejects_unscoped_rules_and_handles_nested_commas` runs negative fixtures that prove the scoping guard rejects unscoped rules and splits nested selector lists correctly.
- `v2_menu_danger_items_are_transparent_at_rest_and_outrank_the_generic_danger_fill` parses selector specificity. It fails if a generic `.af-btn[data-tone="danger"]` fill outranks the `.af-menu` danger rules in any theme or state, if a menu danger rule paints a tint at rest, or if it lacks the `:not(:disabled)` / `:not([aria-disabled="true"])` guards.
- `v2_disabled_ghost_buttons_keep_a_faint_fill` rejects any v2 disabled-state `.af-btn` or `.af-v2-btn` rule outside `.af-menu` that sets a `transparent` or `none` background.
- `svcmkt_v2_heavy_custom_properties_are_allow_listed` lets a v2 custom property carry a heavy border token only when its exact selector, property and value are allow-listed with a reason. Today the list holds the two `.af-svc-outline` properties (`--af-svc-outline-divider`, `--af-svc-outline-ctrl-hover`), whose dark defaults are for a host outside a v2 dialog, where a subtle line or step would vanish. Both current hosts (Services and Network) are v2 dialogs, which reset them.
- `v2_menu_trigger_shows_its_open_state` requires the open-state rule on `.af-menu-trigger`. A rule that hooks the open state higher up (on the menu anchor) must paint a fill too, but does not replace that rule.
- `v2_ghost_buttons_inside_callouts_step_off_the_callout` requires the callout-ghost fill for neutral buttons in every callout tone.
- `confirm_dialog_cancel_uses_the_shared_ghost_skin` requires the `ConfirmDialog` Cancel to carry `data-variant="ghost"` and rejects the old positional override.
- `svcmkt_shared_section_skins_never_reach_flowai` requires the four-page guard (FlowAI, Overview, Network and Cluster) on every rule of the shared section.
- `svcmkt_flowai_guard_check_rejects_unguarded_and_misplaced_guards` runs negative fixtures that prove that check rejects a missing guard, the older ancestor form, a guard that names only some of the four pages, and a guard placed off the subject.

`wasm.one-surface.spec.ts` checks the same rules in the browser, in both themes where colour matters:
- **Port tags.** A reassigned port tag (`def :8989`) stays inside its fact cell and its card at 1280px and 1024px, even when the service reports no CPU or memory. The port value and its tag stay on one line at 1920, 1280 and 1024px, and the release link stays inside its Version cell without overlapping another fact or the tag.
- **Three facts, one row.** With no metrics, Uptime Kuma's and Sonarr UHD's Version, Uptime and Port share one row at 1920 and 1280px, with no empty track before Port.
- **Menus and ghosts.** Danger menu rows compute a transparent background at rest and gain their tint on hover. A disabled ghost computes the same background as an enabled one. While a menu is open, its "⋯" trigger has a non-transparent fill that differs from its rest state.
- **Dialogs.** The logs dialog footer divider runs the dialog's full inner width. A revealed credential is not truncated at 1440px or at 390px in Touch Mode. On a server with an accent, the confirm target-server banner's text, rule and glyph take that accent's hue and differ from the warn tone, on the `surface-2` fill. The Marketplace remote confirm notice computes exactly like a plain warn callout.
- **Marketplace cards.** Descriptions have no `-webkit-line-clamp`, are not cut off, and paint their last glyph inside their box, at 1920, 1280, 1024 and 390px and on the plugins tab. A member card with no action has no footer and no divider, and its state sits under the description. The plugin "{id} · {version}" line is not truncated at 1024 or 390px.
- **Plugin scopes.** Each `.af-mkt-scope` has exactly one filled element with one client rect, and a long route wraps only after a "/", with its text unchanged.
- **Toolbar.** Search and Category stay present, disabled and filled in loading, error and forbidden. The toolbar fieldset is named "Catalog filters". "Clear filters" in the no-match panel keeps focus while a `MARKETPLACE_UPDATE` refetches the catalog.
- **FlowAI is untouched.** On the FlowAI page, the approval facts, the "Review in Approval Inbox" icon, the approval JSON, the conversation row "⋯" and its menu, the model select and the busy "New conversation" button compute exactly the values measured on FlowAI's landed bundle, in both themes.
