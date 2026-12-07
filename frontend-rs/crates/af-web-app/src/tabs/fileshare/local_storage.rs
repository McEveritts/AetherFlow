//! Host directory navigation, file listing, and cancellable upload UI.
use super::directory_picker::DirectoryPicker;
use super::paths::*;
use super::storage::host_storage;
use super::types::*;
use super::upload::{browser_error, stream_upload, upload_id, MAX_UPLOAD_BYTES};
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with, ActionMenu, ConfirmDialog, EmptyState};
use crate::tabs::mcbrowser::fx_icons::{
    file_icon_for, is_shown_extension, split_display_name, FxIcon, FxIconName,
};
use crate::tabs::settings::{bytes, ResourceFeedback};
use af_web_core::api::{api_url, ApiClient};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;

fn fileshare_download_url_encoded(encoded_name: &str, encoded_path: &str) -> String {
    api_url(&format!(
        "/api/v1/auth/fileshare/download/{encoded_name}?path={encoded_path}"
    ))
}

/// Binds each number to the word after it with a no-break space ("50 MiB", "5 Mio"), so a
/// wrapped limits line never leaves the unit on its own line. Other spaces stay breakable.
fn keep_units_together(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let binds = ch == ' '
            && previous.is_some_and(|prev: char| prev.is_ascii_digit())
            && chars.peek().is_some_and(|next| !next.is_whitespace());
        out.push(if binds { '\u{a0}' } else { ch });
        previous = Some(ch);
    }
    out
}

/// Split a File Share entry's name and API extension into `(stem, ext, type_column)` using the
/// same real-extension guard as McBrowser so prose tails and long build IDs are neither dimmed as
/// extensions nor shown as oversized uppercase types.
fn display_file_parts(name: &str, api_extension: &str, is_dir: bool) -> (String, String, String) {
    if is_dir {
        return (name.to_owned(), String::new(), String::new());
    }
    let (s, e) = split_display_name(name);
    let api_trimmed = api_extension.trim_start_matches('.');
    let ext_upper = if is_shown_extension(api_trimmed) {
        api_trimmed.to_ascii_uppercase()
    } else if !e.is_empty() {
        e.rsplit('.').next().unwrap_or("").to_ascii_uppercase()
    } else {
        String::new()
    };
    (s.to_owned(), e.to_owned(), ext_upper)
}

#[derive(Clone)]
struct DeleteTarget {
    directory: String,
    name: String,
    is_dir: bool,
}

