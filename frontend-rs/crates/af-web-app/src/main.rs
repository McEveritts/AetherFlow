#[cfg(target_arch = "wasm32")]
fn main() {
    af_web_app::crash::install();
    leptos::mount::mount_to_body(af_web_app::App);
    // The loading screen from index.html goes in the same frame.
    if let Some(boot) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("af-boot"))
    {
        boot.remove();
    }
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {}
