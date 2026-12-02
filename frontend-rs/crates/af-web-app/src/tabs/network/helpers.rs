use super::*;
use crate::tabs::l10n::{locale, SearchInput};
use af_web_ui::{
    cell_display, cell_text, column_width_percentages, grid_comfortable_width, use_element_size,
    use_grid_rows, GridWidth,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

pub(super) const WG_CONNECTED_SECS: f64 = 180.0;
pub(super) const TAILSCALE_KEY_EXPIRY_WARN_SECS: f64 = 14.0 * 86_400.0;

static NEXT_NET_GRID: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinkState {
    Connected,
    Idle,
    Never,
}

pub(super) fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0)
    }
}

/// Parses a unix-seconds timestamp (number or digit string) or an RFC3339 string
/// and returns its non-negative age in seconds relative to `now_ms`.
/// Zero, `"0"`, Go's zero time (`0001-01-01T00:00:00Z`), empty or unparseable
/// values return `None`.
pub(super) fn age_secs(raw: &Value, now_ms: f64) -> Option<f64> {
    if !now_ms.is_finite() {
        return None;
    }
    let ts_ms = match raw {
        Value::Number(n) => {
            let secs = n.as_f64()?;
            if !secs.is_finite() || secs <= 0.0 {
                return None;
            }
            secs * 1000.0
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "0" || trimmed.starts_with("0001-01-01") {
                return None;
            }
            if let Ok(secs) = trimmed.parse::<f64>() {
                if !secs.is_finite() || secs <= 0.0 {
                    return None;
                }
                secs * 1000.0
            } else {
                let parsed = af_web_core::charts::parse_utc_timestamp_str_ms(trimmed)?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return None;
                }
                parsed
            }
        }
        _ => return None,
    };
    Some(((now_ms - ts_ms) / 1000.0).max(0.0))
}

pub(super) fn wg_link_state(peer: &Value, now_ms: f64) -> LinkState {
    match age_secs(&peer["latest_handshake"], now_ms) {
        None => LinkState::Never,
        Some(age) if age <= WG_CONNECTED_SECS => LinkState::Connected,
        Some(_) => LinkState::Idle,
    }
}

pub(super) fn age_unit(secs: f64) -> (u64, &'static str) {
    let total = if secs.is_finite() && secs > 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    if total < 60 {
        (total, "{n}s ago")
    } else if total < 3_600 {
        (total / 60, "{n}m ago")
    } else if total < 86_400 {
        (total / 3_600, "{n}h ago")
    } else {
        (total / 86_400, "{n}d ago")
    }
}

pub(super) fn relative_age(context: crate::state::AppContext, secs: f64) -> String {
    let (count, key) = age_unit(secs);
    tt_with(context, key, &[("n", &count.to_string())])
}

pub(super) fn short_dns_label(dns_name: &str) -> String {
    let trimmed = dns_name.trim().trim_end_matches('.');
    trimmed.split('.').next().unwrap_or("").trim().to_string()
}

pub(super) fn is_runner_unavailable(status: &Value) -> bool {
    crate::tabs::contracts::decode::<crate::tabs::contracts::NetworkStatus>(status).runner_available
        == Some(false)
}

pub(super) fn fmt_decimal_bytes(context: crate::state::AppContext, bytes: f64) -> String {
    af_web_core::format::format_decimal_bytes(bytes, &crate::tabs::l10n::locale(context))
}

pub(super) fn wireguard_address_items(value: &Value) -> Vec<String> {
    crate::tabs::contracts::decode::<crate::tabs::contracts::WireGuardStatus>(value)
        .addresses
        .items()
}

