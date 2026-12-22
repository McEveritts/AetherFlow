use super::*;

struct BarrierConfig {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

struct ScriptedGrantRunner {
    inner: Arc<FakePeerRunner>,
    write_grant_barrier: StdMutex<Option<BarrierConfig>>,
    write_grant_calls: AtomicUsize,
}

impl ScriptedGrantRunner {
    fn new(inner: Arc<FakePeerRunner>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            write_grant_barrier: StdMutex::new(None),
            write_grant_calls: AtomicUsize::new(0),
        })
    }

    fn arm_next_write_grant_barrier(&self) -> (Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.write_grant_barrier.lock().unwrap() = Some(BarrierConfig {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        (entered, release)
    }

    fn write_grant_calls(&self) -> usize {
        self.write_grant_calls.load(Ordering::SeqCst)
    }
}

impl PeerRunner for ScriptedGrantRunner {
    fn dispatch<'a>(
        &'a self,
        req: &'a PeerNetworkRequest,
    ) -> BoxFuture<'a, Result<PeerNetworkResponse, PeerNetworkError>> {
        Box::pin(async move {
            if let PeerNetworkRequest::WriteCredential {
                slot: PeerCredentialSlot::GrantToken,
                ..
            } = req
            {
                self.write_grant_calls.fetch_add(1, Ordering::SeqCst);
                let barrier = self.write_grant_barrier.lock().unwrap().take();
                if let Some(cfg) = barrier {
                    cfg.entered.notify_waiters();
                    cfg.release.notified().await;
                }
            }
            self.inner.dispatch(req).await
        })
    }
}

fn build_runtime_with_mgmt_override(
    name: &str,
    db_conn: Arc<StdMutex<Connection>>,
    runner: Arc<dyn PeerRunner>,
    public_transport: Arc<dyn PublicPairingTransport>,
    clock: &Arc<FakeClock>,
    bind_listener: bool,
    mgmt_router: Option<axum::Router>,
) -> Arc<PeerRuntime> {
    let (revocation_tx, _) = broadcast::channel(64);
    Arc::new(PeerRuntime {
        db: PeerDb::Isolated(db_conn),
        runner,
        storage_runner: Arc::new(crate::peers::storage_tests::FakePeerStorageRunner::new()),
        mount_health: crate::peers::storage::MountHealthTracker::new(),
        transcode_runner: Arc::new(crate::peers::transcode_tests::FakePeerTranscodeRunner::new()),
        transcode_state: Arc::new(crate::peers::transcode::TranscodeRuntimeState::new()),
        public_transport,
        revocation_tx,
        pairing_rate_limiter: crate::peers::pairing::PairingRateLimiter::new(
            crate::peers::pairing::PAIRING_RATE_LIMIT_PER_MIN,
            Duration::from_secs(60),
        ),
        attempt_locks: KeyedAsyncLockPool::new(),
        link_locks: KeyedAsyncLockPool::new(),
        link_semaphores: StdMutex::new(HashMap::new()),
        link_ws_semaphores: StdMutex::new(HashMap::new()),
        tunnel_clients: StdMutex::new(HashMap::new()),
        proxy_tunnel_clients: StdMutex::new(HashMap::new()),
        listener_state: TokioMutex::new(None),
        health_shutdown: TokioMutex::new(None),
        clock: clock.as_fn(),
        monotonic_clock: clock.as_monotonic_fn(),
        lock_wait_timeout: PEER_LOCK_WAIT_TIMEOUT,
        listen_port: 0,
        max_conn_per_link: 64,
        max_ws_per_link: 16,
        proxy_header_timeout: Duration::from_secs(30),
        rtt_warn_ms: 25.0,
        server_name_override: Some(name.to_string()),
        version_override: Some("4.0.0-p5-test".to_string()),
        tunnel_binding: TunnelTransportBinding::LoopbackFixture,
        tunnel_request_timeout: Duration::from_secs(3),
        tunnel_port_overrides: RwLock::new(HashMap::new()),
        bind_listener_in_handlers: bind_listener,
        management_router_override: mgmt_router,
        allowed_fs_roots_override: None,
        interface_index_override: RwLock::new(None),
    })
}

fn all_grant_token_slots(runner: &FakePeerRunner) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = runner
        .state
        .lock()
        .unwrap()
        .credentials
        .iter()
        .filter(|((slot, _), _)| *slot == PeerCredentialSlot::GrantToken)
        .map(|((_, id), val)| (id.clone(), val.clone()))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

