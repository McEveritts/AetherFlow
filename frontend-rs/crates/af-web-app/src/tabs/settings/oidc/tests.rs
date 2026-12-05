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
