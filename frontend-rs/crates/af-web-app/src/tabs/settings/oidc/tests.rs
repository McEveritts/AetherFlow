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
fn presets_expand_from_the_base_domain() {
    let base = base_domain(&json!({"baseDomain": " *.Home.Example.COM. "}));
    assert_eq!(base.as_deref(), Some("home.example.com"));
    let expand = |id: &str| preset_redirects(find_preset(id), base.as_deref());
    assert!(expand("generic").is_empty());
    for (id, expected) in [
        (
            "grafana",
            vec!["https://grafana.home.example.com/login/generic_oauth"],
        ),
        (
            "nextcloud",
            vec!["https://nextcloud.home.example.com/apps/user_oidc/code"],
        ),
        (
            "immich",
            vec![
                "https://immich.home.example.com/auth/login",
                "https://immich.home.example.com/user-settings",
            ],
        ),
        ("portainer", vec!["https://portainer.home.example.com/"]),
        (
            "forgejo",
            vec!["https://git.home.example.com/user/oauth2/<source-name>/callback"],
        ),
        (
            "outline",
            vec!["https://outline.home.example.com/auth/oidc.callback"],
        ),
        (
            "audiobookshelf",
            vec![
                "https://audiobookshelf.home.example.com/auth/openid/callback",
                "https://audiobookshelf.home.example.com/auth/openid/mobile-redirect",
            ],
        ),
        (
            "paperless",
            vec!["https://paperless.home.example.com/accounts/oidc/<provider-id>/login/callback/"],
        ),
        ("proxmox", vec!["https://proxmox.home.example.com:8006"]),
        (
            "jellyfin",
            vec!["https://jellyfin.home.example.com/sso/OID/redirect/<provider-name>"],
        ),
    ] {
        assert_eq!(expand(id), expected, "{id}");
    }
}

#[test]
fn presets_without_a_base_domain_ask_for_the_host() {
    for settings in [
        Value::Null,
        json!({"baseDomain": ""}),
        json!({"baseDomain": "https://example.com/path"}),
    ] {
        assert_eq!(base_domain(&settings), None, "{settings}");
    }
    let proxmox = preset_redirects(find_preset("proxmox"), None);
    assert_eq!(proxmox, ["https://<host>:8006"]);
    assert_eq!(
        redirect_problem(&proxmox[0]),
        Some(RedirectProblem::Placeholder)
    );
    assert_eq!(find_preset("unknown").id, "generic");
}

#[test]
fn every_preset_with_complete_addresses_passes_the_server_rule() {
    for preset in PRESETS {
        for uri in preset_redirects(preset, Some("example.com")) {
            if !uri.contains('<') {
                assert_eq!(redirect_problem(&uri), None, "{uri}");
            }
        }
        for locale in ["de", "dk", "es", "fr", "zh"] {
            assert_ne!(
                af_web_core::i18n::translate(locale, preset.hint),
                preset.hint,
                "{locale}/{}",
                preset.hint
            );
        }
    }
}

#[test]
fn configuration_block_omits_what_does_not_exist() {
    assert_eq!(
        config_block(
            "https://af.example.com",
            "https://af.example.com/.well-known/openid-configuration",
            "abc",
            "s3cret"
        ),
        "OIDC_ISSUER=https://af.example.com\n\
         OIDC_DISCOVERY_URL=https://af.example.com/.well-known/openid-configuration\n\
         OIDC_CLIENT_ID=abc\n\
         OIDC_CLIENT_SECRET=s3cret\n\
         OIDC_SCOPES=openid profile email"
    );
    let public = config_block("", "", "abc", "");
    assert_eq!(
        public,
        "OIDC_CLIENT_ID=abc\nOIDC_SCOPES=openid profile email"
    );
}

#[test]
fn connected_app_rows_summarise_only_known_facts() {
    Owner::new().with(|| {
        let context = crate::state::AppContext::new();
        context.locale.set("en".into());
        let client = json!({
            "name": "Grafana",
            "redirect_uris": ["https://a.example.com/cb", "https://b.example.com/cb"],
            "created_at": "2026-11-20 09:30:00",
        });
        assert_eq!(
            client_facts(context, &client),
            "Redirect URIs: 2 · Created 2026-11-20 09:30 UTC"
        );
        assert_eq!(
            client_facts(context, &json!({"redirect_uris": []})),
            "Redirect URIs: 0"
        );
        assert_eq!(client_facts(context, &Value::Null), "");
        assert_eq!(
            stored_redirects(&client),
            "https://a.example.com/cb\nhttps://b.example.com/cb"
        );
        assert_eq!(
            client_error(context, Some("PUBLIC_CLIENT"), "ignored"),
            "Public clients have no secret to rotate"
        );
        assert_eq!(client_error(context, None, "Disk full"), "Disk full");
        assert_eq!(
            client_type_chip(context, false),
            ("Confidential".into(), None)
        );
        assert_eq!(
            client_type_chip(context, true),
            ("Public · PKCE".into(), Some("accent"))
        );
        assert_eq!(client_initial("Grafana"), "G");
        assert_eq!(client_initial("  nextcloud"), "N");
        assert_eq!(client_initial("---"), "A");
        assert_eq!(client_initial(""), "A");
    });
}

