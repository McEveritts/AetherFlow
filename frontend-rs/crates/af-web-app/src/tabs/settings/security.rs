use super::*;
use crate::tabs::l10n::fmt_time;
use af_web_ui::{Icon, IconName};
use serde::Deserialize;

fn session_device_icon(user_agent: &str) -> IconName {
    let lower = user_agent.to_ascii_lowercase();
    if lower.contains("iphone")
        || lower.contains("ipad")
        || lower.contains("android")
        || lower.contains("mobile")
        || lower.contains("phone")
    {
        IconName::Smartphone
    } else {
        IconName::Monitor
    }
}

fn current_session_chip_label(translated: &str) -> String {
    translated.trim_start_matches([' ', '·']).trim().to_string()
}

fn quota_meter_tone(percentage: f64) -> Option<&'static str> {
    if percentage >= 95.0 {
        Some("bad")
    } else if percentage >= 80.0 {
        Some("warn")
    } else {
        None
    }
}

/// Whether "Update profile" may send this address: one `@` with text on both
/// sides, no spaces and no empty domain label. The browser and the server check
/// the rest.
fn valid_email(value: &str) -> bool {
    let value = value.trim();
    !value.chars().any(char::is_whitespace)
        && value.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.contains('@')
                && domain.split('.').all(|label| !label.is_empty())
        })
}

const MAX_AVATAR_URI_BYTES: usize = 2 * 1024 * 1024;

fn avatar_prefix(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("data:image/png;base64,"),
        "image/jpeg" | "image/jpg" => Some("data:image/jpeg;base64,"),
        "image/webp" => Some("data:image/webp;base64,"),
        "image/gif" => Some("data:image/gif;base64,"),
        _ => None,
    }
}

fn avatar_fits(mime: &str, size: usize) -> bool {
    avatar_prefix(mime).is_some_and(|prefix| {
        size > 0
            && size
                .checked_add(2)
                .and_then(|n| (n / 3).checked_mul(4))
                .and_then(|n| n.checked_add(prefix.len()))
                .is_some_and(|n| n <= MAX_AVATAR_URI_BYTES)
    })
}

