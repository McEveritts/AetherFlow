//! The JSON literals here are what the server sent before these types moved out of
//! `af-api`. Changing one changes the API for every other release.

use super::*;
use serde_json::{from_value, json, to_value};

#[test]
fn owner_share_bodies_keep_their_wire_format() {
    let request = CreateShareRequest {
        path: "media".to_string(),
        allow_download: Some(false),
        ..Default::default()
    };
    assert_eq!(
        to_value(&request).unwrap(),
        json!({"path": "media", "allow_download": false})
    );

    let share = ShareRecord {
        id: "s1".to_string(),
        path: "media".to_string(),
        name: "media".to_string(),
        is_directory: true,
        password_required: false,
        expires_at: None,
        allow_download: true,
        created_at: "2026-12-01T10:00:00+00:00".to_string(),
        url: Some("/share?token=hush".to_string()),
    };
    let mut wire = json!({
        "id": "s1", "path": "media", "name": "media", "is_directory": true,
        "password_required": false, "expires_at": null, "allow_download": true,
        "created_at": "2026-12-01T10:00:00+00:00", "url": "/share?token=hush",
    });
    let created = CreateShareResponse {
        share: share.clone(),
    };
    assert!(!format!("{created:?}").contains("hush"));
    assert_eq!(to_value(&created).unwrap(), json!({"share": wire}));
    assert_eq!(
        from_value::<CreateShareResponse>(json!({"share": wire})).unwrap(),
        created
    );

    let listed = ListSharesResponse {
        shares: vec![ShareRecord { url: None, ..share }].into(),
    };
    wire["url"] = json!(null);
    assert_eq!(to_value(&listed).unwrap(), json!({"shares": [wire]}));
    let with_bad_row: ListSharesResponse =
        from_value(json!({"shares": [wire, {"path": "no id"}]})).unwrap();
    assert_eq!(with_bad_row.shares.len(), 1);
    assert_eq!(with_bad_row.shares.unreadable(), 1);
}

/// Anyone with the link can read these. The literals are the complete bodies.
#[test]
fn public_share_responses_expose_nothing_new() {
    assert_eq!(
        to_value(PublicShareMetadataResponse {
            name: "media".to_string(),
            is_directory: true,
            password_required: true,
            allow_download: false,
            expires_at: None,
        })
        .unwrap(),
        json!({
            "name": "media", "is_directory": true, "password_required": true,
            "allow_download": false, "expires_at": null,
        })
    );
    assert_eq!(
        to_value(UnlockShareResponse {
            success: true,
            access_token: "t".to_string(),
            expires_in: 900,
        })
        .unwrap(),
        json!({"success": true, "access_token": "t", "expires_in": 900})
    );
    assert_eq!(
        to_value(PublicEntriesResponse {
            path: String::new(),
            entries: vec![Entry {
                name: "a.mkv".to_string(),
                path: "a.mkv".to_string(),
                kind: "file".to_string(),
                size: 42,
                modified: None,
            }]
            .into(),
        })
        .unwrap(),
        json!({
            "path": "",
            "entries": [{
                "name": "a.mkv", "path": "a.mkv", "kind": "file", "size": 42, "modified": null,
            }],
        })
    );
}

#[test]
fn unlock_request_keeps_its_wire_format() {
    let request = UnlockShareRequest {
        password: "pw".to_string(),
    };
    assert_eq!(to_value(&request).unwrap(), json!({"password": "pw"}));
    assert!(from_value::<UnlockShareRequest>(json!({}))
        .unwrap()
        .password
        .is_empty());
}
