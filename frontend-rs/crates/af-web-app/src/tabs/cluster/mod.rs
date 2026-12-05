//! Peer Clustering tab (`/?tab=cluster`): link list, pairing window, pairing flow,
//! comparison-code confirmation, endpoint editing, access grants, media storage, distributed
//! Jellyfin transcoding, and link revocation.

pub mod grants;
pub mod pairing;
pub mod peers;
pub mod storage;
pub mod transcode;

use crate::state::{
    app, owned_resource_reads, run_resource_read, AppContext, ResourceReads, TabId,
};
use crate::tabs::busy::BusyGuard;
use crate::tabs::l10n::{fmt_or_dash, tt, tt_with, EmptyState};
use crate::tabs::network::strip_tab_prefix;
use af_web_core::api::{
    api_url_for_server, clear_csrf_token, cookie_value, current_auth_epoch, ensure_same_auth_epoch,
    is_csrf_rejection, percent_encode_header_component, ApiClient, ApiError, API_ACCEPT,
    API_VERSION,
};
use af_web_core::i18n::{translate, translate_with};
use af_web_ui::{Icon, IconName, TabCount, TabsBar};
use leptos::prelude::*;
use pairing::{
    reconcile_initiated_pairing, reconcile_opened_window, ActivePairingWindowsCard,
    InitiatedPairingCard, OpenPairingWindowModal, OpenPairingWindowResponse, PendingAttemptsPanel,
    ReconcileInitiated, ReconcileWindow, StartPairingModal, StartPairingResponse,
};
use peers::{is_unlinked_empty_state, PeerLinkView, PeerListSection, PeersSnapshot};
use serde::{de::DeserializeOwned, Deserialize, Deserializer, Serialize};
use serde_json::Value;
use storage::{classify_mount_health, format_storage_export_count, format_storage_mount_count};
use transcode::{RemoteTranscodeLocalOnly, TranscodeSection, TranscodeStripSummary};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};

pub const CLUSTER_TAB_PEERS: &str = "peers";
pub const CLUSTER_TAB_TRANSCODE: &str = "transcode";

pub const PEERS_LIST_PATH: &str = "/api/v1/admin/peers";
pub const PAIRING_WINDOW_PATH: &str = "/api/v1/admin/peers/pairing-window";
pub const PAIR_START_PATH: &str = "/api/v1/admin/peers/pair";
pub const PEER_TRANSCODE_PATH: &str = "/api/v1/admin/peers/transcode";
pub const LOCAL_JELLYFIN_PACKAGE_UPDATE_PATH: &str = "/api/v1/admin/packages/jellyfin/update";

pub fn pairing_window_close_path(window_id: &str) -> String {
    format!(
        "{PAIRING_WINDOW_PATH}/{}",
        percent_encode_header_component(window_id)
    )
}

pub fn pairing_confirm_path(attempt_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/pairing/{}/confirm",
        percent_encode_header_component(attempt_id)
    )
}

pub fn pairing_cancel_path(attempt_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/pairing/{}",
        percent_encode_header_component(attempt_id)
    )
}

pub fn peer_endpoint_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}/endpoint",
        percent_encode_header_component(link_id)
    )
}

pub fn peer_revoke_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}",
        percent_encode_header_component(link_id)
    )
}

pub fn peer_grant_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}/grant",
        percent_encode_header_component(link_id)
    )
}

pub fn peer_grant_offer_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}/grant-offer",
        percent_encode_header_component(link_id)
    )
}

pub fn peer_exports_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}/exports",
        percent_encode_header_component(link_id)
    )
}

pub fn peer_mounts_path(link_id: &str) -> String {
    format!(
        "/api/v1/admin/peers/{}/mounts",
        percent_encode_header_component(link_id)
    )
}

pub fn local_fs_browse_path(dir: &str) -> String {
    format!(
        "/api/v1/auth/fs?path={}",
        percent_encode_header_component(dir)
    )
}

/// Builds the Jellyfin package update endpoint for `Update to match`:
/// - `None`: local server `POST /api/v1/admin/packages/jellyfin/update`
/// - `Some(link_id)`: proxied peer `POST /api/v1/peers/{encoded_link_id}/admin/packages/jellyfin/update`
pub fn peer_package_update_path(link_id: Option<&str>) -> String {
    match link_id {
        Some(id) => format!(
            "/api/v1/peers/{}/admin/packages/jellyfin/update",
            percent_encode_header_component(id.trim())
        ),
        None => LOCAL_JELLYFIN_PACKAGE_UPDATE_PATH.to_string(),
    }
}

const MAX_REQUEST_ID_CHARS: usize = 128;

pub(super) fn sanitize_request_id(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_REQUEST_ID_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn deserialize_sanitized_request_id<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(raw.as_deref().and_then(sanitize_request_id))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PeerApiErrorDetail {
    status: u16,
    code: Option<String>,
    server: Option<String>,
    step: Option<String>,
    message: String,
    action: Option<String>,
    #[serde(default, deserialize_with = "deserialize_sanitized_request_id")]
    request_id: Option<String>,
}

/// Pre-formatted lines rendered by [`PeerErrorAlert`] for a given locale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerErrorBannerContent {
    pub message: String,
    pub next_step_label: Option<String>,
    pub action: Option<String>,
    pub metadata: Option<String>,
    pub request_id_line: Option<String>,
}

/// Structured peer API error preserving backend `{code, server, step, message, action, request_id}`
/// fields and HTTP `X-Request-ID` correlation metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PeerApiError(Box<PeerApiErrorDetail>);

impl PeerApiError {
    fn from_parts(
        status: u16,
        code: Option<String>,
        server: Option<String>,
        step: Option<String>,
        message: String,
        action: Option<String>,
        request_id: Option<String>,
    ) -> Self {
        let request_id = request_id.as_deref().and_then(sanitize_request_id);
        Self(Box::new(PeerApiErrorDetail {
            status,
            code,
            server,
            step,
            message,
            action,
            request_id,
        }))
    }

    pub fn client(message: impl Into<String>) -> Self {
        Self::from_parts(0, None, None, None, message.into(), None, None)
    }

    pub(super) fn from_envelope(
        status: u16,
        code: Option<String>,
        server: Option<String>,
        step: Option<String>,
        message: String,
        action: Option<String>,
        request_id: Option<String>,
    ) -> Self {
        Self::from_parts(status, code, server, step, message, action, request_id)
    }

    #[cfg(test)]
    pub fn status(&self) -> u16 {
        self.0.status
    }

    pub fn code(&self) -> Option<&str> {
        self.0.code.as_deref()
    }

    pub fn server(&self) -> Option<&str> {
        self.0.server.as_deref()
    }

    pub fn step(&self) -> Option<&str> {
        self.0.step.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn action(&self) -> Option<&str> {
        self.0.action.as_deref()
    }

    pub fn request_id(&self) -> Option<&str> {
        self.0
            .request_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    }

    fn metadata_summary(&self, locale: &str) -> Option<String> {
        match (self.server(), self.step(), self.code()) {
            (Some(server), Some(step), Some(code)) => Some(translate_with(
                locale,
                "Cluster.errorContext",
                &[("server", server), ("step", step), ("code", code)],
            )),
            (Some(server), Some(step), None) => Some(translate_with(
                locale,
                "Cluster.errorServerStep",
                &[("server", server), ("step", step)],
            )),
            (_, _, Some(code)) => Some(translate_with(
                locale,
                "Cluster.errorCodeOnly",
                &[("code", code)],
            )),
            _ => None,
        }
    }

    pub fn request_id_summary(&self, locale: &str) -> Option<String> {
        self.request_id()
            .map(|id| translate_with(locale, "Cluster.errorRequestId", &[("id", id)]))
    }

    pub fn context_summary(&self, locale: &str) -> Option<String> {
        match (
            self.metadata_summary(locale),
            self.request_id_summary(locale),
        ) {
            (Some(meta), Some(rid)) => Some(format!("{meta} · {rid}")),
            (Some(meta), None) => Some(meta),
            (None, Some(rid)) => Some(rid),
            (None, None) => None,
        }
    }

    pub fn banner_content(&self, locale: &str) -> PeerErrorBannerContent {
        let action = self.action().map(str::to_string);
        let next_step_label = action
            .as_ref()
            .map(|_| translate(locale, "Cluster.errorNextStep"));
        PeerErrorBannerContent {
            message: self.message().to_string(),
            next_step_label,
            action,
            metadata: self.metadata_summary(locale),
            request_id_line: self.request_id_summary(locale),
        }
    }
}

impl From<ApiError> for PeerApiError {
    fn from(error: ApiError) -> Self {
        Self::from_parts(
            error.status,
            error.code,
            None,
            None,
            error.message,
            None,
            None,
        )
    }
}

fn non_empty_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn response_request_id(headers: &web_sys::Headers) -> Option<String> {
    headers
        .get("X-Request-ID")
        .ok()
        .flatten()
        .as_deref()
        .and_then(sanitize_request_id)
}

/// Decodes a raw peer API response, preserving typed backend error `action`, `server`, `step`,
/// `code`, `message`, and `request_id` fields (falling back to the HTTP `X-Request-ID` response
/// header when the JSON body omits `request_id`) when the HTTP status is non-success or decoding
/// fails.
pub fn parse_peer_api_response_with_request_id<T: DeserializeOwned>(
    status: u16,
    ok: bool,
    body_text: &str,
    header_request_id: Option<&str>,
) -> Result<T, PeerApiError> {
    let fallback_request_id = header_request_id.and_then(sanitize_request_id);
    let trimmed = body_text.trim();
    if !ok {
        if let Ok(json) = serde_json::from_str::<Value>(trimmed) {
            let message = non_empty_field(&json, "message")
                .or_else(|| non_empty_field(&json, "error"))
                .unwrap_or_else(|| format!("Request failed (HTTP {status})"));
            let request_id = non_empty_field(&json, "request_id")
                .as_deref()
                .and_then(sanitize_request_id)
                .or(fallback_request_id);
            return Err(PeerApiError::from_parts(
                status,
                non_empty_field(&json, "code"),
                non_empty_field(&json, "server"),
                non_empty_field(&json, "step"),
                message,
                non_empty_field(&json, "action"),
                request_id,
            ));
        }
        return Err(PeerApiError::from_parts(
            status,
            None,
            None,
            None,
            if trimmed.is_empty() {
                format!("Request failed (HTTP {status})")
            } else {
                trimmed.chars().take(240).collect()
            },
            None,
            fallback_request_id,
        ));
    }

    if trimmed.is_empty() {
        return serde_json::from_value(Value::Null).map_err(|err| {
            PeerApiError::from_parts(
                status,
                None,
                None,
                None,
                format!("Invalid API response: {err}"),
                None,
                fallback_request_id,
            )
        });
    }

    serde_json::from_str::<T>(trimmed).map_err(|err| {
        PeerApiError::from_parts(
            status,
            None,
            None,
            None,
            format!("Invalid API response: {err}"),
            None,
            fallback_request_id,
        )
    })
}

/// Decodes a raw peer API response without an external `X-Request-ID` header fallback.
pub fn parse_peer_api_response<T: DeserializeOwned>(
    status: u16,
    ok: bool,
    body_text: &str,
) -> Result<T, PeerApiError> {
    parse_peer_api_response_with_request_id(status, ok, body_text, None)
}

/// Sends an authenticated local same-origin request to `/api/v1/admin/peers*` via `ApiClient.fetch`,
/// returning both the parsed payload and any sanitized `X-Request-ID` response header.
pub(super) async fn peer_api_request_with_request_id<T: DeserializeOwned>(
    path: &str,
    method: &str,
    body: Option<&Value>,
) -> Result<(T, Option<String>), PeerApiError> {
    let response = ApiClient
        .fetch(path, method, body)
        .await
        .map_err(PeerApiError::from)?;
    let status = response.status();
    let ok = response.ok();
    let header_request_id = response_request_id(&response.headers());
    let text = response.text().await.map_err(PeerApiError::from)?;
    let value =
        parse_peer_api_response_with_request_id(status, ok, &text, header_request_id.as_deref())?;
    Ok((value, header_request_id))
}

/// Sends an authenticated local same-origin request to `/api/v1/admin/peers*` via `ApiClient.fetch`
/// (preserving session refresh, CSRF token handling, and typed `PeerError` bodies).
pub async fn peer_api_request<T: DeserializeOwned>(
    path: &str,
    method: &str,
    body: Option<&Value>,
) -> Result<T, PeerApiError> {
    peer_api_request_with_request_id(path, method, body)
        .await
        .map(|(value, _)| value)
}

/// Sends a strictly local same-origin GET request (bypassing peer proxy rewriting even while a
/// remote server is selected in the dashboard switcher) for browsing local export directories.
/// If the access cookie needs rotation (HTTP 401), refreshes once via local `/api/v1/admin/peers`.
pub async fn local_same_origin_get<T: DeserializeOwned>(path: &str) -> Result<T, PeerApiError> {
    let response = ApiClient
        .public_fetch(path, "GET", None)
        .await
        .map_err(PeerApiError::from)?;
    let status = response.status();
    let ok = response.ok();
    let header_request_id = response_request_id(&response.headers());
    let text = response.text().await.map_err(PeerApiError::from)?;
    if status == 401
        && ApiClient
            .fetch(PEERS_LIST_PATH, "GET", None)
            .await
            .is_ok_and(|res| res.ok())
    {
        let retried = ApiClient
            .public_fetch(path, "GET", None)
            .await
            .map_err(PeerApiError::from)?;
        let retry_status = retried.status();
        let retry_ok = retried.ok();
        let retry_request_id = response_request_id(&retried.headers());
        let retry_text = retried.text().await.map_err(PeerApiError::from)?;
        return parse_peer_api_response_with_request_id(
            retry_status,
            retry_ok,
            &retry_text,
            retry_request_id.as_deref(),
        );
    }
    parse_peer_api_response_with_request_id(status, ok, &text, header_request_id.as_deref())
}

fn read_local_csrf_cookie() -> Option<String> {
    let cookies = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.dyn_into::<web_sys::HtmlDocument>().ok())
        .and_then(|d| d.cookie().ok())
        .unwrap_or_default();
    cookie_value(&cookies, "csrf_token").filter(|s| !s.is_empty())
}

