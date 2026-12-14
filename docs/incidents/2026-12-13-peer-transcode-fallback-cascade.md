# Incident Postmortem: 2026-12-13 Peer Transcode Fallback Cascade

**Date:** 2026-12-13  
**Impact:** ~9-hour HTTP/2 outage across all HTTPS virtual hosts on the Jellyfin host (~12:55–21:46 UTC), followed by a faster HTTP/1.1 Apache `mpm_event` thread leak (~21:57–22:33 UTC) until Jellyfin was restarted.  
**Components involved:** AetherFlow distributed peer transcoding (`af-api`, `af-transcode`, `af-release`, `af-runner`, `deploy/release-manager.sh`), Jellyfin 12.4 (`TranscodeManager` / `DynamicHlsController`), and Apache 2.4 (`mod_proxy_http` / `mod_http2`) on `libapr` 1.7.5.

---

## Summary

A multi-layer fault cascade turned an unavailable remote transcode worker on a storage peer into an all-vhost reverse-proxy outage on the Jellyfin host:

1. **Storage peer worker crash loop (`203/EXEC`):** `af-transcode-worker.service` on the storage peer referenced an older release directory that release pruning (`MAX_RELEASES=3`) had removed, causing the worker unit to restart continuously for ~5 days without tripping a systemd failure state or surfacing a peer health alert. (The unit-reconciliation header bug and Stage 3 handoff were already fixed in [#31](https://github.com/McEveritts/AetherFlow/pull/31) and [#35](https://github.com/McEveritts/AetherFlow/pull/35).)
2. **AetherFlow failed closed instead of falling back locally:** The storage peer's inbound `/peer/v1/transcode/jobs` handler upgraded the HTTP connection to a WebSocket (`101 Switching Protocols`) **before** connecting to `/run/aetherflow-transcode-worker/worker.sock`. Connecting inside the upgraded session failed with `ENOENT` and sent `Frame::Error(WorkerFailed)` **after** the dispatcher had already written `Frame::Start`. Because the dispatcher treated every post-`Start` error before `Frame::Started` as an ambiguous remote execution state, it refused to emit `Frame::RunLocal` and returned an error to the `ffmpeg` shim, which exited with code `1`. Peer health checks ignored worker-socket readiness, and the fixed 60-second unhealthy cooldown re-admitted the dead peer every minute—failing 8 of 26 transcode starts that day.
3. **Jellyfin 12.4 playlist deadlock:** When `ffmpeg` exits non-zero during startup, Jellyfin 12.4's `TranscodeManager.StartFfMpeg` throws `FfmpegException` (HTTP `500`) without removing the newly registered `TranscodingJob` or decrementing its initial `ActiveRequestCount = 1`. The next dynamic HLS request for the same playlist acquires the per-playlist `AsyncKeyedLock` and spins forever in `WaitForActiveTranscodingRequests` (`while (job?.ActiveRequestCount > 0) Task.Delay(100)`) using an unlinked `CancellationTokenSource` that ignores `HttpContext.RequestAborted`. All subsequent retries for that playlist block forever on the lock with zero response bytes.
4. **Apache / `libapr` 1.7.5 infinite proxy wait:** The reverse proxy configured `ProxyTimeout 3600` (`3,600,000,000` µs). In `libapr` 1.7.5's `apr_wait_for_io_or_timeout()`, the 64-bit microsecond timeout is narrowed to a signed 32-bit `int` before millisecond conversion (`0xD693A400` → `-694,967,296`). Any timeout from `2148 s` to `4294 s` becomes a negative `poll(2)` timeout—an **infinite wait**. A looping HLS client retrying the poisoned segment every ~15 seconds pinned all `H2MaxWorkers` (`64` per Apache child, shared across every HTTP/2 virtual host) without triggering `mpm_event` child scaling, taking down HTTP/2 for all virtual hosts. Switching the Jellyfin virtual host to `Protocols http/1.1` stopped HTTP/2 multiplexing and shifted the leak directly onto `mpm_event` threads (~12 threads/min) until restarting Jellyfin cleared the in-memory playlist lock.

Each layer amplified the next:

- Without the AetherFlow fail-closed behavior when `worker.sock` was missing, the transcode would have fallen back locally on the Jellyfin host instead of exiting `1`.
- Without the Jellyfin 12.4 zombie-job / lock-holding wait bug, retries would have returned fast errors instead of hanging forever.
- Without the `ProxyTimeout 3600` / `libapr` 32-bit truncation, stuck proxy requests would have timed out rather than pinning every shared worker indefinitely.

---

## Sanitized Timeline (UTC)

| Time (UTC) | Component | Event |
| :--- | :--- | :--- |
| **~2026-12-08** *(inferred)* | Storage peer | Release pruning (`MAX_RELEASES=3`) removes an older release directory still referenced by `af-transcode-worker.service`'s `ExecStart`. The worker enters a `203/EXEC` restart loop (`RestartSec=2`, ~2.22 s/restart). Because systemd's default `StartLimitIntervalSec=10s` / `StartLimitBurst=5` never triggers when 5 restarts span ~11.1 s, the unit loops >212,000 times without entering `failed`. |
| **2026-12-11 14:56–17:57** | Jellyfin host ↔ Storage peer | Early transcode failures hit the dead peer and begin pinning a small number of HTTP/2 streams. A looping HLS client begins re-fetching one cached segment every ~15 s (served with HTTP `200` from disk while the segment remains cached). |
| **2026-12-13 00:57–03:49** | Jellyfin host ↔ Storage peer | Seven loopback client transcodes fail with `WorkerFailed` (shim exit `1`). Six poison their playlist locks in Jellyfin memory, but the loopback client bypasses Apache, stops after ~34–45 s, and starts new sessions with new playlist hashes. |
| **2026-12-13 11:38:16** | Jellyfin host | Jellyfin's scheduled 24-hour `"Clean Transcode Directory"` task removes cached transcode segments older than 24 h, including the ~41.7 h-old segment being polled by the looping HLS client. |
| **2026-12-13 11:38:21** | Jellyfin host ↔ Storage peer | The next segment request misses disk cache and starts `ffmpeg` via the AetherFlow shim. The storage peer upgrades the WebSocket (`101`), fails to open `worker.sock`, and emits `WorkerFailed`; the dispatcher refuses `RunLocal` and the shim exits `1` in 24 ms. Jellyfin returns HTTP `500` and leaves a zombie `TranscodingJob` (`ActiveRequestCount = 1`) in memory. |
| **2026-12-13 11:38:36 →** | Jellyfin host | The next retry for the same playlist acquires the playlist lock and spins forever in `WaitForActiveTranscodingRequests`. Subsequent retries queue forever on the lock; Apache waits indefinitely in `poll(-694967296)`. |
| **2026-12-13 ~12:55** | Jellyfin host | All 192 `h2_workers` across the 3 initial Apache children are pinned (`64/64` each). HTTP/2 collapses across all HTTPS virtual hosts (`0` completions from `13:25` to `17:15 UTC`) because `mpm_event` retains >64 idle MPM threads and spawns no new children. |
| **2026-12-13 17:23–21:42** | Jellyfin host | An HTTP/1.1 traffic burst spawns 2 additional Apache children (+128 `h2_workers`), briefly restoring partial HTTP/2 before all `320/320` `h2_workers` fill by `21:42 UTC`. |
| **2026-12-13 21:46–21:48** | Both hosts | Apache is restarted (`SIGKILL` needed on wedged children); the storage peer deploys a newer nightly build that reconciles `af-transcode-worker.service` to `/opt/AetherFlow/current/bin/af-transcode worker` and restores the worker. Jellyfin's dead job remains wedged in memory, so Apache begins leaking again. |
| **2026-12-13 21:57** | Jellyfin host | Switching the Jellyfin virtual host to `Protocols http/1.1` eliminates HTTP/2 multiplexing and shifts the leak directly onto `mpm_event` threads at ~12 threads/min (397 pinned by `22:30 UTC`). |
| **2026-12-13 22:33** | Jellyfin host | Restarting Jellyfin clears the in-memory playlist lock and aborts the hung backend sockets (HTTP `502`), freeing all blocked Apache threads; normal playback resumes immediately. |

---

## AetherFlow Root Cause Analysis

Five interacting gaps inside AetherFlow allowed a dead remote worker to keep aborting transcodes instead of transparently falling back to local execution:

1. **WebSocket upgrade happened before verifying `worker.sock` (`crates/af-api/src/peers/transcode.rs`):**
   `handle_tunnel_transcode_jobs` upgraded the peer tunnel connection (`ws.on_upgrade(...)`, returning HTTP `101`) and only connected to `/run/aetherflow-transcode-worker/worker.sock` inside `relay_worker_ws_session()`. By the time `UnixStream::connect` failed with `ENOENT`, the dispatcher had already observed `101` and sent `Frame::Start`.
2. **Overly broad fail-closed boundary for pre-spawn failures (`crates/af-transcode/src/protocol.rs`, `crates/af-api/src/peers/transcode.rs`):**
   The dispatcher enforces a strict committed-start invariant (`COMMITTED REMOTE START BOUNDARY`): once `Frame::Start` bytes have been written to a remote peer, an ambiguous error or disconnect before `Frame::Started` must **not** trigger `Frame::RunLocal`, because the remote worker may already have spawned `ffmpeg` (risking duplicate encodes racing on shared output paths). However, the protocol had no distinct error kind for failures guaranteed to occur **before** `ffmpeg` is spawned (`WorkerFailed` covered both socket-unavailable errors and post-spawn failures).
3. **Peer health checks ignored worker-socket readiness (`crates/af-api/src/peers/listener.rs`, `health.rs`, `transcode.rs`):**
   The peer `/health` endpoint checked only WireGuard / `aetherflow-api` liveness, not whether the local `af-transcode-worker` socket was listening. Eligible-worker selection (`collect_eligible_workers`) therefore kept selecting a peer whose worker was dead, contradicting operator expectations that stopping `af-transcode-worker` triggers automatic local fallback.
4. **Fixed 60-second unhealthy cooldown (`WORKER_UNHEALTHY_COOLDOWN_SECS = 60`):**
   Every 60 seconds after a failure, the dispatcher re-admitted the dead peer and let the next transcode job fail again.
5. **Release pruning, restart limits, and post-deploy verification gaps (`af-release`, `af-runner`, `deploy/release-manager.sh`):**
   - Release pruning (`MAX_RELEASES`) protected only the `current` symlink target and did not inspect enabled systemd units (or their drop-ins) for references to older release directories.
   - `af-transcode-worker.service` used `Restart=on-failure` + `RestartSec=2` without explicit `StartLimitIntervalSec` / `StartLimitBurst`, so systemd's default 10-second burst window never tripped on a 2.22 s failure loop, and no warning notification was raised when `worker.sock` stayed down.
   - Post-deploy health verification did not confirm that `/run/aetherflow-transcode-worker/worker.sock` existed when `af-transcode-worker.service` was enabled.

---

## Changes Shipped in AetherFlow

### 1. Pre-Upgrade Receiver Socket Connect (`af-api`)
- `handle_tunnel_transcode_jobs` now connects to `/run/aetherflow-transcode-worker/worker.sock` (bounded by `WORKER_SOCKET_CONNECT_TIMEOUT`) **before** calling `ws.on_upgrade(...)`.
- If the worker socket is missing, refused, or times out, the receiver returns **HTTP `503 Service Unavailable`** (`PeerError::TranscodeWorkerUnavailable`, code `TRANSCODE_WORKER_UNAVAILABLE`) without upgrading to `101`, and records an audit event.
- On success, the already-connected `UnixStream` is passed directly into `relay_worker_ws_session()`, eliminating the post-upgrade connect race.

### 2. Distinct Guaranteed-Pre-Spawn Error Kind & Dispatcher Fallback (`af-transcode`, `af-api`)
- Added `ErrorKind::WorkerUnavailable` (wire discriminant `7`, preserving existing discriminants `0..=6`) with `ErrorKind::is_guaranteed_pre_spawn()`.
- `af-transcode` workers emit `ErrorKind::WorkerUnavailable` strictly before `Command::spawn()` when shutting down or refusing new work prior to process creation.
- The dispatcher treats pre-upgrade HTTP refusals (`503`, connect failures, non-101 responses), pre-write errors, **and** `Frame::Error { kind: ErrorKind::WorkerUnavailable }` before `Frame::Started` as safe pre-spawn refusals—marking the peer unhealthy, trying the next eligible worker, or emitting `Frame::RunLocal` so the shim falls back to local `ffmpeg`.
- **No-duplicate-encode invariant preserved:** any genuinely ambiguous post-`Start` failure (`WorkerFailed`, timeout, unexpected EOF, protocol violation) before `Frame::Started` still fails closed without `Frame::RunLocal`.

### 3. Worker-Socket Readiness in Peer Health & Exponential Backoff (`af-api`)
- The peer tunnel `GET /health` payload now includes `"worker_socket_ready": bool` derived from a bounded non-blocking probe of `/run/aetherflow-transcode-worker/worker.sock`.
- `collect_eligible_workers` skips peers whose latest health probe reported `worker_socket_ready == Some(false)` (exposing `worker_socket_ready` on `TranscodeWorkerView` and `config/openapi-v1.yaml`).
- Replaced the fixed 60-second cooldown with bounded exponential backoff (`60s → 120s → 240s → 480s → 600s` cap) that persists consecutive failure counts across cooldown expiries and resets only on a verified healthy signal:
  - A peer `/health` probe reporting `worker_socket_ready: Some(true)` clears pre-start unavailability backoff immediately (and clears post-start failure backoff once its cooldown window expires, so a listening-but-crashing worker cannot short-circuit backoff via passive socket probes).
  - A live job reaching `Frame::Started` resets backoff immediately.
- Added deduplicated availability/recovery notifications on both the dispatcher host (when a remote peer's `worker_socket_ready` transitions) and the worker host (when local `worker.sock` is unavailable while an active inbound transcoding grant exists).

### 4. Mixed-Version Peer Compatibility
- **New receiver + old dispatcher:** returning HTTP `503` before WebSocket upgrade works immediately with older dispatchers, whose `connect_tunnel_transcode_ws` already classifies non-101 responses as pre-`Start` refusals eligible for next-candidate failover or `Frame::RunLocal`.
- **New dispatcher + old receiver:** older receivers omit `worker_socket_ready` (`None`). `collect_eligible_workers` treats `None` as unknown/eligible (only excluding `Some(false)`), and health ticks never reset backoff on `None` so an older unreachable worker still obeys exponential backoff.
- **New worker + old dispatcher:** `ErrorKind::WorkerUnavailable` uses new discriminant `7` while keeping `0..=6` intact. If an older dispatcher ever receives discriminant `7`, its wire validator rejects it fail-closed (no duplicate encode risk).

### 5. Release Lifecycle Hardening (`af-release`, `af-runner`, `deploy/release-manager.sh`)
- **Pruning guard:** both Rust (`af-release`) and Bash (`deploy/release-manager.sh`) release pruning now scan enabled systemd units and their `.d/*.conf` drop-ins and refuse to delete any release directory still referenced by an enabled unit's `ExecStart` (logging a warning instead).
- **Stable unit binary path & restart limits:** all three managed `af-transcode-worker.service` unit renderers (`af-runner`, `af-release`, `deploy/release-manager.sh`) stay byte-identical, use `/opt/AetherFlow/current/bin/af-transcode worker`, set `StartLimitIntervalSec=120` and `StartLimitBurst=5` in `[Unit]` (so a `RestartSec=2` crash loop stops in ~11 s and transitions to `failed` in `systemctl --failed`), and tag logs with `SyslogIdentifier=af-transcode-worker`.
- **Post-deploy `worker.sock` verification:** both `af-release` and `deploy/release-manager.sh` check for `worker.sock` after activating a release when `af-transcode-worker.service` is enabled—failing deployment (triggering rollback) if the unit is active yet never creates the socket, and logging an explicit warning if an enabled-but-inactive recovery unit still lacks a socket.

---

## External Mitigations (Tracked Outside This PR)

- **Apache / `libapr` 1.7.5 timeout truncation (P0, host configuration & upstream APR):** ensure no `ProxyTimeout`, `Timeout`, or `timeout=` directive is set to `>= 2148 s` (staying below `INT32_MAX` µs ≈ `2147.48 s`), add per-backend proxy worker concurrency caps so one wedged upstream cannot exhaust the shared `H2MaxWorkers` pool, and report the `apr_wait_for_io_or_timeout` 32-bit narrowing bug upstream.
- **Jellyfin 12.4 playlist deadlock (upstream bug report & patch drafted separately):** clean up the failed `TranscodingJob` (`_activeTranscodingJobs` removal + `ActiveRequestCount` release) when `StartFfMpeg` fails or exits non-zero, skip exited jobs and enforce a bounded deadline in `WaitForActiveTranscodingRequests`, and link request waits to `HttpContext.RequestAborted` (noting upstream PR `#18409` on `master` addresses request cancellation and lock scope but still leaves the `StartFfMpeg` job-cleanup leak after `OnFfMpegProcessExited` disposes the job).
