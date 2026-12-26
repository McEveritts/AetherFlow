use af_web_core::ws::tab_is_hidden;
use gloo_events::EventListener;
use gloo_timers::callback::Interval;
use leptos::prelude::*;
use std::{cell::Cell, rc::Rc};

/// Runs `refresh` every `milliseconds` while the tab can be seen. When the tab comes
/// back and a run is overdue, `refresh` runs at once, so the page never shows data
/// that is older than usual.
///
/// Do not use this for work that must also finish or report in the background, such as
/// following a running job. See [`poll_while_visible_or`].
pub fn poll_while_visible(milliseconds: u32, refresh: impl Fn() + 'static) {
    poll_while_visible_or(milliseconds, || false, refresh);
}

/// Like [`poll_while_visible`], but keeps going in the background for as long as
/// `needed_in_background` says so.
pub fn poll_while_visible_or(
    milliseconds: u32,
    needed_in_background: impl Fn() -> bool + 'static,
    refresh: impl Fn() + 'static,
) {
    let last_run = Rc::new(Cell::new(js_sys::Date::now()));
    let run = Rc::new({
        let last_run = last_run.clone();
        move || {
            last_run.set(js_sys::Date::now());
            refresh();
        }
    });
    let timer = Interval::new(milliseconds, {
        let run = run.clone();
        move || {
            if !tab_is_hidden() || needed_in_background() {
                run();
            }
        }
    });
    let shown = web_sys::window()
        .and_then(|window| window.document())
        .map(|document| {
            EventListener::new(&document, "visibilitychange", move |_| {
                let overdue = js_sys::Date::now() - last_run.get() >= f64::from(milliseconds);
                if !tab_is_hidden() && overdue {
                    run();
                }
            })
        });
    let handles = StoredValue::new_local(Some((timer, shown)));
    on_cleanup(move || handles.set_value(None));
}
