//! Dedicated worker dispatch, shared by the browser entry point and native tests.
use af_web_core::worker::{execute_worker_request, WorkerEnvelope, WorkerRequest, WorkerResponse};

pub fn dispatch(request: WorkerEnvelope<WorkerRequest>) -> WorkerEnvelope<WorkerResponse> {
    WorkerEnvelope {
        id: request.id,
        message: execute_worker_request(request.message),
    }
}

#[cfg(target_arch = "wasm32")]
pub fn start() {
    use wasm_bindgen::{closure::Closure, JsCast, JsValue};
    // Without a hook a panic only reads "unreachable executed". The abort that
    // follows reaches the page as an error event, and the pool replaces the worker.
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&info.to_string()));
    }));
    let global = js_sys::global().unchecked_into::<web_sys::DedicatedWorkerGlobalScope>();
    let scope = global.clone();
    let handler =
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |event: web_sys::MessageEvent| {
            let data = event.data();
            let kind = js_sys::Reflect::get(&data, &"type".into())
                .ok()
                .and_then(|kind| kind.as_string());
            let response = if matches!(
                kind.as_deref(),
                Some("Sha256ChunkTransfer" | "Sha256BatchTransfer")
            ) {
                let Some(id) = js_sys::Reflect::get(&data, &"id".into())
                    .ok()
                    .and_then(|id| id.as_f64())
                    .filter(|id| {
                        id.is_finite()
                            && *id >= 0.0
                            && *id <= 9_007_199_254_740_991.0
                            && id.fract() == 0.0
                    })
                else {
                    return;
                };
                let message = if kind.as_deref() == Some("Sha256BatchTransfer") {
                    match js_sys::Reflect::get(&data, &"buffers".into())
                        .and_then(|value| value.dyn_into::<js_sys::Array>())
                        .and_then(|buffers| {
                            buffers
                                .iter()
                                .map(|buffer| {
                                    buffer
                                        .dyn_into::<js_sys::ArrayBuffer>()
                                        .map(|buffer| js_sys::Uint8Array::new(&buffer))
                                })
                                .collect::<Result<Vec<_>, JsValue>>()
                        }) {
                        Ok(chunks) => {
                            let (hashes, combined) =
                                af_web_core::worker::sha256_array_batch(&chunks);
                            WorkerResponse::HashBatch { hashes, combined }
                        }
                        Err(_) => WorkerResponse::Error {
                            message: "Expected transferred ArrayBuffers".into(),
                        },
                    }
                } else {
                    match js_sys::Reflect::get(&data, &"buffer".into())
                        .and_then(|buffer| buffer.dyn_into::<js_sys::ArrayBuffer>())
                    {
                        Ok(buffer) => WorkerResponse::Hash {
                            hex: af_web_core::worker::sha256_array(&js_sys::Uint8Array::new(
                                &buffer,
                            )),
                        },
                        Err(_) => WorkerResponse::Error {
                            message: "Expected a transferred ArrayBuffer".into(),
                        },
                    }
                };
                WorkerEnvelope {
                    id: id as u64,
                    message,
                }
            } else {
                let Ok(request) =
                    serde_wasm_bindgen::from_value::<WorkerEnvelope<WorkerRequest>>(data)
                else {
                    return;
                };
                dispatch(request)
            };
            if let Ok(value) = serde_wasm_bindgen::to_value(&response) {
                let _ = scope.post_message(&value);
            }
        });
    global.set_onmessage(Some(handler.as_ref().unchecked_ref()));
    handler.forget(); // Worker owns the listener until Worker::terminate.
    let _ = global.post_message(&JsValue::from_str("af-worker-ready"));
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;

    fn run(message: WorkerRequest) -> WorkerResponse {
        let response = dispatch(WorkerEnvelope { id: 73, message });
        assert_eq!(response.id, 73, "dispatch must preserve the routing ID");
        response.message
    }
    #[test]
    fn dispatch_csv_and_json_exports_keep_content_and_mime() {
        let rows = vec![BTreeMap::from([(
            "name".into(),
            "=danger(\"quoted\")".into(),
        )])];
        assert!(
            matches!(run(WorkerRequest::BuildExportPayload { rows: rows.clone(), format: "csv".into() }),
            WorkerResponse::Export { content, mime, extension } if content.contains("'=danger(\"\"quoted\"\")") && mime.starts_with("text/csv") && extension == "csv")
        );
        assert!(
            matches!(run(WorkerRequest::BuildExportPayload { rows, format: "json".into() }),
            WorkerResponse::Export { content, mime, extension } if content.contains("name") && content.contains("danger") && mime == "application/json" && extension == "json")
        );
        assert!(matches!(
            run(WorkerRequest::BuildExportPayload {
                rows: vec![],
                format: "exe".into()
            }),
            WorkerResponse::Error { .. }
        ));
    }
}
