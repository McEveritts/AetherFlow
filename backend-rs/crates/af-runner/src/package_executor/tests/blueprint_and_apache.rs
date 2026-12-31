use super::*;

#[cfg(unix)]
#[test]
fn blueprint_vhost_rejects_required_symlink_target() {
    let root = create_isolated_test_dir("blueprint-vhost-symlink");
    let target = root.join("etc/apache2/sites-available/aetherflow-app-qui.conf");
    let operator_config = root.join("operator.conf");
    let original = "<VirtualHost *:80>\n    ProxyPass / http://127.0.0.1:8376/\n</VirtualHost>\n";
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&operator_config, original).unwrap();
    std::os::unix::fs::symlink(&operator_config, &target).unwrap();

    let result = try_apply_runner_blueprint_app_config(Some(&root), "qui", 18376);
    assert!(
        result.is_err(),
        "required managed vhost symlink must not be silently skipped: {result:?}"
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains(&target.display().to_string()));
    assert!(fs::symlink_metadata(target)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(fs::read_to_string(operator_config).unwrap(), original);
    fs::remove_dir_all(root).unwrap();
}

fn create_apache_test_certificate(directory: &Path, san: &str) {
    fs::create_dir_all(directory).unwrap();
    let output = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=example.test",
            "-addext",
            &format!("subjectAltName={san}"),
            "-keyout",
        ])
        .arg(directory.join("privkey.pem"))
        .arg("-out")
        .arg(directory.join("fullchain.pem"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn generated_master_credentials_include_encrypted_digest() {
    use std::os::unix::fs::PermissionsExt;
    let _env = crate::ENV_TEST_MUTEX.lock().await;
    let root = create_isolated_test_dir("generated-master-digest");
    let aes_key = "11".repeat(32);
    let path = root.join("var/lib/aetherflow/.master.creds");
    let (result, stored, password, stored_digest) = {
        let _env_guard = EnvVarGuard::new(&[
            ("AETHERFLOW_MASTER_PASS", None),
            ("MASTER_PASS", None),
            ("AF_PASS", None),
            ("AETHERFLOW_VNC_PASSWORD", None),
            ("AETHERFLOW_MASTER_CREDS_FILE", None),
            ("AES_MASTER_KEY", Some(aes_key.as_str())),
        ]);
        let result = try_resolve_master_credentials(Some(&root));
        let stored = fs::read_to_string(&path).unwrap();
        let stored: serde_json::Value = serde_json::from_str(&stored).unwrap();
        let password = af_db::decrypt_secret_if_needed(stored["password"].as_str().unwrap());
        let stored_digest = af_db::decrypt_secret_if_needed(stored["ha1"].as_str().unwrap());
        (result, stored, password, stored_digest)
    };
    let (user, secret) = result.unwrap();
    assert_eq!(stored["username"], user);
    assert!(stored["password"].as_str().unwrap().starts_with("enc:v1:"));
    assert!(stored["ha1"].as_str().unwrap().starts_with("enc:v1:"));
    assert!(password.is_ok_and(|password| password == secret));
    let expected = hex::encode(af_models::md5::md5_digest(
        format!("{user}:Welcome to AetherFlow:{secret}").as_bytes(),
    ));
    assert!(stored_digest.is_ok_and(|digest| digest == expected));
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_apache_vhost_pins_kasm_tls_and_requires_auth_for_public_backends() {
    let root = create_isolated_test_dir("managed-vhost-tls-auth");
    let cert = root.join("var/lib/kasmvnc/.vnc/aetherflow-cert.pem");
    fs::create_dir_all(cert.parent().unwrap()).unwrap();
    fs::write(&cert, "upstream-cert-fixture").unwrap();
    let mut req = af_models::RunnerApacheVhostRequest {
        app_name: "kasmvnc".to_owned(),
        listen_port: 8444,
        ..Default::default()
    };
    let kasm_tls = apache_upstream_tls("kasmvnc", Some(&root)).unwrap();
    let rendered = render_managed_apache_vhost(
        &req,
        "kasmvnc.aether.local",
        true,
        &kasm_tls,
        Some(&root),
        &[],
        &[],
    )
    .unwrap();
    assert!(
        rendered.contains("SSLProxyCACertificateFile /var/lib/kasmvnc/.vnc/aetherflow-cert.pem")
    );
    assert!(rendered.contains("wss://127.0.0.1:8444/"));
    assert!(rendered.contains("https://127.0.0.1:8444/"));

    req.app_name = "prometheus".to_string();
    req.tls_enabled = true;
    let domain = "metrics.example.test";
    let options = LibreSpeedUpstreamTlsConfig::default();
    let legacy = "<Location /custom>\n    Require all granted\n</Location>\n";
    let pending =
        render_managed_apache_vhost(&req, domain, false, &options, Some(&root), &[], &[legacy])
            .unwrap();
    assert!(pending.contains("TLS certificate provisioning pending"));
    assert!(pending.contains("RewriteRule ^ - [R=503,L]"));
    assert!(pending.contains("ProxyPass /.well-known/acme-challenge/ !"));
    assert!(!pending.contains("ProxyPass / http"));
    assert!(!pending.contains("AuthType Basic"));
    assert!(!pending.contains("<VirtualHost *:443>"));
    assert!(pending.contains("# af-tls-pending: <Location /custom>"));
    assert!(!check_domain_tls_ready(domain, Some(&root)));
    let htpasswd = root.join(APACHE_HTPASSWD.trim_start_matches('/'));
    fs::create_dir_all(htpasswd.parent().unwrap()).unwrap();
    fs::write(&htpasswd, "fixture").unwrap();
    let tls_dir = root.join("etc/letsencrypt/live").join(domain);
    create_apache_test_certificate(&tls_dir, "DNS:metrics.example.test");
    let managed =
        render_managed_apache_vhost(&req, domain, false, &options, Some(&root), &[&pending], &[])
            .unwrap();
    assert!(managed.contains("RewriteRule ^ https://metrics.example.test%{REQUEST_URI} [R=308,L]"));
    assert!(managed.contains("<Location /custom>"));
    assert!(
        managed
            .find("ProxyPass /.well-known/acme-challenge/ !")
            .unwrap()
            < managed.find("[R=308,L]").unwrap()
    );
    for header in [
        "X-Real-IP",
        "X-Forwarded-Host",
        "X-Aetherflow-User",
        "Remote-User",
        "X-Forwarded-User",
    ] {
        assert!(managed.contains(&format!("RequestHeader unset {header}")));
    }
    assert!(managed.contains("RequestHeader set X-Real-IP \"%{REMOTE_ADDR}s\""));
    assert!(managed.contains("<VirtualHost *:443>"));
    assert!(managed
        .contains("SSLCertificateKeyFile /etc/letsencrypt/live/metrics.example.test/privkey.pem"));
    assert!(managed.contains("AuthUserFile /etc/apache2/AetherFlow/htpasswd"));
    assert!(managed.contains("Require valid-user"));
    let rerendered =
        render_managed_apache_vhost(&req, domain, false, &options, Some(&root), &[&managed], &[])
            .unwrap();
    assert_eq!(managed, rerendered);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_apache_vhost_lets_gitlab_serve_git_and_its_api() {
    let req = af_models::RunnerApacheVhostRequest {
        app_name: "gitlab".to_owned(),
        listen_port: 8470,
        ..Default::default()
    };
    let rendered = render_managed_apache_vhost(
        &req,
        "gitlab.example.test",
        false,
        &LibreSpeedUpstreamTlsConfig::default(),
        None,
        &[],
        &[],
    )
    .unwrap();
    for line in [
        // API clients address projects as `group%2Fproject`.
        "ProxyPass / http://127.0.0.1:8470/ nocanon",
        "AllowEncodedSlashes NoDecode",
        // Pushes and LFS uploads have no size limit and can pause for minutes.
        "LimitRequestBody 0",
        "ProxyTimeout 1800",
        // GitLab reads the client address from the header Apache appends.
        "RequestHeader unset X-Forwarded-For",
    ] {
        assert!(rendered.contains(line), "{line}\n{rendered}");
    }
    // Git over HTTPS signs in with GitLab's own tokens, so nothing may sit in front of it.
    assert!(!rendered.contains("AuthType"));
    assert!(!requires_external_app_auth("gitlab"));

    // A vhost from before the timeout was lowered gets the new value when it is written again.
    let before = rendered.replace("ProxyTimeout 1800", "ProxyTimeout 3600");
    assert_ne!(before, rendered);
    let rerendered = render_managed_apache_vhost(
        &req,
        "gitlab.example.test",
        false,
        &LibreSpeedUpstreamTlsConfig::default(),
        None,
        &[&before],
        &[],
    )
    .unwrap();
    assert_eq!(rerendered, rendered);
}

/// Every timeout in an Apache config: `Timeout N`, `ProxyTimeout N` and `timeout=N`, in seconds.
fn apache_timeouts(config: &str) -> Vec<u64> {
    let mut timeouts = Vec::new();
    for line in config.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if let [directive, value, ..] = words[..] {
            if directive.to_ascii_lowercase().ends_with("timeout") {
                timeouts.push(value);
            }
        }
        timeouts.extend(words.iter().filter_map(|word| {
            let (key, value) = word.split_once('=')?;
            key.to_ascii_lowercase()
                .ends_with("timeout")
                .then_some(value)
        }));
    }
    timeouts
        .into_iter()
        .map(|value| {
            value
                .parse()
                .unwrap_or_else(|_| panic!("write timeouts in plain seconds: {value}"))
        })
        .collect()
}

#[test]
fn managed_apache_vhosts_keep_timeouts_below_the_libapr_overflow() {
    // libapr 1.7.5 and 1.7.6 count socket timeouts in 32-bit microseconds. Above this a
    // timeout turns negative and Apache waits forever.
    const LIBAPR_MAX_TIMEOUT_SECONDS: u64 = i32::MAX as u64 / 1_000_000;
    assert_eq!(
        apache_timeouts("ProxyTimeout 3600\nProxyPass / http://127.0.0.1:1/ timeout=2148 retry=0"),
        [3600, 2148]
    );

    let root = create_isolated_test_dir("managed-vhost-timeouts");
    let domain = "app.example.test";
    let tls_dir = root.join("etc/letsencrypt/live").join(domain);
    create_apache_test_certificate(&tls_dir, "DNS:app.example.test");
    let mut checked = 0;
    for package in crate::load_runner_package_definitions_in_root(Some(&root)).unwrap() {
        let app = package.name;
        let mut req = af_models::RunnerApacheVhostRequest {
            app_name: app.clone(),
            listen_port: 19090,
            public_domain: Some(domain.into()),
            external_access_enabled: true,
            ..Default::default()
        };
        for (host, internal, tls) in [
            ("app.aether.local", true, false),
            (domain, false, false),
            (domain, false, true),
        ] {
            req.tls_enabled = tls;
            let rendered = render_managed_apache_vhost(
                &req,
                host,
                internal,
                &LibreSpeedUpstreamTlsConfig::default(),
                Some(&root),
                &[],
                &[],
            )
            .unwrap_or_else(|error| panic!("{app} on {host}: {error:#}"));
            for timeout in apache_timeouts(&rendered) {
                assert!(
                    timeout <= LIBAPR_MAX_TIMEOUT_SECONDS,
                    "{app} on {host}: {timeout} s\n{rendered}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "GitLab's vhost sets a timeout");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn managed_apache_vhost_routes_protected_apps_through_the_gateway() {
    let root = create_isolated_test_dir("managed-vhost-gateway");
    let options = LibreSpeedUpstreamTlsConfig::default();
    let domain = "app.example.test";
    let old_auth = r#"    <If "true">
        AuthType Basic
        AuthName "AetherFlow"
        AuthBasicProvider file
        AuthUserFile /etc/apache2/AetherFlow/htpasswd
        AuthMerging And
        Require valid-user
    </If>
"#;
    let inherited = format!(
        "<VirtualHost *:443>\n    ServerName {domain}\n    ProxyPass / http://127.0.0.1:19090/\n{old_auth}</VirtualHost>\n"
    );
    let tls_dir = root.join("etc/letsencrypt/live").join(domain);
    create_apache_test_certificate(&tls_dir, "DNS:app.example.test");
    for app in [
        "mcvnc",
        "scrutiny",
        "prometheus",
        "flaresolverr",
        "jackett",
        "threadfin",
        "unmanic",
        "netdata",
        "autoscan",
        "mopidy",
        "metube",
    ] {
        let req = af_models::RunnerApacheVhostRequest {
            app_name: app.into(),
            listen_port: 19090,
            public_domain: Some(domain.into()),
            external_access_enabled: true,
            tls_enabled: true,
            ..Default::default()
        };
        let body = render_managed_apache_vhost(
            &req,
            domain,
            false,
            &options,
            Some(&root),
            &[&inherited],
            &[],
        )
        .unwrap();
        let (http, tls) = body.split_once("<VirtualHost *:443>").unwrap();
        assert!(http.contains(ACME_HTTP_EXEMPTION));
        assert!(http.contains(ACME_REWRITE_GUARD));
        assert!(http.contains("RewriteRule ^ https://app.example.test%{REQUEST_URI} [R=308,L]"));
        assert!(!http.contains(GATEWAY_APP_HEADER));
        assert!(tls.contains("ProxyPreserveHost On"));
        assert!(tls.contains("RequestHeader unset X-Forwarded-For"));
        assert!(tls.contains("RewriteRule /(.*) ws://127.0.0.1:8080/$1 [P,L]"));
        assert!(tls.contains("ProxyPass / http://127.0.0.1:8080/"));
        assert!(tls.contains("ProxyPassReverse / http://127.0.0.1:19090/"));
        assert!(tls.contains(&format!("RequestHeader set {GATEWAY_APP_HEADER} {app}")));
        assert!(!tls.contains("AuthUserFile"));
        assert!(!tls.contains("ProxyPass / http://127.0.0.1:19090/"));
        let mut missing_ingress = req.clone();
        missing_ingress.listen_port = 19091;
        missing_ingress.external_access_enabled = false;
        assert_eq!(
            update_legacy_apache_vhost(&body, &missing_ingress, &options, Some(&root), true)
                .unwrap(),
            body
        );
        assert_eq!(
            render_managed_apache_vhost(&req, domain, false, &options, Some(&root), &[&body], &[])
                .unwrap(),
            body
        );

        if app == "netdata" {
            let mut plain = req;
            plain.tls_enabled = false;
            let body =
                render_managed_apache_vhost(&plain, domain, false, &options, Some(&root), &[], &[])
                    .unwrap();
            assert!(
                body.find(ACME_HTTP_EXEMPTION).unwrap()
                    < body.find("ProxyPass / http://127.0.0.1:8080/").unwrap()
            );
            assert!(
                body.find(ACME_REWRITE_GUARD).unwrap()
                    < body.find("RewriteRule /(.*) ws://127.0.0.1:8080/").unwrap()
            );
        }
    }
    // PufferPanel only marks `puffer_auth` Secure when it terminates TLS itself, so
    // TLS vhosts add the flag (once, also when re-rendered from the existing vhost).
    let pufferpanel = af_models::RunnerApacheVhostRequest {
        app_name: "pufferpanel".into(),
        listen_port: 8466,
        public_domain: Some(domain.into()),
        external_access_enabled: true,
        tls_enabled: true,
        ..Default::default()
    };
    let body =
        render_managed_apache_vhost(&pufferpanel, domain, false, &options, Some(&root), &[], &[])
            .unwrap();
    let (_, tls) = body.split_once("<VirtualHost *:443>").unwrap();
    let cookie_rule = r#"Header edit* Set-Cookie "^((?!.*;\s*[Ss]ecure).*)$" "$1; Secure""#;
    assert_eq!(tls.matches(cookie_rule).count(), 1);
    let rerendered = render_managed_apache_vhost(
        &pufferpanel,
        domain,
        false,
        &options,
        Some(&root),
        &[&body],
        &[],
    )
    .unwrap();
    assert_eq!(rerendered, body);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn apache_htpasswd_provisions_bcrypt_and_fails_closed_without_credentials() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = env::temp_dir().join(format!("af-htpasswd-{}", uuid::Uuid::new_v4()));
    let path = root.join("etc/apache2/AetherFlow/htpasswd");
    assert!(ensure_apache_htpasswd_with(&path, || None).is_err());
    assert!(!path.exists());
    assert!(external_auth_policy("netdata", Some(&root)).is_err());
    let hash = format!("$2b$10{}{}", '$', "a".repeat(53));
    let entry = apache_bcrypt_entry("admin", &hash).unwrap();
    assert!(entry.starts_with("admin:$2y$10$"));
    ensure_apache_htpasswd_with(&path, || Some(entry.clone())).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), entry);
    let meta = path.metadata().unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o640);
    if unsafe { libc::geteuid() } == 0 {
        assert_eq!(meta.uid(), 0);
        assert_eq!(meta.gid(), crate::lookup_group_gid("www-data").unwrap_or(0));
    }
    ensure_apache_htpasswd_with(&path, || panic!("must preserve an existing file")).unwrap();
    for app in ["netdata", "unmanic", "autoscan", "mopidy"] {
        assert!(external_auth_policy(app, Some(&root))
            .unwrap()
            .contains("Require valid-user"));
    }
    fs::write(&path, "").unwrap();
    assert!(ensure_apache_htpasswd_with(&path, || None).is_err());
    ensure_apache_htpasswd_with(&path, || Some(entry.clone())).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), entry);
    fs::remove_dir_all(root).unwrap();
}
