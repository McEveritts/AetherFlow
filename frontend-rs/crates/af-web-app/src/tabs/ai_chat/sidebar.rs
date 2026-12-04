//! The conversation list: every saved FlowAI conversation for this account
//! and server, shown as a flat 288px left column on desktop and an off-canvas
//! modal drawer below 1024px container width.
use super::state::ChatState;
use super::text;
use crate::state::AppContext;
use crate::tabs::l10n::{tt, tt_with, ActionMenu};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;

/// Bucket for grouping saved conversations by local calendar day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum DateGroup {
    Today,
    Yesterday,
    Previous7Days,
    Older,
}

/// Lightweight conversation metadata used to group and render sidebar rows
/// without cloning full `messages` arrays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ThreadSummary {
    pub id: String,
    pub title: String,
    pub created_at: String,
    pub message_count: usize,
}

impl DateGroup {
    pub(super) const ALL: [Self; 4] = [
        Self::Today,
        Self::Yesterday,
        Self::Previous7Days,
        Self::Older,
    ];

    pub(super) fn label_key(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "AiChat.yesterday",
            Self::Previous7Days => "AiChat.previousSevenDays",
            Self::Older => "AiChat.older",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Yesterday => "yesterday",
            Self::Previous7Days => "prev7",
            Self::Older => "older",
        }
    }
}

/// Relative timestamp category for conversation rows and chat headers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RelativeTime {
    JustNow,
    MinutesAgo(u64),
    HoursAgo(u64),
    Yesterday,
    Date(String),
}

/// Current epoch milliseconds and local UTC offset in milliseconds
/// (`local_ms = utc_ms + local_offset_ms`).
pub(crate) fn current_time_and_offset() -> (f64, i64) {
    #[cfg(target_arch = "wasm32")]
    {
        let now = js_sys::Date::new_0();
        let now_ms = now.get_time();
        let local_offset_ms = -(now.get_timezone_offset() as i64) * 60_000;
        (now_ms, local_offset_ms)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        (0.0, 0)
    }
}

/// Combines a reactive coarse clock tick (`tick_ms`) with the current wall
/// clock `(wall_ms, local_offset_ms)` so timestamps created between 60 s ticks
/// never read as future dates if the browser throttled the interval.
pub(crate) fn effective_now_and_offset(
    tick_ms: f64,
    wall_ms: f64,
    local_offset_ms: i64,
) -> (f64, i64) {
    let now_ms = match (tick_ms.is_finite(), wall_ms.is_finite()) {
        (true, true) => tick_ms.max(wall_ms),
        (true, false) => tick_ms,
        (false, true) => wall_ms,
        (false, false) => 0.0,
    };
    (now_ms, local_offset_ms)
}

/// Resolves the local UTC offset for `ts_ms` on WASM via `js_sys::Date` so DST
/// transitions cannot shift a timestamp across midnight; host tests use the
/// caller-supplied `fallback_offset_ms`.
fn local_offset_ms_for(ts_ms: f64, fallback_offset_ms: i64) -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = fallback_offset_ms;
        if !ts_ms.is_finite() {
            return 0;
        }
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts_ms));
        let offset_mins = date.get_timezone_offset();
        if offset_mins.is_finite() {
            -(offset_mins as i64) * 60_000
        } else {
            0
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = ts_ms;
        fallback_offset_ms
    }
}

/// Whole local calendar day index since the Unix epoch.
pub(super) fn local_day_index(ts_ms: f64, local_offset_ms: i64) -> Option<i64> {
    if !ts_ms.is_finite() {
        return None;
    }
    Some(((ts_ms + local_offset_ms as f64) / 86_400_000.0).floor() as i64)
}

/// Pure date-group classifier accepting explicit per-timestamp offsets.
pub(super) fn classify_date_group_ms(
    ts_ms: f64,
    now_ms: f64,
    ts_offset_ms: i64,
    now_offset_ms: i64,
) -> DateGroup {
    let (Some(ts_day), Some(now_day)) = (
        local_day_index(ts_ms, ts_offset_ms),
        local_day_index(now_ms, now_offset_ms),
    ) else {
        return DateGroup::Older;
    };
    let day_diff = now_day - ts_day;
    if day_diff <= 0 {
        DateGroup::Today
    } else if day_diff == 1 {
        DateGroup::Yesterday
    } else if day_diff <= 7 {
        DateGroup::Previous7Days
    } else {
        DateGroup::Older
    }
}

