use super::*;
use af_web_ui::{Icon, IconName};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_OUTLINE_GRID: AtomicUsize = AtomicUsize::new(1);

pub(super) const OUTLINE_BYTES_PER_GB: f64 = 1_000_000_000.0;
pub(super) const OUTLINE_BYTES_PER_GB_U64: u64 = 1_000_000_000;
pub(super) const OUTLINE_MAX_LIMIT_BYTES: u64 = 9_007_199_254_740_991;
pub(super) const OUTLINE_MAX_NAME_CHARS: usize = 100;
pub(super) const OUTLINE_MAX_ACCESS_URL_LEN: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutlineState {
    NotInstalled,
    Unconfigured,
    Inactive,
    Running,
    Unavailable,
    Error,
}

pub(super) fn classify_outline_status(status: &Value) -> OutlineState {
    if !status.is_object() {
        return OutlineState::Error;
    }
    let installed = status["installed"].as_bool().unwrap_or(false);
    if !installed {
        return OutlineState::NotInstalled;
    }
    let configured = status["configured"].as_bool().unwrap_or(false);
    let service_state = text(status, "service_state");
    let has_error = !text(status, "error").trim().is_empty();
    if !configured {
        return OutlineState::Unconfigured;
    }
    if service_state.trim() != "active" {
        return if service_state.trim() == "failed" {
            OutlineState::Error
        } else {
            OutlineState::Inactive
        };
    }
    if status["server"].is_object() && !has_error {
        OutlineState::Running
    } else {
        OutlineState::Error
    }
}

pub(super) fn outline_state_meta(state: OutlineState) -> (&'static str, &'static str) {
    match state {
        OutlineState::Running => ("Running", "af-status af-status-ok"),
        OutlineState::Inactive => ("Stopped", "af-tag"),
        OutlineState::NotInstalled => ("Not installed", "af-tag"),
        OutlineState::Unconfigured => ("Not configured", "af-status af-status-warn"),
        OutlineState::Unavailable => ("Unavailable", "af-tag"),
        OutlineState::Error => ("Error", "af-status af-status-bad"),
    }
}

pub(super) fn outline_state_v2_chip(state: OutlineState) -> (&'static str, Option<&'static str>) {
    match state {
        OutlineState::Running => ("Running", Some("ok")),
        OutlineState::Inactive => ("Stopped", None),
        OutlineState::NotInstalled => ("Not installed", None),
        OutlineState::Unconfigured => ("Not configured", Some("warn")),
        OutlineState::Unavailable => ("Unavailable", None),
        OutlineState::Error => ("Error", Some("bad")),
    }
}

pub(super) fn outline_usage_meter(
    used_bytes: Option<u64>,
    limit_bytes: Option<u64>,
) -> Option<(f64, Option<&'static str>)> {
    let limit = limit_bytes?;
    if limit == 0 {
        return None;
    }
    let used = used_bytes.unwrap_or(0) as f64;
    let pct = ((used / limit as f64) * 100.0).clamp(0.0, 100.0);
    // Usage is not a health state: accent below the limit, warn near or at it.
    let tone = (pct >= 85.0).then_some("warn");
    Some((pct, tone))
}

pub(super) fn is_outline_runner_unavailable_error(err: &af_web_core::api::ApiError) -> bool {
    if err.code.as_deref() == Some("RUNNER_UNAVAILABLE") {
        return true;
    }
    if err.status == 503 {
        let lower = err.message.to_ascii_lowercase();
        if lower.contains("runner is unavailable") || lower.contains("aetherflow-runner") {
            return true;
        }
    }
    false
}

pub(super) fn is_outline_not_supported_error(err: &af_web_core::api::ApiError) -> bool {
    err.code.as_deref() == Some("OUTLINE_NOT_SUPPORTED") || err.status == 404
}

pub(super) fn outline_service_notice_key(service_state: &str) -> &'static str {
    match service_state.trim().to_ascii_lowercase().as_str() {
        "inactive" | "dead" | "deactivating" => {
            "The Outline VPN service is stopped. Start it in Services to manage access keys."
        }
        "activating" | "reloading" => {
            "The Outline VPN service is starting. Wait a moment or check Services to manage access keys."
        }
        "failed" => {
            "The Outline VPN service has failed. Check or restart it in Services to manage access keys."
        }
        _ => "The Outline VPN service is not running. Start it in Services to manage access keys.",
    }
}

pub(super) fn outline_service_error_key(service_state: &str) -> &'static str {
    match service_state.trim().to_ascii_lowercase().as_str() {
        "inactive" | "dead" | "deactivating" => "The Outline VPN service is stopped.",
        "activating" | "reloading" => "The Outline VPN service is starting.",
        "failed" => "The Outline VPN service has failed.",
        "not_installed" | "not-found" => "Outline VPN is not installed",
        _ => "The Outline VPN service is not running.",
    }
}

fn fmt_outline_bytes(context: crate::state::AppContext, bytes: u64) -> String {
    af_web_core::format::format_decimal_bytes(bytes as f64, &crate::tabs::l10n::locale(context))
}

fn format_localized_short_date_utc(year: i64, month: u32, day: u32, locale: &str) -> String {
    let idx = month.saturating_sub(1).min(11) as usize;
    match locale {
        "de" => {
            const MONTHS: [&str; 12] = [
                "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.",
                "Nov.", "Dez.",
            ];
            format!("{day}. {} {year}", MONTHS[idx])
        }
        "dk" => {
            const MONTHS: [&str; 12] = [
                "jan.", "feb.", "mar.", "apr.", "maj", "jun.", "jul.", "aug.", "sep.", "okt.",
                "nov.", "dec.",
            ];
            format!("{day}. {} {year}", MONTHS[idx])
        }
        "es" => {
            const MONTHS: [&str; 12] = [
                "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
            ];
            format!("{day} {} {year}", MONTHS[idx])
        }
        "fr" => {
            const MONTHS: [&str; 12] = [
                "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.",
                "nov.", "déc.",
            ];
            format!("{day} {} {year}", MONTHS[idx])
        }
        "zh" => format!("{year}年{month}月{day}日"),
        _ => {
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            format!("{} {day}, {year}", MONTHS[idx])
        }
    }
}

pub(super) fn format_outline_created_date(raw: &str, locale: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return fmt_or_dash("");
    }
    let Some(ms) = af_web_core::charts::parse_utc_timestamp_str_ms(trimmed) else {
        return fmt_or_dash(trimmed);
    };
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms));
        let options = js_sys::Object::new();
        let set = |key: &str, value: &str| {
            let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
        };
        set("month", "short");
        set("day", "numeric");
        set("year", "numeric");
        let text =
            String::from(date.to_locale_string(af_web_core::i18n::bcp47_tag(locale), &options));
        if !text.trim().is_empty() {
            return text;
        }
    }
    match af_web_core::charts::utc_components_from_ms(ms) {
        Some((year, month, day, _, _, _)) => {
            format_localized_short_date_utc(year, month, day, locale)
        }
        None => fmt_or_dash(trimmed),
    }
}

pub(super) fn format_access_key_host(hostname: &str, port: u64) -> String {
    let host = hostname.trim();
    if host.is_empty() {
        return String::new();
    }
    if port == 0 {
        return host.to_string();
    }
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

pub(super) fn bytes_to_gb_input(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return String::new();
    };
    if bytes == 0 {
        return "0".to_string();
    }
    let whole = bytes / OUTLINE_BYTES_PER_GB_U64;
    let frac = bytes % OUTLINE_BYTES_PER_GB_U64;
    if frac == 0 {
        return whole.to_string();
    }
    let frac_str = format!("{frac:09}");
    let trimmed = frac_str.trim_end_matches('0');
    format!("{whole}.{trimmed}")
}

pub(super) fn parse_gb_input_to_bytes(raw: &str) -> Result<Option<u64>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let comma_count = trimmed.matches(',').count();
    let normalized = if comma_count == 1 && !trimmed.contains('.') {
        trimmed.replacen(',', ".", 1)
    } else {
        trimmed.to_string()
    };
    let gb = normalized
        .parse::<f64>()
        .map_err(|_| "Data limit must be a non-negative number in GB")?;
    if !gb.is_finite() || gb < 0.0 {
        return Err("Data limit must be a non-negative number in GB");
    }
    let bytes = (gb * OUTLINE_BYTES_PER_GB).round();
    if !bytes.is_finite() || bytes < 0.0 || bytes > OUTLINE_MAX_LIMIT_BYTES as f64 {
        return Err("Data limit exceeds the maximum allowed size");
    }
    Ok(Some(bytes as u64))
}

pub(super) fn validate_outline_name_input(raw: &str) -> Result<String, &'static str> {
    if raw.chars().any(char::is_control) {
        return Err("Key name cannot contain control characters");
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() > OUTLINE_MAX_NAME_CHARS {
        return Err("Key name must be at most 100 characters");
    }
    Ok(trimmed.to_string())
}

/// Builds a minimal `PUT /api/v1/admin/network/outline/keys/:id` payload containing
/// ONLY fields whose value changed relative to the saved baseline. Returns `Ok(None)`
/// when neither field changed, avoiding redundant Shadowbox calls and audit rows.
pub(super) fn build_outline_update_payload(
    baseline_name: &str,
    baseline_limit_gb: &str,
    baseline_limit_bytes: Option<u64>,
    draft_name: &str,
    draft_limit_gb: &str,
) -> Result<Option<Value>, &'static str> {
    let mut map = serde_json::Map::new();

    if draft_name != baseline_name {
        let validated_name = validate_outline_name_input(draft_name)?;
        if validated_name != baseline_name {
            map.insert("name".to_string(), json!(validated_name));
        }
    }

    if draft_limit_gb != baseline_limit_gb {
        let parsed_limit = parse_gb_input_to_bytes(draft_limit_gb)?;
        if parsed_limit != baseline_limit_bytes {
            map.insert("data_limit_bytes".to_string(), json!(parsed_limit));
        }
    }

    if map.is_empty() {
        Ok(None)
    } else {
        Ok(Some(Value::Object(map)))
    }
}

pub(super) fn is_safe_outline_access_url(raw: &str) -> bool {
    raw.starts_with("ss://")
        && raw.len() > 5
        && raw.len() <= OUTLINE_MAX_ACCESS_URL_LEN
        && !raw.chars().any(char::is_control)
}

pub(super) fn outline_key_sort_key(key: &Value) -> (bool, String, String) {
    let name = text(key, "name").trim().to_lowercase();
    let unnamed = name.is_empty();
    let id = text(key, "id");
    (unnamed, name, id)
}

pub(super) fn outline_row_matches(row: &Value, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty()
        || [
            text(row, "display_name"),
            text(row, "id"),
            text(row, "transfer_30d_label"),
            text(row, "data_limit_label"),
            text(row, "port"),
        ]
        .iter()
        .any(|field| field.to_lowercase().contains(&q))
}

