//! Media library counts, scheduled tasks, provider connections, and demo telemetry.
use super::*;
use af_web_ui::{Icon, IconName};

pub(in crate::tabs::streaming) fn library_servers(
    servers: &[ProviderStatus],
) -> Vec<ProviderStatusView> {
    servers
        .iter()
        .filter(|server| is_library_status(&server.status) && server.library_counts.is_some())
        .map(ProviderStatus::ui_projection)
        .collect()
}

/// Whether a provider status counts as connected (case-insensitive).
pub(super) fn is_connected_status(status: &str) -> bool {
    status.trim().eq_ignore_ascii_case("connected")
}

/// Whether a provider's library counts are shown: connected or demo servers
/// (case-insensitive).
pub(super) fn is_library_status(status: &str) -> bool {
    is_connected_status(status) || status.trim().eq_ignore_ascii_case("demo")
}

pub(super) fn library_metric_icon(key: &str) -> IconName {
    match key {
        "movies" => IconName::Film,
        "series" => IconName::Tv,
        "episodes" => IconName::List,
        "collections" => IconName::Layers,
        "audio" => IconName::Music,
        _ => IconName::Layers,
    }
}

pub(super) fn library_grid_columns(servers: &[ProviderStatusView]) -> &'static str {
    let max_entries = servers
        .iter()
        .filter_map(|server| {
            server
                .library_counts
                .as_ref()
                .map(|c| c.metric_entries().len())
        })
        .max()
        .unwrap_or(4);
    if max_entries >= 5 {
        "5"
    } else {
        "4"
    }
}

/// UI v2 tone (`data-tone`) for a provider's status dot and chip. Demo servers read as
/// accent; every other status goes through the shared map (`provider_status_tone` in
/// `types.rs`, then `provider_status_v2_tone` in `live.rs`), so library, provider rows and
/// the live panels agree. Status tokens compare case-insensitively.
pub(super) fn provider_tone(status: &str) -> &'static str {
    let status = status.trim().to_ascii_lowercase();
    if status == "demo" {
        return "accent";
    }
    provider_status_v2_tone(provider_status_tone(&status))
}

/// Chip tone for a provider row: the dot's tone, or no chip tone for a plain (muted) fact.
pub(super) fn provider_chip_tone(status: &str) -> Option<&'static str> {
    let tone = provider_tone(status);
    (tone != "muted").then_some(tone)
}

/// R3.5: an OK (connected) provider row already shows a green dot, so its status reads as
/// quiet faint text; tone chips are kept for every other state.
pub(super) fn provider_status_is_quiet(status: &str) -> bool {
    provider_tone(status) == "ok"
}

/// Class list for a provider row's status label: faint text when quiet, a chip otherwise.
pub(super) fn provider_status_class(status: &str) -> &'static str {
    if provider_status_is_quiet(status) {
        "af-st-provider-status af-st-provider-status--quiet"
    } else {
        "af-v2-chip af-st-chip-xs af-st-provider-status"
    }
}

pub(super) fn provider_status_label_key(status: &str) -> &str {
    if status.trim().eq_ignore_ascii_case("demo") {
        "Demo"
    } else {
        provider_status_key(status)
    }
}

pub(super) fn scheduled_task_row_key(task: &ScheduledTask) -> String {
    format!(
        "{}:{}:{}:{}",
        task.provider.trim().to_ascii_lowercase(),
        task.server_name.trim().to_ascii_lowercase(),
        task.id.trim(),
        task.key.trim(),
    )
}

pub(super) fn scheduled_task_last_status_key(task: &ScheduledTask) -> Option<String> {
    let raw = task.last_execution_status.trim();
    if raw.is_empty() {
        return None;
    }
    if (task.is_running() || task.is_cancelling()) && raw.eq_ignore_ascii_case("completed") {
        Some("Last completed".to_string())
    } else {
        Some(fmt_label(raw))
    }
}

/// r8 R3.2: the last-run status label and its own timestamp form one meta fact
/// ("Last completed Dec 4, 3:25 AM"), joined by a space. Middots separate facts only.
/// An empty or "—" timestamp leaves the label alone.
pub(super) fn task_status_meta_token(label: &str, ended: &str) -> String {
    let label = label.trim();
    let ended = ended.trim();
    if ended.is_empty() || ended == "—" {
        label.to_string()
    } else if label.is_empty() {
        ended.to_string()
    } else {
        format!("{label} {ended}")
    }
}

pub(super) fn provider_version_label(provider: &str, version: &str) -> String {
    let provider_label = fmt_label(provider);
    let version = version.trim();
    match (provider_label.is_empty(), version.is_empty()) {
        (true, true) => String::new(),
        (false, true) => provider_label,
        (true, false) => version.to_string(),
        (false, false) => format!("{provider_label} {version}"),
    }
}

pub(super) fn scheduled_task_chip(task: &ScheduledTask) -> Option<(&'static str, &'static str)> {
    match task.state_tone() {
        "warning" => Some((task.state_key(), "warn")),
        "success" => Some((task.state_key(), "accent")),
        _ if task.last_execution_status.eq_ignore_ascii_case("failed") => Some(("Failed", "bad")),
        _ => None,
    }
}

/// R3.2: failed tasks among the non-highlighted ones that sit inside the closed-by-default
/// "More scheduled tasks" disclosure. Uses the same rule as the row's rose "Failed" chip.
pub(super) fn hidden_failed_task_count(tasks: &[ScheduledTask]) -> usize {
    tasks
        .iter()
        .filter(|t| !t.is_highlighted())
        .filter(|t| matches!(scheduled_task_chip(t), Some((_, "bad"))))
        .count()
}

pub(super) fn single_task_server_name(tasks: &[ScheduledTask]) -> Option<String> {
    let mut name: Option<&str> = None;
    for task in tasks {
        let trimmed = task.server_name.trim();
        if trimmed.is_empty() {
            continue;
        }
        match name {
            None => name = Some(trimmed),
            Some(existing) if existing.eq_ignore_ascii_case(trimmed) => {}
            Some(_) => return None,
        }
    }
    name.map(str::to_string)
}

