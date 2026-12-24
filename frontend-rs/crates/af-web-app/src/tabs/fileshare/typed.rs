//! Shared plumbing for the file pages' typed API bodies: resources that are not loaded
//! yet, and the notices for data that could not be shown.
use crate::state::{app, ApiResource, AppContext};
use crate::tabs::l10n::tt_with;
use crate::tabs::settings::ResourceFeedback;
use crate::tabs::typed_feedback::feedback_when;
use af_web_ui::{Icon, IconName};
use leptos::prelude::*;
use serde::Deserialize;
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
    let feedback = feedback_when(resource, |document| document.is_some());
    view! { <ResourceFeedback resource=feedback /> }
}

#[cfg(test)]
mod tests {
    use super::*;
    use af_web_core::models::api_files::EntriesResponse;
    use serde_json::{json, Value};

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
    fn unreadable_rows_are_counted_in_words() {
        assert!(unreadable_rows_key(1).contains("entry"));
        assert!(unreadable_rows_key(2).contains("entries"));
    }
}
