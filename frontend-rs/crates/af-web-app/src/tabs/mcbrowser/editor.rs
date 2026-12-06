use super::*;
use af_web_ui::{editor_theme_label, Icon, IconName, McBrowserCodeEditor, MAX_TEXT_EDITOR_BYTES};

pub(super) use super::media_preview::MediaPreview;

/// The line ending a file is saved with. The editor itself always works in LF, because
/// a textarea reports LF whatever it was given; the file's own ending comes back on save.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LineEnding {
    #[default]
    Lf,
    CrLf,
}

/// The text with every `\r\n` and lone `\r` turned into `\n`, and the file's main line
/// ending: CRLF when it has more `\r\n` than lone `\n`, otherwise LF. A file with mixed
/// endings is saved with its main ending.
fn normalize_line_endings(text: &str) -> (String, LineEnding) {
    if !text.contains('\r') {
        return (text.to_owned(), LineEnding::Lf);
    }
    let mut out = String::with_capacity(text.len());
    let (mut crlf, mut lf) = (0usize, 0usize);
    let mut rest = text;
    while let Some(at) = rest.find(['\r', '\n']) {
        out.push_str(&rest[..at]);
        out.push('\n');
        if rest.as_bytes()[at] == b'\r' {
            if rest.as_bytes().get(at + 1) == Some(&b'\n') {
                crlf += 1;
                rest = &rest[at + 2..];
                continue;
            }
        } else {
            lf += 1;
        }
        rest = &rest[at + 1..];
    }
    out.push_str(rest);
    let ending = if crlf > lf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    };
    (out, ending)
}

/// The path line under the file name in the editor and media preview headers: the path from
/// the workspace root with a leading `/`, for every file (`/name` in the root,
/// `/Folder/sub/name` in a sub-folder), as the path field above the list writes it.
pub(super) fn full_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    }
}

/// The name-and-path block of the editor and media preview headers (WO-r9 B2.1).
///
/// The name stays on one line and keeps its extension: a long name is cut inside the stem
/// ("atlas-cluster-po….toml"), the way grid captions read. Only a real-looking extension is
/// kept (WO-LF, `split_display_name` and `keeps_extension`); any other long name is cut at its
/// end, so its start stays visible. The path line under it may wrap
/// onto a second line and ends in "…" only when two lines are not enough (CSS). Both carry
/// the full path with its leading `/` as their tooltip. With no file, the name is
/// `fallback_key`'s text and there is no path line.
#[component]
pub(super) fn FileTitle(
    #[prop(into)] path: Signal<String>,
    fallback_key: &'static str,
) -> impl IntoView {
    let context = app();
    let heading = NodeRef::<leptos::html::H2>::new();
    let parts = Memo::new(move |_| {
        path.with(|path| {
            if path.is_empty() {
                (tt(context, fallback_key), String::new())
            } else {
                let (stem, ext) = super::entries::split_display_name(leaf(path));
                (stem.to_owned(), ext.to_owned())
            }
        })
    });
    let tooltip = move || path.with(|path| (!path.is_empty()).then(|| full_path(path)));
    // A new name is fitted in the frame it first paints; the observer refits it when the
    // title's width changes (window, dialog, the Saved/Unsaved chip), and a font load too.
    Effect::new(move |_| {
        parts.track();
        request_animation_frame(move || {
            if let Some(heading) = heading.get_untracked() {
                title_fit::fit(heading.as_ref());
            }
        });
    });
    Effect::new(move |_| title_fit::Watch::new(heading.get()?.into()));
    view! {
        <div class="af-fx-ed-title">
            // The stem and extension are flex items, and browsers put a space between
            // block-level boxes when they compute a name from content, so the heading's
            // accessible name is the whole name, given explicitly.
            <h2
                node_ref=heading
                title=tooltip
                aria-label=move || parts.with(|(stem, ext)| format!("{stem}{ext}"))
            >
                <span class="af-fx-ed-stem">{move || parts.with(|(stem, _)| stem.clone())}</span>
                {move || {
                    let ext = parts.with(|(_, ext)| ext.clone());
                    (!ext.is_empty()).then(|| view! { <span class="af-fx-ed-ext">{ext}</span> })
                }}
            </h2>
            // Shown for a root file too, so the header keeps its height.
            <Show when=move || !path.with(String::is_empty)>
                <div class="af-fx-ed-path af-fx-mono" title=tooltip>
                    {move || path.with(|path| full_path(path))}
                </div>
            </Show>
        </div>
    }
}

