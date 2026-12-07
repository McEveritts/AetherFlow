use super::contracts::{decode, grid_resource, grid_rows, use_api_typed_when, Records, UserQuota};
use super::settings::{bytes, draft_value, edit, poll_resource_when, text};
use crate::state::{app, ActivePeerHealth, ApiResource, AppContext, PeerArea};
use crate::tabs::l10n::{
    fmt_label, fmt_time, format_count, tt, tt_with, EmptyState, StatUnavailable,
};
use af_web_core::{api::ApiClient, draft::FormDraft};
use af_web_ui::{use_worker_rows, Icon, IconName, SkeletonBox};
use leptos::prelude::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

const QUOTA_PAGE_SIZE: usize = 25;

static NEXT_QUOTA_DOM_ID: AtomicU32 = AtomicU32::new(1);

/// Reads the normalized row (`grid_rows::<UserQuota>` re-serializes integers)
/// directly instead of cloning and decoding a whole `UserQuota` per render [N4].
fn quota_percentage(value: &Value) -> f64 {
    let hard = value["quota_bytes"].as_i64().unwrap_or_default();
    let used = value["used_bytes"].as_i64().unwrap_or_default();
    if hard > 0 {
        (used as f64 / hard as f64 * 100.0).max(0.0)
    } else {
        0.0
    }
}

