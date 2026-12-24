use super::{
    clamp_tab_for_role, confirmed_session_identity,
    resources::{typed_loader, LoadRequest, Loader},
    run_resource_read, same_authenticated_identity, ApiResource, AppContext, ResourceReads, TabId,
};
use af_models::api_notifications::Notification;
use af_web_core::{
    api::{ApiError, INVALID_RESPONSE},
    models::{
        api_services::{ServiceInventory, ServiceStatusItem},
        SystemMetrics, User,
    },
};
use leptos::prelude::*;
use serde_json::{json, Value};

#[test]
fn resource_reads_drop_superseded_work_before_starting_a_replacement() {
    use futures::{executor::LocalPool, future, task::LocalSpawnExt};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    struct Transport {
        name: char,
        active: Rc<Cell<usize>>,
        events: Rc<RefCell<Vec<(char, &'static str)>>>,
    }
    impl Drop for Transport {
        fn drop(&mut self) {
            self.active.set(self.active.get() - 1);
            self.events.borrow_mut().push((self.name, "drop"));
        }
    }
    let mut pool = LocalPool::new();
    let spawner = pool.spawner();
    let active = Rc::new(Cell::new(0usize));
    let peak = Rc::new(Cell::new(0usize));
    let events = Rc::new(RefCell::new(Vec::new()));
    let mut reads = ResourceReads::default();
    let start = |reads: &mut ResourceReads, name| {
        let job = reads.next();
        let active = active.clone();
        let peak = peak.clone();
        let events = events.clone();
        spawner
            .spawn_local(async move {
                let work = async move {
                    active.set(active.get() + 1);
                    peak.set(peak.get().max(active.get()));
                    events.borrow_mut().push((name, "start"));
                    let _transport = Transport {
                        name,
                        active,
                        events,
                    };
                    future::pending::<()>().await;
                };
                let _ = run_resource_read(job, work).await;
            })
            .unwrap();
    };
    start(&mut reads, 'a');
    pool.run_until_stalled();
    assert_eq!(active.get(), 1);
    start(&mut reads, 'b');
    start(&mut reads, 'c');
    pool.run_until_stalled();
    assert_eq!(
        *events.borrow(),
        vec![('a', "start"), ('a', "drop"), ('c', "start")]
    );
    assert_eq!(active.get(), 1);
    assert_eq!(peak.get(), 1);
    reads.cancel();
    pool.run_until_stalled();
    assert_eq!(active.get(), 0);
    assert_eq!(events.borrow().last(), Some(&('c', "drop")));
}

fn service(name: &str, status: &str) -> ServiceInventory {
    let item = ServiceStatusItem {
        status: status.into(),
        ..Default::default()
    };
    ServiceInventory::from([(name.to_string(), item)])
}

fn metrics(cpu_usage: f64) -> SystemMetrics {
    SystemMetrics {
        cpu_usage,
        ..Default::default()
    }
}

#[test]
fn an_unreadable_update_is_shown_until_the_next_good_one_and_keeps_the_values() {
    Owner::new().with(|| {
        let context = AppContext::new();
        context.publish_metrics(metrics(12.0));
        // The same mismatch, quoting a new reading each time.
        for reading in ["12.5", "12.6"] {
            context.publish_unreadable(format!("invalid type: string {reading:?}"), false);
            let shown = context.live_error.get_untracked().unwrap();
            assert_eq!(shown.reason, "invalid type: string \"12.5\"");
        }
        assert_eq!(context.metrics.get_untracked(), Some(metrics(12.0)));
        context.publish_metrics(metrics(13.0));
        assert_eq!(context.live_error.get_untracked(), None);
    });
}

/// The server sends a list once, so the next measurement says nothing about it.
#[test]
fn an_unreadable_services_list_is_shown_until_a_list_can_be_read() {
    Owner::new().with(|| {
        let context = AppContext::new();
        context.user.set(Some(json!({"id": 1})));
        context.publish_unreadable("metrics".into(), false);
        context.publish_unreadable("list".into(), true);
        context.publish_metrics(metrics(12.0));
        assert!(context.live_error.get_untracked().is_some());
        context.publish_live_services(service("probe", "running"));
        assert_eq!(context.live_error.get_untracked(), None);

        context.publish_unreadable("list".into(), true);
        let refresh = context.begin_services_request();
        assert!(context.finish_services_request(refresh, service("probe", "running")));
        assert_eq!(context.live_error.get_untracked(), None);
    });
}

#[test]
fn live_services_reject_older_http_and_allow_a_later_explicit_refresh() {
    Owner::new().with(|| {
        let context = AppContext::new();
        context.user.set(Some(json!({"id": 1})));
        let request = context.begin_services_request();
        context.publish_live_services(service("probe", "failed"));
        assert!(!context.finish_services_request(request, service("probe", "running")));
        assert_eq!(
            context.services.get_untracked(),
            Some(service("probe", "failed"))
        );
        let refresh = context.begin_services_request();
        assert!(context.finish_services_request(refresh, service("probe", "stopped")));
        assert_eq!(
            context.services.get_untracked(),
            Some(service("probe", "stopped"))
        );
    });
}

#[test]
fn all_service_http_writers_share_request_and_account_ordering() {
    Owner::new().with(|| {
        let context = AppContext::new();
        context.user.set(Some(json!({"id": 1})));
        let shell = context.begin_services_request();
        let inventory = context.begin_services_request();
        assert!(context.finish_services_request(inventory, service("new", "running")));
        assert!(!context.finish_services_request(shell, service("old", "stopped")));
        let old_account = context.begin_services_request();
        context.session_epoch.update(|epoch| *epoch += 1);
        assert!(!context.finish_services_request(old_account, service("old_account", "")));
        assert_eq!(
            context.services.get_untracked(),
            Some(service("new", "running"))
        );
    });
}

fn session_user(value: Value) -> User {
    serde_json::from_value(value).expect("session body")
}

fn notification(value: Value) -> Notification {
    serde_json::from_value(value).expect("a notification")
}

#[test]
fn revalidation_requires_a_real_identity() {
    for session in [
        json!({"id": 7, "role": "admin"}),
        json!({"username": "alice", "role": "user"}),
    ] {
        assert!(
            confirmed_session_identity(&session_user(session.clone())),
            "{session}"
        );
    }
    for session in [
        json!({}),
        json!({"role": "admin"}),
        json!({"username": "  "}),
    ] {
        assert!(
            !confirmed_session_identity(&session_user(session.clone())),
            "{session}"
        );
    }
    // An empty reply is not an account, and must not decode into a blank one.
    assert!(serde_json::from_value::<User>(Value::Null).is_err());
}

#[test]
fn authenticated_identity_detects_account_switches_despite_matching_usernames() {
    let prev = session_user(json!({"id": 7, "username": "operator"}));
    let switched = session_user(json!({"id": 8, "username": "operator"}));
    assert!(same_authenticated_identity(&prev, &prev));
    assert!(!same_authenticated_identity(&prev, &switched));
    assert!(!same_authenticated_identity(&switched, &prev));
    // Without ids the name decides, and a blank name never matches.
    let named = session_user(json!({"username": "operator"}));
    let blank = session_user(json!({}));
    assert!(same_authenticated_identity(&named, &named));
    assert!(!same_authenticated_identity(&blank, &blank));
    assert!(!same_authenticated_identity(&prev, &named));
}

#[test]
fn the_shell_reads_the_account_through_the_shared_user_type() {
    Owner::new().with(|| {
        let context = AppContext::new();
        context.apply_authenticated_user(session_user(json!({"id": 7})), false);
        let user = context.typed_user().expect("signed in");
        assert_eq!(
            (user.username.as_str(), user.role.as_str()),
            ("Operator", "user")
        );
        // Tabs that still read the signal as JSON see the names of the shared type.
        assert_eq!(
            context.user.get_untracked().unwrap(),
            serde_json::to_value(User {
                id: 7,
                ..User::default()
            })
            .unwrap()
        );
    });
}

#[test]
fn non_admin_deep_links_clamp_restricted_tabs_and_keep_notifications() {
    for tab in TabId::ALL {
        assert_eq!(clamp_tab_for_role(tab, true), tab);
        let expected = if matches!(
            tab,
            TabId::Inbox
                | TabId::Network
                | TabId::Cluster
                | TabId::Users
                | TabId::Audit
                | TabId::Quotas
        ) {
            TabId::Overview
        } else {
            tab
        };
        assert_eq!(clamp_tab_for_role(tab, false), expected, "{tab:?}");
    }
    assert_eq!(
        clamp_tab_for_role(TabId::Notifications, false),
        TabId::Notifications
    );
}

#[test]
fn server_switching_partitions_cache_fences_services_and_resets_on_logout() {
    use super::server::{
        evaluate_active_peer_health, normalize_server_selection, peer_has_capability,
        peer_switch_eligibility, server_accent, ActivePeerHealth, PeerArea,
    };
    use crate::tabs::cluster::peers::{AccessLevel, PeersSnapshot};

    assert_eq!(normalize_server_selection(None), None);
    assert_eq!(normalize_server_selection(Some("  ".into())), None);
    assert_eq!(normalize_server_selection(Some("..".into())), None);
    assert_eq!(
        normalize_server_selection(Some(" peer-b ".into())).as_deref(),
        Some("peer-b")
    );
    assert_eq!(server_accent("peer-b"), server_accent("peer-b"));

    let snapshot: PeersSnapshot = serde_json::from_value(json!({
        "local_protocol_version": 1,
        "local_capabilities": ["links", "grants", "proxy.http.v1", "proxy.ws.logs.v1", "proxy.ws.telemetry.v1"],
        "peers": [
            {
                "id": "peer-b",
                "name": "Beta Media",
                "state": "active",
                "compatibility": "compatible",
                "missing_capabilities": [],
                "grants": {
                    "outbound": {
                        "id": "g-b",
                        "run_as_user_id": 1,
                        "access": {
                            "services": "read",
                            "marketplace": "write",
                            "settings": "write",
                            "files": "write",
                            "users": "none",
                            "network": "read",
                            "updates": "read",
                            "transcoding": "write"
                        }
                    }
                }
            },
            {
                "id": "peer-limited",
                "name": "Gamma Archive",
                "state": "active",
                "compatibility": "limited",
                "missing_capabilities": ["proxy.ws.logs.v1"],
                "grants": {
                    "outbound": {
                        "id": "g-l",
                        "run_as_user_id": 1,
                        "access": { "services": "write" }
                    }
                }
            },
            {
                "id": "peer-nogrant",
                "name": "Delta Empty",
                "state": "active",
                "compatibility": "compatible",
                "grants": {}
            },
            {
                "id": "peer-down",
                "name": "Epsilon Down",
                "state": "down",
                "compatibility": "compatible",
                "grants": { "outbound": { "id": "g-d", "run_as_user_id": 1, "access": { "services": "write" } } }
            },
            {
                "id": "peer-incompat",
                "name": "Zeta Old",
                "state": "active",
                "compatibility": "incompatible",
                "grants": { "outbound": { "id": "g-i", "run_as_user_id": 1, "access": { "services": "write" } } }
            },
            {
                "id": "peer-revoked",
                "name": "Eta Revoked",
                "state": "revoked",
                "compatibility": "compatible",
                "grants": { "outbound": { "id": "g-r", "run_as_user_id": 1, "access": { "services": "write" } } }
            }
        ]
    }))
    .unwrap();

    assert_eq!(peer_switch_eligibility(&snapshot.peers[0]), Ok(()));
    assert_eq!(peer_switch_eligibility(&snapshot.peers[1]), Ok(()));
    assert_eq!(
        peer_switch_eligibility(&snapshot.peers[2]),
        Err("PeerSwitch.noOutboundGrant")
    );
    assert_eq!(
        peer_switch_eligibility(&snapshot.peers[3]),
        Err("PeerSwitch.peerUnreachable")
    );
    assert_eq!(
        peer_switch_eligibility(&snapshot.peers[4]),
        Err("PeerSwitch.peerIncompatible")
    );
    assert_eq!(
        peer_switch_eligibility(&snapshot.peers[5]),
        Err("PeerSwitch.peerRevoked")
    );
    assert!(peer_has_capability(&snapshot.peers[0], "proxy.ws.logs.v1"));
    assert!(!peer_has_capability(&snapshot.peers[1], "proxy.ws.logs.v1"));
    assert!(!peer_has_capability(&snapshot.peers[4], "proxy.http.v1"));
    assert_eq!(
        evaluate_active_peer_health("peer-b", Some(&snapshot), None),
        ActivePeerHealth::Healthy
    );
    assert_eq!(
        evaluate_active_peer_health("peer-limited", Some(&snapshot), None),
        ActivePeerHealth::Limited
    );
    assert_eq!(
        evaluate_active_peer_health("peer-down", Some(&snapshot), None),
        ActivePeerHealth::Unreachable
    );
    assert_eq!(
        evaluate_active_peer_health("missing", Some(&snapshot), None),
        ActivePeerHealth::Revoked
    );

    Owner::new().with(|| {
        let context = AppContext::new();
        context
            .user
            .set(Some(json!({"id": 1, "username": "admin", "role": "admin"})));
        context.apply_peers_snapshot(snapshot.clone());
        context.services.set(Some(service("local_svc", "running")));
        context.settings.set(json!({"baseDomain": "local.example"}));

        let local_req = context.begin_services_request();
        assert_eq!(context.eligible_peers().len(), 2);
        assert!(!context.select_server(Some("peer-down".into())));
        assert!(!context.select_server(Some("peer-nogrant".into())));
        assert!(!context.is_remote());

        assert!(context.select_server(Some("peer-b".into())));
        assert!(context.is_remote());
        assert_eq!(context.active_server_name().as_deref(), Some("Beta Media"));
        assert_eq!(
            context.api_url("/api/v1/auth/services"),
            "/api/v1/peers/peer-b/auth/services"
        );
        // Stale request from local server cannot overwrite peer-b services.
        assert!(!context.finish_services_request(local_req, service("stale", "")));
        assert_eq!(context.services.get_untracked(), None);

        // Area and P5 cross-area permission checks on peer-b.
        assert_eq!(context.peer_access(PeerArea::Services), AccessLevel::Read);
        assert!(context.can_read_area(PeerArea::Services));
        assert!(!context.can_write_area(PeerArea::Services));
        assert!(context
            .area_block_reason(PeerArea::Services, true)
            .unwrap()
            .contains("Beta Media"));
        // Blueprint Sync requires Marketplace:Write + Network:Write (peer-b only has Network:Read).
        assert!(
            !context.can_all_areas(&[(PeerArea::Marketplace, true), (PeerArea::Network, true),])
        );
        assert!(context
            .areas_block_reason(&[(PeerArea::Marketplace, true), (PeerArea::Network, true)])
            .unwrap()
            .contains("Beta Media"));
        // McBrowser Policy requires Files + Users (peer-b has Users:None).
        assert!(!context.can_all_areas(&[(PeerArea::Files, false), (PeerArea::Users, false)]));
        // Settings and Transcoding write are granted.
        assert!(context.can_write_area(PeerArea::Settings));
        assert!(context.can_write_area(PeerArea::Transcoding));

        // Populate peer-b state, then switch back to local -> local cache restored cleanly.
        let peer_req = context.begin_services_request();
        assert!(context.finish_services_request(peer_req, service("remote_svc", "running")));
        context.exit_to_local_server();
        assert!(!context.is_remote());
        assert_eq!(
            context.services.get_untracked(),
            Some(service("local_svc", "running"))
        );

        // Switching to peer-limited exposes missing capability hint and resets cleanly on logout.
        assert!(context.select_server(Some("peer-limited".into())));
        assert!(!context.has_peer_capability("proxy.ws.logs.v1"));
        assert!(context
            .capability_block_reason("proxy.ws.logs.v1")
            .unwrap()
            .contains("Gamma Archive"));

        context.clear_account_scoped_state();
        assert!(!context.is_remote());
        assert_eq!(af_web_core::api::active_server(), None);
    });
}

#[test]
fn remote_settings_and_services_clear_on_revisit_and_live_grant_revocation_and_fence_ordering() {
    use super::server::PeerArea;
    use crate::tabs::cluster::peers::PeersSnapshot;
    use serde_json::Value;

    let make_snapshot = |settings_level: &str, services_level: &str| -> PeersSnapshot {
        serde_json::from_value(json!({
            "local_protocol_version": 1,
            "local_capabilities": ["links", "grants", "proxy.http.v1"],
            "peers": [{
                "id": "peer-b",
                "name": "Beta Peer",
                "state": "active",
                "compatibility": "compatible",
                "missing_capabilities": [],
                "grants": {
                    "outbound": {
                        "id": "g-b",
                        "run_as_user_id": 1,
                        "access": {
                            "services": services_level,
                            "settings": settings_level,
                            "files": "write"
                        }
                    }
                }
            }]
        }))
        .unwrap()
    };

    Owner::new().with(|| {
        let context = AppContext::new();
        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 1,
                "username": "admin",
                "role": "admin"
            }))
            .unwrap(),
            false,
        );
        context.apply_peers_snapshot(make_snapshot("write", "read"));
        context
            .settings
            .set(json!({"baseDomain": "local.example.com"}));
        context
            .services
            .set(Some(service("local_svc", "running")));
        context.pending.set(2);

        // First visit to peer-b populates remote settings/services/pending.
        assert!(context.select_server(Some("peer-b".into())));
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert_eq!(context.services.get_untracked(), None);
        assert_eq!(context.pending.get_untracked(), 0);

        let older_get = context.begin_settings_request();
        // A newer explicit settings save must not be overwritten by an older in-flight GET.
        assert!(context.publish_settings_save(json!({"baseDomain": "saved.example.com"})));
        assert_eq!(
            context.settings.get_untracked()["baseDomain"],
            "saved.example.com"
        );
        assert!(!context
            .finish_settings_request(older_get, json!({"baseDomain": "stale-older.example.com"})));
        assert_eq!(
            context.settings.get_untracked()["baseDomain"],
            "saved.example.com"
        );

        let svc_req = context.begin_services_request();
        assert!(
            context.finish_services_request(svc_req, service("remote_svc", "running"))
        );
        context.pending.set(4);

        // Return to local -> local cache restores cleanly.
        context.exit_to_local_server();
        assert_eq!(
            context.settings.get_untracked()["baseDomain"],
            "local.example.com"
        );
        assert_eq!(
            context.services.get_untracked(),
            Some(service("local_svc", "running"))
        );
        assert_eq!(context.pending.get_untracked(), 2);

        // Revisit peer-b -> remote settings/services/pending MUST start clean, never reusing stale cache!
        assert!(context.select_server(Some("peer-b".into())));
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert_eq!(context.services.get_untracked(), None);
        assert_eq!(context.pending.get_untracked(), 0);

        // Populate fresh authorized remote settings/services.
        let fresh_settings = context.begin_settings_request();
        assert!(context
            .finish_settings_request(fresh_settings, json!({"baseDomain": "updated.example.com"})));
        let fresh_services = context.begin_services_request();
        assert!(context.finish_services_request(
            fresh_services,
            service("remote_svc_2", "running")
        ));
        context.pending.set(3);

        // Live revocation of Settings read clears settings immediately, bumps revocation epoch, and fences late reads.
        let inflight_settings = context.begin_settings_request();
        let settings_rev_before = context.area_revocation_epoch_untracked(PeerArea::Settings);
        context.apply_peers_snapshot(make_snapshot("none", "read"));
        assert_eq!(
            context.area_revocation_epoch_untracked(PeerArea::Settings),
            settings_rev_before + 1
        );
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert!(!context.finish_settings_request(
            inflight_settings,
            json!({"baseDomain": "revoked-late.example.com"})
        ));
        assert_eq!(context.settings.get_untracked(), Value::Null);

        // Re-granting Settings read does NOT bump revocation epoch and does NOT restore stale cache.
        let settings_rev_after = context.area_revocation_epoch_untracked(PeerArea::Settings);
        context.apply_peers_snapshot(make_snapshot("read", "read"));
        assert_eq!(
            context.area_revocation_epoch_untracked(PeerArea::Settings),
            settings_rev_after
        );
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert!(!context.finish_settings_request(
            inflight_settings,
            json!({"baseDomain": "pre-revoke-late.example.com"})
        ));
        assert_eq!(context.settings.get_untracked(), Value::Null);
        let post_regrant_settings = context.begin_settings_request();
        assert!(context.finish_settings_request(
            post_regrant_settings,
            json!({"baseDomain": "regranted.example.com"})
        ));
        assert_eq!(
            context.settings.get_untracked()["baseDomain"],
            "regranted.example.com"
        );

        // Live revocation of Services read clears services & pending and rejects late HTTP + WS updates.
        let inflight_svc = context.begin_services_request();
        let svc_rev_before = context.area_revocation_epoch_untracked(PeerArea::Services);
        context.apply_peers_snapshot(make_snapshot("read", "none"));
        assert_eq!(
            context.area_revocation_epoch_untracked(PeerArea::Services),
            svc_rev_before + 1
        );
        assert_eq!(context.services.get_untracked(), None);
        assert_eq!(context.pending.get_untracked(), 0);
        assert!(!context.finish_services_request(inflight_svc, service("late", "")));
        context.publish_live_services(service("ws_late", ""));
        assert_eq!(context.services.get_untracked(), None);
    });
}