/// Fits the header name's stem so its "…" ends where the extension starts (WO-r9 B2.1).
///
/// The grid captions' approach for one element: `text-overflow` cuts the stem at a glyph
/// boundary while the flexed stem box keeps its full width, which leaves up to a glyph of
/// space before the extension. After layout, a cut stem gets a `max-width` of the characters
/// that fit plus the "…" (`fit_count`, shared with the grid), so the extension follows with at
/// most 0.5px between them. A name that fits, or has no extension, has no `max-width`. A cut
/// name whose extension would take more than two-thirds of the title is cut at its end instead
/// (WO-LF: `StemFit::End`, as the grid does).
mod title_fit {
    use super::super::entries::stem_fit::{fit_count, keeps_extension, StemFit};
    use gloo_events::EventListener;
    use wasm_bindgen::{closure::Closure, prelude::wasm_bindgen, JsCast, JsValue};
    use web_sys::{DomRect, Element, HtmlElement, Node};

    // `Range` is not among the workspace's web-sys features: the three methods used are
    // bound here directly.
    #[wasm_bindgen]
    extern "C" {
        /// `Document`, seen through `createRange`.
        type TitleRangeFactory;
        type TitleRange;
        #[wasm_bindgen(method, js_name = createRange)]
        fn create_range(this: &TitleRangeFactory) -> TitleRange;
        #[wasm_bindgen(method, catch, js_name = setStart)]
        fn set_start(this: &TitleRange, node: &Node, offset: u32) -> Result<(), JsValue>;
        #[wasm_bindgen(method, catch, js_name = setEnd)]
        fn set_end(this: &TitleRange, node: &Node, offset: u32) -> Result<(), JsValue>;
        #[wasm_bindgen(method, js_name = getBoundingClientRect)]
        fn bounding_rect(this: &TitleRange) -> DomRect;
    }

    /// Refits the heading while it is mounted: on every size change (the observer also
    /// reports the first layout) and after a web-font load. Dropped with its effect.
    pub(super) struct Watch {
        heading: Element,
        observer: web_sys::ResizeObserver,
        _on_resize: Closure<dyn FnMut(js_sys::Array)>,
        _on_fonts: Option<EventListener>,
    }

    impl Watch {
        pub(super) fn new(heading: Element) -> Option<Self> {
            let target = heading.clone();
            let on_resize =
                Closure::<dyn FnMut(js_sys::Array)>::new(move |_: js_sys::Array| fit(&target));
            let observer = web_sys::ResizeObserver::new(on_resize.as_ref().unchecked_ref()).ok()?;
            observer.observe(&heading);
            let on_fonts = web_sys::window()
                .and_then(|window| window.document())
                .and_then(|document| {
                    js_sys::Reflect::get(&document, &JsValue::from_str("fonts")).ok()
                })
                .filter(|fonts| fonts.is_object())
                .map(|fonts| {
                    let target = heading.clone();
                    EventListener::new(
                        fonts.unchecked_ref::<web_sys::EventTarget>(),
                        "loadingdone",
                        move |_| fit(&target),
                    )
                });
            Some(Self {
                heading,
                observer,
                _on_resize: on_resize,
                _on_fonts: on_fonts,
            })
        }
    }

    impl Drop for Watch {
        fn drop(&mut self) {
            self.observer.unobserve(&self.heading);
            self.observer.disconnect();
        }
    }

    /// Width of a "…" in the stem's own font.
    fn ellipsis_width(document: &web_sys::Document, stem: &HtmlElement) -> f64 {
        let Ok(probe) = document.create_element("span") else {
            return 0.0;
        };
        probe.set_text_content(Some("\u{2026}"));
        if stem.append_child(&probe).is_err() {
            return 0.0;
        }
        let width = probe.get_bounding_client_rect().width();
        probe.remove();
        width
    }

    /// How the name in `heading` is fitted: `Whole` when it fits (or has no extension, so a
    /// plain end ellipsis is right).
    fn stem_fit(document: &web_sys::Document, heading: &Element, stem: &HtmlElement) -> StemFit {
        stem_fit_or_none(document, heading, stem).unwrap_or(StemFit::Whole)
    }

