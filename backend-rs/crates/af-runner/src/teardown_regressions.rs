use super::*;

#[tokio::test]
async fn teardown_success_respects_explicit_purge_and_only_then_clears_marker() {
    for purge in [false, true] {
        let fixture = TeardownFixture::new("");
        assert!(fixture.remove(purge).await.is_ok());
        assert!(!fixture.root.join("install/.znc.lock").exists());
        assert_eq!(
            fixture.root.join("var/lib/znc/configs/znc.conf").is_file(),
            !purge
        );
        assert!(fixture
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event.progress_pct == 100));
        let commands = fixture.runner.commands.lock().unwrap();
        assert_eq!(
            commands.iter().any(|(program, _)| program == "userdel"),
            purge
        );
        assert!(commands
            .iter()
            .any(|(program, arguments)| program == "apt-get"
                && arguments.contains(&if purge {
                    "purge".to_string()
                } else {
                    "remove".to_string()
                })));
        assert_eq!(
            commands.iter().any(|(program, arguments)| {
                program == "apt-get" && arguments.contains(&"autoremove".to_string())
            }),
            purge,
            "apt-get autoremove must run only when DELETE_DATA/purge is true"
        );
        if !purge {
            assert!(
                fixture
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|event| !event.message.contains("Purging ")),
                "non-purge teardown must not emit misleading 'Purging ' messages"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn teardown_data_path_failure_does_not_clear_marker_or_follow_symlink() {
    let fixture = TeardownFixture::new("");
    let data = fixture.root.join("var/lib/znc");
    let unrelated = fixture.root.join("var/lib/unrelated");
    fs::create_dir_all(&unrelated).unwrap();
    fs::write(unrelated.join("sentinel"), "unrelated data").unwrap();
    fs::remove_dir_all(&data).unwrap();
    std::os::unix::fs::symlink(&unrelated, &data).unwrap();
    assert!(fixture.remove(true).await.is_err());
    assert!(fixture.root.join("install/.znc.lock").is_file());
    assert!(unrelated.join("sentinel").is_file());
    assert!(!fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.progress_pct == 100));
}

#[derive(Clone, Default)]
#[allow(clippy::type_complexity)]
struct TeardownRunner {
    commands: Arc<StdMutex<Vec<(String, Vec<String>)>>>,
    fail_operation: String,
    fail_unit: String,
    unit_state: String,
    state_exit_code: i32,
    account_exit_code: i32,
}

impl CommandRunner for TeardownRunner {
    fn run_command<'a>(
        &'a self,
        program: &'a str,
        args: &'a [String],
        _envs: &'a [(String, String)],
        cancel: &'a CancellationToken,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<CommandOutput, PackageExecutorError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            cancel.check("teardown-fixture")?;
            self.commands
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec()));
            let operation = if program == "systemctl" {
                args.first().map(String::as_str).unwrap_or("")
            } else if program == "apt-get" {
                if args.iter().any(|argument| argument == "autoremove") {
                    "autoremove"
                } else {
                    "apt-get"
                }
            } else {
                program
            };
            if operation == "show" {
                return Ok(CommandOutput {
                    exit_code: self.state_exit_code,
                    stdout: self.unit_state.clone(),
                    stderr: String::new(),
                });
            }
            if program == "getent" {
                return Ok(CommandOutput {
                    exit_code: self.account_exit_code,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            Ok(CommandOutput {
                exit_code: if operation == self.fail_operation
                    && (self.fail_unit.is_empty() || args.contains(&self.fail_unit))
                {
                    1
                } else {
                    0
                },
                stdout: String::new(),
                stderr: format!("fixture {operation}"),
            })
        })
    }
}

struct TeardownFixture {
    root: PathBuf,
    runner: TeardownRunner,
    events: StdMutex<Vec<PackageProgressEvent>>,
}

impl TeardownFixture {
    fn new(fail_operation: &str) -> Self {
        let root = env::temp_dir().join(format!("af-teardown-{}", uuid::Uuid::new_v4()));
        for directory in [
            "install",
            "etc/systemd/system/znc.service.d",
            "var/lib/znc/configs",
        ] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        for (path, content) in [
            ("install/.znc.lock", "installed"),
            ("etc/systemd/system/znc.service", "fixture unit"),
            (
                "etc/systemd/system/znc.service.d/sandbox.conf",
                "fixture sandbox",
            ),
            ("var/lib/znc/configs/znc.conf", "retained configuration"),
        ] {
            fs::write(root.join(path), content).unwrap();
        }
        Self {
            root,
            runner: TeardownRunner {
                fail_operation: fail_operation.to_string(),
                ..Default::default()
            },
            events: StdMutex::new(Vec::new()),
        }
    }

    async fn remove(&self, purge: bool) -> Result<PackageExecutionOutcome, PackageExecutorError> {
        let _serial = super::tests::TEST_EXECUTION_SERIALIZER.lock().await;
        let mut environment = PackageExecutionEnv::isolated(&self.root);
        environment.delete_data = purge;
        DeclarativePackageExecutor::with_runner(environment, self.runner.clone())
            .execute_recipe(
                &get_declarative_recipe("znc").unwrap(),
                PackageAction::Remove,
                CancellationToken::new(),
                |event| self.events.lock().unwrap().push(event),
            )
            .await
    }
}

impl Drop for TeardownFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn teardown_failed_stop_blocks_explicit_purge() {
    assert_failed_stop_preserves_state(true).await;
}

async fn assert_failed_stop_preserves_state(purge: bool) {
    let fixture = TeardownFixture::new("stop");
    let outcome = fixture.remove(purge).await;
    let commands = fixture.runner.commands.lock().unwrap();
    println!("purge={purge} outcome={outcome:?} commands={commands:?}");
    assert!(
        outcome.is_err(),
        "an unproven stop must not report successful removal"
    );
    for path in [
        "install/.znc.lock",
        "etc/systemd/system/znc.service",
        "var/lib/znc/configs/znc.conf",
    ] {
        assert!(fixture.root.join(path).is_file(), "must retain {path}");
    }
    assert!(!commands
        .iter()
        .any(|(program, _)| ["apt-get", "userdel", "groupdel"].contains(&program.as_str())));
    assert!(!fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|event| event.progress_pct == 100));
}