#[component]
pub(in crate::tabs::streaming) fn LibraryOverview(
    servers: Signal<Vec<ProviderStatus>>,
) -> impl IntoView {
    let context = app();
    let connected_libraries = Memo::new(move |_| servers.with(|list| library_servers(list)));
    let server_keys = Memo::new(move |_| {
        connected_libraries.with(|list| list.iter().map(provider_view_row_key).collect::<Vec<_>>())
    });
    let grid_cols = Memo::new(move |_| connected_libraries.with(|list| library_grid_columns(list)));
    view! {
        <Show when=move || !connected_libraries.with(Vec::is_empty)>
            <section class="af-section af-v2-panel af-v2-panel--pad af-st-lib-panel">
                <div class="af-v2-panel-head">
                    <h2 class="af-st-panel-title">{move || tt(context, "Media library")}</h2>
                    <span class="af-v2-meta tabular-nums">
                        {move || {
                            let count = connected_libraries.with(Vec::len);
                            if count == 1 {
                                tt(context, "1 server")
                            } else {
                                tt_with(
                                    context,
                                    "{count} servers",
                                    &[("count", &count.to_string())],
                                )
                            }
                        }}
                    </span>
                </div>
                <div class="af-st-lib-servers">
                    <For
                        each=move || server_keys.get()
                        key=|row_key| row_key.clone()
                        let:row_key
                    >
                        {
                            let lookup_key = row_key.clone();
                            let server = Memo::new(move |_| {
                                connected_libraries.with(|list| {
                                    list.iter()
                                        .find(|s| provider_view_row_key(s) == lookup_key)
                                        .cloned()
                                })
                            });
                            let server_name = Memo::new(move |_| {
                                server.with(|s| {
                                    let Some(s) = s.as_ref() else {
                                        return String::new();
                                    };
                                    if s.name.trim().is_empty() {
                                        fmt_label(&s.provider)
                                    } else {
                                        s.name.clone()
                                    }
                                })
                            });
                            let meta_text = Memo::new(move |_| {
                                server.with(|s| {
                                    let Some(s) = s.as_ref() else {
                                        return String::new();
                                    };
                                    let display_name = if s.name.trim().is_empty() {
                                        fmt_label(&s.provider)
                                    } else {
                                        s.name.clone()
                                    };
                                    let provider_label = fmt_label(&s.provider);
                                    let mut meta_parts: Vec<String> = Vec::new();
                                    if !provider_label.is_empty()
                                        && !display_name.eq_ignore_ascii_case(&provider_label)
                                    {
                                        meta_parts.push(provider_label);
                                    }
                                    let version = s.version.trim();
                                    if !version.is_empty() {
                                        meta_parts.push(version.to_string());
                                    }
                                    meta_parts.join(" ")
                                })
                            });
                            let dot_tone = Memo::new(move |_| {
                                server.with(|s| {
                                    s.as_ref()
                                        .map(|s| provider_tone(&s.status))
                                        .unwrap_or("muted")
                                })
                            });
                            let is_demo = Memo::new(move |_| {
                                server.with(|s| {
                                    s.as_ref()
                                        .is_some_and(|s| s.status.trim().eq_ignore_ascii_case("demo"))
                                })
                            });
                            let provider_attr = Memo::new(move |_| {
                                server.with(|s| {
                                    s.as_ref()
                                        .map(|s| s.provider.trim().to_ascii_lowercase())
                                        .unwrap_or_default()
                                })
                            });
                            let counts = Memo::new(move |_| {
                                server.with(|s| s.as_ref().and_then(|s| s.library_counts.clone()))
                            });
                            view! {
                                <div class="af-st-lib-srv">
                                    <div class="af-st-lib-srv-head">
                                        <span
                                            class="af-v2-dot"
                                            data-tone=move || dot_tone.get()
                                            aria-hidden="true"
                                        ></span>
                                        <h3 class="af-st-lib-srv-name min-w-0 break-words">
                                            {move || server_name.get()}
                                        </h3>
                                        <Show
                                            when=move || is_demo.get()
                                            fallback=move || {
                                                view! {
                                                    <span class="sr-only">
                                                        {move || tt(context, "Connected")}
                                                    </span>
                                                }
                                            }
                                        >
                                            <span
                                                class="af-v2-chip af-st-chip-xs"
                                                data-tone="accent"
                                            >
                                                {move || tt(context, "Demo")}
                                            </span>
                                        </Show>
                                        <Show when=move || !meta_text.with(String::is_empty)>
                                            <span class="af-st-lib-srv-meta">
                                                {move || meta_text.get()}
                                            </span>
                                        </Show>
                                    </div>
                                    <div
                                        class="af-st-lib-grid"
                                        data-cols=move || grid_cols.get()
                                        data-testid="streaming-library-grid"
                                        data-provider=move || provider_attr.get()
                                    >
                                        {move || {
                                            let locale = crate::tabs::l10n::locale(context);
                                            let entries = counts.with(|c| {
                                                c.as_ref()
                                                    .map(LibraryCountsView::metric_entries)
                                                    .unwrap_or_default()
                                            });
                                            entries
                                                .into_iter()
                                                .map(|(label, key, count)| {
                                                    let formatted =
                                                        format_library_count(count, &locale);
                                                    let test_id = format!("library-count-{key}");
                                                    let icon = library_metric_icon(key);
                                                    view! {
                                                        <div class="af-st-lib-tile">
                                                            <p class="af-st-lib-k">
                                                                <Icon
                                                                    name=icon
                                                                    class="af-st-lib-icon"
                                                                />
                                                                <span>{tt(context, label)}</span>
                                                            </p>
                                                            <p
                                                                class="af-st-lib-v tabular-nums"
                                                                data-testid=test_id
                                                            >
                                                                {formatted}
                                                            </p>
                                                        </div>
                                                    }
                                                })
                                                .collect_view()
                                        }}
                                    </div>
                                </div>
                            }
                        }
                    </For>
                </div>
            </section>
        </Show>
    }
}

#[cfg(test)]
pub(in crate::tabs::streaming) fn partition_scheduled_tasks(
    tasks: &[ScheduledTask],
) -> (Vec<ScheduledTask>, Vec<ScheduledTask>) {
    let mut highlighted = Vec::new();
    let mut rest = Vec::new();
    for task in tasks {
        if task.is_highlighted() {
            highlighted.push(task.clone());
        } else {
            rest.push(task.clone());
        }
    }
    (highlighted, rest)
}

