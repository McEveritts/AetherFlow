use super::*;

#[test]
fn test_write_file_atomic_rejects_symlink_parent_directory() {
    let dir = temp_test_dir("symlink_parent");
    let real_target_dir = dir.join("real_target");
    fs::create_dir_all(&real_target_dir).unwrap();
    let symlink_parent = dir.join("linked_parent");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real_target_dir, &symlink_parent).unwrap();
        let victim_file = symlink_parent.join("victim.conf");
        let err = write_file_atomic(&victim_file, b"pwned").unwrap_err();
        assert!(
            err.contains("symlink parent directory"),
            "expected symlink parent rejection, got: {}",
            err
        );
        assert!(!real_target_dir.join("victim.conf").exists());
    }
    let _ = fs::remove_dir_all(&dir);
}

fn temp_test_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = env::temp_dir().join(format!("af_mutators_test_{}_{}", prefix, nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_mutate_sqlite_setting_and_sql_ident_validation() {
    let dir = temp_test_dir("sqlite");
    let db_path = dir.join("app.db");

    // Reject SQL injection in table or column identifiers
    assert!(
        mutate_sqlite_setting(&db_path, "Config; DROP TABLE x", "Key", "Value", "k", "v").is_err()
    );

    let changed =
        mutate_sqlite_setting(&db_path, "Config", "Key", "Value", "Port", "17878").unwrap();
    assert!(changed);

    let unchanged =
        mutate_sqlite_setting(&db_path, "Config", "Key", "Value", "Port", "17878").unwrap();
    assert!(!unchanged);

    let updated =
        mutate_sqlite_setting(&db_path, "Config", "Key", "Value", "Port", "17879").unwrap();
    assert!(updated);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn test_md5_and_qbittorrent_pbkdf2() {
    assert_eq!(
        master_ha1("alice", "secret").unwrap(),
        "6bd888770befc89c83a914b36f95b87f"
    );

    let hash_str = generate_qbittorrent_pbkdf2("correcthorsebatterystaple");
    assert!(hash_str.starts_with("\"@ByteArray("));
    assert!(hash_str.ends_with(")\""));
    let inner = &hash_str[12..hash_str.len() - 2];
    let (salt_b64, dk_b64) = inner.split_once(':').unwrap();
    let salt = BASE64_STD.decode(salt_b64).unwrap();
    let dk = BASE64_STD.decode(dk_b64).unwrap();
    assert_eq!(salt.len(), 16);
    assert_eq!(dk.len(), 64);
}

static TEST_ENV_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

#[tokio::test]
async fn test_afmp004_service_jellyfin_blueprint_preserves_operator_remote_access_and_known_proxies(
) {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let dir = temp_test_dir("afmp004-jellyfin-service");
    for subdir in [
        "etc/jellyfin",
        "etc/apache2/sites-available",
        "var/lib/aetherflow",
    ] {
        fs::create_dir_all(dir.join(subdir)).unwrap();
    }
    let net_xml = dir.join("etc/jellyfin/network.xml");
    let retained_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<NetworkConfiguration xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <InternalHttpPort>8096</InternalHttpPort>
  <PublicHttpPort>8096</PublicHttpPort>
  <EnableIPV4>true</EnableIPV4>
  <EnableRemoteAccess>false</EnableRemoteAccess>
  <KnownProxies><string>10.20.30.40</string></KnownProxies>
</NetworkConfiguration>
"#;
    fs::write(&net_xml, retained_xml).unwrap();
    fs::write(dir.join("hosts"), "127.0.0.1 localhost\n").unwrap();
    let db_path = dir.join("var/lib/aetherflow/aetherflow.sqlite");

    let prev_fs_root = std::env::var_os("AETHERFLOW_FS_ROOT");
    let prev_cfg_root = std::env::var_os("AETHERFLOW_CONFIG_ROOT");
    let prev_af_db = std::env::var_os("AF_DB_PATH");
    let prev_db = std::env::var_os("DB_PATH");
    let prev_aether_db = std::env::var_os("AETHERFLOW_DB_PATH");
    let prev_hosts = std::env::var_os("AETHERFLOW_HOSTS_FILE");
    let prev_sock = std::env::var_os("AETHERFLOW_RUNNER_SOCK");

    std::env::set_var("AETHERFLOW_FS_ROOT", &dir);
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &dir);
    std::env::set_var("AF_DB_PATH", &db_path);
    std::env::set_var("DB_PATH", &db_path);
    std::env::set_var("AETHERFLOW_DB_PATH", &db_path);
    std::env::set_var("AETHERFLOW_HOSTS_FILE", dir.join("hosts"));
    std::env::set_var("AETHERFLOW_RUNNER_SOCK", dir.join("absent.sock"));

    af_db::init_db().unwrap();
    let res = apply_blueprint_app_config_admitted("jellyfin", 18096).await;

    for (key, prev) in [
        ("AETHERFLOW_FS_ROOT", prev_fs_root),
        ("AETHERFLOW_CONFIG_ROOT", prev_cfg_root),
        ("AF_DB_PATH", prev_af_db),
        ("DB_PATH", prev_db),
        ("AETHERFLOW_DB_PATH", prev_aether_db),
        ("AETHERFLOW_HOSTS_FILE", prev_hosts),
        ("AETHERFLOW_RUNNER_SOCK", prev_sock),
    ] {
        match prev {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    res.unwrap();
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

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn test_afmp_sol_001_service_vhost_sync_preserves_apache_access_policy() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let dir = temp_test_dir("afmp-sol-001-service-apache");
    let sites_avail = dir.join("etc/apache2/sites-available");
    let sites_en = dir.join("etc/apache2/sites-enabled");
    fs::create_dir_all(&sites_avail).unwrap();
    fs::create_dir_all(&sites_en).unwrap();
    fs::create_dir_all(dir.join("var/lib/aetherflow")).unwrap();
    fs::write(dir.join("hosts"), "127.0.0.1 localhost\n").unwrap();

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

    let prev_fs_root = std::env::var_os("AETHERFLOW_FS_ROOT");
    let prev_cfg_root = std::env::var_os("AETHERFLOW_CONFIG_ROOT");
    std::env::set_var("AETHERFLOW_FS_ROOT", &dir);
    std::env::set_var("AETHERFLOW_CONFIG_ROOT", &dir);

    let sync_res = sync_apache_app_vhost("qui", 18376, "qui.aether.local", "qui.example.com", true);

    for (key, prev) in [
        ("AETHERFLOW_FS_ROOT", prev_fs_root),
        ("AETHERFLOW_CONFIG_ROOT", prev_cfg_root),
    ] {
        match prev {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }

    assert!(sync_res.unwrap());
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

    let _ = fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn test_reconcile_and_sync_dns_separates_hosts_loopback_and_provider_lan_ip() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let scratch_dir =
        env::temp_dir().join(format!("af-mutators-dns-test-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&scratch_dir).unwrap();

    let hosts_file = scratch_dir.join("hosts");
    fs::write(&hosts_file, "127.0.0.1 localhost\n").unwrap();
    let dnsmasq_dir = scratch_dir.join("dnsmasq.d");
    fs::create_dir_all(&dnsmasq_dir).unwrap();
    let pihole_dir = scratch_dir.join("pihole");
    fs::create_dir_all(&pihole_dir).unwrap();

    env::set_var("AF_HOSTS_FILE", hosts_file.to_string_lossy().as_ref());
    env::set_var(
        "AETHERFLOW_DNSMASQ_DIR",
        dnsmasq_dir.to_string_lossy().as_ref(),
    );
    env::set_var(
        "AETHERFLOW_PIHOLE_DIR",
        pihole_dir.to_string_lossy().as_ref(),
    );
    env::set_var("AETHERFLOW_LAN_IP", "192.168.1.150");

    let domains = vec![
        "sonarr.aether.local".to_string(),
        "media.example.com".to_string(),
    ];

    // Run reconcile
    reconcile_local_dns_domains(&domains).await.unwrap();

    // 1. /etc/hosts must contain 127.0.0.1 and sonarr.aether.local, but NOT media.example.com or 192.168.1.150
    let hosts_content = fs::read_to_string(&hosts_file).unwrap();
    assert!(hosts_content.contains("127.0.0.1\tsonarr.aether.local"));
    assert!(!hosts_content.contains("media.example.com"));
    assert!(!hosts_content.contains("192.168.1.150"));

    // 2. dnsmasq must contain LAN IP 192.168.1.150 and both domains, but not 127.0.0.1
    let dnsmasq_conf = fs::read_to_string(dnsmasq_dir.join("aetherflow.conf")).unwrap();
    assert!(dnsmasq_conf.contains("address=/sonarr.aether.local/192.168.1.150"));
    assert!(dnsmasq_conf.contains("address=/media.example.com/192.168.1.150"));
    assert!(!dnsmasq_conf.contains("127.0.0.1"));

    // 3. Pi-hole custom.list must contain LAN IP 192.168.1.150 and both domains
    let pihole_list = fs::read_to_string(pihole_dir.join("custom.list")).unwrap();
    assert!(pihole_list.contains("192.168.1.150 sonarr.aether.local # aetherflow-managed"));
    assert!(pihole_list.contains("192.168.1.150 media.example.com # aetherflow-managed"));
    assert!(!pihole_list.contains("127.0.0.1"));

    // Test remove_dns_provider_domain
    remove_dns_provider_domain("sonarr.aether.local").unwrap();
    let pihole_after_rm = fs::read_to_string(pihole_dir.join("custom.list")).unwrap();
    assert!(!pihole_after_rm.contains("sonarr.aether.local"));
    assert!(pihole_after_rm.contains("media.example.com"));

    env::remove_var("AF_HOSTS_FILE");
    env::remove_var("AETHERFLOW_DNSMASQ_DIR");
    env::remove_var("AETHERFLOW_PIHOLE_DIR");
    env::remove_var("AETHERFLOW_LAN_IP");
    let _ = fs::remove_dir_all(&scratch_dir);
}

#[tokio::test]
async fn test_untrimmed_or_invalid_lan_ip_fails_closed_without_modifications() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let scratch_dir = env::temp_dir().join(format!(
        "af-mutators-invalid-lan-ip-{}",
        uuid::Uuid::new_v4()
    ));
    fs::create_dir_all(&scratch_dir).unwrap();

    let hosts_file = scratch_dir.join("hosts");
    fs::write(&hosts_file, "127.0.0.1 localhost\n").unwrap();
    let dnsmasq_dir = scratch_dir.join("dnsmasq.d");
    fs::create_dir_all(&dnsmasq_dir).unwrap();
    let pihole_dir = scratch_dir.join("pihole");
    fs::create_dir_all(&pihole_dir).unwrap();
    let initial_custom_list = "192.168.1.10 existing.local # aetherflow-managed\n";
    fs::write(pihole_dir.join("custom.list"), initial_custom_list).unwrap();

    env::set_var("AF_HOSTS_FILE", hosts_file.to_string_lossy().as_ref());
    env::set_var(
        "AETHERFLOW_DNSMASQ_DIR",
        dnsmasq_dir.to_string_lossy().as_ref(),
    );
    env::set_var(
        "AETHERFLOW_PIHOLE_DIR",
        pihole_dir.to_string_lossy().as_ref(),
    );

    let invalid_ips = [
        " 192.168.1.50 ",
        "192.168.1.50\nmalicious",
        "192.168.1.50\r\nmalicious",
        "192.168.1.50 ",
        " 192.168.1.50",
        "invalid-ip",
        "",
    ];

    let test_domains = vec!["app.aether.local".to_string()];

    for bad_ip in invalid_ips {
        env::set_var("AETHERFLOW_LAN_IP", bad_ip);

        assert!(
            detect_lan_ip_strict().is_err(),
            "detect_lan_ip_strict must fail for {bad_ip:?}"
        );

        let sync_res = sync_local_dns_domains(&test_domains).await;
        assert!(
            sync_res.is_err(),
            "sync_local_dns_domains must fail closed for {bad_ip:?}"
        );

        let rec_res = reconcile_local_dns_domains(&test_domains).await;
        assert!(
            rec_res.is_err(),
            "reconcile_local_dns_domains must fail closed for {bad_ip:?}"
        );

        // Verify files were not modified
        let hosts_cur = fs::read_to_string(&hosts_file).unwrap();
        assert_eq!(
            hosts_cur, "127.0.0.1 localhost\n",
            "hosts file must remain untouched for {bad_ip:?}"
        );

        assert!(
            !dnsmasq_dir.join("aetherflow.conf").exists(),
            "dnsmasq must not be created"
        );
        assert!(
            !dnsmasq_dir.join("aetherflow-local.conf").exists(),
            "dnsmasq must not be created"
        );

        let pihole_cur = fs::read_to_string(pihole_dir.join("custom.list")).unwrap();
        assert_eq!(
            pihole_cur, initial_custom_list,
            "custom.list must remain untouched for {bad_ip:?}"
        );
    }

    env::remove_var("AF_HOSTS_FILE");
    env::remove_var("AETHERFLOW_DNSMASQ_DIR");
    env::remove_var("AETHERFLOW_PIHOLE_DIR");
    env::remove_var("AETHERFLOW_LAN_IP");
    let _ = fs::remove_dir_all(&scratch_dir);
}

#[tokio::test]
async fn test_round8_save_master_credentials_preserves_legacy_on_primary_write_failure() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let scratch_dir = env::temp_dir().join(format!("af_r8_master_creds_{}", uuid::Uuid::new_v4()));
    let legacy_file = scratch_dir.join("opt/AetherFlow/backend/data/.master.creds");
    fs::create_dir_all(legacy_file.parent().unwrap()).unwrap();
    fs::write(&legacy_file, b"legacy-must-survive\n").unwrap();

    // Block primary `/var/lib/aetherflow/.master.creds` by making parent `/var/lib/aetherflow` a regular file.
    let blocked_dir = scratch_dir.join("var/lib/aetherflow");
    fs::create_dir_all(blocked_dir.parent().unwrap()).unwrap();
    fs::write(&blocked_dir, b"blocking-regular-file").unwrap();

    env::set_var("AETHERFLOW_CONFIG_ROOT", &scratch_dir);
    env::remove_var("AETHERFLOW_MASTER_CREDS_FILE");
    env::set_var("AES_MASTER_KEY", "d".repeat(64));
    let _ = af_db::init_aes_key();

    let err_res = save_master_credentials("admin", "R8StrongPass!");
    assert!(err_res.is_err(), "primary write failure must return error");
    assert_eq!(
        fs::read_to_string(&legacy_file).unwrap(),
        "legacy-must-survive\n",
        "legacy .master.creds must NOT be unlinked when primary write fails"
    );

    // Fix `/var/lib/aetherflow` into a real directory and verify primary write + legacy unlink succeed.
    fs::remove_file(&blocked_dir).unwrap();
    fs::create_dir_all(&blocked_dir).unwrap();
    save_master_credentials("admin", "R8StrongPass!").expect("primary write should succeed");
    assert!(blocked_dir.join(".master.creds").is_file());
    assert!(
        !legacy_file.exists(),
        "legacy .master.creds must be unlinked once all primary writes succeed"
    );

    env::remove_var("AETHERFLOW_CONFIG_ROOT");
    let _ = fs::remove_dir_all(&scratch_dir);
}

#[tokio::test]
async fn test_detect_lan_ip_strict_and_dnsmasq_consolidation_with_pihole_v6() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    env::remove_var("AETHERFLOW_LAN_IP");
    let detected = detect_lan_ip_strict().expect("detect_lan_ip_strict succeeds when unset");
    assert!(detected.parse::<std::net::Ipv4Addr>().is_ok());

    let scratch_dir = temp_test_dir("dns-consolidate");
    let hosts_file = scratch_dir.join("hosts");
    let dnsmasq_dir = scratch_dir.join("dnsmasq.d");
    let pihole_dir = scratch_dir.join("pihole");
    fs::create_dir_all(&dnsmasq_dir).unwrap();
    fs::create_dir_all(&pihole_dir).unwrap();
    fs::write(&hosts_file, "127.0.0.1 localhost\n").unwrap();
    fs::write(
        dnsmasq_dir.join("aetherflow-local.conf"),
        "address=/legacy.aether.local/192.168.1.10\n",
    )
    .unwrap();
    fs::write(
        dnsmasq_dir.join("aetherflow-local-dns.conf"),
        "address=/legacy2.aether.local/192.168.1.10\n",
    )
    .unwrap();
    fs::write(
        pihole_dir.join("pihole.toml"),
        "[dns]\n  upstreams = [\"1.1.1.1\"]\n  hosts = [\n    \"192.168.1.20 manual.lan\"\n  ]\n",
    )
    .unwrap();

    env::set_var("AF_HOSTS_FILE", &hosts_file);
    env::set_var("AETHERFLOW_DNSMASQ_DIR", &dnsmasq_dir);
    env::set_var("AETHERFLOW_PIHOLE_DIR", &pihole_dir);
    env::set_var("AETHERFLOW_LAN_IP", "192.168.1.77");

    sync_local_dns_domains(&["radarr.aether.local".to_string()])
        .await
        .unwrap();

    assert!(!dnsmasq_dir.join("aetherflow-local.conf").exists());
    assert!(!dnsmasq_dir.join("aetherflow-local-dns.conf").exists());
    let canonical = fs::read_to_string(dnsmasq_dir.join("05-aetherflow-dns.conf")).unwrap();
    assert!(canonical.contains("address=/radarr.aether.local/192.168.1.77"));
    assert!(canonical.contains("address=/legacy.aether.local/192.168.1.77"));
    assert!(canonical.contains("address=/legacy2.aether.local/192.168.1.77"));

    let custom_list = fs::read_to_string(pihole_dir.join("custom.list")).unwrap();
    assert!(custom_list.contains("192.168.1.77 radarr.aether.local"));

    let pihole_toml = fs::read_to_string(pihole_dir.join("pihole.toml")).unwrap();
    assert!(pihole_toml.contains("\"192.168.1.20 manual.lan\""));
    assert!(pihole_toml.contains("\"192.168.1.77 radarr.aether.local\""));

    env::remove_var("AF_HOSTS_FILE");
    env::remove_var("AETHERFLOW_DNSMASQ_DIR");
    env::remove_var("AETHERFLOW_PIHOLE_DIR");
    env::remove_var("AETHERFLOW_LAN_IP");
    let _ = fs::remove_dir_all(&scratch_dir);
}

#[tokio::test]
async fn test_remove_apache_app_vhost_cleans_managed_files_and_dangling_symlinks_only() {
    let _env_guard = TEST_ENV_LOCK.lock().await;
    let dir = temp_test_dir("remove-apache-vhost");
    let sites_avail = dir.join("etc/apache2/sites-available");
    let sites_en = dir.join("etc/apache2/sites-enabled");
    fs::create_dir_all(&sites_avail).unwrap();
    fs::create_dir_all(&sites_en).unwrap();

    // Managed vhosts for sonarr (regular files + active symlinks + dangling le-ssl symlink)
    let sonarr_app_avail = sites_avail.join("aetherflow-app-sonarr.conf");
    let sonarr_app_en = sites_en.join("aetherflow-app-sonarr.conf");
    let sonarr_ext_avail = sites_avail.join("aetherflow-ext-sonarr.conf");
    let sonarr_ext_en = sites_en.join("aetherflow-ext-sonarr.conf");
    let sonarr_ssl_avail = sites_avail.join("aetherflow-ext-sonarr-le-ssl.conf");
    let sonarr_ssl_en = sites_en.join("aetherflow-ext-sonarr-le-ssl.conf");

    fs::write(&sonarr_app_avail, "<VirtualHost *:80></VirtualHost>\n").unwrap();
    fs::write(&sonarr_ext_avail, "<VirtualHost *:80></VirtualHost>\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-app-sonarr.conf",
            &sonarr_app_en,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-ext-sonarr.conf",
            &sonarr_ext_en,
        )
        .unwrap();
        // Dangling symlink (target does not exist in sites-available)
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-ext-sonarr-le-ssl.conf",
            &sonarr_ssl_en,
        )
        .unwrap();
    }

    // Legacy sonarr.conf and another app's vhosts must be preserved
    let legacy_avail = sites_avail.join("sonarr.conf");
    let legacy_en = sites_en.join("sonarr.conf");
    let radarr_app_avail = sites_avail.join("aetherflow-app-radarr.conf");
    let radarr_app_en = sites_en.join("aetherflow-app-radarr.conf");
    let radarr_ext_avail = sites_avail.join("aetherflow-ext-radarr.conf");
    let radarr_ext_en = sites_en.join("aetherflow-ext-radarr.conf");

    fs::write(&legacy_avail, "# legacy sonarr vhost\n").unwrap();
    fs::write(&radarr_app_avail, "# radarr internal\n").unwrap();
    fs::write(&radarr_ext_avail, "# radarr external\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("../sites-available/sonarr.conf", &legacy_en).unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-app-radarr.conf",
            &radarr_app_en,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            "../sites-available/aetherflow-ext-radarr.conf",
            &radarr_ext_en,
        )
        .unwrap();
    }

    // Also stage an alias package ("transmission-daemon" -> "transmission")
    let tx_avail = sites_avail.join("aetherflow-app-transmission.conf");
    let tx_en = sites_en.join("aetherflow-app-transmission.conf");
    fs::write(&tx_avail, "# transmission internal\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        "../sites-available/aetherflow-app-transmission.conf",
        &tx_en,
    )
    .unwrap();

    let prev_fs_root = env::var_os("AETHERFLOW_FS_ROOT");
    let prev_cfg_root = env::var_os("AETHERFLOW_CONFIG_ROOT");
    env::set_var("AETHERFLOW_FS_ROOT", &dir);
    env::remove_var("AETHERFLOW_CONFIG_ROOT");

    let remove_sonarr = remove_apache_app_vhost("sonarr").await;
    let remove_sonarr_again = remove_apache_app_vhost("sonarr").await;
    let remove_tx_alias = remove_apache_app_vhost("transmission-daemon").await;
    let remove_unknown = remove_apache_app_vhost("not-in-catalog-app").await;

    // Dangling-symlink-only case (no sites-available file present)
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        "../sites-available/aetherflow-ext-sonarr-le-ssl.conf",
        &sonarr_ssl_en,
    )
    .unwrap();
    let remove_dangling_only = remove_apache_app_vhost("sonarr").await;

    // Missing apache2 dirs under isolated AETHERFLOW_FS_ROOT returns Ok(()) cleanly
    let empty_dir = temp_test_dir("remove-apache-vhost-empty");
    env::set_var("AETHERFLOW_FS_ROOT", &empty_dir);
    let remove_no_dirs = remove_apache_app_vhost("sonarr").await;

    for (key, prev) in [
        ("AETHERFLOW_FS_ROOT", prev_fs_root),
        ("AETHERFLOW_CONFIG_ROOT", prev_cfg_root),
    ] {
        match prev {
            Some(v) => env::set_var(key, v),
            None => env::remove_var(key),
        }
    }

    remove_sonarr.unwrap();
    remove_sonarr_again.unwrap();
    remove_tx_alias.unwrap();
    remove_unknown.unwrap();
    remove_dangling_only.unwrap();
    remove_no_dirs.unwrap();

    for removed in [
        &sonarr_app_avail,
        &sonarr_app_en,
        &sonarr_ext_avail,
        &sonarr_ext_en,
        &sonarr_ssl_avail,
        &sonarr_ssl_en,
        &tx_avail,
        &tx_en,
    ] {
        assert!(
            matches!(
                fs::symlink_metadata(removed),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound
            ),
            "expected {} to be removed",
            removed.display()
        );
    }

    assert_eq!(
        fs::read_to_string(&legacy_avail).unwrap(),
        "# legacy sonarr vhost\n"
    );
    assert!(fs::symlink_metadata(&legacy_en).is_ok());
    assert_eq!(
        fs::read_to_string(&radarr_app_avail).unwrap(),
        "# radarr internal\n"
    );
    assert_eq!(
        fs::read_to_string(&radarr_ext_avail).unwrap(),
        "# radarr external\n"
    );
    assert!(fs::symlink_metadata(&radarr_app_en).is_ok());
    assert!(fs::symlink_metadata(&radarr_ext_en).is_ok());

    let _ = fs::remove_dir_all(&dir);
    let _ = fs::remove_dir_all(&empty_dir);
}