#[test]
fn same_user_role_demotion_and_promotion_reset_role_scoped_state_without_logout() {
    use crate::tabs::cluster::peers::PeersSnapshot;
    use serde_json::Value;

    let snapshot: PeersSnapshot = serde_json::from_value(json!({
        "local_protocol_version": 1,
        "local_capabilities": ["links", "grants", "proxy.http.v1"],
        "peers": [{
            "id": "peer-b",
            "name": "Beta Peer",
            "state": "active",
            "compatibility": "compatible",
            "missing_capabilities": [],
            "grants": {
                "outbound": {
                    "id": "g-b",
                    "run_as_user_id": 1,
                    "access": { "services": "read", "settings": "read" }
                }
            }
        }]
    }))
    .unwrap();

    Owner::new().with(|| {
        let context = AppContext::new();
        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 7,
                "username": "operator",
                "role": "admin"
            }))
            .unwrap(),
            false,
        );
        context.apply_peers_snapshot(snapshot.clone());
        context
            .settings
            .set(json!({"baseDomain": "local.example.com"}));
        context.services.set(Some(service("local", "running")));
        context.pending.set(5);
        context.tab.set(TabId::Cluster);
        assert!(context.select_server(Some("peer-b".into())));
        context.publish_metrics(metrics(64.5));
        context.notifications.set(vec![notification(
            json!({"id": 99, "title": "Peer beta alert"}),
        )]);
        assert_eq!(context.metrics.get_untracked(), Some(metrics(64.5)));
        assert!(!context.live_samples.get_untracked().is_empty());
        assert!(!context.notifications.get_untracked().is_empty());
        let epoch_before = context.server_epoch.get_untracked();
        let session_before = context.session_epoch.get_untracked();

        // Demote same user (admin -> user) while on remote peer: resets to local & clears all former-server projections, keeps session.
        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 7,
                "username": "operator",
                "role": "user"
            }))
            .unwrap(),
            false,
        );
        assert!(context.user.get_untracked().is_some());
        assert!(!context.is_admin_untracked());
        assert!(!context.is_remote_untracked());
        assert!(context.peers_snapshot.get_untracked().is_none());
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert_eq!(context.metrics.get_untracked(), None);
        assert!(context.live_samples.get_untracked().is_empty());
        assert!(context.notifications.get_untracked().is_empty());
        assert_eq!(context.services.get_untracked(), None);
        assert_eq!(context.pending.get_untracked(), 0);
        assert_eq!(context.tab.get_untracked(), TabId::Overview);
        assert!(context.server_epoch.get_untracked() > epoch_before);
        assert!(context.session_epoch.get_untracked() > session_before);

        // Same user demotion while ALREADY on local server still resets role-scoped state and projections!
        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 7,
                "username": "operator",
                "role": "admin"
            }))
            .unwrap(),
            false,
        );
        assert!(context.is_admin_untracked());
        context.apply_peers_snapshot(snapshot);
        context
            .settings
            .set(json!({"baseDomain": "admin-only.example.com"}));
        context.publish_metrics(metrics(31.0));
        context.notifications.set(vec![notification(
            json!({"id": 101, "title": "Admin notice"}),
        )]);
        assert!(!context.live_samples.get_untracked().is_empty());
        context.pending.set(3);
        context.tab.set(TabId::Audit);
        let local_epoch_before = context.server_epoch.get_untracked();
        let local_session_before = context.session_epoch.get_untracked();

        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 7,
                "username": "operator",
                "role": "user"
            }))
            .unwrap(),
            false,
        );
        assert!(context.user.get_untracked().is_some());
        assert!(!context.is_admin_untracked());
        assert!(context.peers_snapshot.get_untracked().is_none());
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert_eq!(context.metrics.get_untracked(), None);
        assert!(context.live_samples.get_untracked().is_empty());
        assert!(context.notifications.get_untracked().is_empty());
        assert_eq!(context.pending.get_untracked(), 0);
        assert_eq!(context.tab.get_untracked(), TabId::Overview);
        assert!(context.server_epoch.get_untracked() > local_epoch_before);
        assert!(context.session_epoch.get_untracked() > local_session_before);

        // Promotion (user -> admin) also bumps epochs and resets role-scoped cache cleanly without logout.
        context.settings.set(json!({"theme": "user-cached"}));
        context.publish_metrics(metrics(12.0));
        context.notifications.set(vec![notification(
            json!({"id": 102, "title": "User notice"}),
        )]);
        assert!(!context.live_samples.get_untracked().is_empty());
        let promo_epoch_before = context.server_epoch.get_untracked();
        let promo_session_before = context.session_epoch.get_untracked();
        context.apply_authenticated_user(
            serde_json::from_value(json!({
                "id": 7,
                "username": "operator",
                "role": "admin"
            }))
            .unwrap(),
            false,
        );
        assert!(context.user.get_untracked().is_some());
        assert!(context.is_admin_untracked());
        assert_eq!(context.settings.get_untracked(), Value::Null);
        assert_eq!(context.metrics.get_untracked(), None);
        assert!(context.live_samples.get_untracked().is_empty());
        assert!(context.notifications.get_untracked().is_empty());
        assert!(context.server_epoch.get_untracked() > promo_epoch_before);
        assert!(context.session_epoch.get_untracked() > promo_session_before);
    });
}

