use super::*;

static DEMO_STREAMING_MODE: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));

pub fn set_streaming_demo_mode(enabled: bool) {
    if let Ok(mut guard) = DEMO_STREAMING_MODE.lock() {
        *guard = enabled;
    }
}

pub fn is_streaming_demo_mode() -> bool {
    DEMO_STREAMING_MODE
        .lock()
        .map(|guard| *guard)
        .unwrap_or(false)
}

pub fn validate_server_url(raw_url: &str) -> anyhow::Result<String> {
    let parsed = url::Url::parse(raw_url.trim())
        .map_err(|_| anyhow::anyhow!("Invalid server URL format"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        anyhow::bail!("URL scheme must be http or https");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("URL must not contain credentials");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        anyhow::bail!("URL must not include query parameters or fragments");
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow::anyhow!("URL host is required"))?
        .to_lowercase();
    if host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok_and(forbidden_streaming_ip)
        || host == "metadata.google.internal"
        || host.ends_with(".metadata.google.internal")
        || host == "metadata.goog"
        || host == "instance-data"
    {
        anyhow::bail!("Disallowed target host");
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

pub fn forbidden_streaming_ip(address: std::net::IpAddr) -> bool {
    let block_cgnat = env::var("AETHERFLOW_BLOCK_CGNAT")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    match address {
        std::net::IpAddr::V4(address) => {
            let octets = address.octets();
            address.is_unspecified()
                || address.is_link_local()
                || octets[0] == 0
                || (block_cgnat && octets[0] == 100 && (octets[1] & 0xc0) == 64)
                || octets == [168, 63, 129, 16]
                || (octets[0] == 192
                    && ((octets[1] == 0 && (octets[2] == 0 || octets[2] == 2))
                        || (octets[1] == 88 && octets[2] == 99)))
                || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
                || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
                || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
                || octets[0] >= 224
        }
        std::net::IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map(|mapped| forbidden_streaming_ip(mapped.into()))
            .unwrap_or_else(|| {
                if address.is_loopback() {
                    return false;
                }
                if address.is_unspecified()
                    || address.is_multicast()
                    || address.is_unicast_link_local()
                {
                    return true;
                }
                let segments = address.segments();
                if (segments[0] & 0xfe00) == 0xfc00 {
                    return segments[..2] == [0xfd00, 0x0ec2];
                }
                if (segments[0] & 0xe000) != 0x2000 {
                    return true;
                }
                (segments[0] == 0x2001 && (segments[1] < 0x0200 || segments[1] == 0x0db8))
                    || segments[0] == 0x2002
                    || (segments[0] == 0x3fff && segments[1] < 0x1000)
            }),
    }
}

struct StreamingResolver;

impl reqwest::dns::Resolve for StreamingResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let hostname = name.as_str().to_string();
        Box::pin(async move {
            let addresses: Vec<_> = tokio::net::lookup_host((hostname.as_str(), 0))
                .await?
                .collect();
            if addresses.is_empty()
                || addresses
                    .iter()
                    .any(|address| forbidden_streaming_ip(address.ip()))
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "Disallowed resolved media-server address",
                )
                .into());
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

pub fn streaming_http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(std::sync::Arc::new(StreamingResolver))
}

/// Returns `true` when `play_method` represents a server-buffered stream
/// (Transcode or DirectStream). DirectPlay, empty, and unknown methods return `false`.
pub fn supports_server_buffer_method(play_method: &str) -> bool {
    matches!(
        play_method.trim().to_ascii_lowercase().as_str(),
        "transcode" | "transcoding" | "directstream" | "direct_stream" | "direct stream"
    )
}

/// Returns `true` when `raw` names a still-image codec commonly used for
/// embedded cover art rather than video (`mjpeg`, `mjpg`, `png`, `jpeg`, `jpg`,
/// `bmp`, `gif`, `webp`; case-insensitive, trimmed).
pub fn is_image_codec(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "mjpeg" | "mjpg" | "png" | "jpeg" | "jpg" | "bmp" | "gif" | "webp"
    )
}

/// Returns `true` when `raw` names an audio-like item type under Contract 17
/// (`audio`, `audiobook`, `track`, `podcast`, `musicvideo`, `music_video`,
/// `music video`; case-insensitive, trimmed).
pub fn is_audio_like_item_type(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "audio" | "audiobook" | "track" | "podcast" | "musicvideo" | "music_video" | "music video"
    )
}

