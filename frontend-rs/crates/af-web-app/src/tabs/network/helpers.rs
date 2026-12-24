use super::*;
use af_models::api_network::WireGuardPeer;
use gloo_events::{EventListener, EventListenerOptions};
use std::collections::HashSet;
use std::hash::Hash;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

pub(super) const WG_CONNECTED_SECS: f64 = 180.0;
pub(super) const TAILSCALE_KEY_EXPIRY_WARN_SECS: f64 = 14.0 * 86_400.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinkState {
    Connected,
    Idle,
    Never,
}

/// The network status. `None` until the server has answered.
pub(super) type StatusResource = ApiResource<Option<NetworkStatus>>;

/// Reads the WireGuard half of the status, or an empty one before the first
/// answer.
pub(super) fn with_wireguard<R>(
    status: StatusResource,
    read: impl FnOnce(&WireGuardStatus) -> R,
) -> R {
    status.data.with(|status| match status {
        Some(status) => read(&status.wireguard),
        None => read(&WireGuardStatus::default()),
    })
}

/// Reads the Tailscale half of the status, or an empty one before the first
/// answer.
pub(super) fn with_tailscale<R>(
    status: StatusResource,
    read: impl FnOnce(&TailscaleStatus) -> R,
) -> R {
    status.data.with(|status| match status {
        Some(status) => read(&status.tailscale),
        None => read(&TailscaleStatus::default()),
    })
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

/// Parses a unix-seconds timestamp in digits or an RFC3339 string
/// and returns its non-negative age in seconds relative to `now_ms`.
/// Zero, `"0"`, Go's zero time (`0001-01-01T00:00:00Z`), empty or unparseable
/// values return `None`.
pub(super) fn age_secs(raw: &str, now_ms: f64) -> Option<f64> {
    if !now_ms.is_finite() {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("0001-01-01") {
        return None;
    }
    let ts_ms = match trimmed.parse::<f64>() {
        Ok(secs) => secs * 1000.0,
        Err(_) => af_web_core::charts::parse_utc_timestamp_str_ms(trimmed)?,
    };
    if !ts_ms.is_finite() || ts_ms <= 0.0 {
        return None;
    }
    Some(((now_ms - ts_ms) / 1000.0).max(0.0))
}

pub(super) fn wg_link_state(peer: &WireGuardPeer, now_ms: f64) -> LinkState {
    match age_secs(&peer.latest_handshake, now_ms) {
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

pub(super) fn is_runner_unavailable(status: &Option<NetworkStatus>) -> bool {
    status.as_ref().and_then(|status| status.runner_available) == Some(false)
}

pub(super) fn fmt_decimal_bytes(context: crate::state::AppContext, bytes: f64) -> String {
    af_web_core::format::format_decimal_bytes(bytes, &crate::tabs::l10n::locale(context))
}

/// Why the runner is unavailable. The server puts the reason in the error of
/// both providers.
pub(super) fn runner_unavailable_message(status: &NetworkStatus) -> &str {
    [&status.wireguard.error, &status.tailscale.error]
        .into_iter()
        .flatten()
        .map(|error| error.trim())
        .find(|error| !error.is_empty())
        .unwrap_or_default()
}

/// Whether to show a provider's error in its own section. The page already shows
/// the reason why the runner is unavailable.
pub(super) fn has_own_error(status: &NetworkStatus, error: &Option<String>) -> bool {
    let error = error.as_deref().unwrap_or_default().trim();
    !error.is_empty()
        && (status.runner_available != Some(false) || error != runner_unavailable_message(status))
}

/// Splits a runner error into plain runs and absolute paths (such as the runner
/// socket), so the paths can be set in mono. The runs join back to the message.
pub(super) fn split_path_runs(message: &str) -> Vec<(String, bool)> {
    let opens = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '(' | '[');
    let closes = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | ')' | ']' | ',');
    let mut runs = Vec::new();
    let mut plain_from = 0;
    let mut search_from = 0;
    while let Some(found) = message[search_from..].find('/') {
        let start = search_from + found;
        let end = message[start..]
            .find(closes)
            .map_or(message.len(), |len| start + len);
        // Sentence punctuation after a path is not part of it.
        let path = message[start..end].trim_end_matches(['.', ':', ';']);
        let at_boundary = message[..start].chars().next_back().is_none_or(opens);
        if at_boundary && path.len() > 1 {
            if start > plain_from {
                runs.push((message[plain_from..start].to_string(), false));
            }
            runs.push((path.to_string(), true));
            plain_from = start + path.len();
        }
        search_from = end;
    }
    if plain_from < message.len() {
        runs.push((message[plain_from..].to_string(), false));
    }
    runs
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

/// The message a server sent, or `fallback` if it sent none.
pub(super) fn or_text<'a>(message: &'a str, fallback: &'a str) -> &'a str {
    let message = message.trim();
    if message.is_empty() {
        fallback
    } else {
        message
    }
}

pub(super) fn strip_controls(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}
pub(super) fn wireguard_listen(status: &WireGuardStatus) -> String {
    let port = status.listen_port.trim();
    if port.is_empty() || port == "0" {
        "Not configured".into()
    } else {
        format!("{port} / UDP")
    }
}

/// Maps a backend daemon/service state string (including ingress aliases
/// `"running"`, `"stopped"`, `"error"`) to its sentence-case catalog key and
/// UI v2 status tone (`ok` / `warn` / `bad` / `idle`).
pub(super) fn service_state_v2_meta(state: &str) -> (&'static str, &'static str) {
    match state.trim().to_ascii_lowercase().as_str() {
        "active" | "running" => ("Active", "ok"),
        "activating" | "reloading" => ("Starting", "warn"),
        "inactive" | "stopped" => ("Inactive", "idle"),
        "failed" | "error" => ("Failed", "bad"),
        "not_installed" | "not-found" => ("Not installed", "idle"),
        _ => ("Unknown", "idle"),
    }
}

/// Parses a Tailscale RFC3339 `key_expiry` timestamp and returns whole days
/// remaining relative to `now_ms`, rounded down (floored) and clamped to a
/// minimum of `0`. Returns `None` for empty, Go zero-time (`0001-01-01...`),
/// non-positive, or unparseable timestamps, or non-finite `now_ms`.
pub(super) fn tailscale_key_expiry_days(expiry: &str, now_ms: f64) -> Option<i64> {
    let trimmed = expiry.trim();
    if trimmed.is_empty() || trimmed.starts_with("0001-01-01") || !now_ms.is_finite() {
        return None;
    }
    let expiry_ms = af_web_core::charts::parse_utc_timestamp_str_ms(trimmed)?;
    if !expiry_ms.is_finite() || expiry_ms <= 0.0 {
        return None;
    }
    let remaining_secs = (expiry_ms - now_ms) / 1000.0;
    Some(((remaining_secs / 86_400.0).floor() as i64).max(0))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TailscaleKeyExpiryKind {
    /// Already expired (`key_expired == true` or `expiry <= now_ms`).
    Expired,
    /// Expires in `< 1` day (`0 < remaining_secs < 86_400`, `days == 0`).
    Today,
    /// Expires in `days >= 1` whole days (floored via `tailscale_key_expiry_days`).
    InDays(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TailscaleKeyExpiry {
    pub kind: TailscaleKeyExpiryKind,
    /// `true` when expired or strictly within `TAILSCALE_KEY_EXPIRY_WARN_SECS` (14 days).
    pub is_warn: bool,
    /// Trimmed raw `key_expiry` timestamp from `self_node` (for tooltips).
    pub raw: String,
}

impl TailscaleKeyExpiry {
    /// UI v2 tone: `Some("bad")` when expired, `Some("warn")` within 14 days, else `None`.
    pub(super) fn v2_tone(&self) -> Option<&'static str> {
        match self.kind {
            TailscaleKeyExpiryKind::Expired => Some("bad"),
            _ if self.is_warn => Some("warn"),
            _ => None,
        }
    }

    /// Catalog key and optional `{n}` parameter for tile notes, chips, and callouts:
    /// `"Key expired"`, `"Key expires today"`, `"Key expires in 1 day"`,
    /// or `"Key expires in {n} days"`.
    pub(super) fn summary_key(&self) -> (&'static str, Option<i64>) {
        match self.kind {
            TailscaleKeyExpiryKind::Expired => ("Key expired", None),
            TailscaleKeyExpiryKind::Today => ("Key expires today", None),
            TailscaleKeyExpiryKind::InDays(1) => ("Key expires in 1 day", None),
            TailscaleKeyExpiryKind::InDays(days) => ("Key expires in {n} days", Some(days)),
        }
    }

    /// Catalog key and optional `{n}` parameter for the compact "Key expiry" fact cell:
    /// `"Expired"`, `"Today"`, `"In 1 day"`, or `"In {n} days"`.
    pub(super) fn fact_key(&self) -> (&'static str, Option<i64>) {
        match self.kind {
            TailscaleKeyExpiryKind::Expired => ("Expired", None),
            TailscaleKeyExpiryKind::Today => ("Today", None),
            TailscaleKeyExpiryKind::InDays(1) => ("In 1 day", None),
            TailscaleKeyExpiryKind::InDays(days) => ("In {n} days", Some(days)),
        }
    }

    pub(super) fn render_summary(&self, context: crate::state::AppContext) -> String {
        let (key, count) = self.summary_key();
        match count {
            Some(n) => tt_with(context, key, &[("n", &n.to_string())]),
            None => tt(context, key),
        }
    }

    pub(super) fn render_fact(&self, context: crate::state::AppContext) -> String {
        let (key, count) = self.fact_key();
        match count {
            Some(n) => tt_with(context, key, &[("n", &n.to_string())]),
            None => tt(context, key),
        }
    }
}

/// Classifies a Tailscale `self` node's key expiry using the single shared
/// whole-days rounding (`tailscale_key_expiry_days`).
pub(super) fn tailscale_key_expiry_status(
    self_node: Option<&TailscaleNode>,
    now_ms: f64,
) -> Option<TailscaleKeyExpiry> {
    let self_node = self_node?;
    let raw = self_node.key_expiry.trim().to_string();
    if self_node.key_expired {
        return Some(TailscaleKeyExpiry {
            kind: TailscaleKeyExpiryKind::Expired,
            is_warn: true,
            raw,
        });
    }
    let days = tailscale_key_expiry_days(&raw, now_ms)?;
    let expiry_ms = af_web_core::charts::parse_utc_timestamp_str_ms(&raw)?;
    let remaining_secs = (expiry_ms - now_ms) / 1000.0;
    if remaining_secs <= 0.0 {
        return Some(TailscaleKeyExpiry {
            kind: TailscaleKeyExpiryKind::Expired,
            is_warn: true,
            raw,
        });
    }
    let is_warn = remaining_secs < TAILSCALE_KEY_EXPIRY_WARN_SECS;
    let kind = if days == 0 {
        TailscaleKeyExpiryKind::Today
    } else {
        TailscaleKeyExpiryKind::InDays(days)
    };
    Some(TailscaleKeyExpiry { kind, is_warn, raw })
}

/// Splits a leading ASCII integer prefix from a localized metric label so the
/// number can be emphasized while keeping exact `textContent` and locale grammar.
/// Returns `None` if the localized string does not start with an ASCII digit.
pub(super) fn split_leading_number(value: &str) -> Option<(&str, &str)> {
    let split = value
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if split == 0 || split == value.len() {
        return None;
    }
    let (num, rest) = value.split_at(split);
    if rest.trim().is_empty() {
        None
    } else {
        Some((num, rest))
    }
}

/// Picks a decorative device icon for a WireGuard peer row from its display name.
pub(super) fn wg_peer_device_icon(name: &str) -> af_web_ui::IconName {
    let lower = name.trim().to_ascii_lowercase();
    if [
        "phone", "mobile", "iphone", "android", "pixel", "ipad", "tablet", "ios",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        af_web_ui::IconName::Smartphone
    } else if [
        "gateway", "server", "router", "node", "nas", "host", "vps", "relay",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        af_web_ui::IconName::Server
    } else {
        af_web_ui::IconName::Laptop
    }
}

/// Sums real reported `transfer_rx` and `transfer_tx` byte counters across
/// WireGuard peers. Returns `None` when there are no peers or no valid numeric
/// counters, so the UI never fabricates traffic totals.
pub(super) fn wg_total_traffic_bytes(peers: &[WireGuardPeer]) -> Option<(f64, f64)> {
    let total = |read: fn(&WireGuardPeer) -> &str| {
        peers
            .iter()
            .filter_map(|peer| wg_counter(read(peer)))
            .reduce(|sum, count| sum + count)
    };
    let rx = total(|peer| &peer.transfer_rx);
    let tx = total(|peer| &peer.transfer_tx);
    (rx.is_some() || tx.is_some()).then(|| (rx.unwrap_or(0.0), tx.unwrap_or(0.0)))
}

/// Reads one of the byte counters that WireGuard reports as text.
pub(super) fn wg_counter(raw: &str) -> Option<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|count| count.is_finite() && *count >= 0.0)
}

/// The shared keyboard-hint renderer (`{arrows}` / `{enter}` keycaps), re-exported
/// so the network grids and `DataGrid` footers cannot drift apart.
pub(super) use af_web_ui::render_kbd_hint;

/// Resolves a configured Tailscale `exit_node` IP/target to the matching
/// peer's hostname (or short DNS label), falling back to the trimmed target.
/// Returns an empty string when `exit_node` is blank.
pub(super) fn resolve_exit_node_label(ts: &TailscaleStatus) -> String {
    let target = ts.exit_node.trim();
    if target.is_empty() {
        return String::new();
    }
    ts.peers
        .iter()
        .find(|peer| {
            peer.tailscale_ip.trim() == target
                || peer.tailscale_ips.iter().any(|ip| ip.trim() == target)
        })
        .map(peer_node_name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| target.to_string())
}

/// Builds a collision-free HTML element `id` from a static prefix and a stable
/// row key (such as a WireGuard public key or Outline key id) so `id` and
/// `aria-activedescendant` stay invariant across row reorders and inserts.
pub(super) fn stable_row_dom_id(prefix: &str, key: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(prefix.len() + 1 + key.len());
    out.push_str(prefix);
    out.push('-');
    for byte in key.bytes() {
        if byte.is_ascii_alphanumeric() || byte == b'-' {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "_{byte:02x}");
        }
    }
    out
}

/// Reconciles a live-sorted list of row keys against the previously displayed
/// order.
///
/// `live` is the filtered, sorted list; `present` holds every key that still
/// exists in the unfiltered data. While `engaged` is true and `reset` is false,
/// previously displayed keys keep their order and stay as long as they are in
/// `present` (or `live`), even when they no longer match a filter or query.
/// Keys that are really gone drop out, and newly matching keys are appended at
/// the end in live order. When `engaged` is false, `reset` is true (user sort or
/// filter change), or `previous` is empty, `live` is returned directly, which
/// re-applies the filter and the sort.
pub(super) fn reconcile_held_order<K: Eq + Hash + Clone>(
    previous: &[K],
    live: &[K],
    present: &[K],
    engaged: bool,
    reset: bool,
) -> Vec<K> {
    if !engaged || reset || previous.is_empty() {
        return live.to_vec();
    }
    let still_present: HashSet<&K> = present.iter().chain(live).collect();
    let mut out = Vec::with_capacity(previous.len() + live.len());
    let mut placed: HashSet<&K> = HashSet::with_capacity(previous.len() + live.len());
    for key in previous {
        if still_present.contains(key) && placed.insert(key) {
            out.push(key.clone());
        }
    }
    for key in live {
        if placed.insert(key) {
            out.push(key.clone());
        }
    }
    out
}

/// Holds displayed row order and membership while `engaged` is true so
/// background polls never move or remove `<tr>` nodes (closing open row
/// popovers or shifting keyboard rows).
///
/// - `live_keys` is the filtered, sorted list; `present_keys` is every key in
///   the unfiltered data. Row data must therefore be looked up in the
///   unfiltered rows, because a held key may no longer be in `live_keys`.
/// - Changing `reset_key` (e.g. sort column/direction, filter query, or server
///   epoch) re-applies `live_keys` immediately even while engaged.
/// - Releasing `engaged` (`true -> false`) re-applies `live_keys` immediately.
pub(super) fn use_held_order<K, R, RS>(
    live_keys: Signal<Vec<K>>,
    present_keys: Signal<Vec<K>>,
    engaged: Signal<bool>,
    reset_key: RS,
) -> Memo<Vec<K>>
where
    K: Eq + Hash + Clone + Send + Sync + 'static,
    R: PartialEq + Clone + Send + Sync + 'static,
    RS: Get<Value = R> + Copy + Send + Sync + 'static,
{
    let state = Memo::new(move |prev: Option<&(R, Vec<K>)>| {
        let reset_val = reset_key.get();
        let is_engaged = engaged.get();
        let live = live_keys.get();
        let present = present_keys.get();
        let next = match prev {
            Some((prev_reset, prev_keys)) => reconcile_held_order(
                prev_keys,
                &live,
                &present,
                is_engaged,
                *prev_reset != reset_val,
            ),
            None => live,
        };
        (reset_val, next)
    });
    Memo::new(move |_| state.with(|(_, keys)| keys.clone()))
}

fn is_engaged_focus_node(
    node: &web_sys::Node,
    table: Option<&web_sys::Element>,
    tbody: &web_sys::Element,
) -> bool {
    if let Some(table_el) = table {
        if node == table_el.unchecked_ref::<web_sys::Node>() {
            return true;
        }
    }
    tbody.contains(Some(node))
}

fn has_open_popover(tbody: &web_sys::Element, excluding: Option<&web_sys::EventTarget>) -> bool {
    let Ok(list) = tbody.query_selector_all("[popover]:popover-open") else {
        return false;
    };
    let len = list.length();
    for i in 0..len {
        if let Some(node) = list.item(i) {
            if let Some(excluded) = excluding {
                if node.unchecked_ref::<web_sys::EventTarget>() == excluded {
                    continue;
                }
            }
            return true;
        }
    }
    false
}

/// Reactive table-engagement handle returned by [`use_table_engagement`].
///
/// `engaged` is `true` while keyboard focus sits on the `<table role="grid">`
/// itself or inside `<tbody>`, or while any row popover menu inside `<tbody>`
/// is open. Focus on `<thead>` sort headers does not count as engaged.
#[derive(Clone, Copy)]
pub(super) struct TableEngagement {
    pub focus_engaged: RwSignal<bool>,
    pub menu_open: RwSignal<bool>,
    pub engaged: Signal<bool>,
    table_ref: NodeRef<leptos::html::Table>,
    tbody_ref: NodeRef<leptos::html::Tbody>,
}

impl TableEngagement {
    /// Clears engagement state immediately (for example on server switch).
    pub(super) fn reset(&self) {
        self.focus_engaged.set(false);
        self.menu_open.set(false);
    }

    /// Re-synchronizes engagement flags against live DOM state (`activeElement`
    /// and open `[popover]:popover-open` descendants).
    pub(super) fn sync_dom(&self) {
        if self.focus_engaged.try_get_untracked().is_none() {
            return;
        }
        let Some(tbody) = self.tbody_ref.try_get_untracked().flatten() else {
            self.focus_engaged.set(false);
            self.menu_open.set(false);
            return;
        };
        let tbody_el: &web_sys::Element = tbody.as_ref();
        let table_el = self.table_ref.try_get_untracked().flatten();
        let active_inside = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|active| {
                is_engaged_focus_node(
                    active.unchecked_ref::<web_sys::Node>(),
                    table_el.as_deref().map(AsRef::as_ref),
                    tbody_el,
                )
            });
        self.focus_engaged.set(active_inside);
        self.menu_open.set(has_open_popover(tbody_el, None));
    }

    /// Watches `held_keys` and re-syncs DOM engagement on the next animation
    /// frame whenever rows are added or removed while engaged, so disconnecting
    /// a focused or menu-open row never leaves engagement stuck `true`.
    pub(super) fn watch_keys<K: Send + Sync + 'static>(&self, held_keys: Memo<Vec<K>>) {
        let engagement = *self;
        Effect::new(move |_| {
            held_keys.track();
            if !engagement.engaged.get_untracked() {
                return;
            }
            engagement.sync_dom_next_frame();
        });
    }

    /// Runs [`Self::sync_dom`] on the next animation frame.
    fn sync_dom_next_frame(self) {
        let Some(window) = web_sys::window() else {
            return;
        };
        let callback = Closure::once_into_js(move || {
            self.sync_dom();
        });
        let _ = window.request_animation_frame(callback.unchecked_ref());
    }
}

