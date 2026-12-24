//! Host subdirectory browser shared by File Share and metadata scan settings.
use super::paths::{child_path, encode};
use super::typed::{Loaded, LoadedFeedback};
use crate::state::{app, use_api_typed_when, PeerArea};
use crate::tabs::l10n::tt;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_core::models::api_files::HostDirectoryListing;
use leptos::prelude::*;

/// Lists the subdirectories of `current_path` with UI v2 folder rows and icon labels.
#[component]
pub(crate) fn DirectoryPicker(current_path: RwSignal<String>) -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let resource = use_api_typed_when::<Loaded<HostDirectoryListing>>(
        can_read_files,
        Signal::derive(move || format!("/api/v1/auth/fs?path={}", encode(&current_path.get()))),
    );
    let names = Memo::new(move |_| {
        if !can_read_files.get() || resource.loading.get() || resource.error.get().is_some() {
            Vec::new()
        } else {
            resource.data.with(|listing| {
                listing
                    .as_ref()
                    .map(|listing| listing.directories.clone())
                    .unwrap_or_default()
            })
        }
    });
    let empty = move || {
        can_read_files.get()
            && !resource.loading.get()
            && resource.error.get().is_none()
            && names.with(Vec::is_empty)
    };
    let open_dir =
        Callback::new(
            move |name: String| match child_path(&current_path.get_untracked(), &name) {
                Ok(path) => current_path.set(path),
                Err(error) => context.toast(tt(context, &error), true),
            },
        );
    view! {
        <div class="af-fs-dirs max-h-64 overflow-auto" aria-label=move || tt(context, "Directory picker")>
            <Show when=move || !can_read_files.get()>
                <p role="status" class="af-notice af-notice-warn text-xs af-fs-dirs-full">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            <Show when=move || {
                (resource.loading.get() && resource.data.with(|listing| listing.is_none()))
                    || resource.error.get().is_some()
            }>
                <div class="af-fs-dirs-full">
                    <LoadedFeedback resource />
                </div>
            </Show>
            {move || {
                names
                    .get()
                    .into_iter()
                    .map(|name| {
                        let label = name.clone();
                        view! {
                            <button
                                type="button"
                                class="af-btn af-flush-start af-fs-dir-btn"
                                on:click=move |_| open_dir.run(name.clone())
                            >
                                <FxIcon name=FxIconName::Folder />
                                <span class="af-fs-dir-label">{label}</span>
                            </button>
                        }
                    })
                    .collect_view()
            }}
            <Show when=empty>
                <p class="af-fs-dirs-empty af-fs-dirs-full">{move || tt(context, "No subdirectories in this path.")}</p>
            </Show>
        </div>
    }
}
