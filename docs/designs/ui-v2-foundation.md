# AetherFlow UI v2 Foundation

*   **Author:** AetherFlow Maintainers
*   **Status:** Active (Pilot: FlowAI)
*   **Date:** 2026-12-03
*   **Reference:** [AetherFlow Design System](../design-system.md), [Flat Design System](./flat-design-system.md)

---

## 1. Rationale

UI v2 is still flat: a cleanup, not decoration. Boxes are defined by soft fills, not outlines.

When AetherFlow retired Obsidian V2 chromatic glass in favor of the one-surface design system (`docs/design-system.md`), the change eliminated visual blur, theme breakage, and inconsistent card clutter across all 16 dashboard tabs. However, live review of the **FlowAI** assistant tab (`/?tab=ai`) showed where strict boxless one-surface rules swung too far flat for an interactive workspace:

- **Document-like sparseness instead of workspace structure**: Without subtle fill separation for the composer, user messages, or suggestion tiles, FlowAI read like a plain document—small body text in a narrow column inside an empty canvas, plain `<details>` disclosures, a squashed Markdown table, and a bare rectangular `<textarea>`.
- **Harsh outlines vs. soft fills**: Adding heavy borders, page shadows, or oversized corner radii swings too far in the other direction. Modern AI chat, approval review, and interactive triage surfaces stay flat and calm when containers and controls rely on quiet fill steps (`surface-1` / `surface-2` / `surface-3`), a tight `6px` / `8px` / `12px` radius scale, faint `border-subtle` dividers, crisp stroke icons, and a dedicated UI typeface.

**UI v2** introduces that clean, fill-first flat layer as a contract-enforced foundation—starting with FlowAI as the pilot—without shadows on page content, without gradients, without touching the application shell (`shell.rs`), and without disturbing any existing one-surface tab until each tab is explicitly migrated.

---

## 2. Architecture: Opt-In `[data-ui="v2"]` Subtree

Rather than flipping the whole dashboard at once or maintaining a second stylesheet, UI v2 lives inside `frontend-rs/styles/input.css` under a single opt-in boundary:

- **DOM boundary**: A migrated tab sets `data-ui="v2"` on its root `<section>` (e.g., `<section class="af-page af-flowai" data-ui="v2">`).
- **CSS boundary**: Every v2 primitive and component rule is prefixed with `[data-ui="v2"]` (or `html[data-theme="light"] [data-ui="v2"]`, `html[data-touch-mode="true"] [data-ui="v2"]`, `html[data-reduced-motion="true"] [data-ui="v2"]`). No `.af-v2-*` selector is allowed outside that prefix. The only shell-level exception is a `:has(... [data-ui="v2"])` frame hook that locks outer layout/scroll while a v2 tab is mounted; it is still governed by the v2 gradient, shadow, and box-line contract guards.
- **Font isolation**: Inter variable font files (`Inter-latin.woff2` and `Inter-latin-ext.woff2`, SIL OFL 1.1) are self-hosted in `frontend-rs/public/fonts/` and declared as **`@font-face { font-family: "AF Inter"; ... }`**, referenced only through `--af-font-ui` on `[data-ui="v2"]`. Naming the family `"AF Inter"` prevents any accidental typography shift on one-surface pages that reference `'Inter'` in `--obs-font-sans`.
- **Radius scale**: Inside `[data-ui="v2"]`, corners use only `0`, `4px` (`var(--obs-radius-control)`), `50%` (dots and truly round shapes), and a three-token scale: `--af-radius-sm: 6px` (controls, inputs, rows, Send button), `--af-radius-md: 8px` (popovers, menus, table frames, 28px FlowAI mark, code blocks), and `--af-radius-lg: 12px` (composer, user bubble, suggestion tiles, 44px welcome mark, setup card, panels).
- **Fill-first, faint lines**: Containers use faint fills (`surface-1`, or `surface-2` on `surface-1`) and at most a 1px `--af-v2-border-subtle` edge; controls (chips, secondary/ghost buttons, search/popover inputs, kbd hints, inline code) are filled and borderless at rest; floating overlays keep a 1px `--af-v2-border-default` line and `var(--af-v2-shadow-popover)`.
- **Callouts & marks**: Approval (amber) and failure (rose) callouts use radius `0`, a 2px left tone rule (`--af-v2-warn-rule` / `--af-v2-bad-rule`, >= 3:1 against the callout fill), a tone-soft fill, an untiled icon, faint tone hairlines (16–18% alpha) between inline facts, and tonal action buttons (14–16% alpha tint fill, tone text, no border, weight 500). The FlowAI mark (`.af-v2-mark`, `--af-v2-accent-soft` fill + `--af-v2-accent` icon) is the only icon tile; suggestion icons stay neutral and untiled.
- **Iconography**: Stroke icons on a 24×24 grid (`af_web_ui::{Icon, IconName}`, Lucide ISC shapes, license in `frontend-rs/public/LICENSE-Lucide.txt`) render `aria-hidden="true"` and inherit `currentColor`. Controls own their accessible names.
- **Primitives**: `.af-v2-panel`, `.af-v2-chip` (`ok`/`warn`/`accent`/`bad` + `--sm`), `.af-v2-icon-btn` (`--sm`/`--round`), `.af-v2-btn` (`ghost`/`warn`/`danger`, `--sm`/`--lg`), `.af-v2-btn-primary`, `.af-v2-kbd`, `.af-v2-input` (`--mono` + `.af-v2-input-wrap`), `.af-v2-card`, `.af-v2-mark` (`--sm`/`--lg`), `.af-v2-popover` (native `popover="auto"` + CSS anchor positioning), `.af-v2-scroll`, `.af-v2-divider`, and `.af-v2-dot`.

