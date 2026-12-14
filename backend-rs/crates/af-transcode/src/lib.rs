//! AetherFlow local transcode foundation: wire protocol, Jellyfin argv/capability analysis,
//! local `ffmpeg` shim, Unix-socket worker daemon, and capability probe.

pub mod argv;
pub mod capabilities;
pub mod config;
pub mod protocol;
pub mod shim;
pub mod worker;

pub use argv::{
    adapt_args_for_backend, adapt_args_for_cpu, app_state_dir, apply_ffmpeg_thread_cap,
    apply_vaapi_max_bframes, deny_zones_for_app, dispatcher_force_local_reason,
    dispatcher_force_local_reason_for_app, extract_all_referenced_paths, extract_output_paths,
    extract_referenced_paths, first_cwd_relative_output_path, first_deny_zone_violation,
    first_output_path_outside_roots, has_disallowed_protocol_whitelist, has_network_input,
    inject_local_protocol_whitelist, is_allowed_local_protocol_whitelist,
    is_local_only_pipe_or_copy_job, is_probe, is_valid_render_node_path,
    optimize_vulkan_tonemap_args, optimize_vulkan_tonemap_filtergraph,
    path_within_root_component_boundary, plan_backend_adaptation,
    plan_backend_adaptation_with_vulkan, required_capability, required_cpu_adapt_features,
    rewrite_any_render_node, rewrite_render_node, validate_worker_args, validate_worker_request,
    AdaptedTargetBackend, Capability, HwAccel, WorkerVulkanCapabilities, ALLOWED_LOCAL_PROTOCOLS,
    CPU_ADAPT_FEATURE_HWUPLOAD_VAAPI, DEFAULT_CPU_PRESET, SUPPORTED_CPU_ADAPT_FEATURES,
    SYSTEM_DENY_ZONE_ALLOW_EXCEPTIONS, SYSTEM_DENY_ZONE_ROOTS, WORKER_LOCAL_PROTOCOL_WHITELIST,
};
pub use capabilities::{
    filter_encoders_with_vainfo, filter_encoders_with_vulkan, parse_ffmpeg_vulkan_probe_output,
    parse_vainfo_output, probe_capabilities, select_render_node, CapabilitiesConfig,
    RenderNodeInfo, TranscodeCapabilities, VaInfoProfileSummary, VulkanProbeSummary,
};
pub use config::{
    collect_allowed_env_subset, configured_dispatch_policy_raw,
    configured_dispatch_policy_raw_with_env_file, configured_dispatcher_socket_path,
    configured_handshake_timeout, configured_local_max_cpu_jobs,
    configured_local_max_cpu_jobs_with_env_file, configured_local_max_jobs,
    configured_local_max_jobs_with_env_file, configured_real_ffmpeg_path,
    configured_real_ffmpeg_path_with_env_file, configured_vaapi_max_bframes,
    configured_vaapi_max_bframes_with_env_file, configured_worker_adapt_backend,
    configured_worker_adapt_backend_with_env_file, configured_worker_allowed_cwd_roots,
    configured_worker_allowed_cwd_roots_with_env_file, configured_worker_cpu_preset,
    configured_worker_cpu_preset_with_env_file, configured_worker_ffmpeg_threads,
    configured_worker_ffmpeg_threads_with_env_file, configured_worker_max_jobs,
    configured_worker_max_jobs_with_env_file, configured_worker_optimize_vulkan_tonemap,
    configured_worker_optimize_vulkan_tonemap_with_env_file, configured_worker_socket_mode,
    configured_worker_socket_path, configured_worker_vulkan_compute,
    configured_worker_vulkan_compute_with_env_file, configured_worker_vulkan_video,
    configured_worker_vulkan_video_with_env_file, default_allowed_cwd_roots,
    read_transcode_env_file, resolve_worker_child_cwd, validate_real_ffmpeg_path,
    validate_safe_dir, validate_socket_mode, validate_start_request, BackendAdaptMode, ConfigError,
    ALLOWED_ENV_KEYS, DEFAULT_DISPATCHER_SOCKET_PATH, DEFAULT_FRAME_WRITE_TIMEOUT,
    DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_JELLYFIN_CACHE_DIR, DEFAULT_PROBE_TIMEOUT,
    DEFAULT_REAL_FFMPEG_PATH, DEFAULT_TRANSCODE_ENV_FILE, DEFAULT_WORKER_MAX_JOBS,
    DEFAULT_WORKER_SOCKET_MODE, DEFAULT_WORKER_SOCKET_PATH, DEFAULT_WORKER_START_FRAME_TIMEOUT,
    ENV_DISPATCHER_SOCKET, ENV_DISPATCH_POLICY, ENV_HANDSHAKE_TIMEOUT_MS, ENV_LOCAL_MAX_CPU_JOBS,
    ENV_LOCAL_MAX_JOBS, ENV_REAL_FFMPEG, ENV_SHIM_RECURSION_GUARD, ENV_VAAPI_MAX_BFRAMES,
    ENV_WORKER_ADAPT_BACKEND, ENV_WORKER_ALLOWED_CWD_ROOTS, ENV_WORKER_CPU_PRESET,
    ENV_WORKER_FFMPEG_THREADS, ENV_WORKER_MAX_JOBS, ENV_WORKER_OPTIMIZE_VULKAN_TONEMAP,
    ENV_WORKER_SOCKET, ENV_WORKER_SOCKET_MODE, ENV_WORKER_VULKAN_COMPUTE, ENV_WORKER_VULKAN_VIDEO,
    LEGACY_TRANSCODE_ENV_FILE, MAX_FFMPEG_THREADS, MAX_TRANSCODE_ENV_FILE_BYTES, MAX_VAAPI_BFRAMES,
    MIN_FFMPEG_THREADS, RECOMMENDED_DISPATCHER_REMOTE_START_TIMEOUT, WORKER_BASELINE_ENV_KEYS,
};
pub use protocol::{
    bounded_frame_channel, decode_frame_payload, decode_framed, encode_frame_payload,
    encode_framed, read_frame, write_frame, ErrorKind, Frame, FrameReceiver, FrameSender,
    ProtocolError, SignalKind, StartRequest, FRAME_CHANNEL_CAPACITY, FRAME_LENGTH_PREFIX_BYTES,
    MAX_ERROR_MESSAGE_BYTES, MAX_FRAME_BYTES, MAX_IO_CHUNK_BYTES, MAX_START_ARGS,
    MAX_START_ARG_BYTES, MAX_START_CWD_BYTES, MAX_START_ENV_ENTRIES, MAX_START_ENV_VALUE_BYTES,
};
pub use shim::{
    exec_real_ffmpeg, normalize_exit_code, prepare_local_exec_args, run_shim, run_shim_protocol,
    LocalFallbackReason, ShimConfig, ShimDecision,
};
pub use worker::{
    bind_worker_socket, ensure_readonly_empty_cwd, run_worker, serve_worker_listener,
    BoundWorkerSocket, WorkerConfig, WORKER_EMPTY_CWD_SUBDIR,
};