/// Classifies an ISO/UTC timestamp into Today / Yesterday / Previous 7 days /
/// Older relative to `now_ms` in the viewer's local calendar.
pub(super) fn classify_date_group(
    created_at: &str,
    now_ms: f64,
    local_offset_ms: i64,
) -> DateGroup {
    let Some(ts_ms) = af_web_core::charts::parse_utc_timestamp_str_ms(created_at) else {
        return DateGroup::Older;
    };
    let ts_offset_ms = local_offset_ms_for(ts_ms, local_offset_ms);
    let now_offset_ms = local_offset_ms_for(now_ms, local_offset_ms);
    classify_date_group_ms(ts_ms, now_ms, ts_offset_ms, now_offset_ms)
}

/// Case-insensitive substring match against a conversation's title.
pub(super) fn matches_search(thread: &Value, query: &str) -> bool {
    let needle = query.trim();
    if needle.is_empty() {
        return true;
    }
    let title = thread["title"].as_str().unwrap_or_default();
    title.to_lowercase().contains(&needle.to_lowercase())
}

/// Filters `threads` by `query` and partitions lightweight row summaries into
/// non-empty date groups while preserving each group's newest-first ordering.
pub(super) fn group_threads(
    threads: &[Value],
    query: &str,
    now_ms: f64,
    local_offset_ms: i64,
) -> Vec<(DateGroup, Vec<ThreadSummary>)> {
    let mut buckets: [Vec<ThreadSummary>; 4] = Default::default();
    for thread in threads {
        if !matches_search(thread, query) {
            continue;
        }
        let created_at = thread["createdAt"].as_str().unwrap_or_default();
        let idx = match classify_date_group(created_at, now_ms, local_offset_ms) {
            DateGroup::Today => 0,
            DateGroup::Yesterday => 1,
            DateGroup::Previous7Days => 2,
            DateGroup::Older => 3,
        };
        buckets[idx].push(ThreadSummary {
            id: text(thread, "id"),
            title: text(thread, "title"),
            created_at: created_at.to_string(),
            message_count: thread["messages"].as_array().map_or(0, Vec::len),
        });
    }
    DateGroup::ALL
        .into_iter()
        .zip(buckets)
        .filter(|(_, items)| !items.is_empty())
        .collect()
}

/// Short localized date for timestamps older than yesterday (e.g. "Nov 28", or
/// "Nov 28, 2025" in a prior year), delegating to `af_web_core::format` on
/// fallback/non-WASM hosts.
pub(super) fn format_short_date_ms(ts_ms: f64, now_ms: f64, locale: &str) -> String {
    if !ts_ms.is_finite() {
        return af_web_core::format::EMPTY_VALUE.into();
    }
    #[cfg(target_arch = "wasm32")]
    {
        let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ts_ms));
        let now_date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms));
        let options = js_sys::Object::new();
        let set = |key: &str, value: &str| {
            let _ = js_sys::Reflect::set(&options, &key.into(), &value.into());
        };
        set("month", "short");
        set("day", "numeric");
        if now_ms.is_finite() && date.get_full_year() != now_date.get_full_year() {
            set("year", "numeric");
        }
        let rendered =
            String::from(date.to_locale_string(af_web_core::i18n::bcp47_tag(locale), &options));
        if !rendered.trim().is_empty() {
            return rendered;
        }
    }
    let _ = now_ms;
    af_web_core::format::format_timestamp_ms(ts_ms, locale)
}

/// Pure relative-time classifier accepting explicit per-timestamp local offsets.
pub(super) fn classify_relative_time_ms(
    ts_ms: f64,
    now_ms: f64,
    ts_offset_ms: i64,
    now_offset_ms: i64,
    locale: &str,
) -> Option<RelativeTime> {
    if !ts_ms.is_finite() || !now_ms.is_finite() {
        return None;
    }
    let ts_day = local_day_index(ts_ms, ts_offset_ms)?;
    let now_day = local_day_index(now_ms, now_offset_ms)?;
    let diff_ms = now_ms - ts_ms;
    let day_diff = now_day - ts_day;

    if diff_ms < -60_000.0 {
        Some(RelativeTime::Date(format_short_date_ms(
            ts_ms, now_ms, locale,
        )))
    } else if diff_ms < 60_000.0 {
        Some(RelativeTime::JustNow)
    } else if diff_ms < 3_600_000.0 && day_diff <= 1 {
        let mins = (diff_ms / 60_000.0).floor() as u64;
        Some(RelativeTime::MinutesAgo(mins.max(1)))
    } else if day_diff <= 0 {
        let hours = (diff_ms / 3_600_000.0).floor() as u64;
        Some(RelativeTime::HoursAgo(hours.max(1)))
    } else if day_diff == 1 {
        Some(RelativeTime::Yesterday)
    } else {
        Some(RelativeTime::Date(format_short_date_ms(
            ts_ms, now_ms, locale,
        )))
    }
}

