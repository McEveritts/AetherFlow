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
| `.af-hairline-grid` + `.af-tile` | raw | A responsive grid whose cells share single hairlines. Used for Services, Streaming, Marketplace, and metric strips. |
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

## UI v2 (pilot: FlowAI)

UI v2 is still flat: a cleanup, not decoration. Boxes are defined by soft fills, not outlines. Piloted on **FlowAI** (`/?tab=ai`), UI v2 introduces fill-first surfaces, a restrained three-step radius scale (`6px` / `8px` / `12px`), tonal controls, stroke icons, and a self-hosted geometric sans face—strictly confined to subtrees that opt in via `data-ui="v2"`. Every other tab and standalone route keeps the one-surface rules unchanged. See [UI v2 Foundation](./designs/ui-v2-foundation.md) for the rationale and page-by-page migration plan.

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
| `--af-v2-accent-soft` | `rgba(99,102,241,.14)` | `rgba(79,70,229,.09)` | FlowAI mark tile fill and accent chip fill. |
| `--af-v2-ok-soft` / `-tint` / `-fg` | `rgba(52,211,153,.10)` / `.16` / `#a7f3d0` | `rgba(5,150,105,.08)` / `.14` / `#065f46` | Healthy/live status chips and switches (rest & hover fills). |
| `--af-v2-warn-soft` / `-tint` / `-tint-hover` / `-hairline` / `-rule` / `-fg` | `rgba(251,191,36,.07)` / `.14` / `.22` / `.16` / `#fbbf24` / `#fde68a` | `rgba(245,158,11,.08)` / `.16` / `.24` / `rgba(217,119,6,.18)` / `#b45309` / `#92400e` | Warning chips, approval callouts, fact hairlines, 2px approval left rule (>= 3:1 vs fill), and tonal amber buttons. |
| `--af-v2-bad-soft` / `-tint` / `-tint-hover` / `-hairline` / `-rule` / `-fg` | `rgba(251,113,133,.10)` / `.15` / `.23` / `.18` / `#fb7185` / `#fecdd3` | `rgba(225,29,72,.08)` / `.14` / `.22` / `rgba(190,18,60,.16)` / `#be123c` / `#9f1239` | Failure callouts, fact hairlines, 2px failure left rule (>= 3:1 vs fill), and tonal rose buttons. |
| `--af-v2-accent-tint-hover` / `--af-v2-accent-rule` / `--af-v2-ok-rule` | `rgba(99,102,241,.22)` / `var(--af-v2-accent)` (`#818cf8`) / `#34d399` | `rgba(79,70,229,.16)` / `var(--af-v2-accent)` (`#4f46e5`) / `#059669` | Hover fill for tonal accent buttons and 2px left rules for `accent`/`info` and `ok` callouts/notices and the focused selected grid row (Dashboard shared additions; the two `*-rule` tokens are legal only on left-rule declarations). |
| `--af-v2-series-2` / `--af-v2-area-1` / `--af-v2-area-2` | `#38bdf8` / `rgba(129,140,248,.10)` / `rgba(56,189,248,.08)` | `#0284c7` / `rgba(79,70,229,.08)` / `rgba(2,132,199,.07)` | Secondary chart series stroke (sky) and flat translucent area fills for series 1 (indigo) and series 2 (sky); zero SVG gradients. |
| `--af-v2-chart-grid` / `--af-v2-track` / `--af-v2-map-canvas` | `var(--af-v2-border-subtle)` / `#182032` / `#090c13` | `var(--af-v2-border-subtle)` / `#e5e9f1` / `var(--af-v2-surface-sunken)` | Chart gridlines, 4px meter/progress tracks, and recessed topology map canvas fill. |
| `--af-v2-shadow-popover` | `0 24px 60px -20px rgba(0,0,0,.9)` | `0 16px 40px -20px rgba(15,23,42,.18)` | Overlay shadow ONLY (`.af-v2-popover`, `.af-menu`, narrow drawer `<dialog>`). |

### UI v2 primitives

Every primitive is defined inside `@layer components` under `[data-ui="v2"]`, uses crisp `:focus-visible` outlines or accent input borders without halos (`>= 3:1`), expands interactive hit targets to `>= 44px` in Touch Mode and on coarse pointers, and suppresses all transitions/animations under reduced motion.

