use super::*;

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
    let name = text(key, "name").trim().to_ascii_lowercase();
    let unnamed = name.is_empty();
    let id = text(key, "id");
    (unnamed, name, id)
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
            <div role="alert" class="af-notice af-notice-danger text-sm my-3 flex flex-wrap items-center gap-3">
                {move || {
                    resource
                        .error
                        .with(|err| err.as_ref().map(|e| localize_outline_error(context, &e.message)))
                }}
                <button
                    type="button"
                    class="af-btn"
                    on:click=move |_| resource.refresh()
                >
                    {move || tt(context, "Common.retry")}
                </button>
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
            <p class="af-notice af-notice-warn text-sm">
                {move || tt(
                    context,
                    "Anyone with this access URL can connect to this VPN. Later reveals are recorded in the audit log.",
                )}
            </p>
            <div class="bg-white inline-block p-3 rounded-sm">
                <QrCodeSvg
                    payload=url
                    label="Outline access key QR code"
                />
            </div>
            <div class="space-y-1.5">
                <label
                    for=input_id
                    class="block text-xs text-[var(--af-fg-muted)]"
                >
                    {move || tt(context, "Access URL")}
                </label>
                <div class="flex flex-wrap items-center gap-2">
                    <input
                        id=input_id
                        node_ref=input_ref
                        type="text"
                        readonly
                        spellcheck="false"
                        autocomplete="off"
                        class="af-input flex-1 min-w-0 font-mono text-xs"
                        prop:value=move || url.get()
                        on:focus=move |_| {
                            if let Some(el) = input_ref.get_untracked() {
                                el.select();
                            }
                        }
                    />
                    <button
                        type="button"
                        class="af-btn af-net-copy-btn"
                        on:click=move |_| {
                            let val = url.get_untracked();
                            copy_to_clipboard(context, val);
                        }
                    >
                        {move || tt(context, "Copy access URL")}
                    </button>
                </div>
            </div>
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
    // on modal close so a closed modal never receives a stale URL while D9 mutation completions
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
                    // D9: always refresh status and key list, even if the modal closed mid-request.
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
                    // D9: always refresh status and key list, even if the modal closed mid-request.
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
                    <EmptyState title="Outline VPN is managed locally" />
                }
            }
        >
            <div>
                <OutlineResourceFeedback
                    resource=status
                    suppress_error=Signal::derive(move || runner_down.get() || not_supported.get())
                />
                {move || {
                    if runner_down.get() {
                        let (label, tone_cls) = outline_state_meta(OutlineState::Unavailable);
                        return view! {
                            <section class="af-section min-w-0 max-w-full">
                                <div class="af-section-head">
                                    <div class="af-net-section-title">
                                        <h2>{move || tt(context, "Outline")}</h2>
                                        <span class=tone_cls>{move || tt(context, label)}</span>
                                    </div>
                                    <div class="flex flex-wrap items-center gap-3">
                                        <div class="af-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                disabled=true
                                                title=move || tt(context, "Privileged VPN runner is unavailable.")
                                            >
                                                {move || tt(context, "Outline Manager access")}
                                            </button>
                                        </div>
                                        <button
                                            type="button"
                                            class="af-btn-primary"
                                            disabled=true
                                            title=move || tt(context, "Privileged VPN runner is unavailable.")
                                        >
                                            {move || tt(context, "Create access key")}
                                        </button>
                                    </div>
                                </div>
                                <dl class="af-net-facts mb-6">
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Server name")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Version")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Access key host")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Default data limit")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Metrics sharing")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Created")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                    <div class="af-net-fact">
                                        <dt class="af-caps">{move || tt(context, "Daemon")}</dt>
                                        <dd class="af-net-fact-val">{fmt_or_dash("")}</dd>
                                    </div>
                                </dl>
                                <EmptyState title="Unavailable while the runner is down" />
                            </section>
                        }
                        .into_any();
                    }
                    if not_supported.get() {
                        let (label, tone_cls) = outline_state_meta(OutlineState::Unavailable);
                        return view! {
                            <section class="af-section min-w-0 max-w-full">
                                <div class="af-section-head">
                                    <div class="af-net-section-title">
                                        <h2>{move || tt(context, "Outline")}</h2>
                                        <span class=tone_cls>{move || tt(context, label)}</span>
                                    </div>
                                </div>
                                <p class="text-sm text-[var(--af-fg-muted)]">
                                    {move || tt(
                                        context,
                                        "Outline management is not available on this server. Update AetherFlow to manage access keys.",
                                    )}
                                </p>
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
                            <section class="af-section min-w-0 max-w-full">
                                <EmptyState
                                    title="Outline VPN isn't installed"
                                    description="Install Outline VPN from Marketplace to create and manage Shadowsocks access keys."
                                />
                                <div class="af-actions">
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-tone="accent"
                                        on:click=move |_| context.select_tab(TabId::Marketplace)
                                    >
                                        {move || tt(context, "Install from Marketplace")}
                                    </button>
                                </div>
                            </section>
                        }
                        .into_any(),
                        OutlineState::Unconfigured | OutlineState::Inactive => {
                            let (label, tone_cls) = outline_state_meta(state);
                            view! {
                                <section class="af-section min-w-0 max-w-full">
                                    <div class="af-section-head">
                                        <div class="af-net-section-title">
                                            <h2>{move || tt(context, "Outline")}</h2>
                                            <span class=tone_cls>{move || tt(context, label)}</span>
                                        </div>
                                    </div>
                                    <p role="status" class="af-notice af-notice-warn text-sm mb-4">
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
                                    <Show when=move || {
                                        status.data.with(|v| !text(v, "error").trim().is_empty())
                                    }>
                                        <p role="alert" class="af-notice af-notice-danger text-sm mb-4">
                                            {move || {
                                                status.data.with(|v| {
                                                    localize_outline_error(context, &text(v, "error"))
                                                })
                                            }}
                                        </p>
                                    </Show>
                                    <div class="af-actions">
                                        <button
                                            type="button"
                                            class="af-btn"
                                            data-tone="accent"
                                            on:click=move |_| context.select_tab(TabId::Services)
                                        >
                                            {move || tt(context, "Open in Services")}
                                        </button>
                                    </div>
                                </section>
                            }
                            .into_any()
                        }
                        OutlineState::Error => {
                            let (label, tone_cls) = outline_state_meta(OutlineState::Error);
                            view! {
                                <section class="af-section min-w-0 max-w-full">
                                    <div class="af-section-head">
                                        <div class="af-net-section-title">
                                            <h2>{move || tt(context, "Outline")}</h2>
                                            <span class=tone_cls>{move || tt(context, label)}</span>
                                        </div>
                                        <div class="af-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                on:click=move |_| manager_open.set(true)
                                            >
                                                {move || tt(context, "Outline Manager access")}
                                            </button>
                                        </div>
                                    </div>
                                    <p role="alert" class="af-notice af-notice-danger text-sm mb-4">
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
                                    <div class="af-actions">
                                        <button
                                            type="button"
                                            class="af-btn"
                                            data-tone="accent"
                                            on:click=move |_| context.select_tab(TabId::Services)
                                        >
                                            {move || tt(context, "Open in Services")}
                                        </button>
                                    </div>
                                </section>
                            }
                            .into_any()
                        }
                        OutlineState::Running => {
                            let (label, tone_cls) = outline_state_meta(OutlineState::Running);
                            view! {
                                <section class="af-section min-w-0 max-w-full">
                                    <div class="af-section-head">
                                        <div class="af-net-section-title">
                                            <h2>{move || tt(context, "Outline")}</h2>
                                            <span class=tone_cls>{move || tt(context, label)}</span>
                                        </div>
                                        <div class="flex flex-wrap items-center gap-3">
                                            <div class="af-actions">
                                                <button
                                                    type="button"
                                                    class="af-btn"
                                                    on:click=move |_| manager_open.set(true)
                                                >
                                                    {move || tt(context, "Outline Manager access")}
                                                </button>
                                            </div>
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
                                                {move || tt(context, "Create access key")}
                                            </button>
                                        </div>
                                    </div>
                                    <dl class="af-net-facts mb-6">
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Server name")}</dt>
                                            <dd class="af-net-fact-val">
                                                {move || status.data.with(|v| fmt_or_dash(&text(&v["server"], "name")))}
                                            </dd>
                                        </div>
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Version")}</dt>
                                            <dd class="af-net-fact-val">
                                                {move || {
                                                    let val = status.data.with(|v| text(&v["server"], "version"));
                                                    if val.trim().is_empty() {
                                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                                    } else {
                                                        view! { <span class="font-mono">{val}</span> }.into_any()
                                                    }
                                                }}
                                            </dd>
                                        </div>
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Access key host")}</dt>
                                            <dd class="af-net-fact-val">
                                                {move || {
                                                    let formatted = status.data.with(|v| {
                                                        let host = text(&v["server"], "hostname_for_access_keys");
                                                        let port = v["server"]["port_for_new_access_keys"]
                                                            .as_u64()
                                                            .unwrap_or(0);
                                                        format_access_key_host(&host, port)
                                                    });
                                                    if formatted.trim().is_empty() {
                                                        view! { <span>{fmt_or_dash("")}</span> }.into_any()
                                                    } else {
                                                        view! { <span class="font-mono break-all">{formatted}</span> }.into_any()
                                                    }
                                                }}
                                            </dd>
                                        </div>
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Default data limit")}</dt>
                                            <dd class="af-net-fact-val tabular-nums">
                                                {move || {
                                                    status.data.with(|v| {
                                                        match v["server"]["access_key_data_limit_bytes"].as_u64() {
                                                            Some(bytes) => fmt_outline_bytes(context, bytes),
                                                            None => tt(context, "No limit"),
                                                        }
                                                    })
                                                }}
                                            </dd>
                                        </div>
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Metrics sharing")}</dt>
                                            <dd class="af-net-fact-val">
                                                {move || {
                                                    status.data.with(|v| {
                                                        if v["server"]["metrics_enabled"].as_bool() == Some(true) {
                                                            tt(context, "On")
                                                        } else {
                                                            tt(context, "Off")
                                                        }
                                                    })
                                                }}
                                            </dd>
                                        </div>
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Created")}</dt>
                                            <dd
                                                class="af-net-fact-val tabular-nums"
                                                title=move || status.data.with(|v| text(&v["server"], "created_at"))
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
                                        <div class="af-net-fact">
                                            <dt class="af-caps">{move || tt(context, "Daemon")}</dt>
                                            <dd class="af-net-fact-val">
                                                {move || {
                                                    let raw = status
                                                        .data
                                                        .with(|v| text(v, "service_state"));
                                                    let (label, tone_cls) = service_state_meta(&raw);
                                                    view! { <span class=tone_cls>{tt(context, label)}</span> }
                                                }}
                                            </dd>
                                        </div>
                                    </dl>
                                    <OutlineResourceFeedback
                                        resource=keys
                                        suppress_error=Signal::derive(move || runner_down.get())
                                    />
                                    <DataGrid
                                        label="Outline access keys"
                                        rows=key_rows
                                        columns=vec![
                                            GridColumn::new("display_name", "Name").medium(),
                                            GridColumn::new("id", "ID").narrow(),
                                            GridColumn::new("transfer_30d_label", "Data used (30 days)").medium(),
                                            GridColumn::new("data_limit_label", "Data limit").medium(),
                                            GridColumn::numeric("port", "Port").narrow(),
                                        ]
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
                                            let limit_gb = bytes_to_gb_input(key["data_limit_bytes"].as_u64());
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
                            <crate::tabs::services::OutlineManagerAccess />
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
                                            <p role="status" class="af-notice af-notice-warn text-sm mb-3">
                                                {localize_outline_warning(context, &code)}
                                            </p>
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
                                        <label class="block min-w-0">
                                            <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                                                {move || tt(context, "Key name (optional)")}
                                            </span>
                                            <input
                                                type="text"
                                                class="af-input w-full min-w-0"
                                                autocomplete="off"
                                                disabled=move || creating.get()
                                                placeholder=move || tt(context, "e.g. Laptop or Phone")
                                                prop:value=move || create_name.get()
                                                on:input=move |event| create_name.set(event_target_value(&event))
                                            />
                                        </label>
                                        <div class="af-actions af-actions-end pt-2">
                                            <button
                                                type="button"
                                                class="af-btn"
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
                        <div class="grid sm:grid-cols-2 gap-4">
                            <DraftInput draft=edit_form field="name" label="Key name" />
                            <div>
                                <label class="block min-w-0">
                                    <span class="block text-xs text-[var(--af-fg-muted)] mb-1.5">
                                        {move || tt(context, "Data limit (GB)")}
                                    </span>
                                    <input
                                        type="text"
                                        inputmode="decimal"
                                        class="af-input w-full min-w-0"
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
                        <div class="mt-3">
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
                                            <div class="af-actions mt-2">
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
                                        <p role="status" class="af-notice af-notice-warn text-sm mt-3">
                                            {localize_outline_warning(context, &code)}
                                        </p>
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
                                <span
                                    role="status"
                                    data-testid="outline-edit-status"
                                    class=move || {
                                        if edit_form.with(FormDraft::is_dirty) {
                                            "text-xs text-[var(--af-status-warn)] basis-full text-end me-3 sm:basis-auto sm:me-2"
                                        } else {
                                            "text-xs text-[var(--af-fg-muted)] basis-full text-end me-3 sm:basis-auto sm:me-2"
                                        }
                                    }
                                >
                                    {move || {
                                        if edit_form.with(FormDraft::is_dirty) {
                                            tt(context, "Common.unsavedChanges")
                                        } else {
                                            tt(context, "Common.upToDate")
                                        }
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

        // D8: sentence-case notices never embed a capitalised state word mid-sentence.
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
}