#[test]
fn a_provider_without_an_address_is_recognised() {
    assert!(issuer_unavailable(&json!({
        "issuer": null,
        "issuerUnavailableReason": "PEER_REQUEST_WITHOUT_PUBLIC_URL",
    })));
    for provider in [
        json!({"issuer":"https://id.example.test","issuerUnavailableReason":null}),
        json!({"issuer":"https://id.example.test"}),
        Value::Null,
    ] {
        assert!(!issuer_unavailable(&provider), "{provider}");
    }
}

#[test]
fn google_login_snapshot_parses_full_and_legacy_payloads() {
    let none = GoogleLoginSnapshot::from_provider(&json!({
        "googleLogin": {
            "configured": false,
            "source": "none",
            "redirectUri": null,
            "clientId": "",
            "hasClientSecret": false,
            "allowedEmails": "",
            "allowedDomains": "",
            "envConfigured": false,
        }
    }));
    assert_eq!(none.source, GoogleLoginSource::None);
    assert!(!none.configured);
    assert_eq!(none.editable_defaults(), ("", "", "", ""));

    let env = GoogleLoginSnapshot::from_provider(&json!({
        "googleLogin": {
            "configured": true,
            "source": "env",
            "redirectUri": "https://panel.example.com/api/v1/public/auth/google/callback",
            "clientId": "",
            "hasClientSecret": false,
            "allowedEmails": "",
            "allowedDomains": "",
            "envConfigured": true,
        }
    }));
    assert_eq!(env.source, GoogleLoginSource::Env);
    assert!(env.configured);
    assert!(env.env_configured);
    assert_eq!(
        env.redirect_uri,
        "https://panel.example.com/api/v1/public/auth/google/callback"
    );
    assert_eq!(env.editable_defaults(), ("", "", "", ""));

    let db = GoogleLoginSnapshot::from_provider(&json!({
        "googleLogin": {
            "configured": true,
            "source": "database",
            "redirectUri": "https://db.example.com/api/v1/public/auth/google/callback",
            "clientId": "client-123.apps.googleusercontent.com",
            "hasClientSecret": true,
            "allowedEmails": "alice@example.com",
            "allowedDomains": "example.org",
            "envConfigured": true,
        }
    }));
    assert_eq!(db.source, GoogleLoginSource::Database);
    assert!(db.has_client_secret);
    assert_eq!(
        db.editable_defaults(),
        (
            "client-123.apps.googleusercontent.com",
            "https://db.example.com/api/v1/public/auth/google/callback",
            "alice@example.com",
            "example.org",
        )
    );

    // Older servers/mocks that only return { configured, redirectUri } map cleanly.
    let legacy = GoogleLoginSnapshot::from_provider(&json!({
        "googleLogin": {
            "configured": true,
            "redirectUri": "https://legacy.example.com/callback",
        }
    }));
    assert_eq!(legacy.source, GoogleLoginSource::Env);
    assert!(legacy.configured);
    assert!(legacy.env_configured);
    assert_eq!(legacy.redirect_uri, "https://legacy.example.com/callback");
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

#[test]
fn google_settings_catalog_keys_translate_across_all_locales() {
    let keys = [
        "SettingsOidc.googleSourceEnv",
        "SettingsOidc.googleSecretMissing",
        "SettingsOidc.googleEnvNotice",
        "SettingsOidc.googleActiveRedirect",
        "SettingsOidc.googleClientId",
        "SettingsOidc.googleClientSecret",
        "SettingsOidc.googleAllowedEmails",
        "SettingsOidc.googleAllowedDomains",
        "SettingsOidc.googleUseSuggested",
        "SettingsOidc.googleClear",
        "SettingsOidc.googleSaved",
        "SettingsOidc.googleCleared",
        "PeerSwitch.oidcRemoteReadOnly",
    ];
    for locale in ["en", "de", "dk", "es", "fr", "zh"] {
        for key in keys {
            assert_ne!(
                af_web_core::i18n::translate(locale, key),
                key,
                "missing translation for {locale}/{key}"
            );
        }
    }
}
