use super::*;
use crate::inventory_regressions::{isolated, Fixture};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, Notify, Semaphore};

#[derive(Clone)]
enum Reply {
    Bytes(Vec<u8>),
    Held(Arc<Semaphore>, Vec<u8>),
}

struct Runner {
    socket: PathBuf,
    reply: Arc<Mutex<Reply>>,
    active: Arc<AtomicUsize>,
    idle: Arc<Notify>,
    requests: mpsc::UnboundedReceiver<()>,
    task: tokio::task::JoinHandle<()>,
}

fn short_socket_path(filename: &str) -> PathBuf {
    let candidate = env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir)
        .join(filename);
    if candidate.as_os_str().len() < 95 {
        candidate
    } else {
        PathBuf::from("/tmp").join(filename)
    }
}

impl Runner {
    fn new(reply: Reply) -> Self {
        let socket = short_socket_path(&format!(
            "nm-{}.sock",
            &uuid::Uuid::new_v4().to_string()[..8]
        ));
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        env::set_var("AETHERFLOW_RUNNER_SOCK", &socket);
        let reply = Arc::new(Mutex::new(reply));
        let active = Arc::new(AtomicUsize::new(0));
        let idle = Arc::new(Notify::new());
        let (sender, requests) = mpsc::unbounded_channel();
        let open_fds: Arc<Mutex<Vec<std::os::fd::RawFd>>> = Arc::new(Mutex::new(Vec::new()));
        let task = {
            let reply = reply.clone();
            let active = active.clone();
            let idle = idle.clone();
            let open_fds = open_fds.clone();
            tokio::spawn(async move {
                use std::os::fd::AsRawFd;
                fn peer_fd_still_connected(fd: std::os::fd::RawFd) -> bool {
                    extern "C" {
                        fn recv(
                            socket: std::os::raw::c_int,
                            buf: *mut std::os::raw::c_void,
                            len: usize,
                            flags: std::os::raw::c_int,
                        ) -> isize;
                    }
                    const MSG_PEEK: std::os::raw::c_int = 0x02;
                    const MSG_DONTWAIT: std::os::raw::c_int = 0x40;
                    let mut byte = 0u8;
                    let rc = unsafe {
                        recv(
                            fd,
                            (&mut byte as *mut u8).cast(),
                            1,
                            MSG_PEEK | MSG_DONTWAIT,
                        )
                    };
                    if rc < 0 {
                        let err = std::io::Error::last_os_error();
                        matches!(
                            err.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        )
                    } else {
                        rc > 0
                    }
                }
                let mut peers = tokio::task::JoinSet::new();
                loop {
                    tokio::select! {
                        accepted = listener.accept() => {
                            let (mut stream, _) = accepted.unwrap();
                            let reply = reply.lock().unwrap().clone();
                            let active = active.clone();
                            let idle = idle.clone();
                            let open_fds = open_fds.clone();
                            let sender = sender.clone();
                            peers.spawn(async move {
                                let mut request = Vec::new();
                                let mut buffer = [0; 1024];
                                loop {
                                    let received = stream.read(&mut buffer).await.unwrap();
                                    assert!(received > 0);
                                    request.extend_from_slice(&buffer[..received]);
                                    assert!(request.len() < 4096);
                                    let text = String::from_utf8_lossy(&request);
                                    if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                                        let length = headers.lines().find_map(|line| line.strip_prefix("Content-Length: ")).unwrap().parse::<usize>().unwrap();
                                        if body.len() == length {
                                            assert!(headers.starts_with("POST /v1/app-meta HTTP/1.1"));
                                            break;
                                        }
                                    }
                                }
                                let peer_fd = stream.as_raw_fd();
                                {
                                    let mut fds = open_fds.lock().unwrap();
                                    let before = fds.len();
                                    fds.retain(|&fd| peer_fd_still_connected(fd));
                                    let reaped = before - fds.len();
                                    if reaped > 0 {
                                        active.fetch_sub(reaped, Ordering::SeqCst);
                                        idle.notify_waiters();
                                    }
                                    fds.push(peer_fd);
                                    active.fetch_add(1, Ordering::SeqCst);
                                }
                                let release_peer = |fd: std::os::fd::RawFd| {
                                    let mut fds = open_fds.lock().unwrap();
                                    if let Some(pos) = fds.iter().position(|&x| x == fd) {
                                        fds.swap_remove(pos);
                                        active.fetch_sub(1, Ordering::SeqCst);
                                        idle.notify_waiters();
                                    }
                                };
                                let _ = sender.send(());
                                match reply {
                                    Reply::Bytes(bytes) => {
                                        if let Some((last, prefix)) = bytes.split_last() {
                                            let _ = stream.write_all(prefix).await;
                                            release_peer(peer_fd);
                                            let _ = stream.write_all(&[*last]).await;
                                        } else {
                                            release_peer(peer_fd);
                                        }
                                    }
                                    Reply::Held(gate, bytes) => {
                                        let permit = gate.acquire().await.unwrap();
                                        permit.forget();
                                        if let Some((last, prefix)) = bytes.split_last() {
                                            let _ = stream.write_all(prefix).await;
                                            release_peer(peer_fd);
                                            let _ = stream.write_all(&[*last]).await;
                                        } else {
                                            release_peer(peer_fd);
                                        }
                                    }
                                }
                                release_peer(peer_fd);
                            });
                        }
                        Some(result) = peers.join_next(), if !peers.is_empty() => { result.unwrap(); }
                    }
                }
            })
        };
        Self {
            socket,
            reply,
            active,
            idle,
            requests,
            task,
        }
    }

    async fn request(&mut self) {
        tokio::time::timeout(Duration::from_secs(4), self.requests.recv())
            .await
            .unwrap()
            .unwrap();
    }

    async fn drained(&self) {
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let notification = self.idle.notified();
                if self.active.load(Ordering::SeqCst) == 0 {
                    break;
                }
                notification.await;
            }
        })
        .await
        .expect("metadata transports must close, not linger after the collector");
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.task.abort();
        let _ = fs::remove_file(&self.socket);
    }
}

