use super::*;

pub(super) fn field(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_default()
        .to_string()
}
pub(super) fn catalog_row(mut row: Value) -> Value {
    if let Ok(app) = serde_json::from_value::<MarketplaceApp>(row.clone()) {
        row["id"] = json!(app.id);
        row["name"] = json!(app.name);
        row["desc"] = json!(app.desc);
        row["hits"] = json!(app.hits);
        row["category"] = json!(app.category);
        row["status"] = json!(app.status);
        row["progress"] = json!(app.progress);
        row["installed_version"] = json!(app.installed_version);
        row["latest_version"] = json!(app.latest_version);
        row["update_available"] = json!(app.update_available);
        row["log_line"] = json!(app.log_line);
        // Leave absent inventory capabilities absent for older servers.
    }
    if row["last_job"].is_object() {
        row["last_job"] = lifecycle_payload(&row["last_job"]);
    }
    row
}

pub(super) fn lifecycle_payload(value: &Value) -> Value {
    let mut normalized = value.clone();
    // Deserialize shared contracts while retaining progress, error details and
    // fields reported by older/newer servers outside those contracts.
    let typed = serde_json::from_value::<PackageLifecycleRecord>(value.clone())
        .ok()
        .and_then(|record| serde_json::to_value(record).ok())
        .or_else(|| {
            serde_json::from_value::<MarketplaceJobOutcome>(value.clone())
                .ok()
                .and_then(|outcome| serde_json::to_value(outcome).ok())
        });
    if let (Some(target), Some(fields)) = (
        normalized.as_object_mut(),
        typed.and_then(|v| v.as_object().cloned()),
    ) {
        target.extend(fields);
    }
    normalized
}

pub(super) fn purge_confirmed(id: &str, purge: bool, confirmation: &str) -> bool {
    !purge || (!id.is_empty() && confirmation == id)
}

pub(super) fn requires_purge_confirmation(action: &str, purge_checked: bool) -> bool {
    action == "purge" || (action == "uninstall" && purge_checked)
}

pub(super) fn can_purge_retained_data(value: &Value) -> bool {
    !field(value, &["id"]).is_empty()
        && value["inventory_authenticated"] == true
        && value["inventory_known"] == true
        && value["retained_data_present"] == true
        && !installed(value)
        && !lifecycle(value["status"].as_str().unwrap_or_default())
}

pub(super) fn lifecycle_path(encoded_id: &str, action: &str, purge: bool) -> String {
    format!(
        "/api/v1/admin/packages/{encoded_id}/{action}{}",
        if action == "uninstall" && purge {
            "?purge=true"
        } else {
            ""
        }
    )
}

