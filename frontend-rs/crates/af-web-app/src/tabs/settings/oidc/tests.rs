use super::*;

#[test]
fn redirect_rule_matches_the_server() {
    for accepted in [
        "https://app.example.com/callback",
        "https://app.example.com:8006",
        "  https://app.example.com/cb?next=1  ",
        "http://localhost:3000/cb",
        "http://LOCALHOST/cb",
        "http://127.0.0.1/cb",
        "http://[::1]:8080/cb",
    ] {
        assert_eq!(redirect_problem(accepted), None, "{accepted}");
    }
    for (refused, problem) in [
        ("app.example.com/cb", RedirectProblem::NotAUrl),
        ("/relative", RedirectProblem::NotAUrl),
        ("app.immich:///oauth-callback", RedirectProblem::Scheme),
        ("ftp://app.example.com/cb", RedirectProblem::Scheme),
        ("https://", RedirectProblem::NotAUrl),
        (
            "https://user@app.example.com/cb",
            RedirectProblem::Credentials,
        ),
        (
            "https://:pw@app.example.com/cb",
            RedirectProblem::Credentials,
        ),
        ("https://app.example.com/cb#frag", RedirectProblem::Fragment),
        ("http://app.example.com/cb", RedirectProblem::InsecureHttp),
        ("http://192.168.1.10/cb", RedirectProblem::InsecureHttp),
        ("http://127.0.0.2/cb", RedirectProblem::InsecureHttp),
        (
            "https://app.example.com/accounts/oidc/<provider-id>/login/callback/",
            RedirectProblem::Placeholder,
        ),
    ] {
        assert_eq!(redirect_problem(refused), Some(problem), "{refused}");
    }
}

#[test]
fn redirect_box_reports_line_numbers_and_ignores_blank_lines() {
    let text = "https://a.example.com/cb\n\n  http://b.example.com/cb  \nnot a url\n";
    assert_eq!(
        redirect_lines(text),
        [
            "https://a.example.com/cb",
            "http://b.example.com/cb",
            "not a url"
        ]
    );
    assert_eq!(
        redirect_problems(text),
        [
            (3, RedirectProblem::InsecureHttp),
            (4, RedirectProblem::NotAUrl)
        ]
    );
    assert!(registration_is_valid("App", "https://a.example.com/cb\n"));
    assert!(!registration_is_valid("  ", "https://a.example.com/cb"));
    assert!(!registration_is_valid("App", "  \n "));
    assert!(!registration_is_valid("App", text));
}

#[test]
fn google_suggested_redirect_and_field_validation_match_server_rules() {
    assert_eq!(
        suggested_google_redirect_uri(&json!({
            "issuer": "https://panel.example.com/",
            "issuerUnavailableReason": null,
        }))
        .as_deref(),
        Some("https://panel.example.com/api/v1/public/auth/google/callback")
    );
    assert_eq!(
        suggested_google_redirect_uri(&json!({
            "issuer": null,
            "issuerUnavailableReason": "PEER_REQUEST_WITHOUT_PUBLIC_URL",
        })),
        None
    );

    assert_eq!(
        google_client_id_problem("  client-1.apps.googleusercontent.com "),
        None
    );
    assert_eq!(
        google_client_id_problem("   "),
        Some("SettingsOidc.googleClientIdRequired")
    );
    assert_eq!(
        google_client_id_problem("has space"),
        Some("SettingsOidc.googleClientIdInvalid")
    );

    assert_eq!(
        google_secret_problem("", false),
        Some("SettingsOidc.googleSecretRequired")
    );
    assert_eq!(google_secret_problem("", true), None);
    assert_eq!(
        google_secret_problem("   ", true),
        Some("SettingsOidc.googleSecretWhitespace")
    );
    assert_eq!(
        google_secret_problem("enc:v1:abc", false),
        Some("SettingsOidc.googleSecretEncrypted")
    );
    assert_eq!(google_secret_problem("plain-secret", false), None);

    assert_eq!(
        google_redirect_problem("https://panel.example.com/api/v1/public/auth/google/callback"),
        None
    );
    assert_eq!(
        google_redirect_problem(" https://panel.example.com/cb"),
        Some("SettingsOidc.googleRedirectWhitespace")
    );
    assert_eq!(
        google_redirect_problem("http://panel.example.com/cb"),
        Some("SettingsOidc.uriInsecureHttp")
    );

    assert_eq!(
        google_allowed_emails_problem("alice@example.com, bob@sub.example.org"),
        None
    );
    assert_eq!(
        google_allowed_emails_problem("not-an-email"),
        Some("SettingsOidc.googleAllowedEmailsInvalid")
    );
    assert_eq!(
        google_allowed_domains_problem("example.com, sub.example.org"),
        None
    );
    assert_eq!(
        google_allowed_domains_problem("user@example.com"),
        Some("SettingsOidc.googleAllowedDomainsInvalid")
    );
    assert_eq!(
        google_allowed_domains_problem("https://example.com"),
        Some("SettingsOidc.googleAllowedDomainsInvalid")
    );

    let db_snap = GoogleLoginSnapshot {
        configured: true,
        source: GoogleLoginSource::Database,
        redirect_uri: "https://panel.example.com/api/v1/public/auth/google/callback".into(),
        client_id: "client-1".into(),
        has_client_secret: true,
        allowed_emails: String::new(),
        allowed_domains: "example.com".into(),
        env_configured: false,
    };
    assert!(!google_form_dirty(
        &db_snap,
        "client-1",
        "",
        "https://panel.example.com/api/v1/public/auth/google/callback",
        "",
        "example.com",
    ));
    assert!(google_form_valid(
        &db_snap,
        "client-1",
        "",
        "https://panel.example.com/api/v1/public/auth/google/callback",
        "",
        "example.com",
    ));
    assert!(google_form_dirty(
        &db_snap,
        "client-1",
        "new-secret",
        "https://panel.example.com/api/v1/public/auth/google/callback",
        "",
        "example.com",
    ));
    assert!(!google_form_valid(
        &GoogleLoginSnapshot::empty(),
        "client-1",
        "",
        "https://panel.example.com/api/v1/public/auth/google/callback",
        "",
        "",
    ));
}