| Class | Modifiers | Role |
| :--- | :--- | :--- |
| `.af-v2-panel` | `--pad` | Flat container (`surface-1`, optional 1px `border-subtle`, `radius-lg`, no shadow); `--pad` adds `16px 18px 18px` (`14px` on phones). |
| `.af-v2-panel-head` / `.af-v2-section-head` | `.af-v2-meta`, `.af-v2-tools`, `.af-v2-panel-lede` | Flex header row (`14px`/`15px` `600` title, `12.5px` faint meta, right-aligned wrapping tools; full-width tools on phones). |
| `.af-v2-tile` | — | Inner fill container (`surface-2` dark / `surface-sunken` light, `radius-md`, `10px 14px` padding) for nested summaries, totals, and trend cards. |
| `.af-v2-stats` / `.af-v2-stat` | `.af-v2-stat-label`, `.af-v2-stat-value`, `.af-v2-stat-unit`, `.af-v2-stat-sub` | Responsive KPI stat grid and tiles (`surface-1`, `radius-lg`, tabular `24px`/`600` value, `14px` muted unit, faint sub-copy). |
| `.af-v2-meter` / `progress` | `.af-v2-meter-fill`, `.af-v2-meter-buffer`, `data-tone="ok\|warn\|bad\|muted\|two\|series-2"` | Flat 4px utilization bar (`--af-v2-track` background, `4px` radius, semantic fill tones) and matching native `<progress>` styling. |
| `.af-v2-stack` / `.af-v2-stack-seg` | `--thin` (4px), `--lg` (8px), `data-tone="accent\|two\|ok\|warn\|bad\|muted"` | Segmented share bar (6px default, 2px segment gaps, `4px` outer radius). |
| `.af-v2-legend` / `.af-v2-swatch` | `--two`, `data-tone="ok\|warn\|bad\|muted\|series-2"` | Inline series or status legend with 8px circular color swatches and tabular counts. |
| `.af-v2-facts` | `--wide`, `--inline` | Definition list (`dl`): 2-column grid (1-column on phones) with faint `dt` labels and readable `dd` values, or `--inline` flex row. Scoped to the Overview (`[data-ui="v2"]:where(.af-overview)`, same specificity) because FlowAI's approval-callout fact row also uses `.af-v2-facts`. |
| `.af-v2-rows` / `.af-v2-row` | — | Stacked list rows with `12px` vertical padding and `1px solid var(--af-v2-border-subtle)` dividers between rows only. |
| `.af-v2-callout` | `data-tone="warn\|bad\|accent\|ok"`, `.af-v2-callout-main`, `.af-v2-callout-title`, `.af-v2-callout-body` (`--mono`) | Radius `0`, 2px left tone rule, tone-soft fill, `12px 16px` padding, untiled icon, and optional right-aligned tonal action button. |
| `.af-v2-seg` | `role="group"`, buttons with `aria-pressed` / `aria-selected` | Borderless filled segmented control (`surface-2` track, `3px` padding, `radius-md`, horizontal scroll without scrollbar; `26px` buttons, `surface-3` active in dark / `surface-1` in light). |
| `.af-v2-disclosure` | `details > summary`, `.af-v2-disclosure-chev` | Markerless `<details>` disclosure with a chevron `<Icon>` rotating `-90deg` to `0deg` when open and a 2px accent focus ring on `<summary>`. |
| `.af-v2-table` | `.af-v2-table-num` | Flat table (`13px` body, `12px` faint headers, subtle row dividers, `surface-2` row hover; opt-in `.af-v2-table-num` right-aligns tabular numeric cells). Also skins `<DataGrid>` inside `[data-ui="v2"]` (numeric column right-alignment is applied per-view, e.g. Overview Top processes, rather than globally on `<DataGrid>`). |
| `.af-v2-toolbar` | — | Wrapping filter/action toolbar (`8px` gap; `280px` `.af-v2-input-wrap` on desktop, full width on phones). |
| `.af-v2-select` / `select.af-v2-input` | `.af-v2-select--inline` | Borderless filled `32px` select with inline SVG chevron (`--inline` groups a visible faint `<label>` and `<select>` in one filled control). |
| `.af-v2-field` / `.af-v2-code` | `.af-v2-hint` | Stacked form field (`label` + control + faint hint) and recessed borderless monospace block (`surface-sunken` dark / `surface-2` light, `radius-md`). |
| `.af-v2-chip` | `--sm`, `data-tone="ok\|warn\|accent\|bad"` | Borderless filled chip (`radius-sm`, `surface-2` neutral or `*-soft` toned, `32px` / `30px` tall, `white-space: nowrap`). |
| `.af-v2-icon-btn` | `--sm`, `--round` | Square (`32px` / `30px`, `radius-sm`) or round (`50%`) borderless icon-only button (`surface-2` hover). |
| `.af-v2-btn` | `--sm`, `--lg`, `data-variant="ghost"`, `data-tone="accent\|warn\|danger"` | Borderless button (`radius-sm`, `36px` default): `surface-2` secondary, soft-filled ghost (`surface-2` rest, `--af-fg-secondary`, `surface-3` hover), or tonal accent/amber/rose (`*-soft`/`*-tint`, weight `500`; the accent tone is a Dashboard shared addition). |
| `.af-v2-btn-primary` | `--sm`, `--lg` | View's single filled solid accent CTA (`--af-v2-accent-strong`, white text, `radius-sm`, no shadow). |
| `.af-v2-kbd` | — | Borderless keyboard hint (`4px` radius, `surface-2` fill). |
| `.af-v2-input` | `--mono`, `.af-v2-input-wrap` | Filled 34px input (`radius-sm`, 1px transparent resting border; `surface-1` dark / `surface-2` light & inside popovers; `border-color: var(--af-v2-accent)` on focus). |
| `.af-v2-card` | — | Borderless interactive tile (`surface-1` fill, `surface-2` hover, `radius-lg`, no shadow). |
| `.af-v2-mark` | `--sm` (24px / `sm`), default (28px / `md`), `--lg` (44px / `lg`) | Soft accent FlowAI tile (`--af-v2-accent-soft` fill, `--af-v2-accent` icon, no gradient or shadow). |
| `.af-v2-popover` | `.af-v2-popover-anchor`, `data-align="start"` | Native `popover="auto"` floating overlay (`surface-1`, `1px solid var(--af-v2-border-default)`, `radius-md`, `--af-v2-shadow-popover`, `position-area` anchoring). |
| `.af-v2-scroll` | — | Subtle 6px / thin themed scrollbar (`radius-sm` thumb). |
| `.af-v2-divider` | — | 1px subtle horizontal separator (`--af-v2-border-subtle`). |
| `.af-v2-dot` | `data-tone="warn\|bad\|accent\|muted"` | 7×7 circular (`50%`) status dot (defaults to `--af-status-ok`). |