pub(super) const MAX_PLUGIN_REQUESTS: usize = 4;
pub(super) struct InFlightRequest(Rc<Cell<usize>>);
impl InFlightRequest {
    pub(super) fn acquire(counter: &Rc<Cell<usize>>) -> Option<Self> {
        if counter.get() >= MAX_PLUGIN_REQUESTS {
            return None;
        }
        counter.set(counter.get() + 1);
        Some(Self(Rc::clone(counter)))
    }
}
impl Drop for InFlightRequest {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PackageActionState {
    ManageInstalled,
    RetiredUpstream,
    Installable,
}

pub(super) fn installed(value: &Value) -> bool {
    match value["status"].as_str() {
        Some("installed" | "running" | "active" | "inactive" | "stopped") => true,
        Some("uninstalled" | "not_installed" | "retired") => false,
        _ => !field(value, &["installed_version"]).is_empty(),
    }
}

pub(super) fn retired_uninstalled(value: &Value) -> bool {
    !installed(value)
        && (value["status"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("retired"))
            || (field(value, &["id"]).eq_ignore_ascii_case("readarr")
                && matches!(
                    value["status"].as_str(),
                    None | Some("" | "uninstalled" | "available" | "not_installed")
                )))
}

pub(super) fn action_state(value: &Value) -> PackageActionState {
    if installed(value) {
        PackageActionState::ManageInstalled
    } else if retired_uninstalled(value) {
        PackageActionState::RetiredUpstream
    } else {
        PackageActionState::Installable
    }
}
pub(super) fn lifecycle(status: &str) -> bool {
    matches!(
        status,
        "installing"
            | "reinstalling"
            | "updating"
            | "uninstalling"
            | "removing"
            | "queued"
            | "running"
    )
}
pub(super) fn action_matches(expected: &str, actual: &str) -> bool {
    expected == actual || (expected == "uninstall" && actual == "remove")
}
pub(super) fn phase(action: &str) -> &'static str {
    match action {
        "update" => "updating",
        "uninstall" => "uninstalling",
        _ => "installing",
    }
}
pub(super) fn status_label(status: &str) -> &'static str {
    match status {
        "installed" | "running" | "active" | "inactive" | "stopped" => "Installed",
        "installing" | "reinstalling" | "queued" => "Installing",
        "updating" => "Updating",
        "uninstalling" | "removing" => "Uninstalling",
        "failed" | "install_failed" | "error" => "Failed",
        "unconfirmed" => "Outcome unconfirmed",
        "retired" => "Retired upstream",
        _ => "Available",
    }
}
pub(super) fn identity(value: &Value) -> String {
    field(value, &["job_id", "started_at"])
}
pub(super) fn domain(value: &Value) -> &'static str {
    let category = field(value, &["category"]).to_lowercase();
    let id = field(value, &["id"]).to_lowercase();
    if category.contains("arr")
        || matches!(
            id.as_str(),
            "sonarr"
                | "radarr"
                | "bazarr"
                | "lidarr"
                | "readarr"
                | "prowlarr"
                | "recyclarr"
                | "maintainerr"
                | "unpackerr"
        )
    {
        "Arr Stack"
    } else if category.contains("download")
        || category.contains("torrent")
        || category.contains("usenet")
    {
        "Download Clients"
    } else if category.contains("vpn") || category.contains("network") || category.contains("proxy")
    {
        "Network & VPN"
    } else if category.contains("security")
        || category.contains("monitor")
        || category.contains("admin")
    {
        "Monitoring & Security"
    } else if category.contains("storage")
        || category.contains("cloud")
        || category.contains("file")
        || category.contains("backup")
    {
        "Cloud & Storage"
    } else if category.contains("media") || category.contains("iptv") || category.contains("stream")
    {
        "Media & IPTV"
    } else {
        "Productivity & Desktop"
    }
}

