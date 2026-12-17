use super::*;
use af_web_core::models::{
    is_channel_switch, normalize_selected_channel, PackageChannelOption,
    INVENTORY_MODE_PUBLIC_REDACTED, UPDATE_CHANNEL_NIGHTLY, UPDATE_CHANNEL_STABLE,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingChannelSwitch {
    pub(super) package: Value,
    pub(super) target_channel: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChannelSwitchDirection {
    Nightly,
    StableFromNightly,
    Stable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ChannelSwitchPrompt {
    pub(super) direction: ChannelSwitchDirection,
    pub(super) title_key: &'static str,
    pub(super) warning_key: Option<&'static str>,
    pub(super) body_key: &'static str,
    pub(super) detail_key: Option<&'static str>,
    pub(super) confirm_label_key: &'static str,
}

pub(super) fn channel_path(encoded_id: &str) -> String {
    format!("/api/v1/admin/packages/{encoded_id}/channel")
}

pub(super) fn channel_request_body(channel: &str) -> Result<Value, String> {
    let normalized = normalize_selected_channel(channel)?;
    Ok(json!({ "channel": normalized }))
}

/// Authenticated inventory is required before exposing admin channel state or
/// controls. Public/redacted inventory fails closed.
pub(super) fn is_authenticated_inventory(package: &Value) -> bool {
    package["inventory_authenticated"] == true
        && package["inventory_known"] == true
        && package["inventory_mode"].as_str() != Some(INVENTORY_MODE_PUBLIC_REDACTED)
}

pub(super) fn package_channel_options(package: &Value) -> Vec<PackageChannelOption> {
    package
        .get("update_channels")
        .and_then(|value| serde_json::from_value::<Vec<PackageChannelOption>>(value.clone()).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|option| !option.id.trim().is_empty() && !option.label.trim().is_empty())
        .collect()
}

pub(super) fn can_show_channel_selector(is_admin: bool, package: &Value) -> bool {
    is_admin && is_authenticated_inventory(package) && !package_channel_options(package).is_empty()
}

pub(super) fn normalized_channel(raw: &str) -> &'static str {
    normalize_selected_channel(raw).unwrap_or(UPDATE_CHANNEL_STABLE)
}

pub(super) fn selected_channel_for(
    package: &Value,
    confirmed_override: Option<&str>,
) -> &'static str {
    match confirmed_override {
        Some(channel) => normalized_channel(channel),
        None => normalized_channel(&field(package, &["selected_channel"])),
    }
}

pub(super) fn installed_channel_for(package: &Value) -> &'static str {
    normalized_channel(&field(package, &["installed_channel"]))
}

pub(super) fn is_nightly_installed(package: &Value) -> bool {
    is_authenticated_inventory(package)
        && installed(package)
        && installed_channel_for(package) == UPDATE_CHANNEL_NIGHTLY
}

pub(super) fn has_pending_channel_switch(
    package: &Value,
    confirmed_override: Option<&str>,
) -> bool {
    is_authenticated_inventory(package)
        && installed(package)
        && is_channel_switch(
            installed_channel_for(package),
            selected_channel_for(package, confirmed_override),
        )
}

/// Lifecycle statuses that indicate an active job on the package (excluding
/// `"running"`, which is the steady-state status of a running app service).
pub(super) fn has_active_lifecycle_status(status: &str) -> bool {
    matches!(
        status,
        "installing" | "reinstalling" | "updating" | "uninstalling" | "removing" | "queued"
    )
}

pub(super) fn channel_selector_disabled(
    package: &Value,
    job_active: bool,
    submitting: bool,
    saving_channel: bool,
    can_write: bool,
) -> bool {
    !can_write
        || job_active
        || submitting
        || saving_channel
        || has_active_lifecycle_status(package["status"].as_str().unwrap_or_default())
}

pub(super) fn channel_option_for<'a>(
    options: &'a [PackageChannelOption],
    channel_id: &str,
) -> Option<&'a PackageChannelOption> {
    let target = normalized_channel(channel_id);
    options.iter().find(|option| option.id.trim() == target)
}

