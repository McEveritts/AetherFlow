//! Administrator journal session and export controls.
use super::helpers::{copy_text, LogTarget};
use crate::state::{app, use_api_typed_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with, Badge, Modal, SearchInput};
use af_web_core::{
    api::{json_body, ApiClient},
    models::{
        api_assistant::{AiChatReply, AiChatRequest},
        api_services::{LogStreamEntry, ServiceLogEntry, ServiceLogs},
    },
    ws::{LogStreamConnection, LogStreamEvent, LogStreamFilter, LogStreamState},
};
use af_web_ui::{use_worker_rows_indexed, Icon, IconName};
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

fn build_ai_debug_prompt(unit_name: &str, lines: &[String]) -> String {
    let start = lines.len().saturating_sub(30);
    let tail = lines[start..].join("\n");
    format!(
        "Analyze the following terminal output for the service '{unit_name}'. Identify the root cause of any errors and recommend remediation steps. Do not start a conversation, just provide the root cause and recommendation.\n\nLogs:\n{tail}"
    )
}

fn download_logs(name: &str, content: &str) -> Result<(), String> {
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("Document unavailable")?;
    let link = document
        .create_element("a")
        .map_err(|_| "Could not create download")?;
    link.set_attribute(
        "href",
        &format!(
            "data:text/plain;charset=utf-8,{}",
            js_sys::encode_uri_component(content)
        ),
    )
    .map_err(|_| "Could not create download")?;
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    link.set_attribute("download", &format!("{name}.log"))
        .map_err(|_| "Could not create download")?;
    link.dyn_ref::<web_sys::HtmlElement>()
        .ok_or("Could not start download")?
        .click();
    Ok(())
}

/// One journal line, from the first read or from the live stream.
#[derive(Clone, Debug, PartialEq, Eq)]
struct LogRow {
    timestamp: String,
    level: &'static str,
    message: String,
}

impl LogRow {
    fn new(timestamp: String, severity: &str, message: String) -> Self {
        Self {
            level: log_level(severity, &message),
            timestamp,
            message,
        }
    }
}

impl From<ServiceLogEntry> for LogRow {
    fn from(entry: ServiceLogEntry) -> Self {
        Self::new(entry.timestamp, &entry.level, entry.message)
    }
}

impl From<LogStreamEntry> for LogRow {
    fn from(entry: LogStreamEntry) -> Self {
        Self::new(entry.timestamp, &entry.priority, entry.message)
    }
}

impl std::fmt::Display for LogRow {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} [{}] {}",
            self.timestamp, self.level, self.message
        )
    }
}

/// The level to show. Many services log an error at the default priority, so the text
/// counts too.
fn log_level(severity: &str, message: &str) -> &'static str {
    let explicit = severity.to_ascii_uppercase();
    let message = message.to_ascii_uppercase();
    if explicit.contains("ERR")
        || explicit.contains("CRIT")
        || message.contains("ERROR")
        || message.contains("FATAL")
    {
        "ERROR"
    } else if explicit.contains("WARN") || message.contains("WARN") {
        "WARN"
    } else {
        "INFO"
    }
}

fn console_level_attr(level: &str) -> &'static str {
    match level {
        "ERROR" => "error",
        "WARN" => "warn",
        _ => "info",
    }
}

/// One rendered journal line with a key that is stable across refetches, appends and front trims.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ConsoleLine {
    key: String,
    row: LogRow,
}

/// Keys each line by its content plus its occurrence among identical lines, so a keyed `<For>` only creates
/// rows for new lines (live follow appends one; the line cap trims the oldest) instead of rebuilding the list.
fn keyed_console_lines(rows: &[LogRow]) -> Vec<ConsoleLine> {
    let mut seen = std::collections::HashMap::<(&str, &str), usize>::new();
    rows.iter()
        .map(|row| {
            let nth = seen
                .entry((&row.timestamp, &row.message))
                .and_modify(|n| *n += 1)
                .or_insert(0);
            ConsoleLine {
                key: format!(
                    "{}\u{1f}{}\u{1f}{}\u{1f}{nth}",
                    row.timestamp, row.level, row.message
                ),
                row: row.clone(),
            }
        })
        .collect()
}

