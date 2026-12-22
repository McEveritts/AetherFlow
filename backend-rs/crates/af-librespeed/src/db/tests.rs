use super::bolt_migration::{
    fnv1a_64, BBOLT_BRANCH_FLAG, BBOLT_BUCKET_LEAF_FLAG, BBOLT_LEAF_FLAG, BBOLT_MAGIC,
    BBOLT_META_FLAG, BBOLT_PAGE_HEADER_BYTES, BBOLT_VERSION,
};
use super::*;
use std::os::unix::fs::symlink;
use std::time::{SystemTime, UNIX_EPOCH};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let unique = format!(
            "af-librespeed-db-{}-{}-{}",
            label,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn opens_wal_vault_with_0600_perms_and_roundtrips_records() {
    let tmp = TempDirGuard::new("roundtrip");
    let db_path = tmp.0.join("nested").join("speedtest.db");

    let vault = TelemetryVault::open(&db_path).expect("open vault");
    let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    vault
        .insert(NewTelemetryRecord {
            uuid: "01JABCDEFGHJKMNPQRSTVWXYZ0".to_string(),
            timestamp: "2026-11-15T01:02:03.004Z".to_string(),
            ip: "198.51.100.1".to_string(),
            ispinfo: r#"{"processedString":"198.51.100.1"}"#.to_string(),
            extra: "tag=alpha".to_string(),
            ua: "Mozilla/5.0".to_string(),
            lang: "en-US".to_string(),
            dl: "912.34".to_string(),
            ul: "456.78".to_string(),
            ping: "4.25".to_string(),
            jitter: "0.75".to_string(),
            log: "ok".to_string(),
        })
        .await
        .unwrap();

    let fetched = vault
        .get_by_uuid("01JABCDEFGHJKMNPQRSTVWXYZ0".to_string())
        .await
        .unwrap()
        .expect("record exists");
    assert_eq!(fetched.dl, "912.34");
    assert_eq!(fetched.extra, "tag=alpha");

    let recent = vault.list_recent(10).await.unwrap();
    assert_eq!(recent.len(), 1);

    // Verify obfuscation_key persists across reopen and pre-existing 0644 perms tighten to 0600
    let first_key = *vault.obfuscation_key();
    drop(vault);
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o644)).unwrap();
    let reopened = TelemetryVault::open(&db_path).expect("reopen vault");
    assert_eq!(reopened.obfuscation_key(), &first_key);
    let tightened = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(tightened, 0o600);
}

#[test]
fn rejects_world_writable_parent_dir_including_sticky() {
    let tmp = TempDirGuard::new("world-writable");
    for mode in [0o777, 0o1777] {
        let insecure_dir = tmp.0.join(format!("insecure-{mode:o}"));
        fs::create_dir_all(&insecure_dir).unwrap();
        fs::set_permissions(&insecure_dir, fs::Permissions::from_mode(mode)).unwrap();
        let res = TelemetryVault::open(&insecure_dir.join("speedtest.db"));
        fs::set_permissions(&insecure_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            res.is_err(),
            "expected world-writable mode {mode:o} to fail"
        );
    }
}

#[test]
fn rejects_symlinked_db_sidecar_and_parent() {
    let tmp = TempDirGuard::new("symlink");
    let target = tmp.0.join("real.db");
    fs::write(&target, b"").unwrap();

    let sym_db = tmp.0.join("sym.db");
    symlink(&target, &sym_db).unwrap();
    assert!(TelemetryVault::open(&sym_db).is_err());

    let normal_db = tmp.0.join("normal.db");
    let wal_link = tmp.0.join("normal.db-wal");
    symlink(&target, &wal_link).unwrap();
    assert!(TelemetryVault::open(&normal_db).is_err());

    let journal_db = tmp.0.join("journal.db");
    let journal_link = tmp.0.join("journal.db-journal");
    symlink(&target, &journal_link).unwrap();
    assert!(TelemetryVault::open(&journal_db).is_err());

    let real_dir = tmp.0.join("real_dir");
    fs::create_dir_all(&real_dir).unwrap();
    let sym_dir = tmp.0.join("sym_dir");
    symlink(&real_dir, &sym_dir).unwrap();
    assert!(TelemetryVault::open(&sym_dir.join("sub.db")).is_err());
}