#[tokio::test]
async fn concurrent_grant_receipt_synchronizes_with_link_revocation_cleanup_without_deadlock() {
    // ── Sub-case 1: Grant receipt acquires `link_lock` first, concurrent admin link delete waits
    //    and deletes BOTH LinkToken and the staged GrantToken slot.
    {
        let (ip_a, ip_b) = next_loopback_pair();
        let clock = FakeClock::new(1_804_300_000);
        let pk_a = fixture_wg_pubkey(207);
        let pk_b = fixture_wg_pubkey(208);

        let base_runner_a = FakePeerRunner::new(pk_a.clone(), ip_a, 51821);
        let base_runner_b = FakePeerRunner::new(pk_b.clone(), ip_b, 51821);
        let runner_b = ScriptedGrantRunner::new(Arc::clone(&base_runner_b));

        let db_a = open_isolated_peer_db();
        let db_b = open_isolated_peer_db();

        let rt_b = build_runtime_with_mgmt_override(
            "sync-del-b",
            Arc::clone(&db_b),
            Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
            Arc::new(UnreachablePublicTransport),
            &clock,
            true,
            None,
        );
        let rt_a = build_runtime_with_mgmt_override(
            "sync-del-a",
            Arc::clone(&db_a),
            Arc::clone(&base_runner_a) as Arc<dyn PeerRunner>,
            Arc::new(RouterPublicTransport {
                target_runtime: Arc::clone(&rt_b),
                client_ip: SocketAddr::from(([198, 51, 100, 44], 45203)),
            }),
            &clock,
            true,
            None,
        );

        let (a_link_id, b_link_id, _) =
            pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "sync-del-b").await;

        let (entered, release) = runner_b.arm_next_write_grant_barrier();

        let rt_a_put = Arc::clone(&rt_a);
        let a_put_path = format!("/{a_link_id}/grant");
        let put_task = tokio::spawn(async move {
            call_admin(
                &rt_a_put,
                Method::PUT,
                &a_put_path,
                Some(json!({ "access": af_db::peers::AccessMap::read_only_all() })),
            )
            .await
        });

        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .expect("grant receipt should reach WriteCredential under link_lock");

        let rt_b_del = Arc::clone(&rt_b);
        let b_del_path = format!("/{b_link_id}");
        let mut del_task =
            tokio::spawn(
                async move { call_admin(&rt_b_del, Method::DELETE, &b_del_path, None).await },
            );

        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(
            !del_task.is_finished(),
            "link deletion must wait on link_lock while grant receipt performs credential I/O"
        );

        release.notify_waiters();
        let (_put_res, del_res) = tokio::time::timeout(Duration::from_secs(5), async {
            let p = put_task.await.unwrap();
            let d = (&mut del_task).await.unwrap();
            (p, d)
        })
        .await
        .expect("concurrent grant receipt vs link delete must never deadlock");

        assert_eq!(del_res.0, StatusCode::OK, "del_res={:?}", del_res.1);
        assert!(
            all_grant_token_slots(&base_runner_b).is_empty(),
            "ZERO GrantToken slots may remain after concurrent link deletion: {:?}",
            all_grant_token_slots(&base_runner_b)
        );
        assert!(base_runner_b
            .credential(PeerCredentialSlot::LinkToken, &b_link_id)
            .is_none());
        assert!(db_peers::get_peer_link(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .is_none());

        rt_a.shutdown_all().await;
        rt_b.shutdown_all().await;
    }

    // ── Sub-case 2: Link revocation acquires `link_lock` first while a grant delivery already
    //    passed `authenticate_active_link`; grant receipt must revalidate and refuse to write.
    {
        let (ip_a, ip_b) = next_loopback_pair();
        let clock = FakeClock::new(1_804_310_000);
        let pk_a = fixture_wg_pubkey(209);
        let pk_b = fixture_wg_pubkey(210);

        let base_runner_a = FakePeerRunner::new(pk_a.clone(), ip_a, 51821);
        let base_runner_b = FakePeerRunner::new(pk_b.clone(), ip_b, 51821);
        let runner_b = ScriptedGrantRunner::new(Arc::clone(&base_runner_b));

        let db_a = open_isolated_peer_db();
        let db_b = open_isolated_peer_db();

        let rt_b = build_runtime_with_mgmt_override(
            "sync-rev-b",
            Arc::clone(&db_b),
            Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
            Arc::new(UnreachablePublicTransport),
            &clock,
            true,
            None,
        );
        let rt_a = build_runtime_with_mgmt_override(
            "sync-rev-a",
            Arc::clone(&db_a),
            Arc::clone(&base_runner_a) as Arc<dyn PeerRunner>,
            Arc::new(RouterPublicTransport {
                target_runtime: Arc::clone(&rt_b),
                client_ip: SocketAddr::from(([198, 51, 100, 45], 45204)),
            }),
            &clock,
            true,
            None,
        );

        let (a_link_id, b_link_id, _) =
            pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "sync-rev-b").await;
        let a_link_tok = base_runner_a
            .credential(PeerCredentialSlot::LinkToken, &a_link_id)
            .unwrap();

        let held_guard = rt_b
            .lock_link(&b_link_id, "test_hold_link_lock")
            .await
            .unwrap();

        let rt_a_send = Arc::clone(&rt_a);
        let send_task = tokio::spawn(async move {
            rt_a_send
                .send_tunnel_request(
                    Method::POST,
                    &ip_b.to_string(),
                    "/peer/v1/grant-token",
                    Some(&PeerCredentialSecret::new(a_link_tok)),
                    Some(
                        serde_json::to_vec(&json!({
                            "grant_id": "late-after-revoke",
                            "run_as_user_id": 11,
                            "access": af_db::peers::AccessMap::read_only_all(),
                            "created_by": "alice",
                            "created_at": "2026-11-23T12:00:00Z",
                            "generation": 1,
                            "token": "abababababababababababababababababababababababababababababababab"
                        }))
                        .unwrap(),
                    ),
                    Duration::from_secs(3),
                )
                .await
        });

        // Wait deterministically until `authenticate_active_link` acquires the per-link permit
        // right before `handle_tunnel_grant_token_inner` blocks on `link_lock`.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let permit_taken = rt_b
                    .link_semaphores
                    .lock()
                    .unwrap()
                    .get(&b_link_id)
                    .and_then(std::sync::Weak::upgrade)
                    .is_some_and(|sem| sem.available_permits() < rt_b.max_conn_per_link);
                if permit_taken {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("grant-token request should pass link auth and queue behind link_lock");
        assert!(!send_task.is_finished());

        {
            let conn = db_b.lock().unwrap();
            conn.execute(
                "UPDATE peer_links SET state = 'revoking', inbound_token_hash = NULL, pending_expires_at = 0 WHERE id = ?1",
                rusqlite::params![b_link_id],
            )
            .unwrap();
        }
        drop(held_guard);

        let (resp_st, resp_body, _) = tokio::time::timeout(Duration::from_secs(3), send_task)
            .await
            .expect("queued grant-token must complete once link_lock releases")
            .unwrap()
            .unwrap();
        assert_eq!(
            resp_st,
            StatusCode::FORBIDDEN,
            "queued grant-token must reject revoked link: {}",
            String::from_utf8_lossy(&resp_body)
        );
        let parsed: Value = serde_json::from_slice(&resp_body).unwrap();
        assert_eq!(parsed["code"], "LINK_REVOKED");
        assert_eq!(
            runner_b.write_grant_calls(),
            0,
            "must NEVER write GrantToken after link transitions to revoking/revoked"
        );
        assert!(all_grant_token_slots(&base_runner_b).is_empty());

        rt_a.shutdown_all().await;
        rt_b.shutdown_all().await;
    }

    // ── Sub-case 3: Reciprocal simultaneous PUT /grant AND remote revoke-notice vs in-flight
    //    grant rotation remain deadlock-free with zero surviving tokens after revocation.
    {
        let (ip_a, ip_b) = next_loopback_pair();
        let clock = FakeClock::new(1_804_320_000);
        let pk_a = fixture_wg_pubkey(211);
        let pk_b = fixture_wg_pubkey(212);

        let base_runner_a = FakePeerRunner::new(pk_a.clone(), ip_a, 51821);
        let base_runner_b = FakePeerRunner::new(pk_b.clone(), ip_b, 51821);
        let runner_b = ScriptedGrantRunner::new(Arc::clone(&base_runner_b));

        let db_a = open_isolated_peer_db();
        let db_b = open_isolated_peer_db();

        let rt_b = build_runtime_with_mgmt_override(
            "sync-recip-b",
            Arc::clone(&db_b),
            Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
            Arc::new(UnreachablePublicTransport),
            &clock,
            true,
            None,
        );
        let rt_a = build_runtime_with_mgmt_override(
            "sync-recip-a",
            Arc::clone(&db_a),
            Arc::clone(&base_runner_a) as Arc<dyn PeerRunner>,
            Arc::new(RouterPublicTransport {
                target_runtime: Arc::clone(&rt_b),
                client_ip: SocketAddr::from(([198, 51, 100, 46], 45205)),
            }),
            &clock,
            true,
            None,
        );

        let (a_link_id, b_link_id, _) =
            pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "sync-recip-b").await;

        let path_a = format!("/{a_link_id}/grant");
        let path_b = format!("/{b_link_id}/grant");
        let (res_a, res_b) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                call_admin(
                    &rt_a,
                    Method::PUT,
                    &path_a,
                    Some(json!({ "access": af_db::peers::AccessMap::read_only_all() })),
                ),
                call_admin(
                    &rt_b,
                    Method::PUT,
                    &path_b,
                    Some(json!({ "access": af_db::peers::AccessMap::read_write_all() })),
                ),
            )
        })
        .await
        .expect("reciprocal PUT /grant must remain deadlock-free under unified link_lock");
        assert_eq!(res_a.0, StatusCode::OK, "res_a={:?}", res_a.1);
        assert_eq!(res_b.0, StatusCode::OK, "res_b={:?}", res_b.1);

        let (entered, release) = runner_b.arm_next_write_grant_barrier();
        let rt_a_rot = Arc::clone(&rt_a);
        let a_grant_path = format!("/{a_link_id}/grant");
        let rot_task = tokio::spawn(async move {
            call_admin(
                &rt_a_rot,
                Method::PUT,
                &a_grant_path,
                Some(json!({ "access": af_db::peers::AccessMap::read_write_all() })),
            )
            .await
        });

        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .expect("rotation should pause inside B's WriteCredential");

        let rt_a_del = Arc::clone(&rt_a);
        let a_del_path = format!("/{a_link_id}");
        let del_task =
            tokio::spawn(
                async move { call_admin(&rt_a_del, Method::DELETE, &a_del_path, None).await },
            );

        release.notify_waiters();
        let (_rot_res, del_res) = tokio::time::timeout(Duration::from_secs(5), async {
            let r = rot_task.await.unwrap();
            let d = del_task.await.unwrap();
            (r, d)
        })
        .await
        .expect("remote revoke-notice racing with grant rotation must not deadlock");
        assert_eq!(del_res.0, StatusCode::OK, "del_res={:?}", del_res.1);

        assert!(
            all_grant_token_slots(&base_runner_b).is_empty(),
            "B must have zero surviving GrantToken slots after remote revoke-notice cleanup: {:?}",
            all_grant_token_slots(&base_runner_b)
        );
        assert!(base_runner_b
            .credential(PeerCredentialSlot::LinkToken, &b_link_id)
            .is_none());
        let b_rec = db_peers::get_peer_received_grant(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .unwrap();
        assert!(b_rec.revoked_at.is_some());
        assert!(db_peers::list_peer_received_grant_cleanups_for_link(
            &db_b.lock().unwrap(),
            &b_link_id
        )
        .unwrap()
        .is_empty());

        rt_a.shutdown_all().await;
        rt_b.shutdown_all().await;
    }
}