async fn fetch_local_csrf_token(force_refresh: bool) -> Result<String, PeerApiError> {
    if !force_refresh {
        if let Some(token) = read_local_csrf_cookie() {
            return Ok(token);
        }
    }
    let response = ApiClient
        .public_fetch("/api/v1/public/csrf-token", "GET", None)
        .await
        .map_err(PeerApiError::from)?;
    let text = response.text().await.map_err(PeerApiError::from)?;
    if let Ok(json) = serde_json::from_str::<Value>(text.trim()) {
        if let Some(token) = json["csrf_token"].as_str().filter(|s| !s.is_empty()) {
            return Ok(token.to_string());
        }
    }
    read_local_csrf_cookie().ok_or_else(|| PeerApiError::client("CSRF token unavailable"))
}

struct LocalPostResponse {
    status: u16,
    ok: bool,
    text: String,
    request_id: Option<String>,
}

async fn send_local_post_once(
    path: &str,
    body_json: Option<&str>,
    csrf: &str,
) -> Result<LocalPostResponse, PeerApiError> {
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_credentials(web_sys::RequestCredentials::Include);
    init.set_cache(web_sys::RequestCache::NoStore);
    let headers = web_sys::Headers::new()
        .map_err(|_| PeerApiError::client("Failed to prepare request headers"))?;
    for (key, value) in [
        ("X-API-Version", API_VERSION),
        ("Accept", API_ACCEPT),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Cache-Control", "no-store"),
        ("X-CSRF-Token", csrf),
    ] {
        headers
            .set(key, value)
            .map_err(|_| PeerApiError::client("Failed to set request header"))?;
    }
    if let Some(payload) = body_json {
        headers
            .set("Content-Type", "application/json")
            .map_err(|_| PeerApiError::client("Failed to set Content-Type header"))?;
        init.set_body(&JsValue::from_str(payload));
    }
    init.set_headers(&headers);
    let window =
        web_sys::window().ok_or_else(|| PeerApiError::client("Browser window unavailable"))?;
    let response_js = JsFuture::from(window.fetch_with_str_and_init(path, &init))
        .await
        .map_err(|err| {
            PeerApiError::client(
                err.as_string()
                    .unwrap_or_else(|| "Network request failed".to_string()),
            )
        })?;
    let response: web_sys::Response = response_js
        .dyn_into()
        .map_err(|_| PeerApiError::client("Invalid browser response"))?;
    let status = response.status();
    let ok = response.ok();
    let request_id = response_request_id(&response.headers());
    let text_promise = response
        .text()
        .map_err(|_| PeerApiError::client("Failed to read response body"))?;
    let text = JsFuture::from(text_promise)
        .await
        .map_err(|_| PeerApiError::client("Failed to decode response body"))?
        .as_string()
        .unwrap_or_default();
    Ok(LocalPostResponse {
        status,
        ok,
        text,
        request_id,
    })
}

/// Sends a strictly local same-origin authenticated POST with `X-CSRF-Token` attached
/// (bypassing peer proxy rewriting even while a remote peer is selected in the dashboard
/// switcher), supporting single session refresh on 401 and CSRF retry on 403.
pub async fn local_same_origin_post<T: DeserializeOwned>(
    path: &str,
    body: Option<&Value>,
) -> Result<T, PeerApiError> {
    if api_url_for_server(None, path) != path {
        return Err(PeerApiError::client("API path must be local"));
    }
    let origin_epoch = current_auth_epoch();
    let body_json = body.map(Value::to_string);
    let mut csrf = fetch_local_csrf_token(false).await?;
    ensure_same_auth_epoch(origin_epoch, current_auth_epoch()).map_err(PeerApiError::from)?;

    let mut refreshed = false;
    let mut csrf_retried = false;
    let mut resp = send_local_post_once(path, body_json.as_deref(), &csrf).await?;
    ensure_same_auth_epoch(origin_epoch, current_auth_epoch()).map_err(PeerApiError::from)?;

    loop {
        if resp.status == 401 && !refreshed {
            refreshed = true;
            if !ApiClient
                .fetch(PEERS_LIST_PATH, "GET", None)
                .await
                .is_ok_and(|res| res.ok())
            {
                break;
            }
            ensure_same_auth_epoch(origin_epoch, current_auth_epoch())
                .map_err(PeerApiError::from)?;
            clear_csrf_token();
            csrf = fetch_local_csrf_token(true).await?;
            ensure_same_auth_epoch(origin_epoch, current_auth_epoch())
                .map_err(PeerApiError::from)?;
            resp = send_local_post_once(path, body_json.as_deref(), &csrf).await?;
            ensure_same_auth_epoch(origin_epoch, current_auth_epoch())
                .map_err(PeerApiError::from)?;
            continue;
        }
        if resp.status == 403
            && !csrf_retried
            && serde_json::from_str::<Value>(resp.text.trim())
                .is_ok_and(|json| is_csrf_rejection(403, &json))
        {
            csrf_retried = true;
            clear_csrf_token();
            csrf = fetch_local_csrf_token(true).await?;
            ensure_same_auth_epoch(origin_epoch, current_auth_epoch())
                .map_err(PeerApiError::from)?;
            resp = send_local_post_once(path, body_json.as_deref(), &csrf).await?;
            ensure_same_auth_epoch(origin_epoch, current_auth_epoch())
                .map_err(PeerApiError::from)?;
            continue;
        }
        break;
    }

    parse_peer_api_response_with_request_id(
        resp.status,
        resp.ok,
        &resp.text,
        resp.request_id.as_deref(),
    )
}

pub fn current_unix_secs() -> i64 {
    #[cfg(target_arch = "wasm32")]
    {
        (js_sys::Date::now() / 1000.0).floor() as i64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0)
    }
}

/// Formats a remaining pairing window or attempt countdown (`m:ss remaining` or `Expired`).
pub fn format_countdown(locale: &str, expires_at: i64, now_secs: i64) -> (String, bool) {
    let Some(formatted) = format_countdown_short(expires_at, now_secs) else {
        return (translate(locale, "Cluster.expired"), true);
    };
    (
        translate_with(
            locale,
            "Cluster.countdownRemaining",
            &[("time", &formatted)],
        ),
        false,
    )
}

pub fn copy_text_to_clipboard(context: AppContext, value: String) {
    if value.is_empty() {
        return;
    }
    spawn_local(async move {
        if let Some(window) = web_sys::window() {
            match JsFuture::from(window.navigator().clipboard().write_text(&value)).await {
                Ok(_) => context.toast("Copied to clipboard", false),
                Err(_) => context.toast("Clipboard unavailable; select and copy the value", true),
            }
        }
    });
}

