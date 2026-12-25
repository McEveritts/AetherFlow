use super::{session::app, AppContext};
use af_web_core::api::{decode_json, invalid_response, ApiClient, ApiError};
use futures::{
    channel::oneshot,
    future::{AbortHandle, AbortRegistration, Abortable},
};
use leptos::prelude::*;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::{any::Any, collections::BTreeMap, rc::Rc};
use wasm_bindgen_futures::spawn_local;

/// Drop each old request future before its replacement can start transport.
struct ResourceRead {
    abort: AbortHandle,
    finished: oneshot::Receiver<()>,
}

#[derive(Default)]
pub struct ResourceReads(Option<ResourceRead>);

pub fn owned_resource_reads() -> StoredValue<ResourceReads, LocalStorage> {
    let reads = StoredValue::new_local(ResourceReads::default());
    on_cleanup(move || {
        let _ = reads.try_with_value(ResourceReads::cancel);
    });
    reads
}

pub struct ResourceReadJob {
    previous: Option<oneshot::Receiver<()>>,
    registration: AbortRegistration,
    finished: oneshot::Sender<()>,
}

impl ResourceReads {
    pub fn cancel(&self) {
        if let Some(read) = &self.0 {
            read.abort.abort();
        }
    }

    // Not an iterator: every call stops the read before it.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> ResourceReadJob {
        let previous = self.0.take().map(|read| {
            read.abort.abort();
            read.finished
        });
        let (abort, registration) = AbortHandle::new_pair();
        let (finished, receiver) = oneshot::channel();
        self.0 = Some(ResourceRead {
            abort,
            finished: receiver,
        });
        ResourceReadJob {
            previous,
            registration,
            finished,
        }
    }
}

pub async fn run_resource_read<F: std::future::Future>(
    job: ResourceReadJob,
    work: F,
) -> Option<F::Output> {
    // Keep this barrier even if the new generation is already canceled: its
    // replacement must still wait for every older request guard to drop.
    if let Some(previous) = job.previous {
        let _ = previous.await;
    }
    let result = Abortable::new(work, job.registration).await.ok();
    // The aborted future and its ApiClient transport guard have dropped before
    // completing the barrier, so a replacement cannot overlap obsolete work.
    drop(job.finished);
    result
}

/// Standard resource boundary for tab builders: cancellation-generation guard,
/// visible loading/error state and explicit revalidation without stale writes.
pub struct ApiResource<T: 'static = Value> {
    pub data: RwSignal<T>,
    pub loading: RwSignal<bool>,
    pub error: RwSignal<Option<ApiError>>,
    pub revision: RwSignal<u64>,
}
impl<T: 'static> Copy for ApiResource<T> {}
impl<T: 'static> Clone for ApiResource<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: 'static> ApiResource<T> {
    pub fn refresh(self) {
        self.revision.update(|v| *v += 1);
    }
    /// Publish an acknowledged mutation and synchronously invalidate older
    /// reads, including responses queued before the next reactive effect runs.
    pub fn commit(self, data: T)
    where
        T: Send + Sync,
    {
        self.refresh();
        self.data.set(data);
        self.error.set(None);
        self.loading.set(false);
    }
}
pub fn use_api(path: impl Into<Signal<String>>) -> ApiResource {
    use_api_typed::<Value>(path.into())
}

pub fn use_api_when(
    enabled: impl Into<Signal<bool>>,
    path: impl Into<Signal<String>>,
) -> ApiResource {
    use_api_typed_when::<Value>(enabled.into(), path.into())
}

/// Typed requests share the same loading, revalidation and stale-write guards
/// as JSON resources. Invalid responses keep the last good value and surface an
/// error, rather than passing a malformed domain object to a tab.
pub type TypedApiResource<T> = ApiResource<T>;

pub fn use_typed_api<T: DeserializeOwned + Default + Clone + Send + Sync + 'static>(
    path: impl Into<Signal<String>>,
) -> TypedApiResource<T> {
    use_api_typed(path.into())
}

pub fn use_api_typed<T: DeserializeOwned + Default + Clone + Send + Sync + 'static>(
    path: Signal<String>,
) -> ApiResource<T> {
    use_api_typed_when(Signal::stored(true), path)
}