#[tokio::test]
async fn worker_transcode_mounts_are_torn_down_on_transcoding_grant_downgrade_and_revoke() {
    let (ip_a, ip_b) = next_loopback_pair();
    let clock = FakeClock::new(1_805_200_000);
    let pk_a = fixture_wg_pubkey(248);
    let pk_b = fixture_wg_pubkey(249);

    let runner_a = FakePeerRunner::new(pk_a.clone(), ip_a, 51821);
    let runner_b = FakePeerRunner::new(pk_b.clone(), ip_b, 51821);
    let db_a = open_isolated_peer_db();
    let db_b = open_isolated_peer_db();

    let rt_b = build_runtime_with_mgmt_override(
        "tc-worker-b",
        Arc::clone(&db_b),
        Arc::clone(&runner_b) as Arc<dyn PeerRunner>,
        Arc::new(UnreachablePublicTransport),
        &clock,
        true,
        None,
    );
    let rt_a = build_runtime_with_mgmt_override(
        "tc-ctrl-a",
        Arc::clone(&db_a),
        Arc::clone(&runner_a) as Arc<dyn PeerRunner>,
        Arc::new(RouterPublicTransport {
            target_runtime: Arc::clone(&rt_b),
            client_ip: SocketAddr::from(([198, 51, 100, 78], 45301)),
        }),
        &clock,
        true,
        None,
    );

    let (a_link_id, b_link_id, _) =
        pair_two_test_runtimes(&rt_a, &rt_b, ip_a, ip_b, "tc-worker-b").await;

    // 1. Establish `transcoding: write` grant from A -> B, and seed worker transcode mounts on
    //    both sides so both issuer-side (`PUT`/`DELETE /grant`) and receiver-side
    //    (`/peer/v1/grant-token` downgrade + `/peer/v1/grant-revoke`) teardown paths are verified.
    let mut write_tc = af_db::peers::AccessMap::none();
    write_tc.transcoding = af_db::peers::AccessLevel::Write;
    let (st, _) = call_admin(
        &rt_a,
        Method::PUT,
        &format!("/{a_link_id}/grant"),
        Some(json!({ "access": write_tc })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let seed_worker_mounts = |db: &Arc<StdMutex<Connection>>, link_id: &str, suffix: &str| {
        let conn = db.lock().unwrap();
        db_peers::insert_peer_mount(
            &conn,
            &db_peers::PeerMount {
                id: format!("mnt-tc-bind-{suffix}"),
                link_id: link_id.to_string(),
                remote_path: "/var/lib/jellyfin/transcodes".to_string(),
                mount_path: format!("/var/lib/jellyfin/transcodes-{suffix}"),
                unit_name: format!("var-lib-jellyfin-transcodes-{suffix}.mount"),
                writable: true,
                purpose: "transcode_bind".to_string(),
                state: "mounted".to_string(),
                last_error: None,
            },
        )
        .unwrap();
        db_peers::insert_peer_mount(
            &conn,
            &db_peers::PeerMount {
                id: format!("mnt-tc-cache-{suffix}"),
                link_id: link_id.to_string(),
                remote_path: "/var/lib/jellyfin/transcodes".to_string(),
                mount_path: format!("/mnt/af-peers/tc-{suffix}/transcodes"),
                unit_name: format!("mnt-af\\x2dpeers-tc\\x2d{suffix}-transcodes.mount"),
                writable: true,
                purpose: "transcode".to_string(),
                state: "mounted".to_string(),
                last_error: None,
            },
        )
        .unwrap();
    };
    seed_worker_mounts(&db_a, &a_link_id, "dg-a");
    seed_worker_mounts(&db_b, &b_link_id, "dg-b");

    // 2. Downgrade `transcoding` from `write` -> `read`: both issuer and receiver tear down
    //    their worker transcode mounts cleanly without failing the grant update.
    let mut read_tc = af_db::peers::AccessMap::none();
    read_tc.transcoding = af_db::peers::AccessLevel::Read;
    let (st_dg, _) = call_admin(
        &rt_a,
        Method::PUT,
        &format!("/{a_link_id}/grant"),
        Some(json!({ "access": read_tc })),
    )
    .await;
    assert_eq!(st_dg, StatusCode::OK);
    assert!(
        db_peers::list_peer_mounts_for_link(&db_a.lock().unwrap(), &a_link_id)
            .unwrap()
            .is_empty(),
        "issuer must tear down worker transcode mounts on transcoding:write downgrade"
    );
    assert!(
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .is_empty(),
        "receiver must tear down worker transcode mounts on transcoding:write downgrade"
    );

    // 3. Re-seed mounts and revoke the grant completely: both issuer (`DELETE /grant`) and
    //    receiver (`/peer/v1/grant-revoke`) tear down worker transcode mounts.
    seed_worker_mounts(&db_a, &a_link_id, "rev-a");
    seed_worker_mounts(&db_b, &b_link_id, "rev-b");
    let (st_rev, _) = call_admin(&rt_a, Method::DELETE, &format!("/{a_link_id}/grant"), None).await;
    assert_eq!(st_rev, StatusCode::OK);
    assert!(
        db_peers::list_peer_mounts_for_link(&db_a.lock().unwrap(), &a_link_id)
            .unwrap()
            .is_empty(),
        "issuer must tear down worker transcode mounts on DELETE /grant"
    );
    assert!(
        db_peers::list_peer_mounts_for_link(&db_b.lock().unwrap(), &b_link_id)
            .unwrap()
            .is_empty(),
        "receiver must tear down worker transcode mounts on /peer/v1/grant-revoke"
    );

    rt_a.shutdown_all().await;
    rt_b.shutdown_all().await;
}