Shared v1 components (`AreaChart`, `TimeSparkline`, `Section`, `DataGrid`, `SearchInput`, `EmptyState`, `SkeletonBox`, `.af-btn`, `.af-input`, `.af-notice*`, `.af-segmented`/`.af-tab`, `.af-disclosure`, `.af-tag`, and `dialog.af-modal`) are also skinned automatically via `[data-ui="v2"]`-scoped CSS rules without altering their Rust templates on unmigrated tabs.

---

## Enforcement

1. **Rust contract tests** (`frontend-rs/crates/af-web-ui/tests/design_contract.rs`, run by `cargo test --workspace`):
   - `css_has_no_cards_wells_or_pills_and_only_three_radii` rejects retired selectors and enforces selector-aware radii: non-v2 CSS allows only `0`, `var(--obs-radius-control)`, and `50%`; `[data-ui="v2"]` (and `html[data-theme="light"] [data-ui="v2"]`) rules allow `0`, `4px`, `50%`, `var(--obs-radius-control)`, and `var(--af-radius-sm|md|lg)`.
   - `v2_primitives_are_scoped_to_data_ui_v2` ensures every `.af-v2-*` selector is prefixed with `[data-ui="v2"]` and all required v2 primitives are declared inside `@layer components`.
   - `v2_radius_scale_tokens_are_exact` locks `--af-radius-sm` (`6px`), `--af-radius-md` (`8px`), and `--af-radius-lg` (`12px`) in both `:root` and `html[data-theme="light"]` and rejects any extra `--af-radius-*` tokens.
   - `css_gradients_are_strictly_bounded` forbids all gradients inside `[data-ui="v2"]` rules and `:has(... [data-ui="v2"])` frame hooks while preserving existing v1 structural switch/grid/topology/edge-fade uses.
   - `v2_shadows_are_overlay_only` ensures v2 `box-shadow` (including `:has(... [data-ui="v2"])` frame hooks) is only `none` or `var(--af-v2-shadow-popover)` on overlay selectors (popovers, `.af-menu`, `dialog`/drawers), and forbids `text-shadow`, `drop-shadow()`, and `backdrop-filter` in v2.
   - `v2_boxes_use_subtle_lines` enforces an allowlist on border declarations in non-overlay v2 rules and `:has(... [data-ui="v2"])` frame hooks: visible border colors may only be `var(--af-v2-border-subtle)`, the v2 tone rule/hairline tokens (`--af-v2-warn-rule`, `--af-v2-bad-rule`, `--af-v2-warn-hairline`, `--af-v2-bad-hairline`, plus the Dashboard shared additions `--af-v2-ok-rule` and `--af-v2-accent-rule`, legal only on left-rule declarations — `border-left`, `border-left-color`, `border-inline-start*` — to upstream to FlowAI at merge), `transparent`/`0`/`none`, or `var(--af-v2-accent)` where the styled element itself holds focus (overlays — popovers, `.af-menu`, `dialog`/drawers — remain exempt, and `.af-v2-dot` status glyphs are exempt only for the `<= 1.5px` `var(--af-fg-muted)` off-state ring). Focus counts only when `:focus`/`:focus-visible`/`:focus-within` sits on the subject compound, or inside a `:has(...)` on it; inside `:is()`/`:where()` every alternative must be one of those three, and focus on an ancestor or sibling compound or inside `:not(...)` does not count.
   - The radius, gradient, shadow, and box-line guards also read `@keyframes` steps: steps of an `af-v2-*` animation follow the v2 rules, all others the one-surface rules.
   - `rust_templates_have_no_cards_wells_or_pills` scans every template for retired classes and disallowed `rounded*` utilities (`af-v2-*` classes are allowed; Tailwind `rounded-*` utilities remain forbidden; only Rust doc-comment lines `///` and `//!` are skipped so prose mentioning "rounded" does not false-positive).
   - `overlays_never_combine_with_page_surface_classes` keeps overlays and page surfaces apart.
   - `semantic_tokens_have_complete_dark_light_parity` requires every `--af-*` token (including all `--af-v2-*` and `--af-radius-*` tokens) in both themes.
   - `css_forbids_glass_and_legacy_atmosphere_rules`, `rust_templates_forbid_blur_and_dead_classes`, and `rust_templates_forbid_legacy_glass_classes` keep `backdrop-filter` and earlier glass styling out everywhere.
   - `rust_templates_never_emit_a_style_attribute` rejects inline HTML `style="..."` attributes in Rust UI templates under strict `style-src 'self'` CSP.
