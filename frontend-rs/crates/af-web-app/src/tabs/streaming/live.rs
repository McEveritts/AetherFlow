//! Typed provider cards, active playback, and session inspection and controls.
use super::common::*;
use super::types::*;
use crate::state::app;
use crate::tabs::contracts;
use crate::tabs::l10n::{
    fmt_label, fmt_time, tt, tt_with, Badge, ConfirmDialog, Drawer, EmptyState, Modal, Section,
};
use af_web_core::api::{api_url, percent_encode_header_component, ApiClient};
use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen_futures::spawn_local;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StreamingDemoRequest<'a> {
    action: &'a str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StreamingDemoResponse {
    message: String,
    demo_mode: bool,
    history_seeded: Option<u64>,
    predictions_seeded: Option<u64>,
}

pub(super) fn session_artwork_url(
    session: &PlaybackSession,
    servers: &[ProviderStatus],
) -> Option<String> {
    if !session.has_artwork {
        return None;
    }
    let item_id = session.artwork_item_id.trim();
    if item_id.is_empty()
        || item_id.len() > 128
        || item_id.contains("..")
        || item_id.contains('/')
        || item_id.contains('\\')
    {
        return None;
    }
    let provider = session.provider.trim().to_ascii_lowercase();
    if !matches!(provider.as_str(), "jellyfin" | "emby" | "plex") {
        return None;
    }
    let resolved_server_id = if !session.server_id.trim().is_empty() {
        session.server_id.trim().to_string()
    } else {
        let matching: Vec<&ProviderStatus> = servers
            .iter()
            .filter(|server| server.provider.eq_ignore_ascii_case(&provider))
            .collect();
        if matching.len() != 1 {
            return None;
        }
        let inferred = matching[0].server_id.trim();
        if inferred.is_empty() {
            return None;
        }
        inferred.to_string()
    };
    let encoded_item = percent_encode_header_component(item_id);
    let encoded_provider = percent_encode_header_component(&provider);
    let encoded_server = percent_encode_header_component(&resolved_server_id);
    Some(api_url(&format!(
        "/api/v1/auth/streaming/artwork/{encoded_item}?provider={encoded_provider}&serverId={encoded_server}"
    )))
}

pub(super) fn has_connected_live_provider(servers: &[ProviderStatus]) -> bool {
    servers.iter().any(|server| {
        matches!(
            server.provider.trim().to_ascii_lowercase().as_str(),
            "jellyfin" | "emby" | "plex"
        ) && server.status == "connected"
    })
}

pub(super) fn demo_controls_visible(
    is_admin: bool,
    servers: &[ProviderStatus],
    is_demo_mode: bool,
) -> bool {
    if !is_admin {
        return false;
    }
    is_demo_mode || !has_connected_live_provider(servers)
}

pub(super) fn demo_submission_block_reason(
    is_admin: bool,
    dashboard_loaded: bool,
    dashboard_has_error: bool,
    servers: &[ProviderStatus],
    is_demo_mode: bool,
    pending_action: &str,
) -> Option<&'static str> {
    if !is_admin {
        return Some("Administrator privileges are required to modify demo telemetry.");
    }
    if !dashboard_loaded || dashboard_has_error {
        return Some(
            "Live telemetry status is unavailable or failed to refresh; retry before changing demo mode.",
        );
    }
    match pending_action {
        "seed" => {
            if has_connected_live_provider(servers) {
                return Some(
                    "A live Jellyfin or Emby provider is connected; demo telemetry cannot be loaded.",
                );
            }
            if is_demo_mode {
                return Some("Demo telemetry is already active.");
            }
            None
        }
        "clear" => {
            if !is_demo_mode {
                return Some("Demo telemetry is no longer active.");
            }
            None
        }
        _ => Some("Unsupported demo telemetry action."),
    }
}

pub(super) fn demo_confirmation_phrase(action: &str) -> &'static str {
    if action == "clear" {
        "CLEAR"
    } else {
        "SEED"
    }
}

pub(super) fn demo_action_confirmed(action: &str, typed: &str) -> bool {
    matches!(action, "seed" | "clear") && typed.trim() == demo_confirmation_phrase(action)
}