    fn stem_fit_or_none(
        document: &web_sys::Document,
        heading: &Element,
        stem: &HtmlElement,
    ) -> Option<StemFit> {
        let ext = heading.query_selector(".af-fx-ed-ext").ok().flatten()?;
        let heading_rect = heading.get_bounding_client_rect();
        if heading_rect.width() <= 0.0 {
            return None;
        }
        let stem_left = stem.get_bounding_client_rect().left();
        let title_width = heading_rect.right() - stem_left;
        let ext_width = ext.get_bounding_client_rect().width();
        let available = title_width - ext_width;
        // The stem's text node and the UTF-16 end of each character in it.
        let text = stem.first_child()?;
        let stops: Vec<u32> = text
            .node_value()
            .unwrap_or_default()
            .chars()
            .scan(0u32, |offset, ch| {
                *offset += ch.len_utf16() as u32;
                Some(*offset)
            })
            .collect();
        if stops.is_empty() {
            return None;
        }
        let range = document.unchecked_ref::<TitleRangeFactory>().create_range();
        range.set_start(&text, 0).ok()?;
        let measured = std::cell::RefCell::new(vec![f64::NAN; stops.len() + 1]);
        let width = |count: usize| -> f64 {
            let known = measured.borrow()[count];
            if !known.is_nan() {
                return known;
            }
            let px = match count.checked_sub(1).map(|index| stops[index]) {
                Some(offset) if range.set_end(&text, offset).is_ok() => {
                    range.bounding_rect().right() - stem_left
                }
                _ => 0.0,
            };
            measured.borrow_mut()[count] = px;
            px
        };
        // The whole name fits: no width (and no "…" to measure).
        if width(stops.len()) <= available + 0.01 {
            return None;
        }
        // Cut, but the extension is too wide to keep: the whole name is cut at its end.
        if !keeps_extension(ext_width, title_width) {
            return Some(StemFit::End);
        }
        let ellipsis = ellipsis_width(document, stem);
        let count = fit_count(stops.len(), available, ellipsis, width)?;
        Some(StemFit::Stem(
            (width(count) + ellipsis + 0.5).min(available).max(0.0),
        ))
    }

    /// Fits the stem of `heading` (`.af-fx-ed-stem`, followed by `.af-fx-ed-ext`) to its width.
    pub(super) fn fit(heading: &Element) {
        if !heading.is_connected() {
            return;
        }
        let Some(document) = web_sys::window().and_then(|window| window.document()) else {
            return;
        };
        let Some(stem) = heading
            .query_selector(".af-fx-ed-stem")
            .ok()
            .flatten()
            .and_then(|stem| stem.dyn_into::<HtmlElement>().ok())
        else {
            return;
        };
        stem_fit(&document, heading, &stem).write(heading, &stem);
    }
}

/// Whether the editor opens a file of these raw bytes: up to 10 MiB as stored. A file with one
/// line ending saves with exactly its raw bytes (`saved_len` of the LF text), so this is the
/// count the edit guard uses. A mixed file can save larger; the edit guard then only lets
/// edits that do not grow the saved size through, so it can be trimmed.
fn opens_in_editor(raw: &str) -> bool {
    raw.len() <= MAX_TEXT_EDITOR_BYTES
}