pub fn use_api_typed_when<T: DeserializeOwned + Default + Clone + Send + Sync + 'static>(
    enabled: Signal<bool>,
    path: Signal<String>,
) -> ApiResource<T> {
    let (resource, loader) = typed_loader(app(), enabled, path);
    loader.run();
    resource
}

/// The only part compiled per type. `show` and `decode` belong to one loader and its own
/// cache, so `show` is only ever given a `T`.
pub(super) fn typed_loader<T: DeserializeOwned + Default + Clone + Send + Sync + 'static>(
    context: AppContext,
    enabled: Signal<bool>,
    path: Signal<String>,
) -> (ApiResource<T>, Loader) {
    let data = RwSignal::new(T::default());
    let status = LoadStatus {
        loading: RwSignal::new(enabled.get_untracked()),
        error: RwSignal::new(None),
        revision: RwSignal::new(0),
    };
    let loader = Loader::new(
        context,
        enabled,
        path,
        status,
        Rc::new(move |item| {
            let item = item.and_then(|item| item.downcast_ref::<T>());
            data.set(item.cloned().unwrap_or_default());
        }),
        |body| decode_json::<T>(body).map(|item| Rc::new(item) as Rc<dyn Any>),
    );
    let resource = ApiResource {
        data,
        loading: status.loading,
        error: status.error,
        revision: status.revision,
    };
    (resource, loader)
}

/// The signals of an [`ApiResource`] that do not depend on its type.
#[derive(Clone, Copy)]
struct LoadStatus {
    loading: RwSignal<bool>,
    error: RwSignal<Option<ApiError>>,
    revision: RwSignal<u64>,
}

/// Decoded answers by server id and path.
type AnswerCache = BTreeMap<(Option<String>, String), Rc<dyn Any>>;
/// Publishes a decoded item, or the type's default for `None`.
type Show = Rc<dyn Fn(Option<&dyn Any>)>;
type Decode = fn(Value) -> Result<Rc<dyn Any>, ApiError>;

/// The loading routine behind [`use_api_typed_when`]. It knows its type only through `show`
/// and `decode`, so the WASM bundle holds it once instead of once per type.
#[derive(Clone)]
pub(super) struct Loader {
    context: AppContext,
    enabled: Signal<bool>,
    path: Signal<String>,
    status: LoadStatus,
    generation: RwSignal<u64>,
    reads: StoredValue<ResourceReads, LocalStorage>,
    last_epoch: StoredValue<u64>,
    last_server_epoch: StoredValue<u64>,
    cache: StoredValue<AnswerCache, LocalStorage>,
    show: Show,
    decode: Decode,
}

/// A request and the state it was started for.
pub(super) struct LoadRequest {
    ticket: u64,
    revision: u64,
    epoch: u64,
    server_epoch: u64,
    server: Option<String>,
    path: String,
}

impl Loader {
    fn new(
        context: AppContext,
        enabled: Signal<bool>,
        path: Signal<String>,
        status: LoadStatus,
        show: Show,
        decode: Decode,
    ) -> Self {
        Self {
            context,
            enabled,
            path,
            status,
            generation: RwSignal::new(0),
            reads: owned_resource_reads(),
            last_epoch: StoredValue::new(context.session_epoch.get_untracked()),
            last_server_epoch: StoredValue::new(context.server_epoch.get_untracked()),
            cache: StoredValue::new_local(AnswerCache::new()),
            show,
            decode,
        }
    }

    fn run(self) {
        Effect::new(move |_| {
            let Some((job, request)) = self.begin() else {
                return;
            };
            let loader = self.clone();
            spawn_local(async move {
                let work = async {
                    if !loader.is_current(&request) {
                        return None;
                    }
                    Some(ApiClient.get(&request.path).await)
                };
                let Some(Some(answer)) = run_resource_read(job, work).await else {
                    return;
                };
                loader.finish(request, answer);
            });
        });
    }

