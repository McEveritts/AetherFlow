use super::*;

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
