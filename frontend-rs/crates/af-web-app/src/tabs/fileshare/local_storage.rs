//! Host directory navigation, file listing, and cancellable upload UI.
use super::paths::*;
use super::storage::host_storage;
use super::types::*;
use super::upload::{browser_error, stream_upload, upload_id, MAX_UPLOAD_BYTES};
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with, ActionMenu, ConfirmDialog, EmptyState, Section};
use crate::tabs::settings::{bytes, ResourceFeedback};
use af_web_core::api::{api_url, ApiClient};
use leptos::prelude::*;
use wasm_bindgen_futures::spawn_local;
#[component]
pub(crate) fn DirectoryPicker(current_path: RwSignal<String>) -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let resource = use_api_when(
        can_read_files,
        Signal::derive(move || format!("/api/v1/auth/fs?path={}", encode(&current_path.get()))),
    );
    view! {
        <div
            class="af-subsection obs-scroller max-h-64 overflow-auto"
            aria-label=move || tt(context, "Directory picker")
        >
            <Show when=move || !can_read_files.get()>
                <p role="status" class="af-notice af-notice-warn text-xs">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <ResourceFeedback resource />
            {move || {
                (if !can_read_files.get() || resource.loading.get() || resource.error.get().is_some() {
                    Vec::new()
                } else {
                    directory_names(&resource.data.get())
                })
                    .into_iter()
                    .map(|name| {
                        let label = name.clone();
                        view! {
                            <button
                                type="button"
                                class="block text-left af-btn af-flush-start w-full break-all"
                                on:click=move |_| {
                                    match child_path(&current_path.get_untracked(), &name) {
                                        Ok(path) => current_path.set(path),
                                        Err(error) => context.toast(tt(context, &error), true),
                                    }
                                }
                            >
                                {label}
                            </button>
                        }
                    })
                    .collect_view()
            }}
            <Show when=move || {
                can_read_files.get()
                    && !resource.loading.get()
                    && resource.error.get().is_none()
                    && directory_names(&resource.data.get()).is_empty()
            }>
                <p class="text-sm text-slate-400 py-2">
                    {move || tt(context, "No subdirectories in this path.")}
                </p>
            </Show>
        </div>
    }
}

