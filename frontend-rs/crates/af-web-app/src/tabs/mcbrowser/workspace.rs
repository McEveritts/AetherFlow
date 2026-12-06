use super::*;
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_ui::{Icon, IconName};

pub(super) fn usage_meter_tone(used_bytes: u64, quota_bytes: u64) -> Option<&'static str> {
    if quota_bytes == 0 {
        return None;
    }
    if used_bytes >= quota_bytes {
        return Some("bad");
    }
    if (used_bytes as u128).saturating_mul(10) >= (quota_bytes as u128).saturating_mul(9) {
        return Some("warn");
    }
    None
}

pub(super) fn usage_exceeded(used_bytes: u64, quota_bytes: u64) -> bool {
    quota_bytes > 0 && used_bytes >= quota_bytes
}

pub(super) fn non_active_account_status(status: &str) -> Option<String> {
    let trimmed = status.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("active") {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn result_dot_tone(status: &str) -> Option<&'static str> {
    let lower = status.trim().to_ascii_lowercase();
    if lower.contains("fail") || lower.contains("err") {
        Some("bad")
    } else if lower.contains("pend") || lower.contains("warn") {
        Some("warn")
    } else {
        None
    }
}

#[component]
pub(super) fn WorkspaceBreadcrumbs(path: RwSignal<String>) -> impl IntoView {
    let context = app();
    view! {
        <nav
            aria-label=move || tt(context, "File breadcrumbs")
            class="af-fx-crumbs"
        >
            <button
                type="button"
                aria-current=move || path.with(String::is_empty).then_some("page")
                on:click=move |_| path.set(String::new())
            >
                <Icon name=IconName::HardDrive />
                <span>{move || tt(context, "McBrowser.workspace")}</span>
            </button>
            <Show when=move || {
                path.with(|current| current.split('/').filter(|part| !part.is_empty()).count() >= 2)
            }>
                <FxIcon name=FxIconName::ChevronRight class="af-fx-crumb-sep af-fx-crumb-ell" />
                <button
                    type="button"
                    class="af-fx-crumb-ell"
                    on:click=move |_| path.set(parent(&path.get_untracked()).to_owned())
                >
                    <span aria-hidden="true">"…"</span>
                    <span class="af-fx-sr">{move || tt(context, "Hidden folders")}</span>
                </button>
            </Show>
            {move || {
                let current = path.get();
                let segments: Vec<&str> = current
                    .split('/')
                    .filter(|part| !part.is_empty())
                    .collect();
                let count = segments.len();
                let mut prefix = String::new();
                segments
                    .into_iter()
                    .enumerate()
                    .map(|(index, part)| {
                        prefix = join(&prefix, part);
                        let target = prefix.clone();
                        let is_last = index + 1 == count;
                        let is_mid = !is_last;
                        let sep_class = if is_mid {
                            "af-fx-crumb-sep af-fx-crumb-mid"
                        } else {
                            "af-fx-crumb-sep"
                        };
                        let btn_class = if is_mid { "af-fx-crumb-mid" } else { "" };
                        let label = part.to_owned();
                        view! {
                            <FxIcon name=FxIconName::ChevronRight class=sep_class />
                            <button
                                type="button"
                                class=btn_class
                                aria-current=is_last.then_some("page")
                                on:click=move |_| path.set(target.clone())
                            >
                                {label}
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </nav>
    }
}

#[component]
pub(super) fn WorkspaceSkeleton() -> impl IntoView {
    view! {
        <div class="af-mcb-loading" aria-busy="true">
            <div class="af-mcb-sk-row">
                <span class="af-mcb-sk af-mcb-sk-sq"></span>
                <span class="af-mcb-sk af-mcb-sk-ic"></span>
                <span class="af-mcb-sk af-mcb-sk-w1"></span>
                <span class="af-mcb-sk af-mcb-sk-s1"></span>
                <span class="af-mcb-sk af-mcb-sk-m1"></span>
                <span></span>
            </div>
            <div class="af-mcb-sk-row">
                <span class="af-mcb-sk af-mcb-sk-sq"></span>
                <span class="af-mcb-sk af-mcb-sk-ic"></span>
                <span class="af-mcb-sk af-mcb-sk-w2"></span>
                <span class="af-mcb-sk af-mcb-sk-s2"></span>
                <span class="af-mcb-sk af-mcb-sk-m2"></span>
                <span></span>
            </div>
            <div class="af-mcb-sk-row">
                <span class="af-mcb-sk af-mcb-sk-sq"></span>
                <span class="af-mcb-sk af-mcb-sk-ic"></span>
                <span class="af-mcb-sk af-mcb-sk-w3"></span>
                <span class="af-mcb-sk af-mcb-sk-s3"></span>
                <span class="af-mcb-sk af-mcb-sk-m3"></span>
                <span></span>
            </div>
            <div class="af-mcb-sk-row">
                <span class="af-mcb-sk af-mcb-sk-sq"></span>
                <span class="af-mcb-sk af-mcb-sk-ic"></span>
                <span class="af-mcb-sk af-mcb-sk-w4"></span>
                <span class="af-mcb-sk af-mcb-sk-s4"></span>
                <span class="af-mcb-sk af-mcb-sk-m4"></span>
                <span></span>
            </div>
            <div class="af-mcb-sk-row">
                <span class="af-mcb-sk af-mcb-sk-sq"></span>
                <span class="af-mcb-sk af-mcb-sk-ic"></span>
                <span class="af-mcb-sk af-mcb-sk-w5"></span>
                <span class="af-mcb-sk af-mcb-sk-s5"></span>
                <span class="af-mcb-sk af-mcb-sk-m5"></span>
                <span></span>
            </div>
        </div>
    }
}

#[component]
pub(super) fn WorkspaceFooter(
    sorted: Memo<Vec<Value>>,
    usage: ApiResource,
    /// False while the folder is loading for the first time or its listing failed: the counts
    /// would claim an empty folder, so the footer shows "—" instead (WO-r3 B1.4).
    counts_known: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let counts = Memo::new(move |_| {
        sorted.with(|rows| {
            let total = rows.len();
            let folders = rows
                .iter()
                .filter(|row| {
                    row["kind"] == "directory"
                        || (row["kind"] == "symlink" && row["target_kind"] == "directory")
                })
                .count();
            let files = total.saturating_sub(folders);
            (total, folders, files)
        })
    });
    view! {
        <div class="af-fx-foot">
            <span class="af-fx-num">
                {move || {
                    if !counts_known.get() {
                        return view! { <span class="af-fx-faint">"—"</span> }.into_any();
                    }
                    let (total, folders, files) = counts.get();
                    let items_text = tt_with(
                        context,
                        if total == 1 { "{count} item" } else { "{count} items" },
                        &[("count", &total.to_string())],
                    );
                    let folders_text = tt_with(
                        context,
                        if folders == 1 { "{count} folder" } else { "{count} folders" },
                        &[("count", &folders.to_string())],
                    );
                    let files_text = tt_with(
                        context,
                        if files == 1 { "{count} file" } else { "{count} files" },
                        &[("count", &files.to_string())],
                    );
                    view! {
                        <strong>{items_text}</strong>
                        {format!(" · {folders_text} · {files_text}")}
                    }
                    .into_any()
                }}
            </span>
            <span class="af-mcb-usage af-fx-num">
                <span>
                    {move || {
                        let data = usage.data.get();
                        if usage.loading.get() {
                            tt(context, "Loading quota…")
                        } else if usage.error.get().is_some() {
                            tt(context, "Quota unavailable")
                        } else {
                            let used = data["used_bytes"].as_u64().unwrap_or(0);
                            let quota = data["quota_bytes"].as_u64().unwrap_or(0);
                            let summary = tt_with(
                                context,
                                "{used} of {total} used",
                                &[
                                    ("used", &bytes(used)),
                                    (
                                        "total",
                                        &if quota == 0 {
                                            tt(context, "Unlimited")
                                        } else {
                                            bytes(quota)
                                        },
                                    ),
                                ],
                            );
                            // A non-active account status shares the byte-count text run, so the
                            // "·" sits with even spacing instead of across a flex gap (WO-r3 B1.5).
                            match non_active_account_status(&text(&data, "status")) {
                                Some(status) => format!(
                                    "{summary} · {}",
                                    crate::tabs::l10n::fmt_label(&tt(context, &status))
                                ),
                                None => summary,
                            }
                        }
                    }}
                </span>
                <Show when=move || {
                    !usage.loading.get()
                        && usage.error.get().is_none()
                        && usage.data.with(|data| {
                            usage_exceeded(
                                data["used_bytes"].as_u64().unwrap_or(0),
                                data["quota_bytes"].as_u64().unwrap_or(0),
                            )
                        })
                }>
                    <span class="af-mcb-usage-exceeded">
                        {move || tt(context, "Quota exceeded")}
                    </span>
                </Show>
                <Show when=move || {
                    !usage.loading.get()
                        && usage.error.get().is_none()
                        && usage.data.with(|data| data["quota_bytes"].as_u64().unwrap_or(0) > 0)
                }>
                    <progress
                        class="af-fx-meter"
                        data-tone=move || {
                            usage.data.with(|data| {
                                usage_meter_tone(
                                    data["used_bytes"].as_u64().unwrap_or(0),
                                    data["quota_bytes"].as_u64().unwrap_or(0),
                                )
                            })
                        }
                        aria-label=move || tt(context, "Storage quota used")
                        max="100"
                        value=move || {
                            usage.data.with(|data| {
                                let quota = data["quota_bytes"].as_u64().unwrap_or(0);
                                if quota == 0 {
                                    0.0
                                } else {
                                    (data["used_bytes"].as_u64().unwrap_or(0) as f64 / quota as f64
                                        * 100.0)
                                        .min(100.0)
                                }
                            })
                        }
                    />
                </Show>
            </span>
        </div>
    }
}

#[component]
pub(super) fn OperationResults(actions: Actions) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || !actions.results.with(Vec::is_empty)>
            <section class="af-v2-panel af-fx-panel af-mcb-results">
                <div class="af-fx-head">
                    <h2>
                        <span>{move || tt(context, "McBrowser.operationResults")}</span>
                        <span class="af-fx-meta af-fx-num">
                            {move || {
                                let count = actions.results.with(Vec::len);
                                let kind = actions.kind.get();
                                if kind.is_empty() {
                                    tt_with(
                                        context,
                                        if count == 1 { "{count} item" } else { "{count} items" },
                                        &[("count", &count.to_string())],
                                    )
                                } else {
                                    tt_with(
                                        context,
                                        if count == 1 {
                                            "{action} · {count} item"
                                        } else {
                                            "{action} · {count} items"
                                        },
                                        &[
                                            ("action", &action_label(context, &kind)),
                                            ("count", &count.to_string()),
                                        ],
                                    )
                                }
                            }}
                        </span>
                    </h2>
                </div>
                <div class="af-mcb-res-list af-v2-scroll">
                    {move || {
                        actions
                            .results
                            .get()
                            .into_iter()
                            .map(|result| {
                                let row_path = text(&result, "path");
                                let raw_status = text(&result, "status");
                                let tone = result_dot_tone(&raw_status);
                                let pretty = serde_json::to_string_pretty(
                                    result.get("details").unwrap_or(&result),
                                )
                                .unwrap_or_default();
                                view! {
                                    <div class="af-mcb-res-row">
                                        <span class="af-v2-dot" data-tone=tone></span>
                                        <span class="af-mcb-res-path">{row_path}</span>
                                        <span class="af-mcb-res-status">
                                            {move || {
                                                crate::tabs::l10n::fmt_label(&tt(context, &raw_status))
                                            }}
                                        </span>
                                        <pre class="af-mcb-res-pre af-v2-scroll">{pretty}</pre>
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </div>
            </section>
        </Show>
    }
}

#[component]
pub(super) fn CreatedShareNotice(
    share_preview_url: RwSignal<String>,
    share_preview_name: RwSignal<String>,
    share_preview: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || !share_preview_url.with(String::is_empty)>
            <div class="af-fx-callout" data-tone="accent" role="status">
                <FxIcon name=FxIconName::Link />
                <span class="af-fx-callout-title">
                    {move || {
                        let name = share_preview_name.get();
                        if name.is_empty() {
                            tt(context, "Share link created")
                        } else {
                            tt_with(
                                context,
                                "Share link created for {name}",
                                &[("name", &name)],
                            )
                        }
                    }}
                </span>
                <span class="af-fx-callout-body">
                    {move || {
                        tt(
                            context,
                            "The full URL is shown only until you leave this page.",
                        )
                    }}
                </span>
                <span class="af-fx-callout-acts">
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-tone="accent"
                        on:click=move |_| share_preview.set(true)
                    >
                        {move || tt(context, "Show URL and QR")}
                    </button>
                </span>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{non_active_account_status, usage_exceeded, usage_meter_tone};

    #[test]
    fn usage_meter_tone_derives_from_used_ratio() {
        assert_eq!(usage_meter_tone(0, 0), None);
        assert_eq!(usage_meter_tone(500, 0), None);
        assert_eq!(usage_meter_tone(0, 1000), None);
        assert_eq!(usage_meter_tone(899, 1000), None);
        assert_eq!(usage_meter_tone(900, 1000), Some("warn"));
        assert_eq!(usage_meter_tone(999, 1000), Some("warn"));
        assert_eq!(usage_meter_tone(1000, 1000), Some("bad"));
        assert_eq!(usage_meter_tone(1500, 1000), Some("bad"));
        assert!(!usage_exceeded(999, 1000));
        assert!(!usage_exceeded(1000, 0));
        assert!(usage_exceeded(1000, 1000));
        assert!(usage_exceeded(1500, 1000));
    }

    #[test]
    fn non_active_account_status_hides_empty_and_active() {
        assert_eq!(non_active_account_status(""), None);
        assert_eq!(non_active_account_status("   "), None);
        assert_eq!(non_active_account_status("active"), None);
        assert_eq!(non_active_account_status("Active"), None);
        assert_eq!(
            non_active_account_status("suspended"),
            Some("suspended".to_owned())
        );
    }
}