pub(super) fn localized_channel_option_label(
    context: AppContext,
    channel_id: &str,
    raw_label: &str,
) -> String {
    let trimmed = raw_label.trim();
    if channel_id.trim() == UPDATE_CHANNEL_STABLE && trimmed.eq_ignore_ascii_case("stable") {
        tt(context, "Marketplace.channelStable")
    } else if channel_id.trim() == UPDATE_CHANNEL_NIGHTLY && trimmed.eq_ignore_ascii_case("nightly")
    {
        tt(context, "Marketplace.channelNightly")
    } else if !trimmed.is_empty() {
        tt(context, trimmed)
    } else if channel_id.trim() == UPDATE_CHANNEL_NIGHTLY {
        tt(context, "Marketplace.channelNightly")
    } else {
        tt(context, "Marketplace.channelStable")
    }
}

pub(super) fn localized_channel_label(
    context: AppContext,
    options: &[PackageChannelOption],
    channel_id: &str,
) -> String {
    let normalized = normalized_channel(channel_id);
    match channel_option_for(options, normalized) {
        Some(option) => localized_channel_option_label(context, &option.id, &option.label),
        None if normalized == UPDATE_CHANNEL_NIGHTLY => tt(context, "Marketplace.channelNightly"),
        None => tt(context, "Marketplace.channelStable"),
    }
}

pub(super) fn channel_switch_prompt(
    package: &Value,
    target_channel: &str,
) -> Option<ChannelSwitchPrompt> {
    let target = match target_channel.trim() {
        UPDATE_CHANNEL_STABLE => UPDATE_CHANNEL_STABLE,
        UPDATE_CHANNEL_NIGHTLY => UPDATE_CHANNEL_NIGHTLY,
        _ => return None,
    };
    let is_installed = installed(package);
    if target == UPDATE_CHANNEL_NIGHTLY {
        return Some(ChannelSwitchPrompt {
            direction: ChannelSwitchDirection::Nightly,
            title_key: "Marketplace.channelSwitchTitle",
            warning_key: Some("Marketplace.channelNightlyWarning"),
            body_key: if is_installed {
                "Marketplace.channelNightlyInstalledBody"
            } else {
                "Marketplace.channelNightlyNotInstalledBody"
            },
            detail_key: None,
            confirm_label_key: "Marketplace.channelConfirmNightly",
        });
    }
    if is_nightly_installed(package) {
        return Some(ChannelSwitchPrompt {
            direction: ChannelSwitchDirection::StableFromNightly,
            title_key: "Marketplace.channelSwitchTitle",
            warning_key: Some("Marketplace.channelStableNoDowngradeWarning"),
            body_key: "Marketplace.channelStableNoDowngradeBody",
            detail_key: Some("Marketplace.channelStableImmediateReturn"),
            confirm_label_key: "Marketplace.channelConfirmStable",
        });
    }
    Some(ChannelSwitchPrompt {
        direction: ChannelSwitchDirection::Stable,
        title_key: "Marketplace.channelSwitchTitle",
        warning_key: None,
        body_key: if is_installed {
            "Marketplace.channelStableInstalledBody"
        } else {
            "Marketplace.channelStableNotInstalledBody"
        },
        detail_key: None,
        confirm_label_key: "Marketplace.channelConfirmStable",
    })
}

fn channel_dom_stem(package_id: &str) -> String {
    package_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[component]
pub(super) fn ChannelNightlyBadge(package: Signal<Value>) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || package.with(is_nightly_installed)>
            <span
                class="af-v2-chip af-mkt-channel-badge"
                data-tone="warn"
                data-testid="channel-nightly-badge"
            >
                {move || tt(context, "Marketplace.channelNightly")}
            </span>
        </Show>
    }
}