/// Merges a `PUT /api/v1/admin/network/outline/keys/:id` response into an existing key row.
/// Full responses replace the row; partial (`OUTLINE_READBACK_FAILED`) responses overlay ONLY
/// the fields present in `response.key` so untouched fields (`port`, `method`, `transfer_30d_bytes`,
/// or an unchanged `name` / `data_limit_bytes`) are preserved.
pub(super) fn merge_outline_key_update(existing: &Value, response: &Value) -> Value {
    let is_partial =
        response["partial"].as_bool() == Some(true) || !text(response, "warning").trim().is_empty();
    let Some(resp_key) = response.get("key").and_then(Value::as_object) else {
        return existing.clone();
    };
    if !is_partial {
        return Value::Object(resp_key.clone());
    }
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    for (field, val) in resp_key {
        merged.insert(field.clone(), val.clone());
    }
    Value::Object(merged)
}

fn apply_key_update_to_list(keys_data: &mut Value, id: &str, response: &Value) {
    if let Some(arr) = keys_data.get_mut("keys").and_then(Value::as_array_mut) {
        for row in arr.iter_mut() {
            if text(row, "id") == id {
                *row = merge_outline_key_update(row, response);
                break;
            }
        }
    }
}

fn localize_outline_error(context: crate::state::AppContext, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(status) = trimmed.strip_prefix("Outline management API returned HTTP ") {
        let status = status.trim();
        if !status.is_empty() {
            return tt_with(
                context,
                "Outline management API returned HTTP {status}",
                &[("status", status)],
            );
        }
    }
    if let Some(svc_state) = trimmed.strip_prefix("Outline VPN service is ") {
        return tt(context, outline_service_error_key(svc_state));
    }
    tt(context, trimmed)
}

fn localize_outline_warning(context: crate::state::AppContext, code: &str) -> String {
    match code.trim() {
        "OUTLINE_RENAME_FAILED" => tt(
            context,
            "The access key was created, but setting its name failed. You can rename it from the access keys list.",
        ),
        "OUTLINE_READBACK_FAILED" => tt(
            context,
            "Outline access key updated, but refreshing its details failed.",
        ),
        other => tt(context, other),
    }
}

#[component]
fn OutlineStateChip(state: OutlineState) -> impl IntoView {
    let context = app();
    let (label, tone) = outline_state_v2_chip(state);
    if let Some(tone_val) = tone {
        view! {
            <span class="af-v2-chip" data-tone=tone_val>
                <span class="af-v2-dot" data-tone=tone_val aria-hidden="true"></span>
                {move || tt(context, label)}
            </span>
        }
        .into_any()
    } else {
        view! {
            <span class="af-v2-chip af-tag">
                {move || tt(context, label)}
            </span>
        }
        .into_any()
    }
}

#[component]
fn OutlineResourceFeedback(
    resource: ApiResource,
    #[prop(optional, into)] suppress_error: Signal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || resource.loading.get() && resource.data.with(Value::is_null)>
            <p role="status" class="text-sm text-[var(--af-fg-muted)] py-3">
                {move || tt(context, "Common.loading")}
            </p>
        </Show>
        <Show when=move || !suppress_error.get() && resource.error.with(Option::is_some)>
            <div role="alert" class="af-v2-callout" data-tone="bad">
                <Icon name=IconName::CircleAlert />
                <div class="min-w-0">
                    <p class="af-v2-callout-body">
                        {move || {
                            resource
                                .error
                                .with(|err| {
                                    err.as_ref()
                                        .map(|e| localize_outline_error(context, &e.message))
                                })
                        }}
                    </p>
                </div>
                <div class="af-v2-callout-actions">
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--xs"
                        data-tone="danger"
                        on:click=move |_| resource.refresh()
                    >
                        {move || tt(context, "Common.retry")}
                    </button>
                </div>
            </div>
        </Show>
    }
}

