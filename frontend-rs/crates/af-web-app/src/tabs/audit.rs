use super::settings::{download_text, poll_resource_when, text};
use crate::state::{
    app, owned_resource_reads, run_resource_read, use_api_when, ActivePeerHealth, AppContext,
    PeerArea, ResourceReads,
};
use crate::tabs::l10n::{fmt_label, fmt_or_dash, fmt_time, format_count, tt, tt_with};
use crate::tabs::l10n::{DataGrid, Drawer, EmptyState};
use crate::tabs::services::ServiceLogsModal;
use af_web_core::api::ApiClient;
use af_web_core::worker::{execute_worker_request, WorkerRequest, WorkerResponse};
use af_web_ui::{use_worker_rows, GridColumn, Icon, IconName, SkeletonBox};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use wasm_bindgen::{closure::Closure, JsCast};
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuditKpiCounts {
    pub total: u64,
    pub operator_approvals: usize,
    pub ai_proposed: usize,
    pub system_and_auth: usize,
}

pub(crate) fn audit_kpi_counts(total: u64, rows: &[Value]) -> AuditKpiCounts {
    let mut counts = AuditKpiCounts {
        total,
        ..Default::default()
    };
    for row in rows {
        let action = text(row, "action");
        if matches!(action.as_str(), "action_approve" | "action_approved") {
            counts.operator_approvals += 1;
        }
        if action == "ai_action_proposed" {
            counts.ai_proposed += 1;
        }
        if ["service_", "system_", "user_", "auth_"]
            .iter()
            .any(|prefix| action.starts_with(prefix))
        {
            counts.system_and_auth += 1;
        }
    }
    counts
}

/// Maps a raw audit severity string to a v2 status tone (`"warn"`, `"bad"`, or `""`).
/// Info and unrecorded severities stay plain (no dot, neutral chip).
pub(crate) fn audit_severity_tone(severity: &str) -> &'static str {
    match severity.trim().to_ascii_lowercase().as_str() {
        "warning" | "warn" => "warn",
        "critical" | "error" | "danger" | "bad" => "bad",
        _ => "",
    }
}

/// Maps a raw audit severity string to its localized catalog key when a status
/// dot is shown (`"Warning"` or `"Critical"`), so severity is never conveyed by
/// colour alone (WCAG 1.4.1 / D8).
pub(crate) fn audit_severity_tone_label_key(severity: &str) -> Option<&'static str> {
    match audit_severity_tone(severity) {
        "warn" => Some("Warning"),
        "bad" => Some("Critical"),
        _ => None,
    }
}

/// Rows the server returns per Audit page (`limit` in [`audit_path`]).
pub(crate) const AUDIT_PAGE_SIZE: usize = 200;

/// The server-side parameters of one Audit request: the page and the Actor and Action filters (D26).
///
/// Blank filters are stored as empty strings, as [`audit_path`] leaves them out of the query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuditRequestKey {
    pub page: usize,
    pub actor: String,
    pub action: String,
}

impl AuditRequestKey {
    pub(crate) fn new(page: usize, actor: &str, action: &str) -> Self {
        let keep = |value: &str| {
            if value.trim().is_empty() {
                String::new()
            } else {
                value.to_owned()
            }
        };
        Self {
            page,
            actor: keep(actor),
            action: keep(action),
        }
    }

    /// The server narrowed this request by Actor or Action.
    pub(crate) fn server_filtered(&self) -> bool {
        !self.actor.is_empty() || !self.action.is_empty()
    }
}

/// What the Events panel decides from (D26): the response on screen, the request now wanted, and the
/// client-side filters, which narrow the page on screen at once and so always describe it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuditPanelState {
    /// The first load has neither data nor an error yet.
    pub initial_loading: bool,
    /// A request is in flight (B4.6: a pending reload is not a failed one).
    pub loading: bool,
    /// The last request failed and there is no response on screen.
    pub load_failed_empty: bool,
    /// The last request failed (the response on screen, if any, is older).
    pub has_error: bool,
    /// The request whose response is on screen; `None` while there is none.
    pub shown: Option<AuditRequestKey>,
    /// The request the inputs ask for now (it may still be loading).
    pub current: AuditRequestKey,
    /// D39: the request whose last load failed (`None` once a load succeeds). A retry of it is not "still
    /// loading"; only a different request clears the failure.
    pub failed: Option<AuditRequestKey>,
    /// Category, Severity, From, Until or the search is set.
    pub client_filters: bool,
    /// The search box has text (B4.6: only then does the no-match hint mention the search).
    pub searching: bool,
    /// `total` of the response on screen.
    pub shown_total: u64,
    /// Rows of the response on screen, before the client-side filters.
    pub shown_page_rows: usize,
}

impl AuditPanelState {
    /// A filter is part of what the panel shows: set now, or set on the request that produced the response on
    /// screen. Clearing Actor or Action therefore keeps the filtered view until the unfiltered response lands.
    pub(crate) fn filters_engaged(&self) -> bool {
        self.client_filters
            || self.current.server_filtered()
            || self
                .shown
                .as_ref()
                .is_some_and(AuditRequestKey::server_filtered)
    }

    /// The response on screen is not the one the inputs ask for and its replacement failed. While the
    /// replacement is still loading it has not failed yet, even if an older poll left an error behind (B4.6),
    /// unless the load in flight is a retry (the 30s poll, Retry) of the very request that failed (D39): that
    /// stays failed until it succeeds or the inputs ask for something else.
    pub(crate) fn reload_failed(&self) -> bool {
        self.has_error
            && self.shown.as_ref() != Some(&self.current)
            && (!self.loading || self.failed.as_ref() == Some(&self.current))
    }

    /// D39: the stat tiles describe the response on screen, so they dash (no sub line) whenever the head count
    /// and pager hide: after a failed first load and after a failed reload.
    pub(crate) fn tiles_dashed(&self) -> bool {
        self.load_failed_empty || self.reload_failed()
    }

    fn shown_has_next_page(&self) -> bool {
        let page = self.shown.as_ref().map_or(0, |shown| shown.page);
        ((page + 1) * AUDIT_PAGE_SIZE) < usize::try_from(self.shown_total).unwrap_or(usize::MAX)
    }
}

/// Selects `(title_key, description_key)` for the Events panel empty state (D5 / D18 / D21 / D26).
///
/// - Error: nothing on screen after a failed load, or a failed reload of a different request.
/// - No match: a filter is engaged (see [`AuditPanelState::filters_engaged`]) or the page on screen has rows
///   that the client-side filters hide. The hint mentions the next page only when there is one (F8), and the
///   search only when the search box has text; otherwise it says to clear the filters (B4.6).
/// - Otherwise the trail is empty.
pub(crate) fn audit_empty_state_keys(state: &AuditPanelState) -> (&'static str, &'static str) {
    if state.load_failed_empty || state.reload_failed() {
        ("Audit.emptyErrorTitle", "Audit.emptyErrorHint")
    } else if state.shown_page_rows > 0 && state.shown_has_next_page() {
        if state.searching {
            ("No matching events", "Audit.emptyPageFilterHint")
        } else {
            ("No matching events", "Audit.emptyPageFiltersHint")
        }
    } else if state.shown_page_rows > 0 || state.filters_engaged() {
        ("No matching events", "Audit.emptyFilterHint")
    } else {
        ("Grid.noRows", "Audit.emptyHint")
    }
}

/// B4.6 (r11): the sentences of an empty-state hint, each with its closing punctuation: a `.`, `!` or `?`
/// followed by a space, or a full-width `。`, `！` or `？` (which take no space).
pub(crate) fn audit_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let end = at + c.len_utf8();
        let closes = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_some_and(|(_, next)| next.is_whitespace()),
            _ => false,
        };
        if closes && !text[start..end].trim().is_empty() {
            sentences.push(text[start..end].trim().to_string());
            start = end;
        }
    }
    if !text[start..].trim().is_empty() {
        sentences.push(text[start..].trim().to_string());
    }
    sentences
}

/// B4.6 (r11, WO-r11 "Added during the round"): the separator rendered before a sentence of the hint. A sentence
/// after a full-width stop (`。`, `！`, `？`) takes none, as CJK text does, so the hint's `textContent` equals its
/// catalog string in every locale; after any other sentence it is one space.
pub(crate) fn audit_sentence_separator(previous: &str) -> &'static str {
    if previous.ends_with(['。', '！', '？']) {
        ""
    } else {
        " "
    }
}

/// Rows handed to the `DataGrid` (D27): the displayed rows, or while none match, the rows it showed last.
/// The grid is hidden then, and keeping its rows keeps its keyboard cursor and scroll extent intact.
///
/// B4.7: rows are kept only while a response is on screen. With none (a peer switch, the read grant lost),
/// the kept rows belong to another peer or grant and are dropped.
pub(crate) fn audit_grid_rows(
    previous: Option<&Vec<Value>>,
    rows: Vec<Value>,
    response_on_screen: bool,
) -> Vec<Value> {
    match previous {
        Some(previous) if rows.is_empty() && response_on_screen => previous.clone(),
        _ => rows,
    }
}