/// The editor's LF text as it is saved: with `\r\n` line endings for a CRLF file.
fn restore_line_endings(text: &str, ending: LineEnding) -> std::borrow::Cow<'_, str> {
    match ending {
        LineEnding::CrLf if text.contains('\n') => text.replace('\n', "\r\n").into(),
        _ => text.into(),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Editor {
    pub(super) open: RwSignal<bool>,
    pub(super) path: RwSignal<String>,
    pub(super) content: RwSignal<String>,
    pub(super) baseline: RwSignal<String>,
    pub(super) etag: RwSignal<String>,
    /// The loaded file's line ending; `content` and `baseline` are always LF.
    pub(super) line_ending: RwSignal<LineEnding>,
    /// Bumped each time `load` puts new server text in `content`: the editor's undo and
    /// redo start empty again.
    pub(super) reloaded: RwSignal<u64>,
    pub(super) loading: RwSignal<bool>,
    pub(super) saving: RwSignal<bool>,
    pub(super) failure: RwSignal<String>,
    pub(super) conflict: RwSignal<bool>,
    pub(super) load_seq: RwSignal<u64>,
    pub(super) save_seq: RwSignal<u64>,
    pub(super) on_change: Callback<()>,
}
impl Editor {
    pub(super) fn new(on_change: Callback<()>) -> Self {
        Self {
            open: RwSignal::new(false),
            path: RwSignal::new(String::new()),
            content: RwSignal::new(String::new()),
            baseline: RwSignal::new(String::new()),
            etag: RwSignal::new(String::new()),
            line_ending: RwSignal::new(LineEnding::Lf),
            reloaded: RwSignal::new(0),
            loading: RwSignal::new(false),
            saving: RwSignal::new(false),
            failure: RwSignal::new(String::new()),
            conflict: RwSignal::new(false),
            load_seq: RwSignal::new(0),
            save_seq: RwSignal::new(0),
            on_change,
        }
    }
    pub(super) fn dirty(self) -> bool {
        self.content
            .with(|draft| self.baseline.with(|saved| draft != saved))
    }
    pub(super) fn dirty_untracked(self) -> bool {
        self.content
            .with_untracked(|draft| self.baseline.with_untracked(|saved| draft != saved))
    }
    pub(super) fn load(self, target: String) {
        let context = app();
        if self.saving.get_untracked()
            || self.loading.get_untracked()
            || !context.can_read_area_untracked(PeerArea::Files)
        {
            return;
        }
        self.load_seq.update(|g| *g = g.wrapping_add(1));
        let ticket = self.load_seq.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Files,
            false,
            false,
            self.load_seq,
            ticket,
        );
        self.open.set(true);
        self.loading.set(true);
        self.failure.set(String::new());
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.loading, self.load_seq, ticket);
        spawn_local(async move {
            let result = async {
                let response = ApiClient
                    .fetch(
                        &format!("{BASE}/content?path={}", encode(&target)),
                        "GET",
                        None,
                    )
                    .await?;
                if !fence.is_valid() {
                    return Err(error("Session ended"));
                }
                let (data, etag) = response_value(context, response).await?;
                let content = data["content"]
                    .as_str()
                    .ok_or_else(|| error("Server returned no UTF-8 file content"))?
                    .to_owned();
                if !opens_in_editor(&content) {
                    return Err(error(
                        "The editor supports files up to 10 MiB. Download this file instead.",
                    ));
                }
                let etag = etag
                    .or_else(|| data["etag"].as_str().map(str::to_owned))
                    .filter(|tag| !tag.is_empty())
                    .ok_or_else(|| {
                        error("Content has no ETag; editing is unavailable until reloaded.")
                    })?;
                Ok::<_, ApiError>((content, etag))
            }
            .await;
            if self.loading.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok((content, etag)) => {
                    // The editor works in LF; the file's ending is put back on save, so
                    // an unedited CRLF file is not dirty.
                    let (content, ending) = normalize_line_endings(&content);
                    self.line_ending.set(ending);
                    self.content.set(content.clone());
                    self.baseline.set(content);
                    self.path.set(target);
                    self.etag.set(etag);
                    self.conflict.set(false);
                    self.reloaded.update(|count| *count = count.wrapping_add(1));
                }
                Err(failure) => self.failure.set(failure.to_string()),
            }
        });
    }
    pub(super) fn save(self, overwrite: bool) {
        let context = app();
        if self.saving.get_untracked()
            || self.loading.get_untracked()
            || !self.dirty_untracked()
            || !context.can_write_area_untracked(PeerArea::Files)
        {
            return;
        }
        self.save_seq
            .update(|generation| *generation = generation.wrapping_add(1));
        let ticket = self.save_seq.get_untracked();
        let fence = crate::tabs::busy::AreaFence::capture(
            context,
            PeerArea::Files,
            true,
            false,
            self.save_seq,
            ticket,
        );
        let target = self.path.get_untracked();
        let content = self.content.get_untracked();
        // Saved with the file's own line ending (CRLF on every line for a CRLF file).
        let body = restore_line_endings(&content, self.line_ending.get_untracked()).into_owned();
        if body.len() > MAX_TEXT_EDITOR_BYTES {
            self.failure
                .set("Content exceeds the 10 MiB editor limit.".into());
            return;
        }
        let original_etag = self.etag.get_untracked();
        self.saving.set(true);
        self.failure.set(String::new());
        let mut busy_guard =
            crate::tabs::busy::BusyGuard::for_generation(self.saving, self.save_seq, ticket);
        spawn_local(async move {
            let result = async {
                // Overwrite is still guarded against a second concurrent write:
                // obtain current truth and CAS against that ETag, never '*'.
                let etag = if overwrite {
                    if !fence.is_valid() {
                        return Err(error("Session ended"));
                    }
                    let response = ApiClient
                        .fetch(
                            &format!("{BASE}/content?path={}", encode(&target)),
                            "GET",
                            None,
                        )
                        .await?;
                    if !fence.is_valid() {
                        return Err(error("Session ended"));
                    }
                    let (data, header) = response_value(context, response).await?;
                    if !fence.is_valid() {
                        return Err(error("Session ended"));
                    }
                    header
                        .or_else(|| data["etag"].as_str().map(str::to_owned))
                        .unwrap_or_default()
                } else {
                    original_etag
                };
                if etag.is_empty() {
                    return Err(error("Reload the file to obtain an ETag before saving."));
                }
                if !fence.is_valid() {
                    return Err(error("Session ended"));
                }
                let payload =
                    JsValue::from_str(&json!({"content": body, "etag": etag}).to_string());
                let response = ApiClient
                    .fetch_raw_body(
                        &format!("{BASE}/content?path={}", encode(&target)),
                        "PUT",
                        Some(&payload),
                        Some("application/json"),
                        &[("If-Match", &etag)],
                    )
                    .await?;
                if !fence.is_valid() {
                    return Err(error("Session ended"));
                }
                let (data, header) = response_value(context, response).await?;
                let etag = header
                    .or_else(|| data["etag"].as_str().map(str::to_owned))
                    .filter(|tag| !tag.is_empty())
                    .ok_or_else(|| {
                        error("File saved, but no ETag was returned. Reload before saving again.")
                    })?;
                Ok::<_, ApiError>((etag, data["accounting_pending"] == true))
            }
            .await;
            if self.saving.try_get_untracked().is_none() || !fence.is_valid() {
                return;
            }
            busy_guard.release();
            match result {
                Ok((etag, pending)) => {
                    self.etag.set(etag);
                    self.baseline.set(content);
                    self.conflict.set(false);
                    self.on_change.run(());
                    context.toast(
                        tt(
                            context,
                            if pending {
                                "File saved; storage accounting is pending."
                            } else {
                                "File saved"
                            },
                        ),
                        false,
                    );
                }
                Err(failure) => {
                    if failure.status == 412
                        || (failure.status == 409 && failure.message.contains("ETag"))
                    {
                        self.conflict.set(true);
                    }
                    self.failure.set(failure.to_string());
                }
            }
        });
    }
}

