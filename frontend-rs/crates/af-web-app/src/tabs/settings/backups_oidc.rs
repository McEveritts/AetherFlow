use super::*;
use crate::tabs::l10n::EmptyState;
use af_web_core::api::api_url_for_server;
use af_web_ui::ActionMenu;

mod summary;
use summary::*;

fn backup_download_path_encoded(encoded_filename: &str) -> String {
    format!("/api/v1/admin/backup/download/{encoded_filename}")
}

#[cfg(test)]
fn backup_download_href(path: &str) -> String {
    af_web_core::api::api_url(path)
}

fn backup_download_href_for_server(server: Option<&str>, path: &str) -> String {
    api_url_for_server(server, path)
}

fn backup_download_auth_request(is_remote: bool, password: &str) -> (Value, bool) {
    if is_remote {
        // Remote peers authorize backup downloads via Settings:Write peer grants,
        // never via Server A's local password or X-Reauth-Password header.
        (json!({}), false)
    } else {
        (json!({"password": password}), password.is_ascii())
    }
}

fn backup_authorization_error(
    context: crate::state::AppContext,
    status: u16,
    text: &str,
) -> String {
    if let Ok(body) = serde_json::from_str::<Value>(text) {
        if let Some(message) = [
            body["error"]["message"].as_str(),
            body["message"].as_str(),
            body["error"].as_str(),
        ]
        .into_iter()
        .flatten()
        .find(|message| !message.trim().is_empty())
        {
            return tt(context, message);
        }
    }
    tt_with(
        context,
        "Backup authorization failed (HTTP {status})",
        &[("status", &status.to_string())],
    )
}

fn backup_staging_error(context: crate::state::AppContext, status: u16, text: &str) -> String {
    if let Ok(body) = serde_json::from_str::<Value>(text) {
        if [&body["code"], &body["error"]["code"]]
            .iter()
            .any(|code| **code == "BUSY")
        {
            return tt(context, "SettingsBackups.errorBusy");
        }
        if let Some(message) = [
            body["error"]["message"].as_str(),
            body["message"].as_str(),
            body["error"].as_str(),
        ]
        .into_iter()
        .flatten()
        .find(|message| !message.trim().is_empty())
        {
            return tt(context, message);
        }
    }
    tt_with(
        context,
        "Backup staging failed (HTTP {status})",
        &[("status", &status.to_string())],
    )
}

fn parse_backup_staging_response(
    context: crate::state::AppContext,
    ok: bool,
    status: u16,
    body: &str,
) -> Result<Value, String> {
    if !ok {
        return Err(backup_staging_error(context, status, body));
    }
    serde_json::from_str::<Value>(body).map_err(|_| "Invalid staging response".to_string())
}

fn created_cell(context: crate::state::AppContext, row: &Value, now_ms: f64) -> (String, String) {
    created_lines(context, row, now_ms, |raw| {
        crate::tabs::l10n::fmt_time(context, raw)
    })
}

/// Copies `text` and reports the outcome in a toast.
pub(super) fn copy_to_clipboard(context: crate::state::AppContext, text: String) {
    spawn_local(async move {
        let Some(window) = web_sys::window() else {
            context.toast(tt(context, "SettingsUi.copyFailed"), true);
            return;
        };
        match JsFuture::from(window.navigator().clipboard().write_text(&text)).await {
            Ok(_) => context.toast(tt(context, "SettingsUi.copied"), false),
            Err(_) => context.toast(tt(context, "SettingsUi.copyFailed"), true),
        }
    });
}

