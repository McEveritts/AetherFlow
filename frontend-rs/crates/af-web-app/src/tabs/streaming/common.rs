//! Shared evidence formatting and browser download helpers.
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::spawn_local;
pub(super) fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}
pub(super) fn recorded(locale: &str, value: &Value, key: &str) -> String {
    let value = text(value, key);
    af_web_core::i18n::translate(
        locale,
        if value.trim().is_empty() {
            "Unrecorded"
        } else {
            &value
        },
    )
}
pub(super) fn duration(locale: &str, seconds: Option<f64>) -> String {
    match seconds.filter(|v| v.is_finite() && *v >= 0.0) {
        Some(v) => af_web_core::i18n::translate_with(
            locale,
            "{hours}h {minutes}m",
            &[
                ("hours", &(v as u64 / 3600).to_string()),
                ("minutes", &(v as u64 % 3600 / 60).to_string()),
            ],
        ),
        None => af_web_core::i18n::translate(locale, "Unrecorded"),
    }
}
pub(super) fn timestamp(raw: &str) -> Option<i64> {
    let mut value = raw.trim().replace(' ', "T");
    if value.is_empty() {
        return None;
    }
    if value.len() == 10 {
        value.push_str("T00:00:00Z");
    } else if !value.ends_with('Z')
        && !value
            .get(10..)
            .is_some_and(|s| s.contains('+') || s.contains('-'))
    {
        value.push('Z');
    }
    let millis = js_sys::Date::parse(&value);
    millis.is_finite().then_some(millis as i64)
}
pub(super) fn js_error(value: JsValue) -> String {
    value
        .as_string()
        .unwrap_or_else(|| "Browser download failed".into())
}
pub(super) fn download_blob(blob: &web_sys::Blob, filename: &str) -> Result<(), String> {
    let document = web_sys::window()
        .and_then(|w| w.document())
        .ok_or("Browser document unavailable")?;
    let body = document.body().ok_or("Browser document body unavailable")?;
    let url = web_sys::Url::create_object_url_with_blob(blob).map_err(js_error)?;
    let result = (|| {
        let link = document
            .create_element("a")
            .map_err(js_error)?
            .dyn_into::<web_sys::HtmlElement>()
            .map_err(|_| "Download element is unavailable".to_string())?;
        link.set_attribute("href", &url).map_err(js_error)?;
        link.set_attribute("download", filename).map_err(js_error)?;
        link.set_hidden(true);
        body.append_child(&link).map_err(js_error)?;
        link.click();
        link.remove();
        Ok(())
    })();
    // Let the browser consume the URL before revoking it, including on Safari.
    spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(1500).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    result
}
pub(super) fn download_text(content: &str, mime: &str, filename: &str) -> Result<(), String> {
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(content));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob =
        web_sys::Blob::new_with_str_sequence_and_options(&parts, &options).map_err(js_error)?;
    download_blob(&blob, filename)
}

pub(super) fn display(context: crate::state::AppContext, value: &str) -> String {
    crate::tabs::l10n::tt(
        context,
        if value.trim().is_empty() {
            "Unrecorded"
        } else {
            value
        },
    )
}