pub(super) fn session_subtitle(locale: &str, session: &PlaybackSession) -> String {
    let mut parts = Vec::new();
    let user = if session.user_name.trim().is_empty() {
        af_web_core::i18n::translate(locale, "Unrecorded")
    } else {
        session.user_name.trim().to_string()
    };
    parts.push(user);

    let series = session.series_name.trim();
    let season = session.season_number.trim();
    let episode = session.episode_number.trim();
    if !series.is_empty() {
        parts.push(series.to_string());
    }
    if !season.is_empty() && !episode.is_empty() {
        parts.push(format!("S{season} E{episode}"));
    } else if !season.is_empty() {
        parts.push(format!("S{season}"));
    } else if !episode.is_empty() {
        parts.push(format!("E{episode}"));
    } else if series.is_empty() && !session.item_type.trim().is_empty() {
        parts.push(af_web_core::i18n::translate(
            locale,
            session.item_type.trim(),
        ));
    }

    let state = if session.state.trim().is_empty() {
        af_web_core::i18n::translate(locale, "Unrecorded")
    } else {
        af_web_core::i18n::translate(locale, session.state.trim())
    };
    parts.push(state);
    parts.join(" · ")
}

#[component]
fn LiveSession(
    session: Signal<PlaybackSession>,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let artwork_url = Signal::derive(move || {
        context.active_server_id.track();
        session.with(|s| servers.with(|list| session_artwork_url(s, list)))
    });
    let artwork_failed = RwSignal::new(false);
    Effect::new(move |_| {
        artwork_url.track();
        artwork_failed.set(false);
    });
    view! {
        <article class="af-tile flex flex-col gap-3">
            <div class="flex items-start gap-3">
                <div class="af-thumb w-16 h-24 flex items-center justify-center">
                    {move || {
                        let item_name = session.with(|s| display(context, &s.item_name));
                        match artwork_url.get() {
                            Some(url) if !artwork_failed.get() => view! {
                                <img
                                    src=url
                                    alt=item_name
                                    class="w-full h-full object-cover"
                                    on:error=move |_| artwork_failed.set(true)
                                />
                            }
                            .into_any(),
                            _ => view! {
                                <span
                                    role="img"
                                    aria-label=tt_with(
                                        context,
                                        "Artwork unavailable for {item}",
                                        &[("item", &item_name)],
                                    )
                                    class="text-xs text-slate-400 px-1 text-center"
                                >
                                    {move || {
                                        let kind = session.with(|s| s.item_type.clone());
                                        if kind.eq_ignore_ascii_case("Audio") {
                                            tt(context, "Audio")
                                        } else {
                                            tt(context, "Media")
                                        }
                                    }}
                                </span>
                            }
                            .into_any(),
                        }
                    }}
                </div>
                <div class="flex-1 min-w-0 space-y-1">
                    <div class="flex items-start justify-between gap-3">
                        <h3
                            class="af-item-title min-w-0 line-clamp-2 break-words"
                            title=move || session.with(|s| s.item_name.trim().to_string())
                        >
                            {move || display(context, &session.get().item_name)}
                        </h3>
                        {move || {
                            let method = session.with(|s| play_method_label(context, &s.play_method));
                            (!method.is_empty())
                                .then(|| view! { <span class="af-tag shrink-0">{method}</span> })
                        }}
                    </div>
                    <p class="text-sm text-slate-400 break-words">
                        {move || session.with(|s| session_subtitle(&crate::tabs::l10n::locale(context), s))}
                    </p>
                </div>
            </div>
            <progress
                class="w-full"
                max="100"
                value=move || {
                    session.with(|s| s.progress_pct.unwrap_or(0.0).clamp(0.0, 100.0))
                }
                aria-label=move || tt(context, "Playback progress")
            ></progress>
            {move || {
                let (stream, origin) = session
                    .with(|s| session_meta_lines(context, s));
                view! {
                    {(!stream.is_empty())
                        .then(|| view! { <p class="text-xs text-slate-400 tabular-nums break-words">{stream}</p> })}
                    {(!origin.is_empty())
                        .then(|| view! { <p class="text-xs text-slate-400 break-words">{origin}</p> })}
                }
            }}
            <div class="af-actions mt-auto">
                <button
                    class="af-btn"
                    on:click=move |_| on_inspect.run(serde_json::to_value(session.get_untracked()).unwrap_or_default())
                >
                    {move || tt(context, "Playback details")}
                </button>
            </div>
        </article>
    }
}