#[component]
pub(super) fn ScheduledTaskRow(
    row_key: String,
    tasks: Memo<Vec<ScheduledTask>>,
    busy_task: RwSignal<Option<String>>,
    on_trigger: Callback<(String, String, &'static str)>,
) -> impl IntoView {
    let context = app();
    let lookup_key = row_key.clone();
    let task = Memo::new(move |_| {
        tasks.with(|list| {
            list.iter()
                .find(|t| scheduled_task_row_key(t) == lookup_key)
                .cloned()
        })
    });
    let task_key_attr =
        Memo::new(move |_| task.with(|t| t.as_ref().map(|t| t.key.clone()).unwrap_or_default()));
    let state_key = Memo::new(move |_| {
        task.with(|t| t.as_ref().map(ScheduledTask::state_key).unwrap_or("Idle"))
    });
    let is_running =
        Memo::new(move |_| task.with(|t| t.as_ref().is_some_and(ScheduledTask::is_running)));
    let is_cancelling =
        Memo::new(move |_| task.with(|t| t.as_ref().is_some_and(ScheduledTask::is_cancelling)));
    let chip = Memo::new(move |_| task.with(|t| t.as_ref().and_then(scheduled_task_chip)));
    let task_name =
        Memo::new(move |_| task.with(|t| t.as_ref().map(|t| t.name.clone()).unwrap_or_default()));
    let progress =
        Memo::new(move |_| task.with(|t| t.as_ref().and_then(ScheduledTask::progress_clamped)));
    let progress_text = Memo::new(move |_| {
        let locale = crate::tabs::l10n::locale(context);
        task.with(|t| t.as_ref().and_then(|t| t.format_progress(&locale)))
    });
    let description = Memo::new(move |_| {
        task.with(|t| {
            t.as_ref()
                .map(|t| t.description.trim().to_string())
                .unwrap_or_default()
        })
    });
    let meta_source = Memo::new(move |_| {
        task.with(|t| {
            t.as_ref().map(|t| {
                (
                    t.category.trim().to_string(),
                    t.server_name.trim().to_string(),
                    t.provider.trim().to_string(),
                    scheduled_task_last_status_key(t),
                    t.last_execution_end.trim().to_string(),
                )
            })
        })
    });
    let error_text = Memo::new(move |_| {
        task.with(|t| {
            let t = t.as_ref()?;
            if t.last_execution_status.eq_ignore_ascii_case("failed") {
                let msg = t.last_error_message.trim();
                (!msg.is_empty()).then(|| msg.to_string())
            } else {
                None
            }
        })
    });
    let control_target = Memo::new(move |_| {
        task.with(|t| {
            let t = t.as_ref()?;
            if matches!(t.provider.as_str(), "jellyfin" | "emby") && !t.id.is_empty() {
                Some((t.provider.clone(), t.id.clone()))
            } else {
                None
            }
        })
    });
    let show_inline_bar = Memo::new(move |_| is_running.get() && progress.with(Option::is_some));

    view! {
        <div
            class="af-v2-row af-st-task-row"
            data-testid="scheduled-task-row"
            data-task-key=move || task_key_attr.get()
            data-task-state=move || state_key.get()
        >
            <div class="af-st-task-main min-w-0">
                <div class="af-st-task-head">
                    <span class="af-st-task-name min-w-0">{move || task_name.get()}</span>
                    {move || {
                        chip.get().map(|(chip_key, tone)| view! {
                            <span class="af-v2-chip af-st-chip-xs" data-tone=tone>
                                {move || tt(context, chip_key)}
                            </span>
                        })
                    }}
                    <Show when=move || !is_running.get() && !is_cancelling.get()>
                        <span class="sr-only">{move || tt(context, state_key.get())}</span>
                    </Show>
                    {move || {
                        if show_inline_bar.get() {
                            return None;
                        }
                        progress_text.get().map(|pct| view! {
                            <span
                                class="af-st-task-pct tabular-nums"
                                data-testid="scheduled-task-progress"
                            >
                                {pct}
                            </span>
                        })
                    }}
                </div>
                <Show when=move || show_inline_bar.get()>
                    <div class="af-st-task-progress">
                        <progress
                            class="af-st-task-meter"
                            max="100"
                            value=move || {
                                progress
                                    .get()
                                    .map(|pct| format!("{pct:.1}"))
                                    .unwrap_or_default()
                            }
                            aria-label=move || task_name.get()
                        ></progress>
                        <Show when=move || progress_text.with(Option::is_some)>
                            <span
                                class="af-st-task-pct tabular-nums"
                                data-testid="scheduled-task-progress"
                            >
                                {move || progress_text.get().unwrap_or_default()}
                            </span>
                        </Show>
                    </div>
                </Show>
                <Show when=move || !description.with(String::is_empty)>
                    <p class="af-st-task-desc">{move || description.get()}</p>
                </Show>
                {move || {
                    let (category, server_name, provider, status_key, last_end) =
                        meta_source.get()?;
                    let mut meta_tokens: Vec<String> = Vec::new();
                    if !category.is_empty() {
                        meta_tokens.push(category);
                    }
                    if !server_name.is_empty() {
                        meta_tokens.push(server_name);
                    } else if !provider.is_empty() {
                        meta_tokens.push(fmt_label(&provider));
                    }
                    if let Some(status_label_key) = status_key {
                        let ended = if last_end.is_empty() {
                            String::new()
                        } else {
                            fmt_time_smart(context, &last_end)
                        };
                        meta_tokens
                            .push(task_status_meta_token(&tt(context, &status_label_key), &ended));
                    }
                    (!meta_tokens.is_empty()).then(|| view! {
                        <div class="af-st-task-meta">
                            {meta_tokens
                                .into_iter()
                                .enumerate()
                                .map(|(idx, token)| {
                                    let tip = token.clone();
                                    view! {
                                        {(idx > 0).then(|| view! {
                                            <span class="af-v2-sep" aria-hidden="true">"·"</span>
                                        })}
                                        <span title=tip>{token}</span>
                                    }
                                })
                                .collect_view()}
                        </div>
                    })
                }}
                <p
                    role="status"
                    class=move || {
                        if error_text.with(Option::is_some) {
                            "af-st-task-error"
                        } else {
                            "af-st-live-empty"
                        }
                    }
                >
                    {move || error_text.get().unwrap_or_default()}
                </p>
            </div>
            <Show when=move || context.is_admin() && control_target.with(Option::is_some)>
                <div class="af-st-task-actions shrink-0">
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        disabled=move || {
                            let busy_matches = control_target.with(|target| {
                                target.as_ref().is_some_and(|(prov, id)| {
                                    let busy_key = format!("{prov}:{id}");
                                    busy_task.with(|b| b.as_deref() == Some(busy_key.as_str()))
                                })
                            });
                            is_cancelling.get()
                                || busy_matches
                                || !context.can_write_area(crate::state::PeerArea::Services)
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Services, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if let Some((provider_click, id_click)) = control_target.get_untracked()
                            {
                                let action: &'static str = if is_running.get_untracked() {
                                    "stop"
                                } else {
                                    "start"
                                };
                                on_trigger.run((provider_click, id_click, action));
                            }
                        }
                    >
                        {move || {
                            if is_running.get() || is_cancelling.get() {
                                view! { <Icon name=IconName::Square class="af-st-btn-icon" /> }
                                    .into_any()
                            } else {
                                view! { <Icon name=IconName::Play class="af-st-btn-icon" /> }
                                    .into_any()
                            }
                        }}
                        <span>
                            {move || {
                                let label_key = if is_cancelling.get() {
                                    "Cancelling"
                                } else if is_running.get() {
                                    "Stop"
                                } else {
                                    "Run"
                                };
                                tt(context, label_key)
                            }}
                        </span>
                    </button>
                </div>
            </Show>
        </div>
    }
}