/// D31: the Category select's options: the categories on the loaded page plus the applied one, which always
/// stays in the list (even when the page has no row of it), in sorted position. Options are keyed by value, so
/// a changed list never moves the selection to another option.
pub(crate) fn audit_category_options(page_categories: &[String], applied: &str) -> Vec<String> {
    let mut options = page_categories.to_vec();
    if !applied.is_empty() && !options.iter().any(|option| option == applied) {
        let at = options.partition_point(|option| option.as_str() < applied);
        options.insert(at, applied.to_owned());
    }
    options
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static AUDIT_COLLATORS: std::cell::RefCell<Vec<(&'static str, js_sys::Function)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(target_arch = "wasm32")]
fn compare_localized_labels(a: &str, b: &str, locale: &str) -> Option<std::cmp::Ordering> {
    let tag = af_web_core::i18n::bcp47_tag(locale);
    let compare = AUDIT_COLLATORS.with(|cache| {
        if let Some((_, compare)) = cache.borrow().iter().find(|(cached, _)| *cached == tag) {
            return Some(compare.clone());
        }
        let global = js_sys::global();
        let intl = js_sys::Reflect::get(&global, &"Intl".into()).ok()?;
        let ctor: js_sys::Function = js_sys::Reflect::get(&intl, &"Collator".into())
            .ok()?
            .dyn_into()
            .ok()?;
        let collator = js_sys::Reflect::construct(&ctor, &js_sys::Array::of1(&tag.into())).ok()?;
        let compare: js_sys::Function = js_sys::Reflect::get(&collator, &"compare".into())
            .ok()?
            .dyn_into()
            .ok()?;
        cache.borrow_mut().push((tag, compare.clone()));
        Some(compare)
    })?;
    let cmp = compare
        .call2(&wasm_bindgen::JsValue::UNDEFINED, &a.into(), &b.into())
        .ok()?
        .as_f64()?;
    if cmp < 0.0 {
        Some(std::cmp::Ordering::Less)
    } else if cmp > 0.0 {
        Some(std::cmp::Ordering::Greater)
    } else {
        Some(std::cmp::Ordering::Equal)
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn compare_localized_labels(_a: &str, _b: &str, _locale: &str) -> Option<std::cmp::Ordering> {
    None
}

/// D31 / #23: the Category select's options sorted by displayed label per locale while keeping
/// the internal key as the option value.
pub(crate) fn audit_category_options_sorted(
    page_categories: &[String],
    applied: &str,
    locale: &str,
    label_for: impl Fn(&str) -> String,
) -> Vec<String> {
    let mut entries = audit_category_options(page_categories, applied)
        .into_iter()
        .map(|key| {
            let label = label_for(&key);
            (key, label)
        })
        .collect::<Vec<_>>();
    entries.sort_by(|(key_a, label_a), (key_b, label_b)| {
        let ord = compare_localized_labels(label_a, label_b, locale)
            .unwrap_or_else(|| label_a.to_lowercase().cmp(&label_b.to_lowercase()));
        ord.then_with(|| key_a.cmp(key_b))
    });
    entries.into_iter().map(|(key, _)| key).collect()
}

/// D31: a row passes the applied Category and Severity selects. The rows, the exports and the selects' visible
/// values all follow the same two signals.
pub(crate) fn audit_row_matches_selects(row: &Value, category: &str, severity: &str) -> bool {
    (category.is_empty() || text(row, "target_type") == category)
        && (severity.is_empty()
            || text(row, "severity") == severity
            || (severity == "unrecorded" && row["severity"].is_null()))
}

/// Grid header and row heights: 44px rows in every density; the header is 36px with a pointer and 45px in
/// touch mode (its sort buttons are 44px touch targets), so it is always measured (D44) and 36px is only the
/// default before it exists.
const AUDIT_GRID_HEAD_PX: f64 = 36.0;
const AUDIT_GRID_ROW_PX: f64 = 44.0;
/// D17 / D25: the fill grid never caps below five rows.
const AUDIT_GRID_MIN_ROWS: f64 = 5.0;

/// D25 / D33 / D40: the Audit grid's height cap, from the room the layout leaves it.
///
/// `room` is the shell scroller's height minus everything above the grid scroller and everything after it,
/// all measured; `head` is the grid's measured sticky header height (36px, 45px in touch mode). The cap starts from all of the room (whole
/// pixels, floored so the page never overflows) and only ever shrinks from there, so the page never
/// double-scrolls: to the largest height whose row area (under the header) holds a whole number of 44px rows.
/// The scroll port then ends on a row boundary whatever the rows hold (one or two lines; D40), and the band
/// under the panel is the shell gutter plus less than one row. Nothing here depends on which rows are rendered.
///
/// The cap never drops below five rows (head + 5 x 44, itself a boundary); when even that can't fit, the page
/// scrolls. A grid with fewer rows stays as tall as its rows (B1's `min-height` and the scroller's natural
/// height).
pub(crate) fn audit_grid_fill_max(room: f64, head: f64) -> f64 {
    let head = audit_grid_head_px(head);
    let floor = head + AUDIT_GRID_MIN_ROWS * AUDIT_GRID_ROW_PX;
    if !room.is_finite() || room.floor() <= floor {
        return floor;
    }
    let rows = ((room.floor() - head) / AUDIT_GRID_ROW_PX).floor();
    head + rows * AUDIT_GRID_ROW_PX
}

/// D40 / D44: the header height the cap and the header rule both use: the measured `thead` height in whole
/// pixels, or the 36px default when nothing usable was measured. The CSS draws the rule at this offset
/// (`--af-au-grid-head`), so it is the first row's top pixel in pointer (36px) and touch (45px) mode alike.
pub(crate) fn audit_grid_head_px(head: f64) -> f64 {
    if head.is_finite() && head > 0.0 {
        head.round()
    } else {
        AUDIT_GRID_HEAD_PX
    }
}

/// D25: measures the room for the Audit grid inside the shell's scroller (`main`), independent of the grid's own
/// height: the scroller's client height minus the grid's top in scroll content and everything below the grid
/// (footer, paddings). Returns `None` until the grid and its scroller exist.
fn measure_audit_grid_room(wrap: &web_sys::Element) -> Option<f64> {
    let grid = wrap.query_selector(".af-grid").ok()??;
    let main = wrap.closest("main").ok()??;
    // The in-flow block directly under the scroller that holds the page: its bottom ends the scroll content.
    let mut block = wrap.clone();
    loop {
        let parent = block.parent_element()?;
        if parent == main {
            break;
        }
        block = parent;
    }
    let main_rect = main.get_bounding_client_rect();
    let grid_rect = grid.get_bounding_client_rect();
    let grid_top = grid_rect.top() - main_rect.top() - f64::from(main.client_top())
        + f64::from(main.scroll_top());
    let below = block.get_bounding_client_rect().bottom() - grid_rect.bottom();
    Some(f64::from(main.client_height()) - grid_top - below)
}

/// D40 / D44: the grid's sticky header height (its `thead`: 36px, 45px in touch mode), or the 36px default
/// before it exists. The header, not a row: the cap never depends on which rows are rendered or what they hold.
fn measure_audit_grid_head(wrap: &web_sys::Element) -> f64 {
    wrap.query_selector(".af-grid thead")
        .ok()
        .flatten()
        .and_then(|thead| thead.dyn_into::<web_sys::HtmlElement>().ok())
        .map(|thead| f64::from(thead.offset_height()))
        .filter(|height| *height > 0.0)
        .unwrap_or(AUDIT_GRID_HEAD_PX)
}

/// B4.6 / B4.8 (r11): the width of the grid scroller's vertical scrollbar (0 for overlay scrollbars or a grid that
/// doesn't scroll), so the focused row's ring can keep its 2px gap from a classic scrollbar.
fn measure_audit_grid_gutter(wrap: &web_sys::Element) -> f64 {
    wrap.query_selector(".af-grid")
        .ok()
        .flatten()
        .map(|grid| {
            let inner = f64::from(grid.client_width() + 2 * grid.client_left());
            (grid.get_bounding_client_rect().width() - inner)
                .max(0.0)
                .round()
        })
        .unwrap_or(0.0)
}

/// B4.3 (r9) / B4.8 (r11): the scrollbar lane `--af-au-grid-gutter` reports. It only counts while the scroll port
/// has rows; under "No matching events" (or an empty load) the collapsed grid still reserves a classic scrollbar,
/// but no row is there to keep clear of it.
pub(crate) fn audit_scrollbar_gutter(grid_hidden: bool, gutter: String) -> String {
    if grid_hidden {
        String::from("0px")
    } else {
        gutter
    }
}

/// D33: a `MutationObserver` watching `target`'s direct children, built through `Reflect` (the workspace's
/// `web-sys` doesn't enable the binding). Returns the observer, or `None` where the API is missing.
fn observe_child_list(
    target: &web_sys::Element,
    callback: &js_sys::Function,
) -> Option<wasm_bindgen::JsValue> {
    let window = web_sys::window()?;
    let constructor: js_sys::Function = js_sys::Reflect::get(&window, &"MutationObserver".into())
        .ok()?
        .dyn_into()
        .ok()?;
    let observer = js_sys::Reflect::construct(&constructor, &js_sys::Array::of1(callback)).ok()?;
    let options = js_sys::Object::new();
    js_sys::Reflect::set(&options, &"childList".into(), &wasm_bindgen::JsValue::TRUE).ok()?;
    call_js_method(&observer, "observe", &[target.into(), options.into()])?;
    Some(observer)
}

/// Calls `object[name](...args)`; `None` when the method is missing or throws.
fn call_js_method(
    object: &wasm_bindgen::JsValue,
    name: &str,
    args: &[wasm_bindgen::JsValue],
) -> Option<wasm_bindgen::JsValue> {
    let method: js_sys::Function = js_sys::Reflect::get(object, &name.into())
        .ok()?
        .dyn_into()
        .ok()?;
    js_sys::Reflect::apply(&method, object, &args.iter().collect::<js_sys::Array>()).ok()
}

/// The Events panel head count for the server total (D20 / B4.4). D52: "Events · 1,284 total", one key for
/// every total, so the head doesn't repeat its noun.
pub(crate) const AUDIT_EVENT_TOTAL_KEY: &str = "Audit.eventTotal";

/// Controls Events toolbar, More filters and pager visibility (D21 / D26).
///
/// Hidden while the first load runs, after a failed first load, and for an empty trail with no filter. Once
/// shown for a filtered result they stay mounted (same nodes, same focus) until a response for the current
/// request says the trail is empty, and through a failed reload.
pub(crate) fn audit_show_controls(state: &AuditPanelState) -> bool {
    let any_page =
        state.current.page > 0 || state.shown.as_ref().is_some_and(|shown| shown.page > 0);
    !state.initial_loading
        && !state.load_failed_empty
        && (state.shown_total > 0
            || state.shown_page_rows > 0
            || state.filters_engaged()
            || any_page)
}

/// Returns `true` only during the first load before any data or error has arrived (D18 / N2).
pub(crate) fn audit_initial_loading(loading: bool, data_is_null: bool, has_error: bool) -> bool {
    loading && data_is_null && !has_error
}

/// Disables audit exports while an export is running, a load or reload failed, or no rows match.
pub(crate) fn audit_exports_disabled(
    export_busy: bool,
    load_failed_empty: bool,
    reload_failed: bool,
    filtered_empty: bool,
) -> bool {
    export_busy || load_failed_empty || reload_failed || filtered_empty
}

/// Disables the Audit Next pager button while loading, after a failed reload, or on the last page.
pub(crate) fn audit_next_disabled(
    loading: bool,
    reload_failed: bool,
    page: usize,
    total: usize,
) -> bool {
    loading || reload_failed || ((page + 1) * AUDIT_PAGE_SIZE) >= total
}

/// Catalog key for the sub-line of the three page-scoped Audit stat tiles.
pub(crate) fn audit_page_tile_sub_key(searching: bool) -> &'static str {
    if searching {
        "Audit.matchingOnPage"
    } else {
        "Audit.onPage"
    }
}

/// Row key holding the Timestamp cell text (D19 round 4b): the full timestamp in
/// the current year, the date with its year and no time otherwise.
pub(crate) const AUDIT_TIME_DISPLAY_KEY: &str = "created_at_display";
/// Row key holding the Timestamp cell tooltip: always the full timestamp.
pub(crate) const AUDIT_TIME_TITLE_KEY: &str = "created_at_title";
/// D46: row key holding the Action cell tooltip, the label exactly as the cell shows it (a known label too long
/// for its language's Action track ellipsises, and an unknown one may; the tooltip has the full text).
pub(crate) const AUDIT_ACTION_TITLE_KEY: &str = "action_title";
/// Synthetic search-only keys holding localized Action and Category labels for page search.
const AUDIT_ACTION_SEARCH_KEY: &str = "action_search_label";
const AUDIT_CATEGORY_SEARCH_KEY: &str = "target_type_search_label";

/// Timestamp cell `(display, title)` for a raw `created_at` (D19 round 4b).
///
/// - Current year: both are [`af_web_core::format::format_timestamp`]'s output
///   (`Dec 28, 10:47 PM`), exactly as before.
/// - Prior year: the cell shows only the date with its year (`Dec 28, 2025`,
///   `28. Dez. 2025`) so it never truncates; the title keeps the full value.
/// - Empty or unparseable values pass through unchanged, as the grid showed
///   them before (empty renders the empty mark).
///
/// `current_year` is injected so the year decision is testable off the browser.
pub(crate) fn audit_timestamp_cell(
    raw: &str,
    locale: &str,
    current_year: Option<i64>,
) -> (String, String) {
    use af_web_core::format::{format_date_ms, format_timestamp_ms, local_year_ms};
    let parsed = af_web_core::format::looks_like_timestamp(raw)
        .then(|| af_web_core::charts::parse_utc_timestamp_str_ms(raw))
        .flatten();
    let Some(ms) = parsed else {
        return (raw.to_owned(), raw.to_owned());
    };
    let full = format_timestamp_ms(ms, locale);
    let prior_year = matches!(
        (local_year_ms(ms), current_year),
        (Some(event), Some(now)) if event != now
    );
    let display = if prior_year {
        format_date_ms(ms, locale)
    } else {
        full.clone()
    };
    (display, full)
}

/// Builds the seven Audit Trail `DataGrid` columns in contract order (D16 / B4.1).
/// Timestamp shows [`AUDIT_TIME_DISPLAY_KEY`], sorts on the raw `created_at` (D24)
/// and carries the full timestamp in its `title` (D19 round 4b).
pub(crate) fn audit_columns() -> Vec<GridColumn> {
    vec![
        // D38: phone grids (<= 520px) hide Actor and show it as the Timestamp's faint second line; wider tiers
        // hide that line in CSS. D43: the line isn't the button's description (desktop readers would hear the
        // actor twice); at <= 520px its sr-only twin after the button, which CSS shows only there, announces it.
        GridColumn::new(AUDIT_TIME_DISPLAY_KEY, "Timestamp")
            .medium()
            .sort_by("created_at")
            .title_by(AUDIT_TIME_TITLE_KEY)
            .with_sub("username")
            .sub_out_of_description(),
        GridColumn::new("username", "Actor").narrow().lead(),
        // D32 / D37: under Action, a line of Target and Detail as separate spans. CSS shows it where Target is
        // hidden: the Target part alone while Detail is still a column (784-943px), "Target · Detail" below.
        GridColumn::label("action_label", "Audit.action")
            .medium()
            .title_by(AUDIT_ACTION_TITLE_KEY)
            .with_tone("severity_tone")
            .with_tone_label("severity_tone_label")
            .with_sub_parts("target_id", "detail"),
        GridColumn::label("target_type_label", "Category"),
        GridColumn::new("target_id", "Target").mono(),
        GridColumn::new("detail", "Detail").wide(),
        GridColumn::new("ip_address", "IP address").mono().faint(),
    ]
}

/// Counts active filters housed inside the collapsible "More filters" panel.
pub(crate) fn count_active_hidden_filters(
    actor: &str,
    action: &str,
    start: &str,
    end: &str,
) -> usize {
    [actor, action, start, end]
        .iter()
        .filter(|value| !value.trim().is_empty())
        .count()
}

/// Extracts unique, sorted, non-empty category identifiers from a page of audit rows.
pub(crate) fn sorted_categories(rows: &[Value]) -> Vec<String> {
    let mut categories = rows
        .iter()
        .map(|row| text(row, "target_type"))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    categories.sort();
    categories.dedup();
    categories
}

/// Returns the active event ID for grid row selection while the detail drawer is open.
pub(crate) fn selected_event_id(drawer_open: bool, selected: &Value) -> Option<String> {
    if !drawer_open {
        return None;
    }
    let id = text(selected, "id");
    (!id.is_empty()).then_some(id)
}

/// Removes synthetic UI-only columns before displaying the raw immutable payload.
pub(crate) fn strip_synthetic_fields(row: &mut Value) {
    if let Some(fields) = row.as_object_mut() {
        for key in [
            "action_label",
            "target_type_label",
            "severity_label",
            "severity_tone",
            "severity_tone_label",
            AUDIT_TIME_DISPLAY_KEY,
            AUDIT_TIME_TITLE_KEY,
            AUDIT_ACTION_TITLE_KEY,
            AUDIT_ACTION_SEARCH_KEY,
            AUDIT_CATEGORY_SEARCH_KEY,
        ] {
            fields.remove(key);
        }
    }
}

/// D30: a reachable peer without the read grant gets the page's own sentence. Other peer-health states
/// keep the shared copy.
pub(crate) fn should_use_audit_forbidden_copy(
    health: Option<ActivePeerHealth>,
    can_read: bool,
) -> bool {
    matches!(
        health,
        Some(ActivePeerHealth::Healthy | ActivePeerHealth::Limited)
    ) && !can_read
}

/// Why the Audit trail can't be read on the active peer (D30), or `None` when it can.
fn audit_block_reason(context: AppContext) -> Option<String> {
    let can_read = context.peer_access(PeerArea::Settings).allows_read();
    if should_use_audit_forbidden_copy(context.active_peer_health(), can_read) {
        if let Some(peer) = context.active_server_name() {
            return Some(tt_with(
                context,
                "Audit.forbiddenOnPeer",
                &[("peer", &peer)],
            ));
        }
    }
    context.area_block_reason(PeerArea::Settings, false)
}

fn localized_identifier(context: AppContext, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    fmt_label(&tt(context, trimmed))
}

fn severity_display_label(context: AppContext, raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => tt(context, "Not recorded"),
        "info" => tt(context, "Info"),
        "warning" => tt(context, "Warning"),
        "critical" => tt(context, "Critical"),
        _ => localized_identifier(context, raw),
    }
}

fn event_time(value: &Value) -> f64 {
    let timestamp = super::contracts::decode::<super::contracts::AuditLog>(value).created_at;
    let timestamp = if timestamp.contains('T') {
        timestamp
    } else {
        format!("{}Z", timestamp.replace(' ', "T"))
    };
    js_sys::Date::parse(&timestamp)
}

fn in_range(value: &Value, start: &str, end: &str) -> bool {
    let timestamp = event_time(value);
    if start.is_empty() && end.is_empty() {
        return true;
    }
    timestamp.is_finite()
        && (start.is_empty() || timestamp >= js_sys::Date::parse(start))
        && (end.is_empty() || timestamp <= js_sys::Date::parse(end))
}

fn export_request(rows: &[Value], format: &str) -> WorkerRequest {
    WorkerRequest::BuildExportPayload {
        rows: rows
            .iter()
            .filter_map(|row| row.as_object())
            .map(|row| {
                row.iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect::<BTreeMap<String, Value>>()
            })
            .collect(),
        format: format.to_owned(),
    }
}

fn audit_path(page: usize, actor: &str, action: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("limit", &AUDIT_PAGE_SIZE.to_string())
        .append_pair("offset", &(page * AUDIT_PAGE_SIZE).to_string());
    for (key, value) in [("username", actor), ("action", action)] {
        if !value.trim().is_empty() {
            query.append_pair(key, value);
        }
    }
    format!("/api/v1/admin/audit-log?{}", query.finish())
}

#[component]
pub fn AuditTab() -> impl IntoView {
    let context = app();
    // Services' logs dialog is Services' component: it is mounted beside the Audit root, not
    // inside it, so the Admin rules and the Audit exclusions of the shared v2 CSS never reach
    // it and it looks as it does on Services.
    let log_service = RwSignal::new(None::<Value>);
    let log_open = RwSignal::new(false);
    view! {
        <section class="af-page af-audit" data-ui="v2">
            <Show
                when=move || context.is_admin()
                fallback=move || {
                    view! {
                        <div class="af-v2-panel af-v2-panel--pad">
                            <EmptyState
                                icon=IconName::ClipboardList
                                title="Common.adminRequired"
                            />
                        </div>
                    }
                }
            >
                <AuditAdminContent log_service log_open />
            </Show>
        </section>
        <Show when=move || {
            log_open.get()
                && log_service.with(Option::is_some)
                && context.is_admin()
                && context.can_read_area(PeerArea::Services)
        }>
            <ServiceLogsModal open=log_open service=log_service />
        </Show>
    }
}

#[component]
fn AuditAdminContent(
    log_service: RwSignal<Option<Value>>,
    log_open: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    let page = RwSignal::new(0usize);
    let actor = RwSignal::new(String::new());
    let action = RwSignal::new(String::new());
    let category = RwSignal::new(String::new());
    let severity = RwSignal::new(String::new());
    let start = RwSignal::new(String::new());
    let end = RwSignal::new(String::new());
    let query = RwSignal::new(String::new());
    let filters_open = RwSignal::new(false);
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let path = Signal::derive(move || audit_path(page.get(), &actor.get(), &action.get()));
    let audit = use_api_when(can_read_settings, path);
    poll_resource_when(audit, 30_000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    let selected = RwSignal::new(Value::Null);
    let drawer = RwSignal::new(false);
    let detail_action = RwSignal::new(None::<Value>);
    let detail_loading = RwSignal::new(false);
    let detail_error = RwSignal::new(None::<String>);
    let detail_ticket = RwSignal::new(0u64);
    let detail_reads = owned_resource_reads();
    let export_busy = RwSignal::new(false);
    let last_epochs = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        context.area_revocation_epoch_untracked(PeerArea::Settings),
    ));
    Effect::new(move |_| {
        let next = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            context.area_revocation_epoch(PeerArea::Settings),
        );
        if last_epochs.get_value() == next && can_read_settings.get() {
            return;
        }
        last_epochs.set_value(next);
        detail_reads.with_value(ResourceReads::cancel);
        detail_ticket.update(|n| *n = n.wrapping_add(1));
        drawer.set(false);
        selected.set(Value::Null);
        detail_action.set(None);
        detail_loading.set(false);
        detail_error.set(None);
        log_open.set(false);
        log_service.set(None);
        export_busy.set(false);
        page.set(0);
    });
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Services);
        if !context.can_read_area(PeerArea::Services) {
            detail_reads.with_value(ResourceReads::cancel);
            detail_ticket.update(|n| *n = n.wrapping_add(1));
            detail_action.set(None);
            detail_loading.set(false);
            detail_error.set(None);
            log_open.set(false);
            log_service.set(None);
        }
    });
    let hidden_filter_count = Memo::new(move |_| {
        count_active_hidden_filters(&actor.get(), &action.get(), &start.get(), &end.get())
    });
    let page_rows = Memo::new(move |_| {
        super::contracts::grid_rows::<super::contracts::AuditLog>(&audit.data.get())
    });
    let categories = Memo::new(move |_| page_rows.with(|rows| sorted_categories(rows)));
    // D31: the applied category always stays in the list, ordered by its displayed label in the active locale.
    let category_options = Memo::new(move |_| {
        let locale = context.locale.get();
        context.catalog_revision.get();
        category.with(|applied| {
            categories.with(|page| {
                audit_category_options_sorted(page, applied, &locale, |raw| {
                    localized_identifier(context, raw)
                })
            })
        })
    });
    let initial_loading = Signal::derive(move || {
        audit_initial_loading(
            audit.loading.get(),
            audit.data.with(Value::is_null),
            audit.error.with(Option::is_some),
        )
    });
    let load_failed_empty = Signal::derive(move || {
        audit.error.with(Option::is_some) && audit.data.with(Value::is_null)
    });
    // D26: the request whose response is on screen. `audit.data` only changes when a response for the
    // request now in flight lands (older ones are fenced off by the resource), so reading the inputs
    // untracked at that moment names the filters that produced it.
    let current_request =
        Memo::new(move |_| AuditRequestKey::new(page.get(), &actor.get(), &action.get()));
    let shown_request = Memo::new(move |_| {
        audit
            .data
            .with(|data| (!data.is_null()).then(|| current_request.get_untracked()))
    });
    let searching = Memo::new(move |_| !query.with(|q| q.trim().is_empty()));
    let client_filters = Memo::new(move |_| {
        !category.with(String::is_empty)
            || !severity.with(String::is_empty)
            || !start.with(|value| value.trim().is_empty())
            || !end.with(|value| value.trim().is_empty())
            || searching.get()
    });
    // D39: the request whose load failed last. Recorded when an error lands (the resource only lets the
    // response of the request now in flight land) and cleared when a load succeeds.
    let failed_request = RwSignal::new(None::<AuditRequestKey>);
    Effect::new(move |_| {
        let failed = audit
            .error
            .with(Option::is_some)
            .then(|| current_request.get_untracked());
        if failed_request.get_untracked() != failed {
            failed_request.set(failed);
        }
    });
    let panel_state = Memo::new(move |_| AuditPanelState {
        initial_loading: initial_loading.get(),
        loading: audit.loading.get(),
        load_failed_empty: load_failed_empty.get(),
        has_error: audit.error.with(Option::is_some),
        shown: shown_request.get(),
        current: current_request.get(),
        failed: failed_request.get(),
        client_filters: client_filters.get(),
        searching: searching.get(),
        shown_total: audit.data.with(|v| v["total"].as_u64().unwrap_or(0)),
        shown_page_rows: page_rows.with(Vec::len),
    });
    let show_controls = Memo::new(move |_| panel_state.with(audit_show_controls));
    let empty_keys = Memo::new(move |_| panel_state.with(audit_empty_state_keys));
    // B4.6: after a failed reload the counts on screen describe an older request; hide them, not "0 events".
    let reload_failed = Memo::new(move |_| panel_state.with(AuditPanelState::reload_failed));
    // D39: the tiles follow the same rule (dashed after a failed first load or a failed reload).
    let tiles_dashed = Memo::new(move |_| panel_state.with(AuditPanelState::tiles_dashed));
    let inspect_action = move |id: i64| {
        if !context.is_admin() || !context.can_read_area_untracked(PeerArea::Services) || id <= 0 {
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let services_grant = context.area_revocation_epoch_untracked(PeerArea::Services);
        detail_ticket.update(|n| *n = n.wrapping_add(1));
        let ticket = detail_ticket.get_untracked();
        detail_loading.set(true);
        detail_error.set(None);
        detail_action.set(None);
        let Some(job) = detail_reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let Some(result) =
                run_resource_read(job, ApiClient.get(&format!("/api/v1/admin/actions/{id}"))).await
            else {
                return;
            };
            if detail_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != services_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Services)
            {
                return;
            }
            detail_loading.set(false);
            match result {
                Ok(value) => {
                    let action = if value["action"].is_object() {
                        value["action"].clone()
                    } else {
                        value
                    };
                    detail_action.set(Some(action));
                }
                Err(error)
                    if matches!(
                        error.code.as_deref(),
                        Some("SERVER_CHANGED" | "SESSION_CHANGED" | "ABORTED")
                    ) => {}
                Err(error) => detail_error.set(Some(error.message)),
            }
        });
    };
    Effect::new(move |_| {
        actor.track();
        action.track();
        page.set(0);
    });
    let candidates = Memo::new(move |_| {
        let category = category.get();
        let severity = severity.get();
        let start = start.get();
        let end = end.get();
        page_rows.with(|rows| {
            rows.iter()
                .filter(|row| {
                    audit_row_matches_selects(row, &category, &severity)
                        && in_range(row, &start, &end)
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let searchable_candidates = Memo::new(move |_| {
        context.locale.get();
        context.catalog_revision.get();
        candidates.with(|rows| {
            rows.iter()
                .map(|row| {
                    let mut enriched = row.clone();
                    enriched[AUDIT_ACTION_SEARCH_KEY] =
                        json!(localized_identifier(context, &text(row, "action")));
                    enriched[AUDIT_CATEGORY_SEARCH_KEY] =
                        json!(localized_identifier(context, &text(row, "target_type")));
                    enriched
                })
                .collect::<Vec<_>>()
        })
    });
    let filtered_raw = use_worker_rows(
        searchable_candidates.into(),
        query.into(),
        vec![
            "username".into(),
            "action".into(),
            "target_type".into(),
            "target_id".into(),
            "detail".into(),
            "ip_address".into(),
            "created_at".into(),
            AUDIT_ACTION_SEARCH_KEY.into(),
            AUDIT_CATEGORY_SEARCH_KEY.into(),
        ],
    );
    let filtered = Memo::new(move |_| {
        filtered_raw.with(|rows| {
            rows.iter()
                .map(|row| {
                    let mut clean = row.clone();
                    strip_synthetic_fields(&mut clean);
                    clean
                })
                .collect::<Vec<_>>()
        })
    });
    let kpis = Memo::new(move |_| {
        let total = audit.data.with(|v| v["total"].as_u64().unwrap_or(0));
        if searching.get() {
            filtered.with(|rows| audit_kpi_counts(total, rows))
        } else {
            page_rows.with(|rows| audit_kpi_counts(total, rows))
        }
    });
    let display_rows = Memo::new(move |_| {
        let locale = context.locale.get();
        context.catalog_revision.get();
        let current_year = af_web_core::format::current_local_year();
        filtered
            .get()
            .into_iter()
            .map(|mut row| {
                let (time_display, time_title) =
                    audit_timestamp_cell(&text(&row, "created_at"), &locale, current_year);
                row[AUDIT_TIME_DISPLAY_KEY] = json!(time_display);
                row[AUDIT_TIME_TITLE_KEY] = json!(time_title);
                for field in ["action", "target_type", "severity"] {
                    row[format!("{field}_label")] = json!(tt(context, &text(&row, field)));
                }
                row[AUDIT_ACTION_TITLE_KEY] = json!(fmt_label(&text(&row, "action_label")));
                let raw_severity = text(&row, "severity");
                row["severity_tone"] = json!(audit_severity_tone(&raw_severity));
                row["severity_tone_label"] = json!(audit_severity_tone_label_key(&raw_severity)
                    .map(|key| tt(context, key))
                    .unwrap_or_default());
                row
            })
            .collect::<Vec<_>>()
    });
    let grid_hidden = Memo::new(move |_| {
        load_failed_empty.get() || reload_failed.get() || filtered.with(Vec::is_empty)
    });
    let grid_rows = Memo::new(move |previous: Option<&Vec<Value>>| {
        let response_on_screen = shown_request.with(Option::is_some);
        audit_grid_rows(previous, display_rows.get(), response_on_screen)
    });
    // D25 / D33: the grid's height cap comes from the layout. A ResizeObserver on the shell scroller, on each
    // block in it (header, server bar, banners, tab content) and on this page re-measures whenever any of them
    // changes size (viewport, sidebar, a shell banner, toolbar wrap, More filters, callouts, row count). A
    // MutationObserver on the scroller catches blocks the shell adds or removes above the page. The value
    // doesn't depend on the grid's own height, so setting it settles in one pass.
    let grid_wrap = NodeRef::<leptos::html::Div>::new();
    let fill_max = RwSignal::new(String::new());
    // B4.8 (r11): the grid's scrollbar width, so the focused row's ring keeps 2px from a classic scrollbar.
    let grid_gutter = RwSignal::new(String::from("0px"));
    // D44: the grid's measured header height, where the header rule is drawn (36px, 45px in touch mode).
    let grid_head = RwSignal::new(format!("{AUDIT_GRID_HEAD_PX}px"));
    struct FillObserver {
        wrap: web_sys::Element,
        resize: web_sys::ResizeObserver,
        mutation: Option<wasm_bindgen::JsValue>,
        _on_resize: Closure<dyn FnMut(js_sys::Array)>,
        _on_mutation: Option<Closure<dyn FnMut(js_sys::Array)>>,
    }
    impl FillObserver {
        fn disconnect(&self) {
            self.resize.disconnect();
            if let Some(mutation) = &self.mutation {
                call_js_method(mutation, "disconnect", &[]);
            }
        }
    }
    let fill_observer = StoredValue::new_local(None::<FillObserver>);
    Effect::new(move |_| {
        let Some(wrap) = grid_wrap.get() else {
            return;
        };
        let wrap: web_sys::Element = wrap.unchecked_into();
        // The grid remounts after a reload from scratch (peer switch); follow the new node.
        if fill_observer.with_value(|handle| handle.as_ref().is_some_and(|fill| fill.wrap == wrap))
        {
            return;
        }
        fill_observer.update_value(|handle| {
            if let Some(fill) = handle.take() {
                fill.disconnect();
            }
        });
        let target = wrap.clone();
        let set_if_changed = |sig: RwSignal<String>, next: String| {
            if let Some(current) = sig.try_get_untracked() {
                if current != next {
                    sig.set(next);
                }
            }
        };
        let measure = move || {
            // D44: measured at every width (phones have no cap but still draw the header rule).
            let head = measure_audit_grid_head(&target);
            set_if_changed(grid_head, format!("{}px", audit_grid_head_px(head)));
            if let Some(room) = measure_audit_grid_room(&target) {
                set_if_changed(fill_max, format!("{}px", audit_grid_fill_max(room, head)));
            }
            set_if_changed(
                grid_gutter,
                format!("{}px", measure_audit_grid_gutter(&target)),
            );
        };
        let on_resize = {
            let measure = measure.clone();
            Closure::<dyn FnMut(js_sys::Array)>::new(move |_entries: js_sys::Array| measure())
        };
        let Ok(resize) = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()) else {
            return;
        };
        let main = wrap.closest("main").ok().flatten();
        let page = wrap.closest(".af-audit").ok().flatten();
        // B4.6: the grid's table narrows when the grid's scrollbar appears (more rows than the cap) and widens
        // when it goes, without anything else resizing.
        let table = wrap.query_selector(".af-grid table").ok().flatten();
        // B4.8: (re)observes the scroller, each block in it and the page. The MutationObserver calls it again
        // after disconnecting, so blocks the shell removed (a dismissed banner) are no longer observed.
        let observe_blocks = {
            let resize = resize.clone();
            move |main: Option<&web_sys::Element>| {
                if let Some(main) = main {
                    resize.observe(main);
                    let blocks = main.children();
                    for index in 0..blocks.length() {
                        if let Some(block) = blocks.item(index) {
                            resize.observe(&block);
                        }
                    }
                }
                if let Some(page) = &page {
                    resize.observe(page);
                }
                if let Some(table) = &table {
                    resize.observe(table);
                }
            }
        };
        observe_blocks(main.as_ref());
        // A block added above the page (or removed) moves the grid without resizing anything observed.
        let mut mutation = None;
        let mut on_mutation = None;
        if let Some(main) = main {
            let observed = main.clone();
            let resize = resize.clone();
            let callback =
                Closure::<dyn FnMut(js_sys::Array)>::new(move |_records: js_sys::Array| {
                    resize.disconnect();
                    observe_blocks(Some(&observed));
                    measure();
                });
            if let Some(observer) = observe_child_list(&main, callback.as_ref().unchecked_ref()) {
                mutation = Some(observer);
                on_mutation = Some(callback);
            }
        }
        fill_observer.set_value(Some(FillObserver {
            wrap,
            resize,
            mutation,
            _on_resize: on_resize,
            _on_mutation: on_mutation,
        }));
    });
    on_cleanup(move || {
        fill_observer.update_value(|handle| {
            if let Some(fill) = handle.take() {
                fill.disconnect();
            }
        });
    });
    let selected_id =
        Signal::derive(move || selected.with(|value| selected_event_id(drawer.get(), value)));
    let export = move |format: &'static str| {
        if audit_exports_disabled(
            export_busy.get_untracked(),
            load_failed_empty.get_untracked(),
            reload_failed.get_untracked(),
            filtered.with_untracked(Vec::is_empty),
        ) {
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let request = export_request(&filtered.get_untracked(), format);
        export_busy.set(true);
        spawn_local(async move {
            let response = crate::state::worker_pool().execute(request.clone()).await;
            if export_busy.try_get_untracked().is_none()
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
            {
                return;
            }
            // The same serializer also handles unavailable or failed workers.
            let response = if matches!(response, WorkerResponse::Export { .. }) {
                response
            } else {
                execute_worker_request(request)
            };
            let payload = match response {
                WorkerResponse::Export {
                    content,
                    mime,
                    extension,
                } => Ok((content, mime, extension)),
                WorkerResponse::Error { message } => Err(message),
                _ => Err("Unexpected audit export worker response".to_owned()),
            };
            if export_busy.try_get_untracked().is_none()
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
            {
                return;
            }
            let result = payload.and_then(|(content, mime, extension)| {
                download_text(&content, &format!("aetherflow-audit.{extension}"), &mime)
            });
            export_busy.set(false);
            if let Err(error) = result {
                context.toast(tt(context, &error), true);
            }
        });
    };

    view! {
        <header class="af-v2-intro">
            <div class="min-w-0">
                <div class="af-v2-intro-title">
                    <h2>{move || tt(context, "Tabs.auditHeading")}</h2>
                </div>
                <p class="af-v2-lede">{move || tt(context, "Audit.lede")}</p>
            </div>
            <div class="af-v2-intro-actions">
                <button
                    type="button"
                    class="af-v2-btn"
                    disabled=move || !can_read_settings.get()
                    aria-busy=move || audit.loading.get().to_string()
                    title=move || {
                        audit_block_reason(context).unwrap_or_default()
                    }
                    aria-label=move || tt(context, "Refresh log")
                    on:click=move |_| {
                        if context.can_read_area_untracked(PeerArea::Settings)
                            && !audit.loading.get_untracked()
                        {
                            audit.refresh();
                        }
                    }
                >
                    <Icon name=IconName::RefreshCw />
                    <span>{move || tt(context, "Common.refresh")}</span>
                </button>
            </div>
        </header>

        <Show when=move || !can_read_settings.get()>
            <div role="status" class="af-v2-callout" data-tone="warn">
                <Icon name=IconName::TriangleAlert />
                <span>
                    {move || {
                        audit_block_reason(context).unwrap_or_default()
                    }}
                </span>
            </div>
        </Show>

        <Show when=move || can_read_settings.get() && audit.error.with(Option::is_some)>
            <div role="alert" class="af-v2-callout af-au-error" data-tone="bad">
                <Icon name=IconName::CircleAlert />
                <span class="af-au-error-msg">
                    {move || audit.error.get().map(|error| tt(context, &error.message))}
                </span>
                <button
                    type="button"
                    class="af-v2-btn af-v2-btn--sm"
                    data-variant="ghost"
                    aria-busy=move || audit.loading.get().to_string()
                    on:click=move |_| {
                        if context.can_read_area_untracked(PeerArea::Settings)
                            && !audit.loading.get_untracked()
                        {
                            audit.refresh();
                        }
                    }
                >
                    {move || tt(context, "Common.retry")}
                </button>
            </div>
        </Show>

        <Show when=move || can_read_settings.get()>
            <section
                aria-label=move || tt(context, "Audit summary")
                class="af-au-summary"
            >
                <Show
                    when=move || !initial_loading.get()
                    fallback=move || {
                        view! {
                            <div class="af-v2-stats" aria-hidden="true">
                                <SkeletonBox class="af-au-stat-skeleton" />
                                <SkeletonBox class="af-au-stat-skeleton" />
                                <SkeletonBox class="af-au-stat-skeleton" />
                                <SkeletonBox class="af-au-stat-skeleton" />
                            </div>
                        }
                    }
                >
                    <dl class="af-v2-stats">
                        <div class="af-v2-stat">
                            <dt class="af-v2-stat-label">
                                <Icon name=IconName::ClipboardList />
                                <span>{move || tt(context, "Audit.serverEvents")}</span>
                            </dt>
                            <dd
                                class="af-v2-stat-value tabular-nums"
                                class:af-au-stat-dash=move || tiles_dashed.get()
                            >
                                {move || {
                                    if tiles_dashed.get() {
                                        af_web_core::format::EMPTY_VALUE.to_owned()
                                    } else {
                                        format_count(kpis.get().total)
                                    }
                                }}
                            </dd>
                            // B123.3 (r9): while dashed, an invisible copy of the loaded sub-line keeps the tile's
                            // loaded height where that line wraps (B1 hides `.af-v2-stat-reserve`). D55 (r11): a
                            // muted "Unavailable" (real text) shares its grid cell, so the tile says what the dash
                            // means and keeps its height (B1's `.af-v2-stat-unavailable`).
                            <Show
                                when=move || !tiles_dashed.get()
                                fallback=move || {
                                    view! {
                                        <dd class="af-v2-stat-unavailable">
                                            <span class="af-v2-stat-sub">
                                                {move || tt(context, "Common.statUnavailable")}
                                            </span>
                                            <span class="af-v2-stat-reserve-stack" aria-hidden="true">
                                                <span class="af-v2-stat-sub af-v2-stat-reserve">
                                                    {move || tt(context, "Audit.acrossMatchingPages")}
                                                </span>
                                            </span>
                                        </dd>
                                    }
                                }
                            >
                                <dd class="af-v2-stat-sub">
                                    {move || tt(context, "Audit.acrossMatchingPages")}
                                </dd>
                            </Show>
                        </div>
                        <div class="af-v2-stat">
                            <dt class="af-v2-stat-label">
                                <Icon name=IconName::Check />
                                <span>{move || tt(context, "Operator Approvals")}</span>
                            </dt>
                            <dd
                                class="af-v2-stat-value tabular-nums"
                                class:af-au-stat-dash=move || tiles_dashed.get()
                            >
                                {move || {
                                    if tiles_dashed.get() {
                                        af_web_core::format::EMPTY_VALUE.to_owned()
                                    } else {
                                        format_count(kpis.get().operator_approvals as u64)
                                    }
                                }}
                            </dd>
                            // B123.3 (r9): while dashed, an invisible copy of the loaded sub-line keeps the tile's
                            // loaded height where that line wraps (B1 hides `.af-v2-stat-reserve`). D55 (r11): a
                            // muted "Unavailable" (real text) shares its grid cell, so the tile says what the dash
                            // means and keeps its height (B1's `.af-v2-stat-unavailable`).
                            <Show
                                when=move || !tiles_dashed.get()
                                fallback=move || {
                                    view! {
                                        <dd class="af-v2-stat-unavailable">
                                            <span class="af-v2-stat-sub">
                                                {move || tt(context, "Common.statUnavailable")}
                                            </span>
                                            <span class="af-v2-stat-reserve-stack" aria-hidden="true">
                                                <span class="af-v2-stat-sub af-v2-stat-reserve">
                                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                                </span>
                                            </span>
                                        </dd>
                                    }
                                }
                            >
                                <dd class="af-v2-stat-sub">
                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                </dd>
                            </Show>
                        </div>
                        <div class="af-v2-stat">
                            <dt class="af-v2-stat-label">
                                <Icon name=IconName::Sparkles />
                                <span>{move || tt(context, "AI Proposed")}</span>
                            </dt>
                            <dd
                                class="af-v2-stat-value tabular-nums"
                                class:af-au-stat-dash=move || tiles_dashed.get()
                            >
                                {move || {
                                    if tiles_dashed.get() {
                                        af_web_core::format::EMPTY_VALUE.to_owned()
                                    } else {
                                        format_count(kpis.get().ai_proposed as u64)
                                    }
                                }}
                            </dd>
                            // B123.3 (r9): while dashed, an invisible copy of the loaded sub-line keeps the tile's
                            // loaded height where that line wraps (B1 hides `.af-v2-stat-reserve`). D55 (r11): a
                            // muted "Unavailable" (real text) shares its grid cell, so the tile says what the dash
                            // means and keeps its height (B1's `.af-v2-stat-unavailable`).
                            <Show
                                when=move || !tiles_dashed.get()
                                fallback=move || {
                                    view! {
                                        <dd class="af-v2-stat-unavailable">
                                            <span class="af-v2-stat-sub">
                                                {move || tt(context, "Common.statUnavailable")}
                                            </span>
                                            <span class="af-v2-stat-reserve-stack" aria-hidden="true">
                                                <span class="af-v2-stat-sub af-v2-stat-reserve">
                                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                                </span>
                                            </span>
                                        </dd>
                                    }
                                }
                            >
                                <dd class="af-v2-stat-sub">
                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                </dd>
                            </Show>
                        </div>
                        <div class="af-v2-stat">
                            <dt class="af-v2-stat-label">
                                <Icon name=IconName::Shield />
                                <span>{move || tt(context, "System & Auth")}</span>
                            </dt>
                            <dd
                                class="af-v2-stat-value tabular-nums"
                                class:af-au-stat-dash=move || tiles_dashed.get()
                            >
                                {move || {
                                    if tiles_dashed.get() {
                                        af_web_core::format::EMPTY_VALUE.to_owned()
                                    } else {
                                        format_count(kpis.get().system_and_auth as u64)
                                    }
                                }}
                            </dd>
                            // B123.3 (r9): while dashed, an invisible copy of the loaded sub-line keeps the tile's
                            // loaded height where that line wraps (B1 hides `.af-v2-stat-reserve`). D55 (r11): a
                            // muted "Unavailable" (real text) shares its grid cell, so the tile says what the dash
                            // means and keeps its height (B1's `.af-v2-stat-unavailable`).
                            <Show
                                when=move || !tiles_dashed.get()
                                fallback=move || {
                                    view! {
                                        <dd class="af-v2-stat-unavailable">
                                            <span class="af-v2-stat-sub">
                                                {move || tt(context, "Common.statUnavailable")}
                                            </span>
                                            <span class="af-v2-stat-reserve-stack" aria-hidden="true">
                                                <span class="af-v2-stat-sub af-v2-stat-reserve">
                                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                                </span>
                                            </span>
                                        </dd>
                                    }
                                }
                            >
                                <dd class="af-v2-stat-sub">
                                    {move || tt(context, audit_page_tile_sub_key(searching.get()))}
                                </dd>
                            </Show>
                        </div>
                    </dl>
                </Show>
            </section>

            <section
                class="af-v2-panel af-v2-panel--pad af-au-events"
                style=("--af-au-grid-gutter", move || audit_scrollbar_gutter(grid_hidden.get(), grid_gutter.get()))
            >
                <div class="af-v2-panel-head">
                    <h3>
                        <span>{move || tt(context, "Audit.eventsHeading")}</span>
                        <Show when=move || {
                            !initial_loading.get() && !load_failed_empty.get() && !reload_failed.get()
                        }>
                            <span class="af-v2-meta af-v2-panel-count tabular-nums">
                                {move || {
                                    let total = audit.data.with(|v| v["total"].as_u64().unwrap_or(0));
                                    tt_with(
                                        context,
                                        AUDIT_EVENT_TOTAL_KEY,
                                        &[("count", &format_count(total))],
                                    )
                                }}
                            </span>
                        </Show>
                    </h3>
                </div>

                <Show when=move || show_controls.get()>
                    <div class="af-v2-toolbar af-au-toolbar">
                        <div class="af-v2-input-wrap af-au-search">
                            <Icon name=IconName::Search />
                            <input
                                type="search"
                                aria-label=move || tt(context, "Audit.searchPlaceholder")
                                placeholder=move || tt(context, "Audit.searchPlaceholder")
                                prop:value=move || query.get()
                                on:input=move |event| query.set(event_target_value(&event))
                            />
                        </div>
                        <div class="af-v2-select--inline af-au-select">
                            <label for="af-audit-category" class="af-v2-select-label">
                                {move || tt(context, "Category")}
                            </label>
                            // D31: the value is bound to the filter, every option binds its own selectedness,
                            // and the options are keyed, so a changed list never shifts the selection.
                            <select
                                id="af-audit-category"
                                prop:value=move || {
                                    category_options.track();
                                    category.get()
                                }
                                on:change=move |event| category.set(event_target_value(&event))
                            >
                                <option
                                    value=""
                                    prop:selected=move || category.with(String::is_empty)
                                >
                                    {move || tt(context, "Audit.filterAll")}
                                </option>
                                <For
                                    each=move || category_options.get()
                                    key=|option| option.clone()
                                    children=move |option| {
                                        let label = option.clone();
                                        let value = option.clone();
                                        view! {
                                            <option
                                                value=option
                                                prop:selected=move || category.with(|applied| *applied == value)
                                            >
                                                {move || localized_identifier(context, &label)}
                                            </option>
                                        }
                                    }
                                />
                            </select>
                        </div>
                        <div class="af-v2-select--inline af-au-select">
                            <label for="af-audit-severity" class="af-v2-select-label">
                                {move || tt(context, "Severity")}
                            </label>
                            <select
                                id="af-audit-severity"
                                prop:value=move || severity.get()
                                on:change=move |event| severity.set(event_target_value(&event))
                            >
                                <option value="" prop:selected=move || severity.with(String::is_empty)>
                                    {move || tt(context, "Audit.filterAll")}
                                </option>
                                <option value="info" prop:selected=move || severity.with(|s| s == "info")>
                                    {move || tt(context, "Info")}
                                </option>
                                <option value="warning" prop:selected=move || severity.with(|s| s == "warning")>
                                    {move || tt(context, "Warning")}
                                </option>
                                <option value="critical" prop:selected=move || severity.with(|s| s == "critical")>
                                    {move || tt(context, "Critical")}
                                </option>
                                <option
                                    value="unrecorded"
                                    prop:selected=move || severity.with(|s| s == "unrecorded")
                                >
                                    {move || tt(context, "Not recorded")}
                                </option>
                            </select>
                        </div>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm af-au-filters-toggle"
                            data-variant="ghost"
                            aria-expanded=move || filters_open.get().to_string()
                            aria-controls=move || filters_open.get().then_some("af-audit-more-filters")
                            on:click=move |_| filters_open.update(|open| *open = !*open)
                        >
                            <Icon name=IconName::SlidersHorizontal />
                            <span>{move || tt(context, "Audit.moreFilters")}</span>
                            <Show when=move || hidden_filter_count.get() != 0>
                                <span class="af-v2-toolbar-count">
                                    {move || hidden_filter_count.get()}
                                </span>
                            </Show>
                        </button>
                        <span id="af-audit-export-note" class="sr-only">
                            {move || tt(context, "Audit.exportScopeHint")}
                        </span>
                        <div class="af-au-exports">
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || {
                                    audit_exports_disabled(
                                        export_busy.get(),
                                        load_failed_empty.get(),
                                        reload_failed.get(),
                                        filtered.with(Vec::is_empty),
                                    )
                                }
                                aria-busy=move || export_busy.get().to_string()
                                aria-describedby="af-audit-export-note"
                                aria-label=move || tt(context, "Export CSV")
                                on:click=move |_| export("csv")
                            >
                                <Icon name=IconName::Download />
                                <span class="af-au-export-full">{move || tt(context, "Export CSV")}</span>
                                // D29: mid-width toolbars show the format only; the name stays "Export CSV".
                                <span class="af-au-export-short" aria-hidden="true">
                                    {move || tt(context, "Audit.exportCsvShort")}
                                </span>
                            </button>
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || {
                                    audit_exports_disabled(
                                        export_busy.get(),
                                        load_failed_empty.get(),
                                        reload_failed.get(),
                                        filtered.with(Vec::is_empty),
                                    )
                                }
                                aria-busy=move || export_busy.get().to_string()
                                aria-describedby="af-audit-export-note"
                                aria-label=move || tt(context, "Export JSON")
                                on:click=move |_| export("json")
                            >
                                <Icon name=IconName::Download />
                                <span class="af-au-export-full">{move || tt(context, "Export JSON")}</span>
                                // D29: mid-width toolbars show the format only; the name stays "Export JSON".
                                <span class="af-au-export-short" aria-hidden="true">
                                    {move || tt(context, "Audit.exportJsonShort")}
                                </span>
                            </button>
                        </div>
                    </div>
                </Show>

                <Show when=move || show_controls.get() && filters_open.get()>
                    <div id="af-audit-more-filters" class="af-v2-filters">
                        <div class="af-v2-field">
                            <label for="af-audit-actor">{move || tt(context, "Actor")}</label>
                            <input
                                id="af-audit-actor"
                                class="af-v2-input"
                                type="search"
                                placeholder=move || tt(context, "Filter by actor")
                                prop:value=move || actor.get()
                                on:input=move |event| actor.set(event_target_value(&event))
                            />
                        </div>
                        <div class="af-v2-field">
                            <label for="af-audit-action">{move || tt(context, "Audit.action")}</label>
                            <input
                                id="af-audit-action"
                                class="af-v2-input"
                                type="search"
                                placeholder=move || tt(context, "Filter by action")
                                prop:value=move || action.get()
                                on:input=move |event| action.set(event_target_value(&event))
                            />
                        </div>
                        <div class="af-v2-field">
                            <label for="af-audit-from">{move || tt(context, "From (local time)")}</label>
                            <input
                                id="af-audit-from"
                                type="datetime-local"
                                class="af-v2-input"
                                data-empty=move || start.with(String::is_empty).to_string()
                                placeholder=move || tt(context, "Start date and time")
                                prop:value=move || start.get()
                                on:change=move |event| start.set(event_target_value(&event))
                            />
                        </div>
                        <div class="af-v2-field">
                            <label for="af-audit-until">{move || tt(context, "Until (local time)")}</label>
                            <input
                                id="af-audit-until"
                                type="datetime-local"
                                class="af-v2-input"
                                data-empty=move || end.with(String::is_empty).to_string()
                                placeholder=move || tt(context, "End date and time")
                                prop:value=move || end.get()
                                on:change=move |event| end.set(event_target_value(&event))
                            />
                        </div>
                        <p class="af-v2-hint">
                            <Icon name=IconName::Info />
                            <span>
                                {move || tt(context, "Audit.filtersHint")}
                            </span>
                        </p>
                    </div>
                </Show>

                <Show
                    when=move || !initial_loading.get()
                    fallback=move || {
                        view! {
                            <div
                                role="status"
                                aria-label=move || tt(context, "Common.loading")
                                class="af-au-grid-skeleton"
                            >
                                <SkeletonBox class="af-au-row-skeleton" />
                                <SkeletonBox class="af-au-row-skeleton" />
                                <SkeletonBox class="af-au-row-skeleton" />
                                <SkeletonBox class="af-au-row-skeleton" />
                                <SkeletonBox class="af-au-row-skeleton" />
                                <SkeletonBox class="af-au-row-skeleton" />
                            </div>
                        }
                    }
                >
                    // D27: the grid stays mounted through no-match states. It keeps the last rows it showed
                    // while hidden, so its sort, keyboard cursor and scroll position come back unchanged.
                    <div
                        node_ref=grid_wrap
                        class="af-au-grid-wrap"
                        style=("--af-grid-fill-max", move || fill_max.get())
                        style=("--af-au-grid-head", move || grid_head.get())
                        data-empty=move || grid_hidden.get().to_string()
                        aria-hidden=move || grid_hidden.get().then_some("true")
                    >
                        <DataGrid
                            searchable=false
                            fill=true
                            cursor_below_head=true
                            hide_footer=true
                            initial_sort=(AUDIT_TIME_DISPLAY_KEY.to_string(), true)
                            label="Administrator audit events"
                            row_key="id"
                            selected=selected_id
                            rows=Signal::from(grid_rows)
                            columns=audit_columns()
                            on_select=Callback::new(move |row: Value| {
                                let mut raw = row;
                                strip_synthetic_fields(&mut raw);
                                let target_type = text(&raw, "target_type");
                                let target_id = text(&raw, "target_id");
                                detail_ticket.update(|n| *n = n.wrapping_add(1));
                                detail_loading.set(false);
                                detail_error.set(None);
                                detail_action.set(None);
                                selected.set(raw);
                                drawer.set(true);
                                if target_type == "pending_action" {
                                    if let Ok(action_id) = target_id.trim().parse::<i64>() {
                                        inspect_action(action_id);
                                    }
                                }
                            })
                        />
                    </div>
                    // B4.6 (r11) [SA1]: EmptyState's markup, with one span per sentence of the hint, so a
                    // wrap falls between sentences ("Try" no longer hangs at the end of the first line).
                    // Colour, weight and spacing come from the scoped Admin `.af-empty` rules (no colour
                    // utilities in a v2 template); the B4 section keeps the hint's 20px line.
                    <Show when=move || grid_hidden.get()>
                        <div class="af-empty af-au-empty py-6 min-w-0 max-w-full">
                            <Icon name=IconName::ClipboardList class="af-empty-icon" />
                            <h3 class="text-sm">
                                {move || tt(context, empty_keys.get().0)}
                            </h3>
                            <p>
                                {move || {
                                    let sentences =
                                        audit_sentences(&tt(context, empty_keys.get().1));
                                    let separators = std::iter::once("")
                                        .chain(
                                            sentences
                                                .iter()
                                                .map(|sentence| audit_sentence_separator(sentence)),
                                        )
                                        .collect::<Vec<_>>();
                                    sentences
                                        .into_iter()
                                        .zip(separators)
                                        .map(|(sentence, separator)| {
                                            view! {
                                                {(!separator.is_empty()).then_some(separator)}
                                                <span class="af-au-sentence">{sentence}</span>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </p>
                        </div>
                    </Show>
                </Show>

                <Show when=move || show_controls.get()>
                    <div class="af-v2-pager af-v2-panel-foot af-au-footer">
                        <Show when=move || !grid_hidden.get()>
                            <span class="af-au-footer-hint" aria-hidden="true">
                                {move || tt(context, "Audit.keyboardHint")}
                            </span>
                        </Show>
                        <div class="af-au-footer-right">
                            <span role="status" class="af-v2-pager-status tabular-nums">
                                {move || {
                                    if reload_failed.get() {
                                        return String::new();
                                    }
                                    tt_with(
                                        context,
                                        "Audit.pagePosition",
                                        &[
                                            ("page", &format_count((page.get() + 1) as u64)),
                                            ("shown", &format_count(filtered.with(Vec::len) as u64)),
                                        ],
                                    )
                                }}
                            </span>
                            <div class="af-v2-pager-actions">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-variant="ghost"
                                    disabled=move || page.get() == 0 || audit.loading.get()
                                    on:click=move |_| page.update(|p| *p = p.saturating_sub(1))
                                >
                                    <Icon name=IconName::ChevronLeft />
                                    <span>{move || tt(context, "Previous")}</span>
                                </button>
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-variant="ghost"
                                    disabled=move || {
                                        audit_next_disabled(
                                            audit.loading.get(),
                                            reload_failed.get(),
                                            page.get(),
                                            audit.data.with(|v| {
                                                usize::try_from(v["total"].as_u64().unwrap_or(0))
                                                    .unwrap_or(usize::MAX)
                                            }),
                                        )
                                    }
                                    on:click=move |_| page.update(|p| *p += 1)
                                >
                                    <span>{move || tt(context, "Next")}</span>
                                    <Icon name=IconName::ChevronRight />
                                </button>
                            </div>
                        </div>
                    </div>
                </Show>
            </section>
        </Show>

        <Drawer open=drawer title="Audit event details">
            <div class="af-au-drawer">
                <div class="af-v2-sheet-head af-v2-sheet-head--no-avatar">
                    <div class="min-w-0">
                        <h3 class="af-v2-sheet-title">
                            {move || {
                                let raw = selected.with(|v| text(v, "action"));
                                let label = localized_identifier(context, &raw);
                                fmt_or_dash(&label)
                            }}
                        </h3>
                        <p class="af-v2-sheet-sub">
                            {move || {
                                let created_at = selected.with(|v| text(v, "created_at"));
                                let actor_name = selected.with(|v| text(v, "username"));
                                let time_str = if created_at.trim().is_empty() {
                                    fmt_or_dash("")
                                } else {
                                    fmt_time(context, &created_at)
                                };
                                tt_with(
                                    context,
                                    "Audit.eventMeta",
                                    &[("time", &time_str), ("actor", &fmt_or_dash(&actor_name))],
                                )
                            }}
                        </p>
                    </div>
                    <div class="af-v2-sheet-chips">
                        <Show when=move || selected.with(|v| !text(v, "target_type").trim().is_empty())>
                            <span class="af-v2-chip af-v2-chip--sm">
                                {move || {
                                    let raw = selected.with(|v| text(v, "target_type"));
                                    localized_identifier(context, &raw)
                                }}
                            </span>
                        </Show>
                        <span
                            class="af-v2-chip af-v2-chip--sm"
                            data-tone=move || {
                                let sev = selected.with(|v| text(v, "severity"));
                                let tone = audit_severity_tone(&sev);
                                (!tone.is_empty()).then_some(tone)
                            }
                        >
                            {move || {
                                let sev = selected.with(|v| text(v, "severity"));
                                severity_display_label(context, &sev)
                            }}
                        </span>
                    </div>
                </div>

                <Show when=move || {
                    selected.with(|v| {
                        !text(v, "detail").trim().is_empty()
                            || (text(v, "target_type") == "service"
                                && !text(v, "target_id").is_empty())
                    })
                }>
                    <div class="af-v2-sheet-section">
                        <Show when=move || selected.with(|v| !text(v, "detail").trim().is_empty())>
                            <p class="af-au-detail-text">
                                {move || selected.with(|v| text(v, "detail"))}
                            </p>
                        </Show>
                        <Show when=move || {
                            selected.with(|v| {
                                text(v, "target_type") == "service"
                                    && !text(v, "target_id").is_empty()
                            })
                        }>
                            <div class="af-v2-sheet-actions">
                                <button
                                    type="button"
                                    class="af-v2-btn-primary"
                                    disabled=move || !context.can_read_area(PeerArea::Services)
                                    title=move || {
                                        context
                                            .area_block_reason(PeerArea::Services, false)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| {
                                        let target =
                                            selected.with_untracked(|v| text(v, "target_id"));
                                        if !target.is_empty()
                                            && context.is_admin()
                                            && context.can_read_area(PeerArea::Services)
                                        {
                                            log_service.set(Some(json!({
                                                "id": target.clone(),
                                                "name": target.clone(),
                                                "process": target,
                                            })));
                                            drawer.set(false);
                                            log_open.set(true);
                                        }
                                    }
                                >
                                    <Icon name=IconName::ScrollText />
                                    <span>{move || tt(context, "Open service logs")}</span>
                                </button>
                            </div>
                        </Show>
                    </div>
                </Show>

                <div class="af-v2-sheet-section">
                    <dl class="af-v2-facts">
                        <div>
                            <dt>{move || tt(context, "Actor")}</dt>
                            <dd>{move || fmt_or_dash(&selected.with(|v| text(v, "username")))}</dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "IP address")}</dt>
                            <dd class="af-au-mono">
                                {move || fmt_or_dash(&selected.with(|v| text(v, "ip_address")))}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Category")}</dt>
                            <dd>
                                {move || {
                                    let raw = selected.with(|v| text(v, "target_type"));
                                    fmt_or_dash(&localized_identifier(context, &raw))
                                }}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Target")}</dt>
                            <dd class="af-au-mono">
                                {move || fmt_or_dash(&selected.with(|v| text(v, "target_id")))}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Audit.eventId")}</dt>
                            <dd class="tabular-nums">
                                {move || fmt_or_dash(&selected.with(|v| text(v, "id")))}
                            </dd>
                        </div>
                        <div>
                            <dt>{move || tt(context, "Severity")}</dt>
                            <dd>
                                {move || {
                                    let sev = selected.with(|v| text(v, "severity"));
                                    severity_display_label(context, &sev)
                                }}
                            </dd>
                        </div>
                    </dl>
                </div>

                <Show when=move || {
                    (selected.with(|v| text(v, "target_type") == "pending_action")
                        && !context.can_read_area(PeerArea::Services))
                        || detail_loading.get()
                        || detail_error.with(Option::is_some)
                        || detail_action.with(Option::is_some)
                }>
                    <div class="af-v2-sheet-section">
                        <Show when=move || {
                            selected.with(|v| text(v, "target_type") == "pending_action")
                                && !context.can_read_area(PeerArea::Services)
                        }>
                            <div role="status" class="af-v2-callout" data-tone="warn">
                                <Icon name=IconName::TriangleAlert />
                                <span>
                                    {move || {
                                        context
                                            .area_block_reason(PeerArea::Services, false)
                                            .unwrap_or_default()
                                    }}
                                </span>
                            </div>
                        </Show>
                        <Show when=move || detail_loading.get()>
                            <p role="status" class="af-au-status-note">
                                {move || tt(context, "Loading action details…")}
                            </p>
                        </Show>
                        <Show when=move || detail_error.with(Option::is_some)>
                            <div role="alert" class="af-v2-callout" data-tone="bad">
                                <Icon name=IconName::CircleAlert />
                                <span>{move || detail_error.get().unwrap_or_default()}</span>
                            </div>
                        </Show>
                        <Show when=move || detail_action.with(Option::is_some)>
                            <h4>{move || tt(context, "Linked approval action")}</h4>
                            <pre class="af-v2-code af-v2-scroll af-au-code-linked overflow-auto wrap-anywhere">
                                {move || {
                                    serde_json::to_string_pretty(
                                        &detail_action.get().unwrap_or(Value::Null),
                                    )
                                    .unwrap_or_default()
                                }}
                            </pre>
                        </Show>
                    </div>
                </Show>

                <div class="af-v2-sheet-section">
                    <h4>{move || tt(context, "Original immutable event payload")}</h4>
                    <pre class="af-v2-code af-v2-scroll af-au-code-payload overflow-auto wrap-anywhere">
                        {move || serde_json::to_string_pretty(&selected.get()).unwrap_or_default()}
                    </pre>
                </div>
            </div>
        </Drawer>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn audit_filters_reach_the_server_with_encoded_values_and_no_empty_filters() {
        assert_eq!(
            audit_path(0, "", " "),
            "/api/v1/admin/audit-log?limit=200&offset=0"
        );
        let path = audit_path(2, "opérateur & helper", "file/create?target=a+b");
        let parsed = url::Url::parse(&format!("https://example.com{path}")).unwrap();
        let query = parsed.query_pairs().collect::<BTreeMap<_, _>>();
        assert_eq!(query["offset"], "400");
        assert_eq!(query["username"], "opérateur & helper");
        assert_eq!(query["action"], "file/create?target=a+b");
        assert_eq!(query.len(), 4);
    }

    #[test]
    fn json_export_preserves_typed_fields_and_server_extensions() {
        let rows = vec![
            json!({"id": 7, "username": "operator", "read": false, "extra": {"receipt": "abc"}}),
        ];
        let response = execute_worker_request(export_request(&rows, "json"));
        let WorkerResponse::Export {
            content,
            mime,
            extension,
        } = response
        else {
            panic!("Expected an audit export payload");
        };
        assert_eq!(mime, "application/json");
        assert_eq!(extension, "json");
        assert_eq!(
            serde_json::from_str::<Value>(&content).unwrap(),
            json!(rows)
        );
    }

    #[test]
    fn csv_export_escapes_formulas_and_quoted_multiline_details() {
        let rows = vec![
            json!({"id": 7, "username": "=IMPORTDATA(\"host\")", "detail": "first,\n\"second\""}),
        ];
        let WorkerResponse::Export {
            content,
            mime,
            extension,
        } = execute_worker_request(export_request(&rows, "csv"))
        else {
            panic!("Expected an audit export payload");
        };
        assert_eq!(mime, "text/csv;charset=utf-8");
        assert_eq!(extension, "csv");
        assert!(content.contains("\"'=IMPORTDATA(\"\"host\"\")\""));
        assert!(content.contains("\"first,\n\"\"second\"\"\""));
    }

    #[test]
    fn audit_timestamp_column_sorts_chronologically_across_a_year_boundary() {
        let column = audit_columns()[0].clone();
        assert_eq!(column.key, AUDIT_TIME_DISPLAY_KEY);
        assert_eq!(column.sort_key.as_deref(), Some("created_at"));
        assert_eq!(column.title_key.as_deref(), Some(AUDIT_TIME_TITLE_KEY));
        let rows: Vec<Value> = [
            "2026-01-02T08:00:00Z",
            "2025-12-28T22:47:00Z",
            "2026-12-03T02:30:00Z",
            "2025-03-01T09:00:00Z",
        ]
        .into_iter()
        .map(|raw| {
            let (display, title) = audit_timestamp_cell(raw, "en", Some(2026));
            json!({ "created_at": raw, AUDIT_TIME_DISPLAY_KEY: display, AUDIT_TIME_TITLE_KEY: title })
        })
        .collect();
        let order = |descending: bool| {
            let mut sorted = rows.clone();
            sorted.sort_by(|a, b| {
                af_web_ui::grid::compare_grid_rows(a, b, &column.key, Some(&column), descending)
            });
            sorted
                .iter()
                .map(|row| text(row, "created_at"))
                .collect::<Vec<_>>()
        };
        // Initial sort (newest first) resolves to this column by its key.
        let (initial_key, initial_desc) =
            af_web_ui::grid::initial_sort_state(Some((AUDIT_TIME_DISPLAY_KEY.to_string(), true)));
        assert_eq!(initial_key, column.key);
        assert!(initial_desc);
        assert_eq!(
            order(true),
            vec![
                "2026-12-03T02:30:00Z",
                "2026-01-02T08:00:00Z",
                "2025-12-28T22:47:00Z",
                "2025-03-01T09:00:00Z",
            ]
        );
        assert_eq!(
            order(false),
            vec![
                "2025-03-01T09:00:00Z",
                "2025-12-28T22:47:00Z",
                "2026-01-02T08:00:00Z",
                "2026-12-03T02:30:00Z",
            ]
        );
    }

    fn request(page: usize, actor: &str, action: &str) -> AuditRequestKey {
        AuditRequestKey::new(page, actor, action)
    }

    /// A settled response for `shown` that the inputs still ask for.
    fn settled(shown: AuditRequestKey, total: u64, rows: usize) -> AuditPanelState {
        AuditPanelState {
            current: shown.clone(),
            shown: Some(shown),
            shown_total: total,
            shown_page_rows: rows,
            ..Default::default()
        }
    }

    /// D26: clearing a no-match Actor (or Action) keeps the filtered view until the unfiltered response lands,
    /// and through a failed reload. It never claims the trail is empty while events exist.
    #[test]
    fn clearing_a_no_match_server_filter_keeps_controls_until_the_unfiltered_response() {
        for (actor, action) in [("zz", ""), ("", "no_such_action"), ("zz", "login")] {
            let no_match = settled(request(0, actor, action), 0, 0);
            assert!(audit_show_controls(&no_match));
            assert_eq!(audit_empty_state_keys(&no_match).0, "No matching events");

            // The field is cleared; the filtered `{total: 0}` response is still on screen.
            let in_flight = AuditPanelState {
                current: request(0, "", ""),
                ..no_match.clone()
            };
            assert!(in_flight.filters_engaged());
            assert!(audit_show_controls(&in_flight));
            assert_eq!(
                audit_empty_state_keys(&in_flight),
                ("No matching events", "Audit.emptyFilterHint")
            );

            // The unfiltered reload failed: controls stay, and the empty state reports the failure.
            let failed = AuditPanelState {
                has_error: true,
                ..in_flight.clone()
            };
            assert!(audit_show_controls(&failed));
            assert_eq!(
                audit_empty_state_keys(&failed),
                ("Audit.emptyErrorTitle", "Audit.emptyErrorHint")
            );

            // The unfiltered response lands with events: controls stay, the grid shows them.
            let landed = settled(request(0, "", ""), 1284, 200);
            assert!(audit_show_controls(&landed));

            // Only an unfiltered response for the current request may say the trail is empty.
            let empty_trail = settled(request(0, "", ""), 0, 0);
            assert!(!audit_show_controls(&empty_trail));
            assert_eq!(
                audit_empty_state_keys(&empty_trail),
                ("Grid.noRows", "Audit.emptyHint")
            );
        }
    }

    /// B4.7: with no response on screen (peer switch, read grant lost) the kept rows are dropped.
    #[test]
    fn grid_rows_drop_kept_rows_when_no_response_is_on_screen() {
        let previous_peer = vec![json!({"id": 1, "username": "peer-a"})];
        assert_eq!(
            audit_grid_rows(Some(&previous_peer), Vec::new(), false),
            Vec::<Value>::new()
        );
        // The next peer's empty trail stays empty once its response lands.
        assert_eq!(
            audit_grid_rows(Some(&Vec::new()), Vec::new(), true),
            Vec::<Value>::new()
        );
    }

    /// D39: a retry of the failed request while loading stays failed; only a different request clears it.
    #[test]
    fn a_retry_of_the_failed_request_while_loading_stays_failed() {
        // Actor "alex" is on screen; Actor is cleared and the unfiltered request fails.
        let mut failed = settled(request(0, "alex", ""), 12, 12);
        failed.current = request(0, "", "");
        failed.has_error = true;
        failed.failed = Some(request(0, "", ""));
        assert!(failed.reload_failed());
        assert!(failed.tiles_dashed());
        // The 30s poll (or Retry) re-sends that same request: still failed, no flicker back to alex's counts.
        let retrying = AuditPanelState {
            loading: true,
            ..failed.clone()
        };
        assert!(retrying.reload_failed());
        assert!(retrying.tiles_dashed());
        assert_eq!(
            audit_empty_state_keys(&retrying),
            ("Audit.emptyErrorTitle", "Audit.emptyErrorHint")
        );
        // A different request (Actor typed again, another page) is pending, not failed.
        for other in [request(0, "bo", ""), request(1, "", "")] {
            let asked = AuditPanelState {
                loading: true,
                current: other,
                ..failed.clone()
            };
            assert!(!asked.reload_failed());
            assert!(!asked.tiles_dashed());
        }
        // The retry succeeds: its response is on screen and nothing is failed.
        let landed = settled(request(0, "", ""), 1284, 200);
        assert!(!landed.reload_failed());
        assert!(!landed.tiles_dashed());
    }
}
