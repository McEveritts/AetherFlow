//! Active shares listing and revocation UI.
use super::paths::{encode, text};
use super::share_create::{format_share_subtitle, ShareCreateModal, ShareLinkDetails};
use super::share_links::{
    copy_url, share_origin_available, share_origin_available_untracked, share_origin_block_reason,
    share_url_for_context,
};
use super::types::*;
use super::{cached_url, CreatedShareUrls, SHARES, SHARES_CHANGED};
use crate::state::{app, use_api_when, PeerArea};
use crate::tabs::contracts;
use crate::tabs::l10n::{tt, tt_with, ActionMenu, ConfirmDialog, EmptyState, Modal, SearchInput};
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_core::api::ApiClient;
use af_web_ui::{use_worker_rows, Icon, IconName, SkeletonBox};
use gloo_events::EventListener;
use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen_futures::spawn_local;

fn expires(row: &ShareRow) -> Option<f64> {
    row.expires_at
        .as_deref()
        .map(js_sys::Date::parse)
        .filter(|time| time.is_finite())
}

#[component]
pub(super) fn PublicShareLinks() -> impl IntoView {
    let context = app();
    let urls = use_context::<CreatedShareUrls>();
    let can_read_files = Signal::derive(move || context.can_read_area(PeerArea::Files));
    let resource = use_api_when(can_read_files, SHARES.to_owned());
    let known = RwSignal::new(Vec::<ShareRow>::new());
    let changes = StoredValue::new_local(web_sys::window().map(|window| {
        EventListener::new(&window, SHARES_CHANGED, move |_| {
            if context.can_read_area_untracked(PeerArea::Files) {
                resource.refresh();
            }
        })
    }));
    on_cleanup(move || changes.set_value(None));
    let query = RwSignal::new(String::new());
    let filter = RwSignal::new("all".to_owned());
    let now = RwSignal::new(js_sys::Date::now());
    let clock = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        30_000,
        move || now.set(js_sys::Date::now()),
    )));
    on_cleanup(move || clock.set_value(None));
    Effect::new(move |_| {
        if !can_read_files.get() {
            known.set(vec![]);
            return;
        }
        let data = resource.data.get();
        let Some(_server) = data["shares"].as_array() else {
            return;
        };
        let server = contracts::decode::<SharesPage>(&data).shares;
        let current = js_sys::Date::now();
        known.update(|rows| {
            let expired: Vec<_> = rows
                .iter()
                .filter(|row| {
                    expires(row).is_some_and(|time| time <= current)
                        && !server.iter().any(|item| item.id == row.id)
                })
                .cloned()
                .collect();
            *rows = server.clone();
            rows.extend(expired);
        });
    });
    let rows = Signal::derive(move || {
        let filter = filter.get();
        let now = now.get();
        known
            .get()
            .into_iter()
            .filter(|row| match filter.as_str() {
                "active" => expires(row).is_none_or(|time| time > now),
                "expired" => expires(row).is_some_and(|time| time <= now),
                "protected" => row.password_required,
                _ => true,
            })
            .filter_map(|row| serde_json::to_value(row).ok())
            .collect()
    });
    let filtered = use_worker_rows(
        rows,
        query.into(),
        vec![
            "id".into(),
            "path".into(),
            "name".into(),
            "created_at".into(),
            "expires_at".into(),
        ],
    );
    let create_open = RwSignal::new(false);
    let initial_path = RwSignal::new(String::new());
    let qr_open = RwSignal::new(false);
    let qr_url = RwSignal::new(String::new());
    let qr_target = RwSignal::new(None::<(String, Option<String>)>);
    let revoke_open = RwSignal::new(false);
    let revoke_target = RwSignal::new(ShareRow::default());
    let busy = RwSignal::new(false);
    let revoke_ticket = RwSignal::new(0u64);
    let revoke_error = RwSignal::new(String::new());
    let created = Callback::new(move |row: Value| {
        if !context.can_read_area_untracked(PeerArea::Files) {
            return;
        }
        if let Ok(row) = serde_json::from_value::<ShareRow>(row) {
            known.update(|rows| rows.insert(0, row));
        }
        resource.refresh();
    });
    Effect::new(move |_| {
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        revoke_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(false);
        known.set(vec![]);
        create_open.set(false);
        qr_open.set(false);
        qr_url.set(String::new());
        qr_target.set(None);
        revoke_open.set(false);
        revoke_error.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            revoke_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            revoke_open.set(false);
        }
    });
    Effect::new(move |_| {
        context.area_revocation_epoch(PeerArea::Settings);
        if !share_origin_available(context) {
            qr_open.set(false);
            qr_url.set(String::new());
            qr_target.set(None);
        }
    });
    let share_filter = NodeRef::<leptos::html::Select>::new();
    let revoke = Callback::new(move |()| {
        if busy.get_untracked() || !context.can_write_area_untracked(PeerArea::Files) {
            return;
        }
        let id = revoke_target.get_untracked().id;
        if id.is_empty() {
            return;
        }
        revoke_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = revoke_ticket.get_untracked();
        busy.set(true);
        revoke_error.set(String::new());
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, revoke_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .delete(&format!("{SHARES}/{}", encode(&id)), None)
                .await;
            if revoke_ticket.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                || !context.can_write_area_untracked(PeerArea::Files)
                || busy.try_get_untracked().is_none()
            {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    if let Some(cache) = urls {
                        cache.0.update(|cache| {
                            cache.3.remove(&id);
                        });
                    }
                    known.update(|rows| rows.retain(|row| row.id != id));
                    if revoke_open.get_untracked() {
                        revoke_open.set(false);
                        request_animation_frame(move || {
                            if let Some(filter) = share_filter.try_get_untracked().flatten() {
                                let _ = filter.focus();
                            }
                        });
                    }
                    resource.refresh();
                    context.toast(tt(context, "Share revoked"), false);
                }
                Err(failure) => {
                    revoke_error.set(failure.to_string());
                    context.toast(tt(context, &failure.to_string()), true);
                }
            }
        });
    });
    // Amber means "needs a person", so the count is only tinted when a link is
    // actually about to expire.
    let expiring_soon = Memo::new(move |_| {
        known.with(|rows| {
            rows.iter()
                .filter(|row| {
                    expires(row)
                        .is_some_and(|time| time > now.get() && time <= now.get() + 86_400_000.0)
                })
                .count()
        })
    });
    let total_downloads = Memo::new(move |_| {
        resource.data.with(|data| {
            data.get("total_downloads")
                .or_else(|| data.get("totalDownloads"))
                .and_then(Value::as_u64)
        })
    });
    view! {
        <div class="af-fs-stack">
            <Show when=move || !can_read_files.get()>
                <div role="status" class="af-fx-callout" data-tone="warn">
                    <Icon name=IconName::Lock />
                    <span class="af-fx-callout-body">
                        {move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
            </Show>
            {move || {
                share_origin_block_reason(context).map(|reason| {
                    view! {
                        <div
                            role="status"
                            data-testid="fileshare-remote-origin-notice"
                            class="af-fx-callout"
                            data-tone="warn"
                        >
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">{reason}</span>
                        </div>
                    }
                })
            }}
            <div class="af-v2-panel af-fx-panel af-fs-links-panel">
                <dl class="af-fx-facts">
                    <div>
                        <dt>{move || tt(context, "Fileshare.activeShares")}</dt>
                        <dd>
                            {move || {
                                known.with(|rows| {
                                    rows.iter()
                                        .filter(|row| {
                                            expires(row).is_none_or(|time| time > now.get())
                                        })
                                        .count()
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "Fileshare.passwordProtected")}</dt>
                        <dd>
                            {move || {
                                known.with(|rows| {
                                    rows.iter()
                                        .filter(|row| {
                                            row.password_required
                                                && expires(row).is_none_or(|time| time > now.get())
                                        })
                                        .count()
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>{move || tt(context, "Fileshare.expiringSoon")}</dt>
                        <dd data-tone=move || (expiring_soon.get() != 0).then_some("warn")>
                            {move || expiring_soon.get()}
                        </dd>
                    </div>
                    {move || {
                        total_downloads.get().map(|downloads| {
                            view! {
                                <div>
                                    <dt>{move || tt(context, "Fileshare.totalDownloads")}</dt>
                                    <dd>{downloads}</dd>
                                </div>
                            }
                        })
                    }}
                </dl>
                <div class="af-fx-filters af-fs-links-bar">
                    <div class="af-fs-links-search">
                        <SearchInput value=query placeholder="Filter by name, path or share ID" />
                    </div>
                    <div class="af-fs-status-wrap">
                        <span class="af-fs-status-prefix" aria-hidden="true">
                            {move || tt(context, "Status")}
                        </span>
                        <select
                            node_ref=share_filter
                            class="af-fx-select af-fs-status-select"
                            aria-label=move || tt(context, "Share status")
                            prop:value=move || filter.get()
                            on:change=move |event| filter.set(event_target_value(&event))
                        >
                            <option value="all">{move || tt(context, "All known shares")}</option>
                            <option value="active">{move || tt(context, "Active")}</option>
                            <option value="expired">
                                {move || tt(context, "Expired this session")}
                            </option>
                            <option value="protected">
                                {move || tt(context, "Password protected")}
                            </option>
                        </select>
                    </div>
                    <span class="af-fx-spacer af-fx-hide-sm"></span>
                    <button
                        type="button"
                        class="af-v2-icon-btn"
                        disabled=move || !can_read_files.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Files, false)
                                .unwrap_or_else(|| tt(context, "Refresh"))
                        }
                        on:click=move |_| {
                            if can_read_files.get_untracked() {
                                resource.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh")
                    >
                        <Icon name=IconName::RefreshCw />
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn-primary af-fs-create-btn"
                        disabled=move || {
                            !context.can_write_area(PeerArea::Files)
                                || !share_origin_available(context)
                        }
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Files, true)
                                .or_else(|| share_origin_block_reason(context))
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if context.can_write_area(PeerArea::Files)
                                && share_origin_available_untracked(context)
                            {
                                create_open.set(true);
                            }
                        }
                    >
                        <FxIcon name=FxIconName::Link />
                        {move || tt(context, "Create share")}
                    </button>
                </div>
                <Show when=move || resource.loading.get()>
                    <div class="af-fs-feedback">
                        <SkeletonBox class="h-24" />
                    </div>
                </Show>
                <Show when=move || resource.error.get().is_some()>
                    <div class="af-fs-feedback">
                        <div role="alert" class="af-fx-callout" data-tone="bad">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || {
                                    resource
                                        .error
                                        .get()
                                        .map(|failure| tt(context, &failure.to_string()))
                                }}
                            </span>
                        </div>
                    </div>
                </Show>
                <Show when=move || !filtered.with(Vec::is_empty)>
                    <div class="af-fx-tbl-wrap af-fs-links-tbl-wrap">
                        <table class="af-fx-tbl af-fs-links-tbl">
                            <caption class="af-fx-sr">
                                {move || tt(context, "Fileshare.publicShares")}
                            </caption>
                            <thead>
                                <tr>
                                    <th scope="col">{move || tt(context, "Target / share ID")}</th>
                                    <th scope="col" class="af-fx-hide-sm">
                                        {move || tt(context, "Created")}
                                    </th>
                                    <th scope="col" class="af-fx-hide-sm">
                                        {move || tt(context, "Expires")}
                                    </th>
                                    <th scope="col" class="af-fx-hide-sm">
                                        {move || tt(context, "Access")}
                                    </th>
                                    <th scope="col" class="af-fx-r">
                                        <span class="af-fx-sr">
                                            {move || tt(context, "Actions")}
                                        </span>
                                    </th>
                                </tr>
                            </thead>
                            <tbody>
                                <For
                                    each=move || filtered.get()
                                    key=|row| text(row, "id")
                                    children=move |row| {
                                        let row = StoredValue::new(contracts::decode::<ShareRow>(&row));
                                        let expired = move || {
                                            row.with_value(|row| {
                                                expires(row).is_some_and(|time| time <= now.get())
                                            })
                                        };
                                        let expiring_24h = move || {
                                            row.with_value(|row| {
                                                expires(row).is_some_and(|time| {
                                                    time > now.get()
                                                        && time <= now.get() + 86_400_000.0
                                                })
                                            })
                                        };
                                        let url = move || {
                                            row.with_value(|row| {
                                                share_url_for_context(
                                                    context,
                                                    &serde_json::to_value(row).unwrap_or_default(),
                                                )
                                                .or_else(|| cached_url(context, urls, &row.id))
                                            })
                                        };
                                        let created_raw =
                                            row.with_value(|row| row.created_at.clone());
                                        let expires_raw =
                                            row.with_value(|row| row.expires_at.clone()).unwrap_or_default();
                                        let path = row.with_value(|row| row.path.clone());
                                        let share_id = row.with_value(|row| row.id.clone());
                                        let password_required =
                                            row.with_value(|row| row.password_required);
                                        let allow_download =
                                            row.with_value(|row| row.allow_download);
                                        // Rendered twice: in the Expires cell (desktop) and in the
                                        // first cell's phone-only line 3.
                                        let expiry = move || {
                                            if expired() {
                                                view! {
                                                    <span class="af-v2-chip">
                                                        {move || tt(context, "Expired")}
                                                    </span>
                                                }
                                                    .into_any()
                                            } else {
                                                row.with_value(|row| match row.expires_at.as_deref() {
                                                    Some(ts) => {
                                                        let formatted =
                                                            crate::tabs::l10n::fmt_time(context, ts);
                                                        if expiring_24h() {
                                                            view! {
                                                                <span class="af-fs-expiring">
                                                                    <span class="af-fx-status">
                                                                        <span
                                                                            class="af-v2-dot"
                                                                            data-tone="warn"
                                                                            aria-hidden="true"
                                                                        ></span>
                                                                        {formatted}
                                                                    </span>
                                                                    <span class="af-fs-expiring-label">
                                                                        {move || tt(context, "Expires soon")}
                                                                    </span>
                                                                </span>
                                                            }
                                                                .into_any()
                                                        } else {
                                                            view! { <span>{formatted}</span> }.into_any()
                                                        }
                                                    }
                                                    None => view! {
                                                        <span class="af-fx-faint">
                                                            {move || tt(context, "No expiry")}
                                                        </span>
                                                    }
                                                        .into_any(),
                                                })
                                            }
                                        };
                                        let download_label = move || {
                                            tt(
                                                context,
                                                if allow_download {
                                                    "Downloads allowed"
                                                } else {
                                                    "Browsing only"
                                                },
                                            )
                                        };
                                        view! {
                                            <tr>
                                                // On phones this cell holds the whole row text in four
                                                // fixed lines: the path, the share ID, the expiry, then
                                                // the access labels (the phone-only copies live here, so
                                                // nothing is read under the hidden "Expires" header).
                                                <td
                                                    class="af-fx-tbl-title"
                                                    class:af-fs-expired-title=expired
                                                >
                                                    <span class="af-fs-target" title=path.clone()>
                                                        {path.clone()}
                                                    </span>
                                                    <span
                                                        class="af-fx-tbl-sub af-fs-share-id"
                                                        title=share_id.clone()
                                                    >
                                                        {share_id.clone()}
                                                    </span>
                                                    <span class="af-fs-link-meta af-fs-link-exp af-fs-phone-only">
                                                        <span class="af-fs-exp" title=expires_raw.clone()>
                                                            {expiry}
                                                        </span>
                                                    </span>
                                                    <span class="af-fs-link-meta af-fs-link-access af-fs-phone-only">
                                                        {password_required.then(|| {
                                                            view! {
                                                                <span class="af-fs-access-lock">
                                                                    <Icon name=IconName::Lock />
                                                                    {move || tt(context, "Password protected")}
                                                                </span>
                                                                <span class="af-fs-sep" aria-hidden="true">
                                                                    " · "
                                                                </span>
                                                            }
                                                        })}
                                                        <span>{download_label}</span>
                                                    </span>
                                                </td>
                                                <td
                                                    class="af-fx-num af-fx-hide-sm"
                                                    title=created_raw
                                                >
                                                    {move || {
                                                        row.with_value(|row| {
                                                            crate::tabs::l10n::fmt_time(
                                                                context,
                                                                &row.created_at,
                                                            )
                                                        })
                                                    }}
                                                </td>
                                                <td
                                                    class="af-fx-num af-fx-hide-sm af-fs-exp-cell"
                                                    title=expires_raw
                                                >
                                                    <span class="af-fs-exp">{expiry}</span>
                                                </td>
                                                <td class="af-fx-hide-sm">
                                                    <div class="af-fs-access">
                                                        {password_required.then(|| {
                                                            view! {
                                                                <span class="af-fs-access-lock">
                                                                    <Icon name=IconName::Lock />
                                                                    {move || tt(context, "Password protected")}
                                                                </span>
                                                            }
                                                        })}
                                                        <span class:af-fx-faint=password_required>
                                                            {download_label}
                                                        </span>
                                                    </div>
                                                </td>
                                                <td class="af-fx-r">
                                                    <span class="af-fx-row-act af-fs-link-acts">
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm af-fs-copy-btn"
                                                            data-variant="ghost"
                                                            disabled=move || url().is_none() || expired()
                                                            title=move || {
                                                                if expired() {
                                                                    tt(context, "This share has expired")
                                                                } else if url().is_none() {
                                                                    tt(
                                                                        context,
                                                                        "Share URLs are only shown when the share is created",
                                                                    )
                                                                } else {
                                                                    String::new()
                                                                }
                                                            }
                                                            on:click=move |_| {
                                                                if let Some(url) = url() {
                                                                    copy_url(url);
                                                                }
                                                            }
                                                        >
                                                            <Icon name=IconName::Copy />
                                                            <span class="af-fs-copy-lbl">
                                                                {move || tt(context, "Copy URL")}
                                                            </span>
                                                        </button>
                                                        <ActionMenu icon_trigger=true label=Signal::derive(move || {
                                                            let name = row.with_value(|row| row.path.clone());
                                                            tt_with(
                                                                context,
                                                                "More actions for {name}",
                                                                &[("name", &name)],
                                                            )
                                                        })>
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                disabled=move || url().is_none() || expired()
                                                                on:click=move |_| {
                                                                    if let Some(url) = url() {
                                                                        qr_target.set(Some(row.with_value(|row| {
                                                                            (row.path.clone(), row.expires_at.clone())
                                                                        })));
                                                                        qr_url.set(url);
                                                                        qr_open.set(true);
                                                                    }
                                                                }
                                                            >
                                                                <FxIcon name=FxIconName::QrCode />
                                                                {move || tt(context, "QR / Preview")}
                                                            </button>
                                                            <hr />
                                                            <button
                                                                type="button"
                                                                class="af-btn"
                                                                data-tone="danger"
                                                                disabled=move || {
                                                                    busy.get()
                                                                        || !context.can_write_area(
                                                                            crate::state::PeerArea::Files,
                                                                        )
                                                                }
                                                                title=move || {
                                                                    context
                                                                        .area_block_reason(
                                                                            crate::state::PeerArea::Files,
                                                                            true,
                                                                        )
                                                                        .unwrap_or_default()
                                                                }
                                                                on:click=move |_| {
                                                                    revoke_target.set(row.get_value());
                                                                    revoke_error.set(String::new());
                                                                    revoke_open.set(true);
                                                                }
                                                            >
                                                                <Icon name=IconName::X />
                                                                {move || tt(context, "Fileshare.revokeShare")}
                                                            </button>
                                                        </ActionMenu>
                                                    </span>
                                                </td>
                                            </tr>
                                        }
                                    }
                                />
                            </tbody>
                        </table>
                    </div>
                </Show>
                <Show when=move || !resource.loading.get() && filtered.with(Vec::is_empty)>
                    <div class="af-fx-state af-fs-empty">
                        <FxIcon name=FxIconName::Link class="af-fx-state-icon" />
                        <EmptyState
                            title="No matching shares"
                            description="Create a link to share a file or folder from McBrowser."
                        />
                    </div>
                </Show>
                <Show when=move || !revoke_error.with(String::is_empty)>
                    <div class="af-fs-feedback">
                        <div role="alert" class="af-fx-callout" data-tone="bad">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(context, &revoke_error.get())}
                            </span>
                        </div>
                    </div>
                </Show>
                <p class="af-fs-footnote">
                    {move || {
                        tt(
                            context,
                            "The server lists active shares. Expired links seen in this session remain visible. Previously created URLs cannot be recovered after reloading.",
                        )
                    }}
                </p>
            </div>
            <ShareCreateModal open=create_open initial_path on_created=created />
            <div class="af-fs-share-host">
                <Modal open=qr_open title="Share link">
                    <ShareLinkDetails
                        url=qr_url
                        subtitle=Signal::derive(move || {
                            qr_target
                                .get()
                                .map(|(path, expires_at)| {
                                    format_share_subtitle(context, &path, expires_at.as_deref())
                                })
                                .unwrap_or_default()
                        })
                    />
                </Modal>
            </div>
            {move || {
                revoke_open.get().then(|| {
                    view! {
                        <ConfirmDialog
                            open=revoke_open
                            title="Revoke public share"
                            confirm_label="Fileshare.revokeShare"
                            danger=true
                            message=Signal::derive(move || {
                                let key = if context.active_server_id.get().is_none() {
                                    "Fileshare.revokeLocalMessage"
                                } else {
                                    "Disable public access to {name}? Existing copies of the URL will stop working."
                                };
                                tt(context, key).replace("{name}", &revoke_target.get().path)
                            })
                            on_confirm=revoke
                            busy=busy
                        />
                    }
                })
            }}
        </div>
    }
}
