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
    fn kpi_counts_group_operator_ai_and_system_audit_entries() {
        let rows = vec![
            json!({"action": "action_approve"}),
            json!({"action": "action_reject"}),
            json!({"action": "action_approve_failed"}),
            json!({"action": "ai_action_proposed"}),
            json!({"action": "service_restart"}),
            json!({"action": "user_role_change"}),
            json!({"action": "system_update"}),
        ];
        let kpis = audit_kpi_counts(42, &rows);
        assert_eq!(kpis.total, 42);
        assert_eq!(kpis.operator_approvals, 1);
        assert_eq!(kpis.ai_proposed, 1);
        assert_eq!(kpis.system_and_auth, 3);
    }

    #[test]
    fn severity_tone_highlights_only_warning_and_critical_events() {
        assert_eq!(audit_severity_tone("warning"), "warn");
        assert_eq!(audit_severity_tone(" WARNING "), "warn");
        assert_eq!(audit_severity_tone("critical"), "bad");
        assert_eq!(audit_severity_tone("error"), "bad");
        assert_eq!(audit_severity_tone("info"), "");
        assert_eq!(audit_severity_tone(""), "");
        assert_eq!(audit_severity_tone("unrecorded"), "");
    }

    #[test]
    fn hidden_filter_counter_ignores_whitespace_and_counts_active_fields() {
        assert_eq!(count_active_hidden_filters("", "  ", "", ""), 0);
        assert_eq!(count_active_hidden_filters("alex", "", "", ""), 1);
        assert_eq!(
            count_active_hidden_filters("alex", "service_restart", "2026-12-01T00:00", ""),
            3
        );
        assert_eq!(
            count_active_hidden_filters(
                "alex",
                "service_restart",
                "2026-12-01T00:00",
                "2026-12-03T00:00"
            ),
            4
        );
    }

    #[test]
    fn audit_timestamp_cells_drop_the_time_only_for_prior_years() {
        use af_web_core::format::{format_timestamp, EMPTY_VALUE};
        let raw = "2025-12-28T22:47:00Z";
        let full = format_timestamp(raw, "en").expect("timestamp");

        // Current year: cell and title are today's shared format, unchanged.
        assert_eq!(
            audit_timestamp_cell(raw, "en", Some(2025)),
            (full.clone(), full.clone())
        );
        // SQLite-style timestamps behave the same.
        let sqlite = "2025-12-28 22:47:00";
        assert_eq!(
            audit_timestamp_cell(sqlite, "de", Some(2025)).0,
            format_timestamp(sqlite, "de").expect("timestamp")
        );

        // Prior year: the cell shows the date with its year and no time; the
        // title keeps the full timestamp.
        let (display, title) = audit_timestamp_cell(raw, "en", Some(2026));
        assert_eq!(display, "2025-12-28");
        assert!(
            display.contains("2025") && !display.contains(':'),
            "{display}"
        );
        assert_eq!(title, full);
        assert_ne!(display, title);
        // The grid shows the display text as is: it is not re-read as a timestamp.
        assert!(!af_web_core::format::looks_like_timestamp(&display));
        let row = json!({ AUDIT_TIME_DISPLAY_KEY: display, AUDIT_TIME_TITLE_KEY: title });
        let column = &audit_columns()[0];
        assert_eq!(
            af_web_ui::grid::cell_display(&row, column, "en"),
            "2025-12-28"
        );
        assert_eq!(af_web_ui::grid::cell_title(&row, column), full);

        // Unknown current year falls back to the unchanged full form.
        assert_eq!(audit_timestamp_cell(raw, "en", None).0, full);

        // Empty or invalid values pass through as before; empty still renders the mark.
        assert_eq!(
            audit_timestamp_cell("", "en", Some(2026)),
            (String::new(), String::new())
        );
        assert_eq!(
            audit_timestamp_cell("not a time", "en", Some(2026)),
            ("not a time".to_string(), "not a time".to_string())
        );
        let empty_row =
            json!({ "created_at": "", AUDIT_TIME_DISPLAY_KEY: "", AUDIT_TIME_TITLE_KEY: "" });
        assert_eq!(af_web_ui::grid::cell_display(&empty_row, column, "en"), "");
        assert_eq!(af_web_ui::grid::cell_title(&empty_row, column), "");
        assert_eq!(EMPTY_VALUE, "—");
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

    #[test]
    fn sorted_categories_deduplicates_and_drops_blanks() {
        let rows = vec![
            json!({"target_type": "service"}),
            json!({"target_type": ""}),
            json!({"target_type": "auth"}),
            json!({"target_type": "service"}),
            json!({"target_type": "cluster"}),
        ];
        assert_eq!(sorted_categories(&rows), vec!["auth", "cluster", "service"]);
    }

    #[test]
    fn selected_event_id_tracks_open_drawer_and_synthetic_fields_are_stripped() {
        let mut row = json!({
            "id": 1280,
            "action": "service_restarted",
            "action_label": "Service restarted",
            "action_title": "Service restarted",
            "target_type_label": "Service",
            "severity_label": "Info",
            "severity_tone": "",
            "severity_tone_label": "",
            "created_at_display": "Dec 28, 2025",
            "created_at_title": "Dec 28, 2025, 10:47 PM",
            "action_search_label": "Service restarted",
            "target_type_search_label": "Service"
        });
        assert_eq!(selected_event_id(false, &row), None);
        assert_eq!(selected_event_id(true, &row), Some("1280".to_string()));
        assert_eq!(selected_event_id(true, &Value::Null), None);

        strip_synthetic_fields(&mut row);
        assert_eq!(row, json!({"id": 1280, "action": "service_restarted"}));
    }

    #[test]
    fn severity_tone_label_key_maps_only_warn_and_critical_tones() {
        assert_eq!(audit_severity_tone_label_key("warning"), Some("Warning"));
        assert_eq!(audit_severity_tone_label_key(" WARN "), Some("Warning"));
        assert_eq!(audit_severity_tone_label_key("critical"), Some("Critical"));
        assert_eq!(audit_severity_tone_label_key("error"), Some("Critical"));
        assert_eq!(audit_severity_tone_label_key("info"), None);
        assert_eq!(audit_severity_tone_label_key(""), None);
        assert_eq!(audit_severity_tone_label_key("unrecorded"), None);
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

    #[test]
    fn request_keys_ignore_blank_filters_like_the_query_string() {
        assert_eq!(request(0, " ", "\t"), request(0, "", ""));
        assert!(!request(3, "  ", "").server_filtered());
        assert!(request(0, "zz", "").server_filtered());
        assert!(request(0, "", "login").server_filtered());
        assert_ne!(request(0, "zz", ""), request(0, "", ""));
        assert_ne!(request(1, "", ""), request(0, "", ""));
    }

    #[test]
    fn empty_state_keys_distinguish_error_filtered_and_empty_pages() {
        let failed = AuditPanelState {
            load_failed_empty: true,
            has_error: true,
            ..Default::default()
        };
        assert_eq!(
            audit_empty_state_keys(&failed),
            ("Audit.emptyErrorTitle", "Audit.emptyErrorHint")
        );
        // The client-side filters hide every row of the only page.
        let mut narrowed = settled(request(0, "", ""), 32, 32);
        narrowed.client_filters = true;
        assert_eq!(
            audit_empty_state_keys(&narrowed),
            ("No matching events", "Audit.emptyFilterHint")
        );
        // With a next page and a search, the hint says the search only covers this page (F8).
        let mut paged = settled(request(0, "", ""), 1284, 200);
        paged.client_filters = true;
        paged.searching = true;
        assert_eq!(
            audit_empty_state_keys(&paged),
            ("No matching events", "Audit.emptyPageFilterHint")
        );
        let mut last_page = settled(request(6, "", ""), 1284, 84);
        last_page.client_filters = true;
        assert_eq!(
            audit_empty_state_keys(&last_page),
            ("No matching events", "Audit.emptyFilterHint")
        );
        assert_eq!(
            audit_empty_state_keys(&settled(request(0, "zz", ""), 0, 0)),
            ("No matching events", "Audit.emptyFilterHint")
        );
        assert_eq!(
            audit_empty_state_keys(&settled(request(0, "", ""), 0, 0)),
            ("Grid.noRows", "Audit.emptyHint")
        );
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

    #[test]
    fn a_failed_poll_of_the_request_on_screen_is_not_a_failed_reload() {
        let mut polled = settled(request(0, "zz", ""), 0, 0);
        polled.has_error = true;
        assert!(!polled.reload_failed());
        assert!(audit_show_controls(&polled));
        assert_eq!(
            audit_empty_state_keys(&polled),
            ("No matching events", "Audit.emptyFilterHint")
        );
    }

    #[test]
    fn grid_rows_keep_the_last_rows_while_nothing_matches() {
        let first = vec![json!({"id": 1}), json!({"id": 2})];
        assert_eq!(audit_grid_rows(None, Vec::new(), true), Vec::<Value>::new());
        assert_eq!(audit_grid_rows(None, first.clone(), true), first);
        assert_eq!(audit_grid_rows(Some(&first), Vec::new(), true), first);
        let next = vec![json!({"id": 3})];
        assert_eq!(audit_grid_rows(Some(&first), next.clone(), true), next);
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

    #[test]
    fn forbidden_copy_is_only_for_a_reachable_peer_without_the_read_grant() {
        assert!(should_use_audit_forbidden_copy(
            Some(ActivePeerHealth::Healthy),
            false
        ));
        assert!(should_use_audit_forbidden_copy(
            Some(ActivePeerHealth::Limited),
            false
        ));
        assert!(!should_use_audit_forbidden_copy(
            Some(ActivePeerHealth::Healthy),
            true
        ));
        assert!(!should_use_audit_forbidden_copy(None, false));
    }

    /// B4.6: a Category, Severity or time filter that hides the page says "clear the filters", not the search.
    #[test]
    fn no_match_hint_mentions_the_search_only_when_the_search_box_has_text() {
        let mut category_only = settled(request(0, "", ""), 1284, 200);
        category_only.client_filters = true;
        assert_eq!(
            audit_empty_state_keys(&category_only),
            ("No matching events", "Audit.emptyPageFiltersHint")
        );
        let searched = AuditPanelState {
            searching: true,
            ..category_only.clone()
        };
        assert_eq!(
            audit_empty_state_keys(&searched),
            ("No matching events", "Audit.emptyPageFilterHint")
        );
        // No next page: neither hint mentions it.
        for searching in [false, true] {
            let mut last_page = settled(request(6, "", ""), 1284, 84);
            last_page.client_filters = true;
            last_page.searching = searching;
            assert_eq!(
                audit_empty_state_keys(&last_page),
                ("No matching events", "Audit.emptyFilterHint")
            );
        }
    }

    /// B4.6: a reload still in flight after a failed poll is not a failed reload.
    #[test]
    fn a_pending_reload_after_a_failed_poll_is_not_a_failed_reload() {
        // Actor "zz" is on screen; a poll of it failed and left an error; then Actor is cleared.
        let mut pending = settled(request(0, "zz", ""), 0, 0);
        pending.has_error = true;
        pending.current = request(0, "", "");
        pending.loading = true;
        assert!(!pending.reload_failed());
        assert!(audit_show_controls(&pending));
        assert_eq!(
            audit_empty_state_keys(&pending),
            ("No matching events", "Audit.emptyFilterHint")
        );
        // Once the unfiltered request has failed, the failure shows.
        let failed = AuditPanelState {
            loading: false,
            ..pending
        };
        assert!(failed.reload_failed());
        assert_eq!(
            audit_empty_state_keys(&failed),
            ("Audit.emptyErrorTitle", "Audit.emptyErrorHint")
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

    /// D39: the tiles dash with the head count and pager, and only then.
    #[test]
    fn tiles_dash_after_a_failed_first_load_or_reload_only() {
        let first_load_failed = AuditPanelState {
            load_failed_empty: true,
            has_error: true,
            failed: Some(request(0, "", "")),
            ..Default::default()
        };
        assert!(first_load_failed.tiles_dashed());
        // A failed poll of the request on screen keeps its (still current) counts.
        let mut polled = settled(request(0, "", ""), 1284, 200);
        polled.has_error = true;
        polled.failed = Some(request(0, "", ""));
        assert!(!polled.tiles_dashed());
        polled.loading = true;
        assert!(!polled.tiles_dashed());
        assert!(!settled(request(0, "alex", ""), 12, 12).tiles_dashed());
    }

    fn categories(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    /// D31: the applied category always stays in the option list, in sorted position.
    #[test]
    fn category_options_always_keep_the_applied_category() {
        // Nothing applied: the page's categories only.
        assert_eq!(
            audit_category_options(&categories(&["quota", "service"]), ""),
            categories(&["quota", "service"])
        );
        // A poll brings an earlier-sorting category: "service" stays, and stays keyed by its value.
        let polled = audit_category_options(&categories(&["auth", "quota", "service"]), "service");
        assert_eq!(polled, categories(&["auth", "quota", "service"]));
        // A cleared non-matching Actor leaves a page without the applied category, or no rows at all.
        assert_eq!(
            audit_category_options(&categories(&["auth", "user"]), "service"),
            categories(&["auth", "service", "user"])
        );
        assert_eq!(
            audit_category_options(&[], "service"),
            categories(&["service"])
        );
        // Exactly one option per value, so the keyed list never holds a duplicate key.
        let options = audit_category_options(&categories(&["service"]), "service");
        assert_eq!(options, categories(&["service"]));
    }

    /// #23: Category options sort by displayed label per locale while keeping internal keys as option values.
    #[test]
    fn category_options_sort_by_localized_display_label() {
        let label_for = |locale: &str| {
            let locale = locale.to_owned();
            move |raw: &str| {
                af_web_core::format::humanize_identifier(&af_web_core::i18n::translate(
                    &locale, raw,
                ))
            }
        };
        let input = categories(&["auth", "pending_action", "service", "streaming_server"]);
        assert_eq!(
            audit_category_options_sorted(&input, "", "en", label_for("en")),
            categories(&["pending_action", "auth", "streaming_server", "service"])
        );
        assert_eq!(
            audit_category_options_sorted(&input, "", "de", label_for("de")),
            categories(&["auth", "streaming_server", "service", "pending_action"])
        );
        // Applied category absent from the page still lands in its displayed-label position.
        assert_eq!(
            audit_category_options_sorted(
                &categories(&["auth", "service"]),
                "streaming_server",
                "en",
                label_for("en"),
            ),
            categories(&["auth", "streaming_server", "service"])
        );
    }

    /// D31: the rows (and so both exports) follow the same Category and Severity the selects show.
    #[test]
    fn rows_match_the_applied_category_and_severity() {
        let rows = [
            json!({"id": 1, "target_type": "service", "severity": "warning"}),
            json!({"id": 2, "target_type": "quota", "severity": "info"}),
            json!({"id": 3, "target_type": "service", "severity": null}),
            json!({"id": 4, "target_type": "auth", "severity": "critical"}),
        ];
        let ids = |category: &str, severity: &str| {
            rows.iter()
                .filter(|row| audit_row_matches_selects(row, category, severity))
                .map(|row| row["id"].as_i64().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("", ""), vec![1, 2, 3, 4]);
        assert_eq!(ids("service", ""), vec![1, 3]);
        assert_eq!(ids("service", "unrecorded"), vec![3]);
        assert_eq!(ids("", "critical"), vec![4]);
        assert_eq!(ids("quota", "warning"), Vec::<i64>::new());
    }

    /// D32 / D37: the line under Action is built from Target and Detail as separate parts (the grid drops a
    /// blank part and its separator), and D38: the Timestamp carries the actor as its phone line. Neither adds a
    /// synthetic row key, so the drawer payload and the exports are unchanged.
    #[test]
    fn action_and_timestamp_lines_come_from_the_row_fields() {
        let columns = audit_columns();
        let action = &columns[2];
        assert_eq!(
            action.sub_parts,
            Some(("target_id".to_owned(), "detail".to_owned()))
        );
        assert_eq!(action.sub_key, None);
        let row = json!({"target_id": "jellyfin", "detail": "Restarted by operator"});
        assert_eq!(
            af_web_ui::grid::cell_sub(&row, action, "en").as_deref(),
            Some("jellyfin · Restarted by operator")
        );
        let target_only = json!({"target_id": " 42 ", "detail": ""});
        assert_eq!(
            af_web_ui::grid::cell_sub(&target_only, action, "en").as_deref(),
            Some("42")
        );
        assert_eq!(
            af_web_ui::grid::cell_sub(&json!({"detail": "\t"}), action, "en"),
            None
        );
        let timestamp = &columns[0];
        assert_eq!(timestamp.sub_key.as_deref(), Some("username"));
        assert_eq!(
            af_web_ui::grid::cell_sub(&json!({"username": "alex"}), timestamp, "en").as_deref(),
            Some("alex")
        );
        let mut synthetic = json!({"id": 1, "action_label": "x", "severity_tone": "warn"});
        strip_synthetic_fields(&mut synthetic);
        assert_eq!(synthetic, json!({"id": 1}));
    }

    /// B4.3 (r11): the count nouns of round 9's retired `Audit.eventCount` ("{count} events"), one per locale: the
    /// noun the panel head must not repeat after "Events".
    const AUDIT_R9_COUNT_NOUNS: [(&str, &str); 6] = [
        ("en", "events"),
        ("de", "Ereignisse"),
        ("fr", "événements"),
        ("es", "eventos"),
        ("dk", "hændelser"),
        ("zh", "条事件"),
    ];

    /// D52: the panel head reads "Events · 1,284 total" (one key, the locale's count formatting), not
    /// "Events · 1,284 events".
    #[test]
    fn panel_head_count_reads_total_without_repeating_events() {
        use af_web_core::i18n::{translate, translate_with, LOCALES};
        let shown = |locale: &str, total: u64| {
            translate_with(
                locale,
                AUDIT_EVENT_TOTAL_KEY,
                &[(
                    "count",
                    &crate::tabs::l10n::format_count_for_locale(total, locale),
                )],
            )
        };
        for locale in LOCALES {
            let template = translate(locale, AUDIT_EVENT_TOTAL_KEY);
            assert_ne!(
                template, AUDIT_EVENT_TOTAL_KEY,
                "{locale}: no catalog entry"
            );
            assert!(template.contains("{count}"), "{locale}: {template}");
            let (_, events) = AUDIT_R9_COUNT_NOUNS
                .iter()
                .find(|(noun_locale, _)| *noun_locale == locale)
                .expect("a count noun for every locale");
            assert!(
                !template.to_lowercase().contains(&events.to_lowercase()),
                "{locale}: \"{template}\" repeats the noun"
            );
            let grouped = crate::tabs::l10n::format_count_for_locale(1284, locale);
            assert!(shown(locale, 1284).contains(&grouped), "{locale}");
        }
        assert_eq!(shown("en", 1284), "1,284 total");
        assert_eq!(shown("en", 1), "1 total");
        let src = include_str!("audit.rs");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").expect("test module")];
        assert!(!production.contains("Audit.eventCount"));
        assert_eq!(production.matches("AUDIT_EVENT_TOTAL_KEY,").count(), 1);
    }

    #[test]
    fn show_controls_hides_toolbar_and_pager_on_loading_error_and_unfiltered_empty() {
        let loading = AuditPanelState {
            initial_loading: true,
            ..Default::default()
        };
        assert!(!audit_show_controls(&loading));
        let failed = AuditPanelState {
            load_failed_empty: true,
            has_error: true,
            current: request(1, "zz", ""),
            client_filters: true,
            ..Default::default()
        };
        assert!(!audit_show_controls(&failed));
        assert!(!audit_show_controls(&settled(request(0, "", ""), 0, 0)));
        let mut searched = settled(request(0, "", ""), 0, 0);
        searched.client_filters = true;
        assert!(audit_show_controls(&searched));
        assert!(audit_show_controls(&settled(request(1, "", ""), 0, 0)));
        assert!(audit_show_controls(&settled(request(0, "", ""), 3, 3)));
    }

    fn boundary(rows: f64) -> f64 {
        36.0 + rows * 44.0
    }

    #[test]
    fn grid_fill_max_keeps_the_five_row_floor_and_whole_pixels() {
        // 36 + 5 x 44 = 256: the floor, also when there is no room at all.
        assert_eq!(audit_grid_fill_max(-40.0, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(0.0, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(f64::NAN, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(f64::INFINITY, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(257.9, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(299.9, 36.0), 256.0);
        assert_eq!(audit_grid_fill_max(300.0, 36.0), 300.0);
        // No measured header yet: the 36px default.
        assert_eq!(audit_grid_fill_max(500.0, 0.0), boundary(10.0));
        assert_eq!(audit_grid_fill_max(500.0, f64::NAN), boundary(10.0));
    }

    /// D40: the scroll port ends on a row boundary: a room on a boundary is kept whole.
    #[test]
    fn grid_fill_max_keeps_a_row_boundary() {
        for rows in 5..30 {
            let rows = f64::from(rows);
            assert_eq!(audit_grid_fill_max(boundary(rows), 36.0), boundary(rows));
            assert_eq!(
                audit_grid_fill_max(boundary(rows) + 0.7, 36.0),
                boundary(rows)
            );
        }
    }

    /// D40 replaces D36's padding zone: any end inside a row (a sliver, a glyph cut, or the bottom padding the
    /// round-7 rule kept) shrinks to the boundary above, whatever the rows hold.
    #[test]
    fn grid_fill_max_shrinks_every_end_inside_a_row_to_the_boundary() {
        for into in [
            0.5, 1.0, 2.0, 12.0, 30.0, 31.0, 32.0, 38.0, 39.5, 41.0, 43.0, 43.99,
        ] {
            assert_eq!(
                audit_grid_fill_max(boundary(10.0) + into, 36.0),
                boundary(10.0),
                "{into}px into a row"
            );
        }
        // A header that isn't 36px moves the boundaries with it.
        assert_eq!(
            audit_grid_fill_max(40.0 + 8.0 * 44.0 + 12.0, 40.0),
            40.0 + 8.0 * 44.0
        );
        assert_eq!(
            audit_grid_fill_max(40.0 + 8.0 * 44.0 + 35.0, 40.0),
            40.0 + 8.0 * 44.0
        );
        assert_eq!(
            audit_grid_fill_max(40.0 + 8.0 * 44.0, 40.0),
            40.0 + 8.0 * 44.0
        );
    }

    /// D40: boundary only, shrink only (never a page scroll) and by less than one row (band < gutter + 44).
    #[test]
    fn grid_fill_max_never_grows_and_gives_up_less_than_a_row() {
        for head in [36.0, 37.0, 40.0] {
            let floor = head + 5.0 * 44.0;
            let mut room = floor;
            while room < 1400.0 {
                let cap = audit_grid_fill_max(room, head);
                assert!(cap <= room.floor(), "{room}: {cap}");
                assert!(room - cap < 44.0, "{room}: {cap}");
                assert_eq!((cap - head).rem_euclid(44.0), 0.0, "{room}: {cap}");
                assert_eq!(cap.fract(), 0.0);
                room += 0.25;
            }
        }
    }

    /// D40: no row metric is left in the cap or anywhere in the page (no text measurement, no keyboard settle).
    /// D50: every action the backend can record (109): 72 literal actions plus the values of 13 pinned dynamic
    /// sites (`AUDIT_DYNAMIC_SITES`). Source: the action argument of every production call in backend-rs that
    /// writes an audit row (`AUDIT_RECORD_CALLS`), reading each file in full and skipping only `#[cfg(test)]`
    /// items. `known_actions_match_the_backend` re-derives it, so a new or renamed action, or a new non-literal
    /// action, fails until it is listed here (and measured below).
    const AUDIT_KNOWN_ACTIONS: [&str; 109] = [
        "2fa_recovery_regenerate",
        "account_storage_cleanup_mount_skipped",
        "action_approve",
        "action_approve_failed",
        "action_reject",
        "ai_action_proposed",
        "backup_delete",
        "backup_download",
        "blueprint_sync",
        "google_oauth_delete",
        "google_oauth_update",
        "network_network_service",
        "network_tailscale_connect",
        "network_tailscale_disconnect",
        "network_tailscale_logout",
        "network_tailscale_set_routes",
        "network_tailscale_settings",
        "network_wg_add_peer",
        "network_wg_keygen",
        "network_wg_remove_peer",
        "network_wg_update_peer",
        "oidc_client_create",
        "oidc_client_delete",
        "oidc_client_rotate_secret",
        "oidc_client_update",
        "oidc_device_approve",
        "oidc_device_deny",
        "outline_access_key_create",
        "outline_access_key_limit",
        "outline_access_key_rename",
        "outline_access_key_reveal",
        "outline_access_key_revoke",
        "outline_manager_config_reveal",
        "package_install",
        "package_purge",
        "package_reinstall",
        "package_remove",
        "package_update",
        "password_update",
        "peer_endpoint_updated",
        "peer_export_created",
        "peer_export_deleted",
        "peer_grant_offer_received",
        "peer_grant_offer_sent",
        "peer_grant_received",
        "peer_grant_revoked",
        "peer_grant_revoked_by_remote",
        "peer_grant_updated",
        "peer_link_activated",
        "peer_link_revoked",
        "peer_link_revoked_by_remote",
        "peer_listener_denied",
        "peer_management_allowed",
        "peer_management_denied",
        "peer_mount_created",
        "peer_mount_deleted",
        "peer_mount_recovered",
        "peer_mount_stopped",
        "peer_pairing_cancelled",
        "peer_pairing_confirmed",
        "peer_pairing_denied",
        "peer_pairing_requested",
        "peer_pairing_started",
        "peer_pairing_window_closed",
        "peer_pairing_window_opened",
        "peer_transcode_denied",
        "peer_transcode_disabled",
        "peer_transcode_enabled",
        "peer_transcode_job_failed",
        "peer_transcode_job_finished",
        "peer_transcode_job_revoked",
        "peer_transcode_job_started",
        "peer_transcode_mounts_removed",
        "peer_transcode_mounts_synced",
        "peer_transcode_parity_tested",
        "peer_transcode_policy_updated",
        "peer_transcode_worker_service_disabled",
        "peer_transcode_worker_service_enabled",
        "peer_transcode_worker_updated",
        "plex_peer_mount_safety_applied",
        "plugin_disable",
        "plugin_enable",
        "plugin_restart",
        "plugin_revoke_tokens",
        "plugin_start",
        "plugin_stop",
        "plugin_token_mint",
        "service_restart",
        "service_start",
        "service_stop",
        "streaming.import.events",
        "streaming.policy.update",
        "streaming.reconciliation.apply",
        "streaming.user_link.delete",
        "streaming.user_link.upsert",
        "streaming_demo_clear",
        "streaming_demo_seed",
        "streaming_history_sync",
        "streaming_server_update",
        "streaming_session_message",
        "streaming_session_pause",
        "streaming_session_resume",
        "streaming_session_stop",
        "streaming_task_start",
        "streaming_task_stop",
        "system_deployment",
        "totp_disable",
        "user_delete",
        "user_role_change",
    ];

    /// D46: catalog-key actions the specs use as audit actions (`wasm.one-surface.spec.ts` D19, German
    /// "Festplattennutzung abgeglichen"). Not sent by the backend, but they must keep fitting.
    const AUDIT_SPEC_ACTIONS: [&str; 1] = ["Disk usage reconciled"];

    /// D46 / D50: rendered text width (px, 13px Inter, the wider of Chromium and Firefox) of every label the
    /// known actions render in any of the six locales (D48 / D50 short catalog labels included), measured across
    /// all locales and engines on a warning-toned row per action.
    const AUDIT_ACTION_TEXT_PX: [(&str, u32); 155] = [
        ("Festplattennutzung abgeglichen", 199),
        ("Transcode-Mounts abgeglichen", 198),
        ("Utilisation du disque réconciliée", 198),
        ("Transcode-Richtlinie aktualisiert", 197),
        ("Règle de transcodage modifiée", 194),
        ("Nœud de transcodage modifié", 190),
        ("Montajes de pares protegidos", 187),
        ("Oprydning sprang mount over", 187),
        ("Outline manager config reveal", 187),
        ("Peer grant revoked by remote", 187),
        ("Política de reparto actualizada", 186),
        ("Transcode-Worker aktualisiert", 185),
        ("Montage ignoré au nettoyage", 184),
        ("streaming.reconciliation.apply", 184),
        ("Transcodificador desactivado", 183),
        ("Transkoder-worker opdateret", 183),
        ("Transcode-Worker deaktiviert", 183),
        ("La limpieza omitió un montaje", 182),
        ("Nœud de transcodage arrêté", 181),
        ("Peer pairing window opened", 180),
        ("Nœud de transcodage activé", 180),
        ("Network tailscale disconnect", 178),
        ("Transcodificador actualizado", 178),
        ("Peer link revoked by remote", 176),
        ("Peer transcode parity tested", 176),
        ("Transkoder-politik opdateret", 175),
        ("Peer-Mount-Schutz aktiviert", 174),
        ("Peer-mount-sikring anvendt", 174),
        ("Streaming session message", 174),
        ("Transcode mounts removed", 174),
        ("Network tailscale set routes", 173),
        ("Peer pairing window closed", 173),
        ("Peer transcode job revoked", 173),
        ("Transkoder-worker slået fra", 173),
        ("Peer transcode job finished", 172),
        ("Transcode-Mounts entfernt", 172),
        ("Transkoder-mounts afstemt", 171),
        ("Transcode worker disabled", 169),
        ("Outline access key rename", 168),
        ("Transcode worker updated", 168),
        ("Transcode-Worker aktiviert", 168),
        ("Transcode worker enabled", 167),
        ("Transkoder-mounts fjernet", 166),
        ("Transkoder-worker slået til", 166),
        ("Peer management allowed", 165),
        ("Peer transcode job started", 165),
        ("Streaming session resume", 165),
        ("Outline access key revoke", 164),
        ("Transcode mounts synced", 164),
        ("streaming.user_link.upsert", 164),
        ("Peer mount safety applied", 163),
        ("streaming.user_link.delete", 163),
        ("Montages pairs sécurisés", 160),
        ("Network tailscale connect", 160),
        ("Network wg remove peer", 160),
        ("Outline access key create", 160),
        ("Peer management denied", 160),
        ("Transcode policy updated", 160),
        ("Transcodificador activado", 160),
        ("Cleanup skipped a mount", 159),
        ("Network tailscale settings", 159),
        ("Outline access key reveal", 159),
        ("Network network service", 157),
        ("Peer grant offer received", 157),
        ("Network wg update peer", 156),
        ("Peer transcode job failed", 156),
        ("Streaming session pause", 156),
        ("Streaming server update", 153),
        ("2fa recovery regenerate", 152),
        ("OIDC client rotate secret", 152),
        ("Peer transcode disabled", 151),
        ("Uso del disco conciliado", 151),
        ("streaming.import.events", 150),
        ("Montages synchronisés", 149),
        ("Network tailscale logout", 149),
        ("Peer transcode enabled", 149),
        ("Montajes sincronizados", 147),
        ("streaming.policy.update", 147),
        ("Outline access key limit", 145),
        ("Streaming session stop", 145),
        ("Peer endpoint updated", 143),
        ("Peer pairing requested", 143),
        ("Peer pairing confirmed", 142),
        ("Peer transcode denied", 142),
        ("Streaming history sync", 141),
        ("Peer mount recovered", 140),
        ("Peer pairing cancelled", 138),
        ("Disk usage reconciled", 137),
        ("Network wg add peer", 136),
        ("Streaming demo seed", 136),
        ("Streaming demo clear", 135),
        ("Mount übersprungen", 133),
        ("Action approve failed", 132),
        ("OIDC device approve", 132),
        ("Plugin revoke tokens", 131),
        ("Peer grant offer sent", 130),
        ("Google oauth update", 130),
        ("Montajes eliminados", 127),
        ("Peer mount stopped", 127),
        ("Google oauth delete", 126),
        ("Network wg keygen", 126),
        ("Peer listener denied", 126),
        ("Peer export created", 124),
        ("Peer export deleted", 124),
        ("Peer grant received", 123),
        ("Peer mount created", 123),
        ("Peer mount deleted", 123),
        ("Streaming task start", 123),
        ("Peer pairing denied", 122),
        ("Peer pairing started", 122),
        ("Streaming task stop", 122),
        ("System deployment", 122),
        ("Peer grant revoked", 120),
        ("Peer grant updated", 120),
        ("AI action proposed", 117),
        ("已应用对等挂载保护", 117),
        ("已更新转码工作节点", 117),
        ("清理时跳过了挂载点", 117),
        ("已启用转码工作节点", 117),
        ("已停用转码工作节点", 117),
        ("OIDC client update", 116),
        ("Peer link activated", 113),
        ("OIDC client create", 112),
        ("OIDC client delete", 112),
        ("OIDC device deny", 112),
        ("Backup download", 111),
        ("Peer link revoked", 109),
        ("Password update", 108),
        ("User role change", 108),
        ("Plugin token mint", 107),
        ("Montages retirés", 106),
        ("Diskbrug afstemt", 105),
        ("Package reinstall", 105),
        ("协调磁盘使用情况", 104),
        ("Package remove", 103),
        ("Package update", 99),
        ("Action approve", 94),
        ("Package purge", 93),
        ("Package install", 92),
        ("已同步转码挂载", 91),
        ("已更新转码策略", 91),
        ("已移除转码挂载", 91),
        ("Service restart", 90),
        ("Backup delete", 89),
        ("Blueprint sync", 89),
        ("Plugin disable", 86),
        ("Plugin enable", 84),
        ("Plugin restart", 82),
        ("TOTP disable", 82),
        ("Action reject", 78),
        ("Service start", 78),
        ("Service stop", 77),
        ("User delete", 73),
        ("Plugin start", 69),
        ("Plugin stop", 69),
    ];

    /// D48 / D50: the known actions with a short catalog label (in all six locales), the English one, and the
    /// measured text width of the humanized key it replaces.
    const AUDIT_SHORT_ACTION_LABELS: [(&str, &str, u32); 8] = [
        (
            "account_storage_cleanup_mount_skipped",
            "Cleanup skipped a mount",
            251,
        ),
        (
            "peer_transcode_mounts_removed",
            "Transcode mounts removed",
            204,
        ),
        (
            "peer_transcode_mounts_synced",
            "Transcode mounts synced",
            194,
        ),
        (
            "peer_transcode_policy_updated",
            "Transcode policy updated",
            190,
        ),
        (
            "peer_transcode_worker_service_disabled",
            "Transcode worker disabled",
            248,
        ),
        (
            "peer_transcode_worker_service_enabled",
            "Transcode worker enabled",
            246,
        ),
        (
            "peer_transcode_worker_updated",
            "Transcode worker updated",
            198,
        ),
        (
            "plex_peer_mount_safety_applied",
            "Peer mount safety applied",
            193,
        ),
    ];

    /// The toned dot (7px) and its gap (7px), and D46's 3px of slack.
    const AUDIT_ACTION_DOT_AND_GAP_PX: u32 = 14;
    const AUDIT_ACTION_SLACK_PX: u32 = 3;

    fn rendered_action_label(locale: &str, action: &str) -> String {
        af_web_core::format::humanize_identifier(&af_web_core::i18n::translate(locale, action))
    }

    /// `(css lang, budget px)` for each `--af-au-action-label` declaration in the Audit section of input.css.
    fn css_action_label_budgets() -> Vec<(String, u32)> {
        let css = include_str!("../../../../styles/input.css");
        let start = css
            .find("/* === Admin v2: audit (B4) === */")
            .expect("audit section");
        let end = css
            .find("/* === end Admin v2: audit (B4) === */")
            .expect("audit section end");
        let section = &css[start..end];
        let mut out = Vec::new();
        for (at, _) in section.match_indices("--af-au-action-label:") {
            let open = section[..at].rfind('{').expect("rule");
            let selector_start = section[..open].rfind(['}', '/']).map_or(0, |i| i + 1);
            let selector = &section[selector_start..open];
            let value = section[at + "--af-au-action-label:".len()..]
                .split(';')
                .next()
                .expect("value")
                .trim();
            let px: u32 = value
                .strip_suffix("px")
                .expect("px")
                .parse()
                .expect("number");
            for (lang_at, _) in selector.match_indices(":lang(") {
                let rest = &selector[lang_at + ":lang(".len()..];
                out.push((rest[..rest.find(')').expect("lang end")].to_string(), px));
            }
        }
        out
    }

    /// D46: Action is as wide as the longest known label in the page's language (dot + gap + text + 3px), never
    /// narrower, and never wider than round 6 (so D19's Detail floor holds). Adding a known action or a
    /// translation without measuring it, or with a label too wide for its language's budget, fails here.
    #[test]
    fn known_action_labels_fit_the_action_column() {
        let widths: std::collections::HashMap<&str, u32> =
            AUDIT_ACTION_TEXT_PX.into_iter().collect();
        let budgets = css_action_label_budgets();
        for locale in af_web_core::i18n::LOCALES {
            let lang = af_web_core::i18n::bcp47_tag(locale);
            let matching: Vec<u32> = budgets
                .iter()
                .filter(|(css_lang, _)| css_lang == lang)
                .map(|(_, px)| *px)
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "one --af-au-action-label for :lang({lang})"
            );
            let budget = matching[0];
            // Never wider than round 6's narrowest fixed track allows (232px at 8px padding = 216 + 16).
            assert!(
                budget <= 216,
                "{locale}: budget {budget}px is wider than round 6"
            );
            let mut longest = 0;
            for action in AUDIT_KNOWN_ACTIONS.iter().chain(AUDIT_SPEC_ACTIONS.iter()) {
                let label = rendered_action_label(locale, action);
                let Some(text) = widths.get(label.as_str()) else {
                    panic!("{locale}: \"{label}\" ({action}) has no measured width; measure it at 13px Inter in Chromium and Firefox and add it to AUDIT_ACTION_TEXT_PX");
                };
                let need = text + AUDIT_ACTION_DOT_AND_GAP_PX + AUDIT_ACTION_SLACK_PX;
                assert!(
                    need <= budget,
                    "{locale}: \"{label}\" ({action}) needs {need}px, the Action budget is {budget}px"
                );
                longest = longest.max(need);
            }
            assert_eq!(
                budget, longest,
                "{locale}: the budget is the longest known label + 3px"
            );
        }
        // D48 / D50: the actions whose humanized key fits no budget have a short catalog label in every locale
        // (so every known label fits above). The Action tooltip shows the label as displayed; an unknown label
        // that ellipsises keeps its full text there.
        let action = &audit_columns()[2];
        assert_eq!(action.title_key.as_deref(), Some(AUDIT_ACTION_TITLE_KEY));
        for (key, english, humanized_px) in AUDIT_SHORT_ACTION_LABELS {
            assert_eq!(rendered_action_label("en", key), english, "{key}");
            // Only labels that are over the narrowest (en) budget get one.
            assert!(
                humanized_px + AUDIT_ACTION_DOT_AND_GAP_PX + AUDIT_ACTION_SLACK_PX > 204,
                "{key}"
            );
            for locale in af_web_core::i18n::LOCALES {
                let shown = rendered_action_label(locale, key);
                assert_ne!(
                    shown,
                    fmt_label(key),
                    "{locale}: {key} needs a catalog label"
                );
                let row = json!({
                    AUDIT_ACTION_TITLE_KEY: fmt_label(&af_web_core::i18n::translate(locale, key))
                });
                assert_eq!(af_web_ui::cell_title(&row, action), shown, "{locale}");
            }
        }
        // Every other known action shows its humanized key: no short label hides a label that would fit.
        for key in AUDIT_KNOWN_ACTIONS {
            if !AUDIT_SHORT_ACTION_LABELS
                .iter()
                .any(|(short, _, _)| *short == key)
            {
                assert_eq!(rendered_action_label("en", key), fmt_label(key), "{key}");
            }
        }
    }

    /// D50: the index just past the string, raw string or char literal that starts at `at`, if one does (a
    /// lifetime is not a literal).
    fn rust_literal_end(b: &[u8], at: usize) -> Option<usize> {
        let ident = |i: usize| b[i].is_ascii_alphanumeric() || b[i] == b'_';
        match b[at] {
            b'"' => {
                let mut i = at + 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                Some((i + 1).min(b.len()))
            }
            b'r' if (at == 0 || !ident(at - 1))
                || (b[at - 1] == b'b' && (at == 1 || !ident(at - 2))) =>
            {
                let hashes = b[at + 1..].iter().take_while(|&&c| c == b'#').count();
                if b.get(at + 1 + hashes) != Some(&b'"') {
                    return None;
                }
                let mut i = at + 2 + hashes;
                while i < b.len() {
                    if b[i] == b'"'
                        && b[i + 1..]
                            .iter()
                            .take(hashes)
                            .filter(|&&c| c == b'#')
                            .count()
                            == hashes
                    {
                        return Some(i + 1 + hashes);
                    }
                    i += 1;
                }
                Some(b.len())
            }
            b'\'' if at + 2 < b.len() => {
                if b[at + 1] == b'\\' {
                    let close = b[at + 3..].iter().position(|&c| c == b'\'')?;
                    return Some(at + 4 + close);
                }
                let width = match b[at + 1] {
                    c if c < 0x80 => 1,
                    c if c >= 0xF0 => 4,
                    c if c >= 0xE0 => 3,
                    _ => 2,
                };
                (b.get(at + 1 + width) == Some(&b'\'')).then_some(at + 2 + width)
            }
            _ => None,
        }
    }

    /// D50: the source with every comment blanked (lines and byte offsets kept; literals untouched).
    fn rust_blank_comments(source: &str) -> String {
        let mut b = source.as_bytes().to_vec();
        let mut i = 0;
        while i < b.len() {
            if b[i..].starts_with(b"//") {
                while i < b.len() && b[i] != b'\n' {
                    b[i] = b' ';
                    i += 1;
                }
            } else if b[i..].starts_with(b"/*") {
                let mut depth = 0;
                loop {
                    if b[i..].starts_with(b"/*") {
                        depth += 1;
                        b[i] = b' ';
                        b[i + 1] = b' ';
                        i += 2;
                    } else if b[i..].starts_with(b"*/") {
                        depth -= 1;
                        b[i] = b' ';
                        b[i + 1] = b' ';
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else if i >= b.len() {
                        break;
                    } else {
                        if b[i] != b'\n' {
                            b[i] = b' ';
                        }
                        i += 1;
                    }
                }
            } else if let Some(end) = rust_literal_end(&b, i) {
                i = end;
            } else {
                i += 1;
            }
        }
        String::from_utf8(b).expect("blanking keeps UTF-8")
    }

    /// D50: the index just past the bracket group (`(`, `[` or `{`) that opens at `open`.
    fn rust_group_end(b: &[u8], open: usize) -> usize {
        let mut depth = 0usize;
        let mut i = open;
        while i < b.len() {
            if let Some(end) = rust_literal_end(b, i) {
                i = end;
                continue;
            }
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        b.len()
    }

    /// D50: `#[cfg(test)]` or `#[cfg(all(test, …))]` (the attribute's text without `#[` `]`).
    fn is_test_cfg(attribute: &str) -> bool {
        let tight: String = attribute.split_whitespace().collect();
        tight == "cfg(test)"
            || tight
                .strip_prefix("cfg(all(")
                .and_then(|rest| rest.strip_suffix("))"))
                .is_some_and(|inner| inner.split(',').any(|part| part == "test"))
    }

    /// D50: the end of the item, match arm or field that follows a `#[cfg(test)]` at `at` (its other attributes
    /// included): a braced item ends at its closing brace (and a trailing comma); `use`, `const`, `static`,
    /// `type`, `mod x;` and fields end at their `;` or `,`.
    fn rust_item_end(b: &[u8], mut at: usize) -> usize {
        loop {
            while at < b.len() && b[at].is_ascii_whitespace() {
                at += 1;
            }
            if b[at..].starts_with(b"#[") {
                at = rust_group_end(b, at + 1);
            } else {
                break;
            }
        }
        let head = String::from_utf8_lossy(&b[at..(at + 64).min(b.len())]);
        let head = match head.strip_prefix("pub(") {
            Some(rest) => rest[rest.find(')').map_or(0, |close| close + 1)..].trim_start(),
            None => head.strip_prefix("pub ").unwrap_or(&head),
        };
        let ends_at_semicolon = ["use ", "const ", "static ", "type ", "extern ", "let "]
            .iter()
            .any(|keyword| head.starts_with(keyword));
        let mut i = at;
        while i < b.len() {
            if let Some(end) = rust_literal_end(b, i) {
                i = end;
                continue;
            }
            match b[i] {
                b'(' | b'[' => i = rust_group_end(b, i),
                b'{' => {
                    i = rust_group_end(b, i);
                    if !ends_at_semicolon {
                        let rest = &b[i..];
                        let spaces = rest.iter().take_while(|c| c.is_ascii_whitespace()).count();
                        return if rest.get(spaces) == Some(&b',') {
                            i + spaces + 1
                        } else {
                            i
                        };
                    }
                }
                b')' | b']' | b'}' => return i,
                b';' => return i + 1,
                b',' if !ends_at_semicolon => return i + 1,
                _ => i += 1,
            }
        }
        b.len()
    }

    /// D50: `mod name;` declarations in `text`, with their `#[path = "…"]`.
    fn rust_mod_declarations(text: &str) -> Vec<(String, Option<String>)> {
        let mut out = Vec::new();
        for (at, _) in text.match_indices("mod ") {
            if at > 0
                && (text.as_bytes()[at - 1].is_ascii_alphanumeric()
                    || text.as_bytes()[at - 1] == b'_')
            {
                continue;
            }
            let rest = &text[at + 4..];
            let name: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let after = rest.trim_start()[name.len()..].trim_start();
            if name.is_empty() || !after.starts_with(';') {
                continue;
            }
            let before = text[..at].trim_end();
            let before = before
                .strip_suffix("pub(crate)")
                .or_else(|| before.strip_suffix("pub(super)"))
                .or_else(|| before.strip_suffix("pub"))
                .unwrap_or(before)
                .trim_end();
            let (mut attributes, mut path) = (before, None);
            while let Some(open) = attributes
                .strip_suffix(']')
                .and_then(|rest| rest.rfind("#["))
            {
                let tight: String = attributes[open + 2..attributes.len() - 1]
                    .split_whitespace()
                    .collect();
                if let Some(value) = tight
                    .strip_prefix("path=\"")
                    .and_then(|value| value.strip_suffix('"'))
                {
                    path = Some(value.to_string());
                }
                attributes = attributes[..open].trim_end();
            }
            out.push((name, path));
        }
        out
    }

    /// D50: the production text of a Rust file (comments and every `#[cfg(test)]` item blanked; a
    /// `#![cfg(test)]` file is all test), and the `#[cfg(test)] mod x;` file modules it declares.
    fn rust_production(source: &str) -> (String, Vec<(String, Option<String>)>) {
        let text = rust_blank_comments(source);
        let mut b = text.clone().into_bytes();
        let mut gated = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if let Some(end) = rust_literal_end(text.as_bytes(), i) {
                i = end;
                continue;
            }
            if !text.as_bytes()[i..].starts_with(b"#[") && !text.as_bytes()[i..].starts_with(b"#![")
            {
                i += 1;
                continue;
            }
            let inner = text.as_bytes()[i + 1] == b'!';
            let open = i + if inner { 2 } else { 1 };
            let close = rust_group_end(text.as_bytes(), open);
            if !is_test_cfg(&text[open + 1..close - 1]) {
                i = close;
                continue;
            }
            let end = if inner {
                b.len()
            } else {
                rust_item_end(text.as_bytes(), close)
            };
            if text[close..end].trim().ends_with(';') {
                // A gated `mod x;` with its `#[path]`, written before or after the `#[cfg(test)]`.
                let mut attributes = text[..i].trim_end();
                while let Some(open) = attributes
                    .strip_suffix(']')
                    .and_then(|rest| rest.rfind("#["))
                {
                    attributes = attributes[..open].trim_end();
                }
                gated.extend(rust_mod_declarations(&text[attributes.len()..end]));
            }
            for byte in &mut b[i..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            i = end;
        }
        let production = String::from_utf8(b).unwrap_or_else(|error| {
            // Blanking a whole item can split no character: items start and end on ASCII.
            panic!("{error}")
        });
        (production, gated)
    }

    /// D50: the file(s) a `mod name;` in `declared_in` can load.
    fn rust_module_files(
        declared_in: &std::path::Path,
        name: &str,
        path: Option<&str>,
    ) -> Vec<std::path::PathBuf> {
        let dir = declared_in.parent().expect("dir");
        if let Some(path) = path {
            return vec![dir.join(path)];
        }
        let stem = declared_in.file_stem().expect("stem").to_string_lossy();
        let base = if ["mod", "lib", "main"].contains(&stem.as_ref()) {
            dir.to_path_buf()
        } else {
            dir.join(stem.as_ref())
        };
        vec![
            base.join(format!("{name}.rs")),
            base.join(name).join("mod.rs"),
        ]
    }

    /// D50: a call's top-level arguments (whitespace collapsed); `open` is the index of its `(`.
    fn call_arguments(source: &str, open: usize) -> Vec<String> {
        let tidy = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let b = source.as_bytes();
        let (mut depth, mut start, mut args) = (0usize, open + 1, Vec::new());
        let mut i = open;
        while i < b.len() {
            if let Some(end) = rust_literal_end(b, i) {
                i = end;
                continue;
            }
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let last = tidy(&source[start..i]);
                        if !last.is_empty() {
                            args.push(last);
                        }
                        return args;
                    }
                }
                b',' if depth == 1 => {
                    args.push(tidy(&source[start..i]));
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        args
    }

    /// D50: the name of the last `fn` declared before `at`.
    fn enclosing_function(source: &str, at: usize) -> String {
        let mut name = String::new();
        for (fn_at, _) in source[..at].match_indices("fn ") {
            let b = source.as_bytes();
            if fn_at > 0 && (b[fn_at - 1].is_ascii_alphanumeric() || b[fn_at - 1] == b'_') {
                continue;
            }
            name = source[fn_at + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
        }
        name
    }

    /// D50: the production `.rs` files of backend-rs/crates and their production text. Every file is read in
    /// full; only `#[cfg(test)]` items are skipped, and a `#[cfg(test)] mod x;` file (with its own submodules)
    /// is test code. A crate's `tests`, `benches` and `examples` directories and `target` are not production.
    fn backend_production_sources(
        backend: &std::path::Path,
    ) -> std::collections::BTreeMap<std::path::PathBuf, String> {
        let mut files = Vec::new();
        let mut dirs = vec![backend.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            let crate_root = dir.join("Cargo.toml").is_file();
            for entry in std::fs::read_dir(&dir).expect("read dir") {
                let path = entry.expect("entry").path();
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if path.is_dir() {
                    let not_production = name == "target"
                        || (crate_root
                            && ["tests", "benches", "examples"].contains(&name.as_str()));
                    if !not_production {
                        dirs.push(path);
                    }
                } else if name.ends_with(".rs") {
                    files.push(path);
                }
            }
        }
        let mut production = std::collections::BTreeMap::new();
        let mut gated = std::collections::BTreeSet::new();
        for path in files {
            let source = std::fs::read_to_string(&path).expect("read");
            let (text, test_modules) = rust_production(&source);
            for (name, module_path) in test_modules {
                gated.extend(
                    rust_module_files(&path, &name, module_path.as_deref())
                        .into_iter()
                        .filter(|file| file.is_file()),
                );
            }
            production.insert(path, text);
        }
        let mut pending: Vec<_> = gated.iter().cloned().collect();
        while let Some(file) = pending.pop() {
            let declared = rust_mod_declarations(production.get(&file).map_or("", String::as_str));
            for (name, module_path) in declared {
                for sub in rust_module_files(&file, &name, module_path.as_deref()) {
                    if sub.is_file() && gated.insert(sub.clone()) {
                        pending.push(sub);
                    }
                }
            }
        }
        production.retain(|path, _| !gated.contains(path));
        production
    }

    /// D50: a record call whose action is not a string literal, pinned by file and function. `values` are the
    /// actions it can record, read from its validating code. B4.1 (r11): each validating block is pinned whole
    /// (`validated_by`: file, function, the block's first words, FNV-1a 64 of the whole block with whitespace
    /// collapsed), so any edit inside it fails, and `binds` pins how often the record call's function binds or
    /// assigns each variable the argument reads (1 = only the pinned `let`; 0 = a parameter or request field), so
    /// a re-binding between the pinned block and the call fails too. A pass-through wrapper has no values: its
    /// callers are scanned like the other record calls.
    struct DynamicAuditSite {
        file: &'static str,
        function: &'static str,
        argument: &'static str,
        values: &'static [&'static str],
        binds: &'static [(&'static str, usize)],
        validated_by: &'static [(&'static str, &'static str, &'static str, u64)],
    }

    /// D50: the calls that write an audit row, and which argument is the action: `af_db::record_audit`, the
    /// peer runtime's `record_audit` method, `record_admin_audit` (streaming import), `record_outline_audit`
    /// and the OIDC clients' `record`.
    const AUDIT_RECORD_CALLS: [(&str, usize, Option<&str>); 4] = [
        ("record_audit", 2, None),
        ("record_admin_audit", 2, None),
        ("record_outline_audit", 2, None),
        ("record", 0, Some("af-api/src/oidc/clients.rs")),
    ];

    const AUDIT_DYNAMIC_SITES: [DynamicAuditSite; 13] = [
        DynamicAuditSite {
            file: "af-api/src/network.rs",
            function: "mutate",
            argument: "&format!(\"network_{action}\")",
            // Traced from the `request("…")` / `peer_request("…", …)` each `mutate` call passes (checked below).
            values: &[
                "network_network_service",
                "network_tailscale_connect",
                "network_tailscale_disconnect",
                "network_tailscale_logout",
                "network_tailscale_set_routes",
                "network_tailscale_settings",
                "network_wg_add_peer",
                "network_wg_keygen",
                "network_wg_remove_peer",
                "network_wg_update_peer",
            ],
            binds: &[("action", 1), ("req", 0)],
            validated_by: &[("af-api/src/network.rs", "mutate", "let action = req.action.clone();", 0x8a7b_099a_86b8_08fa)],
        },
        DynamicAuditSite {
            file: "af-api/src/oidc/clients.rs",
            function: "record",
            argument: "action",
            values: &[],
            binds: &[("action", 0)],
            validated_by: &[(
                "af-api/src/oidc/clients.rs",
                "record",
                "fn record(&self, action: &str, client_id: &str, detail: &str)",
                0x95e4_d463_8538_6605,
            )],
        },
        DynamicAuditSite {
            file: "af-api/src/oidc/device.rs",
            function: "oidc_device_consent_blocking",
            argument: "if approved { \"oidc_device_approve\" } else { \"oidc_device_deny\" }",
            values: &["oidc_device_approve", "oidc_device_deny"],
            binds: &[],
            validated_by: &[],
        },
        DynamicAuditSite {
            file: "af-api/src/outline.rs",
            function: "record_outline_audit",
            argument: "action",
            values: &[],
            binds: &[("action", 0)],
            validated_by: &[],
        },
        DynamicAuditSite {
            file: "af-api/src/peers/listener.rs",
            function: "tunnel_management_or_deny_fallback",
            argument: "audit_action.to_string()",
            values: &["peer_management_allowed", "peer_management_denied"],
            binds: &[("audit_action", 1)],
            validated_by: &[(
                "af-api/src/peers/listener.rs",
                "tunnel_management_or_deny_fallback",
                "let (audit_action, outcome) = match",
                0x24b7_75a7_aea9_c539,
            )],
        },
        DynamicAuditSite {
            file: "af-api/src/peers/mod.rs",
            function: "record_audit",
            argument: "&action",
            values: &[],
            binds: &[("action", 0)],
            validated_by: &[],
        },
        DynamicAuditSite {
            file: "af-api/src/peers/transcode.rs",
            function: "relay_worker_ws_session",
            argument: "action.to_string()",
            values: &["peer_transcode_job_finished", "peer_transcode_job_revoked"],
            binds: &[("action", 1)],
            validated_by: &[(
                "af-api/src/peers/transcode.rs",
                "relay_worker_ws_session",
                "let action = if termination_reason == \"revoked\"",
                0x26ab_ebf0_c585_7589,
            )],
        },
        DynamicAuditSite {
            file: "af-api/src/peers/transcode.rs",
            function: "put_transcode_settings_inner",
            argument: "if worker_enable { \"peer_transcode_worker_service_enabled\" } else { \"peer_transcode_worker_service_disabled\" } .to_string()",
            values: &["peer_transcode_worker_service_disabled", "peer_transcode_worker_service_enabled"],
            binds: &[],
            validated_by: &[],
        },
        DynamicAuditSite {
            file: "af-api/src/plugins/handlers.rs",
            function: "control_plugin_handler",
            argument: "&format!(\"plugin_{}\", action)",
            values: &[
                "plugin_disable",
                "plugin_enable",
                "plugin_restart",
                "plugin_revoke_tokens",
                "plugin_start",
                "plugin_stop",
            ],
            binds: &[("action", 1)],
            validated_by: &[
                (
                    "af-api/src/plugins/handlers.rs",
                    "control_plugin_handler",
                    "let action = req.action.trim().to_lowercase();",
                    0x25e4_f7e7_9906_a049,
                ),
                // The whole `match`: every arm, and the INVALID_ACTION fallback.
                (
                    "af-api/src/plugins/handlers.rs",
                    "control_plugin_handler",
                    "let result = match action.as_str()",
                    0xa2f0_e8a7_c8d4_769b,
                ),
            ],
        },
        DynamicAuditSite {
            file: "af-api/src/routes/marketplace/dispatch.rs",
            function: "dispatch_package_lifecycle_with_target",
            argument: "&audit_action",
            // `package_{action}` for each action the production callers pass (derived below), and `package_purge`.
            values: &[
                "package_install",
                "package_purge",
                "package_reinstall",
                "package_remove",
                "package_update",
            ],
            binds: &[("audit_action", 1), ("action", 0)],
            validated_by: &[
                (
                    "af-api/src/routes/marketplace/dispatch.rs",
                    "dispatch_package_lifecycle_with_target",
                    "let audit_action = if delete_data",
                    0xc06a_f4c0_0fab_9ddc,
                ),
                (
                    "af-api/src/routes/marketplace/dispatch.rs",
                    "dispatch_package_lifecycle_with_target",
                    "if delete_data && action != \"remove\"",
                    0xbb39_fc6e_b70e_fbbe,
                ),
            ],
        },
        DynamicAuditSite {
            file: "af-api/src/routes/services.rs",
            function: "control_service_handler",
            argument: "&format!(\"service_{}\", req.action)",
            values: &["service_restart", "service_start", "service_stop"],
            binds: &[("req.action", 0)],
            validated_by: &[
                (
                    "af-api/src/routes/services.rs",
                    "validate_service_control_request",
                    "if !matches!(req.action.as_str(),",
                    0xb745_d187_ee07_f96d,
                ),
                (
                    "af-api/src/routes/services.rs",
                    "control_service_handler",
                    "let target = match tokio::task::spawn_blocking(",
                    0xf2aa_d7a2_6a80_d097,
                ),
            ],
        },
        DynamicAuditSite {
            file: "af-api/src/streaming_ext/handlers.rs",
            function: "control_streaming_session",
            argument: "&format!(\"streaming_session_{}\", cmd)",
            values: &[
                "streaming_session_message",
                "streaming_session_pause",
                "streaming_session_resume",
                "streaming_session_stop",
            ],
            binds: &[("cmd", 1)],
            validated_by: &[
                (
                    "af-api/src/streaming_ext/handlers.rs",
                    "control_streaming_session",
                    "let cmd = req.command.trim().to_lowercase();",
                    0x2c3c_6d5f_6010_dbbc,
                ),
                (
                    "af-api/src/streaming_ext/handlers.rs",
                    "control_streaming_session",
                    "if !matches!(cmd.as_str(),",
                    0x530b_7257_64c3_2c79,
                ),
            ],
        },
        DynamicAuditSite {
            file: "af-api/src/streaming_ext/handlers.rs",
            function: "control_streaming_scheduled_task",
            argument: "audit_action",
            values: &["streaming_task_start", "streaming_task_stop"],
            binds: &[("audit_action", 1), ("action", 1)],
            validated_by: &[
                (
                    "af-api/src/streaming_ext/handlers.rs",
                    "control_streaming_scheduled_task",
                    "let action = req.action.trim().to_ascii_lowercase();",
                    0x6ca7_9305_a733_dd39,
                ),
                (
                    "af-api/src/streaming_ext/handlers.rs",
                    "control_streaming_scheduled_task",
                    "if !matches!(action.as_str(),",
                    0xb716_3743_65d1_8e4a,
                ),
                (
                    "af-api/src/streaming_ext/handlers.rs",
                    "control_streaming_scheduled_task",
                    "let audit_action = if action == \"stop\"",
                    0xd9df_7a27_464b_941e,
                ),
            ],
        },
    ];

    /// B4.1 (r11): the end of the statement, item or arm that starts at `at`: its `;` or `,`, or the `}` that
    /// closes it when no `else`, `.`, `?` or `;` follows (or where the enclosing group closes).
    fn rust_statement_end(b: &[u8], at: usize) -> usize {
        let mut depth = 0usize;
        let mut i = at;
        while i < b.len() {
            if let Some(end) = rust_literal_end(b, i) {
                i = end;
                continue;
            }
            match b[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    if depth == 0 {
                        return i;
                    }
                    depth -= 1;
                    if depth == 0 && b[i] == b'}' {
                        let rest = String::from_utf8_lossy(&b[i + 1..]);
                        let rest = rest.trim_start();
                        if !["else", ".", "?", ";"]
                            .iter()
                            .any(|next| rest.starts_with(next))
                        {
                            return i + 1;
                        }
                    }
                }
                b';' | b',' if depth == 0 => return i + 1,
                _ => {}
            }
            i += 1;
        }
        b.len()
    }

    /// B4.1 (r11): the whole text of `fn function` in `text` (whitespace collapsed); exactly one must exist.
    fn rust_function_text(text: &str, function: &str) -> Result<String, String> {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let b = collapsed.as_bytes();
        let starts: Vec<usize> = collapsed
            .match_indices(&format!("fn {function}"))
            .map(|(at, _)| at)
            .filter(|&at| {
                (at == 0 || !(b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_'))
                    && matches!(b.get(at + 3 + function.len()), Some(b'(' | b'<'))
            })
            .collect();
        let [at] = starts.as_slice() else {
            return Err(format!("{} functions named `{function}`", starts.len()));
        };
        // The parameters, then the body: the first `{` after them (a return type's `<…, …>` has no braces).
        let open = at + collapsed[*at..].find('(').expect("parameters");
        let body = rust_group_end(b, open)
            + collapsed[rust_group_end(b, open)..]
                .find('{')
                .ok_or_else(|| format!("fn {function} has no body"))?;
        Ok(collapsed[*at..rust_group_end(b, body)].to_string())
    }

    /// B4.1 (r11): FNV-1a 64.
    fn fnv1a64(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// B4.1 (r11): the block of `function` that starts with `anchor` (exactly once), whitespace collapsed.
    fn pinned_block(text: &str, function: &str, anchor: &str) -> Result<String, String> {
        let body = rust_function_text(text, function)?;
        let found: Vec<usize> = body.match_indices(anchor).map(|(at, _)| at).collect();
        let [at] = found.as_slice() else {
            return Err(format!(
                "`{anchor}` occurs {}× in fn {function}",
                found.len()
            ));
        };
        Ok(body[*at..rust_statement_end(body.as_bytes(), *at)].to_string())
    }

    /// B4.1 (r11): how often `body` binds (`let`, `let mut`, a `let (…)` tuple) or assigns (`=`, `op=`) the
    /// variable or field `name`.
    fn binding_count(body: &str, name: &str) -> usize {
        let b = body.as_bytes();
        let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        // String and char literals are not code.
        let mut literal = vec![false; b.len()];
        let mut i = 0;
        while i < b.len() {
            match rust_literal_end(b, i) {
                Some(end) => {
                    literal[i..end].iter_mut().for_each(|inside| *inside = true);
                    i = end;
                }
                None => i += 1,
            }
        }
        body.match_indices(name)
            .filter(|&(at, _)| {
                let end = at + name.len();
                if literal[at] {
                    return false;
                }
                if (at > 0 && (ident(b[at - 1]) || b[at - 1] == b'.' || b[at - 1] == b'"'))
                    || b.get(end).is_some_and(|&c| ident(c) || c == b'"')
                {
                    return false;
                }
                let before = body[..at].trim_end();
                let after = body[end..].trim_start();
                let bound = ["let", "let mut", "let (", "let mut ("]
                    .iter()
                    .any(|binder| {
                        before.strip_suffix(binder).is_some_and(|rest| {
                            rest.chars()
                                .next_back()
                                .is_none_or(|c| !c.is_alphanumeric() && c != '_')
                        })
                    });
                let assigned = (after.starts_with('=')
                    && !after.starts_with("==")
                    && !after.starts_with("=>"))
                    || ["+=", "-=", "*=", "/=", "|=", "&=", "^=", "%="]
                        .iter()
                        .any(|op| after.starts_with(op));
                bound || assigned
            })
            .count()
    }

    /// `"action"`, `&"action"` or `"action".to_string()` (and `.into()`, `.to_owned()`): the action.
    fn literal_action(argument: &str) -> Option<&str> {
        let literal = argument
            .trim_start_matches('&')
            .trim_end_matches(".to_string()")
            .trim_end_matches(".into()")
            .trim_end_matches(".to_owned()");
        let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
        (!inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.'))
        .then_some(inner)
    }

    /// D50: every record call in `production` (relative path → production text): (file, line, function,
    /// call, action argument).
    fn audit_record_calls(
        production: &std::collections::BTreeMap<String, String>,
    ) -> Vec<(String, usize, String, &'static str, String)> {
        let mut calls = Vec::new();
        for (file, text) in production {
            for (name, index, only) in AUDIT_RECORD_CALLS {
                if only.is_some_and(|only| only != file) {
                    continue;
                }
                let pattern = format!("{name}(");
                for (at, _) in text.match_indices(&pattern) {
                    let b = text.as_bytes();
                    if at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_') {
                        continue;
                    }
                    let before = text[..at].trim_end();
                    if before.strip_suffix("fn").is_some_and(|rest| {
                        rest.chars()
                            .next_back()
                            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
                    }) {
                        continue;
                    }
                    let args = call_arguments(text, at + name.len());
                    let Some(action) = args.get(index) else {
                        continue;
                    };
                    calls.push((
                        file.clone(),
                        text[..at].matches('\n').count() + 1,
                        enclosing_function(text, at),
                        name,
                        action.clone(),
                    ));
                }
            }
        }
        calls
    }

    /// D50 / B4.1 (r11): the action each `mutate(…)` call in network.rs records as `network_{action}`, traced
    /// to a literal. The first argument of `mutate` is `request("…")`, `peer_request("…", …)` or a local the
    /// caller binds once to one of those and never assigns again. Every `request` / `peer_request` call must pass
    /// a string literal (a `const` or a variable can't be traced), only those two builders may construct a
    /// `NetworkRunnerRequest`, and nothing may assign its `action` field. Anything else is an error.
    fn network_mutate_actions(network: &str) -> Result<std::collections::BTreeSet<String>, String> {
        let b = network.as_bytes();
        let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        let calls = |name: &'static str| {
            network
                .match_indices(name)
                .map(|(at, _)| at)
                .filter(move |&at| {
                    (at == 0 || !ident(b[at - 1])) && !network[..at].trim_end().ends_with("fn")
                })
                .collect::<Vec<_>>()
        };
        let builder_literal = |argument: &str| -> Option<String> {
            for builder in ["request(", "peer_request("] {
                if !argument.starts_with(builder) {
                    continue;
                }
                let first = call_arguments(argument, builder.len() - 1)
                    .into_iter()
                    .next()?;
                let inner = first.strip_prefix('"')?.strip_suffix('"')?;
                return (!inner.is_empty()
                    && inner.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
                .then(|| inner.to_string());
            }
            None
        };
        for name in ["request(", "peer_request("] {
            for at in calls(name) {
                let args = call_arguments(network, at + name.len() - 1);
                let first = args.first().map(String::as_str).unwrap_or("");
                if !(first.starts_with('"') && first.ends_with('"') && first.len() > 2) {
                    return Err(format!(
                        "network.rs::{} passes `{first}` to {name}…): not a literal, can't be traced",
                        enclosing_function(network, at)
                    ));
                }
            }
        }
        for (at, _) in network.match_indices("NetworkRunnerRequest {") {
            let function = enclosing_function(network, at);
            if !matches!(function.as_str(), "request" | "peer_request") {
                return Err(format!(
                    "network.rs::{function} builds a NetworkRunnerRequest itself: its action can't be traced"
                ));
            }
        }
        for (at, _) in network.match_indices(".action") {
            let after = network[at + ".action".len()..].trim_start();
            if after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>") {
                return Err(format!(
                    "network.rs::{} assigns a request's action: it can't be traced",
                    enclosing_function(network, at)
                ));
            }
        }
        let mut out = std::collections::BTreeSet::new();
        for at in calls("mutate(") {
            let function = enclosing_function(network, at);
            let args = call_arguments(network, at + "mutate(".len() - 1);
            let first = args.first().cloned().unwrap_or_default();
            if let Some(action) = builder_literal(&first) {
                out.insert(action);
                continue;
            }
            let traced = (!first.is_empty() && first.bytes().all(ident))
                .then(|| rust_function_text(network, &function).ok())
                .flatten()
                .and_then(|body| {
                    if binding_count(&body, &first) != 1 {
                        return None;
                    }
                    ["let mut ", "let "].iter().find_map(|binder| {
                        let start = format!("{binder}{first} = ");
                        let at = body.find(&start)?;
                        let value =
                            &body[at + start.len()..rust_statement_end(body.as_bytes(), at) - 1];
                        builder_literal(value.trim())
                    })
                });
            match traced {
                Some(action) => {
                    out.insert(action);
                }
                None => {
                    return Err(format!(
                        "network.rs::{function} passes `{first}` to mutate: not traced to a literal request"
                    ))
                }
            }
        }
        Ok(out)
    }

    /// D50: the actions the production callers of the package lifecycle dispatchers pass (their second
    /// argument is a `&'static str`: a literal, or install's pinned reinstall/install choice).
    fn package_lifecycle_actions(
        production: &std::collections::BTreeMap<String, String>,
    ) -> std::collections::BTreeSet<String> {
        let collapse = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut out = std::collections::BTreeSet::new();
        for (file, text) in production {
            for name in [
                "dispatch_package_lifecycle_with_target(",
                "dispatch_package_lifecycle(",
            ] {
                for (at, _) in text.match_indices(name) {
                    if text[..at].trim_end().ends_with("fn") {
                        continue;
                    }
                    let args = call_arguments(text, at + name.len() - 1);
                    let action = args.get(1).expect("action argument");
                    if let Some(action) = literal_action(action) {
                        out.insert(action.to_string());
                    } else {
                        assert_eq!(
                            (
                                file.as_str(),
                                enclosing_function(text, at).as_str(),
                                action.as_str()
                            ),
                            (
                                "af-api/src/routes/marketplace/handlers.rs",
                                "install_package",
                                "action"
                            ),
                            "a package lifecycle call passes a non-literal action: list its values"
                        );
                        assert!(collapse(text).contains(
                            "let action = if af_services::is_package_installed(clean_id) || has_legacy_upgrade { \"reinstall\" } else { \"install\" };"
                        ));
                        out.extend(["reinstall".to_string(), "install".to_string()]);
                    }
                }
            }
        }
        out
    }

    /// D50: production text by relative path, the literal actions, and each dynamic site (file, function,
    /// argument) with how often it occurs.
    type BackendAuditActions = (
        std::collections::BTreeMap<String, String>,
        std::collections::BTreeSet<String>,
        std::collections::BTreeMap<(String, String, String), usize>,
    );

    /// D50: the backend's production record calls, from `backend` (backend-rs/crates): the literal actions and
    /// the dynamic sites (file, function, argument) with how often each occurs.
    fn backend_audit_actions(backend: &std::path::Path) -> BackendAuditActions {
        let production: std::collections::BTreeMap<String, String> =
            backend_production_sources(backend)
                .into_iter()
                .map(|(path, text)| {
                    let relative = path.strip_prefix(backend).expect("under backend");
                    (relative.to_string_lossy().replace('\\', "/"), text)
                })
                .collect();
        let mut literals = std::collections::BTreeSet::new();
        let mut dynamic = std::collections::BTreeMap::new();
        for (file, _, function, _, action) in audit_record_calls(&production) {
            if let Some(action) = literal_action(&action) {
                literals.insert(action.to_string());
            } else {
                *dynamic.entry((file, function, action)).or_insert(0) += 1;
            }
        }
        (production, literals, dynamic)
    }

    /// B4.9 (r11): every Category (`target_type`) the backend can record, found the D50 way: the literal
    /// `target_type` of every production `record_audit` / `record_admin_audit` call (the argument after the action).
    /// `record_outline_audit` and the OIDC clients' `record` pass theirs as literals inside, so those inner calls
    /// count; the peer runtime's `record_audit` passes its caller's (`&target_type`), and its callers are scanned.
    const AUDIT_KNOWN_CATEGORIES: [&str; 31] = [
        "account_storage",
        "action_gate",
        "backup",
        "blueprint",
        "engine",
        "network",
        "oidc_client",
        "oidc_google",
        "outline_key",
        "package",
        "peer_export",
        "peer_grant",
        "peer_link",
        "peer_listener",
        "peer_mount",
        "peer_pairing",
        "peer_pairing_attempt",
        "peer_pairing_window",
        "peer_transcode",
        "pending_action",
        "plugin",
        "service",
        "streaming_demo",
        "streaming_history_audit",
        "streaming_import_checkpoints",
        "streaming_scheduled_task",
        "streaming_server",
        "streaming_session",
        "streaming_tracking_policies",
        "streaming_user_links",
        "user",
    ];

    /// B4.9 (r11): the Category text limit, from the narrowest track that shows Category (tier 6b: 108px with 8px
    /// cell padding, 92px of text; tiers 7 and 6a give 118px with 12px padding, 94px) less D50's 3px slack.
    const AUDIT_CATEGORY_TEXT_LIMIT_PX: u32 = 89;

    /// B4.9 (r11): the categories whose humanized key is wider than the limit; each has a short catalog label in all
    /// six locales.
    const AUDIT_SHORT_CATEGORY_LABELS: [&str; 13] = [
        "account_storage",
        "peer_pairing_attempt",
        "peer_pairing_window",
        "peer_transcode",
        "pending_action",
        "streaming_demo",
        "streaming_history_audit",
        "streaming_import_checkpoints",
        "streaming_scheduled_task",
        "streaming_server",
        "streaming_session",
        "streaming_tracking_policies",
        "streaming_user_links",
    ];

    /// B4.9 (r11): rendered text width (px, 13px Inter, the wider of Chromium and Firefox, next whole px) of every label
    /// the known categories render in any of the six locales, and of the humanized keys the short labels replace,
    /// measured across all locales and engines.
    const AUDIT_CATEGORY_TEXT_PX: [(&str, u32); 113] = [
        ("Streaming import checkpoints", 185),
        ("Streaming tracking policies", 167),
        ("Streaming scheduled task", 160),
        ("Streaming history audit", 143),
        ("Peer pairing window", 128),
        ("Streaming user links", 126),
        ("Peer pairing attempt", 125),
        ("Streaming session", 114),
        ("Streaming server", 106),
        ("Account storage", 102),
        ("Streaming demo", 101),
        ("Peer transcode", 95),
        ("Pending action", 92),
        ("Importaciones", 88),
        ("Imports média", 88),
        ("Media imports", 88),
        ("Tracking rules", 88),
        ("Medienserver", 87),
        ("Proposition IA", 86),
        ("Reproducción", 86),
        ("Medieopgave", 85),
        ("Watch history", 85),
        ("Media server", 82),
        ("Mediendemo", 82),
        ("Comptes liés", 81),
        ("Transcodage", 81),
        ("Medieserver", 79),
        ("OIDC google", 79),
        ("Peer listener", 79),
        ("Propuesta IA", 79),
        ("Tâche média", 79),
        ("Démo média", 78),
        ("Medieimport", 78),
        ("Media demo", 77),
        ("Seguimiento", 77),
        ("Pair window", 76),
        ("Wiedergabe", 76),
        ("Pair request", 75),
        ("Peer pairing", 75),
        ("Mediedemo", 74),
        ("Peer export", 73),
        ("Conversión", 72),
        ("Peer mount", 72),
        ("Brugerlinks", 71),
        ("AI proposal", 70),
        ("Action gate", 70),
        ("Nutzerlinks", 70),
        ("OIDC client", 70),
        ("Outline key", 70),
        ("Transkoder", 70),
        ("Media task", 68),
        ("Tidsvindue", 68),
        ("Zeitfenster", 68),
        ("Transcode", 66),
        ("Peer grant", 65),
        ("媒体服务器", 65),
        ("Appairage", 64),
        ("Historique", 64),
        ("Erfassung", 63),
        ("Afspilning", 62),
        ("User links", 62),
        ("Utilisateur", 62),
        ("Vorschlag", 62),
        ("Stockage", 58),
        ("Benutzer", 57),
        ("Blueprint", 56),
        ("Playback", 56),
        ("Speicher", 55),
        ("Almacén", 54),
        ("Créneau", 54),
        ("Package", 54),
        ("Peer link", 54),
        ("Aufgabe", 53),
        ("Network", 53),
        ("Servidor", 53),
        ("Solicitud", 53),
        ("Vínculos", 53),
        ("媒体任务", 52),
        ("媒体导入", 52),
        ("媒体演示", 52),
        ("用户关联", 52),
        ("观看历史", 52),
        ("跟踪规则", 52),
        ("配对窗口", 52),
        ("配对请求", 52),
        ("Historial", 51),
        ("Ventana", 51),
        ("Anfrage", 50),
        ("Serveur", 49),
        ("Storage", 49),
        ("Importe", 48),
        ("Sporing", 48),
        ("Usuario", 48),
        ("Backup", 47),
        ("Historik", 47),
        ("Lagring", 47),
        ("Lecture", 47),
        ("Service", 47),
        ("Forslag", 46),
        ("Parring", 45),
        ("Verlauf", 44),
        ("AI 提议", 43),
        ("Bruger", 43),
        ("Engine", 43),
        ("Plugin", 38),
        ("Demo", 37),
        ("Tarea", 35),
        ("Suivi", 30),
        ("User", 30),
        ("存储", 26),
        ("播放", 26),
        ("用户", 26),
        ("转码", 26),
    ];

    /// B4.9 (r11): the literal categories, and each non-literal argument (file, function, argument) with how
    /// often it occurs.
    type BackendAuditCategories = (
        std::collections::BTreeSet<String>,
        std::collections::BTreeMap<(String, String, String), usize>,
    );

    /// B4.9 (r11): the backend's production record calls' categories: the literals, and each non-literal
    /// argument (file, function, argument) with how often it occurs.
    fn backend_audit_categories(
        production: &std::collections::BTreeMap<String, String>,
    ) -> BackendAuditCategories {
        let mut literals = std::collections::BTreeSet::new();
        let mut dynamic = std::collections::BTreeMap::new();
        for (file, text) in production {
            for name in ["record_audit", "record_admin_audit"] {
                let pattern = format!("{name}(");
                for (at, _) in text.match_indices(&pattern) {
                    let b = text.as_bytes();
                    if (at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_'))
                        || text[..at].trim_end().ends_with("fn")
                    {
                        continue;
                    }
                    let args = call_arguments(text, at + name.len());
                    let Some(category) = args.get(3) else {
                        continue;
                    };
                    match literal_action(category) {
                        Some(category) => {
                            literals.insert(category.to_string());
                        }
                        None => {
                            *dynamic
                                .entry((
                                    file.clone(),
                                    enclosing_function(text, at),
                                    category.clone(),
                                ))
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        (literals, dynamic)
    }

    /// B4.9 (r11): `AUDIT_KNOWN_CATEGORIES` is exactly what the backend records: a new or renamed category fails,
    /// and so does a non-literal category anywhere but the peer runtime's pass-through.
    #[test]
    fn known_categories_match_the_backend() {
        let backend = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../backend-rs/crates")
            .canonicalize()
            .expect("backend path");
        let (production, _, _) = backend_audit_actions(&backend);
        let (literals, dynamic) = backend_audit_categories(&production);
        let pass_through = (
            "af-api/src/peers/mod.rs".to_string(),
            "record_audit".to_string(),
            "&target_type".to_string(),
        );
        for (site, count) in &dynamic {
            assert_eq!(
                site, &pass_through,
                "{}::{} records a non-literal category `{}` ({count}×): list its values",
                site.0, site.1, site.2
            );
        }
        assert_eq!(dynamic.len(), 1, "the peer runtime's pass-through is gone");
        let body =
            rust_function_text(&production[&pass_through.0], "record_audit").expect("pass-through");
        assert_eq!(
            binding_count(&body, "target_type"),
            0,
            "the pass-through re-binds its category"
        );
        assert!(
            AUDIT_KNOWN_CATEGORIES
                .windows(2)
                .all(|pair| pair[0] < pair[1]),
            "sorted, unique"
        );
        let listed: std::collections::BTreeSet<String> = AUDIT_KNOWN_CATEGORIES
            .iter()
            .map(|c| c.to_string())
            .collect();
        if let Some(category) = literals.difference(&listed).next() {
            panic!("backend category \"{category}\" is not in AUDIT_KNOWN_CATEGORIES: measure it");
        }
        if let Some(category) = listed.difference(&literals).next() {
            panic!(
                "AUDIT_KNOWN_CATEGORIES lists \"{category}\", which the backend no longer records"
            );
        }
    }

    /// B4.9 (r11): every known category's label, in every locale, fits the narrowest Category track; a category
    /// whose humanized key doesn't fit has a short label in all six catalogs. The track widths are read from the
    /// Audit section, so a narrower Category track fails here too.
    #[test]
    fn known_category_labels_fit_the_category_column() {
        let css = include_str!("../../../../styles/input.css");
        let section = &css[css
            .find("/* === Admin v2: audit (B4) === */")
            .expect("audit")
            ..css
                .find("/* === end Admin v2: audit (B4) === */")
                .expect("audit end")];
        let tracks: Vec<u32> = section
            .match_indices("thead th:nth-child(4) {")
            .filter_map(|(at, _)| {
                let body = &section[at..at + section[at..].find('}').expect("rule")];
                let value = body.split("width:").nth(1)?.split(';').next()?.trim();
                value.strip_suffix("px")?.parse().ok()
            })
            .collect();
        assert_eq!(tracks, [118, 108], "Category tracks (tier 7, tier 6b)");
        let measured: std::collections::BTreeMap<&str, u32> =
            AUDIT_CATEGORY_TEXT_PX.into_iter().collect();
        for locale in af_web_core::i18n::LOCALES {
            for category in AUDIT_KNOWN_CATEGORIES {
                let label = rendered_action_label(locale, category);
                let px = *measured.get(label.as_str()).unwrap_or_else(|| {
                    panic!("{locale}: \"{label}\" ({category}) has no measured width")
                });
                assert!(
                    px <= AUDIT_CATEGORY_TEXT_LIMIT_PX,
                    "{locale}: \"{label}\" ({category}) needs {px}px, the Category limit is {AUDIT_CATEGORY_TEXT_LIMIT_PX}px"
                );
            }
        }
        for category in AUDIT_KNOWN_CATEGORIES {
            let humanized = af_web_core::format::humanize_identifier(category);
            let short = AUDIT_SHORT_CATEGORY_LABELS.contains(&category);
            let wide = measured
                .get(humanized.as_str())
                .is_none_or(|px| *px > AUDIT_CATEGORY_TEXT_LIMIT_PX);
            assert_eq!(
                short, wide,
                "{category}: short label iff \"{humanized}\" is too wide"
            );
            if short {
                for locale in af_web_core::i18n::LOCALES {
                    assert_ne!(
                        rendered_action_label(locale, category),
                        humanized,
                        "{locale}: {category} has no short label"
                    );
                }
            }
        }
        // Each locale carries its own short label: a missing key would fall back to the English one.
        let catalogs = [
            ("en", include_str!("../../../af-web-core/catalogs/en.json")),
            ("de", include_str!("../../../af-web-core/catalogs/de.json")),
            ("dk", include_str!("../../../af-web-core/catalogs/dk.json")),
            ("es", include_str!("../../../af-web-core/catalogs/es.json")),
            ("fr", include_str!("../../../af-web-core/catalogs/fr.json")),
            ("zh", include_str!("../../../af-web-core/catalogs/zh.json")),
        ];
        for (locale, text) in catalogs {
            let catalog: serde_json::Value = serde_json::from_str(text).expect("catalog JSON");
            for category in AUDIT_SHORT_CATEGORY_LABELS {
                assert!(
                    catalog
                        .get(category)
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|label| !label.trim().is_empty()),
                    "{locale}: {category} has no short label of its own"
                );
            }
        }
    }

    /// D50: a `#[cfg(test)]` item hides only itself: an early gated `use`, a gated helper, a gated match arm
    /// and a test module skip just their own text, and a gated `mod x;` names a test file.
    #[test]
    fn test_items_hide_only_themselves() {
        let source = r#"
#[cfg(test)]
use crate::fixtures::{a, b};
#[cfg(all(test, unix))]
const SEED: &str = "x;y";
fn early() { af_db::record_audit(1, "u", "kept_early", "t", "i", "d", "", ""); }
#[cfg(test)]
fn helper() { af_db::record_audit(1, "u", "test_helper", "t", "i", "d", "", ""); }
// record_audit(1, "u", "commented_out", "t", "i", "d", "", "");
fn arms(x: u8) {
    match x {
        #[cfg(test)]
        0 => { af_db::record_audit(1, "u", "test_arm", "t", "i", "d", "", ""); }
        _ => af_db::record_audit(1, "u", "kept_arm", "t", "i", "d", "", ""),
    }
    let _quote = '"';
}
#[cfg(test)]
#[path = "extra_checks.rs"]
mod extra;
#[cfg(test)]
mod tests { fn t() { af_db::record_audit(1, "u", "test_module", "t", "i", "d", "", ""); } }
fn late() { af_db::record_audit(1, "u", "kept_late", "t", "i", "d", "", ""); }
"#;
        let (production, gated) = rust_production(source);
        assert_eq!(production.len(), source.len());
        assert_eq!(
            gated,
            vec![("extra".to_string(), Some("extra_checks.rs".to_string()))]
        );
        let files = std::collections::BTreeMap::from([("af-api/src/x.rs".to_string(), production)]);
        let found: Vec<String> = audit_record_calls(&files)
            .into_iter()
            .map(|(_, _, function, _, action)| format!("{function}:{action}"))
            .collect();
        assert_eq!(
            found,
            [
                "early:\"kept_early\"",
                "arms:\"kept_arm\"",
                "late:\"kept_late\""
            ]
        );
    }

    /// D50: re-derives the known actions from backend-rs: every production file in full, skipping only
    /// `#[cfg(test)]` items. It fails on a new or renamed literal action, on a record call whose action is not a
    /// literal and is not a pinned dynamic site (file + function), and when a pinned site's validating code
    /// changes. `AUDIT_KNOWN_ACTIONS` is exactly the literals plus the pinned sites' values.
    ///
    /// Does not catch: an existing local action variable mutated in place between validation and the record call
    /// (for example via `push_str` or another `&mut` method call without re-binding or assigning the variable).
    #[test]
    fn known_actions_match_the_backend() {
        let backend =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../backend-rs/crates");
        assert!(
            backend.is_dir(),
            "backend-rs is part of this repository: {}",
            backend.display()
        );
        let backend = backend.canonicalize().expect("backend path");
        let (production, literals, dynamic) = backend_audit_actions(&backend);
        // Only the three writers insert audit rows (the peer runtime's test arm is not production).
        let writers: Vec<(String, String)> = production
            .iter()
            .flat_map(|(file, text)| {
                text.match_indices("INTO admin_audit_log")
                    .map(|(at, _)| (file.clone(), enclosing_function(text, at)))
                    .collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(
            writers,
            [
                (
                    "af-api/src/streaming_import/validation.rs".to_string(),
                    "record_admin_audit".to_string()
                ),
                ("af-db/src/audit.rs".to_string(), "record_audit".to_string()),
            ],
            "a new audit writer: add it to AUDIT_RECORD_CALLS"
        );
        let mut known: std::collections::BTreeSet<String> = literals.clone();
        let mut pinned = std::collections::BTreeSet::new();
        let mut drift = Vec::new();
        for site in &AUDIT_DYNAMIC_SITES {
            let key = (
                site.file.to_string(),
                site.function.to_string(),
                site.argument.to_string(),
            );
            assert!(
                dynamic.contains_key(&key),
                "pinned dynamic audit site {}::{} ({}) is gone: re-derive it",
                site.file,
                site.function,
                site.argument
            );
            pinned.insert(key);
            if site.values.is_empty() {
                // A pass-through wrapper: its callers are record calls too.
                assert!(
                    AUDIT_RECORD_CALLS
                        .iter()
                        .any(|(name, _, _)| *name == site.function),
                    "{}::{} passes its caller's action: scan its callers",
                    site.file,
                    site.function
                );
            }
            // B4.1 (r11): every validating block whole, and no re-binding between it and the call.
            for (file, function, anchor, fnv) in site.validated_by {
                let text = production.get(*file).expect("validating file");
                match pinned_block(text, function, anchor) {
                    Ok(block) if fnv1a64(&block) == *fnv => {}
                    Ok(block) => drift.push(format!(
                        "{file}::{function}: the validating block `{anchor} …` changed (FNV-1a {:#018x}): \
                         re-derive the actions of {}::{} and re-pin it.\n  {block}",
                        fnv1a64(&block),
                        site.file,
                        site.function
                    )),
                    Err(error) => drift.push(format!(
                        "{file}::{function}: {error}: re-derive the actions of {}::{}",
                        site.file, site.function
                    )),
                }
            }
            let body = rust_function_text(&production[site.file], site.function)
                .unwrap_or_else(|error| panic!("{}: {error}", site.file));
            for (name, expected) in site.binds {
                let found = binding_count(&body, name);
                if found != *expected {
                    drift.push(format!(
                        "{}::{} binds or assigns `{name}` {found}× (pinned {expected}×): the recorded action \
                         may no longer be the validated one; re-derive it",
                        site.file, site.function
                    ));
                }
            }
            known.extend(site.values.iter().map(|value| value.to_string()));
        }
        assert!(drift.is_empty(), "{}", drift.join("\n"));
        for ((file, function, argument), count) in &dynamic {
            assert!(
                pinned.contains(&(file.clone(), function.clone(), argument.clone())),
                "{file}::{function} records a non-literal action `{argument}` ({count}×): pin it in \
                 AUDIT_DYNAMIC_SITES with its values"
            );
        }
        // The two derived families.
        let network = AUDIT_DYNAMIC_SITES
            .iter()
            .find(|site| site.function == "mutate")
            .expect("network");
        let derived: std::collections::BTreeSet<String> =
            network_mutate_actions(&production["af-api/src/network.rs"])
                .unwrap_or_else(|error| panic!("{error}"))
                .into_iter()
                .map(|action| format!("network_{action}"))
                .collect();
        assert_eq!(
            derived,
            network
                .values
                .iter()
                .map(|value| value.to_string())
                .collect(),
            "network actions changed"
        );
        let packages = AUDIT_DYNAMIC_SITES
            .iter()
            .find(|site| site.function == "dispatch_package_lifecycle_with_target")
            .expect("packages");
        let mut derived: std::collections::BTreeSet<String> =
            package_lifecycle_actions(&production)
                .into_iter()
                .map(|action| format!("package_{action}"))
                .collect();
        derived.insert("package_purge".to_string());
        assert_eq!(
            derived,
            packages
                .values
                .iter()
                .map(|value| value.to_string())
                .collect(),
            "package actions changed"
        );
        // The list is sorted, has no duplicates and is exactly what the backend can record.
        assert!(
            AUDIT_KNOWN_ACTIONS.windows(2).all(|pair| pair[0] < pair[1]),
            "sorted, unique"
        );
        let listed: std::collections::BTreeSet<String> = AUDIT_KNOWN_ACTIONS
            .iter()
            .map(|action| action.to_string())
            .collect();
        if let Some(action) = known.difference(&listed).next() {
            panic!("backend action \"{action}\" is not in AUDIT_KNOWN_ACTIONS");
        }
        if let Some(action) = listed.difference(&known).next() {
            panic!("AUDIT_KNOWN_ACTIONS lists \"{action}\", which the backend no longer records");
        }
        assert_eq!((literals.len(), AUDIT_KNOWN_ACTIONS.len()), (72, 109));
    }

    /// B123.3 (r9): each dashed tile keeps an invisible, aria-hidden copy of its loaded sub-line (same key).
    /// D55 (r11): beside it, in one grid cell, a visible "Unavailable" sub-line (not aria-hidden).
    #[test]
    fn dashed_tiles_reserve_their_loaded_sub_line() {
        let src = include_str!("audit.rs");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").expect("test module")];
        let collapsed = production.split_whitespace().collect::<Vec<_>>().join(" ");
        let unavailable = "<dd class=\"af-v2-stat-unavailable\"> <span class=\"af-v2-stat-sub\"> {move || \
                           tt(context, \"Common.statUnavailable\")} </span> <span \
                           class=\"af-v2-stat-reserve-stack\" aria-hidden=\"true\"> <span class=\"af-v2-stat-sub \
                           af-v2-stat-reserve\">";
        assert_eq!(collapsed.matches(unavailable).count(), 4);
        assert_eq!(production.matches("Common.statUnavailable").count(), 4);
        assert_eq!(
            production
                .matches("tt(context, \"Audit.acrossMatchingPages\")")
                .count(),
            2
        );
        assert_eq!(
            production
                .matches("tt(context, audit_page_tile_sub_key(searching.get()))")
                .count(),
            6
        );
        assert_eq!(audit_page_tile_sub_key(false), "Audit.onPage");
        assert_eq!(audit_page_tile_sub_key(true), "Audit.matchingOnPage");
    }

    /// B4.3 (r9) / B4.8 (r11): no scrollbar lane under an empty list; the measured lane otherwise.
    #[test]
    fn scrollbar_gutter_drops_the_lane_only_when_the_list_is_empty() {
        assert_eq!(audit_scrollbar_gutter(true, "6px".into()), "0px");
        assert_eq!(audit_scrollbar_gutter(true, "0px".into()), "0px");
        assert_eq!(audit_scrollbar_gutter(false, "6px".into()), "6px");
        assert_eq!(audit_scrollbar_gutter(false, "0px".into()), "0px");
    }

    /// D44: the header rule follows the measured header: 45px in touch mode, 36px with a pointer. The cap and the
    /// rule use the same whole-pixel height, so the rule is the first row's top pixel and the port still ends on a
    /// row boundary in touch mode.
    #[test]
    fn header_rule_follows_the_measured_header_height() {
        assert_eq!(audit_grid_head_px(36.0), 36.0);
        assert_eq!(audit_grid_head_px(45.0), 45.0);
        assert_eq!(audit_grid_head_px(44.6), 45.0);
        for missing in [0.0, -3.0, f64::NAN, f64::INFINITY] {
            assert_eq!(audit_grid_head_px(missing), AUDIT_GRID_HEAD_PX);
        }
        // Touch mode: 45 + whole rows, shrink only, less than a row given up.
        for rows in 5..20 {
            let end = 45.0 + f64::from(rows) * 44.0;
            for into in [0.0, 0.4, 9.0, 36.0, 43.9] {
                assert_eq!(audit_grid_fill_max(end + into, 45.0), end);
            }
        }
        // audit.rs writes the variable; the CSS draws the rule from it, never from a fixed 36px.
        let src = include_str!("audit.rs");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").expect("test module")];
        assert!(production.contains("style=(\"--af-au-grid-head\", move || grid_head.get())"));
        let css = include_str!("../../../../styles/input.css");
        let start = css
            .find("[data-ui=\"v2\"].af-audit .af-au-grid-wrap .af-grid::before {")
            .expect("header rule");
        let rule = &css[start..start + css[start..].find('}').expect("rule end")];
        assert!(
            rule.contains("top: var(--af-au-grid-head, 36px);"),
            "{rule}"
        );
        assert!(!rule.contains("top: 36px"), "{rule}");
    }

    #[test]
    fn no_row_text_measurement_or_keyboard_settle_remains() {
        let src = include_str!("audit.rs");
        let production = &src[..src.find("#[cfg(test)]\nmod tests").expect("test module")];
        for gone in [
            "createRange",
            "text_bottom",
            "AuditRowMetrics",
            "keyboard_scroll_settle",
            "\"keydown\"",
            "request_animation_frame",
        ] {
            assert!(!production.contains(gone), "{gone} is still in audit.rs");
        }
        // D41 / D43: the grid opt-ins carry the cursor scroll and the description.
        assert!(production.contains("cursor_below_head=true"));
        let cols = audit_columns();
        assert!(cols[0].sub_undescribed);
        assert!(cols.iter().skip(1).all(|column| !column.sub_undescribed));
    }

    /// B4.6 (r11): the hint splits into sentences, closing punctuation kept; the text reads the same.
    #[test]
    fn empty_hint_splits_into_sentences() {
        assert_eq!(
            audit_sentences("No events on this page match. Try the next page or clear the search."),
            [
                "No events on this page match.",
                "Try the next page or clear the search."
            ]
        );
        assert_eq!(
            audit_sentences("No events match these filters."),
            ["No events match these filters."]
        );
        assert_eq!(
            audit_sentences("此页没有匹配的事件。请尝试下一页或清除搜索。"),
            ["此页没有匹配的事件。", "请尝试下一页或清除搜索。"]
        );
        assert_eq!(audit_sentences("v1.2 failed"), ["v1.2 failed"]);
        assert!(audit_sentences("  ").is_empty());
        assert_eq!(audit_sentence_separator("此页没有匹配的事件。"), "");
        assert_eq!(audit_sentence_separator("请尝试！"), "");
        assert_eq!(audit_sentence_separator("是吗？"), "");
        assert_eq!(
            audit_sentence_separator("No events on this page match."),
            " "
        );
        for locale in ["en", "de", "fr", "es", "dk", "zh"] {
            for key in ["Audit.emptyPageFilterHint", "Audit.emptyPageFiltersHint"] {
                let text = af_web_core::i18n::translate(locale, key);
                let sentences = audit_sentences(&text);
                assert_eq!(sentences.len(), 2, "{locale} {key}: {text}");
                let joiner = if locale == "zh" { "" } else { " " };
                assert_eq!(sentences.join(joiner), text, "{locale} {key}");
                // As rendered: each sentence after the first is preceded by its separator, so the
                // hint's `textContent` is the catalog string (zh: no space after 。).
                let rendered = sentences
                    .iter()
                    .enumerate()
                    .map(|(index, sentence)| {
                        let separator = if index == 0 {
                            ""
                        } else {
                            audit_sentence_separator(&sentences[index - 1])
                        };
                        format!("{separator}{sentence}")
                    })
                    .collect::<String>();
                assert_eq!(rendered, text, "{locale} {key}: rendered textContent");
            }
        }
    }

    #[test]
    fn initial_loading_stays_false_after_initial_error() {
        assert!(audit_initial_loading(true, true, false));
        assert!(!audit_initial_loading(true, true, true));
        assert!(!audit_initial_loading(true, false, false));
        assert!(!audit_initial_loading(false, true, false));
    }

    #[test]
    fn exports_and_next_are_disabled_when_busy_failed_or_empty() {
        assert!(!audit_exports_disabled(false, false, false, false));
        assert!(audit_exports_disabled(true, false, false, false));
        assert!(audit_exports_disabled(false, true, false, false));
        assert!(audit_exports_disabled(false, false, true, false));
        assert!(audit_exports_disabled(false, false, false, true));

        assert!(!audit_next_disabled(false, false, 0, 250));
        assert!(audit_next_disabled(true, false, 0, 250));
        assert!(audit_next_disabled(false, true, 0, 250));
        assert!(audit_next_disabled(false, false, 0, 200));
        assert!(audit_next_disabled(false, false, 1, 250));
    }

    #[test]
    fn audit_columns_keep_contract_order_semantics_and_width_ratios() {
        let cols = audit_columns();
        assert_eq!(cols.len(), 7);
        let keys: Vec<&str> = cols.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                AUDIT_TIME_DISPLAY_KEY,
                "username",
                "action_label",
                "target_type_label",
                "target_id",
                "detail",
                "ip_address",
            ]
        );
        let labels: Vec<&str> = cols.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "Timestamp",
                "Actor",
                "Audit.action",
                "Category",
                "Target",
                "Detail",
                "IP address",
            ]
        );
        assert!(cols[1].lead);
        assert!(!cols[0].lead);
        assert_eq!(cols[2].tone_key.as_deref(), Some("severity_tone"));
        assert_eq!(
            cols[2].tone_label_key.as_deref(),
            Some("severity_tone_label")
        );
        assert!(cols[4].mono);
        assert!(cols[6].mono);
        assert!(cols[6].faint);

        let pcts = af_web_ui::grid::column_width_percentages(&cols);
        assert!(
            pcts[5] > pcts[0],
            "Detail ({}) > Timestamp ({})",
            pcts[5],
            pcts[0]
        );
        assert!(
            pcts[0] > pcts[6] * 1.2,
            "Timestamp ({}) > IP * 1.2 ({})",
            pcts[0],
            pcts[6] * 1.2
        );
    }
}