#[component]
pub(super) fn ChannelSelector(
    id: StoredValue<String>,
    package: Signal<Value>,
    ops: MarketplaceOps,
    busy: Signal<bool>,
    channel_pending: RwSignal<Option<PendingChannelSwitch>>,
    channel_confirm: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    let stem = StoredValue::new(channel_dom_stem(&id.get_value()));
    let select_id = StoredValue::new(format!("mkt-channel-select-{}", stem.get_value()));
    let hint_id = StoredValue::new(format!("mkt-channel-hint-{}", stem.get_value()));
    let desc_id = StoredValue::new(format!("mkt-channel-desc-{}", stem.get_value()));

    let options = Memo::new(move |_| package.with(package_channel_options));
    let confirmed_override = Memo::new(move |_| {
        let pkg_id = id.get_value();
        ops.confirmed_channels
            .with(|map| map.get(&pkg_id).map(|(_, channel)| channel.clone()))
    });
    let selected_channel = Memo::new(move |_| {
        let override_val = confirmed_override.get();
        package.with(|pkg| selected_channel_for(pkg, override_val.as_deref()))
    });
    let show_selector =
        Memo::new(move |_| package.with(|pkg| can_show_channel_selector(context.is_admin(), pkg)));
    let pending_switch = Memo::new(move |_| {
        let override_val = confirmed_override.get();
        package.with(|pkg| has_pending_channel_switch(pkg, override_val.as_deref()))
    });
    let saving_channel =
        Memo::new(move |_| ops.saving_channel.with(|set| set.contains(&id.get_value())));
    let disabled = Memo::new(move |_| {
        let pkg_id = id.get_value();
        let job_active = ops
            .jobs
            .with(|jobs| jobs.get(&pkg_id).is_some_and(|job| job.active));
        let submitting = ops.submitting.with(|set| set.contains(&pkg_id));
        let can_write = context.can_write_area(PeerArea::Marketplace);
        package.with(|pkg| {
            channel_selector_disabled(
                pkg,
                job_active || busy.get(),
                submitting,
                saving_channel.get(),
                can_write,
            )
        })
    });
    let disabled_reason = move || {
        if !context.can_write_area(PeerArea::Marketplace) {
            context
                .area_block_reason(PeerArea::Marketplace, true)
                .unwrap_or_default()
        } else if saving_channel.get() {
            tt(context, "Marketplace.channelUpdating")
        } else if disabled.get() {
            tt(context, "Marketplace.channelLockedDuringJob")
        } else {
            String::new()
        }
    };
    let selected_description = Memo::new(move |_| {
        let current = selected_channel.get();
        options.with(|opts| {
            channel_option_for(opts, current)
                .map(|opt| opt.description.trim().to_string())
                .filter(|desc| !desc.is_empty())
        })
    });
    let describedby = move || {
        let mut ids = Vec::new();
        if pending_switch.get() {
            ids.push(hint_id.get_value());
        }
        if selected_description.with(Option::is_some) {
            ids.push(desc_id.get_value());
        }
        (!ids.is_empty()).then(|| ids.join(" "))
    };
    let package_name = move || package.with(|p| field(p, &["name", "id"]));

    view! {
        <Show when=move || show_selector.get() || pending_switch.get()>
            <div
                class="af-mkt-channel"
                data-testid=move || format!("channel-control-{}", id.get_value())
            >
                <Show when=move || show_selector.get()>
                    <label
                        class="af-v2-select--inline af-mkt-channel-select"
                        class:af-mkt-channel-select--disabled=move || disabled.get()
                        for=select_id.get_value()
                        title=disabled_reason
                    >
                        <span class="af-v2-select-label">
                            {move || tt(context, "Marketplace.updateChannel")}
                        </span>
                        <select
                            id=select_id.get_value()
                            data-testid=move || format!("channel-select-{}", id.get_value())
                            aria-label=move || tt_with(
                                context,
                                "Marketplace.updateChannelFor",
                                &[("name", &package_name())],
                            )
                            aria-describedby=describedby
                            disabled=move || disabled.get()
                            title=disabled_reason
                            prop:value=move || {
                                options.track();
                                selected_channel.get()
                            }
                            on:change=move |event| {
                                let next = event_target_value(&event);
                                let current = selected_channel.get_untracked();
                                if let Some(select) = event
                                    .target()
                                    .and_then(|target| {
                                        target.dyn_into::<web_sys::HtmlSelectElement>().ok()
                                    })
                                {
                                    select.set_value(current);
                                }
                                if next == current || disabled.get_untracked() {
                                    return;
                                }
                                let current_package = package.get_untracked();
                                if channel_switch_prompt(&current_package, &next).is_some() {
                                    channel_pending.set(Some(PendingChannelSwitch {
                                        package: current_package,
                                        target_channel: next,
                                    }));
                                    channel_confirm.set(true);
                                }
                            }
                        >
                            <For
                                each=move || options.get()
                                key=|opt| opt.id.clone()
                                children=move |opt| {
                                    let opt_id = opt.id.clone();
                                    let opt_id_sel = opt.id.clone();
                                    let opt_id_lbl = opt.id.clone();
                                    let opt_label = opt.label.clone();
                                    view! {
                                        <option
                                            value=opt_id
                                            prop:selected=move || selected_channel.get() == opt_id_sel
                                        >
                                            {move || localized_channel_option_label(
                                                context,
                                                &opt_id_lbl,
                                                &opt_label,
                                            )}
                                        </option>
                                    }
                                }
                            />
                        </select>
                    </label>
                </Show>
                <Show when=move || pending_switch.get()>
                    <p
                        id=hint_id.get_value()
                        class="af-mkt-channel-hint"
                        role="status"
                        data-testid="channel-switch-hint"
                    >
                        {move || tt(context, "Marketplace.switchesOnNextUpdate")}
                    </p>
                </Show>
                <Show when=move || show_selector.get() && selected_description.with(Option::is_some)>
                    <p id=desc_id.get_value() class="af-mkt-channel-desc">
                        {move || selected_description.get().unwrap_or_default()}
                    </p>
                </Show>
            </div>
        </Show>
    }
}