#[component]
pub(in crate::tabs::streaming) fn ScheduledTasksSection(
    decoded: Memo<Dashboard>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let tasks = Memo::new(move |_| decoded.with(|d| d.scheduled_tasks.clone()));
    let busy_task = RwSignal::new(None::<String>);
    let generation = RwSignal::new(0u64);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        generation.update(|n| *n = n.wrapping_add(1));
        busy_task.set(None);
    });
    let trigger = Callback::new(
        move |(provider, task_id, action): (String, String, &'static str)| {
            if !context.is_admin_untracked()
                || !context.can_write_area_untracked(crate::state::PeerArea::Services)
                || busy_task.with_untracked(Option::is_some)
            {
                return;
            }
            let session_epoch = context.session_epoch.get_untracked();
            let server_epoch = context.server_epoch.get_untracked();
            let grant_epoch =
                context.area_revocation_epoch_untracked(crate::state::PeerArea::Services);
            generation.update(|n| *n = n.wrapping_add(1));
            let ticket = generation.get_untracked();
            let key = format!("{provider}:{task_id}");
            busy_task.set(Some(key));
            let encoded_id = percent_encode_header_component(&task_id);
            let path = format!("/api/v1/admin/streaming/tasks/{encoded_id}/command");
            let body = json!({
                "provider": provider,
                "action": action,
            });
            spawn_local(async move {
                let result = ApiClient.post(&path, Some(&body)).await;
                let is_current = generation.try_get_untracked() == Some(ticket)
                    && context.session_epoch.try_get_untracked() == Some(session_epoch)
                    && context.server_epoch.try_get_untracked() == Some(server_epoch)
                    && context.area_revocation_epoch_untracked(crate::state::PeerArea::Services)
                        == grant_epoch;
                if !is_current {
                    return;
                }
                busy_task.set(None);
                match result {
                    Ok(data) => {
                        let msg = data["message"].as_str().unwrap_or(if action == "stop" {
                            "Scheduled task stop requested."
                        } else {
                            "Scheduled task started."
                        });
                        context.toast(tt(context, msg), false);
                        on_changed.run(());
                    }
                    Err(error) => {
                        context.toast(tt(context, &error.message), true);
                    }
                }
            });
        },
    );

    let highlighted_keys = Memo::new(move |_| {
        tasks.with(|all| {
            all.iter()
                .filter(|t| t.is_highlighted())
                .map(scheduled_task_row_key)
                .collect::<Vec<_>>()
        })
    });
    let rest_keys = Memo::new(move |_| {
        tasks.with(|all| {
            all.iter()
                .filter(|t| !t.is_highlighted())
                .map(scheduled_task_row_key)
                .collect::<Vec<_>>()
        })
    });
    let running_count =
        Memo::new(move |_| tasks.with(|all| all.iter().filter(|t| t.is_running()).count()));
    let single_server = Memo::new(move |_| tasks.with(|all| single_task_server_name(all)));
    let hidden_failed = Memo::new(move |_| tasks.with(|all| hidden_failed_task_count(all)));
    let more_open = RwSignal::new(false);

    view! {
        <Show when=move || !tasks.with(Vec::is_empty)>
            <section class="af-section af-v2-panel af-v2-panel--pad af-st-tasks-panel">
                <div class="af-v2-panel-head">
                    <h2 class="af-st-panel-title">
                        {move || tt(context, "Scheduled tasks")}
                    </h2>
                    <span class="af-v2-meta tabular-nums">
                        <span role="status">
                            {move || {
                                let count = running_count.get();
                                if count > 0 {
                                    tt_with(
                                        context,
                                        "Running tasks: {count}",
                                        &[("count", &count.to_string())],
                                    )
                                } else {
                                    String::new()
                                }
                            }}
                        </span>
                        {move || {
                            if running_count.get() == 0 {
                                single_server.get()
                            } else {
                                None
                            }
                        }}
                    </span>
                </div>
                <Show when=move || !highlighted_keys.with(Vec::is_empty)>
                    <div class="af-v2-rows af-st-task-rows">
                        <For
                            each=move || highlighted_keys.get()
                            key=|row_key| row_key.clone()
                            let:row_key
                        >
                            <ScheduledTaskRow
                                row_key
                                tasks
                                busy_task
                                on_trigger=trigger
                            />
                        </For>
                    </div>
                </Show>
                <Show when=move || !rest_keys.with(Vec::is_empty)>
                    <details
                        class="af-v2-disclosure af-st-tasks-more"
                        prop:open=move || more_open.get()
                        on:toggle=move |ev| {
                            if let Some(el) = ev
                                .target()
                                .and_then(|t| t.dyn_into::<web_sys::HtmlDetailsElement>().ok())
                            {
                                let is_open = el.open();
                                if more_open.get_untracked() != is_open {
                                    more_open.set(is_open);
                                }
                            }
                        }
                    >
                        <summary class="af-disclosure af-st-tasks-more-summary">
                            <Icon name=IconName::ChevronDown class="af-v2-disclosure-chev" />
                            <span>
                                {move || {
                                    let rest_count = rest_keys.with(Vec::len);
                                    tt_with(
                                        context,
                                        "More scheduled tasks ({count})",
                                        &[("count", &rest_count.to_string())],
                                    )
                                }}
                            </span>
                            {move || {
                                let failed = hidden_failed.get();
                                (failed > 0).then(|| view! {
                                    <span
                                        class="af-v2-chip af-st-chip-xs af-st-tasks-failed"
                                        data-tone="bad"
                                    >
                                        {move || tt_with(
                                            context,
                                            "{count} failed",
                                            &[("count", &failed.to_string())],
                                        )}
                                    </span>
                                })
                            }}
                        </summary>
                        <div class="af-v2-rows af-st-task-rows">
                            <For
                                each=move || rest_keys.get()
                                key=|row_key| row_key.clone()
                                let:row_key
                            >
                                <ScheduledTaskRow
                                    row_key
                                    tasks
                                    busy_task
                                    on_trigger=trigger
                                />
                            </For>
                        </div>
                    </details>
                </Show>
            </section>
        </Show>
    }
}

/// "Provider connections" disclosure (closed by default) wrapping [`ProviderCards`].
#[component]
pub(in crate::tabs::streaming) fn ProviderConnections(
    servers: Signal<Vec<ProviderStatus>>,
    config: RwSignal<ProviderStatus>,
    config_open: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || !servers.with(Vec::is_empty)>
            <details class="af-v2-panel af-v2-panel--pad af-v2-disclosure af-st-providers-disc">
                <summary class="af-disclosure af-v2-panel-head af-st-providers-summary">
                    <span class="af-st-providers-title">
                        <Icon name=IconName::ChevronDown class="af-v2-disclosure-chev" />
                        <span>{move || tt(context, "Provider connections")}</span>
                    </span>
                    <span class="af-v2-meta tabular-nums">
                        {move || servers.with(|servers| tt_with(
                            context,
                            "{connected} of {total} connected",
                            &[
                                ("connected", &servers.iter().filter(|s| is_connected_status(&s.status)).count().to_string()),
                                ("total", &servers.len().to_string()),
                            ],
                        ))}
                    </span>
                </summary>
                <ProviderCards servers config config_open />
            </details>
        </Show>
    }
}

