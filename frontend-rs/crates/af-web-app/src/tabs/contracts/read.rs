//! Typed read envelopes; grid serialization happens after API validation.
use super::*;
use crate::state::ApiResource;
pub use crate::state::{use_api_typed, use_api_typed_when};
pub use af_web_core::models::api_topology::SystemTopology as TopologyEnvelope;
use leptos::prelude::*;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, bound(deserialize = "T: Deserialize<'de> + Default"))]
pub enum Records<T> {
    List(Vec<T>),
    Envelope(RecordEnvelope<T>),
}
impl<T> Default for Records<T> {
    fn default() -> Self {
        Self::List(Vec::new())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, bound(deserialize = "T: Deserialize<'de> + Default"))]
pub struct RecordEnvelope<T> {
    #[serde(
        alias = "users",
        alias = "quotas",
        alias = "nodes",
        alias = "apps",
        alias = "data",
        alias = "results",
        deserialize_with = "nullable"
    )]
    pub items: Vec<T>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PendingCount {
    pub total: Option<u64>,
    pub count: Option<u64>,
}
impl PendingCount {
    pub fn reported_total(&self) -> Option<u64> {
        self.total.or(self.count)
    }
}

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
