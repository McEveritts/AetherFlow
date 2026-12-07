//! Private filesystem workspace. Mutations use the authenticated API, TUS
//! transfers reconcile server offsets, and editor drafts retain their read ETag.
use super::fileshare::{encode, relative_path, text, ShareCreateModal, ShareLinkDetails};
use crate::state::{
    app, json_rows, use_api_when, worker_pool, ApiResource, AppContext, PeerArea, TabId,
};
use crate::tabs::l10n::{tt, tt_with};
use crate::tabs::l10n::{
    ActionMenu, ConfirmDialog, DataGrid, Drawer, EmptyState, Modal, SearchInput, TabPanel, TabsBar,
};
use af_web_core::{
    api::{ApiClient, ApiError},
    draft::FormDraft,
    worker::{WorkerRequest, WorkerResponse},
};
use af_web_ui::{use_worker_rows, GridColumn, Icon, IconName, SkeletonBox, MAX_TEXT_EDITOR_BYTES};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::{json, Value};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};

pub(crate) mod fx_icons;
use fx_icons::{FxIcon, FxIconName};
mod helpers;
use helpers::*;
mod transfers;
use transfers::*;
mod editor;
use editor::*;
mod actions;
mod media_preview;
use actions::*;
use media_preview::MediaPreview;
pub(crate) mod events;
use events::*;
mod toolbar;
use toolbar::*;
mod policy_audit;
use policy_audit::*;
mod workspace;
use workspace::*;
mod entries;
use entries::stem_fit::track_grid;
use entries::*;

fn resolve_mcbrowser_subtab(requested: &str, is_admin: bool) -> &'static str {
    if is_admin {
        match requested {
            "policy" => "policy",
            "events" => "events",
            _ => "workspace",
        }
    } else {
        "workspace"
    }
}