pub(super) fn runner_unavailable_message(status: &Value) -> String {
    for candidate in [
        text(status, "runner_error"),
        text(status, "error"),
        text(&status["wireguard"], "error"),
        text(&status["tailscale"], "error"),
    ] {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

pub(super) fn copy_to_clipboard(context: crate::state::AppContext, value: String) {
    if value.trim().is_empty() {
        return;
    }
    spawn_local(async move {
        let copied = async {
            let window = web_sys::window().ok_or(())?;
            let navigator =
                js_sys::Reflect::get(&window, &JsValue::from_str("navigator")).map_err(|_| ())?;
            let clipboard = js_sys::Reflect::get(&navigator, &JsValue::from_str("clipboard"))
                .map_err(|_| ())?;
            let write = js_sys::Reflect::get(&clipboard, &JsValue::from_str("writeText"))
                .map_err(|_| ())?
                .dyn_into::<js_sys::Function>()
                .map_err(|_| ())?;
            let promise = write
                .call1(&clipboard, &JsValue::from_str(&value))
                .map_err(|_| ())?
                .dyn_into::<js_sys::Promise>()
                .map_err(|_| ())?;
            JsFuture::from(promise).await.map_err(|_| ())?;
            Ok::<(), ()>(())
        }
        .await;
        match copied {
            Ok(()) => context.toast(tt(context, "Copied to clipboard"), false),
            Err(()) => context.toast(
                tt(context, "Clipboard unavailable; select and copy the value"),
                true,
            ),
        }
    });
}

pub(super) fn strip_controls(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}
pub(super) fn wireguard_listen(value: &Value) -> String {
    let status = crate::tabs::contracts::decode::<crate::tabs::contracts::WireGuardStatus>(value);
    if status.listen_port.trim().is_empty() || status.listen_port == "0" {
        "Not configured".into()
    } else {
        format!("{} / UDP", status.listen_port)
    }
}
#[allow(dead_code)]
pub(super) fn wireguard_addresses(value: &Value) -> String {
    let status = crate::tabs::contracts::decode::<crate::tabs::contracts::WireGuardStatus>(value);
    let addresses = status.addresses.joined();
    if addresses.is_empty() {
        "None assigned".into()
    } else {
        addresses
    }
}
pub(super) fn wireguard_public_key(value: &Value) -> String {
    let key =
        crate::tabs::contracts::decode::<crate::tabs::contracts::WireGuardStatus>(value).public_key;
    if key.trim().is_empty() {
        "Not generated".into()
    } else {
        key
    }
}
/// A backend boolean as the viewer's "Yes"/"No"; an unreported value is a dash.
#[allow(dead_code)]
pub(super) fn yes_no(context: crate::state::AppContext, value: &Value) -> String {
    match value.as_bool() {
        Some(true) => tt(context, "Grid.yes"),
        Some(false) => tt(context, "Grid.no"),
        None => fmt_or_dash(""),
    }
}
/// Maps a backend daemon/service state string to its sentence-case catalog key
/// and status badge CSS class (D4).
pub(super) fn service_state_meta(state: &str) -> (&'static str, &'static str) {
    match state.trim().to_ascii_lowercase().as_str() {
        "active" => ("Active", "af-status af-status-ok"),
        "activating" | "reloading" => ("Starting", "af-status af-status-warn"),
        "inactive" => ("Inactive", "af-tag"),
        "failed" => ("Failed", "af-status af-status-bad"),
        "not_installed" | "not-found" => ("Not installed", "af-tag"),
        _ => ("Unknown", "af-tag"),
    }
}

/// A backend state word through the catalog, or a dash when nothing is reported.
#[allow(dead_code)]
pub(super) fn state_word(context: crate::state::AppContext, value: &Value, key: &str) -> String {
    let raw = text(value, key);
    if raw.trim().is_empty() {
        fmt_or_dash("")
    } else {
        tt(context, &raw)
    }
}
pub(crate) fn valid_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}
pub(super) fn safe_login_url(input: &str) -> bool {
    url::Url::parse(input).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("login.tailscale.com")
            && url.username().is_empty()
            && url.password().is_none()
            && url.port_or_known_default() == Some(443)
            && url.path().starts_with("/a/")
            && url.path().len() > 3
    })
}
#[allow(dead_code)]
pub(super) fn handshake_age(context: crate::state::AppContext, peer: &Value) -> String {
    match age_secs(&peer["latest_handshake"], now_ms()) {
        Some(secs) => relative_age(context, secs),
        None => tt(context, "Never"),
    }
}
pub(super) fn peer_form(status: &Value) -> Value {
    let host = web_sys::window()
        .and_then(|w| w.location().hostname().ok())
        .unwrap_or_default();
    let port = text(&status["wireguard"], "listen_port");
    json!({
        "name":"","public_key":"","allowed_ips":text(&status["wireguard"],"next_ip"),
        "endpoint":"","keepalive":"25",
        "client_endpoint":if port.is_empty(){String::new()}else{format!("{host}:{port}")},
        "dns":"1.1.1.1, 9.9.9.9","tunnel":"full_ipv4","split":""
    })
}
pub(super) fn client_config(
    sent: &Value,
    peer: &Value,
    private: &str,
    server: &Value,
) -> Result<String, String> {
    let address = strip_controls(&text(peer, "allowed_ips"));
    let server_key = strip_controls(&text(&server["wireguard"], "public_key"));
    if address.is_empty() || server_key.is_empty() || private.is_empty() {
        return Err("The peer was saved but its assigned address or server public key is missing. Refresh network status before exporting.".into());
    }
    let allowed = if sent["tunnel"] == "split" {
        let split = strip_controls(&text(sent, "split"));
        if split.is_empty() {
            return Err("Enter the split-tunnel CIDRs before exporting".into());
        }
        split
    } else {
        "0.0.0.0/0".into()
    };
    let endpoint = strip_controls(&text(sent, "client_endpoint"));
    if endpoint.is_empty() {
        return Err("Enter the public server endpoint before exporting".into());
    }
    let dns = strip_controls(&text(sent, "dns"));
    let mut config = format!(
        "[Interface]\nPrivateKey = {}\nAddress = {address}\n",
        strip_controls(private)
    );
    if !dns.is_empty() {
        config.push_str(&format!("DNS = {dns}\n"));
    }
    config.push_str(&format!("\n[Peer]\nPublicKey = {server_key}\nAllowedIPs = {allowed}\nEndpoint = {endpoint}\nPersistentKeepalive = {}\n",strip_controls(&text(sent,"keepalive"))));
    Ok(config)
}