#[component]
pub(super) fn PackageIcon(package: Signal<Value>) -> impl IntoView {
    let context = app();
    let failed = RwSignal::new(false);
    let name = Signal::derive(move || package.with(|p| field(p, &["name", "id"])));
    let src = Signal::derive(move || {
        package.with(|p| {
            let icon = field(p, &["icon", "id"]);
            let icon = icon.trim_start_matches("/img/").trim_end_matches(".png");
            let icon: String = icon
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            format!("/img/{icon}.png")
        })
    });
    view! {
        <span
            class="w-12 h-12 shrink-0 flex items-center justify-center overflow-hidden"
            role="img"
            aria-label=move || tt_with(context, "{name} icon", &[("name", &(name.get()).to_string())])
        >
            <Show
                when=move || !failed.get()
                fallback=move || {
                    view! {
                        <span class="text-indigo-300 font-semibold text-lg">
                            {move || name.get().chars().take(2).collect::<String>().to_uppercase()}
                        </span>
                    }
                }
            >
                <img
                    src=move || src.get()
                    alt=""
                    loading="lazy"
                    class="w-10 h-10 object-contain"
                    on:error=move |_| failed.set(true)
                />
            </Show>
        </span>
    }
}
#[component]
pub(super) fn PackageCard(
    id: String,
    rows: Signal<Vec<Value>>,
    ops: MarketplaceOps,
    pending: RwSignal<Option<(Value, String)>>,
    confirm: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    let id = StoredValue::new(id);
    let package = Signal::derive(move || {
        rows.with(|rows| {
            rows.iter()
                .find(|v| v["id"] == id.get_value())
                .cloned()
                .unwrap_or(Value::Null)
        })
    });
    let job = Signal::derive(move || ops.jobs.with(|jobs| jobs.get(&id.get_value()).cloned()));
    let busy = Signal::derive(move || {
        job.with(|j| j.as_ref().is_some_and(|j| j.active))
            || ops.submitting.with(|set| set.contains(&id.get_value()))
    });
    let status = Signal::derive(move || {
        if let Some(job) = job
            .get()
            .filter(|j| j.active || matches!(j.status.as_str(), "failed" | "unconfirmed"))
        {
            status_label(&job.status).to_string()
        } else {
            package.with(|p| {
                if retired_uninstalled(p) {
                    "Retired upstream".to_string()
                } else {
                    status_label(p["status"].as_str().unwrap_or_default()).to_string()
                }
            })
        }
    });
    let installed_label = move || {
        package.with(|p| {
            let version = field(p, &["installed_version", "version"]);
            if version.is_empty() {
                tt(context, "Installed")
            } else {
                tt_with(context, "Installed {version}", &[("version", &version)])
            }
        })
    };
    // "Installed" and the installed version are one fact, so they share one label.
    let status_names_install = Signal::derive(move || {
        status.with(|label| label == "Installed") && package.with(installed)
    });
    let status_text = Signal::derive(move || {
        if status_names_install.get() {
            installed_label()
        } else {
            status.get()
        }
    });
    let link = Signal::derive(move || {
        let is_remote = context.is_remote();
        let can_read_settings =
            !is_remote || context.can_read_area(crate::state::PeerArea::Settings);
        package.with(|p| {
            if can_read_settings {
                context.settings.with(|settings| {
                    crate::tabs::services::launch_url_for_server(p, settings, is_remote)
                })
            } else {
                crate::tabs::services::launch_url_for_server(p, &Value::Null, is_remote)
            }
        })
    });
    let can_write_marketplace = move || context.can_write_area(crate::state::PeerArea::Marketplace);
    let marketplace_write_reason = move || {
        context
            .area_block_reason(crate::state::PeerArea::Marketplace, true)
            .unwrap_or_default()
    };
    let choose = move |action: &'static str| {
        if context.is_admin() && can_write_marketplace() && !busy.get_untracked() {
            pending.set(Some((package.get_untracked(), action.into())));
            confirm.set(true);
        }
    };
    // One colour, one meaning: green is an app that is running, amber needs a
    // person, rose is a failure, and everything else is a plain grey fact.
    let status_tone = Signal::derive(move || {
        let settled_job = job.with(|j| j.as_ref().filter(|j| !j.active).map(|j| j.status.clone()));
        match settled_job.as_deref() {
            Some("failed") => "danger",
            Some("unconfirmed") => "warning",
            _ if busy.get() => "muted",
            _ if package.with(retired_uninstalled) => "warning",
            _ if package.with(|p| matches!(p["status"].as_str(), Some("running" | "active"))) => {
                "success"
            }
            _ => "muted",
        }
    });
    let package_name = move || package.with(|p| field(p, &["name", "id"]));
    let progress = Signal::derive(move || {
        job.with(|j| j.as_ref().map(|j| j.progress).unwrap_or(0.0))
            .clamp(0.0, 100.0)
    });
    let last_log = move || {
        job.with(|j| j.as_ref().and_then(|j| j.logs.last().cloned()))
            .unwrap_or_default()
    };
    let admin_inventory = move || {
        context.is_admin()
            && package
                .with(|p| p["inventory_known"] != false && p["inventory_authenticated"] != false)
    };
    let external_access = move || {
        context.is_admin()
            && package.with(|p| {
                installed(p) && crate::tabs::services::external_access_target(p).is_some()
            })
    };
    let show_menu = move || {
        job.with(Option::is_some)
            || external_access()
            || (admin_inventory()
                && (package.with(installed)
                    || (!busy.get() && package.with(can_purge_retained_data))))
    };
    let check_update_button = move |class: &'static str| {
        view! {
            <button
                type="button"
                class=class
                aria-label=move || {
                    tt_with(context, "Check updates for {name}", &[("name", &package_name())])
                }
                disabled=move || {
                    busy.get()
                        || !can_write_marketplace()
                        || ops.checking.with(|set| set.contains(&id.get_value()))
                }
                title=marketplace_write_reason
                on:click=move |_| ops.check_updates(Some(package.get_untracked()))
            >
                {move || tt(context, if ops.checking.with(|set| set.contains(&id.get_value())) {
                        "Checking…"
                    } else {
                        "Check update"
                    })}
            </button>
        }
    };
    view! {
        <article
            class="af-tile flex flex-col gap-4"
            aria-label=move || {
                tt_with(context, "{name} application", &[("name", &(package.with(|p| field(p, &["name", "id"]))).to_string())])
            }
        >
            <div class="flex items-center gap-3">
                <PackageIcon package />
                <div class="min-w-0">
                    <h3 class="af-item-title break-words">
                        {move || package.with(|p| field(p, &["name", "id"]))}
                    </h3>
                    <p class="text-xs text-slate-400 mt-0.5">{move || package.with(|p| tt(context, domain(p)))}</p>
                </div>
            </div>
            <p class="text-sm text-slate-400 flex-1">
                {move || package.with(|p| tt(context, &field(p, &["desc", "description"])))}
            </p>
            <div class="flex flex-wrap gap-x-3 gap-y-1 items-center">
                {move || {
                    view! {
                        <Badge
                            label=status_text.get()
                            tone=status_tone.get()
                        />
                    }
                }} <Show when=move || !busy.get() && package.with(can_purge_retained_data)>
                    <Badge
                        label=Signal::derive(move || tt(context, "Retained data"))
                        tone="muted"
                    />
                </Show> <Show when=move || package.with(installed)>
                    <Show when=move || !status_names_install.get()>
                        <span class="text-xs text-slate-400">{installed_label}</span>
                    </Show>
                    <Show when=move || package.with(|p| p["update_available"] == true)>
                        {move || {
                            package.with(|p| {
                                let latest = field(p, &["latest_version"]);
                                let label = if latest.is_empty() {
                                    tt(context, "Update available")
                                } else {
                                    tt_with(
                                        context,
                                        "Update {version}",
                                        &[("version", &format!("v{}", latest.trim_start_matches(['v', 'V'])))],
                                    )
                                };
                                match crate::tabs::services::safe_release_url(p) {
                                    Some(url) => view! {
                                        <a
                                            href=url
                                            target="_blank"
                                            rel="noopener noreferrer"
                                            title=move || tt(context, "View release notes")
                                            class="af-tag underline underline-offset-2"
                                        >
                                            {label}
                                        </a>
                                    }
                                    .into_any(),
                                    None => view! {
                                        <Badge
                                            label=Signal::stored(label)
                                            tone="muted"
                                        />
                                    }
                                    .into_any(),
                                }
                            })
                        }}
                    </Show>
                    <Show when=move || package.with(|p| !field(p, &["update_error"]).is_empty())>
                        <span class="text-xs text-rose-300 break-words">
                            {move || package.with(|p| {
                                tt_with(
                                    context,
                                    "Update check failed: {error}",
                                    &[("error", &field(p, &["update_error"]))],
                                )
                            })}
                        </span>
                    </Show>
                </Show>
            </div>
            <Show when=move || !busy.get() && job.with(|j| j.as_ref().is_none_or(|j| !j.active && j.error.is_none())) && package.with(|p| {
                let st = field(&p["last_job"], &["status"]);
                !st.is_empty() && st != "completed"
            })>
                <p role="status" class="text-xs text-rose-300 break-words">
                    {move || package.with(|p| {
                        let last = &p["last_job"];
                        let act = field(last, &["action"]);
                        let st = field(last, &["status"]);
                        let msg = field(last, &["sanitized_summary", "message"]);
                        if msg.is_empty() {
                            tt_with(context, "Last {action}: {status}", &[("action", &tt(context, &act)), ("status", &tt(context, &st))])
                        } else {
                            tt_with(context, "Last {action}: {status} — {message}", &[("action", &tt(context, &act)), ("status", &tt(context, &st)), ("message", &msg)])
                        }
                    })}
                </p>
            </Show>
            <Show when=move || job.with(|j| j.as_ref().is_some_and(|j| j.error.is_some()))>
                <p role="status" class="text-xs text-amber-300 break-words">
                    {move || job.with(|j| j.as_ref().and_then(|j| j.error.as_ref().map(|message| tt(context, message))))}
                </p>
            </Show>
            // The action row keeps one height: while a job runs, its progress takes the
            // place of the actions, so the tile and its row never jump.
            <div class="af-actions mt-auto">
                <Show when=move || busy.get()>
                    <div class="flex-1 min-w-0 min-h-10 flex flex-col justify-center gap-1.5">
                        <div class="flex items-baseline justify-between gap-3 text-xs text-slate-400">
                            <span class="truncate" title=last_log>{last_log}</span>
                            <span class="shrink-0 tabular-nums">
                                {move || format!("{:.0}%", progress.get())}
                            </span>
                        </div>
                        // A job that has only just started reports 0%; a sliver keeps the
                        // line readable as progress. The exact value stays in the text.
                        <progress
                            max="100"
                            value=move || progress.get().max(3.0)
                            aria-valuetext=move || format!("{:.0}%", progress.get())
                            aria-label=move || tt_with(context, "Installation progress for {name}", &[("name", &(id.get_value()).to_string())])
                        ></progress>
                    </div>
                </Show>
                <Show when=move || !busy.get()>
                <Show when=move || package.with(installed)>
                    {move || {
                        link.get()
                            .map(|url| {
                                let destination = url.clone();
                                view! {
                                    <a
                                        class="af-btn inline-flex items-center"
                                        data-tone="accent"
                                        href=url
                                        on:click=move |event| package.with_untracked(|service| {
                                            crate::tabs::services::launch_app(context, event, service, &destination);
                                        })
                                        target="_blank"
                                        rel="noopener noreferrer"
                                    >
                                        {move || tt(context, "Open App")}
                                    </a>
                                }
                            })
                    }}
                </Show>
                <Show when=admin_inventory>
                    <Show when=move || package.with(|p| action_state(p) == PackageActionState::Installable)>
                        <button
                            type="button"
                            class="af-btn"
                            data-tone="accent"
                            disabled=move || busy.get() || !can_write_marketplace()
                            title=marketplace_write_reason
                            on:click=move |_| {
                                if !can_write_marketplace() {
                                    return;
                                }
                                let p = package.get_untracked();
                                if p["config_schema"].is_object()
                                    || p["requires_confirmation"] == true
                                {
                                    choose("install");
                                } else {
                                    ops.start(p, "install");
                                }
                            }
                        >
                            {move || tt(context, "Install")}
                        </button>
                    </Show>
                    <Show when=move || package.with(|p| action_state(p) == PackageActionState::RetiredUpstream)>
                        <button
                            type="button"
                            class="af-btn"
                            disabled=true
                            aria-disabled="true"
                            title=move || tt(
                                context,
                                "Retired upstream; new installs require a pinned local archive or an existing installation.",
                            )
                        >
                            {move || tt(context, "Retired upstream (pinned archive required)")}
                        </button>
                    </Show>
                    <Show when=move || package.with(|p| installed(p) && p["update_available"] == true)>
                        <button
                            type="button"
                            class="af-btn"
                            data-tone="accent"
                            disabled=move || {
                                busy.get()
                                    || !can_write_marketplace()
                                    || package
                                        .with(|p| field(p, &["latest_version"]).is_empty())
                            }
                            title=marketplace_write_reason
                            on:click=move |_| ops.start(package.get_untracked(), "update")
                        >
                            {move || tt(context, "Update")}
                        </button>
                    </Show>
                    <Show when=move || package.with(installed) && link.with(Option::is_none)>
                        {check_update_button("af-btn")}
                    </Show>
                </Show>
                </Show>
                <Show when=show_menu>
                    <ActionMenu label=Signal::derive(move || {
                        tt_with(context, "More actions for {name}", &[("name", &package_name())])
                    })>
                        <Show when=move || admin_inventory() && package.with(installed)>
                            <Show when=move || link.with(Option::is_some)>
                                {check_update_button("af-btn")}
                            </Show>
                            <button
                                type="button"
                                class="af-btn"
                                disabled=move || busy.get() || !can_write_marketplace()
                                title=marketplace_write_reason
                                on:click=move |_| choose("reinstall")
                            >
                                {move || tt(context, "Repair")}
                            </button>
                        </Show>
                        <Show when=external_access>
                            <button
                                type="button"
                                class="af-btn"
                                disabled=move || !context.can_read_area(crate::state::PeerArea::Network)
                                title=move || {
                                    context
                                        .area_block_reason(crate::state::PeerArea::Network, false)
                                        .unwrap_or_else(|| {
                                            tt_with(
                                                context,
                                                "Configure external access for {name}",
                                                &[("name", &package_name())],
                                            )
                                        })
                                }
                                on:click=move |_| {
                                    if !context.can_read_area(crate::state::PeerArea::Network) {
                                        return;
                                    }
                                    if let Some(target) = package.with_untracked(crate::tabs::services::external_access_target) {
                                        context.navigate_to_subtab(crate::state::TabId::Network, target);
                                    }
                                }
                            >
                                {move || tt(context, "External access")}
                            </button>
                        </Show>
                        <Show when=move || job.with(Option::is_some)>
                            <button
                                type="button"
                                class="af-btn"
                                on:click=move |_| {
                                    ops.deployment.set(Some(id.get_value()));
                                    ops.drawer.set(true);
                                }
                            >
                                {move || tt(context, "Deployment logs")}
                            </button>
                        </Show>
                        <Show when=move || {
                            admin_inventory() && !busy.get() && package.with(can_purge_retained_data)
                        }>
                            <button
                                type="button"
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || busy.get() || !can_write_marketplace()
                                title=marketplace_write_reason
                                on:click=move |_| choose("purge")
                            >
                                {move || tt(context, "Purge retained data")}
                            </button>
                        </Show>
                        <Show when=move || admin_inventory() && package.with(installed)>
                            <button
                                type="button"
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || busy.get() || !can_write_marketplace()
                                title=marketplace_write_reason
                                on:click=move |_| choose("uninstall")
                            >
                                {move || tt(context, "Remove")}
                            </button>
                        </Show>
                    </ActionMenu>
                </Show>
            </div>
        </article>
    }
}
#[component]
pub(super) fn DeploymentStatus(ops: MarketplaceOps) -> impl IntoView {
    let context = app();
    let job = Signal::derive(move || {
        ops.deployment.with(|id| {
            id.as_ref()
                .and_then(|id| ops.jobs.with(|jobs| jobs.get(id).cloned()))
        })
    });
    view! {
        <section
            data-testid="deployment-status-card"
            aria-label=move || tt(context, "Deployment status")
            class="min-w-0 space-y-4"
        >
            <h3 class="af-item-title font-mono break-all">{move || ops.deployment.get()}</h3>
            <p class="text-sm text-slate-400">
                {move || {
                    job.with(|job| {
                        job.as_ref().map(|job| {
                            format!(
                                "{} · {}",
                                fmt_label(&tt(context, &job.action)),
                                fmt_label(&tt(context, &job.status)),
                            )
                        })
                    })
                }}
            </p>
            <progress
                class="w-full"
                aria-label=move || tt(context, "Deployment completion")
                max="100"
                value=move || job.with(|j| j.as_ref().map(|j| j.progress).unwrap_or(0.0))
            ></progress>
            <div
                class="af-code max-h-[55vh] overflow-auto obs-scroller p-4 font-mono text-xs space-y-2"
                role="log"
                aria-label=move || tt(context, "Deployment logs")
                aria-live="polite"
            >
                {move || {
                    job.with(|job| {
                        job.as_ref()
                            .map(|job| {
                                job.logs
                                    .iter()
                                    .map(|line| {
                                        view! {
                                            <p class="text-slate-300 whitespace-pre-wrap break-all">
                                                {line.clone()}
                                            </p>
                                        }
                                    })
                                    .collect_view()
                            })
                    })
                }}
            </div>
            <Show when=move || job.with(|j| j.as_ref().is_some_and(|j| j.error.is_some()))>
                <p class="text-sm text-amber-300" role="status">
                    {move || job.with(|j| j.as_ref().and_then(|j| j.error.as_ref().map(|message| tt(context, message))))}
                </p>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_uninstalled_state_wins_over_stale_version() {
        let removed = json!({"id":"sonarr", "status":"uninstalled", "installed_version":"4.0.0"});
        assert_eq!(action_state(&removed), PackageActionState::Installable);
    }
    use serde_json::json;

    #[test]
    fn retired_vs_uninstalled_vs_active_action_states() {
        let retired = json!({"id": "readarr", "status": "retired"});
        assert!(!installed(&retired));
        assert!(retired_uninstalled(&retired));
        assert_eq!(action_state(&retired), PackageActionState::RetiredUpstream);
        assert_eq!(status_label("retired"), "Retired upstream");

        let retired_backend_uninstalled = json!({"id": "readarr", "status": "uninstalled"});
        assert!(!installed(&retired_backend_uninstalled));
        assert!(retired_uninstalled(&retired_backend_uninstalled));
        assert_eq!(
            action_state(&retired_backend_uninstalled),
            PackageActionState::RetiredUpstream
        );

        let uninstalled = json!({"id": "sonarr", "status": "uninstalled"});
        assert!(!installed(&uninstalled));
        assert!(!retired_uninstalled(&uninstalled));
        assert_eq!(action_state(&uninstalled), PackageActionState::Installable);
        assert_eq!(status_label("uninstalled"), "Available");

        for active_status in ["active", "inactive", "installed", "stopped"] {
            let active_readarr = json!({"id": "readarr", "status": active_status});
            assert!(installed(&active_readarr), "{active_status}");
            assert!(!retired_uninstalled(&active_readarr), "{active_status}");
            assert_eq!(
                action_state(&active_readarr),
                PackageActionState::ManageInstalled,
                "{active_status}"
            );
            assert_eq!(status_label(active_status), "Installed", "{active_status}");
        }
    }

    #[test]
    fn retained_data_purge_policy_requires_authenticated_evidence_and_preserves_installable_and_active_suppression(
    ) {
        let retained = catalog_row(json!({
            "id": "rclone",
            "name": "Rclone",
            "desc": "Cloud sync",
            "hits": 0,
            "category": "Cloud",
            "status": "uninstalled",
            "progress": 0,
            "inventory_known": true,
            "inventory_authenticated": true,
            "retained_data_present": true
        }));
        assert_eq!(action_state(&retained), PackageActionState::Installable);
        assert!(can_purge_retained_data(&retained));

        let retired_retained = catalog_row(json!({
            "id": "readarr",
            "name": "Readarr",
            "desc": "Books",
            "hits": 0,
            "category": "Arr Stack",
            "status": "retired",
            "progress": 0,
            "inventory_known": true,
            "inventory_authenticated": true,
            "retained_data_present": true
        }));
        assert_eq!(
            action_state(&retired_retained),
            PackageActionState::RetiredUpstream
        );
        assert!(can_purge_retained_data(&retired_retained));

        // Installed app must keep normal Remove + checkbox flow, never the retained-only action.
        let active_installed = json!({
            "id": "rclone",
            "status": "installed",
            "inventory_known": true,
            "inventory_authenticated": true,
            "retained_data_present": true
        });
        assert!(!can_purge_retained_data(&active_installed));

        // Active lifecycle jobs must suppress the retained purge action.
        for active_status in [
            "installing",
            "reinstalling",
            "updating",
            "uninstalling",
            "removing",
            "queued",
            "running",
        ] {
            let busy = json!({
                "id": "rclone",
                "status": active_status,
                "inventory_known": true,
                "inventory_authenticated": true,
                "retained_data_present": true
            });
            assert!(!can_purge_retained_data(&busy), "{active_status}");
        }

        // Unauthenticated, unknown, older-server, purged, or non-boolean evidence fails closed.
        for negative in [
            json!({"id": "rclone", "status": "uninstalled", "inventory_known": false, "inventory_authenticated": false, "retained_data_present": true}),
            json!({"id": "rclone", "status": "uninstalled", "inventory_known": true, "retained_data_present": true}),
            json!({"id": "rclone", "status": "uninstalled", "inventory_authenticated": true, "retained_data_present": true}),
            json!({"id": "rclone", "status": "uninstalled", "inventory_known": true, "inventory_authenticated": true, "retained_data_present": false}),
            json!({"id": "rclone", "status": "uninstalled", "inventory_known": true, "inventory_authenticated": true}),
            json!({"id": "rclone", "status": "uninstalled", "inventory_known": true, "inventory_authenticated": true, "retained_data_present": "true"}),
            json!({"id": "", "status": "uninstalled", "inventory_known": true, "inventory_authenticated": true, "retained_data_present": true}),
        ] {
            assert!(!can_purge_retained_data(&negative), "{negative}");
        }
    }
}
