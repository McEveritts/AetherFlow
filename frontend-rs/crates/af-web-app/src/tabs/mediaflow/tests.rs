use super::*;

#[test]
fn application_launch_links_allow_web_routes_and_reject_credential_urls() {
    assert_eq!(
        safe_launch_url(&json!({"web_ui_url":"/apps/sonarr"})),
        Some("/apps/sonarr".into())
    );
    assert_eq!(
        safe_launch_url(&json!({"url":"https://media.example.com"})),
        Some("https://media.example.com".into())
    );
    for url in [
        "javascript:alert(1)",
        "//evil.example.com",
        "https://user:secret@example.com",
        "/\\evil.example.com",
        "file:///etc/passwd",
    ] {
        assert_eq!(safe_launch_url(&json!({"url":url})), None, "{url}");
    }
    assert_eq!(bytes(1024.0), "1.0 KiB");
    assert_eq!(bytes(f64::NAN), "0 B");
}
