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
        "installed" => "Installed",
        "running" | "active" => "Running",
        "inactive" | "stopped" => "Stopped",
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

fn package_icon_src(package: &Value) -> Option<String> {
    let icon = field(package, &["icon", "id"]);
    let icon = icon.trim_start_matches("/img/").trim_end_matches(".png");
    let icon: String = icon
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    (!icon.is_empty()).then(|| format!("/img/{icon}.png"))
}

fn package_card_has_actions(
    lead_available: bool,
    busy: bool,
    admin_inventory: bool,
    state: PackageActionState,
    show_menu: bool,
) -> bool {
    lead_available
        || (!busy
            && admin_inventory
            && matches!(
                state,
                PackageActionState::Installable | PackageActionState::RetiredUpstream
            ))
        || show_menu
}

/// DOM id of a retired card's visible "Pinned archive required" reason, which the
/// disabled retired button points at with `aria-describedby`.
fn retired_reason_dom_id(package_id: &str) -> String {
    let stem: String = package_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("mkt-retired-reason-{stem}")
}

#[component]
pub(super) fn PackageIcon(package: Signal<Value>) -> impl IntoView {
    let context = app();
    let failed = RwSignal::new(false);
    let name = Memo::new(move |_| package.with(|p| field(p, &["name", "id"])));
    let src: Memo<Option<String>> = Memo::new(move |_| package.with(package_icon_src));
    Effect::new(move |_| {
        src.track();
        failed.set(false);
    });
    view! {
        <span
            class="af-mkt-icon"
            role="img"
            aria-label=move || tt_with(context, "{name} icon", &[("name", &name.get())])
        >
            <Show
                when=move || !failed.get() && src.with(Option::is_some)
                fallback=move || {
                    view! {
                        <span class="af-v2-logo-fallback af-v2-logo--lg">
                            {move || name.get().chars().take(2).collect::<String>().to_uppercase()}
                        </span>
                    }
                }
            >
                <img
                    src=move || src.get().unwrap_or_default()
                    alt=""
                    loading="lazy"
                    class="af-v2-logo af-v2-logo--lg"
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
    let retired_reason_id = StoredValue::new(retired_reason_dom_id(&id));
    let id = StoredValue::new(id);
    let package: Signal<Value> = Memo::new(move |_| {
        rows.with(|rows| {
            id.with_value(|id| {
                rows.iter()
                    .find(|v| v["id"].as_str() == Some(id.as_str()))
                    .cloned()
            })
            .unwrap_or_default()
        })
    })
    .into();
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
    // person, rose is a failure, indigo is in progress, and everything else is neutral.
    let status_tone = Memo::new(move |_| {
        let settled_job = job.with(|j| j.as_ref().filter(|j| !j.active).map(|j| j.status.clone()));
        match settled_job.as_deref() {
            Some("failed") => "danger",
            Some("unconfirmed") => "warning",
            _ if busy.get() => "indigo",
            _ if package.with(retired_uninstalled) => "warning",
            _ if status.with(|label| label == "Failed") => "danger",
            _ if package.with(|p| matches!(p["status"].as_str(), Some("running" | "active"))) => {
                "success"
            }
            _ => "muted",
        }
    });
    let is_plain_available =
        Memo::new(move |_| !busy.get() && status.with(|label| label == "Available"));
    let package_name = move || package.with(|p| field(p, &["name", "id"]));
    let package_desc = move || package.with(|p| tt(context, &field(p, &["desc", "description"])));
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
    let has_update = move || {
        admin_inventory()
            && package.with(|p| {
                installed(p)
                    && p["update_available"] == true
                    && field(p, &["update_error"]).is_empty()
            })
    };
    let stopped =
        move || package.with(|p| matches!(p["status"].as_str(), Some("stopped" | "inactive")));
    let lead = Memo::new(move |_| {
        if busy.get() {
            return "logs";
        }
        if !package.with(installed) {
            return "install";
        }
        if job.with(|j| {
            j.as_ref()
                .is_some_and(|j| matches!(j.status.as_str(), "failed" | "unconfirmed"))
        }) {
            "logs"
        } else if admin_inventory()
            && can_write_marketplace()
            && package.with(|p| p["last_job"]["status"] == "failed" || p["status"] == "failed")
        {
            "repair"
        } else if has_update()
            && can_write_marketplace()
            && package.with(|p| !field(p, &["latest_version"]).is_empty())
        {
            "update"
        } else if stopped() && context.can_read_area(PeerArea::Services) {
            "services"
        } else if link.with(Option::is_some) {
            "open"
        } else {
            "check"
        }
    });
    let show_menu = move || {
        (job.with(Option::is_some) && lead.get() != "logs")
            || external_access()
            || (admin_inventory()
                && (package.with(installed)
                    || (!busy.get() && package.with(can_purge_retained_data))))
            || (lead.get() == "services" && link.with(Option::is_some))
    };
    let action_available = move |key| match key {
        "open" => !busy.get() && package.with(installed) && link.with(Option::is_some),
        "services" => stopped() && context.can_read_area(PeerArea::Services),
        "logs" => job.with(Option::is_some),
        "update" => has_update(),
        "check" | "repair" => admin_inventory() && package.with(installed),
        _ => false,
    };
    let has_actions = move || {
        package_card_has_actions(
            action_available(lead.get()),
            busy.get(),
            admin_inventory(),
            package.with(action_state),
            show_menu(),
        )
    };
    let has_menu_divider = move || {
        let has_non_destructive = ["open", "services", "logs", "update", "check", "repair"]
            .into_iter()
            .any(|key| lead.get() != key && action_available(key))
            || external_access();
        let has_destructive = admin_inventory()
            && (package.with(installed) || (!busy.get() && package.with(can_purge_retained_data)));
        has_non_destructive && has_destructive
    };
    let package_action = move |key, primary: bool| {
        let tone = primary.then_some("accent");
        let btn_class = if primary {
            "af-v2-btn af-v2-btn--sm"
        } else {
            "af-btn"
        };
        match key {
            "open" => view! {
                <a class=btn_class data-tone=tone
                    href=move || link.get() target="_blank" rel="noopener noreferrer"
                    on:click=move |event| {
                        if let Some(destination) = link.get_untracked() {
                            package.with_untracked(|p| crate::tabs::services::launch_app(context, event, p, &destination));
                        }
                    }>
                    <Icon name=IconName::ExternalLink />
                    {move || tt(context, "Open App")}
                </a>
            }.into_any(),
            "services" => view! {
                <button type="button" class=btn_class data-tone=tone on:click=move |_| {
                    if context.can_read_area_untracked(PeerArea::Services) {
                        context.navigate_to_subtab(crate::state::TabId::Services, "stopped");
                    }
                }>
                    <Icon name=IconName::Settings />
                    {move || tt(context, "Configure in Services")}
                </button>
            }.into_any(),
            "logs" => view! {
                <button type="button" class=btn_class data-tone=tone on:click=move |_| {
                    ops.deployment.set(Some(id.get_value()));
                    ops.drawer.set(true);
                }>
                    <Icon name=IconName::FileText />
                    {move || tt(context, "Deployment logs")}
                </button>
            }.into_any(),
            "update" => view! {
                <button type="button" class=btn_class data-tone=tone
                    disabled=move || busy.get() || !can_write_marketplace() || package.with(|p| field(p, &["latest_version"]).is_empty())
                    title=marketplace_write_reason on:click=move |_| ops.start(package.get_untracked(), "update")>
                    <Icon name=IconName::CircleArrowUp />
                    {move || tt_with(context, "Update {name}", &[("name", &package_name())])}
                </button>
            }.into_any(),
            "repair" => view! {
                <button type="button" class=btn_class data-tone=tone
                    disabled=move || busy.get() || !can_write_marketplace() title=marketplace_write_reason
                    on:click=move |_| choose("reinstall")>
                    <Icon name=IconName::Wrench />
                    {move || tt(context, "Repair")}
                </button>
            }.into_any(),
            _ => view! {
                <button type="button" class=btn_class data-tone=tone
                    aria-label=move || tt_with(context, "Check updates for {name}", &[("name", &package_name())])
                    disabled=move || busy.get() || !can_write_marketplace()
                        || ops.checking.with(|set| set.contains(&id.get_value()))
                    title=marketplace_write_reason on:click=move |_| ops.check_updates(Some(package.get_untracked()))>
                    <Icon name=IconName::CircleArrowUp />
                    {move || tt(context, if ops.checking.with(|set| set.contains(&id.get_value())) {
                        "Checking…"
                    } else { "Check update" })}
                </button>
            }.into_any(),
        }
    };
    view! {
        <article
            class="af-v2-panel af-mkt-card"
            aria-label=move || {
                tt_with(context, "{name} application", &[("name", &(package.with(|p| field(p, &["name", "id"]))).to_string())])
            }
        >
            <div class="af-mkt-card-head">
                <PackageIcon package />
                <div class="af-mkt-card-title-group">
                    <h3 class="af-mkt-card-title" title=package_name>
                        {package_name}
                    </h3>
                    <p class="af-mkt-card-cat">{move || package.with(|p| tt(context, domain(p)))}</p>
                </div>
            </div>
            <p class="af-mkt-desc">{package_desc}</p>
            <div class="af-mkt-state">
                {move || {
                    if is_plain_available.get() {
                        view! {
                            <span class="af-mkt-plain-state">
                                {move || tt(context, "Available")}
                            </span>
                        }
                        .into_any()
                    } else {
                        view! {
                            // "Installed {version}" is static metadata, not a lifecycle state, so it
                            // carries no tone dot; a merged runtime state keeps its own dotted chip.
                            <span
                                class="af-mkt-status-chip"
                                class=("af-mkt-status-chip--meta", move || status_names_install.get())
                            >
                                <Badge
                                    label=status_text
                                    tone=status_tone.get()
                                />
                            </span>
                        }
                        .into_any()
                    }
                }} <Show when=move || !busy.get() && package.with(retired_uninstalled)>
                    <span class="af-mkt-ver" id=retired_reason_id.get_value()>
                        {move || tt(context, "Pinned archive required")}
                    </span>
                </Show> <Show when=move || !busy.get() && package.with(can_purge_retained_data)>
                    <Badge
                        label=Signal::derive(move || tt(context, "Retained data"))
                        tone="muted"
                    />
                </Show> <Show when=move || package.with(installed)>
                    // "Installed {version}" is metadata: the same dotless chip whether
                    // it stands alone or sits beside a runtime state.
                    <Show when=move || !status_names_install.get()>
                        <span class="af-mkt-status-chip af-mkt-status-chip--meta">
                            <Badge label=Signal::derive(installed_label) tone="muted" />
                        </span>
                    </Show>
                    <Show when=move || package.with(|p| p["update_available"] == true && field(p, &["update_error"]).is_empty())>
                        <crate::tabs::services::ReleaseVersion info=package />
                    </Show>
                    <Show when=move || package.with(|p| !field(p, &["update_error"]).is_empty())>
                        <span class="af-mkt-note-warn">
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
            <Show when=move || busy.get()>
                <div class="af-mkt-busy">
                    <div class="af-mkt-busy-ln">
                        <span class="af-mkt-busy-log" title=last_log>{last_log}</span>
                        <span class="af-mkt-busy-pct">
                            {move || format!("{:.0}%", progress.get())}
                        </span>
                    </div>
                    // A job that has only just started reports 0%; a sliver keeps the
                    // line readable as progress. The exact value stays in the text.
                    <progress
                        class="af-mkt-progress"
                        max="100"
                        value=move || progress.get().max(3.0)
                        aria-valuetext=move || format!("{:.0}%", progress.get())
                        aria-label=move || tt_with(context, "Installation progress for {name}", &[("name", &(id.get_value()).to_string())])
                    ></progress>
                </div>
            </Show>
            <Show when=move || !busy.get() && job.with(|j| j.as_ref().is_none_or(|j| !j.active && j.error.is_none())) && package.with(|p| {
                let st = field(&p["last_job"], &["status"]);
                !st.is_empty() && st != "completed"
            })>
                <p role="status" class="af-mkt-note-bad">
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
                <p role="status" class="af-mkt-note-warn">
                    {move || job.with(|j| j.as_ref().and_then(|j| j.error.as_ref().map(|message| tt(context, message))))}
                </p>
            </Show>
            <div
                class="af-actions af-mkt-card-foot"
                class:af-mkt-card-foot--readonly=move || !has_actions()
            >
                <Show when=has_actions>
                    {move || {
                        let key = lead.get();
                        action_available(key).then(|| package_action(key, true))
                    }}
                    <Show when=move || !busy.get() && admin_inventory()>
                        <Show when=move || package.with(|p| action_state(p) == PackageActionState::Installable)>
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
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
                                <Icon name=IconName::Download />
                                {move || tt(context, "Install")}
                            </button>
                        </Show>
                        <Show when=move || package.with(|p| action_state(p) == PackageActionState::RetiredUpstream)>
                            <button
                                type="button"
                                class="af-v2-btn af-v2-btn--sm"
                                disabled=true
                                aria-disabled="true"
                                aria-describedby=retired_reason_id.get_value()
                                title=move || tt(
                                    context,
                                    "Retired upstream; new installs require a pinned local archive or an existing installation.",
                                )
                            >
                                // Never "Install": the page keeps one Install-named button per scenario.
                                <Icon name=IconName::Lock />
                                {move || tt(context, "Retired upstream")}
                            </button>
                        </Show>
                    </Show>
                    <Show when=show_menu>
                        <ActionMenu label=Signal::derive(move || {
                            tt_with(context, "More actions for {name}", &[("name", &package_name())])
                        })>
                            {["open", "services", "logs", "update", "check", "repair"].into_iter().map(|key| {
                                view! {
                                    <Show when=move || lead.get() != key && action_available(key)>
                                        {package_action(key, false)}
                                    </Show>
                                }
                            }).collect_view()}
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
                                    <Icon name=IconName::Globe />
                                    {move || tt(context, "External access")}
                                </button>
                            </Show>
                            <Show when=has_menu_divider>
                                <hr class="af-v2-divider" />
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
                                    <Icon name=IconName::Trash />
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
                                    <Icon name=IconName::Trash />
                                    {move || tt(context, "Remove")}
                                </button>
                            </Show>
                        </ActionMenu>
                    </Show>
                </Show>
                <Show when=move || !has_actions()>
                    <p class="af-mkt-foot-note">
                        <Icon name=IconName::Lock />
                        <span>{move || tt(context, "Administrator required")}</span>
                    </p>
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
    let deployed_package: Signal<Value> = Memo::new(move |_| {
        let Some(id) = ops.deployment.get() else {
            return Value::Null;
        };
        // Borrow the rows and clone only the match: this reruns on every 2s
        // catalog refetch while the drawer is open.
        ops.catalog
            .data
            .with(|data| {
                json_rows_ref(data)
                    .iter()
                    .find(|v| field(v, &["id"]) == id)
                    .cloned()
            })
            .unwrap_or_else(|| json!({ "id": id, "name": id }))
    })
    .into();
    let progress = Signal::derive(move || {
        job.with(|j| j.as_ref().map(|j| j.progress).unwrap_or(0.0))
            .clamp(0.0, 100.0)
    });
    view! {
        <section
            data-testid="deployment-status-card"
            aria-label=move || tt(context, "Deployment status")
            class="af-mkt-dep"
        >
            <div class="af-mkt-dep-id">
                <Show when=move || ops.deployment.with(Option::is_some)>
                    <PackageIcon package=deployed_package />
                </Show>
                <div class="af-mkt-dep-meta">
                    <h3 class="af-mkt-dep-pkg">{move || ops.deployment.get()}</h3>
                    <p class="af-mkt-dep-status">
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
                </div>
            </div>
            <div class="af-mkt-busy">
                <div class="af-mkt-busy-ln">
                    <span>{move || tt(context, "Deployment completion")}</span>
                    <span class="af-mkt-busy-pct">
                        {move || format!("{:.0}%", progress.get())}
                    </span>
                </div>
                <progress
                    class="af-mkt-progress"
                    aria-label=move || tt(context, "Deployment completion")
                    max="100"
                    value=move || progress.get()
                ></progress>
            </div>
            <div
                class="af-v2-console af-v2-scroll af-mkt-dep-console"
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
                                            <p class="af-mkt-dep-line">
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
                <p class="af-mkt-note-warn" role="status">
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

        for (active_status, label) in [
            ("active", "Running"),
            ("inactive", "Stopped"),
            ("installed", "Installed"),
            ("stopped", "Stopped"),
        ] {
            let active_readarr = json!({"id": "readarr", "status": active_status});
            assert!(installed(&active_readarr), "{active_status}");
            assert!(!retired_uninstalled(&active_readarr), "{active_status}");
            assert_eq!(
                action_state(&active_readarr),
                PackageActionState::ManageInstalled,
                "{active_status}"
            );
            assert_eq!(status_label(active_status), label, "{active_status}");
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

    #[test]
    fn json_rows_ref_borrows_the_same_rows_as_json_rows() {
        for payload in [
            json!([{"id": "sonarr"}, {"id": "bazarr"}]),
            json!({"items": [{"id": "sonarr"}]}),
            json!({"data": [{"id": "deluge"}], "items": "not-an-array"}),
            json!({"quotas": [{"id": "q"}]}),
            json!({"unknown": [{"id": "x"}]}),
            json!(null),
            json!("text"),
        ] {
            assert_eq!(json_rows_ref(&payload), json_rows(&payload).as_slice());
        }
    }

    #[test]
    fn retired_reason_dom_id_is_a_stable_token() {
        assert_eq!(
            retired_reason_dom_id("readarr"),
            "mkt-retired-reason-readarr"
        );
        assert_eq!(
            retired_reason_dom_id("my app/v2"),
            "mkt-retired-reason-my-app-v2"
        );
        assert!(!retired_reason_dom_id("a b\tc").contains(char::is_whitespace));
    }

    #[test]
    fn package_icon_src_rejects_empty_and_sanitizes_stems() {
        assert_eq!(
            package_icon_src(&json!({"id": "sonarr"})).as_deref(),
            Some("/img/sonarr.png")
        );
        assert_eq!(
            package_icon_src(&json!({"icon": "/img/calibre-web.png", "id": "calibre"})).as_deref(),
            Some("/img/calibre-web.png")
        );
        assert_eq!(package_icon_src(&json!({})), None);
        assert_eq!(package_icon_src(&Value::Null), None);
        assert_eq!(package_icon_src(&json!({"icon": "///...png"})), None);
    }

    #[test]
    fn package_card_has_actions_identifies_readonly_member_cards() {
        // Non-admin member on uninstalled app: no lead, no admin install, no menu -> read-only footer.
        assert!(!package_card_has_actions(
            false,
            false,
            false,
            PackageActionState::Installable,
            false
        ));
        // Non-admin member on retired app -> read-only footer.
        assert!(!package_card_has_actions(
            false,
            false,
            false,
            PackageActionState::RetiredUpstream,
            false
        ));
        // Non-admin member on installed app with Open app lead -> actions shown.
        assert!(package_card_has_actions(
            true,
            false,
            false,
            PackageActionState::ManageInstalled,
            false
        ));
        // Admin on installable or retired app -> actions shown (Install / disabled Retired).
        assert!(package_card_has_actions(
            false,
            false,
            true,
            PackageActionState::Installable,
            false
        ));
        assert!(package_card_has_actions(
            false,
            false,
            true,
            PackageActionState::RetiredUpstream,
            false
        ));
        // Admin on busy installable app with only lead logs -> actions shown via lead.
        assert!(package_card_has_actions(
            true,
            true,
            true,
            PackageActionState::Installable,
            false
        ));
        // Menu alone still mounts actions.
        assert!(package_card_has_actions(
            false,
            false,
            false,
            PackageActionState::ManageInstalled,
            true
        ));
    }
}