#[component]
pub(super) fn ChannelSwitchModal(
    rows: Signal<Vec<Value>>,
    ops: MarketplaceOps,
    channel_pending: RwSignal<Option<PendingChannelSwitch>>,
    channel_confirm: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    let captured = crate::tabs::l10n::guard_modal_server_switch(channel_confirm);

    let live_package = move || {
        channel_pending.with(|pending| {
            let pending = pending.as_ref()?;
            let id = field(&pending.package, &["id"]);
            let current = rows.with(|rows| {
                rows.iter()
                    .find(|v| v["id"].as_str() == Some(id.as_str()))
                    .cloned()
                    .unwrap_or_else(|| pending.package.clone())
            });
            Some((current, pending.target_channel.clone()))
        })
    };

    let live_package_untracked = move || {
        channel_pending.with_untracked(|pending| {
            let pending = pending.as_ref()?;
            let id = field(&pending.package, &["id"]);
            let current = rows.with_untracked(|rows| {
                rows.iter()
                    .find(|v| v["id"].as_str() == Some(id.as_str()))
                    .cloned()
                    .unwrap_or_else(|| pending.package.clone())
            });
            Some((current, pending.target_channel.clone()))
        })
    };

    let prompt_state = Signal::derive(move || {
        let (pkg, target) = live_package()?;
        let prompt = channel_switch_prompt(&pkg, &target)?;
        let options = package_channel_options(&pkg);
        let name = field(&pkg, &["name", "id"]);
        let channel_label = localized_channel_label(context, &options, &target);
        let target_description = channel_option_for(&options, &target)
            .map(|opt| opt.description.trim().to_string())
            .filter(|desc| !desc.is_empty());
        Some((pkg, target, prompt, name, channel_label, target_description))
    });

    let modal_title = Signal::derive(move || {
        let base_title = prompt_state
            .with(|state| {
                state
                    .as_ref()
                    .map(|(_, _, prompt, name, channel_label, _)| {
                        tt_with(
                            context,
                            prompt.title_key,
                            &[("name", name), ("channel", channel_label)],
                        )
                    })
            })
            .unwrap_or_else(|| tt(context, "Marketplace.updateChannel"));
        let server_name = captured
            .get()
            .and_then(|c| c.server_name)
            .or_else(|| context.active_server_name());
        crate::tabs::l10n::confirm_dialog_title(context, &base_title, server_name.as_deref())
    });

    let confirm_blocked = Signal::derive(move || {
        let Some((pkg, _, _, _, _, _)) = prompt_state.get() else {
            return true;
        };
        let id = field(&pkg, &["id"]);
        let job_active = ops
            .jobs
            .with(|jobs| jobs.get(&id).is_some_and(|job| job.active));
        let submitting = ops.submitting.with(|set| set.contains(&id));
        let saving = ops.saving_channel.with(|set| set.contains(&id));
        !context.is_admin()
            || !is_authenticated_inventory(&pkg)
            || channel_selector_disabled(
                &pkg,
                job_active,
                submitting,
                saving,
                context.can_write_area(PeerArea::Marketplace),
            )
    });

    view! {
        <Modal open=channel_confirm title=modal_title>
            <div class="af-mkt-confirm-body" data-testid="channel-switch-dialog-body">
                {move || {
                    captured
                        .get()
                        .and_then(|c| c.server_name)
                        .or_else(|| context.active_server_name())
                        .map(|server_name| {
                            view! {
                                <div
                                    data-testid="confirm-target-server"
                                    class="af-v2-callout"
                                    data-tone="warn"
                                >
                                    <div class="af-v2-callout-title">
                                        <Icon name=IconName::Server />
                                        <span>
                                            {tt_with(
                                                context,
                                                "PeerSwitch.confirmTargetServer",
                                                &[("server", &server_name)],
                                            )}
                                        </span>
                                    </div>
                                </div>
                            }
                        })
                }}
                {move || {
                    prompt_state.get().and_then(|(_, _, prompt, _, _, _)| {
                        prompt.warning_key.map(|warning_key| {
                            view! {
                                <div
                                    class="af-v2-callout"
                                    data-tone="warn"
                                    data-testid="channel-switch-warning"
                                >
                                    <div class="af-mkt-callout-row">
                                        <Icon
                                            name=IconName::TriangleAlert
                                            class="af-mkt-callout-icon"
                                        />
                                        <span>{move || tt(context, warning_key)}</span>
                                    </div>
                                </div>
                            }
                        })
                    })
                }}
                <p class="af-mkt-confirm-msg" data-testid="channel-switch-message">
                    {move || {
                        prompt_state
                            .with(|state| {
                                state
                                    .as_ref()
                                    .map(|(_, _, prompt, name, channel_label, _)| {
                                        tt_with(
                                            context,
                                            prompt.body_key,
                                            &[("name", name), ("channel", channel_label)],
                                        )
                                    })
                            })
                            .unwrap_or_default()
                    }}
                </p>
                {move || {
                    prompt_state.get().and_then(|(_, _, prompt, name, _, _)| {
                        prompt.detail_key.map(|detail_key| {
                            view! {
                                <p class="af-mkt-confirm-msg" data-testid="channel-switch-detail">
                                    {tt_with(context, detail_key, &[("name", &name)])}
                                </p>
                            }
                        })
                    })
                }}
                {move || {
                    prompt_state.get().and_then(|(_, _, prompt, _, _, desc)| {
                        (prompt.direction == ChannelSwitchDirection::Nightly)
                            .then_some(desc)
                            .flatten()
                            .map(|desc| {
                                view! {
                                    <p class="af-mkt-channel-desc" data-testid="channel-switch-track">
                                        {desc}
                                    </p>
                                }
                            })
                    })
                }}
                <div class="af-actions af-actions-end af-v2-modal-foot">
                    <button
                        type="button"
                        class="af-v2-btn"
                        data-variant="ghost"
                        data-af-autofocus="true"
                        on:click=move |_| channel_confirm.set(false)
                    >
                        {move || tt(context, "Cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn-primary"
                        data-testid="channel-switch-confirm"
                        disabled=move || confirm_blocked.get()
                        on:click=move |_| {
                            let valid = captured
                                .get_untracked()
                                .is_some_and(|saved| saved.still_matches(context));
                            if !valid {
                                channel_confirm.set(false);
                                context.toast("PeerSwitch.staleConfirmBlocked", true);
                                return;
                            }
                            if confirm_blocked.get_untracked() {
                                return;
                            }
                            let Some((current, target)) = live_package_untracked() else {
                                channel_confirm.set(false);
                                return;
                            };
                            channel_confirm.set(false);
                            ops.set_channel(current, target);
                        }
                    >
                        {move || {
                            prompt_state
                                .with(|state| {
                                    state
                                        .as_ref()
                                        .map(|(_, _, prompt, _, _, _)| {
                                            tt(context, prompt.confirm_label_key)
                                        })
                                })
                                .unwrap_or_else(|| tt(context, "Confirm"))
                        }}
                    </button>
                </div>
            </div>
        </Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::i18n::{translate, translate_with};

    fn sample_channels() -> Value {
        json!([
            {
                "id": "stable",
                "label": "Stable"
            },
            {
                "id": "nightly",
                "label": "Nightly (develop branch)",
                "description": "Sonarr develop builds."
            }
        ])
    }

    fn authenticated_app(status: &str, selected: &str, installed_ch: &str) -> Value {
        catalog_row(json!({
            "id": "sonarr",
            "name": "Sonarr",
            "desc": "TV automation",
            "hits": 0,
            "category": "Arr Stack",
            "status": status,
            "progress": 0,
            "installed_version": if status == "not_installed" { "" } else { "4.0.10" },
            "inventory_known": true,
            "inventory_authenticated": true,
            "inventory_mode": "authenticated",
            "update_channels": sample_channels(),
            "selected_channel": selected,
            "installed_channel": installed_ch,
        }))
    }

    #[test]
    fn selector_is_hidden_without_channels_or_for_public_or_non_admin_inventory() {
        let with_channels_auth = authenticated_app("not_installed", "stable", "");
        assert!(can_show_channel_selector(true, &with_channels_auth));
        assert!(!can_show_channel_selector(false, &with_channels_auth));

        // Installed authenticated admin sees selector.
        let installed_auth = authenticated_app("running", "stable", "stable");
        assert!(can_show_channel_selector(true, &installed_auth));

        // Empty or missing update_channels hides selector even for authenticated admins.
        let mut no_channels = with_channels_auth.clone();
        no_channels["update_channels"] = json!([]);
        assert!(!can_show_channel_selector(true, &no_channels));
        no_channels
            .as_object_mut()
            .unwrap()
            .remove("update_channels");
        assert!(!can_show_channel_selector(true, &no_channels));

        // Public / redacted / unknown inventory always hides selector.
        for hidden in [
            json!({
                "id": "sonarr",
                "status": "not_installed",
                "inventory_known": false,
                "inventory_authenticated": false,
                "inventory_mode": "public_redacted",
                "update_channels": sample_channels(),
            }),
            json!({
                "id": "sonarr",
                "status": "not_installed",
                "inventory_known": true,
                "inventory_authenticated": false,
                "update_channels": sample_channels(),
            }),
            json!({
                "id": "sonarr",
                "status": "not_installed",
                "inventory_known": false,
                "inventory_authenticated": true,
                "update_channels": sample_channels(),
            }),
            json!({
                "id": "sonarr",
                "status": "not_installed",
                "inventory_known": true,
                "inventory_authenticated": true,
                "inventory_mode": "public_redacted",
                "update_channels": sample_channels(),
            }),
            json!({
                "id": "sonarr",
                "status": "not_installed",
                "update_channels": sample_channels(),
            }),
        ] {
            assert!(
                !can_show_channel_selector(true, &hidden),
                "selector should be hidden for {hidden}"
            );
        }
    }

    #[test]
    fn confirmation_text_matches_channel_switch_direction() {
        // Switching to Nightly (installed) warns about instability and irreversible data changes.
        let installed_stable = authenticated_app("running", "stable", "stable");
        let to_nightly = channel_switch_prompt(&installed_stable, "nightly").unwrap();
        assert_eq!(to_nightly.direction, ChannelSwitchDirection::Nightly);
        let nightly_warn = translate("en", to_nightly.warning_key.unwrap()).to_lowercase();
        assert!(nightly_warn.contains("unstable"), "{nightly_warn}");
        assert!(nightly_warn.contains("not be reversible"), "{nightly_warn}");
        let nightly_body = translate_with(
            "en",
            to_nightly.body_key,
            &[("name", "Sonarr"), ("channel", "Nightly (develop branch)")],
        );
        assert!(nightly_body.contains("next update"), "{nightly_body}");

        // Switching to Nightly when not installed still warns about instability & data changes.
        let not_installed = authenticated_app("not_installed", "stable", "");
        let to_nightly_uninstalled = channel_switch_prompt(&not_installed, "nightly").unwrap();
        assert_eq!(
            to_nightly_uninstalled.direction,
            ChannelSwitchDirection::Nightly
        );
        assert_eq!(
            to_nightly_uninstalled.warning_key,
            Some("Marketplace.channelNightlyWarning")
        );
        let not_installed_body = translate_with(
            "en",
            to_nightly_uninstalled.body_key,
            &[("name", "Sonarr"), ("channel", "Nightly (develop branch)")],
        );
        assert!(
            not_installed_body.contains("Installing Sonarr"),
            "{not_installed_body}"
        );

        // Switching to Stable while a nightly build is installed explains no-downgrade and reinstall.
        let installed_nightly = authenticated_app("running", "nightly", "nightly");
        let to_stable_from_nightly = channel_switch_prompt(&installed_nightly, "stable").unwrap();
        assert_eq!(
            to_stable_from_nightly.direction,
            ChannelSwitchDirection::StableFromNightly
        );
        let no_downgrade_warn =
            translate("en", to_stable_from_nightly.warning_key.unwrap()).to_lowercase();
        assert!(
            no_downgrade_warn.contains("downgrade"),
            "{no_downgrade_warn}"
        );
        let no_downgrade_body =
            translate_with("en", to_stable_from_nightly.body_key, &[("name", "Sonarr")])
                .to_lowercase();
        assert!(
            no_downgrade_body.contains("stay on its current nightly build")
                && no_downgrade_body.contains("newer stable release"),
            "{no_downgrade_body}"
        );
        let immediate_return = translate_with(
            "en",
            to_stable_from_nightly.detail_key.unwrap(),
            &[("name", "Sonarr")],
        )
        .to_lowercase();
        assert!(
            immediate_return.contains("uninstall") && immediate_return.contains("reinstall"),
            "{immediate_return}"
        );

        // Switching back to Stable when not running a nightly build uses calm Stable confirmation.
        let installed_stable_pending_nightly = authenticated_app("running", "nightly", "stable");
        let back_to_stable =
            channel_switch_prompt(&installed_stable_pending_nightly, "stable").unwrap();
        assert_eq!(back_to_stable.direction, ChannelSwitchDirection::Stable);
        assert_eq!(back_to_stable.warning_key, None);
        assert_eq!(back_to_stable.detail_key, None);

        let not_installed_nightly = authenticated_app("not_installed", "nightly", "");
        let uninstalled_back_to_stable =
            channel_switch_prompt(&not_installed_nightly, "stable").unwrap();
        assert_eq!(
            uninstalled_back_to_stable.direction,
            ChannelSwitchDirection::Stable
        );
        assert_eq!(uninstalled_back_to_stable.warning_key, None);

        // Unknown channel names are rejected.
        assert_eq!(channel_switch_prompt(&installed_stable, "beta"), None);
        assert_eq!(channel_switch_prompt(&installed_stable, ""), None);
    }

    #[test]
    fn nightly_badge_and_pending_switch_hint_follow_installed_and_selected_channels() {
        // Not installed: never shows nightly badge or pending-switch hint.
        let uninstalled_nightly = authenticated_app("not_installed", "nightly", "");
        assert!(!is_nightly_installed(&uninstalled_nightly));
        assert!(!has_pending_channel_switch(&uninstalled_nightly, None));

        // Installed on stable, selected stable (explicit or empty): neither badge nor hint.
        let stable_stable = authenticated_app("installed", "stable", "stable");
        assert!(!is_nightly_installed(&stable_stable));
        assert!(!has_pending_channel_switch(&stable_stable, None));

        let empty_channels = authenticated_app("running", "", "");
        assert!(!is_nightly_installed(&empty_channels));
        assert!(!has_pending_channel_switch(&empty_channels, None));

        // Installed on stable, selected nightly: no nightly badge yet, pending hint shown.
        let stable_to_nightly = authenticated_app("running", "nightly", "stable");
        assert!(!is_nightly_installed(&stable_to_nightly));
        assert!(has_pending_channel_switch(&stable_to_nightly, None));
        assert!(has_pending_channel_switch(&empty_channels, Some("nightly")));

        // Installed on nightly, selected nightly: nightly badge shown, no pending hint.
        let nightly_nightly = authenticated_app("running", "nightly", "nightly");
        assert!(is_nightly_installed(&nightly_nightly));
        assert!(!has_pending_channel_switch(&nightly_nightly, None));

        // Installed on nightly, selected stable (explicit or empty): both nightly badge AND pending hint.
        let nightly_to_stable = authenticated_app("stopped", "stable", "nightly");
        assert!(is_nightly_installed(&nightly_to_stable));
        assert!(has_pending_channel_switch(&nightly_to_stable, None));

        let nightly_to_empty = authenticated_app("installed", "", "nightly");
        assert!(is_nightly_installed(&nightly_to_empty));
        assert!(has_pending_channel_switch(&nightly_to_empty, None));
        assert!(has_pending_channel_switch(&nightly_nightly, Some("stable")));

        // Public redacted inventory never exposes badge or hint even if fields were injected.
        let public_spoof = json!({
            "id": "sonarr",
            "status": "running",
            "inventory_known": false,
            "inventory_authenticated": false,
            "inventory_mode": "public_redacted",
            "selected_channel": "stable",
            "installed_channel": "nightly",
        });
        assert!(!is_nightly_installed(&public_spoof));
        assert!(!has_pending_channel_switch(&public_spoof, None));
    }

    #[test]
    fn channel_selector_disables_during_jobs_requests_and_readonly_grants_only() {
        for idle_status in [
            "not_installed",
            "uninstalled",
            "available",
            "installed",
            "running",
            "active",
            "stopped",
            "inactive",
        ] {
            let pkg = authenticated_app(idle_status, "stable", "stable");
            assert!(
                !channel_selector_disabled(&pkg, false, false, false, true),
                "should be enabled for idle status {idle_status}"
            );
            assert!(channel_selector_disabled(&pkg, true, false, false, true));
            assert!(channel_selector_disabled(&pkg, false, true, false, true));
            assert!(channel_selector_disabled(&pkg, false, false, true, true));
            assert!(channel_selector_disabled(&pkg, false, false, false, false));
        }

        for active_status in [
            "installing",
            "reinstalling",
            "updating",
            "uninstalling",
            "removing",
            "queued",
        ] {
            let pkg = authenticated_app(active_status, "stable", "stable");
            assert!(
                channel_selector_disabled(&pkg, false, false, false, true),
                "should be disabled for active lifecycle status {active_status}"
            );
        }
    }

    #[test]
    fn channel_endpoint_path_and_request_body_match_api_contract() {
        assert_eq!(
            channel_path("sonarr"),
            "/api/v1/admin/packages/sonarr/channel"
        );
        assert_eq!(
            channel_path("paperless-ngx"),
            "/api/v1/admin/packages/paperless-ngx/channel"
        );
        assert_eq!(
            channel_request_body("stable").unwrap(),
            json!({ "channel": "stable" })
        );
        assert_eq!(
            channel_request_body("nightly").unwrap(),
            json!({ "channel": "nightly" })
        );
        assert_eq!(
            channel_request_body("").unwrap(),
            json!({ "channel": "stable" })
        );
        assert!(channel_request_body("beta").is_err());
    }

    #[test]
    fn catalog_row_preserves_update_channel_fields() {
        let row = authenticated_app("running", "nightly", "stable");
        let options = package_channel_options(&row);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0].id, "stable");
        assert_eq!(options[1].id, "nightly");
        assert_eq!(options[1].label, "Nightly (develop branch)");
        assert_eq!(options[1].description, "Sonarr develop builds.");
        assert_eq!(selected_channel_for(&row, None), "nightly");
        assert_eq!(installed_channel_for(&row), "stable");
    }

    #[test]
    fn all_channel_i18n_keys_resolve_in_every_locale() {
        let keys = [
            "Marketplace.updateChannel",
            "Marketplace.updateChannelFor",
            "Marketplace.channelStable",
            "Marketplace.channelNightly",
            "Marketplace.switchesOnNextUpdate",
            "Marketplace.channelUpdating",
            "Marketplace.channelLockedDuringJob",
            "Marketplace.channelSwitchTitle",
            "Marketplace.channelNightlyWarning",
            "Marketplace.channelNightlyInstalledBody",
            "Marketplace.channelNightlyNotInstalledBody",
            "Marketplace.channelStableNoDowngradeWarning",
            "Marketplace.channelStableNoDowngradeBody",
            "Marketplace.channelStableImmediateReturn",
            "Marketplace.channelStableInstalledBody",
            "Marketplace.channelStableNotInstalledBody",
            "Marketplace.channelConfirmNightly",
            "Marketplace.channelConfirmStable",
            "Marketplace.channelSwitched",
        ];
        for locale in af_web_core::i18n::LOCALES {
            for key in keys {
                let resolved = translate(locale, key);
                assert_ne!(resolved, key, "missing translation for {locale}/{key}");
                assert!(
                    !resolved.trim().is_empty(),
                    "empty translation for {locale}/{key}"
                );
            }
        }
    }
}