fn split_remediation_prefix<'a>(formatted: &'a str, recommendation: &str) -> (&'a str, &'a str) {
    if !recommendation.is_empty() {
        if let Some(prefix) = formatted.strip_suffix(recommendation) {
            return (prefix, &formatted[prefix.len()..]);
        }
    }
    ("", formatted)
}
#[component]
pub(crate) fn ServiceLogsModal(
    open: RwSignal<bool>,
    target: RwSignal<Option<LogTarget>>,
) -> impl IntoView {
    let context = app();
    let lines = RwSignal::new("100".to_string());
    let following = RwSignal::new(true);
    let query = RwSignal::new(String::new());
    let severity = RwSignal::new("ALL".to_string());
    let analyzing = RwSignal::new(false);
    let ai_analysis = RwSignal::new(None::<AiChatReply>);
    let ai_ticket = RwSignal::new(0u64);
    let remediation_open = RwSignal::new(false);
    let stream_entries = RwSignal::new(Vec::<LogRow>::new());
    let stream_state = RwSignal::new(LogStreamState::Fallback);
    let stream_closed_notice = RwSignal::new(None::<String>);
    let stream_conn = StoredValue::new_local(None::<LogStreamConnection>);
    on_cleanup(move || stream_conn.set_value(None));
    let units = Signal::derive(move || {
        target.with(|target| {
            target
                .as_ref()
                .map(|target| target.units.clone())
                .unwrap_or_default()
        })
    });
    let unit = RwSignal::new(String::new());
    Effect::new(move |_| {
        let requested = target.with(|target| {
            target
                .as_ref()
                .map(|target| target.initial_unit.clone())
                .unwrap_or_default()
        });
        let units = units.get();
        if !requested.is_empty() && units.contains(&requested) {
            unit.set(requested);
        } else if !units.contains(&unit.get_untracked()) {
            unit.set(units.first().cloned().unwrap_or_default());
        }
    });
    // Mounted only while an administrator has opened a service's log session and has Services read access.
    let logs = use_api_typed_when::<ServiceLogs>(
        Signal::derive(move || {
            open.get() && context.is_admin() && context.can_read_area(PeerArea::Services)
        }),
        Signal::derive(move || {
            format!(
                "/api/v1/admin/logs?unit={}&lines={}&limit={}",
                js_sys::encode_uri_component(&unit.get()),
                lines.get(),
                lines.get()
            )
        }),
    );
    Effect::new(move |_| {
        unit.track();
        lines.track();
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        let can_read_services =
            context.is_admin_untracked() && context.can_read_area_untracked(PeerArea::Services);
        // Never relabel a previous unit's, server's, or revoked grant's cached lines/diagnostics as the current journal.
        logs.data.set(ServiceLogs::default());
        logs.error.set(None);
        stream_entries.set(Vec::new());
        stream_closed_notice.set(None);
        ai_ticket.update(|n| *n = n.wrapping_add(1));
        analyzing.set(false);
        ai_analysis.set(None);
        remediation_open.set(false);
        if !can_read_services {
            stream_conn.set_value(None);
            open.set(false);
        }
    });
    Effect::new(move |_| {
        if !context.is_admin() || !context.can_read_area(PeerArea::Services) {
            logs.data.set(ServiceLogs::default());
            logs.error.set(None);
            stream_entries.set(Vec::new());
            stream_closed_notice.set(None);
            ai_ticket.update(|n| *n = n.wrapping_add(1));
            analyzing.set(false);
            ai_analysis.set(None);
            remediation_open.set(false);
            stream_conn.set_value(None);
            open.set(false);
        }
    });
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Settings);
        if !context.is_admin() || !context.can_write_area(PeerArea::Settings) {
            ai_ticket.update(|n| *n = n.wrapping_add(1));
            analyzing.set(false);
            ai_analysis.set(None);
            remediation_open.set(false);
        }
    });
    Effect::new(move |_| {
        let server_epoch = context.server_epoch.get();
        let session_epoch = context.session_epoch.get();
        let services_grant = context.area_revocation_epoch(PeerArea::Services);
        let active_open = open.get();
        let active_follow = following.get();
        let can_read = context.is_admin() && context.can_read_area(PeerArea::Services);
        stream_conn.set_value(None);
        if !active_open || !active_follow || !can_read {
            // A stream that the server closed keeps saying so while its notice is shown.
            let closed = stream_state.get_untracked() == LogStreamState::Closed
                && stream_closed_notice.with_untracked(Option::is_some);
            if !active_open || !closed {
                stream_state.set(LogStreamState::Fallback);
            }
            if !active_open || !can_read {
                stream_closed_notice.set(None);
            }
            return;
        }
        stream_closed_notice.set(None);
        let initial_filter = LogStreamFilter {
            source: String::new(),
            unit: unit.get_untracked(),
            priority: String::new(),
            keyword: String::new(),
        };
        let conn = LogStreamConnection::start(initial_filter, move |event| {
            if context.session_epoch.try_get_untracked() != Some(session_epoch)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Services) != services_grant
                || !context.is_admin_untracked()
                || !context.can_read_area_untracked(PeerArea::Services)
                || open.try_get_untracked() != Some(true)
            {
                return;
            }
            match event {
                LogStreamEvent::State(next) => {
                    stream_state.set(next);
                    if next == LogStreamState::Connected {
                        stream_closed_notice.set(None);
                    }
                }
                LogStreamEvent::Entry(entry) => {
                    let cap = lines
                        .try_get_untracked()
                        .and_then(|n| n.parse::<usize>().ok())
                        .unwrap_or(100);
                    let _ = stream_entries.try_update(|items| {
                        items.push(entry.into());
                        if items.len() > cap {
                            let excess = items.len() - cap;
                            items.drain(0..excess);
                        }
                    });
                }
                // The stream stays open: the lines it can read keep coming. One notice is
                // enough, since the reason differs with every line.
                LogStreamEvent::Unreadable(reason) => {
                    if stream_closed_notice.with_untracked(Option::is_none) {
                        stream_closed_notice.set(Some(tt_with(
                            context,
                            "Some log lines could not be read: {reason}",
                            &[("reason", &reason)],
                        )));
                    }
                }
                LogStreamEvent::Closed { code, .. } => {
                    let revoked = matches!(code, 1008 | 4001 | 4003 | 4401 | 4403)
                        || (context.is_remote_untracked() && matches!(code, 1000 | 1005));
                    if revoked {
                        stream_closed_notice.set(Some(tt_with(
                            context,
                            "PeerSwitch.liveLogsRevoked",
                            &[("code", &code.to_string())],
                        )));
                        following.set(false);
                        if context.is_remote_untracked() {
                            context.refresh_peers_snapshot();
                        }
                    }
                }
            }
        });
        stream_conn.set_value(Some(conn));
    });
    Effect::new(move |_| {
        let current_unit = unit.get();
        let _ = stream_conn.try_with_value(|conn| {
            if let Some(conn) = conn {
                conn.set_filter(LogStreamFilter {
                    source: String::new(),
                    unit: current_unit,
                    priority: String::new(),
                    keyword: String::new(),
                });
            }
        });
    });
    let interval = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        2000,
        move || {
            if following.get_untracked()
                && open.get_untracked()
                && context.is_admin_untracked()
                && context.can_read_area_untracked(PeerArea::Services)
                && stream_state.get_untracked() == LogStreamState::Fallback
                && !logs.loading.get_untracked()
            {
                logs.refresh();
            }
        },
    )));
    on_cleanup(move || interval.set_value(None));
    let rows = Signal::derive(move || {
        let count = lines.get().parse::<usize>().unwrap_or(100);
        logs.data.with(|journal| {
            stream_entries.with(|streamed| {
                let start = (journal.logs.len() + streamed.len()).saturating_sub(count);
                journal
                    .logs
                    .iter()
                    .cloned()
                    .map(LogRow::from)
                    .chain(streamed.iter().cloned())
                    .skip(start)
                    .collect::<Vec<_>>()
            })
        })
    });
    let searched = use_worker_rows_indexed(rows, query.into(), |row: &LogRow| {
        format!("{} {} {}", row.message, row.level, row.timestamp)
    });
    let visible = Signal::derive(move || {
        let severity = severity.get();
        searched
            .get()
            .into_iter()
            .filter(|row| severity == "ALL" || row.level == severity)
            .collect::<Vec<_>>()
    });
    let output = move || {
        visible.with(|rows| {
            rows.iter()
                .map(LogRow::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })
    };
    view! {
        <div data-ui="v2" class="af-svc-logs-host">
            <Modal open title="Service Logs">
                <div data-ui="v2" class="af-svc-logs">
                    <div class="af-svc-logs-sub">
                        <h3 class="af-svc-logs-name">
                            {move || {
                                target.with(|target| Some(target.as_ref()?.name.clone()))
                            }}
                        </h3>
                        <span data-testid="logs-stream-status">
                            {move || {
                                let (key, tone) = match stream_state.get() {
                                    LogStreamState::Connected => {
                                        ("PeerSwitch.liveLogsConnected", "success")
                                    }
                                    LogStreamState::Connecting
                                    | LogStreamState::Reconnecting => {
                                        ("PeerSwitch.liveLogsConnecting", "muted")
                                    }
                                    LogStreamState::Closed => {
                                        ("PeerSwitch.liveLogsClosed", "danger")
                                    }
                                    LogStreamState::Fallback => {
                                        ("PeerSwitch.liveLogsFallback", "muted")
                                    }
                                };
                                view! { <Badge label=tt(context, key) tone=tone /> }
                            }}
                        </span>
                    </div>
                    <div class="af-svc-logs-main af-v2-scroll">
                        <Show when=move || stream_closed_notice.with(Option::is_some)>
                            <div
                                role="alert"
                                data-testid="logs-stream-closed"
                                class="af-v2-callout af-svc-logs-closed"
                                data-tone="bad"
                            >
                                <div class="af-v2-callout-title af-svc-logs-alert">
                                    <Icon name=IconName::CircleAlert />
                                    <span>
                                        {move || stream_closed_notice.get().unwrap_or_default()}
                                    </span>
                                </div>
                            </div>
                        </Show>
                        <div
                            class="af-svc-logbar"
                            role="group"
                            aria-label=move || tt(context, "Log controls")
                        >
                            <label class="af-v2-select--inline">
                                <span class="af-v2-select-label" aria-hidden="true">
                                    {move || tt(context, "Unit ").trim().to_string()}
                                </span>
                                <select
                                    aria-label=move || tt(context, "Journal unit")
                                    prop:value=move || unit.get()
                                    on:change=move |ev| unit.set(event_target_value(&ev))
                                >
                                    {move || {
                                        units
                                            .get()
                                            .into_iter()
                                            .map(|unit| {
                                                view! { <option value=unit.clone()>{unit.clone()}</option> }
                                            })
                                            .collect_view()
                                    }}
                                </select>
                            </label>
                            <label class="af-v2-select--inline">
                                <span class="af-v2-select-label" aria-hidden="true">
                                    {move || tt(context, "Lines ").trim().to_string()}
                                </span>
                                <select
                                    aria-label=move || tt(context, "Log line count")
                                    prop:value=move || lines.get()
                                    on:change=move |ev| lines.set(event_target_value(&ev))
                                >
                                    {["100", "500", "1000"]
                                        .into_iter()
                                        .map(|n| view! { <option value=n>{n}</option> })
                                        .collect_view()}
                                </select>
                            </label>
                            <button
                                type="button"
                                class="af-v2-btn"
                                data-variant="ghost"
                                aria-pressed=move || following.get().to_string()
                                on:click=move |_| following.update(|v| *v = !*v)
                            >
                                {move || {
                                    let icon = if following.get() {
                                        IconName::Pause
                                    } else {
                                        IconName::Play
                                    };
                                    let label = if following.get() {
                                        tt(context, "Services.pauseAutoRefresh")
                                    } else {
                                        tt(context, "Services.resumeAutoRefresh")
                                    };
                                    view! {
                                        <Icon name=icon />
                                        <span>{label}</span>
                                    }
                                }}
                            </button>
                            <button
                                type="button"
                                class="af-v2-icon-btn"
                                disabled=move || logs.loading.get()
                                on:click=move |_| logs.refresh()
                                aria-label=move || tt(context, "Refresh logs")
                                title=move || tt(context, "Refresh logs")
                            >
                                <Icon name=IconName::RefreshCw />
                            </button>
                            <span class="af-svc-logbar-spacer" aria-hidden="true"></span>
                            <Show when=move || context.is_admin()>
                                <button
                                    type="button"
                                    class="af-v2-btn-primary"
                                    disabled=move || {
                                        analyzing.get()
                                            || visible.with(Vec::is_empty)
                                            || !context.can_write_area(PeerArea::Settings)
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(PeerArea::Settings, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| {
                                        if !context.is_admin()
                                            || !context.can_write_area(PeerArea::Settings)
                                            || analyzing.get_untracked()
                                        {
                                            return;
                                        }
                                        let captured = visible.with_untracked(|rows| {
                                            rows.iter().map(LogRow::to_string).collect::<Vec<_>>()
                                        });
                                        if captured.is_empty() {
                                            return;
                                        }
                                        let active_unit = unit.get_untracked();
                                        let prompt = build_ai_debug_prompt(&active_unit, &captured);
                                        let session_epoch = context.session_epoch.get_untracked();
                                        let server_epoch = context.server_epoch.get_untracked();
                                        let services_grant =
                                            context.area_revocation_epoch_untracked(PeerArea::Services);
                                        let settings_grant =
                                            context.area_revocation_epoch_untracked(PeerArea::Settings);
                                        ai_ticket.update(|n| *n = n.wrapping_add(1));
                                        let ticket = ai_ticket.get_untracked();
                                        analyzing.set(true);
                                        ai_analysis.set(None);
                                        let mut analyzing_guard =
                                            crate::tabs::busy::BusyGuard::for_generation(
                                                analyzing,
                                                ai_ticket,
                                                ticket,
                                            );
                                        spawn_local(async move {
                                            let request = AiChatRequest {
                                                message: prompt,
                                                context_mode: Some("logs".into()),
                                                ..Default::default()
                                            };
                                            let result = ApiClient
                                                .post_typed::<AiChatReply>(
                                                    "/api/v1/auth/ai/support",
                                                    Some(&json_body(&request)),
                                                )
                                                .await;
                                            if ai_ticket.try_get_untracked() != Some(ticket)
                                                || context.session_epoch.try_get_untracked()
                                                    != Some(session_epoch)
                                                || context.server_epoch.try_get_untracked()
                                                    != Some(server_epoch)
                                                || context.area_revocation_epoch_untracked(PeerArea::Services)
                                                    != services_grant
                                                || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                                    != settings_grant
                                                || !context.is_admin_untracked()
                                                || !context.can_read_area_untracked(PeerArea::Services)
                                                || !context.can_write_area_untracked(PeerArea::Settings)
                                            {
                                                return;
                                            }
                                            analyzing_guard.release();
                                            match result {
                                                Ok(reply) => ai_analysis.set(Some(reply)),
                                                Err(e) => {
                                                    context.toast(tt(context, &e.message), true)
                                                }
                                            }
                                        });
                                    }
                                >
                                    <Icon name=IconName::Sparkles />
                                    <span>
                                        {move || {
                                            if analyzing.get() {
                                                tt(context, "Analyzing logs…")
                                            } else {
                                                tt(context, "AI Auto-Debug")
                                            }
                                        }}
                                    </span>
                                </button>
                            </Show>
                        </div>
                        <Show when=move || ai_analysis.with(Option::is_some)>
                            {move || {
                                ai_analysis.get().map(|AiChatReply { reply, proposed_action }| {
                                    let has_proposed = proposed_action.is_some();
                                    let healthy = reply.contains("No critical");
                                    let recommendation = proposed_action
                                        .into_iter()
                                        .flat_map(|action| [action.description, action.title])
                                        .find(|text| !text.trim().is_empty())
                                        .unwrap_or_else(|| {
                                            tt(context, "No immediate remediation required.")
                                        });
                                    let formatted_rec = tt_with(
                                        context,
                                        "Suggested remediation: {recommendation}",
                                        &[("recommendation", &recommendation)],
                                    );
                                    let (rec_prefix, rec_body) =
                                        split_remediation_prefix(&formatted_rec, &recommendation);
                                    let rec_prefix = rec_prefix.to_owned();
                                    let rec_body = rec_body.to_owned();
                                    view! {
                                        <section
                                            aria-label=move || {
                                                tt(context, "FlowAI Diagnostic Result")
                                            }
                                            class="af-v2-callout af-svc-ai"
                                            data-tone="accent"
                                        >
                                            <div class="af-v2-callout-title">
                                                <Icon name=IconName::Sparkles />
                                                <h4 class="af-svc-ai-title">
                                                    {move || {
                                                        tt(context, "FlowAI Diagnostic Result")
                                                    }}
                                                </h4>
                                                <Badge
                                                    label=Signal::derive(move || {
                                                        if healthy {
                                                            tt(context, "Healthy")
                                                        } else {
                                                            tt(context, "Error detected")
                                                        }
                                                    })
                                                    tone=if healthy { "success" } else { "warning" }
                                                />
                                            </div>
                                            <p class="af-svc-ai-reply">{reply}</p>
                                            <p class="af-svc-ai-rec">
                                                {(!rec_prefix.is_empty()).then(|| view! {
                                                    <strong class="af-svc-ai-rec-label">
                                                        {rec_prefix}
                                                    </strong>
                                                })}
                                                {rec_body}
                                            </p>
                                            <Show when=move || has_proposed>
                                                <div class="af-svc-ai-actions">
                                                    <button
                                                        type="button"
                                                        class="af-v2-btn af-v2-btn--sm"
                                                        data-tone="accent"
                                                        on:click=move |_| remediation_open.set(true)
                                                    >
                                                        <span>
                                                            {move || {
                                                                tt(
                                                                    context,
                                                                    "Review Proposed Remediation",
                                                                )
                                                            }}
                                                        </span>
                                                        <Icon name=IconName::ChevronRight />
                                                    </button>
                                                </div>
                                            </Show>
                                        </section>
                                    }
                                })
                            }}
                        </Show>
                        <div class="af-v2-toolbar af-svc-logs-filterbar">
                            <div class="af-svc-logs-search">
                                <SearchInput value=query placeholder="Search journal logs" />
                            </div>
                            <div
                                class="af-v2-seg"
                                role="group"
                                aria-label=move || tt(context, "Log severity")
                            >
                                {["ALL", "ERROR", "WARN", "INFO"]
                                    .into_iter()
                                    .map(|level| {
                                        view! {
                                            <button
                                                type="button"
                                                aria-pressed=move || {
                                                    (severity.get() == level).to_string()
                                                }
                                                on:click=move |_| severity.set(level.into())
                                            >
                                                {move || tt(
                                                    context,
                                                    match level {
                                                        "ALL" => "All",
                                                        "ERROR" => "Error",
                                                        "WARN" => "Warning",
                                                        _ => "Info",
                                                    },
                                                )}
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        </div>
                        <Show when=move || logs.error.get().is_some()>
                            <div
                                role="alert"
                                class="af-v2-callout af-svc-logs-error"
                                data-tone="bad"
                            >
                                <div class="af-v2-callout-title af-svc-logs-alert">
                                    <Icon name=IconName::CircleAlert />
                                    <span>
                                        {move || {
                                            logs.error.get().map(|e| tt(context, &e.message))
                                        }}
                                    </span>
                                </div>
                            </div>
                        </Show>
                        <Show when=move || logs.loading.get()>
                            <p role="status" class="af-svc-logs-status">
                                {move || tt(context, "Reading journal…")}
                            </p>
                        </Show>
                        <div
                            class="af-v2-console af-v2-scroll af-svc-logs-console"
                            role="log"
                            aria-label=move || tt(context, "Systemd journal logs")
                            aria-live="off"
                        >
                            // Keyed, so a live-follow append creates one row instead of rebuilding them all.
                            <For
                                each=move || visible.with(|rows| keyed_console_lines(rows))
                                key=|line| line.key.clone()
                                children=move |line| {
                                    let LogRow { timestamp, level, message } = line.row;
                                    view! {
                                        <div class="af-v2-console-line">
                                            // The spaces separate fields for copied text and
                                            // screen readers; the grid drops whitespace-only runs.
                                            <span class="af-v2-console-ts">{timestamp}</span>
                                            {" "}
                                            <span class="af-v2-console-level" data-level=console_level_attr(level)>
                                                {level}
                                            </span>
                                            {" "}
                                            <span class="af-v2-console-msg">{message}</span>
                                        </div>
                                    }
                                }
                            />
                            <Show when=move || !logs.loading.get() && visible.with(Vec::is_empty)>
                                <p class="af-svc-logs-empty">
                                    {move || tt(context, "No journal lines match these filters.")}
                                </p>
                            </Show>
                        </div>
                    </div>
                    <div class="af-svc-dlg-foot">
                        <button
                            type="button"
                            class="af-v2-btn"
                            disabled=move || visible.with(Vec::is_empty)
                            on:click=move |_| {
                                if !context.is_admin() {
                                    return;
                                }
                                let output = output();
                                spawn_local(async move {
                                    match copy_text(&output).await {
                                        Ok(()) => context.toast(tt(context, "Logs copied"), false),
                                        Err(e) => context.toast(tt(context, &e), true),
                                    }
                                });
                            }
                        >
                            <Icon name=IconName::Copy />
                            <span>{move || tt(context, "Copy logs")}</span>
                        </button>
                        <button
                            type="button"
                            class="af-v2-btn"
                            disabled=move || visible.with(Vec::is_empty)
                            on:click=move |_| {
                                if context.is_admin() {
                                    if let Err(e) = download_logs(&unit.get_untracked(), &output()) {
                                        context.toast(tt(context, &e), true);
                                    }
                                }
                            }
                        >
                            <Icon name=IconName::Download />
                            <span>{move || tt(context, "Download logs")}</span>
                        </button>
                    </div>
                </div>
            </Modal>
            <Modal open=remediation_open title="Remediation proposed">
                {move || {
                    let proposed = ai_analysis
                        .get()
                        .and_then(|reply| reply.proposed_action)
                        .unwrap_or_default();
                    let title = proposed.title;
                    let desc = proposed.description;
                    view! {
                        <div data-ui="v2" class="af-svc-remediation">
                            <p class="af-svc-dlg-copy">
                                {move || tt(
                                    context,
                                    "FlowAI forwarded this proposed remediation to your Approval Inbox. No autonomous action has occurred.",
                                )}
                            </p>
                            {(!title.trim().is_empty()).then(|| view! {
                                <p class="af-svc-remediation-title">{title}</p>
                            })}
                            <p class="af-v2-code af-svc-remediation-desc">
                                {if desc.trim().is_empty() {
                                    tt(context, "Run orchestrated restart sequence.")
                                } else {
                                    desc
                                }}
                            </p>
                            <div class="af-svc-dlg-foot">
                                <button
                                    type="button"
                                    class="af-v2-btn-primary"
                                    on:click=move |_| {
                                        remediation_open.set(false);
                                        context.toast(
                                            tt(
                                                context,
                                                "Remediation was forwarded to your Approval Inbox.",
                                            ),
                                            false,
                                        );
                                    }
                                >
                                    {move || tt(context, "Acknowledge")}
                                </button>
                            </div>
                        </div>
                    }
                }}
            </Modal>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_and_live_lines_share_the_same_levels() {
        let stored = |level: &str, message: &str| {
            LogRow::from(ServiceLogEntry {
                level: level.into(),
                message: message.into(),
                ..Default::default()
            })
        };
        let live = |priority: &str| {
            LogRow::from(LogStreamEntry {
                priority: priority.into(),
                ..Default::default()
            })
        };
        for (level, expected) in [
            ("CRIT", "ERROR"),
            ("ERROR", "ERROR"),
            ("WARN", "WARN"),
            ("INFO", "INFO"),
            ("DEBUG", "INFO"),
        ] {
            assert_eq!(stored(level, "Listening").level, expected, "{level}");
        }
        for (priority, expected) in [("err", "ERROR"), ("warning", "WARN"), ("info", "INFO")] {
            assert_eq!(live(priority).level, expected, "{priority}");
        }
        assert_eq!(stored("INFO", "fatal: no config").level, "ERROR");
    }

    #[test]
    fn repeated_lines_keep_distinct_keys() {
        let row = LogRow::new("10:00".into(), "info", "Ready".into());
        let lines = keyed_console_lines(&[row.clone(), row]);
        assert_eq!(lines.len(), 2);
        assert_ne!(lines[0].key, lines[1].key);
    }
}
