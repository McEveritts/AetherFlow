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

static TEST_ENV_LOCK: Lazy<tokio::sync::Mutex<()>> = Lazy::new(|| tokio::sync::Mutex::new(()));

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