    /// Reacts to a change of account, server, path, `enabled` or revision, and returns the
    /// request to send, if any.
    pub(super) fn begin(&self) -> Option<(ResourceReadJob, LoadRequest)> {
        let LoadStatus {
            loading,
            error,
            revision,
        } = self.status;
        let epoch = self.context.session_epoch.get();
        let server_epoch = self.context.server_epoch.get();
        let server = self.context.active_server_id.get_untracked();
        let allowed = self.enabled.get();
        let path = self.path.get();
        if self.last_epoch.get_value() != epoch {
            let _ = self.cache.try_update_value(BTreeMap::clear);
            (self.show)(None);
            error.set(None);
            self.last_epoch.set_value(epoch);
            self.last_server_epoch.set_value(server_epoch);
        } else if self.last_server_epoch.get_value() != server_epoch {
            // Remote peers always revalidate fresh server data instead of
            // flashing potentially stale or revoked cached payloads on revisit.
            let cached = if allowed && server.is_none() {
                self.cache
                    .try_with_value(|cache| cache.get(&(server.clone(), path.clone())).cloned())
                    .flatten()
            } else {
                None
            };
            (self.show)(cached.as_deref());
            error.set(None);
            self.last_server_epoch.set_value(server_epoch);
        }
        let revision = revision.get();
        self.generation.update(|g| *g += 1);
        let ticket = self.generation.get_untracked();
        if !allowed || path.trim().is_empty() {
            self.reads.with_value(ResourceReads::cancel);
            let _ = self.cache.try_update_value(|cache| {
                cache.remove(&(server, path));
            });
            (self.show)(None);
            error.set(None);
            loading.set(false);
            return None;
        }
        loading.set(true);
        let job = self.reads.try_update_value(ResourceReads::next)?;
        let request = LoadRequest {
            ticket,
            revision,
            epoch,
            server_epoch,
            server,
            path,
        };
        Some((job, request))
    }

    /// Whether nothing the request depends on has changed since [`begin`](Self::begin).
    pub(super) fn is_current(&self, request: &LoadRequest) -> bool {
        self.generation.try_get_untracked() == Some(request.ticket)
            && self.status.revision.try_get_untracked() == Some(request.revision)
            && self.context.session_epoch.try_get_untracked() == Some(request.epoch)
            && self.context.server_epoch.try_get_untracked() == Some(request.server_epoch)
            && self.enabled.try_get_untracked() == Some(true)
    }

    /// Publishes the answer, unless it came too late. An answer that cannot be read leaves
    /// the last good data in place.
    pub(super) fn finish(&self, request: LoadRequest, answer: Result<Value, ApiError>) {
        if !self.is_current(&request) {
            return;
        }
        let LoadStatus { loading, error, .. } = self.status;
        match answer.and_then(self.decode) {
            Ok(item) => {
                let _ = self.cache.try_update_value(|cache| {
                    cache.insert((request.server, request.path), item.clone());
                });
                (self.show)(Some(&*item));
                error.set(None);
            }
            Err(failure) => {
                if !matches!(failure.code.as_deref(), Some("SERVER_CHANGED" | "ABORTED")) {
                    error.set(Some(failure));
                }
            }
        }
        loading.set(false);
    }
}

pub fn json_rows(value: &Value) -> Vec<Value> {
    json_rows_ref(value).to_vec()
}

/// Borrowing form of `json_rows`: the payload itself when it is an array,
/// otherwise the first array under a known wrapper key, without cloning rows.
pub fn json_rows_ref(value: &Value) -> &[Value] {
    find_rows(value).unwrap_or_default()
}

/// `json_rows_ref` that reports a payload holding no list at all. An empty body, or a
/// known key holding `null`, still counts as an empty list.
pub fn try_json_rows_ref(value: &Value) -> Result<&[Value], ApiError> {
    match find_rows(value) {
        Some(rows) => Ok(rows),
        None if value.is_null()
            || ROW_KEYS
                .iter()
                .any(|key| value.get(key) == Some(&Value::Null)) =>
        {
            Ok(&[])
        }
        None => Err(invalid_response("expected a list")),
    }
}

const ROW_KEYS: [&str; 10] = [
    "items",
    "entries",
    "services",
    "data",
    "results",
    "notifications",
    "actions",
    "nodes",
    "users",
    "quotas",
];

fn find_rows(value: &Value) -> Option<&[Value]> {
    value
        .as_array()
        .or_else(|| ROW_KEYS.iter().find_map(|key| value[*key].as_array()))
        .map(Vec::as_slice)
}
