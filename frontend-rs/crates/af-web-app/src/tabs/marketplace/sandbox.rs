use super::*;
use af_web_core::api::active_server;

fn plugin_sandbox_is_local() -> bool {
    active_server().is_none()
}

/// The plugin rows of a plugins payload: its `plugins` array, or the generic
/// row wrappers. Borrowed, so the tab counts can read the length without a clone.
pub(super) fn plugin_rows_ref(data: &Value) -> &[Value] {
    data["plugins"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| json_rows_ref(data))
}

pub(super) fn message_value(value: JsValue) -> Result<Value, String> {
    js_sys::JSON::stringify(&value)
        .map_err(|_| "Invalid plugin message".into())
        .and_then(|s| serde_json::from_str(&String::from(s)).map_err(|e| e.to_string()))
}
fn proxy_error(plugin_id: &str, request_id: Value, status: u16, error: &str) -> Value {
    json!({"type":"AF_PLUGIN_PROXY_RESPONSE","pluginId":plugin_id,"requestId":request_id,"ok":false,"status":status,"error":error})
}

/// HTML sandboxing gives `sandbox="allow-scripts"` frames an opaque origin,
/// serialized as `"null"`, so postMessage must use `"*"` to address them.
/// Replies go only to this frame's Window. The listener checks both that opaque
/// origin and strict `event.source == iframe.contentWindow` identity before
/// accepting requests, then validates the plugin ID and proxies scoped API calls.
pub(super) fn post_plugin(frame: &web_sys::Window, value: Value) {
    if let Ok(value) = js_sys::JSON::parse(&value.to_string()) {
        let _ = frame.post_message(&value, "*");
    }
}
#[component]
pub(super) fn PluginCatalog(resource: ApiResource) -> impl IntoView {
    let context = app();
    let mounted = RwSignal::new(None::<Value>);
    let sandbox = RwSignal::new(false);
    let busy = RwSignal::new(String::new());
    let toggle_ticket = RwSignal::new(0u64);
    let content_height = RwSignal::new(360u32);
    let iframe = NodeRef::<leptos::html::Iframe>::new();
    let in_flight = Rc::new(Cell::new(0usize));
    let listener = StoredValue::new_local(None::<EventListener>);
    if let Some(window) = web_sys::window() {
        listener.set_value(Some(EventListener::new(&window,"message",move|event|{
            if !plugin_sandbox_is_local() || !sandbox.get_untracked(){return;}
            let Some(event)=event.dyn_ref::<web_sys::MessageEvent>()else{return;};
            let Some(frame)=iframe.get().and_then(|iframe|iframe.content_window())else{return;};
            if event.origin() != "null" || !event.source().is_some_and(|source|js_sys::Object::is(&source,&frame)){return;}
            let data=event.data();
            let Ok(message)=message_value(data.clone())else{return;};
            let Some(plugin)=mounted.get_untracked()else{return;};
            if message["pluginId"]!=plugin["id"]{return;}
            let id=field(&plugin,&["id"]);
            if message["type"] == "AF_PLUGIN_SIZE" {
                if let Some(height) = message["height"].as_u64() {
                    content_height.set(height.clamp(120, 1600) as u32);
                }
                return;
            }
            if message["type"]=="AF_PLUGIN_READY"{
                post_plugin(&frame, json!({
                    "type": "AF_PLUGIN_INIT",
                    "pluginId": id,
                    "theme": context.theme.get_untracked(),
                    "locale": context.locale.get_untracked(),
                    "capabilities": plugin["capabilities"],
                    "scopes": plugin["granted_scopes"]
                }));
                return;
            }
            if message["type"]!="AF_PLUGIN_PROXY_REQUEST"{return;}
            let request_id=message.get("requestId").cloned().unwrap_or(Value::Null);
            let path=message["path"].as_str().unwrap_or_default().trim_start_matches('/');
            let method=message["method"].as_str().unwrap_or("GET").to_ascii_uppercase();
            if path.contains("..")||path.contains(['\\','%','?','#',':'])||path.chars().any(char::is_control){
                post_plugin(&frame,proxy_error(&id,request_id,400,"Invalid proxy path"));return;
            }
            if !matches!(method.as_str(),"GET"|"POST"|"PUT"|"DELETE"){
                post_plugin(&frame,proxy_error(&id,request_id,405,"Unsupported HTTP method"));return;
            }
            let endpoint=format!("/api/v1/auth/plugins/{}/proxy{}",js_sys::encode_uri_component(&id),if path.is_empty(){String::new()}else{format!("/{path}")});
            let body=if matches!(method.as_str(),"POST"|"PUT") {
                match js_sys::Reflect::get(&data,&JsValue::from_str("body")) {
                    Ok(value) if !value.is_null() && !value.is_undefined() => match message_value(value) {
                        Ok(body) => Some(body),
                        Err(error) => {post_plugin(&frame,proxy_error(&id,request_id,400,&error));return;}
                    },
                    _ => None,
                }
            } else { None };
            let Some(permit)=InFlightRequest::acquire(&in_flight) else {
                post_plugin(&frame,proxy_error(&id,request_id,429,"Too many concurrent plugin requests"));return;
            };
            spawn_local(async move{
                let _permit=permit;
                if !plugin_sandbox_is_local(){return;}
                let reply=match ApiClient.request(&endpoint,&method,body.as_ref()).await{
                    Ok(payload)=>json!({"type":"AF_PLUGIN_PROXY_RESPONSE","pluginId":id,"requestId":request_id,"ok":true,"status":200,"payload":payload}),
                    Err(e)=>proxy_error(&id,request_id,e.status,&e.message),
                };
                if plugin_sandbox_is_local() && mounted.try_with_untracked(|p|p.as_ref().is_some_and(|p|p["id"]==id)).unwrap_or(false)&&sandbox.try_get_untracked()==Some(true){post_plugin(&frame,reply);}
            });
        })));
    }
    on_cleanup(move || listener.set_value(None));
    Effect::new(move |_| {
        if !sandbox.get() {
            mounted.set(None);
        }
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        if context.is_remote()
            || !context.can_read_area(PeerArea::Services)
            || sandbox.get_untracked()
        {
            sandbox.set(false);
            mounted.set(None);
        }
    });
    Effect::new(move |_| {
        let data = resource.data.get();
        if let Some(plugin) = mounted.get_untracked() {
            if data["plugins"].as_array().is_some_and(|plugins| {
                !plugins
                    .iter()
                    .any(|p| p["id"] == plugin["id"] && p["enabled"] == true)
            }) {
                sandbox.set(false);
            }
        }
    });
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Services);
        toggle_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        busy.set(String::new());
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Services) {
            toggle_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
            busy.set(String::new());
        }
    });
    let can_read_services = Signal::derive(move || context.can_read_area(PeerArea::Services));
    let plugin_rows =
        Signal::derive(move || resource.data.with(|data| plugin_rows_ref(data).to_vec()));
    let toggle = move |plugin: Value| {
        if !context.is_admin_untracked()
            || !context.can_write_area_untracked(PeerArea::Services)
            || !busy.get_untracked().is_empty()
        {
            return;
        }
        toggle_ticket.update(|ticket| *ticket = ticket.wrapping_add(1));
        let ticket = toggle_ticket.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Services,
            true,
            true,
            toggle_ticket,
            ticket,
        );
        let id = field(&plugin, &["id"]);
        let action = if plugin["enabled"] == true {
            "stop"
        } else {
            "start"
        };
        busy.set(id.clone());
        let mut busy_guard =
            crate::tabs::busy::ValueBusyGuard::for_generation(busy, toggle_ticket, ticket);
        spawn_local(async move {
            let result = ApiClient
                .post(
                    &format!(
                        "/api/v1/admin/plugins/{}/control",
                        js_sys::encode_uri_component(&id)
                    ),
                    Some(&json!({"action":action})),
                )
                .await;
            if busy.is_disposed() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok(_) => {
                    if context.can_read_area_untracked(PeerArea::Services) {
                        resource.refresh();
                    }
                }
                Err(e) => context.toast(tt(context, &e.message), true),
            }
        });
    };
    view! {
        <section
            data-testid="installed-plugins-section"
            class="af-section af-mkt-plugins"
        >
            <div class="af-v2-section-head af-mkt-plugins-head">
                <h2>
                    {move || tt(context, "Marketplace.installedPlugins")}
                </h2>
                <div class="af-v2-tools af-actions af-mkt-plugins-actions">
                    <button
                        type="button"
                        class="af-v2-btn"
                        data-variant="ghost"
                        disabled=move || resource.loading.get() || !can_read_services.get()
                        title=move || {
                            context
                                .area_block_reason(PeerArea::Services, false)
                                .unwrap_or_default()
                        }
                        on:click=move |_| {
                            if context.can_read_area_untracked(PeerArea::Services) {
                                resource.refresh();
                            }
                        }
                        aria-label=move || tt(context, "Refresh Plugins")
                    >
                        <Icon name=IconName::RefreshCw />
                        {move || tt(context, "Common.refresh")}
                    </button>
                </div>
            </div>
            <Show when=move || !can_read_services.get()>
                <div
                    role="status"
                    class="af-v2-callout"
                    data-tone="warn"
                >
                    <div class="af-mkt-callout-row">
                        <Icon name=IconName::ShieldAlert class="af-mkt-callout-icon" />
                        <span>
                            {move || {
                                context
                                    .area_block_reason(PeerArea::Services, false)
                                    .unwrap_or_default()
                            }}
                        </span>
                    </div>
                </div>
            </Show>
            <Show when=move || resource.error.get().is_some()>
                <div role="alert" class="af-v2-callout" data-tone="bad">
                    <div class="af-mkt-callout-row">
                        <Icon name=IconName::CircleAlert class="af-mkt-callout-icon" />
                        <span>{move || resource.error.get().map(|e| tt(context, &e.message))}</span>
                    </div>
                </div>
            </Show>
            {move || {
                resource
                    .data
                    .with(|data| data["rejected"].as_array().cloned().unwrap_or_default())
                    .into_iter()
                    .map(|item| {
                        view! {
                            <div role="status" class="af-v2-callout" data-tone="warn">
                                <div class="af-mkt-callout-row">
                                    <Icon name=IconName::CircleAlert class="af-mkt-callout-icon" />
                                    <span>
                                        {move || tt_with(context, "Rejected manifest {id}: {reason}", &[("id", &(field(&item, &["id"])).to_string()), ("reason", &(field(&item, &["error"])).to_string())])}
                                    </span>
                                </div>
                            </div>
                        }
                    })
                    .collect_view()
            }}
            <div
                class="af-mkt-grid"
                class=("hidden", move || plugin_rows.with(Vec::is_empty))
            >
                {move || {
                    plugin_rows
                        .get()
                        .into_iter()
                        .map(|plugin| {
                            let id = field(&plugin, &["id"]);
                            let name = field(&plugin, &["name", "id"]);
                            let enabled = plugin["enabled"] == true;
                            let control = plugin.clone();
                            let open_plugin = plugin.clone();
                            let menu_name = name.clone();
                            let title_name = name.clone();
                            let toggle_testid = format!("toggle-plugin-{id}");
                            let description = field(&plugin, &["description"]);
                            let meta = [id.clone(), field(&plugin, &["version"])]
                                .into_iter()
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · ");
                            let toggle_button = view! {
                                <button
                                    type="button"
                                    data-testid=toggle_testid
                                    class=if enabled {
                                        "af-btn"
                                    } else {
                                        "af-v2-btn af-v2-btn--sm"
                                    }
                                    data-tone=if enabled { "danger" } else { "accent" }
                                    disabled=move || {
                                        !busy.get().is_empty() || resource.loading.get()
                                            || !context.is_admin()
                                            || !context.can_write_area(crate::state::PeerArea::Services)
                                    }
                                    title=move || {
                                        context
                                            .area_block_reason(crate::state::PeerArea::Services, true)
                                            .unwrap_or_default()
                                    }
                                    on:click=move |_| toggle(control.clone())
                                >
                                    <Icon name=if enabled { IconName::Square } else { IconName::Play } />
                                    {move || tt(
                                        context,
                                        if enabled { "Stop" } else { "Start" },
                                    )}
                                </button>
                            };
                            view! {
                                <article
                                    data-testid=format!("plugin-card-{id}")
                                    class="af-v2-panel af-mkt-card"
                                >
                                    <div class="af-mkt-card-head af-mkt-plugin-head">
                                        <span class="af-v2-logo-fallback af-v2-logo--lg" aria-hidden="true">
                                            <Icon name=IconName::Puzzle />
                                        </span>
                                        <div class="af-mkt-card-title-group">
                                            <h3 class="af-mkt-card-title" title=title_name>{name}</h3>
                                            <p class="af-mkt-card-cat af-mkt-plugin-meta">{meta}</p>
                                        </div>
                                        <span class="af-mkt-plugin-status">
                                            <Badge
                                                label=if !enabled {
                                                    "Stopped"
                                                } else if plugin["healthy"] == true {
                                                    "Healthy"
                                                } else {
                                                    "Degraded"
                                                }
                                                tone=if !enabled {
                                                    "muted"
                                                } else if plugin["healthy"] == true {
                                                    "success"
                                                } else {
                                                    "warning"
                                                }
                                            />
                                        </span>
                                    </div>
                                    <p class="af-mkt-desc">
                                        {move || tt(context, &description)}
                                    </p>
                                    <div class="af-mkt-scopes-block">
                                        <p class="af-mkt-scopes-lbl">{move || tt(context, "Granted scopes")}</p>
                                        <div class="af-mkt-scopes">
                                            {plugin["granted_scopes"]
                                                .as_array()
                                                .into_iter()
                                                .flatten()
                                                .map(|scope| {
                                                    let method = field(scope, &["method"]);
                                                    // A break opportunity after each "/" lets a long route
                                                    // wrap between path segments; <wbr> adds no text, so the
                                                    // text content and accessible name stay the route itself.
                                                    let route = field(scope, &["route"])
                                                        .split_inclusive('/')
                                                        .map(|segment| {
                                                            let slash = segment.ends_with('/');
                                                            view! {
                                                                {segment.to_string()}
                                                                {slash.then(|| view! { <wbr /> })}
                                                            }
                                                        })
                                                        .collect_view();
                                                    view! {
                                                        // One inline-block box per scope: a long route wraps
                                                        // inside its own fill instead of painting a second chip.
                                                        <span class="af-mkt-scope">
                                                            <b class="af-mkt-scope-method">{method}</b>
                                                            {" "}
                                                            {route}
                                                        </span>
                                                    }
                                                })
                                                .collect_view()}
                                        </div>
                                    </div>
                                    <div class="af-actions af-mkt-card-foot">
                                        {if enabled {
                                            view! {
                                                <button
                                                    type="button"
                                                    data-testid=format!("open-plugin-ui-{id}")
                                                    class="af-v2-btn af-v2-btn--sm"
                                                    data-tone="accent"
                                                    disabled=move || {
                                                        context.is_remote() || !plugin_sandbox_is_local()
                                                    }
                                                    title=move || {
                                                        if context.is_remote() {
                                                            tt(context, "PeerSwitch.localOnlyControl")
                                                        } else {
                                                            String::new()
                                                        }
                                                    }
                                                    on:click=move |_| {
                                                        if !context.is_remote_untracked() && plugin_sandbox_is_local() {
                                                            content_height.set(360);
                                                            mounted.set(Some(open_plugin.clone()));
                                                            sandbox.set(true);
                                                        }
                                                    }
                                                >
                                                    <Icon name=IconName::ExternalLink />
                                                    {move || tt(context, "Open UI")}
                                                </button>
                                                <ActionMenu label=Signal::derive(move || {
                                                    tt_with(context, "More actions for {name}", &[("name", &menu_name)])
                                                })>
                                                    {toggle_button}
                                                </ActionMenu>
                                            }.into_any()
                                        } else {
                                            toggle_button.into_any()
                                        }}
                                    </div>
                                </article>
                            }
                        })
                        .collect_view()
                }}
            </div>
            <Show when=move || {
                can_read_services.get()
                    && !resource.loading.get()
                    && resource.error.get().is_none()
                    && plugin_rows.with(Vec::is_empty)
            }>
                <div class="af-v2-panel af-v2-empty af-mkt-empty-plugins" role="status">
                    <span class="af-v2-empty-icon" aria-hidden="true">
                        <Icon name=IconName::Puzzle />
                    </span>
                    <p class="af-mkt-empty-plugins-text">{move || tt(context, "No installed plugins")}</p>
                </div>
            </Show>
            <Modal open=sandbox title=Signal::derive(move || mounted.with(|plugin| {
                plugin.as_ref().map(|p| tt_with(context, "Plugin Sandbox: {name}", &[("name", &field(p, &["name", "id"]))]))
                    .unwrap_or_else(|| tt(context, "Plugin Sandbox"))
            }))>
                {move || {
                    if context.is_remote() || !plugin_sandbox_is_local() {
                        return None;
                    }
                    mounted
                        .get()
                        .map(|plugin| {
                            let sandbox_name = field(&plugin, &["name", "id"]);
                            view! {
                                <iframe
                                    node_ref=iframe
                                    data-testid="plugin-sandbox-iframe"
                                    sandbox="allow-scripts"
                                    referrerpolicy="no-referrer"
                                    title=move || tt_with(context, "Plugin Sandbox: {name}", &[("name", &sandbox_name)])
                                    src=format!(
                                        "/api/v1/auth/plugins/{}/ui",
                                        js_sys::encode_uri_component(&field(&plugin, &["id"])),
                                    )
                                    height=move || content_height.get().to_string()
                                    class="af-plugin-frame"
                                ></iframe>
                            }
                        })
                }}
            </Modal>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_sandbox_is_available_only_on_the_local_server() {
        use af_web_core::api::set_active_server;

        assert!(plugin_sandbox_is_local());
        set_active_server(Some("media-2".into()));
        let available_on_peer = plugin_sandbox_is_local();
        set_active_server(None);
        assert!(!available_on_peer);
        assert!(plugin_sandbox_is_local());
    }

    #[test]
    fn plugin_rows_prefer_the_plugins_array_then_the_generic_wrappers() {
        let listed = json!({"plugins": [{"id": "a"}, {"id": "b"}], "items": [{"id": "x"}]});
        assert_eq!(plugin_rows_ref(&listed).len(), 2);
        assert_eq!(plugin_rows_ref(&listed)[0]["id"], "a");
        let wrapped = json!({"items": [{"id": "x"}]});
        assert_eq!(plugin_rows_ref(&wrapped), json_rows(&wrapped).as_slice());
        let bare = json!([{"id": "y"}]);
        assert_eq!(plugin_rows_ref(&bare), json_rows(&bare).as_slice());
        assert!(plugin_rows_ref(&Value::Null).is_empty());
    }

    #[test]
    fn proxy_failures_preserve_request_identity_and_status() {
        for request_id in [Value::Null, json!("request-a"), json!(17)] {
            for status in [400, 405, 429, 503] {
                let reply =
                    proxy_error("inspector", request_id.clone(), status, "Rejected request");
                assert_eq!(
                    reply,
                    json!({
                        "type": "AF_PLUGIN_PROXY_RESPONSE", "pluginId": "inspector",
                        "requestId": request_id, "ok": false, "status": status,
                        "error": "Rejected request"
                    })
                );
            }
        }
    }
}