#[component]
pub(super) fn EditorPanel(
    editor: Editor,
    editor_theme: RwSignal<String>,
    #[prop(into)] readonly: Signal<bool>,
) -> impl IntoView {
    let context = app();
    let discard = RwSignal::new(false);
    let host = NodeRef::<leptos::html::Div>::new();
    let dirty = Memo::new(move |_| editor.dirty());
    let overwrite = RwSignal::new(false);
    let reload = RwSignal::new(false);
    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        editor.load_seq.update(|g| *g = g.wrapping_add(1));
        editor.save_seq.update(|g| *g = g.wrapping_add(1));
        editor.baseline.set(String::new());
        editor.content.set(String::new());
        editor.path.set(String::new());
        editor.etag.set(String::new());
        editor.line_ending.set(LineEnding::Lf);
        editor.failure.set(String::new());
        editor.conflict.set(false);
        editor.loading.set(false);
        editor.saving.set(false);
        editor.open.set(false);
        discard.set(false);
        overwrite.set(false);
        reload.set(false);
    });
    Effect::new(move |_| {
        if !context.can_write_area(PeerArea::Files) {
            editor.save_seq.update(|g| *g = g.wrapping_add(1));
            editor.saving.set(false);
            overwrite.set(false);
        }
    });
    Effect::new(move |_| {
        if !editor.open.get() && editor.dirty_untracked() {
            editor.open.set(true);
            discard.set(true);
        }
    });
    let reload_file = move |_| {
        if editor.dirty_untracked() {
            reload.set(true);
        } else {
            editor.load(editor.path.get_untracked());
        }
    };
    // Mobile keyboards can shrink and pan the visual viewport without resizing
    // the layout viewport. Keep the native dialog inside the visible rectangle.
    Effect::new(move |_| {
        if !editor.open.get() {
            return None;
        }
        let viewport = web_sys::window()?.visual_viewport()?;
        let style = web_sys::HtmlElement::style(host.get()?.as_ref());
        let visible = viewport.clone();
        let fit = move || {
            for (property, value) in [
                ("--af-editor-visible-height", visible.height()),
                ("--af-editor-visible-width", visible.width()),
                ("--af-editor-visible-top", visible.offset_top()),
                ("--af-editor-visible-left", visible.offset_left()),
            ] {
                let _ = style.set_property(property, &format!("{value}px"));
            }
        };
        fit();
        let resize = fit.clone();
        Some([
            EventListener::new(&viewport, "resize", move |_| resize()),
            EventListener::new(&viewport, "scroll", move |_| fit()),
        ])
    });
    view! {
        <div class="af-editor-host" node_ref=host>
            <Modal open=editor.open title="Code editor">
                <div class="af-file-editor">
                    <div class="af-fx-ed-head">
                        <FxIcon name=FxIconName::FileCode />
                        <FileTitle path=editor.path fallback_key="Code editor" />
                        <div class="af-fx-ed-head-right">
                            <Show when=move || !editor.path.with(String::is_empty)>
                                <span
                                    role="status"
                                    class="af-v2-chip"
                                    data-tone=move || if dirty.get() { "warn" } else { "ok" }
                                >
                                    <Show when=move || !dirty.get()>
                                        <Icon name=IconName::Check />
                                    </Show>
                                    {move || tt(
                                        context,
                                        if dirty.get() { "Unsaved changes" } else { "Saved" },
                                    )}
                                </span>
                                <button
                                    type="button"
                                    class=move || {
                                        if dirty.get() && !readonly.get() {
                                            "af-v2-btn-primary"
                                        } else {
                                            "af-v2-btn"
                                        }
                                    }
                                    disabled=move || {
                                        readonly.get() || editor.saving.get() || editor.loading.get()
                                            || !dirty.get()
                                    }
                                    on:click=move |_| editor.save(false)
                                >
                                    <Show when=move || dirty.get() && !readonly.get()>
                                        <FxIcon name=FxIconName::Save />
                                    </Show>
                                    {move || tt(
                                        context,
                                        if editor.saving.get() { "Saving…" } else { "Save" },
                                    )}
                                </button>
                            </Show>
                            <button
                                type="button"
                                class="af-v2-icon-btn"
                                aria-label=move || tt(context, "Common.closeDialog")
                                title=move || tt(context, "Common.closeDialog")
                                on:click=move |_| editor.open.set(false)
                            >
                                <Icon name=IconName::X />
                            </button>
                        </div>
                    </div>
                    <Show when=move || editor.loading.get() && editor.path.with(String::is_empty)>
                        <div class="af-fx-ed-loading">
                            <SkeletonBox class="h-12" />
                        </div>
                    </Show>
                    <Show when=move || editor.path.with(String::is_empty) && !editor.failure.with(String::is_empty)>
                        <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(context, &editor.failure.get())}
                            </span>
                        </div>
                    </Show>
                    <For
                        each=move || editor.path.with(|path| (!path.is_empty()).then(|| path.clone()))
                        key=String::clone
                        children=move |path| {
                            view! {
                                <McBrowserCodeEditor
                                    value=editor.content
                                    crlf=Signal::derive(move || {
                                        editor.line_ending.get() == LineEnding::CrLf
                                    })
                                    history_epoch=editor.reloaded
                                    language=language(&path).to_owned()
                                    theme=Signal::derive(move || editor_theme.get())
                                    show_save=false
                                    readonly=Signal::derive(move || {
                                        readonly.get() || editor.saving.get() || editor.loading.get()
                                    })
                                    save_locked=readonly
                                    on_save=Callback::new(move |_: String| {
                                        if !readonly.get_untracked() && editor.dirty_untracked() {
                                            editor.save(false);
                                        }
                                    })
                                    toolbar_extra=move || {
                                        view! {
                                            <Show when=move || !editor.conflict.get()>
                                                <button
                                                    type="button"
                                                    class="af-btn af-v2-btn af-v2-btn--sm"
                                                    data-variant="ghost"
                                                    disabled=move || {
                                                        editor.saving.get() || editor.loading.get()
                                                            || editor.path.get().is_empty()
                                                    }
                                                    on:click=reload_file
                                                >
                                                    <Icon name=IconName::RefreshCw />
                                                    {move || tt(context, "Reload file")}
                                                </button>
                                            </Show>
                                        }
                                    }
                                    toolbar_meta=move || {
                                        view! {
                                            <span class="af-fx-ed-meta af-fx-hide-sm">
                                                <Icon name=IconName::ShieldCheck />
                                                {move || tt(context, "ETag guarded")}
                                            </span>
                                        }
                                    }
                                    banner=move || {
                                        view! {
                                            <Show when=move || editor.loading.get()>
                                                <div class="af-fx-ed-loading">
                                                    <SkeletonBox class="h-12" />
                                                </div>
                                            </Show>
                                            <Show when=move || !editor.conflict.get() && !editor.failure.with(String::is_empty)>
                                                <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                                                    <Icon name=IconName::CircleAlert />
                                                    <span class="af-fx-callout-body">
                                                        {move || tt(context, &editor.failure.get())}
                                                    </span>
                                                </div>
                                            </Show>
                                            <Show when=move || editor.conflict.get()>
                                                <div class="af-fx-callout af-editor-conflict af-fx-ed-banner" data-tone="warn" role="alert">
                                                    <Icon name=IconName::CircleAlert />
                                                    <span class="af-fx-callout-title">
                                                        {move || tt(context, "The file changed on the server")}
                                                    </span>
                                                    <span class="af-fx-callout-body">
                                                        {move || tt(
                                                            context,
                                                            "Your draft is intact. Reload to see the server version, or overwrite it with your draft.",
                                                        )}
                                                    </span>
                                                    <div class="af-fx-callout-acts">
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm"
                                                            disabled=move || editor.loading.get() || editor.saving.get()
                                                            on:click=reload_file
                                                        >
                                                            {move || tt(context, "Reload file")}
                                                        </button>
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm"
                                                            data-tone="warn"
                                                            disabled=move || readonly.get() || editor.saving.get()
                                                            on:click=move |_| overwrite.set(true)
                                                        >
                                                            {move || tt(context, "Overwrite with my draft…")}
                                                        </button>
                                                    </div>
                                                </div>
                                            </Show>
                                        }
                                    }
                                >
                                    <label class="af-fx-ed-field">
                                        <span class="af-fx-ed-lb">{move || tt(context, "Editor theme")}</span>
                                        <select
                                            id="mcbrowser-editor-theme"
                                            class="af-input af-fx-select af-fx-select--sm"
                                            data-testid="editor-theme-select"
                                            aria-label=move || tt(context, "Editor theme")
                                            prop:value=move || editor_theme.get()
                                            on:change=move |event| {
                                                let next = event_target_value(&event);
                                                if is_valid_editor_theme(&next) {
                                                    editor_theme.set(next);
                                                }
                                            }
                                        >
                                            {move || {
                                                let current = editor_theme.get();
                                                let mut options: Vec<String> = EDITOR_THEME_OPTIONS
                                                    .iter()
                                                    .map(|opt| (*opt).to_owned())
                                                    .collect();
                                                if is_valid_editor_theme(&current)
                                                    && !options.iter().any(|opt| opt == &current)
                                                {
                                                    options.push(current);
                                                }
                                                options
                                                    .into_iter()
                                                    .map(|theme_name| {
                                                        let label = editor_theme_label(&theme_name);
                                                        view! { <option value=theme_name>{label}</option> }
                                                    })
                                                    .collect_view()
                                            }}
                                        </select>
                                    </label>
                                </McBrowserCodeEditor>
                            }
                        }
                    />
                </div>
            </Modal>
        </div>
        <ConfirmDialog
            open=discard
            title="Discard unsaved changes?"
            message="Closing the editor will discard your unsaved changes."
            busy=editor.saving
            on_confirm=Callback::new(move |()| {
                editor.content.set(editor.baseline.get_untracked());
                discard.set(false);
                editor.open.set(false);
            })
        />
        <ConfirmDialog
            open=reload
            title="Reload server content?"
            message="Your unsaved draft will be replaced by the current server version."
            busy=editor.saving
            on_confirm=Callback::new(move |()| {
                reload.set(false);
                editor.load(editor.path.get_untracked());
            })
        />
        <ConfirmDialog
            open=overwrite
            title="Replace server content?"
            message="Save your draft over the current version. A further concurrent change will still be rejected."
            busy=editor.saving
            on_confirm=Callback::new(move |()| {
                overwrite.set(false);
                editor.save(true);
            })
        />
    }
}