/// Network-scoped DataGrid matching `af_web_ui::DataGrid`, with optional status
/// tone styling (`.af-status` / `.af-tag`) on a designated status column.
#[component]
pub(super) fn ToneDataGrid(
    #[prop(into)] columns: Signal<Vec<GridColumn>>,
    #[prop(into)] rows: Signal<Vec<Value>>,
    #[prop(optional)] on_select: Option<Callback<Value>>,
    #[prop(optional, into)] label: Signal<String>,
    status_key: &'static str,
    tone_key: &'static str,
) -> impl IntoView {
    let context = app();
    let scroll = RwSignal::new(0.0f64);
    let sort = RwSignal::new((String::new(), false));
    let focused = RwSignal::new(0usize);
    let query = RwSignal::new(String::new());
    let grid_id = NEXT_NET_GRID.fetch_add(1, Ordering::Relaxed);
    // Same index as the shared DataGrid: raw and displayed text per column.
    let filtered = use_grid_rows(rows, query.into(), columns);
    let has_rows = Memo::new(move |_| rows.with(|rows| !rows.is_empty()));
    let cell_open = RwSignal::new(false);
    let cell_detail = RwSignal::new((String::new(), String::new()));
    let viewport = NodeRef::<leptos::html::Div>::new();
    let keyboard_target = NodeRef::<leptos::html::Table>::new();
    let size = use_element_size(viewport, (800.0, 440.0));
    let sorted = Memo::new(move |_| {
        let (key, descending) = sort.get();
        let mut data = filtered.get();
        let numeric = columns.with(|columns| {
            columns
                .iter()
                .find(|column| column.key == key)
                .is_some_and(|column| column.numeric)
        });
        if !key.is_empty() {
            data.sort_by(|a, b| {
                let order = if numeric {
                    a[&key]
                        .as_f64()
                        .unwrap_or_default()
                        .total_cmp(&b[&key].as_f64().unwrap_or_default())
                } else {
                    cell_text(a, &key)
                        .to_lowercase()
                        .cmp(&cell_text(b, &key).to_lowercase())
                };
                if descending {
                    order.reverse()
                } else {
                    order
                }
            });
        }
        data
    });
    Effect::new(move |_| {
        let len = sorted.with(Vec::len);
        if len == 0 {
            focused.set(0);
        } else if focused.get_untracked() >= len {
            focused.set(len - 1);
        }
    });
    let window = Memo::new(move |_| {
        let len = sorted.with(Vec::len);
        let start = ((scroll.get() / 44.0).floor() as usize)
            .saturating_sub(5)
            .min(len);
        let end = (start + (size.get().1 / 44.0).ceil() as usize + 12).min(len);
        (start, end)
    });
    view! {
        <div class="min-w-0 max-w-full space-y-3">
            <Show when=move || has_rows.get()>
                <SearchInput value=query placeholder="Grid.filterRows" />
            </Show>
            <div
                node_ref=viewport
                class="af-grid obs-scroller max-h-[440px] overflow-auto"
                on:scroll=move |_| {
                    if let Some(node) = viewport.get() {
                        scroll.set(node.scroll_top() as f64);
                    }
                }
            >
                <table
                    node_ref=keyboard_target
                    class=move || {
                        format!(
                            "w-full text-sm border-separate border-spacing-0 af-grid-cols-{}",
                            columns.with(Vec::len).min(16)
                        )
                    }
                    style=("--af-grid-comfortable", move || {
                        format!(
                            "{}px",
                            columns.with(|columns| grid_comfortable_width(columns))
                        )
                    })
                    role="grid"
                    aria-label=move || tt(context, &label.get())
                    aria-rowcount=move || sorted.with(Vec::len) + 1
                    aria-activedescendant=move || {
                        let total = sorted.with(Vec::len);
                        let idx = focused.get();
                        let (start, end) = window.get();
                        (total > 0 && idx >= start && idx < end)
                            .then(|| format!("af-net-grid-{grid_id}-row-{idx}"))
                    }
                    tabindex="0"
                    on:keydown=move |event| {
                        let Some(target) = event.target() else {
                            return;
                        };
                        let Some(table) = keyboard_target.get() else {
                            return;
                        };
                        if &target != table.unchecked_ref::<web_sys::EventTarget>() {
                            return;
                        }
                        let len = sorted.with(Vec::len);
                        if len == 0 {
                            return;
                        }
                        let current = focused.get_untracked().min(len - 1);
                        let next = match event.key().as_str() {
                            "ArrowDown" => (current + 1).min(len - 1),
                            "ArrowUp" => current.saturating_sub(1),
                            "Home" => 0,
                            "End" => len - 1,
                            "Enter" if on_select.is_some() => {
                                if event.cancelable() {
                                    event.prevent_default();
                                }
                                if let Some(callback) = on_select {
                                    if let Some(row) = sorted.with(|rows| rows.get(current).cloned())
                                    {
                                        callback.run(row);
                                    }
                                }
                                return;
                            }
                            _ => return,
                        };
                        if event.cancelable() {
                            event.prevent_default();
                        }
                        focused.set(next);
                        if let Some(node) = viewport.get() {
                            let y = next as i32 * 44;
                            if y < node.scroll_top() {
                                node.set_scroll_top(y);
                            } else if y + 88 > node.scroll_top() + node.client_height() {
                                node.set_scroll_top(y + 88 - node.client_height());
                            }
                        }
                    }
                >
                    <colgroup>{move || columns.with(|columns| {
                        column_width_percentages(columns)
                            .into_iter()
                            .map(|width| view! { <col style:width=format!("{width:.3}%") /> })
                            .collect_view()
                    })}</colgroup>
                    <thead class="sticky top-0 z-10">
                        <tr role="row">{move || columns.get().into_iter().map(|column| {
                            let key = column.key.clone();
                            let sort_key = column.key.clone();
                            let indicator_key = column.key.clone();
                            view! {
                                <th
                                    role="columnheader"
                                    scope="col"
                                    class="text-left px-3 py-2.5 whitespace-nowrap overflow-hidden text-ellipsis"
                                    aria-sort=move || {
                                        let (current, descending) = sort.get();
                                        if current != key {
                                            "none"
                                        } else if descending {
                                            "descending"
                                        } else {
                                            "ascending"
                                        }
                                    }
                                >
                                    <button
                                        class="flex items-center"
                                        on:click=move |_| sort.update(|(current, descending)| {
                                            if *current == sort_key {
                                                *descending = !*descending;
                                            } else {
                                                *current = sort_key.clone();
                                                *descending = false;
                                            }
                                        })
                                    >
                                        <span class="truncate">{move || tt(context, &column.label)}</span>
                                        <span class="af-grid-sort shrink-0" aria-hidden="true">{move || {
                                            let (current, descending) = sort.get();
                                            if current != indicator_key {
                                                "↕"
                                            } else if descending {
                                                "↓"
                                            } else {
                                                "↑"
                                            }
                                        }}</span>
                                    </button>
                                </th>
                            }
                        }).collect_view()}</tr>
                    </thead>
                    <tbody>
                        <tr role="row" aria-hidden="true" data-grid-spacer="true">
                            <td role="gridcell" colspan=move || columns.with(Vec::len) class="p-0 border-0">
                                <svg
                                    width="1"
                                    height=move || (window.get().0 * 44).to_string()
                                    class="block"
                                    aria-hidden="true"
                                ></svg>
                            </td>
                        </tr>
                        {move || {
                            let (start, end) = window.get();
                            let active_locale = locale(context);
                            sorted.with(|data| {
                                data[start..end]
                                    .iter()
                                    .cloned()
                                    .enumerate()
                                    .map(|(offset, row)| {
                                        let index = start + offset;
                                        let selected = row.clone();
                                        let row_locale = active_locale.clone();
                                        view! {
                                            <tr
                                                role="row"
                                                id=format!("af-net-grid-{grid_id}-row-{index}")
                                                aria-rowindex=index + 2
                                                aria-selected=move || (focused.get() == index).to_string()
                                                class="h-11"
                                                class:cursor-pointer=on_select.is_some()
                                                on:click=move |_| {
                                                    focused.set(index);
                                                    if let Some(callback) = on_select {
                                                        callback.run(selected.clone());
                                                    }
                                                }
                                            >
                                                {columns.get().into_iter().enumerate().map(|(col_index, column)| {
                                                    let shown = cell_display(&row, &column, &row_locale);
                                                    let empty = shown.is_empty();
                                                    let value = if empty {
                                                        af_web_core::format::EMPTY_VALUE.to_owned()
                                                    } else {
                                                        shown
                                                    };
                                                    let tone = (!empty && column.key == status_key)
                                                        .then(|| cell_text(&row, tone_key))
                                                        .filter(|cls| !cls.trim().is_empty());
                                                    let body = if col_index == 0 && on_select.is_some() {
                                                        let name = format!("{} · {}", tt(context, "Details"), value);
                                                        view! {
                                                            <button type="button" class="af-grid-detail" aria-label=name>
                                                                <span class="truncate">{value}</span>
                                                                <span aria-hidden="true">"›"</span>
                                                            </button>
                                                        }
                                                        .into_any()
                                                    } else if let Some(tone_cls) = tone {
                                                        view! {
                                                            <span class=format!("{tone_cls} max-w-full")>
                                                                <span class="min-w-0 truncate">{value}</span>
                                                            </span>
                                                        }
                                                        .into_any()
                                                    } else if on_select.is_none()
                                                        && !empty
                                                        && column.width == GridWidth::Wide
                                                    {
                                                        let detail = (column.label.clone(), value.clone());
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="af-grid-value truncate"
                                                                aria-haspopup="dialog"
                                                                on:click=move |_| {
                                                                    cell_detail.set(detail.clone());
                                                                    cell_open.set(true);
                                                                }
                                                            >
                                                                {value}
                                                            </button>
                                                        }
                                                        .into_any()
                                                    } else {
                                                        value.into_any()
                                                    };
                                                    view! {
                                                        <td
                                                            role="gridcell"
                                                            class="px-3 py-2 truncate"
                                                            class:af-grid-empty-cell=empty
                                                            class:tabular-nums=column.numeric
                                                            title=cell_text(&row, &column.key)
                                                        >
                                                            {body}
                                                        </td>
                                                    }
                                                }).collect_view()}
                                            </tr>
                                        }
                                    })
                                    .collect_view()
                            })
                        }}
                        <tr role="row" aria-hidden="true" data-grid-spacer="true">
                            <td role="gridcell" colspan=move || columns.with(Vec::len) class="p-0 border-0">
                                <svg
                                    width="1"
                                    height=move || {
                                        (sorted.with(Vec::len).saturating_sub(window.get().1) * 44)
                                            .to_string()
                                    }
                                    class="block"
                                    aria-hidden="true"
                                ></svg>
                            </td>
                        </tr>
                    </tbody>
                </table>
                <Show when=move || sorted.with(Vec::is_empty)>
                    <div class="af-grid-empty">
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
            </div>
            <Show when=move || has_rows.get()>
                <p class="text-xs text-slate-400">
                    {move || {
                        let count = sorted.with(Vec::len);
                        tt_with(
                            context,
                            match (on_select.is_some(), count) {
                                (true, 1) => "Grid.footerSummaryOne",
                                (true, _) => "Grid.footerSummary",
                                (false, 1) => "Grid.readOnlyOne",
                                (false, _) => "Grid.readOnly",
                            },
                            &[("count", &count.to_string())],
                        )
                    }}
                </p>
            </Show>
            <Show when=move || {
                on_select.is_none()
                    && columns.with(|cols| cols.iter().any(|column| column.width == GridWidth::Wide))
            }>
                <Modal
                    open=cell_open
                    title=Signal::derive(move || cell_detail.with(|(label, _)| label.clone()))
                >
                    <p class="whitespace-pre-wrap break-words">
                        {move || cell_detail.with(|(_, text)| text.clone())}
                    </p>
                </Modal>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn age_secs_handles_unix_seconds_rfc3339_and_zero_values() {
        let now_ms = 1_700_000_200_000.0;
        assert_eq!(age_secs(&json!(1_700_000_186), now_ms), Some(14.0));
        assert_eq!(age_secs(&json!("1700000020"), now_ms), Some(180.0));
        // Future timestamps clamp to 0.
        assert_eq!(age_secs(&json!(1_700_000_500), now_ms), Some(0.0));

        // RFC3339 timestamps
        let rfc_now_ms = af_web_core::charts::parse_utc_timestamp_str_ms("2026-12-02T09:05:00Z")
            .expect("valid rfc3339");
        assert_eq!(
            age_secs(&json!("2026-12-02T09:03:00Z"), rfc_now_ms),
            Some(120.0)
        );
        assert_eq!(
            age_secs(&json!("2026-12-02T10:00:00+01:00"), rfc_now_ms),
            Some(300.0)
        );

        // Zero, empty, Go zero time, and malformed values yield None.
        for empty in [
            Value::Null,
            json!(0),
            json!(-5),
            json!(""),
            json!("0"),
            json!("   "),
            json!("0001-01-01T00:00:00Z"),
            json!("0001-01-01T00:00:00+00:00"),
            json!("not-a-timestamp"),
            json!(true),
            json!({}),
        ] {
            assert_eq!(age_secs(&empty, now_ms), None, "{empty:?}");
        }
        assert_eq!(age_secs(&json!(1_700_000_100), f64::NAN), None);
    }

    #[test]
    fn wg_link_state_classifies_connected_idle_and_never() {
        let now_ms = 1_700_000_500_000.0;
        assert_eq!(
            wg_link_state(&json!({"latest_handshake": 1_700_000_500}), now_ms),
            LinkState::Connected
        );
        assert_eq!(
            wg_link_state(&json!({"latest_handshake": "1700000320"}), now_ms),
            LinkState::Connected
        );
        assert_eq!(
            wg_link_state(&json!({"latest_handshake": 1_700_000_319}), now_ms),
            LinkState::Idle
        );
        for never in [
            json!({}),
            json!({"latest_handshake": 0}),
            json!({"latest_handshake": "0"}),
            json!({"latest_handshake": ""}),
            json!({"latest_handshake": "0001-01-01T00:00:00Z"}),
            json!({"latest_handshake": "garbage"}),
        ] {
            assert_eq!(wg_link_state(&never, now_ms), LinkState::Never, "{never:?}");
        }
    }

    #[test]
    fn age_unit_scales_seconds_minutes_hours_and_days() {
        assert_eq!(age_unit(-10.0), (0, "{n}s ago"));
        assert_eq!(age_unit(f64::NAN), (0, "{n}s ago"));
        assert_eq!(age_unit(0.0), (0, "{n}s ago"));
        assert_eq!(age_unit(14.0), (14, "{n}s ago"));
        assert_eq!(age_unit(59.9), (59, "{n}s ago"));
        assert_eq!(age_unit(60.0), (1, "{n}m ago"));
        assert_eq!(age_unit(180.0), (3, "{n}m ago"));
        assert_eq!(age_unit(3_599.0), (59, "{n}m ago"));
        assert_eq!(age_unit(3_600.0), (1, "{n}h ago"));
        assert_eq!(age_unit(7_200.0), (2, "{n}h ago"));
        assert_eq!(age_unit(86_399.0), (23, "{n}h ago"));
        assert_eq!(age_unit(86_400.0), (1, "{n}d ago"));
        assert_eq!(age_unit(259_200.0), (3, "{n}d ago"));
    }

    #[test]
    fn short_dns_label_extracts_first_hostname_label() {
        assert_eq!(short_dns_label("mcjove.taildaac11.ts.net."), "mcjove");
        assert_eq!(short_dns_label("server-01.ts.net"), "server-01");
        assert_eq!(short_dns_label("standalone"), "standalone");
        assert_eq!(short_dns_label("  "), "");
    }

    #[test]
    fn service_state_meta_maps_all_known_and_unknown_states() {
        assert_eq!(
            service_state_meta("active"),
            ("Active", "af-status af-status-ok")
        );
        assert_eq!(
            service_state_meta(" ACTIVE "),
            ("Active", "af-status af-status-ok")
        );
        assert_eq!(
            service_state_meta("activating"),
            ("Starting", "af-status af-status-warn")
        );
        assert_eq!(
            service_state_meta("reloading"),
            ("Starting", "af-status af-status-warn")
        );
        assert_eq!(service_state_meta("inactive"), ("Inactive", "af-tag"));
        assert_eq!(
            service_state_meta("failed"),
            ("Failed", "af-status af-status-bad")
        );
        assert_eq!(
            service_state_meta("not_installed"),
            ("Not installed", "af-tag")
        );
        assert_eq!(service_state_meta("not-found"), ("Not installed", "af-tag"));
        assert_eq!(service_state_meta(""), ("Unknown", "af-tag"));
        assert_eq!(service_state_meta("   "), ("Unknown", "af-tag"));
        assert_eq!(service_state_meta("deactivating"), ("Unknown", "af-tag"));
        assert_eq!(service_state_meta("weird"), ("Unknown", "af-tag"));
    }
}
