use super::*;
use crate::tabs::typed_feedback::is_decode_error;
use af_models::api_backups::{
    BackupDeleteResponse, BackupFile, BackupOverview, BackupRunResponse, BackupSchedule,
    BackupScheduleMode, BackupUploadResponse, RestoreStep, SetBackupScheduleRequest,
};
use af_web_core::api::api_url_for_server;
use af_web_ui::{ActionMenu, Icon, IconName};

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
) -> Result<BackupUploadResponse, String> {
    if !ok {
        return Err(backup_staging_error(context, status, body));
    }
    serde_json::from_str(body).map_err(|_| "Invalid staging response".to_string())
}

fn created_cell(
    context: crate::state::AppContext,
    row: &BackupFile,
    now_ms: f64,
) -> (String, String) {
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
        <div role="radiogroup" class="af-set-choices min-w-0" aria-label=move || label.get()>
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
                            class="af-option af-set-choice aria-disabled:cursor-not-allowed"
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
                            <span class="af-set-radio" aria-hidden="true"></span>
                            <span class="af-set-choice-body">
                                <span class="af-item-title af-set-choice-title" id=name_id>
                                    {move || tt(context, name)}
                                </span>
                                <span class="af-set-choice-desc" id=hint_id>
                                    {move || tt(context, hint)}
                                </span>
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
    let backups = use_api_typed_when::<Option<Vec<BackupFile>>>(
        can_read_settings,
        Signal::stored("/api/v1/admin/backup/list".to_string()),
    );
    let overview = use_api_typed_when::<Option<BackupOverview>>(
        can_read_settings,
        Signal::stored("/api/v1/admin/backup/overview".to_string()),
    );
    let schedule = use_api_typed_when::<Option<BackupSchedule>>(
        can_read_settings,
        Signal::stored("/api/v1/admin/ai/backup/optimal-window".to_string()),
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
        let current = schedule.data.with(|data| {
            (
                schedule_mode(data).to_string(),
                next_backup_at(data).unwrap_or_default().to_string(),
            )
        });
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
            let request = json_body(&SetBackupScheduleRequest {
                mode: BackupScheduleMode::from(mode),
            });
            let result = ApiClient
                .post_typed::<BackupSchedule>("/api/v1/admin/ai/backup/schedule", Some(&request))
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
                    schedule
                        .data
                        .update(|current| apply_schedule_receipt(current, receipt));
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
    let download_name = RwSignal::new(String::new());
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
        download_name.set(String::new());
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
            match ApiClient
                .post_typed::<BackupRunResponse>("/api/v1/admin/backup/run", None)
                .await
            {
                Ok(run) => {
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
                    let message = if run.message.is_empty() {
                        "Snapshot created"
                    } else {
                        &run.message
                    };
                    context.toast(tt(context, message), false);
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
                        // The archive exists even when its answer cannot be read.
                        if is_decode_error(&error) {
                            refresh_inventory();
                        }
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
            let result = ApiClient
                .delete_typed::<BackupDeleteResponse>(&path, None)
                .await;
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
        let sent = draft_value(password);
        let filename = download_name.get_untracked();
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
                    let staged = parse_backup_staging_response(context, ok, status, &body)?;
                    if index + 1 == chunks && !staged.complete {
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
    let rows = Memo::new(move |_| newest_first(backups.data.get().unwrap_or_default()));
    let only_one = Signal::derive(move || rows.with(|rows| rows.len() <= 1));
    let mode = Signal::derive(move || schedule.data.with(|data| schedule_mode(data).to_string()));
    let schedule_known = Memo::new(move |_| matches!(mode.get().as_str(), "manual" | "smart"));
    let schedule_label = Signal::derive(move || tt(context, "SettingsBackups.scheduleTitle"));
    view! {
        // Without the settings grant nothing here is known, so nothing is claimed:
        // the pane keeps its head and the one permission callout.
        <Show when=move || can_read_settings.get()>
        <div class="af-set-stack min-w-0">
            <div class="af-v2-panel af-set-backup-summary" data-testid="backup-summary">
                <dl class="af-set-facts">
                    <div>
                        <dt>{move || tt(context, "SettingsBackups.lastBackup")}</dt>
                        <dd>
                            <span>
                                {move || {
                                    overview
                                        .data
                                        .with(|data| last_backup_value(context, data, clock.get()))
                                }}
                            </span>
                            {move || {
                                let hint = overview
                                    .data
                                    .with(|data| optional_time(context, latest_backup_time(data)));
                                (!hint.is_empty()).then(|| view! { <small>{hint}</small> })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "SettingsBackups.kept")}</dt>
                        <dd class="tabular-nums">
                            <span>
                                {move || overview.data.with(|data| kept_value(context, data))}
                            </span>
                            {move || {
                                let hint = overview.data.with(|data| skipped_hint(context, data));
                                (!hint.is_empty()).then(|| {
                                    view! {
                                        <small class="af-set-fact-chip">
                                            <span
                                                class="af-v2-chip af-v2-chip--sm"
                                                data-tone="bad"
                                            >
                                                {hint}
                                            </span>
                                        </small>
                                    }
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "SettingsBackups.totalSize")}</dt>
                        <dd class="tabular-nums">
                            {move || overview.data.with(|data| total_size_value(context, data))}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "SettingsBackups.nextRun")}</dt>
                        <dd>
                            <span>
                                {move || {
                                    schedule
                                        .data
                                        .with(|data| next_run_value(context, data, clock.get()))
                                }}
                            </span>
                            {move || {
                                let hint = schedule.data.with(|data| next_run_hint(context, data));
                                (!hint.is_empty()).then(|| view! { <small>{hint}</small> })
                            }}
                        </dd>
                    </div>
                </dl>
            </div>

            <SettingsGroup
                class="af-set-backup-list"
                title="SettingsBackups.listTitle"
                description_view=ViewFn::from(move || {
                    view! { {move || overview.data.with(|data| retention_text(context, data))} }
                })
                description_testid="backup-retention"
                panel=false
                tools=move || {
                    view! {
                        <button
                            type="button"
                            class="af-btn af-v2-btn--sm af-set-backup-refresh"
                            data-variant="ghost"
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
                            <Icon name=IconName::RefreshCw class="af-set-btn-icon" />
                            <span class="af-set-backup-refresh-name">
                                {move || tt(context, "Common.refresh")}
                            </span>
                        </button>
                        <label
                            class="af-btn af-v2-btn--sm af-set-file-trigger"
                            title=move || write_reason.get()
                        >
                            <Icon name=IconName::Upload class="af-set-btn-icon" />
                            <span>{move || tt(context, "Stage backup")}</span>
                            <input
                                type="file"
                                accept=".sqlite"
                                class="sr-only"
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
                        <button
                            type="button"
                            class="af-btn-primary af-v2-btn-primary--sm"
                            disabled=move || busy.get() || write_blocked.get()
                            title=move || write_reason.get()
                            on:click=move |_| create()
                        >
                            <Icon name=IconName::Plus class="af-set-btn-icon" />
                            <span>{move || tt(context, "SettingsBackups.runNow")}</span>
                        </button>
                    }
                }
            >
                    <Show when=move || {
                        !upload_name.with(String::is_empty) || (busy.get() && progress.get() > 0)
                    }>
                        <div class="af-v2-panel af-v2-panel--pad af-set-upload-bar">
                            <Show when=move || !upload_name.with(String::is_empty)>
                                <p class="af-set-upload-name af-set-wrap">
                                    {move || upload_name.with(|name| wrapped_value(name))}
                                </p>
                            </Show>
                            <Show when=move || { busy.get() && progress.get() > 0 }>
                                <progress
                                    max="100"
                                    value=move || progress.get()
                                    class="af-set-upload-progress"
                                />
                                <p role="status" class="af-set-upload-status">
                                    {move || {
                                        tt_with(
                                            context,
                                            "Staging: {pct}%",
                                            &[("pct", &progress.get().to_string())],
                                        )
                                    }}
                                </p>
                            </Show>
                        </div>
                    </Show>
                    <ResourceFeedback resource=backups />
                    <Show when=move || { overview.data.with(skipped_count) > 0 }>
                        <SettingsCallout tone="bad" class="af-notice af-notice-danger">
                            {move || {
                                let count = overview.data.with(skipped_count).to_string();
                                tt_with(
                                    context,
                                    "SettingsBackups.skippedNotice",
                                    &[("count", &count)],
                                )
                            }}
                        </SettingsCallout>
                    </Show>
                    <Show when=move || {
                        backups.data.with(Option::is_some) && rows.with(Vec::is_empty)
                    }>
                        <div class="af-v2-panel af-set-empty-panel">
                            <SettingsEmpty
                                title="SettingsBackups.emptyTitle"
                                description="SettingsBackups.emptyDescription"
                            />
                        </div>
                    </Show>
                    <Show when=move || rows.with(|rows| !rows.is_empty())>
                        <div class="af-v2-panel af-set-table-wrap af-v2-scroll">
                            // Explicit roles: narrow panes lay each row out as a block,
                            // which would otherwise drop the table semantics.
                            <table
                                role="table"
                                class="af-v2-table af-set-backups-table"
                                aria-label=move || tt(context, "SettingsBackups.tableLabel")
                            >
                                <thead role="rowgroup">
                                    <tr role="row">
                                        <th role="columnheader" scope="col">
                                            {move || tt(context, "SettingsBackups.created")}
                                        </th>
                                        <th role="columnheader" scope="col" class="af-v2-table-num">
                                            {move || tt(context, "SettingsBackups.size")}
                                        </th>
                                        <th role="columnheader" scope="col">
                                            {move || tt(context, "SettingsBackups.appVersion")}
                                        </th>
                                        <th role="columnheader" scope="col">
                                            {move || tt(context, "SettingsBackups.checksum")}
                                        </th>
                                        <th role="columnheader" scope="col">
                                            {move || tt(context, "SettingsBackups.status")}
                                        </th>
                                        <th role="columnheader" scope="col" class="af-v2-table-num">
                                            <span class="sr-only">{move || tt(context, "Actions")}</span>
                                        </th>
                                    </tr>
                                </thead>
                                <tbody role="rowgroup">
                                    {move || {
                                        rows.get()
                                            .into_iter()
                                            .map(|row| {
                                                let first_line = row.clone();
                                                let second_line = row.clone();
                                                let BackupFile {
                                                    filename, size, checksum, app_version, verified, ..
                                                } = row;
                                                let size = size as f64;
                                                let version = app_version.unwrap_or_default();
                                                let shown_checksum = short_checksum(&checksum);
                                                let copy_checksum = checksum.clone();
                                                let download_file = filename.clone();
                                                let download_label = filename.clone();
                                                let menu_name = filename.clone();
                                                let remove_name = filename.clone();
                                                let remove_checksum = checksum.clone();
                                                view! {
                                                    <tr role="row">
                                                        <td role="cell" class="af-set-backup-created">
                                                            <p class="af-set-backup-when">
                                                                <span class="af-set-backup-primary">
                                                                    {move || {
                                                                        created_cell(context, &first_line, clock.get()).0
                                                                    }}
                                                                </span>
                                                                " "
                                                                <span class="af-set-backup-meta">
                                                                    {move || {
                                                                        created_cell(context, &second_line, clock.get()).1
                                                                    }}
                                                                </span>
                                                            </p>
                                                            <p
                                                                class="af-set-backup-file"
                                                                title=filename.clone()
                                                            >
                                                                {wrapped_value(&filename)}
                                                            </p>
                                                        </td>
                                                        <td
                                                            role="cell"
                                                            class="af-v2-table-num af-set-backup-size"
                                                            data-label=move || tt(context, "Size")
                                                        >
                                                            {move || crate::tabs::l10n::fmt_bytes(context, size)}
                                                        </td>
                                                        <td
                                                            role="cell"
                                                            class="af-set-backup-mono"
                                                            data-label=move || {
                                                                tt(context, "SettingsBackups.appVersion")
                                                            }
                                                        >
                                                            {crate::tabs::l10n::fmt_or_dash(&version)}
                                                        </td>
                                                        <td
                                                            role="cell"
                                                            class="af-set-backup-mono"
                                                            title=checksum
                                                            data-label=move || {
                                                                tt(context, "SettingsBackups.checksum")
                                                            }
                                                        >
                                                            <span class="af-set-backup-checksum">
                                                                {crate::tabs::l10n::fmt_or_dash(&shown_checksum)}
                                                            </span>
                                                        </td>
                                                        <td
                                                            role="cell"
                                                            class="af-set-backup-status"
                                                            data-label=move || tt(context, "Status")
                                                        >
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
                                                        <td role="cell" class="af-v2-table-num af-set-backup-actions">
                                                            <div class="af-set-row-actions">
                                                                <button
                                                                    type="button"
                                                                    class="af-btn af-v2-btn--sm"
                                                                    data-variant="ghost"
                                                                    disabled=move || write_blocked.get()
                                                                    title=move || write_reason.get()
                                                                    aria-label=move || {
                                                                        tt_with(
                                                                            context,
                                                                            "SettingsBackups.downloadNamed",
                                                                            &[("name", &download_label)],
                                                                        )
                                                                    }
                                                                    on:click=move |_| {
                                                                        if write_blocked.get_untracked() {
                                                                            return;
                                                                        }
                                                                        download_name.set(download_file.clone());
                                                                        download_open.set(true);
                                                                    }
                                                                >
                                                                    <Icon name=IconName::Download class="af-set-btn-icon" />
                                                                    <span>{move || tt(context, "Common.download")}</span>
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
                                                                            copy_to_clipboard(
                                                                                context,
                                                                                copy_checksum.clone(),
                                                                            )
                                                                        }
                                                                    >
                                                                        <Icon name=IconName::Copy class="af-set-btn-icon" />
                                                                        <span>
                                                                            {move || tt(context, "SettingsBackups.copyChecksum")}
                                                                        </span>
                                                                    </button>
                                                                    <button
                                                                        type="button"
                                                                        class="af-btn"
                                                                        data-tone="danger"
                                                                        disabled=move || {
                                                                            busy.get()
                                                                                || write_blocked.get()
                                                                                || only_one.get()
                                                                        }
                                                                        title=move || {
                                                                            if only_one.get() {
                                                                                tt(
                                                                                    context,
                                                                                    "SettingsBackups.errorLastBackup",
                                                                                )
                                                                            } else {
                                                                                write_reason.get()
                                                                            }
                                                                        }
                                                                        on:click=move |_| {
                                                                            delete_name.set(remove_name.clone());
                                                                            delete_checksum
                                                                                .set(remove_checksum.clone());
                                                                            delete_open.set(true);
                                                                        }
                                                                    >
                                                                        <Icon name=IconName::Trash class="af-set-btn-icon" />
                                                                        <span>{move || tt(context, "Delete")}</span>
                                                                    </button>
                                                                </ActionMenu>
                                                            </div>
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
                            <p class="af-set-note">
                                <Icon name=IconName::Info class="af-set-note-icon" />
                                <span>{move || tt(context, "SettingsBackups.onlyBackupNote")}</span>
                            </p>
                        </Show>
                    </Show>
                    <p class="af-set-note">
                        <Icon name=IconName::Info class="af-set-note-icon" />
                        <span>{move || tt(context, "SettingsBackups.stageIntro")}</span>
                    </p>
            </SettingsGroup>

            <div role="region" aria-label=move || schedule_label.get()>
                <SettingsGroup
                    title="SettingsBackups.scheduleTitle"
                    description="SettingsBackups.scheduleIntro"
                    panel=false
                >
                    <ResourceFeedback resource=schedule />
                    <Show when=move || schedule_known.get()>
                        <div class="af-v2-panel af-set-list">
                            <RadioOptions
                                label=schedule_label
                                choices=vec![
                                    (
                                        "manual",
                                        "SettingsBackups.manual",
                                        "SettingsBackups.manualHint",
                                    ),
                                    (
                                        "smart",
                                        "SettingsBackups.smart",
                                        "SettingsBackups.smartHint",
                                    ),
                                ]
                                selected=mode
                                on_select=change_schedule
                                disabled=Signal::derive(move || {
                                    schedule_busy.get() || write_blocked.get()
                                        || schedule.error.with(Option::is_some)
                                })
                                title=write_reason
                            />
                            {move || {
                                let mut facts = schedule
                                    .data
                                    .with(|data| window_facts(context, data));
                                let reason = schedule
                                    .data
                                    .with(|data| window_reason(context, data));
                                let last = overview
                                    .data
                                    .with(|data| {
                                        let schedule = data.as_ref().and_then(|data| data.schedule.as_ref());
                                        optional_time(
                                            context,
                                            schedule.and_then(|schedule| schedule.last_run_at.as_deref()),
                                        )
                                    });
                                if !last.is_empty() {
                                    facts
                                        .push(
                                            fact(
                                                context,
                                                "SettingsBackups.lastScheduledRun",
                                                "time",
                                                &last,
                                            ),
                                        );
                                }
                                (!facts.is_empty() || reason.is_some())
                                    .then(|| {
                                        view! {
                                            <div
                                                class="af-set-backup-window"
                                                data-testid="backup-window"
                                            >
                                                <dl class="af-set-backup-window-facts">
                                                    {facts
                                                        .into_iter()
                                                        .map(|fact| {
                                                            view! {
                                                                <div>
                                                                    <dt>
                                                                        {fact.label}
                                                                        <span class="sr-only">{fact.separator}</span>
                                                                    </dt>
                                                                    <dd>{fact.value}</dd>
                                                                </div>
                                                            }
                                                        })
                                                        .collect_view()}
                                                </dl>
                                                {reason
                                                    .map(|reason| {
                                                        view! {
                                                            <p class="af-set-backup-window-reason">{reason}</p>
                                                        }
                                                    })}
                                            </div>
                                        }
                                    })
                            }}
                        </div>
                    </Show>
                </SettingsGroup>
            </div>

            <SettingsGroup
                title="SettingsBackups.restoreTitle"
                description="SettingsBackups.hostIntro"
                panel=false
            >
                <ResourceFeedback resource=overview />
                <div class="af-v2-panel af-set-list">
                    <div class="af-set-row af-set-row--wide">
                        <div class="af-set-row-text">
                            <div class="af-set-row-title">
                                {move || tt(context, "SettingsBackups.hostTitle")}
                            </div>
                        </div>
                        <ol
                            class="af-set-steps"
                            data-testid="backup-restore-steps"
                        >
                            {move || {
                                overview
                                    .data
                                    .with(|data| data.as_ref().map(|data| data.restore.steps.clone()))
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|step| {
                                        let RestoreStep { id, description: fallback, command } = step;
                                        let badge = match id.as_str() {
                                            "preflight" => {
                                                Some(("SettingsBackups.badgeDryRun", None))
                                            }
                                            "restore" => Some((
                                                "SettingsBackups.badgeAppliesChanges",
                                                Some("warn"),
                                            )),
                                            _ => None,
                                        };
                                        let step_key = restore_step_key(&id);
                                        let raw_label = step_key.is_none();
                                        let label = move || match step_key {
                                            Some(key) => key.to_string(),
                                            None => fallback.clone(),
                                        };
                                        view! {
                                            <li data-step=id>
                                                <div class="af-set-step-body">
                                                    <CopyField
                                                        label
                                                        raw_label=raw_label
                                                        badge=badge
                                                        value=Signal::stored(command)
                                                    />
                                                </div>
                                            </li>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </ol>
                    </div>
                    <div class="af-set-row af-set-row--wide af-set-idp-row">
                        <CopyField
                            label="SettingsBackups.directory"
                            value={Signal::<String>::derive(move || {
                                overview
                                    .data
                                    .with(|data| data.as_ref().and_then(|data| data.directory.clone()))
                                    .unwrap_or_default()
                            })}
                            testid="backup-directory"
                        />
                    </div>
                </div>
            </SettingsGroup>
        </div>
        </Show>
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
            <div class="af-set-modal-file">
                <CopyField
                    label="File"
                    value=download_name
                    testid="backup-download-file"
                />
            </div>
            <form
                class="af-set-modal-form"
                on:submit=move |event| {
                    event.prevent_default();
                    download();
                }
            >
                <Show
                    when=move || !context.is_remote()
                    fallback=move || {
                        view! {
                            <SettingsCallout
                                role=""
                                testid="remote-backup-stepup-note"
                                class="af-notice af-notice-info"
                            >
                                {move || {
                                    let server = context.active_server_name().unwrap_or_default();
                                    tt_with(
                                        context,
                                        "PeerSwitch.remoteBackupAuthorized",
                                        &[("server", &server)],
                                    )
                                }}
                            </SettingsCallout>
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
                <div class="af-actions af-actions-end af-set-modal-foot">
                    {
                        let download_ready = Signal::derive(move || {
                            !write_blocked.get()
                                && (context.is_remote()
                                    || !text(&draft_value(password), "password").is_empty())
                        });
                        view! {
                            <button
                                type="submit"
                                class=move || {
                                    if download_ready.get() {
                                        "af-btn-primary"
                                    } else {
                                        "af-btn"
                                    }
                                }
                                disabled=move || busy.get() || !download_ready.get()
                                title=move || write_reason.get()
                            >
                                {move || tt(context, "Download archive")}
                            </button>
                        }
                    }
                </div>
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