#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
struct Item {
    id: u64,
}

/// A page that loads an [`Item`], with the network left to the test.
struct Page {
    context: AppContext,
    enabled: RwSignal<bool>,
    path: RwSignal<String>,
    resource: ApiResource<Option<Item>>,
    loader: Loader,
}

impl Page {
    fn new() -> Self {
        let context = AppContext::new();
        let enabled = RwSignal::new(true);
        let path = RwSignal::new("/a".to_string());
        let (resource, loader) = typed_loader(context, enabled.into(), path.into());
        Self {
            context,
            enabled,
            path,
            resource,
            loader,
        }
    }
    fn begin(&self) -> LoadRequest {
        self.loader.begin().expect("a request").1
    }
    fn load(&self, id: u64) {
        self.loader.finish(self.begin(), Ok(json!({"id": id})));
    }
    fn switch_server(&self, server: Option<&str>) {
        self.context.active_server_id.set(server.map(Into::into));
        self.context.server_epoch.update(|epoch| *epoch += 1);
    }
    fn shown(&self) -> Option<u64> {
        self.resource.data.get_untracked().map(|item| item.id)
    }
    fn error_code(&self) -> Option<String> {
        self.resource.error.get_untracked()?.code
    }
}

fn failure(code: &str) -> ApiError {
    ApiError {
        status: 500,
        message: "failed".into(),
        code: Some(code.into()),
    }
}

