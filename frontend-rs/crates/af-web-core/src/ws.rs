use crate::api::{ApiError, INVALID_RESPONSE};
pub use crate::models::api_services::LogStreamFilter;
use crate::models::api_services::{LogStreamEntry, ServiceInventory, ServicesUpdate};
use crate::models::live_events::LiveEvent;
use crate::models::{api_session::WsTicket, SystemMetrics};
use serde::{de::IgnoredAny, Deserialize, Serialize};
use serde_json::Value;

pub const HEARTBEAT_INTERVAL_MS: u64 = 30_000;
pub const PONG_TIMEOUT_MS: u64 = 10_000;
pub const POLL_INTERVAL_MS: u64 = 5_000;
pub const CONNECT_DEADLINE_MS: u64 = 8_000;
pub const MAX_FAILURES_BEFORE_POLLING: u32 = 3;
pub const MAX_FAILURES: u32 = MAX_FAILURES_BEFORE_POLLING;

const TELEMETRY_WS_TICKET_PATH: &str = "/api/v1/auth/ws/ticket";
const TELEMETRY_WS_PATH: &str = "/api/v1/auth/ws";
pub const FALLBACK_METRICS_PATH: &str = "/api/v1/auth/system/metrics";
pub const FALLBACK_SERVICES_PATH: &str = "/api/v1/auth/services";

pub fn fallback_poll_paths(can_poll_services: bool) -> &'static [&'static str] {
    if can_poll_services {
        &[FALLBACK_METRICS_PATH, FALLBACK_SERVICES_PATH]
    } else {
        &[FALLBACK_METRICS_PATH]
    }
}

/// True while the tab is in the background or its window is minimised.
pub fn tab_is_hidden() -> bool {
    web_sys::window()
        .and_then(|window| window.document())
        .is_some_and(|document| document.hidden())
}

fn telemetry_ticket_path() -> String {
    crate::api::api_url(TELEMETRY_WS_TICKET_PATH)
}

fn telemetry_socket_path() -> String {
    crate::api::api_url(TELEMETRY_WS_PATH)
}

fn ws_protocol(location_protocol: &str) -> &'static str {
    if location_protocol == "https:" {
        "wss"
    } else {
        "ws"
    }
}

#[derive(Clone, Debug)]
pub enum TransportEvent {
    State(ConnectionState),
    Metrics(Box<SystemMetrics>),
    Services(ServiceInventory),
    /// The server sent live data that this dashboard cannot read.
    Unreadable {
        reason: String,
        /// It had a services list. The server does not repeat one that did not change.
        services: bool,
    },
    /// Every other message from the server.
    Live(LiveEvent),
}

/// Why `text` could not be read as a live event, or `None` when it is not one at all.
fn unreadable_event(text: &str, error: serde_json::Error) -> Option<String> {
    let frame: Value = serde_json::from_str(text).ok()?;
    frame["type"].is_string().then(|| error.to_string())
}

/// Whether `text` is a metrics update with a services list, readable or not.
fn has_services_list(text: &str) -> bool {
    matches!(
        serde_json::from_str::<LiveEvent<IgnoredAny, IgnoredAny>>(text),
        Ok(LiveEvent::Metrics { data }) if matches!(data.services, ServicesUpdate::List(_))
    )
}

fn read_telemetry_frame(text: &str, emit: impl Fn(TransportEvent)) {
    match serde_json::from_str::<LiveEvent>(text) {
        Ok(LiveEvent::Metrics { data }) => {
            // Only a list replaces the last one. A server up to 4.1.0 also sends null
            // when it has not read its services yet, so null must not empty it either.
            if let ServicesUpdate::List(services) = data.services {
                emit(TransportEvent::Services(services));
            }
            emit(TransportEvent::Metrics(Box::new(data.system)));
        }
        Ok(LiveEvent::Unknown) => {}
        Ok(event) => emit(TransportEvent::Live(event)),
        Err(error) => {
            if let Some(reason) = unreadable_event(text, error) {
                emit(TransportEvent::Unreadable {
                    reason,
                    services: has_services_list(text),
                });
            }
        }
    }
}

