use super::*;
#[derive(Clone, Copy)]
pub(super) struct ToolbarState {
    pub(super) path: RwSignal<String>,
    pub(super) filter: RwSignal<String>,
    pub(super) grid: RwSignal<bool>,
    pub(super) sort: RwSignal<String>,
    pub(super) descending: RwSignal<bool>,
    pub(super) search_query: RwSignal<String>,
    pub(super) search_type: RwSignal<String>,
    pub(super) search_data: RwSignal<Option<Value>>,
    pub(super) search_busy: RwSignal<bool>,
    pub(super) search_error: RwSignal<String>,
    pub(super) search_generation: RwSignal<u64>,
    pub(super) conflict: RwSignal<String>,
    pub(super) selected: RwSignal<BTreeSet<String>>,
    pub(super) actions: Actions,
    pub(super) share_open: RwSignal<bool>,
    pub(super) share_path: RwSignal<String>,
    pub(super) file_input: NodeRef<leptos::html::Input>,
    pub(super) policy: ApiResource,
    pub(super) usage: ApiResource,
    pub(super) sorted: Memo<Vec<Value>>,
    pub(super) search: Callback<web_sys::SubmitEvent>,
    pub(super) upload_files: Callback<web_sys::FileList>,
}
#[component]
pub(super) fn WorkspaceToolbar(state: ToolbarState) -> impl IntoView {
    let context = app();
    let ToolbarState {
        path,
        filter,
        grid,
        sort,
        descending,
        search_query,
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
        file_input,
        policy,
        usage,
        sorted,
        search,
        upload_files,
    } = state;
    let can = move |permission: &str| {
        crate::tabs::contracts::decode::<crate::tabs::contracts::McBrowserPolicy>(
            &policy.data.get(),
        )
        .permissions
        .get(permission)
        .copied()
        .unwrap_or(false)
    };
    let run_selected = move |kind: &str| {
        actions.show(
            kind,
            selected.with_untracked(|selection| selection.iter().cloned().collect()),
            path.get_untracked(),
        )
    };
    let tools_open = RwSignal::new(false);
    let recursive_open = RwSignal::new(false);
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
    let clear_recursive = move || {
        search_generation.update(|generation| *generation += 1);
        if search_data.with_untracked(Option::is_some) {
            selected.set(BTreeSet::new());
        }
        search_busy.set(false);
        search_data.set(None);
        search_error.set(String::new());
        search_query.set(String::new());
        search_type.set(String::new());
    };
    view! {
        <div class="flex flex-wrap gap-2 items-center">
            <div class="flex-1 min-w-32">
                <SearchInput value=filter placeholder=Signal::derive(move || tt(context,
                    if search_data.with(Option::is_some) { "McBrowser.filterResults" } else { "McBrowser.folderSearch" }
                )) />
            </div>
            <button
                type="button"
                class="af-btn-primary"
                disabled=move || {
                    !can("create") || !context.can_write_area(crate::state::PeerArea::Files)
                }
                title=move || {
                    context
                        .area_block_reason(crate::state::PeerArea::Files, true)
                        .unwrap_or_default()
                }
                on:click=move |_| {
                    if let Some(input) = file_input.get() {
                        input.click();
                    }
                }
            >
                {move || tt(context, "McBrowser.uploadFiles")}
            </button>
            <input
                node_ref=file_input
                type="file"
                multiple
                class="hidden"
                aria-label=move || tt(context, "Choose files to upload")
                on:change=move |event| {
                    let input = event_target::<web_sys::HtmlInputElement>(&event);
                    if let Some(files) = input.files() {
                        upload_files.run(files);
                    }
                    input.set_value("");
                }
            />
        </div>
        <div class="af-actions my-1">
            <button type="button" class="af-btn" aria-expanded=move || recursive_open.get().to_string()
                aria-controls="mcbrowser-recursive-search"
                on:click=move |_| {
                    if recursive_open.get_untracked() { clear_recursive(); }
                    recursive_open.update(|open| *open = !*open);
                }>
                {move || tt(context, "McBrowser.recursiveSearch")}
            </button>
            <button type="button" class="af-btn" aria-expanded=move || tools_open.get().to_string()
                aria-controls="mcbrowser-folder-tools" on:click=move |_| tools_open.update(|open| *open = !*open)>
                {move || tt(context, "McBrowser.folderTools")}
            </button>
            <label class="af-file-select gap-2 text-xs">
                <input
                    type="checkbox"
                    disabled=move || visible_selection.get().1 == 0
                    prop:checked=move || visible_selection.with(|(checked, total)| *total > 0 && checked == total)
                    prop:indeterminate=move || visible_selection.with(|(checked, total)| *checked > 0 && checked < total)
                    on:change=move |event| {
                        let checked = event_target_checked(&event);
                        selected
                            .update(|selection| {
                                for row in sorted.get_untracked() {
                                    let target = text(&row, "path");
                                    if checked {
                                        selection.insert(target);
                                    } else {
                                        selection.remove(&target);
                                    }
                                }
                            });
                    }
                />
                {move || tt(context, "Select visible")}
            </label>
        </div>
        <div id="mcbrowser-recursive-search" hidden=move || !recursive_open.get()>
            <form class="flex flex-wrap gap-2 mb-3" on:submit=move |event| search.run(event)>
                <div class="w-full basis-full sm:w-auto sm:basis-auto sm:flex-1 min-w-0">
                    <SearchInput
                        value=search_query
                        placeholder="FlowAI: find PDFs modified this week…"
                    />
                </div>
                <select
                    aria-label=move || tt(context, "Search entry type")
                    class="af-input"
                    prop:value=move || search_type.get()
                    on:change=move |event| search_type.set(event_target_value(&event))
                >
                    <option value="">{move || tt(context, "All types")}</option>
                    <option value="file">{move || tt(context, "Files")}</option>
                    <option value="directory">{move || tt(context, "Directories")}</option>
                </select>
                <div class="af-actions af-actions-end basis-full sm:basis-auto sm:ml-3">
                    <button
                        type="submit"
                        class="af-btn"
                        data-tone="accent"
                        disabled=move || {
                            search_busy.get() || search_query.get().trim().is_empty() || !can("read")
                        }
                    >
                        {move || {
                            if search_busy.get() {
                                tt(context, "McBrowser.searching")
                            } else {
                                tt(context, "McBrowser.searchRecursively")
                            }
                        }}
                    </button>
                    <button
                        type="button"
                        class="af-btn"
                        on:click=move |_| clear_recursive()
                    >
                        {move || tt(context, "McBrowser.clearSearch")}
                    </button>
                </div>
            </form>
            <p class="text-xs text-slate-300 mb-3">
                {move || {
                    search_data
                        .get()
                        .and_then(|data| { data["ai_interpretation"].as_str().map(str::to_owned) })
                }}
            </p>
            <Show when=move || { search_data.get().is_some_and(|data| data["truncated"] == true) }>
                <p class="af-notice af-notice-warn text-xs">
                    {move || tt(context, "Search results were truncated. Narrow the query.")}
                </p>
            </Show>
            <p role="alert" class="text-sm text-rose-300">
                {move || tt(context, &search_error.get())}
            </p>
        </div>
        <div id="mcbrowser-folder-tools" hidden=move || !tools_open.get()>
            <div class="flex flex-wrap items-center gap-2 my-2">
                <button
                    type="button"
                    class="af-btn"
                    disabled=move || {
                        !can("create")
                            || actions.busy.get()
                            || !context.can_write_area(crate::state::PeerArea::Files)
                    }
                    title=move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Files, true)
                            .unwrap_or_default()
                    }
                    on:click=move |_| actions.show("folder", vec![], path.get_untracked())
                >
                    {move || tt(context, "McBrowser.newFolder")}
                </button>
                <button
                    type="button"
                    class="af-btn"
                    disabled=move || {
                        !can("create")
                            || actions.busy.get()
                            || !context.can_write_area(crate::state::PeerArea::Files)
                    }
                    title=move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Files, true)
                            .unwrap_or_default()
                    }
                    on:click=move |_| actions.show("file", vec![], path.get_untracked())
                >
                    {move || tt(context, "McBrowser.newFile")}
                </button>
                <div class="af-segmented">
                    <button
                        type="button"
                        class="af-tab"
                        aria-pressed=move || (!grid.get()).to_string()
                        on:click=move |_| grid.set(false)
                    >
                        {move || tt(context, "McBrowser.list")}
                    </button>
                    <button
                        type="button"
                        class="af-tab"
                        aria-pressed=move || grid.get().to_string()
                        on:click=move |_| grid.set(true)
                    >
                        {move || tt(context, "McBrowser.grid")}
                    </button>
                </div>
                <label class="inline-flex items-center gap-2 text-xs text-slate-400">
                    {move || tt(context, "Sort")}
                    <select
                        class="af-input"
                        prop:value=move || sort.get()
                        on:change=move |event| sort.set(event_target_value(&event))
                    >
                        <option value="name">{move || tt(context, "Name")}</option>
                        <option value="size">{move || tt(context, "Size")}</option>
                        <option value="modified">{move || tt(context, "Modified")}</option>
                        <option value="kind">{move || tt(context, "Type")}</option>
                    </select>
                </label>
                <button
                    type="button"
                    class="af-btn af-flush-end"
                    on:click=move |_| descending.update(|value| *value = !*value)
                >
                    {move || {
                        if descending.get() {
                            tt(context, "McBrowser.descending")
                        } else {
                            tt(context, "McBrowser.ascending")
                        }
                    }}
                </button>
                <label class="inline-flex flex-wrap items-center gap-2 text-xs">
                    {move || tt(context, "Large upload conflicts")}
                    <select
                        class="af-input max-w-full"
                        prop:value=move || conflict.get()
                        on:change=move |event| conflict.set(event_target_value(&event))
                    >
                        <option value="error">{move || tt(context, "Reject existing")}</option>
                        <option value="skip">{move || tt(context, "Skip existing")}</option>
                        <option value="overwrite">{move || tt(context, "Overwrite")}</option>
                        <option value="resume">{move || tt(context, "Resume existing")}</option>
                    </select>
                </label>
            </div>
            <p class="text-sm text-slate-300">
                {move || {
                    let data = usage.data.get();
                    if usage.loading.get() {
                        tt(context, "Loading quota…")
                    } else if usage.error.get().is_some() {
                        tt(context, "Quota unavailable")
                    } else {
                        let used = data["used_bytes"].as_u64().unwrap_or(0);
                        let quota = data["quota_bytes"].as_u64().unwrap_or(0);
                        tt_with(
                            context,
                            "{used} used / {total} · {status}",
                            &[
                                ("used", &bytes(used)),
                                (
                                    "total",
                                    &if quota == 0 {
                                        tt(context, "Unlimited")
                                    } else {
                                        bytes(quota)
                                    },
                                ),
                                (
                                    "status",
                                    &crate::tabs::l10n::fmt_label(&tt(context, &text(&data, "status"))),
                                ),
                            ],
                        )
                    }
                }}
            </p>
            <progress
                class="w-full"
                aria-label=move || tt(context, "Storage quota used")
                max="100"
                value=move || {
                    let data = usage.data.get();
                    let quota = data["quota_bytes"].as_u64().unwrap_or(0);
                    if quota == 0 {
                        0.0
                    } else {
                        (data["used_bytes"].as_u64().unwrap_or(0) as f64 / quota as f64
                            * 100.0)
                            .min(100.0)
                    }
                }
            />
        </div>
        <Show when=move || !selected.with(BTreeSet::is_empty)>
            <div class="flex flex-wrap gap-2 my-2 items-center">
                <span class="text-xs text-slate-400 tabular-nums mr-6">
                    {move || tt_with(
                        context,
                        "{count} selected",
                        &[("count", &selected.with(BTreeSet::len).to_string())],
                    )}
                </span>
                <div class="af-actions">
                    {["rename", "move", "copy", "delete", "archive", "extract", "checksums", "info"]
                        .into_iter()
                        .map(|kind| {
                            let requires_write = actions::action_requires_files_write(kind);
                            view! {
                                <button
                                    type="button"
                                    class="af-btn"
                                    data-tone=(kind == "delete").then_some("danger")
                                    disabled=move || {
                                        let count = selected.with(BTreeSet::len);
                                        count == 0 || actions.busy.get()
                                            || (requires_write
                                                && !context.can_write_area(crate::state::PeerArea::Files))
                                            || (!requires_write
                                                && !context.can_read_area(crate::state::PeerArea::Files))
                                            || (matches!(kind, "rename" | "extract" | "checksums" | "info")
                                                && count != 1)
                                            || !match kind {
                                                "rename" | "move" => can("rename"),
                                                "copy" => can("read") && can("create"),
                                                "delete" => can("delete"),
                                                "archive" => {
                                                    can("execute") && can("read") && can("create")
                                                        && can("download")
                                                }
                                                "extract" => can("execute") && can("read") && can("create"),
                                                "checksums" => can("execute") && can("read"),
                                                _ => can("read"),
                                            }
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(
                                                crate::state::PeerArea::Files,
                                                requires_write,
                                            )
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| run_selected(kind)
                                >
                                    {move || action_label(context, kind)}
                                </button>
                            }
                        })
                        .collect_view()}
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || {
                            selected.with(BTreeSet::len) != 1
                                || !can("share")
                                || !context.can_write_area(crate::state::PeerArea::Files)
                                || !crate::tabs::fileshare::share_origin_available(context)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Files, true)
                                .or_else(|| crate::tabs::fileshare::share_origin_block_reason(context))
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if !context.can_write_area(crate::state::PeerArea::Files)
                                || !crate::tabs::fileshare::share_origin_available_untracked(context)
                            {
                                return;
                            }
                            share_path
                                .set(
                                    selected
                                        .with_untracked(|selection| {
                                            selection.first().cloned().unwrap_or_default()
                                        }),
                                );
                            share_open.set(true);
                        }
                    >
                        {move || tt(context, "Share…")}
                    </button>
                </div>
            </div>
        </Show>
    }
}