/// Tracks the active open/target/view generation of a mounted `<Modal>` so async completions
/// from a dismissed or replaced dialog cannot unlock a newer busy state, close the dialog,
/// overwrite its form/error, or reveal a predecessor's secret.
#[derive(Clone, Copy)]
pub(super) struct DialogGate {
    generation: RwSignal<u64>,
    busy: RwSignal<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MutationToken {
    pub(super) session_epoch: u64,
    pub(super) generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CompletionScope {
    /// Component disposed or user session epoch changed; discard all effects.
    ExpiredSession,
    /// Same session, but the dialog was dismissed or moved to another target/view.
    StaleDialog,
    /// Same session and still the exact active dialog generation.
    CurrentDialog,
}

impl DialogGate {
    pub(super) fn new() -> Self {
        Self {
            generation: RwSignal::new(0),
            busy: RwSignal::new(false),
        }
    }

    pub(super) fn is_busy(self) -> bool {
        self.busy.get()
    }

    pub(super) fn is_busy_untracked(self) -> bool {
        self.busy.get_untracked()
    }

    /// Advances the local dialog generation and clears `busy`, invalidating any in-flight
    /// mutation from a prior open/close/target/view cycle without altering auth session epoch.
    pub(super) fn reset(self) -> u64 {
        self.generation.update(|g| *g = g.wrapping_add(1));
        self.busy.set(false);
        self.generation.get_untracked()
    }

    /// Captures the current session epoch and dialog generation without altering busy state.
    pub(super) fn current_token(self, session_epoch: RwSignal<u64>) -> MutationToken {
        MutationToken {
            session_epoch: session_epoch.get_untracked(),
            generation: self.generation.get_untracked(),
        }
    }

    /// Marks the current dialog generation busy and binds a generation-checked `BusyGuard`.
    pub(super) fn begin(self, session_epoch: RwSignal<u64>) -> (MutationToken, BusyGuard) {
        let token = self.current_token(session_epoch);
        self.busy.set(true);
        let guard = BusyGuard::for_generation(self.busy, self.generation, token.generation);
        (token, guard)
    }

    /// Classifies an async completion against disposal, session epoch, open state, generation,
    /// and a target/view match predicate.
    pub(super) fn classify(
        self,
        session_epoch: RwSignal<u64>,
        open: RwSignal<bool>,
        token: MutationToken,
        target_matches: impl FnOnce() -> bool,
    ) -> CompletionScope {
        let Some(current_gen) = self.generation.try_get_untracked() else {
            return CompletionScope::ExpiredSession;
        };
        if session_epoch.try_get_untracked() != Some(token.session_epoch) {
            return CompletionScope::ExpiredSession;
        }
        if open.try_get_untracked() != Some(true)
            || current_gen != token.generation
            || !target_matches()
        {
            return CompletionScope::StaleDialog;
        }
        CompletionScope::CurrentDialog
    }
}

/// Resolves a `pending_subtab` or deep-link value for the Cluster tab using the shared `tab:<id>`
/// prefix helper from `tabs::network`.
pub fn resolve_cluster_pending_subtab(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(tab_id) = strip_tab_prefix(trimmed) {
        return match tab_id.to_ascii_lowercase().as_str() {
            "peers" => Some(CLUSTER_TAB_PEERS),
            "transcode" | "transcoding" => Some(CLUSTER_TAB_TRANSCODE),
            _ => Some(CLUSTER_TAB_PEERS),
        };
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "peers" => Some(CLUSTER_TAB_PEERS),
        "transcode" | "transcoding" => Some(CLUSTER_TAB_TRANSCODE),
        _ => None,
    }
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn build_url_with_query(pathname: &str, query: &str, hash: &str) -> String {
    let path = if pathname.is_empty() { "/" } else { pathname };
    if query.is_empty() {
        format!("{path}{hash}")
    } else {
        format!("{path}?{query}{hash}")
    }
}

/// Reads the Cluster-only `?subtab=` query parameter once on mount and immediately removes it
/// via `history.replace_state` while keeping all other query parameters and hash intact.
fn take_url_subtab() -> Option<String> {
    #[cfg(target_arch = "wasm32")]
    {
        let window = web_sys::window()?;
        let location = window.location();
        let search = location.search().ok()?;
        let params = web_sys::UrlSearchParams::new_with_str(&search).ok()?;
        let subtab = params.get("subtab")?;
        params.delete("subtab");
        let pathname = location.pathname().unwrap_or_else(|_| "/".to_string());
        let hash = location.hash().unwrap_or_default();
        let remaining = String::from(params.to_string());
        let next_url = build_url_with_query(&pathname, &remaining, &hash);
        if let Ok(history) = window.history() {
            let _ = history.replace_state_with_url(&JsValue::NULL, "", Some(&next_url));
        }
        Some(subtab)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Splits a translated lede line on `·` so each item renders `nowrap` with CSS pseudo-element
/// separators and never leaves a dangling `·` at the end of a wrapped line.
pub fn split_lede_segments(text: &str) -> Vec<String> {
    text.split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Splits `text` around the first occurrence of `needle`, so one value (the tunnel IP) can be
/// set in mono without changing the text content.
pub fn split_around(text: &str, needle: &str) -> Option<(String, String, String)> {
    if needle.is_empty() {
        return None;
    }
    let (before, after) = text.split_once(needle)?;
    Some((before.to_string(), needle.to_string(), after.to_string()))
}

/// Computes the badge for the Cluster Peers tab. Shows `max(peers, pending)` so a standalone
/// server (`0` peers) with pending pairing requests renders an amber pending count instead of `0`.
/// The amber tone applies only when the shown number counts pending requests, not peers.
pub fn cluster_peers_tab_badge(peer_total: usize, pending_count: usize) -> Option<TabCount> {
    let display = peer_total.max(pending_count);
    if display == 0 {
        return None;
    }
    Some(if pending_count > peer_total {
        TabCount::warn(display)
    } else {
        TabCount::neutral(display)
    })
}

/// Returns the configured RTT warning threshold once the peers snapshot has loaded, or `None`
/// while loading so the Round-trip summary tile renders "—" instead of a hard-coded fallback.
pub fn cluster_rtt_tile_loaded_threshold(snapshot: Option<&PeersSnapshot>) -> Option<f64> {
    snapshot.map(|data| data.rtt_warn_ms)
}

/// Formats remaining countdown as compact `m:ss`, returning `None` once expired.
pub fn format_countdown_short(expires_at: i64, now_secs: i64) -> Option<String> {
    let remaining = expires_at.saturating_sub(now_secs);
    if remaining <= 0 {
        return None;
    }
    let minutes = remaining / 60;
    let seconds = remaining % 60;
    Some(format!("{minutes}:{seconds:02}"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PeerStripCounts {
    pub total: usize,
    pub healthy: usize,
    pub two_way: usize,
    pub outbound_only: usize,
    pub inbound_only: usize,
}

pub fn compute_peer_strip_counts(peers: &[PeerLinkView]) -> PeerStripCounts {
    let mut counts = PeerStripCounts {
        total: peers.len(),
        ..Default::default()
    };
    for peer in peers {
        if peer.state == "active" {
            counts.healthy += 1;
        }
        let has_out = peer
            .grants
            .outbound
            .as_ref()
            .is_some_and(|grant| grant.access.has_any_access());
        let has_in = peer
            .grants
            .inbound
            .as_ref()
            .is_some_and(|grant| grant.access.has_any_access());
        match (has_out, has_in) {
            (true, true) => counts.two_way += 1,
            (true, false) => counts.outbound_only += 1,
            (false, true) => counts.inbound_only += 1,
            (false, false) => {}
        }
    }
    counts
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RttStripSummary {
    pub median_ms: Option<f64>,
    pub any_high_latency: bool,
    pub high_latency_count: usize,
}

pub fn compute_median_rtt(peers: &[PeerLinkView]) -> RttStripSummary {
    let mut samples: Vec<f64> = peers
        .iter()
        .filter(|peer| peer.state != "revoked")
        .filter_map(|peer| peer.rtt_ms.filter(|ms| ms.is_finite() && *ms >= 0.0))
        .collect();
    samples.sort_by(f64::total_cmp);
    let median_ms = if samples.is_empty() {
        None
    } else {
        let mid = samples.len() / 2;
        if samples.len() % 2 == 1 {
            Some(samples[mid])
        } else {
            Some((samples[mid - 1] + samples[mid]) / 2.0)
        }
    };
    let high_latency_count = peers
        .iter()
        .filter(|peer| peer.state != "revoked" && peer.high_latency)
        .count();
    RttStripSummary {
        median_ms,
        any_high_latency: high_latency_count > 0,
        high_latency_count,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PairingStripSummary {
    pub pending_count: usize,
    pub open_windows: usize,
    pub soonest_expires_at: Option<i64>,
}

pub fn compute_pairing_strip_summary(
    snapshot: &PeersSnapshot,
    initiated: Option<&StartPairingResponse>,
    opened_window: Option<&OpenPairingWindowResponse>,
    now_secs: i64,
) -> PairingStripSummary {
    let incoming_attempts = snapshot.pairing_attempts.len();
    let pending_peers: Vec<&PeerLinkView> = snapshot
        .peers
        .iter()
        .filter(|peer| peer.state == "pending")
        .collect();
    let initiated_untracked = initiated.filter(|init| {
        !pending_peers.iter().any(|peer| {
            peer.id == init.link_id
                || peer.pending_attempt_id.as_deref() == Some(init.attempt_id.as_str())
        })
    });
    let pending_count =
        incoming_attempts + pending_peers.len() + usize::from(initiated_untracked.is_some());

    let opened_window_untracked = opened_window.filter(|open| {
        let in_windows = snapshot
            .pairing_windows
            .iter()
            .any(|win| win.id == open.window_id);
        let consumed_by_attempt = snapshot
            .pairing_attempts
            .iter()
            .any(|att| att.window_id.as_deref() == Some(open.window_id.as_str()));
        !in_windows && !consumed_by_attempt
    });
    let open_windows =
        snapshot.pairing_windows.len() + usize::from(opened_window_untracked.is_some());

    let expiry_candidates: Vec<i64> = snapshot
        .pairing_attempts
        .iter()
        .map(|attempt| attempt.expires_at)
        .chain(snapshot.pairing_windows.iter().map(|win| win.expires_at))
        .chain(
            pending_peers
                .iter()
                .filter_map(|peer| peer.pending_expires_at),
        )
        .chain(initiated.map(|pending| pending.expires_at))
        .chain(opened_window_untracked.map(|open| open.expires_at))
        .filter(|&exp| exp > 0)
        .collect();

    let soonest_expires_at = expiry_candidates
        .iter()
        .copied()
        .filter(|&exp| exp > now_secs)
        .min()
        .or_else(|| expiry_candidates.into_iter().min());

    PairingStripSummary {
        pending_count,
        open_windows,
        soonest_expires_at,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageStripSummary {
    pub total_exports: usize,
    pub total_mounts: usize,
    pub mounted_count: usize,
    pub degraded_mounts: usize,
}

pub fn compute_storage_strip_summary(peers: &[PeerLinkView]) -> StorageStripSummary {
    let mut summary = StorageStripSummary::default();
    for peer in peers {
        summary.total_exports += peer.exports.len();
        summary.total_mounts += peer.mounts.len();
        for mount in &peer.mounts {
            if classify_mount_health(&mount.state, &peer.state).is_healthy() {
                summary.mounted_count += 1;
            } else {
                summary.degraded_mounts += 1;
            }
        }
    }
    summary
}

#[component]
pub fn PeerErrorAlert(
    #[prop(into)] error: Signal<Option<PeerApiError>>,
    #[prop(optional)] on_dismiss: Option<Callback<()>>,
) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || error.get().is_some()>
            {move || {
                error.get().map(|err| {
                    let locale = crate::tabs::l10n::locale(context);
                    let content = err.banner_content(&locale);
                    let action_row = content.next_step_label.zip(content.action);
                    view! {
                        <div
                            role="alert"
                            class="af-v2-callout af-cluster-error-callout"
                            data-tone="bad"
                        >
                            <Icon name=IconName::TriangleAlert />
                            <div class="min-w-0">
                                <p class="af-v2-callout-title break-words">{content.message}</p>
                                {action_row.map(|(label, next_step)| {
                                    view! {
                                        <p class="af-v2-callout-body break-words">
                                            <span class="af-cluster-error-next">{label}</span>
                                            ": "
                                            {next_step}
                                        </p>
                                    }
                                })}
                                {content.metadata.map(|context_line| {
                                    view! {
                                        <p class="af-v2-mono af-cluster-error-meta break-all">
                                            {context_line}
                                        </p>
                                    }
                                })}
                                {content.request_id_line.map(|rid_line| {
                                    view! {
                                        <p
                                            data-testid="peer-error-request-id"
                                            class="af-v2-mono af-cluster-error-meta break-all"
                                        >
                                            {rid_line}
                                        </p>
                                    }
                                })}
                            </div>
                            {on_dismiss.map(|dismiss| {
                                view! {
                                    <div class="af-v2-callout-actions">
                                        <button
                                            type="button"
                                            class="af-v2-icon-btn af-v2-icon-btn--sm"
                                            aria-label=move || tt(context, "Cluster.dismissError")
                                            on:click=move |_| dismiss.run(())
                                        >
                                            <Icon name=IconName::X />
                                        </button>
                                    </div>
                                }
                            })}
                        </div>
                    }
                })
            }}
        </Show>
    }
}

#[component]
pub fn ClusterTab() -> impl IntoView {
    let context = app();
    view! {
        <Show
            when=move || context.is_admin()
            fallback=move || {
                view! {
                    <section class="af-page af-cluster" data-ui="v2">
                        <div class="af-v2-panel af-v2-empty">
                            <EmptyState title="Common.adminRequired" />
                        </div>
                    </section>
                }
            }
        >
            <ClusterAdminContent />
        </Show>
    }
}

#[component]
fn ClusterAdminContent() -> impl IntoView {
    let context = app();
    let snapshot = RwSignal::new(None::<PeersSnapshot>);
    let loading = RwSignal::new(true);
    let load_error = RwSignal::new(None::<PeerApiError>);
    let revision = RwSignal::new(0u64);
    let generation = RwSignal::new(0u64);
    let reads = owned_resource_reads();
    let last_epoch = StoredValue::new(context.session_epoch.get_untracked());

    let allow_modal_open = RwSignal::new(false);
    let pair_modal_open = RwSignal::new(false);
    let opened_window = RwSignal::new(None::<OpenPairingWindowResponse>);
    let initiated_pairing = RwSignal::new(None::<StartPairingResponse>);
    let now_secs = RwSignal::new(current_unix_secs());
    let transcode_summary = RwSignal::new(None::<TranscodeStripSummary>);

    let url_subtab = take_url_subtab();
    let initial_tab = context
        .take_pending_subtab(TabId::Cluster)
        .or(url_subtab)
        .as_deref()
        .and_then(resolve_cluster_pending_subtab)
        .unwrap_or(CLUSTER_TAB_PEERS);
    let active_tab = RwSignal::new(initial_tab.to_string());

    Effect::new(move |_| {
        context.pending_subtab.track();
        if let Some(raw) = context.take_pending_subtab(TabId::Cluster) {
            if let Some(tab_id) = resolve_cluster_pending_subtab(&raw) {
                active_tab.set(tab_id.to_string());
            }
        }
    });

    let trigger_refresh = Callback::new(move |()| {
        revision.update(|rev| *rev += 1);
    });

    Effect::new(move |_| {
        let epoch = context.session_epoch.get();
        if last_epoch.get_value() != epoch {
            snapshot.set(None);
            load_error.set(None);
            allow_modal_open.set(false);
            pair_modal_open.set(false);
            opened_window.set(None);
            initiated_pairing.set(None);
            transcode_summary.set(None);
            last_epoch.set_value(epoch);
        }
        let requested_revision = revision.get();
        if !context.is_admin() {
            reads.with_value(ResourceReads::cancel);
            loading.set(false);
            return;
        }
        generation.update(|ticket| *ticket += 1);
        let ticket = generation.get_untracked();
        loading.set(true);
        let Some(job) = reads.try_update_value(ResourceReads::next) else {
            return;
        };
        spawn_local(async move {
            let work = async move {
                if generation.try_get_untracked() != Some(ticket)
                    || revision.try_get_untracked() != Some(requested_revision)
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                {
                    return None;
                }
                Some(peer_api_request::<PeersSnapshot>(PEERS_LIST_PATH, "GET", None).await)
            };
            let Some(Some(result)) = run_resource_read(job, work).await else {
                return;
            };
            if generation.try_get_untracked() != Some(ticket)
                || revision.try_get_untracked() != Some(requested_revision)
                || context.session_epoch.try_get_untracked() != Some(epoch)
            {
                return;
            }
            match result {
                Ok(data) => {
                    let now = current_unix_secs();
                    now_secs.set(now);
                    if let Some(current_window) = opened_window.get_untracked() {
                        match reconcile_opened_window(&current_window, &data, now) {
                            ReconcileWindow::Keep => {}
                            ReconcileWindow::ConsumedByAttempt => {
                                opened_window.set(None);
                                allow_modal_open.set(false);
                            }
                            ReconcileWindow::Clear => {
                                opened_window.set(None);
                            }
                        }
                    }
                    if let Some(current_initiated) = initiated_pairing.get_untracked() {
                        match reconcile_initiated_pairing(&current_initiated, &data) {
                            ReconcileInitiated::Keep => {}
                            ReconcileInitiated::Activated { peer_name } => {
                                initiated_pairing.set(None);
                                context.toast_with(
                                    "Cluster.pairingCompletedToast",
                                    &[("peer", &peer_name)],
                                    false,
                                );
                            }
                            ReconcileInitiated::Clear => {
                                initiated_pairing.set(None);
                            }
                        }
                    }
                    context.apply_peers_snapshot(data.clone());
                    snapshot.set(Some(data));
                    load_error.set(None);
                }
                Err(error) => {
                    load_error.set(Some(error));
                }
            }
            loading.set(false);
        });
    });

    let poll_timer = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        10_000,
        move || {
            if !loading.get_untracked() && context.is_admin() {
                revision.update(|rev| *rev += 1);
            }
        },
    )));
    let countdown_timer = StoredValue::new_local(Some(gloo_timers::callback::Interval::new(
        1_000,
        move || {
            let has_countdown = opened_window.with_untracked(Option::is_some)
                || initiated_pairing.with_untracked(Option::is_some)
                || snapshot.with_untracked(|snap| {
                    snap.as_ref().is_some_and(|data| {
                        !data.pairing_windows.is_empty()
                            || !data.pairing_attempts.is_empty()
                            || data
                                .peers
                                .iter()
                                .any(|peer| peer.pending_expires_at.is_some())
                    })
                });
            if has_countdown {
                now_secs.set(current_unix_secs());
            }
        },
    )));
    on_cleanup(move || {
        poll_timer.set_value(None);
        countdown_timer.set_value(None);
    });

    let detected_endpoints = Memo::new(move |_| {
        snapshot
            .get()
            .map(|data| data.detected_endpoints)
            .unwrap_or_default()
    });
    let active_windows = Memo::new(move |_| {
        snapshot
            .get()
            .map(|data| data.pairing_windows)
            .unwrap_or_default()
    });
    let pending_attempts = Memo::new(move |_| {
        snapshot
            .get()
            .map(|data| data.pairing_attempts)
            .unwrap_or_default()
    });
    let peers_list = Memo::new(move |_| snapshot.get().map(|data| data.peers).unwrap_or_default());
    let rtt_warn_ms_loaded =
        Memo::new(move |_| snapshot.with(|snap| cluster_rtt_tile_loaded_threshold(snap.as_ref())));
    let rtt_warn_ms = Memo::new(move |_| rtt_warn_ms_loaded.get().unwrap_or(25.0));

    let peer_counts = Memo::new(move |_| peers_list.with(|list| compute_peer_strip_counts(list)));
    let rtt_summary = Memo::new(move |_| peers_list.with(|list| compute_median_rtt(list)));
    let pairing_summary = Memo::new(move |_| {
        let now = now_secs.get();
        snapshot.with(|snap| {
            let Some(data) = snap.as_ref() else {
                return PairingStripSummary::default();
            };
            initiated_pairing.with(|init| {
                opened_window.with(|open| {
                    compute_pairing_strip_summary(data, init.as_ref(), open.as_ref(), now)
                })
            })
        })
    });
    let storage_summary =
        Memo::new(move |_| peers_list.with(|list| compute_storage_strip_summary(list)));

    let open_pair_modal = Callback::new(move |()| {
        pair_modal_open.set(true);
    });

    let cluster_tabs = Memo::new(move |_| {
        vec![
            (
                CLUSTER_TAB_PEERS.to_string(),
                "Cluster.tabPeers".to_string(),
            ),
            (
                CLUSTER_TAB_TRANSCODE.to_string(),
                "Cluster.tabTranscoding".to_string(),
            ),
        ]
    });
    let cluster_tab_counts = Signal::derive(move || {
        let mut counts = Vec::new();
        if let Some(badge) =
            cluster_peers_tab_badge(peer_counts.get().total, pairing_summary.get().pending_count)
        {
            counts.push((CLUSTER_TAB_PEERS.to_string(), badge));
        }
        counts
    });

    view! {
        <section class="af-page af-cluster" data-ui="v2">
            <header class="af-v2-page-head">
                // Title, lede, actions are direct children so the head grid can give the
                // lede the full width below the title and actions.
                <h2 class="af-v2-page-title">
                    {move || tt(context, "Tabs.clusterHeading")}
                </h2>
                <div class="af-v2-lede af-v2-inline-list tabular-nums">
                    {move || {
                        let mut segments = match snapshot.get() {
                            None => vec![tt(context, "Common.loading")],
                            Some(ref data) if is_unlinked_empty_state(data) => {
                                split_lede_segments(&tt(context, "Cluster.standaloneSummary"))
                            }
                            Some(ref data) => {
                                let total = data.peers.len().to_string();
                                let healthy = data
                                    .peers
                                    .iter()
                                    .filter(|peer| peer.state == "active")
                                    .count()
                                    .to_string();
                                let protocol = data.peer_protocol.to_string();
                                split_lede_segments(&tt_with(
                                    context,
                                    "Cluster.peersSummary",
                                    &[
                                        ("total", &total),
                                        ("healthy", &healthy),
                                        ("protocol", &protocol),
                                    ],
                                ))
                            }
                        };
                        let tunnel_ip = snapshot.with(|snap| {
                            snap.as_ref()
                                .and_then(|d| d.identity.as_ref())
                                .map(|id| id.tunnel_ip.clone())
                        });
                        if let Some(tunnel) = snapshot.with(|snap| {
                            snap.as_ref().and_then(|d| d.identity.as_ref()).map(|id| {
                                tt_with(
                                    context,
                                    "Cluster.tunnelLede",
                                    &[
                                        ("ip", &id.tunnel_ip),
                                        ("port", &id.wg_port.to_string()),
                                    ],
                                )
                            })
                        }) {
                            segments.extend(split_lede_segments(&tunnel));
                        }
                        segments
                            .into_iter()
                            .map(|seg| match tunnel_ip.as_deref().and_then(|ip| split_around(&seg, ip)) {
                                Some((before, ip, after)) => view! {
                                    <span>{before}<span class="af-v2-mono">{ip}</span>{after}</span>
                                }
                                .into_any(),
                                None => view! { <span>{seg}</span> }.into_any(),
                            })
                            .collect_view()
                    }}
                </div>
                <div class="af-v2-page-actions">
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        data-variant="ghost"
                        disabled=move || loading.get()
                        aria-label=move || tt(context, "Cluster.refreshPeers")
                        on:click=move |_| trigger_refresh.run(())
                    >
                        <Icon name=IconName::RefreshCw />
                        <span>{move || tt(context, "Common.refresh")}</span>
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn af-v2-btn--sm"
                        on:click=move |_| allow_modal_open.set(true)
                    >
                        {move || tt(context, "Cluster.allowServerAction")}
                    </button>
                    <button
                        type="button"
                        class="af-v2-btn-primary af-v2-btn-primary--sm"
                        on:click=move |_| pair_modal_open.set(true)
                    >
                        <Icon name=IconName::Link />
                        <span>{move || tt(context, "Cluster.pairServerAction")}</span>
                    </button>
                </div>
            </header>

            // Every Cluster endpoint (`/api/v1/admin/peers/*`) stays local even while a peer
            // is selected, so name the selected peer and say plainly that nothing below is
            // its data (issue #12).
            <Show when=move || context.is_remote()>
                <div
                    role="note"
                    data-testid="cluster-local-scope-note"
                    class="af-v2-callout"
                    data-tone="warn"
                >
                    <Icon name=IconName::TriangleAlert />
                    <div class="min-w-0">
                        <p class="af-v2-callout-title">
                            {move || tt(context, "Cluster.localScopeTitle")}
                        </p>
                        <p class="af-v2-callout-body break-words">
                            {move || {
                                let server = context.active_server_name().unwrap_or_default();
                                tt_with(
                                    context,
                                    "PeerSwitch.clusterLocalNote",
                                    &[("server", &server)],
                                )
                            }}
                        </p>
                    </div>
                    <div class="af-v2-callout-actions">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--xs"
                            data-tone="warn"
                            data-testid="cluster-exit-to-local"
                            on:click=move |_| context.exit_to_local_server()
                        >
                            {move || tt(context, "PeerSwitch.exitToThisServer")}
                        </button>
                    </div>
                </div>
            </Show>

            <Show when=move || loading.get() && snapshot.with(Option::is_none)>
                <p role="status" class="af-cluster-loading">
                    {move || tt(context, "Common.loading")}
                </p>
            </Show>

            <Show when=move || load_error.get().is_some()>
                <div class="af-cluster-load-error">
                    <PeerErrorAlert error=load_error />
                    <div class="af-actions">
                        <button
                            type="button"
                            class="af-v2-btn af-v2-btn--sm"
                            on:click=move |_| trigger_refresh.run(())
                        >
                            {move || tt(context, "Common.retry")}
                        </button>
                    </div>
                </div>
            </Show>

            <section
                role="region"
                aria-label=move || tt(context, "Cluster.summaryRegionLabel")
                class="af-v2-strip"
            >
                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-peers"
                    aria-current=move || (active_tab.get() == CLUSTER_TAB_PEERS).then_some("true")
                    on:click=move |_| active_tab.set(CLUSTER_TAB_PEERS.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::LayersRounded />
                        <span>{move || tt(context, "Cluster.tabPeers")}</span>
                    </span>
                    {move || {
                        let Some(data) = snapshot.get() else {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        };
                        let counts = peer_counts.get();
                        let dot_tone = if counts.total == 0 {
                            "idle"
                        } else if counts.healthy == counts.total {
                            "ok"
                        } else if counts.healthy == 0 {
                            "bad"
                        } else {
                            "warn"
                        };
                        let mut dir_parts = Vec::new();
                        if counts.two_way > 0 {
                            dir_parts.push(tt_with(
                                context,
                                "Cluster.stripPeersTwoWay",
                                &[("n", &counts.two_way.to_string())],
                            ));
                        }
                        if counts.outbound_only > 0 {
                            dir_parts.push(tt_with(
                                context,
                                "Cluster.stripPeersOutbound",
                                &[("n", &counts.outbound_only.to_string())],
                            ));
                        }
                        if counts.inbound_only > 0 {
                            dir_parts.push(tt_with(
                                context,
                                "Cluster.stripPeersInbound",
                                &[("n", &counts.inbound_only.to_string())],
                            ));
                        }
                        let meta = if !dir_parts.is_empty() {
                            dir_parts.join(" · ")
                        } else if counts.total == 0 {
                            tt(context, "Cluster.stripPeersNoLinks")
                        } else {
                            tt_with(
                                context,
                                "Cluster.protocolOnly",
                                &[("protocol", &data.peer_protocol.to_string())],
                            )
                        };
                        if counts.total == 0 {
                            view! {
                                <span class="af-v2-tile-value">
                                    <span class="af-v2-dot" data-tone=dot_tone aria-hidden="true"></span>
                                    <span>{tt(context, "Cluster.stripPeersStandalone")}</span>
                                </span>
                                <span class="af-v2-tile-meta">{meta}</span>
                            }
                            .into_any()
                        } else {
                            let unit = tt_with(
                                context,
                                "Cluster.stripPeersUnit",
                                &[("total", &counts.total.to_string())],
                            );
                            view! {
                                <span class="af-v2-tile-value tabular-nums">
                                    <span class="af-v2-dot" data-tone=dot_tone aria-hidden="true"></span>
                                    <span>{counts.healthy}</span>
                                    <span class="af-v2-tile-unit">{unit}</span>
                                </span>
                                <span class="af-v2-tile-meta">{meta}</span>
                            }
                            .into_any()
                        }
                    }}
                </button>

                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-rtt"
                    on:click=move |_| active_tab.set(CLUSTER_TAB_PEERS.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::Activity />
                        <span>{move || tt(context, "Cluster.stripRttLabel")}</span>
                    </span>
                    {move || {
                        let Some(threshold_ms) = rtt_warn_ms_loaded.get() else {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        };
                        let summary = rtt_summary.get();
                        let threshold = format!("{threshold_ms:.0}");
                        let value = summary
                            .median_ms
                            .map(|ms| format!("{ms:.1} ms"))
                            .unwrap_or_else(|| fmt_or_dash(""));
                        if summary.any_high_latency {
                            let note = tt_with(
                                context,
                                "Cluster.stripRttHighCount",
                                &[
                                    ("n", &summary.high_latency_count.to_string()),
                                    ("threshold", &threshold),
                                ],
                            );
                            view! {
                                <span class="af-v2-tile-value tabular-nums">{value}</span>
                                <span class="af-v2-tile-note" data-tone="warn">
                                    <Icon name=IconName::TriangleAlert />
                                    <span>{note}</span>
                                </span>
                            }
                            .into_any()
                        } else {
                            let meta = tt_with(
                                context,
                                "Cluster.stripRttMedianLimit",
                                &[("threshold", &threshold)],
                            );
                            view! {
                                <span class="af-v2-tile-value tabular-nums">{value}</span>
                                <span class="af-v2-tile-meta">{meta}</span>
                            }
                            .into_any()
                        }
                    }}
                </button>

                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-pairing"
                    on:click=move |_| active_tab.set(CLUSTER_TAB_PEERS.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::Link />
                        <span>{move || tt(context, "Cluster.stripPairingLabel")}</span>
                    </span>
                    {move || {
                        if snapshot.with(Option::is_none) {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        }
                        let summary = pairing_summary.get();
                        let value = if summary.pending_count > 0 {
                            tt_with(
                                context,
                                "Cluster.stripPairingPending",
                                &[("n", &summary.pending_count.to_string())],
                            )
                        } else if summary.open_windows > 0 {
                            tt_with(
                                context,
                                "Cluster.stripPairingOpen",
                                &[("n", &summary.open_windows.to_string())],
                            )
                        } else {
                            tt(context, "Idle")
                        };
                        match summary.soonest_expires_at {
                            Some(exp) => {
                                let now = now_secs.get();
                                let (note_tone, note_text) = match format_countdown_short(exp, now) {
                                    Some(time) => (
                                        "warn",
                                        tt_with(
                                            context,
                                            "Cluster.stripPairingExpires",
                                            &[("time", &time)],
                                        ),
                                    ),
                                    None => ("bad", tt(context, "Cluster.expired")),
                                };
                                view! {
                                    <span class="af-v2-tile-value tabular-nums">{value}</span>
                                    <span
                                        class="af-v2-tile-note tabular-nums"
                                        data-tone=note_tone
                                        aria-live="off"
                                    >
                                        <Icon name=IconName::Clock />
                                        <span>{note_text}</span>
                                    </span>
                                }
                                .into_any()
                            }
                            None => view! {
                                <span class="af-v2-tile-value">{value}</span>
                                <span class="af-v2-tile-meta">
                                    {tt(context, "Cluster.stripPairingIdleMeta")}
                                </span>
                            }
                            .into_any(),
                        }
                    }}
                </button>

                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-storage"
                    on:click=move |_| active_tab.set(CLUSTER_TAB_PEERS.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::HardDrive />
                        <span>{move || tt(context, "Cluster.stripStorageLabel")}</span>
                    </span>
                    {move || {
                        if snapshot.with(Option::is_none) {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        }
                        let locale = crate::tabs::l10n::locale(context);
                        let summary = storage_summary.get();
                        let exports_label =
                            format_storage_export_count(&locale, summary.total_exports);
                        if summary.total_mounts == 0 && summary.total_exports == 0 {
                            view! {
                                <span class="af-v2-tile-value">{tt(context, "None")}</span>
                                <span class="af-v2-tile-meta">
                                    {tt(context, "Cluster.stripStorageEmptyMeta")}
                                </span>
                            }
                            .into_any()
                        } else if summary.total_mounts > 0 {
                            let value = format_storage_mount_count(&locale, summary.total_mounts);
                            if summary.degraded_mounts > 0 {
                                let note = tt_with(
                                    context,
                                    "Cluster.stripStorageDegraded",
                                    &[
                                        ("exports", &exports_label),
                                        ("n", &summary.degraded_mounts.to_string()),
                                    ],
                                );
                                view! {
                                    <span class="af-v2-tile-value tabular-nums">{value}</span>
                                    <span class="af-v2-tile-note" data-tone="warn">
                                        <Icon name=IconName::TriangleAlert />
                                        <span>{note}</span>
                                    </span>
                                }
                                .into_any()
                            } else {
                                let meta = tt_with(
                                    context,
                                    "Cluster.stripStorageAllMounted",
                                    &[("exports", &exports_label)],
                                );
                                view! {
                                    <span class="af-v2-tile-value tabular-nums">{value}</span>
                                    <span class="af-v2-tile-meta">{meta}</span>
                                }
                                .into_any()
                            }
                        } else {
                            let meta = tt_with(
                                context,
                                "Cluster.stripStorageNoMounts",
                                &[("exports", &exports_label)],
                            );
                            view! {
                                <span class="af-v2-tile-value tabular-nums">{exports_label}</span>
                                <span class="af-v2-tile-meta">{meta}</span>
                            }
                            .into_any()
                        }
                    }}
                </button>

                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-transcode"
                    aria-current=move || (active_tab.get() == CLUSTER_TAB_TRANSCODE).then_some("true")
                    on:click=move |_| active_tab.set(CLUSTER_TAB_TRANSCODE.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::Cpu />
                        <span>{move || tt(context, "Cluster.tabTranscoding")}</span>
                    </span>
                    {move || {
                        if context.is_remote() {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                <span class="af-v2-tile-meta">
                                    {tt(context, "Cluster.stripThisServerOnly")}
                                </span>
                            }
                            .into_any();
                        }
                        let Some(summary) = transcode_summary.get() else {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        };
                        let (dot_tone, state_label, meta) =
                            if summary.dispatch_enabled && summary.dispatcher_active {
                                (
                                    "ok",
                                    tt(context, "Cluster.stripTranscodeDispatching"),
                                    tt(context, summary.policy_key),
                                )
                            } else if summary.dispatch_enabled {
                                (
                                    "warn",
                                    tt(context, "Cluster.transcodeStatusDispatcherInactive"),
                                    tt(context, summary.policy_key),
                                )
                            } else {
                                (
                                    "idle",
                                    tt(context, "Disabled"),
                                    tt(context, "Cluster.stripTranscodeLocalOnly"),
                                )
                            };
                        view! {
                            <span class="af-v2-tile-value">
                                <span class="af-v2-dot" data-tone=dot_tone aria-hidden="true"></span>
                                <span>{state_label}</span>
                            </span>
                            <span class="af-v2-tile-meta">{meta}</span>
                        }
                        .into_any()
                    }}
                </button>

                <button
                    type="button"
                    class="af-v2-tile"
                    data-testid="cluster-summary-jobs"
                    on:click=move |_| active_tab.set(CLUSTER_TAB_TRANSCODE.to_string())
                >
                    <span class="af-v2-tile-label">
                        <Icon name=IconName::Play />
                        <span>{move || tt(context, "Cluster.stripActiveJobsLabel")}</span>
                    </span>
                    {move || {
                        if context.is_remote() {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                                <span class="af-v2-tile-meta">
                                    {tt(context, "Cluster.stripThisServerOnly")}
                                </span>
                            }
                            .into_any();
                        }
                        let Some(summary) = transcode_summary.get() else {
                            return view! {
                                <span class="af-v2-tile-value">{fmt_or_dash("")}</span>
                            }
                            .into_any();
                        };
                        let unit = tt_with(
                            context,
                            "Cluster.stripJobsSlotsUnit",
                            &[("slots", &summary.job_slots.to_string())],
                        );
                        let meta = if summary.total_workers == 0 {
                            tt(context, "Cluster.stripNoWorkers")
                        } else if summary.eligible_workers == 1 {
                            tt(context, "Cluster.stripWorkersEligibleOne")
                        } else {
                            tt_with(
                                context,
                                "Cluster.stripWorkersEligible",
                                &[("n", &summary.eligible_workers.to_string())],
                            )
                        };
                        view! {
                            <span class="af-v2-tile-value tabular-nums">
                                <span>{summary.active_jobs}</span>
                                <span class="af-v2-tile-unit">{unit}</span>
                            </span>
                            <span class="af-v2-tile-meta">{meta}</span>
                        }
                        .into_any()
                    }}
                </button>
            </section>

            <TabsBar
                id_prefix="cluster"
                active=active_tab
                v2=true
                aria_label=Signal::derive(|| "Cluster.tabListLabel".to_string())
                tabs=cluster_tabs
                tab_counts=cluster_tab_counts
            />

            <div
                role="tabpanel"
                id="cluster-tabpanel-peers"
                aria-labelledby="cluster-tab-peers"
                tabindex="0"
                hidden=move || active_tab.get() != CLUSTER_TAB_PEERS
                class="af-cluster-tabpanel min-w-0 max-w-full"
            >
                <InitiatedPairingCard
                    initiated=initiated_pairing
                    now_secs=now_secs
                    on_refresh=trigger_refresh
                />

                <PendingAttemptsPanel
                    attempts=pending_attempts.into()
                    now_secs=now_secs
                    on_refresh=trigger_refresh
                />

                <ActivePairingWindowsCard
                    windows=active_windows.into()
                    now_secs=now_secs
                    opened_window=opened_window
                    on_refresh=trigger_refresh
                />

                <PeerListSection
                    peers=peers_list.into()
                    rtt_warn_ms=rtt_warn_ms.into()
                    now_secs=now_secs
                    loaded=Signal::derive(move || snapshot.with(Option::is_some))
                    on_refresh=trigger_refresh
                    on_pair=open_pair_modal
                />
            </div>

            // Keep both panels mounted and toggle `hidden` so TranscodeSection keeps loading and
            // publishing `strip_summary` while the Peers tab is active.
            // Transcode dispatch policy, worker service, and silicon probes are this server's
            // state; never render them under a selected peer's name (issue #12).
            <div
                role="tabpanel"
                id="cluster-tabpanel-transcode"
                aria-labelledby="cluster-tab-transcode"
                tabindex="0"
                hidden=move || active_tab.get() != CLUSTER_TAB_TRANSCODE
                class="af-cluster-tabpanel min-w-0 max-w-full"
            >
                <Show
                    when=move || !context.is_remote()
                    fallback=move || view! { <RemoteTranscodeLocalOnly /> }
                >
                    <TranscodeSection
                        peers=peers_list.into()
                        parent_revision=revision
                        on_refresh_peers=trigger_refresh
                        strip_summary=transcode_summary
                        hide_refresh=true
                    />
                </Show>
            </div>

            <OpenPairingWindowModal
                open=allow_modal_open
                detected_endpoints=detected_endpoints.into()
                opened_window=opened_window
                now_secs=now_secs
                on_refresh=trigger_refresh
            />

            <StartPairingModal
                open=pair_modal_open
                detected_endpoints=detected_endpoints.into()
                initiated_pairing=initiated_pairing
                on_refresh=trigger_refresh
            />
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TabId;
    use af_web_core::api::{api_url, set_active_server, should_attach_csrf};
    use serde_json::json;

    #[test]
    fn cluster_tab_preserves_tab_id_query_key_and_admin_guard() {
        assert_eq!(TabId::Cluster.key(), "cluster");
        assert_eq!(TabId::from_key("cluster"), TabId::Cluster);
        assert!(TabId::Cluster.is_admin_only());
    }

    #[test]
    fn peer_management_routes_stay_local_same_origin_and_attach_csrf_on_mutations() {
        set_active_server(Some("media-2".into()));

        let list = PEERS_LIST_PATH.to_string();
        let open_window = PAIRING_WINDOW_PATH.to_string();
        let close_window = pairing_window_close_path("win-1/with space");
        let start_pair = PAIR_START_PATH.to_string();
        let confirm_attempt = pairing_confirm_path("att-123");
        let cancel_attempt = pairing_cancel_path("att-123");
        let update_endpoint = peer_endpoint_path("link-42");
        let revoke_link = peer_revoke_path("link-42");
        let peer_grant = peer_grant_path("link-42");
        let peer_grant_encoded = peer_grant_path("link 42/a");
        let peer_grant_offer = peer_grant_offer_path("link-42");
        let peer_exports = peer_exports_path("link-42");
        let peer_exports_encoded = peer_exports_path("link 42/a");
        let peer_mounts = peer_mounts_path("link-42");
        let peer_mounts_encoded = peer_mounts_path("link 42/a");
        let fs_browse = local_fs_browse_path("/srv/media/movies");
        let peer_transcode = PEER_TRANSCODE_PATH.to_string();
        let pkg_update_local = peer_package_update_path(None);
        let pkg_update_peer = peer_package_update_path(Some("link-42"));
        let pkg_update_peer_encoded = peer_package_update_path(Some("link 42/a"));

        assert_eq!(list, "/api/v1/admin/peers");
        assert_eq!(open_window, "/api/v1/admin/peers/pairing-window");
        assert_eq!(
            close_window,
            "/api/v1/admin/peers/pairing-window/win-1%2Fwith%20space"
        );
        assert_eq!(start_pair, "/api/v1/admin/peers/pair");
        assert_eq!(
            confirm_attempt,
            "/api/v1/admin/peers/pairing/att-123/confirm"
        );
        assert_eq!(cancel_attempt, "/api/v1/admin/peers/pairing/att-123");
        assert_eq!(update_endpoint, "/api/v1/admin/peers/link-42/endpoint");
        assert_eq!(revoke_link, "/api/v1/admin/peers/link-42");
        assert_eq!(peer_grant, "/api/v1/admin/peers/link-42/grant");
        assert_eq!(
            peer_grant_encoded,
            "/api/v1/admin/peers/link%2042%2Fa/grant"
        );
        assert_eq!(peer_grant_offer, "/api/v1/admin/peers/link-42/grant-offer");
        assert_eq!(peer_exports, "/api/v1/admin/peers/link-42/exports");
        assert_eq!(
            peer_exports_encoded,
            "/api/v1/admin/peers/link%2042%2Fa/exports"
        );
        assert_eq!(peer_mounts, "/api/v1/admin/peers/link-42/mounts");
        assert_eq!(
            peer_mounts_encoded,
            "/api/v1/admin/peers/link%2042%2Fa/mounts"
        );
        assert_eq!(fs_browse, "/api/v1/auth/fs?path=%2Fsrv%2Fmedia%2Fmovies");
        assert_eq!(peer_transcode, "/api/v1/admin/peers/transcode");
        assert_eq!(pkg_update_local, "/api/v1/admin/packages/jellyfin/update");
        assert_eq!(
            pkg_update_peer,
            "/api/v1/peers/link-42/admin/packages/jellyfin/update"
        );
        assert_eq!(
            pkg_update_peer_encoded,
            "/api/v1/peers/link%2042%2Fa/admin/packages/jellyfin/update"
        );

        // Even while a remote peer server is active, all peer-clustering management controls
        // and explicit peer-prefixed package alignment paths MUST keep their exact target.
        for route in [
            &list,
            &open_window,
            &close_window,
            &start_pair,
            &confirm_attempt,
            &cancel_attempt,
            &update_endpoint,
            &revoke_link,
            &peer_grant,
            &peer_grant_offer,
            &peer_exports,
            &peer_mounts,
            &peer_transcode,
            &pkg_update_peer,
            &pkg_update_peer_encoded,
        ] {
            assert_eq!(
                api_url(route),
                *route,
                "route drifted off expected target: {route}"
            );
        }
        // Local package alignment validates strictly on local origin without peer prefixing.
        assert_eq!(
            api_url_for_server(None, &pkg_update_local),
            pkg_update_local
        );

        // Read does not attach CSRF; all state-changing admin peer and package align routes do.
        assert!(!should_attach_csrf("GET", &list, None));
        assert!(!should_attach_csrf("GET", &peer_grant, None));
        assert!(!should_attach_csrf("GET", &peer_exports, None));
        assert!(!should_attach_csrf("GET", &peer_mounts, None));
        assert!(!should_attach_csrf("GET", &peer_transcode, None));
        assert!(should_attach_csrf("POST", &open_window, None));
        assert!(should_attach_csrf("DELETE", &open_window, None));
        assert!(should_attach_csrf("DELETE", &close_window, None));
        assert!(should_attach_csrf("POST", &start_pair, None));
        assert!(should_attach_csrf("POST", &confirm_attempt, None));
        assert!(should_attach_csrf("DELETE", &cancel_attempt, None));
        assert!(should_attach_csrf("PUT", &update_endpoint, None));
        assert!(should_attach_csrf("DELETE", &revoke_link, None));
        assert!(should_attach_csrf("PUT", &peer_grant, None));
        assert!(should_attach_csrf("DELETE", &peer_grant, None));
        assert!(should_attach_csrf("POST", &peer_grant_offer, None));
        assert!(should_attach_csrf("POST", &peer_exports, None));
        assert!(should_attach_csrf("DELETE", &peer_exports, None));
        assert!(should_attach_csrf("POST", &peer_mounts, None));
        assert!(should_attach_csrf("DELETE", &peer_mounts, None));
        assert!(should_attach_csrf("PUT", &peer_transcode, None));
        assert!(should_attach_csrf("POST", &pkg_update_local, None));
        assert!(should_attach_csrf("POST", &pkg_update_peer, None));
        assert!(should_attach_csrf("POST", &pkg_update_peer_encoded, None));

        // 204 No Content empty responses parse cleanly as Value::Null for DELETE mutations.
        assert_eq!(
            parse_peer_api_response::<Value>(204, true, "").unwrap(),
            Value::Null
        );

        set_active_server(None);
    }

    #[test]
    fn typed_peer_error_envelopes_preserve_code_server_step_message_and_action() {
        let codes = [
            (410, "CODE_EXPIRED", "media-2", "public_pairing_request", "Pairing window expired", "Open a new pairing window and start pairing again"),
            (409, "CODE_USED", "media-2", "public_pairing_request", "Pairing code was already consumed", "Open a fresh pairing window to generate a new single-use pairing string"),
            (410, "WINDOW_CLOSED", "media-2", "public_pairing_request", "No open pairing window is available", "Open a pairing window on the target server before pasting the pairing string"),
            (409, "KEY_MISMATCH", "seedbox-1", "start_pairing", "Peer key mismatch", "Verify the peer WireGuard identity, remove any conflicting peer entry, and re-pair"),
            (409, "TUNNEL_IP_CONFLICT", "seedbox-1", "start_pairing", "Tunnel IP conflict", "Verify AF_PEER_TUNNEL_CIDR addresses do not overlap and retry pairing"),
            (502, "ENDPOINT_UNREACHABLE", "media-2", "start_pairing", "Target server unreachable", "Confirm the server URL, TLS certificate, and firewall reachability, then retry"),
            (504, "HANDSHAKE_TIMEOUT", "media-2", "confirm_pairing", "Tunnel hello timed out", "Confirm UDP port 51821 and the selected endpoint are reachable between both servers, then retry confirmation"),
            (422, "VERSION_INCOMPATIBLE", "media-2", "start_pairing", "Protocol mismatch", "Update both AetherFlow servers to a compatible peer protocol version and retry"),
            (400, "CLOCK_SKEW", "media-2", "public_pairing_request", "System clocks differ by 420s", "Synchronize system clocks with NTP on both servers and retry pairing"),
            (403, "LINK_REVOKED", "media-2", "update_peer_endpoint", "Cannot update endpoint for revoked link", "Remove the revoked link and re-pair the servers if access is still needed"),
        ];

        for (status, code, server, step, message, action) in codes {
            let body = json!({
                "code": code,
                "server": server,
                "step": step,
                "message": message,
                "action": action,
            })
            .to_string();

            let err = parse_peer_api_response::<Value>(status, false, &body).unwrap_err();
            assert_eq!(err.status(), status);
            assert_eq!(err.code(), Some(code));
            assert_eq!(err.server(), Some(server));
            assert_eq!(err.step(), Some(step));
            assert_eq!(err.message(), message);
            assert_eq!(err.action(), Some(action));
            let ctx = err.context_summary("en").unwrap();
            assert!(ctx.contains(server));
            assert!(ctx.contains(step));
            assert!(ctx.contains(code));
        }

        // Non-typed fallback JSON and empty body degrade safely without losing status.
        let generic = parse_peer_api_response::<Value>(500, false, r#"{"error":"Runner offline"}"#)
            .unwrap_err();
        assert_eq!(generic.message(), "Runner offline");
        assert!(generic.action().is_none());

        let empty = parse_peer_api_response::<Value>(502, false, "").unwrap_err();
        assert_eq!(empty.message(), "Request failed (HTTP 502)");
        assert_eq!(empty.request_id(), None);
    }

    #[test]
    fn peer_error_extracts_request_id_from_body_and_falls_back_to_header() {
        // 1. Body request_id alone.
        let body_only = json!({
            "code": "PEER_INTERNAL_ERROR",
            "server": "media-2",
            "step": "confirm_pairing",
            "message": "Runner call failed",
            "action": "Inspect logs and retry",
            "request_id": "  req-body-123  "
        })
        .to_string();
        let err = parse_peer_api_response_with_request_id::<Value>(500, false, &body_only, None)
            .unwrap_err();
        assert_eq!(err.request_id(), Some("req-body-123"));
        assert_eq!(
            err.request_id_summary("en").as_deref(),
            Some("Request ID: req-body-123")
        );
        let ctx = err.context_summary("en").unwrap();
        assert!(ctx.contains("media-2"));
        assert!(ctx.contains("confirm_pairing"));
        assert!(ctx.contains("PEER_INTERNAL_ERROR"));
        assert!(ctx.contains("Request ID: req-body-123"));

        // 2. Header fallback when JSON body omits request_id.
        let no_body_rid = json!({
            "code": "LINK_DOWN",
            "server": "media-2",
            "step": "deliver_grant_token",
            "message": "Tunnel unreachable",
            "action": "Check UDP 51821"
        })
        .to_string();
        let err = parse_peer_api_response_with_request_id::<Value>(
            502,
            false,
            &no_body_rid,
            Some("  hdr-fallback-456  "),
        )
        .unwrap_err();
        assert_eq!(err.request_id(), Some("hdr-fallback-456"));

        // 3. Header fallback when JSON body has blank/whitespace request_id.
        let blank_body_rid = json!({
            "code": "LINK_DOWN",
            "message": "Tunnel unreachable",
            "request_id": "   \t\n  "
        })
        .to_string();
        let err = parse_peer_api_response_with_request_id::<Value>(
            502,
            false,
            &blank_body_rid,
            Some("hdr-fallback-789"),
        )
        .unwrap_err();
        assert_eq!(err.request_id(), Some("hdr-fallback-789"));

        // 4. Body request_id takes precedence over X-Request-ID header.
        let err = parse_peer_api_response_with_request_id::<Value>(
            500,
            false,
            &body_only,
            Some("hdr-ignored-999"),
        )
        .unwrap_err();
        assert_eq!(err.request_id(), Some("req-body-123"));

        // 5. Absent when both body and header omit or contain only whitespace/control chars.
        let err = parse_peer_api_response_with_request_id::<Value>(
            502,
            false,
            &no_body_rid,
            Some(" \r\n\t "),
        )
        .unwrap_err();
        assert_eq!(err.request_id(), None);
        assert_eq!(err.request_id_summary("en"), None);
        assert!(!err.context_summary("en").unwrap().contains("Request ID"));

        // 6. Non-JSON error bodies and decode failures preserve sanitized header X-Request-ID.
        let plain = parse_peer_api_response_with_request_id::<Value>(
            502,
            false,
            "",
            Some("req-plain\r\n-502"),
        )
        .unwrap_err();
        assert_eq!(plain.request_id(), Some("req-plain-502"));
        assert_eq!(
            plain.context_summary("en").as_deref(),
            Some("Request ID: req-plain-502")
        );

        let oversized = "x".repeat(200);
        let invalid_json = parse_peer_api_response_with_request_id::<Value>(
            200,
            true,
            "{not-json",
            Some(&oversized),
        )
        .unwrap_err();
        assert_eq!(
            invalid_json.request_id().map(str::len),
            Some(MAX_REQUEST_ID_CHARS)
        );

        // 7. Direct serde deserialization defaults missing request_id to None and sanitizes present values.
        let legacy: PeerApiError = serde_json::from_value(json!({
            "status": 410,
            "code": "CODE_EXPIRED",
            "server": "media-2",
            "step": "pair",
            "message": "Expired",
            "action": "Retry"
        }))
        .unwrap();
        assert_eq!(legacy.request_id(), None);

        let with_rid: PeerApiError = serde_json::from_value(json!({
            "status": 500,
            "code": "PEER_INTERNAL_ERROR",
            "server": "media-2",
            "step": "pair",
            "message": "Failed",
            "action": "Retry",
            "request_id": "  req-serde-42\n"
        }))
        .unwrap();
        assert_eq!(with_rid.request_id(), Some("req-serde-42"));
    }

    #[test]
    fn peer_error_alert_renders_request_id_across_locales_and_omits_when_absent() {
        let err_with_rid = parse_peer_api_response_with_request_id::<Value>(
            502,
            false,
            &json!({
                "code": "LINK_DOWN",
                "server": "media-2",
                "step": "confirm_pairing",
                "message": "Tunnel hello timed out",
                "action": "Check UDP 51821",
                "request_id": "req-render-42"
            })
            .to_string(),
            None,
        )
        .unwrap_err();

        for locale in ["en", "de", "dk", "es", "fr", "zh"] {
            let banner = err_with_rid.banner_content(locale);
            assert_eq!(banner.message, "Tunnel hello timed out");
            assert_eq!(banner.action.as_deref(), Some("Check UDP 51821"));
            let next_step_label = banner.next_step_label.as_deref().expect("next step label");
            assert_ne!(next_step_label, "Cluster.errorNextStep", "{locale}");
            let meta = banner.metadata.as_deref().expect("metadata summary");
            assert!(meta.contains("media-2"), "{locale}: {meta}");
            assert!(meta.contains("confirm_pairing"), "{locale}: {meta}");
            assert!(meta.contains("LINK_DOWN"), "{locale}: {meta}");
            assert!(
                !meta.contains("req-render-42"),
                "banner metadata line must not duplicate request_id: {locale}: {meta}"
            );
            let rid_line = banner
                .request_id_line
                .as_deref()
                .expect("request_id banner line");
            assert!(rid_line.contains("req-render-42"), "{locale}: {rid_line}");
            assert!(!rid_line.contains("Cluster.errorRequestId"), "{locale}");

            let summary = err_with_rid
                .context_summary(locale)
                .expect("context summary");
            assert!(summary.contains("media-2"), "{locale}: {summary}");
            assert!(summary.contains("req-render-42"), "{locale}: {summary}");
        }

        // Generic error with header-only request_id renders request_id line even without server/step/code.
        let header_only_err = parse_peer_api_response_with_request_id::<Value>(
            500,
            false,
            r#"{"error":"Runner offline"}"#,
            Some("req-hdr-only-7"),
        )
        .unwrap_err();
        let hdr_banner = header_only_err.banner_content("en");
        assert_eq!(hdr_banner.message, "Runner offline");
        assert_eq!(hdr_banner.action, None);
        assert_eq!(hdr_banner.next_step_label, None);
        assert_eq!(hdr_banner.metadata, None);
        assert_eq!(
            hdr_banner.request_id_line.as_deref(),
            Some("Request ID: req-hdr-only-7")
        );

        // Error without request_id omits request_id_line cleanly.
        let no_rid_err = PeerApiError::client("Local validation error");
        let no_rid_banner = no_rid_err.banner_content("en");
        assert_eq!(no_rid_banner.message, "Local validation error");
        assert_eq!(no_rid_banner.metadata, None);
        assert_eq!(no_rid_banner.request_id_line, None);

        // Reactive locale switches in AppContext update the banner request_id line dynamically.
        Owner::new().with(|| {
            let context = AppContext::new();
            let current_en = err_with_rid.banner_content(&context.locale.get_untracked());
            assert_eq!(
                current_en.request_id_line.as_deref(),
                Some("Request ID: req-render-42")
            );
            context.locale.set("de".into());
            let current_de = err_with_rid.banner_content(&context.locale.get_untracked());
            assert_eq!(
                current_de.request_id_line.as_deref(),
                Some("Anfrage-ID: req-render-42")
            );
            context.locale.set("fr".into());
            let current_fr = err_with_rid.banner_content(&context.locale.get_untracked());
            assert_eq!(
                current_fr.request_id_line.as_deref(),
                Some("ID de requête\u{00a0}: req-render-42")
            );
            context.locale.set("zh".into());
            let current_zh = err_with_rid.banner_content(&context.locale.get_untracked());
            assert_eq!(
                current_zh.request_id_line.as_deref(),
                Some("请求 ID：req-render-42")
            );
        });
    }

    #[test]
    fn countdown_formats_remaining_time_and_expiry_across_locales() {
        assert_eq!(
            format_countdown("en", 1_700_000_600, 1_700_000_000),
            ("10:00 remaining".to_string(), false)
        );
        assert_eq!(
            format_countdown("en", 1_700_000_065, 1_700_000_000),
            ("1:05 remaining".to_string(), false)
        );
        assert_eq!(
            format_countdown("en", 1_700_000_000, 1_700_000_000),
            ("Expired".to_string(), true)
        );
        assert_eq!(
            format_countdown("en", 1_699_999_990, 1_700_000_000),
            ("Expired".to_string(), true)
        );
        for locale in ["de", "dk", "es", "fr", "zh"] {
            let (text, expired) = format_countdown(locale, 1_700_000_090, 1_700_000_000);
            assert!(!expired);
            assert!(
                text.contains("1:30") && !text.contains("01:30"),
                "{locale}: {text}"
            );
            let (exp_text, expired) = format_countdown(locale, 1_700_000_000, 1_700_000_000);
            assert!(expired);
            assert_ne!(exp_text, "Cluster.expired", "{locale}");
        }
    }

    #[test]
    fn dialog_gate_isolates_dismissed_and_reopened_mutations_without_changing_session_epoch() {
        let owner = Owner::new();
        owner.with(|| {
            let session_epoch = RwSignal::new(7u64);
            let open = RwSignal::new(true);
            let gate = DialogGate::new();

            // Open #1 starts an async mutation.
            let gen1 = gate.reset();
            let (token1, guard1) = gate.begin(session_epoch);
            assert_eq!(token1.generation, gen1);
            assert_eq!(token1.session_epoch, 7);
            assert!(gate.is_busy_untracked());
            assert_eq!(
                gate.classify(session_epoch, open, token1, || true),
                CompletionScope::CurrentDialog
            );

            // Closing the dialog immediately marks the in-flight mutation stale even before reset.
            open.set(false);
            assert_eq!(
                gate.classify(session_epoch, open, token1, || true),
                CompletionScope::StaleDialog
            );

            // Lifecycle reset clears busy for the next open without touching auth session epoch.
            let gen_closed = gate.reset();
            assert_ne!(gen_closed, gen1);
            assert!(!gate.is_busy_untracked());
            assert_eq!(session_epoch.get_untracked(), 7);

            // Reopen and start mutation #2 while mutation #1 is still in flight.
            open.set(true);
            let gen2 = gate.reset();
            let (token2, mut guard2) = gate.begin(session_epoch);
            assert_eq!(token2.generation, gen2);
            assert!(gate.is_busy_untracked());

            // Stale completion #1 is classified as StaleDialog and dropping its guard keeps #2 busy.
            assert_eq!(
                gate.classify(session_epoch, open, token1, || true),
                CompletionScope::StaleDialog
            );
            drop(guard1);
            assert!(
                gate.is_busy_untracked(),
                "stale guard must not clear busy state of replacement request"
            );

            // Target mismatch on the same generation is also treated as stale.
            assert_eq!(
                gate.classify(session_epoch, open, token2, || false),
                CompletionScope::StaleDialog
            );

            // Active completion #2 matches and releases busy cleanly.
            assert_eq!(
                gate.classify(session_epoch, open, token2, || true),
                CompletionScope::CurrentDialog
            );
            guard2.release();
            assert!(!gate.is_busy_untracked());

            // Session epoch change expires the token completely (no stale same-session refresh).
            let (token3, guard3) = gate.begin(session_epoch);
            session_epoch.set(8);
            assert_eq!(
                gate.classify(session_epoch, open, token3, || true),
                CompletionScope::ExpiredSession
            );
            drop(guard3);
        });
    }

    #[test]
    fn dialog_gate_treats_disposed_owner_as_expired_session() {
        let owner = Owner::new();
        let (session_epoch, open, gate, token, guard) = owner.with(|| {
            let session_epoch = RwSignal::new(1u64);
            let open = RwSignal::new(true);
            let gate = DialogGate::new();
            let (token, guard) = gate.begin(session_epoch);
            (session_epoch, open, gate, token, guard)
        });
        owner.cleanup();
        assert_eq!(
            gate.classify(session_epoch, open, token, || true),
            CompletionScope::ExpiredSession
        );
        drop(guard);
    }

    #[test]
    fn cluster_pending_subtab_resolves_prefixed_and_bare_ids() {
        assert_eq!(resolve_cluster_pending_subtab(""), None);
        assert_eq!(resolve_cluster_pending_subtab("   "), None);
        assert_eq!(
            resolve_cluster_pending_subtab("tab:peers"),
            Some(CLUSTER_TAB_PEERS)
        );
        assert_eq!(
            resolve_cluster_pending_subtab("  TAB:Transcode  "),
            Some(CLUSTER_TAB_TRANSCODE)
        );
        assert_eq!(
            resolve_cluster_pending_subtab("tab:transcoding"),
            Some(CLUSTER_TAB_TRANSCODE)
        );
        assert_eq!(
            resolve_cluster_pending_subtab("tab:unknown"),
            Some(CLUSTER_TAB_PEERS)
        );
        assert_eq!(
            resolve_cluster_pending_subtab("transcode"),
            Some(CLUSTER_TAB_TRANSCODE)
        );
        assert_eq!(
            resolve_cluster_pending_subtab("peers"),
            Some(CLUSTER_TAB_PEERS)
        );
        assert_eq!(resolve_cluster_pending_subtab("unrelated"), None);
    }

    #[test]
    fn compute_median_rtt_handles_empty_odd_even_non_finite_and_revoked_peers() {
        assert_eq!(
            compute_median_rtt(&[]),
            RttStripSummary {
                median_ms: None,
                any_high_latency: false,
                high_latency_count: 0,
            }
        );

        let make_rtt_peer = |state: &str, rtt: Option<f64>, high_latency: bool| PeerLinkView {
            state: state.into(),
            rtt_ms: rtt,
            high_latency,
            ..Default::default()
        };

        // Odd count (4.2, 11.8, 28.4) -> 11.8, plus a revoked peer ignored and NaN ignored.
        let odd_peers = vec![
            make_rtt_peer("active", Some(28.4), true),
            make_rtt_peer("active", Some(4.2), false),
            make_rtt_peer("active", Some(11.8), false),
            make_rtt_peer("revoked", Some(500.0), true),
            make_rtt_peer("down", Some(f64::NAN), false),
            make_rtt_peer("down", None, false),
        ];
        let odd = compute_median_rtt(&odd_peers);
        assert_eq!(odd.median_ms, Some(11.8));
        assert!(odd.any_high_latency);
        assert_eq!(odd.high_latency_count, 1);

        // Even count (4.0, 12.0) -> 8.0.
        let even_peers = vec![
            make_rtt_peer("active", Some(12.0), false),
            make_rtt_peer("active", Some(4.0), false),
        ];
        let even = compute_median_rtt(&even_peers);
        assert_eq!(even.median_ms, Some(8.0));
        assert!(!even.any_high_latency);
        assert_eq!(even.high_latency_count, 0);
    }

    #[test]
    fn compute_peer_pairing_and_storage_strip_summaries_match_snapshot_data() {
        use peers::{
            AccessLevel, AccessMapView, GrantSummaryView, LinkGrantsView, PairingAttemptView,
            PairingWindowSummary,
        };
        use storage::{PeerExportView, PeerMountView};

        let grant = || {
            Some(GrantSummaryView {
                id: "g-1".into(),
                access: AccessMapView {
                    services: AccessLevel::Read,
                    ..Default::default()
                },
                ..Default::default()
            })
        };

        let peers = vec![
            PeerLinkView {
                id: "p1".into(),
                state: "active".into(),
                grants: LinkGrantsView {
                    inbound: grant(),
                    outbound: grant(),
                },
                exports: vec![PeerExportView::default()],
                mounts: vec![PeerMountView {
                    state: "mounted".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            PeerLinkView {
                id: "p2".into(),
                state: "active".into(),
                grants: LinkGrantsView {
                    inbound: None,
                    outbound: grant(),
                },
                exports: vec![PeerExportView::default(), PeerExportView::default()],
                mounts: vec![PeerMountView {
                    state: "mounted".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            PeerLinkView {
                id: "p3".into(),
                state: "down".into(),
                grants: LinkGrantsView {
                    inbound: grant(),
                    outbound: None,
                },
                mounts: vec![PeerMountView {
                    state: "mounted".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            PeerLinkView {
                id: "p4".into(),
                state: "pending".into(),
                pending_expires_at: Some(1_700_000_500),
                ..Default::default()
            },
        ];

        assert_eq!(
            compute_peer_strip_counts(&peers),
            PeerStripCounts {
                total: 4,
                healthy: 2,
                two_way: 1,
                outbound_only: 1,
                inbound_only: 1,
            }
        );

        assert_eq!(
            compute_storage_strip_summary(&peers),
            StorageStripSummary {
                total_exports: 3,
                total_mounts: 3,
                mounted_count: 2,
                degraded_mounts: 1,
            }
        );

        let snap = PeersSnapshot {
            peers,
            pairing_windows: vec![PairingWindowSummary {
                id: "win-1".into(),
                expires_at: 1_700_000_600,
            }],
            pairing_attempts: vec![PairingAttemptView {
                id: "att-1".into(),
                expires_at: 1_700_000_420,
                ..Default::default()
            }],
            ..Default::default()
        };
        let initiated = StartPairingResponse {
            link_id: "p4".into(),
            attempt_id: "att-out".into(),
            name: "p4".into(),
            remote_server_name: "p4".into(),
            comparison_code: "123456".into(),
            expires_at: 1_700_000_500,
            state: "pending".into(),
        };
        // 1 incoming attempt + 1 outgoing pending (deduplicated with initiated by link_id) = 2 pending;
        // soonest live expiry is att-1 at 1_700_000_420.
        assert_eq!(
            compute_pairing_strip_summary(&snap, Some(&initiated), None, 1_700_000_100),
            PairingStripSummary {
                pending_count: 2,
                open_windows: 1,
                soonest_expires_at: Some(1_700_000_420),
            }
        );
        assert_eq!(
            format_countdown_short(1_700_000_420, 1_700_000_168),
            Some("4:12".to_string())
        );
        assert_eq!(format_countdown_short(1_700_000_420, 1_700_000_420), None);
    }

    #[test]
    fn compute_pairing_strip_summary_dedupes_by_id_and_prefers_live_expiry() {
        use peers::{PairingAttemptView, PairingWindowSummary};

        let now = 1_700_000_500;
        let snap = PeersSnapshot {
            peers: vec![PeerLinkView {
                id: "link-existing".into(),
                state: "pending".into(),
                pending_attempt_id: Some("att-existing".into()),
                pending_expires_at: Some(now - 30), // already expired
                ..Default::default()
            }],
            pairing_windows: vec![PairingWindowSummary {
                id: "win-stale".into(),
                expires_at: now - 10, // already expired
            }],
            pairing_attempts: vec![PairingAttemptView {
                id: "att-zero".into(),
                expires_at: 0, // zero timestamp ignored
                ..Default::default()
            }],
            ..Default::default()
        };

        // Second outgoing pairing started before the next snapshot poll: different link_id
        // means pending_count is 1 (attempt) + 1 (existing pending) + 1 (new initiated) = 3.
        let second_initiated = StartPairingResponse {
            link_id: "link-new".into(),
            attempt_id: "att-new".into(),
            name: "vega".into(),
            remote_server_name: "vega".into(),
            comparison_code: "654321".into(),
            expires_at: now + 300,
            state: "pending".into(),
        };
        // Newly opened window before the next snapshot poll counts immediately and supplies
        // the soonest live expiry (now + 180) over stale expired entries (now - 30, now - 10).
        let opened = OpenPairingWindowResponse {
            window_id: "win-live".into(),
            expires_at: now + 180,
            ttl_seconds: 180,
            pairing_string: "afpair1:live".into(),
            https_url: "https://atlas.example.com".into(),
            endpoint: "198.51.100.10".into(),
            wg_port: 51821,
            tunnel_ip: "10.231.0.1".into(),
            wg_pubkey: "AAAA".into(),
        };

        let summary =
            compute_pairing_strip_summary(&snap, Some(&second_initiated), Some(&opened), now);
        assert_eq!(
            summary,
            PairingStripSummary {
                pending_count: 3,
                open_windows: 2,
                soonest_expires_at: Some(now + 180),
            }
        );

        // Once opened_window appears in snapshot.pairing_windows, it is deduplicated by window_id.
        let mut snap_with_win = snap.clone();
        snap_with_win.pairing_windows.push(PairingWindowSummary {
            id: "win-live".into(),
            expires_at: now + 180,
        });
        let deduped = compute_pairing_strip_summary(&snap_with_win, None, Some(&opened), now);
        assert_eq!(deduped.open_windows, 2);
        assert_eq!(deduped.soonest_expires_at, Some(now + 180));

        // When everything has expired, fall back to the soonest positive expired timestamp.
        let all_expired = compute_pairing_strip_summary(&snap, None, None, now);
        assert_eq!(all_expired.soonest_expires_at, Some(now - 30));
    }

    #[test]
    fn cluster_peers_tab_badge_and_lede_helpers_behave_as_expected() {
        assert_eq!(cluster_peers_tab_badge(0, 0), None);
        assert_eq!(cluster_peers_tab_badge(0, 1), Some(TabCount::warn(1)));
        assert_eq!(cluster_peers_tab_badge(3, 0), Some(TabCount::neutral(3)));
        assert_eq!(cluster_peers_tab_badge(3, 1), Some(TabCount::neutral(3)));
        assert_eq!(cluster_peers_tab_badge(1, 2), Some(TabCount::warn(2)));
        assert_eq!(cluster_peers_tab_badge(2, 2), Some(TabCount::neutral(2)));
        assert_eq!(
            split_around("Tunnel 10.231.0.1", "10.231.0.1"),
            Some(("Tunnel ".into(), "10.231.0.1".into(), String::new()))
        );
        assert_eq!(split_around("UDP 51821", "10.231.0.1"), None);
        assert_eq!(split_around("UDP 51821", ""), None);

        assert_eq!(
            split_lede_segments("3 linked peers · 3 healthy · protocol v1"),
            vec!["3 linked peers", "3 healthy", "protocol v1"]
        );
        assert_eq!(
            split_lede_segments("Tunnel 10.231.0.1 · UDP 51821"),
            vec!["Tunnel 10.231.0.1", "UDP 51821"]
        );
        assert_eq!(
            build_url_with_query("/", "tab=cluster", "#top"),
            "/?tab=cluster#top"
        );
        assert_eq!(build_url_with_query("/", "", ""), "/");

        // Round-trip tile renders "—" until snapshot loads instead of a hard-coded 25 ms fallback.
        assert_eq!(cluster_rtt_tile_loaded_threshold(None), None);
        let loaded_snap = PeersSnapshot {
            rtt_warn_ms: 120.0,
            ..Default::default()
        };
        assert_eq!(
            cluster_rtt_tile_loaded_threshold(Some(&loaded_snap)),
            Some(120.0)
        );
    }

    #[test]
    fn compute_storage_strip_summary_uses_shared_mount_health_classifier() {
        use storage::PeerMountView;

        let peers = vec![PeerLinkView {
            id: "p1".into(),
            state: "active".into(),
            mounts: vec![
                PeerMountView {
                    state: "mounted".into(),
                    ..Default::default()
                },
                PeerMountView {
                    state: "mounting".into(),
                    ..Default::default()
                },
                PeerMountView {
                    state: "error".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }];
        let summary = compute_storage_strip_summary(&peers);
        assert_eq!(summary.total_mounts, 3);
        assert_eq!(summary.mounted_count, 1);
        assert_eq!(summary.degraded_mounts, 2);
    }
}
