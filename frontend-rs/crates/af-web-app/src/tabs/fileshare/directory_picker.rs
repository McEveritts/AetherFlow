//! Host subdirectory browser shared by File Share and metadata scan settings.
use super::paths::{child_path, directory_names, encode};
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::l10n::tt;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use crate::tabs::settings::ResourceFeedback;
use leptos::prelude::*;

/// Class sets for the two markups; the data, handlers and states are shared.
struct PickerClasses {
    container: &'static str,
    notice: &'static str,
    button: &'static str,
    empty: &'static str,
}

// v1-default-classes: begin (the v1 list for v1 callers; see `v2_templates_forbid_tailwind_radius_and_shadow_utilities`)
const LEGACY_CLASSES: PickerClasses = PickerClasses {
    container: "af-subsection obs-scroller max-h-64 overflow-auto",
    notice: "af-notice af-notice-warn text-xs",
    button: "block text-left af-btn af-flush-start w-full break-all",
    empty: "text-sm text-slate-400 py-2",
};
// v1-default-classes: end

const V2_CLASSES: PickerClasses = PickerClasses {
    container: "af-fs-dirs space-y-1 max-h-64 overflow-auto",
    notice: "af-notice af-notice-warn text-xs af-fs-dirs-full",
    button: "af-btn af-flush-start af-fs-dir-btn",
    empty: "af-fs-dirs-empty af-fs-dirs-full",
};

/// Lists the subdirectories of `current_path`.
///
/// `v2` opts into the File Share v2 markup (`af-fs-dirs` grid with folder icons), which is only
/// styled under `[data-ui="v2"]`. The default keeps the legacy full-width list for callers such as
/// Settings → Metadata "Browse Directories". Both share the listing, the click handler and the
/// permission, feedback and empty states; only classes, icons and the feedback wrapper differ.
#[component]
pub(crate) fn DirectoryPicker(
    current_path: RwSignal<String>,
    #[prop(optional)] v2: bool,
) -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let resource = use_api_when(
        can_read_files,
        Signal::derive(move || format!("/api/v1/auth/fs?path={}", encode(&current_path.get()))),
    );
    let classes = if v2 { &V2_CLASSES } else { &LEGACY_CLASSES };
    let names = Memo::new(move |_| {
        if !can_read_files.get() || resource.loading.get() || resource.error.get().is_some() {
            Vec::new()
        } else {
            directory_names(&resource.data.get())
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
    // Legacy: unconditional feedback. v2: only on first load or error, spanning the grid.
    let feedback = if v2 {
        view! {
            <Show when=move || {
                (resource.loading.get() && resource.data.with(serde_json::Value::is_null))
                    || resource.error.get().is_some()
            }>
                <div class="af-fs-dirs-full">
                    <ResourceFeedback resource />
                </div>
            </Show>
        }
        .into_any()
    } else {
        view! { <ResourceFeedback resource /> }.into_any()
    };
    view! {
        <div class=classes.container aria-label=move || tt(context, "Directory picker")>
            <Show when=move || !can_read_files.get()>
                <p role="status" class=classes.notice>
                    {move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }}
                </p>
            </Show>
            {feedback}
            {move || {
                names
                    .get()
                    .into_iter()
                    .map(|name| {
                        let label = if v2 {
                            view! {
                                <FxIcon name=FxIconName::Folder />
                                <span class="af-fs-dir-label">{name.clone()}</span>
                            }
                                .into_any()
                        } else {
                            name.clone().into_any()
                        };
                        view! {
                            <button
                                type="button"
                                class=classes.button
                                on:click=move |_| open_dir.run(name.clone())
                            >
                                {label}
                            </button>
                        }
                    })
                    .collect_view()
            }}
            <Show when=empty>
                <p class=classes.empty>{move || tt(context, "No subdirectories in this path.")}</p>
            </Show>
        </div>
    }
}
