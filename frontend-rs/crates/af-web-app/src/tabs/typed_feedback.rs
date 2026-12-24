//! Shows the state of typed API resources through the pages' existing feedback.
use super::settings::ResourceFeedback;
use crate::state::ApiResource;
use af_web_core::api::{ApiError, INVALID_RESPONSE};
use leptos::prelude::*;
use serde_json::{json, Value};

/// The server answered with success, but this build cannot read the body.
pub(crate) fn is_decode_error(error: &ApiError) -> bool {
    error.code.as_deref() == Some(INVALID_RESPONSE)
}

/// A typed resource in the form the settings feedback and polling helpers take.
/// They only look at loading, error and whether anything has loaded, so `data`
/// is a marker and never the response.
pub(crate) fn feedback_of<T: Send + Sync + 'static>(
    resource: ApiResource<Option<T>>,
) -> ApiResource {
    feedback_when(resource, Option::is_some)
}

/// [`feedback_of`] for a document that says in another way whether it has loaded.
pub(crate) fn feedback_when<T: Send + Sync + 'static>(
    resource: ApiResource<T>,
    loaded: fn(&T) -> bool,
) -> ApiResource {
    let data = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        data.set(if resource.data.with(loaded) {
            json!(true)
        } else {
            Value::Null
        });
    });
    ApiResource {
        data,
        loading: resource.loading,
        error: resource.error,
        revision: resource.revision,
    }
}

/// The page's error callout, but only for an answer this build cannot read. For
/// endpoints older servers do not have, where any other failure falls back to
/// the settings.
#[component]
pub(crate) fn DecodeFeedback<T: Send + Sync + 'static>(
    resource: ApiResource<Option<T>>,
) -> impl IntoView {
    let feedback = feedback_of(resource);
    view! {
        <Show when=move || {
            resource.error.with(|error| error.as_ref().is_some_and(is_decode_error))
        }>
            <ResourceFeedback resource=feedback />
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::api::invalid_response;

    #[test]
    fn a_failed_request_is_not_a_decode_error() {
        assert!(is_decode_error(&invalid_response("why")));
        for (status, code) in [(0, None), (409, Some("ALREADY_RESOLVED")), (503, None)] {
            let error = ApiError {
                status,
                message: "Invalid API response: why".into(),
                code: code.map(str::to_string),
            };
            assert!(!is_decode_error(&error), "{status}");
        }
    }
}
