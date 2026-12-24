//! Shared plumbing for the file pages' typed API bodies: request bodies, resources that
//! are not loaded yet, and the notices for data that could not be shown.
use crate::state::{app, ApiResource, AppContext};
use crate::tabs::l10n::tt_with;
use crate::tabs::settings::ResourceFeedback;
use af_web_core::api::ApiError;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::ops::Deref;

/// The document of a resource, or `None` while it has not been loaded.
///
/// `Option<T>` would read an empty or `null` answer as "not loaded yet" and leave the page
/// blank. Here only the initial value is `None`; such an answer is a decode error.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(from = "T")]
pub(crate) struct Loaded<T>(Option<T>);

impl<T> Loaded<T> {
    pub(crate) const NOTHING: Self = Self(None);
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self::NOTHING
    }
}

impl<T> From<T> for Loaded<T> {
    fn from(document: T) -> Self {
        Self(Some(document))
    }
}

impl<T> Deref for Loaded<T> {
    type Target = Option<T>;

    fn deref(&self) -> &Option<T> {
        &self.0
    }
}

/// A typed request as the JSON value the API client sends. The request types are plain
/// structs that always serialize; if one ever did not, the server refuses the `null` body
/// and the page shows that error.
pub(crate) fn json_body(request: &impl Serialize) -> Value {
    serde_json::to_value(request).unwrap_or_default()
}

/// Reads a body that did not come through a `*_typed` client method, with the same error.
/// Its status is that of the answer: 0 would mean that the server was not reached.
pub(crate) fn read_body<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|error| ApiError {
        status: 200,
        message: format!("Invalid API response: {error}"),
        code: None,
    })
}

fn unreadable_rows_key(count: usize) -> &'static str {
    if count == 1 {
        "{count} entry could not be read and is not shown."
    } else {
        "{count} entries could not be read and are not shown."
    }
}

pub(crate) fn unreadable_rows(context: AppContext, count: usize) -> String {
    tt_with(
        context,
        unreadable_rows_key(count),
        &[("count", &count.to_string())],
    )
}

/// Says that the server sent rows this version could not read. Without it, a file would
/// silently be missing from its folder.
#[component]
pub(crate) fn UnreadableRows(#[prop(into)] count: Signal<usize>) -> impl IntoView {
    let context = app();
    view! {
        <Show when=move || { count.get() > 0 }>
            <div
                role="status"
                class="af-fx-callout"
                data-tone="warn"
                data-testid="unreadable-rows"
            >
                <Icon name=IconName::CircleAlert />
                <span class="af-fx-callout-body">
                    {move || unreadable_rows(context, count.get())}
                </span>
            </div>
        </Show>
    }
}

/// The loading, error and retry text the settings pages use, for a typed resource.
#[component]
pub(crate) fn LoadedFeedback<T: Clone + Send + Sync + 'static>(
    resource: ApiResource<Loaded<T>>,
) -> impl IntoView {
    // `ResourceFeedback` only asks whether there is any data yet.
    let data = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        data.set(if resource.data.with(|document| document.is_some()) {
            Value::Bool(true)
        } else {
            Value::Null
        });
    });
    view! {
        <ResourceFeedback resource=ApiResource {
            data,
            loading: resource.loading,
            error: resource.error,
            revision: resource.revision,
        } />
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::models::api_files::EntriesResponse;
    use serde_json::json;

    #[test]
    fn an_empty_answer_is_an_error_and_not_a_page_that_is_still_loading() {
        assert!(Loaded::<EntriesResponse>::default().is_none());
        assert!(serde_json::from_value::<Loaded<EntriesResponse>>(Value::Null).is_err());
        assert!(serde_json::from_value::<Loaded<EntriesResponse>>(json!({})).is_err());
        let listing: Loaded<EntriesResponse> =
            serde_json::from_value(json!({"path": "", "entries": []})).unwrap();
        assert!(listing.is_some());
    }

    #[test]
    fn unreadable_bodies_say_what_is_wrong() {
        let error = read_body::<EntriesResponse>(json!({"path": ""})).unwrap_err();
        assert_eq!(
            error.message,
            "Invalid API response: missing field `entries`"
        );
    }

    #[test]
    fn unreadable_rows_are_counted_in_words() {
        assert!(unreadable_rows_key(1).contains("entry"));
        assert!(unreadable_rows_key(2).contains("entries"));
    }
}