2. **Playwright suites** (`e2e/tests/e2e/`): `wasm.one-surface.spec.ts` opens every tab in both themes and fails if the browser paints a box, a pill, or an off-scale radius in one-surface content, while verifying that `[data-ui="v2"]` subtrees stick strictly to the `{0, 4px, 6px, 8px, 12px, 50%}` radius set, have no page shadows or gradients, and pass the runtime subtle box-line audit (`checkV2BoxLines`: non-overlay v2 borders only paint `--af-v2-border-subtle`, v2 tone rule/hairline tokens, `transparent`, or `--af-v2-accent` when focused; the only `.af-v2-dot` exemption is the off-state ring, with every visible side at most 1.5px in `--af-fg-muted`); `wasm.display.spec.ts` checks computed tokens, touch targets, and the mobile header budget; `wasm.parity.spec.ts` and `wasm.mcbrowser-parity.spec.ts` check overlays, sidebar fit, and editor contrast; `wasm.a11y.spec.ts` runs axe WCAG AA scans in both themes. Specs reach actions inside a menu through `support/menus.ts` (`clickAction`, `revealAction`), which opens the owning menu first.
3. **Python contract suite** (`python3 -m tests.e2e.runner --mode contract`; see [Testing AetherFlow](./testing.md)): F13–F18 feature contracts and B13–B18 boundaries, including the boxless section, tile, and row rules.
