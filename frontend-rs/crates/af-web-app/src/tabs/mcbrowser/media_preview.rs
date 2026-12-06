use super::*;
use af_web_ui::{Icon, IconName};

fn icon_for_media_kind(kind: &str) -> FxIconName {
    match kind {
        "image" => FxIconName::FileImage,
        "video" => FxIconName::FileVideo,
        "audio" => FxIconName::FileAudio,
        "csv" => FxIconName::FileSpreadsheet,
        "pdf" | "epub" => FxIconName::FileText,
        _ => FxIconName::File,
    }
}

const ZOOM_STEPS: [u16; 8] = [50, 75, 100, 125, 150, 200, 250, 300];

fn next_zoom(current: u16, zoom_in: bool) -> u16 {
    let idx = ZOOM_STEPS
        .iter()
        .position(|step| *step == current)
        .unwrap_or(2);
    if zoom_in {
        ZOOM_STEPS[(idx + 1).min(ZOOM_STEPS.len() - 1)]
    } else {
        ZOOM_STEPS[idx.saturating_sub(1)]
    }
}

fn parse_subtitle_tracks(data: &Value, server: Option<&str>) -> Vec<(String, String, String)> {
    data["subtitles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|track| {
            let url = safe_subtitle_url_for_server(track["url"].as_str()?, server)?;
            let label = track["label"]
                .as_str()
                .or_else(|| track["name"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Subtitles")
                .to_owned();
            let lang = track["language"].as_str().unwrap_or_default().to_owned();
            Some((url, label, lang))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EpubChapterPreview {
    title: String,
    paragraphs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct EpubBookModel {
    title: String,
    author: String,
    language: String,
    description: String,
    chapters: Vec<EpubChapterPreview>,
}

fn epub_chapter_paragraphs(chapter: &Value) -> Vec<String> {
    if let Some(arr) = chapter["paragraphs"].as_array() {
        let items: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    chapter["text"]
        .as_str()
        .unwrap_or_default()
        .split("\n\n")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn decode_epub_preview(data: &Value, fallback_title: &str) -> Result<EpubBookModel, &'static str> {
    let chapters_raw = data["chapters"]
        .as_array()
        .ok_or("Invalid EPUB preview response")?;
    let title = data["title"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_title)
        .to_owned();
    let author = data["author"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let language = data["language"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let description = data["description"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let chapters = chapters_raw
        .iter()
        .enumerate()
        .map(|(idx, ch)| {
            let name = ch["title"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Chapter {}", idx + 1));
            EpubChapterPreview {
                title: name,
                paragraphs: epub_chapter_paragraphs(ch),
            }
        })
        .collect();
    Ok(EpubBookModel {
        title,
        author,
        language,
        description,
        chapters,
    })
}

#[component]
pub(crate) fn MediaPreview(
    open: RwSignal<bool>,
    path: RwSignal<String>,
    #[prop(into)] items: Signal<Vec<String>>,
    #[prop(into)] can_download: Signal<bool>,
    #[prop(optional)] on_edit: Option<Callback<String>>,
) -> impl IntoView {
    let context = app();
    let failed = RwSignal::new(false);
    let image_fallback = RwSignal::new(false);
    let zoom = RwSignal::new(100u16);
    let playback_rate = RwSignal::new("1".to_owned());
    let media_host = NodeRef::<leptos::html::Div>::new();
    let metadata = RwSignal::new(Value::Null);
    let subtitles = RwSignal::new(Vec::<(String, String, String)>::new());
    let csv_bytes = RwSignal::new(Option::<Vec<u8>>::None);
    let csv_delim = RwSignal::new("auto".to_owned());
    let csv_encoding = RwSignal::new("utf-8".to_owned());
    let epub_data = RwSignal::new(Option::<EpubBookModel>::None);
    let epub_chapter = RwSignal::new(0usize);
    let epub_font = RwSignal::new(15u8);
    let aux_loading = RwSignal::new(false);
    let aux_error = RwSignal::new(String::new());
    let aux_seq = RwSignal::new(0u64);
    let disposed = StoredValue::new_local(false);
    on_cleanup(move || {
        disposed.set_value(true);
    });

    let apply_playback_rate = move |raw_rate: &str| {
        let rate = raw_rate.parse::<f64>().unwrap_or(1.0).clamp(0.25, 4.0);
        if let Some(host) = media_host.get() {
            if let Ok(Some(media_el)) = host.query_selector("video, audio") {
                let _ = js_sys::Reflect::set(
                    media_el.as_ref(),
                    &JsValue::from_str("playbackRate"),
                    &JsValue::from_f64(rate),
                );
            }
        }
    };

    Effect::new(move |_| {
        context.session_epoch.track();
        context.server_epoch.track();
        context.area_revocation_epoch(PeerArea::Files);
        open.set(false);
        path.set(String::new());
        aux_seq.update(|seq| *seq += 1);
    });

    Effect::new(move |_| {
        let is_open = open.get();
        let target = path.get();
        let server_epoch = context.server_epoch.get();
        let server_id = context.active_server_id.get_untracked();
        aux_seq.update(|seq| *seq += 1);
        let ticket = aux_seq.get_untracked();
        failed.set(false);
        image_fallback.set(false);
        zoom.set(100);
        playback_rate.set("1".to_owned());
        metadata.set(Value::Null);
        subtitles.set(vec![]);
        csv_bytes.set(None);
        csv_delim.set("auto".to_owned());
        csv_encoding.set("utf-8".to_owned());
        epub_data.set(None);
        epub_chapter.set(0);
        aux_error.set(String::new());
        aux_loading.set(false);

        if !is_open || target.is_empty() || !context.can_read_area_untracked(PeerArea::Files) {
            return;
        }
        let kind = media_kind(&target);
        let auth = context.session_epoch.get_untracked();
        let files_grant = context.area_revocation_epoch_untracked(PeerArea::Files);
        match kind {
            "image" | "video" | "audio" => {
                let is_video = kind == "video";
                spawn_local(async move {
                    let mut have_subs = false;
                    let info_url = format!("{BASE}/media-info?path={}", encode(&target));
                    if let Ok(info) = ApiClient.get(&info_url).await {
                        if disposed.try_get_value() != Some(false)
                            || aux_seq.try_get_untracked() != Some(ticket)
                            || context.session_epoch.try_get_untracked() != Some(auth)
                            || context.server_epoch.try_get_untracked() != Some(server_epoch)
                            || context.area_revocation_epoch_untracked(PeerArea::Files)
                                != files_grant
                            || !context.can_read_area_untracked(PeerArea::Files)
                        {
                            return;
                        }
                        if is_video {
                            let tracks = parse_subtitle_tracks(&info, server_id.as_deref());
                            if !tracks.is_empty() {
                                have_subs = true;
                                subtitles.set(tracks);
                            }
                        }
                        if info.is_object() {
                            metadata.set(info);
                        }
                    }
                    if is_video && !have_subs {
                        let sub_url = format!("{BASE}/subtitles?path={}", encode(&target));
                        if let Ok(subs) = ApiClient.get(&sub_url).await {
                            if disposed.try_get_value() != Some(false)
                                || aux_seq.try_get_untracked() != Some(ticket)
                                || context.session_epoch.try_get_untracked() != Some(auth)
                                || context.server_epoch.try_get_untracked() != Some(server_epoch)
                                || context.area_revocation_epoch_untracked(PeerArea::Files)
                                    != files_grant
                                || !context.can_read_area_untracked(PeerArea::Files)
                            {
                                return;
                            }
                            let tracks = parse_subtitle_tracks(&subs, server_id.as_deref());
                            if !tracks.is_empty() {
                                subtitles.set(tracks);
                            }
                        }
                    }
                });
            }
            "csv" => {
                aux_loading.set(true);
                spawn_local(async move {
                    let url = format!("{BASE}/csv?path={}", encode(&target));
                    let result = async {
                        let resp = ApiClient.fetch(&url, "GET", None).await?;
                        let resp = checked(context, resp).await?;
                        let blob = resp
                            .blob_limited(MAX_CSV_PREVIEW_BYTES as u32, "text/csv")
                            .await?;
                        let buffer = JsFuture::from(blob.array_buffer())
                            .await
                            .map_err(js_error)?;
                        Ok::<_, ApiError>(js_sys::Uint8Array::new(&buffer).to_vec())
                    }
                    .await;
                    if disposed.try_get_value() != Some(false)
                        || aux_seq.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(auth)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                        || !context.can_read_area_untracked(PeerArea::Files)
                    {
                        return;
                    }
                    aux_loading.set(false);
                    match result {
                        Ok(raw_bytes) => csv_bytes.set(Some(raw_bytes)),
                        Err(err) => aux_error.set(err.to_string()),
                    }
                });
            }
            "epub" => {
                aux_loading.set(true);
                spawn_local(async move {
                    let url = format!("{BASE}/epub?path={}", encode(&target));
                    let result = ApiClient.get(&url).await;
                    if disposed.try_get_value() != Some(false)
                        || aux_seq.try_get_untracked() != Some(ticket)
                        || context.session_epoch.try_get_untracked() != Some(auth)
                        || context.server_epoch.try_get_untracked() != Some(server_epoch)
                        || context.area_revocation_epoch_untracked(PeerArea::Files) != files_grant
                        || !context.can_read_area_untracked(PeerArea::Files)
                    {
                        return;
                    }
                    aux_loading.set(false);
                    match result {
                        Ok(book) => match decode_epub_preview(&book, leaf(&target)) {
                            Ok(parsed) => epub_data.set(Some(parsed)),
                            Err(msg) => aux_error.set(msg.to_owned()),
                        },
                        Err(err) => aux_error.set(err.to_string()),
                    }
                });
            }
            _ => {}
        }
    });

    let nav_position = Memo::new(move |_| {
        let current = path.get();
        let list = items.get();
        list.iter()
            .position(|entry| entry == &current)
            .map(|idx| (idx, list.len()))
    });

    let csv_parsed = Memo::new(move |_| {
        let encoding = csv_encoding.get();
        let delim_choice = csv_delim.get();
        let current_path = path.get();
        csv_bytes.with(|maybe_bytes| {
            let bytes = maybe_bytes.as_deref()?;
            match decode_csv_bytes(bytes, &encoding) {
                Ok(raw) => {
                    let delim = match delim_choice.as_str() {
                        "," => ',',
                        ";" => ';',
                        "\t" => '\t',
                        "|" => '|',
                        _ => detect_csv_delimiter(&raw, &current_path),
                    };
                    Some(Ok(parse_csv_preview(&raw, delim, MAX_CSV_PREVIEW_ROWS)))
                }
                Err(msg) => Some(Err(msg)),
            }
        })
    });

    view! {
        <div class="af-media-host">
            <Modal open title="Media preview">
                <div class="af-fx-mp-shell">
                    <div class="af-fx-ed-head">
                        {move || view! { <FxIcon name=icon_for_media_kind(media_kind(&path.get())) /> }}
                        // The editor header's name-and-path block.
                        <FileTitle path=path fallback_key="Media preview" />
                        <div class="af-fx-ed-head-right">
                            <Show when=move || nav_position.get().is_some_and(|(_, total)| total > 1)>
                                <span class="af-fx-mp-nav">
                                    <button
                                        type="button"
                                        class="af-v2-icon-btn af-v2-icon-btn--sm"
                                        data-testid="media-preview-prev"
                                        aria-label=move || tt(context, "Previous")
                                        title=move || tt(context, "Previous")
                                        disabled=move || nav_position.get().is_none_or(|(idx, _)| idx == 0)
                                        on:click=move |_| {
                                            if let Some((idx, _)) = nav_position.get_untracked() {
                                                if idx > 0 {
                                                    if let Some(prev) = items.with_untracked(|list| list.get(idx - 1).cloned()) {
                                                        path.set(prev);
                                                    }
                                                }
                                            }
                                        }
                                    >
                                        <FxIcon name=FxIconName::ChevronLeft />
                                    </button>
                                    <span class="af-fx-num">
                                        {move || {
                                            nav_position
                                                .get()
                                                .map(|(idx, total)| format!("{} / {total}", idx + 1))
                                                .unwrap_or_default()
                                        }}
                                    </span>
                                    <button
                                        type="button"
                                        class="af-v2-icon-btn af-v2-icon-btn--sm"
                                        data-testid="media-preview-next"
                                        aria-label=move || tt(context, "Next")
                                        title=move || tt(context, "Next")
                                        disabled=move || {
                                            nav_position
                                                .get()
                                                .is_none_or(|(idx, total)| idx + 1 >= total)
                                        }
                                        on:click=move |_| {
                                            if let Some((idx, total)) = nav_position.get_untracked() {
                                                if idx + 1 < total {
                                                    if let Some(next) = items.with_untracked(|list| list.get(idx + 1).cloned()) {
                                                        path.set(next);
                                                    }
                                                }
                                            }
                                        }
                                    >
                                        <FxIcon name=FxIconName::ChevronRight />
                                    </button>
                                </span>
                                <span class="af-fx-vsep" aria-hidden="true"></span>
                            </Show>
                            <button
                                type="button"
                                class="af-v2-icon-btn"
                                aria-label=move || tt(context, "Common.closeDialog")
                                title=move || tt(context, "Common.closeDialog")
                                on:click=move |_| open.set(false)
                            >
                                <Icon name=IconName::X />
                            </button>
                        </div>
                    </div>

                    <div class="af-fx-mp-body" node_ref=media_host>
                        {move || {
                            context.active_server_id.track();
                            context.server_epoch.track();
                            let current_path = path.get();
                            if current_path.is_empty() {
                                return ().into_any();
                            }
                            let encoded_path = encode(&current_path);
                            let src = mcbrowser_media_url_encoded(&encoded_path);
                            let big_src = mcbrowser_preview_big_url_encoded(&encoded_path);
                            match media_kind(&current_path) {
                                "image" => {
                                    let alt = leaf(&current_path).to_owned();
                                    view! {
                                        <div class="af-fx-ed-tools">
                                            <span class="af-fx-mp-zoom">
                                                <button
                                                    type="button"
                                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                                    data-testid="image-zoom-out"
                                                    aria-label=move || tt(context, "Zoom out")
                                                    title=move || tt(context, "Zoom out")
                                                    disabled=move || zoom.get() <= ZOOM_STEPS[0]
                                                    on:click=move |_| zoom.update(|z| *z = next_zoom(*z, false))
                                                >
                                                    <FxIcon name=FxIconName::Minus />
                                                </button>
                                                <span class="af-fx-num">
                                                    {move || format!("{}%", zoom.get())}
                                                </span>
                                                <button
                                                    type="button"
                                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                                    data-testid="image-zoom-in"
                                                    aria-label=move || tt(context, "Zoom in")
                                                    title=move || tt(context, "Zoom in")
                                                    disabled={move || zoom.get() >= ZOOM_STEPS[ZOOM_STEPS.len() - 1]}
                                                    on:click=move |_| zoom.update(|z| *z = next_zoom(*z, true))
                                                >
                                                    <Icon name=IconName::Plus />
                                                </button>
                                            </span>
                                            <button
                                                type="button"
                                                class="af-v2-btn af-v2-btn--sm"
                                                data-variant="ghost"
                                                disabled=move || zoom.get() == 100
                                                on:click=move |_| zoom.set(100)
                                            >
                                                {move || tt(context, "Reset zoom")}
                                            </button>
                                        </div>
                                        <div class="af-fx-mp-stage af-v2-scroll">
                                            <img
                                                src=move || {
                                                    if image_fallback.get() {
                                                        src.clone()
                                                    } else {
                                                        big_src.clone()
                                                    }
                                                }
                                                alt=alt
                                                class=move || {
                                                    format!("af-fx-mp-img af-zoom-{}", zoom.get())
                                                }
                                                on:error=move |_| {
                                                    if !image_fallback.get_untracked() {
                                                        image_fallback.set(true);
                                                    } else {
                                                        failed.set(true);
                                                    }
                                                }
                                            />
                                        </div>
                                    }
                                        .into_any()
                                }
                                "video" => {
                                    view! {
                                        <div class="af-fx-ed-tools">
                                            <label class="af-fx-ed-field">
                                                <span class="af-fx-ed-lb">
                                                    {move || tt(context, "Playback speed")}
                                                </span>
                                                <select
                                                    class="af-fx-select af-fx-select--sm"
                                                    data-testid="media-playback-speed"
                                                    prop:value=move || playback_rate.get()
                                                    on:change=move |event| {
                                                        let next = event_target_value(&event);
                                                        playback_rate.set(next.clone());
                                                        apply_playback_rate(&next);
                                                    }
                                                >
                                                    <option value="0.5">"0.5x"</option>
                                                    <option value="0.75">"0.75x"</option>
                                                    <option value="1">"1x"</option>
                                                    <option value="1.25">"1.25x"</option>
                                                    <option value="1.5">"1.5x"</option>
                                                    <option value="2">"2x"</option>
                                                </select>
                                            </label>
                                            <Show when=move || !subtitles.with(Vec::is_empty)>
                                                <span class="af-fx-meta">
                                                    {move || tt_with(
                                                        context,
                                                        "{count} subtitle tracks",
                                                        &[("count", &subtitles.with(Vec::len).to_string())],
                                                    )}
                                                </span>
                                            </Show>
                                        </div>
                                        <div class="af-fx-mp-stage af-v2-scroll">
                                            <video
                                                src=src
                                                controls
                                                preload="metadata"
                                                class="af-fx-mp-video"
                                                on:play=move |_| apply_playback_rate(&playback_rate.get_untracked())
                                                on:error=move |_| failed.set(true)
                                            >
                                                <For
                                                    each=move || subtitles.get()
                                                    key=|(url, _, _)| url.clone()
                                                    children=move |(url, label, lang)| {
                                                        view! {
                                                            <track
                                                                kind="subtitles"
                                                                src=url
                                                                label=label
                                                                srclang=lang
                                                            />
                                                        }
                                                    }
                                                />
                                                {move || tt(context, "Video playback is unavailable.")}
                                            </video>
                                        </div>
                                    }
                                        .into_any()
                                }
                                "audio" => {
                                    view! {
                                        <div class="af-fx-ed-tools">
                                            <label class="af-fx-ed-field">
                                                <span class="af-fx-ed-lb">
                                                    {move || tt(context, "Playback speed")}
                                                </span>
                                                <select
                                                    class="af-fx-select af-fx-select--sm"
                                                    data-testid="media-playback-speed"
                                                    prop:value=move || playback_rate.get()
                                                    on:change=move |event| {
                                                        let next = event_target_value(&event);
                                                        playback_rate.set(next.clone());
                                                        apply_playback_rate(&next);
                                                    }
                                                >
                                                    <option value="0.5">"0.5x"</option>
                                                    <option value="0.75">"0.75x"</option>
                                                    <option value="1">"1x"</option>
                                                    <option value="1.25">"1.25x"</option>
                                                    <option value="1.5">"1.5x"</option>
                                                    <option value="2">"2x"</option>
                                                </select>
                                            </label>
                                        </div>
                                        <div class="af-fx-mp-stage af-fx-mp-stage--center af-v2-scroll">
                                            <audio
                                                src=src
                                                controls
                                                preload="metadata"
                                                class="af-fx-mp-audio"
                                                on:play=move |_| apply_playback_rate(&playback_rate.get_untracked())
                                                on:error=move |_| failed.set(true)
                                            >
                                                {move || tt(context, "Audio playback is unavailable.")}
                                            </audio>
                                        </div>
                                    }
                                        .into_any()
                                }
                                "pdf" => {
                                    let file_name = leaf(&current_path).to_owned();
                                    view! {
                                        <div class="af-fx-mp-stage af-fx-mp-stage--center af-v2-scroll">
                                            <div class="af-fx-mp-doc">
                                                <FxIcon name=FxIconName::FileText />
                                                <h3>{file_name}</h3>
                                                <p>
                                                    {move || tt(context, "PDF document · application/pdf")}
                                                </p>
                                                <a
                                                    class="af-v2-btn-primary"
                                                    href=src
                                                    target="_blank"
                                                    rel="noopener noreferrer"
                                                >
                                                    <FxIcon name=FxIconName::ExternalLink />
                                                    {move || tt(context, "Open PDF in new tab")}
                                                </a>
                                            </div>
                                        </div>
                                    }
                                        .into_any()
                                }
                                "csv" => {
                                    let edit_target = current_path.clone();
                                    view! {
                                        <div class="af-fx-mp-kind-wrap" data-testid="csv-preview">
                                            <div class="af-fx-ed-tools">
                                                <label class="af-fx-ed-field">
                                                    <span class="af-fx-ed-lb">
                                                        {move || tt(context, "Delimiter")}
                                                    </span>
                                                    <select
                                                        class="af-fx-select af-fx-select--sm"
                                                        data-testid="csv-delimiter-select"
                                                        prop:value=move || csv_delim.get()
                                                        on:change=move |event| csv_delim.set(event_target_value(&event))
                                                    >
                                                        <option value="auto">{move || tt(context, "Auto")}</option>
                                                        <option value=",">{move || tt(context, "Comma (,)")}</option>
                                                        <option value=";">{move || tt(context, "Semicolon (;)")}</option>
                                                        <option value="\t">{move || tt(context, "Tab")}</option>
                                                        <option value="|">{move || tt(context, "Pipe (|)")}</option>
                                                    </select>
                                                </label>
                                                <label class="af-fx-ed-field">
                                                    <span class="af-fx-ed-lb">
                                                        {move || tt(context, "Encoding")}
                                                    </span>
                                                    <select
                                                        class="af-fx-select af-fx-select--sm af-fx-mono"
                                                        data-testid="csv-encoding-select"
                                                        aria-label=move || tt(context, "Encoding")
                                                        prop:value=move || csv_encoding.get()
                                                        on:change=move |event| csv_encoding.set(event_target_value(&event))
                                                    >
                                                        {CSV_ENCODING_OPTIONS
                                                            .iter()
                                                            .map(|enc| {
                                                                let enc_val = (*enc).to_owned();
                                                                let enc_label = (*enc).to_owned();
                                                                view! { <option value=enc_val>{enc_label}</option> }
                                                            })
                                                            .collect_view()}
                                                    </select>
                                                </label>
                                                {move || {
                                                    csv_parsed.get().and_then(|outcome| outcome.ok()).map(|parsed| {
                                                        let shown = parsed.rows.len();
                                                        let total = parsed.total_rows;
                                                        let truncated = parsed.truncated;
                                                        view! {
                                                            <span class="af-fx-meta af-fx-num">
                                                                {move || {
                                                                    if truncated {
                                                                        tt_with(
                                                                            context,
                                                                            "Showing {shown} of {total} rows",
                                                                            &[
                                                                                ("shown", &shown.to_string()),
                                                                                ("total", &total.to_string()),
                                                                            ],
                                                                        )
                                                                    } else {
                                                                        tt_with(
                                                                            context,
                                                                            "{total} rows",
                                                                            &[("total", &total.to_string())],
                                                                        )
                                                                    }
                                                                }}
                                                            </span>
                                                        }
                                                    })
                                                }}
                                                <span class="af-fx-spacer"></span>
                                                {on_edit.map(|cb| {
                                                    let edit_path = edit_target.clone();
                                                    view! {
                                                        <button
                                                            type="button"
                                                            class="af-v2-btn af-v2-btn--sm"
                                                            on:click=move |_| {
                                                                open.set(false);
                                                                cb.run(edit_path.clone());
                                                            }
                                                        >
                                                            {move || tt(context, "Open in code editor")}
                                                        </button>
                                                    }
                                                })}
                                            </div>
                                            <div class="af-fx-mp-stage af-fx-mp-stage--flush af-v2-scroll">
                                                <Show when=move || aux_loading.get()>
                                                    <div class="af-fx-mp-pad">
                                                        <SkeletonBox class="h-44" />
                                                    </div>
                                                </Show>
                                                <Show when=move || !aux_error.get().is_empty()>
                                                    <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                                                        <Icon name=IconName::CircleAlert />
                                                        <span class="af-fx-callout-body">
                                                            {move || tt(context, &aux_error.get())}
                                                        </span>
                                                    </div>
                                                </Show>
                                                {move || {
                                                    csv_parsed.get().map(|outcome| match outcome {
                                                        Err(decode_err) => view! {
                                                            <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                                                                <Icon name=IconName::CircleAlert />
                                                                <span class="af-fx-callout-body">
                                                                    {move || tt(context, decode_err)}
                                                                </span>
                                                            </div>
                                                        }
                                                        .into_any(),
                                                        Ok(parsed) => {
                                                            let headers = parsed.headers;
                                                            let rows = parsed.rows;
                                                            view! {
                                                                <div class="af-fx-tbl-wrap">
                                                                    <table class="af-fx-tbl af-fx-mp-csv">
                                                                        <thead>
                                                                            <tr>
                                                                                {headers
                                                                                    .into_iter()
                                                                                    .map(|header| {
                                                                                        view! { <th>{header}</th> }
                                                                                    })
                                                                                    .collect_view()}
                                                                            </tr>
                                                                        </thead>
                                                                        <tbody>
                                                                            {rows
                                                                                .into_iter()
                                                                                .map(|cols| {
                                                                                    view! {
                                                                                        <tr>
                                                                                            {cols
                                                                                                .into_iter()
                                                                                                .map(|cell| {
                                                                                                    view! { <td>{cell}</td> }
                                                                                                })
                                                                                                .collect_view()}
                                                                                        </tr>
                                                                                    }
                                                                                })
                                                                                .collect_view()}
                                                                        </tbody>
                                                                    </table>
                                                                </div>
                                                            }
                                                            .into_any()
                                                        }
                                                    })
                                                }}
                                            </div>
                                        </div>
                                    }
                                        .into_any()
                                }
                                "epub" => {
                                    view! {
                                        <div class="af-fx-mp-kind-wrap" data-testid="epub-preview">
                                            {move || {
                                                epub_data.get().map(|book| {
                                                    let chapter_count = book.chapters.len();
                                                    let chapter_titles: Vec<(usize, String)> = book
                                                        .chapters
                                                        .iter()
                                                        .enumerate()
                                                        .map(|(idx, ch)| (idx, ch.title.clone()))
                                                        .collect();
                                                    let active_idx = epub_chapter
                                                        .get()
                                                        .min(chapter_count.saturating_sub(1));
                                                    let paragraphs = book
                                                        .chapters
                                                        .get(active_idx)
                                                        .map(|ch| ch.paragraphs.clone())
                                                        .unwrap_or_default();
                                                    let byline = match (book.author.is_empty(), book.language.is_empty()) {
                                                        (false, false) => format!("{} · {}", book.author, book.language),
                                                        (false, true) => book.author.clone(),
                                                        (true, false) => book.language.clone(),
                                                        (true, true) => String::new(),
                                                    };
                                                    view! {
                                                        <div class="af-fx-ed-tools">
                                                            {(!chapter_titles.is_empty()).then(|| view! {
                                                                <button
                                                                    type="button"
                                                                    class="af-v2-btn af-v2-btn--sm"
                                                                    data-variant="ghost"
                                                                    disabled=move || epub_chapter.get() == 0
                                                                    on:click=move |_| epub_chapter.update(|c| *c = c.saturating_sub(1))
                                                                >
                                                                    {move || tt(context, "Previous chapter")}
                                                                </button>
                                                                <select
                                                                    class="af-fx-select af-fx-select--sm af-fx-mp-epub-select"
                                                                    data-testid="epub-chapter-select"
                                                                    aria-label=move || tt(context, "EPUB chapter")
                                                                    prop:value=move || active_idx.to_string()
                                                                    on:change=move |event| {
                                                                        if let Ok(parsed) = event_target_value(&event).parse::<usize>() {
                                                                            epub_chapter.set(parsed);
                                                                        }
                                                                    }
                                                                >
                                                                    {chapter_titles
                                                                        .into_iter()
                                                                        .map(|(idx, label)| {
                                                                            view! { <option value=idx.to_string()>{label}</option> }
                                                                        })
                                                                        .collect_view()}
                                                                </select>
                                                                <button
                                                                    type="button"
                                                                    class="af-v2-btn af-v2-btn--sm"
                                                                    data-variant="ghost"
                                                                    disabled=move || {
                                                                        chapter_count == 0 || epub_chapter.get() + 1 >= chapter_count
                                                                    }
                                                                    on:click=move |_| {
                                                                        epub_chapter.update(|c| {
                                                                            if *c + 1 < chapter_count {
                                                                                *c += 1;
                                                                            }
                                                                        })
                                                                    }
                                                                >
                                                                    {move || tt(context, "Next chapter")}
                                                                </button>
                                                            })}
                                                            <span class="af-fx-spacer"></span>
                                                            <span class="af-fx-mp-zoom">
                                                                <button
                                                                    type="button"
                                                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                                                    aria-label=move || tt(context, "Decrease font size")
                                                                    title=move || tt(context, "Decrease font size")
                                                                    disabled=move || epub_font.get() <= 12
                                                                    on:click=move |_| epub_font.update(|f| *f = f.saturating_sub(1).max(12))
                                                                >
                                                                    <FxIcon name=FxIconName::Minus />
                                                                </button>
                                                                <span class="af-fx-num">
                                                                    {move || format!("{}px", epub_font.get())}
                                                                </span>
                                                                <button
                                                                    type="button"
                                                                    class="af-v2-icon-btn af-v2-icon-btn--sm"
                                                                    aria-label=move || tt(context, "Increase font size")
                                                                    title=move || tt(context, "Increase font size")
                                                                    disabled={move || epub_font.get() >= 24}
                                                                    on:click=move |_| epub_font.update(|f| *f = (*f + 1).min(24))
                                                                >
                                                                    <Icon name=IconName::Plus />
                                                                </button>
                                                            </span>
                                                        </div>
                                                        <div class="af-fx-mp-stage af-fx-mp-stage--prose af-v2-scroll">
                                                            <div class="af-fx-mp-epub-book">
                                                                <div class="af-fx-mp-epub-meta">
                                                                    <h3>{book.title}</h3>
                                                                    {(!byline.is_empty()).then(|| view! {
                                                                        <p class="af-fx-meta">{byline}</p>
                                                                    })}
                                                                    {(!book.description.is_empty()).then(|| view! {
                                                                        <p class="af-fx-mp-epub-desc">{book.description}</p>
                                                                    })}
                                                                </div>
                                                                <article class=move || {
                                                                    format!(
                                                                        "af-fx-mp-epub-article af-editor-fs-{}",
                                                                        epub_font.get()
                                                                    )
                                                                }>
                                                                    {if paragraphs.is_empty() {
                                                                        view! {
                                                                            <p class="af-fx-meta">
                                                                                {move || tt(context, "This chapter contains no readable text.")}
                                                                            </p>
                                                                        }
                                                                            .into_any()
                                                                    } else {
                                                                        paragraphs
                                                                            .into_iter()
                                                                            .map(|paragraph| view! { <p>{paragraph}</p> })
                                                                            .collect_view()
                                                                            .into_any()
                                                                    }}
                                                                </article>
                                                            </div>
                                                        </div>
                                                    }
                                                })
                                            }}
                                            <Show when=move || aux_loading.get()>
                                                <div class="af-fx-mp-stage af-v2-scroll">
                                                    <div class="af-fx-mp-pad">
                                                        <SkeletonBox class="h-44" />
                                                    </div>
                                                </div>
                                            </Show>
                                            <Show when=move || !aux_error.get().is_empty()>
                                                <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                                                    <Icon name=IconName::CircleAlert />
                                                    <span class="af-fx-callout-body">
                                                        {move || tt(context, &aux_error.get())}
                                                    </span>
                                                </div>
                                            </Show>
                                        </div>
                                    }
                                        .into_any()
                                }
                                _ => {
                                    view! {
                                        <div class="af-fx-mp-stage af-fx-mp-stage--center af-v2-scroll">
                                            <EmptyState
                                                title="Preview unavailable"
                                                description="Download this file to open it in a compatible application."
                                            />
                                        </div>
                                    }
                                        .into_any()
                                }
                            }
                        }}
                    </div>

                    <Show when=move || failed.get()>
                        <div class="af-fx-callout af-fx-ed-banner" data-tone="bad" role="alert">
                            <Icon name=IconName::CircleAlert />
                            <span class="af-fx-callout-body">
                                {move || tt(
                                    context,
                                    "Preview could not load. Check file permissions or download the original.",
                                )}
                            </span>
                        </div>
                    </Show>

                    <div class="af-fx-mp-foot">
                        <Show when=move || metadata.with(Value::is_object)>
                            <span class="af-fx-num" data-testid="media-preview-metadata">
                                {move || {
                                    metadata.with(|info| {
                                        let mut parts = Vec::new();
                                        if let (Some(w), Some(h)) = (
                                            info["resolution"]["width"].as_u64(),
                                            info["resolution"]["height"].as_u64(),
                                        ) {
                                            parts.push(format!("{w}×{h}"));
                                        }
                                        if let Some(ct) = info["content_type"].as_str().filter(|s| !s.is_empty()) {
                                            parts.push(ct.to_owned());
                                        }
                                        if let Some(size) = info["size"].as_u64() {
                                            parts.push(bytes(size));
                                        }
                                        parts.join(" · ")
                                    })
                                }}
                            </span>
                        </Show>
                        <Show when=move || can_download.get() && !path.with(String::is_empty)>
                            <a
                                class="af-v2-btn af-v2-btn--sm af-fx-mp-dl"
                                href=move || {
                                    context.server_epoch.track();
                                    let server = context.active_server_id.get();
                                    mcbrowser_preview_download_href(server.as_deref(), &encode(&path.get()))
                                        .unwrap_or_default()
                                }
                                download=move || leaf(&path.get()).to_owned()
                            >
                                <FxIcon name=FxIconName::Download />
                                {move || tt(context, "Download original")}
                            </a>
                        </Show>
                    </div>
                </div>
            </Modal>
        </div>
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn preview_helpers_bound_zoom_filter_subtitles_and_extract_inert_epub_paragraphs() {
        assert_eq!(next_zoom(100, true), 125);
        assert_eq!(next_zoom(300, true), 300);
        assert_eq!(next_zoom(50, false), 50);

        let subs = json!({
            "subtitles": [
                {
                    "url": "/api/v1/auth/mcbrowser/subtitle?path=clip.en.vtt",
                    "label": "English",
                    "language": "en"
                },
                {
                    "url": "https://evil.example/inject.vtt",
                    "label": "Evil",
                    "language": "xx"
                }
            ]
        });
        let parsed_subs = parse_subtitle_tracks(&subs, None);
        assert_eq!(parsed_subs.len(), 1);
        assert_eq!(parsed_subs[0].1, "English");

        let ch_paragraphs = epub_chapter_paragraphs(&json!({
            "paragraphs": ["  First <script>x</script>  ", "", "Second"]
        }));
        assert_eq!(ch_paragraphs, vec!["First <script>x</script>", "Second"]);

        let ch_fallback = epub_chapter_paragraphs(&json!({
            "text": "Para one\n\nPara two"
        }));
        assert_eq!(ch_fallback, vec!["Para one", "Para two"]);

        let valid_book = decode_epub_preview(
            &json!({
                "path": "book.epub",
                "title": "Guide",
                "author": "Team",
                "language": "en",
                "description": null,
                "chapters": [
                    { "id": "c1", "title": "", "href": "c1.xhtml", "paragraphs": ["Hello"], "text": "Hello" }
                ]
            }),
            "book.epub",
        )
        .expect("valid epub");
        assert_eq!(valid_book.title, "Guide");
        assert_eq!(valid_book.language, "en");
        assert_eq!(valid_book.chapters[0].title, "Chapter 1");
        assert!(decode_epub_preview(&json!({"title": "broken"}), "book.epub").is_err());
    }

    struct ActiveServerGuard;
    impl ActiveServerGuard {
        fn new(server: Option<&str>) -> Self {
            af_web_core::api::set_active_server(server.map(str::to_string));
            Self
        }
    }
    impl Drop for ActiveServerGuard {
        fn drop(&mut self) {
            af_web_core::api::set_active_server(None);
        }
    }

    #[test]
    fn preview_media_subtitle_and_download_urls_stay_same_origin_for_active_peer() {
        let _guard = ActiveServerGuard::new(Some("media-2"));
        let subs = json!({
            "subtitles": [
                {
                    "url": "/api/v1/auth/mcbrowser/subtitle?path=movies%2Fclip.en.vtt",
                    "label": "English",
                    "language": "en"
                },
                {
                    "url": "https://evil.example/inject.vtt",
                    "label": "Evil",
                    "language": "xx"
                },
                {
                    "url": "/api/v1/peers/other/auth/mcbrowser/subtitle?path=clip.en.vtt",
                    "label": "Spoofed",
                    "language": "xx"
                }
            ]
        });
        let parsed_subs = parse_subtitle_tracks(&subs, Some("media-2"));
        assert_eq!(parsed_subs.len(), 1);
        assert_eq!(
            parsed_subs[0].0,
            "/api/v1/peers/media-2/auth/mcbrowser/subtitle?path=movies%2Fclip.en.vtt"
        );
        let video_src = mcbrowser_media_url_encoded("movies%2Fclip.mp4");
        assert_eq!(
            video_src,
            "/api/v1/peers/media-2/auth/mcbrowser/media?path=movies%2Fclip.mp4"
        );
        assert!(video_src.starts_with('/') && !video_src.starts_with("//"));
        assert!(parsed_subs[0].0.starts_with('/') && !parsed_subs[0].0.starts_with("//"));
        assert_eq!(
            mcbrowser_preview_big_url_encoded("photos%2Fhero.jpg"),
            "/api/v1/peers/media-2/auth/mcbrowser/preview/big?path=photos%2Fhero.jpg"
        );
        assert_eq!(
            mcbrowser_download_url_encoded("docs%2Fguide.pdf"),
            "/api/v1/peers/media-2/auth/mcbrowser/download?path=docs%2Fguide.pdf"
        );
        assert_eq!(
            mcbrowser_preview_download_href(Some("media-2"), "docs%2Fguide.pdf").as_deref(),
            Some("/api/v1/peers/media-2/auth/mcbrowser/download?path=docs%2Fguide.pdf")
        );
        assert_eq!(
            mcbrowser_preview_download_href(None, "docs%2Fguide.pdf").as_deref(),
            Some("/api/v1/auth/mcbrowser/download?path=docs%2Fguide.pdf")
        );
        assert_eq!(mcbrowser_preview_download_href(Some("media-2"), ""), None);
    }
}
