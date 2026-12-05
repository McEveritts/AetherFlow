//! Administrator journal session and export controls.
use super::helpers::{copy_text, field, service_units};
use crate::state::{app, json_rows, use_api_when, PeerArea};
use crate::tabs::l10n::{tt, tt_with, Badge, Modal, SearchInput};
use af_web_core::{
    api::ApiClient,
    ws::{LogStreamConnection, LogStreamEvent, LogStreamFilter, LogStreamState},
};
use af_web_ui::{use_worker_rows, Icon, IconName};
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
    ts: String,
    level: String,
    msg: String,
}

/// Keys each line by its content plus its occurrence among identical lines, so a keyed `<For>` only creates
/// rows for new lines (live follow appends one; the line cap trims the oldest) instead of rebuilding the list.
fn keyed_console_lines(rows: &[Value]) -> Vec<ConsoleLine> {
    let mut seen = std::collections::HashMap::<(String, String, String), usize>::new();
    rows.iter()
        .map(|row| {
            let ts = field(row, &["timestamp", "time"]);
            let level = field(row, &["level"]);
            let msg = field(row, &["message"]);
            let nth = seen
                .entry((ts.clone(), level.clone(), msg.clone()))
                .and_modify(|n| *n += 1)
                .or_insert(0);
            let key = format!("{ts}\u{1f}{level}\u{1f}{msg}\u{1f}{nth}");
            ConsoleLine {
                key,
                ts,
                level,
                msg,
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
        <div data-ui="v2" class="af-svc-logs-host">
            <Modal open title="Service Logs">
                <div data-ui="v2" class="af-svc-logs">
                    <div class="af-svc-logs-sub">
                        <h3 class="af-svc-logs-name">
                            {move || {
                                service
                                    .with(|v| v.as_ref().map(|v| field(v, &["name", "id", "slug"])))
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
                                ai_analysis.get().map(|data| {
                                    let reply = field(&data, &["reply"]);
                                    let proposed = data
                                        .get("proposed_action")
                                        .filter(|v| v.is_object())
                                        .cloned();
                                    let has_proposed = proposed.is_some();
                                    let healthy = reply.contains("No critical");
                                    let recommendation = proposed
                                        .as_ref()
                                        .map(|p| field(p, &["description", "title"]))
                                        .filter(|s| !s.is_empty())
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
                                    let level_attr = console_level_attr(&line.level);
                                    view! {
                                        <div class="af-v2-console-line">
                                            // The spaces separate fields for copied text and
                                            // screen readers; the grid drops whitespace-only runs.
                                            <span class="af-v2-console-ts">{line.ts}</span>
                                            {" "}
                                            <span class="af-v2-console-level" data-level=level_attr>
                                                {line.level}
                                            </span>
                                            {" "}
                                            <span class="af-v2-console-msg">{line.msg}</span>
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
                        .and_then(|d| d.get("proposed_action").cloned())
                        .unwrap_or(Value::Null);
                    let title = field(&proposed, &["title", "action"]);
                    let desc = field(&proposed, &["description"]);
                    view! {
                        <div data-ui="v2" class="af-svc-remediation">
                            <p class="af-svc-dlg-copy">
                                {move || tt(
                                    context,
                                    "FlowAI forwarded this proposed remediation to your Approval Inbox. No autonomous action has occurred.",
                                )}
                            </p>
                            {(!title.is_empty()).then(|| view! {
                                <p class="af-svc-remediation-title">{title}</p>
                            })}
                            <p class="af-v2-code af-svc-remediation-desc">
                                {if desc.is_empty() {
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
    fn ai_debug_prompt_uses_tail_of_up_to_30_lines() {
        let lines = (1..=45).map(|i| format!("line-{i}")).collect::<Vec<_>>();
        let prompt = build_ai_debug_prompt("sonarr.service", &lines);
        assert!(prompt.contains("service 'sonarr.service'"));
        assert!(!prompt.contains("line-15\n"));
        assert!(prompt.contains("line-16"));
        assert!(prompt.contains("line-45"));
    }

    #[test]
    fn console_level_attr_maps_known_levels() {
        assert_eq!(console_level_attr("ERROR"), "error");
        assert_eq!(console_level_attr("WARN"), "warn");
        assert_eq!(console_level_attr("INFO"), "info");
        assert_eq!(console_level_attr("DEBUG"), "info");
    }

    #[test]
    fn keyed_console_lines_are_unique_and_stable_across_appends_and_trims() {
        let row = |ts: &str, msg: &str| json!({"timestamp": ts, "level": "INFO", "message": msg});
        let first = vec![row("t1", "a"), row("t1", "a"), row("t2", "b")];
        let keys = |rows: &[Value]| {
            keyed_console_lines(rows)
                .into_iter()
                .map(|line| line.key)
                .collect::<Vec<_>>()
        };
        let before = keys(&first);
        let unique = before.iter().collect::<std::collections::HashSet<_>>();
        assert_eq!(unique.len(), 3, "identical lines still get distinct keys");

        let mut appended = first.clone();
        appended.push(row("t3", "c"));
        assert_eq!(
            keys(&appended)[..3],
            before[..],
            "an append keeps every existing key"
        );

        let trimmed = appended[2..].to_vec();
        assert_eq!(
            keys(&trimmed)[0],
            before[2],
            "a front trim keeps the surviving keys"
        );

        let line = &keyed_console_lines(&first)[2];
        assert_eq!(
            (line.ts.as_str(), line.level.as_str(), line.msg.as_str()),
            ("t2", "INFO", "b")
        );
    }

    #[test]
    fn split_remediation_prefix_separates_translated_label_from_body() {
        assert_eq!(
            split_remediation_prefix("Suggested remediation: Restart Sonarr.", "Restart Sonarr."),
            ("Suggested remediation: ", "Restart Sonarr.")
        );
        assert_eq!(
            split_remediation_prefix("建议修复：重启 Sonarr", "重启 Sonarr"),
            ("建议修复：", "重启 Sonarr")
        );
        assert_eq!(
            split_remediation_prefix("Restart Sonarr now (recommended)", "Restart Sonarr"),
            ("", "Restart Sonarr now (recommended)")
        );
    }
}