/// One line per distinct failure, naming everyone it happened to, so the same
/// message is never repeated once per tenant.
fn group_failures(failures: &[(String, String)]) -> String {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, message) in failures {
        match groups
            .iter_mut()
            .find(|(seen, _)| *seen == message.as_str())
        {
            Some((_, names)) => names.push(name),
            None => groups.push((message, vec![name])),
        }
    }
    groups
        .into_iter()
        .map(|(message, names)| format!("{}: {message}", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

// The API accepts integer quota_bytes. Use integer arithmetic so an existing
// allocation can be edited and submitted without passing through an f64.
const QUOTA_UNITS: [(&str, i64, &str, i64); 5] = [
    ("PiB", 1 << 50, "PB", 1_000_000_000_000_000),
    ("TiB", 1 << 40, "TB", 1_000_000_000_000),
    ("GiB", 1 << 30, "GB", 1_000_000_000),
    ("MiB", 1 << 20, "MB", 1_000_000),
    ("KiB", 1 << 10, "kB", 1_000),
];

fn editable_quota(bytes: i64) -> String {
    for (binary, factor, decimal, scale) in QUOTA_UNITS {
        let remainder = bytes % factor;
        if bytes >= factor && remainder * 100 % factor == 0 {
            let hundredths = remainder * 100 / factor;
            let fraction = format!(".{hundredths:02}");
            return format!(
                "{}{} {binary}",
                bytes / factor,
                fraction.trim_end_matches('0').trim_end_matches('.')
            );
        }
        if bytes >= scale {
            let digits = scale.ilog10() as usize;
            let fraction = format!(".{:0digits$}", bytes % scale);
            return format!(
                "{}{} {decimal}",
                bytes / scale,
                fraction.trim_end_matches('0').trim_end_matches('.')
            );
        }
    }
    format!("{bytes} B")
}

fn quota_input_bytes(input: &str) -> Option<i64> {
    let input = input.trim();
    let unit_start = input.find(|c: char| c.is_ascii_alphabetic())?;
    let (number, unit) = input.split_at(unit_start);
    let factor = if unit.eq_ignore_ascii_case("B") {
        1
    } else {
        QUOTA_UNITS
            .iter()
            .find_map(|(binary, factor, decimal, scale)| {
                if unit.eq_ignore_ascii_case(binary) {
                    Some(*factor)
                } else if unit.eq_ignore_ascii_case(decimal) {
                    Some(*scale)
                } else {
                    None
                }
            })?
    };
    let number = number.trim_end();
    let (whole, fraction) = number.split_once(['.', ',']).unwrap_or((number, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    let divisor = 10i128.checked_pow(fraction.len().try_into().ok()?)?;
    let part = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i128>().ok()?
    };
    let scaled_part = part.checked_mul(factor as i128)?;
    if scaled_part % divisor != 0 {
        return None;
    }
    let bytes = whole
        .parse::<i128>()
        .ok()?
        .checked_mul(factor as i128)?
        .checked_add(scaled_part / divisor)?;
    i64::try_from(bytes).ok().filter(|&amount| amount > 0)
}

fn quota_state(value: &Value) -> (&str, &str) {
    let status = value["status"].as_str().unwrap_or_default();
    let used = value["used_bytes"].as_i64().unwrap_or_default();
    let hard_limit = value["quota_bytes"].as_i64().unwrap_or_default();
    let soft_limit = value["soft_limit_bytes"].as_f64().unwrap_or_default();
    if matches!(
        status,
        "exceeded" | "over_quota" | "critical" | "blocked" | "suspended" | "hard_limit"
    ) {
        ("danger", status)
    } else if hard_limit > 0 && used >= hard_limit {
        ("danger", "Quotas.hardReached")
    } else if matches!(status, "warning" | "soft_limit" | "grace") {
        ("warning", status)
    } else if soft_limit > 0.0 && used as f64 >= soft_limit {
        ("warning", "Quotas.softReached")
    } else {
        (
            "neutral",
            if status.is_empty() {
                "Not reported"
            } else {
                status
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuotaStatusKind {
    Bad,
    Warn,
    Plain,
    Faint,
}

fn quota_status_display(value: &Value) -> (QuotaStatusKind, &'static str, String) {
    let (tone, raw_label) = quota_state(value);
    match tone {
        "danger" => (QuotaStatusKind::Bad, "bad", raw_label.to_owned()),
        "warning" => (QuotaStatusKind::Warn, "warn", raw_label.to_owned()),
        _ => {
            let status = value["status"].as_str().unwrap_or_default().trim();
            if status.is_empty() {
                let configured = value["configured"].as_bool().unwrap_or(false);
                let quota_bytes = value["quota_bytes"].as_i64().unwrap_or(0);
                let fallback = if !configured && quota_bytes <= 0 {
                    "Not configured"
                } else {
                    "Not reported"
                };
                (QuotaStatusKind::Faint, "neutral", fallback.to_owned())
            } else if matches!(status, "unconfigured" | "not_configured") {
                (
                    QuotaStatusKind::Faint,
                    "neutral",
                    "Not configured".to_owned(),
                )
            } else {
                (QuotaStatusKind::Plain, "neutral", raw_label.to_owned())
            }
        }
    }
}

/// Status chip data for one row. Off-page rows stay mounted (they keep their
/// drafts), so the memo neither reads nor formats the row while hidden; a poll
/// then costs nothing for the ~975 rows not on the current page [N4].
fn row_status_memo(
    visible: Signal<bool>,
    row: Signal<Value>,
    label: impl Fn(&str) -> String + Send + Sync + 'static,
) -> Memo<(QuotaStatusKind, String)> {
    Memo::new(move |_| {
        if !visible.get() {
            return (QuotaStatusKind::Plain, String::new());
        }
        row.with(|value| {
            let (kind, _, raw_label) = quota_status_display(value);
            (kind, label(&raw_label))
        })
    })
}

fn meter_tone_for(kind: QuotaStatusKind, hard_limit: i64) -> Option<&'static str> {
    match kind {
        QuotaStatusKind::Bad => Some("bad"),
        QuotaStatusKind::Warn => Some("warn"),
        QuotaStatusKind::Plain | QuotaStatusKind::Faint if hard_limit <= 0 => Some("muted"),
        QuotaStatusKind::Plain | QuotaStatusKind::Faint => None,
    }
}

fn format_quota_bytes(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "Unknown".to_owned();
    }
    if value == 0.0 {
        return "0 B".to_owned();
    }
    bytes(value)
}

fn split_bytes_display(amount: f64) -> (String, String) {
    let formatted = format_quota_bytes(amount);
    match formatted.split_once(' ') {
        Some((number, unit)) => (number.to_owned(), unit.to_owned()),
        None => (formatted, String::new()),
    }
}

fn avatar_initial(username: &str) -> String {
    username
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "?".to_owned())
}

fn format_tenant_sub(user_id: &str, source_label: &str) -> String {
    let source = source_label.trim();
    if source.is_empty() {
        format!("#{user_id}")
    } else {
        format!("#{user_id} · {source}")
    }
}

fn format_sr_cell_label(label: &str) -> String {
    format!("{label}: ")
}

fn format_sr_source_label(prefix: &str, localized_source: &str) -> Option<String> {
    let source = localized_source.trim();
    if source.is_empty() {
        None
    } else {
        Some(format!("{prefix}: {source}"))
    }
}

fn should_show_quota_error(revealed: bool, is_dirty: bool, raw: &str) -> bool {
    revealed && is_dirty && quota_input_bytes(raw).is_none()
}

fn split_compact_meta_pairs(template: &str, soft: &str, grace: &str) -> (String, Option<String>) {
    let apply = |part: &str| part.replace("{soft}", soft).replace("{grace}", grace);
    match template.split_once(" · ") {
        Some((first, second)) => (apply(first), Some(apply(second))),
        None => (apply(template), None),
    }
}

/// Splits a translated "clause · clause" sentence into its clauses, so each one
/// wraps as a unit and the separator can be drawn (and hidden at a line start)
/// by CSS [SB9]. A sentence without the separator stays whole.
fn split_fact_clauses(sentence: &str) -> Vec<String> {
    sentence
        .split(" · ")
        .map(str::trim)
        .filter(|clause| !clause.is_empty())
        .map(str::to_owned)
        .collect()
}

/// [SB1] (r10) The Needs attention clauses, each with the dot tone of the count it names: rose (`bad`) for the
/// hard-limit clause, amber (`warn`) for the soft-limit clause, and no dot when that count is 0. The tone is read
/// from the placeholder in the catalog template, so a translation may order the clauses either way; if the
/// template and the sentence split differently, no clause gets a dot.
fn attention_clauses(
    template: &str,
    sentence: &str,
    soft: usize,
    hard: usize,
) -> Vec<(String, Option<&'static str>)> {
    let texts = split_fact_clauses(sentence);
    let templates = split_fact_clauses(template);
    if templates.len() != texts.len() {
        return texts.into_iter().map(|text| (text, None)).collect();
    }
    texts
        .into_iter()
        .zip(templates)
        .map(|(text, clause)| {
            // [O4] (r11): a clause may name both counts (a translation that joins them); it then takes the
            // stronger tone that is non-zero, so a soft-only state keeps its amber dot.
            let tone = if clause.contains("{hard}") && hard > 0 {
                Some("bad")
            } else if clause.contains("{soft}") && soft > 0 {
                Some("warn")
            } else {
                None
            };
            (text, tone)
        })
        .collect()
}

fn should_use_quotas_forbidden_copy(health: Option<ActivePeerHealth>, can_read: bool) -> bool {
    matches!(
        health,
        Some(ActivePeerHealth::Healthy | ActivePeerHealth::Limited)
    ) && !can_read
}

fn quotas_block_reason(context: AppContext, write: bool) -> Option<String> {
    let can_read = context.peer_access(PeerArea::Users).allows_read();
    if should_use_quotas_forbidden_copy(context.active_peer_health(), can_read) {
        if let Some(peer) = context.active_server_name() {
            return Some(tt_with(
                context,
                "Quotas.forbiddenOnPeer",
                &[("peer", &peer)],
            ));
        }
    }
    context.area_block_reason(PeerArea::Users, write)
}

fn quotas_empty_state_keys(
    load_failed_empty: bool,
    has_query: bool,
) -> (&'static str, &'static str) {
    if load_failed_empty {
        ("Quotas.emptyErrorTitle", "Quotas.emptyErrorHint")
    } else if has_query {
        ("Quotas.emptyFilterTitle", "Quotas.emptyFilterHint")
    } else {
        ("No quota records found", "Quotas.emptyHint")
    }
}

fn should_show_quotas_controls(
    initial_loading: bool,
    load_failed_empty: bool,
    row_count: usize,
    has_query: bool,
) -> bool {
    !initial_loading && !load_failed_empty && (row_count > 0 || has_query)
}

/// D54 (r11): the pager shows only when it can act. With the controls shown, a search that matches no tenant
/// leaves the search and the no-match state, and hides the pager (there is no page to move to).
fn should_show_quotas_pager(show_controls: bool, matching_count: usize) -> bool {
    show_controls && matching_count > 0
}

fn quotas_live_status_text(
    show_controls: bool,
    matching_count: usize,
    page_label: Option<&str>,
    records_label: &str,
) -> String {
    if !show_controls {
        return String::new();
    }
    match (matching_count, page_label) {
        (0, _) | (_, None) => records_label.to_owned(),
        (_, Some(page)) => format!("{page} · {records_label}"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct QuotaSummary {
    total_tenants: usize,
    configured_tenants: usize,
    allocated_bytes: i128,
    used_bytes: i128,
    /// B123.4 (r9): usage of the tenants with a hard limit only, the numerator of "% of allocated".
    limited_used_bytes: i128,
    soft_attention: usize,
    hard_attention: usize,
}

impl QuotaSummary {
    fn from_rows(rows: &[Value]) -> Self {
        let mut summary = Self {
            total_tenants: rows.len(),
            ..Self::default()
        };
        for value in rows {
            let quota = decode::<UserQuota>(value);
            let hard = quota.quota_bytes.unwrap_or(0).max(0);
            let used = i128::from(quota.used_bytes.unwrap_or(0).max(0));
            summary.allocated_bytes += i128::from(hard);
            summary.used_bytes += used;
            if hard > 0 {
                summary.limited_used_bytes += used;
            }
            if quota.quota_bytes.unwrap_or(0) > 0 {
                summary.configured_tenants += 1;
            }
            match quota_state(value).0 {
                "danger" => summary.hard_attention += 1,
                "warning" => summary.soft_attention += 1,
                _ => {}
            }
        }
        summary
    }

    /// B123.4 (r9) [S4]: "% of allocated" counts only tenants with a limit: their usage over the sum of their
    /// limits. A tenant without a limit counts in neither, so its usage can't push the figure past 100%.
    fn used_pct(self) -> f64 {
        if self.allocated_bytes > 0 {
            (self.limited_used_bytes as f64 / self.allocated_bytes as f64 * 100.0).max(0.0)
        } else {
            0.0
        }
    }

    fn attention_count(self) -> usize {
        self.soft_attention + self.hard_attention
    }
}

fn next_menu_index(current: usize, count: usize, key: &str) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "ArrowDown" => Some((current + 1) % count),
        "ArrowUp" => Some(current.checked_sub(1).unwrap_or(count - 1)),
        "Home" => Some(0),
        "End" => Some(count - 1),
        _ => None,
    }
}

/// D35: the row menu opens below its trigger unless it doesn't fit between the trigger and the
/// end of the list (the pager) or the visible area. Then it opens above, if that fits or simply
/// has more room. Either way it is placed beside the trigger's block edge, never over it.
fn menu_opens_above(room_below: f64, room_above: f64, needed: f64) -> bool {
    room_below < needed && room_above > room_below
}

fn computed_px(window: &web_sys::Window, element: &web_sys::Element, property: &str) -> f64 {
    window
        .get_computed_style(element)
        .ok()
        .flatten()
        .and_then(|style| style.get_property_value(property).ok())
        .and_then(|value| value.trim().trim_end_matches("px").parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// Measured before the popover is shown (`beforetoggle`), so it never flashes in the wrong place.
/// The closed popover has no box yet, so its height is summed from computed styles: item
/// min-heights (28px, or 44px for touch) plus the popover's padding, border and anchor gap.
fn menu_should_open_above(trigger: &web_sys::HtmlElement, pop: &web_sys::HtmlElement) -> bool {
    let Some(window) = web_sys::window() else {
        return false;
    };
    let mut needed = [
        "padding-top",
        "padding-bottom",
        "border-top-width",
        "border-bottom-width",
    ]
    .iter()
    .map(|property| computed_px(&window, pop, property))
    .sum::<f64>()
        + computed_px(&window, pop, "margin-top").max(computed_px(&window, pop, "margin-bottom"));
    if let Ok(items) = pop.query_selector_all(r#"[role="menuitem"]"#) {
        for idx in 0..items.length() {
            if let Some(item) = items
                .item(idx)
                .and_then(|node| node.dyn_into::<web_sys::Element>().ok())
            {
                needed += computed_px(&window, &item, "min-height");
            }
        }
    }
    let viewport_bottom = window
        .inner_height()
        .ok()
        .and_then(|height| height.as_f64())
        .unwrap_or(f64::MAX);
    let (mut bound_top, mut bound_bottom) = (0.0_f64, viewport_bottom);
    if let Ok(Some(main)) = trigger.closest("main") {
        let rect = main.get_bounding_client_rect();
        bound_top = bound_top.max(rect.top());
        bound_bottom = bound_bottom.min(rect.bottom());
    }
    if let Ok(Some(list)) = trigger.closest(".af-qt-list") {
        bound_bottom = bound_bottom.min(list.get_bounding_client_rect().bottom());
    }
    let rect = trigger.get_bounding_client_rect();
    menu_opens_above(bound_bottom - rect.bottom(), rect.top() - bound_top, needed)
}

fn hide_popover(element: &web_sys::HtmlElement) {
    if let Ok(hide) = js_sys::Reflect::get(element, &"hidePopover".into()) {
        if let Some(hide) = hide.dyn_ref::<js_sys::Function>() {
            let _ = hide.call0(element);
        }
    }
}

fn refresh_quota_draft(draft: &mut FormDraft<Value>, value: &Value) {
    let quota = decode::<UserQuota>(value);
    let amount = quota.quota_bytes.unwrap_or(0);
    draft.apply_server_refresh(json!({"quota": editable_quota(amount)}));
}

fn quota_snapshot(data: Signal<Value>) -> (Memo<Vec<Value>>, Memo<BTreeMap<i64, Value>>) {
    let rows = Memo::new(move |_| grid_rows::<UserQuota>(&data.get()));
    let indexed = Memo::new(move |_| {
        rows.with(|rows| {
            rows.iter()
                .filter_map(|row| Some((row["user_id"].as_i64()?, row.clone())))
                .collect()
        })
    });
    (rows, indexed)
}

#[derive(Clone, Copy)]
struct ReconciliationFence {
    context: crate::state::AppContext,
    busy: RwSignal<bool>,
    sync_ticket: RwSignal<u64>,
    ticket: u64,
    app_epoch: u64,
    server_epoch: u64,
    users_grant: u64,
    transport_epoch: u64,
}

impl ReconciliationFence {
    fn is_current(self, alive: bool) -> bool {
        alive
            && self.busy.try_get_untracked().is_some()
            && self.sync_ticket.try_get_untracked() == Some(self.ticket)
            && self.context.auth_loading.try_get_untracked() == Some(false)
            && self.context.session_epoch.try_get_untracked() == Some(self.app_epoch)
            && self.context.server_epoch.try_get_untracked() == Some(self.server_epoch)
            && self
                .context
                .area_revocation_epoch_untracked(PeerArea::Users)
                == self.users_grant
            && af_web_core::api::current_auth_epoch() == self.transport_epoch
            && !af_web_core::api::auth_revalidation_pending()
            && self.context.is_admin_untracked()
            && self.context.can_write_area_untracked(PeerArea::Users)
    }
}

#[component]
pub fn QuotasTab() -> impl IntoView {
    let context = app();
    view! {
        <section class="af-page af-quotas" data-ui="v2">
            <Show
                when=move || context.is_admin()
                fallback=move || {
                    view! {
                        <div class="af-v2-panel af-v2-panel--pad">
                            <EmptyState
                                icon=IconName::HardDrive
                                title="Common.adminRequired"
                            />
                        </div>
                    }
                }
            >
                <QuotasAdminContent />
            </Show>
        </section>
    }
}

#[component]
fn QuotasAdminContent() -> impl IntoView {
    let context = app();
    let can_read_users = Signal::derive(move || context.can_read_area(PeerArea::Users));
    let quotas = grid_resource(use_api_typed_when::<Records<UserQuota>>(
        can_read_users,
        Signal::derive(|| "/api/v1/admin/quotas".to_string()),
    ));
    poll_resource_when(quotas, 15_000, move || {
        context.can_read_area_untracked(PeerArea::Users)
    });
    let query = RwSignal::new(String::new());
    let page = RwSignal::new(0usize);
    let sync_busy = RwSignal::new(false);
    let sync_ticket = RwSignal::new(0u64);
    let alive = Arc::new(AtomicBool::new(true));
    let cleanup_alive = alive.clone();
    on_cleanup(move || cleanup_alive.store(false, Ordering::SeqCst));
    let alive = StoredValue::new(alive);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Users);
        if !context.can_write_area(PeerArea::Users) {
            sync_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            sync_busy.set(false);
        }
    });
    let (rows, indexed) = quota_snapshot(quotas.data.into());
    let summary = Memo::new(move |_| rows.with(|rows| QuotaSummary::from_rows(rows)));
    let has_loaded = RwSignal::new(false);
    let last_load_scope = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        can_read_users.get_untracked(),
    ));
    Effect::new(move |_| {
        let scope = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            can_read_users.get(),
        );
        let loading = quotas.loading.get();
        let has_error = quotas.error.with(Option::is_some);
        if last_load_scope.get_value() != scope {
            last_load_scope.set_value(scope);
            has_loaded.set(false);
            return;
        }
        if scope.2 && !loading && !has_error {
            has_loaded.set(true);
        }
    });
    let initial_loading = Memo::new(move |_| {
        quotas.loading.get() && !has_loaded.get() && quotas.error.with(Option::is_none)
    });
    let load_failed_empty =
        Memo::new(move |_| !has_loaded.get() && quotas.error.with(Option::is_some));
    let has_query = Signal::derive(move || !query.with(|q| q.trim().is_empty()));
    let show_controls = Memo::new(move |_| {
        should_show_quotas_controls(
            initial_loading.get(),
            load_failed_empty.get(),
            rows.with(Vec::len),
            has_query.get(),
        )
    });
    let filtered = use_worker_rows(
        rows.into(),
        query.into(),
        vec!["username".into(), "user_id".into(), "status".into()],
    );
    // Worker results may briefly refer to a previous snapshot. Keep only
    // tenants in the current authoritative data before paging or rendering.
    let matching = Memo::new(move |_| {
        filtered.with(|matches| {
            indexed.with(|current| {
                matches
                    .iter()
                    .filter_map(|row| row["user_id"].as_i64())
                    .filter(|id| current.contains_key(id))
                    .collect::<Vec<_>>()
            })
        })
    });
    let matching_ids =
        Memo::new(move |_| matching.with(|ids| ids.iter().copied().collect::<BTreeSet<_>>()));
    let page_count =
        Memo::new(move |_| matching.with(|ids| ids.len().div_ceil(QUOTA_PAGE_SIZE).max(1)));
    // Clamp synchronously for display, then persist the clamp so later growth
    // does not unexpectedly jump back to a page that had disappeared.
    let current_page = Memo::new(move |_| page.get().min(page_count.get() - 1));
    Effect::new(move |_| {
        let last_page = page_count.get() - 1;
        if page.get_untracked() > last_page {
            page.set(last_page);
        }
    });
    Effect::new(move |_| {
        query.track();
        page.set(0);
    });
    let visible_ids = Memo::new(move |_| {
        let start = current_page.get() * QUOTA_PAGE_SIZE;
        matching.with(|ids| {
            ids.iter()
                .skip(start)
                .take(QUOTA_PAGE_SIZE)
                .copied()
                .collect::<BTreeSet<_>>()
        })
    });
    let reconcile = move || {
        if sync_busy.get_untracked()
            || context.auth_loading.get_untracked()
            || af_web_core::api::auth_revalidation_pending()
            || !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Users)
        {
            return;
        }
        let users = rows.get_untracked();
        let alive = alive.get_value();
        sync_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = sync_ticket.get_untracked();
        let fence = ReconciliationFence {
            context,
            busy: sync_busy,
            sync_ticket,
            ticket,
            app_epoch: context.session_epoch.get_untracked(),
            server_epoch: context.server_epoch.get_untracked(),
            users_grant: context.area_revocation_epoch_untracked(PeerArea::Users),
            transport_epoch: af_web_core::api::current_auth_epoch(),
        };
        sync_busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(sync_busy, sync_ticket, ticket);
        spawn_local(async move {
            let mut failures = Vec::new();
            for user in users {
                if !fence.is_current(alive.load(Ordering::SeqCst)) {
                    return;
                }
                let Some(id) = user["user_id"].as_i64() else {
                    continue;
                };
                let result = ApiClient
                    .post(&format!("/api/v1/admin/quotas/{id}/refresh"), None)
                    .await;
                if !fence.is_current(alive.load(Ordering::SeqCst))
                    || result.as_ref().is_err_and(|error| {
                        matches!(
                            error.code.as_deref(),
                            Some("SESSION_CHANGED" | "SERVER_CHANGED")
                        )
                    })
                {
                    return;
                }
                if let Err(error) = result {
                    failures.push((text(&user, "username"), error.message));
                }
            }
            if !fence.is_current(alive.load(Ordering::SeqCst)) {
                return;
            }
            quotas.refresh();
            busy_guard.release();
            if failures.is_empty() {
                context.toast(tt(context, "Quota reconciliation completed"), false);
            } else {
                context.toast(
                    tt_with(
                        context,
                        "Quota reconciliation errors: {errors}",
                        &[("errors", &group_failures(&failures))],
                    ),
                    true,
                );
            }
        });
    };
    view! {
        <header class="af-v2-intro">
                <div class="min-w-0">
                    <div class="af-v2-intro-title">
                        <h2>{move || tt(context, "Tabs.quotasHeading")}</h2>
                    </div>
                    <p class="af-v2-lede">
                        {move || tt(
                            context,
                            "Linux setdisk limits and McBrowser storage accounting. Limits round up to the nearest KiB. Soft limits and grace periods appear when reported by the host.",
                        )}
                    </p>
                </div>
                <div class="af-v2-intro-actions">
                    <button
                        type="button"
                        class="af-v2-btn"
                        disabled=move || !can_read_users.get()
                        aria-busy=move || quotas.loading.get().to_string()
                        title=move || quotas_block_reason(context, false).unwrap_or_default()
                        on:click=move |_| {
                            if can_read_users.get_untracked() && !quotas.loading.get_untracked() {
                                quotas.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh quotas")
                    >
                        <Icon name=IconName::RefreshCw />
                        <span>{move || tt(context, "Common.refresh")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn-primary"
                        disabled=move || {
                            sync_busy.get()
                                || quotas.loading.get()
                                || !context.can_write_area(PeerArea::Users)
                        }
                        title=move || quotas_block_reason(context, true).unwrap_or_default()
                        on:click=move |_| reconcile()
                    >
                        <Icon name=IconName::HardDrive />
                        <span>
                            {move || tt(
                                context,
                                if sync_busy.get() {
                                    "Reconciling…"
                                } else {
                                    "Sync / reconcile quotas"
                                },
                            )}
                        </span>
                    </button>
                </div>
            </header>

            <Show when=move || !can_read_users.get()>
                <div role="status" class="af-v2-callout af-qt-callout" data-tone="warn">
                    <Icon name=IconName::TriangleAlert />
                    <span class="af-qt-callout-msg">
                        {move || quotas_block_reason(context, false).unwrap_or_default()}
                    </span>
                </div>
            </Show>

            <Show when=move || can_read_users.get()>
                <Show when=move || quotas.error.with(Option::is_some)>
                    <div role="alert" class="af-v2-callout af-qt-callout" data-tone="bad">
                        <Icon name=IconName::CircleAlert />
                        <span class="af-qt-callout-msg">
                            {move || quotas.error.get().map(|error| tt(context, &error.message))}
                        </span>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm af-qt-callout-action"
                            data-variant="ghost"
                            aria-busy=move || quotas.loading.get().to_string()
                            on:click=move |_| {
                                if can_read_users.get_untracked() && !quotas.loading.get_untracked()
                                {
                                    quotas.refresh();
                                }
                            }
                        >
                            {move || tt(context, "Common.retry")}
                        </button>
                    </div>
                </Show>

                <Show
                    when=move || !initial_loading.get()
                    fallback=move || {
                        view! {
                            <div
                                role="status"
                                class="af-v2-stats af-qt-stats"
                                aria-busy="true"
                                aria-label=move || tt(context, "Common.loading")
                            >
                                <div class="af-v2-stat af-qt-stat-skeleton">
                                    <SkeletonBox class="h-3.5 w-24" />
                                    <SkeletonBox class="h-7 w-28" />
                                    <SkeletonBox class="h-3.5 w-36" />
                                </div>
                                <div class="af-v2-stat af-qt-stat-skeleton">
                                    <SkeletonBox class="h-3.5 w-20" />
                                    <SkeletonBox class="h-7 w-24" />
                                    <SkeletonBox class="h-3.5 w-32" />
                                </div>
                                <div class="af-v2-stat af-qt-stat-skeleton">
                                    <SkeletonBox class="h-3.5 w-32" />
                                    <SkeletonBox class="h-7 w-20" />
                                    <SkeletonBox class="h-3.5 w-36" />
                                </div>
                                <div class="af-v2-stat af-qt-stat-skeleton">
                                    <SkeletonBox class="h-3.5 w-28" />
                                    <SkeletonBox class="h-7 w-12" />
                                    <SkeletonBox class="h-3.5 w-44" />
                                </div>
                            </div>
                        }
                    }
                >
                    // B123.3 (r9) [O3][S2]: a failed load shows a dash in each tile, plus an invisible
                    // (`visibility: hidden`, `aria-hidden`) copy of the tile's sub-line, built from the same
                    // template with zero values (and the meter on Used), so the tile wraps and keeps the
                    // height it has when loaded. D55 (r11): `StatUnavailable` lays a muted "Unavailable"
                    // sub-line over that copy, so the tile says what the dash means and keeps its height.
                    <div class="af-v2-stats af-qt-stats">
                        <div class="af-v2-stat">
                            <div class="af-v2-stat-label">
                                <Icon name=IconName::PieChart />
                                {move || tt(context, "Allocated")}
                            </div>
                            <div
                                class="af-v2-stat-value af-qt-num"
                                class=("af-v2-stat-value--empty", move || load_failed_empty.get())
                            >
                                {move || {
                                    if load_failed_empty.get() {
                                        view! { <span class="af-qt-faint">"—"</span> }.into_any()
                                    } else {
                                        let (num, unit) = split_bytes_display(
                                            summary.get().allocated_bytes as f64,
                                        );
                                        let display_num = if unit.is_empty() {
                                            tt(context, &num)
                                        } else {
                                            num
                                        };
                                        view! {
                                            <span>{display_num}</span>
                                            {(!unit.is_empty()).then(|| {
                                                view! {
                                                    {" "}
                                                    <span class="af-v2-stat-unit">{unit}</span>
                                                }
                                            })}
                                        }
                                        .into_any()
                                    }
                                }}
                            </div>
                            <Show
                                when=move || !load_failed_empty.get()
                                fallback=move || {
                                    view! {
                                        <StatUnavailable>
                                            <div
                                                class="af-v2-stat-sub af-v2-stat-reserve"
                                                aria-hidden="true"
                                            >
                                                {move || tt(context, "Quotas.allocatedSub")}
                                            </div>
                                        </StatUnavailable>
                                    }
                                }
                            >
                                <div class="af-v2-stat-sub">
                                    {move || tt(context, "Quotas.allocatedSub")}
                                </div>
                            </Show>
                        </div>

                        <div class="af-v2-stat">
                            <div class="af-v2-stat-label">
                                <Icon name=IconName::HardDrive />
                                {move || tt(context, "Used")}
                            </div>
                            <div
                                class="af-v2-stat-value af-qt-num"
                                class=("af-v2-stat-value--empty", move || load_failed_empty.get())
                            >
                                {move || {
                                    if load_failed_empty.get() {
                                        view! { <span class="af-qt-faint">"—"</span> }.into_any()
                                    } else {
                                        let (num, unit) =
                                            split_bytes_display(summary.get().used_bytes as f64);
                                        let display_num = if unit.is_empty() {
                                            tt(context, &num)
                                        } else {
                                            num
                                        };
                                        view! {
                                            <span>{display_num}</span>
                                            {(!unit.is_empty()).then(|| {
                                                view! {
                                                    {" "}
                                                    <span class="af-v2-stat-unit">{unit}</span>
                                                }
                                            })}
                                        }
                                        .into_any()
                                    }
                                }}
                            </div>
                            <Show
                                when=move || !load_failed_empty.get()
                                fallback=move || {
                                    view! {
                                        <StatUnavailable>
                                            <div
                                                class="af-v2-meter af-qt-stat-meter af-v2-stat-reserve"
                                                aria-hidden="true"
                                            ></div>
                                            <div
                                                class="af-v2-stat-sub af-v2-stat-reserve"
                                                aria-hidden="true"
                                            >
                                                {move || {
                                                    tt_with(
                                                        context,
                                                        "Quotas.usedOfAllocated",
                                                        &[("pct", "0")],
                                                    )
                                                }}
                                            </div>
                                        </StatUnavailable>
                                    }
                                }
                            >
                                <div class="af-v2-meter af-qt-stat-meter" aria-hidden="true">
                                    <span
                                        class="af-v2-meter-fill"
                                        style:width=move || {
                                            format!(
                                                "{:.1}%",
                                                summary.get().used_pct().clamp(0.0, 100.0)
                                            )
                                        }
                                    ></span>
                                </div>
                                <div class="af-v2-stat-sub">
                                    {move || {
                                        let current = summary.get();
                                        if current.allocated_bytes > 0 {
                                            let pct = format!("{:.0}", current.used_pct());
                                            tt_with(
                                                context,
                                                "Quotas.usedOfAllocated",
                                                &[("pct", &pct)],
                                            )
                                        } else {
                                            tt(context, "Quotas.noHardLimits")
                                        }
                                    }}
                                </div>
                            </Show>
                        </div>

                        <div class="af-v2-stat">
                            <div class="af-v2-stat-label">
                                <Icon name=IconName::Users />
                                {move || tt(context, "Configured tenants")}
                            </div>
                            <div
                                class="af-v2-stat-value af-qt-num"
                                class=("af-v2-stat-value--empty", move || load_failed_empty.get())
                            >
                                {move || {
                                    if load_failed_empty.get() {
                                        view! { <span class="af-qt-faint">"—"</span> }.into_any()
                                    } else {
                                        let current = summary.get();
                                        let configured =
                                            format_count(current.configured_tenants as u64);
                                        let total = format_count(current.total_tenants as u64);
                                        view! {
                                            <span>{configured}</span>
                                            {" "}
                                            <span class="af-v2-stat-unit">
                                                {tt_with(
                                                    context,
                                                    "Quotas.ofTotal",
                                                    &[("total", &total)],
                                                )}
                                            </span>
                                        }
                                        .into_any()
                                    }
                                }}
                            </div>
                            <Show
                                when=move || !load_failed_empty.get()
                                fallback=move || {
                                    view! {
                                        <StatUnavailable>
                                            <div
                                                class="af-v2-stat-sub af-v2-stat-reserve"
                                                aria-hidden="true"
                                            >
                                                {move || tt(context, "Quotas.configuredSub")}
                                            </div>
                                        </StatUnavailable>
                                    }
                                }
                            >
                                <div class="af-v2-stat-sub">
                                    {move || tt(context, "Quotas.configuredSub")}
                                </div>
                            </Show>
                        </div>

                        <div class="af-v2-stat">
                            <div class="af-v2-stat-label">
                                <Icon name=IconName::Gauge />
                                {move || tt(context, "Needs attention")}
                            </div>
                            <div
                                class="af-v2-stat-value af-qt-num"
                                class=("af-v2-stat-value--empty", move || load_failed_empty.get())
                            >
                                {move || {
                                    if load_failed_empty.get() {
                                        view! { <span class="af-qt-faint">"—"</span> }.into_any()
                                    } else {
                                        let count =
                                            format_count(summary.get().attention_count() as u64);
                                        view! { {count} }.into_any()
                                    }
                                }}
                            </div>
                            <Show
                                when=move || !load_failed_empty.get()
                                fallback=move || {
                                    view! {
                                        <StatUnavailable>
                                            <div
                                                class="af-v2-stat-sub af-qt-attention-sub af-v2-stat-reserve"
                                                aria-hidden="true"
                                            >
                                                <span class="af-qt-facts">
                                                    <span class="af-qt-facts-list">
                                                        {move || {
                                                            let sentence = tt_with(
                                                                context,
                                                                "Quotas.attentionSub",
                                                                &[("soft", "0"), ("hard", "0")],
                                                            );
                                                            split_fact_clauses(&sentence)
                                                                .into_iter()
                                                                .map(|clause| {
                                                                    view! {
                                                                        <span class="af-qt-fact">
                                                                            <span>{clause}</span>
                                                                        </span>
                                                                    }
                                                                })
                                                                .collect_view()
                                                        }}
                                                    </span>
                                                </span>
                                            </div>
                                        </StatUnavailable>
                                    }
                                }
                            >
                                <div class="af-v2-stat-sub af-qt-attention-sub">
                                    // [SB9] Each clause wraps as one unit; the "·" between
                                    // clauses is CSS and is clipped at a line start.
                                    // [SB1] (r10) Each clause leads with its own dot (rose for
                                    // the hard limit, amber for the soft limit, none at 0), so
                                    // a wrap never parts a dot from its clause.
                                    <span class="af-qt-facts">
                                        <span class="af-qt-facts-list">
                                            {move || {
                                                let current = summary.get();
                                                let soft =
                                                    format_count(current.soft_attention as u64);
                                                let hard =
                                                    format_count(current.hard_attention as u64);
                                                let sentence = tt_with(
                                                    context,
                                                    "Quotas.attentionSub",
                                                    &[("soft", &soft), ("hard", &hard)],
                                                );
                                                attention_clauses(
                                                    &tt(context, "Quotas.attentionSub"),
                                                    &sentence,
                                                    current.soft_attention,
                                                    current.hard_attention,
                                                )
                                                .into_iter()
                                                .map(|(clause, tone)| {
                                                    view! {
                                                        <span class="af-qt-fact">
                                                            {tone
                                                                .map(|tone| {
                                                                    view! {
                                                                        <span
                                                                            class="af-v2-dot"
                                                                            data-tone=tone
                                                                            aria-hidden="true"
                                                                        ></span>
                                                                    }
                                                                })}
                                                            <span>{clause}</span>
                                                        </span>
                                                    }
                                                })
                                                .collect_view()
                                            }}
                                        </span>
                                    </span>
                                </div>
                            </Show>
                        </div>
                    </div>
                </Show>

                <section class="af-v2-panel af-v2-panel--pad af-qt-panel">
                    <div class="af-v2-panel-head">
                        <h3>
                            <span>{move || tt(context, "Quotas.tenantsHeading")}</span>
                            <Show when=move || !initial_loading.get() && !load_failed_empty.get()>
                                <span class="af-v2-meta af-v2-panel-count">
                                    {move || {
                                        let count = rows.with(Vec::len);
                                        if count == 1 {
                                            tt(context, "Quotas.recordCountOne")
                                        } else {
                                            let formatted = format_count(count as u64);
                                            tt_with(
                                                context,
                                                "Quotas.recordCount",
                                                &[("count", &formatted)],
                                            )
                                        }
                                    }}
                                </span>
                            </Show>
                        </h3>
                    </div>

                    <Show when=move || show_controls.get()>
                        <div class="af-v2-toolbar">
                            <div class="af-v2-input-wrap af-qt-search">
                                <Icon name=IconName::Search />
                                <input
                                    type="search"
                                    aria-label=move || {
                                        tt(context, "Search tenants, IDs or quota status")
                                    }
                                    placeholder=move || {
                                        tt(context, "Search tenants, IDs or quota status")
                                    }
                                    prop:value=move || query.get()
                                    on:input=move |event| query.set(event_target_value(&event))
                                />
                            </div>
                        </div>
                    </Show>

                    <Show when=move || initial_loading.get()>
                        <div class="af-qt-skeleton-list" aria-hidden="true">
                            <SkeletonBox class="h-14 w-full" />
                            <SkeletonBox class="h-14 w-full" />
                            <SkeletonBox class="h-14 w-full" />
                            <SkeletonBox class="h-14 w-full" />
                        </div>
                    </Show>

                    // [D29] The head lives inside the list so head and rows share one
                    // set of column tracks (CSS subgrid): the actions track is sized
                    // by its content in every locale and never pushes "⋯" out.
                    <div class="af-qt-list">
                        <Show when=move || !matching.with(Vec::is_empty)>
                            <div class="af-qt-head" aria-hidden="true">
                                <span>{move || tt(context, "Quotas.colTenant")}</span>
                                <span>{move || tt(context, "Quotas.colUsage")}</span>
                                <span>{move || tt(context, "Status")}</span>
                                <span>{move || tt(context, "Quotas.colSoftLimit")}</span>
                                <span>{move || tt(context, "Quotas.colGrace")}</span>
                                <span class="af-qt-col-scan">
                                    {move || tt(context, "Quotas.colLastScan")}
                                </span>
                                <span></span>
                            </div>
                        </Show>
                        <For
                            each=move || {
                                let mut ids = matching.get();
                                matching_ids.with(|matches| {
                                    rows.with(|rows| {
                                        ids.extend(
                                            rows.iter()
                                                .filter_map(|row| row["user_id"].as_i64())
                                                .filter(|id| !matches.contains(id)),
                                        );
                                    });
                                });
                                ids
                            }
                            key=|id| *id
                            children=move |id| {
                                let row = Signal::derive(move || {
                                    indexed
                                        .with(|rows| rows.get(&id).cloned().unwrap_or(Value::Null))
                                });
                                let visible = Signal::derive(move || {
                                    visible_ids.with(|ids| ids.contains(&id))
                                });
                                view! { <QuotaRow row quotas sync_busy visible /> }
                            }
                        />
                    </div>

                    <Show when=move || !initial_loading.get() && matching.with(Vec::is_empty)>
                        <EmptyState
                            icon=IconName::HardDrive
                            title=Signal::derive(move || {
                                quotas_empty_state_keys(load_failed_empty.get(), has_query.get())
                                    .0
                                    .to_owned()
                            })
                            description=Signal::derive(move || {
                                quotas_empty_state_keys(load_failed_empty.get(), has_query.get())
                                    .1
                                    .to_owned()
                            })
                        />
                    </Show>

                    {
                        let show_pager = Memo::new(move |_| {
                            should_show_quotas_pager(show_controls.get(), matching.with(Vec::len))
                        });
                        view! {
                            <div
                                role=move || show_pager.get().then_some("navigation")
                                aria-label=move || {
                                    show_pager.get().then(|| tt(context, "Tabs.quotasHeading"))
                                }
                                class=move || {
                                    if show_pager.get() {
                                        "af-v2-pager af-v2-panel-foot"
                                    } else {
                                        "sr-only"
                                    }
                                }
                            >
                                <p role="status" class="af-v2-pager-status">
                                    // `current_page` derives from `page_count`: read the count first, or a
                                    // change that leaves the page number alone never re-renders this.
                                    {move || {
                                        let visible_controls = show_controls.get();
                                        if !visible_controls {
                                            return String::new();
                                        }
                                        let count = matching.with(Vec::len);
                                        let count_str = format_count(count as u64);
                                        let records = tt_with(
                                            context,
                                            "{count} matching records",
                                            &[("count", &count_str)],
                                        );
                                        let page_label = (count > 0).then(|| {
                                            let pages = format_count(page_count.get() as u64);
                                            let page_num =
                                                format_count((current_page.get() + 1) as u64);
                                            tt_with(
                                                context,
                                                "Page {page} of {pages}",
                                                &[("page", &page_num), ("pages", &pages)],
                                            )
                                        });
                                        quotas_live_status_text(
                                            visible_controls,
                                            count,
                                            page_label.as_deref(),
                                            &records,
                                        )
                                    }}
                                </p>
                                <Show when=move || show_pager.get()>
                                    <div class="af-v2-pager-actions">
                                        <button
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            data-variant="ghost"
                                            disabled=move || current_page.get() == 0
                                            on:click=move |_| {
                                                page.set(
                                                    current_page.get_untracked().saturating_sub(1),
                                                )
                                            }
                                        >
                                            <Icon name=IconName::ChevronLeft />
                                            <span>{move || tt(context, "Previous")}</span>
                                        </button>
                                        <button
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            data-variant="ghost"
                                            disabled=move || {
                                                let pages = page_count.get();
                                                current_page.get() + 1 >= pages
                                            }
                                            on:click=move |_| {
                                                page.set(
                                                    (current_page.get_untracked() + 1)
                                                        .min(page_count.get_untracked() - 1),
                                                )
                                            }
                                        >
                                            <span>{move || tt(context, "Next")}</span>
                                            <Icon name=IconName::ChevronRight />
                                        </button>
                                    </div>
                                </Show>
                            </div>
                        }
                    }
                </section>
            </Show>
    }
}

#[component]
fn QuotaRow(
    row: Signal<Value>,
    quotas: ApiResource,
    sync_busy: RwSignal<bool>,
    visible: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(json!({"quota": ""})));
    let busy = RwSignal::new(false);
    let row_ticket = RwSignal::new(0u64);
    let editor_open = RwSignal::new(false);
    let show_validation_error = RwSignal::new(false);
    let menu_open = RwSignal::new(false);
    let dom_id = NEXT_QUOTA_DOM_ID.fetch_add(1, Ordering::Relaxed);
    let edit_id = StoredValue::new(format!("af-qt-edit-{dom_id}"));
    let input_id = StoredValue::new(format!("af-qt-input-{dom_id}"));
    let error_id = StoredValue::new(format!("af-qt-error-{dom_id}"));
    let menu_id = StoredValue::new(format!("af-qt-menu-{dom_id}"));
    let name_id = StoredValue::new(format!("af-qt-name-{dom_id}"));
    let menu_trigger_ref = NodeRef::<leptos::html::Button>::new();
    let menu_popover_ref = NodeRef::<leptos::html::Div>::new();

    on_cleanup(move || {
        let _ = menu_open.try_set(false);
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Users);
        if let Some(pop) = menu_popover_ref.get_untracked() {
            hide_popover(&pop);
        }
        menu_open.set(false);
        if !context.can_write_area(PeerArea::Users) {
            row_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        if !visible.get() {
            if let Some(pop) = menu_popover_ref.get_untracked() {
                hide_popover(&pop);
            }
            menu_open.set(false);
        }
    });
    Effect::new(move |_| {
        let value = row.get();
        if !value.is_null() {
            draft.update(|d| refresh_quota_draft(d, &value));
        }
    });

    let save = Callback::new(move |()| {
        if busy.get_untracked()
            || sync_busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Users)
        {
            return;
        }
        let Some(id) = row.get_untracked()["user_id"].as_i64() else {
            return;
        };
        let sent = draft_value(draft);
        let Some(amount) = quota_input_bytes(&text(&sent, "quota")) else {
            show_validation_error.set(true);
            context.toast(tt(context, "Quotas.invalidAmount"), true);
            return;
        };
        show_validation_error.set(false);
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let users_grant = context.area_revocation_epoch_untracked(PeerArea::Users);
        row_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = row_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(busy, row_ticket, ticket);
        spawn_local(async move {
            let payload = json!({"quota_bytes": amount, "source": "manual"});
            let result = ApiClient
                .put(&format!("/api/v1/admin/quotas/{id}"), Some(&payload))
                .await;
            if busy.try_get_untracked().is_none()
                || row_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Users) != users_grant
                || !context.can_write_area_untracked(PeerArea::Users)
            {
                return;
            }
            match result {
                Ok(_) => {
                    draft.update(|d| {
                        let _ = d.acknowledge_saved(&sent, sent.clone());
                    });
                    quotas.refresh();
                    context.toast(
                        tt(context, "Quota saved and filesystem enforcement updated"),
                        false,
                    );
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    });

    let refresh = move || {
        if let Some(pop) = menu_popover_ref.get_untracked() {
            hide_popover(&pop);
        }
        if let Some(trigger) = menu_trigger_ref.get_untracked() {
            let _ = trigger.focus();
        }
        if busy.get_untracked()
            || sync_busy.get_untracked()
            || !context.can_write_area_untracked(PeerArea::Users)
        {
            return;
        }
        let Some(id) = row.get_untracked()["user_id"].as_i64() else {
            return;
        };
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let users_grant = context.area_revocation_epoch_untracked(PeerArea::Users);
        row_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = row_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(busy, row_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(&format!("/api/v1/admin/quotas/{id}/refresh"), None)
                .await;
            if busy.try_get_untracked().is_none()
                || row_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Users) != users_grant
                || !context.can_write_area_untracked(PeerArea::Users)
            {
                return;
            }
            match result {
                Ok(_) => {
                    quotas.refresh();
                    context.toast(tt(context, "Disk usage reconciled"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    };

    let percentage = Signal::derive(move || row.with(quota_percentage));
    let status_info = row_status_memo(visible, row, move |raw_label| {
        fmt_label(&tt(context, raw_label))
    });
    let show_error = Memo::new(move |_| {
        let revealed = show_validation_error.get();
        let is_dirty = draft.with(FormDraft::is_dirty);
        if !revealed || !is_dirty {
            return false;
        }
        let raw = text(&draft_value(draft), "quota");
        should_show_quota_error(revealed, is_dirty, &raw)
    });

    view! {
        // Filtering and paging hide controls, while this keyed row retains its
        // draft, expansion state, and pending save until the tenant disappears
        // or the view ends.
        <Show when=move || visible.get()>
            <div
                class=move || {
                    if editor_open.get() {
                        "af-qt-item af-qt-item--open"
                    } else {
                        "af-qt-item"
                    }
                }
                data-quota-row="true"
            >
                <div class="af-qt-row">
                    <div class="af-qt-who">
                        <span class="af-v2-avatar af-v2-avatar--md" aria-hidden="true">
                            {move || row.with(|v| avatar_initial(&text(v, "username")))}
                        </span>
                        <div class="af-qt-who-text">
                            <h3 id=name_id.get_value() class="af-qt-name">
                                {move || row.with(|v| text(v, "username"))}
                                <span class="sr-only">
                                    {move || row.with(|v| format!(" · #{}", text(v, "user_id")))}
                                </span>
                            </h3>
                            <p class="af-qt-sub" aria-hidden="true">
                                {move || {
                                    row.with(|v| {
                                        let id_str = text(v, "user_id");
                                        let raw_source = text(v, "source");
                                        let source = if raw_source.trim().is_empty() {
                                            String::new()
                                        } else {
                                            fmt_label(&tt(context, raw_source.trim()))
                                        };
                                        format_tenant_sub(&id_str, &source)
                                    })
                                }}
                            </p>
                            {move || {
                                row.with(|v| {
                                    let raw_source = text(v, "source");
                                    let source = if raw_source.trim().is_empty() {
                                        String::new()
                                    } else {
                                        fmt_label(&tt(context, raw_source.trim()))
                                    };
                                    format_sr_source_label(&tt(context, "Source"), &source)
                                        .map(|label| view! { <span class="sr-only">{label}</span> })
                                })
                            }}
                            <Show when=move || {
                                !editor_open.get() && draft.with(FormDraft::is_dirty)
                            }>
                                <p class="af-qt-collapsed-draft" role="status">
                                    <span
                                        class="af-v2-dot"
                                        data-tone=move || if busy.get() { "accent" } else { "warn" }
                                        aria-hidden="true"
                                    ></span>
                                    <span>
                                        {move || {
                                            if busy.get() {
                                                tt(context, "Common.saving")
                                            } else {
                                                tt(context, "Quotas.unsavedChange")
                                            }
                                        }}
                                    </span>
                                </p>
                            </Show>
                        </div>
                    </div>

                    <div class="af-qt-usage">
                        <div class="af-qt-usage-head">
                            <span class="af-qt-usage-amounts">
                                <b class="af-qt-num">
                                    {move || {
                                        row.with(|v| {
                                            format_quota_bytes(
                                                v["used_bytes"].as_f64().unwrap_or(0.0).max(0.0),
                                            )
                                        })
                                    }}
                                </b>
                                {move || {
                                    row.with(|v| {
                                        let hard = v["quota_bytes"].as_f64().unwrap_or(0.0);
                                        if hard > 0.0 {
                                            let limit = format_quota_bytes(hard);
                                            format!(
                                                " {}",
                                                tt_with(
                                                    context,
                                                    "Quotas.ofLimit",
                                                    &[("limit", &limit)],
                                                )
                                            )
                                        } else {
                                            // B123.5: no limit; Status already says "Not configured".
                                            format!(" {}", tt(context, "used"))
                                        }
                                    })
                                }}
                            </span>
                            <span
                                class="af-qt-pct af-qt-num"
                                data-empty=move || {
                                    row.with(|v| v["quota_bytes"].as_i64().unwrap_or(0) <= 0)
                                        .then_some("true")
                                }
                            >
                                {move || {
                                    if row.with(|v| v["quota_bytes"].as_i64().unwrap_or(0) > 0) {
                                        format!("{:.1}%", percentage.get())
                                    } else {
                                        "—".to_owned()
                                    }
                                }}
                            </span>
                        </div>
                        <div
                            role="progressbar"
                            aria-label=move || {
                                row.with(|v| {
                                    tt_with(
                                        context,
                                        "{user} storage utilization",
                                        &[("user", &text(v, "username"))],
                                    )
                                })
                            }
                            aria-valuemin="0"
                            aria-valuemax="100"
                            aria-valuenow=move || percentage.get().min(100.0)
                            aria-valuetext=move || {
                                tt_with(
                                    context,
                                    "{pct}% used",
                                    &[("pct", &format!("{:.1}", percentage.get()))],
                                )
                            }
                            class="af-v2-meter"
                            data-tone=move || {
                                let kind = status_info.with(|(kind, _)| *kind);
                                let hard = row.with(|v| v["quota_bytes"].as_i64().unwrap_or(0));
                                meter_tone_for(kind, hard)
                            }
                        >
                            <span
                                class="af-v2-meter-fill"
                                style:width=move || {
                                    format!("{:.1}%", percentage.get().clamp(0.0, 100.0))
                                }
                            ></span>
                        </div>
                    </div>

                    <div class="af-qt-status">
                        {move || {
                            let (kind, label) = status_info.get();
                            match kind {
                                QuotaStatusKind::Bad => view! {
                                    <span class="af-v2-chip af-qt-status-chip" data-tone="bad">
                                        {label}
                                    </span>
                                }
                                .into_any(),
                                QuotaStatusKind::Warn => view! {
                                    <span class="af-v2-chip af-qt-status-chip" data-tone="warn">
                                        {label}
                                    </span>
                                }
                                .into_any(),
                                QuotaStatusKind::Plain => {
                                    view! { <span class="af-qt-status-plain">{label}</span> }
                                        .into_any()
                                }
                                QuotaStatusKind::Faint => {
                                    view! { <span class="af-qt-faint">{label}</span> }.into_any()
                                }
                            }
                        }}
                    </div>

                    <div class="af-qt-soft af-qt-num">
                        <span class="sr-only">
                            {move || format_sr_cell_label(&tt(context, "Quotas.colSoftLimit"))}
                        </span>
                        {move || {
                            row.with(|v| match v["soft_limit_bytes"].as_f64() {
                                Some(soft) if soft > 0.0 => {
                                    view! { <span>{format_quota_bytes(soft)}</span> }.into_any()
                                }
                                _ => view! {
                                    <span class="af-qt-faint">
                                        {tt(context, "Not reported")}
                                    </span>
                                }
                                .into_any(),
                            })
                        }}
                    </div>

                    <div class="af-qt-grace">
                        <span class="sr-only">
                            {move || format_sr_cell_label(&tt(context, "Quotas.colGrace"))}
                        </span>
                        {move || {
                            row.with(|v| {
                                let raw = v["grace_status"]
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty());
                                match raw {
                                    Some(grace) => {
                                        view! { <span>{tt(context, grace)}</span> }.into_any()
                                    }
                                    None => view! {
                                        <span class="af-qt-faint">
                                            {tt(context, "Not reported")}
                                        </span>
                                    }
                                    .into_any(),
                                }
                            })
                        }}
                    </div>

                    <div class="af-qt-scan af-qt-col-scan af-qt-faint af-qt-num">
                        <span class="sr-only">
                            {move || format_sr_cell_label(&tt(context, "Quotas.colLastScan"))}
                        </span>
                        {move || {
                            row.with(|v| {
                                let raw = text(v, "updated_at");
                                if raw.trim().is_empty() {
                                    tt(context, "Not reported")
                                } else {
                                    fmt_time(context, &raw)
                                }
                            })
                        }}
                    </div>

                    <div class="af-qt-meta-sm af-qt-facts">
                        {move || {
                            row.with(|v| {
                                let soft = v["soft_limit_bytes"]
                                    .as_f64()
                                    .filter(|val| *val > 0.0)
                                    .map(format_quota_bytes)
                                    .unwrap_or_else(|| tt(context, "Not reported"));
                                let grace = v["grace_status"]
                                    .as_str()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(|s| tt(context, s))
                                    .unwrap_or_else(|| tt(context, "Not reported"));
                                let template = tt(context, "Quotas.compactMeta");
                                let (first, second) =
                                    split_compact_meta_pairs(&template, &soft, &grace);
                                view! {
                                    <span class="af-qt-facts-list">
                                        <span class="af-qt-fact">{first}</span>
                                        {second
                                            .map(|pair| {
                                                view! { <span class="af-qt-fact">{pair}</span> }
                                            })}
                                    </span>
                                }
                            })
                        }}
                    </div>

                    <div class="af-qt-acts">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm af-qt-edit-btn"
                            data-variant="ghost"
                            aria-expanded=move || editor_open.get().to_string()
                            aria-controls=move || editor_open.get().then(|| edit_id.get_value())
                            aria-describedby=name_id.get_value()
                            on:click=move |_| editor_open.update(|open| *open = !*open)
                        >
                            <Icon name=IconName::Pen />
                            <span>{move || tt(context, "Quotas.editLimit")}</span>
                        </button>

                        <span
                            class="af-v2-popover-anchor"
                            on:focusout=move |event: web_sys::FocusEvent| {
                                if !menu_open.get_untracked() {
                                    return;
                                }
                                let Some(next) = event
                                    .related_target()
                                    .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
                                else {
                                    return;
                                };
                                let in_popover = menu_popover_ref
                                    .get_untracked()
                                    .is_some_and(|pop| pop.contains(Some(&next)));
                                let in_trigger = menu_trigger_ref
                                    .get_untracked()
                                    .is_some_and(|btn| btn.contains(Some(&next)));
                                if !in_popover && !in_trigger {
                                    if let Some(pop) = menu_popover_ref.get_untracked() {
                                        hide_popover(&pop);
                                    }
                                }
                            }
                        >
                            <button
                                node_ref=menu_trigger_ref
                                type="button"
                                class="af-v2-icon-btn af-v2-icon-btn--sm"
                                popovertarget=menu_id.get_value()
                                aria-haspopup="menu"
                                aria-expanded=move || menu_open.get().to_string()
                                aria-controls=menu_id.get_value()
                                aria-label=move || {
                                    row.with(|v| {
                                        tt_with(
                                            context,
                                            "More actions for {name}",
                                            &[("name", &text(v, "username"))],
                                        )
                                    })
                                }
                                title=move || {
                                    row.with(|v| {
                                        tt_with(
                                            context,
                                            "More actions for {name}",
                                            &[("name", &text(v, "username"))],
                                        )
                                    })
                                }
                            >
                                <Icon name=IconName::MoreHorizontal />
                            </button>
                            <div
                                node_ref=menu_popover_ref
                                id=menu_id.get_value()
                                popover="auto"
                                role="menu"
                                tabindex="-1"
                                aria-label=move || {
                                    row.with(|v| {
                                        tt_with(
                                            context,
                                            "More actions for {name}",
                                            &[("name", &text(v, "username"))],
                                        )
                                    })
                                }
                                class="af-v2-popover af-qt-menu"
                                on:beforetoggle=move |event: web_sys::Event| {
                                    let opening =
                                        js_sys::Reflect::get(&event, &"newState".into())
                                            .ok()
                                            .and_then(|val| val.as_string())
                                            .is_some_and(|state| state == "open");
                                    if !opening {
                                        return;
                                    }
                                    let (Some(pop), Some(trigger)) = (
                                        menu_popover_ref.get_untracked(),
                                        menu_trigger_ref.get_untracked(),
                                    ) else {
                                        return;
                                    };
                                    let placement = if menu_should_open_above(&trigger, &pop) {
                                        "above"
                                    } else {
                                        "below"
                                    };
                                    let _ = pop.set_attribute("data-placement", placement);
                                }
                                on:toggle=move |event: web_sys::Event| {
                                    let is_open = js_sys::Reflect::get(&event, &"newState".into())
                                        .ok()
                                        .and_then(|val| val.as_string())
                                        .is_some_and(|state| state == "open");
                                    menu_open.set(is_open);
                                    if is_open {
                                        if let Some(pop) = menu_popover_ref.get_untracked() {
                                            if let Ok(Some(item)) = pop.query_selector(
                                                r#"[role="menuitem"]:not(:disabled)"#,
                                            ) {
                                                if let Ok(el) = item.dyn_into::<web_sys::HtmlElement>()
                                                {
                                                    let _ = el.focus();
                                                }
                                            }
                                        }
                                    }
                                }
                                on:keydown=move |event: web_sys::KeyboardEvent| {
                                    let key = event.key();
                                    if key == "Escape" {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        if let Some(pop) = menu_popover_ref.get_untracked() {
                                            hide_popover(&pop);
                                        }
                                        if let Some(trigger) = menu_trigger_ref.get_untracked() {
                                            let _ = trigger.focus();
                                        }
                                        return;
                                    }
                                    let Some(pop) = menu_popover_ref.get_untracked() else {
                                        return;
                                    };
                                    let Ok(nodes) = pop.query_selector_all(
                                        r#"[role="menuitem"]:not(:disabled)"#,
                                    ) else {
                                        return;
                                    };
                                    let items: Vec<web_sys::HtmlElement> = (0..nodes.length())
                                        .filter_map(|idx| {
                                            nodes.item(idx)?.dyn_into::<web_sys::HtmlElement>().ok()
                                        })
                                        .collect();
                                    let active_el = web_sys::window()
                                        .and_then(|w| w.document())
                                        .and_then(|d| d.active_element());
                                    let current = active_el
                                        .as_ref()
                                        .and_then(|el| {
                                            items.iter().position(|item| {
                                                item.unchecked_ref::<web_sys::Element>() == el
                                            })
                                        })
                                        .unwrap_or(0);
                                    if let Some(next_idx) = next_menu_index(current, items.len(), &key) {
                                        event.prevent_default();
                                        let _ = items[next_idx].focus();
                                    }
                                }
                            >
                                <button
                                    type="button"
                                    role="menuitem"
                                    class="af-qt-menu-item"
                                    disabled=move || {
                                        busy.get()
                                            || sync_busy.get()
                                            || !context.can_write_area(PeerArea::Users)
                                    }
                                    title=move || quotas_block_reason(context, true).unwrap_or_default()
                                    on:click=move |_| refresh()
                                >
                                    <Icon name=IconName::HardDrive />
                                    <span>{move || tt(context, "Scan Disk")}</span>
                                </button>
                            </div>
                        </span>
                    </div>
                </div>

                <Show when=move || editor_open.get()>
                    <div id=edit_id.get_value() class="af-qt-edit">
                        <div class="af-v2-field">
                            <label for=input_id.get_value()>
                                {move || tt(context, "Allocated disk space")}
                            </label>
                            <input
                                id=input_id.get_value()
                                class="af-v2-input af-qt-num"
                                type="text"
                                autocomplete="off"
                                placeholder=move || tt(context, "Quotas.amountExample")
                                disabled=move || {
                                    sync_busy.get() || !context.can_write_area(PeerArea::Users)
                                }
                                aria-invalid=move || show_error.get().then_some("true")
                                aria-describedby=move || {
                                    show_error.get().then(|| error_id.get_value())
                                }
                                prop:value=move || text(&draft_value(draft), "quota")
                                on:input=move |event| {
                                    show_validation_error.set(false);
                                    edit(draft, "quota", json!(event_target_value(&event)));
                                }
                                on:blur=move |_| {
                                    if draft.with_untracked(FormDraft::is_dirty) {
                                        let current = draft.with_untracked(|d| {
                                            d.value().unwrap_or(Value::Null)
                                        });
                                        if quota_input_bytes(&text(&current, "quota")).is_none() {
                                            show_validation_error.set(true);
                                        }
                                    }
                                }
                            />
                        </div>

                        <div class="af-qt-edit-btns">
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-tone="accent"
                                disabled=move || {
                                    busy.get()
                                        || sync_busy.get()
                                        || !context.can_write_area(PeerArea::Users)
                                        || !draft.with(FormDraft::is_dirty)
                                }
                                // [CS2] An invalid value disables Apply with aria-disabled,
                                // not `disabled`: Tab from the field still lands here and
                                // the inline alert is announced instead of focus dropping.
                                aria-disabled=move || show_error.get().then_some("true")
                                title=move || quotas_block_reason(context, true).unwrap_or_default()
                                on:click=move |_| {
                                    if !show_error.get_untracked() {
                                        save.run(());
                                    }
                                }
                            >
                                {move || {
                                    if busy.get() {
                                        tt(context, "Common.saving")
                                    } else {
                                        tt(context, "Apply Quota")
                                    }
                                }}
                            </button>
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-variant="ghost"
                                disabled=move || busy.get() || !draft.with(FormDraft::is_dirty)
                                on:click=move |_| {
                                    show_validation_error.set(false);
                                    draft.update(FormDraft::reset);
                                }
                            >
                                {move || tt(context, "Common.discardChanges")}
                            </button>
                            <Show when=move || !show_error.get()>
                                <span
                                    role="status"
                                    class="af-qt-draft-state"
                                    data-dirty=move || {
                                        draft.with(FormDraft::is_dirty).then_some("true")
                                    }
                                >
                                    {move || {
                                        if draft.with(FormDraft::is_dirty) {
                                            tt(context, "Quotas.unsavedHint")
                                        } else {
                                            tt(context, "Quotas.unitsHint")
                                        }
                                    }}
                                </span>
                            </Show>
                        </div>

                        <Show when=move || show_error.get()>
                            <p id=error_id.get_value() class="af-qt-field-error" role="alert">
                                {move || tt(context, "Quotas.invalidAmount")}
                            </p>
                        </Show>

                        <p class="af-qt-exact af-qt-facts">
                            <span class="af-qt-facts-list">
                            <span class="af-qt-fact">
                                {move || tt(context, "Quotas.exactLimit")}
                                ": "
                                <b class="af-qt-num">
                                    {move || {
                                        row.with(|v| {
                                            let exact =
                                                v["quota_bytes"].as_i64().unwrap_or_default().max(0)
                                                    as u64;
                                            format!("{} B", format_count(exact))
                                        })
                                    }}
                                </b>
                            </span>
                            <span class="af-qt-fact">
                                {move || {
                                    row.with(|v| {
                                        let raw = text(v, "updated_at");
                                        let time = if raw.trim().is_empty() {
                                            tt(context, "Not reported")
                                        } else {
                                            fmt_time(context, &raw)
                                        };
                                        tt_with(context, "Last scan: {time}", &[("time", &time)])
                                    })
                                }}
                            </span>
                            </span>
                        </p>
                    </div>
                </Show>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_editor_round_trips_exact_bytes_and_respects_unit_systems() {
        for value in [1, 1000, 1024, 4_i64 << 40, (4_i64 << 40) + 1, i64::MAX] {
            assert_eq!(quota_input_bytes(&editable_quota(value)), Some(value));
        }
        assert_eq!(editable_quota(4_i64 << 40), "4 TiB");
        assert_eq!(quota_input_bytes("1.5 TB"), Some(1_500_000_000_000));
        assert_eq!(quota_input_bytes("1,5 TiB"), Some(3_i64 << 39));
        for input in [
            "",
            "1",
            "2.5 B",
            "-4 GB",
            "0 TB",
            "inf",
            "1,2.3 GB",
            "9223372036854775808B",
        ] {
            assert_eq!(quota_input_bytes(input), None);
        }
        assert_eq!(
            quota_state(
                &json!({"used_bytes":70,"quota_bytes":100,"soft_limit_bytes":65,"status":"warning"})
            ),
            ("warning", "warning")
        );
    }

    #[test]
    fn repeated_failures_are_reported_once_with_everyone_affected() {
        let failures = [
            ("alex".to_string(), "Quota backend unavailable".to_string()),
            ("maya".to_string(), "Quota backend unavailable".to_string()),
            ("sam".to_string(), "Disk scan timed out".to_string()),
        ];
        assert_eq!(
            group_failures(&failures),
            "alex, maya: Quota backend unavailable; sam: Disk scan timed out"
        );
        assert_eq!(group_failures(&[]), "");
    }

    #[test]
    fn thousand_tenant_snapshot_is_read_once_per_refresh_not_per_row() {
        use std::sync::atomic::AtomicUsize;
        let owner = Owner::new();
        owner.with(|| {
            let source = RwSignal::new(json!({"quotas": (1..=1000).map(|id| {
                json!({"user_id":id,"username":format!("tenant-{id}"),"quota_bytes":1000,"used_bytes":id})
            }).collect::<Vec<_>>()}));
            let reads = Arc::new(AtomicUsize::new(0));
            let tracked_reads = reads.clone();
            let (rows, indexed) = quota_snapshot(Signal::derive(move || {
                tracked_reads.fetch_add(1, Ordering::SeqCst);
                source.get()
            }));
            for id in 1..=1000 {
                indexed.with_untracked(|rows| assert_eq!(rows[&id]["used_bytes"], id));
            }
            assert_eq!(rows.with_untracked(Vec::len), 1000);
            assert_eq!(reads.load(Ordering::SeqCst), 1);
            let mut draft = FormDraft::new(json!({"quota":"1000B"}));
            draft.edit("quota", json!("2GB")).unwrap();
            source.update(|value| value["quotas"][0]["quota_bytes"] = json!(4000));
            for id in 1..=1000 {
                indexed.with_untracked(|rows| assert_eq!(rows[&id]["user_id"], id));
            }
            indexed.with_untracked(|rows| {
                assert_eq!(rows[&1]["quota_bytes"], 4000);
                refresh_quota_draft(&mut draft, &rows[&1]);
            });
            assert_eq!(draft.value().unwrap()["quota"], "2GB");
            assert_eq!(reads.load(Ordering::SeqCst), 2);
        });
    }

    #[test]
    fn hundred_gib_quota_initializes_exact_bytes_after_grid_round_trip() {
        let amount = 107_374_182_400_i64;
        let rows = grid_rows::<UserQuota>(
            &json!([{"user_id": 9, "quota_bytes": amount, "used_bytes": amount / 4}]),
        );
        let mut draft = FormDraft::new(json!({"quota": ""}));
        refresh_quota_draft(&mut draft, &rows[0]);
        assert_eq!(draft.value().unwrap()["quota"], "100 GiB");
        assert_eq!(quota_percentage(&rows[0]), 25.0);
        draft.edit("quota", json!("200GB")).unwrap();
        refresh_quota_draft(&mut draft, &rows[0]);
        assert_eq!(draft.value().unwrap()["quota"], "200GB");
    }

    #[test]
    fn storage_percentage_preserves_overage_for_the_accessible_description() {
        assert_eq!(
            quota_percentage(&json!({"quota_bytes":100,"used_bytes":25})),
            25.0
        );
        assert_eq!(
            quota_percentage(&json!({"quota_bytes":100,"used_bytes":150})),
            150.0
        );
        assert_eq!(
            quota_percentage(&json!({"quota_bytes":100,"used_bytes":-1})),
            0.0
        );
    }

    #[test]
    fn unconfigured_or_legacy_quotas_do_not_divide_by_zero() {
        for value in [
            Value::Null,
            json!({"quota_bytes":0,"used_bytes":10}),
            json!({"quota_bytes":-1,"used_bytes":10}),
            json!({"quota_bytes":"unknown","used_bytes":10}),
        ] {
            assert_eq!(quota_percentage(&value), 0.0);
        }
        assert_eq!(quota_percentage(&json!({"quota_bytes":100})), 0.0);
    }

    #[test]
    fn summary_aggregates_allocation_usage_and_attention_counts() {
        let rows = vec![
            json!({"user_id":1,"quota_bytes":4000,"used_bytes":1000,"configured":true,"status":"active"}),
            json!({"user_id":2,"quota_bytes":2000,"used_bytes":1700,"soft_limit_bytes":1600,"configured":true,"status":"warning"}),
            json!({"user_id":3,"quota_bytes":2000,"used_bytes":2000,"configured":true,"status":"active"}),
            json!({"user_id":4,"quota_bytes":0,"used_bytes":0,"configured":false,"status":""}),
            json!({"user_id":5,"quota_bytes":0,"used_bytes":128,"configured":true,"status":"active"}),
        ];
        let summary = QuotaSummary::from_rows(&rows);
        assert_eq!(summary.total_tenants, 5);
        assert_eq!(summary.configured_tenants, 3);
        assert_eq!(summary.allocated_bytes, 8000);
        assert_eq!(summary.used_bytes, 4828);
        // B123.4 (r9): tenant 5 has no limit, so its 128 bytes stay out of "% of allocated" (4700 / 8000).
        assert_eq!(summary.limited_used_bytes, 4700);
        assert_eq!(summary.soft_attention, 1);
        assert_eq!(summary.hard_attention, 1);
        assert_eq!(summary.attention_count(), 2);
        assert!((summary.used_pct() - 58.75).abs() < 0.01);

        let warn_only = QuotaSummary::from_rows(&rows[..2]);
        assert_eq!((warn_only.soft_attention, warn_only.hard_attention), (1, 0));

        let healthy = QuotaSummary::from_rows(&rows[..1]);
        assert_eq!(healthy.attention_count(), 0);
    }

    /// B123.4 (r10) [SB1]: each Needs attention clause carries its own tone (amber soft, rose hard), none at 0,
    /// matched by placeholder, not by position.
    #[test]
    fn attention_clauses_tone_each_clause_by_its_own_count() {
        let en = "{soft} past the soft limit · {hard} at the hard limit";
        assert_eq!(
            attention_clauses(en, "1 past the soft limit · 2 at the hard limit", 1, 2),
            vec![
                ("1 past the soft limit".to_string(), Some("warn")),
                ("2 at the hard limit".to_string(), Some("bad")),
            ]
        );
        assert_eq!(
            attention_clauses(en, "0 past the soft limit · 1 at the hard limit", 0, 1),
            vec![
                ("0 past the soft limit".to_string(), None),
                ("1 at the hard limit".to_string(), Some("bad")),
            ]
        );
        assert_eq!(
            attention_clauses(en, "3 past the soft limit · 0 at the hard limit", 3, 0),
            vec![
                ("3 past the soft limit".to_string(), Some("warn")),
                ("0 at the hard limit".to_string(), None),
            ]
        );
        let reversed = "{hard} am harten Limit · {soft} über dem weichen Limit";
        assert_eq!(
            attention_clauses(
                reversed,
                "2 am harten Limit · 1 über dem weichen Limit",
                1,
                2
            ),
            vec![
                ("2 am harten Limit".to_string(), Some("bad")),
                ("1 über dem weichen Limit".to_string(), Some("warn")),
            ]
        );
        assert_eq!(
            attention_clauses("{soft} / {hard}", "1 / 2", 1, 2),
            vec![("1 / 2".to_string(), Some("bad"))]
        );
        // B123.5 (r11) [O4]: a clause holding both counts keeps the amber dot when only the soft count is set,
        // turns rose when only the hard count is set, and has no dot at (0, 0).
        assert_eq!(
            attention_clauses("{soft} / {hard}", "1 / 0", 1, 0),
            vec![("1 / 0".to_string(), Some("warn"))]
        );
        assert_eq!(
            attention_clauses("{hard} / {soft}", "0 / 1", 1, 0),
            vec![("0 / 1".to_string(), Some("warn"))]
        );
        assert_eq!(
            attention_clauses("{soft} / {hard}", "0 / 1", 0, 1),
            vec![("0 / 1".to_string(), Some("bad"))]
        );
        assert_eq!(
            attention_clauses("{soft} / {hard}", "0 / 0", 0, 0),
            vec![("0 / 0".to_string(), None)]
        );
        assert_eq!(
            attention_clauses("{soft} · {hard} · x", "1 · 2", 1, 2),
            vec![("1".to_string(), None), ("2".to_string(), None)]
        );
    }

    /// B123.4 (r9) [S4]: one tenant with a 1 GiB limit using 0.5 GiB and one without a limit using 10 GiB is 50%
    /// of allocated. Counting every tenant's usage over the limited tenants' limits read about 1050%.
    #[test]
    fn used_pct_counts_only_tenants_with_a_limit() {
        const GIB: i64 = 1 << 30;
        let rows = vec![
            json!({"user_id":1,"quota_bytes":GIB,"used_bytes":GIB / 2,"configured":true,"status":"active"}),
            json!({"user_id":2,"used_bytes":10 * GIB,"configured":false,"status":""}),
        ];
        let summary = QuotaSummary::from_rows(&rows);
        assert_eq!(summary.allocated_bytes, i128::from(GIB));
        assert_eq!(summary.used_bytes, i128::from(GIB / 2 + 10 * GIB));
        assert_eq!(summary.limited_used_bytes, i128::from(GIB / 2));
        assert!((summary.used_pct() - 50.0).abs() < 1e-9);
        let old = summary.used_bytes as f64 / summary.allocated_bytes as f64 * 100.0;
        assert!(old > 100.0, "the old figure was {old}%");

        let zero_limit = QuotaSummary::from_rows(&[
            rows[0].clone(),
            json!({"user_id":3,"quota_bytes":0,"used_bytes":4 * GIB,"configured":true,"status":"active"}),
        ]);
        assert!((zero_limit.used_pct() - 50.0).abs() < 1e-9);
    }

    #[test]
    fn summary_clamps_negative_sentinel_bytes_so_totals_never_shrink_or_print_unknown() {
        let rows = vec![
            json!({"user_id":1,"quota_bytes":2048,"used_bytes":1024,"configured":true,"status":"active"}),
            json!({"user_id":2,"quota_bytes":-1,"used_bytes":-500,"configured":true,"status":"active"}),
        ];
        let summary = QuotaSummary::from_rows(&rows);
        assert_eq!(summary.total_tenants, 2);
        assert_eq!(summary.configured_tenants, 1);
        assert_eq!(summary.allocated_bytes, 2048);
        assert_eq!(summary.used_bytes, 1024);
        assert_eq!(
            split_bytes_display(summary.allocated_bytes as f64),
            ("2.0".to_owned(), "KiB".to_owned())
        );

        let only_negative = QuotaSummary::from_rows(&rows[1..]);
        assert_eq!(only_negative.allocated_bytes, 0);
        assert_eq!(only_negative.used_bytes, 0);
        assert_eq!(
            split_bytes_display(only_negative.allocated_bytes as f64),
            ("0".to_owned(), "B".to_owned())
        );
    }

    #[test]
    fn status_display_and_meter_tones_match_softened_a_semantics() {
        assert_eq!(
            quota_status_display(&json!({"status":"active","quota_bytes":100,"used_bytes":20})),
            (QuotaStatusKind::Plain, "neutral", "active".to_owned())
        );
        assert_eq!(
            quota_status_display(&json!({"status":"warning","quota_bytes":100,"used_bytes":85})),
            (QuotaStatusKind::Warn, "warn", "warning".to_owned())
        );
        assert_eq!(
            quota_status_display(&json!({"status":"active","quota_bytes":100,"used_bytes":100})),
            (QuotaStatusKind::Bad, "bad", "Quotas.hardReached".to_owned())
        );
        assert_eq!(
            quota_status_display(
                &json!({"status":"","configured":false,"quota_bytes":0,"used_bytes":0})
            ),
            (
                QuotaStatusKind::Faint,
                "neutral",
                "Not configured".to_owned()
            )
        );
        assert_eq!(
            quota_status_display(
                &json!({"status":"","configured":true,"quota_bytes":0,"used_bytes":0})
            ),
            (QuotaStatusKind::Faint, "neutral", "Not reported".to_owned())
        );
        assert_eq!(
            quota_status_display(
                &json!({"status":"","configured":false,"quota_bytes":100,"used_bytes":0})
            ),
            (QuotaStatusKind::Faint, "neutral", "Not reported".to_owned())
        );
        assert_eq!(
            quota_status_display(
                &json!({"status":"not_configured","configured":false,"quota_bytes":0,"used_bytes":0})
            ),
            (
                QuotaStatusKind::Faint,
                "neutral",
                "Not configured".to_owned()
            )
        );
        assert_eq!(meter_tone_for(QuotaStatusKind::Plain, 100), None);
        assert_eq!(meter_tone_for(QuotaStatusKind::Warn, 100), Some("warn"));
        assert_eq!(meter_tone_for(QuotaStatusKind::Bad, 100), Some("bad"));
        assert_eq!(meter_tone_for(QuotaStatusKind::Faint, 0), Some("muted"));
    }

    #[test]
    fn display_helpers_format_bytes_initials_sublines_and_menu_navigation() {
        assert_eq!(format_quota_bytes(0.0), "0 B");
        assert_eq!(split_bytes_display(0.0), ("0".to_owned(), "B".to_owned()));
        assert_eq!(
            split_bytes_display(1000.0 * 1000.0),
            ("976.6".to_owned(), "KiB".to_owned())
        );
        assert_eq!(
            split_bytes_display(f64::NAN),
            ("Unknown".to_owned(), String::new())
        );
        assert_eq!(avatar_initial("alex"), "A");
        assert_eq!(avatar_initial("  maya"), "M");
        assert_eq!(avatar_initial(""), "?");
        assert_eq!(format_tenant_sub("1", "Runner"), "#1 · Runner");
        assert_eq!(format_tenant_sub("7", "  "), "#7");
        assert_eq!(next_menu_index(0, 3, "ArrowDown"), Some(1));
        assert_eq!(next_menu_index(0, 3, "ArrowUp"), Some(2));
        assert_eq!(next_menu_index(1, 3, "Home"), Some(0));
        assert_eq!(next_menu_index(1, 3, "End"), Some(2));
        assert_eq!(next_menu_index(0, 0, "ArrowDown"), None);

        // D35: a middle row has room below; the last row (16px to the pager) and the only row
        // on a page open above; with no room either way the larger side wins.
        assert!(!menu_opens_above(77.0, 600.0, 36.0));
        assert!(!menu_opens_above(36.0, 600.0, 36.0));
        assert!(menu_opens_above(16.0, 600.0, 36.0));
        assert!(menu_opens_above(16.0, 60.0, 36.0));
        assert!(menu_opens_above(10.0, 20.0, 36.0));
        assert!(!menu_opens_above(20.0, 10.0, 36.0));
    }

    #[test]
    fn screen_reader_labels_and_validation_timing_helpers_match_contract() {
        assert_eq!(format_sr_cell_label("Soft limit"), "Soft limit: ");
        assert_eq!(format_sr_cell_label("Grace"), "Grace: ");
        assert_eq!(format_sr_cell_label("Last scan"), "Last scan: ");
        assert_eq!(
            format_sr_source_label("Source", "Runner"),
            Some("Source: Runner".to_owned())
        );
        assert_eq!(format_sr_source_label("Source", "   "), None);

        // Typing stays silent until blur or failed Apply reveals the error.
        assert!(!should_show_quota_error(false, true, "not-a-size"));
        assert!(!should_show_quota_error(false, true, "2"));
        // Blur or failed Apply reveals error on invalid dirty drafts only.
        assert!(should_show_quota_error(true, true, "not-a-size"));
        assert!(!should_show_quota_error(true, true, "2 TiB"));
        assert!(!should_show_quota_error(true, false, "0 B"));
    }

    #[test]
    fn empty_state_keys_distinguish_load_failure_filter_miss_and_empty_directory() {
        assert_eq!(
            quotas_empty_state_keys(true, false),
            ("Quotas.emptyErrorTitle", "Quotas.emptyErrorHint")
        );
        assert_eq!(
            quotas_empty_state_keys(true, true),
            ("Quotas.emptyErrorTitle", "Quotas.emptyErrorHint")
        );
        assert_eq!(
            quotas_empty_state_keys(false, true),
            ("Quotas.emptyFilterTitle", "Quotas.emptyFilterHint")
        );
        assert_eq!(
            quotas_empty_state_keys(false, false),
            ("No quota records found", "Quotas.emptyHint")
        );
    }

    #[test]
    fn d21_controls_visibility_hides_search_and_pager_on_empty_or_error() {
        assert!(!should_show_quotas_controls(true, false, 0, false));
        assert!(!should_show_quotas_controls(true, false, 10, false));
        assert!(!should_show_quotas_controls(false, true, 0, false));
        assert!(!should_show_quotas_controls(false, true, 0, true));
        assert!(!should_show_quotas_controls(false, false, 0, false));
        assert!(should_show_quotas_controls(false, false, 0, true));
        assert!(should_show_quotas_controls(false, false, 1, false));
        assert!(should_show_quotas_controls(false, false, 8, true));
    }

    /// D54 (r11): a search that matches no tenant hides the pager; any match shows it.
    #[test]
    fn quotas_pager_hides_when_the_search_matches_nothing() {
        assert!(!should_show_quotas_pager(true, 0));
        assert!(should_show_quotas_pager(true, 1));
        assert!(should_show_quotas_pager(true, 60));
        assert!(!should_show_quotas_pager(false, 8));

        assert_eq!(
            quotas_live_status_text(false, 0, None, "0 matching records"),
            ""
        );
        assert_eq!(
            quotas_live_status_text(true, 0, Some("Page 1 of 1"), "0 matching records"),
            "0 matching records"
        );
        assert_eq!(
            quotas_live_status_text(true, 5, Some("Page 1 of 1"), "5 matching records"),
            "Page 1 of 1 · 5 matching records"
        );
    }

    #[test]
    fn compact_meta_splits_label_value_pairs_across_locales() {
        assert_eq!(
            split_compact_meta_pairs(
                "Soft limit: {soft} · Grace: {grace}",
                "3.6 TiB",
                "Not reported"
            ),
            (
                "Soft limit: 3.6 TiB".to_owned(),
                Some("Grace: Not reported".to_owned())
            )
        );
        assert_eq!(
            split_compact_meta_pairs(
                "Limite souple : {soft} · Délai de grâce : {grace}",
                "1.6 TiB",
                "6d remaining"
            ),
            (
                "Limite souple : 1.6 TiB".to_owned(),
                Some("Délai de grâce : 6d remaining".to_owned())
            )
        );
        assert_eq!(
            split_compact_meta_pairs("软限制：{soft} · 宽限期：{grace}", "2 TiB", "无"),
            ("软限制：2 TiB".to_owned(), Some("宽限期：无".to_owned()))
        );
        assert_eq!(
            split_compact_meta_pairs("Soft {soft} / Grace {grace}", "1 TiB", "None"),
            ("Soft 1 TiB / Grace None".to_owned(), None)
        );
    }

    #[test]
    fn fact_clauses_split_on_the_middle_dot_in_every_locale_template() {
        assert_eq!(
            split_fact_clauses("1 past the soft limit · 1 at the hard limit"),
            vec!["1 past the soft limit", "1 at the hard limit"]
        );
        assert_eq!(
            split_fact_clauses("0 个超过软限制 · 2 个达到硬限制"),
            vec!["0 个超过软限制", "2 个达到硬限制"]
        );
        assert_eq!(
            split_fact_clauses("Nothing needs attention"),
            vec!["Nothing needs attention"]
        );
        assert!(split_fact_clauses("").is_empty());
    }

    #[test]
    fn quotas_forbidden_copy_applies_only_to_healthy_or_limited_peers_without_read() {
        assert!(should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Healthy),
            false
        ));
        assert!(should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Limited),
            false
        ));
        assert!(!should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Healthy),
            true
        ));
        assert!(!should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Unreachable),
            false
        ));
        assert!(!should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Revoked),
            false
        ));
        assert!(!should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::Incompatible),
            false
        ));
        assert!(!should_use_quotas_forbidden_copy(
            Some(ActivePeerHealth::NoGrant),
            false
        ));
        assert!(!should_use_quotas_forbidden_copy(None, false));
    }

    #[test]
    fn status_info_skips_hidden_rows_across_poll_updates() {
        use std::sync::atomic::AtomicUsize;
        let owner = Owner::new();
        owner.with(|| {
            let visible = RwSignal::new(false);
            let row = RwSignal::new(json!({"status":"active","quota_bytes":100,"used_bytes":20}));
            let evaluations = Arc::new(AtomicUsize::new(0));
            let eval_count = evaluations.clone();
            let status_memo = row_status_memo(visible.into(), row.into(), move |label| {
                eval_count.fetch_add(1, Ordering::SeqCst);
                label.to_owned()
            });

            assert_eq!(
                status_memo.get_untracked(),
                (QuotaStatusKind::Plain, String::new())
            );
            assert_eq!(evaluations.load(Ordering::SeqCst), 0);

            // Polling updates to hidden rows must not re-evaluate status display.
            row.set(json!({"status":"warning","quota_bytes":100,"used_bytes":85}));
            assert_eq!(
                status_memo.get_untracked(),
                (QuotaStatusKind::Plain, String::new())
            );
            assert_eq!(evaluations.load(Ordering::SeqCst), 0);

            // Becoming visible evaluates once and tracks updates while visible.
            visible.set(true);
            assert_eq!(
                status_memo.get_untracked(),
                (QuotaStatusKind::Warn, "warning".to_owned())
            );
            assert_eq!(evaluations.load(Ordering::SeqCst), 1);

            // Leaving the page drops the row subscription again.
            visible.set(false);
            row.set(json!({"status":"exceeded","quota_bytes":100,"used_bytes":100}));
            assert_eq!(
                status_memo.get_untracked(),
                (QuotaStatusKind::Plain, String::new())
            );
            assert_eq!(evaluations.load(Ordering::SeqCst), 1);
        });
    }
}
