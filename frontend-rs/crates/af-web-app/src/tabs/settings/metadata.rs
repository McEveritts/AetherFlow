use super::*;
use af_web_ui::{Icon, IconName};

#[derive(Clone, Debug, PartialEq, Eq)]
enum MetadataStatus {
    Error(String),
    Scanning {
        done: String,
        total: String,
        progress: String,
    },
    Complete {
        done: String,
        total: String,
        progress: String,
    },
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MetadataPhase {
    Idle,
    Scanning,
    Complete,
    Error,
}

fn metadata_status(value: &Value) -> MetadataStatus {
    let err = text(value, "error");
    if !err.is_empty() {
        return MetadataStatus::Error(err);
    }
    let scanning = value["scanning"] == true;
    let total_num = value["total"].as_u64().unwrap_or(0);
    if !scanning && total_num == 0 {
        return MetadataStatus::Idle;
    }
    let done = text(value, "done");
    let total = text(value, "total");
    let progress = text(value, "progress");
    if scanning {
        MetadataStatus::Scanning {
            done,
            total,
            progress,
        }
    } else {
        MetadataStatus::Complete {
            done,
            total,
            progress,
        }
    }
}

/// Splits a host path into breadcrumb segments starting with `"/"`.
fn path_breadcrumbs(path: &str) -> Vec<String> {
    let mut segments = vec!["/".to_string()];
    for part in path.split('/').filter(|part| !part.is_empty()) {
        segments.push(part.to_string());
    }
    segments
}

#[component]
pub(super) fn MetadataSettings() -> impl IntoView {
    let context = app();
    let can_read_settings = Signal::derive(move || context.can_read_area(PeerArea::Settings));
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let results = use_api_when(
        can_read_settings,
        "/api/v1/admin/ai/metadata/results".to_string(),
    );
    let status = use_api_when(
        can_read_settings,
        "/api/v1/admin/ai/metadata/status".to_string(),
    );
    poll_resource_when(status, 2000, move || {
        context.can_read_area_untracked(PeerArea::Settings)
    });
    let draft = RwSignal::new(FormDraft::new(json!({"path":""})));
    let picker = RwSignal::new(false);
    let current_path = RwSignal::new("/".to_string());
    let busy = RwSignal::new(false);
    let scan_ticket = RwSignal::new(0u64);
    let was_scanning = RwSignal::new(false);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Settings);
        scan_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        picker.set(false);
        was_scanning.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Settings) {
            scan_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Files);
        if !can_read_files.get() {
            picker.set(false);
        }
    });
    Effect::new(move |_| {
        if !can_read_settings.get() {
            was_scanning.set(false);
            return;
        }
        let scanning = status.data.with(|v| v["scanning"] == true);
        if was_scanning.get_untracked() && !scanning {
            results.refresh();
        }
        was_scanning.set(scanning);
    });
    // Memos and in-closure reads, so a status poll that changes nothing rebuilds
    // neither the group head nor its chip.
    let status_summary = Memo::new(move |_| status.data.with(metadata_status));
    let status_phase = Memo::new(move |_| match status_summary.get() {
        MetadataStatus::Idle => MetadataPhase::Idle,
        MetadataStatus::Scanning { .. } => MetadataPhase::Scanning,
        MetadataStatus::Complete { .. } => MetadataPhase::Complete,
        MetadataStatus::Error(_) => MetadataPhase::Error,
    });
    let scan_error = Memo::new(move |_| match status_summary.get() {
        MetadataStatus::Error(error) => error,
        _ => String::new(),
    });
    let status_chip = ViewFn::from(move || {
        view! {
            <>
                <span
                    role="status"
                    aria-live=move || {
                        if status_phase.get() == MetadataPhase::Scanning {
                            "off"
                        } else {
                            "polite"
                        }
                    }
                    class="af-v2-chip af-v2-chip--sm tabular-nums"
                    data-tone=move || match status_phase.get() {
                        MetadataPhase::Idle => None,
                        MetadataPhase::Scanning => Some("accent"),
                        MetadataPhase::Complete => Some("ok"),
                        MetadataPhase::Error => Some("bad"),
                    }
                >
                    <span
                        class="af-v2-dot"
                        aria-hidden="true"
                        data-tone=move || match status_phase.get() {
                            MetadataPhase::Idle => "muted",
                            MetadataPhase::Scanning => "accent",
                            MetadataPhase::Complete => "ok",
                            MetadataPhase::Error => "bad",
                        }
                    ></span>
                    <span>
                        {move || match status_summary.get() {
                            MetadataStatus::Idle => tt(context, "Idle"),
                            MetadataStatus::Scanning {
                                done,
                                total,
                                progress,
                            } => tt_with(
                                context,
                                "SettingsMetadata.scanning",
                                &[("done", &done), ("total", &total), ("progress", &progress)],
                            ),
                            MetadataStatus::Complete {
                                done,
                                total,
                                progress,
                            } => tt_with(
                                context,
                                "SettingsMetadata.complete",
                                &[("done", &done), ("total", &total), ("progress", &progress)],
                            ),
                            MetadataStatus::Error(_) => tt(context, "Failed"),
                        }}
                    </span>
                </span>
                <span class="sr-only" role="status">
                    {move || {
                        (status_phase.get() == MetadataPhase::Scanning)
                            .then(|| tt(context, "SettingsMetadata.scanRunningAnnouncement"))
                    }}
                </span>
            </>
        }
    });
    view! {
        // Everything here comes from settings data. Without the grant the pane's
        // callout stands alone instead of an empty form and "no results".
        <Show when=move || can_read_settings.get()>
        <SettingsGroup
            title="Settings.metadataEnrichment"
            tools=status_chip.clone()
            panel=false
        >
            <Show when=move || !scan_error.with(String::is_empty)>
                <SettingsCallout tone="bad" role="alert" class="af-notice af-notice-danger">
                    <p class="break-words">{move || scan_error.get()}</p>
                </SettingsCallout>
            </Show>
            <div class="af-v2-panel af-set-list">
                <form
                    class="min-w-0"
                    on:submit=move |event| {
                        event.prevent_default();
                        if busy.get_untracked() || !context.can_write_area(PeerArea::Settings) {
                            return;
                        }
                        let sent = draft_value(draft);
                        let session_epoch = context.session_epoch.get_untracked();
                        let server_epoch = context.server_epoch.get_untracked();
                        let settings_grant =
                            context.area_revocation_epoch_untracked(PeerArea::Settings);
                        scan_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
                        let ticket = scan_ticket.get_untracked();
                        busy.set(true);
                        let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(
                            busy,
                            scan_ticket,
                            ticket,
                        );
                        spawn_local(async move {
                            let result = ApiClient
                                .post("/api/v1/admin/ai/metadata/scan", Some(&sent))
                                .await;
                            if busy.try_get_untracked().is_none()
                                || scan_ticket.try_get_untracked() != Some(ticket)
                                || context.session_epoch.try_get_untracked() != Some(session_epoch)
                                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                                || context.area_revocation_epoch_untracked(PeerArea::Settings)
                                    != settings_grant
                                || !context.can_write_area_untracked(PeerArea::Settings)
                            {
                                return;
                            }
                            match result {
                                Ok(_) => {
                                    if context.can_read_area_untracked(PeerArea::Settings) {
                                        status.refresh();
                                    }
                                    context.toast(tt(context, "Metadata scan started"), false);
                                }
                                Err(error) => context.toast(tt(context, &error.message), true),
                            }
                            busy_guard.release();
                        });
                    }
                >
                    <div class="af-set-scan-field">
                        <DraftInput
                            draft
                            field="path"
                            label="Media directory"
                            id="settings-metadata-path"
                            placeholder="/mnt/media"
                            required=true
                            mono=true
                        />
                    </div>
                    <div class="af-actions af-actions-end af-set-foot">
                        <button
                            type="button"
                            class="af-btn af-v2-btn"
                            disabled=move || !can_read_files.get()
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Files, false)
                                    .unwrap_or_default()
                            }
                            on:click=move |_| {
                                if !context.can_read_area_untracked(PeerArea::Files) {
                                    return;
                                }
                                let path = text(&draft_value(draft), "path");
                                current_path.set(if path.starts_with('/') {
                                    path
                                } else {
                                    "/".into()
                                });
                                picker.set(true);
                            }
                        >
                            <Icon name=IconName::Folder class="af-set-btn-icon" />
                            <span>{move || tt(context, "Browse Directories")}</span>
                        </button>
                        <button
                            type="submit"
                            class="af-btn-primary af-v2-btn-primary"
                            disabled=move || {
                                busy.get()
                                    || status.data.with(|v| v["scanning"] == true)
                                    || !context.can_write_area(PeerArea::Settings)
                            }
                            title=move || {
                                context
                                    .area_block_reason(PeerArea::Settings, true)
                                    .unwrap_or_default()
                            }
                        >
                            <span>{move || tt(context, "Scan metadata")}</span>
                        </button>
                    </div>
                </form>
            </div>
            <Show when=move || !can_read_files.get()>
                <SettingsCallout tone="warn" class="af-notice af-notice-warn">
                    {move || {
                        context
                            .area_block_reason(PeerArea::Files, false)
                            .unwrap_or_default()
                    }}
                </SettingsCallout>
            </Show>
            <Modal open=picker title="Browse Directories">
                <Show when=move || picker.get() && can_read_files.get()>
                    <div class="af-set-dir-modal">
                        <div class="af-set-dir-bar">
                            <div class="af-set-crumbs">
                                <Icon name=IconName::Folder class="af-set-crumb-icon" />
                                {move || {
                                    path_breadcrumbs(&current_path.get())
                                        .into_iter()
                                        .enumerate()
                                        .map(|(index, segment)| {
                                            view! {
                                                {(index > 0).then(|| {
                                                    view! {
                                                        <Icon
                                                            name=IconName::ChevronRight
                                                            class="af-set-crumb-sep"
                                                        />
                                                    }
                                                })}
                                                <span class="af-set-crumb-seg">{segment}</span>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </div>
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || current_path.get() == "/"
                                on:click=move |_| {
                                    current_path.update(|p| {
                                        *p = crate::tabs::fileshare::parent_path(p)
                                    })
                                }
                            >
                                {move || tt(context, "Up")}
                            </button>
                        </div>
                        <div class="af-set-dirs-wrap">
                            <crate::tabs::fileshare::DirectoryPicker current_path />
                        </div>
                        <div class="af-actions af-actions-end af-set-dir-foot af-set-modal-foot">
                            <button
                                type="button"
                                class="af-btn-primary af-v2-btn-primary"
                                on:click=move |_| {
                                    edit(draft, "path", json!(current_path.get_untracked()));
                                    picker.set(false);
                                }
                            >
                                {move || tt(context, "Use this directory")}
                            </button>
                        </div>
                    </div>
                </Show>
            </Modal>
            <ResourceFeedback resource=status />
            <ResourceFeedback resource=results />
        </SettingsGroup>
        <SettingsGroup title="Enriched media metadata" panel=false>
            <div class="af-v2-panel af-set-table-panel af-set-metadata-grid">
                <DataGrid
                    label="Enriched media metadata"
                    empty_heading_level=5
                    row_height=60
                    columns=vec![
                        GridColumn::new("filename", "File").wide(),
                        GridColumn::new("title", "Title").medium(),
                        GridColumn::new("year", "Year").narrow(),
                        GridColumn::new("language", "Language"),
                        GridColumn::new("quality", "Quality"),
                        GridColumn::new("enriched_at", "Enriched"),
                    ]
                    rows=Signal::derive(move || json_rows(&results.data.get()))
                    cell_view=Callback::new(|(key, row): (String, Value)| {
                        (key == "title").then(|| {
                            let title = text(&row, "title");
                            let shown = if title.is_empty() {
                                af_web_core::format::EMPTY_VALUE.to_string()
                            } else {
                                title
                            };
                            view! { <span class="af-set-meta-wrap">{shown}</span> }.into_any()
                        })
                    })
                />
            </div>
        </SettingsGroup>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{metadata_status, path_breadcrumbs, MetadataStatus};
    use serde_json::json;

    #[test]
    fn metadata_status_distinguishes_idle_scanning_complete_and_error() {
        assert_eq!(metadata_status(&json!({})), MetadataStatus::Idle);
        assert_eq!(
            metadata_status(&json!({"scanning": false, "total": 0})),
            MetadataStatus::Idle
        );
        assert_eq!(
            metadata_status(&json!({"scanning": true, "done": 4, "total": 10, "progress": 40})),
            MetadataStatus::Scanning {
                done: "4".to_string(),
                total: "10".to_string(),
                progress: "40".to_string(),
            }
        );
        assert_eq!(
            metadata_status(&json!({"scanning": false, "done": 10, "total": 10, "progress": 100})),
            MetadataStatus::Complete {
                done: "10".to_string(),
                total: "10".to_string(),
                progress: "100".to_string(),
            }
        );
        assert_eq!(
            metadata_status(&json!({"error": "Permission denied", "scanning": false})),
            MetadataStatus::Error("Permission denied".to_string())
        );
    }

    #[test]
    fn path_breadcrumbs_splits_root_and_nested_paths() {
        assert_eq!(path_breadcrumbs("/"), vec!["/"]);
        assert_eq!(path_breadcrumbs(""), vec!["/"]);
        assert_eq!(
            path_breadcrumbs("/mnt/media/movies"),
            vec!["/", "mnt", "media", "movies"]
        );
        assert_eq!(path_breadcrumbs("/mnt//media/"), vec!["/", "mnt", "media"]);
    }
}