---

## 3. What Stays From v1 (Non-Negotiable Invariants)

UI v2 keeps the flat philosophy and every engineering, security, and accessibility invariant from v1:

1. **Strict CSP (`style-src 'self'`)**: Zero inline `style="..."` attributes in Rust templates; all styling lives in `frontend-rs/styles/input.css`, and computed single properties use `style:name=...` or `style=("--var", ...)`.
2. **Zero glass, zero gradients, and overlay-only shadows**: `backdrop-filter`, `-webkit-backdrop-filter`, `text-shadow`, `drop-shadow()`, and all CSS gradients are forbidden inside `[data-ui="v2"]`. Page content has no `box-shadow`; only floating overlays (`.af-v2-popover`, `.af-menu`, and modal drawer `<dialog>`) use `var(--af-v2-shadow-popover)`.
3. **Focus without halos**: Zero `box-shadow` focus rings. A focus ring is a 2px `var(--af-v2-accent)` outline with a 2px outset (`outline: 2px solid var(--af-v2-accent); outline-offset: 2px`) on `:focus-visible` for buttons, chips, rows, and tiles; use an inset ring (`outline-offset: -2px`) only where a scroll container would otherwise clip the outset ring. Text fields and the composer switch `border-color` to `var(--af-v2-accent)` on `:focus`/`:focus-within` (holding a 1px transparent resting border so focus never shifts layout).
4. **Complete dark and light theme parity**: Every `--af-*` token (including all `--af-v2-*` and `--af-radius-*` tokens) must be declared in both `:root` (dark) and `html[data-theme="light"]`.
5. **WCAG 2.1 AA contrast**: Every text/surface pair meets >= 4.5:1 (including `--af-v2-fg-faint` on `canvas`, `surface-1`, and `surface-2`, tonal amber/rose buttons, and white text on `--af-v2-accent-strong`); interactive controls and focus indicators meet >= 3:1.
6. **One filled solid button per view**: At most one solid primary button is active at once: the enabled Send button in chat view, or `.af-v2-btn-primary` "Set up a provider" on the admin no-provider welcome (once the provider catalog has loaded with no ready provider and Settings is writable, the welcome view omits its composer so "Set up a provider" is the view's only solid CTA; on a read-only peer where Settings is not writable, the composer stays with a disabled Send button and neither setup card nor member help panel is shown). Everything else is a soft fill or ghost.
7. **Unchanged color semantics**: Green = working, amber = needs a person, rose = broken, indigo = selection or primary.
8. **Touch targets & reduced motion**: `html[data-touch-mode="true"]` and `@media (pointer: coarse)` enforce >= 44px hit targets on all interactive v2 controls; `@media (prefers-reduced-motion: reduce)` and `html[data-reduced-motion="true"]` disable all transitions and animations.
9. **Localization & formatting**: Sentence-case UI text through `tt`/`tt_with` across all six catalogs (`en`, `de`, `dk`, `es`, `fr`, `zh`); timestamps, sizes, and backend labels formatted via `af_web_core::format`.
10. **Native top-layer overlays**: Popovers and menus use `popover="auto"` and CSS `position-area` anchoring rather than fragile z-index/coordinate hacks.
11. **Automated CI enforcement**: Rust static contract tests (`frontend-rs/crates/af-web-ui/tests/design_contract.rs`) and Playwright visual/a11y checks (`wasm.one-surface.spec.ts`, `wasm.a11y.spec.ts`) enforce both the v1 rules on unmigrated pages and the v2 flat/fill-first rules inside `[data-ui="v2"]`.

---

## 4. Page-by-Page Migration Plan

Pages migrate one tab (or tightly related group) at a time by opting into `data-ui="v2"`. Because v2 CSS is strictly scoped, migrated and unmigrated tabs coexist cleanly across releases without visual bleed.

| Phase | Target Pages | Primary v2 Patterns Adopted | Exit Criteria |
| :--- | :--- | :--- | :--- |
| **Phase 1 (Pilot)** | **FlowAI** (`/?tab=ai`) | Full-height split workspace (flat sidebar with 1px subtle right divider + chat column), subtle-bordered composer, borderless filled `af-v2-chip` model/telemetry controls, `af-v2-popover` model picker, borderless `af-v2-card` welcome tiles, left-rule approval/failure callouts with tonal buttons, scoped Markdown tables & code blocks. | All Rust contract tests, l10n parity, Playwright desktop + mobile + dark + light + a11y specs pass; multi-reviewer visual & code sign-off. |
| **Phase 2 (Dashboard)** | **Dashboard / Overview** (`/?tab=overview`) | Opt-in `<section class="af-page af-overview" data-ui="v2">`, shared telemetry/panel primitives (`.af-v2-panel--pad`, `.af-v2-panel-head`, `.af-v2-tile`, `.af-v2-meter`, `.af-v2-stack`, `.af-v2-legend`, `.af-v2-facts`, `.af-v2-rows`, `.af-v2-callout`, `.af-v2-seg`, `.af-v2-disclosure`, `.af-v2-table`), two-series flat chart tokens (`--af-v2-series-2`, `--af-v2-area-1/2`, `--af-v2-chart-grid`, `--af-v2-track`, `--af-v2-map-canvas`), and `[data-ui="v2"]` skins for `AreaChart`, `TimeSparkline`, `AppTopologyMap`, and `DataGrid`. | All Rust unit/contract/l10n tests, Python source contracts, Playwright desktop + mobile + dark + light + a11y + v2 audit specs pass; multi-reviewer visual & code sign-off. |
| **Phase 2 (Interactive Workspaces)** | **Approval Inbox**, **Services**, **Network**, **Streaming / MediaFlow** | Flat fill-first detail/inspection containers, borderless tonal status chips, left-rule approval callouts with side-by-side decision buttons, filled search/filter inputs, popover pickers. | Each tab opts in with `data-ui="v2"`, keeps its existing Playwright & Python feature contracts green, and passes dark/light WCAG AA scans. |
| **Phase 3 (Operations & Administration)** | **Marketplace**, **File Share**, **McBrowser**, **Audit Trail**, **Cluster**, **Users**, **Settings** | Soft-fill summary panels, borderless catalog tiles (`.af-v2-card`), grouped settings sections, subtle scrollable panes (`.af-v2-scroll`) while keeping dense `<DataGrid>` tables crisp and readable. | One-surface overrides retired only for migrated tabs; unmigrated tabs remain protected by `wasm.one-surface.spec.ts`. |
| **Phase 4 (Shell & Standalone Routes)** | **Dashboard Shell** (`shell.rs`), `/login`, `/share`, `/oauth/consent`, `/oauth/device` | Evaluate harmonizing shell rail/header typography (`AF Inter`), active indicators, and standalone auth/share panels once all 16 tabs have validated the v2 tokens. | Shell and standalone routes opt in; one-surface legacy rules deprecated only after 100% tab coverage. |
