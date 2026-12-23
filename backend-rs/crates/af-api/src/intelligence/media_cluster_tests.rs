use super::mediaflow::{is_mediaflow_extension, MEDIAFLOW_SCAN_CURSORS};
use super::scan_cursor::{run_auto_continuing_scan, MAX_SCAN_DEPTH};

#[test]
fn test_media_scan_10001_files_reports_partial_cursor_and_resumes_to_completion() {
    let tmp = std::env::temp_dir().join(format!("af-scan-paged-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(tmp.join("Season_01")).unwrap();
    std::fs::create_dir_all(tmp.join("Season_02")).unwrap();

    for idx in 0..4usize {
        std::fs::write(
            tmp.join("Season_01").join(format!("ep_{:05}.mkv", idx)),
            b"",
        )
        .unwrap();
    }
    for idx in 4..8usize {
        std::fs::write(
            tmp.join("Season_02").join(format!("ep_{:05}.mkv", idx)),
            b"",
        )
        .unwrap();
    }

    // First scan hits max_files (5), surfaces explicit truncation + next_cursor
    let page1 = run_auto_continuing_scan(
        &tmp,
        None,
        false,
        &MEDIAFLOW_SCAN_CURSORS,
        5,
        MAX_SCAN_DEPTH,
        is_mediaflow_extension,
    );
    assert_eq!(page1.files.len(), 5);
    assert!(page1.truncated);
    assert!(page1.truncated_by_limit);
    let cursor = page1
        .next_cursor
        .clone()
        .expect("truncated paged scan must surface next_cursor");
    assert_eq!(cursor, "Season_02/ep_00004.mkv");

    // Second scan on the same root automatically resumes from cursor and reaches the final files
    let page2 = run_auto_continuing_scan(
        &tmp,
        None,
        false,
        &MEDIAFLOW_SCAN_CURSORS,
        5,
        MAX_SCAN_DEPTH,
        is_mediaflow_extension,
    );
    assert_eq!(page2.files.len(), 3);
    assert!(!page2.truncated);
    assert!(page2.next_cursor.is_none());
    assert!(page2.files[0].ends_with("Season_02/ep_00005.mkv"));
    assert!(page2.files[2].ends_with("Season_02/ep_00007.mkv"));

    let _ = std::fs::remove_dir_all(&tmp);
}