#[component]
pub fn McBrowserTab() -> impl IntoView {
    let context = app();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let path = RwSignal::new(String::new());
    let entries = use_api_when(
        can_read_files,
        Signal::derive(move || format!("{BASE}/entries?path={}", encode(&path.get()))),
    );
    let usage = use_api_when(can_read_files, format!("{BASE}/usage"));
    let policy = use_api_when(can_read_files, format!("{BASE}/policy"));
    let preferences = use_api_when(can_read_files, format!("{BASE}/preferences"));
    let initial_subtab = context
        .take_pending_subtab(TabId::McBrowser)
        .map(|target| resolve_mcbrowser_subtab(&target, context.is_admin()).to_owned())
        .unwrap_or_else(|| "workspace".to_owned());
    let subtab = RwSignal::new(initial_subtab);
    let refresh = Callback::new(move |()| {
        if !context.can_read_area_untracked(PeerArea::Files) {
            return;
        }
        entries.refresh();
        usage.refresh();
        policy.refresh();
    });
    let editor = Editor::new(refresh);
    let queue = TransferQueue::new(refresh);
    let selected = RwSignal::new(BTreeSet::<String>::new());
    let actions = Actions::new(selected, refresh);
    let filter = RwSignal::new(String::new());
    let search_query = RwSignal::new(String::new());
    let search_type = RwSignal::new(String::new());
    let search_data = RwSignal::new(None::<Value>);
    let search_busy = RwSignal::new(false);
    let search_error = RwSignal::new(String::new());
    // The query that produced `search_data`; highlights follow it, not the live input.
    let search_submitted = RwSignal::new(String::new());
    let search_generation = RwSignal::new(0u64);
    let sort = RwSignal::new("name".to_owned());
    let descending = RwSignal::new(false);
    let grid = RwSignal::new(false);
    let tools_open = RwSignal::new(false);
    let editor_theme = RwSignal::new("chrome".to_owned());
    let pref_sync = StoredValue::new_local(PreferenceSyncState::default());
    let pref_disposed = StoredValue::new_local(false);
    let pref_epoch = RwSignal::new(0u64);
    let pref_error = RwSignal::new(Option::<String>::None);
    let conflict = RwSignal::new("error".to_owned());
    let media_open = RwSignal::new(false);
    let media_path = RwSignal::new(String::new());
    let share_open = RwSignal::new(false);
    let share_path = RwSignal::new(String::new());
    let share_preview = RwSignal::new(false);
    let share_preview_url = RwSignal::new(String::new());
    let share_preview_name = RwSignal::new(String::new());
    let switch_editor = RwSignal::new(false);
    let pending_editor = RwSignal::new(String::new());
    let dragging = RwSignal::new(false);
    let drag_depth = RwSignal::new(0u32);
    let can = move |permission: &str| {
        crate::tabs::contracts::decode::<crate::tabs::contracts::McBrowserPolicy>(
            &policy.data.get(),
        )
        .permissions
        .get(permission)
        .copied()
        .unwrap_or(false)
    };
    Effect::new(move |_| {
        context.pending_subtab.track();
        let is_admin = context.is_admin();
        if let Some(target) = context.take_pending_subtab(TabId::McBrowser) {
            subtab.set(resolve_mcbrowser_subtab(&target, is_admin).to_owned());
        }
    });
    let flush_preferences = move || {
        if !context.can_write_area_untracked(crate::state::PeerArea::Files) {
            return;
        }
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let run_epoch = pref_epoch.get_untracked();
        spawn_local(async move {
            loop {
                if pref_disposed.try_get_value() != Some(false)
                    || context.session_epoch.try_get_untracked() != Some(auth)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                    || !context.can_write_area_untracked(PeerArea::Files)
                    || pref_epoch.try_get_untracked() != Some(run_epoch)
                {
                    return;
                }
                let next_payload = pref_sync
                    .try_update_value(|sync| sync.take_next_payload())
                    .flatten();
                let Some(payload) = next_payload else {
                    return;
                };
                let result = ApiClient
                    .put(&format!("{BASE}/preferences"), Some(&payload))
                    .await;
                if pref_disposed.try_get_value() != Some(false)
                    || context.session_epoch.try_get_untracked() != Some(auth)
                    || context.server_epoch.try_get_untracked() != Some(server_epoch)
                    || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                    || !context.can_write_area_untracked(PeerArea::Files)
                    || pref_epoch.try_get_untracked() != Some(run_epoch)
                {
                    return;
                }
                match result {
                    Ok(saved) => {
                        let _ = pref_sync.try_update_value(|sync| sync.on_success(payload, saved));
                        pref_error.set(None);
                    }
                    Err(failure) => {
                        let message = failure.to_string();
                        let _ = pref_sync.try_update_value(|sync| sync.on_error(message.clone()));
                        pref_error.set(Some(message));
                        return;
                    }
                }
            }
        });
    };
    let retry_preferences = move || {
        let should_flush = pref_sync
            .try_update_value(|sync| sync.retry())
            .unwrap_or(false);
        if should_flush {
            pref_error.set(None);
            flush_preferences();
        }
    };
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        pref_epoch.update(|epoch| *epoch = epoch.wrapping_add(1));
        let _ = pref_sync.try_update_value(PreferenceSyncState::reset);
        pref_error.set(None);
        editor_theme.set("chrome".to_owned());
        preferences.data.set(Value::Null);
        path.set(String::new());
        selected.set(BTreeSet::new());
        search_generation.update(|generation| *generation += 1);
        search_data.set(None);
        search_busy.set(false);
        search_error.set(String::new());
        media_open.set(false);
        media_path.set(String::new());
        share_open.set(false);
        share_path.set(String::new());
        share_preview.set(false);
        share_preview_url.set(String::new());
        share_preview_name.set(String::new());
        switch_editor.set(false);
        drag_depth.set(0);
        dragging.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            pref_epoch.update(|epoch| *epoch = epoch.wrapping_add(1));
            let _ = pref_sync.try_update_value(PreferenceSyncState::reset);
            pref_error.set(None);
        }
    });
    Effect::new(move |_| {
        let data = preferences.data.get();
        if data.is_object() {
            let hydrated = pref_sync
                .try_update_value(|sync| sync.hydrate(data))
                .flatten();
            if let Some(saved) = hydrated {
                pref_error.set(None);
                grid.set(saved.grid);
                sort.set(saved.sort);
                descending.set(saved.descending);
                editor_theme.set(saved.editor_theme);
            }
        }
    });
    Effect::new(move |_| {
        let current_grid = grid.get();
        let current_sort = sort.get();
        let current_desc = descending.get();
        let current_theme = editor_theme.get();
        let should_flush = pref_sync
            .try_update_value(|sync| {
                sync.queue_change(current_grid, current_sort, current_desc, current_theme)
            })
            .unwrap_or(false);
        if should_flush {
            pref_error.set(None);
            flush_preferences();
        }
    });
    Effect::new(move |_| {
        path.track();
        search_generation.update(|generation| *generation += 1);
        selected.set(BTreeSet::new());
        search_data.set(None);
        search_busy.set(false);
        search_error.set(String::new());
        drag_depth.set(0);
        dragging.set(false);
    });
    Effect::new(move |_| {
        if !context.is_admin() && subtab.get_untracked() != "workspace" {
            subtab.set("workspace".into());
        }
    });
    let rows = Signal::derive(move || {
        if let Some(data) = search_data.get() {
            json_rows(&data)
        } else {
            let data = entries.data.get();
            if data["path"].as_str() == Some(path.get().as_str()) {
                json_rows(&data)
            } else {
                vec![]
            }
        }
    });
    let filtered = use_worker_rows(
        rows,
        filter.into(),
        vec![
            "name".into(),
            "path".into(),
            "kind".into(),
            "modified".into(),
        ],
    );
    let sorted = Memo::new(move |_| {
        let key = sort.get();
        let mut rows = filtered.get();
        rows.sort_by(|a, b| {
            let order = if key == "size" {
                a["size"]
                    .as_u64()
                    .unwrap_or(0)
                    .cmp(&b["size"].as_u64().unwrap_or(0))
            } else {
                text(a, &key)
                    .to_lowercase()
                    .cmp(&text(b, &key).to_lowercase())
            };
            let order = order.then_with(|| text(a, "path").cmp(&text(b, "path")));
            if descending.get() {
                order.reverse()
            } else {
                order
            }
        });
        rows
    });
    // Grid captions (WO-r7 B1.1): one effect for the whole grid, not one per tile. After the
    // tiles render (rows, sort, server, view or search highlighting changed), the caption
    // fitter refits the tiles near the viewport in the next frame. A re-created grid element
    // is fitted by its own `use:track_grid` (WO-r8 B1.1), whatever re-created it.
    Effect::new(move |_| {
        sorted.track();
        search_data.track();
        search_submitted.track();
        context.active_server_id.track();
        if grid.get() {
            entries::stem_fit::refresh();
        }
    });
    let search = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        let query = search_query.get_untracked().trim().to_owned();
        if query.is_empty()
            || search_busy.get_untracked()
            || !context.can_read_area_untracked(PeerArea::Files)
        {
            return;
        }
        search_generation.update(|generation| *generation += 1);
        let ticket = search_generation.get_untracked();
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let endpoint = format!(
            "{BASE}/search?path={}&q={}&type={}&ai=true",
            encode(&path.get_untracked()),
            encode(&query),
            encode(&search_type.get_untracked())
        );
        search_busy.set(true);
        search_error.set(String::new());
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(search_busy, search_generation, ticket);
        spawn_local(async move {
            let result = ApiClient.get(&endpoint).await;
            if search_generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_read_area_untracked(PeerArea::Files)
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(data) => {
                    selected.set(BTreeSet::new());
                    search_submitted.set(query);
                    search_data.set(Some(data));
                }
                Err(error) => search_error.set(error.to_string()),
            }
        });
    };
    let open_in_editor = Callback::new(move |target: String| {
        if !can("read") {
            return;
        }
        if editor.saving.get_untracked() || editor.loading.get_untracked() {
            context.toast(
                tt(context, "Wait for the current editor request to finish."),
                true,
            );
            return;
        }
        if editor.path.get_untracked() == target {
            editor.open.set(true);
            return;
        }
        if editor.dirty_untracked() {
            pending_editor.set(target);
            switch_editor.set(true);
        } else {
            editor.load(target);
        }
    });
    let open_entry = Callback::new(move |row: Value| {
        let target = match relative_path(&text(&row, "path"), false) {
            Ok(path) => path,
            Err(message) => {
                context.toast(tt(context, &message), true);
                return;
            }
        };
        let kind = if row["kind"] == "symlink" {
            text(&row, "target_kind")
        } else {
            text(&row, "kind")
        };
        if kind == "directory" {
            path.set(target);
            return;
        }
        if !can("read") {
            return;
        }
        let size = row["size"].as_u64().unwrap_or(0);
        let mkind = media_kind(&target);
        if !mkind.is_empty() {
            if mkind == "csv" && size > MAX_CSV_PREVIEW_BYTES {
                context.toast(
                    tt(
                        context,
                        "CSV preview is limited to 5 MiB. Download larger files.",
                    ),
                    true,
                );
                return;
            }
            if mkind == "epub" && size > MAX_EPUB_BYTES {
                context.toast(
                    tt(
                        context,
                        "EPUB preview is limited to 64 MiB. Download larger files.",
                    ),
                    true,
                );
                return;
            }
            media_path.set(target);
            media_open.set(true);
            return;
        }
        if size > MAX_TEXT_EDITOR_BYTES as u64 {
            context.toast(
                tt(
                    context,
                    "Text editing is limited to 10 MiB. Download larger files.",
                ),
                true,
            );
            return;
        }
        open_in_editor.run(target);
    });
    let previewable_items = Signal::derive(move || {
        sorted.with(|rows| {
            rows.iter()
                .filter(|row| row["kind"] != "directory")
                .filter_map(|row| {
                    let target = relative_path(&text(row, "path"), false).ok()?;
                    (!media_kind(&target).is_empty()).then_some(target)
                })
                .collect::<Vec<_>>()
        })
    });
    let upload_files = move |files: web_sys::FileList| {
        if !can("create") || !context.can_write_area(crate::state::PeerArea::Files) {
            context.toast(
                context
                    .area_block_reason(crate::state::PeerArea::Files, true)
                    .unwrap_or_else(|| tt(context, "Upload permission is required.")),
                true,
            );
            return;
        }
        queue.add(files, &path.get_untracked(), &conflict.get_untracked());
    };
    let unload = StoredValue::new_local(web_sys::window().map(|window| {
        EventListener::new(&window, "beforeunload", move |event| {
            if editor.dirty_untracked()
                || queue
                    .rows
                    .with_untracked(|rows| rows.iter().any(|row| !row.status.terminal()))
            {
                event.prevent_default();
                let _ = js_sys::Reflect::set(
                    event.as_ref(),
                    &JsValue::from_str("returnValue"),
                    &JsValue::from_str(""),
                );
            }
        })
    }));
    on_cleanup(move || {
        pref_disposed.set_value(true);
        unload.set_value(None);
        queue.inner.update_value(|inner| inner.disposed = true);
    });
    let visible_selection = Memo::new(move |_| {
        sorted.with(|rows| {
            selected.with(|selection| {
                let checked = rows
                    .iter()
                    .filter(|row| selection.contains(&text(row, "path")))
                    .count();
                (checked, rows.len())
            })
        })
    });
    let toggle_visible = move |checked: bool| {
        selected.update(|selection| {
            for row in sorted.get_untracked() {
                let target = text(&row, "path");
                if checked {
                    selection.insert(target);
                } else {
                    selection.remove(&target);
                }
            }
        });
    };
    let entries_error = Memo::new(move |_| {
        entries
            .error
            .get()
            .map(|failure| tt(context, &failure.to_string()))
    });
    // The skeleton only replaces the listing when the current path has no listing yet (first
    // load or path change). A same-path refetch (rename, delete, save, upload, Refresh) keeps the
    // list or grid mounted and marks it `aria-busy` instead (WO-r3 B1.12). While a request is in
    // flight after a failed one, the resource still holds the old error (possibly another
    // folder's), so the skeleton replaces that stale error too (WO-r4 B1.1).
    let listing_for_path = Memo::new(move |_| {
        let current = path.get();
        entries
            .data
            .with(|data| data["path"].as_str() == Some(current.as_str()))
    });
    let browse_refreshing =
        Memo::new(move |_| search_data.with(Option::is_none) && entries.loading.get());
    // The path whose folder read failed last (WO-r5 B1.1). A failed read keeps its error until the
    // next read settles, so this tells a same-path retry (keep the callout and its focused Refresh
    // button mounted, `aria-busy`) from a stale error that belongs to another folder (skeleton).
    let failed_path = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        let failed = entries.error.with(Option::is_some);
        failed_path.set(failed.then(|| path.get_untracked()));
    });
    let error_for_path = Memo::new(move |_| {
        entries.error.with(Option::is_some)
            && failed_path.with(|failed| failed.as_deref() == Some(path.get().as_str()))
    });
    let show_skeleton = Memo::new(move |_| {
        browse_refreshing.get()
            && !error_for_path.get()
            && (!listing_for_path.get() || entries_error.with(Option::is_some))
    });
    // A failed folder read only replaces the browse listing; recursive search results come from
    // their own request and stay visible (WO-r3 B1.14).
    let show_entries_error = Memo::new(move |_| {
        !show_skeleton.get()
            && search_data.with(Option::is_none)
            && entries_error.with(Option::is_some)
    });
    let show_listing = Memo::new(move |_| !show_skeleton.get() && !show_entries_error.get());
    let listing_busy = move || browse_refreshing.get().then_some("true");
    // A same-path retry from the error callout keeps the callout mounted (WO-r5 B1.1), so it
    // shows its own feedback (WO-r6 B1.3): Refresh stays focused and focusable but busy
    // (`aria-disabled`, spinning icon, "Retrying…"), and every settled failure bumps a counter
    // that re-mounts the alert's text, so a repeated failure is announced again.
    let retrying = Memo::new(move |_| error_for_path.get() && browse_refreshing.get());
    let failed_reads = RwSignal::new(0u32);
    Effect::new(move |was_loading: Option<bool>| {
        let loading = entries.loading.get();
        if was_loading == Some(true) && !loading && entries.error.with_untracked(Option::is_some) {
            failed_reads.update(|count| *count = count.wrapping_add(1));
        }
        loading
    });
    // A retry from the error callout that succeeds unmounts the focused Refresh button; focus then
    // moves to the list region (the table, grid or empty state) instead of falling to `<body>`.
    // The region is looked up inside the frame rather than held in a tab-lifetime `NodeRef`: such
    // a ref would keep the detached Workspace body, its grid and every tile alive while another
    // sub-tab is open (WO-r9 B1.1).
    let refocus_listing = StoredValue::new(false);
    Effect::new(move |_| {
        let settled_with_error = !entries.loading.get() && entries.error.with(Option::is_some);
        let listing = show_listing.get();
        if settled_with_error {
            refocus_listing.set_value(false);
        } else if listing && refocus_listing.get_value() {
            refocus_listing.set_value(false);
            request_animation_frame(move || {
                let Some(document) = web_sys::window().and_then(|window| window.document()) else {
                    return;
                };
                let focus_lost = match document.active_element() {
                    Some(active) => {
                        !active.is_connected()
                            || document
                                .body()
                                .is_some_and(|b| active.is_same_node(Some(b.as_ref())))
                    }
                    None => true,
                };
                if !focus_lost {
                    return;
                }
                if let Some(target) = document
                    .query_selector(".af-mcb .af-mcb-body [data-mcb-list-region]")
                    .ok()
                    .flatten()
                    .and_then(|node| node.dyn_into::<web_sys::HtmlElement>().ok())
                {
                    let _ = target.focus();
                }
            });
        }
    });
    let aux_error_title =
        Memo::new(
            move |_| match (policy.error.get().is_some(), usage.error.get().is_some()) {
                (false, true) => "Couldn't load storage usage",
                (true, false) => "Couldn't load storage policy",
                (true, true) => "Couldn't load workspace details",
                (false, false) => "",
            },
        );
    let aux_errors = Memo::new(move |_| {
        let mut messages = Vec::new();
        if let Some(failure) = policy.error.get() {
            messages.push(tt(context, &failure.to_string()));
        }
        if let Some(failure) = usage.error.get() {
            let text = tt(context, &failure.to_string());
            if !messages.contains(&text) {
                messages.push(text);
            }
        }
        messages
    });
    view! {
        <div class="af-page af-files af-mcb" data-ui="v2">
            <header class="af-page-intro af-page-intro-plain">
                <div class="min-w-0">
                    <h2 class="af-page-title">
                        {move || tt(context, "Tabs.mcbrowserHeading")}
                    </h2>
                    <p class="af-page-lede">
                        {move || tt(context, "McBrowser.subtitle")}
                    </p>
                </div>
                <div class="af-actions">
                    <button
                        type="button"
                        class="af-v2-btn"
                        aria-haspopup="dialog"
                        on:click=move |_| queue.open.set(true)
                    >
                        <FxIcon name=FxIconName::ArrowUpDown />
                        <span>{move || tt(context, "Transfers")}</span>
                        <span class=move || {
                            if queue.rows.with(Vec::is_empty) {
                                "af-fx-count af-fx-count--muted"
                            } else {
                                "af-fx-count"
                            }
                        }>
                            {move || queue.rows.with(Vec::len)}
                        </span>
                    </button>
                </div>
            </header>
            <TabsBar
                id_prefix="mcbrowser"
                active=subtab
                tabs=Signal::derive(move || {
                    let mut tabs = vec![("workspace".into(), tt(context, "McBrowser.workspace"))];
                    if context.is_admin() {
                        tabs.push(("policy".into(), tt(context, "McBrowser.storagePolicy")));
                        tabs.push(("events".into(), tt(context, "McBrowser.auditEvents")));
                    }
                    tabs
                })
                icons=vec![
                    ("workspace".into(), FxIconName::Folder.paths()),
                    ("policy".into(), IconName::SlidersHorizontal.paths()),
                    ("events".into(), IconName::History.paths()),
                ]
            />
            <TabPanel id_prefix="mcbrowser" id=Signal::derive(move || subtab.get())>
                <Show when=move || subtab.get() == "workspace">
                    <CreatedShareNotice share_preview_url share_preview_name share_preview />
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
                    <Show when=move || pref_error.get().is_some()>
                        <div
                            role="alert"
                            class="af-fx-callout"
                            data-tone="warn"
                            data-testid="mcbrowser-prefs-error"
                        >
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || {
                                    tt_with(
                                        context,
                                        "Could not save workspace preferences: {error}",
                                        &[("error", &pref_error.get().unwrap_or_default())],
                                    )
                                }}
                            </span>
                            <span class="af-fx-callout-acts">
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    data-tone="warn"
                                    data-testid="mcbrowser-prefs-retry"
                                    on:click=move |_| retry_preferences()
                                >
                                    {move || tt(context, "Retry")}
                                </button>
                            </span>
                        </div>
                    </Show>
                    <Show when=move || !aux_errors.with(Vec::is_empty)>
                        <div
                            role="alert"
                            class="af-fx-callout"
                            data-tone="bad"
                            data-testid="mcbrowser-meta-error"
                        >
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-title">
                                {move || tt(context, aux_error_title.get())}
                            </span>
                            <span class="af-fx-callout-body">
                                {move || aux_errors.get().join(" · ")}
                            </span>
                        </div>
                    </Show>
                    <div class="af-v2-panel af-fx-panel">
                        <WorkspaceToolbar state=ToolbarState {
                            path,
                            filter,
                            grid,
                            sort,
                            descending,
                            tools_open,
                            search_query,
                            search_submitted,
                            search_type,
                            search_data,
                            search_busy,
                            search_error,
                            search_generation,
                            conflict,
                            selected,
                            actions,
                            share_open,
                            share_path,
                            policy,
                            sorted,
                            can_read_files,
                            refresh,
                            search: Callback::new(search),
                            upload_files: Callback::new(upload_files),
                        } />
                        <div
                            class=move || {
                                if search_data.with(Option::is_some) {
                                    "af-mcb-body af-mcb-searching"
                                } else {
                                    "af-mcb-body"
                                }
                            }
                            data-dragging=move || dragging.get().then_some("true")
                            on:dragenter=move |event: web_sys::DragEvent| {
                                event.prevent_default();
                                drag_depth.update(|d| *d = d.saturating_add(1));
                                dragging.set(true);
                            }
                            on:dragover=move |event: web_sys::DragEvent| {
                                event.prevent_default();
                                drag_depth.update(|d| *d = (*d).max(1));
                                dragging.set(true);
                            }
                            on:dragleave=move |event: web_sys::DragEvent| {
                                event.prevent_default();
                                let related = event
                                    .related_target()
                                    .and_then(|t| t.dyn_into::<web_sys::Node>().ok());
                                let next_depth =
                                    drag_depth.with_untracked(|d| d.saturating_sub(1));
                                let left_container = match related {
                                    // relatedTarget known: trust containment, reset the counter.
                                    Some(related) => event
                                        .current_target()
                                        .and_then(|t| t.dyn_into::<web_sys::Node>().ok())
                                        .is_none_or(|current| !current.contains(Some(&related))),
                                    // Safari and some boundaries report no relatedTarget: the
                                    // enter/leave counter decides, hiding only at depth 0.
                                    None => next_depth == 0,
                                };
                                if left_container {
                                    drag_depth.set(0);
                                    dragging.set(false);
                                } else {
                                    drag_depth.set(next_depth);
                                }
                            }
                            on:drop=move |event: web_sys::DragEvent| {
                                event.prevent_default();
                                drag_depth.set(0);
                                dragging.set(false);
                                if let Some(files) =
                                    event.data_transfer().and_then(|data| data.files())
                                {
                                    upload_files(files);
                                }
                            }
                        >
                            <Show when=move || dragging.get()>
                                <div class="af-fx-state af-mcb-drop-overlay" data-tone="drop">
                                    <FxIcon name=FxIconName::Upload class="af-fx-state-icon" />
                                    <h3>
                                        {move || tt(
                                            context,
                                            "Drop files here to upload to the current folder.",
                                        )}
                                    </h3>
                                    <p>
                                        {move || {
                                            let current = path.get();
                                            let folder = if current.is_empty() {
                                                tt(context, "McBrowser.workspace")
                                            } else {
                                                current.split('/').collect::<Vec<_>>().join(" / ")
                                            };
                                            tt_with(
                                                context,
                                                "They go to {folder} and appear in Transfers.",
                                                &[("folder", &folder)],
                                            )
                                        }}
                                    </p>
                                </div>
                            </Show>
                            <Show when=move || show_skeleton.get()>
                                <WorkspaceSkeleton />
                            </Show>
                            <Show when=move || show_entries_error.get()>
                                <div class="af-mcb-error" aria-busy=listing_busy>
                                    <div class="af-fx-callout" data-tone="bad" role="alert">
                                        <Icon name=IconName::CircleAlert />
                                        <span class="af-fx-callout-title">
                                            {move || tt(context, "Couldn’t load this folder")}
                                        </span>
                                        <span class="af-fx-callout-body">
                                            // Keyed on the failure count: a retry that fails
                                            // again gets a new text node (re-announced).
                                            <For
                                                each=move || [failed_reads.get()]
                                                key=|attempt| *attempt
                                                children=move |_| {
                                                    move || entries_error.get().unwrap_or_default()
                                                }
                                            />
                                        </span>
                                        <span class="af-fx-callout-acts">
                                            // Busy, not `disabled`: a disabled button drops
                                            // focus in some browsers.
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                data-tone="danger"
                                                aria-disabled=move || {
                                                    retrying.get().then_some("true")
                                                }
                                                data-busy=move || retrying.get().then_some("true")
                                                on:click=move |_| {
                                                    if retrying.get_untracked() {
                                                        return;
                                                    }
                                                    refocus_listing.set_value(true);
                                                    refresh.run(());
                                                }
                                            >
                                                <Icon name=IconName::RefreshCw />
                                                <span>
                                                    {move || {
                                                        if retrying.get() {
                                                            tt(context, "Retrying…")
                                                        } else {
                                                            tt(context, "Common.refresh")
                                                        }
                                                    }}
                                                </span>
                                            </button>
                                        </span>
                                    </div>
                                </div>
                            </Show>
                            <Show when=move || show_listing.get() && sorted.with(Vec::is_empty)>
                                <div class="af-fx-state" tabindex="-1" data-mcb-list-region="">
                                    <FxIcon name=FxIconName::FolderOpen class="af-fx-state-icon" />
                                    <h3>{move || tt(context, "No matching entries")}</h3>
                                    <p>
                                        {move || tt(
                                            context,
                                            "Create a folder, upload files, or change the search.",
                                        )}
                                    </p>
                                    <div class="af-fx-state-acts">
                                        <button
                                            type="button"
                                            class="af-v2-btn"
                                            on:click=move |_| tools_open.set(true)
                                        >
                                            <Icon name=IconName::SlidersHorizontal />
                                            <span>{move || tt(context, "Open folder tools")}</span>
                                        </button>
                                    </div>
                                </div>
                            </Show>
                            <Show when=move || {
                                show_listing.get() && !sorted.with(Vec::is_empty) && !grid.get()
                            }>
                                <div
                                    class="af-fx-scroll"
                                    tabindex="-1"
                                    data-mcb-list-region=""
                                    aria-busy=listing_busy
                                >
                                    <table class="af-fx-table">
                                        <caption class="af-fx-sr">
                                            {move || {
                                                let current = path.get();
                                                if current.is_empty() {
                                                    tt(context, "Files and folders in workspace")
                                                } else {
                                                    tt_with(
                                                        context,
                                                        "Files and folders in {path}",
                                                        &[("path", &current)],
                                                    )
                                                }
                                            }}
                                        </caption>
                                        <colgroup>
                                            <col class="c-check" />
                                            <col />
                                            <col class="c-size" />
                                            <col class="c-mod" />
                                            <col class="c-act" />
                                        </colgroup>
                                        <thead>
                                            <tr>
                                                <th class="c-check">
                                                    <label class="af-fx-hit">
                                                        <input
                                                            type="checkbox"
                                                            class="af-fx-cb"
                                                            aria-label=move || tt(context, "Select visible")
                                                            disabled=move || visible_selection.get().1 == 0
                                                            prop:checked=move || {
                                                                visible_selection.with(|(checked, total)| {
                                                                    *total > 0 && checked == total
                                                                })
                                                            }
                                                            prop:indeterminate=move || {
                                                                visible_selection.with(|(checked, total)| {
                                                                    *checked > 0 && checked < total
                                                                })
                                                            }
                                                            on:change=move |event| {
                                                                toggle_visible(event_target_checked(&event))
                                                            }
                                                        />
                                                    </label>
                                                </th>
                                                <th
                                                    class="c-name"
                                                    aria-sort=move || {
                                                        if sort.get() == "name" {
                                                            if descending.get() {
                                                                "descending"
                                                            } else {
                                                                "ascending"
                                                            }
                                                        } else {
                                                            "none"
                                                        }
                                                    }
                                                >
                                                    <button
                                                        type="button"
                                                        class="af-mcb-sort-btn"
                                                        on:click=move |_| {
                                                            if sort.get_untracked() == "name" {
                                                                descending.update(|d| *d = !*d);
                                                            } else {
                                                                sort.set("name".to_owned());
                                                                descending.set(false);
                                                            }
                                                        }
                                                    >
                                                        <span>{move || tt(context, "Name")}</span>
                                                        <Show when=move || sort.get() == "name">
                                                            {move || {
                                                                if descending.get() {
                                                                    view! { <FxIcon name=FxIconName::ArrowDown /> }.into_any()
                                                                } else {
                                                                    view! { <Icon name=IconName::ArrowUp /> }.into_any()
                                                                }
                                                            }}
                                                        </Show>
                                                    </button>
                                                </th>
                                                <th class="c-size">{move || tt(context, "Size")}</th>
                                                <th class="c-mod">{move || tt(context, "Modified")}</th>
                                                <th class="c-act">
                                                    <span class="af-fx-sr">
                                                        {move || tt(context, "Common.download")}
                                                    </span>
                                                </th>
                                            </tr>
                                        </thead>
                                        <tbody>
                                            <For
                                                each=move || sorted.get()
                                                key=move |row| (
                                                    context.active_server_id.get(),
                                                    text(row, "path"),
                                                    row["size"].as_u64().unwrap_or(0),
                                                    text(row, "modified"),
                                                )
                                                children=move |row| {
                                                    view! {
                                                        <EntryRow
                                                            row
                                                            selected
                                                            policy
                                                            search_data
                                                            search_query=search_submitted
                                                            open_entry
                                                        />
                                                    }
                                                }
                                            />
                                        </tbody>
                                    </table>
                                </div>
                            </Show>
                            <Show when=move || {
                                show_listing.get() && !sorted.with(Vec::is_empty) && grid.get()
                            }>
                                <div class="af-mcb-grid-head">
                                    <label class="af-fx-hit">
                                        <input
                                            type="checkbox"
                                            class="af-fx-cb"
                                            aria-label=move || tt(context, "Select visible")
                                            disabled=move || visible_selection.get().1 == 0
                                            prop:checked=move || {
                                                visible_selection.with(|(checked, total)| {
                                                    *total > 0 && checked == total
                                                })
                                            }
                                            prop:indeterminate=move || {
                                                visible_selection.with(|(checked, total)| {
                                                    *checked > 0 && checked < total
                                                })
                                            }
                                            on:change=move |event| {
                                                toggle_visible(event_target_checked(&event))
                                            }
                                        />
                                    </label>
                                    <span class="af-mcb-grid-head-lbl" aria-hidden="true">
                                        {move || tt(context, "Select visible")}
                                    </span>
                                </div>
                                <div
                                    class="af-mcb-grid"
                                    use:track_grid
                                    tabindex="-1"
                                    data-mcb-list-region=""
                                    aria-busy=listing_busy
                                >
                                    <For
                                        each=move || sorted.get()
                                        key=move |row| (
                                            context.active_server_id.get(),
                                            text(row, "path"),
                                            row["size"].as_u64().unwrap_or(0),
                                            text(row, "modified"),
                                        )
                                        children=move |row| {
                                            view! {
                                                <EntryTile
                                                    row
                                                    selected
                                                    policy
                                                    search_data
                                                    search_query=search_submitted
                                                    open_entry
                                                />
                                            }
                                        }
                                    />
                                </div>
                            </Show>
                        </div>
                        <WorkspaceFooter
                            sorted
                            usage
                            counts_known=Signal::derive(move || {
                                can_read_files.get() && show_listing.get()
                            })
                        />
                    </div>
                    <OperationResults actions />
                </Show>
                <Show when=move || context.is_admin() && subtab.get() == "policy">
                    <PolicyAdmin />
                </Show>
                <Show when=move || context.is_admin() && subtab.get() == "events">
                    <EventsAdmin />
                </Show>
            </TabPanel>
            <TransferPanel queue />
            <EditorPanel
                editor
                editor_theme
                readonly=Signal::derive(move || {
                    !can("modify") || !context.can_write_area(crate::state::PeerArea::Files)
                })
            />
            <MediaPreview
                open=media_open
                path=media_path
                items=previewable_items
                can_download=Signal::derive(move || can("download"))
                on_edit=open_in_editor
            />
            <ActionsDialog actions />
            <ShareCreateModal
                open=share_open
                initial_path=share_path
                on_created=Callback::new(move |row| {
                    if let Some(url) =
                        crate::tabs::fileshare::share_url_for_context_untracked(context, &row)
                    {
                        let created_path = text(&row, "path");
                        let name = if created_path.is_empty() {
                            leaf(&share_path.get_untracked()).to_owned()
                        } else {
                            leaf(&created_path).to_owned()
                        };
                        share_preview_name.set(name);
                        share_preview_url.set(url);
                    }
                    refresh.run(());
                })
            />
            <Modal open=share_preview title="Public share">
                <ShareLinkDetails url=share_preview_url />
            </Modal>
            <ConfirmDialog
                open=switch_editor
                title="Discard unsaved changes?"
                message="Opening another file will discard the current unsaved draft."
                busy=editor.saving
                on_confirm=Callback::new(move |()| {
                    editor.content.set(editor.baseline.get_untracked());
                    switch_editor.set(false);
                    editor.load(pending_editor.get_untracked());
                })
            />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_names_reject_traversal_and_reserved_upload_paths() {
        assert_eq!(
            name_path("documents", "report.pdf").unwrap(),
            "documents/report.pdf"
        );
        for name in [
            "..",
            ".",
            "nested/file",
            "bad\\name",
            ".af-upload-tmp.secret",
            "",
        ] {
            assert!(name_path("documents", name).is_err(), "{name}");
        }
        assert_eq!(parent("documents/report.pdf"), "documents");
        assert_eq!(leaf("documents/report.pdf"), "report.pdf");
    }

    #[test]
    fn preview_kinds_recognize_pdfs_without_treating_markup_as_media() {
        assert_eq!(media_kind("Reports/ANNUAL.PDF"), "pdf");
        assert_eq!(media_kind("photo.avif"), "image");
        assert_eq!(media_kind("movie.mkv"), "video");
        assert_eq!(media_kind("track.flac"), "audio");
        assert_eq!(media_kind("metrics/export.csv"), "csv");
        assert_eq!(media_kind("metrics/export.TSV"), "csv");
        assert_eq!(media_kind("books/manual.epub"), "epub");
        assert_eq!(media_kind("document.html"), "");
        assert_eq!(media_kind("README"), "");
    }

    #[test]
    fn mcbrowser_subtab_resolution_gates_admin_routes() {
        assert_eq!(resolve_mcbrowser_subtab("policy", true), "policy");
        assert_eq!(resolve_mcbrowser_subtab("events", true), "events");
        assert_eq!(resolve_mcbrowser_subtab("policy", false), "workspace");
        assert_eq!(resolve_mcbrowser_subtab("events", false), "workspace");
        assert_eq!(resolve_mcbrowser_subtab("unknown", true), "workspace");
    }

    #[test]
    fn tus_checksum_encoding_and_retryable_transfer_states_are_stable() {
        assert_eq!(base64(&[]), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert!(TransferStatus::Completed.terminal());
        assert!(TransferStatus::Cancelled.terminal());
        assert!(!TransferStatus::Uncertain.terminal());
        assert!(!TransferStatus::Paused.terminal());
        assert!(!TransferStatus::Failed.terminal());
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn grid_thumbnail_and_download_urls_route_active_peer_and_preserve_local() {
        let _guard = ActiveServerGuard::new(None);
        assert_eq!(
            mcbrowser_preview_thumb_url_encoded("gallery%2Fshot%201.png"),
            "/api/v1/auth/mcbrowser/preview/thumb?path=gallery%2Fshot%201.png"
        );
        assert_eq!(
            mcbrowser_download_url_encoded("gallery%2Fshot%201.png"),
            "/api/v1/auth/mcbrowser/download?path=gallery%2Fshot%201.png"
        );

        af_web_core::api::set_active_server(Some("media-2".into()));
        assert_eq!(
            mcbrowser_preview_thumb_url_encoded("gallery%2Fshot%201.png"),
            "/api/v1/peers/media-2/auth/mcbrowser/preview/thumb?path=gallery%2Fshot%201.png"
        );
        assert_eq!(
            mcbrowser_download_url_encoded("gallery%2Fshot%201.png"),
            "/api/v1/peers/media-2/auth/mcbrowser/download?path=gallery%2Fshot%201.png"
        );
    }
}
