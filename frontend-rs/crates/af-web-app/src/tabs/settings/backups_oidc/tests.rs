use super::*;

#[test]
fn backup_authorization_errors_use_localized_server_messages_and_status_fallbacks() {
    let owner = Owner::new();
    owner.with(|| {
        let context = crate::state::AppContext::new();
        context.locale.set("fr".into());
        for body in [
            json!({"error":{"message":"Re-authentication failed or attempt limit reached"}}),
            json!({"message":"Re-authentication failed or attempt limit reached"}),
            json!({"error":"Re-authentication failed or attempt limit reached"}),
        ] {
            assert_eq!(
                backup_authorization_error(context, 403, &body.to_string()),
                "Échec de la réauthentification ou limite de tentatives atteinte"
            );
        }
        assert_eq!(
            backup_authorization_error(
                context,
                429,
                &json!({"error":{"message":"Download authorizations busy; retry shortly"}})
                    .to_string()
            ),
            "Les autorisations de téléchargement sont occupées ; réessayez dans un instant"
        );
        for body in ["<html>busy</html>", "{}", "{\"error\":\"\"}"] {
            let message = backup_authorization_error(context, 503, body);
            assert!(message.contains("503"));
            assert!(!message.contains("Backup authorization failed"));
        }
    });
}

#[test]
fn backup_staging_response_surfaces_non_json_proxy_errors_and_json_messages() {
    let owner = Owner::new();
    owner.with(|| {
        let context = crate::state::AppContext::new();
        context.locale.set("en".into());

        let html_502 = "<html><head><title>502 Bad Gateway</title></head><body><h1>502 Bad Gateway</h1></body></html>";
        let err_en = parse_backup_staging_response(context, false, 502, html_502).unwrap_err();
        assert_eq!(err_en, "Backup staging failed (HTTP 502)");
        assert_ne!(err_en, "Invalid staging response");

        context.locale.set("fr".into());
        let err_fr = parse_backup_staging_response(context, false, 502, html_502).unwrap_err();
        assert!(err_fr.contains("502"));
        assert!(!err_fr.contains("Backup staging failed"));
        assert_ne!(err_fr, "Invalid staging response");

        for body in [
            json!({"error": {"message": "Disk full"}}),
            json!({"message": "Disk full"}),
            json!({"error": "Disk full"}),
        ] {
            assert_eq!(
                parse_backup_staging_response(context, false, 507, &body.to_string())
                    .unwrap_err(),
                "Disk full"
            );
        }

        let empty_json_err =
            parse_backup_staging_response(context, false, 504, "{\"error\":\"\"}").unwrap_err();
        assert!(empty_json_err.contains("504"));

        assert_eq!(
            parse_backup_staging_response(context, true, 200, "{\"complete\":true}").unwrap(),
            json!({"complete": true})
        );
        assert_eq!(
            parse_backup_staging_response(context, true, 200, "<html>unexpected</html>")
                .unwrap_err(),
            "Invalid staging response"
        );
    });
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
fn backup_download_href_routes_direct_anchor_without_pre_rewriting_api_path() {
    let _guard = ActiveServerGuard::new(None);
    let api_path = backup_download_path_encoded("snap%202026.sqlite");
    assert_eq!(api_path, "/api/v1/admin/backup/download/snap%202026.sqlite");
    assert_eq!(
        backup_download_href(&api_path),
        "/api/v1/admin/backup/download/snap%202026.sqlite"
    );

    af_web_core::api::set_active_server(Some("media-2".into()));
    assert_eq!(api_path, "/api/v1/admin/backup/download/snap%202026.sqlite");
    let peer_href = backup_download_href(&api_path);
    assert_eq!(
        peer_href,
        "/api/v1/peers/media-2/admin/backup/download/snap%202026.sqlite"
    );
    assert_eq!(backup_download_href(&peer_href), peer_href);

    // Remote step-up sends empty JSON body and never attaches Server A's local password header.
    let (remote_body, remote_header) = backup_download_auth_request(true, "local-secret");
    assert_eq!(remote_body, json!({}));
    assert!(!remote_header);

    let (local_body, local_header) = backup_download_auth_request(false, "local-secret");
    assert_eq!(local_body, json!({"password": "local-secret"}));
    assert!(local_header);

    assert_eq!(
        backup_download_href_for_server(Some("media-2"), &api_path),
        "/api/v1/peers/media-2/admin/backup/download/snap%202026.sqlite"
    );
    assert_eq!(backup_download_href_for_server(None, &api_path), api_path);
}

#[test]
fn relative_times_pick_a_unit_and_never_run_backwards() {
    let now = 10.0 * 86_400_000.0;
    assert_eq!(elapsed_parts(now, now), ("SettingsBackups.justNow", 0));
    assert_eq!(
        elapsed_parts(now + 5_000.0, now),
        ("SettingsBackups.justNow", 0)
    );
    assert_eq!(
        elapsed_parts(now - 61_000.0, now),
        ("SettingsBackups.minutesAgo", 1)
    );
    assert_eq!(
        elapsed_parts(now - 7_200_000.0, now),
        ("SettingsBackups.hoursAgo", 2)
    );
    assert_eq!(
        elapsed_parts(now - 3.5 * 86_400_000.0, now),
        ("SettingsBackups.daysAgo", 3)
    );
    assert_eq!(until_parts(now - 1.0, now), ("SettingsBackups.dueNow", 0));
    assert_eq!(
        until_parts(now + 120_000.0, now),
        ("SettingsBackups.inMinutes", 2)
    );
    assert_eq!(
        until_parts(now + 3_600_000.0, now),
        ("SettingsBackups.inHours", 1)
    );
    assert_eq!(
        until_parts(now + 2.0 * 86_400_000.0, now),
        ("SettingsBackups.inDays", 2)
    );
}

#[test]
fn manifests_sort_newest_first_and_checksums_shorten() {
    let rows = newest_first(vec![
        json!({"filename":"unknown.sqlite","timestamp":""}),
        json!({"filename":"old.sqlite","timestamp":"2026-11-01T00:00:00Z"}),
        json!({"filename":"new.sqlite","timestamp":"2026-11-20T00:00:00Z"}),
    ]);
    let names: Vec<_> = rows
        .iter()
        .map(|row| row["filename"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["new.sqlite", "old.sqlite", "unknown.sqlite"]);
    assert_eq!(short_checksum("abc"), "abc");
    assert_eq!(short_checksum("0123456789abcdef"), "0123456789ab…");
    assert_eq!(short_checksum(""), "");
}

#[test]
fn summary_tiles_describe_the_overview_and_schedule() {
    Owner::new().with(|| {
        let context = crate::state::AppContext::new();
        context.locale.set("en".into());
        let now = af_web_core::charts::parse_utc_timestamp_str_ms("2026-11-20T12:00:00Z").unwrap();
        let overview = json!({
            "retention":{"maxBackups":10,"maxAgeDays":7},
            "totals":{"count":3,"bytes":3_145_728},
            "latest":{"timestamp":"2026-11-20T09:00:00Z"},
            "skipped":1,
        });
        assert_eq!(last_backup_value(context, &overview, now), "3 h ago");
        assert_eq!(kept_value(context, &overview), "3 of 10");
        assert_eq!(total_size_value(context, &overview), "3.0 MiB");
        assert_eq!(skipped_count(&overview), 1);
        assert_eq!(skipped_hint(context, &overview), "Failed verification: 1");
        assert_eq!(skipped_count(&Value::Null), 0);
        assert_eq!(
            retention_text(context, &overview),
            "AetherFlow keeps the 10 newest backups. Older ones are removed once they are more than 7 days old."
        );
        let empty = json!({"latest":null,"skipped":0});
        assert_eq!(last_backup_value(context, &empty, now), "No backups yet");
        let imports_only = json!({"latest":null,"totals":{"count":2,"bytes":1}});
        assert_eq!(
            last_backup_value(context, &imports_only, now),
            "None made on this server"
        );
        assert_eq!(skipped_hint(context, &empty), "");
        assert_eq!(last_backup_value(context, &Value::Null, now), "—");
        assert_eq!(kept_value(context, &Value::Null), "—");

        let smart = json!({
            "mode":"smart","next_backup_at":"2026-11-21T04:00:00Z",
            "optimal_window":{"optimal_hour":4,"confidence":0.8,"sample_count":42,"reason":"Quiet hours"},
        });
        assert_eq!(next_run_value(context, &smart, now), "In 16 h");
        let facts = window_facts(context, &smart);
        assert_eq!(
            facts
                .iter()
                .map(|fact| format!("{}{}{}", fact.label, fact.separator, fact.value))
                .collect::<Vec<_>>(),
            [
                "Quietest hour: 04:00 UTC",
                "Confidence: 80%",
                "Load samples: 42"
            ]
        );
        assert_eq!(
            facts
                .iter()
                .map(|fact| (fact.label.as_str(), fact.value.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Quietest hour", "04:00 UTC"),
                ("Confidence", "80%"),
                ("Load samples", "42")
            ]
        );
        assert_eq!(window_reason(context, &smart).as_deref(), Some("Quiet hours"));
        let manual = json!({"mode":"manual"});
        assert_eq!(next_run_value(context, &manual, now), "Not scheduled");
        assert_eq!(next_run_hint(context, &manual), "Manual mode");
        assert!(window_facts(context, &manual).is_empty());
        assert_eq!(window_reason(context, &manual), None);
        assert_eq!(next_run_value(context, &Value::Null, now), "—");
    });
}

#[test]
fn server_restore_steps_and_delete_refusals_have_translations() {
    for id in ["verify", "preflight", "restore", "health", "recover"] {
        let key = restore_step_key(id).unwrap();
        assert_ne!(af_web_core::i18n::translate("de", key), key);
    }
    assert!(restore_step_key("future-step").is_none());
    for code in [
        "LAST_BACKUP",
        "INTEGRITY_ERROR",
        "BUSY",
        "NOT_FOUND",
        "BACKUP_CHANGED",
    ] {
        let key = delete_error_key(Some(code)).unwrap();
        assert_ne!(af_web_core::i18n::translate("fr", key), key);
    }
    assert!(delete_error_key(Some("INTERNAL_ERROR")).is_none());
    assert!(delete_error_key(None).is_none());
}

#[test]
fn radio_arrow_keys_wrap_within_the_group() {
    assert_eq!(next_radio_index("ArrowDown", 1, 2), Some(0));
    assert_eq!(next_radio_index("ArrowUp", 0, 2), Some(1));
    assert_eq!(next_radio_index("End", 0, 3), Some(2));
    assert_eq!(next_radio_index("Home", 2, 3), Some(0));
    assert_eq!(next_radio_index("Tab", 0, 2), None);
    assert_eq!(next_radio_index("ArrowDown", 0, 0), None);
}

#[test]
fn imported_rows_show_the_import_time_and_deletes_name_the_listed_checksum() {
    Owner::new().with(|| {
        let context = crate::state::AppContext::new();
        context.locale.set("en".into());
        let now = af_web_core::charts::parse_utc_timestamp_str_ms("2026-11-20T12:00:00Z").unwrap();
        // The browser's time formatting is not available natively.
        let absolute = |raw: &str| format!("<{raw}>");
        let local = json!({"timestamp":"2026-11-20T09:00:00Z","imported_at":null});
        assert_eq!(
            created_lines(context, &local, now, absolute),
            ("3 h ago".into(), "<2026-11-20T09:00:00Z>".into())
        );

        let imported = json!({
            "timestamp":"2026-11-20T09:00:00Z","imported_at":"2026-11-20T09:00:00Z",
            "created_at":null,"app_version":null,
        });
        assert_eq!(
            created_lines(context, &imported, now, absolute),
            (
                "Imported <2026-11-20T09:00:00Z>".into(),
                "Creation date unknown".into()
            )
        );

        assert_eq!(
            delete_path("nightly.sqlite", "ab12"),
            "/api/v1/admin/backup/nightly.sqlite?checksum=ab12"
        );
        assert_eq!(
            delete_path("nightly.sqlite", ""),
            "/api/v1/admin/backup/nightly.sqlite"
        );
    });
}

#[test]
fn schedule_facts_keep_each_locales_punctuation() {
    Owner::new().with(|| {
        let context = crate::state::AppContext::new();
        for (locale, label, separator, value) in [
            ("en", "Confidence", ": ", "80%"),
            ("de", "Konfidenz", ": ", "80 %"),
            ("fr", "Confiance", " : ", "80 %"),
            ("zh", "置信度", "：", "80%"),
        ] {
            context.locale.set(locale.into());
            let found = fact(context, "SettingsBackups.confidence", "percent", "80");
            assert_eq!(
                (
                    found.label.as_str(),
                    found.separator.as_str(),
                    found.value.as_str()
                ),
                (label, separator, value),
                "{locale}"
            );
        }
    });
}