#[component]
pub(in crate::tabs::streaming) fn ProviderCards(
    servers: Signal<Vec<ProviderStatus>>,
    config: RwSignal<ProviderStatus>,
    config_open: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    let server_views = Memo::new(move |_| {
        servers.with(|list| {
            list.iter()
                .map(ProviderStatus::ui_projection)
                .collect::<Vec<_>>()
        })
    });
    let server_keys = Memo::new(move |_| {
        server_views.with(|list| list.iter().map(provider_view_row_key).collect::<Vec<_>>())
    });
    view! {
        <div class="af-v2-rows af-st-provider-rows empty:hidden">
            <For
                each=move || server_keys.get()
                key=|row_key| row_key.clone()
                let:row_key
            >
                {
                    let lookup_key = row_key.clone();
                    let server = Memo::new(move |_| {
                        server_views.with(|list| {
                            list.iter()
                                .find(|s| provider_view_row_key(s) == lookup_key)
                                .cloned()
                        })
                    });
                    let dot_tone = Memo::new(move |_| {
                        server.with(|s| {
                            s.as_ref()
                                .map(|s| provider_tone(&s.status))
                                .unwrap_or("muted")
                        })
                    });
                    let status_chip_tone = Memo::new(move |_| {
                        server.with(|s| {
                            s.as_ref()
                                .filter(|s| !provider_status_is_quiet(&s.status))
                                .and_then(|s| provider_chip_tone(&s.status))
                        })
                    });
                    let status_class = Memo::new(move |_| {
                        server.with(|s| {
                            provider_status_class(s.as_ref().map_or("", |s| s.status.as_str()))
                        })
                    });
                    let status_key = Memo::new(move |_| {
                        server.with(|s| {
                            s.as_ref()
                                .map(|s| provider_status_label_key(&s.status).to_string())
                                .unwrap_or_else(|| "Unrecorded".to_string())
                        })
                    });
                    let version_chip = Memo::new(move |_| {
                        server.with(|s| {
                            s.as_ref()
                                .map(|s| provider_version_label(&s.provider, &s.version))
                                .unwrap_or_default()
                        })
                    });
                    let server_name = Memo::new(move |_| {
                        server.with(|s| {
                            s.as_ref()
                                .map(|s| s.name.trim().to_string())
                                .unwrap_or_default()
                        })
                    });
                    let error_info = Memo::new(move |_| {
                        server.with(|s| {
                            let s = s.as_ref()?;
                            let msg = s.error_message.as_deref().unwrap_or("").trim();
                            if msg.is_empty() {
                                return None;
                            }
                            let tone = match provider_status_tone(&s.status) {
                                "danger" => "bad",
                                "warning" => "warn",
                                _ => "accent",
                            };
                            Some((msg.to_string(), tone))
                        })
                    });
                    view! {
                        <section class="af-tile af-v2-row af-st-provider-row">
                            <div class="af-st-provider-main min-w-0">
                                <div class="af-st-provider-head">
                                    <span
                                        class="af-v2-dot"
                                        data-tone=move || dot_tone.get()
                                        aria-hidden="true"
                                    ></span>
                                    <h3 class="af-st-provider-name min-w-0 break-words">
                                        {move || {
                                            let name = server_name.get();
                                            if name.is_empty() {
                                                tt(context, "Unnamed server")
                                            } else {
                                                name
                                            }
                                        }}
                                    </h3>
                                    <Show when=move || !version_chip.with(String::is_empty)>
                                        <span class="af-v2-chip af-st-chip-xs">
                                            {move || version_chip.get()}
                                        </span>
                                    </Show>
                                    <span
                                        class=move || status_class.get()
                                        data-tone=move || status_chip_tone.get()
                                    >
                                        {move || {
                                            let key = status_key.get();
                                            af_web_core::format::humanize_identifier(
                                                &tt(context, &key),
                                            )
                                        }}
                                    </span>
                                </div>
                                {move || {
                                    let locale = crate::tabs::l10n::locale(context);
                                    let meta_items = server.with(|server| {
                                        let Some(server) = server.as_ref() else {
                                            return Vec::new();
                                        };
                                        let mut items: Vec<String> = Vec::new();
                                        let sid = server.server_id.trim();
                                        if !sid.is_empty() {
                                            items.push(sid.to_string());
                                        }
                                        if is_library_status(&server.status) {
                                            if let Some(counts) = server.library_counts.as_ref() {
                                                for (label, _, count) in counts
                                                    .metric_entries()
                                                    .into_iter()
                                                    .filter(|(_, _, count)| *count > 0)
                                                {
                                                    items.push(format!(
                                                        "{}: {}",
                                                        tt(context, label),
                                                        format_library_count(count, &locale)
                                                    ));
                                                }
                                            }
                                        }
                                        items
                                    });
                                    (!meta_items.is_empty()).then(|| view! {
                                        <div class="af-st-provider-meta">
                                            {meta_items
                                                .into_iter()
                                                .enumerate()
                                                .map(|(idx, item)| {
                                                    let tip = item.clone();
                                                    view! {
                                                        {(idx > 0).then(|| view! {
                                                            <span
                                                                class="af-v2-sep"
                                                                aria-hidden="true"
                                                            >
                                                                "·"
                                                            </span>
                                                        })}
                                                        <span title=tip>{item}</span>
                                                    }
                                                })
                                                .collect_view()}
                                        </div>
                                    })
                                }}
                                <div
                                    role="status"
                                    class=move || {
                                        if error_info.with(Option::is_some) {
                                            "af-v2-callout af-st-provider-error"
                                        } else {
                                            "af-st-live-empty"
                                        }
                                    }
                                    data-tone=move || {
                                        error_info.with(|info| info.as_ref().map(|(_, tone)| *tone))
                                    }
                                >
                                    <Show when=move || error_info.with(Option::is_some)>
                                        <Icon
                                            name=IconName::CircleAlert
                                            class="af-st-callout-icon"
                                        />
                                    </Show>
                                    <span>
                                        {move || {
                                            error_info
                                                .get()
                                                .map(|(msg, _)| tt(context, &msg))
                                                .unwrap_or_default()
                                        }}
                                    </span>
                                </div>
                            </div>
                            <Show when=move || context.is_admin()>
                                <div class="af-st-provider-actions shrink-0">
                                    <button
                                        type="button"
                                        class="af-v2-btn af-v2-btn--sm"
                                        disabled=move || {
                                            !context.can_write_area(
                                                crate::state::PeerArea::Settings,
                                            )
                                        }
                                        title=move || {
                                            context
                                                .area_block_reason(
                                                    crate::state::PeerArea::Settings,
                                                    true,
                                                )
                                                .unwrap_or_default()
                                        }
                                        on:click=move |_| {
                                            if !context.is_admin_untracked()
                                                || !context.can_write_area_untracked(
                                                    crate::state::PeerArea::Settings,
                                                )
                                            {
                                                return;
                                            }
                                            if let Some(selected) = server.get_untracked() {
                                                config.set(selected.to_provider_status());
                                                config_open.set(true);
                                            }
                                        }
                                    >
                                        <Icon name=IconName::Settings class="af-st-btn-icon" />
                                        <span>{move || tt(context, "Connection & identity")}</span>
                                    </button>
                                </div>
                            </Show>
                        </section>
                    }
                }
            </For>
        </div>
    }
}

