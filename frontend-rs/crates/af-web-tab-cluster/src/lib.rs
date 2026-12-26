//! Peer Clustering tab (`/?tab=cluster`): link list, pairing window, pairing flow,
//! comparison-code confirmation, endpoint editing, access grants, media storage, distributed
//! Jellyfin transcoding, and link revocation.

pub mod grants;
pub mod pairing;
pub mod peers;
pub mod storage;
pub mod transcode;

use af_models::api_session::{ApiErrorBody, CsrfToken};
use af_web_core::api::{
    api_url_for_server, clear_csrf_token, cookie_value, current_auth_epoch, decode_json,
    ensure_same_auth_epoch, invalid_response, is_csrf_rejection, percent_encode_header_component,
    ApiClient, ApiError, API_ACCEPT, API_VERSION,
};
use af_web_core::i18n::{translate, translate_with};
use af_web_shared::busy::BusyGuard;
use af_web_shared::l10n::{fmt_or_dash, tt, tt_with, EmptyState};
use af_web_shared::state::{
    app, owned_resource_reads, poll_while_visible_or, run_resource_read, AppContext, ResourceReads,
    TabId,
};
use af_web_shared::strip_tab_prefix;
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
use storage::{
    classify_mount_health, format_storage_export_count, format_storage_mount_count,
    PeerErrorEnvelope,
};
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

pub(crate) fn sanitize_request_id(raw: &str) -> Option<String> {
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

    /// Converts a decoded error body. Blank fields count as absent, so the banner never shows an
    /// empty label.
    pub(crate) fn from_envelope(
        status: u16,
        envelope: &PeerErrorEnvelope,
        fallback_message: &str,
        fallback_request_id: Option<&str>,
    ) -> Self {
        let non_empty = |text: &str| {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let request_id = envelope
            .request_id
            .as_deref()
            .and_then(sanitize_request_id)
            .or_else(|| fallback_request_id.and_then(sanitize_request_id));
        Self::from_parts(
            status,
            non_empty(&envelope.code),
            non_empty(&envelope.server),
            non_empty(&envelope.step),
            non_empty(&envelope.message).unwrap_or_else(|| fallback_message.to_string()),
            non_empty(&envelope.action),
            request_id,
        )
    }

    /// Adds the `X-Request-ID` header of the answer, unless its body already named one.
    fn or_request_id(mut self, request_id: Option<&str>) -> Self {
        if self.0.request_id.is_none() {
            self.0.request_id = request_id.and_then(sanitize_request_id);
        }
        self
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

fn response_request_id(headers: &web_sys::Headers) -> Option<String> {
    headers
        .get("X-Request-ID")
        .ok()
        .flatten()
        .as_deref()
        .and_then(sanitize_request_id)
}

/// Reads the answer of a peer admin route as JSON; an empty one reads as `null`. Errors keep the
/// typed fields of [`PeerErrorEnvelope`], and take the HTTP `X-Request-ID` header when the body
/// omits `request_id`.
fn read_peer_api_body(
    status: u16,
    ok: bool,
    body_text: &str,
    header_request_id: Option<&str>,
) -> Result<Value, PeerApiError> {
    let trimmed = body_text.trim();
    if ok && trimmed.is_empty() {
        return Ok(Value::Null);
    }
    let body = serde_json::from_str::<Value>(trimmed);
    if ok {
        return body.map_err(|error| {
            PeerApiError::from(invalid_response(error)).or_request_id(header_request_id)
        });
    }
    let Ok(body) = body else {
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
            header_request_id.map(str::to_owned),
        ));
    };
    // Middleware in front of the peer routes answers `{"error": …}` instead.
    let ApiErrorBody { message, error, .. } = ApiErrorBody::from_value(&body);
    let fallback_message = [message, error]
        .into_iter()
        .flatten()
        .map(|text| text.trim().to_string())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| format!("Request failed (HTTP {status})"));
    Err(PeerApiError::from_envelope(
        status,
        &serde_json::from_value(body).unwrap_or_default(),
        &fallback_message,
        header_request_id,
    ))
}

/// Sends an authenticated local same-origin request to `/api/v1/admin/peers*` via `ApiClient.fetch`
/// (preserving session refresh and CSRF token handling), returning the JSON body and any sanitized
/// `X-Request-ID` response header.
async fn peer_api_fetch(
    path: &str,
    method: &str,
    body: Option<&Value>,
) -> Result<(Value, Option<String>), PeerApiError> {
    let response = ApiClient.fetch(path, method, body).await?;
    let status = response.status();
    let ok = response.ok();
    let request_id = response_request_id(&response.headers());
    let text = response.text().await?;
    let body = read_peer_api_body(status, ok, &text, request_id.as_deref())?;
    Ok((body, request_id))
}

/// [`peer_api_fetch`] followed by [`decode_json`]. Only the decoding is compiled per type, which
/// keeps typed callers cheap in the WASM bundle.
pub(crate) async fn peer_api_request_with_request_id<T: DeserializeOwned>(
    path: &str,
    method: &str,
    body: Option<&Value>,
) -> Result<(T, Option<String>), PeerApiError> {
    let (body, request_id) = peer_api_fetch(path, method, body).await?;
    match decode_json(body) {
        Ok(value) => Ok((value, request_id)),
        Err(error) => Err(PeerApiError::from(error).or_request_id(request_id.as_deref())),
    }
}

