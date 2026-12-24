#[cfg(target_arch = "wasm32")]
fn main() {
    af_web_app::crash::install();
    leptos::mount::mount_to_body(af_web_app::App);
}
#[cfg(not(target_arch = "wasm32"))]
fn main() {}
