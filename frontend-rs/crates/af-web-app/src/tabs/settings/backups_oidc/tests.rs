use super::*;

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