/// [`peer_api_request_with_request_id`] for callers that do not show the request ID.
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
pub async fn local_same_origin_get(path: &str) -> Result<Value, PeerApiError> {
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
        return read_peer_api_body(
            retry_status,
            retry_ok,
            &retry_text,
            retry_request_id.as_deref(),
        );
    }
    read_peer_api_body(status, ok, &text, header_request_id.as_deref())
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
    serde_json::from_str::<CsrfToken>(text.trim())
        .ok()
        .map(|body| body.csrf_token)
        .filter(|token| !token.is_empty())
        .or_else(read_local_csrf_cookie)
        .ok_or_else(|| PeerApiError::client("CSRF token unavailable"))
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
pub async fn local_same_origin_post(
    path: &str,
    body: Option<&Value>,
) -> Result<Value, PeerApiError> {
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

    read_peer_api_body(resp.status, resp.ok, &resp.text, resp.request_id.as_deref())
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
pub(crate) struct DialogGate {
    generation: RwSignal<u64>,
    busy: RwSignal<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MutationToken {
    pub(crate) session_epoch: u64,
    pub(crate) generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionScope {
    /// Component disposed or user session epoch changed; discard all effects.
    ExpiredSession,
    /// Same session, but the dialog was dismissed or moved to another target/view.
    StaleDialog,
    /// Same session and still the exact active dialog generation.
    CurrentDialog,
}

impl DialogGate {
    pub(crate) fn new() -> Self {
        Self {
            generation: RwSignal::new(0),
            busy: RwSignal::new(false),
        }
    }

    pub(crate) fn is_busy(self) -> bool {
        self.busy.get()
    }

    pub(crate) fn is_busy_untracked(self) -> bool {
        self.busy.get_untracked()
    }

    /// Advances the local dialog generation and clears `busy`, invalidating any in-flight
    /// mutation from a prior open/close/target/view cycle without altering auth session epoch.
    pub(crate) fn reset(self) -> u64 {
        self.generation.update(|g| *g = g.wrapping_add(1));
        self.busy.set(false);
        self.generation.get_untracked()
    }

    /// Captures the current session epoch and dialog generation without altering busy state.
    pub(crate) fn current_token(self, session_epoch: RwSignal<u64>) -> MutationToken {
        MutationToken {
            session_epoch: session_epoch.get_untracked(),
            generation: self.generation.get_untracked(),
        }
    }

    /// Marks the current dialog generation busy and binds a generation-checked `BusyGuard`.
    pub(crate) fn begin(self, session_epoch: RwSignal<u64>) -> (MutationToken, BusyGuard) {
        let token = self.current_token(session_epoch);
        self.busy.set(true);
        let guard = BusyGuard::for_generation(self.busy, self.generation, token.generation);
        (token, guard)
    }

    /// Classifies an async completion against disposal, session epoch, open state, generation,
    /// and a target/view match predicate.
    pub(crate) fn classify(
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
/// prefix helper `af_web_shared::strip_tab_prefix`.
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
                    let locale = af_web_shared::l10n::locale(context);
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

pub fn cluster_tab() -> AnyView {
    view! { <ClusterTab /> }.into_any()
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

    // A pairing is finished on the other server, so this tab is usually in the background.
    let pairing = move || {
        opened_window.with_untracked(Option::is_some)
            || initiated_pairing.with_untracked(Option::is_some)
    };
    poll_while_visible_or(10_000, pairing, move || {
        if !loading.get_untracked() && context.is_admin() {
            revision.update(|rev| *rev += 1);
        }
    });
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
    on_cleanup(move || countdown_timer.set_value(None));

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
                        <Icon name=IconName::Layers />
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
                        let locale = af_web_shared::l10n::locale(context);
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
                counts=cluster_tab_counts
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

    use af_web_core::api::{api_url, set_active_server, should_attach_csrf};

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            set_active_server(None);
        }
    }

    #[test]
    fn peer_management_routes_stay_local_same_origin_and_attach_csrf_on_mutations() {
        let _guard = ActiveServerGuard::new(Some("media-2"));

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
            read_peer_api_body(204, true, "", None).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn peer_answers_keep_their_error_text_and_request_id() {
        let failed = |body: &str| read_peer_api_body(409, false, body, Some("req-7")).unwrap_err();
        for (body, message) in [
            (r#"{"error":"CSRF token mismatch"}"#, "CSRF token mismatch"),
            (r#"{"message":" ","error":"Denied"}"#, "Denied"),
            (r#"{"message":"Taken","code":7}"#, "Taken"),
            ("{}", "Request failed (HTTP 409)"),
            ("", "Request failed (HTTP 409)"),
            ("Bad gateway", "Bad gateway"),
        ] {
            let error = failed(body);
            assert_eq!(error.message(), message, "{body}");
            assert_eq!(error.request_id(), Some("req-7"), "{body}");
        }
        let named = failed(r#"{"message":"Taken","code":"PEER_BUSY","request_id":"req-1"}"#);
        assert_eq!(named.code(), Some("PEER_BUSY"));
        assert_eq!(named.request_id(), Some("req-1"));

        // The request worked, so the answer is what is wrong.
        let unreadable = read_peer_api_body(200, true, "<p>Proxy page</p>", Some("req-7"));
        let error = unreadable.unwrap_err();
        assert_eq!(error.code(), Some(af_web_core::api::INVALID_RESPONSE));
        assert_eq!(error.request_id(), Some("req-7"));
    }
}