/// Tracks whether a managed grid table is currently engaged by the user via
/// `focusin`/`focusout` on `table_ref` (checking `table` itself or `tbody_ref`
/// descendants via `relatedTarget`, or `document.activeElement` on the next
/// frame when there is no `relatedTarget`) plus capture-phase `beforetoggle`/`toggle`
/// listeners on `tbody_ref` for native row popovers (`ActionMenu`).
pub(super) fn use_table_engagement(
    table_ref: NodeRef<leptos::html::Table>,
    tbody_ref: NodeRef<leptos::html::Tbody>,
) -> TableEngagement {
    let focus_engaged = RwSignal::new(false);
    let menu_open = RwSignal::new(false);
    let engaged = Signal::derive(move || focus_engaged.get() || menu_open.get());
    let engagement = TableEngagement {
        focus_engaged,
        menu_open,
        engaged,
        table_ref,
        tbody_ref,
    };
    let listeners = StoredValue::new_local(Vec::<EventListener>::new());
    on_cleanup(move || listeners.update_value(Vec::clear));

    Effect::new(move |_| {
        listeners.update_value(Vec::clear);
        let Some(table) = table_ref.get() else {
            focus_engaged.set(false);
            menu_open.set(false);
            return;
        };
        let Some(tbody) = tbody_ref.get() else {
            focus_engaged.set(false);
            menu_open.set(false);
            return;
        };

        let table_el: web_sys::Element = table.unchecked_into();
        let tbody_el: web_sys::Element = tbody.unchecked_into();

        let focusin = EventListener::new(&table_el, "focusin", {
            let table_el = table_el.clone();
            let tbody_el = tbody_el.clone();
            move |event| {
                let inside = event
                    .target()
                    .and_then(|target| target.dyn_into::<web_sys::Node>().ok())
                    .is_some_and(|node| is_engaged_focus_node(&node, Some(&table_el), &tbody_el));
                focus_engaged.set(inside);
            }
        });

        let focusout = EventListener::new(&table_el, "focusout", {
            let table_el = table_el.clone();
            let tbody_el = tbody_el.clone();
            move |event| {
                let related = event
                    .dyn_ref::<web_sys::FocusEvent>()
                    .and_then(web_sys::FocusEvent::related_target)
                    .and_then(|target| target.dyn_into::<web_sys::Node>().ok());
                match related {
                    Some(node) => {
                        focus_engaged.set(is_engaged_focus_node(&node, Some(&table_el), &tbody_el))
                    }
                    // A window blur sends no `relatedTarget` while focus stays
                    // on the row control: keep the hold and decide from
                    // `document.activeElement` on the next frame.
                    None => engagement.sync_dom_next_frame(),
                }
            }
        });

        let beforetoggle = EventListener::new_with_options(
            &tbody_el,
            "beforetoggle",
            EventListenerOptions::run_in_capture_phase(),
            {
                let tbody_el = tbody_el.clone();
                move |event| {
                    let is_popover = event
                        .target()
                        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
                        .is_some_and(|el| el.has_attribute("popover"));
                    if !is_popover {
                        return;
                    }
                    let new_state = js_sys::Reflect::get(event, &JsValue::from_str("newState"))
                        .ok()
                        .and_then(|val| val.as_string());
                    match new_state.as_deref() {
                        Some("open") => menu_open.set(true),
                        Some("closed") => {
                            menu_open.set(has_open_popover(&tbody_el, event.target().as_ref()));
                        }
                        _ => {}
                    }
                }
            },
        );

        let toggle = EventListener::new_with_options(
            &tbody_el,
            "toggle",
            EventListenerOptions::run_in_capture_phase(),
            {
                let tbody_el = tbody_el.clone();
                move |_| {
                    menu_open.set(has_open_popover(&tbody_el, None));
                }
            },
        );

        listeners.update_value(|vec| {
            vec.push(focusin);
            vec.push(focusout);
            vec.push(beforetoggle);
            vec.push(toggle);
        });

        let active_inside = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|active| {
                is_engaged_focus_node(
                    active.unchecked_ref::<web_sys::Node>(),
                    Some(&table_el),
                    &tbody_el,
                )
            });
        focus_engaged.set(active_inside);
        menu_open.set(has_open_popover(&tbody_el, None));
    });

    engagement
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
/// The draft of the peer form, which is JSON like every other form draft.
pub(super) fn peer_form(status: &WireGuardStatus) -> Value {
    let host = web_sys::window()
        .and_then(|w| w.location().hostname().ok())
        .unwrap_or_default();
    let port = &status.listen_port;
    json!({
        "name":"","public_key":"","allowed_ips":status.next_ip.clone().flatten().unwrap_or_default(),
        "endpoint":"","keepalive":"25",
        "client_endpoint":if port.is_empty(){String::new()}else{format!("{host}:{port}")},
        "dns":"1.1.1.1, 9.9.9.9","tunnel":"full_ipv4","split":""
    })
}
pub(super) fn client_config(
    sent: &Value,
    peer: &WireGuardPeer,
    private: &str,
    server: &WireGuardStatus,
) -> Result<String, String> {
    let address = strip_controls(&peer.allowed_ips);
    let server_key = strip_controls(&server.public_key);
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
