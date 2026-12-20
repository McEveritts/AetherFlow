use super::*;

#[test]
fn test_afmp004_runner_jellyfin_blueprint_preserves_operator_remote_access_and_known_proxies() {
    let root = create_isolated_test_dir("afmp004-jellyfin-runner");
    let net_xml = root.join("etc/jellyfin/network.xml");
    fs::create_dir_all(net_xml.parent().unwrap()).unwrap();
    let initial_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<NetworkConfiguration xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <InternalHttpPort>8096</InternalHttpPort>
  <PublicHttpPort>8096</PublicHttpPort>
  <EnableIPV4>true</EnableIPV4>
  <EnableRemoteAccess>false</EnableRemoteAccess>
  <KnownProxies><string>10.20.30.40</string></KnownProxies>
</NetworkConfiguration>
"#;
    fs::write(&net_xml, initial_xml).unwrap();

    apply_runner_blueprint_app_config(Some(&root), "jellyfin", 18096);

    let updated = fs::read_to_string(&net_xml).unwrap();
    assert!(updated.contains("<InternalHttpPort>18096</InternalHttpPort>"));
    assert!(updated.contains("<PublicHttpPort>18096</PublicHttpPort>"));
    assert!(
        updated.contains("<EnableRemoteAccess>false</EnableRemoteAccess>"),
        "must preserve explicit EnableRemoteAccess=false, got:\n{updated}"
    );
    assert!(
        updated.contains("<KnownProxies><string>10.20.30.40</string></KnownProxies>"),
        "must preserve custom KnownProxies, got:\n{updated}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_afmp_sol_001_runner_blueprint_preserves_apache_access_policy() {
    let root = create_isolated_test_dir("afmp-sol-001-runner-apache");
    let sites_avail = root.join("etc/apache2/sites-available");
    let sites_en = root.join("etc/apache2/sites-enabled");
    fs::create_dir_all(&sites_avail).unwrap();
    fs::create_dir_all(&sites_en).unwrap();

    let int_conf = sites_avail.join("aetherflow-app-qui.conf");
    let ext_conf = sites_avail.join("aetherflow-ext-qui.conf");
    let en_ext_conf = sites_en.join("aetherflow-ext-qui.conf");

    let existing_int = "\
# Managed by AetherFlow v3.2.6
<VirtualHost *:80>
    ServerName qui.aether.local
    ProxyPreserveHost On
    ProxyRequests Off
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule /(.*) ws://127.0.0.1:8376/$1 [P,L]
    ProxyPass / http://127.0.0.1:8376/
    ProxyPassReverse / http://127.0.0.1:8376/
    RequestHeader set X-Forwarded-Proto \"http\"
    <Location /qui>
        AuthType Basic
        AuthName \"Restricted Qui\"
        AuthUserFile /etc/apache2/.htpasswd
        Require ip 192.0.2.0/24
    </Location>
</VirtualHost>
";
    let existing_ext = "\
# Managed by AetherFlow v3.2.6 (External Ingress)
<VirtualHost *:80>
    ServerName qui.example.com
    ProxyPreserveHost On
    ProxyRequests Off
    RewriteEngine On
    RewriteCond %{HTTP:Upgrade} =websocket [NC]
    RewriteRule /(.*) ws://127.0.0.1:8376/$1 [P,L]
    ProxyPass / http://127.0.0.1:8376/
    ProxyPassReverse / http://127.0.0.1:8376/
    <Location /qui>
        AuthType Basic
        AuthName \"Restricted Qui\"
        AuthUserFile /etc/apache2/.htpasswd
        Require ip 192.0.2.0/24
    </Location>
</VirtualHost>
";
    fs::write(&int_conf, existing_int).unwrap();
    fs::write(&ext_conf, existing_ext).unwrap();
    fs::write(&en_ext_conf, existing_ext).unwrap();

    try_apply_runner_blueprint_app_config_with_ingress(Some(&root), "qui", 18376, |_| Ok(None))
        .unwrap();

    for path in [&int_conf, &ext_conf, &en_ext_conf] {
        let updated = fs::read_to_string(path).unwrap();
        assert!(
            updated.contains("ws://127.0.0.1:18376/$1"),
            "must update websocket RewriteRule port to 18376 in {}: {updated}",
            path.display()
        );
        assert!(
            updated.contains("ProxyPass / http://127.0.0.1:18376/"),
            "must update ProxyPass port to 18376 in {}: {updated}",
            path.display()
        );
        assert!(
            updated.contains("ProxyPassReverse / http://127.0.0.1:18376/"),
            "must update ProxyPassReverse port to 18376 in {}: {updated}",
            path.display()
        );
        assert!(
            updated.contains("<Location /qui>"),
            "must preserve <Location /qui> block in {}: {updated}",
            path.display()
        );
        assert!(
            updated.contains("AuthType Basic"),
            "must preserve AuthType Basic in {}: {updated}",
            path.display()
        );
        assert!(
            updated.contains("Require ip 192.0.2.0/24"),
            "must preserve Require ip 192.0.2.0/24 in {}: {updated}",
            path.display()
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn blueprint_vhost_rejects_required_directory_target() {
    let root = create_isolated_test_dir("blueprint-vhost-directory");
    let target = root.join("etc/apache2/sites-available/aetherflow-app-qui.conf");
    fs::create_dir_all(&target).unwrap();

    let result = try_apply_runner_blueprint_app_config(Some(&root), "qui", 18376);
    assert!(
        result.is_err(),
        "required managed vhost directory must not be silently skipped: {result:?}"
    );
    assert!(result
        .unwrap_err()
        .to_string()
        .contains(&target.display().to_string()));
    assert!(target.is_dir());
    fs::remove_dir_all(root).unwrap();
}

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

const BLUEPRINT_VHOST_FIXTURE: &str = "<VirtualHost *:80>\n    ServerName sonarr.example.com\n    ProxyPass / http://127.0.0.1:8989/\n    ProxyPassReverse / http://127.0.0.1:8989/\n</VirtualHost>\n";
const BLUEPRINT_APP_CONFIG_FIXTURE: &str = "<Config><Port>8989</Port><BindAddress>127.0.0.1</BindAddress><AuthenticationMethod>Forms</AuthenticationMethod><AnalyticsEnabled>False</AnalyticsEnabled></Config>\n";

#[cfg(unix)]
#[test]
fn blueprint_vhost_failed_late_write_rolls_back_updates_creates_and_deletes() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    for existing_internal in [false, true] {
        let root = create_isolated_test_dir("blueprint-vhost-late-write");
        let app_config = root.join("var/lib/sonarr/config.xml");
        let internal = root.join("etc/apache2/sites-available/aetherflow-app-sonarr.conf");
        let external = root.join("etc/apache2/sites-available/aetherflow-ext-sonarr.conf");
        let enabled = root.join("etc/apache2/sites-enabled/aetherflow-app-sonarr.conf");
        fs::create_dir_all(app_config.parent().unwrap()).unwrap();
        fs::create_dir_all(internal.parent().unwrap()).unwrap();
        fs::create_dir_all(enabled.parent().unwrap()).unwrap();
        fs::write(&app_config, BLUEPRINT_APP_CONFIG_FIXTURE).unwrap();
        fs::set_permissions(&app_config, fs::Permissions::from_mode(0o640)).unwrap();
        if existing_internal {
            fs::write(&internal, BLUEPRINT_VHOST_FIXTURE).unwrap();
            fs::set_permissions(&internal, fs::Permissions::from_mode(0o600)).unwrap();
        }
        fs::write(&external, BLUEPRINT_VHOST_FIXTURE).unwrap();
        fs::set_permissions(&external, fs::Permissions::from_mode(0o640)).unwrap();
        fs::write(&enabled, BLUEPRINT_VHOST_FIXTURE).unwrap();
        let enabled_directory = enabled.parent().unwrap();
        let permissions = fs::metadata(enabled_directory).unwrap().permissions();
        fs::set_permissions(enabled_directory, fs::Permissions::from_mode(0o555)).unwrap();

        let result = try_apply_runner_blueprint_app_config_with_ingress(
            Some(&root),
            "sonarr",
            18989,
            |_| Ok(Some(af_models::AppIngressConfig::default())),
        );
        fs::set_permissions(enabled_directory, permissions).unwrap();
        let error = result.unwrap_err().to_string();

        assert!(
            error.contains("failed to write required Apache vhost"),
            "{error}"
        );
        assert!(error.contains(&enabled.display().to_string()), "{error}");
        assert!(
            error.contains("restored previous blueprint configuration"),
            "{error}"
        );
        assert!(!error.contains("incomplete rollback"), "{error}");
        assert_eq!(
            fs::read_to_string(&app_config).unwrap(),
            BLUEPRINT_APP_CONFIG_FIXTURE
        );
        assert_eq!(
            fs::metadata(app_config).unwrap().permissions().mode() & 0o777,
            0o640
        );
        if existing_internal {
            assert_eq!(
                fs::read_to_string(&internal).unwrap(),
                BLUEPRINT_VHOST_FIXTURE
            );
            assert_eq!(
                fs::metadata(internal).unwrap().permissions().mode() & 0o777,
                0o600
            );
        } else {
            assert!(!internal.exists());
        }
        assert_eq!(
            fs::read_to_string(&external).unwrap(),
            BLUEPRINT_VHOST_FIXTURE
        );
        assert_eq!(
            fs::metadata(external).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(
            fs::read_to_string(enabled).unwrap(),
            BLUEPRINT_VHOST_FIXTURE
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn blueprint_vhost_incomplete_rollback_is_honest_and_continues_other_restores() {
    for previously_existed in [false, true] {
        let root = create_isolated_test_dir("blueprint-vhost-incomplete-rollback");
        let restored = root.join("etc/apache2/sites-available/aetherflow-app-sonarr.conf");
        let blocked = root.join("etc/apache2/sites-available/aetherflow-ext-sonarr.conf");
        fs::create_dir_all(restored.parent().unwrap()).unwrap();
        fs::write(&restored, BLUEPRINT_VHOST_FIXTURE).unwrap();
        if previously_existed {
            fs::write(&blocked, BLUEPRINT_VHOST_FIXTURE).unwrap();
        }
        let mut changes = RunnerBlueprintConfigChanges::new(Some(&root));
        changes
            .write_vhost(&restored, "updated internal config")
            .unwrap();
        changes
            .write_vhost(&blocked, "updated external config")
            .unwrap();
        fs::remove_file(&blocked).unwrap();
        fs::create_dir(&blocked).unwrap();

        let error = changes
            .rollback(PackageExecutorError::VerificationFailed(
                "fixture configtest failure".to_string(),
            ))
            .to_string();

        assert!(error.contains("fixture configtest failure"), "{error}");
        assert!(error.contains("incomplete rollback"), "{error}");
        assert!(error.contains(&blocked.display().to_string()), "{error}");
        assert!(!error.contains("restored previous"), "{error}");
        assert_eq!(
            fs::read_to_string(restored).unwrap(),
            BLUEPRINT_VHOST_FIXTURE
        );
        assert!(blocked.is_dir());
        fs::remove_dir_all(root).unwrap();
    }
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

#[test]
fn gitea_pages_blueprint_config_mutates_addr_and_preserves_env() {
    let root = create_isolated_test_dir("blueprint-gitea-pages-env");
    let env_file = root.join("etc/gitea-pages/gitea-pages.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    fs::write(
        &env_file,
        concat!(
            "GITEA_PAGES_SERVER=http://127.0.0.1:3002\n",
            "GITEA_PAGES_TOKEN=gp-preserve$token\n",
            "GITEA_PAGES_BRANCH=pages\n",
            "GITEA_PAGES_ADDR=127.0.0.1:3003\n",
        ),
    )
    .unwrap();

    try_apply_runner_blueprint_app_config_with_ingress(Some(&root), "gitea-pages", 13003, |_| {
        Ok(None)
    })
    .expect("gitea-pages blueprint_config mutation should succeed");

    let updated = fs::read_to_string(&env_file).unwrap();
    assert!(
        updated.contains("GITEA_PAGES_ADDR=127.0.0.1:13003"),
        "updated={updated}"
    );
    assert!(
        updated.contains("GITEA_PAGES_TOKEN=gp-preserve$token"),
        "updated={updated}"
    );
    assert!(
        updated.contains("GITEA_PAGES_SERVER=http://127.0.0.1:3002"),
        "updated={updated}"
    );
    assert!(
        updated.contains("GITEA_PAGES_BRANCH=pages"),
        "updated={updated}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn mchub_blueprint_config_mutates_bind_and_preserves_env() {
    let root = create_isolated_test_dir("blueprint-mchub-env");
    let env_file = root.join("etc/mchub/mchub.env");
    fs::create_dir_all(env_file.parent().unwrap()).unwrap();
    fs::write(
        &env_file,
        concat!(
            "MCHUB_BIND=127.0.0.1:8099\n",
            "MCHUB_PUBLIC_URL=https://hub.example.test\n",
            "JELLYSEERR_URL=http://127.0.0.1:5055\n",
            "MCHUB_SEERR_WEBHOOK_SECRET=mh-preserve$secret\n",
        ),
    )
    .unwrap();

    try_apply_runner_blueprint_app_config_with_ingress(Some(&root), "mchub", 18099, |_| Ok(None))
        .expect("mchub blueprint_config mutation should succeed");

    let updated = fs::read_to_string(&env_file).unwrap();
    assert!(
        updated.contains("MCHUB_BIND=127.0.0.1:18099"),
        "updated={updated}"
    );
    assert!(
        updated.contains("MCHUB_PUBLIC_URL=https://hub.example.test"),
        "updated={updated}"
    );
    assert!(
        updated.contains("JELLYSEERR_URL=http://127.0.0.1:5055"),
        "updated={updated}"
    );
    assert!(
        updated.contains("MCHUB_SEERR_WEBHOOK_SECRET=mh-preserve$secret"),
        "updated={updated}"
    );

    let _ = fs::remove_dir_all(&root);
}
