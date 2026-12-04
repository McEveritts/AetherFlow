//! The FlowAI chat header: open conversation title + metadata on the left,
//! model chip/picker popover and narrow-viewport actions on the right.
use super::model_picker::ProviderPicker;
use super::sidebar::{
    classify_relative_time, current_time_and_offset, effective_now_and_offset, join_meta_parts,
    render_message_count, RelativeTime,
};
use super::state::ChatState;
use super::text;
use crate::state::AppContext;
use crate::tabs::l10n::{tt, tt_with};
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;

fn render_started_time(
    context: AppContext,
    raw: &str,
    now_ms: f64,
    local_offset_ms: i64,
) -> Option<String> {
    let locale = crate::tabs::l10n::locale(context);
    Some(
        match classify_relative_time(raw, now_ms, local_offset_ms, &locale)? {
            RelativeTime::JustNow => tt(context, "AiChat.startedJustNow"),
            RelativeTime::MinutesAgo(n) => {
                let count = n.to_string();
                tt_with(context, "AiChat.startedMinutesAgo", &[("count", &count)])
            }
            RelativeTime::HoursAgo(n) => {
                let count = n.to_string();
                tt_with(context, "AiChat.startedHoursAgo", &[("count", &count)])
            }
            RelativeTime::Yesterday => tt(context, "AiChat.startedYesterday"),
            RelativeTime::Date(date) => tt_with(context, "AiChat.startedOn", &[("date", &date)]),
        },
    )
}

#[component]
pub(crate) fn ChatHeader(
    state: ChatState,
    drawer_open: RwSignal<bool>,
    drawer_toggle: NodeRef<leptos::html::Button>,
) -> impl IntoView {
    let context = state.context;
    let ChatState {
        threads,
        active,
        busy,
        attach,
        provider_ready,
        now,
        new_conversation,
        ..
    } = state;

    let heading_title = move || {
        let id = active.get();
        threads.with(|threads| {
            threads
                .iter()
                .find(|thread| thread["id"] == id)
                .filter(|thread| {
                    thread["messages"]
                        .as_array()
                        .is_some_and(|messages| !messages.is_empty())
                })
                .map(|thread| text(thread, "title"))
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| tt(context, "New conversation"))
        })
    };

    let meta_text = move || {
        let id = active.get();
        let info = threads.with(|threads| {
            threads
                .iter()
                .find(|thread| thread["id"] == id)
                .map(|thread| {
                    let count = thread["messages"].as_array().map_or(0, Vec::len);
                    let created_at = text(thread, "createdAt");
                    (count, created_at)
                })
        });
        match info {
            Some((count, created_at)) if count > 0 => {
                let msgs = render_message_count(context, count)?;
                let tick_ms = now.get();
                let (wall_ms, local_offset_ms) = current_time_and_offset();
                let (now_ms, local_offset_ms) =
                    effective_now_and_offset(tick_ms, wall_ms, local_offset_ms);
                let started = render_started_time(context, &created_at, now_ms, local_offset_ms);
                Some(join_meta_parts(Some(msgs), started))
            }
            _ => {
                // Telemetry is only attached when a provider can answer; the composer
                // hides its switch otherwise, so the header must not claim it either.
                if context.is_admin() && attach.get() && provider_ready.get() {
                    let server = context
                        .active_server_name()
                        .unwrap_or_else(|| tt(context, "PeerSwitch.thisServer"));
                    Some(tt_with(
                        context,
                        "AiChat.liveTelemetryFrom",
                        &[("server", &server)],
                    ))
                } else {
                    None
                }
            }
        }
    };

    view! {
        <header class="af-v2-flowai-head">
            <div class="af-v2-flowai-head-start">
                <button
                    node_ref=drawer_toggle
                    type="button"
                    class="af-v2-icon-btn af-v2-flowai-drawer-toggle"
                    aria-label=move || tt(context, "AiChat.conversations")
                    title=move || tt(context, "AiChat.conversations")
                    aria-expanded=move || drawer_open.get().to_string()
                    aria-controls="flowai-conversations-drawer"
                    on:click=move |_| drawer_open.set(true)
                >
                    <Icon name=IconName::PanelLeft />
                </button>
                <div class="af-v2-flowai-head-copy">
                    <h2 class="af-v2-flowai-title" title=heading_title>
                        {heading_title}
                    </h2>
                    {move || {
                        meta_text().map(|sub| {
                            let sub_title = sub.clone();
                            view! {
                                <p class="af-v2-flowai-sub" title=sub_title>
                                    {sub}
                                </p>
                            }
                        })
                    }}
                </div>
            </div>
            <div class="af-v2-flowai-head-actions">
                <ProviderPicker state=state />
                <button
                    type="button"
                    class="af-v2-icon-btn af-v2-flowai-new-narrow"
                    aria-label=move || tt(context, "New conversation")
                    title=move || tt(context, "New conversation")
                    disabled=move || busy.get()
                    on:click=move |_| new_conversation.run(())
                >
                    <Icon name=IconName::SquarePen />
                </button>
            </div>
        </header>
    }
}