/// The two facts lines of a live tile: the stream (position, picture, sound,
/// rate) and where it plays. Unknown values are left out, never spelled out.
fn session_meta_lines(
    context: crate::state::AppContext,
    session: &PlaybackSession,
) -> (String, String) {
    let locale = crate::tabs::l10n::locale(context);
    let known = |seconds: Option<f64>| seconds.is_some_and(|v| v.is_finite() && v >= 0.0);
    let clock = |seconds: Option<f64>| {
        if known(seconds) {
            duration(&locale, seconds)
        } else {
            "—".to_string()
        }
    };
    let (position, length) = if known(session.position_secs) || known(session.duration_secs) {
        (clock(session.position_secs), clock(session.duration_secs))
    } else {
        (String::new(), String::new())
    };
    let megabits = session.bandwidth_mbps.trim().parse::<f64>().ok();
    let bandwidth = match megabits {
        Some(value) if value.is_finite() && value >= 0.0 => format!("{value:.1}"),
        _ => session.bandwidth_mbps.trim().to_string(),
    };
    let stream = join_known(
        &tt(
            context,
            "{position} / {duration} · {resolution} · {video} · {audio} · {channels} channels · {container} · {bandwidth} Mbps",
        ),
        &[
            ("position", &position),
            ("duration", &length),
            ("resolution", &session.video_resolution),
            ("video", &session.video_codec),
            ("audio", &session.audio_codec),
            ("channels", &session.audio_channels),
            ("container", &session.container),
            ("bandwidth", &bandwidth),
        ],
    );
    let mut origin = join_known(
        &tt(context, "{client} · {device} · {server} · {bitrate} bps"),
        &[
            ("client", &session.client_name),
            ("device", &session.device_name),
            ("server", &session.server_name),
            // The raw bit count is replaced by a readable rate below.
            ("bitrate", ""),
        ],
    );
    // The media bit rate is worth a second figure only when it differs from
    // the bandwidth already shown on the stream line.
    let media_rate = session
        .bitrate_bps
        .trim()
        .parse::<f64>()
        .ok()
        .map(bitrate)
        .unwrap_or_default();
    let shown_rate = megabits.map(|value| bitrate(value * 1_000_000.0));
    if !media_rate.is_empty() && shown_rate.as_deref() != Some(media_rate.as_str()) {
        if !origin.is_empty() {
            origin.push_str(" · ");
        }
        origin.push_str(&media_rate);
    }
    (stream, origin)
}

/// The playback fields a details drawer can show, in reading order. A live
/// session and a history record each carry only part of this list.
const DETAIL_FIELDS: [&str; 33] = [
    "provider",
    "serverName",
    "serverId",
    "userName",
    "itemType",
    "seriesName",
    "seasonNumber",
    "episodeNumber",
    "clientName",
    "deviceName",
    "ipAddress",
    "playMethod",
    "container",
    "targetContainer",
    "videoCodec",
    "targetVideoCodec",
    "videoResolution",
    "audioCodec",
    "targetAudioCodec",
    "audioChannels",
    "audioLanguage",
    "subtitleCodec",
    "hwAccel",
    "bitrateBps",
    "bandwidthMbps",
    "watchedSecs",
    "durationSecs",
    "startedAt",
    "lastSeenAt",
    "provenance",
    "timestampCertainty",
    "byteAccuracy",
    "policyStatus",
];

/// The label for a playback field. Fields that the page already names
/// elsewhere reuse that wording, and a value shown with its own unit gets a
/// label without one; every other field uses the catalog entry for its name.
fn detail_label(context: crate::state::AppContext, key: &str) -> String {
    let named = match key {
        "provider" => "Provider",
        "serverId" => "Server ID",
        "userName" => "Viewer",
        "itemType" => "Media type",
        "seriesName" => "Series",
        "clientName" => "Client",
        "deviceName" => "Device",
        "ipAddress" => "IP address",
        "playMethod" => "Play method",
        "watchedSecs" => "Watch time",
        "durationSecs" => "Duration",
        "bitrateBps" => "Bitrate",
        "bandwidthMbps" => "Bandwidth",
        "hwAccel" => "Hardware acceleration",
        _ => "",
    };
    if !named.is_empty() {
        return tt(context, named);
    }
    let translated = tt(context, key);
    if translated == key {
        fmt_label(key)
    } else {
        translated
    }
}

/// A playback field's value for people: rates, durations, times and provider
/// enums are formatted. Empty when nothing was recorded.
fn detail_value(context: crate::state::AppContext, row: &Value, key: &str) -> String {
    let stored = &row[key];
    if let Value::Bool(flag) = stored {
        return if *flag {
            tt(context, "Grid.yes")
        } else {
            tt(context, "Grid.no")
        };
    }
    let value = text(row, key);
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    let amount = stored
        .as_f64()
        .or_else(|| value.parse::<f64>().ok())
        .filter(|amount| amount.is_finite() && *amount >= 0.0);
    match (key, amount) {
        ("bitrateBps", Some(bits)) => bitrate(bits),
        ("bandwidthMbps", Some(megabits)) => bitrate(megabits * 1_000_000.0),
        ("watchedSecs" | "durationSecs", Some(seconds)) => {
            duration(&crate::tabs::l10n::locale(context), Some(seconds))
        }
        ("startedAt" | "lastSeenAt", _) => fmt_time(context, value),
        ("playMethod", _) => play_method_label(context, value),
        (
            "provider" | "itemType" | "hwAccel" | "provenance" | "timestampCertainty"
            | "byteAccuracy" | "policyStatus",
            _,
        ) => value_label(context, value),
        _ => tt(context, value),
    }
}

