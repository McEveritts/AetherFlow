//! Administrator journal session and export controls.
use super::helpers::{copy_text, field, service_units};
use crate::state::{app, json_rows, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with, Badge, Modal, SearchInput};
use af_web_core::{
    api::ApiClient,
    ws::{LogStreamConnection, LogStreamEvent, LogStreamFilter, LogStreamState},
};
use af_web_ui::use_worker_rows;
use leptos::prelude::*;
use serde_json::{json, Value};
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

fn log_level(row: &Value) -> String {
    let explicit = field(row, &["level", "severity", "priority"]).to_ascii_uppercase();
    let message = field(row, &["message", "line"]).to_ascii_uppercase();
    if let Some(priority) = row["priority"]
        .as_u64()
        .or_else(|| row["priority"].as_str()?.parse().ok())
    {
        return match priority {
            0..=3 => "ERROR",
            4 => "WARN",
            _ => "INFO",
        }
        .into();
    }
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
    .into()
}
#[component]
pub(crate) fn ServiceLogsModal(
    open: RwSignal<bool>,
    service: RwSignal<Option<Value>>,
) -> impl IntoView {
    let context = app();
    let lines = RwSignal::new("100".to_string());
    let following = RwSignal::new(true);
    let query = RwSignal::new(String::new());
    let severity = RwSignal::new("ALL".to_string());
    let analyzing = RwSignal::new(false);
    let ai_analysis = RwSignal::new(None::<Value>);
    let ai_ticket = RwSignal::new(0u64);
    let remediation_open = RwSignal::new(false);
    let stream_entries = RwSignal::new(Vec::<Value>::new());
    let stream_state = RwSignal::new(LogStreamState::Fallback);
    let stream_closed_notice = RwSignal::new(None::<String>);
    let stream_conn = StoredValue::new_local(None::<LogStreamConnection>);
    on_cleanup(move || stream_conn.set_value(None));
    let units = Signal::derive(move || {
        service.with(|v| {
            let Some(v) = v else {
                return Vec::new();
            };
            service_units(v)
        })
    });
    let unit = RwSignal::new(String::new());
    Effect::new(move |_| {
        let requested = service.with(|v| {
            v.as_ref()
                .map(|v| field(v, &["initial_unit", "process", "id", "slug"]))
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
    let logs = use_api_when(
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
        logs.data.set(Value::Null);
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
            logs.data.set(Value::Null);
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
            if !active_open || stream_closed_notice.with_untracked(Option::is_none) {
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
                        items.push(entry);
                        if items.len() > cap {
                            let excess = items.len() - cap;
                            items.drain(0..excess);
                        }
                    });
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
        let data = logs.data.get();
        let mut source = data["logs"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| json_rows(&data));
        let streamed = stream_entries.get();
        if !streamed.is_empty() {
            source.extend(streamed);
        }
        let count = lines.get().parse::<usize>().unwrap_or(100);
        let start = source.len().saturating_sub(count);
        source
            .into_iter()
            .skip(start)
            .map(|v| {
                let mut row = if let Some(line) = v.as_str() {
                    json!({"message":line})
                } else {
                    v
                };
                if row["message"].is_null() {
                    row["message"] = row["line"].clone();
                }
                row["level"] = json!(log_level(&row));
                row
            })
            .collect::<Vec<_>>()
    });
    let searched = use_worker_rows(
        rows,
        query.into(),
        vec!["message".into(), "level".into(), "timestamp".into()],
    );
    let visible = Signal::derive(move || {
        let severity = severity.get();
        searched
            .get()
            .into_iter()
            .filter(|v| severity == "ALL" || v["level"] == severity)
            .collect::<Vec<_>>()
    });
    let output = move || {
        visible.with(|rows| {
            rows.iter()
                .map(|v| {
                    format!(
                        "{} [{}] {}",
                        field(v, &["timestamp", "time"]),
                        field(v, &["level"]),
                        field(v, &["message"])
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    };
    view! {
        <Modal open title="Service Logs">
            <div class="space-y-4 min-w-0">
                <div class="flex flex-wrap items-center justify-between gap-2">
                    <h3 class="font-semibold break-words">
                        {move || {
                            service.with(|v| v.as_ref().map(|v| field(v, &["name", "id", "slug"])))
                        }}
                    </h3>
                    <span data-testid="logs-stream-status">
                        {move || {
                            let (key, tone) = match stream_state.get() {
                                LogStreamState::Connected => ("PeerSwitch.liveLogsConnected", "success"),
                                LogStreamState::Connecting | LogStreamState::Reconnecting => {
                                    ("PeerSwitch.liveLogsConnecting", "muted")
                                }
                                LogStreamState::Closed => ("PeerSwitch.liveLogsClosed", "danger"),
                                LogStreamState::Fallback => ("PeerSwitch.liveLogsFallback", "muted"),
                            };
                            view! { <Badge label=tt(context, key) tone=tone /> }
                        }}
                    </span>
                </div>
                <Show when=move || stream_closed_notice.with(Option::is_some)>
                    <p
                        role="alert"
                        data-testid="logs-stream-closed"
                        class="af-notice af-notice-danger text-xs"
                    >
                        {move || stream_closed_notice.get().unwrap_or_default()}
                    </p>
                </Show>
                <div
                    class="flex flex-wrap gap-x-5 gap-y-2 items-center"
                    role="group"
                    aria-label=move || tt(context, "Log controls")
                >
                    <label class="text-xs text-slate-400">
                        {move || tt(context, "Unit ")}
                        <select
                            class="af-input max-w-full"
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
                    <label class="text-xs text-slate-400">
                        {move || tt(context, "Lines ")}
                        <select
                            class="af-input"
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
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-btn"
                            aria-pressed=move || following.get().to_string()
                            on:click=move |_| following.update(|v| *v = !*v)
                        >
                            {move || {
                                if following.get() {
                                    tt(context, "Services.pauseAutoRefresh")
                                } else {
                                    tt(context, "Services.resumeAutoRefresh")
                                }
                            }}
                        </button>
                        <button
                            type="button"
                            class="af-btn"
                            disabled=move || logs.loading.get()
                            on:click=move |_| logs.refresh()
                            aria-label=move || tt(context, "Refresh logs")
                        >
                            {move || tt(context, "Common.refresh")}
                        </button>
                        <Show when=move || context.is_admin()>
                            <button
                                type="button"
                                class="af-btn-primary"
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
                                        rows.iter()
                                            .map(|v| {
                                                format!(
                                                    "{} [{}] {}",
                                                    field(v, &["timestamp", "time"]),
                                                    field(v, &["level"]),
                                                    field(v, &["message"])
                                                )
                                            })
                                            .collect::<Vec<_>>()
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
                                        let body = json!({
                                            "message": prompt,
                                            "context_mode": "logs",
                                        });
                                        let result = ApiClient
                                            .post("/api/v1/auth/ai/support", Some(&body))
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
                                            Ok(data) => ai_analysis.set(Some(data)),
                                            Err(e) => context.toast(tt(context, &e.message), true),
                                        }
                                    });
                                }
                            >
                                {move || {
                                    if analyzing.get() {
                                        tt(context, "Analyzing logs…")
                                    } else {
                                        tt(context, "AI Auto-Debug")
                                    }
                                }}
                            </button>
                        </Show>
                    </div>
                </div>
                <Show when=move || ai_analysis.with(Option::is_some)>
                    {move || {
                        ai_analysis.get().map(|data| {
                            let reply = field(&data, &["reply"]);
                            let proposed = data.get("proposed_action").filter(|v| v.is_object()).cloned();
                            let has_proposed = proposed.is_some();
                            let healthy = reply.contains("No critical");
                            let recommendation = proposed
                                .as_ref()
                                .map(|p| field(p, &["description", "title"]))
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| tt(context, "No immediate remediation required."));
                            view! {
                                <section
                                    aria-label=move || tt(context, "FlowAI Diagnostic Result")
                                    class="af-subsection space-y-2"
                                >
                                    <div class="flex flex-wrap items-center justify-between gap-2">
                                        <h4 class="af-caps">
                                            {move || tt(context, "FlowAI Diagnostic Result")}
                                        </h4>
                                        <Badge
                                            label=Signal::derive(move || {
                                                if healthy {
                                                    tt(context, "HEALTHY")
                                                } else {
                                                    tt(context, "ERROR DETECTED")
                                                }
                                            })
                                            tone=if healthy { "success" } else { "warning" }
                                        />
                                    </div>
                                    <p class="text-xs text-slate-300 whitespace-pre-wrap break-words">
                                        {reply}
                                    </p>
                                    <p class="text-xs text-slate-300 break-words">
                                        {tt_with(
                                            context,
                                            "Suggested remediation: {recommendation}",
                                            &[("recommendation", &recommendation)],
                                        )}
                                    </p>
                                    <Show when=move || has_proposed>
                                        <div class="af-actions">
                                            <button
                                                type="button"
                                                class="af-btn"
                                                data-tone="accent"
                                                on:click=move |_| remediation_open.set(true)
                                            >
                                                {move || tt(context, "Review Proposed Remediation")}
                                            </button>
                                        </div>
                                    </Show>
                                </section>
                            }
                        })
                    }}
                </Show>
                <SearchInput value=query placeholder="Search journal logs" />
                <div
                    class="af-segmented"
                    role="group"
                    aria-label=move || tt(context, "Log severity")
                >
                    {["ALL", "ERROR", "WARN", "INFO"]
                        .into_iter()
                        .map(|level| {
                            view! {
                                <button
                                    type="button"
                                    class="af-tab"
                                    class:af-tab-active=move || severity.get() == level
                                    aria-pressed=move || (severity.get() == level).to_string()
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
                <Show when=move || logs.error.get().is_some()>
                    <p role="alert" class="text-rose-300 text-sm">
                        {move || logs.error.get().map(|e| tt(context, &e.message))}
                    </p>
                </Show>
                <Show when=move || logs.loading.get()>
                    <p role="status" class="text-xs text-slate-500">
                        {move || tt(context, "Reading journal…")}
                    </p>
                </Show>
                <div
                    class="af-code max-h-[50vh] min-h-48 overflow-auto obs-scroller p-4 font-mono text-xs space-y-2"
                    role="log"
                    aria-label=move || tt(context, "Systemd journal logs")
                    aria-live="off"
                >
                    {move || {
                        visible
                            .get()
                            .into_iter()
                            .map(|row| {
                                view! {
                                    <p class=match row["level"].as_str() {
                                        Some("ERROR") => {
                                            "text-rose-300 whitespace-pre-wrap break-all"
                                        }
                                        Some("WARN") => {
                                            "text-amber-300 whitespace-pre-wrap break-all"
                                        }
                                        _ => "text-slate-300 whitespace-pre-wrap break-all",
                                    }>
                                        {format!(
                                            "{} [{}] {}",
                                            field(&row, &["timestamp", "time"]),
                                            field(&row, &["level"]),
                                            field(&row, &["message"]),
                                        )}
                                    </p>
                                }
                            })
                            .collect_view()
                    }}
                    <Show when=move || !logs.loading.get() && visible.with(Vec::is_empty)>
                        <p class="text-slate-500">
                            {move || tt(context, "No journal lines match these filters.")}
                        </p>
                    </Show>
                </div>
                <div class="af-actions af-actions-end">
                    <button
                        type="button"
                        class="af-btn"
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
                        {move || tt(context, "Copy logs")}
                    </button>
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || visible.with(Vec::is_empty)
                        on:click=move |_| {
                            if context.is_admin() {
                                if let Err(e) = download_logs(&unit.get_untracked(), &output()) {
                                    context.toast(tt(context, &e), true);
                                }
                            }
                        }
                    >
                        {move || tt(context, "Download logs")}
                    </button>
                </div>
            </div>
        </Modal>
        <Modal open=remediation_open title="Remediation proposed">
            {move || {
                let proposed = ai_analysis
                    .get()
                    .and_then(|d| d.get("proposed_action").cloned())
                    .unwrap_or(Value::Null);
                let title = field(&proposed, &["title", "action"]);
                let desc = field(&proposed, &["description"]);
                view! {
                    <div class="space-y-4 min-w-0">
                        <p class="text-sm text-slate-300">
                            {move || tt(
                                context,
                                "FlowAI forwarded this proposed remediation to your Approval Inbox. No autonomous action has occurred.",
                            )}
                        </p>
                        {(!title.is_empty()).then(|| view! {
                            <p class="text-sm font-semibold text-amber-300 break-words">{title}</p>
                        })}
                        <p class="af-code text-xs font-mono text-emerald-300 p-3 break-words">
                            {if desc.is_empty() {
                                tt(context, "Run orchestrated restart sequence.")
                            } else {
                                desc
                            }}
                        </p>
                        <div class="flex justify-end">
                            <button
                                type="button"
                                class="af-btn-primary"
                                on:click=move |_| {
                                    remediation_open.set(false);
                                    context.toast(
                                        tt(context, "Remediation was forwarded to your Approval Inbox."),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_debug_prompt_uses_tail_of_up_to_30_lines() {
        let lines = (1..=45).map(|i| format!("line-{i}")).collect::<Vec<_>>();
        let prompt = build_ai_debug_prompt("sonarr.service", &lines);
        assert!(prompt.contains("service 'sonarr.service'"));
        assert!(!prompt.contains("line-15\n"));
        assert!(prompt.contains("line-16"));
        assert!(prompt.contains("line-45"));
    }
}