#[cfg(test)]
mod line_ending_tests {
    use super::*;

    #[test]
    fn the_path_line_always_shows_the_full_path() {
        assert_eq!(
            full_path("atlas-cluster-policy.toml"),
            "/atlas-cluster-policy.toml"
        );
        assert_eq!(
            full_path("Configs/cluster/atlas-cluster-policy.toml"),
            "/Configs/cluster/atlas-cluster-policy.toml"
        );
        assert_eq!(full_path("/abs/name.txt"), "/abs/name.txt");
    }

    #[test]
    fn load_and_edit_agree_on_the_size_limit() {
        // One line ending: the raw bytes the load checks are the saved bytes the edit guard
        // counts, at the limit and one byte over it.
        let lf = "x".repeat(MAX_TEXT_EDITOR_BYTES - 1) + "\n";
        let crlf = "x".repeat(MAX_TEXT_EDITOR_BYTES - 2) + "\r\n";
        for (raw, crlf_ending) in [(lf, false), (crlf, true)] {
            assert!(opens_in_editor(&raw));
            let (text, ending) = normalize_line_endings(&raw);
            assert_eq!(ending == LineEnding::CrLf, crlf_ending);
            assert_eq!(af_web_ui::saved_len(&text, crlf_ending), raw.len());
            assert_eq!(restore_line_endings(&text, ending).len(), raw.len());
            assert!(!opens_in_editor(&format!("{raw}x")));
        }
        // Mixed endings (S5): under the limit as stored, over it once saved with CRLF. It
        // opens; the edit guard then allows only edits that do not grow it.
        let lines = MAX_TEXT_EDITOR_BYTES / 5;
        let mixed = "a\r\n".repeat(lines) + &"b\n".repeat(lines - 1);
        assert_eq!(mixed.len(), MAX_TEXT_EDITOR_BYTES - 2);
        assert!(opens_in_editor(&mixed));
        let (text, ending) = normalize_line_endings(&mixed);
        assert_eq!(ending, LineEnding::CrLf);
        assert!(af_web_ui::saved_len(&text, true) > MAX_TEXT_EDITOR_BYTES);
    }