fn write_test_bbolt_meta_page(
    buf: &mut [u8],
    pgid: u64,
    page_size: u32,
    root_pgid: u64,
    txid: u64,
) {
    buf.fill(0);
    buf[0..8].copy_from_slice(&pgid.to_le_bytes());
    buf[8..10].copy_from_slice(&BBOLT_META_FLAG.to_le_bytes());
    buf[16..20].copy_from_slice(&BBOLT_MAGIC.to_le_bytes());
    buf[20..24].copy_from_slice(&BBOLT_VERSION.to_le_bytes());
    buf[24..28].copy_from_slice(&page_size.to_le_bytes());
    buf[32..40].copy_from_slice(&root_pgid.to_le_bytes());
    buf[56..64].copy_from_slice(&(pgid + 5).to_le_bytes());
    buf[64..72].copy_from_slice(&txid.to_le_bytes());
    let checksum = fnv1a_64(&buf[16..72]);
    buf[72..80].copy_from_slice(&checksum.to_le_bytes());
}

fn build_leaf_page_bytes(pgid: u64, page_len: usize, items: &[(u32, &[u8], &[u8])]) -> Vec<u8> {
    let mut page = vec![0u8; page_len];
    page[0..8].copy_from_slice(&pgid.to_le_bytes());
    page[8..10].copy_from_slice(&BBOLT_LEAF_FLAG.to_le_bytes());
    page[10..12].copy_from_slice(&(items.len() as u16).to_le_bytes());
    let mut data_cursor = BBOLT_PAGE_HEADER_BYTES + items.len() * 16;
    for (idx, (eflags, k, v)) in items.iter().enumerate() {
        let elem_off = BBOLT_PAGE_HEADER_BYTES + idx * 16;
        let pos = (data_cursor - elem_off) as u32;
        page[elem_off..elem_off + 4].copy_from_slice(&eflags.to_le_bytes());
        page[elem_off + 4..elem_off + 8].copy_from_slice(&pos.to_le_bytes());
        page[elem_off + 8..elem_off + 12].copy_from_slice(&(k.len() as u32).to_le_bytes());
        page[elem_off + 12..elem_off + 16].copy_from_slice(&(v.len() as u32).to_le_bytes());
        page[data_cursor..data_cursor + k.len()].copy_from_slice(k);
        data_cursor += k.len();
        page[data_cursor..data_cursor + v.len()].copy_from_slice(v);
        data_cursor += v.len();
    }
    page
}