/// Transcode reasons as a sentence fragment, whether the provider sent a list
/// or one comma-separated string. Empty when the stream is not transcoding.
fn transcode_reasons(stored: &Value) -> String {
    let parts: Vec<String> = match stored {
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map_or_else(|| item.to_string(), str::to_owned)
            })
            .collect(),
        Value::String(joined) => joined.split(',').map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    parts
        .iter()
        .map(|part| fmt_label(part.trim()))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
pub(super) fn StreamingDetails(
    open: RwSignal<bool>,
    session: RwSignal<Value>,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let busy = RwSignal::new(false);
    let command_ticket = RwSignal::new(0u64);
    let stop_confirm = RwSignal::new(false);
    let message = RwSignal::new(String::new());
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(crate::state::PeerArea::Services);
        command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        open.set(false);
        stop_confirm.set(false);
        busy.set(false);
        message.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(crate::state::PeerArea::Services) {
            command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(false);
            stop_confirm.set(false);
        }
    });
    let controllable = move || {
        context.is_admin()
            && context.can_write_area(crate::state::PeerArea::Services)
            && session.with(|s| contracts::decode::<PlaybackSession>(s).controllable())
    };
    let command = Callback::new(move |command: String| {
        if busy.get_untracked()
            || !context.is_admin_untracked()
            || !context.can_write_area_untracked(crate::state::PeerArea::Services)
            || !session.with_untracked(|s| contracts::decode::<PlaybackSession>(s).controllable())
        {
            return;
        }
        let row = session.get_untracked();
        if command == "message"
            && (row["canSendMessage"] != true || message.get_untracked().trim().is_empty())
        {
            return;
        }
        let id = text(&row, "sessionId");
        let body = json!({"command":command,"provider":row["provider"],"header":"AetherFlow Notice","message":message.get_untracked()});
        command_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = command_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            crate::state::PeerArea::Services,
            true,
            true,
            command_ticket,
            ticket,
        );
        busy.set(true);
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(busy, command_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/streaming/sessions/{}/command",
                        js_sys::encode_uri_component(&id)
                            .as_string()
                            .unwrap_or_default()
                    ),
                    Some(&body),
                )
                .await;
            if busy.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    context.toast(tt(context, "Playback command accepted."), false);
                    on_changed.run(());
                    if command == "message" {
                        message.set(String::new());
                    } else {
                        open.set(false);
                    }
                }
                Err(e) => context.toast(tt(context, &e.message), true),
            }
            stop_confirm.set(false);
        });
    });
    view! {
        <Drawer open title="Playback session details">
            <div class="space-y-4 min-w-0">
                <h3 class="af-item-title break-words">
                    {move || recorded(&crate::tabs::l10n::locale(context), &session.get(), "itemName")}
                </h3>
                <p class="text-sm text-slate-400">
                    {move || {
                        let row = session.get();
                        let id = text(&row, "serverId");
                        let provider = text(&row, "provider");
                        if id.is_empty() {
                            return tt(context, "Server identity is unrecorded for this playback record.");
                        }
                        match servers
                            .get()
                            .into_iter()
                            .find(|s| s.provider == provider && s.server_id == id)
                        {
                            Some(server) => {
                                tt_with(context, "Server identity matches {name} ({id}) · current status {status}", &[("name", &(server.name.clone()).to_string()), ("id", &(id).to_string()), ("status", &(tt(context, server.status_key())).to_string())])
                            }
                            None => {
                                tt_with(context, "Server identity {id} does not match a currently verified server. Check its binding before importing history.", &[("id", &(id).to_string())])
                            }
                        }
                    }}
                </p>
                <dl class="grid grid-cols-1 sm:grid-cols-2 gap-x-6 gap-y-3 text-sm">
                    {move || {
                        let row = session.get();
                        DETAIL_FIELDS
                            .iter()
                            .filter_map(|&key| {
                                // A field with nothing recorded is left out rather
                                // than listed as a label with no value.
                                let value = detail_value(context, &row, key);
                                (!value.is_empty())
                                    .then(|| {
                                        let stored = text(&row, key);
                                        let precise = (stored.trim() != value).then_some(stored);
                                        view! {
                                            <div class="min-w-0">
                                                <dt class="text-xs text-slate-400">
                                                    {detail_label(context, key)}
                                                </dt>
                                                <dd class="break-words" title=precise>
                                                    {value}
                                                </dd>
                                            </div>
                                        }
                                    })
                            })
                            .collect_view()
                    }}
                </dl>
                {move || {
                    let reasons = session.with(|row| transcode_reasons(&row["transcodeReasons"]));
                    (!reasons.is_empty())
                        .then(|| {
                            view! {
                                <p class="text-sm text-slate-300 break-words">
                                    {tt_with(context, "Transcode reasons: {reasons}", &[("reasons", &reasons)])}
                                </p>
                            }
                        })
                }}
                <details>
                    <summary class="af-disclosure">
                        {move || tt(context, "Full playback metadata")}
                    </summary>
                    <pre class="af-code p-3 mt-2 text-xs whitespace-pre-wrap break-all max-h-80 overflow-auto">
                        {move || serde_json::to_string_pretty(&session.get()).unwrap_or_default()}
                    </pre>
                </details>
                <Show when=controllable>
                    <div class="space-y-3">
                        <div class="af-actions">
                            <button
                                class="af-btn"
                                disabled=move || busy.get()
                                on:click=move |_| command.run("pause".into())
                            >
                                {move || tt(context, "Pause")}
                            </button>
                            <button
                                class="af-btn"
                                disabled=move || busy.get()
                                on:click=move |_| command.run("resume".into())
                            >
                                {move || tt(context, "Resume")}
                            </button>
                            <button
                                class="af-btn"
                                data-tone="danger"
                                disabled=move || busy.get()
                                on:click=move |_| stop_confirm.set(true)
                            >
                                {move || tt(context, "Stop")}
                            </button>
                        </div>
                        <Show when=move || session.with(|s| s["canSendMessage"] == true)>
                            <label class="block text-xs text-slate-400">
                                <span class="block mb-1.5">
                                    {move || tt(context, "Message viewer")}
                                </span>
                                <input
                                    class="af-input w-full"
                                    prop:value=move || message.get()
                                    on:input=move |e| message.set(event_target_value(&e))
                                />
                            </label>
                            <div class="af-actions">
                                <button
                                    class="af-btn"
                                    data-tone="accent"
                                    disabled=move || busy.get() || message.get().trim().is_empty()
                                    on:click=move |_| command.run("message".into())
                                >
                                    {move || tt(context, "Send on-screen message")}
                                </button>
                            </div>
                        </Show>
                    </div>
                </Show>
            </div>
        </Drawer>
        <ConfirmDialog
            open=stop_confirm
            title="Stop this playback session?"
            message="This immediately stops the selected viewer's playback. Verify the viewer and media title before confirming."
            busy=Signal::derive(move || busy.get())
            on_confirm=Callback::new(move |()| command.run("stop".into()))
        />
    }
}

