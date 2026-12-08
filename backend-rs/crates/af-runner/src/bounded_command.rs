//! Bounded command capture with supervised process-group cleanup (`SEC-02`).
//!
//! Re-exports the crate-DAG-lowest process-group supervisor from
//! [`af_release::process_group`] so `af-runner` and `af-release` share a single
//! tracked implementation.

pub use af_release::process_group::*;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io;
    use std::path::Path;
    use std::time::Duration;
    use tokio::process::Command;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/bash");
        command.args(["-c", script]);
        command
    }

    async fn wait_for(path: &Path) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !path.exists() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn completed_commands_release_inherited_locks_before_returning() {
        let test =
            "bounded_command::tests::completed_commands_release_inherited_locks_before_returning";
        if std::env::var("AF_COMPLETED_COMMAND_TEST_CHILD").as_deref() != Ok(test) {
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env("AF_COMPLETED_COMMAND_TEST_CHILD", test)
                .status()
                .unwrap()
                .success());
            return;
        }
        let root =
            std::env::temp_dir().join(format!("af-command-release-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let lock = root.join("maintenance.lock");
        for iteration in 0..256 {
            let guard = af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO).unwrap();
            let mut command = shell(if iteration % 2 == 0 {
                "exit 0"
            } else {
                "exit 7"
            });
            guard.preserve_in_child(command.as_std_mut()).unwrap();
            drop(guard);
            let result = output(command, Duration::from_secs(2), 1024).await.unwrap();
            assert_eq!(
                result.status.code(),
                Some(if iteration % 2 == 0 { 0 } else { 7 })
            );
            let released = af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO);
            assert!(
                released.is_ok(),
                "completed command retained its lock: {released:?}"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn captures_nonzero_status_and_refuses_unbounded_output() {
        let out = output(
            shell("printf ok; printf diagnostic >&2; exit 7"),
            Duration::from_secs(2),
            1024,
        )
        .await
        .unwrap();
        assert_eq!(out.status.code(), Some(7));
        assert_eq!(out.stdout, b"ok");
        assert_eq!(out.stderr, b"diagnostic");
        for script in ["yes", "yes >&2"] {
            let error = output(shell(script), Duration::from_secs(2), 64)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[tokio::test]
    async fn timeout_and_cancellation_kill_descendants_and_release_guard_only_after_cleanup() {
        for cancel in [false, true] {
            let root = std::env::temp_dir().join(format!("af-command-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let lock = root.join("maintenance.lock");
            let pid_file = root.join("child.pid");
            let guard = af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO).unwrap();
            let script = "sleep 60 & echo $! > \"$AF_CHILD_PID\"; wait";
            let mut command = shell(script);
            command.env("AF_CHILD_PID", &pid_file);
            guard.preserve_in_child(command.as_std_mut()).unwrap();
            let task = tokio::spawn(output(command, Duration::from_millis(200), 1024));
            wait_for(&pid_file).await;
            let child: i32 = std::fs::read_to_string(&pid_file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            drop(guard);
            assert!(af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO).is_err());
            if cancel {
                task.abort();
                let _ = task.await;
            } else {
                assert_eq!(
                    task.await.unwrap().unwrap_err().kind(),
                    io::ErrorKind::TimedOut
                );
            }
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let stat =
                        std::fs::read_to_string(format!("/proc/{child}/stat")).unwrap_or_default();
                    let alive = stat
                        .rsplit_once(") ")
                        .is_some_and(|(_, fields)| !fields.starts_with("Z "));
                    if !alive
                        && af_release::ReleaseLockGuard::acquire(&lock, Duration::ZERO).is_ok()
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn child_retaining_a_pipe_after_leader_exit_is_still_bounded() {
        let error = output(shell("sleep 60 & exit 0"), Duration::from_millis(100), 1024)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn successful_command_with_closed_stdio_background_descendant_kills_group_before_return()
    {
        let root = std::env::temp_dir().join(format!("af-command-succ-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let pid_file = root.join("descendant.pid");
        let mut command =
            shell("nohup sleep 60 >/dev/null 2>&1 </dev/null & echo $! > \"$AF_BG_PID\"; exit 0");
        command.env("AF_BG_PID", &pid_file);
        let out = output(command, Duration::from_secs(2), 1024).await.unwrap();
        assert!(out.status.success());
        let child_pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let stat = std::fs::read_to_string(format!("/proc/{child_pid}/stat")).unwrap_or_default();
        let alive = stat.rsplit_once(") ").is_some_and(|(_, fields)| {
            !matches!(fields.split_whitespace().next(), Some("Z" | "X"))
        });
        assert!(
            !alive,
            "background descendant pid={child_pid} stayed alive after successful bounded_command::output return"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
