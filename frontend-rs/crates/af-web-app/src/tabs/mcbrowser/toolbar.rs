use super::*;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_ui::{Icon, IconName};

#[derive(Clone, Copy)]
pub(super) struct ToolbarState {
    pub(super) path: RwSignal<String>,
    pub(super) filter: RwSignal<String>,
    pub(super) grid: RwSignal<bool>,
    pub(super) sort: RwSignal<String>,
    pub(super) descending: RwSignal<bool>,
    pub(super) tools_open: RwSignal<bool>,
    pub(super) search_query: RwSignal<String>,
    pub(super) search_submitted: RwSignal<String>,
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
    pub(super) policy: ApiResource,
    pub(super) sorted: Memo<Vec<Value>>,
    pub(super) can_read_files: Signal<bool>,
    pub(super) refresh: Callback<()>,
    pub(super) search: Callback<web_sys::SubmitEvent>,
    pub(super) upload_files: Callback<web_sys::FileList>,
}

/// The search caption split around `{query}` (with `{folder}` substituted on both sides), or the
/// whole caption as plain text when a translation lacks `{query}`.
#[derive(Debug, PartialEq, Eq)]
enum ScopeCaption {
    Query {
        before: String,
        query: String,
        after: String,
    },
    Plain(String),
}

fn scope_caption_parts(template: &str, query: &str, folder: &str) -> ScopeCaption {
    match template.split_once("{query}") {
        Some((before, after)) => ScopeCaption::Query {
            before: before.replace("{folder}", folder),
            query: query.to_owned(),
            after: after.replace("{folder}", folder),
        },
        None => ScopeCaption::Plain(template.replace("{folder}", folder)),
    }
}

/// The search caption: `{query}` becomes `<strong>`, `{folder}` plain text. A translation that
/// lacks `{query}` falls back to plain text with both values substituted.
fn scope_caption(template: &str, query: &str, folder: &str) -> AnyView {
    match scope_caption_parts(template, query, folder) {
        ScopeCaption::Query {
            before,
            query,
            after,
        } => view! { {before}<strong>{query}</strong>{after} }.into_any(),
        ScopeCaption::Plain(text) => view! { {text} }.into_any(),
    }
}