/// Returns `true` when `raw` names the audio-only transcode sentinel
/// (`"audio-only"`, `"audio only"`, or `"audio_only"`, case-insensitive, trimmed).
pub fn is_audio_only_hw_accel(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "audio-only" | "audio only" | "audio_only"
    )
}

/// Returns `true` when `raw` names a real hardware acceleration engine rather
/// than an empty, unknown, audio-only, or software/CPU sentinel
/// (`""`, `"none"`, `"software"`, `"sw"`, `"cpu"`, `"software cpu"`, `"unknown"`,
/// `"audio-only"`, `"audio only"`, `"audio_only"`).
pub fn is_hardware_accel(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || is_audio_only_hw_accel(trimmed) {
        return false;
    }
    !matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "none" | "software" | "sw" | "cpu" | "software cpu" | "unknown"
    )
}

/// Computes seconds buffered ahead of `position_secs` from a transcoder
/// completion percentage (`0.0..=100.0`, e.g. Jellyfin/Emby
/// `TranscodingInfo.CompletionPercentage` or Plex `TranscodeSession.progress`).
///
/// Returns `None` for Direct Play, unknown play methods, or when inputs are missing/invalid.
/// Clamps the result to `0..=remaining_duration`.
pub fn compute_buffered_secs_from_pct(
    play_method: &str,
    completion_pct: Option<f64>,
    position_secs: i64,
    duration_secs: i64,
) -> Option<i64> {
    if !supports_server_buffer_method(play_method) || duration_secs <= 0 {
        return None;
    }
    let pct = completion_pct?;
    if !pct.is_finite() || pct < 0.0 {
        return None;
    }
    let clamped_pct = pct.clamp(0.0, 100.0);
    let pos = position_secs.clamp(0, duration_secs);
    let remaining = (duration_secs - pos).max(0);
    let buffered_pos = ((clamped_pct / 100.0) * duration_secs as f64).round() as i64;
    Some((buffered_pos - pos).clamp(0, remaining))
}

/// Computes seconds buffered ahead of `position_secs` for a Plex session.
///
/// Prefers `TranscodeSession.maxOffsetAvailable` when strictly positive (`> 0`),
/// falls back to `TranscodeSession.progress` (percentage) when absent, zero, or negative,
/// and returns `Some(0)` only if `maxOffsetAvailable == 0` with no valid progress fallback.
/// Returns `None` for Direct Play / unknown play methods or when neither source is available.
pub fn compute_buffered_secs_plex(
    play_method: &str,
    max_offset_available: Option<f64>,
    progress_pct: Option<f64>,
    position_secs: i64,
    duration_secs: i64,
) -> Option<i64> {
    if !supports_server_buffer_method(play_method) || duration_secs <= 0 {
        return None;
    }
    if let Some(max_offset) = max_offset_available.filter(|v| v.is_finite() && *v > 0.0) {
        let pos = position_secs.clamp(0, duration_secs);
        let remaining = (duration_secs - pos).max(0);
        let buffered_pos = max_offset.round() as i64;
        return Some((buffered_pos - pos).clamp(0, remaining));
    }
    if let Some(from_pct) =
        compute_buffered_secs_from_pct(play_method, progress_pct, position_secs, duration_secs)
    {
        return Some(from_pct);
    }
    if max_offset_available.is_some_and(|v| v.is_finite() && v == 0.0) {
        return Some(0);
    }
    None
}
