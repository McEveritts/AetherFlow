//! Shared FlowAI view state.
//!
//! `AiChatTab` builds one [`ChatState`] and hands it to every FlowAI component.
//! Every field is a reactive handle, so the struct is `Copy`. Components keep
//! purely presentational state (an open menu, a "copied" flash) local; anything
//! two components share belongs here.
use super::catalog::Catalog;
use crate::state::{ApiResource, AppContext};
use af_models::ai_models::ProviderKind;
use af_web_core::api::ApiError;
use leptos::prelude::*;
use serde_json::Value;

/// A failed send, kept with the provider it was addressed to.
#[derive(Clone)]
pub(crate) struct Failure {
    pub error: ApiError,
    pub provider: String,
}

#[derive(Clone, Copy)]
pub(crate) struct ChatState {
    pub context: AppContext,
    /// `GET /api/v1/auth/settings` (redacted for members).
    pub settings: ApiResource,
    /// The live provider catalog, or what the settings imply when the server
    /// has none. `None` while either is still loading.
    pub provider_catalog: Memo<Option<Catalog>>,
    /// Settings and the provider catalog have both arrived, so an empty or
    /// unready provider list is real. See [`catalog_loaded_memo`].
    pub catalog_loaded: Memo<bool>,
    /// Conversations for this account and server, newest first (at most 40).
    /// Each is `{id, title, messages: [{role, text, at?, model?, provider?, payload?}], createdAt}`.
    /// `payload` is the `ProposedAction` of an answer.
    pub threads: RwSignal<Vec<Value>>,
    /// The id of the open conversation.
    pub active: RwSignal<String>,
    /// The open conversation's messages.
    pub messages: Memo<Vec<Value>>,
    pub has_messages: Memo<bool>,
    /// The composer draft.
    pub input: RwSignal<String>,
    /// A send is in flight.
    pub busy: RwSignal<bool>,
    /// The last failed send, shown under the transcript.
    pub failure: RwSignal<Option<Failure>>,
    /// The selected provider id (empty until one is chosen).
    pub provider: RwSignal<String>,
    /// The selected inference model id.
    pub model: RwSignal<String>,
    /// The operator chose "Custom model ID" in the model select, so the custom
    /// field stays open even when the typed id is a listed model. Reset when
    /// the provider, catalog, server or session changes.
    pub custom_model: RwSignal<bool>,
    /// Administrators: attach live telemetry and service health.
    pub attach: RwSignal<bool>,
    /// Telemetry context mode: `"full"`, `"metrics"` or `"logs"`.
    pub context_mode: RwSignal<String>,
    /// The provider can be used and the operator may send.
    pub provider_ready: Memo<bool>,
    /// Selectable providers in catalog order.
    pub available_providers: Memo<Vec<(&'static str, ProviderKind)>>,
    /// The transcript (`role="log"`), focused after switching conversations.
    pub transcript: NodeRef<leptos::html::Div>,
    /// Coarse wall-clock timestamp in epoch milliseconds, refreshed every 60 s
    /// so relative times and day-group buckets stay current.
    pub now: RwSignal<f64>,
    /// Sends the composer draft.
    pub send: Callback<()>,
    /// Chooses a provider id from the catalog.
    pub select_provider: Callback<String>,
    /// Opens Settings → FlowAI, focused on a provider row when the id is set.
    pub configure_provider: Callback<String>,
    /// Starts and opens a new, empty conversation.
    pub new_conversation: Callback<()>,
    /// Opens the conversation with this id.
    pub select_conversation: Callback<String>,
    /// Deletes the conversation with this id.
    pub delete_conversation: Callback<String>,
}

/// The one definition of [`ChatState::catalog_loaded`].
pub(crate) fn catalog_loaded_memo(
    settings: ApiResource,
    provider_catalog: Memo<Option<Catalog>>,
) -> Memo<bool> {
    Memo::new(move |_| {
        settings.data.with(Value::is_object) && provider_catalog.with(Option::is_some)
    })
}