#[component]
pub(super) fn ProviderCards(
    servers: Signal<Vec<ProviderStatus>>,
    config: RwSignal<ProviderStatus>,
    config_open: RwSignal<bool>,
) -> impl IntoView {
    let context = app();
    view! {
            <div class="af-hairline-grid grid-cols-1 md:grid-cols-3 empty:hidden">
                {move || {
                    servers
                        .get()
                        .into_iter()
                        .map(|server| {
                            let selected = server.clone();
                            let server = StoredValue::new(server);
                            view! {
                                <section class="af-tile flex flex-col gap-2">
                                        <div class="flex items-start justify-between gap-3">
                                            <h3 class="af-item-title min-w-0 break-words">{move || server.with_value(|server| if server.name.trim().is_empty() { tt(context, "Unnamed server") } else { server.name.clone() })}</h3>
                                            <Badge
                                                label=Signal::derive(move || server.with_value(|server| tt(context, server.status_key())))
                                                tone=server.with_value(|server| server.status_tone())
                                            />
                                        </div>
                                        {move || {
                                            // Provider, version and identity: only the parts
                                            // the server reported.
                                            let facts = server
                                                .with_value(|server| {
                                                    [
                                                        fmt_label(&server.provider),
                                                        server.version.trim().to_string(),
                                                        server.server_id.trim().to_string(),
                                                    ]
                                                })
                                                .into_iter()
                                                .filter(|part| !part.is_empty())
                                                .collect::<Vec<_>>()
                                                .join(" · ");
                                            (!facts.is_empty())
                                                .then(|| view! { <p class="text-xs text-slate-400 break-all">{facts}</p> })
                                        }}
                                        {move || {
                                            // The explanation takes the colour of the status
                                            // above it instead of adding a second signal.
                                            let (message, tone) = server
                                                .with_value(|server| {
                                                    (
                                                        server.error_message.clone().unwrap_or_default(),
                                                        match server.status_tone() {
                                                            "danger" => "text-xs break-words text-rose-300",
                                                            "warning" => "text-xs break-words text-amber-300",
                                                            _ => "text-xs break-words text-slate-400",
                                                        },
                                                    )
                                                });
                                            (!message.trim().is_empty())
                                                .then(|| view! { <p role="status" class=tone>{tt(context, &message)}</p> })
                                        }}
                                        {context
                                            .is_admin()
                                            .then(|| {
                                                view! {
                                                    <div class="af-actions mt-auto">
                                                    <button
                                                        class="af-btn"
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
                                                            config.set(selected.clone());
                                                            config_open.set(true);
                                                        }
                                                    >
                                                        {move || tt(context, "Connection & identity")}
                                                    </button>
                                                    </div>
                                                }
                                            })}
                                </section>
                            }
                        })
                        .collect_view()
                }}
            </div>
    }
}
#[component]
pub(super) fn DemoTelemetryBanner(
    dashboard: crate::state::ApiResource,
    servers: Signal<Vec<ProviderStatus>>,
    on_changed: Callback<()>,
) -> impl IntoView {
    let context = app();
    let is_demo_mode = Signal::derive(move || {
        dashboard
            .data
            .with(|d| contracts::decode::<Dashboard>(d).live_summary.is_demo_mode)
    });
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
            <section class="af-notice af-notice-info">
                <div class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
                    <div class="space-y-1 min-w-0">
                        <h3 class="af-item-title">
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
                        <p class="text-xs text-slate-400">
                            {move || tt(
                                context,
                                "Demo telemetry writes synthetic Jellyfin session and history entries for previewing charts without a live server.",
                            )}
                        </p>
                    </div>
                    <div class="af-actions af-actions-end">
                        <Show
                            when=move || is_demo_mode.get()
                            fallback=move || {
                                view! {
                                    <button
                                        type="button"
                                        class="af-btn"
                                        data-tone="accent"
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
                                class="af-btn"
                                data-tone="danger"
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
            <div class="space-y-4">
                <p class="text-sm text-slate-300">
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
                                <p role="alert" class="af-notice af-notice-warn">
                                    {move || tt(context, reason)}
                                </p>
                            }
                        })
                }}
                <label class="block text-xs text-slate-400">
                    <span class="block mb-1.5">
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
                        class="af-input w-full"
                        autocomplete="off"
                        spellcheck="false"
                        disabled=move || busy.get()
                        prop:value=move || typed_confirmation.get()
                        on:input=move |event| typed_confirmation.set(event_target_value(&event))
                    />
                </label>
                <div class="af-actions af-actions-end">
                    <button
                        type="button"
                        class="af-btn"
                        disabled=move || busy.get()
                        on:click=move |_| confirm_open.set(false)
                    >
                        {move || tt(context, "Common.cancel")}
                    </button>
                    <button
                        type="button"
                        class="af-btn-primary"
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