fn action_icon(kind: &str) -> AnyView {
    match kind {
        "rename" => view! { <FxIcon name=FxIconName::TextCursor /> }.into_any(),
        "move" => view! { <FxIcon name=FxIconName::FolderInput /> }.into_any(),
        "copy" => view! { <Icon name=IconName::Copy /> }.into_any(),
        "archive" => view! { <FxIcon name=FxIconName::Archive /> }.into_any(),
        "extract" => view! { <FxIcon name=FxIconName::FolderOpen /> }.into_any(),
        "checksums" => view! { <FxIcon name=FxIconName::Hash /> }.into_any(),
        "info" => view! { <FxIcon name=FxIconName::Info /> }.into_any(),
        "delete" => view! { <Icon name=IconName::Trash /> }.into_any(),
        _ => view! { <FxIcon name=FxIconName::File /> }.into_any(),
    }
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
        search,
        upload_files,
    } = state;
    // Created here, inside the Workspace sub-tab, so it is disposed with the toolbar: a
    // tab-lifetime ref would keep the detached Workspace (and every tile) alive while
    // "Audit events" or "Storage policy" is open.
    let file_input = NodeRef::<leptos::html::Input>::new();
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
    let recursive_open = RwSignal::new(false);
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
    let render_action_btn = move |kind: &'static str, danger: bool| {
        let requires_write = actions::action_requires_files_write(kind);
        view! {
            <button
                type="button"
                class="af-v2-btn af-v2-btn--sm"
                data-variant=(!danger).then_some("ghost")
                data-tone=danger.then_some("danger")
                disabled=move || {
                    let count = selected.with(BTreeSet::len);
                    count == 0
                        || actions.busy.get()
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
                                can("execute") && can("read") && can("create") && can("download")
                            }
                            "extract" => can("execute") && can("read") && can("create"),
                            "checksums" => can("execute") && can("read"),
                            _ => can("read"),
                        }
                }
                title=move || {
                    context
                        .area_block_reason(crate::state::PeerArea::Files, requires_write)
                        .unwrap_or_default()
                }
                on:click=move |_| run_selected(kind)
            >
                {action_icon(kind)}
                <span class="af-fx-btn-lbl">{move || action_label(context, kind)}</span>
            </button>
        }
    };
    let ai_interpretation = Memo::new(move |_| {
        search_data.with(|data| {
            data.as_ref()
                .and_then(|d| d["ai_interpretation"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    });

    view! {
        <div class="af-fx-bar">
            <WorkspaceBreadcrumbs path />
            <div class="af-fx-tools">
                <div class="af-mcb-search">
                    <SearchInput
                        value=filter
                        placeholder=Signal::derive(move || {
                            tt(
                                context,
                                if search_data.with(Option::is_some) {
                                    "McBrowser.filterResults"
                                } else {
                                    "McBrowser.folderSearch"
                                },
                            )
                        })
                    />
                </div>
                <button
                    type="button"
                    class="af-v2-btn"
                    aria-expanded=move || recursive_open.get().to_string()
                    aria-controls="mcbrowser-recursive-search"
                    title=move || tt(context, "McBrowser.recursiveSearch")
                    on:click=move |_| {
                        if recursive_open.get_untracked() {
                            clear_recursive();
                        }
                        recursive_open.update(|open| *open = !*open);
                    }
                >
                    <Icon name=IconName::Sparkles />
                    <span class="af-fx-btn-lbl">
                        {move || tt(context, "McBrowser.recursiveSearch")}
                    </span>
                </button>
                <button
                    type="button"
                    class="af-v2-btn"
                    aria-expanded=move || tools_open.get().to_string()
                    aria-controls="mcbrowser-folder-tools"
                    title=move || tt(context, "McBrowser.folderTools")
                    on:click=move |_| tools_open.update(|open| *open = !*open)
                >
                    <Icon name=IconName::SlidersHorizontal />
                    <span class="af-fx-btn-lbl">
                        {move || tt(context, "McBrowser.folderTools")}
                    </span>
                </button>
                <span class="af-fx-vsep" aria-hidden="true"></span>
                <button
                    type="button"
                    class="af-v2-icon-btn"
                    disabled=move || path.with(String::is_empty)
                    aria-label=move || tt(context, "Common.up")
                    title=move || tt(context, "Common.up")
                    on:click=move |_| path.set(parent(&path.get_untracked()).to_owned())
                >
                    <FxIcon name=FxIconName::CornerUpLeft />
                </button>
                <button
                    type="button"
                    class="af-v2-icon-btn"
                    disabled=move || !can_read_files.get()
                    aria-label=move || tt(context, "Refresh")
                    title=move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_else(|| tt(context, "Common.refresh"))
                    }
                    on:click=move |_| refresh.run(())
                >
                    <Icon name=IconName::RefreshCw />
                </button>
                <button
                    type="button"
                    class="af-v2-btn-primary"
                    disabled=move || {
                        !can("create") || !context.can_write_area(crate::state::PeerArea::Files)
                    }
                    title=move || {
                        context
                            .area_block_reason(crate::state::PeerArea::Files, true)
                            .unwrap_or_else(|| tt(context, "McBrowser.uploadFiles"))
                    }
                    on:click=move |_| {
                        if let Some(input) = file_input.get() {
                            input.click();
                        }
                    }
                >
                    <FxIcon name=FxIconName::Upload />
                    <span class="af-fx-btn-lbl">
                        {move || tt(context, "McBrowser.uploadFiles")}
                    </span>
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
        </div>

        <div
            id="mcbrowser-recursive-search"
            class="af-fx-strip"
            hidden=move || !recursive_open.get()
        >
            <form class="af-mcb-ai-search" on:submit=move |event| search.run(event)>
                <label class="af-v2-input-wrap af-mcb-ai-input">
                    <Icon name=IconName::Sparkles />
                    <input
                        type="search"
                        aria-label=move || tt(context, "McBrowser.recursiveSearch")
                        placeholder="FlowAI: find PDFs modified this week…"
                        prop:value=move || search_query.get()
                        on:input=move |event| search_query.set(event_target_value(&event))
                    />
                </label>
                <select
                    aria-label=move || tt(context, "Search entry type")
                    class="af-fx-select"
                    prop:value=move || search_type.get()
                    on:change=move |event| search_type.set(event_target_value(&event))
                >
                    <option value="">{move || tt(context, "All types")}</option>
                    <option value="file">{move || tt(context, "Files")}</option>
                    <option value="directory">{move || tt(context, "Directories")}</option>
                </select>
                <button
                    type="submit"
                    class="af-v2-btn"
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
                    class="af-v2-btn"
                    data-variant="ghost"
                    on:click=move |_| clear_recursive()
                >
                    {move || tt(context, "McBrowser.clearSearch")}
                </button>
            </form>
            <Show when=move || ai_interpretation.with(Option::is_some)>
                <p class="af-mcb-interp">
                    <Icon name=IconName::Sparkles />
                    <span>{move || ai_interpretation.get().unwrap_or_default()}</span>
                </p>
            </Show>
            <Show when=move || search_data.with(|data| data.as_ref().is_some_and(|d| d["truncated"] == true))>
                <p class="af-mcb-trunc" role="status">
                    <Icon name=IconName::CircleAlert />
                    <span>{move || tt(context, "Search results were truncated. Narrow the query.")}</span>
                </p>
            </Show>
            <Show when=move || !search_error.with(String::is_empty)>
                <div class="af-fx-callout" data-tone="bad" role="alert">
                    <Icon name=IconName::CircleAlert />
                    <span class="af-fx-callout-body">
                        {move || tt(context, &search_error.get())}
                    </span>
                </div>
            </Show>
        </div>

        <div
            id="mcbrowser-folder-tools"
            class="af-fx-strip"
            hidden=move || !tools_open.get()
        >
            <div class="af-mcb-tool-groups">
                <div class="af-mcb-tg">
                    <span class="af-mcb-tg-label">{move || tt(context, "Create")}</span>
                    <div class="af-mcb-tg-row">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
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
                            <FxIcon name=FxIconName::FolderPlus />
                            <span>{move || tt(context, "McBrowser.newFolder")}</span>
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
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
                            <FxIcon name=FxIconName::File />
                            <span>{move || tt(context, "McBrowser.newFile")}</span>
                        </button>
                    </div>
                </div>

                <div class="af-mcb-tg">
                    <span class="af-mcb-tg-label">{move || tt(context, "View")}</span>
                    <div class="af-mcb-tg-row">
                        <div class="af-fx-mini-seg">
                            <button
                                type="button"
                                aria-pressed=move || (!grid.get()).to_string()
                                on:click=move |_| grid.set(false)
                            >
                                <FxIcon name=FxIconName::List />
                                <span>{move || tt(context, "McBrowser.list")}</span>
                            </button>
                            <button
                                type="button"
                                aria-pressed=move || grid.get().to_string()
                                on:click=move |_| grid.set(true)
                            >
                                <FxIcon name=FxIconName::LayoutGrid />
                                <span>{move || tt(context, "McBrowser.grid")}</span>
                            </button>
                        </div>
                    </div>
                </div>

                <div class="af-mcb-tg">
                    <label class="af-mcb-tg-label" for="mcbrowser-sort-select">
                        {move || tt(context, "Sort")}
                    </label>
                    <div class="af-mcb-tg-row">
                        <span class="af-fx-select-wrap af-fx-ed-select-wrap">
                            <span class="af-fx-select-sizer af-fx-select-sizer--sm" aria-hidden="true">
                                {move || match sort.get().as_str() {
                                    "size" => tt(context, "Size"),
                                    "modified" => tt(context, "Modified"),
                                    "kind" => tt(context, "Type"),
                                    _ => tt(context, "Name"),
                                }}
                            </span>
                            <select
                                id="mcbrowser-sort-select"
                                class="af-fx-select af-fx-select--sm af-fx-ed-select"
                                prop:value=move || sort.get()
                                on:change=move |event| sort.set(event_target_value(&event))
                            >
                                <option value="name">{move || tt(context, "Name")}</option>
                                <option value="size">{move || tt(context, "Size")}</option>
                                <option value="modified">{move || tt(context, "Modified")}</option>
                                <option value="kind">{move || tt(context, "Type")}</option>
                            </select>
                        </span>
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
                            on:click=move |_| descending.update(|value| *value = !*value)
                        >
                            {move || {
                                if descending.get() {
                                    view! { <FxIcon name=FxIconName::ArrowDown /> }.into_any()
                                } else {
                                    view! { <Icon name=IconName::ArrowUp /> }.into_any()
                                }
                            }}
                            <span>
                                {move || {
                                    if descending.get() {
                                        tt(context, "McBrowser.descending")
                                    } else {
                                        tt(context, "McBrowser.ascending")
                                    }
                                }}
                            </span>
                        </button>
                    </div>
                </div>

                <div class="af-mcb-tg">
                    <label class="af-mcb-tg-label" for="mcbrowser-conflict-select">
                        {move || tt(context, "Large upload conflicts")}
                    </label>
                    <div class="af-mcb-tg-row">
                        <span class="af-fx-select-wrap af-fx-ed-select-wrap">
                            <span class="af-fx-select-sizer af-fx-select-sizer--sm" aria-hidden="true">
                                {move || match conflict.get().as_str() {
                                    "skip" => tt(context, "Skip existing"),
                                    "overwrite" => tt(context, "Overwrite"),
                                    "resume" => tt(context, "Resume existing"),
                                    _ => tt(context, "Reject existing"),
                                }}
                            </span>
                            <select
                                id="mcbrowser-conflict-select"
                                class="af-fx-select af-fx-select--sm af-fx-ed-select"
                                prop:value=move || conflict.get()
                                on:change=move |event| conflict.set(event_target_value(&event))
                            >
                                <option value="error">{move || tt(context, "Reject existing")}</option>
                                <option value="skip">{move || tt(context, "Skip existing")}</option>
                                <option value="overwrite">{move || tt(context, "Overwrite")}</option>
                                <option value="resume">
                                    {move || tt(context, "Resume existing")}
                                </option>
                            </select>
                        </span>
                    </div>
                </div>
            </div>
        </div>

        <Show when=move || !selected.with(BTreeSet::is_empty)>
            <div class="af-fx-selbar">
                <span class="af-fx-selbar-count">
                    {move || {
                        tt_with(
                            context,
                            "{count} selected",
                            &[("count", &selected.with(BTreeSet::len).to_string())],
                        )
                    }}
                </span>
                <div class="af-fx-selbar-actions">
                    <span class="af-fx-group">
                        {render_action_btn("rename", false)}
                        {render_action_btn("move", false)}
                        {render_action_btn("copy", false)}
                    </span>
                    <span class="af-fx-vsep" aria-hidden="true"></span>
                    <span class="af-fx-group">
                        {render_action_btn("archive", false)}
                        {render_action_btn("extract", false)}
                    </span>
                    <span class="af-fx-vsep" aria-hidden="true"></span>
                    <span class="af-fx-group">
                        {render_action_btn("checksums", false)}
                        {render_action_btn("info", false)}
                    </span>
                    <span class="af-fx-vsep" aria-hidden="true"></span>
                    <span class="af-fx-group">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            data-variant="ghost"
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
                                share_path.set(selected.with_untracked(|selection| {
                                    selection.first().cloned().unwrap_or_default()
                                }));
                                share_open.set(true);
                            }
                        >
                            <FxIcon name=FxIconName::Link />
                            <span class="af-fx-btn-lbl">{move || tt(context, "Share…")}</span>
                        </button>
                    </span>
                    <span class="af-fx-spacer" aria-hidden="true"></span>
                    <span class="af-fx-group af-fx-group-end">
                        {render_action_btn("delete", true)}
                    </span>
                </div>
                <button
                    type="button"
                    class="af-v2-icon-btn af-v2-icon-btn--sm af-fx-selbar-clear"
                    aria-label=move || tt(context, "Clear selection")
                    title=move || tt(context, "Clear selection")
                    on:click=move |_| selected.set(BTreeSet::new())
                >
                    <Icon name=IconName::X />
                </button>
            </div>
        </Show>

        <Show when=move || search_data.with(Option::is_some)>
            <div class="af-mcb-scope">
                // The submitted query is set in primary text (`strong`); search runs from the
                // current folder (a path change clears the results), so the caption names it,
                // root as the workspace's display name (WO-r4 B1.5).
                <span class="af-mcb-scope-text">
                    {move || {
                        let query = search_submitted.get();
                        let current = path.get();
                        let folder = if current.is_empty() {
                            tt(context, "McBrowser.workspace")
                        } else {
                            current.split('/').collect::<Vec<_>>().join(" / ")
                        };
                        scope_caption(
                            &tt(context, "Results for “{query}” in {folder} and its subfolders"),
                            &query,
                            &folder,
                        )
                    }}
                </span>
                <span class="af-fx-num">
                    {move || {
                        let n = sorted.with(Vec::len);
                        tt_with(
                            context,
                            if n == 1 { "{count} match" } else { "{count} matches" },
                            &[("count", &n.to_string())],
                        )
                    }}
                </span>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{scope_caption_parts, ScopeCaption};

    #[test]
    fn scope_caption_bolds_the_query_and_fills_the_folder() {
        assert_eq!(
            scope_caption_parts(
                "Results for “{query}” in {folder} and its subfolders",
                "policy",
                "Configs / cluster",
            ),
            ScopeCaption::Query {
                before: "Results for “".into(),
                query: "policy".into(),
                after: "” in Configs / cluster and its subfolders".into(),
            }
        );
        assert_eq!(
            scope_caption_parts("{folder}: {query}", "a", "Workspace"),
            ScopeCaption::Query {
                before: "Workspace: ".into(),
                query: "a".into(),
                after: String::new(),
            }
        );
    }

    #[test]
    fn scope_caption_without_a_query_slot_is_plain_text() {
        assert_eq!(
            scope_caption_parts(
                "Results in {folder} and its subfolders",
                "policy",
                "Workspace"
            ),
            ScopeCaption::Plain("Results in Workspace and its subfolders".into())
        );
    }
}