/// Pure relative-time classification for conversation, header, and message timestamps.
pub(super) fn classify_relative_time(
    raw: &str,
    now_ms: f64,
    local_offset_ms: i64,
    locale: &str,
) -> Option<RelativeTime> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let ts_ms = af_web_core::charts::parse_utc_timestamp_str_ms(raw)?;
    let ts_offset_ms = local_offset_ms_for(ts_ms, local_offset_ms);
    let now_offset_ms = local_offset_ms_for(now_ms, local_offset_ms);
    classify_relative_time_ms(ts_ms, now_ms, ts_offset_ms, now_offset_ms, locale)
}

/// Localized relative-time label for a timestamp string.
pub(crate) fn render_relative_time(
    context: AppContext,
    raw: &str,
    now_ms: f64,
    local_offset_ms: i64,
) -> Option<String> {
    let locale = crate::tabs::l10n::locale(context);
    Some(
        match classify_relative_time(raw, now_ms, local_offset_ms, &locale)? {
            RelativeTime::JustNow => tt(context, "SettingsBackups.justNow"),
            RelativeTime::MinutesAgo(n) => {
                let count = n.to_string();
                tt_with(context, "SettingsBackups.minutesAgo", &[("count", &count)])
            }
            RelativeTime::HoursAgo(n) => {
                let count = n.to_string();
                tt_with(context, "SettingsBackups.hoursAgo", &[("count", &count)])
            }
            RelativeTime::Yesterday => tt(context, "AiChat.yesterday"),
            RelativeTime::Date(formatted) => formatted,
        },
    )
}

/// Renders a localized pluralized message count, or `None` when `count == 0`.
pub(super) fn render_message_count(context: AppContext, count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some(tt(context, "AiChat.messageCountOne")),
        _ => {
            let count_str = count.to_string();
            Some(tt_with(
                context,
                "AiChat.messageCountOther",
                &[("count", &count_str)],
            ))
        }
    }
}

/// Joins two optional metadata segments with a middle dot (` · `).
pub(super) fn join_meta_parts(first: Option<String>, second: Option<String>) -> String {
    match (first, second) {
        (Some(a), Some(b)) => format!("{a} · {b}"),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => String::new(),
    }
}

fn drawer_focusable_elements(dialog: &web_sys::Element) -> Vec<web_sys::HtmlElement> {
    let Ok(nodes) = dialog.query_selector_all(
        "button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex=\"-1\"])",
    ) else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|index| nodes.item(index)?.dyn_into::<web_sys::HtmlElement>().ok())
        .filter(|element| {
            element.tab_index() >= 0
                && !element.matches(":disabled").unwrap_or(true)
                && element
                    .closest("[hidden], [inert]")
                    .ok()
                    .flatten()
                    .is_none()
                && element.get_bounding_client_rect().width() > 0.0
                && element.get_bounding_client_rect().height() > 0.0
        })
        .collect()
}