#[component]
pub(super) fn ActiveSessions(
    dashboard: crate::state::ApiResource,
    servers: Signal<Vec<ProviderStatus>>,
    on_inspect: Callback<Value>,
) -> impl IntoView {
    let context = app();
    let inspect = on_inspect;
    view! {
            <Section title="Active playback sessions">
                <div class="space-y-4">
                    {move || {
                        // A summary of nothing says nothing: it is shown only
                        // while there are sessions to summarise.
                        let line = dashboard
                            .data
                            .with(|d| {
                                let record = contracts::decode::<Dashboard>(d);
                                if record.active_sessions.is_empty() {
                                    return String::new();
                                }
                                let s = record.live_summary;
                                let counter = |value: Option<f64>| {
                                    value.map(|v| v.to_string()).unwrap_or_default()
                                };
                                let updated = if s.updated_at.is_empty() {
                                    record.updated_at
                                } else {
                                    s.updated_at
                                };
                                join_known(
                                    &tt(
                                        context,
                                        "{active} active · {direct_play} Direct Play · {direct_stream} Direct Stream · {transcode} Transcode · {bandwidth} Mbps · updated {updated}",
                                    ),
                                    &[
                                        ("active", &record.active_sessions.len().to_string()),
                                        ("direct_play", &counter(s.direct_play)),
                                        ("direct_stream", &counter(s.direct_stream)),
                                        ("transcode", &counter(s.transcode)),
                                        (
                                            "bandwidth",
                                            &s
                                                .total_bandwidth_mbps
                                                .map(|v| format!("{v:.1}"))
                                                .unwrap_or_default(),
                                        ),
                                        ("updated", &fmt_time(context, &updated)),
                                    ],
                                )
                            });
                        (!line.is_empty())
                            .then(|| {
                                view! {
                                    <p class="text-sm text-slate-400 tabular-nums" role="status">
                                        {line}
                                    </p>
                                }
                            })
                    }}
                    <Show when=move || dashboard.data.with(|d| contracts::decode::<Dashboard>(d).live_summary.is_demo_mode)>
                        <p class="af-notice af-notice-info text-sm">{move || tt(context, "Demo playback")}</p>
                    </Show>
                    {move || {
                        let issues = servers.with(|servers| servers.iter().filter_map(|server| {
                            let issue = server.connection_issue()?;
                            let name = if server.name.trim().is_empty() { fmt_label(&server.provider) } else { server.name.clone() };
                            Some(format!("{} · {}", name, tt(context, issue)))
                        }).collect::<Vec<_>>());
                        (!issues.is_empty()).then(|| view! {
                            <p class="af-notice af-notice-warn text-sm" role="status">{issues.join(" / ")}</p>
                        })
                    }}
                    <div class="af-hairline-grid md:grid-cols-2 empty:hidden">
                        <For
                            each=move || {
                                dashboard
                                    .data
                                    .with(|d| {
                                        contracts::decode::<Dashboard>(d).active_sessions
                                            .into_iter().map(|r| (r.provider, r.session_id)).collect::<Vec<_>>()
                                    })
                            }
                            key=|key| key.clone()
                            children=move |(provider, id)| {
                                let session = Signal::derive(move || {
                                    dashboard
                                        .data
                                        .with(|d| {
                                            contracts::decode::<Dashboard>(d).active_sessions
                                                .into_iter().find(|s| s.session_id == id && s.provider == provider)
                                                .unwrap_or_default()
                                        })
                                });
                                view! { <LiveSession session servers on_inspect=inspect /> }
                            }
                        />
                    </div>
                    <Show when=move || {
                        !dashboard.loading.get() && dashboard.error.with(Option::is_none)
                            && dashboard.data.with(|d| !d.is_null() && contracts::decode::<Dashboard>(d).active_sessions.is_empty())
                    }>
                        <EmptyState
                            title="No active playback sessions"
                            description="Live sessions refresh every five seconds while this page is visible."
                        />
                    </Show>
                </div>
            </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_artwork_url_uses_session_or_unambiguous_server_and_rejects_ambiguous_or_unsafe() {
        let servers = vec![ProviderStatus {
            provider: "jellyfin".into(),
            server_id: "srv-jf-1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let mut session = PlaybackSession {
            provider: "jellyfin".into(),
            has_artwork: true,
            artwork_item_id: "item 123".into(),
            ..Default::default()
        };
        assert_eq!(
            session_artwork_url(&session, &servers).as_deref(),
            Some("/api/v1/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=srv-jf-1")
        );

        let ambiguous_servers = vec![
            ProviderStatus {
                provider: "jellyfin".into(),
                server_id: "srv-jf-1".into(),
                status: "connected".into(),
                ..Default::default()
            },
            ProviderStatus {
                provider: "jellyfin".into(),
                server_id: "srv-jf-2".into(),
                status: "connected".into(),
                ..Default::default()
            },
        ];
        // Multiple servers for the same provider without session.server_id -> ambiguous.
        assert_eq!(session_artwork_url(&session, &ambiguous_servers), None);

        // Explicit session.server_id resolves ambiguity cleanly.
        session.server_id = "explicit-srv".into();
        assert_eq!(
            session_artwork_url(&session, &ambiguous_servers).as_deref(),
            Some(
                "/api/v1/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=explicit-srv"
            )
        );

        // Missing server_id with no matching server or empty server_id cannot infer unambiguously.
        session.server_id.clear();
        assert_eq!(session_artwork_url(&session, &[]), None);
        assert_eq!(
            session_artwork_url(
                &session,
                &[ProviderStatus {
                    provider: "jellyfin".into(),
                    server_id: String::new(),
                    status: "unconfigured".into(),
                    ..Default::default()
                }],
            ),
            None
        );

        for bad in ["", "../secret", "a/b", "a\\b"] {
            session.artwork_item_id = bad.into();
            assert_eq!(session_artwork_url(&session, &servers), None, "{bad}");
        }

        session.artwork_item_id = "ok-1".into();
        session.has_artwork = false;
        assert_eq!(session_artwork_url(&session, &servers), None);

        session.has_artwork = true;
        session.provider = "plex".into();
        let plex_servers = vec![ProviderStatus {
            provider: "plex".into(),
            server_id: "srv-plex-1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        assert_eq!(
            session_artwork_url(&session, &plex_servers).as_deref(),
            Some("/api/v1/auth/streaming/artwork/ok-1?provider=plex&serverId=srv-plex-1")
        );

        session.provider = "demo".into();
        assert_eq!(session_artwork_url(&session, &servers), None);
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn scoped_artwork_url_routes_active_peer_and_preserves_encoded_validation() {
        let _guard = ActiveServerGuard::new(Some("media-2"));
        let servers = vec![ProviderStatus {
            provider: "jellyfin".into(),
            server_id: "srv/jf 1".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let mut session = PlaybackSession {
            provider: "Jellyfin".into(),
            has_artwork: true,
            artwork_item_id: "item 123".into(),
            ..Default::default()
        };
        assert_eq!(
            session_artwork_url(&session, &servers).as_deref(),
            Some(
                "/api/v1/peers/media-2/auth/streaming/artwork/item%20123?provider=jellyfin&serverId=srv%2Fjf%201"
            )
        );

        for bad in ["", "../secret", "a/b", "a\\b"] {
            session.artwork_item_id = bad.into();
            assert_eq!(session_artwork_url(&session, &servers), None, "{bad}");
        }
        session.artwork_item_id = "ok-1".into();
        session.provider = "demo".into();
        assert_eq!(session_artwork_url(&session, &servers), None);
    }

    #[test]
    fn demo_controls_and_submission_guard_reject_stale_and_unprivileged_state() {
        let unconfigured = vec![ProviderStatus {
            provider: "jellyfin".into(),
            status: "unconfigured".into(),
            ..Default::default()
        }];
        let connected = vec![ProviderStatus {
            provider: "jellyfin".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let emby_connected = vec![ProviderStatus {
            provider: "emby".into(),
            status: "connected".into(),
            ..Default::default()
        }];
        let plex_connected = vec![ProviderStatus {
            provider: "plex".into(),
            status: "connected".into(),
            ..Default::default()
        }];

        assert!(!demo_controls_visible(false, &unconfigured, false));
        assert!(!demo_controls_visible(false, &unconfigured, true));
        assert!(demo_controls_visible(true, &unconfigured, false));
        assert!(!demo_controls_visible(true, &connected, false));
        assert!(!demo_controls_visible(true, &emby_connected, false));
        assert!(!demo_controls_visible(true, &plex_connected, false));
        assert!(demo_controls_visible(true, &connected, true));

        assert!(!demo_action_confirmed("seed", ""));
        assert!(!demo_action_confirmed("seed", "CLEAR"));
        assert!(demo_action_confirmed("seed", "SEED"));
        assert!(!demo_action_confirmed("clear", "SEED"));
        assert!(demo_action_confirmed("clear", " CLEAR "));
        assert!(!demo_action_confirmed("other", "SEED"));

        assert_eq!(
            demo_submission_block_reason(true, true, false, &unconfigured, false, "seed"),
            None
        );
        assert_eq!(
            demo_submission_block_reason(true, true, false, &unconfigured, true, "clear"),
            None
        );
        assert!(
            demo_submission_block_reason(false, true, false, &unconfigured, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, false, false, &unconfigured, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, true, &unconfigured, false, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, true, &unconfigured, true, "clear").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &connected, false, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &emby_connected, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &plex_connected, false, "seed")
                .is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &unconfigured, true, "seed").is_some()
        );
        assert!(
            demo_submission_block_reason(true, true, false, &unconfigured, false, "clear")
                .is_some()
        );
    }

    #[test]
    fn session_subtitle_omits_empty_series_tokens_for_movies_and_audio() {
        let movie = PlaybackSession {
            user_name: "alice".into(),
            item_name: "Inception".into(),
            item_type: "Movie".into(),
            state: "playing".into(),
            ..Default::default()
        };
        assert_eq!(session_subtitle("en", &movie), "alice · Movie · playing");

        let audio = PlaybackSession {
            user_name: "bob".into(),
            item_name: "Track 1".into(),
            item_type: "Audio".into(),
            state: "paused".into(),
            ..Default::default()
        };
        assert_eq!(session_subtitle("en", &audio), "bob · Audio · paused");

        let episode = PlaybackSession {
            user_name: "carol".into(),
            item_name: "Pilot".into(),
            item_type: "Episode".into(),
            series_name: "Andor".into(),
            season_number: "1".into(),
            episode_number: "3".into(),
            state: "playing".into(),
            ..Default::default()
        };
        assert_eq!(
            session_subtitle("en", &episode),
            "carol · Andor · S1 E3 · playing"
        );
    }
}