    #[test]
    fn pure_crlf_loads_as_lf_and_saves_crlf_on_every_line() {
        let file = "[server]\r\nport = 80\r\nname = \"é\"\r\n";
        let (text, ending) = normalize_line_endings(file);
        assert_eq!(text, "[server]\nport = 80\nname = \"é\"\n");
        assert_eq!(ending, LineEnding::CrLf);
        assert_eq!(restore_line_endings(&text, ending), file);
    }

    #[test]
    fn pure_lf_is_unchanged_both_ways() {
        let file = "a\nb\n\nc";
        let (text, ending) = normalize_line_endings(file);
        assert_eq!((text.as_str(), ending), (file, LineEnding::Lf));
        assert_eq!(restore_line_endings(&text, ending), file);
        assert_eq!(normalize_line_endings(""), (String::new(), LineEnding::Lf));
    }

    #[test]
    fn mixed_endings_save_with_the_main_ending() {
        // Two CRLF, one LF: saved as CRLF throughout.
        let (text, ending) = normalize_line_endings("a\r\nb\r\nc\nd");
        assert_eq!((text.as_str(), ending), ("a\nb\nc\nd", LineEnding::CrLf));
        assert_eq!(restore_line_endings(&text, ending), "a\r\nb\r\nc\r\nd");
        // One CRLF, two LF: saved as LF throughout.
        let (text, ending) = normalize_line_endings("a\r\nb\nc\nd");
        assert_eq!((text.as_str(), ending), ("a\nb\nc\nd", LineEnding::Lf));
        assert_eq!(restore_line_endings(&text, ending), "a\nb\nc\nd");
        // A tie stays LF.
        assert_eq!(normalize_line_endings("a\r\nb\nc").1, LineEnding::Lf);
    }