#[component]
pub(in crate::tabs::streaming) fn DemoTelemetryBanner(
    dashboard: crate::state::ApiResource,
    decoded: Memo<Dashboard>,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let is_demo_mode = Memo::new(move |_| decoded.with(|d| d.live_summary.is_demo_mode));
    let show_banner = Signal::derive(move || {
        !dashboard.data.with(Value::is_null)
            && servers
                .with(|list| demo_controls_visible(context.is_admin(), list, is_demo_mode.get()))
    });
    let confirm_open = RwSignal::new(false);
    let pending_action = RwSignal::new(String::new());
    let typed_confirmation = RwSignal::new(String::new());
    let stale_error = RwSignal::new(None::<&'static str>);
    let busy = RwSignal::new(false);
    let demo_ticket = RwSignal::new(0u64);

    let block_reason = Signal::derive(move || {
        let action = pending_action.get();
        if action.is_empty() {
            return None;
        }
        let loaded = !dashboard.data.with(Value::is_null);
        let has_error = dashboard.error.with(Option::is_some);
        let demo = is_demo_mode.get();
        servers.with(|list| {
            demo_submission_block_reason(context.is_admin(), loaded, has_error, list, demo, &action)
        })
    });

    let confirm_captured = crate::tabs::l10n::guard_modal_server_switch(confirm_open);

    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        confirm_open.set(false);
        pending_action.set(String::new());
        typed_confirmation.set(String::new());
        stale_error.set(None);
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            confirm_open.set(false);
            typed_confirmation.set(String::new());
            stale_error.set(None);
        }
    });
    Effect::new(move |_| {
        if !confirm_open.get() {
            typed_confirmation.set(String::new());
            stale_error.set(None);
        }
    });

    let open_confirm = move |action: &'static str| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
            || busy.get_untracked()
            || dashboard.data.with_untracked(Value::is_null)
            || dashboard.error.with_untracked(Option::is_some)
        {
            return;
        }
        let demo = is_demo_mode.get_untracked();
        if servers.with_untracked(|list| {
            demo_submission_block_reason(
                context.is_admin_untracked(),
                true,
                false,
                list,
                demo,
                action,
            )
            .is_some()
        }) {
            return;
        }
        stale_error.set(None);
        pending_action.set(action.into());
        typed_confirmation.set(String::new());
        confirm_open.set(true);
    };

    let submit_demo = Callback::new(move |()| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
        {
            return;
        }
        let server_epoch = context.server_epoch.get_untracked();
        let current_server = context.active_server_id.get_untracked();
        if let Some(captured) = confirm_captured.get_untracked() {
            if captured.server_epoch != server_epoch || captured.server_id != current_server {
                confirm_open.set(false);
                context.toast(tt(context, "PeerSwitch.staleConfirmBlocked"), true);
                return;
            }
        }
        let action = pending_action.get_untracked();
        let typed = typed_confirmation.get_untracked();
        if !demo_action_confirmed(&action, &typed) {
            return;
        }
        let loaded = !dashboard.data.with_untracked(Value::is_null);
        let has_error = dashboard.error.with_untracked(Option::is_some);
        let demo = is_demo_mode.get_untracked();
        let blocked = servers.with_untracked(|list| {
            demo_submission_block_reason(
                context.is_admin_untracked(),
                loaded,
                has_error,
                list,
                demo,
                &action,
            )
        });
        if let Some(reason) = blocked {
            stale_error.set(Some(reason));
            context.toast(tt(context, reason), true);
            return;
        }
        stale_error.set(None);
        demo_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = demo_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Services,
            true,
            true,
            demo_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, demo_ticket, ticket);
        spawn_local(async move {
            let body =
                serde_json::to_value(StreamingDemoRequest { action: &action }).unwrap_or_default();
            let result = ApiClient
                .post("/api/v1/admin/streaming/demo", Some(&body))
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(value) => {
                    let _response = contracts::decode::<StreamingDemoResponse>(&value);
                    confirm_open.set(false);
                    typed_confirmation.set(String::new());
                    stale_error.set(None);
                    on_changed.run(());
                    let fallback = if action == "clear" {
                        "Demo telemetry cleared."
                    } else {
                        "Demo Jellyfin streams, codecs, and bandwidth telemetry loaded."
                    };
                    context.toast(tt(context, fallback), false);
                }
                Err(error) => {
                    context.toast(tt(context, &error.message), true);
                }
            }
        });
    });

    view! {
        <Show when=move || show_banner.get()>
            <section class="af-v2-callout af-st-demo-callout" data-tone="accent">
                <div class="af-st-demo-body min-w-0">
                    <Icon name=IconName::Info class="af-st-callout-icon" />
                    <div class="min-w-0">
                        <h3 class="af-v2-callout-title">
                            {move || {
                                if is_demo_mode.get() {
                                    tt(
                                        context,
                                        "Demo Telemetry Active — Connect Your Jellyfin Server Anytime",
                                    )
                                } else {
                                    tt(
                                        context,
                                        "Connect Jellyfin to Track Live Streams, Bandwidth & Play Statistics",
                                    )
                                }
                            }}
                        </h3>
                        <p class="af-st-demo-desc">
                            {move || tt(
                                context,
                                "Demo telemetry writes synthetic Jellyfin session and history entries for previewing charts without a live server.",
                            )}
                        </p>
                    </div>
                </div>
                <div class="af-st-demo-actions shrink-0">
                    <Show
                        when=move || is_demo_mode.get()
                        fallback=move || {
                            view! {
                                <button
                                    type="button"
                                    class="af-v2-btn af-v2-btn--sm"
                                    disabled=move || {
                                        busy.get()
                                            || dashboard.error.with(Option::is_some)
                                            || !context.can_write_area(
                                                crate::state::PeerArea::Services,
                                            )
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(
                                                crate::state::PeerArea::Services,
                                                true,
                                            )
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| open_confirm("seed")
                                >
                                    {move || tt(context, "Load Demo Telemetry")}
                                </button>
                            }
                        }
                    >
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            disabled=move || {
                                busy.get()
                                    || dashboard.error.with(Option::is_some)
                                    || !context.can_write_area(crate::state::PeerArea::Services)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Services, true)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| open_confirm("clear")
                        >
                            {move || tt(context, "Clear Demo Data")}
                        </button>
                    </Show>
                </div>
            </section>
        </Show>
        <Modal
            open=confirm_open
            title=Signal::derive(move || {
                let base = if pending_action.get() == "clear" {
                    "Clear streaming demo telemetry?"
                } else {
                    "Load streaming demo telemetry?"
                };
                let server = confirm_captured
                    .get()
                    .and_then(|c| c.server_name)
                    .or_else(|| context.active_server_name());
                crate::tabs::l10n::confirm_dialog_title(context, base, server.as_deref())
            })
        >
            <div class="af-st-demo-modal">
                <p class="af-st-demo-modal-body">
                    {move || {
                        if pending_action.get() == "clear" {
                            tt(
                                context,
                                "This removes synthetic demo streaming history and disables demo mode.",
                            )
                        } else {
                            tt(
                                context,
                                "This seeds synthetic Jellyfin streams and demo history into the streaming database.",
                            )
                        }
                    }}
                </p>
                {move || {
                    block_reason
                        .get()
                        .or_else(|| stale_error.get())
                        .map(|reason| {
                            view! {
                                <div
                                    role="alert"
                                    class="af-v2-callout af-st-callout-inline"
                                    data-tone="warn"
                                >
                                    <Icon
                                        name=IconName::CircleAlert
                                        class="af-st-callout-icon"
                                    />
                                    <span class="af-st-callout-body">{move || tt(context, reason)}</span>
                                </div>
                            }
                        })
                }}
                <label class="af-v2-field">
                    <span>
                        {move || {
                            let act = pending_action.get();
                            tt_with(
                                context,
                                "Type {phrase} to confirm demo telemetry change",
                                &[("phrase", demo_confirmation_phrase(&act))],
                            )
                        }}
                    </span>
                    <input
                        type="text"
                        class="af-v2-input"
                        autocomplete="off"
                        spellcheck="false"
                        disabled=move || busy.get()
                        prop:value=move || typed_confirmation.get()
                        on:input=move |event| typed_confirmation.set(event_target_value(&event))
                    />
                </label>
                <div class="af-st-modal-actions">
                    <button
                        type="button"
                        class="af-v2-btn"
                        data-variant="ghost"
                        disabled=move || busy.get()
                        on:click=move |_| confirm_open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="button"
                        class=move || {
                            if pending_action.get() == "clear" {
                                "af-v2-btn"
                            } else {
                                "af-v2-btn-primary"
                            }
                        }
                        data-tone=move || (pending_action.get() == "clear").then_some("danger")
                        disabled=move || {
                            busy.get()
                                || !context.is_admin()
                                || !context.can_write_area(crate::state::PeerArea::Services)
                                || block_reason.get().is_some()
                                || !demo_action_confirmed(
                                    &pending_action.get(),
                                    &typed_confirmation.get(),
                                )
                        }
                        title=move || {
                            context
                                .area_block_reason(crate::state::PeerArea::Services, true)
                                .unwrap_or_default()
                        }
                        on:click=move |_| submit_demo.run(())
                    >
                        {move || tt(context, "Common.confirm")}
                    </button>
                </div>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_metric_icon_maps_known_categories() {
        assert_eq!(library_metric_icon("movies"), IconName::Film);
        assert_eq!(library_metric_icon("series"), IconName::Tv);
        assert_eq!(library_metric_icon("episodes"), IconName::List);
        assert_eq!(library_metric_icon("collections"), IconName::Layers);
        assert_eq!(library_metric_icon("audio"), IconName::Music);
        assert_eq!(library_metric_icon("other"), IconName::Layers);
    }

    #[test]
    fn library_grid_columns_aligns_servers_to_five_when_any_has_five_metrics() {
        let four = ProviderStatusView {
            status: "connected".into(),
            library_counts: Some(LibraryCountsView {
                movies: 10,
                series: 2,
                episodes: 20,
                audio: 5,
                collections: 0,
            }),
            ..Default::default()
        };
        let five = ProviderStatusView {
            status: "connected".into(),
            library_counts: Some(LibraryCountsView {
                movies: 10,
                series: 2,
                episodes: 20,
                audio: 5,
                collections: 3,
            }),
            ..Default::default()
        };
        assert_eq!(library_grid_columns(std::slice::from_ref(&four)), "4");
        assert_eq!(library_grid_columns(&[four, five]), "5");
    }

    #[test]
    fn provider_status_helpers_map_tones_and_version_chip() {
        assert_eq!(provider_tone("connected"), "ok");
        assert_eq!(provider_tone("demo"), "accent");
        assert_eq!(provider_tone("unconfigured"), "warn");
        assert_eq!(provider_tone("disconnected"), "bad");
        assert_eq!(provider_tone("coming_soon"), "muted");
        // A3.4: status tokens compare case-insensitively everywhere.
        assert_eq!(provider_tone("Demo"), "accent");
        assert_eq!(provider_tone("DEMO"), "accent");
        assert_eq!(provider_tone("Connected"), "ok");
        assert_eq!(provider_tone(" Disconnected "), "bad");
        // The tone map is the shared one in live.rs, not a library-local copy.
        for status in [
            "connected",
            "degraded",
            "unconfigured",
            "offline",
            "coming_soon",
            "",
        ] {
            assert_eq!(
                provider_tone(status),
                provider_status_v2_tone(provider_status_tone(status))
            );
        }

        assert_eq!(provider_chip_tone("demo"), Some("accent"));
        assert_eq!(provider_chip_tone("Demo"), Some("accent"));
        assert_eq!(provider_chip_tone("disconnected"), Some("bad"));
        assert_eq!(provider_chip_tone("coming_soon"), None);
        // R3.5: connected rows show the status as faint text; other states keep a chip.
        assert!(provider_status_is_quiet("connected"));
        assert!(provider_status_is_quiet(" Connected "));
        for status in [
            "demo",
            "disconnected",
            "unconfigured",
            "degraded",
            "coming_soon",
            "",
        ] {
            assert!(!provider_status_is_quiet(status), "{status}");
            assert!(
                provider_status_class(status).contains("af-v2-chip"),
                "{status}"
            );
        }
        assert_eq!(
            provider_status_class("connected"),
            "af-st-provider-status af-st-provider-status--quiet"
        );
        assert!(is_library_status("Connected"));
        assert!(is_library_status("DEMO"));
        assert!(!is_library_status("degraded"));
        assert!(is_connected_status(" CONNECTED "));
        assert!(!is_connected_status("demo"));

        assert_eq!(
            provider_version_label("jellyfin", "10.11.2"),
            "Jellyfin 10.11.2"
        );
        assert_eq!(provider_version_label("plex", ""), "Plex");
        assert_eq!(provider_version_label("", "1.2.3"), "1.2.3");
        assert_eq!(provider_version_label("", ""), "");
    }

    #[test]
    fn scheduled_task_chip_and_server_summary_match_v2_states() {
        let running = ScheduledTask {
            state: "Running".into(),
            server_name: "Atlas Jellyfin".into(),
            ..Default::default()
        };
        let cancelling = ScheduledTask {
            state: "Cancelling".into(),
            server_name: "Atlas Jellyfin".into(),
            ..Default::default()
        };
        let failed = ScheduledTask {
            state: "Idle".into(),
            last_execution_status: "Failed".into(),
            server_name: "Atlas Jellyfin".into(),
            ..Default::default()
        };
        let idle = ScheduledTask {
            state: "Idle".into(),
            last_execution_status: "Completed".into(),
            server_name: "Atlas Plex".into(),
            ..Default::default()
        };

        assert_eq!(scheduled_task_chip(&running), Some(("Running", "accent")));
        assert_eq!(
            scheduled_task_chip(&cancelling),
            Some(("Cancelling", "warn"))
        );
        assert_eq!(scheduled_task_chip(&failed), Some(("Failed", "bad")));
        assert_eq!(scheduled_task_chip(&idle), None);

        // R3.2: only failed tasks hidden in "More scheduled tasks" count toward the summary chip.
        let running_after_failure = ScheduledTask {
            state: "Running".into(),
            last_execution_status: "Failed".into(),
            ..Default::default()
        };
        let failed_trickplay = ScheduledTask {
            key: "RefreshTrickplayImages".into(),
            state: "Idle".into(),
            last_execution_status: "failed".into(),
            ..Default::default()
        };
        assert_eq!(hidden_failed_task_count(&[]), 0);
        assert_eq!(
            hidden_failed_task_count(&[
                running.clone(),
                running_after_failure,
                failed_trickplay,
                idle.clone(),
            ]),
            0
        );
        assert_eq!(
            hidden_failed_task_count(&[failed.clone(), idle.clone(), failed.clone()]),
            2
        );

        assert_eq!(
            single_task_server_name(&[running.clone(), failed.clone()]),
            Some("Atlas Jellyfin".to_string())
        );
        assert_eq!(
            single_task_server_name(&[running.clone(), idle.clone()]),
            None
        );

        // B3.3: running/cancelling tasks with a prior completion label it "Last completed".
        let running_completed = ScheduledTask {
            state: "Running".into(),
            last_execution_status: "Completed".into(),
            ..Default::default()
        };
        let cancelling_completed = ScheduledTask {
            state: "Cancelling".into(),
            last_execution_status: "Completed".into(),
            ..Default::default()
        };
        assert_eq!(
            scheduled_task_last_status_key(&running_completed),
            Some("Last completed".to_string())
        );
        assert_eq!(
            scheduled_task_last_status_key(&cancelling_completed),
            Some("Last completed".to_string())
        );
        assert_eq!(
            scheduled_task_last_status_key(&idle),
            Some("Completed".to_string())
        );
        assert_eq!(
            scheduled_task_last_status_key(&failed),
            Some("Failed".to_string())
        );
        assert_eq!(scheduled_task_last_status_key(&running), None);
    }

    #[test]
    fn task_status_meta_token_joins_label_and_time_with_a_space() {
        assert_eq!(
            task_status_meta_token("Last completed", "Dec 4, 3:25 AM"),
            "Last completed Dec 4, 3:25 AM"
        );
        assert_eq!(
            task_status_meta_token("Failed", " Dec 4, 9:25 AM "),
            "Failed Dec 4, 9:25 AM"
        );
        assert_eq!(task_status_meta_token("Completed", ""), "Completed");
        assert_eq!(task_status_meta_token("Completed", "—"), "Completed");
        assert!(!task_status_meta_token("Completed", "Dec 4, 1:25 PM").contains('·'));
    }

    #[test]
    fn provider_and_task_row_keys_stay_stable_across_progress_and_status_updates() {
        let mut task = ScheduledTask {
            id: "trickplay-1".into(),
            key: "RefreshTrickplayImages".into(),
            provider: "jellyfin".into(),
            server_name: "Atlas Jellyfin".into(),
            state: "Running".into(),
            current_progress_pct: Some(46.0),
            ..Default::default()
        };
        let key_before = scheduled_task_row_key(&task);
        task.current_progress_pct = Some(52.5);
        assert_eq!(scheduled_task_row_key(&task), key_before);

        let connected = ProviderStatus {
            provider: "jellyfin".into(),
            name: "Atlas Jellyfin".into(),
            server_id: "jf-atlas-01".into(),
            status: "connected".into(),
            library_counts: Some(LibraryCounts {
                movies: 441,
                series: 178,
                episodes: 6506,
                audio: 0,
                collections: 58,
                ..Default::default()
            }),
            ..Default::default()
        };
        let demo = ProviderStatus {
            provider: "jellyfin".into(),
            name: "Atlas Jellyfin (Demo)".into(),
            server_id: "jf-demo".into(),
            status: "demo".into(),
            ..Default::default()
        };
        let unconfigured = ProviderStatus {
            provider: "emby".into(),
            name: "Emby".into(),
            status: "unconfigured".into(),
            ..Default::default()
        };
        let connected_view = connected.ui_projection();
        let demo_view = demo.ui_projection();
        let unconfigured_view = unconfigured.ui_projection();
        assert_eq!(
            provider_view_row_key(&connected_view),
            "jellyfin:jf-atlas-01"
        );
        assert_eq!(provider_view_row_key(&unconfigured_view), "emby:emby");
        assert_eq!(
            provider_status_label_key(&connected_view.status),
            "Connected"
        );
        assert_eq!(provider_status_label_key(&demo_view.status), "Demo");
        assert_eq!(provider_chip_tone(&connected_view.status), Some("ok"));

        // A3.1: volatile flattened `extra` keys (e.g. `lastConnectedAt`) do not change the
        // library projection, so `connected_libraries` skips redundant rebuilds.
        let mut refreshed = connected.clone();
        refreshed
            .extra
            .insert("lastConnectedAt".into(), json!("2026-12-03T19:30:15Z"));
        assert_eq!(
            library_servers(std::slice::from_ref(&connected)),
            library_servers(std::slice::from_ref(&refreshed))
        );
    }
}
