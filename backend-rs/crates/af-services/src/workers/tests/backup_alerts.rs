use super::*;
use crate::workers::backup_alerts::{remember_next_due, run_pass, schedule_unreadable};

const FAILED: &str = "Scheduled backup failed";
const RECOVERED: &str = "Scheduled backups are working again";

/// A database with two administrators, one other user and a scheduled backup that is due. The
/// backup folder is a file, so backups fail until [`Self::repair`].
struct Scheduler {
    root: PathBuf,
}

impl Scheduler {
    fn new() -> Self {
        let root = env::temp_dir().join(format!("af-backup-alerts-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        for key in ["AF_DB_PATH", "DB_PATH", "AETHERFLOW_DB_PATH"] {
            env::set_var(key, root.join("aetherflow.sqlite"));
        }
        env::set_var("AETHERFLOW_BACKUP_DIR", root.join("backups"));
        fs::write(root.join("backups"), b"in the way").unwrap();
        af_db::init_db().unwrap();
        ensure_smart_backup_columns();
        let scheduler = Self { root };
        scheduler.sql(
            "DELETE FROM users;
             INSERT INTO users (id, username, email, role) VALUES
                (1, 'owner', 'owner@example.test', 'admin'),
                (2, 'second', 'second@example.test', ' Admin '),
                (3, 'viewer', 'viewer@example.test', 'user');",
        );
        scheduler.due_in(-5);
        scheduler
    }

    fn sql(&self, sql: &str) {
        af_db::get_conn().unwrap().execute_batch(sql).unwrap();
    }

    fn due_in(&self, minutes: i64) {
        let due = (Utc::now() + chrono::Duration::minutes(minutes)).to_rfc3339();
        self.sql(&format!(
            "UPDATE settings SET backup_schedule_mode = 'smart', smart_backup_last_run = '',
                backup_next_run_at = '{due}' WHERE id = 1"
        ));
    }

    fn repair(&self) {
        fs::remove_file(self.root.join("backups")).unwrap();
    }

    /// Titles of the notifications one user has, oldest first.
    fn told(&self, user_id: i64) -> Vec<String> {
        let conn = af_db::get_conn().unwrap();
        let mut stmt = conn
            .prepare("SELECT title FROM notifications WHERE user_id = ?1 ORDER BY id")
            .unwrap();
        let titles = stmt.query_map([user_id], |row| row.get(0)).unwrap();
        titles.map(Result::unwrap).collect()
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn isolated(test: &str) -> bool {
    crate::inventory_regressions::isolated(&format!("workers::tests::backup_alerts::{test}"))
}

#[tokio::test]
async fn admins_are_told_once_when_backups_fail_and_once_when_they_recover() {
    if !isolated("admins_are_told_once_when_backups_fail_and_once_when_they_recover") {
        return;
    }
    let scheduler = Scheduler::new();
    for _ in 0..3 {
        assert_eq!(run_pass(check_and_run_smart_backup, None).await, None);
    }
    assert_eq!(scheduler.told(1), [FAILED]);
    assert_eq!(scheduler.told(2), [FAILED]);
    assert!(scheduler.told(3).is_empty());

    scheduler.repair();
    run_pass(check_and_run_smart_backup, None).await;
    // The second pass has nothing to do and nothing to say.
    run_pass(check_and_run_smart_backup, None).await;
    assert_eq!(scheduler.told(1), [FAILED, RECOVERED]);
    assert_eq!(scheduler.told(2), [FAILED, RECOVERED]);

    // A later run of failures is news again.
    run_pass(|| BackupPass::Failed("disk full".into()), None).await;
    assert_eq!(scheduler.told(1), [FAILED, RECOVERED, FAILED]);
}

#[tokio::test]
async fn admins_are_told_when_the_backup_job_crashes() {
    if !isolated("admins_are_told_when_the_backup_job_crashes") {
        return;
    }
    let scheduler = Scheduler::new();
    for _ in 0..2 {
        assert_eq!(run_pass(|| panic!("injected crash"), None).await, None);
    }
    assert_eq!(scheduler.told(1), [FAILED]);
}

#[tokio::test]
async fn a_database_outage_is_reported_once_the_database_is_back() {
    if !isolated("a_database_outage_is_reported_once_the_database_is_back") {
        return;
    }
    let scheduler = Scheduler::new();
    scheduler.repair();

    // Nothing is due, so an outage delays no backup and there is nothing to tell.
    scheduler.due_in(60);
    run_pass(check_and_run_smart_backup, None).await;
    assert_eq!(schedule_unreadable(&"busy"), BackupPass::NotDue);

    // The backup becomes due while the database is unavailable.
    remember_next_due(Some(Utc::now()));
    let only_writer = af_db::get_conn().unwrap();
    let unreported = run_pass(check_and_run_smart_backup, None).await;
    assert!(unreported.is_some(), "the report must not be lost");
    drop(only_writer);
    assert!(scheduler.told(1).is_empty());

    scheduler.due_in(-5);
    assert_eq!(run_pass(check_and_run_smart_backup, unreported).await, None);
    assert_eq!(scheduler.told(1), [FAILED, RECOVERED]);
}

#[tokio::test]
async fn switching_scheduled_backups_off_ends_the_run_of_failures_silently() {
    if !isolated("switching_scheduled_backups_off_ends_the_run_of_failures_silently") {
        return;
    }
    let scheduler = Scheduler::new();
    run_pass(check_and_run_smart_backup, None).await;
    scheduler
        .sql("UPDATE settings SET backup_schedule_mode = 'manual', smart_backup_enabled = 'false'");
    run_pass(check_and_run_smart_backup, Some("never stored".into())).await;
    scheduler.repair();
    scheduler.due_in(-5);
    run_pass(check_and_run_smart_backup, None).await;
    assert_eq!(scheduler.told(1), [FAILED]);
}