    #[test]
    fn a_lone_cr_is_a_line_break() {
        let (text, ending) = normalize_line_endings("a\rb\rc");
        assert_eq!((text.as_str(), ending), ("a\nb\nc", LineEnding::Lf));
        // "\r\r\n" is a lone CR, then a CRLF; a trailing CR is a lone CR too.
        let (text, ending) = normalize_line_endings("a\r\r\nb\r");
        assert_eq!((text.as_str(), ending), ("a\n\nb\n", LineEnding::CrLf));
        assert_eq!(restore_line_endings(&text, ending), "a\r\n\r\nb\r\n");
    }

    #[test]
    fn crlf_file_is_clean_after_loading_and_an_edit_round_trips_as_crlf() {
        let owner = Owner::new();
        owner.with(|| {
            let editor = Editor::new(Callback::new(|()| {}));
            let file = "key = 1\r\nother = 2\r\n";
            // What `load` does with the server text.
            let (text, ending) = normalize_line_endings(file);
            editor.line_ending.set(ending);
            editor.content.set(text.clone());
            editor.baseline.set(text);
            assert!(!editor.dirty_untracked(), "an unedited CRLF file is dirty");
            // The textarea reports LF; an edit keeps the draft in LF.
            editor.content.set("key = 1\nadded = 3\nother = 2\n".into());
            assert!(editor.dirty_untracked());
            // What `save` sends.
            let body = restore_line_endings(
                &editor.content.get_untracked(),
                editor.line_ending.get_untracked(),
            )
            .into_owned();
            assert_eq!(body, "key = 1\r\nadded = 3\r\nother = 2\r\n");
            assert_eq!(
                normalize_line_endings(&body),
                (editor.content.get_untracked(), LineEnding::CrLf)
            );
        });
    }
}

#[cfg(test)]
mod busy_tests {
    use super::*;
    use crate::tabs::busy::BusyGuard;

    #[test]
    fn editor_operations_release_busy_after_session_cancellation_and_allow_retry() {
        let owner = Owner::new();
        owner.with(|| {
            let context = AppContext::new();
            let editor = Editor::new(Callback::new(|()| {}));
            for (busy, seq) in [
                (editor.loading, editor.load_seq),
                (editor.saving, editor.save_seq),
            ] {
                busy.set(true);
                seq.set(1);
                let epoch = context.session_epoch.get_untracked();
                let operation = BusyGuard::for_generation(busy, seq, 1);
                // A same-account recheck leaves the authorization lifetime intact.
                assert_eq!(context.session_epoch.get_untracked(), epoch);
                assert!(busy.get_untracked());
                context.session_epoch.update(|epoch| *epoch += 1);
                drop(operation);
                assert!(!busy.get_untracked());
                busy.set(true);
                seq.set(2);
                drop(BusyGuard::for_generation(busy, seq, 2));
                assert!(!busy.get_untracked(), "retry stayed locked");
            }
            assert!(!editor.loading.get_untracked() && !editor.saving.get_untracked());
        });
    }
}