fn fileshare_download_url_encoded(encoded_name: &str, encoded_path: &str) -> String {
    api_url(&format!(
        "/api/v1/auth/fileshare/download/{encoded_name}?path={encoded_path}"
    ))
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
    view! {
        <div class="space-y-5 min-w-0 max-w-full">
            <Show when=move || !can_read_files.get()>
                <p
                    role="status"
                    class="af-notice af-notice-warn text-sm"
                >
                    {move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <form
                class="flex flex-wrap gap-2 items-end"
                on:submit=move |event| {
                    event.prevent_default();
                    match absolute_path(&manual_path.get_untracked()) {
                        Ok(path) => current_path.set(path),
                        Err(error) => context.toast(tt(context, &error), true),
                    }
                }
            >
                <label class="flex-1 min-w-32 text-xs text-slate-400 space-y-1">
                    <span class="block">{move || tt(context, "Current directory")}</span>
                    <input
                        node_ref=directory_input
                        class="af-input w-full"
                        prop:value=move || manual_path.get()
                        on:input=move |event| manual_path.set(event_target_value(&event))
                    />
                </label>
                <button type="submit" class="af-btn">{move || tt(context, "Go")}</button>
                <button
                    type="button"
                    class="af-btn-primary"
                    disabled=move || {
                        !context.is_admin()
                            || uploading.get()
                            || !context.can_write_area(PeerArea::Files)
                    }
                    title=move || {
                        context
                            .area_block_reason(PeerArea::Files, true)
                            .or_else(|| (!context.is_admin()).then(|| tt(context, "Admin role required for host writes")))
                            .unwrap_or_default()
                    }
                    on:click=move |_| {
                        if let Some(input) = input.get() {
                            input.click();
                        }
                    }
                >
                    {move || tt(context, "Upload File")}
                </button>
            </form>
            <div class="af-actions">
                <button
                    type="button"
                    class="af-btn"
                    disabled=move || current_path.get() == "/"
                    on:click=move |_| {
                        current_path.set(parent_path(&current_path.get_untracked()))
                    }
                >
                    {move || tt(context, "Up")}
                </button>
                <button
                    type="button"
                    class="af-btn"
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
                    {move || tt(context, "Browse Directories")}
                </button>
                <button
                    type="button"
                    class="af-btn"
                    aria-label=move || tt(context, "Refresh Directory")
                    disabled=move || !can_read_files.get()
                    title=move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }
                    on:click=move |_| {
                        if can_read_files.get_untracked() {
                            listing.refresh();
                        }
                    }
                >
                    {move || tt(context, "Common.refresh")}
                </button>
            </div>
            <Show when=move || picker_open.get() && can_read_files.get()>
                <div class="space-y-2">
                    <div class="af-actions">
                        {["/", "/mnt", "/srv", "/var/backups", "/home"]
                            .into_iter()
                            .map(|path| {
                                view! {
                                    <button
                                        type="button"
                                        class="af-btn text-sm font-mono"
                                        on:click=move |_| current_path.set(path.into())
                                    >
                                        {path}
                                    </button>
                                }
                            })
                            .collect_view()}
                    </div>
                    <DirectoryPicker current_path />
                </div>
            </Show>
            <Show when=move || !context.is_admin()>
                <p class="af-notice af-notice-warn text-sm">
                    {move || tt(
                        context,
                        "Admin role required for host writes. Browsing and downloads remain available.",
                    )}
                </p>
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
                class="space-y-2"
                class=("outline-2", move || dragging.get())
                class=("outline-dashed", move || dragging.get())
                class=("outline-offset-4", move || dragging.get())
                class=("outline-[var(--af-selection)]", move || dragging.get())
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
                <Show when=move || uploading.get()>
                    <div>
                        <progress
                            max="100"
                            aria-label=move || tt(context, "Upload progress")
                            value=move || progress.get()
                        ></progress>
                        <button
                            type="button"
                            class="af-btn ml-3"
                            on:click=move |_| {
                                controller
                                    .with_value(|controller| {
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
                <Section title=Signal::derive(move || tt(context, "Fileshare.localFiles"))>
                    <ResourceFeedback resource=listing />
                    {move || {
                        files
                            .get()
                            .err()
                            .map(|error| {
                                view! {
                                    <p role="alert" class="text-sm text-rose-300">
                                        {move || tt(context, &error)}
                                    </p>
                                }
                            })
                    }}
                    <Show when=move || rows.with(|rows| !rows.is_empty())>
                        <div class="overflow-x-auto max-w-full">
                            <table class="af-local-files w-full text-sm text-left">
                                <caption class="sr-only">
                                    {move || tt(context, "Files and directories in the current path")}
                                </caption>
                                <thead>
                                    <tr class="border-b border-[var(--af-border-hairline)]">
                                        <th scope="col" class="af-caps py-2.5 pr-4">{move || tt(context, "Name")}</th>
                                        <th scope="col" class="af-caps py-2.5 pr-4">{move || tt(context, "Size")}</th>
                                        <th scope="col" class="af-caps py-2.5 pr-4">{move || tt(context, "Modified")}</th>
                                        <th scope="col" class="af-caps py-2.5">{move || tt(context, "Actions")}</th>
                                    </tr>
                                </thead>
                                <tbody>
                                    {move || {
                                        rows.get()
                                            .into_iter()
                                            .map(|file| {
                                                let action_name = file.name.clone();
                                                let delete_name = file.name.clone();
                                                let menu_name = file.name.clone();
                                                let is_dir = file.is_dir;
                                                let kind = if is_dir {
                                                    "Directory"
                                                } else if file.extension.is_empty() {
                                                    "File"
                                                } else {
                                                    &file.extension
                                                }
                                                    .to_owned();
                                                view! {
                                                    <tr class="border-b border-[var(--af-rule-soft)]">
                                                        <td class="py-2 pr-2 break-all">
                                                            <span class="af-tag mr-2">{move || tt(context, &kind)}</span>
                                                            {if is_dir {
                                                                view! {
                                                                    <button type="button" class="text-left font-medium hover:underline"
                                                                        on:click=move |_| enter.run(action_name.clone())>
                                                                        {file.name}
                                                                    </button>
                                                                }.into_any()
                                                            } else {
                                                                view! {
                                                                    <a class="inline-flex items-center font-medium hover:underline" download=""
                                                                        href=move || {
                                                                            context.active_server_id.track();
                                                                            fileshare_download_url_encoded(&encode(&action_name), &encode(&current_path.get()))
                                                                        }>
                                                                        <span class="sr-only">{move || tt(context, "Common.download")}" "</span>{file.name}
                                                                    </a>
                                                                }.into_any()
                                                            }}
                                                        </td>
                                                        <td class="py-3 pr-4 whitespace-nowrap">
                                                            {move || tt(
                                                                context,
                                                                &(if is_dir {
                                                                    af_web_core::format::EMPTY_VALUE.into()
                                                                } else {
                                                                    bytes(file.size as f64)
                                                                }),
                                                            )}
                                                        </td>
                                                        <td class="py-3 pr-2" title=file.mod_time.clone()>{crate::tabs::l10n::fmt_time(context, &file.mod_time)}</td>
                                                        <td class="py-1 text-end">
                                                            <ActionMenu label=Signal::derive(move || {
                                                                tt_with(context, "More actions for {name}", &[("name", &menu_name)])
                                                            })>
                                                                <button type="button" class="af-btn" data-tone="danger"
                                                                    disabled=move || !context.is_admin() || deleting.get() || !context.can_write_area(PeerArea::Files)
                                                                    title=move || context.area_block_reason(PeerArea::Files, true)
                                                                        .or_else(|| (!context.is_admin()).then(|| tt(context, "Admin role required for host writes")))
                                                                        .unwrap_or_default()
                                                                    on:click=move |_| {
                                                                        delete_target.set(Some(DeleteTarget {
                                                                            directory: current_path.get_untracked(), name: delete_name.clone(), is_dir,
                                                                        }));
                                                                        delete_open.set(true);
                                                                    }>
                                                                    {move || tt(context, if is_dir { "Fileshare.deleteFolder" } else { "Fileshare.deleteFile" })}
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
                    </Show>
                    <Show when=move || {
                        !listing.loading.get() && listing.error.get().is_none() && files.get().is_ok()
                            && rows.with(Vec::is_empty)
                    }>
                        <EmptyState
                            title="This directory is empty"
                            description="Choose another directory or upload a file."
                        />
                    </Show>
                </Section>
            </div>
            <details>
                <summary class="af-disclosure">{move || tt(context, "Fileshare.storageDetails")}</summary>
                <div class="grid grid-cols-2 lg:grid-cols-4 gap-x-8 gap-y-4">
                    <div class="min-w-0 space-y-1">
                        <h3 class="af-caps">{move || tt(context, "Fileshare.usedCapacity")}</h3>
                        <p class="text-2xl font-semibold">
                            {move || bytes(used.get() as f64)}
                        </p>
                        <p class="text-xs text-slate-400">
                            {move || {
                                storage
                                    .get()
                                    .percent()
                                    .map(|percent| format!("{percent:.1}%"))
                                    .unwrap_or_else(|| tt(context, "Observed file bytes"))
                            }}
                        </p>
                        <progress
                            class="w-full"
                            aria-label=move || tt(context, "Used storage capacity")
                            max="100"
                            value=move || used_pct.get()
                        ></progress>
                    </div>
                    <div class="min-w-0 space-y-1">
                        <h3 class="af-caps">{move || tt(context, "Fileshare.totalCapacity")}</h3>
                        <p class="text-2xl font-semibold">
                            {move || {
                                storage
                                    .get()
                                    .total_bytes
                                    .map(|total| bytes(total as f64))
                                    .unwrap_or_else(|| tt(context, "Unreported capacity"))
                            }}
                        </p>
                        <p class="text-xs text-slate-400">
                            {move || {
                                storage
                                    .get()
                                    .source
                                    .unwrap_or_else(|| tt(context, "Host storage telemetry"))
                            }}
                        </p>
                    </div>
                    <div class="min-w-0 space-y-1">
                        <h3 class="af-caps">{move || tt(context, "Fileshare.totalFiles")}</h3>
                        <p class="text-2xl font-semibold">
                            {move || rows.with(|rows| rows.iter().filter(|file| !file.is_dir).count())}
                        </p>
                        <p class="text-xs text-slate-400">
                            {move || {
                                rows.with(|rows| {
                                    tt_with(
                                        context,
                                        "Fileshare.subdirectoriesCount",
                                        &[("count", &rows.iter().filter(|file| file.is_dir).count().to_string())],
                                    )
                                })
                            }}
                        </p>
                    </div>
                    <div class="min-w-0 space-y-1">
                        <h3 class="af-caps">{move || tt(context, "Fileshare.uploadStatus")}</h3>
                        <p class="font-semibold">
                            {move || {
                                if uploading.get() {
                                    tt_with(context, "Fileshare.uploadingProgress", &[("pct", &progress.get().to_string())])
                                } else {
                                    tt(context, "Fileshare.readyIdle")
                                }
                            }}
                        </p>
                        <p class="text-xs text-slate-400">
                            {move || tt(context, "5 MiB Chunk Streaming · 50 MiB Max")}
                        </p>
                    </div>
                </div>
            </details>
            <ConfirmDialog
                open=delete_open
                title=Signal::derive(move || delete_target.with(|target| target.as_ref().map(|target| {
                    tt(context, if target.is_dir { "Fileshare.deleteFolderTitle" } else { "Fileshare.deleteFileTitle" })
                        .replace("{name}", &target.name)
                }).unwrap_or_default()))
                confirm_label=Signal::derive(move || tt(context, if delete_target.with(|target| target.as_ref().is_some_and(|t| t.is_dir)) {
                    "Fileshare.deleteFolder"
                } else {
                    "Fileshare.deleteFile"
                }))
                message=Signal::derive(move || delete_target.with(|target| target.as_ref().map(|target| {
                    let path = format!("{}/{}", target.directory.trim_end_matches('/'), target.name);
                    tt(context, if context.active_server_id.get().is_none() {
                        "Fileshare.deleteLocalPath"
                    } else {
                        "Fileshare.deletePath"
                    }).replace("{path}", &path)
                }).unwrap_or_default()))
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
}
