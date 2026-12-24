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

fn snapshot(google_login: Value) -> GoogleLoginSnapshot {
    GoogleLoginSnapshot::from_google_login(serde_json::from_value(google_login).unwrap())
}

#[test]
fn google_sign_in_reads_older_and_newer_servers() {
    // Servers that could not store the configuration reported two fields.
    let older = snapshot(json!({"configured": true, "redirectUri": "https://a.test/cb"}));
    assert_eq!(older.source, GoogleLoginSource::Env);
    assert!(older.env_configured);
    assert_eq!(older.redirect_uri, "https://a.test/cb");
    let unused = snapshot(json!({"configured": false, "redirectUri": null}));
    assert_eq!(unused, GoogleLoginSnapshot::empty());

    let stored = snapshot(json!({
        "configured": true, "source": "database", "redirectUri": "https://a.test/cb",
        "clientId": "id", "hasClientSecret": true, "allowedEmails": "a@a.test",
        "allowedDomains": "a.test", "envConfigured": false,
    }));
    assert_eq!(stored.source, GoogleLoginSource::Database);
    assert_eq!(
        stored.editable_defaults(),
        ("id", "https://a.test/cb", "a@a.test", "a.test")
    );

    // Never editable: this page does not know how the server stores it.
    let newer = snapshot(json!({"configured": true, "source": "vault", "clientId": "id"}));
    assert_eq!(newer.source, GoogleLoginSource::Env);
    assert_eq!(newer.editable_defaults(), ("", "", "", ""));
}

#[test]
fn a_provider_without_an_address_suggests_no_redirect() {
    let suggested = |body: Value| {
        let provider: OidcProvider = serde_json::from_value(body).unwrap();
        (
            issuer_unavailable(&provider),
            suggested_google_redirect_uri(&provider),
        )
    };
    assert_eq!(
        suggested(json!({"issuer": "https://a.test/", "issuerUnavailableReason": null})),
        (
            false,
            Some("https://a.test/api/v1/public/auth/google/callback".into())
        )
    );
    assert_eq!(
        suggested(json!({"issuer": null, "issuerUnavailableReason": "No public URL"})),
        (true, None)
    );
    assert_eq!(suggested(json!({})), (false, None));
}