/// One choice in a [`RadioOptions`] group: stored value, title key and the key of
/// its plain-language explanation.
pub(super) type RadioChoice = (&'static str, &'static str, &'static str);

/// The option an arrow key moves to in a radio group, wrapping at both ends.
fn next_radio_index(key: &str, current: usize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match key {
        "ArrowDown" | "ArrowRight" => Some((current + 1) % len),
        "ArrowUp" | "ArrowLeft" => Some((current + len - 1) % len),
        "Home" => Some(0),
        "End" => Some(len - 1),
        _ => None,
    }
}

/// A radio group drawn as `.af-option` rows: one tab stop, arrow keys move and
/// select, and each option is named by its title and described by its hint.
#[component]
pub(super) fn RadioOptions(
    #[prop(into)] label: Signal<String>,
    choices: Vec<RadioChoice>,
    #[prop(into)] selected: Signal<String>,
    on_select: Callback<String>,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional, into)] title: Signal<String>,
) -> impl IntoView {
    let context = app();
    let prefix = next_setting_id("radio");
    let len = choices.len();
    let items = StoredValue::new(
        choices
            .iter()
            .map(|(value, _, _)| (*value, format!("{prefix}-{value}")))
            .collect::<Vec<_>>(),
    );
    view! {
        <div role="radiogroup" class="space-y-1 min-w-0" aria-label=move || label.get()>
            {choices
                .into_iter()
                .enumerate()
                .map(|(index, (value, name, hint))| {
                    let id = format!("{prefix}-{value}");
                    let name_id = format!("{id}-name");
                    let hint_id = format!("{id}-hint");
                    let (labelled_by, described_by) = (name_id.clone(), hint_id.clone());
                    view! {
                        <button
                            type="button"
                            role="radio"
                            id=id
                            class="af-option block w-full text-left px-3 py-2.5 aria-disabled:cursor-not-allowed aria-disabled:opacity-60"
                            aria-checked=move || (selected.get() == value).to_string()
                            aria-labelledby=labelled_by
                            aria-describedby=described_by
                            tabindex=move || {
                                let current = selected.get();
                                let known = items
                                    .with_value(|items| items.iter().any(|(item, _)| *item == current));
                                if current == value || (!known && index == 0) { "0" } else { "-1" }
                            }
                            // `aria-disabled` rather than `disabled`: a choice that
                            // is being saved must not drop keyboard focus.
                            aria-disabled=move || disabled.get().to_string()
                            title=move || title.get()
                            on:click=move |_| {
                                if !disabled.get_untracked() && selected.get_untracked() != value {
                                    on_select.run(value.to_string());
                                }
                            }
                            on:keydown=move |event: web_sys::KeyboardEvent| {
                                let Some(next) = next_radio_index(&event.key(), index, len) else {
                                    return;
                                };
                                event.prevent_default();
                                let (next_value, next_id) = items.with_value(|items| items[next].clone());
                                if let Some(element) = web_sys::window()
                                    .and_then(|window| window.document())
                                    .and_then(|document| document.get_element_by_id(&next_id))
                                    .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok())
                                {
                                    let _ = element.focus();
                                }
                                if !disabled.get_untracked()
                                    && selected.get_untracked() != next_value
                                {
                                    on_select.run(next_value.to_string());
                                }
                            }
                        >
                            <span class="af-item-title block" id=name_id>
                                {move || tt(context, name)}
                            </span>
                            <span class="block text-xs text-[var(--af-fg-muted)] break-words" id=hint_id>
                                {move || tt(context, hint)}
                            </span>
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[component]
pub(super) fn BackupsSettings() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    // The list and overview verify every archive, so they are read on entry and
    // after a change. Only the small schedule document is polled.
    let backups = use_api_when(can_read_settings, "/api/v1/admin/backup/list".to_string());
    let overview = use_api_when(
        can_read_settings,
        "/api/v1/admin/backup/overview".to_string(),
    );
    let schedule = use_api_when(
        can_read_settings,
        "/api/v1/admin/ai/backup/optimal-window".to_string(),
    );
    let refresh_inventory = move || {
        backups.refresh();
        overview.refresh();
    };
    let clock = RwSignal::new(now_ms());
    let schedule_busy = RwSignal::new(false);
    let schedule_ticket = RwSignal::new(0u64);
    let timer = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        30_000,
        move || {
            clock.set(now_ms());
            if context.can_read_area_untracked(PeerArea::Settings)
                && !schedule_busy.get_untracked()
                && !schedule.loading.get_untracked()
            {
                schedule.refresh();
            }
        },
    )));
    on_cleanup(move || timer.set_value(None));
    // A next run that moves while the mode is unchanged means a scheduled backup
    // ran, so the inventory is stale.
    let seen_schedule = StoredValue::new(None::<(String, String)>);
    Effect::new(move |_| {
        let current = schedule
            .data
            .with(|data| (text(data, "mode"), text(data, "next_backup_at")));
        if current.0.is_empty() {
            return;
        }
        let previous = seen_schedule.get_value();
        seen_schedule.set_value(Some(current.clone()));
        if previous
            .is_some_and(|(mode, next)| mode == current.0 && !next.is_empty() && next != current.1)
        {
            refresh_inventory();
        }
    });
    let change_schedule = Callback::new(move |mode: String| {
        if schedule_busy.get_untracked()
            || !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Settings)
        {
            return;
        }
        let epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        schedule_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = schedule_ticket.get_untracked();
        schedule_busy.set(true);
        let mut guard =
            crate::tabs::busy::BusyGuard::for_generation(schedule_busy, schedule_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    "/api/v1/admin/ai/backup/schedule",
                    Some(&json!({"mode":mode})),
                )
                .await;
            if schedule_busy.try_get_untracked().is_none()
                || schedule_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(receipt) => {
                    // Keep the reported window until the authoritative refresh completes.
                    schedule.data.update(|current| {
                        if let Some(fields) = receipt.as_object() {
                            for (key, value) in fields {
                                current[key] = value.clone();
                            }
                        }
                    });
                    if context.can_read_area_untracked(PeerArea::Settings) {
                        schedule.refresh();
                    }
                    context.toast(tt(context, "Backup schedule updated"), false);
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            guard.release();
        });
    });
    let selected = RwSignal::new(Value::Null);
    let download_open = RwSignal::new(false);
    let download_captured = crate::tabs::l10n::guard_modal_server_switch(download_open);
    let password = RwSignal::new(FormDraft::new(json!({"password":""})));
    let busy = RwSignal::new(false);
    let backup_ticket = RwSignal::new(0u64);
    let delete_open = RwSignal::new(false);
    let delete_name = RwSignal::new(String::new());
    let delete_checksum = RwSignal::new(String::new());
    let upload = StoredValue::new_local(None::<web_sys::File>);
    let upload_name = RwSignal::new(String::new());
    let upload_open = RwSignal::new(false);
    let progress = RwSignal::new(0u32);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        schedule_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        schedule_busy.set(false);
        busy.set(false);
        selected.set(Value::Null);
        download_open.set(false);
        delete_open.set(false);
        delete_name.set(String::new());
        delete_checksum.set(String::new());
        upload.set_value(None);
        upload_name.set(String::new());
        upload_open.set(false);
        progress.set(0);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            schedule_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            schedule_busy.set(false);
            busy.set(false);
            download_open.set(false);
            delete_open.set(false);
            upload_open.set(false);
        }
    });
    let create = move || {
        if busy.get_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = backup_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, backup_ticket, ticket);
        spawn_local(async move {
            match ApiClient.post("/api/v1/admin/backup/run", None).await {
                Ok(value) => {
                    if busy.try_get_untracked().is_none()
                        || backup_ticket.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(session_epoch)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Settings)
                            != settings_grant
                        || !context.can_write_area_untracked(PeerArea::Settings)
                    {
                        return;
                    }
                    context.toast(
                        tt(
                            context,
                            value["message"].as_str().unwrap_or("Snapshot created"),
                        ),
                        false,
                    );
                    refresh_inventory();
                }
                Err(error) => {
                    if backup_ticket.try_get_untracked() == Some(ticket)
                        && context.session_epoch.try_get_untracked() == Some(session_epoch)
                        && context.server_epoch.try_get_untracked() == Some(server_epoch)
                        && context.area_revocation_epoch_untracked(PeerArea::Settings)
                            == settings_grant
                        && context.can_write_area_untracked(PeerArea::Settings)
                    {
                        context.toast(tt(context, &error.message), true);
                    }
                }
            }
            if busy.try_get_untracked().is_some()
                && backup_ticket.try_get_untracked() == Some(ticket)
                && context.session_epoch.try_get_untracked() == Some(session_epoch)
                && context.server_epoch.try_get_untracked() == Some(server_epoch)
            {
                busy_guard.release();
            }
        });
    };
    let remove = Callback::new(move |()| {
        if busy.get_untracked() || !context.can_write_area_untracked(PeerArea::Settings) {
            return;
        }
        let filename = delete_name.get_untracked();
        if filename.is_empty() {
            return;
        }
        let path = delete_path(
            &encode(&filename),
            &encode(&delete_checksum.get_untracked()),
        );
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = backup_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, backup_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient.delete(&path, None).await;
            if busy.try_get_untracked().is_none()
                || backup_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(_) => {
                    delete_open.set(false);
                    context.toast(tt(context, "SettingsBackups.deleted"), false);
                }
                Err(error) => {
                    let message = match delete_error_key(error.code.as_deref()) {
                        Some(key) => tt(context, key),
                        None => tt(context, &error.message),
                    };
                    delete_open.set(false);
                    context.toast(message, true);
                }
            }
            // A refusal also means the list on screen no longer matches the host.
            refresh_inventory();
            busy_guard.release();
        });
    });
    let download = move || {
        if busy.get_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let current_epoch = context.server_epoch.get_untracked();
        let current_server = context.active_server_id.get_untracked();
        if let Some(captured) = download_captured.get_untracked() {
            if captured.server_epoch != current_epoch || captured.server_id != current_server {
                download_open.set(false);
                context.toast(tt(context, "PeerSwitch.staleConfirmBlocked"), true);
                return;
            }
        }
        let session_epoch = context.session_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        let is_remote = current_server.is_some();
        let value = selected.get_untracked();
        let sent = draft_value(password);
        let filename = text(&value, "filename");
        let path = backup_download_path_encoded(&encode(&filename));
        let download_href = backup_download_href_for_server(current_server.as_deref(), &path);
        backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = backup_ticket.get_untracked();
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, backup_ticket, ticket);
        spawn_local(async move {
            let result = async {
                let pass = text(&sent, "password");
                let (payload, send_reauth_header) = backup_download_auth_request(is_remote, &pass);
                let body = serde_json::to_vec(&payload).map_err(|error| error.to_string())?;
                let body: wasm_bindgen::JsValue = js_sys::Uint8Array::from(body.as_slice()).into();
                let mut headers = vec![];
                if send_reauth_header {
                    headers.push(("X-Reauth-Password", pass.as_str()));
                }
                let response = ApiClient
                    .fetch_raw_body(
                        &path,
                        "POST",
                        Some(&body),
                        Some("application/json"),
                        &headers,
                    )
                    .await
                    .map_err(|e| e.message)?;
                if !response.ok() {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    return Err(backup_authorization_error(context, status, &text));
                }
                // The one-use HttpOnly ticket authorizes the native download.
                // Large archives stream in the browser instead of filling Wasm memory.
                drop(response);
                if backup_ticket.try_get_untracked() != Some(ticket)
                    || context.server_epoch.try_get_untracked() != Some(current_epoch)
                    || context.session_epoch.try_get_untracked() != Some(session_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                    || !context.can_write_area_untracked(PeerArea::Settings)
                {
                    return Err(tt(context, "PeerSwitch.staleConfirmBlocked"));
                }
                if download_open.try_get_untracked() == Some(true) {
                    click_download(&download_href, &filename)
                } else {
                    Err("Backup download was closed".to_string())
                }
            }
            .await;
            if busy.try_get_untracked().is_none()
                || backup_ticket.try_get_untracked() != Some(ticket)
                || context.server_epoch.try_get_untracked() != Some(current_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(()) => {
                    download_open.set(false);
                    password.update(|d| d.mark_saved(json!({"password":""})));
                    context.toast(tt(context, "Verified archive download started"), false);
                }
                Err(error) => context.toast(tt(context, &error), true),
            }
            busy_guard.release();
        });
    };
    let stage = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Settings)
        {
            return;
        }
        let Some(file) = upload.get_value() else {
            return;
        };
        let session_epoch = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let settings_grant = context.area_revocation_epoch_untracked(PeerArea::Settings);
        backup_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = backup_ticket.get_untracked();
        busy.set(true);
        progress.set(0);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, backup_ticket, ticket);
        spawn_local(async move {
            let result=async {
                let chunk_size=4.0*1024.0*1024.0;
                let chunks=(file.size()/chunk_size).ceil() as u32;
                if chunks==0{return Err("Choose a non-empty SQLite backup".to_string());}
                let upload_id=format!("wasm-{}",crate::tabs::fileshare::upload_id()?);
                for index in 0..chunks {
                    if backup_ticket.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(session_epoch)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Settings)
                            != settings_grant
                        || !context.can_write_area_untracked(PeerArea::Settings)
                    {
                        return Err(tt(context, "PeerSwitch.staleConfirmBlocked"));
                    }
                    let chunk=file.slice_with_f64_and_f64(index as f64*chunk_size,((index+1)as f64*chunk_size).min(file.size()))
                        .map_err(|_|"Could not read backup chunk".to_string())?;
                    let path=format!("/api/v1/admin/backup/upload/{}?chunk={index}&total={chunks}&upload_id={upload_id}",encode(&file.name()));
                    let response = ApiClient
                        .fetch_raw_body(
                            &path,
                            "POST",
                            Some(chunk.as_ref()),
                            Some("application/octet-stream"),
                            &[],
                        )
                        .await
                        .map_err(|e| e.message)?;
                    if backup_ticket.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(session_epoch)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Settings)
                            != settings_grant
                        || !context.can_write_area_untracked(PeerArea::Settings)
                    {
                        return Err(tt(context, "PeerSwitch.staleConfirmBlocked"));
                    }
                    let status = response.status();
                    let ok = response.ok();
                    let body = if ok {
                        response
                            .text()
                            .await
                            .map_err(|_| "Could not read staging response".to_string())?
                    } else {
                        response.text().await.unwrap_or_default()
                    };
                    if backup_ticket.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(session_epoch)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Settings)
                            != settings_grant
                        || !context.can_write_area_untracked(PeerArea::Settings)
                    {
                        return Err(tt(context, "PeerSwitch.staleConfirmBlocked"));
                    }
                    let value = parse_backup_staging_response(context, ok, status, &body)?;
                    if index + 1 == chunks && value["complete"] != true {
                        return Err("Backup verification has not confirmed completion".into());
                    }
                    if progress.try_get_untracked().is_none(){return Ok(());}
                    progress.set((index+1)*100/chunks);
                }
                Ok(())
            }.await;
            if busy.try_get_untracked().is_none()
                || backup_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Settings) != settings_grant
                || !context.can_write_area_untracked(PeerArea::Settings)
            {
                return;
            }
            match result {
                Ok(()) => {
                    upload_open.set(false);
                    upload.set_value(None);
                    upload_name.set(String::new());
                    refresh_inventory();
                    context.toast(
                        tt(
                            context,
                            "Backup staged and verified. The live database was not restored.",
                        ),
                        false,
                    );
                }
                Err(error) => context.toast(tt(context, &error), true),
            }
            busy_guard.release();
        });
    });
    Effect::new(move |_| {
        if !download_open.get() {
            password.update(|d| d.mark_saved(json!({"password":""})));
        }
    });
    let write_blocked =
        Signal::derive(move || !context.can_write_area(crate::state::PeerArea::Settings));
    let write_reason = Signal::derive(move || {
        context
            .area_block_reason(crate::state::PeerArea::Settings, true)
            .unwrap_or_default()
    });
    let rows = Memo::new(move |_| newest_first(backups.data.with(json_rows)));
    let only_one = Signal::derive(move || rows.with(|rows| rows.len() <= 1));
    let mode = Signal::derive(move || schedule.data.with(|data| text(data, "mode")));
    let schedule_known = Memo::new(move |_| matches!(mode.get().as_str(), "manual" | "smart"));
    let schedule_label = Signal::derive(move || tt(context, "SettingsBackups.scheduleTitle"));
    view! {
        <div class="space-y-8 min-w-0">
            <Show when=move || !can_read_settings.get()>
                <p role="status" class="af-notice af-notice-warn text-xs">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Settings, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <div data-testid="backup-summary">
                <SummaryStrip>
                    <SummaryTile
                        label="SettingsBackups.lastBackup"
                        value=Signal::derive(move || {
                            overview.data.with(|data| last_backup_value(context, data, clock.get()))
                        })
                        hint=move || {
                            overview
                                .data
                                .with(|data| optional_time(context, &data["latest"]["timestamp"]))
                        }
                    />
                    <SummaryTile
                        label="SettingsBackups.kept"
                        value=Signal::derive(move || {
                            overview.data.with(|data| kept_value(context, data))
                        })
                        hint=move || overview.data.with(|data| skipped_hint(context, data))
                    />
                    <SummaryTile
                        label="SettingsBackups.totalSize"
                        value=Signal::derive(move || {
                            overview.data.with(|data| total_size_value(context, data))
                        })
                    />
                    <SummaryTile
                        label="SettingsBackups.nextRun"
                        value=Signal::derive(move || {
                            schedule.data.with(|data| next_run_value(context, data, clock.get()))
                        })
                        hint=move || schedule.data.with(|data| next_run_hint(context, data))
                    />
                </SummaryStrip>
            </div>

            <Section title=Signal::derive(move || tt(context, "SettingsBackups.listTitle"))>
                <div class="flex flex-wrap items-center gap-x-4 gap-y-2 mb-4">
                    <button
                        type="button"
                        class="af-btn-primary"
                        disabled=move || busy.get() || write_blocked.get()
                        title=move || write_reason.get()
                        on:click=move |_| create()
                    >
                        {move || tt(context, "SettingsBackups.runNow")}
                    </button>
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || !can_read_settings.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Settings, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if can_read_settings.get_untracked() {
                                refresh_inventory();
                                schedule.refresh();
                            }
                        }
                    >
                        {move || tt(context, "Common.refresh")}
                    </button>
                </div>
                <ResourceFeedback resource=backups />
                <Show when=move || {
                    overview.data.with(|data| data["skipped"].as_u64().unwrap_or(0) > 0)
                }>
                    <p role="status" class="af-notice af-notice-warn text-sm mb-3">
                        {move || {
                            let count = overview
                                .data
                                .with(|data| data["skipped"].as_u64().unwrap_or(0))
                                .to_string();
                            tt_with(context, "SettingsBackups.skippedNotice", &[("count", &count)])
                        }}
                    </p>
                </Show>
                <Show when=move || {
                    backups.data.with(Value::is_array) && rows.with(Vec::is_empty)
                }>
                    <EmptyState
                        title="SettingsBackups.emptyTitle"
                        description="SettingsBackups.emptyDescription"
                    />
                </Show>
                <Show when=move || rows.with(|rows| !rows.is_empty())>
                    <div class="af-grid obs-scroller overflow-x-auto">
                        <table
                            class="w-full text-sm border-separate border-spacing-0 af-grid-cols-6"
                            aria-label=move || tt(context, "SettingsBackups.tableLabel")
                        >
                            <colgroup>
                                <col class="w-[30%]" />
                                <col class="w-[12%]" />
                                <col class="w-[13%]" />
                                <col class="w-[17%]" />
                                <col class="w-[12%]" />
                                <col class="w-[16%]" />
                            </colgroup>
                            <thead>
                                <tr>
                                    <th scope="col" class="text-left px-3 py-2.5">
                                        {move || tt(context, "SettingsBackups.created")}
                                    </th>
                                    <th scope="col" class="text-left px-3 py-2.5">
                                        {move || tt(context, "SettingsBackups.size")}
                                    </th>
                                    <th scope="col" class="text-left px-3 py-2.5">
                                        {move || tt(context, "SettingsBackups.appVersion")}
                                    </th>
                                    <th scope="col" class="text-left px-3 py-2.5">
                                        {move || tt(context, "SettingsBackups.checksum")}
                                    </th>
                                    <th scope="col" class="text-left px-3 py-2.5">
                                        {move || tt(context, "SettingsBackups.status")}
                                    </th>
                                    <th scope="col" class="text-right px-3 py-2.5">
                                        <span class="sr-only">{move || tt(context, "Actions")}</span>
                                    </th>
                                </tr>
                            </thead>
                            <tbody>
                                {move || {
                                    rows.get()
                                        .into_iter()
                                        .map(|row| {
                                            let filename = text(&row, "filename");
                                            let first_line = row.clone();
                                            let second_line = row.clone();
                                            let size = row["size"].as_f64().unwrap_or(0.0);
                                            let version = row["app_version"]
                                                .as_str()
                                                .unwrap_or_default()
                                                .to_string();
                                            let checksum = text(&row, "checksum");
                                            let shown_checksum = short_checksum(&checksum);
                                            let copy_checksum = checksum.clone();
                                            let verified = row["verified"] == true;
                                            let download_row = row.clone();
                                            let download_name = filename.clone();
                                            let menu_name = filename.clone();
                                            let remove_name = filename.clone();
                                            let remove_checksum = checksum.clone();
                                            view! {
                                                <tr>
                                                    <td class="px-3 py-2 align-top">
                                                        <p>
                                                            {move || {
                                                                created_cell(context, &first_line, clock.get()).0
                                                            }}
                                                        </p>
                                                        <p class="text-xs text-[var(--af-fg-muted)]">
                                                            {move || {
                                                                created_cell(context, &second_line, clock.get()).1
                                                            }}
                                                        </p>
                                                        <p class="text-xs font-mono text-[var(--af-fg-muted)] break-all">
                                                            {filename}
                                                        </p>
                                                    </td>
                                                    <td class="px-3 py-2 align-top tabular-nums">
                                                        {move || crate::tabs::l10n::fmt_bytes(context, size)}
                                                    </td>
                                                    <td class="px-3 py-2 align-top font-mono break-all">
                                                        {crate::tabs::l10n::fmt_or_dash(&version)}
                                                    </td>
                                                    <td class="px-3 py-2 align-top font-mono" title=checksum>
                                                        {crate::tabs::l10n::fmt_or_dash(&shown_checksum)}
                                                    </td>
                                                    <td class="px-3 py-2 align-top">
                                                        {verified
                                                            .then(|| {
                                                                view! {
                                                                    <af_web_ui::Badge
                                                                        label=Signal::derive(move || {
                                                                            tt(context, "SettingsBackups.verified")
                                                                        })
                                                                        tone="success"
                                                                    />
                                                                }
                                                            })}
                                                    </td>
                                                    <td class="px-3 py-1 align-top text-right whitespace-nowrap">
                                                        <button
                                                            type="button"
                                                            class="af-btn"
                                                            data-tone="accent"
                                                            disabled=move || write_blocked.get()
                                                            title=move || write_reason.get()
                                                            aria-label=move || {
                                                                tt_with(
                                                                    context,
                                                                    "SettingsBackups.downloadNamed",
                                                                    &[("name", &download_name)],
                                                                )
                                                            }
                                                            on:click=move |_| {
                                                                if write_blocked.get_untracked() {
                                                                    return;
                                                                }
                                                                selected.set(download_row.clone());
                                                                download_open.set(true);
                                                            }
                                                        >
                                                            {move || tt(context, "Common.download")}
                                                        </button>
                                                        <ActionMenu label=Signal::derive(move || {
                                                            tt_with(
                                                                context,
                                                                "More actions for {name}",
                                                                &[("name", &menu_name)],
                                                            )
                                                        })>
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                disabled=copy_checksum.is_empty()
                                                                on:click=move |_| {
                                                                    copy_to_clipboard(context, copy_checksum.clone())
                                                                }
                                                            >
                                                                {move || tt(context, "SettingsBackups.copyChecksum")}
                                                            </button>
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                data-tone="danger"
                                                                disabled=move || {
                                                                    busy.get() || write_blocked.get() || only_one.get()
                                                                }
                                                                title=move || {
                                                                    if only_one.get() {
                                                                        tt(context, "SettingsBackups.errorLastBackup")
                                                                    } else {
                                                                        write_reason.get()
                                                                    }
                                                                }
                                                                on:click=move |_| {
                                                                    delete_name.set(remove_name.clone());
                                                                    delete_checksum.set(remove_checksum.clone());
                                                                    delete_open.set(true);
                                                                }
                                                            >
                                                                {move || tt(context, "Delete")}
                                                            </button>
                                                        </ActionMenu>
                                                    </td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </tbody>
                        </table>
                    </div>
                    <Show when=move || only_one.get()>
                        <p class="text-xs text-[var(--af-fg-muted)] mt-2">
                            {move || tt(context, "SettingsBackups.onlyBackupNote")}
                        </p>
                    </Show>
                </Show>
            </Section>

            <div role="region" aria-label=move || schedule_label.get()>
                <Section title=schedule_label>
                    <p class="text-sm text-[var(--af-fg-muted)] mb-3">
                        {move || tt(context, "SettingsBackups.scheduleIntro")}
                    </p>
                    <ResourceFeedback resource=schedule />
                    <Show when=move || schedule_known.get()>
                        <RadioOptions
                            label=schedule_label
                            choices=vec![
                                ("manual", "SettingsBackups.manual", "SettingsBackups.manualHint"),
                                ("smart", "SettingsBackups.smart", "SettingsBackups.smartHint"),
                            ]
                            selected=mode
                            on_select=change_schedule
                            disabled=Signal::derive(move || {
                                schedule_busy.get() || write_blocked.get()
                                    || schedule.error.with(Option::is_some)
                            })
                            title=write_reason
                        />
                        <div class="text-sm text-[var(--af-fg-muted)] space-y-1 mt-4" data-testid="backup-window">
                            {move || {
                                schedule
                                    .data
                                    .with(|data| window_lines(context, data))
                                    .into_iter()
                                    .map(|line| view! { <p class="break-words">{line}</p> })
                                    .collect_view()
                            }}
                            {move || {
                                let last = overview
                                    .data
                                    .with(|data| optional_time(context, &data["schedule"]["lastRunAt"]));
                                (!last.is_empty())
                                    .then(|| {
                                        view! {
                                            <p>
                                                {tt_with(
                                                    context,
                                                    "SettingsBackups.lastScheduledRun",
                                                    &[("time", &last)],
                                                )}
                                            </p>
                                        }
                                    })
                            }}
                        </div>
                    </Show>
                </Section>
            </div>

            <Section title=Signal::derive(move || tt(context, "SettingsBackups.restoreTitle"))>
                <h3 class="af-item-title mb-1">{move || tt(context, "SettingsBackups.stageTitle")}</h3>
                <p class="text-sm text-[var(--af-fg-muted)] mb-3">
                    {move || tt(context, "SettingsBackups.stageIntro")}
                </p>
                <label class="block text-sm space-y-2 min-w-0" title=move || write_reason.get()>
                    <span class="block text-xs text-[var(--af-fg-muted)]">
                        {move || tt(context, "Stage backup")}
                    </span>
                    <input
                        type="file"
                        accept=".sqlite"
                        class="block max-w-full text-sm text-[var(--af-fg-muted)]"
                        disabled=move || busy.get() || write_blocked.get()
                        on:change=move |event| {
                            let input = event_target::<web_sys::HtmlInputElement>(&event);
                            if let Some(file) = input.files().and_then(|files| files.get(0)) {
                                upload_name.set(file.name());
                                upload.set_value(Some(file));
                                upload_open.set(true);
                            }
                            input.set_value("");
                        }
                    />
                </label>
                <p class="text-xs text-[var(--af-fg-muted)] break-all">{move || upload_name.get()}</p>
                <Show when=move || { busy.get() && progress.get() > 0 }>
                    <progress max="100" value=move || progress.get() class="w-full mt-2" />
                    <p role="status" class="text-sm">
                        {move || {
                            tt_with(context, "Staging: {pct}%", &[("pct", &progress.get().to_string())])
                        }}
                    </p>
                </Show>

                <h3 class="af-item-title mt-6 mb-1">{move || tt(context, "SettingsBackups.hostTitle")}</h3>
                <p class="text-sm text-[var(--af-fg-muted)] mb-3">
                    {move || tt(context, "SettingsBackups.hostIntro")}
                </p>
                <ResourceFeedback resource=overview />
                <ol class="list-decimal ps-5 space-y-4" data-testid="backup-restore-steps">
                    {move || {
                        overview
                            .data
                            .with(|data| data["restore"]["steps"].as_array().cloned())
                            .unwrap_or_default()
                            .into_iter()
                            .map(|step| {
                                let id = text(&step, "id");
                                let fallback = text(&step, "description");
                                let command = text(&step, "command");
                                view! {
                                    <li>
                                        <CopyField
                                            label=move || match restore_step_key(&id) {
                                                Some(key) => tt(context, key),
                                                None => fallback.clone(),
                                            }
                                            value=Signal::stored(command)
                                        />
                                    </li>
                                }
                            })
                            .collect_view()
                    }}
                </ol>

                <h3 class="af-item-title mt-6 mb-1">
                    {move || tt(context, "SettingsBackups.retentionTitle")}
                </h3>
                <p class="text-sm text-[var(--af-fg-muted)] mb-3" data-testid="backup-retention">
                    {move || overview.data.with(|data| retention_text(context, data))}
                </p>
                <CopyField
                    label="SettingsBackups.directory"
                    value={Signal::<String>::derive(move || {
                        overview.data.with(|data| {
                            data["directory"].as_str().unwrap_or_default().to_string()
                        })
                    })}
                    testid="backup-directory"
                />
            </Section>
        </div>
        <Modal
            open=download_open
            title=Signal::derive(move || {
                let server = download_captured
                    .get()
                    .and_then(|c| c.server_name)
                    .or_else(|| context.active_server_name());
                crate::tabs::l10n::confirm_dialog_title(
                    context,
                    "Download verified backup",
                    server.as_deref(),
                )
            })
        >
            <p class="text-sm break-all mb-4">{move || selected.with(|v| text(v, "filename"))}</p>
            <form
                class="space-y-4"
                on:submit=move |event| {
                    event.prevent_default();
                    download();
                }
            >
                <Show
                    when=move || !context.is_remote()
                    fallback=move || {
                        view! {
                            <p
                                data-testid="remote-backup-stepup-note"
                                class="af-notice af-notice-info text-sm"
                            >
                                {move || {
                                    let server = context.active_server_name().unwrap_or_default();
                                    tt_with(
                                        context,
                                        "PeerSwitch.remoteBackupAuthorized",
                                        &[("server", &server)],
                                    )
                                }}
                            </p>
                        }
                    }
                >
                    <DraftInput
                        draft=password
                        field="password"
                        label="Current password"
                        kind="password"
                        required=true
                    />
                </Show>
                <button
                    type="submit"
                    class="af-btn-primary"
                    disabled=move || busy.get() || write_blocked.get()
                    title=move || write_reason.get()
                >
                    {move || tt(context, "Download archive")}
                </button>
            </form>
        </Modal>
        <ConfirmDialog
            open=delete_open
            title="SettingsBackups.deleteTitle"
            message=move || {
                let name = delete_name.get();
                tt_with(context, "SettingsBackups.deleteMessage", &[("name", &name)])
            }
            confirm_label="Delete"
            danger=true
            busy
            on_confirm=remove
        />
        <ConfirmDialog
            open=upload_open
            title="Stage and verify this backup?"
            message="Upload the selected backup in chunks and verify its integrity. This stages an archive and does not replace the live database."
            busy
            on_confirm=stage
        />
    }
}

#[cfg(test)]
mod tests;