#[test]
fn only_local_answers_are_shown_again_after_a_server_switch() {
    Owner::new().with(|| {
        let page = Page::new();
        page.load(1);
        page.switch_server(Some("peer"));
        let request = page.begin();
        assert_eq!(page.shown(), None, "local data on a peer's page");
        page.loader.finish(request, Ok(json!({"id": 2})));
        assert_eq!(page.shown(), Some(2));

        page.switch_server(None);
        page.begin();
        assert_eq!(page.shown(), Some(1), "the local answer while it reloads");
        assert!(page.resource.loading.get_untracked());

        page.switch_server(Some("peer"));
        page.begin();
        assert_eq!(page.shown(), None, "a peer's earlier answer");

        page.path.set("/b".into());
        page.switch_server(None);
        let request = page.begin();
        assert_eq!(page.shown(), None, "another path's answer");
        page.loader.finish(request, Ok(json!({"id": 3})));

        page.path.set("/a".into());
        page.switch_server(None);
        page.begin();
        assert_eq!(page.shown(), Some(1), "each path keeps its own answer");
    });
}

#[test]
fn a_new_session_never_shows_the_previous_accounts_answers() {
    Owner::new().with(|| {
        let page = Page::new();
        page.load(1);
        page.loader.finish(page.begin(), Err(failure("DOWN")));
        page.context.session_epoch.update(|epoch| *epoch += 1);
        page.switch_server(None);
        page.begin();
        assert_eq!(page.shown(), None);
        assert_eq!(page.error_code(), None);

        page.switch_server(None);
        page.begin();
        assert_eq!(page.shown(), None, "the cache outlived the session");
    });
}

