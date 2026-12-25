//! Remounts server-scoped views when the server or a grant changes.
use crate::state::{app, PeerArea};
use leptos::prelude::*;

/// Reusable central invalidation boundary that unmounts and remounts server-scoped
/// subviews cleanly whenever the active server changes or any listed `PeerArea`
/// loses read access on the active peer.
#[component]
pub fn GrantInvalidationBoundary(
    areas: &'static [PeerArea],
    children: ChildrenFn,
) -> impl IntoView {
    let context = app();
    let owner_key = Memo::new(move |_| {
        (
            context.server_epoch.get(),
            context.areas_revocation_epoch(areas),
        )
    });
    view! {
        <For
            each=move || [owner_key.get()]
            key=|entry| *entry
            children=move |_| children()
        />
    }
}
