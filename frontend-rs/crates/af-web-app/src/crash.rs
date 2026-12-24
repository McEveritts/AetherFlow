//! The page a Rust panic leaves behind. The release profile aborts on panic, so
//! afterwards the Leptos runtime is gone and only plain DOM calls still work.
use wasm_bindgen::{JsCast, JsValue};

const PAGE_ID: &str = "af-crash";

/// Log every panic to the browser console and replace the dead page.
///
/// The hook must not panic itself: that aborts before anything is shown. It
/// holds no `unwrap`, and it leaves translations and signals alone because the
/// panic may have happened while one of them was borrowed.
pub fn install() {
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&info.to_string()));
        let _ = show_page();
    }));
}

fn show_page() -> Result<(), JsValue> {
    let Some(window) = web_sys::window() else {
        return Ok(());
    };
    let Some((document, body)) = window.document().and_then(|d| Some((d.clone(), d.body()?)))
    else {
        return Ok(());
    };
    // A timer that still fires can panic again. Keep the first page and its focus.
    if document.get_element_by_id(PAGE_ID).is_some() {
        return Ok(());
    }
    let page = document.create_element("main")?;
    page.set_id(PAGE_ID);
    page.set_class_name("af-fullpage");
    // The document can be in another language; this text is always English.
    page.set_attribute("lang", "en")?;
    let message = document.create_element("div")?;
    message.set_attribute("role", "alert")?;
    for (tag, class, text) in [
        ("h1", "af-page-title", "Something went wrong"),
        (
            "p",
            "",
            "AetherFlow stopped working on this page. Reload to continue. Changes you had not saved here are lost.",
        ),
    ] {
        let element = document.create_element(tag)?;
        element.set_class_name(class);
        element.set_text_content(Some(text));
        message.append_child(&element)?;
    }
    let button = document
        .create_element("button")?
        .unchecked_into::<web_sys::HtmlElement>();
    button.set_attribute("type", "button")?;
    button.set_class_name("af-btn-primary");
    button.set_text_content(Some("Reload"));
    // A native function, not a Rust closure: the click runs after the abort.
    let location = window.location();
    let reload = js_sys::Reflect::get(&location, &JsValue::from_str("reload"))?
        .dyn_into::<js_sys::Function>()?;
    button.set_onclick(Some(&reload.bind0(&location)));
    page.append_child(&message)?;
    page.append_child(&button)?;
    // Everything is ready, so the broken page and its open dialogs can go.
    body.set_text_content(None);
    body.append_child(&page)?;
    button.focus()
}