#[test]
fn a_page_that_is_turned_off_forgets_its_answer() {
    Owner::new().with(|| {
        let page = Page::new();
        page.load(1);
        page.enabled.set(false);
        assert!(page.loader.begin().is_none());
        assert_eq!(page.shown(), None);
        assert!(!page.resource.loading.get_untracked());

        page.enabled.set(true);
        page.switch_server(None);
        page.begin();
        assert_eq!(page.shown(), None);
    });
}

#[test]
fn answers_to_outdated_requests_are_dropped() {
    type Change = fn(&Page);
    let changes: [(&str, Change); 5] = [
        ("newer request", |page| drop(page.begin())),
        ("refresh", |page| page.resource.refresh()),
        ("new session", |page| {
            page.context.session_epoch.update(|epoch| *epoch += 1)
        }),
        ("server switch", |page| page.switch_server(Some("peer"))),
        ("turned off", |page| page.enabled.set(false)),
    ];
    for (name, change) in changes {
        Owner::new().with(|| {
            let page = Page::new();
            page.load(1);
            for answer in [Ok(json!({"id": 2})), Err(failure("DOWN"))] {
                let request = page.begin();
                assert!(page.loader.is_current(&request), "{name}");
                change(&page);
                assert!(!page.loader.is_current(&request), "{name}");
                let shown = page.shown();
                page.loader.finish(request, answer);
                assert_eq!(page.shown(), shown, "{name}");
                assert_eq!(page.error_code(), None, "{name}");
                assert!(page.resource.loading.get_untracked(), "{name}");
                page.enabled.set(true);
            }
        });
    }
}

#[test]
fn failed_loads_keep_the_last_good_answer() {
    Owner::new().with(|| {
        let page = Page::new();
        page.load(1);
        let cases = [
            (Ok(json!({"name": "no id"})), Some(INVALID_RESPONSE)),
            (Err(failure("ABORTED")), Some(INVALID_RESPONSE)),
            (Err(failure("DOWN")), Some("DOWN")),
            (Err(failure("SERVER_CHANGED")), Some("DOWN")),
        ];
        for (answer, code) in cases {
            page.loader.finish(page.begin(), answer);
            assert_eq!(page.shown(), Some(1));
            assert_eq!(page.error_code().as_deref(), code);
            assert!(!page.resource.loading.get_untracked());
        }
        page.load(2);
        assert_eq!(page.shown(), Some(2));
        assert_eq!(page.error_code(), None);
    });
}