#[tokio::test]
async fn migrates_legacy_bbolt_v2_records_both_paged_and_inline_buckets_and_preserves_backup() {
    let page_size = 4096usize;
    let mut archive = vec![0u8; page_size * 5];

    // Page 0: older meta (txid=1, bogus root 99); Page 1: newer committed meta (txid=2, root=2)
    write_test_bbolt_meta_page(&mut archive[0..page_size], 0, page_size as u32, 99, 1);
    write_test_bbolt_meta_page(
        &mut archive[page_size..page_size * 2],
        1,
        page_size as u32,
        2,
        2,
    );

    // Inline sub-bucket value (16-byte bucket header with root=0 + embedded leaf page)
    let inline_json = br#"{"uuid":"01JABCDEFGHJKMNPQRSTVWXYZ2","timestamp":"2026-11-15T10:02:00.000Z","ip":"198.51.100.8","dl":"888.88","ul":"444.44","ping":"2.50","jitter":"0.25","extra":"inline-bucket"}"#;
    let inline_leaf = build_leaf_page_bytes(
        0,
        320,
        &[(0, b"01JABCDEFGHJKMNPQRSTVWXYZ2", inline_json.as_slice())],
    );
    let mut inline_bucket_val = vec![0u8; 16 + inline_leaf.len()];
    inline_bucket_val[16..].copy_from_slice(&inline_leaf);

    // Normal sub-bucket value pointing to branch page 3
    let mut paged_bucket_val = [0u8; 16];
    paged_bucket_val[0..8].copy_from_slice(&3u64.to_le_bytes());

    // Page 2: root leaf page containing both buckets
    let root_page = build_leaf_page_bytes(
        2,
        page_size,
        &[
            (
                BBOLT_BUCKET_LEAF_FLAG,
                b"inline_speedtest",
                &inline_bucket_val,
            ),
            (BBOLT_BUCKET_LEAF_FLAG, b"speedtest", &paged_bucket_val),
        ],
    );
    archive[page_size * 2..page_size * 3].copy_from_slice(&root_page);

    // Page 3: branch page pointing to leaf page 4
    {
        let branch = &mut archive[page_size * 3..page_size * 4];
        branch[0..8].copy_from_slice(&3u64.to_le_bytes());
        branch[8..10].copy_from_slice(&BBOLT_BRANCH_FLAG.to_le_bytes());
        branch[10..12].copy_from_slice(&1u16.to_le_bytes());
        let elem_off = BBOLT_PAGE_HEADER_BYTES;
        let key = b"01JABCDEFGHJKMNPQRSTVWXYZ1";
        branch[elem_off..elem_off + 4].copy_from_slice(&16u32.to_le_bytes());
        branch[elem_off + 4..elem_off + 8].copy_from_slice(&(key.len() as u32).to_le_bytes());
        branch[elem_off + 8..elem_off + 16].copy_from_slice(&4u64.to_le_bytes());
        branch[elem_off + 16..elem_off + 16 + key.len()].copy_from_slice(key);
    }

    // Page 4: leaf page with Go speedtest-go PascalCase TelemetryData record
    let go_json = br#"{"UUID":"01JABCDEFGHJKMNPQRSTVWXYZ1","Timestamp":"2026-11-15T10:01:00.000Z","IPAddress":"198.51.100.7","ISPInfo":"{\"processedString\":\"198.51.100.7 - ExampleISP\"}","Extra":"paged-bucket","UserAgent":"GoSpeedtest/1.1","Language":"en-US","Download":"777.77","Upload":"333.33","Ping":"3.10","Jitter":"0.40","Log":"ok"}"#;
    let leaf_page = build_leaf_page_bytes(
        4,
        page_size,
        &[(0, b"01JABCDEFGHJKMNPQRSTVWXYZ1", go_json.as_slice())],
    );
    archive[page_size * 4..page_size * 5].copy_from_slice(&leaf_page);

    let tmp = TempDirGuard::new("bolt-v2-import");
    let db_path = tmp.0.join("speedtest.db");
    fs::write(&db_path, &archive).unwrap();

    let vault = TelemetryVault::open(&db_path).expect("open & migrate bbolt v2");
    let bak_path = tmp.0.join("speedtest.db.bolt.bak");
    assert_eq!(fs::read(&bak_path).unwrap(), archive);
    assert_eq!(
        fs::metadata(&bak_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let recent = vault.list_recent(10).await.unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0].uuid, "01JABCDEFGHJKMNPQRSTVWXYZ2");
    assert_eq!(recent[0].dl, "888.88");
    assert_eq!(recent[0].extra, "inline-bucket");
    assert_eq!(recent[1].uuid, "01JABCDEFGHJKMNPQRSTVWXYZ1");
    assert_eq!(recent[1].dl, "777.77");
    assert_eq!(recent[1].extra, "paged-bucket");

    let by_id = vault
        .get_by_uuid("01JABCDEFGHJKMNPQRSTVWXYZ1".to_string())
        .await
        .unwrap()
        .expect("migrated record retrievable by ULID");
    assert_eq!(by_id.ul, "333.33");
    assert_eq!(by_id.ip, "198.51.100.7");

    // Cyclic branch page self-reference must be rejected cleanly
    let mut cyclic = archive.clone();
    let self_off = page_size * 3 + BBOLT_PAGE_HEADER_BYTES + 8;
    cyclic[self_off..self_off + 8].copy_from_slice(&3u64.to_le_bytes());
    assert!(parse_boltdb_telemetry_bytes(&cyclic).is_err());

    // Crash-resumable migration: simulate process crash right after BoltDB was renamed to
    // `speedtest.db.bolt.bak` (before SQLite imported rows), and confirm next startup
    // discovers `.bolt.bak`, imports records once, and records legacy raw IDs.
    let crash_tmp = TempDirGuard::new("bolt-crash-resume");
    let crash_db = crash_tmp.0.join("speedtest.db");
    let crash_bak = crash_tmp.0.join("speedtest.db.bolt.bak");
    fs::write(&crash_bak, &archive).unwrap();
    let resumed = TelemetryVault::open(&crash_db).expect("resume interrupted bolt migration");
    assert_eq!(resumed.list_recent(10).await.unwrap().len(), 2);
    assert!(resumed
        .is_legacy_raw_id("01JABCDEFGHJKMNPQRSTVWXYZ1".to_string())
        .await
        .unwrap());

    // In-memory vault supports full telemetry lifecycle without touching disk
    let mem_vault = TelemetryVault::open_in_memory(10).expect("in-memory vault");
    assert_eq!(mem_vault.path(), Path::new(":memory:"));
}