#[component]
fn OutlineOneTimeAccessUrl(url: Signal<String>, input_id: &'static str) -> impl IntoView {
    let context = app();
    let input_ref = NodeRef::<leptos::html::Input>::new();
    view! {
        <div class="space-y-4">
            <div class="af-v2-callout" data-tone="warn">
                <Icon name=IconName::TriangleAlert />
                <div class="min-w-0">
                    <p class="af-v2-callout-body">
                        {move || tt(
                            context,
                            "Anyone with this access URL can connect to this VPN. Later reveals are recorded in the audit log.",
                        )}
                    </p>
                </div>
            </div>
            <div class="af-net-qr-tile">
                <QrCodeSvg
                    payload=url
                    label="Outline access key QR code"
                />
            </div>
            <div class="af-v2-field">
                <label for=input_id>
                    {move || tt(context, "Access URL")}
                </label>
                <div class="af-net-url-row">
                    <input
                        id=input_id
                        node_ref=input_ref
                        type="text"
                        readonly
                        spellcheck="false"
                        autocomplete="off"
                        class="af-v2-input af-v2-input--mono af-input af-net-secret-field min-w-0"
                        prop:value=move || url.get()
                        on:focus=move |_| {
                            if let Some(el) = input_ref.get_untracked() {
                                el.select();
                            }
                        }
                    />
                    <button
                        type="button"
                        class="af-btn"
                        on:click=move |_| {
                            let val = url.get_untracked();
                            copy_to_clipboard(context, val);
                        }
                    >
                        <Icon name=IconName::Copy />
                        {move || tt(context, "Copy access URL")}
                    </button>
                </div>
            </div>
        </div>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutlineSortCol {
    Default,
    Name,
    Id,
    Used,
    Limit,
    Port,
}

/// One key per row of the unfiltered source data. A row without an `id` is keyed
/// by fields that don't change between polls, and duplicates are numbered in
/// source order, so no key depends on the filtered or sorted position.
pub(super) fn outline_row_keys(rows: &[Value]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::with_capacity(rows.len());
    rows.iter()
        .map(|row| {
            let raw = text(row, "id");
            let trimmed = raw.trim();
            let base = if trimmed.is_empty() {
                format!(
                    "__row_{}_{}_{}",
                    text(row, "name"),
                    text(row, "port"),
                    text(row, "method")
                )
            } else {
                trimmed.to_string()
            };
            if seen.insert(base.clone()) {
                base
            } else {
                let mut suffix = 1usize;
                loop {
                    let candidate = format!("{base}#{suffix}");
                    if seen.insert(candidate.clone()) {
                        break candidate;
                    }
                    suffix += 1;
                }
            }
        })
        .collect()
}

pub(super) fn outline_row_dom_id(grid_id: usize, row_key: &str) -> String {
    stable_row_dom_id(&format!("af-outline-grid-{grid_id}-row"), row_key)
}

#[component]
fn OutlineKeysGrid(rows: Signal<Vec<Value>>, on_select: Callback<Value>) -> impl IntoView {
    let context = app();
    let query = RwSignal::new(String::new());
    let sort = RwSignal::new((OutlineSortCol::Default, false));
    let focused_key = RwSignal::new(None::<String>);
    let grid_id = NEXT_OUTLINE_GRID.fetch_add(1, Ordering::Relaxed);
    let table_ref = NodeRef::<leptos::html::Table>::new();
    let tbody_ref = NodeRef::<leptos::html::Tbody>::new();
    let engagement = use_table_engagement(table_ref, tbody_ref);

    Effect::new(move |_| {
        context.server_epoch.track();
        query.set(String::new());
        sort.set((OutlineSortCol::Default, false));
        focused_key.set(None);
        engagement.reset();
    });

    // Every row, keyed from the unfiltered source data. Row cells read from this
    // map, so a row stays renderable however the filtered list is ordered.
    let keyed_rows = Memo::new(move |_| {
        rows.with(|all| {
            let keys = outline_row_keys(all);
            let by_key: HashMap<String, Value> =
                keys.iter().cloned().zip(all.iter().cloned()).collect();
            (keys, by_key)
        })
    });
    let has_rows = Memo::new(move |_| keyed_rows.with(|(keys, _)| !keys.is_empty()));
    let row_for_key = move |key: &str| keyed_rows.with(|(_, by_key)| by_key.get(key).cloned());
    let row_for_key_untracked =
        move |key: &str| keyed_rows.with_untracked(|(_, by_key)| by_key.get(key).cloned());
    let live_keys = Memo::new(move |_| {
        let q = query.get();
        let (col, desc) = sort.get();
        keyed_rows.with(|(keys, by_key)| {
            let mut items: Vec<(&String, &Value)> = keys
                .iter()
                .filter_map(|key| by_key.get(key).map(|row| (key, row)))
                .filter(|(_, row)| outline_row_matches(row, &q))
                .collect();
            if col != OutlineSortCol::Default {
                items.sort_by(|(_, a), (_, b)| {
                    let ord = match col {
                        OutlineSortCol::Default => std::cmp::Ordering::Equal,
                        OutlineSortCol::Name => text(a, "display_name")
                            .to_lowercase()
                            .cmp(&text(b, "display_name").to_lowercase()),
                        OutlineSortCol::Id => {
                            let a_num = text(a, "id").parse::<u64>().ok();
                            let b_num = text(b, "id").parse::<u64>().ok();
                            match (a_num, b_num) {
                                (Some(x), Some(y)) => x.cmp(&y),
                                _ => text(a, "id").cmp(&text(b, "id")),
                            }
                        }
                        OutlineSortCol::Used => a["transfer_30d_bytes"]
                            .as_u64()
                            .unwrap_or(0)
                            .cmp(&b["transfer_30d_bytes"].as_u64().unwrap_or(0)),
                        OutlineSortCol::Limit => a["data_limit_bytes"]
                            .as_u64()
                            .unwrap_or(u64::MAX)
                            .cmp(&b["data_limit_bytes"].as_u64().unwrap_or(u64::MAX)),
                        OutlineSortCol::Port => a["port"]
                            .as_u64()
                            .unwrap_or(0)
                            .cmp(&b["port"].as_u64().unwrap_or(0)),
                    };
                    if desc {
                        ord.reverse()
                    } else {
                        ord
                    }
                });
            }
            items
                .into_iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>()
        })
    });

    let order_reset = Memo::new(move |_| (query.get(), sort.get(), context.server_epoch.get()));
    // While the table is engaged, a row that stops matching the query stays put
    // until release; only a key gone from the unfiltered data drops out.
    let present_keys = Memo::new(move |_| keyed_rows.with(|(keys, _)| keys.clone()));
    let displayed_keys = use_held_order(
        live_keys.into(),
        present_keys.into(),
        engagement.engaged,
        order_reset,
    );
    engagement.watch_keys(displayed_keys);
    let key_indices = Memo::new(move |_| {
        displayed_keys.with(|keys| {
            keys.iter()
                .enumerate()
                .map(|(idx, key)| (key.clone(), idx))
                .collect::<HashMap<String, usize>>()
        })
    });
    let effective_focused_key = Memo::new(move |_| {
        let wanted = focused_key.get();
        displayed_keys.with(|keys| {
            if keys.is_empty() {
                return None;
            }
            if let Some(ref cur) = wanted {
                if keys.iter().any(|k| k == cur) {
                    return Some(cur.clone());
                }
            }
            keys.first().cloned()
        })
    });

    Effect::new(move |_| {
        let next = effective_focused_key.get();
        if focused_key.get_untracked() != next {
            focused_key.set(next);
        }
    });

    let toggle_sort = move |target: OutlineSortCol| {
        sort.update(|(current, desc)| {
            if *current == target {
                *desc = !*desc;
            } else {
                *current = target;
                *desc = false;
            }
        });
    };

    let aria_sort_for = move |target: OutlineSortCol| {
        let (current, desc) = sort.get();
        if current != target {
            "none"
        } else if desc {
            "descending"
        } else {
            "ascending"
        }
    };

    let sort_arrow = move |target: OutlineSortCol| {
        let (current, desc) = sort.get();
        if current != target {
            "↕"
        } else if desc {
            "↓"
        } else {
            "↑"
        }
    };

    view! {
        <div class="af-v2-panel">
            <Show when=move || has_rows.get()>
                <div class="af-v2-toolbar">
                    <div class="af-v2-input-wrap af-net-toolbar-search">
                        <Icon name=IconName::Search />
                        <input
                            type="search"
                            aria-label=move || tt(context, "Filter keys")
                            placeholder=move || tt(context, "Filter keys")
                            prop:value=move || query.get()
                            on:input=move |event| query.set(event_target_value(&event))
                        />
                    </div>
                    <span class="af-v2-toolbar-count tabular-nums">
                        {move || {
                            let count = displayed_keys.with(Vec::len);
                            if count == 1 {
                                tt(context, "1 access key")
                            } else {
                                tt_with(
                                    context,
                                    "{n} access keys",
                                    &[("n", &count.to_string())],
                                )
                            }
                        }}
                    </span>
                </div>
            </Show>
            <div class="af-v2-table-wrap af-v2-scroll">
                <table
                    node_ref=table_ref
                    class="af-v2-table af-net-outline-table"
                    role="grid"
                    aria-label=move || tt(context, "Outline access keys")
                    aria-rowcount=move || displayed_keys.with(Vec::len) + 1
                    aria-activedescendant=move || {
                        effective_focused_key
                            .get()
                            .map(|key| outline_row_dom_id(grid_id, &key))
                    }
                    tabindex="0"
                    on:keydown=move |event| {
                        let Some(target) = event.target() else {
                            return;
                        };
                        let Some(table) = table_ref.get() else {
                            return;
                        };
                        if &target != table.unchecked_ref::<web_sys::EventTarget>() {
                            return;
                        }
                        let keys = displayed_keys.get_untracked();
                        if keys.is_empty() {
                            return;
                        }
                        let current = effective_focused_key
                            .with_untracked(|cur| {
                                cur.as_ref()
                                    .and_then(|k| keys.iter().position(|x| x == k))
                            })
                            .unwrap_or(0);
                        let next_idx = match event.key().as_str() {
                            "ArrowDown" => (current + 1).min(keys.len() - 1),
                            "ArrowUp" => current.saturating_sub(1),
                            "Home" => 0,
                            "End" => keys.len() - 1,
                            "Enter" => {
                                if event.cancelable() {
                                    event.prevent_default();
                                }
                                let key = &keys[current];
                                if let Some(row) = row_for_key_untracked(key) {
                                    on_select.run(row);
                                }
                                return;
                            }
                            _ => return,
                        };
                        if event.cancelable() {
                            event.prevent_default();
                        }
                        focused_key.set(Some(keys[next_idx].clone()));
                    }
                >
                    <thead>
                        <tr role="row">
                            <th
                                role="columnheader"
                                scope="col"
                                aria-sort=move || aria_sort_for(OutlineSortCol::Name)
                            >
                                <button
                                    type="button"
                                    class="af-net-sort-btn"
                                    on:click=move |_| toggle_sort(OutlineSortCol::Name)
                                >
                                    <span>{move || tt(context, "Name")}</span>
                                    <span class="af-grid-sort" aria-hidden="true">
                                        {move || sort_arrow(OutlineSortCol::Name)}
                                    </span>
                                </button>
                            </th>
                            <th
                                role="columnheader"
                                scope="col"
                                class="af-v2-num af-net-outline-col-id" data-align="right"
                                aria-sort=move || aria_sort_for(OutlineSortCol::Id)
                            >
                                <button
                                    type="button"
                                    class="af-net-sort-btn af-net-sort-btn--end"
                                    on:click=move |_| toggle_sort(OutlineSortCol::Id)
                                >
                                    <span>{move || tt(context, "ID")}</span>
                                    <span class="af-grid-sort" aria-hidden="true">
                                        {move || sort_arrow(OutlineSortCol::Id)}
                                    </span>
                                </button>
                            </th>
                            <th
                                role="columnheader"
                                scope="col"
                                class="af-net-outline-col-used"
                                aria-sort=move || aria_sort_for(OutlineSortCol::Used)
                            >
                                <button
                                    type="button"
                                    class="af-net-sort-btn"
                                    on:click=move |_| toggle_sort(OutlineSortCol::Used)
                                >
                                    <span>{move || tt(context, "Data used (30 days)")}</span>
                                    <span class="af-grid-sort" aria-hidden="true">
                                        {move || sort_arrow(OutlineSortCol::Used)}
                                    </span>
                                </button>
                            </th>
                            <th
                                role="columnheader"
                                scope="col"
                                class="af-v2-num af-net-outline-col-limit" data-align="right"
                                aria-sort=move || aria_sort_for(OutlineSortCol::Limit)
                            >
                                <button
                                    type="button"
                                    class="af-net-sort-btn af-net-sort-btn--end"
                                    on:click=move |_| toggle_sort(OutlineSortCol::Limit)
                                >
                                    <span>{move || tt(context, "Data limit")}</span>
                                    <span class="af-grid-sort" aria-hidden="true">
                                        {move || sort_arrow(OutlineSortCol::Limit)}
                                    </span>
                                </button>
                            </th>
                            <th
                                role="columnheader"
                                scope="col"
                                class="af-v2-num af-net-outline-col-port" data-align="right"
                                aria-sort=move || aria_sort_for(OutlineSortCol::Port)
                            >
                                <button
                                    type="button"
                                    class="af-net-sort-btn af-net-sort-btn--end"
                                    on:click=move |_| toggle_sort(OutlineSortCol::Port)
                                >
                                    <span>{move || tt(context, "Port")}</span>
                                    <span class="af-grid-sort" aria-hidden="true">
                                        {move || sort_arrow(OutlineSortCol::Port)}
                                    </span>
                                </button>
                            </th>
                            <th role="columnheader" scope="col" class="af-net-outline-col-chev">
                                <span class="sr-only">{move || tt(context, "Details")}</span>
                            </th>
                        </tr>
                    </thead>
                    <tbody node_ref=tbody_ref>
                        <For
                            each=move || displayed_keys.get()
                            key=|row_key| row_key.clone()
                            children=move |row_key| {
                                let row_dom_id = outline_row_dom_id(grid_id, &row_key);
                                let key_stored = StoredValue::new(row_key);
                                let row_val = Memo::new(move |_| {
                                    key_stored.with_value(|k| row_for_key(k))
                                });
                                let row_index = Memo::new(move |_| {
                                    key_indices.with(|map| {
                                        key_stored
                                            .with_value(|k| map.get(k).copied())
                                            .unwrap_or(0)
                                    })
                                });
                                let row_display_name = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        entry
                                            .as_ref()
                                            .map(|row| text(row, "display_name"))
                                            .unwrap_or_default()
                                    })
                                });
                                let row_id_text = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        entry
                                            .as_ref()
                                            .map(|row| text(row, "id"))
                                            .unwrap_or_default()
                                    })
                                });
                                let row_used_label = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        let raw = entry
                                            .as_ref()
                                            .map(|row| text(row, "transfer_30d_label"))
                                            .unwrap_or_default();
                                        if raw.is_empty() {
                                            fmt_or_dash("")
                                        } else {
                                            raw
                                        }
                                    })
                                });
                                let row_meter = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        entry.as_ref().and_then(|row| {
                                            outline_usage_meter(
                                                row["transfer_30d_bytes"].as_u64(),
                                                row["data_limit_bytes"].as_u64(),
                                            )
                                        })
                                    })
                                });
                                let row_limit_label = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        entry
                                            .as_ref()
                                            .map(|row| text(row, "data_limit_label"))
                                            .unwrap_or_default()
                                    })
                                });
                                let row_port_text = Memo::new(move |_| {
                                    row_val.with(|entry| {
                                        let p = entry
                                            .as_ref()
                                            .and_then(|row| row["port"].as_u64())
                                            .map(|v| v.to_string())
                                            .unwrap_or_default();
                                        if p.is_empty() {
                                            fmt_or_dash("")
                                        } else {
                                            p
                                        }
                                    })
                                });
                                let row_detail_aria = Memo::new(move |_| {
                                    format!(
                                        "{} · {}",
                                        tt(context, "Details"),
                                        row_display_name.get()
                                    )
                                });
                                view! {
                                    <tr
                                        role="row"
                                        id=row_dom_id
                                        aria-rowindex=move || row_index.get() + 2
                                        aria-selected=move || {
                                            effective_focused_key
                                                .with(|cur| {
                                                    key_stored.with_value(|k| {
                                                        cur.as_deref() == Some(k.as_str())
                                                    })
                                                })
                                                .to_string()
                                        }
                                        class="af-net-outline-row"
                                        on:click=move |_| {
                                            let key = key_stored.get_value();
                                            focused_key.set(Some(key.clone()));
                                            if let Some(row) = row_for_key_untracked(&key) {
                                                on_select.run(row);
                                            }
                                        }
                                    >
                                        <td role="gridcell">
                                            <button
                                                type="button"
                                                tabindex="-1"
                                                class="af-net-key-name-btn"
                                                aria-label=move || row_detail_aria.get()
                                                on:focus=move |_| {
                                                    focused_key.set(Some(key_stored.get_value()));
                                                }
                                            >
                                                <span class="af-v2-name">
                                                    <Icon name=IconName::Key />
                                                    <span class="truncate">
                                                        {move || row_display_name.get()}
                                                    </span>
                                                </span>
                                            </button>
                                        </td>
                                        <td role="gridcell" class="af-v2-num af-v2-mono" data-align="right">
                                            {move || row_id_text.get()}
                                        </td>
                                        <td role="gridcell">
                                            <div class="af-net-usage-cell">
                                                <span class="af-net-usage-value tabular-nums">
                                                    {move || row_used_label.get()}
                                                </span>
                                                <Show when=move || row_meter.get().is_some()>
                                                    <span
                                                        class="af-v2-meter"
                                                        data-tone=move || {
                                                            row_meter.get().and_then(|(_, tone)| tone)
                                                        }
                                                        aria-hidden="true"
                                                    >
                                                        <i style:width=move || {
                                                            row_meter
                                                                .get()
                                                                .map(|(pct, _)| {
                                                                    format!("{pct:.1}%")
                                                                })
                                                                .unwrap_or_else(|| {
                                                                    "0.0%".to_string()
                                                                })
                                                        }></i>
                                                    </span>
                                                </Show>
                                            </div>
                                        </td>
                                        <td role="gridcell" class="af-v2-num" data-align="right">
                                            {move || row_limit_label.get()}
                                        </td>
                                        <td role="gridcell" class="af-v2-num af-v2-mono" data-align="right">
                                            {move || row_port_text.get()}
                                        </td>
                                        <td role="gridcell" class="af-net-outline-col-chev">
                                            <Icon
                                                name=IconName::ChevronRight
                                                class="af-net-row-chev"
                                            />
                                        </td>
                                    </tr>
                                }
                            }
                        />
                    </tbody>
                </table>
            </div>
            <Show when=move || displayed_keys.with(Vec::is_empty)>
                <div class="af-v2-empty">
                    <EmptyState title=Signal::derive(move || {
                        if has_rows.get() {
                            "Grid.noMatchingRows"
                        } else {
                            "Grid.noRows"
                        }
                        .to_string()
                    }) />
                </div>
            </Show>
            <Show when=move || !displayed_keys.with(Vec::is_empty)>
                <div class="af-v2-table-foot af-net-outline-foot">
                    {move || {
                        let template =
                            tt(context, "Use {arrows} and {enter} to open a key");
                        render_kbd_hint(&template)
                    }}
                </div>
            </Show>
        </div>
    }
}