fn avatar_data_uri(mime: &str, bytes: &[u8]) -> Option<String> {
    let prefix = avatar_prefix(mime)?;
    if !avatar_fits(mime, bytes.len()) {
        return None;
    }
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut result = String::with_capacity(prefix.len() + bytes.len().div_ceil(3) * 4);
    result.push_str(prefix);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        result.push(ALPHABET[(a >> 2) as usize] as char);
        result.push(ALPHABET[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        result.push(if chunk.len() > 1 {
            ALPHABET[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        result.push(if chunk.len() > 2 {
            ALPHABET[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    Some(result)
}

fn safe_avatar_url(value: &str) -> bool {
    if value.is_empty()
        || value.len() > MAX_AVATAR_URI_BYTES
        || value.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        return false;
    }
    if value.starts_with('/') {
        return !value.starts_with("//") && !value.starts_with("/\\") && !value.contains("..");
    }
    if [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/jpg;base64,",
        "data:image/webp;base64,",
        "data:image/gif;base64,",
    ]
    .iter()
    .any(|prefix| {
        value
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && value[prefix.len()..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
            && value.len() > prefix.len()
    }) {
        return true;
    }
    url::Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
    })
}

fn profile_avatar_src(value: &str) -> Option<String> {
    safe_avatar_url(value).then(|| value.to_string())
}

#[cfg(test)]
mod avatar_tests {
    use super::*;

    #[test]
    fn upload_contract_checks_encoded_size_and_raster_types() {
        for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
            let prefix = avatar_prefix(mime).unwrap();
            let limit = ((MAX_AVATAR_URI_BYTES - prefix.len()) / 4) * 3;
            assert!(avatar_fits(mime, limit));
            assert!(!avatar_fits(mime, limit + 1));
            assert!(!avatar_fits(mime, 0));
        }
        assert!(!avatar_fits("image/svg+xml", 10));
        assert_eq!(
            avatar_data_uri("image/png", &[0xff, 0xee, 0xdd, 0xcc]).unwrap(),
            "data:image/png;base64,/+7dzA=="
        );
    }

    #[test]
    fn avatar_display_rejects_active_content_and_unsafe_urls() {
        assert!(safe_avatar_url("/avatar.png"));
        assert!(safe_avatar_url("https://example.com/avatar.png"));
        assert!(safe_avatar_url("data:image/png;base64,YQ=="));
        assert!(safe_avatar_url("DATA:IMAGE/PNG;BASE64,YQ=="));
        for uri in [
            "javascript:alert(1)",
            "data:image/svg+xml;base64,YQ==",
            "//evil.example/a",
            "/../a",
            "https://u:p@example.com/a",
            "data:image/png;base64,",
        ] {
            assert!(!safe_avatar_url(uri), "{uri}");
        }
    }

    #[test]
    fn profile_avatar_stays_on_local_server_and_enforces_allowlist() {
        use af_web_core::api::set_active_server;

        let path = "/api/v1/auth/profile/avatar";
        let local = profile_avatar_src(path);
        set_active_server(Some("media-2".into()));
        let remote = profile_avatar_src(path);
        let external = profile_avatar_src("https://example.com/avatar.png");
        let rejected = profile_avatar_src("//example.com/avatar.png");
        set_active_server(None);

        assert_eq!(local.as_deref(), Some(path));
        assert_eq!(remote.as_deref(), Some(path));
        assert_eq!(external.as_deref(), Some("https://example.com/avatar.png"));
        assert_eq!(rejected, None);
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct PersonalQuotaContract {
    #[serde(deserialize_with = "crate::tabs::contracts::number")]
    quota_bytes: Option<f64>,
    #[serde(deserialize_with = "crate::tabs::contracts::number")]
    used_bytes: Option<f64>,
    #[serde(deserialize_with = "crate::tabs::contracts::number")]
    available_bytes: Option<f64>,
    #[serde(deserialize_with = "crate::tabs::contracts::number")]
    usage_pct: Option<f64>,
    configured: Option<bool>,
    #[serde(deserialize_with = "crate::tabs::contracts::string")]
    status: String,
    #[serde(deserialize_with = "crate::tabs::contracts::string")]
    source: String,
    #[serde(deserialize_with = "crate::tabs::contracts::string")]
    updated_at: String,
    #[serde(rename = "usedGB", deserialize_with = "crate::tabs::contracts::number")]
    used_gb: Option<f64>,
    #[serde(
        rename = "totalGB",
        deserialize_with = "crate::tabs::contracts::number"
    )]
    total_gb: Option<f64>,
    #[serde(deserialize_with = "crate::tabs::contracts::number")]
    percentage: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PersonalQuotaSummary {
    pub used_bytes: f64,
    pub quota_bytes: f64,
    pub available_bytes: f64,
    pub percentage: f64,
    pub configured: bool,
    pub status: String,
    pub source: String,
    pub updated_at: String,
}

pub(super) fn summarize_personal_quota(value: &Value) -> Option<PersonalQuotaSummary> {
    if !value.is_object() {
        return None;
    }
    let parsed: PersonalQuotaContract = serde_json::from_value(value.clone()).ok()?;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let used_bytes = parsed
        .used_bytes
        .or_else(|| parsed.used_gb.map(|gb| gb * GIB))
        .unwrap_or(0.0)
        .max(0.0);
    let quota_bytes = parsed
        .quota_bytes
        .or_else(|| parsed.total_gb.map(|gb| gb * GIB))
        .unwrap_or(0.0)
        .max(0.0);
    let configured = parsed.configured.unwrap_or(quota_bytes > 0.0) && quota_bytes > 0.0;
    let available_bytes = parsed
        .available_bytes
        .unwrap_or_else(|| {
            if configured {
                (quota_bytes - used_bytes).max(0.0)
            } else {
                0.0
            }
        })
        .max(0.0);
    let percentage = parsed
        .usage_pct
        .or(parsed.percentage)
        .unwrap_or_else(|| {
            if configured {
                (used_bytes / quota_bytes) * 100.0
            } else {
                0.0
            }
        })
        .max(0.0);
    let status = if parsed.status.trim().is_empty() {
        "active".to_string()
    } else {
        parsed.status
    };
    let source = if parsed.source.trim().is_empty() {
        "manual".to_string()
    } else {
        parsed.source
    };
    Some(PersonalQuotaSummary {
        used_bytes,
        quota_bytes,
        available_bytes,
        percentage,
        configured,
        status,
        source,
        updated_at: parsed.updated_at,
    })
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    #[test]
    fn personal_quota_summary_handles_configured_unconfigured_and_gb_fallbacks() {
        assert!(summarize_personal_quota(&Value::Null).is_none());

        let configured = summarize_personal_quota(&json!({
            "user_id": 7,
            "username": "alice",
            "quota_bytes": 10_737_418_240_i64,
            "used_bytes": 2_147_483_648_i64,
            "available_bytes": 8_589_934_592_i64,
            "usage_pct": 20.0,
            "configured": true,
            "status": "active",
            "source": "runner",
            "updated_at": "2026-11-19T05:00:00Z"
        }))
        .unwrap();
        assert!(configured.configured);
        assert_eq!(configured.percentage, 20.0);
        assert_eq!(configured.status, "active");
        assert_eq!(configured.source, "runner");
        assert_eq!(bytes(configured.used_bytes), "2.0 GiB");
        assert_eq!(bytes(configured.quota_bytes), "10.0 GiB");

        let unconfigured = summarize_personal_quota(&json!({
            "user_id": 7,
            "username": "alice",
            "quota_bytes": 0,
            "used_bytes": 536_870_912_i64,
            "configured": false
        }))
        .unwrap();
        assert!(!unconfigured.configured);
        assert_eq!(unconfigured.percentage, 0.0);
        assert_eq!(unconfigured.status, "active");
        assert_eq!(unconfigured.source, "manual");

        let legacy = summarize_personal_quota(&json!({
            "usedGB": 1.5,
            "totalGB": 3.0,
            "percentage": 50.0
        }))
        .unwrap();
        assert!(legacy.configured);
        assert_eq!(legacy.percentage, 50.0);
    }
}

#[cfg(test)]
mod security_ui_tests {
    use super::*;

    #[test]
    fn session_device_icon_distinguishes_mobile_and_desktop_agents() {
        assert_eq!(
            session_device_icon("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X)"),
            IconName::Smartphone
        );
        assert_eq!(
            session_device_icon("Mozilla/5.0 (Linux; Android 15; Pixel 9)"),
            IconName::Smartphone
        );
        assert_eq!(
            session_device_icon(
                "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0"
            ),
            IconName::Monitor
        );
        assert_eq!(session_device_icon(""), IconName::Monitor);
    }

    #[test]
    fn profile_email_must_have_both_sides_of_one_at_sign() {
        for address in [
            "alex@example.com",
            "admin@localhost",
            " a.b+tag@sub.example.org ",
            "jörg@bücher.example",
        ] {
            assert!(valid_email(address), "{address}");
        }
        for address in [
            "",
            "alex",
            "alex@",
            "@example.com",
            "a@b@c",
            "a b@example.com",
            "alex@.com",
            "alex@example.",
            "alex@example..com",
        ] {
            assert!(!valid_email(address), "{address}");
        }
    }

    #[test]
    fn current_session_chip_label_strips_leading_bullet_in_every_locale() {
        assert_eq!(
            current_session_chip_label(" · Current session"),
            "Current session"
        );
        assert_eq!(
            current_session_chip_label(" · Aktuelle Sitzung"),
            "Aktuelle Sitzung"
        );
        assert_eq!(current_session_chip_label(" · 当前会话"), "当前会话");
    }

    #[test]
    fn quota_meter_tone_escalates_at_warn_and_critical_thresholds() {
        assert_eq!(quota_meter_tone(0.0), None);
        assert_eq!(quota_meter_tone(79.9), None);
        assert_eq!(quota_meter_tone(80.0), Some("warn"));
        assert_eq!(quota_meter_tone(94.9), Some("warn"));
        assert_eq!(quota_meter_tone(95.0), Some("bad"));
        assert_eq!(quota_meter_tone(120.0), Some("bad"));
    }
}

#[component]
pub(super) fn ProfileSecurity() -> impl IntoView {
    let context = app();
    view! {
        <Show
            when=move || !context.is_remote()
            fallback=move || {
                view! {
                    <SettingsGroup title="PeerSwitch.localSecurityOnlyTitle" panel=false>
                        <SettingsCallout
                            tone="accent"
                            role=""
                            testid="remote-security-local-only"
                            class="af-notice af-notice-info af-set-callout-action"
                        >
                            <p class="af-set-callout-body">
                                {move || {
                                    let server = context.active_server_name().unwrap_or_default();
                                    tt_with(
                                        context,
                                        "PeerSwitch.localSecurityOnlyDesc",
                                        &[("server", &server)],
                                    )
                                }}
                            </p>
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                on:click=move |_| context.exit_to_local_server()
                            >
                                {move || tt(context, "PeerSwitch.exitToThisServer")}
                            </button>
                        </SettingsCallout>
                    </SettingsGroup>
                }
            }
        >
            <LocalProfileSecurity />
        </Show>
    }
}

#[component]
fn LocalProfileSecurity() -> impl IntoView {
    let context = app();
    let draft = RwSignal::new(FormDraft::new(
        json!({"email":"","current_password":"","new_password":"","confirm_password":"","code":"","password":""}),
    ));
    let busy = RwSignal::new(false);
    let avatar_busy = RwSignal::new(false);
    let update_avatar = move |file: Option<web_sys::File>| {
        if avatar_busy.get_untracked() {
            return;
        }
        if let Some(file) = &file {
            if avatar_prefix(&file.type_()).is_none() {
                context.toast(tt(context, "Choose a PNG, JPEG, WEBP, or GIF image."), true);
                return;
            }
            if !avatar_fits(&file.type_(), file.size() as usize) {
                context.toast(
                    tt(context, "Avatar encoded size must not exceed 2 MiB."),
                    true,
                );
                return;
            }
        }
        let Some(user_id) = context.user.with_untracked(|user| {
            user.as_ref()
                .and_then(|user| user.get("id"))
                .filter(|id| !id.is_null())
                .cloned()
        }) else {
            return;
        };
        let epoch = context.session_epoch.get_untracked();
        let auth_epoch = af_web_core::api::current_auth_epoch();
        avatar_busy.set(true);
        let mut guard = crate::tabs::busy::BusyGuard::new(avatar_busy);
        spawn_local(async move {
            let still_owned = || {
                avatar_busy.try_get_untracked().is_some()
                    && context.session_epoch.try_get_untracked() == Some(epoch)
                    && af_web_core::api::current_auth_epoch() == auth_epoch
                    && context
                        .user
                        .try_with_untracked(|user| {
                            user.as_ref().and_then(|user| user.get("id")) == Some(&user_id)
                        })
                        .unwrap_or(false)
            };
            let result: Result<(), String> = async {
                if let Some(file) = file {
                    let buffer = JsFuture::from(file.array_buffer())
                        .await
                        .map_err(|_| "Could not read avatar image".to_string())?;
                    if !still_owned() {
                        return Ok(());
                    }
                    let bytes = js_sys::Uint8Array::new(&buffer).to_vec();
                    let data = avatar_data_uri(&file.type_(), &bytes)
                        .ok_or_else(|| "Avatar encoded size must not exceed 2 MiB.".to_string())?;
                    ApiClient
                        .put("/api/v1/auth/profile/avatar", Some(&json!({"avatar":data})))
                        .await
                        .map_err(|e| e.message)?;
                } else {
                    if !still_owned() {
                        return Ok(());
                    }
                    ApiClient
                        .delete("/api/v1/auth/profile/avatar", None)
                        .await
                        .map_err(|e| e.message)?;
                }
                if still_owned() {
                    context.refresh_session();
                    context.toast(tt(context, "Avatar updated"), false);
                }
                Ok(())
            }
            .await;
            if still_owned() {
                if let Err(error) = result {
                    context.toast(tt(context, &error), true);
                }
            }
            guard.release();
        });
    };
    let is_local = Signal::derive(move || !context.is_remote());
    let sessions = use_api_when(is_local, "/api/v1/auth/sessions".to_string());
    poll_resource_when(sessions, 30_000, move || !context.is_remote_untracked());
    let quota = use_api_when(is_local, "/api/v1/auth/user/quota".to_string());
    poll_resource_when(quota, 30_000, move || !context.is_remote_untracked());
    let enrollment = RwSignal::new(Value::Null);
    let enroll_open = RwSignal::new(false);
    let recovery = RwSignal::new(Vec::<Value>::new());
    let recovery_open = RwSignal::new(false);
    let disable = RwSignal::new(false);
    Effect::new(move |_| {
        let user = context.user.get();
        if let Some(user) = user {
            let mut baseline = draft.with_untracked(|d| d.baseline().clone());
            baseline["email"] = user["email"].clone();
            draft.update(|d| d.apply_server_refresh(baseline));
        }
    });
    Effect::new(move |_| {
        if !enroll_open.get() {
            enrollment.set(Value::Null);
            edit(draft, "code", json!(""));
        }
        if !recovery_open.get() {
            recovery.set(vec![]);
        }
    });
    let mutate = move |action: &'static str| {
        if busy.get_untracked() {
            return;
        }
        let sent = draft_value(draft);
        if action == "password"
            && (text(&sent, "new_password").len() < 8
                || sent["new_password"] != sent["confirm_password"])
        {
            context.toast(
                tt(
                    context,
                    "Use a matching password with at least 8 characters",
                ),
                true,
            );
            return;
        }
        if action == "verify"
            && (text(&sent, "code").len() != 6
                || !text(&sent, "code").chars().all(|c| c.is_ascii_digit()))
        {
            context.toast(tt(context, "Enter the six-digit authenticator code"), true);
            return;
        }
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            let (path, method, payload) = match action {
                "profile" => (
                    "/api/v1/auth/profile",
                    "PUT",
                    json!({"email":sent["email"]}),
                ),
                "password" => (
                    "/api/v1/auth/profile/password",
                    "PUT",
                    json!({"current_password":sent["current_password"],"new_password":sent["new_password"]}),
                ),
                "setup" => ("/api/v1/auth/user/2fa/setup", "POST", Value::Null),
                "verify" => (
                    "/api/v1/auth/user/2fa/verify",
                    "POST",
                    json!({"code":sent["code"]}),
                ),
                "disable" => (
                    "/api/v1/auth/user/2fa/disable",
                    "POST",
                    json!({"code":sent["code"],"password":sent["password"]}),
                ),
                _ => (
                    "/api/v1/auth/user/2fa/recovery/regenerate",
                    "POST",
                    json!({"code":sent["code"],"password":sent["password"]}),
                ),
            };
            let result = ApiClient
                .request(path, method, (!payload.is_null()).then_some(&payload))
                .await;
            if busy.try_get_untracked().is_none() {
                return;
            }
            match result {
                Ok(value) => {
                    if action == "setup" {
                        enrollment.set(value);
                        enroll_open.set(true);
                    } else {
                        let mut baseline = draft.with_untracked(|d| d.baseline().clone());
                        let fields: &[&str] = match action {
                            "profile" => &["email"],
                            "password" => &["current_password", "new_password", "confirm_password"],
                            _ => &["code", "password"],
                        };
                        let mut acknowledged = baseline.clone();
                        for field in fields {
                            acknowledged[*field] = sent[*field].clone();
                            baseline[*field] = if *field == "email" {
                                sent[*field].clone()
                            } else {
                                json!("")
                            };
                        }
                        draft.update(|d| {
                            let _ = d.acknowledge_saved(&acknowledged, baseline);
                        });
                        if action == "verify" || action == "regenerate" {
                            recovery.set(
                                value["recovery_codes"]
                                    .as_array()
                                    .cloned()
                                    .unwrap_or_default(),
                            );
                            recovery_open.set(true);
                            enroll_open.set(false);
                        }
                        disable.set(false);
                        context.refresh_session();
                        sessions.refresh();
                        context.toast(
                            tt(
                                context,
                                value["message"].as_str().unwrap_or("Account updated"),
                            ),
                            false,
                        );
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            busy_guard.release();
        });
    };
    let revoke = move |session: Value| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let mut busy_guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            match ApiClient
                .delete(
                    &format!("/api/v1/auth/sessions/{}", encode(&text(&session, "jti"))),
                    None,
                )
                .await
            {
                Ok(_) => {
                    if busy.try_get_untracked().is_none() {
                        return;
                    }
                    sessions.refresh();
                    context.toast(tt(context, "Session family revoked"), false);
                    if session["is_current"] == true {
                        context.refresh_session();
                    }
                }
                Err(error) => context.toast(tt(context, &error.message), true),
            }
            if busy.try_get_untracked().is_some() {
                busy_guard.release();
            }
        });
    };
    let other_sessions = Memo::new(move |_| {
        sessions.data.with(|v| {
            v["sessions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| s["is_current"] == false)
                .filter_map(|s| {
                    s["jti"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                })
                .collect::<Vec<_>>()
        })
    });
    let revoke_others = move |_| {
        if busy.get_untracked() {
            return;
        }
        let ids = other_sessions.get_untracked();
        let epoch = context.session_epoch.get_untracked();
        busy.set(true);
        let mut guard = crate::tabs::busy::BusyGuard::new(busy);
        spawn_local(async move {
            for id in ids {
                if busy.try_get_untracked().is_none()
                    || context.session_epoch.try_get_untracked() != Some(epoch)
                {
                    return;
                }
                if let Err(error) = ApiClient
                    .delete(&format!("/api/v1/auth/sessions/{}", encode(&id)), None)
                    .await
                {
                    context.toast(error.message, true);
                    break;
                }
            }
            if busy.try_get_untracked().is_some() {
                sessions.refresh();
                guard.release();
            }
        });
    };
    let email_dirty = Signal::derive(move || {
        draft.with(|d| {
            d.value().ok().and_then(|v| v.get("email").cloned())
                != d.baseline().get("email").cloned()
        })
    });
    // Only an edit is judged: an untouched address is simply "Up to date".
    let email_invalid = Signal::derive(move || {
        email_dirty.get() && !valid_email(&text(&draft_value(draft), "email"))
    });
    let email_saveable = Signal::derive(move || email_dirty.get() && !email_invalid.get());
    let password_ready = Signal::derive(move || {
        !text(&draft_value(draft), "current_password").is_empty()
            && !text(&draft_value(draft), "new_password").is_empty()
            && !text(&draft_value(draft), "confirm_password").is_empty()
    });
    let code_ready =
        Signal::derive(move || !text(&draft_value(draft), "code").trim().is_empty());
    let totp_enabled = Signal::derive(move || {
        context.user.with(|u| {
            u.as_ref()
                .is_some_and(|u| u["totp_enabled"] == true || u["totp_enabled"] == 1)
        })
    });
    let totp_off_title = move || (!totp_enabled.get()).then(|| tt(context, "TOTP not enabled"));
    let session_rows = Memo::new(move |_| {
        sessions
            .data
            .with(|data| data["sessions"].as_array().cloned().unwrap_or_default())
    });
    view! {
        <div class="af-set-sections min-w-0 max-w-full">
            <SettingsGroup title="Settings.profileSecurity">
                    <div class="af-set-row af-set-profile-row">
                        <div class="af-set-profile-id">
                            {move || {
                                let avatar = context.user.with(|user| {
                                    user.as_ref()
                                        .map(|user| text(user, "avatar_url"))
                                        .unwrap_or_default()
                                });
                                if let Some(src) = profile_avatar_src(&avatar) {
                                    view! {
                                        <img
                                            src=src
                                            alt=move || tt(context, "Profile avatar")
                                            class="af-thumb af-v2-avatar af-v2-avatar--lg object-cover"
                                        />
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <div
                                            role="img"
                                            aria-label=move || tt(context, "Profile avatar")
                                            class="af-thumb af-v2-avatar af-v2-avatar--lg"
                                        >
                                            {move || {
                                                context.user.with(|user| {
                                                    user.as_ref()
                                                        .and_then(|user| {
                                                            text(user, "username").chars().next()
                                                        })
                                                        .map(|c| c.to_uppercase().to_string())
                                                        .unwrap_or_default()
                                                })
                                            }}
                                        </div>
                                    }
                                        .into_any()
                                }
                            }}
                            <div class="af-set-row-text min-w-0">
                                <p class="af-set-row-title break-words">
                                    {move || {
                                        context.user.with(|u| {
                                            u.as_ref()
                                                .map(|u| text(u, "username"))
                                                .unwrap_or_default()
                                        })
                                    }}
                                </p>
                                <p class="af-set-row-desc break-words">
                                    {move || {
                                        context.user.with(|u| {
                                            u.as_ref()
                                                .map(|u| {
                                                    let role = crate::tabs::l10n::fmt_label(&text(u, "role"));
                                                    let email = text(u, "email");
                                                    if email.trim().is_empty() {
                                                        role
                                                    } else {
                                                        format!("{role} · {email}")
                                                    }
                                                })
                                                .unwrap_or_default()
                                        })
                                    }}
                                </p>
                            </div>
                        </div>
                        <div class="af-set-row-control af-set-row-control--end af-set-avatar-actions">
                            <label class="af-btn af-v2-btn af-v2-btn--sm af-set-file-btn">
                                <Icon name=IconName::Upload />
                                <span>{move || tt(context, "Upload avatar")}</span>
                                <input
                                    type="file"
                                    accept="image/png,image/jpeg,image/webp,image/gif"
                                    class="sr-only"
                                    disabled=move || avatar_busy.get()
                                    on:change=move |event| {
                                        let input = event_target::<web_sys::HtmlInputElement>(&event);
                                        if let Some(file) = input.files().and_then(|files| files.get(0)) {
                                            update_avatar(Some(file));
                                        }
                                        input.set_value("");
                                    }
                                />
                            </label>
                            <button
                                type="button"
                                class="af-btn af-v2-btn af-v2-btn--sm"
                                data-variant="ghost"
                                disabled=move || {
                                    avatar_busy.get()
                                        || context.user.with(|user| {
                                            user.as_ref().is_none_or(|user| {
                                                text(user, "avatar_url").is_empty()
                                            })
                                        })
                                }
                                on:click=move |_| update_avatar(None)
                            >
                                {move || tt(context, "Remove avatar")}
                            </button>
                        </div>
                    </div>
                    <form
                        class="af-set-inline-form"
                        on:submit=move |e| {
                            e.prevent_default();
                            mutate("profile");
                        }
                    >
                        <div class="af-set-row">
                            <div class="af-set-row-text">
                                <label for="settings-profile-email" class="af-set-row-title">
                                    {move || tt(context, "Email address")}
                                </label>
                            </div>
                            <div class="af-set-row-control">
                                <input
                                    id="settings-profile-email"
                                    class="af-input af-v2-input"
                                    type="email"
                                    autocomplete="off"
                                    required=true
                                    aria-invalid=move || email_invalid.get().to_string()
                                    aria-describedby=move || {
                                        email_invalid.get().then_some("settings-profile-email-error")
                                    }
                                    prop:value=move || text(&draft_value(draft), "email")
                                    on:input=move |event| {
                                        edit(draft, "email", json!(event_target_value(&event)))
                                    }
                                />
                                <Show when=move || email_invalid.get()>
                                    <p
                                        id="settings-profile-email-error"
                                        role="status"
                                        class="af-v2-hint af-set-field-err"
                                        data-tone="bad"
                                    >
                                        <Icon name=IconName::CircleAlert class="af-set-inline-icon" />
                                        <span>{move || tt(context, "SettingsUi.emailInvalid")}</span>
                                    </p>
                                </Show>
                            </div>
                        </div>
                        <div class="af-actions af-set-foot af-set-profile-foot">
                            <span
                                role="status"
                                class="af-set-foot-state"
                                data-dirty=move || email_dirty.get().then_some("true")
                            >
                                <Show
                                    when=move || email_dirty.get()
                                    fallback=move || view! { <Icon name=IconName::Check /> }
                                >
                                    <span class="af-v2-dot" data-tone="warn" aria-hidden="true"></span>
                                </Show>
                                <span>
                                    {move || tt(
                                        context,
                                        if email_dirty.get() {
                                            "Common.unsavedChanges"
                                        } else {
                                            "Common.upToDate"
                                        },
                                    )}
                                </span>
                            </span>
                            <Show when=move || email_dirty.get()>
                                <button
                                    type="button"
                                    class="af-btn"
                                    data-variant="ghost"
                                    disabled=move || busy.get()
                                    on:click=move |_| {
                                        let baseline_email =
                                            draft.with_untracked(|d| d.baseline()["email"].clone());
                                        edit(draft, "email", baseline_email);
                                    }
                                >
                                    {move || tt(context, "Common.discardChanges")}
                                </button>
                            </Show>
                            <button
                                type="submit"
                                class=move || {
                                    if email_saveable.get() {
                                        "af-btn-primary af-v2-btn-primary"
                                    } else {
                                        "af-btn af-v2-btn"
                                    }
                                }
                                disabled=move || busy.get() || !email_saveable.get()
                                title=move || {
                                    email_invalid.get().then(|| tt(context, "SettingsUi.emailInvalid"))
                                }
                            >
                                {move || tt(context, "Update profile")}
                            </button>
                        </div>
                    </form>
                    <form
                        class="af-set-inline-form"
                        on:submit=move |e| {
                            e.prevent_default();
                            mutate("password");
                        }
                    >
                        <div class="af-set-row af-set-row--wide">
                            <div class="grid sm:grid-cols-3 gap-4">
                                <DraftInput
                                    draft
                                    field="current_password"
                                    label="Current password"
                                    kind="password"
                                    required=true
                                />
                                <DraftInput
                                    draft
                                    field="new_password"
                                    label="New password"
                                    kind="password"
                                    required=true
                                />
                                <DraftInput
                                    draft
                                    field="confirm_password"
                                    label="Confirm new password"
                                    kind="password"
                                    required=true
                                />
                            </div>
                        </div>
                        <div class="af-set-foot">
                            <button
                                type="submit"
                                class="af-btn af-v2-btn"
                                disabled=move || busy.get() || !password_ready.get()
                            >
                                {move || tt(context, "Update password")}
                            </button>
                        </div>
                    </form>
            </SettingsGroup>
            <SettingsGroup title="Settings.twoFactorAuthentication">
                // What it is, then the two inputs, then the actions that use them.
                <div class="af-set-item af-set-totp-row">
                    <span class="af-set-item-mark" aria-hidden="true">
                        <Icon name=IconName::Smartphone />
                    </span>
                    <div class="af-set-item-body min-w-0">
                        <div class="af-set-item-name">
                            <span>{move || tt(context, "SettingsUi.authenticatorApp")}</span>
                            {move || {
                                let enabled = totp_enabled.get();
                                view! {
                                    <span
                                        class=if enabled {
                                            "af-status af-status-ok af-v2-chip af-v2-chip--sm af-set-totp-chip"
                                        } else {
                                            "af-tag af-v2-chip af-v2-chip--sm af-set-totp-chip"
                                        }
                                        data-tone=enabled.then_some("ok")
                                    >
                                        {enabled.then(|| {
                                            view! { <span class="af-v2-dot" aria-hidden="true"></span> }
                                        })}
                                        {tt(
                                            context,
                                            if enabled { "TOTP enabled" } else { "TOTP not enabled" },
                                        )}
                                    </span>
                                }
                            }}
                        </div>
                        <p class="af-set-item-sub">
                            {move || tt(context, "SettingsUi.authenticatorAppDesc")}
                        </p>
                    </div>
                </div>
                <div class="af-set-row af-set-row--wide af-set-totp-fields">
                    <div class="grid sm:grid-cols-2 gap-4">
                        <DraftInput draft field="code" label="Authenticator or recovery code" />
                        <DraftInput
                            draft
                            field="password"
                            label="Password for security changes"
                            kind="password"
                        />
                    </div>
                </div>
                <div class="af-actions af-set-foot af-set-totp-actions">
                    <button
                        type="button"
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        disabled=move || busy.get()
                        on:click=move |_| mutate("setup")
                    >
                        {move || tt(context, "Enroll authenticator")}
                    </button>
                    <button
                        type="button"
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        disabled=move || busy.get() || !totp_enabled.get()
                        title=totp_off_title
                        on:click=move |_| mutate("regenerate")
                    >
                        {move || tt(context, "Regenerate recovery codes")}
                    </button>
                    <button
                        type="button"
                        class="af-btn af-v2-btn af-v2-btn--sm"
                        data-tone="danger"
                        disabled=move || !totp_enabled.get()
                        title=totp_off_title
                        on:click=move |_| disable.set(true)
                    >
                        {move || tt(context, "Disable TOTP")}
                    </button>
                </div>
            </SettingsGroup>
            <SettingsGroup
                title="Settings.sessionFamilies"
                panel=false
                tools=ViewFn::from(move || {
                    view! {
                        <button
                            type="button"
                            class="af-btn af-v2-btn af-v2-btn--sm"
                            data-tone="danger"
                            disabled=move || busy.get() || other_sessions.with(Vec::is_empty)
                            on:click=revoke_others
                        >
                            {move || tt(context, "Revoke all other sessions")}
                        </button>
                    }
                })
            >
                <ResourceFeedback resource=sessions />
                <Show when=move || !session_rows.with(Vec::is_empty)>
                    <div class="af-v2-panel af-set-list">
                        {move || {
                            session_rows
                                .get()
                                .into_iter()
                                .map(move |session| {
                                    let is_current = session["is_current"] == true;
                                    let ip = text(&session, "ip_address");
                                    let jti = text(&session, "jti");
                                    let identity = format!("{ip} · {jti}");
                                    let current_chip =
                                        current_session_chip_label(&tt(context, " · Current session"));
                                    let activity = tt_with(
                                        context,
                                        "Last active: {last} · Expires: {expires}",
                                        &[
                                            ("last", &fmt_time(context, &text(&session, "last_active"))),
                                            ("expires", &fmt_time(context, &text(&session, "expires_at"))),
                                        ],
                                    );
                                    let agent = text(&session, "user_agent");
                                    let icon = session_device_icon(&agent);
                                    view! {
                                        <div class="af-row af-set-item">
                                            <span class="af-set-item-mark" aria-hidden="true">
                                                <Icon name=icon />
                                            </span>
                                            <div class="af-set-item-body min-w-0">
                                                <div class="af-set-item-name">
                                                    <span class="min-w-0 break-words">{identity}</span>
                                                    {is_current.then(|| {
                                                        view! {
                                                            <span
                                                                class="af-v2-chip af-v2-chip--sm"
                                                                data-tone="accent"
                                                            >
                                                                {current_chip.clone()}
                                                            </span>
                                                        }
                                                    })}
                                                </div>
                                                {(!agent.is_empty()).then(|| {
                                                    view! {
                                                        <p class="af-set-item-sub break-words">{agent}</p>
                                                    }
                                                })}
                                                <p class="af-set-item-sub tabular-nums">{activity}</p>
                                            </div>
                                            <div class="af-set-item-actions">
                                                <button
                                                    type="button"
                                                    class="af-btn af-v2-btn af-v2-btn--sm"
                                                    data-variant="ghost"
                                                    disabled=move || busy.get()
                                                    on:click=move |_| revoke(session.clone())
                                                >
                                                    {move || tt(context, "Revoke session")}
                                                </button>
                                            </div>
                                        </div>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                </Show>
                <Show when=move || {
                    sessions.data.with(|value| value["sessions"].is_array())
                        && session_rows.with(Vec::is_empty)
                }>
                    <div class="af-v2-panel af-set-empty-panel">
                        <SettingsEmpty title="SettingsUi.noActiveSessions" />
                    </div>
                </Show>
            </SettingsGroup>
            <section aria-label=move || tt(context, "Account Storage Quota")>
                <SettingsGroup title="Account Storage Quota" panel=false>
                    <ResourceFeedback resource=quota />
                    {move || {
                        summarize_personal_quota(&quota.data.get()).map(|summary| {
                            let used = bytes(summary.used_bytes);
                            let limit = if summary.configured {
                                bytes(summary.quota_bytes)
                            } else {
                                tt(context, "No quota limit configured")
                            };
                            let pct_text = format!("{:.1}", summary.percentage);
                            let pct_text_for_bar = pct_text.clone();
                            let avail_text = bytes(summary.available_bytes);
                            let bar_width_pct = format!("{:.1}%", summary.percentage.clamp(0.0, 100.0));
                            let meter_tone = quota_meter_tone(summary.percentage);
                            let updated = if summary.updated_at.trim().is_empty() {
                                tt(context, "Not reported")
                            } else {
                                fmt_time(context, &summary.updated_at)
                            };
                            let configured = summary.configured;
                            let valuenow = summary.percentage.min(100.0);
                            let status_text = summary.status.clone();
                            let source_text = summary.source.clone();
                            view! {
                                <div class="af-v2-panel af-set-quota-panel">
                                    <div class="af-set-quota-head">
                                        <span class="af-set-quota-label">
                                            {move || tt(context, "Storage quota used")}
                                        </span>
                                        <span class="af-set-quota-value tabular-nums">
                                            {tt_with(
                                                context,
                                                "{used} used · {limit}",
                                                &[("used", &used), ("limit", &limit)],
                                            )}
                                        </span>
                                    </div>
                                    {configured.then(|| {
                                        view! {
                                            <div
                                                role="progressbar"
                                                aria-label=move || tt(context, "Storage quota used")
                                                aria-valuemin="0"
                                                aria-valuemax="100"
                                                aria-valuenow=valuenow
                                                aria-valuetext=tt_with(
                                                    context,
                                                    "{pct}% used",
                                                    &[("pct", &pct_text_for_bar)],
                                                )
                                                class="af-meter af-v2-meter af-v2-meter--lg"
                                            >
                                                <span
                                                    class="af-v2-meter-fill"
                                                    data-tone=meter_tone
                                                    style:width=bar_width_pct
                                                ></span>
                                            </div>
                                            <p class="af-set-quota-meta tabular-nums">
                                                {tt_with(
                                                    context,
                                                    "{pct}% used · {available} available",
                                                    &[("pct", &pct_text), ("available", &avail_text)],
                                                )}
                                            </p>
                                        }
                                    })}
                                    <p class="af-set-quota-meta">
                                        {tt_with(
                                            context,
                                            "Status: {status} · Source: {source} · Updated: {updated}",
                                            &[
                                                ("status", &tt(context, &status_text)),
                                                ("source", &tt(context, &source_text)),
                                                ("updated", &updated),
                                            ],
                                        )}
                                    </p>
                                </div>
                            }
                        })
                    }}
                </SettingsGroup>
            </section>
            <Modal open=enroll_open title="Enroll TOTP authenticator">
                <div class="af-set-qr-row">
                    <div class="af-set-qr">
                        <QrCodeSvg
                            payload=Signal::derive(move || {
                                enrollment.with(|v| text(v, "otpauth_uri"))
                            })
                            label="Authenticator enrollment QR code"
                        />
                    </div>
                    <ol class="af-set-steps">
                        <li>
                            <span class="af-set-step-n" aria-hidden="true">"1"</span>
                            <div class="af-set-step-body">
                                <p>
                                    {move || tt(
                                        context,
                                        "Scan this QR code, then enter a six-digit code within five minutes.",
                                    )}
                                </p>
                            </div>
                        </li>
                        <li>
                            <span class="af-set-step-n" aria-hidden="true">"2"</span>
                            <div class="af-set-step-body">
                                <p id="settings-totp-key-label">
                                    {move || tt(context, "SettingsUi.totpStepKey")}
                                </p>
                                <div class="af-set-copy">
                                    // Like `CopyField`: the key wraps instead of being cut.
                                    <code
                                        class="af-code af-set-copy-value af-set-wrap"
                                        role="group"
                                        aria-labelledby="settings-totp-key-label"
                                    >
                                        {move || enrollment.with(|v| wrapped_value(&text(v, "secret")))}
                                    </code>
                                    <button
                                        type="button"
                                        class="af-btn af-v2-btn af-v2-btn--sm"
                                        on:click=move |_| {
                                            let secret =
                                                enrollment.with_untracked(|v| text(v, "secret"));
                                            if let Some(window) = web_sys::window() {
                                                let write =
                                                    window.navigator().clipboard().write_text(&secret);
                                                spawn_local(async move {
                                                    if JsFuture::from(write).await.is_err() {
                                                        context.toast(
                                                            tt(context, "Clipboard unavailable"),
                                                            true,
                                                        );
                                                    }
                                                });
                                            }
                                        }
                                    >
                                        <Icon name=IconName::Copy />
                                        <span>{move || tt(context, "Copy setup key")}</span>
                                    </button>
                                </div>
                            </div>
                        </li>
                        <li>
                            <span class="af-set-step-n" aria-hidden="true">"3"</span>
                            <div class="af-set-step-body">
                                <form
                                    class="af-set-code-form"
                                    on:submit=move |e| {
                                        e.prevent_default();
                                        mutate("verify");
                                    }
                                >
                                    <DraftInput
                                        draft
                                        field="code"
                                        label="Six-digit verification code"
                                        required=true
                                    />
                                    <button
                                        class=move || {
                                            if code_ready.get() {
                                                "af-btn-primary af-v2-btn-primary"
                                            } else {
                                                "af-btn af-v2-btn"
                                            }
                                        }
                                        type="submit"
                                        disabled=move || busy.get() || !code_ready.get()
                                    >
                                        {move || tt(context, "Verify and enable 2FA")}
                                    </button>
                                </form>
                            </div>
                        </li>
                    </ol>
                </div>
            </Modal>
            <Modal open=recovery_open title="Save recovery codes">
                <div class="af-set-modal-form">
                    <SettingsCallout tone="warn" class="af-notice af-notice-warn">
                        {move || tt(
                            context,
                            "Save these one-time codes securely. Closing this dialog clears them from this view.",
                        )}
                    </SettingsCallout>
                    <div class="af-code af-v2-code af-set-recovery-grid">
                        {move || {
                            recovery
                                .get()
                                .into_iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .map(|code| view! { <code class="af-set-recovery-code">{code}</code> })
                                .collect_view()
                        }}
                    </div>
                    <div class="af-actions af-actions-end af-set-modal-foot">
                        <button
                            type="button"
                            class="af-btn af-v2-btn"
                            on:click=move |_| {
                                let content = recovery
                                    .get_untracked()
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                if let Err(error) = download_text(
                                    &content,
                                    "aetherflow-recovery-codes.txt",
                                    "text/plain",
                                ) {
                                    context.toast(tt(context, &error), true);
                                }
                            }
                        >
                            <Icon name=IconName::Download />
                            <span>{move || tt(context, "Download recovery codes")}</span>
                        </button>
                    </div>
                </div>
            </Modal>
            <ConfirmDialog
                open=disable
                title="Disable two-factor authentication?"
                danger=true
                message="Your current authenticator or recovery code is required. Active session families may be revoked."
                busy
                on_confirm=Callback::new(move |()| mutate("disable"))
            />
        </div>
    }
}