#[component]
fn ConversationPanelBody(
    state: ChatState,
    search: RwSignal<String>,
    id_prefix: &'static str,
    on_select_close: Option<Callback<()>>,
    on_new_close: Option<Callback<()>>,
) -> impl IntoView {
    let context = state.context;
    let ChatState {
        threads,
        active,
        busy,
        now,
        new_conversation,
        select_conversation,
        delete_conversation,
        ..
    } = state;
    let grouped = Memo::new(move |_| {
        let tick_ms = now.get();
        let (wall_ms, local_offset_ms) = current_time_and_offset();
        let (now_ms, local_offset_ms) = effective_now_and_offset(tick_ms, wall_ms, local_offset_ms);
        let query = search.get();
        threads.with(|items| group_threads(items, &query, now_ms, local_offset_ms))
    });
    let group_keys = Memo::new(move |_| {
        grouped.with(|groups| groups.iter().map(|(group, _)| *group).collect::<Vec<_>>())
    });
    view! {
        <div class="af-v2-convos-head">
            <button
                type="button"
                class="af-v2-btn af-v2-btn--lg af-v2-convos-new"
                disabled=move || busy.get()
                on:click=move |_| {
                    if let Some(close) = on_new_close {
                        close.run(());
                    }
                    new_conversation.run(());
                }
            >
                <Icon name=IconName::SquarePen />
                <span>{move || tt(context, "New conversation")}</span>
            </button>
            <div class="af-v2-input-wrap af-v2-convos-search">
                <Icon name=IconName::Search />
                <input
                    type="search"
                    aria-label=move || tt(context, "AiChat.searchConversations")
                    placeholder=move || tt(context, "AiChat.searchConversations")
                    prop:value=move || search.get()
                    on:input=move |event| search.set(event_target_value(&event))
                />
            </div>
        </div>
        <nav
            aria-label=move || tt(context, "Conversation history")
            class="af-v2-convos-list af-v2-scroll"
        >
            <Show when=move || group_keys.with(Vec::is_empty)>
                <p class="af-v2-convos-empty" role="status">
                    {move || tt(context, "AiChat.noConversationsMatch")}
                </p>
            </Show>
            <For
                each=move || group_keys.get()
                key=|group| *group
                children=move |group| {
                    let label_id = format!("{id_prefix}-group-{}", group.slug());
                    let labelledby = label_id.clone();
                    let row_ids = Memo::new(move |_| {
                        grouped.with(|groups| {
                            groups
                                .iter()
                                .find(|(g, _)| *g == group)
                                .map(|(_, items)| {
                                    items.iter().map(|item| item.id.clone()).collect::<Vec<_>>()
                                })
                                .unwrap_or_default()
                        })
                    });
                    view! {
                        <div class="af-v2-convos-group" role="group" aria-labelledby=labelledby>
                            <div id=label_id class="af-v2-convos-group-label">
                                {move || tt(context, group.label_key())}
                            </div>
                            <For
                                each=move || row_ids.get()
                                key=|id| id.clone()
                                children=move |id| {
                                    let summary_id = id.clone();
                                    let delete_id = id.clone();
                                    let selected_row = id.clone();
                                    let selected_aria = id.clone();
                                    let summary = Memo::new(move |_| {
                                        grouped.with(|groups| {
                                            groups
                                                .iter()
                                                .find(|(g, _)| *g == group)
                                                .and_then(|(_, items)| {
                                                    items
                                                        .iter()
                                                        .find(|item| item.id == summary_id)
                                                        .cloned()
                                                })
                                        })
                                    });
                                    let display_title = move || {
                                        let raw = summary.with(|s| {
                                            s.as_ref()
                                                .map(|s| s.title.clone())
                                                .unwrap_or_default()
                                        });
                                        if raw.trim().is_empty() {
                                            tt(context, "New conversation")
                                        } else {
                                            raw
                                        }
                                    };
                                    let meta_line = move || {
                                        let (count, created_at) = summary.with(|s| {
                                            s.as_ref()
                                                .map(|s| (s.message_count, s.created_at.clone()))
                                                .unwrap_or_default()
                                        });
                                        let msgs = render_message_count(context, count);
                                        let tick_ms = now.get();
                                        let (wall_ms, local_offset_ms) = current_time_and_offset();
                                        let (now_ms, local_offset_ms) = effective_now_and_offset(
                                            tick_ms,
                                            wall_ms,
                                            local_offset_ms,
                                        );
                                        let rel = render_relative_time(
                                            context,
                                            &created_at,
                                            now_ms,
                                            local_offset_ms,
                                        );
                                        join_meta_parts(rel, msgs)
                                    };
                                    view! {
                                        <div
                                            class="af-v2-convo-item"
                                            data-active=move || {
                                                (active.get() == selected_row).then_some("true")
                                            }
                                        >
                                            <button
                                                type="button"
                                                class="af-v2-convo-btn"
                                                title=display_title
                                                aria-current=move || {
                                                    if active.get() == selected_aria {
                                                        "true"
                                                    } else {
                                                        "false"
                                                    }
                                                }
                                                on:click=move |_| {
                                                    if let Some(close) = on_select_close {
                                                        close.run(());
                                                    }
                                                    select_conversation.run(id.clone());
                                                }
                                            >
                                                <span class="af-v2-convo-title">
                                                    {display_title}
                                                </span>
                                                <span class="af-v2-convo-meta">
                                                    {meta_line}
                                                </span>
                                            </button>
                                            <div class="af-v2-convo-menu">
                                                <ActionMenu label=Signal::derive(move || {
                                                    let name = display_title();
                                                    tt_with(
                                                        context,
                                                        "More actions for {name}",
                                                        &[("name", &name)],
                                                    )
                                                })>
                                                    <button
                                                        type="button"
                                                        class="af-btn"
                                                        data-tone="danger"
                                                        aria-label=move || {
                                                            tt(context, "Delete conversation")
                                                        }
                                                        disabled=move || busy.get()
                                                        on:click=move |_| {
                                                            delete_conversation
                                                                .run(delete_id.clone())
                                                        }
                                                    >
                                                        <Icon
                                                            name=IconName::Trash
                                                            class="af-v2-convo-menu-icon"
                                                        />
                                                        <span>{move || tt(context, "Delete")}</span>
                                                    </button>
                                                </ActionMenu>
                                            </div>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    }
                }
            />
        </nav>
        <div class="af-v2-convos-foot">
            <Icon name=IconName::Lock class="af-v2-convos-foot-icon" />
            <span>{move || tt(context, "AiChat.savedInBrowser")}</span>
        </div>
    }
}

#[component]
pub(crate) fn ConversationPanel(
    state: ChatState,
    drawer_open: RwSignal<bool>,
    drawer_toggle: NodeRef<leptos::html::Button>,
) -> impl IntoView {
    let context = state.context;
    let search = RwSignal::new(String::new());
    let dialog = NodeRef::<leptos::html::Dialog>::new();
    let close_btn = NodeRef::<leptos::html::Button>::new();
    let skip_toggle_focus = StoredValue::new(false);
    let focus_restored = StoredValue::new(true);

    let restore_toggle_focus = move || {
        if focus_restored.get_value() {
            return;
        }
        focus_restored.set_value(true);
        if skip_toggle_focus.get_value() {
            skip_toggle_focus.set_value(false);
            return;
        }
        if let Some(button) = drawer_toggle.get_untracked() {
            if button.is_connected() && button.get_bounding_client_rect().width() > 0.0 {
                let _ = button.focus();
            }
        }
    };

    // Close the modal drawer if the viewport widens past the inline-panel threshold.
    #[cfg(target_arch = "wasm32")]
    {
        if let Some(window) = web_sys::window() {
            let listener = gloo_events::EventListener::new(&window, "resize", move |_| {
                if drawer_open.try_get_untracked() == Some(true) {
                    let toggle_hidden = drawer_toggle
                        .get_untracked()
                        .is_none_or(|btn| btn.get_bounding_client_rect().width() == 0.0);
                    if toggle_hidden {
                        skip_toggle_focus.set_value(true);
                        drawer_open.set(false);
                    }
                }
            });
            let listener = StoredValue::new_local(Some(listener));
            on_cleanup(move || {
                let _ = listener.try_update_value(Option::take);
            });
        }
    }

    on_cleanup(move || {
        if let Some(element) = dialog.get_untracked() {
            if element.open() {
                element.close();
            }
        }
    });

    Effect::new(move |_| {
        let is_open = drawer_open.get();
        let Some(element) = dialog.get() else {
            return;
        };
        if is_open {
            if !element.open() && element.show_modal().is_ok() {
                skip_toggle_focus.set_value(false);
                focus_restored.set_value(false);
                let focusable = drawer_focusable_elements(&element);
                if let Some(target) = focusable.first() {
                    let _ = target.focus();
                } else if let Some(button) = close_btn.get_untracked() {
                    let _ = button.focus();
                } else {
                    let _ = element.focus();
                }
            }
        } else {
            let was_open = element.open();
            if was_open {
                element.close();
            }
            if was_open || skip_toggle_focus.get_value() {
                restore_toggle_focus();
            }
        }
    });

    let close_for_select = Callback::new(move |(): ()| {
        skip_toggle_focus.set_value(true);
        if let Some(element) = dialog.get_untracked() {
            if element.open() {
                element.close();
            }
        }
        drawer_open.set(false);
    });
    let close_for_new = Callback::new(move |(): ()| {
        drawer_open.set(false);
    });

    view! {
        <aside
            class="af-v2-convos"
            aria-label=move || tt(context, "AiChat.conversations")
        >
            <ConversationPanelBody
                state=state
                search=search
                id_prefix="flowai-panel"
                on_select_close=None
                on_new_close=None
            />
        </aside>
        <dialog
            id="flowai-conversations-drawer"
            node_ref=dialog
            class="af-v2-convos-drawer"
            role="dialog"
            aria-modal="true"
            aria-label=move || tt(context, "AiChat.conversations")
            tabindex="-1"
            on:click=move |event: web_sys::MouseEvent| {
                if !drawer_open.get_untracked() {
                    return;
                }
                if let Some(element) = dialog.get_untracked() {
                    if event.target().as_ref() == Some(element.unchecked_ref()) {
                        drawer_open.set(false);
                    }
                }
            }
            on:keydown=move |event: web_sys::KeyboardEvent| {
                if !drawer_open.get_untracked() {
                    return;
                }
                if event.key() == "Escape" {
                    if let Some(dialog_el) = dialog.get_untracked() {
                        if dialog_el
                            .query_selector("[popover]:popover-open")
                            .ok()
                            .flatten()
                            .is_some()
                        {
                            // Let native popover light-dismiss close only the open menu.
                            return;
                        }
                    }
                    if let Some(target_input) = event
                        .target()
                        .and_then(|target| target.dyn_into::<web_sys::HtmlInputElement>().ok())
                    {
                        if target_input.type_() == "search"
                            && (!search.with_untracked(String::is_empty)
                                || !target_input.value().is_empty())
                        {
                            event.prevent_default();
                            event.stop_propagation();
                            search.set(String::new());
                            return;
                        }
                    }
                    event.prevent_default();
                    event.stop_propagation();
                    drawer_open.set(false);
                    return;
                }
                if event.key() != "Tab" {
                    return;
                }
                let Some(dialog_el) = dialog.get_untracked() else {
                    return;
                };
                let focusable = drawer_focusable_elements(&dialog_el);
                let Some(first) = focusable.first() else {
                    if event.cancelable() {
                        event.prevent_default();
                    }
                    let _ = dialog_el.focus();
                    return;
                };
                let last = focusable.last().unwrap();
                let active_el = web_sys::window()
                    .and_then(|window| window.document())
                    .and_then(|document| document.active_element());
                let at_first = active_el.as_ref() == Some(first.unchecked_ref());
                let at_last = active_el.as_ref() == Some(last.unchecked_ref());
                let outside = active_el
                    .as_ref()
                    .is_none_or(|el| !dialog_el.contains(Some(el)));
                let target = if event.shift_key() && (at_first || outside) {
                    Some(last)
                } else if !event.shift_key() && (at_last || outside) {
                    Some(first)
                } else {
                    None
                };
                if let Some(target) = target {
                    if event.cancelable() {
                        event.prevent_default();
                    }
                    let _ = target.focus();
                }
            }
            on:cancel=move |event: web_sys::Event| {
                if event.cancelable() {
                    event.prevent_default();
                }
                if dialog
                    .get_untracked()
                    .and_then(|el| el.query_selector("[popover]:popover-open").ok().flatten())
                    .is_some()
                {
                    return;
                }
                drawer_open.set(false);
            }
            on:close=move |_| {
                if dialog.get_untracked().is_some_and(|el| !el.open()) {
                    drawer_open.set(false);
                    restore_toggle_focus();
                }
            }
        >
            <div class="af-v2-drawer-surface">
                <div class="af-v2-drawer-head">
                    <span class="af-v2-drawer-title">
                        {move || tt(context, "AiChat.conversations")}
                    </span>
                    <button
                        node_ref=close_btn
                        type="button"
                        class="af-v2-icon-btn"
                        aria-label=move || tt(context, "Common.closeDialog")
                        title=move || tt(context, "Common.closeDialog")
                        on:click=move |_| drawer_open.set(false)
                    >
                        <Icon name=IconName::X />
                    </button>
                </div>
                <Show when=move || drawer_open.get()>
                    <ConversationPanelBody
                        state=state
                        search=search
                        id_prefix="flowai-drawer"
                        on_select_close=Some(close_for_select)
                        on_new_close=Some(close_for_new)
                    />
                </Show>
            </div>
        </dialog>
    }
}
