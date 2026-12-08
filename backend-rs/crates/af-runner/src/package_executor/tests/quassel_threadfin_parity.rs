use super::*;

#[test]
fn test_threadfin_recipe_verifies_pinned_digests_tamper_arch_and_https_fail_closed() {
    let recipe = get_declarative_recipe("threadfin").expect("threadfin recipe must exist");
    recipe
        .validate()
        .expect("threadfin recipe must validate cleanly");

    // Ensure no ResolveGitHubReleaseTag step or unverified latest download exists in threadfin
    let mut found_download_step = false;
    for step in recipe
        .install_steps
        .iter()
        .chain(recipe.update_steps.iter())
    {
        assert!(
            !matches!(step, DeclarativeStep::ResolveGitHubReleaseTag { .. }),
            "threadfin must use pinned release 1.2.37 rather than unverified latest release lookup"
        );
        if let DeclarativeStep::DownloadBinary {
            url_template,
            arch_map,
            verification,
            ..
        } = step
        {
            found_download_step = true;
            assert_eq!(
                    url_template,
                    "https://github.com/Threadfin/Threadfin/releases/download/{{VERSION}}/{{ARCH_ASSET}}"
                );
            assert_eq!(arch_map.amd64, "Threadfin_linux_amd64_glibc_2.31_compat");
            assert_eq!(arch_map.arm64, "Threadfin_linux_arm64");
            let arch_digests = verification
                .arch_sha256
                .as_ref()
                .expect("threadfin must pin per-architecture SHA-256 digests");
            assert_eq!(arch_digests.amd64, THREADFIN_AMD64_COMPAT_SHA256);
            assert_eq!(arch_digests.arm64, THREADFIN_ARM64_SHA256);
            assert_eq!(arch_digests.armhf.as_deref(), Some(THREADFIN_ARMHF_SHA256));
            assert!(verification.require_elf_magic);
        }
    }
    assert!(found_download_step);

    // Also confirm the plain amd64 upstream digest constant matches official 1.2.37 metadata
    assert_eq!(
        THREADFIN_AMD64_PLAIN_SHA256,
        "19183013ec8da826e556bde3b511d9f93b9269f6d7eddd78a9df128529f45e4e"
    );

    let root = create_isolated_test_dir("threadfin-verify");
    let bin_path = root.join("Threadfin_linux_amd64_compat");

    // 1. Construct a valid x86_64 ELF binary (EM_X86_64 = 62) and verify arch_sha256 matching
    let amd64_elf = create_mock_elf_payload_for_arch(4096, 62);
    let amd64_sha = hex::encode(Sha256::digest(&amd64_elf));
    let arm64_elf = create_mock_elf_payload_for_arch(4096, 183);
    let arm64_sha = hex::encode(Sha256::digest(&arm64_elf));

    let policy = ArtifactVerificationPolicy {
        min_size_bytes: 2048,
        max_size_bytes: 1024 * 1024,
        expected_sha256: None,
        arch_sha256: Some(ArchAssetMap {
            amd64: amd64_sha.clone(),
            arm64: arm64_sha.clone(),
            armhf: Some(THREADFIN_ARMHF_SHA256.to_string()),
        }),
        require_gzip_magic: false,
        require_elf_magic: true,
    };

    fs::write(&bin_path, &amd64_elf).unwrap();
    let verified_sha = verify_artifact_file_for_arch(&bin_path, &policy, Some("amd64")).unwrap();
    assert_eq!(verified_sha, amd64_sha);

    // 2. Digest tamper must fail closed with ArtifactVerification error
    let mut tampered = amd64_elf.clone();
    tampered[100] ^= 0xff;
    fs::write(&bin_path, &tampered).unwrap();
    let tamper_err = verify_artifact_file_for_arch(&bin_path, &policy, Some("amd64")).unwrap_err();
    assert!(matches!(
        tamper_err,
        PackageExecutorError::ArtifactVerification(_)
    ));
    assert!(tamper_err.to_string().contains("SHA-256 mismatch"));

    // 3. Wrong architecture ELF header (e.g. arm64 binary supplied on amd64 host even if hash matches) must fail closed
    fs::write(&bin_path, &arm64_elf).unwrap();
    let wrong_arch_policy = ArtifactVerificationPolicy {
        arch_sha256: Some(ArchAssetMap {
            amd64: arm64_sha.clone(), // pretend digest matched so ELF header check is tested directly
            arm64: arm64_sha,
            armhf: Some(THREADFIN_ARMHF_SHA256.to_string()),
        }),
        ..policy.clone()
    };
    let arch_err =
        verify_artifact_file_for_arch(&bin_path, &wrong_arch_policy, Some("amd64")).unwrap_err();
    assert!(matches!(
        arch_err,
        PackageExecutorError::ArtifactVerification(_)
    ));
    assert!(arch_err.to_string().contains("ELF architecture mismatch"));

    // 4. Unsupported architecture in ArchAssetMap::resolve must fail closed
    assert!(ArchAssetMap {
        amd64: "a".to_string(),
        arm64: "b".to_string(),
        armhf: Some("c".to_string()),
    }
    .resolve("riscv64")
    .is_none());

    // 5. Non-HTTPS URL in DownloadBinary must fail validation closed
    let insecure_http_step = DeclarativeStep::DownloadBinary {
        url_template:
            "http://github.com/Threadfin/Threadfin/releases/download/1.2.37/{{ARCH_ASSET}}"
                .to_string(),
        arch_map: ArchAssetMap {
            amd64: "Threadfin_linux_amd64_compat".to_string(),
            arm64: "Threadfin_linux_arm64".to_string(),
            armhf: Some("Threadfin_linux_arm_v7".to_string()),
        },
        dest_path: "/usr/local/bin/threadfin".to_string(),
        mode: 0o755,
        verification: policy,
        progress_pct: 50,
        description: "insecure http".to_string(),
    };
    let http_err = validate_step(&insecure_http_step).unwrap_err();
    assert!(matches!(
        http_err,
        PackageExecutorError::SecurityViolation(_)
    ));
    assert!(http_err.to_string().contains("https://"));

    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn test_sol_02_lock_finalization_failure_rolls_back_mutated_config_and_preserves_old_receipt()
{
    use std::os::unix::fs::PermissionsExt;
    let _serial = TEST_EXECUTION_SERIALIZER.lock().await;
    let root = create_isolated_test_dir("sol-02-lock-finalization");
    let env_cfg = PackageExecutionEnv::isolated(&root);

    let netdata_conf = root.join("etc/netdata/netdata.conf");
    fs::create_dir_all(netdata_conf.parent().unwrap()).unwrap();
    fs::write(&netdata_conf, "OLD OPERATOR CONFIG\n").unwrap();

    let install_dir = root.join("install");
    fs::create_dir_all(&install_dir).unwrap();
    let lock_file = install_dir.join(".netdata.lock");
    fs::write(&lock_file, "OLD RECEIPT\n").unwrap();

    // Pre-create .af-package-executor.flock while `install` is still writable so flock
    // acquisition can open the existing inode, then set `install` to 0o555 so creating
    // `.netdata.lock.bak-af.*` or `.netdata.lock.af-tmp-*` fails with EACCES.
    {
        let _guard = CrossProcessLockGuard::try_acquire(&env_cfg, "netdata").unwrap();
    }
    fs::set_permissions(&install_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let recipe = DeclarativePackageRecipe {
        package_id: "netdata".to_string(),
        label: "Netdata".to_string(),
        default_port: 19999,
        service_name: "netdata".to_string(),
        lock_file: "/install/.netdata.lock".to_string(),
        apply_systemd_sandbox: false,
        install_steps: Vec::new(),
        update_steps: vec![DeclarativeStep::WriteTemplateFile {
            path: "/etc/netdata/netdata.conf".to_string(),
            content_template: "NEW CONFIG\n".to_string(),
            mode: 0o644,
            overwrite: true,
            owner: None,
            group: None,
            progress_pct: 50,
            description: "Updating netdata.conf...".to_string(),
        }],
        remove_steps: Vec::new(),
    };

    let executor = DeclarativePackageExecutor::with_runner(env_cfg, MockCommandRunner::default());
    let res = executor
        .execute_recipe(
            &recipe,
            PackageAction::Update,
            CancellationToken::new(),
            |_| {},
        )
        .await;

    // Restore 0o755 on `install` before asserting so test cleanup always succeeds
    fs::set_permissions(&install_dir, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(
        res.is_err(),
        "lock finalization failure on read-only /install must return Err"
    );
    assert_eq!(
        fs::read_to_string(&netdata_conf).unwrap(),
        "OLD OPERATOR CONFIG\n",
        "mutated config must be rolled back when lock receipt persistence fails"
    );
    assert_eq!(
        fs::read_to_string(&lock_file).unwrap(),
        "OLD RECEIPT\n",
        "existing lock receipt must remain intact when lock finalization fails"
    );

    let _ = fs::remove_dir_all(&root);
}