#[component]
pub(super) fn OutlineSettings(
    status: ApiResource,
    #[prop(optional, into)] runner_unavailable: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let is_local_admin = Signal::derive(move || context.is_admin() && !context.is_remote());
    let runner_down = Memo::new(move |_| {
        runner_unavailable.get()
            || status.error.with(|err| {
                err.as_ref()
                    .is_some_and(is_outline_runner_unavailable_error)
            })
    });
    let not_supported = Memo::new(move |_| {
        !runner_down.get()
            && status
                .error
                .with(|err| err.as_ref().is_some_and(is_outline_not_supported_error))
    });
    let view_state = Memo::new(move |_| {
        if runner_down.get() || not_supported.get() {
            return Some(OutlineState::Unavailable);
        }
        status.data.with(|v| {
            if v.is_object() {
                Some(classify_outline_status(v))
            } else {
                None
            }
        })
    });
    let can_fetch_keys = Signal::derive(move || {
        is_local_admin.get()
            && context.can_read_area(PeerArea::Network)
            && !runner_down.get()
            && !not_supported.get()
            && view_state.get() == Some(OutlineState::Running)
    });
    let keys = use_api_when(
        can_fetch_keys,
        "/api/v1/admin/network/outline/keys".to_string(),
    );

    // Reload the key list whenever the page Refresh button or 15 s status poll bumps `status.revision`.
    let last_status_rev = StoredValue::new(status.revision.get_untracked());
    Effect::new(move |_| {
        let rev = status.revision.get();
        if last_status_rev.get_value() != rev {
            last_status_rev.set_value(rev);
            if can_fetch_keys.get_untracked() {
                keys.refresh();
            }
        }
    });

    let refresh_all = move || {
        status.refresh();
        let _ = last_status_rev.try_set_value(status.revision.get_untracked());
        if can_fetch_keys.try_get_untracked() == Some(true) {
            keys.refresh();
        }
    };

    let manager_open = RwSignal::new(false);
    let create_open = RwSignal::new(false);
    let create_name = RwSignal::new(String::new());
    let created_url = RwSignal::new(None::<String>);
    let created_key_meta = RwSignal::new(None::<(String, String)>);
    let created_warning = RwSignal::new(None::<String>);

    let edit_open = RwSignal::new(false);
    let selected = RwSignal::new(Value::Null);
    let edit_form = RwSignal::new(FormDraft::new(json!({ "name": "", "limit_gb": "" })));
    let edit_warning = RwSignal::new(None::<String>);
    let revealed_url = RwSignal::new(None::<String>);
    let revoke_open = RwSignal::new(false);

    // `session_fence_ticket` bumps ONLY on session/server/admin/write-loss changes (dropping
    // everything). Per-modal tickets (`create_ticket`, `edit_ticket`, `reveal_ticket`) also bump
    // on modal close so a closed modal never receives a stale URL while completed mutations
    // still refresh status/keys and show their result toast.
    let session_fence_ticket = RwSignal::new(0u64);
    let creating = RwSignal::new(false);
    let create_ticket = RwSignal::new(0u64);
    let edit_busy = RwSignal::new(false);
    let edit_ticket = RwSignal::new(0u64);
    let revealing = RwSignal::new(false);
    let reveal_ticket = RwSignal::new(0u64);

    // Clear revealed URLs, close modals, and drop in-flight requests on any session, server, admin, or grant epoch change.
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.active_server_id.track();
        let _ = context.is_admin();
        context.area_revocation_epoch(PeerArea::Network);
        session_fence_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        create_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        edit_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        reveal_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        creating.set(false);
        edit_busy.set(false);
        revealing.set(false);
        manager_open.set(false);
        create_open.set(false);
        edit_open.set(false);
        revoke_open.set(false);
        create_name.set(String::new());
        created_url.set(None);
        created_key_meta.set(None);
        created_warning.set(None);
        edit_warning.set(None);
        revealed_url.set(None);
        selected.set(Value::Null);
    });

    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Network) || !is_local_admin.get() {
            session_fence_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            create_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            edit_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            reveal_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            creating.set(false);
            edit_busy.set(false);
            revealing.set(false);
            create_open.set(false);
            revoke_open.set(false);
            created_url.set(None);
            created_key_meta.set(None);
            created_warning.set(None);
            edit_warning.set(None);
            revealed_url.set(None);
        }
    });

    // Closing Create bumps its modal generation and wipes any one-time URL or warning.
    Effect::new(move |_| {
        if !create_open.get() {
            create_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            creating.set(false);
            created_url.set(None);
            created_key_meta.set(None);
            created_warning.set(None);
            create_name.set(String::new());
        }
    });

    // Closing Edit bumps both Edit and Reveal modal generations and wipes any revealed URL.
    Effect::new(move |_| {
        if !edit_open.get() {
            edit_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            reveal_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            edit_busy.set(false);
            revealing.set(false);
            revealed_url.set(None);
            edit_warning.set(None);
            revoke_open.set(false);
        }
    });

    let write_disabled_title = move || {
        if let Some(reason) = context.area_block_reason(PeerArea::Network, true) {
            reason
        } else if runner_down.get() {
            tt(context, "Privileged VPN runner is unavailable.")
        } else {
            String::new()
        }
    };

    let create_key = move || {
        if creating.get_untracked()
            || runner_down.get_untracked()
            || !context.is_admin_untracked()
            || context.is_remote_untracked()
            || !context.can_write_area_untracked(PeerArea::Network)
        {
            return;
        }
        let validated_name = match validate_outline_name_input(&create_name.get_untracked()) {
            Ok(name) => name,
            Err(msg) => {
                context.toast(tt(context, msg), true);
                return;
            }
        };
        create_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let modal_ticket = create_ticket.get_untracked();
        let session_ticket = session_fence_ticket.get_untracked();
        let session_fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Network,
            true,
            true,
            session_fence_ticket,
            session_ticket,
        );
        creating.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(creating, create_ticket, modal_ticket);
        let payload = if validated_name.is_empty() {
            json!({})
        } else {
            json!({ "name": validated_name })
        };
        spawn_local(async move {
            let result = ApiClient
                .post("/api/v1/admin/network/outline/keys", Some(&payload))
                .await;
            if creating.try_get_untracked().is_none() || !session_fence.is_valid() {
                return;
            }
            busy_guard.release();
            let modal_still_open = create_ticket.try_get_untracked() == Some(modal_ticket)
                && create_open.try_get_untracked() == Some(true);
            match result {
                Ok(value) => {
                    // Always refresh status and key list, even if the modal closed mid-request.
                    refresh_all();
                    let url = text(&value, "access_url");
                    let warning = text(&value, "warning");
                    if modal_still_open {
                        if !is_safe_outline_access_url(&url) {
                            context.toast(
                                tt(context, "Outline server returned an invalid access URL"),
                                true,
                            );
                            return;
                        }
                        let key_id = text(&value["key"], "id");
                        let key_name = text(&value["key"], "name");
                        created_key_meta.set(Some((key_id, key_name)));
                        created_warning.set((!warning.trim().is_empty()).then_some(warning));
                        created_url.set(Some(url));
                        context.toast(tt(context, "Outline access key created"), false);
                    } else if warning.trim() == "OUTLINE_RENAME_FAILED" {
                        context.toast(
                            tt(
                                context,
                                "Outline access key created, but setting its name failed. Open Edit from the access keys list to rename it or show its access URL.",
                            ),
                            false,
                        );
                    } else {
                        context.toast(
                            tt(
                                context,
                                "Outline access key created. Open Edit from the access keys list to show its access URL.",
                            ),
                            false,
                        );
                    }
                }
                Err(error) => context.toast(localize_outline_error(context, &error.message), true),
            }
        });
    };

    let save_edit = move || {
        if edit_busy.get_untracked()
            || runner_down.get_untracked()
            || !context.is_admin_untracked()
            || context.is_remote_untracked()
            || !context.can_write_area_untracked(PeerArea::Network)
        {
            return;
        }
        let id = selected.with_untracked(|v| text(v, "id"));
        if id.is_empty() {
            return;
        }
        let sent = draft_value(edit_form);
        let baseline = edit_form.with_untracked(|d| d.baseline().clone());
        let baseline_name = text(&baseline, "name");
        let baseline_limit_gb = text(&baseline, "limit_gb");
        let baseline_limit_bytes = selected.with_untracked(|v| v["data_limit_bytes"].as_u64());
        let draft_name = text(&sent, "name");
        let draft_limit_gb = text(&sent, "limit_gb");

        let payload = match build_outline_update_payload(
            &baseline_name,
            &baseline_limit_gb,
            baseline_limit_bytes,
            &draft_name,
            &draft_limit_gb,
        ) {
            Ok(Some(body)) => body,
            Ok(None) => {
                edit_form.update(FormDraft::reset);
                return;
            }
            Err(msg) => {
                context.toast(tt(context, msg), true);
                return;
            }
        };

        edit_warning.set(None);
        edit_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let modal_ticket = edit_ticket.get_untracked();
        let session_ticket = session_fence_ticket.get_untracked();
        let session_fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Network,
            true,
            true,
            session_fence_ticket,
            session_ticket,
        );
        edit_busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(edit_busy, edit_ticket, modal_ticket);
        spawn_local(async move {
            let path = format!("/api/v1/admin/network/outline/keys/{}", encode(&id));
            let result = ApiClient.request(&path, "PUT", Some(&payload)).await;
            if edit_busy.try_get_untracked().is_none() || !session_fence.is_valid() {
                return;
            }
            busy_guard.release();
            let modal_still_open = edit_ticket.try_get_untracked() == Some(modal_ticket)
                && edit_open.try_get_untracked() == Some(true)
                && selected.try_with_untracked(|v| text(v, "id")).as_deref() == Some(id.as_str());
            match result {
                Ok(value) => {
                    // Merge partial/full update into the existing row immediately, then refresh.
                    let _ = keys
                        .data
                        .try_update(|data| apply_key_update_to_list(data, &id, &value));
                    refresh_all();
                    let warning = text(&value, "warning");
                    let has_warning = !warning.trim().is_empty();
                    if modal_still_open {
                        let next_selected =
                            selected.with_untracked(|cur| merge_outline_key_update(cur, &value));
                        let canonical = json!({
                            "name": text(&next_selected, "name"),
                            "limit_gb": bytes_to_gb_input(next_selected["data_limit_bytes"].as_u64()),
                        });
                        selected.set(next_selected);
                        edit_form.update(|draft| {
                            let _ = draft.acknowledge_saved(&sent, canonical);
                        });
                        if has_warning {
                            edit_warning.set(Some(warning.clone()));
                        }
                    }
                    if has_warning {
                        context.toast(localize_outline_warning(context, &warning), false);
                    } else {
                        context.toast(tt(context, "Outline access key updated"), false);
                    }
                }
                Err(error) => {
                    if error.status == 404 || error.code.as_deref() == Some("OUTLINE_KEY_NOT_FOUND")
                    {
                        refresh_all();
                    }
                    context.toast(localize_outline_error(context, &error.message), true);
                }
            }
        });
    };

    let reveal_access_url = move || {
        if revealing.get_untracked()
            || runner_down.get_untracked()
            || !context.is_admin_untracked()
            || context.is_remote_untracked()
            || !context.can_write_area_untracked(PeerArea::Network)
        {
            return;
        }
        let id = selected.with_untracked(|v| text(v, "id"));
        if id.is_empty() {
            return;
        }
        reveal_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = reveal_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Network,
            true,
            true,
            reveal_ticket,
            ticket,
        );
        revealing.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(revealing, reveal_ticket, ticket);
        spawn_local(async move {
            let path = format!(
                "/api/v1/admin/network/outline/keys/{}/access-url",
                encode(&id)
            );
            let result = ApiClient.post(&path, None).await;
            if revealing.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    let url = text(&value, "access_url");
                    if !is_safe_outline_access_url(&url) {
                        context.toast(
                            tt(context, "Outline server returned an invalid access URL"),
                            true,
                        );
                        return;
                    }
                    if edit_open.try_get_untracked() == Some(true)
                        && selected.with_untracked(|v| text(v, "id")) == id
                    {
                        revealed_url.set(Some(url));
                    }
                }
                Err(error) => {
                    if error.status == 404 || error.code.as_deref() == Some("OUTLINE_KEY_NOT_FOUND")
                    {
                        refresh_all();
                    }
                    context.toast(localize_outline_error(context, &error.message), true);
                }
            }
        });
    };

    let confirm_revoke = Callback::new(move |()| {
        if edit_busy.get_untracked()
            || runner_down.get_untracked()
            || !context.is_admin_untracked()
            || context.is_remote_untracked()
            || !context.can_write_area_untracked(PeerArea::Network)
        {
            return;
        }
        let id = selected.with_untracked(|v| text(v, "id"));
        if id.is_empty() {
            return;
        }
        edit_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let modal_ticket = edit_ticket.get_untracked();
        let session_ticket = session_fence_ticket.get_untracked();
        let session_fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Network,
            true,
            true,
            session_fence_ticket,
            session_ticket,
        );
        edit_busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(edit_busy, edit_ticket, modal_ticket);
        spawn_local(async move {
            let path = format!("/api/v1/admin/network/outline/keys/{}", encode(&id));
            let result = ApiClient.delete(&path, None).await;
            if edit_busy.try_get_untracked().is_none() || !session_fence.is_valid() {
                return;
            }
            busy_guard.release();
            let modal_still_open = edit_ticket.try_get_untracked() == Some(modal_ticket)
                && selected.try_with_untracked(|v| text(v, "id")).as_deref() == Some(id.as_str());
            match result {
                Ok(_) => {
                    // Always refresh status and key list, even if the modal closed mid-request.
                    refresh_all();
                    if modal_still_open && revoke_open.try_get_untracked().is_some() {
                        revoke_open.set(false);
                        edit_open.set(false);
                        revealed_url.set(None);
                        edit_warning.set(None);
                        selected.set(Value::Null);
                    }
                    context.toast(tt(context, "Outline access key revoked"), false);
                }
                Err(error) => {
                    if error.status == 404 || error.code.as_deref() == Some("OUTLINE_KEY_NOT_FOUND")
                    {
                        refresh_all();
                    }
                    context.toast(localize_outline_error(context, &error.message), true);
                }
            }
        });
    });

    let key_rows = Signal::derive(move || {
        let mut rows = keys
            .data
            .with(|v| v["keys"].as_array().cloned().unwrap_or_default());
        rows.sort_by_key(outline_key_sort_key);
        rows.into_iter()
            .map(|mut key| {
                let id = text(&key, "id");
                let raw_name = text(&key, "name");
                key["display_name"] = json!(if raw_name.trim().is_empty() {
                    tt_with(context, "Key {id}", &[("id", &id)])
                } else {
                    raw_name
                });
                key["transfer_30d_label"] = json!(key["transfer_30d_bytes"]
                    .as_u64()
                    .map(|bytes| fmt_outline_bytes(context, bytes))
                    .unwrap_or_default());
                key["data_limit_label"] = json!(match key["data_limit_bytes"].as_u64() {
                    Some(bytes) => fmt_outline_bytes(context, bytes),
                    None => tt(context, "No limit"),
                });
                key
            })
            .collect::<Vec<_>>()
    });

    view! {
        <Show
            when=move || is_local_admin.get()
            fallback=move || {
                view! {
                    <div class="af-v2-panel af-v2-empty">
                        <EmptyState title="Outline VPN is managed locally" />
                    </div>
                }
            }
        >
            <div class="min-w-0 max-w-full">
                <OutlineResourceFeedback
                    resource=status
                    suppress_error=Signal::derive(move || runner_down.get() || not_supported.get())
                />
                {move || {
                    if runner_down.get() {
                        return view! {
                            <div class="min-w-0 max-w-full">
                                <section class="af-v2-section min-w-0 max-w-full">
                                    <div class="af-v2-section-head af-section-head">
                                        <h3>{move || tt(context, "Outline")}</h3>
                                        <OutlineStateChip state=OutlineState::Unavailable />
                                        <div class="af-v2-section-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                data-variant="ghost"
                                                disabled=true
                                                title=move || tt(context, "Privileged VPN runner is unavailable.")
                                            >
                                                {move || tt(context, "Outline Manager access")}
                                            </button>
                                            <button
                                                type="button"
                                                class="af-btn-primary"
                                                disabled=true
                                                title=move || tt(context, "Privileged VPN runner is unavailable.")
                                            >
                                                <Icon name=IconName::Plus />
                                                {move || tt(context, "Create access key")}
                                            </button>
                                        </div>
                                    </div>
                                    <div class="af-v2-panel">
                                        <dl class="af-v2-facts" data-cols="4">
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Server name")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Version")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Access key host")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Default data limit")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                        </dl>
                                        <dl class="af-v2-facts" data-cols="4">
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Metrics sharing")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                            <div class="af-v2-fact">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Created")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                            <div class="af-v2-fact af-v2-fact--wide">
                                                <dt class="af-v2-fact-label">{move || tt(context, "Daemon")}</dt>
                                                <dd class="af-v2-fact-value">{fmt_or_dash("")}</dd>
                                            </div>
                                        </dl>
                                    </div>
                                </section>
                                <section class="af-v2-section min-w-0 max-w-full">
                                    <div class="af-v2-section-head">
                                        <h3>{move || tt(context, "Access keys")}</h3>
                                    </div>
                                    <div class="af-v2-panel">
                                        <div class="af-v2-empty">
                                            {move || tt(context, "Unavailable while the runner is down")}
                                        </div>
                                    </div>
                                </section>
                            </div>
                        }
                        .into_any();
                    }
                    if not_supported.get() {
                        return view! {
                            <section class="af-v2-section min-w-0 max-w-full">
                                <div class="af-v2-section-head af-section-head">
                                    <h3>{move || tt(context, "Outline")}</h3>
                                    <OutlineStateChip state=OutlineState::Unavailable />
                                </div>
                                <div class="af-v2-panel af-v2-empty">
                                    <p class="text-sm text-[var(--af-fg-muted)]">
                                        {move || tt(
                                            context,
                                            "Outline management is not available on this server. Update AetherFlow to manage access keys.",
                                        )}
                                    </p>
                                </div>
                            </section>
                        }
                        .into_any();
                    }
                    let Some(state) = view_state.get() else {
                        return ().into_any();
                    };
                    match state {
                        OutlineState::Unavailable => ().into_any(),
                        OutlineState::NotInstalled => view! {
                            <section class="af-v2-section min-w-0 max-w-full">
                                <div class="af-v2-panel af-v2-empty">
                                    <h3 class="af-v2-empty-title">
                                        {move || tt(context, "Outline VPN isn't installed")}
                                    </h3>
                                    <p class="af-v2-empty-desc">
                                        {move || tt(
                                            context,
                                            "Install Outline VPN from Marketplace to create and manage Shadowsocks access keys.",
                                        )}
                                    </p>
                                    <div class="af-v2-empty-actions">
                                        <button
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm"
                                            on:click=move |_| context.select_tab(TabId::Marketplace)
                                        >
                                            {move || tt(context, "Install from Marketplace")}
                                        </button>
                                    </div>
                                </div>
                            </section>
                        }
                        .into_any(),
                        OutlineState::Unconfigured | OutlineState::Inactive => {
                            view! {
                                <section class="af-v2-section min-w-0 max-w-full">
                                    <div class="af-v2-section-head af-section-head">
                                        <h3>{move || tt(context, "Outline")}</h3>
                                        <OutlineStateChip state=state />
                                    </div>
                                    <div role="status" class="af-v2-callout" data-tone="warn">
                                        <Icon name=IconName::TriangleAlert />
                                        <div class="min-w-0">
                                            <p class="af-v2-callout-body">
                                                {move || {
                                                    if state == OutlineState::Unconfigured {
                                                        tt(
                                                            context,
                                                            "Outline VPN is installed, but its Manager configuration is missing or invalid. Open Services or reinstall Outline VPN in Marketplace.",
                                                        )
                                                    } else {
                                                        let raw_svc = status
                                                            .data
                                                            .with(|v| text(v, "service_state"));
                                                        tt(context, outline_service_notice_key(&raw_svc))
                                                    }
                                                }}
                                            </p>
                                        </div>
                                        <div class="af-v2-callout-actions">
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--xs"
                                                data-tone="warn"
                                                on:click=move |_| context.select_tab(TabId::Services)
                                            >
                                                {move || tt(context, "Open in Services")}
                                            </button>
                                        </div>
                                    </div>
                                    <Show when=move || {
                                        status.data.with(|v| !text(v, "error").trim().is_empty())
                                    }>
                                        <div role="alert" class="af-v2-callout" data-tone="bad">
                                            <Icon name=IconName::CircleAlert />
                                            <div class="min-w-0">
                                                <p class="af-v2-callout-body">
                                                    {move || {
                                                        status.data.with(|v| {
                                                            localize_outline_error(
                                                                context,
                                                                &text(v, "error"),
                                                            )
                                                        })
                                                    }}
                                                </p>
                                            </div>
                                        </div>
                                    </Show>
                                </section>
                            }
                            .into_any()
                        }
                        OutlineState::Error => {
                            view! {
                                <section class="af-v2-section min-w-0 max-w-full">
                                    <div class="af-v2-section-head af-section-head">
                                        <h3>{move || tt(context, "Outline")}</h3>
                                        <OutlineStateChip state=OutlineState::Error />
                                        <div class="af-v2-section-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                on:click=move |_| manager_open.set(true)
                                            >
                                                {move || tt(context, "Outline Manager access")}
                                            </button>
                                        </div>
                                    </div>
                                    <div role="alert" class="af-v2-callout" data-tone="bad">
                                        <Icon name=IconName::CircleAlert />
                                        <div class="min-w-0">
                                            <p class="af-v2-callout-body">
                                                {move || {
                                                    let err = status.data.with(|v| text(v, "error"));
                                                    if err.trim().is_empty() {
                                                        let raw_svc = status
                                                            .data
                                                            .with(|v| text(v, "service_state"));
                                                        tt(context, outline_service_notice_key(&raw_svc))
                                                    } else {
                                                        localize_outline_error(context, &err)
                                                    }
                                                }}
                                            </p>
                                        </div>
                                        <div class="af-v2-callout-actions">
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--xs"
                                                data-tone="danger"
                                                on:click=move |_| context.select_tab(TabId::Services)
                                            >
                                                {move || tt(context, "Open in Services")}
                                            </button>
                                        </div>
                                    </div>
                                </section>
                            }
                            .into_any()
                        }
                        OutlineState::Running => {
                            view! {
                                <div class="min-w-0 max-w-full">
                                    <section class="af-v2-section min-w-0 max-w-full">
                                        <div class="af-v2-section-head af-section-head">
                                            <h3>{move || tt(context, "Outline")}</h3>
                                            <OutlineStateChip state=OutlineState::Running />
                                            <div class="af-v2-section-actions">
                                                <button
                                                    type="button"
                                                    class="af-btn"
                                                    data-variant="ghost"
                                                    on:click=move |_| manager_open.set(true)
                                                >
                                                    {move || tt(context, "Outline Manager access")}
                                                </button>
                                                <button
                                                    type="button"
                                                    class="af-btn-primary"
                                                    disabled=move || {
                                                        creating.get()
                                                            || runner_down.get()
                                                            || !context.can_write_area(PeerArea::Network)
                                                    }
                                                    title=write_disabled_title
                                                    on:click=move |_| {
                                                        if runner_down.get_untracked() {
                                                            return;
                                                        }
                                                        create_ticket.update(|ticket| {
                                                            *ticket = ticket.wrapping_add(1)
                                                        });
                                                        creating.set(false);
                                                        create_name.set(String::new());
                                                        created_url.set(None);
                                                        created_key_meta.set(None);
                                                        created_warning.set(None);
                                                        create_open.set(true);
                                                    }
                                                >
                                                    <Icon name=IconName::Plus />
                                                    {move || tt(context, "Create access key")}
                                                </button>
                                            </div>
                                        </div>
                                        <div class="af-v2-panel">
                                            <dl class="af-v2-facts" data-cols="4">
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Server name")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value af-net-fact-text">
                                                        {move || {
                                                            status.data.with(|v| {
                                                                fmt_or_dash(&text(&v["server"], "name"))
                                                            })
                                                        }}
                                                    </dd>
                                                </div>
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Version")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value">
                                                        {move || {
                                                            let val = status
                                                                .data
                                                                .with(|v| text(&v["server"], "version"));
                                                            if val.trim().is_empty() {
                                                                view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                                            } else {
                                                                let title = val.clone();
                                                                view! {
                                                                    <span class="af-v2-mono" title=title>{val}</span>
                                                                }
                                                                .into_any()
                                                            }
                                                        }}
                                                    </dd>
                                                </div>
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Access key host")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value">
                                                        {move || {
                                                            let formatted = status.data.with(|v| {
                                                                let host = text(
                                                                    &v["server"],
                                                                    "hostname_for_access_keys",
                                                                );
                                                                let port = v["server"]["port_for_new_access_keys"]
                                                                    .as_u64()
                                                                    .unwrap_or(0);
                                                                format_access_key_host(&host, port)
                                                            });
                                                            if formatted.trim().is_empty() {
                                                                view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                                            } else {
                                                                let title = formatted.clone();
                                                                view! {
                                                                    <span class="af-v2-mono" title=title>
                                                                        {formatted}
                                                                    </span>
                                                                }
                                                                .into_any()
                                                            }
                                                        }}
                                                    </dd>
                                                </div>
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Default data limit")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value tabular-nums">
                                                        {move || {
                                                            status.data.with(|v| {
                                                                match v["server"]["access_key_data_limit_bytes"]
                                                                    .as_u64()
                                                                {
                                                                    Some(bytes) => fmt_outline_bytes(context, bytes),
                                                                    None => tt(context, "No limit"),
                                                                }
                                                            })
                                                        }}
                                                    </dd>
                                                </div>
                                            </dl>
                                            <dl class="af-v2-facts" data-cols="4">
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Metrics sharing")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value">
                                                        {move || {
                                                            status.data.with(|v| {
                                                                if v["server"]["metrics_enabled"].as_bool()
                                                                    == Some(true)
                                                                {
                                                                    tt(context, "On")
                                                                } else {
                                                                    tt(context, "Off")
                                                                }
                                                            })
                                                        }}
                                                    </dd>
                                                </div>
                                                <div class="af-v2-fact">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Created")}
                                                    </dt>
                                                    <dd
                                                        class="af-v2-fact-value tabular-nums"
                                                        title=move || {
                                                            status.data.with(|v| text(&v["server"], "created_at"))
                                                        }
                                                    >
                                                        {move || {
                                                            let loc = crate::tabs::l10n::locale(context);
                                                            status.data.with(|v| {
                                                                format_outline_created_date(
                                                                    &text(&v["server"], "created_at"),
                                                                    &loc,
                                                                )
                                                            })
                                                        }}
                                                    </dd>
                                                </div>
                                                <div class="af-v2-fact af-v2-fact--wide">
                                                    <dt class="af-v2-fact-label">
                                                        {move || tt(context, "Daemon")}
                                                    </dt>
                                                    <dd class="af-v2-fact-value">
                                                        {move || {
                                                            let raw = status
                                                                .data
                                                                .with(|v| text(v, "service_state"));
                                                            let (label, tone) = service_state_v2_meta(&raw);
                                                            view! {
                                                                <span class="af-v2-status" data-tone=tone>
                                                                    <span class="af-v2-dot" data-tone=tone aria-hidden="true"></span>
                                                                    {tt(context, label)}
                                                                </span>
                                                            }
                                                        }}
                                                    </dd>
                                                </div>
                                            </dl>
                                        </div>
                                    </section>

                                    <section class="af-v2-section min-w-0 max-w-full">
                                        <div class="af-v2-section-head">
                                            <h3>{move || tt(context, "Access keys")}</h3>
                                        </div>
                                        <OutlineResourceFeedback
                                            resource=keys
                                            suppress_error=Signal::derive(move || runner_down.get())
                                        />
                                        <OutlineKeysGrid
                                            rows=key_rows
                                            on_select=Callback::new(move |key: Value| {
                                                if edit_busy.get_untracked() || runner_down.get_untracked() {
                                                    return;
                                                }
                                                edit_ticket.update(|ticket| {
                                                    *ticket = ticket.wrapping_add(1)
                                                });
                                                reveal_ticket.update(|ticket| {
                                                    *ticket = ticket.wrapping_add(1)
                                                });
                                                let name = text(&key, "name");
                                                let limit_gb = bytes_to_gb_input(
                                                    key["data_limit_bytes"].as_u64(),
                                                );
                                                edit_form.update(|draft| {
                                                    draft.mark_saved(json!({
                                                        "name": name,
                                                        "limit_gb": limit_gb,
                                                    }));
                                                });
                                                edit_warning.set(None);
                                                revealed_url.set(None);
                                                revealing.set(false);
                                                selected.set(key);
                                                edit_open.set(true);
                                            })
                                        />
                                    </section>
                                </div>
                            }
                            .into_any()
                        }
                    }
                }}

                <div>
                    <Show when=move || manager_open.get() && is_local_admin.get()>
                        <Modal
                            open=manager_open
                            title=Signal::derive(move || tt(context, "Outline Manager access"))
                        >
                            <div class="af-net-outline-manager">
                                <crate::tabs::services::OutlineManagerAccess />
                            </div>
                        </Modal>
                    </Show>

                    <Modal open=create_open title="Create Outline access key">
                        {move || {
                            if let Some(url) = created_url.get() {
                                let meta = created_key_meta.get();
                                let warn = created_warning.get();
                                view! {
                                    {meta.map(|(id, name)| {
                                        let display_name = if name.trim().is_empty() {
                                            tt_with(context, "Key {id}", &[("id", &id)])
                                        } else {
                                            name
                                        };
                                        view! {
                                            <div class="flex flex-wrap items-baseline justify-between gap-2 mb-3">
                                                <p class="text-sm font-medium text-[var(--af-fg-primary)]">
                                                    {display_name}
                                                </p>
                                                {(!id.is_empty()).then(|| view! {
                                                    <span class="text-xs text-[var(--af-fg-muted)] tabular-nums">
                                                        {tt_with(context, "Key ID {id}", &[("id", &id)])}
                                                    </span>
                                                })}
                                            </div>
                                        }
                                    })}
                                    {warn.map(|code| {
                                        view! {
                                            <div role="status" class="af-v2-callout mb-3" data-tone="warn">
                                                <Icon name=IconName::TriangleAlert />
                                                <div class="min-w-0">
                                                    <p class="af-v2-callout-body">
                                                        {localize_outline_warning(context, &code)}
                                                    </p>
                                                </div>
                                            </div>
                                        }
                                    })}
                                    <OutlineOneTimeAccessUrl
                                        url=Signal::derive(move || url.clone())
                                        input_id="outline-created-access-url"
                                    />
                                    <div class="af-actions af-actions-end mt-5">
                                        <button
                                            type="button"
                                            class="af-btn-primary"
                                            on:click=move |_| create_open.set(false)
                                        >
                                            {move || tt(context, "Done")}
                                        </button>
                                    </div>
                                }
                                .into_any()
                            } else {
                                view! {
                                    <div class="space-y-4">
                                        <div class="af-v2-field min-w-0">
                                            <label for="outline-create-key-name">
                                                {move || tt(context, "Key name (optional)")}
                                            </label>
                                            <input
                                                id="outline-create-key-name"
                                                type="text"
                                                class="af-v2-input af-input w-full min-w-0"
                                                autocomplete="off"
                                                disabled=move || creating.get()
                                                placeholder=move || tt(context, "e.g. Laptop or Phone")
                                                prop:value=move || create_name.get()
                                                on:input=move |event| create_name.set(event_target_value(&event))
                                            />
                                        </div>
                                        <div class="af-actions af-actions-end pt-2">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                data-variant="ghost"
                                                disabled=move || creating.get()
                                                on:click=move |_| create_open.set(false)
                                            >
                                                {move || tt(context, "Cancel")}
                                            </button>
                                            <button
                                                type="button"
                                                class="af-btn-primary"
                                                disabled=move || {
                                                    creating.get()
                                                        || runner_down.get()
                                                        || !context.can_write_area(PeerArea::Network)
                                                }
                                                title=write_disabled_title
                                                on:click=move |_| create_key()
                                            >
                                                {move || {
                                                    if creating.get() {
                                                        tt(context, "Creating…")
                                                    } else {
                                                        tt(context, "Create access key")
                                                    }
                                                }}
                                            </button>
                                        </div>
                                    </div>
                                }
                                .into_any()
                            }
                        }}
                    </Modal>

                    <Modal open=edit_open title="Edit Outline access key">
                        <p class="text-xs text-[var(--af-fg-muted)] tabular-nums mb-4">
                            {move || {
                                let id = selected.with(|v| text(v, "id"));
                                tt_with(context, "Key ID {id}", &[("id", &id)])
                            }}
                        </p>
                        <div class="grid sm:grid-cols-2 gap-3">
                            <DraftInput draft=edit_form field="name" label="Key name" />
                            <div>
                                <label class="block min-w-0">
                                    <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                                        {move || tt(context, "Data limit (GB)")}
                                    </span>
                                    <input
                                        type="text"
                                        inputmode="decimal"
                                        class="af-v2-input af-input w-full min-w-0"
                                        autocomplete="off"
                                        placeholder=move || tt(context, "No limit")
                                        disabled=move || edit_busy.get()
                                        prop:value=move || text(&draft_value(edit_form), "limit_gb")
                                        on:input=move |event| {
                                            edit(
                                                edit_form,
                                                "limit_gb",
                                                json!(event_target_value(&event)),
                                            )
                                        }
                                    />
                                </label>
                                <p class="text-xs text-[var(--af-fg-muted)] mt-1">
                                    {move || tt(context, "Leave empty for no limit.")}
                                </p>
                            </div>
                        </div>
                        <div class="mt-4">
                            <Show
                                when=move || revealed_url.with(Option::is_some)
                                fallback=move || {
                                    view! {
                                        <div class="af-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                disabled=move || {
                                                    revealing.get()
                                                        || runner_down.get()
                                                        || !context.can_write_area(PeerArea::Network)
                                                }
                                                title=write_disabled_title
                                                on:click=move |_| reveal_access_url()
                                            >
                                                <Icon name=IconName::Eye />
                                                {move || {
                                                    if revealing.get() {
                                                        tt(context, "Loading access URL…")
                                                    } else {
                                                        tt(context, "Show access URL")
                                                    }
                                                }}
                                            </button>
                                        </div>
                                    }
                                }
                            >
                                {move || {
                                    revealed_url.get().map(|url| {
                                        view! {
                                            <OutlineOneTimeAccessUrl
                                                url=Signal::derive(move || url.clone())
                                                input_id="outline-revealed-access-url"
                                            />
                                            <div class="af-actions mt-3">
                                                <button
                                                    type="button"
                                                    class="af-btn"
                                                    on:click=move |_| {
                                                        reveal_ticket.update(|ticket| {
                                                            *ticket = ticket.wrapping_add(1)
                                                        });
                                                        revealing.set(false);
                                                        revealed_url.set(None);
                                                    }
                                                >
                                                    {move || tt(context, "Hide access URL")}
                                                </button>
                                            </div>
                                        }
                                    })
                                }}
                            </Show>
                        </div>
                        <Show when=move || edit_warning.with(Option::is_some)>
                            {move || {
                                edit_warning.get().map(|code| {
                                    view! {
                                        <div role="status" class="af-v2-callout mt-3" data-tone="warn">
                                            <Icon name=IconName::TriangleAlert />
                                            <div class="min-w-0">
                                                <p class="af-v2-callout-body">
                                                    {localize_outline_warning(context, &code)}
                                                </p>
                                            </div>
                                        </div>
                                    }
                                })
                            }}
                        </Show>
                        <div
                            class="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 mt-5"
                            data-testid="outline-edit-footer"
                        >
                            <div class="af-actions">
                                <button
                                    type="button"
                                    class="af-btn"
                                    data-tone="danger"
                                    data-testid="outline-edit-revoke"
                                    disabled=move || {
                                        edit_busy.get()
                                            || runner_down.get()
                                            || !context.can_write_area(PeerArea::Network)
                                    }
                                    title=write_disabled_title
                                    on:click=move |_| revoke_open.set(true)
                                >
                                    {move || tt(context, "Revoke key")}
                                </button>
                            </div>
                            <div class="af-actions af-actions-end">
                                // A clean dialog form says nothing: the disabled primary is enough.
                                // The live region stays mounted (off-screen) so edits are announced.
                                <span
                                    role="status"
                                    data-testid="outline-edit-status"
                                    class="text-xs text-slate-400 basis-full text-end me-3 sm:basis-auto sm:me-2"
                                    class:sr-only=move || !edit_form.with(FormDraft::is_dirty)
                                >
                                    {move || {
                                        edit_form
                                            .with(FormDraft::is_dirty)
                                            .then(|| tt(context, "Common.unsavedChanges"))
                                    }}
                                </span>
                                <button
                                    type="button"
                                    class="af-btn"
                                    data-testid="outline-edit-discard"
                                    disabled=move || {
                                        edit_busy.get() || !edit_form.with(FormDraft::is_dirty)
                                    }
                                    on:click=move |_| edit_form.update(FormDraft::reset)
                                >
                                    {move || tt(context, "Common.discardChanges")}
                                </button>
                                <button
                                    type="button"
                                    class="af-btn-primary"
                                    data-testid="outline-edit-save"
                                    disabled=move || {
                                        edit_busy.get()
                                            || runner_down.get()
                                            || !context.can_write_area(PeerArea::Network)
                                            || !edit_form.with(FormDraft::is_dirty)
                                    }
                                    title=write_disabled_title
                                    on:click=move |_| save_edit()
                                >
                                    {move || {
                                        if edit_busy.get() {
                                            tt(context, "Common.saving")
                                        } else {
                                            tt(context, "Common.saveChanges")
                                        }
                                    }}
                                </button>
                            </div>
                        </div>
                    </Modal>

                    <ConfirmDialog
                        open=revoke_open
                        title="Revoke this Outline access key?"
                        message="Anyone using this access key will immediately lose VPN access. This action cannot be undone."
                        confirm_label="Revoke key"
                        busy=edit_busy
                        danger=true
                        on_confirm=confirm_revoke
                    />
                </div>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_outline_status_covers_not_installed_unconfigured_inactive_running_and_error() {
        assert_eq!(
            classify_outline_status(
                &json!({ "installed": false, "service_state": "not_installed", "configured": false })
            ),
            OutlineState::NotInstalled
        );
        assert_eq!(
            classify_outline_status(
                &json!({ "installed": true, "service_state": "inactive", "configured": false })
            ),
            OutlineState::Unconfigured
        );
        assert_eq!(
            classify_outline_status(
                &json!({ "installed": true, "service_state": "inactive", "configured": true, "server": null })
            ),
            OutlineState::Inactive
        );
        assert_eq!(
            classify_outline_status(
                &json!({ "installed": true, "service_state": "failed", "configured": true, "server": null })
            ),
            OutlineState::Error
        );
        assert_eq!(
            classify_outline_status(&json!({
                "installed": true,
                "service_state": "active",
                "configured": true,
                "server": { "name": "Outline" }
            })),
            OutlineState::Running
        );
        assert_eq!(
            classify_outline_status(&json!({
                "installed": true,
                "service_state": "active",
                "configured": true,
                "server": null,
                "error": "Outline management API is unreachable"
            })),
            OutlineState::Error
        );
    }

    #[test]
    fn gb_and_bytes_helpers_round_trip_and_validate_bounds() {
        assert_eq!(bytes_to_gb_input(None), "");
        assert_eq!(bytes_to_gb_input(Some(0)), "0");
        assert_eq!(bytes_to_gb_input(Some(10_000_000_000)), "10");
        assert_eq!(bytes_to_gb_input(Some(50_000_000_000)), "50");
        assert_eq!(bytes_to_gb_input(Some(1_500_000_000)), "1.5");
        assert_eq!(bytes_to_gb_input(Some(250_000_000)), "0.25");
        // Sub-1-MB and non-round byte limits must never be truncated to 0 or lose precision.
        assert_eq!(bytes_to_gb_input(Some(500_000)), "0.0005");
        assert_eq!(bytes_to_gb_input(Some(100)), "0.0000001");
        assert_eq!(bytes_to_gb_input(Some(1_073_741_824)), "1.073741824");
        assert_eq!(
            parse_gb_input_to_bytes(&bytes_to_gb_input(Some(1_073_741_824))),
            Ok(Some(1_073_741_824))
        );

        assert_eq!(parse_gb_input_to_bytes(""), Ok(None));
        assert_eq!(parse_gb_input_to_bytes("   "), Ok(None));
        assert_eq!(parse_gb_input_to_bytes("0"), Ok(Some(0)));
        assert_eq!(parse_gb_input_to_bytes("10"), Ok(Some(10_000_000_000)));
        assert_eq!(parse_gb_input_to_bytes("1.5"), Ok(Some(1_500_000_000)));
        // Decimal comma locales (de, dk, es, fr).
        assert_eq!(parse_gb_input_to_bytes("1,5"), Ok(Some(1_500_000_000)));
        assert_eq!(parse_gb_input_to_bytes("0,25"), Ok(Some(250_000_000)));
        assert!(parse_gb_input_to_bytes("1,2,3").is_err());
        assert!(parse_gb_input_to_bytes("1,000.5").is_err());
        assert!(parse_gb_input_to_bytes("-1").is_err());
        assert!(parse_gb_input_to_bytes("NaN").is_err());
        assert!(parse_gb_input_to_bytes("inf").is_err());
        assert!(parse_gb_input_to_bytes("abc").is_err());
        assert!(parse_gb_input_to_bytes("10000000").is_err());
    }

    #[test]
    fn build_outline_update_payload_sends_only_changed_fields() {
        // Unchanged -> no request.
        assert_eq!(
            build_outline_update_payload("Laptop", "50", Some(50_000_000_000), "Laptop", "50"),
            Ok(None)
        );
        // Equivalent formatting (e.g. "50.0" vs "50" or whitespace-padded name) -> no request.
        assert_eq!(
            build_outline_update_payload("Laptop", "50", Some(50_000_000_000), " Laptop ", "50.0"),
            Ok(None)
        );
        // Rename only -> sends ONLY name; never resends or truncates sub-1-MB / non-round limit.
        assert_eq!(
            build_outline_update_payload(
                "Laptop",
                "0.0005",
                Some(500_000),
                "Work Laptop",
                "0.0005"
            ),
            Ok(Some(json!({ "name": "Work Laptop" })))
        );
        // Limit cleared -> sends ONLY data_limit_bytes: null (no name).
        assert_eq!(
            build_outline_update_payload("Laptop", "50", Some(50_000_000_000), "Laptop", ""),
            Ok(Some(json!({ "data_limit_bytes": null })))
        );
        // Limit-only edit works even when an externally set name exceeds 100 chars.
        let long_name = "x".repeat(120);
        assert_eq!(
            build_outline_update_payload(&long_name, "", None, &long_name, "12,5"),
            Ok(Some(json!({ "data_limit_bytes": 12_500_000_000u64 })))
        );
        // Both changed -> sends both.
        assert_eq!(
            build_outline_update_payload("Laptop", "50", Some(50_000_000_000), "Phone", "25"),
            Ok(Some(
                json!({ "name": "Phone", "data_limit_bytes": 25_000_000_000u64 })
            ))
        );
    }

    #[test]
    fn format_outline_created_date_includes_year_across_locales() {
        let iso = "2026-09-03T11:08:00Z";
        assert_eq!(format_outline_created_date(iso, "en"), "Sep 3, 2026");
        assert_eq!(format_outline_created_date(iso, "de"), "3. Sept. 2026");
        assert_eq!(format_outline_created_date(iso, "dk"), "3. sep. 2026");
        assert_eq!(format_outline_created_date(iso, "es"), "3 sept 2026");
        assert_eq!(format_outline_created_date(iso, "fr"), "3 sept. 2026");
        assert_eq!(format_outline_created_date(iso, "zh"), "2026年9月3日");
        assert_eq!(format_outline_created_date("", "en"), "—");
    }

    #[test]
    fn merge_outline_key_update_preserves_untouched_fields_on_partial_readback() {
        let existing = json!({
            "id": "0",
            "name": "alex-laptop",
            "port": 28442,
            "method": "chacha20-ietf-poly1305",
            "data_limit_bytes": 50_000_000_000u64,
            "transfer_30d_bytes": 46_200_000_000u64
        });
        // Partial rename-only response omits data_limit_bytes/port/method/transfer_30d_bytes.
        let partial_rename = json!({
            "key": { "id": "0", "name": "alex-workstation" },
            "partial": true,
            "warning": "OUTLINE_READBACK_FAILED"
        });
        let merged = merge_outline_key_update(&existing, &partial_rename);
        assert_eq!(merged["id"], "0");
        assert_eq!(merged["name"], "alex-workstation");
        assert_eq!(merged["port"], 28442);
        assert_eq!(merged["data_limit_bytes"], 50_000_000_000u64);
        assert_eq!(merged["transfer_30d_bytes"], 46_200_000_000u64);

        // Partial limit-removal response explicitly sets data_limit_bytes to null while keeping name/port.
        let partial_clear = json!({
            "key": { "id": "0", "data_limit_bytes": null },
            "partial": true,
            "warning": "OUTLINE_READBACK_FAILED"
        });
        let merged_clear = merge_outline_key_update(&merged, &partial_clear);
        assert_eq!(merged_clear["name"], "alex-workstation");
        assert_eq!(merged_clear["port"], 28442);
        assert!(merged_clear["data_limit_bytes"].is_null());

        // List helper merges in-place for matching key id only.
        let mut list = json!({ "keys": [existing, { "id": "1", "name": "other" }] });
        apply_key_update_to_list(&mut list, "0", &partial_rename);
        assert_eq!(list["keys"][0]["name"], "alex-workstation");
        assert_eq!(list["keys"][0]["data_limit_bytes"], 50_000_000_000u64);
        assert_eq!(list["keys"][1]["name"], "other");
    }

    #[test]
    fn outline_error_classifiers_and_sentence_case_service_notices() {
        assert!(is_outline_runner_unavailable_error(
            &af_web_core::api::ApiError {
                status: 503,
                message: "Privileged runner is unavailable; check aetherflow-runner".into(),
                code: Some("OUTLINE_UNAVAILABLE".into()),
            }
        ));
        assert!(is_outline_runner_unavailable_error(
            &af_web_core::api::ApiError {
                status: 503,
                message: "Down".into(),
                code: Some("RUNNER_UNAVAILABLE".into()),
            }
        ));
        assert!(!is_outline_runner_unavailable_error(
            &af_web_core::api::ApiError {
                status: 503,
                message: "Outline management API timed out".into(),
                code: Some("OUTLINE_UNAVAILABLE".into()),
            }
        ));
        assert!(is_outline_not_supported_error(
            &af_web_core::api::ApiError {
                status: 404,
                message: "Outline management is not available on this server.".into(),
                code: Some("OUTLINE_NOT_SUPPORTED".into()),
            }
        ));
        assert!(is_outline_not_supported_error(
            &af_web_core::api::ApiError {
                status: 404,
                message: "Not found".into(),
                code: None,
            }
        ));
        assert!(!is_outline_not_supported_error(
            &af_web_core::api::ApiError {
                status: 503,
                message: "Outline management API timed out".into(),
                code: Some("OUTLINE_UNAVAILABLE".into()),
            }
        ));

        // Sentence-case notices never embed a capitalised state word mid-sentence.
        assert_eq!(
            outline_service_notice_key("inactive"),
            "The Outline VPN service is stopped. Start it in Services to manage access keys."
        );
        assert_eq!(
            outline_service_notice_key("failed"),
            "The Outline VPN service has failed. Check or restart it in Services to manage access keys."
        );
        assert_eq!(
            outline_service_error_key("inactive"),
            "The Outline VPN service is stopped."
        );
        assert_eq!(
            outline_state_meta(OutlineState::Unavailable),
            ("Unavailable", "af-tag")
        );
    }

    #[test]
    fn host_name_url_and_sort_helpers_handle_edge_cases() {
        assert_eq!(
            format_access_key_host("vpn.example.com", 28442),
            "vpn.example.com:28442"
        );
        assert_eq!(
            format_access_key_host("2001:db8::1", 28442),
            "[2001:db8::1]:28442"
        );
        assert_eq!(
            format_access_key_host("[2001:db8::1]", 28442),
            "[2001:db8::1]:28442"
        );
        assert_eq!(format_access_key_host("", 28442), "");

        assert_eq!(
            validate_outline_name_input("  Phone  "),
            Ok("Phone".to_string())
        );
        assert!(validate_outline_name_input("bad\nname").is_err());
        assert!(validate_outline_name_input(&"a".repeat(101)).is_err());

        assert!(is_safe_outline_access_url(
            "ss://YWVzOjEyMw@host:28442/?outline=1"
        ));
        assert!(!is_safe_outline_access_url("https://evil.example"));
        assert!(!is_safe_outline_access_url("ss://"));
        assert!(!is_safe_outline_access_url("ss://bad\nline"));

        let mut rows = [
            json!({ "id": "3", "name": "" }),
            json!({ "id": "2", "name": "Zulu" }),
            json!({ "id": "1", "name": "alpha" }),
            json!({ "id": "0", "name": "" }),
        ];
        rows.sort_by_key(outline_key_sort_key);
        let ids: Vec<_> = rows.iter().map(|r| text(r, "id")).collect();
        assert_eq!(ids, vec!["1", "2", "0", "3"]);
    }

    #[test]
    fn outline_v2_meter_and_chip_helpers_classify_usage_and_states() {
        assert_eq!(outline_usage_meter(Some(500), None), None);
        assert_eq!(outline_usage_meter(Some(500), Some(0)), None);
        let (pct_ok, tone_ok) = outline_usage_meter(Some(8_400_000_000), Some(25_000_000_000))
            .expect("meter under threshold");
        assert!((pct_ok - 33.6).abs() < 0.01);
        assert_eq!(tone_ok, None);

        let (pct_warn, tone_warn) = outline_usage_meter(Some(46_200_000_000), Some(50_000_000_000))
            .expect("meter over threshold");
        assert!((pct_warn - 92.4).abs() < 0.01);
        assert_eq!(tone_warn, Some("warn"));

        let (pct_clamped, tone_clamped) =
            outline_usage_meter(Some(90_000_000_000), Some(50_000_000_000)).expect("meter clamped");
        assert_eq!(pct_clamped, 100.0);
        assert_eq!(tone_clamped, Some("warn"));

        assert_eq!(
            outline_state_v2_chip(OutlineState::Running),
            ("Running", Some("ok"))
        );
        assert_eq!(
            outline_state_v2_chip(OutlineState::Unconfigured),
            ("Not configured", Some("warn"))
        );
        assert_eq!(
            outline_state_v2_chip(OutlineState::Error),
            ("Error", Some("bad"))
        );
        assert_eq!(
            outline_state_v2_chip(OutlineState::Unavailable),
            ("Unavailable", None)
        );
        assert_eq!(service_state_v2_meta("active"), ("Active", "ok"));
        assert_eq!(service_state_v2_meta("failed"), ("Failed", "bad"));
    }

    #[test]
    fn outline_row_matches_folds_unicode_case_insensitively() {
        let rows = [
            json!({
                "display_name": "Übersee-Laptop",
                "id": "0",
                "transfer_30d_label": "4.2 GB",
                "data_limit_label": "No limit",
                "port": 28442
            }),
            json!({
                "display_name": "École-Phone",
                "id": "1",
                "transfer_30d_label": "1.0 GB",
                "data_limit_label": "25.0 GB",
                "port": 28442
            }),
        ];
        let matched = |query: &str| {
            rows.iter()
                .filter(|row| outline_row_matches(row, query))
                .collect::<Vec<_>>()
        };
        let matched_u = matched("ü");
        assert_eq!(matched_u.len(), 1);
        assert_eq!(text(matched_u[0], "id"), "0");

        let matched_upper_u = matched("ÜBER");
        assert_eq!(matched_upper_u.len(), 1);
        assert_eq!(text(matched_upper_u[0], "id"), "0");

        let matched_e = matched("école");
        assert_eq!(matched_e.len(), 1);
        assert_eq!(text(matched_e[0], "id"), "1");
    }

    #[test]
    fn outline_row_keys_and_dom_ids_are_stable_unique_and_key_based() {
        let rows = [
            json!({ "id": "1", "display_name": "maya-phone" }),
            json!({ "id": "9", "display_name": "bob-phone" }),
            json!({ "id": "", "display_name": "unnamed" }),
            json!({ "id": "1", "display_name": "dup-id" }),
        ];
        assert_eq!(outline_row_keys(&rows), vec!["1", "9", "__row___", "1#1"]);
        // A row without an id keeps its key wherever it sorts, and usage polls
        // don't change it.
        let named = json!({ "id": "", "name": "guest", "port": 28442, "method": "aead" });
        let polled = json!({
            "id": "", "name": "guest", "port": 28442, "method": "aead",
            "transfer_30d_bytes": 42
        });
        let other = json!({ "id": "7" });
        assert_eq!(
            outline_row_keys(&[named, other.clone()])[0],
            outline_row_keys(&[other, polled])[1]
        );
        assert_eq!(outline_row_dom_id(3, "9"), "af-outline-grid-3-row-9");
        assert_eq!(
            outline_row_dom_id(3, "key/a b"),
            "af-outline-grid-3-row-key_2fa_20b"
        );
    }
}