/// The event for polled metrics or services. A failed request is not reported here: the
/// connection state already shows it.
fn polled<T>(
    response: Result<T, ApiError>,
    services: bool,
    event: impl FnOnce(T) -> TransportEvent,
) -> Option<TransportEvent> {
    match response {
        Ok(data) => Some(event(data)),
        Err(error) if error.code.as_deref() == Some(INVALID_RESPONSE) => {
            Some(TransportEvent::Unreadable {
                reason: error.message,
                services,
            })
        }
        Err(_) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogStreamState {
    Connecting,
    Connected,
    Reconnecting,
    Fallback,
    Closed,
}

#[derive(Clone, Debug)]
pub enum LogStreamEvent {
    State(LogStreamState),
    Entry(LogStreamEntry),
    /// A log line that this dashboard cannot read, for this reason.
    Unreadable(String),
    Closed {
        code: u16,
        reason: String,
    },
}

pub fn logs_socket_path() -> String {
    crate::api::api_url("/api/v1/auth/ws/logs")
}

pub fn build_logs_ws_url(location_protocol: &str, host: &str, ticket: &str) -> String {
    build_ws_url(location_protocol, host, &logs_socket_path(), ticket)
}

fn read_log_frame(text: &str) -> Option<LogStreamEvent> {
    match serde_json::from_str::<LiveEvent>(text) {
        Ok(LiveEvent::LogEntry { data }) => Some(LogStreamEvent::Entry(data)),
        Ok(_) => None,
        Err(error) => unreadable_event(text, error).map(LogStreamEvent::Unreadable),
    }
}

fn build_ws_url(location_protocol: &str, host: &str, resolved_path: &str, ticket: &str) -> String {
    let protocol = ws_protocol(location_protocol);
    let encoded_ticket = crate::api::percent_encode_header_component(ticket);
    let (without_fragment, fragment) = match resolved_path.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (resolved_path, None),
    };
    let sep = if without_fragment.contains('?') {
        '&'
    } else {
        '?'
    };
    match fragment {
        Some(frag) => {
            format!("{protocol}://{host}{without_fragment}{sep}ticket={encoded_ticket}#{frag}")
        }
        None => format!("{protocol}://{host}{without_fragment}{sep}ticket={encoded_ticket}"),
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ConnectionState {
    #[default]
    Connecting,
    Connected,
    Reconnecting,
    Fallback,
    Offline,
}
impl ConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "API Connected",
            Self::Connecting => "Reconnecting",
            Self::Reconnecting => "Retrying",
            Self::Fallback => "Degraded Polling",
            Self::Offline => "Offline",
        }
    }
}
pub fn backoff_delay(attempt: u32, random: f64) -> u64 {
    let base = 1000.0 * 2f64.powi(attempt.min(30) as i32);
    let random = if random.is_finite() {
        random.clamp(0.0, 1.0)
    } else {
        0.5
    };
    (base * (0.8 + random * 0.4)).min(30_000.0).round() as u64
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportAction {
    Connect,
    Poll,
    SendPing,
    CloseZombie,
}
#[derive(Clone, Debug)]
pub struct ConnectionEngine {
    pub state: ConnectionState,
    pub failures: u32,
    pub disabled: bool,
    reconnect_at: u64,
    connect_deadline_at: u64,
    poll_at: u64,
    ping_at: u64,
    pong_deadline: Option<u64>,
}
impl ConnectionEngine {
    pub fn new(disabled: bool) -> Self {
        Self {
            state: if disabled {
                ConnectionState::Fallback
            } else {
                ConnectionState::Connecting
            },
            failures: 0,
            disabled,
            reconnect_at: 0,
            connect_deadline_at: u64::MAX,
            poll_at: 0,
            ping_at: 0,
            pong_deadline: None,
        }
    }
    pub fn connecting(&mut self, now: u64) {
        self.state = ConnectionState::Connecting;
        self.reconnect_at = u64::MAX;
        self.connect_deadline_at = now.saturating_add(CONNECT_DEADLINE_MS);
    }
    pub fn poll_connect_timeout(&mut self, now_ms: u64) -> bool {
        self.poll_connect_timeout_with_jitter(now_ms, 0.5)
    }
    fn poll_connect_timeout_with_jitter(&mut self, now_ms: u64, random: f64) -> bool {
        if self.state == ConnectionState::Connecting && now_ms >= self.connect_deadline_at {
            self.failed(now_ms, random);
            return true;
        }
        false
    }
    pub fn opened(&mut self, now: u64) {
        self.state = ConnectionState::Connected;
        self.connect_deadline_at = u64::MAX;
        self.failures = 0;
        self.ping_at = now + HEARTBEAT_INTERVAL_MS;
        self.pong_deadline = None;
    }
    pub fn received(&mut self) {
        self.pong_deadline = None;
    }
    pub fn failed(&mut self, now: u64, random: f64) {
        self.failures = self.failures.saturating_add(1);
        self.connect_deadline_at = u64::MAX;
        self.pong_deadline = None;
        self.state = if self.failures >= MAX_FAILURES || self.disabled {
            ConnectionState::Fallback
        } else {
            ConnectionState::Reconnecting
        };
        self.reconnect_at = now.saturating_add(if self.state == ConnectionState::Fallback {
            backoff_delay(self.failures.saturating_sub(1).max(5), random)
        } else {
            backoff_delay(self.failures - 1, random)
        });
        self.poll_at = now;
    }
    /// A background tab stays connected, or keeps trying to, because that is how
    /// notifications arrive. It does not poll. A poll that became due meanwhile is
    /// returned by the first tick after the tab is visible again.
    pub fn tick(&mut self, now: u64, visible: bool) -> Vec<TransportAction> {
        let mut actions = Vec::new();
        if self.state == ConnectionState::Offline {
            return actions;
        }
        if self.state == ConnectionState::Connected {
            if self.pong_deadline.is_some_and(|deadline| now >= deadline) {
                self.pong_deadline = None;
                actions.push(TransportAction::CloseZombie);
            } else if now >= self.ping_at {
                self.ping_at = now + HEARTBEAT_INTERVAL_MS;
                self.pong_deadline = Some(now + PONG_TIMEOUT_MS);
                actions.push(TransportAction::SendPing);
            }
        } else {
            if !self.disabled && now >= self.reconnect_at {
                self.connecting(now);
                actions.push(TransportAction::Connect);
            }
            if visible
                && (self.state == ConnectionState::Fallback || self.failures >= MAX_FAILURES)
                && now >= self.poll_at
            {
                self.poll_at = now.saturating_add(POLL_INTERVAL_MS);
                actions.push(TransportAction::Poll);
            }
        }
        actions
    }
    pub fn stop(&mut self) {
        self.state = ConnectionState::Offline;
        self.connect_deadline_at = u64::MAX;
        self.pong_deadline = None;
    }
}

mod browser {
    use super::*;
    use crate::api::ApiClient;
    use futures::future::{AbortHandle, Abortable};
    use gloo_events::EventListener;
    use gloo_timers::callback::Interval;
    use std::{
        cell::{Cell, RefCell},
        rc::{Rc, Weak},
    };
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::spawn_local;
    struct Inner {
        engine: RefCell<ConnectionEngine>,
        socket: RefCell<Option<web_sys::WebSocket>>,
        listeners: RefCell<Vec<EventListener>>,
        callback: Rc<dyn Fn(TransportEvent)>,
        can_poll_services: Rc<dyn Fn() -> bool>,
        connecting: Cell<bool>,
        polling: Cell<bool>,
        stopped: Cell<bool>,
        generation: Cell<u64>,
        origin_auth_epoch: u64,
        origin_server_epoch: u64,
        ticket_abort: RefCell<Option<AbortHandle>>,
    }
    fn now() -> u64 {
        js_sys::Date::now() as u64
    }
    fn is_current(inner: &Inner) -> bool {
        !inner.stopped.get()
            && crate::api::current_auth_epoch() == inner.origin_auth_epoch
            && crate::api::current_server_epoch() == inner.origin_server_epoch
    }
    fn stop_if_stale(inner: &Inner) -> bool {
        if is_current(inner) {
            return false;
        }
        if !inner.stopped.replace(true) {
            invalidate_attempt(inner);
            inner.engine.borrow_mut().stop();
        }
        true
    }
    fn emit_state(inner: &Inner) {
        if is_current(inner) {
            (inner.callback)(TransportEvent::State(inner.engine.borrow().state));
        }
    }
    fn invalidate_attempt(inner: &Inner) {
        inner.connecting.set(false);
        inner.generation.set(inner.generation.get().wrapping_add(1));
        if let Some(abort) = inner.ticket_abort.borrow_mut().take() {
            abort.abort();
        }
        inner.listeners.borrow_mut().clear();
        if let Some(socket) = inner.socket.borrow_mut().take() {
            let _ = socket.close();
        }
    }
    fn expire_connect_attempt(inner: &Inner, generation: u64) {
        if stop_if_stale(inner) || inner.generation.get() != generation {
            return;
        }
        let expired = inner
            .engine
            .borrow_mut()
            .poll_connect_timeout_with_jitter(now(), js_sys::Math::random());
        if expired {
            invalidate_attempt(inner);
            emit_state(inner);
        }
    }
    fn arm_connect_deadline(inner: &Rc<Inner>, generation: u64) {
        inner.engine.borrow_mut().connecting(now());
        let weak = Rc::downgrade(inner);
        spawn_local(async move {
            gloo_timers::future::TimeoutFuture::new(CONNECT_DEADLINE_MS as u32).await;
            if let Some(inner) = weak.upgrade() {
                expire_connect_attempt(&inner, generation);
            }
        });
    }
    fn failed(inner: &Inner) {
        if stop_if_stale(inner) {
            return;
        }
        invalidate_attempt(inner);
        inner
            .engine
            .borrow_mut()
            .failed(now(), js_sys::Math::random());
        emit_state(inner);
    }
    fn poll(inner: Rc<Inner>) {
        if inner.polling.replace(true) || stop_if_stale(&inner) {
            inner.polling.set(false);
            return;
        }
        let generation = inner.generation.get();
        let poll_services =
            fallback_poll_paths((inner.can_poll_services)()).contains(&FALLBACK_SERVICES_PATH);
        spawn_local(async move {
            let (metrics, services) =
                futures::join!(ApiClient.get_typed(FALLBACK_METRICS_PATH), async {
                    if poll_services {
                        Some(ApiClient.get_typed(FALLBACK_SERVICES_PATH).await)
                    } else {
                        None
                    }
                });
            if !stop_if_stale(&inner)
                && inner.generation.get() == generation
                && inner.engine.borrow().state != ConnectionState::Connected
            {
                let metrics = polled(metrics, false, |metrics| {
                    TransportEvent::Metrics(Box::new(metrics))
                });
                let services =
                    services.and_then(|body| polled(body, true, TransportEvent::Services));
                for event in metrics.into_iter().chain(services) {
                    (inner.callback)(event);
                }
            }
            inner.polling.set(false);
        });
    }
    fn connect(inner: Rc<Inner>) {
        if stop_if_stale(&inner) || inner.connecting.replace(true) {
            return;
        }
        let generation = inner.generation.get().wrapping_add(1);
        inner.generation.set(generation);
        let (abort, registration) = AbortHandle::new_pair();
        *inner.ticket_abort.borrow_mut() = Some(abort);
        arm_connect_deadline(&inner, generation);
        spawn_local(async move {
            let ticket_path = telemetry_ticket_path();
            let socket_path = telemetry_socket_path();
            let result =
                Abortable::new(ApiClient.get_typed::<WsTicket>(&ticket_path), registration).await;
            expire_connect_attempt(&inner, generation);
            if stop_if_stale(&inner) || inner.generation.get() != generation {
                return;
            }
            inner.ticket_abort.borrow_mut().take();
            let ticket = result
                .ok()
                .and_then(Result::ok)
                .map(|response| response.ticket)
                .filter(|ticket| !ticket.is_empty());
            let Some(ticket) = ticket else {
                failed(&inner);
                return;
            };
            let Some(window) = web_sys::window() else {
                failed(&inner);
                return;
            };
            let protocol = window.location().protocol().unwrap_or_default();
            let host = window.location().host().unwrap_or_default();
            let url = build_ws_url(&protocol, &host, &socket_path, &ticket);
            let socket = match web_sys::WebSocket::new(&url) {
                Ok(socket) => socket,
                Err(_) => {
                    failed(&inner);
                    return;
                }
            };
            arm_connect_deadline(&inner, generation);
            inner.listeners.borrow_mut().clear();
            if let Some(old) = inner.socket.borrow_mut().take() {
                let _ = old.close();
            }
            let weak = Rc::downgrade(&inner);
            let open = EventListener::new(&socket, "open", move |_| {
                if let Some(inner) = weak
                    .upgrade()
                    .filter(|inner| !stop_if_stale(inner) && inner.generation.get() == generation)
                {
                    expire_connect_attempt(&inner, generation);
                    if inner.generation.get() != generation {
                        return;
                    }
                    inner.connecting.set(false);
                    inner.engine.borrow_mut().opened(now());
                    emit_state(&inner);
                }
            });
            let weak = Rc::downgrade(&inner);
            let close = EventListener::new(&socket, "close", move |_| {
                if let Some(inner) = weak
                    .upgrade()
                    .filter(|inner| !stop_if_stale(inner) && inner.generation.get() == generation)
                {
                    failed(&inner);
                }
            });
            let weak = Rc::downgrade(&inner);
            let error = EventListener::new(&socket, "error", move |_| {
                if let Some(inner) = weak
                    .upgrade()
                    .filter(|inner| !stop_if_stale(inner) && inner.generation.get() == generation)
                {
                    failed(&inner);
                }
            });
            let weak = Rc::downgrade(&inner);
            let message = EventListener::new(&socket, "message", move |event| {
                if let Some(inner) = weak
                    .upgrade()
                    .filter(|inner| !stop_if_stale(inner) && inner.generation.get() == generation)
                {
                    inner.engine.borrow_mut().received();
                    if let Some(text) = event
                        .dyn_ref::<web_sys::MessageEvent>()
                        .and_then(|e| e.data().as_string())
                    {
                        read_telemetry_frame(&text, |event| (inner.callback)(event));
                    }
                }
            });
            *inner.listeners.borrow_mut() = vec![open, close, error, message];
            *inner.socket.borrow_mut() = Some(socket);
        });
    }
    /// All generation, heartbeat, and pong-deadline state is instance-scoped on
    /// `Rc<Inner>`; separate connections never share transport lifecycle state.
    pub struct BrowserConnection {
        inner: Rc<Inner>,
        _timer: Interval,
    }
    impl BrowserConnection {
        pub fn start(callback: impl Fn(TransportEvent) + 'static) -> Self {
            Self::start_with_services_gate(|| true, callback)
        }
        pub fn start_with_services_gate(
            can_poll_services: impl Fn() -> bool + 'static,
            callback: impl Fn(TransportEvent) + 'static,
        ) -> Self {
            let disabled = web_sys::window()
                .and_then(|w| js_sys::Reflect::get(&w, &"__AF_DISABLE_WS__".into()).ok())
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let inner = Rc::new(Inner {
                engine: RefCell::new(ConnectionEngine::new(disabled)),
                socket: RefCell::new(None),
                listeners: RefCell::new(vec![]),
                callback: Rc::new(callback),
                can_poll_services: Rc::new(can_poll_services),
                connecting: Cell::new(false),
                polling: Cell::new(false),
                stopped: Cell::new(false),
                generation: Cell::new(0),
                origin_auth_epoch: crate::api::current_auth_epoch(),
                origin_server_epoch: crate::api::current_server_epoch(),
                ticket_abort: RefCell::new(None),
            });
            emit_state(&inner);
            let tick = |inner: Rc<Inner>| {
                if stop_if_stale(&inner) {
                    return;
                }
                expire_connect_attempt(&inner, inner.generation.get());
                let actions = inner.engine.borrow_mut().tick(now(), !tab_is_hidden());
                for action in actions {
                    match action {
                        TransportAction::Connect => connect(inner.clone()),
                        TransportAction::Poll => poll(inner.clone()),
                        TransportAction::SendPing => {
                            if let Some(socket) = inner.socket.borrow().as_ref() {
                                let _ = socket.send_with_str("{\"type\":\"PING\"}");
                            }
                        }
                        TransportAction::CloseZombie => {
                            failed(&inner);
                        }
                    }
                }
            };
            tick(inner.clone());
            let weak: Weak<Inner> = Rc::downgrade(&inner);
            let timer = Interval::new(250, move || {
                if let Some(inner) = weak.upgrade().filter(|i| !stop_if_stale(i)) {
                    tick(inner);
                }
            });
            Self {
                inner,
                _timer: timer,
            }
        }
        pub fn stop(&self) {
            self.inner.stopped.set(true);
            invalidate_attempt(&self.inner);
            self.inner.engine.borrow_mut().stop();
        }
    }
    impl Drop for BrowserConnection {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct LogInner {
        socket: RefCell<Option<web_sys::WebSocket>>,
        listeners: RefCell<Vec<EventListener>>,
        callback: Rc<dyn Fn(LogStreamEvent)>,
        filter: RefCell<LogStreamFilter>,
        stopped: Cell<bool>,
        generation: Cell<u64>,
        origin_auth_epoch: u64,
        origin_server_epoch: u64,
        ticket_abort: RefCell<Option<AbortHandle>>,
    }

    fn log_is_current(inner: &LogInner) -> bool {
        !inner.stopped.get()
            && crate::api::current_auth_epoch() == inner.origin_auth_epoch
            && crate::api::current_server_epoch() == inner.origin_server_epoch
    }

    fn log_invalidate(inner: &LogInner) {
        inner.generation.set(inner.generation.get().wrapping_add(1));
        if let Some(abort) = inner.ticket_abort.borrow_mut().take() {
            abort.abort();
        }
        inner.listeners.borrow_mut().clear();
        if let Some(socket) = inner.socket.borrow_mut().take() {
            let _ = socket.close();
        }
    }

    fn log_stop_if_stale(inner: &LogInner) -> bool {
        if log_is_current(inner) {
            return false;
        }
        if !inner.stopped.replace(true) {
            log_invalidate(inner);
        }
        true
    }

    fn send_log_filter(socket: &web_sys::WebSocket, filter: &LogStreamFilter) {
        if socket.ready_state() == web_sys::WebSocket::OPEN {
            if let Ok(payload) = serde_json::to_string(filter) {
                let _ = socket.send_with_str(&payload);
            }
        }
    }

    pub struct LogStreamConnection {
        inner: Rc<LogInner>,
    }

    impl LogStreamConnection {
        pub fn start(filter: LogStreamFilter, callback: impl Fn(LogStreamEvent) + 'static) -> Self {
            let disabled = web_sys::window()
                .and_then(|w| js_sys::Reflect::get(&w, &"__AF_DISABLE_WS__".into()).ok())
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let inner = Rc::new(LogInner {
                socket: RefCell::new(None),
                listeners: RefCell::new(vec![]),
                callback: Rc::new(callback),
                filter: RefCell::new(filter),
                stopped: Cell::new(false),
                generation: Cell::new(0),
                origin_auth_epoch: crate::api::current_auth_epoch(),
                origin_server_epoch: crate::api::current_server_epoch(),
                ticket_abort: RefCell::new(None),
            });
            if disabled {
                (inner.callback)(LogStreamEvent::State(LogStreamState::Fallback));
                return Self { inner };
            }
            (inner.callback)(LogStreamEvent::State(LogStreamState::Connecting));
            let generation = inner.generation.get().wrapping_add(1);
            inner.generation.set(generation);
            let (abort, registration) = AbortHandle::new_pair();
            *inner.ticket_abort.borrow_mut() = Some(abort);
            let ticket_path = telemetry_ticket_path();
            let socket_path = logs_socket_path();
            let task_inner = Rc::clone(&inner);
            spawn_local(async move {
                let result =
                    Abortable::new(ApiClient.get_typed::<WsTicket>(&ticket_path), registration)
                        .await;
                if log_stop_if_stale(&task_inner) || task_inner.generation.get() != generation {
                    return;
                }
                task_inner.ticket_abort.borrow_mut().take();
                let ticket = match result {
                    Ok(Ok(response)) if !response.ticket.is_empty() => response.ticket,
                    Ok(Err(err)) if matches!(err.status, 401 | 403) => {
                        let code = if err.status == 401 { 4401 } else { 4403 };
                        (task_inner.callback)(LogStreamEvent::Closed {
                            code,
                            reason: err.message,
                        });
                        (task_inner.callback)(LogStreamEvent::State(LogStreamState::Closed));
                        return;
                    }
                    _ => {
                        (task_inner.callback)(LogStreamEvent::State(LogStreamState::Fallback));
                        return;
                    }
                };
                let Some(window) = web_sys::window() else {
                    (task_inner.callback)(LogStreamEvent::State(LogStreamState::Fallback));
                    return;
                };
                let protocol = window.location().protocol().unwrap_or_default();
                let host = window.location().host().unwrap_or_default();
                let url = build_ws_url(&protocol, &host, &socket_path, &ticket);
                let socket = match web_sys::WebSocket::new(&url) {
                    Ok(socket) => socket,
                    Err(_) => {
                        (task_inner.callback)(LogStreamEvent::State(LogStreamState::Fallback));
                        return;
                    }
                };
                task_inner.listeners.borrow_mut().clear();
                if let Some(old) = task_inner.socket.borrow_mut().take() {
                    let _ = old.close();
                }
                let weak = Rc::downgrade(&task_inner);
                let open_socket = socket.clone();
                let open = EventListener::new(&socket, "open", move |_| {
                    if let Some(inner) = weak.upgrade().filter(|inner| {
                        !log_stop_if_stale(inner) && inner.generation.get() == generation
                    }) {
                        (inner.callback)(LogStreamEvent::State(LogStreamState::Connected));
                        send_log_filter(&open_socket, &inner.filter.borrow());
                    }
                });
                let weak = Rc::downgrade(&task_inner);
                let close = EventListener::new(&socket, "close", move |event| {
                    if let Some(inner) = weak.upgrade().filter(|inner| {
                        !log_stop_if_stale(inner) && inner.generation.get() == generation
                    }) {
                        let (code, reason) = event
                            .dyn_ref::<web_sys::CloseEvent>()
                            .map(|ev| (ev.code(), ev.reason()))
                            .unwrap_or((1006, String::new()));
                        let is_remote = crate::api::active_server().is_some();
                        let auth_closed = matches!(code, 1008 | 4001 | 4003 | 4401 | 4403)
                            || (is_remote && matches!(code, 1000 | 1005));
                        log_invalidate(&inner);
                        (inner.callback)(LogStreamEvent::Closed { code, reason });
                        let next_state = if auth_closed {
                            LogStreamState::Closed
                        } else {
                            LogStreamState::Fallback
                        };
                        (inner.callback)(LogStreamEvent::State(next_state));
                    }
                });
                let weak = Rc::downgrade(&task_inner);
                let error = EventListener::new(&socket, "error", move |_| {
                    if let Some(inner) = weak.upgrade().filter(|inner| {
                        !log_stop_if_stale(inner) && inner.generation.get() == generation
                    }) {
                        log_invalidate(&inner);
                        (inner.callback)(LogStreamEvent::State(LogStreamState::Fallback));
                    }
                });
                let weak = Rc::downgrade(&task_inner);
                let message = EventListener::new(&socket, "message", move |event| {
                    if let Some(inner) = weak.upgrade().filter(|inner| {
                        !log_stop_if_stale(inner) && inner.generation.get() == generation
                    }) {
                        if let Some(text) = event
                            .dyn_ref::<web_sys::MessageEvent>()
                            .and_then(|e| e.data().as_string())
                        {
                            if let Some(event) = read_log_frame(&text) {
                                (inner.callback)(event);
                            }
                        }
                    }
                });
                *task_inner.listeners.borrow_mut() = vec![open, close, error, message];
                *task_inner.socket.borrow_mut() = Some(socket);
            });
            Self { inner }
        }

        pub fn set_filter(&self, filter: LogStreamFilter) {
            if log_stop_if_stale(&self.inner) {
                return;
            }
            *self.inner.filter.borrow_mut() = filter.clone();
            if let Some(socket) = self.inner.socket.borrow().as_ref() {
                send_log_filter(socket, &filter);
            }
        }

        pub fn stop(&self) {
            self.inner.stopped.set(true);
            log_invalidate(&self.inner);
        }
    }

    impl Drop for LogStreamConnection {
        fn drop(&mut self) {
            self.stop();
        }
    }
}
pub use browser::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{invalid_response, ApiError};
    use serde_json::json;

    #[test]
    fn stalled_attempts_have_deadlines_and_reach_fallback_polling() {
        let mut engine = ConnectionEngine::new(false);
        assert_eq!(engine.tick(0, true), vec![TransportAction::Connect]);
        let mut started_at = 0;
        for attempt in 1..=MAX_FAILURES_BEFORE_POLLING {
            let deadline = started_at + CONNECT_DEADLINE_MS;
            assert_eq!(engine.connect_deadline_at, deadline);
            assert!(!engine.poll_connect_timeout(deadline - 1));
            assert!(engine.tick(deadline - 1, true).is_empty());
            assert!(engine.poll_connect_timeout(deadline));
            assert_eq!(engine.failures, attempt);
            assert_eq!(engine.connect_deadline_at, u64::MAX);
            assert!(!engine.poll_connect_timeout(deadline));
            let retry_at = engine.reconnect_at;
            let delay = retry_at - deadline;
            assert!((800..=30_000).contains(&delay));
            if attempt < MAX_FAILURES_BEFORE_POLLING {
                assert_eq!(engine.state, ConnectionState::Reconnecting);
                assert!(
                    (backoff_delay(attempt - 1, 0.0)..=backoff_delay(attempt - 1, 1.0))
                        .contains(&delay)
                );
                assert!(engine.tick(retry_at - 1, true).is_empty());
                assert_eq!(engine.tick(retry_at, true), vec![TransportAction::Connect]);
                started_at = retry_at;
            } else {
                assert_eq!(engine.state, ConnectionState::Fallback);
                assert_eq!(engine.tick(deadline, true), vec![TransportAction::Poll]);
                assert!(engine
                    .tick(deadline + POLL_INTERVAL_MS - 1, true)
                    .is_empty());
                assert_eq!(
                    engine.tick(deadline + POLL_INTERVAL_MS, true),
                    vec![TransportAction::Poll]
                );
            }
        }
    }
    #[test]
    fn fallback_keeps_polling_during_a_stalled_reconnect() {
        let mut engine = ConnectionEngine::new(false);
        for _ in 0..MAX_FAILURES_BEFORE_POLLING {
            engine.failed(0, 0.5);
        }
        let retry_at = engine.reconnect_at;
        assert_eq!(
            engine.tick(retry_at, true),
            vec![TransportAction::Connect, TransportAction::Poll]
        );
        assert_eq!(
            engine.tick(retry_at + POLL_INTERVAL_MS, true),
            vec![TransportAction::Poll]
        );
        assert!(engine.poll_connect_timeout(retry_at + CONNECT_DEADLINE_MS));
        assert_eq!(engine.state, ConnectionState::Fallback);
    }
    #[test]
    fn a_background_tab_reconnects_without_polling_and_polls_once_visible() {
        let mut engine = ConnectionEngine::new(false);
        for _ in 0..MAX_FAILURES_BEFORE_POLLING {
            engine.failed(0, 0.5);
        }
        let retry_at = engine.reconnect_at;
        assert!(engine.tick(retry_at - 1, false).is_empty());
        assert_eq!(engine.tick(retry_at, false), vec![TransportAction::Connect]);
        assert_eq!(engine.tick(retry_at + 1, true), vec![TransportAction::Poll]);
    }
    #[test]
    fn heartbeat_ping_timeout_and_pong() {
        let mut e = ConnectionEngine::new(false);
        e.opened(0);
        assert!(e.tick(29999, true).is_empty());
        assert_eq!(e.tick(30000, true), vec![TransportAction::SendPing]);
        assert!(e.tick(39999, true).is_empty());
        assert_eq!(e.tick(40000, true), vec![TransportAction::CloseZombie]);
        e.opened(50000);
        e.tick(80000, true);
        e.received();
        assert!(e.tick(90000, true).is_empty());
    }

    fn events(frame: Value) -> Vec<TransportEvent> {
        let events = std::cell::RefCell::new(Vec::new());
        read_telemetry_frame(&frame.to_string(), |event| events.borrow_mut().push(event));
        events.into_inner()
    }

    #[test]
    fn a_metrics_frame_becomes_typed_services_and_metrics() {
        let frame = json!({"type": "METRICS_UPDATE", "data": {
            "system": {"cpu_usage": 12.5, "from_a_newer_release": true},
            "services": {"Sonarr": {"id": "sonarr", "status": "running"}}
        }});
        let events = events(frame);
        let [TransportEvent::Services(services), TransportEvent::Metrics(metrics)] = &events[..]
        else {
            panic!("{events:?}");
        };
        assert_eq!(services["Sonarr"].status, "running");
        assert_eq!(metrics.cpu_usage, 12.5);
    }

    #[test]
    fn a_frame_without_a_services_list_keeps_the_last_one() {
        for data in [
            json!({"system": {}, "services": null}),
            json!({"system": {}}),
        ] {
            let events = events(json!({"type": "METRICS_UPDATE", "data": data}));
            assert!(
                matches!(&events[..], [TransportEvent::Metrics(_)]),
                "{events:?}"
            );
        }
    }

    #[test]
    fn a_metrics_frame_that_does_not_match_is_reported() {
        for (data, expected, with_services) in [
            (
                json!({"system": {"cpu_usage": "12.5"}, "services": null}),
                "expected f64",
                false,
            ),
            (json!({}), "missing field `system`", false),
            (
                json!({"system": {}, "services": {"Sonarr": {"active_port": "8989"}}}),
                "expected i32",
                true,
            ),
        ] {
            let events = events(json!({"type": "METRICS_UPDATE", "data": data}));
            let [TransportEvent::Unreadable { reason, services }] = &events[..] else {
                panic!("{events:?}");
            };
            assert!(reason.contains(expected), "{reason}");
            assert_eq!(*services, with_services);
        }
    }

    #[test]
    fn other_events_are_passed_on_and_unknown_messages_are_ignored() {
        let events_for = events;
        let events = events_for(json!({"type": "PENDING_ACTIONS", "data": {"total": 2}}));
        assert!(
            matches!(
                &events[..],
                [TransportEvent::Live(LiveEvent::PendingActions { data })] if data.total == 2
            ),
            "{events:?}"
        );
        let events = events_for(json!({"type": "PENDING_ACTIONS", "data": {"total": "2"}}));
        assert!(
            matches!(
                &events[..],
                [TransportEvent::Unreadable {
                    services: false,
                    ..
                }]
            ),
            "{events:?}"
        );
        for ignored in [
            json!({"type": "PONG"}),
            json!({"type": "ACTION_QUEUED", "data": {"system": {}, "services": null}}),
            json!({"data": 1}),
            json!([1]),
        ] {
            assert!(events_for(ignored).is_empty());
        }
    }

    #[test]
    fn polling_reports_a_mismatch_but_not_a_failed_request() {
        let event = |metrics| TransportEvent::Metrics(Box::new(metrics));
        assert!(matches!(
            polled(Err(invalid_response("why")), false, event),
            Some(TransportEvent::Unreadable { reason, .. }) if reason == "Invalid API response: why"
        ));
        for status in [0, 503] {
            let failed = ApiError {
                status,
                message: "reason".into(),
                code: None,
            };
            assert!(polled(Err(failed), false, event).is_none());
        }
    }

    #[test]
    fn log_frames_are_typed_and_other_frames_are_ignored() {
        let read = |frame: Value| read_log_frame(&frame.to_string());
        let entry = json!({"timestamp": "t", "source": "journald", "unit": "sonarr",
            "priority": "err", "message": "Failed"});
        let Some(LogStreamEvent::Entry(parsed)) = read(json!({"type": "LOG_ENTRY", "data": entry}))
        else {
            panic!("expected an entry");
        };
        assert_eq!(
            (parsed.unit.as_str(), parsed.priority.as_str()),
            ("sonarr", "err")
        );
        assert!(matches!(
            read(json!({"type": "LOG_ENTRY", "data": {"message": 5}})),
            Some(LogStreamEvent::Unreadable(_))
        ));
        assert!(read(json!({"type": "PONG", "data": entry})).is_none());
        assert!(read(json!({"type": "PONG"})).is_none());
        assert!(read_log_frame("not json").is_none());
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            crate::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            crate::api::set_active_server(None);
        }
    }

    #[test]
    fn malformed_active_server_ids_preserve_websocket_authority_and_segments() {
        let _guard = ActiveServerGuard::new(None);

        for raw_id in [
            "peer/evil",
            "../admin",
            "//evil.example",
            "https://evil.example",
            "@evil.example",
            "peer\\evil",
            "peer?x=1#frag",
        ] {
            crate::api::set_active_server(Some(raw_id.into()));
            let url = build_ws_url(
                "https:",
                "panel.example:8443",
                &telemetry_socket_path(),
                "t1",
            );
            let parsed = url::Url::parse(&url).unwrap();
            assert_eq!(parsed.scheme(), "wss", "{raw_id:?}");
            assert_eq!(parsed.host_str(), Some("panel.example"), "{raw_id:?}");
            assert_eq!(parsed.port(), Some(8443), "{raw_id:?}");
            assert_eq!(parsed.query(), Some("ticket=t1"), "{raw_id:?}");
            let expected_segment = crate::api::percent_encode_header_component(raw_id);
            let segments: Vec<&str> = parsed.path_segments().unwrap().collect();
            assert_eq!(
                segments,
                vec![
                    "api",
                    "v1",
                    "peers",
                    expected_segment.as_str(),
                    "auth",
                    "ws"
                ],
                "{raw_id:?}"
            );
        }

        for dot_or_blank in ["", "   ", ".", ".."] {
            crate::api::set_active_server(Some(dot_or_blank.into()));
            let url = build_ws_url(
                "https:",
                "panel.example:8443",
                &telemetry_socket_path(),
                "t1",
            );
            assert_eq!(
                url, "wss://panel.example:8443/api/v1/auth/ws?ticket=t1",
                "{dot_or_blank:?}"
            );
        }
    }
}
