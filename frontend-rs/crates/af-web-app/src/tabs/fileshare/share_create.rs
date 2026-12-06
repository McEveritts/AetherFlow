//! Create-share modal and one-time URL + QR details shared by File Share and McBrowser.
use super::paths::relative_path;
use super::share_links::{
    copy_url, share_origin_available, share_origin_available_untracked, share_origin_block_reason,
    share_url_for_context_untracked,
};
use super::types::CreatedShare;
use super::{remember_url, CreatedShareUrls, SHARES, SHARE_GRANT_AREAS};
use crate::state::{app, PeerArea};
use crate::tabs::contracts;
use crate::tabs::l10n::{fmt_time, tt, tt_with, Modal};
use crate::tabs::mcbrowser::fx_icons::{FxIcon, FxIconName};
use af_web_core::api::ApiClient;
use af_web_ui::{Icon, IconName, QrCodeSvg};
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::spawn_local;

/// Splits a label such as "Password (optional)" or "密码（可选）" into its lead text (with the
/// separating space) and the trailing parenthetical. Without one, the hint is empty.
fn split_trailing_parenthetical(label: &str) -> (String, String) {
    let trimmed = label.trim_end();
    let open = if trimmed.ends_with(')') {
        trimmed.rfind('(')
    } else if trimmed.ends_with('）') {
        trimmed.rfind('（')
    } else {
        None
    };
    match open.filter(|index| *index > 0) {
        Some(index) => (label[..index].to_owned(), label[index..].to_owned()),
        None => (label.to_owned(), String::new()),
    }
}

pub(super) fn format_share_subtitle(
    context: crate::state::AppContext,
    path: &str,
    expires_at: Option<&str>,
) -> String {
    if path.is_empty() {
        return String::new();
    }
    match expires_at.map(str::trim).filter(|ts| !ts.is_empty()) {
        Some(ts) => {
            let time = fmt_time(context, ts);
            tt_with(
                context,
                "{path} · expires {time}",
                &[("path", path), ("time", &time)],
            )
        }
        None => tt_with(context, "{path} · never expires", &[("path", path)]),
    }
}

#[component]
pub(crate) fn ShareLinkDetails(
    #[prop(into)] url: Signal<String>,
    #[prop(optional, into)] subtitle: Signal<String>,
) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || !url.with(String::is_empty)>
            <div class="af-fs-share-ready">
                <Show when=move || !subtitle.with(String::is_empty)>
                    <p class="af-fs-dialog-sub">{move || subtitle.get()}</p>
                </Show>
                <div class="af-fx-callout" data-tone="warn">
                    <Icon name=IconName::CircleAlert />
                    <span class="af-fx-callout-title">
                        {move || tt(context, "Save this URL now")}
                    </span>
                    <span class="af-fx-callout-body">
                        {move || tt(context, "It is only returned when the share is created.")}
                    </span>
                </div>
                <div class="af-fs-made">
                    <div class="af-fs-made-stack">
                        <label class="af-fx-field">
                            <span class="af-fx-field-label">
                                {move || tt(context, "Share URL")}
                            </span>
                            <input
                                class="af-v2-input af-fx-mono"
                                readonly
                                prop:value=move || url.get()
                            />
                        </label>
                        <div class="af-fs-made-actions">
                            <button
                                type="button"
                                class="af-v2-btn-primary"
                                on:click=move |_| copy_url(url.get_untracked())
                            >
                                <Icon name=IconName::Copy />
                                {move || tt(context, "Copy share URL")}
                            </button>
                            <a
                                class="af-v2-btn"
                                href=move || url.get()
                                target="_blank"
                                rel="noopener noreferrer"
                            >
                                <FxIcon name=FxIconName::ExternalLink />
                                {move || tt(context, "Open share preview")}
                            </a>
                        </div>
                    </div>
                    // The renderer's own 4-module white border is the quiet zone: the SVG
                    // fills the 152px tile edge to edge (WO-LF).
                    <div class="af-fs-qr-tile">
                        <QrCodeSvg payload=url label="Public share QR code" />
                    </div>
                </div>
            </div>
        </Show>
    }
}