fn response(api_key: &str, port: i32) -> Vec<u8> {
    let output = serde_json::json!({"api_key": api_key, "configured_port": port}).to_string();
    let body = serde_json::json!({"success": true, "output": output, "error": ""}).to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn native_fixture(count: usize) -> Fixture {
    let fixture = Fixture::new();
    af_db::init_db().unwrap();
    let packages: Vec<_> = (0..count)
        .map(|index| {
            let name = format!("native-fiction-{index}");
            fixture.install(&name);
            let mut package = Fixture::package(&name, "systemd", &name);
            package["lock_file"] =
                serde_json::json!(fixture.root.join(format!("install/.{name}.lock")));
            package["default_port"] = serde_json::json!(19090);
            package
        })
        .collect();
    fixture.write_packages(&packages);
    env::remove_var("AETHERFLOW_FS_ROOT");
    env::remove_var("AETHERFLOW_CONFIG_ROOT");
    clear_service_status_cache();
    mutators::clear_app_runtime_meta_cache();
    fixture
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_transport_rejects_oversized_metadata() {
    if !isolated("native_metadata_regressions::native_transport_rejects_oversized_metadata") {
        return;
    }
    let _fixture = native_fixture(0);
    let runner = Runner::new(Reply::Bytes(response(&"x".repeat(128 * 1024), 12345)));
    let meta = tokio::task::spawn_blocking(|| mutators::get_app_runtime_meta("native-large"))
        .await
        .unwrap();
    assert!(
        meta.api_key.is_empty(),
        "unbounded runner reply was accepted"
    );
    assert_eq!(meta.configured_port, 0);
    runner.drained().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_metadata_invalidation_discards_in_flight_credentials() {
    if !isolated(
        "native_metadata_regressions::native_metadata_invalidation_discards_in_flight_credentials",
    ) {
        return;
    }
    let _fixture = native_fixture(1);
    let gate = Arc::new(Semaphore::new(0));
    let mut runner = Runner::new(Reply::Held(gate.clone(), response("old-key", 12345)));
    let pending = tokio::task::spawn_blocking(get_active_services);
    runner.request().await;
    mutators::clear_app_runtime_meta_cache();
    *runner.reply.lock().unwrap() = Reply::Bytes(response("new-key", 23456));
    gate.add_permits(1);
    let services = pending.await.unwrap().unwrap();
    assert_ne!(services["native-fiction-0"].api_key, "old-key");
    let services = tokio::task::spawn_blocking(get_active_services)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(services["native-fiction-0"].api_key, "new-key");
    assert_eq!(services["native-fiction-0"].active_port, 23456);
    runner.drained().await;
}