/// Fills a ` · `-separated catalog template and leaves out every part whose
/// value is unknown, so a line never reads `a · · b` or ends in a separator.
/// An empty result means nothing is known; the caller then shows nothing.
pub(super) fn join_known(template: &str, params: &[(&str, &str)]) -> String {
    template
        .split(" · ")
        .filter_map(|part| {
            let mut filled = String::with_capacity(part.len());
            let mut rest = part;
            while let Some(start) = rest.find('{') {
                filled.push_str(&rest[..start]);
                let Some(end) = rest[start..].find('}') else {
                    break;
                };
                let name = &rest[start + 1..start + end];
                match params.iter().find(|(key, _)| *key == name) {
                    Some((_, value)) if value.trim().is_empty() => return None,
                    Some((_, value)) => filled.push_str(value.trim()),
                    None => filled.push_str(&rest[start..=start + end]),
                }
                rest = &rest[start + end + 1..];
            }
            filled.push_str(rest);
            Some(filled)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// A bit rate for people: `48.2 Mbps`, or `320 kbps` below one megabit.
pub(super) fn bitrate(bits_per_second: f64) -> String {
    if !bits_per_second.is_finite() || bits_per_second < 0.0 {
        return String::new();
    }
    if bits_per_second >= 1_000_000.0 {
        format!("{:.1} Mbps", bits_per_second / 1_000_000.0)
    } else {
        format!("{:.0} kbps", bits_per_second / 1_000.0)
    }
}

/// A play method in the catalog's wording, the same as the filters and the
/// breakdown legend use; any other provider value is shown as words.
pub(super) fn play_method_label(context: crate::state::AppContext, raw: &str) -> String {
    let key = match raw.trim() {
        "DirectPlay" => "Direct Play",
        "DirectStream" => "Direct Stream",
        "Transcode" => "Transcode",
        "" => return String::new(),
        other => return value_label(context, other),
    };
    crate::tabs::l10n::tt(context, key)
}

/// A provider value as text: the catalog's wording where it has one (`Movie`,
/// `Unknown`), otherwise the identifier as words (`observed_session`).
pub(super) fn value_label(context: crate::state::AppContext, raw: &str) -> String {
    let raw = raw.trim();
    let translated = crate::tabs::l10n::tt(context, raw);
    if translated == raw {
        crate::tabs::l10n::fmt_label(raw)
    } else {
        translated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leptos::prelude::*;

    #[test]
    fn nonempty_server_sentinels_and_missing_metadata_follow_locale_changes() {
        let owner = Owner::new();
        owner.with(|| {
            let context = crate::state::AppContext::new();
            for sentinel in [
                "Unrecorded",
                "Unavailable",
                "Not configured",
                "Coming soon",
                "Unknown",
                "None",
            ] {
                let label = Memo::new(move |_| display(context, sentinel));
                context.locale.set("en".into());
                assert_eq!(label.get(), sentinel);
                context.locale.set("fr".into());
                assert_ne!(label.get(), sentinel);
                assert_eq!(
                    recorded("fr", &serde_json::json!({"value":sentinel}), "value"),
                    label.get()
                );
            }
            assert_eq!(display(context, ""), "Non enregistré");
            assert_eq!(display(context, "  "), "Non enregistré");
            assert_eq!(display(context, "server-identity"), "server-identity");
        });
    }

    #[test]
    fn known_parts_are_joined_and_unknown_parts_leave_no_separator() {
        let template = "As of {as_of} · expires {expires} · {scope} · {zone}";
        assert_eq!(
            join_known(
                template,
                &[
                    ("as_of", "Nov 28"),
                    ("expires", ""),
                    ("scope", "  "),
                    ("zone", "UTC")
                ],
            ),
            "As of Nov 28 · UTC"
        );
        assert_eq!(
            join_known(
                template,
                &[("as_of", ""), ("expires", ""), ("scope", ""), ("zone", "")],
            ),
            ""
        );
        // A value is inserted as written, even when it looks like a placeholder.
        assert_eq!(
            join_known(
                "{a} / {b} · {c} Mbps",
                &[("a", "{b}"), ("b", "2"), ("c", "")]
            ),
            "{b} / 2"
        );
        assert_eq!(join_known("{a} · {other}", &[("a", "1")]), "1 · {other}");
    }

    #[test]
    fn bit_rates_read_in_megabits_with_one_decimal() {
        assert_eq!(bitrate(48_200_000.0), "48.2 Mbps");
        assert_eq!(bitrate(2_400_000.0), "2.4 Mbps");
        assert_eq!(bitrate(320_000.0), "320 kbps");
        assert_eq!(bitrate(f64::NAN), "");
        assert_eq!(bitrate(-1.0), "");
    }
}