#[tokio::test]
async fn reopen_enforces_lowered_max_rows_and_mixed_offset_timestamp_ordering() {
    let tmp = TempDirGuard::new("reopen-retention-offsets");
    let db_path = tmp.0.join("speedtest.db");

    // 1. Insert 3 records with mixed timezone offsets where row insertion order != UTC chronological order:
    // - r1: 2026-11-15T18:00:00+02:00 == 16:00:00Z (middle)
    // - r2: 2026-11-15T15:30:00Z       == 15:30:00Z (oldest, inserted 2nd!)
    // - r3: 2026-11-15 16:45:00.250 +0000 UTC m=+12.34 == 16:45:00.250Z (newest, Go time.Time.String())
    {
        let v = TelemetryVault::open_with_max_rows(&db_path, 10).unwrap();
        for (uuid, ts, dl) in [
            (
                "01JABCDEFGHJKMNPQRSTVWXYA1",
                "2026-11-15T18:00:00+02:00",
                "200.0",
            ),
            (
                "01JABCDEFGHJKMNPQRSTVWXYA2",
                "2026-11-15T15:30:00Z",
                "100.0",
            ),
            (
                "01JABCDEFGHJKMNPQRSTVWXYA3",
                "2026-11-15 16:45:00.250 +0000 UTC m=+12.345",
                "300.0",
            ),
        ] {
            v.insert_with_mode(
                NewTelemetryRecord {
                    uuid: uuid.to_string(),
                    timestamp: ts.to_string(),
                    ip: "0.0.0.0".to_string(),
                    ispinfo: String::new(),
                    extra: String::new(),
                    ua: String::new(),
                    lang: String::new(),
                    dl: dl.to_string(),
                    ul: "50.0".to_string(),
                    ping: "4.0".to_string(),
                    jitter: "0.5".to_string(),
                    log: String::new(),
                },
                true,
            )
            .await
            .unwrap();
        }

        let ordered = v.list_recent(10).await.unwrap();
        let uuids: Vec<&str> = ordered.iter().map(|r| r.uuid.as_str()).collect();
        assert_eq!(
            uuids,
            vec![
                "01JABCDEFGHJKMNPQRSTVWXYA3",
                "01JABCDEFGHJKMNPQRSTVWXYA1",
                "01JABCDEFGHJKMNPQRSTVWXYA2",
            ],
            "list_recent must order by parsed UTC epoch ms, not string or rowid order"
        );
    }

    // 2. Reopen the existing SQLite DB with lowered `max_rows = 2` (with NO BoltDB import);
    // the oldest UTC record (`A2`, 15:30Z) must be pruned immediately on reopen even though it had higher `id` than `A1`!
    let v_reopened = TelemetryVault::open_with_max_rows(&db_path, 2).unwrap();
    let after_reopen = v_reopened.list_recent(10).await.unwrap();
    let kept_uuids: Vec<&str> = after_reopen.iter().map(|r| r.uuid.as_str()).collect();
    assert_eq!(
        kept_uuids,
        vec!["01JABCDEFGHJKMNPQRSTVWXYA3", "01JABCDEFGHJKMNPQRSTVWXYA1"]
    );
    assert!(!v_reopened
        .is_legacy_raw_id("01JABCDEFGHJKMNPQRSTVWXYA2".to_string())
        .await
        .unwrap());
}
