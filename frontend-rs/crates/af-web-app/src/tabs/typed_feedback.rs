//! Shows the state of typed API resources through the pages' existing feedback.
use super::settings::ResourceFeedback;
use crate::state::ApiResource;
use af_web_core::api::ApiError;
use leptos::prelude::*;
use serde_json::{json, Value};

/// The server answered with success, but this build cannot read the body.
pub(crate) fn is_decode_error(error: &ApiError) -> bool {
    (200..300).contains(&error.status)
}

/// A typed resource in the form the settings feedback and polling helpers take.
/// They only look at loading, error and whether anything has loaded, so `data`
/// is a marker and never the response.
pub(crate) fn feedback_of<T: Send + Sync + 'static>(
    resource: ApiResource<Option<T>>,
) -> ApiResource {
    let data = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        data.set(if resource.data.with(Option::is_some) {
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

    #[test]
    fn only_a_successful_answer_can_be_a_decode_error() {
        let error = |status| ApiError {
            status,
            message: String::new(),
            code: None,
        };
        assert!(is_decode_error(&error(200)));
        assert!(is_decode_error(&error(201)));
        for status in [0, 304, 400, 409, 503] {
            assert!(!is_decode_error(&error(status)), "{status}");
        }
    }
}