#[component]
pub(super) fn LocalStorage() -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let current_path = RwSignal::new("/".to_owned());
    let manual_path = RwSignal::new("/".to_owned());
    let picker_open = RwSignal::new(false);
    let details_open = RwSignal::new(false);
    let listing = use_api_when(
        can_read_files,
        Signal::derive(move || {
            format!(
                "/api/v1/auth/fileshare?path={}",
                encode(&current_path.get())
            )
        }),
    );
    let files = Memo::new(move |_| parse_files(&listing.data.get()));
    let rows = Signal::derive(move || {
        if !can_read_files.get() || listing.loading.get() || listing.error.get().is_some() {
            Vec::new()
        } else {
            files.get().unwrap_or_default()
        }
    });
    let observed_bytes = Signal::derive(move || {
        rows.with(|rows| {
            rows.iter()
                .filter(|file| !file.is_dir)
                .map(|file| file.size)
                .fold(0u64, u64::saturating_add)
        })
    });
    let storage = Memo::new(move |_| host_storage(&context.metrics.get(), observed_bytes.get()));
    let used = Signal::derive(move || storage.get().used_bytes);
    let used_pct = Signal::derive(move || storage.get().percent().unwrap_or_default());
    let dragging = RwSignal::new(false);
    let uploading = RwSignal::new(false);
    let uploading_name = RwSignal::new(String::new());
    let progress = RwSignal::new(0u32);
    let controller = StoredValue::new_local(None::<web_sys::AbortController>);
    let upload_epoch = StoredValue::new((
        context.session_epoch.get_untracked(),
        context.server_epoch.get_untracked(),
        context.area_revocation_epoch_untracked(PeerArea::Files),
    ));
    let input = NodeRef::<leptos::html::Input>::new();
    let delete_open = RwSignal::new(false);
    let deleting = RwSignal::new(false);
    let upload_ticket = RwSignal::new(0u64);
    let delete_ticket = RwSignal::new(0u64);
    let delete_target = RwSignal::new(None::<DeleteTarget>);
    let directory_input = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        let next = (
            context.session_epoch.get(),
            context.server_epoch.get(),
            context.area_revocation_epoch(PeerArea::Files),
        );
        let can_read = can_read_files.get();
        let can_write = context.can_write_area(PeerArea::Files);
        if upload_epoch.get_value() != next || !can_read || !can_write {
            controller.update_value(|controller| {
                if let Some(controller) = controller.take() {
                    controller.abort();
                }
            });
            upload_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            delete_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            uploading.set(false);
            uploading_name.set(String::new());
            deleting.set(false);
            progress.set(0);
            delete_open.set(false);
            delete_target.set(None);
            if upload_epoch.get_value() != next || !can_read {
                current_path.set("/".to_owned());
                picker_open.set(false);
            }
            upload_epoch.set_value(next);
        }
    });
    Effect::new(move |_| manual_path.set(current_path.get()));
    on_cleanup(move || {
        controller.update_value(|controller| {
            if let Some(controller) = controller.take() {
                controller.abort();
            }
        })
    });
    let upload = Callback::new(move |file: web_sys::File| {
        if !context.is_admin() || !context.can_write_area_untracked(PeerArea::Files) {
            context.toast(
                context
                    .area_block_reason(PeerArea::Files, true)
                    .unwrap_or_else(|| tt(context, "Admin role required for host writes")),
                true,
            );
            return;
        }
        if uploading.get_untracked() {
            return;
        }
        if file.size() > MAX_UPLOAD_BYTES as f64 {
            context.toast(tt(context, "File exceeds the 50 MiB upload limit."), true);
            return;
        }
        let id = match upload_id() {
            Ok(id) => id,
            Err(error) => {
                context.toast(tt(context, &error), true);
                return;
            }
        };
        let abort = match web_sys::AbortController::new() {
            Ok(controller) => controller,
            Err(error) => {
                context.toast(tt(context, &browser_error(error)), true);
                return;
            }
        };
        let signal = abort.signal();
        controller.set_value(Some(abort));
        upload_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = upload_ticket.get_untracked();
        uploading_name.set(file.name());
        uploading.set(true);
        progress.set(0);
        let path = current_path.get_untracked();
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(uploading, upload_ticket, ticket);
        spawn_local(async move {
            let result = stream_upload(context, &file, &path, &id, &signal, progress).await;
            if uploading.try_get_untracked().is_none()
                || upload_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_write_area_untracked(PeerArea::Files)
            {
                return;
            }
            busy_guard.release();
            uploading_name.set(String::new());
            controller.set_value(None);
            if signal.aborted() {
                context.toast(tt(context, "Upload cancelled."), false);
            } else {
                match result {
                    Ok(()) => {
                        context.toast(
                            tt_with(
                                context,
                                "Uploaded {name} successfully",
                                &[("name", &(file.name()).to_string())],
                            ),
                            false,
                        );
                        if context.can_read_area_untracked(PeerArea::Files) {
                            listing.refresh();
                        }
                    }
                    Err(error) => context.toast(tt(context, &error), true),
                }
            }
            progress.set(0);
        });
    });
    let remove = Callback::new(move |()| {
        if !context.is_admin()
            || !context.can_write_area_untracked(PeerArea::Files)
            || deleting.get_untracked()
        {
            return;
        }
        let Some(DeleteTarget {
            directory: path,
            name,
            ..
        }) = delete_target.get_untracked()
        else {
            return;
        };
        delete_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = delete_ticket.get_untracked();
        deleting.set(true);
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(deleting, delete_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .delete(
                    &format!(
                        "/api/v1/admin/fileshare/{}?path={}",
                        encode(&name),
                        encode(&path)
                    ),
                    None,
                )
                .await;
            if deleting.try_get_untracked().is_none()
                || delete_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_write_area_untracked(PeerArea::Files)
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    if delete_open.get_untracked() {
                        delete_open.set(false);
                        // The row and its menu disappear after a successful deletion.
                        request_animation_frame(move || {
                            if let Some(input) = directory_input.try_get_untracked().flatten() {
                                let _ = input.focus();
                            }
                        });
                    }
                    context.toast(
                        tt_with(context, "Deleted {name}", &[("name", &(name).to_string())]),
                        false,
                    );
                    if context.can_read_area_untracked(PeerArea::Files) {
                        listing.refresh();
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
        });
    });
    let enter =
        Callback::new(
            move |name: String| match child_path(&current_path.get_untracked(), &name) {
                Ok(path) => current_path.set(path),
                Err(error) => context.toast(tt(context, &error), true),
            },
        );
    // Counts are only meaningful once a listing succeeded; while loading, after an error and
    // without read access the footer shows "—" instead of "0 items · 0 folders · 0 files".
    let listed = Signal::derive(move || {
        can_read_files.get()
            && !listing.loading.get()
            && listing.error.get().is_none()
            && files.with(Result::is_ok)
    });
    let count_summary = Memo::new(move |_| {
        rows.with(|rows| {
            let total = rows.len();
            let dirs = rows.iter().filter(|file| file.is_dir).count();
            let file_count = total.saturating_sub(dirs);
            let total_label = tt_with(
                context,
                if total == 1 {
                    "{count} item"
                } else {
                    "{count} items"
                },
                &[("count", &total.to_string())],
            );
            let dirs_label = tt_with(
                context,
                if dirs == 1 {
                    "{count} folder"
                } else {
                    "{count} folders"
                },
                &[("count", &dirs.to_string())],
            );
            let files_label = tt_with(
                context,
                if file_count == 1 {
                    "{count} file"
                } else {
                    "{count} files"
                },
                &[("count", &file_count.to_string())],
            );
            (total_label, dirs_label, files_label)
        })
    });
    view! {
        <div class="af-fs-stack">
            <Show when=move || !can_read_files.get()>
                <div role="status" class="af-fx-callout" data-tone="warn">
                    <Icon name=IconName::Lock />
                    <span class="af-fx-callout-body">
                        {move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
            </Show>
            <Show when=move || !context.is_admin()>
                <div role="status" class="af-fx-callout" data-tone="warn">
                    <Icon name=IconName::Lock />
                    <span class="af-fx-callout-title">
                        {move || tt(context, "Admin role required for host writes")}
                    </span>
                    <span class="af-fx-callout-body">
                        {move || tt(context, "Browsing and downloads remain available.")}
                    </span>
                </div>
            </Show>
            <input
                node_ref=input
                type="file"
                class="hidden"
                aria-label=move || tt(context, "Select file to upload")
                disabled=move || !context.is_admin() || uploading.get()
                on:change=move |event| {
                    let element = event_target::<web_sys::HtmlInputElement>(&event);
                    if let Some(file) = element.files().and_then(|files| files.item(0)) {
                        upload.run(file);
                    }
                    element.set_value("");
                }
            />
            <div
                class="af-v2-panel af-fx-panel af-fs-panel"
                data-dragging=move || dragging.get().then_some("true")
                on:dragover=move |event| {
                    event.prevent_default();
                    dragging.set(true);
                }
                on:dragleave=move |_| dragging.set(false)
                on:drop=move |event| {
                    event.prevent_default();
                    dragging.set(false);
                    if let Some(file) = event
                        .data_transfer()
                        .and_then(|data| data.files())
                        .and_then(|files| files.item(0))
                    {
                        upload.run(file);
                    }
                }
            >
                <div class="af-fx-bar">
                    <form
                        class="af-fs-pathform"
                        on:submit=move |event| {
                            event.prevent_default();
                            match absolute_path(&manual_path.get_untracked()) {
                                Ok(path) => current_path.set(path),
                                Err(error) => context.toast(tt(context, &error), true),
                            }
                        }
                    >
                        <label class="af-v2-input-wrap af-fs-pathwrap">
                            <Icon name=IconName::HardDrive />
                            <span class="af-fx-sr">{move || tt(context, "Current directory")}</span>
                            <input
                                node_ref=directory_input
                                class="af-fx-mono"
                                prop:value=move || manual_path.get()
                                on:input=move |event| manual_path.set(event_target_value(&event))
                            />
                        </label>
                        <button type="submit" class="af-v2-btn">
                            {move || tt(context, "Go")}
                        </button>
                    </form>
                    <div class="af-fx-tools af-fs-tools">
                        <button
                            type="button"
                            class="af-v2-icon-btn"
                            aria-label=move || tt(context, "Up")
                            title=move || tt(context, "Up")
                            disabled=move || current_path.get() == "/"
                            on:click=move |_| {
                                current_path.set(parent_path(&current_path.get_untracked()))
                            }
                        >
                            <FxIcon name=FxIconName::CornerUpLeft />
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn af-fs-browse-btn"
                            data-variant="ghost"
                            aria-expanded=move || picker_open.get().to_string()
                            disabled=move || !can_read_files.get()
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Files, false)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if can_read_files.get_untracked() {
                                    picker_open.update(|open| *open = !*open);
                                }
                            }
                        >
                            <FxIcon name=FxIconName::FolderTree />
                            <span class="af-fs-btn-lbl">
                                {move || tt(context, "Browse Directories")}
                            </span>
                        </button>
                        <button
                            type="button"
                            class="af-v2-icon-btn"
                            aria-label=move || tt(context, "Refresh Directory")
                            disabled=move || !can_read_files.get()
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Files, false)
                                    .unwrap_or_else(|| tt(context, "Refresh Directory"))
                            }
                            on:click=move |_| {
                                if can_read_files.get_untracked() {
                                    listing.refresh();
                                }
                            }
                        >
                            <Icon name=IconName::RefreshCw />
                        </button>
                        <span class="af-fx-vsep" aria-hidden="true"></span>
                        <button
                            type="button"
                            class="af-v2-btn-primary af-fs-upload-btn"
                            disabled=move || {
                                !context.is_admin()
                                    || uploading.get()
                                    || !context.can_write_area(PeerArea::Files)
                            }
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Files, true)
                                    .or_else(|| {
                                        (!context.is_admin())
                                            .then(|| tt(context, "Admin role required for host writes"))
                                    })
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if let Some(input) = input.get() {
                                    input.click();
                                }
                            }
                        >
                            <FxIcon name=FxIconName::Upload />
                            <span class="af-fs-btn-lbl">
                                {move || tt(context, "Upload File")}
                            </span>
                        </button>
                    </div>
                </div>
                <Show when=move || picker_open.get() && can_read_files.get()>
                    <div class="af-fx-strip af-fs-browse">
                        <div class="af-fs-quick">
                            <span class="af-fs-strip-label">{move || tt(context, "Jump to")}</span>
                            {["/", "/mnt", "/srv", "/var/backups", "/home"]
                                .into_iter()
                                .map(|path| {
                                    view! {
                                        <button
                                            type="button"
                                            class="af-v2-btn af-v2-btn--sm af-fx-mono"
                                            data-variant="ghost"
                                            on:click=move |_| current_path.set(path.into())
                                        >
                                            {path}
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                        <span class="af-fs-strip-label">
                            {move || {
                                tt_with(
                                    context,
                                    "Folders in {path}",
                                    &[("path", &current_path.get())],
                                )
                            }}
                        </span>
                        <DirectoryPicker current_path />
                    </div>
                </Show>
                <Show when=move || uploading.get()>
                    <div class="af-fs-upstrip">
                        <FxIcon name=FxIconName::Upload />
                        <span class="af-fs-upstrip-name">
                            {move || tt(context, "Uploading")}
                            " "
                            <b>{move || uploading_name.get()}</b>
                        </span>
                        <progress
                            class="af-fx-meter"
                            max="100"
                            aria-label=move || tt(context, "Upload progress")
                            value=move || progress.get()
                        ></progress>
                        <span class="af-fx-num">
                            {move || format!("{}%", progress.get())}
                        </span>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
                            on:click=move |_| {
                                controller.with_value(|controller| {
                                    if let Some(controller) = controller {
                                        controller.abort();
                                    }
                                })
                            }
                        >
                            {move || tt(context, "Cancel upload")}
                        </button>
                    </div>
                </Show>
                <Show when=move || {
                    (listing.loading.get() && listing.data.with(serde_json::Value::is_null))
                        || listing.error.get().is_some()
                }>
                    <div class="af-fs-feedback">
                        <ResourceFeedback resource=listing />
                    </div>
                </Show>
                {move || {
                    files.get().err().map(|error| {
                        view! {
                            <div class="af-fs-feedback">
                                <div role="alert" class="af-fx-callout" data-tone="bad">
                                    <Icon name=IconName::CircleAlert />
                                    <span class="af-fx-callout-body">
                                        {move || tt(context, &error)}
                                    </span>
                                </div>
                            </div>
                        }
                    })
                }}
                <Show when=move || rows.with(|rows| !rows.is_empty())>
                    <div class="af-fx-scroll">
                        <table class="af-fx-table af-fs-table">
                            <caption class="af-fx-sr">
                                {move || tt(context, "Files and directories in the current path")}
                            </caption>
                            <colgroup>
                                <col />
                                <col class="c-type" />
                                <col class="c-size" />
                                <col class="c-mod" />
                                <col class="c-act" />
                            </colgroup>
                            <thead>
                                <tr>
                                    // The server lists folders first, then names A→Z.
                                    <th scope="col" class="c-name" aria-sort="ascending">
                                        <span class="af-fs-sort">
                                            {move || tt(context, "Name")}
                                            <Icon name=IconName::ArrowUp />
                                        </span>
                                    </th>
                                    <th scope="col" class="c-type">{move || tt(context, "Type")}</th>
                                    <th scope="col" class="c-size">{move || tt(context, "Size")}</th>
                                    <th scope="col" class="c-mod">{move || tt(context, "Modified")}</th>
                                    <th scope="col" class="c-act">
                                        <span class="af-fx-sr">{move || tt(context, "Actions")}</span>
                                    </th>
                                </tr>
                            </thead>
                            <tbody>
                                {move || {
                                    rows.get()
                                        .into_iter()
                                        .enumerate()
                                        .map(|(index, file)| {
                                            let action_name = file.name.clone();
                                            let delete_name = file.name.clone();
                                            let menu_name = file.name.clone();
                                            let is_dir = file.is_dir;
                                            let (stem, ext, ext_upper) =
                                                display_file_parts(&file.name, &file.extension, is_dir);
                                            let file_icon = file_icon_for(&file.name, is_dir);
                                            let mod_time_raw = file.mod_time.clone();
                                            let mod_time_display =
                                                crate::tabs::l10n::fmt_time(context, &file.mod_time);
                                            let size_display = if is_dir {
                                                af_web_core::format::EMPTY_VALUE.to_owned()
                                            } else {
                                                bytes(file.size as f64)
                                            };
                                            let mobile_meta = {
                                                let left = if is_dir {
                                                    tt(context, "Folder")
                                                } else {
                                                    size_display.clone()
                                                };
                                                if mod_time_display.is_empty() {
                                                    left
                                                } else {
                                                    format!("{left} · {mod_time_display}")
                                                }
                                            };
                                            // The phone size/date line is plain cell text beside the
                                            // name control (not its name or description: on desktop
                                            // the Size and Modified cells already say it).
                                            let meta_id = format!("fileshare-entry-meta-{index}");
                                            view! {
                                                <tr class:af-fx-dir=is_dir>
                                                    <td class="c-name">
                                                        {if is_dir {
                                                            view! {
                                                                <button
                                                                    type="button"
                                                                    class="af-fx-name af-fs-name"
                                                                    on:click=move |_| enter.run(action_name.clone())
                                                                >
                                                                    <FxIcon name=file_icon />
                                                                    <span class="af-fx-name-stack">
                                                                        <span class="af-fx-name-label">{stem}</span>
                                                                    </span>
                                                                </button>
                                                            }
                                                                .into_any()
                                                        } else {
                                                            view! {
                                                                <a
                                                                    class="af-fx-name af-fs-name"
                                                                    download=""
                                                                    href=move || {
                                                                        context.active_server_id.track();
                                                                        fileshare_download_url_encoded(
                                                                            &encode(&action_name),
                                                                            &encode(&current_path.get()),
                                                                        )
                                                                    }
                                                                >
                                                                    <FxIcon name=file_icon />
                                                                    <span class="af-fx-name-stack">
                                                                        <span class="af-fx-name-label">
                                                                            <span class="af-fx-sr">
                                                                                {move || tt(context, "Common.download")}
                                                                                " "
                                                                            </span>
                                                                            {stem}
                                                                            {(!ext.is_empty()).then(|| view! { <span class="af-fx-ext">{ext}</span> })}
                                                                        </span>
                                                                    </span>
                                                                    <span
                                                                        class="af-fs-dl-slot"
                                                                        aria-hidden="true"
                                                                    >
                                                                        <FxIcon
                                                                            name=FxIconName::Download
                                                                            class="af-fs-dl-icon"
                                                                        />
                                                                    </span>
                                                                </a>
                                                            }
                                                                .into_any()
                                                        }}
                                                        <span
                                                            id=meta_id
                                                            class="af-fx-name-sub af-fx-name-sub--mobile af-fx-num af-fs-row-meta"
                                                        >
                                                            {mobile_meta}
                                                        </span>
                                                    </td>
                                                    <td class="c-type">
                                                        {move || {
                                                            if is_dir {
                                                                tt(context, "Folder")
                                                            } else if ext_upper.is_empty() {
                                                                tt(context, "File")
                                                            } else {
                                                                ext_upper.clone()
                                                            }
                                                        }}
                                                    </td>
                                                    <td class="c-size">
                                                        {move || tt(context, &size_display)}
                                                    </td>
                                                    <td class="c-mod" title=mod_time_raw>
                                                        {mod_time_display}
                                                    </td>
                                                    <td class="c-act">
                                                        <span class="af-fx-row-act">
                                                            <ActionMenu icon_trigger=true label=Signal::derive(move || {
                                                                tt_with(
                                                                    context,
                                                                    "More actions for {name}",
                                                                    &[("name", &menu_name)],
                                                                )
                                                            })>
                                                                <button
                                                                    type="button"
                                                                    class="af-btn"
                                                                    data-tone="danger"
                                                                    disabled=move || {
                                                                        !context.is_admin()
                                                                            || deleting.get()
                                                                            || !context.can_write_area(PeerArea::Files)
                                                                    }
                                                                    title=move || {
                                                                        context
                                                                            .area_block_reason(PeerArea::Files, true)
                                                                            .or_else(|| {
                                                                                (!context.is_admin()).then(|| {
                                                                                    tt(
                                                                                        context,
                                                                                        "Admin role required for host writes",
                                                                                    )
                                                                                })
                                                                            })
                                                                            .unwrap_or_default()
                                                                    }
                                                                    on:click=move |_| {
                                                                        delete_target.set(Some(DeleteTarget {
                                                                            directory: current_path.get_untracked(),
                                                                            name: delete_name.clone(),
                                                                            is_dir,
                                                                        }));
                                                                        delete_open.set(true);
                                                                    }
                                                                >
                                                                    <Icon name=IconName::Trash />
                                                                    {move || {
                                                                        tt(
                                                                            context,
                                                                            if is_dir {
                                                                                "Fileshare.deleteFolder"
                                                                            } else {
                                                                                "Fileshare.deleteFile"
                                                                            },
                                                                        )
                                                                    }}
                                                                </button>
                                                            </ActionMenu>
                                                        </span>
                                                    </td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </tbody>
                        </table>
                    </div>
                </Show>
                <Show when=move || {
                    !listing.loading.get()
                        && listing.error.get().is_none()
                        && files.get().is_ok()
                        && rows.with(Vec::is_empty)
                }>
                    <div class="af-fx-state af-fs-empty">
                        <FxIcon name=FxIconName::FolderOpen class="af-fx-state-icon" />
                        <EmptyState
                            title="This directory is empty"
                            description="Choose another directory or upload a file."
                        />
                    </div>
                </Show>
                <div class="af-fx-foot">
                    <span class="af-fx-num">
                        {move || {
                            if listed.get() {
                                let (total, dirs, files_n) = count_summary.get();
                                view! {
                                    <b>{total}</b>
                                    {format!(" · {dirs} · {files_n}")}
                                }
                                    .into_any()
                            } else {
                                af_web_core::format::EMPTY_VALUE.into_any()
                            }
                        }}
                    </span>
                    <button
                        type="button"
                        class="af-fx-disc af-fs-disc"
                        aria-expanded=move || details_open.get().to_string()
                        aria-controls="fileshare-storage-limits"
                        on:click=move |_| details_open.update(|open| *open = !*open)
                    >
                        <span>{move || tt(context, "Fileshare.storageDetails")}</span>
                        <Icon name=IconName::ChevronDown />
                    </button>
                </div>
                // Stays mounted (hidden) so the disclosure's `aria-controls` always resolves.
                <div
                    id="fileshare-storage-limits"
                    class="af-fx-facts af-fx-facts--grid af-fs-limits"
                    hidden=move || !details_open.get()
                >
                    <div>
                        <h3>{move || tt(context, "Fileshare.usedCapacity")}</h3>
                        <span class="af-fs-limit-val af-fx-num">
                            {move || {
                                // Like "Total files": without host disk totals the value is the
                                // observed listing, which is unknown until a listing succeeded.
                                if listed.get() || storage.with(|usage| usage.total_bytes.is_some()) {
                                    bytes(used.get() as f64)
                                } else {
                                    af_web_core::format::EMPTY_VALUE.to_owned()
                                }
                            }}
                        </span>
                        <span class="af-fs-limit-meta">
                            {move || {
                                storage
                                    .get()
                                    .percent()
                                    .map(|percent| {
                                        let pct = if (percent - percent.round()).abs() < 0.05 {
                                            format!("{percent:.0}")
                                        } else {
                                            format!("{percent:.1}")
                                        };
                                        tt_with(context, "{pct}% of total", &[("pct", &pct)])
                                    })
                                    .unwrap_or_else(|| tt(context, "Observed file bytes"))
                            }}
                        </span>
                        <progress
                            class="af-fx-meter"
                            aria-label=move || tt(context, "Used storage capacity")
                            max="100"
                            value=move || used_pct.get()
                        ></progress>
                    </div>
                    <div>
                        <h3>{move || tt(context, "Fileshare.totalCapacity")}</h3>
                        <span class="af-fs-limit-val af-fx-num">
                            {move || {
                                storage
                                    .get()
                                    .total_bytes
                                    .map(|total| bytes(total as f64))
                                    .unwrap_or_else(|| tt(context, "Unreported capacity"))
                            }}
                        </span>
                        <span
                            class="af-fs-limit-meta"
                            class:af-fx-mono=move || {
                                storage
                                    .get()
                                    .source
                                    .as_deref()
                                    .is_some_and(|src| src.trim() != "/")
                            }
                        >
                            {move || {
                                match storage.get().source {
                                    Some(src) if src.trim() == "/" => {
                                        tt_with(context, "Mounted at {path}", &[("path", "/")])
                                    }
                                    Some(src) => src,
                                    None => tt(context, "Host storage telemetry"),
                                }
                            }}
                        </span>
                    </div>
                    <div>
                        <h3>{move || tt(context, "Fileshare.totalFiles")}</h3>
                        <span class="af-fs-limit-val af-fx-num">
                            {move || {
                                if listed.get() {
                                    rows.with(|rows| rows.iter().filter(|file| !file.is_dir).count())
                                        .to_string()
                                } else {
                                    af_web_core::format::EMPTY_VALUE.to_owned()
                                }
                            }}
                        </span>
                        <span class="af-fs-limit-meta" hidden=move || !listed.get()>
                            {move || {
                                rows.with(|rows| {
                                    tt_with(
                                        context,
                                        "Fileshare.subdirectoriesCount",
                                        &[(
                                            "count",
                                            &rows.iter().filter(|file| file.is_dir).count().to_string(),
                                        )],
                                    )
                                })
                            }}
                        </span>
                    </div>
                    <div>
                        <h3>{move || tt(context, "Fileshare.uploadStatus")}</h3>
                        <span class="af-fs-limit-val">
                            {move || {
                                if uploading.get() {
                                    tt_with(
                                        context,
                                        "Fileshare.uploadingProgress",
                                        &[("pct", &progress.get().to_string())],
                                    )
                                } else {
                                    tt(context, "Fileshare.readyIdle")
                                }
                            }}
                        </span>
                        <span class="af-fs-limit-meta">
                            {move || keep_units_together(&tt(context, "5 MiB Chunk Streaming · 50 MiB Max"))}
                        </span>
                    </div>
                </div>
            </div>
            <ConfirmDialog
                open=delete_open
                title=Signal::derive(move || {
                    delete_target.with(|target| {
                        target
                            .as_ref()
                            .map(|target| {
                                tt(
                                    context,
                                    if target.is_dir {
                                        "Fileshare.deleteFolderTitle"
                                    } else {
                                        "Fileshare.deleteFileTitle"
                                    },
                                )
                                .replace("{name}", &target.name)
                            })
                            .unwrap_or_default()
                    })
                })
                confirm_label=Signal::derive(move || {
                    tt(
                        context,
                        if delete_target.with(|target| target.as_ref().is_some_and(|t| t.is_dir)) {
                            "Fileshare.deleteFolder"
                        } else {
                            "Fileshare.deleteFile"
                        },
                    )
                })
                message=Signal::derive(move || {
                    delete_target.with(|target| {
                        target
                            .as_ref()
                            .map(|target| {
                                let path = format!(
                                    "{}/{}",
                                    target.directory.trim_end_matches('/'),
                                    target.name
                                );
                                tt(
                                    context,
                                    if context.active_server_id.get().is_none() {
                                        "Fileshare.deleteLocalPath"
                                    } else {
                                        "Fileshare.deletePath"
                                    },
                                )
                                .replace("{path}", &path)
                            })
                            .unwrap_or_default()
                    })
                })
                danger=true
                busy=deleting
                on_confirm=remove
            />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::api::set_active_server;

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            set_active_server(None);
        }
    }

    #[test]
    fn keep_units_together_binds_numbers_to_their_units_only() {
        assert_eq!(
            keep_units_together("5 MiB chunk streaming · 50 MiB max"),
            "5\u{a0}MiB chunk streaming · 50\u{a0}MiB max"
        );
        assert_eq!(
            keep_units_together("Streaming de fragments de 5 Mio · 50 Mio maximum"),
            "Streaming de fragments de 5\u{a0}Mio · 50\u{a0}Mio maximum"
        );
        assert_eq!(
            keep_units_together("5 MiB 块流 · 最大 50 MiB"),
            "5\u{a0}MiB 块流 · 最大 50\u{a0}MiB"
        );
        assert_eq!(keep_units_together("plain text 7 "), "plain text 7 ");
    }

    #[test]
    fn fileshare_download_url_preserves_encoded_query_and_routes_active_peer() {
        let _guard = ActiveServerGuard::new(None);
        assert_eq!(
            fileshare_download_url_encoded("archive%201.zip", "%2Fmnt%2Fmedia"),
            "/api/v1/auth/fileshare/download/archive%201.zip?path=%2Fmnt%2Fmedia"
        );

        set_active_server(Some("media-2".into()));
        assert_eq!(
            fileshare_download_url_encoded("archive%201.zip", "%2Fmnt%2Fmedia"),
            "/api/v1/peers/media-2/auth/fileshare/download/archive%201.zip?path=%2Fmnt%2Fmedia"
        );

        set_active_server(Some("peer/a b".into()));
        assert_eq!(
            fileshare_download_url_encoded("archive%201.zip", "%2Fmnt%2Fmedia"),
            "/api/v1/peers/peer%2Fa%20b/auth/fileshare/download/archive%201.zip?path=%2Fmnt%2Fmedia"
        );
    }

    #[test]
    fn display_file_parts_hides_prose_tails_and_fake_long_extensions() {
        assert_eq!(
            display_file_parts("atlas-cluster-policy.toml", "", false),
            (
                "atlas-cluster-policy".to_owned(),
                ".toml".to_owned(),
                "TOML".to_owned()
            )
        );
        assert_eq!(
            display_file_parts("Meeting notes 12.3 with the whole team", "", false),
            (
                "Meeting notes 12.3 with the whole team".to_owned(),
                String::new(),
                String::new()
            )
        );
        assert_eq!(
            display_file_parts(
                "release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed",
                "",
                false
            ),
            (
                "release-notes.v2.0.0-rc1+build.5c0ffee2026-12-03T10-11-00Z-linux-x86_64-musl-static-stripped-signed".to_owned(),
                String::new(),
                String::new()
            )
        );
        assert_eq!(
            display_file_parts(
                "report.3 with the whole team",
                ".3 with the whole team",
                false
            ),
            (
                "report.3 with the whole team".to_owned(),
                String::new(),
                String::new()
            )
        );
    }
}