/// The payload follows CreateShareRequest exactly. Unsupported counters and
/// download limits must not be inferred or sent as ignored JSON fields.
#[component]
pub(crate) fn ShareCreateModal(
    open: RwSignal<bool>,
    initial_path: RwSignal<String>,
    on_created: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let urls = use_context::<CreatedShareUrls>();
    let path = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let lifetime = RwSignal::new("86400".to_owned());
    let allow_download = RwSignal::new(true);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let created_url = RwSignal::new(String::new());
    let created_path = RwSignal::new(String::new());
    let created_expires_at = RwSignal::new(None::<String>);
    let generation = RwSignal::new(0u64);
    let was_open = RwSignal::new(false);
    Effect::new(move |_| {
        let is_open = open.get();
        if !is_open && busy.get_untracked() {
            open.set(true);
            return;
        }
        if was_open.get_untracked() == is_open {
            return;
        }
        was_open.set(is_open);
        generation.update(|value| *value += 1);
        if !is_open {
            password.set(String::new());
        }
        if is_open {
            path.set(initial_path.get_untracked());
            password.set(String::new());
            error.set(String::new());
            created_url.set(String::new());
            created_path.set(String::new());
            created_expires_at.set(None);
            busy.set(false);
        }
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        open.set(false);
        busy.set(false);
        created_url.set(String::new());
        created_path.set(String::new());
        created_expires_at.set(None);
        error.set(String::new());
    });
    Effect::new(move |_| {
        context.areas_revocation_epoch(&SHARE_GRANT_AREAS);
        let origin_ok = share_origin_available(context);
        let files_ok = context.can_read_area(PeerArea::Files);
        if !files_ok {
            generation.update(|value| *value += 1);
            open.set(false);
            busy.set(false);
            created_url.set(String::new());
            created_path.set(String::new());
            created_expires_at.set(None);
            error.set(String::new());
        } else if !origin_ok {
            generation.update(|value| *value += 1);
            busy.set(false);
            created_url.set(String::new());
            created_path.set(String::new());
            created_expires_at.set(None);
        }
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            generation.update(|value| *value += 1);
            busy.set(false);
        }
    });
    let origin_block_reason = Signal::derive(move || share_origin_block_reason(context));
    let submit = move |event: web_sys::SubmitEvent| {
        event.prevent_default();
        if busy.get_untracked()
            || !created_url.get_untracked().is_empty()
            || !context.can_write_area_untracked(PeerArea::Files)
            || !share_origin_available_untracked(context)
        {
            return;
        }
        let target = match relative_path(&path.get_untracked(), false) {
            Ok(path) => path,
            Err(message) => {
                error.set(message);
                return;
            }
        };
        let secret = password.get_untracked();
        if secret.len() > 1024 || secret.contains('\0') {
            error.set(
                "Password must contain at most 1024 UTF-8 bytes and no NUL characters.".into(),
            );
            return;
        }
        let mut body = json!({"path": target, "allow_download": allow_download.get_untracked()});
        if !secret.is_empty() {
            body["password"] = json!(secret);
        }
        if let Ok(seconds) = lifetime.get_untracked().parse::<u64>() {
            if seconds > 0 {
                body["expires_at"] = json!(js_sys::Date::new(&JsValue::from_f64(
                    js_sys::Date::now() + seconds as f64 * 1000.0
                ))
                .to_iso_string()
                .as_string()
                .unwrap_or_default());
            }
        }
        busy.set(true);
        error.set(String::new());
        let ticket = generation.get_untracked();
        let auth = context.session_epoch.get_untracked();
        let server_epoch = context.server_epoch.get_untracked();
        let grant_epoch = context.areas_revocation_epoch_untracked(&SHARE_GRANT_AREAS);
        let mut busy_guard = crate::tabs::busy::BusyGuard::for_generation(busy, generation, ticket);
        spawn_local(async move {
            let result = ApiClient.post(SHARES, Some(&body)).await;
            if generation.try_get_untracked() != Some(ticket)
                || context.session_epoch.try_get_untracked() != Some(auth)
                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                || context.areas_revocation_epoch_untracked(&SHARE_GRANT_AREAS) != grant_epoch
                || !context.can_read_area_untracked(PeerArea::Files)
                || !context.can_write_area_untracked(PeerArea::Files)
                || !share_origin_available_untracked(context)
            {
                return;
            }
            if let Ok(data) = &result {
                let created: CreatedShare = contracts::decode(data);
                let share = serde_json::to_value(&created.share).unwrap_or_default();
                remember_url(context, urls, auth, server_epoch, grant_epoch, &share);
                on_created.run(share.clone());
            }
            busy_guard.release();
            password.set(String::new());
            match result {
                Ok(data) => {
                    let created: CreatedShare = contracts::decode(&data);
                    let share = serde_json::to_value(&created.share).unwrap_or_default();
                    let display_path = if created.share.path.is_empty() {
                        target.clone()
                    } else {
                        created.share.path.clone()
                    };
                    created_path.set(display_path);
                    created_expires_at.set(
                        created
                            .share
                            .expires_at
                            .clone()
                            .filter(|ts| !ts.trim().is_empty()),
                    );
                    created_url
                        .set(share_url_for_context_untracked(context, &share).unwrap_or_default());
                    context.toast(tt(context, "Share created"), false);
                    if created_url.get_untracked().is_empty() {
                        error.set(
                            "The share was created, but no valid public URL was returned.".into(),
                        );
                    }
                }
                Err(failure) => error.set(failure.to_string()),
            }
        });
    };
    let modal_title = Signal::derive(move || {
        if created_url.with(String::is_empty) {
            "Create public share".to_owned()
        } else {
            "Share link ready".to_owned()
        }
    });
    let created_subtitle = Signal::derive(move || {
        format_share_subtitle(
            context,
            &created_path.get(),
            created_expires_at.get().as_deref(),
        )
    });
    view! {
        <div class="af-fs-share-host">
            <Modal open title=modal_title>
                <Show
                    when=move || created_url.get().is_empty()
                    fallback=move || {
                        view! { <ShareLinkDetails url=created_url subtitle=created_subtitle /> }
                    }
                >
                <form class="af-fx-dialog af-fs-share-form" on:submit=submit>
                    <p class="af-fs-dialog-sub">
                        {move || {
                            tt(
                                context,
                                "Anyone with the link can open this path until it expires.",
                            )
                        }}
                    </p>
                    {move || {
                        origin_block_reason.get().map(|reason| {
                            view! {
                                <div
                                    role="status"
                                    data-testid="remote-share-origin-unavailable"
                                    class="af-fx-callout"
                                    data-tone="warn"
                                >
                                    <Icon name=IconName::CircleAlert />
                                    <span class="af-fx-callout-body">{reason}</span>
                                </div>
                            }
                        })
                    }}
                    <label class="af-fx-field">
                        <span class="af-fx-field-label">
                            {move || tt(context, "File or folder path")}
                        </span>
                        <input
                            class="af-v2-input af-fx-mono"
                            required
                            prop:value=move || path.get()
                            disabled=move || busy.get()
                            on:input=move |event| path.set(event_target_value(&event))
                        />
                    </label>
                    <div class="af-fx-field-pair">
                        <label class="af-fx-field">
                            <span class="af-fx-field-label">
                                {move || tt(context, "Expires after")}
                            </span>
                            <select
                                class="af-fx-select"
                                prop:value=move || lifetime.get()
                                disabled=move || busy.get()
                                on:change=move |event| lifetime.set(event_target_value(&event))
                            >
                                <option value="3600">{move || tt(context, "1 hour")}</option>
                                <option value="86400">{move || tt(context, "24 hours")}</option>
                                <option value="604800">{move || tt(context, "7 days")}</option>
                                <option value="2592000">{move || tt(context, "30 days")}</option>
                                <option value="0">{move || tt(context, "No expiry")}</option>
                            </select>
                        </label>
                        <label class="af-fx-field">
                            <span class="af-fx-field-label">
                                {move || {
                                    // The label text (and so the input's name) stays the one
                                    // translated string; only its trailing "(…)" is muted.
                                    let (lead, hint) = split_trailing_parenthetical(&tt(
                                        context,
                                        "Password (optional)",
                                    ));
                                    view! {
                                        {lead}
                                        <span class="af-fs-optional">{hint}</span>
                                    }
                                }}
                            </span>
                            <input
                                class="af-v2-input"
                                type="password"
                                autocomplete="new-password"
                                placeholder=move || tt(context, "No password")
                                prop:value=move || password.get()
                                disabled=move || busy.get()
                                on:input=move |event| password.set(event_target_value(&event))
                            />
                        </label>
                    </div>
                    <label class="af-fx-check">
                        <input
                            type="checkbox"
                            class="af-fx-cb"
                            prop:checked=move || allow_download.get()
                            disabled=move || busy.get()
                            on:change=move |event| allow_download.set(event_target_checked(&event))
                        />
                        <span>{move || tt(context, "Allow downloads")}</span>
                        <span class="af-fx-check-hint">
                            {move || tt(context, "Off means people can browse and preview only.")}
                        </span>
                    </label>
                    <Show when=move || !error.with(String::is_empty)>
                        <div role="alert" class="af-fx-callout" data-tone="bad">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(context, &error.get())}
                            </span>
                        </div>
                    </Show>
                    <div class="af-fx-dialog-foot">
                        <button
                            type="submit"
                            class="af-v2-btn-primary"
                            disabled=move || {
                                busy.get()
                                    || !context.can_write_area(crate::state::PeerArea::Files)
                                    || origin_block_reason.with(Option::is_some)
                            }
                            title=move || {
                                context
                                    .area_block_reason(crate::state::PeerArea::Files, true)
                                    .or_else(|| origin_block_reason.get())
                                    .unwrap_or_default()
                            }
                        >
                            <FxIcon name=FxIconName::Link />
                            {move || tt(
                                context,
                                if busy.get() { "Creating…" } else { "Create share" },
                            )}
                        </button>
                    </div>
                </form>
            </Show>
            <Show when=move || !created_url.with(String::is_empty) && !error.with(String::is_empty)>
                <div role="alert" class="af-fx-callout af-fs-modal-err" data-tone="bad">
                    <Icon name=IconName::CircleAlert />
                    <span class="af-fx-callout-body">
                        {move || tt(context, &error.get())}
                    </span>
                </div>
            </Show>
        </Modal>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::split_trailing_parenthetical;

    #[test]
    fn trailing_parenthetical_splits_without_changing_the_text() {
        for (label, lead, hint) in [
            ("Password (optional)", "Password ", "(optional)"),
            ("Mot de passe (facultatif)", "Mot de passe ", "(facultatif)"),
            ("密码（可选）", "密码", "（可选）"),
            ("Password", "Password", ""),
            ("(optional)", "(optional)", ""),
        ] {
            let (got_lead, got_hint) = split_trailing_parenthetical(label);
            assert_eq!((got_lead.as_str(), got_hint.as_str()), (lead, hint));
            assert_eq!(format!("{got_lead}{got_hint}"), label);
        }
    }
}
