//! Typed reads; grid serialization happens after API validation.
use crate::state::ApiResource;
pub use crate::state::{use_api_typed, use_api_typed_when};
pub use af_web_core::models::api_topology::SystemTopology as TopologyEnvelope;
use leptos::prelude::*;
use serde::Serialize;
use serde_json::Value;

/// Existing grids and feedback widgets share JSON presentation state. They only
/// receive snapshots that have passed the endpoint's typed serde contract.
pub fn grid_resource<T: Clone + Serialize + Send + Sync + 'static>(
    resource: ApiResource<T>,
) -> ApiResource {
    let data = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        if resource.loading.get() && data.with_untracked(Value::is_null) {
            return;
        }
        data.set(serde_json::to_value(resource.data.get()).unwrap_or_default());
    });
    ApiResource {
        data,
        loading: resource.loading,
        error: resource.error,
        revision: resource.revision,
    }
}
